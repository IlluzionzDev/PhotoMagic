//! ONNX Runtime behind an interface of our own, so that it could be replaced.
//!
//! Most models only run once for a photo, and for those the processor is quickest
//! everywhere: preparing one for a graphics chip takes longer than running it. Only
//! work with many equal pieces is worth handing over.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::Result;
use half::f16;

use crate::{Models, Skill};

/// How long a model stays in memory after its last use.
const IDLE: Duration = Duration::from_secs(45);

/// How many skills have their models in memory at the same time. Some need more
/// than a gigabyte.
const AT_ONCE: usize = 2;

/// Numbers that go in, with how they are arranged.
pub(crate) enum Data {
    Float(Vec<f32>),
    Half(Vec<f16>),
    Whole(Vec<i64>),
}

pub(crate) struct Tensor {
    pub shape: Vec<i64>,
    pub data: Data,
}

impl Tensor {
    pub fn float(shape: &[i64], data: Vec<f32>) -> Self {
        Self { shape: shape.to_vec(), data: Data::Float(data) }
    }

    pub fn half(shape: &[i64], data: Vec<f16>) -> Self {
        Self { shape: shape.to_vec(), data: Data::Half(data) }
    }

    pub fn whole(shape: &[i64], data: Vec<i64>) -> Self {
        Self { shape: shape.to_vec(), data: Data::Whole(data) }
    }
}

/// Numbers that come out.
pub(crate) struct Answer {
    pub shape: Vec<usize>,
    pub values: Vec<f32>,
}

/// Where a model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Processor,
    /// The graphics chip, or one made for this. The sizes that the model leaves
    /// open have to be known.
    Chip(&'static [(&'static str, i64)]),
}

/// Whose models to forget before those of another skill are loaded: whatever was
/// used the longest time ago. What is at work right now stays.
fn to_forget(loaded: impl Iterator<Item = (Skill, Instant, bool)>, wanted: Skill) -> Vec<Skill> {
    let mut others: Vec<(Skill, Instant, bool)> = Vec::new();
    for (skill, used, is_busy) in loaded.filter(|(skill, ..)| *skill != wanted) {
        match others.iter_mut().find(|(other, ..)| *other == skill) {
            Some(known) => (known.1, known.2) = (known.1.max(used), known.2 | is_busy),
            None => others.push((skill, used, is_busy)),
        }
    }
    let too_many = (others.len() + 1).saturating_sub(AT_ONCE);
    others.retain(|(_, _, is_busy)| !is_busy);
    others.sort_unstable_by_key(|(_, used, _)| *used);
    others.into_iter().take(too_many).map(|(skill, ..)| skill).collect()
}

/// Loads models, and keeps those used last.
pub struct Runtime {
    models: Models,
    loaded: Mutex<Vec<Loaded>>,
}

struct Loaded {
    skill: Skill,
    path: PathBuf,
    place: Place,
    used: Instant,
    net: Arc<Mutex<Net>>,
}

impl Runtime {
    pub fn new(models: Models) -> Self {
        Self { models, loaded: Mutex::default() }
    }

    pub fn models(&self) -> &Models {
        &self.models
    }

    fn loaded(&self) -> MutexGuard<'_, Vec<Loaded>> {
        self.loaded.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Forgets models that nobody has used for a while. They need a lot of memory.
    pub fn tidy(&self) {
        self.loaded().retain(|l| l.used.elapsed() < IDLE || Arc::strong_count(&l.net) > 1);
    }

    /// Forgets all that is not at work right now.
    pub fn clear(&self) {
        self.loaded().retain(|l| Arc::strong_count(&l.net) > 1);
    }

    pub(crate) fn open(&self, skill: Skill, file: &str, place: Place) -> Result<Arc<Mutex<Net>>> {
        let path = self.models.path(skill, file);
        self.tidy();
        let mut loaded = self.loaded();
        if let Some(known) = loaded.iter_mut().find(|l| l.path == path && l.place == place) {
            known.used = Instant::now();
            return Ok(known.net.clone());
        }
        anyhow::ensure!(
            self.models.has(skill),
            "“{}” has to be downloaded first",
            skill.model().title
        );
        let known = loaded.iter().map(|l| (l.skill, l.used, Arc::strong_count(&l.net) > 1));
        let old = to_forget(known, skill);
        loaded.retain(|l| !old.contains(&l.skill));
        let net = Arc::new(Mutex::new(Net::open(&path, place)?));
        loaded.push(Loaded { skill, path, place, used: Instant::now(), net: net.clone() });
        Ok(net)
    }

    /// Runs a model once, on the processor.
    pub(crate) fn run(
        &self,
        skill: Skill,
        file: &str,
        inputs: Vec<(&str, Tensor)>,
        wanted: &[&str],
    ) -> Result<Vec<Answer>> {
        let net = self.open(skill, file, Place::Processor)?;
        let mut net = net.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        net.run(inputs, wanted)
    }
}

#[cfg(feature = "runtime")]
pub(crate) use with_runtime::Net;
#[cfg(not(feature = "runtime"))]
pub(crate) use without_runtime::Net;

#[cfg(feature = "runtime")]
mod with_runtime {
    use std::sync::OnceLock;

    use anyhow::{Context, anyhow, ensure};
    use ort::environment::Environment;
    use ort::session::builder::{AutoDevicePolicy, GraphOptimizationLevel, SessionBuilder};
    use ort::session::{Session, SessionInputValue};
    use ort::value::{DynValue, Tensor as Value, TensorElementType};

    use super::*;

