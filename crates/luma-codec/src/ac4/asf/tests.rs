use super::*;

#[test]
fn mixed_windows_have_an_implicit_group_boundary() {
    // One 1024-sample window, then four 256-sample windows in two
    // pairs. Only the three joins within the right half have flags.
    let input = (0b0_11_01_000001_00010_101u32 << 13).to_be_bytes();
    let mut bits = BitReader::new(&input);
    let (layout, _) = Layout::read(
        &mut bits,
        Size {
            base: 2048,
            mult: 1,
        },
        layout::Limit::Main,
    )
    .unwrap();
    assert_eq!(bits.position(), 19);
    assert_eq!(layout.windows, [1024, 256, 256, 256, 256]);
    assert_eq!(layout.bands, 5);
    let groups: Vec<_> = layout
        .groups
        .iter()
        .map(|g| (g.first, g.bands(), g.count))
        .collect();
    assert_eq!(groups, [(0, 1, 1), (1, 2, 2), (3, 2, 2)]);
}

#[test]
fn escape_pair_reads_both_signs_before_the_two_magnitudes() {
    // HCB11 symbol (16,16), signs (-,+), escapes (16+1,32+2).
    let n = HCB11_LEN[288] as usize + 14;
    let code = HCB11_CW[288] << 14 | 0b10_0_0001_10_00010;
    let input = (code << (32 - n)).to_be_bytes();
    let mut bits = BitReader::new(&input);
    let mut lines = [0.; 2];
    spectral(&mut bits, 11, &mut lines).unwrap();
    assert_eq!(bits.position(), n);
    assert_eq!(lines, [-INVERSE[17], INVERSE[34]]);
    let mut truncated = BitReader::new(&input[..(n - 1) / 8]);
    assert!(matches!(
        spectral(&mut truncated, 11, &mut lines),
        Err(CodecError::NeedMoreData)
    ));
}
fn pack(bits: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, bit) in bits
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .enumerate()
    {
        if i % 8 == 0 {
            out.push(0);
        }
        out[i / 8] |= (bit - b'0') << (7 - i % 8);
    }
    out
}

#[test]
fn transform_fields_and_grouping_bits_follow_the_base_length() {
    use layout::Limit::Main;
    for (base, mult, fields, len, count, groups) in [
        (2048, 1, "1 111111", 2048, 1, 1),
        (1920, 2, "1 111101", 3840, 1, 1),
        (1536, 4, "1 110111", 6144, 1, 1),
        (2048, 1, "0 00 00 1110 111111111111111", 128, 16, 1),
        (1920, 1, "0 11 11 110001 0", 960, 2, 2),
        (1536, 1, "0 10 10 100001 101", 384, 4, 2),
        (1024, 4, "11 110001", 4096, 1, 1),
        (960, 2, "01 10100 101", 480, 4, 2),
        (768, 1, "00 1100 1111111", 96, 8, 1),
        (512, 1, "10 100100", 512, 1, 1),
        (384, 4, "01 10010 0", 768, 2, 2),
    ] {
        let data = pack(fields);
        let mut bits = BitReader::new(&data);
        let (layout, _) = Layout::read(&mut bits, Size { base, mult }, Main).unwrap();
        assert_eq!(layout.windows, vec![len; count], "{fields}");
        assert_eq!(layout.groups.len(), groups, "{fields}");
        assert_eq!(bits.position(), fields.replace(' ', "").len(), "{fields}");
    }
    for (base, mult, code) in [(384, 1, 3), (512, 2, 3), (512, 4, 2), (384, 4, 2)] {
        let data = [code << 6, 0];
        let mut bits = BitReader::new(&data);
        assert!(Layout::read(&mut bits, Size { base, mult }, Main).is_err());
        assert_eq!(bits.position(), 2);
    }
}

#[test]
fn independent_and_dual_side_limits_have_different_widths() {
    let main = "0001 00000 01111 01100100 0";
    for fields in [
        format!("1 1 000001 000000 00 {main} 00000000 0"),
        format!("0 0 1 000001 0 1 00000 {main} 00000000 0"),
    ] {
        let data = pack(&fields);
        let mut bits = BitReader::new(&data);
        let tracks = decode(&mut bits, 0, 1536, 1, 1, 2, None).unwrap();
        assert_eq!(bits.position(), fields.replace(' ', "").len());
        assert_eq!(tracks[0].lines[0], 1.);
        assert!(tracks[1].lines.iter().all(|&v| v == 0.));
    }
}

