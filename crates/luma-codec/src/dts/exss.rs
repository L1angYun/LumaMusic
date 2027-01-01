//! DTS-HD asset navigation, ETSI TS 102 114 §7.5.
use super::sync;
use crate::{CodecError, DecodeConfig, bitstream::BitReader};

#[derive(Debug, Default)]
pub(super) struct Components<'a> {
    pub one_to_one: Option<bool>,
    pub core: Option<&'a [u8]>,
    pub xbr: Option<&'a [u8]>,
    pub xxch: Option<&'a [u8]>,
    pub x96: Option<&'a [u8]>,
    pub xll: Option<&'a [u8]>,
    pub xll_sync_present: bool,
    pub xll_delay_frames: u32,
    pub xll_sync_offset: Option<usize>,
    pub hd_stream_id: u32,
}

/// A compatible Core may precede the extension or be carried in its asset.
/// Use the physical frame boundary even for little-endian and 14-bit Core.
pub(super) struct AccessUnit<'a> {
    pub core: Option<(&'a [u8], sync::DtsCoreHeader)>,
    pub asset: Option<Components<'a>>,
}

impl<'a> AccessUnit<'a> {
    pub fn read(packet: &'a [u8], config: DecodeConfig) -> Result<Self, CodecError> {
        if packet.len() > config.max_packet_bytes {
            return Err(CodecError::InvalidData("oversized DTS access unit"));
        }
        let core = |data: &'a [u8]| {
            let sync::DtsHeader::Core(h) = sync::parse(data)? else {
                return Err(CodecError::UnsupportedFeature(
                    "DTS Core sync required".into(),
                ));
            };
            Ok((data.get(..h.frame_size).ok_or(CodecError::NeedMoreData)?, h))
        };
        if sync::detect(packet) == Some(sync::DtsSyncKind::Exss) {
            let asset = parse(packet, config.strict_crc)?;
            return Ok(Self {
                core: asset.core.map(core).transpose()?,
                asset: Some(asset),
            });
        }
        let (wire, h) = core(packet)?;
        let tail = &packet[h.frame_size..];
        let tail = &tail[tail.iter().take_while(|&&b| b == 0).count()..];
        let asset = (sync::detect(tail) == Some(sync::DtsSyncKind::Exss))
            .then(|| parse(tail, config.strict_crc))
            .transpose()?;
        Ok(Self {
            core: Some((wire, h)),
            asset,
        })
    }
}

/// Locate the primary asset of the default presentation. Every slice is
/// borrowed from the current ExSS, even when the packet contains later ones.
/// Component decoders check their own internal headers and CRCs.
pub(super) fn parse(data: &[u8], strict_crc: bool) -> Result<Components<'_>, CodecError> {
    let (h, width, mut r) = sync::exss_prefix(data, strict_crc)?;
    let mut payload = data
        .get(h.header_size..h.frame_size)
        .ok_or(CodecError::NeedMoreData)?;
    let mut presentations = 1;
    let mut assets = 1;
    let mut active = 0;
    let mut mixes = [0; 4];
    let mut configs = 0;
    let has_static = h.reference_clock.is_some();
    if has_static {
        if r.read_bool()? {
            r.skip(36)?;
        }
        presentations = r.read_u32(3)? as usize + 1;
        assets = r.read_u32(3)? as usize + 1;
        let mut streams = [0; 8];
        for mask in &mut streams[..presentations] {
            *mask = r.read_u32(u32::from(h.index) + 1)?;
        }
        for (i, &mask) in streams[..presentations].iter().enumerate() {
            for index in 0..=h.index {
                if mask & (1 << index) != 0 {
                    let selected = r.read_u32(8)?;
                    if i == 0 && index == h.index {
                        active = selected;
                    }
                }
            }
        }
        if r.read_bool()? {
            r.skip(2)?;
            let bits = (r.read_u32(2)? + 1) * 4;
            configs = r.read_u32(2)? as usize + 1;
            for n in &mut mixes[..configs] {
                *n = speakers(r.read_u32(bits)?);
                if *n == 0 {
                    return Err(CodecError::InvalidData("empty DTS-HD mixer output"));
                }
            }
        }
    }

    let mut sizes = [0; 8];
    for size in &mut sizes[..assets] {
        *size = r.read_u32(width)? as usize + 1;
    }
    let mut result = Components::default();
    let mut found = false;
    for &size in &sizes[..assets] {
        let (asset, rest) = payload
            .split_at_checked(size)
            .ok_or(CodecError::InvalidData("DTS-HD asset exceeds substream"))?;
        payload = rest;
        let start = r.position();
        let end = start + (r.read_u32(9)? as usize + 1) * 8;
        let index = r.read_u32(3)?;
        if !found && (active == 0 || active & (1 << index) != 0) {
            let mapping = metadata(&mut r, has_static, &mixes[..configs])?;
            result = components(&mut r, width, asset)?;
            result.one_to_one = mapping;
            found = true;
        }
        // Descriptor sizes are byte counts relative to a potentially
        // unaligned start. Reserved fields can differ between versions.
        let tail = end
            .checked_sub(r.position())
            .ok_or(CodecError::InvalidData("short DTS-HD asset descriptor"))?;
        r.skip(tail)?;
    }
    let cores = r.read_u32(presentations as u32)?.count_ones();
    r.skip(5 * cores as usize)?;
    Ok(result)
}

