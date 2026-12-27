use std::sync::atomic::{AtomicUsize, Ordering};

use pm_catalog::{
    Arrival, ContentId, Facts, Filter, Flag, Handling, ImportPlan, Kind, Label, Sort, SortBy,
    Source, Write,
};
use pm_edit::{
    Combine, Crop, CurvePoint, LocalSlider, Mask, PointColour, Shape, Slider, SpotKind, UprightMode,
};
use pm_engine::Show;

use super::input::Pointer;
use super::*;
use crate::commands::{Command, Place, Shortcut};

mod library;
mod trust;
mod workflows;

const SHOT: WhiteBalance = WhiteBalance { kelvin: 5200.0, tint: 10.0 };

/// Reads nothing, as if no photo had ever been edited.
fn empty(library: Library) -> Model {
    let profiles = Arc::new(ProfileLibrary::builtin());
    let read = Box::new(|_| Ok(None));
    Model::new(PresetLibrary::builtin(), profiles, Keymap::default(), library, read)
}

fn arrival(index: usize) -> Arrival {
    let name = format!("{}.cr3", char::from(b'a' + index as u8));
    let facts = Facts {
        size: 30_000_000,
        modified: 1_790_000_000,
        content: ContentId([index as u8 + 1; 16]),
        taken: Some(1_790_000_000 + index as i64 * 60),
        camera: "Canon EOS M50 Mark II".into(),
        lens: if index < 3 { "EF-M 22mm" } else { "EF-M 55-200mm" }.into(),
        iso: Some(100 << index),
        shutter: Some(0.004),
        aperture: Some(2.8),
        focal: Some(22.0),
        width: 6000,
        height: 4000,
    };
    Arrival {
        path: PathBuf::from("/photos").join(name),
        facts,
        edit: None,
        notes: Default::default(),
    }
}

/// A model showing the first of five 6000x4000 photos in a 1500x1000 area.
fn model() -> Model {
    let mut library = Library::default();
    (0..5).for_each(|i| _ = library.add_file(&arrival(i), 1));
    let mut model = empty(library);
    model.query.sort = Sort { by: SortBy::Name, descending: false };
    model.area = (1500.0, 1000.0);
    model.browse_source(Source::Folder("/photos".into()), None);
    model.show(0);
    ready(&mut model);
    model.screen = Screen::Develop;
    model.actions.clear();
    model.library.writes.clear();
    model
}

fn ready(model: &mut Model) {
    (model.frame, model.as_shot) = (Some((6000, 4000)), Some(SHOT));
}

fn row(slider: Slider) -> usize {
    slider.index()
}

/// Presses a key, written as in the list of shortcuts.
fn press(model: &mut Model, keys: &str) -> bool {
    model.key(&Shortcut::parse(keys).unwrap())
}

/// Goes to another photo as the app would.
fn go(model: &mut Model, index: usize) {
    model.show(index);
    ready(model);
    model.actions.clear();
}

/// Does what the app would do about where to go next.
fn follow(model: &mut Model) {
    model.refresh();
    for action in std::mem::take(&mut model.actions) {
        if let Action::Show(index) = action {
            model.show(index);
            ready(model);
        }
    }
}

fn of(model: &Model, index: usize) -> Settings {
    model.settings_of(model.photos[index])
}

/// The places of the edited photos.
fn edited(model: &Model) -> Vec<usize> {
    (0..model.photos.len()).filter(|i| model.is_edited(model.photos[*i])).collect()
}

/// The names of the photos that are listed, without what they end with.
fn listed(model: &Model) -> String {
    let name = |id: &PhotoId| model.name_of(*id).replace(".cr3", "");
    model.photos.iter().map(name).collect::<Vec<_>>().join(" ")
}

/// The photos whose edits would be written to disk, in order.
fn saves(model: &Model) -> Vec<String> {
    let photo = |w: &Write| match w {
        Write::Edit(id, _) => Some(model.name_of(*id)),
        _ => None,
    };
    model.library.writes.iter().filter_map(photo).collect()
}

#[test]
fn a_drag_is_one_step_and_saves_once() {
    let mut m = model();
    m.row_grab(row(Slider::Exposure));
    for i in 1..=10 {
        m.row_drag(i as f32 * 0.01);
    }
    assert_eq!(m.settings().exposure, 1.0);
    assert!(m.library.writes.is_empty(), "nothing is saved until the slider is let go");
    m.let_go();
    let saved: Vec<f32> = m
        .library
        .writes
        .iter()
        .filter_map(|w| if let Write::Edit(_, e) = w { Some(e.0.settings.exposure) } else { None })
        .collect();
    assert_eq!(saved, [1.0]);
    press(&mut m, "Cmd+Z");
    assert_eq!(m.settings(), Settings::default());
    press(&mut m, "Cmd+Shift+Z");
    assert_eq!(m.settings().exposure, 1.0);
}

#[test]
fn leaving_a_photo_keeps_an_unfinished_drag() {
    let mut m = model();
    m.row_grab(row(Slider::Contrast));
    m.row_drag(0.1);
    m.show(1);
    assert_eq!(saves(&m), ["a.cr3"]);
    assert_eq!(edited(&m), [0]);
}

#[test]
fn a_photo_whose_edit_cannot_be_read_is_left_alone() {
    let mut m = model();
    m.library.save_edit(
        m.photos[1],
        7,
        Edit::default(),
        History::new("", Settings::default()).to_record(),
    );
    m.library.writes.clear();
    m.read_edit = Box::new(|_| anyhow::bail!("made by a newer version"));
    m.show(1);
    m.row_grab(row(Slider::Exposure));
    m.row_drag(0.2);
    m.let_go();
    m.curve_press(0.5, 0.7);
    m.reset();
    assert!(m.library.writes.is_empty() && !m.can_edit());
    assert!(m.actions.iter().any(|a| matches!(a, Action::Warn(w) if w.contains("newer version"))));
}

#[test]
fn undo_survives_a_visit_to_another_folder() {
    let mut m = model();
    m.row_type(row(Slider::Shadows), "40");
    m.browse_source(Source::Folder("/elsewhere".into()), None);
    follow(&mut m);
    assert!(m.photos.is_empty() && !m.can_edit());
    m.browse_source(Source::Folder("/photos".into()), None);
    follow(&mut m);
    // What is on disk is ignored in favour of what is in memory.
    assert_eq!(m.settings().shadows, 40.0);
    m.browse_source(Source::Folder("/elsewhere".into()), None);
    follow(&mut m);
    m.actions.clear();
    m.undo();
    let said =
        |a: &Action| matches!(a, Action::Say { text, .. } if text.contains("not shown here"));
    assert!(m.actions.iter().any(said), "{:?}", m.actions);
    m.browse_source(Source::Folder("/photos".into()), None);
    follow(&mut m);
    assert_eq!(m.settings().shadows, 0.0);
}

#[test]
fn typed_values_are_understood_or_ignored() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), " +1,5 ");
    assert_eq!(m.settings().exposure, 1.5);
    m.row_type(row(Slider::Temperature), "6500K");
    assert_eq!(m.settings().white_balance, Some(WhiteBalance { kelvin: 6500.0, tint: 10.0 }));
    for nonsense in ["", "bright", "NaN", "inf"] {
        m.row_type(row(Slider::Exposure), nonsense);
    }
    assert_eq!(m.settings().exposure, 1.5);
    m.row_reset(row(Slider::Temperature));
    assert_eq!(m.settings().white_balance, None);
}

#[test]
fn arrow_keys_adjust_the_selected_slider_as_one_step() {
    let mut m = model();
    // Temperature, Tint, Exposure.
    (0..3).for_each(|_| assert!(press(&mut m, ".")));
    for _ in 0..4 {
        press(&mut m, "Up");
    }
    assert_eq!(m.settings().exposure, 0.4);
    m.undo();
    assert_eq!(m.settings().exposure, 0.0);
}

#[test]
fn curve_points_cannot_cross_and_can_be_removed() {
    let mut m = model();
    m.curve_press(0.5, 0.5);
    m.curve_drag(5.0, -3.0);
    m.let_go();
    let points = m.curve_points();
    assert!(points.len() == 3 && points.windows(2).all(|w| w[0].x < w[1].x));
    m.curve_remove(points[1].x, points[1].y);
    assert_eq!(m.settings(), Settings::default());
}

#[test]
fn zooming_keeps_the_point_under_the_pointer() {
    let mut m = model();
    let at = [1200.0, 300.0];
    let before = m.placement().unwrap().to_photo(at);
    m.toggle_zoom(at[0], at[1]);
    let after = m.placement().unwrap().to_photo(at);
    assert_eq!(m.placement().unwrap().zoom, 1.0);
    assert!((0..2).all(|i| (before[i] - after[i]).abs() < 1.0), "{before:?} {after:?}");
    m.hovered(at[0], at[1]);
    m.zoom_by(1.5);
    let after = m.placement().unwrap().to_photo(at);
    assert!((0..2).all(|i| (before[i] - after[i]).abs() < 1.5), "{before:?} {after:?}");
    m.zoom_by(0.01);
    assert_eq!(m.zoom, None);
}

#[test]
fn panning_follows_the_hand_and_stops_at_the_edge() {
    let mut m = model();
    m.scale = 2.0;
    m.toggle_zoom(375.0, 250.0);
    let photo_at = |m: &Model, x: f32, y: f32| m.placement().unwrap().to_photo([x * 2.0, y * 2.0]);
    let held = photo_at(&m, 100.0, 100.0);
    m.pressed(100.0, 100.0);
    m.dragged(300.0, 150.0);
    let now = photo_at(&m, 300.0, 150.0);
    assert!((0..2).all(|i| (held[i] - now[i]).abs() < 1.1), "{held:?} {now:?}");
    m.dragged(99999.0, 99999.0);
    let corner = photo_at(&m, 0.0, 0.0);
    assert!(corner.iter().all(|v| v.abs() < 1.1), "{corner:?}");
}

#[test]
fn the_crop_corner_follows_the_hand() {
    let mut m = model();
    m.toggle_crop();
    let [left, top, width, height] = m.crop_frame().unwrap();
    // Free shape, then pull the bottom right corner in.
    m.set_ratio(0);
    m.pressed(left + width, top + height);
    assert_eq!(m.pointer_shape(), Pointer::Falling);
    m.dragged(left + width - 300.0, top + height - 100.0);
    m.let_go();
    let frame = m.crop_frame().unwrap();
    for (got, want) in frame.iter().zip([left, top, width - 300.0, height - 100.0]) {
        assert!((got - want).abs() < 1.0, "{frame:?}");
    }
    press(&mut m, "Enter");
    assert_eq!(m.tool, Tool::None);
    assert!(m.settings().crop.is_some());
    m.undo();
    assert_eq!(m.settings().crop, None);
}

