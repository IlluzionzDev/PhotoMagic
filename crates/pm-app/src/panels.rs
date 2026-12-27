//! Shows the model in the interface, and passes what the user does back to it.

use std::cell::RefCell;
use std::rc::Rc;

use pm_edit::{Body, Combine, Group, LocalSlider, Shape, Slider, SpotKind, UprightMode};
use slint::platform::Key;
use slint::{Brush, ComponentHandle, Model as _, ModelRc, SharedString, VecModel};

use crate::commands::{Command, Shortcut};
use crate::model::{
    Action, Compare, Dialog, Item, ItemKind, LIGHTS, LeftTab, Model, PresetRow, Purpose, RATIOS,
    Row, RowState, Screen, Section, ShapeKind, Tool,
};
use crate::pictures::Label;
use crate::shelf::{self, Shelf};
use crate::{colours, culling, exporting, flow, folders, help, lightroom, merging, trained, ui};

const UPRIGHT: [UprightMode; 6] = [
    UprightMode::Off,
    UprightMode::Auto,
    UprightMode::Level,
    UprightMode::Vertical,
    UprightMode::Full,
    UprightMode::Guided,
];

const HEALING: [SpotKind; 4] =
    [SpotKind::Heal, SpotKind::Clone, SpotKind::Remove, SpotKind::RedEye];
const WAYS: [Combine; 3] = [Combine::Add, Combine::Subtract, Combine::Intersect];

const TABS: [LeftTab; 4] = [LeftTab::Library, LeftTab::Presets, LeftTab::Actions, LeftTab::History];

/// What the list of presets was last made from.
type PresetsFrom = (String, Vec<String>, Option<String>, usize);

/// What is currently shown, to change only what is different.
pub struct Panels {
    sections: Rc<VecModel<ui::SectionRow>>,
    rows: Vec<Rc<VecModel<ui::SliderRow>>>,
    tracks: Vec<Option<Brush>>,
    local_tracks: Vec<Option<Brush>>,
    masks: Rc<VecModel<ui::MaskRow>>,
    parts: Rc<VecModel<ui::PartRow>>,
    knobs: Rc<VecModel<ui::Knob>>,
    /// The sliders for the brush or shape, the mask, and its adjustments.
    mask_rows: [Rc<VecModel<ui::SliderRow>>; 5],
    spot_rows: Rc<VecModel<ui::SliderRow>>,
    presets: Rc<VecModel<ui::PresetRow>>,
    presets_from: Option<PresetsFrom>,
    /// Goes up whenever the library of presets has changed.
    pub library: usize,
    steps: Option<(i64, usize, usize, String)>,
    items: Vec<Item>,
    dialog: Option<Dialog>,
    export_form: Option<u64>,
    pub shelf: shelf::Shared,
    /// The space taken up by previews, for the settings.
    pub cache_bytes: u64,
}

fn shape_icon(icons: &ui::Icons<'_>, shape: &Shape) -> SharedString {
    match shape {
        Shape::Brush { .. } => icons.get_brush(),
        Shape::Linear { .. } => icons.get_linear(),
        Shape::Radial { .. } => icons.get_radial(),
        Shape::Luminance { .. } => icons.get_light(),
        Shape::Colour { .. } => icons.get_picker(),
        Shape::Subject => icons.get_subject(),
        Shape::Sky => icons.get_sky(),
        Shape::People { .. } => icons.get_people(),
        Shape::Object { .. } => icons.get_object(),
        Shape::Depth { .. } => icons.get_depth(),
    }
}

/// Sets a list only if it is different, as setting it redraws it.
pub fn set_list<T: Clone + PartialEq + 'static>(
    old: ModelRc<T>,
    new: Vec<T>,
    set: impl FnOnce(ModelRc<T>),
) {
    if !old.iter().eq(new.iter().cloned()) {
        set(model_of(new));
    }
}

pub fn model_of<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(items.into_iter().collect::<VecModel<T>>())
}

pub fn names<'a>(names: impl IntoIterator<Item = &'a str>) -> ModelRc<SharedString> {
    model_of(names.into_iter().map(SharedString::from))
}

/// Changes a list line by line, so that lines that stay the same keep whatever
/// the user is doing with them.
pub fn update<T: Clone + PartialEq + 'static>(list: &VecModel<T>, new: Vec<T>) {
    let count = new.len();
    for (i, item) in new.into_iter().enumerate() {
        match list.row_data(i) {
            Some(old) if old == item => {}
            Some(_) => list.set_row_data(i, item),
            None => list.push(item),
        }
    }
    while list.row_count() > count {
        list.remove(list.row_count() - 1);
    }
}

/// What is being looked for in the photo on screen, if anything.
fn finding(model: &Model) -> &str {
    let busy = model.ai.busy.as_ref().filter(|(what, _)| what != "Removing noise");
    busy.map_or("", |(what, _)| what)
}

/// What a hint is about may be gone, and cannot take it away any more. There are no more
/// until the pointer moves.
pub fn hold_hints(ui: &ui::App) {
    let tip = ui.global::<ui::Tip>();
    tip.set_text("".into());
    tip.set_held(true);
}

impl Panels {
    pub fn new(ui: &ui::App) -> Self {
        let rows: Vec<Rc<VecModel<ui::SliderRow>>> =
            Section::ALL.iter().map(|_| Rc::default()).collect();
        let panels = Self {
            sections: Rc::default(),
            rows,
            tracks: Slider::ALL.iter().map(|s| colours::track(*s)).collect(),
            local_tracks: LocalSlider::ALL.iter().map(|s| colours::local_track(*s)).collect(),
            masks: Rc::default(),
            parts: Rc::default(),
            knobs: Rc::default(),
            mask_rows: Default::default(),
            spot_rows: Rc::default(),
            presets: Rc::default(),
            presets_from: None,
            library: 0,
            steps: None,
            items: Vec::new(),
            dialog: None,
            shelf: Rc::new(RefCell::new(Shelf::new(ui))),
            cache_bytes: 0,
            export_form: None,
        };
        let adjust = ui.global::<ui::Adjust>();
        adjust.set_sections(panels.sections.clone().into());
        adjust.set_ratios(names(RATIOS.map(|(name, _)| name)));
        adjust.set_lights(names(LIGHTS.map(|(name, _)| name)));
        adjust.set_wheel(colours::wheel());
        let retouch = ui.global::<ui::Retouch>();
        retouch.set_masks(panels.masks.clone().into());
        retouch.set_parts(panels.parts.clone().into());
        retouch.set_knobs(panels.knobs.clone().into());
        let [own, amount, light, colour, detail] = panels.mask_rows.clone();
        retouch.set_own_rows(own.into());
        retouch.set_amount_rows(amount.into());
        retouch.set_light_rows(light.into());
        retouch.set_colour_rows(colour.into());
        retouch.set_detail_rows(detail.into());
        retouch.set_spot_rows(panels.spot_rows.clone().into());
        ui.global::<ui::Browse>().set_presets(panels.presets.clone().into());
        panels
    }

