mod ascii;
mod doc;
mod segment;

use ascii::{Dither, Mode, CHARSETS};
use doc::{Bg, Blend, Cache, Doc, Fade, Layer, Quality, Recolor, Shared, Target};
use eframe::egui::{self, Color32, Key, KeyboardShortcut, Modifiers, RichText, Sense, Stroke, Ui};
use image::{GrayImage, RgbaImage};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

// Lain Monochrome palette (CLAUDE.md → Style)
const BG: Color32 = Color32::from_rgb(0x0f, 0x0f, 0x0f);
const PANEL: Color32 = Color32::from_rgb(0x0a, 0x0a, 0x0a);
const FG: Color32 = Color32::from_rgb(0xdc, 0xdc, 0xdc);
const DIM: Color32 = Color32::from_rgb(0x6e, 0x6e, 0x6e);
const ACC: Color32 = Color32::from_rgb(0xf5, 0xf5, 0xf5);
const SEL: Color32 = Color32::from_rgb(0x2c, 0x2c, 0x2c);
const RAIL: Color32 = Color32::from_rgb(0x1b, 0x1b, 0x1b);
const LINE: Color32 = Color32::from_rgb(0x3d, 0x3d, 0x3d);
const ERR: Color32 = Color32::from_rgb(0xb8, 0x5c, 0x5c);
const MAX_SIDE: u32 = 4096; // shortcut: images downscaled to 4096px on the long side (GPU texture and memory limit), raise it with a preview separate from the export
const UNDO_MAX: usize = 200;

const HELP: &str = "\
SHORTCUTS
  ctrl+z  ctrl+y / ctrl+shift+z   undo / redo
  ctrl+a                          select all (removes the mask)
  ctrl+o                          open images or a project
  ctrl+s  ctrl+e                  save the project (.txen) / export
  ctrl+shift+c                    copy the ascii text of the active layer
  ctrl+d  del                     duplicate / delete layer (with its sublayers)
  f2                              rename the active layer
  ctrl+i                          invert layer colors (negative)
  arrows (shift ×10)              move the active layer
  pgup / pgdn                     active layer up / down
  space                           play / stop the animation
  :                               command line   ·   esc leaves
  f1                              this help

COMMANDS
  open <file>            export <file.png|.txt|.ans|.gif|.mp4|.webm>
  save [file]            saves the project with all its layers (.txen); without a file, where it was last saved
  play                   wallpaper (exports mp4 and sets it as wallpaper)
  duration <seconds>     fps <n>     quality <standard|high|max>
  size <document|screen|720p|1080p|1440p|4k|vertical|square|WxH>   export resolution
  fx <none|tone|shape|halftone|half|quad|braille>
  subject [color]        subject via AI · color: by color, when the background is a flat color
  bg <keep|transparent|color #hex|blur [radius]>
  undo  redo  dup  del  up  down  center  cover  negate  quit
  solo                   show only the active layer (again: show all)
  layer panel: drag a row to reorder · double click to rename · right click for actions
  invert / unmask / extract    subject mask: invert / remove / extract to a layer
  sub                    sublayer with only the subject: follows its layer, which keeps the background
  <param> <value>        (or set <param> <value>) sets a layer parameter:
    opacity blend scale x y name visible blacks (-1 crush .. 1 lift) threshold (0 off, 0.5 = middle gray) fade fade_a fade_b bg_color blur target
    cell charset contrast bright gamma invert dither sharp edges color ink
    paper paper_on noise seed circle gap size_lum
    jitter ripple (in cells) ripple_len ripple_dir twinkle flicker cycles phase   (particles)
  anim <still|breath|dust|wave|glitch>   ready-made motion style
  recolor <degrees|#hex|off>  changes a hue · recolor_to #hex  recolor_b #hex
    recolor_range <degrees>  recolor_mode <tint|gradient>
  blend: normal multiply screen overlay darken lighten color-dodge color-burn
         hard-light soft-light difference exclusion add subtract
  charset: ascii classic shades binary lines dots, or your own characters";

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("txen").with_app_id("txen").with_inner_size([1440.0, 900.0]),
        ..Default::default()
    };
    eframe::run_native("txen", opts, Box::new(|cc| {
        style(&cc.egui_ctx);
        let mut app = App::new(cc.egui_ctx.clone());
        app.open(std::env::args().skip(1).map(PathBuf::from).collect());
        Ok(Box::new(app))
    }))
}

fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("jb".into(), std::sync::Arc::new(egui::FontData::from_static(ascii::FONT_BYTES)));
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.get_mut(&fam).unwrap().insert(0, "jb".into());
    }
    ctx.set_fonts(fonts);
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;
    v.faint_bg_color = BG;
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = egui::CornerRadius::ZERO;
    v.menu_corner_radius = egui::CornerRadius::ZERO;
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;
    v.selection.bg_fill = LINE; // also the fill of the slider rail
    v.slider_trailing_fill = true;
    v.selection.stroke = Stroke::new(1.0, ACC);
    v.hyperlink_color = ACC;
    for (w, fill, stroke, text) in [
        (&mut v.widgets.noninteractive, PANEL, LINE, FG),
        (&mut v.widgets.inactive, RAIL, LINE, FG),
        (&mut v.widgets.hovered, SEL, DIM, ACC),
        (&mut v.widgets.active, SEL, ACC, ACC),
        (&mut v.widgets.open, SEL, DIM, ACC),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, stroke);
        w.fg_stroke = Stroke::new(1.0, text);
        w.corner_radius = egui::CornerRadius::ZERO;
        w.expansion = 0.0;
    }
    ctx.all_styles_mut(|s| { // stays white on black even with a light system theme
        s.visuals = v.clone();
        for (_, f) in s.text_styles.iter_mut() { f.family = egui::FontFamily::Monospace; f.size = f.size.clamp(12.0, 14.0); }
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.slider_width = 130.0;
    });
}

enum Act { Open, Export, CopyText, Detect(bool), InvertMask, Unmask, Extract, Sub, Dup, Del, Up, Down, Select(usize), Toggle(usize), Solo(usize), Rename(usize), Move(usize, usize), Center, Cover, Reseed, Undo, Redo, Play, Wallpaper, Negate(usize), ExportVideo, Save }

enum Pick { Open(Vec<PathBuf>), Save(PathBuf) }
enum Opened { Image(RgbaImage), Project(Doc) }
type Loaded = (PathBuf, Result<Opened, String>);
fn is_project(p: &Path) -> bool { p.extension().is_some_and(|e| e.eq_ignore_ascii_case("txen")) }

/// `image` for the common formats, ImageMagick for the rest (AVIF, HEIC, JPEG XL, SVG, PSD, camera RAW)
// shortcut: those formats need `magick` installed, switch to native decoders if the app must ship self-contained
fn load(path: &Path) -> Result<RgbaImage, String> {
    let mut img = match image::open(path) {
        Ok(i) => i.to_rgba8(),
        Err(e) => {
            // absolute path: magick would read a relative name like "msl:x" as a coder prefix
            let mut src = std::fs::canonicalize(path).map_err(|_| e.to_string())?.into_os_string();
            src.push("[0]"); // first frame, or the flattened PSD
            let out = std::process::Command::new("magick").args(["-background", "none", "-density", "300"]).arg(src)
                .args(["-auto-orient", "-depth", "8", "-define", "png:compression-level=1", "png:-"]).output()
                .map_err(|_| format!("{e} (install ImageMagick to open this format)"))?;
            image::load_from_memory(&out.stdout).map_err(|_| e.to_string())?.to_rgba8()
        }
    };
    let long = img.width().max(img.height());
    if long > MAX_SIDE {
        let k = MAX_SIDE as f32 / long as f32;
        img = image::imageops::resize(&img, (img.width() as f32 * k) as u32, (img.height() as f32 * k) as u32, image::imageops::FilterType::Lanczos3);
    }
    Ok(img)
}
enum Seg { Progress(String), Done(u64, Shared<RgbaImage>, Result<GrayImage, String>) }
/// animation export: progress, then the written file (and whether to set it as wallpaper)
enum Task { Progress(String), Done(Result<(PathBuf, bool), String>) }

