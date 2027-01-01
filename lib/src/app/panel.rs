//! What a panel icon shows: the active profile, the names, and the colour of
//! each profile's lights.

use std::collections::{BTreeMap, BTreeSet};

use crate::hid::Model;
use crate::link::{self, Block, Command, Commands, State, Update};
use crate::names::Names;
use crate::notice::{self, Notice};
use crate::settings::Settings;

/// Something happened that the panel has to know.
#[derive(Debug, Clone)]
pub enum Event {
    Mouse(Update),
    /// Another program changed something.
    Changed(Notice),
}

/// Reports events from threads of its own, until `send` returns false.
pub fn start(send: impl Fn(Event) -> bool + Clone + Send + 'static) {
    let mouse = send.clone();
    link::start(&Model::ALL, move |update| mouse(Event::Mouse(update)));
    std::thread::spawn(move || {
        // Without it, changes show up with the next refresh.
        let _ = notice::watch(|n| send(Event::Changed(n)));
    });
}

#[derive(Default)]
pub struct Panel {
    commands: Option<Commands>,
    /// The mice to choose from.
    pub connected: Vec<Model>,
    /// `None` while no mouse is connected.
    pub state: Option<State>,
    pub error: Option<String>,
    /// The main colour of each profile's lights, once it is read.
    colours: BTreeMap<u8, Option<[u8; 3]>>,
    pub names: Names,
    /// Profiles whose lights are to be read, and the one that is being read.
    stale: BTreeSet<u8>,
    reading: Option<u8>,
}

impl Panel {
    pub fn handle(&mut self, event: Event) {
        match event {
            Event::Mouse(update) => self.update(update),
            Event::Changed(Notice::Names) => self.read_names(),
            Event::Changed(Notice::Settings(model, profile)) => {
                if self.model() == model {
                    self.read_lights(profile);
                }
            }
            Event::Changed(Notice::Chosen(model)) => self.send(Command::Choose(model)),
        }
    }

    /// The mouse that is shown.
    pub fn model(&self) -> Model {
        self.commands.as_ref().map_or(Model::Air, Commands::model)
    }

    /// Shows another mouse, here and in the panels of other screens.
    pub fn choose(&mut self, model: Model) {
        // The notice from `watch` would do, if it works.
        self.send(Command::Choose(model));
        if let Err(e) = notice::choose(model) {
            self.error = Some(format!("The choice isn't remembered: {e:#}"));
        }
    }

    /// `None` if it isn't known yet, or if the lights have no colour of their own.
    pub fn colour(&self, profile: u8) -> Option<[u8; 3]> {
        self.colours.get(&profile).copied().flatten()
    }

    /// To be called when the menu opens.
    pub fn refresh(&mut self) {
        self.read_names();
        self.send(Command::Refresh);
    }

    pub fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    /// Keeps the names it has if the file can't be read.
    pub fn read_names(&mut self) {
        if let Ok(names) = Names::default_path(self.model()).and_then(Names::open) {
            self.names = names;
        }
    }

    /// Reads the lights of this profile, now or after the ones being read.
    fn read_lights(&mut self, profile: u8) {
        self.stale.insert(profile);
        self.read_next();
    }

    /// One at a time and the active one first, however fast profiles change.
    fn read_next(&mut self) {
        let Some(state) = self.state else { return };
        if self.reading.is_some() || self.commands.is_none() {
            return;
        }
        let active = self.stale.take(&state.profile);
        if let Some(profile) = active.or_else(|| self.stale.pop_first()) {
            self.reading = Some(profile);
            self.send(Command::Read(Block::Settings, profile));
        }
    }

