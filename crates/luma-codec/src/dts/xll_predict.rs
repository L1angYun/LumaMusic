//! XLL predictor parameters and per-band reconstruction (TS 102 114 §8.5).
use crate::{CodecError, CodecError::InvalidData, bitstream::BitReader};

// §8.5.4. For i > 0, round(2^16 * tanh((i + 1/2) / 32)).
// All 128 integers were checked against the normative Q16 table.
const REFLECTION: [i32; 128] = [
    0, 3070, 5110, 7140, 9156, 11154, 13132, 15085, 17010, 18904, 20764, 22588, 24373, 26117,
    27818, 29474, 31085, 32648, 34164, 35631, 37049, 38418, 39738, 41008, 42230, 43404, 44530,
    45609, 46642, 47630, 48575, 49477, 50337, 51157, 51937, 52681, 53387, 54059, 54697, 55302,
    55876, 56421, 56937, 57426, 57888, 58326, 58741, 59132, 59502, 59852, 60182, 60494, 60789,
    61066, 61328, 61576, 61809, 62029, 62236, 62431, 62615, 62788, 62951, 63105, 63250, 63386,
    63514, 63635, 63749, 63855, 63956, 64051, 64140, 64224, 64302, 64376, 64446, 64512, 64573,
    64631, 64686, 64737, 64785, 64830, 64873, 64913, 64950, 64986, 65019, 65050, 65079, 65107,
    65133, 65157, 65180, 65202, 65222, 65241, 65259, 65275, 65291, 65306, 65320, 65333, 65345,
    65357, 65368, 65378, 65387, 65396, 65405, 65413, 65420, 65427, 65434, 65440, 65446, 65451,
    65456, 65461, 65466, 65470, 65474, 65478, 65481, 65485, 65488, 65491,
];

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Prediction {
    pub(super) orders: [u8; 8],
    channels: usize,
    fixed: [u8; 8],
    lpc: [[i32; 15]; 8],
    pair: [i32; 4],
    original: [usize; 8],
}

fn unpack(code: u32) -> i32 {
    (code >> 1) as i32 ^ -((code & 1) as i32)
}

impl Prediction {
    /// Table 8-4. Read one band's parameters up to the optional LSB fields.
    pub(super) fn read(r: &mut BitReader<'_>, channels: usize) -> Result<Self, CodecError> {
        if !(1..=8).contains(&channels) {
            return Err(InvalidData("invalid XLL predictor channel count"));
        }
        let mut p = Self {
            channels,
            original: std::array::from_fn(|i| i),
            pair: [0; 4],
            orders: [0; 8],
            fixed: [0; 8],
            lpc: [[0; 15]; 8],
        };
        if r.read_bool()? {
            let bits = channels.next_power_of_two().ilog2();
            let mut seen = 0u8;
            for out in &mut p.original[..channels] {
                *out = r.read_u32(bits)? as usize;
                if *out >= channels || seen & (1 << *out) != 0 {
                    return Err(InvalidData("invalid XLL channel permutation"));
                }
                seen |= 1 << *out;
            }
            for gain in &mut p.pair[..channels / 2] {
                if r.read_bool()? {
                    *gain = unpack(r.read_u32(7)?);
                }
            }
        }
        for order in &mut p.orders[..channels] {
            *order = r.read_u32(4)? as u8;
        }
        for (i, &order) in p.orders[..channels].iter().enumerate() {
            if order == 0 {
                p.fixed[i] = r.read_u32(2)? as u8;
            }
        }
        for (i, &order) in p.orders[..channels].iter().enumerate() {
            let taps = &mut p.lpc[i];
            for k in 0..usize::from(order) {
                let index = unpack(r.read_u32(8)?);
                let reflection = index.signum()
                    * REFLECTION
                        .get(index.unsigned_abs() as usize)
                        .ok_or(InvalidData("invalid XLL reflection coefficient"))?;
                // Step up by one order. Both terms must use the previous
                // order's coefficients, including the middle tap for odd k.
                let prev = *taps;
                for j in 0..k {
                    let product = i64::from(reflection) * i64::from(prev[k - 1 - j]);
                    taps[j] = prev[j] + ((product + 32768) >> 16) as i32;
                }
                taps[k] = reflection;
            }
        }
        Ok(p)
    }

