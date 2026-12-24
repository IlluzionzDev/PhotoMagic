//! Notes about a photo in a sidecar file, in the form that Adobe's apps,
//! darktable and others share. Only what is ours is ever replaced: the rest of
//! an existing file stays as it was, byte for byte.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use roxmltree::{Document, Node};

use crate::edit::EditRecord;
use crate::library::{Flag, Label, Words};
use crate::{Edit, is_finished};

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const LR: &str = "http://ns.adobe.com/lightroom/1.0/";
const DM: &str = "http://ns.adobe.com/xmp/1.0/DynamicMedia/";
const DARKTABLE: &str = "http://darktable.sf.net/";
const OURS: &str = "urn:photomagic:1.0/";

/// The properties we write, and therefore replace.
const MANAGED: [(&str, &str); 11] = [
    (XMP, "Rating"),
    (XMP, "Label"),
    (DM, "pick"),
    (DC, "title"),
    (DC, "description"),
    (DC, "creator"),
    (DC, "rights"),
    (DC, "subject"),
    (LR, "hierarchicalSubject"),
    (OURS, "Process"),
    (OURS, "Edit"),
];

/// What a sidecar says about a photo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notes {
    pub rating: Option<u8>,
    pub flag: Flag,
    pub label: Label,
    pub words: Words,
    /// Each with what it belongs to first, such as `["Places", "Wellington"]`.
    pub keywords: Vec<Vec<String>>,
    /// An edit made in PhotoMagic.
    pub edit: Option<Box<Edit>>,
}

/// Where a photo's sidecar goes, as Adobe's apps name it. A finished picture is
/// often named like the RAW file next to it, so its sidecar has the whole name.
pub fn sidecar_of(photo: &Path) -> PathBuf {
    if is_finished(photo) { with_whole_name(photo) } else { photo.with_extension("xmp") }
}

/// The way darktable names them: IMG_0001.CR3.xmp.
fn with_whole_name(photo: &Path) -> PathBuf {
    let mut whole = photo.as_os_str().to_owned();
    whole.push(".xmp");
    whole.into()
}

/// The sidecars a photo has. Ours comes last, as it is the one that counts.
pub fn sidecars(photo: &Path) -> Vec<PathBuf> {
    let mut names = vec![with_whole_name(photo), sidecar_of(photo)];
    names.dedup();
    names.retain(|p| p.is_file());
    names
}

/// A property's values, wherever XMP allows them to be.
fn values(document: &Document<'_>, space: &str, name: &str) -> Vec<String> {
    let mut values = Vec::new();
    for about in document.descendants().filter(|n| n.has_tag_name((RDF, "Description"))) {
        if let Some(value) = about.attribute((space, name)) {
            values.push(value.trim().to_owned());
        }
        for element in about.children().filter(|n| n.has_tag_name((space, name))) {
            let items: Vec<Node<'_, '_>> =
                element.descendants().filter(|n| n.has_tag_name((RDF, "li"))).collect();
            let found = if items.is_empty() { vec![element] } else { items };
            values.extend(found.iter().filter_map(|n| Some(n.text()?.trim().to_owned())));
        }
    }
    values.retain(|v| !v.is_empty());
    values
}

