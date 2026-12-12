#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod appearance;
mod audio;
mod catalog;
mod editor;
mod explore;
mod icons;
mod layout;
mod native_drag;
mod projects;
mod recognition;
mod shortcuts;
mod similar;
mod timeline;

use std::path::PathBuf;

use clap::Parser;
use eframe::egui;

#[derive(Parser)]
#[command(version, about = "Vasilka sample library and audition workbench")]
struct Args {
    #[arg(long, value_name = "SQLITE")]
    catalog: Option<PathBuf>,
}

fn main() -> eframe::Result {
    let args = Args::parse();
    let path = vasilka_catalog::Catalog::app_path(args.catalog);
    eframe::run_native(
        "Vasilka",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_icon(icons::window_icon())
                .with_inner_size([1360.0, 720.0])
                .with_clamp_size_to_monitor_size(true)
                .with_min_inner_size([960.0, 660.0])
                .with_drag_and_drop(true),
            ..Default::default()
        },
        Box::new(move |cc| Ok(Box::new(app::App::new(path, &cc.egui_ctx)))),
    )
}
