//! The macros page: what the mouse holds, a library on the PC with an editor,
//! and backups.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use cosmic::iced::{self, Alignment, Length, keyboard, mouse, window};
use cosmic::widget::{self, svg, text, text_editor};
use cosmic::{Element, theme};

use crate::recorder::{self, Recorder};
use crate::{Work, accent, choice, class, group, state};
use kone_tool::actions::{self, Record};
use kone_tool::decode::{self, EVENTS_LEN, Macro, Playback, macro_trigger, record};
use kone_tool::library::{self, Backups, Content, Library, OnMouse, Saved};
use kone_tool::protocol::SLOTS;
use kone_tool::script;
use kone_tool::timers::{MacroFile, Play, Random, Step, Timer, timers_from_text};

/// Buttons that may hold a macro. Without the plain clicks and scrolling, which
/// are easy to miss, and Easy-Shift itself.
const TARGETS: [u8; 18] = [
    9, 10, 5, 6, 7, 8, 11, 12, 2, 24, 25, 20, 21, 22, 23, 26, 27, 17,
];
const CHART_WIDTH: f32 = 700.0;
/// The list of macros or buttons on the left.
const LIST_WIDTH: f32 = 180.0;
const ROW_HEIGHT: f32 = 36.0;
/// All rows together, so that the editor below stays in view.
const CHART_HEIGHT: f32 = 150.0;
/// Longer macros show only their first second at first.
const SHORT_MS: f64 = 5000.0;
/// Rows of the step editor that are shown at most.
const MAX_ROWS: usize = 60;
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
struct Row {
    key: String,
    ms: String,
    /// Only for steps.
    down: bool,
}

