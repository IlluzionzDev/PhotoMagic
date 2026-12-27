//! Choosing photos, menus, and moving things around with the pointer.

use super::*;
use crate::model::menus::{Act, Line};
use crate::model::workflows::Step;

/// The library with nothing going on.
fn grid() -> Model {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.actions.clear();
    m.library.writes.clear();
    m
}

fn collection(m: &mut Model, name: &str) -> pm_catalog::CollectionId {
    m.collect_selected = false;
    m.save_collection(None, name, Kind::Manual(Default::default()));
    let found = m.library.collections().find(|c| c.name == name).map(|c| c.id);
    m.browse_source(Source::Folder("/photos".into()), None);
    follow(m);
    found.unwrap()
}

/// The middle of a photo in the grid, in interface units.
fn middle(m: &Model, index: usize) -> [f32; 2] {
    let [x, y, w, h] = m.grid_rows().rect(index);
    [(x + w / 2.0) / m.scale, (y + h / 2.0 - m.scroll) / m.scale]
}

fn choose(m: &mut Model, text: &str) {
    let menu = m.menu.as_ref().expect("a menu is open");
    let at = menu.lines.iter().position(|l| l.text == text);
    m.menu_choose(at.unwrap_or_else(|| panic!("{text} is not in the menu")));
}

#[test]
fn a_survey_marks_only_the_photo_that_is_framed() {
    let mut m = grid();
    m.selection = [0, 1, 2].into();
    m.show_screen(Screen::Survey);
    press(&mut m, "P");
    let picked: Vec<bool> =
        (0..3).map(|i| m.library.photo(m.photos[i]).unwrap().flag == Flag::Picked).collect();
    assert_eq!(picked, [true, false, false]);
    // Edits still go to all of them.
    assert_eq!(m.targets().len(), 3);
}

#[test]
fn the_menu_is_about_the_photo_under_the_pointer() {
    let mut m = grid();
    m.selection = [0, 1].into();
    let [x, y] = middle(&m, 3);
    m.right_clicked(x, y, [x, y]);
    assert_eq!(m.selection, [3].into(), "the photo under the pointer, not the selected ones");
    assert!(m.menu.as_ref().unwrap().marks);
    m.close_menu();
    // Within the selection, the menu is for all of it.
    m.selection = [2, 3].into();
    m.right_clicked(x, y, [x, y]);
    assert_eq!(m.selection, [2, 3].into());
    let export = |l: &crate::model::menus::Line| l.text == "Export 2 photos…";
    assert!(m.menu.as_ref().unwrap().lines.iter().any(export));
}

#[test]
fn menus_can_be_used_from_the_keyboard() {
    let mut m = grid();
    m.open_zoom_menu([10.0, 10.0]);
    press(&mut m, "Up");
    let menu = m.menu.as_ref().unwrap();
    assert_eq!(menu.chosen, Some(menu.lines.len() - 1), "up starts at the end");
    press(&mut m, "Escape");
    assert!(m.menu.is_none());
    // Any other shortcut closes it and does what it always does.
    m.open_zoom_menu([10.0, 10.0]);
    press(&mut m, "3");
    assert!(m.menu.is_none());
    assert_eq!(rating(&m), 3);
}

#[test]
fn photos_are_dropped_on_collections() {
    let mut m = grid();
    let best = collection(&mut m, "Best");
    m.selection = [1, 2].into();
    let ([x, y], [to_x, to_y]) = (middle(&m, 2), middle(&m, 4));
    let source = Source::Collection(best);
    // A click that shakes a little is still a click.
    m.pressed(x, y);
    m.dragged(x + 2.0, y);
    assert_eq!(m.carrying(), None);
    m.dragged(to_x, to_y);
    assert_eq!(m.carrying().unwrap().0, "2 photos");
    m.drop_photos(Some(&source));
    m.let_go();
    assert_eq!(m.carrying(), None);
    assert!([1, 2].iter().all(|i| m.library.is_in(best, m.photos[*i])));
    assert!(!m.library.is_in(best, m.photos[4]));
    press(&mut m, "Cmd+Z");
    assert!(!m.library.is_in(best, m.photos[1]));

    // Elsewhere it does nothing. A photo outside the selection goes by itself.
    m.pressed(to_x, to_y);
    m.dragged(x, y);
    m.drop_photos(None);
    assert_eq!((m.carrying().unwrap().0.as_str(), &m.selection), ("1 photo", &[4].into()));
    m.let_go();
    assert!(!m.library.is_in(best, m.photos[4]));
}

