//! Which photos to show, and in what order.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ids::{CollectionId, FolderId, KeywordId, PhotoId, StackId};
use crate::library::{ExportState, File, Flag, Kind, Label, Library, Photo};
use crate::time::{Civil, DAY};

/// Where photos come from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Source {
    #[default]
    All,
    LastImport,
    Folder(PathBuf),
    Collection(CollectionId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Compare {
    #[default]
    AtLeast,
    Exactly,
    AtMost,
}

/// Something photos can be narrowed down by, listed with its values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Column {
    Date,
    Camera,
    Lens,
    Iso,
    Aperture,
    Keyword,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Value {
    Unknown,
    Year(i64),
    /// Counted from the year 0. Days are numbers.
    Month(i64),
    Number(i64),
    Name(Arc<str>),
    Keyword(KeywordId),
}

impl Column {
    pub const ALL: [Self; 6] =
        [Self::Date, Self::Camera, Self::Lens, Self::Iso, Self::Aperture, Self::Keyword];

    pub fn label(self) -> &'static str {
        match self {
            Self::Date => "Date",
            Self::Camera => "Camera",
            Self::Lens => "Lens",
            Self::Iso => "ISO",
            Self::Aperture => "Aperture",
            Self::Keyword => "Keyword",
        }
    }

    fn each(self, photo: &Photo, file: &File, mut value: impl FnMut(Value)) {
        let name = |name: &Arc<str>| match name.is_empty() {
            true => Value::Unknown,
            false => Value::Name(name.clone()),
        };
        if self == Self::Date {
            let month = month_of(file.facts.time());
            value(Value::Year(month.div_euclid(12)));
            value(Value::Month(month));
        }
        value(match self {
            Self::Date => Value::Number(file.facts.time().div_euclid(DAY)),
            Self::Camera => name(&file.facts.camera),
            Self::Lens => name(&file.facts.lens),
            Self::Iso => file.facts.iso.map_or(Value::Unknown, |v| Value::Number(v.into())),
            Self::Aperture => {
                let tenths = file.facts.aperture.map(|a| (a * 10.0).round() as i64);
                tenths.map_or(Value::Unknown, Value::Number)
            }
            Self::Keyword if photo.keywords.is_empty() => Value::Unknown,
            Self::Keyword => {
                return photo.keywords.iter().for_each(|k| value(Value::Keyword(*k)));
            }
        });
    }

    pub fn value_label(self, library: &Library, value: &Value) -> String {
        match (self, value) {
            (Self::Keyword, Value::Unknown) => "None".into(),
            (_, Value::Unknown) => "Unknown".into(),
            (Self::Date, Value::Number(day)) => Civil::from_seconds(day * DAY).day_name(),
            (_, Value::Year(year)) => year.to_string(),
            (_, Value::Month(month)) => {
                let (year, month) = (month.div_euclid(12), month.rem_euclid(12));
                Civil::date(year as i32, month as u32 + 1, 1).month_name()
            }
            (Self::Aperture, Value::Number(tenths)) => format!("f/{:.1}", *tenths as f64 / 10.0),
            (_, Value::Number(number)) => number.to_string(),
            (_, Value::Name(name)) => name.to_string(),
            (_, Value::Keyword(id)) => {
                library.keyword(*id).map(|k| k.name.clone()).unwrap_or_default()
            }
        }
    }
}

fn month_of(seconds: i64) -> i64 {
    let day = Civil::from_seconds(seconds);
    i64::from(day.year) * 12 + i64::from(day.month) - 1
}

/// Narrows down what is shown. Empty parts allow everything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// Every word has to be found somewhere.
    pub text: String,
    pub flags: BTreeSet<Flag>,
    /// No stars means any rating.
    pub stars: u8,
    pub compare: Compare,
    pub labels: BTreeSet<Label>,
    pub edited: Option<bool>,
    pub exported: Option<ExportState>,
    /// Only photos with something wrong: those less sharp than this, and those
    /// where somebody's eyes are closed.
    pub soft_below: Option<u8>,
    pub closed_eyes: bool,
    pub columns: BTreeMap<Column, BTreeSet<Value>>,
}

impl Filter {
    pub fn is_empty(&self) -> bool {
        *self == Self { compare: self.compare, ..Self::default() }
    }

