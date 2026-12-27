//! Lists everything that others made and that ends up in the app, with the licences
//! that have to come along. Stops if one of them does not fit PhotoMagic.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use crate::{VERSION, output, root};

/// The ONNX Runtime whose notices are in `packaging/licences`.
const RUNTIME: &str = "1.31.0";

/// Licences that only ask to be mentioned.
const FINE: [&str; 17] = [
    "MIT",
    "MIT-0",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "0BSD",
    "BSL-1.0",
    "CC0-1.0",
    "Unlicense",
    "Unicode-3.0",
    "CDLA-Permissive-2.0",
    "bzip2-1.0.6",
    // Slint asks for its name in the About window, which is there.
    "LicenseRef-Slint-Royalty-free-2.0",
    // Changed files would have to be shared. None are changed.
    "MPL-2.0",
];

/// Whoever gets the app must be able to change this part of it. They can, as
/// everything needed to build PhotoMagic is public.
const SHARED: [(&str, &str); 1] = [("rawler", "LGPL-2.1")];

/// What cargo knows about PhotoMagic and all it is made of, on this system.
pub fn metadata() -> Result<Value> {
    let version = String::from_utf8(output(Command::new("rustc").arg("-vV"))?)?;
    metadata_for(version.lines().find_map(|l| l.strip_prefix("host: ")).context("no host")?)
}

fn metadata_for(system: &str) -> Result<Value> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.args(["metadata", "--format-version", "1", "--locked", "--filter-platform", system]);
    Ok(serde_json::from_slice(&output(command.current_dir(root()))?)?)
}

/// Whether the licences here are the ones of the ONNX Runtime in the app.
pub fn check_runtime(app: &[u8]) -> Result<()> {
    let mark = format!("git-branch=rel-{RUNTIME},");
    let same = app.windows(mark.len()).any(|w| w == mark.as_bytes());
    ensure!(same, "ONNX Runtime is not {RUNTIME} any more: update its files in packaging/licences");
    Ok(())
}

/// Whether one of the ways to use something is fine. Understands `OR`, its older
/// form `/`, `AND` and brackets.
fn allows(expression: &str, name: &str) -> bool {
    let spaced = expression.replace('/', " OR ").replace('(', " ( ").replace(')', " ) ");
    let joined = spaced.replace(" WITH ", "~");
    let words: Vec<&str> = joined.split_whitespace().collect();
    let mut at = 0;
    let fits = any(&words, &mut at, name);
    fits && at == words.len()
}

fn any(words: &[&str], at: &mut usize, name: &str) -> bool {
    let mut fits = all(words, at, name);
    while words.get(*at) == Some(&"OR") {
        *at += 1;
        fits |= all(words, at, name);
    }
    fits
}

fn all(words: &[&str], at: &mut usize, name: &str) -> bool {
    let mut fits = one(words, at, name);
    while words.get(*at) == Some(&"AND") {
        *at += 1;
        fits &= one(words, at, name);
    }
    fits
}

fn one(words: &[&str], at: &mut usize, name: &str) -> bool {
    let word = words.get(*at).copied().unwrap_or_default();
    *at += 1;
    if word == "(" {
        let fits = any(words, at, name);
        *at += 1;
        return fits;
    }
    let licence = word.replace('~', " WITH ");
    FINE.contains(&licence.as_str()) || SHARED.contains(&(name, &licence))
}

/// The packages that end up in the app: not what only helps to build it.
fn used(metadata: &Value) -> Result<Vec<&Value>> {
    let list = |value: &'static str| metadata[value].as_array().context("cargo lists packages");
    let packages: HashMap<&str, &Value> =
        list("packages")?.iter().filter_map(|p| Some((p["id"].as_str()?, p))).collect();
    let nodes = metadata["resolve"]["nodes"].as_array().context("cargo lists dependencies")?;
    let nodes: HashMap<&str, &Value> =
        nodes.iter().filter_map(|n| Some((n["id"].as_str()?, n))).collect();
    let only_builds = |id: &str| {
        let targets = packages[id]["targets"].as_array();
        targets.is_some_and(|t| t.iter().any(|t| t["kind"][0] == "proc-macro"))
    };
    let start = packages.iter().find(|(_, p)| p["name"] == "pm-app").context("there is no app")?;
    let (mut found, mut left) = (BTreeSet::new(), vec![*start.0]);
    while let Some(id) = left.pop() {
        if only_builds(id) || !found.insert(id) {
            continue;
        }
        for dependency in nodes[id]["deps"].as_array().into_iter().flatten() {
            let kinds = dependency["dep_kinds"].as_array();
            if kinds.is_some_and(|k| k.iter().any(|k| k["kind"].is_null())) {
                left.extend(dependency["pkg"].as_str());
            }
        }
    }
    let mut found: Vec<&Value> = found.into_iter().map(|id| packages[id]).collect();
    // Its own parts have no source, as they are not from anywhere else.
    found.retain(|p| !p["source"].is_null());
    found.sort_by_key(|p| (p["name"].as_str(), p["version"].as_str()));
    Ok(found)
}