    /// Run only after all frame segments are decoded. Predictor histories
    /// restart at frame boundaries, independently for every frequency band.
    pub(super) fn apply(&self, planes: &mut [Vec<i32>], samples: usize) -> Result<(), CodecError> {
        if planes.len() != self.channels
            || samples == 0
            || planes.iter().any(|ch| ch.len() < samples)
        {
            return Err(InvalidData("invalid XLL prediction buffer"));
        }
        for (i, plane) in planes.iter_mut().enumerate() {
            let data = &mut plane[..samples];
            let order = usize::from(self.orders[i]);
            if order > samples {
                return Err(InvalidData("XLL prediction order exceeds frame"));
            }
            // §8.5.3. Invert each difference with one prefix sum.
            for _ in 0..self.fixed[i] {
                let mut sum = 0i32;
                for x in &mut *data {
                    sum = sum
                        .checked_add(*x)
                        .ok_or(InvalidData("XLL fixed prediction overflow"))?;
                    *x = sum;
                }
            }
            if order == 0 {
                continue;
            }
            // §8.5.4. The first order samples are already PCM. Clip the
            // rounded prediction, then subtract it from the signed residual.
            let taps = &self.lpc[i][..order];
            for n in order..samples {
                let sum: i64 = taps
                    .iter()
                    .zip(data[n - order..n].iter().rev())
                    .map(|(&a, &b)| i64::from(a) * i64::from(b))
                    .sum();
                let predicted = ((sum + 32768) >> 16).clamp(-8_388_608, 8_388_607) as i32;
                data[n] = data[n]
                    .checked_sub(predicted)
                    .ok_or(InvalidData("XLL adaptive prediction overflow"))?;
            }
        }
        // §8.5.5. Decorrelate Q3 pairs before restoring the speaker order.
        for (channels, gain) in planes.chunks_exact_mut(2).zip(self.pair) {
            if gain != 0 {
                let (base, other) = channels.split_at_mut(1);
                for (&x, y) in base[0][..samples].iter().zip(&mut other[0]) {
                    let scaled = (i64::from(gain) * i64::from(x) + 4) >> 3;
                    *y = i32::try_from(i64::from(*y) + scaled)
                        .map_err(|_| InvalidData("XLL pair decorrelation overflow"))?;
                }
            }
        }
        // Move only Vec handles. The validated permutation gives the final
        // destination of each current plane, so every swap fixes one slot.
        let mut dest = self.original;
        for i in 0..self.channels {
            while dest[i] != i {
                let j = dest[i];
                planes.swap(i, j);
                dest.swap(i, j);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (i, b) in text.bytes().filter(u8::is_ascii_digit).enumerate() {
            if i % 8 == 0 {
                bytes.push(0);
            }
            bytes[i / 8] |= (b - b'0') << (7 - i % 8);
        }
        bytes
    }

    #[test]
    fn fixed_orders_accumulate_the_entire_frame_without_persistent_history() {
        let bits = pack("0 0000 0000 0000 0000 00 01 10 11");
        let pred = Prediction::read(&mut BitReader::new(&bits), 4).unwrap();
        for _ in 0..2 {
            let mut samples = vec![vec![1, 0, 0, 0, 0, 999]; 4];
            pred.apply(&mut samples, 5).unwrap();
            assert_eq!(samples[0], [1, 0, 0, 0, 0, 999]);
            assert_eq!(samples[1], [1, 1, 1, 1, 1, 999]);
            assert_eq!(samples[2], [1, 2, 3, 4, 5, 999]);
            assert_eq!(samples[3], [1, 3, 6, 10, 15, 999]);
        }
    }

    #[test]
    fn reflection_to_lpc_keeps_warmup_and_rounds_signed_values() {
        // Two LAR indices +1/-2. The direct-form coefficients are
        // 3070 + round(3070 * -5110 / 65536) = 2831 and -5110.
        let bits = pack("0 0010 0000 01 00000010 00000011 1010");
        let mut r = BitReader::new(&bits);
        let pred = Prediction::read(&mut r, 2).unwrap();
        assert_eq!(r.read_u32(4).unwrap(), 10);
        assert_eq!(&pred.orders[..2], &[2, 0]);
        // The same two-segment synthetic frame was decoded with dca.
        let mut samples = [vec![0; 512], vec![1; 512]];
        samples[0][..6].copy_from_slice(&[16384, 8192, 0, 1, 6, -7]);
        pred.apply(&mut samples, 512).unwrap();
        assert_eq!(&samples[0][..8], &[16384, 8192, 924, 600, 52, 38, 2, 3]);
        assert!(samples[0][8..].iter().all(|&x| x == 0));
        assert!(samples[1].iter().copied().eq(1..=512));
        assert!(pred.apply(&mut samples, 1).is_err());
    }

    #[test]
    fn decorrelate_in_coded_order_before_permuting_an_odd_set() {
        let bits = pack("1 10 00 01 1 0000111 0000 0000 0000 00 00 00");
        let pred = Prediction::read(&mut BitReader::new(&bits), 3).unwrap();
        let mut samples = [vec![10, -9, 7], vec![2, 4, 0], vec![1, 2, 3]];
        pred.apply(&mut samples, 3).unwrap();
        assert_eq!(samples, [vec![-3, 9, -3], vec![1, 2, 3], vec![10, -9, 7]]);
    }

    #[test]
    fn invalid_maps_indices_and_arithmetic_never_wrap() {
        for (count, bits) in [
            (0, "0"),
            (9, "0"),
            (2, "1 0 0"),
            (3, "1 00 01 11"),
            (1, "0 0001 11111111"),
            (1, "0 1111"),
        ] {
            assert!(Prediction::read(&mut BitReader::new(&pack(bits)), count).is_err());
        }
        let pred = Prediction::read(&mut BitReader::new(&pack("0 0000 01")), 1).unwrap();
        assert!(pred.apply(&mut [], 1).is_err());
        assert!(pred.apply(&mut [vec![1]], 2).is_err());
        assert!(pred.apply(&mut [vec![i32::MAX, 1]], 2).is_err());
    }
}
