#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
compile_error!("Starter requires macOS on Apple Silicon (arm64).");

pub mod catalog;
pub mod clipboard;
pub mod config;
pub mod history;
pub mod hotkeys;
pub mod monitor;
pub mod opening;
pub mod organizer;
pub mod ports;
pub mod proxy;
pub mod reminders;
pub mod search;
pub mod software_updates;
pub mod startup;
pub mod system_commands;
pub mod task_terminal;
pub mod uninstall;
pub mod updates;
pub mod version;
pub mod wallpaper;