/// A macro as typed, which may not make sense yet.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Draft {
    name: String,
    group: String,
    play: Play,
    kind: Kind,
    rows: Vec<Row>,
    /// Pause after the last step.
    end: String,
    /// Only for random pauses.
    keys: String,
    min: String,
    max: String,
    seed: u64,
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
    fn new(file: &MacroFile) -> Self {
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
    Type(text_editor::Action),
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
enum Question {
    Delete,
    Replace,
}

/// The text that is being edited, and what it means so far.
struct Script {
    content: text_editor::Content<cosmic::Renderer>,
    file: MacroFile,
    error: Option<String>,
}

pub struct Page {
    place: Place,
    /// Slot of the button shown in `Place::Mouse`.
    live: u8,
    backups: Option<Backups>,
    saved: Vec<Saved>,
    mode: Mode,
    recorder: Option<Recorder>,
    even: String,
    script: Option<Script>,
    library: Option<Library>,
    on_mouse: Option<OnMouse>,
    picked: usize,
    /// Unsaved edits, by file.
    drafts: BTreeMap<PathBuf, Draft>,
    say: String,
    /// Unless chosen, it depends on the length.
    whole: Option<bool>,
    target: usize,
    /// The last macro written, to compare with the mouse.
    written: Option<(Vec<u8>, Play)>,
    question: Option<Question>,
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
        let on_mouse = OnMouse::default_dir().ok().map(OnMouse::open);
        Self::new(library, on_mouse, backups.ok(), status)
    }

    pub fn new(
        library: Option<Library>,
        on_mouse: Option<OnMouse>,
        backups: Option<Backups>,
        status: String,
    ) -> Self {
        Self {
            place: Place::Mouse,
            live: TARGETS[0],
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

    /// Preselects the button that was selected on the buttons page.
    pub fn aim(&mut self, slot: u8) {
        self.live = slot;
        if let Some(i) = TARGETS.iter().position(|&t| t == slot) {
            self.target = i;
        }
    }

    fn content(&self) -> Option<&Content> {
        let entry = self.library.as_ref()?.entries.get(self.picked)?;
        Some(&entry.content)
    }

    /// `None` if the macro can't be edited.
    fn draft(&self) -> Option<Draft> {
        let entry = self.library.as_ref()?.entries.get(self.picked)?;
        match self.drafts.get(&entry.path) {
            Some(draft) => Some(draft.clone()),
            None => Some(Draft::new(&entry.content.file().ok()?)),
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
        if entry.content.file().is_ok_and(|f| Draft::new(&f) == draft) {
            self.drafts.remove(&entry.path);
        } else {
            self.drafts.insert(entry.path.clone(), draft);
        }
        self.status.clear();
    }

    fn unsaved(&self) -> bool {
        let entry = self
            .library
            .as_ref()
            .and_then(|l| l.entries.get(self.picked));
        entry.is_some_and(|e| self.drafts.contains_key(&e.path)) || self.text_error().is_some()
    }

    fn text_error(&self) -> Option<&str> {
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
                    content: text_editor::Content::with_text(&script::to_text(&file)),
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

    fn typed(&mut self, action: text_editor::Action) {
        let Some(draft) = self.draft() else { return };
        let Some(script) = &mut self.script else {
            return;
        };
        let edit = action.is_edit();
        script.content.perform(action);
        if !edit {
            return;
        }
        let names = MacroFile {
            name: draft.name.clone(),
            group: draft.group.clone(),
            play: draft.play,
            ..MacroFile::default()
        };
        match script::from_text(&script.content.text(), &names) {
            Ok(file) => {
                let new = Draft::new(&file);
                script.file = file;
                script.error = None;
                self.edit(|d| *d = new);
            }
            Err(e) => script.error = Some(format!("{e:#}")),
        }
    }

    /// The macro as it is on the screen.
    fn build(&self) -> Result<Macro> {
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
    fn play(&self) -> Play {
        match (self.draft(), self.build()) {
            (Some(draft), _) => draft.play,
            (None, Ok(m)) if m.playback != Playback::WhilePressed => Play::Once,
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
        let name = saved.content.name();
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
                Content::Record(data) => library.add_record(&data)?,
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
    fn live(&self, profile: u8) -> Option<&[u8]> {
        self.on_mouse.as_ref()?.get(profile, self.live)
    }

    /// Goes to the PC's copy of a macro on the mouse, ready to be written back.
    fn open_copy(&mut self, profile: u8, new: bool) -> Result<()> {
        let data = self.live(profile).context("not known yet")?.to_vec();
        let copy = self.pc_copy(&data).filter(|(_, same)| *same || !new);
        let library = self.library.as_mut().context("no macro library")?;
        self.picked = match copy {
            Some((i, _)) => i,
            None => library.add_record(&data)?,
        };
        if let Some(i) = TARGETS.iter().position(|&t| t == self.live) {
            self.target = i;
        }
        self.place = Place::Pc;
        Ok(())
    }

    /// The entry with the same macro and true, or one with its name and false.
    fn pc_copy(&self, data: &[u8]) -> Option<(usize, bool)> {
        let library = self.library.as_ref()?;
        if let Some(i) = library.find(data) {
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
        self.picked = library.add(MacroFile::with_timers(&name, vec![timer]))?;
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
            .encode(profile, TARGETS[self.target])
            .map_err(anyhow::Error::msg)?;
        self.save()?;
        let slot = TARGETS[self.target];
        if let Some(on_mouse) = &mut self.on_mouse {
            let backups = self.backups.as_ref().context("no place for backups")?;
            on_mouse.replace(profile, slot, backups)?;
        }
        self.written = Some((data.clone(), play));
        Ok(Request::Write {
            data,
            button: play.button(),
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
            let place = place(data[3], data[4]);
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
        let place = place(data[3], data[4]);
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
        self.picked = library.add_record(data)?;
        let (profile, slot) = library::place(data).context("it belongs to no button")?;
        if let Some(on_mouse) = &mut self.on_mouse {
            on_mouse.set(data)?;
        }
        let name = library.entries[self.picked].content.name();
        self.live = slot;
        Ok(format!(
            "Saved \"{name}\" from {} on this PC.",
            place(profile, slot)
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
            Message::Type(action) => self.typed(action),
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
                if macro_trigger(table, TARGETS[self.target]).is_some() {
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

    pub fn dialog(&self, profile: u8) -> Option<Element<'_, Message>> {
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
                    place(profile, TARGETS[self.target])
                ),
                self.on_mouse
                    .as_ref()
                    .and_then(|m| m.name(profile, TARGETS[self.target]))
                    .map_or_else(
                        || {
                            "It isn't saved on this PC, and the mouse can't give it back. To keep it, cancel, start it on the mouse and press Save from mouse.".to_string()
                        },
                        |n| format!("It holds \"{n}\". That is backed up first, see Backups."),
                    ),
                "Replace",
            ),
        };
        Some(
            widget::dialog()
                .title(title)
                .body(body)
                .primary_action(widget::button::destructive(action).on_press(Message::Confirm))
                .secondary_action(widget::button::standard("Cancel").on_press(Message::Cancel))
                .into(),
        )
    }

    pub fn view<'a>(
        &'a self,
        profile: u8,
        table: Option<&[u8]>,
        work: Option<Work>,
    ) -> Element<'a, Message> {
        if let Some(recorder) = &self.recorder {
            return recording(recorder);
        }
        let places = [
            ("On the mouse", Place::Mouse),
            ("On this PC", Place::Pc),
            ("Backups", Place::Backups),
        ];
        let mut head = vec![text::title3("Macros").width(Length::Fill).into()];
        head.extend(
            places
                .into_iter()
                .map(|(name, p)| choice(name, p == self.place, Message::Place(p)).into()),
        );
        let head = widget::row::with_children(head)
            .spacing(8)
            .align_y(Alignment::Center);
        let (list, page, bar) = match self.place {
            Place::Mouse => {
                let (list, page) = self.mouse_page(profile, table);
                (list, page, self.mouse_bar(table.is_some(), work))
            }
            Place::Pc => {
                let built = self.build();
                let valid = built.is_ok();
                (
                    self.pc_list(),
                    self.pc_page(built),
                    self.bar(profile, table, work, valid),
                )
            }
            Place::Backups => (
                vec![],
                self.backups_page(),
                text::body(self.status.as_str()).into(),
            ),
        };
        let page = widget::column::with_children(page)
            .spacing(12)
            // Keeps the scrollbar off the content.
            .padding([0, 14, 0, 0]);
        let mut body: Vec<Element<_>> = vec![];
        if !list.is_empty() {
            let list = widget::column::with_children(list)
                .spacing(6)
                .padding([0, 12, 0, 0]);
            body.push(
                widget::scrollable(list)
                    .width(Length::Fixed(LIST_WIDTH))
                    .height(Length::Fill)
                    .into(),
            );
            body.push(widget::divider::vertical::default().into());
        }
        body.push(
            widget::scrollable(page)
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        );
        widget::column::with_children(vec![
            head.into(),
            widget::row::with_children(body)
                .spacing(12)
                .height(Length::Fill)
                .into(),
            widget::divider::horizontal::default().into(),
            bar,
        ])
        .spacing(12)
        .into()
    }

    /// The buttons that run a macro, and the macro of the chosen one.
    fn mouse_page<'a>(
        &'a self,
        profile: u8,
        table: Option<&[u8]>,
    ) -> (Vec<Element<'a, Message>>, Vec<Element<'a, Message>>) {
        let Some(table) = table else {
            return (vec![], vec![text::body("Reading the mouse...").into()]);
        };
        let slots: Vec<u8> = (0..SLOTS)
            .filter(|&s| macro_trigger(table, s).is_some())
            .collect();
        if slots.is_empty() {
            return (vec![], vec![
                text::body(format!(
                    "No button in profile {} runs a macro. Choose one under On this PC and write it to a button.",
                    profile + 1
                ))
                .into(),
            ]);
        }
        let buttons = slots.iter().map(|&slot| {
            let name = self.on_mouse.as_ref().and_then(|m| m.name(profile, slot));
            let label = widget::column::with_children(vec![
                text::caption(decode::slot_name(slot)).into(),
                text::body(name.unwrap_or_else(|| "Name unknown".into())).into(),
            ]);
            widget::button::custom(label)
                .class(class(slot == self.live))
                .padding([6, 12])
                .width(Length::Fill)
                .on_press(Message::Live(slot))
                .into()
        });
        let mut list = vec![text::caption(format!("Profile {}", profile + 1)).into()];
        list.extend(buttons);
        let mut page = vec![];
        let Some(trigger) = macro_trigger(table, self.live) else {
            return (list, page);
        };
        let known = self.live(profile);
        let decoded = known.and_then(|data| Some((data, Macro::decode(data).ok()?)));
        let Some((data, m)) = decoded else {
            page.push(
                text::body("This PC hasn't seen this macro yet. Start it with its button, then press Save from mouse.")
                    .into(),
            );
            return (list, page);
        };
        let play = match trigger {
            "while held" => Play::Hold,
            "play once" => Play::Once,
            _ => Play::Toggle,
        };
        let open = |label| widget::button::suggested(label).on_press(Message::Open);
        let (relation, actions): (_, Vec<Element<_>>) = match self.pc_copy(data) {
            Some((_, true)) => ("This PC has the same version.", vec![open("Edit").into()]),
            Some((_, false)) => (
                "The version on this PC is different; the mouse still runs this one.",
                vec![
                    widget::button::standard("Copy this one to the PC")
                        .on_press(Message::Take)
                        .into(),
                    open("Open the PC version").into(),
                ],
            ),
            None => (
                "It isn't in the list on this PC. Editing puts a copy there.",
                vec![open("Edit").into()],
            ),
        };
        let mut line = vec![text::body(relation).width(Length::Fill).into()];
        line.extend(actions);
        page.push(
            widget::row::with_children(line)
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
        );
        page.push(self.timeline(&m, play));
        (list, page)
    }

    fn mouse_bar(&self, ready: bool, work: Option<Work>) -> Element<'_, Message> {
        let status = if self.status.is_empty() {
            "The mouse can't list its macros, so this shows what was last written or saved from here."
        } else {
            &self.status
        };
        widget::row::with_children(vec![
            state(work, status),
            widget::button::standard("Save from mouse")
                .on_press_maybe((ready && work.is_none()).then_some(Message::Read))
                .into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }

    fn backups_page(&self) -> Vec<Element<'_, Message>> {
        let mut page = vec![
            text::body("A copy is kept here whenever a macro is changed, deleted, or replaced on the mouse. Restoring only changes the list on this PC.")
                .into(),
        ];
        if self.saved.is_empty() {
            page.push(text::body("No backups yet.").into());
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |d| d.as_millis() as u64);
        let mut rows: Vec<Element<_>> = vec![];
        for (i, saved) in self.saved.iter().enumerate() {
            let entries = self.library.iter().flat_map(|l| &l.entries);
            let origin = if let Some(slot) = library::slot_of(&saved.id) {
                format!("was on {}", place(slot.0, slot.1))
            } else if entries.into_iter().any(|e| e.id() == saved.id) {
                "earlier version".into()
            } else {
                "deleted".into()
            };
            let ago = ago(now.saturating_sub(saved.unix_ms) / 1000);
            if i > 0 {
                rows.push(widget::divider::horizontal::light().into());
            }
            rows.push(
                widget::row::with_children(vec![
                    text::body(saved.content.name())
                        .width(Length::Fixed(220.0))
                        .into(),
                    text::body(origin).width(Length::Fill).into(),
                    text::body(ago).width(Length::Fixed(130.0)).into(),
                    widget::button::standard("Restore")
                        .on_press(Message::Restore(i))
                        .into(),
                ])
                .spacing(12)
                .align_y(Alignment::Center)
                .into(),
            );
        }
        if !rows.is_empty() {
            page.push(
                widget::container(widget::column::with_children(rows).spacing(8))
                    .class(theme::Container::Card)
                    .padding(12)
                    .width(Length::Fill)
                    .into(),
            );
        }
        page
    }

    fn pc_list(&self) -> Vec<Element<'_, Message>> {
        let mut names = vec![];
        if let Some(library) = &self.library {
            for (i, e) in library.entries.iter().enumerate() {
                let draft = self.drafts.get(&e.path);
                let mut name = draft.map_or_else(|| e.content.name(), |d| format!("{} *", d.name));
                if let Content::Record(data) = &e.content
                    && let Some((p, slot)) = library::place(data)
                    && library
                        .entries
                        .iter()
                        .any(|o| o.path != e.path && o.content.name() == name)
                {
                    name = format!("{name} (profile {}, {})", p + 1, decode::slot_name(slot));
                }
                names.push(
                    choice(name, i == self.picked, Message::Pick(i))
                        .width(Length::Fill)
                        .into(),
                );
            }
            names.push(
                widget::button::text("+ New macro")
                    .on_press(Message::New)
                    .into(),
            );
        }
        names
    }

    fn pc_page(&self, built: Result<Macro>) -> Vec<Element<'_, Message>> {
        let mut page = vec![];
        if self.content().is_none() {
            if self.library.is_some() {
                page.push(text::body("No macros on this PC yet. Add a new one.").into());
            }
            return page;
        }
        let timeline = match &built {
            Ok(m) => self.timeline(m, self.play()),
            Err(e) => text::body(format!("Can't be built yet: {e:#}")).into(),
        };
        let Some(draft) = self.draft() else {
            let error = self.content().map(Content::file);
            let error = error.and_then(Result::err).map(|e| format!(": {e:#}"));
            let error = error.unwrap_or_default();
            page.push(
                text::body(format!("This macro can be written, but not edited{error}.")).into(),
            );
            page.push(timeline);
            return page;
        };
        page.push(head(&draft));
        let body = match self.mode {
            Mode::Record => self.record_page(),
            Mode::Edit => {
                let describe = widget::row::with_children(vec![
                    text::body("Describe it").width(Length::Fixed(140.0)).into(),
                    widget::text_input("1 every 100 ms and 2 every 5 s", &self.say)
                        .on_input(Message::Say)
                        .on_submit(|_| Message::Build)
                        .width(Length::Fixed(400.0))
                        .into(),
                    widget::button::standard("Build it")
                        .on_press(Message::Build)
                        .into(),
                ])
                .spacing(8)
                .align_y(Alignment::Center);
                widget::column::with_children(vec![describe.into(), editor(&draft)])
                    .spacing(8)
                    .into()
            }
            Mode::Text => self.text_page(),
        };
        let modes = [
            ("Record", Mode::Record),
            ("Edit", Mode::Edit),
            ("Text", Mode::Text),
        ];
        let modes = modes.map(|(name, m)| choice(name, m == self.mode, Message::Mode(m)).into());
        let body = group("Keys", "", modes, body);
        // The list of steps can be long; the others have a fixed height.
        page.extend(match self.mode {
            Mode::Edit => [timeline, body],
            _ => [body, timeline],
        });
        page
    }

    fn record_page(&self) -> Element<'_, Message> {
        widget::column::with_children(vec![
            text::body("Press Start, then type the macro as you would play it. The pauses are recorded too, and the new steps replace the current ones.")
                .into(),
            widget::button::suggested("Start recording")
                .on_press(Message::Record)
                .into(),
            widget::row::with_children(vec![
                text::body("Or give all steps the same pause, in ms:").into(),
                widget::text_input("50", &self.even)
                    .on_input(Message::Even)
                    .on_submit(|_| Message::Evenly)
                    .width(Length::Fixed(90.0))
                    .into(),
                widget::button::standard("Use it")
                    .on_press(Message::Evenly)
                    .into(),
            ])
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ])
        .spacing(12)
        .into()
    }

    fn text_page(&self) -> Element<'_, Message> {
        let Some(script) = &self.script else {
            return text::body("").into();
        };
        let help = [
            "One action per line:",
            "tap Q 50",
            "press LShift",
            "release LShift",
            "wait 100",
            "wait 1.5 s",
            "",
            "Or keys that repeat:",
            "1 every 100 ms",
            "2 every 5 s",
            "",
            "Or uneven pauses:",
            "random 100 to 150 ms: 1 2",
        ];
        let help = help.into_iter().map(|line| text::monotext(line).into());
        let checked = script
            .error
            .clone()
            .unwrap_or_else(|| "The text is valid.".into());
        widget::column::with_children(vec![
            widget::row::with_children(vec![
                widget::text_editor::TextEditor::new(&script.content)
                    .on_action(Message::Type)
                    .font(cosmic::font::mono())
                    .padding(12)
                    .height(Length::Fixed(300.0))
                    .into(),
                widget::column::with_children(help.collect::<Vec<_>>())
                    .width(Length::Fixed(260.0))
                    .into(),
            ])
            .spacing(16)
            .into(),
            text::body(checked).into(),
        ])
        .spacing(8)
        .into()
    }

    fn timeline(&self, m: &Macro, play: Play) -> Element<'static, Message> {
        let chart = Chart::new(m);
        let whole = self.whole.unwrap_or(chart.length <= SHORT_MS);
        let view = if whole {
            chart.length
        } else {
            chart.length.min(1000.0)
        };
        let length = time(chart.length);
        let loops = match (play, &m.playback) {
            (Play::Toggle, _) => format!("Repeats every {length} until stopped"),
            (Play::Hold, _) => format!("Repeats every {length} while held"),
            (Play::Once, Playback::Repeat(1)) => format!("Runs once, {length}"),
            _ => format!("Takes {}, {}", time(chart.length), m.playback),
        };
        let mut rows = vec![];
        let height = (CHART_HEIGHT / chart.keys.len() as f32).clamp(15.0, ROW_HEIGHT);
        let accent = accent();
        for (i, (key, presses)) in chart.keys.iter().enumerate() {
            let color = if i % 2 == 0 {
                accent.as_str()
            } else {
                "#ffa37d"
            };
            let picture = strip(presses, view, height, color).into_bytes();
            rows.push(
                widget::row::with_children(vec![
                    if height < 24.0 {
                        text::caption(key.clone())
                    } else {
                        text::body(key.clone())
                    }
                    .width(Length::Fixed(80.0))
                    .into(),
                    svg(svg::Handle::from_memory(picture))
                        .width(Length::Fixed(CHART_WIDTH))
                        .height(Length::Fixed(height))
                        .into(),
                ])
                .align_y(Alignment::Center)
                .into(),
            );
        }
        rows.push(
            widget::row::with_children(vec![
                widget::Space::new().width(Length::Fixed(80.0)).into(),
                text::caption("0").width(Length::Fill).into(),
                text::caption(time(view / 2.0)).width(Length::Fill).into(),
                text::caption(time(view)).into(),
            ])
            .width(Length::Fixed(80.0 + CHART_WIDTH))
            .into(),
        );
        let used = m.size() as f32 / (EVENTS_LEN - 2) as f32;
        rows.push(
            widget::row::with_children(vec![
                text::body("Mouse memory").into(),
                widget::determinate_linear(used)
                    .width(Length::Fixed(220.0))
                    .into(),
                text::body(format!("{:.0}% used", (used * 100.0).max(1.0))).into(),
            ])
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        );
        let zoom = [
            choice("First second", !whole, Message::Whole(false)).into(),
            choice("Whole macro", whole, Message::Whole(true)).into(),
        ];
        let rows = widget::column::with_children(rows).spacing(4).into();
        group("Timeline", loops, zoom, rows)
    }

    fn bar<'a>(
        &'a self,
        profile: u8,
        table: Option<&[u8]>,
        work: Option<Work>,
        valid: bool,
    ) -> Element<'a, Message> {
        let status = if self.unsaved() && self.status.is_empty() {
            "This macro has changes that aren't saved."
        } else if self.status.is_empty() {
            "Changes stay on this PC until you press Write to mouse."
        } else {
            &self.status
        };
        let picked = self.content().is_some();
        let targets: Vec<String> = TARGETS
            .iter()
            .map(|&slot| match table.map(|t| record(t, slot)) {
                Some(now) => format!(
                    "{} - {}",
                    decode::slot_name(slot),
                    self.describe(profile, slot, now)
                ),
                None => decode::slot_name(slot),
            })
            .collect();
        let on = |yes: bool, message| (yes && work.is_none()).then_some(message);
        let unsaved = self.unsaved();
        let first = widget::row::with_children(vec![
            state(work, status),
            widget::button::text("Delete")
                .on_press_maybe(on(picked, Message::Delete))
                .into(),
            widget::button::standard("Revert")
                .on_press_maybe(on(unsaved, Message::Revert))
                .into(),
            widget::button::standard("Save as copy")
                .on_press_maybe(on(picked && valid, Message::Copy))
                .into(),
            widget::button::standard("Save on PC")
                .on_press_maybe(on(unsaved && valid, Message::Save))
                .into(),
        ]);
        let second = widget::row::with_children(vec![
            widget::Space::new().width(Length::Fill).into(),
            text::body(format!("Put it in profile {} on", profile + 1)).into(),
            widget::dropdown(targets, Some(self.target), Message::Target).into(),
            widget::button::standard("Check")
                .on_press_maybe(on(self.written.is_some(), Message::Check))
                .into(),
            widget::button::suggested("Write to mouse")
                .on_press_maybe(on(picked && valid && table.is_some(), Message::Write))
                .into(),
        ]);
        widget::column::with_children(vec![
            first.spacing(8).align_y(Alignment::Center).into(),
            second.spacing(8).align_y(Alignment::Center).into(),
        ])
        .spacing(8)
        .into()
    }
}

