//! AC-4 table of contents. See TS 103 190-2 clause 6.2.1 and
//! the shared syntax in TS 103 190-1 clause 4.2.3.

use super::{Program, program, sample_rate, skip_bytes};
use crate::{CodecError, bitstream::BitReader};
use std::ops::Range;

#[path = "groups.rs"]
mod groups;

type Result<T> = std::result::Result<T, CodecError>;

// Resource limits are per frame, including shared and inline groups. They are
// independent of any untrusted variable-length count encountered in the TOC.
const MAX_PRESENTATIONS: u32 = 511;
const MAX_GROUPS: u32 = 1024;
const MAX_STREAMS: u32 = 4096;
const LIMIT: CodecError = CodecError::InvalidData("AC-4 TOC count or offset out of range");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ac4TocHeader {
    pub bitstream_version: u32,
    pub sequence_counter: u16,
    pub wait_frames: u8,
    pub br_code: Option<u8>,
    pub fs_index: u8,
    pub frame_rate_index: u8,
    pub iframe_global: bool,
    pub single_presentation: bool,
    pub sample_rate: u32,
    pub duration_samples: u32,
}

/// Fractional-rate phase for one uninterrupted run of frames. Start a fresh
/// clock after seeking. A standalone header assumes an initial phase of zero.
#[derive(Debug, Default, Clone, Copy)]
pub struct Timing {
    next_phase: usize,
}

impl Timing {
    pub(super) fn at_phase(phase: u16) -> Self {
        Self {
            next_phase: usize::from(phase % 5),
        }
    }

    /// Apply once per frame in decode order. A splice marks its first frame
    /// with zero, so it inherits the next phase rather than resetting the clock.
    /// TS 103 190-2 §5.11, table 47.
    pub fn update(&mut self, header: &mut Ac4TocHeader) {
        self.advance(header);
    }

