//! The profile page: its name, and copying it to another profile.

use cosmic::Element;
use cosmic::iced::Length;
use cosmic::widget::{self, text};

use crate::{Work, choice, group, state};
use kone_tool::copy::{Parts, Plan};
use kone_tool::decode::slot_name;
use kone_tool::names::Names;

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
    pub fn open() -> Self {
        let names = Names::default_path().and_then(Names::open);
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

    pub fn dialog(&self) -> Option<Element<'_, Message>> {
        let q = self.question.as_ref()?;
        let to = self.names.label(q.to);
        let copy = widget::button::destructive("Copy").on_press(Message::Confirm);
        let cancel = widget::button::standard("Cancel").on_press(Message::Cancel);
        Some(
            widget::dialog()
                .title(format!(
                    "Copy \"{}\" to \"{to}\"?",
                    self.names.label(q.from)
                ))
                .body(explain(&q.plan, &to))
                .primary_action(copy)
                .secondary_action(cancel)
                .into(),
        )
    }

    /// `blocked` says why nothing can be copied now.
    pub fn view<'a>(
        &'a self,
        shown: u8,
        enabled: u8,
        blocked: Option<&'static str>,
        work: Option<Work>,
    ) -> Element<'a, Message> {
        let name = widget::text_input("Browser, a game...", self.names.get(shown))
            .on_input(Message::Name)
            .width(Length::Fixed(300.0));
        let name = widget::column::with_children(vec![
            name.into(),
            text::caption("Shown here and in the panel. It is kept on this PC, because the mouse has no place for it.").into(),
        ])
        .spacing(8);

        let to = self.to(shown, enabled);
        let others = (0..enabled)
            .filter(|p| *p != shown)
            .map(|p| choice(self.names.label(p), Some(p) == to, Message::To(p)).into());
        let parts = [
            ("Buttons and macros", self.parts.buttons, Part::Buttons),
            ("Sensor", self.parts.sensor, Part::Sensor),
            ("Lights", self.parts.lights, Part::Lights),
        ];
        let parts = parts.map(|(name, on, part)| {
            widget::checkbox(on)
                .label(name)
                .on_toggle(move |_| Message::Toggle(part))
                .into()
        });
        let any = self.parts.buttons || self.parts.sensor || self.parts.lights;
        let ready = any && to.is_some() && blocked.is_none() && work.is_none();
        let copy = widget::column::with_children(vec![
            text::body("To").into(),
            widget::flex_row(others.collect::<Vec<_>>())
                .spacing(8)
                .into(),
            text::body("What").into(),
            widget::row::with_children(parts).spacing(24).into(),
            widget::button::suggested("Copy...")
                .on_press_maybe(ready.then_some(Message::Copy))
                .into(),
        ])
        .spacing(12);

        let status = match blocked {
            Some(why) if self.status.is_empty() => why,
            _ => &self.status,
        };
        let page = widget::column::with_children(vec![
            group("Name", "", [], name.into()),
            group("Copy to another profile", "", [], copy.into()),
        ])
        .spacing(12);
        widget::column::with_children(vec![
            text::title3(self.names.label(shown)).into(),
            widget::scrollable(page).height(Length::Fill).into(),
            state(work, status),
        ])
        .spacing(12)
        .into()
    }
}

fn explain(plan: &Plan, to: &str) -> String {
    let mut body = format!("This replaces what \"{to}\" does now. Its old values are backed up.");
    let list = |slots: &[u8]| {
        let names: Vec<String> = slots.iter().map(|s| slot_name(*s)).collect();
        names.join(", ")
    };
    match plan.macros.len() {
        0 => {}
        1 => body += "\n\nOne macro is written too, which can take 15 seconds.",
        n => body += &format!("\n\n{n} macros are written too, each can take 15 seconds."),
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