fn field<'a>(label: &'static str, input: Element<'a, Message>) -> Element<'a, Message> {
    widget::row::with_children(vec![
        text::body(label).width(Length::Fixed(140.0)).into(),
        input,
    ])
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn input<'a>(hint: &'static str, value: &str, width: f32) -> widget::TextInput<'a, Message> {
    widget::text_input(hint, value.to_string()).width(Length::Fixed(width))
}

/// What all ways of editing have in common.
fn head<'a>(draft: &Draft) -> Element<'a, Message> {
    let plays = [
        ("Click to start and stop", Play::Toggle),
        ("While held", Play::Hold),
        ("Once per press", Play::Once),
    ];
    let plays = plays.map(|(name, p)| choice(name, p == draft.play, Message::Play(p)).into());
    let name = input("Name", &draft.name, 300.0).on_input(Message::Name);
    let fields = widget::column::with_children(vec![
        field("Name", name.into()),
        field("Runs", widget::row::with_children(plays).spacing(6).into()),
    ]);
    group("Macro", "", [], fields.spacing(8).into())
}

fn editor<'a>(draft: &Draft) -> Element<'a, Message> {
    let kinds = [
        ("Steady rhythm", Kind::Timers),
        ("Uneven pauses", Kind::Random),
        ("Exact steps", Kind::Steps),
    ];
    let kinds = kinds
        .into_iter()
        .map(|(name, k)| choice(name, k == draft.kind, Message::Kind(k)).into());
    let mut list = vec![field(
        "Pattern",
        widget::row::with_children(kinds.collect::<Vec<_>>())
            .spacing(6)
            .into(),
    )];
    if draft.kind == Kind::Random {
        list.push(field(
            "Keys, in turn",
            input("1 2", &draft.keys, 300.0)
                .on_input(Message::Keys)
                .into(),
        ));
        list.push(field(
            "Shortest, ms",
            input("100", &draft.min, 110.0)
                .on_input(Message::Min)
                .into(),
        ));
        list.push(field(
            "Longest, ms",
            input("150", &draft.max, 110.0)
                .on_input(Message::Max)
                .into(),
        ));
        list.push(
            widget::row::with_children(vec![
                widget::button::standard("Pick other pauses")
                    .on_press(Message::Shuffle)
                    .into(),
            ])
            .into(),
        );
    } else {
        for (i, r) in draft.rows.iter().enumerate().take(MAX_ROWS) {
            let key = input("Key", &r.key, 110.0).on_input(move |t| Message::Key(i, t));
            let ms = input("ms", &r.ms, 100.0).on_input(move |t| Message::Time(i, t));
            let nudge = |label, up| {
                widget::button::standard(label)
                    .on_press(Message::Nudge(i, up))
                    .into()
            };
            let mut cells: Vec<Element<'a, Message>> = if draft.kind == Kind::Steps {
                let label = if r.down { "Press" } else { "Release" };
                vec![
                    text::body("After").into(),
                    nudge("-", false),
                    ms.into(),
                    nudge("+", true),
                    text::body("ms").into(),
                    widget::button::standard(label)
                        .on_press(Message::Down(i))
                        .width(Length::Fixed(90.0))
                        .into(),
                    key.into(),
                ]
            } else {
                vec![
                    text::body("Press").into(),
                    key.into(),
                    text::body("every").into(),
                    nudge("-", false),
                    ms.into(),
                    nudge("+", true),
                    text::body("ms").into(),
                ]
            };
            cells.push(
                widget::button::text("Remove")
                    .on_press(Message::Remove(i))
                    .into(),
            );
            list.push(
                widget::row::with_children(cells)
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
            );
        }
        let hidden = draft.rows.len().saturating_sub(MAX_ROWS);
        if hidden > 0 {
            list.push(
                text::body(format!(
                    "{hidden} more steps aren't shown here. Text shows all of them."
                ))
                .into(),
            );
        } else {
            let label = if draft.kind == Kind::Steps {
                "+ Add a key press"
            } else {
                "+ Add a key"
            };
            list.push(widget::button::text(label).on_press(Message::Add).into());
        }
        if draft.kind == Kind::Steps {
            list.push(field(
                "Wait at the end, ms",
                input("0", &draft.end, 100.0).on_input(Message::End).into(),
            ));
        }
    }
    widget::column::with_children(list).spacing(8).into()
}

