//! The picture of the mouse, with a line from each button to its label.

use crate::hid::Model;

/// Where a button is on the picture, and which side its label is on.
pub struct Spot {
    pub slot: u8,
    pub name: &'static str,
    x: u16,
    y: u16,
}

const fn spot(slot: u8, name: &'static str, x: u16, y: u16) -> Spot {
    Spot { slot, name, x, y }
}

/// The labels on the left and on the right, from top to bottom.
pub fn spots(model: Model) -> [&'static [Spot]; 2] {
    match model {
        Model::Air => [&LEFT, &RIGHT],
        Model::Ultra => [&ULTRA_LEFT, &ULTRA_RIGHT],
    }
}

const LEFT: [Spot; 8] = [
    spot(0, "Left button", 282, 70),
    spot(7, "Plus", 259, 103),
    spot(8, "Minus", 259, 143),
    spot(5, "Thumb T1", 268, 260),
    spot(6, "Thumb T2", 264, 300),
    spot(9, "Thumb T3", 253, 262),
    spot(10, "Thumb T4", 248, 304),
    spot(13, "Easy-Shift", 250, 354),
];
const RIGHT: [Spot; 7] = [
    spot(1, "Right button", 398, 70),
    spot(3, "Scroll up", 340, 80),
    spot(12, "Tilt right", 354, 98),
    spot(2, "Wheel click", 340, 110),
    spot(11, "Tilt left", 326, 122),
    spot(4, "Scroll down", 340, 140),
    spot(14, "Profile", 340, 191),
];

const ULTRA_LEFT: [Spot; 3] = [
    spot(0, "Left button", 282, 70),
    spot(5, "Front thumb button", 254, 262),
    spot(6, "Rear thumb button", 249, 304),
];
const ULTRA_RIGHT: [Spot; 6] = [
    spot(1, "Right button", 398, 70),
    spot(3, "Scroll up", 340, 80),
    spot(2, "Wheel click", 340, 110),
    spot(4, "Scroll down", 340, 140),
    spot(7, "Front top button", 340, 181),
    spot(8, "Rear top button", 340, 211),
];

pub const WIDTH: f32 = 320.0;
pub const HEIGHT: f32 = 520.0;
pub const LABEL_HEIGHT: f32 = 52.0;
pub const LABEL_GAP: f32 = 11.0;

const BODY: &str = include_str!("../../data/mouse.svg");
const ULTRA_BODY: &str = include_str!("../../data/mouse-ultra.svg");

/// `accent` is a CSS colour.
pub fn svg(model: Model, selected: u8, accent: &str) -> String {
    let mut lines = String::new();
    let mut dots = String::new();
    let [left, right] = spots(model);
    let sides = [(left, 180, 210), (right, 500, 470)];
    for (spots, edge, bend) in sides {
        for (row, s) in spots.iter().enumerate() {
            let on = s.slot == selected;
            let y = row as f32 * (LABEL_HEIGHT + LABEL_GAP) + LABEL_HEIGHT / 2.0;
            let (line, width, dot, radius) = if on {
                (accent, 2.5, accent, 7)
            } else {
                ("#7d8586", 1.0, "#b4babb", 4)
            };
            let (x, spot_y) = (s.x, s.y);
            lines += &format!(
                r#"<path d="M{edge} {y}L{bend} {y}L{x} {spot_y}" fill="none" stroke="{line}" stroke-width="{width}"/>"#
            );
            dots += &format!(
                r##"<circle cx="{x}" cy="{spot_y}" r="{radius}" fill="{dot}" stroke="#272727" stroke-width="2"/>"##
            );
        }
    }
    let body = match model {
        Model::Air => BODY,
        Model::Ultra => ULTRA_BODY,
    };
    body.replace("ACCENT", accent)
        .replace("</svg>", &format!("{lines}{dots}</svg>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_input_has_one_label() {
        for model in Model::ALL {
            let all = spots(model).into_iter().flatten();
            let mut slots: Vec<u8> = all.map(|s| s.slot).collect();
            slots.sort();
            assert_eq!(slots, (0..model.inputs()).collect::<Vec<_>>());
        }
    }

    #[test]
    fn marks_the_selected_button() {
        for model in Model::ALL {
            let svg = svg(model, 8, "#123456");
            assert_eq!(svg.matches(r#"r="7""#).count(), 1);
            assert_eq!(svg.matches("<circle").count(), usize::from(model.inputs()));
            assert!(!svg.contains("ACCENT"));
        }
    }
}
