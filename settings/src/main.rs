//! Settings window for the mouse.

mod backup;
mod drawing;
mod macros;
mod profile;
mod recorder;
mod tuning;

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::Sender;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::{Alignment, Length, Size, Subscription};
use cosmic::widget::color_picker::ColorPickerUpdate;
use cosmic::widget::{self, svg, text};
use cosmic::{ApplicationExt, Element, executor, theme};

use drawing::Spot;
use kone_tool::actions::{self, Group, Record};
use kone_tool::backup::Backup;
use kone_tool::copy;
use kone_tool::decode::record;
use kone_tool::link::{self, Block, Command, State, Update};
use kone_tool::protocol::{PROFILES, SLOTS, with_button};
use kone_tool::settings::{self, Settings as Tuning};
use kone_tool::whole::{self, Now};

/// First slot of the layer that is active while Easy-Shift is held.
const SHIFTED: u8 = 15;
const NO_MOUSE: &str = "No mouse found. Connect the Kone XP Air with its cable; the wireless receiver isn't supported yet.";

fn main() -> cosmic::iced::Result {
    let settings = Settings::default().size(Size::new(1260.0, 760.0));
    cosmic::app::run::<App>(settings, ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Profile,
    Buttons,
    Macros,
    Sensor,
    Lights,
    Backup,
}

/// What is saved as one piece, and in which profile.
type Key = (Block, u8);
const LIFT_OFF: Key = (Block::LiftOff, 0);

/// Something that the mouse is busy with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Work {
    label: &'static str,
    progress: Option<f32>,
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
fn all_keys() -> impl Iterator<Item = Key> {
    let profiles = (0..PROFILES).flat_map(|p| [(Block::Buttons, p), (Block::Settings, p)]);
    profiles.chain([LIFT_OFF])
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

struct App {
    core: Core,
    page: Page,
    profile: profile::Page,
    backup: backup::Page,
    /// At most one of these is going on.
    job: Option<Job>,
    reading: Option<Reading>,
    macros: macros::Page,
    /// What is being done with a macro, and how much of it is done.
    macro_work: Option<Work>,
    commands: Option<Sender<Command>>,
    /// `None` while no mouse is connected.
    state: Option<State>,
    /// As the mouse holds it, and as edited here.
    saved: BTreeMap<Key, Vec<u8>>,
    edited: BTreeMap<Key, Vec<u8>>,
    history: Vec<Edit>,
    /// A slider is being moved, which is undone as one step.
    sliding: bool,
    picker: tuning::Picker,
    /// Stage chosen with the mouse's buttons, and its profile. The settings
    /// read from the mouse still name the stored one.
    live_stage: Option<(u8, u8)>,
    /// Input, 0 to 14, and whether the Easy-Shift layer is shown.
    input: u8,
    shifted: bool,
    group: Group,
    /// Pieces that are being written.
    writing: usize,
    status: String,
}

#[derive(Debug, Clone)]
enum Message {
    Mouse(Update),
    Page(Page),
    Copy(profile::Message),
    Backup(backup::Message),
    Macros(macros::Message),
    Tuning(tuning::Message),
    Profile(u8),
    Input(u8),
    Layer(bool),
    Group(Group),
    Assign(Record),
    Undo,
    Apply,
}

impl App {
    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    fn slot(&self) -> u8 {
        self.input + if self.shifted { SHIFTED } else { 0 }
    }

    fn table(&self) -> Option<&Vec<u8>> {
        self.edited.get(&(Block::Buttons, self.state?.profile))
    }

    fn tuning(&self) -> Option<anyhow::Result<Tuning>> {
        let key = (Block::Settings, self.state?.profile);
        Some(Tuning::new(self.edited.get(&key)?.clone()))
    }

    /// Shows what the selected button and light hold now.
    fn follow(&mut self) {
        if let Some(table) = self.table() {
            self.group = Group::of(record(table, self.slot()));
        }
        if let Some(Ok(tuning)) = self.tuning() {
            self.picker.follow(&tuning);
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
            self.send(Command::Read(Block::LiftOff, 0));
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
    fn copy_blocked(&self) -> Option<&'static str> {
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
    fn restore_blocked(&self) -> Option<&'static str> {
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
        for (block, profile) in all_keys() {
            self.send(Command::Read(block, profile));
        }
    }

    /// Takes a piece for `read_all`, and goes on after the last one.
    fn piece_read(&mut self, key: Key, data: &[u8]) {
        let Some(reading) = &mut self.reading else {
            return;
        };
        reading.got.insert(key, data.to_vec());
        let done = all_keys().filter(|k| reading.got.contains_key(k)).count();
        let total = all_keys().count();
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
            lift_off: got
                .get(&LIFT_OFF)
                .and_then(|d| d.first().copied())
                .unwrap_or_default(),
        };
        let held = self.macros.held();
        let names = &self.profile.names;
        let Some(backup) = restore else {
            match backup::fresh(&now, held, names, "") {
                Ok(b) => self.backup.saved(&b),
                Err(e) => self.backup.status = format!("Nothing was saved: {e:#}"),
            }
            return;
        };
        let plan = whole::plan(&backup, &now, held, self.backup.all_macros);
        let before = backup::fresh(&now, held, names, "Before restoring");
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

    fn changed(&self) -> Vec<Key> {
        let differs = |(key, data): &(&Key, &Vec<u8>)| self.saved.get(key) != Some(data);
        self.edited
            .iter()
            .filter(differs)
            .map(|(key, _)| *key)
            .collect()
    }

    fn mouse(&mut self, update: Update) {
        match update {
            Update::Started(commands) => self.commands = Some(commands),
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
            Update::Unplugged => {
                self.stop_job("the mouse was unplugged");
                self.backup.question = None;
                self.profile.question = None;
                if self.macro_work.take().is_some() {
                    self.macros.status = "Failed: the mouse was unplugged.".into();
                }
                self.writing = 0;
                self.state = None;
                self.status = NO_MOUSE.into();
                // Another mouse could be plugged in next.
                self.saved.clear();
                self.edited.clear();
                self.history.clear();
            }
        }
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

    fn tune(&mut self, message: tuning::Message) -> Task<Message> {
        match message {
            tuning::Message::Set(change) => self.change(change, false),
            tuning::Message::Slide(change) => self.change(change, true),
            tuning::Message::Released => self.sliding = false,
            tuning::Message::LiftOff(height) => {
                self.sliding = false;
                self.edit(LIFT_OFF, vec![height]);
            }
            tuning::Message::PickLight(light) => {
                self.sliding = false;
                self.picker.light = light;
                self.follow();
            }
            tuning::Message::Picker(update) => {
                let finished = matches!(update, ColorPickerUpdate::ActionFinished);
                let (task, colour) = self.picker.update(update);
                if let Some(rgb) = colour {
                    self.change(tuning::Change::Light(self.picker.light, rgb), true);
                }
                if finished {
                    self.sliding = false;
                }
                return task;
            }
        }
        Task::none()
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
            for slot in 0..SLOTS {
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

impl cosmic::Application for App {
    type Executor = executor::Default;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = "io.github.wr8fdy.KoneSettings";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, (): ()) -> (Self, Task<Message>) {
        let mut app = Self {
            core,
            page: Page::Buttons,
            profile: profile::Page::open(),
            backup: backup::Page::open(),
            job: None,
            reading: None,
            macros: macros::Page::open(),
            macro_work: None,
            commands: None,
            state: None,
            saved: BTreeMap::new(),
            edited: BTreeMap::new(),
            history: Vec::new(),
            sliding: false,
            picker: tuning::Picker::new(None, [0; 3]),
            live_stage: None,
            input: 9,
            shifted: false,
            group: Group::Mouse,
            writing: 0,
            status: String::new(),
        };
        app.set_header_title("Kone XP Air".into());
        let title = match app.core.main_window_id() {
            Some(id) => app.set_window_title("Kone XP Air".into(), id),
            None => Task::none(),
        };
        (app, title)
    }

    fn subscription(&self) -> Subscription<Message> {
        let mouse = Subscription::run(|| {
            let (sender, receiver) = futures::channel::mpsc::unbounded();
            link::start(move |update| sender.unbounded_send(update).is_ok());
            receiver
        })
        .map(Message::Mouse);
        if !self.macros.recording() {
            return mouse;
        }
        let keys = cosmic::iced::event::listen_with(macros::listen).map(Message::Macros);
        Subscription::batch([mouse, keys])
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Mouse(update) => self.mouse(update),
            Message::Page(page) => {
                if page == Page::Macros && self.page != page {
                    self.macros.aim(self.slot());
                }
                if page != Page::Macros {
                    self.macros.stop();
                    self.core.set_keyboard_nav(true);
                }
                self.page = page;
                self.show_profile();
            }
            Message::Tuning(message) => return self.tune(message),
            Message::Copy(message) => self.copy(message),
            Message::Backup(message) => self.back_up(message),
            Message::Macros(message) => {
                let profile = self.state.map_or(0, |s| s.profile);
                let table = self.saved.get(&(Block::Buttons, profile));
                let table = table.map(Vec::as_slice);
                let request = self.macros.update(message, profile, table);
                // Tab and Escape are for the macro while one is recorded.
                self.core.set_keyboard_nav(!self.macros.recording());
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
                    None => return Task::none(),
                };
                self.macro_work = Some(Work {
                    label,
                    progress: None,
                });
                self.send(command);
            }
            Message::Profile(profile) => self.send(Command::Switch(profile)),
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
        Task::none()
    }

    fn header_center(&self) -> Vec<Element<'_, Message>> {
        let Some(state) = self.state else {
            return Vec::new();
        };
        (0..state.enabled)
            .map(|p| {
                let on = p == state.profile;
                choice(self.profile.names.label(p), on, Message::Profile(p)).into()
            })
            .collect()
    }

    fn header_end(&self) -> Vec<Element<'_, Message>> {
        let battery = self.state.and_then(|s| s.battery);
        battery
            .map(|b| text::body(format!("Battery {b}%")).into())
            .into_iter()
            .collect()
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        if let Some(dialog) = self.profile.dialog() {
            return Some(dialog.map(Message::Copy));
        }
        if let Some(dialog) = self.backup.dialog(&self.profile.names) {
            return Some(dialog.map(Message::Backup));
        }
        let dialog = self.macros.dialog(self.state?.profile)?;
        Some(dialog.map(Message::Macros))
    }

    fn view(&self) -> Element<'_, Message> {
        let pages = [
            ("Profile", Page::Profile),
            ("Buttons", Page::Buttons),
            ("Macros", Page::Macros),
            ("Sensor", Page::Sensor),
            ("Lights", Page::Lights),
            ("Backup", Page::Backup),
        ];
        let pages = pages.into_iter().map(|(name, page)| {
            choice(name, page == self.page, Message::Page(page))
                .width(Length::Fill)
                .into()
        });
        let pages = widget::column::with_children(pages.collect::<Vec<_>>())
            .spacing(6)
            .width(Length::Fixed(120.0));
        let content = match self.page {
            Page::Profile => match self.state {
                Some(state) => self
                    .profile
                    .view(
                        state.profile,
                        state.enabled,
                        self.copy_blocked(),
                        self.work(),
                    )
                    .map(Message::Copy),
                None => self.waiting(None),
            },
            Page::Buttons => self.buttons_view(),
            Page::Macros => {
                let profile = self.state.map_or(0, |s| s.profile);
                let table = self.saved.get(&(Block::Buttons, profile));
                self.macros
                    .view(profile, table.map(Vec::as_slice), self.work())
                    .map(Message::Macros)
            }
            Page::Sensor | Page::Lights => self.tuning_view(),
            Page::Backup => self
                .backup
                .view(self.state.is_some(), self.restore_blocked(), self.work())
                .map(Message::Backup),
        };
        widget::row::with_children(vec![pages.into(), content])
            .spacing(16)
            .padding([8, 16, 12, 16])
            .into()
    }
}

impl App {
    fn work(&self) -> Option<Work> {
        self.macro_work.or((self.writing > 0).then_some(Work {
            label: "Saving to the mouse",
            progress: None,
        }))
    }

    fn buttons_view(&self) -> Element<'_, Message> {
        match self.table() {
            Some(table) => self.buttons_page(table),
            None => self.waiting(None),
        }
    }

    fn tuning_view(&self) -> Element<'_, Message> {
        let tuning = match self.tuning() {
            Some(Ok(tuning)) => tuning,
            Some(Err(e)) => {
                return self.waiting(Some(format!("Can't show these settings: {e:#}.")));
            }
            None => return self.waiting(None),
        };
        let lift_off = self.edited.get(&LIFT_OFF).and_then(|d| d.first().copied());
        let content = match self.page {
            Page::Lights => tuning::lights(&tuning, &self.picker),
            _ => tuning::sensor(&tuning, lift_off),
        };
        widget::column::with_children(vec![content.map(Message::Tuning), self.save_bar()])
            .spacing(12)
            .into()
    }

    /// Fills a page that has nothing to show yet.
    fn waiting(&self, problem: Option<String>) -> Element<'_, Message> {
        let message = match problem {
            Some(problem) => problem,
            None if !self.status.is_empty() => self.status.clone(),
            None => "Reading the mouse...".into(),
        };
        widget::container(text::body(message))
            .center(Length::Fill)
            .into()
    }

    fn buttons_page<'a>(&'a self, table: &'a [u8]) -> Element<'a, Message> {
        let layers = widget::row::with_children(vec![
            text::title3("Buttons").width(Length::Fill).into(),
            choice("Normal", !self.shifted, Message::Layer(false)).into(),
            choice("Easy-Shift held", self.shifted, Message::Layer(true)).into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let picture = drawing::svg(self.input, &accent()).into_bytes();
        let picture = svg(svg::Handle::from_memory(picture))
            .width(Length::Fixed(drawing::WIDTH))
            .height(Length::Fixed(drawing::HEIGHT));
        let mouse = widget::row::with_children(vec![
            self.labels(&drawing::LEFT, table),
            picture.into(),
            self.labels(&drawing::RIGHT, table),
        ]);
        let left = widget::column::with_children(vec![
            layers.into(),
            widget::scrollable(widget::container(mouse).center_x(Length::Fill))
                .height(Length::Fill)
                .into(),
        ])
        .spacing(16)
        .width(Length::Fill);

        let body = widget::row::with_children(vec![left.into(), self.choices(table)])
            .spacing(24)
            .height(Length::Fill);
        widget::column::with_children(vec![body.into(), self.save_bar()])
            .spacing(12)
            .into()
    }

    fn labels<'a>(&'a self, spots: &'static [Spot], table: &[u8]) -> Element<'a, Message> {
        let base = self.slot() - self.input;
        let profile = self.state.map_or(0, |s| s.profile);
        let labels = spots.iter().map(|s| {
            let slot = base + s.slot;
            let action = self.macros.describe(profile, slot, record(table, slot));
            let content = widget::column::with_children(vec![
                text::caption(s.name).into(),
                text::body(action).into(),
            ]);
            widget::button::custom(content)
                .class(class(s.slot == self.input))
                .padding([6, 12])
                .width(Length::Fixed(190.0))
                .height(Length::Fixed(drawing::LABEL_HEIGHT))
                .on_press(Message::Input(s.slot))
                .into()
        });
        widget::column::with_children(labels.collect::<Vec<_>>())
            .spacing(drawing::LABEL_GAP)
            .into()
    }

    fn choices<'a>(&'a self, table: &[u8]) -> Element<'a, Message> {
        let now = record(table, self.slot());
        let profile = self.state.map_or(0, |s| s.profile);
        let name_now = self.macros.describe(profile, self.slot(), now);
        let name = drawing::LEFT
            .iter()
            .chain(&drawing::RIGHT)
            .find(|s| s.slot == self.input)
            .map_or("", |s| s.name);
        let layer = if self.shifted {
            "With Easy-Shift held"
        } else {
            "Now"
        };
        let mut groups = widget::column::with_capacity(2).spacing(6);
        for part in Group::ALL.chunks(3) {
            let buttons = part
                .iter()
                .map(|&g| choice(g.name(), g == self.group, Message::Group(g)).into());
            groups =
                groups.push(widget::row::with_children(buttons.collect::<Vec<_>>()).spacing(6));
        }
        let mut list = widget::column::with_capacity(16)
            .spacing(6)
            // Keeps the scrollbar off the buttons.
            .padding([0, 14, 0, 0]);
        for pair in self.group.choices().chunks(2) {
            let mut row = widget::row::with_capacity(2).spacing(6);
            for &action in pair {
                let button = choice(
                    actions::describe(action),
                    action == now,
                    Message::Assign(action),
                );
                row = row.push(button.width(Length::Fill));
            }
            list = list.push(row);
        }
        if self.group == Group::Macro {
            list = list.push(text::body(
                "Runs the macro stored for this button. The macros page puts another macro on it, also one that runs once per press.",
            ));
            list = list.push(
                widget::button::standard("Open macros").on_press(Message::Page(Page::Macros)),
            );
        }
        widget::column::with_children(vec![
            text::title4(name).into(),
            text::body(format!("{layer}: {name_now}")).into(),
            groups.into(),
            widget::scrollable(list).height(Length::Fill).into(),
        ])
        .spacing(12)
        .width(Length::Fixed(300.0))
        .into()
    }

    fn save_bar(&self) -> Element<'_, Message> {
        let changed = self.changed();
        let status = if !self.status.is_empty() {
            self.status.clone()
        } else if changed.is_empty() {
            "Everything is saved on the mouse.".into()
        } else {
            format!("Not on the mouse yet: changes in {}.", places(&changed))
        };
        let work = self.work();
        let idle = work.is_none();
        let undo = (idle && !self.history.is_empty()).then_some(Message::Undo);
        let apply = (idle && !changed.is_empty()).then_some(Message::Apply);
        widget::row::with_children(vec![
            state(work, status),
            widget::button::standard("Undo").on_press_maybe(undo).into(),
            widget::button::suggested("Apply to mouse")
                .on_press_maybe(apply)
                .into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }
}

