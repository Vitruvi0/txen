//! ASCII / blocks engine. Theory and sources: docs/ascii-research.md (the § in the comments point there).
use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use image::RgbaImage;
use std::sync::OnceLock;

pub const FONT_BYTES: &[u8] = include_bytes!("../assets/JetBrainsMonoNerdFont-Regular.ttf");
const EDGE_CHARS: [char; 4] = ['-', '\\', '|', '/']; // orientation 0°, 45°, 90°, 135° (y pointing down)
const SHADES: [char; 5] = [' ', '░', '▒', '▓', '█'];
const QUADS: [char; 16] = [' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█'];
const MAX_GRID: usize = 2_500_000; // shortcut: cap on sampling pixels to keep memory under ~40MB, raise if tiny cells on huge images are needed

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode { None, Tone, Shape, Halftone, Half, Quad, Braille }
impl Mode {
    pub const ALL: [(Mode, &'static str); 7] = [
        (Mode::None, "none"), (Mode::Tone, "tone"), (Mode::Shape, "shape"), (Mode::Halftone, "halftone"),
        (Mode::Half, "half"), (Mode::Quad, "quad"), (Mode::Braille, "braille"),
    ];
    pub fn name(self) -> &'static str { Self::ALL.iter().find(|m| m.0 == self).unwrap().1 }
    pub fn parse(s: &str) -> Option<Mode> { Self::ALL.iter().find(|m| m.1 == s).map(|m| m.0) }
    pub fn text(self) -> bool { matches!(self, Mode::Tone | Mode::Shape) }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dither { None, Floyd, Atkinson }

/// particle motion at one instant of the loop (set by the animation; None = still image)
#[derive(Clone, Copy, PartialEq, Debug)]
/// jitter and ripple are in cells: the same value stays proportional at any cell size
pub struct Motion { pub jitter: f32, pub ripple: f32, pub ripple_len: f32, pub ripple_dir: f32, pub twinkle: f32, pub t: f32 }

#[derive(Clone, PartialEq, Debug)]
pub struct FxParams {
    pub mode: Mode,
    pub cell: u32,         // cell width in image pixels
    pub charset: String,
    pub contrast: f32,
    pub bright: f32,
    pub gamma: f32,        // 1 = physically correct linear light (§2), 2.2 = "classic" perceptual mapping
    pub invert: bool,
    pub dither: Dither,
    pub sharp: f32,        // shape contrast exponent (§3), 1 = off
    pub edges: f32,        // 0 = no oriented edges (§4), 1 = maximum
    pub orig_color: bool,  // image colors or a single ink
    pub ink: [u8; 3],
    pub paper_on: bool,
    pub paper: [u8; 3],
    pub noise: f32,
    pub seed: u32,
    pub circle: bool,      // halftone: circles instead of squares
    pub gap: f32,
    pub size_lum: bool,
    pub motion: Option<Motion>,
}

impl Default for FxParams {
    fn default() -> Self {
        Self { mode: Mode::None, cell: 10, charset: CHARSETS[0].1.into(), contrast: 1.0, bright: 0.0, gamma: 1.0,
            invert: false, dither: Dither::Floyd, sharp: 1.6, edges: 0.0, orig_color: true, ink: [220, 220, 220],
            paper_on: false, paper: [15, 15, 15], noise: 0.0, seed: 1, circle: false, gap: 0.1, size_lum: true, motion: None }
    }
}

pub const CHARSETS: [(&str, &str); 6] = [
    ("ascii", " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~"),
    ("classic", " .:-=+*#%@"),
    ("shades", " ░▒▓█"),
    ("binary", " 01"),
    ("lines", " -_|/\\()<>^v"),
    ("dots", " .·:•●"),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cell { pub ch: char, pub fg: [u8; 3], pub bg: Option<[u8; 3]> }

pub struct AsciiOut { pub image: RgbaImage, pub cols: usize, pub cells: Vec<Cell> }

impl AsciiOut {
    pub fn text(&self) -> String {
        self.cells.chunks(self.cols.max(1))
            .map(|row| row.iter().map(|c| c.ch).collect::<String>().trim_end().to_string())
            .collect::<Vec<_>>().join("\n")
    }
    /// text with ANSI truecolor colors, to `cat` in a terminal
    pub fn ansi(&self) -> String {
        let mut s = String::new();
        for row in self.cells.chunks(self.cols.max(1)) {
            for c in row {
                if c.ch == ' ' && c.bg.is_none() { s.push_str("\x1b[0m "); continue; }
                s += &format!("\x1b[0;38;2;{};{};{}m", c.fg[0], c.fg[1], c.fg[2]);
                if let Some(b) = c.bg { s += &format!("\x1b[48;2;{};{};{}m", b[0], b[1], b[2]); }
                s.push(c.ch);
            }
            s.push_str("\x1b[0m\n");
        }
        s
    }
}

// ---------- font and glyphs ----------

pub fn font() -> &'static FontRef<'static> {
    static F: OnceLock<FontRef<'static>> = OnceLock::new();
    F.get_or_init(|| FontRef::try_from_slice(FONT_BYTES).expect("invalid embedded font"))
}

/// text cell height / width, from the font's real metrics (§6)
pub fn cell_ratio() -> f32 {
    let f = font();
    let s = f.as_scaled(PxScale::from(1.0));
    s.height() / s.h_advance(f.glyph_id('M'))
}

/// glyph coverage in a w×h cell (0..1 per pixel)
fn raster(c: char, w: usize, h: usize) -> Vec<f32> {
    let f = font();
    let scale = PxScale { x: w as f32 * cell_ratio(), y: h as f32 }; // advance = exactly w
    let mut buf = vec![0.0f32; w * h];
    let g = f.glyph_id(c).with_scale_and_position(scale, point(0.0, f.as_scaled(scale).ascent()));
    if let Some(o) = f.outline_glyph(g) {
        let b = o.px_bounds();
        o.draw(|x, y, cov| {
            let (px, py) = (b.min.x as i32 + x as i32, b.min.y as i32 + y as i32);
            if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                let i = py as usize * w + px as usize;
                buf[i] = (buf[i] + cov).min(1.0);
            }
        });
    }
    buf
}

/// 6 staggered inner circles + 10 outer ones, as pixel offsets from the cell origin (§3)
struct Circles { int: Vec<Vec<(i32, i32)>>, ext: Vec<Vec<(i32, i32)>> }

fn circles(w: usize, h: usize) -> Circles {
    const ST: f32 = 0.04; // vertical stagger: left column lower, right column higher
    const XS: [f32; 2] = [0.27, 0.73];
    const YS: [f32; 3] = [1.0 / 6.0, 0.5, 5.0 / 6.0];
    let third = 1.0 / 3.0;
    let int: Vec<(f32, f32)> = (0..6).map(|i| {
        let c = i % 2;
        (XS[c], YS[i / 2] + if c == 0 { ST } else { -ST })
    }).collect();
    let ext = [
        (XS[0], YS[0] - third + ST), (XS[1], YS[0] - third - ST),
        (XS[1] - 1.0, YS[0] + ST), (XS[0] + 1.0, YS[0] - ST),
        (XS[1] - 1.0, YS[1] + ST), (XS[0] + 1.0, YS[1] - ST),
        (XS[1] - 1.0, YS[2] + ST), (XS[0] + 1.0, YS[2] - ST),
        (XS[0], YS[2] + third + ST), (XS[1], YS[2] + third - ST),
    ];
    let r = 0.36 * w as f32; // slightly larger than needed so no holes are left
    let pix = |(cx, cy): (f32, f32), clip: bool| {
        let (cx, cy) = (cx * w as f32, cy * h as f32);
        let mut v = vec![];
        for y in (cy - r).floor() as i32..=(cy + r).ceil() as i32 {
            for x in (cx - r).floor() as i32..=(cx + r).ceil() as i32 {
                let inside = (x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2) <= r * r;
                if inside && (!clip || (x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h)) { v.push((x, y)); }
            }
        }
        if v.is_empty() { v.push((cx as i32, cy as i32)); }
        v
    };
    Circles { int: int.into_iter().map(|c| pix(c, true)).collect(), ext: ext.into_iter().map(|c| pix(c, false)).collect() }
}

/// normalized coverage (§2) and per-component normalized shape vector (§3) of each glyph
fn analyze(chars: &[char]) -> (Vec<f32>, Vec<[f32; 6]>) {
    let (aw, ah) = (16, (16.0 * cell_ratio()).round() as usize);
    let circ = circles(aw, ah);
    let mut cov = vec![];
    let mut shp = vec![];
    for &c in chars {
        let b = raster(c, aw, ah);
        cov.push(b.iter().sum::<f32>() / b.len() as f32);
        let mut v = [0.0; 6];
        for (i, pts) in circ.int.iter().enumerate() {
            v[i] = pts.iter().map(|&(x, y)| b[y as usize * aw + x as usize]).sum::<f32>() / pts.len() as f32;
        }
        shp.push(v);
    }
    let (lo, hi) = cov.iter().fold((f32::MAX, 0.0f32), |(a, b), &c| (a.min(c), b.max(c)));
    for c in &mut cov { *c = if hi > lo { (*c - lo) / (hi - lo) } else { 0.0 }; }
    for i in 0..6 {
        let m = shp.iter().map(|v| v[i]).fold(0.0f32, f32::max);
        if m > 0.0 { for v in &mut shp { v[i] /= m; } }
    }
    (cov, shp)
}

// ---------- color ----------

fn lin_lut() -> &'static [f32; 256] {
    static L: OnceLock<[f32; 256]> = OnceLock::new();
    L.get_or_init(|| std::array::from_fn(|i| {
        let c = i as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }))
}
fn to_srgb(l: f32) -> f32 {
    let l = l.clamp(0.0, 1.0);
    if l <= 0.003_130_8 { 12.92 * l } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}
fn to_u8(px: [f32; 4]) -> [u8; 3] { [0, 1, 2].map(|i| (to_srgb(px[i]) * 255.0 + 0.5) as u8) }
fn lum(px: [f32; 4]) -> f32 { 0.2126 * px[0] + 0.7152 * px[1] + 0.0722 * px[2] }

/// deterministic per-cell noise (splitmix32): same seed, same image
fn hash01(seed: u32, i: usize) -> f32 {
    let mut z = seed.wrapping_add((i as u32).wrapping_mul(0x9E37_79B9));
    z = (z ^ (z >> 16)).wrapping_mul(0x21F0_AAAD);
    z = (z ^ (z >> 15)).wrapping_mul(0x735A_2D97);
    (z ^ (z >> 15)) as f32 / u32::MAX as f32
}

// ---------- sampling ----------

/// sampling grid: alpha-weighted mean in linear light, box filter over each pixel's area
struct Grid { w: usize, h: usize, px: Vec<[f32; 4]> }

fn sample(src: &RgbaImage, gw: usize, gh: usize, fx: f32, fy: f32) -> Grid {
    let lut = lin_lut();
    let (iw, ih) = src.dimensions();
    let mut px = vec![[0.0f32; 4]; gw * gh];
    for gy in 0..gh {
        let y0 = (gy as f32 * fy) as u32;
        let y1 = (((gy + 1) as f32 * fy).ceil() as u32).max(y0 + 1).min(ih);
        for gx in 0..gw {
            let x0 = (gx as f32 * fx) as u32;
            let x1 = (((gx + 1) as f32 * fx).ceil() as u32).max(x0 + 1).min(iw);
            if x0 >= iw || y0 >= ih { continue; }
            let mut s = [0.0f32; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = src.get_pixel(x, y).0;
                    let a = p[3] as f32 / 255.0;
                    s[0] += lut[p[0] as usize] * a; s[1] += lut[p[1] as usize] * a; s[2] += lut[p[2] as usize] * a; s[3] += a;
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as f32;
            if s[3] > 0.0 { px[gy * gw + gx] = [s[0] / s[3], s[1] / s[3], s[2] / s[3], s[3] / n]; }
        }
    }
    Grid { w: gw, h: gh, px }
}

/// mean of a grid block, alpha-weighted
fn block_mean(g: &Grid, x0: usize, y0: usize, w: usize, h: usize) -> [f32; 4] {
    let mut s = [0.0f32; 4];
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let p = g.px[y * g.w + x];
            for i in 0..3 { s[i] += p[i] * p[3]; }
            s[3] += p[3];
        }
    }
    let n = (w * h) as f32;
    if s[3] > 0.0 { [s[0] / s[3], s[1] / s[3], s[2] / s[3], s[3] / n] } else { [0.0; 4] }
}

