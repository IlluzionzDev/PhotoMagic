//! Bringing photos into the library: as they are, or copied or moved to a new
//! place on the way. It all happens in the background, and photos show up while
//! the rest is still being copied.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use pm_edit::{HistoryRecord, Settings};
use pm_preset::{Frame, read_edit};
use pm_raw::{PhotoFile, guard};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::ids::{CollectionId, ContentId};
use crate::library::{Arrival, Facts, Library};
use crate::lightroom::{Arrangement, Found, Lightroom, Losses, RealNames};
use crate::time::Civil;
use crate::xmp::{self, Notes};
use crate::{Edit, OldEdits, scan, start_of, write_whole};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Handling {
    /// Leave the files where they are.
    Add,
    #[default]
    Copy,
    Move,
}

/// How copied photos are arranged in folders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    /// `2026/2026-12-24`
    #[default]
    YearAndDay,
    /// `2026/2026-12`
    YearAndMonth,
    /// `2026-12-24`
    Day,
    OneFolder,
    /// As they are on the card.
    AsBefore,
}

impl Layout {
    pub const ALL: [Self; 5] =
        [Self::YearAndDay, Self::YearAndMonth, Self::Day, Self::OneFolder, Self::AsBefore];

    pub fn label(self) -> &'static str {
        match self {
            Self::YearAndDay => "By date: 2026 / 2026-12-24",
            Self::YearAndMonth => "By month: 2026 / 2026-12",
            Self::Day => "By date: 2026-12-24",
            Self::OneFolder => "All in one folder",
            Self::AsBefore => "In folders as they are now",
        }
    }

    fn folder(self, taken: Civil, from: Option<&Path>, photo: &Path) -> PathBuf {
        let day = taken.day_text();
        match self {
            Self::YearAndDay => Path::new(&day[..4]).join(&day),
            Self::YearAndMonth => Path::new(&day[..4]).join(&day[..7]),
            Self::Day => day.into(),
            Self::OneFolder => PathBuf::new(),
            Self::AsBefore => {
                let inside = from.and_then(|from| photo.parent()?.strip_prefix(from).ok());
                inside.unwrap_or(Path::new("")).to_owned()
            }
        }
    }
}

/// Ways to name photos, with an example. The first keeps names as they are.
pub const NAMES: [(&str, &str); 7] = [
    ("{name}", "Keep the names"),
    ("{date} {name}", "2026-12-24 IMG_0001"),
    ("{date}-{number}", "2026-12-24-0001"),
    ("{job}-{number}", "Job name-0001"),
    ("{date} {job}-{number}", "2026-12-24 Job name-0001"),
    ("{date} {time}", "2026-12-24 10.25.00"),
    ("{camera} {number}", "Camera 0001"),
];

/// A pattern for file names, such as `{date}-{number}`.
pub struct Naming<'a>(pub &'a str);

impl Naming<'_> {
    /// Fills in the pattern. Never empty, and always allowed as a file name.
    pub fn name(&self, photo: &Path, facts: &Facts, number: usize) -> String {
        let pattern = self.0.replace("{number}", &format!("{number:04}"));
        let name = fill(&pattern, photo, facts);
        let name = name.trim().trim_start_matches('.');
        if name.is_empty() {
            photo.file_stem().unwrap_or_default().to_string_lossy().into_owned()
        } else {
            name.into()
        }
    }

    /// What comes before and after the number, if there is one.
    fn around_number(&self, photo: &Path, facts: &Facts) -> Option<(String, String)> {
        let (before, after) = self.0.split_once("{number}")?;
        let (before, after) = (fill(before, photo, facts), fill(after, photo, facts));
        Some((before.trim_start().trim_start_matches('.').into(), after.trim_end().into()))
    }
}

/// Everything in a pattern except numbers, with characters that names may have.
fn fill(pattern: &str, photo: &Path, facts: &Facts) -> String {
    let civil = Civil::from_seconds(facts.time());
    let time = format!("{:02}.{:02}.{:02}", civil.hour, civil.minute, civil.second);
    let allowed = |c: char| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c };
    pattern
        .replace("{name}", &photo.file_stem().unwrap_or_default().to_string_lossy())
        .replace("{date}", &civil.day_text())
        .replace("{time}", &time)
        .replace("{camera}", &facts.camera)
        .chars()
        .map(allowed)
        .collect()
}