impl Notes {
    pub fn read(text: &str) -> Result<Self> {
        let document = Document::parse(text).context("the sidecar is not valid XML")?;
        let all = |space, name| values(&document, space, name);
        let first = |space, name| all(space, name).into_iter().next();
        let boxed = |value: Option<String>| value.unwrap_or_default().into_boxed_str();

        // Some apps mark a rejected photo with a rating below zero.
        let stars: Option<i32> =
            first(XMP, "Rating").and_then(|v| v.parse::<f32>().ok()).map(|v| v as i32);
        let flag = match first(DM, "pick").as_deref() {
            Some("1") => Flag::Picked,
            Some("-1") => Flag::Rejected,
            _ if stars.is_some_and(|s| s < 0) => Flag::Rejected,
            _ => Flag::None,
        };
        let colour = first(DARKTABLE, "colorlabels").and_then(|v| v.parse::<usize>().ok());
        let label = first(XMP, "Label")
            .and_then(|name| Label::named(&name))
            .or_else(|| Label::ALL.get(colour? + 1).copied());

        let paths = all(LR, "hierarchicalSubject").into_iter();
        let split = |p: String| -> Vec<String> {
            p.split('|').map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect()
        };
        let paths = paths.map(split).filter(|p| !p.is_empty());
        // darktable notes things for itself this way, such as which photos it has
        // exported. It then lists the parts as plain keywords too.
        let (own, mut keywords): (Vec<_>, Vec<_>) = paths.partition(|p| p[0] == "darktable");
        for word in all(DC, "subject") {
            let is_own = word == "darktable" || own.iter().flatten().any(|k| *k == word);
            if !is_own && !keywords.iter().flatten().any(|k| *k == word) {
                keywords.push(vec![word]);
            }
        }
        let edit = first(OURS, "Process").zip(first(OURS, "Edit")).and_then(|(process, text)| {
            let mut record: EditRecord = serde_json::from_str(&text).ok()?;
            record.process = process.parse().ok()?;
            Some(Box::new(record.edit().ok()?))
        });
        Ok(Self {
            rating: stars.map(|s| s.clamp(0, 5) as u8),
            flag,
            label: label.unwrap_or_default(),
            words: Words {
                title: boxed(first(DC, "title")),
                caption: boxed(first(DC, "description")),
                creator: boxed(first(DC, "creator")),
                copyright: boxed(first(DC, "rights")),
                copy_name: "".into(),
            },
            keywords,
            edit,
        })
    }

    /// Adds what another sidecar says. It wins where both say something.
    pub fn merge(self, other: Self) -> Self {
        let pick = |a: Box<str>, b: Box<str>| if b.is_empty() { a } else { b };
        let mut keywords = self.keywords;
        for path in other.keywords {
            if !keywords.contains(&path) {
                keywords.push(path);
            }
        }
        Self {
            rating: other.rating.or(self.rating),
            flag: if other.flag == Flag::None { self.flag } else { other.flag },
            label: if other.label == Label::None { self.label } else { other.label },
            words: Words {
                title: pick(self.words.title, other.words.title),
                caption: pick(self.words.caption, other.words.caption),
                creator: pick(self.words.creator, other.words.creator),
                copyright: pick(self.words.copyright, other.words.copyright),
                copy_name: "".into(),
            },
            keywords,
            edit: other.edit.or(self.edit),
        }
    }

    /// Everything the sidecars next to a photo say, and the texts themselves.
    /// Damaged ones are skipped.
    pub fn beside(photo: &Path) -> (Self, Vec<String>) {
        let texts: Vec<String> =
            sidecars(photo).iter().filter_map(|p| std::fs::read_to_string(p).ok()).collect();
        let notes = texts.iter().filter_map(|t| Self::read(t).ok());
        (notes.fold(Self::default(), Self::merge), texts)
    }