#[test]
fn a_collection_can_be_emptied() {
    let mut m = grid();
    let best = collection(&mut m, "Best");
    m.selection = [0, 1, 2].into();
    m.collect_into(best);
    let count = |m: &Model| m.library.collection(best).unwrap().items().unwrap().len();
    assert_eq!(count(&m), 3);
    m.empty_collection(best);
    assert_eq!((count(&m), m.photos.len()), (0, 5));
    press(&mut m, "Cmd+Z");
    assert_eq!(count(&m), 3);
}

#[test]
fn each_panel_can_be_hidden_by_itself() {
    let mut m = grid();
    let shown = |m: &Model| (m.left_panel, m.right_panel);
    assert_eq!(shown(&m), (true, true));
    press(&mut m, "F8");
    assert_eq!(shown(&m), (false, true));
    press(&mut m, "Tab");
    assert_eq!(shown(&m), (false, false));
    press(&mut m, "Tab");
    assert_eq!(shown(&m), (true, true));
    press(&mut m, "F9");
    assert_eq!(shown(&m), (true, false));
}

#[test]
fn the_photos_get_the_room_of_a_panel_in_a_small_window() {
    let mut m = grid();
    let shown = |m: &Model| (m.left_panel, m.right_panel);
    m.fit_width(1280.0);
    m.fit_width(900.0);
    assert_eq!(shown(&m), (false, true));
    m.fit_width(880.0);
    press(&mut m, "Tab");
    press(&mut m, "Tab");
    assert_eq!(shown(&m), (false, true));
    m.fit_width(1280.0);
    assert_eq!(shown(&m), (true, true), "it comes back with the room");
    // Whoever wants it anyway gets it, and whoever has closed it does not.
    m.fit_width(900.0);
    press(&mut m, "F8");
    m.fit_width(880.0);
    assert_eq!(shown(&m), (true, true));
    press(&mut m, "F8");
    m.fit_width(1280.0);
    assert_eq!(shown(&m), (false, true));
}

#[test]
fn undo_says_what_it_would_take_back() {
    let mut m = grid();
    assert_eq!((m.next_step(false), m.next_step(true)), (None, None));
    press(&mut m, "3");
    let rated = m.next_step(false).expect("the stars can be taken back");
    press(&mut m, "Cmd+Z");
    assert_eq!((m.next_step(false), m.next_step(true)), (None, Some(rated)));
    m.show_screen(Screen::Develop);
    m.row_type(row(Slider::Exposure), "1");
    assert_eq!(m.next_step(false).as_deref(), Some("Exposure"));
    press(&mut m, "Cmd+Z");
    assert_eq!((m.next_step(false), m.next_step(true).as_deref()), (None, Some("Exposure")));
}

#[test]
fn the_list_of_actions_takes_the_place_of_the_bar() {
    let mut m = grid();
    m.selection = [0, 1].into();
    m.left_tab = LeftTab::Library;
    assert!(m.has_selection_bar());
    m.left_tab = LeftTab::Actions;
    assert!(m.shows_several() && !m.has_selection_bar());
    m.left_panel = false;
    assert!(m.has_selection_bar());
}

#[test]
fn copying_again_takes_the_same_settings_without_asking() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    press(&mut m, "Cmd+C");
    assert_eq!(m.dialog, None);
    go(&mut m, 1);
    press(&mut m, "Cmd+V");
    assert_eq!(m.settings().exposure, 1.0);
    // Choosing what to copy is one key more.
    press(&mut m, "Cmd+Shift+C");
    assert!(matches!(m.dialog, Some(Dialog::Groups(_))));
}

#[test]
fn rejected_photos_are_removed_even_if_a_filter_hides_them() {
    let mut m = grid();
    press(&mut m, "X");
    m.change_filter(|f| f.flags = [Flag::Picked].into());
    follow(&mut m);
    assert!(m.photos.is_empty());
    assert_eq!(m.rejected().len(), 1);
    press(&mut m, "Cmd+Backspace");
    assert_eq!(m.dialog, Some(Dialog::RemoveRejected));
}