    fn environment() -> Result<&'static Environment> {
        static ONLY: OnceLock<Result<Environment, String>> = OnceLock::new();
        // On Windows it would otherwise report to Microsoft how it is used.
        let start = || ort::init().with_telemetry(false).build().map_err(|e| e.to_string());
        ONLY.get_or_init(start).as_ref().map_err(|e| anyhow!("{e}"))
    }

    pub(crate) struct Net(Session);

    fn said(error: impl std::fmt::Display) -> anyhow::Error {
        anyhow!("{error}")
    }

    impl Net {
        pub fn open(path: &Path, place: Place) -> Result<Self> {
            // Some of the processor is left for whoever keeps on editing.
            let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
            let builder = Session::builder(environment()?).map_err(said)?;
            let mut builder = builder
                .with_optimization_level(GraphOptimizationLevel::Level3)
                .map_err(said)?
                // Nothing but the processor unless we ask for it.
                .with_auto_device(AutoDevicePolicy::PreferCPU)
                .map_err(said)?
                .with_intra_threads((cores * 5 / 8).max(1))
                .map_err(said)?
                // Threads that wait should not keep the processor busy.
                .with_intra_op_spinning(false)
                .map_err(said)?;
            if let Place::Chip(sizes) = place {
                for (name, size) in sizes {
                    builder = builder.with_dimension_override(name, *size).map_err(said)?;
                }
                builder = on_chip(builder, path)?;
            }
            let session = builder.commit_from_file(path).map_err(said);
            Ok(Self(session.context("the model could not be loaded")?))
        }

        /// `wanted` are the names of the numbers to bring back.
        pub fn run(&mut self, inputs: Vec<(&str, Tensor)>, wanted: &[&str]) -> Result<Vec<Answer>> {
            let mut values: Vec<(String, SessionInputValue<'_>)> = Vec::new();
            for (name, Tensor { shape, data }) in inputs {
                let value: DynValue = match data {
                    Data::Float(v) => Value::from_array((shape, v))?.into_dyn(),
                    Data::Half(v) => Value::from_array((shape, v))?.into_dyn(),
                    Data::Whole(v) => Value::from_array((shape, v))?.into_dyn(),
                };
                values.push((name.to_owned(), value.into()));
            }
            let outputs = self.0.run(values).map_err(said).context("the model has failed")?;
            let read = |name: &&str| {
                let value = outputs.get(name).with_context(|| format!("no answer for {name}"))?;
                let kind = value.dtype().tensor_type();
                let (shape, values) = if kind == Some(TensorElementType::Float16) {
                    let (shape, values) = value.try_extract_tensor::<f16>()?;
                    (shape, values.iter().map(|v| v.to_f32()).collect())
                } else {
                    let (shape, values) = value.try_extract_tensor::<f32>()?;
                    (shape, values.to_vec())
                };
                let shape: Vec<usize> = shape.iter().map(|d| *d as usize).collect();
                ensure!(shape.iter().product::<usize>() == values.len(), "an incomplete answer");
                Ok(Answer { shape, values })
            };
            wanted.iter().map(read).collect()
        }
    }

    #[cfg(target_os = "macos")]
    fn on_chip(builder: SessionBuilder, path: &Path) -> Result<SessionBuilder> {
        use ort::ep::coreml::{ComputeUnits, CoreML, ModelFormat};
        // Preparing the model takes seconds, but only the first time.
        let prepared = path.with_file_name("prepared");
        std::fs::create_dir_all(&prepared)?;
        let provider = CoreML::default()
            .with_compute_units(ComputeUnits::CPUAndGPU)
            .with_model_format(ModelFormat::MLProgram)
            .with_static_input_shapes(true)
            .with_model_cache_dir(prepared.display())
            .build();
        builder.with_execution_providers([provider.error_on_failure()]).map_err(said)
    }

    #[cfg(windows)]
    fn on_chip(builder: SessionBuilder, _: &Path) -> Result<SessionBuilder> {
        let provider = ort::ep::directml::DirectML::default().build();
        // DirectML cannot work with these.
        let builder = builder.with_memory_pattern(false).map_err(said)?;
        let builder = builder.with_parallel_execution(false).map_err(said)?;
        builder.with_execution_providers([provider.error_on_failure()]).map_err(said)
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn on_chip(_: SessionBuilder, _: &Path) -> Result<SessionBuilder> {
        anyhow::bail!("only the processor can do this here")
    }
}

/// For systems that ONNX Runtime does not support.
#[cfg(not(feature = "runtime"))]
mod without_runtime {
    use super::*;

    pub(crate) struct Net;

    impl Net {
        pub fn open(_: &Path, _: Place) -> Result<Self> {
            anyhow::bail!("this version of PhotoMagic was made without AI tools")
        }

        pub fn run(&mut self, _: Vec<(&str, Tensor)>, _: &[&str]) -> Result<Vec<Answer>> {
            anyhow::bail!("this version of PhotoMagic was made without AI tools")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_few_models_stay_in_memory() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let forget =
            |loaded: &[(Skill, Instant, bool)], wanted| to_forget(loaded.iter().copied(), wanted);
        assert!(forget(&[(Skill::Sky, at(1), false)], Skill::Depth).is_empty());
        // By its last use, whichever of its files that was.
        let two = [
            (Skill::People, at(1), false),
            (Skill::Sky, at(2), false),
            (Skill::People, at(3), false),
        ];
        assert_eq!(forget(&two, Skill::Depth), [Skill::Sky]);
        assert!(forget(&two, Skill::People).is_empty(), "another file of the same skill");
        // Noise is taken out on another thread, which may take a while.
        let busy = [(Skill::Denoise, at(1), true), (Skill::Sky, at(2), false)];
        assert_eq!(forget(&busy, Skill::Depth), [Skill::Sky]);
    }
}
