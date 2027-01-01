//! DTS Core and X96 variable-length codes, ETSI TS 102 114 §D.5.
use crate::{CodecError, bitstream::BitReader};

#[path = "core_huffman.rs"]
mod tables;

type Book = &'static [[i16; 2]];

// Positive entries index the next node. Negative entries represent one of the
// signed symbols −64..64. Zero is reserved for unused edges during construction.
const BIAS: i16 = 65;

/// Build and validate the entire prefix tree at compile time. Each word has an
/// extra leading one so that zero-prefixed codes retain their exact lengths.
const fn tree<const N: usize>(first: i16, words: [u32; N]) -> [[i16; 2]; N] {
    let mut nodes = [[0i16; 2]; N];
    let mut count = 1;
    let mut i = 0;
    while i < N {
        let word = words[i];
        assert!(word >= 2 && word < 1 << 17);
        let mut mask = 1 << (word.ilog2() - 1);
        let mut node = 0;
        while mask != 0 {
            let bit = ((word & mask) != 0) as usize;
            let edge = nodes[node][bit];
            if mask == 1 {
                assert!(edge == 0, "duplicate or prefix code");
                nodes[node][bit] = first + i as i16 - BIAS;
            } else {
                assert!(edge >= 0, "code extends an existing leaf");
                if edge == 0 {
                    nodes[node][bit] = count as i16;
                    count += 1;
                }
                node = nodes[node][bit] as usize;
            }
            mask >>= 1;
        }
        i += 1;
    }
    // A complete binary tree on N symbols has exactly N - 1 branch nodes.
    assert!(count == N - 1, "incomplete DTS Huffman tree");
    nodes
}

fn decode(r: &mut BitReader<'_>, books: &[Book], index: usize) -> Result<i32, CodecError> {
    let tree = books
        .get(index)
        .ok_or(CodecError::InvalidData("invalid DTS Huffman codebook"))?;
    let mut node = 0;
    loop {
        let edge = tree[node][r.read_bool()? as usize];
        if edge < 0 {
            return Ok(i32::from(edge + BIAS));
        }
        node = edge as usize;
    }
}

/// Signed quantizer symbols, except TMODE (0..=3) and ABITS (1..=12).
pub(super) fn read(r: &mut BitReader<'_>, levels: usize, book: usize) -> Result<i32, CodecError> {
    let books: &[Book] = match levels {
        3 => &tables::Q3,
        4 => &tables::Q4,
        5 => &tables::Q5,
        7 => &tables::Q7,
        9 => &tables::Q9,
        12 => &tables::Q12,
        13 => &tables::Q13,
        17 => &tables::Q17,
        25 => &tables::Q25,
        33 => &tables::Q33,
        65 => &tables::Q65,
        129 => &tables::Q129,
        _ => return Err(CodecError::InvalidData("invalid DTS Huffman levels")),
    };
    decode(r, books, book)
}

/// SA129..SE129 encode scale-factor differences, separately from A129..G129.
pub(super) fn scale(r: &mut BitReader<'_>, book: usize) -> Result<i32, CodecError> {
    decode(r, &tables::SCALE, book)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_prefix_maps_to_one_symbol_in_the_declared_range() {
        let mut total = 0;
        for (levels, books) in [
            (3, 1),
            (4, 4),
            (5, 3),
            (7, 3),
            (9, 3),
            (12, 5),
            (13, 3),
            (17, 7),
            (25, 7),
            (33, 7),
            (65, 7),
            (129, 7),
            (129, 5),
        ] {
            let min = match levels {
                4 => 0,
                12 => 1,
                _ => -(levels as i32 / 2),
            };
            for book in 0..books {
                let mut seen = [false; 129];
                let mut bits = 0u32;
                while bits < (1 << 16) {
                    let bytes = (bits as u16).to_be_bytes();
                    let mut r = BitReader::new(&bytes);
                    let value = if levels == 129 && books == 5 {
                        scale(&mut r, book)
                    } else {
                        read(&mut r, levels, book)
                    }
                    .unwrap();
                    let slot = (value - min) as usize;
                    assert!(slot < levels && !seen[slot]);
                    seen[slot] = true;
                    // Skip every suffix of this code to reach the next leaf.
                    bits += 1 << (16 - r.position());
                    total += 1;
                }
                assert!(seen[..levels].iter().all(|&v| v));
            }
        }
        assert_eq!(total, 2709);
    }

    #[test]
    fn codebooks_are_distinct_and_stop_at_the_symbol_boundary() {
        let mut r = BitReader::new(&[0b0101_1011]);
        assert_eq!(read(&mut r, 12, 0).unwrap(), 1); // A12: 0
        assert_eq!(read(&mut r, 4, 0).unwrap(), 1); // A4: 10
        assert_eq!(read(&mut r, 3, 0).unwrap(), -1); // A3: 11
        assert_eq!(scale(&mut r, 0).unwrap(), 0); // SA129: 01
        assert_eq!(r.position(), 7);
        assert!(matches!(read(&mut r, 3, 0), Err(CodecError::NeedMoreData)));
    }

    #[test]
    fn reserved_books_do_not_consume_audio() {
        let mut r = BitReader::new(&[0xff; 4]);
        for (levels, first_invalid) in [
            (3, 1),
            (4, 4),
            (5, 3),
            (7, 3),
            (9, 3),
            (12, 5),
            (13, 3),
            (17, 7),
            (25, 7),
            (33, 7),
            (65, 7),
            (129, 7),
            (0, 0),
            (usize::MAX, 0),
        ] {
            assert!(matches!(
                read(&mut r, levels, first_invalid),
                Err(CodecError::InvalidData(_))
            ));
        }
        assert!(matches!(scale(&mut r, 5), Err(CodecError::InvalidData(_))));
        assert_eq!(r.position(), 0);
    }

    #[test]
    fn d65_and_d129_corrigenda_match_the_earlier_edition() {
        for (code, expected) in [(28851, 31), (28850, -31), (28849, 32), (28848, -32)] {
            let bytes = ((code as u16) << 1).to_be_bytes();
            let mut r = BitReader::new(&bytes);
            assert_eq!(read(&mut r, 65, 3).unwrap(), expected);
            assert_eq!(r.position(), 15);
        }
        for (code, expected) in [(1582, 37), (1581, -37)] {
            let bytes = ((code as u16) << 5).to_be_bytes();
            let mut r = BitReader::new(&bytes);
            assert_eq!(read(&mut r, 129, 3).unwrap(), expected);
            assert_eq!(r.position(), 11);
        }
    }
}