    /// Puts these notes into a sidecar's text, or into a new one.
    pub fn write_into(&self, existing: Option<&str>) -> Result<String> {
        let ours = self.description()?;
        let Some(text) = existing.filter(|t| !t.trim().is_empty()) else {
            return Ok(format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"PhotoMagic\">\n \
                 <rdf:RDF xmlns:rdf=\"{RDF}\">\n{ours} </rdf:RDF>\n</x:xmpmeta>\n"
            ));
        };
        let document = Document::parse(text).context("the existing sidecar is damaged")?;
        let Some(rdf) = document.descendants().find(|n| n.has_tag_name((RDF, "RDF"))) else {
            bail!("the existing sidecar holds something else");
        };
        let mut gone: Vec<std::ops::Range<usize>> = Vec::new();
        for about in rdf.children().filter(|n| n.has_tag_name((RDF, "Description"))) {
            let is_ours = |space: Option<&str>, name: &str| {
                MANAGED.iter().any(|(s, n)| Some(*s) == space && *n == name)
            };
            let attributes = about.attributes().filter(|a| is_ours(a.namespace(), a.name()));
            gone.extend(attributes.map(|a| a.range()));
            let elements = about.children().filter(|n| {
                n.is_element() && is_ours(n.tag_name().namespace(), n.tag_name().name())
            });
            gone.extend(elements.map(|n| n.range()));
            // The block we added last time would be left empty.
            let left = about.children().filter(Node::is_element).count();
            if about.attribute((OURS, "Process")).is_some() && left == about_ours(&about) {
                let block = about.range();
                gone.retain(|r| !block.contains(&r.start));
                let line_end = usize::from(text[block.end..].starts_with('\n'));
                gone.push(block.start..block.end + line_end);
            }
        }
        // Where the closing tag starts, or the whole of an empty `<rdf:RDF/>`.
        let range = rdf.range();
        let source = &text[range.clone()];
        let Some(end) = source.rfind("</").filter(|_| !source.ends_with("/>")) else {
            bail!("the existing sidecar is empty");
        };
        let end = range.start + end;
        gone.sort_by_key(|r| r.start);
        let mut out = String::with_capacity(text.len() + ours.len());
        let mut at = 0;
        for range in gone {
            out.push_str(text[at..range.start].trim_end_matches([' ', '\t']));
            at = range.end;
        }
        out.push_str(text[at..end].trim_end_matches([' ', '\t']));
        out.push_str(&ours);
        out.push(' ');
        out.push_str(&text[end..]);
        // Better no change at all than a file nothing can read.
        Document::parse(&out).context("the sidecar could not be updated")?;
        Ok(out)
    }

    /// Our own block, with everything we write in it.
    fn description(&self) -> Result<String> {
        let mut out = format!(
            "  <rdf:Description rdf:about=\"\"\n    xmlns:xmp=\"{XMP}\"\n    xmlns:dc=\"{DC}\"\n    \
             xmlns:lr=\"{LR}\"\n    xmlns:xmpDM=\"{DM}\"\n    xmlns:photomagic=\"{OURS}\"\n"
        );
        let record = self.edit.as_ref().map(|e| EditRecord::new(e));
        // Always written, as it is how our own block is recognised.
        let process = record.as_ref().map_or(0, |r| r.process);
        out += &format!("    photomagic:Process=\"{process}\"");
        out += &format!("\n    xmp:Rating=\"{}\"", self.rating.unwrap_or(0));
        if self.label != Label::None {
            out += &format!("\n    xmp:Label=\"{}\"", self.label.name());
        }
        let pick = match self.flag {
            Flag::Picked => 1,
            Flag::None => 0,
            Flag::Rejected => -1,
        };
        out += &format!("\n    xmpDM:pick=\"{pick}\">\n");
        let mut list = |name: &str, kind: &str, items: &[String]| {
            if !items.is_empty() {
                let language = if kind == "Alt" { " xml:lang=\"x-default\"" } else { "" };
                out += &format!("   <{name}>\n    <rdf:{kind}>\n");
                for item in items {
                    out += &format!("     <rdf:li{language}>{}</rdf:li>\n", escaped(item));
                }
                out += &format!("    </rdf:{kind}>\n   </{name}>\n");
            }
        };
        let one = |text: &str| match text.trim() {
            "" => Vec::new(),
            text => vec![text.to_owned()],
        };
        list("dc:title", "Alt", &one(&self.words.title));
        list("dc:description", "Alt", &one(&self.words.caption));
        list("dc:creator", "Seq", &one(&self.words.creator));
        list("dc:rights", "Alt", &one(&self.words.copyright));
        let mut flat: Vec<String> = self.keywords.iter().flatten().cloned().collect();
        flat.sort();
        flat.dedup();
        list("dc:subject", "Bag", &flat);
        let paths: Vec<String> = self.keywords.iter().map(|p| p.join("|")).collect();
        list("lr:hierarchicalSubject", "Bag", &paths);
        if let Some(record) = record {
            let text = escaped(&serde_json::to_string(&record)?);
            out += &format!("   <photomagic:Edit>{text}</photomagic:Edit>\n");
        }
        out += "  </rdf:Description>\n";
        Ok(out)
    }
}

