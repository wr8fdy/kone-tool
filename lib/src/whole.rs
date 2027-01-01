//! Everything the mouse holds, as one backup, and what to write to get it back.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::{fs, io};

use anyhow::{Context, Result, ensure};

use crate::actions::has_left_click;
use crate::backup::{self, Backup, Hex, MacroRecord, Profile, Value};
use crate::decode::{macro_trigger, record};
use crate::hid::Model;
use crate::library::OnMouse;
use crate::link::{Block, Command};
use crate::protocol::{MACRO_LEN, PROFILES, check_block, checksum_ok, with_button};
use crate::settings::Settings;

const LIFT_OFF: &str = "LiftOff";

/// Profile and slot, counted from 0.
pub type Place = (u8, u8);

/// What was just read from the mouse, for all profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Now {
    pub tables: Vec<Vec<u8>>,
    pub settings: Vec<Vec<u8>>,
    /// `None` if this mouse has none that is known.
    pub lift_off: Option<u8>,
}

impl Now {
    /// Adds it to an empty backup, with the macros known to be on the mouse:
    /// the mouse itself returns only the one that was started last.
    pub fn fill(&self, b: &mut Backup, held: Option<&OnMouse>) {
        if let Some(height) = self.lift_off {
            b.values.push(Value {
                name: LIFT_OFF.into(),
                data: Hex(vec![height, 0]),
            });
        }
        for (index, (table, settings)) in (0..).zip(self.tables.iter().zip(&self.settings)) {
            for slot in slots(table).filter(|&s| macro_trigger(table, s).is_some()) {
                if let Some(data) = held.and_then(|h| h.get(index, slot)) {
                    b.macros.push(MacroRecord {
                        profile: index,
                        slot,
                        same_as: None,
                        data: Some(Hex(data.to_vec())),
                    });
                }
            }
            b.profiles.push(Profile {
                index,
                settings: Some(Hex(settings.clone())),
                buttons: Some(Hex(table.clone())),
            });
        }
        b.complete = missing(b).is_empty();
    }
}

/// Both layers of a button table.
fn slots(table: &[u8]) -> std::ops::Range<u8> {
    0..2 * Model::of_table(table.len()).map_or(0, Model::inputs)
}

/// The macro of a button. Older backups can hold another one in its place,
/// which its own header tells.
fn macro_at(b: &Backup, (profile, slot): Place) -> Option<&[u8]> {
    let found = b
        .macros
        .iter()
        .find(|m| (m.profile, m.slot) == (profile, slot))?;
    let data = found.data.as_ref()?.0.as_slice();
    let own = data.len() == MACRO_LEN && data[3..5] == [profile, slot] && checksum_ok(data);
    own.then_some(data)
}

