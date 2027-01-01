//! Tables 8-1, 8-2, 8-4 and §8.4.2. A partial first AU can already
//! describe the presentation. Parse headers separately from the payload.
use super::{Format, InvalidData, NeedMoreData, PBR_MAX, Result, UnsupportedFeature, checked};
use crate::{
    bitstream::BitReader,
    dts::{core_fixed::mul, dmix, xll_entropy::Entropy, xll_predict::Prediction},
};

const RATES: [u32; 16] = [
    8000, 16000, 32000, 64000, 128000, 22050, 44100, 88200, 176400, 352800, 12000, 24000, 48000,
    96000, 192000, 384000,
];
pub(super) const SYNC: [u8; 4] = 0x41a2_9547u32.to_be_bytes();
pub(super) const MAX_SETS: usize = 3;

#[derive(Default)]
pub(super) struct Frame {
    pub format: Format,
    pub count: usize,
    pub sets: [Set; MAX_SETS],
    pub size: usize,
    body: usize,
    segments: usize,
    segment_samples: usize,
    size_bits: u32,
    band_crc: u32,
    split: bool,
    mask_bits: u32,
    pub fixed_split: u32,
}

#[derive(Default)]
pub(super) struct Set {
    pub channels: usize,
    pub speakers: [usize; 8],
    pub direct: u32,
    pub hier_ofs: usize,
    pub mask: u32,
    pub bands: [Band; 2],
    pub mix: Matrix,
}

#[derive(Default)]
pub(super) struct Matrix {
    pub embedded: bool,
    pub stereo: bool,
    pub scale: [i32; 16],
    pub inverse: [i32; 16],
    pub coeff: [[i32; 8]; 16],
}

#[derive(Default)]
pub(super) struct Band {
    prediction: Prediction,
    pub embedded: bool,
    lsb_bytes: usize,
    pub low: [u32; 8],
    pub adjust: [u32; 8],
}

// Entropy parameters restart at segment zero independently in each band.
// Keep the backing allocations for the lifetime of the decoder.
#[derive(Default)]
pub(super) struct Samples {
    pub msb: Vec<Vec<i32>>,
    pub lsb: Vec<Vec<i32>>,
    pub history: [[i32; 8]; 8],
    entropy: Entropy,
}

pub(super) type Buffers = [[Samples; 2]; MAX_SETS];

impl Matrix {
    fn read(
        &mut self,
        r: &mut BitReader<'_>,
        channels: usize,
        offset: usize,
        rows: Option<usize>,
    ) -> Result<()> {
        for i in 0..rows.unwrap_or(offset) {
            let mut inv = 1 << 16;
            if rows.is_none() {
                let code = r.read_u32(9)?;
                let id = (code & 255) as usize;
                if !(dmix::OFFSET..dmix::GAIN.len()).contains(&id) {
                    return Err(InvalidData("invalid XLL downmix scale"));
                }
                inv = dmix::INV[id - dmix::OFFSET];
                let sign = if code & 256 != 0 { 1 } else { -1 };
                self.scale[i] = sign * dmix::GAIN[id];
                self.inverse[i] = sign * inv;
            }
            for value in &mut self.coeff[i][..channels] {
                let code = r.read_u32(9)?;
                let gain = *dmix::GAIN
                    .get((code & 255) as usize)
                    .ok_or(InvalidData("invalid XLL downmix coefficient"))?;
                let magnitude = mul(inv, gain, 16);
                *value = if code & 256 != 0 {
                    magnitude
                } else {
                    -magnitude
                };
            }
        }
        Ok(())
    }

    fn prescale(&mut self, next: &Self, offset: usize, channels: usize) {
        for row in 0..offset {
            self.scale[row] = mul(self.scale[row], next.scale[row], 15);
            self.inverse[row] = mul(self.inverse[row], next.inverse[row], 16);
            for (ch, value) in self.coeff[row][..channels].iter_mut().enumerate() {
                *value = mul(
                    mul(*value, next.inverse[row], 16),
                    next.scale[offset + ch],
                    15,
                );
            }
        }
    }
}

impl Frame {
    /// Only an actual short slice may start a smoothing period. A malformed
    /// set inside a complete frame must never consume the following frame.
    pub fn complete(data: &[u8], strict: bool) -> Result<Option<Self>> {
        match Self::parse(data, strict) {
            Ok(frame) if frame.size <= data.len() => Ok(Some(frame)),
            Ok(_) | Err(NeedMoreData) if data.len() < PBR_MAX => Ok(None),
            Ok(_) => Err(InvalidData("XLL frame exceeds PBR buffer")),
            Err(e) => Err(e),
        }
    }

