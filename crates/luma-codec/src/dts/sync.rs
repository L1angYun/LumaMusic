//! Probe DTS access unit headers. Frame sizes refer to bytes on the wire.
use super::uhd;
pub use super::uhd::UhdHeader;
use crate::{
    CodecError,
    bitstream::{BitReader, Packing},
    crc::crc16_ccitt,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DtsSyncKind {
    Core16Be,
    Core16Le,
    Core14Be,
    Core14Le,
    Exss,
    UhdSyncFrame,
    UhdNonSyncFrame,
    Xch,
    X96,
    Xxch,
    Xll,
    Lbr,
}

/// Identify a sync prefix, including markers within extension substreams.
/// This is deliberately weaker than parsing an access unit header.
pub fn detect(data: &[u8]) -> Option<DtsSyncKind> {
    use DtsSyncKind::*;
    Some(match u32::from_be_bytes(*data.first_chunk()?) {
        0x7ffe_8001 => Core16Be,
        0xfe7f_0180 => Core16Le,
        0x1fff_e800 => Core14Be,
        0xff1f_00e8 => Core14Le,
        0x6458_2025 => Exss,
        0x4041_1bf2 => UhdSyncFrame,
        0x71c4_42e8 => UhdNonSyncFrame,
        0x5a5a_5a5a => Xch,
        0x1d95_f262 => X96,
        0x4700_4a03 => Xxch,
        0x41a2_9547 => Xll,
        0x0a80_1921 => Lbr,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DtsHeader {
    Core(DtsCoreHeader),
    Exss(ExssHeader),
    Uhd(UhdHeader),
}

impl DtsHeader {
    pub fn kind(&self) -> DtsSyncKind {
        match self {
            Self::Core(h) => h.kind,
            Self::Exss(_) => DtsSyncKind::Exss,
            Self::Uhd(h) if h.sync_frame => DtsSyncKind::UhdSyncFrame,
            Self::Uhd(_) => DtsSyncKind::UhdNonSyncFrame,
        }
    }

    /// Length of this substream, excluding any subsequent ExSS or padding.
    pub fn frame_size(&self) -> Option<usize> {
        match self {
            Self::Core(h) => Some(h.frame_size),
            Self::Exss(h) => Some(h.frame_size),
            Self::Uhd(h) => h.frame_size,
        }
    }

    /// Time base for duration_samples. For ExSS this is the reference clock.
    pub fn sample_rate(&self) -> Option<u32> {
        match self {
            Self::Core(h) => Some(h.sample_rate),
            Self::Exss(h) => h.reference_clock,
            Self::Uhd(h) => h.sample_rate,
        }
    }

    pub fn duration_samples(&self) -> Option<u32> {
        match self {
            Self::Core(h) => Some(32 * u32::from(h.nblks)),
            Self::Exss(h) => h.duration_samples,
            Self::Uhd(h) => h.duration_samples,
        }
    }
}

/// Keep one parser per elementary stream so non-sync UHD frames can inherit
/// the last sync frame's timing, presentation dependencies and chunk IDs.
#[derive(Default)]
pub struct Parser {
    uhd: Option<uhd::State>,
}

impl Parser {
    /// Reads the header only. The caller checks the declared payload size
    /// against the packet (or uses it to fetch the remaining bytes).
    pub fn parse(&mut self, data: &[u8]) -> Result<DtsHeader, CodecError> {
        use DtsSyncKind::*;
        if data.len() < 4 {
            return Err(CodecError::NeedMoreData);
        }
        // §7.4.1 remaps the sync of a Core carried inside an ExSS. Permit it
        // at an explicitly supplied offset, but don't probe it as a raw stream.
        let kind = if data.starts_with(&0x02b0_9261u32.to_be_bytes()) {
            Core16Be
        } else {
            detect(data).ok_or(CodecError::InvalidSync)?
        };
        let packing = match kind {
            Core16Be => Packing::Be16,
            Core16Le => Packing::Le16,
            Core14Be => Packing::Be14,
            Core14Le => Packing::Le14,
            Exss => return exss(data, true).map(DtsHeader::Exss),
            UhdSyncFrame | UhdNonSyncFrame => {
                return uhd::parse(data, kind == UhdSyncFrame, &mut self.uhd).map(DtsHeader::Uhd);
            }
            _ => {
                return Err(CodecError::UnsupportedFeature(
                    "DTS component outside access unit".into(),
                ));
            }
        };
        core(&mut BitReader::with_packing(data, packing), kind).map(DtsHeader::Core)
    }
}

/// Probe a single frame without prior state. For a stand-alone non-sync UHD
/// frame only the FTOC size and sync type can be read unambiguously.
pub fn parse(data: &[u8]) -> Result<DtsHeader, CodecError> {
    Parser::default().parse(data)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DtsCoreHeader {
    pub kind: DtsSyncKind,
    pub normal_frame: bool,
    pub deficit_samples: u8,
    pub nblks: u16,
    pub frame_size: usize,
    pub amode: u8,
    pub sfreq_idx: u8,
    pub sample_rate: u32,
    pub rate_idx: u8,
    pub dynf: bool,
    pub timef: bool,
    pub auxf: bool,
    pub hdcd: bool,
    pub ext_audio_id: u8,
    pub ext_audio: bool,
    pub aspf: bool,
    pub lff: u8,
    pub hflag: bool,
    pub hcrc: Option<u16>,
    pub perfect_reconstruction: bool,
    pub vernum: u8,
    pub chist: u8,
    pub pcmr: u8,
    pub sumf: bool,
    pub sums: bool,
    pub dialnorm: u8,
}

// ETSI TS 102 114 §5.4.2, including legacy CPF. HCRC is consumed but
// specifically excluded from verification by the standard.
pub(super) fn core(r: &mut BitReader<'_>, kind: DtsSyncKind) -> Result<DtsCoreHeader, CodecError> {
    let sync = r.read_u32(32)?;
    if sync != 0x7ffe_8001 && !(sync == 0x02b0_9261 && kind == DtsSyncKind::Core16Be) {
        return Err(CodecError::InvalidSync);
    }
    let normal_frame = r.read_bool()?;
    let deficit_samples = r.read_u32(5)? as u8 + 1;
    let crc_present = r.read_bool()?;
    let nblks = r.read_u32(7)? as u16 + 1;
    if nblks < 6 || (normal_frame && (!nblks.is_power_of_two() || deficit_samples != 32)) {
        return Err(CodecError::InvalidData(
            "invalid DTS core block count or SHORT",
        ));
    }
    let size = r.read_u32(14)? as usize + 1;
    if size < 96 {
        return Err(CodecError::InvalidData("DTS core frame too small"));
    }
    let frame_size = match kind {
        DtsSyncKind::Core14Be | DtsSyncKind::Core14Le => (size * 8).div_ceil(14) * 2,
        _ => size,
    };
    let amode = r.read_u32(6)? as u8;
    let sfreq_idx = r.read_u32(4)? as u8;
    let sample_rate = match sfreq_idx {
        1..=3 => 8_000 << (sfreq_idx - 1),
        6..=8 => 11_025 << (sfreq_idx - 6),
        11..=13 => 12_000 << (sfreq_idx - 11),
        _ => return Err(CodecError::InvalidData("reserved DTS core sample rate")),
    };
    let rate_idx = r.read_u32(5)? as u8;
    // Table 5-29 specifies legacy lossless quantization for RATE=0x1f.
    if !matches!(rate_idx, 0..=24 | 29 | 31) || r.read_bool()? {
        return Err(CodecError::InvalidData(
            "reserved DTS core rate or fixed bit",
        ));
    }
    let dynf = r.read_bool()?;
    let timef = r.read_bool()?;
    let auxf = r.read_bool()?;
    let hdcd = r.read_bool()?;
    let ext_audio_id = r.read_u32(3)? as u8;
    let ext_audio = r.read_bool()?;
    let aspf = r.read_bool()?;
    let lff = r.read_u32(2)? as u8;
    let hflag = r.read_bool()?;
    let hcrc = if crc_present {
        Some(r.read_u32(16)? as u16)
    } else {
        None
    };
    let perfect_reconstruction = r.read_bool()?;
    let vernum = r.read_u32(4)? as u8;
    let chist = r.read_u32(2)? as u8;
    let pcmr = r.read_u32(3)? as u8;
    if lff == 3 || matches!(pcmr, 4 | 7) {
        return Err(CodecError::InvalidData("invalid DTS LFE or PCM resolution"));
    }
    Ok(DtsCoreHeader {
        kind,
        normal_frame,
        deficit_samples,
        nblks,
        frame_size,
        amode,
        sfreq_idx,
        sample_rate,
        rate_idx,
        dynf,
        timef,
        auxf,
        hdcd,
        ext_audio_id,
        ext_audio,
        aspf,
        lff,
        hflag,
        hcrc,
        perfect_reconstruction,
        vernum,
        chist,
        pcmr,
        sumf: r.read_bool()?,
        sums: r.read_bool()?,
        dialnorm: r.read_u32(4)? as u8,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExssHeader {
    pub index: u8,
    pub header_size: usize,
    pub frame_size: usize,
    pub reference_clock: Option<u32>,
    pub duration_samples: Option<u32>,
}

pub(super) fn clock_rate(code: u32) -> Result<u32, CodecError> {
    match code {
        0 => Ok(32_000),
        1 => Ok(44_100),
        2 => Ok(48_000),
        _ => Err(CodecError::InvalidData("reserved DTS reference clock")),
    }
}

pub(crate) fn exss(data: &[u8], strict_crc: bool) -> Result<ExssHeader, CodecError> {
    Ok(exss_prefix(data, strict_crc)?.0)
}

// Table 7-2. The first five bytes are outside the CRC. Return a reader
// bounded before the checksum, positioned at the first optional field.
pub(super) fn exss_prefix(
    data: &[u8],
    strict_crc: bool,
) -> Result<(ExssHeader, u32, BitReader<'_>), CodecError> {
    let mut r = BitReader::new(data);
    if r.read_u32(32)? != 0x6458_2025 {
        return Err(CodecError::InvalidSync);
    }
    r.skip(8)?;
    let index = r.read_u32(2)? as u8;
    let extra = if r.read_bool()? { 4 } else { 0 };
    let header_size = r.read_u32(8 + extra)? as usize + 1;
    let frame_size = r.read_u32(16 + extra)? as usize + 1;
    let (reference_clock, duration_samples) = if r.read_bool()? {
        (
            Some(clock_rate(r.read_u32(2)?)?),
            Some(512 * (r.read_u32(3)? + 1)),
        )
    } else {
        (None, None)
    };
    if header_size < r.position().div_ceil(8) + 2 || header_size > frame_size {
        return Err(CodecError::InvalidData("invalid ExSS header size"));
    }
    let bytes = data.get(5..header_size).ok_or(CodecError::NeedMoreData)?;
    if strict_crc && crc16_ccitt(bytes) != 0 {
        return Err(CodecError::ChecksumMismatch);
    }
    let header = ExssHeader {
        index,
        header_size,
        frame_size,
        reference_clock,
        duration_samples,
    };
    let mut fields = BitReader::new(&data[..header_size - 2]);
    fields.skip(r.position())?;
    Ok((header, 16 + extra, fields))
}
