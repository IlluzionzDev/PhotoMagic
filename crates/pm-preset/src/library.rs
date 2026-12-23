use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use pm_profile::ProfileLibrary;
use serde::{Deserialize, Serialize};

use crate::{Preset, builtin, read_file};

/// One preset in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub group: String,
    pub preset: Preset,
    /// `None` for those that come with PhotoMagic, which cannot be changed.
    file: Option<PathBuf>,
}

impl Entry {
    /// Tells presets apart, and stays the same between sessions.
    pub fn id(&self) -> String {
        format!("{}/{}", self.group, self.preset.name)
    }

    pub fn is_builtin(&self) -> bool {
        self.file.is_none()
    }
}

/// How the user has arranged their presets.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Arrangement {
    /// The first nine have shortcuts.
    favourites: Vec<String>,
    /// What new photos start with, by camera.
    defaults: std::collections::BTreeMap<String, String>,
}

/// A file that could not be used, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub file: PathBuf,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportReport {
    /// The new presets, by id.
    pub added: Vec<String>,
    /// Settings that had no counterpart, and how many presets used each.
    pub missing: Vec<(String, usize)>,
    pub problems: Vec<Problem>,
}

/// The built-in presets and a folder of the user's own, where each folder
/// inside is a group.
pub struct PresetLibrary {
    folder: Option<PathBuf>,
    entries: Vec<Entry>,
    arrangement: Arrangement,
}

const ARRANGEMENT: &str = "arrangement.json";
/// Where presets go unless told otherwise.
const OWN_GROUP: &str = "My presets";

impl PresetLibrary {
    /// Only the built-in presets.
    pub fn builtin() -> Self {
        Self { folder: None, entries: builtin_entries(), arrangement: Arrangement::default() }
    }

    pub fn open(folder: impl Into<PathBuf>) -> Self {
        let mut library = Self { folder: Some(folder.into()), ..Self::builtin() };
        library.reload();
        library
    }

    /// Reads the folder again. Files that make no sense are left out.
    pub fn reload(&mut self) {
        self.entries = builtin_entries();
        let Some(folder) = &self.folder else { return };
        let read = |path: &Path| std::fs::read(path).ok();
        self.arrangement = read(&folder.join(ARRANGEMENT))
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        for group in listed(folder).into_iter().filter(|p| p.is_dir()) {
            let name = file_name(&group);
            for file in listed(&group).into_iter().filter(|p| has_extension(p, "json")) {
                let preset = read(&file).and_then(|t| serde_json::from_slice::<Preset>(&t).ok());
                if let Some(preset) = preset {
                    self.entries.push(Entry { group: name.clone(), preset, file: Some(file) });
                }
            }
        }
        // The user's own come first, then alphabetical. Case does not matter.
        self.entries.sort_by_cached_key(|e| {
            let order = |s: &str| s.to_lowercase();
            (e.is_builtin(), order(&e.group), !e.is_builtin(), order(&e.preset.name))
        });
        let place = |e: &Entry| {
            let shipped = builtin_entries();
            shipped.iter().position(|b| b.id() == e.id()).unwrap_or(0)
        };
        // Built-in ones keep the order they were written in.
        let start = self.entries.partition_point(|e| !e.is_builtin());
        self.entries[start..].sort_by_cached_key(place);
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn find(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id() == id)
    }

    /// Groups the user can add to.
    pub fn groups(&self) -> Vec<String> {
        let own = self.entries.iter().filter(|e| !e.is_builtin()).map(|e| e.group.clone());
        let mut groups: Vec<String> = std::iter::once(OWN_GROUP.to_owned()).chain(own).collect();
        groups.sort_by_key(|g| g.to_lowercase());
        groups.dedup();
        groups
    }

