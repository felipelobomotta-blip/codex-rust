#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod icons;
mod markdown;
mod ui_native;

use codex_rust::{bench, platform};
use eframe::egui;
use std::fs;
use ui_native::CodexNativeApp;

fn make_app_icon() -> egui::IconData {
    let (rgba, width, height) = platform::make_neutral_icon_rgba();
    egui::IconData {
        rgba,
        width,
        height,
    }
}

fn main() -> eframe::Result<()> {
    platform::install_panic_hook();
    platform::prune_old_cache_async(std::time::Duration::from_secs(7 * 86_400));

    // Reproducible CLI benchmark: `codex-rust.exe --bench [output.md] [--show-titles]`
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--bench") {
        let show_titles = args.iter().any(|a| a == "--show-titles");
        let out_path = args
            .iter()
            .position(|a| a == "--bench")
            .and_then(|i| args.get(i + 1))
            .filter(|s| !s.starts_with("--"))
            .map(|s| s.as_str())
            .unwrap_or("BENCHMARK-OUTPUT.md");
        if let Err(e) = bench::run_benchmark(out_path, show_titles) {
            let err_msg = format!("BENCHMARK ERROR: {:#}\n", e);
            let _ = fs::write(out_path, &err_msg);
            eprintln!("{}", err_msg);
            std::process::exit(1);
        }
        return Ok(());
    }

    #[cfg(feature = "self-test")]
    let self_test_dir = args
        .iter()
        .position(|a| a == "--self-test")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from);

    #[cfg(not(feature = "self-test"))]
    let self_test_dir: Option<std::path::PathBuf> = None;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Codex Rust")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([820.0, 560.0])
            .with_icon(make_app_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "Codex Rust",
        options,
        Box::new(move |cc| Ok(Box::new(CodexNativeApp::new(cc, self_test_dir)))),
    )
}