struct App {
    ctx: egui::Context,
    doc: Doc,
    committed: Doc,
    undo: Vec<Doc>,
    redo: Vec<Doc>,
    active: usize,
    next_id: u64,
    cache: Cache,
    shown: Option<Doc>,
    job: Option<Receiver<(Doc, RgbaImage)>>,
    tex: Option<egui::TextureHandle>,
    seg: Option<Receiver<Seg>>,
    task: Option<Receiver<Task>>,
    dialog: Option<Receiver<Pick>>, // file dialog open in another thread
    loads: (mpsc::Sender<Loaded>, Receiver<Loaded>), // images decoded by `open` threads
    loading: usize,
    file: Option<PathBuf>, // the project file ctrl+s writes to
    thumbs: std::collections::HashMap<u64, (Shared<RgbaImage>, egui::TextureHandle, Swatches)>,
    icons: std::collections::HashMap<u64, (Option<Arc<RgbaImage>>, egui::TextureHandle)>, // layer panel: processed result
    drag: Option<usize>, // layer row being dragged
    renaming: Option<(u64, bool)>, // layer whose name is being edited in its row, and whether to focus the field
    playing: bool,
    t0: std::time::Instant,
    cmd: String,
    history: Vec<String>,
    hist: usize,
    focus_cmd: bool,
    msg: (String, bool),
    help: bool,
    screen: Option<[u32; 2]>, // physical monitor resolution, for the wallpaper
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        Self { ctx, doc: Doc::default(), committed: Doc::default(), undo: vec![], redo: vec![], active: 0, next_id: 1,
            cache: Default::default(), shown: None, job: None, tex: None, seg: None, cmd: String::new(), history: vec![],
            hist: 0, focus_cmd: false, task: None, dialog: None, loads: mpsc::channel(), loading: 0, file: None, thumbs: Default::default(), icons: Default::default(), drag: None, renaming: None, playing: false, t0: std::time::Instant::now(), msg: ("ready · : for a command · f1 for help".into(), false), help: false, screen: None }
    }
    /// thumbnail and dominant colors of the layer source image, rebuilt only when the image changes
    fn thumb(&mut self, l: &Layer) -> (egui::TextureHandle, Swatches) {
        if let Some((img, t, p)) = self.thumbs.get(&l.id) && *img == l.img { return (t.clone(), p.clone()); }
        let small = image::imageops::thumbnail(&*l.img, 72, 72);
        let ci = egui::ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], small.as_raw());
        let t = self.ctx.load_texture(format!("thumb{}", l.id), ci, egui::TextureOptions::LINEAR);
        let p = doc::palette(&image::imageops::thumbnail(&*l.img, 160, 160));
        self.thumbs.insert(l.id, (l.img.clone(), t.clone(), p.clone()));
        (t, p)
    }
    /// layer panel icon: the processed layer (effect, color, cut) as the cache has it; while it is being
    /// rendered, or during playback, the last one stays
    fn icon(&mut self, l: &Layer) -> egui::TextureHandle {
        let out = doc::cached_pixels(&self.cache, l);
        match (self.icons.get(&l.id), &out) {
            (Some((Some(k), t)), Some(o)) if Arc::ptr_eq(k, o) => return t.clone(),
            (Some((_, t)), None) => return t.clone(),
            _ => {}
        }
        let small = image::imageops::thumbnail(out.as_deref().unwrap_or(&*l.img), 72, 72);
        let ci = egui::ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], small.as_raw());
        let t = self.ctx.load_texture(format!("icon{}", l.id), ci, egui::TextureOptions::LINEAR);
        self.icons.insert(l.id, (out, t.clone()));
        t
    }
    fn say(&mut self, s: impl Into<String>) { self.msg = (s.into(), false); }
    fn fail(&mut self, s: impl Into<String>) { self.msg = (s.into(), true); }
    fn layer(&mut self) -> Option<&mut Layer> { self.doc.layers.get_mut(self.active) }
    /// the layer the selection belongs to: for a sublayer it is its layer
    fn owner(&self) -> usize {
        let p = self.doc.layers.get(self.active).and_then(|l| l.parent);
        self.doc.layers.iter().position(|l| Some(l.id) == p).unwrap_or(self.active)
    }
    fn clamp(&mut self) { self.active = self.active.min(self.doc.layers.len().saturating_sub(1)); }
    fn active_id(&self) -> Option<u64> { self.doc.layers.get(self.active).map(|l| l.id) }
    /// the active layer stays the same layer (by id) when the list changes under it
    fn keep(&mut self, id: Option<u64>) {
        self.active = self.doc.layers.iter().position(|l| Some(l.id) == id).unwrap_or(self.active);
        self.clamp();
    }

    // ---------- undo / redo: snapshots of the Doc (images are shared) ----------
    fn commit(&mut self) {
        if self.doc != self.committed {
            self.undo.push(std::mem::replace(&mut self.committed, self.doc.clone()));
            if self.undo.len() > UNDO_MAX { self.undo.remove(0); }
            self.redo.clear();
        }
    }
    fn undo(&mut self) {
        self.commit();
        match self.undo.pop() {
            Some(d) => { let id = self.active_id(); self.redo.push(std::mem::replace(&mut self.doc, d)); self.committed = self.doc.clone(); self.keep(id); self.say("undone"); }
            None => self.fail("nothing to undo"),
        }
    }
    fn redo(&mut self) {
        match self.redo.pop() {
            Some(d) => { let id = self.active_id(); self.undo.push(std::mem::replace(&mut self.doc, d)); self.committed = self.doc.clone(); self.keep(id); self.say("redone"); }
            None => self.fail("nothing to redo"),
        }
    }

    // ---------- file ----------
    /// decodes in a thread (a camera RAW takes seconds); one thread per batch keeps the layers in the picked order
    fn open(&mut self, files: Vec<PathBuf>) {
        self.loading += files.len();
        let (tx, ctx) = (self.loads.0.clone(), self.ctx.clone());
        std::thread::spawn(move || for f in files {
            let r = if is_project(&f) { std::fs::read(&f).map_err(|e| e.to_string()).and_then(|d| Doc::load(&d)).map(Opened::Project) } else { load(&f).map(Opened::Image) };
            let _ = tx.send((f, r));
            ctx.request_repaint();
        });
    }
    fn poll_loads(&mut self) {
        while let Ok((path, r)) = self.loads.1.try_recv() {
            self.loading -= 1;
            self.opened(&path, r);
        }
    }
    fn opened(&mut self, path: &Path, r: Result<Opened, String>) {
        match r {
            Ok(Opened::Project(d)) => { // replaces the document; ctrl+z brings the old one back
                self.next_id = d.layers.iter().map(|l| l.id).max().unwrap_or(0) + 1;
                (self.doc, self.active, self.file) = (d, 0, Some(path.to_path_buf()));
                self.say(format!("opened {}", path.display()));
            }
            Ok(Opened::Image(img)) => {
                if self.doc.layers.is_empty() { self.doc.w = img.width(); self.doc.h = img.height(); }
                let name = path.file_name().map_or("layer".into(), |n| n.to_string_lossy().to_string());
                let l = Layer::new(self.next_id, name.clone(), img, &self.doc);
                self.next_id += 1;
                let at = if self.doc.layers.is_empty() { 0 } else { self.active + 1 };
                self.doc.layers.insert(at, l);
                self.active = at;
                self.say(format!("opened {name}"));
            }
            Err(e) => self.fail(format!("cannot open {}: {e}", path.display())),
        }
    }
    fn export(&mut self, path: &Path) {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("png").to_lowercase();
        let res = match ext.as_str() {
            "txen" => return self.save(path.to_path_buf()),
            "txt" | "ans" => {
                let Some(l) = self.doc.layers.get(self.active) else { return self.fail("no layer") };
                match doc::cached_ascii(&self.cache, l) {
                    Some(a) => std::fs::write(path, if ext == "txt" { a.text() } else { a.ansi() }).map_err(|e| e.to_string()),
                    None => Err("the active layer has no ascii effect (or it is still rendering)".into()),
                }
            }
            _ if self.doc.layers.is_empty() => Err("nothing to export".into()),
            _ => return self.export_anim(path.to_path_buf(), false), // images and videos in a thread: they can take seconds
        };
        match res { Ok(()) => self.say(format!("exported {}", path.display())), Err(e) => self.fail(e) }
    }

    /// writes the project in a thread (encoding the images takes a moment), to a temporary file first:
    /// a failed write must not destroy the project already on disk
    fn save(&mut self, path: PathBuf) {
        if self.doc.layers.is_empty() { return self.fail("nothing to save"); }
        if self.task.is_some() { return self.fail("export already running"); }
        self.file = Some(path.clone());
        let (d, ctx) = (self.doc.clone(), self.ctx.clone());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let tmp = path.with_extension("txen.tmp");
            let r = d.save().and_then(|b| std::fs::write(&tmp, b).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string()));
            let _ = tx.send(Task::Done(r.map(|()| (path, false))));
            ctx.request_repaint();
        });
        self.task = Some(rx);
    }

    /// exports the loop frame by frame in a thread; `wallpaper` then sets it as the Omarchy wallpaper
    fn export_anim(&mut self, path: PathBuf, wallpaper: bool) {
        if self.doc.layers.is_empty() { return self.fail("nothing to export"); }
        if self.task.is_some() { return self.fail("export already running"); }
        // the wallpaper takes the screen resolution, unless another one was picked
        let size = self.doc.anim.size.or(if wallpaper { self.screen } else { None });
        let (d, ctx) = (self.doc.for_export(size), self.ctx.clone());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let progress = |s: String| { let _ = tx.send(Task::Progress(s)); ctx.request_repaint(); };
            let r = anim_file(&d, &path, wallpaper, &progress).map(|()| (path, wallpaper));
            let _ = tx.send(Task::Done(r));
            ctx.request_repaint();
        });
        self.task = Some(rx);
    }
    /// opens a file dialog in a thread: if the ui thread waited for the dialog,
    /// the window would stop responding and Hyprland would show «Application Not Responding»
    fn ask(&mut self, dialog: impl FnOnce() -> Option<Pick> + Send + 'static) {
        if self.dialog.is_some() { return self.fail("a dialog is already open"); }
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || { if let Some(p) = dialog() { let _ = tx.send(p); } ctx.request_repaint(); });
        self.dialog = Some(rx);
    }
    fn poll_dialog(&mut self) {
        let Some(rx) = &self.dialog else { return };
        match rx.try_recv() {
            Ok(pick) => { self.dialog = None; match pick { Pick::Open(files) => self.open(files), Pick::Save(p) => self.export(&p) } }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.dialog = None, // cancelled
        }
    }
    fn poll_task(&mut self) {
        let Some(rx) = &self.task else { return };
        loop {
            match rx.try_recv() {
                Ok(Task::Progress(s)) => self.msg = (s, false),
                Ok(Task::Done(r)) => {
                    self.task = None;
                    match r {
                        Ok((p, false)) => self.say(format!("{} {}", if is_project(&p) { "saved" } else { "exported" }, p.display())),
                        Ok((p, true)) => match std::process::Command::new("omarchy").args(["theme", "bg", "set"]).arg(&p).status() {
                            Ok(st) if st.success() => self.say(format!("wallpaper set: {}", p.display())),
                            _ => self.fail(format!("video saved to {} but could not set it as wallpaper", p.display())),
                        },
                        Err(e) => self.fail(format!("export failed: {e}")),
                    }
                    return;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => { self.task = None; return self.fail("export interrupted"); }
            }
        }
    }
    fn wallpaper(&mut self) {
        let dir = PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Pictures/txen");
        if let Err(e) = std::fs::create_dir_all(&dir) { return self.fail(e.to_string()); }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.export_anim(dir.join(format!("txen-{stamp}.mp4")), true);
    }

    // ---------- subject selection (separate thread) ----------
    /// `key`: by color (flat-color background) instead of the model
    fn detect(&mut self, key: bool) {
        if self.seg.is_some() { return self.fail("selection already running"); }
        let Some(l) = self.doc.layers.get(self.owner()) else { return self.fail("no layer") };
        let (id, img, ctx) = (l.id, l.img.clone(), self.ctx.clone());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let progress = |s: String| { let _ = tx.send(Seg::Progress(s)); ctx.request_repaint(); };
            let r = if key { Ok(segment::key_mask(&img)) } else { segment::subject_mask(&img, &progress) };
            let _ = tx.send(Seg::Done(id, img, r));
            ctx.request_repaint();
        });
        self.seg = Some(rx);
        self.say("selecting subject…");
    }
    fn poll_seg(&mut self) {
        let Some(rx) = &self.seg else { return };
        loop {
            match rx.try_recv() {
                Ok(Seg::Progress(s)) => self.msg = (s, false),
                Ok(Seg::Done(id, img, r)) => {
                    self.seg = None;
                    match r {
                        Ok(m) => match self.doc.layers.iter_mut().find(|l| l.id == id && l.img == img) {
                            Some(l) => { l.look.mask = Some(Shared::new(m)); self.say("subject selected"); }
                            None => self.fail("the layer changed during selection"),
                        },
                        Err(e) => self.fail(format!("selection failed: {e}")),
                    }
                    return;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => { self.seg = None; return self.fail("selection interrupted"); }
            }
        }
    }

    // ---------- background compositing: at most one job, the latest state wins ----------
    fn poll_render(&mut self) {
        if let Some(rx) = &self.job {
            match rx.try_recv() {
                Ok((d, img)) => {
                    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                    let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
                    match &mut self.tex { Some(t) => t.set(ci, opts), None => self.tex = Some(self.ctx.load_texture("composite", ci, opts)) }
                    self.shown = Some(d);
                    self.job = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => { self.job = None; self.shown = Some(self.doc.clone()); self.fail("error while rendering"); }
            }
        }
        let target = if self.playing {
            self.ctx.request_repaint();
            self.doc.at((self.t0.elapsed().as_secs_f32() * self.doc.anim.fps as f32) as u32)
        } else { self.doc.clone() };
        if self.job.is_none() && self.shown.as_ref() != Some(&target) {
            if self.doc.layers.is_empty() { self.tex = None; self.shown = Some(target); return; }
            let (d, cache, ctx) = (target, self.cache.clone(), self.ctx.clone());
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || { let img = doc::compose(&d, &cache); let _ = tx.send((d, img)); ctx.request_repaint(); });
            self.job = Some(rx);
        }
    }

    // ---------- actions ----------
    fn act(&mut self, a: Act) {
        let n = self.doc.layers.len();
        let (dw, dh) = (self.doc.w, self.doc.h);
        let probe = Doc { w: dw, h: dh, ..Default::default() };
        let own = self.owner();
        match a {
            Act::Save => match self.file.clone() {
                Some(p) => self.save(p),
                None => self.ask(|| rfd::FileDialog::new().set_file_name("project.txen").add_filter("txen project", &["txen"]).save_file().map(|mut p| { p.set_extension("txen"); Pick::Save(p) })),
            },
            Act::Open => self.ask(|| rfd::FileDialog::new().add_filter("images and projects", &["txen", "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "avif", "heic", "heif", "jxl", "svg", "psd", "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2"]).pick_files().map(Pick::Open)),
            Act::Export => self.ask(|| rfd::FileDialog::new().set_file_name("txen.png").add_filter("png", &["png"]).add_filter("video", &["mp4", "webm"]).add_filter("gif", &["gif"]).add_filter("text", &["txt"]).add_filter("ansi", &["ans"]).save_file().map(Pick::Save)),
            Act::ExportVideo => self.ask(|| rfd::FileDialog::new().set_file_name("txen.mp4").add_filter("video", &["mp4", "webm"]).add_filter("gif", &["gif"]).save_file().map(|mut p| {
                // the dialog does not change the extension when the filter changes: without a video extension it exports mp4
                if !matches!(p.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref(), Some("mp4" | "webm" | "gif")) { p.set_extension("mp4"); }
                Pick::Save(p)
            })),
            Act::CopyText => match self.doc.layers.get(self.active).and_then(|l| doc::cached_ascii(&self.cache, l)) {
                Some(a) => { let t = a.text(); self.say(format!("copied {} lines of ascii", t.lines().count())); self.ctx.copy_text(t); }
                None => self.fail("the active layer has no ascii effect"),
            },
            Act::Detect(key) => self.detect(key),
            Act::InvertMask => if let Some(l) = self.doc.layers.get_mut(own) && let Some(m) = &l.look.mask {
                let mut inv = (*m.0).clone();
                image::imageops::invert(&mut inv);
                l.look.mask = Some(Shared::new(inv));
            },
            Act::Unmask => if let Some(l) = self.doc.layers.get_mut(own) { l.look.mask = None; self.say("all selected"); },
            Act::Extract => if let Some(l) = self.doc.layers.get(self.active).cloned() && let Some(m) = &l.look.mask {
                let mut img = (*l.img.0).clone();
                for (p, a) in img.pixels_mut().zip(m.pixels()) { p[3] = (p[3] as u16 * a[0] as u16 / 255) as u8; }
                let mut nl = Layer { id: self.next_id, name: format!("{} subject", l.name), img: Shared::new(img), parent: None, ..l };
                nl.look = Layer::new(0, String::new(), RgbaImage::new(1, 1), &probe).look;
                self.next_id += 1;
                self.doc.layers.insert(self.active + 1, nl);
                self.active += 1;
            },
            Act::Sub => match self.doc.layers.get(own).cloned() {
                Some(p) if p.look.mask.is_some() => {
                    let k = self.doc.layers.iter().filter(|l| l.parent == Some(p.id)).count() + 1;
                    let look = Layer::new(0, String::new(), RgbaImage::new(1, 1), &probe).look;
                    self.doc.layers.push(Layer { id: self.next_id, name: format!("{} subject {k}", p.name), parent: Some(p.id), look,
                        opacity: 1.0, blend: Blend::Normal, anim: Default::default(), ..p });
                    self.next_id += 1;
                    self.active = n; // born at the bottom: `Doc::link` moves it above its layer and the active layer follows it
                    self.say("sublayer with only the subject · the layer keeps the background");
                }
                _ => self.fail("select the subject first (subject)"),
            },
            Act::Dup => if let Some(l) = self.doc.layers.get(self.active).cloned() {
                let id = self.next_id;
                let subs: Vec<Layer> = self.doc.layers.iter().filter(|c| c.parent == Some(l.id)).cloned().collect();
                self.doc.layers.insert(self.active + 1, Layer { id, name: format!("{} copy", l.name), ..l });
                for (k, c) in subs.into_iter().enumerate() { // with its sublayers, like delete: `Doc::link` puts them above the copy
                    self.doc.layers.push(Layer { id: id + 1 + k as u64, parent: Some(id), ..c });
                    self.next_id += 1;
                }
                self.next_id += 1;
                self.active += 1;
            },
            Act::Del => if n > 0 {
                let id = self.doc.layers[self.active].id;
                self.doc.layers.retain(|l| l.id != id && l.parent != Some(id)); // with its sublayers
                if self.doc.layers.is_empty() { self.doc.w = 0; self.doc.h = 0; }
                self.active = self.active.saturating_sub(1); // the layer below becomes active
                self.clamp();
            },
            Act::Move(from, to) => if from < n {
                let l = self.doc.layers.remove(from);
                self.active = to.min(n - 1);
                self.doc.layers.insert(self.active, l); // `Doc::link` regroups: a layer carries its sublayers, a sublayer stays above its layer
            },
            Act::Solo(i) => if let Some(id) = self.doc.layers.get(i).map(|l| l.id) {
                let mine = |l: &Layer| l.id == id || l.parent == Some(id);
                let back = self.doc.layers.iter().all(|l| l.visible == mine(l)); // already solo: show everything again
                for l in self.doc.layers.iter_mut() { l.visible = back || mine(l); }
                self.say(if back { "all layers visible" } else { "solo: only this layer visible" });
            },
            Act::Rename(i) => if let Some(l) = self.doc.layers.get(i) { self.renaming = Some((l.id, true)); },
            Act::Up | Act::Down => if let Some(p) = self.doc.layers.get(self.active).map(|l| l.parent) {
                // swap with the next one at the same level: a layer jumps over the others taking its sublayers along (`Doc::link`)
                let same = |j: &usize| self.doc.layers[*j].parent == p;
                let j = if matches!(a, Act::Up) { (self.active + 1..n).find(same) } else { (0..self.active).rev().find(same) };
                if let Some(j) = j { self.doc.layers.swap(self.active, j); self.active = j; }
            },
            Act::Select(i) => self.active = i,
            Act::Toggle(i) => {
                let (id, v) = (self.doc.layers[i].id, !self.doc.layers[i].visible);
                for l in self.doc.layers.iter_mut().filter(|l| l.id == id || l.parent == Some(id)) { l.visible = v; }
            }
            Act::Center => if let Some(l) = self.layer() { l.center(&probe); },
            Act::Cover => if let Some(l) = self.layer() { l.cover(&probe); },
            Act::Reseed => if let Some(l) = self.layer() { l.look.fx.seed = l.look.fx.seed.wrapping_mul(747_796_405).wrapping_add(2_891_336_453); },
            Act::Negate(i) => if let Some(l) = self.doc.layers.get_mut(i) {
                l.look.negate ^= true;
                let on = l.look.negate;
                self.say(if on { "colors inverted" } else { "colors normal" });
            },
            Act::Play => { self.playing ^= true; self.t0 = std::time::Instant::now(); }
            Act::Wallpaper => self.wallpaper(),
            Act::Undo => self.undo(),
            Act::Redo => self.redo(),
        }
    }

    fn run(&mut self, line: &str) {
        let line = line.trim().trim_start_matches(':').trim();
        if line.is_empty() { return; }
        self.history.push(line.to_string());
        let (cmd, arg) = line.split_once(' ').map_or((line, ""), |(c, a)| (c, a.trim()));
        let expand = |a: &str| PathBuf::from(match a.strip_prefix("~/") { Some(r) => format!("{}/{r}", std::env::var("HOME").unwrap_or_default()), None => a.into() });
        let act = match cmd {
            "help" | "h" | "?" => { self.help ^= true; None }
            "open" | "o" | "e" => { if arg.is_empty() { Some(Act::Open) } else { self.open(vec![expand(arg)]); None } }
            "export" => { if arg.is_empty() { Some(Act::Export) } else { self.export(&expand(arg)); None } }
            "save" | "w" => { if arg.is_empty() { Some(Act::Save) } else { let mut p = expand(arg); p.set_extension("txen"); self.save(p); None } }
            "copy" => Some(Act::CopyText),
            "negate" | "neg" => Some(Act::Negate(self.active)),
            "play" | "p" => { self.playing ^= true; self.t0 = std::time::Instant::now(); None }
            "wallpaper" => { self.wallpaper(); None }
            "duration" | "fps" => {
                match arg.parse::<f32>() {
                    Ok(v) if cmd == "duration" => { self.doc.anim.duration = v.clamp(0.5, 60.0); self.say(format!("duration {v}s")); }
                    Ok(v) => { self.doc.anim.fps = v.clamp(1.0, 60.0) as u32; self.say(format!("{v} fps")); }
                    Err(_) => self.fail(format!("'{arg}' is not a number")),
                }
                None
            }
            "size" | "res" => {
                let size = match arg {
                    "document" | "doc" => Some(None),
                    "screen" => self.screen.map(Some),
                    _ => doc::SIZES.iter().find(|s| s.0 == arg).map(|s| Some(s.1)).or_else(|| {
                        let (w, h) = arg.split_once('x')?;
                        Some(Some([w.parse::<u32>().ok()?.clamp(16, 8192), h.parse::<u32>().ok()?.clamp(16, 8192)]))
                    }),
                };
                match size {
                    Some(s) => { self.doc.anim.size = s; self.say(format!("export resolution: {}", size_name(s, &self.doc))); }
                    None => self.fail("resolution: document screen 720p 1080p 1440p 4k vertical square, or WxH (e.g. 3000x2000)"),
                }
                None
            }
            "quality" => {
                match Quality::parse(arg) {
                    Some(q) => { self.doc.anim.quality = q; self.say(format!("video quality: {arg}")); }
                    None => self.fail("quality: standard high max"),
                }
                None
            }
            "subject" | "sel" => Some(Act::Detect(matches!(arg, "color"))),
            "invert" => Some(Act::InvertMask),
            "unmask" => Some(Act::Unmask),
            "extract" => Some(Act::Extract),
            "sub" => Some(Act::Sub),
            "undo" | "u" => Some(Act::Undo),
            "redo" => Some(Act::Redo),
            "dup" => Some(Act::Dup),
            "del" => Some(Act::Del),
            "solo" => Some(Act::Solo(self.active)),
            "up" => Some(Act::Up),
            "down" => Some(Act::Down),
            "center" => Some(Act::Center),
            "cover" => Some(Act::Cover),
            "quit" | "q" => { self.ctx.send_viewport_cmd(egui::ViewportCommand::Close); None }
            _ => {
                let (k, v) = if cmd == "set" { arg.split_once(' ').map_or((arg, ""), |(k, v)| (k, v.trim())) } else { (cmd, arg) };
                let r = match self.layer() {
                    None => Err("no layer: open an image first".to_string()),
                    Some(l) if k == "bg" => {
                        let mut it = v.split_whitespace();
                        let mode = it.next().unwrap_or("");
                        l.set("bg", mode).and_then(|_| match (mode, it.next()) {
                            ("color", Some(c)) => l.set("bg_color", c),
                            ("blur", Some(r)) => l.set("blur", r),
                            _ => Ok(()),
                        })
                    }
                    Some(l) => l.set(k, v),
                };
                match r { Ok(()) => self.say(format!("{k} = {v}")), Err(e) => self.fail(e) }
                None
            }
        };
        if let Some(a) = act { self.act(a); }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let typing = ctx.egui_wants_keyboard_input();
        let sc = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(m, k)));
        if sc(Modifiers::NONE, Key::F1) { self.help ^= true; }
        if typing { return; }
        if sc(Modifiers::NONE, Key::F2) { acts.push(Act::Rename(self.active)); } // with a text field focused, ctrl+z/ctrl+a etc. stay with the field
        let cs = Modifiers::COMMAND | Modifiers::SHIFT;
        if sc(cs, Key::Z) || sc(Modifiers::COMMAND, Key::Y) { acts.push(Act::Redo); }
        if sc(Modifiers::COMMAND, Key::Z) { acts.push(Act::Undo); }
        if sc(cs, Key::C) { acts.push(Act::CopyText); }
        if sc(Modifiers::COMMAND, Key::A) { acts.push(Act::Unmask); }
        if sc(Modifiers::COMMAND, Key::O) { acts.push(Act::Open); }
        if sc(Modifiers::COMMAND, Key::S) { acts.push(Act::Save); }
        if sc(Modifiers::COMMAND, Key::E) { acts.push(Act::Export); }
        if sc(Modifiers::COMMAND, Key::D) { acts.push(Act::Dup); }
        if sc(Modifiers::COMMAND, Key::I) { acts.push(Act::Negate(self.active)); }
        if sc(Modifiers::NONE, Key::Delete) { acts.push(Act::Del); }
        if sc(Modifiers::NONE, Key::PageUp) { self.active = (self.active + 1).min(self.doc.layers.len().saturating_sub(1)); }
        if sc(Modifiers::NONE, Key::PageDown) { self.active = self.active.saturating_sub(1); }
        if sc(Modifiers::NONE, Key::Escape) { self.help = false; }
        if sc(Modifiers::NONE, Key::Space) { self.playing ^= true; self.t0 = std::time::Instant::now(); }
        let colon = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == ":")));
        if colon { self.focus_cmd = true; }
        let (dx, dy) = ctx.input(|i| {
            let step = if i.modifiers.shift { 10.0 } else { 1.0 };
            let k = |key| if i.key_pressed(key) { step } else { 0.0 };
            (k(Key::ArrowRight) - k(Key::ArrowLeft), k(Key::ArrowDown) - k(Key::ArrowUp))
        });
        if (dx, dy) != (0.0, 0.0) && let Some(l) = self.layer() { l.x += dx; l.y += dy; }
    }
}

