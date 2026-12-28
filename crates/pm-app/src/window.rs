//! The window layer: a Slint platform that draws the interface into a texture
//! and leaves the window itself to the engine. See docs/PLAN.md, section 4.2.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use i_slint_core::InternalToken;
use i_slint_core::cursor::MouseCursorInner;
use i_slint_core::items::BuiltInMouseCursor as Shape;
use i_slint_core::window::WindowAdapterInternal;
use slint::platform::femtovg_renderer::FemtoVGWGPURenderer;
use slint::platform::{
    Clipboard, Key, Platform, PointerEventButton, Renderer, WindowAdapter, WindowEvent as UiEvent,
};
use slint::{LogicalPosition, LogicalSize, PhysicalSize, PlatformError, SharedString};
use winit::dpi;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey};
use winit::monitor::MonitorHandle;
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Window, WindowAttributes};

/// What all windows have in common. On a Mac the icon belongs to the app instead, and on
/// Windows to [`give_icon`].
pub fn attributes(title: &str) -> WindowAttributes {
    let attributes = Window::default_attributes().with_title(title);
    #[cfg(not(any(target_os = "macos", windows)))]
    let attributes = {
        let icon = include_bytes!("../../../assets/icon/photomagic.png");
        let icon = image::load_from_memory(icon).ok().map(image::DynamicImage::into_rgba8);
        let icon = icon.and_then(|i| {
            let (width, height) = i.dimensions();
            winit::window::Icon::from_rgba(i.into_raw(), width, height).ok()
        });
        attributes.with_window_icon(icon)
    };
    // The system draws the title bar, which is to be as dark as what is below it.
    #[cfg(not(target_os = "macos"))]
    let attributes = attributes.with_theme(Some(winit::window::Theme::Dark));
    // Tells the desktop which entry in its menu these windows belong to.
    #[cfg(target_os = "linux")]
    let attributes = {
        use winit::platform::wayland::WindowAttributesExtWayland;
        use winit::platform::x11::WindowAttributesExtX11;
        let attributes = WindowAttributesExtX11::with_name(attributes, "photomagic", "photomagic");
        WindowAttributesExtWayland::with_name(attributes, "photomagic", "photomagic")
    };
    attributes
}

/// Gives this window, and all others of the app, the icon that `build.rs` puts into the
/// program.
///
/// It belongs to the kind of window. Given to the window itself, it was missing in the
/// taskbar, probably because a window that has just opened is too busy to be asked for it.
#[cfg(windows)]
pub fn give_icon(window: &Window) {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging as ui;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let places = [(ui::GCLP_HICON, ui::SM_CXICON), (ui::GCLP_HICONSM, ui::SM_CXSMICON)];
    for (place, size) in places {
        let number = std::ptr::without_provenance(1);
        // SAFETY: the window exists, a program can always be asked for its own icons, and
        // nobody deletes them while it runs.
        unsafe {
            let size = ui::GetSystemMetrics(size);
            let program = GetModuleHandleW(std::ptr::null());
            let icon = ui::LoadImageW(program, number, ui::IMAGE_ICON, size, size, 0);
            if !icon.is_null() {
                ui::SetClassLongPtrW(handle.hwnd.get() as _, place, icon as isize);
            }
        }
    }
}

/// Opens a window of this size, or as large as the screen has room for.
pub fn fitting(
    attributes: WindowAttributes,
    screen: Option<&MonitorHandle>,
    wanted: [f64; 2],
) -> WindowAttributes {
    let Some(screen) = screen else {
        return attributes.with_inner_size(dpi::LogicalSize::<f64>::from(wanted));
    };
    let scale = screen.scale_factor();
    let (size, place) = fitted(screen.size().to_logical::<f64>(scale).into(), wanted);
    let attributes = attributes.with_inner_size(dpi::LogicalSize::<f64>::from(size));
    // Only Windows places a window without looking at its size.
    if !cfg!(windows) {
        return attributes;
    }
    let (corner, place) = (screen.position(), place.map(|v| (v * scale) as i32));
    attributes.with_position(dpi::PhysicalPosition::new(corner.x + place[0], corner.y + place[1]))
}

