//! Ties the window, the engine and the interface together.

mod actions;
mod photos;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use pm_catalog::{EditStore, Saver};
use pm_edit::Settings;
use pm_engine::{
    Develop, DisplaySpace, Gpu, HistogramReader, Mark, Photo, Presenter, PreviewImage,
    ThumbnailGrid, choose_surface, memory_in_use_mb,
};
use pm_export::{Exporter, Outcome};
use pm_preset::PresetLibrary;
use pm_profile::ProfileLibrary;
use pm_raw::PhotoInfo;
use slint::{ComponentHandle, Model as _};
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::window::Window;

use crate::commands::{Command, Keymap};
use crate::loader::{Loaded, Loader};
use crate::menu::MenuBar;
use crate::model::{Compare, Held, Model, Offer};
use crate::panels::{self, Panels};
use crate::pictures::{self, Pictures};
use crate::session::{self, Session};
use crate::window::{UiPlatform, UiWindow};
use crate::{Start, Wake, colours, selftest, tracing, ui};

pub enum Next {
    Wait(ControlFlow),
    Exit,
}

/// Results from background threads.
enum Message {
    Loaded(usize, Loaded),
    Exported(Outcome),
    Problem(String),
}

/// Everything known about one photo so far.
#[derive(Default)]
struct Entry {
    preview: Option<PreviewImage>,
    photo: Option<Box<Photo>>,
    info: PhotoInfo,
    millis: f32,
    /// Why there is nothing to show.
    failure: Option<String>,
}

/// How the current batch of exports is going.
#[derive(Default)]
struct Exports {
    total: usize,
    done: usize,
    failures: Vec<String>,
}

