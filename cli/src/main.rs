use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};

use kone::air::{Air, Direct, SLOTS};
use kone::backup::{self, Backup, Hex, MacroRecord, Profile, Value};
use kone::decode::{self, Macro};
use kone::dock::{self, Lights};
use kone::hid::{self, HidRaw, HidReports, Model};
use kone::library::{Backups, OnMouse};
use kone::mouse::{self, Block, Mouse};
use kone::protocol::{self, PROFILES};
use kone::settings::Settings;
use kone::{actions, auto, timers, windows};

/// Thumb T3. Every slot has returned the same data so far.
const WATCH_SLOT: u8 = 9;

/// Back up and inspect the onboard memory of a ROCCAT Kone mouse.
///
/// Apart from find, backup and show, all of this is for the Kone XP Air. The
/// settings window can change the Kone Pure Ultra too.
///
/// Only profile, auto, write-macro, bind, restore-buttons and restore-settings
/// change anything saved in the mouse, and only restore-dock in its dock.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Find the mice without sending them anything
    Find,
    /// Switch to a profile
    Profile {
        #[arg(value_parser = clap::value_parser!(u8).range(1..=5))]
        profile: u8,
    },
    /// List the open apps by the names that `auto` uses
    Apps {
        /// Keep printing the active app whenever it changes
        #[arg(long)]
        follow: bool,
    },
    /// Keep switching profiles to match the active window
    Auto {
        /// Default: ~/.config/kone-tool/apps.toml
        rules: Option<PathBuf>,
    },
    /// Check that the mouse answers, and show its active profile
    Info,
    /// Save all profiles, buttons and macros to a new file
    Backup {
        /// Default: the name of the mouse and the time, such as
        /// kone-xp-air-<unix time>.json
        file: Option<PathBuf>,
        /// Which mouse, if several are connected: a part of its name, such as
        /// air or ultra
        #[arg(long, value_parser = named)]
        mouse: Option<Model>,
        /// Read all macro slots, not only those assigned to buttons
        #[arg(long)]
        full: bool,
    },
    /// Read single macro slots completely and print their raw bytes
    Slot {
        /// Profile, 1 to 5
        #[arg(value_parser = clap::value_parser!(u8).range(1..=5))]
        profile: u8,
        /// Slot numbers, 0 to 29 (15 and up: with Easy-Shift held)
        #[arg(required = true, value_parser = clap::value_parser!(u8).range(0..30))]
        slots: Vec<u8>,
    },
    /// Report profile changes and save every new macro the mouse exposes
    ///
    /// Switch profiles and press macro buttons while this runs. Ctrl+C stops it.
    Watch {
        /// New directory for the macros. Default: macros-<unix time>
        dir: Option<PathBuf>,
    },
    /// Write a macro file (.json) or a rescued macro (.bin) to a slot
    ///
    /// Changes the mouse, and replaces the macro that was in the slot. Run
    /// `bind ... macro` afterwards if the button isn't set to a macro yet.
    WriteMacro {
        /// Profile, 1 to 5
        #[arg(value_parser = clap::value_parser!(u8).range(1..=5))]
        profile: u8,
        /// Slot number, 0 to 29 (15 and up: with Easy-Shift held)
        #[arg(value_parser = clap::value_parser!(u8).range(0..30))]
        slot: u8,
        file: PathBuf,
        /// Only show the result, don't write it
        #[arg(long, conflicts_with = "check")]
        dry_run: bool,
        /// Don't write; compare the last started macro with this one
        #[arg(long)]
        check: bool,
    },
    /// Time the keys the mouse types; stops 3 seconds after the last one
    Measure,
    /// Choose what a button does (changes the mouse)
    Bind {
        /// Profile, 1 to 5
        #[arg(value_parser = clap::value_parser!(u8).range(1..=5))]
        profile: u8,
        /// Slot number, 0 to 29 (15 and up: with Easy-Shift held)
        #[arg(value_parser = clap::value_parser!(u8).range(0..30))]
        slot: u8,
        action: Action,
    },
    /// Write one profile's buttons from a backup file (changes the mouse)
    RestoreButtons {
        /// Profile, 1 to 5
        #[arg(value_parser = clap::value_parser!(u8).range(1..=5))]
        profile: u8,
        /// From `backup`, or a .bin file saved before a change
        file: PathBuf,
    },
    /// Write one profile's sensor and lighting settings from a backup file
    /// (changes the mouse)
    RestoreSettings {
        /// Profile, 1 to 5
        #[arg(value_parser = clap::value_parser!(u8).range(1..=5))]
        profile: u8,
        /// From `backup`, or a .bin file saved before a change
        file: PathBuf,
    },
    /// Show the lights of the charging dock
    Dock,
    /// Write the charging dock's lights from a .bin file saved before a change
    /// (changes the dock)
    RestoreDock { file: PathBuf },
    /// List the macros in a backup file
    Show {
        file: PathBuf,
        /// Also print every key event
        #[arg(long)]
        events: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Action {
    /// Start and stop the macro in the button's own slot
    Macro,
    /// Run that macro while the button is held
    MacroHold,
    /// Run it once; for macro files with "play": "once"
    MacroOnce,
    VolumeUp,
    VolumeDown,
    Nothing,
}

impl Action {
    /// Two parameter bytes, then the action code (little endian).
    fn record(self) -> [u8; 4] {
        match self {
            Self::Macro => actions::MACRO_TOGGLE,
            Self::MacroHold => actions::MACRO_HOLD,
            Self::MacroOnce => actions::MACRO_ONCE,
            Self::VolumeUp => [0, 0, 0x07, 0x03],
            Self::VolumeDown => [0, 0, 0x08, 0x03],
            Self::Nothing => [0; 4],
        }
    }
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Find => {
            let models = hid::connected();
            // Without any, the error says what to connect.
            let air = models.is_empty().then_some(Model::Air);
            for model in models.into_iter().chain(air) {
                print_device(&hid::find_model(model)?);
            }
            Ok(())
        }
        Command::Profile { profile } => {
            let changed = auto::switch(profile)?;
            let already = if changed { "" } else { "already " };
            println!("Profile {profile} is {already}active");
            Ok(())
        }
        Command::Apps { follow } => apps(follow),
        Command::Auto { rules } => {
            let path = rules.map_or_else(auto::default_path, Ok)?;
            auto::run(&auto::Rules::load(&path)?)
        }
        Command::Info => info(),
        Command::Backup { file, mouse, full } => backup(file, mouse, full),
        Command::Slot { profile, slots } => print_slots(profile - 1, &slots),
        Command::Watch { dir } => watch(dir),
        Command::WriteMacro {
            profile,
            slot,
            file,
            dry_run,
            check,
        } => write_macro(profile - 1, slot, &file, dry_run, check),
        Command::Measure => measure(),
        Command::Bind {
            profile,
            slot,
            action,
        } => change_buttons(profile - 1, |table| {
            Ok(protocol::with_button(table, slot, action.record()))
        }),
        Command::RestoreButtons { profile, file } => {
            let table = saved_block(&file, profile, |p| p.buttons.as_ref())?;
            change_buttons(profile - 1, |_| Ok(table.clone()))
        }
        Command::RestoreSettings { profile, file } => {
            let saved = saved_block(&file, profile, |p| p.settings.as_ref())?;
            restore_settings(profile - 1, saved)
        }
        Command::Dock => show_dock(),
        Command::RestoreDock { file } => restore_dock(&file),
        Command::Show { file, events } => show(&Backup::load(&file)?, events),
    }
}

