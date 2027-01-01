//! The user's own names for the profiles. The mouse has no place for them.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::backup;
use crate::hid::Model;

pub const MAX_LEN: usize = 16;

#[derive(Debug, Default)]
pub struct Names {
    path: PathBuf,
    /// By number from 1, as people see it in the file.
    names: BTreeMap<u8, String>,
}

impl Names {
    pub fn default_path(model: Model) -> Result<PathBuf> {
        Ok(backup::data_dir()?.join(match model {
            Model::Air => "profile-names.json",
            Model::Ultra => "profile-names-ultra.json",
        }))
    }

    /// Without a file no profile has a name.
    pub fn open(path: PathBuf) -> Result<Self> {
        let names = match fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json)
                .with_context(|| format!("{} is damaged", path.display()))?,
            Err(e) if e.kind() == ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Self { path, names })
    }

    /// Profiles are counted from 0. Empty if there is no name.
    pub fn get(&self, profile: u8) -> &str {
        self.names.get(&(profile + 1)).map_or("", String::as_str)
    }

    /// By number from 1.
    pub fn all(&self) -> &BTreeMap<u8, String> {
        &self.names
    }

    /// "2 Browser", or "Profile 2" without a name.
    pub fn label(&self, profile: u8) -> String {
        match self.get(profile).trim() {
            "" => format!("Profile {}", profile + 1),
            name => format!("{} {name}", profile + 1),
        }
    }

    /// Saves it at once. An empty name removes it.
    pub fn set(&mut self, profile: u8, name: &str) -> Result<()> {
        let name: String = name.chars().take(MAX_LEN).collect();
        if name.trim().is_empty() {
            self.names.remove(&(profile + 1));
        } else {
            self.names.insert(profile + 1, name);
        }
        let dir = self.path.parent().context("no directory")?;
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        // Another program never sees half a file.
        let new = self.path.with_extension("new");
        fs::write(&new, serde_json::to_vec_pretty(&self.names)?)
            .and_then(|()| fs::rename(&new, &self.path))
            .with_context(|| format!("writing {}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_names() {
        let dir = std::env::temp_dir().join(format!("kone-names-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("names.json");
        let mut names = Names::open(path.clone()).unwrap();
        assert_eq!(names.label(1), "Profile 2");
        names.set(1, "Browser").unwrap();
        names.set(2, &"я".repeat(30)).unwrap();

        let mut names = Names::open(path.clone()).unwrap();
        assert_eq!((names.get(1), names.get(0)), ("Browser", ""));
        assert_eq!(names.label(1), "2 Browser");
        assert_eq!(names.get(2).chars().count(), MAX_LEN);
        names.set(1, " ").unwrap();
        assert_eq!(Names::open(path.clone()).unwrap().label(1), "Profile 2");

        fs::write(&path, "{").unwrap();
        assert!(Names::open(path).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
