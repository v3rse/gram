//! Read the release public key from `data/update-public-key`.
//!
//! `build.rs` includes this file to compile the key in, and the library exposes
//! it so the parser the build uses is the parser the tests run.

/// A 64-character hex key, or an ed25519 `BEGIN PUBLIC KEY` block. Lines that
/// start with `#` are comments. Text outside the PEM block is ignored.
pub fn parse_public_key(text: &str) -> Option<[u8; 32]> {
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    if text.contains("BEGIN PUBLIC KEY") {
        let mut body = String::new();
        let mut inside = false;
        for line in lines {
            if line.starts_with("-----BEGIN PUBLIC KEY-----") {
                inside = true;
            } else if line.starts_with("-----END PUBLIC KEY-----") {
                break;
            } else if inside {
                body.push_str(line);
            }
        }
        let der = base64_decode(&body)?;
        const PREFIX: &[u8] = &[
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
        ];
        if der.len() != PREFIX.len() + 32 || !der.starts_with(PREFIX) {
            return None;
        }
        let mut key = [0_u8; 32];
        key.copy_from_slice(&der[PREFIX.len()..]);
        return Some(key);
    }
    let hex: String = lines.flat_map(|line| line.chars()).collect();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0_u8; 32];
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(key)
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|byte| **byte == b'=').count();
        if pad > 2 || chunk[..4 - pad].contains(&b'=') {
            return None;
        }
        let mut parts = [0_u8; 4];
        for (index, byte) in chunk.iter().take(4 - pad).enumerate() {
            parts[index] = value(*byte)?;
        }
        out.push((parts[0] << 2) | (parts[1] >> 4));
        if pad < 2 {
            out.push((parts[1] << 4) | (parts[2] >> 2));
        }
        if pad < 1 {
            out.push((parts[2] << 6) | parts[3]);
        }
    }
    Some(out)
}
