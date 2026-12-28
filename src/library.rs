//! Macros kept on the PC, because the mouse can't list the ones it holds.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

use crate::backup;
use crate::decode::Macro;
use crate::protocol::{MACRO_LEN, PROFILES, SLOTS};
use crate::timers::MacroFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// Can be edited.
    File(MacroFile),
    /// A record read from a mouse. Kept as it is.
    Record(Vec<u8>),
}

impl Content {
    pub fn name(&self) -> String {
        match self {
            Self::File(file) => file.name.clone(),
            Self::Record(data) => Macro::decode(data).map_or_else(|e| e.into(), |m| m.name),
        }
    }

    pub fn build(&self) -> Result<Macro> {
        match self {
            Self::File(file) => file.build(),
            Self::Record(data) => Macro::decode(data).map_err(anyhow::Error::msg),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub content: Content,
}

pub struct Library {
    dir: PathBuf,
    pub entries: Vec<Entry>,
    /// Files that couldn't be used, and why.
    pub skipped: Vec<String>,
}

impl Library {
    pub fn default_dir() -> Result<PathBuf> {
        Ok(backup::data_dir()?.join("macros"))
    }

    /// Reads every `.json` and `.bin` file. A missing folder is an empty library.
    pub fn open(dir: PathBuf) -> Result<Self> {
        let mut library = Self {
            dir,
            entries: Vec::new(),
            skipped: Vec::new(),
        };
        let files = match fs::read_dir(&library.dir) {
            Ok(files) => files,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(library),
            Err(e) => {
                return Err(e).with_context(|| format!("reading {}", library.dir.display()));
            }
        };
        for file in files {
            let path = file?.path();
            match load(&path) {
                Ok(Some(content)) => library.entries.push(Entry { path, content }),
                Ok(None) => {}
                Err(e) => library.skipped.push(format!("{}: {e:#}", path.display())),
            }
        }
        library
            .entries
            .sort_by_cached_key(|e| (e.content.name().to_lowercase(), e.path.clone()));
        Ok(library)
    }

    /// Returns the position of the new macro.
    pub fn add(&mut self, file: MacroFile) -> Result<usize> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let path = self.dir.join(format!("macro-{now}.json"));
        backup::write_private(&path, &serde_json::to_vec_pretty(&file)?)?;
        self.entries.push(Entry {
            path,
            content: Content::File(file),
        });
        Ok(self.entries.len() - 1)
    }

    /// Keeps a record read from a mouse. Returns its position, also if it was
    /// there already.
    pub fn add_record(&mut self, data: &[u8]) -> Result<usize> {
        if let Some(i) = self.find(data) {
            return Ok(i);
        }
        check(data)?;
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let path = self.dir.join(format!("mouse-{now}.bin"));
        backup::write_private(&path, data)?;
        self.entries.push(Entry {
            path,
            content: Content::Record(data.to_vec()),
        });
        Ok(self.entries.len() - 1)
    }

    /// The macro with the same names, loop setting and keys, for any button.
    pub fn find(&self, data: &[u8]) -> Option<usize> {
        let wanted = body(data)?;
        self.entries.iter().position(|e| match &e.content {
            Content::Record(record) => body(record) == Some(wanted),
            Content::File(file) => file
                .build()
                .is_ok_and(|m| m.encode(0, 0).is_ok_and(|d| body(&d) == Some(wanted))),
        })
    }

    pub fn update(&mut self, index: usize, file: MacroFile) -> Result<()> {
        let entry = self.entries.get_mut(index).context("no such macro")?;
        ensure!(
            matches!(entry.content, Content::File(_)),
            "a record from the mouse can't be edited"
        );
        // Written next to it and then renamed, so a crash can't leave half a file.
        let new = entry.path.with_extension("json.new");
        match fs::remove_file(&new) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        backup::write_private(&new, &serde_json::to_vec_pretty(&file)?)?;
        fs::rename(&new, &entry.path)
            .with_context(|| format!("replacing {}", entry.path.display()))?;
        entry.content = Content::File(file);
        Ok(())
    }

    pub fn delete(&mut self, index: usize) -> Result<()> {
        let entry = self.entries.get(index).context("no such macro")?;
        fs::remove_file(&entry.path)
            .with_context(|| format!("deleting {}", entry.path.display()))?;
        self.entries.remove(index);
        Ok(())
    }
}

/// A record without its place and its checksum.
fn body(record: &[u8]) -> Option<&[u8]> {
    record.get(5..MACRO_LEN - 2)
}

/// The profile and slot that a record belongs to.
pub fn place(record: &[u8]) -> Option<(u8, u8)> {
    Some((*record.get(3)?, *record.get(4)?)).filter(|p| p.0 < PROFILES && p.1 < SLOTS)
}

fn check(data: &[u8]) -> Result<()> {
    let record = Macro::decode(data).map_err(anyhow::Error::msg)?;
    ensure!(!record.header_lost, "the start of this macro is missing");
    ensure!(place(data).is_some(), "it belongs to no button");
    Ok(())
}

/// The records last seen in each button's slot. The mouse doesn't tell, so this
/// is wrong if another program wrote a macro since.
pub struct OnMouse {
    dir: PathBuf,
    records: BTreeMap<(u8, u8), Vec<u8>>,
}

impl OnMouse {
    pub fn default_dir() -> Result<PathBuf> {
        Ok(backup::data_dir()?.join("on-mouse"))
    }