// ---------- terminal-style widgets ----------

fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new().stroke(Stroke::new(1.0, LINE)).inner_margin(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(format!("[ {title} ]")).color(ACC));
        ui.add_space(4.0);
        add(ui);
    });
    ui.add_space(8.0);
}
/// checkerboard: where the image is transparent
fn checker(p: &egui::Painter, rect: egui::Rect, cell: f32) {
    for y in 0..(rect.height() / cell).ceil() as i32 {
        for x in 0..(rect.width() / cell).ceil() as i32 {
            let c = if (x + y) % 2 == 0 { Color32::from_gray(22) } else { Color32::from_gray(14) };
            p.rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(x as f32 * cell, y as f32 * cell), egui::vec2(cell, cell)), 0.0, c);
        }
    }
}
fn btn(ui: &mut Ui, label: &str) -> bool { ui.button(format!("[ {label} ]")).clicked() }

const LABEL_W: f32 = 96.0;
/// row "label | control": the label has a fixed width, the control takes the remaining space
fn row<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(LABEL_W, ui.spacing().interact_size.y), Sense::hover());
        ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, label, egui::FontId::monospace(13.0), FG);
        add(ui)
    }).inner
}
fn combo<T: Copy + PartialEq>(ui: &mut Ui, label: &str, v: &mut T, all: &[T], name: impl Fn(T) -> &'static str) {
    row(ui, label, |ui| {
        egui::ComboBox::from_id_salt(label).selected_text(name(*v)).width(ui.available_width()).show_ui(ui, |ui| {
            for &o in all { ui.selectable_value(v, o, name(o)); }
        });
    });
}
fn slider(ui: &mut Ui, label: &str, v: &mut f32, r: std::ops::RangeInclusive<f32>) {
    row(ui, label, |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 64.0).max(40.0); // 64 = value box
        ui.add(egui::Slider::new(v, r).max_decimals(2));
    });
}
fn color(ui: &mut Ui, label: &str, c: &mut [u8; 3]) { row(ui, label, |ui| egui::color_picker::color_edit_button_srgb(ui, c)); }
fn check(ui: &mut Ui, v: &mut bool, label: &str) { row(ui, "", |ui| ui.checkbox(v, label)); }

