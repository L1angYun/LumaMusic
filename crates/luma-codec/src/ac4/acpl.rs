//! Advanced coupling of a channel pair or 5_X element.
//! ETSI TS 103 190-1 §§4.2.13, 4.3.11 and 5.7.7.

mod decorrelation;
mod huffman;
mod quant;
mod synth;
#[cfg(test)]
mod tests;

use crate::{CodecError, bitstream::BitReader};
use decorrelation::Decorrelator;
use huffman::{Book, Kind};
use rustfft::num_complex::Complex32;
use std::collections::VecDeque;

type Slot = [Complex32; 64];
type Result<T> = std::result::Result<T, CodecError>;
const BAD: CodecError = CodecError::InvalidData("invalid AC-4 A-CPL configuration");
const FRAMING: CodecError = CodecError::InvalidData("invalid AC-4 A-CPL parameter timeslot");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Stereo,
    Dual,
    Matrix,
}

#[derive(Clone, Copy)]
struct Config {
    layout: Layout,
    split: usize,
    coarse: bool,
    gamma_coarse: bool,
    map: [usize; 64],
}

impl Config {
    fn read(bits: &mut BitReader<'_>, ch_mode: u8, codec_mode: u32) -> Result<Self> {
        let layout = match (ch_mode, codec_mode) {
            (1, 2 | 3) => Layout::Stereo,
            (3 | 4, 2 | 3) => Layout::Dual,
            (3 | 4, 4) => Layout::Matrix,
            _ => return Err(BAD),
        };
        // Tables 143 and 197. First QMF subband of each parameter band.
        let boundaries: &[usize] = match bits.read_u32(2)? {
            0 => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 14, 18, 23, 35],
            1 => &[0, 1, 2, 3, 4, 6, 8, 11, 14, 18, 23, 35],
            2 => &[0, 1, 2, 3, 5, 7, 9, 14, 23],
            _ => &[0, 1, 2, 4, 8, 14, 23],
        };
        let coarse = bits.read_bool()?;
        let gamma_coarse = layout == Layout::Matrix && bits.read_bool()?;
        let split = if codec_mode == 2 {
            bits.read_u32(3)? as usize + 1
        } else {
            0
        };
        Ok(Self {
            layout,
            split,
            coarse,
            gamma_coarse,
            map: std::array::from_fn(|sb| boundaries.partition_point(|&start| start <= sb) - 1),
        })
    }
}

// Syntax order in Table 62. Each control stream maintains its own predictors.
type Quantized = [[i32; 15]; 11];
#[derive(Clone, Copy, Default)]
struct Parameters {
    alpha: [f32; 2],
    beta: [f32; 2],
    beta3: f32,
    gamma: [f32; 6],
}

impl Parameters {
    fn decode(q: &Quantized, pb: usize, config: &Config) -> Result<Self> {
        let mut p = Self::default();
        let matrix = config.layout == Layout::Matrix;
        for i in 0..=usize::from(matrix) {
            p.alpha[i] = quant::alpha(q[i][pb], config.coarse)?;
            p.beta[i] = quant::beta(q[i + 2][pb], q[i][pb], config.coarse)?;
        }
        if matrix {
            p.beta3 = quant::beta3(q[4][pb], config.coarse)?;
            for (gain, row) in p.gamma.iter_mut().zip(&q[5..]) {
                *gain = quant::gamma(row[pb], config.gamma_coarse)?;
            }
        }
        Ok(p)
    }
}

struct Data {
    // A missing time list means smooth interpolation over one or two ramps.
    changes: Option<[usize; 2]>,
    sets: Vec<[Parameters; 15]>,
}

impl Data {
    fn read(bits: &mut BitReader<'_>, cfg: &Config, prev: &mut Quantized) -> Result<Self> {
        let steep = bits.read_bool()?;
        let count = bits.read_u32(1)? as usize + 1;
        let changes = if steep {
            let mut times = [0; 2];
            for ts in &mut times[..count] {
                *ts = bits.read_u32(5)? as usize;
            }
            if count == 2 && times[0] >= times[1] {
                return Err(FRAMING);
            }
            Some(times)
        } else {
            None
        };
        // Tables 61–65 and Pseudocode 121. The bitstream carries all sets
        // for one parameter before the next parameter. Time prediction in
        // set two therefore refers to set one, never to the previous frame.
        let mut raw = vec![Quantized::default(); count];
        let first = cfg.map[cfg.split];
        let last = cfg.map[63];
        let indices: &[usize] = if cfg.layout == Layout::Matrix {
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
        } else {
            &[0, 2]
        };
        for &i in indices {
            let kind = match i {
                0 | 1 => Kind::Alpha,
                2 | 3 => Kind::Beta,
                4 => Kind::Beta3,
                _ => Kind::Gamma,
            };
            let coarse = if kind == Kind::Gamma {
                cfg.gamma_coarse
            } else {
                cfg.coarse
            };
            for set in &mut raw {
                let time = bits.read_bool()?;
                for pb in first..=last {
                    let (book, base) = if time {
                        (Book::Time, prev[i][pb])
                    } else if pb == first {
                        (Book::First, 0)
                    } else {
                        (Book::Freq, set[i][pb - 1])
                    };
                    set[i][pb] = base + huffman::read(bits, kind, coarse, book)?;
                }
                prev[i] = set[i];
            }
        }
        let mut sets = Vec::with_capacity(count);
        for q in raw {
            let mut params = [Parameters::default(); 15];
            for (pb, p) in params.iter_mut().enumerate().take(last + 1).skip(first) {
                *p = Parameters::decode(&q, pb, cfg)?;
            }
            sets.push(params);
        }
        Ok(Self { changes, sets })
    }
}

