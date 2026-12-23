//! Lens corrections from the Lensfun project's measurements.
//!
//! The formulas are the published ones: PTLens and polynomial distortion
//! (Panorama Tools), polynomial colour fringing, and the `pa` light fall-off of
//! Adobe's camera model.

use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result};
use pm_edit::LensCurve;

/// How a photo was taken, as far as the lens is concerned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    /// Millimetres, as printed on the lens.
    pub focal: f32,
    pub aperture: Option<f32>,
    /// How much smaller the sensor is than full frame.
    pub crop: f32,
}

#[derive(Clone, Copy, Debug)]
enum Bend {
    Ptlens([f32; 3]),
    Poly3(f32),
    Poly5([f32; 2]),
}

#[derive(Clone, Copy, Debug)]
struct Fringe {
    red: [f32; 3],
    blue: [f32; 3],
}

#[derive(Clone, Copy, Debug)]
struct Falloff {
    focal: f32,
    aperture: f32,
    distance: f32,
    k: [f32; 3],
}

#[derive(Clone, Debug)]
pub struct Lens {
    pub maker: String,
    pub name: String,
    /// Every spelling, simplified for comparing.
    spellings: Vec<String>,
    mounts: Vec<String>,
    crop: f32,
    aspect: f32,
    bends: Vec<(f32, Bend)>,
    fringes: Vec<(f32, Fringe)>,
    falloffs: Vec<Falloff>,
}

impl Lens {
    pub fn has_measurements(&self) -> bool {
        !(self.bends.is_empty() && self.fringes.is_empty() && self.falloffs.is_empty())
    }

    /// What the lens does at each distance from the centre, for one shot.
    pub fn curve(&self, shot: Shot) -> LensCurve {
        // Lensfun measures distance in half short sides of the sensor the lens
        // was tested on, or half its diagonal for light fall-off.
        let diagonal = self.crop / shot.crop;
        let side = diagonal * (1.0 + self.aspect * self.aspect).sqrt();
        let bends = around(&self.bends, shot.focal);
        let fringes = around(&self.fringes, shot.focal);
        let falloffs = self.falloffs_for(shot);
        LensCurve::from_fn(|radius| {
            let r = radius * side;
            let green = blend(&bends, |bend| match *bend {
                Bend::Ptlens([a, b, c]) => a * r * r * r + b * r * r + c * r + 1.0 - a - b - c,
                Bend::Poly3(k) => 1.0 - k + k * r * r,
                Bend::Poly5([k1, k2]) => 1.0 + k1 * r * r + k2 * r.powi(4),
            })
            .unwrap_or(1.0);
            let landed = r * green;
            let shift = |[v, c, b]: [f32; 3]| v + c * landed + b * landed * landed;
            let red = blend(&fringes, |f| shift(f.red)).unwrap_or(1.0);
            let blue = blend(&fringes, |f| shift(f.blue)).unwrap_or(1.0);
            let r2 = (radius * green * diagonal).powi(2);
            let light = blend(&falloffs, |[a, b, c]| 1.0 + a * r2 + b * r2 * r2 + c * r2 * r2 * r2)
                .unwrap_or(1.0);
            [green * red, green, green * blue, 1.0 / light.clamp(0.1, 1.5)]
        })
    }

    /// Fall-off for the nearest focal lengths, at this aperture and far focus.
    fn falloffs_for(&self, shot: Shot) -> Vec<(f32, [f32; 3])> {
        let mut focals: Vec<f32> = self.falloffs.iter().map(|f| f.focal).collect();
        focals.sort_by(f32::total_cmp);
        focals.dedup();
        let by_focal: Vec<(f32, [f32; 3])> = focals
            .into_iter()
            .filter_map(|focal| {
                let here = || self.falloffs.iter().filter(|f| f.focal == focal);
                let furthest = here().map(|f| f.distance).max_by(f32::total_cmp)?;
                let mut stops: Vec<(f32, [f32; 3])> = here()
                    .filter(|f| f.distance == furthest)
                    .map(|f| (f.aperture.log2(), f.k))
                    .collect();
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                // Without an aperture, assume it was stopped down.
                let stop = shot.aperture.map_or(f32::MAX, f32::log2);
                let near = around(&stops, stop);
                let k = std::array::from_fn(|i| blend(&near, |k| k[i]).unwrap_or(0.0));
                Some((focal, k))
            })
            .collect();
        around(&by_focal, shot.focal)
    }
}