/// The size of a window without its title bar, and its place in the middle of a screen.
fn fitted(room: [f64; 2], wanted: [f64; 2]) -> ([f64; 2], [f64; 2]) {
    // The title bar, and what the system shows along an edge of the screen.
    const TITLE: f64 = 32.0;
    const BAR: f64 = 48.0;
    const GAP: f64 = 20.0;
    let free = [room[0], room[1] - BAR - TITLE];
    let size: [f64; 2] = std::array::from_fn(|i| wanted[i].min(free[i] - 2.0 * GAP).max(100.0));
    (size, std::array::from_fn(|i| ((free[i] - size[i]) / 2.0).max(0.0).floor()))
}

/// One window's worth of interface.
pub struct UiWindow {
    slint: slint::Window,
    renderer: FemtoVGWGPURenderer,
    window: Arc<Window>,
    size: Cell<PhysicalSize>,
    needs_redraw: Cell<bool>,
    /// How much larger than usual everything is, if someone wants that.
    zoom: Cell<f32>,
    pointer: Cell<LogicalPosition>,
    /// The finger or pen that acts as the mouse.
    touch: Cell<Option<u64>>,
    /// Modifier keys that are physically held down.
    held: Cell<ModifiersState>,
    /// What the last key typed, and what it would type without modifiers.
    last_key: RefCell<(SharedString, SharedString)>,
}

impl UiWindow {
    pub fn new(window: Arc<Window>, gpu: &pm_engine::Gpu) -> Result<Rc<Self>, PlatformError> {
        let renderer =
            FemtoVGWGPURenderer::new(gpu.instance.clone(), gpu.device.clone(), gpu.queue.clone())?;
        let size = window.inner_size();
        let ui = Rc::new_cyclic(|weak: &Weak<Self>| Self {
            slint: slint::Window::new(weak.clone()),
            renderer,
            size: Cell::new(PhysicalSize::new(size.width, size.height)),
            needs_redraw: Cell::new(true),
            // Set for real before the first frame.
            zoom: Cell::new(0.0),
            pointer: Cell::default(),
            touch: Cell::default(),
            held: Cell::default(),
            last_key: RefCell::default(),
            window,
        });
        ui.set_size(1.0);
        // So that the app sees to the size itself before the first frame.
        ui.zoom.set(0.0);
        ui.slint.dispatch_event(UiEvent::WindowActiveChanged(true));
        Ok(ui)
    }

    /// Pixels for each unit of the interface.
    pub fn scale(&self) -> f32 {
        self.window.scale_factor() as f32 * self.zoom.get()
    }

    /// Makes the interface larger or smaller. Returns whether that changed anything.
    pub fn set_size(&self, zoom: f32) -> bool {
        if self.zoom.replace(zoom) == zoom {
            return false;
        }
        self.slint.dispatch_event(UiEvent::ScaleFactorChanged { scale_factor: self.scale() });
        let size = self.window.inner_size();
        self.resized(size.width, size.height);
        true
    }

    /// Whether some part of the interface gets what is typed.
    pub fn has_keyboard(&self) -> bool {
        self.keyboard_at().is_some()
    }

    /// Where the part is that gets what is typed: its middle, in units of the interface.
    pub fn keyboard_at(&self) -> Option<(f32, f32)> {
        let inner = i_slint_core::window::WindowInner::from_pub(&self.slint);
        let item = inner.focus_item.borrow().upgrade()?;
        let place = item.geometry();
        let middle = item.map_to_window(place.center());
        Some((middle.x, middle.y))
    }

    pub fn type_key(&self, key: Key) {
        self.send(UiEvent::KeyPressed { text: key.into() });
        self.send(UiEvent::KeyReleased { text: key.into() });
    }

    pub fn resized(&self, width: u32, height: u32) {
        let size = PhysicalSize::new(width, height);
        self.size.set(size);
        let logical: LogicalSize = size.to_logical(self.slint.scale_factor());
        self.slint.dispatch_event(UiEvent::Resized { size: logical });
        self.needs_redraw.set(true);
    }