// Table 7-10 assigns a single bit to some left/right pairs.
fn speakers(mask: u32) -> u32 {
    mask.count_ones() + (mask & 0xae66).count_ones()
}

// Tables 7-5 and 7-6. Only counts relevant to navigation are retained.
fn metadata(
    r: &mut BitReader<'_>,
    has_static: bool,
    mixes: &[u32],
) -> Result<Option<bool>, CodecError> {
    let mut mapping = None;
    let mut stereo = false;
    let mut feeds = 0;
    if has_static {
        for width in [4, 24] {
            if r.read_bool()? {
                r.skip(width)?;
            }
        }
        if r.read_bool()? {
            let bytes = r.read_u32(10)? as usize + 1;
            r.skip(8 * bytes)?;
        }
        r.skip(5 + 4)?; // PCM resolution and maximum sample rate
        let channels = r.read_u32(8)? + 1;
        feeds = channels;
        let one_to_one = r.read_bool()?;
        mapping = Some(one_to_one);
        if one_to_one {
            stereo = channels > 2 && r.read_bool()?;
            let six = channels > 6 && r.read_bool()?;
            feeds += 2 * u32::from(stereo) + 6 * u32::from(six);
            let mut width = 0;
            if r.read_bool()? {
                width = (r.read_u32(2)? + 1) * 4;
                r.skip(width as usize)?;
            }
            let count = r.read_u32(3)? as usize;
            if count != 0 && width == 0 {
                return Err(CodecError::InvalidData("DTS-HD remap without speaker mask"));
            }
            let mut layouts = [0; 7];
            for n in &mut layouts[..count] {
                *n = speakers(r.read_u32(width)?);
            }
            for &n in &layouts[..count] {
                let decoded = r.read_u32(5)? + 1;
                skip_map(r, n, decoded, 5)?;
            }
        } else {
            r.skip(3)?; // representation type
        }
    }
    let drc = r.read_bool()?;
    if drc {
        r.skip(8)?;
    }
    if r.read_bool()? {
        r.skip(5)?;
    }
    if drc && stereo {
        r.skip(8)?;
    }
    if !mixes.is_empty() && r.read_bool()? {
        r.skip(1 + 6)?;
        let custom = r.read_u32(2)? == 3;
        r.skip(if custom { 8 } else { 3 })?;
        let per_channel = r.read_bool()?;
        for &n in mixes {
            r.skip(if per_channel { 6 * n as usize } else { 6 })?;
        }
        for &n in mixes {
            skip_map(r, feeds, n, 6)?;
        }
    }
    Ok(mapping)
}

fn skip_map(r: &mut BitReader<'_>, rows: u32, cols: u32, bits: usize) -> Result<(), CodecError> {
    for _ in 0..rows {
        let present = r.read_u32(cols)?.count_ones();
        r.skip(bits * present as usize)?;
    }
    Ok(())
}

