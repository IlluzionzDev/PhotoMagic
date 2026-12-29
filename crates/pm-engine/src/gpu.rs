use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use wgpu::util::DeviceExt;

use crate::profile::Timer;

/// The GPU device shared by the engine and the interface.
#[derive(Clone)]
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Closed while a window gets another size.
    gate: Arc<RwLock<()>>,
    /// Only benchmarks have one.
    pub(crate) timer: Option<Arc<Timer>>,
    /// Whether pictures go to a window, which must never be kept waiting.
    pub(crate) shown: bool,
    /// Where steps wait to be built in the background.
    steps: Arc<Bringing>,
}

/// A step for the graphics card to run.
///
/// The first time a computer sees a step, building it takes up to half a second,
/// and there are dozens. So they are built in the background, in the order they
/// were asked for, and whoever needs one before its turn builds it there and
/// then. The system keeps what it has built once, and is quick from then on.
#[derive(Clone)]
pub(crate) struct Step(Arc<Building>);

struct Building {
    built: OnceLock<wgpu::ComputePipeline>,
    build: Box<dyn Fn() -> wgpu::ComputePipeline + Send + Sync>,
}

impl Step {
    pub(crate) fn is_built(&self) -> bool {
        self.0.built.get().is_some()
    }
}

impl std::ops::Deref for Step {
    type Target = wgpu::ComputePipeline;

    /// Waits for the step, or builds it.
    fn deref(&self) -> &wgpu::ComputePipeline {
        self.0.built.get_or_init(|| (self.0.build)())
    }
}

/// How many steps are built at once in the background. The system builds little
/// more than one at a time, however many are asked for.
const BUILDERS: usize = 2;

/// Steps that wait to be built: those that every photo needs, and after them
/// those that only some do.
#[derive(Default)]
struct Waiting {
    steps: Mutex<[VecDeque<Step>; 2]>,
    changed: Condvar,
    /// Nobody is left who could bring more.
    over: AtomicBool,
}

impl Waiting {
    fn steps(&self) -> std::sync::MutexGuard<'_, [VecDeque<Step>; 2]> {
        self.steps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, step: Step, rarely_needed: bool) {
        self.steps()[usize::from(rarely_needed)].push_back(step);
        self.changed.notify_one();
    }

    /// Waits for the next step. `None` once nobody is left to draw with them.
    fn next(&self) -> Option<Step> {
        let mut steps = self.steps();
        loop {
            if self.over.load(Ordering::Acquire) {
                return None;
            }
            let [soon, later] = &mut *steps;
            if let Some(step) = soon.pop_front().or_else(|| later.pop_front()) {
                return Some(step);
            }
            steps = self.changed.wait(steps).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Held by everyone who can bring steps. The builders go home with the last.
struct Bringing(Arc<Waiting>);

impl Drop for Bringing {
    fn drop(&mut self) {
        let waiting = self.0.steps();
        self.0.over.store(true, Ordering::Release);
        drop(waiting);
        self.0.changed.notify_all();
    }
}

/// Builds steps in the background as they come in.
fn build_steps() -> Bringing {
    let waiting = Arc::new(Waiting::default());
    for _ in 0..BUILDERS {
        let waiting = waiting.clone();
        let work = move || {
            while let Some(step) = waiting.next() {
                let _ = std::ops::Deref::deref(&step);
            }
        };
        // Without the thread, steps are built when they are first needed.
        let _ = std::thread::Builder::new().name("steps".into()).spawn(work);
    }
    Bringing(waiting)
}

/// What a graphics card needs to be able to do for [`Gpu::headless_timed`].
const TIMES: wgpu::Features = wgpu::Features::TIMESTAMP_QUERY;

/// Whether the graphics card has got to some point.
#[derive(Clone, Default)]
struct Done(Arc<AtomicBool>);

impl Done {
    fn setter(&self) -> impl FnOnce() + Send + 'static {
        let done = self.0.clone();
        move || done.store(true, Ordering::Release)
    }
}

/// Work for the graphics card that a thread in the background hands over piece
/// by piece. The card always has the next piece ready when it has finished one,
/// and frames of the window never have more than two pieces ahead of them.
///
/// Waiting for each piece before the next is recorded would leave the card with
/// nothing to do for about as long again as a small piece takes.
pub(crate) struct Pieces<'a> {
    gpu: &'a Gpu,
    patient: bool,
    before: Option<Done>,
}