fn print_device(d: &hid::DeviceInfo) {
    println!(
        "{} ({:04x}:{:04x}), {}, USB release {}, {}",
        d.name,
        d.vendor,
        d.product,
        if d.wireless { "wireless" } else { "cable" },
        d.release,
        d.node.display()
    );
}

fn apps(follow: bool) -> Result<()> {
    let mut windows = windows::Windows::connect()?;
    if !follow {
        for app in windows.apps() {
            println!("{app}");
        }
        return Ok(());
    }
    println!("Switch between windows; Ctrl+C stops.");
    let mut last = None;
    loop {
        let active = windows.active();
        if last.as_ref() != Some(&active) {
            println!("{}", active.as_deref().unwrap_or("(no window)"));
            last = Some(active);
        }
        windows.wait()?;
    }
}

fn info() -> Result<()> {
    let device = hid::find()?;
    print_device(&device);
    let mut mouse = Air::connect(HidRaw::open(&device)?)?;
    let state = mouse.read(Direct::ActiveProfile)?;
    println!("Active profile: {} of {}", state[0] + 1, state[1]);
    let status = mouse.read(Direct::Status)?;
    if let Some(battery) = status.get(2) {
        println!("Battery: {battery}%");
    }
    if mouse.used_session() {
        println!("(needed a temporary configuration session)");
    }
    Ok(())
}

