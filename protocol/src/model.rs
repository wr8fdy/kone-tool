//! The known mice, and what makes each of them different.
//!
//! For another mouse, write a module like `air` or `ultra` with a `SPEC` and a
//! `Mouse`, and add it to `Model`. Programs ask the `Spec` what a mouse can do,
//! so they only need a picture of it.

use anyhow::Result;

use crate::actions::Record;
use crate::hid::DeviceInfo;
use crate::mouse::Mouse;
use crate::{air, ultra};

/// Everything that belongs to a mouse is kept by model, because the Air has
/// other serial numbers on its cable and wireless.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Model {
    Air,
    Ultra,
}

/// A stored value and its name.
pub type Named<T> = (T, &'static str);

pub struct Spec {
    pub name: &'static str,
    /// Goes into the names of files that belong to this mouse. The Air has none,
    /// because it was the only one at first.
    pub mark: Option<&'static str>,

    /// USB vendor and product, on the cable and of the wireless receiver.
    pub wired: &'static [(u16, u16)],
    pub receivers: &'static [(u16, u16)],
    /// By the descriptor: whether an interface takes the configuration, and
    /// whether it announces changes.
    pub has_config: fn(&[u8]) -> bool,
    pub has_events: fn(&[u8]) -> bool,
    /// The input report that announces them.
    pub event_report: u8,
    pub open: fn(&DeviceInfo) -> Result<Box<dyn Mouse>>,

    /// Everything that can be pressed or turned, in the order of the button
    /// table. That holds them twice, the second time for while Easy-Shift is
    /// held.
    pub inputs: &'static [&'static str],
    pub buttons_len: usize,
    /// Presses the media keys itself, and doesn't only tell the PC about them.
    pub media_keys: bool,

    /// Buttons that may hold a macro, the most useful first. Without the plain
    /// clicks and scrolling, which are easy to miss, and Easy-Shift itself.
    pub macro_slots: &'static [u8],
    /// What a button's record says to loop its macro from one press to the next,
    /// and while it is held.
    pub macro_toggle: Record,
    pub macro_hold: Record,
    /// Macros can say which of the two they are for. So it is chosen with the
    /// macro, and its button follows.
    pub play_in_macro: bool,
    /// The macro of any button can be read, and not only the one that was
    /// started last.
    pub tells_macros: bool,
    /// How many seconds it can take to write one, if that is long.
    pub macro_seconds: Option<u8>,

    pub settings_len: usize,
    pub dpi_max: u16,
    /// How much DPI one step of the stored number is.
    pub dpi_unit: u16,
    /// Both can be set, and it is known how.
    pub angle_snapping: bool,
    pub lift_off: bool,
    pub battery: bool,

    /// What the lights do, by stored value.
    pub effects: &'static [Named<u8>],
    pub max_speed: u8,
    /// The lights that can be coloured, by their place in the record.
    pub lights: &'static [Named<usize>],
    /// Each light has a number in Swarm's palette, or 0xff for any other colour.
    pub palette: bool,
    /// Where one more colour is, which the mouse seems to show for a moment when
    /// it switches to the profile.
    pub switch_colour: Option<usize>,
    /// The lights can change while the mouse isn't used.
    pub idle_lights: bool,
    /// It comes with a charging dock that has lights.
    pub dock: bool,
}

impl Model {
    pub const ALL: [Self; 2] = [Self::Air, Self::Ultra];

    pub fn spec(self) -> &'static Spec {
        match self {
            Self::Air => &air::SPEC,
            Self::Ultra => &ultra::SPEC,
        }
    }

    pub fn name(self) -> &'static str {
        self.spec().name
    }

    /// How many inputs it has.
    pub fn inputs(self) -> u8 {
        self.spec().inputs.len() as u8
    }

    fn find(wanted: impl Fn(&Spec) -> bool) -> Option<Self> {
        Self::ALL.into_iter().find(|m| wanted(m.spec()))
    }

    /// The mouse with this in its name, unless there are several.
    pub fn named(text: &str) -> Option<Self> {
        let text = text.trim().to_lowercase();
        let mut found = Self::ALL
            .into_iter()
            .filter(|m| m.name().to_lowercase().contains(&text));
        found.next().filter(|_| found.next().is_none())
    }

    /// The mouse with this USB vendor and product.
    pub fn of(id: (u16, u16)) -> Option<Self> {
        Self::find(|s| s.wired.contains(&id) || s.receivers.contains(&id))
    }

    /// The mouse that a button table of this length is from.
    pub fn of_table(len: usize) -> Option<Self> {
        Self::find(|s| s.buttons_len == len)
    }

    /// The mouse that settings of this length are from.
    pub fn of_settings(len: usize) -> Option<Self> {
        Self::find(|s| s.settings_len == len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn mice_can_be_told_apart() {
        let all = Model::ALL.map(Model::spec);
        let count = |keys: Vec<String>| keys.into_iter().collect::<BTreeSet<_>>().len();
        let ids = |s: &Spec| [s.wired, s.receivers].concat();
        let found: Vec<_> = all.iter().flat_map(|s| ids(s)).collect();
        assert_eq!(
            count(found.iter().map(|id| format!("{id:?}")).collect()),
            found.len()
        );
        for key in [
            |s: &Spec| s.name.to_string(),
            |s: &Spec| format!("{:?}", s.mark),
            |s: &Spec| s.buttons_len.to_string(),
            |s: &Spec| s.settings_len.to_string(),
        ] {
            assert_eq!(count(all.iter().map(|s| key(s)).collect()), all.len());
        }
    }

    #[test]
    fn finds_mice_by_name() {
        assert_eq!(Model::named("air"), Some(Model::Air));
        assert_eq!(Model::named("Pure Ultra"), Some(Model::Ultra));
        assert!(
            ["kone", "", "tyon"]
                .iter()
                .all(|n| Model::named(n).is_none())
        );
    }

    #[test]
    fn specs_fit_their_records() {
        for model in Model::ALL {
            let s = model.spec();
            // Header, two layers and checksum.
            assert_eq!(s.buttons_len, 3 + 2 * 4 * s.inputs.len() + 2);
            assert!(s.macro_slots.iter().all(|slot| *slot < 2 * model.inputs()));
            assert!(
                s.lights
                    .iter()
                    .all(|l| 36 + 5 * (l.0 + 1) <= s.settings_len - 2)
            );
            assert!(
                s.switch_colour
                    .is_none_or(|at| at + 3 <= s.settings_len - 2)
            );
            assert_eq!(Model::of_table(s.buttons_len), Some(model));
            assert_eq!(Model::of_settings(s.settings_len), Some(model));
        }
    }
}
