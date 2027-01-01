//! Selection of independent presentations in one raw AC-4 access unit.
use super::{
    fs::Timing,
    toc::{self, Ac4Toc, Presentation, Substream},
};
use crate::{CodecError, OutputMode};
use CodecError::{InvalidData, UnsupportedFeature};
type Result<T> = std::result::Result<T, CodecError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Format {
    pub id: u32,
    pub implicit_id: bool,
    pub mode: u8,
    pub channels: usize,
    pub mult: usize,
    pub rate: u32,
    pub timing: Timing,
    pub factor: usize,
}
pub(super) struct Choice<'a> {
    pub format: Format,
    pub stream: &'a Substream,
    pub presentation: &'a Presentation,
}
pub(super) fn unsupported(id: u32, reason: impl std::fmt::Display) -> CodecError {
    UnsupportedFeature(format!("AC-4 {reason} presentation {id} is not supported").into())
}
pub(super) fn parse(data: &[u8], preferred: Option<u32>) -> Result<Ac4Toc> {
    toc::parse(data).map_err(|e| match e {
        UnsupportedFeature(s) if !s.contains("presentation ") => {
            unsupported(preferred.unwrap_or(0), s.trim_start_matches("AC-4 "))
        }
        other => other,
    })
}
impl Ac4Toc {
    /// Resolve an explicit presentation id before trying an unnamed entry
    /// with the same ordinal. Pin that distinction for subsequent packets.
    pub(super) fn selected(&self, id: u32, implicit: bool) -> Result<Choice<'_>> {
        let p = if implicit {
            self.presentations
                .get(id as usize)
                .filter(|p| p.id.is_none())
        } else {
            self.presentations.iter().find(|p| p.id == Some(id))
        };
        self.choice(id, p.ok_or_else(|| unsupported(id, "missing"))?)
    }

    pub(super) fn select(
        &self,
        preferred: Option<u32>,
        output: OutputMode,
        mut check_frontend: impl FnMut(Format) -> Result<()>,
    ) -> Result<Format> {
        if output == OutputMode::BinauralHeadphone {
            let id = preferred
                .or_else(|| self.presentations.first()?.id)
                .unwrap_or(0);
            return Err(unsupported(id, "binaural rendering for"));
        }
        if let Some(id) = preferred {
            let implicit = !self.presentations.iter().any(|p| p.id == Some(id));
            return self.selected(id, implicit).map(|c| c.format);
        }
        if let [p] = &self.presentations[..] {
            return self.choice(p.id.unwrap_or(0), p).map(|c| c.format);
        }
        // Only an automatic choice between alternatives needs a trial
        // decode. SSF is signalled inside the audio, not by the TOC.
        let mut candidates = Vec::new();
        let mut reasons = Vec::new();
        for (i, p) in self.presentations.iter().enumerate() {
            match self.choice(p.id.unwrap_or(i as u32), p) {
                Ok(c) => candidates.push(c.format),
                Err(UnsupportedFeature(reason)) => reasons.push(reason),
                Err(err) => return Err(err),
            }
        }
        candidates.sort_by_key(|c| {
            std::cmp::Reverse((
                output == OutputMode::StereoDownmix && c.channels == 2,
                c.channels,
            ))
        });
        for candidate in candidates {
            match check_frontend(candidate) {
                Ok(()) => return Ok(candidate),
                Err(UnsupportedFeature(reason)) => reasons.push(reason),
                Err(err) => return Err(err),
            }
        }
        match reasons.len() {
            0 => Err(unsupported(0, "missing")),
            1 => Err(UnsupportedFeature(reasons.pop().unwrap())),
            _ => {
                // Keep the diagnostic bounded even for very large TOCs.
                let why = reasons[..reasons.len().min(4)].join(". ");
                Err(UnsupportedFeature(
                    format!("{why}. AC-4 multi-presentation mixing is not supported").into(),
                ))
            }
        }
    }

    fn choice<'a>(&'a self, id: u32, p: &'a Presentation) -> Result<Choice<'a>> {
        if !p.enabled {
            return Err(unsupported(id, "disabled"));
        }
        if p.version > 2 {
            return Err(unsupported(
                id,
                format_args!("unknown version {}", p.version),
            ));
        }
        match p.config {
            Some(6) => return Err(unsupported(id, "metadata-only")),
            Some(n @ 7..) if self.header.bitstream_version != 1 || n != 7 => {
                return Err(unsupported(
                    id,
                    format_args!("reserved configuration {n} for"),
                ));
            }
            Some(1) => return Err(unsupported(id, "dialogue enhancement mixing for")),
            _ => {}
        }
        if p.frame_rate_fraction != 1 {
            return Err(unsupported(
                id,
                format_args!(
                    "split payload (frame rate fraction 1/{}) for",
                    p.frame_rate_fraction
                ),
            ));
        }
        let [index] = &p.group_indices[..] else {
            return Err(unsupported(id, "multi-group mixing for"));
        };
        let group = self
            .groups
            .get(*index as usize)
            .ok_or(InvalidData("missing AC-4 group"))?;
        if group.streams.iter().any(|s| s.ajoc) {
            return Err(unsupported(id, "A-JOC immersive"));
        }
        let [stream] = &group.streams[..] else {
            return Err(unsupported(id, "multi-substream mixing for"));
        };
        let mode = stream
            .channel_mode
            .ok_or_else(|| unsupported(id, "object audio"))?;
        let channels = super::channel_count(mode).ok_or_else(|| match mode {
            5..=12 => unsupported(id, format_args!("7.x (channel mode {mode})")),
            13 | 14 => unsupported(id, "9.x immersive"),
            15 => unsupported(id, "22.2"),
            _ => unsupported(id, "reserved channel mode for"),
        })?;
        if self.header.bitstream_version < 2 && mode >= 2 {
            return Err(unsupported(id, "legacy multichannel"));
        }
        if stream.index.is_none() {
            return Err(unsupported(id, "external substream for"));
        }
        let mult = usize::from(stream.sample_rate_multiplier);
        if stream.hsf_index.is_some() && mult == 1 {
            return Err(InvalidData(
                "AC-4 HSF extension without frequency multiplier",
            ));
        }
        let factor = usize::from(p.frame_rate_factor);
        let timing = Timing::new(self.header.frame_rate_index, factor)?;
        Ok(Choice {
            stream,
            presentation: p,
            format: Format {
                id,
                implicit_id: p.id.is_none(),
                mode,
                channels: usize::from(channels),
                mult,
                rate: self.header.sample_rate * mult as u32,
                factor,
                timing,
            },
        })
    }
}
