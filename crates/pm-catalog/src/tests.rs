//! The library, its database and importing, tried together.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pm_edit::{History, Settings};
use pm_raw::sample::Sample;

use crate::import::SetAside;
use crate::scratch::Scratch;
use crate::time::Civil;
use crate::*;

fn facts(seed: u8) -> Facts {
    Facts {
        size: 1000 + u64::from(seed),
        modified: 1_700_000_000,
        content: ContentId([seed; 16]),
        // One a day.
        taken: Some(1_780_000_000 + i64::from(seed) * time::DAY),
        camera: if seed.is_multiple_of(2) { "Canon EOS M50 Mark II" } else { "Other" }.into(),
        lens: "EF-M 22mm".into(),
        iso: Some(100 * u32::from(seed)),
        shutter: Some(0.01),
        aperture: Some(2.8),
        focal: Some(22.0),
        width: 6000,
        height: 4000,
    }
}

fn arrival(path: &str, seed: u8) -> Arrival {
    Arrival { path: path.into(), facts: facts(seed), edit: None, notes: Notes::default() }
}

/// Photos 1 to `count`, in two folders.
fn library(count: u8) -> (Library, Vec<PhotoId>) {
    let mut library = Library::default();
    library.finish_loading();
    let add = |seed| {
        let folder = if seed <= count / 2 { "/p/a" } else { "/p/a/b" };
        library.add_file(&arrival(&format!("{folder}/IMG_{seed:04}.CR3"), seed), 7).unwrap().photo()
    };
    let photos = (1..=count).map(add).collect();
    (library, photos)
}

fn everything(library: &Library) -> String {
    let mut photos: Vec<_> = library.photos.values().collect();
    photos.sort_by_key(|p| p.id);
    let mut files: Vec<_> = library.files.values().collect();
    files.sort_by_key(|f| f.id);
    let mut open: Vec<_> = library.open_stacks.iter().collect();
    open.sort();
    let Library { folders, collections, keywords, settings, .. } = library;
    format!("{photos:#?}{files:#?}{open:?}{folders:?}{collections:#?}{keywords:?}{settings:?}")
}

fn looked(sharp: Option<u8>, closed: u8) -> Looked {
    Looked { version: 1, sharp, faces: 2, closed, look: vec![1, 2, 3].into() }
}

/// A library with a bit of everything in it.
fn busy() -> (Library, Vec<PhotoId>) {
    let (mut l, photos) = library(10);
    l.change_all(&photos[..4], |p| p.rating = 4);
    l.change(photos[0], |p| (p.flag, p.label) = (Flag::Picked, Label::Blue));
    l.change(photos[1], |p| p.words.caption = "Tūī in the \"kōwhai\"".into());
    let bird = l.add_keyword(&["Animals".into(), "Birds".into()]).unwrap();
    l.tag(&photos[1..3], bird, true);
    let trip = l.add_collection("Trip", None, Kind::Set);
    let best = l.add_collection("Best", Some(trip), Kind::Manual(Default::default()));
    l.collect(best, &photos[..3], true);
    let rules = Rules { any: false, rules: vec![Field::Rating.rule()] };
    l.add_collection("Rated", Some(trip), Kind::Smart(rules));
    let stack = l.make_stack(&photos[6..9]).unwrap();
    l.open_stack(stack, true);
    l.copy_photo(photos[0]);
    l.change(photos[9], |p| p.removed = true);
    l.set_setting("last_import", "7");
    l.set_looked(l.photo(photos[4]).unwrap().file, looked(Some(35), 1));
    let settings = Settings { exposure: 1.5, ..Default::default() };
    let history = History::new("Original", settings.clone()).to_record();
    let edit = Edit { settings: settings.clone(), snapshots: Vec::new() };
    l.save_edit(photos[2], look_of(&settings, false), edit, history);
    (l, photos)
}

fn open(folder: &Path) -> Opened {
    Catalog::open(folder, |e| panic!("{e}")).unwrap()
}

#[test]
fn the_catalog_reads_back_as_it_was() {
    let scratch = Scratch::new("round-trip");
    let (mut library, photos) = busy();
    let opened = open(&scratch.0);
    assert!(opened.notice.is_none());
    opened.catalog.write(std::mem::take(&mut library.writes));
    drop(opened);
    let again = open(&scratch.0);
    assert_eq!(everything(&again.library), everything(&library));
    let edits = again.catalog.edits().unwrap();
    let (edit, history) = edits.read(photos[2]).unwrap().unwrap();
    assert_eq!((edit.settings.exposure, history.is_some()), (1.5, true));
    assert!(edits.read(photos[3]).unwrap().is_none());
    // New things get numbers that were never used.
    let mut library = again.library;
    let new = library.add_file(&arrival("/p/new.CR3", 99), 8).unwrap().photo();
    assert!(!photos.contains(&new));
}

#[test]
fn a_copy_starts_with_the_edit_of_the_original() {
    let scratch = Scratch::new("copy-edit");
    let (mut library, photos) = busy();
    let opened = open(&scratch.0);
    let copy = library.copy_photo(photos[2]).unwrap();
    opened.catalog.write(std::mem::take(&mut library.writes));
    let (done, saved) = channel();
    opened.catalog.write(vec![Write::Sync(done)]);
    saved.recv().unwrap();
    let edits = opened.catalog.edits().unwrap();
    assert_eq!(edits.read(copy).unwrap(), edits.read(photos[2]).unwrap());
    let (new, old) = (library.photo(copy).unwrap(), library.photo(photos[2]).unwrap());
    assert_eq!((new.copy, new.look, new.file), (1, old.look, old.file));
}

#[test]
fn every_kind_of_step_can_be_undone_and_redone() {
    let (mut l, photos) = busy();
    let bird = l.keywords().find(|k| k.name == "Birds").unwrap().clone();
    let trip = l.collections().find(|c| c.name == "Trip").unwrap().clone();
    let stack = l.photo(photos[6]).unwrap().stack.unwrap();
    type Change = Box<dyn FnOnce(&mut Library)>;
    let p = photos.clone();
    let changes: Vec<(&str, Change)> = vec![
        (
            "rate",
            Box::new({
                let p = p.clone();
                move |l| l.change_all(&p, |p| p.rating = 2)
            }),
        ),
        (
            "remove",
            Box::new({
                let p = p.clone();
                move |l| l.change_all(&p[..5], |p| p.removed = true)
            }),
        ),
        (
            "drop keyword",
            Box::new({
                let id = bird.parent.unwrap();
                move |l| l.remove_keyword(id)
            }),
        ),
        (
            "rename keyword",
            Box::new({
                let new = Keyword { name: "Manu".into(), ..bird.clone() };
                move |l| l.change_keyword(new)
            }),
        ),
        (
            "drop set",
            Box::new({
                let id = trip.id;
                move |l| l.remove_collection(id)
            }),
        ),
        (
            "rename set",
            Box::new({
                let new = Collection { name: "Holiday".into(), ..trip.clone() };
                move |l| l.change_collection(new)
            }),
        ),
        (
            "collect",
            Box::new({
                let p = p.clone();
                move |l| l.collect(QUICK, &p[2..6], true)
            }),
        ),
        (
            "stack",
            Box::new({
                let p = p.clone();
                move |l| {
                    l.make_stack(&[p[0], p[6]]);
                }
            }),
        ),
        (
            "unstack",
            Box::new({
                let p = p.clone();
                move |l| l.unstack(&p[7..9])
            }),
        ),
        (
            "top",
            Box::new({
                let p = p.clone();
                move |l| l.to_top(p[8])
            }),
        ),
        ("close", Box::new(move |l| l.open_stack(stack, false))),
    ];
    for (name, change) in changes {
        let before = everything(&l);
        let step = l.step(name, change).unwrap_or_else(|| panic!("{name} did nothing"));
        let after = everything(&l);
        assert_ne!(before, after, "{name}");
        let redo = l.swap(step);
        assert_eq!(everything(&l), before, "undoing {name}");
        let undo = l.swap(redo);
        assert_eq!(everything(&l), after, "redoing {name}");
        l.swap(undo);
        assert_eq!(everything(&l), before, "undoing {name} again");
    }
    // What was written along the way adds up to the same.
    let scratch = Scratch::new("undo");
    let opened = open(&scratch.0);
    opened.catalog.write(std::mem::take(&mut l.writes));
    drop(opened);
    assert_eq!(everything(&open(&scratch.0).library), everything(&l));
}

