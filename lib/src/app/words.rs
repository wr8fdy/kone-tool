//! Short texts that several pages use.

use crate::decode;
use crate::hid::Model;

pub fn ago(seconds: u64) -> String {
    let (n, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {unit}{s} ago")
}

/// Such as "Thumb T4 in profile 2".
pub fn place(model: Model, profile: u8, slot: u8) -> String {
    let name = decode::slot_name_on(model, slot);
    format!("{name} in profile {}", profile + 1)
}

pub fn time(ms: f64) -> String {
    if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}
