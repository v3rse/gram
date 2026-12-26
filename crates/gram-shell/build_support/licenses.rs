//! Builds gram's third-party licence file from `cargo metadata`.
//!
//! Shared by `build.rs`, which writes the file into the build, and by the tests that check it
//! covers every dependency. Not part of the shipped crate.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

/// A package gram is built from, with the licence texts its source ships.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub version: String,
    /// The SPDX expression from the manifest, if it has one.
    pub licence: Option<String>,
    pub repository: Option<String>,
    /// The authors the manifest names, who hold the copyright.
    pub authors: Vec<String>,
    /// Licence, copying and notice files: (file name, text).
    pub texts: Vec<(String, String)>,
}

/// Run `cargo metadata` for the workspace at `manifest` and the platform being built.
///
/// `--locked` keeps Cargo.lock as it is, and `--offline` keeps the build off the network: the
/// build script runs in its own process, so an outer `cargo --offline` does not reach it. A
/// build that has not fetched its packages fails here, with the way out in the message.
pub fn metadata(cargo: &Path, manifest: &Path, target: Option<&str>) -> Result<Value, String> {
    let mut command = Command::new(cargo);
    command
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
            "--manifest-path",
        ])
        .arg(manifest);
    if let Some(target) = target {
        command.args(["--filter-platform", target]);
    }
    let output = command
        .output()
        .map_err(|error| format!("cannot run cargo metadata: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{}\nThe licence file is built offline from Cargo.lock. Run `cargo fetch --locked` \
             first.",
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cannot read cargo metadata: {error}"))
}

/// Every package in the dependency graph that is not part of gram itself, sorted by name.
pub fn packages(metadata: &Value) -> Vec<Package> {
    let members: Vec<&str> = metadata["workspace_members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut packages: Vec<Package> = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|package| {
            package["id"]
                .as_str()
                .is_some_and(|id| !members.contains(&id))
        })
        .map(|package| {
            let text = |key: &str| {
                package[key]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(String::from)
            };
            let manifest = PathBuf::from(package["manifest_path"].as_str().unwrap_or_default());
            let from_git = package["source"]
                .as_str()
                .is_some_and(|source| source.starts_with("git+"));
            Package {
                name: text("name").unwrap_or_default(),
                version: text("version").unwrap_or_default(),
                licence: text("license"),
                repository: text("repository"),
                authors: package["authors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|author| author.as_str().map(String::from))
                    .collect(),
                texts: licence_files(manifest.parent().unwrap_or(Path::new(".")), from_git),
            }
            .with_font_licences(manifest.parent().unwrap_or(Path::new(".")))
        })
        .collect();
    packages.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    packages
}

/// Where Rune keeps the licence of the Inter font it embeds (SIL Open Font License 1.1).
const INTER_LICENCE: &str = "assets/Inter-LICENSE.txt";

impl Package {
    /// A package that embeds fonts ships their licences in its `assets/`, not at its root.
    fn with_font_licences(mut self, dir: &Path) -> Self {
        if self.name == "rune"
            && let Ok(text) = fs::read_to_string(dir.join(INTER_LICENCE))
        {
            self.texts.push(("Inter-LICENSE.txt".to_owned(), text));
        }
        self
    }
}

fn is_licence_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "license",
        "licence",
        "copying",
        "unlicense",
        "notice",
        "copyright",
    ]
    .iter()
    .any(|start| name.starts_with(start))
}

fn files_in(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, String)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_licence_file(&name) || entry.metadata().ok()?.len() > 512 * 1024 {
                return None;
            }
            Some((name, fs::read_to_string(entry.path()).ok()?))
        })
        .collect();
    files.sort();
    files
}

/// The licence files in a package's folder. A package taken from a git workspace keeps its
/// licence at the workspace root, so those look upward, stopping at the workspace.
fn licence_files(dir: &Path, from_git: bool) -> Vec<(String, String)> {
    let mut found = files_in(dir);
    if found.is_empty() && from_git {
        for parent in dir.ancestors().skip(1).take(4) {
            found = files_in(parent);
            let workspace = fs::read_to_string(parent.join("Cargo.toml"))
                .is_ok_and(|manifest| manifest.contains("[workspace]"));
            if !found.is_empty() || workspace {
                break;
            }
        }
    }
    found
}

/// What gram must say besides its dependencies' licences.
pub struct Notices<'a> {
    /// Proofbird's NOTICE, as the repository keeps it.
    pub notice: &'a str,
}