fn print_slots(profile: u8, slots: &[u8]) -> Result<()> {
    let device = hid::find()?;
    let mut mouse = Air::connect(HidRaw::open(&device)?)?;
    for &slot in slots {
        let data = mouse.macro_slot(profile, slot)?;
        let used = data.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        println!(
            "Profile {}, slot {slot} ({}): {} bytes, zeros after byte {used}",
            profile + 1,
            decode::slot_name(slot),
            data.len()
        );
        for (i, line) in data[..used].chunks(32).enumerate() {
            let hex: String = line.iter().map(|b| format!("{b:02x} ")).collect();
            println!("  {:04x}  {}", i * 32, hex.trim_end());
        }
    }
    Ok(())
}

/// The mouse that was asked for, or else the only one there is.
fn choose(model: Option<Model>) -> Result<hid::DeviceInfo> {
    let model = match (model, &hid::connected()[..]) {
        (Some(model), _) | (None, &[model]) => model,
        (None, []) => bail!("no mouse found; connect it with its cable or its receiver"),
        (None, several) => {
            let names: Vec<_> = several.iter().map(|m| m.name()).collect();
            bail!(
                "several mice are connected ({}); pick one with --mouse and a part of its name",
                names.join(", ")
            )
        }
    };
    hid::find_model(model)
}

fn named(text: &str) -> Result<Model, String> {
    Model::named(text).ok_or_else(|| {
        let names = Model::ALL.map(Model::name).join(", ");
        format!("use a part of a name that only one has: {names}")
    })
}

fn backup(file: Option<PathBuf>, model: Option<Model>, full: bool) -> Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let device = choose(model)?;
    let model = device.model;
    let file = file.unwrap_or_else(|| {
        let name = model.name().to_lowercase().replace(' ', "-");
        format!("{name}-{now}.json").into()
    });
    // Fail now rather than after minutes of reading.
    ensure!(!file.exists(), "{} already exists", file.display());

    print_device(&device);
    let mut mouse = mouse::open(&device)?;
    let mut b = Backup::new(&device, now);

    println!("Reading profiles...");
    for (name, result) in mouse.values() {
        if let Some(data) = b.keep(&name, result) {
            b.values.push(Value {
                name,
                data: Hex(data),
            });
        }
    }
    // Then it speaks another protocol than expected.
    ensure!(
        !b.values.is_empty(),
        "the mouse didn't answer; nothing else was sent, and nothing was saved"
    );
    for index in 0..PROFILES {
        let settings = mouse.read_block(Block::Settings, index);
        let settings = b.keep(&format!("profile {} settings", index + 1), settings);
        let buttons = mouse.read_block(Block::Buttons, index);
        let buttons = b.keep(&format!("profile {} buttons", index + 1), buttons);
        b.profiles.push(Profile {
            index,
            settings: settings.map(Hex),
            buttons: buttons.map(Hex),
        });
    }

    if b.profiles.iter().all(|p| p.buttons.is_none()) {
        b.save(&file)?;
        bail!(
            "no button table could be read, so macro slots were not tried; partial data is in {}",
            file.display()
        );
    }

    println!("Reading macros...");
    let mut failures = 0;
    let slots = (0..PROFILES).flat_map(|p| (0..2 * model.inputs()).map(move |s| (p, s)));
    for (profile, slot) in slots {
        let table = b.profiles[usize::from(profile)].buttons.as_ref();
        let assigned = table.is_some_and(|t| decode::macro_trigger(&t.0, slot).is_some());
        if !assigned && !full {
            continue;
        }
        let result = read_macro(mouse.as_mut(), model, &b.macros, profile, slot);
        let what = format!("macro {}/{slot}", profile + 1);
        match b.keep(&what, result) {
            Some(Some(record)) => b.macros.push(record),
            Some(None) if assigned => println!(
                "Profile {}, {}: the button runs a macro, but there is none",
                profile + 1,
                decode::slot_name_on(model, slot)
            ),
            Some(None) => {}
            None => {
                failures += 1;
                if failures == 5 {
                    eprintln!("Too many failures, skipping the remaining macros");
                    break;
                }
            }
        }
    }
    b.save(&file)?;
    println!("Saved {}\n", file.display());
    show(&b, false)?;
    finish(&b, &file)
}

