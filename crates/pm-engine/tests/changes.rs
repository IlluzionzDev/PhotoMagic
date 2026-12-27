//! Drawing only what has changed: after moving the picture, painting or moving a
//! spot, the screen must show what drawing everything again would, for a
//! fraction of the work. Skipped without a GPU.

mod common;

use common::{Studio, gradient, photo_of, studio};
use half::f16;
use pm_edit::{Dab, Local, Mask, Path, Placement, Settings, Shape, Spot, SpotKind, Stroke};
use pm_engine::{DisplaySpace, Overlay, Photo, Scene, Show, View};

/// The part of the window that shows the photo.
const AREA: (u32, u32) = (1024, 768);

/// Fine detail and some noise, so that sharpening and noise reduction have
/// something to do everywhere.
fn textured(x: u32, y: u32) -> [f32; 3] {
    let wave = 1.0 + 0.3 * ((x as f32 * 0.9).sin() * (y as f32 * 0.7).cos());
    let speckle = ((x * 7919 + y * 104_729) % 97) as f32 / 97.0;
    gradient(x, y).map(|v| v * wave * (0.9 + 0.2 * speckle))
}

/// Everything that looks at the pixels around a pixel, and a little of the rest.
fn edited() -> Settings {
    Settings {
        exposure: 0.4,
        texture: 30.0,
        clarity: 20.0,
        sharpen_amount: 80.0,
        sharpen_radius: 1.4,
        sharpen_masking: 20.0,
        noise_luminance: 50.0,
        noise_colour: 40.0,
        vignette_amount: -30.0,
        grain_amount: 30.0,
        ..Settings::default()
    }
}

/// The same seen from another angle through a lens that bends, so that no
/// pixel is where it would be otherwise.
fn warped() -> Settings {
    Settings {
        perspective_vertical: 25.0,
        perspective_rotate: 4.0,
        distortion: 30.0,
        remove_fringes: true,
        defringe_purple: 40.0,
        ..edited()
    }
}

fn stroke(points: &[[f32; 2]], size: f32) -> Stroke {
    let path: Path = points.iter().map(|p| Dab::new(*p, 1.0)).collect();
    Stroke { size, path, ..Stroke::default() }
}

fn brushed(strokes: Vec<Stroke>, adjust: Local) -> Mask {
    Mask { adjust, parts: vec![Shape::Brush { strokes }.into()], ..Mask::default() }
}

fn spot(kind: SpotKind, at: [f32; 2], offset: [f32; 2]) -> Spot {
    Spot { kind, path: Path::point(at), size: 0.03, offset, ..Spot::default() }
}

/// A window that keeps its picture from one drawing to the next.
struct Window<'a> {
    studio: &'a Studio,
    photo: &'a Photo,
    view: View,
    target: wgpu::Texture,
    show: Show,
}

impl<'a> Window<'a> {
    fn new(studio: &'a Studio, photo: &'a Photo) -> Self {
        let target = studio.gpu.photo_target(AREA);
        Self { studio, photo, view: View::default(), target, show: Show::Picture }
    }

    fn scene<'b>(&self, settings: &'b Settings, placement: Placement) -> Scene<'b>
    where
        'a: 'b,
    {
        let (photo, show) = (self.photo, self.show);
        Scene { photo, settings, placement, space: DisplaySpace::Srgb, show, headroom: 0.0 }
    }

    /// Draws what has changed, as the window does.
    fn change(&mut self, settings: &Settings, placement: Placement) -> Vec<[u16; 3]> {
        let gpu = &self.studio.gpu;
        let scene = self.scene(settings, placement);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let develop = &self.studio.stills.develop;
        develop.render_changes(&mut encoder, &mut self.view, &scene, &self.target);
        gpu.submit(encoder);
        pixels(self.studio, &self.target)
    }

    /// Draws everything, in the same view.
    fn settle(&mut self, settings: &Settings, placement: Placement) -> Vec<[u16; 3]> {
        let gpu = &self.studio.gpu;
        let scene = self.scene(settings, placement);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        self.studio.stills.develop.render(&mut encoder, &mut self.view, &scene, &self.target);
        gpu.submit(encoder);
        pixels(self.studio, &self.target)
    }

    /// What a window shows that has never shown anything else.
    fn fresh(&self, settings: &Settings, placement: Placement) -> Vec<[u16; 3]> {
        let gpu = &self.studio.gpu;
        let scene = self.scene(settings, placement);
        let target = gpu.photo_target(AREA);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let develop = &self.studio.stills.develop;
        develop.render(&mut encoder, &mut View::default(), &scene, &target);
        gpu.submit(encoder);
        pixels(self.studio, &target)
    }

    fn reach(&self, settings: &Settings, placement: Placement) -> u32 {
        self.studio.stills.develop.reach(&self.scene(settings, placement))
    }
}

