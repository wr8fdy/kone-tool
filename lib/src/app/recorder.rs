//! Turns what is typed in a window into the steps of a macro.

use std::time::Instant;

use crate::decode::key_name;
use crate::timers::Step;

/// More would hardly fit in the mouse.
const MAX_STEPS: usize = 470;
/// Before the first key, so also between two rounds of a loop.
const LEAD_MS: u32 = 100;

#[derive(Default)]
pub struct Recorder {
    steps: Vec<Step>,
    held: Vec<u8>,
    /// Time of the first event, and ms from there to the last one.
    start: Option<Instant>,
    last: u64,
    /// The last key can't be stored in a macro.
    pub strange: bool,
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns false once nothing more fits.
    pub fn add(&mut self, key: u8, down: bool, at: Instant) -> bool {
        let held = self.held.iter().position(|&k| k == key);
        match (held, down) {
            // A repeated press, or the release of a key pressed before.
            (Some(_), true) | (None, false) => return true,
            (Some(i), false) => {
                self.held.remove(i);
            }
            (None, true) => self.held.push(key),
        }
        self.strange = false;
        let start = *self.start.get_or_insert(at);
        let now = at.saturating_duration_since(start).as_millis() as u64;
        let now = now.max(self.last);
        let after_ms = if self.steps.is_empty() {
            LEAD_MS
        } else {
            u32::try_from(now - self.last).unwrap_or(u32::MAX)
        };
        self.last = now;
        self.steps.push(Step {
            key: key_name(key),
            down,
            after_ms,
        });
        self.steps.len() + self.held.len() < MAX_STEPS
    }

    /// Keys can be released outside the window, where nobody sees it.
    pub fn release_all(&mut self, at: Instant) {
        for key in self.held.clone() {
            self.add(key, false, at);
        }
    }

    pub fn finish(mut self, at: Instant) -> Vec<Step> {
        self.release_all(at);
        self.steps
    }

    pub fn summary(&self) -> String {
        let presses = self.steps.iter().filter(|s| s.down);
        let mut keys: Vec<&str> = presses
            .clone()
            .rev()
            .map(|s| s.key.as_str())
            .take(12)
            .collect();
        keys.reverse();
        match presses.count() {
            0 => "Press the keys as the macro should.".into(),
            n if n > keys.len() => format!("{n} presses: ... {}", keys.join("  ")),
            n => format!("{n} presses: {}", keys.join("  ")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn keeps_the_timing_and_releases_everything() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut r = Recorder::new();
        // Released, but pressed before the recording started.
        r.add(0x28, false, at(0));
        r.add(0xe1, true, at(1000));
        r.add(0x04, true, at(1050));
        r.add(0x04, true, at(1060));
        r.add(0x04, false, at(1130));
        let steps = r.finish(at(1500));
        let steps: Vec<_> = steps
            .iter()
            .map(|s| (s.key.as_str(), s.down, s.after_ms))
            .collect();
        assert_eq!(
            steps,
            [
                ("LShift", true, 100),
                ("A", true, 50),
                ("A", false, 80),
                ("LShift", false, 370)
            ]
        );
    }

    #[test]
    fn stops_when_the_mouse_is_full() {
        let mut r = Recorder::new();
        let now = Instant::now();
        while r.add(4, r.held.is_empty(), now) {}
        assert!(r.finish(now).len() <= MAX_STEPS + 1);
    }
}
