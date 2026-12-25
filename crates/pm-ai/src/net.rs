//! ONNX Runtime behind an interface of our own, so that it could be replaced.
//!
//! Most models only run once for a photo, and for those the processor is quickest
//! everywhere: preparing one for a graphics chip takes longer than running it. Only
//! work with many equal pieces is worth handing over.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Result;
use half::f16;

use crate::{Models, Skill};

/// How long a model stays in memory after its last use.
pub(crate) const IDLE: Duration = Duration::from_secs(45);

/// How many skills have their models in memory at the same time. Some need more
/// than a gigabyte.
const AT_ONCE: usize = 2;

/// Numbers that go in, with how they are arranged.
#[derive(Clone)]
pub(crate) enum Data {
    Float(Vec<f32>),
    Half(Vec<f16>),
    Whole(Vec<i64>),
}

#[derive(Clone)]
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

/// Whether two sets of answers are the same but for the rounding that differs
/// from one kind of chip to the next.
fn alike(a: &[Answer], b: &[Answer]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            let count = b.values.len().max(1) as f32;
            let size = b.values.iter().map(|v| v.abs()).sum::<f32>() / count;
            let off = a.values.iter().zip(&b.values).map(|(a, b)| (a - b).abs()).sum::<f32>();
            // Also false if any of it is not a number.
            a.shape == b.shape && off / count < 0.002 * (1.0 + size)
        })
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
    nets: Mutex<Nets>,
    /// A model has arrived, or will not.
    changed: Condvar,
    /// Models that were tried on the graphics chip, and whether it gave the
    /// answers that the processor gives.
    tried: Mutex<Vec<(PathBuf, Place, bool)>>,
    /// Held while that is found out.
    trying: Mutex<()>,
}

#[derive(Default)]
struct Nets {
    loaded: Vec<Loaded>,
    /// Being loaded right now, which takes seconds for the large ones.
    coming: Vec<(Skill, PathBuf, Place)>,
}

struct Loaded {
    skill: Skill,
    path: PathBuf,
    place: Place,
    used: Instant,
    /// Loaded for whoever is about to need it, and not used since.
    ahead: bool,
    net: Arc<Mutex<Net>>,
}

/// Takes a model off the list of those being loaded, however that ends.
struct Coming<'a>(&'a Runtime, &'a Path, Place);

impl Drop for Coming<'_> {
    fn drop(&mut self) {
        let Self(runtime, path, place) = self;
        runtime.nets().coming.retain(|(_, coming, at)| !(coming == path && at == place));
        runtime.changed.notify_all();
    }
}

impl Runtime {
    pub fn new(models: Models) -> Self {
        Self {
            models,
            nets: Mutex::default(),
            changed: Condvar::new(),
            tried: Mutex::default(),
            trying: Mutex::default(),
        }
    }

    pub fn models(&self) -> &Models {
        &self.models
    }

    fn nets(&self) -> MutexGuard<'_, Nets> {
        self.nets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets models that nobody has used for a while. They need a lot of memory.
    pub fn tidy(&self) {
        self.nets().loaded.retain(|l| l.used.elapsed() < IDLE || Arc::strong_count(&l.net) > 1);
    }

    /// Forgets all that is not at work right now, or about to be.
    pub fn clear(&self) {
        let awaited = |l: &Loaded| l.ahead && l.used.elapsed() < IDLE;
        self.nets().loaded.retain(|l| Arc::strong_count(&l.net) > 1 || awaited(l));
    }

    pub(crate) fn open(&self, skill: Skill, file: &str, place: Place) -> Result<Arc<Mutex<Net>>> {
        self.opened(skill, file, place, false)
    }

    /// Loads a model that is about to be needed, so that nobody waits for it then.
    /// It goes again if nobody comes for it.
    pub(crate) fn get_ready(&self, skill: Skill, file: &str) -> Result<()> {
        self.opened(skill, file, Place::Processor, true).map(|_| ())
    }

    /// Whether the graphics chip is right about a model, if that was tried. A
    /// driver does not change while the app runs, so once is enough.
    pub(crate) fn chip_is_right(&self, skill: Skill, file: &str, place: Place) -> Option<bool> {
        let path = self.models.path(skill, file);
        let tried = self.tried.lock().unwrap_or_else(PoisonError::into_inner);
        tried.iter().find(|(of, at, _)| *of == path && *at == place).map(|(.., right)| *right)
    }

    pub(crate) fn chip_was_tried(&self, skill: Skill, file: &str, place: Place, right: bool) {
        let path = self.models.path(skill, file);
        let mut tried = self.tried.lock().unwrap_or_else(PoisonError::into_inner);
        tried.retain(|(of, at, _)| !(*of == path && *at == place));
        tried.push((path, place, right));
    }

