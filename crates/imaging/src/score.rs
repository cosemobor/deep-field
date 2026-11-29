//! How well a source image suits a target screen, and which fit to use.
//!
//! For source `w×h` on target `W×H`:
//! * `Ar = (w/h)/(W/H)`, `c = min(Ar, 1/Ar)`: the fraction of the image Fill keeps.
//! * `u_fill = max(W/w, H/h)`, `u_fit = min(W/w, H/h)`: upscale factors.
//! * `S_fill = 100·r(u_fill)·(0.35 + 0.65c)`, `S_fit = 100·r(u_fit)·(0.5 + 0.5c)`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Score {
    pub fill: f64,
    pub fit: f64,
    /// Fraction of the image kept by Fill (1.0 = perfect aspect match).
    pub c: f64,
    pub u_fill: f64,
    pub u_fit: f64,
}

impl Score {
    pub fn best(&self) -> f64 {
        self.fill.max(self.fit)
    }
}

/// Upscale penalty: 1 up to 1×, 0.4 at 2×, 0 at 4× and beyond.
pub fn upscale_factor(u: f64) -> f64 {
    if u <= 1.0 {
        1.0
    } else if u <= 2.0 {
        1.0 - 0.6 * (u - 1.0)
    } else if u <= 4.0 {
        0.4 * (4.0 - u) / 2.0
    } else {
        0.0
    }
}

pub fn score(src: (u32, u32), target: (u32, u32)) -> Score {
    let (w, h) = (f64::from(src.0.max(1)), f64::from(src.1.max(1)));
    let (tw, th) = (f64::from(target.0.max(1)), f64::from(target.1.max(1)));
    let ar = (w / h) / (tw / th);
    let c = ar.min(1.0 / ar);
    let u_fill = (tw / w).max(th / h);
    let u_fit = (tw / w).min(th / h);
    Score {
        fill: 100.0 * upscale_factor(u_fill) * (0.35 + 0.65 * c),
        fit: 100.0 * upscale_factor(u_fit) * (0.50 + 0.50 * c),
        c,
        u_fill,
        u_fit,
    }
}

/// The fit the user asked for. `Auto` picks Fill or FitBlur per screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    #[default]
    Auto,
    Fill,
    /// Show the whole image (bars where it doesn't reach).
    #[serde(rename = "fit", alias = "fit_blur")]
    FitBlur,
    Center,
}

/// A resolved fit for one render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    Fill,
    FitBlur,
    Center,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FitDecision {
    pub fit: Fit,
    /// Upscale applied to the visible image (1.0 = none).
    pub upscale: f64,
    pub warning: Option<String>,
}

/// Maximum upscale the renderer will apply.
pub const MAX_UPSCALE: f64 = 2.0;

/// Resolve the fit for a source on a target. Auto fills the screen (cropping
/// the image) whenever that needs at most a 25% enlargement, whatever the
/// aspect ratio; only images too small to crop fall back to Fit. A user choice always wins, with a warning if it would upscale
/// beyond 2×.
pub fn choose_fit(src: (u32, u32), target: (u32, u32), mode: FitMode) -> FitDecision {
    let s = score(src, target);
    let fit = match mode {
        FitMode::Auto if s.u_fill <= SOFT_FILL_LIMIT => Fit::Fill,
        FitMode::Auto | FitMode::FitBlur => Fit::FitBlur,
        FitMode::Fill => Fit::Fill,
        FitMode::Center => Fit::Center,
    };
    let wanted = match fit {
        Fit::Fill => s.u_fill,
        Fit::FitBlur => s.u_fit,
        Fit::Center => 1.0,
    };
    let upscale = wanted.min(MAX_UPSCALE);
    let warning = (wanted > MAX_UPSCALE).then(|| {
        format!("image is too small for this screen ({wanted:.1}× needed); capped at {MAX_UPSCALE}× so it will look soft")
    });
    FitDecision {
        fit,
        upscale,
        warning,
    }
}

/// The most an image may be enlarged and still count as filling a screen
/// sharply (2% tolerance for rounding).
pub const SHARP_FILL_LIMIT: f64 = 1.02;
/// Auto still fills (rather than letterboxing) up to this enlargement, for
/// images shown anyway (explicit choices, or nothing sharper available).
pub const SOFT_FILL_LIMIT: f64 = 1.25;
/// Filling must keep at least a quarter of the image (`c ≥ 0.25`): a large
/// 3:2 or square photo may fill a 32:9 ultrawide, but a portrait one won't.
pub const MIN_COVER: f64 = 0.25;

