//! The Kone XP Air configuration protocol.
//!
//! Every exchange is a 30-byte feature report:
//! `[0x06, target, command, operation, length, 25 bytes of payload]`.
//!
//! Selecting a chunk uses the same operation code as writing, so this module
//! has no general "send" function: only the requests below can be built.
//! Protocol notes: github.com/Keksuccino/Kone-XP-Air-Manager-MacOS and
//! github.com/cakebomb999/konexp/pull/2 (tested on 1e7d:2cb2).

use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::actions::{MACRO_HOLD, MACRO_TOGGLE};
use crate::decode::Macro;
use crate::hid::{HidRaw, contains};
use crate::model::Spec;
use crate::mouse::{Asleep, Block, Mouse, Progress, State};
use crate::settings::Settings;
use crate::{MACRO_LEN, PROFILES, check_block, checksum_ok};

pub const REPORT_ID: u8 = 0x06;
pub const REPORT_LEN: usize = 30;
const PAYLOAD_LEN: usize = 25;
/// The device on the USB port itself: a mouse on the cable, or the receiver.
const TARGET_USB: u8 = 0;
/// The mouse behind the receiver.
const TARGET_WIRELESS: u8 = 1;

/// 15 inputs on the normal layer, then the same 15 with Easy-Shift held.
pub const SLOTS: u8 = 30;
pub const SETTINGS_LEN: usize = 78;
pub const BUTTONS_LEN: usize = 125;

/// Vendor usage page 0xFF03, which only the interface with the configuration
/// reports has.
const CONFIG_PAGE: [u8; 3] = [0x06, 0x03, 0xff];

pub static SPEC: Spec = Spec {
    name: "Kone XP Air",
    mark: None,

    // ROCCAT and Turtle Beach branded.
    wired: &[(0x1e7d, 0x2cb2), (0x10f5, 0x5015)],
    receivers: &[(0x1e7d, 0x2cb6), (0x10f5, 0x5017)],
    has_config: |descriptor| contains(descriptor, &CONFIG_PAGE),
    has_events: |descriptor| contains(descriptor, &CONFIG_PAGE),
    event_report: 0x08,
    open: |device| Ok(Box::new(Air::connect(HidRaw::open(device)?)?)),

    inputs: &[
        "Left",
        "Right",
        "Middle",
        "Scroll up",
        "Scroll down",
        "Thumb T1",
        "Thumb T2",
        "Plus",
        "Minus",
        "Thumb T3",
        "Thumb T4",
        "Tilt left",
        "Tilt right",
        "Easy-Shift",
        "Profile",
    ],
    buttons_len: BUTTONS_LEN,
    media_keys: true,

    macro_slots: &[
        9, 10, 5, 6, 7, 8, 11, 12, 2, 24, 25, 20, 21, 22, 23, 26, 27, 17,
    ],
    macro_toggle: MACRO_TOGGLE,
    macro_hold: MACRO_HOLD,
    play_in_macro: false,
    tells_macros: false,
    macro_seconds: Some(15),

    settings_len: SETTINGS_LEN,
    dpi_max: 19_000,
    dpi_unit: 1,
    angle_snapping: true,
    lift_off: true,
    battery: true,

    effects: &[
        (1, "Steady"),
        (2, "Blink"),
        (3, "Breathing"),
        (4, "Heartbeat"),
        (5, "Photon"),
        (9, "AIMO"),
        (10, "Colour wave"),
        (19, "Battery level"),
    ],
    max_speed: 8,
    // The first and the last one stored don't light up anything.
    lights: &[
        (1, "Wheel"),
        (2, "Top left"),
        (3, "Top right"),
        (4, "Bottom left"),
        (5, "Bottom right"),
    ],
    palette: false,
    switch_colour: Some(73),
    idle_lights: true,
    dock: true,
};

/// Two steps that ask the receiver, not the mouse, whether a mouse is connected.
const OP_LINK: [u8; 2] = [0x04, 0x05];
const OP_SELECT: u8 = 0x06;
const OP_READ: u8 = 0x07;
const OP_OK: u8 = 0x08;
const OP_BUSY: u8 = 0x00;

const CMD_SETTINGS: u8 = 0x46;
const CMD_BUTTONS: u8 = 0x47;
const CMD_MACRO: u8 = 0x48;
const CMD_SESSION: u8 = 0x4e;

/// The mouse needs time to prepare an answer; the macOS tool uses 90 ms.
const DELAY: Duration = Duration::from_millis(90);
const ATTEMPTS: usize = 3;
/// The receiver answers sooner, but may need several tries.
const LINK_DELAY: Duration = Duration::from_millis(50);
const LINK_ATTEMPTS: usize = 20;

pub type Report = [u8; REPORT_LEN];

pub trait Transport {
    fn send(&mut self, report: &Report) -> Result<()>;
    fn receive(&mut self) -> Result<Report>;
    fn wait(&mut self, time: Duration);
    /// Whether this is the wireless receiver and not the mouse itself.
    fn is_receiver(&self) -> bool;
}

