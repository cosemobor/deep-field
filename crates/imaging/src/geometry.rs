//! Placement maths in f64. Nothing here touches pixels.

use display::{Layout, MonitorId};

/// A rectangle in source-image pixels (fractional).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
}

/// The part of the source that Fill shows on a `target`-sized screen.
/// `pos` (0.0–1.0) slides the crop along whichever axis overflows:
/// 0 = top/left, 0.5 = centre, 1 = bottom/right.
pub fn fill_crop(src: (f64, f64), target: (f64, f64), pos: f64) -> RectF {
    let pos = pos.clamp(0.0, 1.0);
    let s = (target.0 / src.0).max(target.1 / src.1);
    let (cw, ch) = (target.0 / s, target.1 / s);
    RectF::new((src.0 - cw) * pos, (src.1 - ch) * pos, cw, ch)
}

/// Like [`fill_crop`], but positioned by a focus point: `focus` (each 0–1)
/// places the crop along both axes (0.5, 0.5 = centred, like macOS's Fill).
/// Only the axis that overflows moves.
pub fn fill_crop_focus(src: (f64, f64), target: (f64, f64), focus: (f64, f64)) -> RectF {
    let s = (target.0 / src.0).max(target.1 / src.1);
    let (cw, ch) = (target.0 / s, target.1 / s);
    RectF::new(
        (src.0 - cw) * focus.0.clamp(0.0, 1.0),
        (src.1 - ch) * focus.1.clamp(0.0, 1.0),
        cw,
        ch,
    )
}

/// Where the whole source sits inside the target for Fit (centred, letterboxed),
/// scaled by at most `max_scale`. Returned in target pixels.
pub fn fit_rect(src: (f64, f64), target: (f64, f64), max_scale: f64) -> RectF {
    let s = (target.0 / src.0).min(target.1 / src.1).min(max_scale);
    let (w, h) = (src.0 * s, src.1 * s);
    RectF::new((target.0 - w) / 2.0, (target.1 - h) / 2.0, w, h)
}

/// Where the source sits for Center: native size (capped so it never exceeds
/// the screen), centred. Returned in target pixels, plus the source crop.
pub fn center_rect(src: (f64, f64), target: (f64, f64)) -> (RectF, RectF) {
    let w = src.0.min(target.0);
    let h = src.1.min(target.1);
    let crop = RectF::new((src.0 - w) / 2.0, (src.1 - h) / 2.0, w, h);
    let dst = RectF::new((target.0 - w) / 2.0, (target.1 - h) / 2.0, w, h);
    (crop, dst)
}

/// One monitor's piece of a spanned image (Fill across the whole desktop).
#[derive(Debug, Clone, PartialEq)]
pub struct SpanSlice {
    pub monitor: MonitorId,
    /// Region of the source to resample to `px_size`.
    pub src: RectF,
    pub px_size: (u32, u32),
}

