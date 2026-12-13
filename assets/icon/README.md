# gram Application Icons

Original geometric vector artwork (Apache-2.0, zero external fonts or raster sources) inspired by gram's 5×5 pixelated field-edge status orb.

## Files

- `gram.svg` — Canonical full-colour application icon (`512×512` viewBox).
- `gram.tray-symbolic.svg` — Active tray icon with a filled Pixel Orb.
- `gram.tray-muted-symbolic.svg` — Muted tray icon with a hollow Pixel Orb.
- `gram.tray-needs-setup-symbolic.svg` — Needs-setup tray icon with an exclamation point beside the Pixel Orb.
- `macos/gram.tray-*-symbolic.png` & `@2x.png` — Pre-rendered `16×16` (1×) and `32×32` (2×) black-on-transparent PNGs from the three tray SVGs, embedded for macOS `NSStatusItem` template images.
- `hicolor/<size>x<size>/apps/gram.png` — Pre-rendered freedesktop hicolor PNG sizes (`16`, `22`, `24`, `32`, `48`, `64`, `128`, `256`, `512` px).
- `../icon.svg` — Symlink to `gram.svg`. Editors and project tools that look for `assets/icon.svg` (T3 Code, for example) show it as the project icon.
- `gram.icns` — macOS icon archive containing PNG representations from `16×16` to `1024×1024` (`512@2x`).

## Regenerating Raster Icons

Edit `gram.svg` (or the tray SVGs), then regenerate the hicolor PNGs, `gram.icns`, and `macos/` template PNGs:

```sh
scripts/render-icons.sh
```

Requires `rsvg-convert` (`librsvg`) and `python3`.

Edit the three tray SVGs by hand. They use `currentColor` and whole-pixel coordinates on a `16×16` grid, so `16×16` and `32×32` macOS template PNGs stay pixel-aligned without anti-aliasing.

## Icon Names and Install Paths

On Linux, `scripts/install.sh` installs the icon theme files under `$XDG_DATA_HOME/icons/hicolor/` (usually `~/.local/share/icons/hicolor/`):

- App icon (`Icon=gram` in `data/gram.desktop`): `scalable/apps/gram.svg` and `{16x16,22x22,24x24,32x32,48x48,64x64,128x128,256x256,512x512}/apps/gram.png`
- Symbolic tray icons live in `symbolic/apps/`. Their names match the SVG filenames without the extension.

`gram reset` removes the per-user icons, including the tray icons' names from before #100 (`gram-symbolic`, `gram-muted-symbolic`, `gram-needs-setup-symbolic`). The Arch package installs the same files under `/usr/share/icons/hicolor/`, where pacman manages them.
The release bundle also keeps a copy under `share/icons/hicolor/`.
The tray advertises the bundle's `share/icons` directory as its `IconThemePath`, so a panel can find the SVGs after an in-app update.
Waybar recolours the symbolic icons to match its foreground, including when it loads them from the bundle.

### Tray icon names and Qt panels

Omarchy's Quickshell bar finds a tray icon with Qt's `QIcon::fromTheme`. It paints the bar's foreground colour through the icon's alpha when the name ends in `-symbolic`. Two Qt behaviours matter:

- A running Qt process keeps the icon folders it read at startup. Icons that gram installs later, such as a new `hicolor/symbolic/apps/` folder, can stay invisible to the bar until it restarts. Qt also keeps each name's lookup result for the life of the process.
- On a miss, Qt drops the last `-` part of the name and tries again. The old name `gram-symbolic` reached `gram`, the opaque app icon, and the bar painted it as a solid square (#100).

So no tray name starts with `gram-`. On a miss, `gram.tray-symbolic` falls back only to `gram.tray`, which does not exist, and Qt returns nothing. Quickshell then loads `<IconThemePath>/<IconName>` as a file, with no extension. The release bundle keeps an extensionless copy of each tray SVG in `share/icons/` for that step. The `no_tray_icon_name_falls_back_to_another_icon` test keeps new names safe.

At the bar's default 12 px on a 1× display, the Pixel Orb's 2 px dots fall between pixels and look soft. At 1.5× and 2×, and at 16 px or more, they are sharp.
