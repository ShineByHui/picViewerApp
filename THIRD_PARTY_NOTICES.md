# Third-party notices

## qView

- Upstream: https://github.com/jurplel/qView
- License: GNU General Public License v3.0
- Used for: UI layout, wording, menu/shortcut/settings structure, options dialog design,
  welcome/about screens, and the bundled Lato/Material Icons fonts.

This project is an independent Rust + GPUI reimplementation of qView's interface.
It is not affiliated with or endorsed by the qView authors.

## Lato

- Files: `assets/fonts/Lato-Regular.ttf`, `assets/fonts/Lato-Light.ttf`
- Designer: Łukasz Dziedzic
- License: SIL Open Font License, Version 1.1
- Source: https://www.latofonts.com/
- Full license text: `licenses/OFL-1.1.txt`

The fonts are used by the Welcome and About screens, matching qView.

## Material Icons Outlined

- File: `assets/fonts/MaterialIconsOutlined-Regular.otf`
- License: Apache License, Version 2.0
- Source: https://fonts.google.com/icons
- Full license text: `licenses/Apache-2.0.txt`

Used for the settings category icons and the custom context-menu icons.

## Rust crates

The application depends on `gpui-kit` (which brings in GPUI/GPUI Base), `serde`,
`serde_json`, `image`, `chrono`, `mime_guess`, `raw-window-handle`, `smallvec`,
`futures`, `url`, `usvg`, and on macOS `objc2` / `objc2-app-kit` /
`objc2-core-graphics`. Their licenses are listed in their respective crates and
in `Cargo.lock`.

Notable additions:

- `jxl-oxide` (MIT/Apache-2.0): JPEG XL decoding
- `heic-decoder` (MIT/Apache-2.0): HEIC/HEIF decoding
- `hayro-jpeg2000` (MIT/Apache-2.0): JPEG 2000 decoding
- `avif-rust` (MIT): AVIF decoding
- `qcms` (MIT): ICC color management transforms
- `fast_image_resize` (MIT OR Apache-2.0): SIMD image resampling for the
  filtering/scaling settings (optional `fast-resize` feature)
- `trash` (MIT): Recycle Bin / freedesktop Trash on Windows and Linux

## qView translation catalogs

- Files: `assets/i18n/*.json`
- Source: https://github.com/jurplel/qView (`i18n/qview_*.ts`, qView 7.0)
- License: GPL-3.0-or-later, same as this project

The JSON maps are generated from the upstream `.ts` catalogs; menu mnemonics and
empty/unfinished translations are stripped. They are used for menu/context-menu
localization.

## App icon

- File: `assets/AppIcon.icns`
- Source: qView `dist/mac/qView.icns` (GPL-3.0-or-later)
- Used by `scripts/bundle-macos.sh` for the generated `.app` and by
  `scripts/bundle-linux.sh` for the hicolor icon.

## Demo image

`docs/demo.jpg` was generated for this repository with a small Pillow script
(gradient + soft radial blobs), so it is original content for these screenshots.
