//! ETSI TS 103 190-1 V1.4.1, Pseudocode 8 and Tables A.34–A.57.
//! Codeword lengths and values from the normative Annex A.3 attachment
//! ts_10319001v010401p0.zip, indexed by symbol.

use crate::{CodecError, ac4::huffman::Book as PrefixTree, bitstream::BitReader};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Alpha,
    Beta,
    Beta3,
    Gamma,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Book {
    First,
    Freq,
    Time,
}

pub(super) fn read(
    bits: &mut BitReader<'_>,
    kind: Kind,
    coarse: bool,
    book: Book,
) -> Result<i32, CodecError> {
    // Each family has three coarse/fine pairs, in F0, DF, DT order.
    let index = 6 * kind as usize + 2 * book as usize + usize::from(!coarse);
    let symbol = TREES[index].read(bits)? as i32;
    // Alpha, beta and beta3 start with an unsigned quantizer index.
    // Gamma starts with a signed value. All differences are signed.
    let offset = if book == Book::First && kind != Kind::Gamma {
        0
    } else {
        TABLES[index].0.len() as i32 / 2
    };
    Ok(symbol - offset)
}

static TREES: LazyLock<[PrefixTree; 24]> =
    LazyLock::new(|| TABLES.map(|(lengths, words)| PrefixTree::new(lengths, words)));

type Table = (&'static [u8], &'static [u32]);

