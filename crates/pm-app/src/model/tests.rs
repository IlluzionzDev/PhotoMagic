use std::sync::atomic::{AtomicUsize, Ordering};

use pm_edit::{CurvePoint, PointColour, Slider, UprightMode};

use super::input::Pointer;
use super::*;
use crate::commands::{Command, Shortcut};

const SHOT: WhiteBalance = WhiteBalance { kelvin: 5200.0, tint: 10.0 };

fn empty() -> Model {
    let profiles = Arc::new(ProfileLibrary::builtin());
    Model::new(PresetLibrary::builtin(), profiles, Keymap::default())
}

/// A model showing the first of five 6000x4000 photos in a 1500x1000 area.
fn model() -> Model {
    let mut model = empty();
    let files = ["a.cr3", "b.cr3", "c.cr3", "d.cr3", "e.cr3"].map(PathBuf::from);
    model.open(None, files.into());
    model.area = (1500.0, 1000.0);
    ready(&mut model);
    model
}

fn id(name: &str) -> PhotoId {
    // Tests run at the same time, so each call needs a file of its own.
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("pm-model-{call}-{}", std::process::id()));
    std::fs::write(&path, name).unwrap();
    let id = PhotoId::of(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    id
}

/// What the loader reports for a photo that was never edited.
fn saved(index: usize) -> SavedEdit {
    let shot = Shot { camera: "Canon EOS M50 Mark II".into(), iso: Some(100 << index) };
    SavedEdit { id: id(&index.to_string()), edit: None, history: None, shot }
}

fn ready(model: &mut Model) {
    let index = model.index;
    model.add_document(index, saved(index));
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

/// The photos that would be written to disk, in order.
fn saves(model: &Model) -> Vec<String> {
    let photo = |a: &Action| match a {
        Action::Save(s) => Some(s.photo.display().to_string()),
        _ => None,
    };
    model.actions.iter().filter_map(photo).collect()
}

#[test]
fn a_drag_is_one_step_and_saves_once() {
    let mut m = model();
    m.row_grab(row(Slider::Exposure));
    for i in 1..=10 {
        m.row_drag(i as f32 * 0.01);
    }
    assert_eq!(m.settings().exposure, 1.0);
    assert!(m.actions.is_empty(), "nothing is saved until the slider is let go");
    m.let_go();
    assert!(matches!(&m.actions[..], [Action::Save(s)] if s.edit.settings.exposure == 1.0));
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
    assert!(matches!(&m.actions[..], [Action::Save(s)] if s.photo.ends_with("a.cr3")));
    assert!(m.is_edited(0) && !m.is_edited(1));
    assert_eq!(m.edited(), [0]);
}

#[test]
fn nothing_changes_before_the_saved_edit_has_loaded() {
    let mut m = empty();
    m.open(None, vec!["a.cr3".into()]);
    m.row_grab(row(Slider::Exposure));
    m.row_drag(0.2);
    m.let_go();
    m.curve_press(0.5, 0.7);
    m.reset();
    assert!(m.actions.is_empty() && !m.can_edit());
}

#[test]
fn undo_survives_a_visit_to_another_folder() {
    let mut m = model();
    m.row_type(row(Slider::Shadows), "40");
    m.open(None, vec!["elsewhere.cr3".into()]);
    m.open(None, vec!["a.cr3".into()]);
    // What is on disk is ignored in favour of what is in memory.
    m.add_document(0, saved(0));
    assert_eq!(m.settings().shadows, 40.0);
    m.undo();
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
    press(&mut m, "W");
    // The photo fills the area at a quarter of its size.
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
    assert!(m.actions.is_empty() && !m.is_edited(0));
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
    m.show_grid(true);
    press(&mut m, "Cmd+A");
    m.actions.clear();
    // Only the first has been read from disk so far.
    press(&mut m, "Cmd+Shift+V");
    assert!(m.actions.contains(&Action::ReadEdits(vec![1, 2, 3, 4])));
    for index in 1..5 {
        m.add_document(index, saved(index));
    }
    assert!((0..5).all(|i| m.settings_of(i).exposure == 0.5));
    assert_eq!(saves(&m), ["b.cr3", "c.cr3", "d.cr3", "e.cr3"]);
    // One press takes it all back, and another brings it all back.
    press(&mut m, "Cmd+Z");
    assert_eq!(m.edited(), [0], "the first photo already had it");
    press(&mut m, "Cmd+Shift+Z");
    assert_eq!(m.edited(), [0, 1, 2, 3, 4]);
    // Later work on one of them is left alone.
    go(&mut m, 2);
    m.row_type(row(Slider::Shadows), "10");
    m.undo_together();
    assert_eq!(m.edited(), [0, 2]);
}

#[test]
fn undoing_together_leaves_photos_that_did_not_change_alone() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "0.5");
    go(&mut m, 1);
    go(&mut m, 0);
    m.copy(&[Group::Light]);
    m.show_grid(true);
    press(&mut m, "Cmd+A");
    press(&mut m, "Cmd+Shift+V");
    m.undo_together();
    assert_eq!(m.settings_of(0).exposure, 0.5);
    assert_eq!(m.settings_of(1).exposure, 0.0);
}

