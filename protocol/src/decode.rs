//! Turning button and macro records into something readable.

use crate::actions::{MACRO_ONCE, Record};
use crate::hid::Model;
use std::fmt;

use crate::{MACRO_LEN, checksum_ok, set_checksum};

const EVENTS: std::ops::Range<usize> = 81..1041;
/// Bytes for events; the last two stay zero to mark the end.
pub const EVENTS_LEN: usize = EVENTS.end - EVENTS.start;

#[derive(Debug, PartialEq, Eq)]
pub struct Macro {
    /// The mouse replaced the first bytes with its own marker, so the group
    /// name is lost and the checksum can't be verified.
    pub header_lost: bool,
    pub group: String,
    pub name: String,
    pub playback: Playback,
    pub events: Vec<Event>,
    /// Long pause stored after the last event. Some Swarm macros have one.
    pub tail: u16,
}

/// Loop setting stored in the macro itself.
#[derive(Debug, PartialEq, Eq)]
pub enum Playback {
    Repeat(u16),
    WhilePressed,
    /// Until the next press. Only for mice with `Spec::play_in_macro`.
    UntilPressed,
    Unknown(u16, u16),
}

impl fmt::Display for Playback {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Repeat(1) => write!(f, "runs once"),
            Self::Repeat(n) => write!(f, "repeats {n} times"),
            Self::WhilePressed => write!(f, "repeats while pressed"),
            Self::UntilPressed => write!(f, "repeats until pressed again"),
            Self::Unknown(a, b) => write!(f, "unknown loop setting {a}/{b}"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Event {
    /// Time since the previous event.
    pub pause: Pause,
    pub pressed: bool,
    pub key: u8,
}

/// A pause as the mouse stores it: long units, then a short part.
///
/// Swarm writes these as if they were 20 ms and 1 ms, but measured on a real
/// 1e7d:2cb2 (USB release 0051) the mouse counts ticks of 1/512 s:
/// - long part: `20 * (long / 2) - 1` ticks, if there is one
/// - short part: `short / 4` ticks, or 5 if `short` is 1 (2 and 3: assumed)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pause {
    pub long: u16,
    pub short: u8,
}

pub const TICKS_PER_SECOND: u32 = 512;

impl Pause {
    pub fn from_ticks(ticks: u32) -> Option<Self> {
        match ticks {
            0 => None,
            1..=31 => Some(Self {
                long: 0,
                short: 4 * ticks as u8,
            }),
            _ => Some(Self {
                long: u16::try_from(ticks / 20 * 2).ok()?,
                short: 4 * (ticks % 20 + 1) as u8,
            }),
        }
    }

    pub fn ticks(self) -> u32 {
        let long = (20 * u32::from(self.long / 2)).saturating_sub(1);
        let short = if self.short < 4 { 5 } else { self.short / 4 };
        long + u32::from(short)
    }

    pub fn ms(self) -> f64 {
        f64::from(self.ticks()) * 1000.0 / f64::from(TICKS_PER_SECOND)
    }
}

impl Macro {
    pub fn decode(data: &[u8]) -> Result<Self, &'static str> {
        if data.len() != MACRO_LEN {
            return Err("wrong size");
        }
        let header_lost = data[..2] == [0xaa, 0x55];
        if !header_lost {
            if data[..3] != [0x08, 0x13, 0x04] {
                return Err("unknown format");
            }
            if !checksum_ok(data) {
                return Err("bad checksum");
            }
        }
        let word = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]);
        let (events, tail) = events(&data[EVENTS])?;
        Ok(Self {
            header_lost,
            group: text(&data[5..45]),
            name: text(&data[45..77]),
            playback: match (word(77), word(79)) {
                (0, n) => Playback::Repeat(n),
                (1, 0) => Playback::WhilePressed,
                (2, 0) => Playback::UntilPressed,
                (a, b) => Playback::Unknown(a, b),
            },
            events,
            tail,
        })
    }
}

impl Macro {
    /// The pause after the last event.
    pub fn tail_ticks(&self) -> u32 {
        20 * u32::from(self.tail / 2)
    }

    /// Bytes of the macro's memory that the events take.
    pub fn size(&self) -> usize {
        let long = |long| if long > 0 { 4 } else { 0 };
        let events = self.events.iter().map(|e| 2 + long(e.pause.long));
        events.sum::<usize>() + long(self.tail)
    }

