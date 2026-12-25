//! A second window, for another screen: the photo at hand and nothing else, while the
//! first window shows the grid or the tools.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use pm_edit::{Canvas, Placement, Settings};
use pm_engine::{DisplaySpace, Presenter, Scene, Show, View, choose_surface, needs_detail};
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

use super::App;
use crate::pictures;

/// Two clicks within this time are one double-click.
const DOUBLE: Duration = Duration::from_millis(400);
/// A hand is never quite still. Moving less than this is a click.
const STILL: f32 = 4.0;

pub(super) struct Second {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// The colours of its own screen.
    display: DisplaySpace,
    presenter: Presenter,
    target: wgpu::Texture,
    /// In the place of an interface.
    nothing: wgpu::Texture,
    view: View,
    /// The place in the middle at 100%, as shares of the photo. `None` shows all of it.
    centre: Option<[f32; 2]>,
    pointer: [f32; 2],
    /// Where the mouse went down, and whether it has moved since.
    pressed: Option<([f32; 2], bool)>,
    clicked: Option<Instant>,
    /// Something has changed since it was last drawn.
    pub due: bool,
}

/// The centre that keeps the place under the pointer where it is.
fn centre_for(at: [f32; 2], now: &Placement, area: [f32; 2]) -> [f32; 2] {
    let held = now.to_canvas(at);
    let size = [now.canvas.width, now.canvas.height];
    let centre = std::array::from_fn(|i| {
        (area[i] / 2.0 - at[i] + held[i].clamp(0.0, size[i])) / size[i].max(1.0)
    });
    in_view(centre, size, area)
}

/// Stops the photo from leaving the window.
fn in_view(centre: [f32; 2], size: [f32; 2], area: [f32; 2]) -> [f32; 2] {
    std::array::from_fn(|i| {
        let half = area[i] / 2.0 / size[i].max(1.0);
        if half >= 0.5 { 0.5 } else { centre[i].clamp(half, 1.0 - half) }
    })
}

impl Second {
    fn open(app: &App, event_loop: &ActiveEventLoop) -> Result<Self> {
        let mut attributes = Window::default_attributes()
            .with_title("PhotoMagic: second window")
            .with_inner_size(LogicalSize::new(960.0, 640.0))
            .with_min_inner_size(LogicalSize::new(320.0, 240.0))
            .with_visible(false);
        // On another screen, if there is one.
        let here = app.window.current_monitor();
        let other = event_loop.available_monitors().find(|m| Some(m) != here.as_ref());
        if let Some(other) = &other {
            attributes = attributes.with_position(other.position()).with_maximized(true);
        }
        let window = Arc::new(event_loop.create_window(attributes)?);
        let surface = app.gpu.instance.create_surface(window.clone())?;
        let capabilities = surface.get_capabilities(&app.gpu.adapter);
        let (format, color_space, display) = choose_surface(&capabilities)
            .context("the second window has no usable colour format")?;
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space,
            width: size.width.max(1),
            height: size.height.max(1),
            // The first window must never wait for this one.
            present_mode: wgpu::PresentMode::AutoNoVsync,
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
        };
        surface.configure(&app.gpu.device, &config);
        Ok(Self {
            presenter: Presenter::new(&app.gpu, format, display),
            target: app.gpu.photo_target((config.width, config.height)),
            nothing: super::ui_texture(&app.gpu, (1, 1)),
            view: View::default(),
            centre: None,
            pointer: [0.0; 2],
            pressed: None,
            clicked: None,
            due: true,
            window,
            surface,
            config,
            display,
        })
    }

    fn area(&self) -> [f32; 2] {
        [self.config.width as f32, self.config.height as f32]
    }

    fn placement(&self, canvas: Canvas) -> Placement {
        match self.centre {
            None => Placement::fitted(canvas, self.area(), 0.0),
            Some(centre) => {
                let size = [canvas.width, canvas.height];
                Placement::zoomed(canvas, self.area(), 1.0, in_view(centre, size, self.area()))
            }
        }
    }

    fn toggle_full_screen(&self) {
        let full = self.window.fullscreen().is_none().then_some(Fullscreen::Borderless(None));
        self.window.set_fullscreen(full);
    }
}

