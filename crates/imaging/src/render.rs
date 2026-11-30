//! Turning a decoded source into a wallpaper at an exact pixel size.
//!
//! * **Fill**: crop and resample straight to the target.
//! * **FitBlur**: the whole image, centred, over a blurred and darkened copy of
//!   itself. The background is built from a 1/8-size copy (fast), kept in f32,
//!   upscaled in f32 and quantised once with a seeded dither so dark space
//!   gradients don't band. Output is deterministic for a given seed.
//! * **Center**: native size (cropped if larger than the screen) over the same
//!   blurred background.

use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image};
use image::RgbImage;

use crate::ImagingError;
use crate::geometry::{RectF, center_rect, fill_crop, fit_rect};
use crate::score::{Fit, MAX_UPSCALE};

/// Background darkening factor for FitBlur and Center.
pub const BACKGROUND_BRIGHTNESS: f32 = 0.55;

/// Render `src` for a `target`-sized screen.
pub fn render(
    src: &RgbImage,
    target: (u32, u32),
    fit: Fit,
    crop_pos: f64,
    seed: u64,
) -> Result<RgbImage, ImagingError> {
    if target.0 == 0 || target.1 == 0 || src.width() == 0 || src.height() == 0 {
        return Err(ImagingError::EmptyImage);
    }
    let s = (f64::from(src.width()), f64::from(src.height()));
    let t = (f64::from(target.0), f64::from(target.1));
    match fit {
        Fit::Fill => resize_region(src, fill_crop(s, t, crop_pos), target),
        Fit::FitBlur => {
            let dst = fit_rect(s, t, MAX_UPSCALE);
            composite_over_blur(src, RectF::new(0.0, 0.0, s.0, s.1), dst, target, seed)
        }
        Fit::Center => {
            let (crop, dst) = center_rect(s, t);
            composite_over_blur(src, crop, dst, target, seed)
        }
    }
}

/// Resample `region` of `src` to exactly `size` (Lanczos3 when shrinking,
/// Catmull-Rom when enlarging).
pub fn resize_region(
    src: &RgbImage,
    region: RectF,
    size: (u32, u32),
) -> Result<RgbImage, ImagingError> {
    let enlarging = f64::from(size.0) > region.w || f64::from(size.1) > region.h;
    let filter = if enlarging {
        FilterType::CatmullRom
    } else {
        FilterType::Lanczos3
    };
    let mut dst = Image::new(size.0, size.1, PixelType::U8x3);
    let opts = ResizeOptions::new()
        .crop(region.x, region.y, region.w, region.h)
        .resize_alg(ResizeAlg::Convolution(filter));
    Resizer::new()
        .resize(src, &mut dst, &opts)
        .map_err(|e| ImagingError::Resize(e.to_string()))?;
    RgbImage::from_raw(size.0, size.1, dst.into_vec()).ok_or(ImagingError::EmptyImage)
}

/// Place `crop` of `src` into `dst` (target pixels) over a blurred, darkened
/// cover-crop of the same source.
fn composite_over_blur(
    src: &RgbImage,
    crop: RectF,
    dst: RectF,
    target: (u32, u32),
    seed: u64,
) -> Result<RgbImage, ImagingError> {
    let mut canvas = blurred_background(src, target)?;

    // Foreground, rounded to whole pixels for placement.
    let fx = dst.x.round().max(0.0) as u32;
    let fy = dst.y.round().max(0.0) as u32;
    let fw = (dst.w.round() as u32).clamp(1, target.0 - fx.min(target.0 - 1));
    let fh = (dst.h.round() as u32).clamp(1, target.1 - fy.min(target.1 - 1));
    let fg = resize_region(src, crop, (fw, fh))?;
    let tw = target.0 as usize;
    for (y, row) in fg.rows().enumerate() {
        let base = ((fy as usize + y) * tw + fx as usize) * 3;
        for (x, px) in row.enumerate() {
            let i = base + x * 3;
            canvas[i] = f32::from(px[0]);
            canvas[i + 1] = f32::from(px[1]);
            canvas[i + 2] = f32::from(px[2]);
        }
    }
    Ok(quantize_dithered(&canvas, target, seed))
}

/// A blurred, darkened cover-crop of `src`, as f32 RGB in 0–255 at `target` size.
fn blurred_background(src: &RgbImage, target: (u32, u32)) -> Result<Vec<f32>, ImagingError> {
    let small = ((target.0 / 8).max(8), (target.1 / 8).max(8));
    let s = (f64::from(src.width()), f64::from(src.height()));
    let tiny = resize_region(
        src,
        fill_crop(s, (f64::from(small.0), f64::from(small.1)), 0.5),
        small,
    )?;
    let mut buf: Vec<f32> = tiny
        .as_raw()
        .iter()
        .map(|&v| f32::from(v) * BACKGROUND_BRIGHTNESS)
        .collect();
    let sigma = (0.03 * f64::from(target.1) / 8.0).max(1.0);
    box_blur3(&mut buf, small.0 as usize, small.1 as usize, sigma);
    Ok(upscale_bilinear(&buf, small, target))
}

/// Three box-blur passes (horizontal then vertical), approximating a Gaussian.
fn box_blur3(buf: &mut [f32], w: usize, h: usize, sigma: f64) {
    // Box width for n=3 passes: sqrt(12σ²/n + 1).
    let width = (12.0 * sigma * sigma / 3.0 + 1.0).sqrt();
    let r = ((width - 1.0) / 2.0).round().max(1.0) as usize;
    let mut tmp = vec![0.0f32; buf.len()];
    for _ in 0..3 {
        blur_pass(buf, &mut tmp, w, h, r, true);
        blur_pass(&tmp, buf, w, h, r, false);
    }
}