struct Status {
    text: String,
    is_problem: bool,
    /// When to stop showing it.
    until: Option<Instant>,
    offer: Option<Offer>,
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
    /// The last frame could not be measured, as the one before was not done.
    histogram_due: bool,
    /// What the histogram was measured from in the library.
    measured_small: Option<(usize, Settings)>,
    pub pictures: Pictures,
    pub grid: Option<ThumbnailGrid>,
    pub blank_cells: usize,
    requested: Vec<usize>,
    loader: Loader,
    send: Arc<dyn Fn(Message) + Send + Sync>,
    results: Receiver<Message>,
    pub ui: ui::App,
    pub ui_window: Rc<UiWindow>,
    ui_texture: wgpu::Texture,
    photo_target: wgpu::Texture,
    pub model: Rc<RefCell<Model>>,
    panels: Panels,
    entries: HashMap<usize, Entry>,
    /// A full-resolution texture waiting for its next photo.
    spare_detail: Option<wgpu::Texture>,
    last_frame: Option<wgpu::SubmissionIndex>,
    launched: bool,
    shown_at: Instant,
    last_input: Option<Instant>,
    label_updated: Instant,
    subfolders: Vec<PathBuf>,
    /// Writes edits to disk. Gone once the app has closed.
    saver: Option<Saver>,
    exporter: Option<Exporter>,
    exports: Exports,
    pub last_export: Option<PathBuf>,
    status: Option<Status>,
    data: PathBuf,
    self_test: Option<PathBuf>,
    menu: MenuBar,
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
        start: &Start,
    ) -> Result<Self> {
        let store = EditStore::open(start.data.join("edits"))?;
        let session = Session::load(&start.data);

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
        if tracing() {
            eprintln!("window: {format:?}, {color_space:?}");
        }

        let ui_window = UiWindow::new(window.clone(), &gpu)?;
        slint::platform::set_platform(Box::new(UiPlatform::new(ui_window.clone())))
            .ok()
            .context("the interface was started twice")?;
        let ui = ui::App::new()?;
        if cfg!(target_os = "macos") {
            ui.set_titlebar_inset(84.0);
        }
        ui.show()?;

        let profiles = Arc::new(ProfileLibrary::open(start.data.join("profiles")));
        let presets = PresetLibrary::open(start.data.join("presets"));
        let keymap = Keymap::load(&start.data.join("shortcuts.json"));
        let develop = Arc::new(Develop::new(&gpu, profiles.clone()));
        let (queue, results): (Sender<Message>, _) = channel();
        let send: Arc<dyn Fn(Message) + Send + Sync> = Arc::new({
            let proxy = proxy.clone();
            move |message| {
                let _ = queue.send(message);
                let _ = proxy.send_event(Wake::Results);
            }
        });
        let loader = Loader::new(develop.clone(), store.clone(), {
            let send = send.clone();
            move |round, loaded| send(Message::Loaded(round, loaded))
        });
        let saver = Saver::new(store, {
            let send = send.clone();
            move |problem| send(Message::Problem(problem))
        });
        let menu = MenuBar::install(proxy, &keymap)?;
        let mut model = Model::new(presets, profiles, keymap);
        model.chart = start.chart;
        model.export = session.export;
        if let Some(session::Panels { left, open, tabs, closed_groups, light_theme }) =
            session.panels
        {
            (model.left_tab, model.open_sections, model.tabs) = (left, open, tabs);
            (model.closed_groups, model.light_theme) = (closed_groups, light_theme);
        }
        panels::show_export_options(&ui, &model.export);
        let model = Rc::new(RefCell::new(model));
        panels::connect(&ui, &model, {
            let ui_window = ui_window.clone();
            move |text| ui_window.base_key(text)
        });

        let mut app = Self {
            presenter: Presenter::new(&gpu, format, display),
            histogram: HistogramReader::new(&gpu),
            histogram_due: false,
            measured_small: None,
            pictures: Pictures::new(&gpu, display),
            panels: Panels::new(&ui),
            grid: None,
            blank_cells: 0,
            requested: Vec::new(),
            ui_texture: ui_texture(&gpu, (config.width, config.height)),
            photo_target: gpu.photo_target((1, 1)),
            entries: HashMap::new(),
            spare_detail: None,
            last_frame: None,
            launched: false,
            shown_at: Instant::now(),
            last_input: None,
            label_updated: Instant::now(),
            subfolders: Vec::new(),
            saver: Some(saver),
            exporter: None,
            exports: Exports::default(),
            last_export: None,
            status: None,
            data: start.data.clone(),
            self_test: start.self_test.clone(),
            menu,
            model,
            window,
            gpu,
            display,
            surface,
            config,
            develop,
            loader,
            send,
            results,
            ui,
            ui_window,
        };
        match (&start.path, session.folder) {
            (Some(path), _) => app.open(path, None),
            // A disk that is not connected today is no reason to complain.
            (None, Some(folder)) if folder.is_dir() => app.open(&folder, session.photo.as_deref()),
            _ => app.describe(),
        }
        app.draw()?;
        app.window.set_visible(true);
        Ok(app)
    }
}

// Messages, the session and closing.
impl App {
    /// Where edits and the session are kept.
    pub fn data(&self) -> &Path {
        &self.data
    }

    /// Shows a short message at the bottom of the window.
    pub(super) fn say(&mut self, text: impl Into<String>, is_problem: bool) {
        let time = Duration::from_secs(if is_problem { 15 } else { 8 });
        let until = Some(Instant::now() + time);
        self.status = Some(Status { text: text.into(), is_problem, until, offer: None });
    }

    pub(super) fn read_export_options(&self) {
        panels::read_export_options(&self.ui, &mut self.model.borrow_mut().export);
    }

    /// Tells the buttons that the shortcuts in their hints have changed.
    pub(super) fn refresh_hints(&self) {
        let commands = self.ui.global::<ui::Commands>();
        commands.set_version(commands.get_version() + 1);
    }

    pub(super) fn save_session(&mut self) {
        let session = {
            let model = self.model.borrow();
            Session {
                folder: model.folder.clone(),
                photo: model.files.get(model.index).cloned(),
                export: model.export.clone(),
                panels: Some(session::Panels {
                    left: model.left_tab,
                    open: model.open_sections.clone(),
                    tabs: model.tabs.clone(),
                    closed_groups: model.closed_groups.clone(),
                    light_theme: model.light_theme,
                }),
            }
        };
        if let Err(e) = session.save(&self.data) {
            self.say(format!("{e:#}"), true);
        }
    }

