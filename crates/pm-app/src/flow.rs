//! Shows what is done to photos: the panel of actions, the bar over the selected
//! photos, the list of what goes on, and the forms for noise and workflows.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use crate::commands::Command;
use crate::model::{Action, Model, Noise, Offer, Screen, StepKind, ToBin};
use crate::panels::{model_of, names, set_list};
use crate::ui;

/// What something in the list of activities is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    Import,
    Export,
    Merge,
    Cull,
    Download,
    Photos,
    Workflow,
    Step(StepKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Waiting,
    Going,
    Paused,
    Done,
    Problem,
}

/// Something that goes on or has ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub id: i32,
    pub picture: Picture,
    pub name: String,
    pub about: String,
    pub share: f32,
    pub state: State,
    pub can_pause: bool,
    pub can_stop: bool,
    /// Nobody has asked for it, so it does not need any attention.
    pub is_quiet: bool,
    pub offer: Option<Offer>,
    /// It can be taken back, though that is not what is offered.
    pub can_undo: bool,
}

/// Such as "1 photo" or "12 photos".
pub fn count(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

/// Nobody can tell exactly, so this only says what is of use.
pub fn time_left(seconds: f32) -> String {
    let minutes = (seconds / 60.0).ceil() as u32;
    match seconds {
        s if s < 10.0 => "a few seconds left".into(),
        s if s < 55.0 => "less than a minute left".into(),
        s if s < 3600.0 => format!("about {minutes} min left"),
        _ => format!("about {} h {} min left", minutes / 60, minutes % 60),
    }
}

/// What the button next to a message says.
pub fn offer_text(offer: &Offer) -> &'static str {
    match offer {
        Offer::ShowExported => "Show file",
        Offer::FindFolder(_) => "Find it…",
        Offer::GetModel => "Download…",
        Offer::Culling => "Suggestions…",
        Offer::CullUnseen => "Look at them…",
        Offer::Report(..) => "Details…",
        Offer::ShowProblem(_) => "Show report…",
        Offer::OpenPage(_) => "Show it…",
        Offer::GoOnWithWorkflow(_) | Offer::GoOnWithRules(..) => "Go on with it…",
        Offer::TryAgain(_) => "Try again",
        Offer::GoOn(_) => "Go on",
        Offer::DoRest(left) if left.iter().all(|a| a.wish.planned.is_some()) => "Export the rest",
        Offer::DoRest(_) => "Do the rest",
        Offer::DoAnyway(_) => "Do it anyway",
        Offer::Continue(_) => "Do it now",
        Offer::FromLibrary(_) => "Remove from the library",
        Offer::ShowImport(_) => "Show them",
        _ => "Undo",
    }
}

pub fn step_icon(icons: &ui::Icons<'_>, kind: StepKind) -> SharedString {
    match kind {
        StepKind::AutoTone => icons.get_wand(),
        StepKind::MatchLight => icons.get_match(),
        StepKind::Straighten => icons.get_level(),
        StepKind::FixLens => icons.get_lens(),
        StepKind::Denoise => icons.get_noise(),
        StepKind::LiftSubject => icons.get_subject(),
        StepKind::DeepenSky => icons.get_sky(),
        StepKind::SoftenBackground => icons.get_blur(),
        StepKind::WhiteBalance => icons.get_picker(),
        StepKind::Preset => icons.get_presets(),
        StepKind::BlackAndWhite => icons.get_monochrome(),
        StepKind::Paste => icons.get_paste(),
        StepKind::Stars => icons.get_star(),
        StepKind::Flag => icons.get_flag(),
        StepKind::Label => icons.get_label(),
        StepKind::Collect => icons.get_collection(),
        StepKind::Keywords => icons.get_tag(),
        StepKind::Export => icons.get_export(),
    }
}

