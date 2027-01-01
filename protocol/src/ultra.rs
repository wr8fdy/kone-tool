//! The Kone Pure Ultra, which has a protocol of its own.
//!
//! Every kind of data is a feature report. Settings and buttons exist once per
//! profile, and report 4 selects which one is read next. Selecting changes
//! nothing that is stored. Besides that, this module can only switch the profile
//! and send a whole record of settings, of buttons, or of one button's macro.
//! Each of them names its own place.
//! Protocol notes: docs/protocol/kain.md in github.com/crt0512/rockcat-swarm,
//! about the Kain 120, and the Pure Ultra driver in
//! github.com/eruption-project/eruption.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::actions::has_left_click;
use crate::actions::{MACRO_HOLD, MACRO_TOGGLE};
use crate::hid::{HidReports, Reports, contains};
use crate::model::{Model, Spec};
use crate::mouse::{Block, Mouse, Progress, State};
use crate::{MACRO_LEN, PROFILES, checksum_ok};

pub const SETTINGS_LEN: usize = 63;
pub const BUTTONS_LEN: usize = 77;

/// How its configuration interface starts: usage page 0xFF01 with report 4.
/// Another interface has a report 4 too, but not as a feature report.
const CONFIG: [u8; 9] = [0x06, 0x01, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x04];
/// Vendor usage page 0xFF02, where it announces changes.
const EVENTS: [u8; 3] = [0x06, 0x02, 0xff];

/// The limits of DPI and speed, and that the media keys don't work, are from the
/// Kain 120, which has the same records.
pub static SPEC: Spec = Spec {
    name: "Kone Pure Ultra",
    mark: Some("ultra"),

    wired: &[(0x1e7d, 0x2dd2)],
    receivers: &[],
    has_config: |descriptor| descriptor.starts_with(&CONFIG),
    has_events: |descriptor| contains(descriptor, &EVENTS),
    event_report: 0x03,
    open: |device| Ok(Box::new(Ultra(HidReports::open(&device.node)?))),

    inputs: &[
        "Left",
        "Right",
        "Middle",
        "Scroll up",
        "Scroll down",
        "Front thumb",
        "Rear thumb",
        "Front top",
        "Rear top",
    ],
    buttons_len: BUTTONS_LEN,
    media_keys: false,

    macro_slots: &[7, 8, 5, 6, 2, 16, 17, 14, 15, 11],
    // The other way round than on the Air.
    macro_toggle: MACRO_HOLD,
    macro_hold: MACRO_TOGGLE,
    play_in_macro: true,
    tells_macros: true,
    macro_seconds: None,

    settings_len: SETTINGS_LEN,
    dpi_max: 16_000,
    dpi_unit: 50,
    // It isn't known yet whether and where it has these.
    angle_snapping: false,
    lift_off: false,
    battery: false,

    effects: &[
        (1, "Steady"),
        (2, "Blink"),
        (3, "Breathing"),
        (4, "Heartbeat"),
        (9, "AIMO"),
        (10, "Colour wave"),
    ],
    max_speed: 11,
    // The record has two more, but no effect shows them.
    lights: &[(0, "Colour")],
    palette: true,
    switch_colour: None,
    idle_lights: false,
    dock: false,
};

const CONTROL: u8 = 4;
const CONTROL_LEN: usize = 4;
const MACRO: u8 = 8;
const BUSY: u8 = 3;
const REJECTED: u8 = 2;
const DELAY: Duration = Duration::from_millis(50);
const POLLS: usize = 30;
const ATTEMPTS: usize = 3;

/// Values that are read without selecting anything first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direct {
    /// `[5, 4, active profile from 0, number of profiles]`
    ActiveProfile,
    /// The firmware version times 100 is in byte 2.
    Info,
}

impl Direct {
    fn report(self) -> (u8, usize) {
        match self {
            Self::ActiveProfile => (5, 4),
            Self::Info => (9, 9),
        }
    }
}

/// The code that selects it, its report and its length.
fn report_of(what: Block) -> Result<(u8, u8, usize)> {
    match what {
        Block::Settings => Ok((0x80, 6, SETTINGS_LEN)),
        Block::Buttons => Ok((0x90, 7, BUTTONS_LEN)),
        Block::LiftOff => bail!("the lift-off distance of this mouse isn't known"),
    }
}

/// The mouse behind these reports.
pub struct Ultra<R: Reports>(pub R);

impl<R: Reports> Mouse for Ultra<R> {
    fn state(&mut self) -> Result<State> {
        let (profile, enabled) = active_profile(&mut self.0)?;
        Ok(State {
            profile,
            enabled,
            battery: None,
        })
    }