impl FxParams {
    /// perceptual brightness adjusted by contrast / brightness / inversion (§2.4)
    fn adjust(&self, l_lin: f32) -> f32 {
        let v = ((to_srgb(l_lin) - 0.5) * self.contrast + 0.5 + self.bright).clamp(0.0, 1.0);
        if self.invert { 1.0 - v } else { v }
    }
    fn color(&self, px: [f32; 4]) -> [u8; 3] { if self.orig_color { to_u8(px) } else { self.ink } }
}

/// error diffusion (§2.3). NaN = cell to skip. `q` returns the value chosen for the cell.
fn diffuse(vals: &mut [f32], w: usize, h: usize, kind: Dither, mut q: impl FnMut(usize, f32) -> f32) {
    let taps: &[(i32, i32, f32)] = match kind {
        Dither::None => &[],
        Dither::Floyd => &[(1, 0, 7.0 / 16.0), (-1, 1, 3.0 / 16.0), (0, 1, 5.0 / 16.0), (1, 1, 1.0 / 16.0)],
        Dither::Atkinson => &[(1, 0, 0.125), (2, 0, 0.125), (-1, 1, 0.125), (0, 1, 0.125), (1, 1, 0.125), (0, 2, 0.125)],
    };
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if vals[i].is_nan() { continue; }
            let e = vals[i] - q(i, vals[i]);
            for &(dx, dy, wt) in taps {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if nx >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let j = ny as usize * w + nx as usize;
                    if !vals[j].is_nan() { vals[j] += e * wt; }
                }
            }
        }
    }
}

