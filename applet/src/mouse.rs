//! Talks to the mouse on its own threads, so that the panel never waits.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use futures::channel::mpsc::UnboundedSender;
use kone_tool::hid::{self, Events, HidRaw};
use kone_tool::protocol::{Direct, Mouse};

/// The mouse announces its own profile button, but not a switch made by
/// another program, and not the battery level.
const REFRESH: Duration = Duration::from_secs(60);
const RECONNECT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Refresh,
    /// Index of the profile, from 0.
    Switch(u8),
}

#[derive(Debug, Clone)]
pub enum Update {
    /// Commands go here. Sent once, first.
    Started(Sender<Command>),
    State(State),
    /// The mouse switched by itself. Index from 0.
    Profile(u8),
    /// The mouse is there, but the last request failed.
    Failed(String),
    Unplugged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// Index of the active profile, from 0.
    pub profile: u8,
    pub enabled: u8,
    pub battery: Option<u8>,
}

pub fn start(updates: UnboundedSender<Update>) {
    let (commands, receiver) = mpsc::channel();
    let _ = updates.unbounded_send(Update::Started(commands.clone()));
    let listener = updates.clone();
    thread::spawn(move || listen(&listener, &commands));
    thread::spawn(move || work(&updates, &receiver));
}

/// Follows the mouse being plugged in, used and unplugged.
fn listen(updates: &UnboundedSender<Update>, commands: &Sender<Command>) {
    while !updates.is_closed() {
        if let Ok(mut events) = hid::find().and_then(|d| Events::open(&d)) {
            if commands.send(Command::Refresh).is_err() {
                return;
            }
            while let Ok(profile) = events.next_profile(REFRESH) {
                if updates.is_closed() {
                    return;
                }
                if let Some(profile) = profile {
                    let _ = updates.unbounded_send(Update::Profile(profile));
                }
            }
        }
        if hid::find().is_err() {
            let _ = updates.unbounded_send(Update::Unplugged);
        }
        thread::sleep(RECONNECT);
    }
}

fn work(updates: &UnboundedSender<Update>, commands: &Receiver<Command>) {
    loop {
        let command = match commands.recv_timeout(REFRESH) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => Command::Refresh,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let update = match run(command) {
            Ok(state) => Update::State(state),
            Err(_) if hid::find().is_err() => Update::Unplugged,
            Err(e) => Update::Failed(format!("{e:#}")),
        };
        if updates.unbounded_send(update).is_err() {
            return;
        }
    }
}

/// Opens the mouse only for this one command, so other programs can use it.
fn run(command: Command) -> Result<State> {
    let mut mouse = Mouse::connect(HidRaw::open(&hid::find()?)?)?;
    if let Command::Switch(profile) = command {
        mouse.set_profile(profile)?;
    }
    // `connect` has checked that this holds the profile and their number.
    let profiles = mouse.read(Direct::ActiveProfile)?;
    let status = mouse.read(Direct::Status)?;
    Ok(State {
        profile: profiles[0],
        enabled: profiles[1],
        battery: status.get(2).copied().filter(|b| *b <= 100),
    })
}
