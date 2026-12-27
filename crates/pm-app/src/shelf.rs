//! The panels of the library: where photos come from, the filter bar, what is
//! known about photos, importing, and the dialogs that belong to them.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use pm_catalog::time::{Civil, DAY};
use pm_catalog::{
    Collection, CollectionId, Compare as Stars, Field as RuleField, Filter, Flag, Handling, Kind,
    Label, Layout, NAMES, PhotoId, SortBy, Source, Value,
};
use slint::{ComponentHandle, Model as _, SharedString, VecModel};

use crate::flow::{bin_text, count};
use crate::model::{
    Action, Dialog, Field, INTERFACE_SIZES, ImportFolder, Model, Offer, QUICK_DEVELOP, RowKind,
    Screen, SourceRow, Tag, Ticks, group_name,
};
use crate::panels::{model_of, names, set_list, update};
use crate::updates::{HOME, problem_page};
use crate::{folders, ui};

/// Room for previews, in GB.
const CACHE_SIZES: [u64; 6] = [2, 5, 10, 20, 50, 100];

/// How much of the width each column in the filter bar gets, compared to the others.
/// In the order of `Column::ALL`.
const COLUMN_WIDTHS: [f32; 6] = [1.2, 1.4, 2.0, 0.9, 0.9, 1.3];

/// How long the first word is, with the space after it, if all of these begin with it
/// and go on.
fn shared_word(names: &[String]) -> usize {
    let Some((word, _)) = names.first().and_then(|n| n.split_once(' ')) else { return 0 };
    let is_shared = names.iter().all(|n| n.split_once(' ').is_some_and(|(w, _)| w == word));
    if is_shared { word.len() + 1 } else { 0 }
}

/// What the list of folders and collections was made from.
type RowsFrom = (u64, u64, Source);
/// What the lists in the filter bar were made from.
type ColumnsFrom = (u64, Source, bool, Filter);

#[derive(Default)]
pub struct Shelf {
    sources: Rc<VecModel<ui::SourceRow>>,
    rows: Vec<SourceRow>,
    rows_from: Option<RowsFrom>,
    columns: Rc<VecModel<ui::Column>>,
    values: Vec<Vec<Value>>,
    columns_from: Option<ColumnsFrom>,
    /// What the number of photos in other places was counted for.
    elsewhere_from: Option<(ColumnsFrom, bool)>,
    /// The photos and the state of the library that the details are of.
    details_from: Option<(u64, Vec<PhotoId>)>,
    marks_from: Option<(u64, Vec<PhotoId>)>,
    typed: Option<String>,
    tags: Vec<Tag>,
    suggested: Vec<Tag>,
    import_from: Option<(i64, u64, usize)>,
    presets: Vec<String>,
    collections: Vec<CollectionId>,
}

pub type Shared = Rc<RefCell<Shelf>>;

impl Shelf {
    pub fn new(ui: &ui::App) -> Self {
        let shelf = Self::default();
        ui.global::<ui::Sources>().set_rows(shelf.sources.clone().into());
        let filters = ui.global::<ui::Filters>();
        filters.set_columns(shelf.columns.clone().into());
        filters.set_sorts(names(SortBy::ALL.map(SortBy::label)));
        let details = ui.global::<ui::Details>();
        details.set_fields(names(Field::ALL.map(Field::label)));
        let importing = ui.global::<ui::Importing>();
        importing.set_layouts(names(Layout::ALL.map(Layout::label)));
        importing.set_namings(names(NAMES.map(|(_, name)| name)));
        let dialogs = ui.global::<ui::Dialogs>();
        dialogs.set_rule_fields(names(RuleField::ALL.map(RuleField::label)));
        let sizes: Vec<String> = CACHE_SIZES.iter().map(|s| format!("{s} GB")).collect();
        dialogs.set_cache_sizes(names(sizes.iter().map(String::as_str)));
        let sizes: Vec<String> = INTERFACE_SIZES.iter().map(|s| format!("{s}%")).collect();
        dialogs.set_interface_sizes(names(sizes.iter().map(String::as_str)));
        shelf
    }

    pub fn show_sources(&mut self, ui: &ui::App, model: &Model) {
        let from = (model.library.revision, model.shelf, model.query.source.clone());
        if self.rows_from.as_ref() == Some(&from) {
            return;
        }
        self.rows_from = Some(from);
        self.rows = model.source_rows();
        let icons = ui.global::<ui::Icons>();
        let rows = self.rows.iter().map(|row| ui::SourceRow {
            icon: match (row.kind, &row.source) {
                (RowKind::Folder, _) => icons.get_folder(),
                (RowKind::Set, _) => icons.get_set(),
                (RowKind::Smart, _) => icons.get_rules(),
                (_, Some(Source::All)) => icons.get_photos(),
                (_, Some(Source::LastImport)) => icons.get_import(),
                _ if row.target => icons.get_target(),
                _ => icons.get_collection(),
            },
            takes: row.source.as_ref().is_some_and(|s| model.takes_photos(s)),
            kind: match row.kind {
                RowKind::FolderHeading => ui::RowKind::FolderHeading,
                RowKind::CollectionHeading => ui::RowKind::CollectionHeading,
                RowKind::BuiltIn => ui::RowKind::BuiltIn,
                RowKind::Folder => ui::RowKind::Folder,
                RowKind::Set => ui::RowKind::Set,
                RowKind::Manual => ui::RowKind::Manual,
                RowKind::Smart => ui::RowKind::Smart,
            },
            name: row.name.as_str().into(),
            place: row.place.as_str().into(),
            depth: row.depth as i32,
            count: row.count as i32,
            current: row.current,
            has_inside: row.has_inside,
            open: row.open,
            missing: row.missing,
        });
        update(&self.sources, rows.collect());
    }

