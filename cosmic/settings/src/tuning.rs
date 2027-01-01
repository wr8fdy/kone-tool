//! The sensor page and the lights page.

use cosmic::cosmic_theme::palette;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget::color_picker::{ColorPickerModel, ColorPickerUpdate};
use cosmic::widget::{self, text};
use cosmic::{Apply, Element, Task, theme};

use kone::settings::{
    DPI_MIN, DPI_STEP, IDLE_EFFECTS, MAX_IDLE_MINUTES, RATES, STAGES, STAY_ON, Settings,
};

use crate::choice;
use kone::app::tuning::{Change, Message as Tune, dpi_at, position};
use kone::hid::Model;

const LABEL: f32 = 130.0;
/// Width of the colours.
const COLOURS: f32 = 302.0;

#[derive(Debug, Clone)]
pub enum Message {
    Do(Tune),
    PickLight(Option<usize>),
    Picker(ColorPickerUpdate),
}

use Message::Do;

/// The colour picker, and which light it changes.
pub struct Picker {
    pub light: Option<usize>,
    colour: [u8; 3],
    model: ColorPickerModel,
}

impl Picker {
    pub fn new(light: Option<usize>, colour: [u8; 3]) -> Self {
        let [r, g, b] = colour;
        let start = Some(Color::from_rgb8(r, g, b));
        Self {
            light,
            colour,
            model: ColorPickerModel::new("Hex", "RGB", None, start),
        }
    }

    /// Shows the colour that the settings hold now.
    pub fn follow(&mut self, s: &Settings) {
        // Another effect can show fewer lights.
        self.light = self
            .light
            .filter(|light| s.lights().iter().any(|(i, _)| i == light));
        self.show(s.light(self.light.unwrap_or(s.lights()[0].0)));
    }

    pub fn show(&mut self, colour: [u8; 3]) {
        // The picker's own hue is lost in greys, so it isn't reset for nothing.
        if colour != self.colour {
            *self = Self::new(self.light, colour);
        }
    }

    pub fn view<'a, M: Clone + 'static>(
        &'a self,
        message: fn(ColorPickerUpdate) -> M,
    ) -> Element<'a, M> {
        self.model
            .builder(message)
            .width(Length::Fixed(270.0))
            .height(Length::Fixed(170.0))
            .build("Recent colours", "Copy", "Copied")
            .into()
    }

    /// The new colour, if the update chose one.
    pub fn update<M: 'static>(&mut self, update: ColorPickerUpdate) -> (Task<M>, Option<[u8; 3]>) {
        let typed = match &update {
            ColorPickerUpdate::ActiveColor(hsv) => {
                let rgb: palette::Srgb = palette::FromColor::from_color(*hsv);
                Some(rgb8(Color::from(rgb)))
            }
            ColorPickerUpdate::Input(s) => parse_hex(s),
            _ => None,
        };
        let finished = matches!(update, ColorPickerUpdate::ActionFinished);
        let task = self.model.update(update);
        let applied = || self.model.get_applied_color().map(rgb8);
        let colour = if finished { applied() } else { typed };
        if let Some(colour) = colour {
            self.colour = colour;
        }
        (task, colour)
    }
}

fn rgb8(colour: Color) -> [u8; 3] {
    let [r, g, b, _] = colour.into_rgba8();
    [r, g, b]
}

fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let digits = s.trim().strip_prefix('#')?;
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

