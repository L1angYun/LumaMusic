//! Channel elements, TS 103 190-1 Tables 20–32, 180 and 181.
//! Configuration, companding, A-SPX and A-CPL control words are parsed by
//! the caller in their bitstream order, around the LFE and main tracks.
use super::{
    BAD, BitReader, CodecError, Layout, Noise, Result, Size, Spectrum, channel, layout::Limit,
};
use crate::ac4::sap;

pub(in crate::ac4) fn lfe(
    b: &mut BitReader<'_>,
    sequence: u16,
    base: usize,
    mult: usize,
) -> Result<Spectrum> {
    // LFE uses the full transform but only the lowest few bands. It has
    // no HSF payload and does not establish the HSF window sequence.
    let layout = Layout::lfe(b, Size { base, mult })?;
    channel(b, &layout, &mut Noise::new(sequence), None)
}

struct Element<'a, 'data> {
    size: Size,
    noise: Noise,
    hs: Option<&'a mut BitReader<'data>>,
    extra: Option<[usize; 2]>,
}

// Table 26's two_channel_data always uses ASF, whereas a stereo_data
// pair can signal the frontend of each independent channel separately.
#[derive(Clone, Copy, PartialEq)]
enum Pair {
    Two,
    Stereo,
    Partial,
}

fn frontend(b: &mut BitReader<'_>) -> Result<()> {
    if b.read_bool()? {
        return Err(CodecError::UnsupportedFeature(
            "AC-4 SSF speech frontend".into(),
        ));
    }
    Ok(())
}

impl Element<'_, '_> {
    fn track(&mut self, b: &mut BitReader<'_>, layout: &Layout) -> Result<Spectrum> {
        channel(b, layout, &mut self.noise, self.hs.as_deref_mut())
    }

    fn layout(&mut self, b: &mut BitReader<'_>, limit: Limit) -> Result<(Layout, Option<Layout>)> {
        let (mut layout, side) = Layout::read(b, self.size, limit)?;
        let Some(hs) = &mut self.hs else {
            return Ok((layout, side));
        };
        // Table 17 and Pseudocode 18. The extension carries one bandwidth
        // increment per distinct half-frame, shared across the channels.
        let extra = match self.extra {
            Some(value) => value,
            None => {
                let mut value = [hs.read_u32(6)? as usize; 2];
                if layout.windows.first() != layout.windows.last() {
                    value[1] = hs.read_u32(6)? as usize;
                }
                self.extra = Some(value);
                value
            }
        };
        layout.add_hsf(self.size.mult, extra)?;
        Ok((layout, side))
    }

    fn mono(&mut self, b: &mut BitReader<'_>) -> Result<Spectrum> {
        frontend(b)?;
        let (layout, _) = self.layout(b, Limit::Main)?;
        self.track(b, &layout)
    }

    // Retain the masters' layouts until partial coupling has read the
    // corresponding side channels. A shared layout is stored only once.
    fn pair(&mut self, b: &mut BitReader<'_>, kind: Pair) -> Result<Block> {
        let joint = b.read_bool()?;
        let explicit = !joint && kind != Pair::Two;
        if explicit {
            frontend(b)?;
        }
        let partial = kind == Pair::Partial;
        let limit = if joint && partial {
            Limit::Dual
        } else {
            Limit::Main
        };
        let (layout, mut other) = self.layout(b, limit)?;
        let params = if joint {
            Some(layout.stereo(b)?)
        } else {
            if explicit {
                frontend(b)?;
            }
            let limit = if partial { Limit::Side } else { Limit::Main };
            other = Some(self.layout(b, limit)?.0);
            None
        };
        let mut left = self.track(b, &layout)?;
        let mut right = self.track(b, other.as_ref().unwrap_or(&layout))?;
        if let Some(alpha) = params {
            stereo(&layout, &alpha, &mut left, &mut right);
        }
        Ok(Block {
            tracks: vec![left, right],
            layout,
            other,
        })
    }

    fn joint(&mut self, b: &mut BitReader<'_>, count: usize) -> Result<Block> {
        let (layout, _) = self.layout(b, Limit::Main)?;
        let selector = if count == 4 { 0 } else { b.read_u32(4)? };
        let n = if count == 3 { 2 } else { count };
        // Reserved selectors are invalid even when no bands were coded.
        sap::matrix(count, selector, &[None; 5][..n])?;
        let params = (0..n)
            .map(|_| layout.stereo(b))
            .collect::<Result<Vec<_>>>()?;
        let mut tracks = (0..count)
            .map(|_| self.track(b, &layout))
            .collect::<Result<Vec<_>>>()?;
        let mut base = 0;
        for g in &layout.groups {
            for (s, edge) in g.offsets.windows(2).enumerate() {
                let mut alpha = [None; 5];
                for (a, p) in alpha.iter_mut().zip(&params) {
                    *a = p[g.first + s];
                }
                let matrix = sap::matrix(count, selector, &alpha[..n])?;
                for w in 0..g.count {
                    let at = base + w * g.length;
                    for i in at + usize::from(edge[0])..at + usize::from(edge[1]) {
                        let mut x = [0.; 5];
                        for (value, track) in x.iter_mut().zip(&tracks) {
                            *value = track.lines[i];
                        }
                        for (track, row) in tracks.iter_mut().zip(&matrix) {
                            track.lines[i] = row[..count].iter().zip(x).map(|(a, b)| a * b).sum();
                        }
                    }
                }
            }
            base += g.length * g.count;
        }
        Ok(Block {
            tracks,
            layout,
            other: None,
        })
    }

