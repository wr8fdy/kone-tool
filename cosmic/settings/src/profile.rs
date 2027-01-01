//! How the profile page looks.

use cosmic::Element;
use cosmic::iced::Length;
use cosmic::widget::{self, text};

use crate::{choice, group, state};
use kone::app::Work;
use kone::app::profile::{Message, Page, Part};
use kone::hid::Model;

/// `blocked` says why nothing can be copied now.
pub fn view<'a>(
    model: Model,
    page: &'a Page,
    shown: u8,
    enabled: u8,
    blocked: Option<&'static str>,
    work: Option<Work>,
) -> Element<'a, Message> {
    let name = widget::text_input("Browser, a game...", page.names.get(shown))
        .on_input(Message::Name)
        .width(Length::Fixed(300.0));
    let name = widget::column::with_children(vec![
        name.into(),
        text::caption("Shown here and in the panel. It is kept on this PC, because the mouse has no place for it.").into(),
    ])
    .spacing(8);

    let to = page.to(shown, enabled);
    let others = (0..enabled)
        .filter(|p| *p != shown)
        .map(|p| choice(page.names.label(p), Some(p) == to, Message::To(p)).into());
    let buttons = match model {
        Model::Air => "Buttons and macros",
        Model::Ultra => "Buttons",
    };
    let parts = [
        (buttons, page.parts.buttons, Part::Buttons),
        ("Sensor", page.parts.sensor, Part::Sensor),
        ("Lights", page.parts.lights, Part::Lights),
    ];
    let parts = parts.map(|(name, on, part)| {
        widget::checkbox(on)
            .label(name)
            .on_toggle(move |_| Message::Toggle(part))
            .into()
    });
    let any = page.parts.buttons || page.parts.sensor || page.parts.lights;
    let ready = any && to.is_some() && blocked.is_none() && work.is_none();
    let copy = widget::column::with_children(vec![
        text::body("To").into(),
        widget::flex_row(others.collect::<Vec<_>>())
            .spacing(8)
            .into(),
        text::body("What").into(),
        widget::row::with_children(parts).spacing(24).into(),
        widget::button::suggested("Copy...")
            .on_press_maybe(ready.then_some(Message::Copy))
            .into(),
    ])
    .spacing(12);

    let status = match blocked {
        Some(why) if page.status.is_empty() => why,
        _ => &page.status,
    };
    let content = widget::column::with_children(vec![
        group("Name", "", [], name.into()),
        group("Copy to another profile", "", [], copy.into()),
    ])
    .spacing(12);
    widget::column::with_children(vec![
        text::title3(page.names.label(shown)).into(),
        widget::scrollable(content).height(Length::Fill).into(),
        state(work, status),
    ])
    .spacing(12)
    .into()
}
