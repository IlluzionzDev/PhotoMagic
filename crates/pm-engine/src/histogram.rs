use std::sync::mpsc::{Receiver, channel};

use wgpu::BindingResource as Res;

use crate::Gpu;

const BYTES: u64 = 768 * 4;

/// Counts per level for red, green and blue.
#[derive(Clone)]
pub struct Histogram {
    pub red: [u32; 256],
    pub green: [u32; 256],
    pub blue: [u32; 256],
}

/// Counts pixels on the GPU and hands the result back a frame or so later, so
/// measuring never holds up drawing.
pub struct HistogramReader {
    gpu: Gpu,
    pipeline: wgpu::ComputePipeline,
    bins: wgpu::Buffer,
    readback: wgpu::Buffer,
    pending: Option<Receiver<bool>>,
}

impl HistogramReader {
    pub fn new(gpu: &Gpu) -> Self {
        use wgpu::BufferUsages as Use;
        let buffer = |usage| {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("histogram"),
                size: BYTES,
                usage,
                mapped_at_creation: false,
            })
        };
        let shader = gpu.shader("histogram", include_str!("shaders/histogram.wgsl"));
        Self {
            pipeline: gpu.compute(&shader, "main"),
            bins: buffer(Use::STORAGE | Use::COPY_SRC | Use::COPY_DST),
            readback: buffer(Use::MAP_READ | Use::COPY_DST),
            pending: None,
            gpu: gpu.clone(),
        }
    }

    /// Records a measurement. Returns false if the last one is still in flight.
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        photo: &wgpu::TextureView,
        (width, height): (u32, u32),
    ) -> bool {
        if self.pending.is_some() {
            return false;
        }
        encoder.clear_buffer(&self.bins, 0, None);
        let group = self.gpu.bind(
            &self.pipeline.get_bind_group_layout(0),
            &[(0, Res::TextureView(photo)), (1, self.bins.as_entire_binding())],
        );
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(width.div_ceil(16), height.div_ceil(16), 1);
        drop(pass);
        encoder.copy_buffer_to_buffer(&self.bins, 0, &self.readback, 0, BYTES);
        true
    }

    /// Call after submitting an encoder for which `record` returned true.
    pub fn submitted(&mut self) {
        let (send, receive) = channel();
        self.readback.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result.is_ok());
        });
        self.pending = Some(receive);
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Returns the measurement once the GPU has finished it.
    pub fn poll(&mut self) -> Option<Histogram> {
        let _ = self.gpu.device.poll(wgpu::PollType::Poll);
        let ok = self.pending.as_ref()?.try_recv().ok()?;
        self.pending = None;
        if !ok {
            return None;
        }
        let histogram = self.readback.slice(..).get_mapped_range().ok().map(|bytes| {
            let bins: &[u32] = bytemuck::cast_slice(&bytes);
            let channel = |i: usize| std::array::from_fn(|k| bins[i * 256 + k]);
            Histogram { red: channel(0), green: channel(1), blue: channel(2) }
        });
        self.readback.unmap();
        histogram
    }
}
