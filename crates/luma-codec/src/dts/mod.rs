//! DTS Core, DTS-HD asset navigation and channel-based DTS-UHD Profile 2.

mod ace;
mod ace_bits;
mod ace_header;
mod alloc;
mod bands;
mod core;
mod core_fixed;
mod core_layout;
mod core_lfe;
mod core_tables;
mod decoder;
mod dmix;
pub mod dsi;
mod exss;
mod huffman;
mod lfe;
mod lts;
mod norm;
mod qmf;
pub mod sync;
mod transform;
mod uhd;
mod vq;
mod x96;
mod xbr;
mod xll;
mod xll_entropy;
mod xll_predict;
mod xxch;
pub use core::DtsCoreDecoder;
pub use decoder::DtsUhdDecoder;
pub use xll::DtsXllDecoder;

pub(crate) struct Playback {
    pub decoder: Box<dyn crate::AudioDecoder>,
    pub source_channels: u16,
    pub frame_samples: u32,
}

/// Select once for the stream. An unsupported MA format must not be
/// advertised as lossless while silently decoding its compatible layer.
pub(crate) fn playback(
    packet: &[u8],
    config: crate::DecodeConfig,
) -> Result<Playback, crate::CodecError> {
    let au = exss::AccessUnit::read(packet, config)?;
    if au.asset.as_ref().is_some_and(|asset| asset.xll.is_some()) {
        let xll = DtsXllDecoder::from_unit(&au, config)?;
        return Ok(Playback {
            source_channels: xll.source_channels(),
            frame_samples: xll.frame_samples(),
            decoder: Box::new(xll),
        });
    }
    let core = DtsCoreDecoder::new(packet, config)?;
    Ok(Playback {
        source_channels: core.source_channels(),
        frame_samples: core.frame_samples(),
        decoder: Box::new(core),
    })
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod xll_multiband_tests;
#[cfg(test)]
mod xll_tests;
