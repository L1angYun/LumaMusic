use super::dsi::{self, DtsDsi};
use super::sync::{self, DtsHeader, DtsSyncKind, Parser};
use crate::{CodecError, crc::crc16_ccitt};

// Write the synthetic fields in transmission order. No media files are read.
fn pack(fields: &[(u32, u32)]) -> Vec<u8> {
    let mut bits = Vec::new();
    for &(value, width) in fields {
        for bit in (0..width).rev() {
            bits.push(((value >> bit) & 1) as u8);
        }
    }
    bits.chunks(8)
        .map(|b| b.iter().fold(0, |x, y| (x << 1) | y) << (8 - b.len()))
        .collect()
}

#[test]
fn ddts_extracts_bitfields_across_byte_boundaries() {
    let data = pack(&[
        (96_000, 32),
        (2_000_000, 32),
        (1_500_000, 32),
        (24, 8),
        (1, 2),
        (14, 5),
        (1, 1),
        (9, 6),
        (1024, 14),
        (1, 1),
        (0, 3),
        (0x20f, 16),
        (1, 1),
        (0, 7),
    ]);
    let dsi = dsi::parse(*b"ddts", &data).unwrap();
    assert_eq!(dsi.sample_rate(), 96_000);
    assert_eq!(dsi.duration_samples(), 1024);
    let DtsDsi::Dts(d) = dsi else { panic!() };
    assert_eq!(
        (d.stream_construction, d.core_layout, d.core_size),
        (14, 9, 1024)
    );
    assert!(d.core_lfe_present && d.stereo_downmix && d.multi_asset);
    assert_eq!(d.channel_layout, 0x20f);
    for i in 0..data.len() {
        assert!(dsi::parse(*b"ddts", &data[..i]).is_err());
    }
    let mut invalid = data;
    invalid[12] = 0;
    assert!(dsi::parse(*b"ddts", &invalid).is_err());
}

#[test]
fn representation_type_constrains_the_speaker_mask() {
    for (mode, mask, valid) in [(3, 63, false), (3, 6, true), (4, 6, false), (7, 0, true)] {
        let payload = [1, 0x20, 0, 0, 0, mask, 0x80 | (mode << 2), 0];
        assert_eq!(
            dsi::parse(*b"udts", &payload).is_ok(),
            valid,
            "type {mode}, mask {mask}"
        );
    }
}

#[test]
fn uhd_dsi_resolves_profile_mask_and_presentation_ids() {
    let data = [1, 0x20, 0, 0, 0, 0x3f, 0x80, 0];
    for name in [*b"udts", *b"dtsx"] {
        let dsi = dsi::parse(name, &data).unwrap();
        assert_eq!(dsi.sample_rate(), 48_000);
        assert_eq!(dsi.duration_samples(), 1024);
        let DtsDsi::Uhd(d) = dsi else { panic!() };
        assert_eq!(
            (d.decoder_profile, d.channel_mask, d.max_payload_bytes),
            (2, 63, 4096)
        );
        assert_eq!(d.presentation_ids, [None]);
    }
    let mut tags = vec![0x05, 0x21, 0, 0, 0, 6, 0xa0, 0x10];
    tags.extend([0xaa; 16]);
    let dsi = dsi::parse(*b"udts", &tags).unwrap();
    assert_eq!(dsi.sample_rate(), 96_000);
    assert_eq!(dsi.duration_samples(), 2048);
    let DtsDsi::Uhd(d) = dsi else { panic!() };
    assert_eq!(d.presentation_ids, [None, Some([0xaa; 16])]);
    for i in 0..tags.len() {
        assert!(dsi::parse(*b"udts", &tags[..i]).is_err());
    }
    tags[1] |= 0xe0;
    assert!(dsi::parse(*b"udts", &tags).is_err());
}

