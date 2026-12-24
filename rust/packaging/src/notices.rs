//! Whose software is in Studio, and under which conditions. Whoever gets Studio gets this too.

use crate::{Problem, run};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Where Studio's own source code is. With it, anyone can link Studio with a changed library.
const SOURCE: &str = "https://github.com/vocsong/3d-print-studio";

/// The text of the MIT licence, after the line that says whose it is.
const MIT: &str = "\
Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the \"Software\"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT
OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.";

struct Package {
    name: String,
    version: String,
    licence: String,
    link: String,
    authors: Vec<String>,
    /// What's in its licence files.
    texts: BTreeSet<String>,
}

fn field(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// Reads a text file, whichever way it ends its lines.
fn read(path: &Path) -> Result<String, Problem> {
    let text = String::from_utf8_lossy(&fs::read(path)?).replace("\r\n", "\n");
    let lines = text.trim().lines().map(str::trim_end);
    Ok(lines.collect::<Vec<_>>().join("\n"))
}

/// Every licence file of a package. Fonts have theirs in a folder of their own.
fn texts_in(folder: &Path) -> Result<BTreeSet<String>, Problem> {
    const NAMES: [&str; 6] = [
        "LICENSE",
        "LICENCE",
        "COPYING",
        "COPYRIGHT",
        "NOTICE",
        "UNLICENSE",
    ];
    let mut found = BTreeSet::new();
    let fonts = folder.join("fonts");
    for (folder, every) in [
        (folder, false),
        (&folder.join("LICENSES"), true),
        (&fonts, true),
    ] {
        let Ok(files) = fs::read_dir(folder) else {
            continue;
        };
        for file in files {
            let path = file?.path();
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_uppercase();
            let is_text = name.ends_with(".TXT") || name.ends_with(".MD") || !name.contains('.');
            if path.is_file() && (NAMES.iter().any(|n| name.starts_with(n)) || every && is_text) {
                found.insert(read(&path)?);
            }
        }
    }
    found.remove("");
    Ok(found)
}

/// The packages from elsewhere whose code gets into the program for this system.
fn packages(root: &Path, system: &str) -> Result<Vec<Package>, Problem> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(root);
    cargo.args([
        "metadata",
        "--format-version",
        "1",
        "--locked",
        "--filter-platform",
        system,
    ]);
    let all: Value = serde_json::from_str(&run(&mut cargo)?)?;
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let known: BTreeMap<String, Value> = list(&all["packages"])
        .into_iter()
        .map(|package| (field(&package["id"]), package))
        .collect();
    let nodes = list(&all["resolve"]["nodes"]).into_iter();
    let nodes: BTreeMap<String, Value> = nodes.map(|node| (field(&node["id"]), node)).collect();
    let start = known
        .iter()
        .find(|(_, package)| package["name"] == "studio-app");
    let mut todo = vec![start.ok_or("the app isn't there")?.0.clone()];
    let mut seen = BTreeSet::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for needed in list(&nodes[&id]["deps"]) {
            // Others are only used while building or testing.
            if list(&needed["dep_kinds"])
                .iter()
                .any(|kind| kind["kind"].is_null())
            {
                todo.push(field(&needed["pkg"]));
            }
        }
    }
    let mut found = Vec::new();
    for package in seen.iter().map(|id| &known[id]) {
        if package["source"].is_null() {
            continue;
        }
        let manifest = PathBuf::from(field(&package["manifest_path"]));
        found.push(Package {
            name: field(&package["name"]),
            version: field(&package["version"]),
            licence: field(&package["license"]),
            link: field(&package["repository"]),
            authors: list(&package["authors"]).iter().map(field).collect(),
            texts: texts_in(manifest.parent().ok_or("a package has no folder")?)?,
        });
    }
    found.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(found)
}

/// Some packages only name their licence. These have a text that's the same for everybody.
fn add_standard_texts(packages: &mut [Package]) -> Result<(), Problem> {
    let standard = [
        (
            "Apache-2.0",
            "Apache License",
            "END OF TERMS AND CONDITIONS",
        ),
        (
            "BSL-1.0",
            "Boost Software License - Version 1.0",
            "DEALINGS IN THE SOFTWARE.",
        ),
    ];
    let mut texts = BTreeMap::new();
    for (name, start, end) in standard {
        let all = packages.iter().flat_map(|package| &package.texts);
        let whole = all.filter(|text| text.trim_start().starts_with(start) && text.contains(end));
        let shortest = whole.min_by_key(|text| text.len());
        texts.insert(
            name,
            shortest
                .ok_or(format!("nobody has the text of {name}"))?
                .clone(),
        );
    }
    for package in packages
        .iter_mut()
        .filter(|package| package.texts.is_empty())
    {
        let name = standard
            .iter()
            .find(|(name, ..)| package.licence.contains(name));
        let text = match name {
            Some((name, ..)) => texts[name].clone(),
            None if package.licence == "MIT" => {
                let authors = match &package.authors[..] {
                    [] => format!("the contributors to {}", package.link),
                    authors => authors.join(", "),
                };
                format!("Copyright (c) {authors}\n\n{MIT}")
            }
            None => return Err(format!("{} has no licence text", package.name).into()),
        };
        package.texts.insert(text);
    }
    Ok(())
}

