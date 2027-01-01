//! A settings window without its looks: what it shows, and what happens on
//! each action. It knows nothing about any toolkit.
//!
//! A window keeps one [`Session`], passes it a [`Message`] for everything the
//! user or the mouse does, and draws what the session holds afterwards. The
//! fields are public to be read; change them only with messages.
//!
//! [`panel::Panel`] is the same for a panel icon.

pub mod backup;
pub mod chart;
pub mod dock;
pub mod drawing;
pub mod macros;
pub mod panel;
pub mod profile;
pub mod recorder;
pub mod tuning;
pub mod words;

use std::collections::{BTreeMap, VecDeque};

use crate::actions::{self, Group, Record};
use crate::backup::Backup;
use crate::copy;
use crate::decode::record;
use crate::hid::Model;
use crate::link::{Block, Command, Commands, State, Update};
use crate::notice;
use crate::protocol::{PROFILES, with_button};
use crate::settings::{self, Settings as Tuning};
use crate::whole::{self, Now};

pub const NO_MOUSE: &str = "No mouse found. Connect a Kone XP Air with its cable or its wireless receiver, or a Kone Pure Ultra.";
pub const ASLEEP: &str = "The mouse is asleep or switched off. Move it to wake it up.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Profile,
    Buttons,
    Macros,
    Sensor,
    Lights,
    Dock,
    Backup,
}

/// What is saved as one piece, and in which profile.
pub type Key = (Block, u8);
const LIFT_OFF: Key = (Block::LiftOff, 0);

/// Something that the mouse is busy with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Work {
    pub label: &'static str,
    /// Up to 1, if it is known.
    pub progress: Option<f32>,
}

/// Several pieces that are being written, one after the other.
struct Job {
    goal: Goal,
    /// The first one is being written.
    steps: VecDeque<Command>,
    done: f32,
    total: f32,
}

enum Goal {
    /// A profile is copied to this one.
    Copy(u8),
    Restore,
}

/// The whole mouse is being read.
struct Reading {
    got: BTreeMap<Key, Vec<u8>>,
    /// The backup to restore then; without one, a backup is made.
    restore: Option<Box<Backup>>,
}

/// Everything there is to read, for all profiles.
fn all_keys(model: Model) -> impl Iterator<Item = Key> {
    let profiles = (0..PROFILES).flat_map(|p| [(Block::Buttons, p), (Block::Settings, p)]);
    profiles.chain((model == Model::Air).then_some(LIFT_OFF))
}

/// About how much longer a macro takes than a table.
fn weight(step: &Command) -> f32 {
    match step {
        Command::WriteMacro { .. } => 5.0,
        _ => 1.0,
    }
}

/// A step that can be undone.
struct Edit {
    page: Page,
    key: Key,
    before: Vec<u8>,
}

impl Work {
    /// Up to 1, while it says something. Once all parts are sent, the button of
    /// a macro is still to be set.
    pub fn part(&self) -> Option<f32> {
        self.progress.filter(|p| *p < 1.0)
    }

    /// Such as "Writing the macro, 45%".
    pub fn text(&self) -> String {
        match self.part() {
            Some(part) => format!("{}, {:.0}%", self.label, part * 100.0),
            None => format!("{}...", self.label),
        }
    }
}

/// A question with two answers.
#[derive(Debug, Clone)]
pub struct Dialog {
    pub title: String,
    pub body: String,
    /// The answer that changes something. The other one is "Cancel".
    pub action: &'static str,
    pub confirm: Message,
    pub cancel: Message,
}

#[derive(Debug, Clone)]
pub enum Message {
    /// What `link::start` reports.
    Mouse(Update),
    /// Show another mouse. Asks first if changes would be lost.
    Show(Model),
    /// The answers to that.
    Leave,
    Stay,
    /// Show another page.
    Page(Page),
    Copy(profile::Message),
    Backup(backup::Message),
    Macros(macros::Message),
    Tuning(tuning::Message),
    Dock(dock::Message),
    /// Switch the mouse to this profile.
    Profile(u8),
    /// Select a button.
    Input(u8),
    /// Show what the buttons do while Easy-Shift is held.
    Layer(bool),
    Group(Group),
    /// Give the selected button something else to do.
    Assign(Record),
    Undo,
    Apply,
}

pub struct Session {
    pub page: Page,
    pub profile: profile::Page,
    pub backup: backup::Page,
    /// At most one of these is going on.
    job: Option<Job>,
    reading: Option<Reading>,
    pub macros: macros::Page,
    pub dock: dock::Page,
    /// What is being done with a macro, and how much of it is done.
    macro_work: Option<Work>,
    commands: Option<Commands>,
    /// The mice to choose from.
    pub connected: Vec<Model>,
    /// The mouse to show next, once the user agrees to lose the changes.
    leaving: Option<Model>,
    /// `None` while no mouse is connected.
    pub state: Option<State>,
    /// As the mouse holds it, and as edited here.
    saved: BTreeMap<Key, Vec<u8>>,
    edited: BTreeMap<Key, Vec<u8>>,
    history: Vec<Edit>,
    /// A slider is being moved, which is undone as one step.
    sliding: bool,
    /// Stage chosen with the mouse's buttons, and its profile. The settings
    /// read from the mouse still name the stored one.
    live_stage: Option<(u8, u8)>,
    /// Input, 0 to 14, and whether the Easy-Shift layer is shown.
    pub input: u8,
    pub shifted: bool,
    pub group: Group,
    /// Pieces that are being written.
    writing: usize,
    pub status: String,
}

impl Session {
    /// With the names, macros and backups on this PC.
    pub fn open() -> Self {
        Self {
            page: Page::Buttons,
            profile: profile::Page::open(Model::Air),
            backup: backup::Page::open(Model::Air),
            job: None,
            reading: None,
            macros: macros::Page::open(),
            dock: dock::Page::default(),
            macro_work: None,
            commands: None,
            connected: Vec::new(),
            leaving: None,
            state: None,
            saved: BTreeMap::new(),
            edited: BTreeMap::new(),
            history: Vec::new(),
            sliding: false,
            live_stage: None,
            input: 9,
            shifted: false,
            group: Group::Mouse,
            writing: 0,
            status: String::new(),
        }
    }

