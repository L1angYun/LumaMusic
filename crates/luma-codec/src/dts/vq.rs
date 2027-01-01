//! ACE recursive pulse-vector reconstruction (TS 103 491 §9.10.4).
//! The split and pulse counts are bitstream decisions. Keep their fixed
//! point arithmetic separate from the floating point synthesis.
use super::ace_bits::{Bits, center};
use crate::CodecError;
#[path = "vq_tables.rs"]
mod tables;
use tables::{K_ESTIMATION_COEFFICIENTS, MAX_BAND_SIZE, MAX_BITS_FOR_N, MAX_K_FOR_N};

type Result<T> = std::result::Result<T, CodecError>;
const INVALID: CodecError = CodecError::InvalidData("invalid DTS-UHD vector");

pub(super) struct Config {
    pub highres: bool,
    pub shf: bool,
    pub conditioning: usize,
    pub seed: u32,
}

// Table 8-24. The seven-bit index is a fraction of one octave. The
// nine-bit result is the octave multiplier, including the leading 1.
const EXP2: [usize; 128] = [
    512, 515, 518, 520, 523, 526, 529, 532, 535, 538, 540, 543, 546, 549, 552, 555, 558, 561, 564,
    567, 571, 574, 577, 580, 583, 586, 589, 593, 596, 599, 602, 606, 609, 612, 616, 619, 622, 626,
    629, 632, 636, 639, 643, 646, 650, 653, 657, 660, 664, 668, 671, 675, 679, 682, 686, 690, 693,
    697, 701, 705, 709, 712, 716, 720, 724, 728, 732, 736, 740, 744, 748, 752, 756, 760, 764, 769,
    773, 777, 781, 785, 790, 794, 798, 803, 807, 811, 816, 820, 825, 829, 834, 838, 843, 847, 852,
    856, 861, 866, 870, 875, 880, 885, 890, 894, 899, 904, 909, 914, 919, 924, 929, 934, 939, 944,
    949, 954, 960, 965, 970, 975, 981, 986, 991, 997, 1002, 1007, 1013, 1018,
];

// P(n,k) = C(n+k-1,k). Only representable (n,k) pairs occur. The
// concatenated rows occupy under 14 KiB and permit binary unranking.
const START: [usize; MAX_BAND_SIZE + 1] = {
    let mut start = [0; MAX_BAND_SIZE + 1];
    let mut i = 0;
    while i < MAX_BAND_SIZE {
        start[i + 1] = start[i] + MAX_K_FOR_N[i] + 1;
        i += 1;
    }
    start
};

static PYRAMIDS: [u32; START[MAX_BAND_SIZE]] = {
    let mut table = [1; START[MAX_BAND_SIZE]];
    let mut n = 1;
    while n <= MAX_BAND_SIZE {
        let mut k = 1;
        while k <= MAX_K_FOR_N[n - 1] {
            let i = START[n - 1] + k;
            let count = table[i - 1] as u64 * (n + k - 1) as u64 / k as u64;
            assert!(count <= u32::MAX as u64);
            table[i] = count as u32;
            k += 1;
        }
        n += 1;
    }
    table
};

fn pyramid(n: usize, k: usize) -> usize {
    PYRAMIDS[START[n - 1] + k] as usize
}

// Table 9-97. Vectors are ordered by increasing weight of the tail.
// P(n,j) is the first rank with at least j+1 pulses in the tail.
fn unrank(mut rank: usize, mut k: usize, v: &mut [f32]) {
    let n = v.len();
    for (i, x) in v.iter_mut().enumerate() {
        let row = START[n - i - 1];
        let tail = PYRAMIDS[row..row + k].partition_point(|&base| base as usize <= rank);
        *x = (k - tail) as f32;
        if tail != 0 {
            rank -= PYRAMIDS[row + tail - 1] as usize;
        }
        k = tail;
    }
}

fn split_threshold(n: usize, highres: bool) -> usize {
    if !highres && n <= 6 {
        [10, 17, 23, 29, 35][n - 2]
    } else {
        MAX_BITS_FOR_N[n - 2]
    }
}

