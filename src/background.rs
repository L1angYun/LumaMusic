//! Custom full-window background image.
//!
//! The picture is decoded and uploaded once, then painted under the desktop
//! chrome with a scrim that keeps text readable. Its path is persisted in
//! `library.json`; when no picture is chosen (or the file can no longer be
//! read) the app falls back to the solid `BASE` surface.
use egui::{Context, TextureHandle, TextureOptions, Ui};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Longest side of the decoded background. Larger pictures are resampled once
/// at load time so the GPU upload and the software backdrop copy stay bounded.
const MAX_SIDE: u32 = 2048;

static NEXT_BACKGROUND_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Background {
    id: u64,
    path: PathBuf,
    texture: TextureHandle,
}

impl Background {
    pub(crate) fn load(ctx: &Context, path: &Path) -> Result<Self, String> {
        let image = decode(path)?;
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            image.as_raw(),
        );
        let texture =
            crate::design::texture_image(ctx, "luma-background", color, TextureOptions::LINEAR);
        Ok(Self {
            id: NEXT_BACKGROUND_ID.fetch_add(1, Ordering::Relaxed),
            path: path.to_path_buf(),
            texture,
        })
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// Cover-fit the picture into `rect` with a centred crop.
    pub(crate) fn paint(&self, ui: &Ui, rect: egui::Rect) {
        crate::design::image_rect(ui, rect, &self.texture, 0., 0.5);
    }
}

fn decode(path: &Path) -> Result<image::RgbaImage, String> {
    let image = image::open(path).map_err(|err| format!("无法读取背景图片：{err}"))?;
    let image = image.to_rgba8();
    let (width, height) = image.dimensions();
    if width <= MAX_SIDE && height <= MAX_SIDE {
        return Ok(image);
    }
    let scale = MAX_SIDE as f32 / width.max(height) as f32;
    let target = (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    );
    Ok(image::imageops::resize(
        &image,
        target.0,
        target.1,
        image::imageops::FilterType::CatmullRom,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_images_are_capped_on_their_longest_side() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.png");
        image::RgbaImage::from_pixel(2049, 1, image::Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();
        let image = decode(&path).unwrap();
        assert_eq!(image.dimensions(), (2048, 1));
    }

    #[test]
    fn unreadable_images_return_a_readable_error() {
        let dir = tempfile::tempdir().unwrap();
        let message = decode(&dir.path().join("missing.png")).unwrap_err();
        assert!(
            message.starts_with("无法读取背景图片："),
            "unexpected error: {message}"
        );
    }
}
