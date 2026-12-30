//! Finding the mouse and exchanging HID feature reports through `/dev/hidraw*`.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::protocol::{PROFILES, REPORT_LEN, Report, Transport};
use crate::settings::STAGES;

/// Kone XP Air connected by cable: ROCCAT and Turtle Beach branded IDs.
const WIRED_IDS: [(u16, u16); 2] = [(0x1e7d, 0x2cb2), (0x10f5, 0x5015)];
/// Its wireless receiver, under the same two brands.
const RECEIVER_IDS: [(u16, u16); 2] = [(0x1e7d, 0x2cb6), (0x10f5, 0x5017)];

/// Vendor usage page 0xFF03, which only the interface with the configuration
/// reports has.
const CONFIG_PAGE: [u8; 3] = [0x06, 0x03, 0xff];

/// The panel applet uses the mouse for well under a second at a time.
const LOCK_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub node: PathBuf,
    pub vendor: u16,
    pub product: u16,
    pub name: String,
    /// USB bcdDevice. Not necessarily the firmware version.
    pub release: String,
    /// This is the receiver, and the mouse is behind it.
    pub wireless: bool,
}

/// The mouse on the cable, or else the receiver. The receiver usually stays
/// plugged in, but can't reach the mouse while that is on the cable.
pub fn find() -> Result<DeviceInfo> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/sys/class/hidraw").context("listing hidraw devices")? {
        let entry = entry?;
        let hid = entry.path().join("device");
        let Ok(uevent) = fs::read_to_string(hid.join("uevent")) else {
            continue;
        };
        let Some((vendor, product)) = parse_hid_id(&uevent) else {
            continue;
        };
        let wireless = RECEIVER_IDS.contains(&(vendor, product));
        if !wireless && !WIRED_IDS.contains(&(vendor, product)) {
            continue;
        }
        let descriptor = fs::read(hid.join("report_descriptor")).unwrap_or_default();
        if !is_config_interface(&descriptor) {
            continue;
        }
        let name = uevent
            .lines()
            .find_map(|l| l.strip_prefix("HID_NAME="))
            .unwrap_or("unknown")
            .to_owned();
        // hidrawN/device -> HID device -> USB interface -> USB device
        let release = fs::canonicalize(&hid)
            .ok()
            .and_then(|p| Some(p.parent()?.parent()?.join("bcdDevice")))
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|| "unknown".into());
        found.push(DeviceInfo {
            node: PathBuf::from("/dev").join(entry.file_name()),
            vendor,
            product,
            name,
            release,
            wireless,
        });
    }
    choose(found)
}

fn choose(mut found: Vec<DeviceInfo>) -> Result<DeviceInfo> {
    if found.iter().any(|d| !d.wireless) {
        found.retain(|d| !d.wireless);
    }
    match found.len() {
        0 => bail!("no Kone XP Air found; connect its cable or its wireless receiver"),
        1 => Ok(found.remove(0)),
        n => bail!("found {n} matching mice; connect only one"),
    }
}

/// Parses `HID_ID=0003:00001E7D:00002CB2`.
fn parse_hid_id(uevent: &str) -> Option<(u16, u16)> {
    let id = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
    let mut parts = id.split(':').skip(1);
    let vendor = u32::from_str_radix(parts.next()?, 16).ok()?;
    let product = u32::from_str_radix(parts.next()?, 16).ok()?;
    Some((vendor.try_into().ok()?, product.try_into().ok()?))
}

fn is_config_interface(descriptor: &[u8]) -> bool {
    descriptor
        .windows(CONFIG_PAGE.len())
        .any(|w| w == CONFIG_PAGE)
}

/// Waits for input on a device. Returns false if none came in time.
fn wait_readable(file: &File, timeout: Duration) -> Result<bool> {
    let mut poll = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `poll` is one valid pollfd, and the count is 1.
    let n = unsafe { libc::poll(&mut poll, 1, timeout.as_millis() as i32) };
    if n < 0 {
        return Err(io::Error::last_os_error()).context("waiting for the mouse");
    }
    Ok(n > 0)
}

