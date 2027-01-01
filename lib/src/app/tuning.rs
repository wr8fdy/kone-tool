//! Changes to the sensor and the lights.

use crate::settings::{DPI_MIN, Settings};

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
            Self::Light(None, rgb) => {
                s.spec()
                    .lights
                    .iter()
                    .for_each(|&(i, _)| s.set_light(i, rgb));
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Set(Change),
    /// Part of a longer movement, which ends with `Released`.
    Slide(Change),
    Released,
    /// 0 for 1 mm, 1 for 2 mm.
    LiftOff(u8),
}

/// Where a DPI value is on its slider, 0 to 1. Every doubling takes the same
/// distance, because most people use the low end of the range.
pub fn position(dpi: u16, max: u16) -> f32 {
    (f32::from(dpi) / f32::from(DPI_MIN)).ln() / (f32::from(max) / f32::from(DPI_MIN)).ln()
}

pub fn dpi_at(position: f32, max: u16) -> u16 {
    let range = f32::from(max) / f32::from(DPI_MIN);
    (f32::from(DPI_MIN) * range.powf(position)).round() as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DPI_STEP;
    const DPI_MAX: u16 = crate::air::SPEC.dpi_max;

    #[test]
    fn slider_reaches_every_dpi_it_shows() {
        let ends = (dpi_at(0.0, DPI_MAX), dpi_at(1.0, DPI_MAX));
        assert_eq!(ends, (DPI_MIN, DPI_MAX));
        for dpi in (DPI_MIN..=DPI_MAX).step_by(DPI_STEP.into()) {
            assert!(
                dpi_at(position(dpi, DPI_MAX), DPI_MAX).abs_diff(dpi) <= 2,
                "{dpi}"
            );
        }
    }
}
