use super::*;
use std::f32::consts::SQRT_2;

fn packed(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (i, bit) in text
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .enumerate()
    {
        if i % 8 == 0 {
            bytes.push(0);
        }
        assert!(matches!(bit, b'0' | b'1'));
        bytes[i / 8] |= (bit - b'0') << (7 - i % 8);
    }
    bytes
}

fn configured(mode: u8, codec: u32, config: &str) -> Coupling {
    let bytes = packed(config);
    let mut bits = BitReader::new(&bytes);
    let mut coupling = Coupling::default();
    coupling.configure(&mut bits, mode, codec).unwrap();
    assert_eq!(bits.position(), config.len());
    coupling
}

fn parse(coupling: &mut Coupling, data: &str, iframe: bool, delay: usize) {
    let bytes = packed(data);
    let mut bits = BitReader::new(&bytes);
    coupling.read(&mut bits, iframe, delay).unwrap();
    assert_eq!(
        bits.position(),
        data.split_whitespace().map(str::len).sum::<usize>()
    );
}

fn signal(values: &[f32], count: usize) -> Vec<Vec<Slot>> {
    values
        .iter()
        .map(|&x| vec![[Complex32::new(x, -x); 64]; count])
        .collect()
}

fn near(actual: Complex32, expected: f32) {
    assert!(
        (actual - Complex32::new(expected, -expected)).norm() < 2e-6,
        "{actual} vs {expected}"
    );
}

#[test]
fn partial_side_is_discrete_below_split_and_ignored_above() {
    let mut c = configured(1, 2, "111111");
    assert_eq!(c.lower_band(), 8);
    // Seven parameter bands, first four implicit. Zero alpha and beta.
    parse(&mut c, "00 0000 0000", true, 0);
    let mut q = signal(&[1., 0.25], 24);
    c.apply(&mut q).unwrap();
    for t in 0..24 {
        near(q[0][t][7], 1.25);
        near(q[1][t][7], 0.75);
        near(q[0][t][8], 1.);
        near(q[1][t][8], 1.);
    }
}

#[test]
fn independent_five_channel_sets_and_delayed_controls() {
    for delay in [1, 2, 4] {
        let mut c = configured(4, 3, "111");
        // Left alpha +0.3625, right alpha -0.3625. Steep, immediate.
        let data = "10 00000 0 110 000000 00000000 10 00000 0 10 000000 00000000";
        parse(&mut c, data, true, delay);
        for _ in 0..delay {
            let mut q = signal(&[2., 1., 0.2, 0., 0.], 12);
            c.apply(&mut q).unwrap();
            near(q[3][0][0], 0.);
            parse(&mut c, &"0".repeat(36), false, delay);
        }
        let mut q = signal(&[2., 1., 0.2, 0., 0.], 12);
        c.apply(&mut q).unwrap();
        for (ch, x) in [2.725, 0.6375, 0.2, 1.275 * SQRT_2, 1.3625 * SQRT_2]
            .into_iter()
            .enumerate()
        {
            near(q[ch][0][0], x);
            near(q[ch][11][63], x);
        }
    }
}

#[test]
fn differential_time_uses_last_set_then_last_frame() {
    let mut c = configured(1, 2, "111111");
    // First set alpha q = [8,9,8] by frequency. Second = [9,9,8] by time.
    parse(&mut c, "01 0 0 10 110 1 10 0 0 0000 1000", true, 0);
    let mut q = signal(&[1., 0.], 15);
    c.apply(&mut q).unwrap();
    near(q[0][6][8], 1.);
    near(q[0][6][14], 1.3625);
    near(q[0][7][8], 1. + 0.3625 / 8.);
    near(q[0][14][8], 1.3625);
    near(q[0][14][63], 1.);
    // DT [0,-1,+1] yields [9,8,9]. Switch after a two-slot hold.
    parse(&mut c, "10 00010 1 0 110 10 1000", false, 0);
    let mut q = signal(&[1., 0.], 15);
    c.apply(&mut q).unwrap();
    near(q[0][1][14], 1.3625);
    near(q[0][2][14], 1.);
    near(q[0][2][8], 1.3625);
    near(q[0][2][63], 1.3625);
}