impl Pieces<'_> {
    /// Starts what has been recorded, once the piece before the last is done.
    pub(crate) fn submit(&mut self, encoder: wgpu::CommandEncoder) {
        if !self.patient {
            self.gpu.submit(encoder);
            return;
        }
        let done = Done::default();
        encoder.on_submitted_work_done(done.setter());
        self.gpu.submit(encoder);
        if let Some(before) = self.before.replace(done) {
            self.gpu.wait_for(&before);
        }
    }
}

impl Drop for Pieces<'_> {
    /// Waits for the last piece.
    fn drop(&mut self) {
        if let Some(before) = self.before.take() {
            self.gpu.wait_for(&before);
        }
    }
}

/// A picture that is on its way from the graphics card into a [`Room`].
pub(crate) struct Reading(Done);

/// Where a picture from the graphics card can be read.
pub(crate) struct Room {
    buffer: wgpu::Buffer,
    /// In a row, without and with the gap at its end.
    bytes: u32,
    stride: u32,
    height: u32,
}

impl Gpu {
    pub fn new(instance: wgpu::Instance, surface: Option<&wgpu::Surface<'static>>) -> Result<Self> {
        Self::with(instance, surface, false)
    }

    fn with(
        instance: wgpu::Instance,
        surface: Option<&wgpu::Surface<'static>>,
        timed: bool,
    ) -> Result<Self> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            ..Default::default()
        }))
        .context("no compatible graphics device was found")?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("photomagic"),
            // Photos are larger than the conservative default limits allow.
            required_limits: adapter.limits(),
            required_features: if timed && adapter.features().contains(TIMES) {
                TIMES
            } else {
                wgpu::Features::empty()
            },
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .context("the graphics device could not be opened")?;
        let timer =
            device.features().contains(TIMES).then(|| Arc::new(Timer::new(&device, &queue)));
        let steps = Arc::new(build_steps());
        let (shown, gate) = (surface.is_some(), Arc::default());
        Ok(Self { instance, adapter, device, queue, gate, timer, shown, steps })
    }

    pub fn headless() -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        Self::new(instance, None)
    }

    /// The same, and it measures how long each step of a frame takes, where the
    /// graphics card can tell. For benchmarks.
    pub fn headless_timed() -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        Self::with(instance, None, true)
    }

    /// For tests, which are skipped on a computer that cannot draw. So that nobody takes
    /// that for a success, `PHOTOMAGIC_DRAWS=1` in the environment says that it must. With
    /// `PHOTOMAGIC_DRAWS=0`, they are left to another computer.
    #[doc(hidden)]
    pub fn for_tests() -> Option<Self> {
        let asked = std::env::var("PHOTOMAGIC_DRAWS").ok();
        if asked.as_deref() == Some("0") {
            return None;
        }
        let mut about = wgpu::InstanceDescriptor::new_without_display_handle();
        // Tests may open several devices at once. The part of Linux that finds the graphics
        // drivers (Vulkan-Loader 1.4.341) crashes when one of them gives something a name
        // for debuggers while another opens or closes its device. The app has only one.
        if cfg!(target_os = "linux") {
            about.flags.remove(wgpu::InstanceFlags::DEBUG);
        }
        match Self::new(wgpu::Instance::new(about), None) {
            Ok(gpu) => Some(gpu),
            Err(e) if asked.is_some() => panic!("{e:#}"),
            Err(_) => {
                eprintln!("skipped: nothing here can draw");
                None
            }
        }
    }

    /// Ends a frame that is to be measured. Call before submitting it.
    pub fn end_timed_frame(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(timer) = &self.timer {
            timer.finish(encoder);
        }
    }

    /// The steps of the frame that has just been drawn, and the milliseconds
    /// each took. Waits for the graphics card.
    pub fn times(&self) -> Vec<(String, f64)> {
        self.timer.as_ref().map_or_else(Vec::new, |timer| timer.read(&self.device))
    }

    /// A step that is measured if there is anything to measure with.
    pub(crate) fn begin<'a>(
        &self,
        encoder: &'a mut wgpu::CommandEncoder,
        pipeline: &wgpu::ComputePipeline,
    ) -> wgpu::ComputePass<'a> {
        let timestamp_writes = self.timer.as_ref().and_then(|timer| timer.next(pipeline));
        let mut pass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes });
        pass.set_pipeline(pipeline);
        pass
    }

    /// Blocks until the GPU has finished everything submitted so far.
    pub fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// Hands work over to the graphics card. All threads but the one of the windows have
    /// to do it here, and not by themselves: see [`Self::configure`].
    pub fn submit(&self, encoder: wgpu::CommandEncoder) -> wgpu::SubmissionIndex {
        let commands = encoder.finish();
        let _open = self.gate.read().unwrap_or_else(PoisonError::into_inner);
        self.queue.submit([commands])
    }

    /// Gives a window's surface its size and format.
    ///
    /// wgpu waits until nothing is under way for that. If another thread hands over
    /// more at that very moment, wgpu 30 stops the program, or else forgets to tell the
    /// others that their work is done. So nobody gets to do that in the meantime.
    pub fn configure(&self, surface: &wgpu::Surface, config: &wgpu::SurfaceConfiguration) {
        let _closed = self.gate.write().unwrap_or_else(PoisonError::into_inner);
        surface.configure(&self.device, config);
    }

    /// For work that comes in pieces. If patient, whoever hands them over waits
    /// for them: see [`Pieces`].
    pub(crate) fn pieces(&self, patient: bool) -> Pieces<'_> {
        Pieces { gpu: self, patient, before: None }
    }

    /// Asks again and again, because one long wait would keep the window from
    /// showing its frames. Waits with a time limit are no way out: when several
    /// threads use them, wgpu 30 can stop the program.
    fn wait_for(&self, done: &Done) {
        const PAUSE: Duration = Duration::from_micros(200);
        // Asking says so when the graphics card is gone. This is for one that never answers.
        // Without a card, the processor draws, and that can take it minutes.
        const LIMIT: Duration = Duration::from_secs(600);
        let start = Instant::now();
        while !done.0.load(Ordering::Acquire) && start.elapsed() < LIMIT {
            if self.device.poll(wgpu::PollType::Poll).is_err() {
                return;
            }
            if !done.0.load(Ordering::Acquire) {
                std::thread::sleep(PAUSE);
            }
        }
    }

    pub(crate) fn shader(&self, name: &str, source: &str) -> wgpu::ShaderModule {
        let shader = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(name),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        if let Some(timer) = &self.timer {
            timer.name_shader(&shader, name);
        }
        shader
    }

    /// A step that every photo needs: built before those that only some do.
    pub(crate) fn compute(&self, module: &wgpu::ShaderModule, entry: &str) -> Step {
        self.step(module, entry, &[], false)
    }

    /// A step that only some photos need.
    pub(crate) fn compute_later(&self, module: &wgpu::ShaderModule, entry: &str) -> Step {
        self.step(module, entry, &[], true)
    }

    /// A step with numbers that its shader leaves open until it is built, which
    /// costs nothing for each pixel then. See `override` in WGSL.
    pub(crate) fn compute_fitted(
        &self,
        module: &wgpu::ShaderModule,
        entry: &str,
        numbers: &[(&str, f64)],
    ) -> Step {
        self.step(module, entry, numbers, false)
    }

    fn step(
        &self,
        module: &wgpu::ShaderModule,
        entry: &str,
        numbers: &[(&str, f64)],
        rarely_needed: bool,
    ) -> Step {
        let (device, module, timer) = (self.device.clone(), module.clone(), self.timer.clone());
        let entry = entry.to_owned();
        let numbers: Vec<(String, f64)> =
            numbers.iter().map(|(name, value)| ((*name).to_owned(), *value)).collect();
        let build = move || {
            let constants: Vec<(&str, f64)> =
                numbers.iter().map(|(name, value)| (name.as_str(), *value)).collect();
            let options =
                wgpu::PipelineCompilationOptions { constants: &constants, ..Default::default() };
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(&entry),
                layout: None,
                module: &module,
                entry_point: Some(&entry),
                compilation_options: options,
                cache: None,
            });
            if let Some(timer) = &timer {
                timer.name_step(&module, &pipeline, &entry);
            }
            pipeline
        };
        let step = Step(Arc::new(Building { built: OnceLock::new(), build: Box::new(build) }));
        self.steps.0.add(step.clone(), rarely_needed);
        step
    }

    pub(crate) fn uniform<T: bytemuck::Pod>(&self, value: &T) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(value),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        })
    }

    pub(crate) fn storage<T: bytemuck::Pod>(&self, values: &[T]) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(values),
            usage: wgpu::BufferUsages::STORAGE,
        })
    }

    pub(crate) fn sampler(&self) -> wgpu::Sampler {
        self.device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        })
    }

    pub fn texture(
        &self,
        label: &str,
        (width, height): (u32, u32),
        mips: u32,
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    }

    /// A target that any view can render the photo area into.
    pub fn photo_target(&self, size: (u32, u32)) -> wgpu::Texture {
        self.texture(
            "photo target",
            size,
            1,
            crate::PHOTO_FORMAT,
            wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
        )
    }

    pub(crate) fn bind(
        &self,
        layout: &wgpu::BindGroupLayout,
        entries: &[(u32, wgpu::BindingResource<'_>)],
    ) -> wgpu::BindGroup {
        let entries: Vec<_> = entries
            .iter()
            .map(|(binding, resource)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: resource.clone(),
            })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &entries,
        })
    }

    /// Copies a texture back to memory. For tests, screenshots and export only.
    pub fn read_texture(&self, texture: &wgpu::Texture) -> Result<Vec<u8>> {
        let encoder = self.device.create_command_encoder(&Default::default());
        self.read(encoder, texture, &self.room_for(texture)?)
    }

    /// Sends a whole picture. The queue's own way to do that keeps everyone else
    /// from drawing until all of it is copied, which can hold up the window by
    /// several frames.
    pub(crate) fn fill_texture(
        &self,
        texture: &wgpu::Texture,
        bytes: &[u8],
        row: u32,
        pieces: &mut Pieces<'_>,
    ) {
        let stride = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("upload"),
            size: u64::from(stride) * u64::from(texture.height()),
            usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        {
            let mut to = buffer.get_mapped_range_mut(..).expect("a buffer that is new");
            for (i, from) in bytes.chunks_exact(row as usize).enumerate() {
                let start = i * stride as usize;
                to.slice(start..start + row as usize).copy_from_slice(from);
            }
        }
        buffer.unmap();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: None,
        };
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout },
            texture.as_image_copy(),
            texture.size(),
        );
        pieces.submit(encoder);
    }

    /// Memory for [`Self::read`], which can be used again for the next picture.
    pub(crate) fn room_for(&self, texture: &wgpu::Texture) -> Result<Room> {
        let (width, height) = (texture.width(), texture.height());
        let bytes = texture.format().block_copy_size(None).context("unreadable format")? * width;
        let stride = bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(stride) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Room { buffer, bytes, stride, height })
    }

    /// Starts what has been recorded, waits until it is done, and returns the rows
    /// of a texture without gaps. Drawing and copying go together, as each trip to
    /// the graphics card may have to wait for a frame of the window.
    pub(crate) fn read(
        &self,
        encoder: wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        room: &Room,
    ) -> Result<Vec<u8>> {
        let reading = self.start_reading(encoder, texture, room);
        self.finish_reading(room, reading, |rows| {
            let mut out = Vec::with_capacity((room.bytes * room.height) as usize);
            rows.for_each(|row| out.extend_from_slice(row));
            out
        })
    }

    /// Starts what has been recorded, and a copy of the texture into `room`,
    /// which must not be in use for another picture.
    pub(crate) fn start_reading(
        &self,
        mut encoder: wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        room: &Room,
    ) -> Reading {
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(room.stride),
            rows_per_image: None,
        };
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &room.buffer, layout },
            texture.size(),
        );
        self.submit(encoder);
        let done = Done::default();
        let set = done.setter();
        room.buffer.slice(..).map_async(wgpu::MapMode::Read, |_| set());
        Reading(done)
    }

    /// Waits for a picture, and hands its rows without gaps to `take`. The room
    /// is free again afterwards.
    pub(crate) fn finish_reading<T>(
        &self,
        room: &Room,
        reading: Reading,
        take: impl FnOnce(&mut dyn Iterator<Item = &[u8]>) -> T,
    ) -> Result<T> {
        self.wait_for(&reading.0);
        let mapped = room.buffer.slice(..).get_mapped_range()?;
        let mut rows =
            mapped.chunks_exact(room.stride as usize).map(|row| &row[..room.bytes as usize]);
        let taken = take(&mut rows);
        drop(mapped);
        room.buffer.unmap();
        Ok(taken)
    }
}

