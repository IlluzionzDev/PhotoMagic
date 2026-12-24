//! The details about a photo that go inside its file: as EXIF, which is a TIFF
//! file with lists of tags, and as XMP, which is text.

use pm_raw::{Entry, PhotoInfo, directory};

use crate::Metadata;

/// What someone has written about a photo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub title: String,
    pub caption: String,
    pub creator: String,
    pub copyright: String,
    pub rating: u8,
    /// Each with what it belongs to first, such as `["Places", "Wellington"]`.
    pub keywords: Vec<Vec<String>>,
}

impl About {
    /// What may be passed on. `None` if that is nothing at all.
    pub fn allowed(&self, options: &crate::ExportOptions) -> Option<Self> {
        let mut about = self.clone();
        if options.without_people {
            about.keywords.retain(|path| !is_person(path));
        }
        match options.details {
            Metadata::All => Some(about),
            Metadata::CopyrightOnly => {
                let Self { creator, copyright, .. } = about;
                Some(Self { creator, copyright, ..Default::default() })
            }
            Metadata::Nothing => None,
        }
    }
}

/// What may be told about a photo, after leaving out what should stay private.
pub(crate) struct Details<'a> {
    pub info: Option<&'a PhotoInfo>,
    pub about: Option<About>,
    pub size: (u32, u32),
    pub resolution: u32,
    pub is_srgb: bool,
    pub with_place: bool,
}

impl<'a> Details<'a> {
    pub fn new(info: &'a PhotoInfo, about: &About, options: &crate::ExportOptions) -> Self {
        let mut about = about.clone();
        let from_camera = |own: &mut String, camera: &Option<String>| {
            if own.is_empty() {
                *own = camera.clone().unwrap_or_default();
            }
        };
        from_camera(&mut about.creator, &info.capture.artist);
        from_camera(&mut about.copyright, &info.capture.copyright);
        let info = (options.details == Metadata::All).then_some(info);
        let about = about.allowed(options);
        Self {
            info,
            about,
            size: (0, 0),
            resolution: options.resolution.clamp(1, 9999),
            is_srgb: true,
            with_place: !options.without_place,
        }
    }
}

/// Lightroom and others keep names under a keyword like this.
fn is_person(path: &[String]) -> bool {
    let first = path.first().map(|p| p.to_lowercase()).unwrap_or_default();
    path.len() > 1 && ["people", "person", "persons", "faces", "names"].contains(&first.as_str())
}

/// EXIF allows only ASCII, but every reader copes with UTF-8.
fn text(tag: u16, text: &str) -> Option<(u16, Entry)> {
    let text: String = text.trim().chars().filter(|c| *c != '\0').collect();
    (!text.is_empty()).then_some((tag, Entry::Text(text)))
}

/// The general list of tags, without where the other lists are.
pub(crate) fn general(details: &Details<'_>) -> Vec<(u16, Entry)> {
    let capture = details.info.map(|i| &i.capture);
    let about = details.about.as_ref();
    let entries = [
        about.and_then(|a| text(0x010E, &a.caption)),
        capture.and_then(|c| text(0x010F, &c.make)),
        capture.and_then(|c| text(0x0110, &c.model)),
        // The picture is already upright.
        Some((0x0112, Entry::Short(vec![1]))),
        Some((0x011A, Entry::Ratio(vec![(details.resolution, 1)]))),
        Some((0x011B, Entry::Ratio(vec![(details.resolution, 1)]))),
        Some((0x0128, Entry::Short(vec![2]))),
        details.info.and_then(|_| text(0x0131, "PhotoMagic")),
        // Simple viewers sort by this one.
        capture.and_then(|c| text(0x0132, c.taken.as_deref()?)),
        about.and_then(|a| text(0x013B, &a.creator)),
        about.and_then(|a| text(0x8298, &a.copyright)),
    ];
    entries.into_iter().flatten().collect()
}

pub(crate) fn camera(details: &Details<'_>) -> Vec<(u16, Entry)> {
    let Some(info) = details.info else { return Vec::new() };
    let capture = &info.capture;
    let ratio = |tag, v: Option<(u32, u32)>| Some((tag, Entry::Ratio(vec![v?])));
    let optional = |tag, v: &Option<String>| text(tag, v.as_deref().unwrap_or_default());
    let entries = [
        ratio(0x829A, capture.exposure_time),
        ratio(0x829D, capture.aperture),
        info.iso.map(|v| (0x8827, Entry::Short(vec![v.min(65535) as u16]))),
        Some((0x9000, Entry::Raw(b"0232".to_vec()))),
        optional(0x9003, &capture.taken),
        optional(0x9004, &capture.taken),
        optional(0x9011, &capture.utc_offset),
        capture.exposure_bias.map(|v| (0x9204, Entry::SignedRatio(vec![v]))),
        ratio(0x920A, capture.focal_length),
        Some((0xA001, Entry::Short(vec![if details.is_srgb { 1 } else { 0xFFFF }]))),
        Some((0xA002, Entry::Long(vec![details.size.0]))),
        Some((0xA003, Entry::Long(vec![details.size.1]))),
        text(0xA434, &info.lens),
    ];
    entries.into_iter().flatten().collect()
}