    pub fn show_filters(&mut self, ui: &ui::App, model: &Model) {
        let filters = ui.global::<ui::Filters>();
        let sort = SortBy::ALL.iter().position(|s| *s == model.query.sort.by);
        filters.set_sort(sort.unwrap_or(0) as i32);
        filters.set_descending(model.query.sort.descending);
        filters.set_thumb_size(model.thumb_share());
        let filter = &model.query.filter;
        filters.set_on(model.filter_on);
        filters.set_empty(filter.is_empty());
        if filters.get_text() != filter.text.as_str() {
            filters.set_text(filter.text.as_str().into());
        }
        let flags = [Flag::Rejected, Flag::None, Flag::Picked].map(|f| filter.flags.contains(&f));
        set_list(filters.get_flags(), flags.into(), |l| filters.set_flags(l));
        let labels = Label::ALL.map(|l| filter.labels.contains(&l));
        set_list(filters.get_labels(), labels.into(), |l| filters.set_labels(l));
        filters.set_stars(filter.stars.into());
        filters.set_compare(match filter.compare {
            Stars::AtLeast => 0,
            Stars::Exactly => 1,
            Stars::AtMost => 2,
        });
        filters.set_state(model.state_shown().into());
        filters.set_has_columns(model.filter_columns);
        let query = &model.query;
        let from = (model.library.revision, query.source.clone(), query.subfolders, filter.clone());
        let of = Some((from.clone(), model.filter_on));
        if self.elsewhere_from != of {
            filters.set_elsewhere(model.found_elsewhere() as i32);
            filters.set_unseen(model.not_looked_at().len() as i32);
            self.elsewhere_from = of;
        }
        if !model.filter_columns || !model.filter_bar {
            return;
        }
        if self.columns_from.as_ref() == Some(&from) {
            return;
        }
        self.columns_from = Some(from);
        let found = model.library.columns(query);
        self.values.clear();
        let mut columns = Vec::new();
        for (column, values) in pm_catalog::Column::ALL.into_iter().zip(found) {
            let chosen = filter.columns.get(&column);
            let has = |is: fn(&Value) -> bool| values.iter().any(|(value, _)| is(value));
            let has_years = has(|v| matches!(v, Value::Year(_)));
            let has_months = has(|v| matches!(v, Value::Month(_)));
            let labels: Vec<String> =
                values.iter().map(|(v, _)| column.value_label(&model.library, v)).collect();
            // There is little room, and everyone knows what they own.
            let maker = match column {
                pm_catalog::Column::Camera => shared_word(&labels),
                _ => 0,
            };
            let rows = values.iter().zip(&labels).map(|((value, count), label)| {
                // A day of the month above it, which says the year.
                let day = match value {
                    Value::Number(day) if has_months => Some(Civil::from_seconds(day * DAY)),
                    _ => None,
                };
                let short = day.map(|day| day.short_day());
                let depth = match value {
                    Value::Month(_) => i32::from(has_years),
                    Value::Number(_) if has_months => 1 + i32::from(has_years),
                    _ => 0,
                };
                ui::ValueRow {
                    label: short.as_deref().unwrap_or(&label[maker.min(label.len())..]).into(),
                    count: *count as i32,
                    depth,
                    on: chosen.is_some_and(|c| c.contains(value)),
                }
            });
            let rows: Vec<_> = rows.collect();
            // The same list as before keeps its place when scrolled.
            let old = self.columns.row_data(columns.len()).map(|c| c.rows);
            let rows = match old.filter(|old| old.row_count() == rows.len()) {
                Some(old) => {
                    for (i, row) in rows.into_iter().enumerate() {
                        if old.row_data(i).as_ref() != Some(&row) {
                            old.set_row_data(i, row);
                        }
                    }
                    old
                }
                None => model_of(rows),
            };
            let weight = COLUMN_WIDTHS[columns.len()];
            columns.push(ui::Column { title: column.label().into(), rows, weight });
            self.values.push(values.into_iter().map(|(v, _)| v).collect());
        }
        update(&self.columns, columns);
    }

