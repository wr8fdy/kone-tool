//! Macros as text, one action per line:
//!
//! ```text
//! wait 100          pause, in ms; "1.5 s" works too
//! press LShift
//! tap Q 50          press, 50 ms, release
//! release LShift
//! ```
//!
//! Or repeating keys, `1 every 100 ms`, or `random 100 to 150 ms: 1 2`.

use std::fmt::Write;

use anyhow::{Context, Result, bail, ensure};

use crate::decode::{key_code, key_name};
use crate::timers::{MacroFile, Random, Step, timers_from_text};

const TAP_MS: u32 = 50;

/// Names such as "key 0x99" have to be one word here.
fn word(key: &str) -> &str {
    key.strip_prefix("key ").unwrap_or(key)
}

pub fn to_text(file: &MacroFile) -> String {
    let mut out = String::new();
    // Writing to a string can't fail.
    for t in &file.timers {
        let _ = writeln!(out, "{} every {} ms", word(&t.key), t.every_ms);
    }
    if let Some(r) = &file.random {
        let keys: Vec<&str> = r.keys.iter().map(|k| word(k)).collect();
        let keys = keys.join(" ");
        let _ = writeln!(out, "random {} to {} ms: {keys}", r.min_ms, r.max_ms);
        if r.seed != 0 {
            let _ = writeln!(out, "seed {}", r.seed);
        }
    }
    let mut steps = file.events.iter().peekable();
    while let Some(s) = steps.next() {
        if s.after_ms > 0 {
            let _ = writeln!(out, "wait {}", s.after_ms);
        }
        let key = word(&s.key);
        let release = steps.next_if(|next| s.down && !next.down && next.key == s.key);
        let _ = match (release, s.down) {
            (Some(up), _) => writeln!(out, "tap {key} {}", up.after_ms),
            (None, true) => writeln!(out, "press {key}"),
            (None, false) => writeln!(out, "release {key}"),
        };
    }
    if file.end_ms > 0 {
        let _ = writeln!(out, "wait {}", file.end_ms);
    }
    out
}

/// Takes the names and the way it runs from `old`, and the keys from the text.
pub fn from_text(text: &str, old: &MacroFile) -> Result<MacroFile> {
    let mut reader = Reader {
        file: MacroFile {
            name: old.name.clone(),
            group: old.group.clone(),
            play: old.play,
            ..MacroFile::default()
        },
        ..Reader::default()
    };
    for (i, line) in text.lines().enumerate() {
        reader
            .line(i + 1, line)
            .with_context(|| format!("line {}", i + 1))?;
    }
    let Reader {
        mut file,
        held,
        wait,
        seed,
    } = reader;
    if let Some((key, line)) = held.first() {
        bail!("line {line}: {} is never released", key_name(*key));
    }
    file.end_ms = u32::try_from(wait).context("the last wait is too long")?;
    match (&mut file.random, seed) {
        (Some(random), Some(seed)) => random.seed = seed,
        (None, Some(_)) => bail!("seed only works together with random"),
        _ => {}
    }
    let kinds = [
        !file.events.is_empty() || file.end_ms > 0,
        !file.timers.is_empty(),
        file.random.is_some(),
    ];
    ensure!(
        kinds.iter().filter(|k| **k).count() <= 1,
        "single steps, \"every\" and \"random\" can't be mixed in one macro"
    );
    file.build()?.encode(0, 0).map_err(anyhow::Error::msg)?;
    Ok(file)
}

#[derive(Default)]
struct Reader {
    file: MacroFile,
    /// Keys that are down, and the line that pressed them.
    held: Vec<(u8, usize)>,
    /// Before the next step.
    wait: u64,
    seed: Option<u64>,
}