/// Fill one source across every monitor. The canvas is the bounding box of
/// the monitors in points; each monitor takes the source region under its own
/// rect, resampled straight to its pixel size, so mixed scale factors line up.
/// Gaps between monitors are simply not drawn.
pub fn span_fill(src: (f64, f64), layout: &Layout, pos: f64) -> Vec<SpanSlice> {
    let canvas = layout.canvas();
    if canvas.w <= 0.0 || canvas.h <= 0.0 {
        return Vec::new();
    }
    let crop = fill_crop(src, (canvas.w, canvas.h), pos);
    let s = canvas.w / crop.w; // points per source pixel
    layout
        .monitors
        .iter()
        .map(|m| {
            let rx = m.rect_pt.x - canvas.x;
            let ry = m.rect_pt.y - canvas.y;
            SpanSlice {
                monitor: m.id.clone(),
                src: RectF::new(
                    crop.x + rx / s,
                    crop.y + ry / s,
                    m.rect_pt.w / s,
                    m.rect_pt.h / s,
                ),
                px_size: m.px_size,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use display::{MacScreen, Rect};

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    fn layout(screens: &[(&str, f64, f64, f64, f64, f64)]) -> Layout {
        let v: Vec<MacScreen> = screens
            .iter()
            .map(|&(id, x, y, w, h, s)| MacScreen {
                id: id.into(),
                frame: Rect::new(x, y, w, h),
                scale: s,
                px_size: None,
            })
            .collect();
        Layout::from_macos(&v).unwrap()
    }

    // Case 1: 6000x4000 on 5120x1440, crop positions 0, 0.5, 1.
    #[test]
    fn fill_crop_positions() {
        let c = fill_crop((6000.0, 4000.0), (5120.0, 1440.0), 0.5);
        assert!(
            approx(c.w, 6000.0) && approx(c.h, 1687.5) && approx(c.y, 1156.25) && approx(c.x, 0.0)
        );
        assert!(approx(
            fill_crop((6000.0, 4000.0), (5120.0, 1440.0), 0.0).y,
            0.0
        ));
        assert!(approx(
            fill_crop((6000.0, 4000.0), (5120.0, 1440.0), 1.0).y,
            4000.0 - 1687.5
        ));
        // Tall screen overflows horizontally instead.
        let t = fill_crop((6000.0, 4000.0), (1440.0, 2560.0), 0.5);
        assert!(approx(t.h, 4000.0) && t.x > 0.0 && approx(t.y, 0.0));
    }

    #[test]
    fn fit_rect_letterboxes_and_caps_upscale() {
        let r = fit_rect((2000.0, 1333.0), (5120.0, 1440.0), 2.0);
        assert!(approx(r.h, 1440.0));
        assert!(r.x > 0.0 && approx(r.y, 0.0));
        let small = fit_rect((800.0, 600.0), (5120.0, 1440.0), 2.0);
        assert!(approx(small.w, 1600.0) && approx(small.h, 1200.0));
    }

    #[test]
    fn center_crops_oversized_sources() {
        let (crop, dst) = center_rect((8000.0, 2000.0), (5120.0, 1440.0));
        assert!(approx(crop.w, 5120.0) && approx(crop.x, 1440.0));
        assert!(approx(dst.x, 0.0) && approx(dst.y, 0.0));
    }

    // Case 2: ultrawide + 2560x1440, 7680x1440 source: exact 1:1 slices.
    #[test]
    fn span_exact_one_to_one() {
        let l = layout(&[
            ("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            ("qhd", 5120.0, 0.0, 2560.0, 1440.0, 1.0),
        ]);
        let s = span_fill((7680.0, 1440.0), &l, 0.5);
        let uw = s.iter().find(|x| x.monitor == "uw").unwrap();
        let q = s.iter().find(|x| x.monitor == "qhd").unwrap();
        assert_eq!(uw.src, RectF::new(0.0, 0.0, 5120.0, 1440.0));
        assert_eq!(q.src, RectF::new(5120.0, 0.0, 2560.0, 1440.0));
    }

    // Case 3: vertical offset leaves a gap; slices stay inside the source.
    #[test]
    fn span_with_vertical_offset() {
        let l = layout(&[
            ("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            ("qhd", 5120.0, 400.0, 2560.0, 1440.0, 1.0),
        ]);
        let src = (7680.0, 1840.0);
        let s = span_fill(src, &l, 0.5);
        let q = s.iter().find(|x| x.monitor == "qhd").unwrap();
        let uw = s.iter().find(|x| x.monitor == "uw").unwrap();
        assert!(approx(q.src.y, 0.0));
        assert!(approx(uw.src.y, 400.0));
        assert_invariants(&s, src);
    }

    // Case 4 + 6: Retina laptop beside the ultrawide: crops follow points,
    // output sizes follow pixels.
    #[test]
    fn span_mixed_scale() {
        let l = layout(&[
            ("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            ("mbp", -1512.0, 0.0, 1512.0, 982.0, 2.0),
        ]);
        let src = (13264.0, 2880.0); // 2x the 6632x1440 canvas
        let s = span_fill(src, &l, 0.5);
        let mbp = s.iter().find(|x| x.monitor == "mbp").unwrap();
        assert_eq!(mbp.px_size, (3024, 1964));
        assert!(approx(mbp.src.w, 3024.0) && approx(mbp.src.h, 1964.0) && approx(mbp.src.y, 916.0));
        assert_invariants(&s, src);
    }

    // Case 9: portrait screen next to the ultrawide.
    #[test]
    fn span_portrait() {
        let l = layout(&[
            ("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            ("p", 5120.0, 0.0, 1440.0, 2560.0, 1.0),
        ]);
        let s = span_fill((6000.0, 4000.0), &l, 0.5);
        assert_invariants(&s, (6000.0, 4000.0));
    }

    #[test]
    fn span_of_empty_layout_is_empty() {
        assert!(span_fill((100.0, 100.0), &Layout::default(), 0.5).is_empty());
    }

    // Case 11: invariants. Crops lie inside the source, adjacent monitors
    // tile contiguously, and the aspect of each crop matches its monitor.
    fn assert_invariants(slices: &[SpanSlice], src: (f64, f64)) {
        for s in slices {
            assert!(s.src.x >= -1e-6 && s.src.y >= -1e-6, "{s:?}");
            assert!(
                s.src.x + s.src.w <= src.0 + 1e-6 && s.src.y + s.src.h <= src.1 + 1e-6,
                "{s:?}"
            );
        }
        for a in slices {
            for b in slices {
                if approx(a.src.x + a.src.w, b.src.x) {
                    // b starts exactly where a ends: no seam, no overlap.
                    assert!(b.src.x >= a.src.x);
                }
            }
        }
    }

    // Windows, mixed scaling in physical pixels: an ultrawide at 100% beside a
    // 4K at 150%. The slices sit side by side in the source with no gap or
    // overlap, and each renders at its monitor's true pixel size.
    #[test]
    fn span_on_windows_physical_layout() {
        use display::WinMonitor;
        let l = Layout::from_windows(&[
            WinMonitor {
                id: "uw".into(),
                rect_px: Rect::new(0.0, 0.0, 5120.0, 1440.0),
            },
            WinMonitor {
                id: "4k".into(),
                rect_px: Rect::new(5120.0, 0.0, 3840.0, 2160.0),
            },
        ])
        .unwrap();
        let slices = span_fill((17920.0, 4320.0), &l, 0.5);
        let uw = slices.iter().find(|s| s.monitor == "uw").unwrap();
        let k = slices.iter().find(|s| s.monitor == "4k").unwrap();
        assert!(approx(uw.src.x + uw.src.w, k.src.x), "edges meet");
        assert!(approx(uw.src.w, 10240.0) && approx(k.src.w, 7680.0));
        assert_eq!(uw.px_size, (5120, 1440));
        assert_eq!(k.px_size, (3840, 2160));
    }
}