impl App {
    /// Opens or closes the second window, as the model wants it.
    pub fn arrange_windows(&mut self, event_loop: &ActiveEventLoop) {
        let wanted = self.model.borrow().second_window;
        if wanted == self.second.is_some() {
            return;
        }
        self.second = None;
        if wanted {
            match Second::open(self, event_loop) {
                Ok(second) => self.second = Some(second),
                Err(e) => {
                    self.model.borrow_mut().second_window = false;
                    self.say(format!("{e:#}"), true);
                }
            }
        }
        // The grid keeps no photo open unless it is shown here.
        self.arrange();
        if let Err(e) = self.draw_second() {
            self.say(format!("{e:#}"), true);
        }
        if let Some(second) = &self.second {
            second.window.set_visible(true);
        }
    }

    pub fn is_second(&self, id: WindowId) -> bool {
        self.second.as_ref().is_some_and(|s| s.window.id() == id)
    }

    /// Shows the last change there too.
    pub(super) fn refresh_second(&mut self, changed: bool) {
        if let Some(second) = &mut self.second {
            second.due |= changed;
            if second.due {
                second.window.request_redraw();
            }
        }
    }

    pub fn second_event(&mut self, event: WindowEvent) -> Result<()> {
        let canvas = self.second_canvas();
        let Some(second) = &mut self.second else { return Ok(()) };
        match event {
            WindowEvent::CloseRequested => self.model.borrow_mut().toggle_second_window(),
            WindowEvent::RedrawRequested => return self.draw_second(),
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                (second.config.width, second.config.height) = (size.width, size.height);
                second.surface.configure(&self.gpu.device, &second.config);
                second.target = self.gpu.photo_target((size.width, size.height));
                second.due = true;
            }
            WindowEvent::Occluded(false) => second.due = true,
            WindowEvent::CursorMoved { position, .. } => {
                let to = [position.x as f32, position.y as f32];
                let from = std::mem::replace(&mut second.pointer, to);
                let (Some((start, moved)), Some(canvas)) = (&mut second.pressed, canvas) else {
                    return Ok(());
                };
                *moved |= (0..2).any(|i| (to[i] - start[i]).abs() > STILL);
                if let (true, Some(centre)) = (*moved, second.centre) {
                    let size = [canvas.width, canvas.height];
                    let centre = std::array::from_fn(|i| centre[i] - (to[i] - from[i]) / size[i]);
                    second.centre = Some(in_view(centre, size, second.area()));
                    second.due = true;
                }
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => match state {
                ElementState::Pressed => second.pressed = Some((second.pointer, false)),
                ElementState::Released => {
                    let was_click = second.pressed.take().is_some_and(|(_, moved)| !moved);
                    if !was_click {
                        return Ok(());
                    }
                    let twice = second.clicked.take().is_some_and(|t| t.elapsed() < DOUBLE);
                    if twice {
                        second.toggle_full_screen();
                    } else {
                        second.clicked = Some(Instant::now());
                    }
                    // The second click takes back what the first one did.
                    second.centre = match (second.centre, canvas) {
                        (None, Some(canvas)) => {
                            let now = second.placement(canvas);
                            Some(centre_for(second.pointer, &now, second.area()))
                        }
                        _ => None,
                    };
                    second.due = true;
                }
            },
            WindowEvent::KeyboardInput { event: ref key, .. }
                if key.state == ElementState::Pressed
                    && match &key.logical_key {
                        Key::Character(text) => text.eq_ignore_ascii_case("f"),
                        Key::Named(NamedKey::Escape) => second.window.fullscreen().is_some(),
                        _ => false,
                    } =>
            {
                second.toggle_full_screen();
            }
            // Shortcuts do the same as in the first window.
            WindowEvent::KeyboardInput { .. }
            | WindowEvent::ModifiersChanged(_)
            | WindowEvent::Focused(_)
            | WindowEvent::DroppedFile(_) => return self.window_event(event),
            _ => {}
        }
        self.act()
    }

