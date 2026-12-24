use bytemuck::{Pod, Zeroable};
use wgpu::BindingResource as Res;
use wgpu::SurfaceColorSpace as Space;

use crate::Gpu;
use crate::color::{self, Mat3, to_gpu};
use crate::{Proof, output};

/// The colour space the window is set to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplaySpace {
    Srgb,
    DisplayP3,
}

impl DisplaySpace {
    pub(crate) fn work_to_display(self) -> Mat3 {
        match self {
            Self::Srgb => color::work_to_srgb(),
            Self::DisplayP3 => color::work_to_p3(),
        }
    }

    pub(crate) fn srgb_to_display(self) -> Mat3 {
        match self {
            Self::Srgb => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            Self::DisplayP3 => color::srgb_to_p3(),
        }
    }
}

/// Picks the widest colour space the window supports.
pub fn choose_surface(
    capabilities: &wgpu::SurfaceCapabilities,
) -> Option<(wgpu::TextureFormat, Space, DisplaySpace)> {
    use wgpu::TextureFormat as F;
    let supports = |format: F, space: wgpu::SurfaceColorSpaces| {
        capabilities
            .format_capabilities
            .iter()
            .any(|c| c.format == format && c.color_spaces.contains(space))
    };
    let formats = [F::Rgb10a2Unorm, F::Bgra8Unorm, F::Rgba8Unorm];
    let find = |space| formats.into_iter().find(|f| supports(*f, space));
    if let Some(format) = find(wgpu::SurfaceColorSpaces::DISPLAY_P3) {
        return Some((format, Space::DisplayP3, DisplaySpace::DisplayP3));
    }
    find(wgpu::SurfaceColorSpaces::SRGB).map(|f| (f, Space::Srgb, DisplaySpace::Srgb))
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    ui_to_display: [[f32; 4]; 3],
    photo_rect: [f32; 4],
    surround: [f32; 4],
    warnings: [f32; 4],
    strip_rect: [f32; 4],
    /// Steps along each side of the proof's table, or 0 without one, and whether
    /// to mark what does not fit.
    proof: [f32; 4],
}

/// Which clipped areas to mark on the photo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Warnings {
    pub highlights: bool,
    pub shadows: bool,
    /// Shows nothing but one kind of clipping, while adjusting it.
    pub only: Option<Clipping>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clipping {
    Highlights,
    Shadows,
}

/// A row of small pictures along the bottom, and where it goes.
pub struct Strip<'a> {
    pub texture: &'a wgpu::Texture,
    pub rect: [f32; 4],
}

/// Draws the photo and the interface into the window in one pass.
pub struct Presenter {
    /// Brightness of the grey around the photo.
    pub surround: f32,
    /// Shows the photo as it will look in a file or on paper.
    pub proof: Option<Proof>,
    /// Marks colours that change visibly on the way there.
    pub mark_changes: bool,
    no_proof: wgpu::TextureView,
    smooth: wgpu::Sampler,
    gpu: Gpu,
    display: DisplaySpace,
    pipeline: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    /// Stands in for the strip when there is none.
    nothing: wgpu::Texture,
}

impl Presenter {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat, display: DisplaySpace) -> Self {
        let shader = gpu.shader("present", include_str!("shaders/present.wgsl"));
        let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            surround: 0.115,
            proof: None,
            mark_changes: false,
            no_proof: output::empty_table(gpu),
            smooth: gpu.device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            params: gpu.uniform(&Params::zeroed()),
            nothing: gpu.photo_target((1, 1)),
            pipeline,
            display,
            gpu: gpu.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        photo: &wgpu::TextureView,
        photo_rect: [f32; 4],
        warnings: Warnings,
        strip: Option<Strip<'_>>,
        ui: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        self.gpu.queue.write_buffer(
            &self.params,
            0,
            bytemuck::bytes_of(&Params {
                ui_to_display: to_gpu(&self.display.srgb_to_display()),
                photo_rect,
                surround: [self.surround, self.surround, self.surround, 1.0],
                warnings: [
                    f32::from(u8::from(warnings.highlights)),
                    f32::from(u8::from(warnings.shadows)),
                    match warnings.only {
                        None => 0.0,
                        Some(Clipping::Highlights) => 1.0,
                        Some(Clipping::Shadows) => 2.0,
                    },
                    0.0,
                ],
                strip_rect: strip.as_ref().map_or([0.0; 4], |s| s.rect),
                proof: match self.proof {
                    Some(_) => [output::STEPS as f32, self.mark_changes.into(), 0.0, 0.0],
                    None => [0.0; 4],
                },
            }),
        );
        let strip = strip.map_or(&self.nothing, |s| s.texture).create_view(&Default::default());
        let group = self.gpu.bind(
            &self.pipeline.get_bind_group_layout(0),
            &[
                (0, self.params.as_entire_binding()),
                (1, Res::TextureView(photo)),
                (2, Res::TextureView(ui)),
                (3, Res::TextureView(&strip)),
                (4, Res::TextureView(self.proof.as_ref().map_or(&self.no_proof, |p| &p.table))),
                (5, Res::Sampler(&self.smooth)),
            ],
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}
