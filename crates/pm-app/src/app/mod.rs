//! Ties the window, the engine and the interface together.

mod actions;
mod assist;
mod culling;
mod editors;
mod exports;
mod jobs;
mod library;
mod lightroom;
mod merges;
mod photos;
mod second;
mod thumbs;

pub use library::CACHE_GB;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicI64;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use pm_ai::Assistant;
use pm_catalog::{
    Catalog, Facts, FileId, ImportEvent, OldEdits, Opened, PhotoId, PreviewCache, SmartPreviews,
    cache_folder,
};
use pm_edit::Settings;
use pm_engine::{
    Develop, DisplaySpace, Gpu, Histogram, HistogramReader, Photo, Presenter, PreviewImage, Proof,
    ProofLook, ScreenRange, Show, Strip, choose_bright_surface, choose_surface, memory_in_use_mb,
};
use pm_export::{Exporter, Outcome};
use pm_preset::PresetLibrary;
use pm_profile::ProfileLibrary;
use slint::{ComponentHandle, Model as _};
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::window::Window;

use self::assist::{Assist, Refused};
use self::exports::Exports;
use crate::awake::Awake;
use crate::commands::{Command, Keymap};
use crate::helpers::{Helped, Helpers};
use crate::loader::{Known, Loaded, Loader};
use crate::menu::MenuBar;
use crate::model::{
    Compare, ExportList, Held, Model, Offer, ProofView, Screen, TakeOver, WorkflowList,
};
use crate::panels::{self, Panels};
use crate::pictures::{self, Pictures};
use crate::session::Session;
use crate::sidecars::{Sidecars, Written};
use crate::updates::{self, Release};
use crate::window::{UiPlatform, UiWindow};
use crate::{Start, Wake, colours, crash, exporting, flow, pen, selftest, shelf, tracing, ui};

/// The least room the interface needs, at its usual size.
const SMALLEST: [f32; 2] = [900.0, 600.0];
/// How long a picture has to stay where it is, after it was moved, before all
/// of it is drawn: longer than the pause between two movements of a hand, and
/// short enough to be over before the next slider is reached.
const SETTLES_AFTER: Duration = Duration::from_millis(150);

pub enum Next {
    Wait(ControlFlow),
    Exit,
}

/// Results from background threads.
enum Message {
    Loaded(Loaded),
    Helped(Helped),
    Exported(Outcome),
    Import(i64, ImportEvent),
    Merge(u64, merges::MergeEvent),
    Cull(u64, culling::CullEvent),
    Job(i32, jobs::JobEvent),
    /// A catalog of Lightroom's was looked at.
    Lightroom(Box<Result<TakeOver>>),
    /// Files that another app has written to.
    Changed(Vec<(PathBuf, Facts)>),
    FolderRead(Box<library::FolderRead>),
    /// Folders of the library that are not there.
    FoldersChecked(Vec<PathBuf>),
    /// Some of the photos that could be imported.
    SearchFound(i64, Vec<crate::model::Candidate>),
    SearchDone(Box<library::SearchDone>),
    Sidecars(Written),
    Problem(String),
    Note(String),
    /// Whether there is a new version, and whether someone is waiting to hear.
    Update(Result<Option<Release>>, bool),
}

/// Everything known about one file so far.
#[derive(Default)]
struct Entry {
    /// With the photo and look it shows, if it is one of our own.
    preview: Option<(PreviewImage, Option<(PhotoId, u64)>)>,
    photo: Option<Box<Photo>>,
    /// Loaded from its smart preview.
    smart: bool,
    millis: f32,
    /// Why there is nothing to show.
    failure: Option<String>,
    /// The photo with all of its noise, to compare with.
    noisy: Option<Box<Photo>>,
    refused: Refused,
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
    /// How the window is set up as a rule, and for photos with HDR.
    ordinary: (wgpu::TextureFormat, wgpu::SurfaceColorSpace),
    bright: Option<(wgpu::TextureFormat, wgpu::SurfaceColorSpace)>,
    /// When the screen was last asked how bright it can be.
    screen_asked: Instant,
    /// It was said that this screen has no HDR.
    told_no_hdr: bool,
    develop: Arc<Develop>,
    presenter: Presenter,
    histogram: HistogramReader,
    /// The last frame could not be measured, as the one before was not done.
    histogram_due: bool,
    pub pictures: Pictures,
    thumbs: thumbs::Thumbs,
    pub blank_cells: usize,
    /// Only the filmstrip has to be drawn again.
    strip_due: bool,
    loader: Loader,
    helpers: Helpers,
    assist: Assist,
    send: Arc<dyn Fn(Message) + Send + Sync>,
    results: Receiver<Message>,
    pub ui: ui::App,
    pub ui_window: Rc<UiWindow>,
    ui_texture: wgpu::Texture,
    photo_target: wgpu::Texture,
    /// Whether that still holds the photo as it was drawn last, on its own.
    photo_kept: bool,
    /// When to draw all of a picture that was moved.
    settle_at: Option<Instant>,
    /// Set when that time has come.
    settle: bool,
    pub model: Rc<RefCell<Model>>,
    panels: Panels,
    entries: HashMap<FileId, Entry>,
    /// When the last photo was left for the grid.
    left_photo: Option<Instant>,
    /// A full-resolution texture waiting for its next photo.
    spare_detail: Option<wgpu::Texture>,
    last_frame: Option<wgpu::SubmissionIndex>,
    /// The steps of starting up that were reached, for measuring.
    reached: Vec<&'static str>,
    shown_at: Instant,
    last_input: Option<Instant>,
    label_updated: Instant,

