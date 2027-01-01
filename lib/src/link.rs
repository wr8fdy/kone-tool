//! Talks to the mouse on its own threads, so that a window never waits.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

use crate::actions::{Record, has_left_click};
use crate::backup;
use crate::decode::macro_trigger;
use crate::dock::{self, Lights};
use crate::hid::{self, Event, Events, HidReports, Model};
use crate::library;
use crate::mouse::{self, Asleep, Mouse};
pub use crate::mouse::{Block, State};
use crate::notice;
use crate::protocol::with_button;
use crate::settings;

/// The mouse announces its own profile button, but not a switch made by
/// another program, and not the battery level.
const REFRESH: Duration = Duration::from_secs(60);
/// How often to look for mice that came or went.
const RECONNECT: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(2);
/// Between two requests, so that another program gets its turn. The panel runs
/// one applet for each screen, and all of them start at once.
const TURN: Duration = Duration::from_millis(120);

/// Profiles are counted from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Show this mouse. While it isn't there, another one may be shown.
    Choose(Model),
    Refresh,
    Switch(u8),
    Read(Block, u8),
    /// Turns `old`, which the mouse held before, into `new`.
    Write {
        block: Block,
        profile: u8,
        old: Vec<u8>,
        new: Vec<u8>,
    },
    /// Writes an encoded macro and makes its button start it as `button` says.
    WriteMacro {
        data: Vec<u8>,
        button: Record,
    },
    /// Reads the macro that was started last; the Air gives no other. The Ultra
    /// sends `Update::Macro` without being asked.
    ReadMacro,
    /// Compares the last started macro with this one.
    CheckMacro(Vec<u8>),
    /// The lights of the charging dock. These two don't need the mouse.
    ReadDock,
    WriteDock {
        old: Lights,
        new: Lights,
    },
}

impl Command {
    /// Whether it would do something else, or harm, on another mouse.
    fn needs_its_mouse(&self) -> bool {
        !matches!(
            self,
            Self::Choose(_) | Self::Refresh | Self::ReadDock | Self::WriteDock { .. }
        )
    }
}

/// Sends commands for one mouse. Once another one is shown, those that are
/// still waiting are dropped.
#[derive(Debug, Clone)]
pub struct Commands {
    model: Model,
    sender: Sender<(Model, Command)>,
}

impl Commands {
    pub fn new(model: Model) -> (Self, Receiver<(Model, Command)>) {
        let (sender, receiver) = mpsc::channel();
        (Self { model, sender }, receiver)
    }

    pub fn model(&self) -> Model {
        self.model
    }

    /// Fails once nobody listens any more.
    pub fn send(&self, command: Command) -> Result<()> {
        let sent = self.sender.send((self.model, command));
        sent.ok().context("the connection has ended")
    }
}

#[derive(Debug, Clone)]
pub enum Update {
    /// Commands go here. Sent first, and again when another mouse is shown: then
    /// nothing that was known about the mouse is true any more.
    Started(Commands),
    /// The mice to choose from, whenever that changes.
    Connected(Vec<Model>),
    State(State),
    /// The mouse switched by itself.
    Profile(u8),
    /// The DPI stage was changed with the mouse's own buttons. Its stored
    /// settings don't show that.
    DpiStage(u8),
    /// What the mouse holds.
    Data(Block, u8, Vec<u8>),
    /// What it holds after `Command::Write`.
    Written(Block, u8, Vec<u8>),
    /// How much of a macro is written or read, up to 1.
    Progress(f32),
    MacroWritten,
    MacroChecked(bool),
    MacroRead(Vec<u8>),
    /// What the slot of this profile and button holds. Comes before the button
    /// table, for each button that runs a macro, if the mouse can tell.
    Macro(u8, u8, Option<Vec<u8>>),
    /// The mouse is there, but the last request failed.
    Failed(String),
    /// Only the receiver answers. Sent when nothing was asked of the mouse;
    /// a request that needed it fails instead.
    Asleep,
    Unplugged,
    /// What the charging dock holds.
    Dock(Lights),
    /// What it holds after `Command::WriteDock`.
    DockWritten(Lights),
    DockFailed(String),
    NoDock,
}