struct Frame {
    config: Config,
    streams: Vec<Data>,
}

/// Read-side differential state follows the bitstream immediately. All
/// QMF-side state, including interpolation endpoints, follows delayed PCM.
#[derive(Default)]
pub(super) struct Coupling {
    config: Option<Config>,
    predictor: [Quantized; 2],
    queue: VecDeque<Frame>,
    active: Option<Frame>,
    previous: Vec<[Parameters; 64]>,
    filters: Vec<Decorrelator>,
}

impl Coupling {
    pub(super) fn configure(
        &mut self,
        bits: &mut BitReader<'_>,
        ch_mode: u8,
        codec_mode: u32,
    ) -> Result<()> {
        self.config = Some(Config::read(bits, ch_mode, codec_mode)?);
        Ok(())
    }

    pub(super) fn lower_band(&self) -> usize {
        // Warm-up follows the oldest queued A-SPX and companding controls,
        // even when a second I-frame has already changed the configuration.
        self.active
            .as_ref()
            .or(self.queue.front())
            .map(|f| &f.config)
            .or(self.config.as_ref())
            .map_or(0, |c| c.split)
    }

    pub(super) fn read(
        &mut self,
        bits: &mut BitReader<'_>,
        iframe: bool,
        d_ctrl: usize,
    ) -> Result<()> {
        let config = self.config.ok_or(BAD)?;
        let mut predictor = if iframe {
            Default::default()
        } else {
            self.predictor
        };
        let count = if config.layout == Layout::Dual { 2 } else { 1 };
        let mut streams = Vec::with_capacity(count);
        for state in &mut predictor[..count] {
            streams.push(Data::read(bits, &config, state)?);
        }
        self.predictor = predictor;
        self.queue.push_back(Frame { config, streams });
        self.active = if self.queue.len() > d_ctrl {
            self.queue.pop_front()
        } else {
            None
        };
        Ok(())
    }

    pub(super) fn apply(&mut self, slots: &mut [Vec<Slot>]) -> Result<()> {
        // Validate the newly arrived frame even if its controls would only
        // become active after end of stream. Check both pairs before touching
        // either one's QMF samples, interpolation history or IIR state.
        for frame in self.queue.back().into_iter().chain(&self.active) {
            let channels = if frame.config.layout == Layout::Stereo {
                2
            } else {
                5
            };
            if slots.len() != channels
                || slots[0].is_empty()
                || slots.iter().any(|q| q.len() != slots[0].len())
            {
                return Err(BAD);
            }
            if frame.streams.iter().any(|data| {
                data.changes
                    .is_some_and(|ts| ts[data.sets.len() - 1] >= slots[0].len())
            }) {
                return Err(FRAMING);
            }
        }
        let Some(frame) = self.active.take() else {
            return Ok(());
        };
        let cfg = &frame.config;
        let filters = if cfg.layout == Layout::Matrix {
            3
        } else {
            frame.streams.len()
        };
        self.filters.resize_with(filters, Decorrelator::default);
        self.previous
            .resize(frame.streams.len(), [Parameters::default(); 64]);
        for (i, data) in frame.streams.iter().enumerate() {
            let control = synth::Control::new(data, &self.previous[i], cfg, slots[0].len());
            if cfg.layout == Layout::Matrix {
                control.matrix(slots, &mut self.filters);
            } else {
                control.pair(slots, i, &mut self.filters[i]);
            }
            // Pseudocode 110: preserve per-subband values across a possible
            // change of parameter band resolution.
            self.previous[i] = cfg.map.map(|pb| data.sets[data.sets.len() - 1][pb]);
        }
        Ok(())
    }
}
