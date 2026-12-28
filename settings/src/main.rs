//! Settings window for the mouse: a buttons page and a macros page.

mod drawing;
mod macros;

use std::collections::BTreeMap;
use std::sync::mpsc::Sender;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::{Alignment, Length, Size, Subscription};
use cosmic::widget::{self, svg, text};
use cosmic::{ApplicationExt, Element, executor, theme};

use drawing::Spot;
use kone_tool::actions::{self, Group, Record};
use kone_tool::decode::record;
use kone_tool::link::{self, Command, State, Update};
use kone_tool::protocol::{SLOTS, with_button};

/// First slot of the layer that is active while Easy-Shift is held.
const SHIFTED: u8 = 15;
const NO_MOUSE: &str = "No mouse found. Connect the Kone XP Air with its cable; the wireless receiver isn't supported yet.";

fn main() -> cosmic::iced::Result {
    let settings = Settings::default().size(Size::new(1260.0, 760.0));
    cosmic::app::run::<App>(settings, ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Buttons,
    Macros,
}

struct App {
    core: Core,
    page: Page,
    macros: macros::Page,
    /// A macro is being written or checked.
    macro_busy: bool,
    commands: Option<Sender<Command>>,
    /// `None` while no mouse is connected.
    state: Option<State>,
    /// Button tables by profile: on the mouse, and as edited here.
    saved: BTreeMap<u8, Vec<u8>>,
    edited: BTreeMap<u8, Vec<u8>>,
    /// Profile and its table before each edit.
    history: Vec<(u8, Vec<u8>)>,
    /// Input, 0 to 14, and whether the Easy-Shift layer is shown.
    input: u8,
    shifted: bool,
    group: Group,
    /// Profiles that are being written.
    writing: usize,
    status: String,
}

#[derive(Debug, Clone)]
enum Message {
    Mouse(Update),
    Page(Page),
    Macros(macros::Message),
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
        self.edited.get(&self.state?.profile)
    }

    /// Shows the group that the selected button's action belongs to.
    fn follow_group(&mut self) {
        if let Some(table) = self.table() {
            self.group = Group::of(record(table, self.slot()));
        }
    }

    fn show_profile(&mut self) {
        let Some(state) = self.state else { return };
        if self.edited.contains_key(&state.profile) {
            self.follow_group();
        } else {
            self.send(Command::ReadButtons(state.profile));
        }
    }

    fn changed(&self) -> Vec<u8> {
        let differs = |(p, t): &(&u8, &Vec<u8>)| self.saved.get(p) != Some(t);
        self.edited
            .iter()
            .filter(differs)
            .map(|(p, _)| *p)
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
                    self.show_profile();
                }
            }
            Update::Profile(profile) => {
                if let Some(state) = &mut self.state {
                    state.profile = profile;
                    self.show_profile();
                }
            }
            Update::Buttons(profile, table) => self.loaded(profile, table),
            Update::MacroWritten => {
                self.macro_busy = false;
                self.macros.written();
            }
            Update::MacroRead(data) => {
                self.macro_busy = false;
                self.macros.read(&data);
            }
            Update::MacroChecked(same) => {
                self.macro_busy = false;
                self.macros.checked(same);
            }
            Update::Failed(error) => {
                let error = format!("Failed: {error}");
                if std::mem::take(&mut self.macro_busy) {
                    self.macros.status.clone_from(&error);
                }
                self.writing = 0;
                self.status = error;
            }
            Update::Unplugged => {
                if std::mem::take(&mut self.macro_busy) {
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

    fn loaded(&mut self, profile: u8, table: Vec<u8>) {
        // Unsaved edits are kept, on top of what the mouse holds now.
        let mut edited = table.clone();
        if let (Some(old), Some(mine)) = (self.saved.get(&profile), self.edited.get(&profile)) {
            for slot in 0..SLOTS {
                if record(mine, slot) != record(old, slot) {
                    edited = with_button(&edited, slot, record(mine, slot));
                }
            }
        }
        if self.writing == 0 {
            // Undoing would bring back what the mouse no longer holds.
            self.history.retain(|(p, _)| *p != profile);
        }
        self.edited.insert(profile, edited);
        self.saved.insert(profile, table);
        if self.writing > 0 {
            self.writing -= 1;
            if self.writing == 0 && self.changed().is_empty() {
                self.history.clear();
                self.status = "Saved and checked. The previous buttons are backed up.".into();
            }
        }
        self.follow_group();
    }

    fn assign(&mut self, action: Record) {
        let slot = self.slot();
        let Some(profile) = self.state.map(|s| s.profile) else {
            return;
        };
        let Some(table) = self.edited.get_mut(&profile) else {
            return;
        };
        if record(table, slot) != action {
            let new = with_button(table, slot, action);
            self.history.push((profile, std::mem::replace(table, new)));
            self.status.clear();
        }
    }

    fn apply(&mut self) {
        let changed = self.changed();
        let broken = changed
            .iter()
            .find(|p| !actions::has_left_click(&self.edited[p]));
        if let Some(p) = broken {
            self.status = format!(
                "Profile {} has no left click. Put it on a button before saving.",
                p + 1
            );
            return;
        }
        self.status.clear();
        self.writing = changed.len();
        for profile in changed {
            self.send(Command::WriteButtons {
                profile,
                old: self.saved[&profile].clone(),
                new: self.edited[&profile].clone(),
            });
        }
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
            macros: macros::Page::open(),
            macro_busy: false,
            commands: None,
            state: None,
            saved: BTreeMap::new(),
            edited: BTreeMap::new(),
            history: Vec::new(),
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
        Subscription::run(|| {
            let (sender, receiver) = futures::channel::mpsc::unbounded();
            link::start(move |update| sender.unbounded_send(update).is_ok());
            receiver
        })
        .map(Message::Mouse)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Mouse(update) => self.mouse(update),
            Message::Page(page) => {
                if page == Page::Macros && self.page != page {
                    self.macros.aim(self.slot());
                }
                self.page = page;
            }
            Message::Macros(message) => {
                let profile = self.state.map_or(0, |s| s.profile);
                let table = self.saved.get(&profile).map(Vec::as_slice);
                let command = match self.macros.update(message, profile, table) {
                    Some(macros::Request::Write { data, button }) => {
                        Command::WriteMacro { data, button }
                    }
                    Some(macros::Request::Read) => Command::ReadMacro,
                    Some(macros::Request::Check(data)) => Command::CheckMacro(data),
                    None => return Task::none(),
                };
                self.macro_busy = true;
                self.send(command);
            }
            Message::Profile(profile) => self.send(Command::Switch(profile)),
            Message::Input(input) => {
                self.input = input;
                self.follow_group();
            }
            Message::Layer(shifted) => {
                self.shifted = shifted;
                self.follow_group();
            }
            Message::Group(group) => self.group = group,
            Message::Assign(action) => self.assign(action),
            Message::Undo => {
                if let Some((profile, table)) = self.history.pop() {
                    self.edited.insert(profile, table);
                    self.status.clear();
                    self.follow_group();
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
                choice(format!("Profile {}", p + 1), on, Message::Profile(p)).into()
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
        let dialog = self.macros.dialog(self.state?.profile)?;
        Some(dialog.map(Message::Macros))
    }

    fn view(&self) -> Element<'_, Message> {
        let pages = [("Buttons", Page::Buttons), ("Macros", Page::Macros)];
        let pages = pages.into_iter().map(|(name, page)| {
            choice(name, page == self.page, Message::Page(page))
                .width(Length::Fill)
                .into()
        });
        let pages = widget::column::with_children(pages.collect::<Vec<_>>())
            .spacing(6)
            .width(Length::Fixed(120.0));
        let content = match self.page {
            Page::Buttons => self.buttons_view(),
            Page::Macros => {
                let profile = self.state.map_or(0, |s| s.profile);
                let table = self.state.and_then(|s| self.saved.get(&s.profile));
                self.macros
                    .view(profile, table.map(Vec::as_slice), self.busy())
                    .map(Message::Macros)
            }
        };
        widget::row::with_children(vec![pages.into(), content])
            .spacing(16)
            .padding([8, 16, 12, 16])
            .into()
    }
}

impl App {
    fn busy(&self) -> bool {
        self.writing > 0 || self.macro_busy
    }

    fn buttons_view(&self) -> Element<'_, Message> {
        let message = match (self.table(), self.state) {
            (Some(table), _) => return self.buttons_page(table),
            (None, _) if !self.status.is_empty() => &self.status,
            _ => "Reading the mouse...",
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
        let status = if self.macro_busy {
            "Working on a macro...".into()
        } else if self.writing > 0 {
            "Saving to the mouse...".into()
        } else if !self.status.is_empty() {
            self.status.clone()
        } else if changed.is_empty() {
            "Everything is saved on the mouse.".into()
        } else {
            let list: Vec<_> = changed.iter().map(|p| (p + 1).to_string()).collect();
            format!(
                "Not on the mouse yet: changes in profile {}.",
                list.join(", ")
            )
        };
        let idle = !self.busy();
        let undo = (idle && !self.history.is_empty()).then_some(Message::Undo);
        let apply = (idle && !changed.is_empty()).then_some(Message::Apply);
        widget::row::with_children(vec![
            text::body(status).width(Length::Fill).into(),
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
