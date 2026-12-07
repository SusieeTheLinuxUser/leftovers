//! The tray app's testable parts: the logic ported from the Plasma widget's JS, its config file,
//! the Settings window's working copy, and (Windows) Start with Windows.

#[cfg(windows)]
pub mod autostart;
pub mod config;
pub mod logic;
pub mod settings;