/// `lift_off` is missing until it has been read.
pub fn sensor<'a>(s: &Settings, lift_off: Option<u8>) -> Element<'a, Message> {
    let mut stages = widget::column::with_capacity(STAGES).spacing(8);
    let max = s.dpi_max();
    let on_count = (0..STAGES).filter(|&i| s.enabled(i)).count();
    for i in 0..STAGES {
        let (dpi, on) = (s.dpi(i), s.enabled(i));
        let step = |name, to| {
            let message = (to != dpi).then_some(Do(Tune::Set(Change::Dpi(i, to))));
            widget::button::standard(name).on_press_maybe(message)
        };
        let toggle =
            (on_count > 1 || !on).then_some(move |on| Do(Tune::Set(Change::Enable(i, on))));
        stages = stages.push(
            widget::row::with_children(vec![
                choice(
                    format!("Stage {}", i + 1),
                    i == s.stage(),
                    Do(Tune::Set(Change::Stage(i))),
                )
                .into(),
                widget::slider(0.0_f32..=1.0, position(dpi, max), move |p| {
                    Do(Tune::Slide(Change::Dpi(i, dpi_at(p, max))))
                })
                .step(0.002_f32)
                .on_release(Do(Tune::Released))
                .into(),
                step("\u{2212}", dpi.saturating_sub(DPI_STEP).max(DPI_MIN)).into(),
                text::body(format!("{dpi} DPI"))
                    .width(Length::Fixed(80.0))
                    .align_x(Alignment::Center)
                    .into(),
                step("+", (dpi + DPI_STEP).min(max)).into(),
                widget::toggler(on).on_toggle_maybe(toggle).into(),
            ])
            .spacing(12)
            .align_y(Alignment::Center),
        );
    }
    let rates = RATES.iter().enumerate().map(|(i, rate)| {
        let message = Do(Tune::Set(Change::Rate(i)));
        choice(format!("{rate} Hz"), i == s.rate(), message).into()
    });
    let mut heights: Vec<Element<_>> = [("1 mm", 0), ("2 mm", 1)]
        .into_iter()
        .map(|(name, h)| choice(name, lift_off == Some(h), Do(Tune::LiftOff(h))).into())
        .collect();
    if lift_off == Some(2) {
        heights.push(
            text::body("Now calibrated to your surface. Choosing a height replaces that.").into(),
        );
    }
    let air = s.model() == Model::Air;
    let mut parts = vec![
        text::title3("Sensor").into(),
        section(
            "DPI stages",
            "The highlighted stage is in use. The DPI buttons skip stages that are off.",
            stages,
        ),
        section(
            "Polling rate",
            if air {
                "How often the mouse reports its position. A higher rate uses more battery."
            } else {
                "How often the mouse reports its position."
            },
            widget::row::with_children(rates.collect::<Vec<_>>()).spacing(6),
        ),
    ];
    // It isn't known yet whether and where the Ultra has these.
    if air {
        parts.push(section(
            "Angle snapping",
            "Straightens your movements. Usually off for games.",
            widget::toggler(s.angle_snapping())
                .on_toggle(|on| Do(Tune::Set(Change::AngleSnapping(on)))),
        ));
        parts.push(section(
            "Lift-off distance",
            "How far you can lift the mouse before it stops tracking. The same for all profiles.",
            widget::row::with_children(heights)
                .spacing(6)
                .align_y(Alignment::Center),
        ));
    }
    page(parts)
}

pub fn lights<'a>(s: &Settings, picker: &'a Picker) -> Element<'a, Message> {
    let s = s.clone();
    panes(move || (light_effects(&s), light_colours(&s, picker)))
}

fn light_effects<'a>(s: &Settings) -> Vec<Element<'a, Message>> {
    let slide = |change: fn(u8) -> Change| move |v| Do(Tune::Slide(change(v)));
    let effect = s.effect();
    let brightness = u32::from(s.brightness());
    let air = s.model() == Model::Air;
    let mut parts = vec![
        text::title3("Lights").into(),
        section(
            "Effect",
            if air {
                "AIMO, Colour wave and Battery level choose colours by themselves."
            } else {
                "Only AIMO and Colour wave show more than one colour."
            },
            effects(s.effects(), effect, |e| Do(Tune::Set(Change::Effect(e)))),
        ),
        slider(
            "Brightness",
            s.brightness(),
            0..=255,
            slide(Change::Brightness),
            Do(Tune::Released),
            format!("{}%", (brightness * 100 + 127) / 255),
        ),
        slider(
            "Effect speed",
            s.speed(),
            1..=s.max_speed(),
            slide(Change::Speed),
            Do(Tune::Released),
            format!("{} of {}", s.speed(), s.max_speed()),
        ),
    ];
    if !air {
        return parts;
    }
    parts.push(section(
        "When the mouse isn't used",
        "Turning the lights off saves battery.",
        effects(&IDLE_EFFECTS, s.idle_effect(), |e| {
            Do(Tune::Set(Change::IdleEffect(e)))
        }),
    ));
    if s.idle_effect() != STAY_ON {
        parts.push(slider(
            "After",
            s.idle_minutes(),
            1..=MAX_IDLE_MINUTES,
            slide(Change::IdleMinutes),
            Do(Tune::Released),
            format!("{} min", s.idle_minutes()),
        ));
    }
    parts
}

fn light_colours<'a>(s: &Settings, picker: &'a Picker) -> Vec<Element<'a, Message>> {
    if s.lights().len() == 1 {
        return vec![
            text::title4("Colour").into(),
            text::caption("This effect uses one colour for the whole mouse.").into(),
            picker.view(Message::Picker),
        ];
    }
    let (all, hint) = match s.model() {
        Model::Air => ("All lights", "Neighbouring lights blend where they meet."),
        Model::Ultra => ("All colours", "The other effects only use colour 1."),
    };
    let mut swatches = widget::column::with_capacity(3)
        .spacing(6)
        .push(choice(all, picker.light.is_none(), Message::PickLight(None)).width(Length::Fill));
    // The wheel has a row of its own, so that the others are where they are
    // on the mouse.
    let (wheel, body) = s.lights().split_at(1);
    for pair in std::iter::once(wheel).chain(body.chunks(2)) {
        let pair = pair.iter().map(|&(i, name)| {
            light_button(
                name,
                s.light(i),
                picker.light == Some(i),
                Message::PickLight(Some(i)),
            )
        });
        swatches = swatches.push(widget::row::with_children(pair.collect::<Vec<_>>()).spacing(6));
    }
    vec![
        text::title4("Colours").into(),
        text::caption(hint).into(),
        swatches.into(),
        picker.view(Message::Picker),
    ]
}

