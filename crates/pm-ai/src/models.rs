//! Which models there are, where they come from, and where they are kept.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::Report;
use crate::download::fetch;

/// What a model makes possible. Each is a download of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Skill {
    Denoise,
    Sky,
    People,
    Objects,
    Depth,
    Remove,
    Cull,
}

/// One file of a model. The checksum makes sure that it is exactly the one that
/// PhotoMagic was tested with.
#[derive(Clone, Copy, Debug)]
pub(crate) struct File {
    pub name: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

#[derive(Debug)]
pub struct Model {
    pub skill: Skill,
    pub title: &'static str,
    /// What it is for, in a few words.
    pub about: &'static str,
    /// The models inside and who made them.
    pub by: &'static str,
    pub licence: &'static str,
    /// Where to read more.
    pub home: &'static str,
    pub(crate) files: &'static [File],
}

impl Model {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }

    /// Changes whenever the model does.
    pub(crate) fn version(&self) -> &'static str {
        self.files[0].sha256
    }
}

macro_rules! file {
    ($name:literal, $bytes:literal, $sha256:literal, $($url:literal),+) => {
        File { name: $name, url: concat!($($url),+), bytes: $bytes, sha256: $sha256 }
    };
}

macro_rules! sam {
    ($name:literal, $bytes:literal, $sha256:literal) => {
        file!(
            $name,
            $bytes,
            $sha256,
            "https://huggingface.co/onnx-community/sam2.1-hiera-tiny-ONNX/resolve/",
            "b9034919d2d898944252ac8984061e0efa48ed21/onnx/",
            $name
        )
    };
}

/// Only models that anyone may use and pass on, whatever for: MIT or Apache-2.0.
static ALL: [Model; 7] = [
    Model {
        skill: Skill::Denoise,
        title: "Denoise",
        about: "removes noise from RAW photos and keeps the detail",
        by: "TreeNet Denoise by rymuelle (RawForge)",
        licence: "MIT",
        home: "https://github.com/rymuelle/RawForge",
        files: &[file!(
            "treenet.onnx",
            10_073_980,
            "76a07047a33dba3fa27330cec483b43bb57ecb1c1f10db8d979355ce110e34c9",
            "https://github.com/rymuelle/RawForge/releases/download/",
            "onnx_v1.0.0/ShadowWeightedL1.onnx"
        )],
    },
    Model {
        skill: Skill::Sky,
        title: "Sky",
        about: "finds the sky",
        by: "Sky segmentation by xiongzhu666, a U²-Net",
        licence: "MIT",
        home: "https://github.com/xiongzhu666/Sky-Segmentation-and-Post-processing",
        files: &[file!(
            "sky.onnx",
            175_997_079,
            "ab9c34c64c3d821220a2886a4a06da4642ffa14d5b30e8d5339056a089aa1d39",
            "https://huggingface.co/JianyuanWang/skyseg/resolve/",
            "3ba8c6df1d9ba9ff26f637c7ba9568ac11a9aa7f/skyseg.onnx"
        )],
    },
    Model {
        skill: Skill::People,
        title: "People",
        about: "finds people, their skin, hair and clothes, and subjects",
        by: "D-FINE by Yansong Peng and others, and MediaPipe by Google",
        licence: "Apache-2.0",
        home: "https://github.com/Peterande/D-FINE",
        files: &[
            file!(
                "people.onnx",
                15_258_358,
                "0f684f409618ee8a822410e754a29caa817d1aa16283ce89cad936d0a48e2f35",
                "https://huggingface.co/onnx-community/dfine_n_coco-ONNX/resolve/",
                "380d2839c327efaf65dd0fe0c2c10ab7fadd5473/onnx/model.onnx"
            ),
            file!(
                "parts.onnx",
                16_454_497,
                "13961350bb2099688eb96182ffe26f24eb12c77b1df278a2ec95bbdc923136e1",
                "https://huggingface.co/FreeHugsForRobots/ps-skin-seg/resolve/",
                "f3a72025451688fb893083991fdfd4562814a4dd/selfie_multiclass_256x256.onnx"
            ),
        ],
    },
    Model {
        skill: Skill::Objects,
        title: "Objects",
        about: "selects whatever you point at, and subjects",
        by: "Segment Anything 2.1 (tiny) by Meta",
        licence: "Apache-2.0",
        home: "https://github.com/facebookresearch/sam2",
        files: &[
            sam!(
                "vision_encoder.onnx",
                354_238,
                "4f30aacd3aaefbca81a0b7fe4c1fc96345570ea0a6f80ced599493d1b3be2e8c"
            ),
            sam!(
                "vision_encoder.onnx_data",
                134_084_864,
                "e83df9866a5afe68ea7f0f721f18f65137fc3acbf0da1c74e946d363e09c69cc"
            ),
            sam!(
                "prompt_encoder_mask_decoder.onnx",
                213_114,
                "874414704c5d686db7d206a35f6e15d26563d50c8c4468fccc6739bd7e491dcf"
            ),
            sam!(
                "prompt_encoder_mask_decoder.onnx_data",
                20_958_208,
                "e9874d900dd4134ed60eab1e97910327c2419e0b2954485d8fd6e7f1a1470f47"
            ),
        ],
    },
    Model {
        skill: Skill::Depth,
        title: "Depth",
        about: "tells near from far, for depth masks and lens blur",
        by: "Depth Anything V2 (small) by Lihe Yang and others",
        licence: "Apache-2.0",
        home: "https://github.com/DepthAnything/Depth-Anything-V2",
        files: &[file!(
            "depth.onnx",
            99_060_839,
            "afb6a5c28f3b6bf1618c6e43f02073ef9dfdc70e937502d51603e57b0a1df10c",
            "https://huggingface.co/onnx-community/depth-anything-v2-small/resolve/",
            "4472b7362082ad9968fee890ca0f1e5aca36b93d/onnx/model.onnx"
        )],
    },
    Model {
        skill: Skill::Remove,
        title: "Remove",
        about: "fills the place of things you brush away",
        by: "LaMa by Roman Suvorov and others (Samsung AI)",
        licence: "Apache-2.0",
        home: "https://github.com/advimman/lama",
        files: &[file!(
            "lama.onnx",
            208_044_816,
            "1faef5301d78db7dda502fe59966957ec4b79dd64e16f03ed96913c7a4eb68d6",
            "https://huggingface.co/Carve/LaMa-ONNX/resolve/",
            "c3c0c9e468934d62e79c329e35d82dd09ff8c444/lama_fp32.onnx"
        )],
    },
    Model {
        skill: Skill::Cull,
        title: "Culling",
        about: "finds faces, and whether their eyes are open",
        by: "YuNet by Shiqi Yu, and OCEC by Katsuya Hyodo",
        licence: "MIT",
        home: "https://github.com/PINTO0309/OCEC",
        files: &[
            file!(
                "faces.onnx",
                229_738,
                "ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0",
                "https://github.com/opencv/opencv_zoo/raw/",
                "26cc381e4d2594bb9f47a26eb8fd96c94a13660d/models/face_detection_yunet/",
                "face_detection_yunet_2026may.onnx"
            ),
            file!(
                "eyes.onnx",
                1_693_332,
                "810cf02f9c5a933fde688285aaf4548be0355092bcacbf3ee256ccfd01df6f6e",
                "https://github.com/PINTO0309/OCEC/releases/download/onnx/ocec_m.onnx"
            ),
        ],
    },
];

