//! Map the coded Core and extension channels to the PCM sink's WAVE order.
use super::sync::DtsCoreHeader;
use crate::CodecError::{self, InvalidData, UnsupportedFeature};
use std::f32::consts::FRAC_1_SQRT_2;

// ETSI TS 102 114, Table 6-22. The coded order follows ascending bits in
// each set, except that LFE is interpolated into its own final PCM plane.
const C: u32 = 1;
const L: u32 = 2;
const R: u32 = 4;
const LS: u32 = 8;
const RS: u32 = 16;
const LFE: u32 = 32;
const CS: u32 = 64;
const LSR: u32 = 128;
const RSR: u32 = 256;
const LSS: u32 = 512;
const RSS: u32 = 1024;
const SURROUND: u32 = LS | RS;
const REAR: u32 = LSR | RSR;
const SIDE: u32 = LSS | RSS;
const MAX_SPEAKERS: usize = 32;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Layout {
    pub primary: usize,
    pub full: usize,
    pub channels: usize,
    pub xch: bool,
    speakers: [usize; MAX_SPEAKERS],
    order: [usize; MAX_SPEAKERS],
    mix: [[f32; 2]; MAX_SPEAKERS],
}

impl Layout {
    /// XLL planes are in ascending speaker-bit order across all active sets.
    /// Several DTS speakers can share one WAVE position. As in FFmpeg's
    /// ff_dca_set_channel_layout, keep the lowest DTS id at each position.
    pub(super) fn lossless(mask: u32) -> Result<Self, CodecError> {
        const WAVE: [usize; 28] = [
            2, 0, 1, 9, 10, 3, 8, 4, 5, 9, 10, 6, 7, 12, 13, 14, 3, 6, 7, 11, 12, 14, 16, 15, 17,
            8, 4, 5,
        ];
        if mask == 0 || mask >> WAVE.len() != 0 {
            return Err(UnsupportedFeature("XLL speaker layout".into()));
        }
        // In 7.0/7.1 wide the legacy surrounds occupy the back pair.
        let wide = mask & !LFE == 0x6001f;
        let mut wave = [None; 18];
        let mut speakers = [0; MAX_SPEAKERS];
        let mut full = 0;
        for (id, &pos) in WAVE.iter().enumerate() {
            if mask & (1 << id) != 0 {
                let pos = if wide && matches!(id, 3 | 4) {
                    id + 1
                } else {
                    pos
                };
                wave[pos].get_or_insert(full);
                speakers[full] = id;
                full += 1;
            }
        }

        let mut channels = 0;
        let mut order = [0; MAX_SPEAKERS];
        let mut mix = [[0.; 2]; MAX_SPEAKERS];
        let mut gain = [0_f32; 2];
        for (pos, &ch) in wave.iter().enumerate() {
            let Some(ch) = ch else { continue };
            order[channels] = ch;
            channels += 1;
            // Keep the Core stereo fold for ordinary beds. Distribute
            // overhead centre speakers equally and omit both LFE slots.
            mix[ch] = match pos {
                0 => [1., 0.],
                1 => [0., 1.],
                2 => [FRAC_1_SQRT_2; 2],
                3 => [0.; 2],
                4 | 9 if wave[4].is_some() && wave[9].is_some() => [0.5, 0.],
                5 | 10 if wave[5].is_some() && wave[10].is_some() => [0., 0.5],
                4 | 6 | 9 | 12 | 15 => [FRAC_1_SQRT_2, 0.],
                5 | 7 | 10 | 14 | 17 => [0., FRAC_1_SQRT_2],
                _ => [0.5; 2],
            };
            gain[0] += mix[ch][0];
            gain[1] += mix[ch][1];
        }
        // Use the same normalization for asymmetric layouts on both sides.
        let peak = gain[0].max(gain[1]);
        if peak > 0. {
            for pair in &mut mix[..full] {
                pair[0] /= peak;
                pair[1] /= peak;
            }
        }
        Ok(Self {
            primary: full,
            full,
            channels,
            xch: false,
            speakers,
            order,
            mix,
        })
    }

