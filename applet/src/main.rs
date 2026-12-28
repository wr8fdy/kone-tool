//! COSMIC panel applet: shows the mouse's active profile and switches it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::sync::mpsc::Sender;

use cosmic::app::{Core, Task};
use cosmic::iced::core::window;
use cosmic::iced::window::Id;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Rectangle, Subscription};
use cosmic::surface::action::{app_popup, destroy_popup};
use cosmic::widget::{self, autosize, icon, text};
use cosmic::{Element, applet};

use kone_tool::link::{self, Block, Command, State, Update};
use kone_tool::names::Names;
use kone_tool::notice::{self, Notice};
use kone_tool::settings::Settings;

static AUTOSIZE_ID: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("kone-applet"));
const ICON: &[u8] = include_bytes!("../data/mouse-symbolic.svg");

fn main() -> cosmic::iced::Result {
    applet::run::<Applet>(())
}

#[derive(Default)]
struct Applet {
    core: Core,
    popup: Option<Id>,
    commands: Option<Sender<Command>>,
    /// `None` while no mouse is connected.
    state: Option<State>,
    error: Option<String>,
    /// The main colour of each profile's lights, once it is read.
    colours: BTreeMap<u8, Option<[u8; 3]>>,
    names: Names,
    /// Profiles whose lights are to be read, and the one that is being read.
    stale: BTreeSet<u8>,
    reading: Option<u8>,
}

#[derive(Debug, Clone)]
enum Message {
    Mouse(Update),
    /// Another program changed something.
    Changed(Notice),
    /// Index from 0.
    Pick(u8),
    PopupOpened,
    OpenSettings,
    PopupClosed(Id),
    Surface(cosmic::surface::Action<Message>),
}

impl Applet {
    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    /// Keeps the names it has if the file can't be read.
    fn read_names(&mut self) {
        if let Ok(names) = Names::default_path().and_then(Names::open) {
            self.names = names;
        }
    }

    /// Reads the lights of this profile, now or after the ones being read.
    fn read_lights(&mut self, profile: u8) {
        self.stale.insert(profile);
        self.read_next();
    }

    /// One at a time and the active one first, however fast profiles change.
    fn read_next(&mut self) {
        let Some(state) = self.state else { return };
        if self.reading.is_some() || self.commands.is_none() {
            return;
        }
        let active = self.stale.take(&state.profile);
        if let Some(profile) = active.or_else(|| self.stale.pop_first()) {
            self.reading = Some(profile);
            self.send(Command::Read(Block::Settings, profile));
        }
    }

    fn mouse(&mut self, update: Update) {
        match update {
            Update::Started(commands) => self.commands = Some(commands),
            Update::State(state) => {
                self.state = Some(state);
                self.error = None;
                // These may have been changed in the settings window.
                self.read_names();
                // The active one again, and any that isn't known yet.
                let wanted = (0..state.enabled)
                    .filter(|p| *p == state.profile || !self.colours.contains_key(p))
                    .filter(|p| self.reading != Some(*p));
                self.stale.extend(wanted);
                self.read_next();
            }
            Update::Profile(profile) => match &mut self.state {
                Some(state) => {
                    state.profile = profile;
                    self.read_lights(profile);
                }
                None => self.send(Command::Refresh),
            },
            Update::Data(Block::Settings, profile, data) => {
                self.reading = None;
                let colour = Settings::new(data).ok().and_then(|s| s.main_colour());
                self.colours.insert(profile, colour);
                self.read_next();
            }
            Update::Failed(error) => {
                // Tried again with the next state, not at once: another
                // program may be using the mouse.
                self.stale.extend(self.reading.take());
                self.error = Some(error);
            }
            // Only asked for by the settings window.
            Update::DpiStage(_)
            | Update::Data(..)
            | Update::Written(..)
            | Update::Progress(_)
            | Update::MacroWritten
            | Update::MacroChecked(_)
            | Update::MacroRead(_) => {}
            Update::Unplugged => {
                self.state = None;
                self.error = None;
                self.reading = None;
                self.stale.clear();
                self.colours.clear();
            }
        }
    }
}

impl Applet {
    fn colour(&self, profile: u8) -> Option<[u8; 3]> {
        self.colours.get(&profile).copied().flatten()
    }
}