#[test]
fn malformed_or_missing_controls_are_rejected() {
    let mut c = Coupling::default();
    assert!(c.read(&mut BitReader::new(&[0; 8]), false, 0).is_err());
    let mut c = configured(1, 3, "111");
    assert!(c.read(&mut BitReader::new(&[0]), true, 0).is_err());
    // First beta is 0 and second is -1 after the DF step.
    let data = packed("00 00000000 0 0 110 00000");
    assert!(c.read(&mut BitReader::new(&data), true, 0).is_err());
    let data = packed("11 00100 00010 00000000 00000000 00000000 00000000");
    assert!(c.read(&mut BitReader::new(&data), true, 0).is_err());
}

#[test]
fn five_channel_partial_two_steep_sets_keep_sides_and_centre() {
    let mut c = configured(3, 2, "111111");
    parse(
        &mut c,
        "11 00001 00100 0 110 00 0 10 00 0000 0000
         00 0000 0000",
        true,
        0,
    );
    let mut q = signal(&[1., 2., 3., 0.25, 0.5], 6);
    c.apply(&mut q).unwrap();
    for (t, a) in [0., 0.3625, 0.3625, 0.3625, -0.3625, -0.3625]
        .into_iter()
        .enumerate()
    {
        near(q[0][t][5], 1.25);
        near(q[1][t][5], 2.5);
        near(q[2][t][5], 3.);
        near(q[3][t][5], 0.75 * SQRT_2);
        near(q[4][t][5], 1.5 * SQRT_2);
        near(q[0][t][9], 1. + a);
        near(q[3][t][9], (1. - a) * SQRT_2);
        near(q[4][t][9], 2. * SQRT_2);
    }
}

#[test]
fn matrix_reconstructs_nonzero_gains_and_three_decorrelated_branches() {
    // Coarse q: alpha=[12,8], beta=[1,2], beta3=2, gamma=[5,0,-1,2,1,1].
    // All parameter bands have equal gains. x0=0.4, x1=0.3.
    let payload = "
        0 1110110 000000 0 0 000000
        0 10 000000 0 110 000000 0 111 111111
        0 011 111111 0 11 111111 0 001 111111
        0 000 111111 0 101 111111 0 101 111111";
    let gain = (1. + SQRT_2) * (3276. / 16384.);
    let (l, r, centre) = (2. * gain, 0.2 * gain, 0.7 * gain);
    let mut c = configured(4, 4, "1111");
    parse(&mut c, &format!("10 00000 {payload}"), true, 0);
    let mut q = signal(&[0.4, 0.3, 0., 0., 0.], 8);
    c.apply(&mut q).unwrap();
    // At t=7 each filter's first tap reaches the low subbands.
    for (t, k) in [(0, 0.), (6, 0.), (7, 1.)] {
        let y0 = k * 0.1688 * l;
        let y1 = k * 0.4665 * r;
        let y2 = k * -0.1932 * (l + r + centre);
        near(q[0][t][3], l + 0.06875 * y0 + 0.25 * y2);
        near(q[1][t][3], 0.5 * r + 0.7 * y1 + 0.125 * y2);
        near(q[2][t][3], SQRT_2 * (centre - 0.25 * y2));
        near(q[3][t][3], -SQRT_2 * 0.06875 * y0);
        near(q[4][t][3], SQRT_2 * (0.5 * r - 0.7 * y1 + 0.125 * y2));
    }
    // Smooth: alpha1=1 means g1*alpha1 and g1 have identical ramps.
    let mut c = configured(3, 4, "1111");
    parse(&mut c, &format!("00 {payload}"), true, 0);
    let mut q = signal(&[0.4, 0.3, 0., 0., 0.], 8);
    c.apply(&mut q).unwrap();
    near(q[0][3][63], 0.5 * l);
    near(q[3][3][63], 0.);
    near(q[4][3][63], SQRT_2 * 0.25 * r);
}

#[test]
fn parameter_mapping_covers_every_subband_in_all_resolutions() {
    let widths: [&[usize]; 4] = [
        &[1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 3, 4, 5, 12, 29],
        &[1, 1, 1, 1, 2, 2, 3, 3, 4, 5, 12, 29],
        &[1, 1, 1, 2, 2, 2, 5, 9, 41],
        &[1, 1, 2, 4, 6, 9, 41],
    ];
    for (id, widths) in widths.iter().enumerate() {
        let mut c = configured(1, 3, &format!("{id:02b}0"));
        let map = c.config.unwrap().map;
        let expected: Vec<_> = widths
            .iter()
            .enumerate()
            .flat_map(|(pb, &n)| std::iter::repeat_n(pb, n))
            .collect();
        assert_eq!(&map[..], expected);
        parse(&mut c, &"0".repeat(4 + 2 * widths.len()), true, 0);
        let mut q = signal(&[1., -0.3], 6);
        c.apply(&mut q).unwrap();
        assert_eq!(q[0], q[1]);
    }
}