    /// Original DTS ids in coded plane order, before WAVE aliasing.
    pub(super) fn speakers(&self) -> &[usize] {
        &self.speakers[..self.channels.max(self.full)]
    }

    pub(super) fn native_order(&self) -> &[usize] {
        &self.order[..self.channels]
    }

    pub(super) fn new(
        h: &DtsCoreHeader,
        xch: bool,
        xxch: Option<(u32, u32)>,
    ) -> Result<Self, CodecError> {
        Self::from_mode(h.amode, h.lff != 0, xch, xxch)
    }

    fn from_mode(
        amode: u8,
        lfe: bool,
        xch: bool,
        xxch: Option<(u32, u32)>,
    ) -> Result<Self, CodecError> {
        // Table 5-4. Sum/difference coding is undone in the subband domain.
        let base = match amode {
            0 => C,
            1..=4 => L | R,
            5 => C | L | R,
            6 => L | R | CS,
            7 => C | L | R | CS,
            8 => L | R | SURROUND,
            9 => C | L | R | SURROUND,
            _ => return Err(UnsupportedFeature("DTS Core channel arrangement".into())),
        };
        let primary = base.count_ones() as usize;
        let (core, extra) = if let Some((core, extra)) = xxch {
            if xch || core & extra != 0 || (core & LFE != 0) != lfe {
                return Err(InvalidData("inconsistent DTS XXCh speaker masks"));
            }
            let main = core & !LFE;
            let pair = main & (SURROUND | REAR | SIDE);
            // XXCh can replace the legacy surround pair with explicitly
            // located side or rear speakers, without changing its plane order.
            if main != base
                && !(base & SURROUND == SURROUND
                    && matches!(pair, REAR | SIDE)
                    && main & !pair == base & !SURROUND)
            {
                return Err(InvalidData("DTS XXCh core mask disagrees with AMODE"));
            }
            if !matches!(extra, CS | REAR | SIDE) {
                return Err(UnsupportedFeature("DTS XXCh speaker positions".into()));
            }
            (main, extra)
        } else if xch {
            if base & SURROUND == 0 {
                return Err(UnsupportedFeature("DTS XCh without a surround pair".into()));
            }
            (base, CS)
        } else {
            (base, 0)
        };
        let full = primary + extra.count_ones() as usize;
        let channels = full + usize::from(lfe);
        let mut coded = [0; 8];
        let mut speakers = [0; MAX_SPEAKERS];
        let mut next = 0;
        for mut mask in [core, extra, if lfe { LFE } else { 0 }] {
            while mask != 0 {
                let speaker = 1 << mask.trailing_zeros();
                mask ^= speaker;
                speakers[next] = speaker.trailing_zeros() as usize;
                coded[next] = match speaker {
                    // If Lss/Rss are explicit, legacy Ls/Rs become backs.
                    LS if (core | extra) & SIDE != 0 => LSR,
                    RS if (core | extra) & SIDE != 0 => RSR,
                    LS => LSS,
                    RS => RSS,
                    _ => speaker,
                };
                next += 1;
            }
        }
        let mut order = [0; MAX_SPEAKERS];
        let mut mix = [[0.; 2]; MAX_SPEAKERS];
        let mut gain = 0.;
        // Lo/Ro per BS.775: -3 dB centre and same-side surround, no LFE.
        // Split a single back centre between both sides. For 7.1, combine
        // each side/back pair at equal power before the usual stereo fold.
        let has_two_pairs = ((core | extra) & (SURROUND | SIDE | REAR)).count_ones() == 4;
        let surround = if has_two_pairs { 0.5 } else { FRAC_1_SQRT_2 };
        for (i, &speaker) in coded[..channels].iter().enumerate() {
            order[i] = i;
            mix[i] = match speaker {
                L => [1., 0.],
                R => [0., 1.],
                C => [FRAC_1_SQRT_2; 2],
                CS => [0.5; 2],
                LSS | LSR => [surround, 0.],
                RSS | RSR => [0., surround],
                LFE => [0.; 2],
                _ => unreachable!(),
            };
            gain += mix[i][0];
        }
        // Every supported arrangement is symmetric. One fixed gain for
        // both outputs retains the stereo image and bounds coherent peaks.
        for pair in &mut mix[..channels] {
            pair[0] /= gain;
            pair[1] /= gain;
        }
        order[..channels].sort_unstable_by_key(|&i| match coded[i] {
            L => 0,
            R => 1,
            C => 2,
            LFE => 3,
            LSR => 4,
            RSR => 5,
            CS => 6,
            LSS => 7,
            RSS => 8,
            _ => unreachable!(),
        });
        Ok(Self {
            primary,
            full,
            channels,
            xch,
            speakers,
            order,
            mix,
        })
    }