fn gauss(v: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let r = (sigma * 3.0).ceil() as i32;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let ks: f32 = k.iter().sum();
    let pass = |src: &[f32], dx: usize, dy: usize| -> Vec<f32> {
        let mut out = vec![0.0; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut s = 0.0;
                for (j, kv) in k.iter().enumerate() {
                    let o = j as i32 - r;
                    let sx = (x as i32 + o * dx as i32).clamp(0, w as i32 - 1) as usize;
                    let sy = (y as i32 + o * dy as i32).clamp(0, h as i32 - 1) as usize;
                    s += kv * src[sy * w + sx];
                }
                out[y * w + x] = s / ks;
            }
        }
        out
    };
    pass(&pass(v, 1, 0), 0, 1)
}

/// edge character per cell: DoG → Sobel → structure tensor (§4). None if the cell has no sharp edge.
fn edge_cells(v: &[f32], g: &Grid, sw: usize, sh: usize, cols: usize, rows: usize, amount: f32) -> Vec<Option<char>> {
    let s1 = (sw as f32 / 4.0).max(0.6); // cell scale: fine texture (halftone screens, grain) must not become an edge (§4)
    let (a, b) = (gauss(v, g.w, g.h, s1), gauss(v, g.w, g.h, s1 * 1.6));
    let d: Vec<f32> = a.iter().zip(&b).map(|(a, b)| a - b).collect();
    let at = |x: i32, y: i32| d[y.clamp(0, g.h as i32 - 1) as usize * g.w + x.clamp(0, g.w as i32 - 1) as usize];
    let thr = 0.002 * (1.0 - amount).powi(2) + 0.000_02; // minimum DoG gradient energy per pixel
    let mut out = vec![None; cols * rows];
    for cy in 0..rows {
        for cx in 0..cols {
            let (mut jxx, mut jyy, mut jxy) = (0.0f32, 0.0f32, 0.0f32);
            for y in cy * sh..(cy + 1) * sh {
                for x in cx * sw..(cx + 1) * sw {
                    let (x, y) = (x as i32, y as i32);
                    let gx = (at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1) - at(x - 1, y - 1) - 2.0 * at(x - 1, y) - at(x - 1, y + 1)) / 8.0;
                    let gy = (at(x - 1, y + 1) + 2.0 * at(x, y + 1) + at(x + 1, y + 1) - at(x - 1, y - 1) - 2.0 * at(x, y - 1) - at(x + 1, y - 1)) / 8.0;
                    jxx += gx * gx; jyy += gy * gy; jxy += gx * gy;
                }
            }
            let n = (sw * sh) as f32;
            let tr = jxx + jyy;
            let coh = ((jxx - jyy).powi(2) + 4.0 * jxy * jxy).sqrt() / tr.max(1e-12); // (λ1-λ2)/(λ1+λ2)
            if tr / n > thr && coh > 0.75 {
                let theta = 0.5 * (2.0 * jxy).atan2(jxx - jyy) + std::f32::consts::FRAC_PI_2; // edge ⟂ gradient
                let bin = (theta.rem_euclid(std::f32::consts::PI) / std::f32::consts::FRAC_PI_4).round() as usize % 4;
                out[cy * cols + cx] = Some(EDGE_CHARS[bin]);
            }
        }
    }
    out
}

