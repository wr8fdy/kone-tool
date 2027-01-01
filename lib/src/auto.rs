//! Switches the mouse profile to match the active window.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use crate::hid;
use crate::mouse::{self, Mouse};
use crate::protocol::PROFILES;
use crate::windows::Windows;

/// Alt+Tab passes over other windows; wait until one stays active.
const SETTLE: Duration = Duration::from_millis(250);
const RETRY: Duration = Duration::from_secs(5);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// Profile for everything that isn't listed, 1 to 5. Without it, unlisted
    /// apps keep the profile that was active before.
    default: Option<u8>,
    #[serde(default, rename = "rule")]
    rules: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    app: String,
    profile: u8,
}

impl Rules {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    fn parse(text: &str) -> Result<Self> {
        let rules: Self = toml::from_str(text)?;
        ensure!(
            rules.default.is_some() || !rules.rules.is_empty(),
            "no rules and no default"
        );
        let listed = rules.rules.iter().map(|r| r.profile);
        for p in rules.default.into_iter().chain(listed) {
            ensure!((1..=PROFILES).contains(&p), "there is no profile {p}");
        }
        Ok(rules)
    }

    /// Profile number, 1 to 5.
    fn profile_for(&self, app: Option<&str>) -> Option<u8> {
        let rule = self
            .rules
            .iter()
            .find(|r| app.is_some_and(|a| a.eq_ignore_ascii_case(&r.app)));
        rule.map(|r| r.profile).or(self.default)
    }
}

pub fn default_path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))
        .context("neither XDG_CONFIG_HOME nor HOME is set")?;
    Ok(base.join("kone-tool/apps.toml"))
}