    /// Saves a preset, replacing the user's own one of the same name in the same
    /// group. Returns its id.
    pub fn save(&mut self, group: &str, preset: &Preset) -> Result<String> {
        ensure!(!preset.name.trim().is_empty(), "the preset needs a name");
        let group = safe(if group.trim().is_empty() { OWN_GROUP } else { group });
        let folder = self.folder.as_deref().context("there is no preset folder")?.join(&group);
        let taken = |e: &&Entry| e.group == group && e.preset.name == preset.name;
        let old = self.entries.iter().find(taken).and_then(|e| e.file.clone());
        let file = old.unwrap_or_else(|| free(&folder, &safe(&preset.name)));
        write(&file, &serde_json::to_vec_pretty(preset)?)?;
        self.reload();
        Ok(format!("{group}/{}", preset.name))
    }

    /// Changes a preset's name or group. Favourites and defaults follow it.
    pub fn rename(&mut self, id: &str, group: &str, name: &str) -> Result<String> {
        let entry = self.find(id).context("there is no such preset")?.clone();
        let old = entry.file.context("built-in presets cannot be changed")?;
        let wanted = format!("{}/{name}", safe(group));
        if wanted == id {
            return Ok(wanted);
        }
        ensure!(self.find(&wanted).is_none(), "there is already a preset called “{name}”");
        let new = self.save(group, &Preset { name: name.to_owned(), ..entry.preset })?;
        std::fs::remove_file(&old).with_context(|| format!("cannot remove {}", old.display()))?;
        let follow = |saved: &mut String| {
            if saved == id {
                *saved = new.clone();
            }
        };
        self.arrangement.favourites.iter_mut().for_each(follow);
        self.arrangement.defaults.values_mut().for_each(follow);
        self.save_arrangement()?;
        self.reload();
        Ok(new)
    }

    /// Removes one of the user's presets and returns it, so that this can be
    /// undone by saving it again.
    pub fn remove(&mut self, id: &str) -> Result<Entry> {
        let entry = self.find(id).context("there is no such preset")?.clone();
        let file = entry.file.as_ref().context("built-in presets cannot be removed")?;
        std::fs::remove_file(file).with_context(|| format!("cannot remove {}", file.display()))?;
        self.reload();
        Ok(entry)
    }

    /// Favourites that still exist, in the user's order.
    pub fn favourites(&self) -> Vec<&Entry> {
        self.arrangement.favourites.iter().filter_map(|id| self.find(id)).collect()
    }

    pub fn is_favourite(&self, id: &str) -> bool {
        self.arrangement.favourites.iter().any(|f| f == id)
    }

    pub fn toggle_favourite(&mut self, id: &str) -> Result<()> {
        if self.is_favourite(id) {
            self.arrangement.favourites.retain(|f| f != id);
        } else {
            self.arrangement.favourites.push(id.to_owned());
        }
        self.save_arrangement()
    }

    /// What photos from a camera start with, if the user has chosen something.
    /// Whether new photos from any camera start with a preset.
    pub fn has_defaults(&self) -> bool {
        !self.arrangement.defaults.is_empty()
    }

    pub fn default_for(&self, camera: &str) -> Option<&Entry> {
        self.find(self.arrangement.defaults.get(camera)?)
    }

    pub fn set_default(&mut self, camera: &str, id: Option<&str>) -> Result<()> {
        match id {
            Some(id) => self.arrangement.defaults.insert(camera.to_owned(), id.to_owned()),
            None => self.arrangement.defaults.remove(camera),
        };
        self.save_arrangement()
    }

    fn save_arrangement(&self) -> Result<()> {
        let folder = self.folder.as_deref().context("there is no preset folder")?;
        write(&folder.join(ARRANGEMENT), &serde_json::to_vec_pretty(&self.arrangement)?)
    }

