//! AC-4 substream groups, including channel-based, object and A-JOC signalling.

use super::{
    Group, ImmersiveStereo, LIMIT, MAX_GROUPS, MAX_STREAMS, Parser, Result, Substream, extended,
    skip_bytes,
};
use crate::{CodecError, ac4::language_length};

impl Parser<'_> {
    fn reserve_streams(&mut self, count: u32) -> Result<u32> {
        self.streams = self.streams.checked_add(count).ok_or(LIMIT)?;
        let index = self.groups.len() as u32;
        if index >= MAX_GROUPS || self.streams > MAX_STREAMS {
            return Err(LIMIT);
        }
        Ok(index)
    }

    pub(super) fn legacy_group(&mut self, factor: u8, hsf: bool) -> Result<u32> {
        let index = self.reserve_streams(1)?;
        let mut group = Group::default();
        let mut stream = self.stream(true, false)?;
        self.content(&mut group)?;
        self.stream_indices(&mut stream, true, factor, hsf)?;
        group.streams.push(stream);
        self.groups.push(group);
        Ok(index)
    }

    pub(super) fn group(&mut self, factor: u8, ims: bool) -> Result<u32> {
        let present = self.bits.read_bool()?;
        let hsf = self.bits.read_bool()?;
        let count = if self.bits.read_bool()? {
            1
        } else {
            extended(&mut self.bits, 2, 2)?
                .checked_add(2)
                .ok_or(LIMIT)?
        };
        let index = self.reserve_streams(count)?;
        let mut group = Group::default();
        let channel_coded = self.bits.read_bool()?;
        if !channel_coded && self.bits.read_bool()? {
            self.bits.skip(1)?; // OAMD NDot
            if present {
                group.oamd_index = Some(self.index(1)?);
            }
        }
        for _ in 0..count {
            if channel_coded && self.header.bitstream_version == 1 {
                self.bits.skip(1)?; // sus_ver
            }
            let mut stream = self.stream(channel_coded, true)?;
            // Dolby AC-4 immersive stereo reuses the 1111000/1111001
            // codewords for a two-channel signal in version-2 presentations.
            if ims && matches!(stream.channel_mode, Some(5 | 6)) {
                stream.ims = Some(if stream.channel_mode == Some(6) {
                    ImmersiveStereo::DolbyAtmos
                } else {
                    ImmersiveStereo::Standard
                });
                stream.channel_mode = Some(1);
                stream.lfe = false;
            }
            self.stream_indices(&mut stream, present, factor, hsf)?;
            group.streams.push(stream);
        }
        self.content(&mut group)?;
        self.groups.push(group);
        Ok(index)
    }

    fn content(&mut self, group: &mut Group) -> Result<()> {
        if self.bits.read_bool()? {
            group.content_classifier = Some(self.bits.read_u32(3)? as u8);
            if self.bits.read_bool()? {
                let bytes = if self.bits.read_bool()? {
                    self.bits.skip(1)?; // serialized language tag start
                    2
                } else {
                    language_length(&mut self.bits)?
                };
                for _ in 0..bytes {
                    group.language.push(self.bits.read_u32(8)? as u8);
                }
            }
        }
        Ok(())
    }

    fn stream(&mut self, channel_coded: bool, modern: bool) -> Result<Substream> {
        let mut stream = Substream::default();
        if channel_coded {
            let mode = self.channel_mode(modern)?;
            stream.channel_mode = Some(mode);
            stream.lfe = matches!(mode, 4 | 6 | 8 | 10 | 12 | 14 | 15);
        } else if self.bits.read_bool()? {
            self.ajoc(&mut stream)?;
        } else {
            self.objects(&mut stream)?;
        }
        stream.sample_rate_multiplier = if self.header.fs_index == 1 && self.bits.read_bool()? {
            if self.bits.read_bool()? { 4 } else { 2 }
        } else {
            1
        };
        if self.bits.read_bool()? && self.bits.read_u32(3)? & 1 != 0 {
            self.bits.skip(2)?; // five-bit bitrate indicator
        }
        if matches!(stream.channel_mode, Some(7..=10)) {
            self.bits.skip(1)?; // add_ch_base
        }
        Ok(stream)
    }

    fn stream_indices(
        &mut self,
        stream: &mut Substream,
        present: bool,
        factor: u8,
        hsf: bool,
    ) -> Result<()> {
        stream.iframe_flags = self.bits.read_u32(u32::from(factor))? as u8;
        if present {
            stream.index = Some(self.index(factor)?);
            if hsf {
                // Part 1 §§4.3.3.7.9 and 4.3.3.10.1: only the audio
                // index reserves a consecutive series of table entries.
                stream.hsf_index = Some(self.index(1)?);
            }
        }
        Ok(())
    }

    // Variable-length prefix code from Part 1 table 88 and Part 2 table 56.
    fn channel_mode(&mut self, modern: bool) -> Result<u8> {
        if !self.bits.read_bool()? {
            return Ok(0);
        }
        if !self.bits.read_bool()? {
            return Ok(1);
        }
        let next = self.bits.read_u32(2)? as u8;
        if next < 3 {
            return Ok(2 + next);
        }
        let next = self.bits.read_u32(3)? as u8;
        if next < 6 {
            return Ok(5 + next);
        }
        if !modern {
            return Err(CodecError::UnsupportedFeature(
                "reserved AC-4 legacy channel mode".into(),
            ));
        }
        let mode = if next == 6 {
            11 + self.bits.read_u32(1)? as u8
        } else {
            13 + self.bits.read_u32(2)? as u8
        };
        match mode {
            11..=14 => self.bits.skip(4)?, // back, centre and top channel presence
            15 => (),
            _ => {
                return Err(CodecError::UnsupportedFeature(
                    "reserved AC-4 channel mode".into(),
                ));
            }
        }
        Ok(mode)
    }

    fn ajoc(&mut self, stream: &mut Substream) -> Result<()> {
        stream.ajoc = true;
        stream.lfe = self.bits.read_bool()?;
        stream.static_downmix = self.bits.read_bool()?;
        stream.downmix_signals = Some(if stream.static_downmix {
            5
        } else {
            let n = self.bits.read_u32(4)? + 1;
            self.assignment(n)?;
            n
        });
        if self.bits.read_bool()? {
            if !self.bits.read_bool()? {
                self.bits.skip(5)?; // master screen ratio
            }
            self.bits.skip(1)?; // distribute bed channels
            if self.bits.read_bool()? {
                let bytes = extended(&mut self.bits, 1, 2)?
                    .checked_add(1)
                    .ok_or(LIMIT)?;
                skip_bytes(&mut self.bits, bytes)?;
            }
        }
        let n = extended(&mut self.bits, 4, 3)?
            .checked_add(1)
            .ok_or(LIMIT)?;
        if n > MAX_STREAMS {
            return Err(LIMIT);
        }
        stream.upmix_signals = Some(n);
        self.assignment(n)
    }

    fn assignment(&mut self, signals: u32) -> Result<()> {
        if self.bits.read_bool()? {
            return Ok(()); // dynamic only
        }
        if self.bits.read_bool()? {
            self.isf_config()
        } else if self.bits.read_bool()? {
            self.bits.skip(3) // bed assignment code
        } else if self.bits.read_bool()? {
            self.assignment_flags()
        } else {
            let count = self
                .bits
                .read_u32(u32::BITS - (signals - 1).leading_zeros())?
                + 1;
            if count > signals {
                return Err(CodecError::InvalidData(
                    "AC-4 bed signal count exceeds signals",
                ));
            }
            self.bits.skip(count as usize * 4)
        }
    }

    fn assignment_flags(&mut self) -> Result<()> {
        let nonstandard = self.bits.read_bool()?;
        self.bits.skip(if nonstandard { 17 } else { 10 })
    }

    fn isf_config(&mut self) -> Result<()> {
        if self.bits.read_u32(3)? > 5 {
            return Err(CodecError::InvalidData("reserved AC-4 ISF configuration"));
        }
        Ok(())
    }

    fn objects(&mut self, stream: &mut Substream) -> Result<()> {
        if self.bits.read_u32(3)? > 5 {
            return Err(CodecError::InvalidData("reserved AC-4 object count"));
        }
        if self.bits.read_bool()? {
            stream.lfe = self.bits.read_bool()?;
        } else if self.bits.read_bool()? {
            if self.bits.read_bool()? {
                if self.bits.read_bool()? {
                    self.bits.skip(3)?;
                } else {
                    self.assignment_flags()?;
                }
            }
        } else if self.bits.read_bool()? {
            if self.bits.read_bool()? {
                self.isf_config()?;
            }
        } else {
            let reserved = self.bits.read_u32(4)?;
            skip_bytes(&mut self.bits, reserved)?;
        }
        Ok(())
    }
}
