//! Shared by the command-line tool, the panel applet and the settings window.

pub use kone_protocol as protocol;
pub use kone_protocol::{actions, air, decode, dock, hid, model, mouse, settings, ultra};

pub mod app;
#[cfg(feature = "auto")]
pub mod auto;
pub mod backup;
pub mod copy;
pub mod library;
pub mod link;
pub mod names;
pub mod notice;
pub mod script;
pub mod timers;
pub mod whole;
#[cfg(feature = "auto")]
pub mod windows;
