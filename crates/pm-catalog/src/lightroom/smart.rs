//! The rules of Lightroom's smart collections. Their names are those that its
//! kit for making plug-ins documents for searching.

use anyhow::{Context, Result, bail, ensure};
use pm_preset::lua::Data;

use crate::library::Label;
use crate::rules::{Field, Rule, Rules, Test};
use crate::time::{Civil, DAY};

/// Puts the rules of a smart collection in our terms, or says why not. Leaving
/// one out would gather the wrong photos.
pub fn rules_of(data: &Data) -> Result<Rules> {
    let Data::Table(entries) = data else { bail!("its rules cannot be read") };
    let combine = data.get("combine").and_then(Data::text).unwrap_or("intersect");
    let items: Vec<&Data> = entries.iter().filter(|(n, _)| n.is_none()).map(|(_, d)| d).collect();
    ensure!(!items.is_empty(), "it has no rules");
    // Alone, a rule can be split up either way.
    let alone = items.len() == 1;
    let mut rules = Rules { any: combine == "union", rules: Vec::new() };
    ensure!(combine == "union" || combine == "intersect", "“none of the following” is not known");
    for item in items {
        let get = |name: &str| item.get(name).and_then(Data::text).unwrap_or_default().trim();
        let what = get("criteria");
        ensure!(!what.is_empty(), "rules within rules are not known");
        let (found, any) = rule_of(what, get("operation"), get("value"), &|n| get(n).to_owned())
            .with_context(|| format!("the rule “{what}” is not known"))?;
        if found.len() > 1 && any != rules.any {
            ensure!(alone, "the rule “{what}” cannot be mixed with others like that");
            rules.any = any;
        }
        rules.rules.extend(found);
    }
    Ok(rules)
}

/// One rule as one or more of ours, and whether any of those is enough.
fn rule_of(
    what: &str,
    operation: &str,
    value: &str,
    more: &dyn Fn(&str) -> String,
) -> Option<(Vec<Rule>, bool)> {
    let rule = |field, test, value: &str| Rule { field, test, value: value.to_owned() };
    let one = |field, test, value: &str| Some((vec![rule(field, test, value)], false));
    let is = match operation {
        "==" => Test::Is,
        "!=" => Test::IsNot,
        _ => Test::Contains,
    };
    let number = |field: Field, step: f64| {
        let v: f64 = value.parse().ok()?;
        let show = |v: f64| format!("{v}");
        match operation {
            "==" | "!=" => one(field, is, &show(v)),
            ">=" => one(field, Test::AtLeast, &show(v)),
            "<=" => one(field, Test::AtMost, &show(v)),
            ">" => one(field, Test::AtLeast, &show(v + step)),
            "<" => one(field, Test::AtMost, &show(v - step)),
            "in" => {
                let end: f64 = more("value2").parse().ok()?;
                let both = [(Test::AtLeast, v), (Test::AtMost, end)];
                Some((both.map(|(test, v)| rule(field, test, &show(v))).into(), false))
            }
            _ => None,
        }
    };
    let words = |field: Field| {
        let words: Vec<&str> = value.split_whitespace().collect();
        let (test, any) = match operation {
            "any" => (Test::Contains, true),
            "all" | "words" => (Test::Contains, false),
            "noneOf" => (Test::Lacks, false),
            "==" if field != Field::Name => return one(field, Test::Is, value),
            _ => return None,
        };
        let rules: Vec<Rule> = words.into_iter().map(|w| rule(field, test, w)).collect();
        (!rules.is_empty()).then_some((rules, any))
    };
    let day = |text: &str, days: i64| {
        let civil = Civil::parse(text)?;
        let day = Civil::date(civil.year, civil.month, civil.day).seconds() + days * DAY;
        Some(Civil::from_seconds(day).day_text())
    };
    match what {
        "rating" => number(Field::Rating, 1.0),
        "isoSpeedRating" => number(Field::Iso, 1.0),
        "focalLength" => number(Field::Focal, 1.0),
        "pick" if operation == "==" || operation == "!=" => {
            let flag = match value.parse::<f64>().ok()? {
                v if v > 0.0 => "Picked",
                v if v < 0.0 => "Rejected",
                _ => "Unflagged",
            };
            one(Field::Flag, is, flag)
        }
        "labelColor" | "labelText" if operation == "==" || operation == "!=" => {
            let label = match value.parse::<usize>() {
                Ok(n) => *Label::ALL.get(n)?,
                Err(_) => Label::named(value)?,
            };
            one(Field::Label, is, label.name())
        }
        "all" | "metadata" => words(Field::Text),
        "filename" => words(Field::Name),
        "keywords" => words(Field::Keyword),
        "folder" => words(Field::Folder),
        "camera" => words(Field::Camera),
        "lens" => words(Field::Lens),
        "hasAdjustments" => match operation {
            "isTrue" => one(Field::Edited, Test::Is, "Yes"),
            "isFalse" => one(Field::Edited, Test::Is, "No"),
            _ => None,
        },
        "captureTime" => match operation {
            "==" => one(Field::Taken, Test::Is, &day(value, 0)?),
            ">" => one(Field::Taken, Test::AtLeast, &day(value, 1)?),
            "<" => one(Field::Taken, Test::AtMost, &day(value, -1)?),
            "in" => {
                let (start, end) = (day(value, 0)?, day(&more("value2"), 0)?);
                let both = [(Test::AtLeast, start), (Test::AtMost, end)];
                Some((both.map(|(test, v)| rule(Field::Taken, test, &v)).into(), false))
            }
            "inLast" => {
                let days = match more("value_units").as_str() {
                    "hours" => 1.0 / 24.0,
                    "weeks" => 7.0,
                    "months" => 30.5,
                    "years" => 365.25,
                    _ => 1.0,
                };
                let days = (value.parse::<f64>().ok()? * days).ceil();
                one(Field::Taken, Test::InLast, &format!("{days}"))
            }
            _ => None,
        },
        _ => None,
    }
}
