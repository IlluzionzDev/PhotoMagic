//! Ties the window, the engine and the interface together.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use half::f16;
use pm_catalog::{EditStore, Saver};
use pm_edit::Slider;
use pm_engine::{
    Develop, DisplaySpace, Gpu, Histogram, HistogramReader, Photo, Presenter, PreviewImage,
    ThumbnailGrid, Warnings, choose_surface, memory_in_use_mb, needs_detail,
};
use pm_export::{ColourSpace, Exporter, Job, Outcome};
use pm_raw::PhotoInfo;
use slint::{ComponentHandle, Model as _, ModelRc, SharedString, VecModel};
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::window::Window;

use crate::loader::{Loaded, Loader};
use crate::menu::{self, MenuBar, Shortcut};
use crate::model::{Action, ExportScope, Model, RATIOS, Row, RowState, Tool};
use crate::session::Session;
use crate::window::{UiPlatform, UiWindow};
use crate::{Start, Wake, folders, selftest, tracing};

pub mod ui {
    slint::include_modules!();
}

/// GPU memory for decoded photos. The current photo always gets what it needs;
/// its neighbours are only loaded ahead if they fit as well.
const PHOTO_BUDGET: u64 = 800 << 20;

/// Longest sides offered for export.
const EXPORT_SIZES: [(&str, Option<u32>); 5] = [
    ("Full size", None),
    ("4096 pixels", Some(4096)),
    ("3000 pixels", Some(3000)),
    ("2048 pixels", Some(2048)),
    ("1080 pixels", Some(1080)),
];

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
    pub model: Rc<std::cell::RefCell<Model>>,
    rows: Rc<VecModel<ui::SliderRow>>,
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
    _menu: MenuBar,
}

fn ui_texture(gpu: &Gpu, size: (u32, u32)) -> wgpu::Texture {
    use wgpu::TextureUsages as Use;
    let usage = Use::TEXTURE_BINDING | Use::RENDER_ATTACHMENT | Use::COPY_SRC;
    gpu.texture("interface", size, 1, wgpu::TextureFormat::Rgba8Unorm, usage)
}

fn model_of<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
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

        let develop = Arc::new(Develop::new(&gpu, display));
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
        let rows = Rc::new(VecModel::from(vec![ui::SliderRow::default(); Slider::ALL.len()]));
        let mut model = Model::default();
        model.chart = start.chart;
        model.export = session.export;

        let mut app = Self {
            presenter: Presenter::new(&gpu, format, display),
            histogram: HistogramReader::new(&gpu),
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
            _menu: menu::install(proxy)?,
            model: Rc::new(std::cell::RefCell::new(model)),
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
            rows,
        };
        app.connect();
        app.fill_choices();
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
        on!(on_row_grab, |m, index| m.row_grab(index as usize));
        on!(on_row_drag, |m, by| m.row_drag(by));
        on!(on_let_go, |m| m.let_go());
        on!(on_row_reset, |m, index| m.row_reset(index as usize));
        on!(on_row_type, |m, index, text| m.row_type(index as usize, &text));
        on!(on_curve_press, |m, x, y| m.curve_press(x, y));
        on!(on_curve_drag, |m, x, y| m.curve_drag(x, y));
        on!(on_curve_remove, |m, x, y| m.curve_remove(x, y));
        on!(on_as_shot, |m| m.use_as_shot());
        on!(on_toggle_warning, |m, highlights| m.toggle_warning(highlights));
        on!(on_set_ratio, |m, choice| m.set_ratio(choice as usize));
        on!(on_reset_crop, |m| m.reset_crop());
        on!(on_turn, |m, quarter_turns| m.turn(quarter_turns as u32));
        on!(on_open, |m| m.actions.push(Action::ChooseFolder));
        on!(on_open_folder, |m, row| m.actions.push(Action::OpenRow(row as usize)));
        on!(on_move_window, |m| m.actions.push(Action::MoveWindow));
        on!(on_show_grid, |m, on| m.show_grid(on));
        on!(on_photo_pressed, |m, x, y| m.pressed(x, y));
        on!(on_photo_dragged, |m, x, y| m.dragged(x, y));
        on!(on_photo_hovered, |m, x, y| m.hovered(x, y));
        on!(on_photo_clicked, |m, x, y| m.clicked(x, y));
        on!(on_photo_double_clicked, |m, x, y| m.double_clicked(x, y));
        on!(on_photo_scrolled, |m, dx, dy, command| m.scrolled(dx, dy, command));
        on!(on_choose_export_folder, |m| m.actions.push(Action::ChooseExportFolder));
        on!(on_export, |m, this| m.actions.push(Action::Export(if this {
            ExportScope::ThisPhoto
        } else {
            ExportScope::EditedPhotos
        })));
        on!(on_show_exported, |m| m.actions.push(Action::ShowExported));
        on!(on_cancel_export, |m| m.actions.push(Action::CancelExport));
        on!(on_key, |m, text, command, shift, alt| m.key(&text, command, shift, alt));
    }

    /// Fills in the parts of the interface that never change afterwards.
    fn fill_choices(&self) {
        let names =
            |names: Vec<&str>| model_of(names.into_iter().map(SharedString::from).collect());
        self.ui.set_sliders(self.rows.clone().into());
        self.ui.set_ratios(names(RATIOS.map(|(name, _)| name).into()));
        self.ui.set_export_sizes(names(EXPORT_SIZES.map(|(name, _)| name).into()));
        let options = &self.model.borrow().export;
        let size = EXPORT_SIZES.iter().position(|(_, edge)| *edge == options.long_edge);
        self.ui.set_export_size(size.unwrap_or(0) as i32);
        self.ui.set_export_quality(f32::from(options.quality));
        self.ui.set_export_space(i32::from(options.space == ColourSpace::DisplayP3));
        self.ui.set_export_metadata(options.metadata);
    }

    /// Copies the export panel's choices into the model.
    fn read_export_options(&self) {
        let options = &mut self.model.borrow_mut().export;
        options.quality = self.ui.get_export_quality().round().clamp(1.0, 100.0) as u8;
        options.long_edge =
            EXPORT_SIZES.get(self.ui.get_export_size() as usize).and_then(|(_, edge)| *edge);
        options.space = if self.ui.get_export_space() == 1 {
            ColourSpace::DisplayP3
        } else {
            ColourSpace::Srgb
        };
        options.metadata = self.ui.get_export_metadata();
    }
}