/// A catalog of Lightroom's to take photos over from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FromLightroom {
    pub catalog: PathBuf,
    /// Folders that are somewhere else now: where they were, and where they are.
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub without_edits: bool,
}

/// Everything there is to know for doing an import, or for picking it up again
/// after the app was closed half way.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportPlan {
    pub id: i64,
    pub files: Vec<PathBuf>,
    /// The folder they were found in.
    pub from: Option<PathBuf>,
    pub handling: Handling,
    pub into: PathBuf,
    pub layout: Layout,
    pub naming: String,
    /// What photos are named after if the pattern says so.
    pub job: String,
    /// Where numbering starts, unless there are photos of that name already.
    pub first: usize,
    /// A second copy goes here.
    pub backup: Option<PathBuf>,
    /// Leave out photos that are already in the library, wherever they are.
    pub skip_known: bool,
    /// Started by the app itself, to keep a folder up to date.
    pub quiet: bool,
    /// Photos come from here instead, and stay where they are.
    pub lightroom: Option<FromLightroom>,

    // Applied to each photo as it arrives.
    pub preset: Option<String>,
    pub keywords: String,
    pub creator: String,
    pub copyright: String,
    pub collection: Option<CollectionId>,
    pub smart_previews: bool,
    /// The name of a workflow to run on the new photos once all are there.
    pub workflow: Option<String>,
}

impl ImportPlan {
    /// Whether photos are named after a job.
    pub fn wants_job(&self) -> bool {
        self.handling != Handling::Add && self.naming.contains("{job}")
    }

    fn file(&self, data: &Path) -> PathBuf {
        data.join(format!("import-{}.json", self.id))
    }
}

/// Imports that were cut short.
pub fn unfinished(data: &Path) -> Vec<ImportPlan> {
    let entries = fs::read_dir(data).into_iter().flatten().flatten();
    let plan = |entry: fs::DirEntry| {
        let name = entry.file_name();
        let name = name.to_str()?;
        (name.starts_with("import-") && name.ends_with(".json")).then_some(())?;
        serde_json::from_slice(&fs::read(entry.path()).ok()?).ok()
    };
    entries.filter_map(plan).collect()
}

pub fn forget_unfinished(data: &Path, plan: &ImportPlan) {
    let _ = fs::remove_file(plan.file(data));
}

#[derive(Debug)]
pub enum ImportEvent {
    /// Add these to the library. If there is someone to tell, do so once they
    /// are safely on disk.
    Arrived(Vec<Arrival>, Option<Sender<()>>),
    /// All photos of another catalog have arrived. This is how they belong
    /// together there.
    Arranged(Box<Arrangement>),
    Progress {
        done: usize,
        total: usize,
    },
    Finished {
        added: usize,
        /// Already in the library.
        known: usize,
        problems: Vec<(PathBuf, String)>,
        cancelled: bool,
    },
}

/// What the library already has.
#[derive(Clone, Debug, Default)]
pub struct Known {
    paths: HashSet<PathBuf>,
    contents: HashSet<ContentId>,
}

impl Library {
    pub fn known(&self) -> Known {
        let mut known = Known::default();
        for (_, file) in self.live().filter(|(p, _)| p.copy == 0) {
            known.paths.extend(self.file_path(file.id));
            if !file.missing {
                known.contents.insert(file.facts.content);
            }
        }
        known
    }
}

/// Reads what else there is about a photo.
#[derive(Clone)]
pub struct Reader {
    pub old: Arc<OldEdits>,
}

/// How a photo lies, for understanding edits made elsewhere.
pub(crate) fn frame_of(path: &Path, facts: &Facts, orientation: Option<u32>) -> Frame {
    let camera_turns = PhotoFile::open(path).map_or(0, |file| file.quarter_turns());
    Frame { size: (facts.width, facts.height), camera_turns, orientation }
}

/// The edit that one of Adobe's apps left in a sidecar.
fn adobe(text: &str, path: &Path, facts: &Facts) -> Option<Settings> {
    // Most sidecars hold no edit, only notes.
    if !text.contains("camera-raw-settings") {
        return None;
    }
    let start = start_of(scan::is_finished(path));
    let (settings, _) = read_edit(text, &start, frame_of(path, facts, None)).ok()?;
    (settings != start).then_some(settings)
}

