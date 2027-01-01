//! COSMIC panel applet: shows the mouse's active profile and switches it. What
//! it knows is in `kone::app::panel`; here is how it looks.

use std::sync::LazyLock;

use cosmic::app::{Core, Task};
use cosmic::iced::core::window;
use cosmic::iced::window::Id;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Rectangle, Subscription};
use cosmic::surface::action::{app_popup, destroy_popup};
use cosmic::widget::{self, autosize, icon, text};
use cosmic::{Element, applet};

use kone::app::panel::{self, Event, Panel, readable_on};
use kone::hid::Model;
use kone::link::Command;

static AUTOSIZE_ID: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("kone-applet"));
const ICON: &[u8] = include_bytes!("../data/mouse-symbolic.svg");

fn main() -> cosmic::iced::Result {
    applet::run::<Applet>(())
}

#[derive(Default)]
struct Applet {
    core: Core,
    popup: Option<Id>,
    panel: Panel,
}

#[derive(Debug, Clone)]
enum Message {
    Panel(Event),
    /// Show this mouse.
    Mouse(Model),
    /// Index from 0.
    Pick(u8),
    PopupOpened,
    OpenSettings,
    PopupClosed(Id),
    Surface(cosmic::surface::Action<Message>),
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
            panel::start(move |event| sender.unbounded_send(event).is_ok());
            receiver
        })
        .map(Message::Panel)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Panel(event) => self.panel.handle(event),
            Message::Mouse(model) => self.panel.choose(model),
            Message::Pick(profile) => {
                self.panel.send(Command::Switch(profile));
                if let Some(id) = self.popup.take() {
                    return cosmic::task::message(cosmic::Action::Surface(destroy_popup(id)));
                }
            }
            Message::OpenSettings => {
                // Waiting for it on a thread leaves no zombie process behind.
                match std::process::Command::new("kone-settings").spawn() {
                    Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
                    Err(e) => {
                        self.panel.error = Some(format!("Can't open kone-settings: {e}"));
                        return Task::none();
                    }
                }
                if let Some(id) = self.popup.take() {
                    return cosmic::task::message(cosmic::Action::Surface(destroy_popup(id)));
                }
            }
            Message::PopupOpened => self.panel.refresh(),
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
        let number = match &self.panel.state {
            Some(state) => (state.profile + 1).to_string(),
            None => "–".into(),
        };
        let colour = self
            .panel
            .state
            .and_then(|state| self.panel.colour(state.profile));
        let number: Element<_> = match colour {
            Some(rgb) => badge(applet.text(number), rgb).into(),
            None => applet.text(number).into(),
        };
        let mut parts = vec![mouse.into(), number];
        if let Some(battery) = self.panel.state.and_then(|state| state.battery) {
            parts.push(applet.text(format!("{battery}%")).into());
        }
        let content: Element<_> = if applet.is_horizontal() {
            widget::row::with_children(parts)
                .spacing(4)
                .align_y(Alignment::Center)
                .into()
        } else {
            widget::column::with_children(parts)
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
        // Without a choice to make, the heading below names the mouse.
        let several = self.panel.connected.len() > 1;
        if several {
            for &model in &self.panel.connected {
                let shown = model == self.panel.model();
                let mut row = widget::row::with_capacity(2)
                    .push(text::body(model.name()).width(Length::Fill))
                    .align_y(Alignment::Center);
                if shown {
                    row = row.push(icon::from_name("object-select-symbolic").size(16));
                }
                content = content.push(
                    applet::menu_button(row)
                        .selected(shown)
                        .on_press(Message::Mouse(model)),
                );
            }
            content = content.push(applet::padded_control(
                widget::divider::horizontal::default(),
            ));
        }
        if let Some(state) = &self.panel.state {
            let battery = state.battery.map(|b| format!("Battery {b}%"));
            content = content.push(applet::padded_control(
                widget::row::with_children(vec![
                    text::heading(self.panel.model().name())
                        .width(Length::Fill)
                        .into(),
                    text::body(battery.unwrap_or_default()).into(),
                ])
                .align_y(Alignment::Center),
            ));
            for profile in 0..state.enabled {
                let active = profile == state.profile;
                let label = text::body(self.panel.names.label(profile)).width(Length::Fill);
                let mut row = widget::row::with_capacity(3)
                    .push(dot(self.panel.colour(profile)))
                    .push(label)
                    .spacing(8)
                    .align_y(Alignment::Center);
                if active {
                    row = row.push(icon::from_name("object-select-symbolic").size(16));
                }
                content = content.push(
                    applet::menu_button(row)
                        .selected(active)
                        .on_press_maybe(self.panel.can_switch().then_some(Message::Pick(profile))),
                );
            }
        } else if self.panel.error.is_none() {
            content = content.push(applet::padded_control(text::body(kone::app::NO_MOUSE)));
        }
        if let Some(error) = &self.panel.error {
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
    let text = rgb
        .map(readable_on)
        .map(|[r, g, b]| Color::from_rgb8(r, g, b));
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
