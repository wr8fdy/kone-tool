//! Finding the mouse and exchanging HID feature reports through `/dev/hidraw*`.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::dock;
use crate::protocol::{PROFILES, REPORT_LEN, Report, Transport};
use crate::settings::STAGES;

/// Kone XP Air connected by cable: ROCCAT and Turtle Beach branded IDs.
const WIRED_IDS: [(u16, u16); 2] = [(0x1e7d, 0x2cb2), (0x10f5, 0x5015)];
/// Its wireless receiver, under the same two brands.
const RECEIVER_IDS: [(u16, u16); 2] = [(0x1e7d, 0x2cb6), (0x10f5, 0x5017)];

/// The charging dock.
const DOCK_IDS: [(u16, u16); 2] = [(0x1e7d, 0x2cb8), (0x10f5, 0x5019)];
/// The Kone Pure Ultra, which has only a cable.
const ULTRA_ID: (u16, u16) = (0x1e7d, 0x2dd2);
/// How its configuration interface starts: usage page 0xFF01 with report 4.
/// Another interface has a report 4 too, but not as a feature report.
const ULTRA_CONFIG: [u8; 9] = [0x06, 0x01, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x04];
/// Feature report 2 with 38 bytes, which only the dock's interface for the
/// lights has.
const DOCK_LIGHTS: [u8; 5] = [0x85, 0x02, 0x95, 0x26, 0xb1];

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
        let Some(device) = describe(&entry) else {
            continue;
        };
        let id = (device.vendor, device.product);
        if !device.wireless && !WIRED_IDS.contains(&id) {
            continue;
        }
        let descriptor = fs::read(hid.join("report_descriptor")).unwrap_or_default();
        if is_config_interface(&descriptor) {
            found.push(device);
        }
    }
    choose(found)
}

/// The Kone Pure Ultra. `find` doesn't return it, because it needs `ultra`.
pub fn find_ultra() -> Result<DeviceInfo> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/sys/class/hidraw").context("listing hidraw devices")? {
        let entry = entry?;
        let descriptor = fs::read(entry.path().join("device/report_descriptor"));
        if let Some(device) = describe(&entry)
            && (device.vendor, device.product) == ULTRA_ID
            && descriptor.is_ok_and(|d| d.starts_with(&ULTRA_CONFIG))
        {
            found.push(device);
        }
    }
    match found.len() {
        0 => bail!("no Kone Pure Ultra found"),
        1 => Ok(found.remove(0)),
        n => bail!("found {n} Kone Pure Ultras; connect only one"),
    }
}

fn describe(entry: &fs::DirEntry) -> Option<DeviceInfo> {
    let hid = entry.path().join("device");
    let uevent = fs::read_to_string(hid.join("uevent")).ok()?;
    let (vendor, product) = parse_hid_id(&uevent)?;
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
    Some(DeviceInfo {
        node: PathBuf::from("/dev").join(entry.file_name()),
        vendor,
        product,
        name,
        release,
        wireless: RECEIVER_IDS.contains(&(vendor, product)),
    })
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

/// The dock's interface for its lights, or `None` without a dock.
pub fn find_dock() -> Option<PathBuf> {
    fs::read_dir("/sys/class/hidraw").ok()?.find_map(|entry| {
        let entry = entry.ok()?;
        let hid = entry.path().join("device");
        let id = parse_hid_id(&fs::read_to_string(hid.join("uevent")).ok()?)?;
        let descriptor = fs::read(hid.join("report_descriptor")).ok()?;
        let lights = descriptor
            .windows(DOCK_LIGHTS.len())
            .any(|w| w == DOCK_LIGHTS);
        (DOCK_IDS.contains(&id) && lights).then(|| PathBuf::from("/dev").join(entry.file_name()))
    })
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
        Ok(Self {
            file: open_alone(&info.node)?,
            wireless: info.wireless,
        })
    }
}

/// Waits until no other program has it open like this.
fn open_alone(node: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(node)
        .map_err(|e| {
            let hint = if e.kind() == io::ErrorKind::PermissionDenied {
                "; install udev/70-kone-tool.rules (see README.md)"
            } else {
                ""
            };
            anyhow::anyhow!("opening {}: {e}{hint}", node.display())
        })?;
    // Answers carry no request ID, so two programs would read each other's.
    let start = Instant::now();
    while let Err(e) = file.try_lock() {
        if start.elapsed() > LOCK_WAIT {
            return Err(e).context("another kone-tool is using the device; stop it first");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(file)
}

const SET_FEATURE: u32 = 0x06;
const GET_FEATURE: u32 = 0x07;

fn feature_ioctl(file: &File, nr: u32, report: &mut [u8]) -> io::Result<usize> {
    let len = u32::try_from(report.len())
        .ok()
        .filter(|len| *len < 1 << 14);
    let len = len.ok_or(io::ErrorKind::InvalidInput)?;
    // _IOC(_IOC_READ | _IOC_WRITE, 'H', nr, len)
    let request = (3 << 30) | (len << 16) | ((b'H' as u32) << 8) | nr;
    // SAFETY: the request encodes exactly the size of the buffer, and the
    // descriptor stays open for the duration of the call.
    let n = unsafe { libc::ioctl(file.as_raw_fd(), request as _, report.as_mut_ptr()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

/// A device whose feature reports each hold something else: the charging dock,
/// or the Kone Pure Ultra.
pub struct HidReports(File);

impl HidReports {
    pub fn open(node: &Path) -> Result<Self> {
        open_alone(node).map(Self)
    }
}

impl dock::Transport for HidReports {
    fn get(&mut self, report: u8, len: usize) -> Result<Vec<u8>> {
        let mut data = vec![0; len];
        data[0] = report;
        let n = feature_ioctl(&self.0, GET_FEATURE, &mut data)
            .with_context(|| format!("reading report {report}"))?;
        data.truncate(n);
        Ok(data)
    }

    fn set(&mut self, data: &[u8]) -> Result<()> {
        feature_ioctl(&self.0, SET_FEATURE, &mut data.to_vec())
            .with_context(|| format!("writing report {}", data[0]))?;
        Ok(())
    }

    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

impl Transport for HidRaw {
    fn send(&mut self, report: &Report) -> Result<()> {
        let mut buf = *report;
        feature_ioctl(&self.file, SET_FEATURE, &mut buf).context("sending feature report")?;
        Ok(())
    }

    fn receive(&mut self) -> Result<Report> {
        let mut buf = [0; REPORT_LEN];
        buf[0] = crate::protocol::REPORT_ID;
        let n =
            feature_ioctl(&self.file, GET_FEATURE, &mut buf).context("reading feature report")?;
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