/// Values that are read in one request, without selecting anything first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direct {
    Firmware = 0x35,
    Debounce = 0x43,
    Status = 0x44,
    ActiveProfile = 0x45,
    EasyShift = 0x4a,
    Storage = 0x4b,
    LiftOff = 0x4f,
}

/// A well-formed answer in which the mouse refuses the request.
#[derive(Debug)]
struct Rejected(u8);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "the mouse rejected the request (code {:#04x})", self.0)
    }
}

impl std::error::Error for Rejected {}

fn request(target: u8, command: u8, operation: u8, payload: &[u8]) -> Report {
    let mut r = [0; REPORT_LEN];
    r[..5].copy_from_slice(&[REPORT_ID, target, command, operation, payload.len() as u8]);
    r[5..5 + payload.len()].copy_from_slice(payload);
    r
}

fn parse(report: &Report, target: u8, command: u8) -> Result<Vec<u8>> {
    ensure!(
        report[..3] == [REPORT_ID, target, command],
        "unexpected answer to command {command:#04x}: {:02x?}",
        &report[..5]
    );
    if report[3] != OP_OK {
        return Err(Rejected(report[3]).into());
    }
    let len = report[4] as usize;
    ensure!(len <= PAYLOAD_LEN, "answer claims {len} payload bytes");
    Ok(report[5..5 + len].to_vec())
}

pub struct Air<T: Transport> {
    transport: T,
    target: u8,
    session: bool,
}

impl<T: Transport> Air<T> {
    /// Checks that the mouse speaks this protocol using plain reads only.
    ///
    /// If it understands the request but refuses it, a configuration session
    /// is opened. That is a temporary flag, cleared again on drop.
    ///
    /// Fails with `Asleep` if the receiver has no mouse to talk to.
    pub fn connect(transport: T) -> Result<Self> {
        let target = if transport.is_receiver() {
            TARGET_WIRELESS
        } else {
            TARGET_USB
        };
        let mut mouse = Self {
            transport,
            target,
            session: false,
        };
        if target == TARGET_WIRELESS && !mouse.is_linked()? {
            return Err(Asleep.into());
        }
        if let Err(e) = mouse.read(Direct::Status) {
            if !e.is::<Rejected>() {
                return Err(e.context(
                    "this mouse doesn't answer the known protocol; nothing else was sent",
                ));
            }
            mouse.session = true;
            mouse.set_session(true)?;
            mouse
                .read(Direct::Status)
                .context("still refused after opening a session")?;
        }
        let state = mouse.read(Direct::ActiveProfile)?;
        ensure!(
            state.len() >= 2 && state[0] < state[1] && state[1] <= PROFILES,
            "unexpected profile state {state:02x?}; stopping"
        );
        Ok(mouse)
    }

    pub fn used_session(&self) -> bool {
        self.session
    }

    /// Asks the receiver whether it has a mouse. Nothing reaches the mouse.
    fn is_linked(&mut self) -> Result<bool> {
        let mut answer = [0; REPORT_LEN];
        for step in OP_LINK {
            self.transport.send(&request(TARGET_USB, 0, step, &[]))?;
            for _ in 0..LINK_ATTEMPTS {
                self.transport.wait(LINK_DELAY);
                answer = self.transport.receive()?;
                if answer[3] != OP_BUSY {
                    break;
                }
            }
            ensure!(
                answer[..2] == [REPORT_ID, TARGET_USB],
                "unexpected answer from the receiver: {:02x?}",
                &answer[..5]
            );
            if answer[3] != OP_OK {
                return Ok(false);
            }
        }
        Ok(answer[13] == 1)
    }

    fn set_session(&mut self, on: bool) -> Result<()> {
        let report = request(
            self.target,
            CMD_SESSION,
            OP_SELECT,
            &[on.into(), 0, 0, 0xff],
        );
        self.transport.send(&report)?;
        self.transport.wait(DELAY);
        Ok(())
    }

    fn query(&mut self, command: u8) -> Result<Vec<u8>> {
        self.transport
            .send(&request(self.target, command, OP_READ, &[]))?;
        self.transport.wait(DELAY);
        let mut answer = self.transport.receive()?;
        for _ in 1..ATTEMPTS {
            if answer[..4] != [REPORT_ID, self.target, command, OP_BUSY] {
                break;
            }
            self.transport.wait(DELAY);
            answer = self.transport.receive()?;
        }
        parse(&answer, self.target, command)
    }

    pub fn read(&mut self, what: Direct) -> Result<Vec<u8>> {
        self.query(what as u8)
            .with_context(|| format!("reading {what:?}"))
    }