    /// Stars, flags and labels, which are along the bottom everywhere.
    pub fn show_marks(&mut self, ui: &ui::App, model: &Model) {
        // Edits go to all photos in the survey, but marks only to one.
        ui.global::<ui::Details>().set_count(model.targets().len() as i32);
        let details = ui.global::<ui::Details>();
        details.set_moves_on(model.auto_advance);
        let targets = model.marked();
        let from = Some((model.library.revision, targets));
        if self.marks_from == from {
            return;
        }
        self.marks_from = from;
        let count = self.marks_from.as_ref().map_or(0, |d| d.1.len());
        details.set_any(count > 0);
        let (stars, flag, label) = model.common_marks();
        details.set_stars(stars.map_or(-1, i32::from));
        details.set_flag(flag.map_or(-1, |f| f as i32));
        details.set_label(label.map_or(-1, |l| l as i32));
    }

    pub fn show_details(&mut self, ui: &ui::App, model: &Model) {
        let details = ui.global::<ui::Details>();
        let open: Vec<bool> = (0..4).map(|i| !model.closed_details.contains(&i)).collect();
        set_list(details.get_open(), open, |l| details.set_open(l));
        let quick = QUICK_DEVELOP.iter().zip(model.quick_values());
        let quick = quick.map(|((name, ..), (value, changed))| ui::QuickRow {
            name: (*name).into(),
            value: value.into(),
            changed,
        });
        set_list(details.get_quick(), quick.collect(), |l| details.set_quick(l));
        if self.typed.as_ref() != Some(&model.keyword_search) {
            self.typed = Some(model.keyword_search.clone());
            if details.get_typed() != model.keyword_search.as_str() {
                details.set_typed(model.keyword_search.as_str().into());
            }
            self.show_suggested(&details, model);
        }
        let targets = model.targets();
        let from = Some((model.library.revision, targets));
        if self.details_from == from {
            return;
        }
        let same_photos = matches!((&self.details_from, &from), (Some(a), Some(b)) if a.1 == b.1);
        self.details_from = from;
        let count = self.details_from.as_ref().map_or(0, |d| d.1.len());
        self.tags = model.tags();
        let tags = self.tags.iter().map(|t| ui::Tag { name: t.name.as_str().into(), all: t.all });
        set_list(details.get_tags(), tags.collect(), |l| details.set_tags(l));
        self.show_suggested(&details, model);

        // What is being typed must not be replaced under the user's hands.
        if model.draft.is_none() || !same_photos {
            let words = model.common_words();
            let mixed: Vec<bool> = words.iter().map(|w| w.is_none() && count > 0).collect();
            set_list(details.get_mixed(), mixed, |l| details.set_mixed(l));
            let [title, caption, creator, copyright, copy_name] =
                words.map(|w| SharedString::from(w.unwrap_or_default()));
            details.set_title(title);
            details.set_caption(caption);
            details.set_creator(creator);
            details.set_copyright(copyright);
            details.set_copy_name(copy_name);
        }
        let facts = model.facts().into_iter();
        let facts = facts.map(|(name, value)| ui::Fact { name: name.into(), value: value.into() });
        set_list(details.get_facts(), facts.collect(), |l| details.set_facts(l));
    }

    fn show_suggested(&mut self, details: &ui::Details<'_>, model: &Model) {
        self.suggested = model.suggested(&self.tags);
        let tags = self.suggested.iter();
        let tags = tags.map(|t| ui::Tag { name: t.name.as_str().into(), all: false });
        set_list(details.get_suggested(), tags.collect(), |l| details.set_suggested(l));
    }

    pub fn show_import(&mut self, ui: &ui::App, model: &Model, presets_changed: usize) {
        let importing = ui.global::<ui::Importing>();
        let import = &model.import;
        let plan = &import.plan;
        // The end of a path says the most, and there is little room.
        let path = |p: Option<&PathBuf>| -> SharedString {
            let Some(p) = p.filter(|p| !p.as_os_str().is_empty()) else { return "".into() };
            let parent = p.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy());
            let name = folders::name(p);
            parent.map_or(name.clone(), |parent| format!("{name} ({parent})")).into()
        };
        importing.set_from(path(plan.from.as_ref()));
        importing.set_into(path(Some(&plan.into)));
        importing.set_backup(path(plan.backup.as_ref()));
        let known = import.found.iter().filter(|c| c.known).count();
        importing.set_known(match known {
            0 => "".into(),
            1 => "1 is in the library already".into(),
            n => format!("{n} are in the library already").into(),
        });
        let mut summary = String::new();
        let ticked = import.ticked.len();
        importing.set_has_known(known > 0);
        importing.set_alone(import.alone().is_some());
        importing.set_ticks(import.ticks().map_or(-1, |t| t as i32));
        importing.set_button(match ticked {
            0 => "Import".into(),
            1 => "Import 1 photo".into(),
            n => format!("Import {n} photos").into(),
        });
        if !import.found.is_empty() {
            // How many of them are ticked is on the button and below the photos.
            summary = format!("{} found.", count(import.found.len(), "photo"));
        }
        if import.others > 0 {
            summary += &format!(" {} other files cannot be used.", import.others);
        }
        if import.paired > 0 {
            let stay = match plan.handling {
                Handling::Move => " and stay where they are",
                _ => "",
            };
            let jpegs = count(import.paired, "JPEG");
            summary += &format!(" {jpegs} beside RAW files are left out{stay}.");
        }
        importing.set_summary(summary.trim().into());
        importing.set_problem(model.import_problem().into());
        importing.set_handling(match plan.handling {
            Handling::Copy => 0,
            Handling::Move => 1,
            Handling::Add => 2,
        });
        let layout = Layout::ALL.iter().position(|l| *l == plan.layout);
        importing.set_layout(layout.unwrap_or(0) as i32);
        let naming = NAMES.iter().position(|(pattern, _)| *pattern == plan.naming);
        importing.set_naming(naming.unwrap_or(0) as i32);
        importing.set_wants_job(plan.wants_job());
        importing.set_counts(plan.naming.contains("{number}"));
        importing.set_smart_previews(plan.smart_previews);
        let flows = &model.workflows.workflows;
        let all = std::iter::once("None").chain(flows.iter().map(|w| w.name.as_str()));
        set_list(importing.get_workflows(), all.map(Into::into).collect(), |l| {
            importing.set_workflows(l);
        });
        let flow = plan.workflow.as_ref().and_then(|n| flows.iter().position(|w| w.name == *n));
        importing.set_workflow(flow.map_or(0, |i| i as i32 + 1));