    /// Files that can't be used are ignored: they only cost a name.
    pub fn open(dir: PathBuf) -> Self {
        let files = fs::read_dir(&dir).into_iter().flatten().flatten();
        let records = files
            .filter_map(|f| fs::read(f.path()).ok())
            .filter(|data| check(data).is_ok())
            .filter_map(|data| Some((place(&data)?, data)))
            .collect();
        Self { dir, records }
    }

    pub fn get(&self, profile: u8, slot: u8) -> Option<&[u8]> {
        self.records.get(&(profile, slot)).map(Vec::as_slice)
    }

    pub fn name(&self, profile: u8, slot: u8) -> Option<String> {
        Macro::decode(self.get(profile, slot)?).ok().map(|m| m.name)
    }

    pub fn set(&mut self, data: &[u8]) -> Result<()> {
        check(data)?;
        let (profile, slot) = place(data).context("it belongs to no button")?;
        self.records.insert((profile, slot), data.to_vec());
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let file = self.file(profile, slot);
        let new = file.with_extension("new");
        match fs::remove_file(&new) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        backup::write_private(&new, data)?;
        fs::rename(&new, &file).with_context(|| format!("replacing {}", file.display()))
    }

    /// For when a write starts: until it ends, the slot may hold anything.
    pub fn forget(&mut self, profile: u8, slot: u8) -> Result<()> {
        self.records.remove(&(profile, slot));
        match fs::remove_file(self.file(profile, slot)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn file(&self, profile: u8, slot: u8) -> PathBuf {
        self.dir
            .join(format!("profile{}-slot{slot}.bin", profile + 1))
    }
}

fn load(path: &Path) -> Result<Option<Content>> {
    let read = || fs::read(path).context("reading");
    Ok(match path.extension().and_then(|e| e.to_str()) {
        Some("json") => Some(Content::File(serde_json::from_slice(&read()?)?)),
        Some("bin") => {
            let data = read()?;
            check(&data)?;
            Some(Content::Record(data))
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timers::Timer;

    #[test]
    fn remembers_what_the_mouse_holds() {
        let dir = std::env::temp_dir().join(format!("kone-held-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let timer = Timer {
            key: "1".into(),
            every_ms: 100,
        };
        let file = MacroFile::with_timers("x", vec![timer]);
        let record = file.build().unwrap().encode(1, 9).unwrap();
        let mut held = OnMouse::open(dir.join("held"));
        held.set(&record).unwrap();
        held.set(&record).unwrap();
        assert!(held.set(&record[1..]).is_err());

        let mut held = OnMouse::open(dir.join("held"));
        assert_eq!(held.name(1, 9).as_deref(), Some("x"));
        assert_eq!(held.name(1, 10), None);
        held.forget(1, 9).unwrap();
        held.forget(1, 9).unwrap();
        assert_eq!(OnMouse::open(dir.join("held")).name(1, 9), None);

        let mut library = Library::open(dir.join("library")).unwrap();
        assert_eq!(library.find(&record), None);
        assert_eq!(library.add_record(&record).unwrap(), 0);
        let elsewhere = file.build().unwrap().encode(3, 10).unwrap();
        assert_eq!(library.add_record(&elsewhere).unwrap(), 0);
        library.delete(0).unwrap();
        library.add(file).unwrap();
        assert_eq!(library.add_record(&record).unwrap(), 0, "same macro");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_macros_between_runs() {
        let dir = std::env::temp_dir().join(format!("kone-library-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut library = Library::open(dir.clone()).unwrap();
        assert!(library.entries.is_empty());

        let mut file = MacroFile::with_timers(
            "b",
            vec![Timer {
                key: "1".into(),
                every_ms: 100,
            }],
        );
        let i = library.add(file.clone()).unwrap();
        file.name = "c".into();
        library.update(i, file.clone()).unwrap();
        let record = file.build().unwrap().encode(1, 9).unwrap();
        fs::write(dir.join("a.bin"), &record).unwrap();
        fs::write(dir.join("broken.json"), "{").unwrap();
        fs::write(dir.join("notes.txt"), "x").unwrap();

        let mut library = Library::open(dir.clone()).unwrap();
        assert_eq!(library.entries.len(), 2);
        assert_eq!(library.skipped.len(), 1);
        assert!(library.entries.iter().all(|e| e.content.name() == "c"));
        assert!(
            library
                .entries
                .iter()
                .any(|e| e.content == Content::Record(record.clone()))
        );
        let raw = library
            .entries
            .iter()
            .position(|e| matches!(e.content, Content::Record(_)))
            .unwrap();
        assert!(library.update(raw, file).is_err());
        library.delete(raw).unwrap();
        assert_eq!(Library::open(dir.clone()).unwrap().entries.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