    pub fn parse(data: &[u8], strict: bool) -> Result<Self> {
        if data.get(..4).ok_or(NeedMoreData)? != SYNC {
            return Err(InvalidData("missing XLL sync"));
        }
        let mut r = BitReader::new(&data[4..]);
        if r.read_u32(4)? != 0 {
            return Err(UnsupportedFeature("XLL version".into()));
        }
        let header = r.read_u32(8)? as usize + 1;
        if header < 12 {
            return Err(InvalidData("short XLL common header"));
        }
        checked(data.get(4..header).ok_or(NeedMoreData)?, strict)?;
        let width = r.read_u32(5)? + 1;
        // The size field is followed by 25 mandatory bits before the CRC.
        // A malformed short header cannot borrow these bits from a ChSET.
        let end = (header - 6) * 8;
        if r.position() + width as usize + 25 > end {
            return Err(InvalidData("short XLL common header"));
        }
        let size = r.read_u32(width)?;
        if size >= PBR_MAX as u32 || size < header as u32 {
            return Err(InvalidData("invalid XLL frame size"));
        }
        let size = size as usize + 1;
        let count = r.read_u32(4)? as usize + 1;
        if count > MAX_SETS {
            return Err(UnsupportedFeature(
                "more than three XLL channel sets".into(),
            ));
        }
        let segments = 1_usize << r.read_u32(4)?;
        let segment_samples = 1_usize << r.read_u32(4)?;
        if !(2..=512).contains(&segment_samples)
            || segments > 1024
            || segments * segment_samples > 65536
        {
            return Err(InvalidData("invalid XLL segment dimensions"));
        }
        let size_bits = r.read_u32(5)? + 1;
        let band_crc = r.read_u32(2)?;
        let split = r.read_bool()?;
        let mask_bits = r.read_u32(5)? + 1;
        if split && r.position() + 4 > end {
            return Err(InvalidData("short XLL common header"));
        }
        let fixed_split = if split { r.read_u32(4)? } else { 0 };
        let mut frame = Self {
            size,
            count,
            segments,
            segment_samples,
            size_bits,
            band_crc,
            split,
            mask_bits,
            fixed_split,
            body: header,
            ..Self::default()
        };
        let mut offset = 0;
        for i in 0..count {
            if frame.body + 2 > size {
                return Err(InvalidData("missing XLL set header"));
            }
            let rest = &data[frame.body..];
            let bytes = BitReader::new(rest).read_u32(10)? as usize + 1;
            if bytes < 3 || frame.body + bytes > size {
                return Err(InvalidData("invalid XLL set header size"));
            }
            let sub = checked(rest.get(..bytes).ok_or(NeedMoreData)?, strict)?;
            frame
                .read_set(sub, i, offset)
                .map_err(|error| match error {
                    NeedMoreData => InvalidData("short XLL set header"),
                    e => e,
                })?;
            offset += frame.sets[i].channels;
            frame.body += bytes;
        }
        for i in (1..count).rev() {
            let (lower, higher) = frame.sets[..count].split_at_mut(i + 1);
            let set = &mut lower[i];
            if set.mix.embedded
                && let Some(next) = higher.iter().find(|s| s.mix.embedded)
            {
                set.mix.prescale(&next.mix, set.hier_ofs, set.channels);
            }
        }
        Ok(frame)
    }

