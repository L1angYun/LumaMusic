//! Single and paired A-SPX framing and envelope decoding.

use super::{Bands, BitReader, Frame, INVALID, Result, huffman};
use huffman::Direction;

pub(super) struct Config {
    coarse: bool,
    start: usize,
    stop: usize,
    high_scale: bool,
    interpolate: bool,
    preflat: bool,
    limiter: bool,
    noise_groups: u32,
    count_bits: u32,
    resolution: u32,
}

impl Config {
    pub(super) fn read(bits: &mut BitReader<'_>) -> Result<Self> {
        Ok(Self {
            coarse: bits.read_bool()?,
            start: bits.read_u32(3)? as usize,
            stop: bits.read_u32(2)? as usize,
            high_scale: bits.read_bool()?,
            interpolate: bits.read_bool()?,
            preflat: bits.read_bool()?,
            limiter: bits.read_bool()?,
            noise_groups: bits.read_u32(2)?,
            count_bits: bits.read_u32(1)? + 1,
            resolution: bits.read_u32(2)?,
        })
    }
}

impl Bands {
    // Pseudocodes 67–70. Tables retain the exclusive upper border.
    pub(super) fn new(cfg: &Config, offset: usize, is_44100: bool) -> Result<Self> {
        const HIGH: &[usize] = &[
            18, 19, 20, 21, 22, 23, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42, 44, 47, 50, 53, 56, 59,
            62,
        ];
        const LOW: &[usize] = &[
            10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 22, 24, 26, 28, 30, 32, 35, 38, 42, 46,
        ];
        let template = if cfg.high_scale { HIGH } else { LOW };
        let master = &template[2 * cfg.start..template.len() - 2 * cfg.stop];
        let high = master
            .get(offset..)
            .filter(|v| v.len() >= 2)
            .ok_or(INVALID)?;
        let mut low = vec![high[0]];
        low.extend(high[1 + high.len() % 2..].iter().step_by(2).copied());
        let span = high[high.len() - 1] as f64 / high[0] as f64;
        let count = ((f64::from(cfg.noise_groups) * span.log2()).round() as usize).max(1);
        if count > 5 || count >= low.len() {
            return Err(INVALID);
        }
        let mut noise = vec![low[0]];
        let mut idx = 0;
        for left in (1..=count).rev() {
            idx += (low.len() - 1 - idx) / left;
            noise.push(low[idx]);
        }
        Ok(Self {
            master: master.to_vec(),
            high: high.to_vec(),
            low,
            noise,
            high_scale: cfg.high_scale,
            is_44100,
            limiter: cfg.limiter,
            preflat: cfg.preflat,
            interpolate: cfg.interpolate,
        })
    }
}

fn flags(bits: &mut BitReader<'_>, n: usize) -> Result<Vec<bool>> {
    (0..n).map(|_| bits.read_bool()).collect()
}

