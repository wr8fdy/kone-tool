//! The sensor page and the lights page.

use cosmic::cosmic_theme::palette;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget::color_picker::{ColorPickerModel, ColorPickerUpdate};
use cosmic::widget::{self, text};
use cosmic::{Apply, Element, Task, theme};

use kone_tool::settings::{
    DPI_MAX, DPI_MIN, DPI_STEP, EFFECTS, IDLE_EFFECTS, LIGHTS, MAX_IDLE_MINUTES, MAX_SPEED, RATES,
    STAGES, STAY_ON, Settings,
};

use crate::choice;

const LABEL: f32 = 130.0;

/// One change to the settings of a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Dpi(usize, u16),
    Stage(usize),
    Enable(usize, bool),
    AngleSnapping(bool),
    Rate(usize),
    Effect(u8),
    Brightness(u8),
    Speed(u8),
    IdleEffect(u8),
    IdleMinutes(u8),
    /// All lights without a number.
    Light(Option<usize>, [u8; 3]),
}

impl Change {
    pub fn apply(self, s: &mut Settings) {
        match self {
            Self::Dpi(stage, dpi) => s.set_dpi(stage, dpi),
            Self::Stage(stage) => s.select_stage(stage),
            Self::Enable(stage, on) => s.enable(stage, on),
            Self::AngleSnapping(on) => s.set_angle_snapping(on),
            Self::Rate(rate) => s.set_rate(rate),
            Self::Effect(effect) => s.set_effect(effect),
            Self::Brightness(brightness) => s.set_brightness(brightness),
            Self::Speed(speed) => s.set_speed(speed),
            Self::IdleEffect(effect) => s.set_idle_effect(effect),
            Self::IdleMinutes(minutes) => s.set_idle_minutes(minutes),
            Self::Light(Some(light), rgb) => s.set_light(light, rgb),
            Self::Light(None, rgb) => LIGHTS.iter().for_each(|&(i, _)| s.set_light(i, rgb)),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Set(Change),
    /// Part of a longer movement, which ends with `Released`.
    Slide(Change),
    Released,
    /// 0 for 1 mm, 1 for 2 mm.
    LiftOff(u8),
    PickLight(Option<usize>),
    Picker(ColorPickerUpdate),
}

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
        let colour = s.light(self.light.unwrap_or(LIGHTS[0].0));
        // The picker's own hue is lost in greys, so it isn't reset for nothing.
        if colour != self.colour {
            *self = Self::new(self.light, colour);
        }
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

/// Where a DPI value is on its slider, 0 to 1. Every doubling takes the same
/// distance, because most people use the low end of the range.
fn position(dpi: u16) -> f32 {
    (f32::from(dpi) / f32::from(DPI_MIN)).ln() / (f32::from(DPI_MAX) / f32::from(DPI_MIN)).ln()
}

fn dpi_at(position: f32) -> u16 {
    let range = f32::from(DPI_MAX) / f32::from(DPI_MIN);
    (f32::from(DPI_MIN) * range.powf(position)).round() as u16
}

/// `lift_off` is missing until it has been read.
pub fn sensor<'a>(s: &Settings, lift_off: Option<u8>) -> Element<'a, Message> {
    let mut stages = widget::column::with_capacity(STAGES).spacing(8);
    let on_count = (0..STAGES).filter(|&i| s.enabled(i)).count();
    for i in 0..STAGES {
        let (dpi, on) = (s.dpi(i), s.enabled(i));
        let step = |name, to| {
            let message = (to != dpi).then_some(Message::Set(Change::Dpi(i, to)));
            widget::button::standard(name).on_press_maybe(message)
        };
        let toggle = (on_count > 1 || !on).then_some(move |on| Message::Set(Change::Enable(i, on)));
        stages = stages.push(
            widget::row::with_children(vec![
                choice(
                    format!("Stage {}", i + 1),
                    i == s.stage(),
                    Message::Set(Change::Stage(i)),
                )
                .into(),
                widget::slider(0.0_f32..=1.0, position(dpi), move |p| {
                    Message::Slide(Change::Dpi(i, dpi_at(p)))
                })
                .step(0.002_f32)
                .on_release(Message::Released)
                .into(),
                step("\u{2212}", dpi.saturating_sub(DPI_STEP).max(DPI_MIN)).into(),
                text::body(format!("{dpi} DPI"))
                    .width(Length::Fixed(80.0))
                    .align_x(Alignment::Center)
                    .into(),
                step("+", (dpi + DPI_STEP).min(DPI_MAX)).into(),
                widget::toggler(on).on_toggle_maybe(toggle).into(),
            ])
            .spacing(12)
            .align_y(Alignment::Center),
        );
    }
    let rates = RATES.iter().enumerate().map(|(i, rate)| {
        let message = Message::Set(Change::Rate(i));
        choice(format!("{rate} Hz"), i == s.rate(), message).into()
    });
    let mut heights: Vec<Element<_>> = [("1 mm", 0), ("2 mm", 1)]
        .into_iter()
        .map(|(name, h)| choice(name, lift_off == Some(h), Message::LiftOff(h)).into())
        .collect();
    if lift_off == Some(2) {
        heights.push(
            text::body("Now calibrated to your surface. Choosing a height replaces that.").into(),
        );
    }
    page(vec![
        text::title3("Sensor").into(),
        section(
            "DPI stages",
            "The highlighted stage is in use. The DPI buttons skip stages that are off.",
            stages,
        ),
        section(
            "Polling rate",
            "How often the mouse reports its position. A higher rate uses more battery.",
            widget::row::with_children(rates.collect::<Vec<_>>()).spacing(6),
        ),
        section(
            "Angle snapping",
            "Straightens your movements. Usually off for games.",
            widget::toggler(s.angle_snapping())
                .on_toggle(|on| Message::Set(Change::AngleSnapping(on))),
        ),
        section(
            "Lift-off distance",
            "How far you can lift the mouse before it stops tracking. The same for all profiles.",
            widget::row::with_children(heights)
                .spacing(6)
                .align_y(Alignment::Center),
        ),
    ])
}

pub fn lights<'a>(s: &Settings, picker: &'a Picker) -> Element<'a, Message> {
    let effect = s.effect();
    let brightness = u32::from(s.brightness());
    let left = page(
        vec![
            text::title3("Lights").into(),
            section(
                "Effect",
                "AIMO, Colour wave and Battery level choose colours by themselves.",
                effects(&EFFECTS, effect, Change::Effect),
            ),
            slider(
                "Brightness",
                s.brightness(),
                0..=255,
                Change::Brightness,
                format!("{}%", (brightness * 100 + 127) / 255),
            ),
            slider(
                "Effect speed",
                s.speed(),
                1..=MAX_SPEED,
                Change::Speed,
                format!("{} of {MAX_SPEED}", s.speed()),
            ),
            section(
                "When the mouse isn't used",
                "Turning the lights off saves battery.",
                effects(&IDLE_EFFECTS, s.idle_effect(), Change::IdleEffect),
            ),
        ]
        .into_iter()
        .chain((s.idle_effect() != STAY_ON).then(|| {
            slider(
                "After",
                s.idle_minutes(),
                1..=MAX_IDLE_MINUTES,
                Change::IdleMinutes,
                format!("{} min", s.idle_minutes()),
            )
        }))
        .collect(),
    );