#[test]
fn uhd_expansion_flag_requires_a_bounded_unprotected_box_list() {
    let mut data = vec![1, 0x20, 0, 0, 0, 0x3f, 0x80, 0x40];
    assert!(dsi::parse(*b"udts", &data).is_err());
    data.extend_from_slice(b"\0\0\0\x08free");
    assert!(dsi::parse(*b"udts", &data).is_ok());
    data[11] = 16;
    assert!(dsi::parse(*b"udts", &data).is_err());
    data[11] = 8;
    data[12..].copy_from_slice(b"sinf");
    assert!(matches!(
        dsi::parse(*b"udts", &data),
        Err(CodecError::EncryptedStream)
    ));
}

fn core(size: u32, sfreq: u32, lfe: u32) -> Vec<u8> {
    pack(&[
        (0x7ffe8001, 32),
        (1, 1),
        (31, 5),
        (1, 1),
        (15, 7),
        (size - 1, 14),
        (9, 6),
        (sfreq, 4),
        (15, 5),
        (0, 5),
        (2, 3),
        (1, 1),
        (0, 1),
        (lfe, 2),
        (1, 1),
        (0xa1b2, 16),
        (1, 1),
        (7, 4),
        (0, 2),
        (6, 3),
        (0, 2),
        (4, 4),
    ])
}

#[test]
fn core_endian_and_word_packing_preserve_header_and_wire_length() {
    let mut be = core(1008, 13, 2);
    be.push(0);
    let mut packed = Vec::new();
    for word in (0..be.len() * 8).step_by(14) {
        let mut val = 0u16;
        for bit in word..word + 14 {
            let byte = be.get(bit / 8).copied().unwrap_or(0);
            val = (val << 1) | u16::from((byte >> (7 - bit % 8)) & 1);
        }
        if val & 0x2000 != 0 {
            val |= 0xc000;
        }
        packed.extend(val.to_be_bytes());
    }
    for (mut buf, expected, length) in [
        (be, [DtsSyncKind::Core16Be, DtsSyncKind::Core16Le], 1008),
        (packed, [DtsSyncKind::Core14Be, DtsSyncKind::Core14Le], 1152),
    ] {
        for kind in expected {
            let header = sync::parse(&buf).unwrap();
            assert_eq!(header.kind(), kind);
            assert_eq!(header.frame_size(), Some(length));
            assert_eq!(header.sample_rate(), Some(48_000));
            assert_eq!(header.duration_samples(), Some(512));
            let DtsHeader::Core(h) = header else { panic!() };
            assert_eq!((h.lff, h.amode, h.dialnorm), (2, 9, 4));
            assert_eq!(h.hcrc, Some(0xa1b2));
            assert_eq!(h.ext_audio_id, 2);
            assert!(h.ext_audio && h.perfect_reconstruction);
            for word in buf.chunks_exact_mut(2) {
                word.swap(0, 1);
            }
        }
    }
}

#[test]
fn invalid_core_fields_and_short_headers_are_rejected() {
    let valid = core(1024, 13, 0);
    for i in 0..valid.len() {
        assert!(sync::parse(&valid[..i]).is_err());
    }
    for data in [core(95, 13, 0), core(1024, 0, 0), core(1024, 13, 3)] {
        assert!(matches!(
            sync::parse(&data),
            Err(CodecError::InvalidData(_))
        ));
    }
    assert!(matches!(
        sync::parse(&[0; 16]),
        Err(CodecError::InvalidSync)
    ));
}

#[test]
fn exss_short_and_long_headers_check_declared_size_and_crc() {
    for extra in [0, 4] {
        let mut data = pack(&[
            (0x64582025, 32),
            (0xa0, 8),
            (1, 2),
            (extra / 4, 1),
            (31, 8 + extra),
            (2047, 16 + extra),
            (1, 1),
            (2, 2),
            (1, 3),
            (0, 1),
        ]);
        data.resize(30, 0);
        data.extend(crc16_ccitt(&data[5..]).to_be_bytes());
        let h = sync::parse(&data).unwrap();
        assert_eq!(h.frame_size(), Some(2048));
        assert_eq!(h.sample_rate(), Some(48_000));
        assert_eq!(h.duration_samples(), Some(1024));
        assert!(sync::parse(&data[..31]).is_err());
        data[29] ^= 1;
        assert!(matches!(
            sync::parse(&data),
            Err(CodecError::ChecksumMismatch)
        ));
    }
}

