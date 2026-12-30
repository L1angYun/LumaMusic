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
mod json_export;
mod karaoke;
mod library;
mod lyric_drop;
mod lyric_overlay;
mod lyric_sources;
mod lyric_store;
mod pacing;
mod playlist;
mod provider;
mod qq_assistant;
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
    let size = if diagnostic && args.iter().any(|s| s == "--compact") {
        [884., 600.]
    } else {
        [1230., 790.]
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size(size)
        .with_min_inner_size([884., 600.])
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