    fn slider(&self, row: Row, state: RowState) -> ui::SliderRow {
        let track = match row {
            Row::Slider(slider) => self.tracks[slider.index()].clone(),
            Row::Local(slider) => self.local_tracks[slider.index()].clone(),
            _ => None,
        };
        ui::SliderRow {
            id: state.id as i32,
            label: state.label.into(),
            text: state.text.into(),
            position: state.position,
            origin: state.origin,
            changed: state.changed,
            selected: state.selected,
            tinted: track.is_some(),
            track: track.unwrap_or_default(),
        }
    }

    /// Setting something to the value it already has costs nothing and redraws
    /// nothing.
    pub fn show(&mut self, ui: &ui::App, model: &Model) {
        ui.set_can_edit(model.can_edit());
        let screen = match model.screen {
            Screen::Grid => 0,
            Screen::Loupe => 1,
            Screen::Compare => 2,
            Screen::Survey => 3,
            Screen::Develop => 4,
            Screen::Import => 5,
        };
        if ui.get_screen() != screen {
            hold_hints(ui);
        }
        ui.set_screen(screen);
        ui.set_import_alone(model.import.alone().is_some());
        ui.set_filter_bar(model.filter_bar && model.bars && model.screen == Screen::Grid);
        ui.set_filmstrip(model.has_strip());
        ui.set_zoom_label(model.zoom_label().into());
        // Several are selected, so one name would say little. In the survey it says
        // which of them the stars are for.
        let named = model.screen == Screen::Survey
            || model.screen != Screen::Import && !model.shows_several();
        let name = match model.screen {
            Screen::Import => model.import.at.and_then(|at| model.import.found.get(at)),
            _ => None,
        };
        let name = name.map(|c| crate::folders::name(&c.path));
        let name = name.or_else(|| model.current().filter(|_| named).map(|id| model.name_of(id)));
        ui.set_photo_name(name.unwrap_or_default().into());
        ui.set_photo_place(model.place_text().into());
        ui.set_comparing(match model.compare {
            Compare::Before if model.screen == Screen::Develop => 1,
            Compare::SideBySide if model.screen == Screen::Develop => 2,
            _ => 0,
        });
        flow::show(ui, model);
        ui.set_left_panel(model.left_panel);
        ui.set_right_panel(model.right_panel);
        ui.set_bars(model.bars);
        ui.global::<ui::Theme>().set_light(model.light_theme);
        self.show_stage(ui, model);
        self.show_floating(ui, model);
        self.show_retouch(ui, model);
        let mut shelf = self.shelf.borrow_mut();
        shelf.show_filters(ui, model);
        shelf.show_marks(ui, model);
        if model.right_panel {
            self.show_shot(ui, model);
            match model.screen {
                Screen::Develop => {
                    // The sections cannot be seen while masking or healing.
                    if !matches!(model.tool, Tool::Mask(_) | Tool::Heal(_)) {
                        self.show_sections(ui, model);
                    }
                    self.show_adjust(ui, model);
                }
                Screen::Import => shelf.show_import(ui, model, self.library),
                _ => shelf.show_details(ui, model),
            }
        }
        if model.left_panel && model.left_tab == LeftTab::Library {
            shelf.show_sources(ui, model);
        }
        drop(shelf);
        if model.left_panel {
            self.show_browse(ui, model);
        }
        self.show_dialog(ui, model);
    }

    /// What goes with the histogram.
    fn show_shot(&self, ui: &ui::App, model: &Model) {
        let adjust = ui.global::<ui::Adjust>();
        let exposure = model.current().map(|id| model.exposure_parts(id)).unwrap_or_default();
        let exposure = exposure.into_iter().map(SharedString::from);
        set_list(adjust.get_exposure(), exposure.collect(), |l| adjust.set_exposure(l));
        adjust.set_warn_highlights(model.warnings.highlights);
        adjust.set_warn_shadows(model.warnings.shadows);
    }

