//! Lets the panel applet know at once what the other programs changed. The
//! mouse doesn't announce it.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use anyhow::{Context, Result};

use crate::backup;

const CHANGED: &str = "changed-lights";
const NAMES: &str = "profile-names.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// Settings of this profile were written, counted from 0.
    Settings(u8),
    Names,
}

/// Call it after writing settings to the mouse. Without it the applet only
/// notices later, so errors don't matter.
pub fn settings_written(profile: u8) {
    if let Ok(dir) = backup::data_dir() {
        let _ = tell(&dir, profile);
    }
}

fn tell(dir: &Path, profile: u8) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(CHANGED), profile.to_string())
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
            let notice = if name == NAMES.as_bytes() {
                Some(Notice::Names)
            } else if name == CHANGED.as_bytes() {
                let profile = fs::read_to_string(dir.join(CHANGED)).ok();
                profile.and_then(|p| p.parse().ok()).map(Notice::Settings)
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
        assert!(Names::default_path().unwrap().ends_with(NAMES));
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
        tell(&dir, 4).unwrap();
        assert_eq!(next(), Notice::Settings(4));
        fs::write(dir.join("other"), "x").unwrap();
        Names::open(dir.join(NAMES)).unwrap().set(0, "a").unwrap();
        assert_eq!(next(), Notice::Names);
        thread.join().unwrap().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
