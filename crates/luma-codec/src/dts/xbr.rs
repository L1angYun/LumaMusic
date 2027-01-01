//! DTS-HD High Resolution subband residuals (TS 102 114 §6.3).
use super::{
    core::{dequantize, quantized},
    core_tables::{SCALE6, SCALE7, STEP_LOSSLESS},
};
use crate::{CodecError, bitstream::BitReader, crc::crc16_ccitt};

type Transients = [[u8; 32]; 8];

#[derive(Clone, Copy, Default)]
struct Band {
    allocation: u8,
    transient: u8,
    scale: [i32; 2],
}

/// Parameters shared by all XBR channel sets with the underlying Core.
#[derive(Clone, Copy)]
pub(super) struct CoreSyntax {
    pub aspf: bool,
    pub scale7: [bool; 8],
}

#[cfg(test)]
fn decode(
    data: &[u8],
    strict_crc: bool,
    counts: &[usize],
    transients: &[Transients],
    channels: &mut [Vec<[i32; 64]>],
) -> Result<(), CodecError> {
    decode_with_core(data, strict_crc, counts, transients, channels, None)
}

pub(super) fn decode_with_core(
    data: &[u8],
    strict_crc: bool,
    counts: &[usize],
    transients: &[Transients],
    channels: &mut [Vec<[i32; 64]>],
    syntax: Option<CoreSyntax>,
) -> Result<(), CodecError> {
    use CodecError::{InvalidData, NeedMoreData};
    if !(1..=8).contains(&channels.len())
        || !(1..=16).contains(&counts.len())
        || counts.len() > transients.len()
        || counts.iter().any(|n| !(1..=4).contains(n))
    {
        return Err(InvalidData("invalid XBR frame geometry"));
    }
    let blocks = counts.iter().sum::<usize>() * 8;
    if blocks > 128 || channels.iter().any(|c| c.len() < blocks) {
        return Err(InvalidData("XBR exceeds Core frame"));
    }
    // Tables 6-12/13. The header CRC excludes the four-byte sync word.
    let mut r = BitReader::new(data);
    if r.read_u32(32)? != 0x655e_315e {
        return Err(CodecError::InvalidSync);
    }
    let header = r.read_u32(6)? as usize + 1;
    let sets = r.read_u32(2)? as usize + 1;
    if header < 10 {
        return Err(InvalidData("short DTS-HD XBR header"));
    }
    let (head, mut payload) = data.split_at_checked(header).ok_or(NeedMoreData)?;
    if strict_crc && crc16_ccitt(&head[4..]) != 0 {
        return Err(CodecError::ChecksumMismatch);
    }
    let mut r = BitReader::new(&head[5..header - 2]);
    let mut lengths = [0usize; 4];
    for n in &mut lengths[..sets] {
        *n = r.read_u32(14)? as usize + 1;
    }
    let use_transients = r.read_bool()?;
    let mut channel = 0;
    for &len in &lengths[..sets] {
        let width = r.read_u32(3)? as usize + 1;
        let bits = r.read_u32(2)? + 5;
        let output = channels
            .get_mut(channel..channel + width)
            .ok_or(InvalidData("XBR set exceeds Core channel count"))?;
        let mut active = [0usize; 8];
        for n in &mut active[..width] {
            *n = r.read_u32(bits)? as usize + 1;
            if *n > 64 {
                return Err(InvalidData("XBR subband count exceeds 64"));
            }
        }
        let (set, next) = payload.split_at_checked(len).ok_or(NeedMoreData)?;
        payload = next;
        let mut reader = BitReader::new(set);
        let mut start = 0;
        for (&count, tm) in counts.iter().zip(transients) {
            let mut bands = [[Band::default(); 64]; 8];
            let mut fields = [0; 8];
            // Table 6-14. Allocation widths and scale widths each precede
            // the corresponding values for all channels in the set.
            for v in &mut fields[..width] {
                *v = reader.read_u32(2)? + 2;
            }
            for ch in 0..width {
                for band in &mut bands[ch][..active[ch]] {
                    band.allocation = reader.read_u32(fields[ch])? as u8;
                    if band.allocation as usize >= STEP_LOSSLESS.len() {
                        return Err(InvalidData("invalid DTS-HD XBR allocation"));
                    }
                }
            }
            for v in &mut fields[..width] {
                *v = reader.read_u32(3)?;
                if *v == 0 {
                    return Err(InvalidData("zero DTS-HD XBR scale width"));
                }
            }
            for ch in 0..width {
                let bits = fields[ch];
                // Scale index width can shrink even when SHUFF still selects
                // the 7-bit table. Prefer the original Core selector.
                let high = syntax.map_or(bits == 7, |s| s.scale7[channel + ch]);
                let table: &[i32] = if high { &SCALE7 } else { &SCALE6 };
                for (b, band) in bands[ch][..active[ch]].iter_mut().enumerate() {
                    if band.allocation == 0 {
                        continue;
                    }
                    if use_transients && b < 32 {
                        band.transient = tm[channel + ch][b];
                    }
                    for index in 0..=usize::from(band.transient != 0) {
                        band.scale[index] = *table
                            .get(reader.read_u32(bits)? as usize)
                            .ok_or(InvalidData("invalid DTS-HD XBR scale"))?;
                    }
                }
            }
            // Tables 6-15/16. Quantizers are always block or fixed-width.
            // Accumulate only on the current subframe, outside ADPCM history.
            for sub in 0..count {
                for (ch, out) in output.iter_mut().enumerate() {
                    for (b, band) in bands[ch][..active[ch]].iter().enumerate() {
                        let a = band.allocation as usize;
                        if a == 0 {
                            continue;
                        }
                        let after = band.transient != 0 && sub >= band.transient as usize;
                        let gain = band.scale[usize::from(after)];
                        let samples = quantized(&mut reader, a, 7)?;
                        for (block, q) in out[start..start + 8].iter_mut().zip(samples) {
                            block[b] += dequantize(q, STEP_LOSSLESS[a], gain);
                        }
                    }
                }
                start += 8;
                let dsync = sub + 1 == count
                    || match syntax {
                        Some(s) => s.aspf,
                        None => reader.clone().read_u32(16)? == 0xffff,
                    };
                if dsync && reader.read_u32(16)? != 0xffff {
                    return Err(InvalidData("DTS-HD XBR DSYNC"));
                }
            }
        }
        channel += width;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(bits: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (i, b) in bits.bytes().filter(u8::is_ascii_digit).enumerate() {
            if i % 8 == 0 {
                bytes.push(0);
            }
            bytes[i / 8] |= (b - b'0') << (7 - i % 8);
        }
        bytes
    }

    fn frame(sets: &[Vec<u8>]) -> Vec<u8> {
        let sizes: String = sets
            .iter()
            .map(|s| format!("{:014b}", s.len() - 1))
            .collect();
        let mut data = packed(&format!(
            "{:032b} 001111 {:02b} {sizes} 1 {}",
            0x655e_315eu32,
            sets.len() - 1,
            "000 00 00000 ".repeat(sets.len())
        ));
        data.resize(14, 0);
        data.extend(crc16_ccitt(&data[4..]).to_be_bytes());
        for bytes in sets {
            data.extend(bytes);
        }
        data
    }

    #[test]
    fn separate_channel_sets_refine_only_their_own_bands() {
        // 3-level block quantizer. Code 41 emits a unit pulse, code 40
        // emits four zeros. The second channel has signed 5-bit residuals.
        let left = packed("00 01 110 110011 0101001 0101000 1111111111111111");
        let right = packed(&format!(
            "10 1000 111 1100110 10000 01111 {} 1111111111111111",
            "0".repeat(30)
        ));
        let data = frame(&[left, right]);
        let mut channels = vec![vec![[7; 64]; 8]; 2];
        let zeros = [[[0; 32]; 8]];
        decode(&data, true, &[1], &zeros, &mut channels).unwrap();
        assert_eq!(channels[0][0][0], 512_868);
        assert_eq!(channels[0][1][0], 7);
        assert_eq!(channels[1][0][0], 7 - 512_861);
        assert_eq!(channels[1][1][0], 7 + 480_807);
        assert!(
            channels
                .iter()
                .flatten()
                .all(|b| b[1..].iter().all(|&x| x == 7))
        );
        for end in 0..data.len() {
            assert!(decode(&data[..end], false, &[1], &zeros, &mut channels).is_err());
        }
    }

    #[test]
    fn core_scale_selector_and_sync_policy_override_inference() {
        // SHUFF=6 still selects the 7-bit table when all indices fit in
        // six bits. With ASPF=0, a leading -1 in the second group is data.
        let body = packed(&format!(
            "10 1000 110 110011 00001 {} {} 1111111111111111",
            "0".repeat(35),
            "1".repeat(40)
        ));
        let data = frame(&[body]);
        let mut channels = vec![vec![[0; 64]; 16]];
        let tm = [[[0; 32]; 8]];
        let syntax = CoreSyntax {
            aspf: false,
            scale7: [true; 8],
        };
        decode_with_core(&data, true, &[2], &tm, &mut channels, Some(syntax)).unwrap();
        assert_eq!(channels[0][0][0], 50);
        assert_eq!(channels[0][8][0], -50);
        let syntax = CoreSyntax {
            aspf: true,
            ..syntax
        };
        assert!(decode_with_core(&data, true, &[2], &tm, &mut channels, Some(syntax)).is_err());
    }

    #[test]
    fn invalid_dimensions_and_reserved_quantizers_are_rejected() {
        let mut ch = vec![vec![[0; 64]; 8]];
        let tm = [[[0; 32]; 8]];
        for payload in ["11 11011 110", "00 01 000", "00 01 110 111111"] {
            let data = frame(&[packed(&format!("{payload} {}", "1".repeat(32)))]);
            assert!(matches!(
                decode(&data, true, &[1], &tm, &mut ch),
                Err(CodecError::InvalidData(_))
            ));
        }
        let data = frame(&[packed("00 00 110 1111111111111111")]);
        for count in [0, 2, 5] {
            assert!(decode(&data, true, &[count], &tm, &mut ch).is_err());
        }
        assert!(decode(&data, true, &[1], &[], &mut ch).is_err());
        decode(&data, true, &[1], &tm, &mut ch).unwrap();
    }

    #[test]
    fn transients_switch_scales_and_each_subframe_requires_dsync() {
        let mut tm = [[[0; 32]; 8]];
        tm[0][0][0] = 1;
        for marker in ["", "1111111111111111"] {
            let body = packed(&format!(
                "00 01 110 110011 000000 0101001 0101000 {marker} 0101001 0101000 1111111111111111"
            ));
            let mut data = frame(&[body]);
            let mut channels = vec![vec![[0; 64]; 16]];
            decode(&data, true, &[2], &tm, &mut channels).unwrap();
            assert_eq!(channels[0][0][0], 512_861);
            assert_eq!(channels[0][8][0], 1);
            data[15] ^= 1;
            assert!(matches!(
                decode(&data, true, &[2], &tm, &mut channels),
                Err(CodecError::ChecksumMismatch)
            ));
            decode(&data, false, &[2], &tm, &mut channels).unwrap();
            let last = data.len() - 2;
            data[last] ^= 1;
            assert!(decode(&data, false, &[2], &tm, &mut channels).is_err());
        }
    }
}