// Table 9-107. Use Q9 for the fixed point K estimate. Rounding in
// §8.4.1 sends exact half-integers to the smaller adjacent integer.
fn pulses(n: usize, budget: usize, available: usize, highres: bool) -> usize {
    let max_k = MAX_K_FOR_N[n - 1].min(if highres { 256 } else { 128 });
    let max_bits = if n <= 5 || (!highres && n == 6) {
        split_threshold(n, highres)
    } else {
        32 + n.min(max_k)
    };
    let bits = budget.min(max_bits).min(available);
    if bits < 2 {
        return 0;
    }
    let [c0, c1] = K_ESTIMATION_COEFFICIENTS[n - 2];
    let exp = (bits << 9) / (n - 1);
    let multiplier = EXP2[(exp & 511) >> 2];
    let term = ((multiplier * c1) << (exp >> 9)) >> 9;
    let mut k = ((term.saturating_sub(c0) + 255) >> 9).clamp(1, max_k);
    // Hard bound: at most min(n,k) independent signs plus a truncated
    // binary index whose longest representation is ceil(log2(P(n,k))).
    while k > 0 {
        let rank_bits = usize::BITS - (pyramid(n, k) - 1).leading_zeros();
        if rank_bits as usize + n.min(k) <= available {
            break;
        }
        k -= 1;
    }
    k
}

// Table 9-95. LBFP has four fractional bits. The "b" in exponent_1
// denotes the bit budget. The quantizer has at most 256 intervals.
fn quant_level(budget: usize, n: usize, log_n: f32) -> usize {
    if budget <= 2 {
        return 1;
    }
    let exp = (budget * 16 / (n - 1) + (8.0 * log_n) as usize)
        .saturating_sub(16)
        .min((budget - 2) << 4);
    if exp < 8 {
        1
    } else if exp >= 128 {
        256
    } else {
        let value = (EXP2[(exp & 15) << 3] << (exp >> 4)) >> 9;
        (value + 1) & !1
    }
}

#[derive(Debug)]
pub(super) struct Split {
    pub bits: [usize; 2],
    pub norm: [f32; 2],
    pub final_split: bool,
}

pub(super) fn split(bits: &mut Bits<'_>, allocated: usize, n: usize, log_n: f32) -> Result<Split> {
    partition(bits, allocated, n, log_n, false)
}

// Endpoints code just one non-zero child. A one-slot pulse vector
// places the equal-energy case first in the alphabet. An M/S pair
// uses an unpermuted angle, as do vectors that span multiple slots.
fn partition(
    bits: &mut Bits<'_>,
    allocated: usize,
    n: usize,
    log_n: f32,
    centered: bool,
) -> Result<Split> {
    if !(2..=2 * MAX_BAND_SIZE).contains(&n) || allocated > bits.remaining() {
        return Err(INVALID);
    }
    let q = quant_level(allocated, n, log_n);
    let start = bits.position();
    let mut index = if allocated > 0 {
        bits.uniform(q + 1)?
    } else {
        q
    };
    if centered {
        index = center(q + 1, q / 2, index)?;
    }
    let budget = allocated
        .checked_sub(bits.position() - start)
        .ok_or(INVALID)?;
    if index == 0 || index == q {
        let large = usize::from(index == 0);
        let mut split = Split {
            bits: [0; 2],
            norm: [0.; 2],
            final_split: true,
        };
        split.bits[large] = budget;
        split.norm[large] = 1.;
        return Ok(split);
    }
    // The table contains signed Q11 log2(norm_1/norm_2) values. An
    // n/2-dimensional child has n/2 - 1 free shape dimensions.
    let beta = tables::beta(q, index);
    let delta = (-(n as i32 / 2 - 1) * beta + 1024) >> 11;
    let first = ((budget as i32 - delta + 1) / 2).clamp(0, budget as i32) as usize;
    let energy_ratio = (beta as f32 / 1024.).exp2();
    let ratio_inv = 1. / (1. + energy_ratio);
    Ok(Split {
        bits: [first, budget - first],
        norm: [(energy_ratio * ratio_inv).sqrt(), ratio_inv.sqrt()],
        final_split: false,
    })
}

pub(super) fn normalize(vector: &mut [f32], gain: f32) {
    let energy = vector.iter().map(|x| x * x).sum::<f32>();
    if energy > 0. {
        let factor = gain / energy.sqrt();
        for sample in vector {
            *sample *= factor;
        }
    }
}