// ---------- drawing ----------

fn blend(img: &mut RgbaImage, x: u32, y: u32, c: [u8; 3], a: f32) {
    if a <= 0.0 || x >= img.width() || y >= img.height() { return; }
    let p = img.get_pixel_mut(x, y);
    let da = p[3] as f32 / 255.0;
    let oa = a + da * (1.0 - a);
    for i in 0..3 { p[i] = ((c[i] as f32 * a + p[i] as f32 * da * (1.0 - a)) / oa + 0.5) as u8; }
    p[3] = (oa * 255.0 + 0.5) as u8;
}
/// whole-pixel rectangle: for adjacent cells (paper, half blocks) without semi-transparent seams
fn rect(img: &mut RgbaImage, x: f32, y: f32, w: f32, h: f32, c: [u8; 3]) {
    for py in y.round() as u32..(y + h).round() as u32 {
        for px in x.round() as u32..(x + w).round() as u32 { blend(img, px, py, c, 1.0); }
    }
}
/// antialiased rectangle: moves by fractions of a pixel without jumps (moving blocks)
fn rect_aa(img: &mut RgbaImage, x: f32, y: f32, w: f32, h: f32, c: [u8; 3], a: f32) {
    let cover = |p: f32, lo: f32, hi: f32| ((p + 1.0).min(hi) - p.max(lo)).clamp(0.0, 1.0);
    for py in y.max(0.0).floor() as u32..(y + h).max(0.0).ceil() as u32 {
        for px in x.max(0.0).floor() as u32..(x + w).max(0.0).ceil() as u32 {
            blend(img, px, py, c, a * cover(px as f32, x, x + w) * cover(py as f32, y, y + h));
        }
    }
}
fn disc(img: &mut RgbaImage, cx: f32, cy: f32, r: f32, c: [u8; 3], a: f32) {
    for py in (cy - r - 1.0).max(0.0) as u32..(cy + r + 1.0).max(0.0) as u32 {
        for px in (cx - r - 1.0).max(0.0) as u32..(cx + r + 1.0).max(0.0) as u32 {
            let d = ((px as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt();
            blend(img, px, py, c, a * (r - d + 0.5).clamp(0.0, 1.0));
        }
    }
}
/// glyph drawn at (x, y), possibly fractional: coverage is split over the 4 nearest pixels (bilinear)
fn blit(img: &mut RgbaImage, glyph: &[f32], gw: usize, x: f32, y: f32, c: [u8; 3], a: f32) {
    let (fx, fy) = (x.floor(), y.floor());
    let (ax, ay) = (x - fx, y - fy);
    let taps = [(0, 0, (1.0 - ax) * (1.0 - ay)), (1, 0, ax * (1.0 - ay)), (0, 1, (1.0 - ax) * ay), (1, 1, ax * ay)];
    for (j, &g) in glyph.iter().enumerate() {
        if g <= 0.0 { continue; }
        let (gx, gy) = ((j % gw) as i64 + fx as i64, (j / gw) as i64 + fy as i64);
        for (ox, oy, w) in taps {
            let (px, py) = (gx + ox, gy + oy);
            if w > 0.0 && px >= 0 && py >= 0 { blend(img, px as u32, py as u32, c, g * w * a); }
        }
    }
}

/// offset (dx, dy) and brightness of the particle in cell `i` (column cx, row cy).
/// Integer frequencies over the loop: at t and t+1 the particle is at the same point, so the loop closes.
fn particle(p: &FxParams, i: usize, cx: usize, cy: usize) -> (f32, f32, f32) {
    let Some(m) = p.motion else { return (0.0, 0.0, 1.0) };
    use std::f32::consts::TAU;
    let (h1, h2, h3) = (hash01(p.seed ^ 0x51ED_270B, i), hash01(p.seed ^ 0x2C1B_3C6D, i), hash01(p.seed ^ 0x6A09_E667, i));
    let k = 1.0 + (h3 * 2.0).floor(); // some particles run at twice the speed
    let cell = p.cell.max(2) as f32;
    let base = TAU * m.t * k;
    let mut dx = m.jitter * cell * (base + TAU * h1).sin();
    let mut dy = m.jitter * cell * (base + TAU * h2).cos() * 0.8;
    // wave travelling toward `ripple_dir` (degrees, 0 = rightward); particles oscillate crosswise
    let (ds, dc) = m.ripple_dir.to_radians().sin_cos();
    let wave = m.ripple * cell * (TAU * m.t - TAU * (cx as f32 * dc + cy as f32 * ds) / m.ripple_len).sin();
    dx -= ds * wave;
    dy += dc * wave;
    let bright = 1.0 - m.twinkle * (0.5 + 0.5 * (TAU * m.t * k + TAU * h3).sin());
    (dx, dy, bright)
}

// ---------- render ----------

pub fn render(src: &RgbaImage, p: &FxParams) -> AsciiOut {
    let (iw, ih) = (src.width() as usize, src.height() as usize);
    let cw = p.cell.max(2) as usize;
    let ratio = cell_ratio();
    // cell size and sampling subpixels per mode (§5, §6)
    let (ch, mut sw, sub_y) = match p.mode {
        Mode::Tone | Mode::Shape => ((cw as f32 * ratio).round() as usize, cw.min(8), 0),
        Mode::Halftone => (cw, 1, 1),
        Mode::Half => (cw * 2, 1, 2),
        Mode::Quad => (cw, 2, 2),
        Mode::Braille => (cw * 2, 2, 4),
        Mode::None => (cw, 1, 1),
    };
    let (cols, rows) = (iw.div_ceil(cw), ih.div_ceil(ch));
    let mut sh = if p.mode.text() { (sw as f32 * ratio).round() as usize } else { sub_y };
    while p.mode.text() && sw > 2 && cols * sw * rows * sh > MAX_GRID {
        sw -= 1;
        sh = (sw as f32 * ratio).round() as usize;
    }
    let g = sample(src, cols * sw, rows * sh, cw as f32 / sw as f32, ch as f32 / sh as f32);
    let v: Vec<f32> = g.px.iter().map(|&px| p.adjust(lum(px))).collect();
    let mut img = RgbaImage::new(iw as u32, ih as u32);
    let mut cells = vec![Cell { ch: ' ', fg: p.ink, bg: None }; cols * rows];
    let means: Vec<[f32; 4]> = (0..cols * rows).map(|i| block_mean(&g, (i % cols) * sw, (i / cols) * sh, sw, sh)).collect();
    let paper = |img: &mut RgbaImage, i: usize| {
        if p.paper_on && means[i][3] >= 0.5 {
            rect(img, ((i % cols) * cw) as f32, ((i / cols) * ch) as f32, cw as f32, ch as f32, p.paper);
        }
    };
    let bg = p.paper_on.then_some(p.paper);

    match p.mode {
        Mode::None => {}
        Mode::Tone | Mode::Shape => {
            let chars: Vec<char> = { let c: Vec<char> = p.charset.chars().collect(); if c.is_empty() { vec![' '] } else { c } };
            let (cov, shp) = analyze(&chars);
            let mut pick = vec![usize::MAX; cols * rows];
            if p.mode == Mode::Tone {
                // physically correct tone: coverage ∝ linear light, then error diffusion (§2)
                let mut t: Vec<f32> = means.iter().map(|m| if m[3] < 0.5 { f32::NAN } else { p.adjust(lum(*m)).powf(2.2 / p.gamma.max(0.05)) }).collect();
                diffuse(&mut t, cols, rows, p.dither, |i, val| {
                    let k = (0..chars.len()).min_by(|&a, &b| (cov[a] - val).abs().total_cmp(&(cov[b] - val).abs())).unwrap();
                    pick[i] = k;
                    cov[k]
                });
            } else {
                let circ = circles(sw, sh);
                let at = |x: i32, y: i32| v[y.clamp(0, g.h as i32 - 1) as usize * g.w + x.clamp(0, g.w as i32 - 1) as usize];
                const AFFECT: [&[usize]; 6] = [&[0, 1, 2, 4], &[0, 1, 3, 5], &[2, 4, 6], &[3, 5, 7], &[4, 6, 8, 9], &[5, 7, 8, 9]];
                for i in 0..cols * rows {
                    if means[i][3] < 0.5 { continue; }
                    let (ox, oy) = (((i % cols) * sw) as i32, ((i / cols) * sh) as i32);
                    let avg = |pts: &Vec<(i32, i32)>| pts.iter().map(|&(x, y)| at(ox + x, oy + y)).sum::<f32>() / pts.len() as f32;
                    let mut s: [f32; 6] = std::array::from_fn(|k| avg(&circ.int[k]));
                    let x: [f32; 10] = std::array::from_fn(|k| avg(&circ.ext[k]));
                    let e = p.sharp.max(1.0);
                    for k in 0..6 { // directional contrast, then global (§3)
                        let m = AFFECT[k].iter().map(|&j| x[j]).fold(s[k], f32::max);
                        if m > 0.0 { s[k] = (s[k] / m).powf(e) * m; }
                    }
                    let m = s.iter().copied().fold(0.0, f32::max);
                    if m > 0.0 { for k in &mut s { *k = (*k / m).powf(e) * m; } }
                    pick[i] = (0..chars.len()).min_by(|&a, &b| {
                        let d = |c: usize| (0..6).map(|k| (shp[c][k] - s[k]).powi(2)).sum::<f32>();
                        d(a).total_cmp(&d(b))
                    }).unwrap();
                }
            }
            let edges = if p.edges > 0.0 { edge_cells(&v, &g, sw, sh, cols, rows, p.edges) } else { vec![None; cols * rows] };
            let mut atlas_chars = chars.clone();
            atlas_chars.extend(EDGE_CHARS);
            let atlas: Vec<Vec<f32>> = atlas_chars.iter().map(|&c| raster(c, cw, ch)).collect();
            for i in 0..cols * rows {
                if pick[i] == usize::MAX { continue; }
                let mut k = pick[i];
                if let Some(e) = edges[i] { k = chars.len() + EDGE_CHARS.iter().position(|&c| c == e).unwrap(); }
                if hash01(p.seed, 2 * i) < p.noise { k = (hash01(p.seed, 2 * i + 1) * chars.len() as f32) as usize % chars.len(); }
                let fg = p.color(means[i]);
                cells[i] = Cell { ch: atlas_chars[k], fg, bg };
                paper(&mut img, i);
                let (dx, dy, lum) = particle(p, i, i % cols, i / cols);
                blit(&mut img, &atlas[k], cw, ((i % cols) * cw) as f32 + dx, ((i / cols) * ch) as f32 + dy, fg, lum);
            }
        }
        Mode::Halftone => {
            for i in 0..cols * rows {
                let m = means[i];
                if m[3] < 0.5 { continue; }
                let val = p.adjust(lum(m));
                let mut s = if p.size_lum { val } else { 1.0 };
                if hash01(p.seed, 2 * i) < p.noise { s = hash01(p.seed, 2 * i + 1); }
                let size = s * cw as f32 * (1.0 - p.gap);
                let (cx, cy) = (((i % cols) * cw) as f32 + cw as f32 / 2.0, ((i / cols) * ch) as f32 + ch as f32 / 2.0);
                let fg = p.color(m);
                paper(&mut img, i);
                let (dx, dy, lum) = particle(p, i, i % cols, i / cols);
                let (cx, cy) = (cx + dx, cy + dy);
                if p.circle { disc(&mut img, cx, cy, size / 2.0, fg, lum); } else { rect_aa(&mut img, cx - size / 2.0, cy - size / 2.0, size, size, fg, lum); }
                cells[i] = Cell { ch: SHADES[(s * 4.0).round() as usize], fg, bg };
            }
        }
        Mode::Half | Mode::Quad | Mode::Braille => {
            // subpixels: with "ink" a dithered threshold, in color the fg/bg with minimum error (chafa, §5)
            let (sx, sy) = (sw, sh);
            let mut on = vec![false; g.w * g.h];
            if !p.orig_color || p.mode == Mode::Braille {
                let mut t: Vec<f32> = g.px.iter().zip(&v).map(|(px, &val)| if px[3] < 0.5 { f32::NAN } else { val }).collect();
                diffuse(&mut t, g.w, g.h, p.dither, |i, val| {
                    let n = hash01(p.seed, i) < p.noise;
                    on[i] = (val >= 0.5) ^ n;
                    if on[i] ^ n { 1.0 } else { 0.0 }
                });
            }
            let (subw, subh) = (cw as f32 / sx as f32, ch as f32 / sy as f32);
            for i in 0..cols * rows {
                let (cx, cy) = (i % cols, i / cols);
                let subs: Vec<usize> = (0..sx * sy).map(|k| (cy * sy + k / sx) * g.w + cx * sx + k % sx).collect();
                let opaque: u32 = subs.iter().enumerate().filter(|&(_, &j)| g.px[j][3] >= 0.5).map(|(k, _)| 1 << k).sum();
                if opaque == 0 { continue; }
                let (x0, y0) = ((cx * cw) as f32, (cy * ch) as f32);
                let mean_of = |mask: u32| -> Option<[f32; 4]> {
                    let n = (0..subs.len()).filter(|k| mask >> k & 1 == 1).count();
                    (n > 0).then(|| {
                        let mut s = [0.0f32; 4];
                        for k in (0..subs.len()).filter(|k| mask >> k & 1 == 1) { for c in 0..3 { s[c] += g.px[subs[k]][c] / n as f32; } }
                        s[3] = 1.0;
                        s
                    })
                };
                let (pattern, fg, bgc) = if p.orig_color && p.mode != Mode::Braille {
                    let mut best = (f32::MAX, 0u32);
                    for pat in 0..(1u32 << subs.len()) {
                        if pat & !opaque != 0 { continue; }
                        let (f, b) = (mean_of(pat), mean_of(opaque & !pat));
                        let err: f32 = (0..subs.len()).filter(|k| opaque >> k & 1 == 1).map(|k| {
                            let c = if pat >> k & 1 == 1 { f } else { b }.unwrap();
                            (0..3).map(|j| (g.px[subs[k]][j] - c[j]).powi(2)).sum::<f32>()
                        }).sum();
                        if err < best.0 - 1e-6 { best = (err, pat); } // on a tie the simpler pattern wins
                    }
                    let pat = best.1;
                    (pat, mean_of(pat).map(to_u8), mean_of(opaque & !pat).map(to_u8))
                } else {
                    let pat: u32 = (0..subs.len()).filter(|&k| on[subs[k]]).map(|k| 1 << k).sum();
                    (pat, Some(p.color(mean_of(opaque).unwrap())), bg)
                };
                let paper_bg = if p.orig_color && p.mode != Mode::Braille { bgc } else { bg };
                if let Some(b) = paper_bg { rect(&mut img, x0, y0, cw as f32, ch as f32, b); }
                let fgc = fg.unwrap_or(p.ink);
                // in half blocks and quadrants the rectangles fill the cell: only the braille dots move
                let (mdx, mdy, lum) = if p.mode == Mode::Braille { particle(p, i, cx, cy) } else { (0.0, 0.0, 1.0) };
                for k in 0..subs.len() {
                    if pattern >> k & 1 == 0 { continue; }
                    let (kx, ky) = ((k % sx) as f32 * subw + x0, (k / sx) as f32 * subh + y0);
                    if p.mode == Mode::Braille { disc(&mut img, kx + subw / 2.0 + mdx, ky + subh / 2.0 + mdy, subw.min(subh) * 0.38, fgc, lum); }
                    else { rect(&mut img, kx, ky, subw, subh, fgc); }
                }
                let chr = match p.mode {
                    Mode::Half => [' ', '▀', '▄', '█'][pattern as usize],
                    Mode::Quad => QUADS[pattern as usize],
                    _ => char::from_u32(0x2800 + [0x01, 0x08, 0x02, 0x10, 0x04, 0x20, 0x40, 0x80].iter().enumerate()
                        .filter(|(k, _)| pattern >> k & 1 == 1).map(|(_, b)| b).sum::<u32>()).unwrap(),
                };
                cells[i] = Cell { ch: chr, fg: fgc, bg: paper_bg };
            }
        }
    }
    AsciiOut { image: img, cols, cells }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn solid(w: u32, h: u32, c: [u8; 4]) -> RgbaImage { RgbaImage::from_pixel(w, h, image::Rgba(c)) }
    fn p(mode: Mode) -> FxParams { FxParams { mode, cell: 8, charset: " .:@".into(), dither: Dither::None, ..Default::default() } }

    #[test]
    fn tone_extremes() {
        let r = render(&solid(64, 64, [255; 4]), &p(Mode::Tone));
        assert!(r.text().lines().next().unwrap().chars().all(|c| c == '@'), "white → densest glyph: {:?}", r.text());
        assert_eq!(render(&solid(64, 64, [0, 0, 0, 255]), &p(Mode::Tone)).text().trim(), "", "black → space");
        assert_eq!(render(&solid(64, 64, [255, 255, 255, 0]), &p(Mode::Tone)).text().trim(), "", "transparent → empty");
        let inv = FxParams { invert: true, ..p(Mode::Tone) };
        assert_eq!(render(&solid(64, 64, [255; 4]), &inv).text().trim(), "", "inverted");
    }

    #[test]
    fn shape_follows_halves() {
        // left half white: the chosen glyph must have more ink on the left than on the right
        let mut img = solid(80, 80, [0, 0, 0, 255]);
        for y in 0..80 { for x in 0..4 { img.put_pixel(x, y, image::Rgba([255; 4])); } }
        let pr = FxParams { charset: CHARSETS[0].1.into(), ..p(Mode::Shape) };
        let r = render(&img, &pr);
        let c = r.cells[r.cols * 2].ch; // first column, third row
        let chars: Vec<char> = pr.charset.chars().collect();
        let (_, shp) = analyze(&chars);
        let v = shp[chars.iter().position(|&x| x == c).unwrap()];
        assert!(v[0] + v[2] + v[4] > v[1] + v[3] + v[5], "glyph {c:?} is not left-heavy");
    }

    #[test]
    fn edges_orientation() {
        // sharp vertical edge → '|', horizontal edge → '-'
        let mut vert = solid(160, 160, [0, 0, 0, 255]);
        let mut hor = vert.clone();
        for y in 0..160 { for x in 0..160 {
            if x >= 84 { vert.put_pixel(x, y, image::Rgba([255; 4])); }
            if y >= 84 { hor.put_pixel(x, y, image::Rgba([255; 4])); }
        } }
        let pe = FxParams { edges: 0.8, ..p(Mode::Tone) };
        assert!(render(&vert, &pe).text().contains('|'), "{}", render(&vert, &pe).text());
        assert!(render(&hor, &pe).text().contains('-'), "{}", render(&hor, &pe).text());
    }

    #[test]
    fn particles_loop() {
        let mut img = solid(64, 64, [0, 0, 0, 255]);
        for y in 0..64 { for x in 0..64 { if (x / 8 + y / 8) % 2 == 0 { img.put_pixel(x, y, image::Rgba([255; 4])); } } }
        let at = |t: f32| FxParams { motion: Some(Motion { jitter: 0.3, ripple: 0.2, ripple_len: 6.0, ripple_dir: 30.0, twinkle: 0.3, t }), ..p(Mode::Tone) };
        let (a, b, c) = (render(&img, &at(0.0)), render(&img, &at(1.0)), render(&img, &at(0.25)));
        assert_eq!(a.image, b.image, "t=0 and t=1 coincide");
        assert_ne!(a.image, c.image, "mid-loop the particles have moved");
        assert_eq!(a.text(), c.text(), "the characters move, they do not change");
    }

    #[test]
    fn blocks_two_colors() {
        // top half red, bottom blue → '▀' red on blue
        let mut img = solid(8, 16, [0, 0, 255, 255]);
        for y in 0..8 { for x in 0..8 { img.put_pixel(x, y, image::Rgba([255, 0, 0, 255])); } }
        let r = render(&img, &p(Mode::Half));
        assert!(matches!(r.cells[0], Cell { ch: '▀', fg: [255, 0, 0], bg: Some([0, 0, 255]) } | Cell { ch: '▄', fg: [0, 0, 255], bg: Some([255, 0, 0]) }), "{:?}", r.cells[0]);
        let b = render(&solid(16, 32, [255; 4]), &FxParams { orig_color: false, ..p(Mode::Braille) });
        assert_eq!(b.cells[0].ch, '⣿');
    }
}

/// preview of every mode on a real image, to tune the engine by eye:
/// `SAMPLE=photo.jpg OUT=/tmp/dir cargo test --release preview -- --ignored`
#[cfg(test)]
#[test]
#[ignore]
fn preview() {
    let img = image::open(std::env::var("SAMPLE").unwrap()).unwrap().to_rgba8();
    let out = std::path::PathBuf::from(std::env::var("OUT").unwrap());
    for (m, name) in Mode::ALL.into_iter().skip(1) {
        for edges in [0.0, 0.7] {
            if edges > 0.0 && !m.text() { continue; }
            let p = FxParams { mode: m, cell: 8, edges, ..Default::default() };
            let t = std::time::Instant::now();
            let r = render(&img, &p);
            eprintln!("{name} edges={edges}: {:?}", t.elapsed());
            r.image.save(out.join(format!("{name}-{edges}.png"))).unwrap();
            std::fs::write(out.join(format!("{name}-{edges}.txt")), r.text()).unwrap();
        }
    }
}
