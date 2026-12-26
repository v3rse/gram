//! The third-party licence file is built from the dependency list and covers all of it.

#[path = "../build_support/licenses.rs"]
mod licenses;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use gram_shell::THIRD_PARTY_LICENSES;
use serde_json::json;

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Metadata for two packages and one workspace member, each in its own folder.
fn fixture(dir: &Path) -> serde_json::Value {
    let package = |name: &str, license: Option<&str>, files: &[(&str, &str)]| {
        let folder = dir.join(name);
        fs::create_dir_all(&folder).unwrap();
        for (file, text) in files {
            fs::write(folder.join(file), text).unwrap();
        }
        json!({
            "id": format!("{name} 1.0.0"),
            "name": name,
            "version": "1.0.0",
            "license": license,
            "repository": format!("https://example.test/{name}"),
            "authors": ["A. Author"],
            "source": "registry+https://github.com/rust-lang/crates.io-index",
            "manifest_path": folder.join("Cargo.toml"),
        })
    };
    let mut gram = package("gram", Some("Apache-2.0"), &[]);
    gram["id"] = json!("gram 0.1.0");
    json!({
        "workspace_members": ["gram 0.1.0"],
        "packages": [
            package("zeta", Some("MIT"), &[("LICENSE-MIT", "Copyright (c) Zeta\nMIT TEXT")]),
            package("alpha", Some("MIT OR Apache-2.0"), &[
                ("LICENSE-MIT", "Copyright (c) Zeta\nMIT TEXT"),
                ("LICENSE-APACHE", "APACHE TEXT"),
                ("README.md", "not a licence"),
            ]),
            package("bare", Some("MIT"), &[]),
            gram,
        ],
    })
}

#[test]
fn every_package_but_gram_is_listed_with_its_licence_files() {
    let dir = scratch("licences-fixture");
    let packages = licenses::packages(&fixture(&dir));

    let names: Vec<_> = packages
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["alpha", "bare", "zeta"],
        "sorted, without gram itself"
    );
    let alpha = &packages[0];
    assert_eq!(alpha.licence.as_deref(), Some("MIT OR Apache-2.0"));
    let files: Vec<_> = alpha.texts.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        files,
        ["LICENSE-APACHE", "LICENSE-MIT"],
        "licence files only"
    );
    assert!(packages[1].texts.is_empty());
}

#[test]
fn the_file_lists_every_package_and_shares_identical_texts() {
    let dir = scratch("licences-render");
    let packages = licenses::packages(&fixture(&dir));
    let text = licenses::render(
        &packages,
        &licenses::Notices {
            notice: "THE NOTICE\n",
        },
    );

    for expected in [
        "alpha 1.0.0 - MIT OR Apache-2.0 - https://example.test/alpha",
        "bare 1.0.0 - MIT",
        "zeta 1.0.0 - MIT - https://example.test/zeta",
        "THE NOTICE",
        "CC BY-SA 4.0",
        "APACHE TEXT",
    ] {
        assert!(text.contains(expected), "missing: {expected}");
    }
    assert_eq!(
        text.matches("MIT TEXT").count(),
        1,
        "alpha and zeta ship the same text, which appears once"
    );
    assert!(text.contains("Used by: alpha 1.0.0, zeta 1.0.0"));
    assert!(
        text.contains("bare 1.0.0 - MIT - A. Author"),
        "a package with no licence file is named with its authors"
    );
}

#[test]
fn the_font_licence_rune_ships_in_its_assets_is_in_the_file() {
    let dir = scratch("licences-font");
    let mut metadata = fixture(&dir);
    let folder = dir.join("rune");
    fs::create_dir_all(folder.join("assets")).unwrap();
    fs::write(folder.join("LICENSE"), "RUNE MIT TEXT").unwrap();
    fs::write(folder.join("assets/Inter-LICENSE.txt"), "INTER OFL TEXT").unwrap();
    metadata["packages"].as_array_mut().unwrap().push(json!({
        "id": "rune 1.0.0",
        "name": "rune",
        "version": "1.0.0",
        "license": "MIT",
        "authors": [],
        "source": "git+https://example.test/rune",
        "manifest_path": folder.join("Cargo.toml"),
    }));

    let text = licenses::render(
        &licenses::packages(&metadata),
        &licenses::Notices { notice: "N\n" },
    );

    let (_, inter) = text
        .split_once("Inter font (SIL OFL 1.1)\n")
        .expect("an Inter section");
    assert!(inter.contains("INTER OFL TEXT"));
}

fn host() -> String {
    let output = Command::new("rustc").arg("-vV").output().unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(String::from))
        .unwrap()
}

#[test]
fn the_built_file_covers_every_dependency() {
    let cargo = std::env::var_os("CARGO").unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let metadata = licenses::metadata(cargo.as_ref(), &manifest, Some(&host())).unwrap();

    let members: Vec<_> = metadata["workspace_members"]
        .as_array()
        .unwrap()
        .iter()
        .collect();
    let mut checked = 0;
    for package in metadata["packages"].as_array().unwrap() {
        if members.contains(&&package["id"]) {
            continue;
        }
        let entry = format!(
            "\n{} {} - ",
            package["name"].as_str().unwrap(),
            package["version"].as_str().unwrap()
        );
        assert!(
            THIRD_PARTY_LICENSES.contains(&entry),
            "no entry for {entry:?}"
        );
        checked += 1;
    }
    assert!(checked > 100, "the dependency list was read ({checked})");
}

#[test]
fn the_wikipedia_credit_reports_what_the_proofbird_model_card_says() {
    let (_, notices) = THIRD_PARTY_LICENSES
        .split_once("Wikipedia (CC BY-SA 4.0)\n")
        .expect("a Wikipedia section");
    let credit = notices.split("\n\nRune (MIT)").next().unwrap();
    let credit = credit.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        !credit.contains("gram does not copy Wikipedia text"),
        "{credit}"
    );
    for expected in [
        "The Proofbird model card lists English Wikipedia as a training source",
        "© Wikipedia contributors",
        "Attribution-ShareAlike 4.0 International",
        "CC BY-SA 4.0",
        "https://creativecommons.org/licenses/by-sa/4.0/",
        "https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/README.md#licence-and-attribution",
    ] {
        assert!(credit.contains(expected), "missing: {expected}");
    }
}

#[test]
fn the_built_file_carries_the_required_notices() {
    for expected in [
        // Proofbird's NOTICE.
        "Proofbird GECToR grammar model (English)",
        "Copyright 2026 Patrick Andrew Hartnett",
        "https://proofbird.app",
        "FP32 model.onnx to per-tensor int8",
        "model.per-tensor.onnx",
    ] {
        assert!(
            THIRD_PARTY_LICENSES.contains(expected),
            "missing: {expected}"
        );
    }
    let (_, inter) = THIRD_PARTY_LICENSES
        .split_once("Inter font (SIL OFL 1.1)\n")
        .expect("an Inter section");
    let inter = inter.split("\nPackages (").next().unwrap();
    assert!(inter.contains("Copyright (c) 2016 The Inter Project Authors"));
    assert!(inter.contains("SIL OPEN FONT LICENSE Version 1.1"));
    let (_, rune) = THIRD_PARTY_LICENSES
        .split_once("Rune (MIT)\n----------\n")
        .expect("a Rune section");
    let rune = rune.split("\nPackages (").next().unwrap();
    assert!(rune.contains("MIT License"), "Rune's MIT notice is quoted");
    assert!(rune.contains("Permission is hereby granted"));
}