// Folders and photos.
impl App {
    /// Opens a folder, or the folder a photo is in.
    pub fn open(&mut self, path: &Path, photo: Option<&Path>) {
        // Full paths, so the folder panel can always go up a level.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let (folder, photo) = if path.is_dir() {
            (path.as_path(), photo)
        } else {
            (path.parent().unwrap_or(&path), Some(path.as_path()))
        };
        let listing = match folders::list(folder) {
            Ok(listing) => listing,
            Err(e) => return self.say(format!("{e:#}"), true),
        };
        let index = photo.and_then(|p| listing.photos.iter().position(|q| q == p)).unwrap_or(0);
        self.entries.clear();
        self.spare_detail = None;
        self.requested.clear();
        self.grid = None;
        self.loader.open(listing.photos.clone());
        let count = listing.photos.len();
        self.model.borrow_mut().open(Some(folder.to_owned()), listing.photos);
        self.list_folders(folder, count, listing.folders);
        self.show_photo(index);
        self.save_session();
    }

    fn list_folders(&mut self, folder: &Path, photos: usize, inside: Vec<PathBuf>) {
        let row = |path: &Path, depth| ui::FolderRow {
            name: folders::name(path).into(),
            depth,
            current: false,
            photos: 0,
        };
        let mut rows = Vec::new();
        let mut paths = Vec::new();
        if let Some(parent) = folder.parent() {
            let parent_row = row(parent, 0);
            rows.push(ui::FolderRow {
                name: format!("↑ {}", parent_row.name).into(),
                ..parent_row
            });
            paths.push(parent.to_owned());
        }
        rows.push(ui::FolderRow { current: true, photos: photos as i32, ..row(folder, 0) });
        paths.push(folder.to_owned());
        rows.extend(inside.iter().map(|path| row(path, 1)));
        paths.extend(inside);
        self.ui.set_folders(model_of(rows));
        self.subfolders = paths;
    }

    fn show_photo(&mut self, index: usize) {
        self.model.borrow_mut().show(index);
        self.shown_at = Instant::now();
        self.arrange();
        self.model.borrow_mut().shown();
        self.photo_changed();
    }

    /// Decides which photos stay in memory and which to load next.
    fn arrange(&mut self) {
        let model = self.model.borrow();
        let (index, count) = (model.index, model.files.len());
        let mut wanted = Vec::new();
        if index < count {
            wanted.push(index);
            if !model.grid_view {
                let current = self.entries.get(&index).and_then(|e| e.photo.as_ref());
                let room = current.map_or(2, |photo| {
                    PHOTO_BUDGET.saturating_sub(photo.bytes(true)) / photo.bytes(false)
                });
                let neighbours = [model.direction, -model.direction]
                    .into_iter()
                    .filter_map(|by| index.checked_add_signed(by))
                    .filter(|i| *i < count);
                wanted.extend(neighbours.take(room as usize));
            }
        }
        // Only the photo being worked on has full resolution.
        for (_, entry) in self.entries.iter_mut().filter(|(i, _)| **i != index || model.grid_view) {
            if let Some(detail) = entry.photo.as_mut().and_then(|p| p.take_detail()) {
                self.spare_detail = Some(detail);
            }
        }
        if model.grid_view {
            self.spare_detail = None;
        }
        self.entries.retain(|i, _| wanted.contains(i));
        let mut jobs = Vec::new();
        for i in &wanted {
            let entry = self.entries.entry(*i).or_default();
            if entry.photo.is_none() && entry.failure.is_none() {
                jobs.push((*i, model.files[*i].clone()));
            }
        }
        self.loader.photos(&wanted, jobs);
    }

    /// Brings everything that depends on the current photo up to date.
    fn photo_changed(&mut self) {
        {
            let mut model = self.model.borrow_mut();
            let photo = self.entries.get(&model.index).and_then(|e| e.photo.as_ref());
            model.frame = photo.map(|p| p.size(0));
            model.as_shot = photo.map(|p| p.as_shot());
            model.dirty = true;
        }
        self.describe();
    }

    fn describe(&self) {
        let model = self.model.borrow();
        let name = model.files.get(model.index).map(|p| folders::name(p));
        let entry = self.entries.get(&model.index);
        self.ui.set_message(match (&model.folder, &name, entry.and_then(|e| e.failure.as_ref())) {
            (None, ..) => {
                let key = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
                format!("Open a folder of RAW photos to begin ({key}+O)").into()
            }
            (Some(folder), None, _) => format!(
                "There are no RAW photos in “{}”. Choose another folder on the left.",
                folders::name(folder)
            )
            .into(),
            (_, Some(name), Some(reason)) => format!("{name} could not be opened: {reason}").into(),
            _ => SharedString::default(),
        });
        self.ui.set_photo_name(
            name.map(|n| format!("{n}   {} of {}", model.index + 1, model.files.len()))
                .unwrap_or_default()
                .into(),
        );
        let info = entry.map(|e| e.info.clone()).unwrap_or_default();
        let exposure = [
            info.focal_length.map(|f| format!("{f:.0} mm")),
            info.aperture.map(|a| format!("f/{a:.1}")),
            info.shutter,
            info.iso.map(|i| format!("ISO {i}")),
        ];
        let exposure = exposure.into_iter().flatten().collect::<Vec<_>>().join("  ");
        let mut lines = vec![info.camera, info.lens, exposure];
        lines.retain(|l| !l.is_empty());
        self.ui.set_photo_details(lines.join("\n").into());
    }

    fn loaded(&mut self, loaded: Loaded) {
        let current = self.model.borrow().index;
        let changed = match loaded {
            Loaded::Edit { index, id, settings } => {
                self.model.borrow_mut().add_document(index, id, settings);
                return;
            }
            Loaded::EditProblem { index, reason } => {
                let name = self.model.borrow().files.get(index).map(|p| folders::name(p));
                return self.say(format!("{}: {reason}", name.unwrap_or_default()), true);
            }
            Loaded::Thumbnail { index, rgba, aspect } => {
                if let Some(grid) = &mut self.grid {
                    grid.insert(index, &rgba, aspect);
                }
                let mut model = self.model.borrow_mut();
                model.dirty |= model.grid_view;
                return;
            }
            Loaded::Preview { index, preview, info } => {
                if let Some(entry) = self.entries.get_mut(&index) {
                    entry.preview = Some(preview);
                    entry.info = *info;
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
            Loaded::Failed { index, reason } => {
                if let Some(entry) = self.entries.get_mut(&index) {
                    entry.failure = Some(reason);
                }
                index
            }
        };
        if changed == current {
            // Its real size is known now, so the plan may change.
            if self.photo_ready() {
                self.arrange();
            }
            self.photo_changed();
        }
    }

    pub fn photo_ready(&self) -> bool {
        self.entries.get(&self.model.borrow().index).is_some_and(|e| e.photo.is_some())
    }

    pub fn neighbours_ready(&self) -> bool {
        self.entries.values().all(|e| e.photo.is_some())
    }

    /// Where edits and the session are kept.
    pub fn data(&self) -> &Path {
        &self.data
    }

    /// GPU memory held by decoded photos, for the self-test.
    pub fn photo_bytes(&self) -> u64 {
        let photos = self.entries.values().filter_map(|e| e.photo.as_ref());
        photos.map(|p| p.bytes(p.has_detail())).sum()
    }
}

// Things the model asks for.
impl App {
    pub fn act(&mut self) -> Result<()> {
        loop {
            let actions = std::mem::take(&mut self.model.borrow_mut().actions);
            if actions.is_empty() {
                return Ok(());
            }
            for action in actions {
                self.perform(action);
            }
        }
    }

    fn perform(&mut self, action: Action) {
        match action {
            Action::Show(index) => self.show_photo(index),
            Action::ViewChanged => {
                self.shown_at = Instant::now();
                self.arrange();
            }
            Action::ChooseFolder => {
                let start = self.model.borrow().folder.clone();
                if let Some(folder) = choose_folder("Open a folder of photos", start.as_deref()) {
                    self.open(&folder, None);
                }
            }
            Action::OpenRow(row) => {
                if let Some(folder) = self.subfolders.get(row).cloned() {
                    self.open(&folder, None);
                }
            }
            Action::MoveWindow => {
                let _ = self.window.drag_window();
            }
            Action::Save(request) => {
                if let Some(saver) = &self.saver {
                    saver.save(request);
                }
            }
            Action::PickNeutral(at) => self.pick_neutral(at),
            Action::ChooseExportFolder => {
                self.choose_export_folder();
            }
            Action::Export(scope) => self.export(scope),
            Action::CancelExport => {
                if let Some(exporter) = &self.exporter {
                    exporter.cancel_waiting();
                }
                // The one in progress still finishes, and reports as usual.
                self.exports.total = (self.exports.done + 1).min(self.exports.total);
                self.export_progress();
            }
            Action::ShowExported => {
                if let Some(Err(e)) = self.last_export.as_deref().map(folders::reveal) {
                    self.say(format!("{e:#}"), true);
                }
            }
        }
    }

    fn pick_neutral(&mut self, at: [f32; 2]) {
        let turns = self.model.borrow().settings().turns;
        let index = self.model.borrow().index;
        let Some(photo) = self.entries.get(&index).and_then(|e| e.photo.as_ref()) else { return };
        match self.develop.pick_neutral(photo, turns, at) {
            Ok(Some(light)) => self.model.borrow_mut().set_neutral(light),
            Ok(None) => self.say(
                "That spot is too bright or too dark to measure. Pick something grey.".into(),
                true,
            ),
            Err(e) => self.say(format!("{e:#}"), true),
        }
    }

    fn choose_export_folder(&mut self) -> bool {
        let start = {
            let model = self.model.borrow();
            model.export.folder.clone().or_else(|| model.folder.clone())
        };
        let chosen = choose_folder("Export to", start.as_deref());
        let ok = chosen.is_some();
        if ok {
            self.model.borrow_mut().export.folder = chosen;
        }
        ok
    }

    fn export(&mut self, scope: ExportScope) {
        self.read_export_options();
        if self.model.borrow().export.folder.is_none() && !self.choose_export_folder() {
            return;
        }
        let jobs: Vec<Job> = {
            let mut model = self.model.borrow_mut();
            model.export_open = false;
            let photos = match scope {
                ExportScope::ThisPhoto if model.can_edit() => vec![model.index],
                ExportScope::ThisPhoto => Vec::new(),
                ExportScope::EditedPhotos => model.edited(),
            };
            let job = |i: usize| Job {
                source: model.files[i].clone(),
                settings: model.settings_of(i),
                options: model.export.clone(),
            };
            photos.into_iter().map(job).collect()
        };
        if self.exports.done == self.exports.total {
            self.exports = Exports::default();
        }
        self.exports.total += jobs.len();
        let exporter = self.exporter.get_or_insert_with(|| {
            let send = self.send.clone();
            Exporter::new(&self.gpu, move |outcome| send(Message::Exported(outcome)))
        });
        jobs.into_iter().for_each(|job| exporter.add(job));
        self.export_progress();
        self.save_session();
    }

    fn exported(&mut self, outcome: Outcome) {
        self.exports.done += 1;
        match outcome.result {
            Ok(path) => self.last_export = Some(path),
            Err(e) => {
                self.exports.failures.push(format!("{}: {e:#}", folders::name(&outcome.source)));
            }
        }
        self.export_progress();
    }

    pub fn is_exporting(&self) -> bool {
        self.exports.done < self.exports.total
    }

    fn export_progress(&mut self) {
        let Exports { total, done, failures } = &self.exports;
        let made = done - failures.len();
        let photos = |n: usize| if n == 1 { "1 photo".into() } else { format!("{n} photos") };
        if done < total {
            let text = format!("Exporting {} of {total}…", done + 1);
            self.status = Some(Status { text, is_problem: false, until: None });
        } else if let Some(first) = failures.first() {
            let text = format!("{} exported, {} failed. {first}", photos(made), failures.len());
            self.status = Some(Status { text, is_problem: true, until: None });
        } else if made > 0 {
            self.say(format!("{} exported", photos(made)), false);
        }
    }

    /// Shows a short message at the bottom of the window.
    fn say(&mut self, text: String, is_problem: bool) {
        let time = Duration::from_secs(if is_problem { 15 } else { 8 });
        self.status = Some(Status { text, is_problem, until: Some(Instant::now() + time) });
    }

    fn save_session(&mut self) {
        let session = {
            let model = self.model.borrow();
            Session {
                folder: model.folder.clone(),
                photo: model.files.get(model.index).cloned(),
                export: model.export.clone(),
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
    pub fn menu(&mut self, shortcut: Shortcut) {
        let Shortcut { key, command, shift, alt } = shortcut;
        if command {
            self.ui_window.send_shortcut(key, shift, alt);
        } else {
            self.model.borrow_mut().key(key, false, false, false);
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
            WindowEvent::DroppedFile(path) => self.open(path, None),
            WindowEvent::PinchGesture { delta, .. } => {
                self.model.borrow_mut().zoom_by(1.0 + *delta as f32);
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

    /// Shows the model's state in the interface. Setting something to the value
    /// it already has costs nothing and redraws nothing.
    fn sync(&mut self) {
        let model = self.model.borrow();
        let ui = &self.ui;
        for (i, slider) in Slider::ALL.into_iter().enumerate() {
            let title = match slider {
                Slider::Temperature => "White balance",
                Slider::Exposure => "Light",
                Slider::Clarity => "Presence",
                _ => "",
            };
            let row = slider_row(title, model.row_state(Row::Slider(slider)));
            if self.rows.row_data(i).as_ref() != Some(&row) {
                self.rows.set_row_data(i, row);
            }
        }
        ui.set_angle(slider_row("", model.row_state(Row::Angle)));
        let path = model.curve_path();
        if ui.get_curve_path() != path.as_str() {
            ui.set_curve_path(path.into());
            let points = model.curve_points();
            ui.set_curve_handles(model_of(
                points.iter().map(|p| ui::Handle { x: p.x, y: p.y }).collect(),
            ));
        }

        ui.set_can_edit(model.can_edit());
        ui.set_grid_view(model.grid_view);
        ui.set_zoom_label(model.zoom_label().into());
        ui.set_pointer(model.pointer_shape() as i32);
        ui.set_warn_highlights(model.warnings.highlights);
        ui.set_warn_shadows(model.warnings.shadows);
        ui.set_picking(model.tool == Tool::PickNeutral);
        if let Tool::Crop(tool) = &model.tool {
            ui.set_ratio(tool.ratio as i32);
        }
        let frame = model.crop_frame();
        ui.set_cropping(frame.is_some());
        if let Some([x, y, width, height]) = frame.map(|f| f.map(|v| v / model.scale)) {
            ui.set_crop_frame(ui::Frame { x, y, width, height });
        }

        if ui.get_export_open() != model.export_open {
            ui.set_export_open(model.export_open);
            if !model.export_open {
                // Whatever had the keyboard in the panel is gone now.
                ui.invoke_focus_photo();
            }
        }
        if model.export_open {
            ui.set_edited_count(model.edited().len() as i32);
            let folder = model.export.folder.as_deref().map(folders::name);
            ui.set_export_folder(folder.unwrap_or_else(|| "Not chosen yet".into()).into());
        }
        drop(model);

        self.status.take_if(|s| s.until.is_some_and(|t| t <= Instant::now()));
        let (text, is_problem) =
            self.status.as_ref().map_or(("", false), |s| (s.text.as_str(), s.is_problem));
        ui.set_status(text.into());
        ui.set_status_is_problem(is_problem);
        ui.set_exporting(self.is_exporting());
        ui.set_can_show_exported(
            self.last_export.is_some() && !self.is_exporting() && self.status.is_some(),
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
            if model.grid_view { Warnings::default() } else { model.warnings }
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
        let target = self.photo_target.create_view(&Default::default());
        if model.chart {
            draw_chart(&self.gpu, &self.photo_target, self.display);
            return false;
        }
        if model.grid_view && !model.files.is_empty() {
            self.draw_grid(encoder, &model, &target, size);
            return false;
        }
        let entry = self.entries.get(&model.index);
        let photo = entry.and_then(|e| e.photo.as_ref());
        if let (Some(photo), Some(placement)) = (photo, model.placement()) {
            let settings = model.settings();
            self.develop.render(encoder, photo, &settings, &placement, &target, size);
            return self.histogram.record(encoder, &target, size);
        }
        if let Some(preview) = entry.and_then(|e| e.preview.as_ref()) {
            self.develop.render_preview(encoder, preview, &model.settings(), &target, size);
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
        let edited = |i: usize| model.is_edited(i);
        self.blank_cells =
            grid.render(encoder, &layout, count, Some(model.index), &edited, scroll, target, size);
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

    /// Prepares the current photo for zooming, once it has been on screen for a
    /// moment. Skimming through photos therefore never pays for it. Returns how
    /// long is left to wait, if it is not time yet.
    fn add_detail(&mut self) -> Option<Duration> {
        const PAUSE: Duration = Duration::from_millis(150);
        let mut model = self.model.borrow_mut();
        let photo = self.entries.get_mut(&model.index)?.photo.as_mut()?;
        if photo.has_detail() || model.grid_view {
            return None;
        }
        let zoomed = model.placement().is_some_and(|p| needs_detail(p.zoom));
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
            self.ui.set_histogram(histogram_image(&histogram));
            let [shadows, highlights] = clipped(&histogram);
            self.ui.set_clips_shadows(shadows);
            self.ui.set_clips_highlights(highlights);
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
        Presenter::new(&self.gpu, format, self.display).render(
            &mut encoder,
            &self.photo_target.create_view(&Default::default()),
            self.photo_rect(),
            self.model.borrow().warnings,
            &self.ui_texture.create_view(&Default::default()),
            &target.create_view(&Default::default()),
        );
        self.gpu.queue.submit([encoder.finish()]);
        let pixels = self.gpu.read_texture(&target)?;
        let rgb = pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        image::RgbImage::from_raw(size.0, size.1, rgb).context("unexpected screenshot size")
    }
}

fn choose_folder(title: &str, start: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(start) = start {
        dialog = dialog.set_directory(start);
    }
    dialog.pick_folder()
}

fn slider_row(title: &str, row: RowState) -> ui::SliderRow {
    ui::SliderRow {
        title: title.into(),
        label: row.label.into(),
        text: row.text.into(),
        position: row.position,
        origin: row.origin,
        changed: row.changed,
        selected: row.selected,
    }
}

/// Whether more than a trace of the picture is pure black, or has a colour at
/// its limit.
fn clipped(h: &Histogram) -> [bool; 2] {
    let total: u32 = h.green.iter().sum();
    let some = |count: u32| count > total / 2000;
    [
        some(h.red[0].min(h.green[0]).min(h.blue[0])),
        some(h.red[255].max(h.green[255]).max(h.blue[255])),
    ]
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
