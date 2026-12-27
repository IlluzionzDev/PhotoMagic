//! Doing things to many photos at once.

use super::*;
use pm_export::ExportOptions;

use crate::model::workflows::{
    Deed, Noise, Run, Step, StepKind, Wish, Workflow, WorkflowForm, WorkflowList,
};

/// The library with all five photos selected, and all models there.
fn several() -> Model {
    let mut m = model();
    m.ai.ready = pm_ai::Models::all().iter().map(|known| known.skill).collect();
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    m.actions.clear();
    m.library.writes.clear();
    m
}

fn workflow(name: &str, steps: &[Step]) -> Workflow {
    Workflow { name: name.into(), steps: steps.to_vec(), ..Workflow::default() }
}

/// Takes out what was handed to the background.
fn runs(model: &mut Model) -> Vec<Run> {
    let mut runs = Vec::new();
    for action in std::mem::take(&mut model.actions) {
        if let Action::Run(run) = action {
            runs.push(*run);
        }
    }
    runs
}

/// What the background would send back for a photo.
fn brighten(model: &mut Model, run: &Run, index: usize, by: f32) -> bool {
    let id = model.photos[index];
    let base = model.settings_of(id);
    let new = Settings { exposure: base.exposure + by, ..base.clone() };
    model.worked_out(run.batch, &run.name, id, &base, new, run.together())
}

#[test]
fn what_needs_no_look_is_done_at_once_and_undone_as_one() {
    let mut m = several();
    press(&mut m, "V");
    m.work_through(100);
    assert!((0..5).all(|i| of(&m, i).monochrome));
    assert!(runs(&mut m).iter().all(|r| r.deeds.is_empty()), "nothing is left to work out");
    press(&mut m, "Cmd+Z");
    assert!(edited(&m).is_empty());
    press(&mut m, "Cmd+Shift+Z");
    assert_eq!(edited(&m), [0, 1, 2, 3, 4]);
}

#[test]
fn what_needs_a_look_comes_back_later_and_is_still_one_step() {
    let mut m = several();
    press(&mut m, "Cmd+U");
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    assert_eq!((run.deeds.as_slice(), run.photos.len()), (&[Deed::AutoTone][..], 5));
    assert!(edited(&m).is_empty(), "nothing has been looked at yet");
    for i in 0..4 {
        assert!(brighten(&mut m, run, i, 0.5));
    }
    // Other work goes on in the meantime, and stays separate.
    go(&mut m, 4);
    m.row_type(row(Slider::Shadows), "10");
    assert!(brighten(&mut m, run, 4, 0.5));
    assert_eq!(m.close_batch(run.batch), 5);
    m.undo_batch(run.batch);
    assert_eq!((edited(&m), of(&m, 4).shadows), (vec![4], 10.0), "changed since, so kept");
    assert!(m.taken_back.contains(&run.batch));
}

#[test]
fn a_photo_that_somebody_is_at_is_not_overwritten() {
    let mut m = several();
    press(&mut m, "Cmd+U");
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    let id = m.photos[0];
    let base = m.settings_of(id);
    let new = Settings { exposure: 1.0, ..base.clone() };
    go(&mut m, 0);
    m.row_type(row(Slider::Contrast), "20");
    assert!(
        !m.worked_out(run.batch, &run.name, id, &base, new.clone(), run.together()),
        "it has changed"
    );
    assert_eq!((of(&m, 0).exposure, of(&m, 0).contrast), (0.0, 20.0));
    // With a look at how it is now it goes on, but what was done by hand stays.
    let base = m.settings_of(id);
    let new = Settings { exposure: 1.0, contrast: 5.0, ..base.clone() };
    assert!(m.worked_out(run.batch, &run.name, id, &base, new, run.together()));
    assert_eq!((of(&m, 0).exposure, of(&m, 0).contrast), (1.0, 20.0));
    // The next time it may do as it likes.
    m.close_batch(run.batch);
    press(&mut m, "Cmd+U");
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    let base = m.settings_of(id);
    let new = Settings { contrast: 5.0, ..base.clone() };
    assert!(m.worked_out(run.batch, "", id, &base, new, run.together()));
    assert_eq!(of(&m, 0).contrast, 5.0);
}

