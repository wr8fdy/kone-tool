//! How the macros page looks.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use cosmic::iced::{self, Alignment, Length, keyboard, mouse, window};
use cosmic::widget::{self, svg, text, text_editor};
use cosmic::{Element, theme};

use crate::{accent, choice, class, group, keys, state};
use kone::app::Work;
use kone::app::chart::{Chart, strip};
use kone::app::macros::{Draft, Kind, Message, Mode, Page, Place};
use kone::app::recorder::Recorder;
use kone::app::words::{ago, place, time};
use kone::decode::{self, EVENTS_LEN, Macro, Playback, macro_trigger, record};
use kone::hid::Model;
use kone::library::{self, Content};
use kone::timers::Play;

const CHART_WIDTH: f32 = 700.0;
/// The list of macros or buttons on the left.
const LIST_WIDTH: f32 = 180.0;
const ROW_HEIGHT: f32 = 36.0;
/// All rows together, so that the editor below stays in view.
const CHART_HEIGHT: f32 = 150.0;
/// Longer macros show only their first second at first.
const SHORT_MS: f64 = 5000.0;
/// Rows of the step editor that are shown at most.
const MAX_ROWS: usize = 60;

/// Most of the page only sends messages of the macros page.
fn own(message: Message) -> crate::Message {
    crate::Message::Do(kone::app::Message::Macros(message))
}

fn all_own<'a>(all: Vec<Element<'a, Message>>) -> Vec<Element<'a, crate::Message>> {
    all.into_iter().map(|e| e.map(own)).collect()
}

pub struct View<'a> {
    pub page: &'a Page,
    /// The text editor needs its own copy of the text.
    pub editor: &'a text_editor::Content<cosmic::Renderer>,
}

