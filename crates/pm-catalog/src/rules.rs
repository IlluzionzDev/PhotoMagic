//! The rules of smart collections.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::ids::{FolderId, KeywordId, PhotoId};
use crate::library::{ExportState, File, Flag, Label, Library, Photo, state_after};
use crate::time::{Civil, DAY, now, now_here};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Field {
    Rating,
    Flag,
    Label,
    /// Anything written about the photo, and its camera, lens and name.
    Text,
    Name,
    Keyword,
    Camera,
    Lens,
    Folder,
    Taken,
    Added,
    Edited,
    Iso,
    Aperture,
    Focal,
    Copy,
    Sharpness,
    ClosedEyes,
    Exported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Test {
    Is,
    IsNot,
    AtLeast,
    AtMost,
    Contains,
    Lacks,
    /// Within so many days of now.
    InLast,
}

impl Test {
    /// In words that suit the field.
    pub fn label(self, field: Field) -> &'static str {
        let dated = matches!(field, Field::Taken | Field::Added);
        match self {
            Self::Is if dated => "in",
            Self::Is => "is",
            Self::IsNot => "is not",
            Self::AtLeast if dated => "from",
            Self::AtLeast => "at least",
            Self::AtMost if dated => "until",
            Self::AtMost => "at most",
            Self::Contains => "contains",
            Self::Lacks => "does not contain",
            Self::InLast => "in the last (days)",
        }
    }
}

const FLAGS: [&str; 3] = ["Picked", "Unflagged", "Rejected"];
const LABELS: [&str; 6] = ["Red", "Yellow", "Green", "Blue", "Purple", "None"];
const YES_NO: [&str; 2] = ["Yes", "No"];
const EXPORTED: [&str; 3] = ["Yes", "No", "Changed since"];

impl Field {
    pub const ALL: [Self; 19] = [
        Self::Rating,
        Self::Flag,
        Self::Label,
        Self::Text,
        Self::Name,
        Self::Keyword,
        Self::Camera,
        Self::Lens,
        Self::Folder,
        Self::Taken,
        Self::Added,
        Self::Edited,
        Self::Exported,
        Self::Iso,
        Self::Aperture,
        Self::Focal,
        Self::Copy,
        Self::Sharpness,
        Self::ClosedEyes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rating => "Rating",
            Self::Flag => "Flag",
            Self::Label => "Colour label",
            Self::Text => "Any text",
            Self::Name => "File name",
            Self::Keyword => "Keyword",
            Self::Camera => "Camera",
            Self::Lens => "Lens",
            Self::Folder => "Folder",
            Self::Taken => "Capture date",
            Self::Added => "Date added",
            Self::Edited => "Edited",
            Self::Iso => "ISO",
            Self::Aperture => "Aperture",
            Self::Focal => "Focal length",
            Self::Copy => "Virtual copy",
            Self::Sharpness => "Sharpness",
            Self::ClosedEyes => "Eyes closed",
            Self::Exported => "Exported",
        }
    }

    pub fn tests(self) -> &'static [Test] {
        use Test as T;
        match self {
            Self::Rating | Self::Iso | Self::Aperture | Self::Focal | Self::Sharpness => {
                &[T::AtLeast, T::AtMost, T::Is, T::IsNot]
            }
            Self::Flag | Self::Label => &[T::Is, T::IsNot],
            Self::Taken | Self::Added => &[T::InLast, T::Is, T::AtLeast, T::AtMost],
            Self::Edited | Self::Copy | Self::ClosedEyes | Self::Exported => &[T::Is],
            _ => &[T::Contains, T::Lacks, T::Is],
        }
    }

    /// The values to choose from, if it is not something to type.
    pub fn choices(self) -> &'static [&'static str] {
        match self {
            Self::Flag => &FLAGS,
            Self::Label => &LABELS,
            Self::Edited | Self::Copy | Self::ClosedEyes => &YES_NO,
            Self::Exported => &EXPORTED,
            Self::Rating => &["0", "1", "2", "3", "4", "5"],
            _ => &[],
        }
    }

    /// A rule to start from.
    pub fn rule(self) -> Rule {
        let value = match self {
            Self::Rating => "3",
            Self::Taken | Self::Added => "30",
            Self::Sharpness => "60",
            _ => self.choices().first().copied().unwrap_or(""),
        };
        Rule { field: self, test: self.tests()[0], value: value.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub field: Field,
    pub test: Test,
    /// As typed or chosen.
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    /// One matching rule is enough, instead of all of them.
    pub any: bool,
    pub rules: Vec<Rule>,
}

/// A rule with its value understood, quick enough to try on every photo.
enum Check {
    Number(Field, Test, f64),
    Flag(Flag, bool),
    Label(Label, bool),
    Words(Field, Test, String),
    Keywords(HashSet<KeywordId>, bool),
    Folders(HashSet<FolderId>, bool),
    /// From the first moment up to, not including, the last.
    Between(Field, i64, i64),
    Is(Field, bool),
    /// How photos looked when they were last exported, and what is wanted.
    Exported(HashMap<PhotoId, Vec<u64>>, usize),
}

/// The time a date covers: a day, a month or a year, depending on how much of it
/// was given.
fn span(text: &str) -> Option<(i64, i64)> {
    let start = Civil::parse(text)?;
    let parts = text.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).count();
    let end = match parts {
        1 => Civil { year: start.year + 1, ..start }.seconds(),
        2 if start.month == 12 => Civil { year: start.year + 1, month: 1, ..start }.seconds(),
        2 => Civil { month: start.month + 1, ..start }.seconds(),
        _ => Civil::date(start.year, start.month, start.day).seconds() + DAY,
    };
    Some((start.seconds(), end))
}