    fn matcher<'a>(&'a self, library: &'a Library) -> impl Fn(&Photo, &File) -> bool + 'a {
        let words: Vec<String> =
            self.text.split_whitespace().map(|w| w.trim_matches(',').to_lowercase()).collect();
        // The folder counts too, and the one around it.
        let in_name = |path: &Path, word: &str| {
            let names = path.iter().rev().take(2);
            names.into_iter().any(|n| n.to_string_lossy().to_lowercase().contains(word))
        };
        // So do the collections that it was put into.
        let with_places = |word: &String| {
            let folders = library.folders().filter(|(_, path)| in_name(path, word));
            let folders: HashSet<FolderId> = folders.map(|(id, _)| id).collect();
            let named = library.collections().filter(|c| c.name.to_lowercase().contains(word));
            let photos: HashSet<PhotoId> =
                named.filter_map(|c| c.items()).flatten().copied().collect();
            (word.clone(), folders, photos)
        };
        let terms: Vec<_> = terms(&words)
            .into_iter()
            .map(|(words, date)| (words.iter().map(with_places).collect::<Vec<_>>(), date))
            .collect();
        move |photo, file| {
            let stars = match self.compare {
                _ if self.stars == 0 => true,
                Compare::AtLeast => photo.rating >= self.stars,
                Compare::Exactly => photo.rating == self.stars,
                Compare::AtMost => photo.rating <= self.stars,
            };
            let fine = self.soft_below.is_none() && !self.closed_eyes;
            let soft = self.soft_below.is_some_and(|b| file.sharp().is_some_and(|s| s < b));
            stars
                && (fine || soft || self.closed_eyes && file.has_closed_eyes())
                && (self.flags.is_empty() || self.flags.contains(&photo.flag))
                && (self.labels.is_empty() || self.labels.contains(&photo.label))
                && self.edited.is_none_or(|e| e == photo.is_changed())
                && match (self.exported, library.export_state(photo)) {
                    (None, _) => true,
                    (Some(ExportState::Done), state) => state != ExportState::Never,
                    (Some(wanted), state) => state == wanted,
                }
                && terms.iter().all(|(words, date)| {
                    date.as_ref().is_some_and(|d| d.is_of(file.facts.time()))
                        || words.iter().all(|(word, folders, photos)| {
                            photo.text.contains(&**word)
                                || folders.contains(&file.folder)
                                || photos.contains(&photo.id)
                        })
                })
                && self.columns.iter().all(|(c, wanted)| in_column(*c, wanted, photo, file))
        }
    }
}

/// Words that stand for when a photo was taken, such as "24 Dec 2026".
#[derive(Default)]
struct DayWords {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
    /// Such as `2026-12`.
    start: Option<String>,
}

impl DayWords {
    fn is_of(&self, time: i64) -> bool {
        let taken = Civil::from_seconds(time);
        self.year.is_none_or(|year| taken.year == year)
            && self.month.is_none_or(|month| taken.month == month)
            && self.day.is_none_or(|day| taken.day == day)
            && self.start.as_ref().is_none_or(|start| taken.day_text().starts_with(start))
    }
}

/// Splits what was typed into parts that each have to be found. The words of a date
/// belong together, so that "15 Dec" is not also what has a 15 in its name and was
/// taken on some other day in December.
fn terms(words: &[String]) -> Vec<(&[String], Option<DayWords>)> {
    let day = |at: usize| {
        let word = words.get(at)?;
        word.parse().ok().filter(|day| word.len() < 3 && (1..=31).contains(day))
    };
    let year = |at: usize| {
        let word = words.get(at)?;
        word.parse().ok().filter(|year| word.len() == 4 && (1800..3000).contains(year))
    };
    let month = |at: usize| Civil::month_called(words.get(at)?);
    let mut terms = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let from = at;
        // By itself a day is more likely part of a name.
        let first = day(at).filter(|_| month(at + 1).is_some());
        at += usize::from(first.is_some());
        let mut date = DayWords { month: month(at), day: first, ..DayWords::default() };
        if date.month.is_some() {
            at += 1;
            if date.day.is_none() {
                date.day = day(at);
                at += usize::from(date.day.is_some());
            }
        }
        date.year = year(at);
        at += usize::from(date.year.is_some());
        if at == from {
            let word = &words[at];
            let is_iso = word.len() >= 7
                && word.as_bytes()[4] == b'-'
                && word.bytes().all(|b| b.is_ascii_digit() || b == b'-');
            date.start = is_iso.then(|| word.clone());
            at += 1;
            terms.push((&words[from..at], is_iso.then_some(date)));
        } else {
            terms.push((&words[from..at], Some(date)));
        }
    }
    terms
}

