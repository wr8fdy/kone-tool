//! COSMIC panel applet: shows the mouse's active profile and switches it.

use std::sync::LazyLock;
use std::sync::mpsc::Sender;

use cosmic::app::{Core, Task};
use cosmic::iced::core::window;
use cosmic::iced::window::Id;
use cosmic::iced::{Alignment, Length, Rectangle, Subscription};
use cosmic::surface::action::{app_popup, destroy_popup};
use cosmic::widget::{self, autosize, icon, text};
use cosmic::{Element, applet};

use kone_tool::link::{self, Command, State, Update};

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
}

#[derive(Debug, Clone)]
enum Message {
    Mouse(Update),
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

    fn mouse(&mut self, update: Update) {
        match update {
            Update::Started(commands) => self.commands = Some(commands),
            Update::State(state) => {
                self.state = Some(state);
                self.error = None;
            }
            Update::Profile(profile) => match &mut self.state {
                Some(state) => state.profile = profile,
                None => self.send(Command::Refresh),
            },
            Update::Failed(error) => self.error = Some(error),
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
            }
        }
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
            link::start(move |update| sender.unbounded_send(update).is_ok());
            receiver
        })
        .map(Message::Mouse)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Mouse(update) => self.mouse(update),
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
            Message::PopupOpened => self.send(Command::Refresh),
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
        let content: Element<_> = if applet.is_horizontal() {
            widget::row::with_children(vec![mouse.into(), applet.text(number).into()])
                .spacing(4)
                .align_y(Alignment::Center)
                .into()
        } else {
            widget::column::with_children(vec![mouse.into(), applet.text(number).into()])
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
                let label = text::body(format!("Profile {}", profile + 1)).width(Length::Fill);
                let mut row = widget::row::with_capacity(2)
                    .push(label)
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