/// How many of a block's elements are ours.
fn about_ours(about: &Node<'_, '_>) -> usize {
    let ours = |n: &Node<'_, '_>| {
        let tag = n.tag_name();
        MANAGED.iter().any(|(s, name)| tag.namespace() == Some(s) && tag.name() == *name)
    };
    about.children().filter(ours).count()
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_edit::Settings;

    fn notes() -> Notes {
        Notes {
            rating: Some(4),
            flag: Flag::Picked,
            label: Label::Green,
            words: Words {
                title: "Kererū & friends".into(),
                caption: "On the \"old\" fence <again>".into(),
                creator: "A photographer".into(),
                copyright: "© 2026".into(),
                copy_name: "".into(),
            },
            keywords: vec![
                vec!["Animals".into(), "Birds".into()],
                vec!["Animals".into()],
                vec!["Fence".into()],
            ],
            edit: Some(Box::new(Edit {
                settings: Settings { exposure: 0.7, ..Default::default() },
                snapshots: Vec::new(),
            })),
        }
    }

    #[test]
    fn notes_survive_a_round_trip() {
        let text = notes().write_into(None).unwrap();
        assert_eq!(Notes::read(&text).unwrap(), notes());
        // Writing again changes nothing, and does not pile up.
        assert_eq!(notes().write_into(Some(&text)).unwrap(), text);
        let empty = Notes { rating: Some(0), ..Default::default() };
        let cleared = empty.write_into(Some(&text)).unwrap();
        assert_eq!(Notes::read(&cleared).unwrap(), empty);
        assert_eq!(cleared.matches("rdf:Description ").count(), 1);
    }

    const DARKTABLE_FILE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="XMP Core 4.4.0-Exiv2">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:darktable="http://darktable.sf.net/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
   xmp:Rating="-1"
   darktable:xmp_version="5">
   <darktable:colorlabels><rdf:Seq><rdf:li>3</rdf:li></rdf:Seq></darktable:colorlabels>
   <darktable:history><rdf:Seq><rdf:li darktable:params="08&#10;00"/></rdf:Seq></darktable:history>
   <dc:subject><rdf:Bag><rdf:li>darktable</rdf:li><rdf:li>exported</rdf:li><rdf:li>beach</rdf:li></rdf:Bag></dc:subject>
   <lr:hierarchicalSubject><rdf:Bag><rdf:li>darktable|exported|jpeg</rdf:li></rdf:Bag></lr:hierarchicalSubject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#;

    #[test]
    fn other_apps_files_are_understood() {
        let read = Notes::read(DARKTABLE_FILE).unwrap();
        assert_eq!((read.rating, read.flag, read.label), (Some(0), Flag::Rejected, Label::Blue));
        assert_eq!(read.keywords, [["beach"]]);
    }

    #[test]
    fn a_picture_does_not_share_the_sidecar_of_the_photo_it_was_made_from() {
        assert_eq!(sidecar_of(Path::new("a/1.CR3")), Path::new("a/1.xmp"));
        assert_eq!(sidecar_of(Path::new("a/1.tif")), Path::new("a/1.tif.xmp"));
    }

    #[test]
    fn what_others_wrote_is_left_alone() {
        let text = notes().write_into(Some(DARKTABLE_FILE)).unwrap();
        for kept in [
            "darktable:xmp_version=\"5\"",
            "<darktable:history><rdf:Seq><rdf:li darktable:params=\"08&#10;00\"/></rdf:Seq>",
            "x:xmptk=\"XMP Core 4.4.0-Exiv2\"",
        ] {
            assert!(text.contains(kept), "lost {kept}");
        }
        // Their label is still there, but ours is what counts.
        assert_eq!(Notes::read(&text).unwrap(), notes());
        assert!(!text.contains("beach"));
        assert_eq!(notes().write_into(Some(&text)).unwrap(), text);
    }

    #[test]
    fn a_damaged_sidecar_is_not_overwritten() {
        for text in ["<x:xmpmeta", "not xml", "<html/>", &DARKTABLE_FILE[..400]] {
            assert!(notes().write_into(Some(text)).is_err(), "{text}");
        }
        assert!(notes().write_into(Some("  \n")).is_ok());
    }

    #[test]
    fn our_own_sidecar_wins_over_another_apps() {
        let theirs = Notes::read(DARKTABLE_FILE).unwrap();
        let merged = theirs.merge(Notes { rating: Some(3), ..Default::default() });
        assert_eq!((merged.rating, merged.label), (Some(3), Label::Blue));
        assert_eq!(merged.keywords, [["beach"]]);
    }
}
