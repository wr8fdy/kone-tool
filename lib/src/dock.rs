//! The lights of the charging dock. It is a USB device of its own, so none of
//! this needs the mouse.
//!
//! The lights are one 39-byte feature report. The dock has others, such as a
//! factory reset, so only this one can be sent.
//! Protocol notes: github.com/Keksuccino/Kone-XP-Air-Manager-MacOS.

use std::time::Duration;

use anyhow::{Result, bail, ensure};

pub const LEN: usize = 39;
pub const LIGHTS: usize = 4;
/// Where each light is, by its place in the record, row by row. The record goes
/// around the dock counter-clockwise, a quarter of the ring for each light.
pub const PLACES: [(usize, &str); LIGHTS] = [
    (0, "Top left"),
    (3, "Top right"),
    (1, "Bottom left"),
    (2, "Bottom right"),
];
pub const EFFECTS: [(u8, &str); 6] = [
    (1, "Steady"),
    (2, "Blink"),
    (3, "Breathing"),
    (4, "Heartbeat"),
    (9, "AIMO"),
    (10, "Colour wave"),
];

const REPORT: u8 = 2;
const STATUS: u8 = 4;
const STATUS_LEN: usize = 4;
const BUSY: u8 = 3;
const REJECTED: u8 = 2;
const DELAY: Duration = Duration::from_millis(50);
const POLLS: usize = 30;
const ATTEMPTS: usize = 3;

/// Each light has 8 bytes: effect, delay, brightness, an unknown one, red,
/// green, blue and another unknown one.
const FIRST: usize = 2;
const SIZE: usize = 8;
const EFFECT: usize = 0;
/// 0 is the fastest and 255 the slowest, tried with Blink on a real dock.
const DELAY_BYTE: usize = 1;
const BRIGHTNESS: usize = 2;
const COLOUR: usize = 4;

pub trait Transport {
    fn get(&mut self, report: u8, len: usize) -> Result<Vec<u8>>;
    fn set(&mut self, data: &[u8]) -> Result<()>;
    fn wait(&mut self, time: Duration);
}

/// Only the known fields can be changed; everything else stays as it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lights(Vec<u8>);