    fn show_stage(&self, ui: &ui::App, model: &Model) {
        let stage = ui.global::<ui::Stage>();
        stage.set_pointer(model.pointer_shape() as i32);
        stage.set_speed(match model.speed_state() {
            Some((row, state)) => self.slider(row, state),
            None => ui::SliderRow::default(),
        });
        let frame = model.crop_frame();
        stage.set_cropping(frame.is_some());
        if let Some([x, y, width, height]) = frame.map(|f| f.map(|v| v / model.scale)) {
            stage.set_crop_frame(ui::Frame { x, y, width, height });
            let (right, bottom) = (x + width, y + height);
            let mut path = String::new();
            for (i, at) in model.crop_outline().into_iter().flatten().enumerate() {
                let [x, y] = at.map(|v| v / model.scale);
                path += &format!("{} {x:.1} {y:.1} ", if i == 0 { "M" } else { "L" });
            }
            path += &format!("Z M {x:.1} {y:.1} H {right:.1} V {bottom:.1} H {x:.1} Z");
            stage.set_crop_outside(path.into());
        }
        let mut lines = String::new();
        for [ax, ay, bx, by] in model.guide_lines() {
            lines += &format!("M {ax:.1} {ay:.1} L {bx:.1} {by:.1} ");
        }
        stage.set_guide_path(lines.into());
        stage.set_browsing(match model.browse {
            Some(browse) if browse.profiles => "Choose a profile".into(),
            Some(_) => "Choose a preset".into(),
            None => "".into(),
        });
        let tried = model.preview.as_ref().and_then(|p| model.presets.find(&p.id));
        let tried = tried.map_or("", |entry| entry.preset.name.as_str());
        if stage.get_preview() != tried {
            stage.set_preview(tried.into());
        }
        let info = shelf::info_text(model);
        if stage.get_info() != info.as_str() {
            stage.set_info(info.into());
        }
        let (left, right) = match model.compare {
            _ if !model.screen.shows_photo() || !model.can_edit() => (String::new(), String::new()),
            Compare::Nothing => (String::new(), String::new()),
            Compare::Before => ("Before".into(), String::new()),
            Compare::SideBySide => ("Before".into(), "After".into()),
            Compare::Reference(id) if model.screen == Screen::Compare => (
                format!("Best so far: {}", model.name_of(id)),
                model
                    .current()
                    .map(|id| format!("Next: {}", model.name_of(id)))
                    .unwrap_or_default(),
            ),
            Compare::Reference(id) => {
                (format!("Reference: {}", model.name_of(id)), "This photo".into())
            }
        };
        stage.set_choosing(model.screen == Screen::Compare && !left.is_empty());
        let ring = model.compare_ring().filter(|_| !left.is_empty());
        stage.set_has_ring(ring.is_some());
        let [x, y, width, height] = ring.unwrap_or_default();
        stage.set_ring(ui::Frame { x, y, width, height });
        if let (Screen::Compare, Compare::Reference(best)) = (model.screen, model.compare) {
            let marks =
                |id| model.library.photo(id).map_or((0, 1), |p| (p.rating.into(), p.flag as i32));
            let (stars, flag) = marks(best);
            stage.set_left_stars(stars);
            stage.set_left_flag(flag);
            let (stars, flag) = model.current().map_or((0, 1), marks);
            stage.set_right_stars(stars);
            stage.set_right_flag(flag);
        }
        stage.set_left_name(left.into());
        stage.set_right_name(right.into());
        stage.set_right_from(model.pane_left() / model.scale);
        let out = model.take_out_at().map(|(_, at)| at);
        stage.set_can_take_out(out.is_some());
        let [x, y] = out.unwrap_or_default();
        stage.set_take_out_x(x);
        stage.set_take_out_y(y);
    }

    /// The menu at the pointer, and photos that are being dragged.
    fn show_floating(&self, ui: &ui::App, model: &Model) {
        let sources = ui.global::<ui::Sources>();
        let (text, [x, y]) = model.carrying().unwrap_or_default();
        if sources.get_carrying() != text.as_str() {
            sources.set_carrying(text.into());
        }
        sources.set_carry_x(x + ui.get_photo_x());
        sources.set_carry_y(y + ui.get_photo_y());

        let shown = ui.global::<ui::PopupMenu>();
        shown.set_is_open(model.menu.is_some());
        let at = model.menu.as_ref().map_or(-1.0, |m| m.at[0]);
        ui.global::<ui::Filters>().set_menu_x(at);
        let Some(menu) = &model.menu else { return };
        let lines = menu.lines.iter().map(|line| ui::MenuLine {
            text: line.text.as_str().into(),
            keys: model.menu_keys(line).into(),
            usable: line.usable,
            on: line.on,
            rule: line.act.is_none() && line.text.is_empty(),
            heading: line.act.is_none() && !line.text.is_empty(),
        });
        set_list(shown.get_lines(), lines.collect(), |l| shown.set_lines(l));
        shown.set_marks(menu.marks);
        shown.set_upwards(menu.upwards);
        shown.set_at(menu.chosen.map_or(-1, |c| c as i32));
        shown.set_x(menu.at[0]);
        shown.set_y(menu.at[1]);
    }

    /// Masks and healing: the panel, and what is drawn over the photo.
    fn show_retouch(&self, ui: &ui::App, model: &Model) {
        let retouch = ui.global::<ui::Retouch>();
        let tool = match model.tool {
            Tool::Mask(_) => 1,
            Tool::Heal(_) => 2,
            _ => 0,
        };
        retouch.set_tool(tool);
        if tool == 0 {
            return;
        }
        let marks = model.marks();
        let knobs =
            marks.knobs.iter().map(|([x, y], kind)| ui::Knob { x: *x, y: *y, kind: *kind as i32 });
        update(&self.knobs, knobs.collect());
        retouch.set_lines(marks.lines.into());
        retouch.set_faint(marks.faint.into());
        retouch.set_brush(model.brush_ring().into());
        let (stroke, width) = marks.stroke.unwrap_or_default();
        retouch.set_stroke(stroke.into());
        retouch.set_stroke_width(width);
        retouch.set_finding(finding(model).into());

        let rows = |rows: Vec<Row>| rows.into_iter().map(|r| self.slider(r, model.row_state(r)));
        if let Some(tool) = model.mask_tool() {
            let masks = model.masks().iter().map(|m| ui::MaskRow {
                name: m.name.as_str().into(),
                on: m.on,
                inverted: m.inverted,
            });
            update(&self.masks, masks.collect());
            let selected = model.selected_mask();
            retouch.set_mask(selected.map_or(-1, |_| tool.mask as i32));
            let icons = ui.global::<ui::Icons>();
            let parts = selected.iter().flat_map(|m| &m.parts).map(|p| ui::PartRow {
                label: p.shape.label().into(),
                icon: shape_icon(&icons, &p.shape),
                how: WAYS.iter().position(|w| *w == p.how).unwrap_or_default() as i32,
                inverted: p.inverted,
            });
            update(&self.parts, parts.collect());
            retouch.set_part(tool.part as i32);
            let new = tool.making.filter(|m| m.how.is_none());
            let making = new.and_then(|m| ShapeKind::ALL.iter().position(|k| *k == m.kind));
            retouch.set_making(making.map_or(-1, |i| i as i32));
            retouch.set_hint(model.mask_hint().into());
            retouch.set_brushing(model.is_brushing());
            retouch.set_erasing(model.is_erasing());
            retouch.set_overlay(tool.overlay);
            let shape = model.selected_part().map(|p| &p.shape).filter(|_| tool.making.is_none());
            retouch.set_picks(shape.is_some_and(Shape::is_range));
            let parts = model.body_parts().filter(|_| shape.is_some());
            let body: Vec<bool> = parts.map_or_else(Vec::new, |parts| {
                let each = Body::ALL.iter().map(|b| parts.contains(b));
                std::iter::once(parts.is_empty()).chain(each).collect()
            });
            if !retouch.get_body().iter().eq(body.iter().copied()) {
                retouch.set_body(model_of(body));
            }
            let samples: Vec<_> = match shape {
                Some(Shape::Colour { samples, .. }) => {
                    samples.iter().map(colours::sample).collect()
                }
                _ => Vec::new(),
            };
            if !retouch.get_samples().iter().eq(samples.iter().copied()) {
                retouch.set_samples(model_of(samples));
            }
            for (list, group) in self.mask_rows.iter().zip(model.mask_rows()) {
                update(list, rows(group).collect());
            }
        } else {
            let kind = HEALING.iter().position(|k| *k == model.heal_kind());
            retouch.set_kind(kind.unwrap_or_default() as i32);
            retouch.set_hint(model.heal_hint().into());
            let mut sliders = model.heal_rows();
            sliders.retain(|r| *r != Row::DustLevel);
            update(&self.spot_rows, rows(sliders).collect());
            let spot = model.selected_spot().map(|(_, s)| s);
            retouch.set_spots(model.spots().len() as i32);
            retouch.set_spot_selected(spot.is_some());
            retouch.set_has_source(spot.is_some_and(|s| s.has_source()));
            retouch.set_dust(model.healing.dust);
            retouch.set_dust_row(self.slider(Row::DustLevel, model.row_state(Row::DustLevel)));
        }
    }