const TABLES: [Table; 24] = [
    // A.34 ALPHA_COARSE_F0
    (
        &[10, 10, 9, 8, 6, 6, 5, 2, 1, 3, 5, 7, 7, 8, 9, 10, 10],
        &[
            0x3be, 0x3fe, 0x1fe, 0xfe, 0x3e, 0x3a, 0x1e, 0x2, 0x0, 0x6, 0x1c, 0x7e, 0x76, 0xee,
            0x1de, 0x3ff, 0x3bf,
        ],
    ),
    // A.35 ALPHA_FINE_F0
    (
        &[
            10, 12, 11, 11, 10, 10, 9, 8, 7, 7, 8, 7, 6, 6, 4, 3, 1, 3, 4, 6, 6, 7, 8, 8, 9, 9, 10,
            10, 10, 10, 11, 12, 10,
        ],
        &[
            0x2ce, 0xb5e, 0x4fe, 0x5ae, 0x27e, 0x2de, 0x16a, 0xb2, 0x4a, 0x4b, 0xb6, 0x4e, 0x24,
            0x2e, 0xa, 0x6, 0x0, 0x7, 0x8, 0x2f, 0x26, 0x58, 0xb4, 0x9e, 0x16e, 0x166, 0x2df,
            0x2cf, 0x27c, 0x27d, 0x4ff, 0xb5f, 0x2d6,
        ],
    ),
    // A.36 ALPHA_COARSE_DF
    (
        &[
            15, 18, 17, 17, 16, 15, 15, 13, 12, 11, 10, 9, 8, 7, 4, 3, 1, 2, 5, 7, 8, 9, 10, 11,
            12, 13, 15, 16, 16, 17, 16, 18, 15,
        ],
        &[
            0x7c76, 0x3e3fe, 0x1f1f6, 0x1f1f7, 0xf8ea, 0x7c74, 0x7c7c, 0x1f1c, 0xf9e, 0x7ce, 0x3e2,
            0x1f0, 0xfa, 0x7e, 0xe, 0x6, 0x0, 0x2, 0x1e, 0x7f, 0xfb, 0x1f2, 0x3e6, 0x7c6, 0xf9f,
            0x1f1e, 0x7c7e, 0xf8fe, 0xf8fa, 0x1f1fe, 0xf8eb, 0x3e3ff, 0x7c77,
        ],
    ),
    // A.37 ALPHA_FINE_DF
    (
        &[
            13, 17, 17, 17, 16, 17, 17, 17, 17, 16, 16, 16, 15, 15, 14, 13, 13, 12, 12, 11, 11, 11,
            10, 10, 10, 9, 8, 7, 7, 5, 4, 3, 1, 3, 4, 5, 6, 7, 8, 9, 9, 10, 10, 11, 11, 12, 12, 12,
            13, 13, 14, 15, 15, 16, 16, 17, 16, 16, 17, 16, 16, 17, 17, 17, 13,
        ],
        &[
            0x11de, 0x11ffe, 0x13dea, 0x13df6, 0x8eea, 0x13df7, 0x13dee, 0x13deb, 0x13dec, 0x8eee,
            0x8ffe, 0x9efe, 0x47fe, 0x4f7c, 0x23fe, 0x11fe, 0x13fe, 0x8f6, 0x9ee, 0x476, 0x47a,
            0x4f6, 0x23a, 0x27a, 0x27e, 0x13e, 0x9a, 0x4c, 0x4e, 0x12, 0xa, 0x6, 0x0, 0x7, 0xb,
            0x10, 0x22, 0x46, 0x9b, 0x13c, 0x11c, 0x23e, 0x23c, 0x4fe, 0x47e, 0x9fe, 0x8fe, 0x8f7,
            0x13ff, 0x11df, 0x27bc, 0x4f7e, 0x4776, 0x9efa, 0x9ef4, 0x13dfe, 0x8eeb, 0x8ee8,
            0x13dff, 0x8ee9, 0x8eef, 0x11fff, 0x13ded, 0x13def, 0x11dc,
        ],
    ),
    // A.38 ALPHA_COARSE_DT
    (
        &[
            14, 16, 15, 16, 15, 15, 14, 13, 12, 12, 10, 9, 8, 7, 5, 3, 1, 2, 4, 7, 8, 9, 10, 11,
            12, 13, 14, 15, 15, 16, 15, 16, 14,
        ],
        &[
            0x3efc, 0xfbfa, 0x7ddc, 0xfbfe, 0x7dde, 0x7dfc, 0x3ef6, 0x1f76, 0xfba, 0xfbe, 0x3ec,
            0x1f2, 0xf8, 0x7e, 0x1e, 0x6, 0x0, 0x2, 0xe, 0x7f, 0xfa, 0x1f3, 0x3ed, 0x7dc, 0xfbc,
            0x1f7a, 0x3ef7, 0x7dfe, 0x7ddf, 0xfbff, 0x7ddd, 0xfbfb, 0x3efd,
        ],
    ),
    // A.39 ALPHA_FINE_DT
    (
        &[
            16, 18, 18, 18, 17, 17, 17, 18, 17, 17, 17, 16, 16, 16, 15, 15, 14, 14, 13, 13, 13, 12,
            11, 11, 10, 10, 9, 9, 7, 6, 5, 3, 1, 2, 5, 6, 7, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
            14, 14, 15, 15, 16, 16, 16, 17, 17, 17, 17, 17, 18, 17, 18, 18, 18, 16,
        ],
        &[
            0xeeee, 0x3b3ee, 0x3b3f6, 0x3b3fc, 0x1d9bc, 0x1d9bd, 0x1d9b2, 0x3b3fe, 0x1d9be,
            0x1d9f6, 0x1d9fc, 0xecda, 0xecfa, 0xeeef, 0x766e, 0x7776, 0x3b3a, 0x3bba, 0x1d9a,
            0x1ddc, 0x1dde, 0xeec, 0x764, 0x772, 0x3b0, 0x3b8, 0x1da, 0x1de, 0x72, 0x38, 0x1e, 0x6,
            0x0, 0x2, 0x1f, 0x3a, 0x73, 0x1df, 0x1db, 0x3ba, 0x3b1, 0x773, 0x765, 0xeed, 0xecc,
            0x1d9e, 0x1d9c, 0x3bbe, 0x3b3b, 0x777e, 0x767c, 0xeefe, 0xecfc, 0xecd8, 0x1d9fd,
            0x1d9fa, 0x1d9bf, 0x1d9b6, 0x1d9b3, 0x3b3fd, 0x1d9b7, 0x3b3ff, 0x3b3ef, 0x3b3f7,
            0xeeff,
        ],
    ),
    // A.40 BETA_COARSE_F0
    (&[1, 2, 3, 4, 4], &[0x0, 0x2, 0x6, 0xe, 0xf]),
    // A.41 BETA_FINE_F0
    (
        &[1, 2, 3, 4, 5, 6, 7, 8, 8],
        &[0x0, 0x2, 0x6, 0xe, 0x1e, 0x3e, 0x7e, 0xfe, 0xff],
    ),
    // A.42 BETA_COARSE_DF
    (
        &[8, 6, 4, 3, 1, 2, 5, 7, 8],
        &[0xfe, 0x3e, 0xe, 0x6, 0x0, 0x2, 0x1e, 0x7e, 0xff],
    ),
    // A.43 BETA_FINE_DF
    (
        &[13, 12, 10, 9, 8, 7, 5, 3, 1, 2, 4, 7, 8, 9, 9, 11, 13],
        &[
            0x1f1e, 0xf8e, 0x3e2, 0x1f2, 0xfa, 0x7e, 0x1e, 0x6, 0x0, 0x2, 0xe, 0x7f, 0xfb, 0x1f3,
            0x1f0, 0x7c6, 0x1f1f,
        ],
    ),
    // A.44 BETA_COARSE_DT
    (
        &[8, 7, 5, 3, 1, 2, 4, 6, 8],
        &[0xfe, 0x7e, 0x1e, 0x6, 0x0, 0x2, 0xe, 0x3e, 0xff],
    ),
    // A.45 BETA_FINE_DT
    (
        &[15, 14, 12, 10, 8, 7, 5, 3, 1, 2, 4, 7, 7, 9, 11, 13, 15],
        &[
            0x7dfe, 0x3efe, 0xfbe, 0x3ee, 0xfa, 0x7e, 0x1e, 0x6, 0x0, 0x2, 0xe, 0x7f, 0x7c, 0x1f6,
            0x7de, 0x1f7e, 0x7dff,
        ],
    ),
    // A.46 BETA3_COARSE_F0
    (
        &[5, 3, 3, 2, 2, 3, 4, 6, 6],
        &[0x1, 0x6, 0x7, 0x1, 0x2, 0x1, 0x1, 0x1, 0x0],
    ),
    // A.47 BETA3_FINE_F0
    (
        &[7, 5, 4, 4, 4, 3, 3, 3, 3, 3, 4, 5, 6, 6, 7, 7, 7],
        &[
            0xd, 0x2, 0x0, 0xc, 0xe, 0x1, 0x3, 0x5, 0x4, 0x2, 0xd, 0x1f, 0x3d, 0x7, 0x78, 0xc, 0x79,
        ],
    ),
    // A.48 BETA3_COARSE_DF
    (
        &[13, 12, 12, 11, 9, 6, 4, 2, 1, 3, 5, 7, 9, 11, 12, 13, 9],
        &[
            0xa93, 0x548, 0x54b, 0x2a7, 0xab, 0x14, 0x4, 0x0, 0x1, 0x3, 0xb, 0x2b, 0xaa, 0x2a6,
            0x54a, 0xa92, 0xa8,
        ],
    ),
    // A.49 BETA3_FINE_DF
    (
        &[
            14, 15, 14, 13, 13, 12, 11, 11, 9, 8, 7, 6, 5, 4, 3, 2, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11,
            12, 12, 13, 14, 14, 14, 15,
        ],
        &[
            0x19e9, 0x33f7, 0x19f3, 0xcf5, 0xcfc, 0x67d, 0x33c, 0x7ff, 0xce, 0x66, 0x32, 0x18, 0xd,
            0x7, 0x2, 0x0, 0x2, 0x6, 0xe, 0x1e, 0x3e, 0x7e, 0xfe, 0x1fe, 0x3fe, 0x7fe, 0x67f,
            0x67b, 0xcf8, 0x19fa, 0x19f2, 0x19e8, 0x33f6,
        ],
    ),
    // A.50 BETA3_COARSE_DT
    (
        &[15, 15, 14, 12, 10, 7, 5, 3, 1, 2, 4, 6, 8, 11, 14, 14, 9],
        &[
            0xadc, 0xadd, 0x56c, 0x15a, 0x57, 0xb, 0x3, 0x1, 0x1, 0x1, 0x0, 0x4, 0x14, 0xac, 0x56f,
            0x56d, 0x2a,
        ],
    ),
    // A.51 BETA3_FINE_DT
    (
        &[
            16, 16, 16, 16, 16, 16, 15, 14, 12, 11, 10, 9, 8, 7, 5, 3, 1, 2, 4, 7, 8, 9, 10, 11,
            12, 13, 14, 15, 15, 16, 16, 16, 16,
        ],
        &[
            0x501e, 0x501d, 0x501c, 0x501b, 0x510e, 0x510d, 0x2809, 0x1442, 0x500, 0x281, 0x141,
            0xa1, 0x52, 0x2a, 0xb, 0x3, 0x1, 0x0, 0x4, 0x2b, 0x53, 0xa3, 0x145, 0x289, 0x511,
            0xa20, 0x1405, 0x280c, 0x2808, 0x510f, 0x510c, 0x501f, 0x501a,
        ],
    ),
    // A.52 GAMMA_COARSE_F0
    (
        &[
            13, 13, 13, 13, 11, 9, 7, 6, 5, 3, 2, 3, 3, 4, 3, 3, 8, 11, 12, 13, 13,
        ],
        &[
            0xaf4, 0xaf8, 0xaf9, 0xafb, 0x2bc, 0xae, 0x2a, 0x14, 0xb, 0x1, 0x3, 0x5, 0x0, 0x4, 0x4,
            0x3, 0x56, 0x2bf, 0x57b, 0xaf5, 0xafa,
        ],
    ),
    // A.53 GAMMA_FINE_F0
    (
        &[
            12, 13, 13, 12, 12, 12, 12, 11, 9, 10, 9, 8, 8, 7, 7, 6, 5, 5, 4, 4, 3, 3, 4, 4, 5, 5,
            5, 5, 4, 3, 4, 7, 8, 9, 10, 11, 11, 12, 12, 12, 12,
        ],
        &[
            0x4b6, 0x1c6d, 0x1c6c, 0x49b, 0x4b5, 0x4b7, 0xe35, 0x24e, 0x1c7, 0x38c, 0x97, 0x48,
            0xe2, 0x70, 0x73, 0x13, 0x8, 0x17, 0x5, 0xc, 0x4, 0x1, 0xd, 0xa, 0x1f, 0x1e, 0x16,
            0x1d, 0x6, 0x0, 0x7, 0x72, 0x4a, 0x92, 0x12c, 0x24f, 0x24c, 0xe34, 0x4b4, 0x49a, 0xe37,
        ],
    ),
    // A.54 GAMMA_COARSE_DF
    (
        &[
            16, 16, 16, 16, 16, 16, 16, 16, 16, 15, 15, 14, 13, 13, 11, 10, 8, 7, 4, 2, 1, 3, 5, 7,
            8, 10, 11, 13, 13, 14, 15, 16, 16, 16, 16, 16, 16, 16, 16, 16, 8,
        ],
        &[
            0x53e1, 0x53e0, 0x53db, 0x53da, 0x53d9, 0x53e2, 0x53e4, 0x53ea, 0x53eb, 0x29ea, 0x29f4,
            0x14f4, 0xa78, 0xa7f, 0x299, 0x14d, 0x51, 0x2a, 0x4, 0x0, 0x1, 0x3, 0xb, 0x2b, 0x52,
            0x14e, 0x298, 0xa7e, 0xa79, 0x14f7, 0x29f6, 0x53ef, 0x53ee, 0x53e7, 0x53e6, 0x53e3,
            0x53e5, 0x53d8, 0x53d7, 0x53d6, 0x50,
        ],
    ),
    // A.55 GAMMA_FINE_DF
    (
        &[
            17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 16, 16, 16, 15,
            15, 15, 14, 14, 13, 13, 13, 12, 11, 11, 10, 9, 8, 7, 6, 5, 4, 3, 1, 3, 4, 5, 6, 7, 9,
            9, 10, 11, 11, 12, 13, 13, 14, 14, 14, 15, 15, 15, 16, 16, 16, 17, 17, 17, 17, 17, 17,
            17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
        ],
        &[
            0x13e1f, 0x13e35, 0x13e1e, 0x13e1d, 0x13e1c, 0x13e1b, 0x13e1a, 0x13e19, 0x13e34,
            0x13e33, 0x13e18, 0x13ec2, 0x13ec1, 0x13ece, 0x13edf, 0x13e17, 0x13ede, 0x13edd,
            0x9d52, 0x9f18, 0x9f1b, 0x4eaa, 0x4ea8, 0x4fb1, 0x2753, 0x2757, 0x13a8, 0x13e0, 0x13ee,
            0x9d6, 0x4e9, 0x4fa, 0x27b, 0x13c, 0x9c, 0x4d, 0x21, 0x12, 0xb, 0x7, 0x0, 0x6, 0xa,
            0x11, 0x20, 0x4c, 0x13f, 0x13b, 0x27a, 0x4f9, 0x4e8, 0x9d7, 0x13ef, 0x13e2, 0x27da,
            0x27c7, 0x2752, 0x4fb6, 0x4eac, 0x4eab, 0x9f65, 0x9d5a, 0x9d53, 0x13ecd, 0x13edc,
            0x13ecc, 0x13ecf, 0x13ec9, 0x13e32, 0x13ec3, 0x13e16, 0x13ec0, 0x13ec8, 0x13e15,
            0x13e14, 0x13e13, 0x13e12, 0x13e11, 0x13e10, 0x13ab7, 0x13ab6,
        ],
    ),
    // A.56 GAMMA_COARSE_DT
    (
        &[
            17, 17, 17, 17, 16, 17, 16, 16, 16, 15, 14, 13, 12, 12, 10, 9, 8, 7, 5, 3, 1, 2, 4, 7,
            8, 10, 11, 12, 13, 13, 14, 15, 16, 16, 16, 17, 17, 17, 17, 17, 9,
        ],
        &[
            0xa7f3, 0xa7f1, 0xa7f9, 0xa7f8, 0x50e1, 0xa7fe, 0x50e8, 0x50eb, 0x53fe, 0x29fd, 0x143b,
            0xa1b, 0x50c, 0x53e, 0x142, 0xa0, 0x52, 0x2b, 0xb, 0x3, 0x1, 0x0, 0x4, 0x2a, 0x51,
            0x14e, 0x29e, 0x50f, 0xa7e, 0xa1a, 0x1439, 0x2871, 0x50ea, 0x50e9, 0x50e0, 0xa7ff,
            0xa7fb, 0xa7fa, 0xa7f2, 0xa7f0, 0xa6,
        ],
    ),
    // A.57 GAMMA_FINE_DT
    (
        &[
            18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 17, 17, 17, 17, 17, 16, 16,
            16, 15, 15, 15, 14, 14, 13, 13, 12, 12, 11, 10, 9, 8, 7, 6, 5, 2, 1, 3, 5, 6, 7, 8, 10,
            10, 11, 12, 13, 13, 14, 14, 15, 15, 15, 15, 16, 16, 17, 17, 17, 17, 17, 17, 18, 18, 18,
            18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18,
        ],
        &[
            0x31e44, 0x31d1d, 0x31e42, 0x31e16, 0x31e41, 0x31e47, 0x31d1c, 0x31e43, 0x31e73,
            0x31e72, 0x31e15, 0x31e70, 0x31e75, 0x31e7f, 0x31e7e, 0x18e88, 0x18d8b, 0x18e8f,
            0x18f0e, 0x18f3e, 0xc746, 0xc796, 0xc79e, 0x6361, 0x63c9, 0x63d8, 0x31d0, 0x31e6,
            0x18d9, 0x18f1, 0xc6d, 0xc7a, 0x63b, 0x31c, 0x18c, 0xc1, 0x62, 0x33, 0x1b, 0x2, 0x0,
            0x7, 0x1a, 0x32, 0x61, 0xc0, 0x31f, 0x31a, 0x637, 0xc75, 0x18f7, 0x18e9, 0x31ed,
            0x31e0, 0x63d9, 0x63ca, 0x6363, 0x6360, 0xc786, 0xc745, 0x18f3b, 0x18f2e, 0x18e89,
            0x18d88, 0x18d8a, 0x18d89, 0x31e5f, 0x31e74, 0x31e40, 0x31e71, 0x31e46, 0x31e5e,
            0x31e1f, 0x31e45, 0x31e1e, 0x31e14, 0x31e17, 0x31e13, 0x31e12, 0x31e11, 0x31e10,
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acpl_huffman_roundtrip() {
        // Annex A.3 publishes these lengths and cb_off independently of the
        // attached codewords. In particular, only gamma has a signed F0.
        let sizes = [
            17, 33, 33, 65, 33, 65, 5, 9, 9, 17, 9, 17, 9, 17, 17, 33, 17, 33, 21, 41, 41, 81, 41,
            81,
        ];
        let offsets = [
            0, 0, 16, 32, 16, 32, 0, 0, 4, 8, 4, 8, 0, 0, 8, 16, 8, 16, 10, 20, 20, 40, 20, 40,
        ];
        for (i, &(lengths, words)) in TABLES.iter().enumerate() {
            let kind = [Kind::Alpha, Kind::Beta, Kind::Beta3, Kind::Gamma][i / 6];
            let book = [Book::First, Book::Freq, Book::Time][(i % 6) / 2];
            let coarse = i % 2 == 0;
            assert_eq!(lengths.len(), sizes[i]);
            assert_eq!(words.len(), sizes[i]);
            let max_len = *lengths.iter().max().unwrap();
            let mut kraft = 0u32;
            for (symbol, (&n, &word)) in lengths.iter().zip(words).enumerate() {
                assert!(n > 0 && word < 1 << n);
                kraft += 1 << (max_len - n);
                for (other, (&m, &w)) in lengths.iter().zip(words).enumerate() {
                    if symbol != other && m >= n {
                        assert_ne!(word, w >> (m - n), "prefix in A.{}", 34 + i);
                    }
                }
                let bytes = word.to_be_bytes();
                let mut bits = BitReader::new(&bytes);
                bits.skip(32 - usize::from(n)).unwrap();
                assert_eq!(
                    read(&mut bits, kind, coarse, book).unwrap(),
                    symbol as i32 - offsets[i],
                    "A.{} symbol {symbol}",
                    34 + i
                );
                assert_eq!(bits.remaining(), 0);
            }
            assert_eq!(kraft, 1 << max_len, "incomplete tree A.{}", 34 + i);
        }
    }

    #[test]
    fn neutral_coefficients_and_truncated_codewords() {
        // Fine alpha F0 = 16 (one zero bit), coarse beta3 F0 = 0
        // (00001), and coarse gamma F0 = 0 (11).
        let mut bits = BitReader::new(&[0b0_00001_11]);
        assert_eq!(
            read(&mut bits, Kind::Alpha, false, Book::First).unwrap(),
            16
        );
        assert_eq!(read(&mut bits, Kind::Beta3, true, Book::First).unwrap(), 0);
        assert_eq!(read(&mut bits, Kind::Gamma, true, Book::First).unwrap(), 0);
        let mut short = BitReader::new(&[0xff]);
        assert!(matches!(
            read(&mut short, Kind::Alpha, true, Book::First),
            Err(CodecError::NeedMoreData)
        ));
    }
}