    fn read_set(&mut self, sub: &[u8], index: usize, offset: usize) -> Result<()> {
        let mut r = BitReader::new(sub);
        r.skip(10)?;
        let set = &mut self.sets[index];
        set.hier_ofs = offset;
        let channels = r.read_u32(4)? as usize + 1;
        if channels > 8 {
            return Err(UnsupportedFeature(
                "more than eight channels in an XLL set".into(),
            ));
        }
        set.channels = channels;
        set.direct = r.read_u32(channels as u32)?;
        let bits = r.read_u32(5)? + 1;
        let storage = r.read_u32(5)? + 1;
        let rate = RATES[r.read_u32(4)? as usize];
        if !matches!(storage, 16 | 20 | 24) {
            return Err(UnsupportedFeature("XLL storage width".into()));
        }
        if bits > storage {
            return Err(InvalidData("XLL PCM resolution exceeds storage"));
        }
        if r.read_u32(4)? != 0 {
            return Err(UnsupportedFeature(
                "XLL interpolation or replacement set".into(),
            ));
        }
        let primary = r.read_bool()?;
        if primary != (index == 0) {
            return Err(InvalidData("invalid XLL primary set"));
        }
        let coefficients = r.read_bool()?;
        set.mix.embedded = coefficients && r.read_bool()?;
        let rows = if primary && coefficients {
            let mode = r.read_u32(3)? as usize;
            set.mix.stereo = matches!(mode, 1 | 2);
            Some(
                *[1, 2, 2, 3, 3, 4, 4]
                    .get(mode)
                    .ok_or(InvalidData("reserved XLL downmix"))?,
            )
        } else {
            None
        };
        if !r.read_bool()? && self.count > 1 {
            return Err(UnsupportedFeature("non-hierarchical XLL sets".into()));
        }
        if coefficients {
            set.mix.read(&mut r, channels, offset, rows)?;
        }
        if !r.read_bool()? {
            return Err(UnsupportedFeature("XLL polar speaker positions".into()));
        }
        set.mask = r.read_u32(self.mask_bits)?;
        if set.mask.count_ones() as usize != channels || self.format.mask & set.mask != 0 {
            return Err(InvalidData("invalid or overlapping XLL channel masks"));
        }
        let mut mask = set.mask;
        for id in &mut set.speakers[..channels] {
            *id = mask.trailing_zeros() as usize;
            mask &= mask - 1;
        }
        if rate > 192000 || (rate > 96000 && r.read_bool()?) {
            return Err(UnsupportedFeature("four-band XLL".into()));
        }
        let bands = if rate > 96000 { 2 } else { 1 };
        if index == 0 {
            self.format = Format {
                rate,
                bits,
                storage,
                mask: 0,
                samples: self.segment_samples * self.segments * bands,
            };
        } else if (rate, bits, storage) != (self.format.rate, self.format.bits, self.format.storage)
        {
            return Err(UnsupportedFeature("heterogeneous XLL channel sets".into()));
        }
        self.format.mask |= set.mask;
        for (number, band) in set.bands[..bands].iter_mut().enumerate() {
            band.prediction = Prediction::read(&mut r, channels)?;
            if band
                .prediction
                .orders
                .iter()
                .any(|&v| usize::from(v) > self.segment_samples)
            {
                return Err(InvalidData("XLL predictor longer than segment"));
            }
            band.embedded = set.mix.embedded && (number == 0 || r.read_bool()?);
            let split = if number == 0 {
                self.split
            } else {
                r.read_bool()?
            };
            if split {
                band.lsb_bytes = r.read_u32(self.size_bits)? as usize;
                if band.lsb_bytes > self.size {
                    return Err(InvalidData("invalid XLL LSB size"));
                }
                for v in &mut band.low[..channels] {
                    *v = r.read_u32(4)?;
                    if *v != 0 && band.lsb_bytes == 0 {
                        return Err(InvalidData("missing XLL LSB data"));
                    }
                }
            }
            let adjust = if number == 0 {
                self.split
            } else {
                r.read_bool()?
            };
            if adjust {
                for v in &mut band.adjust[..channels] {
                    *v = r.read_u32(4)?;
                }
            }
        }
        Ok(())
    }

    pub fn has_residual(&self) -> bool {
        self.sets[..self.count]
            .iter()
            .any(|s| s.direct != (1 << s.channels) - 1)
    }

    pub fn prepare(&self, buffers: &mut Buffers) {
        let n = self.format.band_samples();
        for (set, planes) in self.sets[..self.count].iter().zip(buffers) {
            for (band, p) in set.bands[..self.format.bands()].iter().zip(planes) {
                p.msb.resize_with(set.channels, Vec::new);
                p.lsb.resize_with(set.channels, Vec::new);
                for ch in 0..set.channels {
                    p.msb[ch].resize(n, 0);
                    if band.low[ch] != 0 {
                        p.lsb[ch].resize(n, 0);
                    }
                }
                p.history.fill([0; 8]);
                p.entropy = Entropy::default();
            }
        }
    }