/// The licence texts that come with a package.
fn texts(folder: &Path, licence: &str) -> Result<Vec<String>> {
    let mut files = Vec::new();
    let named = |name: &str| {
        let name = name.to_lowercase();
        let starts = ["licen", "copying", "notice", "unlicense", "copyright"];
        starts.iter().any(|s| name.starts_with(s))
    };
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !named(&name) {
            continue;
        }
        if entry.path().is_dir() {
            for file in std::fs::read_dir(entry.path())? {
                files.push(file?.path());
            }
        } else {
            files.push(entry.path());
        }
    }
    files.sort();
    // With a choice, one is enough. Slint's other two are not the one we use.
    let choice = !licence.contains(" AND ");
    for wanted in ["royalty-free", "mit"] {
        let is = |p: &&std::path::PathBuf| {
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            name.contains(wanted)
        };
        if choice && let Some(file) = files.iter().find(is) {
            files = vec![file.clone()];
        }
    }
    let read = |p| Ok(String::from_utf8_lossy(&std::fs::read(p)?).replace('\r', "").trim().into());
    files.iter().map(read).collect()
}

/// For the few that name a licence but bring no text.
fn usual_text(licence: &str, holder: &str) -> Result<String> {
    let year_and_name = format!("Copyright (c) {holder}");
    let parts: Vec<&str> = licence.split([' ', '/', '(', ')']).collect();
    if parts.contains(&"MIT") {
        let ours = std::fs::read_to_string(root().join("LICENSE"))?;
        let start = ours.find("Permission is hereby").context("our own licence is the MIT one")?;
        return Ok(format!("MIT License\n\n{year_and_name}\n\n{}", ours[start..].trim()));
    }
    if parts.contains(&"BSD-3-Clause") {
        return Ok(format!("{year_and_name}\n\n{}", include_str!("bsd-3-clause.txt").trim()));
    }
    if parts.contains(&"BSL-1.0") {
        return Ok(format!("{year_and_name}\n\n{}", include_str!("bsl-1.0.txt").trim()));
    }
    if parts.contains(&"Apache-2.0") {
        let link = "https://www.apache.org/licenses/LICENSE-2.0";
        return Ok(format!(
            "{year_and_name}\n\nLicensed under the Apache License, Version 2.0, \
                           whose whole text is further down in this list and at {link}"
        ));
    }
    bail!("there is no text for the licence {licence}")
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The whole list, as a web page.
pub fn page(metadata: &Value) -> Result<String> {
    // Many share the very same text, so each is only printed once.
    let mut by_text: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for package in used(metadata)? {
        let text = |key: &str| package[key].as_str().unwrap_or_default();
        let (name, version, licence) = (text("name"), text("version"), text("license"));
        ensure!(allows(licence, name), "{name} {version} has a licence to look at: “{licence}”");
        let folder = Path::new(text("manifest_path")).parent().context("it has a folder")?;
        let mut found = texts(folder, licence)?;
        if found.is_empty() {
            let authors = package["authors"].as_array().into_iter().flatten();
            // Without their e-mail addresses.
            let authors = authors.filter_map(|a| a.as_str()?.split(" <").next());
            let authors: Vec<&str> = authors.collect();
            let holder = if authors.is_empty() {
                format!("the authors of {name}")
            } else {
                authors.join(", ")
            };
            found.push(usual_text(licence, &holder).context(name.to_owned())?);
        }
        for found in found {
            let same: String = found.split_whitespace().collect::<Vec<_>>().join(" ");
            let entry = by_text.entry(same).or_insert_with(|| (found, Vec::new()));
            entry.1.push(format!("{name} {version} ({licence})"));
        }
    }
    let mut groups: Vec<_> = by_text.into_values().collect();
    groups.sort_by_key(|(_, names)| names[0].to_lowercase());

    let file = |name: &str| {
        let path = root().join("packaging/licences").join(name);
        std::fs::read_to_string(&path).with_context(|| path.display().to_string())
    };
    let ours = std::fs::read_to_string(root().join("LICENSE"))?;
    let mut page = format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n\
         <title>Licences in PhotoMagic {VERSION}</title>\n<style>{STYLE}</style></head><body>\n\
         <h1>Licences in PhotoMagic {VERSION}</h1>\n\
         <p>PhotoMagic is free and open source. It is built on the work of many others, who \
         are listed here with the terms they chose.</p>\n\
         <h2>PhotoMagic</h2>\n<pre>{}</pre>\n\
         <h2>Lens corrections</h2>\n<p>The database of the \
         <a href=\"https://lensfun.github.io\">Lensfun</a> project, by its contributors, under \
         <a href=\"https://creativecommons.org/licenses/by-sa/3.0/\">Creative Commons \
         Attribution-ShareAlike 3.0</a>. It was joined into one file and compressed. No \
         measurements were changed.</p>\n\
         <h2>Reading RAW files</h2>\n<p>rawler, by Daniel Vogelbacher and others, is under the \
         LGPL 2.1, which is further down. So is the part of PhotoMagic that decodes Canon's \
         lossless photos, as it is worked out from rawler's. You may change both and build \
         PhotoMagic with your own versions: the source code of PhotoMagic has everything for \
         that.</p>\n\
         <h2>AI models</h2>\n<p>They are not part of the app but downloaded when you ask for \
         them. File &gt; AI Models names their makers and licences.</p>\n\
         <h2>ONNX Runtime {RUNTIME}</h2>\n<pre>{}</pre>\n\
         <details><summary>What ONNX Runtime is made of</summary><pre>{}</pre></details>\n",
        escaped(ours.trim()),
        escaped(file("onnxruntime-LICENSE.txt")?.trim()),
        escaped(file("onnxruntime-ThirdPartyNotices.txt")?.trim()),
    );
    if cfg!(windows) {
        page += "<h2>DirectML and the Visual C++ library</h2>\n<p>DirectML.dll and the files \
                 whose names start with msvcp and vcruntime are by Microsoft, who allow passing \
                 them on together with an app.</p>\n";
    }
    page += "<h2>Libraries</h2>\n";
    for (text, names) in groups {
        let names: Vec<String> = names.iter().map(|n| escaped(n)).collect();
        page += &format!(
            "<details><summary>{}</summary><pre>{}</pre></details>\n",
            names.join(", "),
            escaped(&text)
        );
    }
    Ok(page + "</body></html>\n")
}