/// A picture for a command: its own if it has one, or else that of its menu.
pub fn command_icon(icons: &ui::Icons<'_>, command: Command) -> SharedString {
    use Command as C;
    match command {
        C::OpenFolder | C::ShowInFolder | C::FolderPanel => icons.get_folder(),
        C::Import | C::ImportLightroom | C::ImportPresets => icons.get_import(),
        C::NewCollection | C::Collect => icons.get_collection(),
        C::NewSmartCollection => icons.get_rules(),
        C::NewCollectionSet => icons.get_set(),
        C::Models => icons.get_sparkle(),
        C::LiftSubject => icons.get_subject(),
        C::Settings => icons.get_settings(),
        C::Undo => icons.get_undo(),
        C::Redo => icons.get_redo(),
        C::Reset | C::ResetSlider => icons.get_reset(),
        C::CopyNow | C::CopySettings | C::VirtualCopy => icons.get_copy(),
        C::PasteSettings | C::PastePrevious => icons.get_paste(),
        C::Sync | C::AutoSync | C::RepeatLast => icons.get_sync(),
        C::Find | C::Palette => icons.get_search(),
        C::Filters | C::FilterBar => icons.get_filter(),
        C::Keywords => icons.get_tag(),
        C::RemovePhotos | C::RemoveRejected | C::DeleteSelected => icons.get_trash(),
        C::Pick | C::Unflag => icons.get_flag(),
        C::Reject => icons.get_cross(),
        C::Red | C::Yellow | C::Green | C::Blue | C::Purple => icons.get_label(),
        C::Crop => icons.get_crop(),
        C::GuidedUpright | C::Straighten => icons.get_level(),
        C::PickWhite | C::PickColour | C::ColourMask => icons.get_picker(),
        C::PickFocus => icons.get_focus(),
        C::ObjectMask => icons.get_object(),
        C::DepthMask => icons.get_depth(),
        C::SubjectMask => icons.get_subject(),
        C::BackgroundMask => icons.get_background(),
        C::SkyMask => icons.get_sky(),
        C::PeopleMask => icons.get_people(),
        C::BrushMask | C::LargerBrush | C::SmallerBrush => icons.get_brush(),
        C::LinearMask => icons.get_linear(),
        C::RadialMask => icons.get_radial(),
        C::LuminanceMask => icons.get_light(),
        C::RotateLeft => icons.get_turn_left(),
        C::RotateRight => icons.get_turn_right(),
        C::AutoTone => icons.get_wand(),
        C::MatchLight => icons.get_match(),
        C::LensFix => icons.get_lens(),
        C::BlackAndWhite => icons.get_monochrome(),
        C::RemoveNoise => icons.get_noise(),
        C::DeepenSky => icons.get_sky(),
        C::SoftenBackground => icons.get_blur(),
        C::AssistCulling => icons.get_cull(),
        C::NewWorkflow => icons.get_workflow(),
        C::Heal | C::OtherSource | C::ShowDust => icons.get_heal(),
        C::Loupe | C::PhotoInfo => icons.get_photo(),
        C::CompareTwo | C::Reference => icons.get_compare(),
        C::Survey => icons.get_survey(),
        C::Develop => icons.get_sliders(),
        C::Before => icons.get_before(),
        C::SideBySide => icons.get_split(),
        C::Filmstrip => icons.get_filmstrip(),
        C::LeftPanel => icons.get_panel_left(),
        C::RightPanel => icons.get_panel_right(),
        C::SidePanels | C::AllPanels => icons.get_panels(),
        C::Zoom | C::ZoomIn | C::ZoomOut | C::ZoomFit => icons.get_zoom(),
        C::HistoryPanel => icons.get_history(),
        C::Activity => icons.get_activity(),
        C::FullScreen | C::SecondWindow | C::LargerInterface | C::SmallerInterface => {
            icons.get_window()
        }
        C::PresetPanel => icons.get_presets(),
        C::ActionPanel => icons.get_bolt(),
        _ => match command.menu() {
            "File" => icons.get_export(),
            "Photo" => icons.get_photos(),
            "Rate" => icons.get_star(),
            "Retouch" => icons.get_mask(),
            "Presets" => icons.get_presets(),
            "View" => icons.get_grid(),
            "Sliders" => icons.get_sliders(),
            "Help" => icons.get_help(),
            _ => icons.get_bolt(),
        },
    }
}