// Tables 9-98..102. Recondition sparse pulse groups independently within
// each time slot. The fourth coefficient in table 9-99 ("d") is the
// third trigonometric value used by that table's normalization.
fn recondition(v: &mut [f32], k: usize, blocks: usize, level: usize) {
    // The sparse/dense test is on pulses per coefficient, independent
    // of how many time slots the encoder selected. The missing operator
    // in Table 9-98 is division by the level's decay constant.
    if level == 0 || k == 0 || 2 * k >= v.len() {
        return;
    }
    let width = v.len() / blocks;
    if width < 4 {
        return;
    }
    let strength = [0., 0.36, 0.47, 0.75][level];
    let sigma = (-3.0 * (k as f32 / v.len() as f32).powf(0.73) / strength).exp();
    let angle = sigma * std::f32::consts::FRAC_PI_4;
    let (b, a) = angle.sin_cos();
    let c = (2. * angle).sin();
    let scale = (a * a + 2. * b * b + c * c).sqrt().recip();
    let matrix = [[a, -b, b, -c], [b, a, c, b], [-b, -c, a, b], [c, -b, -b, a]];
    let rotate = |block: &mut [f32]| {
        for segment in block.chunks_exact_mut(4) {
            let rotated = matrix.map(|row| {
                row.into_iter()
                    .zip(segment.iter())
                    .map(|(x, &y)| x * y)
                    .sum::<f32>()
                    * scale
            });
            segment.copy_from_slice(&rotated);
        }
    };
    let mut tmp = [0.; MAX_BAND_SIZE];
    for block in v.chunks_exact_mut(width) {
        if !width.is_multiple_of(4) {
            rotate(block);
            block.reverse();
        }
        rotate(block);
        let cols = width / 4;
        for (i, x) in block[..4 * cols].iter().enumerate() {
            tmp[(i % 4) * cols + i / 4] = *x;
        }
        block[..4 * cols].copy_from_slice(&tmp[..4 * cols]);
    }
}

impl Config {
    fn leaf(
        &mut self,
        bits: &mut Bits<'_>,
        budget: usize,
        available: usize,
        blocks: usize,
        gain: f32,
        v: &mut [f32],
    ) -> Result<()> {
        let n = v.len();
        let k = pulses(n, budget, available, self.highres);
        if k != 0 {
            let rank = bits.uniform(pyramid(n, k))?;
            unrank(rank, k, v);
            // Sign bits follow the rank, one per nonzero coefficient.
            for x in &mut *v {
                if *x != 0. && bits.flag()? {
                    *x = -*x;
                }
            }
            recondition(v, k, blocks, self.conditioning);
        } else if self.shf && gain > 0. {
            // §9.10.4.8 leaves noise generation to the decoder. A
            // frame-local seed keeps seek and continuous output aligned.
            for x in &mut *v {
                self.seed ^= self.seed << 13;
                self.seed ^= self.seed >> 17;
                self.seed ^= self.seed << 5;
                *x = if self.seed >> 31 == 0 { -1. } else { 1. };
            }
        } else {
            v.fill(0.);
            return Ok(());
        }
        normalize(v, gain);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn read(
        &mut self,
        bits: &mut Bits<'_>,
        budget: usize,
        end: usize,
        blocks: usize,
        log_n: f32,
        depth: usize,
        gain: f32,
        v: &mut [f32],
    ) -> Result<()> {
        let n = v.len();
        let available = end.checked_sub(bits.position()).ok_or(INVALID)?;
        let budget = budget.min(available);
        if n < 4
            || depth > 3 + usize::from(self.highres)
            || budget <= split_threshold(n, self.highres)
        {
            return self.leaf(bits, budget, available, blocks, gain, v);
        }
        let mut branch = partition(bits, budget, n, log_n, blocks == 1)?;
        let (left, right) = v.split_at_mut(n.div_ceil(2));
        let halves = [left, right];
        let first = usize::from(branch.bits[1] > branch.bits[0]);
        let before = bits.position();
        for child in [first, 1 - first] {
            self.read(
                bits,
                branch.bits[child],
                end,
                blocks.div_ceil(2),
                log_n - 1.,
                depth + 1,
                gain * branch.norm[child],
                halves[child],
            )?;
            if child == first && !branch.final_split {
                let spent = bits.position() - before;
                branch.bits[1 - first] += branch.bits[first].saturating_sub(spent + 3);
            }
        }
        Ok(())
    }
}

pub(super) fn decode(
    bits: &mut Bits<'_>,
    allocated: usize,
    remaining: usize,
    blocks: usize,
    log_n: f32,
    cfg: &mut Config,
    vector: &mut [f32],
) -> Result<()> {
    if !(2..=MAX_BAND_SIZE).contains(&vector.len())
        || !blocks.is_power_of_two()
        || blocks > 16
        || cfg.conditioning > 3
        || remaining > bits.remaining()
    {
        return Err(INVALID);
    }
    cfg.read(
        bits,
        allocated,
        bits.position() + remaining,
        blocks,
        log_n,
        0,
        1.,
        vector,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            highres: false,
            shf: true,
            conditioning: 1,
            seed: 42,
        }
    }

