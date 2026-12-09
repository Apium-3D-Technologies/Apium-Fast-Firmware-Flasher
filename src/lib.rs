pub mod access;
pub mod aliases;
pub mod boards;
pub mod checksum;
pub mod cli;
pub mod detection;
pub mod devices;
pub mod firmware;
pub mod flash;
pub mod katapult;
pub mod manpages;
pub mod release_manifest;
mod setup;
pub mod tui;
mod update;
mod usb_name;

pub const NAME: &str = env!("CARGO_PKG_NAME");
pub const DISPLAY_NAME: &str = "FFF";
pub const DESCRIPTION: &str = env!("CARGO_PKG_DESCRIPTION");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod controllers;
pub mod diagnostics;
pub mod monitor;
