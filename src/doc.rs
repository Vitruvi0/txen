//! Document, layers, per-layer pipeline and compositing with the blend modes.
use crate::ascii::{self, AsciiOut, Cell, FxParams, Mode};
use image::{GrayImage, RgbaImage};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// shared image: compared by identity, so cloning and comparing the Doc (undo/redo) is cheap
#[derive(Clone, Debug)]
pub struct Shared<T>(pub Arc<T>);
impl<T> PartialEq for Shared<T> { fn eq(&self, o: &Self) -> bool { Arc::ptr_eq(&self.0, &o.0) } }
impl<T> std::ops::Deref for Shared<T> { type Target = T; fn deref(&self) -> &T { &self.0 } }
impl<T> Shared<T> { pub fn new(v: T) -> Self { Self(Arc::new(v)) } }

macro_rules! named_enum {
    ($t:ident { $($v:ident = $s:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum $t { $($v),+ }
        impl $t {
            pub const ALL: &[$t] = &[$($t::$v),+];
            pub fn name(self) -> &'static str { match self { $($t::$v => $s),+ } }
            pub fn parse(s: &str) -> Option<$t> { Self::ALL.iter().copied().find(|v| v.name() == s) }
        }
    };
}
named_enum!(Blend { Normal = "normal", Multiply = "multiply", Screen = "screen", Overlay = "overlay",
    Darken = "darken", Lighten = "lighten", Dodge = "color-dodge", Burn = "color-burn", HardLight = "hard-light",
    SoftLight = "soft-light", Difference = "difference", Exclusion = "exclusion", Add = "add", Subtract = "subtract" });
named_enum!(Fade { None = "none", Left = "left", Right = "right", Top = "top", Bottom = "bottom", Radial = "radial" });
named_enum!(Bg { Keep = "keep", Transparent = "transparent", Color = "color", Blur = "blur" });
named_enum!(Target { All = "all", Subject = "subject", Background = "background" });
named_enum!(Quality { Standard = "standard", High = "high", Max = "max" });

impl Blend {
    /// W3C Compositing separable formulas (b = below, s = above), sRGB values 0..1
    fn mix(self, b: f32, s: f32) -> f32 {
        let screen = |b: f32, s: f32| b + s - b * s;
        let hard = |b: f32, s: f32| if s <= 0.5 { b * 2.0 * s } else { screen(b, 2.0 * s - 1.0) };
        match self {
            Blend::Normal => s,
            Blend::Multiply => b * s,
            Blend::Screen => screen(b, s),
            Blend::Overlay => hard(s, b),
            Blend::Darken => b.min(s),
            Blend::Lighten => b.max(s),
            Blend::Dodge => if b == 0.0 { 0.0 } else if s >= 1.0 { 1.0 } else { (b / (1.0 - s)).min(1.0) },
            Blend::Burn => if b >= 1.0 { 1.0 } else if s <= 0.0 { 0.0 } else { 1.0 - ((1.0 - b) / s).min(1.0) },
            Blend::HardLight => hard(b, s),
            Blend::SoftLight => if s <= 0.5 { b - (1.0 - 2.0 * s) * b * (1.0 - b) } else {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
                b + (2.0 * s - 1.0) * (d - b)
            },
            Blend::Difference => (b - s).abs(),
            Blend::Exclusion => b + s - 2.0 * b * s,
            Blend::Add => (b + s).min(1.0),
            Blend::Subtract => (b - s).max(0.0),
        }
    }
}

/// everything that changes the layer's pixels (cache key); position, opacity and blend stay out
#[derive(Clone, PartialEq, Debug)]
pub struct Look {
    pub recolor: Option<Recolor>, // recolor, first step
    pub negate: bool, // invert colors (negative)
    pub blacks: f32, // -1..1, 0 = off: below 0 crushes the shadows to black, above 0 lifts black toward gray; white stays
    pub threshold: f32, // 0 = off; otherwise pixels at or above this luminance become white, the others black
    pub mask: Option<Shared<GrayImage>>,
    pub cut: bool, // the subject lives in the sublayers: only the background stays here (decided by `Doc::link`)
    pub bg: Bg,
    pub bg_color: [u8; 3],
    pub blur: f32,
    pub target: Target,
    pub fade: Fade,
    pub fade_a: f32,
    pub fade_b: f32,
    pub fx: FxParams,
}

/// motion of the particles (the characters / dots of the effect): the image and the layer stay still.
/// Every motion is periodic over `cycles` cycles per loop: with a whole number the last frame joins back to the first,
/// so the animation can run forever as a background; a decimal speed is the user's choice and jumps at the loop point
#[derive(Clone, PartialEq, Debug)]
pub struct Anim {
    pub jitter: f32,     // cells: each particle drifts along a small path of its own
    pub ripple: f32,     // cells: wave crossing the grid
    pub ripple_len: f32, // wavelength in cells
    pub ripple_dir: f32, // degrees: direction the wave travels in
    pub twinkle: f32,    // 0..1 twinkle: brightness pulsing per particle
    pub flicker: f32,    // 0..1 flicker: characters that change
    pub cycles: f32,
    pub phase: f32,
}
impl Default for Anim {
    fn default() -> Self { Self { jitter: 0.0, ripple: 0.0, ripple_len: 16.0, ripple_dir: 30.0, twinkle: 0.0, flicker: 0.0, cycles: 1.0, phase: 0.0 } }
}

/// ready-made motion styles: (name, drift, wave, wavelength, twinkle, flicker, speed)
pub const PRESETS: &[(&str, [f32; 5], f32)] = &[
    ("still", [0.0, 0.0, 16.0, 0.0, 0.0], 1.0),
    ("breath", [0.12, 0.0, 16.0, 0.35, 0.0], 1.0),
    ("dust", [0.35, 0.0, 16.0, 0.5, 0.04], 2.0),
    ("wave", [0.05, 0.3, 18.0, 0.15, 0.0], 1.0),
    ("glitch", [0.1, 0.0, 16.0, 0.3, 0.25], 3.0),
];

#[derive(Clone, PartialEq, Debug)]
pub struct DocAnim { pub duration: f32, pub fps: u32, pub quality: Quality, pub size: Option<[u32; 2]> } // size: export resolution, None = document
impl Default for DocAnim { fn default() -> Self { Self { duration: 4.0, fps: 24, quality: Quality::High, size: None } } }
impl DocAnim { pub fn frames(&self) -> u32 { (self.duration * self.fps as f32).round().max(1.0) as u32 } }

#[derive(Clone, PartialEq, Debug)]
pub struct Layer {
    pub id: u64,
    pub name: String,
    pub img: Shared<RgbaImage>,
    pub visible: bool,
    pub opacity: f32,
    pub blend: Blend,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub look: Look,
    pub anim: Anim,
    pub parent: Option<u64>, // sublayer of this layer: shows only its subject
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Doc { pub w: u32, pub h: u32, pub layers: Vec<Layer>, pub anim: DocAnim }

impl Doc {
    /// the document at frame `frame` of the loop
    pub fn at(&self, frame: u32) -> Doc {
        let n = self.anim.frames();
        let t = (frame % n) as f32 / n as f32;
        Doc { layers: self.layers.iter().map(|l| l.at(t)).collect(), ..self.clone() }
    }

    /// Sublayers: they sit right above their layer, use its image and selection (so they update by themselves)
    /// and show only the subject; a layer that has some shows only the background. If the layer moves or changes scale
    /// relative to `prev` (the last committed state) they follow it; without their layer they disappear.
    pub fn link(&mut self, prev: &Doc) {
        let old = std::mem::take(&mut self.layers);
        let was = |id: u64| prev.layers.iter().find(|l| l.id == id);
        for p in old.iter().filter(|l| l.parent.is_none()) {
            let at = self.layers.len();
            self.layers.push(p.clone());
            for c in old.iter().filter(|c| c.parent == Some(p.id)) {
                let mut c = Layer { img: p.img.clone(), ..c.clone() };
                c.look = Look { mask: p.look.mask.clone(), cut: false, bg: Bg::Transparent, target: Target::All, ..c.look };
                if let (Some(p0), Some(c0)) = (was(p.id), was(c.id)) && (p0.x, p0.y, p0.scale) != (p.x, p.y, p.scale) {
                    let r = p.scale / p0.scale;
                    (c.x, c.y, c.scale) = (p.x + (c0.x - p0.x) * r, p.y + (c0.y - p0.y) * r, c0.scale * r);
                }
                self.layers.push(c);
            }
            self.layers[at].look.cut = self.layers.len() > at + 1;
        }
    }

    /// the document to export at w×h: fills the whole format ("cover" scale) and crops to the center.
    /// Enlarged ascii layers are redrawn at the final size (image and cell scaled)
    /// instead of enlarging the pixels: characters stay sharp at any resolution.
    pub fn for_export(&self, size: Option<[u32; 2]>) -> Doc {
        let [w, h] = size.unwrap_or([self.w, self.h]);
        let k = (w as f32 / self.w as f32).max(h as f32 / self.h as f32);
        let (ox, oy) = ((w as f32 - self.w as f32 * k) / 2.0, (h as f32 - self.h as f32 * k) / 2.0);
        let layers = self.layers.iter().map(|l| {
            let mut l = Layer { x: l.x * k + ox, y: l.y * k + oy, scale: l.scale * k, ..l.clone() };
            if l.look.fx.mode != Mode::None && l.scale > 1.0 {
                let s = l.scale;
                let (nw, nh) = ((l.img.width() as f32 * s).round() as u32, (l.img.height() as f32 * s).round() as u32);
                l.img = Shared::new(image::imageops::resize(&*l.img, nw, nh, image::imageops::FilterType::CatmullRom));
                l.look.mask = l.look.mask.map(|m| Shared::new(image::imageops::resize(&*m, nw, nh, image::imageops::FilterType::Triangle)));
                l.look.fx.cell = (l.look.fx.cell as f32 * s).round().max(2.0) as u32;
                l.look.blur *= s;
                l.scale = 1.0;
            }
            l
        }).collect();
        Doc { w, h, layers, ..self.clone() }
    }
}

/// ready-made export formats; "document" (None) and "screen" are added by the interface
pub const SIZES: &[(&str, [u32; 2])] = &[("720p", [1280, 720]), ("1080p", [1920, 1080]), ("1440p", [2560, 1440]), ("4k", [3840, 2160]),
    ("vertical", [1080, 1920]), ("square", [1080, 1080])];

impl Layer {
    pub fn new(id: u64, name: String, img: RgbaImage, doc: &Doc) -> Self {
        let mut l = Layer { id, name, img: Shared::new(img), visible: true, opacity: 1.0, blend: Blend::Normal,
            x: 0.0, y: 0.0, scale: 1.0,
            look: Look { recolor: None, negate: false, blacks: 0.0, threshold: 0.0, mask: None, cut: false, bg: Bg::Keep, bg_color: [0, 255, 102], blur: 16.0, target: Target::All,
                fade: Fade::None, fade_a: 0.0, fade_b: 0.5, fx: FxParams::default() },
            anim: Anim::default(), parent: None };
        l.cover(doc);
        l
    }
    pub fn cover(&mut self, d: &Doc) {
        self.scale = (d.w as f32 / self.img.width() as f32).max(d.h as f32 / self.img.height() as f32);
        self.center(d);
    }
    pub fn center(&mut self, d: &Doc) {
        self.x = (d.w as f32 - self.img.width() as f32 * self.scale) / 2.0;
        self.y = (d.h as f32 - self.img.height() as f32 * self.scale) / 2.0;
    }

    /// the layer at time `t` (0..1) of the loop
    pub fn at(&self, t: f32) -> Layer {
        let a = &self.anim;
        let mut l = self.clone();
        if l.look.fx.mode == Mode::None { return l; } // without an effect there are no particles
        if a.jitter > 0.0 || a.ripple > 0.0 || a.twinkle > 0.0 {
            l.look.fx.motion = Some(crate::ascii::Motion { jitter: a.jitter, ripple: a.ripple, ripple_len: a.ripple_len.max(1.0),
                ripple_dir: a.ripple_dir, twinkle: a.twinkle, t: a.cycles.max(0.1) * t + a.phase });
        }
        if a.flicker > 0.0 {
            l.look.fx.noise = l.look.fx.noise.max(a.flicker);
            // characters change 12 times per cycle, not every frame: at 24+ fps it would be a strobe
            let step = (a.cycles.max(0.1) * t * 12.0).floor() as u32;
            l.look.fx.seed = l.look.fx.seed.wrapping_add(step.wrapping_mul(2_654_435_761));
        }
        l
    }

    /// `set <key> <value>` from the command line: the one place that knows the parameter names
    pub fn set(&mut self, key: &str, val: &str) -> Result<(), String> {
        let f = || val.parse::<f32>().map_err(|_| format!("'{val}' is not a number"));
        let b = || match val { "on" | "1" | "true" => Ok(true), "off" | "0" | "false" | "no" => Ok(false), _ => Err(format!("'{val}': use on/off")) };
        let col = || parse_hex(val).ok_or(format!("'{val}': color #rrggbb"));
        let bad = |what: &str| format!("'{val}' is not valid for {what}");
        match key {
            "opacity" => self.opacity = f()?.clamp(0.0, 1.0),
            "blend" => self.blend = Blend::parse(val).ok_or(bad("blend"))?,
            "scale" => self.scale = f()?.max(0.01),
            "x" => self.x = f()?,
            "y" => self.y = f()?,
            "name" => self.name = val.into(),
            "visible" => self.visible = b()?,
            "negate" => self.look.negate = b()?,
            "blacks" => self.look.blacks = f()?.clamp(-1.0, 1.0),
            "threshold" => self.look.threshold = f()?.clamp(0.0, 1.0),
            "fade" => self.look.fade = Fade::parse(val).ok_or(bad("fade"))?,
            "fade_a" => self.look.fade_a = f()?.clamp(0.0, 1.0),
            "fade_b" => self.look.fade_b = f()?.clamp(0.0, 1.0),
            "bg" => self.look.bg = Bg::parse(val).ok_or(bad("bg"))?,
            "bg_color" => self.look.bg_color = col()?,
            "blur" => self.look.blur = f()?.max(0.5),
            "target" => self.look.target = Target::parse(val).ok_or(bad("target"))?,
            "jitter" => self.anim.jitter = f()?.clamp(0.0, 2.0),
            "ripple" => self.anim.ripple = f()?.clamp(0.0, 2.0),
            "ripple_len" => self.anim.ripple_len = f()?.max(1.0),
            "ripple_dir" => self.anim.ripple_dir = f()?,
            "anim" | "preset" => {
                let (_, [j, r, rl, tw, fl], c) = PRESETS.iter().find(|p| p.0 == val)
                    .ok_or(format!("styles: {}", PRESETS.iter().map(|p| p.0).collect::<Vec<_>>().join(" ")))?;
                self.anim = Anim { jitter: *j, ripple: *r, ripple_len: *rl, twinkle: *tw, flicker: *fl, cycles: *c, ..self.anim.clone() };
            }
            "recolor" => {
                let hue = if val == "off" { None } else { Some(parse_hex(val).map(|c| hsv(c.map(|v| v as f32 / 255.0)).0).or(val.parse().ok()).ok_or(bad("recolor"))?) };
                self.look.recolor = hue.map(|h| Recolor { hue: h, ..self.look.recolor.unwrap_or(Recolor::new(h)) });
            }
            "recolor_to" | "recolor_b" | "recolor_range" | "recolor_mode" => {
                let rc = self.look.recolor.as_mut().ok_or("first choose the color to change: recolor <degrees|#hex>")?;
                match key {
                    "recolor_to" => rc.to = col()?,
                    "recolor_b" => rc.to_b = col()?,
                    "recolor_range" => rc.range = f()?.clamp(2.0, 180.0),
                    _ => rc.gradient = match val { "gradient" => true, "tint" => false, _ => return Err(bad("recolor_mode")) },
                }
            }
            "twinkle" => self.anim.twinkle = f()?.clamp(0.0, 1.0),
            "flicker" => self.anim.flicker = f()?.clamp(0.0, 1.0),
            "cycles" => self.anim.cycles = f()?.clamp(0.1, 16.0),
            "phase" => self.anim.phase = f()?,
            _ => return set_fx(&mut self.look.fx, key, val, f, b, col),
        }
        Ok(())
    }
}

fn set_fx(fx: &mut FxParams, key: &str, val: &str, f: impl Fn() -> Result<f32, String>,
          b: impl Fn() -> Result<bool, String>, col: impl Fn() -> Result<[u8; 3], String>) -> Result<(), String> {
    match key {
        "fx" | "mode" => fx.mode = Mode::parse(val).ok_or(format!("modes: {}", Mode::ALL.map(|m| m.1).join(" ")))?,
        "cell" => fx.cell = f()?.clamp(2.0, 256.0) as u32,
        "charset" => fx.charset = ascii::CHARSETS.iter().find(|c| c.0 == val).map_or(val.to_string(), |c| c.1.to_string()),
        "contrast" => fx.contrast = f()?,
        "bright" => fx.bright = f()?,
        "gamma" => fx.gamma = f()?.max(0.05),
        "invert" => fx.invert = b()?,
        "dither" => fx.dither = match val { "none" => ascii::Dither::None, "floyd" => ascii::Dither::Floyd, "atkinson" => ascii::Dither::Atkinson, _ => return Err("dither: none floyd atkinson".into()) },
        "sharp" => fx.sharp = f()?.max(1.0),
        "edges" => fx.edges = f()?.clamp(0.0, 1.0),
        "color" => fx.orig_color = match val { "orig" | "original" => true, "ink" => false, _ => return Err("color: orig | ink".into()) },
        "ink" => fx.ink = col()?,
        "paper" => fx.paper = col()?,
        "paper_on" => fx.paper_on = b()?,
        "noise" => fx.noise = f()?.clamp(0.0, 1.0),
        "seed" => fx.seed = val.parse().or_else(|_| f().map(|v| v as u32))?, // as an integer first: f32 cannot hold every u32
        "circle" => fx.circle = b()?,
        "gap" => fx.gap = f()?.clamp(0.0, 0.95),
        "size_lum" => fx.size_lum = b()?,
        _ => return Err(format!("unknown parameter '{key}' (see :help)")),
    }
    Ok(())
}

pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim_start_matches('#');
    if s.len() != 6 { return None; }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

// ---------- project file ----------

const MAGIC: &str = "txen project 1";

impl Layer {
    /// every parameter as the `<key> <value>` that restores it through `set`: a project file is a script for `set`,
    /// so it stays readable and older files keep opening when parameters are added. Keep it aligned with `set`:
    /// the `project_roundtrip` test names every field, so a new one does not compile until it is saved here too
    fn dump(&self) -> Vec<(&'static str, String)> {
        let hex = |c: [u8; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
        let b = |v: bool| if v { "on" } else { "off" }.to_string();
        let n = |v: f32| v.to_string();
        let (k, a, fx) = (&self.look, &self.anim, &self.look.fx);
        let dither = match fx.dither { ascii::Dither::None => "none", ascii::Dither::Floyd => "floyd", ascii::Dither::Atkinson => "atkinson" };
        let mut v = vec![
            ("name", self.name.clone()), ("visible", b(self.visible)), ("opacity", n(self.opacity)), ("blend", self.blend.name().into()),
            ("x", n(self.x)), ("y", n(self.y)), ("scale", n(self.scale)), ("negate", b(k.negate)), ("blacks", n(k.blacks)), ("threshold", n(k.threshold)), ("bg", k.bg.name().into()),
            ("bg_color", hex(k.bg_color)), ("blur", n(k.blur)), ("target", k.target.name().into()), ("fade", k.fade.name().into()),
            ("fade_a", n(k.fade_a)), ("fade_b", n(k.fade_b)),
            ("fx", fx.mode.name().into()), ("cell", fx.cell.to_string()), ("charset", fx.charset.clone()), ("contrast", n(fx.contrast)),
            ("bright", n(fx.bright)), ("gamma", n(fx.gamma)), ("invert", b(fx.invert)), ("dither", dither.into()), ("sharp", n(fx.sharp)),
            ("edges", n(fx.edges)), ("color", if fx.orig_color { "orig" } else { "ink" }.into()), ("ink", hex(fx.ink)), ("paper", hex(fx.paper)),
            ("paper_on", b(fx.paper_on)), ("noise", n(fx.noise)), ("seed", fx.seed.to_string()), ("circle", b(fx.circle)), ("gap", n(fx.gap)),
            ("size_lum", b(fx.size_lum)),
            ("jitter", n(a.jitter)), ("ripple", n(a.ripple)), ("ripple_len", n(a.ripple_len)), ("ripple_dir", n(a.ripple_dir)),
            ("twinkle", n(a.twinkle)), ("flicker", n(a.flicker)), ("cycles", n(a.cycles)), ("phase", n(a.phase)),
        ];
        if let Some(rc) = k.recolor {
            v.extend([("recolor", n(rc.hue)), ("recolor_to", hex(rc.to)), ("recolor_b", hex(rc.to_b)), ("recolor_range", n(rc.range)),
                ("recolor_mode", if rc.gradient { "gradient" } else { "tint" }.into())]);
        }
        v
    }
}

impl Doc {
    /// the project file: a text header (document, then for each layer the lines of `Layer::dump`), `end`, then the
    /// images as PNG. A sublayer stores no image (it uses its layer's, see `link`); layers sharing an image store it once
    pub fn save(&self) -> Result<Vec<u8>, String> {
        let mut blobs: Vec<(usize, Vec<u8>)> = vec![]; // (address of the shared image, its png)
        let mut put = |ptr: usize, png: &dyn Fn(&mut std::io::Cursor<Vec<u8>>) -> image::ImageResult<()>| -> Result<String, String> {
            if let Some(i) = blobs.iter().position(|b| b.0 == ptr) { return Ok(i.to_string()); }
            let mut out = std::io::Cursor::new(vec![]);
            png(&mut out).map_err(|e| e.to_string())?;
            blobs.push((ptr, out.into_inner()));
            Ok((blobs.len() - 1).to_string())
        };
        let mut layers = String::new();
        for l in &self.layers {
            let none = || "-".to_string();
            let (parent, img, mask) = match (l.parent, &l.look.mask) {
                (Some(p), _) => (p.to_string(), none(), none()),
                (None, m) => (none(), put(Arc::as_ptr(&l.img.0) as usize, &|o| l.img.write_to(o, image::ImageFormat::Png))?,
                    match m { Some(m) => put(Arc::as_ptr(&m.0) as usize, &|o| m.write_to(o, image::ImageFormat::Png))?, None => none() }),
            };
            layers += &format!("layer {} {parent} {img} {mask}\n", l.id);
            for (k, v) in l.dump() { layers += &format!("{k} {v}\n"); }
        }
        let a = &self.anim;
        let mut head = format!("{MAGIC}\ndoc {} {}\nduration {}\nfps {}\nquality {}\n", self.w, self.h, a.duration, a.fps, a.quality.name());
        if let Some([w, h]) = a.size { head += &format!("size {w} {h}\n"); }
        for (_, b) in &blobs { head += &format!("blob {}\n", b.len()); }
        let mut out = (head + &layers + "end\n").into_bytes();
        for (_, b) in blobs { out.extend(b); }
        Ok(out)
    }

    /// reads a project file. It may come from anywhere: sizes and offsets are checked, and a parameter this version
    /// does not know (a file from a newer txen) is skipped instead of failing
    pub fn load(data: &[u8]) -> Result<Doc, String> {
        let bad = |what: &str| format!("damaged project file ({what})");
        let cut = data.windows(5).position(|w| w == b"\nend\n").filter(|_| data.starts_with(MAGIC.as_bytes()))
            .ok_or("not a txen project, or made by a newer txen")?;
        let (head, body) = (std::str::from_utf8(&data[..cut]).map_err(|_| bad("header"))?, &data[cut + 5..]);
        let pair = |v: &str, max: u32| -> Option<[u32; 2]> {
            let (w, h) = v.split_once(' ')?;
            Some([w.parse().ok()?, h.parse().ok()?]).filter(|s: &[u32; 2]| s.iter().all(|n| (1..=max).contains(n)))
        };
        let (mut doc, mut blobs, mut at) = (Doc::default(), Vec::<&[u8]>::new(), 0usize);
        let (mut imgs, mut masks) = (HashMap::<usize, Shared<RgbaImage>>::new(), HashMap::<usize, Shared<GrayImage>>::new());
        let png = |b: Option<&&[u8]>| image::load_from_memory_with_format(b.ok_or(bad("image index"))?, image::ImageFormat::Png).map_err(|e| bad(&e.to_string()));
        for line in head.lines().skip(1) {
            let (k, v) = line.split_once(' ').unwrap_or((line, ""));
            match k {
                "doc" => [doc.w, doc.h] = pair(v, 16384).ok_or(bad("document size"))?,
                "duration" => doc.anim.duration = v.parse::<f32>().map_err(|_| bad("duration"))?.clamp(0.5, 60.0),
                "fps" => doc.anim.fps = v.parse::<u32>().map_err(|_| bad("fps"))?.clamp(1, 60),
                "quality" => doc.anim.quality = Quality::parse(v).unwrap_or(doc.anim.quality),
                "size" => doc.anim.size = Some(pair(v, 8192).ok_or(bad("export size"))?),
                "blob" => {
                    let end = v.parse::<usize>().ok().and_then(|n| at.checked_add(n)).filter(|e| *e <= body.len()).ok_or(bad("truncated"))?;
                    blobs.push(&body[at..end]);
                    at = end;
                }
                "layer" => {
                    let &[id, parent, img, mask] = &v.split(' ').collect::<Vec<_>>()[..] else { return Err(bad("layer")) };
                    if doc.w == 0 { return Err(bad("layer before document")); }
                    let mut l = Layer::new(id.parse().map_err(|_| bad("layer id"))?, String::new(), RgbaImage::new(1, 1), &doc);
                    if parent == "-" {
                        let i: usize = img.parse().map_err(|_| bad("image index"))?;
                        if !imgs.contains_key(&i) { imgs.insert(i, Shared::new(png(blobs.get(i))?.to_rgba8())); }
                        l.img = imgs[&i].clone();
                        if mask != "-" {
                            let i: usize = mask.parse().map_err(|_| bad("mask index"))?;
                            if !masks.contains_key(&i) { masks.insert(i, Shared::new(png(blobs.get(i))?.to_luma8())); }
                            if masks[&i].dimensions() != l.img.dimensions() { return Err(bad("mask size")); }
                            l.look.mask = Some(masks[&i].clone());
                        }
                    } else {
                        l.parent = Some(parent.parse().map_err(|_| bad("sublayer"))?);
                        let p = doc.layers.iter().find(|p| Some(p.id) == l.parent).ok_or(bad("sublayer without its layer"))?;
                        (l.img, l.look.mask) = (p.img.clone(), p.look.mask.clone());
                    }
                    doc.layers.push(l);
                }
                _ => if let Some(l) = doc.layers.last_mut() { let _ = l.set(k, v); },
            }
        }
        if doc.w == 0 { return Err(bad("no document")); }
        doc.link(&Doc::default());
        Ok(doc)
    }
}

// ---------- single-layer pipeline ----------

fn with_alpha(img: &RgbaImage, f: impl Fn(u32, u32) -> f32) -> RgbaImage {
    let mut out = img.clone();
    for (x, y, p) in out.enumerate_pixels_mut() { p[3] = (p[3] as f32 * f(x, y)).round() as u8; }
    out
}
fn masked(img: &RgbaImage, m: &GrayImage, invert: bool) -> RgbaImage {
    with_alpha(img, |x, y| { let a = m.get_pixel(x, y)[0] as f32 / 255.0; if invert { 1.0 - a } else { a } })
}
fn over(dst: &mut RgbaImage, src: &RgbaImage) {
    for (d, s) in dst.pixels_mut().zip(src.pixels()) {
        let (sa, da) = (s[3] as f32 / 255.0, d[3] as f32 / 255.0);
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 { continue; }
        for i in 0..3 { d[i] = ((s[i] as f32 * sa + d[i] as f32 * da * (1.0 - sa)) / oa).round() as u8; }
        d[3] = (oa * 255.0).round() as u8;
    }
}
fn merge(a: AsciiOut, b: Option<AsciiOut>) -> AsciiOut {
    let Some(b) = b else { return a };
    let cells = a.cells.iter().zip(&b.cells).map(|(x, y)| if x.ch != ' ' || x.bg.is_some() { *x } else { *y }).collect::<Vec<Cell>>();
    AsciiOut { image: RgbaImage::new(0, 0), cols: a.cols, cells }
}

/// mask, background, ASCII effect, fade. Returns the final pixels and the ASCII cells (for text export).
pub fn process(img: &RgbaImage, look: &Look) -> (RgbaImage, Option<AsciiOut>) {
    let recolored;
    let img = if let Some(rc) = &look.recolor { recolored = recolor(img, rc); &recolored } else { img };
    let thresholded;
    let img = if look.threshold > 0.0 {
        let mut t = img.clone();
        for p in t.pixels_mut() {
            let v = if lum([p[0], p[1], p[2]].map(|c| c as f32 / 255.0)) >= look.threshold { 255 } else { 0 };
            (p[0], p[1], p[2]) = (v, v, v); // alpha untouched
        }
        thresholded = t;
        &thresholded
    } else { img };
    let negative;
    let img = if look.negate {
        let mut n = img.clone();
        for p in n.pixels_mut() { for c in 0..3 { p[c] = 255 - p[c]; } } // alpha untouched
        negative = n;
        &negative
    } else { img };
    let on = look.fx.mode != Mode::None;
    let run = |src: &RgbaImage| { let mut o = ascii::render(src, &look.fx); (std::mem::replace(&mut o.image, RgbaImage::new(0, 0)), o) };
    let (mut out, text) = match &look.mask {
        None if look.cut => (RgbaImage::new(img.width(), img.height()), None), // no selection = all subject: it is all in the sublayers
        None if on => { let (i, t) = run(img); (i, Some(t)) }
        None => (img.clone(), None),
        Some(m) => {
            let mut back = match look.bg {
                Bg::Keep => Some(masked(img, m, true)),
                Bg::Blur => Some(image::imageops::fast_blur(img, look.blur)),
                Bg::Color => { let [r, g, b] = look.bg_color; Some(RgbaImage::from_pixel(img.width(), img.height(), image::Rgba([r, g, b, 255]))) }
                Bg::Transparent => None,
            };
            let mut subj = masked(img, m, false);
            let (mut ts, mut tb) = (None, None);
            if on && !look.cut && look.target != Target::Background { let (i, t) = run(&subj); subj = i; ts = Some(t); }
            if on && look.target != Target::Subject && let Some(b) = &back { let (i, t) = run(b); back = Some(i); tb = Some(t); }
            let mut out = back.unwrap_or_else(|| RgbaImage::new(img.width(), img.height()));
            if !look.cut { over(&mut out, &subj); }
            let text = match (ts, tb) { (Some(a), b) => Some(merge(a, b)), (None, b) => b };
            (out, text)
        }
    };
    if look.fade != Fade::None {
        let (w, h) = (out.width() as f32, out.height() as f32);
        let (a, b) = (look.fade_a.min(look.fade_b), look.fade_a.max(look.fade_b).max(1e-3));
        let ramp = |t: f32| ((t - a) / (b - a).max(1e-3)).clamp(0.0, 1.0);
        out = with_alpha(&out, |x, y| {
            let (u, v) = ((x as f32 + 0.5) / w, (y as f32 + 0.5) / h);
            match look.fade {
                Fade::Left => ramp(u),          // transparent on the named side
                Fade::Right => ramp(1.0 - u),
                Fade::Top => ramp(v),
                Fade::Bottom => ramp(1.0 - v),
                Fade::Radial => 1.0 - ramp(((u - 0.5).powi(2) + (v - 0.5).powi(2)).sqrt() / 0.5f32.hypot(0.5)), // opaque at the center
                Fade::None => 1.0,
            }
        });
    }
    if look.blacks != 0.0 {
        // last step, on what the layer shows (paper and characters too): levels on the black point,
        // crush = input black at up to 50 %, lift = output black at up to 50 %
        let (inb, outb) = (-look.blacks.min(0.0) * 0.5, look.blacks.max(0.0) * 0.5);
        let lut: [u8; 256] = std::array::from_fn(|v| {
            let v = ((v as f32 / 255.0 - inb) / (1.0 - inb)).clamp(0.0, 1.0);
            ((outb + v * (1.0 - outb)) * 255.0).round() as u8
        });
        for p in out.pixels_mut() { for c in 0..3 { p[c] = lut[p[c] as usize]; } } // alpha untouched
    }
    (out, text)
}

// ---------- recolor ----------

/// replaces one hue of the image (e.g. blue) with a color or a gradient, keeping highlights and shadows
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Recolor {
    pub hue: f32,      // hue to change, degrees 0..360
    pub range: f32,    // tolerance in degrees: beyond it the pixel doesn't change (soft edge from range/2)
    pub gradient: bool, // false: tint `to` · true: darks → `to`, lights → `to_b`
    pub to: [u8; 3],
    pub to_b: [u8; 3],
}
impl Recolor {
    pub fn new(hue: f32) -> Self { Self { hue, range: 30.0, gradient: false, to: hsv_rgb(hue + 120.0, 0.8, 0.85), to_b: [245, 245, 245] } }
}

pub fn hsv([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let d = mx - mn;
    let h = if d <= 0.0 { 0.0 } else if mx == r { 60.0 * ((g - b) / d).rem_euclid(6.0) } else if mx == g { 60.0 * ((b - r) / d + 2.0) } else { 60.0 * ((r - g) / d + 4.0) };
    (h, if mx <= 0.0 { 0.0 } else { d / mx }, mx)
}
pub fn hsv_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let f = |n: f32| { let k = (n + h.rem_euclid(360.0) / 60.0) % 6.0; v - v * s * k.min(4.0 - k).clamp(0.0, 1.0) };
    [f(5.0), f(3.0), f(1.0)].map(|c| (c * 255.0).round() as u8)
}
pub fn hue_name(h: f32) -> &'static str {
    match h.rem_euclid(360.0) { h if h < 15.0 => "red", h if h < 45.0 => "orange", h if h < 70.0 => "yellow", h if h < 165.0 => "green",
        h if h < 200.0 => "cyan", h if h < 260.0 => "blue", h if h < 290.0 => "purple", h if h < 345.0 => "magenta", _ => "red" }
}
fn smooth(a: f32, b: f32, x: f32) -> f32 { let t = ((x - a) / (b - a)).clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) }
/// luminance and SetLum/ClipColor of the W3C non-separable blends: changes the light without changing the hue
fn lum(c: [f32; 3]) -> f32 { 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2] }
fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    let c = c.map(|v| v + d);
    let (l, n, x) = (lum(c), c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    c.map(|v| if n < 0.0 { l + (v - l) * l / (l - n) } else if x > 1.0 { l + (v - l) * (1.0 - l) / (x - l) } else { v })
}

fn recolor(img: &RgbaImage, rc: &Recolor) -> RgbaImage {
    let f = |c: [u8; 3]| c.map(|v| v as f32 / 255.0);
    let weight = |c: [f32; 3]| {
        let (h, s, v) = hsv(c);
        let d = (h - rc.hue).rem_euclid(360.0);
        (1.0 - smooth(rc.range * 0.5, rc.range, d.min(360.0 - d))) * smooth(0.06, 0.2, s) * smooth(0.02, 0.1, v) // grays have no hue
    };
    // light of the chosen pixels: the tint lands on the chosen color on average, the gradient uses the whole scale
    let (mut lo, mut hi, mut sum, mut n) = (1.0f32, 0.0f32, 0.0f32, 0.0f32);
    for p in img.pixels() {
        let c = f([p[0], p[1], p[2]]);
        let w = weight(c);
        if w > 0.5 { let l = lum(c); lo = lo.min(l); hi = hi.max(l); sum += l; n += 1.0; }
    }
    if n == 0.0 { return img.clone(); }
    let (a, b, mean) = (f(rc.to), f(rc.to_b), sum / n);
    let mut out = img.clone();
    for p in out.pixels_mut() {
        let c = f([p[0], p[1], p[2]]);
        let w = weight(c);
        if w <= 0.0 { continue; }
        let new = if rc.gradient {
            let t = ((lum(c) - lo) / (hi - lo).max(1e-3)).clamp(0.0, 1.0);
            std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
        } else { set_lum(a, (lum(c) - mean + lum(a)).clamp(0.0, 1.0)) };
        for i in 0..3 { p[i] = ((c[i] + (new[i] - c[i]) * w).clamp(0.0, 1.0) * 255.0).round() as u8; }
    }
    out
}

/// dominant colors of the image: peaks of the hue histogram over the saturated pixels.
/// Returns (hue in degrees, share of the pixels 0..1, average color), most present first
pub fn palette(img: &RgbaImage) -> Vec<(f32, f32, [u8; 3])> {
    let (mut bins, mut sums, mut total) = ([0f32; 36], [[0f32; 3]; 36], 0f32);
    for p in img.pixels() {
        if p[3] < 128 { continue; }
        total += 1.0;
        let c = [p[0], p[1], p[2]].map(|v| v as f32 / 255.0);
        let (h, s, v) = hsv(c);
        if s < 0.25 || v < 0.15 { continue; }
        let k = (h / 10.0) as usize % 36;
        bins[k] += 1.0;
        for i in 0..3 { sums[k][i] += c[i]; }
    }
    let sm = |k: usize| 0.25 * bins[(k + 35) % 36] + 0.5 * bins[k] + 0.25 * bins[(k + 1) % 36];
    let mut out = vec![];
    for k in 0..36 {
        let c = sm(k);
        if c <= 0.0 || c < sm((k + 35) % 36) || c <= sm((k + 1) % 36) { continue; }
        let near: Vec<usize> = (0..5).map(|j| (k + 34 + j) % 36).collect(); // ±20°
        let n: f32 = near.iter().map(|&j| bins[j]).sum();
        if n / total.max(1.0) < 0.02 { continue; }
        let avg: [f32; 3] = std::array::from_fn(|i| near.iter().map(|&j| sums[j][i]).sum::<f32>() / n);
        out.push((hsv(avg).0, n / total, avg.map(|v| (v * 255.0).round() as u8)));
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(6);
    out
}

// ---------- cache and compositing ----------

pub struct Entry {
    img: Shared<RgbaImage>,
    look: Look,
    pub ascii: Option<Arc<AsciiOut>>,
    out: Arc<RgbaImage>,
    scaled: Option<(f32, Arc<RgbaImage>)>,
}
pub type Cache = Arc<Mutex<HashMap<u64, Entry>>>;

/// ASCII text already computed for the layer, if the cache is up to date
pub fn cached_ascii(cache: &Cache, l: &Layer) -> Option<Arc<AsciiOut>> {
    let c = cache.lock().unwrap();
    c.get(&l.id).filter(|e| e.img == l.img && e.look == l.look).and_then(|e| e.ascii.clone())
}

/// processed pixels of the layer (before scaling), if the cache is up to date: the layer panel icon
pub fn cached_pixels(cache: &Cache, l: &Layer) -> Option<Arc<RgbaImage>> {
    let c = cache.lock().unwrap();
    c.get(&l.id).filter(|e| e.img == l.img && e.look == l.look).map(|e| e.out.clone())
}

fn layer_pixels(cache: &Cache, l: &Layer) -> Arc<RgbaImage> {
    let fresh = |e: &Entry| e.img == l.img && e.look == l.look;
    let hit = cache.lock().unwrap().get(&l.id).filter(|e| fresh(e)).map(|e| (e.out.clone(), e.scaled.clone()));
    let (out, scaled) = match hit {
        Some(h) => h,
        None => {
            let (img, text) = process(&l.img, &l.look);
            let out = Arc::new(img);
            cache.lock().unwrap().insert(l.id, Entry { img: l.img.clone(), look: l.look.clone(), ascii: text.map(Arc::new), out: out.clone(), scaled: None });
            (out, None)
        }
    };
    if (l.scale - 1.0).abs() < 1e-4 { return out; }
    if let Some((s, img)) = scaled && s == l.scale { return img; }
    let (w, h) = ((out.width() as f32 * l.scale).round().max(1.0) as u32, (out.height() as f32 * l.scale).round().max(1.0) as u32);
    let filter = if l.look.fx.mode != Mode::None && l.scale > 1.0 { image::imageops::FilterType::Nearest } else { image::imageops::FilterType::Triangle };
    let img = Arc::new(image::imageops::resize(&*out, w, h, filter)); // enlarged ASCII stays sharp
    if let Some(e) = cache.lock().unwrap().get_mut(&l.id) { e.scaled = Some((l.scale, img.clone())); }
    img
}

pub fn compose(doc: &Doc, cache: &Cache) -> RgbaImage {
    cache.lock().unwrap().retain(|id, _| doc.layers.iter().any(|l| l.id == *id));
    let (w, h) = (doc.w as usize, doc.h as usize);
    let mut buf = vec![[0.0f32; 4]; w * h];
    for l in doc.layers.iter().filter(|l| l.visible && l.opacity > 0.0) {
        let src = layer_pixels(cache, l);
        let (ox, oy) = (l.x.round() as i64, l.y.round() as i64);
        for sy in 0..src.height() as i64 {
            let dy = sy + oy;
            if dy < 0 || dy >= h as i64 { continue; }
            for sx in 0..src.width() as i64 {
                let dx = sx + ox;
                if dx < 0 || dx >= w as i64 { continue; }
                let s = src.get_pixel(sx as u32, sy as u32).0;
                let sa = s[3] as f32 / 255.0 * l.opacity;
                if sa <= 0.0 { continue; }
                let d = &mut buf[dy as usize * w + dx as usize];
                let da = d[3];
                let oa = sa + da * (1.0 - sa);
                for i in 0..3 {
                    let (cs, cb) = (s[i] as f32 / 255.0, d[i]);
                    let co = sa * (1.0 - da) * cs + sa * da * l.blend.mix(cb, cs) + (1.0 - sa) * da * cb;
                    d[i] = co / oa;
                }
                d[3] = oa;
            }
        }
    }
    let mut out = RgbaImage::new(doc.w, doc.h);
    for (p, b) in out.pixels_mut().zip(&buf) { p.0 = [b[0], b[1], b[2], b[3]].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blend_and_opacity() {
        let mut doc = Doc { w: 2, h: 1, ..Default::default() };
        let red = RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        let gray = RgbaImage::from_pixel(2, 1, image::Rgba([128, 128, 128, 255]));
        doc.layers.push(Layer::new(1, "a".into(), red, &doc));
        let mut top = Layer::new(2, "b".into(), gray, &doc);
        top.blend = Blend::Multiply;
        doc.layers.push(top);
        let cache: Cache = Default::default();
        assert_eq!(compose(&doc, &cache).get_pixel(0, 0).0, [128, 0, 0, 255], "multiply");
        doc.layers[1].opacity = 0.0;
        assert_eq!(compose(&doc, &cache).get_pixel(0, 0).0, [255, 0, 0, 255], "opacity 0");
    }
    #[test]
    fn sublayers() {
        let mut doc = Doc { w: 2, h: 1, ..Default::default() };
        let mut img = RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 0, image::Rgba([0, 0, 255, 255]));
        let mut p = Layer::new(1, "p".into(), img.clone(), &doc);
        p.look.mask = Some(Shared::new(GrayImage::from_raw(2, 1, vec![255, 0]).unwrap())); // subject: the red pixel
        let sub = Layer { id: 2, parent: Some(1), look: Layer::new(2, "s".into(), RgbaImage::new(1, 1), &doc).look, ..p.clone() }; // like `Act::Sub`
        doc.layers = vec![sub, p]; // even if it starts below, it ends up above its layer
        doc.link(&Doc::default());
        let cache: Cache = Default::default();
        assert_eq!(doc.layers.iter().map(|l| l.id).collect::<Vec<_>>(), [1, 2]);
        assert!(doc.layers[0].look.cut && doc.layers[1].look.mask == doc.layers[0].look.mask);
        assert_eq!(compose(&doc, &cache), img, "background in the layer + subject in the sublayer = whole image");
        doc.layers[1].visible = false;
        assert_eq!(compose(&doc, &cache).get_pixel(0, 0).0, [0, 0, 0, 0], "the layer has only the background: the subject is a hole");
        let prev = doc.clone();
        doc.layers[1].x += 3.0; // the sublayer moves on its own…
        doc.link(&prev);
        assert_eq!(doc.layers[1].x, prev.layers[1].x + 3.0);
        doc.layers[0].x += 5.0; // …and follows its layer
        doc.layers[0].look.mask = None;
        doc.link(&prev);
        assert_eq!((doc.layers[1].x, doc.layers[1].look.mask.is_none()), (prev.layers[1].x + 5.0, true), "follows position and selection");
        assert_eq!(process(&img, &doc.layers[0].look).0, RgbaImage::new(2, 1), "unmasked: all subject, the layer is empty, no double image");
        doc.layers.remove(0);
        doc.link(&prev);
        assert!(doc.layers.is_empty(), "without its layer the sublayer disappears");
    }
    #[test]
    fn loop_is_seamless() {
        let mut doc = Doc { w: 4, h: 4, ..Default::default() };
        let mut l = Layer::new(1, "a".into(), RgbaImage::new(4, 4), &doc);
        for (k, v) in [("fx", "tone"), ("jitter", "3"), ("ripple", "2"), ("twinkle", "0.5"), ("flicker", "0.1"), ("cycles", "2")] { l.set(k, v).unwrap(); }
        doc.layers.push(l.clone());
        let n = doc.anim.frames();
        assert_eq!(doc.at(0), doc.at(n), "frame n must match frame 0");
        let mid = &doc.at(n / 4).layers[0];
        assert_eq!((mid.x, mid.y, mid.scale, mid.opacity), (l.x, l.y, l.scale, l.opacity), "the layer does not move: only the particles do");
        assert!(mid.look.fx.motion.is_some());
    }

    #[test]
    fn recolor_blue() {
        let mut img = RgbaImage::from_pixel(4, 2, image::Rgba([30, 60, 220, 255])); // blue
        for x in 0..4 { img.put_pixel(x, 1, image::Rgba([128, 128, 128, 255])); }  // gray
        let pal = palette(&img);
        assert_eq!(pal.len(), 1);
        assert_eq!(hue_name(pal[0].0), "blue");
        let out = recolor(&img, &Recolor { to: [220, 30, 30], ..Recolor::new(pal[0].0) });
        let p = out.get_pixel(0, 0).0;
        assert!(p[0] > 150 && p[2] < 80, "blue becomes red: {p:?}");
        assert_eq!(out.get_pixel(0, 1).0, [128, 128, 128, 255], "gray has no hue: it stays");
        let g = recolor(&img, &Recolor { gradient: true, to: [255, 0, 0], to_b: [0, 255, 0], ..Recolor::new(pal[0].0) });
        assert_eq!(&g.get_pixel(0, 0).0[..3], &[255, 0, 0], "gradient: flat hue = dark end");
    }

    #[test]
    fn export_size() {
        let mut doc = Doc { w: 4, h: 2, ..Default::default() };
        let mut l = Layer::new(1, "a".into(), RgbaImage::from_pixel(4, 2, image::Rgba([200, 10, 10, 255])), &doc);
        doc.layers.push(l.clone());
        let big = doc.for_export(Some([16, 16])); // different format: fills and crops
        assert_eq!((big.w, big.h), (16, 16));
        let img = compose(&big, &Default::default());
        assert!(img.pixels().all(|p| p.0 == [200, 10, 10, 255]), "the layer covers the whole new format");
        l.set("fx", "tone").unwrap();
        l.set("cell", "8").unwrap();
        doc.layers = vec![l];
        let x = &doc.for_export(Some([12, 6])).layers[0];
        assert_eq!((x.img.width(), x.look.fx.cell, x.scale), (12, 24, 1.0), "ascii redrawn: image and cell ×3");
    }

    #[test]
    fn project_roundtrip() {
        // every field is named, no `..`: a new parameter does not compile here until `dump` and `set` handle it
        let img = Shared::new(RgbaImage::from_fn(4, 2, |x, y| image::Rgba([x as u8 * 60, y as u8 * 200, 7, 255 - x as u8])));
        let mask = Shared::new(GrayImage::from_fn(4, 2, |x, _| image::Luma([x as u8 * 80])));
        let look = Look { recolor: Some(Recolor { hue: 210.5, range: 40.0, gradient: true, to: [1, 2, 3], to_b: [250, 4, 5] }), negate: true, blacks: -0.3, threshold: 0.4,
            mask: Some(mask), cut: false, bg: Bg::Blur, bg_color: [9, 8, 7], blur: 3.5, target: Target::Subject, fade: Fade::Radial, fade_a: 0.2, fade_b: 0.7,
            fx: FxParams { mode: Mode::Shape, cell: 7, charset: " .x#".into(), contrast: 1.3, bright: -0.1, gamma: 2.2, invert: true,
                dither: ascii::Dither::Atkinson, sharp: 2.0, edges: 0.4, orig_color: false, ink: [10, 20, 30], paper_on: true, paper: [40, 50, 60],
                noise: 0.2, seed: 4_000_000_123, circle: true, gap: 0.3, size_lum: false, motion: None } };
        let a = Layer { id: 3, name: "my layer".into(), img, visible: false, opacity: 0.6, blend: Blend::Overlay, x: -12.5, y: 3.25, scale: 1.5, look,
            anim: Anim { jitter: 0.3, ripple: 0.2, ripple_len: 12.0, ripple_dir: 45.0, twinkle: 0.4, flicker: 0.1, cycles: 2.5, phase: 0.25 }, parent: None };
        let sub = Layer { id: 5, parent: Some(3), name: "sub".into(), blend: Blend::Screen, ..a.clone() };
        let copy = Layer { id: 8, name: "copy".into(), ..a.clone() }; // shares image and mask with `a`
        let mut doc = Doc { w: 4, h: 2, layers: vec![a, sub, copy], anim: DocAnim { duration: 2.5, fps: 30, quality: Quality::Max, size: Some([1920, 1080]) } };
        doc.link(&Doc::default());
        let file = doc.save().unwrap();
        let mut back = Doc::load(&file).unwrap();
        assert_eq!(back.layers.len(), 3);
        assert!(back.layers[0].img == back.layers[1].img && back.layers[0].img == back.layers[2].img, "a shared image is stored and loaded once");
        for (b, a) in back.layers.iter_mut().zip(&doc.layers) {
            assert!(*b.img == *a.img && b.look.mask.as_deref() == a.look.mask.as_deref(), "the pixels survive");
            (b.img, b.look.mask) = (a.img.clone(), a.look.mask.clone());
        }
        assert_eq!(back, doc);
        assert!(Doc::load(b"png").is_err() && Doc::load(&file[..file.len() - 9]).is_err(), "not a project, truncated file");
    }

    #[test]
    fn threshold() {
        let img = RgbaImage::from_fn(3, 1, |x, _| { let v = [40, 120, 250][x as usize]; image::Rgba([v, v, v, 200]) });
        let mut l = Layer::new(1, "t".into(), img.clone(), &Doc { w: 3, h: 1, ..Default::default() });
        l.set("threshold", "0.5").unwrap();
        let out = process(&img, &l.look).0;
        assert_eq!(out.pixels().map(|p| p.0).collect::<Vec<_>>(), [[0, 0, 0, 200], [0, 0, 0, 200], [255, 255, 255, 200]], "black under the level, white over it, alpha kept");
    }

    #[test]
    fn blacks() {
        let img = RgbaImage::from_fn(3, 1, |x, _| { let v = [0, 40, 255][x as usize]; image::Rgba([v, v, v, 200]) });
        let mut l = Layer::new(1, "b".into(), img.clone(), &Doc { w: 3, h: 1, ..Default::default() });
        l.set("blacks", "-1").unwrap();
        let px = |l: &Layer| process(&img, &l.look).0.pixels().map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(px(&l), [0, 0, 255], "crush: dark gray goes to black, white stays");
        l.set("blacks", "1").unwrap();
        assert_eq!(px(&l)[0], 128, "lift: black becomes middle gray");
        assert_eq!(px(&l)[2], 255, "lift: white stays");
        let black = RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 255]));
        let mut l = Layer::new(1, "p".into(), black.clone(), &Doc { w: 16, h: 16, ..Default::default() });
        for (k, v) in [("fx", "tone"), ("paper_on", "on"), ("blacks", "-0.2")] { l.set(k, v).unwrap(); }
        assert_eq!(process(&black, &l.look).0.get_pixel(0, 0)[0], 0, "after the effect: the default #0f0f0f paper becomes black");
    }

    #[test]
    fn set_command() {
        let doc = Doc { w: 4, h: 4, ..Default::default() };
        let mut l = Layer::new(1, "a".into(), RgbaImage::new(4, 4), &doc);
        l.set("blend", "screen").unwrap();
        l.set("cell", "8").unwrap();
        l.set("fx", "shape").unwrap();
        assert!(l.set("cell", "x").is_err() && l.set("bogus", "1").is_err());
        assert_eq!((l.blend, l.look.fx.cell, l.look.fx.mode), (Blend::Screen, 8, Mode::Shape));
    }
}