/// The settings with the colours next to them, or below without the room.
pub fn panes<'a, M: 'static>(
    parts: impl Fn() -> (Vec<Element<'a, M>>, Vec<Element<'a, M>>) + 'a,
) -> Element<'a, M> {
    widget::responsive(move |size| {
        let (mut left, right) = parts();
        let right = widget::column::with_children(right).spacing(12);
        if size.width < 760.0 {
            left.push(right.width(Length::Fixed(COLOURS)).into());
            return page(left);
        }
        let right = right
            // Keeps the scrollbar off the buttons.
            .padding([0, 14, 0, 0])
            .apply(widget::scrollable)
            .width(Length::Fixed(COLOURS + 14.0))
            .height(Length::Fill);
        widget::row::with_children(vec![page(left), right.into()])
            .spacing(24)
            .into()
    })
    .into()
}

/// Picks one light, and shows its colour.
pub fn light_button<'a, M: Clone + 'static>(
    name: impl Into<std::borrow::Cow<'a, str>> + 'a,
    rgb: [u8; 3],
    on: bool,
    message: M,
) -> Element<'a, M> {
    let content = widget::row::with_children(vec![swatch(rgb), text::body(name).into()])
        .spacing(8)
        .align_y(Alignment::Center);
    widget::button::custom(content)
        .class(crate::class(on))
        .padding([6, 12])
        .width(Length::Fill)
        .on_press(message)
        .into()
}

pub fn page<M: 'static>(parts: Vec<Element<'_, M>>) -> Element<'_, M> {
    widget::column::with_children(parts)
        .spacing(22)
        .padding([0, 14, 0, 0])
        .max_width(760)
        .apply(widget::scrollable)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

pub fn section<'a, M: 'static>(
    title: &'a str,
    hint: &'a str,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    widget::column::with_children(vec![
        text::heading(title).into(),
        text::caption(hint).into(),
        content.into(),
    ])
    .spacing(6)
    .into()
}

pub fn effects<'a, M: Clone + 'static>(
    all: &[(u8, &'static str)],
    now: u8,
    message: impl Fn(u8) -> M,
) -> Element<'a, M> {
    let mut rows = widget::column::with_capacity(2).spacing(6);
    for part in all.chunks(4) {
        let part = part
            .iter()
            .map(|&(value, name)| choice(name, value == now, message(value)).into());
        rows = rows.push(widget::row::with_children(part.collect::<Vec<_>>()).spacing(6));
    }
    rows.into()
}

pub fn slider<'a, M: Clone + 'static>(
    name: &'a str,
    value: u8,
    range: std::ops::RangeInclusive<u8>,
    message: impl Fn(u8) -> M + 'a,
    released: M,
    shown: String,
) -> Element<'a, M> {
    widget::row::with_children(vec![
        text::heading(name).width(Length::Fixed(LABEL)).into(),
        widget::slider(range, value, message)
            .on_release(released)
            .into(),
        text::body(shown).width(Length::Fixed(60.0)).into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn swatch<'a, M: 'static>([r, g, b]: [u8; 3]) -> Element<'a, M> {
    let style = move |theme: &cosmic::Theme| widget::container::Style {
        background: Some(Background::Color(Color::from_rgb8(r, g, b))),
        border: Border {
            radius: 8.0.into(),
            width: 1.0,
            color: theme.cosmic().palette.neutral_6.into(),
        },
        ..Default::default()
    };
    widget::container(text::body(""))
        .width(Length::Fixed(16.0))
        .height(Length::Fixed(16.0))
        .class(theme::Container::custom(style))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_typed_colours() {
        assert_eq!(parse_hex("#0aFf10"), Some([0x0a, 0xff, 0x10]));
        for bad in ["0aff10", "#0aff1", "#+aff10", "#äff10", ""] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn picker_forgets_a_light_the_effect_does_not_show() {
        let mut ultra = vec![0; 63];
        ultra[..2].copy_from_slice(&[6, 63]);
        // All stages on, each with 400 DPI, which is held twice.
        ultra[5] = 0x1f;
        ultra[7..27].copy_from_slice(&[8, 0].repeat(10));
        kone::protocol::set_checksum(&mut ultra);
        let mut s = Settings::new(ultra).unwrap();
        s.set_light(0, [1, 2, 3]);
        s.set_effect(10);
        let mut p = Picker::new(Some(2), [0; 3]);
        p.follow(&s);
        assert_eq!(p.light, Some(2));
        s.set_effect(1);
        p.follow(&s);
        assert_eq!((p.light, p.colour), (None, [1, 2, 3]));
    }

    #[test]
    fn picker_reports_the_chosen_colour() {
        let mut p = Picker::new(None, [0, 0, 0]);
        let mut send = |u| p.update::<()>(u).1;
        assert_eq!(
            send(ColorPickerUpdate::Input("#ff2000".into())),
            Some([255, 32, 0])
        );
        assert_eq!(send(ColorPickerUpdate::ActionFinished), Some([255, 32, 0]));
        assert_eq!(send(ColorPickerUpdate::Input("#ff2".into())), None);
    }
}