fn task_icon(icons: &ui::Icons<'_>, picture: Picture) -> SharedString {
    match picture {
        Picture::Import => icons.get_import(),
        Picture::Export => icons.get_export(),
        Picture::Merge => icons.get_photos(),
        Picture::Cull => icons.get_cull(),
        Picture::Download => icons.get_down(),
        Picture::Photos => icons.get_photos(),
        Picture::Workflow => icons.get_workflow(),
        Picture::Step(kind) => step_icon(icons, kind),
    }
}

/// The list of what goes on, and the button that opens it.
pub fn show_tasks(ui: &ui::App, model: &Model, tasks: &[Task]) {
    let flow = ui.global::<ui::Flow>();
    let icons = ui.global::<ui::Icons>();
    flow.set_is_open(model.show_activity);
    let is_going = |t: &&Task| matches!(t.state, State::Waiting | State::Going | State::Paused);
    let going: Vec<&Task> = tasks.iter().filter(is_going).collect();
    flow.set_going(going.len() as i32);
    flow.set_share(going.iter().map(|t| t.share).sum::<f32>() / going.len().max(1) as f32);
    let asked: Vec<&&Task> = going.iter().filter(|t| !t.is_quiet).collect();
    flow.set_summary(match asked[..] {
        [] => "".into(),
        [only] => only.name.as_str().into(),
        _ => format!("{} going on", asked.len()).into(),
    });
    flow.set_has_finished(going.len() < tasks.len());
    let rows = tasks.iter().map(|t| ui::JobRow {
        id: t.id,
        name: t.name.as_str().into(),
        about: t.about.as_str().into(),
        icon: task_icon(&icons, t.picture),
        share: t.share,
        state: t.state as i32,
        can_pause: t.can_pause,
        can_stop: t.can_stop,
        offer: t.offer.as_ref().map_or("", offer_text).into(),
        can_undo: t.can_undo,
    });
    set_list(flow.get_jobs(), rows.collect(), |l| flow.set_jobs(l));
}

/// Such as "Edits all 5", or "Edits 2 of 5" if the others are rejected.
fn edit_text(all: usize, rejected: usize) -> String {
    match rejected {
        0 => format!("Edits all {all}"),
        _ => format!("Edits {} of {all}", all - rejected),
    }
}

/// What the switch below the sliders does, and to which photos not.
fn widen_about(others: usize, rejected: usize) -> String {
    let about = Command::AutoSync.about();
    match (others, rejected) {
        (0, 1) => "The other one is rejected, so it is left out.".into(),
        (0, _) => "The others are rejected, so they are left out.".into(),
        (_, 0) => about.into(),
        (_, 1) => format!("{about} The rejected one is left out."),
        (_, n) => format!("{about} {n} rejected ones are left out."),
    }
}

/// What can be done, and to which photos.
pub fn show(ui: &ui::App, model: &Model) {
    let flow = ui.global::<ui::Flow>();
    let (photos, left_out) = model.edit_targets();
    let count = photos.len();
    if flow.get_scope() != model.scope().as_str() {
        flow.set_scope(model.scope().into());
    }
    flow.set_count(count as i32);
    flow.set_can_widen(model.screen == Screen::Develop && model.selection.len() > 1);
    flow.set_is_wide(model.auto_sync);
    flow.set_selected(model.selection.len() as i32);
    // The photo on screen is edited in any case, so only the others are in question.
    let (others, rejected) = model.others_to_edit();
    flow.set_has_others(others > 0);
    flow.set_widen(match (others, rejected) {
        (0, _) => "No others to edit".into(),
        (1, 0) => "Also edit the other one".into(),
        _ => format!("Also edit {}", self::count(others, "other")).into(),
    });
    flow.set_widen_about(widen_about(others, rejected).into());
    flow.set_edits(edit_text(count + left_out, left_out).into());
    flow.set_last(model.last_name().into());
    flow.set_can_paste(model.has_copied());
    flow.set_has_bar(model.has_selection_bar());
    flow.set_has_selection(model.selection.len() > 1);
    let name = |redo| SharedString::from(model.next_step(redo).unwrap_or_default());
    flow.set_can_undo(model.next_step(false).is_some());
    flow.set_can_redo(model.next_step(true).is_some());
    flow.set_undo_name(name(false));
    flow.set_redo_name(name(true));
    let list = &model.workflows.workflows;
    let rows = list.iter().enumerate().map(|(i, w)| ui::WorkflowRow {
        name: w.name.as_str().into(),
        about: w.about().into(),
        keys: model.workflow_keys(i).into(),
    });
    set_list(flow.get_workflows(), rows.collect(), |l| flow.set_workflows(l));
}