    /// Asks first if photos are still being exported.
    pub fn may_quit(&self) -> bool {
        if !self.is_exporting() {
            return true;
        }
        let left = self.exports.total - self.exports.done;
        let answer = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Photos are still being exported")
            .set_description(format!("{left} still to go. Quit anyway?"))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        answer == rfd::MessageDialogResult::Yes
    }

    /// Finishes and saves everything. Safe to call more than once.
    pub fn close(&mut self) {
        self.model.borrow_mut().let_go();
        let _ = self.act();
        self.read_export_options();
        self.save_session();
        // Dropping the saver waits for the disk.
        self.saver = None;
    }
}

// Events and drawing.
impl App {
    /// From the menu bar. A text field gets the first chance at things like undo.
    pub fn command(&mut self, command: Command) {
        let keys = self.model.borrow().keymap.keys(command).to_vec();
        match keys.iter().find(|k| k.command) {
            Some(keys) if self.ui.get_typing() => {
                self.ui_window.send_shortcut(&keys.typed(), true, keys.alt, keys.shift);
            }
            _ => self.model.borrow_mut().choose_command(command),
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
            WindowEvent::DroppedFile(path) if actions::can_import(path) => {
                self.import(std::slice::from_ref(path));
            }
            WindowEvent::DroppedFile(path) => self.open(path, None),
            WindowEvent::PinchGesture { delta, .. } => {
                self.model.borrow_mut().zoom_by(1.0 + *delta as f32);
            }
            WindowEvent::ModifiersChanged(now) => {
                let state = now.state();
                let command =
                    if cfg!(target_os = "macos") { state.super_key() } else { state.control_key() };
                let held = Held { command, shift: state.shift_key(), alt: state.alt_key() };
                self.model.borrow_mut().hold(held);
            }
            WindowEvent::CursorMoved { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::KeyboardInput { .. }
                if tracing() =>
            {
                self.last_input.get_or_insert_with(Instant::now);
            }
            _ => {}
        }
        self.ui_window.handle(&event);
        self.act()
    }

    /// Shows the model's state in the interface.
    fn sync(&mut self) {
        self.inform();
        let model = self.model.borrow();
        self.presenter.surround = if model.light_theme { 0.62 } else { 0.115 };
        self.panels.show(&self.ui, &model);
        let browsing = model.browse;
        drop(model);

        let can_undo = self.model.borrow().can_undo_together();
        self.status.take_if(|s| {
            s.until.is_some_and(|t| t <= Instant::now())
                || matches!(s.offer, Some(Offer::UndoTogether)) && !can_undo
        });
        let (text, is_problem, offer) = match &self.status {
            Some(s) => (s.text.as_str(), s.is_problem, s.offer.as_ref()),
            None => match browsing {
                Some(b) if b.profiles => {
                    ("Click a profile to use it. Escape goes back.", false, None)
                }
                Some(_) => ("Click a preset to use it. Escape goes back.", false, None),
                None => ("", false, None),
            },
        };
        self.ui.set_status(text.into());
        self.ui.set_status_is_problem(is_problem);
        self.ui.set_status_button(
            match offer {
                None => "",
                Some(Offer::CancelExport) => "Cancel",
                Some(Offer::ShowExported) => "Show file",
                Some(_) => "Undo",
            }
            .into(),
        );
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

    pub fn draw(&mut self) -> Result<()> {
        // Measure the photo area first: the crop frame depends on it.
        let rect = self.photo_rect();
        let size = (rect[2].max(1.0) as u32, rect[3].max(1.0) as u32);
        let warnings = {
            let mut model = self.model.borrow_mut();
            model.scale = self.window.scale_factor() as f32;
            model.area = (size.0 as f32, size.1 as f32);
            if (self.photo_target.width(), self.photo_target.height()) != size {
                self.photo_target = self.gpu.photo_target(size);
                model.dirty = true;
            }
            model.warnings()
        };
        self.sync();
        self.ui_window.draw(&self.ui_texture)?;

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
                warnings,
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
            if !std::mem::replace(&mut self.launched, true) && tracing() {
                eprintln!("first frame");
            }
        }
        if tracing() {
            self.show_timings();
        }
        Ok(())
    }

    /// Records whatever the photo area should show. Returns whether a
    /// histogram measurement was recorded too.
    fn draw_photo(&mut self, encoder: &mut wgpu::CommandEncoder, size: (u32, u32)) -> bool {
        let model_cell = self.model.clone();
        let mut model = model_cell.borrow_mut();
        if !std::mem::take(&mut model.dirty) {
            return false;
        }
        let model = &mut *model;
        if model.browse.is_none() && self.ui.global::<ui::Stage>().get_tiles().row_count() > 0 {
            Panels::show_tiles(&self.ui, model, Vec::new());
            self.pictures.forget_tiles();
        }
        if model.chart {
            pictures::draw_chart(&self.gpu, &self.photo_target, self.display);
            return false;
        }
        if model.grid_view && !model.files.is_empty() {
            let target = self.photo_target.create_view(&Default::default());
            self.draw_grid(encoder, model, &target, size);
            return self.measure_small(encoder, model);
        }
        self.measured_small = None;
        let entry = self.entries.get(&model.index);
        let photo = entry.and_then(|e| e.photo.as_deref());
        let (develop, target) = (&self.develop, &self.photo_target);
        if model.browse.is_some() {
            let (labels, missing) =
                self.pictures.draw_tiles(encoder, develop, model, photo, target);
            Panels::show_tiles(&self.ui, model, labels);
            // The rest follows in the next frames.
            model.dirty = missing;
            return false;
        }
        if let (Some(photo), Some(placement)) = (photo, model.placement()) {
            let measured = if model.is_split() {
                let other = match model.compare {
                    Compare::Reference(index) => {
                        let other = self.entries.get(&index).and_then(|e| e.photo.as_deref());
                        other.map(|photo| (photo, model.settings_of(index)))
                    }
                    _ => Some((photo, model.before())),
                };
                self.pictures.draw_pair(encoder, develop, model, photo, placement, other, target)
            } else {
                self.pictures.draw(encoder, develop, model, photo, placement, target);
                target
            };
            if model.shows_sharpening() {
                return false;
            }
            let size = (measured.width(), measured.height());
            let view = measured.create_view(&Default::default());
            let recorded = self.histogram.record(encoder, &view, size);
            self.histogram_due = !recorded;
            return recorded;
        }
        match entry.and_then(|e| e.preview.as_ref()) {
            Some(preview) if !model.is_split() => {
                let settings = model.settings();
                develop.render_preview(encoder, preview, &settings, self.display, target);
            }
            // Nothing to show yet.
            _ => pictures::clear(encoder, target),
        }
        false
    }

    /// Measures the current photo for the histogram while the library shows, if
    /// it has changed since the last time.
    fn measure_small(&mut self, encoder: &mut wgpu::CommandEncoder, model: &Model) -> bool {
        let photo = self.entries.get(&model.index).and_then(|e| e.photo.as_deref());
        let of = Some((model.index, model.settings()));
        let Some(photo) = photo.filter(|_| self.measured_small != of) else { return false };
        self.histogram_due = self.histogram.is_pending();
        if self.histogram_due {
            return false;
        }
        let small = self.pictures.draw_small(encoder, &self.develop, model, photo);
        self.measured_small = of;
        let size = (small.width(), small.height());
        self.histogram.record(encoder, &small.create_view(&Default::default()), size)
    }

    fn draw_grid(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        model: &Model,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let layout = model.grid_layout();
        let (count, scroll, height) = (model.grid_count, model.scroll, size.1 as f32);
        // Room for what is visible and a screen either side, with a row to spare.
        let screen = (height / (layout.cell.1 + layout.gap)).ceil() as u32 + 1;
        // In steps, so that resizing the window rarely starts it again.
        let needed = (screen * 3 * layout.columns as u32).next_multiple_of(48).min(256);
        let grid = match self.grid.take() {
            Some(grid) if grid.capacity() >= needed => self.grid.insert(grid),
            _ => {
                self.requested.clear();
                self.grid.insert(ThumbnailGrid::new(&self.gpu, self.display, needed))
            }
        };
        // Load what is visible first, then a screen either side.
        let mut wanted: Vec<usize> = layout.visible(count, scroll, height).collect();
        wanted.extend(layout.visible(count, scroll + height, height));
        wanted.extend(layout.visible(count, scroll - height, height));
        if wanted != self.requested {
            let missing = wanted.iter().filter(|i| !grid.has(**i));
            let files = &model.files;
            let jobs = missing.map(|i| (*i, files[i % files.len()].clone())).collect();
            self.loader.thumbnails(jobs);
            self.requested = wanted;
        }
        let mark = |i: usize| Mark {
            current: i == model.index,
            selected: model.selection.contains(&i),
            edited: model.is_edited(i),
        };
        self.blank_cells = grid.render(encoder, &layout, count, &mark, scroll, target, size);
    }

    fn show_timings(&mut self) {
        let latency = self.last_input.take().map(|t| t.elapsed());
        // Changing text redraws the interface, so do it sparingly.
        if self.label_updated.elapsed() < Duration::from_millis(400) {
            return;
        }
        self.label_updated = Instant::now();
        let mut parts = Vec::new();
        let index = self.model.borrow().index;
        if let Some(entry) = self.entries.get(&index).filter(|e| e.photo.is_some()) {
            parts.push(format!("RAW ready in {:.0} ms", entry.millis));
        }
        if let Some(latency) = latency {
            parts.push(format!("input to screen {:.1} ms", latency.as_secs_f32() * 1000.0));
        }
        if let Some(mb) = memory_in_use_mb() {
            parts.push(format!("{mb} MB"));
        }
        self.ui.set_timing(parts.join("    ").into());
    }

    /// Runs when there are no more events. Decides when to wake next.
    pub fn idle(&mut self) -> Result<Next> {
        slint::platform::update_timers_and_animations();
        while let Ok(message) = self.results.try_recv() {
            match message {
                Message::Loaded(round, loaded) if round == self.loader.round() => {
                    self.loaded(loaded);
                }
                Message::Loaded(..) => {}
                Message::Exported(outcome) => self.exported(outcome),
                Message::Problem(text) => self.say(text, true),
            }
        }
        self.act()?;
        let detail_due = self.add_detail();
        if let Some(histogram) = self.histogram.poll() {
            let adjust = self.ui.global::<ui::Adjust>();
            adjust.set_histogram(colours::histogram(&histogram));
            let [shadows, highlights] = colours::clipped(&histogram);
            adjust.set_clips_shadows(shadows);
            adjust.set_clips_highlights(highlights);
            if std::mem::take(&mut self.histogram_due) {
                self.model.borrow_mut().dirty = true;
            }
        }
        if self.photo_ready()
            && self.neighbours_ready()
            && let Some(folder) = self.self_test.take()
        {
            selftest::run(self, &folder)?;
            return Ok(Next::Exit);
        }
        self.sync();
        if self.model.borrow().dirty
            || self.ui_window.needs_redraw()
            || self.ui_window.is_animating()
        {
            self.window.request_redraw();
        }
        let status_ends = self.status.as_ref().and_then(|s| s.until);
        let wait = [
            slint::platform::duration_until_next_timer_update(),
            detail_due,
            status_ends.map(|t| t.saturating_duration_since(Instant::now())),
            self.histogram.is_pending().then_some(Duration::from_millis(4)),
        ];
        let wait = wait.into_iter().flatten().min();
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
        let mut presenter = Presenter::new(&self.gpu, format, self.display);
        presenter.surround = self.presenter.surround;
        presenter.render(
            &mut encoder,
            &self.photo_target.create_view(&Default::default()),
            self.photo_rect(),
            self.model.borrow().warnings(),
            &self.ui_texture.create_view(&Default::default()),
            &target.create_view(&Default::default()),
        );
        self.gpu.queue.submit([encoder.finish()]);
        let pixels = self.gpu.read_texture(&target)?;
        let rgb = pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        image::RgbImage::from_raw(size.0, size.1, rgb).context("unexpected screenshot size")
    }
}
