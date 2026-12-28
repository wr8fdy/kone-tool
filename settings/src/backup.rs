//! The backup page: saving everything the mouse holds, and putting it back.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use cosmic::Element;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{self, text};

use crate::macros::ago;
use crate::{Work, group, state};
use kone_tool::backup::Backup;
use kone_tool::decode::slot_name;
use kone_tool::hid;
use kone_tool::library::OnMouse;
use kone_tool::names::Names;
use kone_tool::whole::{self, Now, Place, Restore};

#[derive(Debug, Clone)]
pub enum Message {
    Save,
    /// Position in the list.
    Restore(usize),
    AllMacros(bool),
    Confirm,
    Cancel,
}

/// What is about to be restored, once the user agrees.
pub struct Question {
    pub backup: Backup,
    pub plan: Restore,
    /// What the mouse holds now, which is saved first.
    pub before: Backup,
}

pub struct Page {
    dir: Option<PathBuf>,
    pub saved: Vec<Backup>,
    pub all_macros: bool,
    pub question: Option<Question>,
    pub status: String,
}

impl Page {
    pub fn open() -> Self {
        Self::new(whole::default_dir().ok())
    }

    pub fn new(dir: Option<PathBuf>) -> Self {
        let mut page = Self {
            dir,
            saved: Vec::new(),
            all_macros: false,
            question: None,
            status: String::new(),
        };
        page.list();
        page
    }

    /// Reads the list again.
    pub fn list(&mut self) {
        let Some(dir) = &self.dir else {
            self.status = "There is no place for backups.".into();
            return;
        };
        match whole::list(dir) {
            Ok((saved, bad)) => {
                self.saved = saved;
                if bad > 0 {
                    self.status = format!("{bad} files in {} can't be read.", dir.display());
                }
            }
            Err(e) => self.status = format!("Can't list the backups: {e:#}"),
        }
    }

    pub fn save(&mut self, b: &Backup) -> Result<()> {
        let dir = self.dir.as_ref();
        let dir = dir.ok_or_else(|| anyhow::anyhow!("there is no place for backups"))?;
        whole::save(dir, b)?;
        self.list();
        Ok(())
    }

    pub fn saved(&mut self, b: &Backup) {
        let missing = whole::missing(b);
        self.status = match self.save(b) {
            Err(e) => format!("Nothing was saved: {e:#}"),
            Ok(()) if missing.is_empty() => {
                format!("Saved everything, with {}.", macros(b.macros.len()))
            }
            Ok(()) => format!(
                "Saved, but without the macros on {}. Start each with its button and use Save from mouse on the macros page, then back up again.",
                places(&missing)
            ),
        };
    }

    pub fn dialog(&self, names: &Names) -> Option<Element<'_, Message>> {
        let q = self.question.as_ref()?;
        let restore = widget::button::destructive("Restore").on_press(Message::Confirm);
        let cancel = widget::button::standard("Cancel").on_press(Message::Cancel);
        Some(
            widget::dialog()
                .title(format!(
                    "Restore the backup of {}?",
                    whole::date(q.backup.created_unix)
                ))
                .body(explain(&q.plan, names))
                .primary_action(restore)
                .secondary_action(cancel)
                .into(),
        )
    }

    /// `blocked` says why nothing can be restored now.
    pub fn view<'a>(
        &'a self,
        connected: bool,
        blocked: Option<&'static str>,
        work: Option<Work>,
    ) -> Element<'a, Message> {
        let idle = connected && work.is_none();
        let save = widget::button::suggested("Back up now")
            .on_press_maybe(idle.then_some(Message::Save))
            .into();
        let about = text::body(
            "Saves all five profiles with their buttons, sensor and lights, the lift-off distance, your profile names, and the macros this PC knows. It takes about 12 seconds.",
        );

        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |d| d.as_secs());
        let mut rows: Vec<Element<_>> = vec![];
        for (i, b) in self.saved.iter().enumerate() {
            if i > 0 {
                rows.push(widget::divider::horizontal::light().into());
            }
            let missing = match whole::missing(b).len() {
                0 => String::new(),
                n => format!(", {n} missing"),
            };
            let restore = (idle && blocked.is_none()).then_some(Message::Restore(i));
            rows.push(
                widget::row::with_children(vec![
                    text::body(whole::date(b.created_unix))
                        .width(Length::Fixed(150.0))
                        .into(),
                    text::body(ago(now.saturating_sub(b.created_unix)))
                        .width(Length::Fixed(130.0))
                        .into(),
                    text::body(format!("{}{missing}", macros(b.macros.len())))
                        .width(Length::Fixed(190.0))
                        .into(),
                    text::body(b.reason.as_str()).width(Length::Fill).into(),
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
            rows.push(widget::divider::horizontal::light().into());
            rows.push(
                widget::checkbox(self.all_macros)
                    .label("Also write macros that seem to be on the mouse already")
                    .on_toggle(Message::AllMacros)
                    .into(),
            );
        }
        let rows = widget::column::with_children(rows).spacing(8);

        let status = match blocked {
            Some(why) if self.status.is_empty() => why,
            _ => &self.status,
        };
        let page = widget::column::with_children(vec![
            group("Whole mouse", "", [save], about.into()),
            group("Backups on this PC", "", [], rows.into()),
        ])
        .spacing(12);
        widget::column::with_children(vec![
            text::title3("Backup").into(),
            widget::scrollable(page).height(Length::Fill).into(),
            state(work, status),
        ])
        .spacing(12)
        .into()
    }
}

/// A backup of what was just read.
pub fn fresh(now: &Now, held: Option<&OnMouse>, names: &Names, reason: &str) -> Result<Backup> {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut b = Backup::new(&hid::find()?, unix);
    now.fill(&mut b, held);
    b.names = names.all().clone();
    b.reason = reason.into();
    Ok(b)
}

/// Names in the backup that differ from the ones in use.
pub fn new_names<'a>(b: &'a Backup, names: &Names) -> Vec<(u8, &'a str)> {
    b.names
        .iter()
        .filter(|(n, name)| (1..=5).contains(*n) && names.all().get(n) != Some(name))
        .map(|(n, name)| (n - 1, name.as_str()))
        .collect()
}

fn macros(n: usize) -> String {
    match n {
        1 => "1 macro".into(),
        n => format!("{n} macros"),
    }
}

fn places(all: &[Place]) -> String {
    let names: Vec<_> = all
        .iter()
        .map(|(p, slot)| format!("{} in profile {}", slot_name(*slot), p + 1))
        .collect();
    names.join(", ")
}

fn explain(plan: &Restore, names: &Names) -> String {
    let mut body = if plan.profiles.is_empty() {
        "No profile changes.".to_string()
    } else {
        let all: Vec<_> = plan.profiles.iter().map(|p| names.label(*p)).collect();
        format!("This changes: {}.", all.join(", "))
    };
    body += " What the mouse holds now is backed up first.";
    match plan.macros {
        0 => {}
        1 => body += "\n\nOne macro is written, which can take 15 seconds.",
        n => body += &format!("\n\n{n} macros are written, each can take 15 seconds."),
    }
    if !plan.unknown.is_empty() {
        body += &format!(
            "\n\nThe backup has no macro for {}. These buttons run whatever the mouse still has for them.",
            places(&plan.unknown)
        );
    }
    if !plan.lost.is_empty() {
        body += &format!(
            "\n\nThe macros on these buttons aren't saved on this PC and will be lost: {}.",
            places(&plan.lost)
        );
    }
    body
}
