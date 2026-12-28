//! The PhotoMagic desktop app.
//!
//! `photomagic [folder or photo]` opens something in particular; otherwise it
//! carries on where it was last closed. `--data <folder>` keeps edits somewhere
//! other than the usual place. Set `PM_TRACE=1` to see timings.

// Windows would open a console next to the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod awake;
mod bin;
mod colours;
mod commands;
mod crash;
mod culling;
mod exporting;
mod flow;
mod folders;
mod help;
mod helpers;
mod lightroom;
mod loader;
mod menu;
mod merging;
mod model;
mod panels;
mod pen;
mod pictures;
mod selftest;
mod session;
mod shelf;
mod sidecars;
mod trained;
mod updates;
mod window;

use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::Result;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::window::WindowId;

use app::App;

/// The interface, made from `ui/app.slint`.
mod ui {
    slint::include_modules!();
}

/// Things that wake the event loop from outside.
pub enum Wake {
    /// Background results are waiting in the app's queue.
    Results,
    Command(commands::Command),
    Quit,
}

/// How the app was started.
#[derive(Clone, Default)]
pub struct Start {
    path: Option<PathBuf>,
    /// Where edits and the session are kept.
    data: PathBuf,
    /// Run the self-test, and put its results here.
    self_test: Option<PathBuf>,
    chart: bool,
}

/// Whether to print and show timings.
pub fn tracing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PM_TRACE").is_some())
}

struct Shell {
    start: Start,
    proxy: EventLoopProxy<Wake>,
    app: Option<App>,
    error: Option<anyhow::Error>,
}

impl Shell {
    fn check(&mut self, event_loop: &ActiveEventLoop, result: Result<()>) {
        if let Err(e) = result {
            self.error = Some(e);
            event_loop.exit();
        }
    }
}

impl ApplicationHandler<Wake> for Shell {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.app.is_none() {
            match App::new(event_loop, self.proxy.clone(), &self.start) {
                Ok(app) => self.app = Some(app),
                Err(e) => self.check(event_loop, Err(e)),
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, wake: Wake) {
        let Some(app) = &mut self.app else { return };
        match wake {
            Wake::Quit if app.may_quit() => event_loop.exit(),
            // Waking is enough: `idle` runs next and empties the queue.
            Wake::Quit | Wake::Results => {}
            Wake::Command(command) => app.command(command),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(app) = &mut self.app else { return };
        if app.is_second(id) {
            let result = app.second_event(event);
            return self.check(event_loop, result);
        }
        if matches!(event, WindowEvent::CloseRequested) {
            if app.may_quit() {
                event_loop.exit();
            }
            return;
        }
        let result = app.window_event(event);
        self.check(event_loop, result);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(app) = &mut self.app else { return };
        app.arrange_windows(event_loop);
        match app.idle() {
            Ok(app::Next::Exit) => event_loop.exit(),
            Ok(app::Next::Wait(flow)) => event_loop.set_control_flow(flow),
            Err(e) => self.check(event_loop, Err(e)),
        }
    }

    // On a Mac, logging out ends the process straight after this, so this is the
    // last chance to finish saving.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        if let Some(app) = &mut self.app {
            app.close();
        }
    }
}

fn run(start: Start) -> Result<()> {
    let event_loop = EventLoop::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    let mut shell = Shell { start, proxy, app: None, error: None };
    event_loop.run_app(&mut shell)?;
    shell.error.map_or(Ok(()), Err)
}

fn main() -> Result<()> {
    let mut start = Start::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--self-test" {
            start.self_test = args.next().map(PathBuf::from);
        } else if arg == "--data" {
            start.data = args.next().map(PathBuf::from).unwrap_or_default();
        } else if arg == "--chart" {
            start.chart = true;
        } else {
            start.path = Some(PathBuf::from(arg));
        }
    }
    if start.self_test.is_some() {
        // Never touches the real edits.
        start.data = std::env::temp_dir().join(format!("photomagic-test-{}", std::process::id()));
        let result = run(start.clone());
        // Windows keeps files that a thread still has open. What the test found counts more.
        if let Err(e) = std::fs::remove_dir_all(&start.data) {
            eprintln!("{} is still there: {e}", start.data.display());
        }
        return result;
    }
    let data = if start.data.as_os_str().is_empty() {
        pm_catalog::data_folder()
    } else {
        Ok(start.data.clone())
    };
    let result = data.and_then(|data| {
        crash::watch(&data);
        run(Start { data, ..start })
    });
    if let Err(e) = &result {
        // Started from an icon, there is no terminal to read the error in.
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("PhotoMagic has to close")
            .set_description(format!("{e:#}"))
            .show();
    }
    result
}
