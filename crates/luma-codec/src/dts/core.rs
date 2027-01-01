//! DTS Coherent Acoustics Core, ETSI TS 102 114 §§5–6.
//! Subband reconstruction uses signed 24-bit integers.
use super::{
    core_fixed::{LfeFixed, QmfFixed, clip23, mul},
    core_layout::Layout,
    core_lfe::{self, Lfe},
    core_tables::*,
    exss, huffman,
    qmf::Qmf,
    sync::{self, DtsCoreHeader, DtsSyncKind},
    x96::X96,
    xbr, xxch,
};
use crate::{
    AudioDecoder, CodecError, CodecKind, DecodeConfig, OutputMode, Packet, PcmBuffer,
    bitstream::{BitReader, Packing},
};
use CodecError::{InvalidData, UnsupportedFeature};
type Result<T> = std::result::Result<T, CodecError>;

const LEVELS: [usize; 11] = [0, 3, 5, 7, 9, 13, 17, 25, 33, 65, 129];
const WIDTH: [u32; 11] = [0, 1, 2, 2, 2, 2, 3, 3, 3, 3, 3];
const BLOCK: [u32; 8] = [0, 7, 10, 12, 13, 15, 17, 19];

fn uses_book(abits: usize, book: usize) -> bool {
    abits < WIDTH.len() && book + 1 < (1 << WIDTH[abits])
}

// Table 5-26 and D.6. The last selector denotes a block code (1..7)
// or a two's-complement value (8..26).
pub(super) fn quantized(r: &mut BitReader<'_>, abits: usize, book: usize) -> Result<[i32; 8]> {
    let mut q = [0; 8];
    if abits > 26 {
        return Err(InvalidData("DTS quantizer out of range"));
    }
    if abits == 0 {
        return Ok(q);
    }
    if uses_book(abits, book) {
        for v in &mut q {
            *v = huffman::read(r, LEVELS[abits], book)?;
        }
    } else if abits < 8 {
        let radix = LEVELS[abits] as i32;
        for group in q.chunks_exact_mut(4) {
            let mut code = r.read_u32(BLOCK[abits])? as i32;
            for v in group {
                *v = code % radix - radix / 2;
                code /= radix;
            }
            if code != 0 {
                return Err(InvalidData("invalid DTS block code"));
            }
        }
    } else {
        let bits = abits as u32 - 3;
        for v in &mut q {
            *v = ((r.read_u32(bits)? << (32 - bits)) as i32) >> (32 - bits);
        }
    }
    Ok(q)
}

fn clip(value: i64) -> i32 {
    value.clamp(-8_388_608, 8_388_607) as i32
}

pub(super) fn dequantize(value: i32, step: i32, scale: i32) -> i32 {
    let product = i64::from(step) * i64::from(scale);
    // Retain 23 significant bits of the product before scaling the index.
    let shift = 41u32.saturating_sub(product.leading_zeros());
    let x = (product >> shift) * i64::from(value);
    if shift >= 22 {
        clip(x << (shift - 22))
    } else {
        clip((x + (1 << (21 - shift))) >> (22 - shift))
    }
}

pub(super) fn predict(sample: i32, coef: &[i16; 4], history: &mut [i32; 4]) -> i32 {
    let mut dot = 0_i64;
    for (&c, &x) in coef.iter().zip(history.iter()) {
        dot += i64::from(c) * i64::from(x);
    }
    let value = clip(i64::from(sample) + i64::from(clip((dot + 4096) >> 13)));
    history.copy_within(0..3, 1);
    history[0] = value;
    value
}

fn scale_code(r: &mut BitReader<'_>, book: usize) -> Result<i32> {
    match book {
        0..=4 => huffman::scale(r, book),
        5 | 6 => Ok(r.read_u32(book as u32 + 1)? as i32),
        _ => Err(InvalidData("reserved DTS scale codebook")),
    }
}

fn scale(r: &mut BitReader<'_>, book: usize, index: &mut i32) -> Result<i32> {
    let code = scale_code(r, book)?;
    *index = if book < 5 { *index + code } else { code };
    let table: &[i32] = if book == 6 { &SCALE7 } else { &SCALE6 };
    table
        .get(*index as usize)
        .copied()
        .ok_or(InvalidData("DTS scale index out of range"))
}

#[derive(Default, Clone, Copy)]
struct Coding {
    active: usize,
    vq: usize,
    join: usize,
    transient: usize,
    scale: usize,
    allocation: usize,
    books: [usize; 11],
    adjust: [i32; 11],
}

