//! Writes `THIRD_PARTY_LICENSES.txt` into the build: the licence of every package gram is
//! built from, plus Proofbird's NOTICE, Rune's MIT notice and the Wikipedia credit.

#[path = "build_support/licenses.rs"]
mod licenses;

use std::{env, fs, path::PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let workspace = manifest_dir
        .parent()
        .and_then(|crates| crates.parent())
        .expect("the workspace root");
    let notice_path = workspace.join("NOTICE");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_support/licenses.rs");
    println!("cargo:rerun-if-changed={}", notice_path.display());
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join("Cargo.lock").display()
    );

    let notice = fs::read_to_string(&notice_path).expect("read NOTICE");
    let cargo = env::var_os("CARGO").expect("Cargo provides CARGO");
    let target = env::var("TARGET").ok();
    let metadata = licenses::metadata(
        cargo.as_ref(),
        &workspace.join("Cargo.toml"),
        target.as_deref(),
    )
    .unwrap_or_else(|error| {
        panic!("cannot list gram's dependencies for the licence file: {error}")
    });
    let packages = licenses::packages(&metadata);
    let text = licenses::render(&packages, &licenses::Notices { notice: &notice });
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("THIRD_PARTY_LICENSES.txt");
    fs::write(out, text).expect("write the licence file");
}
