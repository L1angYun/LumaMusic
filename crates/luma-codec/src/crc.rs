//! MSB-first, unreflected CRCs without a final XOR.

fn crc16(data: &[u8], mut remainder: u16, polynomial: u16) -> u16 {
    for &byte in data {
        remainder ^= u16::from(byte) << 8;
        for _ in 0..8 {
            let feedback = if remainder & 0x8000 != 0 {
                polynomial
            } else {
                0
            };
            remainder = (remainder << 1) ^ feedback;
        }
    }
    remainder
}

/// ETSI TS 103 190-1 G.4.2. Include frame_size, exclude sync_word.
pub fn ac4_crc16(data: &[u8]) -> u16 {
    crc16(data, 0, 0x8005)
}

/// CRC-16/CCITT-FALSE for DTS header checks.
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    crc16(data, 0xffff, 0x1021)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msb_first_check_values_and_zero_residues() {
        assert_eq!(ac4_crc16(b"123456789"), 0xfee8);
        assert_eq!(ac4_crc16(b"123456789\xfe\xe8"), 0);
        assert_eq!(crc16_ccitt(b"123456789"), 0x29b1);
        assert_eq!(crc16_ccitt(b"123456789\x29\xb1"), 0);
    }
}