/// Fills the page, so that no other field gets the keys.
fn recording(recorder: &Recorder) -> Element<'_, Message> {
    let hint = if recorder.strange {
        "That key can't be stored in a macro."
    } else {
        "Shortcuts of the desktop, such as those with Super, may not arrive here."
    };
    // Not real buttons: Space or Enter would press those.
    let area = |label, height| {
        widget::container(text::body(label))
            .class(theme::Container::Card)
            .center_x(Length::Fixed(420.0))
            .center_y(Length::Fixed(height))
    };
    let clicks = widget::mouse_area(area("Click here to record mouse clicks", 120.0))
        .on_press(Message::Click(0xf0))
        .on_right_press(Message::Click(0xf1))
        .on_middle_press(Message::Click(0xf2));
    let stop = widget::mouse_area(area("Stop", 48.0)).on_press(Message::Stop);
    let content = widget::column::with_children(vec![
        text::title3("Recording").into(),
        text::body(recorder.summary()).into(),
        clicks.into(),
        stop.into(),
        text::caption(hint).into(),
    ])
    .spacing(16)
    .align_x(Alignment::Center);
    widget::container(content).center(Length::Fill).into()
}

/// Input for the recorder.
pub fn listen(event: iced::Event, _: iced::event::Status, _: window::Id) -> Option<Message> {
    let key = |key, down| match recorder::key_code(key) {
        Some(code) => Message::Input(code, down, Instant::now()),
        None => Message::Strange,
    };
    match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            physical_key,
            repeat: false,
            ..
        }) => Some(key(physical_key, true)),
        iced::Event::Keyboard(keyboard::Event::KeyReleased { physical_key, .. }) => {
            Some(key(physical_key, false))
        }
        iced::Event::Mouse(mouse::Event::ButtonReleased(button)) => {
            let code = match button {
                mouse::Button::Left => 0xf0,
                mouse::Button::Right => 0xf1,
                mouse::Button::Middle => 0xf2,
                _ => return None,
            };
            Some(Message::Input(code, false, Instant::now()))
        }
        iced::Event::Window(window::Event::Unfocused) => Some(Message::Unfocused),
        _ => None,
    }
}