#[test]
fn undo_goes_back_in_the_order_that_things_reached_a_photo() {
    let mut m = several();
    press(&mut m, "Cmd+U");
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    assert!(brighten(&mut m, run, 1, 0.5));
    go(&mut m, 0);
    m.row_type(row(Slider::Contrast), "20");
    assert!(brighten(&mut m, run, 0, 0.5));
    m.close_batch(run.batch);
    m.show_screen(Screen::Grid);
    let now = |m: &Model| (of(m, 0).exposure, of(m, 0).contrast, of(m, 1).exposure);
    let mut seen = vec![now(&m)];
    for keys in ["Cmd+Z", "Cmd+Z", "Cmd+Shift+Z", "Cmd+Shift+Z"] {
        press(&mut m, keys);
        follow(&mut m);
        seen.push(now(&m));
    }
    // It never takes the work on the other photos along.
    let (all, by_hand, none) = ((0.5, 20.0, 0.5), (0.0, 20.0, 0.5), (0.0, 0.0, 0.5));
    assert_eq!(seen, [all, by_hand, none, by_hand, all]);
    assert!(m.taken_back.is_empty(), "nothing was called off");
}

#[test]
fn stars_given_by_hand_count_for_more_than_a_workflow() {
    let mut m = several();
    let steps = [Step::AutoTone, Step::Stars(3), Step::Label(Label::Green)];
    m.workflows.workflows = vec![workflow("Look", &steps)];
    m.run_workflow(0);
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    let marks = |m: &Model| -> Vec<(u8, Label)> {
        let photos = m.photos.iter().map(|p| m.library.photo(*p).unwrap());
        photos.map(|p| (p.rating, p.label)).collect()
    };
    // The first gets its stars before the workflow comes to it, the second after.
    let rate = |m: &mut Model, at: usize| {
        go(m, at);
        m.selection = [at].into();
        m.rate(5, false);
    };
    rate(&mut m, 0);
    for i in 0..3 {
        assert!(brighten(&mut m, run, i, 0.5));
        m.mark_worked(run, m.photos[i]);
    }
    rate(&mut m, 1);
    let (by_hand, done) = ((5, Label::Green), (3, Label::Green));
    assert_eq!(marks(&m)[..3], [by_hand, by_hand, done]);
    // Undoing it an hour later takes back what it did, and nothing else.
    go(&mut m, 2);
    m.show_screen(Screen::Develop);
    m.row_type(row(Slider::Shadows), "10");
    m.close_batch(run.batch);
    m.actions.clear();
    m.undo_batch(run.batch);
    assert_eq!(marks(&m)[..3], [(5, Label::None), (5, Label::None), done]);
    assert_eq!(edited(&m), [2]);
    // It says so, and stays where it is.
    let [Action::Say { text, .. }] = &m.actions[..] else { panic!("{:?}", m.actions) };
    assert_eq!(text, "Undone: Look, 2 photos. 1 kept, as it was edited since");
}

#[test]
fn what_comes_after_an_export_waits_for_the_files() {
    let mut m = several();
    let web = Step::Export("Web, 2048 pixels".into());
    let steps = [Step::Stars(2), web, Step::Label(Label::Green)];
    m.workflows.workflows = vec![workflow("Share", &steps)];
    m.run_workflow(0);
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    let run = m.begin(run.clone());
    let marks = |m: &Model, i: usize| {
        let photo = m.library.photo(m.photos[i]).unwrap();
        (photo.rating, photo.label)
    };
    assert!((0..5).all(|i| marks(&m, i) == (2, Label::None)));
    m.mark_exported(&run, m.photos[3]);
    assert_eq!((marks(&m, 3), marks(&m, 2)), ((2, Label::Green), (2, Label::None)));
    press(&mut m, "Cmd+Z");
    assert!((0..5).all(|i| marks(&m, i) == (0, Label::None)), "all of it is one step");
}