/// The comment that a source file begins with.
fn first_comment(path: &Path) -> Result<String, Problem> {
    let text = read(path)?;
    let lines = text.lines().take_while(|line| {
        let line = line.trim_start();
        line.starts_with("//") || line.starts_with("/*") || line.starts_with('*') || line.is_empty()
    });
    Ok(lines.collect::<Vec<_>>().join("\n").trim().to_owned())
}

/// Writes all of it for the program for this system. `cad` is where the CAD library was unpacked.
pub fn write(root: &Path, system: &str, cad: &Path, to: &Path) -> Result<usize, Problem> {
    let mut packages = packages(root, system)?;
    add_standard_texts(&mut packages)?;
    let mut out = format!(
        "What Vocs 3D Studio {} is made with\n\n\
         There's software by other people in Vocs 3D Studio. This says whose, and under which\n\
         conditions you may use it and pass it on.\n\n\
         Bambu Studio isn't a part of this. If you slice with it, you got it from its makers.\n",
        env!("CARGO_PKG_VERSION")
    );
    let line = "=".repeat(80);
    let mut chapter = |title: &str, text: &str| {
        let _ = write!(out, "\n\n{line}\n{title}\n{line}\n\n{text}\n");
    };

    let exception = read(&cad.join("OCCT_LGPL_EXCEPTION.txt"))?;
    let lesser = read(&cad.join("LICENSE_LGPL_21.txt"))?;
    chapter(
        "Open CASCADE Technology 8.0.2",
        &format!(
            "Studio uses Open CASCADE Technology for exact shapes. This library and its use are\n\
             covered by the GNU Lesser General Public License, version 2.1, with an exception. Both\n\
             follow here.\n\n\
             Its source code: https://github.com/Open-Cascade-SAS/OCCT/tree/V8_0_2\n\n\
             You may change the library and use Studio with the changed one. For that, Studio's own\n\
             source code and everything that's needed to build it are at\n{SOURCE}\n\n\
             {exception}\n\n{lesser}"
        ),
    );
    let vendor = root.join("vendor");
    chapter(
        "cadrum 0.9.3, changed for Studio",
        &read(&vendor.join("cadrum/LICENSE"))?,
    );
    let manifold = vendor.join("manifold");
    let mut text = read(&manifold.join("LICENSE"))?;
    for file in [
        "cpp/include/manifold/linalg.h",
        "cpp/src/disjoint_sets.h",
        "cpp/src/quickhull.h",
        "cpp/src/svd.h",
    ] {
        let comment = first_comment(&manifold.join(file))?;
        if !comment.to_lowercase().contains("copyright") {
            return Err(format!("{file} doesn't say whose it is").into());
        }
        let name = file.rsplit('/').next().unwrap_or(file);
        let _ = write!(text, "\n\nIn {name}:\n\n{comment}");
    }
    let trigonometry = read(&manifold.join("cpp/src/impl.cpp"))?;
    let sun = trigonometry.find("Copyright (C) 1993 by Sun Microsystems");
    let sun = sun.ok_or("impl.cpp doesn't say whose trigonometry it has")?;
    let sun = trigonometry[sun..]
        .lines()
        .take_while(|line| !line.contains("===="));
    let sun: Vec<_> = sun
        .map(|line| line.trim_start_matches([' ', '*', '/']))
        .collect();
    let _ = write!(text, "\n\nIn impl.cpp:\n\n{}", sun.join("\n").trim());
    chapter("Manifold 3.4.1", &text);
    chapter(
        "SQLite",
        "SQLite is in the public domain. See https://sqlite.org/copyright.html",
    );
    chapter(
        "Rust's standard library",
        "By the Rust Project's contributors, under the MIT licence or the Apache License 2.0,\n\
         whichever you prefer. The text of the latter is below. See https://www.rust-lang.org",
    );

    let mut list = String::new();
    for Package {
        name,
        version,
        licence,
        link,
        ..
    } in &packages
    {
        let _ = writeln!(list, "{name} {version}: {licence}\n    {link}");
    }
    chapter("Packages from crates.io", list.trim_end());
    let mut texts: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for package in &packages {
        for text in &package.texts {
            let whose = format!("{} {}", package.name, package.version);
            texts.entry(text).or_default().push(whose);
        }
    }
    for (text, whose) in texts {
        chapter(&format!("For {}", whose.join(", ")), text);
    }
    fs::write(to, out)?;
    Ok(packages.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everybody_is_named() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let folder = tempfile::tempdir().unwrap();
        // What the CAD library brings along is only there once Studio was built.
        fs::write(folder.path().join("LICENSE_LGPL_21.txt"), "LESSER").unwrap();
        fs::write(folder.path().join("OCCT_LGPL_EXCEPTION.txt"), "EXCEPTION").unwrap();
        let to = folder.path().join("notices");
        for system in ["x86_64-pc-windows-msvc", "aarch64-apple-darwin"] {
            let count = write(&root, system, folder.path(), &to).unwrap();
            assert!((150..400).contains(&count), "{count}");
            let text = fs::read_to_string(&to).unwrap();
            for part in [
                "LESSER",
                "EXCEPTION",
                "Sun Microsystems",
                "SIL OPEN FONT LICENSE",
                "UBUNTU FONT LICENCE",
                "Community Data License Agreement",
                "Boost Software License",
                "\negui 0.38.1: MIT OR Apache-2.0\n",
                "Copyright (c) 2014-2026",
            ] {
                assert!(text.contains(part), "{system}: {part} isn't in it");
            }
            // Nothing about the computer that made it.
            assert!(!text.contains(".cargo") && !text.contains("registry"));
        }
    }
}
