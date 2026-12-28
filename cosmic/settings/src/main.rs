//! Settings window for the COSMIC desktop. What it does is in `kone::app`; here
//! is how it looks.

mod backup;
mod keys;
mod macros;
mod profile;
mod tuning;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::{Alignment, Length, Size, Subscription};
use cosmic::widget::color_picker::ColorPickerUpdate;
use cosmic::widget::{self, svg, text, text_editor};
use cosmic::{ApplicationExt, Element, executor, theme};

use kone::actions::{self, Group};
use kone::app::drawing::{self, Spot};
use kone::app::tuning::{Change, Message as Tune};
use kone::app::{Message as M, Page, Session, Work};
use kone::decode::record;
use kone::link;

fn main() -> cosmic::iced::Result {
    let settings = Settings::default().size(Size::new(1260.0, 760.0));
    cosmic::app::run::<App>(settings, ())
}

struct App {
    core: Core,
    session: Session,
    picker: tuning::Picker,
    /// Shows the text that `session` holds for the macro.
    editor: text_editor::Content<cosmic::Renderer>,
}

#[derive(Debug, Clone)]
enum Message {
    Do(M),
    PickLight(Option<usize>),
    Picker(ColorPickerUpdate),
    Type(text_editor::Action),
}
use Message::Do;

impl From<tuning::Message> for Message {
    fn from(message: tuning::Message) -> Self {
        match message {
            tuning::Message::Do(message) => Do(M::Tuning(message)),
            tuning::Message::PickLight(light) => Self::PickLight(light),
            tuning::Message::Picker(update) => Self::Picker(update),
        }
    }
}

impl App {
    fn tune(&mut self, message: Tune) {
        self.session.update(M::Tuning(message));
    }

    /// Brings the widgets with a state of their own in line with the session.
    fn follow(&mut self) {
        if let Some(Ok(tuning)) = self.session.tuning() {
            self.picker.follow(&tuning);
        }
        let script = self.session.macros.script.as_ref();
        let text = script.map_or("", |s| s.text.as_str());
        // The editor may end the last line by itself.
        if self.editor.text().trim_end() != text.trim_end() {
            self.editor = text_editor::Content::with_text(text);
        }
        // Tab and Escape are for the macro while one is recorded.
        let recording = self.session.macros.recording();
        self.core.set_keyboard_nav(!recording);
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
            session: Session::open(),
            picker: tuning::Picker::new(None, [0; 3]),
            editor: text_editor::Content::new(),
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
        .map(|update| Do(M::Mouse(update)));
        if !self.session.macros.recording() {
            return mouse;
        }
        let keys = cosmic::iced::event::listen_with(macros::listen).map(|m| Do(M::Macros(m)));
        Subscription::batch([mouse, keys])
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let mut task = Task::none();
        match message {
            Do(message) => self.session.update(message),
            Message::PickLight(light) => {
                self.tune(Tune::Released);
                self.picker.light = light;
            }
            Message::Picker(update) => {
                let finished = matches!(update, ColorPickerUpdate::ActionFinished);
                let (picking, colour) = self.picker.update(update);
                task = picking;
                if let Some(rgb) = colour {
                    self.tune(Tune::Slide(Change::Light(self.picker.light, rgb)));
                }
                if finished {
                    self.tune(Tune::Released);
                }
            }
            Message::Type(action) => {
                let edit = action.is_edit();
                self.editor.perform(action);
                if edit {
                    let text = kone::app::macros::Message::Type(self.editor.text());
                    self.session.update(M::Macros(text));
                }
            }
        }
        self.follow();
        task
    }