#[test]
fn the_export_dialog_starts_with_what_is_selected() {
    let mut m = grid();
    press(&mut m, "Cmd+Shift+E");
    let names = |m: &Model| m.export_scopes().into_iter().map(|s| s.1).collect::<Vec<_>>();
    assert_eq!((m.export_scope, names(&m)), (ExportScope::ThisPhoto, vec!["This photo".into()]));
    assert_eq!(m.export_button(), "Export");
    m.close_dialog();

    m.selection = [0, 1, 2].into();
    press(&mut m, "Cmd+Shift+E");
    assert_eq!(m.export_scope, ExportScope::SelectedPhotos);
    assert_eq!(names(&m), ["This photo", "3 selected"]);
    assert_eq!(m.export_button(), "Export 3 photos");
    m.exports.tick(0);
    m.exports.tick(1);
    assert_eq!(m.export_button(), "Export 6 files");
    assert_eq!(m.export_kinds().len(), 2);
    // Files of the same name are not mixed.
    let places: Vec<String> = m.export_outputs().into_iter().map(|o| o.subfolder).collect();
    assert_eq!(places, ["Full-size JPEG", "Web, 2048 pixels"]);
    // Clicking a preset does not lose the others that are ticked.
    m.choose_export_preset(2);
    assert_eq!(m.export_button(), "Export 9 files");
    (0..3).for_each(|i| m.choose_export_preset(i));
    assert_eq!((m.export_button().as_str(), &m.exports.chosen), ("Export 3 photos", &None));
    m.choose_export_preset(1);
    assert_eq!(m.exports.chosen.as_deref(), Some("Web, 2048 pixels"));
}

#[test]
fn the_panel_goes_back_after_photos_were_dragged() {
    let mut m = grid();
    m.left_panel = true;
    m.left_tab = LeftTab::Presets;
    let [x, y, w, h] = m.grid_rows().rect(1);
    m.pressed(x + w / 2.0, y + h / 2.0);
    m.dragged(x - 40.0, y + h / 2.0);
    assert_eq!((m.left_tab, m.carrying().map(|c| c.0)), (LeftTab::Library, Some("1 photo".into())));
    m.let_go();
    assert_eq!(m.left_tab, LeftTab::Presets);
}

#[test]
fn nothing_moves_while_pictures_of_photos_to_import_arrive() {
    let mut m = grid();
    m.look_in("/card".into());
    let shape = |i: usize| if i.is_multiple_of(3) { 2.0 / 3.0 } else { 1.5 };
    let photo = |i| Candidate { path: format!("/card/{i}").into(), known: false, shape: shape(i) };
    m.import_found((0..30).map(photo).collect(), 0, 0);
    let rows = m.grid_rows();
    (0..30).for_each(|i| m.shape_seen(m.import.key(i), shape(i)));
    assert!(std::rc::Rc::ptr_eq(&rows, &m.grid_rows()));
    // The picture is right if the file said something else.
    m.shape_seen(m.import.key(4), 1.0);
    let [_, _, w, h] = m.grid_rows().rect(4);
    assert!((w / h - 1.0).abs() < 0.03, "{w} by {h}");
    // Those of an earlier search say nothing about these.
    let earlier = m.import.key(5);
    m.look_in("/other".into());
    m.import_found((0..30).map(photo).collect(), 0, 0);
    let rows = m.grid_rows();
    m.shape_seen(earlier, 1.5);
    assert_eq!(rows.rect(5), m.grid_rows().rect(5));
}

#[test]
fn new_photos_can_be_ticked_apart_from_known_ones() {
    let mut m = grid();
    m.look_in("/card".into());
    let photo = |i: usize| Candidate {
        path: format!("/card/{i}.cr3").into(),
        known: i.is_multiple_of(2),
        shape: 1.5,
    };
    m.import_found((0..5).map(photo).collect(), 0, 0);
    let ticked = |m: &Model| m.import.ticked.iter().copied().collect::<Vec<_>>();
    assert_eq!((ticked(&m), m.import.ticks()), (vec![1, 3], Some(Ticks::New)));
    m.tick(Ticks::All);
    assert_eq!((ticked(&m).len(), m.import.ticks()), (5, Some(Ticks::All)));
    m.import.ticked.remove(&2);
    assert_eq!(m.import.ticks(), None);
    m.tick(Ticks::None);
    assert_eq!(ticked(&m).len(), 0);
    m.tick(Ticks::New);
    assert_eq!(ticked(&m), [1, 3]);
}

