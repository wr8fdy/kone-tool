//! Macro files: several repeating keys, combined into one looping macro,
//! because the mouse runs only one macro at a time.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::actions::{MACRO_HOLD, MACRO_ONCE, MACRO_TOGGLE, Record};
use crate::decode::{
    EVENTS_LEN, Event, Macro, Pause, Playback, TICKS_PER_SECOND, key_code, key_name,
};
use crate::model::Model;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroFile {
    pub name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default, skip_serializing_if = "Play::is_default")]
    pub play: Play,
    /// Keys that repeat, each at its own pace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timers: Vec<Timer>,
    /// Or an exact sequence, which is then looped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<Step>,
    /// Pause after the last of these events, before they start again.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub end_ms: u32,
    /// Or keys pressed in turn, with uneven pauses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub random: Option<Random>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// How the button runs the macro. The mouse needs this in two places: in the
/// macro, whether it loops, and in the button's own record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Play {
    /// Press to start the loop, press again to stop it.
    #[default]
    Toggle,
    /// Loop while the button is held.
    Hold,
    /// One round per press.
    Once,
}

impl Play {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// What the macro says about it on this mouse.
    pub fn playback(self, model: Model) -> Playback {
        match self {
            Self::Toggle if model.spec().toggle_in_macro => Playback::UntilPressed,
            Self::Toggle | Self::Hold => Playback::WhilePressed,
            Self::Once => Playback::Repeat(1),
        }
    }

    pub fn button(self, model: Model) -> Record {
        match self {
            Self::Toggle if model.spec().toggle_in_macro => MACRO_ONCE,
            Self::Toggle => MACRO_TOGGLE,
            Self::Hold => MACRO_HOLD,
            Self::Once => MACRO_ONCE,
        }
    }
}

/// The mouse can't pick random numbers, so the pauses are picked here and the
/// macro's memory is filled with as many rounds as fit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Random {
    pub keys: Vec<String>,
    /// From one key press to the next.
    pub min_ms: u32,
    pub max_ms: u32,
    /// The same file always gives the same macro, so that it can be verified.
    /// Another seed gives other pauses.
    #[serde(default)]
    pub seed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub key: String,
    pub down: bool,
    /// Pause before this event.
    pub after_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// SplitMix64: a small generator, good enough for pauses.
fn pick(state: &mut u64, min: u32, max: u32) -> u32 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    min + (z % u64::from(max - min + 1)) as u32
}

