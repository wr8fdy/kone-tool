//! Macros kept on the PC, because the mouse can't list the ones it holds.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

use crate::backup;
use crate::decode::Macro;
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

fn load(path: &Path) -> Result<Option<Content>> {
    let read = || fs::read(path).context("reading");
    Ok(match path.extension().and_then(|e| e.to_str()) {
        Some("json") => Some(Content::File(serde_json::from_slice(&read()?)?)),
        Some("bin") => {
            let data = read()?;
            let record = Macro::decode(&data).map_err(anyhow::Error::msg)?;
            ensure!(!record.header_lost, "the start of this macro is missing");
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
