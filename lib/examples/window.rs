//! The smallest "window": prints what a real one would draw. It only reads
//! from the mouse. Run it with `cargo run -p kone --example window`.

use std::sync::mpsc;
use std::time::Duration;

use kone::app::{Message, Page, Session};
use kone::hid::Model;
use kone::link;

fn main() {
    // `link` works on threads of its own. A real window passes the updates on
    // to its event loop, such as with an async channel in GTK.
    let (sender, updates) = mpsc::channel();
    link::start(&[Model::Air], move |update| sender.send(update).is_ok());

    let mut session = Session::open();
    session.update(Message::Page(Page::Sensor));
    // Ends once the mouse has had nothing to say for a while.
    while let Ok(update) = updates.recv_timeout(Duration::from_secs(4)) {
        session.update(Message::Mouse(update));
        draw(&session);
    }
}

fn draw(session: &Session) {
    let Some(state) = session.state else {
        println!("[{}]", session.status);
        return;
    };
    print!("[{}]", session.profile.names.label(state.profile));
    if let Some(table) = session.table() {
        let button = kone::decode::record(table, session.slot());
        let action = session
            .macros
            .describe(state.profile, session.slot(), button);
        print!(" {}: {action}.", kone::decode::slot_name(session.slot()));
    }
    if let Some(Ok(tuning)) = session.tuning() {
        print!(" {} DPI.", tuning.dpi(tuning.stage()));
    }
    println!(" {}", session.save_status());
}
