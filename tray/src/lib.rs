//! The tray app's testable parts: the logic ported from the Plasma widget's JS, its config file,
//! the Settings window's working copy, "Check for updates…", and (Windows) Start with Windows
//! and a few Win32 calls.

#[cfg(windows)]
pub mod autostart;
pub mod config;
pub mod logic;
pub mod settings;
pub mod update;
#[cfg(windows)]
pub mod win;
