//! Side-channel bandwidth mapping for A-CPL (TS 103 190-1 §4.3.5.13).

pub(super) fn side_bands(largest: usize, length: usize, master: usize) -> Option<usize> {
    if largest == length {
        return Some(master);
    }
    let column = match largest.checked_div(length)? {
        2 => 0,
        4 => 1,
        8 => 2,
        16 => 3,
        _ => return None,
    };
    if !largest.is_multiple_of(length) {
        return None;
    }
    // Tables B.18 and B.19 use narrower master indices than B.10 and B.11.
    let bands: &[u8] = match largest {
        2048 | 1920 | 1536 => FROM_16.get(column)?,
        1024 | 960 | 768 => FROM_8.get(column)?,
        512 | 480 => FROM_4.get(column)?,
        384 => &FROM_4.get(column)?[..16],
        256 | 240 => FROM_2.get(column)?,
        192 => &FROM_2.get(column)?[..8],
        _ => return None,
    };
    bands.get(master).copied().map(usize::from)
}

// Transposed from Annex B. Each family has a minimum window of 128, 120 or
// 96 samples. A master spanning 16 minimum windows has four possible shorter
// lengths, ordered here from 1/2 to 1/16 of that master.
// Tables B.8, B.12, B.16.
const FROM_16: [[u8; 32]; 4] = [
    [
        0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 11, 11, 12, 12, 13, 13, 14, 15, 15, 16,
        17, 18, 19, 19, 20, 21,
    ],
    [
        0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 10, 10, 11, 12, 13,
        14, 15, 16, 17,
    ],
    [
        0, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 6, 6, 7, 7, 8,
        8, 8,
    ],
    [
        0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 4, 4, 4,
        5, 5,
    ],
];

// Tables B.9, B.13, B.17.
const FROM_8: [[u8; 32]; 3] = [
    [
        0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15, 16, 17, 18, 19, 20, 21,
        22, 23, 24, 25, 26, 27,
    ],
    [
        0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 5, 5, 6, 6, 7, 8, 8, 8, 9, 9, 10, 11, 11, 12, 12,
        13, 13, 14,
    ],
    [
        0, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 5, 6, 6, 6, 7, 7, 8, 8,
        8, 9,
    ],
];

// Tables B.10, B.14, B.18 (prefix).
const FROM_4: [[u8; 32]; 2] = [
    [
        0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
        14, 15, 16, 17, 17,
    ],
    [
        0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10,
        11, 12,
    ],
];

// Tables B.11, B.15, B.19 (prefix).
const FROM_2: [[u8; 16]; 1] = [[0, 1, 1, 2, 2, 3, 3, 4, 5, 6, 6, 7, 8, 9, 9, 10]];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annex_b_side_band_limits_and_ratios() {
        // Last row of each mapping, in order of decreasing transform size.
        for (largest, last, expected) in [
            (2048, 31, &[21, 17, 8, 5][..]),
            (1920, 31, &[21, 17, 8, 5]),
            (1536, 31, &[21, 17, 8, 5]),
            (1024, 31, &[27, 14, 9]),
            (960, 31, &[27, 14, 9]),
            (768, 31, &[27, 14, 9]),
            (512, 31, &[17, 12]),
            (480, 31, &[17, 12]),
            (384, 15, &[8, 4]),
            (256, 15, &[10]),
            (240, 15, &[10]),
            (192, 7, &[4]),
        ] {
            assert_eq!(side_bands(largest, largest, last), Some(last));
            for (index, &limit) in expected.iter().enumerate() {
                let length = largest >> (index + 1);
                assert_eq!(side_bands(largest, length, 0), Some(0));
                assert_eq!(side_bands(largest, length, last), Some(limit));
                assert_eq!(side_bands(largest, length, last + 1), None);
                for master in 1..=last {
                    let previous = side_bands(largest, length, master - 1).unwrap();
                    let current = side_bands(largest, length, master).unwrap();
                    assert!((previous..=previous + 2).contains(&current));
                }
            }
        }
        assert_eq!(side_bands(1536, 192, 20), Some(4));
        assert_eq!(side_bands(960, 480, 18), Some(14));
        assert_eq!(side_bands(512, 128, 18), Some(6));
        assert_eq!(side_bands(256, 128, 8), Some(5));
    }

    #[test]
    fn incompatible_transform_lengths_are_rejected() {
        for (largest, length) in [(2048, 960), (768, 128), (512, 1024), (512, 64), (384, 0)] {
            assert_eq!(side_bands(largest, length, 1), None);
        }
    }
}
