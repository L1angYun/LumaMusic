//! MSB-first prefix codes shared by ASF and A-SPX (Part 1 Annex A).
use crate::{CodecError, bitstream::BitReader};

// Zero is an unused edge, positive values refer to branches and the
// complement of a symbol is a leaf. Only decoder-owned constants build trees.
pub(super) struct Book(Vec<[i16; 2]>);

impl Book {
    pub(super) fn new(lengths: &[u8], words: &[u32]) -> Self {
        let mut branches = vec![[0; 2]];
        for (symbol, (&n, &word)) in lengths.iter().zip(words).enumerate() {
            let mut at = 0;
            for i in (0..n).rev() {
                let bit = (word >> i & 1) as usize;
                let edge = branches[at][bit];
                if i == 0 {
                    debug_assert_eq!(edge, 0);
                    branches[at][bit] = !(symbol as i16);
                } else if edge == 0 {
                    branches[at][bit] = branches.len() as i16;
                    at = branches.len();
                    branches.push([0; 2]);
                } else {
                    debug_assert!(edge > 0);
                    at = edge as usize;
                }
            }
        }
        Self(branches)
    }
    #[inline]
    pub(super) fn read(&self, bits: &mut BitReader<'_>) -> Result<usize, CodecError> {
        let mut at = 0;
        loop {
            match self.0[at][bits.read_bool()? as usize] {
                0 => return Err(CodecError::InvalidData("invalid AC-4 Huffman code")),
                n if n < 0 => return Ok((!n) as usize),
                n => at = n as usize,
            }
        }
    }
}