/// Reads "f/2.8", "200 mm" and "2,8".
fn number(text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase().replace(',', ".");
    let digits = text.trim_start_matches("f/").trim_end_matches(|c: char| !c.is_ascii_digit());
    digits.trim().parse().ok()
}

impl Rule {
    /// `None` if the value makes no sense. Such a rule is left out.
    fn check(&self, library: &Library) -> Option<Check> {
        let (field, test) = (self.field, self.test);
        let wanted = !matches!(test, Test::IsNot | Test::Lacks);
        let value = self.value.trim().to_lowercase();
        if value.is_empty() {
            return None;
        }
        Some(match field {
            Field::Rating | Field::Iso | Field::Aperture | Field::Focal | Field::Sharpness => {
                Check::Number(field, test, number(&value)?)
            }
            Field::Flag => {
                let at = FLAGS.iter().position(|f| f.to_lowercase() == value)?;
                Check::Flag([Flag::Picked, Flag::None, Flag::Rejected][at], wanted)
            }
            Field::Label => Check::Label(Label::named(&value)?, wanted),
            Field::Edited | Field::Copy | Field::ClosedEyes => Check::Is(field, value == "yes"),
            Field::Exported => {
                let at = EXPORTED.iter().position(|e| e.to_lowercase() == value)?;
                Check::Exported(library.exported_looks().clone(), at)
            }
            Field::Taken | Field::Added => {
                let (start, end) = match test {
                    Test::InLast => {
                        let days = number(&value)?;
                        let now = if field == Field::Added { now() } else { now_here() };
                        (now - (days * DAY as f64) as i64, i64::MAX)
                    }
                    Test::AtLeast => (span(&value)?.0, i64::MAX),
                    Test::AtMost => (i64::MIN, span(&value)?.1),
                    _ => span(&value)?,
                };
                Check::Between(field, start, end)
            }
            Field::Keyword => {
                let suits = |name: &str| {
                    let name = name.to_lowercase();
                    if test == Test::Is { name == value } else { name.contains(&value) }
                };
                let direct = library
                    .keywords()
                    .filter(|k| suits(&k.name) || k.synonyms.iter().any(|s| suits(s)));
                let all = direct.flat_map(|k| library.within_keyword(k.id)).collect();
                Check::Keywords(all, wanted)
            }
            Field::Folder => {
                let suits = |path: &std::path::Path| {
                    let path = path.to_string_lossy().to_lowercase();
                    if test == Test::Is { path == value } else { path.contains(&value) }
                };
                let all = library.folders().filter(|(_, p)| suits(p)).map(|(id, _)| id).collect();
                Check::Folders(all, wanted)
            }
            Field::Text | Field::Name | Field::Camera | Field::Lens => {
                Check::Words(field, test, value)
            }
        })
    }
}

impl Check {
    fn passes(&self, photo: &Photo, file: &File) -> bool {
        match self {
            Self::Number(field, test, value) => {
                let have = match field {
                    Field::Rating => Some(f64::from(photo.rating)),
                    Field::Iso => file.facts.iso.map(f64::from),
                    Field::Aperture => file.facts.aperture.map(f64::from),
                    Field::Sharpness => file.sharp().map(f64::from),
                    _ => file.facts.focal.map(f64::from),
                };
                let Some(have) = have else { return *test == Test::IsNot };
                // Apertures are stored as fractions, so allow for rounding.
                let same = (have - value).abs() < 0.05;
                match test {
                    Test::AtLeast => have > *value || same,
                    Test::AtMost => have < *value || same,
                    Test::IsNot => !same,
                    _ => same,
                }
            }
            Self::Flag(flag, wanted) => (photo.flag == *flag) == *wanted,
            Self::Label(label, wanted) => (photo.label == *label) == *wanted,
            Self::Keywords(all, wanted) => {
                photo.keywords.iter().any(|k| all.contains(k)) == *wanted
            }
            Self::Folders(all, wanted) => all.contains(&file.folder) == *wanted,
            Self::Between(field, start, end) => {
                let have = if *field == Field::Added { file.added } else { file.facts.time() };
                (*start..*end).contains(&have)
            }
            Self::Exported(looks, wanted) => match state_after(looks.get(&photo.id), photo.look) {
                ExportState::Never => *wanted == 1,
                ExportState::Done => *wanted == 0,
                ExportState::Outdated => *wanted != 1,
            },
            Self::Is(Field::Edited, wanted) => photo.is_changed() == *wanted,
            Self::Is(Field::ClosedEyes, wanted) => file.has_closed_eyes() == *wanted,
            Self::Is(_, wanted) => (photo.copy > 0) == *wanted,
            Self::Words(field, test, value) => {
                let lower;
                let have: &str = match field {
                    Field::Text => &photo.text,
                    other => {
                        lower = match other {
                            Field::Name => file.name.to_lowercase(),
                            Field::Camera => file.facts.camera.to_lowercase(),
                            _ => file.facts.lens.to_lowercase(),
                        };
                        &lower
                    }
                };
                match test {
                    Test::Lacks => !have.contains(value.as_str()),
                    Test::Is => have.lines().any(|line| line == value),
                    _ => have.contains(value.as_str()),
                }
            }
        }
    }
}

impl Rules {
    /// Prepares the rules for trying on many photos. Without any usable rule,
    /// nothing matches: a half-finished collection should not hold everything.
    pub fn matcher(&self, library: &Library) -> impl Fn(&Photo, &File) -> bool + use<> {
        let any = self.any;
        let checks: Vec<Check> = self.rules.iter().filter_map(|r| r.check(library)).collect();
        move |photo, file| {
            let mut results = checks.iter().map(|c| c.passes(photo, file));
            if checks.is_empty() {
                false
            } else if any {
                results.any(|r| r)
            } else {
                results.all(|r| r)
            }
        }
    }
}