/// readable summary of what the layer does: shown in the list and at the top of the properties
fn tags(l: &Layer) -> String {
    let a = &l.anim;
    let mut t: Vec<String> = vec![];
    if l.look.fx.mode != Mode::None { t.push(l.look.fx.mode.name().into()); }
    if l.blend != Blend::Normal { t.push(l.blend.name().into()); }
    if l.opacity < 1.0 { t.push(format!("{:.0}%", l.opacity * 100.0)); }
    if let Some(rc) = l.look.recolor { t.push(format!("{} → {}", doc::hue_name(rc.hue), if rc.gradient { "gradient" } else { "color" })); }
    if l.look.blacks != 0.0 { t.push(format!("blacks {:+.0}%", l.look.blacks * 100.0)); }
    if l.look.threshold > 0.0 { t.push(format!("threshold {:.0}%", l.look.threshold * 100.0)); }
    if l.look.negate { t.push("negative".into()); }
    if l.parent.is_some() { t.push("↳ subject only".into()); }
    else if l.look.cut { t.push("◐ background only".into()); }
    else if l.look.mask.is_some() { t.push(if l.look.bg == Bg::Keep { "◐ selection".into() } else { format!("◐ background {}", l.look.bg.name()) }); }
    if l.look.fx.mode != Mode::None && l.look.mask.is_some() && l.parent.is_none() && l.look.target != Target::All { t.push(format!("fx on {}", l.look.target.name())); }
    if l.look.fade != Fade::None { t.push(format!("fade {}", l.look.fade.name())); }
    if l.look.fx.mode != Mode::None && [a.jitter, a.ripple, a.twinkle, a.flicker].iter().any(|v| *v != 0.0) { t.push("~ particles".into()); }
    if !l.visible { t.push("hidden".into()); }
    if t.is_empty() { "original".into() } else { t.join(" · ") }
}