impl Reader {
    fn arrival(&self, path: &Path) -> Result<Arrival> {
        let facts = scan::facts_of(path)?;
        let (mut notes, texts) = Notes::beside(path);
        let ours = notes.edit.take();
        let older = || self.old.load(facts.content).ok().flatten();
        let adobe = || {
            let settings = texts.iter().rev().find_map(|t| adobe(t, path, &facts))?;
            Some(Edit { settings, snapshots: Vec::new() })
        };
        let beside = || Some((ours.map(|e| *e).or_else(adobe)?, HistoryRecord::default()));
        let edit = older().or_else(beside).map(Box::new);
        Ok(Arrival { path: path.to_owned(), facts, edit, notes })
    }

    /// The same for a photo from another catalog, which knows best about it.
    /// Also names what could not be brought along.
    fn known_photo(&self, found: Found, with_edit: bool) -> Result<(Arrival, Vec<String>)> {
        let facts = scan::facts_of(&found.path)?;
        let (mut edit, mut lost) = (self.old.load(facts.content).ok().flatten(), Vec::new());
        if edit.is_none() && with_edit {
            let (settings, missing) = found.edit(&facts);
            (edit, lost) = (settings.map(|e| (e, HistoryRecord::default())), missing);
        }
        if let Some(label) = &found.unknown_label {
            lost.push(format!("the colour label “{label}”"));
        }
        if found.taken.zip(facts.taken).is_some_and(|(a, b)| a.abs_diff(b) > 1) {
            lost.push("corrected capture time".into());
        }
        let edit = edit.map(Box::new);
        Ok((Arrival { path: found.path, facts, edit, notes: found.notes }, lost))
    }
}

/// An import that is under way.
pub struct ImportJob {
    pub plan: Arc<ImportPlan>,
    stop: Arc<AtomicBool>,
}

impl ImportJob {
    /// Starts in the background. `data` is where the plan is kept until it is
    /// done.
    pub fn start(
        plan: ImportPlan,
        data: &Path,
        known: Known,
        reader: Reader,
        report: impl Fn(ImportEvent) + Send + Sync + 'static,
    ) -> Result<Self> {
        if !plan.quiet {
            write_whole(&plan.file(data), &serde_json::to_vec(&plan)?)?;
        }
        let (plan, stop) = (Arc::new(plan), Arc::new(AtomicBool::new(false)));
        let work = Work {
            plan: plan.clone(),
            stop: stop.clone(),
            known,
            reader,
            report: Box::new(report),
            numbers: Numbers::default(),
            added: 0,
            skipped: 0,
            problems: Vec::new(),
        };
        let data = data.to_owned();
        std::thread::Builder::new().name("import".into()).spawn(move || work.run(&data))?;
        Ok(Self { plan, stop })
    }