// Tables 7-7 and 7-15. The four low mask bits describe the separate
// backward-compatible substream and never contribute to these offsets.
fn components<'a>(
    r: &mut BitReader<'_>,
    width: u32,
    mut asset: &'a [u8],
) -> Result<Components<'a>, CodecError> {
    let mut parts = Components::default();
    let mask = match r.read_u32(2)? {
        0 => r.read_u32(12)?,
        1 => 0x200,
        2 => 0x100,
        _ => return Ok(parts), // opaque auxiliary data
    };
    let mut take = |size: u32| -> Result<&'a [u8], CodecError> {
        let (part, rest) = asset
            .split_at_checked(size as usize + 1)
            .ok_or(CodecError::InvalidData("DTS-HD component exceeds asset"))?;
        asset = rest;
        Ok(part)
    };
    if mask & 0x10 != 0 {
        parts.core = Some(take(r.read_u32(14)?)?);
        if !r.read_bool()? {
            return Err(CodecError::UnsupportedFeature(
                "dependent DTS-HD Core without sync".into(),
            ));
        }
        r.skip(2)?;
    }
    if mask & 0x20 != 0 {
        parts.xbr = Some(take(r.read_u32(14)?)?);
    }
    if mask & 0x40 != 0 {
        parts.xxch = Some(take(r.read_u32(14)?)?);
    }
    if mask & 0x80 != 0 {
        parts.x96 = Some(take(r.read_u32(12)?)?);
    }
    if mask & 0x100 != 0 {
        take(r.read_u32(14)?)?;
        if r.read_bool()? {
            r.skip(2)?;
        }
    }
    if mask & 0x200 != 0 {
        let xll = take(r.read_u32(width)?)?;
        parts.xll = Some(xll);
        parts.xll_sync_present = r.read_bool()?;
        if parts.xll_sync_present {
            r.skip(4)?;
            let delay_width = r.read_u32(5)? + 1;
            parts.xll_delay_frames = r.read_u32(delay_width)?;
            let offset = r.read_u32(width)? as usize;
            if offset >= xll.len() {
                return Err(CodecError::InvalidData("DTS-HD XLL sync outside component"));
            }
            parts.xll_sync_offset = Some(offset);
        }
    }
    r.skip((mask & 0xc00).count_ones() as usize * 16)?;
    if parts.xll.is_some() {
        parts.hd_stream_id = r.read_u32(3)?;
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crc::crc16_ccitt;

    fn pack(fields: &[(u32, u32)]) -> Vec<u8> {
        let mut output = Vec::new();
        let mut pos = 0;
        for &(value, width) in fields {
            for bit in (0..width).rev() {
                if pos % 8 == 0 {
                    output.push(0);
                }
                output[pos / 8] |= ((value >> bit) as u8 & 1) << (7 - pos % 8);
                pos += 1;
            }
        }
        output
    }

    fn packet(static_fields: bool, extra: u32, nav: &[(u32, u32)], payload: &[u8]) -> Vec<u8> {
        let mut fields = vec![
            (0x6458_2025, 32),
            (0x77, 8),
            (0, 2),
            (extra / 4, 1),
            (55, 8 + extra),
            (55 + payload.len() as u32, 16 + extra),
            (static_fields.into(), 1),
        ];
        if static_fields {
            // 48 kHz, timestamp, one presentation, one active asset, no mixer.
            fields.extend([
                (2, 2),
                (0, 3),
                (1, 1),
                (0, 32),
                (0, 4),
                (0, 6),
                (1, 1),
                (1, 8),
                (0, 1),
            ]);
        }
        fields.extend([(payload.len() as u32 - 1, 16 + extra), (27, 9), (0, 3)]);
        if static_fields {
            // 5.1 with an embedded stereo mix, a speaker mask, DRC and DNC.
            fields.extend([
                (0, 3),
                (23, 5),
                (12, 4),
                (5, 8),
                (1, 1),
                (1, 1),
                (1, 1),
                (0, 2),
                (15, 4),
                (0, 3),
                (1, 1),
                (127, 8),
                (1, 1),
                (3, 5),
                (133, 8),
            ]);
        } else {
            fields.push((0, 2));
        }
        fields.extend_from_slice(nav);
        let mut data = pack(&fields);
        assert!(data.len() <= 54);
        data.resize(54, 0);
        data.extend(crc16_ccitt(&data[5..]).to_be_bytes());
        data.extend_from_slice(payload);
        data
    }

    #[test]
    fn component_sizes_skip_lbr_and_do_not_scan_payload_for_sync() {
        for extra in [0, 4] {
            let nav = [
                (0, 2),
                (0x3f1, 12),
                (3, 14),
                (1, 1),
                (0, 2),
                (4, 14),
                (3, 14),
                (3, 12),
                (1, 14),
                (0, 1),
                (5, 16 + extra),
                (1, 1),
                (1, 4),
                (1, 5),
                (2, 2),
                (2, 16 + extra),
                (0, 3),
            ];
            let data = packet(true, extra, &nav,
                b"\x02\xb0\x92\x61\x65\x5e\x31\x5eX\x47\x00\x4a\x03\x1d\x95\xf2\x62LBxx\x41\xa2\x95\x47");
            let c = parse(&data, true).unwrap();
            assert_eq!(c.core, Some(&data[56..60]));
            assert_eq!(c.xbr, Some(&data[60..65]));
            assert_eq!(c.xxch, Some(&data[65..69]));
            assert_eq!(c.x96, Some(&data[69..73]));
            assert_eq!(c.xll, Some(&data[75..]));
            assert_eq!(c.xll_sync_offset, Some(2));
            assert!(c.xll_sync_present);
            assert_eq!(c.xll_delay_frames, 2);
            for n in 0..data.len() {
                assert!(parse(&data[..n], true).is_err());
            }
        }
    }

    #[test]
    fn compatible_core_survives_a_separate_or_embedded_lossless_component() {
        use crate::{DecodeConfig, PcmStream};
        use std::io::Cursor;
        let core = crate::probe_tests::dts_core_pcm::frame();
        let decode = |bytes: Vec<u8>| {
            let mut stream =
                PcmStream::open(Cursor::new(bytes), None, DecodeConfig::default()).unwrap();
            let output: Vec<_> = stream.by_ref().collect();
            assert!(stream.take_error().is_none());
            output
        };
        let reference = decode(core.clone());
        let extension = packet(true, 0, &[(1, 2), (3, 16), (0, 1), (0, 3)], b"tail");
        assert_eq!(decode([core.clone(), extension].concat()), reference);
        let mut embedded = core;
        embedded[..4].copy_from_slice(&0x02b0_9261u32.to_be_bytes());
        embedded.extend(b"tail");
        let nav = [
            (0, 2),
            (0x210, 12),
            (95, 14),
            (1, 1),
            (0, 2),
            (3, 16),
            (0, 1),
            (0, 3),
        ];
        assert_eq!(decode(packet(true, 0, &nav, &embedded)), reference);
    }

    #[test]
    fn xll_only_frames_allow_continuations_and_optional_crc_checks() {
        let mut data = packet(false, 0, &[(1, 2), (3, 16), (0, 1), (7, 3)], b"tail");
        data[55] ^= 1;
        assert!(matches!(
            parse(&data, true),
            Err(CodecError::ChecksumMismatch)
        ));
        let c = parse(&data, false).unwrap();
        assert!(c.core.is_none() && c.xll_sync_offset.is_none());
        assert!(!c.xll_sync_present);
        assert_eq!((c.xll_delay_frames, c.hd_stream_id), (0, 7));
        assert_eq!(c.xll, Some(&data[56..]));
        assert!(parse(&data[..59], false).is_err());
    }

    #[test]
    fn components_cannot_borrow_bytes_from_the_following_frame() {
        let mut data = packet(false, 0, &[(0, 2), (0x20, 12), (9, 14)], b"tiny");
        data.extend_from_within(..);
        assert!(matches!(
            parse(&data, false),
            Err(CodecError::InvalidData(_))
        ));
    }

    #[test]
    fn navigation_cannot_borrow_bits_past_a_short_descriptor() {
        let mut data = packet(false, 0, &[(0, 2), (0x40, 12), (3, 14)], b"data");
        // The 9-bit descriptor length starts at bit 84. Reduce it to two
        // bytes, preserving the low bits that contain the asset index.
        data[10] &= 0xf0;
        data[11] = (data[11] & 7) | 8;
        assert!(matches!(
            parse(&data, false),
            Err(CodecError::InvalidData("short DTS-HD asset descriptor"))
        ));
    }

    #[test]
    fn speaker_remapping_and_per_channel_mix_preserve_navigation_position() {
        let mut fields = vec![(0, 3), (23, 5), (12, 4), (1, 8), (1, 1)];
        // A two-speaker remap using one 5-bit coefficient per speaker.
        fields.extend([(1, 1), (0, 2), (2, 4), (1, 3), (2, 4), (1, 5)]);
        fields.extend([(1, 2), (31, 5), (2, 2), (31, 5)]);
        // DRC/DNC absent, custom mixer DRC, per-channel scaling and maps.
        fields.extend([(0, 2), (1, 1), (0, 7), (3, 2), (0, 8), (1, 1), (0, 12)]);
        fields.extend([(1, 2), (3, 6), (3, 2), (7, 12), (0xa5, 8)]);
        let data = pack(&fields);
        let mut r = BitReader::new(&data);
        metadata(&mut r, true, &[speakers(2)]).unwrap();
        assert_eq!(r.read_u32(8).unwrap(), 0xa5);
        assert_eq!(speakers(0x84b), 8);
    }

    #[test]
    fn embedded_core_accepts_the_legacy_lossless_quantizer_rate_only() {
        // Table 5-29 explicitly selects a quantizer for 0x1f even though
        // Table 5-7 does not assign that code a constant transmission rate.
        for rate in [24, 25, 29, 30, 31] {
            let data = pack(&[
                (0x02b0_9261, 32),
                (1, 1),
                (31, 5),
                (0, 1),
                (15, 7),
                (511, 14),
                (2, 6),
                (13, 4),
                (rate, 5),
                (0, 32),
                (0, 8),
            ]);
            assert_eq!(sync::parse(&data).is_ok(), matches!(rate, 24 | 29 | 31));
        }
    }
}