    /// Runs a model on the graphics chip, for work that comes in many equal
    /// pieces. Drivers can be wrong, so the processor does the first piece as
    /// well, and all of them from then on unless the chip has given its answer.
    pub(crate) fn run_on_chip(
        &self,
        skill: Skill,
        file: &str,
        sizes: &'static [(&'static str, i64)],
        inputs: Vec<(&str, Tensor)>,
        wanted: &[&str],
    ) -> Result<Vec<Answer>> {
        let place = Place::Chip(sizes);
        // For drivers that fail in ways that cannot be noticed here.
        let may = std::env::var_os("PHOTOMAGIC_NO_CHIP").is_none();
        if !may || self.chip_is_right(skill, file, place) == Some(false) {
            return self.run(skill, file, inputs, wanted);
        }
        let Ok(net) = self.open(skill, file, place) else {
            self.chip_was_tried(skill, file, place, false);
            return self.run(skill, file, inputs, wanted);
        };
        let fast = |inputs| {
            let mut net = net.lock().unwrap_or_else(PoisonError::into_inner);
            net.run(inputs, wanted)
        };
        if self.chip_is_right(skill, file, place) == Some(true) {
            return fast(inputs);
        }
        // One finds out, and the others wait to hear.
        let turn = self.trying.lock().unwrap_or_else(PoisonError::into_inner);
        match self.chip_is_right(skill, file, place) {
            Some(true) => {
                drop(turn);
                fast(inputs)
            }
            Some(false) => {
                drop(turn);
                self.run(skill, file, inputs, wanted)
            }
            None => {
                let right = self.run(skill, file, inputs.clone(), wanted)?;
                let same = fast(inputs).is_ok_and(|fast| alike(&fast, &right));
                self.chip_was_tried(skill, file, place, same);
                Ok(right)
            }
        }
    }

    fn opened(
        &self,
        skill: Skill,
        file: &str,
        place: Place,
        ahead: bool,
    ) -> Result<Arc<Mutex<Net>>> {
        let path = self.models.path(skill, file);
        self.tidy();
        let mut nets = self.nets();
        loop {
            let known = nets.loaded.iter_mut().find(|l| l.path == path && l.place == place);
            if let Some(known) = known {
                known.used = Instant::now();
                known.ahead &= ahead;
                return Ok(known.net.clone());
            }
            // Loading it a second time would take twice the memory.
            if !nets.coming.iter().any(|(_, coming, at)| *coming == path && *at == place) {
                break;
            }
            nets = self.changed.wait(nets).unwrap_or_else(PoisonError::into_inner);
        }
        anyhow::ensure!(
            self.models.has(skill),
            "“{}” has to be downloaded first",
            skill.model().title
        );
        let known = nets.loaded.iter().map(|l| (l.skill, l.used, Arc::strong_count(&l.net) > 1));
        // What is on its way needs its memory too.
        let coming = nets.coming.iter().map(|(skill, ..)| (*skill, Instant::now(), true));
        let old = to_forget(known.chain(coming), skill);
        nets.loaded.retain(|l| !old.contains(&l.skill));
        nets.coming.push((skill, path.clone(), place));
        drop(nets);
        // The large ones take seconds, during which others go on with theirs.
        let coming = Coming(self, &path, place);
        let prepared = match place {
            Place::Chip(sizes) => self.models.prepared(skill, file, sizes),
            Place::Processor => PathBuf::new(),
        };
        let net = Arc::new(Mutex::new(Net::open(&path, place, &prepared)?));
        let used = Instant::now();
        let loaded = Loaded { skill, path: path.clone(), place, used, ahead, net: net.clone() };
        self.nets().loaded.push(loaded);
        // Whoever waits for it finds it now.
        drop(coming);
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
        let mut net = net.lock().unwrap_or_else(PoisonError::into_inner);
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
    use half::slice::HalfFloatSliceExt;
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
        /// `prepared` is the folder for what a chip makes of the model.
        pub fn open(path: &Path, place: Place, prepared: &Path) -> Result<Self> {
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
                builder = on_chip(builder, prepared)?;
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
                    // Several at a time, which one by one they are not.
                    let mut wide = vec![0.0; values.len()];
                    values.convert_to_f32_slice(&mut wide);
                    (shape, wide)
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
    fn on_chip(builder: SessionBuilder, prepared: &Path) -> Result<SessionBuilder> {
        use ort::ep::coreml::{ComputeUnits, CoreML, ModelFormat};
        // Preparing the model takes seconds, but only the first time.
        std::fs::create_dir_all(prepared)?;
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
        pub fn open(_: &Path, _: Place, _: &Path) -> Result<Self> {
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
    fn answers_are_alike_but_for_rounding() {
        let answer = |values: &[f32]| Answer { shape: vec![values.len()], values: values.to_vec() };
        let right = [answer(&[0.5, 0.25, 100.0]), answer(&[1.0])];
        assert!(alike(&right, &right));
        assert!(alike(&[answer(&[0.5001, 0.2499, 100.01]), answer(&[1.0])], &right));
        assert!(!alike(&[answer(&[0.5, 0.25, 101.0]), answer(&[1.0])], &right));
        assert!(!alike(&[answer(&[0.5, 0.25, 100.0]), answer(&[1.1])], &right));
        assert!(!alike(&[answer(&[0.5, f32::NAN, 100.0]), answer(&[1.0])], &right));
        assert!(!alike(&[answer(&[0.5, 0.25]), answer(&[1.0])], &right), "another shape");
        assert!(!alike(&right[..1], &right), "one is missing");
    }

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
        // Two that are at work or on their way leave no room, but stay.
        let both = [(Skill::Denoise, at(1), true), (Skill::Remove, at(2), true)];
        assert!(forget(&both, Skill::Depth).is_empty());
    }
}
