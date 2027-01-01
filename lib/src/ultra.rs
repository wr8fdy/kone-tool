//! The Kone Pure Ultra, which has a protocol of its own.
//!
//! Every kind of data is a feature report. Settings and buttons exist once per
//! profile, and report 4 selects which one is read next. Selecting changes
//! nothing that is stored. Besides that, this module can only switch the profile
//! and send a whole record of settings or buttons, which names its profile.
//! Protocol notes: docs/protocol/kain.md in github.com/crt0512/rockcat-swarm,
//! about the Kain 120, and the Pure Ultra driver in
//! github.com/eruption-project/eruption.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::actions::has_left_click;
use crate::dock::Transport;
use crate::protocol::{PROFILES, checksum_ok};

pub const SETTINGS_LEN: usize = 63;
pub const BUTTONS_LEN: usize = 77;

const CONTROL: u8 = 4;
const CONTROL_LEN: usize = 4;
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

/// What exists once per profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Settings,
    Buttons,
}

impl Block {
    /// The code that selects it, its report and its length.
    fn report(self) -> (u8, u8, usize) {
        match self {
            Self::Settings => (0x80, 6, SETTINGS_LEN),
            Self::Buttons => (0x90, 7, BUTTONS_LEN),
        }
    }
}

pub fn direct(mouse: &mut impl Transport, what: Direct) -> Result<Vec<u8>> {
    let (report, len) = what.report();
    let data = mouse.get(report, len)?;
    ensure!(
        data.len() == len && data[0] == report,
        "unexpected answer to report {report}: {data:02x?}"
    );
    Ok(data)
}

/// Fails unless the answer names this profile and has a valid checksum.
pub fn block(mouse: &mut impl Transport, what: Block, profile: u8) -> Result<Vec<u8>> {
    ensure!(profile < PROFILES, "there is no profile {profile}");
    let (code, report, len) = what.report();
    mouse.set(&[CONTROL, profile, code, 0])?;
    wait_ready(mouse).context("selecting what to read")?;
    let data = mouse.get(report, len)?;
    check(&data, what, profile)?;
    Ok(data)
}

fn check(data: &[u8], what: Block, profile: u8) -> Result<()> {
    let (_, report, len) = what.report();
    ensure!(
        data.len() == len && data[..3] == [report, len as u8, profile],
        "not the {what:?} of profile {}: {data:02x?}",
        profile + 1
    );
    ensure!(checksum_ok(data), "wrong checksum: {data:02x?}");
    Ok(())
}

/// Makes this profile, counted from 0, the active one.
pub fn set_profile(mouse: &mut impl Transport, profile: u8) -> Result<()> {
    let (active, count) = active_profile(mouse)?;
    ensure!(profile < count, "profile {} is turned off", profile + 1);
    if active == profile {
        return Ok(());
    }
    let (report, len) = Direct::ActiveProfile.report();
    mouse.set(&[report, len as u8, profile, count])?;
    wait_ready(mouse).context("switching the profile")?;
    let (active, _) = active_profile(mouse)?;
    ensure!(active == profile, "the mouse didn't switch the profile");
    Ok(())
}

/// Writes a whole record and reads it back. If anything goes wrong, the previous
/// one is written again.
pub fn write(mouse: &mut impl Transport, what: Block, profile: u8, new: &[u8]) -> Result<()> {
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

fn try_write(mouse: &mut impl Transport, what: Block, profile: u8, data: &[u8]) -> Result<()> {
    mouse.set(data)?;
    wait_ready(mouse).context("writing")?;
    ensure!(
        block(mouse, what, profile)? == data,
        "the mouse returned different data than was written"
    );
    Ok(())
}

/// The active profile, counted from 0, and the number of profiles.
pub fn active_profile(mouse: &mut impl Transport) -> Result<(u8, u8)> {
    let data = direct(mouse, Direct::ActiveProfile)?;
    let (active, count) = (data[2], data[3]);
    ensure!(
        active < count && count <= PROFILES,
        "unexpected profile state {data:02x?}"
    );
    Ok((active, count))
}

fn wait_ready(mouse: &mut impl Transport) -> Result<()> {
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
    use crate::protocol::{set_checksum, with_button};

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

    impl Transport for Fake {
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

    impl Transport for Holding {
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
}