    pub fn encode(&self, profile: u8, slot: u8) -> Result<Vec<u8>, String> {
        if self.header_lost {
            return Err("the start of this macro is missing".into());
        }
        let mut data = vec![0; MACRO_LEN];
        data[..5].copy_from_slice(&[0x08, 0x13, 0x04, profile, slot]);
        for (text, field) in [(&self.group, 5..45), (&self.name, 45..77)] {
            if text.len() >= field.len() {
                return Err(format!("{text:?} is too long"));
            }
            data[field][..text.len()].copy_from_slice(text.as_bytes());
        }
        let (mode, count) = match self.playback {
            Playback::Repeat(n) => (0, n),
            Playback::WhilePressed => (1, 0),
            Playback::UntilPressed => (2, 0),
            Playback::Unknown(a, b) => (a, b),
        };
        data[77..79].copy_from_slice(&u16::to_le_bytes(mode));
        data[79..81].copy_from_slice(&u16::to_le_bytes(count));

        let mut stream = Vec::new();
        for e in &self.events {
            if e.pause.long > 0 {
                stream.extend([0, 1]);
                stream.extend(e.pause.long.to_le_bytes());
            }
            if !(1..128).contains(&e.pause.short) {
                return Err(format!("invalid pause {:?}", e.pause));
            }
            let released = if e.pressed { 0 } else { 0x80 };
            stream.extend([e.pause.short | released, e.key]);
        }
        if self.tail > 0 {
            stream.extend([0, 1]);
            stream.extend(self.tail.to_le_bytes());
        }
        debug_assert_eq!(stream.len(), self.size());
        // Two zero bytes must remain to mark the end.
        if stream.is_empty() || stream.len() > EVENTS.len() - 2 {
            return Err(format!(
                "{} bytes of events; 1 to {} fit",
                stream.len(),
                EVENTS.len() - 2
            ));
        }
        data[EVENTS][..stream.len()].copy_from_slice(&stream);
        set_checksum(&mut data);
        Ok(data)
    }
}

fn text(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    // Drop control characters: this is printed to a terminal.
    String::from_utf8_lossy(&field[..end])
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

/// `[state bit | short pause, key]` pairs, with `[0, 1, u16]` for long pauses.
fn events(stream: &[u8]) -> Result<(Vec<Event>, u16), &'static str> {
    let mut out = Vec::new();
    let mut long = 0u16;
    let mut i = 0;
    while i + 1 < stream.len() {
        match (stream[i], stream[i + 1]) {
            (0, 0) => break,
            (0, 1) if long == 0 => {
                let Some(&[lo, hi]) = stream.get(i + 2..i + 4).and_then(|s| s.first_chunk()) else {
                    return Err("truncated pause");
                };
                long = u16::from_le_bytes([lo, hi]);
                i += 4;
            }
            // Scales 2 and 3 are documented for very long pauses, never seen.
            (0, _) => return Err("unknown kind of pause"),
            (state, key) => {
                out.push(Event {
                    pause: Pause {
                        long,
                        short: state & 0x7f,
                    },
                    pressed: state & 0x80 == 0,
                    key,
                });
                long = 0;
                i += 2;
            }
        }
    }
    Ok((out, long))
}

/// How a button starts its macro, or `None` if it isn't assigned to one.
pub fn macro_trigger(buttons: &[u8], slot: u8) -> Option<&'static str> {
    let spec = Model::of_table(buttons.len()).unwrap_or(Model::Air).spec();
    let is = |r: Record| action(buttons, slot) == u16::from_le_bytes([r[2], r[3]]);
    if is(MACRO_ONCE) {
        Some("play once")
    } else if is(spec.macro_hold) {
        Some("while held")
    } else {
        is(spec.macro_toggle).then_some("toggle")
    }
}

fn action(buttons: &[u8], slot: u8) -> u16 {
    let r = record(buttons, slot);
    u16::from_le_bytes([r[2], r[3]])
}

/// The four bytes that say what a button does.
pub fn record(buttons: &[u8], slot: u8) -> [u8; 4] {
    let at = 3 + 4 * usize::from(slot);
    [
        buttons[at],
        buttons[at + 1],
        buttons[at + 2],
        buttons[at + 3],
    ]
}

