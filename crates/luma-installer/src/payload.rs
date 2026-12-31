//! Embedded payload archive used by the Luma Music setup binary.
//!
//! Layout (all integers little-endian):
//!   "LUMAINST" (8 bytes) | archive version u32 | entry count u32
//!   repeated entry count times:
//!     name length u16 | name bytes (UTF-8) | raw size u64 | compressed size u64
//!     | raw SHA-256 (32 bytes) | zlib stream
//!
//! Every entry is decompressed with an explicit size limit and verified
//! against its SHA-256 before it is written to disk. The final entry,
//! `install-manifest.json`, lists the public file metadata written into the
//! installation directory.

use flate2::read::ZlibDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;

pub const ARCHIVE_MAGIC: &[u8; 8] = b"LUMAINST";
pub const ARCHIVE_VERSION: u32 = 1;
pub const MANIFEST_NAME: &str = "install-manifest.json";
/// Files that may be present in the payload, in manifest order.
pub const PAYLOAD_FILE_NAMES: [&str; 5] = [
    "LumaMusic.exe",
    "Uninstall.exe",
    "README.md",
    "LICENSE",
    "THIRD_PARTY_NOTICES.txt",
];
const MAX_ENTRIES: usize = 16;
const MAX_NAME_LEN: usize = 64;
const MAX_RAW_SIZE: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct PayloadFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct PayloadManifest {
    pub schema: u32,
    pub name: String,
    pub version: String,
    pub files: Vec<PayloadFile>,
}

impl PayloadManifest {
    pub fn file(&self, name: &str) -> Option<&PayloadFile> {
        self.files.iter().find(|file| file.name == name)
    }
}

#[derive(Debug, Clone)]
pub struct PayloadEntry {
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct EmbeddedPayload {
    pub manifest: PayloadManifest,
    pub files: Vec<PayloadEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadError {
    /// The build embedded only an empty marker (no `dist/` at compile time).
    Empty,
    Malformed(String),
    Corrupt(String),
    VersionMismatch {
        embedded: String,
        manifest: String,
    },
}

impl std::fmt::Display for PayloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(
                f,
                "this setup binary was built without the Luma Music payload"
            ),
            Self::Malformed(detail) => write!(f, "invalid embedded payload: {detail}"),
            Self::Corrupt(detail) => write!(f, "embedded payload failed verification: {detail}"),
            Self::VersionMismatch { embedded, manifest } => write!(
                f,
                "embedded payload version {manifest} does not match installer version {embedded}"
            ),
        }
    }
}

impl std::error::Error for PayloadError {}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn read_u16(data: &[u8], cursor: &mut usize) -> Result<u16, PayloadError> {
    let bytes = read_slice(data, cursor, 2)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(data: &[u8], cursor: &mut usize) -> Result<u32, PayloadError> {
    let bytes = read_slice(data, cursor, 4)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64(data: &[u8], cursor: &mut usize) -> Result<u64, PayloadError> {
    let bytes = read_slice(data, cursor, 8)?;
    let mut array = [0u8; 8];
    array.copy_from_slice(bytes);
    Ok(u64::from_le_bytes(array))
}

fn read_slice<'a>(
    data: &'a [u8],
    cursor: &mut usize,
    len: usize,
) -> Result<&'a [u8], PayloadError> {
    let end = cursor
        .checked_add(len)
        .ok_or_else(|| PayloadError::Malformed("archive length overflow".to_string()))?;
    if end > data.len() {
        return Err(PayloadError::Malformed(format!(
            "archive truncated at offset {cursor} (needed {len} more bytes)"
        )));
    }
    let slice = &data[*cursor..end];
    *cursor = end;
    Ok(slice)
}

fn decode_entry(
    name: &str,
    raw_size: u64,
    compressed: &[u8],
    digest: &[u8],
) -> Result<Vec<u8>, PayloadError> {
    let mut decoder = ZlibDecoder::new(compressed);
    let mut data = Vec::new();
    let limit = raw_size.saturating_add(1);
    decoder
        .by_ref()
        .take(limit)
        .read_to_end(&mut data)
        .map_err(|error| PayloadError::Corrupt(format!("{name}: cannot decompress: {error}")))?;
    if data.len() as u64 != raw_size {
        return Err(PayloadError::Corrupt(format!(
            "{name}: expected {raw_size} bytes, decoded {}",
            data.len()
        )));
    }
    let actual = Sha256::digest(&data);
    if &actual[..] != digest {
        return Err(PayloadError::Corrupt(format!("{name}: SHA-256 mismatch")));
    }
    Ok(data)
}

fn is_known_file(name: &str) -> bool {
    PAYLOAD_FILE_NAMES.contains(&name) || name == MANIFEST_NAME
}