    /// Gone once the app has closed.
    catalog: Option<Rc<Catalog>>,
    pub cache: Arc<PreviewCache>,
    old: Arc<OldEdits>,
    sidecars: Option<Sidecars>,
    /// While something goes on in the background.
    awake: Option<Awake>,
    /// Photos whose sidecars are out of date, and when to write them.
    unwritten: BTreeSet<PhotoId>,
    sidecars_due: Option<Instant>,
    imports: Vec<library::Running>,
    imports_made: i64,
    /// Folders being looked through right now.
    reading: HashSet<PathBuf>,
    /// A photo to show as soon as it has been added.
    awaited: Option<PathBuf>,
    /// The latest search for photos to import. Earlier ones stop.
    searching: Arc<AtomicI64>,
    /// When folders were last looked at.
    checked_at: Instant,
    /// When a backup was last considered.
    looked_after: Instant,
    smart: SmartPreviews,
    smart_left: usize,
    /// Thumbnails still to be made ahead of time.
    ahead_left: usize,
    /// When the list was last brought up to date during an import.
    relisted: Instant,

    /// What the presenter's proof was made from.
    proof_of: Option<ProofView>,
    exporter: Option<Exporter>,
    written: exports::Written,
    exports: Exports,
    handed: Vec<editors::Handed>,
    merging: Option<merges::Merging>,
    culling: Option<culling::Culling>,
    jobs: jobs::Jobs,
    merges_made: u64,
    /// Files that other apps may be working on, as they were last seen.
    watched: Vec<(PathBuf, (u64, i64))>,
    pub last_export: Option<PathBuf>,
    status: Option<Status>,
    data: PathBuf,
    self_test: Option<PathBuf>,
    /// This is a self-test, so nobody is there to answer questions.
    is_tested: bool,
    menu: MenuBar,
    second: Option<second::Second>,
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
        let session = Session::load(&start.data);
        let began = Instant::now();
        let lap = |what: &str| {
            if tracing() {
                eprintln!("start: {what} at {:.0} ms", began.elapsed().as_secs_f64() * 1000.0);
            }
        };

        let screen = event_loop.primary_monitor();
        let mut attributes = crate::window::attributes("PhotoMagic")
            .with_min_inner_size(LogicalSize::new(SMALLEST[0], SMALLEST[1]));
        attributes = crate::window::fitting(attributes, screen.as_ref(), [1280.0, 780.0]);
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
        #[cfg(windows)]
        crate::window::give_icon(&window);
        lap("window");

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance.create_surface(window.clone())?;
        let gpu = Gpu::new(instance, Some(&surface))?;
        lap("graphics card");
        let capabilities = surface.get_capabilities(&gpu.adapter);
        let (format, color_space, display) =
            choose_surface(&capabilities).context("the window has no usable colour format")?;
        let bright = choose_bright_surface(&capabilities, display);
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
        gpu.configure(&surface, &config);
        lap("surface");
        if tracing() {
            eprintln!("window: {format:?}, {color_space:?}");
        }

        let ui_window = UiWindow::new(window.clone(), &gpu)?;
        lap("interface window");
        slint::platform::set_platform(Box::new(UiPlatform::new(ui_window.clone())))
            .ok()
            .context("the interface was started twice")?;
        let ui = ui::App::new()?;
        ui.show()?;
        lap("interface");

        let profiles = Arc::new(ProfileLibrary::open(start.data.join("profiles")));
        let presets = PresetLibrary::open(start.data.join("presets"));
        let keymap = Keymap::load(&start.data.join("shortcuts.json"));
        let develop = Arc::new(Develop::new(&gpu, profiles.clone()));
        lap("profiles, presets, keys, develop");
        let (queue, results): (Sender<Message>, _) = channel();
        let send: Arc<dyn Fn(Message) + Send + Sync> = Arc::new({
            let proxy = proxy.clone();
            move |message| {
                let _ = queue.send(message);
                let _ = proxy.send_event(Wake::Results);
            }
        });
        let Opened { catalog, library, notice } = Catalog::open(&start.data, {
            let send = send.clone();
            move |problem| send(Message::Problem(problem))
        })?;
        let catalog = Rc::new(catalog);
        lap("catalogue");
        let folder = cache_folder(&start.data);
        let cache = Arc::new(PreviewCache::open(&folder).context("the previews are unusable")?);
        // Not with the caches, which the system or the user may empty: these
        // cannot be made again while the originals are away.
        let smart = SmartPreviews(start.data.join("Smart Previews"));
        let assistant = Arc::new(Assistant::open(&start.data, &folder));
        let known = Known {
            develop: develop.clone(),
            cache: cache.clone(),
            smart: smart.clone(),
            assistant: assistant.clone(),
        };
        let loader = Loader::new(&gpu, known, {
            let send = send.clone();
            move |loaded| send(Message::Loaded(loaded))
        });
        let helpers = Helpers::new(assistant, &develop, &smart, {
            let send = send.clone();
            move |helped| send(Message::Helped(helped))
        });
        let sidecars = Sidecars::new({
            let send = send.clone();
            move |written| send(Message::Sidecars(written))
        });
        let reader = catalog.edits()?;
        lap("previews, loader, helpers");
        let writer = Rc::downgrade(&catalog);
        let read_edit = Box::new(move |id| {
            let found = reader.read(id)?;
            if found.is_none()
                && let Some(catalog) = writer.upgrade()
            {
                // It may still be on its way to the disk.
                let _ = catalog.wait();
                return reader.read(id);
            }
            Ok(found)
        });
        let menu = MenuBar::install(proxy, &keymap)?;
        lap("menu");
        let mut model = Model::new(presets, profiles, keymap, library, read_edit);
        model.chart = start.chart;
        session.restore(&mut model);
        // The self-test cannot open a window later on.
        if start.self_test.is_some() {
            model.second_window = std::env::var("PHOTOMAGIC_TEST").is_ok_and(|t| t == "windows");
        }
        model.exports = ExportList::load(&start.data);
        model.workflows = WorkflowList::load(&start.data);
        model.remember_noise();
        let model = Rc::new(RefCell::new(model));
        panels::connect(&ui, &model, {
            let ui_window = ui_window.clone();
            move |text| ui_window.base_key(text)
        });

