//! What to write to make one profile like another.

use anyhow::{Context, Result, ensure};

use crate::actions::Record;
use crate::decode::{macro_trigger, record};
use crate::hid::Model;
use crate::library::OnMouse;
use crate::protocol::{MACRO_LEN, PROFILES, check_block, checksum_ok, set_checksum, with_button};
use crate::settings::Settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    /// With their macros.
    pub buttons: bool,
    pub sensor: bool,
    pub lights: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// `None` where nothing has to change. Written first; buttons that get a
    /// macro still do here what they did before.
    pub table: Option<Vec<u8>>,
    pub settings: Option<Vec<u8>>,
    /// Records for the new profile, and how their buttons start them.
    pub macros: Vec<(Vec<u8>, Record)>,
    /// Buttons that stay as they are, because their macro isn't known.
    pub skipped: Vec<u8>,
    /// Buttons whose macro is replaced and can't be backed up.
    pub lost: Vec<u8>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.table.is_none() && self.settings.is_none() && self.macros.is_empty()
    }
}

/// `tables` and `settings` hold what the mouse has: source, then target.
pub fn plan(
    from: u8,
    to: u8,
    parts: Parts,
    tables: [&[u8]; 2],
    settings: [&[u8]; 2],
    held: Option<&OnMouse>,
) -> Result<Plan> {
    ensure!(
        from < PROFILES && to < PROFILES && from != to,
        "these aren't two profiles"
    );
    let mut plan = Plan::default();
    if parts.buttons {
        let model = Model::of_table(tables[0].len()).context("not a button table")?;
        for (table, profile) in tables.iter().zip([from, to]) {
            ensure!(
                Model::of_table(table.len()) == Some(model),
                "not a button table"
            );
            check_block(table, 0x07, profile)?;
        }
        let known = |profile, slot| held.and_then(|h| h.get(profile, slot));
        let mut new = tables[1].to_vec();
        for slot in 0..2 * model.inputs() {
            let button = record(tables[0], slot);
            if macro_trigger(tables[0], slot).is_none() {
                new = with_button(&new, slot, button);
                continue;
            }
            let Some(data) = known(from, slot) else {
                plan.skipped.push(slot);
                continue;
            };
            plan.macros.push((moved(data, to)?, button));
            if macro_trigger(tables[1], slot).is_some() && known(to, slot).is_none() {
                plan.lost.push(slot);
            }
        }
        plan.table = (new != tables[1]).then_some(new);
    }
    if parts.sensor || parts.lights {
        let source = Settings::new(settings[0].to_vec())?;
        let mut new = Settings::new(settings[1].to_vec())?;
        ensure!(
            settings[0][2] == from && settings[1][2] == to && source.model() == new.model(),
            "settings of other profiles"
        );
        if parts.sensor {
            new.copy_sensor(&source);
        }
        if parts.lights {
            new.copy_lights(&source);
        }
        plan.settings = (new.bytes() != settings[1]).then(|| new.bytes().to_vec());
    }
    Ok(plan)
}

