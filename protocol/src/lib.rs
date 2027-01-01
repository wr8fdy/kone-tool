//! Finds ROCCAT Kone mice and their charging dock on Linux, and speaks their
//! protocols. Keeps no files and knows nothing about windows.

use anyhow::{Result, ensure};

pub mod actions;
pub mod air;
pub mod decode;
pub mod dock;
pub mod hid;
pub mod model;
pub mod mouse;
#[cfg(any(test, feature = "samples"))]
pub mod samples;
pub mod settings;
pub mod ultra;

/// All known mice have as many.
pub const PROFILES: u8 = 5;
/// Also the same for all of them.
pub const MACRO_LEN: usize = 1043;

/// Returns a copy of a button table with one entry replaced.
pub fn with_button(table: &[u8], slot: u8, record: [u8; 4]) -> Vec<u8> {
    let mut new = table.to_vec();
    let at = 3 + 4 * usize::from(slot);
    new[at..at + 4].copy_from_slice(&record);
    set_checksum(&mut new);
    new
}

pub fn set_checksum(data: &mut [u8]) {
    let end = data.len() - 2;
    let sum = data[..end]
        .iter()
        .fold(0u16, |s, &b| s.wrapping_add(b.into()));
    data[end..].copy_from_slice(&sum.to_le_bytes());
}

/// Checks the header and the checksum of settings or a button table.
pub fn check_block(data: &[u8], marker: u8, profile: u8) -> Result<()> {
    ensure!(
        data[..3] == [marker, data.len() as u8, profile],
        "unexpected header {:02x?}",
        &data[..3]
    );
    ensure!(checksum_ok(data), "bad checksum");
    Ok(())
}

/// The last two bytes are the little-endian sum of all the others.
pub fn checksum_ok(data: &[u8]) -> bool {
    let Some((body, sum)) = data.split_last_chunk::<2>() else {
        return false;
    };
    let actual = body.iter().fold(0u16, |s, &b| s.wrapping_add(b.into()));
    actual == u16::from_le_bytes(*sum)
}