/// Buttons that run a macro which isn't in the backup.
pub fn missing(b: &Backup) -> Vec<Place> {
    let tables = b
        .profiles
        .iter()
        .filter_map(|p| Some((p.index, &p.buttons.as_ref()?.0)));
    tables
        .flat_map(|(p, table)| slots(table).map(move |s| (p, s, macro_trigger(table, s))))
        .filter(|(p, s, trigger)| trigger.is_some() && macro_at(b, (*p, *s)).is_none())
        .map(|(p, s, _)| (p, s))
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restore {
    /// To be written in this order. A button is switched to its macro only once
    /// that is written.
    pub steps: Vec<Command>,
    pub profiles: BTreeSet<u8>,
    pub macros: usize,
    /// Buttons that will run whatever macro the mouse still has for them.
    pub unknown: Vec<Place>,
    /// Buttons whose macro is replaced and can't be backed up.
    pub lost: Vec<Place>,
}

/// Macros that are known to be on the mouse are left out, unless `all_macros`.
pub fn plan(b: &Backup, now: &Now, held: Option<&OnMouse>, all_macros: bool) -> Result<Restore> {
    let mut plan = Restore::default();
    let mut macros = Vec::new();
    for p in &b.profiles {
        let index = p.index;
        ensure!(index < PROFILES, "the backup has a profile {}", index + 1);
        if let Some(Hex(want)) = &p.buttons {
            let old = now.tables.get(usize::from(index)).context("not read")?;
            check_block(want, 0x07, index).context("damaged buttons in the backup")?;
            check_block(old, 0x07, index)?;
            ensure!(want.len() == old.len(), "the backup is of another mouse");
            ensure!(
                has_left_click(want),
                "profile {} has no left click in the backup",
                index + 1
            );
            let mut first = want.clone();
            for slot in slots(want).filter(|&s| macro_trigger(want, s).is_some()) {
                let place = (index, slot);
                let known = held.and_then(|h| h.get(index, slot));
                match macro_at(b, place) {
                    None => plan.unknown.push(place),
                    Some(data) if all_macros || known != Some(data) => {
                        first = with_button(&first, slot, record(old, slot));
                        macros.push(Command::WriteMacro {
                            data: data.to_vec(),
                            button: record(want, slot),
                        });
                        plan.profiles.insert(index);
                        if known.is_none() && macro_trigger(old, slot).is_some() {
                            plan.lost.push(place);
                        }
                    }
                    Some(_) => {}
                }
            }
            plan.write(Block::Buttons, index, old, first);
        }
        if let Some(Hex(want)) = &p.settings {
            let old = now.settings.get(usize::from(index)).context("not read")?;
            Settings::new(want.clone()).context("damaged settings in the backup")?;
            ensure!(want[2] == index, "settings of another profile");
            ensure!(want.len() == old.len(), "the backup is of another mouse");
            plan.write(Block::Settings, index, old, want.clone());
        }
    }
    let lift_off = b.values.iter().find(|v| v.name == LIFT_OFF);
    if let Some(&height) = lift_off.and_then(|v| v.data.0.first())
        && let Some(before) = now.lift_off
        && height != before
    {
        ensure!(height < 2, "no lift-off height {height}");
        plan.steps.push(Command::Write {
            block: Block::LiftOff,
            profile: 0,
            old: vec![before],
            new: vec![height],
        });
    }
    plan.macros = macros.len();
    plan.steps.extend(macros);
    Ok(plan)
}

impl Restore {
    fn write(&mut self, block: Block, profile: u8, old: &[u8], new: Vec<u8>) {
        if old != new {
            self.profiles.insert(profile);
            self.steps.push(Command::Write {
                block,
                profile,
                old: old.to_vec(),
                new,
            });
        }
    }
}

pub fn default_dir() -> Result<PathBuf> {
    Ok(backup::data_dir()?.join("mouse-backups"))
}

pub fn save(dir: &Path, b: &Backup) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = |n: u32| match n {
        0 => format!("mouse-{}.json", b.created_unix),
        n => format!("mouse-{}-{n}.json", b.created_unix),
    };
    let path = (0..)
        .map(|n| dir.join(name(n)))
        .find(|p| !p.exists())
        .context("no free name")?;
    b.save(&path)?;
    Ok(path)
}

/// The newest first, and how many files can't be used.
pub fn list(dir: &Path) -> Result<(Vec<Backup>, usize)> {
    let files = match fs::read_dir(dir) {
        Ok(files) => files,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
    };
    let mut all = Vec::new();
    let mut bad = 0;
    for file in files {
        let path = file?.path();
        if path.extension().is_some_and(|e| e == "json") {
            match Backup::load(&path) {
                Ok(b) => all.push((b.created_unix, path, b)),
                Err(_) => bad += 1,
            }
        }
    }
    all.sort_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
    Ok((all.into_iter().map(|(_, _, b)| b).collect(), bad))
}

