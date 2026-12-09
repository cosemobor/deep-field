//! Monitor layout model shared by every platform.
//!
//! All rectangles are in *points* (logical units) with a **top-left origin and
//! y pointing down**. Each monitor also records its true pixel size, which is
//! what wallpapers are rendered at. Platform producers convert their native
//! coordinates into this model (see [`Layout::from_macos`] and
//! [`Layout::from_windows`]).
//!
//! On Windows a "point" is a physical pixel: the layout follows Windows' own
//! arrangement (physical `GetMonitorRECT`s, which tile edge to edge even with
//! mixed scaling), so every monitor there has `scale == 1.0`.

use serde::{Deserialize, Serialize};

/// A rectangle in points, top-left origin, y down.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

/// Stable identifier for a monitor (a display UUID on macOS).
pub type MonitorId = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    pub id: MonitorId,
    /// Position and size in points, top-left origin.
    pub rect_pt: Rect,
    /// True pixel size; wallpapers are rendered at exactly this size.
    pub px_size: (u32, u32),
    /// Backing scale factor (pixels per point).
    pub scale: f64,
    pub is_primary: bool,
}

/// A screen as reported by macOS: `NSScreen.frame` in points with a
/// **bottom-left origin at the primary screen, y pointing up**.
#[derive(Debug, Clone, PartialEq)]
pub struct MacScreen {
    pub id: MonitorId,
    pub frame: Rect,
    pub scale: f64,
    /// Panel pixel size if known (from the display mode); otherwise
    /// `frame * scale` is used.
    pub px_size: Option<(u32, u32)>,
}