    /// Finishes the photo in progress and leaves the rest.
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Work {
    plan: Arc<ImportPlan>,
    stop: Arc<AtomicBool>,
    known: Known,
    reader: Reader,
    report: Box<dyn Fn(ImportEvent) + Send + Sync>,
    numbers: Numbers,
    added: usize,
    skipped: usize,
    problems: Vec<(PathBuf, String)>,
}

/// Counts photos, going on where an earlier card of the same day or job ended.
#[derive(Default)]
struct Numbers {
    /// The one after the last that was given.
    next: usize,
    /// What was there at the start, for each folder and what is around the number.
    known: HashMap<Around, Numbered>,
    aside: SetAside,
    /// The numbers below this are for this import only, in whatever folder.
    until: HashMap<Around, usize>,
}

struct Numbered {
    /// The first number that nothing has.
    free: usize,
    /// Those of files that are there.
    taken: HashSet<usize>,
    /// The names of files that have one, by their size.
    names: HashMap<u64, Vec<(String, usize)>>,
}

impl Numbered {
    fn new(folder: &Path, around: (&str, &str), library: &HashSet<PathBuf>) -> Self {
        let number = |path: &Path| {
            let stem = path.file_stem()?.to_str()?;
            let digits = stem.strip_prefix(around.0)?.strip_suffix(around.1)?;
            let is_number = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
            digits.parse::<usize>().ok().filter(|_| is_number)
        };
        let mut last = library.iter().filter_map(|path| number(path)).max().unwrap_or(0);
        let mut names: HashMap<u64, Vec<(String, usize)>> = HashMap::new();
        let mut taken = HashSet::new();
        for file in fs::read_dir(folder).into_iter().flatten().flatten() {
            let (Some(number), Ok(about)) = (number(&file.path()), file.metadata()) else {
                continue;
            };
            last = last.max(number);
            taken.insert(number);
            let name = file.file_name().into_string().map(|name| (name, number));
            names.entry(about.len()).or_default().extend(name);
        }
        Self { free: last + 1, taken, names }
    }
}

/// Where photos are copied to, and what is around the number in their names.
pub(crate) type Around = (PathBuf, String, String);

/// Numbers that imports which are under way have set aside for themselves: two cards of
/// one job may be copied at the same time.
#[derive(Default)]
struct Promised {
    /// The first that nobody has asked for.
    free: usize,
    /// How many imports have asked for some.
    imports: usize,
}

static PROMISED: LazyLock<Mutex<HashMap<Around, Promised>>> = LazyLock::new(Mutex::default);

fn promised<T>(with: impl FnOnce(&mut HashMap<Around, Promised>) -> T) -> T {
    with(&mut PROMISED.lock().unwrap_or_else(PoisonError::into_inner))
}

/// What one import has numbers of. Once all that share them are done, the disk and the
/// library know better what is free.
#[derive(Default)]
pub(crate) struct SetAside(HashSet<Around>);

impl SetAside {
    /// The first of so many numbers in a row that nobody else has, from this one on.
    pub(crate) fn take(&mut self, around: Around, from: usize, count: usize) -> usize {
        promised(|all| {
            let promised = all.entry(around.clone()).or_default();
            promised.imports += usize::from(self.0.insert(around));
            let first = from.max(promised.free);
            promised.free = first + count;
            first
        })
    }
}

impl Drop for SetAside {
    fn drop(&mut self) {
        promised(|all| {
            for around in self.0.drain() {
                let Some(promised) = all.get_mut(&around) else { continue };
                promised.imports -= 1;
                if promised.imports == 0 {
                    all.remove(&around);
                }
            }
        });
    }
}

/// How many files are read at a time when nothing has to be copied.
const BATCH: usize = 48;

impl Work {
    fn run(mut self, data: &Path) {
        let plan = self.plan.clone();
        let handled = guard(|| {
            if let Some(from) = &plan.lightroom {
                if let Err(e) = self.take_over(from) {
                    self.problems.push((from.catalog.clone(), format!("{e:#}")));
                }
            } else if plan.handling == Handling::Add {
                self.add();
            } else {
                self.copy();
            }
            Ok(())
        });
        if let Err(e) = &handled {
            let place = plan.from.clone().or(plan.files.first().cloned()).unwrap_or_default();
            self.problems.push((place, format!("the import stopped half way: {e:#}")));
        }
        // The plan goes only after everything it led to has been written. An import that
        // stopped half way carries on the next time.
        if handled.is_ok() && !self.plan.quiet && self.deliver(Vec::new(), true) {
            forget_unfinished(data, &self.plan);
        }
        // The library has everything now, for whoever is next to look for a free number.
        self.numbers = Numbers::default();
        let cancelled = self.stop.load(Ordering::Relaxed);
        let problems = std::mem::take(&mut self.problems);
        let (added, known) = (self.added, self.skipped);
        (self.report)(ImportEvent::Finished { added, known, problems, cancelled });
    }

    fn progress(&self, done: usize) {
        (self.report)(ImportEvent::Progress { done, total: self.plan.files.len() });
    }

    /// Hands photos over. With `wait`, returns once they are in the catalog on
    /// disk. False if that did not happen.
    fn deliver(&mut self, arrivals: Vec<Arrival>, wait: bool) -> bool {
        self.added += arrivals.len();
        if !wait {
            if !arrivals.is_empty() {
                (self.report)(ImportEvent::Arrived(arrivals, None));
            }
            return true;
        }
        let (done, saved) = channel();
        (self.report)(ImportEvent::Arrived(arrivals, Some(done)));
        saved.recv().is_ok()
    }