fn write_macro(profile: u8, slot: u8, file: &Path, dry_run: bool, check: bool) -> Result<()> {
    let content = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let mac = if content.starts_with(&[0x08]) {
        let mac = Macro::decode(&content).map_err(anyhow::Error::msg)?;
        ensure!(
            mac.playback != decode::Playback::UntilPressed,
            "this macro is from a Kone Pure Ultra; write it with the settings window"
        );
        mac
    } else {
        let spec: timers::MacroFile = serde_json::from_slice(&content)
            .with_context(|| format!("{} is not a macro file", file.display()))?;
        spec.build()?
    };
    let data = mac.encode(profile, slot).map_err(anyhow::Error::msg)?;
    print_macro(&mac, dry_run);
    let cycle: f64 = mac.events.iter().map(|e| e.pause.ms()).sum();
    println!("  one round takes {:.2} s", cycle / 1000.0);
    if dry_run {
        return Ok(());
    }
    let mut mouse = Air::connect(HidRaw::open(&hid::find()?)?)?;
    let place = format!("profile {}, {}", profile + 1, decode::slot_name(slot));
    if check {
        ensure!(
            mouse.macro_slot(profile, slot)? == data,
            "the last started macro is not this one; start {place} and try again"
        );
        println!("Verified: {place} holds exactly this macro.");
        return Ok(());
    }
    let mut on_mouse = OnMouse::of(Model::Air)?;
    if on_mouse.replace(profile, slot, &Backups::new(Backups::default_dir()?))? {
        println!("The macro that was there is backed up; the settings window can restore it.");
    }
    println!("Writing to {place} (15 s, don't unplug)...");
    mouse.write_macro(&data)?;
    on_mouse.set(&data)?;
    println!("The mouse confirmed every part, but shows a macro only once it was started.");
    println!("Press {place}, then run the same command with --check.");
    Ok(())
}

fn measure() -> Result<()> {
    let mut keyboard = hid::Keyboard::open()?;
    println!("Start the macro now (waiting up to 60 s)...");
    let mut held: Vec<u8> = Vec::new();
    let mut presses: BTreeMap<u8, Vec<Instant>> = BTreeMap::new();
    let mut pauses: BTreeMap<(u8, bool), Vec<f64>> = BTreeMap::new();
    let mut last: Option<Instant> = None;
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_secs(120) {
        let wait = if presses.is_empty() { 60 } else { 3 };
        let Some(keys) = keyboard.next(Duration::from_secs(wait))? else {
            break;
        };
        let now = Instant::now();
        let pause = last.map(|l| (now - l).as_secs_f64() * 1000.0);
        let down = keys.iter().filter(|k| !held.contains(k));
        let up = held.iter().filter(|k| !keys.contains(k));
        for (&k, pressed) in down.map(|k| (k, true)).chain(up.map(|k| (k, false))) {
            if pressed {
                presses.entry(k).or_default().push(now);
            }
            if let Some(pause) = pause {
                pauses.entry((k, !pressed)).or_default().push(pause);
            }
            last = Some(now);
        }
        held = keys;
    }
    ensure!(!presses.is_empty(), "the mouse typed nothing");
    for (key, times) in presses {
        print!("{}: {} presses", decode::key_name(key), times.len());
        let gaps: Vec<f64> = times
            .windows(2)
            .map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0)
            .collect();
        if !gaps.is_empty() {
            let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
            let min = gaps.iter().copied().fold(f64::INFINITY, f64::min);
            let max = gaps.iter().copied().fold(0.0, f64::max);
            print!(", every {mean:.1} ms (shortest {min:.1}, longest {max:.1})");
        }
        println!();
    }
    println!("Average pause before each event:");
    for ((key, released), times) in pauses {
        println!(
            "  {} {}: {:.1} ms",
            decode::key_name(key),
            if released { "up" } else { "down" },
            times.iter().sum::<f64>() / times.len() as f64
        );
    }
    Ok(())
}

