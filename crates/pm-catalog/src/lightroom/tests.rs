//! There is no real catalog to try, so this uses a made-up one.

use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use pm_raw::sample::Sample;

use super::sample::{catalog, packed};
use super::*;
use crate::import::{FromLightroom, ImportEvent, ImportJob, ImportPlan, Reader};
use crate::scratch::Scratch;
use crate::{Kind, OldEdits};

fn take_over(plan: ImportPlan, data: &Path, library: &mut Library) -> (usize, usize, Vec<String>) {
    let old = Arc::new(OldEdits::open(data.join("edits")));
    let (sender, events) = channel();
    let report = move |event| sender.send(event).unwrap();
    let id = plan.id;
    let _job = ImportJob::start(plan, data, library.known(), Reader { old }, report).unwrap();
    let mut lines = Vec::new();
    loop {
        match events.recv_timeout(Duration::from_secs(20)).unwrap() {
            ImportEvent::Arrived(arrivals, saved) => {
                for arrival in &arrivals {
                    library.add_file(arrival, id);
                }
                saved.into_iter().for_each(|s| s.send(()).unwrap());
            }
            ImportEvent::Arranged(all) => {
                library.arrange(&all);
                lines.extend(all.notes.iter().cloned());
            }
            ImportEvent::Progress { .. } => {}
            ImportEvent::Finished { added, known, problems, .. } => {
                let problem = |(path, why): (PathBuf, String)| {
                    format!("{}: {why}", path.file_name().unwrap().to_string_lossy())
                };
                lines.extend(problems.into_iter().map(problem));
                return (added, known, lines);
            }
        }
    }
}

fn empty() -> Library {
    let mut library = Library::default();
    library.finish_loading();
    library
}

/// The settings that were written for a photo last.
fn edit(library: &Library, id: PhotoId) -> Option<Edit> {
    let write = |w: &crate::Write| match w {
        crate::Write::Edit(photo, edit) if *photo == id => Some(edit.0.clone()),
        _ => None,
    };
    library.writes.iter().rev().find_map(write)
}