/// Changes the mouse announces by itself. Only for listening, so it doesn't
/// get in the way of a program that is using the mouse.
pub struct Events(File);

impl Events {
    pub fn open(info: &DeviceInfo) -> Result<Self> {
        let file =
            File::open(&info.node).with_context(|| format!("opening {}", info.node.display()))?;
        Ok(Self(file))
    }

    /// The next change, or `None` if none of the known ones came in time.
    /// Fails once the mouse is unplugged.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<Event>> {
        if !wait_readable(&self.0, timeout)? {
            return Ok(None);
        }
        let mut report = [0; 64];
        let len = io::Read::read(&mut self.0, &mut report).context("reading events")?;
        Ok(parse_event(&report[..len]))
    }
}

/// Both are counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Profile(u8),
    DpiStage(u8),
}

/// `[8, ?, type, number from 1, ...]`, as documented by the macOS project.
fn parse_event(report: &[u8]) -> Option<Event> {
    match *report {
        [0x08, _, 0x01 | 0x20, n @ 1..=PROFILES, ..] => Some(Event::Profile(n - 1)),
        [0x08, _, 0x03 | 0xb0, n, ..] if (1..=STAGES).contains(&n.into()) => {
            Some(Event::DpiStage(n - 1))
        }
        _ => None,
    }
}

/// The mouse's own keyboard interface, only for listening.
pub struct Keyboard(File);

impl Keyboard {
    pub fn open() -> Result<Self> {
        let mouse = find()?;
        for entry in fs::read_dir("/sys/class/hidraw")? {
            let entry = entry?;
            let hid = entry.path().join("device");
            let uevent = fs::read_to_string(hid.join("uevent")).unwrap_or_default();
            let descriptor = fs::read(hid.join("report_descriptor")).unwrap_or_default();
            // Usage page Generic Desktop, usage Keyboard, application, report 2.
            let keyboard = [0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x02];
            if parse_hid_id(&uevent).is_some_and(|id| id == (mouse.vendor, mouse.product))
                && descriptor.starts_with(&keyboard)
            {
                let node = PathBuf::from("/dev").join(entry.file_name());
                let file =
                    File::open(&node).with_context(|| format!("opening {}", node.display()))?;
                return Ok(Self(file));
            }
        }
        bail!("the mouse's keyboard interface was not found")
    }

    /// Keys held after the next report, or `None` if none came in time.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        if !wait_readable(&self.0, timeout)? {
            return Ok(None);
        }
        let mut report = [0; 64];
        let len = io::Read::read(&mut self.0, &mut report).context("reading keys")?;
        // [2, modifiers, 0, held keys...]
        Ok(Some(held_keys(&report[..len])))
    }
}

fn held_keys(report: &[u8]) -> Vec<u8> {
    if report.len() < 3 || report[0] != 2 {
        return Vec::new();
    }
    let modifiers = (0..8)
        .filter(|bit| report[1] >> bit & 1 == 1)
        .map(|b| 0xe0 + b);
    let keys = report[3..].iter().copied().filter(|&k| k > 3);
    modifiers.chain(keys).collect()
}

pub struct HidRaw {
    file: File,
    wireless: bool,
}

