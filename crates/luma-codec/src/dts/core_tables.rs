//! DTS Coherent Acoustics scalar and vector quantizers (TS 102 114, Annex D).

include!("core_vq.rs");

/// §5.4.3 table 5-27, in Q4.
pub(super) const ADJUST: [i32; 4] = [16, 18, 20, 23];

/// §D.1.1 is the even-index subset of §D.1.2. Reserved codes are excluded.
pub(super) const SCALE6: [i32; 63] = {
    let mut table = [0; 63];
    let mut i = 0;
    while i < table.len() {
        table[i] = SCALE7[i * 2];
        i += 1;
    }
    table
};

pub(super) const SCALE7: [i32; 125] = [
    1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 5, 6, 7, 7, 8, 10, 11, 12, 14, 16, 18, 20, 23, 26, 30, 34, 38,
    44, 50, 56, 64, 72, 82, 93, 106, 120, 136, 155, 176, 200, 226, 257, 292, 331, 376, 427, 484,
    550, 624, 708, 804, 912, 1035, 1175, 1334, 1514, 1718, 1950, 2213, 2512, 2851, 3236, 3673,
    4169, 4732, 5370, 6095, 6918, 7852, 8913, 10116, 11482, 13032, 14791, 16788, 19055, 21627,
    24547, 27861, 31623, 35892, 40738, 46238, 52481, 59566, 67608, 76736, 87096, 98855, 112202,
    127350, 144544, 164059, 186209, 211349, 239883, 272270, 309030, 350752, 398107, 451856, 512861,
    582103, 660693, 749894, 851138, 966051, 1096478, 1244515, 1412538, 1603245, 1819701, 2065380,
    2344229, 2660725, 3019952, 3427678, 3890451, 4415704, 5011872, 5688529, 6456542, 7328245,
    8317638,
];

/// §D.2.1 and §D.2.2, in Q22. Index 0 denotes a silent band.
pub(super) const STEP_LOSSY: [i32; 27] = [
    0, 6710886, 4194304, 3355443, 2474639, 2097152, 1761608, 1426063, 796918, 461373, 251658,
    146801, 79692, 46137, 27263, 16777, 10486, 5872, 3355, 1887, 1258, 713, 336, 168, 84, 42, 21,
];

pub(super) const STEP_LOSSLESS: [i32; 27] = [
    0, 4194304, 2097152, 1384120, 1048576, 696254, 524288, 348127, 262144, 131072, 65431, 33026,
    16450, 8208, 4100, 2049, 1024, 512, 256, 128, 64, 32, 16, 8, 4, 2, 1,
];

/// §D.3 intensity gains in Q17, centered on unity. The printed decimal
/// values represent 0.5 dB steps first quantized in units of 0.000064.
pub(super) const JOINT: [i32; 129] = [
    3288, 3490, 3691, 3909, 4144, 4387, 4647, 4924, 5218, 5528, 5855, 6199, 6568, 6963, 7374, 7810,
    8271, 8758, 9278, 9831, 10410, 11031, 11685, 12373, 13103, 13883, 14705, 15578, 16500, 17482,
    18514, 19613, 20770, 22003, 23312, 24688, 26156, 27699, 29343, 31080, 32925, 34871, 36943,
    39133, 41448, 43906, 46506, 49258, 52177, 55273, 58544, 62017, 65691, 69584, 73711, 78073,
    82703, 87602, 92795, 98289, 104111, 110285, 116820, 123740, 131072, 138840, 147069, 155776,
    165012, 174785, 185145, 196117, 207735, 220042, 233086, 246894, 261523, 277017, 293434, 310823,
    329236, 348748, 369409, 391303, 414490, 439043, 465064, 492621, 521805, 552725, 585475, 620170,
    656920, 695843, 737073, 780745, 827008, 876014, 927923, 982902, 1041144, 1102834, 1168181,
    1237404, 1310720, 1388382, 1470649, 1557790, 1650098, 1747876, 1851441, 1961147, 2077355,
    2200441, 2330825, 2468935, 2615232, 2770195, 2934335, 3108206, 3292378, 3487463, 3694108,
    3913000, 4144862, 4390455, 4650611, 4926176, 5218066,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantizer_domains_exclude_reserved_indices() {
        assert_eq!(SCALE6.len(), 63);
        assert_eq!(SCALE7.len(), 125);
        for (i, &scale) in SCALE6.iter().enumerate() {
            assert_eq!(scale, SCALE7[2 * i]);
        }
        assert_eq!(SCALE7[124], 8_317_638);
        assert_eq!(JOINT[64], 1 << 17);
        assert!(JOINT.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(ADJUST, [16, 18, 20, 23]);
        for steps in [STEP_LOSSY, STEP_LOSSLESS] {
            assert_eq!(steps.len(), 27);
            assert_eq!(steps[0], 0);
            assert!(steps[1..].windows(2).all(|w| w[0] > w[1] && w[1] > 0));
        }
    }

    #[test]
    fn vector_indices_match_the_calibrated_impulse_responses() {
        // Both complete sweeps gave identical integers at different input gains.
        fn fingerprint(bytes: impl Iterator<Item = u8>) -> u64 {
            bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
            })
        }
        assert_eq!(ADPCM[0][0], 9928); // §D.10.1 worked example
        assert_eq!(HF_VQ[0], [0; 32]);
        assert_eq!(
            fingerprint(ADPCM.iter().flatten().flat_map(|c| c.to_le_bytes())),
            0x7aa5_aa81_ae3f_211e
        );
        assert_eq!(
            fingerprint(HF_VQ.iter().flatten().map(|&x| x as u8)),
            0xb8b7_7d6e_ef0e_9f36
        );
    }
}