/// A monitor as reported by Windows: its device path (the ID
/// `IDesktopWallpaper` uses) and its rectangle in **physical pixels** on the
/// virtual desktop (top-left origin at the primary monitor, y down; other
/// monitors may have negative coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct WinMonitor {
    pub id: MonitorId,
    pub rect_px: Rect,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Layout {
    pub monitors: Vec<Monitor>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum LayoutError {
    #[error("no usable monitors")]
    NoMonitors,
}

impl Layout {
    /// Build a layout from macOS screens. The first screen is the primary
    /// (the one whose frame origin is (0,0) in Cocoa coordinates).
    ///
    /// Flip: `top = primary_h - (y + h)`. Zero-size screens are dropped and
    /// mirrored screens (identical frames) are de-duplicated.
    pub fn from_macos(screens: &[MacScreen]) -> Result<Self, LayoutError> {
        let primary_h = screens
            .iter()
            .find(|s| s.frame.x == 0.0 && s.frame.y == 0.0)
            .or_else(|| screens.first())
            .map(|s| s.frame.h)
            .ok_or(LayoutError::NoMonitors)?;

        let mut monitors: Vec<Monitor> = Vec::new();
        for s in screens {
            if s.frame.is_empty() || s.scale <= 0.0 {
                continue;
            }
            let rect_pt = Rect::new(
                s.frame.x,
                primary_h - (s.frame.y + s.frame.h),
                s.frame.w,
                s.frame.h,
            );
            let px_size = s.px_size.unwrap_or((
                (s.frame.w * s.scale).round() as u32,
                (s.frame.h * s.scale).round() as u32,
            ));
            monitors.push(Monitor {
                id: s.id.clone(),
                rect_pt,
                px_size,
                scale: s.scale,
                is_primary: s.frame.x == 0.0 && s.frame.y == 0.0,
            });
        }
        let layout = Layout { monitors }.dedupe_mirrors();
        if layout.monitors.is_empty() {
            return Err(LayoutError::NoMonitors);
        }
        Ok(layout)
    }

    /// Build a layout from Windows monitors, in physical pixels (Windows' own
    /// arrangement). The primary monitor is the one at (0,0). Detached or
    /// zero-size monitors are dropped; duplicated (mirrored) displays, which
    /// share a rectangle, are de-duplicated.
    pub fn from_windows(monitors: &[WinMonitor]) -> Result<Self, LayoutError> {
        let mut out: Vec<Monitor> = Vec::new();
        for m in monitors {
            let r = m.rect_px;
            if r.is_empty() {
                continue;
            }
            out.push(Monitor {
                id: m.id.clone(),
                rect_pt: r,
                px_size: (r.w.round() as u32, r.h.round() as u32),
                scale: 1.0,
                is_primary: r.x == 0.0 && r.y == 0.0,
            });
        }
        // Stable order whatever order Windows enumerates in.
        out.sort_by(|a, b| a.id.cmp(&b.id));
        let layout = Layout { monitors: out }.dedupe_mirrors();
        if layout.monitors.is_empty() {
            return Err(LayoutError::NoMonitors);
        }
        Ok(layout)
    }

    /// Remove monitors whose rect duplicates an earlier one (mirroring).
    /// Keeps the one with the larger pixel size.
    pub fn dedupe_mirrors(self) -> Self {
        let mut out: Vec<Monitor> = Vec::new();
        for m in self.monitors {
            if let Some(existing) = out.iter_mut().find(|e| e.rect_pt == m.rect_pt) {
                let area = |p: (u32, u32)| u64::from(p.0) * u64::from(p.1);
                if area(m.px_size) > area(existing.px_size) {
                    *existing = m;
                }
            } else {
                out.push(m);
            }
        }
        Layout { monitors: out }
    }

    /// Bounding box of all monitors, in points.
    pub fn canvas(&self) -> Rect {
        if self.monitors.is_empty() {
            return Rect::new(0.0, 0.0, 0.0, 0.0);
        }
        let min_x = self
            .monitors
            .iter()
            .map(|m| m.rect_pt.x)
            .fold(f64::INFINITY, f64::min);
        let min_y = self
            .monitors
            .iter()
            .map(|m| m.rect_pt.y)
            .fold(f64::INFINITY, f64::min);
        let max_x = self
            .monitors
            .iter()
            .map(|m| m.rect_pt.right())
            .fold(f64::NEG_INFINITY, f64::max);
        let max_y = self
            .monitors
            .iter()
            .map(|m| m.rect_pt.bottom())
            .fold(f64::NEG_INFINITY, f64::max);
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }

    /// Monitors sorted by position `(x, y, id)`: the rank used for
    /// per-monitor picks, so identical arrangements rank identically.
    pub fn ranked(&self) -> Vec<&Monitor> {
        let mut v: Vec<&Monitor> = self.monitors.iter().collect();
        v.sort_by(|a, b| {
            a.rect_pt
                .x
                .total_cmp(&b.rect_pt.x)
                .then(a.rect_pt.y.total_cmp(&b.rect_pt.y))
                .then(a.id.cmp(&b.id))
        });
        v
    }

    /// A short fingerprint of the layout (ids, rects, pixel sizes). Changes
    /// whenever monitors are added, removed, moved or change resolution.
    pub fn fingerprint(&self) -> String {
        let mut parts: Vec<String> = self
            .ranked()
            .iter()
            .map(|m| {
                format!(
                    "{}@{},{},{},{}#{}x{}",
                    m.id,
                    m.rect_pt.x,
                    m.rect_pt.y,
                    m.rect_pt.w,
                    m.rect_pt.h,
                    m.px_size.0,
                    m.px_size.1
                )
            })
            .collect();
        parts.sort();
        parts.join("|")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac(id: &str, x: f64, y: f64, w: f64, h: f64, scale: f64) -> MacScreen {
        MacScreen {
            id: id.into(),
            frame: Rect::new(x, y, w, h),
            scale,
            px_size: None,
        }
    }

    fn get<'a>(l: &'a Layout, id: &str) -> &'a Monitor {
        l.monitors.iter().find(|m| m.id == id).unwrap()
    }

    // Case 2: ultrawide plus a 2560x1440 to the right, then to the left.
    #[test]
    fn ultrawide_with_second_screen_right_and_left() {
        let l = Layout::from_macos(&[
            mac("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            mac("qhd", 5120.0, 0.0, 2560.0, 1440.0, 1.0),
        ])
        .unwrap();
        assert_eq!(l.canvas(), Rect::new(0.0, 0.0, 7680.0, 1440.0));
        assert_eq!(
            get(&l, "qhd").rect_pt,
            Rect::new(5120.0, 0.0, 2560.0, 1440.0)
        );

        let l = Layout::from_macos(&[
            mac("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            mac("qhd", -2560.0, 0.0, 2560.0, 1440.0, 1.0),
        ])
        .unwrap();
        assert_eq!(l.canvas(), Rect::new(-2560.0, 0.0, 7680.0, 1440.0));
        assert_eq!(l.ranked()[0].id, "qhd");
    }

    // Case 3: second screen raised by 400 pt (Cocoa y = +400 means higher).
    #[test]
    fn vertical_offset_creates_gap_in_canvas() {
        let l = Layout::from_macos(&[
            mac("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            mac("qhd", 5120.0, 400.0, 2560.0, 1440.0, 1.0),
        ])
        .unwrap();
        // top = 1440 - (400 + 1440) = -400
        assert_eq!(get(&l, "qhd").rect_pt.y, -400.0);
        assert_eq!(l.canvas(), Rect::new(0.0, -400.0, 7680.0, 1840.0));
    }

    // Case 4: ultrawide primary, Retina laptop 1512x982 @2x to the left, bottoms aligned.
    #[test]
    fn retina_laptop_left_of_ultrawide() {
        let l = Layout::from_macos(&[
            mac("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            mac("mbp", -1512.0, 0.0, 1512.0, 982.0, 2.0),
        ])
        .unwrap();
        let mbp = get(&l, "mbp");
        assert_eq!(mbp.rect_pt.y, 458.0);
        assert_eq!(mbp.px_size, (3024, 1964));
        assert_eq!(l.canvas(), Rect::new(-1512.0, 0.0, 6632.0, 1440.0));
    }

    // Case 5: laptop primary, ultrawide placed so its top is level with the laptop's top.
    #[test]
    fn laptop_primary_ultrawide_secondary() {
        let l = Layout::from_macos(&[
            mac("mbp", 0.0, 0.0, 1512.0, 982.0, 2.0),
            mac("uw", 1512.0, -458.0, 5120.0, 1440.0, 1.0),
        ])
        .unwrap();
        // top = 982 - (-458 + 1440) = 0
        assert_eq!(get(&l, "uw").rect_pt.y, 0.0);
        assert!(get(&l, "mbp").is_primary);
    }

    // Case 6: ultrawide @1x next to a 4K running 1920x1080 @2x.
    #[test]
    fn mixed_scale_pixel_sizes() {
        let l = Layout::from_macos(&[
            mac("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            mac("4k", 5120.0, 0.0, 1920.0, 1080.0, 2.0),
        ])
        .unwrap();
        assert_eq!(get(&l, "uw").px_size, (5120, 1440));
        assert_eq!(get(&l, "4k").px_size, (3840, 2160));
    }

    // Explicit panel size from the display mode wins over frame * scale.
    #[test]
    fn explicit_px_size_wins() {
        let mut s = mac("mbp", 0.0, 0.0, 1512.0, 982.0, 2.0);
        s.px_size = Some((3456, 2234));
        let l = Layout::from_macos(&[s]).unwrap();
        assert_eq!(l.monitors[0].px_size, (3456, 2234));
    }

    // Case 9: portrait screen beside the ultrawide.
    #[test]
    fn portrait_screen() {
        let l = Layout::from_macos(&[
            mac("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0),
            mac("p", 5120.0, 0.0, 1440.0, 2560.0, 1.0),
        ])
        .unwrap();
        assert_eq!(
            get(&l, "p").rect_pt,
            Rect::new(5120.0, 1440.0 - 2560.0, 1440.0, 2560.0)
        );
        assert_eq!(l.canvas().h, 2560.0);
    }

    // Case 10: mirrored, zero monitors, zero-size.
    #[test]
    fn mirrors_and_degenerate_inputs() {
        let l = Layout::from_macos(&[
            mac("a", 0.0, 0.0, 1920.0, 1080.0, 1.0),
            mac("b", 0.0, 0.0, 1920.0, 1080.0, 2.0),
        ])
        .unwrap();
        assert_eq!(l.monitors.len(), 1);
        assert_eq!(l.monitors[0].id, "b", "keeps the higher-resolution mirror");

        assert_eq!(Layout::from_macos(&[]), Err(LayoutError::NoMonitors));
        assert_eq!(
            Layout::from_macos(&[mac("z", 0.0, 0.0, 0.0, 0.0, 1.0)]),
            Err(LayoutError::NoMonitors)
        );
    }

    fn win(id: &str, x: f64, y: f64, w: f64, h: f64) -> WinMonitor {
        WinMonitor {
            id: id.into(),
            rect_px: Rect::new(x, y, w, h),
        }
    }

    // Windows: the ultrawide primary with a 2560x1440 to its left (negative x).
    #[test]
    fn windows_negative_origin_is_kept() {
        let l = Layout::from_windows(&[
            win(r"\\?\DISPLAY#UW", 0.0, 0.0, 5120.0, 1440.0),
            win(r"\\?\DISPLAY#QHD", -2560.0, 0.0, 2560.0, 1440.0),
        ])
        .unwrap();
        assert_eq!(l.canvas(), Rect::new(-2560.0, 0.0, 7680.0, 1440.0));
        assert_eq!(l.ranked()[0].id, r"\\?\DISPLAY#QHD");
        let uw = get(&l, r"\\?\DISPLAY#UW");
        assert!(uw.is_primary);
        assert_eq!(uw.px_size, (5120, 1440));
        assert_eq!(uw.scale, 1.0);
    }

    // Windows at 150%: everything stays in physical pixels (no 1706.67 x 960).
    #[test]
    fn windows_scaled_monitor_stays_physical() {
        let l = Layout::from_windows(&[win("a", 0.0, 0.0, 2560.0, 1440.0)]).unwrap();
        assert_eq!(l.monitors[0].rect_pt, Rect::new(0.0, 0.0, 2560.0, 1440.0));
        assert_eq!(l.monitors[0].px_size, (2560, 1440));
    }

    // Mixed 100% + 150%: physical rects touch edge to edge, no gap or overlap.
    #[test]
    fn windows_mixed_scaling_tiles_without_gaps() {
        let l = Layout::from_windows(&[
            win("uw", 0.0, 0.0, 5120.0, 1440.0),
            win("4k", 5120.0, 0.0, 3840.0, 2160.0),
        ])
        .unwrap();
        let (uw, k) = (get(&l, "uw"), get(&l, "4k"));
        assert_eq!(uw.rect_pt.right(), k.rect_pt.x);
        assert_eq!(k.px_size, (3840, 2160));
        assert_eq!(l.canvas(), Rect::new(0.0, 0.0, 8960.0, 2160.0));
    }

    #[test]
    fn windows_portrait_mirrors_and_degenerate_inputs() {
        let l = Layout::from_windows(&[
            win("uw", 0.0, 0.0, 5120.0, 1440.0),
            win("p", 5120.0, -560.0, 1440.0, 2560.0),
        ])
        .unwrap();
        assert_eq!(get(&l, "p").px_size, (1440, 2560));
        assert_eq!(l.canvas(), Rect::new(0.0, -560.0, 6560.0, 2560.0));

        let l = Layout::from_windows(&[
            win("b", 0.0, 0.0, 1920.0, 1080.0),
            win("a", 0.0, 0.0, 1920.0, 1080.0),
            win("detached", 0.0, 0.0, 0.0, 0.0),
        ])
        .unwrap();
        assert_eq!(l.monitors.len(), 1, "mirrors collapse, detached is skipped");
        assert_eq!(l.monitors[0].id, "a", "stable: the first by ID wins");

        assert_eq!(Layout::from_windows(&[]), Err(LayoutError::NoMonitors));
        assert_eq!(
            Layout::from_windows(&[win("z", 10.0, 0.0, 0.0, 1080.0)]),
            Err(LayoutError::NoMonitors)
        );
    }

    #[test]
    fn windows_order_does_not_change_the_fingerprint() {
        let a = Layout::from_windows(&[
            win("x", 0.0, 0.0, 1920.0, 1080.0),
            win("y", 1920.0, 0.0, 1920.0, 1080.0),
        ])
        .unwrap();
        let b = Layout::from_windows(&[
            win("y", 1920.0, 0.0, 1920.0, 1080.0),
            win("x", 0.0, 0.0, 1920.0, 1080.0),
        ])
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn fingerprint_changes_with_resolution() {
        let a = Layout::from_macos(&[mac("uw", 0.0, 0.0, 5120.0, 1440.0, 1.0)]).unwrap();
        let b = Layout::from_macos(&[mac("uw", 0.0, 0.0, 3840.0, 1080.0, 1.0)]).unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.fingerprint(), a.clone().fingerprint());
    }
}
