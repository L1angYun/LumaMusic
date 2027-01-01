//! Bounded ACE stream codes (ETSI TS 103 491 §§8.2–8.3).
use crate::{CodecError, bitstream::BitReader};

type Result<T> = std::result::Result<T, CodecError>;
const BAD: CodecError = CodecError::InvalidData("invalid DTS-UHD ACE code");

/// Each stream has its own byte budget. No read can borrow a bit from the
/// next channel set, including the extension of a variable-length code.
#[derive(Clone)]
pub(super) struct Bits<'a>(BitReader<'a>);

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self(BitReader::new(data))
    }

    pub(super) fn position(&self) -> usize {
        self.0.position()
    }

    pub(super) fn remaining(&self) -> usize {
        self.0.remaining()
    }

    pub(super) fn align(&mut self) -> Result<()> {
        self.0.align()
    }

    #[inline]
    pub(super) fn flag(&mut self) -> Result<bool> {
        self.0.read_bool()
    }

    #[inline]
    pub(super) fn uint(&mut self, width: usize) -> Result<usize> {
        if width <= 32 {
            return Ok(self.0.read_u32(width as u32)? as usize);
        }
        if width > usize::BITS as usize {
            return Err(BAD);
        }
        if width > self.remaining() {
            return Err(CodecError::NeedMoreData);
        }
        let high = u64::from(self.0.read_u32((width - 32) as u32)?);
        Ok(((high << 32) | u64::from(self.0.read_u32(32)?)) as usize)
    }

    /// The last symbol has no terminating one.
    pub(super) fn unary(&mut self, alpha: usize) -> Result<usize> {
        let mut n = 0;
        while n < alpha.saturating_sub(1) && !self.flag()? {
            n += 1;
        }
        Ok(n)
    }

    /// Truncated binary. The first 2^width-alpha symbols save one bit.
    pub(super) fn uniform(&mut self, alpha: usize) -> Result<usize> {
        if alpha <= 1 {
            return Ok(0);
        }
        let width = (usize::BITS - (alpha - 1).leading_zeros()) as usize;
        if alpha.is_power_of_two() {
            return self.uint(width);
        }
        // 2^width itself need not fit when decoding a large pyramid index.
        let gap = ((1_u128 << width) - alpha as u128) as usize;
        let prefix = self.uint(width - 1)?;
        if prefix < gap {
            Ok(prefix)
        } else {
            Ok(((prefix << 1) | self.uint(1)?) - gap)
        }
    }

    /// ACE transmits the binary remainder before the unary quotient.
    pub(super) fn golomb(&mut self, alpha: usize, k: usize) -> Result<usize> {
        if alpha <= 1 {
            return Ok(0);
        }
        if k >= (alpha - 1).ilog2() as usize {
            return self.uniform(alpha);
        }
        let low = self.uint(k)?;
        let high = self.unary(1 + ((alpha - 1) >> k))?;
        let value = low | (high << k);
        (value < alpha).then_some(value).ok_or(BAD)
    }

    pub(super) fn limited(&mut self, alpha: usize, k: usize, limit: usize) -> Result<usize> {
        if alpha <= 1 || k >= usize::BITS as usize {
            return self.uniform(alpha);
        }
        let limit = limit.max(1 << k).min(alpha - 1);
        let value = self.golomb(limit + 1, k)?;
        if value == limit {
            Ok(limit + self.uniform(alpha - limit)?)
        } else {
            Ok(value)
        }
    }

    /// Only an all-ones field continues to the next resolution (table 8-16).
    pub(super) fn limits(&mut self, widths: &[usize]) -> Result<usize> {
        let mut result = 0usize;
        for &width in widths {
            let field = self.uint(width)?;
            result = result.checked_add(field).ok_or(BAD)?;
            if field as u128 + 1 < (1_u128 << width) {
                break;
            }
        }
        Ok(result)
    }

    /// Table 8-15. Each escape selector replaces one of the largest primary
    /// symbols. The extended alphabet starts after the entire primary table.
    pub(super) fn vlc(&mut self, primary: &[usize], escapes: &[usize]) -> Result<usize> {
        fn base(widths: &[usize]) -> Result<usize> {
            widths.iter().try_fold(0usize, |total, &width| {
                if width >= usize::BITS as usize {
                    return Err(BAD);
                }
                total.checked_add(1 << width).ok_or(BAD)
            })
        }
        let index = self.unary(primary.len())?;
        let width = *primary.get(index).ok_or(BAD)?;
        let value = base(&primary[..index])?
            .checked_add(self.uint(width)?)
            .ok_or(BAD)?;
        let alpha = base(primary)?;
        let first_escape = alpha.checked_sub(escapes.len()).ok_or(BAD)?;
        if value < first_escape {
            return Ok(value);
        }
        let i = value - first_escape;
        let extra = self.uint(*escapes.get(i).ok_or(BAD)?)?;
        alpha
            .checked_add(base(&escapes[..i])?)
            .and_then(|v| v.checked_add(extra))
            .ok_or(BAD)
    }
}

