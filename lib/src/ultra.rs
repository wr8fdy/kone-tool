//! The Kone Pure Ultra, which has a protocol of its own. Only reading works yet.
//!
//! Every kind of data is a feature report. Settings and buttons exist once per
//! profile, and report 4 selects which one is read next. Selecting changes
//! nothing that is stored, and it is the only thing this module can send.
//! Protocol notes: docs/protocol/kain.md in github.com/crt0512/rockcat-swarm,
//! about the Kain 120, and the Pure Ultra driver in
//! github.com/eruption-project/eruption.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::dock::Transport;
use crate::protocol::{PROFILES, checksum_ok};

pub const SETTINGS_LEN: usize = 63;
pub const BUTTONS_LEN: usize = 77;

const EFFECT: usize = 30;
const BRIGHTNESS: usize = 32;
/// Three lights with 5 bytes each: a palette number, brightness, red, green, blue.
const LIGHT: usize = 36;
/// AIMO and the colour wave choose their colours by themselves.
const OWN_COLOURS: [u8; 2] = [9, 10];

const CONTROL: u8 = 4;
const CONTROL_LEN: usize = 4;
const BUSY: u8 = 3;
const REJECTED: u8 = 2;
const DELAY: Duration = Duration::from_millis(50);
const POLLS: usize = 30;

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
    ensure!(
        data.len() == len && data[..3] == [report, len as u8, profile],
        "unexpected answer to report {report}: {data:02x?}"
    );
    ensure!(checksum_ok(&data), "wrong checksum: {data:02x?}");
    Ok(data)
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

/// The colour to show for a profile's settings. `None` if the lights are off or
/// have no colour of their own.
pub fn main_colour(settings: &[u8]) -> Option<[u8; 3]> {
    if settings.len() != SETTINGS_LEN
        || settings[BRIGHTNESS] == 0
        || settings[EFFECT] == 0
        || OWN_COLOURS.contains(&settings[EFFECT])
    {
        return None;
    }
    let lights = settings[LIGHT..].chunks(5).take(3);
    let mut lit = lights.filter(|l| l[1] != 0).map(|l| [l[2], l[3], l[4]]);
    lit.find(|rgb| *rgb != [0; 3])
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
    use crate::protocol::set_checksum;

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
    fn finds_the_colour_of_the_lights() {
        // Read from a real one.
        let steady = "063f0406061f02080010001800200040000800100018002000400000000301\
            06ff0f000015ff0f0fff15ff0f0fff15ff0f0fff000000000000000000004109";
        let crate::backup::Hex(mut data) = steady.to_owned().try_into().unwrap();
        assert!(checksum_ok(&data));
        assert_eq!(main_colour(&data), Some([0x0f, 0x0f, 0xff]));
        data[EFFECT] = 9;
        assert_eq!(main_colour(&data), None);
        assert_eq!(main_colour(&[]), None);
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
}