    fn chunk(&mut self, command: u8, selector: &[u8]) -> Result<Vec<u8>> {
        let mut attempt = 1;
        loop {
            self.transport
                .send(&request(self.target, command, OP_SELECT, selector))?;
            self.transport.wait(DELAY);
            match self.query(command) {
                Ok(data) if !data.is_empty() => return Ok(data),
                Ok(_) if attempt == ATTEMPTS => bail!("empty chunk {}", selector[0]),
                Err(e) if attempt == ATTEMPTS => {
                    return Err(e.context(format!("reading chunk {}", selector[0])));
                }
                _ => attempt += 1,
            }
        }
    }

    fn block(&mut self, command: u8, profile: u8, len: usize) -> Result<Vec<u8>> {
        ensure!(profile < PROFILES, "no profile {profile}");
        let mut data = Vec::with_capacity(len);
        for chunk in 0u8.. {
            data.extend(self.chunk(command, &[chunk, profile])?);
            if data.len() >= len {
                break;
            }
        }
        data.truncate(len);
        Ok(data)
    }

    pub fn settings(&mut self, profile: u8) -> Result<Vec<u8>> {
        let data = self.block(CMD_SETTINGS, profile, SETTINGS_LEN)?;
        check_block(&data, 0x06, profile).context("settings")?;
        Ok(data)
    }

    pub fn buttons(&mut self, profile: u8) -> Result<Vec<u8>> {
        let data = self.block(CMD_BUTTONS, profile, BUTTONS_LEN)?;
        check_block(&data, 0x07, profile).context("buttons")?;
        Ok(data)
    }

    /// Reads a macro slot completely, which takes about 8 seconds.
    ///
    /// Seen on a real 1e7d:2cb2 over the cable: every slot returns the same
    /// data, so this may be one shared buffer and not the slot asked for.
    pub fn macro_slot(&mut self, profile: u8, slot: u8) -> Result<Vec<u8>> {
        self.macro_slot_with(profile, slot, |_| {})
    }

    /// Like `macro_slot`, and reports the part that is done, up to 1.
    pub fn macro_slot_with(
        &mut self,
        profile: u8,
        slot: u8,
        mut progress: impl FnMut(f32),
    ) -> Result<Vec<u8>> {
        let mut data = Vec::with_capacity(MACRO_LEN);
        for chunk in 0u8.. {
            if data.len() >= MACRO_LEN {
                break;
            }
            data.extend(self.macro_chunk(chunk, profile, slot)?);
            progress((data.len() as f32 / MACRO_LEN as f32).min(1.0));
        }
        data.truncate(MACRO_LEN);
        Ok(data)
    }