#[test]
fn quick_develop_shows_what_the_photos_have_in_common() {
    let mut m = model();
    m.row_type(row(Slider::Exposure), "1");
    m.show_screen(Screen::Grid);
    let value = |m: &Model, name: &str| {
        let at = QUICK_DEVELOP.iter().position(|(n, ..)| *n == name).unwrap();
        m.quick_values()[at].clone()
    };
    assert_eq!(value(&m, "Exposure"), ("+1.00".into(), true));
    assert_eq!(value(&m, "Contrast"), ("0".into(), false));
    assert_eq!(value(&m, "Temperature"), ("As shot".into(), false));
    m.selection = [0, 1].into();
    assert_eq!(value(&m, "Exposure"), ("Mixed".into(), true));
    assert_eq!(value(&m, "Contrast"), ("0".into(), false));
    // What the steps change in the survey is all of them, too.
    m.show_screen(Screen::Survey);
    assert_eq!(value(&m, "Exposure"), ("Mixed".into(), true));
    let exposure = QUICK_DEVELOP.iter().position(|(n, ..)| *n == "Exposure").unwrap();
    m.selection = [0].into();
    m.quick_develop(exposure, 1);
    m.work_through(100);
    assert_eq!(value(&m, "Exposure").0, "+1.33");
}

#[test]
fn photos_are_filtered_by_their_state_from_one_menu() {
    let mut m = grid();
    let line = |m: &mut Model, name: &str| {
        m.open_state_menu([0.0; 2]);
        let menu = m.menu.clone().unwrap();
        let at = menu.lines.iter().position(|l| l.text == name).unwrap();
        let was = menu.lines[at].on;
        m.menu_choose(at);
        was
    };
    assert_eq!(m.state_shown(), "");
    assert!(!line(&mut m, "Edited"));
    assert_eq!((m.state_shown().as_str(), m.photos.len()), ("Edited", 0));
    assert!(!line(&mut m, "Not edited"));
    assert_eq!((m.state_shown().as_str(), m.photos.len()), ("Not edited", 5));
    assert!(line(&mut m, "Not edited"), "a second time turns it off");
    assert_eq!(m.state_shown(), "");
    // Flaws are there to choose while they are being used, whatever is installed.
    m.look_for_flaws(3);
    assert!(line(&mut m, "Any flaw"));
    m.look_for_flaws(1);
    line(&mut m, "Edited");
    assert_eq!(m.state_shown(), "Edited +1");
}

#[test]
fn menus_for_the_selected_photos_list_presets_and_workflows() {
    let mut m = grid();
    m.selection = [0, 1].into();
    m.open_preset_list([0.0; 2]);
    let menu = m.menu.clone().unwrap();
    // Without favourites, a few of them are a start.
    let presets = menu.lines.iter().filter(|l| matches!(l.act, Some(Act::UsePreset(_))));
    assert_eq!(presets.count(), 12);
    assert_eq!(menu.lines.last().unwrap().text, "All presets…");
    m.menu_choose(0);
    m.work_through(100);
    assert!((0..2).all(|i| m.is_edited(m.photos[i])));
    m.open_workflow_list([0.0; 2]);
    let menu = m.menu.clone().unwrap();
    assert_eq!(menu.lines.last().unwrap().act, Some(Act::Run(Command::NewWorkflow)));
    assert!(m.menu_keys(&menu.lines[0]).contains('1'), "{:?}", m.menu_keys(&menu.lines[0]));
    // One shortcut is enough in a menu.
    let paste = Line {
        text: String::new(),
        act: Some(Act::Run(Command::PasteSettings)),
        usable: true,
        on: false,
    };
    assert!(!m.menu_keys(&paste).contains("or"));
}

#[test]
fn an_empty_place_says_how_photos_get_there() {
    let mut m = grid();
    let best = collection(&mut m, "Best of all");
    m.browse_source(Source::Collection(best), None);
    assert_eq!(m.nothing_here().0, "“Best of all” is empty");
    assert!(m.nothing_here().1.starts_with("Drag photos"));
    m.library.set_setting("target", best.0.to_string());
    assert!(m.nothing_here().1.starts_with("Press B on a photo"));
}

