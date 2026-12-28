//! The macros page: a library on the PC, an editor, and writing to the mouse.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{self, svg, text};
use cosmic::{Element, theme};

use crate::{accent, choice};
use kone_tool::actions::{self, Record};
use kone_tool::decode::{self, EVENTS_LEN, Macro, Playback, macro_trigger, record};
use kone_tool::library::{self, Content, Library, OnMouse};
use kone_tool::timers::{MacroFile, Play, Random, Step, Timer, timers_from_text};

/// Buttons that may hold a macro. Without the plain clicks and scrolling, which
/// are easy to miss, and Easy-Shift itself.
const TARGETS: [u8; 18] = [
    9, 10, 5, 6, 7, 8, 11, 12, 2, 24, 25, 20, 21, 22, 23, 26, 27, 17,
];
const CHART_WIDTH: f32 = 900.0;
const ROW_HEIGHT: f32 = 36.0;
/// Rows of the step editor that are shown at most.
const MAX_ROWS: usize = 60;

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

pub struct Page {
    library: Option<Library>,
    on_mouse: Option<OnMouse>,
    picked: usize,
    /// Unsaved edits, by file.
    drafts: BTreeMap<PathBuf, Draft>,
    say: String,
    whole: bool,
    target: usize,
    /// The last macro written, to compare with the mouse.
    written: Option<(Vec<u8>, Play)>,
    question: Option<Question>,
    pub status: String,
}

