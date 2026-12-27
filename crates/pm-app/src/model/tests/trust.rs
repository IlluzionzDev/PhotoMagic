//! What must not happen by accident while many photos are worked on.

use std::path::Path;

use pm_ai::Skill;
use pm_catalog::{ExportState, Field, Rule, Rules};
use pm_export::{Existing, ExportOptions, MarkKind, Watermark};

use super::*;
use crate::model::workflows::{Run, Step, StepKind, Wish, Workflow};

fn all_models() -> Vec<Skill> {
    pm_ai::Models::all().iter().map(|known| known.skill).collect()
}

/// The library with all five photos selected, and all models there.
fn several() -> Model {
    let mut m = model();
    m.ai.ready = all_models();
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    m.actions.clear();
    m
}

fn reject(m: &mut Model, index: usize) {
    let id = m.photos[index];
    m.step("Reject", |l| l.change_all(&[id], |p| p.flag = Flag::Rejected));
    m.actions.clear();
}

/// What was said last, and the button next to it.
fn said(m: &mut Model) -> (String, Option<Offer>) {
    let mut last = Default::default();
    for action in std::mem::take(&mut m.actions) {
        match action {
            Action::Say { text, offer } => last = (text, offer),
            Action::Warn(text) => last = (text, None),
            _ => {}
        }
    }
    last
}

#[test]
fn a_copied_look_only_brings_ai_denoise_along_if_that_was_ticked() {
    let mut m = model();
    m.edit("", "", |s| (s.denoise, s.exposure, s.noise_colour) = (60.0, 1.0, 40.0));
    let usual = m.copy_groups.clone();
    m.copy(&usual);
    let (text, _) = said(&mut m);
    assert!(text.contains("without") && text.contains("AI denoise"), "{text}");
    go(&mut m, 1);
    press(&mut m, "Cmd+V");
    assert_eq!((of(&m, 1).denoise, of(&m, 1).exposure), (0.0, 1.0));
    go(&mut m, 0);
    m.copy(&[Group::Denoise]);
    go(&mut m, 1);
    press(&mut m, "Cmd+V");
    assert_eq!(of(&m, 1).denoise, 60.0);
}

#[test]
fn copied_settings_are_still_there_after_a_restart() {
    let mut m = model();
    m.edit("", "", |s| s.exposure = 1.0);
    m.copy(&[Group::Light]);
    let mut again = model();
    again.library.set_setting("copied", m.library.setting("copied").unwrap().to_owned());
    assert!(!again.has_copied());
    again.recall_copied();
    press(&mut again, "Cmd+V");
    assert_eq!(of(&again, 0).exposure, 1.0);
}

#[test]
fn rejected_photos_are_left_alone_unless_nothing_else_is_selected() {
    let mut m = several();
    reject(&mut m, 1);
    reject(&mut m, 3);
    assert_eq!(m.scope(), "3 photos, 2 rejected left out");
    m.edit_all(&Change::Nudge(Slider::Exposure, 1.0));
    m.finish_pending();
    assert_eq!(edited(&m), [0, 2, 4]);
    assert!(said(&mut m).0.ends_with(", 2 rejected left out"));
    // Marks are about the photo and not about its look, so they go to all.
    press(&mut m, "3");
    assert!((0..5).all(|i| m.library.photo(m.photos[i]).unwrap().rating == 3));

    m.selection = [1, 3].into();
    m.index = 1;
    assert_eq!(m.scope(), "2 selected photos");
    m.edit_all(&Change::Nudge(Slider::Exposure, 1.0));
    m.finish_pending();
    assert_eq!(edited(&m), [0, 1, 2, 3, 4], "nobody else can be meant");
}

#[test]
fn settings_are_not_passed_on_to_rejected_photos() {
    let mut m = several();
    reject(&mut m, 2);
    m.show_screen(Screen::Develop);
    ready(&mut m);
    m.auto_sync = true;
    m.row_type(row(Slider::Contrast), "20");
    m.finish_pending();
    assert_eq!(edited(&m), [0, 1, 3, 4]);
    assert_eq!(m.others_to_edit(), (3, 1));
}

#[test]
fn what_was_done_to_all_at_once_does_not_make_any_one_precious() {
    let mut m = several();
    m.edit_all(&Change::Nudge(Slider::Exposure, 1.0));
    m.finish_pending();
    assert!((0..5).all(|i| m.is_edited(m.photos[i]) && !m.is_worked_on(m.photos[i])));
    // Work on one of them counts, also if it is one of many again after that.
    m.selection = [2].into();
    m.show_screen(Screen::Develop);
    go(&mut m, 2);
    m.row_type(row(Slider::Contrast), "20");
    assert!(m.is_worked_on(m.photos[2]));
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    m.edit_all(&Change::Nudge(Slider::Exposure, 1.0));
    m.finish_pending();
    let precious: Vec<usize> = (0..5).filter(|i| m.is_worked_on(m.photos[*i])).collect();
    assert_eq!(precious, [2]);
}

