//! Saving everything the mouse holds, and putting it back.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;

use super::{Dialog, Message as AppMessage};
use crate::backup::Backup;
use crate::decode::slot_name_on;
use crate::hid::{self, Model};
use crate::library::OnMouse;
use crate::names::Names;
use crate::whole::{self, Now, Place, Restore};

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
    model: Model,
    dir: Option<PathBuf>,
    /// Only those of this mouse.
    pub saved: Vec<Backup>,
    pub all_macros: bool,
    pub question: Option<Question>,
    pub status: String,
}

impl Page {
    pub fn open(model: Model) -> Self {
        Self::new(model, whole::default_dir().ok())
    }

    pub fn new(model: Model, dir: Option<PathBuf>) -> Self {
        let mut page = Self {
            model,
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
            Ok((mut saved, bad)) => {
                saved.retain(|b| b.model() == Some(self.model));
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
            Ok(()) if self.model.spec().tells_macros => {
                let mut status = "Saved all profiles, their macros and their names.".to_string();
                if !missing.is_empty() {
                    status += &format!(
                        " The mouse has no macro for {}.",
                        places(self.model, &missing)
                    );
                }
                status
            }
            Ok(()) if missing.is_empty() => {
                format!("Saved everything, with {}.", macros(b.macros.len()))
            }
            Ok(()) => format!(
                "Saved, but without the macros on {}. Start each with its button and use Save from mouse on the macros page, then back up again.",
                places(self.model, &missing)
            ),
        };
    }

    pub fn dialog(&self, names: &Names) -> Option<Dialog> {
        let q = self.question.as_ref()?;
        Some(Dialog {
            title: format!(
                "Restore the backup of {}?",
                whole::date(q.backup.created_unix)
            ),
            body: explain(self.model, &q.plan, names),
            action: "Restore",
            confirm: AppMessage::Backup(Message::Confirm),
            cancel: AppMessage::Backup(Message::Cancel),
        })
    }
}

/// A backup of what was just read.
pub fn fresh(
    model: Model,
    now: &Now,
    held: Option<&OnMouse>,
    names: &Names,
    reason: &str,
) -> Result<Backup> {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut b = Backup::new(&hid::find_model(model)?, unix);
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

/// Such as "3 macros".
pub fn macros(n: usize) -> String {
    match n {
        1 => "1 macro".into(),
        n => format!("{n} macros"),
    }
}

fn places(model: Model, all: &[Place]) -> String {
    let names: Vec<_> = all
        .iter()
        .map(|(p, slot)| format!("{} in profile {}", slot_name_on(model, *slot), p + 1))
        .collect();
    names.join(", ")
}

fn explain(model: Model, plan: &Restore, names: &Names) -> String {
    let mut body = if plan.profiles.is_empty() {
        "No profile changes.".to_string()
    } else {
        let all: Vec<_> = plan.profiles.iter().map(|p| names.label(*p)).collect();
        format!("This changes: {}.", all.join(", "))
    };
    body += " What the mouse holds now is backed up first.";
    match (plan.macros, model.spec().macro_seconds) {
        (0, _) => {}
        (1, None) => body += "\n\nOne macro is written.",
        (n, None) => body += &format!("\n\n{n} macros are written."),
        (1, Some(s)) => {
            body += &format!("\n\nOne macro is written, which can take {s} seconds.");
        }
        (n, Some(s)) => {
            body += &format!("\n\n{n} macros are written, each can take {s} seconds.");
        }
    }
    if !plan.unknown.is_empty() {
        body += &format!(
            "\n\nThe backup has no macro for {}. These buttons run whatever the mouse still has for them.",
            places(model, &plan.unknown)
        );
    }
    if !plan.lost.is_empty() {
        body += &format!(
            "\n\nThe macros on these buttons aren't saved on this PC and will be lost: {}.",
            places(model, &plan.lost)
        );
    }
    body
}