/// The entries either side of a value, with how much each counts.
fn around<T: Copy>(sorted: &[(f32, T)], at: f32) -> Vec<(f32, T)> {
    let next = sorted.partition_point(|(v, _)| *v < at);
    match (next.checked_sub(1).map(|i| sorted[i]), sorted.get(next)) {
        (Some((a, first)), Some((b, second))) => {
            let weight = (at - a) / (b - a);
            vec![(1.0 - weight, first), (weight, *second)]
        }
        (Some((_, only)), None) | (None, Some(&(_, only))) => vec![(1.0, only)],
        (None, None) => Vec::new(),
    }
}

fn blend<T>(near: &[(f32, T)], f: impl Fn(&T) -> f32) -> Option<f32> {
    (!near.is_empty()).then(|| near.iter().map(|(weight, item)| weight * f(item)).sum())
}

struct Camera {
    names: Vec<String>,
    mount: String,
    crop: f32,
}

pub struct LensDatabase {
    cameras: Vec<Camera>,
    /// Lens mounts that fit each camera mount.
    fits: Vec<(String, Vec<String>)>,
    lenses: Vec<Lens>,
}

/// Letters, digits and dots only, so spacing and capitals do not matter.
fn simple(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '+'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// The same without the maker in front.
fn spelling(maker: &str, name: &str) -> String {
    let (maker, name) = (simple(maker), simple(name));
    name.strip_prefix(&maker).unwrap_or(&name).to_owned()
}

impl LensDatabase {
    /// The measurements that come with PhotoMagic. Reading them takes a moment,
    /// so ask from a background thread.
    pub fn bundled() -> &'static Self {
        static DATABASE: OnceLock<LensDatabase> = OnceLock::new();
        DATABASE.get_or_init(|| {
            let packed = include_bytes!("../../../assets/lensfun/lensfun-db.xml.gz");
            let mut text = String::new();
            let read = flate2::read::GzDecoder::new(&packed[..]).read_to_string(&mut text);
            let mut database = Self { cameras: Vec::new(), fits: Vec::new(), lenses: Vec::new() };
            if let Err(e) = read.context("unreadable").and_then(|_| database.add(&text)) {
                eprintln!("the lens database is damaged: {e:#}");
            }
            database
        })
    }

    /// Reads one more file in Lensfun's format.
    pub fn from_file(path: &Path) -> Result<Self> {
        let mut database = Self { cameras: Vec::new(), fits: Vec::new(), lenses: Vec::new() };
        database.add(&std::fs::read_to_string(path)?)?;
        Ok(database)
    }

    fn add(&mut self, text: &str) -> Result<()> {
        let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
        let document = roxmltree::Document::parse_with_options(text, options)?;
        for node in document.root_element().children().filter(|n| n.is_element()) {
            let all = |tag: &str| -> Vec<String> {
                node.children()
                    .filter(|n| n.has_tag_name(tag))
                    .filter_map(|n| Some(n.text()?.trim().to_owned()))
                    .collect()
            };
            let one = |tag: &str| all(tag).into_iter().next().unwrap_or_default();
            let number = |tag: &str| one(tag).parse::<f32>().ok().filter(|v| *v > 0.0);
            match node.tag_name().name() {
                "mount" => self.fits.push((one("name"), all("compat"))),
                "camera" => {
                    let maker = one("maker");
                    self.cameras.push(Camera {
                        names: all("model").iter().map(|m| spelling(&maker, m)).collect(),
                        mount: one("mount"),
                        crop: number("cropfactor").unwrap_or(1.0),
                    });
                }
                "lens" => {
                    let maker = one("maker");
                    let models = all("model");
                    let ratio = one("aspect-ratio");
                    let aspect = match ratio.split_once(':') {
                        Some((a, b)) => Some((a.parse::<f32>(), b.parse::<f32>()))
                            .and_then(|(a, b)| Some(a.ok()? / b.ok()?)),
                        None => ratio.parse().ok(),
                    };
                    let mut lens = Lens {
                        spellings: models.iter().map(|m| spelling(&maker, m)).collect(),
                        name: models.into_iter().next().unwrap_or_default(),
                        maker,
                        mounts: all("mount"),
                        crop: number("cropfactor").unwrap_or(1.0),
                        aspect: aspect.filter(|a: &f32| *a > 0.0).unwrap_or(1.5),
                        bends: Vec::new(),
                        fringes: Vec::new(),
                        falloffs: Vec::new(),
                    };
                    let set = node.children().find(|n| n.has_tag_name("calibration"));
                    for entry in set.iter().flat_map(|n| n.children()).filter(|n| n.is_element()) {
                        measurement(&mut lens, entry);
                    }
                    lens.bends.sort_by(|a, b| a.0.total_cmp(&b.0));
                    lens.fringes.sort_by(|a, b| a.0.total_cmp(&b.0));
                    if lens.has_measurements() {
                        self.lenses.push(lens);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn camera(&self, make: &str, model: &str) -> Option<&Camera> {
        let wanted = spelling(make, model);
        self.cameras.iter().find(|c| c.names.contains(&wanted))
    }

    /// How much smaller this camera's sensor is than full frame.
    pub fn crop(&self, make: &str, model: &str) -> Option<f32> {
        self.camera(make, model).map(|c| c.crop)
    }

    /// Lenses that fit a camera, or all of them for an unknown camera.
    pub fn fitting(&self, make: &str, model: &str) -> impl Iterator<Item = &Lens> {
        let mount = self.camera(make, model).map(|c| c.mount.clone());
        let compatible = mount.as_ref().and_then(|m| self.fits.iter().find(|f| f.0 == *m));
        self.lenses.iter().filter(move |lens| {
            mount.as_ref().is_none_or(|mount| {
                lens.mounts
                    .iter()
                    .any(|m| m == mount || compatible.is_some_and(|f| f.1.contains(m)))
            })
        })
    }

    /// The lens a photo names, if it has been measured.
    pub fn find(&self, make: &str, model: &str, lens: &str) -> Option<&Lens> {
        let wanted = simple(lens);
        if wanted.is_empty() {
            return None;
        }
        let same = |candidate: &&Lens| {
            let short = spelling(&candidate.maker, lens);
            candidate.spellings.iter().any(|s| *s == wanted || *s == short)
        };
        // A lens can be listed once for each sensor size. Use the one tested on
        // the size nearest this camera's, but never a smaller one.
        let crop = self.crop(make, model).unwrap_or(1.0);
        let fit = |lens: &Lens| {
            let off = lens.crop - crop;
            if off > 0.05 { 100.0 + off } else { -off }
        };
        let mut lenses: Vec<&Lens> = self.fitting(make, model).filter(same).collect();
        if lenses.is_empty() {
            lenses = self.lenses.iter().filter(same).collect();
        }
        lenses.into_iter().min_by(|a, b| fit(a).total_cmp(&fit(b)))
    }

    /// A lens chosen by hand.
    pub fn named(&self, name: &str) -> Option<&Lens> {
        self.lenses.iter().find(|l| l.name == name)
    }
}

fn measurement(lens: &mut Lens, entry: roxmltree::Node) {
    let given = |name: &str| entry.attribute(name)?.trim().parse::<f32>().ok();
    let value = |name: &str| given(name).unwrap_or(0.0);
    let focal = value("focal");
    match (entry.tag_name().name(), entry.attribute("model").unwrap_or_default()) {
        ("distortion", "ptlens") => {
            lens.bends.push((focal, Bend::Ptlens([value("a"), value("b"), value("c")])));
        }
        ("distortion", "poly3") => lens.bends.push((focal, Bend::Poly3(value("k1")))),
        ("distortion", "poly5") => {
            lens.bends.push((focal, Bend::Poly5([value("k1"), value("k2")])));
        }
        ("tca", "linear") => {
            let scale = |name| [given(name).unwrap_or(1.0), 0.0, 0.0];
            lens.fringes.push((focal, Fringe { red: scale("kr"), blue: scale("kb") }));
        }
        ("tca", "poly3") => {
            let terms = |v, c, b| [given(v).unwrap_or(1.0), value(c), value(b)];
            let fringe = Fringe { red: terms("vr", "cr", "br"), blue: terms("vb", "cb", "bb") };
            lens.fringes.push((focal, fringe));
        }
        ("vignetting", "pa") => lens.falloffs.push(Falloff {
            focal,
            aperture: value("aperture").max(0.5),
            distance: value("distance"),
            k: [value("k1"), value("k2"), value("k3")],
        }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAMERA: (&str, &str) = ("Canon", "EOS M50 Mark II");

    #[test]
    fn the_lenses_named_in_real_photos_are_found() {
        let database = LensDatabase::bundled();
        assert_eq!(database.crop(CAMERA.0, CAMERA.1), Some(1.613));
        for (written, name) in [
            ("EF-M55-200mm f/4.5-6.3 IS STM", "Canon EF-M 55-200mm f/4.5-6.3 IS STM"),
            ("EF-M15-45mm f/3.5-6.3 IS STM", "Canon EF-M 15-45mm f/3.5-6.3 IS STM"),
        ] {
            let lens = database.find(CAMERA.0, CAMERA.1, written);
            assert_eq!(lens.map(|l| l.name.as_str()), Some(name));
        }
        assert!(database.find(CAMERA.0, CAMERA.1, "").is_none());
        assert!(database.find(CAMERA.0, CAMERA.1, "Handmade pinhole").is_none());
        assert!(database.fitting(CAMERA.0, CAMERA.1).count() > 100);
    }

    #[test]
    fn a_wide_zoom_is_corrected_the_right_way() {
        let database = LensDatabase::bundled();
        let lens = database.find(CAMERA.0, CAMERA.1, "EF-M15-45mm f/3.5-6.3 IS STM").unwrap();
        let shot = |focal, aperture| Shot { focal, aperture: Some(aperture), crop: 1.613 };
        // The published formula at half the short side has to give exactly 1.
        let short = 1.0 / (1.0f32 + 2.25).sqrt();
        let wide = lens.curve(shot(15.0, 3.5));
        assert!((wide.at(short)[1] - 1.0).abs() < 1e-3, "{:?}", wide.at(short));
        // Straight lines bow outwards at 15 mm, so the corners come from closer
        // in than half way up the frame would suggest.
        assert!(wide.at(1.0)[1] < wide.at(0.5)[1], "{:?}", wide.at(1.0));
        // Corners are darker than the centre, and less so when stopped down.
        let (open, closed) = (wide.at(1.0)[3], lens.curve(shot(15.0, 11.0)).at(1.0)[3]);
        assert!(open > 1.2 && closed < open && closed >= 1.0, "{open} {closed}");
        assert!((wide.at(0.0)[3] - 1.0).abs() < 1e-6);
        // Fringes are small, and in opposite directions for red and blue.
        let [red, green, blue, _] = wide.at(1.0);
        assert!((red / green - 1.0).abs() < 2e-3 && (blue / green - 1.0).abs() < 2e-3);
        assert!(red != green && blue != green);
        // Between two measured focal lengths the result is between them too.
        let at = |focal| lens.curve(shot(focal, 8.0)).at(1.0)[1];
        let (a, b, middle) = (at(15.0), at(18.0), at(16.5));
        assert!(middle > a.min(b) && middle < a.max(b));
    }

    #[test]
    fn the_whole_database_gives_sensible_curves() {
        let database = LensDatabase::bundled();
        assert!(database.lenses.len() > 1000);
        for lens in &database.lenses {
            for (focal, _) in &lens.bends {
                let shot = Shot { focal: *focal, aperture: None, crop: lens.crop };
                let curve = lens.curve(shot);
                assert!(curve.0.iter().flatten().all(|v| v.is_finite()), "{}", lens.name);
            }
        }
    }
}