type Swatches = Vec<(f32, f32, [u8; 3])>;

fn props(ui: &mut Ui, l: &mut Layer, idx: usize, pal: &[(f32, f32, [u8; 3])], acts: &mut Vec<Act>, seg_busy: bool) {
    egui::Frame::new().fill(SEL).stroke(Stroke::new(1.0, ACC)).inner_margin(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(format!("▶ EDITING LAYER {idx:02}")).color(ACC).strong());
        row(ui, "name", |ui| ui.add(egui::TextEdit::singleline(&mut l.name).desired_width(ui.available_width())));
        ui.label(RichText::new(tags(l)).color(FG));
    });
    ui.add_space(8.0);
    section(ui, "MIX", |ui| {
        slider(ui, "opacity", &mut l.opacity, 0.0..=1.0);
        combo(ui, "blend", &mut l.blend, Blend::ALL, Blend::name);
        let prev = l.scale;
        slider(ui, "scale", &mut l.scale, 0.05..=4.0);
        if l.scale != prev { // scale around the layer center
            l.x -= l.img.width() as f32 * (l.scale - prev) / 2.0;
            l.y -= l.img.height() as f32 * (l.scale - prev) / 2.0;
        }
        combo(ui, "fade", &mut l.look.fade, Fade::ALL, Fade::name);
        if l.look.fade != Fade::None {
            slider(ui, "start", &mut l.look.fade_a, 0.0..=1.0);
            slider(ui, "end", &mut l.look.fade_b, 0.0..=1.0);
        }
        ui.horizontal_wrapped(|ui| {
            if btn(ui, "center") { acts.push(Act::Center); }
            if btn(ui, "cover") { acts.push(Act::Cover); }
            if ui.add(egui::Button::selectable(l.look.negate, "[ invert colors ]")).on_hover_text("layer negative · ctrl+i").clicked() { acts.push(Act::Negate(idx)); }
        });
        slider(ui, "blacks", &mut l.look.blacks, -1.0..=1.0);
        let mut on = l.look.threshold > 0.0;
        if ui.checkbox(&mut on, "threshold (black and white)").changed() { l.look.threshold = if on { 0.5 } else { 0.0 }; }
        if on { slider(ui, "level", &mut l.look.threshold, 0.01..=1.0); }
    });

    section(ui, "COLOR", |ui| {
        if pal.is_empty() { ui.label(RichText::new("no saturated color to change (image is nearly black and white)").color(DIM)); }
        else { ui.label(RichText::new("colors found · click the one to change").color(DIM)); }
        ui.horizontal_wrapped(|ui| {
            for &(hue, share, [r, g, b]) in pal {
                let on = l.look.recolor.is_some_and(|rc| (rc.hue - hue).abs() < 1.0);
                let txt = RichText::new(format!("■ {} {:.0}%", doc::hue_name(hue), share * 100.0)).color(Color32::from_rgb(r, g, b));
                if ui.add(egui::Button::selectable(on, txt)).on_hover_text(format!("hue {hue:.0}°")).clicked() {
                    l.look.recolor = Some(Recolor { hue, ..l.look.recolor.unwrap_or(Recolor::new(hue)) });
                }
            }
        });
        if let Some(rc) = &mut l.look.recolor {
            ui.add_space(4.0);
            row(ui, "change", |ui| ui.label(RichText::new(format!("■ {} ({:.0}°)", doc::hue_name(rc.hue), rc.hue)).color({
                let [r, g, b] = doc::hsv_rgb(rc.hue, 0.8, 0.9); Color32::from_rgb(r, g, b) })));
            slider(ui, "tolerance", &mut rc.range, 5.0..=90.0);
            row(ui, "with", |ui| {
                if ui.add(egui::Button::selectable(!rc.gradient, "[ tint ]")).on_hover_text("one color, highlights and shadows stay").clicked() { rc.gradient = false; }
                if ui.add(egui::Button::selectable(rc.gradient, "[ gradient ]")).on_hover_text("color ramp: dark areas → color A, light → color B").clicked() { rc.gradient = true; }
            });
            if rc.gradient { color(ui, "darks (A)", &mut rc.to); color(ui, "lights (B)", &mut rc.to_b); }
            else { color(ui, "new color", &mut rc.to); }
            if btn(ui, "remove recolor") { l.look.recolor = None; }
        }
    });

    section(ui, "SUBJECT", |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!seg_busy, egui::Button::new("[ select subject (AI) ]")).clicked() { acts.push(Act::Detect(false)); }
            if ui.add_enabled(!seg_busy, egui::Button::new("[ by color ]")).on_hover_text("for flat-color backgrounds: removes the border color, pixel-exact").clicked() { acts.push(Act::Detect(true)); }
            if l.look.mask.is_some() {
                if btn(ui, "invert") { acts.push(Act::InvertMask); }
                if btn(ui, "extract") { acts.push(Act::Extract); }
                if btn(ui, "clear") { acts.push(Act::Unmask); }
                if ui.button("[ sublayer ]").on_hover_text("new sublayer with only the subject, with its own effect, blend and motion · the layer keeps the background").clicked() { acts.push(Act::Sub); }
            }
        });
        if l.parent.is_some() {
            ui.label(RichText::new("sublayer: shows only the subject of its layer and follows it · the selection above is the layer's").color(DIM));
        } else if l.look.mask.is_some() {
            ui.add_space(4.0);
            combo(ui, "background", &mut l.look.bg, Bg::ALL, Bg::name);
            if l.look.bg == Bg::Color { color(ui, "color", &mut l.look.bg_color); }
            if l.look.bg == Bg::Blur { slider(ui, "blur", &mut l.look.blur, 1.0..=80.0); }
            if l.look.fx.mode != Mode::None { combo(ui, "effect on", &mut l.look.target, Target::ALL, Target::name); }
        }
    });

    let fx = &mut l.look.fx;
    section(ui, "ASCII / BLOCKS", |ui| {
        let mut mode = fx.mode;
        combo(ui, "mode", &mut mode, &Mode::ALL.map(|m| m.0), Mode::name);
        fx.mode = mode;
        if fx.mode == Mode::None { return; }
        let mut cell = fx.cell as f32;
        slider(ui, "cell px", &mut cell, 2.0..=64.0);
        fx.cell = cell.round() as u32;
        if fx.mode.text() {
            row(ui, "set", |ui| {
                let cur = CHARSETS.iter().find(|c| c.1 == fx.charset).map_or("custom", |c| c.0);
                egui::ComboBox::from_id_salt("cs").selected_text(cur).width(ui.available_width()).show_ui(ui, |ui| {
                    for (n, s) in CHARSETS { if ui.selectable_label(fx.charset == s, n).clicked() { fx.charset = s.into(); } }
                });
            });
            row(ui, "chars", |ui| ui.add(egui::TextEdit::singleline(&mut fx.charset).desired_width(ui.available_width())));
        }
        slider(ui, "contrast", &mut fx.contrast, 0.0..=3.0);
        slider(ui, "brightness", &mut fx.bright, -1.0..=1.0);
        if fx.mode == Mode::Tone { slider(ui, "gamma", &mut fx.gamma, 0.3..=3.0); }
        if fx.mode == Mode::Shape { slider(ui, "sharpness", &mut fx.sharp, 1.0..=4.0); }
        if fx.mode.text() { slider(ui, "edges", &mut fx.edges, 0.0..=1.0); }
        if matches!(fx.mode, Mode::Tone | Mode::Half | Mode::Quad | Mode::Braille) {
            combo(ui, "dithering", &mut fx.dither, &[Dither::None, Dither::Floyd, Dither::Atkinson],
                |d| match d { Dither::None => "none", Dither::Floyd => "floyd-steinberg", Dither::Atkinson => "atkinson" });
        }
        slider(ui, "noise", &mut fx.noise, 0.0..=1.0);
        check(ui, &mut fx.invert, "invert brightness");
        combo(ui, "color", &mut fx.orig_color, &[true, false], |c| if c { "original" } else { "ink" });
        if !fx.orig_color || fx.mode == Mode::Braille { color(ui, "ink", &mut fx.ink); }
        check(ui, &mut fx.paper_on, "cell background");
        if fx.paper_on { color(ui, "paper", &mut fx.paper); }
        if fx.mode == Mode::Halftone {
            combo(ui, "shape", &mut fx.circle, &[false, true], |c| if c { "circle" } else { "square" });
            slider(ui, "gap", &mut fx.gap, 0.0..=0.9);
            check(ui, &mut fx.size_lum, "size from brightness");
        }
        ui.horizontal_wrapped(|ui| { if btn(ui, "new seed") { acts.push(Act::Reseed); } if btn(ui, "copy text") { acts.push(Act::CopyText); } });
    });
}