    /// The names under the pictures to choose from.
    pub fn show_tiles(ui: &ui::App, model: &Model, labels: Vec<Label>) {
        let tiles = labels.into_iter().map(|l| ui::TileLabel {
            name: l.name.into(),
            x: l.x / model.scale,
            y: l.y / model.scale,
            width: l.width / model.scale,
        });
        ui.global::<ui::Stage>().set_tiles(model_of(tiles));
    }

    fn show_sections(&self, ui: &ui::App, model: &Model) {
        let changed = model.changed_settings(&model.settings());
        let mut sections = Vec::with_capacity(Section::ALL.len());
        for (i, section) in Section::ALL.into_iter().enumerate() {
            let contents = model.contents(section);
            let open = model.open_sections.contains(&section);
            if open {
                let rows = contents.rows.iter().map(|r| self.slider(*r, model.row_state(*r)));
                update(&self.rows[i], rows.collect());
            }
            let old = self.sections.row_data(i);
            // Making new tabs every time would look like a change.
            let tabs = match old.filter(|old| old.tabs.row_count() == contents.tabs.len()) {
                Some(old) => old.tabs,
                None => names(contents.tabs.iter().copied()),
            };
            sections.push(ui::SectionRow {
                title: contents.title.into(),
                open,
                changed: section.touches(&changed),
                tabs,
                tab: contents.tab as i32,
                rows: self.rows[i].clone().into(),
            });
        }
        update(&self.sections, sections);
        ui.global::<ui::Adjust>().set_angle(self.slider(Row::Angle, model.row_state(Row::Angle)));
    }

    fn show_adjust(&self, ui: &ui::App, model: &Model) {
        let adjust = ui.global::<ui::Adjust>();
        let settings = model.settings();
        adjust.set_can_edit(model.can_edit());
        adjust.set_has_crop(settings.crop.is_some());
        adjust.set_has_spots(!settings.spots.is_empty());
        adjust.set_has_masks(!settings.masks.is_empty());
        adjust.set_profile(settings.profile.map_or("Standard".into(), |p| p.name).into());
        adjust.set_monochrome(model.is_grey);
        adjust.set_light(model.light().map_or(-1, |i| i as i32));
        adjust.set_picking_white(model.tool == Tool::PickNeutral);
        adjust.set_picking_colour(model.tool == Tool::PickColour);
        adjust.set_picking_focus(model.tool == Tool::PickFocus);
        adjust.set_finding(finding(model).into());

        let path = model.curve_path();
        if adjust.get_curve_path() != path.as_str() {
            adjust.set_curve_path(path.into());
            let points = model.curve_points();
            adjust
                .set_curve_handles(model_of(points.iter().map(|p| ui::Handle { x: p.x, y: p.y })));
        }
        adjust.set_curve_colour(match model.contents(Section::Curve).tab {
            1 => slint::Color::from_rgb_u8(230, 90, 80),
            2 => slint::Color::from_rgb_u8(90, 190, 90),
            3 => slint::Color::from_rgb_u8(90, 140, 240),
            _ if model.light_theme => slint::Color::from_rgb_u8(40, 40, 40),
            _ => slint::Color::from_rgb_u8(216, 216, 216),
        });
        let [x, y] = model.wheel_handle();
        adjust.set_wheel_handle(ui::Handle { x, y });

        let swatches: Vec<_> = settings.point_colours.iter().map(colours::swatch).collect();
        let swatches = swatches.into_iter().map(|[before, after]| ui::Swatch { before, after });
        let swatches: Vec<_> = swatches.collect();
        if !adjust.get_swatches().iter().eq(swatches.iter().cloned()) {
            adjust.set_swatches(model_of(swatches));
        }
        adjust.set_swatch(model.point as i32);

        adjust.set_lens_on(settings.lens_corrections);
        adjust.set_fringes_on(settings.remove_fringes);
        adjust.set_lens(model.lens_name().into());
        let mode = UPRIGHT.iter().position(|m| *m == settings.upright.mode);
        adjust.set_upright(mode.unwrap_or_default() as i32);
        adjust.set_guiding(matches!(model.tool, Tool::Guide(_)));
        adjust.set_guides(settings.upright.guides.len() as i32);
        adjust.set_cropping(matches!(model.tool, Tool::Crop(_)));
        if let Tool::Crop(tool) = &model.tool {
            adjust.set_ratio(tool.ratio as i32);
        }
        adjust.set_selected_count(model.selection.len() as i32);
        adjust.set_auto_sync(model.auto_sync);
    }