    /// Whether a slot returns `known`, judging by the chunks with the names,
    /// the loop setting with the first events, and the checksum.
    pub fn macro_matches(&mut self, profile: u8, slot: u8, known: &[u8]) -> Result<bool> {
        for chunk in [1, 3, (MACRO_LEN / PAYLOAD_LEN) as u8] {
            let start = usize::from(chunk) * PAYLOAD_LEN;
            let expected = &known[start..MACRO_LEN.min(start + PAYLOAD_LEN)];
            if !self
                .macro_chunk(chunk, profile, slot)?
                .starts_with(expected)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn macro_chunk(&mut self, chunk: u8, profile: u8, slot: u8) -> Result<Vec<u8>> {
        ensure!(
            profile < PROFILES && slot < SLOTS,
            "no slot {profile}/{slot}"
        );
        self.chunk(CMD_MACRO, &[chunk, profile, slot])
    }
}

impl<T: Transport> Air<T> {
    /// Replaces the button table of one profile and reads it back.
    ///
    /// If anything goes wrong the previous table is written again. Returns
    /// that previous table.
    pub fn write_buttons(&mut self, profile: u8, table: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            profile < PROFILES && table.len() == BUTTONS_LEN,
            "not a button table for profile {profile}"
        );
        check_block(table, 0x07, profile).context("new button table")?;
        let before = self.buttons(profile)?;
        self.replace(CMD_BUTTONS, profile, table, &before)?;
        Ok(before)
    }

    /// Replaces the sensor and lighting settings of one profile, with the same
    /// care as `write_buttons`.
    pub fn write_settings(&mut self, profile: u8, new: &Settings) -> Result<Vec<u8>> {
        ensure!(profile < PROFILES, "no profile {profile}");
        ensure!(
            new.bytes().len() == SETTINGS_LEN,
            "these are settings of another mouse"
        );
        check_block(new.bytes(), 0x06, profile).context("new settings")?;
        let before = self.settings(profile)?;
        self.replace(CMD_SETTINGS, profile, new.bytes(), &before)?;
        Ok(before)
    }

    fn replace(&mut self, command: u8, profile: u8, new: &[u8], before: &[u8]) -> Result<()> {
        self.open_session()?;
        let Err(error) = self.try_replace(command, profile, new) else {
            return Ok(());
        };
        for _ in 0..ATTEMPTS {
            if self.try_replace(command, profile, before).is_ok() {
                return Err(error.context("write failed; the previous values were restored"));
            }
        }
        Err(error.context(
            "write failed AND the previous values could not be restored; \
             use restore-buttons or restore-settings with the backup",
        ))
    }

    fn try_replace(&mut self, command: u8, profile: u8, data: &[u8]) -> Result<()> {
        for (i, chunk) in (0u8..).zip(data.chunks(PAYLOAD_LEN)) {
            self.write_step(command, &[i, profile])?;
            self.write_step(command, chunk)
                .with_context(|| format!("writing chunk {i}"))?;
        }
        self.transport.wait(DELAY);
        ensure!(
            self.block(command, profile, data.len())? == data,
            "the mouse returned different data than was written"
        );
        Ok(())
    }

    /// The height at which the sensor stops tracking, for all profiles: 0 for
    /// 1 mm, 1 for 2 mm, 2 for a calibrated surface.
    pub fn lift_off(&mut self) -> Result<u8> {
        let state = self.read(Direct::LiftOff)?;
        state.first().copied().context("empty lift-off setting")
    }

    /// Calibration uses the same command, so only the two heights are allowed.
    pub fn set_lift_off(&mut self, height: u8) -> Result<()> {
        ensure!(height < 2, "no lift-off height {height}");
        let state = self.read(Direct::LiftOff)?;
        ensure!(
            state.len() >= 2 && state[1] != 0xff,
            "the mouse is being calibrated"
        );
        if state[0] == height {
            return Ok(());
        }
        self.open_session()?;
        self.write_step(Direct::LiftOff as u8, &[height, 0])?;
        ensure!(
            self.lift_off()? == height,
            "the mouse did not keep the lift-off height"
        );
        Ok(())
    }

    /// Writes a macro into the slot named in its own header. The mouse confirms
    /// each part, but returns the new data only once the macro has been
    /// started, so the caller has to compare it then. What was in the slot
    /// can't be read or restored.
    pub fn write_macro(&mut self, data: &[u8]) -> Result<()> {
        self.write_macro_with(data, |_| {})
    }

    /// Like `write_macro`, and reports the part that is done, up to 1.
    pub fn write_macro_with(&mut self, data: &[u8], mut progress: impl FnMut(f32)) -> Result<()> {
        ensure!(
            data.len() == MACRO_LEN
                && data[..3] == [0x08, 0x13, 0x04]
                && data[3] < PROFILES
                && data[4] < SLOTS
                && checksum_ok(data),
            "not a valid macro"
        );
        let (profile, slot) = (data[3], data[4]);
        self.open_session()?;
        for (i, chunk) in (0u8..).zip(data.chunks(PAYLOAD_LEN)) {
            self.write_step(CMD_MACRO, &[i, profile, slot])?;
            self.write_step(CMD_MACRO, chunk)
                .with_context(|| format!("writing chunk {i}"))?;
            let done = usize::from(i) * PAYLOAD_LEN + chunk.len();
            progress(done as f32 / MACRO_LEN as f32);
        }
        Ok(())
    }

    /// Index of the active profile, from 0.
    pub fn active_profile(&mut self) -> Result<u8> {
        let state = self.read(Direct::ActiveProfile)?;
        match state.first() {
            Some(&p) if p < PROFILES => Ok(p),
            _ => bail!("unexpected profile state {state:02x?}"),
        }
    }

    /// Makes a profile active. Returns false if it already was.
    ///
    /// Does nothing in that case, to spare the mouse's memory.
    pub fn set_profile(&mut self, profile: u8) -> Result<bool> {
        let state = self.read(Direct::ActiveProfile)?;
        ensure!(
            state.len() >= 2 && profile < state[1] && state[1] <= PROFILES,
            "profile {} is not enabled on the mouse",
            profile + 1
        );
        if state[0] == profile {
            return Ok(false);
        }
        self.write_step(Direct::ActiveProfile as u8, &[profile, state[1]])?;
        ensure!(
            self.read(Direct::ActiveProfile)?[..2] == [profile, state[1]],
            "the mouse did not switch"
        );
        Ok(true)
    }

    fn open_session(&mut self) -> Result<()> {
        if !self.session {
            self.session = true;
            self.set_session(true)?;
        }
        Ok(())
    }

    /// One request of a write, confirmed by the first status byte.
    fn write_step(&mut self, command: u8, payload: &[u8]) -> Result<()> {
        self.transport
            .send(&request(self.target, command, OP_SELECT, payload))?;
        self.transport.wait(DELAY);
        let status = self.read(Direct::Status)?;
        ensure!(
            status.first() == Some(&1),
            "the mouse did not confirm the write: {status:02x?}"
        );
        Ok(())
    }
}

impl<T: Transport> Mouse for Air<T> {
    fn state(&mut self) -> Result<State> {
        // `connect` has checked that this holds the profile and their number.
        let profiles = self.read(Direct::ActiveProfile)?;
        let status = self.read(Direct::Status)?;
        Ok(State {
            profile: profiles[0],
            enabled: profiles[1],
            battery: status.get(2).copied().filter(|b| *b <= 100),
        })
    }