impl Reader {
    fn line(&mut self, number: usize, line: &str) -> Result<()> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some((&verb, rest)) = words.split_first() else {
            return Ok(());
        };
        if rest
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case("every"))
        {
            self.file.timers.extend(timers_from_text(line)?);
            return Ok(());
        }
        match verb.to_lowercase().as_str() {
            "wait" => self.wait += u64::from(duration(rest)?),
            "press" => self.step(number, one(rest)?, true)?,
            "release" => self.step(number, one(rest)?, false)?,
            "tap" => {
                let (&key, time) = rest.split_first().context("which key?")?;
                let time = if time.is_empty() {
                    TAP_MS
                } else {
                    duration(time)?
                };
                self.step(number, key, true)?;
                self.wait = time.into();
                self.step(number, key, false)?;
            }
            "random" => {
                ensure!(self.file.random.is_none(), "only one random line fits");
                let rest = rest.join(" ");
                let hint = "write it like \"random 100 to 150 ms: 1 2\"";
                let (range, keys) = rest.split_once(':').context(hint)?;
                let (min, max) = range.split_once(" to ").context(hint)?;
                let max: Vec<&str> = max.split_whitespace().collect();
                self.file.random = Some(Random {
                    min_ms: duration(&[min])?,
                    max_ms: duration(&max)?,
                    keys: keys
                        .split_whitespace()
                        .map(|k| code(k).map(key_name))
                        .collect::<Result<_>>()?,
                    seed: 0,
                });
            }
            "seed" => self.seed = Some(one(rest)?.parse().context("seed needs a whole number")?),
            _ => bail!("{verb:?} isn't known; start with wait, press, release or tap"),
        }
        Ok(())
    }

    fn step(&mut self, number: usize, key: &str, down: bool) -> Result<()> {
        let code = code(key)?;
        let held = self.held.iter().position(|(k, _)| *k == code);
        match (held, down) {
            (Some(_), true) => bail!("{key} is already pressed"),
            (None, false) => bail!("{key} isn't pressed"),
            (Some(i), false) => {
                self.held.remove(i);
            }
            (None, true) => self.held.push((code, number)),
        }
        self.file.events.push(Step {
            key: key_name(code),
            down,
            after_ms: u32::try_from(self.wait).context("the wait is too long")?,
        });
        self.wait = 0;
        Ok(())
    }
}

fn code(key: &str) -> Result<u8> {
    key_code(key).with_context(|| format!("unknown key {key:?}"))
}

fn one<'a>(words: &[&'a str]) -> Result<&'a str> {
    match words {
        [word] => Ok(word),
        [] => bail!("something is missing at the end"),
        _ => bail!("{:?} is too much; use one line per action", words[1]),
    }
}

/// "100", "100ms", "100 ms" or "1.5 s".
fn duration(words: &[&str]) -> Result<u32> {
    let text = words.concat().to_lowercase();
    let (number, scale) = if let Some(n) = text.strip_suffix("ms") {
        (n, 1.0)
    } else if let Some(n) = text.strip_suffix('s') {
        (n, 1000.0)
    } else {
        (text.as_str(), 1.0)
    };
    let digits = number.chars().all(|c| c.is_ascii_digit() || c == '.');
    let ms = number.parse::<f64>().ok().filter(|_| digits);
    let ms = ms.with_context(|| format!("{text:?} is not a time"))? * scale;
    ensure!(ms <= 600_000.0, "use 10 minutes or less");
    Ok(ms.round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timers::Play;

    fn read(text: &str) -> Result<MacroFile> {
        let old = MacroFile {
            name: "x".into(),
            play: Play::Hold,
            ..MacroFile::default()
        };
        from_text(text, &old)
    }

    #[test]
    fn text_survives_a_round_trip() {
        for text in [
            "wait 100\npress LShift\nwait 20\ntap Q 50\nwait 5\nrelease LShift\nwait 300\n",
            "1 every 100 ms\n2 every 5000 ms\n",
            "random 100 to 150 ms: 1 2\n",
            "random 100 to 150 ms: 1 2\nseed 7\n",
            "tap 0x99 10\n",
        ] {
            let file = read(text).unwrap();
            assert_eq!(to_text(&file), text);
            assert_eq!((file.name.as_str(), file.play), ("x", Play::Hold));
        }
    }

    #[test]
    fn accepts_other_spellings() {
        let file = read("\n  WAIT 1.5 s\nwait 100ms\ntap ctrl\npress q\nrelease Q").unwrap();
        assert_eq!(to_text(&file), "wait 1600\ntap LCtrl 50\ntap Q 0\n");
    }

    #[test]
    fn says_which_line_is_wrong() {
        for (text, expected) in [
            ("tap 1\nfoo 2", "line 2: \"foo\" isn't known"),
            ("tap 1\n\ntap nope", "line 3: unknown key \"nope\""),
            ("press Q", "line 1: Q is never released"),
            ("press Q\npress q", "line 2: q is already pressed"),
            ("release Q", "line 1: Q isn't pressed"),
            ("wait -5", "line 1: \"-5\" is not a time"),
            ("wait", "line 1: \"\" is not a time"),
            ("press A B", "line 1: \"B\" is too much"),
            ("tap 1\n2 every 1 s", "can't be mixed"),
            ("seed 3\ntap 1", "seed only works"),
            ("random 100: 1", "line 1: write it like"),
            ("", "needs exactly one"),
        ] {
            let error = format!("{:#}", read(text).unwrap_err());
            assert!(error.contains(expected), "{text:?}: {error}");
        }
    }
}
