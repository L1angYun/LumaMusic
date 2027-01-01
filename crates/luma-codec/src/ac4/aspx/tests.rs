use super::*;

fn bits(fields: &str) -> Vec<u8> {
    let mut data = Vec::new();
    for (i, b) in fields.bytes().filter(|b| *b != b' ').enumerate() {
        if i % 8 == 0 {
            data.push(0);
        }
        assert!(matches!(b, b'0' | b'1'));
        data[i / 8] |= (b - b'0') << (7 - i % 8);
    }
    data
}

const CONFIG: &str = "1 111 01 1 1 1 1 11 0 10";

#[test]
fn capture_before_first_iframe_preserves_the_low_band() {
    let mut ext = Extension::default();
    let mut br = BitReader::new(&[]);
    ext.read(&mut br, false, 2048, 2, 1).unwrap();
    let q = [Complex32::new(2., 3.); 64];
    let mut slots = [vec![q; 32], vec![q; 32]];
    ext.apply(&mut slots, off(2)).unwrap();
    assert_eq!(slots[0][6], q);
}

#[test]
fn envelopes_follow_crossover_and_time_deltas() {
    // Last master group only. Two independent FIXFIX level envelopes,
    // each with initial magnitude 8 (1.5 dB) and noise parameter 8.
    let data = bits(&format!(
        "{CONFIG} 101 00 0 00 0000 0000 00 0 0 0010111 0010111 10 10"
    ));
    let mut br = BitReader::new(&data);
    let mut ext = Extension::default();
    ext.configure(&mut br, false).unwrap();
    ext.read(&mut br, true, 2048, 2, 1).unwrap();
    assert_eq!(br.position(), 53);
    let first = &ext.pending.back().unwrap()[0];
    assert_eq!(first.bands.master, [40, 42, 44, 47, 50, 53, 56]);
    assert_eq!(first.bands.low, [53, 56]);
    assert_eq!(first.bands.noise, [53, 56]);
    for frame in &first.channels {
        assert_eq!(frame.signal_scf, [vec![1024.0]]);
        assert_eq!(frame.noise_scf, [vec![0.25]]);
    }

    // Reuse the four preceding values with zero time deltas.
    let data = bits("00 0 00 1111 0000 00 0 0 00 00");
    let mut br = BitReader::new(&data);
    ext.read(&mut br, false, 2048, 2, 1).unwrap();
    assert_eq!(br.position(), 21);
    for frame in &ext.pending.back().unwrap()[0].channels {
        assert_eq!(frame.signal_scf, [vec![1024.0]]);
        assert_eq!(frame.noise_scf, [vec![0.25]]);
    }
}

#[test]
fn variable_framing_carries_overshoot_and_maps_short_envelopes() {
    let cfg = Config::read(&mut BitReader::new(&bits(CONFIG))).unwrap();
    let data = bits("10 10 01 01 10"); // FIXVAR, end=18, step=4, pointer=1
    let a = Frame::framing(&mut BitReader::new(&data), &cfg, true, 16, 16).unwrap();
    assert_eq!(a.signal, [0, 14, 18]);
    assert_eq!(a.high_res, [true, false]);
    let data = bits("110 01 00 00"); // VARFIX, previous end=18, step=2
    let b = Frame::framing(&mut BitReader::new(&data), &cfg, false, 18, 16).unwrap();
    assert_eq!(b.signal, [2, 4, 16]);
    assert_eq!(b.noise, b.signal);
    assert_eq!(b.high_res, [false, true]);
}

#[test]
fn balanced_envelopes_conserve_total_signal_and_noise_power() {
    // Level 8, balance 8. The pan channel has twice the step size.
    let data = bits(&format!(
        "{CONFIG} 101 00 1 0000 00 00 0 0 0010111 11111010 10 1110"
    ));
    let mut br = BitReader::new(&data);
    let mut ext = Extension::default();
    ext.configure(&mut br, false).unwrap();
    ext.read(&mut br, true, 2048, 2, 1).unwrap();
    let pair = &ext.pending.back().unwrap()[0].channels;
    let [l, r] = [0, 1].map(|i| pair[i].signal_scf[0][0]);
    assert!((l + r - 2048.0).abs() < 0.001);
    assert_eq!(r, 16.0 * l);
    let [l, r] = [0, 1].map(|i| pair[i].noise_scf[0][0]);
    assert!((l + r - 0.5).abs() < 1e-6);
    assert_eq!(l, 16.0 * r);
}

#[test]
fn frame_delay_preserves_six_slots_and_uses_previous_crossover() {
    let mut ext = Extension::default();
    let mut q: [_; 2] = std::array::from_fn(|_| vec![[Complex32::new(1.0, 0.0); 64]; 32]);
    // Use different I-frame crossover offsets with one or two high bands.
    for (index, fields) in [
        "101 00 0 00 0000 0000 00 0 0 0010111 0010111 10 10",
        "100 00 0 00 0000 0000 00 0 0 0010111 00 0010111 00 10 10",
    ]
    .into_iter()
    .enumerate()
    {
        let data = bits(&format!("{CONFIG} {fields}"));
        let mut br = BitReader::new(&data);
        ext.configure(&mut br, false).unwrap();
        ext.read(&mut br, true, 2048, 2, 1).unwrap();
        ext.apply(&mut q, off(2)).unwrap();
        for ch in &q {
            assert!(ch[..6].iter().all(|s| s[0].re == index as f32));
        }
        assert!(q.iter().all(|ch| ch.len() == 32));
        if index == 1 {
            // The second configuration would already synthesize band 50.
            assert_eq!(q[0][12][50], Complex32::new(1., 0.));
            assert!(q[0].iter().any(|s| s[53].im != 0.0));
            assert!(q[0].iter().all(|s| s[56] == Complex32::default()));
        }
    }
}