    /// Adds presets from files and from everything inside folders.
    /// Colour tables inside them become profiles.
    pub fn import(&mut self, paths: &[PathBuf], profiles: &ProfileLibrary) -> ImportReport {
        let mut report = ImportReport::default();
        let mut missing = std::collections::BTreeMap::<String, usize>::new();
        for file in paths.iter().flat_map(|p| preset_files(p)) {
            let result = read_file(&file).and_then(|mut found| {
                if let Some((name, table)) = found.profile.take() {
                    let ours = match &table {
                        Some(lut) => Some(profiles.add_lut(&name, lut)?),
                        None => profiles.named(&name),
                    };
                    match ours {
                        Some(ours) => {
                            let value = serde_json::json!({ "name": ours });
                            found.preset.settings.0.insert("profile".into(), value);
                        }
                        None => found.missing.push(format!("The profile “{name}”")),
                    }
                    let useless = found.preset.settings.is_empty();
                    ensure!(!useless, "it only asks for the profile “{name}”, which is not here");
                }
                let group = found.group.take().unwrap_or_default();
                let group = safe(if group.trim().is_empty() { OWN_GROUP } else { &group });
                // Two different presets can share a name. Keep both.
                let name = found.preset.name.clone();
                let mut number = 2;
                while self
                    .find(&format!("{group}/{}", found.preset.name))
                    .is_some_and(|e| e.is_builtin() || e.preset.settings != found.preset.settings)
                {
                    found.preset.name = format!("{name} {number}");
                    number += 1;
                }
                let id = format!("{group}/{}", found.preset.name);
                if self.find(&id).is_none() {
                    let folder = self.folder.as_deref().context("there is no preset folder")?;
                    let folder = folder.join(&group);
                    let path = free(&folder, &safe(&found.preset.name));
                    write(&path, &serde_json::to_vec_pretty(&found.preset)?)?;
                    // Listed properly by the `reload` below.
                    self.entries.push(Entry { group, preset: found.preset, file: Some(path) });
                }
                Ok((id, found.missing))
            });
            match result {
                Ok((id, names)) => {
                    report.added.push(id);
                    names.into_iter().for_each(|name| *missing.entry(name).or_default() += 1);
                }
                Err(e) => report.problems.push(Problem { file, reason: format!("{e:#}") }),
            }
        }
        report.missing = missing.into_iter().collect();
        report.missing.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        self.reload();
        report
    }
}

fn builtin_entries() -> Vec<Entry> {
    builtin::all()
        .into_iter()
        .map(|(group, preset)| Entry { group: group.into(), preset, file: None })
        .collect()
}

/// What is in a folder, apart from hidden files, in a steady order.
fn listed(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut paths: Vec<PathBuf> = entries.map(|e| e.path()).collect();
    paths.retain(|p| !file_name(p).starts_with('.'));
    paths.sort();
    paths
}

fn preset_files(path: &Path) -> Vec<PathBuf> {
    fn gather(folder: &Path, depth: usize, files: &mut Vec<PathBuf>) {
        for path in listed(folder) {
            // Links could lead round in circles.
            if path.is_symlink() {
                continue;
            }
            if path.is_dir() && depth < 8 {
                gather(&path, depth + 1, files);
            } else if has_extension(&path, "xmp") || has_extension(&path, "lrtemplate") {
                files.push(path);
            }
        }
    }
    if !path.is_dir() {
        return vec![path.to_owned()];
    }
    let mut files = Vec::new();
    gather(path, 0, &mut files);
    files
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn has_extension(path: &Path, wanted: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(wanted))
}