#[test]
fn lfe_has_no_frontend_or_transform_selection_bits() {
    for (base, mult, field) in [
        (2048, 1, "001"),
        (1536, 2, "001"),
        (960, 4, "01"),
        (384, 1, "01"),
    ] {
        let data = pack(&format!("{field} 0001 00000 01111 01100100 0"));
        let mut bits = BitReader::new(&data);
        let track = lfe(&mut bits, 0, base, mult).unwrap();
        assert_eq!(bits.position(), field.len() + 23);
        assert_eq!(track.windows, [base * mult]);
        assert_eq!(track.lines[0], 1.);
    }
}

#[test]
fn joint_multichannel_elements_map_tracks_to_speaker_order() {
    let line = |scale| format!("0001 00000 01111 {scale:08b} 0");
    let [a, b, c, d, e] = [100, 104, 108, 112, 116].map(line);
    // All chparam_info entries are discrete. L,R,C,Ls,Rs carry the
    // amplitudes 1,2,4,8,16 in every coding configuration.
    let mono = format!("0 1 000001 {c}");
    let three = format!("1 000001 0000 00 00 {a} {b} {c}");
    let rear = format!("1 1 000001 00 {d} {e}");
    for fields in [
        format!("01 {three} {rear}"),
        format!("10 1 000001 00 00 00 00 {a} {b} {d} {e} {mono}"),
        format!("11 1 000001 0000 00 00 00 00 00 {a} {b} {c} {d} {e}"),
    ] {
        let data = pack(&fields);
        let mut bits = BitReader::new(&data);
        let tracks = decode(&mut bits, 0, 1536, 1, 4, 0, None).unwrap();
        assert_eq!(bits.position(), fields.replace(' ', "").len());
        assert_eq!(
            tracks.iter().map(|t| t.lines[0]).collect::<Vec<_>>(),
            [1., 2., 4., 8., 16.]
        );
    }
}

#[test]
fn hsf_splits_a_section_at_the_24khz_boundary() {
    // 55 core bands. The last section spans the final 64 core lines
    // (16 zero quads) and 128 extension lines (one +1 and 127 zeroes).
    // Only the extension substream carries the non-zero spectral symbol.
    let core = pack("0 1 110111 0000 11111 10110 0001 00001 1111111111111111 01100100 0");
    let ext = pack(&format!("000001 01111 {}", "1".repeat(31)));
    for mult in [2, 4] {
        let mut bits = BitReader::new(&core);
        let mut hs = BitReader::new(&ext);
        let track = decode(&mut bits, 0, 1536, mult, 0, 0, Some(&mut hs))
            .unwrap()
            .remove(0);
        assert_eq!(bits.position(), 56);
        assert_eq!(hs.position(), 48); // Table 17 byte alignment
        assert_eq!(track.lines.len(), 1536 * mult);
        assert_eq!(track.lines[1536], 1.);
        assert_eq!(track.lines.iter().filter(|&&v| v != 0.).count(), 1);
    }
}

#[test]
fn hsf_all_band_ms_reaches_the_extension_without_extra_sap_bits() {
    let line = "0000 11111 10110 0001 00001 1111111111111111 01100100 0";
    let band = format!("01111 {}", "1".repeat(31));
    let ext = pack(&format!("000001 {band} {band}"));
    for (params, expected) in [
        ("10".to_owned(), [2., 0.]),
        (format!("01 {}", "1".repeat(55)), [1., 1.]),
        (format!("11 1 {}", "1".repeat(28)), [1., 1.]),
    ] {
        let fields = format!("1 1 110111 {params} {line} {line}");
        let data = pack(&fields);
        let mut b = BitReader::new(&data);
        let mut hs = BitReader::new(&ext);
        let channels = decode(&mut b, 0, 1536, 2, 1, 0, Some(&mut hs)).unwrap();
        assert_eq!(b.position(), fields.replace(' ', "").len());
        assert_eq!(hs.position(), ext.len() * 8);
        assert_eq!([channels[0].lines[1536], channels[1].lines[1536]], expected);
    }
}