    fn set_profile(&mut self, profile: u8) -> Result<bool> {
        Air::set_profile(self, profile)
    }

    fn read_block(&mut self, block: Block, profile: u8) -> Result<Vec<u8>> {
        match block {
            Block::Buttons => self.buttons(profile),
            Block::Settings => self.settings(profile),
            Block::LiftOff => Ok(vec![self.lift_off()?]),
        }
    }

    fn write_block(&mut self, block: Block, profile: u8, new: &[u8]) -> Result<()> {
        match block {
            Block::Buttons => self.write_buttons(profile, new).map(drop),
            Block::Settings => {
                let new = Settings::new(new.to_vec())?;
                self.write_settings(profile, &new).map(drop)
            }
            Block::LiftOff => self.set_lift_off(*new.first().context("no lift-off height")?),
        }
    }

    fn read_macro(&mut self, profile: u8, slot: u8, progress: Progress) -> Result<Option<Vec<u8>>> {
        self.macro_slot_with(profile, slot, progress).map(Some)
    }

    fn has_macro(&mut self, profile: u8, slot: u8, known: &[u8]) -> Result<bool> {
        self.macro_matches(profile, slot, known)
    }

    fn values(&mut self) -> Vec<(String, Result<Vec<u8>>)> {
        let all = [
            Direct::Firmware,
            Direct::Status,
            Direct::ActiveProfile,
            Direct::Debounce,
            Direct::EasyShift,
            Direct::Storage,
            Direct::LiftOff,
        ];
        all.map(|what| (format!("{what:?}"), self.read(what)))
            .into()
    }

    fn write_macro(&mut self, data: &[u8], progress: Progress) -> Result<()> {
        self.write_macro_with(data, progress)
    }

