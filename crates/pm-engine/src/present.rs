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

/// What the window has to be set to for highlights brighter than white, if it can.
/// The rest of the screen then looks as before.
pub fn choose_bright_surface(
    capabilities: &wgpu::SurfaceCapabilities,
    display: DisplaySpace,
) -> Option<(wgpu::TextureFormat, Space)> {
    let format = wgpu::TextureFormat::Rgba16Float;
    let spaces = capabilities.format_capabilities.iter().find(|c| c.format == format)?;
    let (wanted, space) = match display {
        DisplaySpace::DisplayP3 => {
            (wgpu::SurfaceColorSpaces::EXTENDED_DISPLAY_P3, Space::ExtendedDisplayP3)
        }
        DisplaySpace::Srgb => {
            (wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR, Space::ExtendedSrgbLinear)
        }
    };
    spaces.color_spaces.contains(wanted).then_some((format, space))
}

/// How much brighter than white a screen can be, in stops.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenRange {
    /// At this moment. It changes with the brightness that the user sets.
    pub now: f32,
    /// At best.
    pub most: f32,
    /// The number for white in a window that takes light rather than encoded
    /// colours, where 1 is 80 nits.
    pub white: f32,
}

impl ScreenRange {
    pub fn of(screen: &wgpu::DisplayHdrInfo) -> Self {
        let stops = |v: Option<f32>| v.filter(|v| *v > 1.0).map_or(0.0, f32::log2);
        if let Some(headroom) = screen.headroom {
            let [now, most] = [headroom.current, headroom.potential].map(stops);
            return Self { now, most: most.max(now), white: 1.0 };
        }
        let is_on = screen.coarse.and_then(|c| c.high_dynamic_range) == Some(true);
        let light = screen.luminance.filter(|_| is_on);
        let Some((most, white)) = light.and_then(|l| l.max_nits.zip(l.sdr_white_nits)) else {
            return Self { white: 1.0, ..Self::default() };
        };
        if white <= 0.0 {
            return Self { white: 1.0, ..Self::default() };
        }
        let range = stops(Some(most / white));
        Self { now: range, most: range, white: white / 80.0 }
    }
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
    /// The number for white if the window takes light, or 0. Then the size of
    /// one of the steps in which the window counts, or 0 if it does not.
    light: [f32; 4],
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
    shader: wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    /// The number for white, if the window takes light and not encoded colours.
    pub light: Option<f32>,
    params: wgpu::Buffer,
    /// Stands in for the strip when there is none.
    nothing: wgpu::Texture,
}

