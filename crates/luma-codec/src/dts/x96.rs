//! DTS Coherent Acoustics frequency extension (TS 102 114 §6.2).
//! The two transport headers enclose the same subframe coding. Revision 1
//! may refine low Core bands as well as adding high bands, so predict on
//! the residuals alone and combine only at the end of each subframe.
use super::{
    core::{dequantize, predict, quantized},
    core_tables::{ADPCM, HF_VQ, JOINT, SCALE6, STEP_LOSSLESS, STEP_LOSSY},
    huffman,
    sync::DtsCoreHeader,
};
use crate::{CodecError, bitstream::BitReader, crc::crc16_ccitt};

const SYNC: u32 = 0x1d95_f262;
const MAX_CHANNELS: usize = 8;
type Block = [i32; 64];

pub(super) struct X96 {
    seed: u32,
    // One seed per second. Bounded even for an open-ended radio stream.
    // A missing anchor is recoverable by replaying from the beginning.
    anchors: Vec<(u64, u32)>,
    history: Vec<[[i32; 4]; 64]>,
    residual: Vec<[Block; 32]>,
}

impl Default for X96 {
    fn default() -> Self {
        Self {
            seed: 1,
            anchors: vec![(u64::MAX, 0); 4096],
            history: vec![[[0; 4]; 64]; MAX_CHANNELS],
            residual: vec![[[0; 64]; 32]; MAX_CHANNELS],
        }
    }
}

#[derive(Clone, Copy)]
struct Channel {
    end: usize,
    joint: usize,
    scales: usize,
    allocation: usize,
    books: [usize; 15],
    pred: [Option<u16>; 64],
    abits: [u8; 64],
    scale: [i32; 64],
}

impl Channel {
    const EMPTY: Self = Self {
        end: 0,
        joint: 0,
        scales: 0,
        allocation: 0,
        books: [0; 15],
        pred: [None; 64],
        abits: [0; 64],
        scale: [0; 64],
    };
}

struct Set {
    first_band: usize,
    high_res: bool,
    offset: usize,
    size: usize,
    info: [Channel; MAX_CHANNELS],
}

fn header_end(
    data: &[u8],
    r: &mut BitReader<'_>,
    size: usize,
    start: usize,
    crc: bool,
    strict: bool,
) -> Result<(), CodecError> {
    let header = data.get(start..size).ok_or(CodecError::NeedMoreData)?;
    if r.position() + if crc { 16 } else { 0 } > size * 8 {
        return Err(CodecError::InvalidData("short X96 header"));
    }
    if crc && strict && crc16_ccitt(header) != 0 {
        return Err(CodecError::ChecksumMismatch);
    }
    r.skip(size * 8 - r.position())
}

impl X96 {
    pub(super) fn remember(&mut self, pts: u64, rate: u32) {
        let second = pts / u64::from(rate);
        let index = (second % self.anchors.len() as u64) as usize;
        let entry = &mut self.anchors[index];
        if entry.0 / u64::from(rate) != second || pts < entry.0 {
            *entry = (pts, self.seed);
        }
    }

    pub(super) fn restore(&mut self, preroll: u64) -> u64 {
        let (pts, seed) = self
            .anchors
            .iter()
            .copied()
            .filter(|&(pts, _)| pts <= preroll)
            .max_by_key(|&(pts, _)| pts)
            .unwrap_or((0, 1));
        self.seed = seed;
        pts
    }

    pub(super) fn reset(&mut self) {
        self.seed = 1;
        self.history.fill([[0; 4]; 64]);
    }

