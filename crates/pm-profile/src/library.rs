use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, ensure};

use crate::{CameraProfile, Lut, builtin};

/// A profile, ready to use.
#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    Lut(Lut),
    Camera(CameraProfile),
}

/// One line in the list of profiles.
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileEntry {
    pub name: String,
    pub group: String,
}

/// The built-in looks, and a folder of `.cube` and `.dcp` files the user added.
pub struct ProfileLibrary {
    folder: Option<PathBuf>,
    ready: Mutex<HashMap<String, Option<Arc<Look>>>>,
}

/// Camera profiles are a few hundred KB, and large LUTs a few MB.
const LARGEST_FILE: u64 = 64 << 20;

impl ProfileLibrary {
    /// Only the built-in looks.
    pub fn builtin() -> Self {
        Self { folder: None, ready: Mutex::default() }
    }

    pub fn open(folder: impl Into<PathBuf>) -> Self {
        Self { folder: Some(folder.into()), ready: Mutex::default() }
    }

    fn files(&self) -> Vec<PathBuf> {
        let entries = self.folder.iter().filter_map(|f| std::fs::read_dir(f).ok()).flatten();
        let mut files: Vec<PathBuf> =
            entries.flatten().map(|e| e.path()).filter(|p| kind(p).is_some()).collect();
        files.sort();
        files
    }

    /// Everything on offer, in the order to show it.
    pub fn list(&self) -> Vec<ProfileEntry> {
        let entry =
            |name: &str, group: &str| ProfileEntry { name: name.into(), group: group.into() };
        let mut list: Vec<ProfileEntry> = builtin::names().map(|(n, g)| entry(n, g)).collect();
        for file in self.files() {
            let group = if kind(&file) == Some("dcp") { "Camera profiles" } else { "Your LUTs" };
            list.push(entry(&stem(&file), group));
        }
        list
    }

    /// Finds a profile by name. The result is remembered, so this is quick the
    /// second time. `None` if there is no such profile or it cannot be read.
    pub fn get(&self, name: &str) -> Option<Arc<Look>> {
        let mut ready = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        ready
            .entry(name.to_owned())
            .or_insert_with(|| {
                let file = || self.files().into_iter().find(|f| stem(f) == name);
                let look = builtin::look(name).map(Look::Lut).or_else(|| read(&file()?).ok());
                look.map(Arc::new)
            })
            .clone()
    }

    /// Copies a file into the library and returns its name there.
    pub fn import(&self, path: &Path) -> Result<String> {
        let look = read(path)?;
        let mut name = match &look {
            Look::Camera(profile) if !profile.name.is_empty() => {
                format!("{} {}", profile.camera, profile.name)
            }
            _ => stem(path),
        };
        name = file_name(&name);
        ensure!(builtin::look(&name).is_none(), "“{name}” is the name of a built-in profile");
        let bytes = std::fs::read(path)?;
        self.add(&name, kind(path).unwrap_or("cube"), &bytes)?;
        Ok(name)
    }

    /// Finds a profile by the name another app uses for it. Camera profiles are
    /// listed here with their camera's name in front.
    pub fn named(&self, name: &str) -> Option<String> {
        let suits =
            |entry: &ProfileEntry| entry.name == name || entry.name.ends_with(&format!(" {name}"));
        self.list().into_iter().find(suits).map(|entry| entry.name)
    }

    /// Adds a table that came inside something else, and returns its name here.
    pub fn add_lut(&self, name: &str, lut: &Lut) -> Result<String> {
        let wanted = file_name(name);
        let text = lut.to_cube();
        let mut name = wanted.clone();
        for number in 2.. {
            let taken = self.get(&name);
            // The same table under the same name is already here.
            let file = self.folder.as_ref().map(|f| f.join(format!("{name}.cube")));
            if file.is_some_and(|f| std::fs::read(f).is_ok_and(|old| old == text.as_bytes())) {
                return Ok(name);
            }
            if taken.is_none() {
                break;
            }
            name = format!("{wanted} {number}");
        }
        self.add(&name, "cube", text.as_bytes())?;
        Ok(name)
    }