/// One profile's part of a backup, or a whole .bin file, whose own header says
/// what it is; that is checked before writing.
fn saved_block(file: &Path, profile: u8, part: fn(&Profile) -> Option<&Hex>) -> Result<Vec<u8>> {
    if file.extension().is_some_and(|e| e == "bin") {
        return fs::read(file).with_context(|| format!("reading {}", file.display()));
    }
    let backup = Backup::load(file)?;
    ensure!(
        backup.model() != Some(Model::Ultra),
        "this backup is of a Kone Pure Ultra; restore it in the settings window"
    );
    let saved = backup.profiles.iter().find(|p| p.index == profile - 1);
    saved
        .and_then(part)
        .map(|data| data.0.clone())
        .with_context(|| format!("{} has nothing for profile {profile}", file.display()))
}

fn restore_settings(profile: u8, saved: Vec<u8>) -> Result<()> {
    let new = Settings::new(saved)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut mouse = Air::connect(HidRaw::open(&hid::find()?)?)?;
    let before = mouse.settings(profile)?;
    if before == new.bytes() {
        println!("Same settings as before; nothing was written.");
        return Ok(());
    }
    let file = PathBuf::from(format!("settings-profile{}-{now}.bin", profile + 1));
    backup::write_private(&file, &before)?;
    println!("Previous settings saved to {}", file.display());
    mouse.write_settings(profile, &new)?;
    kone::notice::settings_written(Model::Air, profile);
    println!("Written, and verified by reading back.");
    Ok(())
}

fn open_dock() -> Result<HidReports> {
    HidReports::open(&hid::find_dock().context("no charging dock found")?)
}

fn show_dock() -> Result<()> {
    let lights = dock::read(&mut open_dock()?)?;
    let effect = dock::EFFECTS.iter().find(|e| e.0 == lights.effect());
    println!(
        "Effect: {}, speed {} of 255, brightness {} of 255",
        effect.map_or("unknown", |e| e.1),
        lights.speed(),
        lights.brightness()
    );
    for (light, name) in dock::PLACES {
        let [r, g, b] = lights.light(light);
        println!("{name}: #{r:02x}{g:02x}{b:02x}");
    }
    let hex: String = lights.bytes().iter().map(|b| format!("{b:02x} ")).collect();
    println!("Record: {}", hex.trim_end());
    Ok(())
}

fn restore_dock(file: &Path) -> Result<()> {
    let data = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let new = Lights::new(data)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut dock = open_dock()?;
    let before = dock::read(&mut dock)?;
    if before == new {
        println!("Same lights as before; nothing was written.");
        return Ok(());
    }
    let saved = PathBuf::from(format!("dock-lights-{now}.bin"));
    backup::write_private(&saved, before.bytes())?;
    println!("Previous lights saved to {}", saved.display());
    dock::write(&mut dock, &new)?;
    println!("Written, and verified by reading back.");
    Ok(())
}

fn change_buttons(profile: u8, change: impl Fn(&[u8]) -> Result<Vec<u8>>) -> Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let device = hid::find()?;
    let mut mouse = Air::connect(HidRaw::open(&device)?)?;
    let before = mouse.buttons(profile)?;
    let new = change(&before)?;

    let saved = PathBuf::from(format!("buttons-profile{}-{now}.bin", profile + 1));
    backup::write_private(&saved, &before)?;
    println!("Previous buttons saved to {}", saved.display());

    mouse.write_buttons(profile, &new)?;
    let changed = (0..SLOTS).filter(|&s| decode::record(&before, s) != decode::record(&new, s));
    let mut any = false;
    for slot in changed {
        any = true;
        println!(
            "Profile {}, {}: {:02x?} -> {:02x?}",
            profile + 1,
            decode::slot_name(slot),
            decode::record(&before, slot),
            decode::record(&new, slot)
        );
    }
    if !any {
        println!("Same buttons as before");
    }
    println!("Written, and verified by reading back.");
    Ok(())
}