impl Skill {
    pub fn model(self) -> &'static Model {
        ALL.iter().find(|m| m.skill == self).expect("every skill has a model")
    }

    /// By the name of its folder, which is also what the command line calls it.
    pub fn named(name: &str) -> Option<Self> {
        ALL.iter().map(|m| m.skill).find(|skill| skill.folder() == name)
    }

    pub fn folder(self) -> &'static str {
        match self {
            Self::Denoise => "denoise",
            Self::Sky => "sky",
            Self::People => "people",
            Self::Objects => "objects",
            Self::Depth => "depth",
            Self::Remove => "remove",
            Self::Cull => "cull",
        }
    }
}

/// The models on this computer.
#[derive(Clone, Debug)]
pub struct Models {
    folder: PathBuf,
}

impl Models {
    /// Each model gets a folder of its own inside this one.
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    pub fn all() -> &'static [Model] {
        &ALL
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn path(&self, skill: Skill, file: &str) -> PathBuf {
        self.folder.join(skill.folder()).join(file)
    }

    /// Whether all of it is here. Files only get their name once they have been
    /// checked, so a look at their size is enough.
    pub fn has(&self, skill: Skill) -> bool {
        skill.model().files.iter().all(|file| {
            let there = std::fs::metadata(self.path(skill, file.name));
            there.is_ok_and(|m| m.len() == file.bytes)
        })
    }

    /// Downloads what is missing. It carries on where an earlier try has stopped.
    pub fn fetch(&self, skill: Skill, report: Report<'_>) -> Result<()> {
        let model = skill.model();
        std::fs::create_dir_all(self.folder.join(skill.folder()))
            .context("the folder for models could not be made")?;
        let mut before = 0;
        for file in model.files {
            let progress = |bytes: u64| report((before + bytes) as f32 / model.bytes() as f32);
            fetch(file, &self.path(skill, file.name), &progress)?;
            before += file.bytes;
        }
        report(1.0)
    }

