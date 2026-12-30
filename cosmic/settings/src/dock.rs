//! The page for the charging dock's lights.

use cosmic::Element;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::color_picker::ColorPickerUpdate;
use cosmic::widget::{self, text};

use kone::app::dock::{Change, Message as Dock, Page};
use kone::dock::{EFFECTS, LIGHTS, Lights};

use crate::tuning::{Picker, effects, light_button, panes, section, slider};
use crate::{choice, state};
use kone::app::Work;

#[derive(Debug, Clone)]
pub enum Message {
    Do(Dock),
    PickLight(Option<usize>),
    Picker(ColorPickerUpdate),
}
use Message::Do;

pub fn view<'a>(dock: &'a Page, picker: &'a Picker) -> Element<'a, Message> {
    let Some(lights) = dock.lights() else {
        return widget::container(text::body(dock.status()))
            .center(Length::Fill)
            .into();
    };
    let left_and_right = panes(move || (light_effects(lights), light_colours(lights, picker)));
    let work = dock.writing.then_some(Work {
        label: "Saving to the dock",
        progress: None,
    });
    let undo = dock.can_undo().then_some(Do(Dock::Undo));
    let apply = dock.can_apply().then_some(Do(Dock::Apply));
    let bar = widget::row::with_children(vec![
        state(work, dock.status()),
        widget::button::standard("Undo").on_press_maybe(undo).into(),
        widget::button::suggested("Apply to dock")
            .on_press_maybe(apply)
            .into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);
    widget::column::with_children(vec![left_and_right, bar.into()])
        .spacing(12)
        .into()
}

fn light_effects<'a>(lights: &Lights) -> Vec<Element<'a, Message>> {
    let slide = |change: fn(u8) -> Change| move |v| Do(Dock::Slide(change(v)));
    let brightness = u32::from(lights.brightness());
    vec![
        text::title3("Dock lights").into(),
        section(
            "Effect",
            "AIMO and Colour wave choose colours by themselves. The dock has the same lights for all profiles.",
            effects(&EFFECTS, lights.effect(), |e| {
                Do(Dock::Set(Change::Effect(e)))
            }),
        ),
        slider(
            "Brightness",
            lights.brightness(),
            0..=255,
            slide(Change::Brightness),
            Do(Dock::Released),
            format!("{}%", (brightness * 100 + 127) / 255),
        ),
        slider(
            "Effect speed",
            lights.speed(),
            0..=255,
            slide(Change::Speed),
            Do(Dock::Released),
            lights.speed().to_string(),
        ),
    ]
}

fn light_colours<'a>(lights: &Lights, picker: &'a Picker) -> Vec<Element<'a, Message>> {
    let mut swatches = widget::column::with_capacity(3).spacing(6).push(
        choice(
            "All lights",
            picker.light.is_none(),
            Message::PickLight(None),
        )
        .width(Length::Fill),
    );
    let all: Vec<_> = (0..LIGHTS).collect();
    for pair in all.chunks(2) {
        let pair = pair.iter().map(|&i| {
            light_button(
                format!("Light {}", i + 1),
                lights.light(i),
                picker.light == Some(i),
                Message::PickLight(Some(i)),
            )
        });
        swatches = swatches.push(widget::row::with_children(pair.collect::<Vec<_>>()).spacing(6));
    }
    vec![
        text::title4("Colours").into(),
        swatches.into(),
        picker.view(Message::Picker),
    ]
}