/// The standard for automatic picks: the image covers the screen edge to edge
/// with no enlargement (no softness) and keeps at least a quarter of itself
/// (no slivers of very tall or very wide images).
pub fn fills_sharply(src: (u32, u32), target: (u32, u32)) -> bool {
    let s = score(src, target);
    s.u_fill <= SHARP_FILL_LIMIT && s.c >= MIN_COVER
}

/// How well an image fills a screen, for choosing a fallback when nothing
/// meets [`fills_sharply`]: higher is better.
pub fn fill_quality(src: (u32, u32), target: (u32, u32)) -> f64 {
    score(src, target).fill
}

/// Whether an image is good enough to be picked *automatically* for a screen.
pub fn acceptable_for_auto(src: (u32, u32), target: (u32, u32)) -> bool {
    let s = score(src, target);
    s.best() >= 50.0 && s.u_fit <= MAX_UPSCALE
}

/// Whether to show the "Fits my screens" badge.
pub fn fits_badge(src: (u32, u32), target: (u32, u32)) -> bool {
    score(src, target).best() >= 70.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const UW: (u32, u32) = (5120, 1440);

    #[test]
    fn photo_3x2_small_uses_fit_blur() {
        let s = score((2000, 1333), UW);
        assert!((s.c - 0.42).abs() < 0.01);
        assert!((s.u_fill - 2.56).abs() < 0.01);
        assert!((s.u_fit - 1.08).abs() < 0.01);
        assert_eq!(
            choose_fit((2000, 1333), UW, FitMode::Auto).fit,
            Fit::FitBlur
        );
    }

    #[test]
    fn wide_panorama_uses_fill() {
        let s = score((6000, 2000), UW);
        assert!((s.c - 0.84).abs() < 0.01);
        assert!(s.u_fill < 1.0);
        assert!((s.fill - 89.8).abs() < 0.5);
        assert_eq!(choose_fit((6000, 2000), UW, FitMode::Auto).fit, Fit::Fill);
    }

    #[test]
    fn uhd_16x9_on_ultrawide_would_be_soft_so_it_fits() {
        // Filling 5120×1440 needs a 1.33× enlargement: too soft to crop.
        let s = score((3840, 2160), UW);
        assert!((s.c - 0.5).abs() < 0.01);
        assert!((s.fit - 75.0).abs() < 0.5);
        assert!(!fills_sharply((3840, 2160), UW));
        assert_eq!(
            choose_fit((3840, 2160), UW, FitMode::Auto).fit,
            Fit::FitBlur
        );
        // A 5K 16:9 image fills it sharply.
        assert!(fills_sharply((5120, 2880), UW));
        assert_eq!(choose_fit((5120, 2880), UW, FitMode::Auto).fit, Fit::Fill);
    }

    #[test]
    fn large_3x2_photo_fills_ultrawide() {
        assert_eq!(choose_fit((8192, 5464), UW, FitMode::Auto).fit, Fit::Fill);
    }

    #[test]
    fn tiny_image_is_rejected_for_automatic_picks() {
        assert!(score((800, 600), UW).u_fit > 2.0);
        assert!(!acceptable_for_auto((800, 600), UW));
        assert!(acceptable_for_auto((3840, 2160), UW));
    }

    #[test]
    fn upscale_breakpoints() {
        assert_eq!(upscale_factor(1.0), 1.0);
        assert!((upscale_factor(2.0) - 0.4).abs() < 1e-9);
        assert_eq!(upscale_factor(4.0), 0.0);
        assert_eq!(upscale_factor(9.0), 0.0);
    }

    #[test]
    fn user_override_wins_with_warning() {
        let d = choose_fit((800, 600), UW, FitMode::Fill);
        assert_eq!(d.fit, Fit::Fill);
        assert_eq!(d.upscale, MAX_UPSCALE);
        assert!(d.warning.is_some());
    }

    #[test]
    fn badge_threshold() {
        assert!(fits_badge((6000, 2000), UW));
        assert!(!fits_badge((2000, 1333), UW));
    }
}