#[test]
fn undoing_a_step_does_not_touch_edits_made_since() {
    let (mut l, photos) = library(2);
    let step = l.step("Rate", |l| l.change(photos[0], |p| p.rating = 5)).unwrap();
    let settings = Settings { exposure: 1.0, ..Default::default() };
    let edit = Edit { settings: settings.clone(), snapshots: Vec::new() };
    l.save_edit(photos[0], look_of(&settings, false), edit, Default::default());
    l.swap(step);
    let photo = l.photo(photos[0]).unwrap();
    assert_eq!((photo.rating, photo.look, photo.saved), (0, look_of(&settings, false), true));
    // A copy that is undone is only put away, so its edit is still there.
    let mut copy = None;
    let step = l.step("Copy", |l| copy = l.copy_photo(photos[1])).unwrap();
    let redo = l.swap(step);
    assert_eq!(l.live().count(), 2);
    l.swap(redo);
    assert!(!l.photo(copy.unwrap()).unwrap().removed);
    assert!(l.step("Nothing", |l| l.change(photos[0], |p| p.rating = 0)).is_none());
}

#[test]
fn undoing_an_old_step_leaves_alone_what_was_done_after_it() {
    let (mut l, p) = library(4);
    let word = |l: &mut Library, name: &str| l.add_keyword(&[name.into()]).unwrap();
    let own = word(&mut l, "Own");
    let mut sea = None;
    let step = l.step("Workflow", |l| {
        sea = Some(word(l, "Sea"));
        l.change_all(&p, |p| (p.rating, p.label) = (3, Label::Green));
        l.tag(&p, sea.unwrap(), true);
        l.collect(QUICK, &p, true);
    });
    let step = step.unwrap();
    let sea = sea.unwrap();
    // Afterwards one gets other stars and another keyword, and one more photo
    // is collected by hand.
    l.change(p[0], |p| p.rating = 5);
    l.tag(&p[..1], own, true);
    let more = l.copy_photo(p[3]).unwrap();
    l.collect(QUICK, &[more], true);
    let mut partly = step.clone();
    assert_eq!(partly.photos().collect::<HashSet<_>>(), p.iter().copied().collect());
    let redo = l.swap(step);
    let first = l.photo(p[0]).unwrap();
    assert_eq!((first.rating, first.label, &first.keywords[..]), (5, Label::None, &[own][..]));
    let second = l.photo(p[1]).unwrap();
    assert_eq!((second.rating, second.label, second.keywords.len()), (0, Label::None, 0));
    let items = |l: &Library| l.collection(QUICK).unwrap().items().unwrap().clone();
    assert_eq!(items(&l), [more].into());
    // The copy was made of a photo that had the keyword, so that is still there.
    assert!(l.keyword(sea).is_some());
    // Doing it again goes just as far.
    l.swap(redo);
    assert_eq!((l.photo(p[0]).unwrap().rating, l.photo(p[1]).unwrap().rating), (5, 3));
    assert_eq!(items(&l).len(), 5);
    // Photos can be left as they are altogether.
    partly.leave_out(&[p[0], p[1]].into());
    l.swap(partly);
    let stars = [0, 1, 2, 3].map(|i: usize| l.photo(p[i]).unwrap().rating);
    assert_eq!((stars, items(&l)), ([5, 3, 0, 0], [p[0], p[1], more].into()));
}

#[test]
fn nothing_can_be_put_inside_itself() {
    let (mut l, _) = library(1);
    let outer = l.add_keyword(&["a".into()]).unwrap();
    let inner = l.add_keyword(&["a".into(), "b".into(), "c".into()]).unwrap();
    let keyword = l.keyword(outer).unwrap().clone();
    l.change_keyword(Keyword { parent: Some(inner), ..keyword.clone() });
    assert_eq!(l.keyword(outer), Some(&keyword));
    // A single word finds it wherever it is, whatever the case.
    assert_eq!(l.add_keyword(&["C".into()]), Some(inner));
    let set = l.add_collection("a", None, Kind::Set);
    let within = l.add_collection("b", Some(set), Kind::Set);
    let set = l.collection(set).unwrap().clone();
    l.change_collection(Collection { parent: Some(within), ..set.clone() });
    assert_eq!(l.collection(set.id), Some(&set));
    l.remove_collection(QUICK);
    assert!(l.collection(QUICK).is_some());
}

#[test]
fn photos_are_listed_by_source_filter_and_order() {
    let (mut l, photos) = busy();
    let list = |l: &Library, query: &Query| l.list(query).photos;
    let all = Query::default();
    // Nine photos and a copy; one was removed.
    assert_eq!(l.list(&all).unfiltered, 10);
    let folder = |path: &str, subfolders| Query {
        source: Source::Folder(path.into()),
        subfolders,
        ..Query::default()
    };
    assert_eq!(list(&l, &folder("/p/a", false)).len(), 6);
    assert_eq!(list(&l, &folder("/p/a", true)).len(), 10);
    assert_eq!(list(&l, &folder("/p", false)).len(), 0);

    let sorted = |by, descending| Query { sort: Sort { by, descending }, ..Query::default() };
    // The newest photo is the last in its stack, which stays in its own order.
    assert_eq!(list(&l, &sorted(SortBy::Taken, true))[..4], [6, 7, 8, 5].map(|i| photos[i]));
    assert_eq!(l.photo(list(&l, &sorted(SortBy::Rating, true))[0]).unwrap().rating, 4);
    assert_eq!(list(&l, &sorted(SortBy::Edited, true))[0], photos[2]);

    let filter = |filter| Query { filter, ..Query::default() };
    let found = |text: &str| list(&l, &filter(Filter { text: text.into(), ..Default::default() }));
    assert_eq!(found("birds KŌWHAI"), [photos[1]]);
    assert_eq!(found("img_0004"), [photos[3]]);
    assert_eq!(found("birds nothing").len(), 0);
    let stars = Filter { stars: 4, ..Default::default() };
    assert_eq!(list(&l, &filter(stars)).len(), 5);
    let picked = Filter { flags: [Flag::Picked].into(), ..Default::default() };
    assert_eq!(list(&l, &filter(picked)).len(), 2);
    let edited = Filter { edited: Some(true), ..Default::default() };
    assert_eq!(list(&l, &filter(edited)), [photos[2]]);

    // Choosing a camera narrows down the lenses and ISO values, not the dates.
    let canon = Value::Name("Canon EOS M50 Mark II".into());
    let columns = [(Column::Camera, [canon].into())].into();
    let query = filter(Filter { columns, ..Default::default() });
    let counts = l.columns(&query);
    // Nine days in two months.
    assert_eq!((counts[0].len(), counts[1].len(), counts[3].len()), (11, 2, 4));
    assert_eq!(list(&l, &query).len(), 4);
    assert_eq!(Column::Aperture.value_label(&l, &counts[4][0].0), "f/2.8");

    // A closed stack shows only its top photo.
    let stack = l.photo(photos[6]).unwrap().stack.unwrap();
    assert_eq!(l.list(&all).stacks[&photos[7]], InStack { place: 2, count: 3, open: true });
    l.open_stack(stack, false);
    let closed = l.list(&all);
    assert_eq!((closed.photos.len(), closed.unfiltered), (8, 10));
    assert_eq!(closed.stacks[&photos[6]], InStack { place: 1, count: 3, open: false });

    let trip = l.collections().find(|c| c.name == "Trip").unwrap().id;
    assert_eq!(l.count(&Source::Collection(trip)), 5);
    assert_eq!(l.count(&Source::LastImport), 10);
}