        let from = Some((import.round, model.library.revision, presets_changed));
        if self.import_from != from {
            let is_new = self.import_from.is_none_or(|f| f.0 != import.round);
            self.import_from = from;
            if is_new {
                importing.set_job(plan.job.as_str().into());
                importing.set_keywords(plan.keywords.as_str().into());
                importing.set_creator(plan.creator.as_str().into());
                importing.set_copyright(plan.copyright.as_str().into());
            }
            let entries = model.presets.entries();
            self.presets = entries.iter().map(|e| e.id()).collect();
            let named =
                entries.iter().map(|e| format!("{}: {}", group_name(&e.group), e.preset.name));
            let all: Vec<String> = std::iter::once("None".to_owned()).chain(named).collect();
            importing.set_presets(names(all.iter().map(String::as_str)));
            let mut manual: Vec<&Collection> =
                model.library.collections().filter(|c| matches!(c.kind, Kind::Manual(_))).collect();
            manual.sort_by_key(|c| c.name.to_lowercase());
            self.collections = manual.iter().map(|c| c.id).collect();
            let all = std::iter::once("None").chain(manual.iter().map(|c| c.name.as_str()));
            importing.set_collections(names(all));
        }
        let at = |found: Option<usize>| found.map_or(0, |i| i as i32 + 1);
        let preset = plan.preset.as_ref();
        importing.set_preset(at(preset.and_then(|p| self.presets.iter().position(|q| p == q))));
        let chosen = plan.collection;
        importing
            .set_collection(at(chosen.and_then(|c| self.collections.iter().position(|d| c == *d))));
    }

    /// Dialogs of the library. Returns false for any other.
    pub fn show_dialog(
        &mut self,
        ui: &ui::App,
        model: &Model,
        opened: bool,
        cache_bytes: u64,
    ) -> bool {
        let dialogs = ui.global::<ui::Dialogs>();
        match &model.dialog {
            Some(Dialog::Collection { id, is_set }) => {
                if opened {
                    let old = id.and_then(|id| model.library.collection(id));
                    dialogs.set_collection_name(old.map_or("", |c| c.name.as_str()).into());
                    dialogs.set_collection_title(match (old, is_set) {
                        (Some(_), _) => "Rename".into(),
                        (None, true) => "New collection set".into(),
                        (None, false) => "New collection".into(),
                    });
                    let button = if old.is_some() { "Rename" } else { "Create" };
                    dialogs.set_collection_button(button.into());
                    let count = if id.is_some() || *is_set { 0 } else { model.targets().len() };
                    dialogs.set_collectable(count as i32);
                }
                dialogs.set_collect_selected(model.collect_selected);
                dialogs.set_current(ui::Dialog::Collection);
            }
            Some(Dialog::Rules(id)) => {
                if opened {
                    let old = id.and_then(|id| model.library.collection(id));
                    dialogs.set_collection_name(model.rules_name.as_str().into());
                    let title =
                        if old.is_some() { "Smart collection" } else { "New smart collection" };
                    dialogs.set_collection_title(title.into());
                    let button = if old.is_some() { "Save" } else { "Create" };
                    dialogs.set_collection_button(button.into());
                }
                dialogs.set_rules_any(model.rules.any);
                let old = dialogs.get_rules();
                let is_new = opened || old.row_count() != model.rules.rules.len();
                let rows: Vec<ui::RuleRow> = model.rules.rules.iter().map(rule_row).collect();
                if is_new {
                    dialogs.set_rules(model_of(rows));
                } else {
                    for (i, mut row) in rows.into_iter().enumerate() {
                        let Some(before) = old.row_data(i) else { continue };
                        // New lists would look like a change every time.
                        if before.field == row.field {
                            (row.tests, row.choices) =
                                (before.tests.clone(), before.choices.clone());
                        }
                        if before != row {
                            old.set_row_data(i, row);
                        }
                    }
                }
                let found = model.rules_find();
                let text = if found == 1 { "1 photo".into() } else { format!("{found} photos") };
                dialogs.set_rules_found(text.into());
                dialogs.set_current(ui::Dialog::Rules);
            }
            Some(Dialog::Keywords) => {
                self.suggested = model.suggested(&model.tags());
                let hints: Vec<SharedString> =
                    self.suggested.iter().map(|t| t.name.as_str().into()).collect();
                set_list(dialogs.get_keyword_hints(), hints, |l| dialogs.set_keyword_hints(l));
                dialogs.set_keyword_count(model.targets().len() as i32);
                dialogs.set_current(ui::Dialog::Keywords);
            }
            Some(Dialog::Keyword(id)) => {
                if let Some(keyword) = model.library.keyword(*id).filter(|_| opened) {
                    dialogs.set_keyword_name(keyword.name.as_str().into());
                    dialogs.set_keyword_synonyms(keyword.synonyms.join(", ").into());
                }
                dialogs.set_current(ui::Dialog::Keyword);
            }
            Some(Dialog::RemoveRejected) => {
                if opened {
                    let rejected = model.rejected();
                    dialogs.set_rejected_count(rejected.len() as i32);
                    dialogs.set_rejected_place(model.source_name().into());
                    dialogs.set_rejected_about(bin_text(&model.files_to_bin(&rejected)).into());
                }
                dialogs.set_current(ui::Dialog::Rejected);
            }
            Some(Dialog::Report(report)) => {
                if opened {
                    dialogs.set_report_title(report.title.as_str().into());
                    dialogs.set_report(names(report.lines.iter().map(String::as_str)));
                }
                let undo = report.undo.map(Offer::UndoBatch);
                dialogs.set_report_undoes(undo.is_some_and(|o| model.still_offers(&o)));
                dialogs.set_report_selects(!report.photos.is_empty());
                dialogs.set_report_retries(!report.again.is_empty());
                dialogs.set_report_stopped(report.stopped);
                dialogs.set_current(ui::Dialog::Report);
            }
            Some(Dialog::Problem(text)) => {
                if opened {
                    dialogs.set_problem(text.as_str().into());
                    dialogs.set_has_page(!HOME.is_empty());
                }
                dialogs.set_current(ui::Dialog::Problem);
            }
            Some(Dialog::Settings) => {
                dialogs.set_appearance(match (model.follows_system, model.light_theme) {
                    (true, _) => 2,
                    (_, light) => light.into(),
                });
                dialogs.set_sidecars(model.library.setting("sidecars") == Some("on"));
                dialogs.set_auto_advance(model.auto_advance);
                dialogs.set_speed_edit(model.speed_edit);
                dialogs.set_updates(model.library.setting("updates") == Some("on"));
                dialogs.set_has_page(!HOME.is_empty());
                let at = INTERFACE_SIZES.iter().position(|s| *s == model.interface_size());
                dialogs.set_interface_size(at.unwrap_or(1) as i32);
                let size = model.library.setting("cache_gb").and_then(|v| v.parse().ok());
                let size = size.unwrap_or(crate::app::CACHE_GB);
                let at = CACHE_SIZES.iter().position(|s| *s >= size);
                dialogs.set_cache_size(at.unwrap_or(CACHE_SIZES.len() - 1) as i32);
                if opened {
                    let used = cache_bytes as f64 / 1e9;
                    dialogs.set_cache_used(match used {
                        0.0 => "Nothing is stored yet".into(),
                        ..0.05 => "Less than 0.1 GB used".into(),
                        _ => format!("{used:.1} GB used").into(),
                    });
                }
                dialogs.set_current(ui::Dialog::Settings);
            }
            _ => return false,
        }
        true
    }
}