    let mut swatches = widget::column::with_capacity(3).spacing(6).push(
        choice(
            "All lights",
            picker.light.is_none(),
            Message::PickLight(None),
        )
        .width(Length::Fill),
    );
    // The wheel has a row of its own, so that the others are where they are
    // on the mouse.
    let (wheel, body) = LIGHTS.split_at(1);
    for pair in std::iter::once(wheel).chain(body.chunks(2)) {
        let pair = pair.iter().map(|&(i, name)| {
            let on = picker.light == Some(i);
            let content =
                widget::row::with_children(vec![swatch(s.light(i)), text::body(name).into()])
                    .spacing(8)
                    .align_y(Alignment::Center);
            widget::button::custom(content)
                .class(crate::class(on))
                .padding([6, 12])
                .width(Length::Fill)
                .on_press(Message::PickLight(Some(i)))
                .into()
        });
        swatches = swatches.push(widget::row::with_children(pair.collect::<Vec<_>>()).spacing(6));
    }
    let colour = picker
        .model
        .builder(Message::Picker)
        .width(Length::Fixed(270.0))
        .height(Length::Fixed(170.0))
        .build("Recent colours", "Copy", "Copied");
    let right = widget::column::with_children(vec![
        text::title4("Colours").into(),
        text::caption("Neighbouring lights blend where they meet.").into(),
        swatches.into(),
        Element::from(colour),
    ])
    .spacing(12)
    // Keeps the scrollbar off the buttons.
    .padding([0, 14, 0, 0])
    .apply(widget::scrollable)
    .width(Length::Fixed(316.0))
    .height(Length::Fill);

    widget::row::with_children(vec![left, right.into()])
        .spacing(24)
        .into()
}

fn page(parts: Vec<Element<'_, Message>>) -> Element<'_, Message> {
    widget::column::with_children(parts)
        .spacing(22)
        .padding([0, 14, 0, 0])
        .max_width(760)
        .apply(widget::scrollable)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn section<'a>(
    title: &'a str,
    hint: &'a str,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    widget::column::with_children(vec![
        text::heading(title).into(),
        text::caption(hint).into(),
        content.into(),
    ])
    .spacing(6)
    .into()
}

fn effects<'a>(
    all: &[(u8, &'static str)],
    now: u8,
    change: fn(u8) -> Change,
) -> Element<'a, Message> {
    let mut rows = widget::column::with_capacity(2).spacing(6);
    for part in all.chunks(4) {
        let part = part
            .iter()
            .map(|&(value, name)| choice(name, value == now, Message::Set(change(value))).into());
        rows = rows.push(widget::row::with_children(part.collect::<Vec<_>>()).spacing(6));
    }
    rows.into()
}

fn slider<'a>(
    name: &'a str,
    value: u8,
    range: std::ops::RangeInclusive<u8>,
    change: fn(u8) -> Change,
    shown: String,
) -> Element<'a, Message> {
    widget::row::with_children(vec![
        text::heading(name).width(Length::Fixed(LABEL)).into(),
        widget::slider(range, value, move |v| Message::Slide(change(v)))
            .on_release(Message::Released)
            .into(),
        text::body(shown).width(Length::Fixed(60.0)).into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn swatch<'a>([r, g, b]: [u8; 3]) -> Element<'a, Message> {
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
    fn slider_reaches_every_dpi_it_shows() {
        assert_eq!((dpi_at(0.0), dpi_at(1.0)), (DPI_MIN, DPI_MAX));
        for dpi in (DPI_MIN..=DPI_MAX).step_by(DPI_STEP.into()) {
            assert!(dpi_at(position(dpi)).abs_diff(dpi) <= 2, "{dpi}");
        }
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