#[test]
fn photos_are_found_by_their_folder() {
    let mut l = Library::default();
    l.finish_loading();
    let mut add = |path: &str, seed| l.add_file(&arrival(path, seed), 7).unwrap().photo();
    let harbour = add("/p/Harbour 2026/Edit/x1.CR3", 1);
    let beach = add("/p/Beach/Edit/x2.CR3", 2);
    let found = |text: &str| {
        let filter = Filter { text: text.into(), ..Default::default() };
        l.list(&Query { filter, ..Query::default() }).photos
    };
    assert_eq!((found("harbour"), found("beach x2")), (vec![harbour], vec![beach]));
    assert_eq!(found("edit").len(), 2);
    assert_eq!(found("harbour beach").len(), 0);
}

#[test]
fn many_days_are_folded_into_their_months() {
    // From 29 May 2026 on, one a day.
    let (l, _) = library(50);
    let dates = |query: &Query| -> Vec<String> {
        let counts = &l.columns(query)[0];
        counts.iter().map(|(v, n)| format!("{}: {n}", Column::Date.value_label(&l, v))).collect()
    };
    assert_eq!(dates(&Query::default()), ["Jul 2026: 17", "Jun 2026: 30", "May 2026: 3"]);
    // The days of a month that was chosen are there to choose from.
    let (may, _) = l.columns(&Query::default())[0][2].clone();
    let columns = [(Column::Date, [may].into())].into();
    let query = Query { filter: Filter { columns, ..Default::default() }, ..Query::default() };
    assert_eq!(l.list(&query).photos.len(), 3);
    let days = dates(&query);
    assert_eq!((days.len(), days[3].as_str()), (6, "31 May 2026: 1"));
    // Photos are found by typing a date as well.
    let found = |text: &str| {
        let filter = Filter { text: text.into(), ..Default::default() };
        l.list(&Query { filter, ..Query::default() }).photos.len()
    };
    let counts =
        ["may", "June 2026", "31 may", "may 31, 2026", "2026-06", "2026-07-04", "2025", "mayor"];
    assert_eq!(counts.map(found), [3, 30, 1, 1, 30, 1, 0, 0]);
    // The files are called IMG_0000 to IMG_0049, so many have a 15 or a 5 in their name.
    assert_eq!(["15 june", "jun 5", "5 june 2025", "0005 jun"].map(found), [1, 1, 0, 1]);
    // Within one month, days are enough.
    let few = library(3).0.columns(&Query::default())[0].clone();
    assert!(few.iter().all(|(value, _)| matches!(value, Value::Number(_))));
}

#[test]
fn years_hold_their_months_when_there_are_many() {
    let mut l = Library::default();
    l.finish_loading();
    // One photo in every month from January 2023 until June 2026.
    for i in 0..42_u8 {
        let mut new = arrival(&format!("/p/{i}.CR3"), i);
        new.facts.taken =
            Some(Civil::date(2023 + i32::from(i / 12), u32::from(i % 12) + 1, 3).seconds());
        l.add_file(&new, 7);
    }
    let dates = |wanted: &[Value]| -> Vec<String> {
        let chosen = wanted.iter().cloned().collect::<BTreeSet<_>>();
        let columns =
            if chosen.is_empty() { BTreeMap::new() } else { [(Column::Date, chosen)].into() };
        let query = Query { filter: Filter { columns, ..Default::default() }, ..Query::default() };
        let counts = &l.columns(&query)[0];
        counts.iter().map(|(v, n)| format!("{}: {n}", Column::Date.value_label(&l, v))).collect()
    };
    assert_eq!(dates(&[]), ["2026: 6", "2025: 12", "2024: 12", "2023: 12"]);
    let open = dates(&[Value::Year(2026)]);
    assert_eq!(
        (open.len(), &open[..3]),
        (10, &["2026: 6", "Jun 2026: 1", "May 2026: 1"].map(String::from)[..])
    );
    let deeper = dates(&[Value::Month(2026 * 12 + 4)]);
    assert_eq!(deeper[2..5], ["May 2026: 1", "3 May 2026: 1", "Apr 2026: 1"].map(String::from));
}

#[test]
fn smart_collections_follow_their_rules() {
    let (l, photos) = busy();
    let matching = |any, rules: &[(Field, Test, &str)]| {
        let rule = |(field, test, value): &(Field, Test, &str)| Rule {
            field: *field,
            test: *test,
            value: (*value).into(),
        };
        let rules = Rules { any, rules: rules.iter().map(rule).collect() };
        let suits = rules.matcher(&l);
        let mut found: Vec<_> =
            l.live().filter(|(p, f)| p.copy == 0 && suits(p, f)).map(|(p, _)| p.id).collect();
        found.sort();
        found
    };
    use Field as F;
    use Test as T;
    assert_eq!(matching(false, &[(F::Rating, T::AtLeast, "4")]), photos[..4]);
    assert_eq!(matching(false, &[(F::Keyword, T::Is, "animals")]), photos[1..3]);
    assert_eq!(matching(false, &[(F::Text, T::Contains, "tūī")]), [photos[1]]);
    assert_eq!(matching(false, &[(F::Folder, T::Contains, "a/b")]), photos[5..9]);
    assert_eq!(matching(false, &[(F::Edited, T::Is, "Yes")]), [photos[2]]);
    assert_eq!(matching(false, &[(F::Iso, T::AtMost, "200")]), photos[..2]);
    assert_eq!(matching(false, &[(F::Aperture, T::Is, "f/2.8")]).len(), 9);
    assert_eq!(matching(false, &[(F::Label, T::IsNot, "Blue")]), photos[1..9]);
    let day = time::Civil::from_seconds(facts(3).taken.unwrap()).day_text();
    assert_eq!(matching(false, &[(F::Taken, T::Is, &day)]), [photos[2]]);
    assert_eq!(matching(false, &[(F::Taken, T::AtMost, &day)]), photos[..3]);
    assert_eq!(matching(false, &[(F::Taken, T::Is, "1999")]).len(), 0);
    let both = [(F::Rating, T::AtLeast, "4"), (F::Flag, T::Is, "Picked")];
    assert_eq!((matching(false, &both).len(), matching(true, &both).len()), (1, 4));
    // Unfinished rules are left out, and no rules at all match nothing.
    assert_eq!(matching(false, &[(F::Name, T::Contains, " ")]).len(), 0);
    let half = [(F::Rating, T::AtLeast, "4"), (F::Iso, T::Is, "abc")];
    assert_eq!(matching(false, &half).len(), 4);
}

#[test]
fn folders_are_shown_as_a_tree() {
    let (mut l, _) = library(4);
    l.add_file(&arrival("/q/IMG_1.CR3", 50), 7);
    let rows = |open: &[&str]| -> Vec<(String, usize, usize)> {
        let open = open.iter().map(PathBuf::from).collect();
        l.folder_rows(&open).into_iter().map(|r| (r.name, r.depth, r.photos)).collect()
    };
    let row = |name: &str, depth, photos| (name.to_owned(), depth, photos);
    assert_eq!(rows(&[]), [row("a", 0, 4), row("q", 0, 1)]);
    assert_eq!(rows(&["/p/a"]), [row("a", 0, 4), row("b", 1, 2), row("q", 0, 1)]);
}

#[test]
fn moved_files_and_folders_keep_their_notes() {
    let (mut l, photos) = busy();
    let file = l.file_of(photos[0]).unwrap().id;
    l.set_missing([file], true);
    // The same photo turns up under another name.
    let found = l.add_file(&arrival("/elsewhere/renamed.CR3", 1), 9).unwrap();
    assert_eq!(found, Added::Known(photos[0]));
    assert_eq!(l.path(photos[0]).unwrap(), Path::new("/elsewhere/renamed.CR3"));
    assert_eq!(l.at(Path::new("/elsewhere/renamed.CR3")), Some(photos[0]));
    assert_eq!(l.at(Path::new("/p/a/IMG_0001.CR3")), None);
    assert_eq!(l.photo(photos[0]).unwrap().rating, 4);
    // While the first is there, another copy of it is a photo of its own.
    assert!(matches!(l.add_file(&arrival("/x/2.CR3", 2), 9), Some(Added::New(_))));
    // Adding a photo that was removed brings it back.
    assert_eq!(l.add_file(&arrival("/p/a/b/IMG_0010.CR3", 10), 9), Some(Added::Known(photos[9])));
    assert!(!l.photo(photos[9]).unwrap().removed);

    l.move_folder(Path::new("/p/a"), Path::new("/moved"));
    assert_eq!(l.path(photos[1]).unwrap(), Path::new("/moved/IMG_0002.CR3"));
    assert_eq!(l.path(photos[8]).unwrap(), Path::new("/moved/b/IMG_0009.CR3"));
    // Onto a folder that is known already.
    l.move_folder(Path::new("/x"), Path::new("/moved/b"));
    assert!(l.at(Path::new("/moved/b/2.CR3")).is_some());
    assert!(l.folder_id(Path::new("/x")).is_none());
}