/// Parses and fully verifies an embedded payload archive for the given
/// installer version. No file system access happens here.
pub fn parse_payload(blob: &[u8], expected_version: &str) -> Result<EmbeddedPayload, PayloadError> {
    let mut cursor = 0usize;
    let magic = read_slice(blob, &mut cursor, ARCHIVE_MAGIC.len())?;
    if magic != ARCHIVE_MAGIC {
        return Err(PayloadError::Malformed("bad payload magic".to_string()));
    }
    let archive_version = read_u32(blob, &mut cursor)?;
    if archive_version != ARCHIVE_VERSION {
        return Err(PayloadError::Malformed(format!(
            "unsupported payload archive version {archive_version}"
        )));
    }
    let count = read_u32(blob, &mut cursor)? as usize;
    if count == 0 {
        return Err(PayloadError::Empty);
    }
    if count > MAX_ENTRIES {
        return Err(PayloadError::Malformed(format!(
            "too many payload entries: {count}"
        )));
    }

    let mut entries: Vec<PayloadEntry> = Vec::with_capacity(count);
    for _ in 0..count {
        let name_len = read_u16(blob, &mut cursor)? as usize;
        if name_len == 0 || name_len > MAX_NAME_LEN {
            return Err(PayloadError::Malformed(format!(
                "invalid file name length {name_len}"
            )));
        }
        let name_bytes = read_slice(blob, &mut cursor, name_len)?;
        let name = std::str::from_utf8(name_bytes)
            .map_err(|_| PayloadError::Malformed("file name is not UTF-8".to_string()))?
            .to_string();
        if !is_known_file(&name) {
            return Err(PayloadError::Malformed(format!(
                "unexpected payload entry {name}"
            )));
        }
        if entries.iter().any(|entry| entry.name == name) {
            return Err(PayloadError::Malformed(format!(
                "duplicate payload entry {name}"
            )));
        }
        let raw_size = read_u64(blob, &mut cursor)?;
        let compressed_size = read_u64(blob, &mut cursor)?;
        if raw_size > MAX_RAW_SIZE {
            return Err(PayloadError::Malformed(format!(
                "{name}: declared size {raw_size} is too large"
            )));
        }
        let digest = read_slice(blob, &mut cursor, 32)?;
        let compressed_size = usize::try_from(compressed_size).map_err(|_| {
            PayloadError::Malformed(format!("{name}: compressed size is too large"))
        })?;
        let compressed = read_slice(blob, &mut cursor, compressed_size)?;
        let data = decode_entry(&name, raw_size, compressed, digest)?;
        entries.push(PayloadEntry { name, data });
    }
    if cursor != blob.len() {
        return Err(PayloadError::Malformed(
            "trailing data after payload entries".to_string(),
        ));
    }

    let manifest_entry = entries
        .iter()
        .find(|entry| entry.name == MANIFEST_NAME)
        .ok_or_else(|| PayloadError::Malformed("payload manifest is missing".to_string()))?;
    let manifest: PayloadManifest =
        serde_json::from_slice(&manifest_entry.data).map_err(|error| {
            PayloadError::Malformed(format!("payload manifest is not valid JSON: {error}"))
        })?;
    if manifest.schema != 1 {
        return Err(PayloadError::Malformed(format!(
            "unsupported payload manifest schema {}",
            manifest.schema
        )));
    }
    if manifest.name != "Luma Music" {
        return Err(PayloadError::Malformed(format!(
            "unexpected product name {:?}",
            manifest.name
        )));
    }
    if manifest.version != expected_version {
        return Err(PayloadError::VersionMismatch {
            embedded: expected_version.to_string(),
            manifest: manifest.version,
        });
    }
    let listed: Vec<&str> = manifest
        .files
        .iter()
        .map(|file| file.name.as_str())
        .collect();
    if listed != PAYLOAD_FILE_NAMES {
        return Err(PayloadError::Malformed(format!(
            "payload manifest lists {:?}, expected {:?}",
            listed, PAYLOAD_FILE_NAMES
        )));
    }
    for file in &manifest.files {
        let entry = entries
            .iter()
            .find(|entry| entry.name == file.name)
            .ok_or_else(|| PayloadError::Malformed(format!("payload is missing {}", file.name)))?;
        if entry.data.len() as u64 != file.size || sha256_hex(&entry.data) != file.sha256 {
            return Err(PayloadError::Corrupt(format!(
                "{}: manifest metadata does not match payload entry",
                file.name
            )));
        }
    }
    Ok(EmbeddedPayload {
        manifest,
        files: entries,
    })
}

impl PayloadError {
    /// User-facing explanation with a stable recovery suggestion.
    pub fn guidance(&self) -> &'static str {
        match self {
            Self::Empty => "该安装包构建时未包含发布文件，请从官方发布页重新下载完整的安装包。",
            Self::Malformed(_) | Self::Corrupt(_) | Self::VersionMismatch { .. } => {
                "安装包内嵌的发布文件已损坏或版本不匹配，请重新下载安装包；未对系统做任何更改。"
            }
        }
    }
}