/// The numbers themselves, so that nothing is lost to rounding.
fn pixels(studio: &Studio, target: &wgpu::Texture) -> Vec<[u16; 3]> {
    let bytes = studio.gpu.read_texture(target).unwrap();
    let texels = bytes.as_chunks::<8>().0.iter();
    texels.map(|p| [0, 2, 4].map(|i| u16::from_le_bytes([p[i], p[i + 1]]))).collect()
}

/// How many pixels differ, leaving out `band` pixels along every edge, where
/// the first of them is, and the largest difference, where 1 is white.
fn differing(a: &[[u16; 3]], b: &[[u16; 3]], band: u32) -> (usize, Option<(u32, u32)>, f32) {
    let mut count = 0;
    let mut first = None;
    let mut most = 0.0f32;
    let value = |v: u16| f16::from_bits(v).to_f32();
    for y in band..AREA.1.saturating_sub(band) {
        for x in band..AREA.0.saturating_sub(band) {
            let at = (y * AREA.0 + x) as usize;
            if a[at] != b[at] {
                count += 1;
                first.get_or_insert((x, y));
                for c in 0..3 {
                    most = most.max((value(a[at][c]) - value(b[at][c])).abs());
                }
            }
        }
    }
    (count, first, most)
}

/// Exactly the same numbers.
#[track_caller]
fn assert_same(a: &[[u16; 3]], b: &[[u16; 3]], band: u32, what: &str) {
    let (count, first, most) = differing(a, b, band);
    assert_eq!(count, 0, "{what}: {count} pixels differ, the first at {first:?}, by {most}");
}

/// The same but for what rounding does when a place in the photo is worked out
/// from another starting point, which two fresh drawings differ by as well: a
/// pixel here and there, by less than a screen can show.
///
/// The software that draws on Linux without a graphics chip rounds places in a photo so
/// coarsely that two fresh drawings differ in most pixels, by up to 0.0076.
#[track_caller]
fn assert_alike(studio: &Studio, a: &[[u16; 3]], b: &[[u16; 3]], band: u32, what: &str) {
    let (count, first, most) = differing(a, b, band);
    let chip = studio.gpu.adapter.get_info().device_type != wgpu::DeviceType::Cpu;
    let fine = if chip { count * 1000 < a.len() && most < 1.0 / 255.0 } else { most < 0.012 };
    assert!(fine, "{what}: {count} differ, first at {first:?}, by {most}");
}

fn placed(photo: &Photo, settings: &Settings, zoom: f32, centre: [f32; 2]) -> Placement {
    let area = [AREA.0 as f32, AREA.1 as f32];
    Placement::zoomed(photo.canvas(settings), area, zoom, centre)
}

/// The same place, moved by whole pixels.
fn moved(placement: Placement, by: [f32; 2]) -> Placement {
    let origin = [placement.origin[0] + by[0], placement.origin[1] + by[1]];
    Placement { origin, ..placement }
}