impl<'a> View<'a> {
    pub fn view(
        &self,
        profile: u8,
        table: Option<&[u8]>,
        work: Option<Work>,
    ) -> Element<'a, crate::Message> {
        if let Some(recorder) = &self.page.recorder {
            return recording(recorder).map(own);
        }
        let places = [
            ("On the mouse", Place::Mouse),
            ("On this PC", Place::Pc),
            ("Backups", Place::Backups),
        ];
        let mut head = vec![text::title3("Macros").width(Length::Fill).into()];
        head.extend(
            places
                .into_iter()
                .map(|(name, p)| choice(name, p == self.page.place, own(Message::Place(p))).into()),
        );
        let head = widget::row::with_children(head)
            .spacing(8)
            .align_y(Alignment::Center);
        let (list, page, bar) = match self.page.place {
            Place::Mouse => {
                let (list, page) = self.mouse_page(profile, table);
                (list, all_own(page), self.mouse_bar(table.is_some(), work))
            }
            Place::Pc => {
                let built = self.page.build();
                let valid = built.is_ok();
                (
                    self.pc_list(),
                    self.pc_page(built),
                    self.bar(profile, table, work, valid),
                )
            }
            Place::Backups => (
                vec![],
                all_own(self.backups_page()),
                text::body(self.page.status.as_str()).into(),
            ),
        };
        let page = widget::column::with_children(page)
            .spacing(12)
            // Keeps the scrollbar off the content.
            .padding([0, 14, 0, 0]);
        let mut body: Vec<Element<_>> = vec![];
        if !list.is_empty() {
            let list = widget::column::with_children(all_own(list))
                .spacing(6)
                .padding([0, 12, 0, 0]);
            body.push(
                widget::scrollable(list)
                    .width(Length::Fixed(LIST_WIDTH))
                    .height(Length::Fill)
                    .into(),
            );
            body.push(widget::divider::vertical::default().into());
        }
        body.push(
            widget::scrollable(page)
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        );
        widget::column::with_children(vec![
            head.into(),
            widget::row::with_children(body)
                .spacing(12)
                .height(Length::Fill)
                .into(),
            widget::divider::horizontal::default().into(),
            bar.map(own),
        ])
        .spacing(12)
        .into()
    }

    /// The buttons that run a macro, and the macro of the chosen one.
    fn mouse_page(
        &self,
        profile: u8,
        table: Option<&[u8]>,
    ) -> (Vec<Element<'a, Message>>, Vec<Element<'a, Message>>) {
        let Some(table) = table else {
            return (vec![], vec![text::body("Reading the mouse...").into()]);
        };
        let slots: Vec<u8> = (0..2 * self.page.model.inputs())
            .filter(|&s| macro_trigger(table, s).is_some())
            .collect();
        if slots.is_empty() {
            return (vec![], vec![
                text::body(format!(
                    "No button in profile {} runs a macro. Choose one under On this PC and write it to a button.",
                    profile + 1
                ))
                .into(),
            ]);
        }
        let buttons = slots.iter().map(|&slot| {
            let name = self
                .page
                .on_mouse
                .as_ref()
                .and_then(|m| m.name(profile, slot));
            let label = widget::column::with_children(vec![
                text::caption(decode::slot_name_on(self.page.model, slot)).into(),
                text::body(name.unwrap_or_else(|| "Name unknown".into())).into(),
            ]);
            widget::button::custom(label)
                .class(class(slot == self.page.live))
                .padding([6, 12])
                .width(Length::Fill)
                .on_press(Message::Live(slot))
                .into()
        });
        let mut list = vec![text::caption(format!("Profile {}", profile + 1)).into()];
        list.extend(buttons);
        let mut page = vec![];
        let Some(trigger) = macro_trigger(table, self.page.live) else {
            return (list, page);
        };
        let known = self.page.live(profile);
        let decoded = known.and_then(|data| Some((data, Macro::decode(data).ok()?)));
        let Some((data, m)) = decoded else {
            page.push(
                text::body(if self.page.model.spec().tells_macros {
                    "The mouse has no macro for this button yet."
                } else {
                    "This PC hasn't seen this macro yet. Start it with its button, then press Save from mouse."
                })
                    .into(),
            );
            return (list, page);
        };
        let play = match trigger {
            "while held" => Play::Hold,
            "play once" => Play::Once,
            _ => Play::Toggle,
        };
        let open = |label| widget::button::suggested(label).on_press(Message::Open);
        let (relation, actions): (_, Vec<Element<_>>) = match self.page.pc_copy(data) {
            Some((_, true)) => ("This PC has the same version.", vec![open("Edit").into()]),
            Some((_, false)) => (
                "The version on this PC is different; the mouse still runs this one.",
                vec![
                    widget::button::standard("Copy this one to the PC")
                        .on_press(Message::Take)
                        .into(),
                    open("Open the PC version").into(),
                ],
            ),
            None => (
                "It isn't in the list on this PC. Editing puts a copy there.",
                vec![open("Edit").into()],
            ),
        };
        let mut line = vec![text::body(relation).width(Length::Fill).into()];
        line.extend(actions);
        page.push(
            widget::row::with_children(line)
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
        );
        page.push(self.timeline(&m, play));
        (list, page)
    }

    fn mouse_bar(&self, ready: bool, work: Option<Work>) -> Element<'a, Message> {
        let tells = self.page.model.spec().tells_macros;
        let status = if self.page.status.is_empty() && tells {
            "These are the macros on the mouse."
        } else if self.page.status.is_empty() {
            "The mouse can't list its macros, so this shows what was last written or saved from here."
        } else {
            &self.page.status
        };
        let mut bar = vec![state(work, status)];
        if !tells {
            bar.push(
                widget::button::standard("Save from mouse")
                    .on_press_maybe((ready && work.is_none()).then_some(Message::Read))
                    .into(),
            );
        }
        widget::row::with_children(bar)
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    }

    fn backups_page(&self) -> Vec<Element<'a, Message>> {
        let mut page = vec![
            text::body("A copy is kept here whenever a macro is changed, deleted, or replaced on the mouse. Restoring only changes the list on this PC.")
                .into(),
        ];
        if self.page.saved.is_empty() {
            page.push(text::body("No backups yet.").into());
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |d| d.as_millis() as u64);
        let mut rows: Vec<Element<_>> = vec![];
        for (i, saved) in self.page.saved.iter().enumerate() {
            let entries = self.page.library.iter().flat_map(|l| &l.entries);
            let origin = if let Some(slot) = library::slot_of(&saved.id) {
                format!("was on {}", place(slot.0, slot.1, slot.2))
            } else if entries.into_iter().any(|e| e.id() == saved.id) {
                "earlier version".into()
            } else {
                "deleted".into()
            };
            let ago = ago(now.saturating_sub(saved.unix_ms) / 1000);
            if i > 0 {
                rows.push(widget::divider::horizontal::light().into());
            }
            rows.push(
                widget::row::with_children(vec![
                    text::body(saved.content.name())
                        .width(Length::Fixed(220.0))
                        .into(),
                    text::body(origin).width(Length::Fill).into(),
                    text::body(ago).width(Length::Fixed(130.0)).into(),
                    widget::button::standard("Restore")
                        .on_press(Message::Restore(i))
                        .into(),
                ])
                .spacing(12)
                .align_y(Alignment::Center)
                .into(),
            );
        }
        if !rows.is_empty() {
            page.push(
                widget::container(widget::column::with_children(rows).spacing(8))
                    .class(theme::Container::Card)
                    .padding(12)
                    .width(Length::Fill)
                    .into(),
            );
        }
        page
    }

    fn pc_list(&self) -> Vec<Element<'a, Message>> {
        let mut names = vec![];
        if let Some(library) = &self.page.library {
            for (i, e) in library.entries.iter().enumerate() {
                let draft = self.page.drafts.get(&e.path);
                let mut name = draft.map_or_else(|| e.content.name(), |d| format!("{} *", d.name));
                if let Content::Record(data) = &e.content
                    && let Some((p, slot)) = library::place(data)
                    && library
                        .entries
                        .iter()
                        .any(|o| o.path != e.path && o.content.name() == name)
                {
                    name = format!("{name} ({})", place(e.origin(), p, slot));
                }
                names.push(
                    choice(name, i == self.page.picked, Message::Pick(i))
                        .width(Length::Fill)
                        .into(),
                );
            }
            names.push(
                widget::button::text("+ New macro")
                    .on_press(Message::New)
                    .into(),
            );
        }
        names
    }

    fn pc_page(&self, built: Result<Macro>) -> Vec<Element<'a, crate::Message>> {
        let mut page = vec![];
        if self.page.content().is_none() {
            if self.page.library.is_some() {
                page.push(text::body("No macros on this PC yet. Add a new one.").into());
            }
            return page;
        }
        let timeline = match &built {
            Ok(m) => self.timeline(m, self.page.play()).map(own),
            Err(e) => text::body(format!("Can't be built yet: {e:#}")).into(),
        };
        let Some(draft) = self.page.draft() else {
            let error = self.page.content().map(Content::file);
            let error = error.and_then(Result::err).map(|e| format!(": {e:#}"));
            let error = error.unwrap_or_default();
            page.push(
                text::body(format!("This macro can be written, but not edited{error}.")).into(),
            );
            page.push(timeline);
            return page;
        };
        page.push(head(&draft, self.page.model).map(own));
        let body = match self.page.mode {
            Mode::Record => self.record_page().map(own),
            Mode::Edit => {
                let describe = widget::row::with_children(vec![
                    text::body("Describe it").width(Length::Fixed(140.0)).into(),
                    widget::text_input("1 every 100 ms and 2 every 5 s", &self.page.say)
                        .on_input(Message::Say)
                        .on_submit(|_| Message::Build)
                        .width(Length::Fixed(400.0))
                        .into(),
                    widget::button::standard("Build it")
                        .on_press(Message::Build)
                        .into(),
                ])
                .spacing(8)
                .align_y(Alignment::Center);
                let mut edit = vec![editor(&draft)];
                // It describes keys that repeat.
                if self.page.model.spec().loops_macros {
                    edit.insert(0, describe.into());
                }
                let edit = widget::column::with_children(edit);
                Element::from(edit.spacing(8)).map(own)
            }
            Mode::Text => self.text_page(),
        };
        let modes = [
            ("Record", Mode::Record),
            ("Edit", Mode::Edit),
            ("Text", Mode::Text),
        ];
        let modes =
            modes.map(|(name, m)| choice(name, m == self.page.mode, own(Message::Mode(m))).into());
        let body = group("Keys", "", modes, body);
        // The list of steps can be long; the others have a fixed height.
        page.extend(match self.page.mode {
            Mode::Edit => [timeline, body],
            _ => [body, timeline],
        });
        page
    }

    fn record_page(&self) -> Element<'a, Message> {
        widget::column::with_children(vec![
            text::body("Press Start, then type the macro as you would play it. The pauses are recorded too, and the new steps replace the current ones.")
                .into(),
            widget::button::suggested("Start recording")
                .on_press(Message::Record)
                .into(),
            widget::row::with_children(vec![
                text::body("Or give all steps the same pause, in ms:").into(),
                widget::text_input("50", &self.page.even)
                    .on_input(Message::Even)
                    .on_submit(|_| Message::Evenly)
                    .width(Length::Fixed(90.0))
                    .into(),
                widget::button::standard("Use it")
                    .on_press(Message::Evenly)
                    .into(),
            ])
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ])
        .spacing(12)
        .into()
    }

    fn text_page(&self) -> Element<'a, crate::Message> {
        let Some(script) = &self.page.script else {
            return text::body("").into();
        };
        let help = [
            "One action per line:",
            "tap Q 50",
            "press LShift",
            "release LShift",
            "wait 100",
            "wait 1.5 s",
            "",
            "Or keys that repeat:",
            "1 every 100 ms",
            "2 every 5 s",
            "",
            "Or uneven pauses:",
            "random 100 to 150 ms: 1 2",
        ];
        let help = help.into_iter().map(|line| text::monotext(line).into());
        let checked = script
            .error
            .clone()
            .unwrap_or_else(|| "The text is valid.".into());
        widget::column::with_children(vec![
            widget::row::with_children(vec![
                widget::text_editor::TextEditor::new(self.editor)
                    .on_action(crate::Message::Type)
                    .font(cosmic::font::mono())
                    .padding(12)
                    .height(Length::Fixed(300.0))
                    .into(),
                widget::column::with_children(help.collect::<Vec<_>>())
                    .width(Length::Fixed(260.0))
                    .into(),
            ])
            .spacing(16)
            .into(),
            text::body(checked).into(),
        ])
        .spacing(8)
        .into()
    }

    fn timeline(&self, m: &Macro, play: Play) -> Element<'static, Message> {
        let chart = Chart::new(m);
        let whole = self.page.whole.unwrap_or(chart.length <= SHORT_MS);
        let view = if whole {
            chart.length
        } else {
            chart.length.min(1000.0)
        };
        let length = time(chart.length);
        let loops = match (play, &m.playback) {
            (Play::Toggle, _) => format!("Repeats every {length} until stopped"),
            (Play::Hold, _) => format!("Repeats every {length} while held"),
            (Play::Once, Playback::Repeat(1)) => format!("Runs once, {length}"),
            _ => format!("Takes {}, {}", time(chart.length), m.playback),
        };
        let mut rows = vec![];
        let height = (CHART_HEIGHT / chart.keys.len() as f32).clamp(15.0, ROW_HEIGHT);
        let accent = accent();
        for (i, (key, presses)) in chart.keys.iter().enumerate() {
            let color = if i % 2 == 0 {
                accent.as_str()
            } else {
                "#ffa37d"
            };
            let picture = strip(presses, view, (CHART_WIDTH, height), color).into_bytes();
            rows.push(
                widget::row::with_children(vec![
                    if height < 24.0 {
                        text::caption(key.clone())
                    } else {
                        text::body(key.clone())
                    }
                    .width(Length::Fixed(80.0))
                    .into(),
                    svg(svg::Handle::from_memory(picture))
                        .width(Length::Fixed(CHART_WIDTH))
                        .height(Length::Fixed(height))
                        .into(),
                ])
                .align_y(Alignment::Center)
                .into(),
            );
        }
        rows.push(
            widget::row::with_children(vec![
                widget::Space::new().width(Length::Fixed(80.0)).into(),
                text::caption("0").width(Length::Fill).into(),
                text::caption(time(view / 2.0)).width(Length::Fill).into(),
                text::caption(time(view)).into(),
            ])
            .width(Length::Fixed(80.0 + CHART_WIDTH))
            .into(),
        );
        let used = m.size() as f32 / (EVENTS_LEN - 2) as f32;
        rows.push(
            widget::row::with_children(vec![
                text::body("Mouse memory").into(),
                widget::determinate_linear(used)
                    .width(Length::Fixed(220.0))
                    .into(),
                text::body(format!("{:.0}% used", (used * 100.0).max(1.0))).into(),
            ])
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        );
        let zoom = [
            choice("First second", !whole, Message::Whole(false)).into(),
            choice("Whole macro", whole, Message::Whole(true)).into(),
        ];
        let rows = widget::column::with_children(rows).spacing(4).into();
        group("Timeline", loops, zoom, rows)
    }

    fn bar(
        &self,
        profile: u8,
        table: Option<&[u8]>,
        work: Option<Work>,
        valid: bool,
    ) -> Element<'a, Message> {
        let status = if self.page.unsaved() && self.page.status.is_empty() {
            "This macro has changes that aren't saved."
        } else if self.page.status.is_empty() {
            "Changes stay on this PC until you press Write to mouse."
        } else {
            &self.page.status
        };
        let picked = self.page.content().is_some();
        let targets: Vec<String> = self
            .page
            .targets()
            .iter()
            .map(|&slot| match table.map(|t| record(t, slot)) {
                Some(now) => format!(
                    "{} - {}",
                    decode::slot_name_on(self.page.model, slot),
                    self.page.describe(profile, slot, now)
                ),
                None => decode::slot_name_on(self.page.model, slot),
            })
            .collect();
        let on = |yes: bool, message| (yes && work.is_none()).then_some(message);
        let unsaved = self.page.unsaved();
        let first = widget::row::with_children(vec![
            state(work, status),
            widget::button::text("Delete")
                .on_press_maybe(on(picked, Message::Delete))
                .into(),
            widget::button::standard("Revert")
                .on_press_maybe(on(unsaved, Message::Revert))
                .into(),
            widget::button::standard("Save as copy")
                .on_press_maybe(on(picked && valid, Message::Copy))
                .into(),
            widget::button::standard("Save on PC")
                .on_press_maybe(on(unsaved && valid, Message::Save))
                .into(),
        ]);
        let mut second = vec![
            widget::Space::new().width(Length::Fill).into(),
            text::body(format!("Put it in profile {} on", profile + 1)).into(),
            widget::dropdown(targets, Some(self.page.target), Message::Target).into(),
            widget::button::suggested("Write to mouse")
                .on_press_maybe(on(picked && valid && table.is_some(), Message::Write))
                .into(),
        ];
        // Otherwise writing it checks it already.
        if !self.page.model.spec().tells_macros {
            let check = widget::button::standard("Check")
                .on_press_maybe(on(self.page.written.is_some(), Message::Check));
            second.insert(3, check.into());
        }
        let second = widget::row::with_children(second);
        widget::column::with_children(vec![
            first.spacing(8).align_y(Alignment::Center).into(),
            second.spacing(8).align_y(Alignment::Center).into(),
        ])
        .spacing(8)
        .into()
    }
}