#[test]
fn white_balance_steps_start_from_what_the_photo_has() {
    let mut m = model();
    let light = WhiteBalance { kelvin: 5000.0, tint: 4.0 };
    m.edit("White balance", "", |s| s.white_balance = Some(light));
    let warmer = |by, tint| {
        let deed = crate::model::workflows::Deed::WhiteBalance(by, tint);
        deed.apply(&m.settings(), &Default::default(), None, None).white_balance.unwrap()
    };
    assert_eq!(warmer(4.0, 0.0), WhiteBalance { kelvin: 5200.0, tint: 4.0 });
    assert_eq!(warmer(-10.0, 3.0), WhiteBalance { kelvin: 4500.0, tint: 7.0 });
    // Without a light it needs the photo, and leaves it alone until then.
    let deed = crate::model::workflows::Deed::WhiteBalance(4.0, 0.0);
    let plain = Settings::default();
    assert!(deed.looks());
    assert_eq!(deed.apply(&plain, &Default::default(), None, None), plain);
}

#[test]
fn folders_and_collections_are_found_by_name() {
    let mut m = grid();
    collection(&mut m, "Best of all");
    press(&mut m, "Cmd+Shift+P");
    m.palette_search("photos");
    assert!(m.palette.found.iter().any(|i| i.hint == "Folder"));
    m.palette_search("best of");
    m.palette_choose(0);
    follow(&mut m);
    assert!(m.photos.is_empty(), "the collection has nothing in it yet");
    press(&mut m, "Cmd+Shift+P");
    m.palette_search("photos");
    let at = m.palette.found.iter().position(|i| i.hint == "Folder").unwrap();
    m.palette_choose(at);
    follow(&mut m);
    assert_eq!(listed(&m), "a b c d e");
}

#[test]
fn a_menu_begins_the_next_mask() {
    let mut m = model();
    m.open_mask_menu([0.0, 0.0]);
    let kinds = m.menu.as_ref().unwrap().lines.iter();
    assert_eq!(kinds.filter(|l| matches!(l.act, Some(Act::Run(_)))).count(), 11);
    choose(&mut m, "Linear gradient");
    assert!(matches!(m.tool, Tool::Mask(_)));
}

#[test]
fn filters_only_show_in_the_grid() {
    let mut m = model();
    m.filter_bar = true;
    press(&mut m, "Cmd+F");
    assert_eq!(m.screen, Screen::Grid);
    assert!(m.wants_search);
    m.change_filter(|f| f.stars = 1);
    follow(&mut m);
    assert_eq!(m.place_text(), "0 of 5 photos in “photos”");
    m.change_filter(|f| *f = Filter { flags: [Flag::None].into(), ..Filter::default() });
    follow(&mut m);
    assert_eq!(m.place_text(), "5 photos in “photos”");
    m.show_screen(Screen::Develop);
    assert_eq!(m.place_text(), "1 of 5 in “photos”, filtered");
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    assert_eq!(m.place_text(), "5 selected, 5 photos in “photos”");
    m.show_screen(Screen::Survey);
    press(&mut m, "Right");
    follow(&mut m);
    assert_eq!(m.place_text(), "2 of 5 selected");
}

#[test]
fn a_workflow_can_collect_and_export_in_two_ways() {
    let mut m = grid();
    let best = collection(&mut m, "Best");
    m.export.folder = Some("/out".into());
    let exports: Vec<String> = m.exports.presets.iter().map(|p| p.name.clone()).collect();
    let steps = vec![
        Step::Collect { id: best, name: "Best".into() },
        Step::Export(exports[0].clone()),
        Step::Export(exports[1].clone()),
    ];
    let flow = |name: &str, steps| crate::model::workflows::Workflow {
        name: name.into(),
        steps,
        ..Default::default()
    };
    m.workflows.workflows = vec![flow("Share", steps)];
    m.selection = [0, 1].into();
    m.run_workflow(0);
    let run = std::mem::take(&mut m.actions).into_iter().find_map(|a| match a {
        Action::Run(run) => Some(*run),
        _ => None,
    });
    let run = run.unwrap();
    assert_eq!(run.exports.len(), 2);
    assert!(!m.library.is_in(best, m.photos[0]), "it is not known yet where the files go");
    m.begin(run);
    assert!(m.library.is_in(best, m.photos[0]) && m.library.is_in(best, m.photos[1]));

    // A collection that is gone says so, and nothing happens.
    m.actions.clear();
    m.remove_collection(best);
    m.run_workflow(0);
    assert!(matches!(&m.actions[..], [.., Action::Warn(why)] if why.contains("Best")));
}

