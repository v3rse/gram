include!(concat!(env!("OUT_DIR"), "/update_public_key.rs"));

/// The Cargo target triple this binary was compiled for.
pub const BUILD_TARGET: &str = env!("GRAM_BUILD_TARGET");

/// The key compiled in from `data/update-public-key`, if that file holds one.
pub fn public_key() -> Option<[u8; 32]> {
    UPDATE_PUBLIC_KEY
}

/// Check `signature` over `message` against `key`, which is the compiled-in
/// release key in production. `gram verify-signature` runs this so CI can prove
/// the packaged binary holds the key a release is about to be signed with.
pub fn check_signature(
    key: Option<[u8; 32]>,
    message: &[u8],
    signature: &[u8],
) -> Result<(), String> {
    let Some(key) = key else {
        return Err("No release key is compiled into this gram, so it verifies nothing.".into());
    };
    gram_core::verify_signature(&key, message, signature)
        .map_err(|_| "The signature does not match the release key compiled into gram.".to_owned())
}
