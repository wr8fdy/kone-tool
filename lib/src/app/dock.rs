//! The page for the lights of the charging dock. It has changes and an undo of
//! its own, because the dock works without the mouse.

use crate::dock::{LIGHTS, Lights};
use crate::link::Command;

pub const NO_DOCK: &str = "Plug the dock's USB cable into this PC to set its lights here.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Effect(u8),
    Brightness(u8),
    Speed(u8),
    /// All lights without a number.
    Light(Option<usize>, [u8; 3]),
}

impl Change {
    fn apply(self, lights: &mut Lights) {
        match self {
            Self::Effect(effect) => lights.set_effect(effect),
            Self::Brightness(brightness) => lights.set_brightness(brightness),
            Self::Speed(speed) => lights.set_speed(speed),
            Self::Light(Some(light), rgb) => lights.set_light(light, rgb),
            Self::Light(None, rgb) => (0..LIGHTS).for_each(|i| lights.set_light(i, rgb)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Set(Change),
    /// Part of a longer movement, which ends with `Released`.
    Slide(Change),
    Released,
    Undo,
    Apply,
    /// Look for the dock again.
    Look,
}

#[derive(Default)]
pub struct Page {
    /// As the dock holds them, and as edited here.
    saved: Option<Lights>,
    edited: Option<Lights>,
    history: Vec<Lights>,
    sliding: bool,
    pub writing: bool,
    /// No dock is connected.
    pub absent: bool,
    status: String,
}

impl Page {
    /// `None` until they are read.
    pub fn lights(&self) -> Option<&Lights> {
        self.edited.as_ref()
    }

    pub fn can_undo(&self) -> bool {
        !self.writing && !self.history.is_empty()
    }

    pub fn can_apply(&self) -> bool {
        !self.writing && self.saved != self.edited
    }

    /// Whether looking for the dock has ended without its lights.
    pub fn can_look(&self) -> bool {
        self.edited.is_none() && !self.status.is_empty()
    }

    pub fn status(&self) -> &str {
        if !self.status.is_empty() {
            &self.status
        } else if self.edited.is_none() {
            "Looking for the dock..."
        } else if self.saved == self.edited {
            "Everything is saved on the dock."
        } else {
            "Not on the dock yet."
        }
    }

    /// Returns what to send, if anything.
    pub fn update(&mut self, message: Message) -> Option<Command> {
        match message {
            Message::Set(change) => self.change(change, false),
            Message::Slide(change) => self.change(change, true),
            Message::Released => self.sliding = false,
            Message::Undo if self.can_undo() => {
                self.edited = self.history.pop();
                self.sliding = false;
                self.status.clear();
            }
            Message::Apply if self.can_apply() => {
                let (old, new) = (self.saved.clone()?, self.edited.clone()?);
                self.writing = true;
                self.sliding = false;
                self.status.clear();
                return Some(Command::WriteDock { old, new });
            }
            Message::Look if self.can_look() => {
                self.absent = false;
                self.status.clear();
                return Some(Command::ReadDock);
            }
            Message::Undo | Message::Apply | Message::Look => {}
        }
        None
    }

    fn change(&mut self, change: Change, sliding: bool) {
        let Some(lights) = &mut self.edited else {
            return;
        };
        let before = lights.clone();
        change.apply(lights);
        // The first step of a movement is the one to go back to.
        self.sliding &= sliding;
        if *lights != before {
            if !self.sliding {
                self.history.push(before);
            }
            self.sliding = sliding;
            self.status.clear();
        }
    }

    /// Unsaved changes are kept if the dock still holds what they were made on.
    pub fn read(&mut self, lights: Lights) {
        if self.saved.as_ref() != Some(&lights) {
            self.edited = Some(lights.clone());
            self.saved = Some(lights);
            self.history.clear();
            self.sliding = false;
        }
        self.absent = false;
        if !self.writing {
            self.status.clear();
        }
    }

    pub fn written(&mut self, lights: Lights) {
        self.writing = false;
        // Something may have been changed while it was being written.
        if self.edited.as_ref() == Some(&lights) {
            self.history.clear();
            self.status = "Saved and checked. The previous lights are backed up.".into();
        }
        self.saved = Some(lights);
    }

    pub fn failed(&mut self, error: &str) {
        self.writing = false;
        self.status = format!("Failed: {error}");
    }

    pub fn missing(&mut self) {
        *self = Self {
            absent: true,
            status: NO_DOCK.into(),
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::samples::dock_lights as factory;

    #[test]
    fn edits_undoes_and_applies() {
        let held = Lights::new(factory()).unwrap();
        let mut page = Page::default();
        assert_eq!(page.update(Message::Apply), None);
        page.read(held.clone());
        assert!(!page.can_apply() && !page.can_undo());
        for b in [200, 150, 100] {
            page.update(Message::Slide(Change::Brightness(b)));
        }
        page.update(Message::Released);
        page.update(Message::Set(Change::Light(None, [1, 2, 3])));
        assert_eq!(page.history.len(), 2, "a movement is one step");
        page.update(Message::Undo);
        assert_eq!(page.lights().unwrap().light(0), held.light(0));
        assert_eq!(page.lights().unwrap().brightness(), 100);

        page.read(held.clone());
        assert!(page.can_apply(), "reading again keeps the changes");
        let new = page.lights().unwrap().clone();
        let sent = page.update(Message::Apply);
        assert_eq!(
            sent,
            Some(Command::WriteDock {
                old: held,
                new: new.clone()
            })
        );
        assert_eq!(page.update(Message::Apply), None, "already being written");
        page.written(new);
        assert!(!page.can_apply() && !page.can_undo() && !page.writing);
        page.missing();
        assert_eq!((page.lights(), page.status()), (None, NO_DOCK));
        assert!(page.absent);
        assert_eq!(page.update(Message::Look), Some(Command::ReadDock));
        assert_eq!(page.update(Message::Look), None, "already looking");
        page.read(Lights::new(factory()).unwrap());
        assert!(!page.absent && page.lights().is_some());
    }

    #[test]
    fn a_failure_keeps_the_changes() {
        let mut page = Page::default();
        page.read(Lights::new(factory()).unwrap());
        page.update(Message::Set(Change::Effect(1)));
        page.update(Message::Apply);
        page.failed("x");
        assert_eq!(page.status(), "Failed: x");
        assert!(page.can_apply() && page.can_undo());
    }
}
