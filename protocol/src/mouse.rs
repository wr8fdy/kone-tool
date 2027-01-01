//! What every mouse can do, whichever protocol it speaks.

use std::fmt;

use anyhow::{Result, bail};

use crate::hid::DeviceInfo;

/// What is read and written as one piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Block {
    Buttons,
    /// Sensor and lights.
    Settings,
    /// One byte, for the whole mouse; the profile makes no difference.
    LiftOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// The active one, counted from 0.
    pub profile: u8,
    pub enabled: u8,
    /// In percent.
    pub battery: Option<u8>,
}

/// The receiver is there, but no mouse is connected to it.
#[derive(Debug)]
pub struct Asleep;

impl fmt::Display for Asleep {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(
            "the receiver can't reach the mouse; it may be asleep, switched off or too far away. \
             Move it and try again",
        )
    }
}

impl std::error::Error for Asleep {}

/// Gets the part that is done, up to 1. Mice that are quick don't call it.
pub type Progress<'a> = &'a mut dyn FnMut(f32);

/// An open mouse. Profiles and slots are counted from 0.
///
/// Whatever is written is checked first, so that no record of another mouse or
/// place gets through. Blocks are also read back, and the previous data is
/// written again if anything went wrong.
pub trait Mouse {
    fn state(&mut self) -> Result<State>;

    /// Returns false if that profile was active already.
    fn set_profile(&mut self, profile: u8) -> Result<bool>;

    fn read_block(&mut self, block: Block, profile: u8) -> Result<Vec<u8>>;

    fn write_block(&mut self, block: Block, profile: u8, new: &[u8]) -> Result<()>;

    /// The macro of this slot, or `None` if it is empty. Unless
    /// `Spec::tells_macros`, it is the one that was started last, from any slot.
    fn read_macro(&mut self, profile: u8, slot: u8, progress: Progress) -> Result<Option<Vec<u8>>>;

    /// Whether `read_macro` would return this one. Can be much quicker.
    fn has_macro(&mut self, profile: u8, slot: u8, known: &[u8]) -> Result<bool> {
        let held = self.read_macro(profile, slot, &mut |_| {})?;
        Ok(held.as_deref() == Some(known))
    }

    /// Everything else that can be read, as it is, for backups: by name, each
    /// with its data or why it couldn't be read.
    fn values(&mut self) -> Vec<(String, Result<Vec<u8>>)> {
        Vec::new()
    }

    /// Puts it in the slot that it names. Only if `Spec::tells_macros`, it is
    /// known to be there afterwards.
    fn write_macro(&mut self, data: &[u8], progress: Progress) -> Result<()>;

    /// The macro that was started last, if the mouse only tells that one.
    fn last_macro(&mut self, _: Progress) -> Result<Vec<u8>> {
        bail!("this mouse tells its macros by their buttons")
    }
}

/// Nothing else can use the mouse until it is dropped.
pub fn open(device: &DeviceInfo) -> Result<Box<dyn Mouse>> {
    (device.model.spec().open)(device)
}
