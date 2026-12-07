//! Compile the release public key into gram. A missing or placeholder key means
//! gram refuses every update. The private key is never read here.

use std::{env, fs, path::PathBuf};

#[path = "src/public_key.rs"]
mod public_key;

fn main() {
    println!("cargo:rerun-if-changed=../../data/update-public-key");
    println!("cargo:rerun-if-changed=src/public_key.rs");
    println!("cargo:rerun-if-env-changed=GRAM_UPDATE_PUBLIC_KEY");
    println!("cargo:rerun-if-env-changed=GRAM_DISABLE_SELF_UPDATE");
    let target = env::var("TARGET").expect("Cargo sets TARGET");
    println!("cargo:rustc-env=GRAM_BUILD_TARGET={target}");
    let self_update_enabled = !env::var("GRAM_DISABLE_SELF_UPDATE").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    });
    let text = env::var("GRAM_UPDATE_PUBLIC_KEY")
        .unwrap_or_else(|_| fs::read_to_string("../../data/update-public-key").unwrap_or_default());
    let dest = PathBuf::from(env::var("OUT_DIR").unwrap()).join("update_public_key.rs");
    let key_decl = match public_key::parse_public_key(&text) {
        Some(bytes) => {
            let list = bytes
                .iter()
                .map(|byte| byte.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            format!("pub static UPDATE_PUBLIC_KEY: Option<[u8; 32]> = Some([{list}]);\n")
        }
        None => "pub static UPDATE_PUBLIC_KEY: Option<[u8; 32]> = None;\n".to_owned(),
    };
    let body = format!("{key_decl}pub const SELF_UPDATE_ENABLED: bool = {self_update_enabled};\n");
    fs::write(dest, body).unwrap();
}