fn rule_row(rule: &pm_catalog::Rule) -> ui::RuleRow {
    let field = RuleField::ALL.iter().position(|f| *f == rule.field).unwrap_or(0);
    let tests = rule.field.tests();
    let choices = rule.field.choices();
    ui::RuleRow {
        field: field as i32,
        tests: names(tests.iter().map(|t| t.label(rule.field))),
        test: tests.iter().position(|t| *t == rule.test).unwrap_or(0) as i32,
        choices: names(choices.iter().copied()),
        choice: choices.iter().position(|c| *c == rule.value).map_or(-1, |i| i as i32),
        value: rule.value.as_str().into(),
    }
}

impl Model {
    fn save_named(&mut self, name: &str) {
        match self.dialog.clone() {
            Some(Dialog::Collection { id, is_set }) => {
                let old = id.and_then(|id| self.library.collection(id)).map(|c| c.kind.clone());
                let new = if is_set { Kind::Set } else { Kind::Manual(Default::default()) };
                self.save_collection(id, name, old.unwrap_or(new));
            }
            Some(Dialog::Rules(id)) => {
                self.save_collection(id, name, Kind::Smart(self.rules.clone()));
            }
            _ => {}
        }
    }
}

/// Passes what the user does in these panels on to the model.
pub fn connect(ui: &ui::App, model: &Rc<RefCell<Model>>, shelf: &Shared) {
    // `release` gives the keyboard back to the photo afterwards.
    macro_rules! on {
        ($global:ident . $name:ident $release:ident,
            |$m:ident, $s:ident $(, $arg:ident)*| $body:expr) => {{
            let (model, shelf, weak) = (model.clone(), shelf.clone(), ui.as_weak());
            ui.global::<ui::$global>().$name(move |$($arg),*| {
                {
                    #[allow(unused_mut)]
                    let mut $m = model.borrow_mut();
                    #[allow(unused_variables)]
                    let $s = shelf.borrow();
                    $body;
                }
                if let (true, Some(ui)) = (on!(@ $release), weak.upgrade()) {
                    ui.invoke_focus_photo();
                }
            });
        }};
        (@ release) => { true };
        (@ keep) => { false };
    }
    let place = |i: i32| usize::try_from(i).unwrap_or(0);

    on!(Sources.on_choose release, |m, s, i| {
        let source = s.rows.get(place(i)).and_then(|r| r.source.clone());
        if let Some(source) = source {
            if m.screen == Screen::Import || m.screen == Screen::Develop {
                m.show_screen(Screen::Grid);
            }
            m.browse_source(source, None);
        }
    });
    on!(Sources.on_toggle release, |m, s, i| {
        let source = s.rows.get(place(i)).and_then(|r| r.source.as_ref());
        source.map(|source| m.toggle_source(source))
    });
    on!(Sources.on_menu release, |m, s, i, x, y| {
        s.rows.get(place(i)).map(|row| m.open_source_menu(row, [x, y]))
    });
    on!(Sources.on_drop release, |m, s, i| {
        m.drop_photos(s.rows.get(place(i)).and_then(|row| row.source.as_ref()));
    });

    on!(Filters.on_search keep, |m, s, text| m.change_filter(|f| f.text = text.into()));
    on!(Filters.on_toggle_flag release, |m, s, i| {
        let flag = [Flag::Rejected, Flag::None, Flag::Picked][place(i).min(2)];
        m.change_filter(|f| {
            if !f.flags.remove(&flag) {
                f.flags.insert(flag);
            }
        });
    });
    on!(Filters.on_set_stars release, |m, s, n| m.change_filter(|f| f.stars = place(n) as u8));
    on!(Filters.on_compare_menu release, |m, s, x, y| m.open_compare_menu([x, y]));
    on!(Filters.on_toggle_label release, |m, s, i| {
        let label = Label::ALL[place(i).min(5)];
        m.change_filter(|f| {
            if !f.labels.remove(&label) {
                f.labels.insert(label);
            }
        });
    });
    on!(Sources.on_add_menu release, |m, s, x, y| m.open_add_menu([x, y]));
    on!(Filters.on_state_menu release, |m, s, x, y| {
        m.open_state_menu([x, y]);
        m.dirty = true;
    });
    on!(Filters.on_toggle_columns release, |m, s| m.filter_columns = !m.filter_columns);
    on!(Filters.on_toggle_value release, |m, s, column, row| {
        let value = s.values.get(place(column)).and_then(|v| v.get(place(row))).cloned();
        let column = pm_catalog::Column::ALL.get(place(column));
        if let (Some(column), Some(value)) = (column, value) {
            let held = m.is_adding();
            m.change_filter(|f| {
                let chosen = f.columns.entry(*column).or_default();
                let was_on = chosen.contains(&value);
                let was_alone = chosen.len() == 1;
                // Like in the grid: a click chooses one, and with Command more.
                if !held {
                    chosen.clear();
                }
                if was_on && (held || was_alone) {
                    chosen.remove(&value);
                } else {
                    chosen.insert(value);
                }
                if chosen.is_empty() {
                    f.columns.remove(column);
                }
            });
        }
    });
    on!(Filters.on_clear release, |m, s| m.change_filter(|f| *f = Filter::default()));
    on!(Filters.on_cull_unseen release, |m, s| m.cull_unseen());
    on!(Filters.on_look_everywhere release, |m, s| m.browse_source(Source::All, None));
    on!(Filters.on_set_sort release, |m, s, i| {
        m.query.sort.by = SortBy::ALL[place(i).min(SortBy::ALL.len() - 1)];
        m.relist();
    });
    on!(Filters.on_turn_sort release, |m, s| {
        m.query.sort.descending = !m.query.sort.descending;
        m.relist();
    });
    on!(Filters.on_set_thumb_size keep, |m, s, share| m.set_thumb_share(share));

    on!(Details.on_set_stars release, |m, s, n| m.rate(place(n) as u8, false));
    on!(Details.on_set_flag release, |m, s, i| {
        m.flag([Flag::Rejected, Flag::None, Flag::Picked][place(i).min(2)], false)
    });
    on!(Details.on_set_label release, |m, s, i| m.label(Label::ALL[place(i).min(5)], false));
    on!(Details.on_toggle release, |m, s, i| {
        if !m.closed_details.remove(&place(i)) {
            m.closed_details.insert(place(i));
        }
    });
    on!(Details.on_nudge release, |m, s, which, steps| m.quick_develop(place(which), steps));
    on!(Details.on_type keep, |m, s, text| m.keyword_search = text.into());
    on!(Details.on_add keep, |m, s, text| m.add_keywords(&text));
    on!(Details.on_remove release, |m, s, i| s.tags.get(place(i)).map(|t| m.tag(t.id, false)));
    on!(Details.on_use release, |m, s, i| s.suggested.get(place(i)).map(|t| m.use_keyword(t.id)));
    on!(Details.on_edit release, |m, s, i| {
        s.tags.get(place(i)).map(|t| m.dialog = Some(Dialog::Keyword(t.id)))
    });
    on!(Details.on_write keep, |m, s, field, text| {
        Field::ALL.get(place(field)).map(|f| m.write_draft(*f, &text))
    });
    on!(Details.on_written keep, |m, s| m.finish_draft());

    on!(Importing.on_choose_folder release, |m, s, which, x, y| {
        m.actions.push(match which {
            0 => Action::ChooseImportFrom([x, y]),
            1 => Action::ChooseImportFolder(ImportFolder::Into),
            _ => Action::ChooseImportFolder(ImportFolder::Backup),
        });
    });
    on!(Importing.on_clear_backup release, |m, s| m.import.plan.backup = None);
    on!(Importing.on_set_handling release, |m, s, i| {
        m.import.plan.handling = [Handling::Copy, Handling::Move, Handling::Add][place(i).min(2)];
    });
    on!(Importing.on_set_layout release, |m, s, i| {
        m.import.plan.layout = Layout::ALL[place(i).min(Layout::ALL.len() - 1)];
    });
    on!(Importing.on_set_naming release, |m, s, i| {
        m.import.plan.naming = NAMES[place(i).min(NAMES.len() - 1)].0.into();
    });
    on!(Importing.on_set_preset release, |m, s, i| {
        m.import.plan.preset = place(i).checked_sub(1).and_then(|i| s.presets.get(i).cloned());
    });
    on!(Importing.on_set_workflow release, |m, s, i| {
        let flow = place(i).checked_sub(1).and_then(|i| m.workflows.workflows.get(i));
        m.import.plan.workflow = flow.map(|w| w.name.clone());
    });
    on!(Importing.on_set_collection release, |m, s, i| {
        let at = place(i).checked_sub(1);
        m.import.plan.collection = at.and_then(|i| s.collections.get(i).copied());
    });
    on!(Importing.on_toggle_smart release, |m, s| {
        m.import.plan.smart_previews = !m.import.plan.smart_previews;
    });
    let (state, weak) = (model.clone(), ui.as_weak());
    ui.global::<ui::Importing>().on_write(move || {
        let Some(ui) = weak.upgrade() else { return };
        let importing = ui.global::<ui::Importing>();
        let plan = &mut state.borrow_mut().import.plan;
        plan.job = importing.get_job().into();
        plan.keywords = importing.get_keywords().into();
        plan.creator = importing.get_creator().into();
        plan.copyright = importing.get_copyright().into();
    });
    on!(Importing.on_tick release, |m, s, i| {
        m.tick([Ticks::New, Ticks::All, Ticks::None][place(i).min(2)]);
    });
    on!(Importing.on_start release, |m, s| m.confirm_import());
    on!(Importing.on_cancel release, |m, s| m.show_screen(Screen::Grid));

    on!(Dialogs.on_toggle_collect keep, |m, s| m.collect_selected = !m.collect_selected);
    on!(Dialogs.on_save_collection keep, |m, s, name| m.save_named(&name));
    on!(Dialogs.on_name_collection keep, |m, s, name| m.rules_name = name.into());
    on!(Dialogs.on_set_any keep, |m, s, any| m.rules.any = any);
    on!(Dialogs.on_set_rule_field keep, |m, s, i, field| {
        let field = RuleField::ALL[place(field).min(RuleField::ALL.len() - 1)];
        m.change_rule(place(i), |r| r.field = field);
    });
    on!(Dialogs.on_set_rule_test keep, |m, s, i, test| m.change_rule(place(i), |r| {
        if let Some(test) = r.field.tests().get(place(test)) {
            r.test = *test;
        }
    }));
    on!(Dialogs.on_set_rule_choice keep, |m, s, i, at| m.change_rule(place(i), |r| {
        if let Some(value) = r.field.choices().get(place(at)) {
            r.value = (*value).into();
        }
    }));
    on!(Dialogs.on_set_rule_value keep, |m, s, i, text| {
        m.change_rule(place(i), |r| r.value = text.into());
    });
    on!(Dialogs.on_add_rule keep, |m, s| m.rules.rules.push(RuleField::Keyword.rule()));
    on!(Dialogs.on_remove_rule keep, |m, s, i| {
        if place(i) < m.rules.rules.len() {
            m.rules.rules.remove(place(i));
        }
    });
    on!(Dialogs.on_type_keyword keep, |m, s, text| m.keyword_search = text.into());
    on!(Dialogs.on_use_keyword keep, |m, s, i| {
        if let Some(tag) = s.suggested.get(place(i)) {
            m.use_keyword(tag.id);
        }
        m.close_dialog();
    });
    on!(Dialogs.on_add_keywords keep, |m, s, text| {
        m.add_keywords(&text);
        m.close_dialog();
    });
    on!(Dialogs.on_save_keyword keep, |m, s, name, synonyms| {
        if let Some(Dialog::Keyword(id)) = m.dialog {
            m.change_keyword(id, &name, &synonyms);
        }
    });
    on!(Dialogs.on_remove_keyword keep, |m, s| {
        if let Some(Dialog::Keyword(id)) = m.dialog {
            m.remove_keyword(id);
        }
    });
    on!(Dialogs.on_remove_rejected keep, |m, s, files| m.remove_rejected(files));
    on!(Dialogs.on_set_appearance keep, |m, s, i| {
        m.follows_system = i == 2;
        if i < 2 {
            m.light_theme = i == 1;
        }
    });
    on!(Dialogs.on_toggle_sidecars keep, |m, s| {
        let on = m.library.setting("sidecars") == Some("on");
        m.library.set_setting("sidecars", if on { "off" } else { "on" });
    });
    on!(Dialogs.on_toggle_updates keep, |m, s| m.toggle_updates());
    on!(Dialogs.on_toggle_auto_advance keep, |m, s| m.auto_advance = !m.auto_advance);
    on!(Dialogs.on_toggle_speed_edit keep, |m, s| m.speed_edit = !m.speed_edit);
    on!(Dialogs.on_set_cache_size keep, |m, s, i| {
        let size = CACHE_SIZES[place(i).min(CACHE_SIZES.len() - 1)];
        m.library.set_setting("cache_gb", size.to_string());
        m.actions.push(Action::SettingsChanged);
    });
    on!(Dialogs.on_set_interface_size keep, |m, s, i| {
        m.set_interface_size(INTERFACE_SIZES[place(i).min(INTERFACE_SIZES.len() - 1)]);
    });
    on!(Dialogs.on_copy_problem keep, |m, s| {
        if let Some(Dialog::Problem(text)) = m.dialog.clone() {
            m.actions.push(Action::Copy(text));
        }
    });
    on!(Dialogs.on_open_problem_page keep, |m, s| {
        m.actions.push(Action::OpenPage(problem_page()));
    });
    on!(Dialogs.on_back_up keep, |m, s| m.actions.push(Action::BackUp));
    on!(Dialogs.on_show_catalog keep, |m, s| m.actions.push(Action::ShowCatalog));

    let (state, weak) = (model.clone(), ui.as_weak());
    ui.global::<ui::Stage>().on_strip_clicked(move |x| {
        if let Some(ui) = weak.upgrade() {
            state.borrow_mut().strip_clicked(x, ui.get_strip_width());
            ui.invoke_focus_photo();
        }
    });
    let (state, weak) = (model.clone(), ui.as_weak());
    ui.global::<ui::Stage>().on_strip_right_clicked(move |x, window_x, window_y| {
        if let Some(ui) = weak.upgrade() {
            let width = ui.get_strip_width();
            state.borrow_mut().strip_right_clicked(x, width, [window_x, window_y]);
            ui.invoke_focus_photo();
        }
    });
    let (state, weak) = (model.clone(), ui.as_weak());
    ui.global::<ui::Stage>().on_strip_scrolled(move |by| {
        if let Some(ui) = weak.upgrade() {
            state.borrow_mut().strip_scrolled(by, ui.get_strip_width());
        }
    });
}