    /// The mouse that is shown.
    pub fn model(&self) -> Model {
        self.commands.as_ref().map_or(Model::Air, Commands::model)
    }

    /// Whether this mouse has anything to show there.
    pub fn has_page(&self, page: Page) -> bool {
        self.model() == Model::Air || page != Page::Dock
    }

    fn show(&mut self, model: Model) {
        self.leaving = None;
        self.send(Command::Choose(model));
        if let Err(e) = notice::choose(model) {
            self.status = format!("The choice isn't remembered: {e:#}");
        }
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::Mouse(update) => self.mouse(update),
            Message::Show(model) => {
                if model == self.model() || self.work().is_some() {
                    return;
                }
                if self.changed().is_empty() {
                    self.show(model);
                } else {
                    self.leaving = Some(model);
                }
            }
            Message::Leave => {
                if let Some(model) = self.leaving
                    && self.work().is_none()
                {
                    self.show(model);
                }
            }
            Message::Stay => self.leaving = None,
            Message::Page(page) => {
                if page == Page::Macros && self.page != page {
                    self.macros.aim(self.slot());
                }
                if page != Page::Macros {
                    self.macros.stop();
                }
                self.page = page;
                if page == Page::Dock {
                    self.send(Command::ReadDock);
                }
                self.show_profile();
            }
            Message::Tuning(message) => self.tune(message),
            Message::Dock(message) => {
                if let Some(command) = self.dock.update(message) {
                    self.send(command);
                }
            }
            Message::Copy(message) => self.copy(message),
            Message::Backup(message) => self.back_up(message),
            Message::Macros(message) => {
                let profile = self.state.map_or(0, |s| s.profile);
                let table = self.saved.get(&(Block::Buttons, profile));
                let table = table.map(Vec::as_slice);
                let request = self.macros.update(message, profile, table);
                let label = match &request {
                    Some(macros::Request::Write { .. }) => "Writing the macro",
                    Some(macros::Request::Read) => "Reading the macro",
                    _ => "Checking the macro",
                };
                let command = match request {
                    Some(macros::Request::Write { data, button }) => {
                        Command::WriteMacro { data, button }
                    }
                    Some(macros::Request::Read) => Command::ReadMacro,
                    Some(macros::Request::Check(data)) => Command::CheckMacro(data),
                    None => return,
                };
                self.macro_work = Some(Work {
                    label,
                    progress: None,
                });
                self.send(command);
            }
            Message::Profile(profile) => {
                self.send(Command::Switch(profile));
            }
            Message::Input(input) => {
                self.input = input;
                self.follow();
            }
            Message::Layer(shifted) => {
                self.shifted = shifted;
                self.follow();
            }
            Message::Group(group) => self.group = group,
            Message::Assign(action) => self.assign(action),
            Message::Undo => {
                if let Some(edit) = self.history.pop() {
                    self.edited.insert(edit.key, edit.before);
                    self.sliding = false;
                    self.page = edit.page;
                    self.status.clear();
                    self.follow();
                }
            }
            Message::Apply => self.apply(),
        }
    }

    /// What the mouse is busy with. Nothing else can be written meanwhile.
    pub fn work(&self) -> Option<Work> {
        self.macro_work.or((self.writing > 0).then_some(Work {
            label: "Saving to the mouse",
            progress: None,
        }))
    }

    pub fn lift_off(&self) -> Option<u8> {
        self.edited.get(&LIFT_OFF)?.first().copied()
    }

    /// What the mouse holds for the shown profile, without unsaved changes.
    pub fn saved_table(&self) -> Option<&[u8]> {
        let key = (Block::Buttons, self.state?.profile);
        self.saved.get(&key).map(Vec::as_slice)
    }

    pub fn can_undo(&self) -> bool {
        self.work().is_none() && !self.history.is_empty()
    }

    pub fn can_apply(&self) -> bool {
        self.work().is_none() && !self.changed().is_empty()
    }

    /// Whether the changes are on the mouse, for the pages that have some.
    pub fn save_status(&self) -> String {
        let changed = self.changed();
        if !self.status.is_empty() {
            self.status.clone()
        } else if changed.is_empty() {
            "Everything is saved on the mouse.".into()
        } else {
            format!("Not on the mouse yet: changes in {}.", places(&changed))
        }
    }

    /// The question to ask before going on, if there is one.
    pub fn dialog(&self) -> Option<Dialog> {
        let leaving = self.leaving.map(|model| Dialog {
            title: format!("Show the {}?", model.name()),
            body: format!(
                "These changes aren't on the mouse yet and will be lost: {}.",
                places(&self.changed())
            ),
            action: "Discard changes",
            confirm: Message::Leave,
            cancel: Message::Stay,
        });
        leaving
            .or_else(|| self.profile.dialog(self.model()))
            .or_else(|| self.backup.dialog(&self.profile.names))
            .or_else(|| self.macros.dialog(self.state?.profile))
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    pub fn slot(&self) -> u8 {
        self.input
            + if self.shifted {
                self.model().inputs()
            } else {
                0
            }
    }

    pub fn table(&self) -> Option<&Vec<u8>> {
        self.edited.get(&(Block::Buttons, self.state?.profile))
    }

    pub fn tuning(&self) -> Option<anyhow::Result<Tuning>> {
        let key = (Block::Settings, self.state?.profile);
        Some(Tuning::new(self.edited.get(&key)?.clone()))
    }

    /// Shows what the selected button does now.
    fn follow(&mut self) {
        if let Some(table) = self.table() {
            self.group = Group::of(record(table, self.slot()));
        }
    }

    fn show_profile(&mut self) {
        let Some(state) = self.state else { return };
        self.sliding = false;
        if !self.edited.contains_key(&(Block::Buttons, state.profile)) {
            self.send(Command::Read(Block::Buttons, state.profile));
        }
        // Read every time: the mouse's own buttons change the DPI stage.
        if matches!(self.page, Page::Sensor | Page::Lights) {
            self.send(Command::Read(Block::Settings, state.profile));
            if self.model() == Model::Air {
                self.send(Command::Read(Block::LiftOff, 0));
            }
        }
        if self.page == Page::Profile {
            self.send(Command::Read(Block::Settings, state.profile));
            self.read_target();
        }
        self.follow();
    }

    /// The shown profile and the one to copy it to.
    fn copy_from_to(&self) -> Option<(u8, u8)> {
        let state = self.state?;
        let to = self.profile.to(state.profile, state.enabled)?;
        Some((state.profile, to))
    }

    /// Reads the profile to copy to; the shown one is read anyway.
    fn read_target(&self) {
        let Some((_, to)) = self.copy_from_to() else {
            return;
        };
        if !self.saved.contains_key(&(Block::Buttons, to)) {
            self.send(Command::Read(Block::Buttons, to));
        }
        self.send(Command::Read(Block::Settings, to));
    }

    /// Why nothing can be copied now.
    pub fn copy_blocked(&self) -> Option<&'static str> {
        let Some((from, to)) = self.copy_from_to() else {
            return Some("There is no other profile to copy to.");
        };
        if !self.changed().is_empty() {
            return Some("Apply or undo your other changes first.");
        }
        let known = |p| [Block::Buttons, Block::Settings].map(|b| self.saved.contains_key(&(b, p)));
        (known(from) != [true; 2] || known(to) != [true; 2]).then_some("Reading the mouse...")
    }

    fn copy(&mut self, message: profile::Message) {
        use profile::Message as M;
        match message {
            M::Name(name) => {
                if let Some(state) = self.state {
                    self.profile.rename(state.profile, &name);
                }
            }
            M::To(profile) => {
                self.profile.aim(profile);
                self.read_target();
            }
            M::Toggle(part) => self.profile.toggle(part),
            M::Cancel => self.profile.question = None,
            M::Copy => {
                if let Some((from, to)) = self.copy_from_to()
                    && self.copy_blocked().is_none()
                {
                    self.ask_to_copy(from, to);
                }
            }
            M::Confirm => {
                if let Some(question) = self.profile.question.take()
                    && self.work().is_none()
                {
                    self.start_copy(question);
                }
            }
        }
    }

    fn ask_to_copy(&mut self, from: u8, to: u8) {
        let both = |block| [from, to].map(|p| self.saved[&(block, p)].as_slice());
        let (tables, settings) = (both(Block::Buttons), both(Block::Settings));
        let held = self.macros.held();
        match copy::plan(from, to, self.profile.parts, tables, settings, held) {
            Ok(plan) if plan.is_empty() => {
                self.profile.status = if plan.skipped.is_empty() {
                    "They are already the same.".into()
                } else if self.model() == Model::Ultra {
                    "Only macros differ, and the mouse has none for those buttons.".into()
                } else {
                    "Only macros differ, and those aren't saved on this PC. Start one, then use Save from mouse on the macros page.".into()
                };
            }
            Ok(plan) => {
                self.profile.status.clear();
                self.profile.question = Some(profile::Question { from, to, plan });
            }
            Err(e) => self.profile.status = format!("Can't copy: {e:#}"),
        }
    }

    fn start_copy(&mut self, question: profile::Question) {
        let profile::Question { to, plan, .. } = question;
        let blocks = [
            (Block::Buttons, plan.table),
            (Block::Settings, plan.settings),
        ];
        let mut steps = Vec::new();
        for (block, new) in blocks {
            if let (Some(new), Some(old)) = (new, self.saved.get(&(block, to))) {
                steps.push(Command::Write {
                    block,
                    profile: to,
                    old: old.clone(),
                    new,
                });
            }
        }
        let macros = plan.macros.into_iter();
        steps.extend(macros.map(|(data, button)| Command::WriteMacro { data, button }));
        self.start_job(Goal::Copy(to), steps);
    }

    fn start_job(&mut self, goal: Goal, steps: Vec<Command>) {
        self.job = Some(Job {
            goal,
            total: steps.iter().map(weight).sum(),
            done: 0.0,
            steps: steps.into(),
        });
        self.next_step();
    }

    /// Writes the next piece, or ends.
    fn next_step(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        let Some(step) = job.steps.front().cloned() else {
            match job.goal {
                Goal::Copy(to) => {
                    let name = self.profile.names.label(to);
                    self.profile.status =
                        format!("Copied to \"{name}\". Its old values are backed up.");
                }
                Goal::Restore => {
                    self.backup.status =
                        "Restored. What the mouse held before is the newest backup.".into();
                }
            }
            self.job = None;
            return;
        };
        let work = Work {
            label: match job.goal {
                Goal::Copy(_) => "Copying the profile",
                Goal::Restore => "Restoring the mouse",
            },
            progress: Some(job.done / job.total),
        };
        if let Command::WriteMacro { data, .. } = &step
            && let Err(e) = self.macros.replacing(data)
        {
            self.stop_job(&format!("{e:#}"));
            return;
        }
        self.macro_work = Some(work);
        self.send(step);
    }

    /// The first piece is written.
    fn step_done(&mut self) {
        self.macro_work = None;
        if let Some(job) = &mut self.job
            && let Some(step) = job.steps.pop_front()
        {
            job.done += weight(&step);
            if let Command::WriteMacro { data, .. } = &step {
                self.macros.copied(data);
            }
        }
        self.next_step();
    }

    /// Whatever was going on with several pieces has failed.
    fn stop_job(&mut self, error: &str) {
        if self.reading.take().is_some() {
            self.macro_work = None;
            self.backup.status = format!("Can't read the whole mouse: {error}. Try again.");
        }
        let Some(job) = self.job.take() else {
            return;
        };
        self.macro_work = None;
        let begun = job.done > 0.0;
        match job.goal {
            Goal::Copy(to) => {
                let name = self.profile.names.label(to);
                self.profile.status = if begun {
                    format!("Stopped, \"{name}\" is only partly copied: {error}. Copy it again.")
                } else {
                    format!("Nothing was copied to \"{name}\": {error}")
                };
            }
            Goal::Restore => {
                self.backup.status = if begun {
                    format!("Stopped, only a part is restored: {error}. Restore it again.")
                } else {
                    format!("Nothing was restored: {error}")
                };
            }
        }
    }

    fn back_up(&mut self, message: backup::Message) {
        use backup::Message as M;
        match message {
            M::AllMacros(on) => self.backup.all_macros = on,
            M::Cancel => self.backup.question = None,
            M::Save => self.read_all(None),
            M::Restore(i) => {
                if self.restore_blocked().is_none()
                    && let Some(b) = self.backup.saved.get(i).cloned()
                {
                    self.read_all(Some(Box::new(b)));
                }
            }
            M::Confirm => {
                if let Some(question) = self.backup.question.take()
                    && self.work().is_none()
                {
                    self.start_restore(&question);
                }
            }
        }
    }

    /// Why nothing can be restored now.
    pub fn restore_blocked(&self) -> Option<&'static str> {
        if self.state.is_none() {
            return Some(NO_MOUSE);
        }
        (!self.changed().is_empty()).then_some("Apply or undo your other changes first.")
    }

    fn read_all(&mut self, restore: Option<Box<Backup>>) {
        if self.state.is_none() || self.work().is_some() {
            return;
        }
        self.backup.status.clear();
        self.reading = Some(Reading {
            got: BTreeMap::new(),
            restore,
        });
        self.macro_work = Some(Work {
            label: "Reading the mouse",
            progress: Some(0.0),
        });
        for (block, profile) in all_keys(self.model()) {
            self.send(Command::Read(block, profile));
        }
    }

    /// Takes a piece for `read_all`, and goes on after the last one.
    fn piece_read(&mut self, key: Key, data: &[u8]) {
        let model = self.model();
        let Some(reading) = &mut self.reading else {
            return;
        };
        reading.got.insert(key, data.to_vec());
        let done = all_keys(model)
            .filter(|k| reading.got.contains_key(k))
            .count();
        let total = all_keys(model).count();
        if let Some(work) = &mut self.macro_work {
            work.progress = Some(done as f32 / total as f32);
        }
        if done == total
            && let Some(reading) = self.reading.take()
        {
            self.macro_work = None;
            self.all_read(reading);
        }
    }

    fn all_read(&mut self, Reading { mut got, restore }: Reading) {
        let mut all = |block| -> Vec<Vec<u8>> {
            (0..PROFILES)
                .filter_map(|p| got.remove(&(block, p)))
                .collect()
        };
        let now = Now {
            tables: all(Block::Buttons),
            settings: all(Block::Settings),
            lift_off: got.get(&LIFT_OFF).and_then(|d| d.first().copied()),
        };
        let held = self.macros.held();
        let names = &self.profile.names;
        let Some(backup) = restore else {
            match backup::fresh(self.model(), &now, held, names, "") {
                Ok(b) => self.backup.saved(&b),
                Err(e) => self.backup.status = format!("Nothing was saved: {e:#}"),
            }
            return;
        };
        let plan = whole::plan(&backup, &now, held, self.backup.all_macros);
        let before = backup::fresh(self.model(), &now, held, names, "Before restoring");
        match plan.and_then(|plan| Ok((plan, before?))) {
            Ok((plan, _))
                if plan.steps.is_empty() && backup::new_names(&backup, names).is_empty() =>
            {
                self.backup.status = "The mouse already holds all of this.".into();
            }
            Ok((plan, before)) => {
                self.backup.question = Some(backup::Question {
                    backup: *backup,
                    plan,
                    before,
                });
            }
            Err(e) => self.backup.status = format!("Can't restore: {e:#}"),
        }
    }

    fn start_restore(&mut self, question: &backup::Question) {
        if let Err(e) = self.backup.save(&question.before) {
            self.backup.status =
                format!("Nothing was restored, because the backup before it failed: {e:#}");
            return;
        }
        for (profile, name) in backup::new_names(&question.backup, &self.profile.names) {
            self.profile.rename(profile, name);
        }
        self.backup.status.clear();
        self.start_job(Goal::Restore, question.plan.steps.clone());
    }

    pub fn changed(&self) -> Vec<Key> {
        let differs = |(key, data): &(&Key, &Vec<u8>)| self.saved.get(key) != Some(data);
        self.edited
            .iter()
            .filter(differs)
            .map(|(key, _)| *key)
            .collect()
    }

    fn mouse(&mut self, update: Update) {
        match update {
            Update::Started(commands) => {
                let model = commands.model();
                if model != self.model() {
                    self.gone("another mouse is shown");
                    self.profile = profile::Page::open(model);
                    self.backup = backup::Page::open(model);
                    self.macros.stop();
                    self.macros.show_mouse(model);
                    self.input = 0;
                    self.shifted = false;
                }
                self.commands = Some(commands);
                if !self.has_page(self.page) {
                    self.page = Page::Buttons;
                }
                if self.page == Page::Dock {
                    self.send(Command::ReadDock);
                }
            }
            Update::Connected(models) => self.connected = models,
            Update::State(state) => {
                let shown = self.state.map(|s| s.profile);
                self.state = Some(state);
                if shown.is_none() {
                    self.status.clear();
                }
                if shown != Some(state.profile) {
                    self.live_stage = None;
                    self.show_profile();
                }
            }
            Update::DpiStage(stage) => {
                if let Some(state) = self.state {
                    let key = (Block::Settings, state.profile);
                    self.live_stage = Some((state.profile, stage));
                    if let Some(saved) = self.saved.get(&key).cloned() {
                        self.loaded(key, saved);
                    }
                }
            }
            Update::Profile(profile) => {
                self.live_stage = None;
                if let Some(state) = &mut self.state {
                    state.profile = profile;
                    self.show_profile();
                }
            }
            Update::Data(block, profile, data) => {
                self.piece_read((block, profile), &data);
                self.loaded((block, profile), data);
            }
            Update::Written(block, profile, data) => {
                if block == Block::Settings {
                    self.live_stage = None;
                }
                self.loaded((block, profile), data);
                if self.job.is_some() {
                    self.step_done();
                    return;
                }
                self.writing = self.writing.saturating_sub(1);
                if self.writing == 0 && self.changed().is_empty() {
                    self.history.clear();
                    self.status = "Saved and checked. The previous values are backed up.".into();
                }
            }
            Update::Progress(part) => {
                if let Some(work) = &mut self.macro_work {
                    work.progress = Some(match &self.job {
                        Some(c) => {
                            let step = c.steps.front().map_or(0.0, weight);
                            (c.done + part * step) / c.total
                        }
                        None => part,
                    });
                }
            }
            Update::MacroWritten if self.job.is_some() => self.step_done(),
            Update::MacroWritten => {
                self.macro_work = None;
                self.macros.written();
            }
            Update::MacroRead(data) => {
                self.macro_work = None;
                self.macros.read(&data);
            }
            Update::Macro(profile, slot, data) => {
                self.macros.seen(profile, slot, data.as_deref());
            }
            Update::MacroChecked(same) => {
                self.macro_work = None;
                self.macros.checked(same);
            }
            Update::Failed(error) => {
                self.stop_job(&error);
                let error = format!("Failed: {error}");
                if self.macro_work.take().is_some() {
                    self.macros.status.clone_from(&error);
                }
                self.writing = 0;
                self.status = error;
            }
            Update::Dock(lights) => self.dock.read(lights),
            Update::DockWritten(lights) => self.dock.written(lights),
            Update::DockFailed(error) => self.dock.failed(&error),
            Update::NoDock => self.dock.missing(),
            // What is shown and edited stays; writing tells if it fails.
            Update::Asleep if self.state.is_some() => {}
            Update::Asleep => self.status = ASLEEP.into(),
            Update::Unplugged => {
                self.gone("the mouse was unplugged");
                self.status = NO_MOUSE.into();
            }
        }
    }

    /// Ends and forgets everything about the mouse that was shown.
    fn gone(&mut self, why: &str) {
        self.stop_job(why);
        self.leaving = None;
        self.backup.question = None;
        self.profile.question = None;
        if self.macro_work.take().is_some() {
            self.macros.status = format!("Failed: {why}.");
        }
        self.writing = 0;
        self.state = None;
        self.live_stage = None;
        self.status.clear();
        self.saved.clear();
        self.edited.clear();
        self.history.clear();
    }

    fn loaded(&mut self, key: Key, mut data: Vec<u8>) {
        if let Some((profile, stage)) = self.live_stage
            && key == (Block::Settings, profile)
            && let Ok(mut live) = Tuning::new(data.clone())
            && live.enabled(stage.into())
        {
            live.select_stage(stage.into());
            data = live.bytes().to_vec();
        }
        // Unsaved edits are kept, on top of what the mouse holds now.
        let edited = match (self.saved.get(&key), self.edited.get(&key)) {
            (Some(old), Some(mine)) if old != mine => rebase(key.0, &data, old, mine),
            _ => data.clone(),
        };
        if self.saved.get(&key) != Some(&data) {
            // Undoing would bring back what the mouse no longer holds.
            self.history.retain(|e| e.key != key);
        }
        self.edited.insert(key, edited);
        self.saved.insert(key, data);
        self.follow();
    }

    fn edit(&mut self, key: Key, new: Vec<u8>) {
        let Some(data) = self.edited.get_mut(&key) else {
            return;
        };
        if *data != new {
            let before = std::mem::replace(data, new);
            if !self.sliding {
                let page = self.page;
                self.history.push(Edit { page, key, before });
            }
            self.status.clear();
        }
    }

    fn assign(&mut self, action: Record) {
        if let (Some(state), Some(table)) = (self.state, self.table()) {
            let new = with_button(table, self.slot(), action);
            self.sliding = false;
            self.edit((Block::Buttons, state.profile), new);
        }
    }

    fn change(&mut self, change: tuning::Change, sliding: bool) {
        if let (Some(state), Some(Ok(mut tuning))) = (self.state, self.tuning()) {
            let key = (Block::Settings, state.profile);
            change.apply(&mut tuning);
            // The first step of a movement is the one to go back to.
            self.sliding &= sliding;
            let moved = self.edited.get(&key).is_some_and(|d| d != tuning.bytes());
            self.edit(key, tuning.bytes().to_vec());
            self.sliding |= sliding && moved;
        }
    }

    fn tune(&mut self, message: tuning::Message) {
        match message {
            tuning::Message::Set(change) => self.change(change, false),
            tuning::Message::Slide(change) => self.change(change, true),
            tuning::Message::Released => self.sliding = false,
            tuning::Message::LiftOff(height) => {
                self.sliding = false;
                self.edit(LIFT_OFF, vec![height]);
            }
        }
    }

    fn apply(&mut self) {
        let changed = self.changed();
        let broken = changed
            .iter()
            .find(|key| key.0 == Block::Buttons && !actions::has_left_click(&self.edited[key]));
        if let Some((_, p)) = broken {
            self.status = format!(
                "Profile {} has no left click. Put it on a button before saving.",
                p + 1
            );
            return;
        }
        self.status.clear();
        self.sliding = false;
        self.writing = changed.len();
        for key in changed {
            self.send(Command::Write {
                block: key.0,
                profile: key.1,
                old: self.saved[&key].clone(),
                new: self.edited[&key].clone(),
            });
        }
    }
}