fn anim_props(ui: &mut Ui, l: &mut Layer, a: &mut doc::DocAnim, acts: &mut Vec<Act>, playing: bool) {
    section(ui, "ANIMATION", |ui| {
        if l.look.fx.mode == Mode::None {
            ui.label(RichText::new("the particles move (characters, dots, blocks): enable an effect in ASCII / BLOCKS first").color(DIM));
            return;
        }
        ui.label(RichText::new("the image stays still, the particles move").color(DIM));
        ui.add_space(4.0);
        row(ui, "style", |ui| ui.horizontal_wrapped(|ui| {
            for (name, ..) in doc::PRESETS { if btn(ui, name) { l.set("anim", name).ok(); } }
        }));
        let m = &mut l.anim;
        // amplitudes in cells: 0.3 = a third of a character, at any cell size
        slider(ui, "drift", &mut m.jitter, 0.0..=1.0);
        slider(ui, "wave", &mut m.ripple, 0.0..=1.0);
        if m.ripple > 0.0 {
            slider(ui, "wavelength", &mut m.ripple_len, 2.0..=60.0);
            slider(ui, "direction °", &mut m.ripple_dir, 0.0..=360.0);
        }
        slider(ui, "twinkle", &mut m.twinkle, 0.0..=1.0);
        slider(ui, "flicker", &mut m.flicker, 0.0..=0.5);
        row(ui, "speed", |ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 64.0).max(40.0);
            ui.add(egui::Slider::new(&mut m.cycles, 0.1..=8.0).step_by(0.1).max_decimals(1)).on_hover_text("turns per loop: a whole number closes the loop without a jump");
        });
        ui.add_space(4.0);
        ui.label(RichText::new("document loop").color(DIM));
        slider(ui, "duration s", &mut a.duration, 0.5..=30.0);
        let mut fps = a.fps as f32;
        slider(ui, "fps", &mut fps, 6.0..=60.0);
        a.fps = fps.round() as u32;
        if btn(ui, if playing { "stop" } else { "play" }) { acts.push(Act::Play); }
    });
}

fn size_name(s: Option<[u32; 2]>, d: &Doc) -> String {
    match s {
        None => format!("document {}×{}", d.w, d.h),
        Some(v) => match doc::SIZES.iter().find(|x| x.1 == v) { Some((n, [w, h])) => format!("{n} {w}×{h}"), None => format!("{}×{}", v[0], v[1]) },
    }
}

fn export_props(ui: &mut Ui, d: &mut Doc, screen: Option<[u32; 2]>, acts: &mut Vec<Act>, exporting: bool) {
    section(ui, "EXPORT", |ui| {
        let cur = size_name(d.anim.size, d);
        let mut pick = None;
        row(ui, "resolution", |ui| egui::ComboBox::from_id_salt("size").selected_text(cur).width(ui.available_width()).show_ui(ui, |ui| {
            if ui.selectable_label(d.anim.size.is_none(), size_name(None, d)).clicked() { pick = Some(None); }
            if let Some([w, h]) = screen && ui.selectable_label(d.anim.size == screen, format!("screen {w}×{h}")).clicked() { pick = Some(screen); }
            for (n, [w, h]) in doc::SIZES { if ui.selectable_label(d.anim.size == Some([*w, *h]), format!("{n} {w}×{h}")).clicked() { pick = Some(Some([*w, *h])); } }
        }));
        if let Some(p) = pick { d.anim.size = p; }
        if let Some([w, h]) = d.anim.size && w * d.h != h * d.w {
            ui.label(RichText::new("aspect ratio differs from the document: fills the format and crops the excess edges").color(DIM));
        }
        combo(ui, "quality", &mut d.anim.quality, Quality::ALL, Quality::name);
        ui.label(RichText::new(match d.anim.quality {
            Quality::Standard => "h264 4:2:0 · small file, opens anywhere",
            Quality::High => "h264 4:4:4 near lossless · crisp characters and colors",
            Quality::Max => "lossless · for editing (with photos the files get large)",
        }).color(DIM));
        ui.horizontal_wrapped(|ui| {
            if btn(ui, "export image") { acts.push(Act::Export); }
            if ui.add_enabled(!exporting, egui::Button::new("[ export video ]")).clicked() { acts.push(Act::ExportVideo); }
            if ui.add_enabled(!exporting, egui::Button::new("[ set as wallpaper ]")).on_hover_text("video at the screen resolution (unless you pick another)").clicked() { acts.push(Act::Wallpaper); }
        });
    });
}