impl Random {
    fn events(&self) -> Result<Vec<Event>> {
        let (min_ms, max_ms) = (self.min_ms, self.max_ms);
        ensure!(min_ms >= 20, "min_ms must be 20 or more");
        ensure!(max_ms <= 60_000, "max_ms must be 60000 or less");
        // Rounded inwards, so that no pause leaves the range.
        let min = (min_ms * TICKS_PER_SECOND).div_ceil(1000);
        let max = max_ms * TICKS_PER_SECOND / 1000;
        ensure!(min < max, "max_ms must be larger than min_ms");
        ensure!(!self.keys.is_empty(), "random needs at least one key");
        let mut keys = Vec::new();
        for k in &self.keys {
            keys.push(key_code(k).with_context(|| format!("unknown key {k:?}"))?);
        }

        let size = |p: Pause| if p.long > 0 { 6 } else { 2 };
        let mut state = self.seed;
        let mut used = 0;
        let mut events = Vec::new();
        // The pause after the last release goes before the first press.
        let mut rest = None;
        'full: loop {
            let mut round = Vec::new();
            for &key in &keys {
                let every = pick(&mut state, min, max);
                let longest = (min / 2).min(31);
                let hold = pick(&mut state, longest.div_ceil(2), longest);
                let hold = Pause::from_ticks(hold).context("key press too short")?;
                let wait = Pause::from_ticks(every - hold.ticks()).context("pause too short")?;
                used += size(hold) + size(wait);
                if used > EVENTS_LEN - 2 {
                    break 'full;
                }
                round.push((key, hold, wait));
            }
            for (key, hold, wait) in round {
                events.push((rest.replace(wait), true, key));
                events.push((Some(hold), false, key));
            }
        }
        let last = rest.context("too many keys")?;
        Ok(events
            .into_iter()
            .map(|(pause, pressed, key)| Event {
                pause: pause.unwrap_or(last),
                pressed,
                key,
            })
            .collect())
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Reads "1 every 100 ms and 2 every 5 s". Other words are ignored.
pub fn timers_from_text(text: &str) -> Result<Vec<Timer>> {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|w| !w.is_empty())
        .collect();
    let mut timers = Vec::new();
    for (i, _) in words
        .iter()
        .enumerate()
        .filter(|(_, w)| w.eq_ignore_ascii_case("every"))
    {
        let key = i.checked_sub(1).map(|k| words[k]).unwrap_or_default();
        let code =
            key_code(key).with_context(|| format!("unknown key {key:?} before \"every\""))?;
        let amount = words.get(i + 1).copied().unwrap_or_default();
        let split = amount
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(amount.len());
        let (number, unit) = amount.split_at(split);
        let unit = match unit {
            "" => words.get(i + 2).copied().unwrap_or_default(),
            unit => unit,
        };
        let scale = match unit.trim_end_matches('.').to_lowercase().as_str() {
            "ms" | "millisecond" | "milliseconds" => 1.0,
            "s" | "sec" | "second" | "seconds" => 1000.0,
            _ => bail!("write ms or s after the time for {key}"),
        };
        let number: f64 = number
            .parse()
            .with_context(|| format!("no time after \"{key} every\""))?;
        let every_ms = (number * scale).round();
        ensure!(
            (20.0..=3_600_000.0).contains(&every_ms),
            "{key}: use 20 ms to an hour"
        );
        timers.push(Timer {
            key: key_name(code),
            every_ms: every_ms as u32,
        });
    }
    ensure!(
        !timers.is_empty(),
        "write it like \"1 every 100 ms and 2 every 5 s\""
    );
    Ok(timers)
}

impl MacroFile {
    pub fn with_timers(name: &str, timers: Vec<Timer>) -> Self {
        Self {
            name: name.into(),
            group: "kone-tool".into(),
            timers,
            ..Self::default()
        }
    }

    pub fn build(&self) -> Result<Macro> {
        let mut events = match (&self.random, self.timers.len(), self.events.len()) {
            (Some(random), 0, 0) => random.events()?,
            (None, 1.., 0) => self.combine_timers()?,
            (None, 0, 1..) => self.sequence()?,
            _ => bail!("a macro file needs exactly one of timers, events or random"),
        };
        // The first pause continues the rhythm across the loop. Without a loop it
        // would only delay the first key. Exact steps are left as they are.
        if self.play == Play::Once
            && self.events.is_empty()
            && let Some(first) = events.first_mut()
        {
            first.pause = Pause::from_ticks(1).context("no pause")?;
        }
        Ok(Macro {
            header_lost: false,
            group: self.group.clone(),
            name: self.name.clone(),
            // `app::macros` changes it for the others.
            playback: self.play.playback(Model::Air),
            events,
            tail: 0,
        })
    }

