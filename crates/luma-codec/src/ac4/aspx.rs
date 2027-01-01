//! Advanced spectral extension, TS 103 190-1 §§4.2.12 and 5.7.6.
//! Table 213 orders the surround pair before the centre in a 5_X element.

mod control;
mod hf;
mod huffman;
#[cfg(test)]
mod tests;

use super::compand::Control;
use crate::{CodecError, bitstream::BitReader};
use control::{Config, Predictor};
use rustfft::num_complex::Complex32;
use std::collections::VecDeque;

type Slot = [Complex32; 64];
type Result<T> = std::result::Result<T, CodecError>;

const INVALID: CodecError = CodecError::InvalidData("invalid A-SPX envelope");

#[derive(Default, Clone)]
struct Bands {
    master: Vec<usize>,
    high: Vec<usize>,
    low: Vec<usize>,
    noise: Vec<usize>,
    high_scale: bool,
    is_44100: bool,
    limiter: bool,
    preflat: bool,
    interpolate: bool,
}

#[derive(Default, Clone)]
struct Frame {
    iframe: bool,
    signal: Vec<usize>,
    noise: Vec<usize>,
    high_res: Vec<bool>,
    pointer: i32,
    coarse: bool,
    tna: Vec<u8>,
    harmonic: Vec<bool>,
    fic: Vec<bool>,
    tic: Vec<bool>,
    signal_scf: Vec<Vec<f32>>,
    noise_scf: Vec<Vec<f32>>,
}

struct Group {
    first: usize,
    bands: Bands,
    channels: Vec<Frame>,
}

// Keep the channel state in PCM order regardless of bitstream order.
fn groups(channels: usize) -> Result<&'static [(usize, usize)]> {
    match channels {
        1 => Ok(&[(0, 1)]),
        2 => Ok(&[(0, 2)]),
        3 => Ok(&[(0, 2), (2, 1)]),
        5 => Ok(&[(0, 2), (3, 2), (2, 1)]),
        _ => Err(INVALID),
    }
}

#[derive(Default)]
pub(super) struct Extension {
    config: Option<Config>,
    is_44100: bool,
    predictor: Vec<Predictor>,
    pending: VecDeque<Vec<Group>>,
    active: Option<Vec<Group>>,
    history: Vec<Vec<Slot>>,
    generator: Vec<hf::Generator>,
    qmf_slots: usize,
    stride: usize,
}

impl Extension {
    pub(super) fn configure(&mut self, bits: &mut BitReader<'_>, is_44100: bool) -> Result<()> {
        self.config = Some(Config::read(bits)?);
        self.is_44100 = is_44100;
        Ok(())
    }

    pub(super) fn read(
        &mut self,
        bits: &mut BitReader<'_>,
        iframe: bool,
        base: usize,
        channels: usize,
        d_ctrl: usize,
    ) -> Result<()> {
        let layout = groups(channels)?;
        // Table 192. A variable time grid can overlap the next frame by
        // three A-SPX slots (six QMF slots on the long frame sizes).
        let stride = match base {
            1536 | 1920 | 2048 => 2,
            384 | 512 | 768 | 960 | 1024 => 1,
            _ => return Err(INVALID),
        };
        let qmf_slots = base / 64;
        if !matches!(d_ctrl, 1 | 2 | 4)
            || (self.qmf_slots != 0
                && (self.qmf_slots != qmf_slots || self.predictor.len() != channels))
        {
            return Err(INVALID);
        }
        self.qmf_slots = qmf_slots;
        self.stride = stride;
        self.predictor.resize_with(channels, Predictor::default);
        let mut frame = Vec::with_capacity(layout.len());
        if let Some(cfg) = &self.config {
            for (index, &(first, count)) in layout.iter().enumerate() {
                // Tables 51 and 52 each code their own crossover.
                let bands = if iframe {
                    Bands::new(cfg, bits.read_u32(3)? as usize, self.is_44100)?
                } else {
                    self.pending
                        .back()
                        .and_then(|f| f.get(index))
                        .ok_or(INVALID)?
                        .bands
                        .clone()
                };
                let channels = control::decode(
                    bits,
                    cfg,
                    &bands,
                    iframe,
                    &mut self.predictor[first..first + count],
                    qmf_slots / stride,
                )?;
                frame.push(Group {
                    first,
                    bands,
                    channels,
                });
            }
        } else if iframe {
            return Err(INVALID);
        }
        // A broadcast capture can begin between two random access points.
        // Until the first configuration arrives, retain the coded ASF signal
        // and its delay but do not guess the crossover or read HF envelopes.
        self.pending.push_back(frame);
        self.active = if self.pending.len() > d_ctrl {
            self.pending.pop_front()
        } else {
            None
        };
        Ok(())
    }

    pub(super) fn apply(&mut self, slots: &mut [Vec<Slot>], control: Control) -> Result<()> {
        let next = self.pending.front().ok_or(INVALID)?;
        if slots.len() != self.predictor.len() || slots.iter().any(|s| s.len() != self.qmf_slots) {
            return Err(INVALID);
        }
        let delay = 3 * self.stride;
        self.history
            .resize_with(slots.len(), || vec![[Complex32::default(); 64]; delay]);
        self.generator
            .resize_with(slots.len(), hf::Generator::default);
        for (q, saved) in slots.iter_mut().zip(&self.history) {
            q.extend_from_slice(saved);
            q.rotate_right(delay);
        }
        let mut ranges = vec![0..self.qmf_slots; slots.len()];
        let mut sbx = vec![64; slots.len()];
        for group in self.active.as_ref().unwrap_or(next) {
            for (i, frame) in group.channels.iter().enumerate() {
                let ch = group.first + i;
                if self.active.is_some() {
                    ranges[ch] = frame.interval(self.stride);
                }
                sbx[ch] = group.bands.high[0];
            }
        }
        control.apply(slots, &ranges, &sbx);
        if let Some(active) = &mut self.active {
            for (group, lookahead) in active.iter_mut().zip(next) {
                for (i, frame) in group.channels.iter_mut().enumerate() {
                    let ch = group.first + i;
                    frame.tic.extend_from_slice(&lookahead.channels[i].tic[..3]);
                    self.generator[ch].apply(&group.bands, frame, &mut slots[ch], self.stride)?;
                }
            }
        }
        for (q, saved) in slots.iter_mut().zip(&mut self.history) {
            saved.copy_from_slice(&q[self.qmf_slots..]);
            q.truncate(self.qmf_slots);
        }
        Ok(())
    }
}
