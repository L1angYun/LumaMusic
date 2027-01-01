use std::{borrow::Cow, fmt, io};

#[derive(Debug)]
pub enum CodecError {
    UnsupportedFormat,
    EncryptedStream,
    NeedCompleteStream,
    NeedMoreData,
    InvalidSync,
    InvalidData(&'static str),
    ChecksumMismatch,
    UnsupportedFeature(Cow<'static, str>),
    SeekFailed(&'static str),
    Io(io::Error),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedFormat => f.write_str("unsupported format"),
            Self::EncryptedStream => f.write_str("encrypted stream (CENC/DRM)"),
            Self::NeedCompleteStream => f.write_str("complete stream required"),
            Self::NeedMoreData => f.write_str("truncated bitstream"),
            Self::InvalidSync => f.write_str("invalid sync word"),
            Self::InvalidData(detail) => write!(f, "invalid data: {detail}"),
            Self::ChecksumMismatch => f.write_str("CRC mismatch"),
            Self::UnsupportedFeature(detail) => write!(f, "unsupported feature: {detail}"),
            Self::SeekFailed(detail) => write!(f, "seek failed: {detail}"),
            Self::Io(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for CodecError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for CodecError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}