pub(crate) fn place(details: &Details<'_>) -> Vec<(u16, Entry)> {
    let place = details.info.filter(|_| details.with_place).and_then(|i| i.place);
    let Some(place) = place else { return Vec::new() };
    let degrees = |v: f64| {
        let v = v.abs();
        let minutes = v.fract() * 60.0;
        let seconds = (minutes.fract() * 60.0 * 1000.0).round() as u32;
        Entry::Ratio(vec![(v as u32, 1), (minutes as u32, 1), (seconds, 1000)])
    };
    let side = |v: f64, sides: [&str; 2]| Entry::Text(sides[usize::from(v < 0.0)].into());
    let mut entries = vec![
        (0x0000, Entry::Bytes(vec![2, 3, 0, 0])),
        (0x0001, side(place.latitude, ["N", "S"])),
        (0x0002, degrees(place.latitude)),
        (0x0003, side(place.longitude, ["E", "W"])),
        (0x0004, degrees(place.longitude)),
    ];
    if let Some(height) = place.altitude {
        entries.push((0x0005, Entry::Bytes(vec![u8::from(height < 0.0)])));
        entries.push((0x0006, Entry::Ratio(vec![((height.abs() * 100.0) as u32, 100)])));
    }
    entries
}

/// All lists of tags as a small file of their own. `None` if there is nothing to
/// tell.
pub(crate) fn exif(details: &Details<'_>) -> Option<Vec<u8>> {
    details.about.as_ref()?;
    let (camera, place) = (camera(details), place(details));
    // Written twice, the second time knowing where everything is.
    let mut starts = [0u32; 2];
    let mut out = Vec::new();
    for _ in 0..2 {
        let mut tags = general(details);
        for ((tag, list), start) in [(0x8769, &camera), (0x8825, &place)].iter().zip(starts) {
            if !list.is_empty() {
                tags.push((*tag, Entry::Long(vec![start])));
            }
        }
        tags.sort_by_key(|t| t.0);
        out = b"II\x2A\0\x08\0\0\0".to_vec();
        directory(&mut out, &tags);
        for (list, start) in [&camera, &place].into_iter().zip(&mut starts) {
            if !list.is_empty() {
                out.resize(out.len().next_multiple_of(2), 0);
                *start = out.len() as u32;
                directory(&mut out, list);
            }
        }
    }
    Some(out)
}

fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// Words and keywords as XMP. `extra` goes in as attributes and spaces, for what
/// formats have to say about themselves.
pub(crate) fn xmp(details: &Details<'_>) -> Option<String> {
    let about = details.about.as_ref()?;
    if *about == About::default() {
        return None;
    }
    let mut body = String::new();
    let list = |name: &str, kind: &str, items: &[String]| {
        if items.is_empty() {
            return String::new();
        }
        let language = if kind == "Alt" { " xml:lang=\"x-default\"" } else { "" };
        let items: String =
            items.iter().map(|i| format!("<rdf:li{language}>{}</rdf:li>", escaped(i))).collect();
        format!("<{name}><rdf:{kind}>{items}</rdf:{kind}></{name}>\n")
    };
    let one = |text: &String| if text.trim().is_empty() { vec![] } else { vec![text.clone()] };
    body += &list("dc:title", "Alt", &one(&about.title));
    body += &list("dc:description", "Alt", &one(&about.caption));
    body += &list("dc:creator", "Seq", &one(&about.creator));
    body += &list("dc:rights", "Alt", &one(&about.copyright));
    let last: Vec<String> = about.keywords.iter().filter_map(|p| p.last().cloned()).collect();
    body += &list("dc:subject", "Bag", &last);
    let paths: Vec<String> =
        about.keywords.iter().filter(|p| p.len() > 1).map(|p| p.join("|")).collect();
    body += &list("lr:hierarchicalSubject", "Bag", &paths);
    let rating = match about.rating {
        0 => String::new(),
        stars => format!(" xmp:Rating=\"{}\"", stars.min(5)),
    };
    let tool = if details.info.is_some() { " xmp:CreatorTool=\"PhotoMagic\"" } else { "" };
    Some(packet(
        &format!(
            "xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
             xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
             xmlns:lr=\"http://ns.adobe.com/lightroom/1.0/\"{rating}{tool}"
        ),
        &body,
    ))
}

/// A whole piece of XMP from its attributes and elements.
pub(crate) fn packet(attributes: &str, body: &str) -> String {
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
         <rdf:Description rdf:about=\"\" {attributes}>\n\
         {body}</rdf:Description>\n</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>"
    )
}