/// Of the Air.
pub fn slot_name(slot: u8) -> String {
    slot_name_on(Model::Air, slot)
}

pub fn slot_name_on(model: Model, slot: u8) -> String {
    let names = model.spec().inputs;
    let shifted = usize::from(slot) >= names.len();
    let layer = if shifted { " (Easy-Shift held)" } else { "" };
    format!("{}{layer}", names[usize::from(slot) % names.len()])
}

/// HID keyboard usage, or one of the mouse's own codes for clicks.
pub fn key_name(key: u8) -> String {
    const NAMES: [&str; 45] = [
        "Enter",
        "Esc",
        "Backspace",
        "Tab",
        "Space",
        "-",
        "=",
        "[",
        "]",
        "\\",
        "#",
        ";",
        "'",
        "`",
        ",",
        ".",
        "/",
        "CapsLock",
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
        "ScrollLock",
        "Pause",
        "Insert",
        "Home",
        "PageUp",
        "Delete",
        "End",
        "PageDown",
        "Right",
        "Left",
        "Down",
        "Up",
        "NumLock",
        "KP/",
    ];
    const MODIFIERS: [&str; 8] = [
        "LCtrl", "LShift", "LAlt", "LWin", "RCtrl", "RShift", "RAlt", "RWin",
    ];
    match key {
        0x04..=0x1d => char::from(b'A' + key - 0x04).to_string(),
        0x1e..=0x26 => char::from(b'1' + key - 0x1e).to_string(),
        0x27 => "0".into(),
        0x28..=0x54 => NAMES[usize::from(key - 0x28)].into(),
        0x55 => "KP*".into(),
        0x56 => "KP-".into(),
        0x57 => "KP+".into(),
        0x58 => "KPEnter".into(),
        0x59..=0x61 => format!("KP{}", key - 0x58),
        0x62 => "KP0".into(),
        0x63 => "KP.".into(),
        0xe0..=0xe7 => MODIFIERS[usize::from(key - 0xe0)].into(),
        0xf0 => "LeftClick".into(),
        0xf1 => "RightClick".into(),
        0xf2 => "MiddleClick".into(),
        _ => format!("key {key:#04x}"),
    }
}