pub fn ago(seconds: u64) -> String {
    let (n, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {unit}{s} ago")
}

fn place(profile: u8, slot: u8) -> String {
    format!("{} in profile {}", decode::slot_name(slot), profile + 1)
}

fn time(ms: f64) -> String {
    if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}

/// One round of a macro: for each key, when it goes down and for how long.
struct Chart {
    keys: Vec<(String, Vec<(f64, f64)>)>,
    length: f64,
}

impl Chart {
    fn new(m: &Macro) -> Self {
        let end = f64::from(m.tail_ticks()) * 1000.0 / f64::from(decode::TICKS_PER_SECOND);
        let length = m.events.iter().map(|e| e.pause.ms()).sum::<f64>() + end;
        let mut keys: Vec<(u8, Vec<(f64, f64)>)> = Vec::new();
        // The first pause belongs to the end of the round before.
        let mut at = -m.events.first().map_or(0.0, |e| e.pause.ms());
        for e in &m.events {
            at += e.pause.ms();
            let i = keys.iter().position(|(k, _)| *k == e.key);
            let i = i.unwrap_or_else(|| {
                keys.push((e.key, Vec::new()));
                keys.len() - 1
            });
            let presses = &mut keys[i].1;
            if e.pressed {
                // Until the end, unless a release follows.
                presses.push((at, length - at));
            } else if let Some(last) = presses.last_mut() {
                last.1 = at - last.0;
            }
        }
        Self {
            keys: keys
                .into_iter()
                .map(|(k, presses)| (decode::key_name(k), presses))
                .collect(),
            length,
        }
    }
}

fn strip(presses: &[(f64, f64)], view: f64, row: f32, color: &str) -> String {
    let scale = f64::from(CHART_WIDTH) / view.max(1.0);
    let mut blocks = String::new();
    for (at, long) in presses.iter().filter(|p| p.0 < view) {
        let x = at * scale;
        let width = (long * scale).max(2.0).min(f64::from(CHART_WIDTH) - x);
        let gap = row / 9.0;
        let height = row - 2.0 * gap;
        blocks += &format!(
            r#"<rect x="{x:.1}" y="{gap:.1}" width="{width:.1}" height="{height:.1}" rx="2" fill="{color}"/>"#
        );
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {CHART_WIDTH} {row}" width="{CHART_WIDTH}" height="{row}"><rect width="{CHART_WIDTH}" height="{row}" rx="4" fill="#808080" fill-opacity="0.18"/>{blocks}</svg>"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kone_tool::protocol::{BUTTONS_LEN, with_button};

    fn page(name: &str) -> Page {
        let dir = std::env::temp_dir().join(format!("kone-page-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let backups = Backups::new(dir.join("backups"));
        Page::new(
            Some(Library::open(dir.join("macros"), backups.clone()).unwrap()),
            Some(OnMouse::open(dir.join("on-mouse"))),
            Some(backups),
            String::new(),
        )
    }

    #[test]
    fn drafts_keep_every_kind_of_file() {
        for text in [
            include_str!("../../examples/one-and-two.json"),
            include_str!("../../examples/random.json"),
            include_str!("../../examples/calibration.json"),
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
        assert_eq!(&data[3..5], [2, TARGETS[0]]);
        assert_eq!(button, actions::MACRO_TOGGLE);
        assert!(!p.unsaved(), "writing also saves");

        let taken = with_button(&table, TARGETS[0], actions::MACRO_HOLD);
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
        assert_eq!(p.describe(2, TARGETS[0], action), "Macro, name unknown");
        p.written();
        assert_eq!(p.describe(2, TARGETS[0], action), "Macro: New macro 1");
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
        use kone_tool::decode::{Event, Pause};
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
        m.encode(4, TARGETS[1]).unwrap()
    }

    #[test]
    fn edits_a_macro_from_the_mouse_and_can_go_back() {
        let mut p = page("live");
        let table = with_button(&[0; BUTTONS_LEN], TARGETS[1], actions::MACRO_TOGGLE);
        let send = |p: &mut Page, m| p.update(m, 4, Some(&table));
        let data = record_from_swarm();
        p.read(&data);
        assert_eq!((p.live, p.pc_copy(&data)), (TARGETS[1], Some((0, true))));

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
        let slot = library::slot_id(4, TARGETS[1]);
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
            send(p, Message::Type(text_editor::Action::SelectAll));
            let paste = text_editor::Edit::Paste(std::sync::Arc::new(text.into()));
            send(p, Message::Type(text_editor::Action::Edit(paste)));
        };
        send(&mut p, Message::New);
        send(&mut p, Message::Mode(Mode::Text));
        let shown = p.script.as_ref().unwrap().content.text();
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
        let shown = p.script.as_ref().unwrap().content.text();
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
    fn chart_starts_with_the_first_press() {
        let file: MacroFile =
            serde_json::from_str(include_str!("../../examples/one-and-two.json")).unwrap();
        let chart = Chart::new(&file.build().unwrap());
        assert_eq!(chart.keys.len(), 2);
        assert_eq!(chart.keys[0].1.len(), 50);
        assert_eq!(chart.keys[0].1[0].0, 0.0);
        assert!((chart.length - 5000.0).abs() < 1.0);
    }
}