#[test]
fn gamma_resolution_is_independent_of_alpha_and_beta() {
    let mut c = configured(4, 4, "1110");
    // One steep set, coarse neutral alpha/beta, fine signed gamma:
    // (-1,1) in the first transform and (0,0) in the other two.
    let data = format!(
        "10 00000 {} 0 00001 111111 0 1100 000000 0 001 000000 {}",
        "0".repeat(32),
        "0 100 000000 ".repeat(4)
    );
    parse(&mut c, &data, true, 0);
    let mut q = signal(&[0.5, 1., 0., 0., 0.], 12);
    c.apply(&mut q).unwrap();
    let l = 0.25 * (1. + SQRT_2) * (1638. / 16384.);
    near(q[0][11][63], l);
    near(q[3][11][63], l * SQRT_2);
    for ch in [1, 2, 4] {
        assert!(q[ch].iter().flatten().all(|&x| x == Complex32::ZERO));
    }
}

#[test]
fn an_iframe_keeps_the_previous_frames_pending_split_and_interpolation() {
    let mut c = configured(1, 2, "111111");
    parse(&mut c, "10 00000 0 110 00 0000", true, 1);
    c.apply(&mut signal(&[1., 0.25], 12)).unwrap();
    // Switch from 7 bands/split 8 to 15 bands/split 1. The old split
    // remains in effect until the new frame reaches the QMF tools.
    c.configure(&mut BitReader::new(&[0b00100000]), 1, 2)
        .unwrap();
    parse(&mut c, &"0".repeat(32), true, 1);
    assert_eq!(c.lower_band(), 8);
    let mut q = signal(&[1., 0.25], 12);
    c.apply(&mut q).unwrap();
    near(q[0][0][7], 1.25);
    near(q[0][0][8], 1.3625);
    parse(&mut c, &"0".repeat(32), false, 1);
    assert_eq!(c.lower_band(), 1);
    let mut q = signal(&[1., 0.25], 12);
    c.apply(&mut q).unwrap();
    near(q[0][0][0], 1.25);
    near(q[0][0][7], 1.);
    near(q[0][0][8], 1. + 0.3625 * 11. / 12.);
    near(q[0][11][8], 1.);
}

#[test]
fn short_cores_hold_the_first_split_while_controls_are_filling() {
    let mut c = configured(1, 2, "111111");
    parse(&mut c, "00 0000 0000", true, 4);
    c.apply(&mut signal(&[1., 0.25], 6)).unwrap();
    // The next I-frame turns off the discrete side. Its zero split must
    // not affect the older frame's companding or PCM scaling.
    c.configure(&mut BitReader::new(&[0b11100000]), 1, 3)
        .unwrap();
    for i in 1..=5 {
        parse(&mut c, &"0".repeat(18), i == 1, 4);
        assert_eq!(c.lower_band(), if i < 5 { 8 } else { 0 });
        let mut q = signal(&[1., 0.25], 6);
        c.apply(&mut q).unwrap();
        if i == 4 {
            near(q[0][0][0], 1.25);
            near(q[1][0][0], 0.75);
        } else if i == 5 {
            near(q[0][0][0], 1.);
            near(q[1][0][0], 1.);
        }
    }
}

#[test]
fn steep_times_are_checked_on_arrival_before_either_pair_is_applied() {
    for delay in [0, 4] {
        let mut c = configured(4, 3, "111");
        // Slot 5 is the last valid change for a six-slot QMF frame.
        // The second control stream incorrectly signals slot 6.
        parse(
            &mut c,
            "10 00101 00000000 00000000 10 00110 00000000 00000000",
            true,
            delay,
        );
        let mut q = signal(&[1., 1., 0., 0., 0.], 6);
        let unchanged = q.clone();
        assert!(matches!(c.apply(&mut q), Err(CodecError::InvalidData(_))));
        assert!(q == unchanged, "a malformed second pair changed the first");
    }
}