impl cosmic::Application for Applet {
    type Executor = cosmic::SingleThreadExecutor;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = "io.github.wr8fdy.KoneApplet";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, (): ()) -> (Self, Task<Message>) {
        let applet = Self {
            core,
            ..Default::default()
        };
        (applet, Task::none())
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::run(|| {
            let (sender, receiver) = futures::channel::mpsc::unbounded();
            let mouse = sender.clone();
            link::start(move |update| mouse.unbounded_send(Message::Mouse(update)).is_ok());
            std::thread::spawn(move || {
                // Without it, changes show up with the next refresh.
                let _ = notice::watch(|n| sender.unbounded_send(Message::Changed(n)).is_ok());
            });
            receiver
        })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Mouse(update) => self.mouse(update),
            Message::Changed(Notice::Names) => self.read_names(),
            Message::Changed(Notice::Settings(profile)) => self.read_lights(profile),
            Message::Pick(profile) => {
                self.send(Command::Switch(profile));
                if let Some(id) = self.popup.take() {
                    return cosmic::task::message(cosmic::Action::Surface(destroy_popup(id)));
                }
            }
            Message::OpenSettings => {
                // Waiting for it on a thread leaves no zombie process behind.
                match std::process::Command::new("kone-settings").spawn() {
                    Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
                    Err(e) => {
                        self.error = Some(format!("Can't open kone-settings: {e}"));
                        return Task::none();
                    }
                }
                if let Some(id) = self.popup.take() {
                    return cosmic::task::message(cosmic::Action::Surface(destroy_popup(id)));
                }
            }
            Message::PopupOpened => {
                self.read_names();
                self.send(Command::Refresh);
            }
            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                }
            }
            Message::Surface(action) => {
                let refresh = if self.popup.is_none() {
                    cosmic::task::message(cosmic::Action::App(Message::PopupOpened))
                } else {
                    Task::none()
                };
                return Task::batch([
                    cosmic::task::message(cosmic::Action::Surface(action)),
                    refresh,
                ]);
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let applet = &self.core.applet;
        let (size, _) = applet.suggested_size(true);
        let (major, minor) = applet.suggested_padding(true);
        let mouse = icon::icon(icon::from_svg_bytes(ICON).symbolic(true)).size(size);
        let number = match &self.state {
            Some(state) => (state.profile + 1).to_string(),
            None => "–".into(),
        };
        let colour = self.state.and_then(|state| self.colour(state.profile));
        let number: Element<_> = match colour {
            Some(rgb) => badge(applet.text(number), rgb).into(),
            None => applet.text(number).into(),
        };
        let content: Element<_> = if applet.is_horizontal() {
            widget::row::with_children(vec![mouse.into(), number])
                .spacing(4)
                .align_y(Alignment::Center)
                .into()
        } else {
            widget::column::with_children(vec![mouse.into(), number])
                .align_x(Alignment::Center)
                .into()
        };
        let padding = if applet.is_horizontal() {
            [minor, major]
        } else {
            [major, minor]
        };
        let popup = self.popup;
        let button = widget::button::custom(content)
            .padding(padding)
            .class(cosmic::theme::Button::AppletIcon)
            .on_press_with_rectangle(move |offset, bounds| {
                Message::Surface(match popup {
                    Some(id) => destroy_popup(id),
                    None => open_popup(Rectangle {
                        x: (bounds.x - offset.x) as i32,
                        y: (bounds.y - offset.y) as i32,
                        width: bounds.width as i32,
                        height: bounds.height as i32,
                    }),
                })
            });
        autosize::autosize(button, AUTOSIZE_ID.clone()).into()
    }

    fn view_window(&self, _id: Id) -> Element<'_, Message> {
        let mut content = widget::column::with_capacity(8).padding([8, 0]);
        if let Some(state) = &self.state {
            let battery = state.battery.map(|b| format!("Battery {b}%"));
            content = content.push(applet::padded_control(
                widget::row::with_children(vec![
                    text::heading("Kone XP Air").width(Length::Fill).into(),
                    text::body(battery.unwrap_or_default()).into(),
                ])
                .align_y(Alignment::Center),
            ));
            for profile in 0..state.enabled {
                let active = profile == state.profile;
                let label = text::body(self.names.label(profile)).width(Length::Fill);
                let mut row = widget::row::with_capacity(3)
                    .push(dot(self.colour(profile)))
                    .push(label)
                    .spacing(8)
                    .align_y(Alignment::Center);
                if active {
                    row = row.push(icon::from_name("object-select-symbolic").size(16));
                }
                content = content.push(
                    applet::menu_button(row)
                        .selected(active)
                        .on_press(Message::Pick(profile)),
                );
            }
        } else if self.error.is_none() {
            content = content.push(applet::padded_control(text::body(
                "No mouse found. Connect the Kone XP Air with its cable; the wireless receiver isn't supported yet.",
            )));
        }
        if let Some(error) = &self.error {
            content = content.push(applet::padded_control(text::body(error.as_str())));
        }
        content = content.push(
            applet::menu_button(text::body("Mouse settings")).on_press(Message::OpenSettings),
        );
        self.core.applet.popup_container(content).into()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(applet::style())
    }
}

