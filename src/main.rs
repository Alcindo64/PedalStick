// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod device;
mod joystick;
mod output;
mod platform;
mod tray;

use eframe::egui;
use std::sync::Arc;

fn main() -> eframe::Result {
    platform::install_panic_log();
    // Two runners would send every pedal press twice.
    if !platform::acquire_single_instance() {
        platform::activate_existing_instance();
        return Ok(());
    }
    let start_minimized = std::env::args().any(|a| a == platform::MINIMIZED_ARG);
    // Versions before the rename to PedalStick used other folder and registry names.
    let _ = config::Config::migrate_old_location();
    platform::migrate_old_autostart();

    let (config, load_error) = match config::Config::load() {
        Ok(c) => (c, None),
        Err(e) => (config::Config::default(), Some(e)),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(platform::WINDOW_TITLE)
            .with_inner_size([760.0, 560.0])
            .with_min_inner_size([520.0, 360.0])
            .with_icon(Arc::new(egui::IconData { rgba: platform::icon_rgba(64, true), width: 64, height: 64 })),
        ..Default::default()
    };
    let result = eframe::run_native(
        platform::WINDOW_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(app::FootswitchApp::new(cc, config, load_error, start_minimized)))),
    );
    tray::remove();
    result
}