    pub(super) fn write(&self, pcm: &[Vec<f32>], n: usize, native: bool, dst: &mut Vec<f32>) {
        if native {
            dst.reserve(n * self.channels);
            for i in 0..n {
                for &ch in &self.order[..self.channels] {
                    dst.push(pcm[ch][i]);
                }
            }
        } else {
            dst.reserve(n * 2);
            for i in 0..n {
                let mut pair = [0.; 2];
                for (plane, &[left, right]) in pcm.iter().zip(&self.mix[..self.full]) {
                    pair[0] += plane[i] * left;
                    pair[1] += plane[i] * right;
                }
                dst.extend_from_slice(&pair);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(layout: Layout, native: bool) -> Vec<f32> {
        // Give each coded channel a distinct value and check the append contract.
        let pcm: Vec<_> = (1..=layout.channels)
            .map(|ch| vec![ch as f32, -(ch as f32)])
            .collect();
        let mut dst = vec![99.];
        layout.write(&pcm, 2, native, &mut dst);
        assert_eq!(dst.remove(0), 99.);
        let (first, second) = dst.split_at(dst.len() / 2);
        for (&a, &b) in first.iter().zip(second) {
            assert_eq!(a, -b);
        }
        first.to_vec()
    }

    #[test]
    fn every_core_mode_and_lfe_slot_uses_wave_channel_order() {
        for (amode, expected) in [
            (0, &[1., 2.][..]),
            (1, &[1., 2., 3.]),
            (2, &[1., 2., 3.]),
            (3, &[1., 2., 3.]),
            (4, &[1., 2., 3.]),
            (5, &[2., 3., 1., 4.]),
            (6, &[1., 2., 4., 3.]),
            (7, &[2., 3., 1., 5., 4.]),
            (8, &[1., 2., 5., 3., 4.]),
            (9, &[2., 3., 1., 6., 4., 5.]),
        ] {
            let layout = Layout::from_mode(amode, true, false, None).unwrap();
            assert_eq!(layout.primary, expected.len() - 1);
            assert_eq!(layout.full, layout.primary);
            assert_eq!(render(layout, true), expected);
        }
        let mono = Layout::from_mode(0, false, false, None).unwrap();
        assert_eq!(render(mono, false), [1., 1.]);
        let stereo = Layout::from_mode(2, false, false, None).unwrap();
        assert_eq!(render(stereo, false), [1., 2.]);
    }

    #[test]
    fn extensions_disambiguate_side_rear_and_center_surround() {
        let es = Layout::from_mode(9, true, true, None).unwrap();
        assert!(es.xch);
        assert_eq!(es.full, 6);
        assert_eq!(render(es, true), [2., 3., 1., 7., 6., 4., 5.]);
        for (mask, expected) in [
            ((0x627, 0x180), [2., 3., 1., 8., 6., 7., 4., 5.]),
            ((0x03f, 0x180), [2., 3., 1., 8., 6., 7., 4., 5.]),
            ((0x03f, 0x600), [2., 3., 1., 8., 4., 5., 6., 7.]),
        ] {
            let layout = Layout::from_mode(9, true, false, Some(mask)).unwrap();
            assert_eq!(layout.full, 7);
            assert_eq!(render(layout, true), expected);
        }
        assert!(Layout::from_mode(9, true, true, Some((0x3f, 0x600))).is_err());
        assert!(Layout::from_mode(9, true, false, Some((0x627, 0x600))).is_err());
        assert!(Layout::from_mode(9, false, false, Some((0x3f, 0x180))).is_err());
        assert!(Layout::from_mode(10, false, false, None).is_err());
    }

    #[test]
    fn core_keeps_its_original_speaker_ids_for_xll_residuals() {
        let es = Layout::from_mode(9, true, true, None).unwrap();
        assert_eq!(es.speakers(), [0, 1, 2, 3, 4, 6, 5]);
        let xx = Layout::from_mode(9, true, false, Some((0x627, 0x180))).unwrap();
        assert_eq!(xx.speakers(), [0, 1, 2, 9, 10, 7, 8, 5]);
    }

    #[test]
    fn xll_wave_order_uses_the_original_mask_ranks_and_discards_aliases() {
        for (mask, expected) in [
            (0x03f, &[1, 2, 0, 5, 3, 4][..]), // 5.1 with Ls/Rs
            (0x627, &[1, 2, 0, 3, 4, 5]),     // 5.1 with Lss/Rss
            (0x1bf, &[1, 2, 0, 5, 6, 7, 3, 4]),
            (0x7a7, &[1, 2, 0, 3, 4, 5, 6, 7]),
            (0x6003f, &[1, 2, 0, 5, 3, 4, 6, 7]), // 7.1 wide
            (0x63f, &[1, 2, 0, 5, 3, 4]),         // Ls/Rs precede their WAVE aliases
        ] {
            let layout = Layout::lossless(mask).unwrap();
            assert_eq!(layout.native_order(), expected, "mask {mask:#x}");
            assert_eq!(layout.channels, expected.len());
        }
        assert!(Layout::lossless(0).is_err());
        assert!(Layout::lossless(1 << 28).is_err());
    }

    #[test]
    fn xll_height_planes_and_duplicate_bass_preserve_mixer_indices() {
        // LFE2 aliases LFE1, but the following height planes keep their indices.
        let layout = Layout::lossless(0x1bf | (1 << 16) | (7 << 22)).unwrap();
        assert_eq!(layout.full, 12);
        assert_eq!(layout.native_order(), [1, 2, 0, 5, 6, 7, 3, 4, 10, 9, 11]);
        let mut pcm = vec![vec![1.]; layout.full];
        pcm[5][0] = 100.;
        pcm[8][0] = 100.;
        let mut stereo = Vec::new();
        layout.write(&pcm, 1, false, &mut stereo);
        for x in stereo {
            assert!((x - 1.).abs() < 1e-6);
        }
    }

    #[test]
    fn stereo_matrix_preserves_relative_levels_omits_bass_and_bounds_coherent_peaks() {
        let layout = Layout::from_mode(9, true, false, None).unwrap();
        let mut pcm = vec![vec![0.; 7]; 6];
        for (i, ch) in pcm.iter_mut().enumerate() {
            ch[i] = 1.;
            ch[6] = 1.;
        }
        let mut out = Vec::new();
        layout.write(&pcm, 7, false, &mut out);
        let front = 1. / (1. + 2. * FRAC_1_SQRT_2);
        let surround = front * FRAC_1_SQRT_2;
        for (actual, expected) in out.iter().zip([
            surround, surround, front, 0., 0., front, surround, 0., 0., surround, 0., 0., 1., 1.,
        ]) {
            assert!((actual - expected).abs() < 1e-6);
        }
    }
}
