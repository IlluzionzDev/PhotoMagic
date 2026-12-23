//! Ties the window, the engine and the interface together.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use half::f16;
use pm_engine::{
    Develop, DisplaySpace, Gpu, Histogram, HistogramReader, Photo, Presenter, PreviewImage,
    ThumbnailGrid, choose_surface, memory_in_use_mb,
};
use pm_raw::PhotoInfo;
use slint::{ComponentHandle, Model as _, VecModel};
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::window::Window;

use crate::loader::{Loaded, Loader, REACH};
use crate::menu::{self, Command, MenuBar};
use crate::model::{Action, CONTROLS, Model, find_photos};
use crate::window::{UiPlatform, UiWindow};
use crate::{Wake, selftest};

pub mod ui {
    slint::include_modules!();
}

pub enum Next {
    Wait(ControlFlow),
    Exit,
}

/// Everything known about one photo so far.
#[derive(Default)]
struct Entry {
    preview: Option<PreviewImage>,
    photo: Option<Box<Photo>>,
    info: PhotoInfo,
    millis: f32,
}

pub struct App {
    pub window: Arc<Window>,
    pub gpu: Gpu,
    pub display: DisplaySpace,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    develop: Arc<Develop>,
    presenter: Presenter,
    histogram: HistogramReader,
    pub grid: ThumbnailGrid,
    pub blank_cells: usize,
    loader: Loader,
    results: Receiver<Loaded>,
    pub ui: ui::App,
    pub ui_window: Rc<UiWindow>,
    ui_texture: wgpu::Texture,
    photo_target: wgpu::Texture,
    pub model: Rc<RefCell<Model>>,
    adjustments: Rc<VecModel<ui::Adjustment>>,
    entries: HashMap<usize, Entry>,
    requested: Vec<usize>,
    last_frame: Option<wgpu::SubmissionIndex>,
    launched: bool,
    /// A full-resolution texture waiting for its next photo.
    spare_detail: Option<wgpu::Texture>,
    shown_at: Instant,
    last_input: Option<Instant>,
    label_updated: Instant,
    self_test: Option<PathBuf>,
    failure: Option<String>,
    _menu: MenuBar,
}

fn ui_texture(gpu: &Gpu, size: (u32, u32)) -> wgpu::Texture {
    use wgpu::TextureUsages as Use;
    let usage = Use::TEXTURE_BINDING | Use::RENDER_ATTACHMENT | Use::COPY_SRC;
    gpu.texture("interface", size, 1, wgpu::TextureFormat::Rgba8Unorm, usage)
}