#[test]
fn a_damaged_catalog_is_replaced_by_its_backup() {
    let scratch = Scratch::new("damaged");
    let (mut library, _) = busy();
    let opened = open(&scratch.0);
    assert!(back_up(opened.catalog.path(), false).unwrap().is_none(), "there is nothing in it");
    opened.catalog.write(std::mem::take(&mut library.writes));
    let (done, saved) = channel();
    opened.catalog.write(vec![Write::Sync(done)]);
    saved.recv().unwrap();
    // While it is open and in use.
    let path = opened.catalog.path().to_owned();
    assert!(back_up(&path, false).unwrap().is_some());
    assert!(back_up(&path, false).unwrap().is_none(), "one a day is enough");
    // As if the app was killed: changes that are only in the log so far.
    let log = std::fs::read(scratch.0.join("catalog.db-wal")).unwrap();
    assert!(log.len() > 4096);
    drop(opened);

    let mut bytes = std::fs::read(&path).unwrap();
    bytes[..5000].fill(0x5a);
    std::fs::write(&path, &bytes).unwrap();
    // The first page is whole in the log, so that is damaged too.
    let mut log = log;
    log[..4200].fill(0x5a);
    std::fs::write(scratch.0.join("catalog.db-wal"), &log).unwrap();
    let again = open(&scratch.0);
    assert!(again.notice.unwrap().contains("backup from"));
    assert_eq!(everything(&again.library), everything(&library));
    drop(again.catalog);
    let files = std::fs::read_dir(&scratch.0).unwrap().flatten().map(|e| e.path());
    let mut kept: Vec<_> = files.filter(|p| p.to_string_lossy().contains("damaged ")).collect();
    kept.sort();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), bytes);
    assert_eq!(std::fs::read(&kept[1]).unwrap(), log);

    // An empty file is no new catalog if there are backups.
    std::fs::write(&path, b"").unwrap();
    let again = open(&scratch.0);
    assert!(again.notice.unwrap().contains("backup from"));
    assert_eq!(everything(&again.library), everything(&library));
}

#[test]
fn a_catalog_can_only_be_open_once() {
    let scratch = Scratch::new("lock");
    let first = open(&scratch.0);
    let second = Catalog::open(&scratch.0, |_| ()).err().unwrap();
    assert!(second.to_string().contains("already open"));
    drop(first);
    open(&scratch.0);
}

fn start(plan: ImportPlan, data: &Path, library: &Library) -> (ImportJob, Receiver<ImportEvent>) {
    let old = Arc::new(OldEdits::open(data.join("edits")));
    let reader = Reader { old };
    let (sender, events) = channel();
    let report = move |event| sender.send(event).unwrap();
    (ImportJob::start(plan, data, library.known(), reader, report).unwrap(), events)
}

/// Runs an import to its end, and returns how many were new, how many were
/// known, and what went wrong.
fn import(plan: ImportPlan, data: &Path, library: &mut Library) -> (usize, usize, Vec<String>) {
    let (job, events) = start(plan, data, library);
    loop {
        match events.recv_timeout(Duration::from_secs(20)).unwrap() {
            ImportEvent::Arrived(arrivals, saved) => {
                for arrival in &arrivals {
                    library.add_file(arrival, job.plan.id);
                }
                if let Some(saved) = saved {
                    saved.send(()).unwrap();
                }
            }
            ImportEvent::Arranged(all) => library.arrange(&all),
            ImportEvent::Progress { .. } => {}
            ImportEvent::Finished { added, known, problems, .. } => {
                return (added, known, problems.into_iter().map(|p| p.1).collect());
            }
        }
    }
}

/// A made-up card with four photos from two days and a damaged one.
fn card(scratch: &Scratch) -> Vec<PathBuf> {
    let mut files: Vec<_> = (1..=4)
        .map(|seed| {
            let taken = format!("2026:12:{:02} 10:25:01", 23 + seed / 3);
            let sample = Sample { seed, taken, ..Default::default() };
            scratch.file(&format!("card/DCIM/IMG_000{seed}.DNG"), &sample.dng())
        })
        .collect();
    files.push(scratch.file("card/DCIM/IMG_0005.DNG", b"damaged"));
    files
}

#[test]
fn copying_from_a_card_sorts_photos_by_date() {
    let scratch = Scratch::new("copy");
    let files = card(&scratch);
    let sidecar = Notes { rating: Some(3), ..Default::default() }.write_into(None).unwrap();
    scratch.file("card/DCIM/IMG_0002.xmp", sidecar.as_bytes());
    let plan = ImportPlan {
        id: 5,
        files: files.clone(),
        into: scratch.0.join("Photos"),
        backup: Some(scratch.0.join("Second")),
        naming: "{date}-{number}".into(),
        first: 1,
        skip_known: true,
        ..Default::default()
    };
    let (mut library, _) = library(0);
    let (added, known, problems) = import(plan.clone(), &scratch.0, &mut library);
    assert_eq!((added, known, problems.len()), (4, 0, 1));
    let second = library.at(&scratch.0.join("Photos/2026/2026-12-23/2026-12-23-0002.DNG")).unwrap();
    assert_eq!(library.photo(second).unwrap().rating, 3);
    for place in ["Photos", "Second"] {
        let path = scratch.0.join(place).join("2026/2026-12-24/2026-12-24-0003.DNG");
        assert_eq!(std::fs::read(path).unwrap(), std::fs::read(&files[2]).unwrap());
    }
    assert!(scratch.0.join("Photos/2026/2026-12-23/2026-12-23-0002.xmp").exists());
    assert!(files.iter().all(|f| f.exists()) && unfinished(&scratch.0).is_empty());
    // Nothing twice, and nothing left half done.
    assert_eq!(import(plan.clone(), &scratch.0, &mut library).1, 4);
    let found = find_photos(&scratch.0.join("Photos"), &|| false).unwrap().photos;
    assert_eq!(found.len(), 4);
    // Unless asked for, and then without replacing anything that differs.
    let other = Sample { seed: 77, ..Default::default() }.dng();
    std::fs::write(&found[0], &other).unwrap();
    let again = ImportPlan { skip_known: false, ..plan };
    import(again, &scratch.0, &mut library);
    assert_eq!(std::fs::read(&found[0]).unwrap(), other);
    let found = find_photos(&scratch.0.join("Photos"), &|| false).unwrap().photos;
    assert_eq!(found.len(), 5);
    assert!(scratch.0.join("Photos/2026/2026-12-23/2026-12-23-0003.DNG").exists());
}

#[test]
fn numbers_go_on_with_the_next_card_of_a_job() {
    let scratch = Scratch::new("job");
    let files = card(&scratch);
    let plan = |id: i64, files: &[PathBuf]| ImportPlan {
        id,
        files: files.to_vec(),
        into: scratch.0.join("Photos"),
        layout: Layout::Day,
        naming: "{job}-{number}".into(),
        job: " Smith/Lee ".into(),
        first: 1,
        skip_known: true,
        ..Default::default()
    };
    let (mut library, _) = library(0);
    import(plan(5, &files[..2]), &scratch.0, &mut library);
    let sample = Sample { seed: 9, taken: "2026:12:23 18:00:00".into(), ..Default::default() };
    let second = scratch.file("card2/IMG_0001.DNG", &sample.dng());
    // Its last photo was copied before the app went away, but is in no catalog yet.
    std::fs::create_dir_all(scratch.0.join("Photos/2026-12-24")).unwrap();
    std::fs::copy(&files[3], scratch.0.join("Photos/2026-12-24/Smith_Lee-0005.DNG")).unwrap();
    import(plan(6, &[second, files[2].clone(), files[3].clone()]), &scratch.0, &mut library);
    let mut found = find_photos(&scratch.0.join("Photos"), &|| false).unwrap().photos;
    found.sort();
    let name = |p: &PathBuf| p.strip_prefix(scratch.0.join("Photos")).unwrap().to_owned();
    let names = found.iter().map(name).collect::<Vec<_>>();
    // No number is there twice, even in different folders.
    let expected = [
        "2026-12-23/Smith_Lee-0001.DNG",
        "2026-12-23/Smith_Lee-0002.DNG",
        "2026-12-23/Smith_Lee-0003.DNG",
        "2026-12-24/Smith_Lee-0004.DNG",
        "2026-12-24/Smith_Lee-0005.DNG",
    ];
    assert_eq!(names, expected.map(PathBuf::from));
}

