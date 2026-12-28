//! Application and tray icon assets, plus the Rune Pixel Orb brand mark.

use gram_core::platform::ScreenRect;
use rune::{El, el};

use crate::{Finish, OrbKind};

/// Freedesktop icon theme name for gram's full-colour application icon (`Icon=gram`).
pub const APP_ICON_NAME: &str = "gram";

/// Freedesktop icon theme name for gram's monochrome tray/bar icon (`currentColor`).
/// It must not start with `gram-`: Qt panels that miss it fall back to `gram`, the app icon.
pub const SYMBOLIC_ICON_NAME: &str = "gram.tray-symbolic";

/// Embedded 256×256 PNG application icon (rendered from `assets/icon/gram.svg`).
pub const APP_ICON_PNG: &[u8] =
    include_bytes!("../../../assets/icon/hicolor/256x256/apps/gram.png");

/// Embedded 16×16 monochrome symbolic SVG icon (`currentColor`) for trays and top bars.
pub const SYMBOLIC_ICON_SVG: &str = include_str!("../../../assets/icon/gram.tray-symbolic.svg");

/// Embedded macOS multi-resolution `.icns` archive (16×16 through 1024×1024).
#[cfg(target_os = "macos")]
const APP_ICON_ICNS: &[u8] = include_bytes!("../../../assets/icon/gram.icns");

/// Register gram's runtime application icon with Rune (Dock/app-switcher on macOS,
/// window/taskbar icon on Windows; Linux Wayland resolves `Icon=gram` via `APP_ID`
/// and `gram.desktop`).
pub(crate) fn apply_app_icon() {
    #[cfg(target_os = "macos")]
    let bytes = APP_ICON_ICNS;
    #[cfg(not(target_os = "macos"))]
    let bytes = APP_ICON_PNG;

    let _ = rune::set_app_icon(bytes);
}

/// Draw the steady field-edge orb in a square with room for its halo.
pub(crate) fn brand_mark(finish: Finish, size: f32) -> El {
    let body = f64::from(size * 0.75);
    let inset = (f64::from(size) - body) / 2.0;
    el().size(size, size).a11y_hidden().child(finish.orb(
        ScreenRect {
            x: inset,
            y: inset,
            width: body,
            height: body,
        },
        OrbKind::Steady,
        0.0,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;

    fn icon_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon")
    }

    fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
        assert!(bytes.len() >= 24, "PNG too short");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "missing PNG signature");
        assert_eq!(&bytes[12..16], b"IHDR", "missing PNG IHDR chunk");
        let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        (width, height)
    }

    #[test]
    fn canonical_svgs_have_no_fonts_and_symbolic_uses_only_current_color() {
        for (name, view_box) in [
            ("gram.svg", "0 0 512 512"),
            ("favicon.svg", "32 32 448 448"),
        ] {
            let svg = fs::read_to_string(icon_dir().join(name)).unwrap();
            assert!(svg.contains(&format!("viewBox=\"{view_box}\"")), "{name}");
            assert!(!svg.contains("<text"), "{name} must not contain text");
            assert!(
                !svg.contains("font-family"),
                "{name} must not reference fonts"
            );
            assert!(!svg.contains("href="), "{name} must be self-contained");
        }

        assert!(SYMBOLIC_ICON_SVG.contains("viewBox=\"0 0 16 16\""));
        assert!(SYMBOLIC_ICON_SVG.contains("fill=\"currentColor\""));
        assert!(
            !SYMBOLIC_ICON_SVG.contains('#'),
            "symbolic icon must not hardcode hex colours"
        );
        assert!(
            !SYMBOLIC_ICON_SVG.contains("rgb("),
            "symbolic icon must not hardcode rgb colours"
        );
        assert!(
            !SYMBOLIC_ICON_SVG.contains("<text"),
            "symbolic icon must not contain text"
        );
    }

    #[test]
    fn hicolor_pngs_exist_at_every_standard_size() {
        let sizes = [16, 22, 24, 32, 48, 64, 128, 256, 512];
        for size in sizes {
            let path = icon_dir().join(format!("hicolor/{size}x{size}/apps/gram.png"));
            let bytes =
                fs::read(&path).unwrap_or_else(|e| panic!("missing {}: {e}", path.display()));
            assert_eq!(png_dimensions(&bytes), (size, size), "{}", path.display());
        }
        assert_eq!(png_dimensions(APP_ICON_PNG), (256, 256));
    }

    #[test]
    fn macos_icns_holds_valid_png_chunks_from_16_to_1024() {
        let bytes = fs::read(icon_dir().join("gram.icns")).unwrap();
        assert!(bytes.len() >= 8);
        assert_eq!(&bytes[..4], b"icns");
        let declared = u32::from_be_bytes(bytes[4..8].try_into().unwrap()) as usize;
        assert_eq!(declared, bytes.len());

        let expected: [(&[u8; 4], u32); 10] = [
            (b"icp4", 16),
            (b"ic11", 32),
            (b"icp5", 32),
            (b"ic12", 64),
            (b"ic07", 128),
            (b"ic13", 256),
            (b"ic08", 256),
            (b"ic14", 512),
            (b"ic09", 512),
            (b"ic10", 1024),
        ];

        let mut offset = 8;
        let mut seen = Vec::new();
        while offset < bytes.len() {
            let tag: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
            let length =
                u32::from_be_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
            assert!(length >= 8 && offset + length <= bytes.len());
            let dims = png_dimensions(&bytes[offset + 8..offset + length]);
            assert_eq!(dims.0, dims.1);
            seen.push((tag, dims.0));
            offset += length;
        }
        assert_eq!(offset, bytes.len());
        assert_eq!(
            seen,
            expected
                .into_iter()
                .map(|(tag, size)| (*tag, size))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn runtime_app_icon_is_accepted_by_rune() {
        assert!(rune::set_app_icon(APP_ICON_PNG).is_ok());
        #[cfg(target_os = "macos")]
        assert!(rune::set_app_icon(APP_ICON_ICNS).is_ok());
    }

    #[test]
    fn macos_tray_template_pngs_exist_at_1x_and_2x_pixel_aligned_sizes() {
        for name in [
            "gram.tray-symbolic",
            "gram.tray-muted-symbolic",
            "gram.tray-needs-setup-symbolic",
        ] {
            for (suffix, size) in [("", 16), ("@2x", 32)] {
                let path = icon_dir().join(format!("macos/{name}{suffix}.png"));
                let bytes =
                    fs::read(&path).unwrap_or_else(|e| panic!("missing {}: {e}", path.display()));
                assert_eq!(png_dimensions(&bytes), (size, size), "{}", path.display());
            }
        }
    }
}
