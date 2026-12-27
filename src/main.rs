#![cfg_attr(not(test), windows_subsystem = "windows")]
mod app;
mod artwork;
mod audio;
mod clock;
mod colors;
mod design;
#[cfg(test)]
mod device_test;
mod karaoke;
mod library;
mod order;
mod playlist;
mod provider;
mod qq;
mod qqmeta;
mod qqview;
mod qrc;
mod report;
mod resume;
mod sources;
mod timer;
mod transcode;
mod ttml;
mod visuals;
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
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1230., 790.])
            .with_min_inner_size([884., 600.])
            .with_decorations(false),
        ..Default::default()
    };
    eframe::run_native(
        "Luma Music",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc)))),
    )
}