#[test]
fn numbers_are_set_aside_only_while_a_job_is_being_copied() {
    let around = |job: &str| (PathBuf::from("/set aside"), format!("{job}-"), String::new());
    let mut elsewhere = SetAside::default();
    assert_eq!(elsewhere.take(around("Lee"), 1, 50), 1);
    let (mut one, mut two) = (SetAside::default(), SetAside::default());
    assert_eq!(one.take(around("Smith"), 1, 10), 1);
    assert_eq!(two.take(around("Smith"), 1, 5), 11);
    assert_eq!(one.take(around("Smith"), 11, 3), 16);
    drop(one);
    assert_eq!(two.take(around("Smith"), 16, 1), 19, "the other card still counts");
    drop(two);
    // Whatever else is going on, only what is on disk counts from here.
    assert_eq!(SetAside::default().take(around("Smith"), 4, 1), 4);
}

#[test]
fn numbers_of_a_card_run_on_from_day_to_day() {
    let scratch = Scratch::new("two-days");
    let photo = |n: u32| {
        let taken = format!("2026:12:{} 12:00:{n:02}", if n < 4 { 24 } else { 25 });
        let sample = Sample { seed: n as _, taken, ..Default::default() };
        scratch.file(&format!("card/IMG_{n:04}.DNG"), &sample.dng())
    };
    let files: Vec<PathBuf> = (1..=6).map(photo).collect();
    for (round, taken) in [None, Some("Lee-0005.DNG"), Some("")].into_iter().enumerate() {
        let into = scratch.0.join(format!("Photos {round}"));
        // As if another card had put one there just now.
        match taken {
            None => {}
            // Or this one had copied two, and was cut short before the catalog knew.
            Some("") => (2..4).for_each(|n| {
                let copy = format!("Photos {round}/2026-12-24/Lee-{n:04}.DNG");
                scratch.file(&copy, &std::fs::read(&files[n - 1]).unwrap());
            }),
            Some(name) => {
                scratch.file(&format!("Photos {round}/2026-12-25/{name}"), b"another");
            }
        }
        let files = if round == 2 { files[1..].to_vec() } else { files.clone() };
        let plan = ImportPlan {
            id: round as i64 + 40,
            files,
            into,
            layout: Layout::Day,
            naming: "{job}-{number}".into(),
            job: "Lee".into(),
            first: 1,
            ..Default::default()
        };
        let (library, _) = library(0);
        let (_, events) = start(plan, &scratch.0, &library);
        let mut names = Vec::new();
        loop {
            match events.recv_timeout(Duration::from_secs(20)).unwrap() {
                ImportEvent::Arrived(arrivals, _) => names.extend(
                    arrivals
                        .iter()
                        .map(|a| a.path.file_stem().unwrap().to_str().unwrap().to_owned()),
                ),
                ImportEvent::Finished { problems, .. } => break assert!(problems.is_empty()),
                ImportEvent::Progress { .. } | ImportEvent::Arranged(_) => {}
            }
        }
        let expected = match round {
            0 => vec![1, 2, 3, 4, 5, 6],
            1 => vec![1, 2, 3, 4, 6, 7],
            _ => vec![2, 3, 4, 5, 6],
        };
        let expected: Vec<_> = expected.iter().map(|n| format!("Lee-{n:04}")).collect();
        assert_eq!(names, expected);
    }
}

#[test]
fn two_cards_of_a_job_can_be_copied_at_once() {
    let scratch = Scratch::new("two-cards");
    let card = |card: u32| -> Vec<PathBuf> {
        let photo = |n: u32| {
            let taken = format!("2026:12:24 1{card}:00:{n:02}");
            let sample = Sample { seed: (card * 100 + n) as _, taken, ..Default::default() };
            scratch.file(&format!("card{card}/IMG_{n:04}.DNG"), &sample.dng())
        };
        (1..=20).map(photo).collect()
    };
    let cards = [card(1), card(2)];
    // By job, where the numbers go on, and by the camera's names, which are the same.
    for (round, naming) in ["{job}-{number}", "{name}"].into_iter().enumerate() {
        let into = scratch.0.join(format!("Photos {round}"));
        let backup = scratch.0.join(format!("Second {round}"));
        let plan = |which: usize| ImportPlan {
            id: (round * 2 + which) as i64 + 20,
            files: cards[which].clone(),
            into: into.clone(),
            backup: Some(backup.clone()),
            layout: Layout::Day,
            naming: naming.into(),
            job: "Smith".into(),
            first: 1,
            ..Default::default()
        };
        let (library, _) = library(0);
        let both = [0, 1].map(|which| start(plan(which), &scratch.0, &library));
        let mut names = [Vec::new(), Vec::new()];
        for (which, (_, events)) in both.iter().enumerate() {
            loop {
                match events.recv_timeout(Duration::from_secs(20)).unwrap() {
                    ImportEvent::Arrived(arrivals, _) => {
                        names[which].extend(arrivals.into_iter().map(|a| a.path));
                    }
                    ImportEvent::Finished { problems, .. } => {
                        assert!(problems.is_empty(), "{problems:?}");
                        break;
                    }
                    ImportEvent::Progress { .. } | ImportEvent::Arranged(_) => {}
                }
            }
        }
        // Every photo is there twice, whole and by itself.
        for (which, names) in names.iter().enumerate() {
            assert_eq!(names.len(), 20);
            for (copy, original) in names.iter().zip(&cards[which]) {
                assert_eq!(std::fs::read(copy).unwrap(), std::fs::read(original).unwrap());
            }
        }
        for folder in [&into, &backup] {
            let all = std::fs::read_dir(folder.join("2026-12-24")).unwrap();
            assert_eq!(all.count(), 40, "nothing else is left over");
        }
        if round == 0 {
            // Those of one card follow each other.
            for names in &names {
                let number = |p: &PathBuf| -> usize {
                    let stem = p.file_stem().unwrap().to_str().unwrap();
                    stem.strip_prefix("Smith-").unwrap().parse().unwrap()
                };
                let numbers: Vec<_> = names.iter().map(number).collect();
                assert!(numbers.windows(2).all(|n| n[1] == n[0] + 1), "{numbers:?}");
            }
        }
    }
}

#[test]
fn originals_are_deleted_only_once_their_copies_are_safe() {
    let scratch = Scratch::new("move");
    let files = card(&scratch);
    let plan = ImportPlan {
        id: 6,
        files: files.clone(),
        handling: Handling::Move,
        into: scratch.0.join("Photos"),
        layout: Layout::OneFolder,
        ..Default::default()
    };
    // The app goes away before anything has been written.
    let (mut library, _) = library(0);
    let (job, events) = start(plan.clone(), &scratch.0, &library);
    loop {
        match events.recv_timeout(Duration::from_secs(20)).unwrap() {
            ImportEvent::Arrived(_, saved) => drop(saved),
            ImportEvent::Finished { .. } => break,
            ImportEvent::Progress { .. } | ImportEvent::Arranged(_) => {}
        }
    }
    drop(job);
    assert!(files.iter().all(|f| f.exists()));
    let left = unfinished(&scratch.0);
    assert_eq!(left, [plan]);
    // Carrying on finds the copies that were made, and makes no more.
    let (added, _, problems) = import(left[0].clone(), &scratch.0, &mut library);
    assert_eq!((added, problems.len()), (4, 1));
    assert_eq!(files.iter().filter(|f| f.exists()).count(), 1, "only the damaged one stays");
    let found = find_photos(&scratch.0.join("Photos"), &|| false).unwrap().photos;
    assert_eq!(found.len(), 4);
    assert!(unfinished(&scratch.0).is_empty());

    // Moving photos to where they already are must not delete them.
    let plan = ImportPlan {
        id: 7,
        files: found.clone(),
        handling: Handling::Move,
        into: scratch.0.join("Photos/../Photos"),
        layout: Layout::OneFolder,
        ..Default::default()
    };
    import(plan, &scratch.0, &mut library);
    assert!(found.iter().all(|f| f.exists()));
}