    fn show_browse(&mut self, ui: &ui::App, model: &Model) {
        let browse = ui.global::<ui::Browse>();
        let tab = TABS.iter().position(|t| *t == model.left_tab);
        browse.set_tab(tab.unwrap_or_default() as i32);
        match model.left_tab {
            LeftTab::Library | LeftTab::Actions => {}
            LeftTab::Presets => {
                if browse.get_search_text() != model.preset_search.as_str() {
                    browse.set_search_text(model.preset_search.as_str().into());
                }
                let in_use = model.preset_in_use();
                let from = Some((
                    model.preset_search.clone(),
                    model.closed_groups.iter().cloned().collect(),
                    in_use.clone(),
                    self.library,
                ));
                if self.presets_from != from {
                    self.presets_from = from;
                    let keys = |row: &PresetRow| {
                        let command = row.number.checked_sub(1).map(Command::for_favourite);
                        command.map(|c| model.keymap.first(c)).unwrap_or_default()
                    };
                    let rows = model.preset_rows().into_iter().map(|row| ui::PresetRow {
                        keys: keys(&row).into(),
                        id: row.id.into(),
                        name: row.name.into(),
                        is_group: row.is_group,
                        open: row.open,
                        favourite: row.favourite,
                        own: row.own,
                        current: row.current,
                    });
                    self.presets.set_vec(rows.collect::<Vec<_>>());
                }
                let usual = model.presets.default_for(&model.camera());
                browse.set_default_preset(usual.map_or("", |e| &e.preset.name).into());
                browse.set_has_amount(in_use.is_some());
                if in_use.is_some() {
                    let state = model.row_state(Row::PresetAmount);
                    browse.set_amount(self.slider(Row::PresetAmount, state));
                }
            }
            LeftTab::History => {
                let wanted: Vec<SharedString> =
                    model.snapshots().iter().map(|s| s.name.as_str().into()).collect();
                if !browse.get_snapshots().iter().eq(wanted.iter().cloned()) {
                    browse.set_snapshots(model_of(wanted));
                }
                let Some(document) = model.open_document() else {
                    self.steps = None;
                    return browse.set_steps(ModelRc::default());
                };
                let (steps, at) = (document.history.steps(), document.history.position());
                let last = &steps[steps.len() - 1];
                let id = model.current().map_or(0, |id| id.0);
                let from = (id, steps.len(), at, format!("{}{}", last.label, last.detail));
                if self.steps.as_ref() != Some(&from) {
                    self.steps = Some(from);
                    // The newest first.
                    let rows = steps.iter().enumerate().rev().map(|(i, step)| ui::StepRow {
                        label: step.label.as_str().into(),
                        detail: step.detail.as_str().into(),
                        current: i == at,
                        undone: i > at,
                    });
                    browse.set_steps(model_of(rows.collect::<Vec<_>>()));
                }
            }
        }
    }

