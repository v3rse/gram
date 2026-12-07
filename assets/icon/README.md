# gram Application Icons

Original geometric vector artwork (Apache-2.0, zero external fonts or raster sources) inspired by gram's 5×5 pixelated field-edge status orb.

## Files

- `gram.svg` — Canonical full-colour application icon (`512×512` viewBox).
- `gram-symbolic.svg` — Monochrome tray/menu-bar icon (`16×16` viewBox, single `currentColor` fill on integer pixel coordinates so it stays crisp on both dark and light bars).
- `hicolor/<size>x<size>/apps/gram.png` — Pre-rendered freedesktop hicolor PNG sizes (`16`, `22`, `24`, `32`, `48`, `64`, `128`, `256`, `512` px).
- `gram.icns` — macOS icon archive containing PNG representations from `16×16` to `1024×1024` (`512@2x`).

## Regenerating Raster Icons

Edit `gram.svg`, then regenerate the hicolor PNGs and `gram.icns`:

```sh
scripts/render-icons.sh
```

Requires `rsvg-convert` (`librsvg`) and `python3`.

## Icon Names and Install Paths

On Linux, `scripts/install.sh` installs the icon theme files under `$XDG_DATA_HOME/icons/hicolor/` (usually `~/.local/share/icons/hicolor/`):

- App icon (`Icon=gram` in `data/gram.desktop`): `scalable/apps/gram.svg` and `{16x16,22x22,24x24,32x32,48x48,64x64,128x128,256x256,512x512}/apps/gram.png`
- Symbolic tray icon (`gram-symbolic`): `symbolic/apps/gram-symbolic.svg`
