#[cfg(not(target_os = "macos"))]
compile_error!("Starter is available for macOS only.");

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