    fn last_macro(&mut self, progress: Progress) -> Result<Vec<u8>> {
        // The place asked for makes no difference, and the record names its own.
        let data = self.macro_slot_with(0, 0, progress)?;
        ensure!(
            self.macro_matches(0, 0, &data)?,
            "another macro was started meanwhile; try again"
        );
        let lost = Macro::decode(&data).is_ok_and(|m| m.header_lost);
        ensure!(
            !lost,
            "start the macro with its button first, then try again"
        );
        Ok(data)
    }
}

impl<T: Transport> Drop for Air<T> {
    fn drop(&mut self) {
        if self.session
            && let Err(e) = self.set_session(false)
        {
            eprintln!("warning: couldn't close the session, replug the mouse: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{set_checksum, with_button};
    use std::cell::RefCell;
    use std::rc::Rc;

    pub fn with_checksum(mut data: Vec<u8>) -> Vec<u8> {
        let n = data.len() - 2;
        let sum = data[..n]
            .iter()
            .fold(0u16, |s, &b| s.wrapping_add(b.into()));
        data[n..].copy_from_slice(&sum.to_le_bytes());
        data
    }

    fn empty_buttons(profile: u8) -> Vec<u8> {
        let mut d = vec![0; BUTTONS_LEN];
        d[..3].copy_from_slice(&[0x07, BUTTONS_LEN as u8, profile]);
        with_checksum(d)
    }

    fn settings(profile: u8) -> Settings {
        let mut d = crate::samples::air_settings();
        d[2] = profile;
        set_checksum(&mut d);
        Settings::new(d).unwrap()
    }

    /// Answers like the documented mouse and records what it was sent.
    #[derive(Default)]
    pub struct Fake {
        log: Rc<RefCell<Vec<Report>>>,
        needs_session: bool,
        receiver: bool,
        asleep: bool,
        garbage: bool,
        busy: usize,
        session: bool,
        selected: Vec<u8>,
        answer: Report,
        /// By command and profile.
        blocks: std::collections::HashMap<(u8, u8), Vec<u8>>,
        lift_off: u8,
        /// Damage this many data chunks.
        corrupt: usize,
        /// Answer writes with "not confirmed" this many times.
        refuse: usize,
        writes: usize,
        /// Returned for every slot once written, like the real mouse does.
        macro_buffer: Vec<u8>,
        active: Option<u8>,
    }

    impl Transport for Fake {
        fn send(&mut self, r: &Report) -> Result<()> {
            self.log.borrow_mut().push(*r);
            if OP_LINK.contains(&r[3]) {
                assert!(self.receiver, "only the receiver knows this");
                assert_eq!(r[1..3], [0, 0]);
                self.answer = request(0, 0, OP_OK, &[]);
                self.answer[13] = (r[3] == OP_LINK[1] && !self.asleep).into();
                return Ok(());
            }
            assert_eq!(r[1], u8::from(self.receiver), "wrong target");
            let payload = r[5..5 + r[4] as usize].to_vec();
            if r[3] == OP_SELECT {
                if r[2] == CMD_SESSION {
                    self.session = payload[0] == 1;
                } else if r[2] == Direct::ActiveProfile as u8 {
                    assert_eq!(payload[1], PROFILES);
                    self.active = Some(payload[0]);
                    self.writes += 1;
                } else if r[2] == Direct::LiftOff as u8 {
                    assert!(self.session, "write outside a session");
                    assert_eq!(payload[1], 0, "would touch the calibration");
                    self.lift_off = payload[0];
                    self.writes += 1;
                } else if payload.len() > if r[2] == CMD_MACRO { 3 } else { 2 } {
                    assert!(self.session, "write outside a session");
                    if r[2] == CMD_MACRO {
                        let at = usize::from(self.selected[0]) * PAYLOAD_LEN;
                        self.macro_buffer.resize(MACRO_LEN, 0);
                        self.macro_buffer[at..at + payload.len()].copy_from_slice(&payload);
                        if self.corrupt > 0 {
                            self.corrupt -= 1;
                            self.macro_buffer[at] ^= 0xff;
                        }
                        return Ok(());
                    }
                    let (chunk, profile) = (self.selected[0] as usize, self.selected[1]);
                    let empty = match r[2] {
                        CMD_BUTTONS => empty_buttons(profile),
                        CMD_SETTINGS => settings(profile).bytes().to_vec(),
                        other => panic!("unexpected write {other:#x}"),
                    };
                    let table = self.blocks.entry((r[2], profile)).or_insert(empty);
                    let at = chunk * PAYLOAD_LEN;
                    table[at..at + payload.len()].copy_from_slice(&payload);
                    self.writes += 1;
                    if self.corrupt > 0 {
                        self.corrupt -= 1;
                        table[at + 5] ^= 0xff;
                    }
                } else {
                    self.selected = payload;
                }
                return Ok(());
            }
            let data: Vec<u8> = match r[2] {
                CMD_SETTINGS | CMD_BUTTONS | CMD_MACRO => {
                    let (chunk, profile) = (self.selected[0] as usize, self.selected[1]);
                    let written = self.blocks.get(&(r[2], profile)).cloned();
                    let all = match r[2] {
                        CMD_SETTINGS => {
                            written.unwrap_or_else(|| settings(profile).bytes().to_vec())
                        }
                        CMD_BUTTONS => written.unwrap_or_else(|| empty_buttons(profile)),
                        _ if !self.macro_buffer.is_empty() => self.macro_buffer.clone(),
                        _ if self.selected[2] == 3 => (0..MACRO_LEN).map(|i| i as u8 | 1).collect(),
                        _ => [&[0xaa, 0x55][..], &[0; MACRO_LEN - 2]].concat(),
                    };
                    all.chunks(PAYLOAD_LEN).nth(chunk).unwrap().to_vec()
                }
                0x45 => vec![self.active.unwrap_or(2), PROFILES],
                0x4f => vec![self.lift_off, 0, 0],
                _ if self.refuse > 0 && self.writes > 0 => {
                    self.refuse -= 1;
                    vec![0; 17]
                }
                _ => vec![1; 17],
            };
            self.answer = request(r[1], r[2], OP_OK, &data);
            if self.needs_session && !self.session {
                self.answer[3] = 0x0c;
            }
            if self.garbage {
                self.answer = [0; REPORT_LEN];
            }
            Ok(())
        }
        fn receive(&mut self) -> Result<Report> {
            let mut answer = self.answer;
            if self.busy > 0 {
                self.busy -= 1;
                answer[3] = OP_BUSY;
            }
            Ok(answer)
        }
        fn wait(&mut self, _: Duration) {}
        fn is_receiver(&self) -> bool {
            self.receiver
        }
    }

    #[test]
    fn works_through_the_receiver() {
        let log = Rc::default();
        let mut m = Air::connect(Fake {
            receiver: true,
            needs_session: true,
            busy: 2,
            log: Rc::clone(&log),
            ..Default::default()
        })
        .unwrap();
        assert!(m.used_session());
        let new = with_button(&m.buttons(4).unwrap(), 25, TOGGLE);
        m.write_buttons(4, &new).unwrap();
        assert_eq!(m.buttons(4).unwrap(), new);
        drop(m);
        let log = log.borrow();
        assert_eq!(log[0][..5], [REPORT_ID, 0, 0, 4, 0]);
        assert_eq!(log[1][..5], [REPORT_ID, 0, 0, 5, 0]);
        let last = log.last().unwrap();
        assert_eq!(last[1..6], [1, CMD_SESSION, OP_SELECT, 4, 0]);
    }

    #[test]
    fn leaves_a_sleeping_mouse_alone() {
        let log = Rc::default();
        let error = Air::connect(Fake {
            receiver: true,
            asleep: true,
            log: Rc::clone(&log),
            ..Default::default()
        })
        .err()
        .unwrap();
        assert!(error.is::<Asleep>());
        assert_eq!(log.borrow().len(), 2, "only the receiver was asked");
    }

    #[test]
    fn reads_blocks_and_macros() {
        let mut m = Air::connect(Fake::default()).unwrap();
        let empty = m.macro_slot(0, 0).unwrap();
        assert_eq!((empty.len(), &empty[..2]), (MACRO_LEN, &[0xaa, 0x55][..]));
        let expected: Vec<u8> = (0..MACRO_LEN).map(|i| i as u8 | 1).collect();
        assert_eq!(m.macro_slot(0, 3).unwrap(), expected);
        assert!(m.macro_matches(0, 3, &expected).unwrap());
        assert!(m.macro_matches(1, 1, &empty).unwrap());
        assert!(!m.macro_matches(0, 0, &expected).unwrap());
    }

    const TOGGLE: [u8; 4] = [0, 1, 0x02, 0x07];

    #[test]
    fn writes_one_button_and_leaves_the_rest() {
        let mut m = Air::connect(Fake::default()).unwrap();
        let before = m.buttons(4).unwrap();
        let new = with_button(&before, 25, TOGGLE);
        assert_eq!(m.write_buttons(4, &new).unwrap(), before);
        let after = m.buttons(4).unwrap();
        assert_eq!(after, new);
        let changed: Vec<usize> = (0..BUTTONS_LEN - 2)
            .filter(|&i| after[i] != before[i])
            .collect();
        assert_eq!(changed, [104, 105, 106]);
        assert_eq!(m.buttons(3).unwrap(), empty_buttons(3));
    }

    #[test]
    fn failed_writes_are_rolled_back() {
        for (corrupt, refuse) in [(1, 0), (0, 1)] {
            let mut m = Air::connect(Fake {
                corrupt,
                refuse,
                ..Default::default()
            })
            .unwrap();
            let before = m.buttons(4).unwrap();
            let error = m
                .write_buttons(4, &with_button(&before, 25, TOGGLE))
                .unwrap_err();
            assert!(format!("{error:#}").contains("were restored"), "{error:#}");
            assert_eq!(m.buttons(4).unwrap(), before);
        }
    }

    #[test]
    fn writes_settings_or_rolls_them_back() {
        let mut m = Air::connect(Fake::default()).unwrap();
        let mut new = settings(4);
        new.set_rate(1);
        new.set_light(5, [1, 2, 3]);
        assert_eq!(m.write_settings(4, &new).unwrap(), settings(4).bytes());
        assert_eq!(m.settings(4).unwrap(), new.bytes());
        assert_eq!(m.settings(3).unwrap(), settings(3).bytes());
        assert!(m.write_settings(3, &new).is_err(), "of another profile");

        let mut m = Air::connect(Fake {
            corrupt: 1,
            ..Default::default()
        })
        .unwrap();
        let error = m.write_settings(4, &new).unwrap_err();
        assert!(format!("{error:#}").contains("were restored"), "{error:#}");
        assert_eq!(m.settings(4).unwrap(), settings(4).bytes());
    }

    #[test]
    fn sets_the_lift_off_height_only() {
        let mut m = Air::connect(Fake::default()).unwrap();
        m.set_lift_off(0).unwrap();
        assert_eq!(m.transport.writes, 0, "already set");
        m.set_lift_off(1).unwrap();
        assert_eq!(m.lift_off().unwrap(), 1);
        for calibration in [2, 0xff] {
            assert!(m.set_lift_off(calibration).is_err());
        }
        assert_eq!(m.transport.writes, 1);
    }

    #[test]
    fn says_so_when_rollback_fails() {
        let mut m = Air::connect(Fake {
            corrupt: 1000,
            ..Default::default()
        })
        .unwrap();
        let new = with_button(&empty_buttons(4), 25, TOGGLE);
        let error = m.write_buttons(4, &new).unwrap_err();
        assert!(format!("{error:#}").contains("could not be restored"));
    }

    #[test]
    fn refuses_bad_tables_without_writing() {
        let mut m = Air::connect(Fake::default()).unwrap();
        let mut bad = empty_buttons(4);
        bad[50] = 1; // checksum no longer matches
        assert!(m.write_buttons(4, &bad).is_err());
        assert!(m.write_buttons(3, &empty_buttons(4)).is_err());
        assert!(m.write_buttons(9, &empty_buttons(4)).is_err());
        assert_eq!(m.transport.writes, 0);
    }

    #[test]
    fn writes_macros_and_notices_damage() {
        let mut data = vec![0; MACRO_LEN];
        data[..5].copy_from_slice(&[0x08, 0x13, 0x04, 4, 25]);
        set_checksum(&mut data);
        let mut m = Air::connect(Fake::default()).unwrap();
        let mut parts = Vec::new();
        m.write_macro_with(&data, |p| parts.push(p)).unwrap();
        assert_eq!((parts.len(), parts.last()), (42, Some(&1.0)));
        parts.clear();
        assert_eq!(m.macro_slot_with(4, 25, |p| parts.push(p)).unwrap(), data);
        assert_eq!((parts.len(), parts.last()), (42, Some(&1.0)));
        assert!(parts.is_sorted());
        let mut m = Air::connect(Fake {
            corrupt: 1,
            ..Default::default()
        })
        .unwrap();
        m.write_macro(&data).unwrap();
        assert_ne!(m.macro_slot(4, 25).unwrap(), data);
        data[4] = SLOTS;
        set_checksum(&mut data);
        assert!(m.write_macro(&data).is_err());
    }

    #[test]
    fn switches_profile_only_when_needed() {
        let mut m = Air::connect(Fake::default()).unwrap();
        assert!(!m.set_profile(2).unwrap());
        assert_eq!(m.transport.writes, 0);
        assert!(m.set_profile(0).unwrap());
        assert_eq!(m.read(Direct::ActiveProfile).unwrap(), [0, 5]);
        assert!(m.set_profile(5).is_err());
        assert_eq!(m.transport.writes, 1);
    }

    #[test]
    fn unknown_protocol_gets_one_plain_read_only() {
        let log = Rc::default();
        let fake = Fake {
            garbage: true,
            log: Rc::clone(&log),
            ..Default::default()
        };
        assert!(Air::connect(fake).is_err());
        let log = log.borrow();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0][3], OP_READ);
    }

    #[test]
    fn waits_while_busy() {
        let fake = |busy| Fake {
            busy,
            ..Default::default()
        };
        assert!(!Air::connect(fake(2)).unwrap().used_session());
        assert!(Air::connect(fake(100)).is_err());
    }

    #[test]
    fn session_is_opened_only_when_needed_and_closed() {
        let log = Rc::default();
        let fake = Fake {
            needs_session: true,
            log: Rc::clone(&log),
            ..Default::default()
        };
        assert!(Air::connect(fake).unwrap().used_session());
        let log = log.borrow();
        let last = log.last().unwrap();
        assert_eq!(last[2..9], [CMD_SESSION, OP_SELECT, 4, 0, 0, 0, 0xff]);
    }

    #[test]
    fn selectors_never_carry_more_than_an_address() {
        let log = Rc::default();
        let mut m = Air::connect(Fake {
            log: Rc::clone(&log),
            ..Default::default()
        })
        .unwrap();
        m.settings(1).unwrap();
        m.buttons(1).unwrap();
        m.macro_slot(1, 3).unwrap();
        drop(m);
        for r in log.borrow().iter().filter(|r| r[3] == OP_SELECT) {
            let expected = match r[2] {
                CMD_SETTINGS | CMD_BUTTONS => 2,
                CMD_MACRO => 3,
                other => panic!("unexpected select for {other:#x}"),
            };
            assert_eq!(r[4], expected);
        }
    }

    #[test]
    fn refuses_settings_of_the_ultra() {
        let mut mouse = Air::connect(Fake::default()).unwrap();
        let data = crate::samples::ultra_settings();
        let settings = Settings::new(data).unwrap();
        let error = mouse.write_settings(2, &settings).unwrap_err();
        assert!(error.to_string().contains("another mouse"));
    }

    #[test]
    fn works_as_any_mouse() {
        let mut mouse: Box<dyn Mouse> = Box::new(Air::connect(Fake::default()).unwrap());
        let state = mouse.state().unwrap();
        assert_eq!(
            (state.profile, state.enabled, state.battery),
            (2, 5, Some(1))
        );
        assert!(mouse.set_profile(3).unwrap() && !mouse.set_profile(3).unwrap());
        mouse.write_block(Block::LiftOff, 0, &[1]).unwrap();
        assert_eq!(mouse.read_block(Block::LiftOff, 0).unwrap(), [1]);
        assert!(mouse.write_block(Block::LiftOff, 0, &[]).is_err());
        let table = mouse.read_block(Block::Buttons, 4).unwrap();
        let new = with_button(&table, 0, [0, 0, 1, 1]);
        mouse.write_block(Block::Buttons, 4, &new).unwrap();
        assert_eq!(mouse.read_block(Block::Buttons, 4).unwrap(), new);
        let ultra = crate::samples::ultra_settings();
        assert!(mouse.write_block(Block::Settings, 2, &ultra).is_err());

        let error = mouse.last_macro(&mut |_| {}).unwrap_err().to_string();
        assert!(error.contains("start the macro"), "{error}");
        let mut data = vec![0; MACRO_LEN];
        data[..5].copy_from_slice(&[8, 0x13, 4, 2, 7]);
        set_checksum(&mut data);
        let mut done = 0.0;
        mouse.write_macro(&data, &mut |part| done = part).unwrap();
        assert!((done - 1.0).abs() < 0.001);
        assert_eq!(mouse.last_macro(&mut |_| {}).unwrap(), data);
        assert!(mouse.has_macro(0, 0, &data).unwrap());
        assert_eq!(mouse.read_macro(0, 0, &mut |_| {}).unwrap(), Some(data));
        let values = mouse.values();
        assert!(values.len() == 7 && values.iter().all(|(_, v)| v.is_ok()));
        assert_eq!(values[6].0, "LiftOff", "as restoring looks for it");
    }
}
