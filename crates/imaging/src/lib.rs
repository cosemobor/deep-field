//! Scoring, placement, decoding and rendering of wallpapers.

pub mod decode;
pub mod geometry;
pub mod render;
pub mod score;

pub use decode::{Dimensions, decode_long_side_for, decode_scaled, probe};
/// The decoded image type every function here takes and returns.
pub use image::RgbImage;
pub use render::{encode_jpeg, encode_png, render, resize_region};
pub use score::{
    Fit, FitDecision, FitMode, MIN_COVER, SHARP_FILL_LIMIT, SOFT_FILL_LIMIT, Score,
    acceptable_for_auto, choose_fit, fill_quality, fills_sharply, fits_badge, score,
};

#[derive(Debug, thiserror::Error)]
pub enum ImagingError {
    #[error("could not decode image: {0}")]
    Decode(String),
    #[error("image is too large to process ({0}×{1})")]
    TooLarge(u32, u32),
    #[error("image or target has zero size")]
    EmptyImage,
    #[error("resize failed: {0}")]
    Resize(String),
    #[error("PNG encoding failed: {0}")]
    Encode(String),
}