    fn is_known(&self, content: ContentId) -> bool {
        self.plan.skip_known && self.known.contents.contains(&content)
    }

    fn add(&mut self) {
        let plan = self.plan.clone();
        for (i, files) in plan.files.chunks(BATCH).enumerate() {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            let new: Vec<&PathBuf> =
                files.iter().filter(|f| !self.known.paths.contains(*f)).collect();
            self.skipped += files.len() - new.len();
            let read: Vec<_> =
                new.par_iter().map(|f| (*f, guard(|| self.reader.arrival(f)))).collect();
            let mut arrivals = Vec::with_capacity(read.len());
            for (file, result) in read {
                match result {
                    Ok(arrival) if self.is_known(arrival.facts.content) => self.skipped += 1,
                    Ok(arrival) => {
                        self.known.contents.insert(arrival.facts.content);
                        arrivals.push(arrival);
                    }
                    Err(e) => self.problems.push((file.clone(), format!("{e:#}"))),
                }
            }
            self.deliver(arrivals, false);
            self.progress((i * BATCH + files.len()).min(plan.files.len()));
        }
    }

    /// Takes over a catalog of Lightroom's.
    fn take_over(&mut self, from: &FromLightroom) -> Result<()> {
        let mut catalog = Lightroom::open(&from.catalog)?;
        for (was, now) in &from.moved {
            catalog.move_root(was, now);
        }
        for root in catalog.roots.iter().filter(|r| !r.is_there && r.photos > 0) {
            let left = match root.photos {
                1 => "its 1 photo was".to_owned(),
                n => format!("its {n} photos were"),
            };
            let why = format!("the folder is not there, so {left} left out");
            self.problems.push((root.was.clone(), why));
        }
        let total = catalog.count();
        let (mut places, mut losses) = (HashMap::new(), Losses::default());
        let mut names = RealNames::default();
        let here: Vec<usize> = (0..total).filter(|at| catalog.is_there(*at)).collect();
        for (i, batch) in here.chunks(BATCH).enumerate() {
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            let mut photos = Vec::with_capacity(batch.len());
            for at in batch {
                let mut found = catalog.photo(*at);
                let Some(path) = names.find(&found.path) else {
                    self.problems.push((found.path, "the file is not there".into()));
                    continue;
                };
                places.insert(catalog.id(*at), path.clone());
                if self.known.paths.contains(&path) {
                    self.skipped += 1;
                    continue;
                }
                found.path = path;
                photos.push(found);
            }
            let read = |found: Found| {
                let path = found.path.clone();
                (path, guard(|| self.reader.known_photo(found, !from.without_edits)))
            };
            let read: Vec<_> = photos.into_par_iter().map(read).collect();
            let mut arrivals = Vec::with_capacity(read.len());
            for (path, result) in read {
                match result {
                    Ok((arrival, lost)) => {
                        losses.add(lost);
                        arrivals.push(arrival);
                    }
                    Err(e) => self.problems.push((path, format!("{e:#}"))),
                }
            }
            self.deliver(arrivals, false);
            let done = i * BATCH + batch.len();
            (self.report)(ImportEvent::Progress { done, total: here.len() });
        }

        // Even when stopped half way, what is there belongs together.
        let copies: Vec<_> = catalog.copies(&places);
        let copies: Vec<_> = copies
            .into_par_iter()
            .map(|(id, found)| {
                let facts = scan::facts_of(&found.path).ok().filter(|_| !from.without_edits);
                let (edit, lost) = facts.map_or((None, Vec::new()), |f| found.edit(&f));
                (id, found, edit, lost)
            })
            .collect();
        let mut arrangement = catalog.arrangement(places)?;
        for (id, found, edit, lost) in copies {
            losses.add(lost);
            arrangement.add_copy(id, found, edit);
        }
        arrangement.notes.extend(losses.lines());
        (self.report)(ImportEvent::Arranged(Box::new(arrangement)));
        Ok(())
    }

