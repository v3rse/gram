#!/bin/sh
# Render gram's raster icon sizes (freedesktop hicolor PNGs), macOS .icns, and
# pixel-aligned macOS menu bar template PNGs from the canonical SVGs under assets/icon/.
#
# Requires: rsvg-convert (librsvg) and python3.
#
#   scripts/render-icons.sh
set -eu

die() {
    printf '%s\n' "$1" >&2
    exit 1
}

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
src=$repo/assets/icon/gram.svg
out_hicolor=$repo/assets/icon/hicolor
out_icns=$repo/assets/icon/gram.icns
out_macos=$repo/assets/icon/macos

[ -f "$src" ] || die "Missing icon source: $src"
command -v rsvg-convert >/dev/null 2>&1 || die "rsvg-convert is required (install librsvg)."
command -v python3 >/dev/null 2>&1 || die "python3 is required to pack gram.icns."

# Standard freedesktop hicolor raster sizes (16 through 512 px).
for size in 16 22 24 32 48 64 128 256 512; do
    dir="$out_hicolor/${size}x${size}/apps"
    mkdir -p "$dir"
    rsvg-convert -w "$size" -h "$size" "$src" -o "$dir/gram.png"
done

# Render a temporary 1024 px PNG for the macOS 512@2x ICNS slot, then pack
# Apple PNG-compressed ICNS icon types into assets/icon/gram.icns.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
rsvg-convert -w 1024 -h 1024 "$src" -o "$tmp/gram-1024.png"

python3 - "$out_hicolor" "$tmp/gram-1024.png" "$out_icns" <<'PY'
import pathlib
import struct
import sys

hicolor = pathlib.Path(sys.argv[1])
png1024 = pathlib.Path(sys.argv[2])
out_icns = pathlib.Path(sys.argv[3])

# Modern macOS (10.7+ / macOS 14+) PNG-encoded ICNS OSType chunks:
#   icp4 = 16x16 (1x),   ic11 = 32x32 (16@2x)
#   icp5 = 32x32 (1x),   ic12 = 64x64 (32@2x)
#   ic07 = 128x128 (1x), ic13 = 256x256 (128@2x)
#   ic08 = 256x256 (1x), ic14 = 512x512 (256@2x)
#   ic09 = 512x512 (1x), ic10 = 1024x1024 (512@2x)
slots = [
    (b"icp4", hicolor / "16x16/apps/gram.png"),
    (b"ic11", hicolor / "32x32/apps/gram.png"),
    (b"icp5", hicolor / "32x32/apps/gram.png"),
    (b"ic12", hicolor / "64x64/apps/gram.png"),
    (b"ic07", hicolor / "128x128/apps/gram.png"),
    (b"ic13", hicolor / "256x256/apps/gram.png"),
    (b"ic08", hicolor / "256x256/apps/gram.png"),
    (b"ic14", hicolor / "512x512/apps/gram.png"),
    (b"ic09", hicolor / "512x512/apps/gram.png"),
    (b"ic10", png1024),
]

chunks = bytearray()
for ostype, path in slots:
    data = path.read_bytes()
    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise SystemExit(f"Expected PNG bytes in {path}")
    chunks.extend(ostype)
    chunks.extend(struct.pack(">I", 8 + len(data)))
    chunks.extend(data)

header = b"icns" + struct.pack(">I", 8 + len(chunks))
out_icns.write_bytes(header + chunks)
PY

# Pixel-aligned 1x (16x16) and 2x (32x32) template PNGs for the macOS menu bar.
mkdir -p "$out_macos"
for icon in gram.tray-symbolic gram.tray-muted-symbolic gram.tray-needs-setup-symbolic; do
    svg=$repo/assets/icon/$icon.svg
    [ -f "$svg" ] || die "Missing tray icon source: $svg"
    rsvg-convert -w 16 -h 16 "$svg" -o "$out_macos/$icon.png"
    rsvg-convert -w 32 -h 32 "$svg" -o "$out_macos/${icon}@2x.png"
done

printf 'Rendered hicolor PNGs (16–512 px), assets/icon/gram.icns, and assets/icon/macos/ tray PNGs\n'