#[test]
fn adding_leaves_files_where_they_are_and_carries_old_edits_over() {
    let scratch = Scratch::new("add");
    let files = card(&scratch);
    let id = ContentId::of(&files[1]).unwrap();
    let old = br#"{"format": 2, "process": 2, "photo": "x", "settings": {"exposure": 0.75}}"#;
    scratch.file(&format!("edits/{id}.json"), old);
    let notes = Notes { edit: Some(Default::default()), rating: Some(2), ..Default::default() };
    let sidecar = notes.write_into(None).unwrap();
    scratch.file("card/DCIM/IMG_0003.xmp", sidecar.as_bytes());
    let plan =
        ImportPlan { id: 8, files: files.clone(), handling: Handling::Add, ..Default::default() };
    let (mut library, _) = library(0);
    let (added, known, problems) = import(plan.clone(), &scratch.0, &mut library);
    assert_eq!((added, known, problems.len()), (4, 0, 1));
    assert_eq!(import(plan, &scratch.0, &mut library).1, 4);
    let photo = library.photo(library.at(&files[1]).unwrap()).unwrap();
    let settings = Settings { exposure: 0.75, ..Default::default() };
    assert_eq!((photo.saved, photo.look), (true, look_of(&settings, false)));
    let photo = library.photo(library.at(&files[2]).unwrap()).unwrap();
    assert_eq!((photo.saved, photo.look, photo.rating), (true, 0, 2));
    let edits = library.writes.iter().filter(|w| matches!(w, Write::Edit(..))).count();
    assert_eq!(edits, 2);
}

#[test]
fn an_import_can_be_cancelled() {
    let scratch = Scratch::new("cancel");
    let files: Vec<_> = (0..60)
        .map(|seed| {
            let sample = Sample { seed, ..Default::default() };
            scratch.file(&format!("card/{seed}.DNG"), &sample.dng())
        })
        .collect();
    let plan = ImportPlan { id: 9, files, into: scratch.0.join("Photos"), ..Default::default() };
    let (library, _) = library(0);
    let (job, events) = start(plan, &scratch.0, &library);
    job.cancel();
    let end = events.iter().find_map(|event| match event {
        ImportEvent::Finished { added, cancelled, .. } => Some((added, cancelled)),
        ImportEvent::Arrived(_, saved) => {
            saved.map(|s| s.send(()));
            None
        }
        ImportEvent::Progress { .. } | ImportEvent::Arranged(_) => None,
    });
    let (added, cancelled) = end.unwrap();
    assert!(cancelled && added < 60);
    assert!(unfinished(&scratch.0).is_empty(), "it was stopped on purpose");
}

#[test]
fn a_failed_write_is_reported_once_and_tried_again() {
    let scratch = Scratch::new("retry");
    let messages = Arc::new(Mutex::new(Vec::new()));
    let heard = messages.clone();
    let opened = Catalog::open(&scratch.0, move |m| heard.lock().unwrap().push(m)).unwrap();
    // Another program holds on to the catalog for longer than we wait.
    let other = rusqlite::Connection::open(opened.catalog.path()).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (mut library, _) = busy();
    opened.catalog.write(std::mem::take(&mut library.writes));
    let start = std::time::Instant::now();
    while messages.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    // By now it has started to try again.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(messages.lock().unwrap().len(), 1);
    other.execute_batch("COMMIT").unwrap();
    drop(opened);
    assert_eq!(everything(&open(&scratch.0).library), everything(&library));
}

#[test]
fn a_catalog_from_before_is_brought_up_to_date() {
    let scratch = Scratch::new("upgrade");
    let (mut library, photos) = busy();
    let opened = open(&scratch.0);
    opened.catalog.write(std::mem::take(&mut library.writes));
    drop(opened);
    // As the first version left it.
    let old = rusqlite::Connection::open(scratch.0.join(CATALOG)).unwrap();
    old.execute_batch(
        "DROP TABLE looked; DROP TABLE exported; ALTER TABLE photos DROP COLUMN arrived;
        ALTER TABLE photos DROP COLUMN made; PRAGMA user_version = 1",
    )
    .unwrap();
    drop(old);
    let mut opened = open(&scratch.0);
    let file = library.photo(photos[4]).unwrap().file;
    assert!(opened.notice.is_none() && opened.library.file(file).unwrap().looked.is_none());
    // Nothing else has changed, and there is room for what is new.
    opened.library.set_looked(file, looked(Some(35), 1));
    assert_eq!(everything(&opened.library), everything(&library));
    opened.catalog.write(std::mem::take(&mut opened.library.writes));
    drop(opened);
    assert_eq!(everything(&open(&scratch.0).library), everything(&library));
}

#[test]
fn what_was_seen_in_a_photo_goes_when_the_file_changes() {
    let scratch = Scratch::new("looked");
    let (mut l, photos) = library(3);
    let files: Vec<FileId> = photos.iter().map(|p| l.photo(*p).unwrap().file).collect();
    files.iter().for_each(|f| l.set_looked(*f, looked(Some(50), 0)));
    l.add_file(&arrival("/p/a/IMG_0001.CR3", 1), 8);
    assert_eq!(l.file(files[0]).unwrap().sharp(), Some(50), "read again, but the same");
    l.add_file(&arrival("/p/a/IMG_0001.CR3", 77), 8);
    assert_eq!(l.file(files[0]).unwrap().looked, None);
    let opened = open(&scratch.0);
    opened.catalog.write(std::mem::take(&mut l.writes));
    drop(opened);
    assert_eq!(everything(&open(&scratch.0).library), everything(&l));
}

#[test]
fn it_is_known_what_was_exported_and_what_has_changed_since() {
    let scratch = Scratch::new("exported");
    let (mut l, photos) = library(4);
    let brighter = |l: &mut Library, id, exposure| {
        let settings = Settings { exposure, ..Settings::default() };
        let look = look_of(&settings, false);
        l.save_edit(id, look, Edit { settings, ..Edit::default() }, Default::default());
    };
    brighter(&mut l, photos[1], 1.0);
    let out = |name: &str| Path::new("/out").join(name);
    for (i, name) in ["One.jpg", "two.jpg", "three.jpg"].into_iter().enumerate() {
        let look = l.photo(photos[i]).unwrap().look;
        l.note_made(&out(name), photos[i], look, ("{name}", "JPEG", ""));
    }
    brighter(&mut l, photos[1], 2.0);
    // This file took the place of the first one.
    let look = l.photo(photos[3]).unwrap().look;
    l.note_made(&out("one.jpg"), photos[3], look, ("{name}", "JPEG", ""));
    let opened = open(&scratch.0);
    opened.catalog.write(std::mem::take(&mut l.writes));
    drop(opened);
    for l in [&l, &open(&scratch.0).library] {
        let states = photos.iter().map(|id| l.export_state(l.photo(*id).unwrap()));
        use ExportState as E;
        assert_eq!(states.collect::<Vec<_>>(), [E::Done, E::Outdated, E::Done, E::Done]);
        assert_eq!(l.made_as(&Path::new("/OUT").join("one.jpg")).unwrap().photo, photos[3]);
        assert_eq!(l.files_made(photos[0]).count(), 0);
        assert_eq!(Path::new(&*l.files_made(photos[1]).next().unwrap().path), out("two.jpg"));
        let mut query = Query::default();
        query.filter.exported = Some(E::Outdated);
        assert_eq!(l.list(&query).photos, [photos[1]]);
        let rule = |value: &str| Rule { value: value.into(), ..Field::Exported.rule() };
        for (value, count) in [("Yes", 4), ("No", 0), ("Changed since", 1)] {
            let suits = Rules { any: false, rules: vec![rule(value)] }.matcher(l);
            assert_eq!(l.live().filter(|(p, f)| suits(p, f)).count(), count, "{value}");
        }
    }
}

