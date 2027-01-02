#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
use luma_core::{
    clock, lyric_clock, order, progressive, qm_catalog, qq, qq_refresh, qq_share, qrc, resume,
    timer, ttml,
};
mod app;
mod artwork;
mod audio;
mod colors;
#[cfg(test)]
mod daily_playback_tests;
mod design;
#[cfg(test)]
mod device_test;
mod dxvisuals;
mod framecheck;
mod glass;
mod glass_gpu;
mod json_export;
mod karaoke;
mod library;
mod lyric_drop;
#[cfg(windows)]
mod lyric_layer;
mod lyric_overlay;
mod lyric_sources;
mod lyric_store;
mod pacing;
mod playlist;
mod provider;
mod qq_catalog_port;
mod qq_cover;
mod qq_discovery;
mod qq_feed;
#[cfg(windows)]
mod qq_grant;
mod qq_lineup;
mod qq_local_words;
mod qq_native;
mod qq_phone_stream;
mod qq_report;
mod qq_stream;
mod qq_text_import;
mod qqmeta;
mod qqview;
mod reactive;
mod redraw_stats;
mod relocate;
mod scenes;
mod source_key;
mod sources;
mod system_media;
mod transcode;
mod update;
mod vinyl;
mod visuals;
mod water;
mod year;

fn main() -> eframe::Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|s| s == "--import") && args.len() > 2 {
        let mut lib = library::Library::load();
        let tracks = library::scan(playlist::expand(
            args[2..].iter().map(std::path::PathBuf::from).collect(),
        ));
        let n = lib.merge(tracks);
        if n > 0 && lib.save().is_err() {
            std::process::exit(2)
        }
        return Ok(());
    }
    if args.get(1).is_some_and(|s| s == "--catalog-stdio") {
        qq_catalog_port::init();
    }
    let gl = args.iter().any(|arg| arg == "--gl") || !cfg!(target_os = "windows");
    let mut wgpu_options = egui_wgpu::WgpuConfiguration {
        present_mode: egui_wgpu::wgpu::PresentMode::Fifo,
        desired_maximum_frame_latency: Some(2),
        ..Default::default()
    };
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut wgpu_options.wgpu_setup {
        setup.instance_descriptor.backends = egui_wgpu::wgpu::Backends::DX12;
    }
    let diagnostic = args.iter().any(|s| s == "--snapshot");
    let desired = if diagnostic && args.iter().any(|s| s == "--compact") {
        [884., 600.]
    } else {
        WINDOW_SIZE
    };
    #[cfg(windows)]
    let work = work_area();
    #[cfg(not(windows))]
    let work: Option<[f32; 2]> = None;
    let (size, minimum) = fit_window(desired, WINDOW_MIN, work);
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size(size)
        .with_min_inner_size(minimum)
        .with_transparent(false)
        .with_decorations(false);
    if diagnostic && args.iter().any(|s| s == "--sample-window") {
        viewport = viewport.with_always_on_top();
    } else if diagnostic {
        viewport = viewport.with_active(false);
    }
    let options = eframe::NativeOptions {
        renderer: if gl {
            eframe::Renderer::Glow
        } else {
            eframe::Renderer::Wgpu
        },
        wgpu_options,
        vsync: true,
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "Luma Music",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc)))),
    );
    // Recreate the native event loop in a fresh process on unsupported adapters.
    if !gl
        && matches!(result, Err(eframe::Error::Wgpu(_)))
        && !args.iter().any(|s| s == "--snapshot")
        && let Ok(exe) = std::env::current_exe()
        && std::process::Command::new(exe)
            .args(args.iter().skip(1))
            .arg("--gl")
            .spawn()
            .is_ok()
    {
        return Ok(());
    }
    result
}

/// Design dimensions of the window and its floor, in logical points.
const WINDOW_SIZE: [f32; 2] = [1230., 790.];
const WINDOW_MIN: [f32; 2] = [884., 600.];

/// Fit the initial window and its minimum size into the usable work area. A
/// compact display (for example 1366x768 at 150%) has less room than the design
/// floor; clamping keeps the header, title-bar actions, dock and every page
/// control on screen instead of letting the window spill past the taskbar.
fn fit_window(desired: [f32; 2], min: [f32; 2], work: Option<[f32; 2]>) -> ([f32; 2], [f32; 2]) {
    let Some(work) = work.filter(|work| work[0] >= 1. && work[1] >= 1.) else {
        return (desired, min);
    };
    let min = [min[0].min(work[0]), min[1].min(work[1])];
    let desired = [
        desired[0].clamp(min[0], work[0]),
        desired[1].clamp(min[1], work[1]),
    ];
    (desired, min)
}

/// Primary display work area in logical points, matching the units egui sizes
/// the viewport in. A DPI-unaware process receives virtualized pixels, which
/// already equal points; a DPI-aware host divides by its scale factor.
#[cfg(windows)]
fn work_area() -> Option<[f32; 2]> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, LOGPIXELSX, ReleaseDC};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};
    let mut area = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `area` is a live RECT that receives the work area; no callback
    // runs and the null window handle asks for the screen DC.
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    if ok == 0 {
        return None;
    }
    let width = area.right - area.left;
    let height = area.bottom - area.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    // SAFETY: the screen DC is released before returning; a null handle means
    // the call failed and the default 96 DPI (scale 1) applies.
    let dpi = unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            96
        } else {
            let value = GetDeviceCaps(dc, LOGPIXELSX as i32);
            ReleaseDC(std::ptr::null_mut(), dc);
            value
        }
    };
    let scale = if dpi > 0 { dpi as f32 / 96. } else { 1. };
    Some([width as f32 / scale, height as f32 / scale])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_fits_compact_work_areas_and_keeps_design_size_when_room_allows() {
        assert_eq!(
            fit_window([1230., 790.], [884., 600.], Some([2560., 1400.])),
            ([1230., 790.], [884., 600.])
        );
        assert_eq!(
            fit_window([1230., 790.], [884., 600.], Some([911., 512.])),
            ([911., 512.], [884., 512.])
        );
        assert_eq!(
            fit_window([1230., 790.], [884., 600.], Some([700., 400.])),
            ([700., 400.], [700., 400.])
        );
        assert_eq!(
            fit_window([1230., 790.], [884., 600.], None),
            ([1230., 790.], [884., 600.])
        );
        assert_eq!(
            fit_window([1230., 790.], [884., 600.], Some([0., 0.])),
            ([1230., 790.], [884., 600.])
        );
    }
}