#[test]
fn photos_that_only_have_the_look_of_their_import_are_unedited_for_a_workflow() {
    let mut m = model();
    let preset =
        Preset::new("Test", Patch::copy(&changed(|s| s.vibrance = 15.0), &[Group::Presence]));
    m.presets = super::library(&preset);
    let plan = ImportPlan { id: 9, preset: Some("Mine/Test".into()), ..ImportPlan::default() };
    let new = m.arrived(&[arrival(5), arrival(6)], &plan);
    follow(&mut m);
    assert!(new.iter().all(|id| m.is_edited(*id) && !m.is_changed(*id) && !m.is_worked_on(*id)));

    let steps = vec![Step::BlackAndWhite];
    let flow = Workflow { name: "Grey".into(), steps, only_unedited: true, ..Workflow::default() };
    m.workflows.workflows = vec![flow];
    m.show_screen(Screen::Grid);
    m.select_photos(&new);
    m.run_workflow(0);
    m.finish_pending();
    assert!(new.iter().all(|id| m.settings_for(*id).unwrap().monochrome));
    // By now they have changed. Somebody may still want it to be done.
    m.actions.clear();
    m.run_workflow(0);
    let (text, offer) = said(&mut m);
    assert!(text.contains("edited already"), "{text}");
    assert!(matches!(offer, Some(Offer::DoAnyway(again)) if again.photos.len() == 2));
}