    fn set_profile(&mut self, profile: u8) -> Result<bool> {
        set_profile(&mut self.0, profile)
    }

    fn read_block(&mut self, what: Block, profile: u8) -> Result<Vec<u8>> {
        block(&mut self.0, what, profile)
    }

    fn write_block(&mut self, what: Block, profile: u8, new: &[u8]) -> Result<()> {
        write(&mut self.0, what, profile, new)
    }

    fn read_macro(&mut self, profile: u8, slot: u8, _: Progress) -> Result<Option<Vec<u8>>> {
        read_macro(&mut self.0, profile, slot)
    }

    fn values(&mut self) -> Vec<(String, Result<Vec<u8>>)> {
        let all = [Direct::Info, Direct::ActiveProfile];
        all.map(|what| (format!("{what:?}"), direct(&mut self.0, what)))
            .into()
    }

    fn write_macro(&mut self, data: &[u8], _: Progress) -> Result<()> {
        write_macro(&mut self.0, data)
    }
}

pub fn direct(mouse: &mut impl Reports, what: Direct) -> Result<Vec<u8>> {
    let (report, len) = what.report();
    let data = mouse.get(report, len)?;
    ensure!(
        data.len() == len && data[0] == report,
        "unexpected answer to report {report}: {data:02x?}"
    );
    Ok(data)
}

/// Fails unless the answer names this profile and has a valid checksum.
pub fn block(mouse: &mut impl Reports, what: Block, profile: u8) -> Result<Vec<u8>> {
    ensure!(profile < PROFILES, "there is no profile {profile}");
    let (code, report, len) = report_of(what)?;
    mouse.set(&[CONTROL, profile, code, 0])?;
    wait_ready(mouse).context("selecting what to read")?;
    let data = mouse.get(report, len)?;
    check(&data, what, profile)?;
    Ok(data)
}

fn check(data: &[u8], what: Block, profile: u8) -> Result<()> {
    let (_, report, len) = report_of(what)?;
    ensure!(
        data.len() == len && data[..3] == [report, len as u8, profile],
        "not the {what:?} of profile {}: {data:02x?}",
        profile + 1
    );
    ensure!(checksum_ok(data), "wrong checksum: {data:02x?}");
    Ok(())
}

/// Makes this profile, counted from 0, the active one. Returns false if it was.
pub fn set_profile(mouse: &mut impl Reports, profile: u8) -> Result<bool> {
    let (active, count) = active_profile(mouse)?;
    ensure!(profile < count, "profile {} is turned off", profile + 1);
    if active == profile {
        return Ok(false);
    }
    let (report, len) = Direct::ActiveProfile.report();
    mouse.set(&[report, len as u8, profile, count])?;
    wait_ready(mouse).context("switching the profile")?;
    let (active, _) = active_profile(mouse)?;
    ensure!(active == profile, "the mouse didn't switch the profile");
    Ok(true)
}

/// Writes a whole record and reads it back. If anything goes wrong, the previous
/// one is written again.
pub fn write(mouse: &mut impl Reports, what: Block, profile: u8, new: &[u8]) -> Result<()> {
    check(new, what, profile)?;
    ensure!(
        what != Block::Buttons || has_left_click(new),
        "profile {} would have no left click",
        profile + 1
    );
    let before = block(mouse, what, profile)?;
    if before == new {
        return Ok(());
    }
    let Err(error) = try_write(mouse, what, profile, new) else {
        return Ok(());
    };
    for _ in 0..ATTEMPTS {
        if try_write(mouse, what, profile, &before).is_ok() {
            return Err(error.context("write failed; the previous data was restored"));
        }
    }
    Err(error.context("write failed AND the previous data could not be restored"))
}

fn try_write(mouse: &mut impl Reports, what: Block, profile: u8, data: &[u8]) -> Result<()> {
    mouse.set(data)?;
    wait_ready(mouse).context("writing")?;
    ensure!(
        block(mouse, what, profile)? == data,
        "the mouse returned different data than was written"
    );
    Ok(())
}

/// The macro stored for a button, whether or not the button runs it.
pub fn read_macro(mouse: &mut impl Reports, profile: u8, slot: u8) -> Result<Option<Vec<u8>>> {
    ensure!(
        profile < PROFILES && slot < 2 * Model::Ultra.inputs(),
        "there is no button {slot} in profile {profile}"
    );
    mouse.set(&[CONTROL, profile, slot, 0])?;
    wait_ready(mouse).context("selecting the macro")?;
    let data = mouse.get(MACRO, MACRO_LEN)?;
    if data.len() == MACRO_LEN && data.iter().all(|b| *b == 0xff) {
        return Ok(None);
    }
    ensure!(
        macro_place(&data)? == (profile, slot),
        "the mouse returned the macro of another button"
    );
    Ok(Some(data))
}