    fn copy(&mut self) {
        let plan = self.plan.clone();
        let mut arrivals = Vec::new();
        // Originals to delete once their copies are in the catalog.
        let mut originals: Vec<PathBuf> = Vec::new();
        let mut last = Instant::now();
        for (i, file) in plan.files.iter().enumerate() {
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            // Moved already, before this import was cut short.
            let folder_is_there = || file.parent().is_some_and(Path::is_dir);
            if plan.handling == Handling::Move && !file.exists() && folder_is_there() {
                self.skipped += 1;
                continue;
            }
            match guard(|| self.copy_one(&plan, file, plan.files.len() - i)) {
                Ok(Some((arrival, original))) => {
                    self.known.contents.insert(arrival.facts.content);
                    arrivals.push(arrival);
                    originals.extend(original);
                }
                Ok(None) => self.skipped += 1,
                Err(e) => self.problems.push((file.clone(), format!("{e:#}"))),
            }
            if arrivals.len() >= 16 || last.elapsed() > Duration::from_millis(400) {
                last = Instant::now();
                self.hand_over(&mut arrivals, &mut originals);
                self.progress(i + 1);
            }
        }
        self.hand_over(&mut arrivals, &mut originals);
        self.progress(plan.files.len());
    }

    fn hand_over(&mut self, arrivals: &mut Vec<Arrival>, originals: &mut Vec<PathBuf>) {
        let wait = !originals.is_empty();
        if self.deliver(std::mem::take(arrivals), wait) {
            for original in originals.drain(..) {
                let beside = xmp::sidecars(&original);
                for file in std::iter::once(original).chain(beside) {
                    if let Err(e) = fs::remove_file(&file) {
                        let reason = format!("it was copied, but the original is still there: {e}");
                        self.problems.push((file, reason));
                    }
                }
            }
        }
        originals.clear();
    }

    /// The name that a photo gets in this folder. `left` is how many photos there still
    /// are, with this one.
    fn name(
        &mut self,
        plan: &ImportPlan,
        naming: &Naming,
        folder: &Path,
        file: &Path,
        facts: &Facts,
        left: usize,
    ) -> String {
        let mut number = plan.first;
        if let Some((before, after)) = naming.around_number(file, facts) {
            let around = (plan.into.clone(), before.clone(), after.clone());
            let place = (folder.to_owned(), before, after);
            let known = self.numbers.known.entry(place).or_insert_with_key(|(_, before, after)| {
                Numbered::new(folder, (before, after), &self.known.paths)
            });
            // Left over from an import that was cut short.
            let same = |(name, _): &&(String, usize)| {
                ContentId::of(&folder.join(name)).is_ok_and(|id| id == facts.content)
            };
            let left_over = known.names.get(&facts.size).and_then(|n| n.iter().find(same));
            if let Some((name, number)) = left_over {
                self.numbers.next = self.numbers.next.max(number + 1);
                return name.clone();
            }
            number = number.max(self.numbers.next);
            // Another card of the job may have filled this folder. That says nothing about
            // the numbers that this one has already.
            let until = self.numbers.until.entry(around.clone()).or_default();
            while number < *until && known.taken.contains(&number) {
                number += 1;
            }
            if number >= *until {
                // As many as there are photos left, so that those of one card stay together.
                number = self.numbers.aside.take(around, number.max(known.free), left);
                *until = number + left;
            }
            self.numbers.next = number + 1;
        }
        let name = naming.name(file, facts, number);
        match file.extension() {
            Some(extension) => format!("{name}.{}", extension.to_string_lossy()),
            None => name,
        }
    }