pub fn show_noise(ui: &ui::App, model: &Model) {
    let flow = ui.global::<ui::Flow>();
    let (noise, found) = (&model.noise, model.noise_count());
    flow.set_noise_scope(model.whole_scope().into());
    flow.set_noise_by_iso(noise.by_iso);
    flow.set_noise_amount(noise.amount);
    set_list(flow.get_noise_from(), Noise::FROM.map(|f| f.1.into()).into(), |l| {
        flow.set_noise_from(l);
    });
    let at = Noise::FROM.iter().position(|f| f.0 == noise.from);
    flow.set_noise_from_at(at.unwrap_or(0) as i32);
    flow.set_noise_now(model.noise_now);
    let rejected = model.rejected_among(&model.targets());
    flow.set_noise_skips(model.skip_rejected);
    flow.set_noise_rejected(rejected_text(rejected).into());
    flow.set_noise_can_start(found.changed > 0);
    flow.set_noise_button(match found.changed {
        0 => "Denoise".into(),
        n => format!("Denoise {}", count(n, "photo")).into(),
    });
    flow.set_noise_clear(match model.targets().len() {
        0 | 1 => "Remove denoise".into(),
        n => format!("Remove from all {n}").into(),
    });
    flow.set_noise_note(noise_note(model).into());
}

/// What happens to the files of rejected photos.
pub fn bin_text(bin: &ToBin) -> String {
    let mut text = "Removing them from the library leaves their files alone and can be undone. \
                    Moving the files to the bin cannot be undone here."
        .to_owned();
    match bin.copies.len() {
        0 => {}
        1 => {
            text += " One of them is a virtual copy of a photo that stays, so its file stays too.";
        }
        n => {
            text +=
                &format!(" {n} are virtual copies of photos that stay, so those files stay too.")
        }
    }
    match bin.beside.values().map(Vec::len).sum() {
        0 => {}
        1 => text += " The JPEG beside a RAW file goes with it.",
        n => text += &format!(" The {n} JPEGs beside RAW files go with them."),
    }
    text
}

/// What to tick, if any photos are rejected.
pub fn rejected_text(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => "Leave out the rejected photo".into(),
        n => format!("Leave out the {n} rejected photos"),
    }
}

fn noise_note(model: &Model) -> String {
    let found = model.noise_count();
    let below = found.all - found.changed - found.finished;
    let mut note = match (found.changed, found.all) {
        (0, _) => String::new(),
        (n, all) if n == all => format!("{} will change. ", count(n, "photo")),
        (n, all) => format!("{n} of {} will change. ", count(all, "photo")),
    };
    if found.changed == 0 && found.finished == 0 && below > 0 {
        return format!(
            "None of them was taken at ISO {} or higher. Choose “{}” to change them too.",
            model.noise.from,
            Noise::FROM[0].1
        );
    }
    if below > 0 {
        let are = if below == 1 { "was" } else { "were" };
        note += &format!("{below} {are} taken at a lower ISO. ");
    }
    if found.finished > 0 {
        let has = if found.finished == 1 { "has" } else { "have" };
        note += &format!("{} {has} no RAW data, which this needs. ", found.finished);
    }
    if found.changed == 0 {
        return note.trim().into();
    }
    if let Some(range) = found.isos.filter(|_| model.noise.by_iso) {
        let (low, high) = (*range.start(), *range.end());
        let amount = |iso: u32| model.noise.amount_at(Some(iso)).unwrap_or_default();
        note += &match (amount(low), amount(high)) {
            (least, most) if low == high || least == most => {
                format!("The amount is {least} at ISO {low}. ")
            }
            (least, most) => {
                format!("The amount goes from {least} at ISO {low} to {most} at ISO {high}. ")
            }
        };
    }
    // More than that would push out each other, or what other work is waiting for.
    let room = model.ai.saved;
    let kept = usize::try_from(room.left() / pm_ai::CLEAN_BYTES).unwrap_or(usize::MAX);
    let kept = if room.limit > 0 { kept.min(found.changed) } else { found.changed };
    let seconds = model.noise_seconds * kept as f32;
    if model.noise_now {
        note += &match time_left(seconds) {
            text if text.starts_with("about") => {
                format!("Takes {}. You can go on working.", text.trim_end_matches(" left"))
            }
            _ => "Takes less than a minute.".into(),
        };
        if kept == 0 {
            note = note.trim_end_matches("Takes less than a minute.").to_owned()
                + "There is no room to keep any of them, so they have it done once they are \
                   opened or exported.";
        } else if kept < found.changed {
            note += &format!(
                " There is room to keep about {kept} of them. The others have it done once they are opened or exported.",
            );
        }
    } else {
        note += &format!(
            "Each photo takes about {:.0} seconds, once it is opened or exported.",
            model.noise_seconds
        );
    }
    note
}