    fn add(&self, name: &str, kind: &str, bytes: &[u8]) -> Result<()> {
        let folder = self.folder.as_deref().context("there is no profile folder")?;
        std::fs::create_dir_all(folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        let to = folder.join(format!("{name}.{kind}"));
        std::fs::write(&to, bytes).with_context(|| format!("cannot write {}", to.display()))?;
        self.ready.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        Ok(())
    }
}

/// A name without characters that some systems do not allow in files.
fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { ' ' } else { c })
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean.trim_matches(['.', ' ']);
    if clean.is_empty() { "Unnamed".into() } else { clean.chars().take(120).collect() }
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn kind(path: &Path) -> Option<&'static str> {
    let hidden = path.file_name()?.to_string_lossy().starts_with('.');
    let extension = path.extension()?.to_str()?;
    ["cube", "dcp"].into_iter().find(|k| extension.eq_ignore_ascii_case(k)).filter(|_| !hidden)
}

fn read(path: &Path) -> Result<Look> {
    let name = || format!("cannot use {}", path.display());
    let size = std::fs::metadata(path).with_context(name)?.len();
    ensure!(size <= LARGEST_FILE, "{} is too large to be a profile", path.display());
    match kind(path) {
        Some("dcp") => {
            let bytes = std::fs::read(path).with_context(name)?;
            CameraProfile::parse(&bytes).map(Look::Camera).with_context(name)
        }
        Some(_) => {
            let bytes = std::fs::read(path).with_context(name)?;
            Lut::from_cube(&String::from_utf8_lossy(&bytes)).map(Look::Lut).with_context(name)
        }
        None => anyhow::bail!("{} is neither a .cube nor a .dcp file", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_can_be_added_listed_and_used() {
        let root = std::env::temp_dir().join(format!("pm-profiles-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let library = ProfileLibrary::open(root.join("profiles"));
        let builtin = library.list().len();
        assert!(library.get("Vivid").is_some() && library.get("Mine").is_none());

        std::fs::write(root.join("Mine.CUBE"), "LUT_1D_SIZE 2\n1 1 1\n0 0 0\n").unwrap();
        std::fs::write(root.join("cam.dcp"), crate::dcp::tests::sample()).unwrap();
        std::fs::write(root.join("bad.cube"), "nothing").unwrap();
        assert_eq!(library.import(&root.join("Mine.CUBE")).unwrap(), "Mine");
        let camera = library.import(&root.join("cam.dcp")).unwrap();
        assert_eq!(camera, "Canon EOS M50 Mark II Test");
        assert!(library.import(&root.join("bad.cube")).is_err());
        assert!(library.import(&root.join("missing.cube")).is_err());

        assert_eq!(library.list().len(), builtin + 2);
        // It was missing when first asked for, which must not be remembered.
        let Some(Look::Lut(lut)) = library.get("Mine").as_deref().cloned() else { panic!() };
        assert_eq!(lut.sample([1.0, 0.0, 0.0]), [0.0, 1.0, 1.0]);
        assert!(matches!(library.get(&camera).as_deref(), Some(Look::Camera(_))));

        let lut = Lut::from_fn(3, |[r, g, b]| [b, g, r]);
        assert_eq!(library.add_lut("Vivid", &lut).unwrap(), "Vivid 2");
        assert_eq!(library.add_lut("Vivid", &lut).unwrap(), "Vivid 2");
        assert_eq!(library.add_lut("Mine", &lut).unwrap(), "Mine 2");
        assert_eq!(library.named("Test").as_ref(), Some(&camera));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn awkward_names_become_safe_file_names() {
        assert_eq!(file_name("Kodak: Gold/200 *"), "Kodak Gold 200");
        assert_eq!(file_name("../..\\secret"), "secret");
        assert_eq!(file_name("  "), "Unnamed");
    }
}