/// writes the loop: GIF with the `image` encoder, MP4/WebM by piping raw frames to ffmpeg
/// `wallpaper`: always 4:2:0, the only format GPUs decode in hardware (a wallpaper runs all the time)
fn anim_file(d: &Doc, path: &Path, wallpaper: bool, progress: &dyn Fn(String)) -> Result<(), String> {
    use std::io::Write;
    let n = d.anim.frames();
    let cache: Cache = Default::default(); // separate cache: the preview must not compete for the same layers
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if !matches!(ext.as_str(), "gif" | "mp4" | "webm") { // still image: no particle motion
        progress("saving image…".into());
        return doc::compose(d, &cache).save(path).map_err(|e| e.to_string());
    }
    let frame = |i: u32| { progress(format!("frame {}/{n}", i + 1)); doc::compose(&d.at(i), &cache) };
    if ext == "gif" {
        let file = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
        let speed = match d.anim.quality { Quality::Standard => 10, Quality::High => 4, Quality::Max => 1 }; // more accurate palette, slower
        let mut enc = image::codecs::gif::GifEncoder::new_with_speed(file, speed);
        enc.set_repeat(image::codecs::gif::Repeat::Infinite).map_err(|e| e.to_string())?;
        for i in 0..n {
            let delay = image::Delay::from_numer_denom_ms(1000, d.anim.fps);
            enc.encode_frame(image::Frame::from_parts(frame(i), 0, 0, delay)).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    // ascii is all hard edges: 4:2:0 subsampling smears colored characters, which is why high/max use 4:4:4
    let q = if wallpaper { Quality::Standard } else { d.anim.quality };
    let pix = if q == Quality::Standard { "yuv420p" } else { "yuv444p" };
    let codec: &[&str] = match (ext == "webm", q) {
        (true, Quality::Standard) => &["-c:v", "libvpx-vp9", "-crf", "30", "-b:v", "0"],
        (true, Quality::High) => &["-c:v", "libvpx-vp9", "-crf", "12", "-b:v", "0", "-row-mt", "1"],
        (true, Quality::Max) => &["-c:v", "libvpx-vp9", "-lossless", "1", "-row-mt", "1"],
        (false, Quality::Standard) => &["-c:v", "libx264", "-crf", if wallpaper { "14" } else { "18" }, "-preset", if wallpaper { "slow" } else { "medium" }, "-movflags", "+faststart"],
        (false, Quality::High) => &["-c:v", "libx264", "-crf", "8", "-preset", "slow", "-movflags", "+faststart"],
        (false, Quality::Max) => &["-c:v", "libx264", "-qp", "0", "-preset", "slow", "-movflags", "+faststart"],
    };
    let mut child = std::process::Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{}x{}", d.w, d.h), "-r", &d.anim.fps.to_string(), "-i", "-",
            "-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", "-pix_fmt", pix]) // yuv420p needs even sides
        .args(codec).arg(path)
        .stdin(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
        .spawn().map_err(|e| format!("ffmpeg not available: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    for i in 0..n {
        if stdin.write_all(frame(i).as_raw()).is_err() { break; } // ffmpeg exited: the error comes from wait
    }
    drop(stdin);
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(format!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut acts = vec![];
        self.screen = ctx.input(|i| { let v = i.viewport(); v.monitor_size.zip(v.native_pixels_per_point).map(|(s, p)| [(s.x * p).round() as u32, (s.y * p).round() as u32]) });
        self.poll_seg();
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() { self.open(dropped); }
        self.shortcuts(&ctx, &mut acts);

        egui::Panel::top("top").frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(10, 6)).stroke(Stroke::new(1.0, LINE))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("txen:~$").color(ACC).strong());
                ui.add_space(8.0);
                if btn(ui, "open") { acts.push(Act::Open); }
                if btn(ui, "save") { acts.push(Act::Save); }
                if btn(ui, "export") { acts.push(Act::Export); }
                if btn(ui, "undo") { acts.push(Act::Undo); }
                if btn(ui, "redo") { acts.push(Act::Redo); }
                if btn(ui, "help") { self.help ^= true; }
                ui.label(RichText::new("drop images into the window · drag on the canvas to move the layer").color(DIM));
            });
        });

        egui::Panel::bottom("bottom").frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(10, 6)).stroke(Stroke::new(1.0, LINE))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let busy = if self.job.is_some() || self.seg.is_some() || self.task.is_some() || self.loading > 0 { "⣾ " } else { "" };
                ui.label(RichText::new(format!("{busy}{}", self.msg.0)).color(if self.msg.1 { ERR } else { FG }));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{}{}×{} · {} · undo {} · redo {}", if self.playing { "▶ " } else { "" }, self.doc.w, self.doc.h, match self.doc.layers.len() { 1 => "1 layer".into(), n => format!("{n} layers") }, self.undo.len(), self.redo.len())).color(DIM));
                });
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new(":").color(ACC));
                let r = ui.add(egui::TextEdit::singleline(&mut self.cmd).frame(egui::Frame::NONE).desired_width(f32::INFINITY)
                    .hint_text(RichText::new("press : to type a command (e.g. fx shape, cell 8, blend screen) · help").color(DIM)));
                if self.focus_cmd { r.request_focus(); self.focus_cmd = false; }
                if r.has_focus() {
                    let (up, down) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
                    if up && self.hist > 0 { self.hist -= 1; self.cmd = self.history[self.hist].clone(); }
                    if down { self.hist = (self.hist + 1).min(self.history.len()); self.cmd = self.history.get(self.hist).cloned().unwrap_or_default(); }
                    if ui.input(|i| i.key_pressed(Key::Escape)) { r.surrender_focus(); }
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let line = std::mem::take(&mut self.cmd);
                    self.run(&line);
                    self.hist = self.history.len();
                }
            });
        });

        egui::Panel::left("layers").resizable(true).default_size(260.0).size_range(150.0..=480.0).show(ui, |ui| {
            ui.add_space(8.0);
            section(ui, "LAYER", |ui| {
                if self.doc.layers.is_empty() { ui.label(RichText::new("// no layers").color(DIM)); }
                else { ui.label(RichText::new("top = above · drag to reorder · right click for actions").color(DIM)); }
                ui.add_space(2.0);
                let mut rows = vec![]; // (index, rect) in display order, for the drop point
                for i in (0..self.doc.layers.len()).rev() {
                    let l = self.doc.layers[i].clone();
                    let on = i == self.active;
                    let icon = self.icon(&l);
                    // the whole row is clickable and draggable; the widgets inside it take precedence
                    let row = ui.scope_builder(egui::UiBuilder::new().sense(Sense::click_and_drag()), |ui| {
                        egui::Frame::new().fill(if on { SEL } else { PANEL }).stroke(Stroke::new(1.0, if on { ACC } else { LINE })).inner_margin(4.0).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                if l.parent.is_some() { // sublayer: indented, hooked to its layer right below
                                    let top = self.doc.layers.get(i + 1).is_none_or(|n| n.parent != l.parent);
                                    ui.label(RichText::new(if top { "┌" } else { "├" }).color(DIM));
                                }
                                ui.label(RichText::new(if on { "▶" } else { " " }).color(ACC));
                                if ui.add(egui::Button::new(if l.visible { "[x]" } else { "[ ]" }).frame(false)).on_hover_text("show / hide").clicked() { acts.push(Act::Toggle(i)); }
                                let (r, _) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), Sense::hover());
                                checker(&ui.painter_at(r), r, 6.0);
                                let s = icon.resolution_vec2() * (36.0 / icon.resolution_vec2().max_elem());
                                ui.painter().image(icon.id(), egui::Rect::from_center_size(r.center(), s), egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                    if l.visible { Color32::WHITE } else { Color32::from_gray(70) });
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.add(egui::DragValue::new(&mut self.doc.layers[i].opacity).range(0.0..=1.0).speed(0.005)
                                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                                        .custom_parser(|t| t.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0))).on_hover_text("opacity");
                                    if ui.add(egui::Button::new("[s]").frame(false)).on_hover_text("solo: show only this layer (again: show all)").clicked() { acts.push(Act::Solo(i)); }
                                    if ui.add(egui::Button::new(RichText::new("[n]").color(if l.look.negate { ACC } else { DIM })).frame(false)).on_hover_text("invert colors (negative) · ctrl+i").clicked() { acts.push(Act::Negate(i)); }
                                    ui.vertical(|ui| {
                                        match self.renaming {
                                            Some((id, focus)) if id == l.id => {
                                                let r = ui.add(egui::TextEdit::singleline(&mut self.doc.layers[i].name).desired_width(ui.available_width()));
                                                if focus { r.request_focus(); self.renaming = Some((id, false)); }
                                                if r.lost_focus() { self.renaming = None; }
                                            }
                                            _ => { ui.add(egui::Label::new(RichText::new(format!("{i:02} {}", l.name)).color(if on { ACC } else { FG }).strong()).truncate().selectable(false)); }
                                        }
                                        ui.add(egui::Label::new(RichText::new(tags(&l)).color(DIM).small()).truncate().selectable(false));
                                    });
                                });
                            });
                        });
                    }).response;
                    if row.clicked() { acts.push(Act::Select(i)); }
                    if row.double_clicked() { acts.push(Act::Rename(i)); }
                    if row.drag_started() { self.drag = Some(i); acts.push(Act::Select(i)); }
                    row.context_menu(|ui| {
                        let mut item = |ui: &mut Ui, label: &str, a: Act| if ui.button(label).clicked() { acts.push(Act::Select(i)); acts.push(a); ui.close(); };
                        item(ui, "rename          f2", Act::Rename(i));
                        item(ui, "duplicate   ctrl+d", Act::Dup);
                        item(ui, "delete         del", Act::Del);
                        item(ui, if l.visible { "hide" } else { "show" }, Act::Toggle(i));
                        item(ui, "solo", Act::Solo(i));
                        ui.separator();
                        item(ui, "move up", Act::Up);
                        item(ui, "move down", Act::Down);
                        item(ui, "center", Act::Center);
                        item(ui, "cover", Act::Cover);
                        item(ui, "negative    ctrl+i", Act::Negate(i));
                        if l.look.mask.is_some() || l.parent.is_some() {
                            ui.separator();
                            item(ui, "new sublayer", Act::Sub);
                            item(ui, "extract subject", Act::Extract);
                        }
                    });
                    rows.push((i, row.rect));
                    ui.add_space(3.0);
                }
                // drop: a line where the dragged layer will land; `Doc::link` keeps sublayers above their layer
                if let Some(from) = self.drag && let Some(p) = ui.ctx().pointer_interact_pos()
                    && let Some(&(i, r)) = rows.iter().find(|(_, r)| p.y < r.bottom()).or(rows.last()) {
                    let above = p.y < r.center().y;
                    ui.painter().hline(r.x_range(), if above { r.top() - 1.5 } else { r.bottom() + 1.5 }, Stroke::new(2.0, ACC));
                    let slot = if above { i + 1 } else { i }; // insert before this index
                    if ui.input(|i| i.pointer.any_released()) && slot != from && slot != from + 1 { acts.push(Act::Move(from, if slot > from { slot - 1 } else { slot })); }
                }
                if ui.input(|i| i.pointer.any_released()) { self.drag = None; }
                if !self.doc.layers.is_empty() {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if btn(ui, "▲") { acts.push(Act::Up); }
                        if btn(ui, "▼") { acts.push(Act::Down); }
                        if btn(ui, "duplicate") { acts.push(Act::Dup); }
                        if btn(ui, "delete") { acts.push(Act::Del); }
                    });
                }
            });
        });

        let seg_busy = self.seg.is_some();
        egui::Panel::right("props").resizable(true).default_size(380.0).size_range(270.0..=640.0).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(8.0);
                let pal = self.doc.layers.get(self.active).cloned().map(|l| self.thumb(&l).1).unwrap_or_default();
                let Doc { layers, anim, .. } = &mut self.doc;
                match layers.get_mut(self.active) {
                    Some(l) => { props(ui, l, self.active, &pal, &mut acts, seg_busy); anim_props(ui, l, anim, &mut acts, self.playing); }
                    None => { ui.label(RichText::new("// open an image to start").color(DIM)); }
                }
                if !self.doc.layers.is_empty() { export_props(ui, &mut self.doc, self.screen, &mut acts, self.task.is_some()); }
            });
        });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(16.0)).show(ui, |ui| {
            let Some(tex) = &self.tex else {
                ui.centered_and_justified(|ui| ui.label(RichText::new(
                    "┌──────────────────────────────────┐\n│  open or drop an image           │\n│  ctrl+o · :open <file> · f1      │\n└──────────────────────────────────┘").color(DIM)));
                return;
            };
            let avail = ui.available_size();
            let (w, h) = (self.doc.w.max(1) as f32, self.doc.h.max(1) as f32);
            let k = (avail.x / w).min(avail.y / h);
            let size = egui::vec2(w * k, h * k);
            let rect = egui::Rect::from_center_size(ui.max_rect().center(), size);
            let resp = ui.allocate_rect(rect, Sense::drag());
            let p = ui.painter_at(rect);
            checker(&p, rect, 12.0);
            p.image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            ui.painter().rect_stroke(rect.expand(1.0), 0.0, Stroke::new(1.0, LINE), egui::StrokeKind::Outside);
            if let Some(l) = self.doc.layers.get(self.active) { // where the active layer is
                let r = egui::Rect::from_min_size(rect.min + egui::vec2(l.x, l.y) * k, egui::vec2(l.img.width() as f32, l.img.height() as f32) * l.scale * k);
                let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
                ui.painter().with_clip_rect(rect.expand(2.0)).extend(egui::Shape::dashed_line(&pts, Stroke::new(1.0, ACC), 6.0, 4.0));
            }
            if resp.dragged() && let Some(l) = self.doc.layers.get_mut(self.active) {
                let d = resp.drag_delta() / k;
                l.x += d.x;
                l.y += d.y;
            }
        });

        if self.help {
            egui::Window::new("[ HELP ]").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(&ctx, |ui| {
                ui.label(RichText::new(HELP).color(FG));
                if btn(ui, "close") { self.help = false; }
            });
        }

        for a in acts { self.act(a); }
        let id = self.doc.layers.get(self.active).map(|l| l.id);
        self.doc.link(&self.committed); // before `commit`: sublayers follow the layer relative to the last committed state
        self.active = self.doc.layers.iter().position(|l| Some(l.id) == id).unwrap_or(self.active);
        self.clamp();
        if !ctx.input(|i| i.pointer.any_down()) { self.commit(); } // one drag or one slider = a single undo step
        self.poll_task();
        self.poll_dialog();
        self.poll_loads();
        self.poll_render();
    }
}