    /// The folder for what a graphics chip makes of a model, for inputs of these
    /// sizes. Another version of the model gets another one, as the chip itself
    /// cannot tell them apart.
    pub(crate) fn prepared(&self, skill: Skill, file: &str, sizes: &[(&str, i64)]) -> PathBuf {
        let version = skill.model().files.iter().find(|f| f.name == file).map(prepared);
        let sizes: String = sizes.iter().map(|(_, size)| format!("-{size}")).collect();
        let version = version.unwrap_or_else(|| "prepared-unknown".into());
        self.path(skill, &format!("{version}{sizes}"))
    }

    /// The folders that a graphics chip has filled for a model, also those of
    /// versions that are gone.
    fn all_prepared(&self, skill: Skill) -> impl Iterator<Item = (PathBuf, String)> {
        let folders = std::fs::read_dir(self.folder.join(skill.folder())).into_iter().flatten();
        let named = folders.flatten().map(|f| (f.path(), f.file_name().to_string_lossy().into()));
        named.filter(|(_, name): &(_, String)| name == "prepared" || name.starts_with("prepared-"))
    }

    /// Deletes what earlier versions have downloaded or made and this one has no
    /// use for.
    pub fn tidy(&self) {
        let folder = self.folder.join("subject");
        let _ = std::fs::remove_file(folder.join("isnet.onnx"));
        // Only if there is nothing else in it.
        let _ = std::fs::remove_dir(folder);
        for model in ALL.iter() {
            let current: Vec<String> = model.files.iter().map(prepared).collect();
            for (path, name) in self.all_prepared(model.skill) {
                if !current.iter().any(|c| name.starts_with(&format!("{c}-"))) {
                    let _ = std::fs::remove_dir_all(path);
                }
            }
        }
    }

    pub fn delete(&self, skill: Skill) -> Result<()> {
        for file in skill.model().files {
            let path = self.path(skill, file.name);
            for path in [crate::download::unfinished(&path), path] {
                match std::fs::remove_file(&path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(e).with_context(|| format!("cannot delete {}", path.display()));
                    }
                    _ => {}
                }
            }
        }
        for (path, _) in self.all_prepared(skill) {
            let _ = std::fs::remove_dir_all(path);
        }
        Ok(())
    }
}

/// How the folders begin that hold what a graphics chip made of this file.
fn prepared(file: &File) -> String {
    format!("prepared-{}", &file.sha256[..12])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_model_is_complete_and_free_to_use() {
        for model in Models::all() {
            assert!(["MIT", "Apache-2.0"].contains(&model.licence), "{}", model.title);
            assert!(!model.files.is_empty());
            for file in model.files {
                assert!(file.url.starts_with("https://"), "{}", file.name);
                assert_eq!(file.sha256.len(), 64, "{}", file.name);
                // An address that always leads to the same file.
                assert!(!file.url.contains("/main/"), "{}", file.name);
            }
            assert_eq!(model.skill.model().title, model.title);
            assert_eq!(Skill::named(model.skill.folder()), Some(model.skill));
        }
    }

    #[test]
    fn what_a_chip_made_of_a_model_goes_with_it() {
        let scratch = crate::scratch::Folder::new("prepared");
        let models = Models::new(scratch.0.clone());
        let wide = models.prepared(Skill::Cull, "faces.onnx", &[("height", 864), ("width", 1280)]);
        let tall = models.prepared(Skill::Cull, "faces.onnx", &[("height", 1280), ("width", 864)]);
        // Each size has a folder of its own, as has each model.
        assert_ne!(wide, tall);
        assert_ne!(
            wide,
            models.prepared(Skill::Cull, "eyes.onnx", &[("height", 864), ("width", 1280)])
        );
        let folder = scratch.0.join("cull");
        assert_eq!(wide.parent(), Some(&*folder));
        // Of an earlier version of the app, of a model that has changed since,
        // and something that is none of our business.
        let (old, older) = (folder.join("prepared"), folder.join("prepared-0123456789ab-864-1280"));
        let other = folder.join("prepared by me");
        for path in [&wide, &tall, &old, &older, &other] {
            std::fs::create_dir_all(path).unwrap();
            std::fs::write(path.join("model"), "compiled").unwrap();
        }
        models.tidy();
        assert!(wide.exists() && tall.exists() && other.exists());
        assert!(!old.exists() && !older.exists());
        models.delete(Skill::Cull).unwrap();
        assert!(!wide.exists() && !tall.exists() && other.exists());
    }

    #[test]
    fn a_model_that_is_no_longer_used_goes() {
        let scratch = crate::scratch::Folder::new("tidy");
        let folder = scratch.0.join("subject");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("isnet.onnx"), "old").unwrap();
        let models = Models::new(scratch.0.clone());
        std::fs::write(folder.join("mine.txt"), "not from here").unwrap();
        models.tidy();
        assert!(!folder.join("isnet.onnx").exists() && folder.join("mine.txt").exists());
        std::fs::remove_file(folder.join("mine.txt")).unwrap();
        models.tidy();
        assert!(!folder.exists());
    }
}
