//! AC-4 audio spectral frontend and channel reconstruction.
//! TS 103 190-1 §§4.2.8, 4.2.10, 5.1 and 5.3.

mod elements;
mod layout;
mod master;
#[cfg(test)]
mod tests;

use super::{huffman::Book, tables::*};
use crate::{CodecError, bitstream::BitReader};
pub(super) use elements::{decode, lfe};
use layout::{Group, Layout, Size};
use std::sync::LazyLock;

type Result<T> = std::result::Result<T, CodecError>;
const BAD: CodecError = CodecError::InvalidData("invalid AC-4 ASF section");
static SCALE: LazyLock<Book> = LazyLock::new(|| Book::new(HCB_SCALEFAC_LEN, HCB_SCALEFAC_CW));
static FILL: LazyLock<Book> = LazyLock::new(|| Book::new(HCB_SNF_LEN, HCB_SNF_CW));
static SPECTRAL: LazyLock<[Book; 11]> = LazyLock::new(|| {
    [
        Book::new(HCB1_LEN, HCB1_CW),
        Book::new(HCB2_LEN, HCB2_CW),
        Book::new(HCB3_LEN, HCB3_CW),
        Book::new(HCB4_LEN, HCB4_CW),
        Book::new(HCB5_LEN, HCB5_CW),
        Book::new(HCB6_LEN, HCB6_CW),
        Book::new(HCB7_LEN, HCB7_CW),
        Book::new(HCB8_LEN, HCB8_CW),
        Book::new(HCB9_LEN, HCB9_CW),
        Book::new(HCB10_LEN, HCB10_CW),
        Book::new(HCB11_LEN, HCB11_CW),
    ]
});

static INVERSE: LazyLock<Vec<f32>> = LazyLock::new(|| {
    (0..8192)
        .map(|i| (i as f64).powf(4.0 / 3.0) as f32)
        .collect()
});

impl Layout {
    // None denotes discrete L/R. Some(alpha) reconstructs M ± (S+alpha*M).
    // Ordinary M/S is the special case alpha=0.
    fn stereo(&self, b: &mut BitReader<'_>) -> Result<Vec<Option<i32>>> {
        let mut alpha = vec![None; self.bands];
        match b.read_u32(2)? {
            0 => {}
            1 => {
                for g in &self.groups {
                    for value in &mut alpha[g.first..g.first + g.sap_bands] {
                        if b.read_bool()? {
                            *value = Some(0);
                        }
                    }
                }
            }
            // Table 114: mode 2 covers every band, including the HSF
            // extension. Modes 1 and 3 only use signalled parameters.
            2 => alpha.fill(Some(0)),
            _ => {
                let all = b.read_bool()?;
                for group in &self.groups {
                    let bands = &mut alpha[group.first..group.first + group.sap_bands];
                    for pair in bands.chunks_mut(2) {
                        if all || b.read_bool()? {
                            pair.fill(Some(0));
                        }
                    }
                }
                let time = self.groups.len() > 1 && b.read_bool()?;
                let mut previous: Option<&Group> = None;
                for group in &self.groups {
                    let prior = previous.filter(|g| time && g.sap_bands == group.sap_bands);
                    for s in (0..group.sap_bands).step_by(2) {
                        let i = group.first + s;
                        if alpha[i].is_none() {
                            continue;
                        }
                        let base = if let Some(last) = prior {
                            alpha[last.first + s]
                        } else if s >= 2 {
                            alpha[i - 2]
                        } else {
                            None
                        };
                        let a = base.unwrap_or(0) + SCALE.read(b)? as i32 - 60;
                        alpha[i] = Some(a);
                        if s + 1 < group.sap_bands {
                            alpha[i + 1] = Some(a);
                        }
                    }
                    previous = Some(group);
                }
            }
        }
        Ok(alpha)
    }
}

struct Band {
    book: usize,
    start: usize,
    end: usize,
    high: bool,
    power: f32,
}

impl Layout {
    fn sections(&self, b: &mut BitReader<'_>) -> Result<Vec<Band>> {
        let mut bands = Vec::with_capacity(self.bands);
        let mut start = 0;
        for group in &self.groups {
            let width = group.section_width;
            let mut band = 0;
            while band < group.bands() {
                let book = b.read_u32(4)? as usize;
                if book > 11 {
                    return Err(BAD);
                }
                let mut end = band + 1;
                loop {
                    let n = b.read_u32(width)? as usize;
                    end += n;
                    if end > group.bands() {
                        return Err(BAD);
                    }
                    if n != (1 << width) - 1 {
                        break;
                    }
                }
                for (i, pair) in group.offsets[band..=end].windows(2).enumerate() {
                    let stop = start + group.count * usize::from(pair[1] - pair[0]);
                    bands.push(Band {
                        book,
                        start,
                        end: stop,
                        high: band + i >= group.low_bands,
                        power: 0.0,
                    });
                    start = stop;
                }
                band = end;
            }
        }
        Ok(bands)
    }
}

