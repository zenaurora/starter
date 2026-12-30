#[cfg(not(target_os = "macos"))]
compile_error!("Starter is available for macOS only.");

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
    if starter::proxy::run_helper() || starter::updates::run_helper() {
        return;
    }
    desktop::run(
        "dev.starter.launcher",
        ui::Launcher::new,
        starter::updates::acknowledge_startup,
    );
}
