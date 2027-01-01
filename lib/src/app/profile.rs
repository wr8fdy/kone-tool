//! The name of a profile, and copying it to another one.

use super::{Dialog, Message as AppMessage};
use crate::copy::{Parts, Plan};
use crate::decode::slot_name_on;
use crate::hid::Model;
use crate::names::Names;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Buttons,
    Sensor,
    Lights,
}

#[derive(Debug, Clone)]
pub enum Message {
    Name(String),
    To(u8),
    Toggle(Part),
    Copy,
    Confirm,
    Cancel,
}

/// What is about to be copied, once the user agrees.
pub struct Question {
    pub from: u8,
    pub to: u8,
    pub plan: Plan,
}

pub struct Page {
    pub names: Names,
    to: u8,
    pub parts: Parts,
    pub question: Option<Question>,
    pub status: String,
}

impl Page {
    pub fn open(model: Model) -> Self {
        let names = Names::default_path(model).and_then(Names::open);
        let (names, status) = match names {
            Ok(names) => (names, String::new()),
            Err(e) => (Names::default(), format!("Can't read the names: {e:#}")),
        };
        Self::new(names, status)
    }

    pub fn new(names: Names, status: String) -> Self {
        Self {
            names,
            to: 0,
            parts: Parts {
                buttons: true,
                sensor: true,
                lights: true,
            },
            question: None,
            status,
        }
    }

    /// The profile to copy to, which is never the shown one.
    pub fn to(&self, shown: u8, enabled: u8) -> Option<u8> {
        let mut others = (0..enabled).filter(|p| *p != shown);
        others
            .clone()
            .find(|p| *p == self.to)
            .or_else(|| others.next())
    }

    pub fn rename(&mut self, profile: u8, name: &str) {
        self.status = match self.names.set(profile, name) {
            Ok(()) => String::new(),
            Err(e) => format!("The name isn't saved: {e:#}"),
        };
    }

    pub fn aim(&mut self, to: u8) {
        self.to = to;
        self.status.clear();
    }

    pub fn toggle(&mut self, part: Part) {
        let on = match part {
            Part::Buttons => &mut self.parts.buttons,
            Part::Sensor => &mut self.parts.sensor,
            Part::Lights => &mut self.parts.lights,
        };
        *on = !*on;
        self.status.clear();
    }

    pub fn dialog(&self, model: Model) -> Option<Dialog> {
        let q = self.question.as_ref()?;
        let to = self.names.label(q.to);
        Some(Dialog {
            title: format!("Copy \"{}\" to \"{to}\"?", self.names.label(q.from)),
            body: explain(model, &q.plan, &to),
            action: "Copy",
            confirm: AppMessage::Copy(Message::Confirm),
            cancel: AppMessage::Copy(Message::Cancel),
        })
    }
}

fn explain(model: Model, plan: &Plan, to: &str) -> String {
    let mut body = format!("This replaces what \"{to}\" does now. Its old values are backed up.");
    let list = |slots: &[u8]| {
        let names: Vec<String> = slots.iter().map(|s| slot_name_on(model, *s)).collect();
        names.join(", ")
    };
    if let Some(s) = model.spec().macro_seconds {
        match plan.macros.len() {
            0 => {}
            1 => {
                body += &format!("\n\nOne macro is written too, which can take {s} seconds.");
            }
            n => {
                body += &format!("\n\n{n} macros are written too, each can take {s} seconds.");
            }
        }
    }
    if !plan.skipped.is_empty() {
        body += &format!(
            "\n\nNot copied, because their macros aren't saved on this PC: {}.",
            list(&plan.skipped)
        );
    }
    if !plan.lost.is_empty() {
        body += &format!(
            "\n\nThe macros on these buttons aren't saved on this PC and will be lost: {}.",
            list(&plan.lost)
        );
    }
    body
}