impl Coding {
    // Table 5-21 uses field-major order across all channels in a set.
    fn read(r: &mut BitReader<'_>, set: &mut [Self], first: usize) -> Result<()> {
        for c in &mut *set {
            c.active = r.read_u32(5)? as usize + 2;
            if c.active > 32 {
                return Err(InvalidData("DTS active subband count"));
            }
        }
        for c in &mut *set {
            c.vq = r.read_u32(5)? as usize + 1;
            if c.vq > c.active {
                return Err(InvalidData("DTS VQ start exceeds active bands"));
            }
        }
        let end = first + set.len();
        for (i, c) in set.iter_mut().enumerate() {
            c.join = r.read_u32(3)? as usize;
            if c.join > end || c.join == first + i + 1 {
                return Err(InvalidData("invalid DTS intensity source"));
            }
        }
        for c in &mut *set {
            c.transient = r.read_u32(2)? as usize;
        }
        for c in &mut *set {
            c.scale = r.read_u32(3)? as usize;
        }
        for c in &mut *set {
            c.allocation = r.read_u32(3)? as usize;
            if c.allocation == 7 || c.scale == 7 {
                return Err(InvalidData("reserved DTS coding selector"));
            }
        }
        for (a, &bits) in WIDTH.iter().enumerate().skip(1) {
            for c in &mut *set {
                c.books[a] = r.read_u32(bits)? as usize;
            }
        }
        for a in 1..=10 {
            for c in &mut *set {
                c.adjust[a] = if uses_book(a, c.books[a]) {
                    ADJUST[r.read_u32(2)? as usize]
                } else {
                    16
                };
            }
        }
        Ok(())
    }
}

// One access unit can have a backward-compatible Core followed by an ExSS,
// or the Core can be a component of the ExSS asset itself.
struct Frame<'a> {
    h: DtsCoreHeader,
    audio: BitReader<'a>,
    layout: Layout,
    xch: Option<&'a [u8]>,
    xxch: Option<xxch::Xxch<'a>>,
    x96: Option<(&'a [u8], bool)>,
    xbr: Option<&'a [u8]>,
    hd: bool,
}

impl<'a> Frame<'a> {
    fn parse(au: &exss::AccessUnit<'a>, strict: bool, scratch: &'a mut [u8]) -> Result<Self> {
        let (wire, h) = au.core.ok_or(UnsupportedFeature(
            "DTS-HD without a compatible Core".into(),
        ))?;
        let hd = au.asset.is_some();
        let asset = au.asset.as_ref();
        // Unpack into reusable storage only when needed. Scanning extensions
        // and verifying CRCs must use logical bytes, not padded 14-bit words.
        let data = if h.kind == DtsSyncKind::Core16Be {
            wire
        } else {
            let packing = match h.kind {
                DtsSyncKind::Core14Le => Packing::Le14,
                DtsSyncKind::Core14Be => Packing::Be14,
                DtsSyncKind::Core16Le => Packing::Le16,
                _ => return Err(CodecError::InvalidSync),
            };
            let mut bits = BitReader::with_packing(wire, packing);
            let mut prefix = bits.clone();
            prefix.skip(46)?;
            let len = prefix.read_u32(14)? as usize + 1;
            let out = scratch
                .get_mut(..len)
                .ok_or(InvalidData("oversized DTS Core"))?;
            for byte in &mut *out {
                *byte = bits.read_u32(8)? as u8;
            }
            &*out
        };
        let mut audio = BitReader::new(data);
        sync::core(&mut audio, DtsSyncKind::Core16Be)?;
        let mut xch = None;
        let mut x96 = asset.and_then(|a| a.x96).map(|x| (x, false));
        let mut extra = asset.and_then(|a| a.xxch);
        if h.ext_audio {
            // §§6.2, 6.4, 6.5. Validate the distance to the frame end to
            // distinguish real extension headers from sync-like audio bits.
            let mut found = false;
            for pos in (audio.position().div_ceil(32) * 4..data.len().saturating_sub(5))
                .step_by(4)
                .rev()
            {
                let tail = &data[pos..];
                let field = u16::from_be_bytes([tail[4], tail[5]]) as usize;
                match (h.ext_audio_id, sync::detect(tail)) {
                    (0, Some(DtsSyncKind::Xch))
                        if (field >> 6..=(field >> 6) + 1).contains(&tail.len())
                            && (field >> 2) & 15 == 1 =>
                    {
                        xch = Some(tail)
                    }
                    (2, Some(DtsSyncKind::X96)) if (field >> 4) + 1 == tail.len() => {
                        x96 = Some((tail, true))
                    }
                    (6, Some(DtsSyncKind::Xxch)) => extra = Some(tail),
                    _ => continue,
                }
                found = true;
                audio = BitReader::new(&data[..pos]);
                sync::core(&mut audio, DtsSyncKind::Core16Be)?;
                break;
            }
            if !found && matches!(h.ext_audio_id, 0 | 2 | 6) {
                return Err(InvalidData("missing DTS Core extension"));
            }
        }
        let xxch = extra.map(|bytes| xxch::parse(bytes, strict)).transpose()?;
        let layout = Layout::new(
            &h,
            xch.is_some(),
            xxch.as_ref().map(|x| (x.core_mask, x.extra_mask)),
        )?;
        Ok(Self {
            h,
            audio,
            layout,
            xch,
            xxch,
            x96,
            xbr: asset.and_then(|a| a.xbr),
            hd,
        })
    }

    fn stride(&self) -> usize {
        if self.x96.is_some() { 64 } else { 32 }
    }