impl Page {
    pub fn open() -> Self {
        let library = Library::default_dir().and_then(Library::open);
        let mut status = String::new();
        match &library {
            Ok(l) if !l.skipped.is_empty() => {
                status = format!("Skipped: {}", l.skipped.join("; "));
            }
            Err(e) => status = format!("The macro library can't be used: {e:#}"),
            _ => {}
        }
        Self {
            library: library.ok(),
            on_mouse: OnMouse::default_dir().ok().map(OnMouse::open),
            picked: 0,
            drafts: BTreeMap::new(),
            say: String::new(),
            whole: false,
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
        if let Some(i) = TARGETS.iter().position(|&t| t == slot) {
            self.target = i;
        }
    }

    fn content(&self) -> Option<&Content> {
        let entry = self.library.as_ref()?.entries.get(self.picked)?;
        Some(&entry.content)
    }

    /// `None` for a record from a mouse, which can't be edited.
    fn draft(&self) -> Option<Draft> {
        let entry = self.library.as_ref()?.entries.get(self.picked)?;
        match (&entry.content, self.drafts.get(&entry.path)) {
            (_, Some(draft)) => Some(draft.clone()),
            (Content::File(file), None) => Some(Draft::new(file)),
            (Content::Record(_), None) => None,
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
        if matches!(&entry.content, Content::File(f) if Draft::new(f) == draft) {
            self.drafts.remove(&entry.path);
        } else {
            self.drafts.insert(entry.path.clone(), draft);
        }
        self.status.clear();
    }

    fn unsaved(&self) -> bool {
        self.library
            .as_ref()
            .and_then(|l| l.entries.get(self.picked))
            .is_some_and(|e| self.drafts.contains_key(&e.path))
    }

    /// The macro as it is on the screen.
    fn build(&self) -> Result<Macro> {
        match self.draft() {
            Some(draft) => draft.file()?.build(),
            None => self.content().context("no macro selected")?.build(),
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
        if !self.unsaved() {
            return Ok(());
        }
        let file = self.draft().context("no macro selected")?.file()?;
        let library = self.library.as_mut().context("no macro library")?;
        library.update(self.picked, file)?;
        self.drafts.remove(&library.entries[self.picked].path);
        Ok(())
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
            if let (Some(old), Some(library)) = (on_mouse.get(profile, slot), &mut self.library) {
                library.add_record(old)?;
            }
            on_mouse.forget(profile, slot)?;
        }
        self.written = Some((data.clone(), play));
        Ok(Request::Write {
            data,
            button: play.button(),
        })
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
            Message::Pick(i) => {
                self.picked = i;
                self.status.clear();
            }
            Message::New => {
                self.status.clear();
                self.add()?;
            }
            Message::Read => return Ok(Some(Request::Read)),
            Message::Say(text) => self.say = text,
            Message::Build => {
                let timers = timers_from_text(&self.say)?;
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
            Message::Whole(whole) => self.whole = whole,
            Message::Save => {
                self.save()?;
                self.status = "Saved on this PC.".into();
            }
            Message::Revert => {
                if let Some(e) = self
                    .library
                    .as_ref()
                    .and_then(|l| l.entries.get(self.picked))
                {
                    self.drafts.remove(&e.path);
                }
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
                    self.delete()?;
                    self.status = "Deleted from this PC.".into();
                }
                Some(Question::Replace) => return self.write(profile).map(Some),
                None => {}
            },
        }
        Ok(None)
    }

    pub fn dialog(&self, profile: u8) -> Option<Element<'_, Message>> {
        let name = self.content().map(Content::name).unwrap_or_default();
        let (title, body, action) = match self.question? {
            Question::Delete => (
                format!("Delete \"{name}\"?"),
                "It is deleted from this PC. A copy on the mouse stays there.".to_string(),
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
                        |n| format!("It holds \"{n}\", which stays saved on this PC."),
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
        busy: bool,
    ) -> Element<'a, Message> {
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
                names.push(choice(name, i == self.picked, Message::Pick(i)).into());
            }
            names.push(
                widget::button::text("+ New macro")
                    .on_press(Message::New)
                    .into(),
            );
            names.push(
                widget::button::text("Save from mouse")
                    .on_press_maybe((!busy && table.is_some()).then_some(Message::Read))
                    .into(),
            );
        }
        let describe = widget::row::with_children(vec![
            widget::text_input("1 every 100 ms and 2 every 5 s", &self.say)
                .on_input(Message::Say)
                .on_submit(|_| Message::Build)
                .width(Length::Fill)
                .into(),
            widget::button::suggested("Build it")
                .on_press(Message::Build)
                .into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let mut page = vec![
            text::title3("Macros").into(),
            widget::flex_row(names).spacing(8).into(),
            text::body("Describe the macro").into(),
            describe.into(),
        ];
        let built = self.build();
        if self.content().is_some() {
            page.push(match &built {
                Ok(m) => self.timeline(m),
                Err(e) => text::body(format!("Can't be built yet: {e:#}")).into(),
            });
            page.push(match self.draft() {
                Some(draft) => editor(&draft),
                None => text::body(
                    "This macro was read from a mouse. It can be written, but not edited.",
                )
                .into(),
            });
        } else if self.library.is_some() {
            page.push(
                text::body("No macros on this PC yet. Describe one above, or add a new one.")
                    .into(),
            );
        }
        let page = widget::column::with_children(page)
            .spacing(12)
            // Keeps the scrollbar off the content.
            .padding([0, 14, 0, 0]);
        widget::column::with_children(vec![
            widget::scrollable(page).height(Length::Fill).into(),
            self.bar(profile, table, busy, built.is_ok()),
        ])
        .spacing(12)
        .into()
    }

    fn timeline(&self, m: &Macro) -> Element<'_, Message> {
        let chart = Chart::new(m);
        let view = if self.whole {
            chart.length
        } else {
            chart.length.min(1000.0)
        };
        let length = time(chart.length);
        let loops = match (self.play(), &m.playback) {
            (Play::Toggle, _) => format!("Repeats every {length} until stopped"),
            (Play::Hold, _) => format!("Repeats every {length} while held"),
            (Play::Once, Playback::Repeat(1)) => format!("Runs once, {length}"),
            _ => format!("Takes {}, {}", time(chart.length), m.playback),
        };
        let mut rows = vec![
            widget::row::with_children(vec![
                text::heading(loops).width(Length::Fill).into(),
                choice("First second", !self.whole, Message::Whole(false)).into(),
                choice("Whole macro", self.whole, Message::Whole(true)).into(),
            ])
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        ];
        let accent = accent();
        for (i, (key, presses)) in chart.keys.iter().enumerate() {
            let color = if i % 2 == 0 {
                accent.as_str()
            } else {
                "#ffa37d"
            };
            let picture = strip(presses, view, color).into_bytes();
            rows.push(
                widget::row::with_children(vec![
                    text::body(key.clone()).width(Length::Fixed(80.0)).into(),
                    svg(svg::Handle::from_memory(picture))
                        .width(Length::Fixed(CHART_WIDTH))
                        .height(Length::Fixed(ROW_HEIGHT))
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
        widget::container(widget::column::with_children(rows).spacing(6))
            .class(theme::Container::Card)
            .padding(12)
            .width(Length::Fill)
            .into()
    }

    fn bar<'a>(
        &'a self,
        profile: u8,
        table: Option<&[u8]>,
        busy: bool,
        valid: bool,
    ) -> Element<'a, Message> {
        let status = if busy {
            "Working with the mouse. This takes up to 15 seconds; don't unplug it."
        } else if self.unsaved() && self.status.is_empty() {
            "This macro has changes that aren't saved."
        } else if self.status.is_empty() {
            "To save a macro from the mouse, start it with its button, then press Save from mouse."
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
        let on = |yes: bool, message| (yes && !busy).then_some(message);
        let unsaved = self.unsaved();
        let first = widget::row::with_children(vec![
            text::body(status).width(Length::Fill).into(),
            widget::button::text("Delete")
                .on_press_maybe(on(picked, Message::Delete))
                .into(),
            widget::button::standard("Revert")
                .on_press_maybe(on(unsaved, Message::Revert))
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

fn editor<'a>(draft: &Draft) -> Element<'a, Message> {
    let field = |label: &'static str, input: Element<'a, Message>| -> Element<'a, Message> {
        widget::row::with_children(vec![
            text::body(label).width(Length::Fixed(140.0)).into(),
            input,
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    };
    let input = |hint: &'static str, value: &str, width: f32| {
        widget::text_input(hint, value.to_string()).width(Length::Fixed(width))
    };
    let plays = [
        ("Click to start and stop", Play::Toggle),
        ("While held", Play::Hold),
        ("Once per press", Play::Once),
    ];
    let plays = plays
        .into_iter()
        .map(|(name, p)| choice(name, p == draft.play, Message::Play(p)).into());
    let plays = widget::row::with_children(plays.collect::<Vec<_>>()).spacing(6);
    let kinds = [
        ("Steady rhythm", Kind::Timers),
        ("Uneven pauses", Kind::Random),
        ("Exact steps", Kind::Steps),
    ];
    let kinds = kinds
        .into_iter()
        .map(|(name, k)| choice(name, k == draft.kind, Message::Kind(k)).into());
    let mut list = vec![
        field(
            "Name",
            input("Name", &draft.name, 300.0)
                .on_input(Message::Name)
                .into(),
        ),
        field("Runs", plays.into()),
        field(
            "Keys",
            widget::row::with_children(kinds.collect::<Vec<_>>())
                .spacing(6)
                .into(),
        ),
    ];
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
            list.push(text::body(format!("{hidden} more steps aren't shown.")).into());
        } else {
            let label = if draft.kind == Kind::Steps {
                "+ Add a key press"
            } else {
                "+ Add a key"
            };
            list.push(widget::button::text(label).on_press(Message::Add).into());
        }
    }
    widget::column::with_children(list).spacing(8).into()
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
        let length: f64 = m.events.iter().map(|e| e.pause.ms()).sum();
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

fn strip(presses: &[(f64, f64)], view: f64, color: &str) -> String {
    let scale = f64::from(CHART_WIDTH) / view.max(1.0);
    let mut blocks = String::new();
    for (at, long) in presses.iter().filter(|p| p.0 < view) {
        let x = at * scale;
        let width = (long * scale).max(2.0).min(f64::from(CHART_WIDTH) - x);
        let height = ROW_HEIGHT - 8.0;
        blocks += &format!(
            r#"<rect x="{x:.1}" y="4" width="{width:.1}" height="{height}" rx="2" fill="{color}"/>"#
        );
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {CHART_WIDTH} {ROW_HEIGHT}" width="{CHART_WIDTH}" height="{ROW_HEIGHT}"><rect width="{CHART_WIDTH}" height="{ROW_HEIGHT}" rx="4" fill="#808080" fill-opacity="0.18"/>{blocks}</svg>"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kone_tool::protocol::{BUTTONS_LEN, with_button};

    fn page(name: &str) -> Page {
        let dir = std::env::temp_dir().join(format!("kone-page-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Page {
            library: Some(Library::open(dir.join("macros")).unwrap()),
            on_mouse: Some(OnMouse::open(dir.join("on-mouse"))),
            picked: 0,
            drafts: BTreeMap::new(),
            say: String::new(),
            whole: false,
            target: 0,
            written: None,
            question: None,
            status: String::new(),
        }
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