fn pipeline(
    gpu: &Gpu,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("present"),
        layout: None,
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// How far apart two neighbouring numbers of a window are, where white is 1.
/// Windows that take light have steps too small to matter.
fn step_of(format: wgpu::TextureFormat) -> f32 {
    use wgpu::TextureFormat as F;
    match format {
        F::Rgb10a2Unorm => 1.0 / 1023.0,
        F::Bgra8Unorm | F::Rgba8Unorm => 1.0 / 255.0,
        _ => 0.0,
    }
}

impl Presenter {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat, display: DisplaySpace) -> Self {
        let shader = gpu.shader("present", include_str!("shaders/present.wgsl"));
        let pipeline = pipeline(gpu, &shader, format);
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
            shader,
            format,
            light: None,
            pipeline,
            display,
            gpu: gpu.clone(),
        }
    }

    /// For when the window is set up in another way.
    pub fn set_format(&mut self, format: wgpu::TextureFormat) {
        if format != self.format {
            self.pipeline = pipeline(&self.gpu, &self.shader, format);
            self.format = format;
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
                light: [self.light.unwrap_or(0.0), step_of(self.format), 0.0, 0.0],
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A sky that gets lighter by a single step of the window from one side to
    /// the other is two flat halves without help. With it, the pixels of every
    /// part come to what the photo holds there.
    #[test]
    fn light_between_two_steps_of_the_window_is_shown() {
        let Ok(gpu) = Gpu::headless() else { return };
        let (width, height) = (256u32, 64u32);
        let photo = gpu.photo_target((width, height));
        // As the photo holds it, which is in fewer digits than are used here.
        let ramp = |x: u32| {
            half::f16::from_f32((100.1 + 0.8 * (x as f32 + 0.5) / width as f32) / 255.0).to_f32()
        };
        let texels: Vec<half::f16> = (0..width * height)
            .flat_map(|i| [ramp(i % width), ramp(i % width), ramp(i % width), 1.0])
            .map(half::f16::from_f32)
            .collect();
        gpu.fill_texture(&photo, bytemuck::cast_slice(&texels), width * 8, &mut gpu.pieces(true));
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let ui = gpu.texture("no interface", (width, height), 1, format, usage);
        let window = gpu.texture("a window", (width, height), 1, format, usage);
        let presenter = Presenter::new(&gpu, format, DisplaySpace::Srgb);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        presenter.render(
            &mut encoder,
            &photo.create_view(&Default::default()),
            [0.0, 0.0, width as f32, height as f32],
            Warnings::default(),
            None,
            &ui.create_view(&Default::default()),
            &window.create_view(&Default::default()),
        );
        gpu.queue.submit([encoder.finish()]);
        let shown = gpu.read_texture(&window).unwrap();
        // Nothing is further than a step from what it should be.
        assert!(shown.as_chunks::<4>().0.iter().all(|p| (100..=101).contains(&p[1])));
        // And every eighth of the width is as light as the photo is there.
        for part in 0..8u32 {
            let columns = part * 32..(part + 1) * 32;
            let mean = |of: &dyn Fn(u32, u32) -> f32| {
                let all = columns.clone().flat_map(|x| (0..height).map(move |y| (x, y)));
                all.map(|(x, y)| of(x, y)).sum::<f32>() / (32 * height) as f32
            };
            let seen = mean(&|x, y| f32::from(shown[((y * width + x) * 4 + 1) as usize]));
            let meant = mean(&|x, _| ramp(x) * 255.0);
            assert!((seen - meant).abs() < 0.03, "part {part}: {seen} for {meant}");
        }
        // All three colours have noise of their own, or it would show as grain.
        let same = shown.as_chunks::<4>().0.iter().filter(|p| p[0] == p[1] && p[1] == p[2]);
        assert!(same.count() < (width * height) as usize * 2 / 3);
    }

    #[test]
    fn black_and_white_stay_what_they_are() {
        let Ok(gpu) = Gpu::headless() else { return };
        let (width, height) = (64u32, 64u32);
        let photo = gpu.photo_target((width, height));
        let level = |x: u32| if x < width / 2 { 0.0 } else { 1.0 };
        let texels: Vec<half::f16> = (0..width * height)
            .flat_map(|i| [level(i % width), level(i % width), level(i % width), 1.0])
            .map(half::f16::from_f32)
            .collect();
        gpu.fill_texture(&photo, bytemuck::cast_slice(&texels), width * 8, &mut gpu.pieces(true));
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let ui = gpu.texture("no interface", (width, height), 1, format, usage);
        let window = gpu.texture("a window", (width, height), 1, format, usage);
        let presenter = Presenter::new(&gpu, format, DisplaySpace::Srgb);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        presenter.render(
            &mut encoder,
            &photo.create_view(&Default::default()),
            [0.0, 0.0, width as f32, height as f32],
            Warnings::default(),
            None,
            &ui.create_view(&Default::default()),
            &window.create_view(&Default::default()),
        );
        gpu.queue.submit([encoder.finish()]);
        let shown = gpu.read_texture(&window).unwrap();
        for (i, pixel) in shown.as_chunks::<4>().0.iter().enumerate() {
            let want = if (i as u32 % width) < width / 2 { 0 } else { 255 };
            assert!(pixel[..3].iter().all(|v| *v == want), "{pixel:?}");
        }
    }
}
