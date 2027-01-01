//! Macros: what the mouse holds, a library on the PC with an editor, and
//! backups.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};

use super::recorder::Recorder;
use super::words::place;
use super::{Dialog, Message as AppMessage};
use crate::actions::{self, Group, Record};
use crate::decode::{Macro, Playback, macro_trigger};
use crate::hid::Model;
use crate::library::{self, Backups, Content, Entry, Library, OnMouse, Saved};
use crate::script;
use crate::timers::{MacroFile, Play, Random, Step, Timer, timers_from_text};

const MAX_BACKUPS: usize = 40;

/// The parts of the page. They are apart because a macro on the mouse and its
/// copy on the PC can differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Mouse,
    Pc,
    Backups,
}

/// Ways to change a macro.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Record,
    Edit,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Timers,
    Random,
    Steps,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub key: String,
    pub ms: String,
    /// Only for steps.
    pub down: bool,
}

/// A macro as typed, which may not make sense yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub name: String,
    pub group: String,
    pub play: Play,
    pub kind: Kind,
    pub rows: Vec<Row>,
    /// Pause after the last step.
    pub end: String,
    /// Only for random pauses.
    pub keys: String,
    pub min: String,
    pub max: String,
    pub seed: u64,
}

fn row(key: &str, ms: u32, down: bool) -> Row {
    Row {
        key: key.into(),
        ms: ms.to_string(),
        down,
    }
}

fn number(text: &str) -> Result<u32> {
    let text = text.trim();
    text.parse()
        .with_context(|| format!("{text:?} is not a time in ms"))
}

impl Draft {
    pub fn new(file: &MacroFile) -> Self {
        let mut draft = Self {
            name: file.name.clone(),
            group: file.group.clone(),
            play: file.play,
            kind: Kind::Timers,
            rows: Vec::new(),
            end: file.end_ms.to_string(),
            keys: "1 2".into(),
            min: "100".into(),
            max: "150".into(),
            seed: 0,
        };
        if let Some(random) = &file.random {
            draft.kind = Kind::Random;
            draft.keys = random.keys.join(" ");
            draft.min = random.min_ms.to_string();
            draft.max = random.max_ms.to_string();
            draft.seed = random.seed;
        } else if file.events.is_empty() {
            draft.rows = file
                .timers
                .iter()
                .map(|t| row(&t.key, t.every_ms, true))
                .collect();
        } else {
            draft.kind = Kind::Steps;
            draft.rows = file
                .events
                .iter()
                .map(|s| row(&s.key, s.after_ms, s.down))
                .collect();
        }
        draft
    }

    fn file(&self) -> Result<MacroFile> {
        ensure!(!self.name.trim().is_empty(), "give the macro a name");
        let mut file = MacroFile {
            name: self.name.trim().into(),
            group: self.group.clone(),
            play: self.play,
            ..MacroFile::default()
        };
        match self.kind {
            Kind::Timers => {
                for r in &self.rows {
                    file.timers.push(Timer {
                        key: r.key.trim().into(),
                        every_ms: number(&r.ms)?,
                    });
                }
            }
            Kind::Steps => {
                for r in &self.rows {
                    file.events.push(Step {
                        key: r.key.trim().into(),
                        down: r.down,
                        after_ms: number(&r.ms)?,
                    });
                }
                file.end_ms = number(&self.end)?;
            }
            Kind::Random => {
                file.random = Some(Random {
                    keys: self.keys.split_whitespace().map(Into::into).collect(),
                    min_ms: number(&self.min)?,
                    max_ms: number(&self.max)?,
                    seed: self.seed,
                });
            }
        }
        // The names and the length are only checked here.
        file.build()?.encode(0, 0).map_err(anyhow::Error::msg)?;
        Ok(file)
    }

