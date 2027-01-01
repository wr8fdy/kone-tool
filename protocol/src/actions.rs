//! What a button can do: the names of the mouse's action codes.
//!
//! Codes come from the macOS project's catalog. A record holds two parameter
//! bytes, then the code (little endian).

use crate::decode::{key_code, key_name, record};
use crate::hid::Model;

pub type Record = [u8; 4];

pub const OFF: Record = [0; 4];
// These run the macro in the button's own slot. The first two are named after
// what they do on the Air; see `Spec::macro_toggle`.
/// Press once to start, again to stop.
pub const MACRO_TOGGLE: Record = [0, 1, 0x02, 0x07];
/// Runs for as long as the button is held.
pub const MACRO_HOLD: Record = [0, 1, 0x01, 0x07];
pub const MACRO_ONCE: Record = [0, 1, 0x00, 0x07];
const LEFT_CLICK: u16 = 0x0101;
const SHORTCUT: u8 = 0x06;

const MOUSE: [(&str, u16); 11] = [
    ("Left click", LEFT_CLICK),
    ("Right click", 0x0102),
    ("Middle click", 0x0103),
    ("Double click", 0x0104),
    ("Forward", 0x0105),
    ("Back", 0x0106),
    ("Scroll left", 0x0107),
    ("Scroll right", 0x0108),
    ("Scroll up", 0x0109),
    ("Scroll down", 0x010a),
    ("Easy-Shift", 0x0a01),
];
const DEVICE: [(&str, u16); 11] = [
    ("Next DPI stage", 0x0201),
    ("DPI up", 0x0202),
    ("DPI down", 0x0203),
    ("Cycle profiles", 0x0801),
    ("Next profile", 0x0802),
    ("Previous profile", 0x0803),
    ("Profile 1", 0x0804),
    ("Profile 2", 0x0805),
    ("Profile 3", 0x0806),
    ("Profile 4", 0x0807),
    ("Profile 5", 0x0808),
];
const MEDIA: [(&str, u16); 7] = [
    ("Volume up", 0x0307),
    ("Volume down", 0x0308),
    ("Mute", 0x0306),
    ("Play or pause", 0x0304),
    ("Next track", 0x0303),
    ("Previous track", 0x0302),
    ("Stop", 0x0305),
];
/// Named, but not offered: seen on a real mouse, or easy to mistake.
const OTHER: [(&str, u16); 4] = [
    ("Brighter lighting", 0x0809),
    ("Dimmer lighting", 0x080a),
    ("Game mode", 0x080b),
    ("Lighting on or off", 0x08a2),
];
const KEYS: [&str; 23] = [
    "Insert",
    "Delete",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Enter",
    "Esc",
    "Tab",
    "Space",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "PrintScreen",
];
const CTRL_KEYS: [&str; 7] = ["C", "V", "X", "Z", "Y", "A", "S"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Mouse,
    Key,
    Media,
    Device,
    Macro,
    Off,
}

impl Group {
    pub const ALL: [Self; 6] = [
        Self::Mouse,
        Self::Key,
        Self::Media,
        Self::Device,
        Self::Macro,
        Self::Off,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Mouse => "Mouse",
            Self::Key => "Key",
            Self::Media => "Media",
            Self::Device => "DPI and profile",
            Self::Macro => "Macro",
            Self::Off => "Off",
        }
    }

    /// The group an action is offered in.
    pub fn of(r: Record) -> Self {
        Self::ALL
            .into_iter()
            .find(|g| g.choices().contains(&r))
            .unwrap_or(match r[3] {
                SHORTCUT => Self::Key,
                0x07 => Self::Macro,
                0x02 | 0x08 => Self::Device,
                0x03 => Self::Media,
                _ => Self::Mouse,
            })
    }

    /// What is offered for this mouse: only what works on it. With
    /// `Spec::play_in_macro` the one for macros stands for all of them.
    pub fn choices_for(self, model: Model) -> Vec<Record> {
        let spec = model.spec();
        if self == Self::Macro && spec.play_in_macro {
            return vec![MACRO_ONCE];
        }
        let mut choices = self.choices();
        if !spec.media_keys {
            choices.retain(|r| !matches!(r, [_, _, 0x01..=0x06, 0x03]));
        }
        choices
    }

    pub fn choices(self) -> Vec<Record> {
        let plain = |list: &[(&str, u16)]| list.iter().map(|a| plain(a.1)).collect();
        match self {
            Self::Mouse => plain(&MOUSE),
            Self::Device => plain(&DEVICE),
            Self::Media => plain(&MEDIA),
            // Playing once also needs a macro that was written not to loop.
            Self::Macro => vec![MACRO_TOGGLE, MACRO_HOLD],
            Self::Off => vec![OFF],
            Self::Key => {
                let keys = KEYS.iter().map(|k| (k, 0));
                let ctrl = CTRL_KEYS.iter().map(|k| (k, 1));
                keys.chain(ctrl)
                    .filter_map(|(k, modifiers)| Some([0, key_code(k)?, modifiers, SHORTCUT]))
                    .collect()
            }
        }
    }
}

