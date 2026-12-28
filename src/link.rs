//! Talks to the mouse on its own threads, so that a window never waits.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::backup;
use crate::hid::{self, Events, HidRaw};
use crate::protocol::{Direct, Mouse};

/// The mouse announces its own profile button, but not a switch made by
/// another program, and not the battery level.
const REFRESH: Duration = Duration::from_secs(60);
const RECONNECT: Duration = Duration::from_secs(2);

/// Profiles are counted from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Refresh,
    Switch(u8),
    ReadButtons(u8),
    /// Writes `new`, but only if the mouse still holds `old`.
    WriteButtons {
        profile: u8,
        old: Vec<u8>,
        new: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
pub enum Update {
    /// Commands go here. Sent once, first.
    Started(Sender<Command>),
    State(State),
    /// The mouse switched by itself.
    Profile(u8),
    /// What the mouse holds, also after a write.
    Buttons(u8, Vec<u8>),
    /// The mouse is there, but the last request failed.
    Failed(String),
    Unplugged,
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
        if let Ok(mut events) = hid::find().and_then(|d| Events::open(&d)) {
            if commands.send(Command::Refresh).is_err() {
                return;
            }
            while let Ok(profile) = events.next_profile(REFRESH) {
                if let Some(profile) = profile
                    && !send(Update::Profile(profile))
                {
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
    loop {
        let command = match commands.recv_timeout(REFRESH) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => Command::Refresh,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let update = match run(command, send) {
            Ok(update) => update,
            Err(_) if hid::find().is_err() => Update::Unplugged,
            Err(e) => Update::Failed(format!("{e:#}")),
        };
        if !send(update) {
            return;
        }
    }
}

/// Opens the mouse only for this one command, so other programs can use it.
fn run(command: Command, send: &impl Fn(Update) -> bool) -> Result<Update> {
    let mut mouse = Mouse::connect(HidRaw::open(&hid::find()?)?)?;
    match command {
        Command::Refresh => {}
        Command::Switch(profile) => {
            mouse.set_profile(profile)?;
        }
        Command::ReadButtons(profile) => {
            return Ok(Update::Buttons(profile, mouse.buttons(profile)?));
        }
        Command::WriteButtons { profile, old, new } => {
            let now = mouse.buttons(profile)?;
            if now != old {
                send(Update::Buttons(profile, now));
                anyhow::bail!(
                    "another program changed profile {}, so nothing was saved; check it and try again",
                    profile + 1
                );
            }
            save_backup(profile, &now)?;
            mouse.write_buttons(profile, &new)?;
            return Ok(Update::Buttons(profile, new));
        }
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

pub fn backup_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))
        .context("neither XDG_DATA_HOME nor HOME is set")?;
    Ok(base.join("kone-tool/backups"))
}

fn save_backup(profile: u8, buttons: &[u8]) -> Result<()> {
    let dir = backup_dir()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let file = dir.join(format!("buttons-profile{}-{now}.bin", profile + 1));
    backup::write_private(&file, buttons)
}