    fn header_center(&self) -> Vec<Element<'_, Message>> {
        let Some(state) = self.session.state else {
            return Vec::new();
        };
        (0..state.enabled)
            .map(|p| {
                let on = p == state.profile;
                choice(self.session.profile.names.label(p), on, Do(M::Profile(p))).into()
            })
            .collect()
    }

    fn header_end(&self) -> Vec<Element<'_, Message>> {
        let battery = self.session.state.and_then(|s| s.battery);
        battery
            .map(|b| text::body(format!("Battery {b}%")).into())
            .into_iter()
            .collect()
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        let dialog = self.session.dialog()?;
        let action = widget::button::destructive(dialog.action).on_press(Do(dialog.confirm));
        let cancel = widget::button::standard("Cancel").on_press(Do(dialog.cancel));
        Some(
            widget::dialog()
                .title(dialog.title)
                .body(dialog.body)
                .primary_action(action)
                .secondary_action(cancel)
                .into(),
        )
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
            choice(name, page == self.session.page, Do(M::Page(page)))
                .width(Length::Fill)
                .into()
        });
        let pages = widget::column::with_children(pages.collect::<Vec<_>>())
            .spacing(6)
            .width(Length::Fixed(120.0));
        let content = match self.session.page {
            Page::Profile => match self.session.state {
                Some(state) => profile::view(
                    &self.session.profile,
                    state.profile,
                    state.enabled,
                    self.session.copy_blocked(),
                    self.session.work(),
                )
                .map(|m| Do(M::Copy(m))),
                None => self.waiting(None),
            },
            Page::Buttons => self.buttons_view(),
            Page::Macros => {
                let view = macros::View {
                    page: &self.session.macros,
                    editor: &self.editor,
                };
                let profile = self.session.state.map_or(0, |s| s.profile);
                view.view(profile, self.session.saved_table(), self.session.work())
            }
            Page::Sensor | Page::Lights => self.tuning_view(),
            Page::Backup => backup::view(
                &self.session.backup,
                self.session.state.is_some(),
                self.session.restore_blocked(),
                self.session.work(),
            )
            .map(|m| Do(M::Backup(m))),
        };
        widget::row::with_children(vec![pages.into(), content])
            .spacing(16)
            .padding([8, 16, 12, 16])
            .into()
    }
}

