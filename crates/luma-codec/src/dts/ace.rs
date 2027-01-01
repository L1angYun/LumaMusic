//! DTS-UHD ACE stream state, TS 103 491 tables 9-38 and 10-4.
pub(super) const EDGE: [usize; 23] = [
    0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 144, 176, 208, 240, 288, 336, 416, 512, 672,
    848, 1024,
];
pub(super) const SIZE: [usize; 22] = [
    8, 8, 8, 8, 8, 8, 8, 8, 16, 16, 16, 32, 32, 32, 32, 48, 48, 80, 96, 160, 176, 176,
];
pub(super) const LOG_SIZE: [f32; 22] = [
    3., 3., 3., 3., 3., 3., 3., 3., 4., 4., 4., 5., 5., 5., 5., 5.5625, 5.5625, 6.3125, 6.5625,
    7.3125, 7.4375, 7.4375,
];
pub(super) const OFFSET: [f32; 22] = [
    8.85546875,
    8.7666015625,
    8.3984375,
    8.021484375,
    7.8046875,
    7.5625,
    7.423828125,
    7.396484375,
    7.880859375,
    7.7509765625,
    7.640625,
    8.126953125,
    7.9189453125,
    7.7216796875,
    7.51953125,
    7.7041015625,
    7.53515625,
    7.7236328125,
    7.5419921875,
    7.3388671875,
    6.466796875,
    5.623046875,
];
pub(super) const DELTA: [f32; 22] = [
    -1.125, -1.125, -1.125, -1.125, -1.125, -1.125, -1.125, -1.125, -0.625, -0.625, -0.625, -0.125,
    -0.125, -0.125, -0.125, 0.125, 0.125, 0.5, 0.625, 1., 1.0625, 1.0625,
];

#[derive(Clone, Debug, Default)]
pub(super) struct Frame {
    /// Number of channels in one ACE stream (1 or 2), not the entire mix.
    pub channels: usize,
    /// Frequency bands enabled by the stream-set bandwidth mode.
    pub effective: usize,
    pub short: bool,
    pub highres: bool,
    pub shf: bool,
    pub thf: bool,
    pub conditioning: usize,
    pub blocks: [usize; 22],
    /// Log2 norms in predictor units, before adding the per-band offset.
    pub offset: [[f32; 22]; 2],
    pub lognorm: [[f32; 22]; 2],
    pub coded: usize,
    pub ms_mono: usize,
    pub stereo: [usize; 22],
    pub lr_mode: [usize; 3],
    pub model: usize,
    pub parameter: usize,
    pub max: [usize; 22],
    pub min: [usize; 22],
    pub alloc: [usize; 22],
    /// Model 4 references the previous budget before lognorm refinement.
    pub raw: [usize; 22],
    pub first: [usize; 22],
    pub saved: [usize; 22],
    pub unallocated: i32,
    pub seed: u32,
}
impl Frame {
    pub(super) fn new(channels: usize, effective: usize) -> Self {
        const MAX: [usize; 22] = [
            68, 68, 68, 68, 68, 68, 68, 68, 136, 136, 136, 272, 272, 272, 272, 384, 384, 592, 608,
            608, 640, 640,
        ];
        const MIN: [usize; 22] = [
            2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 6, 6, 6, 6, 8, 8, 14, 17, 28, 30, 30,
        ];
        Self {
            channels,
            effective,
            coded: effective,
            parameter: 10,
            offset: [[-32.; 22]; 2],
            lognorm: [[-32.; 22]; 2],
            max: std::array::from_fn(|i| {
                MAX[i] * channels + if channels == 2 { SIZE[i] } else { 0 }
            }),
            min: MIN.map(|m| m.max(channels)),
            blocks: [1; 22],
            seed: 1,
            ..Self::default()
        }
    }
}
