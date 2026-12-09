# Research: generating quality ASCII art

Theoretical basis of the `src/ascii.rs` engine. Every choice in the code must point to a section of this file.
Update it when the algorithm changes.

## 1. Two families of ASCII art

| Family | Idea | Reference |
|---|---|---|
| **Tone-based** | each cell becomes the character whose *amount of ink* approximates the brightness of the cell. It is a dithering problem with characters. | Xu, Zhang, Wong 2010 (§2, they define it this way); Knuth, *Fonts for digital halftones* |
| **Structure-based** | the characters follow the *edges* of the image with their shape (`/ | \ _ ( )`). | Xu, Zhang, Wong, *Structure-based ASCII Art*, ACM TOG 29(4), 2010; Xu et al., *ASCII Art Synthesis from Natural Photographs*, IEEE TVCG 23(8), 2017 |

Tone-based gives "halftone-like" results and wants many cells; structure-based holds up at low resolution but
requires understanding the shape. A good generator combines the two: **tone + shape + edges**.

## 2. Tone-based done well

1. **Coverage measured, not ordered by hand.** The density of each glyph is measured by rasterizing the font
   used for the render (mean of the coverage pixels). The order " .:-=+*#%@" is an approximation; the real
   coverage depends on the font. It is normalized: minimum coverage → 0, maximum → 1.
2. **Linear light.** A white character on black emits light proportional to its coverage, so the
   comparison must be made in linear light (sRGB → linear, `((c+0.055)/1.055)^2.4`), not on the raw sRGB values.
   Relative luminance: `Y = 0.2126 R + 0.7152 G + 0.0722 B` (in linear).
3. **Error-diffusion dithering on the grid of cells.** Floyd–Steinberg (weights 7/16, 3/16, 5/16, 1/16)
   spreads the gap between the wanted tone and the coverage of the chosen glyph to the neighboring cells:
   gradations stay smooth even with few characters. Atkinson (1/8 to 6 neighbors, loses 1/4 of the error) gives
   more contrast.
4. Contrast, brightness and gamma are applied in perceptual space before going back to linear.

## 3. Shape: "ASCII characters are not pixels" (Alex Harri, 2025)

Source: https://alexharri.com/blog/ascii-rendering

- A character is not a pixel: it has a shape. Each glyph is described with a 6-component **shape vector**:
  how much of 6 sampling circles (2 columns × 3 rows, **staggered**: left column lower down,
  right one higher up, radius a little larger than necessary so as not to leave holes) is covered by the glyph.
- **Per-component normalization**: `v_i(c) /= max_c v_i(c)`.
- For each cell of the image the same vector is computed with the mean brightness inside each circle, and the
  glyph at **minimum Euclidean distance** is chosen (the squared distance is enough). With ~95 glyphs the
  exhaustive search is cheap; k-d tree and quantized cache (5 bits per component) are needed only on GPU/realtime.
- **Global contrast boost**: `m = max_i s_i; s_i' = (s_i/m)^e · m`. It makes soft borders sharper.
- **Directional contrast boost**: 10 circles *outside* the cell sample the neighboring cells. For each
  inner component `i`: `m_i = max(s_i, max_{j∈A(i)} x_j)`, `s_i' = (s_i/m_i)^e · m_i` with
  `A = [[0,1,2,4],[0,1,3,5],[2,4,6],[3,5,7],[4,6,8,9],[5,7,8,9]]`.
  Inner order: 0 top-left, 1 top-right, 2 middle-left, 3 middle-right, 4 bottom-left, 5 bottom-right.
  Outer order: 0,1 above (left, right); 2,4,6 on the left (top, middle, bottom); 3,5,7 on the right; 8,9 below.
  First the directional one, then the global one. Mapping a single outer circle per inner one creates the
  "staircase" artifact.
- The vectors depend on the font: they are recomputed from the embedded font at startup.

## 4. Oriented edges (Acerola style, XDoG)

- **Difference of Gaussians** (Winnemöller et al., *XDoG*, Computers & Graphics 2012) as a pre-filter: clean,
  pleasant lines without post-processing.
