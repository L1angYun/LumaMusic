//! Opaque key used by history and manually selected versions.
use crate::provider::Song;
use luma_core::library::ServerBinding;
use ring::digest::{Context as Digest, SHA256};
pub(crate) fn recording(server: &str, id: &str) -> String {
    let mut ctx = Digest::new(&SHA256);
    for part in ["luma:opensubsonic:v1", server, id] {
        ctx.update(&(part.len() as u64).to_be_bytes());
        ctx.update(part.as_bytes());
    }
    let hash = ctx.finish();
    hash.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn binding(server_id: &str, song: &Song) -> Option<ServerBinding> {
    if server_id.is_empty()
        || song.id.trim().is_empty()
        || !(0.0..=86400.0).contains(&song.duration)
    {
        return None;
    }
    let entry = ServerBinding {
        key: recording(server_id, &song.id),
        title: song.title.trim().to_owned(),
        artist: song.artist.trim().to_owned(),
        album: song.album.trim().to_owned(),
        duration_ms: (f64::from(song.duration) * 1000.).round() as u64,
    };
    entry.is_valid().then_some(entry)
}
