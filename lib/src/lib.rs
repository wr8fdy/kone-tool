//! Shared by the command-line tool, the panel applet and the settings window.

pub mod actions;
pub mod app;
#[cfg(feature = "auto")]
pub mod auto;
pub mod backup;
pub mod copy;
pub mod decode;
pub mod dock;
pub mod hid;
pub mod library;
pub mod link;
pub mod names;
pub mod notice;
pub mod protocol;
pub mod script;
pub mod settings;
pub mod timers;
pub mod ultra;
pub mod whole;
#[cfg(feature = "auto")]
pub mod windows;