    pub(super) fn decode(
        &mut self,
        data: &[u8],
        embedded_in_core: bool,
        strict_crc: bool,
        h: &DtsCoreHeader,
        counts: &[usize],
        channels: &mut [Vec<Block>],
    ) -> Result<(), CodecError> {
        if channels.is_empty()
            || channels.len() > MAX_CHANNELS
            || counts.is_empty()
            || counts.len() > 16
            || counts.iter().any(|&n| !(1..=4).contains(&n))
        {
            return Err(CodecError::InvalidData("invalid X96 frame geometry"));
        }
        let blocks = counts.iter().sum::<usize>() * 8;
        for ch in channels.iter_mut() {
            for block in ch.get_mut(..blocks).ok_or(CodecError::NeedMoreData)? {
                block[32..].fill(0);
            }
        }
        if !h.hflag {
            self.history.fill([[0; 4]; 64]);
        }
        let mut r = BitReader::new(data);
        if r.read_u32(32)? != SYNC {
            return Err(CodecError::InvalidSync);
        }
        let size = r.read_u32(if embedded_in_core { 12 } else { 6 })? as usize + 1;
        let revision = r.read_u32(4)?;
        if !(1..=8).contains(&revision) {
            return Err(CodecError::UnsupportedFeature("X96 revision".into()));
        }
        let mut sizes = [0; 4];
        let mut widths = [0; 4];
        let (nsets, set_crc, mut pos) = if embedded_in_core {
            // Table 6-1. The extension ends at the Core frame boundary.
            if size < 96 || size != data.len() {
                return Err(CodecError::InvalidData("wrong X96 extension length"));
            }
            sizes[0] = size - 6;
            widths[0] = channels.len();
            (1, false, 6)
        } else {
            // Table 6-3. Channel sets are independently bounded.
            let crc = r.read_bool()?;
            let n = r.read_u32(2)? as usize + 1;
            for s in &mut sizes[..n] {
                *s = r.read_u32(12)? as usize + 1;
            }
            for w in &mut widths[..n] {
                *w = r.read_u32(3)? as usize + 1;
            }
            header_end(data, &mut r, size, 4, true, strict_crc)?;
            (n, crc, size)
        };
        let mut offset = 0;
        for i in 0..nsets {
            let bytes = data
                .get(pos..pos + sizes[i])
                .ok_or(CodecError::NeedMoreData)?;
            if offset + widths[i] > channels.len() {
                return Err(CodecError::InvalidData(
                    "X96 channel set exceeds Core layout",
                ));
            }
            let mut reader = BitReader::new(bytes);
            let header_size = if embedded_in_core {
                None
            } else {
                Some(reader.read_u32(7)? as usize + 1)
            };
            let mut set = Set::read(&mut reader, revision, offset, widths[i])?;
            if let Some(len) = header_size {
                header_end(bytes, &mut reader, len, 0, set_crc, strict_crc)?;
            } else if h.hcrc.is_some() {
                reader.skip(16)?; // AHCRC96 is not tested (§6.2.4.4).
            }
            let mut block = 0;
            for &count in counts {
                set.side_info(&mut reader, h.hcrc.is_some())?;
                self.audio(&mut reader, &set, h, count)?;
                self.combine(&set, channels, block, count * 8);
                block += 8 * count;
            }
            pos += sizes[i];
            offset += widths[i];
        }
        self.history[offset..].fill([[0; 4]; 64]);
        Ok(())
    }

    // Table 6-10 specifies uniform noise in [-0.5, 0.5]. The conventional
    // 31-bit linear congruential sequence reproduces dca's noise phases.
    fn noise(&mut self, scale: i32) -> i32 {
        if scale == 1 {
            return 0;
        }
        self.seed = self.seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
        let centered = i64::from(self.seed) - (1 << 30);
        ((centered * i64::from(scale) + (1 << 30)) >> 31) as i32
    }

    fn audio(
        &mut self,
        r: &mut BitReader<'_>,
        set: &Set,
        h: &DtsCoreHeader,
        count: usize,
    ) -> Result<(), CodecError> {
        let n = count * 8;
        for (i, ch) in set.info[..set.size].iter().enumerate() {
            for band in set.first_band..ch.end {
                let scale = ch.scale[band];
                match ch.abits[band] {
                    0 => {
                        for j in 0..n {
                            let noise = self.noise(scale);
                            self.residual[i][j][band] = noise;
                        }
                    }
                    1 => {
                        for chunk in self.residual[i][..n].chunks_mut(16) {
                            let vector = &HF_VQ[r.read_u32(10)? as usize];
                            for (block, &v) in chunk.iter_mut().zip(vector) {
                                block[band] = (i32::from(v) * scale + 8) >> 4;
                            }
                        }
                    }
                    _ => (),
                }
            }
        }
        let steps = if h.rate_idx == 31 {
            &STEP_LOSSLESS
        } else {
            &STEP_LOSSY
        };
        for sub in 0..count {
            for (i, ch) in set.info[..set.size].iter().enumerate() {
                for band in set.first_band..ch.end {
                    if ch.abits[band] < 2 {
                        continue;
                    }
                    let abits = ch.abits[band] as usize - 1;
                    let samples = quantized(r, abits, ch.books[abits])?;
                    for (j, v) in samples.into_iter().enumerate() {
                        self.residual[i][sub * 8 + j][band] =
                            dequantize(v, steps[abits], ch.scale[band]);
                    }
                }
            }
            if (h.aspf || sub + 1 == count) && r.read_u32(16)? != 0xffff {
                return Err(CodecError::InvalidData("X96 DSYNC"));
            }
        }
        Ok(())
    }

