//! Line-oriented text output. Only the explicitly bounded prefix is dumped.
use crate::probe::Report;
use std::fmt::{self, Display, Formatter};

struct FourCc([u8; 4]);

impl Display for FourCc {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.escape_ascii())
    }
}

impl Display for Report {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if let Some(ftyp) = &self.ftyp {
            write!(
                f,
                "ftyp={} minor={} fragmented={} compatible=",
                FourCc(ftyp.major),
                ftyp.minor,
                self.fragmented
            )?;
            for (i, brand) in ftyp.compatible.iter().enumerate() {
                if i != 0 {
                    f.write_str(",")?;
                }
                write!(f, "{}", FourCc(*brand))?;
            }
            writeln!(f)?;
        } else {
            writeln!(f, "container=elementary")?;
        }
        for t in &self.tracks {
            write!(f, "track={} timescale={}", t.id, t.timescale)?;
            if let (Some(count), Some(duration)) = (t.sample_count, t.duration_ticks) {
                write!(
                    f,
                    " samples={count} duration_ticks={duration} seconds={:.6}",
                    duration as f64 / f64::from(t.timescale)
                )?;
            }
            writeln!(f)?;
            for (i, d) in t.descriptions.iter().enumerate() {
                write!(f, "  description={} sample_rate={}", i + 1, d.sample_rate)?;
                if let Some(code) = d.fourcc {
                    write!(f, " stsd={}", FourCc(code))?;
                }
                if let Some(channels) = d.channels {
                    write!(f, " channels={channels}")?;
                }
                if let Some(codec) = d.codec {
                    write!(f, " codec={codec:?}")?;
                }
                writeln!(f)?;
                for c in &d.configs {
                    writeln!(
                        f,
                        "    box={} payload_bytes={} fields={:?}",
                        FourCc(c.fourcc),
                        c.bytes,
                        c.fields
                    )?;
                }
            }
            for (i, s) in t.frames.iter().enumerate() {
                write!(
                    f,
                    "  frame={} description={} offset={} bytes={} pts={} duration={} keyframe={}",
                    i + 1,
                    s.description_index + 1,
                    s.offset,
                    s.bytes,
                    s.pts,
                    s.duration,
                    s.keyframe
                )?;
                if !s.prefix.is_empty() {
                    f.write_str(" prefix=")?;
                    for b in &s.prefix {
                        write!(f, "{b:02x}")?;
                    }
                }
                writeln!(f, " header={:?}", s.header)?;
            }
        }
        Ok(())
    }
}