/// The profile and the button that a valid record belongs to.
fn macro_place(data: &[u8]) -> Result<(u8, u8)> {
    ensure!(
        data.len() == MACRO_LEN && data[..3] == [MACRO, 0x13, 0x04] && checksum_ok(data),
        "not a macro"
    );
    Ok((data[3], data[4]))
}

/// Writes a macro to the place it names and reads it back. If anything goes
/// wrong, the previous one is written again. There is no way to empty a slot.
pub fn write_macro(mouse: &mut impl Reports, new: &[u8]) -> Result<()> {
    let (profile, slot) = macro_place(new)?;
    let before = read_macro(mouse, profile, slot)?;
    if before.as_deref() == Some(new) {
        return Ok(());
    }
    let mut attempt = |data: &[u8]| {
        mouse.set(data)?;
        wait_ready(mouse).context("writing the macro")?;
        ensure!(
            read_macro(mouse, profile, slot)?.as_deref() == Some(data),
            "the mouse returned a different macro than was written"
        );
        Ok(())
    };
    let Err(error) = attempt(new) else {
        return Ok(());
    };
    let Some(before) = before else {
        return Err(error);
    };
    for _ in 0..ATTEMPTS {
        if attempt(&before).is_ok() {
            return Err(error.context("write failed; the previous macro was restored"));
        }
    }
    Err(error.context("write failed AND the previous macro could not be restored"))
}

/// The active profile, counted from 0, and the number of profiles.
pub fn active_profile(mouse: &mut impl Reports) -> Result<(u8, u8)> {
    let data = direct(mouse, Direct::ActiveProfile)?;
    let (active, count) = (data[2], data[3]);
    ensure!(
        active < count && count <= PROFILES,
        "unexpected profile state {data:02x?}"
    );
    Ok((active, count))
}