/// More days, or months, than anyone would look through.
const MOST_DAYS: usize = 40;
const MOST_MONTHS: usize = 24;

/// Leaves out years and months if there is only one, and those further in if there
/// are very many. What is inside a year or month that was chosen stays.
fn fold_days(counts: &mut HashMap<Value, usize>, wanted: Option<&BTreeSet<Value>>) {
    let is_year = |v: &Value| matches!(v, Value::Year(_));
    let is_month = |v: &Value| matches!(v, Value::Month(_));
    let years = counts.keys().filter(|v| is_year(v)).count();
    let months = counts.keys().filter(|v| is_month(v)).count();
    let days = counts.len() - years - months;
    let (mut open_years, mut open_months) = (HashSet::new(), HashSet::new());
    for value in wanted.into_iter().flatten() {
        let month = match value {
            Value::Year(year) => {
                open_years.insert(*year);
                continue;
            }
            Value::Month(month) => *month,
            Value::Number(day) => month_of(day * DAY),
            _ => continue,
        };
        open_months.insert(month);
        open_years.insert(month.div_euclid(12));
    }
    counts.retain(|v, _| match v {
        Value::Year(_) => years > 1,
        Value::Month(_) if months < 2 => false,
        Value::Month(month) => months <= MOST_MONTHS || open_years.contains(&month.div_euclid(12)),
        Value::Number(day) => {
            months < 2 || days <= MOST_DAYS || open_months.contains(&month_of(day * DAY))
        }
        _ => true,
    });
}