    fn show_dialog(&mut self, ui: &ui::App, model: &Model) {
        let dialogs = ui.global::<ui::Dialogs>();
        let opened = self.dialog != model.dialog;
        let kind = |d: &Option<Dialog>| d.as_ref().map(std::mem::discriminant);
        let another = kind(&self.dialog) != kind(&model.dialog);
        self.dialog.clone_from(&model.dialog);
        // Not for another topic in the help, for example.
        if another {
            hold_hints(ui);
            // Whatever had the keyboard in the last dialog is gone now. A field
            // in the next one takes it when it appears.
            let keys = ui.global::<ui::Keys>();
            keys.set_in_dialog(self.dialog.is_some());
            keys.set_tabbing(false);
            ui.invoke_focus_photo();
        }
        if self.shelf.borrow_mut().show_dialog(ui, model, opened, self.cache_bytes) {
            return;
        }
        match &model.dialog {
            None => {
                dialogs.set_current(ui::Dialog::None);
            }
            Some(Dialog::Palette) => {
                if opened || self.items != model.palette.found {
                    self.items.clone_from(&model.palette.found);
                    let icons = ui.global::<ui::Icons>();
                    let items = self.items.iter().map(|i| ui::ItemRow {
                        icon: match i.kind {
                            ItemKind::Command | ItemKind::Action => match i.command() {
                                Some(command) => flow::command_icon(&icons, command),
                                None => icons.get_bolt(),
                            },
                            ItemKind::Slider => icons.get_sliders(),
                            ItemKind::Preset => icons.get_presets(),
                            ItemKind::Workflow => icons.get_workflow(),
                            ItemKind::Collection => icons.get_collection(),
                            ItemKind::Folder => icons.get_folder(),
                            ItemKind::Lens => icons.get_lens(),
                            ItemKind::Photos => icons.get_search(),
                        },
                        label: i.label.as_str().into(),
                        hint: i.hint.as_str().into(),
                        keys: i.keys.as_str().into(),
                    });
                    dialogs.set_items(model_of(items.collect::<Vec<_>>()));
                }
                dialogs.set_item(model.palette.at.map_or(-1, |at| at as i32));
                dialogs.set_current(ui::Dialog::Palette);
            }
            Some(Dialog::Shortcuts) => {
                let row = |(command, heading): (Command, bool)| ui::ShortcutRow {
                    id: command.id().into(),
                    label: command.words().into(),
                    menu: if heading { command.menu().into() } else { "".into() },
                    keys: model.keymap.text(command).into(),
                    waiting: model.shortcuts.waiting == Some(command),
                    usual: model.keymap.is_usual(command),
                };
                let rows: Vec<_> = model.shortcut_list().into_iter().map(row).collect();
                if !dialogs.get_shortcuts().iter().eq(rows.iter().cloned()) {
                    dialogs.set_shortcuts(model_of(rows));
                }
                dialogs.set_shortcut_message(model.shortcuts.message.as_str().into());
                dialogs.set_current(ui::Dialog::Shortcuts);
            }
            Some(Dialog::Groups(purpose)) => {
                let (title, button) = match purpose {
                    Purpose::Copy => ("Copy settings".into(), "Copy"),
                    Purpose::Sync => {
                        let (others, rejected) = model.others_to_edit();
                        let left_out = match rejected {
                            0 => String::new(),
                            n => format!(", {n} rejected left out"),
                        };
                        let others = flow::count(others, "other photo");
                        (format!("Sync settings to {others}{left_out}"), "Sync")
                    }
                    Purpose::NewPreset => ("New preset".into(), "Save"),
                };
                dialogs.set_groups_title(title.into());
                // Which one is the current one is easily overlooked among many.
                dialogs.set_groups_about(match (purpose, model.current()) {
                    (Purpose::NewPreset, _) | (_, None) => "".into(),
                    (_, Some(id)) => format!("From {}", model.name_of(id)).into(),
                });
                dialogs.set_groups_button(button.into());
                dialogs.set_names_preset(*purpose == Purpose::NewPreset);
                dialogs.set_iso_steps(model.iso_steps().len() as i32);
                dialogs.set_adapt_to_iso(model.adapt_to_iso);
                let rows = Group::ALL.map(|g| ui::GroupRow {
                    label: g.label().into(),
                    on: model.chosen_groups.contains(&g),
                });
                dialogs.set_any_group(!model.chosen_groups.is_empty());
                if !dialogs.get_groups().iter().eq(rows.iter().cloned()) {
                    dialogs.set_groups(model_of(rows));
                }
                if opened {
                    let own = model.presets.entries().iter().filter(|e| !e.is_builtin());
                    let mut groups: Vec<&str> = own.map(|e| e.group.as_str()).collect();
                    groups.dedup();
                    dialogs.set_folders(names(groups));
                }
                dialogs.set_current(ui::Dialog::Groups);
            }
            Some(Dialog::RenamePreset(id)) => {
                if let Some(entry) = model.presets.find(id).filter(|_| opened) {
                    dialogs.set_preset_name(entry.preset.name.as_str().into());
                    dialogs.set_preset_group(entry.group.as_str().into());
                }
                dialogs.set_current(ui::Dialog::Rename);
            }
            Some(Dialog::ImportReport(report)) => {
                if opened {
                    let (title, lines) = report_text(report);
                    dialogs.set_report_undoes(false);
                    dialogs.set_report_selects(false);
                    dialogs.set_report_retries(false);
                    dialogs.set_report_title(title.into());
                    dialogs.set_report(model_of(lines.into_iter().map(SharedString::from)));
                }
                dialogs.set_current(ui::Dialog::Report);
            }
            Some(Dialog::Export) => {
                exporting::show(ui, model, &mut self.export_form);
                dialogs.set_current(ui::Dialog::Export);
            }
            Some(Dialog::Merge(kind)) => {
                merging::show(ui, model, *kind);
                dialogs.set_current(ui::Dialog::Merge);
            }
            Some(Dialog::Culling) => {
                culling::show(ui, model);
                dialogs.set_current(ui::Dialog::Culling);
            }
            Some(Dialog::Noise) => {
                flow::show_noise(ui, model);
                dialogs.set_current(ui::Dialog::Noise);
            }
            Some(Dialog::Workflow) => {
                flow::show_form(ui, model, opened);
                dialogs.set_current(ui::Dialog::Workflow);
            }
            Some(Dialog::GetModel(skill)) => {
                trained::show_wanted(ui, model, *skill);
                dialogs.set_current(ui::Dialog::GetModel);
            }
            Some(Dialog::Models) => {
                trained::show(ui, model);
                dialogs.set_current(ui::Dialog::Models);
            }
            Some(Dialog::Lightroom) => {
                lightroom::show(ui, model);
                dialogs.set_current(ui::Dialog::Lightroom);
            }
            Some(dialog @ (Dialog::Help(_) | Dialog::Welcome | Dialog::About)) => {
                dialogs.set_current(help::show(ui, model, dialog, another));
            }
            // The library's own.
            Some(_) => {}
        }
    }
}

/// What an import did, in words.
fn report_text(report: &pm_preset::ImportReport) -> (String, Vec<String>) {
    let count = |n: usize, one: &str, many: &str| {
        if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
    };
    let title = format!("{} imported", count(report.added.len(), "preset", "presets"));
    let mut lines = Vec::new();
    if !report.missing.is_empty() {
        lines.push("These settings have no counterpart here and were left out:".into());
        lines.extend(report.missing.iter().map(|(name, presets)| {
            format!("  •  {name} ({})", count(*presets, "preset", "presets"))
        }));
    }
    if !report.problems.is_empty() {
        lines.push("These files could not be used:".into());
        lines.extend(
            report
                .problems
                .iter()
                .map(|p| format!("  •  {}: {}", folders::name(&p.file), p.reason)),
        );
    }
    if lines.is_empty() {
        lines.push("Everything in them could be used.".into());
    }
    (title, lines)
}