#[cfg(test)]
mod tests {
    use pm_profile::ProfileLibrary;
    use rayon::prelude::*;

    use super::*;
    use crate::{Develop, DisplaySpace, HistogramReader, Presenter, StillRenderer, ThumbnailGrid};

    #[test]
    fn steps_that_nobody_can_use_any_more_are_not_built() {
        let waiting = Arc::new(Waiting::default());
        let build = Box::new(|| unreachable!("this step was not to be built"));
        let step = Step(Arc::new(Building { built: OnceLock::new(), build }));
        waiting.add(step.clone(), false);
        waiting.add(step, true);
        assert!(waiting.next().is_some());
        drop(Bringing(waiting.clone()));
        assert!(waiting.next().is_none());
    }

    /// Every system has a shader compiler of its own, and each is fussy about something
    /// else. This says all that one of them has to say at once.
    #[test]
    fn every_step_can_be_built_on_this_system() {
        let Some(mut gpu) = Gpu::for_tests() else { return };
        let problems = Arc::new(Mutex::new(Vec::new()));
        let found = problems.clone();
        let note = move |problem: wgpu::Error| found.lock().unwrap().push(problem.to_string());
        gpu.device.on_uncaptured_error(Arc::new(note));
        // Nobody else takes a step away to build it.
        gpu.steps = Arc::new(Bringing(Arc::default()));

        let format = wgpu::TextureFormat::Bgra8Unorm;
        Presenter::new(&gpu, format, DisplaySpace::Srgb);
        ThumbnailGrid::new(&gpu, DisplaySpace::Srgb, 64, 4);
        HistogramReader::new(&gpu);
        StillRenderer::new(&gpu, Arc::new(Develop::new(&gpu, Arc::new(ProfileLibrary::builtin()))));
        let steps: Vec<Step> = gpu.steps.0.steps().iter_mut().flat_map(|s| s.drain(..)).collect();
        assert!(steps.len() > 30, "{}", steps.len());
        let start = Instant::now();
        steps.par_iter().for_each(|step| _ = std::ops::Deref::deref(step));
        println!("{} steps in {} ms", steps.len(), start.elapsed().as_millis());
        let problems = problems.lock().unwrap();
        assert!(
            problems.is_empty(),
            "{} of {}:\n{}",
            problems.len(),
            steps.len(),
            problems.join("\n")
        );
    }
}
