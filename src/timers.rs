//! Macro files: several repeating keys, combined into one looping macro,
//! because the mouse runs only one macro at a time.

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::decode::{Event, Macro, Pause, Playback, TICKS_PER_SECOND, key_code};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroFile {
    pub name: String,
    #[serde(default)]
    pub group: String,
    /// Keys that repeat, each at its own pace.
    #[serde(default)]
    pub timers: Vec<Timer>,
    /// Or an exact sequence, which is then looped.
    #[serde(default)]
    pub events: Vec<Step>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub key: String,
    pub down: bool,
    /// Pause before this event.
    pub after_ms: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timer {
    pub key: String,
    pub every_ms: u32,
}

/// Rounds a moment, not a pause, so that rounding errors don't add up.
fn to_ticks(ms: u64) -> u64 {
    (ms * u64::from(TICKS_PER_SECOND) + 500) / 1000
}

fn pause(from: u64, to: u64) -> Result<Pause> {
    let ticks = u32::try_from(to.saturating_sub(from))?;
    Pause::from_ticks(ticks).context("a pause is too short or too long")
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl MacroFile {
    pub fn build(&self) -> Result<Macro> {
        ensure!(
            self.timers.is_empty() != self.events.is_empty(),
            "a macro file needs either timers or events"
        );
        let events = if self.events.is_empty() {
            self.combine_timers()?
        } else {
            self.sequence()?
        };
        Ok(Macro {
            header_lost: false,
            group: self.group.clone(),
            name: self.name.clone(),
            playback: Playback::WhilePressed,
            events,
            tail: 0,
        })
    }

    fn sequence(&self) -> Result<Vec<Event>> {
        let mut held = Vec::new();
        let mut events = Vec::new();
        let mut time = 0;
        for s in &self.events {
            let key = key_code(&s.key).with_context(|| format!("unknown key {:?}", s.key))?;
            ensure!(
                held.contains(&key) != s.down,
                "{} is pressed or released twice in a row",
                s.key
            );
            if s.down {
                held.push(key);
            } else {
                held.retain(|&k| k != key);
            }
            let before = time;
            time += u64::from(s.after_ms);
            events.push(Event {
                pause: pause(to_ticks(before), to_ticks(time))
                    .with_context(|| format!("after_ms {} for {}", s.after_ms, s.key))?,
                pressed: s.down,
                key,
            });
        }
        ensure!(held.is_empty(), "a key is never released");
        Ok(events)
    }

    /// The fastest key sets the rhythm; the others are pressed in its gaps.
    fn combine_timers(&self) -> Result<Vec<Event>> {
        let mut timers = self.timers.clone();
        timers.sort_by_key(|t| t.every_ms);
        let base = timers.first().context("a macro needs at least one timer")?;
        let period = base.every_ms;
        ensure!(period >= 20, "{period} ms is too fast; use 20 ms or more");

        let hold = period / 2;
        let others = timers.len() as u32 - 1;
        let share = (period - hold).checked_div(others).unwrap_or(period);
        ensure!(
            share >= 8,
            "too many keys to fit between presses of {}",
            base.key
        );

        let mut cycle = u64::from(period);
        for t in &timers {
            ensure!(
                t.every_ms % period == 0,
                "{} ms ({}) is not a multiple of {period} ms ({})",
                t.every_ms,
                t.key,
                base.key
            );
            let every = u64::from(t.every_ms);
            cycle = cycle / gcd(cycle, every) * every;
            ensure!(
                cycle <= 3_600_000,
                "the pattern takes over an hour to repeat"
            );
        }

        // (time, pressed, key)
        let mut moments = Vec::new();
        let mut keys = Vec::new();
        for (i, t) in (0u32..).zip(&timers) {
            let key = key_code(&t.key).with_context(|| format!("unknown key {:?}", t.key))?;
            ensure!(!keys.contains(&key), "{} is used twice", t.key);
            keys.push(key);
            let (start, length) = match i {
                0 => (0, hold),
                _ => (hold + (i - 1) * share + share / 4, share / 2),
            };
            for n in 0..cycle / u64::from(t.every_ms) {
                let at = n * u64::from(t.every_ms) + u64::from(start);
                moments.push((at, true, key));
                moments.push((at + u64::from(length), false, key));
            }
            ensure!(moments.len() <= 480, "too long: over 480 events");
        }
        moments.sort_unstable();

        // The pause after the last event goes before the first one, so that
        // the rhythm continues across the loop.
        let end = moments.last().context("no events")?.0;
        let mut events = Vec::new();
        let mut last = to_ticks(end);
        let mut shift = to_ticks(cycle);
        for (at, pressed, key) in moments {
            let now = to_ticks(at);
            events.push(Event {
                pause: pause(last, now + shift)?,
                pressed,
                key,
            });
            last = now;
            shift = 0;
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(timers: &[(&str, u32)]) -> Result<Macro> {
        MacroFile {
            name: "t".into(),
            group: String::new(),
            timers: timers
                .iter()
                .map(|&(key, every_ms)| Timer {
                    key: key.into(),
                    every_ms,
                })
                .collect(),
            events: Vec::new(),
        }
        .build()
    }

    #[test]
    fn example_keeps_both_rhythms() {
        let file: MacroFile =
            serde_json::from_str(include_str!("../examples/one-and-two.json")).unwrap();
        let m = file.build().unwrap();
        let mut at = 0;
        let (mut ones, mut twos) = (Vec::new(), Vec::new());
        for e in m.events.iter().chain(&m.events) {
            at += e.pause.ticks();
            match (e.pressed, e.key) {
                (true, 0x1e) => ones.push(at),
                (true, 0x1f) => twos.push(at),
                _ => {}
            }
        }
        assert_eq!((ones.len(), twos.len()), (100, 2));
        // 51.2 ticks are 100 ms, so single gaps may be one tick off.
        assert!(ones.windows(2).all(|w| (51..=52).contains(&(w[1] - w[0]))));
        assert_eq!(ones[50] - ones[0], 5 * TICKS_PER_SECOND);
        assert_eq!(twos[1] - twos[0], 5 * TICKS_PER_SECOND);
        let data = m.encode(4, 25).unwrap();
        assert_eq!(Macro::decode(&data).unwrap(), m);
    }

    #[test]
    fn sequences_are_checked() {
        let parse = |s: &str| serde_json::from_str::<MacroFile>(s).unwrap().build();
        let m = parse(include_str!("../examples/calibration.json")).unwrap();
        assert_eq!(m.events.len(), 18);
        assert_eq!(
            Macro::decode(&m.encode(4, 25).unwrap()).unwrap().name,
            m.name
        );
        for bad in [
            r#"{"name":"x","events":[{"key":"1","down":true,"after_ms":9}]}"#,
            r#"{"name":"x","events":[{"key":"1","down":false,"after_ms":9}]}"#,
            r#"{"name":"x"}"#,
        ] {
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn rejects_what_cannot_work() {
        assert!(build(&[]).is_err());
        assert!(build(&[("1", 0)]).is_err());
        assert!(build(&[("nope", 100)]).is_err());
        assert!(build(&[("1", 100), ("1", 200)]).is_err());
        assert!(build(&[("1", 100), ("2", 250)]).is_err());
        assert!(build(&[("1", 100), ("2", 60_000)]).is_err());
        assert!(build(&[("1", 100), ("2", 20_000)]).is_ok());
    }
}