    fn combine(&mut self, set: &Set, channels: &mut [Vec<Block>], first: usize, n: usize) {
        for (i, ch) in set.info[..set.size].iter().enumerate() {
            let history = &mut self.history[set.offset + i];
            history[..set.first_band].fill([0; 4]);
            history[ch.end..].fill([0; 4]);
            for (band, past) in history
                .iter_mut()
                .enumerate()
                .take(ch.end)
                .skip(set.first_band)
            {
                if let Some(idx) = ch.pred[band] {
                    for block in &mut self.residual[i][..n] {
                        block[band] = predict(block[band], &ADPCM[idx as usize], past);
                    }
                } else {
                    *past = std::array::from_fn(|j| self.residual[i][n - j - 1][band]);
                }
            }
        }
        for (i, ch) in set.info[..set.size].iter().enumerate() {
            let out = &mut channels[set.offset + i][first..first + n];
            for (j, block) in out.iter_mut().enumerate() {
                for (band, v) in block
                    .iter_mut()
                    .enumerate()
                    .take(ch.end)
                    .skip(set.first_band)
                {
                    *v += self.residual[i][j][band];
                }
                if ch.joint > 0 {
                    let src = ch.joint - 1;
                    for (band, v) in block
                        .iter_mut()
                        .enumerate()
                        .take(set.info[src].end)
                        .skip(ch.end)
                    {
                        let value =
                            i64::from(self.residual[src][j][band]) * i64::from(ch.scale[band]);
                        *v = ((value + (1 << 16)) >> 17).clamp(-8_388_608, 8_388_607) as i32;
                    }
                }
            }
        }
    }
}

impl Set {
    fn read(
        r: &mut BitReader<'_>,
        revision: u32,
        offset: usize,
        size: usize,
    ) -> Result<Self, CodecError> {
        let high_res = r.read_bool()?;
        let first_band = if revision == 8 {
            32
        } else {
            let start = r.read_u32(5)? as usize;
            if start > 27 {
                return Err(CodecError::InvalidData("X96 first band"));
            }
            start
        };
        let mut info = [Channel::EMPTY; MAX_CHANNELS];
        let active = &mut info[..size];
        for ch in active.iter_mut() {
            ch.end = r.read_u32(6)? as usize + 1;
            if ch.end < 32 {
                return Err(CodecError::InvalidData("X96 last band"));
            }
        }
        for (i, ch) in active.iter_mut().enumerate() {
            ch.joint = r.read_u32(3)? as usize;
            if ch.joint > size || ch.joint == i + 1 {
                return Err(CodecError::InvalidData("X96 joint channel"));
            }
        }
        for ch in active.iter_mut() {
            ch.scales = r.read_u32(3)? as usize;
            if ch.scales > 5 {
                return Err(CodecError::InvalidData("X96 scale codebook"));
            }
        }
        for ch in active.iter_mut() {
            ch.allocation = r.read_u32(3)? as usize;
        }
        // Table 6-8. Index by the corresponding Core quantizer number.
        for abits in 1..=if high_res { 10 } else { 6 } {
            let width = match abits {
                1 => 1,
                2..=5 => 2,
                _ => 3,
            };
            for ch in active.iter_mut() {
                ch.books[abits] = r.read_u32(width)? as usize;
            }
        }
        Ok(Self {
            first_band,
            high_res,
            offset,
            size,
            info,
        })
    }