#[test]
fn a_mask_made_by_hand_joins_the_one_that_was_being_worked_out() {
    let mut m = several();
    let mask = |name: &str, shape: Shape| Mask {
        name: name.into(),
        parts: vec![shape.into()],
        ..Mask::default()
    };
    press(&mut m, "Cmd+U");
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    go(&mut m, 0);
    let own = mask("Own", Shape::Linear { from: [0.0, 0.0], to: [0.0, 0.5] });
    m.edit("Own", "added", |s| s.masks.push(own.clone()));
    let id = m.photos[0];
    let base = m.settings_of(id);
    let mut new = base.clone();
    let sky = mask("Deeper sky", Shape::Sky);
    new.masks.push(sky.clone());
    assert!(m.worked_out(run.batch, &run.name, id, &base, new, run.together()));
    assert_eq!(of(&m, 0).masks, [own.clone(), sky]);
    // Copied to the others, moved, and copied again, it is still one mask.
    m.copy(&[Group::Masks]);
    press(&mut m, "Cmd+A");
    press(&mut m, "Cmd+Shift+V");
    m.edit("Own", "", |s| s.masks[0].parts[0].inverted = true);
    m.copy(&[Group::Masks]);
    press(&mut m, "Cmd+Shift+V");
    m.work_through(100);
    assert!(of(&m, 0).masks[0].parts[0].inverted);
    assert!((1..5).all(|i| of(&m, i).masks == of(&m, 0).masks), "{:?}", of(&m, 1).masks);
}

#[test]
fn what_is_done_to_all_in_the_meantime_stays_too() {
    let mut m = several();
    press(&mut m, "Cmd+U");
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    press(&mut m, "V");
    m.work_through(100);
    let id = m.photos[1];
    let base = m.settings_of(id);
    let new = Settings { exposure: 1.0, monochrome: false, ..base.clone() };
    assert!(m.worked_out(run.batch, &run.name, id, &base, new, run.together()));
    assert!(of(&m, 1).monochrome && of(&m, 1).exposure == 1.0);
}

#[test]
fn a_batch_that_changed_nothing_leaves_nothing_to_undo() {
    let mut m = several();
    m.row_type(row(Slider::Exposure), "0.5");
    let before = edited(&m);
    press(&mut m, "Cmd+U");
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    assert!(brighten(&mut m, run, 1, 0.0));
    assert_eq!(m.close_batch(run.batch), 0);
    press(&mut m, "Cmd+Z");
    assert_ne!(edited(&m), before, "undo went on to the step before");
}

#[test]
fn matching_takes_the_light_of_the_current_photo() {
    let mut m = several();
    m.index = 2;
    let id = m.photos[2];
    press(&mut m, "Cmd+Alt+Shift+M");
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    assert_eq!((run.reference, run.photos.len()), (Some(id), 4));
    assert!(!run.photos.contains(&id), "the photo to match stays as it is");
    // Undo keeps the one to match among the selected, as it did not change.
    let run = run.clone();
    assert!(brighten(&mut m, &run, 0, 0.5));
    press(&mut m, "Cmd+Z");
    follow(&mut m);
    assert_eq!((m.index, m.selection.len()), (2, 5));
    // One photo has nothing to match.
    press(&mut m, "Cmd+D");
    press(&mut m, "Cmd+Alt+Shift+M");
    assert!(runs(&mut m).is_empty());
}

#[test]
fn noise_goes_by_the_iso() {
    let usual = Noise::default();
    let at = |iso| usual.amount_at(Some(iso));
    assert_eq!((at(400), at(800), at(1600), at(6400)), (None, Some(40.0), Some(50.0), Some(70.0)));
    assert_eq!(usual.amount_at(None), None, "not known to be a dark photo");
    let same = Noise { by_iso: false, amount: 30.0, from: 0 };
    assert_eq!((same.amount_at(None), same.amount_at(Some(100))), (Some(30.0), Some(30.0)));
    let most = Noise { amount: 100.0, from: 0, ..usual };
    assert_eq!((most.amount_at(Some(1)), most.amount_at(Some(204_800))), (Some(5.0), Some(100.0)));
}