const WIKIPEDIA: &str = "\
The Proofbird model card lists English Wikipedia as a training source
(© Wikipedia contributors, licensed under the Creative Commons
Attribution-ShareAlike 4.0 International licence, CC BY-SA 4.0).
https://creativecommons.org/licenses/by-sa/4.0/
https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/README.md#licence-and-attribution";

const MIT_TEXT: &str = "
The MIT licence, for the packages above that use it. The copyright holders are the
authors named for each package.

Permission is hereby granted, free of charge, to any person obtaining a copy of this
software and associated documentation files (the \"Software\"), to deal in the Software
without restriction, including without limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons
to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE
FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
";

/// The file's text: required notices first, then every package with its licence, then each
/// distinct licence text once, with the packages that use it.
pub fn render(packages: &[Package], notices: &Notices) -> String {
    let rule = "=".repeat(78);
    let mut out = String::new();
    out.push_str("gram third-party licences\n");
    out.push_str("gram is licensed under Apache-2.0. See LICENSE.\n");
    out.push_str("This file is generated at build time from the packages gram is built from.\n\n");

    out.push_str(&format!("{rule}\nNotices\n{rule}\n\n"));
    out.push_str("Proofbird (NOTICE)\n------------------\n");
    out.push_str(notices.notice.trim_end());
    out.push_str("\n\nWikipedia (CC BY-SA 4.0)\n------------------------\n");
    out.push_str(WIKIPEDIA);
    out.push_str("\n\nRune (MIT)\n----------\n");
    out.push_str(
        "gram draws its windows with Rune (https://github.com/anomalyco/rune), which is\n",
    );
    out.push_str("licensed under the MIT licence. Its notice, as the package ships it:\n\n");
    let rune: Vec<&(String, String)> = packages
        .iter()
        .filter(|package| package.name == "rune")
        .flat_map(|package| &package.texts)
        .filter(|(name, _)| name.to_ascii_lowercase().starts_with("licen"))
        .collect();
    match rune.first() {
        Some((_, text)) => out.push_str(text.trim_end()),
        None => out.push_str("(Rune's licence file was not found in this build.)"),
    }
    out.push_str("\n\n");

    out.push_str("Inter font (SIL OFL 1.1)\n------------------------\n");
    out.push_str("Rune embeds the Inter font, which gram's windows are set in. Its licence, as\n");
    out.push_str("Rune ships it:\n\n");
    let inter = packages
        .iter()
        .filter(|package| package.name == "rune")
        .flat_map(|package| &package.texts)
        .find(|(name, _)| name == "Inter-LICENSE.txt");
    match inter {
        Some((_, text)) => out.push_str(text.trim_end()),
        None => out.push_str("(Inter's licence file was not found in this build.)"),
    }
    out.push_str("\n\n");

    out.push_str(&format!(
        "{rule}\nPackages ({})\n{rule}\n\n",
        packages.len()
    ));
    for package in packages {
        out.push_str(&format!(
            "{} {} - {}",
            package.name,
            package.version,
            package.licence.as_deref().unwrap_or("licence not declared"),
        ));
        if let Some(repository) = &package.repository {
            out.push_str(&format!(" - {repository}"));
        }
        out.push('\n');
    }

    // Packages that ship the same text share one copy of it.
    let mut by_text: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut without: Vec<&Package> = Vec::new();
    for package in packages {
        let label = format!("{} {}", package.name, package.version);
        if package.texts.is_empty() {
            without.push(package);
            continue;
        }
        for (_, text) in &package.texts {
            by_text.entry(text.trim()).or_default().push(label.clone());
        }
    }
    out.push_str(&format!("\n{rule}\nLicence texts\n{rule}\n"));
    for (text, users) in &by_text {
        let mut users = users.clone();
        users.dedup();
        out.push_str(&format!(
            "\nUsed by: {}\n\n{text}\n\n{}\n",
            users.join(", "),
            "-".repeat(78)
        ));
    }
    if !without.is_empty() {
        out.push_str(&format!(
            "\n{rule}\nPackages that ship no licence file\n{rule}\n\n\
             These packages name their licence in their manifest but do not ship its text. They\n\
             are used under that licence; the copyright is held by the authors named.\n\n"
        ));
        for package in &without {
            let authors = if package.authors.is_empty() {
                "authors not named".to_owned()
            } else {
                package.authors.join(", ")
            };
            out.push_str(&format!(
                "{} {} - {} - {authors}\n",
                package.name,
                package.version,
                package.licence.as_deref().unwrap_or("licence not declared"),
            ));
        }
        if without.iter().any(|package| {
            package
                .licence
                .as_deref()
                .is_some_and(|l| l.contains("MIT"))
        }) {
            out.push_str(MIT_TEXT);
        }
    }
    out
}
