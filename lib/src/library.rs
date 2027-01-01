//! Macros kept on the PC, because the mouse can't list the ones it holds.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

use crate::air::SLOTS;
use crate::backup::{self, marked};
use crate::decode::{Macro, Playback};
use crate::hid::Model;
use crate::protocol::{MACRO_LEN, PROFILES};
use crate::timers::{MacroFile, Play};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    File(MacroFile),
    /// A record read from a mouse. Kept as it is until it is edited.
    Record(Vec<u8>),
}

impl Content {
    pub fn name(&self) -> String {
        match self {
            Self::File(file) => file.name.clone(),
            Self::Record(data) => Macro::decode(data).map_or_else(|e| e.into(), |m| m.name),
        }
    }

    /// As a file, which can be edited.
    pub fn file(&self) -> Result<MacroFile> {
        match self {
            Self::File(file) => Ok(file.clone()),
            Self::Record(_) => MacroFile::from_macro(&self.build()?),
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

impl Entry {
    /// Stays the same when the macro is edited or renamed.
    pub fn id(&self) -> String {
        let stem = self.path.file_stem().unwrap_or_default();
        stem.to_string_lossy().into_owned()
    }

    /// The mouse it was read from, if it was.
    pub fn origin(&self) -> Model {
        origin(&self.id())
    }

    /// As a file, which can be edited.
    pub fn file(&self) -> Result<MacroFile> {
        let mut file = self.content.file()?;
        // Without `toggle_in_macro` this can be either, and is mostly a toggle.
        if matches!(self.content, Content::Record(_))
            && self.origin().spec().toggle_in_macro
            && self.content.build()?.playback == Playback::WhilePressed
        {
            file.play = Play::Hold;
        }
        Ok(file)
    }
}

impl Saved {
    /// The mouse it was on, if it was.
    pub fn origin(&self) -> Model {
        origin(&self.id)
    }
}

/// A macro as it was before a change.
#[derive(Debug, Clone)]
pub struct Saved {
    /// `Entry::id`, or `slot_id` of the button it was on.
    pub id: String,
    pub unix_ms: u64,
    pub content: Content,
}

/// Copies made before anything is changed, replaced or deleted.
#[derive(Debug, Clone)]
pub struct Backups {
    dir: PathBuf,
}

impl Backups {
    pub fn default_dir() -> Result<PathBuf> {
        Ok(backup::data_dir()?.join("macro-backups"))
    }

    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Does nothing if the last copy is the same.
    fn keep(&self, id: &str, extension: &str, data: &[u8]) -> Result<()> {
        let files = self.files()?;
        let last = files.iter().find(|(_, i, _)| i == id);
        if last.is_some_and(|(_, _, path)| fs::read(path).is_ok_and(|d| d == data)) {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        // Always newer than the others, also within a millisecond.
        let now = files.first().map_or(now, |(last, ..)| now.max(last + 1));
        let path = self.dir.join(format!("{now}-{id}.{extension}"));
        backup::write_private(&path, data).context("backing up the macro")
    }

    /// Time, id and path, newest first.
    fn files(&self) -> Result<Vec<(u64, String, PathBuf)>> {
        let files = match fs::read_dir(&self.dir) {
            Ok(files) => files,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.dir.display())),
        };
        let mut found = Vec::new();
        for file in files {
            let path = file?.path();
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            if let Some((time, id)) = stem.split_once('-')
                && let Ok(time) = time.parse()
            {
                found.push((time, id.to_owned(), path));
            }
        }
        found.sort_by(|a, b| b.cmp(a));
        Ok(found)
    }

    /// Newest first. Files that can't be read are left out.
    pub fn list(&self) -> Result<Vec<Saved>> {
        let files = self.files()?.into_iter();
        Ok(files
            .filter_map(|(unix_ms, id, path)| {
                let content = load(&path).ok()??;
                Some(Saved {
                    id,
                    unix_ms,
                    content,
                })
            })
            .collect())
    }
}

/// The mouse, profile and slot, if `slot_id` made this.
pub fn slot_of(id: &str) -> Option<(Model, u8, u8)> {
    Model::ALL
        .into_iter()
        .flat_map(|m| (0..PROFILES).flat_map(move |p| (0..2 * m.inputs()).map(move |s| (m, p, s))))
        .find(|&(m, p, s)| slot_id(m, p, s) == id)
}

/// The mouse that a macro with this id was read from.
fn origin(id: &str) -> Model {
    let marked = |m: &Model| m.spec().mark.is_some() && id.starts_with(&marked(*m, ""));
    // Without a mark it is from the first mouse there was.
    Model::ALL.into_iter().find(marked).unwrap_or(Model::Air)
}

/// Names a button in `Saved::id`.
pub fn slot_id(model: Model, profile: u8, slot: u8) -> String {
    marked(model, &format!("profile{}-slot{slot}", profile + 1))
}

pub struct Library {
    dir: PathBuf,
    backups: Backups,
    pub entries: Vec<Entry>,
    /// Files that couldn't be used, and why.
    pub skipped: Vec<String>,
}

impl Library {
    pub fn default_dir() -> Result<PathBuf> {
        Ok(backup::data_dir()?.join("macros"))
    }

    /// Reads every `.json` and `.bin` file. A missing folder is an empty library.
    pub fn open(dir: PathBuf, backups: Backups) -> Result<Self> {
        let mut library = Self {
            dir,
            backups,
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
        let path = self.free_path("macro", "json")?;
        backup::write_private(&path, &serde_json::to_vec_pretty(&file)?)?;
        self.entries.push(Entry {
            path,
            content: Content::File(file),
        });
        Ok(self.entries.len() - 1)
    }

    /// A name that no other macro has, so that their backups stay apart.
    fn free_path(&self, kind: &str, extension: &str) -> Result<PathBuf> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        (now..)
            .map(|n| self.dir.join(format!("{kind}-{n}.{extension}")))
            .find(|p| !p.with_extension("json").exists() && !p.with_extension("bin").exists())
            .context("no free file name")
    }

    /// Keeps a record read from a mouse. Returns its position, also if it was
    /// there already.
    pub fn add_record(&mut self, model: Model, data: &[u8]) -> Result<usize> {
        if let Some(i) = self.find(data) {
            return Ok(i);
        }
        check(data)?;
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let path = self.free_path(&marked(model, "mouse"), "bin")?;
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

    /// Backs up the old version first. A record becomes a file.
    pub fn update(&mut self, index: usize, file: MacroFile) -> Result<()> {
        self.back_up(index)?;
        let entry = &mut self.entries[index];
        let path = entry.path.with_extension("json");
        let same = path == entry.path;
        ensure!(same || !path.exists(), "{} already exists", path.display());
        // Written next to it and then renamed, so a crash can't leave half a file.
        let new = entry.path.with_extension("json.new");
        match fs::remove_file(&new) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        backup::write_private(&new, &serde_json::to_vec_pretty(&file)?)?;
        fs::rename(&new, &path).with_context(|| format!("replacing {}", path.display()))?;
        if !same {
            fs::remove_file(&entry.path)
                .with_context(|| format!("deleting {}", entry.path.display()))?;
        }
        *entry = Entry {
            path,
            content: Content::File(file),
        };
        Ok(())
    }

    /// Backs it up first.
    pub fn delete(&mut self, index: usize) -> Result<()> {
        self.back_up(index)?;
        let entry = &self.entries[index];
        fs::remove_file(&entry.path)
            .with_context(|| format!("deleting {}", entry.path.display()))?;
        self.entries.remove(index);
        Ok(())
    }

    fn back_up(&self, index: usize) -> Result<()> {
        let entry = self.entries.get(index).context("no such macro")?;
        let data =
            fs::read(&entry.path).with_context(|| format!("reading {}", entry.path.display()))?;
        let extension = match entry.content {
            Content::File(_) => "json",
            Content::Record(_) => "bin",
        };
        self.backups.keep(&entry.id(), extension, &data)
    }
}

/// A record without its place and its checksum.
pub fn body(record: &[u8]) -> Option<&[u8]> {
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
    model: Model,
    dir: PathBuf,
    records: BTreeMap<(u8, u8), Vec<u8>>,
}

impl OnMouse {
    pub fn default_dir(model: Model) -> Result<PathBuf> {
        Ok(backup::data_dir()?.join(backup::named_after(model, "on-mouse")))
    }

    pub fn of(model: Model) -> Result<Self> {
        Ok(Self::open(model, Self::default_dir(model)?))
    }

    /// Files that can't be used are ignored: they only cost a name.
    pub fn open(model: Model, dir: PathBuf) -> Self {
        let files = fs::read_dir(&dir).into_iter().flatten().flatten();
        let records = files
            .filter_map(|f| fs::read(f.path()).ok())
            .filter(|data| check(data).is_ok())
            .filter_map(|data| Some((place(&data)?, data)))
            .collect();
        Self {
            model,
            dir,
            records,
        }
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

    /// Call it before writing to a slot: backs up the macro known to be there and
    /// forgets it, because until the write ends the slot may hold anything.
    /// Returns whether there was one.
    pub fn replace(&mut self, profile: u8, slot: u8, backups: &Backups) -> Result<bool> {
        let known = self.get(profile, slot);
        if let Some(data) = known {
            backups.keep(&slot_id(self.model, profile, slot), "bin", data)?;
        }
        let known = known.is_some();
        self.forget(profile, slot)?;
        Ok(known)
    }

    fn forget(&mut self, profile: u8, slot: u8) -> Result<()> {
        self.records.remove(&(profile, slot));
        match fs::remove_file(self.file(profile, slot)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn file(&self, profile: u8, slot: u8) -> PathBuf {
        let name = slot_id(Model::Air, profile, slot);
        self.dir.join(format!("{name}.bin"))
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
        let mut held = OnMouse::open(Model::Air, dir.join("held"));
        held.set(&record).unwrap();
        held.set(&record).unwrap();
        assert!(held.set(&record[1..]).is_err());

        let mut held = OnMouse::open(Model::Air, dir.join("held"));
        assert_eq!(held.name(1, 9).as_deref(), Some("x"));
        assert_eq!(held.name(1, 10), None);
        let backups = Backups::new(dir.join("backups"));
        assert!(held.replace(1, 9, &backups).unwrap());
        assert!(!held.replace(1, 9, &backups).unwrap());
        let saved = backups.list().unwrap();
        assert_eq!((saved.len(), saved[0].id.as_str()), (1, "profile2-slot9"));
        assert_eq!(saved[0].content, Content::Record(record.clone()));
        assert_eq!(OnMouse::open(Model::Air, dir.join("held")).name(1, 9), None);

        let mut library = Library::open(dir.join("library"), backups).unwrap();
        assert_eq!(library.find(&record), None);
        assert_eq!(library.add_record(Model::Air, &record).unwrap(), 0);
        let elsewhere = file.build().unwrap().encode(3, 10).unwrap();
        assert_eq!(library.add_record(Model::Air, &elsewhere).unwrap(), 0);
        library.delete(0).unwrap();
        library.add(file).unwrap();
        assert_eq!(
            library.add_record(Model::Air, &record).unwrap(),
            0,
            "same macro"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_macros_between_runs() {
        let dir = std::env::temp_dir().join(format!("kone-library-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let backups = Backups::new(dir.join("backups"));
        let open = || Library::open(dir.clone(), backups.clone()).unwrap();
        let mut library = open();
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

        let mut library = open();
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
        // Editing a record turns it into a file and keeps the record.
        let id = library.entries[raw].id();
        library.update(raw, file).unwrap();
        assert_eq!(library.entries[raw].id(), id);
        assert!(dir.join("a.json").exists() && !dir.join("a.bin").exists());
        assert_eq!(open().entries.len(), 2);
        library.delete(raw).unwrap();

        let saved = backups.list().unwrap();
        let of_a: Vec<_> = saved.iter().filter(|s| s.id == "a").collect();
        assert_eq!(of_a.len(), 2, "the edit and the deletion");
        assert!(matches!(of_a[0].content, Content::File(_)));
        assert_eq!(of_a[1].content, Content::Record(record));
        assert_eq!(saved[2].content.name(), "b", "before it was renamed");
        assert_eq!(open().entries.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