#[test]
fn a_message_offers_to_undo_only_what_it_is_about() {
    let mut m = grid();
    let best = collection(&mut m, "Best");
    press(&mut m, "Cmd+A");
    m.actions.clear();
    m.collect_into(best);
    let offer = |m: &Model| match m.actions.last() {
        Some(Action::Say { offer: Some(offer), .. }) => offer.clone(),
        other => panic!("{other:?}"),
    };
    let first = offer(&m);
    assert!(m.still_offers(&first));
    m.rate(3, false);
    assert!(!m.still_offers(&first), "something else is the last thing now");
    let Offer::UndoLast(changes) = first else { panic!("{first:?}") };
    m.undo_last(changes);
    assert_eq!(m.library.photo(m.photos[0]).unwrap().rating, 3);
    m.undo();
    m.undo();
    assert!(!m.library.is_in(best, m.photos[0]));
}

#[test]
fn a_photo_being_edited_does_not_drop_out_of_a_filtered_list() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.change_filter(|f| f.edited = Some(false));
    follow(&mut m);
    go(&mut m, 2);
    m.show_screen(Screen::Develop);
    m.row_type(row(Slider::Exposure), "1");
    m.refresh();
    follow(&mut m);
    assert_eq!((listed(&m), m.index), ("a b c d e".into(), 2), "it no longer passes");
    m.row_type(row(Slider::Contrast), "10");
    m.refresh();
    assert_eq!((listed(&m), m.index), ("a b c d e".into(), 2));
    // Once it is left, it goes.
    press(&mut m, "Right");
    follow(&mut m);
    m.refresh();
    follow(&mut m);
    assert_eq!((listed(&m), m.index), ("a b d e".into(), 2));
    // A flag is given to be done with a photo, so that takes it away at once.
    m.change_filter(|f| *f = Filter { flags: [Flag::None].into(), ..Filter::default() });
    follow(&mut m);
    m.flag(Flag::Picked, false);
    m.refresh();
    follow(&mut m);
    assert!(!listed(&m).contains('d'), "{}", listed(&m));
}

#[test]
fn a_selection_grows_from_its_middle_at_either_end() {
    let mut m = model();
    m.show_screen(Screen::Grid);
    m.selection = [1, 2, 3].into();
    go(&mut m, 2);
    m.selection = [1, 2, 3].into();
    m.hold(Held { shift: true, ..Held::default() });
    press(&mut m, "Right");
    assert_eq!(m.selection, [1, 2, 3, 4].into());
    press(&mut m, "Left");
    assert_eq!(m.selection, [0, 1, 2, 3, 4].into());
}

#[test]
fn a_rejected_copy_does_not_take_the_original_with_it() {
    let mut m = grid();
    m.selection = [1].into();
    m.index = 1;
    let original = m.photos[1];
    m.virtual_copy();
    follow(&mut m);
    let copy = m.targets()[0];
    assert_ne!(copy, original);
    m.library.change_all(&[copy, m.photos[0]], |p| p.flag = Flag::Rejected);
    let rejected = m.rejected();
    let bin = m.files_to_bin(&rejected);
    assert_eq!((bin.files.len(), &bin.copies[..]), (1, &[copy][..]));
    // Nothing else needs the file any more.
    m.library.change(original, |p| p.flag = Flag::Rejected);
    let bin = m.files_to_bin(&m.rejected());
    assert_eq!((bin.files.len(), bin.copies.len()), (2, 0));
}

#[test]
fn a_lost_selection_comes_back() {
    let mut m = grid();
    press(&mut m, "Cmd+Shift+A");
    assert_eq!(m.selection, [m.index].into(), "there was none");
    m.selection = [1, 2, 4].into();
    m.index = 2;
    m.note_selection();
    press(&mut m, "Cmd+D");
    m.note_selection();
    assert_eq!(m.selection, [2].into());
    press(&mut m, "Cmd+Shift+A");
    assert_eq!((m.selection.clone(), m.index), ([1, 2, 4].into(), 2));
}

#[test]
fn leaving_the_library_is_about_one_photo_among_several_being_compared() {
    let mut m = grid();
    m.selection = [1, 2, 4].into();
    m.index = 2;
    m.show_screen(Screen::Survey);
    let photo = m.photos[2];
    m.remove_photos();
    assert!(m.library.photo(photo).unwrap().removed);
    assert_eq!(m.library.live().count(), 4);
}

