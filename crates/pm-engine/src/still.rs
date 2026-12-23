use anyhow::Result;
use bytemuck::{Pod, Zeroable};
use pm_edit::{Placement, Settings};
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use crate::{Develop, DisplaySpace, Gpu, Photo};

/// A finished picture in memory, as packed 8-bit RGB.
pub struct Still {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    offset: [u32; 4],
}

/// Large enough to be efficient, small enough not to hold up the window, which
/// shares the GPU.
const TILE: u32 = 2048;

/// Renders photos at full size with the same shaders as the screen. It has its
/// own `Develop`, so it can run on another thread while the user keeps editing.
pub struct StillRenderer {
    gpu: Gpu,
    pub develop: Develop,
    finish: wgpu::ComputePipeline,
}

impl StillRenderer {
    pub fn new(gpu: &Gpu, space: DisplaySpace) -> Self {
        let shader = gpu.shader("finish", include_str!("shaders/finish.wgsl"));
        Self {
            develop: Develop::new(gpu, space),
            finish: gpu.compute(&shader, "main"),
            gpu: gpu.clone(),
        }
    }

    pub fn render(&self, photo: &Photo, settings: &Settings) -> Result<Still> {
        let canvas = photo.canvas(settings);
        let (width, height) = (canvas.width as u32, canvas.height as u32);
        let mut rgb = vec![0u8; width as usize * height as usize * 3];
        let stride = width as usize * 3;
        for top in (0..height).step_by(TILE as usize) {
            for left in (0..width).step_by(TILE as usize) {
                let size = ((width - left).min(TILE), (height - top).min(TILE));
                let tile = self.tile(photo, settings, &Placement::tile(canvas, left, top), size)?;
                let rows = tile.chunks_exact(size.0 as usize * 4);
                for (row, source) in rows.enumerate() {
                    let start = (top as usize + row) * stride + left as usize * 3;
                    let out = &mut rgb[start..start + size.0 as usize * 3];
                    for (to, from) in
                        out.as_chunks_mut::<3>().0.iter_mut().zip(source.as_chunks::<4>().0)
                    {
                        *to = [from[0], from[1], from[2]];
                    }
                }
            }
        }
        Ok(Still { width, height, rgb })
    }

    fn tile(
        &self,
        photo: &Photo,
        settings: &Settings,
        placement: &Placement,
        size: (u32, u32),
    ) -> Result<Vec<u8>> {
        let target = self.gpu.photo_target(size);
        let target = target.create_view(&Default::default());
        let output = self.gpu.texture(
            "tile",
            size,
            1,
            wgpu::TextureFormat::Rgba8Unorm,
            Use::STORAGE_BINDING | Use::COPY_SRC,
        );
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.develop.render(&mut encoder, photo, settings, placement, &target, size);
        let offset = placement.origin.map(|v| (-v) as u32);
        let params = self.gpu.uniform(&Params { offset: [offset[0], offset[1], 0, 0] });
        let group = self.gpu.bind(
            &self.finish.get_bind_group_layout(0),
            &[
                (0, params.as_entire_binding()),
                (1, Res::TextureView(&target)),
                (2, Res::TextureView(&output.create_view(&Default::default()))),
            ],
        );
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.finish);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(size.0.div_ceil(8), size.1.div_ceil(8), 1);
        drop(pass);
        self.gpu.queue.submit([encoder.finish()]);
        self.gpu.read_texture(&output)
    }
}