/// A name that every system accepts for a file or folder.
fn safe(name: &str) -> String {
    let allowed = |c: char| !(c.is_control() || r#"/\:*?"<>|"#.contains(c));
    let clean: String = name.chars().map(|c| if allowed(c) { c } else { ' ' }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = clean.trim_matches(['.', ' ']).chars().take(100).collect();
    if short.is_empty() { "Unnamed".into() } else { short }
}

/// A file name that is not taken. Names that differ only in odd characters or
/// capitals can end up the same.
fn free(folder: &Path, name: &str) -> PathBuf {
    let first = folder.join(format!("{name}.json"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| folder.join(format!("{name} ({n}).json")))
        .find(|p| !p.exists())
        .expect("some number is always free")
}

/// Written under another name first, so a file is never half finished.
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let steps = || -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(&temporary, path)
    };
    steps().map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        anyhow::Error::from(e).context(format!("cannot write {}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_edit::{Group, Patch, Settings};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let folder =
                std::env::temp_dir().join(format!("pm-preset-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn preset(name: &str, exposure: f32) -> Preset {
        let settings = Settings { exposure, ..Default::default() };
        Preset::new(name, Patch::copy(&settings, &[Group::Light]))
    }

    #[test]
    fn presets_can_be_saved_renamed_and_removed() {
        let scratch = Scratch::new("save");
        let mut library = PresetLibrary::open(&scratch.0);
        let shipped = library.entries().len();
        let id = library.save("", &preset("Bright / airy", 1.0)).unwrap();
        assert_eq!(id, "My presets/Bright / airy");
        // Saving again updates it.
        library.save("My presets", &preset("Bright / airy", 2.0)).unwrap();
        assert_eq!(library.entries().len(), shipped + 1);
        library.toggle_favourite(&id).unwrap();
        library.set_default("Canon EOS M50", Some(&id)).unwrap();

        let moved = library.rename(&id, "Weddings", "Airy").unwrap();
        let mut again = PresetLibrary::open(&scratch.0);
        assert!(again.find(&id).is_none());
        assert_eq!(again.favourites()[0].id(), moved);
        let entry = again.default_for("Canon EOS M50").unwrap();
        assert_eq!(entry.preset.apply(&Settings::default(), 1.0, None).exposure, 2.0);
        assert_eq!(again.groups(), ["My presets", "Weddings"]);

        let removed = again.remove(&moved).unwrap();
        assert!(again.find(&moved).is_none() && again.favourites().is_empty());
        // Putting it back restores its star too.
        again.save(&removed.group, &removed.preset).unwrap();
        assert!(again.is_favourite(&moved) && again.favourites().len() == 1);
    }

    #[test]
    fn built_in_presets_cannot_be_lost() {
        let scratch = Scratch::new("builtin");
        let mut library = PresetLibrary::open(&scratch.0);
        let id = library.entries()[0].id();
        assert!(library.entries()[0].is_builtin());
        assert!(library.remove(&id).is_err() && library.rename(&id, "a", "b").is_err());
        assert!(library.find(&id).is_some());
    }

    #[test]
    fn importing_twice_adds_nothing_and_different_presets_are_both_kept() {
        let scratch = Scratch::new("import");
        let source = scratch.0.join("source/Film");
        std::fs::create_dir_all(&source).unwrap();
        let template = |title: &str, value: &str| {
            format!("s = {{ title = \"{title}\", value = {{ settings = {{ {value} }} }} }}")
        };
        std::fs::write(source.join("a.lrtemplate"), template("Gold", "Exposure2012 = 1")).unwrap();
        std::fs::write(source.join("b.lrtemplate"), template("Gold", "Exposure2012 = 2")).unwrap();
        std::fs::write(source.join("c.lrtemplate"), template("Odd", "Moire = 3, Vibrance = 1"))
            .unwrap();
        std::fs::write(source.join("bad.xmp"), "nonsense").unwrap();
        std::fs::write(source.join("notes.txt"), "not a preset").unwrap();
        let mut library = PresetLibrary::open(scratch.0.join("presets"));
        let shipped = library.entries().len();
        for _ in 0..2 {
            let report = library.import(&[scratch.0.join("source")], &ProfileLibrary::builtin());
            assert_eq!(report.added, ["Film/Gold", "Film/Gold 2", "Film/Odd"]);
            assert_eq!(report.missing, [("Moire".to_owned(), 1)]);
            assert!(report.problems.len() == 1 && report.problems[0].file.ends_with("bad.xmp"));
            assert_eq!(library.entries().len(), shipped + 3);
        }
    }
}