    fn side_info(&mut self, r: &mut BitReader<'_>, cpf: bool) -> Result<(), CodecError> {
        let active = &mut self.info[..self.size];
        for ch in active.iter_mut() {
            for p in &mut ch.pred[self.first_band..ch.end] {
                *p = r.read_bool()?.then_some(0);
            }
        }
        for ch in active.iter_mut() {
            for p in ch.pred[self.first_band..ch.end].iter_mut().flatten() {
                *p = r.read_u32(12)? as u16;
            }
        }
        let width = if self.high_res { 4 } else { 3 };
        for ch in active.iter_mut() {
            let mut value = 0;
            for q in &mut ch.abits[self.first_band..ch.end] {
                value = if ch.allocation == 7 {
                    r.read_u32(width)? as i32
                } else {
                    value + huffman::read(r, if self.high_res { 33 } else { 17 }, ch.allocation)?
                };
                if !(0..1 << width).contains(&value) {
                    return Err(CodecError::InvalidData("X96 allocation"));
                }
                *q = value as u8;
            }
        }
        for ch in active.iter_mut() {
            let mut index = 0;
            for gain in &mut ch.scale[self.first_band..ch.end] {
                index = if ch.scales == 5 {
                    r.read_u32(6)? as i32
                } else {
                    index + huffman::scale(r, ch.scales)?
                };
                *gain = *SCALE6
                    .get(index as usize)
                    .ok_or(CodecError::InvalidData("X96 scale"))?;
            }
        }
        let mut joint_books = [0; MAX_CHANNELS];
        for (i, ch) in active.iter().enumerate() {
            if ch.joint != 0 {
                joint_books[i] = r.read_u32(3)? as usize;
            }
        }
        for i in 0..active.len() {
            let source = active[i].joint;
            if source == 0 {
                continue;
            }
            let end = active[source - 1].end;
            let book = joint_books[i];
            if book > 5 || end < active[i].end {
                return Err(CodecError::InvalidData("X96 joint bands"));
            }
            let ch = &mut active[i];
            for gain in &mut ch.scale[ch.end..end] {
                let code = if book == 5 {
                    r.read_u32(6)? as i32
                } else {
                    huffman::scale(r, book)?
                };
                *gain = JOINT[(code + 64) as usize];
            }
        }
        if cpf {
            r.skip(16)?;
        } // SICRC96, extracted only (§6.2.4.5).
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dts::sync::{self, DtsHeader};

    fn mono() -> DtsCoreHeader {
        let prefix = [
            0x7f, 0xfe, 0x80, 1, 0xfc, 0x3c, 0x17, 0xf0, 0x35, 0x40, 0x50, 0xb8, 0,
        ];
        let DtsHeader::Core(header) = sync::parse(&prefix).unwrap() else {
            panic!()
        };
        header
    }

    fn pack(bits: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (bit, b) in bits.bytes().filter(u8::is_ascii_digit).enumerate() {
            if bit % 8 == 0 {
                bytes.push(0);
            }
            bytes[bit / 8] |= (b - b'0') << (7 - bit % 8);
        }
        bytes
    }

    #[test]
    fn x96_adds_the_lower_residual_and_preserves_untouched_bands() {
        // Rev. 1, 5-level block pulse in band 27, four silent bands.
        let mut data = pack(&format!(
            "{SYNC:032b} 000001011111 0001 0 11011 011111 000 101 111 {}              00000 011 000000000000 110011 {}              0100111001 0100111000 1111111111111111",
            "1".repeat(12),
            "0".repeat(24),
        ));
        data.resize(96, 0);
        let mut c = [vec![[7; 64]; 8]];
        let mut x = X96::default();
        x.decode(&data, true, true, &mono(), &[1], &mut c).unwrap();
        assert_eq!(c[0][0][27], 512_868);
        assert_eq!(c[0][0][26], 7);
        assert_eq!(c[0][1][27], 7);
        assert!(c[0].iter().all(|b| b[32..].iter().all(|&v| v == 0)));
        data.pop();
        assert!(x.decode(&data, true, true, &mono(), &[1], &mut c).is_err());
    }

    #[test]
    fn exss_frame_and_channel_set_crcs_bound_the_payload() {
        let mut payload = pack("0 001 110011 0000000001 1111111111111111");
        // 7 byte set header including CRC. Band 32 decoded by high VQ.
        let mut set = pack("0000110 0 100000 000 101 111 111111111111");
        set.extend(crc16_ccitt(&set).to_be_bytes());
        set.append(&mut payload);
        let mut data = pack(&format!(
            "{SYNC:032b} 001001 1000 1 00 {:012b} 000",
            set.len() - 1
        ));
        data.extend(crc16_ccitt(&data[4..]).to_be_bytes());
        data.extend(set);
        let mut c = [vec![[0; 64]; 8]];
        let mut x = X96::default();
        let decode = |x: &mut X96, data: &[u8], strict, c: &mut [Vec<[i32; 64]>]| {
            x.decode(data, false, strict, &mono(), &[1], c)
        };
        decode(&mut x, &data, true, &mut c).unwrap();
        assert_eq!(c[0][0][32], -128_215);
        for pos in [9, 16] {
            data[pos] ^= 1;
            assert!(matches!(
                decode(&mut x, &data, true, &mut c),
                Err(CodecError::ChecksumMismatch)
            ));
            decode(&mut x, &data, false, &mut c).unwrap();
            data[pos] ^= 1;
        }
        for end in 0..data.len() {
            assert!(decode(&mut x, &data[..end], false, &mut c).is_err());
        }
    }

    #[test]
    fn noise_floor_is_repeatable_after_seek() {
        let mut x = X96::default();
        for _ in 0..2 {
            assert_eq!(x.noise(1), 0);
            // Verified by projecting single-band dca PCM onto QMF impulses.
            assert_eq!(
                [(); 4].map(|_| x.noise(512_861)),
                [7113, -166300, -98135, 17711]
            );
            x.reset();
        }
    }
}