fn field<'a>(label: &'static str, input: Element<'a, Message>) -> Element<'a, Message> {
    widget::row::with_children(vec![
        text::body(label).width(Length::Fixed(140.0)).into(),
        input,
    ])
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn input<'a>(hint: &'static str, value: &str, width: f32) -> widget::TextInput<'a, Message> {
    widget::text_input(hint, value.to_string()).width(Length::Fixed(width))
}

/// What all ways of editing have in common.
fn head<'a>(draft: &Draft, model: Model) -> Element<'a, Message> {
    let plays = [
        ("Click to start and stop", Play::Toggle),
        ("While held", Play::Hold),
        ("Once per press", Play::Once),
    ];
    let plays = plays.map(|(name, p)| choice(name, p == draft.play, Message::Play(p)).into());
    let runs = if model.spec().loops_macros {
        widget::row::with_children(plays).spacing(6).into()
    } else {
        text::body("Once per press. This mouse can't loop macros.").into()
    };
    let name = input("Name", &draft.name, 300.0).on_input(Message::Name);
    let fields =
        widget::column::with_children(vec![field("Name", name.into()), field("Runs", runs)]);
    group("Macro", "", [], fields.spacing(8).into())
}

fn editor<'a>(draft: &Draft) -> Element<'a, Message> {
    let kinds = [
        ("Steady rhythm", Kind::Timers),
        ("Uneven pauses", Kind::Random),
        ("Exact steps", Kind::Steps),
    ];
    let kinds = kinds
        .into_iter()
        .map(|(name, k)| choice(name, k == draft.kind, Message::Kind(k)).into());
    let mut list = vec![field(
        "Pattern",
        widget::row::with_children(kinds.collect::<Vec<_>>())
            .spacing(6)
            .into(),
    )];
    if draft.kind == Kind::Random {
        list.push(field(
            "Keys, in turn",
            input("1 2", &draft.keys, 300.0)
                .on_input(Message::Keys)
                .into(),
        ));
        list.push(field(
            "Shortest, ms",
            input("100", &draft.min, 110.0)
                .on_input(Message::Min)
                .into(),
        ));
        list.push(field(
            "Longest, ms",
            input("150", &draft.max, 110.0)
                .on_input(Message::Max)
                .into(),
        ));
        list.push(
            widget::row::with_children(vec![
                widget::button::standard("Pick other pauses")
                    .on_press(Message::Shuffle)
                    .into(),
            ])
            .into(),
        );
    } else {
        for (i, r) in draft.rows.iter().enumerate().take(MAX_ROWS) {
            let key = input("Key", &r.key, 110.0).on_input(move |t| Message::Key(i, t));
            let ms = input("ms", &r.ms, 100.0).on_input(move |t| Message::Time(i, t));
            let nudge = |label, up| {
                widget::button::standard(label)
                    .on_press(Message::Nudge(i, up))
                    .into()
            };
            let mut cells: Vec<Element<'a, Message>> = if draft.kind == Kind::Steps {
                let label = if r.down { "Press" } else { "Release" };
                vec![
                    text::body("After").into(),
                    nudge("-", false),
                    ms.into(),
                    nudge("+", true),
                    text::body("ms").into(),
                    widget::button::standard(label)
                        .on_press(Message::Down(i))
                        .width(Length::Fixed(90.0))
                        .into(),
                    key.into(),
                ]
            } else {
                vec![
                    text::body("Press").into(),
                    key.into(),
                    text::body("every").into(),
                    nudge("-", false),
                    ms.into(),
                    nudge("+", true),
                    text::body("ms").into(),
                ]
            };
            cells.push(
                widget::button::text("Remove")
                    .on_press(Message::Remove(i))
                    .into(),
            );
            list.push(
                widget::row::with_children(cells)
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
            );
        }
        let hidden = draft.rows.len().saturating_sub(MAX_ROWS);
        if hidden > 0 {
            list.push(
                text::body(format!(
                    "{hidden} more steps aren't shown here. Text shows all of them."
                ))
                .into(),
            );
        } else {
            let label = if draft.kind == Kind::Steps {
                "+ Add a key press"
            } else {
                "+ Add a key"
            };
            list.push(widget::button::text(label).on_press(Message::Add).into());
        }
        if draft.kind == Kind::Steps {
            list.push(field(
                "Wait at the end, ms",
                input("0", &draft.end, 100.0).on_input(Message::End).into(),
            ));
        }
    }
    widget::column::with_children(list).spacing(8).into()
}