#[test]
fn escape_takes_back_the_crop_but_no_other_work() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    m.toggle_crop();
    m.set_ratio(2);
    m.row_type(Row::Angle.id(), "3");
    assert!(m.settings().crop.is_some_and(|c| c.angle == 3.0));
    press(&mut m, "Cmd+]");
    m.row_type(row(Slider::Contrast), "10");
    press(&mut m, "Escape");
    assert_eq!(m.settings(), Settings { exposure: 1.0, contrast: 10.0, ..Default::default() });
}

#[test]
fn a_square_crop_stays_square_when_resized() {
    let mut m = model();
    m.toggle_crop();
    m.set_ratio(2);
    let [left, top, ..] = m.crop_frame().unwrap();
    m.pressed(left, top);
    m.dragged(left + 200.0, top + 20.0);
    let [_, _, width, height] = m.crop_frame().unwrap();
    assert!((width - height).abs() < 0.5, "{width} {height}");
}

#[test]
fn turning_a_photo_swaps_its_shape() {
    let mut m = model();
    press(&mut m, "Cmd+]");
    let canvas = m.placement().unwrap().canvas;
    assert_eq!((canvas.width, canvas.height), (4000.0, 6000.0));
    press(&mut m, "Cmd+[");
    assert_eq!(m.settings(), Settings::default());
}

#[test]
fn the_picker_reports_the_photo_pixel_that_was_clicked() {
    let mut m = model();
    m.bars = false;
    press(&mut m, "W");
    // Without its margin, the photo fills the area at a quarter of its size.
    m.pressed(750.0, 250.0);
    let [Action::PickNeutral([x, y])] = m.actions[..] else { panic!("{:?}", m.actions) };
    assert!((x - 3000.0).abs() < 1.0 && (y - 1000.0).abs() < 1.0, "{x} {y}");
    assert_eq!(m.tool, Tool::None);
}

#[test]
fn stepping_stops_at_the_ends() {
    let mut m = model();
    press(&mut m, "Left");
    assert!(m.actions.is_empty());
    press(&mut m, "Right");
    assert_eq!(m.actions, [Action::Show(1)]);
}

#[test]
fn resting_on_a_preset_shows_it_without_changing_anything() {
    let mut m = model();
    let preset = m.presets.entries()[0].id();
    m.hover_preset(&preset);
    assert!(m.shown() != m.settings() && m.settings() == Settings::default());
    assert!(press(&mut m, "Escape"));
    assert_eq!(m.shown(), m.settings());
    assert!(m.actions.is_empty() && !m.is_edited(m.photos[0]));
}

#[test]
fn a_preset_can_be_made_stronger_until_something_else_changes() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    let preset = Preset::new("Test", Patch::copy(&changed(|s| s.contrast = 40.0), &[Group::Light]));
    // Only what the preset holds, so exposure is part of it here.
    m.presets = library(&preset);
    m.apply_preset("Mine/Test");
    assert_eq!((m.settings().contrast, m.settings().exposure), (40.0, 0.0));
    m.row_type(Row::PresetAmount.id(), "50");
    assert_eq!((m.settings().contrast, m.settings().exposure), (20.0, 0.5));
    // The amount is part of applying the preset, not a step of its own.
    m.undo();
    assert_eq!((m.settings().contrast, m.settings().exposure), (0.0, 1.0));
    m.redo();
    assert!(m.applied().is_some());
    m.row_type(row(Slider::Shadows), "10");
    assert!(m.applied().is_none());
}

fn changed(f: impl FnOnce(&mut Settings)) -> Settings {
    let mut settings = Settings::default();
    f(&mut settings);
    settings
}

/// A library with one preset of the user's own.
fn library(preset: &Preset) -> PresetLibrary {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("pm-presets-{call}-{}", std::process::id()));
    let mut library = PresetLibrary::open(&folder);
    library.save("Mine", preset).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    library
}

#[test]
fn several_photos_change_together_and_undo_together() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "0.5");
    m.copy(&[Group::Light]);
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    m.library.writes.clear();
    press(&mut m, "Cmd+Shift+V");
    assert!((0..5).all(|i| of(&m, i).exposure == 0.5));
    assert_eq!(saves(&m), ["b.cr3", "c.cr3", "d.cr3", "e.cr3"]);
    // One press takes it all back, and another brings it all back.
    press(&mut m, "Cmd+Z");
    assert_eq!(edited(&m), [0], "the first photo already had it");
    press(&mut m, "Cmd+Shift+Z");
    assert_eq!(edited(&m), [0, 1, 2, 3, 4]);
    // Whatever was done last goes first, and is shown.
    go(&mut m, 2);
    m.row_type(row(Slider::Shadows), "10");
    m.selection = [0].into();
    go(&mut m, 0);
    m.undo();
    let said = |m: &Model, what: &str| {
        let says = |a: &Action| matches!(a, Action::Say { text, .. } if text.contains(what));
        assert!(m.actions.iter().any(says), "{:?}", m.actions);
    };
    said(&m, "Undone: Shadows, c.cr3");
    follow(&mut m);
    assert_eq!((m.index, of(&m, 2).shadows, of(&m, 2).exposure), (2, 0.0, 0.5));
    // From the message the change to all of them can go first. Later work on
    // one of them is left alone.
    m.redo();
    m.actions.clear();
    m.undo_batch(m.batches);
    assert_eq!(edited(&m), [0, 2]);
    said(&m, "Undone: Paste settings, 3 photos. 1 kept, as it was edited since");
    m.undo_batch(m.batches);
    said(&m, "undone already");
}

#[test]
fn undo_goes_back_to_the_photo_that_was_marked() {
    let mut m = model();
    m.show_screen(Screen::Loupe);
    press(&mut m, "Shift+X");
    follow(&mut m);
    assert_eq!(m.index, 1);
    press(&mut m, "Cmd+Z");
    follow(&mut m);
    assert_eq!((m.index, m.library.photo(m.photos[0]).unwrap().flag), (0, Flag::None));
    // Also if a filter had taken it away.
    m.show_screen(Screen::Grid);
    m.change_filter(|f| f.flags = [Flag::None].into());
    go(&mut m, 2);
    press(&mut m, "X");
    follow(&mut m);
    assert_eq!((m.photos.len(), m.name_of(m.current().unwrap())), (4, "d.cr3".into()));
    press(&mut m, "Cmd+Z");
    follow(&mut m);
    assert_eq!((m.photos.len(), m.name_of(m.current().unwrap())), (5, "c.cr3".into()));
}

#[test]
fn a_change_to_many_photos_is_finished_before_anything_else() {
    let mut library = Library::default();
    for i in 0..100 {
        let mut new = arrival(0);
        new.path = format!("/photos/{i:03}.cr3").into();
        new.facts.content = ContentId([i; 16]);
        library.add_file(&new, 1);
    }
    let mut m = empty(library);
    m.area = (1500.0, 1000.0);
    m.browse_source(Source::All, None);
    m.show(0);
    m.row_type(row(Slider::Exposure), "0.5");
    m.copy(&[Group::Light]);
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    press(&mut m, "Cmd+Shift+V");
    assert!(edited(&m).len() < 100, "a hundred at once would keep the window waiting");
    // Taking it back half way takes back all of it, and leaves nothing waiting.
    press(&mut m, "Cmd+Z");
    assert_eq!(edited(&m), [0]);
    assert!(!m.work_through(100));
    assert_eq!(edited(&m), [0]);
}

#[test]
fn auto_sync_passes_on_only_what_moved() {
    let mut m = model();
    go(&mut m, 1);
    m.row_type(row(Slider::Shadows), "30");
    go(&mut m, 0);
    m.selection = [0, 1].into();
    press(&mut m, "Cmd+Alt+Shift+A");
    m.row_grab(row(Slider::Contrast));
    m.row_drag(0.1);
    assert_eq!(of(&m, 1).contrast, 0.0, "only once the slider is let go");
    m.let_go();
    let other = of(&m, 1);
    assert_eq!((other.contrast, other.shadows), (20.0, 30.0));
    press(&mut m, "Cmd+Z");
    assert!((0..2).all(|i| of(&m, i).contrast == 0.0));
    press(&mut m, "Cmd+Shift+Z");
    press(&mut m, "Cmd+Alt+Shift+A");
    m.row_type(row(Slider::Contrast), "0");
    assert_eq!(of(&m, 1).contrast, 20.0);
}

#[test]
fn clicks_in_the_library_select_like_everywhere_else() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    let layout = m.grid_rows();
    let click = |m: &mut Model, index: usize, held: Held| {
        m.hold(held);
        let [x, y, w, h] = layout.rect(index);
        m.clicked(x + w / 2.0, y + h / 2.0);
        for action in std::mem::take(&mut m.actions) {
            if let Action::Show(index) = action {
                m.show(index);
            }
        }
        m.actions.clear();
        m.selection.iter().copied().collect::<Vec<_>>()
    };
    let (shift, command) =
        (Held { shift: true, ..Held::default() }, Held { command: true, ..Held::default() });
    assert_eq!(click(&mut m, 1, Held::default()), [1]);
    assert_eq!(click(&mut m, 3, shift), [1, 2, 3]);
    assert_eq!(click(&mut m, 2, command), [1, 3]);
    assert_eq!(click(&mut m, 1, command), [3]);
    assert_eq!(m.index, 3);
    assert_eq!(click(&mut m, 3, command), [3], "one photo always stays selected");
    assert_eq!(click(&mut m, 0, command), [0, 3]);
    assert_eq!(m.index, 3, "adding one does not leave the photo that is current");
    assert_eq!(click(&mut m, 0, Held::default()), [0, 3], "a click inside keeps the rest");
    assert_eq!(m.index, 0);
    assert_eq!(click(&mut m, 2, Held::default()), [2], "one outside leaves only that");
}

#[test]
fn the_keyboard_reaches_every_part_of_the_grid() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.actions.clear();
    press(&mut m, "End");
    follow(&mut m);
    assert_eq!((m.index, m.selection.len()), (4, 1));
    press(&mut m, "PageUp");
    follow(&mut m);
    assert_eq!(m.index, 0);
    m.hold(Held { shift: true, ..Held::default() });
    press(&mut m, "PageDown");
    follow(&mut m);
    // The photo it started from stays the one that others are matched to.
    assert_eq!((m.index, m.selection.len()), (0, 5), "Shift selects everything on the way");
    press(&mut m, "Left");
    assert_eq!((m.index, m.selection.clone()), (0, [0, 1, 2, 3].into()), "and lets go again");
    m.hold(Held::default());
    m.selection = [2].into();
    go(&mut m, 2);
    m.hold(Held { shift: true, ..Held::default() });
    let mut seen = Vec::new();
    for keys in ["Left", "Left", "Right", "Right", "Right"] {
        press(&mut m, keys);
        seen.push(m.selection.iter().copied().collect::<Vec<_>>());
    }
    assert_eq!(seen, [vec![1, 2], vec![0, 1, 2], vec![1, 2], vec![2], vec![2, 3]]);
    assert_eq!(m.index, 2);
}

