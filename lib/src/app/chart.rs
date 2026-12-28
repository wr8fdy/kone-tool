//! The timeline of a macro.

use crate::decode::{self, Macro};

/// One round of a macro: for each key, when it goes down and for how long.
pub struct Chart {
    pub keys: Vec<(String, Vec<(f64, f64)>)>,
    pub length: f64,
}

impl Chart {
    pub fn new(m: &Macro) -> Self {
        let end = f64::from(m.tail_ticks()) * 1000.0 / f64::from(decode::TICKS_PER_SECOND);
        let length = m.events.iter().map(|e| e.pause.ms()).sum::<f64>() + end;
        let mut keys: Vec<(u8, Vec<(f64, f64)>)> = Vec::new();
        // The first pause belongs to the end of the round before.
        let mut at = -m.events.first().map_or(0.0, |e| e.pause.ms());
        for e in &m.events {
            at += e.pause.ms();
            let i = keys.iter().position(|(k, _)| *k == e.key);
            let i = i.unwrap_or_else(|| {
                keys.push((e.key, Vec::new()));
                keys.len() - 1
            });
            let presses = &mut keys[i].1;
            if e.pressed {
                // Until the end, unless a release follows.
                presses.push((at, length - at));
            } else if let Some(last) = presses.last_mut() {
                last.1 = at - last.0;
            }
        }
        Self {
            keys: keys
                .into_iter()
                .map(|(k, presses)| (decode::key_name(k), presses))
                .collect(),
            length,
        }
    }
}

/// The presses of one key as an SVG picture of this width and height, for the
/// first `view` ms. `color` is a CSS colour.
pub fn strip(presses: &[(f64, f64)], view: f64, (chart, row): (f32, f32), color: &str) -> String {
    let scale = f64::from(chart) / view.max(1.0);
    let mut blocks = String::new();
    for (at, long) in presses.iter().filter(|p| p.0 < view) {
        let x = at * scale;
        let width = (long * scale).max(2.0).min(f64::from(chart) - x);
        let gap = row / 9.0;
        let height = row - 2.0 * gap;
        blocks += &format!(
            r#"<rect x="{x:.1}" y="{gap:.1}" width="{width:.1}" height="{height:.1}" rx="2" fill="{color}"/>"#
        );
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {chart} {row}" width="{chart}" height="{row}"><rect width="{chart}" height="{row}" rx="4" fill="#808080" fill-opacity="0.18"/>{blocks}</svg>"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timers::MacroFile;

    #[test]
    fn chart_starts_with_the_first_press() {
        let file: MacroFile =
            serde_json::from_str(include_str!("../../../examples/one-and-two.json")).unwrap();
        let chart = Chart::new(&file.build().unwrap());
        assert_eq!(chart.keys.len(), 2);
        assert_eq!(chart.keys[0].1.len(), 50);
        assert_eq!(chart.keys[0].1[0].0, 0.0);
        assert!((chart.length - 5000.0).abs() < 1.0);
    }
}
