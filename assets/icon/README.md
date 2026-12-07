# gram Application Icons

Original geometric vector artwork (Apache-2.0, zero external fonts or raster sources) inspired by gram's 5×5 pixelated field-edge status orb.

## Files

- `gram.svg` — Canonical full-colour application icon (`512×512` viewBox).
- `gram-symbolic.svg` — Active tray icon with a filled Pixel Orb.
- `gram-muted-symbolic.svg` — Muted tray icon with a hollow Pixel Orb.
- `gram-needs-setup-symbolic.svg` — Needs-setup tray icon with an exclamation point beside the Pixel Orb.
- `hicolor/<size>x<size>/apps/gram.png` — Pre-rendered freedesktop hicolor PNG sizes (`16`, `22`, `24`, `32`, `48`, `64`, `128`, `256`, `512` px).
- `gram.icns` — macOS icon archive containing PNG representations from `16×16` to `1024×1024` (`512@2x`).

## Regenerating Raster Icons

Edit `gram.svg`, then regenerate the hicolor PNGs and `gram.icns`:

```sh
scripts/render-icons.sh
```

Requires `rsvg-convert` (`librsvg`) and `python3`.

Edit the three tray SVGs by hand. They use `currentColor` and whole-pixel coordinates on a `16×16` grid.

## Icon Names and Install Paths

On Linux, `scripts/install.sh` installs the icon theme files under `$XDG_DATA_HOME/icons/hicolor/` (usually `~/.local/share/icons/hicolor/`):

- App icon (`Icon=gram` in `data/gram.desktop`): `scalable/apps/gram.svg` and `{16x16,22x22,24x24,32x32,48x48,64x64,128x128,256x256,512x512}/apps/gram.png`
- Symbolic tray icons live in `symbolic/apps/`. Their names match the SVG filenames without the extension.

`gram reset` removes the per-user icons. The Arch package installs the same files under `/usr/share/icons/hicolor/`, where pacman manages them.
The release bundle also keeps a copy under `share/icons/hicolor/`.
The tray advertises the bundle's icon directory so a panel can find the SVGs after an in-app update.
Waybar recolours the symbolic icons to match its foreground, including when it loads them from the bundle.
