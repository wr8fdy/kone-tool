//! The backup file: raw records as hex in JSON, so nothing is lost if this
//! tool doesn't understand a record yet.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::hid::Model;
use crate::protocol::MACRO_LEN;

const FORMAT: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Backup {
    pub format: u32,
    pub created_unix: u64,
    pub vendor: u16,
    pub product: u16,
    pub name: String,
    pub usb_release: String,
    /// False if any read failed; see `errors`.
    pub complete: bool,
    pub errors: Vec<String>,
    pub values: Vec<Value>,
    pub profiles: Vec<Profile>,
    pub macros: Vec<MacroRecord>,
    /// The user's names for the profiles, by number from 1.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<u8, String>,
    /// Why it was made, if not by request.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Value {
    pub name: String,
    pub data: Hex,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub index: u8,
    pub settings: Option<Hex>,
    pub buttons: Option<Hex>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroRecord {
    pub profile: u8,
    pub slot: u8,
    /// Set instead of `data` if the slot returned the same macro as an earlier
    /// one: index in `macros`. Judged by names, loop setting and checksum.
    pub same_as: Option<usize>,
    pub data: Option<Hex>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Hex(pub Vec<u8>);

impl From<Hex> for String {
    fn from(h: Hex) -> Self {
        h.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl TryFrom<String> for Hex {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        let digits: Option<Vec<u8>> = s.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
        let digits = digits.ok_or("invalid hex digit")?;
        if digits.len() % 2 != 0 {
            return Err("odd number of hex digits");
        }
        Ok(Self(digits.chunks(2).map(|p| p[0] << 4 | p[1]).collect()))
    }
}

/// Starts the name of something that belongs to this mouse.
pub fn marked(model: Model, name: &str) -> String {
    let mark = model.spec().mark;
    mark.map_or_else(|| name.into(), |mark| format!("{mark}-{name}"))
}

/// The same for folders and files that hold all there is of one kind.
pub fn named_after(model: Model, name: &str) -> String {
    let mark = model.spec().mark;
    mark.map_or_else(|| name.into(), |mark| format!("{name}-{mark}"))
}

/// Where the programs keep backups and macros.
pub fn data_dir() -> Result<std::path::PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))
        .context("neither XDG_DATA_HOME nor HOME is set")?;
    Ok(base.join("kone-tool"))
}

/// Creates a file only the owner can read; fails if it already exists.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

impl Backup {
    pub fn new(info: &crate::hid::DeviceInfo, created_unix: u64) -> Self {
        Self {
            format: FORMAT,
            created_unix,
            vendor: info.vendor,
            product: info.product,
            name: info.name.clone(),
            usb_release: info.release.clone(),
            complete: true,
            errors: Vec::new(),
            values: Vec::new(),
            profiles: Vec::new(),
            macros: Vec::new(),
            names: BTreeMap::new(),
            reason: String::new(),
        }
    }

    pub fn model(&self) -> Option<Model> {
        Model::of((self.vendor, self.product))
    }

    /// Keeps a successful read, or records why it failed.
    pub fn keep<T>(&mut self, what: &str, result: Result<T>) -> Option<T> {
        result
            .map_err(|e| {
                eprintln!("  {what}: {e:#}");
                self.complete = false;
                self.errors.push(format!("{what}: {e:#}"));
            })
            .ok()
    }

    /// Never overwrites. Readable only by the owner: macros are keystrokes.
    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        write_private(path, format!("{json}\n").as_bytes())
    }

    pub fn load(path: &Path) -> Result<Self> {
        let json =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let backup: Self = serde_json::from_str(&json).context("not a kone-tool backup")?;
        ensure!(
            backup.format == FORMAT,
            "unsupported backup format {}",
            backup.format
        );
        let model = backup.model().unwrap_or(Model::Air);
        let spec = model.spec();
        for p in &backup.profiles {
            let ok = |h: &Option<Hex>, len| h.as_ref().is_none_or(|h| h.0.len() == len);
            ensure!(
                ok(&p.settings, spec.settings_len) && ok(&p.buttons, spec.buttons_len),
                "profile {} is damaged",
                p.index
            );
        }
        let valid = |(i, m): (usize, &MacroRecord)| {
            m.slot < 2 * model.inputs()
                && match (&m.data, m.same_as) {
                    (Some(d), None) => d.0.len() == MACRO_LEN,
                    (None, Some(other)) => other < i && backup.macros[other].data.is_some(),
                    _ => false,
                }
        };
        ensure!(
            backup.macros.iter().enumerate().all(valid),
            "invalid macro record"
        );
        Ok(backup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let hex = Hex(vec![0x00, 0xaf, 0x10]);
        let s = String::from(hex.clone());
        assert_eq!(s, "00af10");
        assert_eq!(Hex::try_from(s), Ok(hex));
        assert!(Hex::try_from("abc".to_owned()).is_err());
        assert!(Hex::try_from("zz".to_owned()).is_err());
    }
}