#[test]
fn a_photo_is_up_to_date_once_all_of_its_files_are() {
    let scratch = Scratch::new("kinds");
    let (mut l, photos) = library(1);
    let id = photos[0];
    let (full, web) = (scratch.file("Full/one.jpg", b"1"), scratch.file("Web/one.jpg", b"1"));
    let export = |l: &mut Library, path: &Path, kind: &str| {
        let look = l.photo(id).unwrap().look;
        l.note_made(path, id, look, ("{name}", kind, "how"));
    };
    let brighter = |l: &mut Library, exposure: f32| {
        let settings = Settings { exposure, ..Settings::default() };
        let look = look_of(&settings, false);
        l.save_edit(id, look, Edit { settings, ..Edit::default() }, Default::default());
    };
    let state = |l: &Library| l.export_state(l.photo(id).unwrap());
    let old = |l: &Library| {
        let old = l.old_files(l.photo(id).unwrap());
        old.map(|made| PathBuf::from(&*made.path)).collect::<Vec<_>>()
    };
    export(&mut l, &full, "JPEG, full size");
    export(&mut l, &web, "JPEG, small");
    assert_eq!(state(&l), ExportState::Done);
    brighter(&mut l, 1.0);
    assert_eq!(old(&l), [full.clone(), web.clone()]);
    // Only one of the two is made again.
    export(&mut l, &web, "JPEG, small");
    assert_eq!((state(&l), old(&l)), (ExportState::Outdated, vec![full.clone()]));
    let opened = open(&scratch.0);
    opened.catalog.write(std::mem::take(&mut l.writes));
    drop(opened);
    assert_eq!(state(&open(&scratch.0).library), ExportState::Outdated);
    // The same kind in the same place has a new name now, and the old one is not used.
    let mut again = open(&scratch.0).library;
    let renamed = scratch.file("Full/first.jpg", b"1");
    export(&mut again, &renamed, "JPEG, full size");
    assert_eq!(state(&again), ExportState::Done);
    // Nobody has to make a file again that was deleted.
    l.look_for_old_files(&[id]);
    assert_eq!(state(&l), ExportState::Outdated, "it is still there");
    std::fs::remove_file(&full).unwrap();
    l.look_for_old_files(&[id]);
    assert_eq!((state(&l), old(&l)), (ExportState::Done, vec![]));
    // That is known the next time, also if the whole folder went.
    let mut opened = open(&scratch.0);
    std::fs::remove_dir_all(full.parent().unwrap()).unwrap();
    opened.library.look_for_old_files(&[id]);
    opened.catalog.write(std::mem::take(&mut opened.library.writes));
    drop(opened);
    let mut l = open(&scratch.0).library;
    assert_eq!(state(&l), ExportState::Done);
    // Somebody may have got it before, so it still says what has changed.
    std::fs::remove_file(&web).unwrap();
    brighter(&mut l, 2.0);
    l.look_for_old_files(&[id]);
    assert_eq!((state(&l), old(&l)), (ExportState::Outdated, vec![]));
    // It was only moved for a while.
    scratch.file("Full/one.jpg", b"1");
    l.look_for_old_files(&[id]);
    assert_eq!(old(&l), [full]);
}

#[test]
fn a_folder_of_exports_can_be_finished() {
    let scratch = Scratch::new("finished");
    let (mut l, photos) = library(3);
    let (proofs, finals) = (scratch.0.join("Proofs"), scratch.0.join("Finals"));
    let export = |l: &mut Library, folder: &Path, photos: &[PhotoId]| {
        for id in photos {
            let look = l.photo(*id).unwrap().look;
            l.note_made(&folder.join(format!("{}.jpg", id.0)), *id, look, ("{name}", "JPEG", ""));
        }
    };
    let edit = |l: &mut Library, photos: &[PhotoId], exposure: f32| {
        for id in photos {
            let settings = Settings { exposure, ..Settings::default() };
            let look = look_of(&settings, false);
            l.save_edit(*id, look, Edit { settings, ..Edit::default() }, Default::default());
        }
    };
    let changed = |l: &Library| {
        let is_old =
            |id: &&PhotoId| l.export_state(l.photo(**id).unwrap()) == ExportState::Outdated;
        photos.iter().filter(is_old).count()
    };
    export(&mut l, &proofs, &photos);
    edit(&mut l, &photos, 1.0);
    export(&mut l, &finals, &photos);
    edit(&mut l, &photos[..1], 2.0);
    assert_eq!(changed(&l), 3, "all proofs are old");
    let old = |l: &Library| -> Vec<(Box<str>, Upkeep)> {
        let old = photos.iter().flat_map(|id| l.old_files(l.photo(*id).unwrap()));
        let old = old.filter(|made| made.folder() == proofs);
        old.map(|made| (made.path.clone(), Upkeep::Finished)).collect()
    };
    let files = old(&l);
    let step = l.step("Leave them", |l| _ = l.set_upkeep(&files)).unwrap();
    assert_eq!((files.len(), changed(&l)), (3, 1));
    let step = l.swap(step);
    assert_eq!(changed(&l), 3);
    l.swap(step);
    assert_eq!(changed(&l), 1);
    let opened = open(&scratch.0);
    opened.catalog.write(std::mem::take(&mut l.writes));
    drop(opened);
    assert_eq!(changed(&open(&scratch.0).library), 1);
    // What is made there from now on counts again.
    export(&mut l, &finals, &photos[..1]);
    export(&mut l, &proofs, &photos[1..2]);
    assert_eq!(changed(&l), 0);
    edit(&mut l, &photos[1..2], 3.0);
    assert_eq!(changed(&l), 1);
}

#[test]
fn a_catalog_with_the_third_layout_is_brought_up_to_date() {
    let scratch = Scratch::new("third");
    let (mut l, photos) = library(2);
    l.note_made(Path::new("/out/one.jpg"), photos[0], 7, ("{name}", "JPEG", "{\"quality\": 90}"));
    let made = l.made_as(Path::new("/out/one.jpg")).unwrap().clone();
    assert_eq!(l.how_made(&made), Some("{\"quality\": 90}"));
    let opened = open(&scratch.0);
    opened.catalog.write(std::mem::take(&mut l.writes));
    drop(opened);
    let again = open(&scratch.0).library;
    assert_eq!(again.made_as(Path::new("/out/one.jpg")), Some(&made));
    assert_eq!(again.how_made(&made), Some("{\"quality\": 90}"));
    // As it was before exported files had to keep up.
    let connection = rusqlite::Connection::open(scratch.0.join(CATALOG)).unwrap();
    let columns = ["upkeep", "options", "size", "modified", "beside_size", "beside_modified"];
    let drops = columns.map(|c| format!("ALTER TABLE exported DROP COLUMN {c};")).concat();
    connection.execute_batch(&format!("{drops}PRAGMA user_version = 3;")).unwrap();
    drop(connection);
    let old = open(&scratch.0).library;
    let there = old.made_as(Path::new("/out/one.jpg")).unwrap();
    assert_eq!((there.look, there.upkeep, there.options), (7, Upkeep::Wanted, 0));
    assert_eq!(old.how_made(there), None);
}