#[test]
fn an_export_never_takes_the_place_of_another_photo() {
    let folder = std::env::temp_dir().join(format!("photomagic-trust-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut m = model();
    let photos = m.photos.clone();
    let numbered = ExportOptions {
        folder: Some(folder.clone()),
        naming: "trip {number}".into(),
        ..Default::default()
    };
    let export = |m: &mut Model, which: &[usize], options: &ExportOptions| -> Vec<String> {
        let these: Vec<PhotoId> = which.iter().map(|i| photos[*i]).collect();
        let batch = m.export_batch(&these, vec![options.clone()]);
        let names: Vec<String> = these.iter().map(|id| batch.names[id][0].clone()).collect();
        for (id, name) in these.iter().zip(&names) {
            let path = folder.join(format!("{name}.jpg"));
            std::fs::write(&path, "").unwrap();
            m.library.note_made(&path, *id, 0, (pattern(options), "JPEG", ""));
        }
        names
    };
    assert_eq!(export(&mut m, &[0, 1], &numbered), ["trip 0001", "trip 0002"]);
    // Others count on, and the same ones keep their names whatever the order.
    assert_eq!(export(&mut m, &[2, 3], &numbered), ["trip 0003", "trip 0004"]);
    assert_eq!(export(&mut m, &[3, 0], &numbered), ["trip 0004", "trip 0001"]);
    let batch = m.export_batch(&[photos[1]], vec![numbered.clone()]);
    assert_eq!(m.in_the_way(&batch), 1, "the user is asked before it is replaced");
    // Unless every file is to be a new one.
    let adding = ExportOptions { existing: Existing::Rename, ..numbered.clone() };
    assert_eq!(export(&mut m, &[0], &adding), ["trip 0005"]);

    let same = ExportOptions { naming: "same".into(), ..numbered };
    assert_eq!(export(&mut m, &[0], &same), ["same"]);
    assert_eq!(export(&mut m, &[1], &same), ["same-2"]);
    assert_eq!(export(&mut m, &[1, 0], &same), ["same-2", "same"]);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn what_a_model_was_fetched_for_is_not_forgotten() {
    let mut m = several();
    m.ai.ready.clear();
    press(&mut m, "Alt+K");
    let Some(Dialog::GetModel(skill)) = m.dialog else { panic!("it asks for the model") };
    m.get_model(skill);
    m.close_dialog();
    // Something else is selected by the time it is there.
    m.selection = [4].into();
    m.index = 4;
    m.ai.ready = all_models();
    m.actions.clear();
    m.model_arrived(skill, None);
    // It stays in the list, as nobody may be looking right now.
    let Some(Action::PutOff(wish, why)) = m.actions.pop() else { panic!("it is offered") };
    assert!(why.contains("5 photos"), "{why}");
    m.continue_with(Then::Carry(wish));
    let run = m.actions.iter().find_map(|a| match a {
        Action::Run(run) => Some(run),
        _ => None,
    });
    assert_eq!(run.unwrap().photos.len(), 5);

    // Whoever does not want the model does not want the rest either.
    m.ai.ready.retain(|s| *s != skill);
    press(&mut m, "Alt+K");
    m.close_dialog();
    m.ai.ready = all_models();
    m.actions.clear();
    m.model_arrived(skill, None);
    assert_eq!(said(&mut m).1, None);
}

/// An import of two photos, with a workflow to come after it.
fn about_to_import(steps: &[Step]) -> Model {
    let mut m = model();
    m.ai.ready = all_models();
    let flow = Workflow { name: "First".into(), steps: steps.to_vec(), ..Workflow::default() };
    m.workflows.workflows = vec![flow];
    m.look_in("/card".into());
    let found =
        |i: usize| Candidate { path: format!("/card/{i}.cr3").into(), known: false, shape: 1.5 };
    m.import_finds(vec![found(0)]);
    assert!(m.import.looking && m.import.ticked.len() == 1, "it is there before the rest is");
    m.import_found(vec![found(1)], 0, 0);
    assert_eq!(m.import.ticked, [0, 1].into());
    m.import.plan.handling = Handling::Add;
    m.import.plan.workflow = Some("First".into());
    m.actions.clear();
    m
}

fn has_started(m: &Model) -> bool {
    m.actions.iter().any(|a| matches!(a, Action::StartImport(_)))
}

#[test]
fn an_import_only_starts_once_its_workflow_can_be_run() {
    let mut m = about_to_import(&[Step::Paste]);
    m.confirm_import();
    assert!(!has_started(&m) && m.screen == Screen::Import && m.import.found.len() == 2);
    assert!(said(&mut m).0.contains("First"));

    let mut m = about_to_import(&[Step::LiftSubject(100.0)]);
    m.ai.ready.clear();
    m.confirm_import();
    assert!(!has_started(&m) && m.holds_import());
    let Some(Dialog::GetModel(skill)) = m.dialog else { panic!("it asks for the model") };
    // Finding someone takes two of them, and nobody is there to ask for the second.
    let also = m.needed_with(skill);
    assert_eq!(also.len(), 1);
    m.get_model(skill);
    assert!(m.ai.is_coming(skill) && m.ai.is_coming(also[0]));
    m.import_meanwhile();
    assert!(has_started(&m) && m.dialog.is_none());
    // The photos are there before the model is, so the workflow waits for it.
    m.actions.clear();
    let new = m.photos[..2].to_vec();
    m.run_after_import("First", new.clone());
    assert!(m.dialog.is_none() && m.actions.is_empty());
    m.ai.ready = vec![skill];
    m.model_arrived(skill, None);
    assert!(m.dialog.is_none() && m.actions.is_empty(), "it waits for the other one");
    m.ai.ready = all_models();
    m.model_arrived(also[0], None);
    let run = m.actions.iter().find_map(|a| match a {
        Action::Run(run) => Some(run),
        _ => None,
    });
    assert_eq!(run.unwrap().photos, new);
}

#[test]
fn leaving_a_comparison_ends_with_the_better_one() {
    let mut m = several();
    m.selection = [1, 2, 3].into();
    m.index = 1;
    m.show_screen(Screen::Compare);
    follow(&mut m);
    m.promote();
    follow(&mut m);
    assert_eq!((m.compare, m.index), (Compare::Reference(m.photos[2]), 3));
    press(&mut m, "Enter");
    follow(&mut m);
    assert_eq!((m.screen, m.index), (Screen::Loupe, 2));
}

#[test]
fn both_keys_together_add_everything_in_between() {
    let mut m = several();
    m.selection = [0].into();
    m.index = 0;
    m.held.command = true;
    m.select_photo(2);
    m.held.shift = true;
    (m.index, m.selection) = (3, [0, 3].into());
    m.select_photo(4);
    assert_eq!(m.selection, [0, 3, 4].into());
}

#[test]
fn photos_do_not_leave_the_library_when_a_collection_was_meant() {
    let mut m = several();
    let rule = Rule { value: "No".into(), ..Field::Exported.rule() };
    let rules = Rules { any: false, rules: vec![rule] };
    let id = m.library.add_collection("Good ones", None, Kind::Smart(rules));
    m.browse_source(Source::Collection(id), None);
    m.remove_photos();
    let (text, offer) = said(&mut m);
    assert!(text.contains("fills itself"), "{text}");
    assert!(m.library.live().count() == 5 && matches!(offer, Some(Offer::FromLibrary(_))));
}

#[test]
fn what_an_action_did_can_be_taken_away_from_all_of_them() {
    let mut m = several();
    press(&mut m, "Alt+K");
    assert!((0..5).all(|i| of(&m, i).masks.len() == 1));
    // Somebody has worked on this one since.
    let history = &mut m.documents.get_mut(&m.photos[3]).unwrap().history;
    history.now.masks[0].adjust.exposure = 1.0;
    history.commit("By hand", "", false);
    m.actions.clear();
    m.take_away(StepKind::DeepenSky);
    assert_eq!(said(&mut m).0, "Remove deeper sky: 4 photos");
    m.finish_pending();
    let left: Vec<usize> = (0..5).map(|i| of(&m, i).masks.len()).collect();
    assert_eq!(left, [0, 0, 0, 1, 0]);
    m.take_away(StepKind::LiftSubject);
    let (text, offer) = said(&mut m);
    assert!(text.contains("nothing to change") && offer.is_none(), "{text}");
}

#[test]
fn several_things_can_wait_for_models() {
    let mut m = several();
    m.ai.ready.clear();
    for key in ["Alt+K", "Alt+S"] {
        press(&mut m, key);
        let Some(Dialog::GetModel(skill)) = m.dialog else { panic!("{key} needs a model") };
        m.get_model(skill);
        m.close_dialog();
    }
    // Nothing of it is lost if the app is closed meanwhile.
    let waits: Vec<Again> = m.waits_for_models().collect();
    assert_eq!(
        waits.iter().map(|w| (w.stopped, w.photos.len())).collect::<Vec<_>>(),
        [(true, 5); 2]
    );
    m.ai.ready = all_models();
    m.dialog = Some(Dialog::Settings);
    m.actions.clear();
    for known in pm_ai::Models::all() {
        m.model_arrived(known.skill, None);
    }
    let offered = m.actions.iter().filter(|a| matches!(a, Action::PutOff(..))).count();
    assert_eq!((offered, m.dialog.clone()), (2, Some(Dialog::Settings)));
    assert_eq!(m.waits_for_models().count(), 0);
}

fn the_run(m: &mut Model) -> Run {
    let runs = std::mem::take(&mut m.actions).into_iter().filter_map(|a| match a {
        Action::Run(run) => Some(*run),
        _ => None,
    });
    let runs: Vec<Run> = runs.collect();
    let [run] = &runs[..] else { panic!("{} runs", runs.len()) };
    run.clone()
}

/// What the background would do when it comes to a photo.
fn brighten(m: &mut Model, run: &Run, index: usize, by: f32) {
    let id = m.photos[index];
    let base = m.settings_for(id).unwrap();
    let new = Settings { exposure: by, contrast: 5.0, ..base.clone() };
    assert!(m.worked_out(run.batch, &run.name, id, &base, new, run.together()));
}

/// A job of five photos that was stopped after the first one, as it was left over.
fn stopped() -> (Model, Run, Again) {
    let mut m = several();
    press(&mut m, "Cmd+U");
    let run = the_run(&mut m);
    brighten(&mut m, &run, 0, 0.5);
    // The second is worked on by hand while it is still going on.
    let by_hand = |s: &mut Settings| s.exposure = -1.0;
    go(&mut m, 1);
    m.edit("Exposure", "", by_hand);
    let left = m.photos[1..].to_vec();
    m.put_off(run.batch, &left);
    assert_eq!(m.close_batch(run.batch), 1);
    // And the third after that.
    go(&mut m, 2);
    m.edit("Exposure", "", by_hand);
    let wish = Wish { goes_on: Some(run.batch), ..run.wish.clone() };
    (m, run, Again { wish, photos: left, ..Again::default() })
}

#[test]
fn the_rest_of_a_job_respects_what_was_done_in_the_meantime() {
    let (mut m, first, again) = stopped();
    reject(&mut m, 4);
    m.show_screen(Screen::Grid);
    m.try_again(again);
    let run = the_run(&mut m);
    assert_eq!((run.photos.len(), run.spared.rejected), (3, 1));
    assert_eq!(run.batch, first.batch, "all of it is one thing to undo");
    (1..4).for_each(|i| brighten(&mut m, &run, i, 0.5));
    assert_eq!(m.close_batch(run.batch), 4);
    let exposures = |m: &Model| [0, 1, 2, 3, 4].map(|i| of(m, i).exposure);
    assert_eq!(exposures(&m)[..4], [0.5, -1.0, -1.0, 0.5], "what was done by hand has won");
    assert_eq!((of(&m, 1).contrast, of(&m, 4).contrast), (5.0, 0.0), "all else has arrived");
    m.undo_batch(run.batch);
    assert_eq!(exposures(&m)[..4], [0.0, -1.0, -1.0, 0.0]);
    assert_eq!(of(&m, 1).contrast, 0.0);
}

#[test]
fn going_on_never_leaves_half_a_job_that_cannot_be_undone() {
    let (mut m, first, again) = stopped();
    // The one that is done already is worked on once more.
    go(&mut m, 0);
    m.edit("Exposure", "", |s| s.exposure = 2.0);
    m.show_screen(Screen::Grid);
    m.try_all_again(vec![again]);
    let run = the_run(&mut m);
    assert_ne!(run.batch, first.batch, "the two are not next to each other");
    (1..5).for_each(|i| brighten(&mut m, &run, i, 0.5));
    let exposures = |m: &Model| [0, 1, 2, 3, 4].map(|i| of(m, i).exposure);
    assert_eq!(exposures(&m), [2.0, -1.0, -1.0, 0.5, 0.5], "hands still win");
    m.close_batch(run.batch);
    // The rest, the last edit, the two others by hand, and then what it began with.
    press(&mut m, "Cmd+Z");
    assert_eq!(exposures(&m), [2.0, -1.0, -1.0, 0.0, 0.0]);
    for _ in 0..4 {
        press(&mut m, "Cmd+Z");
    }
    assert_eq!(exposures(&m), [0.0; 5]);
}

#[test]
fn files_that_are_left_of_a_job_do_not_cost_what_was_done_by_hand() {
    let (mut m, _, again) = stopped();
    let seals = vec![Step::Label(Label::Green)];
    let names = vec![(m.photos[0], vec!["one".to_owned()])];
    let planned = Planned { outputs: vec![ExportOptions::default()], names, updates: false };
    let wish = Wish { goes_on: again.wish.goes_on, ..Wish::of_rest("Tone".into(), seals, planned) };
    let files = Again { wish, photos: vec![m.photos[0]], ..Again::default() };
    m.show_screen(Screen::Grid);
    m.actions.clear();
    m.try_all_again(vec![files, again]);
    let runs = std::mem::take(&mut m.actions).into_iter().filter_map(|a| match a {
        Action::Run(run) => Some(*run),
        _ => None,
    });
    // The background begins with the files, as it would.
    let runs: Vec<Run> = runs.collect();
    let runs: Vec<Run> =
        runs.into_iter().map(|r| if r.exports.is_empty() { r } else { m.begin(r) }).collect();
    let edits = runs.iter().find(|r| r.exports.is_empty()).unwrap().clone();
    (1..5).for_each(|i| brighten(&mut m, &edits, i, 0.5));
    let exposures = [0, 1, 2, 3, 4].map(|i| of(&m, i).exposure);
    assert_eq!(exposures, [0.5, -1.0, -1.0, 0.5, 0.5]);
}

#[test]
fn one_part_of_a_job_that_is_over_leaves_the_others_what_they_need() {
    let (mut m, first, again) = stopped();
    // The first photo has been changed, but still waits for a model.
    let again = Again { unready: vec![m.photos[0]], ..again };
    // The last of them had gone wrong, so it comes along with the rest.
    let (last, rest) = (again.photos[3], again.photos[..3].to_vec());
    let failed = Again { photos: vec![last], unready: Vec::new(), ..again.clone() };
    m.show_screen(Screen::Grid);
    m.actions.clear();
    m.try_all_again(vec![failed, Again { photos: rest, ..again }]);
    let runs = std::mem::take(&mut m.actions).into_iter().filter_map(|a| match a {
        Action::Run(run) => Some(*run),
        _ => None,
    });
    let runs: Vec<Run> = runs.collect();
    let counts: Vec<_> = runs.iter().map(|r| (r.photos.len(), r.deeds.len(), r.batch)).collect();
    assert_eq!(counts, [(1, 0, first.batch), (4, 1, first.batch)]);
    // The model is done before the others were looked at.
    assert_eq!(m.count_batch(first.batch), 1);
    (1..5).for_each(|i| brighten(&mut m, &runs[1], i, 0.5));
    let exposures = [0, 1, 2, 3, 4].map(|i| of(&m, i).exposure);
    assert_eq!(exposures, [0.5, -1.0, -1.0, 0.5, 0.5]);
}

#[test]
fn a_model_that_does_not_come_is_not_waited_for_in_silence() {
    let mut m = several();
    m.ai.ready.clear();
    for key in ["Alt+K", "Alt+S"] {
        press(&mut m, key);
        let Some(Dialog::GetModel(skill)) = m.dialog else { panic!("{key} needs a model") };
        m.get_model(skill);
        m.close_dialog();
    }
    m.actions.clear();
    m.model_arrived(Skill::Sky, Some("The connection was lost.".into()));
    let [Action::PutOff(wish, why)] = &m.actions[..] else { panic!("{:?}", m.actions) };
    assert!(why.contains("5 photos") && why.ends_with("the connection was lost"), "{why}");
    assert_eq!(wish.photos.as_ref().unwrap().len(), 5);
    assert_eq!(m.waits_for_models().count(), 1, "the other one still may come");
    // The offer asks for the model once more.
    let wish = wish.clone();
    m.continue_with(Then::Carry(wish));
    assert_eq!(m.dialog, Some(Dialog::GetModel(Skill::Sky)));
    m.close_dialog();
    // Nothing waits for this one, but nobody would hear of it otherwise.
    m.actions.clear();
    m.model_arrived(Skill::Depth, Some("There is no room on the disk".into()));
    assert!(matches!(&m.actions[..], [Action::Warn(text)] if text.contains("no room")));
    m.actions.clear();
    m.model_arrived(Skill::Depth, None);
    assert_eq!(m.actions, [], "it was stopped on purpose");
}

#[test]
fn a_report_offers_to_try_again_only_once() {
    let (mut m, _, again) = stopped();
    let report = Report { again: vec![again], stopped: true, ..Report::new("Oh", vec![]) };
    m.report(report.clone());
    m.actions.clear();
    m.try_reported_again();
    assert_eq!(m.actions[0], Action::UseUp(Box::new(report)));
}

#[test]
fn the_rest_of_a_job_can_wait_until_another_day() {
    let (mut m, _, again) = stopped();
    let text = serde_json::to_vec(&m.with_before(again)).unwrap();
    let again: Again = serde_json::from_slice(&text).unwrap();
    assert_eq!((again.before.len(), again.wish.goes_on), (2, None));
    // By then nobody can undo it any more, and numbers start afresh.
    m.log = Default::default();
    let again = m.take_up(again);
    m.try_again(again);
    let run = the_run(&mut m);
    (1..5).for_each(|i| brighten(&mut m, &run, i, 0.5));
    let exposures = [0, 1, 2, 3, 4].map(|i| of(&m, i).exposure);
    assert_eq!(exposures, [0.5, -1.0, -1.0, 0.5, 0.5]);
}

#[test]
fn a_rest_that_was_rejected_is_only_done_if_somebody_insists() {
    let (mut m, _, again) = stopped();
    (1..5).for_each(|i| reject(&mut m, i));
    m.try_again(again);
    let (text, offer) = said(&mut m);
    assert!(text.contains("rejected"), "{text}");
    let Some(Offer::DoAnyway(again)) = offer else { panic!("{text}") };
    m.try_again(*again);
    assert_eq!(the_run(&mut m).photos.len(), 4);
}

#[test]
fn undo_takes_back_an_edit_even_if_it_went_to_no_other_photo() {
    let mut m = several();
    m.edit_all(&Change::Nudge(Slider::Contrast, 10.0));
    m.finish_pending();
    (1..5).for_each(|i| reject(&mut m, i));
    m.show_screen(Screen::Develop);
    ready(&mut m);
    m.selection = (0..5).collect();
    m.auto_sync = true;
    m.row_type(row(Slider::Exposure), "1");
    m.finish_pending();
    assert_eq!((of(&m, 0).exposure, of(&m, 1).exposure), (1.0, 0.0));
    press(&mut m, "Cmd+Z");
    assert_eq!((of(&m, 0).exposure, of(&m, 0).contrast), (0.0, 10.0));
    assert_eq!(of(&m, 1).contrast, 10.0, "the others have nothing to do with it");
}

#[test]
fn taking_a_bulk_edit_back_makes_no_photo_precious() {
    let mut m = several();
    m.edit_all(&Change::Nudge(Slider::Exposure, 1.0));
    m.finish_pending();
    press(&mut m, "Cmd+A");
    m.act_on_photos(Step::BlackAndWhite);
    m.finish_pending();
    let precious = |m: &Model| (0..5).filter(|i| m.is_worked_on(m.photos[*i])).count();
    press(&mut m, "Cmd+Z");
    assert!(!of(&m, 3).monochrome && of(&m, 3).exposure == 1.0);
    assert_eq!(precious(&m), 0);
    press(&mut m, "Cmd+Shift+Z");
    assert!(of(&m, 3).monochrome);
    assert_eq!(precious(&m), 0);
}

#[test]
fn a_kind_goes_back_to_the_folder_it_had_among_others() {
    let folder = std::env::temp_dir().join(format!("photomagic-kinds-{}", std::process::id()));
    let mut m = several();
    let name = m.exports.presets[1].name.clone();
    let own = folder.join(&name);
    std::fs::create_dir_all(&own).unwrap();
    m.export.folder = Some(folder.clone());
    m.export_scope = ExportScope::SelectedPhotos;
    m.choose_export_preset(1);
    assert_eq!(m.export.subfolder, "");
    let file = own.join("one.jpg");
    std::fs::write(&file, "").unwrap();
    m.library.note_made(&file, m.photos[0], 0, ("{name}", "JPEG, full size", ""));
    // The same if it is the only one that is ticked.
    m.exports.tick(1);
    assert_eq!(m.export_outputs()[0].subfolder, name);
    assert!(m.export_kinds()[0].2.ends_with(&name));
    m.exports.tick(1);
    m.choose_export_preset(1);
    assert_eq!(m.export.subfolder, name);
    // Nor does a workflow put new files next to the old ones.
    m.actions.clear();
    m.carry_out(Wish {
        photos: Some(vec![m.photos[0]]),
        steps: vec![Step::Export(name.clone())],
        ..Wish::default()
    });
    let run = m.actions.iter().find_map(|a| match a {
        Action::Run(run) => Some(run),
        _ => None,
    });
    assert_eq!(run.unwrap().exports[0].subfolder, name);

    // What was edited since is easily made once more.
    let id = m.photos[0];
    let look = m.library.photo(id).unwrap().look;
    m.library.note_made(&file, id, look, ("{name}", "JPEG, full size", ""));
    m.run(Command::Export);
    assert!(m.photos_of(ExportScope::ChangedSince).is_empty());
    m.close_dialog();
    go(&mut m, 0);
    m.edit("Exposure", "", |s| s.exposure = 1.0);
    m.run(Command::Export);
    assert_eq!(m.export_scopes().last().unwrap().1, "Changed since export");
    assert_eq!(m.photos_of(ExportScope::ChangedSince), [id]);
    m.close_dialog();
    m.export.folder = Some(folder.clone());

    // What is there may be something else than what is about to be made.
    let there = ExportOptions { existing: Existing::Ask, naming: "one".into(), ..m.export.clone() };
    let batch = m.export_batch(&[m.photos[0]], vec![there]);
    assert_eq!(m.in_the_way(&batch), 1);
    assert_eq!(m.made_otherwise(&batch), Some((1, "JPEG, full size".into())));
    std::fs::remove_dir_all(&folder).unwrap();
}

/// As if photos had been exported to a folder.
fn export_to(m: &mut Model, folder: &Path, photos: std::ops::Range<usize>) {
    std::fs::create_dir_all(folder).unwrap();
    let options = ExportOptions { folder: Some(folder.to_owned()), ..Default::default() };
    let (naming, kind, all) = made_with(&options);
    for i in photos {
        let (id, file) = (m.photos[i], folder.join(format!("{i}.jpg")));
        std::fs::write(&file, "").unwrap();
        let look = m.library.photo(id).unwrap().look;
        m.library.note_made(&file, id, look, (&naming, &kind, &all));
    }
}

fn brighter(m: &mut Model, photos: std::ops::Range<usize>) {
    m.index = photos.start;
    m.selection = photos.collect();
    m.edit_all(&Change::Nudge(Slider::Exposure, 0.5));
    m.finish_pending();
    m.actions.clear();
}

/// The folders in the export dialog, and what is said of each.
fn old_rows(m: &Model) -> Vec<(String, String)> {
    m.old_files_rows().into_iter().map(|row| (row.name, row.about)).collect()
}

/// Opens the dialog with only these folders ticked.
fn tick_old(m: &mut Model, names: &[&str]) {
    m.run(Command::Export);
    m.export_scope = ExportScope::ChangedSince;
    for old in &mut m.old_files {
        old.on = names.iter().any(|name| old.folder.ends_with(name));
    }
}

#[test]
fn only_the_files_that_were_ticked_are_brought_up_to_date() {
    let folder = std::env::temp_dir().join(format!("photomagic-old-{}", std::process::id()));
    let (proofs, finals) = (folder.join("Proofs"), folder.join("Finals"));
    let mut m = several();
    export_to(&mut m, &proofs, 0..5);
    brighter(&mut m, 0..5);
    export_to(&mut m, &finals, 0..5);
    brighter(&mut m, 0..2);
    m.run(Command::Export);
    m.export_scope = ExportScope::ChangedSince;
    let kind = "JPEG, quality 90, full size";
    assert_eq!(old_rows(&m)[0], ("Finals".into(), format!("2 files: {kind}")));
    assert_eq!(old_rows(&m)[1], ("Proofs".into(), format!("5 files: {kind}")));
    assert_eq!(m.export_button(), "Update 7 files", "they were made in one go");
    tick_old(&mut m, &["Finals"]);
    assert_eq!(m.export_button(), "Update 2 files");
    // At the same place and under the same names, in place of the old ones.
    let again = m.old_files_again();
    assert_eq!(again.len(), 1);
    let (photos, batch) = &again[0];
    assert_eq!(*photos, m.photos[..2]);
    assert_eq!(batch.names[&m.photos[1]], ["1"]);
    assert_eq!(batch.outputs[0].folder.as_ref(), Some(&finals));
    assert_eq!(batch.outputs[0].existing, Existing::Overwrite);
    // One of them was retouched somewhere else, which nobody wants to lose.
    std::fs::write(finals.join("1.jpg"), "retouched").unwrap();
    tick_old(&mut m, &["Finals", "Proofs"]);
    assert!(m.export_example().unwrap().starts_with("1 changed in another app is kept"));
    // Whether one may be replaced is found out when it is its turn, also after a pause.
    let planned = Planned {
        outputs: batch.outputs.iter().map(|o| (**o).clone()).collect(),
        names: Vec::new(),
        updates: batch.updates,
    };
    let planned = serde_json::to_string(&planned).unwrap();
    assert!(serde_json::from_str::<Planned>(&planned).unwrap().batch().updates);
    // Without the photo itself they would only get worse.
    let file = m.library.photo(m.photos[1]).unwrap().file;
    m.library.set_missing([file], true);
    tick_old(&mut m, &["Finals", "Proofs"]);
    assert_eq!(m.export_button(), "Update 5 files");
    let stay = "2 files stay as before, because the original photos are not there";
    assert_eq!(m.export_example().unwrap(), stay);
    m.library.set_missing([file], false);
    // Rejected ones are left out, unless somebody insists.
    m.close_dialog();
    reject(&mut m, 0);
    tick_old(&mut m, &["Finals"]);
    assert_eq!(m.export_button(), "Update 1 file");
    m.skip_rejected = false;
    assert_eq!(m.export_button(), "Update 2 files");
    tick_old(&mut m, &[]);
    assert!(m.export_example().is_err());
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn what_is_missing_for_some_files_does_not_hold_up_the_others() {
    let folder = std::env::temp_dir().join(format!("photomagic-lacks-{}", std::process::id()));
    let mut m = several();
    export_to(&mut m, &folder.join("Proofs"), 0..3);
    let logo = folder.join("logo.png");
    std::fs::write(&logo, "").unwrap();
    let mark = Watermark { kind: MarkKind::Image(logo.clone()), ..Default::default() };
    let marked = ExportOptions { watermark: Some(mark), ..Default::default() };
    let (naming, kind, all) = made_with(&marked);
    let id = m.photos[0];
    let (file, look) = (folder.join("Marked/0.jpg"), m.library.photo(id).unwrap().look);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "").unwrap();
    m.library.note_made(&file, id, look, (&naming, &kind, &all));
    brighter(&mut m, 0..3);
    tick_old(&mut m, &["Marked", "Proofs"]);
    assert_eq!(m.export_button(), "Update 4 files");
    std::fs::remove_file(&logo).unwrap();
    tick_old(&mut m, &["Marked", "Proofs"]);
    assert_eq!(m.export_button(), "Update 3 files");
    assert_eq!(m.export_example().unwrap(), "", "the folder says why, and is not ticked");
    let row = old_rows(&m).into_iter().find(|row| row.0 == "Marked").unwrap();
    assert_eq!(row.1, "1 file, but the picture for the watermark is not there any more");
    assert!(m.old_files_rows().iter().any(|row| row.name == "Marked" && !row.can));
    // Each reason is given for as many files as it is true for.
    let last = m.library.photo(m.photos[2]).unwrap().file;
    m.library.set_missing([last], true);
    let file = folder.join("Proofs/marked.jpg");
    std::fs::write(&file, "").unwrap();
    m.library.note_made(&file, id, look, (&naming, &kind, &all));
    tick_old(&mut m, &["Proofs"]);
    let text = m.export_example().unwrap();
    assert!(text.starts_with("2 files stay as before: 1 because the "), "{text}");
    assert!(text.contains(", 1 because the "), "{text}");
    m.library.set_missing([last], false);

    // What is on its way is not offered again, unless its photo has changed once more.
    tick_old(&mut m, &["Proofs"]);
    m.update_ticked();
    m.close_dialog();
    brighter(&mut m, 1..2);
    m.run(Command::Export);
    let rows = old_rows(&m);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().any(|(name, about)| name == "Proofs" && about.starts_with("2 files: ")));
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn old_files_can_stay_as_they_are() {
    let folder = std::env::temp_dir().join(format!("photomagic-stay-{}", std::process::id()));
    let finals = folder.join("Finals");
    let mut m = several();
    export_to(&mut m, &folder.join("Proofs"), 0..5);
    export_to(&mut m, &finals, 0..5);
    brighter(&mut m, 0..3);
    let changed = |m: &mut Model| {
        m.change_filter(|f| f.exported = Some(ExportState::Outdated));
        let count = m.photos.len();
        m.change_filter(|f| f.exported = None);
        count
    };
    let place = |m: &Model, name: &str| {
        m.old_files.iter().position(|old| old.folder.ends_with(name)).unwrap()
    };
    tick_old(&mut m, &["Finals", "Proofs"]);
    let (at, other) = (place(&m, "Finals"), place(&m, "Proofs"));
    m.keep_old_files(at);
    assert_eq!(said(&mut m).0, "3 files in “Finals” stay as they are");
    assert_eq!(m.export_button(), "Update 3 files");
    assert_eq!(changed(&mut m), 3, "the proofs are still old");
    m.keep_old_files(at);
    assert_eq!(m.export_button(), "Update 6 files");
    m.keep_old_files(at);
    m.keep_old_files(other);
    m.close_dialog();
    assert_eq!(changed(&mut m), 0);
    // It can be taken back later as well, and is only about these files.
    press(&mut m, "Cmd+Z");
    assert_eq!(changed(&mut m), 3);
    press(&mut m, "Cmd+Shift+Z");
    assert_eq!(changed(&mut m), 0);
    brighter(&mut m, 3..4);
    assert_eq!(changed(&mut m), 1);

    // Those that were deleted are made again only if somebody wants them.
    std::fs::remove_dir_all(&folder).unwrap();
    m.run(Command::Export);
    m.export_scope = ExportScope::ChangedSince;
    assert!(old_rows(&m)[0].1.starts_with("1 file, deleted or moved since"), "{:?}", old_rows(&m));
    assert!(m.old_files.iter().all(|old| old.gone && !old.on));
    m.old_files.iter_mut().for_each(|old| old.on = true);
    assert_eq!(m.export_button(), "Update 2 files");
    (0..2).for_each(|at| m.keep_old_files(at));
    assert_eq!(changed(&mut m), 0);
}

#[test]
fn changes_say_which_other_photos_they_go_to() {
    let mut m = several();
    m.show_screen(Screen::Develop);
    ready(&mut m);
    m.selection = (0..5).collect();
    let turned_on = |m: &mut Model| {
        m.auto_sync = false;
        m.run(Command::AutoSync);
        said(m).0
    };
    assert_eq!(turned_on(&mut m), "Changes also go to 4 others");
    reject(&mut m, 1);
    assert_eq!(turned_on(&mut m), "Changes also go to 3 others, 1 rejected left out");
    (2..5).for_each(|i| reject(&mut m, i));
    assert!(turned_on(&mut m).contains("only to the one on screen"));
    // Nothing is said about it with every change, and there is nothing to sync.
    m.row_type(row(Slider::Exposure), "1");
    m.finish_pending();
    assert!(!m.actions.iter().any(|a| matches!(a, Action::Say { .. })));
    assert_eq!((of(&m, 0).exposure, of(&m, 1).exposure), (1.0, 0.0));
    m.run(Command::Sync);
    assert!(m.dialog.is_none());
    assert!(said(&mut m).0.contains("nothing to sync"));
}
