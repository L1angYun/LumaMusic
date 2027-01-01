//! ASF scale factor band boundaries, TS 103 190-1 Annex B.

use super::tables::{
    SFB_OFFSET_128, SFB_OFFSET_256, SFB_OFFSET_512, SFB_OFFSET_1024, SFB_OFFSET_2048,
};

// Each column of Tables B.4–7 has a shared low-band prefix, cut off at
// the 48 kHz transform size. Higher sampling rates extend that prefix on
// a uniform grid, with a second, coarser grid for the B.7 short blocks.
const fn column<const N: usize>(prefix: &[u16], base: u16, step: u16, pivot: u16) -> [u16; N] {
    let mut edges = [0; N];
    let mut i = 0;
    while prefix[i] < base {
        edges[i] = prefix[i];
        i += 1;
    }
    edges[i] = base;
    while i + 1 < N {
        let stride = if edges[i] < pivot { step } else { step * 2 };
        edges[i + 1] = (edges[i] / stride + 1) * stride;
        i += 1;
    }
    assert!(edges[N - 1] == 4 * base);
    edges
}

pub(super) fn offsets(length: usize, mult: usize) -> Option<&'static [u16]> {
    if !matches!(mult, 1 | 2 | 4) || !length.is_multiple_of(mult) {
        return None;
    }
    let edges: &[u16] = match length / mult {
        2048 => &const { column::<112>(SFB_OFFSET_2048, 2048, 128, u16::MAX) },
        1920 => &const { column::<107>(SFB_OFFSET_2048, 1920, 128, u16::MAX) },
        1536 => &const { column::<92>(SFB_OFFSET_2048, 1536, 128, u16::MAX) },
        1024 => &const { column::<74>(SFB_OFFSET_1024, 1024, 128, u16::MAX) },
        960 => &const { column::<73>(SFB_OFFSET_1024, 960, 128, u16::MAX) },
        768 => &const { column::<62>(SFB_OFFSET_1024, 768, 128, u16::MAX) },
        512 => &const { column::<61>(SFB_OFFSET_512, 512, 64, u16::MAX) },
        480 => &const { column::<60>(SFB_OFFSET_512, 480, 64, u16::MAX) },
        384 => &const { column::<52>(SFB_OFFSET_512, 384, 64, u16::MAX) },
        256 => &const { column::<37>(SFB_OFFSET_256, 256, 32, 512) },
        240 => &const { column::<37>(SFB_OFFSET_256, 240, 32, 512) },
        192 => &const { column::<31>(SFB_OFFSET_256, 192, 32, 384) },
        128 => &const { column::<31>(SFB_OFFSET_128, 128, 16, 256) },
        120 => &const { column::<31>(SFB_OFFSET_128, 120, 16, 256) },
        96 => &const { column::<25>(SFB_OFFSET_128, 96, 16, 192) },
        _ => return None,
    };
    let end = edges.binary_search(&(length as u16)).ok()?;
    Some(&edges[..=end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_annex_b_tables_cover_exact_transform() {
        // Tables B.1–3, ordered by base transform length. B.2's "920"
        // denotes 960: the last offset in the corresponding B.6 column.
        let lengths = [
            2048, 1920, 1536, 1024, 960, 768, 512, 480, 384, 256, 240, 192, 128, 120, 96,
        ];
        for (mult, counts) in [
            (
                1,
                [63, 61, 55, 49, 49, 43, 36, 36, 33, 20, 20, 18, 14, 14, 12],
            ),
            (
                2,
                [79, 76, 67, 57, 57, 49, 44, 44, 39, 28, 28, 24, 22, 22, 18],
            ),
            (
                4,
                [111, 106, 91, 73, 72, 61, 60, 59, 51, 36, 36, 30, 30, 30, 24],
            ),
        ] {
            for (base, count) in lengths.into_iter().zip(counts) {
                let n = base * mult;
                let edges = offsets(n, mult).unwrap_or_else(|| panic!("missing {n} at {mult}x"));
                assert_eq!(edges.len(), count + 1, "{n} at {mult}x");
                assert_eq!(edges[0], 0);
                assert_eq!(edges[count], n as u16);
                assert!(
                    edges
                        .windows(2)
                        .all(|pair| pair[0] < pair[1] && pair[1] % 4 == 0)
                );
            }
        }
        for (length, mult) in [
            (384, 0),
            (1920, 3),
            (961, 2),
            (8192, 2),
            (96, 4),
            (usize::MAX, 1),
        ] {
            assert!(offsets(length, mult).is_none());
        }
    }

    #[test]
    fn same_length_at_different_rates_has_different_band_edges() {
        assert_eq!(&offsets(384, 1).unwrap()[31..], &[332, 364, 384]);
        assert_eq!(
            &offsets(384, 2).unwrap()[17..],
            &[172, 192, 224, 256, 288, 320, 352, 384]
        );
        assert_eq!(
            &offsets(384, 4).unwrap()[17..],
            &[176, 192, 224, 256, 288, 320, 352, 384]
        );
        assert_eq!(&offsets(3840, 4).unwrap()[48..52], &[928, 960, 1024, 1152]);
        assert_eq!(&offsets(480, 4).unwrap()[13..17], &[112, 120, 128, 144]);
        assert_eq!(
            &offsets(7680, 4).unwrap()[60..64],
            &[1856, 1920, 2048, 2176]
        );
    }
}
