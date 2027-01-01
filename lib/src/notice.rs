//! Lets the panel applet know at once what the other programs changed. The
//! mouse doesn't announce it.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use anyhow::{Context, Result};

use crate::backup;
use crate::hid::Model;

const CHANGED: &str = "changed-lights";
/// How the files with names for each model start.
const NAMES: &str = "profile-names";
const CHOSEN: &str = "chosen-mouse";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// Settings of this profile were written, counted from 0.
    Settings(Model, u8),
    Names,
    /// The panel is to show this mouse.
    Chosen(Model),
}

/// The mouse to show, if one was chosen before.
pub fn chosen() -> Option<Model> {
    chosen_in(&backup::data_dir().ok()?)
}

fn chosen_in(dir: &Path) -> Option<Model> {
    let name = fs::read_to_string(dir.join(CHOSEN)).ok()?;
    Model::ALL.into_iter().find(|m| m.name() == name.trim())
}

/// Remembers the mouse to show, and tells every panel.
pub fn choose(model: Model) -> Result<()> {
    let dir = backup::data_dir()?;
    choose_in(&dir, model).with_context(|| format!("writing to {}", dir.display()))
}

fn choose_in(dir: &Path, model: Model) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(CHOSEN), model.name())
}

/// Call it after writing settings to the mouse. Without it the applet only
/// notices later, so errors don't matter.
pub fn settings_written(model: Model, profile: u8) {
    if let Ok(dir) = backup::data_dir() {
        let _ = tell(&dir, model, profile);
    }
}

fn tell(dir: &Path, model: Model, profile: u8) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(CHANGED), format!("{profile} {}", model.name()))
}

fn told(dir: &Path) -> Option<Notice> {
    let text = fs::read_to_string(dir.join(CHANGED)).ok()?;
    let (profile, name) = text.split_once(' ')?;
    let model = Model::ALL.into_iter().find(|m| m.name() == name)?;
    Some(Notice::Settings(model, profile.parse().ok()?))
}

/// Waits for changes until `send` returns false.
pub fn watch(send: impl FnMut(Notice) -> bool) -> Result<()> {
    watch_dir(&backup::data_dir()?, || {}, send)
}

fn watch_dir(dir: &Path, ready: impl FnOnce(), mut send: impl FnMut(Notice) -> bool) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    // SAFETY: a new descriptor is checked, then owned by `file` alone.
    let mut file = unsafe {
        let fd = libc::inotify_init1(libc::IN_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error()).context("watching for changes");
        }
        File::from_raw_fd(fd)
    };
    let events = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO;
    // SAFETY: the descriptor is open and the path ends with a zero.
    if unsafe { libc::inotify_add_watch(file.as_raw_fd(), path.as_ptr(), events) } < 0 {
        return Err(io::Error::last_os_error())
            .with_context(|| format!("watching {}", dir.display()));
    }
    ready();
    let mut buffer = [0; 4096];
    loop {
        let len = file.read(&mut buffer).context("watching for changes")?;
        for name in names(&buffer[..len]) {
            let notice = if name == CHOSEN.as_bytes() {
                chosen_in(dir).map(Notice::Chosen)
            } else if name.starts_with(NAMES.as_bytes()) && name.ends_with(b".json") {
                Some(Notice::Names)
            } else if name == CHANGED.as_bytes() {
                told(dir)
            } else {
                None
            };
            if notice.is_some_and(|n| !send(n)) {
                return Ok(());
            }
        }
    }
}

/// File names in what inotify returns: 12 bytes, the length of the name, and
/// the name filled up with zeros.
fn names(mut events: &[u8]) -> Vec<&[u8]> {
    let mut names = Vec::new();
    while let Some((head, rest)) = events.split_first_chunk::<16>() {
        let len = u32::from_ne_bytes([head[12], head[13], head[14], head[15]]) as usize;
        let Some((name, next)) = rest.split_at_checked(len) else {
            break;
        };
        names.push(name.split(|b| *b == 0).next().unwrap_or_default());
        events = next;
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::Names;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn tells_what_changed() {
        let dir = std::env::temp_dir().join(format!("kone-notice-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (ready, is_ready) = mpsc::channel();
        let (sender, receiver) = mpsc::channel();
        let watched = dir.clone();
        let thread = std::thread::spawn(move || {
            watch_dir(
                &watched,
                || ready.send(()).unwrap(),
                |n| {
                    sender.send(n).unwrap();
                    n != Notice::Names
                },
            )
        });
        is_ready.recv().unwrap();
        let next = || receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        for model in Model::ALL {
            tell(&dir, model, 4).unwrap();
            assert_eq!(next(), Notice::Settings(model, 4));
        }
        fs::write(dir.join("other"), "x").unwrap();
        choose_in(&dir, Model::Ultra).unwrap();
        assert_eq!(next(), Notice::Chosen(Model::Ultra));
        let path = Names::default_path(Model::Air).unwrap();
        let names = Names::open(dir.join(path.file_name().unwrap()));
        names.unwrap().set(0, "a").unwrap();
        assert_eq!(next(), Notice::Names);
        thread.join().unwrap().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