fn blur_pass(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, horizontal: bool) {
    let (lines, len) = if horizontal { (h, w) } else { (w, h) };
    let idx = |line: usize, i: usize| {
        if horizontal {
            (line * w + i) * 3
        } else {
            (i * w + line) * 3
        }
    };
    let norm = 1.0 / (2 * r + 1) as f32;
    for line in 0..lines {
        for c in 0..3 {
            // Running sum with edge clamping.
            let at = |i: isize| src[idx(line, i.clamp(0, len as isize - 1) as usize) + c];
            let mut sum: f32 = (-(r as isize)..=r as isize).map(at).sum();
            for i in 0..len {
                dst[idx(line, i) + c] = sum * norm;
                sum += at(i as isize + r as isize + 1) - at(i as isize - r as isize);
            }
        }
    }
}

fn upscale_bilinear(src: &[f32], from: (u32, u32), to: (u32, u32)) -> Vec<f32> {
    let (sw, sh) = (from.0 as usize, from.1 as usize);
    let (tw, th) = (to.0 as usize, to.1 as usize);
    let mut out = vec![0.0f32; tw * th * 3];
    let sx = sw as f32 / tw as f32;
    let sy = sh as f32 / th as f32;
    for y in 0..th {
        let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f32;
        for x in 0..tw {
            let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f32;
            for c in 0..3 {
                let p = |xx: usize, yy: usize| src[(yy * sw + xx) * 3 + c];
                let top = p(x0, y0) * (1.0 - wx) + p(x1, y0) * wx;
                let bot = p(x0, y1) * (1.0 - wx) + p(x1, y1) * wx;
                out[(y * tw + x) * 3 + c] = top * (1.0 - wy) + bot * wy;
            }
        }
    }
    out
}

/// Quantise f32 (0–255) to u8 with triangular ±1 LSB dither from a seeded
/// generator, so output is identical for identical inputs and seeds.
pub fn quantize_dithered(buf: &[f32], size: (u32, u32), seed: u64) -> RgbImage {
    let mut rng = SplitMix64(seed ^ 0x9E37_79B9_7F4A_7C15);
    let data: Vec<u8> = buf
        .iter()
        .map(|&v| {
            let noise = rng.unit() + rng.unit() - 1.0; // triangular in (-1, 1)
            (v + noise).round().clamp(0.0, 255.0) as u8
        })
        .collect();
    RgbImage::from_raw(size.0, size.1, data).expect("buffer matches size")
}

/// Small, fast, portable PRNG; also used as the dither source.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Encode as an 8-bit PNG (fast compression, adaptive filtering).
pub fn encode_png(img: &RgbImage) -> Result<Vec<u8>, ImagingError> {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilter::Adaptive)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| ImagingError::Encode(e.to_string()))?;
    Ok(out)
}

/// Encode as JPEG (for small thumbnails).
pub fn encode_jpeg(img: &RgbImage, quality: u8) -> Result<Vec<u8>, ImagingError> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| ImagingError::Encode(e.to_string()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, 128])
        })
    }

    #[test]
    fn every_fit_renders_exactly_the_target_size() {
        let src = gradient(600, 400);
        for fit in [Fit::Fill, Fit::FitBlur, Fit::Center] {
            let out = render(&src, (512, 144), fit, 0.5, 1).unwrap();
            assert_eq!((out.width(), out.height()), (512, 144), "{fit:?}");
        }
    }

    #[test]
    fn rendering_is_deterministic() {
        let src = gradient(300, 200);
        let a = render(&src, (640, 180), Fit::FitBlur, 0.5, 42).unwrap();
        let b = render(&src, (640, 180), Fit::FitBlur, 0.5, 42).unwrap();
        assert_eq!(a.as_raw(), b.as_raw());
    }

    #[test]
    fn fit_blur_keeps_the_foreground_and_darkens_the_sides() {
        // A uniform bright source: the centre stays bright, the blurred
        // background at the edges is darkened.
        let src = RgbImage::from_pixel(200, 200, image::Rgb([200, 200, 200]));
        let out = render(&src, (800, 200), Fit::FitBlur, 0.5, 7).unwrap();
        let centre = out.get_pixel(400, 100)[0];
        let edge = out.get_pixel(5, 100)[0];
        assert!(centre >= 198, "centre {centre}");
        assert!(
            (105..=115).contains(&edge),
            "edge {edge} should be about 200*0.55"
        );
    }

    // Case 13: dithering prevents wide flat bands on a slow dark gradient.
    #[test]
    fn dither_breaks_up_bands_on_dark_gradients() {
        let (w, h) = (2000u32, 4u32);
        // 0 → 8 over 2000 px: without dither each level would be a ~250 px band.
        let buf: Vec<f32> = (0..h)
            .flat_map(|_| {
                (0..w).flat_map(|x| {
                    let v = x as f32 * 8.0 / w as f32;
                    [v, v, v]
                })
            })
            .collect();
        let out = quantize_dithered(&buf, (w, h), 3);
        let row: Vec<u8> = (0..w).map(|x| out.get_pixel(x, 1)[0]).collect();
        let longest_run = row.chunk_by(|a, b| a == b).map(<[u8]>::len).max().unwrap();
        assert!(longest_run < 40, "longest flat run {longest_run}");
        assert_eq!(out.as_raw(), quantize_dithered(&buf, (w, h), 3).as_raw());
    }

    #[test]
    fn png_round_trip() {
        let img = gradient(64, 32);
        let bytes = encode_png(&img).unwrap();
        let back = image::load_from_memory(&bytes).unwrap().into_rgb8();
        assert_eq!(back.as_raw(), img.as_raw());
    }
}
