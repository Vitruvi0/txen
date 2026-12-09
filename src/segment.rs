//! Subject selection: BiRefNet model (birefnet-general, the same one as rembg) via ONNX Runtime,
//! or by color when the background is a solid color.
use image::{imageops, GrayImage, Luma, RgbaImage};
use ort::{session::Session, value::Tensor};
use std::io::{Read, Write};
use std::path::PathBuf;

// BiRefNet instead of IS-Net: on thin structures (pylons, cables) IS-Net lost half of the subject.
// Costs a 973 MB download and ~12 s of CPU instead of 179 MB and ~1 s.
// shortcut: ~9 GB RAM peak during inference, switch to BiRefNet lite (224 MB) if it does not fit on another machine
const URL: &str = "https://github.com/danielgatis/rembg/releases/download/v0.0.0/BiRefNet-general-epoch_244.onnx";
const SIZE: usize = 1024;

fn model_path() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"));
    base.join("txen").join("birefnet-general.onnx")
}

fn ensure_model(progress: &dyn Fn(String)) -> Result<PathBuf, String> {
    let path = model_path();
    if path.exists() { return Ok(path); }
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    progress("downloading the model (one time only)…".into());
    let resp = ureq::get(URL).call().map_err(|e| format!("download: {e}"))?;
    let total: u64 = resp.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok()).unwrap_or(0);
    let mut body = resp.into_body();
    let mut reader = body.with_config().limit(1 << 30).reader();
    let part = path.with_extension("part"); // temporary file: an interrupted download does not leave a broken model
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let (mut buf, mut done) = (vec![0u8; 1 << 16], 0u64);
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("download: {e}"))?;
        if n == 0 { break; }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if total > 0 { progress(format!("downloading the model {}%", done * 100 / total)); }
    }
    std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Selection by color, for solid-color backgrounds: the background is the most frequent color on the image border.
/// Each pixel is seen as a subject/background mix and takes the minimum alpha that explains it (GIMP's Color to Alpha):
/// a background darkened by JPEG stays background, soft edges stay semi-transparent. Pixel-exact, no model.
pub fn key_mask(img: &RgbaImage) -> GrayImage {
    let (w, h) = img.dimensions();
    let mut bins = vec![(0f32, [0f32; 3]); 512]; // 8 levels per channel
    for (x, y) in (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)])) {
        let p = img.get_pixel(x, y);
        let b = &mut bins[(p[0] as usize >> 5) << 6 | (p[1] as usize >> 5) << 3 | p[2] as usize >> 5];
        b.0 += 1.0;
        for i in 0..3 { b.1[i] += p[i] as f32 / 255.0; }
    }
    let (n, sum) = bins.into_iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    let bg = sum.map(|v| v / n.max(1.0));
    GrayImage::from_fn(w, h, |x, y| {
        let p = img.get_pixel(x, y);
        let a = (0..3).map(|i| { let (v, b) = (p[i] as f32 / 255.0, bg[i]); (v - b).abs() / (if v < b { b } else { 1.0 - b }).max(0.5) }).fold(0.0, f32::max); // max(0.5): a channel already at full scale does not decide alone
        Luma([(((a - NEAR) / (FAR - NEAR)).clamp(0.0, 1.0) * 255.0).round() as u8])
    })
}
// below NEAR it is background (noise, compression), above FAR it is full subject
const NEAR: f32 = 0.2;
const FAR: f32 = 0.6;

/// subject mask (255 = subject) the same size as the image
pub fn subject_mask(img: &RgbaImage, progress: &dyn Fn(String)) -> Result<GrayImage, String> {
    let path = ensure_model(progress)?;
    progress("analyzing the image…".into());
    let e = |e: ort::Error| e.to_string();
    let env = ort::init().with_name("txen").build().map_err(e)?;
    let mut session = Session::builder(&env).map_err(e)?.commit_from_file(&path).map_err(e)?;
    let small = imageops::resize(img, SIZE as u32, SIZE as u32, imageops::FilterType::Triangle);
    let mut data = vec![0f32; 3 * SIZE * SIZE];
    for (x, y, p) in small.enumerate_pixels() {
        for c in 0..3 { data[c * SIZE * SIZE + y as usize * SIZE + x as usize] = (p[c] as f32 / 255.0 - [0.485, 0.456, 0.406][c]) / [0.229, 0.224, 0.225][c]; } // ImageNet mean and std dev (rembg)
    }
    let input = Tensor::from_array(([1usize, 3, SIZE, SIZE], data.into_boxed_slice())).map_err(e)?;
    let outputs = session.run(ort::inputs![input]).map_err(e)?;
    let (_, pred) = outputs[0].try_extract_tensor::<f32>().map_err(e)?;
    let mut m = GrayImage::new(SIZE as u32, SIZE as u32);
    for (i, p) in m.pixels_mut().enumerate() { *p = Luma([(255.0 / (1.0 + (-pred[i]).exp())).round() as u8]); } // the model outputs logits
    Ok(imageops::resize(&m, img.width(), img.height(), imageops::FilterType::Triangle))
}

/// downloads the model (the first time) and cuts out a real image (`KEY=1`: selection by color instead of the model):
/// `SAMPLE=photo.jpg OUT=mask.png cargo test --release subject -- --ignored`
#[cfg(test)]
#[test]
#[ignore]
fn subject() {
    let img = image::open(std::env::var("SAMPLE").unwrap()).unwrap().to_rgba8();
    let m = if std::env::var("KEY").is_ok() { key_mask(&img) } else { subject_mask(&img, &|s| eprintln!("{s}")).unwrap() };
    assert_eq!(m.dimensions(), img.dimensions());
    let fg = m.pixels().filter(|p| p[0] > 127).count() as f32 / m.len() as f32;
    assert!(fg > 0.01 && fg < 0.9, "implausible subject fraction: {fg}");
    m.save(std::env::var("OUT").unwrap()).unwrap();
}

#[cfg(test)]
#[test]
fn key_flat_background() {
    let mut img = RgbaImage::from_pixel(8, 8, image::Rgba([4, 1, 254, 255])); // blue background
    img.put_pixel(3, 3, image::Rgba([0, 0, 0, 255]));       // black subject
    img.put_pixel(4, 3, image::Rgba([255, 255, 255, 255])); // white subject
    img.put_pixel(5, 3, image::Rgba([16, 5, 215, 255]));    // background darkened by compression
    img.put_pixel(3, 4, image::Rgba([2, 0, 150, 255]));     // soft blue/black edge
    let m = key_mask(&img);
    assert_eq!([m.get_pixel(0, 0)[0], m.get_pixel(3, 3)[0], m.get_pixel(4, 3)[0], m.get_pixel(5, 3)[0]], [0, 255, 255, 0]);
    assert!((60..200).contains(&m.get_pixel(3, 4)[0]), "the edge stays semi-transparent");
}