/// The reverse of `key_name`. Also takes "Ctrl", "Shift", "Alt" and "Win" for the
/// left ones, and a bare number such as "0x99".
pub fn key_code(name: &str) -> Option<u8> {
    let left = ["Ctrl", "Shift", "Alt", "Win"];
    if let Some(i) = left.iter().position(|k| k.eq_ignore_ascii_case(name)) {
        return Some(0xe0 + i as u8);
    }
    let named = (0x04..=0xf2).find(|&k| key_name(k).eq_ignore_ascii_case(name));
    named.or_else(|| {
        let code = u8::from_str_radix(name.strip_prefix("0x")?, 16).ok()?;
        (0x04..=0xf2).contains(&code).then_some(code)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_checksum(mut data: Vec<u8>) -> Vec<u8> {
        crate::set_checksum(&mut data);
        data
    }

    fn record(playback: [u8; 4], stream: &[u8]) -> Vec<u8> {
        let mut d = vec![0; MACRO_LEN];
        d[..5].copy_from_slice(&[0x08, 0x13, 0x04, 0, 7]);
        d[5..9].copy_from_slice(b"Game");
        d[45..49].copy_from_slice(b"Fire");
        d[77..81].copy_from_slice(&playback);
        d[81..81 + stream.len()].copy_from_slice(stream);
        with_checksum(d)
    }

    #[test]
    fn decodes_names_loops_and_events() {
        // A down, 1010 ms later A up (50 * 20 + 10).
        let d = record([0, 0, 3, 0], &[1, 0x04, 0, 1, 50, 0, 0x8a, 0x04]);
        let m = Macro::decode(&d).unwrap();
        assert_eq!((m.group.as_str(), m.name.as_str()), ("Game", "Fire"));
        assert_eq!(m.playback, Playback::Repeat(3));
        let expected = [(0, 1, true), (50, 10, false)].map(|(long, short, pressed)| Event {
            pause: Pause { long, short },
            pressed,
            key: 4,
        });
        assert_eq!(m.events, expected);
    }

    #[test]
    fn decodes_while_pressed() {
        let m = Macro::decode(&record([1, 0, 0, 0], &[1, 4])).unwrap();
        assert_eq!(m.playback, Playback::WhilePressed);
    }

    #[test]
    fn rejects_damaged_records() {
        let mut d = record([0, 0, 1, 0], &[1, 4]);
        d[100] ^= 1;
        assert_eq!(Macro::decode(&d), Err("bad checksum"));
        assert_eq!(Macro::decode(&[0xaa, 0x55]), Err("wrong size"));
        let bad = record([0, 0, 1, 0], &[0, 9, 1, 1]);
        assert_eq!(Macro::decode(&bad), Err("unknown kind of pause"));
    }

    #[test]
    fn decodes_what_a_real_mouse_returned() {
        // Shape seen on a 1e7d:2cb2: header replaced, keypad 1 held for 150 ms.
        let mut d = record([1, 0, 0, 0], &[1, 0x59, 0, 1, 7, 0, 0x8a, 0x59]);
        d[..25].fill(0);
        d[..2].copy_from_slice(&[0xaa, 0x55]);
        let m = Macro::decode(&d).unwrap();
        assert!(m.header_lost);
        assert_eq!(m.playback, Playback::WhilePressed);
        assert_eq!(m.events[1].pause, Pause { long: 7, short: 10 });
        assert_eq!(key_name(m.events[1].key), "KP1");
    }

    #[test]
    fn pauses_match_the_real_mouse() {
        // (long, short, measured average in ms)
        for (long, short, measured) in [
            (0, 1, 9.7),
            (0, 10, 3.7),
            (0, 50, 23.1),
            (0, 60, 29.4),
            (0, 100, 48.6),
            (0, 127, 60.2),
            (7, 1, 125.0),
            (7, 10, 119.1),
            (10, 1, 203.0),
            (25, 1, 477.0),
            (50, 1, 984.0),
            (100, 1, 1960.3),
        ] {
            let ms = Pause { long, short }.ms();
            assert!((ms - measured).abs() < 1.0, "{long}/{short}: {ms}");
        }
    }

    #[test]
    fn every_tick_count_can_be_stored() {
        for ticks in 1..100_000 {
            let p = Pause::from_ticks(ticks).unwrap();
            assert!((4..128).contains(&p.short));
            assert_eq!(p.ticks(), ticks);
        }
        assert_eq!(Pause::from_ticks(0), None);
        assert_eq!(Pause::from_ticks(u32::MAX), None);
    }

    /// Uses the owner's own macros, which are not in the repository.
    #[test]
    fn rescued_macros_encode_to_the_same_bytes() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/rescued-macros");
        for file in std::fs::read_dir(dir).into_iter().flatten() {
            let path = file.unwrap().path();
            let data = std::fs::read(&path).unwrap();
            let again = Macro::decode(&data).unwrap().encode(data[3], data[4]);
            assert_eq!(again.as_ref(), Ok(&data), "{}", path.display());
            println!("same bytes: {}", path.display());
        }
    }

    #[test]
    fn reads_triggers() {
        let mut b = vec![0; 125];
        b[3 + 4 * 16..][..4].copy_from_slice(&[0, 1, 0x02, 0x07]);
        assert_eq!(macro_trigger(&b, 16), Some("toggle"));
        assert_eq!(macro_trigger(&b, 0), None);

        // Tried on a real one.
        let b = vec![0; crate::ultra::BUTTONS_LEN];
        for (code, name) in [(0, "play once"), (1, "toggle"), (2, "while held")] {
            let b = crate::with_button(&b, 6, [0, 1, code, 7]);
            assert_eq!(macro_trigger(&b, 6), Some(name));
        }
        assert_eq!(slot_name(16), "Right (Easy-Shift held)");
        let ultra = |slot| slot_name_on(Model::Ultra, slot);
        assert_eq!(
            (ultra(8), ultra(9)),
            ("Rear top".into(), "Left (Easy-Shift held)".into())
        );
    }

    #[test]
    fn names_keys() {
        for (key, name) in [
            (0x04, "A"),
            (0x27, "0"),
            (0x28, "Enter"),
            (0x3a, "F1"),
            (0x4f, "Right"),
            (0x54, "KP/"),
            (0xe1, "LShift"),
            (0xf0, "LeftClick"),
            (0x99, "key 0x99"),
        ] {
            assert_eq!(key_name(key), name);
        }
    }
}