pub fn run(rules: &Rules) -> Result<()> {
    let (sender, receiver) = mpsc::channel();
    let mut windows = Windows::connect()?;
    std::thread::spawn(move || {
        let mut last = None;
        loop {
            let active = windows.active();
            if last.as_ref() != Some(&active) {
                if sender.send(Ok(active.clone())).is_err() {
                    return;
                }
                last = Some(active);
            }
            if let Err(e) = windows.wait() {
                let _ = sender.send(Err(e));
                return;
            }
        }
    });

    let mut app = receiver.recv()??;
    let mut done = false;
    let mut borrowed = None;
    let mut last_error = String::new();
    // The profile is set once per window change, so the mouse's own profile
    // button still works until the next one.
    let mut wait = SETTLE;
    loop {
        match receiver.recv_timeout(wait) {
            Ok(new) => {
                app = new?;
                done = false;
                wait = SETTLE;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => bail!("lost the connection to the desktop"),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if !done {
            let target = rules.profile_for(app.as_deref());
            let name = app.as_deref().unwrap_or("no window");
            let result = if target.is_none() && borrowed.is_none() {
                Ok(None)
            } else {
                open().and_then(|mut mouse| apply(mouse.as_mut(), target, &mut borrowed))
            };
            done = result.is_ok();
            match result {
                Ok(Some(profile)) => println!("{name}: switched to profile {profile}"),
                Ok(None) => {}
                Err(e) => {
                    // Retried every few seconds, so don't fill the log.
                    let error = format!("{name}: can't switch the profile: {e:#}");
                    if error != last_error {
                        eprintln!("{error}");
                        last_error = error;
                    }
                }
            }
        }
        wait = if done {
            Duration::from_secs(3600)
        } else {
            RETRY
        };
    }
}

/// A rule replaced this profile; it comes back after leaving the listed app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Borrowed {
    before: u8,
    now: u8,
}

/// Returns the new profile if it had to be changed. Numbers are 1 to 5.
fn apply(
    mouse: &mut dyn Mouse,
    target: Option<u8>,
    borrowed: &mut Option<Borrowed>,
) -> Result<Option<u8>> {
    let active = mouse.state()?.profile + 1;
    let new = match (target, *borrowed) {
        (Some(p), _) => p,
        // Someone pressed the profile button in the meantime: respect that.
        (None, Some(b)) if b.now == active => b.before,
        (None, _) => active,
    };
    let changed = mouse.set_profile(new - 1)?;
    *borrowed = match (target, *borrowed) {
        (None, _) => None,
        (Some(now), Some(b)) => Some(Borrowed { now, ..b }),
        (Some(now), None) => changed.then_some(Borrowed {
            before: active,
            now,
        }),
    };
    Ok(changed.then_some(new))
}

/// The mouse is opened only for each switch, so that other kone-tool commands
/// keep working.
fn open() -> Result<Box<dyn Mouse>> {
    mouse::open(&hid::find()?)
}

/// Returns whether the profile had to be changed.
pub fn switch(profile: u8) -> Result<bool> {
    open()?.set_profile(profile - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mouse::{Block, Progress, State};

    /// Only knows its active profile.
    struct Fake(u8);

    impl Mouse for Fake {
        fn state(&mut self) -> Result<State> {
            Ok(State {
                profile: self.0,
                enabled: 5,
                battery: None,
            })
        }

        fn read_block(&mut self, _: Block, _: u8) -> Result<Vec<u8>> {
            unreachable!()
        }

        fn write_block(&mut self, _: Block, _: u8, _: &[u8]) -> Result<()> {
            unreachable!()
        }

        fn read_macro(&mut self, _: u8, _: u8, _: Progress) -> Result<Option<Vec<u8>>> {
            unreachable!()
        }

        fn write_macro(&mut self, _: &[u8], _: Progress) -> Result<()> {
            unreachable!()
        }

        fn set_profile(&mut self, profile: u8) -> Result<bool> {
            Ok(std::mem::replace(&mut self.0, profile) != profile)
        }
    }

    #[test]
    fn unlisted_apps_get_the_default_if_there_is_one() {
        let rules = Rules::parse(include_str!("../../examples/apps.toml")).unwrap();
        assert_eq!(rules.profile_for(Some("steam_app_219990")), Some(2));
        assert_eq!(rules.profile_for(Some("STEAM_APP_219990")), Some(2));
        assert_eq!(rules.profile_for(Some("steam_app_2199")), Some(1));
        assert_eq!(rules.profile_for(None), Some(1));
        let rules = Rules::parse("[[rule]]\napp = \"x\"\nprofile = 2").unwrap();
        assert_eq!(rules.profile_for(Some("x")), Some(2));
        assert_eq!(rules.profile_for(Some("y")), None);
    }

    #[test]
    fn brings_back_the_earlier_profile() {
        let mut mouse = Fake(2);
        let mut b = None;
        assert_eq!(apply(&mut mouse, Some(1), &mut b).unwrap(), Some(1));
        assert_eq!(apply(&mut mouse, Some(2), &mut b).unwrap(), Some(2));
        assert_eq!(apply(&mut mouse, None, &mut b).unwrap(), Some(3));
        assert_eq!(b, None);
        // Changed by hand while the listed app was active.
        apply(&mut mouse, Some(1), &mut b).unwrap();
        mouse.set_profile(4).unwrap();
        assert_eq!(apply(&mut mouse, None, &mut b).unwrap(), None);
        assert_eq!(mouse.0, 4);
        // Changed by hand, then back to the listed app.
        assert_eq!(apply(&mut mouse, Some(1), &mut b).unwrap(), Some(1));
        // Already right: nothing to bring back.
        b = None;
        assert_eq!(apply(&mut mouse, Some(1), &mut b).unwrap(), None);
        assert_eq!(apply(&mut mouse, None, &mut b).unwrap(), None);
    }

    #[test]
    fn mistakes_are_reported() {
        for bad in [
            "",
            "default = 0",
            "default = 6",
            "default = 1\n[[rule]]\napp = \"x\"\nprofile = 9",
            "default = 1\n[[rules]]\napp = \"x\"\nprofile = 2",
        ] {
            assert!(Rules::parse(bad).is_err(), "{bad:?}");
        }
    }
}
