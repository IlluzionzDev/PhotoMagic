use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Only benchmarks have one.
    pub(crate) timer: Option<Arc<Timer>>,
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
            self.gpu.queue.submit([encoder.finish()]);
            return;
        }
        let done = Done::default();
        encoder.on_submitted_work_done(done.setter());
        self.gpu.queue.submit([encoder.finish()]);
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
        Ok(Self { instance, adapter, device, queue, timer })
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
        // Only a graphics card that is gone takes this long.
        const LIMIT: Duration = Duration::from_secs(60);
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

    pub(crate) fn compute(
        &self,
        module: &wgpu::ShaderModule,
        entry: &str,
    ) -> wgpu::ComputePipeline {
        let pipeline = self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: None,
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        });
        if let Some(timer) = &self.timer {
            timer.name_step(module, &pipeline, entry);
        }
        pipeline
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
        self.queue.submit([encoder.finish()]);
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