// §5.1.2. Signs of both components precede any escape magnitudes.
fn spectral(b: &mut BitReader<'_>, cb: usize, values: &mut [f32]) -> Result<()> {
    if cb == 0 {
        return Ok(());
    }
    let dim = if cb <= 4 { 4 } else { 2 };
    let radix = [0, 3, 3, 3, 3, 9, 9, 8, 8, 13, 13, 17][cb];
    let bias = match cb {
        1 | 2 => 1,
        5 | 6 => 4,
        _ => 0,
    };
    let book = &SPECTRAL[cb - 1];
    for tuple in values.chunks_exact_mut(dim) {
        let mut word = book.read(b)?;
        let mut q = [0i32; 4];
        let q = &mut q[..dim];
        for line in q.iter_mut().rev() {
            *line = (word % radix) as i32 - bias;
            word /= radix;
        }
        if bias == 0 {
            for line in &mut *q {
                if *line != 0 && b.read_bool()? {
                    *line = -*line;
                }
            }
        }
        for (dst, &line) in tuple.iter_mut().zip(q.iter()) {
            let mut abs = line.unsigned_abs() as usize;
            if abs == 16 {
                let mut width = 4;
                while b.read_bool()? {
                    width += 1;
                    if width > 12 {
                        return Err(CodecError::InvalidData("AC-4 coefficient exceeds 8191"));
                    }
                }
                abs = (1 << width) + b.read_u32(width)? as usize;
            }
            *dst = if line < 0 {
                -INVERSE[abs]
            } else {
                INVERSE[abs]
            };
        }
    }
    Ok(())
}

// §§5.1.4, 5.2.8.3. Noise state belongs to the access unit. Seeding
// from the sequence counter keeps random access independent of prior seeks.
struct Noise {
    a: u8,
    b: u8,
    i: u8,
    j: u8,
}
impl Noise {
    fn new(sequence: u16) -> Self {
        let b = u32::from(sequence & 255);
        Self {
            a: 0,
            b: b as u8,
            i: (b * 32386) as u8,
            j: (1 + b + 255 * b * (255 + b) / 2) as u8,
        }
    }
    fn next(&mut self) -> f32 {
        let x = RANDOM_NOISE_TABLE[self.i as usize] + RANDOM_NOISE_TABLE[self.j as usize];
        self.a += 1;
        if self.a == 255 {
            self.i = self.i.wrapping_add(1);
            self.b = self.b.wrapping_add(1);
            self.a = 0;
        }
        self.i = self.i.wrapping_add(self.a);
        self.j = self
            .j
            .wrapping_add(1)
            .wrapping_add(self.a)
            .wrapping_add(self.b);
        x
    }
}

fn fill_noise(
    b: &mut BitReader<'_>,
    mut hs: Option<&mut BitReader<'_>>,
    bands: &[Band],
    lines: &mut [f32],
    noise: &mut Noise,
) -> Result<()> {
    let mut prev = bands
        .iter()
        .find(|band| band.power > 0.)
        .map_or(-1000., |band| band.power.log2());
    for band in bands {
        if band.power > 0. {
            prev = band.power.log2();
        } else {
            let code = if band.high {
                FILL.read(hs.as_deref_mut().ok_or(BAD)?)?
            } else {
                FILL.read(b)?
            };
            if code != 0 {
                prev += code as f32 - 17.;
                let gain = (prev * 0.5).exp2();
                if !gain.is_finite() {
                    return Err(BAD);
                }
                for dst in &mut lines[band.start..band.end] {
                    *dst = noise.next() * gain;
                }
            }
        }
    }
    Ok(())
}

pub(super) struct Spectrum {
    pub(super) windows: Vec<usize>,
    pub(super) lines: Vec<f32>,
}

fn channel(
    b: &mut BitReader<'_>,
    layout: &Layout,
    noise: &mut Noise,
    mut hs: Option<&mut BitReader<'_>>,
) -> Result<Spectrum> {
    let mut bands = layout.sections(b)?;
    let len = layout.windows.iter().sum();
    let mut lines = vec![0.; len];
    // Tables 39–42c. A section may cross the 24 kHz boundary. In that
    // case only its upper coefficients come from the HSF substream.
    for band in &bands {
        let data = &mut lines[band.start..band.end];
        if band.high {
            spectral(hs.as_deref_mut().ok_or(BAD)?, band.book, data)?;
        } else {
            spectral(b, band.book, data)?;
        }
    }
    let mut scale = b.read_u32(8)? as i32;
    let mut first = true;
    for high in [false, true] {
        if high && hs.is_none() {
            break;
        }
        for band in bands.iter_mut().filter(|band| band.high == high) {
            let data = &mut lines[band.start..band.end];
            if !data.iter().any(|&v| v != 0.) {
                continue;
            }
            if !first {
                let value = if high {
                    SCALE.read(hs.as_deref_mut().ok_or(BAD)?)?
                } else {
                    SCALE.read(b)?
                };
                scale += value as i32 - 60;
                if !(0..=255).contains(&scale) {
                    return Err(CodecError::InvalidData("AC-4 scale factor out of range"));
                }
            }
            first = false;
            let gain = ((scale - 100) as f32 * 0.25).exp2();
            for v in &mut *data {
                *v *= gain;
                band.power += *v * *v;
            }
            band.power /= data.len() as f32;
        }
    }
    if b.read_bool()? {
        fill_noise(b, hs, &bands, &mut lines, noise)?;
    }
    // Undo grouping and restore the uncoded top of every window (§5.1.5).
    let mut output = vec![0.; len];
    let mut base = 0;
    let mut pos = 0;
    for g in &layout.groups {
        for pair in g.offsets.windows(2) {
            let width = usize::from(pair[1] - pair[0]);
            for window in 0..g.count {
                let start = base + window * g.length + usize::from(pair[0]);
                output[start..start + width].copy_from_slice(&lines[pos..pos + width]);
                pos += width;
            }
        }
        base += g.length * g.count;
    }
    Ok(Spectrum {
        windows: layout.windows.clone(),
        lines: output,
    })
}