/// The form for a workflow. `opened` fills in the name.
pub fn show_form(ui: &ui::App, model: &Model, opened: bool) {
    let flow = ui.global::<ui::Flow>();
    let icons = ui.global::<ui::Icons>();
    let form = &model.workflow_form;
    if opened {
        flow.set_form_name(form.workflow.name.as_str().into());
        let kinds = StepKind::ALL
            .map(|kind| ui::StepKind { icon: step_icon(&icons, kind), name: kind.label().into() });
        flow.set_kinds(model_of(kinds));
    }
    let title = if form.at.is_some() { "Change workflow" } else { "New workflow" };
    flow.set_form_title(title.into());
    flow.set_only_unedited(form.workflow.only_unedited);
    flow.set_skip_rejected(form.workflow.skip_rejected);
    flow.set_form_problem(model.form_problem().into());
    flow.set_form_count(match model.form_photos() {
        0 => "".into(),
        n => count(n, "photo").into(),
    });
    // Lists that stay the same must not look like a change every time.
    let old = flow.get_steps();
    let mut at = 0;
    let steps = form.workflow.steps.iter().map(|step| {
        use slint::Model as _;
        let options = model.step_options(step);
        let old = old.row_data(at);
        at += 1;
        let same = |old: Option<slint::ModelRc<SharedString>>, new: &[String]| match old {
            Some(old) if old.iter().eq(new.iter().map(SharedString::from)) => old,
            _ => names(new.iter().map(String::as_str)),
        };
        let place = |at: Option<usize>| at.map_or(-1, |at| at as i32);
        ui::StepForm {
            icon: step_icon(&icons, step.kind()),
            name: step.kind().label().into(),
            choices: same(old.as_ref().map(|o| o.choices.clone()), &options.choices),
            choice: place(options.choice),
            more_choices: same(old.as_ref().map(|o| o.more_choices.clone()), &options.more),
            more_choice: place(options.more_choice),
            has_text: options.text.is_some(),
            text: options.text.unwrap_or_default().into(),
            placeholder: "Beach, Wellington > New Zealand".into(),
            problem: options.problem.into(),
        }
    });
    let steps: Vec<_> = steps.collect();
    use slint::Model as _;
    if old.row_count() != steps.len() {
        flow.set_steps(model_of(steps));
        return;
    }
    for (i, step) in steps.into_iter().enumerate() {
        if old.row_data(i).as_ref() != Some(&step) {
            old.set_row_data(i, step);
        }
    }
}