    /// The photo in the second window, with its crop.
    fn second_canvas(&self) -> Option<Canvas> {
        let model = self.model.borrow();
        Some(self.open_photo(&model)?.canvas(&model.settings()))
    }

    pub fn draw_second(&mut self) -> Result<()> {
        let Some(mut second) = self.second.take() else { return Ok(()) };
        let drawn = self.draw_in(&mut second);
        self.second = Some(second);
        drawn
    }

    fn draw_in(&mut self, second: &mut Second) -> Result<()> {
        second.due = false;
        let model_cell = self.model.clone();
        let model = model_cell.borrow();
        let settings = model.settings();
        let file = self.open_file(&model);
        let entry = file.and_then(|f| self.entries.get_mut(&f));
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let target = &second.target;
        let mut shown = false;
        if let Some(entry) = entry {
            if let Some(photo) = &mut entry.photo {
                let placement = second.placement(photo.canvas(&settings));
                if needs_detail(placement.zoom) && !photo.has_detail() {
                    self.develop.add_detail(photo, self.spare_detail.take());
                }
                let (space, show) = (second.display, Show::Picture);
                let scene =
                    Scene { photo, settings: &settings, placement, space, show, headroom: 0.0 };
                self.develop.render(&mut encoder, &mut second.view, &scene, target);
                shown = true;
            } else if let Some((preview, made)) = &entry.preview {
                // One that was drawn before has everything applied to it already.
                let plain = Settings::default();
                let settings = if made.is_some() { &plain } else { &settings };
                let develop = &self.develop;
                develop.render_preview(&mut encoder, preview, settings, second.display, target);
                shown = true;
            }
        }
        if !shown {
            pictures::clear(&mut encoder, target);
        }
        second.presenter.surround = self.presenter.surround;
        use wgpu::CurrentSurfaceTexture as Current;
        let frame = match second.surface.get_current_texture() {
            Current::Success(frame) | Current::Suboptimal(frame) => Some(frame),
            Current::Outdated | Current::Lost => {
                second.surface.configure(&self.gpu.device, &second.config);
                second.due = true;
                None
            }
            Current::Timeout => {
                second.due = true;
                None
            }
            _ => None,
        };
        if let Some(frame) = &frame {
            second.presenter.render(
                &mut encoder,
                &target.create_view(&Default::default()),
                [0.0, 0.0, second.config.width as f32, second.config.height as f32],
                Default::default(),
                None,
                &second.nothing.create_view(&Default::default()),
                &frame.texture.create_view(&Default::default()),
            );
        }
        self.gpu.queue.submit([encoder.finish()]);
        if let Some(frame) = frame {
            second.window.pre_present_notify();
            self.gpu.queue.present(frame);
        }
        Ok(())
    }

    /// What the second window shows, for the self-test.
    pub fn second_screenshot(&self) -> Result<image::RgbImage> {
        let second = self.second.as_ref().context("there is no second window")?;
        let size = (second.config.width, second.config.height);
        let area = [0.0, 0.0, size.0 as f32, size.1 as f32];
        self.picture_of(size, second.display, |presenter, encoder, target| {
            let photo = second.target.create_view(&Default::default());
            let nothing = second.nothing.create_view(&Default::default());
            presenter.render(encoder, &photo, area, Default::default(), None, &nothing, target);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_photo_stays_in_the_window() {
        let (size, area) = ([6000.0, 4000.0], [1200.0, 800.0]);
        assert_eq!(in_view([0.0, 1.0], size, area), [0.1, 0.9]);
        assert_eq!(in_view([0.4, 0.6], size, area), [0.4, 0.6]);
        // Smaller than the window.
        assert_eq!(in_view([0.0, 0.9], [600.0, 400.0], area), [0.5, 0.5]);
    }
}