#[test]
fn arrows_move_among_the_selected_photos() {
    let mut m = model();
    m.selection = [0, 2, 4].into();
    press(&mut m, "Right");
    assert_eq!(m.actions.pop(), Some(Action::Show(2)));
    go(&mut m, 2);
    assert_eq!(m.selection.len(), 3, "moving within the selection keeps it");
    press(&mut m, "Right");
    assert_eq!(m.actions.pop(), Some(Action::Show(4)));
    go(&mut m, 1);
    assert_eq!(m.selection, [1].into());
}

#[test]
fn snapshots_can_be_made_used_and_brought_back() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    press(&mut m, "Cmd+N");
    m.reset();
    press(&mut m, "Cmd+N");
    let names: Vec<_> = m.snapshots().iter().map(|s| s.name.clone()).collect();
    assert_eq!(names, ["Snapshot 1", "Snapshot 2"]);
    m.use_snapshot(0);
    assert_eq!(m.settings().exposure, 1.0);
    m.rename_snapshot(0, " Bright ");
    m.actions.clear();
    m.remove_snapshot(0);
    let offer = m.actions.iter().find_map(|a| match a {
        Action::Say { offer: Some(Offer::PutBackSnapshot(id, at, s)), .. } => {
            Some((*id, *at, s.clone()))
        }
        _ => None,
    });
    let (id, at, snapshot) = offer.unwrap();
    m.put_back_snapshot(id, at, *snapshot);
    assert_eq!(m.snapshots()[0].name, "Bright");
}

#[test]
fn before_keeps_the_crop_but_not_the_colours() {
    let mut m = model();
    m.toggle_crop();
    m.set_ratio(2);
    m.toggle_crop();
    m.row_type(row(Slider::Exposure), "1");
    press(&mut m, "\\");
    assert_eq!(m.shown().exposure, 0.0);
    assert_eq!(m.shown().crop, m.settings().crop);
    press(&mut m, "\\");
    assert_eq!(m.shown().exposure, 1.0);
    press(&mut m, "Y");
    assert!(m.is_split() && m.pane()[0] < 750.0);
    assert_eq!(m.shown().exposure, 1.0, "the right side is the photo as it is now");
}

#[test]
fn both_sides_of_a_comparison_can_be_clicked() {
    let mut m = model();
    press(&mut m, "Y");
    press(&mut m, "W");
    // The same place in either picture is the same place in the photo.
    m.pressed(300.0, 500.0);
    press(&mut m, "W");
    m.pressed(300.0 + m.pane_left(), 500.0);
    let picked: Vec<_> = m.actions.iter().filter(|a| matches!(a, Action::PickNeutral(_))).collect();
    assert_eq!(picked.len(), 2);
    assert_eq!(picked[0], picked[1]);
}

#[test]
fn a_reference_photo_stays_while_moving_on() {
    let mut m = model();
    press(&mut m, "Shift+R");
    go(&mut m, 2);
    assert_eq!(m.compare, Compare::Reference(m.photos[0]));
    press(&mut m, "Shift+R");
    assert_eq!(m.compare, Compare::Nothing);
}

#[test]
fn a_new_preset_holds_what_was_ticked() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    m.row_type(row(Slider::GrainAmount), "20");
    press(&mut m, "Cmd+Shift+N");
    // Whatever was changed is ticked to begin with.
    assert_eq!(m.chosen_groups, [Group::Light, Group::Grain]);
    m.toggle_chosen(Group::ALL.iter().position(|g| *g == Group::Light).unwrap());
    m.actions.clear();
    m.confirm_groups("", "Mine");
    assert!(m.dialog.is_some(), "a name is needed");
    m.actions.clear();
    m.confirm_groups("Grainy", "Mine");
    let [Action::SavePreset { group, preset }] = &m.actions[..] else { panic!("{:?}", m.actions) };
    assert_eq!((group.as_str(), preset.name.as_str()), ("Mine", "Grainy"));
    assert_eq!(preset.settings.groups(), [Group::Grain]);
    assert!(m.dialog.is_none());
}

#[test]
fn a_preset_can_be_made_from_photos_at_different_isos() {
    let mut m = model();
    for index in [0, 2] {
        go(&mut m, index);
        m.row_type(row(Slider::NoiseLuminance), if index == 0 { "0" } else { "40" });
    }
    m.selection = [0, 2].into();
    press(&mut m, "Cmd+Shift+N");
    assert_eq!(m.iso_steps(), [(100, m.photos[0]), (400, m.photos[2])]);
    m.chosen_groups = vec![Group::Noise];
    m.adapt_to_iso = true;
    m.actions.clear();
    m.confirm_groups("Adaptive", "");
    let [Action::SavePreset { preset, .. }] = &m.actions[..] else { panic!("{:?}", m.actions) };
    let at = |iso| preset.apply(&Settings::default(), 1.0, Some(iso)).noise_luminance;
    assert!(at(100) == 0.0 && at(400) == 40.0 && (1.0..39.0).contains(&at(200)));
}

#[test]
fn new_photos_start_with_the_preset_for_their_camera() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    go(&mut m, 1);
    let preset =
        Preset::new("Test", Patch::copy(&changed(|s| s.vibrance = 15.0), &[Group::Presence]));
    let mut presets = library(&preset);
    let _ = presets.set_default("Canon EOS M50 Mark II", Some("Mine/Test"));
    m.presets = presets;
    m.refresh_starts();
    assert_eq!(m.settings().vibrance, 15.0);
    assert!(!m.is_edited(m.photos[1]), "it is how the photo starts, not an edit");
    assert_eq!(of(&m, 0).vibrance, 0.0, "edited photos stay as they are");
    go(&mut m, 2);
    assert_eq!(m.settings().vibrance, 15.0);
    m.row_type(row(Slider::Exposure), "1");
    m.reset();
    assert_eq!(m.settings().vibrance, 15.0);
}

#[test]
fn sections_say_when_they_have_changed_and_can_be_reset() {
    let mut m = model();
    m.row_type(row(Slider::GrainAmount), "20");
    m.row_type(row(Slider::Exposure), "1");
    let changed = m.changed_settings(&m.settings());
    let touched: Vec<_> = Section::ALL.into_iter().filter(|s| s.touches(&changed)).collect();
    assert_eq!(touched, [Section::Light, Section::Effects]);
    let light = Section::ALL.iter().position(|s| *s == Section::Light).unwrap();
    m.reset_section(light);
    assert_eq!(m.settings(), super::tests::changed(|s| s.grain_amount = 20.0));
}

#[test]
fn every_slider_is_in_exactly_one_place() {
    let mut m = model();
    m.edit("Test", "", |s| {
        s.point_colours.push(PointColour::default());
        s.profile = Some(pm_edit::Profile { name: "Vivid".into(), amount: 100.0 });
    });
    let mut found: Vec<Row> = Vec::new();
    for grey in [false, true] {
        m.is_grey = grey;
        for (i, section) in Section::ALL.into_iter().enumerate() {
            for tab in 0..m.contents(section).tabs.len().max(1) {
                m.set_tab(i, tab);
                let rows = m.contents(section).rows;
                found.extend(
                    rows.iter().filter(|r| !found.contains(r)).copied().collect::<Vec<_>>(),
                );
            }
        }
    }
    for slider in Slider::ALL {
        assert!(found.contains(&Row::Slider(*slider)), "{slider:?} is nowhere to be found");
    }
}

#[test]
fn the_palette_finds_commands_sliders_and_presets() {
    let mut m = model();
    press(&mut m, "Cmd+Shift+P");
    // Nothing is chosen for anyone who has not said what they want.
    press(&mut m, "Enter");
    assert_eq!((m.dialog.clone(), m.palette.at), (Some(Dialog::Palette), None));
    press(&mut m, "Down");
    assert_eq!(m.palette.at, Some(0));
    press(&mut m, "Up");
    assert_eq!(m.palette.at, Some(m.palette.found.len() - 1));
    m.palette_search("sharpen mask");
    assert_eq!(m.palette.found[0].label, "Sharpen masking");
    assert!(press(&mut m, "Enter"));
    assert!(m.dialog.is_none() && m.open_sections.contains(&Section::Detail));
    assert!(press(&mut m, "Up"));
    assert_eq!(m.settings().sharpen_masking, 1.0);

    press(&mut m, "Cmd+Shift+P");
    m.palette_search("grid");
    m.palette_choose(0);
    assert_eq!(m.screen, Screen::Grid);
    let preset = m.presets.entries()[0].preset.name.clone();
    press(&mut m, "Cmd+Shift+P");
    m.palette_search(&preset);
    m.palette_choose(0);
    assert!(m.is_edited(m.photos[0]));

    // Whatever was typed can be looked for among the photos, after everything else.
    press(&mut m, "Cmd+Shift+P");
    m.palette_search("grid");
    assert_eq!(m.palette.found.last().unwrap().label, "Find photos with “grid”");
    assert_ne!(m.palette.found[0].kind, crate::model::dialogs::ItemKind::Photos);
    m.palette_search(" kea ");
    assert!(press(&mut m, "Enter"), "nothing else is called that");
    assert_eq!((m.screen, m.query.filter.text.as_str()), (Screen::Grid, "kea"));
    assert!(m.filter_bar && m.filter_on, "it can be seen and changed");
}

#[test]
fn a_shortcut_can_be_changed_but_not_stolen_by_accident() {
    let mut m = model();
    press(&mut m, "Cmd+/");
    m.shortcut_wait(Command::AutoTone);
    assert!(press(&mut m, "R"));
    assert_eq!(m.keymap.find(&Shortcut::parse("R").unwrap(), Place::Develop), Some(Command::Crop));
    assert!(m.shortcuts.message.contains("already used"));
    assert!(press(&mut m, "R"));
    assert_eq!(
        m.keymap.find(&Shortcut::parse("R").unwrap(), Place::Develop),
        Some(Command::AutoTone)
    );
    assert!(m.actions.contains(&Action::ShortcutsChanged));
    press(&mut m, "Escape");
    m.actions.clear();
    press(&mut m, "R");
    assert!(matches!(&m.actions[..], [Action::Run(run)] if run.name == "Auto tone"));
}

#[test]
fn nothing_happens_behind_a_dialog() {
    let mut m = model();
    press(&mut m, "Cmd+Shift+C");
    assert!(!press(&mut m, "R") && !press(&mut m, "Right"));
    assert!(m.actions.is_empty() && m.tool == Tool::None);
    assert!(press(&mut m, "Escape") && m.dialog.is_none());
}