#[test]
fn a_picture_that_is_moved_looks_like_one_drawn_afresh() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(textured, 0));
    let mut settings = edited();
    let lighter = Local { exposure: 0.7, ..Local::default() };
    settings.masks = vec![brushed(vec![stroke(&[[0.3, 0.4], [0.7, 0.6]], 0.08)], lighter)];
    settings.spots = vec![spot(SpotKind::Heal, [0.5, 0.5], [0.06, 0.02])];
    for zoom in [1.0, 2.0, 4.0] {
        let mut window = Window::new(&studio, &photo);
        let mut placement = placed(&photo, &settings, zoom, [0.5, 0.5]);
        let reach = window.reach(&settings, placement);
        assert!(reach < 160, "everything would be drawn again: {reach}");
        window.change(&settings, placement);
        // To every side, to two at once, and back.
        let steps = [[7.0, 0.0], [0.0, -5.0], [-12.0, 9.0], [3.0, 4.0], [-1.0, 0.0], [20.0, -16.0]];
        for by in steps {
            placement = moved(placement, by);
            let kept = window.change(&settings, placement);
            let fresh = window.fresh(&settings, placement);
            // Far in, so much has to be drawn around two strips that drawing
            // everything is as quick.
            let one_strip = by[0] == 0.0 || by[1] == 0.0;
            if zoom < 4.0 || one_strip {
                assert!(!window.view.is_settled(), "moved by {by:?} at {zoom}: all was drawn");
            }
            // What was near an edge before knows more than a fresh drawing can.
            assert_alike(&studio, &kept, &fresh, reach, &format!("moved by {by:?} at zoom {zoom}"));
        }
        // And all of it once nothing moves any more.
        let settled = window.settle(&settings, placement);
        let fresh = window.fresh(&settings, placement);
        assert_same(&settled, &fresh, 0, &format!("settled at zoom {zoom}"));
        assert!(window.view.is_settled());
    }
}

#[test]
fn a_picture_that_is_moved_too_far_or_not_by_whole_pixels_is_drawn_again() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(textured, 0));
    let settings = edited();
    let mut window = Window::new(&studio, &photo);
    let mut placement = placed(&photo, &settings, 2.0, [0.5, 0.5]);
    window.change(&settings, placement);
    for by in [[0.5, 0.0], [960.0, 0.0], [0.0, -730.0], [0.25, 100.0], [-1024.0, 768.0]] {
        placement = moved(placement, by);
        let kept = window.change(&settings, placement);
        let fresh = window.fresh(&settings, placement);
        assert_same(&kept, &fresh, 0, &format!("moved by {by:?}"));
        assert!(window.view.is_settled(), "moved by {by:?}");
    }
    // Another zoom is another picture.
    let placement = placed(&photo, &settings, 1.0, [0.4, 0.6]);
    let kept = window.change(&settings, placement);
    assert_same(&kept, &window.fresh(&settings, placement), 0, "zoomed out");
}

#[test]
fn painting_looks_like_drawing_everything_again() {
    let Some(studio) = studio() else { return };
    for turns in [0, 1] {
        let photo = studio.load(&photo_of(textured, turns));
        // One that changes the picture where it is and one that reaches further.
        let lighter = Local { exposure: 0.9, saturation: 40.0, ..Local::default() };
        let smoother = Local { noise: 80.0, sharpness: 60.0, texture: 50.0, ..Local::default() };
        for (adjust, show, straight) in [
            (lighter, Show::Picture, true),
            (smoother, Show::Picture, true),
            (lighter, Show::Mask(0, Overlay::Red), true),
            (smoother, Show::Picture, false),
        ] {
            let mut settings = if straight { edited() } else { warped() };
            let other = stroke(&[[0.2, 0.8], [0.4, 0.8]], 0.05);
            settings.masks = vec![brushed(Vec::new(), adjust), brushed(vec![other], lighter)];
            for zoom in [1.0, 2.0] {
                let mut window = Window::new(&studio, &photo);
                window.show = show;
                let placement = placed(&photo, &settings, zoom, [0.45, 0.5]);
                window.change(&settings, placement);
                let everything = window.view.pixels_drawn();
                let mut strokes: Vec<Stroke> = Vec::new();
                // Two strokes that grow dab by dab, then one is taken back.
                for number in 0..2 {
                    for dabs in 1..6 {
                        let at = |i: usize| {
                            let along = i as f32 * 0.03;
                            [0.38 + along + 0.1 * number as f32, 0.45 + 0.5 * along * number as f32]
                        };
                        let points: Vec<[f32; 2]> = (0..dabs).map(at).collect();
                        let mut all = strokes.clone();
                        all.push(stroke(&points, 0.03));
                        settings.masks[0].parts =
                            vec![Shape::Brush { strokes: all.clone() }.into()];
                        let kept = window.change(&settings, placement);
                        let fresh = window.fresh(&settings, placement);
                        let what = format!("stroke {number}, {dabs} dabs, zoom {zoom}, {show:?}");
                        assert_same(&kept, &fresh, 0, &what);
                        // The stages stay as good as after drawing everything.
                        assert!(window.view.is_settled(), "{what}");
                        let drawn = window.view.pixels_drawn();
                        assert!(
                            drawn > 0 && drawn * 4 < everything,
                            "{what}: {drawn} pixels drawn"
                        );
                        if dabs == 5 {
                            strokes = all;
                        }
                    }
                }
                strokes.pop();
                settings.masks[0].parts = vec![Shape::Brush { strokes }.into()];
                let kept = window.change(&settings, placement);
                assert_same(&kept, &window.fresh(&settings, placement), 0, "a stroke taken back");
                // Something else altogether then finds nothing stale.
                settings.exposure -= 0.2;
                let kept = window.change(&settings, placement);
                assert_same(&kept, &window.fresh(&settings, placement), 0, "another exposure");
                assert!(window.view.is_settled());
            }
        }
    }
}