    fn sequence(&self) -> Result<Vec<Event>> {
        let mut held = Vec::new();
        let mut events = Vec::new();
        // The moment in ms, and in the ticks used so far.
        let mut time = 0;
        let mut used = 0;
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
            time += u64::from(s.after_ms);
            // The mouse needs a tick between two events.
            let now = to_ticks(time).max(used + 1);
            events.push(Event {
                pause: pause(used, now)
                    .with_context(|| format!("after_ms {} for {}", s.after_ms, s.key))?,
                pressed: s.down,
                key,
            });
            used = now;
        }
        ensure!(held.is_empty(), "a key is never released");
        // The mouse has a place for a pause after the last event, but whether it
        // waits there isn't known. Before the first event it does.
        if self.play != Play::Once
            && self.end_ms > 0
            && let Some(first) = events.first_mut()
        {
            let end = to_ticks(time + u64::from(self.end_ms)).saturating_sub(used);
            first.pause = pause(0, u64::from(first.pause.ticks()) + end).context("end_ms")?;
        }
        Ok(events)
    }

    /// The exact steps of any macro, to edit them. Every pause keeps its length
    /// on the mouse.
    pub fn from_macro(m: &Macro) -> Result<Self> {
        ensure!(!m.header_lost, "the start of this macro is missing");
        let play = match m.playback {
            Playback::WhilePressed | Playback::UntilPressed => Play::Toggle,
            Playback::Repeat(1) => Play::Once,
            _ => bail!("a macro that {} can't be edited", m.playback),
        };
        let to_ms = |ticks: u64| (ticks * 1000 + 256) / u64::from(TICKS_PER_SECOND);
        let mut ticks = 0;
        // Differences between rounded moments, so that errors don't add up.
        let mut next = |more: u32| -> Result<u32> {
            let before = to_ms(ticks);
            ticks += u64::from(more);
            Ok(u32::try_from(to_ms(ticks) - before)?)
        };
        let mut events = Vec::new();
        for e in &m.events {
            events.push(Step {
                key: key_name(e.key),
                down: e.pressed,
                after_ms: next(e.pause.ticks())?,
            });
        }
        let file = Self {
            name: m.name.clone(),
            group: m.group.clone(),
            play,
            events,
            end_ms: next(m.tail_ticks())?,
            ..Self::default()
        };
        file.build()?;
        Ok(file)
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
            timers: timers
                .iter()
                .map(|&(key, every_ms)| Timer {
                    key: key.into(),
                    every_ms,
                })
                .collect(),
            ..MacroFile::default()
        }
        .build()
    }

    #[test]
    fn example_keeps_both_rhythms() {
        let file: MacroFile =
            serde_json::from_str(include_str!("../../examples/one-and-two.json")).unwrap();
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
    fn random_pauses_stay_in_range() {
        let text = include_str!("../../examples/random.json");
        let mut file: MacroFile = serde_json::from_str(text).unwrap();
        let m = file.build().unwrap();
        assert_eq!(file.build().unwrap(), m);
        assert_eq!(Macro::decode(&m.encode(4, 25).unwrap()).unwrap(), m);

        // Two rounds, to include the pause where the loop starts again.
        let mut at = 0;
        let mut presses = Vec::new();
        for e in m.events.iter().chain(&m.events) {
            at += e.pause.ticks();
            if e.pressed {
                presses.push((at, e.key));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for w in presses.windows(2) {
            assert_ne!(w[0].1, w[1].1, "keys must alternate");
            let ms = f64::from(w[1].0 - w[0].0) * 1000.0 / f64::from(TICKS_PER_SECOND);
            assert!((100.0..=150.0).contains(&ms), "{ms}");
            seen.insert(w[1].0 - w[0].0);
        }
        assert!(presses.len() > 200 && seen.len() > 20);

        file.random.as_mut().unwrap().seed = 1;
        assert_ne!(file.build().unwrap(), m);
        for (min, max) in [(10, 50), (100, 100), (150, 100), (100, 70_000)] {
            let random = file.random.as_mut().unwrap();
            (random.min_ms, random.max_ms) = (min, max);
            assert!(file.build().is_err());
        }
        // Every size must fit in the macro's memory.
        for (min, max) in [(20, 25), (20, 60), (60, 130), (1000, 60_000)] {
            for seed in 0..50 {
                let random = file.random.as_mut().unwrap();
                (random.min_ms, random.max_ms, random.seed) = (min, max, seed);
                file.build().unwrap().encode(0, 0).unwrap();
            }
        }
    }

    #[test]
    fn steps_can_follow_at_once_and_end_with_a_pause() {
        let text = r#"{"name":"x","events":[{"key":"LCtrl","down":true,"after_ms":0},{"key":"C","down":true,"after_ms":0},{"key":"C","down":false,"after_ms":100},{"key":"LCtrl","down":false,"after_ms":0}],"end_ms":1000}"#;
        let mut file: MacroFile = serde_json::from_str(text).unwrap();
        let ticks = |f: &MacroFile| -> Vec<u32> {
            let m = f.build().unwrap();
            m.events.iter().map(|e| e.pause.ticks()).collect()
        };
        // 100 ms are 51 ticks, counted from the start.
        assert_eq!(ticks(&file), [512, 1, 49, 1]);
        file.play = Play::Once;
        assert_eq!(ticks(&file), [1, 1, 49, 1]);
    }

    /// Uses the owner's own macros, which are not in the repository.
    #[test]
    fn any_macro_becomes_editable_without_changing_its_timing() {
        let mut all = vec![
            build(&[("1", 100), ("2", 5000)]).unwrap(),
            build(&[("1", 37), ("2", 37 * 7)]).unwrap(),
        ];
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/rescued-macros");
        for file in std::fs::read_dir(dir).into_iter().flatten() {
            let data = std::fs::read(file.unwrap().path()).unwrap();
            all.push(Macro::decode(&data).unwrap());
        }
        for m in all {
            let file = MacroFile::from_macro(&m).unwrap();
            let text = crate::script::to_text(&file);
            assert_eq!(crate::script::from_text(&text, &file).unwrap(), file);
            let again = file.build().unwrap();
            assert_eq!((&again.name, &again.group), (&m.name, &m.group));
            assert_eq!(again.playback, m.playback);
            let list = |m: &Macro, more: u32| -> Vec<(u8, bool, u32)> {
                let mut list: Vec<_> = m
                    .events
                    .iter()
                    .map(|e| (e.key, e.pressed, e.pause.ticks()))
                    .collect();
                list[0].2 += more;
                list
            };
            assert_eq!(list(&again, 0), list(&m, m.tail_ticks()));
        }
    }

    #[test]
    fn sequences_are_checked() {
        let parse = |s: &str| serde_json::from_str::<MacroFile>(s).unwrap().build();
        let m = parse(include_str!("../../examples/calibration.json")).unwrap();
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
    fn understands_descriptions() {
        let read = |t: &str| -> Vec<(String, u32)> {
            let timers = timers_from_text(t).unwrap();
            timers.into_iter().map(|t| (t.key, t.every_ms)).collect()
        };
        let both = [("1".to_string(), 100), ("2".to_string(), 5000)];
        assert_eq!(read("1 every 100 ms and 2 every 5 s"), both);
        assert_eq!(read("press 1 every 100ms, press 2 every 5s"), both);
        assert_eq!(read("q every 0.5 seconds"), [("Q".to_string(), 500)]);
        for bad in [
            "",
            "every 5 s",
            "1 every",
            "1 every 100",
            "1 every ms",
            "nope every 5 s",
            "1 every 5 ms",
            "1 every 1.2.3 s",
        ] {
            assert!(timers_from_text(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn plays_as_asked() {
        let read = |play: &str| {
            let text = format!(
                r#"{{"name":"x",{play}"timers":[{{"key":"1","every_ms":1000}},{{"key":"2","every_ms":2000}}]}}"#
            );
            serde_json::from_str::<MacroFile>(&text).unwrap()
        };
        for (text, loops, button) in [
            ("", [1, 0, 0, 0], [0, 1, 0x02, 0x07]),
            (r#""play":"toggle","#, [1, 0, 0, 0], [0, 1, 0x02, 0x07]),
            (r#""play":"hold","#, [1, 0, 0, 0], [0, 1, 0x01, 0x07]),
            (r#""play":"once","#, [0, 0, 1, 0], [0, 1, 0x00, 0x07]),
        ] {
            let file = read(text);
            let m = file.build().unwrap();
            assert_eq!(m.encode(0, 9).unwrap()[77..81], loops);
            assert_eq!(file.play.button(Model::Air), button);
            let first = m.events[0].pause.ms();
            assert_eq!(first < 5.0, file.play == Play::Once, "{first}");
            let saved = serde_json::to_string(&file).unwrap();
            assert_eq!(serde_json::from_str::<MacroFile>(&saved).unwrap(), file);
        }
    }

    #[test]
    fn files_survive_saving() {
        for text in [
            include_str!("../../examples/one-and-two.json"),
            include_str!("../../examples/random.json"),
            include_str!("../../examples/calibration.json"),
        ] {
            let file: MacroFile = serde_json::from_str(text).unwrap();
            let saved = serde_json::to_string(&file).unwrap();
            assert_eq!(serde_json::from_str::<MacroFile>(&saved).unwrap(), file);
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
