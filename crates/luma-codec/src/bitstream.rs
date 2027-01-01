//! MSB-first reads from borrowed bytes. DTS word conversion is done on refill.
use crate::CodecError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packing {
    Be16,
    Le16,
    Be14,
    Le14,
}

#[derive(Debug, Clone)]
pub struct BitReader<'a> {
    bytes: &'a [u8],
    packing: Packing,
    // The next bit is the most significant bit of the valid low 'bits' bits.
    cache: u64,
    bits: u32,
    position: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self::with_packing(bytes, Packing::Be16)
    }

    pub fn with_packing(bytes: &'a [u8], packing: Packing) -> Self {
        Self {
            bytes,
            packing,
            cache: 0,
            bits: 0,
            position: 0,
        }
    }

    pub fn position(&self) -> usize {
        self.position
    }

    /// Logical bits, excluding DTS padding and incomplete packed words.
    pub fn remaining(&self) -> usize {
        let tail = match self.packing {
            Packing::Be16 => self.bytes.len().saturating_mul(8),
            Packing::Le16 => (self.bytes.len() / 2).saturating_mul(16),
            Packing::Be14 | Packing::Le14 => (self.bytes.len() / 2).saturating_mul(14),
        };
        tail.saturating_add(self.bits as usize)
    }

    fn refill(&mut self) -> Result<(), CodecError> {
        // Called only with < 32 live bits, so appending a word cannot lose data.
        if self.packing == Packing::Be16 {
            if self.bits == 0
                && let Some((word, rest)) = self.bytes.split_first_chunk::<8>()
            {
                self.cache = u64::from_be_bytes(*word);
                self.bits = 64;
                self.bytes = rest;
                return Ok(());
            }
            if let Some((word, rest)) = self.bytes.split_first_chunk::<4>() {
                self.cache = (self.cache << 32) | u64::from(u32::from_be_bytes(*word));
                self.bits += 32;
                self.bytes = rest;
                return Ok(());
            }
            let (&byte, rest) = self.bytes.split_first().ok_or(CodecError::NeedMoreData)?;
            self.bytes = rest;
            self.cache = (self.cache << 8) | u64::from(byte);
            self.bits += 8;
        } else {
            let (word, rest) = self
                .bytes
                .split_first_chunk::<2>()
                .ok_or(CodecError::NeedMoreData)?;
            self.bytes = rest;
            let raw = match self.packing {
                Packing::Le14 | Packing::Le16 => u16::from_le_bytes(*word),
                _ => u16::from_be_bytes(*word),
            };
            let width = if self.packing == Packing::Le16 {
                16
            } else {
                14
            };
            self.cache = (self.cache << width) | (u64::from(raw) & ((1 << width) - 1));
            self.bits += width;
        }
        Ok(())
    }

    pub fn read_u32(&mut self, n: u32) -> Result<u32, CodecError> {
        if n > 32 {
            return Err(CodecError::InvalidData("bit field wider than 32 bits"));
        }
        while self.bits < n {
            self.refill()?;
        }
        self.position = self
            .position
            .checked_add(n as usize)
            .ok_or(CodecError::InvalidData("bit offset overflow"))?;
        self.bits -= n;
        Ok(((self.cache >> self.bits) & ((1u64 << n) - 1)) as u32)
    }

    pub fn read_bool(&mut self) -> Result<bool, CodecError> {
        Ok(self.read_u32(1)? != 0)
    }

    pub fn skip(&mut self, n: usize) -> Result<(), CodecError> {
        if n > self.remaining() {
            return Err(CodecError::NeedMoreData);
        }
        let cached = n.min(self.bits as usize);
        let (width, bytes) = match self.packing {
            Packing::Be16 => (8, 1),
            Packing::Le16 => (16, 2),
            Packing::Be14 | Packing::Le14 => (14, 2),
        };
        let words = (n - cached) / width;
        self.position = self
            .position
            .checked_add(cached + words * width)
            .ok_or(CodecError::InvalidData("bit offset overflow"))?;
        self.bits -= cached as u32;
        self.bytes = &self.bytes[words * bytes..];
        self.read_u32(((n - cached) % width) as u32)?;
        Ok(())
    }

    pub fn align(&mut self) -> Result<(), CodecError> {
        self.skip(self.position.wrapping_neg() & 7)
    }

    /// ETSI TS 103 190-1 §4.2.2. Each continuation adds a radix bias.
    pub fn variable_bits(&mut self, n: u32) -> Result<u32, CodecError> {
        if !(1..32).contains(&n) {
            return Err(CodecError::InvalidData("invalid extension group width"));
        }
        let overflow = || CodecError::InvalidData("variable_bits exceeds u32");
        let mut value = 0u32;
        loop {
            value = value.checked_add(self.read_u32(n)?).ok_or_else(overflow)?;
            if !self.read_bool()? {
                return Ok(value);
            }
            value = value
                .checked_add(1)
                .and_then(|v| v.checked_mul(1 << n))
                .ok_or_else(overflow)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_word_reads_and_non_consuming_errors() {
        let mut br = BitReader::new(&[
            0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32, 0x10, 0xab, 0xcd, 0xef,
        ]);
        assert_eq!(br.read_u32(0).unwrap(), 0);
        assert_eq!(br.read_u32(12).unwrap(), 0xfed);
        assert_eq!(br.read_u32(32).unwrap(), 0xcba98765);
        assert_eq!(br.read_u32(25).unwrap(), 0x864215);
        assert_eq!(br.position(), 69);
        assert!(br.read_u32(20).is_err());
        assert!(br.read_u32(33).is_err());
        assert!(br.skip(usize::MAX).is_err());
        br.align().unwrap();
        assert_eq!(br.read_u32(16).unwrap(), 0xcdef);
        assert!(br.read_bool().is_err());
    }

    #[test]
    fn skips_and_refills_match_msb_order_at_every_bit_offset() {
        let bytes: [u8; 41] = std::array::from_fn(|i| (i * 53 + 13) as u8);
        for offset in 0..bytes.len() * 8 {
            let mut bits = BitReader::new(&bytes);
            let first = offset.min(7);
            bits.read_u32(first as u32).unwrap();
            bits.skip(offset - first).unwrap();
            let n = (bytes.len() * 8 - offset).min(32);
            let expected = (offset..offset + n).fold(0_u32, |v, i| {
                (v << 1) | u32::from(bytes[i / 8] >> (7 - i % 8) & 1)
            });
            assert_eq!(
                bits.read_u32(n as u32).unwrap(),
                expected,
                "offset {offset}"
            );
            assert_eq!(bits.remaining(), bytes.len() * 8 - offset - n);
        }
    }

    #[test]
    fn packed_words_strip_sign_bits_before_concatenation() {
        for (packing, bytes) in [
            (Packing::Be14, [0x1f, 0xff, 0xe8, 0, 0x07, 0xf0]),
            (Packing::Le14, [0xff, 0x1f, 0, 0xe8, 0xf0, 0x07]),
        ] {
            let mut br = BitReader::with_packing(&bytes, packing);
            assert_eq!(br.read_u32(32).unwrap(), 0x7ffe8001);
            assert_eq!(br.remaining(), 10);
            assert_eq!(br.read_u32(10).unwrap(), 0x3f0);
        }
        let mut br = BitReader::with_packing(&[0xfe, 0x7f, 1, 0x80, 0], Packing::Le16);
        assert_eq!(br.read_u32(32).unwrap(), 0x7ffe8001);
        assert!(br.read_bool().is_err());
    }

    #[test]
    fn extension_bias_and_overflow() {
        // (01 + 1) * 4 + 10b
        assert_eq!(BitReader::new(&[0b0111_0000]).variable_bits(2).unwrap(), 10);
        assert!(BitReader::new(&[255; 80]).variable_bits(2).is_err());
        assert!(BitReader::new(&[0]).variable_bits(0).is_err());
        assert!(BitReader::new(&[0]).variable_bits(32).is_err());
    }
}