/// The changes from `old` to `mine`, on top of `now`.
fn rebase(block: Block, now: &[u8], old: &[u8], mine: &[u8]) -> Vec<u8> {
    match block {
        Block::Buttons => {
            let mut table = now.to_vec();
            let inputs = Model::of_table(now.len()).map_or(0, Model::inputs);
            for slot in 0..2 * inputs {
                if record(mine, slot) != record(old, slot) {
                    table = with_button(&table, slot, record(mine, slot));
                }
            }
            table
        }
        // If they don't fit together, what the mouse holds wins.
        Block::Settings => settings::merge(now, old, mine)
            .map_or_else(|_| now.to_vec(), |merged| merged.bytes().to_vec()),
        Block::LiftOff => mine.to_vec(),
    }
}

/// Where the changes are, such as "profile 1, profile 3 and lift-off distance".
fn places(changed: &[Key]) -> String {
    let mut names: Vec<String> = changed
        .iter()
        .map(|&(block, profile)| match block {
            Block::LiftOff => "the lift-off distance".into(),
            _ => format!("profile {}", profile + 1),
        })
        .collect();
    names.sort();
    names.dedup();
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::RATES;
    use tuning::{Change, Message as M};

    fn app() -> Session {
        let mut app = Session::open();
        app.page = Page::Sensor;
        app.mouse(Update::State(State {
            profile: 4,
            enabled: 5,
            battery: None,
        }));
        app.mouse(Update::Data(Block::Settings, 4, real()));
        app.mouse(Update::Data(Block::LiftOff, 0, vec![0]));
        app
    }

    fn real() -> Vec<u8> {
        let hex = "064e0400001f0190012003b0044006800c90012003b0044006800c0000030106ff05ff0001ff00ff0002fff6ff3903fff6ff3904fff6ff3905fff6ff3906fff6ff3907000000000164f6ff39871b";
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    fn undo(app: &mut Session) {
        app.update(Message::Undo);
    }

    fn dpi(app: &Session, stage: usize) -> u16 {
        app.tuning().unwrap().unwrap().dpi(stage)
    }

    #[test]
    fn undoes_a_slider_movement_in_one_step() {
        let mut app = app();
        for v in [500, 900, 1300] {
            app.tune(M::Slide(Change::Dpi(0, v)));
        }
        app.tune(M::Released);
        app.tune(M::Slide(Change::Dpi(0, 2000)));
        app.tune(M::Released);
        assert_eq!((dpi(&app, 0), app.history.len()), (2000, 2));
        app.page = Page::Buttons;
        undo(&mut app);
        assert_eq!((dpi(&app, 0), app.page), (1300, Page::Sensor));
        undo(&mut app);
        assert!(app.changed().is_empty());
    }

    #[test]
    fn says_what_is_not_saved_until_it_is_written() {
        let mut app = app();
        app.tune(M::Set(Change::Rate(0)));
        app.tune(M::LiftOff(1));
        assert_eq!(
            places(&app.changed()),
            "profile 5 and the lift-off distance"
        );
        app.apply();
        assert_eq!(app.writing, 2);
        let new = app.edited[&(Block::Settings, 4)].clone();
        app.mouse(Update::Written(Block::Settings, 4, new));
        assert!(app.status.is_empty());
        app.mouse(Update::Written(Block::LiftOff, 0, vec![1]));
        assert!(app.changed().is_empty() && app.history.is_empty());
        assert!(app.status.starts_with("Saved"));
    }

    #[test]
    fn keeps_edits_when_the_mouse_changes_its_stage() {
        let mut app = app();
        app.tune(M::Set(Change::Rate(0)));
        let mut now = Tuning::new(real()).unwrap();
        now.select_stage(3);
        app.mouse(Update::Data(Block::Settings, 4, now.bytes().to_vec()));
        let shown = app.tuning().unwrap().unwrap();
        assert_eq!((shown.stage(), RATES[shown.rate()]), (3, 125));
    }

    fn table(profile: u8, buttons: &[(u8, Record)]) -> Vec<u8> {
        let mut table = vec![0; crate::protocol::BUTTONS_LEN];
        table[..3].copy_from_slice(&[0x07, 125, profile]);
        let click = with_button(&table, 0, [0, 0, 1, 1]);
        let add = |t: Vec<u8>, &(slot, r): &(u8, Record)| with_button(&t, slot, r);
        buttons.iter().fold(click, add)
    }

    fn settings_of(profile: u8, dpi: u16) -> Vec<u8> {
        let mut data = real();
        data[2] = profile;
        crate::protocol::set_checksum(&mut data);
        let mut tuning = Tuning::new(data).unwrap();
        tuning.set_dpi(0, dpi);
        tuning.bytes().to_vec()
    }

    type Receiver = std::sync::mpsc::Receiver<(Model, Command)>;

    /// Copying profile 1, with a macro on slot 9, to profile 2 is agreed to.
    fn copying(dir: &std::path::Path) -> (Session, Receiver) {
        use crate::library::{Backups, OnMouse};
        use crate::timers::{MacroFile, Timer};
        let _ = std::fs::remove_dir_all(dir);
        let timer = Timer {
            key: "1".into(),
            every_ms: 100,
        };
        let file = MacroFile::with_timers("x", vec![timer]);
        let mut held = OnMouse::open(Model::Air, dir.join("held"));
        for profile in [0, 1] {
            let data = file.build().unwrap().encode(profile, 9).unwrap();
            held.set(&data).unwrap();
        }
        let names = crate::names::Names::open(dir.join("names.json")).unwrap();
        let mut app = Session::open();
        let backups = Backups::new(dir.join("backups"));
        app.macros = macros::Page::new(None, Some(held), Some(backups), String::new());
        app.profile = profile::Page::new(names, String::new());
        app.page = Page::Profile;
        let (sender, receiver) = Commands::new(Model::Air);
        app.mouse(Update::Started(sender));
        app.mouse(Update::State(State {
            profile: 0,
            enabled: 5,
            battery: None,
        }));
        assert!(app.copy_blocked().is_some());
        let tables = [
            table(0, &[(9, actions::MACRO_HOLD)]),
            table(1, &[(3, [0, 0, 2, 1])]),
        ];
        for (p, table) in (0..).zip(tables) {
            app.mouse(Update::Data(Block::Buttons, p, table));
            let settings = settings_of(p, 400 * (1 + u16::from(p)));
            app.mouse(Update::Data(Block::Settings, p, settings));
        }
        assert_eq!(app.copy_blocked(), None);
        assert_eq!(receiver.try_iter().count(), 4, "reads both profiles");
        app.copy(profile::Message::Copy);
        assert_eq!(receiver.try_iter().count(), 0, "asks first");
        app.copy(profile::Message::Confirm);
        (app, receiver)
    }

    #[test]
    fn copies_a_profile_one_piece_after_the_other() {
        let dir = std::env::temp_dir().join(format!("kone-copying-{}", std::process::id()));
        let (mut app, receiver) = copying(&dir);
        let mut parts = Vec::new();
        for expected in [Block::Buttons, Block::Settings] {
            let sent: Vec<_> = receiver.try_iter().map(|(_, c)| c).collect();
            let [
                Command::Write {
                    block,
                    profile: 1,
                    new,
                    ..
                },
            ] = sent.as_slice()
            else {
                panic!("{sent:?}")
            };
            assert_eq!(*block, expected);
            parts.push(app.work().unwrap().progress.unwrap());
            app.mouse(Update::Written(*block, 1, new.clone()));
        }
        let sent: Vec<_> = receiver.try_iter().map(|(_, c)| c).collect();
        let [Command::WriteMacro { data, button }] = sent.as_slice() else {
            panic!("{sent:?}")
        };
        assert_eq!((&data[3..5], *button), (&[1, 9][..], actions::MACRO_HOLD));
        let known = |app: &Session| app.macros.held().unwrap().get(1, 9).is_some();
        assert!(!known(&app), "it may hold anything while it is written");
        assert_eq!(std::fs::read_dir(dir.join("backups")).unwrap().count(), 1);
        parts.push(app.work().unwrap().progress.unwrap());
        app.mouse(Update::Progress(0.5));
        parts.push(app.work().unwrap().progress.unwrap());
        assert!(parts.is_sorted() && parts[3] < 1.0, "{parts:?}");
        app.mouse(Update::MacroWritten);
        assert!(known(&app));
        assert_eq!(app.work(), None);
        assert!(app.profile.status.starts_with("Copied"));
        assert_eq!(receiver.try_iter().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stops_copying_after_a_failure() {
        let dir = std::env::temp_dir().join(format!("kone-stopped-{}", std::process::id()));
        for (written, status) in [(false, "Nothing"), (true, "Stopped")] {
            let (mut app, receiver) = copying(&dir);
            if written {
                app.mouse(Update::Written(Block::Buttons, 1, table(1, &[])));
            }
            let _ = receiver.try_iter().count();
            app.mouse(Update::Failed("x".into()));
            assert_eq!(app.work(), None);
            assert!(
                app.profile.status.starts_with(status),
                "{}",
                app.profile.status
            );
            assert_eq!(receiver.try_iter().count(), 0, "nothing more is written");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Answers like a mouse that holds `held`, until nothing is asked for.
    fn answer(app: &mut Session, receiver: &Receiver, held: &mut BTreeMap<Key, Vec<u8>>) -> usize {
        let mut macros = 0;
        while let Ok((_, command)) = receiver.try_recv() {
            let update = match command {
                Command::Read(block, profile) => {
                    Update::Data(block, profile, held[&(block, profile)].clone())
                }
                Command::Write {
                    block,
                    profile,
                    old,
                    new,
                } => {
                    assert_eq!(held[&(block, profile)], old);
                    held.insert((block, profile), new.clone());
                    Update::Written(block, profile, new)
                }
                Command::WriteMacro { data, button } => {
                    macros += 1;
                    let table = held.get_mut(&(Block::Buttons, data[3])).unwrap();
                    *table = with_button(table, data[4], button);
                    let table = table.clone();
                    app.mouse(Update::Data(Block::Buttons, data[3], table));
                    Update::MacroWritten
                }
                other => panic!("{other:?}"),
            };
            app.mouse(update);
        }
        macros
    }

    #[test]
    fn restores_the_whole_mouse() {
        let dir = std::env::temp_dir().join(format!("kone-restoring-{}", std::process::id()));
        let (mut app, receiver) = copying(&dir);
        app.job = None;
        app.macro_work = None;
        let _ = receiver.try_iter().count();
        app.backup = backup::Page::new(Model::Air, Some(dir.join("mouse")));
        app.profile.rename(0, "one");
        let mut held: BTreeMap<Key, Vec<u8>> = all_keys(Model::Air)
            .map(|(block, p)| {
                let data = match block {
                    Block::Buttons => table(p, &[]),
                    Block::Settings => settings_of(p, 400),
                    Block::LiftOff => vec![0],
                };
                ((block, p), data)
            })
            .collect();
        held.insert((Block::Buttons, 0), table(0, &[(9, actions::MACRO_HOLD)]));
        let original = held.clone();

        app.back_up(backup::Message::Save);
        assert!(app.work().is_some());
        answer(&mut app, &receiver, &mut held);
        assert_eq!((app.work(), app.backup.saved.len()), (None, 1));
        assert!(app.backup.status.starts_with("Saved everything"));

        app.back_up(backup::Message::Restore(0));
        answer(&mut app, &receiver, &mut held);
        assert!(app.backup.question.is_none(), "nothing differs");

        held.insert((Block::Buttons, 0), table(0, &[(9, [0, 0, 2, 1])]));
        held.insert((Block::Settings, 3), settings_of(3, 1200));
        held.insert(LIFT_OFF, vec![1]);
        app.profile.rename(0, "other");
        app.back_up(backup::Message::Restore(0));
        answer(&mut app, &receiver, &mut held);
        assert_ne!(held, original, "asks first");
        app.back_up(backup::Message::Confirm);
        assert_eq!(answer(&mut app, &receiver, &mut held), 0, "it is there");
        assert_eq!(held, original);
        assert!(
            app.backup.status.starts_with("Restored"),
            "{}",
            app.backup.status
        );
        assert_eq!(app.profile.names.get(0), "one");
        assert_eq!(app.backup.saved.len(), 2);

        // Everything again, and a failure in the middle.
        app.back_up(backup::Message::AllMacros(true));
        app.back_up(backup::Message::Restore(1));
        answer(&mut app, &receiver, &mut held);
        app.back_up(backup::Message::Confirm);
        app.mouse(Update::Failed("x".into()));
        assert!(app.backup.status.starts_with("Nothing was restored"));
        assert_eq!(app.work(), None);
        let _ = receiver.try_iter().count();
        app.back_up(backup::Message::Save);
        app.mouse(Update::Unplugged);
        assert_eq!((app.work(), app.backup.saved.len()), (None, 3));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn forgets_the_mouse_when_another_one_is_shown() {
        let mut app = app();
        app.mouse(Update::Started(Commands::new(Model::Air).0));
        app.tune(M::Set(Change::Rate(0)));
        app.apply();
        assert!(app.state.is_some() && app.writing == 1);
        app.mouse(Update::Started(Commands::new(Model::Ultra).0));
        assert!(app.state.is_none() && app.changed().is_empty());
        assert!(app.saved.is_empty() && app.history.is_empty());
        assert_eq!((app.work(), app.can_undo()), (None, false));
    }

    #[test]
    fn asks_before_it_loses_changes_to_another_mouse() {
        let mut app = app();
        let (commands, receiver) = Commands::new(Model::Air);
        app.mouse(Update::Started(commands));
        app.tune(M::Set(Change::Rate(0)));
        app.update(Message::Show(Model::Air));
        assert!(app.dialog().is_none(), "it is shown already");
        app.update(Message::Show(Model::Ultra));
        assert!(app.dialog().unwrap().body.contains("profile 5"));
        app.update(Message::Stay);
        assert!(app.dialog().is_none() && app.changed().len() == 1);
        assert_eq!(receiver.try_iter().count(), 0);
        app.update(Message::Show(Model::Ultra));
        app.apply();
        app.update(Message::Leave);
        let sent: Vec<_> = receiver.try_iter().map(|(_, c)| c).collect();
        assert!(
            matches!(sent[..], [Command::Write { .. }]),
            "busy: {sent:?}"
        );
    }

    #[test]
    fn edits_the_ultra() {
        let mut app = Session::open();
        app.page = Page::Dock;
        let (commands, receiver) = Commands::new(Model::Ultra);
        app.mouse(Update::Started(commands));
        assert_eq!((app.page, app.input), (Page::Buttons, 0));
        app.update(Message::Page(Page::Sensor));
        app.mouse(Update::State(State {
            profile: 2,
            enabled: 5,
            battery: None,
        }));
        let read = |block| (Model::Ultra, Command::Read(block, 2));
        let sent: Vec<_> = receiver.try_iter().collect();
        assert_eq!(sent, [read(Block::Buttons), read(Block::Settings)]);

        let hex = crate::settings::tests::ULTRA.to_owned();
        let crate::backup::Hex(data) = hex.try_into().unwrap();
        app.mouse(Update::Data(Block::Settings, 2, data));
        let mut table = vec![0; crate::ultra::BUTTONS_LEN];
        table[3 + 4 * 9 + 2..][..2].copy_from_slice(&[1, 1]);
        app.mouse(Update::Data(Block::Buttons, 2, table.clone()));
        assert_eq!(dpi(&app, 4), 3200);
        app.update(Message::Layer(true));
        assert_eq!(record(&table, app.slot()), [0, 0, 1, 1], "its own layer");

        assert!(app.has_page(Page::Macros) && !app.has_page(Page::Dock));
        app.update(Message::Input(8));
        app.update(Message::Assign([0, 0x49, 0, 6]));
        // The mouse changed another button meanwhile.
        let now = with_button(&table, 17 - 9, [0, 0, 3, 2]);
        app.mouse(Update::Data(Block::Buttons, 2, now.clone()));
        let merged = app.table().unwrap().clone();
        assert_eq!(merged, with_button(&now, 17, [0, 0x49, 0, 6]));
        app.apply();
        assert!(
            app.status.contains("no left click"),
            "only on the other layer"
        );
        app.shifted = false;
        app.input = 0;
        app.update(Message::Assign([0, 0, 1, 1]));
        app.tune(M::Set(Change::Rate(0)));
        app.apply();
        let sent: Vec<_> = receiver.try_iter().collect();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|(m, _)| *m == Model::Ultra));
    }

    #[test]
    fn keeps_edits_while_the_mouse_sleeps() {
        let mut app = app();
        app.tune(M::Set(Change::Stage(0)));
        let (state, changed) = (app.state, app.changed());
        assert_eq!(changed.len(), 1);
        app.mouse(Update::Asleep);
        assert_eq!((app.state, app.changed()), (state, changed));
        app.mouse(Update::Unplugged);
        app.mouse(Update::Asleep);
        assert_eq!(app.status, ASLEEP);
    }

    #[test]
    fn shows_progress_until_the_macro_is_written() {
        let mut app = app();
        app.mouse(Update::Progress(0.5));
        assert_eq!(app.work(), None, "nothing was asked for");
        for end in [Update::MacroWritten, Update::Failed("x".into())] {
            app.macro_work = Some(Work {
                label: "Writing",
                progress: None,
            });
            app.mouse(Update::Progress(0.5));
            assert_eq!(app.work().unwrap().progress, Some(0.5));
            app.mouse(end);
            assert_eq!(app.work(), None);
        }
    }

    #[test]
    fn follows_the_dpi_buttons() {
        let mut app = app();
        let stage = |app: &Session| app.tuning().unwrap().unwrap().stage();
        app.mouse(Update::DpiStage(3));
        assert_eq!((stage(&app), app.changed()), (3, vec![]));
        // Reading again returns the stored stage, which is older.
        app.mouse(Update::Data(Block::Settings, 4, real()));
        assert_eq!((stage(&app), app.changed()), (3, vec![]));
        // A stage chosen here but not applied yet stays chosen.
        app.tune(M::Set(Change::Stage(0)));
        app.mouse(Update::DpiStage(4));
        assert_eq!((stage(&app), app.changed().len()), (0, 1));
    }

    #[test]
    fn colours_one_light_or_all() {
        let mut app = app();
        app.tune(M::Slide(Change::Light(None, [1, 2, 3])));
        app.tune(M::Released);
        app.tune(M::Slide(Change::Light(Some(2), [255, 0, 0])));
        let s = app.tuning().unwrap().unwrap();
        assert_eq!((s.light(1), s.light(2)), ([1, 2, 3], [255, 0, 0]));
        assert_eq!(app.history.len(), 2);
    }
}