        let app_panels = Panels::new(&ui);
        shelf::connect(&ui, &model, &app_panels.shelf);
        lap("model and panels");
        let mut app = Self {
            presenter: Presenter::new(&gpu, format, display),
            ordinary: (format, color_space),
            bright,
            screen_asked: Instant::now(),
            told_no_hdr: false,
            histogram: HistogramReader::new(&gpu),
            histogram_due: false,
            pictures: Pictures::new(&gpu, display),
            panels: app_panels,
            thumbs: thumbs::Thumbs::default(),
            blank_cells: 0,
            strip_due: false,
            ui_texture: ui_texture(&gpu, (config.width, config.height)),
            photo_target: gpu.photo_target((1, 1)),
            photo_kept: false,
            settle_at: None,
            settle: false,
            entries: HashMap::new(),
            left_photo: None,
            spare_detail: None,
            last_frame: None,
            reached: Vec::new(),
            shown_at: Instant::now(),
            last_input: None,
            label_updated: Instant::now(),
            catalog: Some(catalog),
            cache,
            old: Self::old_edits(&start.data),
            sidecars: Some(sidecars),
            awake: None,
            unwritten: BTreeSet::new(),
            sidecars_due: None,
            imports: Vec::new(),
            imports_made: 0,
            reading: HashSet::new(),
            awaited: None,
            searching: Arc::default(),
            checked_at: Instant::now(),
            looked_after: Instant::now(),
            smart,
            smart_left: 0,
            ahead_left: 0,
            relisted: Instant::now(),
            proof_of: None,
            exporter: None,
            written: exports::Written::default(),
            exports: Exports::default(),
            handed: Vec::new(),
            merging: None,
            culling: None,
            jobs: jobs::Jobs::default(),
            merges_made: 0,
            watched: Vec::new(),
            last_export: None,
            status: None,
            data: start.data.clone(),
            self_test: start.self_test.clone(),
            is_tested: start.self_test.is_some(),
            menu,
            second: None,
            model,
            window,
            gpu,
            display,
            surface,
            config,
            develop,
            loader,
            helpers,
            assist: Assist::default(),
            send,
            results,
            ui,
            ui_window,
        };
        if app.is_tested {
            // Pictures are taken at once.
            app.ui.global::<ui::Theme>().set_fade(0);
        }
        app.look_for_models();
        lap("app");
        app.start(start.path.as_deref(), &session);
        lap("started");
        let info = app.gpu.adapter.get_info();
        crash::drawn_by(format!("{} with {:?} {}", info.name, info.backend, info.driver_info));
        // Kept until it has been seen, unless there is worse news.
        if let Some(report) = crash::began(&start.data) {
            app.cut_off(report);
        }
        if let Some(notice) = notice {
            app.say(notice, true);
        }
        app.draw()?;
        app.window.set_visible(true);
        lap("first frame");
        Ok(app)
    }
}

// Messages, the session and closing.
impl App {
    /// Shows whatever was asked for, or else what was last on screen.
    fn start(&mut self, path: Option<&Path>, session: &Session) {
        if self.model.borrow().chart {
            return;
        }
        self.resume_imports();
        self.resume_sidecars();
        if let Some(path) = path {
            self.open(path, None);
        } else if let Some(source) = &session.source {
            let mut model = self.model.borrow_mut();
            let photo = session.photo.as_deref().and_then(|p| model.library.at(p));
            model.browse_source(source.clone(), photo);
        } else if let Some(folder) = session.folder.as_ref().filter(|f| f.is_dir()) {
            // From before there was a catalog.
            self.open(folder, session.photo.as_deref());
        } else {
            self.model.borrow_mut().relist();
        }
        let _ = self.act();
        self.describe();
        self.offer_left_over();
        self.model.borrow_mut().recall_copied();
        // Not during a self-test, which measures.
        if self.self_test.is_none() {
            if path.is_none() {
                self.model.borrow_mut().welcome();
            }
            self.check_folders();
            self.look_after(false);
            self.look_for_update_weekly();
            self.prepare_thumbnails(None);
        }
    }

    /// Reads an edit back from disk, once everything has been written.
    pub fn saved_edit(&self, photo: PhotoId) -> Result<Option<Settings>> {
        let catalog = self.catalog.as_ref().context("there is no catalog")?;
        catalog.wait()?;
        Ok(catalog.edits()?.read(photo)?.map(|(edit, _)| edit.settings))
    }

    /// For drawing photos apart from the window, in the self-test.
    pub fn develop(&self) -> Arc<Develop> {
        self.develop.clone()
    }