    pub(super) fn advance(&mut self, header: &mut Ac4TocHeader) -> u16 {
        let phase = if header.sequence_counter == 0 {
            self.next_phase
        } else {
            usize::from(header.sequence_counter % 5)
        };
        self.next_phase = (phase + 1) % 5;
        if let Ok(t) = super::fs::Timing::new(header.frame_rate_index, 1) {
            header.duration_samples = t.samples(phase as u16) as u32;
        }
        phase as u16
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ac4Toc {
    pub header: Ac4TocHeader,
    pub payload_base: u32,
    pub program: Option<Program>,
    pub presentations: Vec<Presentation>,
    pub groups: Vec<Group>,
    /// Byte ranges relative to the start of the raw frame (no sync word).
    pub substreams: Vec<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presentation {
    pub version: u8,
    /// Absent for the implicit single-group configuration.
    pub config: Option<u32>,
    pub id: Option<u32>,
    pub md_compat: Option<u8>,
    pub frame_rate_factor: u8,
    pub frame_rate_fraction: u8,
    pub group_indices: Vec<u32>,
    pub metadata_index: Option<u32>,
    pub alternative: bool,
    pub enabled: bool,
    pub pre_virtualized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Group {
    pub streams: Vec<Substream>,
    pub oamd_index: Option<u32>,
    pub content_classifier: Option<u8>,
    pub language: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Substream {
    pub index: Option<u32>,
    pub hsf_index: Option<u32>,
    pub channel_mode: Option<u8>,
    pub ims: Option<ImmersiveStereo>,
    pub ajoc: bool,
    pub static_downmix: bool,
    pub downmix_signals: Option<u32>,
    pub upmix_signals: Option<u32>,
    pub lfe: bool,
    pub sample_rate_multiplier: u8,
    pub iframe_flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImmersiveStereo {
    Standard,
    DolbyAtmos,
}

/// Read only the common prefix, also available on newer bitstream versions.
pub fn parse_header(raw: &[u8]) -> Result<Ac4TocHeader> {
    read_header(&mut BitReader::new(raw))
}

fn read_header(bits: &mut BitReader<'_>) -> Result<Ac4TocHeader> {
    let bitstream_version = extended(bits, 2, 2)?;
    let sequence_counter = bits.read_u32(10)? as u16;
    if sequence_counter > 1020 {
        return Err(CodecError::InvalidData("reserved AC-4 sequence counter"));
    }
    let wait_frames = if bits.read_bool()? {
        bits.read_u32(3)? as u8
    } else {
        0
    };
    let br_code = if wait_frames > 0 {
        Some(bits.read_u32(2)? as u8)
    } else {
        None
    };
    let fs_index = bits.read_u32(1)? as u8;
    let frame_rate_index = bits.read_u32(4)? as u8;
    let sample_rate = sample_rate(fs_index, frame_rate_index)?;
    let mut header = Ac4TocHeader {
        bitstream_version,
        sequence_counter,
        wait_frames,
        br_code,
        fs_index,
        frame_rate_index,
        iframe_global: bits.read_bool()?,
        single_presentation: bits.read_bool()?,
        sample_rate,
        duration_samples: 0,
    };
    Timing::default().update(&mut header);
    Ok(header)
}

fn extended(bits: &mut BitReader<'_>, width: u32, extension: u32) -> Result<u32> {
    let value = bits.read_u32(width)?;
    if value == (1 << width) - 1 {
        value
            .checked_add(bits.variable_bits(extension)?)
            .ok_or(LIMIT)
    } else {
        Ok(value)
    }
}

fn count(bits: &mut BitReader<'_>) -> Result<u32> {
    match bits.read_u32(2)? {
        0 => bits.variable_bits(2)?.checked_add(4).ok_or(LIMIT),
        n => Ok(n),
    }
}

struct Parser<'a> {
    bits: BitReader<'a>,
    header: Ac4TocHeader,
    groups: Vec<Group>,
    // The same indexed group may occur in multiple presentations.
    group_params: Vec<(u8, bool)>, // frame_rate_factor, immersive stereo
    references: u32,
    streams: u32,
    min_table_size: u32,
}

/// Parse and validate the TOC against a single complete raw AC-4 sample.
pub fn parse(raw: &[u8]) -> Result<Ac4Toc> {
    let mut bits = BitReader::new(raw);
    let header = read_header(&mut bits)?;
    if header.bitstream_version > 2 {
        return Err(CodecError::UnsupportedFeature(
            format!("AC-4 bitstream version {}", header.bitstream_version).into(),
        ));
    }
    let n = if header.single_presentation {
        1
    } else if bits.read_bool()? {
        bits.variable_bits(2)?.checked_add(2).ok_or(LIMIT)?
    } else {
        0
    };
    if n > MAX_PRESENTATIONS {
        return Err(LIMIT);
    }
    let payload_base = if bits.read_bool()? {
        extended(&mut bits, 5, 3)?.checked_add(1).ok_or(LIMIT)?
    } else {
        0
    };
    let modern = header.bitstream_version == 2;
    let program = if modern { program(&mut bits)? } else { None };
    let mut parser = Parser {
        bits,
        header,
        groups: Vec::new(),
        group_params: Vec::new(),
        references: 0,
        streams: 0,
        min_table_size: 0,
    };
    let mut presentations = Vec::new();
    for _ in 0..n {
        presentations.push(parser.presentation(modern)?);
    }
    for i in 0..parser.group_params.len() {
        let (factor, ims) = parser.group_params[i];
        parser.group(factor.max(1), ims).map_err(|err| {
            if let CodecError::UnsupportedFeature(reason) = &err
                && let Some((ordinal, p)) = presentations
                    .iter()
                    .enumerate()
                    .find(|(_, p)| p.group_indices.contains(&(i as u32)))
            {
                return super::selection::unsupported(
                    p.id.unwrap_or(ordinal as u32),
                    reason.replace("AC-4 ", ""),
                );
            }
            err
        })?;
    }
    let substreams = parser.index_table(payload_base, raw.len())?;
    Ok(Ac4Toc {
        header,
        payload_base,
        program,
        presentations,
        groups: parser.groups,
        substreams,
    })
}

impl Parser<'_> {
    fn index(&mut self, factor: u8) -> Result<u32> {
        let index = extended(&mut self.bits, 2, 2)?;
        let end = index.checked_add(u32::from(factor)).ok_or(LIMIT)?;
        self.min_table_size = self.min_table_size.max(end);
        Ok(index)
    }

    fn emdf(&mut self) -> Result<()> {
        extended(&mut self.bits, 2, 2)?; // EMDF version
        extended(&mut self.bits, 3, 3)?; // key id
        if self.bits.read_bool()? {
            self.index(1)?;
        }
        skip_emdf_protection(&mut self.bits)
    }

    fn rates(&mut self, modern: bool) -> Result<(u8, u8)> {
        let rate = self.header.frame_rate_index;
        let factor = if matches!(rate, 0..=4 | 7..=9) && self.bits.read_bool()? {
            if matches!(rate, 2..=4) && self.bits.read_bool()? {
                4
            } else {
                2
            }
        } else {
            1
        };
        let fraction =
            if modern && (5..=12).contains(&rate) && factor == 1 && self.bits.read_bool()? {
                if rate >= 10 && self.bits.read_bool()? {
                    4
                } else {
                    2
                }
            } else {
                1
            };
        Ok((factor, fraction))
    }

    fn presentation(&mut self, modern: bool) -> Result<Presentation> {
        let config = if self.bits.read_bool()? {
            None
        } else {
            Some(extended(&mut self.bits, 3, 2)?)
        };
        // Version-1 streams can embed one modern presentation in a length-delimited
        // legacy extension. Its version and md_compat are inherited, not repeated.
        let inline = modern && self.header.bitstream_version == 1;
        let mut version = u8::from(inline);
        if !inline {
            while self.bits.read_bool()? {
                version = version.checked_add(1).ok_or(LIMIT)?;
            }
        }
        let mut p = Presentation {
            version,
            config,
            id: None,
            md_compat: None,
            frame_rate_factor: 1,
            frame_rate_fraction: 1,
            group_indices: Vec::new(),
            metadata_index: None,
            alternative: false,
            enabled: true,
            pre_virtualized: false,
        };
        let mut add_emdf = config == Some(6);
        if !add_emdf {
            if !inline {
                p.md_compat = Some(self.bits.read_u32(3)? as u8);
            }
            if self.bits.read_bool()? {
                p.id = Some(self.bits.variable_bits(2)?);
            }
            (p.frame_rate_factor, p.frame_rate_fraction) = self.rates(modern)?;
            self.emdf()?;
            if modern && self.bits.read_bool()? {
                p.enabled = self.bits.read_bool()?;
            }
            let flag = config.is_some() && self.bits.read_bool()?; // multi_pid or hsf_ext
            let count = match config {
                None => 1,
                Some(0..=2) => 2,
                Some(3..=4) => 3,
                Some(5) if modern => extended(&mut self.bits, 2, 2)?
                    .checked_add(2)
                    .ok_or(LIMIT)?,
                Some(5) => 1,
                Some(other) => {
                    self.presentation_extension(
                        &mut p,
                        !modern && self.header.bitstream_version == 1 && other == 7,
                    )?;
                    0
                }
            };
            self.references = self.references.checked_add(count).ok_or(LIMIT)?;
            if self.references > MAX_STREAMS {
                return Err(LIMIT);
            }
            for i in 0..count {
                let index = if !modern {
                    self.legacy_group(p.frame_rate_factor, flag && i == 0)?
                } else if inline {
                    self.group(p.frame_rate_factor, false)?
                } else {
                    let index = extended(&mut self.bits, 3, 2)?;
                    if index >= MAX_GROUPS {
                        return Err(LIMIT);
                    }
                    if self.group_params.len() <= index as usize {
                        self.group_params.resize(index as usize + 1, (0, false));
                    }
                    let (factor, ims) = &mut self.group_params[index as usize];
                    if *factor != 0 && *factor != p.frame_rate_factor {
                        return Err(CodecError::InvalidData(
                            "inconsistent AC-4 group frame rate",
                        ));
                    }
                    *factor = p.frame_rate_factor;
                    *ims |= p.version == 2;
                    index
                };
                p.group_indices.push(index);
            }
            p.pre_virtualized = self.bits.read_bool()?;
            add_emdf = self.bits.read_bool()?;
            if modern {
                p.alternative = self.bits.read_bool()?;
                self.bits.skip(1)?; // presentation NDot
                p.metadata_index = Some(self.index(1)?);
            }
        }
        if add_emdf {
            let n = count(&mut self.bits)?;
            if n > MAX_STREAMS {
                return Err(LIMIT);
            }
            for _ in 0..n {
                self.emdf()?;
            }
        }
        Ok(p)
    }

    fn presentation_extension(&mut self, p: &mut Presentation, embedded: bool) -> Result<()> {
        let mut size = self.bits.read_u32(5)?;
        if self.bits.read_bool()? {
            size |= self.bits.variable_bits(2)?.checked_mul(32).ok_or(LIMIT)?;
        }
        if !embedded {
            return skip_bytes(&mut self.bits, size);
        }
        let start = self.bits.position();
        // Only a legacy config 7 can enter this branch, bounding nesting to one level.
        let inner = self.presentation(true)?;
        p.group_indices = inner.group_indices;
        p.metadata_index = inner.metadata_index;
        p.alternative = inner.alternative;
        p.enabled = inner.enabled;
        let used = self.bits.position() - start;
        let total = (size as usize).checked_mul(8).ok_or(LIMIT)?;
        self.bits.skip(total.checked_sub(used).ok_or(LIMIT)?)
    }

    fn index_table(&mut self, base: u32, raw_len: usize) -> Result<Vec<Range<usize>>> {
        let n = count(&mut self.bits)?;
        if n < self.min_table_size || n > MAX_STREAMS {
            return Err(CodecError::InvalidData("invalid AC-4 substream index"));
        }
        let explicit = n != 1 || self.bits.read_bool()?;
        let mut ranges = Vec::new();
        if explicit {
            let mut start = 0usize;
            for _ in 0..n {
                let more = self.bits.read_bool()?;
                let mut size = self.bits.read_u32(10)?;
                if more {
                    size |= self.bits.variable_bits(2)?.checked_mul(1024).ok_or(LIMIT)?;
                }
                let end = start.checked_add(size as usize).ok_or(LIMIT)?;
                ranges.push(start..end);
                start = end;
            }
        }
        self.bits.align()?;
        let first = (self.bits.position() / 8)
            .checked_add(base as usize)
            .ok_or(LIMIT)?;
        let available = raw_len.checked_sub(first).ok_or(CodecError::NeedMoreData)?;
        if !explicit {
            ranges.push(first..raw_len);
        } else {
            for range in &mut ranges {
                if range.end > available {
                    return Err(CodecError::NeedMoreData);
                }
                range.start += first;
                range.end += first;
            }
        }
        Ok(ranges)
    }
}

fn skip_emdf_protection(bits: &mut BitReader<'_>) -> Result<()> {
    let mut bytes = 0;
    for _ in 0..2 {
        bytes += [0, 1, 4, 16][bits.read_u32(2)? as usize];
    }
    skip_bytes(bits, bytes)
}