    fn set_kind(&mut self, kind: Kind) {
        if self.kind == kind {
            return;
        }
        // Whatever it is now can be written out as single steps.
        if kind == Kind::Steps
            && let Ok(m) = self.file().and_then(|f| f.build())
            && let Ok(file) = MacroFile::from_macro(&m)
        {
            *self = Self {
                name: std::mem::take(&mut self.name),
                play: self.play,
                ..Self::new(&file)
            };
            return;
        }
        let mut keys: Vec<String> = Vec::new();
        let used: Vec<String> = match self.kind {
            Kind::Random => self.keys.split_whitespace().map(Into::into).collect(),
            _ => self.rows.iter().map(|r| r.key.clone()).collect(),
        };
        for key in used {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        if keys.is_empty() {
            keys.push("1".into());
        }
        self.kind = kind;
        match kind {
            Kind::Timers => self.rows = keys.iter().map(|k| row(k, 1000, true)).collect(),
            Kind::Steps => {
                self.rows = keys
                    .iter()
                    .flat_map(|k| [row(k, 100, true), row(k, 50, false)])
                    .collect();
            }
            Kind::Random => self.keys = keys.join(" "),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Place(Place),
    /// Show the macro of this button.
    Live(u8),
    /// Open the PC's copy of it, or make one.
    Open,
    /// Copy it to the PC although a macro of that name is there.
    Take,
    /// Position in the list of backups.
    Restore(usize),
    Mode(Mode),
    Record,
    Stop,
    Input(u8, bool, Instant),
    Click(u8),
    /// A key that no macro can hold.
    Strange,
    Unfocused,
    Even(String),
    Evenly,
    /// All of the text, after a change in the text editor.
    Type(String),
    Copy,
    End(String),
    Pick(usize),
    New,
    /// Save the macro that was started last.
    Read,
    Say(String),
    Build,
    Name(String),
    Kind(Kind),
    Play(Play),
    Key(usize, String),
    Time(usize, String),
    Nudge(usize, bool),
    Down(usize),
    Add,
    Remove(usize),
    Keys(String),
    Min(String),
    Max(String),
    Shuffle,
    Whole(bool),
    Save,
    Revert,
    Delete,
    Target(usize),
    Write,
    Check,
    Confirm,
    Cancel,
}

/// What the window has to do for this page.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Write { data: Vec<u8>, button: Record },
    Check(Vec<u8>),
    Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    Delete,
    Replace,
}

/// The text that is being edited, and what it means so far.
pub struct Script {
    pub text: String,
    pub file: MacroFile,
    pub error: Option<String>,
}

pub struct Page {
    pub model: Model,
    pub place: Place,
    /// Slot of the button shown in `Place::Mouse`.
    pub live: u8,
    pub backups: Option<Backups>,
    pub saved: Vec<Saved>,
    pub mode: Mode,
    pub recorder: Option<Recorder>,
    pub even: String,
    pub script: Option<Script>,
    pub library: Option<Library>,
    pub on_mouse: Option<OnMouse>,
    pub picked: usize,
    /// Unsaved edits, by file.
    pub drafts: BTreeMap<PathBuf, Draft>,
    pub say: String,
    /// Unless chosen, it depends on the length.
    pub whole: Option<bool>,
    pub target: usize,
    /// The last macro written, to compare with the mouse.
    pub written: Option<(Vec<u8>, Play)>,
    pub question: Option<Question>,
    pub status: String,
}

impl Page {
    pub fn open() -> Self {
        let mut status = String::new();
        let mut library = None;
        let backups = Backups::default_dir().map(Backups::new);
        let opened = backups.as_ref().map(Clone::clone);
        let opened = opened.map_err(|e| anyhow::anyhow!("{e:#}"));
        match opened.and_then(|b| Library::open(Library::default_dir()?, b)) {
            Ok(l) => {
                if !l.skipped.is_empty() {
                    status = format!("Skipped: {}", l.skipped.join("; "));
                }
                library = Some(l);
            }
            Err(e) => status = format!("The macro library can't be used: {e:#}"),
        }
        let on_mouse = OnMouse::of(Model::Air).ok();
        Self::new(library, on_mouse, backups.ok(), status)
    }

    pub fn new(
        library: Option<Library>,
        on_mouse: Option<OnMouse>,
        backups: Option<Backups>,
        status: String,
    ) -> Self {
        Self {
            model: Model::Air,
            place: Place::Mouse,
            live: Model::Air.spec().macro_slots[0],
            backups,
            saved: Vec::new(),
            mode: Mode::Edit,
            recorder: None,
            even: "50".into(),
            script: None,
            library,
            on_mouse,
            picked: 0,
            drafts: BTreeMap::new(),
            say: String::new(),
            whole: None,
            target: 0,
            written: None,
            question: None,
            status,
        }
    }

    /// Another mouse holds other macros; the library is for all of them.
    pub fn show_mouse(&mut self, model: Model) {
        self.model = model;
        self.on_mouse = OnMouse::of(model).ok();
        self.target = 0;
        self.live = self.targets()[0];
        self.written = None;
        self.question = None;
    }

    /// Buttons that may hold a macro.
    pub fn targets(&self) -> &'static [u8] {
        self.model.spec().macro_slots
    }

    /// The mice store differently how a macro loops. The file stays as it is.
    fn fit(&self, mut m: Macro, play: Play) -> Macro {
        if matches!(m.playback, Playback::WhilePressed | Playback::UntilPressed) {
            m.playback = play.playback(self.model);
        }
        m
    }

    /// What the mouse says a button's slot holds.
    pub fn seen(&mut self, profile: u8, slot: u8, data: Option<&[u8]>) {
        let Some(on_mouse) = &mut self.on_mouse else {
            return;
        };
        if on_mouse.get(profile, slot) == data {
            return;
        }
        let mut keep = || {
            if let Some(backups) = &self.backups {
                on_mouse.replace(profile, slot, backups)?;
            }
            data.map_or(Ok(()), |data| on_mouse.set(data))
        };
        if let Err(e) = keep() {
            self.status = format!("Failed to keep a macro of the mouse: {e:#}");
        }
    }

    /// What a button does, with the name of its macro where it is known.
    pub fn describe(&self, profile: u8, slot: u8, action: Record) -> String {
        if action[3] != actions::MACRO_TOGGLE[3] {
            return actions::describe(action);
        }
        self.on_mouse
            .as_ref()
            .and_then(|m| m.name(profile, slot))
            .map_or_else(|| "Macro, name unknown".into(), |n| format!("Macro: {n}"))
    }

    /// What a button's record must be for its macro to play as chosen with it.
    /// Only for mice with `Spec::play_in_macro`.
    fn button(&self, profile: u8, slot: u8) -> Record {
        let held = self.on_mouse.as_ref().and_then(|m| m.get(profile, slot));
        let play = match held.and_then(|data| Macro::decode(data).ok()) {
            Some(m) if m.playback == Playback::UntilPressed => Play::Toggle,
            Some(m) if m.playback == Playback::WhilePressed => Play::Hold,
            _ => Play::Once,
        };
        play.button(self.model)
    }

    /// What can be chosen for a button that does `now`: each with its name, and
    /// whether it is the present one.
    pub fn choices(
        &self,
        group: Group,
        (profile, slot): (u8, u8),
        now: Record,
    ) -> Vec<(Record, String, bool)> {
        if group == Group::Macro && self.model.spec().play_in_macro {
            let action = self.button(profile, slot);
            return vec![(action, "Macro".into(), now[3] == action[3])];
        }
        let choices = group.choices_for(self.model).into_iter();
        choices
            .map(|r| (r, actions::describe(r), r == now))
            .collect()
    }

    /// Preselects the button that was selected on the buttons page.
    pub fn aim(&mut self, slot: u8) {
        self.live = slot;
        if let Some(i) = self.targets().iter().position(|&t| t == slot) {
            self.target = i;
        }
    }

    pub fn content(&self) -> Option<&Content> {
        let entry = self.library.as_ref()?.entries.get(self.picked)?;
        Some(&entry.content)
    }

    /// `None` if the macro can't be edited.
    pub fn draft(&self) -> Option<Draft> {
        let entry = self.library.as_ref()?.entries.get(self.picked)?;
        match self.drafts.get(&entry.path) {
            Some(draft) => Some(draft.clone()),
            None => Some(Draft::new(&entry.file().ok()?)),
        }
    }

    fn edit(&mut self, change: impl FnOnce(&mut Draft)) {
        let Some(mut draft) = self.draft() else {
            return;
        };
        change(&mut draft);
        let Some(entry) = self
            .library
            .as_ref()
            .and_then(|l| l.entries.get(self.picked))
        else {
            return;
        };
        if entry.file().is_ok_and(|f| Draft::new(&f) == draft) {
            self.drafts.remove(&entry.path);
        } else {
            self.drafts.insert(entry.path.clone(), draft);
        }
        self.status.clear();
    }

    pub fn unsaved(&self) -> bool {
        let entry = self
            .library
            .as_ref()
            .and_then(|l| l.entries.get(self.picked));
        entry.is_some_and(|e| self.drafts.contains_key(&e.path)) || self.text_error().is_some()
    }

    pub fn text_error(&self) -> Option<&str> {
        self.script.as_ref()?.error.as_deref()
    }

    /// Text that can't be read yet would be lost otherwise.
    fn leave_text(&mut self) -> Result<()> {
        if let Some(error) = self.text_error() {
            bail!("correct the text first, or press Revert: {error}");
        }
        self.script = None;
        Ok(())
    }

    /// Shows the macro as text, unless it is being typed there.
    fn follow(&mut self) {
        if self.mode != Mode::Text || self.text_error().is_some() {
            return;
        }
        let Some(file) = self.draft().map(|d| d.file()) else {
            self.script = None;
            return;
        };
        match (file, &self.script) {
            (Ok(file), Some(script)) if script::to_text(&script.file) == script::to_text(&file) => {
            }
            (Ok(file), _) => {
                self.script = Some(Script {
                    text: script::to_text(&file),
                    file,
                    error: None,
                });
            }
            (Err(_), Some(_)) => {}
            (Err(e), None) => {
                self.mode = Mode::Edit;
                self.status = format!("Can't be shown as text yet: {e:#}");
            }
        }
    }

    fn typed(&mut self, text: String) {
        let Some(draft) = self.draft() else { return };
        let Some(script) = &mut self.script else {
            return;
        };
        script.text = text;
        let names = MacroFile {
            name: draft.name.clone(),
            group: draft.group.clone(),
            play: draft.play,
            ..MacroFile::default()
        };
        match script::from_text(&script.text, &names) {
            Ok(file) => {
                let new = Draft::new(&file);
                script.file = file;
                script.error = None;
                self.edit(|d| *d = new);
            }
            Err(e) => script.error = Some(format!("{e:#}")),
        }
    }

    /// The macro as it is on the screen, for this mouse.
    pub fn build(&self) -> Result<Macro> {
        Ok(self.fit(self.plain()?, self.play()))
    }

    fn plain(&self) -> Result<Macro> {
        if let Some(error) = self.text_error() {
            bail!("{error}");
        }
        match self.draft() {
            Some(draft) if self.unsaved() => draft.file()?.build(),
            _ => self.content().context("no macro selected")?.build(),
        }
    }

    /// Macros read from a mouse don't say how their button ran them. Swarm's
    /// looping ones were all started and stopped by a press.
    pub fn play(&self) -> Play {
        match (self.draft(), self.plain()) {
            (Some(draft), _) => draft.play,
            (None, Ok(m)) if matches!(m.playback, Playback::Repeat(_) | Playback::Unknown(..)) => {
                Play::Once
            }
            _ => Play::Toggle,
        }
    }

    fn save(&mut self) -> Result<()> {
        if let Some(error) = self.text_error() {
            bail!("{error}");
        }
        if !self.unsaved() {
            return Ok(());
        }
        let file = self.draft().context("no macro selected")?.file()?;
        let library = self.library.as_mut().context("no macro library")?;
        let path = library.entries[self.picked].path.clone();
        library.update(self.picked, file)?;
        self.drafts.remove(&path);
        Ok(())
    }

    /// Saves the macro on the screen under another name; the original goes back
    /// to what it was.
    fn copy(&mut self) -> Result<()> {
        ensure!(self.text_error().is_none(), "correct the text first");
        let mut file = self.draft().context("it can't be copied")?.file()?;
        let library = self.library.as_mut().context("no macro library")?;
        let taken = |n: &str| library.entries.iter().any(|e| e.content.name() == n);
        if taken(&file.name) {
            let name = (2..)
                .map(|n| format!("{} {n}", file.name))
                .find(|n| !taken(n));
            file.name = name.context("no free name")?;
        }
        file.build()?.encode(0, 0).map_err(anyhow::Error::msg)?;
        let path = library.entries[self.picked].path.clone();
        self.picked = library.add(file)?;
        self.drafts.remove(&path);
        Ok(())
    }

    /// Brings a backup back, but as an unsaved change if its macro still exists.
    fn restore(&mut self, index: usize) -> Result<()> {
        let saved = self.saved.get(index).context("no such backup")?.clone();
        let library = self.library.as_mut().context("no macro library")?;
        let (name, origin) = (saved.content.name(), saved.origin());
        if let Some(i) = library.entries.iter().position(|e| e.id() == saved.id) {
            let draft = Draft::new(&saved.content.file()?);
            self.picked = i;
            self.edit(|d| *d = draft);
            self.status = if self.unsaved() {
                format!("This is \"{name}\" from the backup. Save it to keep it, or Revert.")
            } else {
                format!("\"{name}\" is the same as the backup.")
            };
        } else {
            self.picked = match saved.content {
                Content::File(file) => library.add(file)?,
                Content::Record(data) => library.add_record(origin, &data)?,
            };
            self.status = format!("Restored \"{name}\" on this PC.");
        }
        self.place = Place::Pc;
        Ok(())
    }

    fn list_backups(&mut self) -> Result<()> {
        self.saved = match &self.backups {
            Some(backups) => backups.list()?,
            None => Vec::new(),
        };
        self.saved.truncate(MAX_BACKUPS);
        Ok(())
    }

    /// What the button in `Place::Mouse` holds, as far as is known.
    pub fn live(&self, profile: u8) -> Option<&[u8]> {
        self.on_mouse.as_ref()?.get(profile, self.live)
    }

    /// Goes to the PC's copy of a macro on the mouse, ready to be written back.
    fn open_copy(&mut self, profile: u8, new: bool) -> Result<()> {
        let data = self.live(profile).context("not known yet")?.to_vec();
        let copy = self.pc_copy(&data).filter(|(_, same)| *same || !new);
        let library = self.library.as_mut().context("no macro library")?;
        self.picked = match copy {
            Some((i, _)) => i,
            None => library.add_record(self.model, &data)?,
        };
        if let Some(i) = self.targets().iter().position(|&t| t == self.live) {
            self.target = i;
        }
        self.place = Place::Pc;
        Ok(())
    }

    /// The entry with the same macro and true, or one with its name and false.
    pub fn pc_copy(&self, data: &[u8]) -> Option<(usize, bool)> {
        let library = self.library.as_ref()?;
        // As it would be written to this mouse.
        let fitted = |e: &Entry| {
            let play = e.file().ok()?.play;
            let m = self.fit(e.content.build().ok()?, play);
            m.encode(0, 0).ok()
        };
        let same = || {
            let mut entries = library.entries.iter();
            entries.position(|e| {
                fitted(e).is_some_and(|held| library::body(&held) == library::body(data))
            })
        };
        if let Some(i) = library.find(data).or_else(same) {
            return Some((i, true));
        }
        let name = Macro::decode(data).ok()?.name;
        let entries = &library.entries;
        let i = entries.iter().position(|e| e.content.name() == name)?;
        Some((i, false))
    }

    pub fn recording(&self) -> bool {
        self.recorder.is_some()
    }

    pub fn stop(&mut self) {
        let Some(recorder) = self.recorder.take() else {
            return;
        };
        let steps = recorder.finish(Instant::now());
        if steps.is_empty() {
            self.status = "Nothing was recorded.".into();
            return;
        }
        self.edit(|d| {
            d.kind = Kind::Steps;
            d.end = "0".into();
            d.rows = steps
                .iter()
                .map(|s| row(&s.key, s.after_ms, s.down))
                .collect();
        });
        self.status = "Recorded, but not saved yet. Revert brings the old steps back.".into();
    }

    fn add(&mut self) -> Result<()> {
        let library = self.library.as_mut().context("no macro library")?;
        let name = (1..)
            .map(|n| format!("New macro {n}"))
            .find(|n| library.entries.iter().all(|e| e.content.name() != *n))
            .context("no free name")?;
        let timer = Timer {
            key: "1".into(),
            every_ms: 1000,
        };
        let file = MacroFile::with_timers(&name, vec![timer]);
        self.picked = library.add(file)?;
        Ok(())
    }

    fn delete(&mut self) -> Result<()> {
        let library = self.library.as_mut().context("no macro library")?;
        let path = library.entries.get(self.picked).map(|e| e.path.clone());
        library.delete(self.picked)?;
        if let Some(path) = path {
            self.drafts.remove(&path);
        }
        self.picked = self.picked.min(library.entries.len().saturating_sub(1));
        Ok(())
    }

    fn write(&mut self, profile: u8) -> Result<Request> {
        let play = self.play();
        let data = self
            .build()?
            .encode(profile, self.targets()[self.target])
            .map_err(anyhow::Error::msg)?;
        self.save()?;
        let slot = self.targets()[self.target];
        if let Some(on_mouse) = &mut self.on_mouse {
            let backups = self.backups.as_ref().context("no place for backups")?;
            on_mouse.replace(profile, slot, backups)?;
        }
        self.written = Some((data.clone(), play));
        Ok(Request::Write {
            data,
            button: play.button(self.model),
        })
    }

    /// What the buttons are known to run.
    pub fn held(&self) -> Option<&OnMouse> {
        self.on_mouse.as_ref()
    }

    /// Call it before a copied macro is written: backs up what it replaces.
    pub fn replacing(&mut self, data: &[u8]) -> Result<()> {
        let (profile, slot) = library::place(data).context("it belongs to no button")?;
        let on_mouse = self.on_mouse.as_mut().context("no list of macros")?;
        let backups = self.backups.as_ref().context("no place for backups")?;
        on_mouse.replace(profile, slot, backups).map(drop)
    }

    /// A copied macro is on the mouse now.
    pub fn copied(&mut self, data: &[u8]) {
        // Only a name would be missing.
        if let Some(on_mouse) = &mut self.on_mouse {
            let _ = on_mouse.set(data);
        }
    }

    pub fn written(&mut self) {
        if let Some((data, play)) = &self.written {
            // Only a name would be missing.
            if let Some(on_mouse) = &mut self.on_mouse {
                let _ = on_mouse.set(data);
            }
            let place = place(self.model, data[3], data[4]);
            if self.model.spec().tells_macros {
                let run = match play {
                    Play::Toggle => format!("Press {place} to start it and again to stop it"),
                    Play::Hold => format!("Hold {place} to run it"),
                    Play::Once => format!("Press {place} to run it"),
                };
                self.status = format!("Written and checked. {run}.");
                return;
            }
            let run = match play {
                Play::Toggle => format!("Press {place} to start it and again to stop it"),
                Play::Hold => format!("Hold {place} for a moment"),
                Play::Once => format!("Press {place} and let it finish"),
            };
            self.status = format!("Written. {run}, then press Check.");
        }
    }

    pub fn checked(&mut self, same: bool) {
        let Some((data, _)) = &self.written else {
            return;
        };
        let place = place(self.model, data[3], data[4]);
        self.status = if same {
            format!("Checked: {place} holds exactly this macro.")
        } else {
            format!(
                "The mouse shows only the macro that was started last, and that isn't this one. Start {place}, then check again."
            )
        };
    }

    pub fn read(&mut self, data: &[u8]) {
        self.status = self.keep(data).unwrap_or_else(|e| format!("Failed: {e:#}"));
    }

    fn keep(&mut self, data: &[u8]) -> Result<String> {
        let library = self.library.as_mut().context("no macro library")?;
        self.picked = library.add_record(self.model, data)?;
        let (profile, slot) = library::place(data).context("it belongs to no button")?;
        if let Some(on_mouse) = &mut self.on_mouse {
            on_mouse.set(data)?;
        }
        let name = library.entries[self.picked].content.name();
        self.live = slot;
        Ok(format!(
            "Saved \"{name}\" from {} on this PC.",
            place(self.model, profile, slot)
        ))
    }

    /// `table` holds the buttons of the active `profile`.
    pub fn update(
        &mut self,
        message: Message,
        profile: u8,
        table: Option<&[u8]>,
    ) -> Option<Request> {
        let result = self.handle(message, profile, table);
        self.follow();
        result.unwrap_or_else(|e| {
            self.status = format!("Failed: {e:#}");
            None
        })
    }

    fn handle(
        &mut self,
        message: Message,
        profile: u8,
        table: Option<&[u8]>,
    ) -> Result<Option<Request>> {
        match message {
            Message::Place(place) => {
                if place == Place::Backups {
                    self.list_backups()?;
                }
                self.place = place;
                self.status.clear();
            }
            Message::Live(slot) => {
                self.live = slot;
                self.status.clear();
            }
            Message::Open | Message::Take => {
                self.leave_text()?;
                self.status.clear();
                self.open_copy(profile, matches!(message, Message::Take))?;
            }
            Message::Restore(i) => {
                self.leave_text()?;
                self.restore(i)?;
            }
            Message::Mode(mode) => {
                self.leave_text()?;
                self.mode = mode;
                self.status.clear();
            }
            Message::Record => {
                self.status.clear();
                self.recorder = Some(Recorder::new());
            }
            Message::Stop => self.stop(),
            Message::Input(key, down, at) => self.record(key, down, at),
            Message::Click(key) => self.record(key, true, Instant::now()),
            Message::Strange => {
                if let Some(recorder) = &mut self.recorder {
                    recorder.strange = true;
                }
            }
            Message::Unfocused => {
                if let Some(recorder) = &mut self.recorder {
                    recorder.release_all(Instant::now());
                }
            }
            Message::Even(ms) => self.even = ms,
            Message::Evenly => {
                let ms = number(&self.even)?.to_string();
                self.edit(|d| {
                    d.set_kind(Kind::Steps);
                    d.rows.iter_mut().for_each(|r| r.ms.clone_from(&ms));
                });
            }
            Message::Type(text) => self.typed(text),
            Message::Copy => {
                self.copy()?;
                self.status = "Saved as a new macro on this PC.".into();
            }
            Message::End(ms) => self.edit(|d| d.end = ms),
            Message::Pick(i) => {
                self.leave_text()?;
                self.picked = i;
                self.status.clear();
            }
            Message::New => {
                self.leave_text()?;
                self.status.clear();
                self.add()?;
            }
            Message::Read => return Ok(Some(Request::Read)),
            Message::Say(text) => self.say = text,
            Message::Build => {
                let timers = timers_from_text(&self.say)?;
                self.leave_text()?;
                if self.draft().is_none() {
                    self.add()?;
                }
                self.edit(|d| {
                    d.kind = Kind::Timers;
                    d.rows = timers
                        .iter()
                        .map(|t| row(&t.key, t.every_ms, true))
                        .collect();
                });
                self.status = "Built. Check the timeline before you write it.".into();
            }
            Message::Name(name) => self.edit(|d| d.name = name),
            Message::Play(play) => self.edit(|d| d.play = play),
            Message::Kind(kind) => self.edit(|d| d.set_kind(kind)),
            Message::Key(i, key) => self.edit(|d| d.rows[i].key = key),
            Message::Time(i, ms) => self.edit(|d| d.rows[i].ms = ms),
            Message::Nudge(i, up) => self.edit(|d| {
                if let Ok(ms) = number(&d.rows[i].ms) {
                    let step = if ms >= 1000 { 500 } else { 10 };
                    let ms = if up {
                        ms.saturating_add(step)
                    } else {
                        ms.saturating_sub(step).max(10)
                    };
                    d.rows[i].ms = ms.to_string();
                }
            }),
            Message::Down(i) => self.edit(|d| d.rows[i].down = !d.rows[i].down),
            Message::Add => self.edit(|d| match d.kind {
                Kind::Steps => d.rows.extend([row("1", 100, true), row("1", 50, false)]),
                _ => d.rows.push(row("", 1000, true)),
            }),
            Message::Remove(i) => self.edit(|d| {
                d.rows.remove(i);
            }),
            Message::Keys(keys) => self.edit(|d| d.keys = keys),
            Message::Min(ms) => self.edit(|d| d.min = ms),
            Message::Max(ms) => self.edit(|d| d.max = ms),
            Message::Shuffle => self.edit(|d| d.seed = d.seed.wrapping_add(1)),
            Message::Whole(whole) => self.whole = Some(whole),
            Message::Save => {
                self.save()?;
                self.status = "Saved on this PC. The version before is in Backups.".into();
            }
            Message::Revert => {
                if let Some(e) = self
                    .library
                    .as_ref()
                    .and_then(|l| l.entries.get(self.picked))
                {
                    self.drafts.remove(&e.path);
                }
                self.script = None;
                self.status.clear();
            }
            Message::Delete => self.question = Some(Question::Delete),
            Message::Target(i) => self.target = i,
            Message::Write => {
                let table = table.context("the mouse's buttons aren't read yet")?;
                let slot = self.targets()[self.target];
                // Some mice tell if there is nothing to replace.
                let none = self.model.spec().tells_macros
                    && self.held().is_some_and(|h| h.get(profile, slot).is_none());
                if macro_trigger(table, slot).is_some() && !none {
                    self.question = Some(Question::Replace);
                } else {
                    return self.write(profile).map(Some);
                }
            }
            Message::Check => {
                return Ok({
                    let data = self.written.as_ref().map(|(data, _)| data.clone());
                    data.map(Request::Check)
                });
            }
            Message::Cancel => self.question = None,
            Message::Confirm => match self.question.take() {
                Some(Question::Delete) => {
                    self.script = None;
                    self.delete()?;
                    self.status = "Deleted from this PC. It is still in Backups.".into();
                }
                Some(Question::Replace) => return self.write(profile).map(Some),
                None => {}
            },
        }
        Ok(None)
    }

    fn record(&mut self, key: u8, down: bool, at: Instant) {
        if let Some(recorder) = &mut self.recorder
            && !recorder.add(key, down, at)
        {
            self.stop();
        }
    }

    pub fn dialog(&self, profile: u8) -> Option<Dialog> {
        let name = self.content().map(Content::name).unwrap_or_default();
        let (title, body, action) = match self.question? {
            Question::Delete => (
                format!("Delete \"{name}\"?"),
                "It is deleted from this PC, but stays in Backups. A copy on the mouse stays there too.".to_string(),
                "Delete",
            ),
            Question::Replace => (
                format!(
                    "Replace the macro on {}?",
                    place(self.model, profile, self.targets()[self.target])
                ),
                self.on_mouse
                    .as_ref()
                    .and_then(|m| m.name(profile, self.targets()[self.target]))
                    .map_or_else(
                        || {
                            "It isn't saved on this PC, and the mouse can't give it back. To keep it, cancel, start it on the mouse and press Save from mouse.".to_string()
                        },
                        |n| format!("It holds \"{n}\". That is backed up first, see Backups."),
                    ),
                "Replace",
            ),
        };
        Some(Dialog {
            title,
            body,
            action,
            confirm: AppMessage::Macros(Message::Confirm),
            cancel: AppMessage::Macros(Message::Cancel),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::air::BUTTONS_LEN;
    use crate::protocol::with_button;

    fn page(name: &str) -> Page {
        let dir = std::env::temp_dir().join(format!("kone-page-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let backups = Backups::new(dir.join("backups"));
        Page::new(
            Some(Library::open(dir.join("macros"), backups.clone()).unwrap()),
            Some(OnMouse::open(Model::Air, dir.join("on-mouse"))),
            Some(backups),
            String::new(),
        )
    }

    #[test]
    fn drafts_keep_every_kind_of_file() {
        for text in [
            include_str!("../../../examples/one-and-two.json"),
            include_str!("../../../examples/random.json"),
            include_str!("../../../examples/calibration.json"),
        ] {
            let file: MacroFile = serde_json::from_str(text).unwrap();
            assert_eq!(Draft::new(&file).file().unwrap(), file);
        }
    }

    #[test]
    fn every_kind_starts_out_valid() {
        let file = MacroFile::with_timers("x", timers_from_text("1 every 1 s").unwrap());
        let mut draft = Draft::new(&file);
        for kind in [Kind::Random, Kind::Steps, Kind::Timers] {
            draft.set_kind(kind);
            draft.file().unwrap();
        }
    }

    #[test]
    fn builds_saves_and_asks_before_replacing() {
        let mut p = page("write");
        let table = vec![0; BUTTONS_LEN];
        let send = |p: &mut Page, m, t: &[u8]| p.update(m, 2, Some(t));
        send(&mut p, Message::New, &table);
        send(
            &mut p,
            Message::Say("1 every 100 ms, 2 every 5 s".into()),
            &table,
        );
        send(&mut p, Message::Build, &table);
        assert!(p.unsaved());

        let Some(Request::Write { data, button }) = send(&mut p, Message::Write, &table) else {
            panic!("not written: {}", p.status);
        };
        assert_eq!(&data[3..5], [2, Model::Air.spec().macro_slots[0]]);
        assert_eq!(button, actions::MACRO_TOGGLE);
        assert!(!p.unsaved(), "writing also saves");

        let taken = with_button(
            &table,
            Model::Air.spec().macro_slots[0],
            actions::MACRO_HOLD,
        );
        assert_eq!(send(&mut p, Message::Write, &taken), None);
        assert_eq!(send(&mut p, Message::Cancel, &taken), None);
        assert_eq!(send(&mut p, Message::Confirm, &taken), None);
        send(&mut p, Message::Write, &taken);
        assert_eq!(
            send(&mut p, Message::Confirm, &taken),
            Some(Request::Write { data, button })
        );

        send(&mut p, Message::Play(Play::Once), &table);
        let Some(Request::Write { data, button }) = send(&mut p, Message::Write, &table) else {
            panic!("not written: {}", p.status);
        };
        assert_eq!(
            (&data[77..81], button),
            (&[0, 0, 1, 0][..], actions::MACRO_ONCE)
        );

        // The name shows up once the write is confirmed, and reading adds nothing.
        let action = button;
        assert_eq!(
            p.describe(2, Model::Air.spec().macro_slots[0], action),
            "Macro, name unknown"
        );
        p.written();
        assert_eq!(
            p.describe(2, Model::Air.spec().macro_slots[0], action),
            "Macro: New macro 1"
        );
        let known = p.library.as_ref().unwrap().entries.len();
        p.read(&data);
        assert!(p.status.starts_with("Saved"), "{}", p.status);
        assert_eq!(p.library.as_ref().unwrap().entries.len(), known);

        send(&mut p, Message::Time(0, "abc".into()), &table);
        assert_eq!(send(&mut p, Message::Write, &table), None);
        assert!(p.status.contains("abc"), "{}", p.status);
        send(&mut p, Message::Revert, &table);
        send(&mut p, Message::Delete, &table);
        send(&mut p, Message::Confirm, &table);
        assert!(p.content().is_none());
    }

    /// Swarm's kind of macro: Q held for about 120 ms, and a pause at the end.
    fn record_from_swarm() -> Vec<u8> {
        use crate::decode::{Event, Pause};
        let event = |long, short, pressed| Event {
            pause: Pause { long, short },
            pressed,
            key: 0x14,
        };
        let m = Macro {
            header_lost: false,
            group: "Game".into(),
            name: "swarm".into(),
            playback: Playback::WhilePressed,
            events: vec![event(0, 1, true), event(7, 10, false)],
            tail: 7,
        };
        m.encode(4, Model::Air.spec().macro_slots[1]).unwrap()
    }

    #[test]
    fn edits_a_macro_from_the_mouse_and_can_go_back() {
        let mut p = page("live");
        let table = with_button(
            &[0; BUTTONS_LEN],
            Model::Air.spec().macro_slots[1],
            actions::MACRO_TOGGLE,
        );
        let send = |p: &mut Page, m| p.update(m, 4, Some(&table));
        let data = record_from_swarm();
        p.read(&data);
        assert_eq!(
            (p.live, p.pc_copy(&data)),
            (Model::Air.spec().macro_slots[1], Some((0, true)))
        );

        // An untouched record is written exactly as it was read.
        send(&mut p, Message::Open);
        assert_eq!((p.place, p.target), (Place::Pc, 1));
        send(&mut p, Message::Write);
        let Some(Request::Write { data: same, .. }) = send(&mut p, Message::Confirm) else {
            panic!("not written: {}", p.status);
        };
        assert_eq!(same, data);
        p.written();

        send(&mut p, Message::Key(0, "E".into()));
        send(&mut p, Message::Key(1, "E".into()));
        send(&mut p, Message::Write);
        assert!(matches!(
            send(&mut p, Message::Confirm),
            Some(Request::Write { .. })
        ));
        assert_eq!(p.pc_copy(&data), Some((0, false)), "same name, other keys");

        send(&mut p, Message::Place(Place::Backups));
        let slot = library::slot_id(Model::Air, 4, Model::Air.spec().macro_slots[1]);
        let on_mouse = p.saved.iter().position(|s| s.id == slot).unwrap();
        let edited = p.saved.iter().position(|s| s.id.starts_with("mouse-"));
        assert_eq!(
            p.saved[edited.unwrap()].content,
            Content::Record(data.clone())
        );
        // An earlier version comes back into its own macro, unsaved.
        send(&mut p, Message::Restore(edited.unwrap()));
        assert!(p.unsaved(), "{}", p.status);
        assert_eq!(p.draft().unwrap().rows[0].key, "Q");
        assert_eq!(p.library.as_ref().unwrap().entries.len(), 1);
        send(&mut p, Message::Revert);
        // What the button held comes back as a macro of its own.
        send(&mut p, Message::Place(Place::Backups));
        send(&mut p, Message::Restore(on_mouse));
        assert_eq!(p.library.as_ref().unwrap().entries.len(), 2);
        assert_eq!(p.pc_copy(&data), Some((1, true)));
    }

    #[test]
    fn text_and_editor_show_the_same_macro() {
        let mut p = page("text");
        let send = |p: &mut Page, m| p.update(m, 0, None);
        let paste = |p: &mut Page, text: &str| {
            send(p, Message::Type(text.into()));
        };
        send(&mut p, Message::New);
        send(&mut p, Message::Mode(Mode::Text));
        let shown = p.script.as_ref().unwrap().text.clone();
        assert_eq!(shown.trim(), "1 every 1000 ms");

        paste(&mut p, "tap Q 50\nwait 200\n");
        assert_eq!(p.text_error(), None);
        assert_eq!(p.build().unwrap().events.len(), 2);
        assert_eq!(p.draft().unwrap().end, "200");

        paste(&mut p, "tap Q 50\nwiat 200");
        assert!(p.text_error().unwrap().contains("line 2"));
        assert!(p.build().is_err() && p.unsaved());
        send(&mut p, Message::Mode(Mode::Edit));
        assert_eq!(p.mode, Mode::Text, "the text would be lost");
        send(&mut p, Message::Save);
        assert!(p.status.starts_with("Failed"), "{}", p.status);

        send(&mut p, Message::Revert);
        assert!(!p.unsaved());
        let shown = p.script.as_ref().unwrap().text.clone();
        assert_eq!(shown.trim(), "1 every 1000 ms");
        send(&mut p, Message::Mode(Mode::Edit));
        assert_eq!(p.mode, Mode::Edit);
    }

    #[test]
    fn records_and_saves_as_a_copy() {
        let mut p = page("record");
        let send = |p: &mut Page, m| p.update(m, 0, None);
        send(&mut p, Message::New);
        send(&mut p, Message::Record);
        assert!(p.recording());
        let now = Instant::now();
        send(&mut p, Message::Input(0x14, true, now));
        let later = now + std::time::Duration::from_millis(80);
        send(&mut p, Message::Input(0x14, false, later));
        send(&mut p, Message::Click(0xf0));
        send(&mut p, Message::Stop);
        assert!(!p.recording() && p.unsaved());
        let rows = p.draft().unwrap().rows;
        let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["Q", "Q", "LeftClick", "LeftClick"]);
        assert_eq!((rows[0].ms.as_str(), rows[1].ms.as_str()), ("100", "80"));

        send(&mut p, Message::Copy);
        let names: Vec<String> = p
            .library
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .map(|e| e.content.name())
            .collect();
        assert_eq!(names, ["New macro 1", "New macro 1 2"]);
        assert!(!p.unsaved());
        assert_eq!(p.build().unwrap().events.len(), 4);

        // Stopping without a key changes nothing.
        send(&mut p, Message::Record);
        send(&mut p, Message::Stop);
        assert!(!p.unsaved());
    }

    #[test]
    fn a_rhythm_can_be_written_out_as_steps() {
        let file = MacroFile::with_timers("x", timers_from_text("1 every 1 s").unwrap());
        let mut draft = Draft::new(&file);
        draft.play = Play::Hold;
        draft.set_kind(Kind::Steps);
        assert_eq!((draft.name.as_str(), draft.play), ("x", Play::Hold));
        assert_eq!(
            draft.file().unwrap().build().unwrap(),
            file.build().unwrap()
        );
    }

    #[test]
    fn the_ultra_loops_macros_of_the_pc() {
        let dir = std::env::temp_dir().join(format!("kone-ultra-macros-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let backups = Backups::new(dir.join("backups"));
        let mut library = Library::open(dir.join("macros"), backups.clone()).unwrap();
        let timer = Timer {
            key: "1".into(),
            every_ms: 100,
        };
        library
            .add(MacroFile::with_timers("loop", vec![timer]))
            .unwrap();
        let held = OnMouse::open(Model::Ultra, dir.join("held"));
        let mut page = Page::new(Some(library), Some(held), Some(backups), String::new());
        page.model = Model::Ultra;
        let table = vec![0; crate::ultra::BUTTONS_LEN];
        page.update(Message::Target(1), 4, Some(&table));
        let asked = page.update(Message::Write, 4, Some(&table));
        let Some(Request::Write { data, button }) = asked else {
            panic!("{}", page.status)
        };
        assert_eq!((button, &data[3..5]), ([0, 1, 1, 7], &[4, 8][..]));
        let m = Macro::decode(&data).unwrap();
        assert_eq!(m.playback, Playback::UntilPressed);
        assert!(!page.unsaved(), "the file is for every mouse");
        page.written();
        assert!(page.status.contains("Rear top in profile 5"));
        assert_eq!(page.pc_copy(&data), Some((0, true)));

        // Read from the mouse, it can be written to the Air.
        let library = page.library.as_mut().unwrap();
        library.delete(0).unwrap();
        for (loops, play) in [(2, Play::Toggle), (1, Play::Hold)] {
            let mut read = data.clone();
            read[77] = loops;
            crate::protocol::set_checksum(&mut read);
            page.read(&read);
            assert_eq!((page.play(), page.pc_copy(&read)), (play, Some((0, true))));
            assert_eq!(page.build().unwrap().encode(4, 8).unwrap(), read);
            page.model = Model::Air;
            assert_eq!(page.build().unwrap().playback, Playback::WhilePressed);
            page.model = Model::Ultra;
            page.library.as_mut().unwrap().delete(0).unwrap();
        }
        for (play, loops, button) in [
            (Play::Toggle, [2, 0, 0, 0], [0, 1, 1, 7]),
            (Play::Hold, [1, 0, 0, 0], [0, 1, 2, 7]),
            (Play::Once, [0, 0, 1, 0], actions::MACRO_ONCE),
        ] {
            page.update(Message::New, 4, None);
            page.update(Message::Play(play), 4, None);
            page.update(Message::Target(1), 4, None);
            let Some(Request::Write { data, button: b }) =
                page.update(Message::Write, 4, Some(&table))
            else {
                panic!("{}", page.status)
            };
            assert_eq!((&data[77..81], b), (&loops[..], button));
            // The buttons page offers the same for it.
            page.copied(&data);
            let offered = page.choices(Group::Macro, (4, 8), [0, 0, 2, 2]);
            assert_eq!(offered, [(button, "Macro".to_owned(), false)]);
        }
        // Nothing was written, so `data` is still the last one known.
        page.copied(&data);

        // The mouse tells that another program wrote one, and then none.
        let mut other = data.clone();
        other[45] = b'x';
        crate::protocol::set_checksum(&mut other);
        page.seen(4, 8, Some(&other));
        assert_eq!(page.held().unwrap().name(4, 8).unwrap(), "xoop");
        page.seen(4, 8, None);
        assert_eq!(page.held().unwrap().name(4, 8), None);
        page.update(Message::Place(Place::Backups), 4, None);
        let names: Vec<_> = page.saved.iter().map(|s| s.content.name()).collect();
        assert_eq!(names[..2], ["xoop", "loop"]);
        let place = library::slot_of(&page.saved[0].id);
        assert_eq!(place, Some((Model::Ultra, 4, 8)));

        page.update(Message::New, 4, None);
        assert_eq!(page.draft().unwrap().kind, Kind::Timers);
        assert!(page.build().is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