/// Fills the page, so that no other field gets the keys.
fn recording(recorder: &Recorder) -> Element<'_, Message> {
    let hint = if recorder.strange {
        "That key can't be stored in a macro."
    } else {
        "Shortcuts of the desktop, such as those with Super, may not arrive here."
    };
    // Not real buttons: Space or Enter would press those.
    let area = |label, height| {
        widget::container(text::body(label))
            .class(theme::Container::Card)
            .center_x(Length::Fixed(420.0))
            .center_y(Length::Fixed(height))
    };
    let clicks = widget::mouse_area(area("Click here to record mouse clicks", 120.0))
        .on_press(Message::Click(0xf0))
        .on_right_press(Message::Click(0xf1))
        .on_middle_press(Message::Click(0xf2));
    let stop = widget::mouse_area(area("Stop", 48.0)).on_press(Message::Stop);
    let content = widget::column::with_children(vec![
        text::title3("Recording").into(),
        text::body(recorder.summary()).into(),
        clicks.into(),
        stop.into(),
        text::caption(hint).into(),
    ])
    .spacing(16)
    .align_x(Alignment::Center);
    widget::container(content).center(Length::Fill).into()
}

/// Input for the recorder.
pub fn listen(event: iced::Event, _: iced::event::Status, _: window::Id) -> Option<Message> {
    let key = |key, down| match keys::code(key) {
        Some(code) => Message::Input(code, down, Instant::now()),
        None => Message::Strange,
    };
    match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            physical_key,
            repeat: false,
            ..
        }) => Some(key(physical_key, true)),
        iced::Event::Keyboard(keyboard::Event::KeyReleased { physical_key, .. }) => {
            Some(key(physical_key, false))
        }
        iced::Event::Mouse(mouse::Event::ButtonReleased(button)) => {
            let code = match button {
                mouse::Button::Left => 0xf0,
                mouse::Button::Right => 0xf1,
                mouse::Button::Middle => 0xf2,
                _ => return None,
            };
            Some(Message::Input(code, false, Instant::now()))
        }
        iced::Event::Window(window::Event::Unfocused) => Some(Message::Unfocused),
        _ => None,
    }
}