    #[test]
    fn pyramid_unranking_is_descending_lexicographic() {
        let expected = [
            [2., 0., 0.],
            [1., 1., 0.],
            [1., 0., 1.],
            [0., 2., 0.],
            [0., 1., 1.],
            [0., 0., 2.],
        ];
        assert_eq!(pyramid(3, 2), expected.len());
        for (rank, want) in expected.into_iter().enumerate() {
            let mut v = [0.; 3];
            unrank(rank, 2, &mut v);
            assert_eq!(v, want);
        }
        // Largest unsigned alphabet in the table is close to 2^32.
        assert_eq!(pyramid(6, 217), 4_294_249_674);
        let mut v = [0.; 6];
        unrank(pyramid(6, 217) - 1, 217, &mut v);
        assert_eq!(v, [0., 0., 0., 0., 0., 217.]);
    }

    #[test]
    fn pulse_count_respects_the_hard_limit_even_for_dense_vectors() {
        for n in 2..=MAX_BAND_SIZE {
            for high in [false, true] {
                for available in 0..=48 {
                    let k = pulses(n, 630, available, high);
                    let longest = (usize::BITS - (pyramid(n, k) - 1).leading_zeros()) as usize;
                    assert!(longest + n.min(k) <= available);
                    if !high {
                        assert!(k <= 128);
                    }
                }
            }
        }
    }

    #[test]
    fn read_rank_before_nonzero_signs() {
        // N=2, K=3, rank=1 selects (2,1). Signs 10 invert only bin zero.
        assert_eq!(pulses(2, 4, 8, false), 3);
        let mut bits = Bits::new(&[0b0110_1111]);
        let mut v = [0.; 2];
        decode(&mut bits, 4, 8, 1, 1., &mut config(), &mut v).unwrap();
        assert_eq!(bits.position(), 4);
        assert!((v[0] + 2. * v[1]).abs() < 1e-6 && v[1] > 0.);
        assert!((v[0] * v[0] + v[1] * v[1] - 1.).abs() < 1e-6);
    }

    #[test]
    fn one_slot_centers_the_ratio_while_multislot_uses_raw_order() {
        let mut a = Bits::new(&[0; 8]);
        let mut b = a.clone();
        let pair = partition(&mut a, 50, 8, 3., true).unwrap();
        assert!(!pair.final_split);
        assert_eq!(pair.norm, [std::f32::consts::FRAC_1_SQRT_2; 2]);
        assert!(pair.bits[0].abs_diff(pair.bits[1]) <= 1);
        assert_eq!(pair.bits.iter().sum::<usize>() + a.position(), 50);
        let endpoint = partition(&mut b, 50, 8, 3., false).unwrap();
        assert!(endpoint.final_split);
        assert_eq!(endpoint.norm, [0., 1.]);
        assert_eq!(endpoint.bits, [0, 50 - b.position()]);
    }