    pub fn needs_redraw(&self) -> bool {
        self.needs_redraw.get()
    }

    pub fn is_animating(&self) -> bool {
        self.slint.has_active_animations()
    }

    /// Draws the interface if it changed. Returns whether it did.
    pub fn draw(&self, target: &wgpu::Texture) -> Result<bool, PlatformError> {
        if !self.needs_redraw.replace(false) {
            return Ok(false);
        }
        self.renderer.render_to_texture(target)?;
        Ok(true)
    }

    pub fn send(&self, event: UiEvent) {
        if let UiEvent::PointerMoved { position } = &event {
            self.pointer.set(*position);
        }
        // Otherwise the shortcuts would get the key first, and the list would stay.
        let is_escape = |text: &SharedString| *text == SharedString::from(Key::Escape);
        if let UiEvent::KeyPressed { text } = &event
            && is_escape(text)
        {
            let inner = i_slint_core::window::WindowInner::from_pub(&self.slint);
            if !inner.active_popups().is_empty() {
                inner.close_top_popup();
                return;
            }
        }
        self.slint.dispatch_event(event);
    }

    /// What a key types without any modifiers. With Option held, a Mac turns 1
    /// into ¡, which is no use for finding a shortcut.
    pub fn base_key(&self, typed: &str) -> SharedString {
        let (text, base) = &*self.last_key.borrow();
        if text == typed { base.clone() } else { typed.into() }
    }

    /// Types a shortcut into the interface, so that a text field gets the
    /// first chance at things like undo.
    pub fn send_shortcut(&self, key: &str, command: bool, alt: bool, shift: bool) {
        let held = self.held.get();
        let wanted = [
            (
                Key::Control,
                command,
                if cfg!(target_os = "macos") { held.super_key() } else { held.control_key() },
            ),
            (Key::Shift, shift, held.shift_key()),
            (Key::Alt, alt, held.alt_key()),
        ];
        let set = |key: Key, down: bool| {
            let text = key.into();
            self.send(if down {
                UiEvent::KeyPressed { text }
            } else {
                UiEvent::KeyReleased { text }
            });
        };
        for (key, wanted, _) in wanted {
            set(key, wanted);
        }
        self.send(UiEvent::KeyPressed { text: key.into() });
        self.send(UiEvent::KeyReleased { text: key.into() });
        for (key, _, held) in wanted {
            set(key, held);
        }
    }