#[test]
fn upright_lines_end_up_where_they_were_drawn() {
    let mut m = model();
    press(&mut m, "Shift+T");
    m.warp = Some(Warp::new(&Settings::untouched(), (6000, 4000), None, None));
    m.pressed(300.0, 200.0);
    m.dragged(320.0, 800.0);
    m.let_go();
    let lines = m.guide_lines();
    assert_eq!(lines.len(), 1);
    for (got, want) in lines[0].iter().zip([300.0, 200.0, 320.0, 800.0]) {
        assert!((got - want).abs() < 1.0, "{lines:?}");
    }
    assert_eq!(m.settings().upright.mode, UprightMode::Guided);
    assert!(m.actions.contains(&Action::Measure("Upright lines")));
    // A click without dragging is not a line.
    m.pressed(500.0, 500.0);
    m.let_go();
    assert_eq!(m.guide_lines().len(), 1);
    // The lines stay on the same things when the photo is turned.
    press(&mut m, "Cmd+]");
    let turned = m.guide_lines()[0];
    assert!(turned[1] != turned[3] || turned[0] != turned[2]);
    m.clear_guides();
    assert_eq!(m.settings().upright.mode, UprightMode::Off);
}

#[test]
fn a_straight_channel_curve_stores_nothing() {
    let mut m = model();
    m.set_tab(Section::ALL.iter().position(|s| *s == Section::Curve).unwrap(), 1);
    m.curve_press(0.5, 0.5);
    m.curve_drag(0.5, 0.6);
    m.let_go();
    assert!(m.settings().curve.is_empty());
    assert_eq!(m.settings().curve_red[1], CurvePoint { x: 0.5, y: 0.6 });
    m.curve_remove(0.5, 0.6);
    assert!(m.settings().curve_red.is_empty());
}

#[test]
fn the_colour_wheel_sets_hue_and_strength_as_one_step() {
    let mut m = model();
    let grading = Section::ALL.iter().position(|s| *s == Section::Grading).unwrap();
    m.set_tab(grading, 2);
    m.wheel_press(0.0, 0.0);
    // Straight up is a quarter turn from red.
    m.wheel_drag(0.0, -0.5);
    m.let_go();
    assert_eq!(m.settings().grade_highlights[..2], [90.0, 50.0]);
    let [x, y] = m.wheel_handle();
    assert!(x.abs() < 1e-3 && (y + 0.5).abs() < 1e-3);
    m.undo();
    assert_eq!(m.settings(), Settings::default());
}

#[test]
fn holding_alt_shows_only_what_the_slider_affects() {
    let mut m = model();
    m.row_grab(row(Slider::Blacks));
    assert_eq!(m.warnings().only, None);
    m.hold(Held { alt: true, ..Held::default() });
    assert_eq!(m.warnings().only, Some(pm_engine::Clipping::Shadows));
    m.row_grab(row(Slider::SharpenMasking));
    assert!(m.warnings().only.is_none() && m.shows_sharpening());
    m.let_go();
    assert!(!m.shows_sharpening());
}

#[test]
fn ratings_flags_and_labels_come_from_single_keys() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    for key in ["3", "P", "8"] {
        assert!(press(&mut m, key), "{key}");
    }
    let photo = m.library.photo(m.photos[0]).unwrap();
    assert_eq!((photo.rating, photo.flag, photo.label), (3, Flag::Picked, Label::Green));
    assert_eq!(m.index, 0, "it stays where it is");
    // With Shift it goes on to the next one.
    press(&mut m, "Shift+X");
    follow(&mut m);
    assert_eq!(m.index, 1);
    assert_eq!(m.library.photo(m.photos[0]).unwrap().flag, Flag::Rejected);
    // Several at once, and back as one step.
    press(&mut m, "Cmd+A");
    press(&mut m, "5");
    let stars = |m: &Model| {
        m.photos.iter().map(|p| m.library.photo(*p).unwrap().rating).collect::<Vec<_>>()
    };
    assert_eq!(stars(&m), [5; 5]);
    press(&mut m, "Cmd+Z");
    assert_eq!(stars(&m), [3, 0, 0, 0, 0]);
    press(&mut m, "Cmd+Shift+Z");
    assert_eq!(stars(&m), [5; 5]);
}

#[test]
fn undo_takes_back_edits_and_notes_in_the_order_they_were_made() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    m.rate(4, false);
    m.row_type(row(Slider::Contrast), "10");
    press(&mut m, "Cmd+Z");
    assert_eq!((m.settings().contrast, m.settings().exposure), (0.0, 1.0));
    let stars = |m: &Model| m.library.photo(m.photos[0]).unwrap().rating;
    assert_eq!(stars(&m), 4);
    press(&mut m, "Cmd+Z");
    assert_eq!((stars(&m), m.settings().exposure), (0, 1.0));
    press(&mut m, "Cmd+Z");
    assert_eq!(m.settings().exposure, 0.0);
    (0..3).for_each(|_| _ = press(&mut m, "Cmd+Shift+Z"));
    assert_eq!((stars(&m), m.settings().contrast), (4, 10.0));
}

#[test]
fn going_through_photos_with_a_filter_on_does_not_skip_any() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.change_filter(|f| f.flags = [Flag::None].into());
    follow(&mut m);
    // Each flagged photo leaves the list, and the next takes its place.
    let mut seen = String::new();
    for _ in 0..5 {
        seen += &m.name_of(m.current().unwrap())[..1];
        press(&mut m, "Shift+P");
        follow(&mut m);
    }
    assert_eq!(seen, "abcde");
    assert!(m.photos.is_empty());
    // Escape is pressed for all kinds of reasons, so it leaves the filter alone.
    assert!(!press(&mut m, "Escape"));
    assert!(m.photos.is_empty());
    m.change_filter(|f| *f = Filter::default());
    follow(&mut m);
    assert_eq!(listed(&m), "a b c d e");
}

#[test]
fn collections_hold_the_photos_they_are_given() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.selection = [1, 3].into();
    go(&mut m, 1);
    press(&mut m, "Cmd+N");
    assert!(matches!(m.dialog, Some(Dialog::Collection { id: None, is_set: false })));
    m.collect_selected = true;
    m.save_collection(None, "  Best  ", Kind::Manual(Default::default()));
    let id = m.library.collections().find(|c| c.name == "Best").unwrap().id;
    m.browse_source(Source::Collection(id), None);
    follow(&mut m);
    assert_eq!(listed(&m), "b d");
    // Delete takes a photo out of the collection, not out of the library.
    press(&mut m, "Backspace");
    follow(&mut m);
    assert_eq!(m.photos.len(), 1);
    assert_eq!(m.library.live().count(), 5);
    press(&mut m, "Cmd+Z");
    follow(&mut m);
    assert_eq!(listed(&m), "b d");
}

#[test]
fn removed_photos_come_back_with_undo() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.selection = [0, 1].into();
    press(&mut m, "Backspace");
    follow(&mut m);
    assert_eq!(listed(&m), "c d e");
    press(&mut m, "Cmd+Z");
    follow(&mut m);
    assert_eq!(listed(&m), "a b c d e");
}

#[test]
fn stacks_close_open_and_come_apart() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.selection = [1, 2, 3].into();
    go(&mut m, 1);
    press(&mut m, "Cmd+G");
    follow(&mut m);
    let open = m.photos.len();
    press(&mut m, "S");
    follow(&mut m);
    let closed = m.photos.len();
    assert_eq!((open.min(closed), open.max(closed)), (3, 5));
    if closed == 3 {
        press(&mut m, "S");
        follow(&mut m);
    }
    assert_eq!(listed(&m), "a b c d e");
    press(&mut m, "Cmd+Shift+G");
    follow(&mut m);
    assert!(m.stacks.is_empty());
}

#[test]
fn a_virtual_copy_is_edited_by_itself() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    press(&mut m, "Cmd+'");
    follow(&mut m);
    assert_eq!(m.photos.len(), 6);
    let copy = m.photos.iter().find(|p| m.library.photo(**p).unwrap().copy == 1).copied().unwrap();
    assert_eq!(m.current(), Some(copy), "the copy is shown at once");
    assert_eq!(m.settings().exposure, 1.0, "it starts as the photo is now");
    m.row_type(row(Slider::Exposure), "2");
    assert_eq!(of(&m, 0).exposure, 1.0);
    assert!(m.name_of(copy).contains("Copy 1"));
}

#[test]
fn comparing_keeps_the_best_so_far() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    press(&mut m, "C");
    follow(&mut m);
    let best = |m: &Model| match m.compare {
        Compare::Reference(id) => m.photos.iter().position(|p| *p == id).unwrap(),
        _ => panic!("nothing to compare with"),
    };
    assert_eq!((best(&m), m.index), (0, 1));
    press(&mut m, "Right");
    follow(&mut m);
    assert_eq!((best(&m), m.index), (0, 2));
    // Up makes it the best, and brings the next one.
    press(&mut m, "Up");
    follow(&mut m);
    assert_eq!((best(&m), m.index), (2, 3));
    press(&mut m, "Left");
    follow(&mut m);
    assert_eq!(m.index, 1, "the best one is not compared with itself");
    press(&mut m, "Down");
    follow(&mut m);
    assert_eq!((best(&m), m.index), (1, 2));
    press(&mut m, "Escape");
    assert_eq!((m.screen, m.compare), (Screen::Grid, Compare::Nothing));
}

#[test]
fn surveyed_photos_fill_the_screen_without_touching() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.selection = [0, 1, 2, 3, 4].into();
    press(&mut m, "N");
    let rects = m.survey_rects();
    assert_eq!(rects.len(), 5);
    for (i, a) in &rects {
        assert!(a[0] >= 0.0 && a[1] >= 0.0 && a[0] + a[2] <= 1500.0 && a[1] + a[3] <= 1000.0);
        for (j, b) in rects.iter().filter(|(j, _)| j > i) {
            let apart = a[0] + a[2] <= b[0]
                || b[0] + b[2] <= a[0]
                || a[1] + a[3] <= b[1]
                || b[1] + b[3] <= a[1];
            assert!(apart, "{i} and {j} overlap");
        }
    }
    assert!(rects[0].1[2] > 400.0, "they could be larger: {rects:?}");
}

#[test]
fn words_go_to_the_photos_they_were_typed_for() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.selection = [0, 1].into();
    m.write_draft(Field::Title, "Sun");
    m.write_draft(Field::Title, "Sunset");
    // Clicking on another photo is what usually ends typing.
    m.selection = [4].into();
    go(&mut m, 4);
    m.finish_draft();
    let title = |i: usize| m.library.photo(m.photos[i]).unwrap().words.title.to_string();
    assert_eq!([title(0), title(1), title(4)], ["Sunset", "Sunset", ""]);
    press(&mut m, "Cmd+Z");
    assert_eq!(m.library.photo(m.photos[0]).unwrap().words.title.as_ref(), "", "one step for both");
}