impl App {
    pub fn new(
        event_loop: &ActiveEventLoop,
        proxy: EventLoopProxy<Wake>,
        paths: &[PathBuf],
        self_test: Option<PathBuf>,
        chart: bool,
    ) -> Result<Self> {
        let mut attributes = Window::default_attributes()
            .with_title("PhotoMagic")
            .with_inner_size(LogicalSize::new(1280.0, 780.0))
            .with_min_inner_size(LogicalSize::new(900.0, 600.0));
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attributes = attributes
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true);
        }
        // Stay hidden until the first frame is ready, to avoid a flash.
        attributes = attributes.with_visible(false);
        let window = Arc::new(event_loop.create_window(attributes)?);

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance.create_surface(window.clone())?;
        let gpu = Gpu::new(instance, Some(&surface))?;
        let capabilities = surface.get_capabilities(&gpu.adapter);
        let (format, color_space, display) =
            choose_surface(&capabilities).context("the window has no usable colour format")?;
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
        };
        surface.configure(&gpu.device, &config);
        println!("window: {format:?}, {color_space:?}");

        let ui_window = UiWindow::new(window.clone(), &gpu)?;
        slint::platform::set_platform(Box::new(UiPlatform {
            window: RefCell::new(Some(ui_window.clone())),
        }))
        .ok()
        .context("the interface was started twice")?;
        let ui = ui::App::new()?;
        if cfg!(target_os = "macos") {
            ui.set_titlebar_inset(84.0);
        }
        ui.show()?;

        let develop = Arc::new(Develop::new(&gpu, display));
        let (send, results) = channel();
        let loader = Loader::new(develop.clone(), {
            let proxy = proxy.clone();
            move |loaded| {
                let _ = send.send(loaded);
                let _ = proxy.send_event(Wake::Loaded);
            }
        });
        let model = Rc::new(RefCell::new(Model::new(find_photos(paths))));
        let adjustments = Rc::new(VecModel::from_iter(CONTROLS.iter().map(|c| ui::Adjustment {
            label: c.label.into(),
            value: 0.0,
            minimum: -c.limit,
            maximum: c.limit,
            decimals: c.decimals,
        })));
        ui.set_adjustments(adjustments.clone().into());

        let mut app = Self {
            presenter: Presenter::new(&gpu, format, display),
            histogram: HistogramReader::new(&gpu),
            grid: ThumbnailGrid::new(&gpu, display, 384),
            blank_cells: 0,
            ui_texture: ui_texture(&gpu, (config.width, config.height)),
            photo_target: gpu.photo_target((1, 1)),
            entries: HashMap::new(),
            requested: Vec::new(),
            last_frame: None,
            launched: false,
            spare_detail: None,
            shown_at: Instant::now(),
            last_input: None,
            label_updated: Instant::now(),
            failure: None,
            _menu: menu::install(proxy)?,
            window,
            gpu,
            display,
            surface,
            config,
            develop,
            loader,
            results,
            ui,
            ui_window,
            model,
            adjustments,
            self_test,
        };
        app.model.borrow_mut().chart = chart;
        app.connect();
        app.show_photo(0);
        app.draw()?;
        app.window.set_visible(true);
        Ok(app)
    }

    /// Interface callbacks only touch the model. Drawing follows from that.
    fn connect(&self) {
        macro_rules! on {
            ($name:ident, |$m:ident $(, $arg:ident)*| $body:expr) => {{
                let model = self.model.clone();
                self.ui.$name(move |$($arg),*| {
                    #[allow(unused_mut)]
                    let mut $m = model.borrow_mut();
                    $body
                });
            }};
        }
        on!(on_adjust, |m, index, value| m.adjust(index as usize, value));
        on!(on_reset, |m| m.reset());
        on!(on_open, |m| m.actions.push(Action::Open));
        on!(on_move_window, |m| m.actions.push(Action::MoveWindow));
        on!(on_show_grid, |m, on| m.show_grid(on));
        on!(on_curve_press, |m, x, y| m.curve_press(x, y));
        on!(on_curve_drag, |m, x, y| m.curve_drag(x, y));
        on!(on_curve_remove, |m, x, y| m.curve_remove(x, y));
        on!(on_photo_pressed, |m, x, y| m.drag_start(x, y));
        on!(on_photo_dragged, |m, x, y| m.drag_to(x, y));
        on!(on_photo_clicked, |m, x, y| m.clicked(x, y));
        on!(on_photo_double_clicked, |m| m.double_clicked());
        on!(on_photo_scrolled, |m, dx, dy| m.scrolled(dx, dy));
        on!(on_key, |m, text, command, shift| m.key(&text, command, shift));
    }

    fn show_photo(&mut self, index: usize) {
        let files = {
            let mut model = self.model.borrow_mut();
            model.index = index;
            model.dirty = true;
            model.files.clone()
        };
        self.loader.focus(index);
        self.shown_at = Instant::now();
        for (_, entry) in self.entries.iter_mut().filter(|(i, _)| **i != index) {
            if let Some(detail) = entry.photo.as_mut().and_then(|p| p.take_detail()) {
                self.spare_detail = Some(detail);
            }
        }
        self.entries.retain(|i, _| i.abs_diff(index) <= REACH);
        // The current photo first, then its neighbours.
        for i in [Some(index), index.checked_add(1), index.checked_sub(1)].into_iter().flatten() {
            if i < files.len() && !self.entries.contains_key(&i) {
                self.entries.insert(i, Entry::default());
                self.loader.photo(i, &files[i]);
            }
        }
        self.describe();
    }

    fn describe(&self) {
        let model = self.model.borrow();
        let name = model.files.get(model.index).and_then(|p| p.file_name());
        self.ui.set_photo_name(
            name.map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into(),
        );
        self.ui.set_message(if model.files.is_empty() {
            "Open a folder of RAW photos to begin (Cmd+O)".into()
        } else {
            self.failure.clone().unwrap_or_default().into()
        });
        let Some(entry) = self.entries.get(&model.index) else { return };
        let info = &entry.info;
        let mut lines = vec![info.camera.clone(), info.lens.clone()];
        lines.push(
            [
                info.focal_length.map(|f| format!("{f:.0} mm")),
                info.aperture.map(|a| format!("f/{a:.1}")),
                info.shutter.clone(),
                info.iso.map(|i| format!("ISO {i}")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  "),
        );
        lines.retain(|l| !l.is_empty());
        self.ui.set_photo_details(lines.join("\n").into());
    }

    pub fn wake(&mut self, wake: Wake) -> Result<()> {
        match wake {
            Wake::Menu(Command::Open) => self.model.borrow_mut().actions.push(Action::Open),
            Wake::Menu(Command::Library) => self.model.borrow_mut().show_grid(true),
            Wake::Menu(Command::Develop) => self.model.borrow_mut().show_grid(false),
            Wake::Menu(Command::Reset) => self.model.borrow_mut().reset(),
            // Waking is enough: `idle` runs next and empties the queue.
            Wake::Loaded => {}
        }
        Ok(())
    }

    fn loaded(&mut self, loaded: Loaded) {
        let current = self.model.borrow().index;
        let changed = match loaded {
            Loaded::Preview { index, preview, info } => {
                if let Some(entry) = self.entries.get_mut(&index) {
                    entry.preview = Some(preview);
                    entry.info = info;
                }
                index
            }
            Loaded::Photo { index, photo, millis } => {
                if let Some(entry) = self.entries.get_mut(&index) {
                    entry.photo = Some(photo);
                    entry.preview = None;
                    entry.millis = millis;
                }
                index
            }
            Loaded::Thumbnail { index, rgba, aspect } => {
                self.grid.insert(index, &rgba, aspect);
                let mut model = self.model.borrow_mut();
                model.dirty |= model.grid_view;
                return;
            }
            Loaded::Failed { index, reason } => {
                if index == current {
                    self.failure = Some(reason);
                }
                index
            }
        };
        if changed == current {
            self.model.borrow_mut().dirty = true;
            self.describe();
        }
    }

    pub fn window_event(&mut self, event: WindowEvent) -> Result<()> {
        match &event {
            WindowEvent::RedrawRequested => return self.draw(),
            WindowEvent::Resized(size) => {
                if size.width > 0 && size.height > 0 {
                    self.config.width = size.width;
                    self.config.height = size.height;
                    self.surface.configure(&self.gpu.device, &self.config);
                    self.ui_texture = ui_texture(&self.gpu, (size.width, size.height));
                    self.ui_window.resized(size.width, size.height);
                }
            }
            WindowEvent::DroppedFile(path) => self.open(std::slice::from_ref(path)),
            WindowEvent::CursorMoved { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::KeyboardInput { .. } => {
                self.last_input.get_or_insert_with(Instant::now);
            }
            _ => {}
        }
        self.ui_window.handle(&event);
        self.act()
    }

    pub fn act(&mut self) -> Result<()> {
        let actions = std::mem::take(&mut self.model.borrow_mut().actions);
        for action in actions {
            match action {
                Action::Show(index) => {
                    self.failure = None;
                    self.show_photo(index);
                }
                Action::Open => {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.open(&[folder]);
                    }
                }
                Action::MoveWindow => {
                    let _ = self.window.drag_window();
                }
            }
        }
        Ok(())
    }

    fn open(&mut self, paths: &[PathBuf]) {
        let files = find_photos(paths);
        if files.is_empty() {
            self.failure = Some("No RAW photos were found there".into());
            self.describe();
            return;
        }
        self.failure = None;
        self.entries.clear();
        self.spare_detail = None;
        self.requested.clear();
        self.grid = ThumbnailGrid::new(&self.gpu, self.display, 384);
        {
            let mut model = self.model.borrow_mut();
            model.grid_count = files.len();
            model.files = files;
            model.scroll = 0.0;
        }
        self.show_photo(0);
    }

    fn sync_controls(&self) {
        let mut model = self.model.borrow_mut();
        self.ui.set_grid_view(model.grid_view);
        if !std::mem::take(&mut model.controls_changed) {
            return;
        }
        for (i, value) in model.values.iter().enumerate() {
            if let Some(mut row) = self.adjustments.row_data(i).filter(|r| r.value != *value) {
                row.value = *value;
                self.adjustments.set_row_data(i, row);
            }
        }
        let path = model.curve_path();
        if self.ui.get_curve_path() != path.as_str() {
            self.ui.set_curve_path(path.into());
            let handles: Vec<_> =
                model.curve.iter().map(|p| ui::Handle { x: p.x, y: p.y }).collect();
            self.ui.set_curve_handles(Rc::new(VecModel::from(handles)).into());
        }
    }

    /// The photo area in physical window pixels.
    fn photo_rect(&self) -> [f32; 4] {
        let scale = self.window.scale_factor() as f32;
        [
            self.ui.get_photo_x(),
            self.ui.get_photo_y(),
            self.ui.get_photo_width(),
            self.ui.get_photo_height(),
        ]
        .map(|v| (v * scale).round())
    }

    pub fn photo_ready(&self) -> bool {
        self.entries.get(&self.model.borrow().index).is_some_and(|e| e.photo.is_some())
    }

    pub fn neighbours_ready(&self) -> bool {
        self.entries.values().all(|e| e.photo.is_some())
    }

    pub fn draw(&mut self) -> Result<()> {
        self.sync_controls();
        self.ui_window.draw(&self.ui_texture)?;
        let rect = self.photo_rect();
        let size = (rect[2].max(1.0) as u32, rect[3].max(1.0) as u32);
        if (self.photo_target.width(), self.photo_target.height()) != size {
            self.photo_target = self.gpu.photo_target(size);
            self.model.borrow_mut().dirty = true;
        }
        {
            let mut model = self.model.borrow_mut();
            model.scale = self.window.scale_factor() as f32;
            model.area = (rect[2], rect[3]);
            let photo = self.entries.get(&model.index).and_then(|e| e.photo.as_ref());
            if let Some(photo) = photo {
                model.photo_size = photo.size();
            }
        }

        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let measured = self.draw_photo(&mut encoder, size);

        // Taking the window's next image can wait for the display, so do it last.
        use wgpu::CurrentSurfaceTexture as Current;
        let frame = match self.surface.get_current_texture() {
            Current::Success(frame) | Current::Suboptimal(frame) => Some(frame),
            Current::Outdated | Current::Lost => {
                self.surface.configure(&self.gpu.device, &self.config);
                self.window.request_redraw();
                None
            }
            _ => None,
        };
        if let Some(frame) = &frame {
            self.presenter.render(
                &mut encoder,
                &self.photo_target.create_view(&Default::default()),
                rect,
                &self.ui_texture.create_view(&Default::default()),
                &frame.texture.create_view(&Default::default()),
            );
        }
        self.last_frame = Some(self.gpu.queue.submit([encoder.finish()]));
        if measured {
            self.histogram.submitted();
        }
        if let Some(frame) = frame {
            self.window.pre_present_notify();
            self.gpu.queue.present(frame);
            if !std::mem::replace(&mut self.launched, true)
                && std::env::var_os("PM_TRACE").is_some()
            {
                eprintln!("first frame");
            }
        }
        self.update_labels();
        Ok(())
    }

    /// Records whatever the photo area should show. Returns whether a
    /// histogram measurement was recorded too.
    fn draw_photo(&mut self, encoder: &mut wgpu::CommandEncoder, size: (u32, u32)) -> bool {
        let mut model = self.model.borrow_mut();
        if !std::mem::take(&mut model.dirty) {
            return false;
        }
        let target = self.photo_target.create_view(&Default::default());
        if model.chart {
            draw_chart(&self.gpu, &self.photo_target, self.display);
            return false;
        }
        if model.grid_view {
            let layout = model.grid_layout();
            let (count, scroll) = (model.grid_count, model.scroll);
            // Load what is visible first, then a screen either side.
            let height = size.1 as f32;
            let mut wanted: Vec<usize> = layout.visible(count, scroll, height).collect();
            wanted.extend(layout.visible(count, scroll + height, height));
            wanted.extend(layout.visible(count, scroll - height, height));
            if wanted != self.requested {
                let missing = wanted.iter().filter(|i| !self.grid.has(**i));
                let files = &model.files;
                let jobs = missing.map(|i| (*i, files[i % files.len()].clone())).collect();
                self.loader.thumbnails(jobs);
                self.requested = wanted;
            }
            self.blank_cells =
                self.grid.render(encoder, &layout, count, Some(model.index), scroll, &target, size);
            return false;
        }
        let entry = self.entries.get(&model.index);
        if let Some(photo) = entry.and_then(|e| e.photo.as_ref()) {
            self.develop.render(encoder, photo, &model.settings(), &model.view, &target, size);
            return self.histogram.record(encoder, &target, size);
        }
        if let Some(preview) = entry.and_then(|e| e.preview.as_ref()) {
            self.develop.render_preview(encoder, preview, &target, size);
            return false;
        }
        // Nothing to show yet. A pass with no drawing just clears the target.
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        false
    }

    fn update_labels(&mut self) {
        let latency = self.last_input.take().map(|t| t.elapsed());
        // Changing text redraws the interface, so do it sparingly.
        if self.label_updated.elapsed() < Duration::from_millis(400) {
            return;
        }
        self.label_updated = Instant::now();
        let model = self.model.borrow();
        let mut parts = Vec::new();
        if let Some(entry) = self.entries.get(&model.index).filter(|e| e.photo.is_some()) {
            parts.push(format!("RAW ready in {:.0} ms", entry.millis));
        }
        if let Some(latency) = latency {
            parts.push(format!("input to screen {:.1} ms", latency.as_secs_f32() * 1000.0));
        }
        if let Some(mb) = memory_in_use_mb() {
            parts.push(format!("{mb} MB"));
        }
        self.ui.set_timing(parts.join("    ").into());
        self.ui.set_zoom_label(if model.view.zoom.is_some() { "100%" } else { "Fit" }.into());
    }

    /// Prepares the current photo for zooming, once it has been on screen for a
    /// moment. Skimming through photos therefore never pays for it. Returns how
    /// long is left to wait, if it is not time yet.
    fn add_detail(&mut self) -> Option<Duration> {
        const PAUSE: Duration = Duration::from_millis(150);
        let mut model = self.model.borrow_mut();
        let photo = self.entries.get_mut(&model.index)?.photo.as_mut()?;
        if photo.has_detail() {
            return None;
        }
        let zoomed = model.view.zoom.is_some();
        if let Some(left) = PAUSE.checked_sub(self.shown_at.elapsed()).filter(|_| !zoomed) {
            return Some(left);
        }
        self.develop.add_detail(photo, self.spare_detail.take());
        model.dirty |= zoomed;
        None
    }

    /// Runs when there are no more events. Decides when to wake next.
    pub fn idle(&mut self) -> Result<Next> {
        slint::platform::update_timers_and_animations();
        while let Ok(loaded) = self.results.try_recv() {
            self.loaded(loaded);
        }
        self.act()?;
        let detail_due = self.add_detail();
        if let Some(histogram) = self.histogram.poll() {
            self.ui.set_histogram(histogram_image(&histogram));
        }
        if self.photo_ready()
            && self.neighbours_ready()
            && let Some(folder) = self.self_test.take()
        {
            selftest::run(self, &folder)?;
            return Ok(Next::Exit);
        }
        if self.model.borrow().dirty
            || self.ui_window.needs_redraw()
            || self.ui_window.is_animating()
        {
            self.window.request_redraw();
        }
        let mut wait = slint::platform::duration_until_next_timer_update();
        if let Some(left) = detail_due {
            wait = Some(wait.unwrap_or(left).min(left));
        }
        if self.histogram.is_pending() {
            wait = Some(wait.unwrap_or(Duration::MAX).min(Duration::from_millis(4)));
        }
        Ok(Next::Wait(match wait.and_then(|w| Instant::now().checked_add(w)) {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        }))
    }

    /// Blocks until the last frame is finished, ignoring background uploads.
    pub fn wait_for_frame(&self) {
        let submission_index = self.last_frame.clone();
        let _ = self.gpu.device.poll(wgpu::PollType::Wait { submission_index, timeout: None });
    }

    /// Everything on screen as sRGB pixels, for the self-test.
    pub fn screenshot(&self) -> Result<image::RgbImage> {
        let size = (self.config.width, self.config.height);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        let target = self.gpu.texture("screenshot", size, 1, format, usage);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        Presenter::new(&self.gpu, format, self.display).render(
            &mut encoder,
            &self.photo_target.create_view(&Default::default()),
            self.photo_rect(),
            &self.ui_texture.create_view(&Default::default()),
            &target.create_view(&Default::default()),
        );
        self.gpu.queue.submit([encoder.finish()]);
        let pixels = self.gpu.read_texture(&target)?;
        let rgb = pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        image::RgbImage::from_raw(size.0, size.1, rgb).context("unexpected screenshot size")
    }
}

fn histogram_image(h: &Histogram) -> slint::Image {
    const HEIGHT: usize = 96;
    // Ignore the end bins when scaling, so clipping does not flatten the rest.
    let peak = [&h.red, &h.green, &h.blue]
        .iter()
        .flat_map(|c| &c[2..254])
        .copied()
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(256, HEIGHT as u32);
    for (i, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (i % 256, HEIGHT - 1 - i / 256);
        let on = |c: &[u32; 256]| {
            let filled = (c[x] as f32 / peak).sqrt().min(1.0) * HEIGHT as f32 > y as f32;
            if filled { 190 } else { 30 }
        };
        *pixel = slint::Rgba8Pixel { r: on(&h.red), g: on(&h.green), b: on(&h.blue), a: 255 };
    }
    slint::Image::from_rgba8(pixels)
}

/// A colour-space check: each row is sRGB's purest colour on the left and the
/// display's purest on the right. On a P3 screen the halves must differ.
fn draw_chart(gpu: &Gpu, target: &wgpu::Texture, display: DisplaySpace) {
    let (width, height) = (target.width() as usize, target.height() as usize);
    let encode =
        |x: f64| if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
    let pixel = |c: [f64; 3]| [c[0], c[1], c[2], 1.0].map(f16::from_f64);
    let mut data = Vec::with_capacity(width * height);
    for y in 0..height {
        let mut pure = [0.0; 3];
        pure[(y * 3 / height).min(2)] = 1.0;
        let srgb = match display {
            DisplaySpace::Srgb => pure,
            DisplaySpace::DisplayP3 => {
                pm_engine::color::apply(&pm_engine::color::srgb_to_p3(), pure)
                    .map(|v| encode(v.max(0.0)))
            }
        };
        let (left, right) = (pixel(srgb), pixel(pure));
        data.extend((0..width).map(|x| if x < width / 2 { left } else { right }));
    }
    gpu.queue.write_texture(
        target.as_image_copy(),
        bytemuck::cast_slice(&data),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width as u32 * 8),
            rows_per_image: None,
        },
        target.size(),
    );
}
