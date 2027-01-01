//! Expand the sample-to-chunk and time runs directly into the final index.
use super::{
    boxes::{Boxes, Cursor, Result},
    mp4::{Media, Sample, Track, time},
};
use crate::CodecError::InvalidData;

pub(super) fn index(
    stbl: &Boxes<'_>,
    track: &mut Track,
    fragmented: bool,
    media: &mut Media,
) -> Result<u64> {
    let stco = stbl.get(b"stco")?;
    let co64 = stbl.get(b"co64")?;
    let stsz = stbl.get(b"stsz")?;
    let stsc = stbl.get(b"stsc")?;
    let stts = stbl.get(b"stts")?;
    let stss = stbl.get(b"stss")?;
    let ctts = stbl.get(b"ctts")?;
    // Some fragment writers omit the empty tables in the initialization segment.
    if fragmented
        && [stco, co64, stsz, stsc, stts, stss, ctts]
            .iter()
            .all(Option::is_none)
    {
        return Ok(0);
    }
    let (mut chunks, wide) = match (stco, co64) {
        (Some(c), None) => (c, false),
        (None, Some(c)) => (c, true),
        _ => return Err(InvalidData("expected one MP4 chunk offset table")),
    };
    chunks.full(0)?;
    let chunk_count = chunks.count(if wide { 8 } else { 4 })?;
    let mut sizes = stsz.ok_or(InvalidData("missing stsz"))?;
    sizes.full(0)?;
    let fixed_size = sizes.u32()?;
    let sample_count = sizes.count(if fixed_size == 0 { 4 } else { 0 })?;
    media.charge(sample_count)?;
    let mut mapping = stsc.ok_or(InvalidData("missing stsc"))?;
    mapping.full(0)?;
    let run_count = mapping.count(12)?;
    if run_count > chunk_count || chunk_count > sample_count {
        return Err(InvalidData("inconsistent MP4 chunk counts"));
    }
    let mut first = if run_count == 0 {
        1
    } else {
        mapping.u32()? as usize
    };
    if first != 1 {
        return Err(InvalidData("stsc must start at chunk one"));
    }
    for run in 0..run_count {
        let per_chunk = mapping.u32()? as usize;
        let sdi = mapping.u32()? as usize;
        let next = if run + 1 == run_count {
            chunk_count + 1
        } else {
            mapping.u32()? as usize
        };
        if first >= next
            || next > chunk_count + 1
            || per_chunk == 0
            || !(1..=track.descriptions.len()).contains(&sdi)
        {
            return Err(InvalidData("invalid stsc run"));
        }
        for _ in first..next {
            if per_chunk > sample_count - track.samples.len() {
                return Err(InvalidData("stsc exceeds stsz sample count"));
            }
            let mut offset = if wide {
                chunks.u64()?
            } else {
                u64::from(chunks.u32()?)
            };
            for _ in 0..per_chunk {
                let size = if fixed_size == 0 {
                    sizes.u32()?
                } else {
                    fixed_size
                };
                let range = media.sample(offset, size)?;
                offset = range.end as u64;
                track.push(Sample {
                    range,
                    pts: 0,
                    duration: 0,
                    description_index: sdi - 1,
                    is_keyframe: stss.is_none(),
                })?;
            }
        }
        first = next;
    }
    if track.samples.len() != sample_count {
        return Err(InvalidData("stsc does not cover all samples"));
    }
    chunks.finish()?;
    let mut dts = 0;
    apply_runs(
        stts.ok_or(InvalidData("missing stts"))?,
        &mut track.samples,
        0,
        |s, delta, _| {
            s.pts = time(&mut dts, delta, 0)?;
            s.duration = delta;
            Ok(())
        },
    )?;
    if let Some(ctts) = ctts {
        apply_runs(ctts, &mut track.samples, 1, |s, value, version| {
            let offset = if version == 0 {
                i64::from(value)
            } else {
                i64::from(value as i32)
            };
            let mut decode_time = s.pts;
            s.pts = time(&mut decode_time, s.duration, offset)?;
            Ok(())
        })?;
    }
    if let Some(mut sync) = stss {
        sync.full(0)?;
        let mut previous = 0;
        for _ in 0..sync.count(4)? {
            let n = sync.u32()? as usize;
            if n <= previous || n > sample_count {
                return Err(InvalidData("invalid stss sample number"));
            }
            track.samples[n - 1].is_keyframe = true;
            previous = n;
        }
    }
    Ok(dts)
}

fn apply_runs(
    mut data: Cursor<'_>,
    mut samples: &mut [Sample],
    max_version: u8,
    mut apply: impl FnMut(&mut Sample, u32, u8) -> Result<()>,
) -> Result<()> {
    let (version, _) = data.full(max_version)?;
    for _ in 0..data.count(8)? {
        let count = data.u32()? as usize;
        let value = data.u32()?;
        if count == 0 || count > samples.len() {
            return Err(InvalidData("invalid MP4 timing run"));
        }
        let (run, rest) = samples.split_at_mut(count);
        for sample in run {
            apply(sample, value, version)?;
        }
        samples = rest;
    }
    if !samples.is_empty() {
        return Err(InvalidData("MP4 timing runs do not cover all samples"));
    }
    Ok(())
}