#[test]
fn keywords_can_belong_to_each_other() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.selection = [0, 1].into();
    m.add_keywords("Kea > Birds, Christmas");
    m.selection = [1].into();
    go(&mut m, 1);
    m.add_keywords("Beach");
    m.selection = [0, 1].into();
    let tags = m.tags();
    let found = |name: &str| tags.iter().find(|t| t.name.contains(name)).map(|t| t.all);
    assert_eq!(found("Christmas"), Some(true));
    let birds = m.library.keywords().find(|k| k.name == "Birds").unwrap().id;
    let kea = m.library.keywords().find(|k| k.name == "Kea").unwrap();
    assert_eq!(kea.parent, Some(birds));
    assert_eq!(found("Beach"), Some(false), "only one of the two has it");
    m.change_filter(|f| f.text = "beach".into());
    follow(&mut m);
    assert_eq!(listed(&m), "b");
}

#[test]
fn quick_develop_nudges_every_selected_photo_from_where_it_is() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    m.show_screen(Screen::Grid);
    m.selection = [0, 1].into();
    let exposure = QUICK_DEVELOP.iter().position(|(name, ..)| *name == "Exposure").unwrap();
    m.quick_develop(exposure, 1);
    let step = of(&m, 1).exposure;
    assert!(step > 0.0);
    assert!((of(&m, 0).exposure - 1.0 - step).abs() < 1e-5);
    press(&mut m, "Cmd+Z");
    assert_eq!((of(&m, 0).exposure, of(&m, 1).exposure), (1.0, 0.0));
}

#[test]
fn new_photos_get_what_the_import_was_asked_to_give_them() {
    let mut m = model();
    let preset =
        Preset::new("Test", Patch::copy(&changed(|s| s.vibrance = 15.0), &[Group::Presence]));
    m.presets = library(&preset);
    let plan = ImportPlan {
        id: 9,
        handling: Handling::Add,
        preset: Some("Mine/Test".into()),
        keywords: "Holiday".into(),
        copyright: "© 2026".into(),
        ..ImportPlan::default()
    };
    let new = m.arrived(&[arrival(5), arrival(0)], &plan);
    assert_eq!(new.len(), 1, "the other one was there already");
    follow(&mut m);
    assert_eq!(listed(&m), "a b c d e f");
    assert_eq!(m.settings_for(new[0]).unwrap().vibrance, 15.0);
    let photo = m.library.photo(new[0]).unwrap();
    assert_eq!((photo.words.copyright.as_ref(), photo.keywords.len()), ("© 2026", 1));
    assert_eq!(m.library.photo(m.photos[0]).unwrap().keywords.len(), 0);
}

#[test]
fn only_ticked_photos_are_imported() {
    let mut m = model();
    m.look_in("/card".into());
    assert_eq!(m.screen, Screen::Import);
    let found = |name: &str, known| Candidate {
        path: format!("/card/{name}.cr3").into(),
        known,
        shape: 1.5,
    };
    m.import_found(vec![found("x", false), found("a", true), found("y", false)], 2, 0);
    assert_eq!(m.import.ticked, [0, 2].into(), "what is there already is not ticked");
    m.import.plan.handling = Handling::Copy;
    m.actions.clear();
    press(&mut m, "Enter");
    assert_eq!(m.actions, [Action::PlaceForImport], "there is nowhere to copy them to");
    m.import.plan.into = "/photos".into();
    m.actions.clear();
    press(&mut m, "Enter");
    let plan = m.actions.iter().find_map(|a| match a {
        Action::StartImport(plan) => Some(plan),
        _ => None,
    });
    let plan = plan.unwrap();
    assert_eq!(plan.files, ["/card/x.cr3", "/card/y.cr3"].map(PathBuf::from));
    assert!(plan.skip_known);
    assert_eq!(m.screen, Screen::Grid);
}

#[test]
fn photos_to_import_can_be_looked_at_and_ticked_with_the_keyboard() {
    let mut m = model();
    m.look_in("/card".into());
    let found =
        |i: usize| Candidate { path: format!("/card/{i}.cr3").into(), known: i == 3, shape: 1.5 };
    m.import_found((0..40).map(found).collect(), 0, 0);
    press(&mut m, "Right");
    assert_eq!(m.import.at, Some(0), "the first key shows where it starts from");
    press(&mut m, "Right");
    press(&mut m, "X");
    assert!(m.import.at == Some(1) && !m.import.ticked.contains(&1));
    press(&mut m, "Shift+P");
    assert!(m.import.at == Some(2) && m.import.ticked.contains(&1), "goes on with Shift");
    press(&mut m, "Down");
    assert!(m.import.at > Some(3), "{:?}", m.import.at);
    press(&mut m, "End");
    let rows = m.grid_rows();
    let (top, bottom) = rows.row_span(39);
    assert!(m.import.scroll <= top && bottom <= m.import.scroll + m.area.1 + 1.0);

    // By itself, and back again.
    press(&mut m, "Home");
    press(&mut m, "Space");
    assert_eq!(m.import.alone(), Some(0));
    for _ in 0..3 {
        press(&mut m, "Right");
    }
    assert_eq!(m.import.alone(), Some(3));
    assert_eq!(m.place_text(), "4 of 40, 39 ticked, in the library already");
    m.clicked(700.0, 500.0);
    assert!(m.import.ticked.contains(&3), "a click ticks the one on show");
    press(&mut m, "Escape");
    assert!(m.import.alone().is_none() && m.screen == Screen::Import);

    // Two quick clicks leave the tick as it was, and show the photo.
    let [x, y, w, h] = m.grid_rows().rect(2);
    let (x, y) = ((x + w / 2.0) / m.scale, (y + h / 2.0 - m.import.scroll) / m.scale);
    let ticked = m.import.ticked.clone();
    m.clicked(x, y);
    m.clicked(x, y);
    m.double_clicked(x, y);
    assert!(m.import.alone() == Some(2) && m.import.ticked == ticked);
    press(&mut m, "Escape");
    press(&mut m, "Escape");
    assert_eq!(m.screen, Screen::Grid);
}

/// Moves the mouse with its button held, in several steps.
fn drag(model: &mut Model, from: [f32; 2], to: [f32; 2]) {
    model.pressed(from[0], from[1]);
    for i in 1..=10 {
        let t = i as f32 / 10.0;
        let [x, y] = [0, 1].map(|i| from[i] + (to[i] - from[i]) * t);
        model.dragged(x, y);
    }
    model.let_go();
}

/// Tells the model where things are, as the app would once a tool is open.
fn lay_out(model: &mut Model) {
    let settings = model.settings();
    model.warp = Some(Warp::new(&settings, (6000, 4000), None, None));
}

fn on_screen(model: &Model, place: [f32; 2]) -> [f32; 2] {
    model.lay().unwrap().on_screen(place).unwrap()
}

fn near(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).hypot(a[1] - b[1]) < 1.5
}

#[test]
fn painting_makes_a_mask_and_each_stroke_is_a_step() {
    let mut m = model();
    assert!(press(&mut m, "K"));
    lay_out(&mut m);
    assert!(m.is_brushing() && m.masks().is_empty());
    drag(&mut m, [300.0, 500.0], [900.0, 500.0]);
    let strokes = |m: &Model| match &m.masks()[0].parts[0].shape {
        Shape::Brush { strokes } => strokes.clone(),
        other => panic!("{other:?}"),
    };
    let stroke = strokes(&m).remove(0);
    // A straight line only needs its two ends.
    let ends: Vec<_> = stroke.path.dabs().iter().map(|d| on_screen(&m, d.at())).collect();
    assert_eq!(ends.len(), 2, "{ends:?}");
    assert!(near(ends[0], [300.0, 500.0]) && near(ends[1], [900.0, 500.0]), "{ends:?}");
    // It can be seen before it does anything, and not once it does.
    assert!(matches!(m.show_as(), Show::Mask(0, _)));
    m.row_type(Row::Local(LocalSlider::Exposure).id(), "1.5");
    assert_eq!((m.masks()[0].adjust.exposure, m.show_as()), (1.5, Show::Picture));

    // The brush stays ready. Alt turns it into an eraser for a moment.
    m.hold(Held { alt: true, ..Held::default() });
    drag(&mut m, [600.0, 400.0], [600.0, 600.0]);
    m.hold(Held::default());
    assert!(m.masks().len() == 1 && strokes(&m).len() == 2 && strokes(&m)[1].erase);
    for left in [2, 1, 1] {
        assert_eq!(m.masks().first().map_or(0, |_| strokes(&m).len()), left);
        press(&mut m, "Cmd+Z");
    }
    assert!(m.masks().is_empty());
}

#[test]
fn the_brush_stays_the_same_size_on_screen() {
    let mut m = model();
    press(&mut m, "K");
    lay_out(&mut m);
    let size = |m: &Model| m.lay().unwrap().pixels([0.5, 0.5], m.brush_radius()).unwrap();
    let fitted = size(&m);
    press(&mut m, "Z");
    assert_eq!(m.zoom, Some(1.0));
    assert!((size(&m) / fitted - 1.0).abs() < 0.02, "{} {fitted}", size(&m));
    let before = m.brush.size;
    press(&mut m, "]");
    assert!(m.brush.size > before);
    // Alt and scrolling do the same.
    m.hold(Held { alt: true, ..Held::default() });
    m.scrolled(0.0, -200.0, false);
    assert!(m.brush.size < before);
    assert!(m.library.writes.is_empty(), "a brush is not part of the photo");
}