#[test]
fn a_finer_brush_draws_everything_again() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(textured, 0));
    let lighter = Local { exposure: 0.9, ..Local::default() };
    let mut settings = edited();
    let wide = stroke(&[[0.2, 0.3], [0.8, 0.7]], 0.05);
    settings.masks = vec![brushed(vec![wide.clone()], lighter)];
    let mut window = Window::new(&studio, &photo);
    let placement = placed(&photo, &settings, 2.0, [0.5, 0.5]);
    window.change(&settings, placement);
    // Fine enough to ask for finer maps, which changes the wide stroke a little.
    let fine = stroke(&[[0.5, 0.3], [0.52, 0.32]], 0.004);
    settings.masks[0].parts = vec![Shape::Brush { strokes: vec![wide, fine] }.into()];
    let kept = window.change(&settings, placement);
    assert_same(&kept, &window.fresh(&settings, placement), 0, "a fine stroke");
}

#[test]
fn moving_a_spot_looks_like_drawing_everything_again() {
    let Some(studio) = studio() else { return };
    // Specks, so that what is healed differs from what is around it.
    let speckled = |x: u32, y: u32| {
        let speck = (x % 60).abs_diff(30) < 5 && (y % 50).abs_diff(25) < 5;
        textured(x, y).map(|v| if speck { v * 0.35 } else { v })
    };
    let photo = studio.load(&photo_of(speckled, 0));
    for (kind, straight) in
        [(SpotKind::Heal, true), (SpotKind::Clone, true), (SpotKind::Heal, false)]
    {
        for zoom in [1.0, 2.0] {
            let mut settings = if straight { edited() } else { warped() };
            // The second reads what the first has repaired.
            settings.spots = vec![
                spot(kind, [0.45, 0.45], [0.08, 0.0]),
                spot(SpotKind::Heal, [0.56, 0.47], [-0.1, 0.01]),
                spot(SpotKind::Clone, [0.2, 0.2], [0.05, 0.05]),
            ];
            let mut window = Window::new(&studio, &photo);
            let placement = placed(&photo, &settings, zoom, [0.5, 0.5]);
            window.change(&settings, placement);
            let everything = window.view.pixels_drawn();
            for step in 0..6 {
                let what = format!("{kind:?}, step {step}, zoom {zoom}");
                // The spot itself, then where it takes its pixels from.
                let along = 0.012 * (step + 1) as f32;
                if step < 3 {
                    settings.spots[0].path = Path::point([0.45 + along, 0.45 - 0.5 * along]);
                } else {
                    settings.spots[0].offset = [0.08 - along, 0.02 * step as f32];
                }
                let kept = window.change(&settings, placement);
                assert_same(&kept, &window.fresh(&settings, placement), 0, &what);
                assert!(window.view.is_settled(), "{what}");
                let drawn = window.view.pixels_drawn();
                assert!(drawn > 0 && drawn * 2 < everything, "{what}: {drawn} pixels drawn");
            }
            // One more, one fewer, and another size.
            settings.spots.push(spot(SpotKind::Heal, [0.6, 0.6], [0.0, -0.07]));
            let kept = window.change(&settings, placement);
            assert_same(&kept, &window.fresh(&settings, placement), 0, "a new spot");
            settings.spots.remove(1);
            let kept = window.change(&settings, placement);
            assert_same(&kept, &window.fresh(&settings, placement), 0, "a spot removed");
            settings.spots[0].size = 0.05;
            settings.spots[0].feather = 80.0;
            let kept = window.change(&settings, placement);
            assert_same(&kept, &window.fresh(&settings, placement), 0, "a larger spot");
            settings.spots.clear();
            let kept = window.change(&settings, placement);
            assert_same(&kept, &window.fresh(&settings, placement), 0, "no spots");
            let settled = window.settle(&settings, placement);
            assert_same(&settled, &window.fresh(&settings, placement), 0, "settled");
        }
    }
}