    fn validate_fixed(&self) -> Result<()> {
        if self.h.lff == 1 {
            return Err(UnsupportedFeature("DTS fixed-point LFE with LFF=1".into()));
        }
        // The fixed reference requires complete eight-block groups. In
        // particular, an odd block count would drop half a 64-sample FIR.
        if !self.h.nblks.is_multiple_of(8) || self.h.deficit_samples != 32 {
            return Err(UnsupportedFeature(
                "partial DTS fixed-point Core frame".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Default, Clone, Copy)]
struct Side {
    predictor: [Option<usize>; 32],
    abits: [usize; 32],
    scales: [[i32; 2]; 32],
    joint_book: usize,
    joint: [i32; 32],
}

type Transients = [[u8; 32]; 8];

struct Subbands {
    coding: [Coding; 8],
    lfe: [i32; 64],
    history: Vec<[[i32; 4]; 32]>,
    data: Vec<Vec<[i32; 64]>>,
    counts: [usize; 16],
    transient: [Transients; 16],
}

impl Subbands {
    fn new(n: usize) -> Self {
        Self {
            coding: [Coding::default(); 8],
            lfe: [0; 64],
            history: vec![[[0; 4]; 32]; n],
            data: vec![vec![[0; 64]; 128]; n],
            counts: [0; 16],
            transient: [[[0; 32]; 8]; 16],
        }
    }

    // Table 5-28. This is shared by the primary, XCh and XXCh channel sets.
    fn side(
        &mut self,
        r: &mut BitReader<'_>,
        set: std::ops::Range<usize>,
        sf: usize,
        h: &DtsCoreHeader,
    ) -> Result<[Side; 8]> {
        let mut side = [Side::default(); 8];
        let codes = &self.coding;
        for i in set.clone() {
            for p in &mut side[i].predictor[..codes[i].active] {
                if r.read_bool()? {
                    *p = Some(0);
                }
            }
        }
        for i in set.clone() {
            for p in side[i].predictor.iter_mut().flatten() {
                *p = r.read_u32(12)? as usize;
            }
        }
        for i in set.clone() {
            let c = &codes[i];
            for a in &mut side[i].abits[..c.vq] {
                *a = match c.allocation {
                    0..=4 => huffman::read(r, 12, c.allocation)? as usize,
                    book => r.read_u32(book as u32 - 1)? as usize,
                };
                if *a > 26 {
                    return Err(InvalidData("invalid DTS bit allocation"));
                }
            }
        }
        let tm = &mut self.transient[sf];
        for i in set.clone() {
            let c = &codes[i];
            tm[i].fill(0);
            if self.counts[sf] > 1 {
                for b in 0..c.vq {
                    if side[i].abits[b] != 0 {
                        tm[i][b] = huffman::read(r, 4, c.transient)? as u8;
                    }
                }
            }
        }
        for i in set.clone() {
            let c = &codes[i];
            let mut index = 0;
            for b in 0..c.active {
                if b >= c.vq || side[i].abits[b] > 0 {
                    side[i].scales[b][0] = scale(r, c.scale, &mut index)?;
                    if tm[i][b] != 0 {
                        side[i].scales[b][1] = scale(r, c.scale, &mut index)?;
                    }
                }
            }
        }
        for i in set.clone() {
            if codes[i].join != 0 {
                side[i].joint_book = r.read_u32(3)? as usize;
            }
        }
        for i in set.clone() {
            let c = &codes[i];
            if c.join != 0 {
                for b in c.active..codes[c.join - 1].active {
                    let code = scale_code(r, side[i].joint_book)? + 64;
                    side[i].joint[b] = *JOINT
                        .get(code as usize)
                        .ok_or(InvalidData("invalid DTS intensity gain"))?;
                }
            }
        }
        if set.start == 0 && h.dynf {
            r.skip(8)?;
        } // leave optional dynamic range compression off
        if h.hcrc.is_some() {
            r.skip(16)?;
        } // SICRC is read-only per §5.5
        Ok(side)
    }

    fn decode_set(
        &mut self,
        r: &mut BitReader<'_>,
        set: std::ops::Range<usize>,
        subframes: usize,
        h: &DtsCoreHeader,
    ) -> Result<()> {
        let main = set.start == 0;
        let steps = if h.rate_idx == 31 {
            &STEP_LOSSLESS
        } else {
            &STEP_LOSSY
        };
        let mut start = 0;
        for sf in 0..subframes {
            if main {
                let count = r.read_u32(2)? as usize + 1;
                let partial = r.read_u32(3)?;
                if partial != 0 && (h.normal_frame || sf + 1 != subframes) {
                    return Err(InvalidData("unexpected DTS partial subframe"));
                }
                self.counts[sf] = count;
            }
            let count = self.counts[sf];
            let end = start + count * 8;
            if end > usize::from(h.nblks).next_multiple_of(8) {
                return Err(InvalidData("DTS subframes exceed frame"));
            }
            let side = self.side(r, set.clone(), sf, h)?;
            for i in set.clone() {
                let c = &self.coding[i];
                for b in c.vq..c.active {
                    let vector = &HF_VQ[r.read_u32(10)? as usize];
                    for (block, &v) in self.data[i][start..end].iter_mut().zip(vector) {
                        block[b] = (i32::from(v) * side[i].scales[b][0] + 8) >> 4;
                    }
                }
            }
            if main && h.lff != 0 {
                let offset = start / 4 * usize::from(h.lff);
                core_lfe::read(r, h.lff, count, &mut self.lfe[offset..])?;
            }
            for ss in 0..count {
                let offset = start + ss * 8;
                for i in set.clone() {
                    let c = &self.coding[i];
                    for b in 0..c.vq {
                        let a = side[i].abits[b];
                        if a == 0 {
                            continue;
                        }
                        let tm = usize::from(self.transient[sf][i][b]);
                        let mut gain = side[i].scales[b][usize::from(tm != 0 && ss >= tm)];
                        if a <= 10 {
                            gain = (gain * c.adjust[a]) >> 4;
                        }
                        let book = if a <= 10 { c.books[a] } else { 0 };
                        let values = quantized(r, a, book)?;
                        for (block, q) in self.data[i][offset..offset + 8].iter_mut().zip(values) {
                            block[b] = dequantize(q, steps[a], gain);
                        }
                    }
                }
                if (h.aspf || ss + 1 == count) && r.read_u32(16)? != 0xffff {
                    return Err(InvalidData("DTS subframe sync mismatch"));
                }
            }
            // Inverse prediction uses the last four reconstructed values,
            // even across changes of the prediction mode. Joint bands copy
            // the source after prediction, before sum/difference decoding.
            for i in set.clone() {
                let c = &self.coding[i];
                for b in 0..c.active {
                    let history = &mut self.history[i][b];
                    if let Some(p) = side[i].predictor[b] {
                        for block in &mut self.data[i][start..end] {
                            block[b] = predict(block[b], &ADPCM[p], history);
                        }
                    } else {
                        for (k, x) in history.iter_mut().enumerate() {
                            *x = self.data[i][end - 1 - k][b];
                        }
                    }
                }
                self.history[i][c.active..].fill([0; 4]);
            }
            for i in set.clone() {
                let c = &self.coding[i];
                if c.join == 0 {
                    continue;
                }
                let src = c.join - 1;
                for b in c.active..self.coding[src].active {
                    for t in start..end {
                        let value = i64::from(self.data[src][t][b]) * i64::from(side[i].joint[b]);
                        self.data[i][t][b] = clip((value + 65536) >> 17);
                    }
                }
            }
            start = end;
        }
        if start != usize::from(h.nblks).next_multiple_of(8) {
            return Err(InvalidData("incomplete DTS subframes"));
        }
        Ok(())
    }

    fn difference(&mut self, left: usize, blocks: usize) {
        let (front, back) = self.data.split_at_mut(left + 1);
        for (l, r) in front[left][..blocks].iter_mut().zip(&mut back[0]) {
            for (a, b) in l.iter_mut().zip(r) {
                (*a, *b) = (*a + *b, *a - *b);
            }
        }
    }
}

/// Stateful decoder for one DTS Core presentation and its optional extensions.
/// Scratch space and the selected synthesis filters are retained across AUs.
pub struct DtsCoreDecoder {
    config: DecodeConfig,
    layout: Layout,
    rate: u32,
    stride: usize,
    samples: u32,
    kind: CodecKind,
    unpack: Vec<u8>,
    state: Box<State>,
}

struct State {
    bands: Subbands,
    lfe: Lfe,
    x96: Option<X96>,
    qmf: Vec<Qmf>,
    pcm: Vec<Vec<f32>>,
    fixed: Option<FixedFilters>,
}

struct FixedFilters {
    qmf: Vec<QmfFixed>,
    lfe: LfeFixed,
    x96: bool,
    output: FixedOutput,
}

impl FixedFilters {
    fn new(layout: &Layout) -> Self {
        let mut planes = vec![Vec::new(); 32];
        for &id in layout.speakers() {
            // Up to 128 Core blocks, including the forced 64-band XLL bank.
            planes[id] = Vec::with_capacity(128 * 64);
        }
        Self {
            qmf: vec![QmfFixed::default(); layout.full],
            lfe: LfeFixed::default(),
            x96: false,
            output: FixedOutput {
                rate: 0,
                samples: 0,
                planes,
            },
        }
    }
}

/// Signed 24-bit PCM indexed by the original DTS speaker id. Missing speakers
/// have an empty plane, so a missing Core channel cannot pass for silence.
pub(super) struct FixedOutput {
    pub rate: u32,
    pub samples: usize,
    pub planes: Vec<Vec<i32>>,
}

impl DtsCoreDecoder {
    pub fn new(first_packet: &[u8], config: DecodeConfig) -> Result<Self> {
        let au = exss::AccessUnit::read(first_packet, config)?;
        Self::open(&au, config)
    }

    pub(super) fn from_unit(au: &exss::AccessUnit<'_>, config: DecodeConfig) -> Result<Self> {
        let mut core = Self::open(au, config)?;
        core.state.fixed = Some(FixedFilters::new(&core.layout));
        Ok(core)
    }

    fn open(au: &exss::AccessUnit<'_>, config: DecodeConfig) -> Result<Self> {
        if config.output_mode == OutputMode::BinauralHeadphone {
            return Err(UnsupportedFeature("DTS Core binaural rendering".into()));
        }
        if config.preferred_presentation.is_some_and(|i| i != 0) {
            return Err(UnsupportedFeature("DTS alternate presentation".into()));
        }
        let mut unpack = vec![0; 16384];
        let frame = Frame::parse(au, config.strict_crc, &mut unpack)?;
        let layout = frame.layout;
        let stride = frame.stride();
        let rate = frame.h.sample_rate * (stride as u32 / 32);
        let samples = u32::from(frame.h.nblks) * stride as u32;
        let kind = if frame.hd {
            CodecKind::DtsHd
        } else {
            CodecKind::DtsCore
        };
        let state = Box::new(State {
            bands: Subbands::new(layout.full),
            lfe: Lfe::default(),
            x96: frame.x96.is_some().then(X96::default),
            qmf: (0..layout.full).map(|_| Qmf::default()).collect(),
            pcm: vec![vec![0.; stride * 128]; layout.channels],
            fixed: None,
        });
        Ok(Self {
            config,
            layout,
            rate,
            stride,
            samples,
            kind,
            unpack,
            state,
        })
    }

    pub(super) fn speaker_mask(&self) -> u32 {
        self.layout
            .speakers()
            .iter()
            .fold(0, |mask, &id| mask | 1 << id)
    }

    /// Lossless residuals use the unmodified output of the integer synthesis
    /// bank. Any X96 data is ignored, including when XLL forces 64 bands.
    pub(super) fn decode_fixed(
        &mut self,
        au: &exss::AccessUnit<'_>,
        force_x96: bool,
    ) -> Result<&FixedOutput> {
        self.synthesize_fixed(au, Some(force_x96))
    }

    /// While waiting for XLL synchronization, output the complete compatible
    /// mix, including its extensions and any signalled postprocessing.
    pub(super) fn decode_fixed_fallback(
        &mut self,
        au: &exss::AccessUnit<'_>,
    ) -> Result<&FixedOutput> {
        self.synthesize_fixed(au, None)
    }

    fn synthesize_fixed(
        &mut self,
        au: &exss::AccessUnit<'_>,
        xll_x96: Option<bool>,
    ) -> Result<&FixedOutput> {
        let mut frame = Frame::parse(au, self.config.strict_crc, &mut self.unpack)?;
        if frame.layout != self.layout
            || frame.h.sample_rate * (self.stride as u32 / 32) != self.rate
        {
            return Err(UnsupportedFeature("DTS Core stream format change".into()));
        }
        frame.validate_fixed()?;
        if xll_x96.is_some() {
            frame.x96 = None;
        } else if frame.x96.is_some() && self.state.x96.is_none() {
            self.state.x96 = Some(X96::default());
        }
        let x96 = xll_x96.unwrap_or(frame.x96.is_some());
        self.state.decode_bands(&frame, self.config.strict_crc)?;
        self.state.fixed_pcm(&frame, x96, xll_x96.is_none())
    }

    /// Render the compatible Core. An XLL stream can open on an unmarked
    /// continuation, in which case the next residual also needs the integer
    /// bank history. Advance both banks from the same reconstructed subbands.
    pub(super) fn decode_compatible(
        &mut self,
        au: &exss::AccessUnit<'_>,
        pts_samples: u64,
        out: &mut PcmBuffer,
    ) -> Result<()> {
        let frame = Frame::parse(au, self.config.strict_crc, &mut self.unpack)?;
        if frame.layout != self.layout
            || frame.stride() != self.stride
            || frame.h.sample_rate * (self.stride as u32 / 32) != self.rate
        {
            return Err(UnsupportedFeature("DTS stream format change".into()));
        }
        if self.state.fixed.is_some() {
            frame.validate_fixed()?;
        }
        if let Some(x96) = &mut self.state.x96 {
            x96.remember(pts_samples, self.rate);
        }
        self.state.decode_bands(&frame, self.config.strict_crc)?;
        if self.state.fixed.is_some() {
            // Float synthesis can undo sum/difference in-place. Consume the
            // original subbands first, without rendering a second mix.
            self.state.fixed_pcm(&frame, self.stride == 64, false)?;
        }
        let n = self.state.float_pcm(frame)?;
        out.sample_rate = self.rate;
        out.channels = self.channels();
        self.layout.write(
            &self.state.pcm,
            n,
            self.config.output_mode == OutputMode::MultichannelPassthrough,
            &mut out.samples,
        );
        Ok(())
    }

    pub fn source_channels(&self) -> u16 {
        self.layout.channels as u16
    }
    pub fn frame_samples(&self) -> u32 {
        self.samples
    }
}

impl State {
    fn decode_bands(&mut self, frame: &Frame<'_>, strict: bool) -> Result<()> {
        let h = &frame.h;
        let layout = frame.layout;
        let blocks = usize::from(h.nblks);
        let bands = &mut self.bands;
        let mut r = frame.audio.clone();
        let subframes = r.read_u32(4)? as usize + 1;
        if r.read_u32(3)? as usize + 1 != layout.primary {
            return Err(InvalidData("DTS AMODE and primary channel count disagree"));
        }
        if !h.hflag {
            bands.history.fill([[0; 4]; 32]);
        }
        for plane in &mut bands.data {
            plane[..blocks.next_multiple_of(8)].fill([0; 64]);
        }
        Coding::read(&mut r, &mut bands.coding[..layout.primary], 0)?;
        // Legacy CPF words (HCRC, AHCRC, SICRC and OCRC) are consumed
        // without testing their residues, as required by §§5.4–5.7.
        if h.hcrc.is_some() {
            r.skip(16)?;
        }
        bands.decode_set(&mut r, 0..layout.primary, subframes, h)?;
        if h.timef {
            r.skip(32)?;
        }
        if h.auxf {
            let bytes = r.read_u32(6)? as usize;
            r.align()?;
            r.skip(bytes * 8)?;
        }
        if h.dynf && h.hcrc.is_some() {
            r.skip(16)?;
        }
        let ext = layout.primary..layout.full;
        if let Some(data) = frame.xch {
            let mut r = BitReader::new(data);
            r.skip(46)?;
            if r.read_u32(3)? != 0 {
                return Err(InvalidData("invalid DTS XCh channel count"));
            }
            Coding::read(&mut r, &mut bands.coding[ext.clone()], ext.start)?;
            if h.hcrc.is_some() {
                r.skip(16)?;
            }
            bands.decode_set(&mut r, ext, subframes, h)?;
        } else if let Some(x) = &frame.xxch {
            if x.count != ext.len() {
                return Err(InvalidData("incorrect DTS XXCH channel count"));
            }
            let mut r = x.reader.clone();
            Coding::read(&mut r, &mut bands.coding[ext.clone()], ext.start)?;
            if r.position() > x.header_end {
                return Err(InvalidData("short DTS XXCH coding header"));
            }
            r.skip(x.audio_start - r.position())?;
            bands.decode_set(&mut r, ext, subframes, h)?;
        }
        let counts = &bands.counts[..subframes];
        if let Some(data) = frame.xbr {
            let syntax = xbr::CoreSyntax {
                aspf: h.aspf,
                scale7: std::array::from_fn(|i| bands.coding[i].scale == 6),
            };
            xbr::decode_with_core(
                data,
                strict,
                counts,
                &bands.transient,
                &mut bands.data,
                Some(syntax),
            )?;
        }
        if let (Some(x96), Some((data, core))) = (&mut self.x96, frame.x96) {
            x96.decode(data, core, strict, h, counts, &mut bands.data)?;
        }
        Ok(())
    }

    fn fixed_pcm(&mut self, frame: &Frame<'_>, x96: bool, fallback: bool) -> Result<&FixedOutput> {
        let layout = frame.layout;
        let h = &frame.h;
        let stride = if x96 { 64 } else { 32 };
        let blocks = usize::from(h.nblks);
        let samples = stride * blocks;
        let filters = self
            .fixed
            .as_mut()
            .ok_or(InvalidData("missing fixed Core bank"))?;
        if filters.x96 != x96 {
            // A mode switch clears bank history, retaining the decimated
            // LFE samples and ADPCM state (dca_core.c set_filter_mode).
            filters.qmf.fill(QmfFixed::default());
            filters.lfe.reset_interpolator();
            filters.x96 = x96;
        }
        let output = &mut filters.output;
        output.rate = h.sample_rate << u32::from(x96);
        output.samples = samples;
        for ((qmf, bands), &id) in filters
            .qmf
            .iter_mut()
            .zip(&self.bands.data)
            .zip(layout.speakers())
        {
            let out = &mut output.planes[id];
            out.resize(samples, 0);
            for (block, dst) in bands.iter().zip(out.chunks_exact_mut(stride)) {
                qmf.synthesize(block, h.perfect_reconstruction, x96, dst);
            }
        }
        if h.lff != 0 {
            let bass = &mut output.planes[layout.speakers()[layout.full]];
            bass.resize(samples, 0);
            for (&sample, dst) in self.bands.lfe.iter().zip(bass.chunks_exact_mut(stride * 2)) {
                filters.lfe.synthesize(sample, x96, dst);
            }
        }
        if fallback {
            // XXCH matrices address coded planes. Move only the eight
            // descriptors, leaving the actual PCM buffers in place.
            let mut coded = [const { Vec::new() }; 8];
            for (&id, plane) in layout.speakers().iter().zip(&mut coded) {
                *plane = std::mem::take(&mut output.planes[id]);
            }
            fixed_postprocess(frame, &mut coded[..layout.channels]);
            for (&id, plane) in layout.speakers().iter().zip(coded) {
                output.planes[id] = plane;
            }
        }
        Ok(output)
    }

    fn float_pcm(&mut self, frame: Frame<'_>) -> Result<usize> {
        let h = &frame.h;
        let layout = frame.layout;
        let stride = frame.stride();
        let blocks = usize::from(h.nblks);
        let n = blocks * stride;
        let bands = &mut self.bands;
        if h.lff != 0 {
            let count = blocks.next_multiple_of(8) / 4 * usize::from(h.lff);
            self.lfe.synthesize(
                &bands.lfe[..count],
                h.lff,
                stride == 64,
                &mut self.pcm[layout.full],
            )?;
        }
        if (h.sumf || h.amode == 3) && h.amode != 0 {
            bands.difference(usize::from(matches!(h.amode, 5 | 7 | 9)), blocks);
        }
        if h.sums && h.amode >= 8 {
            bands.difference(layout.primary - 2, blocks);
        }
        for i in 0..layout.full {
            let qmf = &mut self.qmf[i];
            for (block, dst) in bands.data[i][..blocks]
                .iter()
                .zip(self.pcm[i].chunks_exact_mut(stride))
            {
                qmf.synthesize(block, h.perfect_reconstruction, stride == 64, dst);
            }
        }
        if layout.xch && h.pcmr & 1 != 0 {
            // DTS-ES embeds the rear center at -3 dB in both surrounds.
            let (bed, cs) = self.pcm.split_at_mut(layout.primary);
            for ch in &mut bed[layout.primary - 2..] {
                for (x, &c) in ch[..n].iter_mut().zip(&cs[0]) {
                    *x -= c * std::f32::consts::FRAC_1_SQRT_2;
                }
            }
        }
        if let Some(x) = frame.xxch {
            x.undo(&mut self.pcm, n)?;
        }
        Ok(n)
    }
}

// These Core rendering operations (filter_frame_fixed) run after synthesis
// only when the compatible mix itself is the output.
fn fixed_postprocess(frame: &Frame<'_>, pcm: &mut [Vec<i32>]) {
    let h = &frame.h;
    let layout = frame.layout;
    if layout.xch {
        if h.pcmr & 1 != 0 {
            let (bed, cs) = pcm.split_at_mut(layout.primary);
            for ch in &mut bed[layout.primary - 2..] {
                for (dst, &center) in ch.iter_mut().zip(&cs[0]) {
                    *dst -= mul(center, 5_931_520, 23);
                }
            }
        }
    } else if let Some(xxch) = &frame.xxch {
        xxch.undo_fixed(pcm);
    } else {
        let mut butterfly = |left: usize| {
            let (front, back) = pcm.split_at_mut(left + 1);
            for (a, b) in front[left].iter_mut().zip(&mut back[0]) {
                (*a, *b) = (*a + *b, *a - *b);
            }
        };
        if (h.sumf || h.amode == 3) && h.amode != 0 {
            butterfly(usize::from(matches!(h.amode, 5 | 7 | 9)));
        }
        if h.sums && h.amode >= 8 {
            butterfly(layout.primary - 2);
        }
    }
    for x in pcm.iter_mut().flatten() {
        *x = clip23(*x);
    }
}

impl AudioDecoder for DtsCoreDecoder {
    fn codec(&self) -> CodecKind {
        self.kind
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> u16 {
        if self.config.output_mode == OutputMode::MultichannelPassthrough {
            self.source_channels()
        } else {
            2
        }
    }
    fn reset(&mut self) {
        self.state.bands.history.fill([[0; 4]; 32]);
        if let Some(x96) = &mut self.state.x96 {
            x96.reset();
        }
        self.state.lfe.reset();
        if let Some(fixed) = &mut self.state.fixed {
            fixed.qmf.fill(QmfFixed::default());
            fixed.lfe = LfeFixed::default();
        }
        for filter in &mut self.state.qmf {
            filter.reset();
        }
    }
    fn reset_for_seek(&mut self, preroll_pts: u64) -> u64 {
        self.reset();
        self.state
            .x96
            .as_mut()
            .map_or(preroll_pts, |x96| x96.restore(preroll_pts))
    }
    fn decode_packet(&mut self, packet: &Packet<'_>, out: &mut PcmBuffer) -> Result<()> {
        let au = exss::AccessUnit::read(packet.data, self.config)?;
        self.decode_compatible(&au, packet.pts_samples, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe_tests::dts_core_pcm::frame;

    fn packet(data: &[u8]) -> Packet<'_> {
        Packet {
            data,
            pts_samples: 0,
            duration_samples: 512,
            is_keyframe: true,
        }
    }

    #[test]
    fn integer_core_preserves_delay_across_pbr_and_resets_for_seek() {
        // FFmpeg dca -cpuflags 0 -flags +bitexact on the synthetic pulse.
        let bytes = frame();
        let config = DecodeConfig::default();
        let au = exss::AccessUnit::read(&bytes, config).unwrap();
        let mut dec = DtsCoreDecoder::from_unit(&au, config).unwrap();
        assert_eq!(dec.speaker_mask(), 6);
        let first = dec.decode_fixed_fallback(&au).unwrap();
        assert_eq!((first.rate, first.samples), (48_000, 512));
        assert!(first.planes[0].is_empty());
        assert!(first.planes[2].iter().all(|&v| v == 0));
        assert_eq!(&first.planes[1][..8], &[0, 0, 0, -1, -4, -10, -19, -11]);
        assert_eq!(
            &first.planes[1][252..260],
            &[
                1127165, 1091779, 1051839, 1007562, 959274, 907323, 852036, 793836
            ]
        );
        let initial_ptr = first.planes[1].as_ptr();
        let expected = first.planes.clone();
        let next = dec.decode_fixed(&au, false).unwrap();
        assert_eq!(next.planes[1].as_ptr(), initial_ptr);
        assert_eq!(&next.planes[1][..4], &[959274, 907323, 852036, 793836]);
        dec.reset_for_seek(0);
        assert_eq!(dec.decode_fixed(&au, false).unwrap().planes, expected);
        let wide = dec.decode_fixed(&au, true).unwrap();
        assert_eq!((wide.rate, wide.samples), (96_000, 1024));
        assert_eq!(wide.planes[1].as_ptr(), initial_ptr);
        let expected = wide.planes.clone();
        dec.reset();
        assert_eq!(dec.decode_fixed(&au, true).unwrap().planes, expected);
    }

    #[test]
    fn integer_sum_difference_is_only_rendered_for_core_fallback() {
        let mut bytes = frame();
        bytes[8] |= 1 << 6; // AMODE 2 -> 3, coded left pulse and zero difference.
        let config = DecodeConfig::default();
        let au = exss::AccessUnit::read(&bytes, config).unwrap();
        assert_eq!(au.core.unwrap().1.amode, 3);
        let mut dec = DtsCoreDecoder::from_unit(&au, config).unwrap();
        let raw = dec.decode_fixed(&au, false).unwrap();
        assert!(raw.planes[2].iter().all(|&v| v == 0));
        let sum = raw.planes[1].clone();
        dec.reset();
        let mixed = dec.decode_fixed_fallback(&au).unwrap();
        assert_eq!(mixed.planes[1], sum);
        assert_eq!(mixed.planes[2], sum);
    }

    #[test]
    fn integer_core_rejects_unsupported_lfe_and_partial_subframes() {
        let config = DecodeConfig::default();
        let mut lff128 = frame();
        lff128[10] |= 2;
        let mut partial = frame();
        partial[4] = 2 << 2;
        partial[5] = (12 << 2) | (partial[5] & 3);
        partial[39] |= 5 << 3;
        for bytes in [&lff128, &partial] {
            let au = exss::AccessUnit::read(bytes, config).unwrap();
            let mut dec = DtsCoreDecoder::from_unit(&au, config).unwrap();
            assert!(matches!(
                dec.decode_fixed(&au, false),
                Err(UnsupportedFeature(_))
            ));
        }
    }

    #[test]
    fn scalar_and_radix_code_boundaries() {
        let mut r = BitReader::new(&[0, 0]);
        assert_eq!(quantized(&mut r, 1, 1).unwrap(), [-1; 8]);
        assert_eq!(r.position(), 14);
        // 81 is the first invalid radix-3 four-sample code.
        assert!(quantized(&mut BitReader::new(&[81 << 1]), 1, 1).is_err());
        let values = [0x80, 0xff, 0, 1, 2, 3, 4, 0x7f];
        assert_eq!(
            quantized(&mut BitReader::new(&values), 11, 0).unwrap(),
            [-128, -1, 0, 1, 2, 3, 4, 127]
        );
        assert!(quantized(&mut r, 27, 0).is_err());
        assert!(quantized(&mut r, 26, 0).is_err());
    }

    #[test]
    fn filter_reset_and_termination_frame_respect_declared_block_count() {
        let mut bytes = frame();
        let mut dec = DtsCoreDecoder::new(&bytes, DecodeConfig::default()).unwrap();
        let mut out = PcmBuffer::default();
        dec.decode_packet(&packet(&bytes), &mut out).unwrap();
        let first = out.samples.clone();
        out.samples.clear();
        dec.reset();
        dec.decode_packet(&packet(&bytes), &mut out).unwrap();
        assert_eq!(out.samples, first);
        // Termination: 13 blocks, 5 samples in the last subsubframe, SHORT=2.
        bytes[4] = 2 << 2;
        bytes[5] = (12 << 2) | (bytes[5] & 3);
        bytes[39] |= 5 << 3;
        let sync::DtsHeader::Core(h) = sync::parse(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!((h.normal_frame, h.nblks, h.deficit_samples), (false, 13, 3));
        let mut dec = DtsCoreDecoder::new(&bytes, DecodeConfig::default()).unwrap();
        assert_eq!(dec.frame_samples(), 416);
        out.samples.clear();
        dec.decode_packet(&packet(&bytes), &mut out).unwrap();
        assert_eq!(out.samples, &first[..416 * 2]);
    }

    #[test]
    fn single_bit_errors_do_not_publish_partial_pcm_or_corrupt_reset() {
        let mut bytes = frame();
        let mut dec = DtsCoreDecoder::new(&bytes, DecodeConfig::default()).unwrap();
        let mut out = PcmBuffer::default();
        dec.decode_packet(&packet(&bytes), &mut out).unwrap();
        let reference = out.samples.clone();
        for i in 0..bytes.len() * 8 {
            dec.reset();
            out.samples.clear();
            bytes[i / 8] ^= 1 << (i % 8);
            if dec.decode_packet(&packet(&bytes), &mut out).is_ok() {
                assert!(out.samples.iter().all(|x| x.is_finite()));
            } else {
                assert!(out.samples.is_empty());
            }
            bytes[i / 8] ^= 1 << (i % 8);
        }
        dec.reset();
        out.samples.clear();
        dec.decode_packet(&packet(&bytes), &mut out).unwrap();
        assert_eq!(out.samples, reference);
    }
}
