//! Reading images from disk at the size we actually need.
//!
//! On macOS this uses ImageIO, which can decode a 200 MB original straight to a
//! smaller size without holding the full-resolution pixels, applies EXIF
//! orientation, and converts any colour profile to sRGB. Elsewhere it falls
//! back to the `image` crate with explicit size limits.

use std::path::Path;

use image::RgbImage;

use crate::ImagingError;

/// Largest source we will attempt (in megapixels, after orientation).
pub const MAX_SOURCE_MEGAPIXELS: u64 = 1_000;

/// Largest decode we will produce. Three 6K screens spanned need about 60 MP,
/// so this leaves room while keeping memory to a few hundred MB.
pub const MAX_DECODED_MEGAPIXELS: u64 = 120;

/// Pixel dimensions as displayed (orientation applied).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimensions {
    pub width: u32,
    pub height: u32,
}

impl Dimensions {
    pub fn long_side(&self) -> u32 {
        self.width.max(self.height)
    }
    pub fn tuple(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// Read only the header: displayed dimensions, without decoding pixels.
pub fn probe(path: &Path) -> Result<Dimensions, ImagingError> {
    #[cfg(target_os = "macos")]
    {
        mac::probe(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        portable::probe(path)
    }
}

/// Decode to 8-bit sRGB with the long side at most `max_long_side` pixels
/// (never upscaled here; the renderer handles upscaling).
pub fn decode_scaled(path: &Path, max_long_side: u32) -> Result<RgbImage, ImagingError> {
    let dims = probe(path)?;
    if u64::from(dims.width) * u64::from(dims.height) > MAX_SOURCE_MEGAPIXELS * 1_000_000 {
        return Err(ImagingError::TooLarge(dims.width, dims.height));
    }
    let max_long_side = capped_long_side(dims, max_long_side);
    #[cfg(target_os = "macos")]
    {
        mac::decode_scaled(path, max_long_side)
    }
    #[cfg(not(target_os = "macos"))]
    {
        portable::decode_scaled(path, max_long_side)
    }
}

/// Shrink a requested long side so the decoded image stays within
/// [`MAX_DECODED_MEGAPIXELS`] (very wide or tall sources could otherwise ask
/// for gigabytes). Accounts for the 1-pixel short-side floor on extreme aspect
/// ratios.
pub fn capped_long_side(src: Dimensions, max_long_side: u32) -> u32 {
    let long = f64::from(src.long_side().max(1));
    let short = f64::from(src.width.min(src.height).max(1));
    let target = f64::from(max_long_side.min(src.long_side()).max(1));
    let cap = (MAX_DECODED_MEGAPIXELS * 1_000_000) as f64;
    let scaled_short = (short * target / long).max(1.0);
    if target * scaled_short <= cap {
        return target as u32;
    }
    let area = long * short;
    let by_area = (long * (cap / area).sqrt()).floor();
    let by_floor = cap.floor();
    (by_area.min(by_floor) as u32).max(1)
}

/// Drop the padding byte from an RGBX buffer in place so callers never hold a
/// second full-resolution RGB buffer alongside RGBX.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn compact_rgbx_in_place(buf: &mut Vec<u8>) {
    let pixels = buf.len() / 4;
    for i in 0..pixels {
        buf.copy_within(i * 4..i * 4 + 3, i * 3);
    }
    buf.truncate(pixels * 3);
    buf.shrink_to_fit();
}

/// How large to decode a source so every target can be rendered sharply:
/// the largest scale any target needs (capped at the original size), with a
/// 25% margin for resampling quality.
pub fn decode_long_side_for(src: Dimensions, targets: &[(u32, u32)]) -> u32 {
    let (w, h) = (f64::from(src.width.max(1)), f64::from(src.height.max(1)));
    let needed = targets
        .iter()
        .map(|&(tw, th)| (f64::from(tw) / w).max(f64::from(th) / h))
        .fold(0.0_f64, f64::max);
    let scale = (needed * 1.25).min(1.0);
    ((f64::from(src.long_side()) * scale).ceil() as u32).max(1)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::path::Path;

    use image::RgbImage;
    use objc2_core_foundation::{
        CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect,
        CGSize,
    };
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
        kCGColorSpaceSRGB,
    };
    use objc2_image_io::{
        CGImageSource, kCGImagePropertyOrientation, kCGImagePropertyPixelHeight,
        kCGImagePropertyPixelWidth, kCGImageSourceCreateThumbnailFromImageAlways,
        kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCache,
        kCGImageSourceThumbnailMaxPixelSize,
    };

    use super::Dimensions;
    use crate::ImagingError;

    fn source(path: &Path) -> Result<CFRetained<CGImageSource>, ImagingError> {
        let url = CFURL::from_file_path(path)
            .ok_or_else(|| ImagingError::Decode(format!("bad path {}", path.display())))?;
        // SAFETY: valid CFURL; no options.
        unsafe { CGImageSource::with_url(&url, None) }
            .ok_or_else(|| ImagingError::Decode(format!("cannot open {}", path.display())))
    }

    fn number(dict: &CFDictionary, key: &CFString) -> Option<i64> {
        // SAFETY: the properties dictionary maps CFString keys to CF objects.
        let dict: &CFDictionary<CFString, CFType> = unsafe { dict.cast_unchecked() };
        dict.get(key)?.downcast::<CFNumber>().ok()?.as_i64()
    }

    pub fn probe(path: &Path) -> Result<Dimensions, ImagingError> {
        let src = source(path)?;
        // SAFETY: index 0 exists for any decodable image; checked by None.
        let props = unsafe { src.properties_at_index(0, None) }
            .ok_or_else(|| ImagingError::Decode(format!("no image in {}", path.display())))?;
        // SAFETY: static CFString keys provided by ImageIO.
        let (w, h, orient) = unsafe {
            (
                number(&props, kCGImagePropertyPixelWidth),
                number(&props, kCGImagePropertyPixelHeight),
                number(&props, kCGImagePropertyOrientation).unwrap_or(1),
            )
        };
        let (w, h) = match (w, h) {
            (Some(w), Some(h))
                if let (Ok(w), Ok(h)) = (u32::try_from(w), u32::try_from(h))
                    && w > 0
                    && h > 0 =>
            {
                (w, h)
            }
            _ => {
                return Err(ImagingError::Decode(format!(
                    "no dimensions in {}",
                    path.display()
                )));
            }
        };
        // EXIF orientations 5–8 rotate by 90°, swapping width and height.
        Ok(if (5..=8).contains(&orient) {
            Dimensions {
                width: h,
                height: w,
            }
        } else {
            Dimensions {
                width: w,
                height: h,
            }
        })
    }

    pub fn decode_scaled(path: &Path, max_long_side: u32) -> Result<RgbImage, ImagingError> {
        let src = source(path)?;
        // SAFETY: static CFString keys; values are CF objects of the documented types.
        let opts = unsafe {
            let size = CFNumber::new_i64(i64::from(max_long_side.max(1)));
            let yes = CFBoolean::new(true);
            let no = CFBoolean::new(false);
            CFDictionary::<CFString, CFType>::from_slices(
                &[
                    kCGImageSourceCreateThumbnailFromImageAlways,
                    kCGImageSourceCreateThumbnailWithTransform,
                    kCGImageSourceThumbnailMaxPixelSize,
                    kCGImageSourceShouldCache,
                ],
                &[yes.as_ref(), yes.as_ref(), size.as_ref(), no.as_ref()],
            )
        };
        // SAFETY: valid source and options dictionary.
        let cg = unsafe { src.thumbnail_at_index(0, Some(opts.as_opaque())) }.ok_or_else(|| {
            ImagingError::Decode(format!("ImageIO could not decode {}", path.display()))
        })?;
        to_srgb_rgb8(&cg)
    }

    /// Draw a CGImage into an sRGB 8-bit RGBX bitmap (colour-managed by
    /// CoreGraphics) and drop the padding byte in place.
    fn to_srgb_rgb8(cg: &CGImage) -> Result<RgbImage, ImagingError> {
        let w = CGImage::width(Some(cg));
        let h = CGImage::height(Some(cg));
        let (Ok(w32), Ok(h32)) = (u32::try_from(w), u32::try_from(h)) else {
            return Err(ImagingError::TooLarge(
                w.min(u32::MAX as usize) as u32,
                h.min(u32::MAX as usize) as u32,
            ));
        };
        if w32 == 0 || h32 == 0 {
            return Err(ImagingError::Decode("empty image".into()));
        }
        if u64::from(w32) * u64::from(h32) > super::MAX_DECODED_MEGAPIXELS * 1_000_000 {
            return Err(ImagingError::TooLarge(w32, h32));
        }
        let len = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .ok_or(ImagingError::TooLarge(w32, h32))?;
        let mut rgbx = Vec::new();
        rgbx.try_reserve_exact(len)
            .map_err(|_| ImagingError::TooLarge(w32, h32))?;
        rgbx.resize(len, 0);
        // SAFETY: static colour space name.
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
            .ok_or_else(|| ImagingError::Decode("no sRGB colour space".into()))?;
        // SAFETY: buffer is w*h*4 bytes, row stride w*4, 8 bits per component,
        // RGBX (no alpha) layout; the context does not outlive the buffer.
        let ctx = unsafe {
            CGBitmapContextCreate(
                rgbx.as_mut_ptr().cast::<c_void>(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                CGImageAlphaInfo::NoneSkipLast.0,
            )
        }
        .ok_or_else(|| ImagingError::Decode("cannot create bitmap context".into()))?;
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
        CGContext::draw_image(Some(&ctx), rect, Some(cg));
        drop(ctx);

        super::compact_rgbx_in_place(&mut rgbx);
        RgbImage::from_raw(w32, h32, rgbx)
            .ok_or_else(|| ImagingError::Decode("buffer size mismatch".into()))
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
mod portable {
    use std::path::Path;

    use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbImage};

    use super::Dimensions;
    use crate::ImagingError;

    /// Upper bound for a single decoded buffer in the portable fallback path.
    /// Checked explicitly before `DynamicImage::from_decoder` because `image`
    /// 0.25's `into_decoder()` bypasses `Limits::max_alloc` reservation.
    pub(super) const MAX_PORTABLE_DECODE_BYTES: u64 = 1024 * 1024 * 1024;

    fn reader(path: &Path) -> Result<ImageReader<std::io::BufReader<std::fs::File>>, ImagingError> {
        let mut r = ImageReader::open(path)
            .map_err(|e| ImagingError::Decode(e.to_string()))?
            .with_guessed_format()
            .map_err(|e| ImagingError::Decode(e.to_string()))?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(40_000);
        limits.max_image_height = Some(40_000);
        limits.max_alloc = Some(MAX_PORTABLE_DECODE_BYTES);
        r.limits(limits);
        Ok(r)
    }

    pub fn probe(path: &Path) -> Result<Dimensions, ImagingError> {
        let mut dec = reader(path)?
            .into_decoder()
            .map_err(|e| ImagingError::Decode(e.to_string()))?;
        let (w, h) = dec.dimensions();
        let rotated = matches!(
            dec.orientation()
                .unwrap_or(image::metadata::Orientation::NoTransforms),
            image::metadata::Orientation::Rotate90
                | image::metadata::Orientation::Rotate270
                | image::metadata::Orientation::Rotate90FlipH
                | image::metadata::Orientation::Rotate270FlipH
        );
        Ok(if rotated {
            Dimensions {
                width: h,
                height: w,
            }
        } else {
            Dimensions {
                width: w,
                height: h,
            }
        })
    }

    pub fn decode_scaled(path: &Path, max_long_side: u32) -> Result<RgbImage, ImagingError> {
        let mut dec = reader(path)?
            .into_decoder()
            .map_err(|e| ImagingError::Decode(e.to_string()))?;
        let (w, h) = dec.dimensions();
        if dec.total_bytes() > MAX_PORTABLE_DECODE_BYTES {
            return Err(ImagingError::TooLarge(w, h));
        }
        let orientation = dec
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img =
            DynamicImage::from_decoder(dec).map_err(|e| ImagingError::Decode(e.to_string()))?;
        img.apply_orientation(orientation);
        let img = img.into_rgb8();
        let long = img.width().max(img.height());
        if long <= max_long_side {
            return Ok(img);
        }
        let scale = f64::from(max_long_side) / f64::from(long);
        let (w, h) = (
            ((f64::from(img.width()) * scale).round() as u32).max(1),
            ((f64::from(img.height()) * scale).round() as u32).max(1),
        );
        crate::render::resize_region(
            &img,
            crate::geometry::RectF::new(0.0, 0.0, f64::from(img.width()), f64::from(img.height())),
            (w, h),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_size_is_capped_for_extreme_shapes() {
        let cap = (MAX_DECODED_MEGAPIXELS * 1_000_000) as f64;
        let wide = Dimensions {
            width: 200_000,
            height: 5_000,
        };
        let long = capped_long_side(wide, u32::MAX);
        let decoded = f64::from(long) * (f64::from(long) * 5_000.0 / 200_000.0).max(1.0);
        assert!(decoded <= cap);

        // Extreme 1-pixel-tall ribbon: short side cannot shrink below 1 px.
        let ribbon = Dimensions {
            width: 1_000_000_000,
            height: 1,
        };
        let ribbon_long = capped_long_side(ribbon, u32::MAX);
        assert_eq!(ribbon_long, (MAX_DECODED_MEGAPIXELS * 1_000_000) as u32);
        assert_eq!(
            capped_long_side(ribbon, 200_000_000),
            (MAX_DECODED_MEGAPIXELS * 1_000_000) as u32
        );

        // Ordinary photos are untouched.
        let photo = Dimensions {
            width: 8256,
            height: 5504,
        };
        assert_eq!(capped_long_side(photo, 6016), 6016);
        assert_eq!(capped_long_side(photo, 99_999), 8256);
    }

    #[test]
    fn rgbx_compacts_to_rgb_in_place() {
        let mut buf = vec![1, 2, 3, 255, 4, 5, 6, 0, 7, 8, 9, 128];
        compact_rgbx_in_place(&mut buf);
        assert_eq!(buf, vec![1, 2, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn decode_size_follows_the_most_demanding_target() {
        let src = Dimensions {
            width: 20_000,
            height: 10_000,
        };
        // Fill on 5120x1440 needs scale 0.256 → ×1.25 margin = 0.32 → 6400 px long side.
        assert_eq!(decode_long_side_for(src, &[(5120, 1440)]), 6400);
        // Small sources are never upscaled at decode time.
        let small = Dimensions {
            width: 2000,
            height: 1333,
        };
        assert_eq!(decode_long_side_for(small, &[(5120, 1440)]), 2000);
    }

    #[test]
    fn probe_and_decode_a_png() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.png");
        let img = RgbImage::from_fn(400, 200, |x, _| image::Rgb([(x % 256) as u8, 40, 200]));
        img.save(&path).unwrap();
        assert_eq!(
            probe(&path).unwrap(),
            Dimensions {
                width: 400,
                height: 200
            }
        );
        let d = decode_scaled(&path, 100).unwrap();
        assert_eq!((d.width(), d.height()), (100, 50));
        let full = decode_scaled(&path, 10_000).unwrap();
        assert_eq!((full.width(), full.height()), (400, 200));
    }
}