    /// Copies or moves one photo. `None` if the library has it already. Also
    /// returns the original if it still has to be deleted.
    fn copy_one(
        &mut self,
        plan: &ImportPlan,
        file: &Path,
        left: usize,
    ) -> Result<Option<(Arrival, Option<PathBuf>)>> {
        let facts = scan::facts_of(file)?;
        if self.is_known(facts.content) {
            return Ok(None);
        }
        let taken = Civil::from_seconds(facts.time());
        let inside = plan.layout.folder(taken, plan.from.as_deref(), file);
        let naming = if plan.naming.trim().is_empty() { NAMES[0].0 } else { &plan.naming };
        let naming = naming.replace("{job}", plan.job.trim());
        let folder = plan.into.join(&inside);
        let name = self.name(plan, &Naming(&naming), &folder, file, &facts, left);
        if let Some(backup) = &plan.backup {
            let second = place(plan.id, file, &backup.join(&inside), &name, &facts, false);
            let (copy, _) = second.context("the second copy could not be made")?;
            if ContentId::of(&copy)? != facts.content {
                bail!("the second copy is not the same as the original");
            }
        }
        let moving = plan.handling == Handling::Move;
        let (path, stays) = place(plan.id, file, &folder, &name, &facts, moving)?;
        let arrival = self.reader.arrival(&path)?;
        if arrival.facts.content != facts.content {
            bail!("the copy is not the same as the original");
        }
        Ok(Some((arrival, (moving && stays).then(|| file.to_owned()))))
    }
}

/// Puts a photo and its sidecars in a folder. Returns where it went, and
/// whether the original is still there. Never replaces a different file, not even one
/// that another import puts there at the same time.
fn place(
    import: i64,
    file: &Path,
    folder: &Path,
    name: &str,
    facts: &Facts,
    moving: bool,
) -> Result<(PathBuf, bool)> {
    fs::create_dir_all(folder).with_context(|| format!("cannot create {}", folder.display()))?;
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let names = std::iter::once(name.to_owned())
        .chain((2..10_000).map(|n| format!("{stem}-{n}.{extension}")));
    for name in names {
        let to = folder.join(&name);
        if is_same_entry(file, &to) {
            return Ok((to, false));
        }
        if to.exists() {
            // Left over from an import that was cut short.
            let same = fs::metadata(&to).is_ok_and(|m| m.len() == facts.size)
                && ContentId::of(&to).is_ok_and(|c| c == facts.content);
            if same {
                return Ok((to, true));
            }
            continue;
        }
        let beside = xmp::sidecars(file);
        // Within one drive, a moved file gets a second name first. The old one
        // goes once the new one is in the catalog.
        if !(moving && fs::hard_link(file, &to).is_ok())
            && !copy_whole(import, file, &to, facts.size)?
        {
            continue;
        }
        for from in beside {
            let whole = from
                .file_name()
                .is_some_and(|n| file.file_name().is_some_and(|f| n.len() == f.len() + 4));
            let mut target = to.clone().into_os_string();
            target.push(".xmp");
            let target = if whole { target.into() } else { xmp::sidecar_of(&to) };
            if !target.exists() {
                let size = fs::metadata(&from).map_or(0, |m| m.len());
                copy_whole(import, &from, &target, size)?;
            }
        }
        return Ok((to, true));
    }
    bail!("there are too many files with this name in {}", folder.display())
}

/// Whether two paths lead to the very same file, so that deleting one would
/// delete the other.
fn is_same_entry(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let (Ok(real_a), Ok(real_b)) = (a.canonicalize(), b.canonicalize()) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // One file with a single name, however different the paths look.
        if let (Ok(a), Ok(b)) = (fs::metadata(a), fs::metadata(b))
            && (a.dev(), a.ino(), a.nlink()) == (b.dev(), b.ino(), 1)
        {
            return true;
        }
    }
    real_a == real_b
}

/// Copies a file under another name first, so that a partial copy never looks
/// finished. False if something else has the name by now.
fn copy_whole(import: i64, from: &Path, to: &Path, size: u64) -> Result<bool> {
    static TAKING_A_NAME: Mutex<()> = Mutex::new(());
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    // Another import may want the same name. This one finds what it has left there if it
    // was cut short.
    let partial = to.with_file_name(format!(".{name}.{import}.part"));
    let copy = || -> Result<bool> {
        fs::copy(from, &partial)?;
        let file = fs::OpenOptions::new().append(true).open(&partial)?;
        if file.metadata()?.len() != size {
            bail!("the copy is not complete");
        }
        // The date shown by the system should still be when it was taken.
        if let Ok(modified) = fs::metadata(from).and_then(|m| m.modified()) {
            let _ = file.set_modified(modified);
        }
        file.sync_all()?;
        let _alone = TAKING_A_NAME.lock().unwrap_or_else(PoisonError::into_inner);
        if to.exists() {
            fs::remove_file(&partial)?;
            return Ok(false);
        }
        fs::rename(&partial, to)?;
        Ok(true)
    };
    copy().map_err(|e| {
        let _ = fs::remove_file(&partial);
        e.context(format!("cannot copy to {}", to.display()))
    })
}