#[test]
fn bulk_denoise_says_what_it_will_do_and_does_that() {
    // The photos were taken at ISO 100, 200, 400, 800 and 1600.
    let mut m = several();
    press(&mut m, "Alt+N");
    assert_eq!(m.dialog, Some(Dialog::Noise));
    let count = m.noise_count();
    assert_eq!((count.all, count.changed, count.isos), (5, 2, Some(800..=1600)));
    m.start_noise();
    m.work_through(100);
    let amounts: Vec<f32> = (0..5).map(|i| of(&m, i).denoise).collect();
    assert_eq!((amounts, m.dialog.clone()), (vec![0.0, 0.0, 0.0, 40.0, 50.0], None));
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    assert!(run.prepare, "so that nobody has to wait for it later");
    // And back again, which needs no getting ready.
    m.clear_noise();
    m.work_through(100);
    assert!((0..5).all(|i| of(&m, i).denoise == 0.0));
    assert!(runs(&mut m).iter().all(|r| !r.prepare));
}

#[test]
fn a_photo_at_a_low_iso_does_not_change_what_is_usual() {
    let mut m = several();
    m.selection = [0].into();
    press(&mut m, "Alt+N");
    assert_eq!((m.noise.from, m.noise_count().changed), (0, 1), "it was asked for");
    assert_eq!(m.usual_noise(), Noise::default());
    m.start_noise();
    m.work_through(10);
    assert!(of(&m, 0).denoise > 0.0);
    press(&mut m, "Cmd+A");
    press(&mut m, "Alt+N");
    assert_eq!((m.noise, m.noise_count().changed), (Noise::default(), 2));
    m.choose_noise_from(0);
    m.close_dialog();
    press(&mut m, "Alt+N");
    assert_eq!(m.noise.from, 0, "chosen by hand");
}

#[test]
fn a_workflow_marks_and_edits_in_one_step() {
    let mut m = several();
    let steps = [Step::Stars(4), Step::Label(Label::Green), Step::BlackAndWhite];
    m.workflows.workflows = vec![workflow("All of it", &steps)];
    press(&mut m, "Cmd+1");
    m.work_through(100);
    let marks = |m: &Model, i: usize| {
        let photo = m.library.photo(m.photos[i]).unwrap();
        (photo.rating, photo.label)
    };
    assert!((0..5).all(|i| marks(&m, i) == (4, Label::Green) && of(&m, i).monochrome));
    press(&mut m, "Cmd+Z");
    assert!((0..5).all(|i| marks(&m, i) == (0, Label::None) && !of(&m, i).monochrome));
    press(&mut m, "Cmd+Shift+Z");
    assert!((0..5).all(|i| marks(&m, i) == (4, Label::Green) && of(&m, i).monochrome));
    // There is nothing behind the other keys.
    m.actions.clear();
    press(&mut m, "Cmd+4");
    assert!(runs(&mut m).is_empty());
}

#[test]
fn a_photo_is_marked_once_it_has_been_worked_on() {
    let mut m = several();
    m.workflows.workflows = vec![workflow("Look", &[Step::AutoTone, Step::Stars(4)])];
    m.run_workflow(0);
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    let stars = |m: &Model| {
        m.photos.iter().map(|p| m.library.photo(*p).unwrap().rating).collect::<Vec<_>>()
    };
    assert_eq!(stars(&m), [0; 5]);
    for i in [0, 3] {
        assert!(brighten(&mut m, run, i, 0.5));
        m.mark_worked(run, m.photos[i]);
    }
    // It was already as it should be, so that only the stars are new.
    m.mark_worked(run, m.photos[4]);
    assert_eq!(stars(&m), [4, 0, 0, 4, 4]);
    assert_eq!(m.close_batch(run.batch), 3, "the others were not reached");
    press(&mut m, "Cmd+Z");
    assert_eq!((stars(&m), edited(&m)), (vec![0; 5], vec![]));
    press(&mut m, "Cmd+Shift+Z");
    assert_eq!((stars(&m), edited(&m)), (vec![4, 0, 0, 4, 4], vec![0, 3]));
}

#[test]
fn a_workflow_can_leave_edited_photos_alone() {
    let mut m = several();
    go(&mut m, 1);
    m.row_type(row(Slider::Exposure), "1");
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    m.workflows.workflows =
        vec![Workflow { only_unedited: true, ..workflow("Careful", &[Step::BlackAndWhite]) }];
    m.run_workflow(0);
    m.work_through(100);
    assert!(!of(&m, 1).monochrome);
    assert!([0, 2, 3, 4].iter().all(|i| of(&m, *i).monochrome));
}