/// The same macro, for the same button of another profile.
fn moved(data: &[u8], to: u8) -> Result<Vec<u8>> {
    ensure!(data.len() == MACRO_LEN && checksum_ok(data), "not a macro");
    let mut data = data.to_vec();
    data[3] = to;
    set_checksum(&mut data);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{MACRO_HOLD, MACRO_TOGGLE, OFF};
    use crate::decode::Macro;
    use crate::protocol::BUTTONS_LEN;
    use crate::settings::tests::{ULTRA, real};
    use crate::timers::{MacroFile, Timer};

    const ALL: Parts = Parts {
        buttons: true,
        sensor: true,
        lights: true,
    };
    const CLICK: Record = [0, 0, 1, 1];
    const RIGHT: Record = [0, 0, 2, 1];

    fn table(profile: u8, buttons: &[(u8, Record)]) -> Vec<u8> {
        let mut table = vec![0; BUTTONS_LEN];
        table[..3].copy_from_slice(&[0x07, BUTTONS_LEN as u8, profile]);
        set_checksum(&mut table);
        buttons
            .iter()
            .fold(table, |t, &(slot, r)| with_button(&t, slot, r))
    }

    fn settings(profile: u8) -> Vec<u8> {
        let mut s = real();
        s[2] = profile;
        set_checksum(&mut s);
        s
    }

    fn record_of(name: &str, profile: u8, slot: u8) -> Vec<u8> {
        let timer = Timer {
            key: "1".into(),
            every_ms: 100,
        };
        let file = MacroFile::with_timers(name, vec![timer]);
        file.build().unwrap().encode(profile, slot).unwrap()
    }

    #[test]
    fn copies_buttons_and_the_macros_it_knows() {
        let dir = std::env::temp_dir().join(format!("kone-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut held = OnMouse::open(Model::Air, dir.clone());
        held.set(&record_of("a", 0, 9)).unwrap();
        let source = table(
            0,
            &[(0, CLICK), (9, MACRO_HOLD), (10, MACRO_TOGGLE), (25, RIGHT)],
        );
        let target = table(1, &[(0, CLICK), (9, MACRO_TOGGLE), (10, RIGHT), (3, RIGHT)]);
        let (a, b) = (settings(0), settings(1));
        let p = plan(0, 1, ALL, [&source, &target], [&a, &b], Some(&held)).unwrap();

        let new = p.table.unwrap();
        check_block(&new, 0x07, 1).unwrap();
        assert_eq!(record(&new, 9), MACRO_TOGGLE, "until its macro is written");
        assert_eq!(record(&new, 10), RIGHT, "its macro isn't known");
        assert_eq!((record(&new, 3), record(&new, 25)), (OFF, RIGHT));
        assert_eq!((p.skipped, p.lost), (vec![10], vec![9]));
        assert_eq!(p.settings, None, "they are the same");
        let [(data, button)] = p.macros.as_slice() else {
            panic!("one macro")
        };
        assert_eq!((&data[3..5], *button), (&[1, 9][..], MACRO_HOLD));
        assert!(checksum_ok(data));
        assert_eq!(*data, record_of("a", 1, 9));
        assert_eq!(Macro::decode(data).unwrap().name, "a");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copies_only_the_chosen_settings() {
        let mut source = Settings::new(settings(0)).unwrap();
        source.set_dpi(0, 1000);
        source.set_light(1, [1, 2, 3]);
        let target = Settings::new(settings(1)).unwrap();
        let empty = [table(0, &[]), table(1, &[])];
        let go = |sensor, lights| {
            let parts = Parts {
                buttons: false,
                sensor,
                lights,
            };
            let tables = [empty[0].as_slice(), &empty[1]];
            let data = [source.bytes(), target.bytes()];
            let new = plan(0, 1, parts, tables, data, None).unwrap().settings;
            new.map(|new| {
                assert_eq!(new[2], 1);
                let new = Settings::new(new).unwrap();
                (new.dpi(0) == 1000, new.light(1) == [1, 2, 3])
            })
        };
        assert_eq!(go(true, false), Some((true, false)));
        assert_eq!(go(false, true), Some((false, true)));
        assert_eq!(go(true, true), Some((true, true)));
        assert_eq!(go(false, false), None);
    }

    #[test]
    fn copies_a_profile_of_the_ultra() {
        let table = |profile, slot, r| {
            let mut t = vec![0; crate::ultra::BUTTONS_LEN];
            t[..3].copy_from_slice(&[0x07, crate::ultra::BUTTONS_LEN as u8, profile]);
            with_button(&with_button(&t, 0, CLICK), slot, r)
        };
        let crate::backup::Hex(target) = ULTRA.to_owned().try_into().unwrap();
        let mut source = target.clone();
        source[2] = 0;
        set_checksum(&mut source);
        let mut source = Settings::new(source).unwrap();
        source.set_dpi(4, 5000);
        source.set_light(2, [1, 2, 3]);
        let tables = [table(0, 17, RIGHT), table(2, 3, RIGHT)];
        let go = |tables: [&[u8]; 2]| {
            let settings = [source.bytes(), &target];
            plan(0, 2, ALL, tables, settings, None)
        };
        let p = go([&tables[0], &tables[1]]).unwrap();
        assert_eq!(p.table, Some(table(2, 17, RIGHT)));
        let new = Settings::new(p.settings.unwrap()).unwrap();
        assert_eq!(
            (new.dpi(4), new.light(2), new.bytes()[2]),
            (5000, [1, 2, 3], 2)
        );
        // A macro made with Swarm stays where it is.
        let p = go([&table(0, 5, MACRO_HOLD), &tables[1]]).unwrap();
        assert_eq!((p.skipped, p.macros.len()), (vec![5], 0));
        assert!(go([&tables[0], &super::tests::table(2, &[])]).is_err());
    }

    #[test]
    fn refuses_the_wrong_profiles() {
        let (t, s) = ([table(0, &[]), table(1, &[])], [settings(0), settings(1)]);
        let go = |from, to| plan(from, to, ALL, [&t[0], &t[1]], [&s[0], &s[1]], None);
        assert!(go(0, 1).unwrap().is_empty());
        assert!(go(1, 0).is_err() && go(0, 0).is_err() && go(0, 5).is_err());
    }
}