#[test]
fn gradients_are_drawn_and_adjusted_by_their_handles() {
    let mut m = model();
    // Turned, straightened and corrected, they are still under the pointer.
    m.edit("Test", "", |s| {
        s.turn(1);
        s.perspective_vertical = -40.0;
        s.distortion = 20.0;
    });
    press(&mut m, "M");
    lay_out(&mut m);
    m.pressed(700.0, 300.0);
    m.let_go();
    assert!(m.masks().is_empty(), "a click is not a gradient");
    drag(&mut m, [700.0, 300.0], [760.0, 600.0]);
    let ends = |m: &Model| match m.masks()[0].parts[0].shape {
        Shape::Linear { from, to } => [on_screen(m, from), on_screen(m, to)],
        _ => panic!("not a gradient"),
    };
    let [a, b] = ends(&m);
    assert!(near(a, [700.0, 300.0]) && near(b, [760.0, 600.0]), "{a:?} {b:?}");
    drag(&mut m, b, [820.0, 640.0]);
    let [a, b] = ends(&m);
    assert!(near(a, [700.0, 300.0]) && near(b, [820.0, 640.0]), "{a:?} {b:?}");
    let steps = m.open_document().unwrap().history.position();
    assert_eq!(steps, 3, "one for each drag");

    press(&mut m, "Shift+M");
    m.hold(Held { shift: true, ..Held::default() });
    drag(&mut m, [650.0, 500.0], [750.0, 500.0]);
    m.hold(Held::default());
    let Shape::Radial { centre, radius, .. } = m.masks()[1].parts[0].shape else { panic!() };
    assert!(near(on_screen(&m, centre), [650.0, 500.0]));
    assert!((radius[0] - radius[1]).abs() < 1e-6, "Shift makes a circle: {radius:?}");
    // The other one can be selected again on the photo.
    let [a, b] = ends(&m);
    m.pressed((a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0);
    m.let_go();
    assert_eq!(m.mask_tool().unwrap().mask, 0);
}

#[test]
fn an_ellipse_keeps_its_middle_while_it_is_stretched_and_turned() {
    let mut m = model();
    press(&mut m, "Shift+M");
    lay_out(&mut m);
    drag(&mut m, [700.0, 500.0], [900.0, 600.0]);
    let shape = |m: &Model| match m.masks()[0].parts[0].shape {
        Shape::Radial { centre, radius, angle, .. } => (on_screen(m, centre), radius, angle),
        _ => panic!("not an ellipse"),
    };
    let (_, before, _) = shape(&m);
    drag(&mut m, [900.0, 500.0], [1000.0, 500.0]);
    let (middle, radius, angle) = shape(&m);
    assert!(near(middle, [700.0, 500.0]) && angle == 0.0);
    assert!((radius[0] / before[0] - 1.5).abs() < 0.02 && radius[1] == before[1], "{radius:?}");
    // The handle above the top turns it. To the right is a quarter turn.
    let (_, top) = m.grips().into_iter().find(|g| format!("{:?}", g.0) == "Turn").unwrap();
    drag(&mut m, top, [900.0, 500.0]);
    let (middle, _, angle) = shape(&m);
    assert!(near(middle, [700.0, 500.0]) && (angle - 90.0).abs() < 1.0, "{angle}");
}

#[test]
fn shapes_join_a_mask_and_leave_it_again() {
    let mut m = model();
    m.start_shape(ShapeKind::Linear, None);
    lay_out(&mut m);
    drag(&mut m, [300.0, 300.0], [300.0, 600.0]);
    m.start_shape(ShapeKind::Luminance, Some(Combine::Intersect));
    m.pressed(400.0, 400.0);
    let picks = m.actions.iter().any(|a| matches!(a, Action::PickLightness(_)));
    assert!(picks, "{:?}", m.actions);
    m.picked_lightness(95.0);
    m.start_shape(ShapeKind::Radial, Some(Combine::Subtract));
    drag(&mut m, [700.0, 500.0], [800.0, 600.0]);
    let how = |m: &Model| m.masks()[0].parts.iter().map(|p| p.how).collect::<Vec<_>>();
    assert_eq!(how(&m), [Combine::Add, Combine::Intersect, Combine::Subtract]);
    let Shape::Luminance { range, .. } = m.masks()[0].parts[1].shape else { panic!() };
    assert_eq!(range, [83.0, 100.0]);
    // One end of a range cannot pass the other.
    m.choose_part(0, 1);
    m.row_type(Row::RangeHigh.id(), "40");
    assert_eq!(m.row_state(Row::RangeLow).text, "40");

    m.turn_part(0);
    m.turn_part(2);
    assert_eq!(how(&m), [Combine::Add, Combine::Intersect, Combine::Intersect]);
    // Whatever is first can only add.
    m.delete_part(0);
    assert_eq!(how(&m), [Combine::Add, Combine::Intersect]);
    press(&mut m, "Backspace");
    press(&mut m, "Delete");
    assert!(m.masks().is_empty());
    m.undo();
    assert_eq!(how(&m).len(), 1);
    m.duplicate_mask();
    assert_eq!((m.masks()[1].name.as_str(), m.mask_tool().unwrap().mask), ("Mask 1 copy", 1));
}

#[test]
fn escape_and_space_step_back_and_move_while_masking() {
    let mut m = model();
    press(&mut m, "Shift+W");
    lay_out(&mut m);
    press(&mut m, "Shift+Q");
    assert!(press(&mut m, "Escape") && m.mask_tool().is_some_and(|t| t.making.is_none()));
    // The space bar zooms by itself, and moves the photo along with the mouse.
    press(&mut m, "Space");
    m.space_released();
    assert_eq!(m.zoom, Some(1.0));
    press(&mut m, "K");
    let before = on_screen(&m, [0.5, 0.5]);
    press(&mut m, "Space");
    drag(&mut m, [700.0, 500.0], [650.0, 480.0]);
    m.space_released();
    let after = on_screen(&m, [0.5, 0.5]);
    assert!(near(after, [before[0] - 50.0, before[1] - 20.0]), "{before:?} {after:?}");
    assert!(m.masks().is_empty() && m.zoom == Some(1.0));
    press(&mut m, "Escape");
    assert!(press(&mut m, "Escape") && m.tool == Tool::None);
}

#[test]
fn spots_are_made_moved_and_removed() {
    let mut m = model();
    m.bars = false;
    press(&mut m, "Q");
    lay_out(&mut m);
    m.row_type(Row::SpotSize.id(), "8");
    m.pressed(500.0, 400.0);
    m.let_go();
    let Some(Action::AddSpot(spot)) = m.actions.pop() else { panic!("no spot") };
    assert!(m.spots().is_empty(), "it waits for its source");
    m.add_spot(pm_edit::Spot { offset: [0.1, 0.0], ..*spot });
    let at = |m: &Model| on_screen(m, m.spots()[0].path.dabs()[0].at());
    let source = |m: &Model| {
        let ([x, y], offset) = (m.spots()[0].path.dabs()[0].at(), m.spots()[0].offset);
        on_screen(m, [x + offset[0], y + offset[1]])
    };
    assert!(near(at(&m), [500.0, 400.0]) && near(source(&m), [650.0, 400.0]));
    // Moving the spot leaves the source alone, and the other way round.
    drag(&mut m, [500.0, 400.0], [520.0, 450.0]);
    assert!(near(at(&m), [520.0, 450.0]) && near(source(&m), [650.0, 400.0]));
    drag(&mut m, [650.0, 400.0], [700.0, 300.0]);
    assert!(near(at(&m), [520.0, 450.0]) && near(source(&m), [700.0, 300.0]));

    // Sliders change the selected spot, and the next one.
    m.row_type(Row::SpotOpacity.id(), "60");
    assert_eq!((m.spots()[0].opacity, m.healing.opacity), (60.0, 60.0));
    press(&mut m, "/");
    press(&mut m, "/");
    assert_eq!(m.actions.pop(), Some(Action::FindSource { spot: 0, skip: 2 }));

    // A line heals all along it.
    drag(&mut m, [200.0, 200.0], [400.0, 200.0]);
    let Some(Action::AddSpot(line)) = m.actions.pop() else { panic!("no line") };
    assert_eq!((line.path.dabs().len(), line.opacity), (2, 60.0));

    m.set_heal_kind(SpotKind::RedEye);
    assert!(m.selected_spot().is_none(), "a healed spot does not become a red eye");
    m.pressed(900.0, 700.0);
    m.let_go();
    assert_eq!((m.spots().len(), m.spots()[1].kind), (2, SpotKind::RedEye));
    press(&mut m, "Backspace");
    assert_eq!(m.spots().len(), 1);
    press(&mut m, "A");
    assert!(matches!(m.show_as(), Show::Dust(_)));
    // The next photo can be healed right away.
    go(&mut m, 1);
    assert!(m.heal_tool().is_some() && m.spots().is_empty());
}

#[test]
fn every_row_can_be_found_by_its_number() {
    let mut m = model();
    m.edit("Test", "", |s| s.masks.push(Mask::default()));
    press(&mut m, "Shift+W");
    let rows = m.mask_rows().concat();
    for slider in LocalSlider::ALL {
        assert!(rows.contains(&Row::Local(*slider)), "{slider:?} is nowhere to be found");
    }
    let mut id = 0;
    while let Some(row) = Row::at(id) {
        assert_eq!(row.id(), id, "{row:?}");
        id += 1;
    }
    assert_eq!(id, Slider::ALL.len() + 27 + LocalSlider::ALL.len());
    // The keyboard reaches them.
    press(&mut m, ".");
    press(&mut m, "Up");
    assert_eq!(m.masks()[0].amount, 101.0);
}

#[test]
fn exports_get_names_that_do_not_clash() {
    let mut model = model();
    let photos = model.photos.clone();
    let folder = Some(PathBuf::from("/out"));
    let dated =
        ExportOptions { folder: folder.clone(), naming: "{date}".into(), ..Default::default() };
    let small = ExportOptions { subfolder: "small".into(), ..dated.clone() };
    let numbered =
        ExportOptions { folder, naming: "{name}-{number}".into(), first: 7, ..Default::default() };
    let batch = model.export_batch(&photos, vec![dated.clone(), dated, small, numbered]);
    // All were taken on one day. Another folder starts afresh.
    assert_eq!(batch.names[&photos[0]], ["2026-09-21", "2026-09-21-2", "2026-09-21", "a-0007"]);
    assert_eq!(batch.names[&photos[1]], ["2026-09-21-3", "2026-09-21-4", "2026-09-21-2", "b-0008"]);
    // Every photo is asked for, and what was waiting can be dropped.
    model.export_photos(&photos, Arc::new(batch));
    let asked = model.actions.iter().filter(|a| matches!(a, Action::ExportPhoto(..))).count();
    assert_eq!((asked, model.exports_pending(), model.pending.len()), (5, 20, 0));
    model.drop_pending_exports();
    assert_eq!(model.exports_pending(), 0);
    assert!(edited(&model).is_empty() && saves(&model).is_empty());
}

#[test]
fn exported_files_get_different_names_even_without_a_folder() {
    let model = model();
    let photos = model.photos.clone();
    let naming = "same".to_string();
    let options = ExportOptions { naming, folder: None, ..Default::default() };
    let batch = model.export_batch(&photos, vec![options]);
    let names: std::collections::HashSet<_> = batch.names.values().flatten().collect();
    assert!(photos.len() > 1 && names.len() == photos.len());
}

#[test]
fn ticked_export_presets_are_all_used() {
    let mut model = model();
    model.export.folder = Some("/out".into());
    assert_eq!(model.export_outputs(), [model.export.clone()]);
    assert_eq!(model.export_example().unwrap(), "a.jpg, 6000 × 4000");

    model.choose_export_preset(1);
    assert_eq!(model.export.folder, Some("/out".into()), "the preset has no folder of its own");
    assert_eq!(model.export_example().unwrap(), "a.jpg, 2048 × 1365");
    model.edit("Crop", "", |s| {
        s.turn(1);
        s.crop = Some(Crop { width: 0.5, height: 0.5, ..Crop::FULL });
    });
    assert_eq!(model.export_example().unwrap(), "a.jpg, 1365 × 2048");

    model.export.quality = 33;
    let mine = model.export.clone();
    model.exports.keep(" Mine ", &mine);
    let last = model.exports.presets.len() - 1;
    model.exports.tick(0);
    model.exports.tick(last);
    let outputs = model.export_outputs();
    assert_eq!(outputs.iter().map(|o| o.quality).collect::<Vec<_>>(), [92, 33]);
    assert!(outputs.iter().all(|o| o.folder == Some("/out".into())));
    assert_eq!(model.export_example().unwrap(), "2 files from each photo");
    model.exports.remove_chosen();
    assert_eq!((model.export_outputs().len(), model.exports.presets.len()), (1, last));

    model.exports.ticked.clear();
    model.export.watermark = Some(Default::default());
    assert!(model.export_example().is_err(), "a watermark without any text");
}

#[test]
fn a_tool_without_its_model_asks_for_it_first() {
    let mut m = model();
    press(&mut m, "Shift+K");
    assert_eq!(m.dialog, Some(Dialog::GetModel(Skill::Sky)));
    assert!(m.masks().is_empty());
    m.get_model(Skill::Sky);
    m.get_model(Skill::Sky);
    assert_eq!(m.actions, [Action::GetModel(Skill::Sky)], "one download is enough");
    m.model_progress(Skill::Sky, 0.4);
    assert_eq!(m.ai.coming(Skill::Sky).share, Some(0.4));
    // It says why it did not work, and the question stays.
    m.model_arrived(Skill::Sky, Some("no internet".into()));
    assert_eq!(m.ai.coming(Skill::Sky).problem, "no internet");
    assert!(m.dialog.is_some() && m.masks().is_empty());
    m.get_model(Skill::Sky);
    m.ai.ready.push(Skill::Sky);
    m.model_arrived(Skill::Sky, None);
    // Now the tool does what it was asked to.
    assert!(m.dialog.is_none());
    assert_eq!((m.masks()[0].name.as_str(), m.masks()[0].parts.len()), ("Sky", 1));
    m.undo();

    // Whoever does not wait for it only hears that it is there.
    press(&mut m, "Shift+D");
    m.get_model(Skill::Depth);
    m.close_dialog();
    m.actions.clear();
    m.ai.ready.push(Skill::Depth);
    m.model_arrived(Skill::Depth, None);
    assert!(matches!(&m.actions[..], [Action::Say { .. }]) && m.masks().is_empty());

    // Noise is only taken out with a model as well.
    m.row_type(row(Slider::Denoise), "50");
    assert_eq!(m.dialog, Some(Dialog::GetModel(Skill::Denoise)));
}

#[test]
fn a_subject_needs_two_models() {
    let mut m = model();
    m.ai.ready = vec![Skill::Sky];
    press(&mut m, "Shift+S");
    for skill in [Skill::People, Skill::Objects] {
        assert_eq!(m.dialog, Some(Dialog::GetModel(skill)));
        assert!(m.masks().is_empty());
        m.get_model(skill);
        m.ai.ready.push(skill);
        m.model_arrived(skill, None);
    }
    assert_eq!((m.masks().len(), &m.dialog), (1, &None));
}

#[test]
fn masks_that_models_find_need_no_drawing() {
    let mut m = model();
    m.ai.ready = pm_ai::Models::all().iter().map(|known| known.skill).collect();
    press(&mut m, "Shift+S");
    press(&mut m, "Shift+B");
    press(&mut m, "Shift+K");
    press(&mut m, "Shift+K");
    let names: Vec<_> = m.masks().iter().map(|mask| mask.name.as_str()).collect();
    assert_eq!(names, ["Subject", "Background", "Sky", "Sky 2"]);
    let first = |m: &Model, at: usize| m.masks()[at].parts[0].clone();
    assert_eq!((first(&m, 0).shape, first(&m, 0).inverted), (Shape::Subject, false));
    assert_eq!((first(&m, 1).shape, first(&m, 1).inverted), (Shape::Subject, true));

    // People, whole or in parts.
    press(&mut m, "Alt+Shift+P");
    assert_eq!(m.body_parts(), Some(&[][..]));
    m.toggle_body(Some(pm_edit::Body::Hair));
    m.toggle_body(Some(pm_edit::Body::Face));
    assert_eq!(m.body_parts(), Some(&[pm_edit::Body::Face, pm_edit::Body::Hair][..]));
    m.toggle_body(Some(pm_edit::Body::Face));
    m.toggle_body(None);
    assert_eq!(m.body_parts(), Some(&[][..]));

    // The ends of a range of distances push each other along.
    m.start_shape(ShapeKind::Depth, Some(Combine::Intersect));
    assert_eq!((m.masks().len(), m.masks()[4].parts.len()), (5, 2));
    m.row_type(Row::DepthNear.id(), "70");
    assert_eq!(m.row_state(Row::DepthFar).text, "70");
    m.toggle_picking();
    lay_out(&mut m);
    m.pressed(700.0, 500.0);
    assert!(matches!(m.actions.last(), Some(Action::PickDepth(_))));
    m.picked_depth(95.0);
    assert_eq!(m.row_state(Row::DepthNear).text, "85");
    assert_eq!(m.row_state(Row::DepthFar).text, "100");
}

#[test]
fn objects_are_clicked_or_boxed() {
    let mut m = model();
    m.ai.ready.push(Skill::Objects);
    press(&mut m, "Shift+C");
    lay_out(&mut m);
    let object = |m: &Model| match &m.selected_part().unwrap().shape {
        Shape::Object { area, picks } => (*area, picks.clone()),
        _ => panic!("not an object"),
    };
    m.pressed(500.0, 400.0);
    assert!(m.masks().is_empty(), "it may still become a box");
    m.let_go();
    let (area, picks) = object(&m);
    assert!(area.is_none() && picks.len() == 1 && picks[0].inside);
    assert!(near(on_screen(&m, picks[0].at), [500.0, 400.0]));
    // More of it, and less.
    m.hold(Held { shift: true, ..Held::default() });
    m.pressed(600.0, 400.0);
    m.hold(Held { alt: true, ..Held::default() });
    m.pressed(700.0, 450.0);
    m.hold(Held::default());
    let (_, picks) = object(&m);
    assert_eq!(picks.iter().map(|p| p.inside).collect::<Vec<_>>(), [true, true, false]);
    m.undo();
    assert_eq!(object(&m).1.len(), 2);

    // Backwards works as well.
    press(&mut m, "Shift+C");
    drag(&mut m, [900.0, 700.0], [600.0, 300.0]);
    let (area, picks) = object(&m);
    let [left, top, right, bottom] = area.expect("a box");
    assert!(picks.is_empty() && m.masks().len() == 2);
    assert!(near(on_screen(&m, [left, top]), [600.0, 300.0]));
    assert!(near(on_screen(&m, [right, bottom]), [900.0, 700.0]));
}

#[test]
fn the_tool_in_hand_tells_which_model_to_get_ready() {
    let mut m = model();
    assert_eq!(m.skill_at_hand(), None);
    // Marking an object, for as long as the next press would do that.
    press(&mut m, "Shift+C");
    assert_eq!(m.skill_at_hand(), None, "its model is not here");
    m.close_dialog();
    m.ai.ready.push(Skill::Objects);
    press(&mut m, "Shift+C");
    assert_eq!(m.skill_at_hand(), Some(Skill::Objects));
    press(&mut m, "Shift+C");
    assert_eq!(m.skill_at_hand(), None, "called off");
    // And while an object is selected, as more clicks add to it.
    press(&mut m, "Shift+C");
    lay_out(&mut m);
    m.pressed(500.0, 400.0);
    m.let_go();
    assert_eq!(m.skill_at_hand(), Some(Skill::Objects));
    m.toggle_masks();
    assert_eq!(m.skill_at_hand(), None);

    // Removing things, but not healing them.
    m.ai.ready.push(Skill::Remove);
    m.toggle_heal();
    assert_eq!(m.skill_at_hand(), None);
    m.set_heal_kind(SpotKind::Remove);
    assert_eq!(m.skill_at_hand(), Some(Skill::Remove));
    m.toggle_heal();
    assert_eq!(m.skill_at_hand(), None);
}

#[test]
fn things_are_removed_with_a_model() {
    let mut m = model();
    m.toggle_heal();
    m.set_heal_kind(SpotKind::Remove);
    assert_eq!(m.dialog, Some(Dialog::GetModel(Skill::Remove)));
    assert_eq!(m.heal_kind(), SpotKind::Heal);
    m.ai.ready.push(Skill::Remove);
    m.model_arrived(Skill::Remove, None);
    assert!(m.dialog.is_none());
    assert_eq!(m.heal_kind(), SpotKind::Remove);
    assert_eq!(m.heal_rows(), [Row::SpotSize, Row::SpotOpacity]);
    // Nothing has to be found for it, so it is there at once.
    m.actions.clear();
    m.add_spot(Spot {
        kind: SpotKind::Remove,
        path: pm_edit::Path::point([0.5; 2]),
        ..Spot::default()
    });
    assert_eq!((m.spots().len(), m.actions.len()), (1, 0));
    // As a healed spot it needs a source.
    m.set_heal_kind(SpotKind::Heal);
    assert_eq!(m.spots()[0].kind, SpotKind::Heal);
    assert!(matches!(m.actions.pop(), Some(Action::FindSource { spot: 0, skip: 0 })));
    m.set_heal_kind(SpotKind::Remove);
    assert!(m.spots()[0].kind == SpotKind::Remove && m.actions.is_empty());
    m.set_heal_kind(SpotKind::RedEye);
    assert!(m.spots()[0].kind == SpotKind::Remove && m.selected_spot().is_none());
}

#[test]
fn focus_is_picked_for_lens_blur() {
    let mut m = model();
    press(&mut m, "D");
    let amount = Row::Slider(Slider::BlurAmount);
    m.row_type(amount.id(), "40");
    assert_eq!(m.dialog, Some(Dialog::GetModel(Skill::Depth)));
    m.close_dialog();
    m.edit("Test", "", |s| s.blur_amount = 0.0);
    m.ai.ready.push(Skill::Depth);
    m.pick_focus();
    assert_eq!((m.tool.clone(), m.settings().blur_amount), (Tool::PickFocus, 50.0));
    let focus = Row::Slider(Slider::BlurFocus);
    assert_eq!(m.row_state(focus).text, "Auto");
    m.picked_depth(0.2);
    assert_eq!(m.settings().blur_focus, 1.0);
    m.picked_depth(61.7);
    assert_eq!(m.row_state(focus).text, "62");
    // It can be tried again until it is right.
    assert_eq!(m.tool, Tool::PickFocus);
    m.pick_focus();
    assert_eq!((m.tool.clone(), m.settings().blur_amount), (Tool::None, 50.0));
}

/// As if a photo had been looked at. The same `scene` looks the same.
fn see(model: &mut Model, photo: usize, scene: usize, sharp: u8, closed: u8) {
    let file = model.library.file_of(model.photos[photo]).unwrap().id;
    let mut look: Vec<u8> = (0..289).map(|i| (i * (scene * 7 + 3) % 251) as u8).collect();
    look[288] = 0;
    let looked = pm_catalog::Looked {
        version: pm_ai::ASSESSMENT,
        sharp: Some(sharp),
        faces: 1,
        closed,
        look: look.into(),
    };
    model.library.set_looked(file, looked);
}

/// Three shots of one thing, one that is out of focus, and one not looked at yet.
fn seen() -> Model {
    let mut model = model();
    model.screen = Screen::Grid;
    model.ai.ready = vec![pm_ai::Skill::Cull];
    see(&mut model, 0, 1, 95, 1);
    see(&mut model, 1, 1, 80, 0);
    see(&mut model, 2, 1, 70, 0);
    see(&mut model, 3, 2, 30, 0);
    model.refresh();
    model.run(Command::AssistCulling);
    model
}

#[test]
fn culling_asks_for_its_model_first() {
    let mut model = model();
    model.run(Command::AssistCulling);
    assert_eq!(model.dialog, Some(Dialog::GetModel(pm_ai::Skill::Cull)));
    model.ai.ready = vec![pm_ai::Skill::Cull];
    model.model_arrived(pm_ai::Skill::Cull, None);
    assert_eq!(model.dialog, Some(Dialog::Culling));
    let form = &model.cull_form;
    assert!(form.found.unseen.len() == 5 && form.found.chosen.is_empty());
    model.look_at_photos();
    model.look_at_photos();
    let looks = model.actions.iter().filter(|a| matches!(a, Action::LookAt(f) if f.len() == 5));
    assert_eq!(looks.count(), 1, "once is enough");
}

#[test]
fn culling_finds_flaws_and_the_best_of_similar_shots() {
    let mut model = seen();
    let photos = model.photos.clone();
    let found = model.cull_form.found.clone();
    assert_eq!((found.soft, found.closed), (vec![photos[3]], vec![photos[0]]));
    // Open eyes count more than sharpness.
    assert_eq!(found.groups, [[photos[1], photos[2], photos[0]]]);
    assert_eq!(found.unseen.len(), 1);
    assert_eq!(found.chosen, [photos[0], photos[3]]);
    model.change_culling(|o| o.repeats = true);
    model.update_culling();
    assert_eq!(model.cull_form.found.chosen, [photos[0], photos[2], photos[3]]);
    // What the user thinks counts before anything else, and is never undone.
    let precious = |p: &mut pm_catalog::Photo| p.rating = 3;
    model.step("Rate", |l| l.change_all(&[photos[0]], precious));
    model.update_culling();
    let found = &model.cull_form.found;
    assert_eq!(found.groups, [[photos[0], photos[1], photos[2]]]);
    assert_eq!((&found.chosen[..], found.spared), (&photos[1..4], 1));
    model.change_culling(|o| o.soft_below = 20);
    model.update_culling();
    assert!(model.cull_form.found.soft.is_empty());
}

#[test]
fn a_filter_for_flaws_says_which_photos_nobody_has_looked_at() {
    let mut model = seen();
    let photos = model.photos.clone();
    assert!(model.not_looked_at().is_empty(), "nothing is looked for");
    model.actions.clear();
    model.look_for_flaws(1);
    assert_eq!(model.photos, [photos[3]]);
    assert_eq!(model.not_looked_at(), [photos[4]]);
    let offered = |a: &Action| {
        matches!(a, Action::Say { text, offer: Some(Offer::CullUnseen) }
            if text == "One photo here has not been analysed yet")
    };
    assert!(model.actions.iter().any(offered));
    model.cull_unseen();
    assert_eq!(model.dialog, Some(Dialog::Culling));
    assert_eq!(
        (&model.cull_form.photos[..], model.cull_form.found.unseen.len()),
        (&photos[4..], 1)
    );
    // Once that has happened, the filter tells everything.
    model.close_dialog();
    model.look_for_flaws(0);
    see(&mut model, 4, 3, 90, 0);
    model.look_for_flaws(1);
    assert!(model.not_looked_at().is_empty());
}

#[test]
fn what_culling_finds_can_be_selected_stacked_and_rejected() {
    let mut model = seen();
    let photos = model.photos.clone();
    model.select_found();
    assert_eq!((model.dialog.clone(), model.selected()), (None, vec![photos[0], photos[3]]));

    // Two selected photos are what the next look is about.
    model.run(Command::AssistCulling);
    assert_eq!(model.cull_form.photos, [photos[0], photos[3]]);
    model.reject_found();
    let flags = |m: &Model| -> Vec<Flag> {
        photos.iter().map(|id| m.library.photo(*id).unwrap().flag).collect()
    };
    let (no, yes) = (Flag::None, Flag::Rejected);
    assert_eq!(flags(&model), [yes, no, no, yes, no]);
    // Rejected photos are not suggested again.
    model.run(Command::AssistCulling);
    let found = &model.cull_form.found;
    assert!(found.chosen.is_empty() && found.rejected == 2);
    model.close_dialog();
    model.undo();
    assert_eq!(flags(&model), [no; 5]);

    model.selection = [0].into();
    model.run(Command::AssistCulling);
    model.stack_found();
    let stack = model.library.photo(photos[0]).unwrap().stack.unwrap();
    assert_eq!(model.library.stack(stack), [photos[1], photos[2], photos[0]]);
}

#[test]
fn shots_far_apart_are_not_similar() {
    let mut model = model();
    model.ai.ready = vec![pm_ai::Skill::Cull];
    let mut later = arrival(0);
    later.path = "/photos/z.cr3".into();
    later.facts.taken = later.facts.taken.map(|t| t + 3600);
    later.facts.content = ContentId([99; 16]);
    model.library.add_file(&later, 1);
    model.relist();
    see(&mut model, 0, 1, 90, 0);
    see(&mut model, 5, 1, 90, 0);
    model.run(Command::AssistCulling);
    assert!(model.cull_form.found.groups.is_empty());
}

#[test]
fn the_filter_goes_through_the_flaws() {
    let mut model = seen();
    model.close_dialog();
    let all = model.photos.clone();
    let mut found = |which| {
        model.look_for_flaws(which);
        model.photos.clone()
    };
    assert_eq!(found(1), [all[3]]);
    assert_eq!(found(2), [all[0]]);
    assert_eq!(found(3), [all[0], all[3]]);
    assert_eq!(found(0), all);
}

fn rating(model: &Model) -> u8 {
    let photo = model.current().and_then(|id| model.library.photo(id));
    photo.map_or(0, |photo| photo.rating)
}

/// A key that is pressed and not let go of yet.
fn hold_down(model: &mut Model, key: &str) -> bool {
    model.speed_press(&Shortcut::parse(key).unwrap(), false)
}

#[test]
fn a_held_number_key_and_scrolling_change_a_slider() {
    let mut m = model();
    assert!(hold_down(&mut m, "1"));
    assert!(m.speed_state().is_none(), "it may still become a tap");
    m.scrolled(0.0, 60.0, false);
    m.scrolled(0.0, 60.0, false);
    let (row, state) = m.speed_state().unwrap();
    assert_eq!((row, state.text.as_str()), (Row::Slider(Slider::Exposure), "+0.50"));
    m.speed_release();
    assert_eq!((m.settings().exposure, rating(&m)), (0.5, 0));
    // What a trackpad still sends does not zoom or move anything.
    m.scrolled(0.0, 30.0, false);
    assert_eq!(m.settings().exposure, 0.5);
    press(&mut m, "Cmd+Z");
    assert_eq!(m.settings(), Settings::default(), "it is one step");
}

#[test]
fn a_held_number_key_and_dragging_change_a_slider() {
    let mut m = model();
    assert!(hold_down(&mut m, "2"));
    m.pressed(400.0, 300.0);
    // Turning round at the end works at once.
    m.dragged(2400.0, 300.0);
    assert_eq!(m.settings().contrast, 100.0);
    m.dragged(2340.0, 300.0);
    assert_eq!(m.settings().contrast, 80.0);
    m.let_go();
    m.clicked(400.0, 300.0);
    // The arrow keys do it too.
    assert!(!hold_down(&mut m, "Up"));
    press(&mut m, "Up");
    assert!(m.settings().contrast > 80.0);
    m.double_clicked(400.0, 300.0);
    m.speed_release();
    assert_eq!((m.settings().contrast, m.zoom, rating(&m)), (0.0, None, 0));
}

#[test]
fn a_tap_on_a_number_key_still_gives_stars() {
    let mut m = model();
    assert!(hold_down(&mut m, "3"));
    m.speed_release();
    assert_eq!(rating(&m), 3);
    // Typing fast, the next key is down before this one is up.
    assert!(hold_down(&mut m, "4"));
    assert!(!hold_down(&mut m, "Right"));
    assert_eq!(rating(&m), 4);
    m.speed_release();
    // Held for long, but nothing came of it.
    assert!(hold_down(&mut m, "5"));
    assert!(m.speed_press(&Shortcut::parse("5").unwrap(), true));
    assert!(m.speed_state().is_some());
    m.speed_release();
    assert_eq!(rating(&m), 4);
    // Escape takes back what was changed so far.
    assert!(hold_down(&mut m, "4"));
    m.scrolled(0.0, 300.0, false);
    assert!(m.settings().shadows > 0.0 && hold_down(&mut m, "Escape"));
    assert_eq!((m.settings(), m.speed_state()), (Settings::default(), None));
}

#[test]
fn number_keys_only_change_sliders_where_that_makes_sense() {
    let mut m = model();
    m.speed_edit = false;
    assert!(!hold_down(&mut m, "1"));
    m.speed_edit = true;
    assert!(!hold_down(&mut m, "Shift+1") && !hold_down(&mut m, "Alt+1"));
    press(&mut m, "Cmd+/");
    assert!(!hold_down(&mut m, "1"));
    m.close_dialog();
    m.show_screen(Screen::Grid);
    assert!(!hold_down(&mut m, "1"), "the grid scrolls");
}