impl Frame {
    // Tables 53 and 126, Pseudocodes 76 and 77. Variable left edges
    // inherit the preceding right edge except at random access points.
    pub(super) fn framing(
        bits: &mut BitReader<'_>,
        cfg: &Config,
        iframe: bool,
        stop: usize,
        slots: usize,
    ) -> Result<Self> {
        let rel_bits = if slots <= 8 { 1 } else { 2 };
        let variable = bits.read_bool()?;
        let left = variable && bits.read_bool()?;
        let right = variable && (!left || bits.read_bool()?);
        let mut signal = vec![if !left {
            0
        } else if iframe {
            bits.read_u32(2)? as usize
        } else {
            stop.checked_sub(slots).ok_or(INVALID)?
        }];
        if left {
            for _ in 0..bits.read_u32(rel_bits)? {
                signal.push(signal[signal.len() - 1] + 2 + 2 * bits.read_u32(rel_bits)? as usize);
            }
        }
        if right {
            let mut end = vec![slots + bits.read_u32(2)? as usize];
            for _ in 0..bits.read_u32(rel_bits)? {
                let distance = 2 + 2 * bits.read_u32(rel_bits)? as usize;
                end.push(end[end.len() - 1].checked_sub(distance).ok_or(INVALID)?);
            }
            signal.extend(end.into_iter().rev());
        } else if variable {
            signal.push(slots);
        } else {
            let n = 1 << bits.read_u32(cfg.count_bits)?;
            if n > 4 {
                return Err(INVALID);
            }
            // Table 194 specifies asymmetric borders for 6 and 15 slots.
            match (slots, n) {
                (6, 4) => signal.extend([2, 3, 4, 6]),
                (15, 4) => signal.extend([4, 8, 12, 15]),
                (15, 2) => signal.extend([8, 15]),
                _ => signal.extend((1..=n).map(|i| i * slots / n)),
            }
        }
        let n = signal.len() - 1;
        if n > 5 || !signal.windows(2).all(|w| w[0] < w[1]) {
            return Err(INVALID);
        }
        let pointer = if variable {
            bits.read_u32((n + 1).ilog2() + 1)? as i32 - 1
        } else {
            -1
        };
        if pointer > n as i32 {
            return Err(INVALID);
        }
        let high_res = match cfg.resolution {
            0 if variable => flags(bits, n)?,
            0 => vec![bits.read_bool()?; n],
            1 => vec![false; n],
            2 => (0..n)
                .map(|i| {
                    // Pseudocode 77, in twelfths of a time slot. FIXFIX
                    // reuses the first group's resolution for every group.
                    let i = if variable { i } else { 0 };
                    (slots > 8 && (i as i32) < pointer)
                        || 12 * (signal[i + 1] - signal[i]) > 2 * slots + 39
                })
                .collect(),
            _ => vec![true; n],
        };
        let mut noise = vec![signal[0]];
        if n > 1 {
            let mid = match (left, right, pointer) {
                (false, false, _) => n / 2,
                (true, false, -1) => 1,
                (true, false, _) | (_, true, -1) => n - 1,
                (_, true, p) => (p as usize).clamp(1, n - 1),
            };
            noise.push(signal[mid]);
        }
        noise.push(signal[n]);
        Ok(Self {
            iframe,
            signal,
            noise,
            high_res,
            pointer,
            coarse: cfg.coarse && (variable || n != 1),
            ..Self::default()
        })
    }

    pub(super) fn interval(&self, stride: usize) -> std::ops::Range<usize> {
        stride * self.signal[0]..stride * self.signal[self.signal.len() - 1]
    }
}

// Tables 55 and 56. FIC and TIC preserve waveforms already coded by ASF.
fn waveform(
    bits: &mut BitReader<'_>,
    bands: &Bands,
    channels: &mut [Frame],
    balance: bool,
    slots: usize,
) -> Result<()> {
    let n = bands.high.len() - 1;
    let count = channels.len();
    for ch in &mut channels[..if balance { 1 } else { count }] {
        ch.tna = (1..bands.noise.len())
            .map(|_| Ok(bits.read_u32(2)? as u8))
            .collect::<Result<_>>()?;
    }
    if balance {
        channels[1].tna = channels[0].tna.clone();
    }
    for ch in &mut *channels {
        ch.harmonic = if bits.read_bool()? {
            flags(bits, n)?
        } else {
            vec![false; n]
        };
    }
    let fic = bits.read_bool()?;
    for ch in &mut *channels {
        ch.fic = if fic && (count == 1 || bits.read_bool()?) {
            flags(bits, n)?
        } else {
            vec![false; n]
        };
        ch.tic = vec![false; slots];
    }
    if bits.read_bool()? {
        if count == 1 {
            channels[0].tic = flags(bits, slots)?;
            return Ok(());
        }
        let copy = bits.read_bool()?;
        let left = copy || bits.read_bool()?;
        let right = !copy && bits.read_bool()?;
        if left {
            channels[0].tic = flags(bits, slots)?;
        }
        if right {
            channels[1].tic = flags(bits, slots)?;
        } else if copy {
            channels[1].tic = channels[0].tic.clone();
        }
    }
    Ok(())
}

// Pseudocodes 80–81. Keeping the quantized predictor per QMF band
// handles both high-to-low and low-to-high grid changes.
pub(super) struct Predictor {
    stop: usize,
    signal: [i32; 64],
    noise: [i32; 64],
}

impl Default for Predictor {
    fn default() -> Self {
        Self {
            stop: 0,
            signal: [0; 64],
            noise: [0; 64],
        }
    }
}

