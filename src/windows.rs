//! Which window is active, from COSMIC's Wayland protocols.
//!
//! Only app IDs are used; window titles are ignored because they can be private.

use std::collections::HashMap;

use anyhow::{Context, Result};
use cosmic_protocols::toplevel_info::v1::client::{
    zcosmic_toplevel_handle_v1::{self as cosmic_handle, ZcosmicToplevelHandleV1},
    zcosmic_toplevel_info_v1::{self as cosmic_info, ZcosmicToplevelInfoV1},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::ObjectId,
    event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::{self, WlRegistry},
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self as handle, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self as list, ExtForeignToplevelListV1},
};

#[derive(Default)]
struct Window {
    app: String,
    active: bool,
}

struct State {
    info: ZcosmicToplevelInfoV1,
    windows: HashMap<ObjectId, Window>,
}

pub struct Windows {
    queue: EventQueue<State>,
    state: State,
}

impl Windows {
    pub fn connect() -> Result<Self> {
        let connection = Connection::connect_to_env().context("connecting to Wayland")?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
        let qh = queue.handle();
        let unsupported = "this desktop doesn't report the active window like COSMIC does";
        let info = globals.bind(&qh, 2..=2, ()).context(unsupported)?;
        let _: ExtForeignToplevelListV1 = globals.bind(&qh, 1..=1, ()).context(unsupported)?;
        let mut state = State {
            info,
            windows: HashMap::new(),
        };
        // The list, then the details of each window, then its state.
        for _ in 0..3 {
            queue.roundtrip(&mut state)?;
        }
        Ok(Self { queue, state })
    }

    /// Waits until something about the windows changes.
    pub fn wait(&mut self) -> Result<()> {
        self.queue.blocking_dispatch(&mut self.state)?;
        Ok(())
    }

    pub fn active(&self) -> Option<String> {
        let mut windows = self.state.windows.values();
        windows.find(|w| w.active).map(|w| w.app.clone())
    }

    pub fn apps(&self) -> Vec<String> {
        let mut apps: Vec<_> = self.state.windows.values().map(|w| w.app.clone()).collect();
        apps.sort();
        apps.dedup();
        apps
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: list::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let list::Event::Toplevel { toplevel } = event {
            let id = toplevel.id();
            state.info.get_cosmic_toplevel(&toplevel, qh, id.clone());
            state.windows.insert(id, Window::default());
        }
    }

    event_created_child!(State, ExtForeignToplevelListV1, [
        list::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        toplevel: &ExtForeignToplevelHandleV1,
        event: handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            handle::Event::AppId { app_id } => {
                if let Some(w) = state.windows.get_mut(&toplevel.id()) {
                    w.app = app_id;
                }
            }
            handle::Event::Closed => {
                state.windows.remove(&toplevel.id());
                toplevel.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZcosmicToplevelInfoV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZcosmicToplevelInfoV1,
        _: cosmic_info::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Version 2 only sends "done" here; windows come from the other list.
    }
}

impl Dispatch<ZcosmicToplevelHandleV1, ObjectId> for State {
    fn event(
        state: &mut Self,
        _: &ZcosmicToplevelHandleV1,
        event: cosmic_handle::Event,
        window: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let cosmic_handle::Event::State { state: flags } = event
            && let Some(w) = state.windows.get_mut(window)
        {
            let activated = cosmic_handle::State::Activated as u32;
            w.active = flags
                .as_chunks::<4>()
                .0
                .iter()
                .any(|f| u32::from_ne_bytes(*f) == activated);
        }
    }
}