/// Which mouse is shown. Both threads send what they learn about it only while
/// they hold the lock, so nothing about the last one comes after `Started`.
struct Shown {
    /// What the program can show, the preferred one first.
    offered: &'static [Model],
    chosen: Model,
    connected: Vec<Model>,
    commands: Commands,
}

impl Shown {
    fn new(offered: &'static [Model], chosen: Option<Model>, commands: Commands) -> Self {
        Self {
            offered,
            chosen: chosen.unwrap_or(commands.model),
            connected: Vec::new(),
            commands,
        }
    }

    /// Takes note of the mice that are there, and returns what to report.
    fn follow(&mut self, mut connected: Vec<Model>) -> Vec<Update> {
        connected.retain(|m| self.offered.contains(m));
        let mut updates = Vec::new();
        // Without any mouse the last one stays, as it will likely come back.
        let now = if connected.contains(&self.chosen) {
            self.chosen
        } else {
            connected.first().copied().unwrap_or(self.commands.model)
        };
        if now != self.commands.model {
            self.commands.model = now;
            updates.push(Update::Started(self.commands.clone()));
        }
        if connected != self.connected {
            updates.push(Update::Connected(connected.clone()));
            self.connected = connected;
        }
        updates
    }

    /// What to do for a command that was sent for `meant`.
    fn admit(&self, meant: Model, command: Command) -> Command {
        match command {
            Command::Choose(_) => Command::Refresh,
            c if c.needs_its_mouse() && meant != self.commands.model => Command::Refresh,
            c => c,
        }
    }
}

/// What a panic in the other thread left behind is still usable.
fn lock(shown: &Mutex<Shown>) -> MutexGuard<'_, Shown> {
    shown.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts with the mouse that was chosen last, if it is one of the `offered`.
/// `send` returns false once nobody listens any more.
pub fn start(offered: &'static [Model], send: impl Fn(Update) -> bool + Clone + Send + 'static) {
    let chosen = notice::chosen().filter(|m| offered.contains(m));
    let first = chosen.or(offered.first().copied()).unwrap_or(Model::Air);
    let (commands, receiver) = Commands::new(first);
    send(Update::Started(commands.clone()));
    let shown = Arc::new(Mutex::new(Shown::new(offered, chosen, commands)));
    let (listener, seen) = (send.clone(), shown.clone());
    thread::spawn(move || listen(&listener, &seen));
    thread::spawn(move || work(&send, &shown, &receiver));
}

/// Follows the mouse being plugged in, used and unplugged.
fn listen(send: &impl Fn(Update) -> bool, shown: &Mutex<Shown>) {
    loop {
        let commands = lock(shown).commands.clone();
        let model = commands.model;
        let changed = || {
            let now = lock(shown);
            let mut connected = hid::connected();
            connected.retain(|m| now.offered.contains(m));
            now.commands.model != model || now.connected != connected
        };
        // Sends it unless another mouse is shown by now.
        let tell = |update| {
            let now = lock(shown);
            now.commands.model != model || send(update)
        };
        if let Ok(device) = hid::find_model(model)
            && let Ok(mut events) = Events::open(&device)
        {
            if commands.send(Command::Refresh).is_err() {
                return;
            }
            while let Ok(event) = events.next(RECONNECT) {
                let update = match event {
                    Some(Event::Profile(profile)) => Update::Profile(profile),
                    Some(Event::DpiStage(stage)) => Update::DpiStage(stage),
                    // The receiver stays when the mouse is put on its cable.
                    None if changed()
                        || hid::find_model(model).is_ok_and(|now| now.node != device.node) =>
                    {
                        break;
                    }
                    None => continue,
                };
                if !tell(update) {
                    return;
                }
            }
        }
        // The other thread finds out what to show.
        if changed() && commands.send(Command::Refresh).is_err() {
            return;
        }
        if !hid::connected().contains(&model) && !tell(Update::Unplugged) {
            return;
        }
        thread::sleep(RECONNECT);
    }
}