#[test]
fn a_preset_on_many_photos_can_be_made_weaker() {
    let preset = Preset::new(
        "Bright",
        Patch::difference(&Settings::default(), &changed(|s| s.exposure = 1.0)),
    );
    let mut m = grid();
    m.presets = library(&preset);
    let id = m.presets.entries().iter().find(|e| e.preset.name == "Bright").unwrap().id();
    m.selection = [0, 1, 2].into();
    m.apply_preset(&id);
    m.work_through(100);
    assert_eq!(m.preset_in_use(), Some(id.clone()));
    let row = Row::PresetAmount.id();
    m.row_type(row, "50");
    m.work_through(100);
    assert_eq!([0, 1, 2, 3].map(|i| of(&m, i).exposure), [0.5, 0.5, 0.5, 0.0]);
    // All of it is still one thing to undo.
    press(&mut m, "Cmd+Z");
    assert!(edited(&m).is_empty());
    assert_eq!(m.preset_in_use(), None);
}

#[test]
fn copying_less_than_usual_says_so_and_sync_has_a_choice_of_its_own() {
    let mut m = grid();
    let said = |m: &mut Model| {
        let actions = std::mem::take(&mut m.actions);
        let mut texts = actions.into_iter().filter_map(|a| match a {
            Action::Say { text, .. } => Some(text),
            _ => None,
        });
        texts.next_back().unwrap_or_default()
    };
    press(&mut m, "Cmd+C");
    assert_eq!(said(&mut m), "Settings copied");
    m.copy_groups = vec![Group::WhiteBalance, Group::Light];
    press(&mut m, "Cmd+C");
    assert_eq!(said(&mut m), "Copied only white balance and light");
    m.selection = [0, 1].into();
    m.ask_groups(Purpose::Sync);
    assert!(m.chosen_groups.contains(&Group::Curve), "what is synced is another matter");
}

/// What was said last.
fn said(m: &mut Model) -> String {
    let text = |a| match a {
        Action::Say { text, .. } => Some(text),
        _ => None,
    };
    std::mem::take(&mut m.actions).into_iter().rev().find_map(text).unwrap_or_default()
}

#[test]
fn a_suggested_keyword_keeps_those_typed_before_it() {
    let mut m = grid();
    m.add_keywords("Birds");
    let birds = m.library.keywords().find(|k| k.name == "Birds").unwrap().id;
    m.select_photo(1);
    follow(&mut m);
    m.keyword_search = "Beach, Holiday, Bi".into();
    m.use_keyword(birds);
    let tags = m.library.photo(m.photos[1]).unwrap().keywords.clone();
    let mut names: Vec<String> =
        tags.iter().map(|k| m.library.keyword(*k).unwrap().name.clone()).collect();
    names.sort();
    assert_eq!(names, ["Beach", "Birds", "Holiday"]);
}

#[test]
fn a_survey_that_chose_its_photos_leaves_no_selection_behind() {
    let mut m = grid();
    m.select_photo(2);
    follow(&mut m);
    press(&mut m, "N");
    assert_eq!(m.screen, Screen::Survey);
    assert!(m.selection.len() > 1, "one photo alone is no survey");
    press(&mut m, "G");
    assert_eq!(m.selection, [2].into());
    // Those that the user chose stay chosen.
    m.selection = [1, 2, 3].into();
    press(&mut m, "N");
    press(&mut m, "G");
    assert_eq!(m.selection, [1, 2, 3].into());
}

#[test]
fn a_survey_of_many_photos_shows_the_part_with_the_current_one() {
    let mut library = Library::default();
    (0..30).for_each(|i| _ = library.add_file(&arrival(i), 1));
    let mut m = empty(library);
    m.area = (1500.0, 1000.0);
    m.browse_source(Source::Folder("/photos".into()), None);
    m.selection = (0..30).collect();
    m.show_screen(Screen::Survey);
    let shown = |m: &Model| m.survey_rects().into_iter().map(|(i, _)| i).collect::<Vec<_>>();
    assert_eq!(shown(&m), (0..24).collect::<Vec<_>>());
    assert_eq!(m.place_text(), "1 of 30 selected, 24 at a time");
    m.go_to(24);
    m.show(24);
    assert_eq!(shown(&m), (24..30).collect::<Vec<_>>());
}