#[test]
fn a_lightroom_catalog_comes_across() {
    let scratch = Scratch::new("lightroom");
    let path = catalog(&scratch.0).unwrap();
    let before = std::fs::read(&path).unwrap();
    let lightroom = Lightroom::open(&path).unwrap();
    let wanted = Overview { version: Some(13), photos: 5, copies: 2, collections: 3, keywords: 3 };
    assert_eq!(lightroom.overview(), wanted);
    let roots: Vec<_> = lightroom.roots.iter().map(|r| (r.is_there, r.photos)).collect();
    assert_eq!(roots, [(true, 4), (false, 1)]);
    drop(lightroom);

    let mut library = empty();
    let from = FromLightroom { catalog: path.clone(), ..Default::default() };
    let plan = ImportPlan { id: 9, lightroom: Some(from), ..Default::default() };
    let (added, known, lines) = take_over(plan.clone(), &scratch.0, &mut library);
    assert_eq!((added, known), (3, 0));
    let expected = [
        "The smart collection “Lately changed”: the rule “touchTime” is not known",
        "1 file cannot be opened, such as a video",
        "1 JPEG was left out, as the RAW file it belongs to is here",
        "Not brought along: Retouching (1 photo)",
        "Not brought along: corrected capture time (1 photo)",
        "Not brought along: the colour label “Mine” (1 photo)",
        "Old drive: the folder is not there, so its 1 photo was left out",
        "gone.CR2: the file is not there",
    ];
    assert_eq!(lines, expected);

    let at = |name: &str| library.at(&scratch.0.join("Pictures/2026").join(name)).unwrap();
    let (first, second, third) = (at("a/IMG_1.DNG"), at("a/IMG_2.DNG"), at("b/IMG_3.DNG"));
    let photo = library.photo(first).unwrap();
    assert_eq!((photo.rating, photo.flag, photo.label), (4, Flag::Picked, Label::Red));
    let words = [&photo.words.title, &photo.words.caption, &photo.words.copyright];
    assert_eq!(words.map(|w| &**w), ["Still water", "By the lake", "© Me"]);
    let tags: Vec<Vec<&str>> = photo
        .keywords
        .iter()
        .map(|k| library.keyword_path(*k).iter().map(|k| k.name.as_str()).collect())
        .collect();
    assert!(tags.contains(&vec!["Places", "Wellington"]) && tags.contains(&vec!["Dogs"]));
    let welly = library.keywords().find(|k| k.name == "Wellington").unwrap();
    assert_eq!(welly.synonyms, ["Welly"]);

    // The settings that count are not always the newest ones.
    let found = edit(&library, first).unwrap();
    let crop = found.settings.crop.unwrap();
    assert_eq!((found.settings.exposure, found.settings.dehaze), (0.5, 10.0));
    assert_eq!((crop.x, crop.width, crop.height), (0.625, 0.75, 1.0));
    assert_eq!(found.snapshots.len(), 1);
    assert_eq!((&*found.snapshots[0].name, found.snapshots[0].settings.exposure), ("Darker", -1.0));
    assert_eq!(edit(&library, second).unwrap().settings.contrast, 15.0);
    let settings = edit(&library, third).unwrap().settings;
    assert_eq!((settings.vibrance, settings.turns), (20.0, 3));
    assert_eq!(library.photo(third).unwrap().flag, Flag::Rejected);

    let versions = library.versions(library.file_of(first).unwrap().id);
    assert_eq!(versions.len(), 3);
    let copy = library.photo(versions[1]).unwrap();
    assert_eq!(
        (&*copy.words.copy_name, copy.rating, copy.label),
        ("Black and white", 5, Label::Green)
    );
    assert!(edit(&library, versions[1]).unwrap().settings.monochrome);
    // It does not take on what was done to the original.
    assert_eq!(edit(&library, versions[2]).unwrap().settings, start_of(false));
    assert_eq!(library.photo(versions[2]).unwrap().look, 0);

    let stack = library.photo(first).unwrap().stack.unwrap();
    assert_eq!((library.stack(stack), library.is_open(stack)), (vec![second, first], false));
    let named = |name: &str| library.collections().find(|c| c.name == name);
    let (best, trips) = (named("Best").unwrap(), named("Trips").unwrap());
    assert_eq!((best.parent, &trips.kind), (Some(trips.id), &Kind::Set));
    assert_eq!(best.items().unwrap().iter().copied().collect::<Vec<_>>(), [first, versions[1]]);
    assert!(library.is_in(QUICK, second) && named("Lately changed").is_none());
    let Kind::Smart(rules) = &named("Good ones").unwrap().kind else { panic!() };
    let suits = rules.matcher(&library);
    let suits = |id| suits(library.photo(id).unwrap(), library.file_of(id).unwrap());
    assert!(suits(first) && !suits(second) && !suits(versions[1]));

    // Once more changes nothing, not even what was done here since.
    library.change(first, |p| p.rating = 1);
    let count = (library.photos.len(), library.collections.len(), library.keywords.len());
    let (added, known, _) = take_over(plan, &scratch.0, &mut library);
    assert_eq!((added, known), (0, 3));
    let again = (library.photos.len(), library.collections.len(), library.keywords.len());
    assert_eq!((again, library.photo(first).unwrap().rating), (count, 1));
    // Nothing was written into or next to the catalog.
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn folders_that_moved_can_be_pointed_out() {
    let scratch = Scratch::new("lightroom-moved");
    let path = catalog(&scratch.0).unwrap();
    let (was, now) = (scratch.0.join("Pictures"), scratch.0.join("New place"));
    std::fs::rename(&was, &now).unwrap();
    let lightroom = Lightroom::open(&path).unwrap();
    assert!(lightroom.roots.iter().all(|r| !r.is_there));
    let mut from = FromLightroom { catalog: path, without_edits: true, ..Default::default() };
    from.moved = vec![(lightroom.roots[0].was.clone(), now.clone())];
    drop(lightroom);
    let plan = ImportPlan { id: 9, lightroom: Some(from), ..Default::default() };
    let mut library = empty();
    assert_eq!(take_over(plan, &scratch.0, &mut library).0, 3);
    let first = library.at(&now.join("2026/a/IMG_1.DNG")).unwrap();
    assert_eq!(library.photo(first).unwrap().rating, 4);
    assert_eq!(edit(&library, first), None);
}

#[test]
fn catalogs_that_are_in_use_or_unfinished_are_handled() {
    let scratch = Scratch::new("lightroom-open");
    let path = catalog(&scratch.0).unwrap();
    let lock = scratch.file("Lightroom/My photos #1.lrcat.lock", b"");
    assert!(Lightroom::open(&path).err().unwrap().to_string().contains("Quit Lightroom"));
    std::fs::remove_file(lock).unwrap();

    // Changes that are still in the log count as well.
    let data = Connection::open(&path).unwrap();
    data.pragma_update(None, "journal_mode", "WAL").unwrap();
    data.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    data.execute("UPDATE Adobe_images SET rating = 1 WHERE id_local = 101", []).unwrap();
    let lightroom = Lightroom::open(&path).unwrap();
    let at = lightroom.photos.iter().position(|p| p.id == 101).unwrap();
    assert_eq!(lightroom.photo(at).notes.rating, Some(1));
    let copy = lightroom._copy.as_ref().unwrap().0.clone();
    assert!(copy.exists());
    drop(lightroom);
    assert!(!copy.exists());

    let other = scratch.file("other.lrcat", b"not a catalog at all, just some words");
    assert!(Lightroom::open(&other).is_err());
    let empty = scratch.0.join("empty.lrcat");
    Connection::open(&empty).unwrap().execute_batch("CREATE TABLE a (b)").unwrap();
    assert!(Lightroom::open(&empty).is_err());
    assert!(Lightroom::open(&scratch.0.join("none.lrcat")).is_err());
}

#[test]
fn texts_are_read_however_they_are_stored() {
    let text = "s = { Name = \"Mānuka\" }";
    for bytes in
        [packed(text, true).unwrap(), packed(text, false).unwrap(), text.as_bytes().to_vec()]
    {
        assert_eq!(unpack(ValueRef::Blob(&bytes)).as_deref(), Some(text));
    }
    assert_eq!(unpack(ValueRef::Null), None);
    // Cut short.
    assert_eq!(unpack(ValueRef::Blob(&packed(text, true).unwrap()[..12])), None);
}

#[test]
fn rules_come_across_whole_or_not_at_all() {
    let read = |text: &str| rules_of(&lua::read(&format!("s = {{ {text} }}")).unwrap());
    let shown = |text: &str| {
        let rules = read(text).unwrap();
        let rule = |r: &crate::Rule| format!("{:?} {:?} {}", r.field, r.test, r.value);
        (rules.any, rules.rules.iter().map(rule).collect::<Vec<_>>().join(", "))
    };
    let both = |text: &str| (false, text.to_owned());
    assert_eq!(
        shown(
            r#"{ criteria = "captureTime", operation = "in", value = "2026-01-01",
            value2 = "2026-03-31" }, { criteria = "labelColor", operation = "!=", value = 3 }"#
        ),
        both("Taken AtLeast 2026-01-01, Taken AtMost 2026-03-31, Label IsNot Green")
    );
    assert_eq!(
        shown(r#"{ criteria = "keywords", operation = "any", value = "sea lake" }"#),
        (true, "Keyword Contains sea, Keyword Contains lake".into())
    );
    assert_eq!(
        shown(r#"{ criteria = "captureTime", operation = ">", value = "2026-12-31" }"#),
        both("Taken AtLeast 2027-01-01")
    );
    assert_eq!(
        shown(
            r#"{ criteria = "captureTime", operation = "inLast", value = 2,
            value_units = "weeks" }"#
        ),
        both("Taken InLast 14")
    );
    for unknown in [
        r#"{ criteria = "rating", operation = ">=", value = 3 }, combine = "exclude""#,
        r#"{ { criteria = "rating", operation = ">=", value = 3 }, combine = "union" }"#,
        r#"{ criteria = "all", operation = "any", value = "a b" },
            { criteria = "rating", operation = ">=", value = 3 }, combine = "intersect""#,
        r#"{ criteria = "keywords", operation = "empty" }"#,
        "",
    ] {
        assert!(read(unknown).is_err(), "{unknown}");
    }
}

/// Run by hand, in release mode: it makes thousands of files.
#[test]
#[ignore]
fn a_large_catalog_is_quick() {
    const PHOTOS: i64 = 6000;
    const WORDS: i64 = 3000;
    let scratch = Scratch::new("lightroom-large");
    let path = catalog(&scratch.0).unwrap();
    let folder = scratch.0.join("Pictures/2026/a");
    let mut data = Connection::open(&path).unwrap();
    let all = data.transaction().unwrap();
    for i in 0..WORDS {
        let sql = "INSERT INTO AgLibraryKeyword (id_local, name, parent) VALUES (?1, ?2, 11)";
        all.execute(sql, (1000 + i, format!("Word {i}"))).unwrap();
    }
    let sliders: String = (0..150).map(|i| format!("SomeSettingNumber{i} = 0, ")).collect();
    for i in 0..PHOTOS {
        let sample = Sample { seed: 100 + i as u32, ..Default::default() };
        std::fs::write(folder.join(format!("L{i}.DNG")), sample.dng()).unwrap();
        let (file, image) = (1000 + i, 100_000 + i);
        let sql = "INSERT INTO AgLibraryFile (id_local, baseName, extension, folder)
            VALUES (?1, ?2, 'DNG', 2)";
        all.execute(sql, (file, format!("L{i}"))).unwrap();
        let sql = "INSERT INTO Adobe_images (id_local, rootFile, rating, pick, orientation)
            VALUES (?1, ?2, 3, 0, 'AB')";
        all.execute(sql, (image, file)).unwrap();
        let text = format!("s = {{ {sliders} Exposure2012 = {} }}", i % 5);
        let sql = "INSERT INTO Adobe_imageDevelopSettings (image, text) VALUES (?1, ?2)";
        all.execute(sql, (image, text)).unwrap();
        for word in 0..5 {
            let sql = "INSERT INTO AgLibraryKeywordImage (image, tag) VALUES (?1, ?2)";
            all.execute(sql, (image, 1000 + (i * 7 + word * 311) % WORDS)).unwrap();
        }
        let sql = "INSERT INTO AgLibraryCollectionImage (collection, image) VALUES (21, ?1)";
        all.execute(sql, [image]).unwrap();
    }
    all.commit().unwrap();
    drop(data);

    let start = std::time::Instant::now();
    assert_eq!(Lightroom::open(&path).unwrap().overview().photos as i64, PHOTOS + 5);
    println!("opened in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    let from = FromLightroom { catalog: path, ..Default::default() };
    let plan = ImportPlan { id: 9, lightroom: Some(from), ..Default::default() };
    let (sender, events) = channel();
    let reader = Reader { old: Arc::new(OldEdits::open(scratch.0.join("edits"))) };
    let mut library = empty();
    let start = std::time::Instant::now();
    let report = move |event| sender.send(event).unwrap();
    let _job = ImportJob::start(plan, &scratch.0, library.known(), reader, report).unwrap();
    // What the interface has to wait for.
    let (mut longest, mut busy) = (Duration::ZERO, Duration::ZERO);
    loop {
        let event = events.recv().unwrap();
        let begun = std::time::Instant::now();
        match event {
            ImportEvent::Arrived(arrivals, saved) => {
                for arrival in &arrivals {
                    library.add_file(arrival, 9);
                }
                saved.into_iter().for_each(|s| s.send(()).unwrap());
                longest = longest.max(begun.elapsed());
            }
            ImportEvent::Arranged(all) => {
                library.arrange(&all);
                println!("arranged in {:.0} ms", begun.elapsed().as_secs_f64() * 1e3);
            }
            ImportEvent::Progress { .. } => {}
            ImportEvent::Finished { added, .. } => break assert_eq!(added as i64, PHOTOS + 3),
        }
        busy += begun.elapsed();
    }
    println!(
        "{PHOTOS} photos in {:.1} s, of which {:.0} ms in the way, at most {:.0} ms at a time",
        start.elapsed().as_secs_f64(),
        busy.as_secs_f64() * 1e3,
        longest.as_secs_f64() * 1e3
    );
}