/// A titled box, with a note and buttons next to the title.
fn group<'a, M: Clone + 'static>(
    title: &'static str,
    note: impl Into<String>,
    buttons: impl IntoIterator<Item = Element<'a, M>>,
    content: Element<'a, M>,
) -> Element<'a, M> {
    let mut top = vec![
        text::heading(title).into(),
        text::body(note.into()).width(Length::Fill).into(),
    ];
    top.extend(buttons);
    let top = widget::row::with_children(top)
        .spacing(8)
        .align_y(Alignment::Center);
    widget::container(widget::column::with_children(vec![top.into(), content]).spacing(10))
        .class(theme::Container::Card)
        .padding(12)
        .width(Length::Fill)
        .into()
}

/// The status line, or what is going on with a bar that moves.
fn state<'a, M: Clone + 'a>(work: Option<Work>, status: impl Into<String>) -> Element<'a, M> {
    let Some(work) = work else {
        return text::body(status.into()).width(Length::Fill).into();
    };
    // Once all parts are sent, the button is still to be set.
    let part = work.progress.filter(|p| *p < 1.0);
    let label = match part {
        Some(part) => format!("{}, {:.0}%", work.label, part * 100.0),
        None => format!("{}...", work.label),
    };
    let bar = part.map_or_else(widget::indeterminate_linear, widget::determinate_linear);
    widget::row::with_children(vec![
        text::body(label).width(Length::Fixed(190.0)).into(),
        bar.width(Length::Fixed(220.0)).into(),
        text::caption("Don't unplug the mouse.")
            .width(Length::Fill)
            .into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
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

/// The desktop's accent colour, as CSS writes it.
fn accent() -> String {
    let theme = theme::active();
    let accent = theme.cosmic().accent_color().color.into_format::<u8>();
    format!("#{:02x}{:02x}{:02x}", accent.red, accent.green, accent.blue)
}

fn class(on: bool) -> theme::Button {
    if on {
        theme::Button::Suggested
    } else {
        theme::Button::Standard
    }
}

fn choice<'a, M: Clone + 'static>(
    label: impl Into<std::borrow::Cow<'a, str>> + 'a,
    on: bool,
    message: M,
) -> widget::Button<'a, M> {
    widget::button::custom(text::body(label))
        .class(class(on))
        .padding([6, 12])
        .on_press(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kone_tool::settings::RATES;
    use tuning::{Change, Message as M};

    fn app() -> App {
        let (mut app, _) = <App as cosmic::Application>::init(Core::default(), ());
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

    fn undo(app: &mut App) {
        let _ = cosmic::Application::update(app, Message::Undo);
    }

    fn dpi(app: &App, stage: usize) -> u16 {
        app.tuning().unwrap().unwrap().dpi(stage)
    }

    #[test]
    fn undoes_a_slider_movement_in_one_step() {
        let mut app = app();
        for v in [500, 900, 1300] {
            let _ = app.tune(M::Slide(Change::Dpi(0, v)));
        }
        let _ = app.tune(M::Released);
        let _ = app.tune(M::Slide(Change::Dpi(0, 2000)));
        let _ = app.tune(M::Released);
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
        let _ = app.tune(M::Set(Change::Rate(0)));
        let _ = app.tune(M::LiftOff(1));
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
        let _ = app.tune(M::Set(Change::Rate(0)));
        let mut now = Tuning::new(real()).unwrap();
        now.select_stage(3);
        app.mouse(Update::Data(Block::Settings, 4, now.bytes().to_vec()));
        let shown = app.tuning().unwrap().unwrap();
        assert_eq!((shown.stage(), RATES[shown.rate()]), (3, 125));
    }

    fn table(profile: u8, buttons: &[(u8, Record)]) -> Vec<u8> {
        let mut table = vec![0; kone_tool::protocol::BUTTONS_LEN];
        table[..3].copy_from_slice(&[0x07, 125, profile]);
        let click = with_button(&table, 0, [0, 0, 1, 1]);
        let add = |t: Vec<u8>, &(slot, r): &(u8, Record)| with_button(&t, slot, r);
        buttons.iter().fold(click, add)
    }

    fn settings_of(profile: u8, dpi: u16) -> Vec<u8> {
        let mut data = real();
        data[2] = profile;
        kone_tool::protocol::set_checksum(&mut data);
        let mut tuning = Tuning::new(data).unwrap();
        tuning.set_dpi(0, dpi);
        tuning.bytes().to_vec()
    }

    /// Copying profile 1, with a macro on slot 9, to profile 2 is agreed to.
    fn copying(dir: &std::path::Path) -> (App, std::sync::mpsc::Receiver<Command>) {
        use kone_tool::library::{Backups, OnMouse};
        use kone_tool::timers::{MacroFile, Timer};
        let _ = std::fs::remove_dir_all(dir);
        let timer = Timer {
            key: "1".into(),
            every_ms: 100,
        };
        let file = MacroFile::with_timers("x", vec![timer]);
        let mut held = OnMouse::open(dir.join("held"));
        for profile in [0, 1] {
            let data = file.build().unwrap().encode(profile, 9).unwrap();
            held.set(&data).unwrap();
        }
        let names = kone_tool::names::Names::open(dir.join("names.json")).unwrap();
        let (mut app, _) = <App as cosmic::Application>::init(Core::default(), ());
        let backups = Backups::new(dir.join("backups"));
        app.macros = macros::Page::new(None, Some(held), Some(backups), String::new());
        app.profile = profile::Page::new(names, String::new());
        app.page = Page::Profile;
        let (sender, receiver) = std::sync::mpsc::channel();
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
            let sent: Vec<_> = receiver.try_iter().collect();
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
        let sent: Vec<_> = receiver.try_iter().collect();
        let [Command::WriteMacro { data, button }] = sent.as_slice() else {
            panic!("{sent:?}")
        };
        assert_eq!((&data[3..5], *button), (&[1, 9][..], actions::MACRO_HOLD));
        let known = |app: &App| app.macros.held().unwrap().get(1, 9).is_some();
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
    fn answer(
        app: &mut App,
        receiver: &std::sync::mpsc::Receiver<Command>,
        held: &mut BTreeMap<Key, Vec<u8>>,
    ) -> usize {
        let mut macros = 0;
        while let Ok(command) = receiver.try_recv() {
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
        app.backup = backup::Page::new(Some(dir.join("mouse")));
        app.profile.rename(0, "one");
        let mut held: BTreeMap<Key, Vec<u8>> = all_keys()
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
        let stage = |app: &App| app.tuning().unwrap().unwrap().stage();
        app.mouse(Update::DpiStage(3));
        assert_eq!((stage(&app), app.changed()), (3, vec![]));
        // Reading again returns the stored stage, which is older.
        app.mouse(Update::Data(Block::Settings, 4, real()));
        assert_eq!((stage(&app), app.changed()), (3, vec![]));
        // A stage chosen here but not applied yet stays chosen.
        let _ = app.tune(M::Set(Change::Stage(0)));
        app.mouse(Update::DpiStage(4));
        assert_eq!((stage(&app), app.changed().len()), (0, 1));
    }

    #[test]
    fn colours_one_light_or_all() {
        let mut app = app();
        let input = |s: &str| M::Picker(ColorPickerUpdate::Input(s.into()));
        let _ = app.tune(input("#010203"));
        let _ = app.tune(M::PickLight(Some(2)));
        let _ = app.tune(input("#ff0000"));
        let s = app.tuning().unwrap().unwrap();
        assert_eq!((s.light(1), s.light(2)), ([1, 2, 3], [255, 0, 0]));
        assert_eq!(app.history.len(), 2);
    }
}