fn plain(code: u16) -> Record {
    let [low, high] = code.to_le_bytes();
    [0, 0, low, high]
}

pub fn describe(r: Record) -> String {
    let code = u16::from_le_bytes([r[2], r[3]]);
    match code {
        0 => return "Off".into(),
        0x0700 => return "Macro, once".into(),
        0x0701 => return "Macro while held".into(),
        0x0702 => return "Macro, start and stop".into(),
        0x0600..=0x060f => {
            // Same order as the modifier bits of a USB keyboard.
            let held = ["Ctrl", "Shift", "Alt", "Super"];
            let held = (0..4).filter(|b| r[2] >> b & 1 == 1).map(|b| held[b]);
            let key = key_name(r[1]);
            return held.chain([key.as_str()]).collect::<Vec<_>>().join("+");
        }
        _ => {}
    }
    [&MOUSE[..], &DEVICE, &MEDIA, &OTHER]
        .into_iter()
        .flatten()
        .find(|a| a.1 == code)
        .map_or_else(|| format!("Other ({code:04X})"), |a| a.0.into())
}

/// Without it the profile would be hard to use, or to repair.
pub fn has_left_click(buttons: &[u8]) -> bool {
    // A header of 3 bytes, two layers of 4-byte records, and a checksum.
    let inputs = (buttons.len().saturating_sub(5) / 8) as u8;
    (0..inputs).any(|slot| record(buttons, slot)[2..] == LEFT_CLICK.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_what_a_real_mouse_holds() {
        for (r, name) in [
            ([0, 0, 0x01, 0x01], "Left click"),
            ([0, 0, 0x07, 0x03], "Volume up"),
            ([0, 0, 0x01, 0x0a], "Easy-Shift"),
            ([0, 0x4b, 0x00, 0x06], "PageUp"),
            ([0, 0x06, 0x01, 0x06], "Ctrl+C"),
            ([0, 0x49, 0x00, 0x06], "Insert"),
            (MACRO_TOGGLE, "Macro, start and stop"),
            (MACRO_HOLD, "Macro while held"),
            (MACRO_ONCE, "Macro, once"),
            ([0, 0, 0x0b, 0x08], "Game mode"),
            ([0, 0, 0x34, 0x12], "Other (1234)"),
        ] {
            assert_eq!(describe(r), name);
        }
    }

    #[test]
    fn every_choice_is_named_once_and_found_again() {
        let mut names = Vec::new();
        for group in Group::ALL {
            for r in group.choices() {
                assert_eq!(Group::of(r), group, "{r:02x?}");
                names.push(describe(r));
            }
        }
        assert_eq!(Group::Key.choices().len(), KEYS.len() + CTRL_KEYS.len());
        let total = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), total);
        assert!(
            !names
                .iter()
                .any(|n| n.starts_with("Other") || n.starts_with("key "))
        );
    }

    #[test]
    fn offers_the_ultra_only_what_should_work() {
        assert_eq!(Group::Macro.choices_for(Model::Ultra), [MACRO_ONCE]);
        let media = Group::Media.choices_for(Model::Ultra);
        let names: Vec<_> = media.into_iter().map(describe).collect();
        assert_eq!(names, ["Volume up", "Volume down"]);
        for group in Group::ALL {
            assert_eq!(group.choices_for(Model::Air), group.choices());
        }
        let same = [Group::Mouse, Group::Key, Group::Device, Group::Off];
        assert!(
            same.iter()
                .all(|g| g.choices_for(Model::Ultra) == g.choices())
        );
    }

    #[test]
    fn left_click_must_be_on_the_normal_layer() {
        let mut table = vec![0; 125];
        assert!(!has_left_click(&table));
        table[3 + 4 * 15 + 2..][..2].copy_from_slice(&[1, 1]);
        assert!(!has_left_click(&table));
        table[3 + 4 * 6 + 2..][..2].copy_from_slice(&[1, 1]);
        assert!(has_left_click(&table));
        // The Ultra's other layer starts at 9.
        let mut table = vec![0; crate::ultra::BUTTONS_LEN];
        table[3 + 4 * 9 + 2..][..2].copy_from_slice(&[1, 1]);
        assert!(!has_left_click(&table));
    }
}