    /// Passes a window event on to the interface.
    pub fn handle(&self, event: &WindowEvent) {
        let position = self.pointer.get();
        match event {
            WindowEvent::ScaleFactorChanged { .. } => {
                self.send(UiEvent::ScaleFactorChanged { scale_factor: self.scale() });
            }
            WindowEvent::ModifiersChanged(now) => self.held.set(now.state()),
            WindowEvent::Focused(active) => self.send(UiEvent::WindowActiveChanged(*active)),
            WindowEvent::CursorMoved { position, .. } => {
                let at = position.to_logical::<f32>(self.scale().into());
                self.send(UiEvent::PointerMoved { position: LogicalPosition::new(at.x, at.y) });
            }
            WindowEvent::CursorLeft { .. } => self.send(UiEvent::PointerExited),
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    // On a Mac this is how a menu is opened with one button.
                    MouseButton::Left
                        if cfg!(target_os = "macos") && self.held.get().control_key() =>
                    {
                        PointerEventButton::Right
                    }
                    MouseButton::Left => PointerEventButton::Left,
                    MouseButton::Right => PointerEventButton::Right,
                    MouseButton::Middle => PointerEventButton::Middle,
                    _ => PointerEventButton::Other,
                };
                self.send(match state {
                    ElementState::Pressed => UiEvent::PointerPressed { position, button },
                    ElementState::Released => UiEvent::PointerReleased { position, button },
                });
            }
            // Windows reports pens this way, and touch screens do everywhere.
            WindowEvent::Touch(touch) => {
                let at = touch.location.to_logical::<f32>(self.scale().into());
                let (position, button) =
                    (LogicalPosition::new(at.x, at.y), PointerEventButton::Left);
                let is_first = self.touch.get().is_none_or(|id| id == touch.id);
                if !is_first {
                    return;
                }
                self.send(UiEvent::PointerMoved { position });
                match touch.phase {
                    TouchPhase::Started => {
                        self.touch.set(Some(touch.id));
                        self.send(UiEvent::PointerPressed { position, button });
                    }
                    TouchPhase::Moved => {}
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        self.touch.set(None);
                        self.send(UiEvent::PointerReleased { position, button });
                        self.send(UiEvent::PointerExited);
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (delta_x, delta_y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * 60.0, y * 60.0),
                    MouseScrollDelta::PixelDelta(d) => {
                        let d = d.to_logical::<f32>(self.scale().into());
                        (d.x, d.y)
                    }
                };
                self.send(UiEvent::PointerScrolled { position, delta_x, delta_y });
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                let Some(text) = key_text(&event.logical_key) else { return };
                let base = key_text(&event.key_without_modifiers()).unwrap_or(text.clone());
                self.last_key.replace((text.clone(), base));
                self.send(match (event.state, event.repeat) {
                    (ElementState::Pressed, false) => UiEvent::KeyPressed { text },
                    (ElementState::Pressed, true) => UiEvent::KeyPressRepeated { text },
                    (ElementState::Released, _) => UiEvent::KeyReleased { text },
                });
            }
            _ => {}
        }
    }
}

/// Slint identifies keys by the text they produce, or by a reserved character.
fn key_text(key: &WinitKey) -> Option<SharedString> {
    let named = match key {
        WinitKey::Character(text) => return Some(text.as_str().into()),
        WinitKey::Named(named) => named,
        _ => return None,
    };
    // Slint calls the main shortcut key Control, which is Command on a Mac.
    let (command, control) = if cfg!(target_os = "macos") {
        (Key::Control, Key::Meta)
    } else {
        (Key::Meta, Key::Control)
    };
    let key = match named {
        NamedKey::Super => command,
        NamedKey::Control => control,
        NamedKey::Shift => Key::Shift,
        NamedKey::Alt => Key::Alt,
        NamedKey::AltGraph => Key::AltGr,
        NamedKey::Space => return Some(" ".into()),
        NamedKey::Enter => Key::Return,
        NamedKey::Escape => Key::Escape,
        NamedKey::Tab => Key::Tab,
        NamedKey::Backspace => Key::Backspace,
        NamedKey::Delete => Key::Delete,
        NamedKey::ArrowUp => Key::UpArrow,
        NamedKey::ArrowDown => Key::DownArrow,
        NamedKey::ArrowLeft => Key::LeftArrow,
        NamedKey::ArrowRight => Key::RightArrow,
        NamedKey::Home => Key::Home,
        NamedKey::End => Key::End,
        NamedKey::PageUp => Key::PageUp,
        NamedKey::PageDown => Key::PageDown,
        NamedKey::F1 => Key::F1,
        NamedKey::F2 => Key::F2,
        NamedKey::F3 => Key::F3,
        NamedKey::F4 => Key::F4,
        NamedKey::F5 => Key::F5,
        NamedKey::F6 => Key::F6,
        NamedKey::F7 => Key::F7,
        NamedKey::F8 => Key::F8,
        NamedKey::F9 => Key::F9,
        NamedKey::F10 => Key::F10,
        NamedKey::F11 => Key::F11,
        NamedKey::F12 => Key::F12,
        _ => return None,
    };
    Some(key.into())
}

impl WindowAdapter for UiWindow {
    fn window(&self) -> &slint::Window {
        &self.slint
    }
    fn size(&self) -> PhysicalSize {
        self.size.get()
    }
    fn request_redraw(&self) {
        self.needs_redraw.set(true);
        self.window.request_redraw();
    }
    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }
    fn internal(&self, _: InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}