impl App {
    fn buttons_view(&self) -> Element<'_, Message> {
        match self.session.table() {
            Some(table) => self.buttons_page(table),
            None => self.waiting(None),
        }
    }

    fn tuning_view(&self) -> Element<'_, Message> {
        let tuning = match self.session.tuning() {
            Some(Ok(tuning)) => tuning,
            Some(Err(e)) => {
                return self.waiting(Some(format!("Can't show these settings: {e:#}.")));
            }
            None => return self.waiting(None),
        };
        let lift_off = self.session.lift_off();
        let content = match self.session.page {
            Page::Lights => tuning::lights(&tuning, &self.picker),
            _ => tuning::sensor(&tuning, lift_off),
        };
        widget::column::with_children(vec![content.map(Message::from), self.save_bar()])
            .spacing(12)
            .into()
    }

    /// Fills a page that has nothing to show yet.
    fn waiting(&self, problem: Option<String>) -> Element<'_, Message> {
        let message = match problem {
            Some(problem) => problem,
            None if !self.session.status.is_empty() => self.session.status.clone(),
            None => "Reading the mouse...".into(),
        };
        widget::container(text::body(message))
            .center(Length::Fill)
            .into()
    }

    fn buttons_page<'a>(&'a self, table: &'a [u8]) -> Element<'a, Message> {
        let layers = widget::row::with_children(vec![
            text::title3("Buttons").width(Length::Fill).into(),
            choice("Normal", !self.session.shifted, Do(M::Layer(false))).into(),
            choice("Easy-Shift held", self.session.shifted, Do(M::Layer(true))).into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let picture = drawing::svg(self.session.input, &accent()).into_bytes();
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
        let base = self.session.slot() - self.session.input;
        let profile = self.session.state.map_or(0, |s| s.profile);
        let labels = spots.iter().map(|s| {
            let slot = base + s.slot;
            let action = self
                .session
                .macros
                .describe(profile, slot, record(table, slot));
            let content = widget::column::with_children(vec![
                text::caption(s.name).into(),
                text::body(action).into(),
            ]);
            widget::button::custom(content)
                .class(class(s.slot == self.session.input))
                .padding([6, 12])
                .width(Length::Fixed(190.0))
                .height(Length::Fixed(drawing::LABEL_HEIGHT))
                .on_press(Do(M::Input(s.slot)))
                .into()
        });
        widget::column::with_children(labels.collect::<Vec<_>>())
            .spacing(drawing::LABEL_GAP)
            .into()
    }

    fn choices<'a>(&'a self, table: &[u8]) -> Element<'a, Message> {
        let now = record(table, self.session.slot());
        let profile = self.session.state.map_or(0, |s| s.profile);
        let name_now = self
            .session
            .macros
            .describe(profile, self.session.slot(), now);
        let name = drawing::LEFT
            .iter()
            .chain(&drawing::RIGHT)
            .find(|s| s.slot == self.session.input)
            .map_or("", |s| s.name);
        let layer = if self.session.shifted {
            "With Easy-Shift held"
        } else {
            "Now"
        };
        let mut groups = widget::column::with_capacity(2).spacing(6);
        for part in Group::ALL.chunks(3) {
            let buttons = part
                .iter()
                .map(|&g| choice(g.name(), g == self.session.group, Do(M::Group(g))).into());
            groups =
                groups.push(widget::row::with_children(buttons.collect::<Vec<_>>()).spacing(6));
        }
        let mut list = widget::column::with_capacity(16)
            .spacing(6)
            // Keeps the scrollbar off the buttons.
            .padding([0, 14, 0, 0]);
        for pair in self.session.group.choices().chunks(2) {
            let mut row = widget::row::with_capacity(2).spacing(6);
            for &action in pair {
                let button = choice(
                    actions::describe(action),
                    action == now,
                    Do(M::Assign(action)),
                );
                row = row.push(button.width(Length::Fill));
            }
            list = list.push(row);
        }
        if self.session.group == Group::Macro {
            list = list.push(text::body(
                "Runs the macro stored for this button. The macros page puts another macro on it, also one that runs once per press.",
            ));
            list = list
                .push(widget::button::standard("Open macros").on_press(Do(M::Page(Page::Macros))));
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
        let undo = self.session.can_undo().then_some(Do(M::Undo));
        let apply = self.session.can_apply().then_some(Do(M::Apply));
        widget::row::with_children(vec![
            state(self.session.work(), self.session.save_status()),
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
    let bar = work
        .part()
        .map_or_else(widget::indeterminate_linear, widget::determinate_linear);
    widget::row::with_children(vec![
        text::body(work.text()).width(Length::Fixed(190.0)).into(),
        bar.width(Length::Fixed(220.0)).into(),
        text::caption("Don't unplug the mouse.")
            .width(Length::Fill)
            .into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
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
    use kone::app::macros::{Message as Macro, Mode, Page as Macros, Place};
    use kone::library::{Backups, Library};
    use kone::link::{Block, State, Update};

    fn send(app: &mut App, message: Message) {
        let _ = cosmic::Application::update(app, message);
    }

    fn app() -> App {
        let (app, _) = <App as cosmic::Application>::init(Core::default(), ());
        app
    }

    #[test]
    fn the_text_editor_and_the_macro_stay_in_step() {
        let dir = std::env::temp_dir().join(format!("kone-editor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let backups = Backups::new(dir.join("backups"));
        let library = Library::open(dir.join("macros"), backups.clone()).unwrap();
        let mut app = app();
        app.session.macros = Macros::new(Some(library), None, Some(backups), String::new());
        let own = |m| Do(M::Macros(m));
        for m in [Macro::Place(Place::Pc), Macro::New, Macro::Mode(Mode::Text)] {
            send(&mut app, own(m));
        }
        assert_eq!(app.editor.text().trim(), "1 every 1000 ms");

        send(&mut app, Message::Type(text_editor::Action::SelectAll));
        let text = std::sync::Arc::new("tap Q 50\nwiat 1".to_string());
        let paste = text_editor::Action::Edit(text_editor::Edit::Paste(text));
        send(&mut app, Message::Type(paste));
        assert_eq!(app.editor.text().trim(), "tap Q 50\nwiat 1");
        assert!(app.session.macros.text_error().unwrap().contains("line 2"));

        send(&mut app, own(Macro::Revert));
        assert_eq!(app.editor.text().trim(), "1 every 1000 ms");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_picker_colours_one_light_or_all() {
        let mut app = app();
        let hex = "064e0400001f0190012003b0044006800c90012003b0044006800c0000030106ff05ff0001ff00ff0002fff6ff3903fff6ff3904fff6ff3905fff6ff3906fff6ff3907000000000164f6ff39871b";
        let real = (0..hex.len()).step_by(2);
        let real = real.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
        let state = State {
            profile: 4,
            enabled: 5,
            battery: None,
        };
        send(&mut app, Do(M::Mouse(Update::State(state))));
        let data = Update::Data(Block::Settings, 4, real.collect());
        send(&mut app, Do(M::Mouse(data)));
        let input = |s: &str| Message::Picker(ColorPickerUpdate::Input(s.into()));
        send(&mut app, input("#010203"));
        send(&mut app, Message::PickLight(Some(2)));
        send(&mut app, input("#ff0000"));
        let s = app.session.tuning().unwrap().unwrap();
        assert_eq!((s.light(1), s.light(2)), ([1, 2, 3], [255, 0, 0]));
        // Each light was one step.
        send(&mut app, Do(M::Undo));
        let s = app.session.tuning().unwrap().unwrap();
        assert_eq!((s.light(1), s.light(2)), ([1, 2, 3], [1, 2, 3]));
    }
}
