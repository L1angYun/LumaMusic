//! Recognize DTS-CD carriers without claiming ordinary PCM WAV files.
use super::{Input, Result};
use crate::{CodecError, CodecError::UnsupportedFormat, dts::sync};
use std::io::{Read, Seek, SeekFrom};

/// Called just after RIFF and its size. Keep both the number of seeks and the
/// distance bounded on progressive inputs, even for bogus chunk lengths.
pub(super) fn identify(
    reader: &mut (impl Read + Seek),
    size: u32,
    byte_len: Option<u64>,
) -> Result<Input> {
    let limit = (u64::from(size) + 8).min(byte_len.unwrap_or(u64::MAX));
    let mut tag = [0; 4];
    if limit < 12 {
        return Err(UnsupportedFormat);
    }
    reader.read_exact(&mut tag)?;
    if &tag != b"WAVE" {
        return Err(UnsupportedFormat);
    }
    let mut pos = 12;
    for _ in 0..128 {
        if pos + 8 > limit.min(64 * 1024) {
            break;
        }
        reader.seek(SeekFrom::Start(pos))?;
        reader.read_exact(&mut tag)?;
        let mut size = [0; 4];
        reader.read_exact(&mut size)?;
        let len = u64::from(u32::from_le_bytes(size));
        let start = pos + 8;
        let end = start + len;
        if &tag == b"fmt " && len >= 16 && start + 16 <= limit {
            let mut fmt = [0; 16];
            reader.read_exact(&mut fmt)?;
            if fmt[..2] == 1u16.to_le_bytes()
                && (fmt[2..4] != 2u16.to_le_bytes() || fmt[14..] != 16u16.to_le_bytes())
            {
                // DTS-CD uses stereo 16-bit PCM words, including when only
                // fourteen bits of each word carry compressed data.
                return Err(UnsupportedFormat);
            }
        }
        if &tag == b"data" {
            let start = first_core(reader, start, end.min(limit))?;
            if end > limit {
                return Err(CodecError::InvalidData("DTS payload outside RIFF"));
            }
            return Ok(Input::RawDts {
                start,
                end: Some(end),
            });
        }
        // RIFF sizes exclude the pad byte on odd-length chunks.
        pos = end + (len & 1);
    }
    Err(UnsupportedFormat)
}

fn first_core(reader: &mut (impl Read + Seek), start: u64, end: u64) -> Result<u64> {
    // Only skip a short silent lead-in. Do not hunt for marker-like PCM in
    // arbitrary samples or inside metadata. A packed 14-bit header with CPF
    // fits in nine words.
    let mut prefix = [0; 64];
    let mut pos = start;
    while pos - start < 256 && end - pos >= 18 {
        let count = (end - pos).min(prefix.len() as u64) as usize;
        reader.read_exact(&mut prefix[..count])?;
        if let Some(n) = prefix[..count].iter().position(|&b| b != 0) {
            pos += n as u64;
            if end - pos >= 18 {
                reader.seek(SeekFrom::Start(pos))?;
                reader.read_exact(&mut prefix[..18])?;
                if matches!(sync::parse(&prefix[..18]), Ok(sync::DtsHeader::Core(_))) {
                    return Ok(pos);
                }
            }
            break;
        }
        pos += count as u64;
    }
    Err(UnsupportedFormat)
}

#[cfg(test)]
mod tests {
    use crate::{CodecError, CodecKind, probe};
    use std::io::Cursor;

    fn wave(data: &[u8]) -> Vec<u8> {
        let mut buf =
            b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0"
                .to_vec();
        buf.extend(b"JUNK\x03\0\0\0odd\0data");
        buf.extend((data.len() as u32).to_le_bytes());
        buf.extend(data);
        buf.extend(b"LIST\x04\0\0\0INFO");
        let size = buf.len() as u32 - 8;
        buf[4..8].copy_from_slice(&size.to_le_bytes());
        buf
    }

    #[test]
    fn reports_absolute_dts_offsets_and_stops_before_trailing_metadata() {
        let mut core = vec![
            0x7f, 0xfe, 0x80, 1, 0xfc, 0x3c, 5, 0xf2, 0x75, 0xe0, 3, 0xb8, 4,
        ];
        core.resize(96, 0);
        let mut data = vec![0; 48];
        data.extend(&core);
        data.extend([0; 2]);
        data.extend(&core);
        data.extend([0; 1024]);
        let file = wave(&data);
        let track = &probe::inspect(&file).unwrap().tracks[0];
        assert_eq!(track.descriptions[0].codec, Some(CodecKind::DtsCore));
        assert_eq!(track.frames.len(), 2);
        assert_eq!(track.frames[0].offset, 56 + 48);
        assert_eq!(track.frames[1].offset, 56 + 48 + 96 + 2);
        // An active transfer can have just the first frame buffered.
        assert!(probe::identify(&mut Cursor::new(&file[..56 + 48 + 96]), None).is_ok());
        data.push(1);
        assert!(matches!(
            probe::inspect(&wave(&data)),
            Err(CodecError::InvalidData(_))
        ));
        assert!(probe::inspect(&file[..file.len() - 13]).is_err());
    }

    #[test]
    fn unknown_length_padding_accepts_alignment_but_never_scans_for_later_sync() {
        for n in 0..=3 {
            let bytes = vec![0; n];
            assert_eq!(
                probe::skip_dts_padding(&mut Cursor::new(&bytes), 0, None, false).unwrap(),
                n as u64
            );
        }
        assert!(probe::skip_dts_padding(&mut Cursor::new([0; 4]), 0, None, false).is_err());
    }

    #[test]
    fn pcm_and_false_sync_stay_with_the_wave_decoder() {
        let mut data = [0; 100];
        for prefix in [b"\0\0\0\0", b"\x7f\xfe\x80\x01", b"\x5a\x5a\x5a\x5a"] {
            data[..4].copy_from_slice(prefix);
            assert!(matches!(
                probe::inspect(&wave(&data)),
                Err(CodecError::UnsupportedFormat)
            ));
        }
    }

    #[test]
    fn progressive_pcm_falls_back_on_short_or_silent_prefixes() {
        let mut pcm = wave(&[0; 8192]);
        for len in [8, 17, 40, 56, 56 + 256] {
            assert!(matches!(
                probe::identify(&mut Cursor::new(&pcm[..len]), None),
                Err(CodecError::UnsupportedFormat)
            ));
        }
        // A mono PCM carrier cannot be a DTS-CD. Leave the data unread.
        pcm[22..24].copy_from_slice(&1u16.to_le_bytes());
        let mut input = Cursor::new(pcm);
        assert!(matches!(
            probe::identify(&mut input, None),
            Err(CodecError::UnsupportedFormat)
        ));
        assert_eq!(input.position(), 36);
    }
}
