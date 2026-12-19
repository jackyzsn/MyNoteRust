#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cloud;
mod config;
mod crypto;
mod db;
mod i18n;
mod models;
mod password;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([460.0, 780.0])
            .with_min_inner_size([360.0, 560.0])
            .with_title("MyNote"),
        ..Default::default()
    };

    eframe::run_native(
        "MyNote",
        options,
        Box::new(|cc| Ok(Box::new(app::MyNoteApp::new(cc)))),
    )
}