#[test]
fn a_different_adjustment_does_not_reach_waiting_photos_by_mistake() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "0.5");
    m.selection = [0, 3].into();
    m.show_grid(true);
    m.copy(&[Group::Light]);
    press(&mut m, "Cmd+Shift+V");
    // Undone before the other photo had been read.
    m.undo_together();
    m.add_document(3, saved(3));
    assert!(!m.is_edited(3));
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
    assert_eq!(m.settings_of(1).contrast, 0.0, "only once the slider is let go");
    m.let_go();
    let other = m.settings_of(1);
    assert_eq!((other.contrast, other.shadows), (20.0, 30.0));
    press(&mut m, "Cmd+Z");
    assert!((0..2).all(|i| m.settings_of(i).contrast == 0.0));
    press(&mut m, "Cmd+Shift+Z");
    press(&mut m, "Cmd+Alt+Shift+A");
    m.row_type(row(Slider::Contrast), "0");
    assert_eq!(m.settings_of(1).contrast, 20.0);
}

#[test]
fn clicks_in_the_library_select_like_everywhere_else() {
    let mut m = model();
    m.show_grid(true);
    let layout = m.grid_layout();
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
    assert_eq!(m.index, 0);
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
        Action::Say { offer: Some(Offer::PutBackSnapshot(at, s)), .. } => Some((*at, s.clone())),
        _ => None,
    });
    let (at, snapshot) = offer.unwrap();
    m.put_back_snapshot(at, *snapshot);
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
    assert_eq!(m.compare, Compare::Reference(0));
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
    assert_eq!(m.iso_steps(), [(100, 0), (400, 2)]);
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
    assert!(!m.is_edited(1), "it is how the photo starts, not an edit");
    assert_eq!(m.settings_of(0).vibrance, 0.0, "edited photos stay as they are");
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
    m.palette_search("sharpen mask");
    assert_eq!(m.palette.found[0].label, "Sharpen masking");
    assert!(press(&mut m, "Enter"));
    assert!(m.dialog.is_none() && m.open_sections.contains(&Section::Detail));
    assert!(press(&mut m, "Up"));
    assert_eq!(m.settings().sharpen_masking, 1.0);

    press(&mut m, "Cmd+Shift+P");
    m.palette_search("library");
    m.palette_choose(0);
    assert!(m.grid_view);
    let preset = m.presets.entries()[0].preset.name.clone();
    press(&mut m, "Cmd+Shift+P");
    m.palette_search(&preset);
    m.palette_choose(0);
    assert!(m.is_edited(0));
}

#[test]
fn a_shortcut_can_be_changed_but_not_stolen_by_accident() {
    let mut m = model();
    press(&mut m, "Cmd+/");
    m.shortcut_wait(Command::AutoTone);
    assert!(press(&mut m, "R"));
    assert_eq!(m.keymap.find(&Shortcut::parse("R").unwrap()), Some(Command::Crop));
    assert!(m.shortcuts.message.contains("already used"));
    assert!(press(&mut m, "R"));
    assert_eq!(m.keymap.find(&Shortcut::parse("R").unwrap()), Some(Command::AutoTone));
    assert!(m.actions.contains(&Action::ShortcutsChanged));
    press(&mut m, "Escape");
    m.actions.clear();
    press(&mut m, "R");
    assert_eq!(m.actions, [Action::AutoTone]);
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