- **Sobel** on the DoG for the gradient; the edge character follows the orientation: `- / | \` (Acerola 2024
  overlays these characters on the luminance-only pass).
- Known problem: voting the direction per pixel puts an edge in every "dirty" cell. Robust solution:
  **structure tensor** per cell (`Jxx=ΣGx², Jyy=ΣGy², Jxy=ΣGxGy`), orientation `θ = ½·atan2(2Jxy, Jxx−Jyy)` and
  **coherence** `((λ1−λ2)/(λ1+λ2))`; the edge character is used only if energy *and* coherence exceed the threshold.
- With cells that are too large the edges merge: the threshold must be scaled with the size of the cell.

## 5. Blocks and two-color symbols (chafa)

Source: chafa by Hans Petter Jansson (`chafa-canvas.c`, `chafa-work-cell.c`), retroglyph-core.

- A terminal gives **one foreground color and one background color per cell**. For each candidate symbol the
  subpixels of the cell are split into the two sets (inside/outside the symbol), the mean color of each
  is taken and the squared error is summed; the symbol with the minimum error wins.
- `▀` (half block): 1×2 subpixels, fg = top half, bg = bottom half: it doubles the vertical resolution.
- Quadrants `▖▗▘▝▚▞▙▛▜▟▌▐▄▀█`: 2×2 subpixels, exhaustive search over the 2^4 partitions.
- Braille `⠀-⣿`: 2×4 monochrome dots, threshold + dithering is applied.
- With equal error the simpler pattern is preferred (a space for a flat block).

## 6. Other lessons

- The height/width ratio of the cell must be taken from the real metrics of the font (advance and
  ascender/descender), not from a made-up 2:1; otherwise the image comes out squashed in the exported text.
- The color per cell ("original" mode) is taken as the linear mean of the pixels of the cell.
- Cells with alpha < 0.5 stay empty: this way the ASCII can be limited to the cut-out subject.
- Deterministic noise/glitch (fixed seed) for repeatable creative variations.

## Sources

- Xu, Zhang, Wong — *Structure-based ASCII Art*, ACM TOG 2010 — https://www.cg.tuwien.ac.at/courses/CA/material/papers/AsciiArt.pdf
- Xu et al. — *ASCII Art Synthesis from Natural Photographs*, IEEE TVCG 2017 — https://research.polyu.edu.hk/en/publications/ascii-art-synthesis-from-natural-photographs/
- *Texture-Aware ASCII Art Synthesis with Proportional Fonts* (Expressive 2015) — https://diglib.eg.org/handle/10.2312/exp20151191
- Alex Harri — *ASCII characters are not pixels* (2025) — https://alexharri.com/blog/ascii-rendering
- Winnemöller et al. — *XDoG* (2012) — https://users.cs.northwestern.edu/~sco590/winnemoeller-cag2012.pdf
- chafa — https://github.com/hpjansson/chafa
- *Evaluating Machine Learning Approaches for ASCII Art Generation* (2025) — https://arxiv.org/pdf/2503.14375
- libcaca, study on dithering and color ASCII — https://gitea.zoy.org/cacalabs/web/raw/branch/master/www/study/index.html

## Current tuning in the code (`src/ascii.rs`)

Values chosen by trying on real images (`cargo test --release preview -- --ignored`, see the `preview` test):

- Shape circles: columns at x = 0.27 / 0.73 of the width, rows at 1/6, 1/2, 5/6 of the height, stagger
  ±0.04, radius 0.36 × width. Glyph vectors computed on a raster 16 px wide.
- Shape sharpness (exponent of the contrast, §3): 1.6 by default.
- Tone: gamma 1 = linear light (§2). Gamma 2.2 gives back the "classic" perceptual mapping, lighter.
- Edges (§4): DoG with σ = sampling width of the cell / 4 (before, /6 took the grain of halftone
  screens for an edge), minimum coherence 0.75, energy threshold that goes down with the "edges" slider.
- Cells: text = real ratio of the font (JetBrains Mono ≈ 2.2); 1×2 half blocks and 2×4 braille on a
  1:2 cell, 2×2 quadrants on a square cell, so the subpixels in the image are square. The text
  exported to a terminal comes out slightly deformed for these modes: it is the price of a faithful image.
- The sampling grid stays under 2.5 million pixels (it reduces the subsamples per cell if needed).
