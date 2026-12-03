use std::{collections::HashSet, env, fs, path::Path, process::Command};

use toml::Value;

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn main() {
    // Check the locked graph, which includes build and dev dependencies and
    // all workspace features and targets. Resolving it again inside Cargo
    // would need registry sources even for crates outside the current build.
    let output = Command::new(env::var_os("CARGO").expect("Cargo provides CARGO"))
        .args(["locate-project", "--workspace", "--message-format", "plain"])
        .current_dir(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo provides CARGO_MANIFEST_DIR"))
        .output()
        .expect("locate the Cargo workspace");
    assert!(
        output.status.success(),
        "core dependency check could not locate the workspace: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let manifest = std::str::from_utf8(&output.stdout).expect("workspace manifest path");
    let manifest = Path::new(manifest.trim_end());
    let lockfile = manifest.with_file_name("Cargo.lock");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed={}", lockfile.display());

    let lock: toml::Table = fs::read_to_string(lockfile)
        .expect("read Cargo.lock")
        .parse()
        .expect("parse Cargo.lock");
    let packages = lock["package"].as_array().expect("lockfile packages");
    let core = packages
        .iter()
        .find(|package| {
            name(package) == "gram-core"
                && package["version"].as_str() == Some(env!("CARGO_PKG_VERSION"))
                && package.get("source").is_none()
        })
        .expect("gram-core in Cargo.lock");

    let mut pending = vec![core];
    let mut seen = HashSet::new();
    while let Some(package) = pending.pop() {
        let name = name(package);
        let version = package["version"].as_str().expect("package version");
        let source = package.get("source").and_then(Value::as_str);
        if !seen.insert((name, version, source)) {
            continue;
        }
        if !std::ptr::eq(package, core) {
            assert!(
                source == Some(CRATES_IO) && is_portable(name),
                "gram-core cannot depend on {name}: only allowlisted portable crates may cross this boundary"
            );
        }
        if let Some(dependencies) = package.get("dependencies").and_then(Value::as_array) {
            for dependency in dependencies {
                pending.push(resolve(
                    packages,
                    dependency.as_str().expect("dependency reference"),
                ));
            }
        }
    }
}

fn name(package: &Value) -> &str {
    package["name"].as_str().expect("package name")
}

fn resolve<'a>(packages: &'a [Value], dependency: &str) -> &'a Value {
    // Cargo adds the version and source only when needed to disambiguate.
    let mut parts = dependency.splitn(3, ' ');
    let dependency_name = parts.next().expect("dependency name");
    let version = parts.next();
    let source = parts
        .next()
        .map(|source| source.trim_start_matches('(').trim_end_matches(')'));

    let mut matches = packages.iter().filter(|package| {
        name(package) == dependency_name
            && version.is_none_or(|version| package["version"].as_str() == Some(version))
            && source
                .is_none_or(|source| package.get("source").and_then(Value::as_str) == Some(source))
    });
    let package = matches
        .next()
        .unwrap_or_else(|| panic!("missing locked dependency {dependency}"));
    assert!(
        matches.next().is_none(),
        "ambiguous locked dependency {dependency}"
    );
    package
}

fn is_portable(name: &str) -> bool {
    // Includes target shims for tokenizer randomness and ONNX Runtime's
    // portable loader. Rune's Unix accessibility adapter enables the portable
    // futures-macro through Cargo feature unification on futures-util.
    // Platform adapters and UI crates remain outside core.
    matches!(
        name,
        "ahash"
            | "aho-corasick"
            | "autocfg"
            | "base64"
            | "base64ct"
            | "bit-set"
            | "bit-vec"
            | "bitflags"
            | "block-buffer"
            | "bumpalo"
            | "bytemuck"
            | "bytemuck_derive"
            | "castaway"
            | "cfg-if"
            | "compact_str"
            | "const-oid"
            | "cpufeatures"
            | "crossbeam-deque"
            | "crossbeam-epoch"
            | "crossbeam-utils"
            | "crypto-common"
            | "curve25519-dalek"
            | "curve25519-dalek-derive"
            | "daachorse"
            | "darling"
            | "darling_core"
            | "darling_macro"
            | "der"
            | "digest"
            | "dary_heap"
            | "derive_builder"
            | "derive_builder_core"
            | "derive_builder_macro"
            | "ed25519"
            | "ed25519-dalek"
            | "either"
            | "esaxx-rs"
            | "fancy-regex"
            | "fiat-crypto"
            | "fnv"
            | "futures"
            | "futures-channel"
            | "futures-core"
            | "futures-executor"
            | "futures-io"
            | "futures-macro"
            | "futures-sink"
            | "futures-task"
            | "futures-util"
            | "getopts"
            | "generic-array"
            | "getrandom"
            | "ident_case"
            | "itertools"
            | "itoa"
            | "js-sys"
            | "libc"
            | "libloading"
            | "libm"
            | "log"
            | "macro_rules_attribute"
            | "macro_rules_attribute-proc_macro"
            | "matrixmultiply"
            | "memchr"
            | "minimal-lexical"
            | "monostate"
            | "monostate-impl"
            | "ndarray"
            | "nom"
            | "num-complex"
            | "num-integer"
            | "num-traits"
            | "once_cell"
            | "ort"
            | "ort-sys"
            | "paste"
            | "pastey"
            | "pin-project-lite"
            | "pkcs8"
            | "portable-atomic"
            | "portable-atomic-util"
            | "ppv-lite86"
            | "proc-macro2"
            | "pulldown-cmark"
            | "pulldown-cmark-escape"
            | "quote"
            | "r-efi"
            | "rand"
            | "rand_chacha"
            | "rand_core"
            | "rawpointer"
            | "rayon"
            | "rayon-cond"
            | "rayon-core"
            | "regex"
            | "regex-automata"
            | "regex-syntax"
            | "rustc_version"
            | "rustversion"
            | "ryu"
            | "semver"
            | "serde"
            | "serde_core"
            | "serde_derive"
            | "serde_json"
            | "serde_spanned"
            | "sha2"
            | "signature"
            | "slab"
            | "smallvec"
            | "spki"
            | "spm_precompiled"
            | "static_assertions"
            | "strsim"
            | "subtle"
            | "syn"
            | "thiserror"
            | "thiserror-impl"
            | "tokenizers"
            | "toml"
            | "toml_datetime"
            | "toml_parser"
            | "toml_writer"
            | "tracing"
            | "tracing-attributes"
            | "tracing-core"
            | "typenum"
            | "unicase"
            | "unicode-ident"
            | "unicode-normalization-alignments"
            | "unicode-segmentation"
            | "unicode-width"
            | "unicode_categories"
            | "version_check"
            | "wasi"
            | "wasip2"
            | "wasm-bindgen"
            | "wasm-bindgen-macro"
            | "wasm-bindgen-macro-support"
            | "wasm-bindgen-shared"
            | "windows-link"
            | "winnow"
            | "wit-bindgen"
            | "zeroize"
            | "zerocopy"
            | "zerocopy-derive"
            | "zmij"
    )
}