/// real video export of an ascii particle loop (drift, wave, twinkle):
/// `SAMPLE=photo.jpg OUT=dir cargo test --release anim_export -- --ignored`
#[cfg(test)]
#[test]
#[ignore]
fn anim_export() {
    let img = image::open(std::env::var("SAMPLE").unwrap()).unwrap().to_rgba8();
    let out = PathBuf::from(std::env::var("OUT").unwrap());
    let mut d = Doc { w: img.width(), h: img.height(), ..Default::default() };
    d.anim = doc::DocAnim { duration: 2.0, fps: 12, ..Default::default() };
    let mut bg = Layer::new(1, "bg".into(), img.clone(), &d);
    for (k, v) in [("fx", "shape"), ("cell", "10"), ("color", "ink"), ("anim", "dust"), ("ripple", "0.15")] { bg.set(k, v).unwrap(); }
    d.layers = vec![bg];
    for (ext, q, wall) in [("mp4", Quality::Standard, false), ("mp4", Quality::High, false), ("mp4", Quality::Max, false),
                           ("webm", Quality::High, false), ("gif", Quality::High, false), ("mp4", Quality::Max, true)] {
        d.anim.quality = q;
        let f = out.join(format!("loop-{}{}.{ext}", q.name(), if wall { "-wallpaper" } else { "" }));
        anim_file(&d, &f, wall, &|_| {}).unwrap();
        assert!(std::fs::metadata(&f).unwrap().len() > 10_000);
    }
}

/// a format `image` does not know goes through ImageMagick (needs `magick` installed)
#[cfg(test)]
#[test]
fn load_via_magick() {
    let f = std::env::temp_dir().join("txen-load-test.svg");
    std::fs::write(&f, r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="48"><rect width="96" height="48" fill="#ff0000"/></svg>"##).unwrap();
    let img = load(&f).unwrap();
    assert_eq!(img.width(), img.height() * 2);
    assert_eq!(img.get_pixel(img.width() / 2, img.height() / 2).0, [255, 0, 0, 255]);
    assert!(load(Path::new("/nonexistent.avif")).is_err());
}

/// the app opens a project (thread → `poll_loads`) and ctrl+s writes it back where it came from (thread → `poll_task`)
#[cfg(test)]
#[test]
fn project_open_save() {
    let wait = |app: &mut App, busy: fn(&App) -> bool| {
        for _ in 0..500 { app.poll_loads(); app.poll_task(); if !busy(app) { return; } std::thread::sleep(std::time::Duration::from_millis(10)); }
        panic!("timeout");
    };
    let f = std::env::temp_dir().join("txen-open-save-test.txen");
    let mut d = Doc { w: 4, h: 2, ..Default::default() };
    d.layers = vec![Layer::new(7, "a".into(), RgbaImage::from_pixel(4, 2, image::Rgba([200, 10, 10, 255])), &d)];
    std::fs::write(&f, d.save().unwrap()).unwrap();
    let mut app = App::new(egui::Context::default());
    app.open(vec![f.clone()]);
    wait(&mut app, |a| a.loading > 0);
    assert_eq!((app.doc.layers.len(), app.next_id, app.file.as_deref()), (1, 8, Some(f.as_path())));
    app.doc.layers[0].set("opacity", "0.5").unwrap();
    app.act(Act::Save);
    wait(&mut app, |a| a.task.is_some());
    assert_eq!(Doc::load(&std::fs::read(&f).unwrap()).unwrap().layers[0].opacity, 0.5);
    assert!(!f.with_extension("txen.tmp").exists(), "the temporary file was renamed over the project");
}