fn envelope(
    bits: &mut BitReader<'_>,
    borders: &[usize],
    previous: &mut [i32; 64],
    time: bool,
    noise: bool,
    coarse: bool,
    balance: bool,
) -> Result<Vec<f32>> {
    let mut result = Vec::with_capacity(borders.len() - 1);
    let mut q = 0;
    for (i, pair) in borders.windows(2).enumerate() {
        let direction = if time {
            q = previous[pair[0]];
            Direction::Time
        } else if i == 0 {
            Direction::First
        } else {
            Direction::Frequency
        };
        let delta = huffman::decode(bits, noise, coarse, balance, direction)?;
        q += if balance { 2 * delta } else { delta };
        // Bound predictors (including across frames) before exponentiation.
        if !(-96..=96).contains(&q) {
            return Err(INVALID);
        }
        result.push(q as f32);
    }
    for (pair, &value) in borders.windows(2).zip(&result) {
        previous[pair[0]..pair[1]].fill(value as i32);
    }
    Ok(result)
}

// Pseudocodes 82–84. Independent channels carry power levels, while
// paired channels carry a summed level and a balance around 12.
fn dequantize(channels: &mut [Frame], balance: bool, noise: bool) {
    let scale = |q: f32, coarse: bool| {
        if noise {
            6.0 - q
        } else if coarse {
            6.0 + q
        } else {
            6.0 + q * 0.5
        }
    };
    fn values(ch: &mut Frame, noise: bool) -> &mut [Vec<f32>] {
        if noise {
            &mut ch.noise_scf
        } else {
            &mut ch.signal_scf
        }
    }
    if balance {
        let (l, r) = channels.split_at_mut(1);
        let coarse = l[0].coarse;
        let left = values(&mut l[0], noise);
        let right = values(&mut r[0], noise);
        for (a, b) in left.iter_mut().flatten().zip(right.iter_mut().flatten()) {
            let total = (1.0 + scale(*a, coarse)).exp2();
            let pan = *b * if noise || coarse { 1.0 } else { 0.5 } - 12.0;
            *a = total / (1.0 + (-pan).exp2());
            *b = total / (1.0 + pan.exp2());
        }
    } else {
        for ch in channels {
            let coarse = ch.coarse;
            for q in values(ch, noise).iter_mut().flatten() {
                *q = scale(*q, coarse).exp2();
            }
        }
    }
}

pub(super) fn decode(
    bits: &mut BitReader<'_>,
    cfg: &Config,
    bands: &Bands,
    iframe: bool,
    prev: &mut [Predictor],
    slots: usize,
) -> Result<Vec<Frame>> {
    if iframe {
        for p in &mut *prev {
            *p = Predictor {
                stop: slots,
                ..Predictor::default()
            };
        }
    }
    let mut frames = vec![Frame::framing(bits, cfg, iframe, prev[0].stop, slots)?];
    let balance = prev.len() == 2 && bits.read_bool()?;
    if balance {
        frames.push(frames[0].clone());
    } else if prev.len() == 2 {
        frames.push(Frame::framing(bits, cfg, iframe, prev[1].stop, slots)?);
    }

    let mut dirs = Vec::with_capacity(2);
    for (ch, p) in frames.iter().zip(prev.iter_mut()) {
        dirs.push((
            flags(bits, ch.signal.len() - 1)?,
            flags(bits, ch.noise.len() - 1)?,
        ));
        p.stop = ch.signal[ch.signal.len() - 1];
    }
    waveform(bits, bands, &mut frames, balance, slots)?;
    for (i, ch) in frames.iter_mut().enumerate() {
        for (env, &time) in dirs[i].0.iter().enumerate() {
            let grid = if ch.high_res[env] {
                &bands.high
            } else {
                &bands.low
            };
            ch.signal_scf.push(envelope(
                bits,
                grid,
                &mut prev[i].signal,
                time,
                false,
                ch.coarse,
                balance && i == 1,
            )?);
        }
    }
    for (i, ch) in frames.iter_mut().enumerate() {
        for &time in &dirs[i].1 {
            ch.noise_scf.push(envelope(
                bits,
                &bands.noise,
                &mut prev[i].noise,
                time,
                true,
                false,
                balance && i == 1,
            )?);
        }
    }
    dequantize(&mut frames, balance, false);
    dequantize(&mut frames, balance, true);
    Ok(frames)
}