fn watch(dir: Option<PathBuf>) -> Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let dir = dir.unwrap_or_else(|| format!("macros-{now}").into());
    let device = hid::find()?;
    let mut mouse = Air::connect(HidRaw::open(&device)?)?;
    DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    println!("Saving macros to {}. Ctrl+C stops.", dir.display());

    let start = Instant::now();
    let mut state = Vec::new();
    let mut known: Vec<Vec<u8>> = Vec::new();
    let mut current: Option<usize> = None;
    loop {
        let time = start.elapsed().as_secs();
        let new_state = mouse.read(Direct::ActiveProfile)?;
        ensure!(
            new_state.len() >= 2 && new_state[0] < PROFILES,
            "unexpected profile state {new_state:02x?}"
        );
        if new_state != state {
            println!(
                "[{time:>4}s] profile {} active, {} enabled",
                new_state[0] + 1,
                new_state[1]
            );
            state = new_state;
        }
        let (profile, slot) = (state[0], WATCH_SLOT);
        if let Some(i) = current
            && mouse.macro_matches(profile, slot, &known[i])?
        {
            continue;
        }
        println!("[{time:>4}s] macro data changed, reading it (8 s)...");
        let data = mouse.macro_slot(profile, slot)?;
        // It may have changed again while it was being read.
        if !mouse.macro_matches(profile, slot, &data)? {
            println!("        changed while reading, trying again");
            continue;
        }
        let index = known.iter().position(|k| *k == data).unwrap_or_else(|| {
            known.push(data);
            known.len() - 1
        });
        let file = dir.join(format!("{:02}.bin", index + 1));
        if !file.exists() {
            backup::write_private(&file, &known[index])?;
        }
        print!("        {}: ", file.display());
        match Macro::decode(&known[index]) {
            Ok(m) => print_macro(&m, false),
            Err(why) => println!("unreadable ({why}), raw data saved"),
        }
        current = Some(index);
    }
}

/// `None` if the slot is empty. If every slot may return the same macro, it is
/// only compared with the earlier ones where that is enough.
fn read_macro(
    mouse: &mut dyn Mouse,
    model: Model,
    known: &[MacroRecord],
    profile: u8,
    slot: u8,
) -> Result<Option<MacroRecord>> {
    let record = |same_as, data: Option<Vec<u8>>| MacroRecord {
        profile,
        slot,
        same_as,
        data: data.map(Hex),
    };
    if !model.spec().tells_macros {
        for (i, other) in known.iter().enumerate() {
            if let Some(data) = &other.data
                && mouse.has_macro(profile, slot, &data.0)?
            {
                return Ok(Some(record(Some(i), None)));
            }
        }
    }
    let held = mouse.read_macro(profile, slot, &mut |_| {})?;
    Ok(held.map(|data| record(None, Some(data))))
}

fn finish(b: &Backup, file: &Path) -> Result<()> {
    ensure!(
        b.complete,
        "the backup in {} is incomplete: {} reads failed",
        file.display(),
        b.errors.len()
    );
    Ok(())
}

fn show(b: &Backup, events: bool) -> Result<()> {
    if !b.complete {
        println!(
            "Warning: this backup is incomplete ({} failed reads)",
            b.errors.len()
        );
    }
    for (i, m) in b.macros.iter().enumerate() {
        let Some(data) = &m.data else { continue };
        match Macro::decode(&data.0) {
            Ok(mac) => print_macro(&mac, events),
            Err(why) => println!("Unreadable macro: {why}"),
        }
        println!("  returned for:");
        for (j, m) in b.macros.iter().enumerate() {
            if j != i && m.same_as != Some(i) {
                continue;
            }
            let table = b.profiles.iter().find(|p| p.index == m.profile);
            let trigger = table
                .and_then(|p| p.buttons.as_ref())
                .and_then(|t| decode::macro_trigger(&t.0, m.slot))
                .unwrap_or("not assigned");
            println!(
                "    profile {}, {} ({trigger})",
                m.profile + 1,
                decode::slot_name_on(b.model().unwrap_or(Model::Air), m.slot)
            );
        }
    }
    let different = b.macros.iter().filter(|m| m.data.is_some()).count();
    println!("{} slots read, {different} different", b.macros.len());
    if different == 1 && b.macros.len() > 1 {
        println!(
            "Warning: every slot returned the same data. The mouse may be returning one\n\
             shared buffer, so other macros could exist that are not in this backup."
        );
    }
    Ok(())
}

fn print_macro(m: &Macro, events: bool) {
    let group = if m.header_lost { "unknown" } else { &m.group };
    println!(
        "\"{}\" (group: {group}), {} events, {}",
        m.name,
        m.events.len(),
        m.playback
    );
    if m.header_lost {
        println!("  start of the record is missing; checksum not verified");
    }
    if events {
        for e in &m.events {
            let state = if e.pressed { "down" } else { "up" };
            println!(
                "    +{:.1} ms  {} {state}",
                e.pause.ms(),
                decode::key_name(e.key)
            );
        }
    }
}