#[test]
fn a_workflow_with_something_missing_does_nothing_at_all() {
    let mut m = several();
    let gone = Step::Preset { id: "mine/gone".into(), name: "Gone".into(), amount: 100.0 };
    m.workflows.workflows = vec![workflow("Broken", &[Step::Stars(2), gone])];
    m.run_workflow(0);
    assert!(matches!(&m.actions[..], [Action::Warn(problem)] if problem.contains("Gone")));
    assert!((0..5).all(|i| m.library.photo(m.photos[i]).unwrap().rating == 0));
}

#[test]
fn a_model_that_is_missing_is_asked_for_first_and_then_it_goes_on() {
    let mut m = several();
    m.ai.ready.clear();
    press(&mut m, "Alt+K");
    assert!(runs(&mut m).is_empty());
    assert!(matches!(m.dialog, Some(Dialog::GetModel(_))), "{:?}", m.dialog);
    assert!(edited(&m).is_empty());
}

#[test]
fn the_last_action_can_be_done_again_to_others() {
    let mut m = several();
    press(&mut m, "Cmd+Shift+D");
    assert!(runs(&mut m).is_empty() && m.last_name().is_empty());
    m.selection = [0].into();
    m.index = 0;
    press(&mut m, "V");
    m.work_through(100);
    assert_eq!((edited(&m), m.last_name().as_str()), (vec![0], "Black and white"));
    m.selection = [2, 3].into();
    m.index = 2;
    press(&mut m, "Cmd+Shift+D");
    m.work_through(100);
    assert_eq!(edited(&m), [0, 2, 3]);
}

#[test]
fn new_photos_get_the_workflow_of_their_import() {
    let mut m = model();
    m.workflows.workflows = vec![workflow("Tidy", &[Step::BlackAndWhite])];
    let new = vec![m.photos[3], m.photos[4]];
    m.run_after_import("Gone", new.clone());
    assert!(edited(&m).is_empty());
    m.run_after_import("Tidy", new);
    m.work_through(100);
    assert_eq!(edited(&m), [3, 4], "whatever is on screen or selected");
}

#[test]
fn the_form_says_what_is_missing() {
    let mut m = several();
    press(&mut m, "Alt+W");
    assert_eq!(m.dialog, Some(Dialog::Workflow));
    let problem = |m: &mut Model| {
        m.save_workflow(false);
        assert_eq!(m.dialog, Some(Dialog::Workflow), "it cannot be saved like this");
        m.form_problem()
    };
    m.workflow_form.workflow = Workflow::default();
    assert!(problem(&mut m).contains("step"));
    m.workflow_form.workflow.steps = vec![Step::Straighten];
    assert!(problem(&mut m).contains("name"));
    m.workflow_form.workflow.name = "First look".into();
    assert!(problem(&mut m).contains("Another"));
    m.workflow_form.workflow = Workflow { name: " Evening ".into(), ..Workflow::default() };
    let kind = |k| StepKind::ALL.iter().position(|other| *other == k).unwrap();
    m.add_step(kind(StepKind::Preset));
    m.add_step(kind(StepKind::AutoTone));
    m.move_step(1, -1);
    m.move_step(1, 1);
    m.move_step(0, -1);
    assert!(problem(&mut m).contains("preset"));
    m.choose_option(1, 0);
    m.choose_more(1, 1);
    m.save_workflow(true);
    let made = m.workflows.workflows.last().unwrap().clone();
    assert_eq!((made.name.as_str(), made.steps[0].clone()), ("Evening", Step::AutoTone));
    assert!(matches!(&made.steps[1], Step::Preset { amount: 50.0, .. }));
    assert!(m.dialog.is_none() && m.actions.contains(&Action::WorkflowsChanged));
    assert_eq!(runs(&mut m).len(), 1, "it runs right away");
}