    #[test]
    fn split_tree_stays_inside_the_available_payload() {
        let mut seed = 1_u32;
        let payload: [u8; 160] = std::array::from_fn(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        });
        for n in [8usize, 16, 32, 48, 80, 96, 160, 176, 208] {
            for highres in [false, true] {
                for available in [0, 1, 2, 3, 16, 40, 65, 88, 129, 300, 750] {
                    let mut v = vec![0.; n];
                    let mut cfg = Config {
                        highres,
                        ..config()
                    };
                    let mut bits = Bits::new(&payload);
                    decode(
                        &mut bits,
                        available,
                        available,
                        8,
                        (n as f32).log2(),
                        &mut cfg,
                        &mut v,
                    )
                    .unwrap();
                    assert!(bits.position() <= available);
                    let energy = v.iter().map(|x| x * x).sum::<f32>();
                    assert!(
                        (energy - 1.).abs() < 1e-5,
                        "{n} {highres} {available}: {energy}"
                    );
                }
            }
        }
    }

    #[test]
    fn reconditioning_depends_on_pulse_density_within_the_vector() {
        // One pulse in eight bins: a single time slot still has a
        // sparse vector. After interleaving its four rotations occupy
        // alternating bins. The angle is set by density 1/8 and level 3.
        let mut sparse = [1., 0., 0., 0., 0., 0., 0., 0.];
        let mut dense = sparse;
        recondition(&mut sparse, 1, 1, 3);
        assert!((sparse[0] - 0.78032).abs() < 1e-5);
        assert!((sparse[2] - 0.26456).abs() < 1e-5);
        assert_eq!(sparse[4], -sparse[2]);
        assert!(sparse[6] > 0.5);
        assert!(sparse[1..].iter().step_by(2).all(|&x| x == 0.));
        dense[0] = 4.;
        recondition(&mut dense, 4, 1, 3);
        assert_eq!(dense, [4., 0., 0., 0., 0., 0., 0., 0.]);
    }

    #[test]
    fn empty_vectors_and_sparse_reconditioning_are_finite() {
        let mut bits = Bits::new(&[]);
        let mut cfg = config();
        let mut v = [12.; 16];
        cfg.shf = false;
        decode(&mut bits, 0, 0, 4, 4., &mut cfg, &mut v).unwrap();
        assert_eq!(v, [0.; 16]);
        cfg.shf = true;
        decode(&mut bits, 0, 0, 4, 4., &mut cfg, &mut v).unwrap();
        assert!(v.iter().all(|x| x.abs() == 0.25));
        assert_eq!(bits.position(), 0);
        let mut v = [0.; 24];
        v[4] = 1.;
        recondition(&mut v, 1, 4, 2);
        assert!(v[6..].iter().all(|x| *x == 0.));
        assert!(v[..6].iter().filter(|x| x.abs() > 1e-4).count() > 1);
        assert!((v.iter().map(|x| x * x).sum::<f32>() - 1.).abs() < 1e-5);
    }

    #[test]
    fn highres_thresholds_and_pulse_caps_follow_tables() {
        assert_eq!(
            [2usize, 3, 4, 5, 6, 7].map(|n| split_threshold(n, false)),
            [10, 17, 23, 29, 35, 39]
        );
        assert_eq!(
            [2usize, 3, 4, 5, 6, 7].map(|n| split_threshold(n, true)),
            [11, 19, 26, 33, 38, 39]
        );
        for n in 2..=6 {
            let low = pulses(n, 1000, usize::MAX, false);
            let high = pulses(n, 1000, usize::MAX, true);
            assert!(low <= 128, "n={n} low={low}");
            assert!(high <= MAX_K_FOR_N[n - 1].min(256), "n={n} high={high}");
            assert!(high >= low, "n={n} low={low} high={high}");
        }
        // Vectors up to six bins exceed 128 pulses only at high resolution.
        assert!(pulses(4, 1000, usize::MAX, false) <= 128);
        assert!(pulses(4, 1000, usize::MAX, true) > 128);
        assert!(pulses(6, 1000, usize::MAX, false) <= 128);
        assert!(pulses(6, 1000, usize::MAX, true) > 128);
    }

    #[test]
    fn split_depth_allows_one_extra_level_only_in_highres() {
        let payload = [0xa5; 64];
        let run = |highres: bool, depth: usize, leaf: bool| {
            let mut cfg = Config {
                highres,
                ..config()
            };
            let mut bits = Bits::new(&payload);
            let mut v = [0.; 4];
            if leaf {
                cfg.leaf(&mut bits, 30, 512, 1, 1., &mut v).unwrap();
            } else {
                cfg.read(&mut bits, 30, 512, 1, 2., depth, 1., &mut v)
                    .unwrap();
            }
            (bits.position(), v)
        };
        let leaf_low = run(false, 0, true);
        let leaf_high = run(true, 0, true);
        // Low resolution stops splitting after depth 3; high resolution
        // allows depth 4 and stops at depth 5.
        assert_eq!(run(false, 4, false), leaf_low);
        assert_eq!(run(false, 5, false), leaf_low);
        assert_ne!(run(true, 4, false), leaf_high);
        assert_eq!(run(true, 5, false), leaf_high);
    }
}