    pub fn read_data(&self, data: &[u8], buffers: &mut Buffers, strict: bool) -> Result<()> {
        let entries = self.count * self.segments * self.format.bands();
        if entries > 1024 {
            return Err(InvalidData("too many XLL NAVI entries"));
        }
        let bytes = (entries * self.size_bits as usize).div_ceil(8) + 2;
        let (table, mut payload) = data
            .get(self.body..self.size)
            .ok_or(NeedMoreData)?
            .split_at_checked(bytes)
            .ok_or(NeedMoreData)?;
        let mut nav = BitReader::new(checked(table, strict)?);
        self.prepare(buffers);
        let width = if self.format.storage == 16 && self.count == 1 && self.format.bands() == 1 {
            4
        } else {
            5
        };
        // All supported sets have equal band counts. A NAVI entry describes
        // the complete MSB + LSB segment, including its optional checksums.
        for number in 0..self.format.bands() {
            for segment in 0..self.segments {
                for (set, channels) in self.sets[..self.count].iter().zip(&mut *buffers) {
                    let length = nav.read_u32(self.size_bits)?;
                    if length >= self.size as u32 {
                        return Err(InvalidData("invalid XLL NAVI length"));
                    }
                    let (block, rest) = payload
                        .split_at_checked(length as usize + 1)
                        .ok_or(NeedMoreData)?;
                    payload = rest;
                    let band = &set.bands[number];
                    let planes = &mut channels[number];
                    let (msb, lsb) = band.parts(block, number, self.band_crc, strict)?;
                    let count = self.segment_samples;
                    let start = segment * count;
                    let mut r = BitReader::new(msb);
                    planes.entropy.read(
                        &mut r,
                        segment == 0,
                        width,
                        &band.prediction.orders[..set.channels],
                        start,
                        count,
                        &mut planes.msb,
                    )?;
                    if number == 1 && segment == 0 {
                        // §8.5.2.4. One width for all seven signed values
                        // per channel, following the MSB entropy codes.
                        let bits = r.read_u32(5)? + 1;
                        for history in &mut planes.history[..set.channels] {
                            for v in &mut history[1..] {
                                *v = ((r.read_u32(bits)? << (32 - bits)) as i32) >> (32 - bits);
                            }
                        }
                    }
                    let mut r = BitReader::new(lsb);
                    for (ch, plane) in planes.lsb.iter_mut().enumerate() {
                        if band.low[ch] != 0 {
                            for x in &mut plane[start..start + count] {
                                *x = r.read_u32(band.low[ch])? as i32;
                            }
                        }
                    }
                }
            }
        }
        // A two-byte trailer and up to three bytes of dword padding follow the
        // XLL payload (see FFmpeg dca_xll.c). The trailer carries a parity or
        // checksum value and is not required to be zero.
        if payload.len() > 5 {
            return Err(UnsupportedFeature("XLL additional extension data".into()));
        }
        Ok(())
    }
}

impl Band {
    fn parts<'a>(
        &self,
        data: &'a [u8],
        number: usize,
        crc: u32,
        strict: bool,
    ) -> Result<(&'a [u8], &'a [u8])> {
        // Table 8-2. Band 0 can carry separate checksums. An extension
        // band carries a single checksum over the entire segment.
        let data = if number != 0 && crc == 3 {
            checked(data, strict)?
        } else {
            data
        };
        let low_crc = number == 0 && crc >= 2 && self.lsb_bytes > 0;
        let split = data
            .len()
            .checked_sub(self.lsb_bytes + 2 * usize::from(low_crc))
            .ok_or(InvalidData("invalid XLL LSB position"))?;
        let (high, low) = data.split_at(split);
        let high = if number == 0 && crc != 0 {
            checked(high, strict)?
        } else {
            high
        };
        let low = if low_crc { checked(low, strict)? } else { low };
        Ok((high, low))
    }

    pub fn filter(&self, samples: &mut Samples, n: usize) -> Result<()> {
        self.prediction.apply(&mut samples.msb, n)
    }
}

impl Samples {
    pub fn reset(&mut self) {
        self.entropy = Entropy::default();
        self.history.fill([0; 8]);
        for plane in self.msb.iter_mut().chain(&mut self.lsb) {
            plane.fill(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trailer_frame(len: usize) -> Frame {
        Frame {
            count: 0,
            size: len,
            body: 2,
            ..Default::default()
        }
    }

    #[test]
    fn xll_trailer_allows_non_zero_bytes_and_up_to_five_bytes_of_padding() {
        // A two-byte trailer followed by up to three dword alignment bytes;
        // real Master Audio streams do not fill them with zeros.
        let mut data = vec![0u8; 2];
        data.extend_from_slice(&[0x12, 0x34, 0xaa, 0xbb, 0xcc]);
        let mut buffers = Buffers::default();
        assert!(
            trailer_frame(data.len())
                .read_data(&data, &mut buffers, false)
                .is_ok()
        );

        // Two header bytes, the two-byte trailer, and six payload bytes: more
        // than the five bytes a trailer plus dword padding can occupy.
        let mut longer = vec![0u8; 2];
        longer.extend_from_slice(&[0x12, 0x34, 1, 2, 3, 4, 5, 6]);
        assert!(matches!(
            trailer_frame(longer.len()).read_data(&longer, &mut buffers, false),
            Err(UnsupportedFeature(_))
        ));
    }
}