    fn five(&mut self, b: &mut BitReader<'_>) -> Result<Vec<Spectrum>> {
        Ok(match b.read_u32(2)? {
            0 => {
                let lateral = b.read_bool()?;
                let mut tracks = self.pair(b, Pair::Two)?.tracks;
                tracks.extend(self.pair(b, Pair::Two)?.tracks);
                if lateral {
                    // Reorder lateral pairs (L,Ls) and (R,Rs).
                    tracks.swap(1, 2);
                }
                tracks.insert(2, self.mono(b)?);
                tracks
            }
            1 => {
                let mut tracks = self.joint(b, 3)?.tracks;
                tracks.extend(self.pair(b, Pair::Two)?.tracks);
                tracks
            }
            2 => {
                let mut tracks = self.joint(b, 4)?.tracks;
                tracks.insert(2, self.mono(b)?);
                tracks
            }
            _ => self.joint(b, 5)?.tracks,
        })
    }

    fn coupled(&mut self, b: &mut BitReader<'_>, partial: bool) -> Result<Vec<Spectrum>> {
        let three = b.read_bool()?;
        let Block {
            mut tracks,
            layout,
            other,
        } = if three {
            self.joint(b, 3)?
        } else {
            self.pair(b, Pair::Two)?
        };
        if partial {
            let sides = Layout::sides(b, &layout, other.as_ref().unwrap_or(&layout))?;
            let params = [sides[0].stereo(b)?, sides[1].stereo(b)?];
            for (i, side) in sides.iter().enumerate() {
                let mut track = self.track(b, side)?;
                stereo(side, &params[i], &mut tracks[i], &mut track);
                tracks.push(track);
            }
        }
        if !three {
            tracks.insert(2, self.mono(b)?);
        }
        Ok(tracks)
    }
}

struct Block {
    tracks: Vec<Spectrum>,
    layout: Layout,
    other: Option<Layout>,
}

fn stereo(layout: &Layout, alpha: &[Option<i32>], left: &mut Spectrum, right: &mut Spectrum) {
    let mut base = 0;
    for g in &layout.groups {
        for (s, edge) in g.offsets.windows(2).enumerate() {
            let Some(q) = alpha[g.first + s] else {
                continue;
            };
            let gain = q as f32 * 0.1;
            for w in 0..g.count {
                let at = base + w * g.length;
                for i in at + usize::from(edge[0])..at + usize::from(edge[1]) {
                    let mid = left.lines[i];
                    let side = right.lines[i] + gain * mid;
                    left.lines[i] = mid + side;
                    right.lines[i] = mid - side;
                }
            }
        }
        base += g.length * g.count;
    }
}

/// Spectra in L,R,C,Ls,Rs order. Fully coupled channels will be created
/// later in the QMF domain, so return only the transmitted tracks here.
pub(in crate::ac4) fn decode(
    b: &mut BitReader<'_>,
    sequence: u16,
    base: usize,
    mult: usize,
    mode: u8,
    codec: u32,
    hs: Option<&mut BitReader<'_>>,
) -> Result<Vec<Spectrum>> {
    let mut e = Element {
        size: Size { base, mult },
        noise: Noise::new(sequence),
        hs,
        extra: None,
    };
    let tracks = match (mode, codec) {
        (0, 0 | 1) | (1, 3) => Ok(vec![e.mono(b)?]),
        (1, 0 | 1) | (3 | 4, 4) => Ok(e.pair(b, Pair::Stereo)?.tracks),
        (1, 2) => Ok(e.pair(b, Pair::Partial)?.tracks),
        (2, 0 | 1) if b.read_bool()? => Ok(e.joint(b, 3)?.tracks),
        (2, 0 | 1) => {
            let mut tracks = e.pair(b, Pair::Stereo)?.tracks;
            tracks.push(e.mono(b)?);
            Ok(tracks)
        }
        (3 | 4, 0 | 1) => e.five(b),
        (3 | 4, 2 | 3) => e.coupled(b, codec == 2),
        _ => Err(BAD),
    }?;
    if let Some(hs) = e.hs {
        hs.align()?;
    }
    Ok(tracks)
}
