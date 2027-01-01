//! The page for the charging dock's lights.

use cosmic::Element;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::color_picker::ColorPickerUpdate;
use cosmic::widget::{self, text};

use kone::app::dock::{Change, Message as Dock, Page};
use kone::dock::{EFFECTS, Lights, PLACES};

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
        let mut parts = widget::column::with_capacity(4)
            .spacing(12)
            .align_x(Alignment::Center);
        if dock.absent {
            let image = widget::icon::from_name("preferences-power-and-battery-symbolic");
            parts = parts
                .push(image.size(48))
                .push(text::title4("The charging dock isn't connected"));
        }
        parts = parts.push(text::body(dock.status()));
        if dock.can_look() {
            parts = parts.push(widget::button::standard("Look again").on_press(Do(Dock::Look)));
        }
        return widget::container(parts).center(Length::Fill).into();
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
            percent(lights.brightness()),
        ),
        slider(
            "Effect speed",
            lights.speed(),
            0..=255,
            slide(Change::Speed),
            Do(Dock::Released),
            percent(lights.speed()),
        ),
    ]
}

fn percent(value: u8) -> String {
    format!("{}%", (u32::from(value) * 100 + 127) / 255)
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
    for pair in PLACES.chunks(2) {
        let pair = pair.iter().map(|&(i, name)| {
            light_button(
                name,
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