fn in_column(column: Column, wanted: &BTreeSet<Value>, photo: &Photo, file: &File) -> bool {
    let mut found = wanted.is_empty();
    if !found {
        column.each(photo, file, |v| found |= wanted.contains(&v));
    }
    found
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortBy {
    #[default]
    Taken,
    Added,
    Edited,
    Name,
    Rating,
    Label,
    Sharpness,
}

impl SortBy {
    pub const ALL: [Self; 7] = [
        Self::Taken,
        Self::Added,
        Self::Edited,
        Self::Name,
        Self::Rating,
        Self::Label,
        Self::Sharpness,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Taken => "Capture time",
            Self::Added => "Date added",
            Self::Edited => "Last edited",
            Self::Name => "File name",
            Self::Rating => "Rating",
            Self::Label => "Colour label",
            Self::Sharpness => "Sharpness",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub source: Source,
    /// Also show what is in the folders inside a folder.
    pub subfolders: bool,
    pub filter: Filter,
    pub sort: Sort,
}

/// How a photo in a stack is marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InStack {
    /// Counting from 1.
    pub place: u32,
    pub count: u32,
    pub open: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub photos: Vec<PhotoId>,
    pub stacks: HashMap<PhotoId, InStack>,
    /// How many there would be without the filter.
    pub unfiltered: usize,
}

/// Tells whether a photo belongs.
type Check = Box<dyn Fn(&Photo, &File) -> bool>;

/// A row of the folder list.
#[derive(Clone, Debug, PartialEq)]
pub struct FolderRow {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    /// Including the folders inside.
    pub photos: usize,
    pub has_inside: bool,
    pub open: bool,
}

impl Library {
    fn in_source(&self, source: &Source, subfolders: bool) -> Check {
        match source {
            Source::All => Box::new(|_, _| true),
            Source::LastImport => {
                let last = self.setting("last_import").and_then(|v| v.parse().ok()).unwrap_or(-1);
                Box::new(move |_, file| file.import == last)
            }
            Source::Folder(path) => {
                let suits = |p: &Path| if subfolders { p.starts_with(path) } else { p == path };
                let inside: HashSet<FolderId> =
                    self.folders().filter(|(_, p)| suits(p)).map(|(id, _)| id).collect();
                Box::new(move |_, file| inside.contains(&file.folder))
            }
            Source::Collection(id) => match self.collection(*id).map(|c| &c.kind) {
                Some(Kind::Manual(items)) => {
                    let items: HashSet<PhotoId> = items.iter().copied().collect();
                    Box::new(move |photo, _| items.contains(&photo.id))
                }
                Some(Kind::Smart(rules)) => Box::new(rules.matcher(self)),
                // Everything in the collections of a set.
                Some(Kind::Set) => {
                    let inside = self.collections().filter(|c| c.parent == Some(*id));
                    let all: Vec<_> = inside
                        .map(|c| self.in_source(&Source::Collection(c.id), subfolders))
                        .collect();
                    Box::new(move |photo, file| all.iter().any(|inside| inside(photo, file)))
                }
                None => Box::new(|_, _| false),
            },
        }
    }

    /// Every photo where the query looks, whatever its filter says.
    pub fn inside(&self, query: &Query) -> impl Iterator<Item = &Photo> {
        let inside = self.in_source(&query.source, query.subfolders);
        self.live().filter(move |(photo, file)| inside(photo, file)).map(|(photo, _)| photo)
    }

    pub fn list(&self, query: &Query) -> Listing {
        let inside = self.in_source(&query.source, query.subfolders);
        let passes = query.filter.matcher(self);
        let mut unfiltered = 0;
        let mut found: Vec<(&Photo, &File)> = Vec::new();
        for (photo, file) in self.live() {
            if inside(photo, file) {
                unfiltered += 1;
                if passes(photo, file) {
                    found.push((photo, file));
                }
            }
        }
        let by = query.sort.by;
        // The main key first. Whatever is equal goes by time, then name.
        let key = |(photo, file): &(&Photo, &File)| -> i64 {
            match by {
                SortBy::Taken | SortBy::Name => 0,
                SortBy::Added => file.added,
                SortBy::Edited => photo.edited,
                SortBy::Rating => photo.rating.into(),
                SortBy::Label => photo.label as i64,
                SortBy::Sharpness => file.sharp().map_or(-1, i64::from),
            }
        };
        let mut order: Vec<(i64, i64, usize)> = found
            .iter()
            .enumerate()
            .map(|(i, f)| (key(f), if by == SortBy::Name { 0 } else { f.1.facts.time() }, i))
            .collect();
        order.sort_unstable_by(|a, b| {
            let names = || {
                let ((p, f), (q, g)) = (found[a.2], found[b.2]);
                f.name.cmp(&g.name).then(p.copy.cmp(&q.copy)).then(p.id.cmp(&q.id))
            };
            (a.0, a.1).cmp(&(b.0, b.1)).then_with(names)
        });
        if query.sort.descending {
            order.reverse();
        }
        let sorted: Vec<&Photo> = order.into_iter().map(|(.., i)| found[i].0).collect();
        self.gather(&sorted, unfiltered)
    }

    /// How many photos in other places the filter would find.
    pub fn found_elsewhere(&self, query: &Query) -> usize {
        let inside = self.in_source(&query.source, query.subfolders);
        let passes = query.filter.matcher(self);
        self.live().filter(|(photo, file)| !inside(photo, file) && passes(photo, file)).count()
    }

    /// Brings stacks together where their first photo is. Of a closed one, only
    /// the top photo shows.
    fn gather(&self, sorted: &[&Photo], unfiltered: usize) -> Listing {
        let mut members: HashMap<StackId, Vec<&Photo>> = HashMap::new();
        for photo in sorted {
            if let Some(stack) = photo.stack {
                members.entry(stack).or_default().push(photo);
            }
        }
        let mut listing = Listing { unfiltered, ..Listing::default() };
        if members.is_empty() {
            listing.photos = sorted.iter().map(|p| p.id).collect();
            return listing;
        }
        for all in members.values_mut() {
            all.sort_by_key(|p| (p.place, p.id));
        }
        for photo in sorted {
            let Some(stack) = photo.stack else {
                listing.photos.push(photo.id);
                continue;
            };
            let Some(all) = members.remove(&stack) else { continue };
            let (count, open) = (all.len() as u32, self.is_open(stack));
            for (i, member) in all.iter().take(if open { all.len() } else { 1 }).enumerate() {
                listing.photos.push(member.id);
                if count > 1 {
                    let mark = InStack { place: i as u32 + 1, count, open };
                    listing.stacks.insert(member.id, mark);
                }
            }
        }
        listing
    }

    pub fn count(&self, source: &Source) -> usize {
        if let Source::Collection(id) = source
            && let Some(items) = self.collection(*id).and_then(|c| c.items())
        {
            let live = |id: &&PhotoId| self.photo(**id).is_some_and(|p| !p.removed);
            return items.iter().filter(live).count();
        }
        let inside = self.in_source(source, true);
        self.live().filter(|(photo, file)| inside(photo, file)).count()
    }

    /// The values in each column with how many photos have them. What is chosen
    /// in one column narrows down those to its right.
    pub fn columns(&self, query: &Query) -> Vec<Vec<(Value, usize)>> {
        let inside = self.in_source(&query.source, query.subfolders);
        let others = Filter { columns: BTreeMap::new(), ..query.filter.clone() };
        let passes = others.matcher(self);
        let mut left: Vec<(&Photo, &File)> =
            self.live().filter(|(p, f)| inside(p, f) && passes(p, f)).collect();
        let mut columns = Vec::new();
        for column in Column::ALL {
            let mut counts: HashMap<Value, usize> = HashMap::new();
            for (photo, file) in &left {
                column.each(photo, file, |v| *counts.entry(v).or_default() += 1);
            }
            let wanted = query.filter.columns.get(&column);
            if column == Column::Date {
                fold_days(&mut counts, wanted);
            }
            let mut rows: Vec<_> = counts.into_iter().collect();
            rows.sort_unstable_by(|a, b| match column {
                // The newest year and month first with what is in them below, and names
                // in alphabetical order.
                Column::Date => {
                    let place = |v: &Value| match v {
                        Value::Year(year) => (year * 12 + 12, i64::MIN),
                        Value::Month(month) => (*month, i64::MAX),
                        Value::Number(day) => (month_of(day * DAY), *day),
                        _ => (i64::MIN, 0),
                    };
                    place(&b.0).cmp(&place(&a.0))
                }
                Column::Keyword => {
                    let name = |v| column.value_label(self, v).to_lowercase();
                    name(&a.0).cmp(&name(&b.0))
                }
                _ => a.0.cmp(&b.0),
            });
            columns.push(rows);
            if let Some(wanted) = wanted {
                left.retain(|(p, f)| in_column(column, wanted, p, f));
            }
        }
        columns
    }

    /// Folders as a tree. Only the contents of those in `open` are listed.
    pub fn folder_rows(&self, open: &BTreeSet<PathBuf>) -> Vec<FolderRow> {
        let mut direct: HashMap<FolderId, usize> = HashMap::new();
        for (_, file) in self.live() {
            *direct.entry(file.folder).or_default() += 1;
        }
        // Sorted, so that a folder comes right before everything inside it.
        let mut paths: Vec<(&Path, usize)> = self
            .folders()
            .map(|(id, path)| (path, direct.get(&id).copied().unwrap_or(0)))
            .collect();
        paths.sort_unstable();
        let mut rows: Vec<FolderRow> = Vec::new();
        // The chain of folders around the one at hand, by row.
        let mut above: Vec<usize> = Vec::new();
        for (path, photos) in paths {
            while above.last().is_some_and(|i| !path.starts_with(&rows[*i].path)) {
                above.pop();
            }
            for i in &above {
                rows[*i].photos += photos;
                rows[*i].has_inside = true;
            }
            // Folders in between that are not known themselves are named too.
            let name = match above.last() {
                Some(i) => path.strip_prefix(&rows[*i].path).unwrap_or(path).display().to_string(),
                None => path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                ),
            };
            above.push(rows.len());
            rows.push(FolderRow {
                path: path.to_owned(),
                name,
                depth: above.len() - 1,
                photos,
                has_inside: false,
                open: open.contains(path),
            });
        }
        // Empty folders are left out, and so is what is inside closed ones.
        let mut hidden: Option<usize> = None;
        rows.retain(|row| {
            if hidden.is_some_and(|depth| row.depth > depth) {
                return false;
            }
            hidden = (!row.open).then_some(row.depth);
            row.photos > 0
        });
        rows
    }
}