#[test]
fn the_rows_of_a_survey_are_as_long_as_each_other() {
    let mut library = Library::default();
    (0..12).for_each(|i| _ = library.add_file(&arrival(i), 1));
    let mut m = empty(library);
    m.area = (1500.0, 1000.0);
    m.browse_source(Source::Folder("/photos".into()), None);
    for (photos, wanted) in [(2, vec![2]), (4, vec![2, 2]), (8, vec![3, 3, 2]), (11, vec![4, 4, 3])]
    {
        m.selection = (0..photos).collect();
        m.show_screen(Screen::Survey);
        let mut rows: Vec<(f32, usize)> = Vec::new();
        for (_, rect) in m.survey_rects() {
            match rows.last_mut() {
                Some((y, count)) if *y == rect[1] => *count += 1,
                _ => rows.push((rect[1], 1)),
            }
        }
        assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), wanted, "{photos} photos");
    }
}

#[test]
fn a_key_takes_photos_out_of_the_survey_one_after_the_other() {
    let mut m = grid();
    press(&mut m, "/");
    assert_eq!(said(&mut m), "This takes photos out of the survey (N)");
    m.selection = [0, 1, 3].into();
    press(&mut m, "N");
    press(&mut m, "/");
    follow(&mut m);
    assert_eq!((m.selection.clone(), m.index), ([1, 3].into(), 1));
    press(&mut m, "/");
    follow(&mut m);
    assert_eq!((m.selection.clone(), m.index), ([3].into(), 3));
    press(&mut m, "/");
    assert_eq!(said(&mut m), "This is the last photo of the survey");
}

#[test]
fn several_selected_photos_are_counted_while_one_is_on_screen() {
    let mut m = grid();
    m.selection = [1, 2, 4].into();
    m.show(2);
    m.selection = [1, 2, 4].into();
    m.show_screen(Screen::Loupe);
    assert_eq!(m.place_text(), "2 of 3 selected");
    m.selection = [2].into();
    assert_eq!(m.place_text(), "3 of 5 in “photos”");
}

#[test]
fn a_command_goes_where_it_works_or_says_what_is_missing() {
    let mut m = grid();
    press(&mut m, "W");
    assert_eq!(m.screen, Screen::Develop, "white balance is picked there");
    m.show_screen(Screen::Grid);
    m.actions.clear();
    press(&mut m, "Z");
    assert_eq!(m.screen, Screen::Loupe, "the first step closer");
    press(&mut m, "=");
    assert_eq!(m.screen, Screen::Grid, "thumbnails are there");
    m.show_screen(Screen::Develop);
    m.actions.clear();
    press(&mut m, "O");
    assert!(said(&mut m).starts_with("Open a mask first"));
}

#[test]
fn copying_says_what_stays_behind() {
    let mut m = model();
    m.edit("Crop", "", |s| s.turns = 1);
    m.actions.clear();
    press(&mut m, "Cmd+C");
    let key = m.keymap.first(Command::CopySettings);
    assert_eq!(said(&mut m), format!("Settings copied, without the crop. {key} chooses what"));
    m.copy_groups.push(Group::Crop);
    press(&mut m, "Cmd+C");
    assert_eq!(said(&mut m), "Settings copied, with the crop");
}

#[test]
fn rules_that_were_not_saved_can_be_gone_on_with() {
    let mut m = grid();
    m.edit_rules(None);
    m.close_dialog();
    assert_eq!(said(&mut m), "", "nothing was typed");
    m.edit_rules(None);
    m.rules_name = "Best".into();
    m.rules.any = true;
    m.close_dialog();
    let offer = std::mem::take(&mut m.actions).into_iter().find_map(|a| match a {
        Action::Say { offer, .. } => offer,
        _ => None,
    });
    let Some(Offer::GoOnWithRules(id, name, rules)) = offer else { panic!("no way back") };
    m.go_on_with_rules(id, name, rules);
    assert_eq!((m.rules_name.as_str(), m.rules.any), ("Best", true));
    assert_eq!(m.dialog, Some(Dialog::Rules(None)));
}

#[test]
fn an_export_preset_that_was_removed_can_be_put_back() {
    let mut list = ExportList::default();
    let before = list.presets.clone();
    list.chosen = Some(before[1].name.clone());
    list.remove_chosen();
    assert_eq!(list.presets.len(), before.len() - 1);
    list.put_back();
    assert_eq!(list.presets, before);
    // Also what was replaced by another of the same name.
    let other = ExportOptions { quality: 12, ..before[0].options.clone() };
    list.keep(&before[0].name, &other);
    assert_eq!(list.presets[0].options.quality, 12);
    list.put_back();
    assert_eq!(list.presets, before);
}