impl HidRaw {
    pub fn open(info: &DeviceInfo) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&info.node)
            .map_err(|e| {
                let hint = if e.kind() == io::ErrorKind::PermissionDenied {
                    "; install udev/70-kone-tool.rules (see README.md)"
                } else {
                    ""
                };
                anyhow::anyhow!("opening {}: {e}{hint}", info.node.display())
            })?;
        // Answers carry no request ID, so two programs would read each other's.
        let start = Instant::now();
        while let Err(e) = file.try_lock() {
            if start.elapsed() > LOCK_WAIT {
                return Err(e).context("another kone-tool is using the mouse; stop it first");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(Self {
            file,
            wireless: info.wireless,
        })
    }

    fn feature_ioctl(&self, nr: u32, report: &mut Report) -> io::Result<usize> {
        // _IOC(_IOC_READ | _IOC_WRITE, 'H', nr, REPORT_LEN)
        let request = (3 << 30) | ((REPORT_LEN as u32) << 16) | ((b'H' as u32) << 8) | nr;
        // SAFETY: the request encodes REPORT_LEN, exactly the size of the
        // buffer, and the descriptor stays open for the duration of the call.
        let n = unsafe { libc::ioctl(self.file.as_raw_fd(), request as _, report.as_mut_ptr()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
}

impl Transport for HidRaw {
    fn send(&mut self, report: &Report) -> Result<()> {
        let mut buf = *report;
        self.feature_ioctl(0x06, &mut buf) // HIDIOCSFEATURE
            .context("sending feature report")?;
        Ok(())
    }

    fn receive(&mut self) -> Result<Report> {
        let mut buf = [0; REPORT_LEN];
        buf[0] = crate::protocol::REPORT_ID;
        let n = self
            .feature_ioctl(0x07, &mut buf) // HIDIOCGFEATURE
            .context("reading feature report")?;
        if n < 5 {
            bail!("short feature report: {n} bytes");
        }
        Ok(buf)
    }

    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time);
    }

    fn is_receiver(&self) -> bool {
        self.wireless
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_held_keys() {
        assert_eq!(held_keys(&[2, 0b10, 0, 0x04, 0, 0x1e]), [0xe1, 0x04, 0x1e]);
        assert!(held_keys(&[2, 0, 0, 0, 0]).is_empty());
        assert!(held_keys(&[]).is_empty());
    }

    #[test]
    fn reads_profile_and_stage_changes() {
        let event = |kind, n| parse_event(&[8, 0, kind, n, 0]);
        assert_eq!(event(0x01, 1), Some(Event::Profile(0)));
        assert_eq!(event(0x20, 5), Some(Event::Profile(4)));
        assert_eq!(event(0xb0, 2), Some(Event::DpiStage(1)));
        assert_eq!(event(0x03, 5), Some(Event::DpiStage(4)));
        for (kind, n) in [(0x20, 6), (0x20, 0), (0xb0, 0), (0xb0, 6), (0xef, 1)] {
            assert_eq!(event(kind, n), None);
        }
        assert_eq!(parse_event(&[3, 0, 0x20, 2, 0]), None);
        assert_eq!(parse_event(&[8]), None);
    }

    #[test]
    fn prefers_the_cable_to_the_receiver() {
        let device = |node: &str, wireless| DeviceInfo {
            node: node.into(),
            vendor: 0,
            product: 0,
            name: String::new(),
            release: String::new(),
            wireless,
        };
        let (cable, receiver) = (device("a", false), device("b", true));
        let node = |found| choose(found).unwrap().node;
        assert_eq!(node(vec![receiver.clone()]), PathBuf::from("b"));
        assert_eq!(node(vec![receiver, cable.clone()]), PathBuf::from("a"));
        assert!(choose(vec![cable.clone(), cable]).is_err());
        assert!(choose(Vec::new()).is_err());
    }

    #[test]
    fn parses_hid_id() {
        let uevent = "DRIVER=hid-generic\nHID_ID=0003:00001E7D:00002CB2\nHID_NAME=x\n";
        assert_eq!(parse_hid_id(uevent), Some((0x1e7d, 0x2cb2)));
        assert_eq!(parse_hid_id("HID_NAME=x\n"), None);
    }

    #[test]
    fn picks_only_the_vendor_collection() {
        // Tail of interface 2 of a real 1e7d:2cb2, and the start of interface 1.
        let config = [
            0xc0, 0x06, 0x03, 0xff, 0x0a, 0x00, 0xff, 0xa1, 0x01, 0x15, 0x00,
        ];
        let keyboard = [0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x02];
        assert!(is_config_interface(&config));
        assert!(!is_config_interface(&keyboard));
    }
}
