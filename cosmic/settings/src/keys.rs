//! Keys as the mouse stores them.

use cosmic::iced::keyboard::key::{Code, Physical};

/// The key's HID usage, which doesn't depend on the keyboard layout.
pub fn code(key: Physical) -> Option<u8> {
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
    use kone::decode::key_name;

    #[test]
    fn key_codes_match_their_names() {
        for (key, name) in [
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
            let found = code(Physical::Code(key)).unwrap();
            assert_eq!(key_name(found), name);
        }
        assert_eq!(code(Physical::Code(Code::ContextMenu)), Some(0x65));
        assert_eq!(code(Physical::Code(Code::MediaStop)), None);
    }
}