#[test]
fn what_has_not_changed_is_not_drawn_and_what_else_changed_is() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(textured, 0));
    let mut settings = edited();
    let mut window = Window::new(&studio, &photo);
    let placement = placed(&photo, &settings, 1.0, [0.5, 0.5]);
    let first = window.change(&settings, placement);
    assert_same(&first, &window.fresh(&settings, placement), 0, "the first drawing");
    let again = window.change(&settings, placement);
    assert_same(&again, &first, 0, "the same again");
    assert_eq!(window.view.pixels_drawn(), 0, "the same again");
    // A slider is neither a move nor a stroke.
    settings.contrast = 25.0;
    let kept = window.change(&settings, placement);
    assert_same(&kept, &window.fresh(&settings, placement), 0, "more contrast");
    // Nor is showing something else, or another size of window.
    window.show = Show::WholePhoto;
    let kept = window.change(&settings, placement);
    assert_same(&kept, &window.fresh(&settings, placement), 0, "the whole photo");
}

/// After a move the stages hold nothing to go by. What changes then is drawn in
/// a corner of them, and still comes out right.
#[test]
fn painting_and_healing_a_picture_that_was_just_moved() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(textured, 0));
    let lighter = Local { exposure: 0.9, noise: 60.0, ..Local::default() };
    let mut settings = edited();
    settings.masks = vec![brushed(Vec::new(), lighter)];
    settings.spots = vec![spot(SpotKind::Heal, [0.4, 0.4], [0.08, 0.0])];
    let mut window = Window::new(&studio, &photo);
    let mut placement = placed(&photo, &settings, 2.0, [0.5, 0.5]);
    window.change(&settings, placement);
    let everything = window.view.pixels_drawn();
    let reach = window.reach(&settings, placement);
    placement = moved(placement, [9.0, -6.0]);
    window.change(&settings, placement);
    for step in 0..4 {
        let points: Vec<[f32; 2]> = (0..=step).map(|i| [0.45 + 0.03 * i as f32, 0.5]).collect();
        settings.masks[0].parts =
            vec![Shape::Brush { strokes: vec![stroke(&points, 0.03)] }.into()];
        if step % 2 == 1 {
            settings.spots[0].path = Path::point([0.4 + 0.01 * step as f32, 0.4]);
        }
        let kept = window.change(&settings, placement);
        let fresh = window.fresh(&settings, placement);
        assert_alike(&studio, &kept, &fresh, reach, &format!("step {step}"));
        assert!(!window.view.is_settled(), "step {step}");
        let drawn = window.view.pixels_drawn();
        assert!(drawn > 0 && drawn < everything, "step {step}: {drawn} of {everything} pixels");
        // And another move in between.
        placement = moved(placement, [-3.0, 2.0]);
        let kept = window.change(&settings, placement);
        assert_alike(&studio, &kept, &window.fresh(&settings, placement), reach, "moved again");
    }
    let settled = window.settle(&settings, placement);
    assert_same(&settled, &window.fresh(&settings, placement), 0, "settled");
    // From here on in place again.
    settings.spots[0].path = Path::point([0.5, 0.45]);
    let kept = window.change(&settings, placement);
    assert_same(&kept, &window.fresh(&settings, placement), 0, "a spot moved after settling");
    assert!(window.view.is_settled());
}