/// The name of the photo and how it was taken, to show on top of it.
pub fn info_text(model: &Model) -> String {
    let Some(id) = model.current().filter(|_| model.show_info && model.screen.shows_photo()) else {
        return String::new();
    };
    let facts = model.library.file_of(id).map(|f| &f.facts);
    let taken = facts.and_then(|f| f.taken).map(pm_catalog::time::Civil::from_seconds);
    let lines = [
        model.name_of(id),
        taken.map(|t| t.read_out()).unwrap_or_default(),
        facts.map(|f| f.lens.to_string()).unwrap_or_default(),
        model.exposure_of(id),
    ];
    lines.into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_maker_that_all_cameras_share_goes_without_saying() {
        let short = |names: &[&str]| -> Vec<String> {
            let names: Vec<String> = names.iter().map(|n| (*n).into()).collect();
            let word = shared_word(&names);
            names.iter().map(|n| n[word..].to_owned()).collect()
        };
        let canon = short(&["Canon EOS M50 Mark II", "Canon EOS R6"]);
        assert_eq!(canon, ["EOS M50 Mark II", "EOS R6"]);
        assert_eq!(short(&["Canon EOS R6", "SONY ILCE-7M4"]), ["Canon EOS R6", "SONY ILCE-7M4"]);
        assert_eq!(short(&["Canon EOS R6", "Canon"]), ["Canon EOS R6", "Canon"]);
        assert!(short(&[]).is_empty());
    }
}
