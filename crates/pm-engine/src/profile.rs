//! Measures how long the graphics card takes for each step of a frame. Only
//! benchmarks ask for this: see [`crate::Gpu::headless_timed`].

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// The most steps one frame may have.
const MOST: u32 = 512;

pub(crate) struct Timer {
    set: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    readable: wgpu::Buffer,
    /// Nanoseconds for each tick of the card's clock.
    period: f32,
    names: Mutex<Names>,
}

#[derive(Default)]
struct Names {
    shaders: HashMap<wgpu::ShaderModule, String>,
    steps: HashMap<wgpu::ComputePipeline, String>,
    /// The steps recorded since the last reading, in order.
    frame: Vec<String>,
}

impl Timer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("times"),
                size: u64::from(MOST) * 16,
                usage,
                mapped_at_creation: false,
            })
        };
        use wgpu::BufferUsages as Use;
        Self {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("times"),
                ty: wgpu::QueryType::Timestamp,
                count: MOST * 2,
            }),
            resolved: buffer(Use::QUERY_RESOLVE | Use::COPY_SRC),
            readable: buffer(Use::COPY_DST | Use::MAP_READ),
            period: queue.get_timestamp_period(),
            names: Mutex::default(),
        }
    }

    fn names(&self) -> std::sync::MutexGuard<'_, Names> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn name_shader(&self, shader: &wgpu::ShaderModule, name: &str) {
        self.names().shaders.insert(shader.clone(), name.to_owned());
    }

    pub fn name_step(
        &self,
        shader: &wgpu::ShaderModule,
        step: &wgpu::ComputePipeline,
        entry: &str,
    ) {
        let mut names = self.names();
        let shader = names.shaders.get(shader).cloned().unwrap_or_default();
        names.steps.insert(step.clone(), format!("{shader}.{entry}"));
    }

    /// Where the next step writes when it begins and ends.
    pub fn next(
        &self,
        step: &wgpu::ComputePipeline,
    ) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let name = self.names().steps.get(step).cloned().unwrap_or_else(|| "?".into());
        let at = self.place(name)?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(at * 2),
            end_of_pass_write_index: Some(at * 2 + 1),
        })
    }

    fn place(&self, name: String) -> Option<u32> {
        let mut names = self.names();
        let at = names.frame.len() as u32;
        (at < MOST).then(|| names.frame.push(name))?;
        Some(at)
    }

    /// Call at the end of a frame, before it is submitted.
    pub fn finish(&self, encoder: &mut wgpu::CommandEncoder) {
        let count = self.names().frame.len() as u32;
        if count > 0 {
            encoder.resolve_query_set(&self.set, 0..count * 2, &self.resolved, 0);
            encoder.copy_buffer_to_buffer(
                &self.resolved,
                0,
                &self.readable,
                0,
                u64::from(count) * 16,
            );
        }
    }

    /// Call once the frame is done. The name of each step and its milliseconds.
    pub fn read(&self, device: &wgpu::Device) -> Vec<(String, f64)> {
        let frame = std::mem::take(&mut self.names().frame);
        if frame.is_empty() {
            return Vec::new();
        }
        let slice = self.readable.slice(..frame.len() as u64 * 16);
        slice.map_async(wgpu::MapMode::Read, |_| ());
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let Ok(bytes) = slice.get_mapped_range() else { return Vec::new() };
        let ticks: Vec<u64> = bytemuck::pod_collect_to_vec(&bytes);
        drop(bytes);
        self.readable.unmap();
        let ms = |[start, end]: &[u64; 2]| {
            end.saturating_sub(*start) as f64 * f64::from(self.period) / 1e6
        };
        frame.into_iter().zip(ticks.as_chunks::<2>().0.iter().map(ms)).collect()
    }
}