const STYLE: &str = ":root{color-scheme:light dark}\
    body{font:16px/1.5 system-ui,sans-serif;max-width:50rem;margin:2rem auto;padding:0 1rem}\
    pre{white-space:pre-wrap;font-size:.8rem;padding:1rem;border:1px solid #8886;\
    border-radius:.4rem}summary{cursor:pointer;margin:.4rem 0}";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn licences_are_understood() {
        let fine = [
            "MIT",
            "MIT/Apache-2.0",
            "GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0",
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            "ISC AND (Apache-2.0 OR ISC) AND Apache-2.0",
            "Apache-2.0 WITH LLVM-exception OR GPL-2.0",
        ];
        for licence in fine {
            assert!(allows(licence, "something"), "{licence}");
        }
        for licence in ["GPL-3.0-only", "MIT AND GPL-3.0-only", "LGPL-2.1", "", "(MIT", "MIT GPL"] {
            assert!(!allows(licence, "something"), "{licence}");
        }
        assert!(allows("LGPL-2.1", "rawler"));
    }

    #[test]
    fn everything_in_the_app_has_a_licence_that_fits() {
        // Each system needs a few things that the others do without.
        let systems =
            ["aarch64-apple-darwin", "x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"];
        for system in systems {
            let page = page(&metadata_for(system).unwrap());
            let page = page.unwrap_or_else(|e| panic!("{system}: {e:#}"));
            for name in ["slint 1.", "rawler 0.", "wgpu 30.", "ONNX Runtime 1."] {
                assert!(page.contains(name), "{system}: {name}");
            }
            assert!(page.contains("GNU LESSER GENERAL PUBLIC LICENSE"));
            assert!(page.contains("Slint Royalty-free"));
            // Only under a licence that was not chosen.
            assert!(!page.contains("GNU GENERAL PUBLIC LICENSE\n                       Version 3"));
            // What only helps to build the app is not in it.
            assert!(!page.contains("slint-build 1."));
        }
    }
}
