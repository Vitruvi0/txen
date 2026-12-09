<p align="center"><img src="assets/txen.svg" width="96" alt="txen icon"></p>

<h1 align="center">txen</h1>

<p align="center">
A native, keyboard-driven image editor for <b>mixing</b>: layers with blends and fades,
high-quality <b>ASCII art and block graphics</b>, <b>AI subject selection</b>, fast background changes
and <b>animated wallpapers</b>.
</p>

<p align="center">
<a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-f5f5f5?style=flat-square&labelColor=0f0f0f"></a>
<img alt="Rust 2024" src="https://img.shields.io/badge/rust-2024-f5f5f5?style=flat-square&labelColor=0f0f0f">
<img alt="Platform: Linux" src="https://img.shields.io/badge/platform-linux-f5f5f5?style=flat-square&labelColor=0f0f0f">
</p>

<p align="center">
<img src="docs/media/screenshot.png" alt="txen: a marble head that fades from photo into ASCII art over a halftone backdrop, with the layer and properties panels">
</p>

---

txen is written in Rust with [egui](https://github.com/emilk/egui). It has a monochrome, terminal-style
interface: monospace type, 1 px borders, `[ buttons ]` and a `txen:~$` command line. Everything can be
done from the keyboard.

## Features

- **Layers.** 14 blend modes (multiply, screen, overlay, soft light, difference…), opacity, directional and radial
  fades, solo, drag-to-reorder and undo/redo.
- **ASCII and blocks engine.** The engine follows published research (see [How the ASCII engine works](#how-the-ascii-engine-works)):
  - *tone* mode: glyph coverage is measured from the font, compared in linear light, with error-diffusion dithering;
  - *shape* mode: shape vectors match each cell to the glyph that follows its structure;
  - edge-aware characters, half blocks, quadrants, braille and halftone dots;
  - custom character sets, colored ink and paper.
- **AI subject selection.** One click, using [BiRefNet](https://github.com/ZhengPeng7/BiRefNet) through ONNX Runtime,
  locally on the CPU. For flat backgrounds, a pixel-exact *by color* key is also available.
- **Background change.** Keep, make transparent, fill with a color, or blur. *Sublayers* give the subject its
  own effect, blend and motion over the background.
- **Color tools.** Recolor one hue (tint or two-color gradient) and pick from the dominant colors.
  Also threshold, negative and black-point levels.
- **Animation.** The particles move: characters drift, ripple, twinkle and flicker, while the image stays still.
  Loops are seamless, and you can export GIF, MP4 or WebM up to lossless, or set the loop as a video wallpaper.
- **Export.** PNG, plain text (`.txt`), ANSI-colored text (`.ans`), GIF, MP4 and WebM, at any resolution
  (document, screen, 1080p, 4K, vertical, square or `WxH`). ASCII layers are redrawn at the final size,
  so their pixels are never scaled up.
- **Project files.** `.txen` saves every layer, parameter, image and mask in one file with a readable text header.
- **Many formats.** Opens PNG, JPEG, WebP, BMP, GIF and TIFF natively. With ImageMagick installed it also
  opens AVIF, HEIC, JPEG XL, SVG, PSD and camera RAW.

## Gallery

The same head in each mode of the engine (8 px cells, shown at 1:1):

<p align="center">
<img src="docs/media/modes.png" alt="The same marble head rendered in tone, shape with edges, halftone, braille, half blocks and quadrants">
</p>

Particles in motion: a seamless loop exported by txen (*shape* mode, *dust* style). The characters move; the image stays still.

<p align="center">
<img src="docs/media/particles.gif" alt="ASCII characters drifting and ripples crossing a marble head, looping">
</p>

## Installation

You need a recent stable [Rust toolchain](https://rustup.rs) (edition 2024).

```sh
cargo install --git https://github.com/Vitruvi0/txen --locked
```

Or from a clone:

```sh
git clone https://github.com/Vitruvi0/txen
cd txen
cargo install --path . --locked
```

The build downloads the ONNX Runtime binaries (through the [`ort`](https://github.com/pykeio/ort) crate).

### Optional runtime tools

| Tool | Used for |
|---|---|
| [`ffmpeg`](https://ffmpeg.org) | MP4 / WebM export and wallpapers |
| [ImageMagick](https://imagemagick.org) (`magick`) | opening AVIF, HEIC, JPEG XL, SVG, PSD and RAW files |
| [Omarchy](https://omarchy.org) | the `wallpaper` command, which sets the exported loop as the desktop background |

### AI model

The first time you use **select subject (AI)**, txen downloads the BiRefNet *general* model (973 MB) into
`$XDG_CACHE_HOME/txen/` (or `~/.cache/txen/`). An internet connection is needed only that once.
Each selection then takes about 12 s on the CPU and up to ~9 GB of RAM.

## Usage

```sh
txen [image or project.txen …]
```

Open images with <kbd>Ctrl</kbd>+<kbd>O</kbd> or drop them onto the window. Each image becomes a layer.
Press <kbd>F1</kbd> for the full in-app reference.

### Shortcuts

| Key | Action |
|---|---|
| <kbd>Ctrl</kbd>+<kbd>Z</kbd> / <kbd>Ctrl</kbd>+<kbd>Y</kbd> | undo / redo |
| <kbd>Ctrl</kbd>+<kbd>O</kbd> | open images or a project |
| <kbd>Ctrl</kbd>+<kbd>S</kbd> / <kbd>Ctrl</kbd>+<kbd>E</kbd> | save the project / export |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> | copy the ASCII text of the active layer |
| <kbd>Ctrl</kbd>+<kbd>D</kbd> / <kbd>Del</kbd> | duplicate / delete the layer |
| <kbd>Ctrl</kbd>+<kbd>I</kbd> | negative |
| <kbd>Ctrl</kbd>+<kbd>A</kbd> | select all (removes the subject mask) |
| <kbd>F2</kbd> | rename the active layer |
| Arrows (<kbd>Shift</kbd> ×10) | move the active layer |
| <kbd>PgUp</kbd> / <kbd>PgDn</kbd> | previous / next layer |
| <kbd>Space</kbd> | play / stop the animation |
| <kbd>:</kbd> | command line (<kbd>Esc</kbd> to leave) |

### Command line

Press <kbd>:</kbd> and type a command. Any layer parameter can be set directly (`cell 8` is the same as `set cell 8`).

```text
fx shape                  ASCII effect: none tone shape halftone half quad braille
charset lines             character set: ascii classic shades binary lines dots, or your own characters
blend multiply            blend mode of the active layer
subject                   select the subject with AI   (subject color: by color)
bg blur 12                background: keep | transparent | color #hex | blur [radius]
sub                       sublayer that holds only the subject
recolor #3060ff           change one hue   (recolor_to, recolor_mode tint|gradient)
anim dust                 motion style: still breath dust wave glitch
size 4k                   export resolution
export out.mp4            export: .png .txt .ans .gif .mp4 .webm  (.txen saves the project)
wallpaper                 export the loop and set it as the wallpaper (Omarchy)
```

Type `help` to list every command and parameter.

## How the ASCII engine works

The engine combines **tone**, **shape** and **edges**. The design and its sources are in
[`docs/ascii-research.md`](docs/ascii-research.md). They include Xu, Zhang & Wong's work on structure-based
ASCII art, Alex Harri's shape vectors, chafa's block symbols and XDoG edge detection. Every choice in
`src/ascii.rs` points to a section of that document.

## Development

```sh
cargo run --release        # build and run
cargo test --release       # test suite (load_via_magick needs ImageMagick)
```

Manual tests on a real image, ignored by default:

```sh
SAMPLE=img.jpg OUT=dir      cargo test --release preview -- --ignored      # every ASCII mode
SAMPLE=img.jpg OUT=mask.png cargo test --release subject -- --ignored      # AI mask (KEY=1: by color)
SAMPLE=img.jpg OUT=dir      cargo test --release anim_export -- --ignored  # MP4/GIF loop export
```

| File | Contents |
|---|---|
| `src/main.rs` | app, interface, shortcuts, command line, undo/redo |
| `src/doc.rs` | document, layers, per-layer pipeline, compositing, blend modes, animation, `.txen` files |
| `src/ascii.rs` | ASCII and blocks engine, text export |
| `src/segment.rs` | model download and subject-mask inference |

txen is developed on Linux (Wayland). Other platforms are untested.

## Credits

- [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono), patched by [Nerd Fonts](https://www.nerdfonts.com),
  under the SIL Open Font License 1.1 ([`assets/OFL.txt`](assets/OFL.txt)). It is embedded both as the
  interface font and as the source of the ASCII glyphs.
- [BiRefNet](https://github.com/ZhengPeng7/BiRefNet) by Peng Zheng et al. (MIT), with the ONNX export published by
  [rembg](https://github.com/danielgatis/rembg).
- Sample image in the screenshots: *Marble portrait head of Antinoos*, The Metropolitan Museum of Art,
  [Open Access](https://www.metmuseum.org/art/collection/search/257825) (CC0).
- [egui / eframe](https://github.com/emilk/egui), [image](https://github.com/image-rs/image),
  [ab_glyph](https://github.com/alexheretic/ab-glyph), [ort](https://github.com/pykeio/ort),
  [rfd](https://github.com/PolyMeilex/rfd).

## License

[MIT](LICENSE). The embedded font is under the [SIL OFL 1.1](assets/OFL.txt).
