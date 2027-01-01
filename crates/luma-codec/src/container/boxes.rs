//! A cursor always spans only the remainder of one validated parent box.
use crate::CodecError::{self, EncryptedStream, InvalidData, UnsupportedFeature};
use std::io::{Read, Seek, SeekFrom};

const MAX_BOXES: usize = 65_536;
pub(super) const MAX_SAMPLES: usize = 2_000_000;

pub(super) type Result<T> = std::result::Result<T, CodecError>;

#[derive(Clone, Copy)]
pub(super) struct Cursor<'a> {
    pub bytes: &'a [u8],
    pub offset: usize,
}

impl<'a> Cursor<'a> {
    pub fn take(&mut self, n: usize) -> Result<Self> {
        let (bytes, remaining) = self
            .bytes
            .split_at_checked(n)
            .ok_or(InvalidData("truncated MP4 field"))?;
        let offset = self.offset;
        self.bytes = remaining;
        self.offset += n;
        Ok(Self { bytes, offset })
    }

    pub fn read<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?
            .bytes
            .try_into()
            .map_err(|_| InvalidData("truncated MP4 field"))
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.read().map(u32::from_be_bytes)
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.read().map(u64::from_be_bytes)
    }

    pub fn full(&mut self, max_version: u8) -> Result<(u8, u32)> {
        let word = self.u32()?;
        let version = (word >> 24) as u8;
        if version > max_version {
            return Err(UnsupportedFeature("MP4 box version".into()));
        }
        Ok((version, word & 0x00ff_ffff))
    }

    pub fn count(&mut self, stride: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if n > MAX_SAMPLES || n.checked_mul(stride) != Some(self.bytes.len()) {
            return Err(InvalidData("MP4 table length"));
        }
        Ok(n)
    }

    pub fn finish(self) -> Result<()> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(InvalidData("unexpected trailing bytes in MP4 box"))
        }
    }

    pub fn children(self) -> Result<Boxes<'a>> {
        Boxes::scan(self, false)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Atom<'a> {
    pub kind: [u8; 4],
    pub start: usize,
    pub end: usize,
    pub data: Cursor<'a>,
}

struct Header {
    kind: [u8; 4],
    start: usize,
    payload: usize,
    end: usize,
}

impl Header {
    fn parse(input: &mut Cursor<'_>, remaining: usize, top: bool) -> Result<Self> {
        let start = input.offset;
        let size = input.u32()?;
        let kind = input.read()?;
        let size = match size {
            0 if top => remaining,
            1 => usize::try_from(input.u64()?).map_err(|_| InvalidData("MP4 box size overflow"))?,
            _ => size as usize,
        };
        if matches!(&kind, b"moov" | b"moof") && size > 32 * 1024 * 1024 {
            return Err(InvalidData("MP4 metadata box exceeds 32 MiB"));
        }
        if size > remaining || size < input.offset - start {
            return Err(InvalidData("invalid MP4 box size"));
        }
        // Eight fixed bytes followed by at most 1024 compatible brands.
        // Check before the reader allocates space for the payload.
        if &kind == b"ftyp" && size - (input.offset - start) > 8 + 4096 {
            return Err(InvalidData("too many MP4 compatible brands"));
        }
        Ok(Self {
            kind,
            start,
            payload: input.offset,
            end: start + size,
        })
    }

    fn atom<'a>(&self, bytes: &'a [u8]) -> Result<Atom<'a>> {
        let atom = Atom {
            kind: self.kind,
            start: self.start,
            end: self.end,
            data: Cursor {
                bytes,
                offset: self.payload,
            },
        };
        if atom.protected() {
            return Err(EncryptedStream);
        }
        Ok(atom)
    }
}

// Keep the absolute file offsets even for boxes whose bodies were skipped.
pub(super) struct FileBoxes(Vec<(Header, Vec<u8>)>);