#[test]
fn a_deleted_workflow_can_be_put_back() {
    let mut m = several();
    let names = |m: &Model| -> Vec<String> {
        m.workflows.workflows.iter().map(|w| w.name.clone()).collect()
    };
    let before = names(&m);
    m.remove_workflow(1);
    assert_eq!(names(&m).len(), before.len() - 1);
    let offer = m.actions.iter().find_map(|a| match a {
        Action::Say { offer: Some(Offer::PutBackWorkflow(at, flow)), .. } => {
            Some((*at, flow.clone()))
        }
        _ => None,
    });
    let (at, flow) = offer.unwrap();
    m.put_back_workflow(at, *flow);
    assert_eq!(names(&m), before);
    // A copy gets a name of its own, and goes right below.
    m.copy_workflow(0);
    m.copy_workflow(0);
    assert_eq!(names(&m)[..3], ["First look", "First look 3", "First look 2"]);
}

#[test]
fn workflows_survive_a_restart_and_damage() {
    let folder = std::env::temp_dir().join(format!("pm-workflows-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    assert_eq!(WorkflowList::load(&folder), WorkflowList::default(), "something to start from");
    let steps = [
        Step::Denoise(Noise { by_iso: false, amount: 75.0, from: 1600 }),
        Step::Preset { id: "a".into(), name: "A".into(), amount: 50.0 },
        Step::Flag(Flag::Rejected),
        Step::Keywords("sea, sky".into()),
        Step::Export("Web".into()),
    ];
    let list = WorkflowList { workflows: vec![workflow("Mine", &steps)] };
    list.save(&folder).unwrap();
    assert_eq!(WorkflowList::load(&folder), list);
    std::fs::write(folder.join("workflows.json"), "{ half").unwrap();
    assert_eq!(WorkflowList::load(&folder), WorkflowList::default());
    assert!(folder.join("workflows.damaged.json").exists(), "somebody may want it back");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn black_and_white_makes_all_the_same() {
    let mut m = several();
    m.selection = [1].into();
    m.index = 1;
    press(&mut m, "V");
    assert_eq!((0..5).filter(|i| of(&m, *i).monochrome).count(), 1);
    press(&mut m, "Cmd+A");
    m.index = 0;
    press(&mut m, "V");
    m.work_through(100);
    assert!((0..5).all(|i| of(&m, i).monochrome));
    press(&mut m, "V");
    m.work_through(100);
    assert!((0..5).all(|i| !of(&m, i).monochrome));
}

#[test]
fn a_form_for_a_known_workflow_changes_that_one() {
    let mut m = several();
    m.edit_workflow(Some(0));
    let WorkflowForm { at, workflow, .. } = m.workflow_form.clone();
    assert_eq!((at, workflow.name.as_str()), (Some(0), "First look"));
    m.workflow_form.workflow.name = "Start".into();
    m.save_workflow(false);
    assert_eq!(m.workflows.workflows[0].name, "Start");
    assert_eq!(m.workflows.workflows.len(), WorkflowList::default().workflows.len());
}

#[test]
fn a_wish_for_given_photos_is_not_kept_for_next_time() {
    let mut m = several();
    let only = vec![m.photos[4]];
    m.carry_out(Wish {
        name: "Black and white".into(),
        steps: vec![Step::BlackAndWhite],
        photos: Some(only),
        ..Wish::default()
    });
    m.work_through(100);
    assert_eq!(edited(&m), [4]);
    m.selection = [0].into();
    m.index = 0;
    press(&mut m, "Cmd+Shift+D");
    m.work_through(100);
    assert_eq!(edited(&m), [0, 4]);
}

#[test]
fn the_lens_is_fixed_where_that_was_turned_off() {
    let mut m = several();
    go(&mut m, 2);
    m.edit("Lens", "", |s| (s.lens_corrections, s.remove_fringes) = (false, false));
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    press(&mut m, "Alt+L");
    m.work_through(100);
    assert!((0..5).all(|i| of(&m, i).lens_corrections && of(&m, i).remove_fringes));
    assert!(edited(&m).is_empty(), "that is how photos start");
}

#[test]
fn searching_with_many_photos_selected_finds_actions_first() {
    let mut m = several();
    let found = |m: &mut Model, typed: &str| {
        press(m, "Cmd+Shift+P");
        m.palette_search(typed);
        let item = m.palette.found[0].clone();
        m.close_dialog();
        (item.kind, item.label)
    };
    assert_eq!(found(&mut m, "denoise"), (ItemKind::Action, "Denoise".into()));
    assert_eq!(found(&mut m, "noise"), (ItemKind::Action, "Denoise".into()));
    let first = |m: &mut Model, typed: &str| found(m, typed).1;
    assert_eq!(["exposure", "texture"].map(|t| first(&mut m, t)), ["Exposure", "Texture"]);
    assert_eq!(["auto", "night"].map(|t| first(&mut m, t)), ["Auto tone", "Night and high ISO"]);
    // While editing one photo, the sliders are closer.
    go(&mut m, 0);
    m.show_screen(Screen::Develop);
    assert_eq!(first(&mut m, "contrast"), "Contrast");
}

#[test]
fn rejected_photos_are_left_out_of_long_jobs_unless_nothing_else_is_selected() {
    let mut m = several();
    let photos = m.photos.clone();
    m.library.change_all(&photos[3..], |p| p.flag = Flag::Rejected);
    // The two that are noisy enough are both rejected, so it is for all others.
    press(&mut m, "Alt+N");
    assert_eq!((m.noise.from, m.noise_count().all, m.noise_count().changed), (0, 3, 3));
    m.skip_rejected = false;
    assert_eq!((m.noise_count().all, m.noise_count().changed), (5, 5));
    m.skip_rejected = true;
    m.start_noise();
    m.work_through(100);
    assert_eq!(edited(&m), [0, 1, 2]);

    press(&mut m, "Cmd+Shift+E");
    assert_eq!(m.export_button(), "Export 3 photos");
    m.skip_rejected = false;
    assert_eq!(m.export_button(), "Export 5 photos");
    m.close_dialog();

    m.workflows.workflows = vec![workflow("Grey", &[Step::BlackAndWhite])];
    m.actions.clear();
    m.run_workflow(0);
    m.work_through(100);
    assert!((0..5).all(|i| of(&m, i).monochrome == (i < 3)));
    let said = m.actions.iter().find_map(|a| match a {
        Action::Say { text, .. } => Some(text.as_str()),
        _ => None,
    });
    assert_eq!(said, Some("Grey: 3 photos, 2 rejected left out"));
    // Whoever selects only rejected photos means them.
    m.selection = [3, 4].into();
    m.index = 3;
    m.run_workflow(0);
    m.work_through(100);
    assert!((0..5).all(|i| of(&m, i).monochrome));
}

#[test]
fn a_small_window_has_everything_in_one_menu() {
    let mut m = several();
    m.open_more_list([0.0, 0.0], true);
    let menu = m.menu.clone().unwrap();
    let names: Vec<&str> = menu.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        names[..5],
        ["Paste settings", "Match light to this photo", "", "Workflows", "First look"]
    );
    assert_eq!(names.last(), Some(&"All presets…"));
    // The name of a group is nothing to choose.
    m.menu_choose(3);
    assert!(m.menu.is_some() && m.actions.is_empty());
    m.open_more_list([0.0, 0.0], false);
    assert_eq!(m.menu.unwrap().lines[0].text, "Match light to this photo", "that is on the bar");
}

#[test]
fn a_workflow_that_was_not_saved_can_be_gone_on_with() {
    let mut m = several();
    press(&mut m, "Alt+W");
    m.close_dialog();
    assert!(m.actions.is_empty(), "nothing was lost");
    press(&mut m, "Alt+W");
    m.workflow_form.workflow.name = "Evening".into();
    m.workflow_form.workflow.steps = vec![Step::Straighten];
    press(&mut m, "Escape");
    assert_eq!(m.dialog, None);
    let form = m.actions.iter().find_map(|a| match a {
        Action::Say { offer: Some(Offer::GoOnWithWorkflow(form)), .. } => Some(form.clone()),
        _ => None,
    });
    press(&mut m, "Alt+W");
    m.close_dialog();
    m.open_form(*form.expect("a way back"));
    assert_eq!(m.dialog, Some(Dialog::Workflow));
    assert_eq!(m.workflow_form.workflow.name, "Evening");
    m.actions.clear();
    m.save_workflow(false);
    let says = m.actions.iter().any(|a| matches!(a, Action::Say { .. }));
    assert!(!says && m.workflows.workflows.last().unwrap().name == "Evening");
}

#[test]
fn a_mask_that_was_worked_on_by_hand_stays() {
    let mut m = several();
    press(&mut m, "Alt+S");
    m.work_through(100);
    assert_eq!(of(&m, 0).masks[0].amount, 100.0);
    go(&mut m, 1);
    m.edit("Mask", "", |s| s.masks[0].adjust.exposure = 1.0);
    m.show_screen(Screen::Grid);
    press(&mut m, "Cmd+A");
    m.act_on_photos(Step::LiftSubject(140.0));
    m.work_through(100);
    let masks = |i: usize| of(&m, i).masks.iter().map(|m| m.amount).collect::<Vec<_>>();
    assert_eq!((masks(0), masks(1)), (vec![140.0], vec![100.0]));
    assert_eq!(of(&m, 1).masks[0].adjust.exposure, 1.0);
}

#[test]
fn what_went_wrong_is_tried_again_only_where_it_did() {
    let mut m = several();
    press(&mut m, "Cmd+U");
    let run = runs(&mut m).remove(0);
    let (failed, unready) = (m.photos[1], m.photos[3]);
    // By then something else is selected.
    m.selection = [4].into();
    m.index = 4;
    let again = Again {
        wish: run.wish.clone(),
        photos: vec![failed],
        unready: vec![unready],
        ..Again::default()
    };
    let text = serde_json::to_vec(&again).unwrap();
    assert_eq!(serde_json::from_slice::<Again>(&text).unwrap(), again, "it can be kept");
    let report = Report { again: vec![again], ..Report::new("Oh", vec![]) };
    assert!(m.report(report.clone()));
    assert!(!m.report(report), "there is one already");
    m.try_reported_again();
    assert_eq!(m.dialog, None);
    let runs = runs(&mut m);
    let what: Vec<_> = runs.iter().map(|r| (r.deeds.len(), r.photos.clone())).collect();
    assert_eq!(what, [(0, vec![unready]), (1, vec![failed])]);
    assert!(runs[0].prepare);

    m.report(Report { photos: vec![failed, unready], ..Report::new("Oh", vec![]) });
    m.select_reported();
    assert_eq!(m.selection, [1, 3].into());
}

#[test]
fn what_is_left_of_a_workflow_that_exports_is_only_the_files() {
    let steps = [
        Step::AutoTone,
        Step::Stars(3),
        Step::Export("Web".into()),
        Step::BlackAndWhite,
        Step::Label(Label::Green),
    ];
    let wish = Wish { steps: steps.to_vec(), ..Wish::default() };
    assert_eq!(wish.only_files().steps, [steps[2].clone(), steps[4].clone()]);
}

#[test]
fn the_rest_of_an_export_keeps_its_names_and_only_then_marks_the_photos() {
    let mut m = several();
    let photos = vec![m.photos[3], m.photos[4]];
    let names = photos.iter().map(|id| (*id, vec![format!("holiday-{}", id.0)])).collect();
    let planned = Planned { outputs: vec![ExportOptions::default()], names, updates: false };
    let wish = Wish::of_rest("Deliver".into(), vec![Step::Label(Label::Green)], planned.clone());
    let again = Again { wish, photos: photos.clone(), ..Again::default() };
    let text = serde_json::to_vec(&again).unwrap();
    let again: Again = serde_json::from_slice(&text).unwrap();
    let last = m.last_name();
    m.try_again(again);
    let [run] = &runs(&mut m)[..] else { panic!("one run") };
    assert_eq!((run.exports.len(), &run.photos), (1, &photos));
    assert_eq!((run.marks.len(), run.seals.len(), run.deeds.len()), (0, 1, 0));
    assert_eq!(run.wish.planned.as_deref(), Some(&planned));
    assert_eq!(planned.batch().names[&photos[0]], [format!("holiday-{}", photos[0].0)]);
    assert_eq!(m.last_name(), last, "it is nothing to do to other photos");
}