/// Signed residuals with either the negative or positive value first.
pub(super) fn neg(value: usize) -> i32 {
    (value >> 1) as i32 ^ -((value & 1) as i32)
}

pub(super) fn pos(value: usize) -> i32 {
    neg(value).wrapping_neg()
}

/// Table 8-22. Alternate around the centre while both sides are available,
/// then continue along the longer side. The upper half mirrors the lower.
pub(super) fn center(alpha: usize, c: usize, y: usize) -> Result<usize> {
    if c >= alpha || y >= alpha {
        return Err(BAD);
    }
    let end = alpha - 1;
    let pivot = c.min(end - c);
    let v = if y > 2 * pivot {
        y
    } else if y & 1 == 0 {
        pivot - y / 2
    } else {
        pivot + y.div_ceil(2)
    };
    Ok(if c == pivot { v } else { end - v })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_binary_and_unary_are_prefix_bounded() -> Result<()> {
        let mut b = Bits::new(&[0b0001_0111]);
        assert_eq!(b.unary(1)?, 0);
        assert_eq!(b.uniform(0)?, 0);
        assert_eq!(b.unary(4)?, 3);
        assert_eq!(b.position(), 3);
        assert_eq!(b.unary(4)?, 0);
        assert_eq!(b.uniform(3)?, 0);
        assert_eq!(b.uniform(3)?, 2);
        assert_eq!(b.remaining(), 1);
        assert!(matches!(b.uniform(3), Err(CodecError::NeedMoreData)));
        Ok(())
    }

    #[test]
    fn golomb_remainder_precedes_quotient_and_escape() -> Result<()> {
        // low=2, unary=2, then low=1, unary=3 (last), escape=5.
        let mut b = Bits::new(&[0b10_001_1_00, 0b0_101_0000]);
        assert_eq!(b.golomb(32, 2)?, 10);
        assert_eq!(b.limited(15, 1, 7)?, 12);
        assert_eq!(b.position(), 12);
        b.align()?;
        assert_eq!(b.remaining(), 0);
        Ok(())
    }

    #[test]
    fn vlc_escape_and_limit_continuation() -> Result<()> {
        // Widths 0,2 give a primary alphabet of 5. Its last selector
        // reaches the second escape segment, which begins at 5 + 2.
        let mut b = Bits::new(&[0b0_11_10_11_0, 0]);
        assert_eq!(b.vlc(&[0, 2], &[1, 2])?, 9);
        assert_eq!(b.limits(&[1, 1, 2, 2, 2, 4, 4, 16])?, 2);
        assert_eq!(b.position(), 9);
        assert!(b.vlc(&[], &[]).is_err());
        assert!(b.uint(usize::MAX).is_err());
        Ok(())
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn unaligned_wide_values_stay_inside_stream() -> Result<()> {
        let bytes = [0x81, 0, 0, 0, 0, 0, 0, 0, 0xff];
        let mut b = Bits::new(&bytes);
        assert_eq!(b.uint(4)?, 8);
        assert_eq!(b.uint(64)?, 0x1000_0000_0000_000f);
        assert!(b.uint(42).is_err());
        assert_eq!(b.remaining(), 4);
        assert_eq!(Bits::new(&[255; 8]).uniform(usize::MAX)?, usize::MAX - 1);
        Ok(())
    }

    #[test]
    fn rice_sign_and_asymmetric_center_order() -> Result<()> {
        assert_eq!([0, 1, 2, 3, 4].map(neg), [0, -1, 1, -2, 2]);
        assert_eq!([0, 1, 2, 3, 4].map(pos), [0, 1, -1, 2, -2]);
        for (i, value) in [2, 3, 1, 4, 0, 5, 6, 7].into_iter().enumerate() {
            assert_eq!(center(8, 2, i)?, value);
            assert_eq!(center(8, 5, i)?, 7 - value);
        }
        assert!(center(0, 0, 0).is_err());
        Ok(())
    }
}
