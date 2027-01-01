//! Container readers. Byte ranges point into the caller's original input.

mod boxes;
mod fragments;
pub mod mp4;
mod sample_table;

pub(crate) use boxes::protected_type;

/// Optional codec configuration extensions share the regular MP4 box syntax.
pub(crate) fn validate_extensions(data: &[u8]) -> Result<(), crate::CodecError> {
    boxes::Cursor {
        bytes: data,
        offset: 0,
    }
    .children()
    .map(|_| ())
}

#[cfg(test)]
mod tests;