fn wait_ready(mouse: &mut impl Reports) -> Result<()> {
    for _ in 0..POLLS {
        mouse.wait(DELAY);
        match mouse.get(CONTROL, CONTROL_LEN)?.get(1) {
            Some(&BUSY) => {}
            Some(&REJECTED) => bail!("the mouse rejected the request"),
            Some(_) => return Ok(()),
            None => bail!("the mouse returned no status"),
        }
    }
    bail!("the mouse stays busy")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{set_checksum, with_button};

    #[derive(Default)]
    struct Fake {
        selected: [u8; 2],
        sent: Vec<Vec<u8>>,
        busy: usize,
        reject: bool,
        corrupt: bool,
        /// Answers for this profile, whichever was selected.
        stuck: Option<u8>,
    }

    impl Reports for Fake {
        fn get(&mut self, report: u8, len: usize) -> Result<Vec<u8>> {
            let mut data = vec![0; len];
            data[0] = report;
            if report == CONTROL {
                data[1] = match self {
                    Self { reject: true, .. } => REJECTED,
                    Self { busy: 0, .. } => 1,
                    _ => {
                        self.busy -= 1;
                        BUSY
                    }
                };
                return Ok(data);
            }
            let code = if report == 6 { 0x80 } else { 0x90 };
            assert_eq!(self.selected[1], code, "the wrong kind was selected");
            data[1] = len as u8;
            data[2] = self.stuck.unwrap_or(self.selected[0]);
            set_checksum(&mut data);
            data[10] ^= u8::from(self.corrupt);
            Ok(data)
        }

        fn set(&mut self, data: &[u8]) -> Result<()> {
            self.selected = [data[1], data[2]];
            self.sent.push(data.to_vec());
            Ok(())
        }

        fn wait(&mut self, _: Duration) {}
    }

    #[test]
    fn selects_and_reads_each_block() {
        let mut mouse = Fake {
            busy: 2,
            ..Default::default()
        };
        let settings = block(&mut mouse, Block::Settings, 1).unwrap();
        assert_eq!(settings[..3], [6, 63, 1]);
        let buttons = block(&mut mouse, Block::Buttons, 4).unwrap();
        assert_eq!(buttons[..3], [7, 77, 4]);
        assert_eq!(mouse.sent, [[4, 1, 0x80, 0], [4, 4, 0x90, 0]]);
    }

    #[test]
    fn refuses_bad_answers() {
        let fails = |mut mouse: Fake| block(&mut mouse, Block::Settings, 0).is_err();
        assert!(!fails(Fake::default()));
        assert!(fails(Fake {
            reject: true,
            ..Default::default()
        }));
        assert!(fails(Fake {
            busy: POLLS,
            ..Default::default()
        }));
        assert!(fails(Fake {
            corrupt: true,
            ..Default::default()
        }));
        assert!(fails(Fake {
            stuck: Some(3),
            ..Default::default()
        }));
        let mut mouse = Fake::default();
        assert!(block(&mut mouse, Block::Buttons, PROFILES).is_err());
        assert!(mouse.sent.is_empty());
    }

    /// Holds the buttons of profile 5, and spoils the next `bad` writes.
    struct Holding {
        held: Vec<u8>,
        bad: usize,
        writes: usize,
    }

    impl Reports for Holding {
        fn get(&mut self, report: u8, _: usize) -> Result<Vec<u8>> {
            Ok(match report {
                CONTROL => vec![CONTROL, 1, 0, 0],
                _ => self.held.clone(),
            })
        }

        fn set(&mut self, data: &[u8]) -> Result<()> {
            if data[0] != CONTROL {
                self.writes += 1;
                self.held = data.to_vec();
                if self.bad > 0 {
                    self.bad -= 1;
                    self.held[20] ^= 1;
                    set_checksum(&mut self.held);
                }
            }
            Ok(())
        }

        fn wait(&mut self, _: Duration) {}
    }

    #[test]
    fn writes_checks_and_restores() {
        let table = |slot, record| {
            let mut t = vec![0; BUTTONS_LEN];
            t[..3].copy_from_slice(&[7, BUTTONS_LEN as u8, 4]);
            with_button(&with_button(&t, 0, [0, 0, 1, 1]), slot, record)
        };
        let old = table(1, [0, 0, 2, 1]);
        let new = with_button(&old, 17, [0, 0x49, 0, 6]);
        for (bad, ok, held, writes) in
            [(0, true, &new, 1), (1, false, &old, 2), (2, false, &old, 3)]
        {
            let mut mouse = Holding {
                held: old.clone(),
                bad,
                writes: 0,
            };
            assert_eq!(write(&mut mouse, Block::Buttons, 4, &new).is_ok(), ok);
            assert_eq!((&mouse.held, mouse.writes), (held, writes));
        }
        let mut mouse = Holding {
            held: old.clone(),
            bad: 0,
            writes: 0,
        };
        write(&mut mouse, Block::Buttons, 4, &old).unwrap();
        // Another profile, damaged, and without a left click.
        assert!(write(&mut mouse, Block::Buttons, 3, &new).is_err());
        assert!(write(&mut mouse, Block::Buttons, 4, &new[1..]).is_err());
        let no_click = with_button(&old, 0, [0; 4]);
        assert!(write(&mut mouse, Block::Buttons, 4, &no_click).is_err());
        assert_eq!(mouse.writes, 0);
    }

    /// Holds one macro, and spoils the next `bad` writes.
    struct Slot(Vec<u8>, usize, Vec<Vec<u8>>);

    impl Reports for Slot {
        fn get(&mut self, report: u8, _: usize) -> Result<Vec<u8>> {
            Ok(match report {
                CONTROL => vec![CONTROL, 1, 0, 0],
                _ => self.0.clone(),
            })
        }

        fn set(&mut self, data: &[u8]) -> Result<()> {
            if data[0] == CONTROL {
                self.2.push(data.to_vec());
            } else {
                self.0 = data.to_vec();
                if self.1 > 0 {
                    self.1 -= 1;
                    self.0[90] ^= 1;
                }
            }
            Ok(())
        }

        fn wait(&mut self, _: Duration) {}
    }

    #[test]
    fn reads_and_writes_macros() {
        let of = |slot, mark| {
            let mut data = vec![0; MACRO_LEN];
            data[..5].copy_from_slice(&[8, 0x13, 4, 2, slot]);
            data[45] = mark;
            set_checksum(&mut data);
            data
        };
        let empty = || Slot(vec![0xff; MACRO_LEN], 0, vec![]);
        let mut mouse = empty();
        assert_eq!(read_macro(&mut mouse, 2, 17).unwrap(), None);
        assert_eq!(mouse.2, [[4, 2, 17, 0]]);
        write_macro(&mut mouse, &of(17, 1)).unwrap();
        assert_eq!(read_macro(&mut mouse, 2, 17).unwrap(), Some(of(17, 1)));
        assert!(read_macro(&mut mouse, 2, 16).is_err(), "of another button");

        mouse.1 = 2;
        assert!(write_macro(&mut mouse, &of(17, 2)).is_err());
        assert_eq!(mouse.0, of(17, 1), "restored");

        let mut mouse = empty();
        assert!(write_macro(&mut mouse, &of(18, 1)).is_err());
        assert!(write_macro(&mut mouse, &of(17, 1)[1..]).is_err());
        assert!(mouse.0.iter().all(|b| *b == 0xff));
    }
}