#[test]
fn invalid_or_incomplete_extension_is_rejected() {
    let mut ext = Extension::default();
    assert!(
        ext.read(&mut BitReader::new(&[0; 16]), true, 2048, 2, 1)
            .is_err()
    );
    ext.configure(&mut BitReader::new(&bits(CONFIG)), false)
        .unwrap();
    // Invalid xover, relative borders beyond the interval, truncated Huffman.
    for data in [
        "111",
        "000 10 00 11 11 11 11",
        "101 00 0 00 0000 0000 00 0 0",
    ] {
        assert!(
            ext.read(&mut BitReader::new(&bits(data)), true, 2048, 2, 1)
                .is_err()
        );
    }
}

fn off(channels: usize) -> Control {
    Control::read(&mut BitReader::new(&[0]), channels).unwrap()
}

#[test]
fn mono_uses_direct_fic_and_tic_flags_without_pair_presence_bits() {
    // Table 55. One frequency flag and six time flags in a 384-sample core.
    let data = bits(&format!(
        "{CONFIG} 101 00 00 00 0 1 1 1 100101 0010111 10 101"
    ));
    let mut br = BitReader::new(&data);
    let mut ext = Extension::default();
    ext.configure(&mut br, false).unwrap();
    ext.read(&mut br, true, 384, 1, 4).unwrap();
    assert_eq!(br.read_u32(3).unwrap(), 5);
    let frame = &ext.pending.back().unwrap()[0].channels[0];
    assert_eq!(frame.fic, [true]);
    assert_eq!(frame.tic, [true, false, false, true, false, true]);
    assert_eq!(frame.signal_scf, [vec![1024.]]);
}

#[test]
fn table_194_asymmetric_fixfix_grids_and_short_variable_offsets() {
    let cfg = Config::read(&mut BitReader::new(&bits("1 111 01 1 1 1 1 11 1 10"))).unwrap();
    let four = bits("0 10");
    for (slots, expected) in [
        (6, [0, 2, 3, 4, 6]),
        (8, [0, 2, 4, 6, 8]),
        (12, [0, 3, 6, 9, 12]),
        (15, [0, 4, 8, 12, 15]),
        (16, [0, 4, 8, 12, 16]),
    ] {
        let frame = Frame::framing(&mut BitReader::new(&four), &cfg, true, slots, slots).unwrap();
        assert_eq!(frame.signal, expected);
        assert_eq!(frame.noise, [0, expected[2], slots]);
    }
    let data = bits("10 01 1 1 10");
    let mut br = BitReader::new(&data);
    let frame = Frame::framing(&mut br, &cfg, true, 8, 8).unwrap();
    assert_eq!(br.position(), 8);
    assert_eq!(frame.signal, [0, 5, 9]);
    assert_eq!(frame.high_res, [true, false]);
}

#[test]
fn five_channels_consume_three_crossovers_and_observe_control_delay() {
    const PAIR: &str = "101 00 0 00 0000 0000 00 0 0 0010111 0010111 10 10";
    const SURROUND: &str = "100 00 0 00 0000 0000 00 0 0 0010111 00 0010111 00 10 10";
    const MONO: &str = "101 00 00 00 0 0 0 0010111 10";
    let fields = format!("{CONFIG} {PAIR} {SURROUND} {MONO}");
    let data = bits(&fields);
    for (base, d_ctrl, qmf, delay) in [
        (2048, 1, 32, 6),
        (1920, 1, 30, 6),
        (1536, 1, 24, 6),
        (1024, 2, 16, 3),
        (960, 2, 15, 3),
        (768, 2, 12, 3),
        (512, 4, 8, 3),
        (384, 4, 6, 3),
    ] {
        let mut ext = Extension::default();
        for index in 0..=d_ctrl {
            let mut br = BitReader::new(&data);
            ext.configure(&mut br, false).unwrap();
            ext.read(&mut br, true, base, 5, d_ctrl).unwrap();
            assert_eq!(br.position(), fields.replace(' ', "").len());
            let wave = Complex32::new(1., 0.);
            let mut q = vec![vec![[wave; 64]; qmf]; 5];
            ext.apply(&mut q, off(5)).unwrap();
            for ch in &q {
                assert_eq!(ch.len(), qmf);
                assert_eq!(ch[delay][0], wave);
                assert_eq!(ch[delay - 1][0].re, if index == 0 { 0. } else { 1. });
                assert_eq!(ch[delay][56] == Complex32::default(), index == d_ctrl);
            }
            if index == d_ctrl {
                for (ch, slots) in q.iter().enumerate() {
                    assert_eq!(slots[delay][50] == wave, ch <= 2);
                }
            }
        }
    }
}
