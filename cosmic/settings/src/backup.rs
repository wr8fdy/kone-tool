//! How the backup page looks.

use std::time::{SystemTime, UNIX_EPOCH};

use cosmic::Element;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{self, text};

use crate::{group, state};
use kone::app::Work;
use kone::app::backup::{Message, Page, macros};
use kone::app::words::ago;
use kone::hid::Model;
use kone::whole;

/// `blocked` says why nothing can be restored now.
pub fn view<'a>(
    model: Model,
    page: &'a Page,
    connected: bool,
    blocked: Option<&'static str>,
    work: Option<Work>,
) -> Element<'a, Message> {
    let idle = connected && work.is_none();
    let save = widget::button::suggested("Back up now")
        .on_press_maybe(idle.then_some(Message::Save))
        .into();
    let air = model == Model::Air;
    let about = text::body(if air {
        "Saves all five profiles with their buttons, sensor and lights, the lift-off distance, your profile names, and the macros this PC knows. It takes about 12 seconds."
    } else {
        "Saves all five profiles with their buttons, sensor and lights, and your profile names. Macros can't be read from this mouse yet."
    });

    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |d| d.as_secs());
    let mut rows: Vec<Element<_>> = vec![];
    for (i, b) in page.saved.iter().enumerate() {
        if i > 0 {
            rows.push(widget::divider::horizontal::light().into());
        }
        let missing = match whole::missing(b).len() {
            0 => String::new(),
            n => format!(", {n} missing"),
        };
        let content = match (air, missing.as_str()) {
            (false, "") => "All profiles".into(),
            _ => format!("{}{missing}", macros(b.macros.len())),
        };
        let restore = (idle && blocked.is_none()).then_some(Message::Restore(i));
        rows.push(
            widget::row::with_children(vec![
                widget::column::with_children(vec![
                    text::body(whole::date(b.created_unix)).into(),
                    text::caption(ago(now.saturating_sub(b.created_unix))).into(),
                ])
                .width(Length::Fixed(150.0))
                .into(),
                widget::column::with_children(vec![
                    text::body(content).into(),
                    text::caption(b.reason.as_str()).into(),
                ])
                .width(Length::Fill)
                .into(),
                widget::button::standard("Restore...")
                    .on_press_maybe(restore)
                    .into(),
            ])
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        );
    }
    if rows.is_empty() {
        rows.push(text::body("No backups yet.").into());
    } else {
        if air {
            rows.push(widget::divider::horizontal::light().into());
            rows.push(
                widget::checkbox(page.all_macros)
                    .label("Also write macros that seem to be on the mouse already")
                    .on_toggle(Message::AllMacros)
                    .into(),
            );
        }
    }
    let rows = widget::column::with_children(rows).spacing(8);

    let status = match blocked {
        Some(why) if page.status.is_empty() => why,
        _ => &page.status,
    };
    let content = widget::column::with_children(vec![
        group("Whole mouse", "", [save], about.into()),
        group("Backups on this PC", "", [], rows.into()),
    ])
    .spacing(12);
    widget::column::with_children(vec![
        text::title3("Backup").into(),
        widget::scrollable(content).height(Length::Fill).into(),
        state(work, status),
    ])
    .spacing(12)
    .into()
}
