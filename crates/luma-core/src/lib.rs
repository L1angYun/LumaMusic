//! Shared music logic. No window, physical output device, service credentials,
//! or host-specific storage directory is required to use these modules.
//! All clocks use seconds for playback positions and milliseconds for offsets.
#![forbid(unsafe_code)]

pub mod clock;
pub mod library;
pub mod lyric_clock;
pub mod lyrics;
#[cfg(test)]
mod matching_corpus;
pub mod order;
pub mod progressive;
pub mod qm_catalog;
pub mod qq;
pub mod qq_refresh;
pub mod qq_share;
pub mod qrc;
pub mod resume;
pub mod timer;
pub mod ttml;