    pub fn update(&mut self, update: Update) {
        match update {
            Update::Started(commands) => {
                let changed = commands.model() != self.model();
                self.commands = Some(commands);
                if changed {
                    self.forget();
                    self.names = Names::default();
                    self.read_names();
                }
            }
            Update::Connected(models) => self.connected = models,
            Update::State(state) => {
                self.state = Some(state);
                self.error = None;
                // These may have been changed in the settings window.
                self.read_names();
                // The active one again, and any that isn't known yet.
                let wanted = (0..state.enabled)
                    .filter(|p| *p == state.profile || !self.colours.contains_key(p))
                    .filter(|p| self.reading != Some(*p));
                self.stale.extend(wanted);
                self.read_next();
            }
            Update::Profile(profile) => match &mut self.state {
                Some(state) => {
                    state.profile = profile;
                    self.read_lights(profile);
                }
                None => self.send(Command::Refresh),
            },
            Update::Data(Block::Settings, profile, data) => {
                self.reading = None;
                let colour = Settings::new(data).ok().and_then(|s| s.main_colour());
                self.colours.insert(profile, colour);
                self.read_next();
            }
            Update::Failed(error) => {
                // Tried again with the next state, not at once: another
                // program may be using the mouse.
                self.stale.extend(self.reading.take());
                self.error = Some(error);
            }
            Update::Asleep => self.error = Some(super::ASLEEP.into()),
            // Only asked for by a settings window.
            Update::DpiStage(_)
            | Update::Data(..)
            | Update::Written(..)
            | Update::Progress(_)
            | Update::MacroWritten
            | Update::MacroChecked(_)
            | Update::MacroRead(_)
            | Update::Macro(..)
            | Update::Dock(_)
            | Update::DockWritten(_)
            | Update::DockFailed(_)
            | Update::NoDock => {}
            Update::Unplugged => self.forget(),
        }
    }

    /// Everything about the mouse that was shown.
    fn forget(&mut self) {
        self.state = None;
        self.error = None;
        self.reading = None;
        self.stale.clear();
        self.colours.clear();
    }
}

/// Black or white, whichever has more contrast (WCAG 2).
pub fn readable_on([r, g, b]: [u8; 3]) -> [u8; 3] {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let light = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    if (light + 0.05) / 0.05 > 1.05 / (light + 0.05) {
        [0; 3]
    } else {
        [255; 3]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_stay_readable() {
        for (rgb, text) in [
            ([0, 0, 255], [255; 3]),
            ([0x51, 0xff, 0], [0; 3]),
            ([0xf6, 0xff, 0x39], [0; 3]),
            ([0x40, 0, 0], [255; 3]),
        ] {
            assert_eq!(readable_on(rgb), text, "{rgb:?}");
        }
    }

    #[test]
    fn reads_the_active_profile_then_the_others_once() {
        let (commands, receiver) = Commands::new(Model::Air);
        let mut panel = Panel::default();
        let state = |profile| {
            Update::State(State {
                profile,
                enabled: 3,
                battery: None,
            })
        };
        panel.update(Update::Started(commands));
        panel.update(state(1));
        panel.update(state(1));
        for profile in [1, 0, 2] {
            let asked: Vec<_> = receiver.try_iter().map(|(_, c)| c).collect();
            assert_eq!(asked, [Command::Read(Block::Settings, profile)]);
            panel.update(Update::Data(Block::Settings, profile, Vec::new()));
        }
        assert_eq!(receiver.try_iter().count(), 0);
        assert_eq!(panel.colours.len(), 3);
        // Two quick switches: the last one is read after the first.
        panel.update(Update::Profile(1));
        panel.update(Update::Profile(2));
        for profile in [1, 2] {
            let asked: Vec<_> = receiver.try_iter().map(|(_, c)| c).collect();
            assert_eq!(asked, [Command::Read(Block::Settings, profile)]);
            panel.update(Update::Data(Block::Settings, profile, Vec::new()));
        }
        panel.update(Update::Profile(2));
        panel.update(Update::Failed("x".into()));
        assert_eq!(receiver.try_iter().count(), 1);
        panel.update(state(2));
        assert_eq!(
            receiver.try_iter().count(),
            1,
            "asked again after a failure"
        );
        // Nothing of the Air is left when the Ultra is shown.
        let (commands, receiver) = Commands::new(Model::Ultra);
        panel.update(Update::Started(commands));
        assert!(panel.state.is_none() && panel.colours.is_empty());
        panel.update(state(0));
        let asked: Vec<_> = receiver.try_iter().collect();
        let expected = Command::Read(Block::Settings, 0);
        assert_eq!(asked, [(Model::Ultra, expected)]);
        panel.update(Update::Data(Block::Settings, 0, Vec::new()));
        let _ = receiver.try_iter().count();
        panel.stale.clear();
        panel.reading = None;
        panel.handle(Event::Changed(Notice::Settings(Model::Air, 0)));
        assert_eq!(receiver.try_iter().count(), 0, "not this mouse");
        panel.handle(Event::Changed(Notice::Settings(Model::Ultra, 0)));
        assert_eq!(receiver.try_iter().count(), 1);
    }
}