impl Lights {
    pub fn new(data: Vec<u8>) -> Result<Self> {
        ensure!(
            data.len() == LEN && data[0] == REPORT,
            "not a record of the dock's lights"
        );
        Ok(Self(data))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn effect(&self) -> u8 {
        self.0[FIRST + EFFECT]
    }

    pub fn set_effect(&mut self, effect: u8) {
        self.set_all(EFFECT, effect);
    }

    /// 255 is the fastest.
    pub fn speed(&self) -> u8 {
        u8::MAX - self.0[FIRST + DELAY_BYTE]
    }

    pub fn set_speed(&mut self, speed: u8) {
        self.set_all(DELAY_BYTE, u8::MAX - speed);
    }

    pub fn brightness(&self) -> u8 {
        self.0[FIRST + BRIGHTNESS]
    }

    pub fn set_brightness(&mut self, brightness: u8) {
        self.set_all(BRIGHTNESS, brightness);
    }

    /// Red, green and blue.
    pub fn light(&self, light: usize) -> [u8; 3] {
        let at = FIRST + SIZE * light + COLOUR;
        [self.0[at], self.0[at + 1], self.0[at + 2]]
    }

    pub fn set_light(&mut self, light: usize, rgb: [u8; 3]) {
        let at = FIRST + SIZE * light + COLOUR;
        self.0[at..at + 3].copy_from_slice(&rgb);
    }

    /// The dock stores these for each light, but Swarm keeps them the same.
    fn set_all(&mut self, field: usize, value: u8) {
        for light in 0..LIGHTS {
            self.0[FIRST + SIZE * light + field] = value;
        }
    }
}

pub fn read(dock: &mut impl Transport) -> Result<Lights> {
    Lights::new(dock.get(REPORT, LEN)?)
}

/// Writes the lights and reads them back. If anything goes wrong, the previous
/// ones are written again.
pub fn write(dock: &mut impl Transport, new: &Lights) -> Result<()> {
    let before = read(dock)?;
    if before == *new {
        return Ok(());
    }
    let Err(error) = try_write(dock, new) else {
        return Ok(());
    };
    for _ in 0..ATTEMPTS {
        if try_write(dock, &before).is_ok() {
            return Err(error.context("write failed; the dock's previous lights were restored"));
        }
    }
    Err(error.context(
        "write failed AND the dock's previous lights could not be restored; \
         use restore-dock with the backup",
    ))
}

fn try_write(dock: &mut impl Transport, lights: &Lights) -> Result<()> {
    dock.set(lights.bytes())?;
    finish(dock)?;
    ensure!(
        read(dock)? == *lights,
        "the dock returned different data than was written"
    );
    Ok(())
}

fn finish(dock: &mut impl Transport) -> Result<()> {
    for _ in 0..POLLS {
        dock.wait(DELAY);
        match dock.get(STATUS, STATUS_LEN)?.get(1) {
            Some(&BUSY) => {}
            Some(&REJECTED) => bail!("the dock rejected the write"),
            Some(_) => return Ok(()),
            None => bail!("the dock returned no status"),
        }
    }
    bail!("the dock didn't finish the write")
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The factory setting, from the protocol notes.
    pub fn factory() -> Vec<u8> {
        let mut data = vec![REPORT, 0];
        for rgb in [[255, 0, 0], [125, 0, 0], [255, 255, 0], [0, 125, 255]] {
            data.extend([9, 18, 255, 0, rgb[0], rgb[1], rgb[2], 0]);
        }
        data.resize(LEN, 0);
        data
    }

    struct Fake {
        held: Vec<u8>,
        sets: usize,
        busy: usize,
        reject: usize,
        corrupt: usize,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                held: factory(),
                sets: 0,
                busy: 0,
                reject: 0,
                corrupt: 0,
            }
        }
    }

    impl Transport for Fake {
        fn get(&mut self, report: u8, len: usize) -> Result<Vec<u8>> {
            if report == REPORT {
                assert_eq!(len, LEN);
                return Ok(self.held.clone());
            }
            assert_eq!((report, len), (STATUS, STATUS_LEN));
            let take = |n: &mut usize| std::mem::replace(n, n.saturating_sub(1)) > 0;
            let status = if take(&mut self.busy) {
                BUSY
            } else if take(&mut self.reject) {
                REJECTED
            } else {
                1
            };
            Ok(vec![STATUS, status, 0, 0])
        }

        fn set(&mut self, data: &[u8]) -> Result<()> {
            assert_eq!((data.len(), data[0]), (LEN, REPORT), "nothing else is safe");
            self.held = data.to_vec();
            self.sets += 1;
            if self.corrupt > 0 {
                self.corrupt -= 1;
                self.held[20] ^= 0xff;
            }
            Ok(())
        }

        fn wait(&mut self, _: Duration) {}
    }

    #[test]
    fn changes_only_known_fields() {
        let old = Lights::new(factory()).unwrap();
        let mut new = old.clone();
        new.set_effect(1);
        new.set_speed(3);
        new.set_brightness(99);
        new.set_light(3, [1, 2, 3]);
        assert_eq!((new.effect(), new.speed(), new.brightness()), (1, 3, 99));
        assert_eq!(new.bytes()[3], 252, "stored as a delay");
        assert_eq!((new.light(2), new.light(3)), ([255, 255, 0], [1, 2, 3]));
        let changed: Vec<_> = (0..LEN)
            .filter(|&i| old.bytes()[i] != new.bytes()[i])
            .collect();
        let expected = [2, 3, 4, 10, 11, 12, 18, 19, 20, 26, 27, 28, 30, 31, 32];
        assert_eq!(changed, expected);
        assert!(Lights::new(vec![5; LEN]).is_err());
        assert!(Lights::new(vec![REPORT; 3]).is_err());
    }

    #[test]
    fn writes_once_or_puts_the_old_lights_back() {
        let mut new = Lights::new(factory()).unwrap();
        let mut dock = Fake::new();
        write(&mut dock, &new).unwrap();
        assert_eq!(dock.sets, 0, "nothing to change");
        new.set_effect(1);
        dock.busy = 5;
        write(&mut dock, &new).unwrap();
        assert_eq!((dock.sets, dock.held.as_slice()), (1, new.bytes()));

        for (reject, corrupt, busy) in [(1, 0, 0), (0, 1, 0), (0, 0, POLLS)] {
            let mut dock = Fake {
                reject,
                corrupt,
                busy,
                ..Fake::new()
            };
            let error = write(&mut dock, &new).unwrap_err();
            assert!(format!("{error:#}").contains("were restored"), "{error:#}");
            assert_eq!(dock.held, factory());
        }
        let mut dock = Fake {
            corrupt: 100,
            ..Fake::new()
        };
        let error = write(&mut dock, &new).unwrap_err();
        assert!(format!("{error:#}").contains("could not be restored"));
    }
}