impl WindowAdapterInternal for UiWindow {
    fn set_mouse_cursor(
        &self,
        cursor: MouseCursorInner,
    ) -> i_slint_core::cursor::MouseCursorHandling {
        let icon = match cursor {
            MouseCursorInner::BuiltIn(Shape::Pointer) => CursorIcon::Pointer,
            MouseCursorInner::BuiltIn(Shape::Text) => CursorIcon::Text,
            MouseCursorInner::BuiltIn(Shape::Crosshair) => CursorIcon::Crosshair,
            MouseCursorInner::BuiltIn(Shape::EwResize) => CursorIcon::EwResize,
            MouseCursorInner::BuiltIn(Shape::NsResize) => CursorIcon::NsResize,
            MouseCursorInner::BuiltIn(Shape::NwseResize) => CursorIcon::NwseResize,
            MouseCursorInner::BuiltIn(Shape::NeswResize) => CursorIcon::NeswResize,
            MouseCursorInner::BuiltIn(Shape::Alias) => CursorIcon::Alias,
            MouseCursorInner::BuiltIn(Shape::Move) => CursorIcon::Move,
            MouseCursorInner::BuiltIn(Shape::Grab) => CursorIcon::Grab,
            MouseCursorInner::BuiltIn(Shape::Grabbing) => CursorIcon::Grabbing,
            MouseCursorInner::BuiltIn(Shape::NotAllowed) => CursorIcon::NotAllowed,
            _ => CursorIcon::Default,
        };
        self.window.set_cursor(icon);
        Default::default()
    }
}

/// Hands Slint the window we already created.
pub struct UiPlatform {
    window: RefCell<Option<Rc<UiWindow>>>,
    clipboard: RefCell<Option<arboard::Clipboard>>,
}

impl UiPlatform {
    pub fn new(window: Rc<UiWindow>) -> Self {
        // Without a clipboard everything but copy and paste still works.
        Self {
            window: RefCell::new(Some(window)),
            clipboard: RefCell::new(arboard::Clipboard::new().ok()),
        }
    }
}

impl Platform for UiPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        match self.window.borrow_mut().take() {
            Some(window) => Ok(window),
            None => Err("only one window is supported so far".into()),
        }
    }

    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if let (Clipboard::DefaultClipboard, Some(system)) =
            (clipboard, self.clipboard.borrow_mut().as_mut())
        {
            let _ = system.set_text(text);
        }
    }

    fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
        match clipboard {
            Clipboard::DefaultClipboard => self.clipboard.borrow_mut().as_mut()?.get_text().ok(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_fits_on_its_screen() {
        for room in [[1024.0, 768.0], [1366.0, 768.0], [1536.0, 864.0], [1920.0, 1080.0]] {
            let (size, place) = fitted(room, [1280.0, 780.0]);
            assert!(size[0] <= 1280.0 && size[1] <= 780.0, "{size:?}");
            assert!(place[0] + size[0] <= room[0], "{room:?}: {size:?} at {place:?}");
            assert!(place[1] + 32.0 + size[1] + 48.0 <= room[1], "{room:?}: {size:?} at {place:?}");
        }
        assert_eq!(fitted([1920.0, 1080.0], [1280.0, 780.0]), ([1280.0, 780.0], [320.0, 110.0]));
        // Too small for anything, but still a window.
        assert_eq!(fitted([80.0, 60.0], [1280.0, 780.0]), ([100.0, 100.0], [0.0, 0.0]));
    }

    #[test]
    fn every_key_that_can_be_a_shortcut_arrives() {
        let sent = |key: NamedKey, expected: Key| {
            assert_eq!(key_text(&WinitKey::Named(key)), Some(expected.into()), "{key:?}");
        };
        sent(NamedKey::F1, Key::F1);
        sent(NamedKey::F6, Key::F6);
        sent(NamedKey::F11, Key::F11);
        sent(NamedKey::Home, Key::Home);
        sent(NamedKey::PageDown, Key::PageDown);
        assert_eq!(key_text(&WinitKey::Named(NamedKey::CapsLock)), None);
    }
}
