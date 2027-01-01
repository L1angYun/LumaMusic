//! ISO BMFF movie fragments. Defaults cascade from trex to tfhd to trun.
use super::{
    boxes::{Atom, Boxes, Cursor, Result},
    mp4::{Media, Sample, TrackState, time},
};
use crate::CodecError::InvalidData;

#[derive(Default, Clone, Copy)]
pub(super) struct Defaults {
    description: u32,
    duration: u32,
    size: u32,
    flags: u32,
}

fn state_for(states: &mut [TrackState], id: u32) -> Result<&mut TrackState> {
    states
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or(InvalidData("unknown MP4 fragment track"))
}

pub(super) fn defaults(mvex: Boxes<'_>, states: &mut [TrackState]) -> Result<()> {
    for trex in mvex.all(b"trex") {
        let mut data = trex.data;
        data.full(0)?;
        let state = state_for(states, data.u32()?)?;
        if state.defaults.is_some() {
            return Err(InvalidData("duplicate trex for track"));
        }
        state.defaults = Some(Defaults {
            description: data.u32()?,
            duration: data.u32()?,
            size: data.u32()?,
            flags: data.u32()?,
        });
        data.finish()?;
    }
    Ok(())
}

pub(super) fn append(moof: Atom<'_>, states: &mut [TrackState], media: &mut Media) -> Result<()> {
    let boxes = moof.data.children()?;
    let mut implicit_base = moof.start as u64;
    if boxes.all(b"traf").next().is_none() {
        return Err(InvalidData("missing traf"));
    }
    for traf in boxes.all(b"traf") {
        let children = traf.data.children()?;
        let mut tfhd = children.need(b"tfhd")?;
        let (_, flags) = tfhd.full(0)?;
        let state = state_for(states, tfhd.u32()?)?;
        let mut fields = state.defaults.unwrap_or_default();
        let base = if flags & 1 != 0 {
            tfhd.u64()?
        } else if flags & 0x020000 != 0 {
            moof.start as u64
        } else {
            implicit_base
        };
        if flags & 2 != 0 {
            fields.description = tfhd.u32()?;
        }
        if flags & 8 != 0 {
            fields.duration = tfhd.u32()?;
        }
        if flags & 16 != 0 {
            fields.size = tfhd.u32()?;
        }
        if flags & 32 != 0 {
            fields.flags = tfhd.u32()?;
        }
        tfhd.finish()?;
        if let Some(mut tfdt) = children.get(b"tfdt")? {
            let (version, _) = tfdt.full(1)?;
            state.next_dts = if version == 1 {
                tfdt.u64()?
            } else {
                u64::from(tfdt.u32()?)
            };
            tfdt.finish()?;
        }
        let empty = flags & 0x010000 != 0;
        if empty == children.all(b"trun").next().is_some() {
            return Err(InvalidData("inconsistent track fragment runs"));
        }
        implicit_base = base;
        for trun in children.all(b"trun") {
            implicit_base = run(trun.data, state, media, fields, base, implicit_base)?;
        }
    }
    Ok(())
}

fn run(
    mut data: Cursor<'_>,
    state: &mut TrackState,
    media: &mut Media,
    fields: Defaults,
    base: u64,
    mut offset: u64,
) -> Result<u64> {
    let (version, flags) = data.full(1)?;
    let count = data.u32()? as usize;
    media.charge(count)?;
    if flags & 1 != 0 {
        let delta = data.u32()? as i32;
        offset = base
            .checked_add_signed(i64::from(delta))
            .ok_or(InvalidData("trun data offset overflow"))?;
    }
    let first_flags = if flags & 4 != 0 {
        if flags & 0x400 != 0 {
            return Err(InvalidData("conflicting trun sample flags"));
        }
        data.u32()?
    } else {
        fields.flags
    };
    let stride = (flags & 0xf00).count_ones() as usize * 4;
    if count.checked_mul(stride) != Some(data.bytes.len()) {
        return Err(InvalidData("invalid trun length"));
    }
    let sdi = fields.description as usize;
    if let Some(track) = &state.track
        && !(1..=track.descriptions.len()).contains(&sdi)
    {
        return Err(InvalidData("invalid fragment sample description"));
    }
    for i in 0..count {
        let duration = if flags & 0x100 != 0 {
            data.u32()?
        } else {
            fields.duration
        };
        let size = if flags & 0x200 != 0 {
            data.u32()?
        } else {
            fields.size
        };
        let sample_flags = if flags & 0x400 != 0 {
            data.u32()?
        } else if i == 0 {
            first_flags
        } else {
            fields.flags
        };
        let composition_offset = if flags & 0x800 == 0 {
            0
        } else if version == 1 {
            i64::from(data.u32()? as i32)
        } else {
            i64::from(data.u32()?)
        };
        let range = media.sample(offset, size)?;
        offset = range.end as u64;
        if let Some(track) = &mut state.track {
            let pts = time(&mut state.next_dts, duration, composition_offset)?;
            track.push(Sample {
                range,
                pts,
                duration,
                description_index: sdi - 1,
                is_keyframe: sample_flags & 0x10000 == 0,
            })?;
        }
    }
    Ok(offset)
}