/// What the user does only changes the model. Drawing follows from that.
/// `base_key` finds what a key would type without any modifiers.
pub fn connect(
    ui: &ui::App,
    model: &Rc<RefCell<Model>>,
    base_key: impl Fn(&str) -> SharedString + 'static,
) {
    let base_key = Rc::new(base_key);
    // `release` gives the keyboard back to the photo afterwards, in case it was
    // still in a text field.
    macro_rules! on {
        ($global:ident . $name:ident $release:ident, |$m:ident $(, $arg:ident)*| $body:expr) => {{
            let (model, weak) = (model.clone(), ui.as_weak());
            ui.global::<ui::$global>().$name(move |$($arg),*| {
                {
                    #[allow(unused_mut)]
                    let mut $m = model.borrow_mut();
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

    on!(Rows.on_grab release, |m, id| m.row_grab(id as usize));
    on!(Rows.on_slide keep, |m, by| m.row_drag(by));
    on!(Rows.on_select keep, |m, id| m.row_select(id as usize));
    on!(Rows.on_let_go keep, |m| m.let_go());
    on!(Rows.on_reset release, |m, id| m.row_reset(id as usize));
    on!(Rows.on_typed keep, |m, id, text| m.row_type(id as usize, &text));
    let weak = ui.as_weak();
    ui.global::<ui::Rows>().on_reveal(move |top, height| {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_reveal(top, height);
        }
    });

    on!(Adjust.on_toggle release, |m, i| m.toggle_section(i as usize));
    on!(Adjust.on_reset release, |m, i| m.reset_section(i as usize));
    on!(Adjust.on_tab release, |m, i, tab| m.set_tab(i as usize, tab as usize));
    on!(Adjust.on_toggle_warning release, |m, highlights| m.toggle_warning(highlights));
    on!(Adjust.on_use_light release, |m, i| m.use_light(i as usize));
    on!(Adjust.on_curve_press release, |m, x, y| m.curve_press(x, y));
    on!(Adjust.on_curve_drag keep, |m, x, y| m.curve_drag(x, y));
    on!(Adjust.on_curve_remove keep, |m, x, y| m.curve_remove(x, y));
    on!(Adjust.on_choose_swatch release, |m, i| m.point = i as usize);
    on!(Adjust.on_remove_swatch release, |m| m.remove_point());
    on!(Adjust.on_wheel_press release, |m, x, y| m.wheel_press(x, y));
    on!(Adjust.on_wheel_drag keep, |m, x, y| m.wheel_drag(x, y));
    on!(Adjust.on_wheel_reset keep, |m| m.wheel_reset());
    on!(Adjust.on_toggle_lens release, |m| m.edit("Lens correction", "", |s| {
        s.lens_corrections = !s.lens_corrections;
    }));
    on!(Adjust.on_toggle_fringes release, |m| m.edit("Coloured edges", "", |s| {
        s.remove_fringes = !s.remove_fringes;
    }));
    on!(Adjust.on_choose_lens release, |m| m.actions.push(Action::ListLenses));
    on!(Adjust.on_set_upright release, |m, i| m.set_upright(UPRIGHT[(i as usize).min(5)]));
    on!(Adjust.on_clear_guides release, |m| m.clear_guides());
    on!(Adjust.on_set_ratio release, |m, i| m.set_ratio(i as usize));
    on!(Adjust.on_reset_crop release, |m| m.reset_crop());
    on!(Adjust.on_swap_ratio release, |m| m.swap_ratio());
    on!(Adjust.on_cancel_crop release, |m| m.cancel_crop());

    on!(Retouch.on_choose_mask release, |m, i| m.choose_mask(i as usize));
    on!(Retouch.on_toggle_mask release, |m, i| m.toggle_mask(i as usize));
    on!(Retouch.on_rename_mask release, |m, i, name| m.rename_mask(i as usize, &name));
    on!(Retouch.on_delete_mask release, |m, i| m.delete_mask(i as usize));
    on!(Retouch.on_duplicate_mask release, |m| m.duplicate_mask());
    on!(Retouch.on_new_mask release, |m, x, y| m.open_mask_menu([x, y]));
    on!(Retouch.on_reset_mask release, |m| m.reset_mask());
    on!(Retouch.on_join_shape release, |m, kind, how| {
        let kind = ShapeKind::LISTED[(kind as usize).min(ShapeKind::LISTED.len() - 1)];
        m.start_shape(kind, Some(WAYS[(how as usize).min(2)]));
    });
    on!(Retouch.on_choose_part release, |m, i| {
        if let Some(mask) = m.mask_tool().map(|t| t.mask) {
            m.choose_part(mask, i as usize);
        }
    });
    on!(Retouch.on_turn_part release, |m, i| m.turn_part(i as usize));
    on!(Retouch.on_invert_part release, |m, i| m.invert_part(i as usize));
    on!(Retouch.on_delete_part release, |m, i| m.delete_part(i as usize));
    on!(Retouch.on_set_erasing release, |m, on| m.brush.erase = on);
    on!(Retouch.on_toggle_picking release, |m| m.toggle_picking());
    on!(Retouch.on_toggle_body release, |m, i| {
        m.toggle_body(i.checked_sub(1).and_then(|i| Body::ALL.get(i as usize)).copied());
    });
    on!(Retouch.on_remove_sample release, |m, i| m.remove_sample(i as usize));
    on!(Retouch.on_set_kind release, |m, i| m.set_heal_kind(HEALING[(i as usize).min(3)]));
    on!(Retouch.on_delete_spots release, |m| m.delete_spots());

    on!(Browse.on_choose_tab release, |m, i| m.left_tab = TABS[(i as usize).min(3)]);
    on!(Browse.on_search keep, |m, text| {
        m.preset_search = text.into();
        m.dirty |= m.browse.is_some();
    });
    on!(Browse.on_hover keep, |m, id| m.hover_preset(&id));
    on!(Browse.on_leave keep, |m, id| {
        if m.preview.as_ref().is_some_and(|p| p.id == id.as_str()) {
            m.end_preview();
        }
    });
    on!(Browse.on_apply release, |m, id| m.apply_preset(&id));
    on!(Browse.on_toggle_group release, |m, name| m.toggle_group(&name));
    on!(Browse.on_star release, |m, id| m.actions.push(Action::ToggleFavourite(id.into())));
    on!(Browse.on_preset_menu release, |m, id, own, x, y| m.open_preset_menu(&id, own, [x, y]));
    on!(Browse.on_clear_default release, |m| m.actions.push(Action::SetDefault(None)));
    on!(Browse.on_go_to release, |m, row| m.go_to_row_of_history(row as usize));
    on!(Browse.on_use_snapshot release, |m, i| m.use_snapshot(i as usize));
    on!(Browse.on_rename_snapshot release, |m, i, name| m.rename_snapshot(i as usize, &name));
    on!(Browse.on_remove_snapshot release, |m, i| m.remove_snapshot(i as usize));

    on!(Dialogs.on_close keep, |m| m.close_dialog());
    on!(Dialogs.on_undo_report release, |m| m.undo_reported());
    on!(Dialogs.on_select_reported release, |m| m.select_reported());
    on!(Dialogs.on_try_again release, |m| m.try_reported_again());
    on!(Dialogs.on_search_items keep, |m, text| m.palette_search(&text));
    on!(Dialogs.on_choose_item keep, |m, i| m.palette_choose(i as usize));
    on!(Dialogs.on_search_shortcuts keep, |m, text| m.shortcuts.search = text.into());
    on!(Dialogs.on_change_shortcut release, |m, id| {
        Command::named(&id).map(|c| m.shortcut_wait(c))
    });
    on!(Dialogs.on_clear_shortcut keep, |m, id| Command::named(&id).map(|c| m.shortcut_clear(c)));
    on!(Dialogs.on_restore_shortcut keep, |m, id| {
        Command::named(&id).map(|c| m.shortcut_restore(c))
    });
    on!(Dialogs.on_toggle_group keep, |m, i| m.toggle_chosen(i as usize));
    on!(Dialogs.on_tick_all keep, |m, on| {
        m.chosen_groups = if on { Group::ALL.into() } else { Vec::new() };
    });
    on!(Dialogs.on_toggle_iso keep, |m| m.adapt_to_iso = !m.adapt_to_iso);
    on!(Dialogs.on_confirm_groups keep, |m, name, group| m.confirm_groups(&name, &group));
    on!(Dialogs.on_rename_preset keep, |m, name, group| m.confirm_rename(&name, &group));
    on!(Stage.on_pressed release, |m, x, y| m.pressed(x, y));
    on!(Stage.on_dragged keep, |m, x, y| m.dragged(x, y));
    on!(Stage.on_hovered keep, |m, x, y| m.hovered(x, y));
    on!(Stage.on_pointer_left keep, |m| m.pointer_left());
    on!(Stage.on_take_out release, |m| m.take_out());
    on!(Stage.on_keep_this release, |m| m.promote());
    on!(Stage.on_swap release, |m| m.swap_compared());
    on!(Stage.on_right_clicked release, |m, x, y, at_x, at_y| {
        m.right_clicked(x, y, [at_x, at_y]);
    });
    on!(Stage.on_end_browsing release, |m| {
        m.browse = None;
        m.dirty = true;
    });
    on!(Stage.on_zoom_menu release, |m, x, y| m.open_zoom_menu([x, y]));
    on!(PopupMenu.on_choose release, |m, i| m.menu_choose(i as usize));
    on!(PopupMenu.on_point keep, |m, i, on| m.menu_point(i as usize, on));
    on!(PopupMenu.on_close release, |m| m.close_menu());
    on!(Stage.on_released keep, |m| m.let_go());
    on!(Stage.on_clicked keep, |m, x, y| m.clicked(x, y));
    on!(Stage.on_double_clicked keep, |m, x, y| m.double_clicked(x, y));
    on!(Stage.on_scrolled keep, |m, dx, dy, command| m.scrolled(dx, dy, command));

    let state = model.clone();
    ui.on_status_clicked(move || state.borrow_mut().actions.push(Action::TakeOffer));
    let state = model.clone();
    ui.on_status_dismissed(move || state.borrow_mut().actions.push(Action::DropMessage));
    exporting::connect(ui, model);
    flow::connect(ui, model);
    merging::connect(ui, model);
    culling::connect(ui, model);
    help::connect(ui, model);
    trained::connect(ui, model);
    lightroom::connect(ui, model);
    let state = model.clone();
    ui.on_move_window(move || state.borrow_mut().actions.push(Action::MoveWindow));

    on!(Commands.on_run release, |m, id| Command::named(&id).map(|c| m.choose_command(c)));
    let state = model.clone();
    ui.global::<ui::Commands>().on_tip(move |id, _| {
        let hint = |c| state.borrow().keymap.hint(c);
        Command::named(&id).map(hint).unwrap_or_default().into()
    });
    ui.global::<ui::Commands>()
        .on_about(|id| Command::named(&id).map(Command::about).unwrap_or_default().into());
    on!(Commands.on_app_menu release, |m, x, y| m.open_app_menu([x, y]));
    let state = model.clone();
    ui.global::<ui::Commands>().on_keys(move |id, _| {
        let keys = |c| state.borrow().keymap.first(c);
        Command::named(&id).map(keys).unwrap_or_default().into()
    });
    on!(Commands.on_close_dialog release, |m| m.close_dialog());
    let weak = ui.as_weak();
    ui.global::<ui::Keys>().on_release(move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_focus_photo();
        }
    });
    let released_key = base_key.clone();
    on!(Keys.on_released keep, |m, text| {
        if text == " " {
            m.space_released();
        } else if m.is_speed_key(&released_key(&text)) {
            m.speed_release();
        }
    });
    let (state, weak) = (model.clone(), ui.as_weak());
    ui.global::<ui::Keys>().on_pressed(move |text, command, shift, alt, repeat| {
        let mut model = state.borrow_mut();
        let base = base_key(&text);
        // Slint goes to the next control if nobody else wants the key.
        if text == SharedString::from(Key::Tab) && !command && !alt && !model.awaits_shortcut() {
            let Some(ui) = weak.upgrade() else { return false };
            let keys = ui.global::<ui::Keys>();
            if keys.get_in_dialog() {
                keys.set_tabbing(true);
                return false;
            }
            if keys.get_walking() {
                return false;
            }
        }
        // On some keyboards signs such as [ need Alt or Shift. If the plain key
        // means nothing with those held, look for the sign itself.
        let same = base == text.to_lowercase().as_str();
        let plain = Shortcut::pressed(&base, command, shift, alt);
        let sign = Shortcut::pressed(&text, command, false, false).filter(|_| !same);
        if plain.as_ref().is_some_and(|key| model.speed_press(key, repeat)) {
            return true;
        }
        let used = [plain, sign].into_iter().flatten().any(|key| {
            let held = |c: Command| repeat && !c.repeats();
            // Holding a key down should not switch something on and off.
            model.keymap.find(&key, model.key_place()).is_some_and(held) || model.key(&key)
        });
        let confirms = !used && !repeat && text == SharedString::from(Key::Return);
        if let (true, true, Some(ui)) = (confirms, model.dialog.is_some(), weak.upgrade()) {
            let keys = ui.global::<ui::Keys>();
            keys.set_confirmed(keys.get_confirmed() + 1);
            return true;
        }
        used
    });
}