    /// Shows a short message at the bottom of the window.
    pub(super) fn say(&mut self, text: impl Into<String>, is_problem: bool) {
        let time = Duration::from_secs(if is_problem { 15 } else { 8 });
        let until = Some(Instant::now() + time);
        self.status = Some(Status { text: text.into(), is_problem, until, offer: None });
    }

    /// The same, with something that can be done about it.
    pub(super) fn offer(&mut self, text: impl Into<String>, offer: Offer) {
        self.say(text, false);
        if let Some(status) = &mut self.status {
            status.offer = Some(offer);
        }
    }

    /// Looks for a new version, if there is a place to look.
    pub(super) fn look_for_update(&mut self, asked: bool) {
        if updates::HOME.is_empty() {
            return;
        }
        if asked {
            self.say("Looking for a new version…", false);
        }
        let send = self.send.clone();
        std::thread::spawn(move || send(Message::Update(updates::look(), asked)));
    }

    /// Only if the user has said yes to it.
    fn look_for_update_weekly(&mut self) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(0, |t| t.as_secs() as i64);
        {
            let mut model = self.model.borrow_mut();
            let last = model.library.setting("update_looked").and_then(|t| t.parse::<i64>().ok());
            // A clock that was wrong must not put it off for years.
            let is_due = last.is_none_or(|t| !(0..updates::EVERY).contains(&(now - t)));
            if model.library.setting("updates") != Some("on") || !is_due {
                return;
            }
            model.library.set_setting("update_looked", now.to_string());
        }
        self.look_for_update(false);
    }

    fn update_found(&mut self, found: Result<Option<Release>>, asked: bool) {
        match found {
            Ok(Some(release)) => {
                let version = release.version.trim_start_matches('v');
                self.say(format!("PhotoMagic {version} is out"), false);
                if let Some(status) = &mut self.status {
                    (status.offer, status.until) = (Some(Offer::OpenPage(release.page)), None);
                }
            }
            Ok(None) if asked => self.say("This is the newest version", false),
            Err(e) if asked => self.say(format!("{e:#}"), true),
            // There will be another time.
            _ => {}
        }
    }

    /// Tells the buttons that the shortcuts in their hints have changed.
    pub(super) fn refresh_hints(&self) {
        let commands = self.ui.global::<ui::Commands>();
        commands.set_version(commands.get_version() + 1);
    }

    pub(super) fn save_session(&mut self) {
        let session = Session::of(&self.model.borrow());
        if let Err(e) = session.save(&self.data) {
            self.say(format!("{e:#}"), true);
        }
    }

    /// Asks first if photos are still being exported, or if something would be lost. An
    /// import that is cut short carries on the next time.
    pub fn may_quit(&mut self) -> bool {
        let ask = |title: &str, text: String| {
            let answer = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title(title)
                .set_description(text)
                .set_buttons(rfd::MessageButtons::YesNo)
                .show();
            answer == rfd::MessageDialogResult::Yes
        };
        if self.is_exporting() {
            let left = self.exports.total - self.exports.done;
            let left = left + self.model.borrow().exports_pending();
            let text =
                format!("{left} still to go. You can go on with them the next time. Quit anyway?");
            if !ask("Photos are still being exported", text) {
                return false;
            }
        }
        if self.is_working() {
            let text = "What is done already is kept, and you can go on with the rest the next time. \
                        Quit anyway?";
            if !ask("Photos are still being edited", text.into()) {
                return false;
            }
        }
        self.finish_changes();
        self.flush(true);
        let Some(Err(why)) = self.catalog.as_ref().map(|catalog| catalog.wait()) else {
            return true;
        };
        let text = format!(
            "PhotoMagic cannot write to its library: {why:#}. If the disk is full, make some \
             room and wait a moment. Quit anyway, and lose those changes?"
        );
        ask("Your last changes are not saved", text)
    }

    /// Everything that was begun is done, as far as the library goes.
    fn finish_changes(&mut self) {
        self.model.borrow_mut().let_go();
        self.model.borrow_mut().finish_pending();
        let _ = self.act();
    }

    /// Finishes and saves everything. Safe to call more than once.
    pub fn close(&mut self) {
        self.keep_left_over();
        self.finish_changes();
        self.save_session();
        // Should anything go wrong with those, they are written the next time.
        self.keep_unwritten();
        self.flush(false);
        if self.sidecars_due.is_some() {
            self.sidecars_due = Some(Instant::now());
            self.write_sidecars();
        }
        // Dropping these waits for the disk.
        self.sidecars = None;
        self.catalog = None;
        crash::ended(&self.data);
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
                    self.gpu.configure(&self.surface, &self.config);
                    self.ui_texture = ui_texture(&self.gpu, (size.width, size.height));
                    self.ui_window.resized(size.width, size.height);
                    self.fit_width();
                }
            }
            // Nothing reached the screen while the window was hidden.
            WindowEvent::Occluded(false) => self.window.request_redraw(),
            WindowEvent::Focused(false) => self.model.borrow_mut().forget_keys(),
            WindowEvent::ThemeChanged(_) => self.model.borrow_mut().dirty = true,
            WindowEvent::DroppedFile(path) if actions::can_import(path) => {
                self.import(std::slice::from_ref(path));
            }
            WindowEvent::DroppedFile(path) => self.open(path, None),
            // Files may have changed while another app was in front.
            WindowEvent::Focused(true) if self.checked_at.elapsed().as_secs() > 3 => {
                // The app may stay open for weeks.
                if self.looked_after.elapsed().as_secs() > 3600 {
                    self.looked_after = Instant::now();
                    self.look_after(false);
                    self.look_for_update_weekly();
                }
                self.check_folders();
            }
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
        match &event {
            WindowEvent::Touch(touch) => {
                let force = touch.force.map_or(1.0, |f| f.normalized() as f32);
                self.model.borrow_mut().pressure = force;
            }
            // Whoever types is not looking for a hint.
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                panels::hold_hints(&self.ui);
            }
            WindowEvent::CursorMoved { .. } | WindowEvent::MouseInput { .. } => {
                self.model.borrow_mut().pressure = pen::pressure().unwrap_or(1.0);
                self.ui.global::<ui::Tip>().set_held(false);
            }
            _ => {}
        }
        self.ui_window.handle(&event);
        self.act()
    }

    /// Shows the model's state in the interface.
    /// Makes the interface as large as in the settings.
    fn size_interface(&mut self) {
        let size = self.model.borrow().interface_size() as f32 / 100.0;
        if !self.ui_window.set_size(size) {
            return;
        }
        if cfg!(target_os = "macos") {
            // The three buttons of the window stay as they are.
            self.ui.set_titlebar_inset(78.0 / size + 6.0);
        }
        // Enough room for all of it, but no more than there is.
        let screen = self.window.current_monitor().map(|m| m.size());
        let scale = self.window.scale_factor() as f32;
        let room = screen.map_or([f32::MAX; 2], |s| [s.width, s.height].map(|v| v as f32 / scale));
        let least: [f32; 2] = std::array::from_fn(|i| (SMALLEST[i] * size).min(room[i] * 0.9));
        self.window.set_min_inner_size(Some(LogicalSize::new(least[0], least[1])));
        // Photos in the grid change their size too.
        self.model.borrow_mut().dirty = true;
    }

    /// Tells the panels how much room there is.
    fn fit_width(&mut self) {
        let width = self.config.width as f32 / self.ui_window.scale();
        self.model.borrow_mut().fit_width(width);
    }

    fn sync(&mut self) {
        self.inform();
        self.fit_width();
        self.model.borrow_mut().read_quick();
        // The control that had the keyboard may be gone, or hidden.
        if !self.ui_window.has_keyboard() {
            self.ui.invoke_focus_photo();
        }
        if std::mem::take(&mut self.model.borrow_mut().wants_search) {
            self.ui.set_filter_bar(true);
            self.ui.invoke_find();
        }
        let model = self.model.borrow();
        if model.dialog == Some(crate::model::Dialog::Settings) {
            self.panels.cache_bytes = self.cache.bytes();
        }
        use crate::model::Dialog;
        let models_open = matches!(model.dialog, Some(Dialog::Models | Dialog::Noise));
        if models_open != self.assist.listed {
            self.assist.listed = models_open;
            drop(model);
            self.model.borrow_mut().ai.saved = self.helpers.assistant.saved.size();
            return self.sync();
        }
        if model.follows_system {
            let is_light = self.window.theme() == Some(winit::window::Theme::Light);
            if is_light != model.light_theme {
                drop(model);
                self.model.borrow_mut().light_theme = is_light;
                return self.sync();
            }
        }
        let surround = if model.light_theme { 0.706 } else { 0.115 };
        // The filmstrip is drawn by the engine too.
        self.strip_due |= std::mem::replace(&mut self.presenter.surround, surround) != surround;
        self.presenter.mark_changes = model.proof.marks;
        self.panels.show(&self.ui, &model);
        exporting::show_proof(&self.ui, &model);
        let proof = model.is_proofing().then(|| model.proof.clone());
        drop(model);
        self.prepare_proof(proof);
        self.show_small_histogram();
        flow::show_tasks(&self.ui, &self.model.borrow(), &self.tasks());

        self.status.take_if(|s| s.until.is_some_and(|t| t <= Instant::now()));
        if let Some(status) = &mut self.status {
            // Something else has been done since.
            status.offer.take_if(|offer| !self.model.borrow().still_offers(offer));
        }
        let (text, is_problem, offer) = match &self.status {
            Some(s) => (s.text.as_str(), s.is_problem, s.offer.as_ref()),
            None => ("", false, None),
        };
        self.ui.set_status(text.into());
        self.ui.set_status_is_problem(is_problem);
        self.ui.set_status_button(offer.map_or("", flow::offer_text).into());
    }

    /// Works out what colours turn into, whenever another profile is chosen.
    fn prepare_proof(&mut self, wanted: Option<ProofView>) {
        // Marking what is lost needs no new table.
        let wanted = wanted.map(|proof| ProofView { marks: false, ..proof });
        if self.proof_of == wanted {
            return;
        }
        self.presenter.proof = None;
        if let Some(proof) = &wanted {
            let look = ProofLook { paper: proof.paper };
            let made = pm_export::output_of(&proof.space, proof.perceptual)
                .and_then(|output| Proof::new(&self.gpu, &output, look, self.display));
            match made {
                Ok(proof) => self.presenter.proof = Some(proof),
                Err(e) => self.say(format!("{e:#}"), true),
            }
        }
        self.proof_of = wanted;
    }

    /// How much brighter than white the screen can be.
    pub fn screen_range(&self) -> ScreenRange {
        ScreenRange::of(&self.surface.display_hdr_info(&self.gpu.adapter))
    }

    /// Whether the window can show anything brighter than white.
    pub fn is_bright(&self) -> bool {
        Some((self.config.format, self.config.color_space)) == self.bright
    }

    /// Lets highlights shine while an HDR photo is open, as far as the screen can
    /// right now. That depends on how bright the user has set it, so the screen is
    /// asked again from time to time. Returns when.
    fn follow_screen(&mut self) -> Option<Duration> {
        const AGAIN: Duration = Duration::from_millis(200);
        let wanted = self.model.borrow().wants_hdr();
        if wanted
            && self.is_bright()
            && let Some(left) = AGAIN.checked_sub(self.screen_asked.elapsed())
        {
            return Some(left);
        }
        let screen = match self.bright.filter(|_| wanted) {
            Some(_) => self.screen_range(),
            None => ScreenRange::default(),
        };
        self.screen_asked = Instant::now();
        let shines = screen.most > 0.1;
        if wanted && !shines && !std::mem::replace(&mut self.told_no_hdr, true) {
            self.say(
                "This screen has no HDR, so the photo looks the same here. Exports have it.",
                false,
            );
        }
        let (format, space) = self.bright.filter(|_| shines).unwrap_or(self.ordinary);
        if (format, space) != (self.config.format, self.config.color_space) {
            (self.config.format, self.config.color_space) = (format, space);
            self.gpu.configure(&self.surface, &self.config);
            self.presenter.set_format(format);
            self.model.borrow_mut().dirty = true;
        }
        let takes_light = space == wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
        self.presenter.light = takes_light.then_some(screen.white);
        let mut model = self.model.borrow_mut();
        let headroom = if shines { screen.now } else { 0.0 };
        if (headroom - model.headroom).abs() > 0.02 || (headroom == 0.0) != (model.headroom == 0.0)
        {
            model.headroom = headroom;
            model.dirty = true;
        }
        shines.then_some(AGAIN)
    }

    /// What the message offers, for the self-test.
    pub fn offered(&self) -> Option<crate::model::Offer> {
        self.status.as_ref().and_then(|s| s.offer.clone())
    }

    /// How wide the photo area is, in pixels. For the self-test.
    pub fn photo_width(&self) -> f32 {
        self.photo_rect()[2]
    }

    /// The photo area in physical window pixels.
    fn photo_rect(&self) -> [f32; 4] {
        let scale = self.ui_window.scale();
        [
            self.ui.get_photo_x(),
            self.ui.get_photo_y(),
            self.ui.get_photo_width(),
            self.ui.get_photo_height(),
        ]
        .map(|v| (v * scale).round())
    }

    fn show_histogram(&self, histogram: &Histogram) {
        let adjust = self.ui.global::<ui::Adjust>();
        adjust.set_histogram(colours::histogram(histogram));
        let [shadows, highlights] = colours::clipped(histogram);
        adjust.set_clips_shadows(shadows);
        adjust.set_clips_highlights(highlights);
    }

    pub fn draw(&mut self) -> Result<()> {
        self.size_interface();
        // Measure the photo area first: the crop frame depends on it.
        let rect = self.photo_rect();
        let size = (rect[2].max(1.0) as u32, rect[3].max(1.0) as u32);
        let warnings = {
            let mut model = self.model.borrow_mut();
            model.scale = self.ui_window.scale();
            model.resize_area((size.0 as f32, size.1 as f32));
            if (self.photo_target.width(), self.photo_target.height()) != size {
                self.photo_target = self.gpu.photo_target(size);
                self.photo_kept = false;
                model.dirty = true;
            }
            model.warnings()
        };
        self.sync();
        self.ui_window.draw(&self.ui_texture)?;

        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let measured = self.draw_photo(&mut encoder);

        // Taking the window's next image can wait for the display, so do it last.
        use wgpu::CurrentSurfaceTexture as Current;
        let frame = match self.surface.get_current_texture() {
            Current::Success(frame) | Current::Suboptimal(frame) => Some(frame),
            Current::Outdated | Current::Lost => {
                self.gpu.configure(&self.surface, &self.config);
                self.window.request_redraw();
                None
            }
            Current::Timeout => {
                self.window.request_redraw();
                None
            }
            // Hidden: drawn again when the window can be seen.
            _ => None,
        };
        if let Some(frame) = &frame {
            let strip_rect = self.strip_rect();
            let strip = self.thumbs.strip.as_ref().map(|t| Strip { texture: t, rect: strip_rect });
            self.presenter.render(
                &mut encoder,
                &self.photo_target.create_view(&Default::default()),
                rect,
                warnings,
                strip,
                &self.ui_texture.create_view(&Default::default()),
                &frame.texture.create_view(&Default::default()),
            );
        }
        self.last_frame = Some(self.gpu.submit(encoder));
        if measured {
            self.histogram.submitted();
        }
        if let Some(frame) = frame {
            self.window.pre_present_notify();
            self.gpu.queue.present(frame);
            self.reach("first frame");
        }
        if tracing() {
            self.reach("first drawing");
            if self.blank_cells == 0 && !self.model.borrow().photos.is_empty() {
                self.reach("screen filled");
            }
            self.show_timings();
        }
        Ok(())
    }

    /// Records whatever the photo area should show. Returns whether a
    /// histogram measurement was recorded too.
    fn draw_photo(&mut self, encoder: &mut wgpu::CommandEncoder) -> bool {
        let model_cell = self.model.clone();
        let mut model = model_cell.borrow_mut();
        let dirty = std::mem::take(&mut model.dirty);
        if dirty || std::mem::take(&mut self.strip_due) {
            self.draw_strip(encoder, &model);
        }
        if !dirty {
            return false;
        }
        // Whatever is drawn below takes the place of the photo, unless it is
        // the photo again.
        let kept = std::mem::take(&mut self.photo_kept);
        let whole = std::mem::take(&mut self.settle);
        self.settle_at = None;
        let model = &mut *model;
        if model.browse.is_none() && self.ui.global::<ui::Stage>().get_tiles().row_count() > 0 {
            Panels::show_tiles(&self.ui, model, Vec::new());
            self.pictures.forget_tiles();
        }
        if model.chart {
            pictures::draw_chart(&self.gpu, &self.photo_target, self.display);
            return false;
        }
        match model.screen {
            Screen::Grid | Screen::Import => {
                match model.import.alone().filter(|_| model.screen == Screen::Import) {
                    Some(at) => self.draw_alone(encoder, model, at),
                    None => self.draw_grid(encoder, model),
                }
                return false;
            }
            Screen::Survey => {
                model.dirty = self.draw_survey(encoder, model);
                return false;
            }
            Screen::Loupe | Screen::Compare | Screen::Develop => {}
        }
        let current = model.current();
        let entry = self.open_file(model).and_then(|f| self.entries.get(&f));
        let photo = entry.and_then(|e| e.photo.as_deref());
        let noisy = entry.and_then(|e| e.noisy.as_deref());
        let develop = &self.develop;
        if model.browse.is_some() {
            let target = &self.photo_target;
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
                    Compare::Reference(id) => {
                        let file = model.library.photo(id).map(|p| p.file);
                        let other = file.and_then(|f| self.entries.get(&f)?.photo.as_deref());
                        other.map(|photo| (photo, model.settings_of(id)))
                    }
                    _ => Some((noisy.unwrap_or(photo), model.before())),
                };
                let target = &self.photo_target;
                let pictures = &mut self.pictures;
                pictures.draw_pair(encoder, develop, model, photo, placement, other, target, whole)
            } else {
                let photo = noisy.filter(|_| model.compare == Compare::Before).unwrap_or(photo);
                let target = &self.photo_target;
                self.pictures.draw(
                    encoder,
                    develop,
                    model,
                    photo,
                    placement,
                    target,
                    kept && !whole,
                );
                self.photo_kept = true;
                &self.photo_target
            };
            let size = (measured.width(), measured.height());
            let view = measured.create_view(&Default::default());
            // Stages that were passed over catch up once nothing moves any more.
            if !self.pictures.is_settled() {
                self.settle_at = Some(Instant::now() + SETTLES_AFTER);
            }
            // Only the picture itself is worth measuring.
            if !matches!(model.show_as(), Show::Picture | Show::WholePhoto) {
                return false;
            }
            let recorded = self.histogram.record(encoder, &view, size);
            self.histogram_due = !recorded;
            return recorded;
        }
        let target = &self.photo_target;
        match entry.and_then(|e| e.preview.as_ref()) {
            Some((preview, None)) if !model.is_split() => {
                let settings = model.settings();
                develop.render_preview(encoder, preview, &settings, self.display, target);
            }
            // This one has everything applied to it, the crop included.
            Some((preview, Some((id, look))))
                if !model.is_split() && current == Some(*id) && model.look(*id) == *look =>
            {
                let plain = Settings::default();
                develop.render_preview(encoder, preview, &plain, self.display, target);
            }
            // Nothing to show yet.
            _ => pictures::clear(encoder, target),
        }
        false
    }

    /// Reports a step of starting up once the GPU is done with it. This also
    /// works while the screen is locked, when no frame can be shown.
    fn reach(&mut self, step: &'static str) {
        if tracing() && !self.reached.contains(&step) {
            let submission_index = self.last_frame.clone();
            let _ = self.gpu.device.poll(wgpu::PollType::Wait { submission_index, timeout: None });
            eprintln!("{step}");
            self.reached.push(step);
        }
    }

    fn show_timings(&mut self) {
        let latency = self.last_input.take().map(|t| t.elapsed());
        if !self.model.borrow().show_timings {
            return self.ui.set_timing(Default::default());
        }
        // Changing text redraws the interface, so do it sparingly.
        if self.label_updated.elapsed() < Duration::from_millis(400) {
            return;
        }
        self.label_updated = Instant::now();
        let mut parts = Vec::new();
        let file = self.open_file(&self.model.borrow());
        let entry = file.and_then(|f| self.entries.get(&f));
        if let Some(entry) = entry.filter(|e| e.photo.is_some()) {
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
    /// Whether anything on screen is waiting to be drawn.
    pub fn is_waiting_to_draw(&self) -> bool {
        self.model.borrow().dirty
            || self.strip_due
            || self.ui_window.needs_redraw()
            || self.ui_window.is_animating()
    }

    pub fn idle(&mut self) -> Result<Next> {
        slint::platform::update_timers_and_animations();
        while let Ok(message) = self.results.try_recv() {
            match message {
                Message::Loaded(loaded) => self.loaded(loaded),
                Message::Helped(helped) => self.helped(helped),
                Message::Exported(outcome) => self.exported(outcome),
                Message::Import(id, event) => self.import_event(id, event),
                Message::Lightroom(found) => self.lightroom_opened(*found),
                Message::Merge(number, event) => self.merge_event(number, event),
                Message::Cull(number, event) => self.cull_event(number, event),
                Message::Job(number, event) => self.job_event(number, event),
                Message::Changed(files) => self.files_changed(files),
                Message::FolderRead(read) => self.folder_read(*read),
                Message::FoldersChecked(missing) => self.folders_checked(missing),
                Message::SearchFound(round, found) => self.search_found(round, found),
                Message::SearchDone(done) => self.search_done(*done),
                Message::Sidecars(written) => self.sidecars_written(written),
                Message::Problem(text) => self.say(text, true),
                Message::Note(text) => self.say(text, false),
                Message::Update(found, asked) => self.update_found(found, asked),
            }
        }
        // A change to thousands of photos goes on while the window stays alive.
        let more = {
            let mut model = self.model.borrow_mut();
            let start = Instant::now();
            loop {
                let more = model.work_through(8);
                if !more || start.elapsed() > Duration::from_millis(8) {
                    model.dirty |= more;
                    break more;
                }
            }
        };
        self.act()?;
        self.check_merge();
        self.assist();
        self.work_on_jobs();
        let detail_due = self.add_detail();
        let photo_due = self.let_photo_go();
        let sidecars_due = self.write_sidecars();
        let screen_due = self.follow_screen();
        let settle_due = self.settle_due();
        let note_due = self.note_left_over();
        if let Some(histogram) = self.histogram.poll() {
            if self.model.borrow().screen.shows_photo() {
                self.show_histogram(&histogram);
            }
            if std::mem::take(&mut self.histogram_due) {
                self.model.borrow_mut().dirty = true;
            }
        }
        if !self.is_reading()
            && !self.model.borrow().photos.is_empty()
            && let Some(folder) = self.self_test.take()
        {
            selftest::run(self, &folder)?;
            return Ok(Next::Exit);
        }
        if self.needs_time() != self.awake.is_some() {
            let start = || Awake::new("Working on photos");
            self.awake = self.awake.is_none().then(start);
        }
        self.sync();
        let changed = self.model.borrow().dirty;
        self.refresh_second(changed);
        if changed
            || self.strip_due
            || self.ui_window.needs_redraw()
            || self.ui_window.is_animating()
        {
            self.window.request_redraw();
        }
        let status_ends = self.status.as_ref().and_then(|s| s.until);
        let wait = [
            slint::platform::duration_until_next_timer_update(),
            detail_due,
            photo_due,
            sidecars_due,
            screen_due,
            settle_due,
            note_due,
            more.then_some(Duration::ZERO),
            self.list_due(),
            status_ends.map(|t| t.saturating_duration_since(Instant::now())),
            self.histogram.is_pending().then_some(Duration::from_millis(4)),
        ];
        let wait = wait.into_iter().flatten().min();
        Ok(Next::Wait(match wait.and_then(|w| Instant::now().checked_add(w)) {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        }))
    }

    /// While a picture is moved, only what comes into view is drawn. Once that
    /// stops, everything is drawn once, so that the next change of another kind
    /// starts from stages that are up to date. Returns how long until then.
    fn settle_due(&mut self) -> Option<Duration> {
        let left = self.settle_at?.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            return Some(left);
        }
        self.settle_at = None;
        self.settle = true;
        self.model.borrow_mut().dirty = true;
        None
    }

    /// Blocks until the last frame is finished, ignoring background uploads.
    pub fn wait_for_frame(&self) {
        let submission_index = self.last_frame.clone();
        let _ = self.gpu.device.poll(wgpu::PollType::Wait { submission_index, timeout: None });
    }

    /// The largest number in the photo as drawn, where 1 is white. For the self-test.
    pub fn brightest(&self) -> Result<f32> {
        let pixels = self.gpu.read_texture(&self.photo_target)?;
        let numbers = pixels.as_chunks::<2>().0.iter().map(|b| half::f16::from_le_bytes(*b));
        Ok(numbers.map(half::f16::to_f32).fold(0.0, f32::max))
    }

    /// Everything on screen as sRGB pixels, for the self-test.
    pub fn screenshot(&self) -> Result<image::RgbImage> {
        let size = (self.config.width, self.config.height);
        self.picture_of(size, self.display, |presenter, encoder, target| {
            presenter.proof = self.presenter.proof.clone();
            presenter.mark_changes = self.presenter.mark_changes;
            presenter.render(
                encoder,
                &self.photo_target.create_view(&Default::default()),
                self.photo_rect(),
                self.model.borrow().warnings(),
                self.thumbs.strip.as_ref().map(|t| Strip { texture: t, rect: self.strip_rect() }),
                &self.ui_texture.create_view(&Default::default()),
                target,
            );
        })
    }

    fn picture_of(
        &self,
        size: (u32, u32),
        display: DisplaySpace,
        draw: impl FnOnce(&mut Presenter, &mut wgpu::CommandEncoder, &wgpu::TextureView),
    ) -> Result<image::RgbImage> {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        let target = self.gpu.texture("screenshot", size, 1, format, usage);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let mut presenter = Presenter::new(&self.gpu, format, display);
        presenter.surround = self.presenter.surround;
        draw(&mut presenter, &mut encoder, &target.create_view(&Default::default()));
        self.gpu.submit(encoder);
        let pixels = self.gpu.read_texture(&target)?;
        let rgb = pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        image::RgbImage::from_raw(size.0, size.1, rgb).context("unexpected screenshot size")
    }
}