#[test]
fn uhd_non_sync_frame_inherits_clock_and_chunk_id_from_sync_frame() {
    let mut sync = pack(&[
        (0x40411bf2, 32),
        (10, 6),
        (1, 1),
        (0, 2),
        (1, 3),
        (2, 2),
        (0, 1),
        (0, 2),
        (1, 7),
        (1, 3),
        (7, 10),
    ]);
    sync.extend(crc16_ccitt(&sync).to_be_bytes());
    let mut parser = Parser::default();
    let first = parser.parse(&sync).unwrap();
    assert_eq!(first.kind(), DtsSyncKind::UhdSyncFrame);
    assert_eq!(first.frame_size(), Some(19));
    let next = pack(&[(0x71c442e8, 32), (5, 6), (45, 10)]);
    let second = parser.parse(&next).unwrap();
    assert_eq!(second.kind(), DtsSyncKind::UhdNonSyncFrame);
    assert_eq!(second.frame_size(), Some(51));
    assert_eq!(second.sample_rate(), Some(48_000));
    assert_eq!(second.duration_samples(), Some(1024));
    assert_eq!(sync::parse(&next).unwrap().frame_size(), None);
    for end in 0..sync.len() {
        assert!(sync::parse(&sync[..end]).is_err());
    }
    sync[10] ^= 0x20;
    assert!(matches!(
        sync::parse(&sync),
        Err(CodecError::ChecksumMismatch)
    ));
}

#[test]
fn uhd_object_mode_checks_non_sync_crc_and_keeps_last_valid_navigation() {
    // One selectable presentation, no metadata, one audio chunk at index 2.
    // A 33-byte FTOC exercises the second length prefix and reserved padding.
    let mut first = pack(&[
        (0x40411bf2, 32),
        (2, 2),
        (0, 8),
        (0, 1),
        (1, 1),
        (1, 3),
        (0, 3),
        (1, 2),
        (1, 3),
        (1, 2),
        (0, 1),
        (1, 2),
        (0, 2),
        (0, 1),
        (1, 1),
        (0, 3),
        (1, 3),
        (2, 3),
        (1, 3),
        (20, 10),
    ]);
    first.resize(31, 0);
    first.extend(crc16_ccitt(&first).to_be_bytes());
    let mut parser = Parser::default();
    let h = parser.parse(&first).unwrap();
    assert_eq!(h.frame_size(), Some(53));
    assert_eq!(h.sample_rate(), Some(88_200));
    assert_eq!(h.duration_samples(), Some(1920));
    let DtsHeader::Uhd(info) = h else { panic!() };
    assert_eq!(info.version, Some((3, 0)));
    assert_eq!(info.full_channel_mix, Some(false));
    let mut next = pack(&[
        (0x71c442e8, 32),
        (9, 6),
        (0, 3),
        (1, 3),
        (2, 3),
        (0, 1),
        (9, 10),
    ]);
    next.extend(crc16_ccitt(&next).to_be_bytes());
    next[5] ^= 1;
    assert!(matches!(
        parser.parse(&next),
        Err(CodecError::ChecksumMismatch)
    ));
    next[5] ^= 1;
    assert_eq!(parser.parse(&next).unwrap().frame_size(), Some(19));
}

#[test]
fn component_markers_do_not_masquerade_as_complete_access_units() {
    for (word, kind) in [
        (0x5a5a5a5a_u32, DtsSyncKind::Xch),
        (0x1d95f262, DtsSyncKind::X96),
        (0x47004a03, DtsSyncKind::Xxch),
        (0x41a29547, DtsSyncKind::Xll),
        (0x0a801921, DtsSyncKind::Lbr),
    ] {
        let bytes = word.to_be_bytes();
        assert_eq!(sync::detect(&bytes), Some(kind));
        assert!(sync::parse(&bytes).is_err());
    }
}
