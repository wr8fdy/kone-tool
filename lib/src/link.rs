//! Talks to the mouse on its own threads, so that a window never waits.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

use crate::actions::{Record, has_left_click};
use crate::backup;
use crate::decode::{Macro, record};
use crate::dock::{self, Lights};
use crate::hid::{self, Event, Events, HidRaw, HidReports};
use crate::notice;
use crate::protocol::{Asleep, Direct, Mouse, with_button};
use crate::settings;

/// The mouse announces its own profile button, but not a switch made by
/// another program, and not the battery level.
const REFRESH: Duration = Duration::from_secs(60);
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

#[derive(Debug, Clone)]
pub enum Update {
    /// Commands go here. Sent once, first.
    Started(Sender<Command>),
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

/// `send` returns false once nobody listens any more.
pub fn start(send: impl Fn(Update) -> bool + Clone + Send + 'static) {
    let (commands, receiver) = mpsc::channel();
    send(Update::Started(commands.clone()));
    let listener = send.clone();
    thread::spawn(move || listen(&listener, &commands));
    thread::spawn(move || work(&send, &receiver));
}

/// Follows the mouse being plugged in, used and unplugged.
fn listen(send: &impl Fn(Update) -> bool, commands: &Sender<Command>) {
    loop {
        if let Ok(device) = hid::find()
            && let Ok(mut events) = Events::open(&device)
        {
            if commands.send(Command::Refresh).is_err() {
                return;
            }
            // The receiver stays when the mouse is put on its cable.
            let patience = if device.wireless { RECONNECT } else { REFRESH };
            while let Ok(event) = events.next(patience) {
                let update = match event {
                    Some(Event::Profile(profile)) => Update::Profile(profile),
                    Some(Event::DpiStage(stage)) => Update::DpiStage(stage),
                    None if device.wireless
                        && hid::find().is_ok_and(|now| now.node != device.node) =>
                    {
                        break;
                    }
                    None => continue,
                };
                if !send(update) {
                    return;
                }
            }
        }
        if hid::find().is_err() && !send(Update::Unplugged) {
            return;
        }
        thread::sleep(RECONNECT);
    }
}

fn work(send: &impl Fn(Update) -> bool, commands: &Receiver<Command>) {
    let mut refresh = REFRESH;
    loop {
        let command = match commands.recv_timeout(refresh) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => Command::Refresh,
            Err(RecvTimeoutError::Disconnected) => return,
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
        let result = run(command, send);
        refresh = next_refresh(refresh, result.is_err());
        let update = match result {
            Ok(update) => update,
            Err(_) if hid::find().is_err() => Update::Unplugged,
            Err(e) if only_looking && e.is::<Asleep>() => Update::Asleep,
            Err(e) => Update::Failed(format!("{e:#}")),
        };
        if !send(update) {
            return;
        }
        thread::sleep(TURN);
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
fn run(command: Command, send: &impl Fn(Update) -> bool) -> Result<Update> {
    let mut mouse = Mouse::connect(HidRaw::open(&hid::find()?)?)?;
    let progress = |part| {
        send(Update::Progress(part));
    };
    match command {
        Command::Refresh => {}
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
            new,
            ..
        } => {
            let height = *new.first().context("no lift-off height")?;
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
