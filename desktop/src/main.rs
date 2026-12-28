#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod trash;
mod worktrees;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "Dust",
        options,
        Box::new(|cc| Ok(Box::new(app::DesktopApp::new(cc)))),
    )
}