#[test]
fn an_exported_file_is_only_replaced_if_nobody_else_has_changed_it() {
    let scratch = Scratch::new("replace");
    let (mut l, photos) = library(1);
    let (file, notes) = (scratch.0.join("one.cr3"), scratch.0.join("one.xmp"));
    let write = |path: &Path, text: &str| std::fs::write(path, text).unwrap();
    let mut export = |with_notes: bool| {
        write(&file, "raw");
        l.note_made(&file, photos[0], 7, ("{name}", "Original", "how"));
        if with_notes {
            write(&notes, "edit");
            l.note_stamp(&file, Stamp::of(&file, Some(&notes)));
        }
        let opened = open(&scratch.0);
        opened.catalog.write(std::mem::take(&mut l.writes));
        drop(opened);
        open(&scratch.0).library.made_as(&file).unwrap().stamp
    };
    let photo = Path::new("/photos/one.cr3");
    let is_changed = |made: Stamp| made.is_changed(&file, photo);
    let may_replace = |made: Stamp, place: &Path| made.may_replace(&file, place, photo);
    // The notes next to it were there before, so they are not ours.
    write(&notes, "somebody's");
    let made = export(false);
    assert!(!is_changed(made) && may_replace(made, &file) && !may_replace(made, &notes));
    let made = export(true);
    assert!(!is_changed(made) && may_replace(made, &file) && may_replace(made, &notes));
    assert!(!may_replace(made, &scratch.0.join("two.cr3")));
    // Neither goes without the other.
    write(&notes, "changed in another app");
    assert!(is_changed(made) && !may_replace(made, &file) && !may_replace(made, &notes));
    // They are those of the photo itself if it is there too, and nothing is wrong with that.
    let photo = scratch.0.join("one.nef");
    assert!(!made.is_changed(&file, &photo) && made.may_replace(&file, &file, &photo));
    assert!(!made.may_replace(&file, &notes, &photo));
    let made = export(true);
    write(&file, "retouched");
    assert!(is_changed(made) && !may_replace(made, &file));
    std::fs::remove_file(&file).unwrap();
    assert!(!is_changed(made), "it is gone");
}

#[test]
fn a_drive_that_is_away_is_told_from_a_folder_that_is_gone() {
    use crate::library::drive_is_there;
    for away in ["/Volumes/No such drive/a.jpg", "/media/me/none/a.jpg", "/mnt/none/a/b.jpg"] {
        assert!(cfg!(windows) || !drive_is_there(Path::new(away)), "{away}");
    }
    assert!(drive_is_there(&std::env::temp_dir().join("no such folder/a.jpg")));
}

#[test]
fn a_collection_leads_to_its_photos() {
    let (mut l, photos) = library(3);
    let trip = l.add_collection("Trip to Napier", None, Kind::Manual(BTreeSet::new()));
    l.collect(trip, &photos[1..], true);
    let mut query = Query::default();
    query.filter.text = "napier".into();
    assert_eq!(l.list(&query).photos.len(), 2);
}

#[test]
fn photos_are_found_by_what_is_wrong_with_them() {
    let (mut l, photos) = library(5);
    let seen = [(Some(30), 0), (Some(80), 1), (Some(90), 0), (None, 0)];
    for (photo, (sharp, closed)) in photos.iter().zip(seen) {
        l.set_looked(l.photo(*photo).unwrap().file, looked(sharp, closed));
    }
    let mut query = Query::default();
    let mut list = |change: &dyn Fn(&mut Query)| {
        change(&mut query);
        l.list(&query).photos
    };
    assert_eq!(list(&|q| q.filter.soft_below = Some(40)), photos[..1]);
    assert_eq!(list(&|q| q.filter.closed_eyes = true), photos[..2]);
    assert_eq!(list(&|q| q.filter.soft_below = None), photos[1..2]);
    let sharpest = list(&|q| {
        q.filter = Filter::default();
        q.sort = Sort { by: SortBy::Sharpness, descending: true };
    });
    assert_eq!(sharpest[..3], [photos[2], photos[1], photos[0]]);
    let rule = |field: Field, test, value: &str| Rule { field, test, value: value.into() };
    let mut found = |rule| {
        let kind = Kind::Smart(Rules { any: false, rules: vec![rule] });
        let id = l.add_collection("Test", None, kind);
        l.list(&Query { source: Source::Collection(id), ..Query::default() }).photos
    };
    assert_eq!(found(rule(Field::Sharpness, Test::AtLeast, "80")), photos[1..3]);
    assert_eq!(found(rule(Field::ClosedEyes, Test::Is, "Yes")), photos[1..2]);
}

#[test]
fn a_change_that_cannot_be_written_does_not_hold_up_the_others() {
    let scratch = Scratch::new("at-fault");
    let messages = Arc::new(Mutex::new(Vec::new()));
    let heard = messages.clone();
    let opened = Catalog::open(&scratch.0, move |m| heard.lock().unwrap().push(m)).unwrap();
    let other = rusqlite::Connection::open(opened.catalog.path()).unwrap();
    let refuse = "CREATE TRIGGER refuse BEFORE INSERT ON settings WHEN NEW.key = 'bad'
        BEGIN SELECT RAISE(ABORT, 'not this one'); END";
    other.execute_batch(refuse).unwrap();
    let setting = |name: &str| Write::Setting(name.into(), "1".into());
    let (done, saved) = channel();
    let writes = vec![setting("before"), setting("bad"), setting("after"), Write::Sync(done)];
    opened.catalog.write(writes);
    assert!(saved.recv().is_err(), "not everything before it is on disk");
    opened.catalog.wait().unwrap();
    assert_eq!(messages.lock().unwrap().len(), 1);
    assert!(messages.lock().unwrap()[0].contains("not this one"));
    drop(opened);
    let library = open(&scratch.0).library;
    let found = ["before", "bad", "after"].map(|n| library.setting(n).is_some());
    assert_eq!(found, [true, false, true]);
}

/// Not a test of its own: the process that the next one kills.
#[test]
#[ignore = "runs until it is killed"]
fn writes_until_it_is_killed() {
    let Some(folder) = std::env::var_os("PHOTOMAGIC_KILLED") else { return };
    let opened = open(folder.as_ref());
    for number in 0..usize::MAX {
        let last = Write::Setting("last".into(), number.to_string());
        opened.catalog.write(vec![last, Write::Setting(format!("n{number}"), "x".repeat(900))]);
        opened.catalog.wait().unwrap();
        println!("saved {number}");
    }
}

#[test]
fn what_was_saved_survives_being_killed() {
    use std::io::{BufRead, BufReader};
    let scratch = Scratch::new("killed");
    for round in 1..=3 {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::writes_until_it_is_killed", "--ignored", "--nocapture"])
            .env("PHOTOMAGIC_KILLED", &scratch.0)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut saved = lines.filter_map(|l| {
            l.unwrap().split_once("saved ").map(|(_, n)| n.parse::<usize>().unwrap())
        });
        let last = saved.nth(40 * round).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        let opened = open(&scratch.0);
        assert!(opened.notice.is_none(), "nothing was damaged");
        let found = opened.library.setting("last").unwrap().parse::<usize>().unwrap();
        assert!(found >= last, "{last} was saved, but only {found} is there");
        assert!((0..=last).all(|n| opened.library.setting(&format!("n{n}")).is_some()));
    }
}

/// Needs a small disk of its own, such as a disk image or a `tmpfs` of 8 MB.
#[test]
#[ignore = "needs a small disk, in PHOTOMAGIC_SMALL_DISK"]
fn a_full_disk_loses_nothing() {
    let disk = std::env::var_os("PHOTOMAGIC_SMALL_DISK").expect("a small disk to fill");
    let folder = Path::new(&disk).join("full");
    let messages = Arc::new(Mutex::new(Vec::new()));
    let heard = messages.clone();
    let opened = Catalog::open(&folder, move |m| heard.lock().unwrap().push(m)).unwrap();
    let (mut library, _) = busy();
    opened.catalog.write(std::mem::take(&mut library.writes));
    opened.catalog.wait().unwrap();

    let filler = folder.join("filler");
    let mut file = std::fs::File::create(&filler).unwrap();
    for size in [100_000, 1000, 1] {
        while std::io::Write::write_all(&mut file, &vec![7; size]).is_ok() {}
    }
    for n in 0..20 {
        library.set_setting(&format!("s{n}"), "x".repeat(20_000));
        opened.catalog.write(std::mem::take(&mut library.writes));
    }
    let why = opened.catalog.wait().unwrap_err().to_string();
    assert!(why.contains("full"), "{why}");
    assert_eq!(messages.lock().unwrap().len(), 1);
    // What was there before can still be read.
    assert!(opened.catalog.edits().is_ok());

    drop(file);
    std::fs::remove_file(&filler).unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    opened.catalog.wait().unwrap();
    drop(opened);
    let again = open(&folder);
    assert!(again.notice.is_none());
    assert_eq!(everything(&again.library), everything(&library));
    drop(again);
    std::fs::remove_dir_all(&folder).unwrap();
}