fn filled<'a>(
    content: impl Into<Element<'a, Message>>,
    rgb: Option<[u8; 3]>,
    radius: f32,
) -> widget::Container<'a, Message, cosmic::Theme> {
    let background = rgb.map(|[r, g, b]| Background::Color(Color::from_rgb8(r, g, b)));
    let text = rgb.map(readable_on);
    widget::container(content).class(cosmic::theme::Container::custom(move |_| {
        widget::container::Style {
            background,
            text_color: text,
            border: Border {
                radius: radius.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }))
}

/// The number of the profile on the colour of its lights.
fn badge<'a>(
    number: impl Into<Element<'a, Message>>,
    rgb: [u8; 3],
) -> widget::Container<'a, Message, cosmic::Theme> {
    filled(number, Some(rgb), 5.0).padding([0, 6])
}

/// Takes the same place without a colour, so that the names stay in line.
fn dot<'a>(rgb: Option<[u8; 3]>) -> widget::Container<'a, Message, cosmic::Theme> {
    let size = Length::Fixed(12.0);
    filled(widget::Space::new().width(size).height(size), rgb, 6.0)
}

/// Black or white, whichever has more contrast (WCAG 2).
fn readable_on([r, g, b]: [u8; 3]) -> Color {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let light = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    if (light + 0.05) / 0.05 > 1.05 / (light + 0.05) {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

fn open_popup(anchor: Rectangle<i32>) -> cosmic::surface::Action<Message> {
    app_popup::<Applet>(
        |_| Default::default(),
        move |applet: &mut Applet| {
            let id = Id::unique();
            applet.popup = Some(id);
            // The panel has configured the main window before it can be clicked.
            let parent = applet.core.main_window_id().unwrap_or(Id::RESERVED);
            let mut settings = applet
                .core
                .applet
                .get_popup_settings(parent, id, None, None, None);
            settings.positioner.anchor_rect = anchor;
            settings
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_stay_readable() {
        for (rgb, text) in [
            ([0, 0, 255], Color::WHITE),
            ([0x51, 0xff, 0], Color::BLACK),
            ([0xf6, 0xff, 0x39], Color::BLACK),
            ([0x40, 0, 0], Color::WHITE),
        ] {
            assert_eq!(readable_on(rgb), text, "{rgb:?}");
        }
    }

    #[test]
    fn reads_the_active_profile_then_the_others_once() {
        let (commands, receiver) = std::sync::mpsc::channel();
        let mut applet = Applet::default();
        let state = |profile| {
            Update::State(State {
                profile,
                enabled: 3,
                battery: None,
            })
        };
        applet.mouse(Update::Started(commands));
        applet.mouse(state(1));
        applet.mouse(state(1));
        for profile in [1, 0, 2] {
            let asked: Vec<_> = receiver.try_iter().collect();
            assert_eq!(asked, [Command::Read(Block::Settings, profile)]);
            applet.mouse(Update::Data(Block::Settings, profile, Vec::new()));
        }
        assert_eq!(receiver.try_iter().count(), 0);
        // Two quick switches: the last one is read after the first.
        applet.mouse(Update::Profile(1));
        applet.mouse(Update::Profile(2));
        for profile in [1, 2] {
            let asked: Vec<_> = receiver.try_iter().collect();
            assert_eq!(asked, [Command::Read(Block::Settings, profile)]);
            applet.mouse(Update::Data(Block::Settings, profile, Vec::new()));
        }
        applet.mouse(Update::Profile(2));
        applet.mouse(Update::Failed("x".into()));
        assert_eq!(receiver.try_iter().count(), 1);
        applet.mouse(state(2));
        assert_eq!(
            receiver.try_iter().count(),
            1,
            "asked again after a failure"
        );
    }
}