pub fn connect(ui: &ui::App, model: &Rc<RefCell<Model>>) {
    macro_rules! on {
        ($name:ident $release:ident, |$m:ident $(, $arg:ident)*| $body:expr) => {{
            let (model, weak) = (model.clone(), ui.as_weak());
            ui.global::<ui::Flow>().$name(move |$($arg),*| {
                {
                    let mut $m = model.borrow_mut();
                    $body;
                    $m.dirty = true;
                }
                if let (true, Some(ui)) = (on!(@ $release), weak.upgrade()) {
                    ui.invoke_focus_photo();
                }
            });
        }};
        (@ release) => { true };
        (@ keep) => { false };
    }
    let at = |i: i32| usize::try_from(i).unwrap_or(usize::MAX);
    on!(on_run_workflow release, |m, i| m.run_workflow(at(i)));
    on!(on_workflow_menu release, |m, i, x, y| m.open_workflow_menu(at(i), [x, y]));
    on!(on_preset_menu release, |m, x, y| m.open_preset_list([x, y]));
    on!(on_run_menu release, |m, x, y| m.open_workflow_list([x, y]));
    on!(on_action_menu release, |m, command, x, y| m.open_action_menu(&command, [x, y]));
    on!(on_more_menu release, |m, x, y, tiny| m.open_more_list([x, y], tiny));
    on!(on_toggle_activity release, |m| m.show_activity = !m.show_activity);
    on!(on_pause release, |m, id| m.actions.push(Action::PauseTask(id)));
    on!(on_stop release, |m, id| m.actions.push(Action::StopTask(id)));
    on!(on_take_offer release, |m, id| m.actions.push(Action::TakeTaskOffer(id)));
    on!(on_undo_task release, |m, id| m.actions.push(Action::UndoTask(id)));
    on!(on_clear_finished release, |m| m.actions.push(Action::ForgetTasks));

    on!(on_set_noise_by_iso keep, |m, on| {
        m.noise.by_iso = on;
        m.noise.amount = 50.0;
    });
    on!(on_set_noise_amount keep, |m, v| m.noise.amount = v.clamp(5.0, 100.0).round());
    on!(on_set_noise_from keep, |m, i| m.choose_noise_from(Noise::FROM[at(i).min(5)].0));
    on!(on_toggle_noise_now keep, |m| m.noise_now = !m.noise_now);
    on!(on_toggle_noise_skips keep, |m| m.skip_rejected = !m.skip_rejected);
    on!(on_start_noise release, |m| m.start_noise());
    on!(on_clear_noise release, |m| m.clear_noise());

    on!(on_type_name keep, |m, text| {
        m.workflow_form.workflow.name = text.into();
    });
    on!(on_add_step keep, |m, i| m.add_step(at(i)));
    on!(on_remove_step keep, |m, i| m.remove_step(at(i)));
    on!(on_move_step keep, |m, i, by| m.move_step(at(i), by as isize));
    on!(on_choose_option keep, |m, i, choice| m.choose_option(at(i), at(choice)));
    on!(on_choose_more keep, |m, i, choice| m.choose_more(at(i), at(choice)));
    on!(on_type_option keep, |m, i, text| m.type_option(at(i), &text));
    on!(on_toggle_unedited keep, |m| {
        let flow = &mut m.workflow_form.workflow;
        flow.only_unedited = !flow.only_unedited;
    });
    on!(on_toggle_rejected keep, |m| {
        let flow = &mut m.workflow_form.workflow;
        flow.skip_rejected = !flow.skip_rejected;
    });
    on!(on_save_form keep, |m, run| m.save_workflow(run));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_left_is_never_more_exact_than_it_can_be() {
        for (seconds, text) in [
            (3.0, "a few seconds left"),
            (40.0, "less than a minute left"),
            (61.0, "about 2 min left"),
            (3540.0, "about 59 min left"),
            (7500.0, "about 2 h 5 min left"),
        ] {
            assert_eq!(time_left(seconds), text);
        }
        assert_eq!((count(1, "photo"), count(0, "photo")), ("1 photo".into(), "0 photos".into()));
    }

    #[test]
    fn a_switch_says_which_photos_it_leaves_out() {
        assert_eq!(widen_about(4, 0), Command::AutoSync.about());
        assert!(widen_about(4, 1).ends_with(". The rejected one is left out."));
        assert!(widen_about(1, 3).ends_with(". 3 rejected ones are left out."));
        assert!(widen_about(0, 3).starts_with("The others are rejected"));
    }
}