fn work(
    send: &impl Fn(Update) -> bool,
    shown: &Mutex<Shown>,
    commands: &Receiver<(Model, Command)>,
) {
    let mut refresh = REFRESH;
    loop {
        let received = match commands.recv_timeout(refresh) {
            Ok(received) => Some(received),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let (model, command) = {
            let mut shown = lock(shown);
            if let Some((_, Command::Choose(model))) = received
                && shown.offered.contains(&model)
            {
                shown.chosen = model;
            }
            for update in shown.follow(hid::connected()) {
                if !send(update) {
                    return;
                }
            }
            let model = shown.commands.model;
            let (meant, command) = received.unwrap_or((model, Command::Refresh));
            (model, shown.admit(meant, command))
        };
        if let Command::ReadDock | Command::WriteDock { .. } = command {
            let update =
                run_dock(command, send).unwrap_or_else(|e| Update::DockFailed(format!("{e:#}")));
            if !send(update) {
                return;
            }
            continue;
        }
        let only_looking = command == Command::Refresh;
        // Only for this one command, so that other programs can use the mouse.
        let result = hid::find_model(model).and_then(|device| {
            let mut mouse = mouse::open(&device)?;
            let save = |what: &str, profile, data: &[u8]| save_backup(model, what, profile, data);
            run(mouse.as_mut(), model, command, send, save)
        });
        if let Ok(Update::Written(Block::Settings, profile, _)) = result {
            notice::settings_written(model, profile);
        }
        refresh = next_refresh(refresh, result.is_err());
        let update = match result {
            Ok(update) => update,
            // Two of the same kind also fail, but nothing was unplugged.
            Err(_) if !hid::connected().contains(&model) => Update::Unplugged,
            Err(e) if only_looking && e.is::<Asleep>() => Update::Asleep,
            Err(e) => Update::Failed(format!("{e:#}")),
        };
        if !send(update) {
            return;
        }
        thread::sleep(TURN);
    }
}

/// `save` gets what it is, the profile, and the data to back up.
fn run(
    mouse: &mut dyn Mouse,
    model: Model,
    command: Command,
    send: &impl Fn(Update) -> bool,
    save: impl Fn(&str, u8, &[u8]) -> Result<()>,
) -> Result<Update> {
    let progress = &mut |part| {
        send(Update::Progress(part));
    };
    match command {
        Command::Refresh | Command::Choose(_) => {}
        Command::Switch(profile) => {
            mouse.set_profile(profile)?;
        }
        Command::Read(block, profile) => {
            let data = mouse.read_block(block, profile)?;
            if block == Block::Buttons {
                send_macros(mouse, model, profile, &data, send);
            }
            return Ok(Update::Data(block, profile, data));
        }
        Command::Write {
            block,
            profile,
            old,
            new,
        } => {
            let now = mouse.read_block(block, profile)?;
            let new = if block == Block::Settings {
                settings::merge(&now, &old, &new)?.bytes().to_vec()
            } else {
                if now != old {
                    send(Update::Data(block, profile, now));
                    anyhow::bail!("{}", changed_meanwhile(block, profile));
                }
                new
            };
            match block {
                Block::Buttons => save("buttons", profile, &now)?,
                Block::Settings => save("settings", profile, &now)?,
                Block::LiftOff => {}
            }
            mouse.write_block(block, profile, &new)?;
            if block == Block::Buttons {
                send_macros(mouse, model, profile, &new, send);
            }
            return Ok(Update::Written(block, profile, new));
        }
        Command::WriteMacro { data, button } => {
            let (profile, slot) = library::place(&data).context("not a macro")?;
            let old = mouse.read_block(Block::Buttons, profile)?;
            let new = with_button(&old, slot, button);
            ensure!(
                has_left_click(&new),
                "that button is the only left click of profile {}",
                profile + 1
            );
            if model.tells_macros()
                && let Some(held) = mouse.read_macro(profile, slot, progress)?
                && held != data
            {
                save(&format!("macro{slot}"), profile, &held)?;
            }
            mouse.write_macro(&data, progress)?;
            if new != old {
                save("buttons", profile, &old)?;
                mouse
                    .write_block(Block::Buttons, profile, &new)
                    .context("the macro is written, but its button wasn't changed")?;
                send(Update::Data(Block::Buttons, profile, new));
            }
            return Ok(Update::MacroWritten);
        }
        Command::ReadMacro => return Ok(Update::MacroRead(mouse.last_macro(progress)?)),
        Command::CheckMacro(data) => {
            let (profile, slot) = library::place(&data).context("not a macro")?;
            let held = mouse.read_macro(profile, slot, progress)?;
            return Ok(Update::MacroChecked(held == Some(data)));
        }
        Command::ReadDock | Command::WriteDock { .. } => unreachable!("see `work`"),
    }
    Ok(Update::State(mouse.state()?))
}

/// If the mouse can tell. Leaves out the ones that can't be read: they only
/// cost a name.
fn send_macros(
    mouse: &mut dyn Mouse,
    model: Model,
    profile: u8,
    table: &[u8],
    send: &impl Fn(Update) -> bool,
) {
    if !model.tells_macros() {
        return;
    }
    for slot in (0..2 * model.inputs()).filter(|&s| macro_trigger(table, s).is_some()) {
        if let Ok(held) = mouse.read_macro(profile, slot, &mut |_| {}) {
            send(Update::Macro(profile, slot, held));
        }
    }
}

fn changed_meanwhile(block: Block, profile: u8) -> String {
    if block == Block::LiftOff {
        return "another program changed the lift-off distance, so it wasn't saved; try again"
            .into();
    }
    format!(
        "another program changed profile {}, so nothing was saved; check it and try again",
        profile + 1
    )
}

/// Soon after a failure, because another program may just have been using the
/// mouse, then less and less often.
fn next_refresh(last: Duration, failed: bool) -> Duration {
    match failed {
        false => REFRESH,
        true if last == REFRESH => RETRY,
        true => (last * 2).min(REFRESH),
    }
}

fn run_dock(command: Command, send: &impl Fn(Update) -> bool) -> Result<Update> {
    let Some(node) = hid::find_dock() else {
        return Ok(Update::NoDock);
    };
    let mut dock = HidReports::open(&node)?;
    let now = dock::read(&mut dock)?;
    let Command::WriteDock { old, new } = command else {
        return Ok(Update::Dock(now));
    };
    if now != old {
        send(Update::Dock(now));
        anyhow::bail!("another program changed the dock, so nothing was saved; try again");
    }
    save_file("dock-lights", now.bytes())?;
    dock::write(&mut dock, &new)?;
    Ok(Update::DockWritten(new))
}

fn save_backup(model: Model, what: &str, profile: u8, data: &[u8]) -> Result<()> {
    let mark = match model {
        Model::Air => "",
        Model::Ultra => "ultra-",
    };
    save_file(&format!("{mark}{what}-profile{}", profile + 1), data)
}

fn save_file(name: &str, data: &[u8]) -> Result<()> {
    let dir = backup::data_dir()?.join("backups");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let file = dir.join(format!("{name}-{now}.bin"));
    backup::write_private(&file, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ultra;
    use Model::{Air, Ultra};

    fn shown(chosen: Option<Model>) -> Shown {
        Shown::new(&Model::ALL, chosen, Commands::new(chosen.unwrap_or(Air)).0)
    }

    /// The mouse that is announced, and the list, if they changed.
    fn follow(shown: &mut Shown, connected: &[Model]) -> (Option<Model>, Option<Vec<Model>>) {
        let (mut started, mut list) = (None, None);
        for update in shown.follow(connected.to_vec()) {
            match update {
                Update::Started(c) => started = Some(c.model()),
                Update::Connected(all) => list = Some(all),
                other => panic!("{other:?}"),
            }
        }
        (started, list)
    }

    #[test]
    fn shows_the_chosen_mouse_or_the_one_that_is_there() {
        let mut s = shown(None);
        let both = vec![Air, Ultra];
        assert_eq!(follow(&mut s, &both), (None, Some(both.clone())));
        assert_eq!(follow(&mut s, &both), (None, None));
        s.chosen = Ultra;
        assert_eq!(follow(&mut s, &both), (Some(Ultra), None));
        assert_eq!(follow(&mut s, &[Air]), (Some(Air), Some(vec![Air])));
        assert_eq!(follow(&mut s, &[]), (None, Some(vec![])), "stays");
        assert_eq!(follow(&mut s, &both), (Some(Ultra), Some(both)));

        let mut only_air = Shown::new(&[Air], None, Commands::new(Air).0);
        assert_eq!(follow(&mut only_air, &[Ultra]), (None, None));
    }

    /// Holds one record of the Ultra and its active profile.
    struct Holding(Vec<u8>, u8);

    impl hid::Reports for Holding {
        fn get(&mut self, report: u8, _: usize) -> Result<Vec<u8>> {
            Ok(match report {
                4 => vec![4, 1, 0, 0],
                5 => vec![5, 4, self.1, 5],
                _ => self.0.clone(),
            })
        }

        fn set(&mut self, data: &[u8]) -> Result<()> {
            match data[0] {
                4 => {}
                5 => self.1 = data[2],
                _ => self.0 = data.to_vec(),
            }
            Ok(())
        }

        fn wait(&mut self, _: Duration) {}
    }

    #[test]
    fn changes_the_ultra() {
        let held = crate::protocol::samples::ultra_settings();
        let mut mouse = Holding(held.clone(), 0);
        let saved = std::cell::RefCell::new(Vec::new());
        let mut run = |command| {
            run(
                &mut ultra::Ultra(&mut mouse),
                Model::Ultra,
                command,
                &|_| true,
                |what, profile, data| {
                    saved
                        .borrow_mut()
                        .push((what.to_owned(), profile, data.to_vec()));
                    Ok(())
                },
            )
        };
        let state = run(Command::Switch(3)).unwrap();
        assert!(matches!(state, Update::State(State { profile: 3, .. })));
        assert!(run(Command::Switch(5)).is_err());
        assert!(run(Command::ReadMacro).is_err());

        let mut new = settings::Settings::new(held.clone()).unwrap();
        new.set_dpi(0, 450);
        let written = run(Command::Write {
            block: Block::Settings,
            profile: 2,
            old: held.clone(),
            new: new.bytes().to_vec(),
        });
        let Update::Written(Block::Settings, 2, data) = written.unwrap() else {
            panic!("not written")
        };
        assert_eq!(data, new.bytes());
        assert_eq!(saved.take(), [("settings".to_owned(), 2, held)]);
        assert_eq!(mouse.0, data);

        // Buttons that changed meanwhile are left alone.
        let mut table = vec![0; ultra::BUTTONS_LEN];
        table[..3].copy_from_slice(&[7, 77, 2]);
        let now = with_button(&table, 0, [0, 0, 1, 1]);
        mouse.0 = now.clone();
        let command = Command::Write {
            block: Block::Buttons,
            profile: 2,
            old: with_button(&now, 1, [0, 0, 2, 1]),
            new: with_button(&now, 2, [0, 0, 3, 1]),
        };
        let failed = super::run(
            &mut ultra::Ultra(&mut mouse),
            Model::Ultra,
            command,
            &|_| true,
            |_, _, _| Ok(()),
        );
        assert!(failed.is_err() && mouse.0 == now);
    }

    /// Holds the buttons of profile 3 and one macro.
    struct WithMacro(Vec<u8>, Vec<u8>);

    impl hid::Reports for WithMacro {
        fn get(&mut self, report: u8, _: usize) -> Result<Vec<u8>> {
            Ok(match report {
                4 => vec![4, 1, 0, 0],
                7 => self.0.clone(),
                _ => self.1.clone(),
            })
        }

        fn set(&mut self, data: &[u8]) -> Result<()> {
            match data[0] {
                7 => self.0 = data.to_vec(),
                8 => self.1 = data.to_vec(),
                _ => {}
            }
            Ok(())
        }

        fn wait(&mut self, _: Duration) {}
    }

    #[test]
    fn puts_a_macro_on_the_ultra_and_tells_what_it_holds() {
        use crate::actions::MACRO_ONCE;
        use crate::protocol::MACRO_LEN;
        let mut table = vec![0; ultra::BUTTONS_LEN];
        table[..3].copy_from_slice(&[7, 77, 2]);
        let table = with_button(&table, 0, [0, 0, 1, 1]);
        let file = crate::timers::MacroFile::with_timers("a", vec![]);
        assert!(file.build().is_err(), "without keys");
        let timer = crate::timers::Timer {
            key: "1".into(),
            every_ms: 100,
        };
        let file = crate::timers::MacroFile::with_timers("a", vec![timer]);
        let data = file.build().unwrap().encode(2, 8).unwrap();
        let mut mouse = WithMacro(table.clone(), vec![0xff; MACRO_LEN]);
        let saved = std::cell::RefCell::new(Vec::new());
        let sent = std::cell::RefCell::new(Vec::new());
        let mut run = |command| {
            let send = |u| {
                sent.borrow_mut().push(u);
                true
            };
            run(
                &mut ultra::Ultra(&mut mouse),
                Model::Ultra,
                command,
                &send,
                |what, _, _| {
                    saved.borrow_mut().push(what.to_owned());
                    Ok(())
                },
            )
        };
        let write = |data: &[u8], button| Command::WriteMacro {
            data: data.to_vec(),
            button,
        };
        let done = run(write(&data, MACRO_ONCE)).unwrap();
        assert!(matches!(done, Update::MacroWritten));
        assert_eq!(saved.take(), ["buttons"], "there was no macro before");
        let [Update::Data(Block::Buttons, 2, new)] = &sent.take()[..] else {
            panic!("no buttons")
        };
        assert_eq!(*new, with_button(&table, 8, MACRO_ONCE));
        // The same button with another macro.
        let other = crate::timers::MacroFile {
            name: "b".into(),
            ..file
        };
        let other = other.build().unwrap().encode(2, 8).unwrap();
        run(write(&other, MACRO_ONCE)).unwrap();
        assert_eq!(saved.take(), ["macro8"]);

        run(Command::Read(Block::Buttons, 2)).unwrap();
        let [Update::Macro(2, 8, Some(held))] = &sent.take()[..] else {
            panic!("no macro")
        };
        assert_eq!(*held, other);
        let checked = run(Command::CheckMacro(data)).unwrap();
        assert!(matches!(checked, Update::MacroChecked(false)));
        // Nothing is written if it would take the only left click.
        let mut left = other.clone();
        left[4] = 0;
        crate::protocol::set_checksum(&mut left);
        mouse.1 = left.clone();
        let failed = super::run(
            &mut ultra::Ultra(&mut mouse),
            Model::Ultra,
            write(&left, MACRO_ONCE),
            &|_| true,
            |_, _, _| Ok(()),
        );
        assert!(failed.is_err());
        assert_eq!(mouse.0, with_button(&table, 8, MACRO_ONCE));
    }

    #[test]
    fn never_writes_to_another_mouse_than_was_meant() {
        let mut s = shown(None);
        s.follow(vec![Air, Ultra]);
        let write = Command::Write {
            block: Block::Buttons,
            profile: 0,
            old: vec![],
            new: vec![],
        };
        assert_eq!(s.admit(Air, write.clone()), write);
        // The Air is unplugged while the command waits.
        s.follow(vec![Ultra]);
        for command in [write, Command::Switch(1), Command::ReadMacro] {
            assert_eq!(s.admit(Air, command.clone()), Command::Refresh);
            assert_eq!(s.admit(Ultra, command.clone()), command);
        }
        assert_eq!(s.admit(Air, Command::ReadDock), Command::ReadDock);
    }

    #[test]
    fn tries_again_soon_after_a_failure() {
        let mut wait = REFRESH;
        let mut waits = Vec::new();
        for failed in [true, true, true, true, true, true, true, false, true] {
            wait = next_refresh(wait, failed);
            waits.push(wait.as_secs());
        }
        // A minute is both the usual and the longest wait.
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 2, 60, 2]);
    }

    /// Like the Air: has a lift-off distance, and doesn't tell its macros.
    struct Plain {
        table: Vec<u8>,
        lift_off: u8,
        macros: usize,
    }

    impl Mouse for Plain {
        fn state(&mut self) -> Result<State> {
            unreachable!()
        }

        fn set_profile(&mut self, _: u8) -> Result<bool> {
            unreachable!()
        }

        fn read_block(&mut self, block: Block, _: u8) -> Result<Vec<u8>> {
            Ok(match block {
                Block::LiftOff => vec![self.lift_off],
                _ => self.table.clone(),
            })
        }

        fn write_block(&mut self, block: Block, _: u8, new: &[u8]) -> Result<()> {
            match block {
                Block::LiftOff => self.lift_off = new[0],
                _ => self.table = new.to_vec(),
            }
            Ok(())
        }

        fn read_macro(&mut self, _: u8, _: u8, _: mouse::Progress) -> Result<Option<Vec<u8>>> {
            panic!("it takes long and tells nothing")
        }

        fn write_macro(&mut self, _: &[u8], progress: mouse::Progress) -> Result<()> {
            progress(1.0);
            self.macros += 1;
            Ok(())
        }
    }

    #[test]
    fn changes_the_air() {
        use crate::actions::MACRO_HOLD;
        let mut table = vec![0; crate::air::BUTTONS_LEN];
        table[..3].copy_from_slice(&[7, 125, 2]);
        let table = with_button(&table, 0, [0, 0, 1, 1]);
        let mut plain = Plain {
            table: table.clone(),
            lift_off: 1,
            macros: 0,
        };
        let saved = std::cell::RefCell::new(Vec::new());
        let sent = std::cell::RefCell::new(Vec::new());
        let mut go = |command| {
            let send = |u| {
                sent.borrow_mut().push(u);
                true
            };
            run(&mut plain, Model::Air, command, &send, |what, _, _| {
                saved.borrow_mut().push(what.to_owned());
                Ok(())
            })
        };
        let lift_off = |old, new| Command::Write {
            block: Block::LiftOff,
            profile: 0,
            old: vec![old],
            new: vec![new],
        };
        let error = go(lift_off(0, 1)).unwrap_err().to_string();
        assert!(error.contains("lift-off"), "{error}");
        assert!(matches!(&sent.take()[..], [Update::Data(Block::LiftOff, 0, d)] if d == &[1]));
        go(lift_off(1, 0)).unwrap();
        assert!(saved.take().is_empty());

        let mut data = vec![0; crate::protocol::MACRO_LEN];
        data[..5].copy_from_slice(&[8, 0x13, 4, 2, 9]);
        let command = Command::WriteMacro {
            data,
            button: MACRO_HOLD,
        };
        go(command.clone()).unwrap();
        assert_eq!(saved.take(), ["buttons"]);
        let new = with_button(&table, 9, MACRO_HOLD);
        let [Update::Progress(_), Update::Data(Block::Buttons, 2, now)] = &sent.take()[..] else {
            panic!("no buttons")
        };
        assert_eq!(*now, new);
        // The button runs its macro already.
        go(command).unwrap();
        go(Command::Read(Block::Buttons, 2)).unwrap();
        assert!(saved.take().is_empty());
        assert_eq!(sent.take().len(), 1, "only the progress");
        assert_eq!((plain.table, plain.lift_off, plain.macros), (new, 0, 2));
    }
}
