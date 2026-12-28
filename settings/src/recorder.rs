//! Turns what is typed in the window into the steps of a macro.

use std::time::Instant;

use cosmic::iced::keyboard::key::{Code, Physical};
use kone_tool::decode::key_name;
use kone_tool::timers::Step;

/// More would hardly fit in the mouse.
const MAX_STEPS: usize = 470;
/// Before the first key, so also between two rounds of a loop.
const LEAD_MS: u32 = 100;

pub struct Recorder {
    steps: Vec<Step>,
    held: Vec<u8>,
    /// Time of the first event, and ms from there to the last one.
    start: Option<Instant>,
    last: u64,
    /// The last key can't be stored in a macro.
    pub strange: bool,
}

impl Recorder {
    pub fn new() -> Self {
        Self {
            steps: Vec::new(),
            held: Vec::new(),
            start: None,
            last: 0,
            strange: false,
        }
    }

    /// Returns false once nothing more fits.
    pub fn add(&mut self, key: u8, down: bool, at: Instant) -> bool {
        let held = self.held.iter().position(|&k| k == key);
        match (held, down) {
            // A repeated press, or the release of a key pressed before.
            (Some(_), true) | (None, false) => return true,
            (Some(i), false) => {
                self.held.remove(i);
            }
            (None, true) => self.held.push(key),
        }
        self.strange = false;
        let start = *self.start.get_or_insert(at);
        let now = at.saturating_duration_since(start).as_millis() as u64;
        let now = now.max(self.last);
        let after_ms = if self.steps.is_empty() {
            LEAD_MS
        } else {
            u32::try_from(now - self.last).unwrap_or(u32::MAX)
        };
        self.last = now;
        self.steps.push(Step {
            key: key_name(key),
            down,
            after_ms,
        });
        self.steps.len() + self.held.len() < MAX_STEPS
    }

    /// Keys can be released outside the window, where nobody sees it.
    pub fn release_all(&mut self, at: Instant) {
        for key in self.held.clone() {
            self.add(key, false, at);
        }
    }

    pub fn finish(mut self, at: Instant) -> Vec<Step> {
        self.release_all(at);
        self.steps
    }

    pub fn summary(&self) -> String {
        let presses = self.steps.iter().filter(|s| s.down);
        let mut keys: Vec<&str> = presses
            .clone()
            .rev()
            .map(|s| s.key.as_str())
            .take(12)
            .collect();
        keys.reverse();
        match presses.count() {
            0 => "Press the keys as the macro should.".into(),
            n if n > keys.len() => format!("{n} presses: ... {}", keys.join("  ")),
            n => format!("{n} presses: {}", keys.join("  ")),
        }
    }
}

/// The key's HID usage, which doesn't depend on the keyboard layout.
pub fn key_code(key: Physical) -> Option<u8> {
    use Code::*;
    const LETTERS: [Code; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    // From 0x1e on.
    const REST: [Option<Code>; 72] = [
        Some(Digit1),
        Some(Digit2),
        Some(Digit3),
        Some(Digit4),
        Some(Digit5),
        Some(Digit6),
        Some(Digit7),
        Some(Digit8),
        Some(Digit9),
        Some(Digit0),
        Some(Enter),
        Some(Escape),
        Some(Backspace),
        Some(Tab),
        Some(Space),
        Some(Minus),
        Some(Equal),
        Some(BracketLeft),
        Some(BracketRight),
        Some(Backslash),
        None,
        Some(Semicolon),
        Some(Quote),
        Some(Backquote),
        Some(Comma),
        Some(Period),
        Some(Slash),
        Some(CapsLock),
        Some(F1),
        Some(F2),
        Some(F3),
        Some(F4),
        Some(F5),
        Some(F6),
        Some(F7),
        Some(F8),
        Some(F9),
        Some(F10),
        Some(F11),
        Some(F12),
        Some(PrintScreen),
        Some(ScrollLock),
        Some(Pause),
        Some(Insert),
        Some(Home),
        Some(PageUp),
        Some(Delete),
        Some(End),
        Some(PageDown),
        Some(ArrowRight),
        Some(ArrowLeft),
        Some(ArrowDown),
        Some(ArrowUp),
        Some(NumLock),
        Some(NumpadDivide),
        Some(NumpadMultiply),
        Some(NumpadSubtract),
        Some(NumpadAdd),
        Some(NumpadEnter),
        Some(Numpad1),
        Some(Numpad2),
        Some(Numpad3),
        Some(Numpad4),
        Some(Numpad5),
        Some(Numpad6),
        Some(Numpad7),
        Some(Numpad8),
        Some(Numpad9),
        Some(Numpad0),
        Some(NumpadDecimal),
        Some(IntlBackslash),
        Some(ContextMenu),
    ];
    const MODIFIERS: [Code; 8] = [
        ControlLeft,
        ShiftLeft,
        AltLeft,
        SuperLeft,
        ControlRight,
        ShiftRight,
        AltRight,
        SuperRight,
    ];
    let Physical::Code(code) = key else {
        return None;
    };
    let find = |codes: &[Code]| codes.iter().position(|c| *c == code);
    let (first, i) = if let Some(i) = find(&LETTERS) {
        (0x04, i)
    } else if let Some(i) = REST.iter().position(|c| *c == Some(code)) {
        (0x1e, i)
    } else {
        (0xe0, find(&MODIFIERS)?)
    };
    Some(first + i as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn key_codes_match_their_names() {
        for (code, name) in [
            (Code::KeyA, "A"),
            (Code::KeyZ, "Z"),
            (Code::Digit1, "1"),
            (Code::Digit0, "0"),
            (Code::Enter, "Enter"),
            (Code::Backslash, "\\"),
            (Code::Semicolon, ";"),
            (Code::Slash, "/"),
            (Code::F12, "F12"),
            (Code::Insert, "Insert"),
            (Code::PageDown, "PageDown"),
            (Code::ArrowUp, "Up"),
            (Code::NumpadDivide, "KP/"),
            (Code::NumpadEnter, "KPEnter"),
            (Code::Numpad1, "KP1"),
            (Code::Numpad0, "KP0"),
            (Code::NumpadDecimal, "KP."),
            (Code::ControlLeft, "LCtrl"),
            (Code::SuperRight, "RWin"),
        ] {
            let key = key_code(Physical::Code(code)).unwrap();
            assert_eq!(key_name(key), name);
        }
        assert_eq!(key_code(Physical::Code(Code::ContextMenu)), Some(0x65));
        assert_eq!(key_code(Physical::Code(Code::MediaStop)), None);
    }

    #[test]
    fn keeps_the_timing_and_releases_everything() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut r = Recorder::new();
        // Released, but pressed before the recording started.
        r.add(0x28, false, at(0));
        r.add(0xe1, true, at(1000));
        r.add(0x04, true, at(1050));
        r.add(0x04, true, at(1060));
        r.add(0x04, false, at(1130));
        let steps = r.finish(at(1500));
        let steps: Vec<_> = steps
            .iter()
            .map(|s| (s.key.as_str(), s.down, s.after_ms))
            .collect();
        assert_eq!(
            steps,
            [
                ("LShift", true, 100),
                ("A", true, 50),
                ("A", false, 80),
                ("LShift", false, 370)
            ]
        );
    }

    #[test]
    fn stops_when_the_mouse_is_full() {
        let mut r = Recorder::new();
        let now = Instant::now();
        while r.add(4, r.held.is_empty(), now) {}
        assert!(r.finish(now).len() <= MAX_STEPS + 1);
    }
}