impl FileBoxes {
    pub fn read(
        reader: &mut (impl Read + Seek),
        byte_len: Option<u64>,
        prefix_only: bool,
    ) -> Result<Self> {
        let len = match byte_len {
            Some(n) => n,
            // Do not seek to the end of an active download. Explicit box
            // sizes still bound every read, and an open-ended mdat ends
            // the scan without reading its body.
            None if prefix_only => usize::MAX as u64,
            None => reader.seek(SeekFrom::End(0))?,
        };
        let len = usize::try_from(len)
            .map_err(|_| UnsupportedFeature("file larger than address space".into()))?;
        let mut remaining_metadata = 64 * 1024 * 1024usize;
        let mut records = Vec::new();
        let mut offset = 0;
        while offset < len {
            if records.len() == MAX_BOXES {
                return Err(InvalidData("too many MP4 boxes"));
            }
            let remaining = len - offset;
            if remaining < 8 {
                return Err(InvalidData("truncated MP4 box header"));
            }
            let mut raw = [0; 16];
            reader.seek(SeekFrom::Start(offset as u64))?;
            reader.read_exact(&mut raw[..8])?;
            if prefix_only && &raw[4..8] == b"moof" {
                return Err(CodecError::NeedCompleteStream);
            }
            if byte_len.is_none() && prefix_only && raw[..4] == [0; 4] && &raw[4..8] != b"mdat" {
                return Err(CodecError::NeedCompleteStream);
            }
            if raw[..4] == 1u32.to_be_bytes() {
                if remaining < 16 {
                    return Err(InvalidData("truncated extended MP4 box header"));
                }
                reader.read_exact(&mut raw[8..])?;
            }
            let header = Header::parse(
                &mut Cursor {
                    bytes: &raw,
                    offset,
                },
                remaining,
                true,
            )?;
            let size = header.end - header.payload;
            let retain = match &header.kind {
                b"moov" | b"moof" | b"ftyp" => size,
                b"uuid" | b"sgpd" | b"sbgp" | b"saiz" | b"saio" => size.min(16),
                _ => 0,
            };
            remaining_metadata = remaining_metadata
                .checked_sub(retain)
                .ok_or(InvalidData("MP4 metadata exceeds 64 MiB"))?;
            let mut body = Vec::new();
            body.try_reserve_exact(retain)
                .map_err(|_| InvalidData("MP4 metadata allocation failed"))?;
            body.resize(retain, 0);
            reader.read_exact(&mut body)?;
            header.atom(&body)?;
            offset = header.end;
            records.push((header, body));
            if prefix_only && &raw[4..8] == b"mdat" {
                break;
            }
        }
        Ok(Self(records))
    }

    pub fn view(&self) -> Result<Boxes<'_>> {
        self.0
            .iter()
            .map(|(h, b)| h.atom(b))
            .collect::<Result<_>>()
            .map(Boxes)
    }
}

pub(crate) fn protected_type(kind: &[u8]) -> bool {
    matches!(
        kind,
        b"enca"
            | b"encv"
            | b"encs"
            | b"enct"
            | b"drms"
            | b"drmi"
            | b"pssh"
            | b"sinf"
            | b"tenc"
            | b"senc"
            | b"schm"
            | b"schi"
            | b"ipro"
            | b"cenc"
            | b"cbcs"
            | b"cens"
            | b"cbc1"
    )
}

impl Atom<'_> {
    fn protected(&self) -> bool {
        let data = self.data.bytes;
        match &self.kind {
            kind if protected_type(kind) => true,
            b"sgpd" | b"sbgp" => data.get(4..8) == Some(b"seig"),
            b"saiz" | b"saio" if data.get(3).is_some_and(|flags| flags & 1 != 0) => {
                matches!(data.get(4..8), Some(b"cenc" | b"cens" | b"cbc1" | b"cbcs"))
            }
            // PIFF SampleEncryptionBox, TrackEncryptionBox and ProtectionSystemSpecificHeaderBox.
            b"uuid" => [
                0xa2394f52_5a9b_4f14_a244_6c427c648df4u128,
                0x8974dbce_7be7_4c51_84f9_7148f9882554,
                0xd08a4f18_10f3_4a82_b6c8_32d8aba183d3,
            ]
            .iter()
            .any(|v| data.starts_with(&v.to_be_bytes())),
            _ => false,
        }
    }
}

pub(super) struct Boxes<'a>(pub Vec<Atom<'a>>);

impl<'a> Boxes<'a> {
    pub fn scan(mut input: Cursor<'a>, top_level: bool) -> Result<Self> {
        let mut boxes = Vec::new();
        while !input.bytes.is_empty() {
            if boxes.len() == MAX_BOXES {
                return Err(InvalidData("too many MP4 boxes"));
            }
            let remaining = input.bytes.len();
            let header = Header::parse(&mut input, remaining, top_level)?;
            let data = input.take(header.end - header.payload)?;
            boxes.push(header.atom(data.bytes)?);
        }
        Ok(Self(boxes))
    }

    pub fn all(&self, kind: &[u8; 4]) -> impl Iterator<Item = Atom<'a>> {
        let kind = *kind;
        self.0.iter().copied().filter(move |a| a.kind == kind)
    }

    pub fn get(&self, kind: &[u8; 4]) -> Result<Option<Cursor<'a>>> {
        let mut boxes = self.all(kind);
        let first = boxes.next();
        if boxes.next().is_some() {
            return Err(InvalidData("duplicate MP4 box"));
        }
        Ok(first.map(|a| a.data))
    }

    pub fn need(&self, kind: &[u8; 4]) -> Result<Cursor<'a>> {
        self.get(kind)?
            .ok_or(InvalidData("missing required MP4 box"))
    }
}
