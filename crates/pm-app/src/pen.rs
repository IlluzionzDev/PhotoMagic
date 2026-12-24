//! How hard a pen presses. winit does not report this on a Mac, but the event it
//! is passing on knows.

/// From 0 to 1, or nothing for a mouse or trackpad. Only of use while a mouse
/// event is being handled.
#[cfg(target_os = "macos")]
pub fn pressure() -> Option<f32> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEventSubtype, NSEventType};

    let event = NSApplication::sharedApplication(MainThreadMarker::new()?).currentEvent()?;
    let presses = [NSEventType::LeftMouseDown, NSEventType::LeftMouseDragged];
    // Only mouse events have a kind to ask for.
    (presses.contains(&event.r#type()) && event.subtype() == NSEventSubtype::TabletPoint)
        .then(|| event.pressure().clamp(0.0, 1.0))
}

/// Elsewhere pens arrive as touches, which carry their own pressure.
#[cfg(not(target_os = "macos"))]
pub fn pressure() -> Option<f32> {
    None
}
