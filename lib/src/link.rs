//! Talks to the mouse on its own threads, so that a window never waits.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

use crate::actions::{Record, has_left_click};
use crate::backup;
use crate::decode::{Macro, record};
use crate::dock::{self, Lights};
use crate::hid::{self, DeviceInfo, Event, Events, HidRaw, HidReports, Model};
use crate::notice;
use crate::protocol::{Asleep, Direct, Mouse, with_button};
use crate::settings;
use crate::ultra;

/// The mouse announces its own profile button, but not a switch made by
/// another program, and not the battery level.
const REFRESH: Duration = Duration::from_secs(60);
/// How often to look for mice that came or went.
const RECONNECT: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(2);
/// Between two requests, so that another program gets its turn. The panel runs
/// one applet for each screen, and all of them start at once.
const TURN: Duration = Duration::from_millis(120);

/// What is read and written as one piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Block {
    Buttons,
    /// Sensor and lights.
    Settings,
    /// One byte, for the whole mouse; the profile makes no difference.
    LiftOff,
}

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
    /// Reads the macro that was started last; the mouse gives no other.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub profile: u8,
    pub enabled: u8,
    pub battery: Option<u8>,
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
        let result = hid::find_model(model).and_then(|device| match model {
            Model::Air => run(&device, command, send),
            Model::Ultra => run_ultra(&device, &command),
        });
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

/// Only reads so far.
fn run_ultra(device: &DeviceInfo, command: &Command) -> Result<Update> {
    let mut mouse = HidReports::open(&device.node)?;
    match *command {
        Command::Refresh => {
            let (profile, enabled) = ultra::active_profile(&mut mouse)?;
            Ok(Update::State(State {
                profile,
                enabled,
                battery: None,
            }))
        }
        Command::Read(Block::Buttons, profile) => {
            let data = ultra::block(&mut mouse, ultra::Block::Buttons, profile)?;
            Ok(Update::Data(Block::Buttons, profile, data))
        }
        Command::Read(Block::Settings, profile) => {
            let data = ultra::block(&mut mouse, ultra::Block::Settings, profile)?;
            Ok(Update::Data(Block::Settings, profile, data))
        }
        _ => anyhow::bail!("this isn't supported for the {} yet", device.model.name()),
    }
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

/// Opens the mouse only for this one command, so other programs can use it.
fn run(device: &DeviceInfo, command: Command, send: &impl Fn(Update) -> bool) -> Result<Update> {
    let mut mouse = Mouse::connect(HidRaw::open(device)?)?;
    let progress = |part| {
        send(Update::Progress(part));
    };
    match command {
        Command::Refresh | Command::Choose(_) => {}
        Command::Switch(profile) => {
            mouse.set_profile(profile)?;
        }
        Command::Read(block, profile) => {
            let data = match block {
                Block::Buttons => mouse.buttons(profile)?,
                Block::Settings => mouse.settings(profile)?,
                Block::LiftOff => vec![mouse.lift_off()?],
            };
            return Ok(Update::Data(block, profile, data));
        }
        Command::Write {
            block: Block::LiftOff,
            profile,
            old,
            new,
        } => {
            let height = *new.first().context("no lift-off height")?;
            let now = vec![mouse.lift_off()?];
            if now != old {
                send(Update::Data(Block::LiftOff, profile, now));
                anyhow::bail!(
                    "another program changed the lift-off distance, so it wasn't saved; try again"
                );
            }
            mouse.set_lift_off(height)?;
            return Ok(Update::Written(Block::LiftOff, profile, new));
        }
        Command::Write {
            block: Block::Settings,
            profile,
            old,
            new,
        } => {
            let now = mouse.settings(profile)?;
            let new = settings::merge(&now, &old, &new)?;
            save_backup("settings", profile, &now)?;
            mouse.write_settings(profile, &new)?;
            notice::settings_written(profile);
            let data = new.bytes().to_vec();
            return Ok(Update::Written(Block::Settings, profile, data));
        }
        Command::Write {
            block: Block::Buttons,
            profile,
            old,
            new,
        } => {
            let now = mouse.buttons(profile)?;
            if now != old {
                send(Update::Data(Block::Buttons, profile, now));
                anyhow::bail!(
                    "another program changed profile {}, so nothing was saved; check it and try again",
                    profile + 1
                );
            }
            save_backup("buttons", profile, &now)?;
            mouse.write_buttons(profile, &new)?;
            return Ok(Update::Written(Block::Buttons, profile, new));
        }
        Command::WriteMacro { data, button } => {
            ensure!(data.len() > 4, "not a macro");
            let (profile, slot) = (data[3], data[4]);
            let old = mouse.buttons(profile)?;
            let new = with_button(&old, slot, button);
            ensure!(
                has_left_click(&new),
                "that button is the only left click of profile {}",
                profile + 1
            );
            mouse.write_macro_with(&data, progress)?;
            if record(&old, slot) != button {
                save_backup("buttons", profile, &old)?;
                mouse
                    .write_buttons(profile, &new)
                    .context("the macro is written, but its button wasn't changed")?;
                send(Update::Data(Block::Buttons, profile, new));
            }
            return Ok(Update::MacroWritten);
        }
        Command::ReadMacro => {
            // The place asked for makes no difference, and the record names its own.
            let data = mouse.macro_slot_with(0, 0, progress)?;
            ensure!(
                mouse.macro_matches(0, 0, &data)?,
                "another macro was started meanwhile; try again"
            );
            let lost = Macro::decode(&data).is_ok_and(|m| m.header_lost);
            ensure!(
                !lost,
                "start the macro with its button first, then try again"
            );
            return Ok(Update::MacroRead(data));
        }
        Command::CheckMacro(data) => {
            ensure!(data.len() > 4, "not a macro");
            let held = mouse.macro_slot_with(data[3], data[4], progress)?;
            return Ok(Update::MacroChecked(held == data));
        }
        Command::ReadDock | Command::WriteDock { .. } => unreachable!("see `work`"),
    }
    // `connect` has checked that this holds the profile and their number.
    let profiles = mouse.read(Direct::ActiveProfile)?;
    let status = mouse.read(Direct::Status)?;
    Ok(Update::State(State {
        profile: profiles[0],
        enabled: profiles[1],
        battery: status.get(2).copied().filter(|b| *b <= 100),
    }))
}

fn save_backup(what: &str, profile: u8, data: &[u8]) -> Result<()> {
    save_file(&format!("{what}-profile{}", profile + 1), data)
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
}
