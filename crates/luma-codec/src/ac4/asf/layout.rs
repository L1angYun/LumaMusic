//! ASF window sequences and channel-specific band limits.
use super::{BAD, BitReader, CodecError, Result, master};
use crate::ac4::swb;

#[derive(Clone, Copy)]
pub(super) struct Size {
    pub base: usize,
    pub mult: usize,
}

impl Size {
    // Tables 100–105. Index 4 denotes a single full block.
    fn length(self, code: u32) -> Result<usize> {
        let unit = match self.base {
            2048 | 1024 | 512 => 128,
            1920 | 960 => 120,
            1536 | 768 | 384 => 96,
            _ => return Err(BAD),
        };
        let n = unit << code;
        if n > self.base || (self.mult == 4 && self.base <= 512 && code == 2) {
            return Err(CodecError::InvalidData("reserved AC-4 transform length"));
        }
        Ok(n)
    }
}

// Tables 106–108 have the same widths relative to the base length.
// The side-channel field occurs only at the base rate.
fn main_width(n: usize) -> u32 {
    match n {
        96..=128 => 4,
        192..=256 => 5,
        _ => 6,
    }
}

fn side_width(n: usize) -> u32 {
    match n {
        96..=192 => 3,
        240..=384 => 4,
        _ => 5,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Limit {
    Main,
    Dual,
    Side,
}

#[derive(Clone)]
pub(super) struct Group {
    pub length: usize,
    pub count: usize,
    pub first: usize,
    pub offsets: &'static [u16],
    pub section_width: u32,
    pub low_bands: usize,
    // Table 47 carries explicit SAP data for get_max_sfb(), even when
    // Table 17 extends the spectrum to get_max_sfb_hsf().
    pub sap_bands: usize,
}

impl Group {
    pub fn bands(&self) -> usize {
        self.offsets.len() - 1
    }
}

#[derive(Clone)]
pub(super) struct Layout {
    pub windows: Vec<usize>,
    pub groups: Vec<Group>,
    pub bands: usize,
}

fn offsets(length: usize, mult: usize, max: usize) -> Result<&'static [u16]> {
    swb::offsets(length, mult)
        .and_then(|table| table.get(..=max))
        .ok_or(CodecError::InvalidData("AC-4 max_sfb exceeds transform"))
}

impl Layout {
    // Table 35. No transform index, grouping bits or frontend selector.
    pub fn lfe(b: &mut BitReader<'_>, size: Size) -> Result<Self> {
        let n = size.base * size.mult;
        let bands = b.read_u32(if size.base >= 1536 { 3 } else { 2 })? as usize;
        Ok(Self {
            windows: vec![n],
            groups: vec![Group {
                length: n,
                count: 1,
                first: 0,
                offsets: offsets(n, size.mult, bands)?,
                section_width: 5,
                low_bands: bands,
                sap_bands: bands,
            }],
            bands,
        })
    }

    // Tables 37–38 and 109–110, Pseudocodes 2–5. Unequal half-frame
    // lengths imply a group boundary, consuming no grouping bit.
    pub fn read(b: &mut BitReader<'_>, size: Size, limit: Limit) -> Result<(Self, Option<Self>)> {
        let codes = if size.base < 1536 {
            [b.read_u32(2)?; 2]
        } else if b.read_bool()? {
            [4, 4]
        } else {
            [b.read_u32(2)?, b.read_u32(2)?]
        };
        let lengths = [size.length(codes[0])?, size.length(codes[1])?];
        let mut limits = [0; 2];
        let mut sides = [0; 2];
        for (i, &n) in lengths.iter().enumerate() {
            if i == 1 && codes[0] == codes[1] {
                break;
            }
            let width = if limit == Limit::Side {
                side_width(n)
            } else {
                main_width(n)
            };
            limits[i] = b.read_u32(width)? as usize;
            if limit == Limit::Dual {
                sides[i] = b.read_u32(width)? as usize;
            }
        }
        let mut layout = Self {
            windows: Vec::with_capacity(16),
            groups: Vec::with_capacity(16),
            bands: 0,
        };
        let mut at = 0;
        while at < size.base {
            let i = usize::from(codes[0] != codes[1] && at >= size.base / 2);
            let n = lengths[i];
            let length = n * size.mult;
            if let Some(g) = layout.groups.last_mut()
                && g.length == length
                && b.read_bool()?
            {
                g.count += 1;
            } else {
                layout.groups.push(Group {
                    length,
                    count: 1,
                    first: layout.bands,
                    offsets: offsets(length, size.mult, limits[i])?,
                    section_width: if codes[i] <= 2 { 3 } else { 5 },
                    low_bands: swb::offsets(n, 1).ok_or(BAD)?.len() - 1,
                    sap_bands: limits[i],
                });
                layout.bands += limits[i];
            }
            layout.windows.push(length);
            at += n;
        }
        let side = if limit == Limit::Dual {
            Some(layout.with_limits(size.mult, |i, _| Ok(sides[i]))?)
        } else {
            None
        };
        Ok((layout, side))
    }

    pub fn with_limits(
        &self,
        mult: usize,
        mut limit: impl FnMut(usize, &Group) -> Result<usize>,
    ) -> Result<Self> {
        let mut output = self.clone();
        output.bands = 0;
        for group in &mut output.groups {
            let i = usize::from(group.length != self.windows[0]);
            let max = limit(i, group)?;
            group.offsets = offsets(group.length, mult, max)?;
            group.sap_bands = max;
            group.first = output.bands;
            output.bands += max;
        }
        Ok(output)
    }

    pub fn add_hsf(&mut self, mult: usize, extra: [usize; 2]) -> Result<()> {
        self.bands = 0;
        for group in &mut self.groups {
            let i = usize::from(group.length != self.windows[0]);
            let end = group.sap_bands + extra[i];
            // No HSF spectral data below num_sfb_48 (Tables 42a–42c).
            if end > group.low_bands {
                group.offsets = offsets(group.length, mult, end)?;
            }
            group.first = self.bands;
            self.bands += group.bands();
        }
        Ok(())
    }

    // Table 25 and §4.3.5.13. Each related channel inherits its master's
    // window sequence, including the implicit half-frame boundary.
    pub fn sides(b: &mut BitReader<'_>, a: &Self, c: &Self) -> Result<[Self; 2]> {
        let largest = *a.windows.iter().chain(&c.windows).max().ok_or(BAD)?;
        let master = b.read_u32(side_width(largest))? as usize;
        let related = |layout: &Self| {
            layout.with_limits(1, |_, g| {
                master::side_bands(largest, g.length, master).ok_or(BAD)
            })
        };
        Ok([related(a)?, related(c)?])
    }
}
