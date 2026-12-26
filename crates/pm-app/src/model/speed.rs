//! Changing a slider without looking for it: hold a number key, and scroll or drag
//! anywhere over the photo. A tap on the same key does what it always does.

use std::time::{Duration, Instant};

use pm_edit::Slider;

use super::rows::RowState;
use super::{Model, Row, Screen};
use crate::commands::Shortcut;

/// For the keys 1 to 9 and 0: the sliders for light as they are in the panel, and
/// those for colour that are used most.
const SLIDERS: [Slider; 10] = [
    Slider::Exposure,
    Slider::Contrast,
    Slider::Highlights,
    Slider::Shadows,
    Slider::Whites,
    Slider::Blacks,
    Slider::Temperature,
    Slider::Tint,
    Slider::Clarity,
    Slider::Vibrance,
];

/// How far to scroll from one end of a slider to the other. One notch of a mouse
/// wheel is 60, which makes a quarter of a stop.
const SCROLL: f32 = 2400.0;
/// The same for dragging. It is further than on the slider, so this is finer.
const DRAG: f32 = 600.0;
/// Trackpads go on scrolling for a moment after the fingers have left them.
const GLIDE: Duration = Duration::from_millis(120);

/// A number key that is being held down.
#[derive(Clone, Debug)]
pub(super) struct Speed {
    slider: Slider,
    key: Shortcut,
    /// Held for long enough that nobody would call it a tap.
    is_shown: bool,
    has_moved: bool,
    /// How far it has moved since it was grabbed.
    by: f32,
    /// Where the pointer was, while the button is down.
    from: Option<f32>,
}

fn slider_of(pressed: &Shortcut) -> Option<Slider> {
    let is_plain = !(pressed.command || pressed.alt || pressed.shift);
    let digit = pressed.key.parse::<usize>().ok().filter(|d| is_plain && *d < 10)?;
    Some(SLIDERS[(digit + 9) % 10])
}

impl Model {
    /// A key went down. Returns whether that is all there is to do for now.
    pub fn speed_press(&mut self, pressed: &Shortcut, repeat: bool) -> bool {
        if self.menu.is_some() {
            return false;
        }
        if let Some(speed) = &mut self.speed {
            if speed.key == *pressed {
                self.dirty |= repeat && !speed.is_shown;
                speed.is_shown |= repeat;
                return true;
            }
            match pressed.key.as_str() {
                // The usual keys for the chosen slider.
                "up" | "down" => {
                    speed.has_moved = true;
                    self.selected = Some(Row::Slider(speed.slider));
                    return false;
                }
                "escape" => {
                    self.speed = None;
                    if self.grabbed.take().is_some()
                        && let Some(document) = self.document()
                    {
                        document.history.cancel();
                    }
                    self.dirty = true;
                    return true;
                }
                // Those who type fast press the next key before this one is up.
                _ => self.speed_release(),
            }
        }
        let Some(slider) = slider_of(pressed).filter(|_| !repeat) else { return false };
        let is_free = self.screen == Screen::Develop
            && self.dialog.is_none()
            && self.browse.is_none()
            && self.can_edit();
        if !self.speed_edit || !is_free {
            return false;
        }
        let key = pressed.clone();
        self.speed =
            Some(Speed { slider, key, is_shown: false, has_moved: false, by: 0.0, from: None });
        true
    }

    /// The key came up, or something else is about to happen.
    pub fn speed_release(&mut self) {
        let Some(speed) = self.speed.take() else { return };
        if speed.has_moved {
            self.finish_drag();
        } else if !speed.is_shown {
            self.key(&speed.key);
        }
        self.dirty = true;
    }

    /// Whether this is the key that is being held.
    pub fn is_speed_key(&self, key: &str) -> bool {
        self.speed.as_ref().is_some_and(|speed| speed.key.key == key)
    }

    /// What was held may have been released in another window.
    pub(super) fn speed_forget(&mut self) {
        if self.speed.take().is_some() {
            self.finish_drag();
            self.dirty = true;
        }
    }

    fn speed_move(&mut self, by: f32) {
        let Some(slider) = self.speed.as_ref().map(|s| s.slider) else { return };
        let row = Row::Slider(slider);
        let is_new = self.grabbed.as_ref().is_none_or(|g| g.row != row);
        if is_new {
            self.row_grab(row.id());
        }
        let Some(position) = self.grabbed.as_ref().map(|g| g.position) else { return };
        let Some(speed) = &mut self.speed else { return };
        speed.has_moved = true;
        // Turning round at the end works at once.
        speed.by = (if is_new { by } else { speed.by + by }).clamp(-position, 1.0 - position);
        let by = speed.by;
        self.row_drag(by);
    }

    /// Scrolling over the photo. Returns whether it was for a slider.
    pub(super) fn speed_scrolled(&mut self, dx: f32, dy: f32) -> bool {
        let is_gliding = self.glide.is_some_and(|last| last.elapsed() < GLIDE);
        if self.speed.is_some() {
            self.speed_move(if dy.abs() < dx.abs() { dx } else { dy } / SCROLL);
        } else if !is_gliding {
            return false;
        }
        self.glide = Some(Instant::now());
        true
    }

    pub(super) fn speed_pressed(&mut self, x: f32) -> bool {
        let Some(speed) = &mut self.speed else { return false };
        speed.from = Some(x);
        true
    }

    pub(super) fn speed_dragged(&mut self, x: f32) -> bool {
        let Some(from) = self.speed.as_mut().and_then(|s| s.from.replace(x)) else {
            return self.speed.is_some();
        };
        self.speed_move((x - from) / DRAG);
        true
    }

    /// Double-clicking puts it back, as it does on the slider.
    pub(super) fn speed_reset(&mut self) -> bool {
        let Some(speed) = &mut self.speed else { return false };
        speed.has_moved = true;
        let row = Row::Slider(speed.slider);
        self.row_reset(row.id());
        true
    }

    /// The slider to show over the photo.
    pub fn speed_state(&self) -> Option<(Row, RowState)> {
        let speed = self.speed.as_ref().filter(|s| s.is_shown || s.has_moved)?;
        let row = Row::Slider(speed.slider);
        Some((row, self.row_state(row)))
    }
}
