//! PhotoMagic. Phase 0 prototype: see docs/PLAN.md.

mod app;
mod loader;
mod menu;
mod model;
mod selftest;
mod window;

use std::path::PathBuf;

use anyhow::Result;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::window::WindowId;

use app::App;

/// Things that wake the event loop from outside.
pub enum Wake {
    /// Background results are waiting in the app's queue.
    Loaded,
    Menu(menu::Command),
}

struct Shell {
    paths: Vec<PathBuf>,
    self_test: Option<PathBuf>,
    chart: bool,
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
            let (proxy, self_test) = (self.proxy.clone(), self.self_test.clone());
            match App::new(event_loop, proxy, &self.paths, self_test, self.chart) {
                Ok(app) => self.app = Some(app),
                Err(e) => self.check(event_loop, Err(e)),
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, wake: Wake) {
        let Some(app) = &mut self.app else { return };
        let result = app.wake(wake);
        self.check(event_loop, result);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::CloseRequested) {
            return event_loop.exit();
        }
        let Some(app) = &mut self.app else { return };
        let result = app.window_event(event);
        self.check(event_loop, result);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(app) = &mut self.app else { return };
        match app.idle() {
            Ok(app::Next::Exit) => event_loop.exit(),
            Ok(app::Next::Wait(flow)) => event_loop.set_control_flow(flow),
            Err(e) => self.check(event_loop, Err(e)),
        }
    }
}

fn main() -> Result<()> {
    let mut self_test = None;
    let mut chart = false;
    let mut paths = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--self-test" {
            self_test = args.next().map(PathBuf::from);
        } else if arg == "--chart" {
            chart = true;
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    let event_loop = EventLoop::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    let mut shell = Shell { paths, self_test, chart, proxy, app: None, error: None };
    event_loop.run_app(&mut shell)?;
    shell.error.map_or(Ok(()), Err)
}