/// Such as "2026-12-28 16:20", in local time.
pub fn date(unix: u64) -> String {
    let time = unix as libc::time_t;
    // SAFETY: all fields are numbers or a pointer that may be null, and both
    // pointers are valid for the call.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&raw const time, &raw mut tm).is_null() {
            return String::new();
        }
        tm
    };
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{MACRO_HOLD, MACRO_TOGGLE, Record};
    use crate::air::BUTTONS_LEN;
    use crate::hid::DeviceInfo;
    use crate::protocol::samples::air_settings as real;
    use crate::protocol::set_checksum;
    use crate::timers::{MacroFile, Timer};

    fn table(profile: u8, buttons: &[(u8, Record)]) -> Vec<u8> {
        let mut table = vec![0; BUTTONS_LEN];
        table[..3].copy_from_slice(&[0x07, BUTTONS_LEN as u8, profile]);
        let click = with_button(&table, 0, [0, 0, 1, 1]);
        let add = |t: Vec<u8>, &(slot, r): &(u8, Record)| with_button(&t, slot, r);
        buttons.iter().fold(click, add)
    }

    fn mouse(buttons: &[(u8, Record)]) -> Now {
        let settings = |p| {
            let mut s = real();
            s[2] = p;
            set_checksum(&mut s);
            s
        };
        let mut tables: Vec<_> = (0..PROFILES).map(|p| table(p, &[])).collect();
        tables[1] = table(1, buttons);
        Now {
            tables,
            settings: (0..PROFILES).map(settings).collect(),
            lift_off: Some(0),
        }
    }

    fn macro_of(name: &str, slot: u8) -> Vec<u8> {
        let timer = Timer {
            key: "1".into(),
            every_ms: 100,
        };
        let file = MacroFile::with_timers(name, vec![timer]);
        file.build().unwrap().encode(1, slot).unwrap()
    }

    fn empty() -> Backup {
        let info = DeviceInfo {
            model: crate::hid::Model::Air,
            node: PathBuf::new(),
            vendor: 1,
            product: 2,
            name: "x".into(),
            release: "1".into(),
            wireless: false,
        };
        Backup::new(&info, 5)
    }

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kone-whole-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn restores_only_what_differs() {
        let dir = dir("restore");
        let mut held = OnMouse::open(Model::Air, dir.clone());
        held.set(&macro_of("a", 9)).unwrap();
        held.set(&macro_of("b", 10)).unwrap();
        let before = mouse(&[(9, MACRO_HOLD), (10, MACRO_TOGGLE), (11, MACRO_TOGGLE)]);
        let mut b = empty();
        before.fill(&mut b, Some(&held));
        assert_eq!((b.macros.len(), b.complete), (2, false));
        assert_eq!(missing(&b), [(1, 11)]);

        let same = plan(&b, &before, Some(&held), false).unwrap();
        assert_eq!((same.steps.len(), same.unknown), (0, vec![(1, 11)]));
        let all = plan(&b, &before, Some(&held), true).unwrap();
        assert_eq!((all.steps.len(), all.macros), (2, 2));

        // Another macro is on one button, and other things changed.
        held.set(&macro_of("c", 9)).unwrap();
        let mut now = mouse(&[(9, MACRO_TOGGLE), (3, [0, 0, 2, 1])]);
        let mut settings = Settings::new(now.settings[4].clone()).unwrap();
        settings.set_dpi(0, 1000);
        now.settings[4] = settings.bytes().to_vec();
        now.lift_off = Some(1);
        let p = plan(&b, &now, Some(&held), false).unwrap();
        assert_eq!(p.profiles, BTreeSet::from([1, 4]));
        assert_eq!((p.macros, p.lost.len()), (1, 0));
        let [
            Command::Write {
                block: Block::Buttons,
                profile: 1,
                new,
                ..
            },
            Command::Write {
                block: Block::Settings,
                profile: 4,
                new: dpi,
                ..
            },
            Command::Write {
                block: Block::LiftOff,
                new: height,
                ..
            },
            Command::WriteMacro { data, button },
        ] = p.steps.as_slice()
        else {
            panic!("{:?}", p.steps)
        };
        assert_eq!(record(new, 9), MACRO_TOGGLE, "until its macro is written");
        assert_eq!(with_button(new, 9, *button), before.tables[1]);
        assert_eq!((dpi, height), (&before.settings[4], &vec![0]));
        assert_eq!(*data, macro_of("a", 9));

        let unknown = plan(&b, &now, None, false).unwrap();
        assert_eq!((unknown.macros, unknown.lost), (2, vec![(1, 9)]));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_a_damaged_backup() {
        let now = mouse(&[]);
        let mut b = empty();
        now.fill(&mut b, None);
        assert!(plan(&b, &now, None, true).unwrap().steps.is_empty());
        let mut no_click = with_button(&now.tables[2], 0, [0; 4]);
        b.profiles[2].buttons = Some(Hex(no_click.clone()));
        assert!(plan(&b, &now, None, true).is_err());
        no_click[50] ^= 1;
        b.profiles[2].buttons = Some(Hex(no_click));
        assert!(plan(&b, &now, None, true).is_err());
    }

    #[test]
    fn ignores_a_macro_of_another_button() {
        let mut b = empty();
        mouse(&[(9, MACRO_HOLD)]).fill(&mut b, None);
        b.macros.push(MacroRecord {
            profile: 1,
            slot: 9,
            same_as: None,
            data: Some(Hex(macro_of("a", 10))),
        });
        assert_eq!(missing(&b), [(1, 9)]);
    }

    #[test]
    fn restores_the_ultra_but_not_onto_the_air() {
        let now = |dpi| {
            let of = |p: u8| {
                let mut s = crate::protocol::samples::ultra_settings();
                s[2] = p;
                set_checksum(&mut s);
                let mut s = Settings::new(s).unwrap();
                s.set_dpi(0, dpi);
                s.bytes().to_vec()
            };
            let table = |p| {
                let mut t = vec![0; crate::ultra::BUTTONS_LEN];
                t[..3].copy_from_slice(&[0x07, crate::ultra::BUTTONS_LEN as u8, p]);
                with_button(&t, 0, [0, 0, 1, 1])
            };
            Now {
                tables: (0..PROFILES).map(table).collect(),
                settings: (0..PROFILES).map(of).collect(),
                lift_off: None,
            }
        };
        let dir = dir("ultra");
        let mut b = empty();
        (b.vendor, b.product) = (0x1e7d, 0x2dd2);
        now(400).fill(&mut b, None);
        assert!(b.complete && b.values.is_empty());
        save(&dir, &b).unwrap();
        let b = list(&dir).unwrap().0.remove(0);
        assert_eq!(b.model(), Some(Model::Ultra));
        assert!(plan(&b, &now(400), None, true).unwrap().steps.is_empty());
        let p = plan(&b, &now(800), None, false).unwrap();
        assert_eq!((p.steps.len(), p.profiles.len()), (5, 5));
        assert!(plan(&b, &mouse(&[]), None, false).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saves_and_lists() {
        let dir = dir("list");
        assert_eq!(list(&dir).unwrap().0.len(), 0);
        let mut b = empty();
        mouse(&[]).fill(&mut b, None);
        b.names.insert(1, "one".into());
        assert_ne!(save(&dir, &b).unwrap(), save(&dir, &b).unwrap());
        b.created_unix = 9;
        save(&dir, &b).unwrap();
        fs::write(dir.join("x.json"), "{").unwrap();
        let (all, bad) = list(&dir).unwrap();
        let times: Vec<_> = all.iter().map(|b| b.created_unix).collect();
        assert_eq!((times, bad), (vec![9, 5, 5], 1));
        assert_eq!(all[0].names[&1], "one");
        assert_eq!(date(0).len(), 16);
        fs::remove_dir_all(&dir).unwrap();
    }
}
