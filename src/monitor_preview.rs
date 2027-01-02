//! Standalone preview. Keeping the target beside main.rs lets Rust resolve
//! exactly the same nested modules without copying any settings or UI code.
#![allow(dead_code, reason = "The isolated preview has no production workers")]

mod appearance;
mod desktop;
mod icons;
mod platform;
mod settings;
mod ui;
#[cfg(test)]
mod ui_test;
mod worker;

fn main() {
    if starter::updates::run_helper() {
        return;
    }
    desktop::run(
        "dev.starter.monitor-preview",
        ui::Launcher::monitor_preview,
        || {},
    );
}
