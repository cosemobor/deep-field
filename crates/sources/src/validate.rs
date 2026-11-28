//! Checks that reject placeholders, logos and unusable files before (and
//! after) downloading. APOD currently returns NASA's logo as a valid "image",
//! so these checks are what stop it becoming someone's wallpaper.

use url::Url;

use crate::SourceError;

/// URL fragments that are never a real photo.
const URL_DENYLIST: &[&str] = &["/wp-content/themes/", "nasa-logo", "/logo", ".svg"];
/// Titles that are never a real photo.
const TITLE_DENYLIST: &[&str] = &["NASA Science"];
/// Long side below which an image is not a usable wallpaper.
pub const MIN_LONG_SIDE: u32 = 1000;
/// Refuse downloads above this size (the largest Image of the Day seen was 208 MB).
pub const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024 * 1024;

pub fn check_url(url: &Url) -> Result<(), SourceError> {
    let s = url.as_str().to_ascii_lowercase();
    if let Some(bad) = URL_DENYLIST.iter().find(|d| s.contains(*d)) {
        return Err(SourceError::Rejected(format!(
            "placeholder URL ({bad}): {url}"
        )));
    }
    if url.scheme() != "https" {
        return Err(SourceError::Rejected(format!("not https: {url}")));
    }
    Ok(())
}

pub fn check_title(title: &str) -> Result<(), SourceError> {
    if TITLE_DENYLIST
        .iter()
        .any(|t| title.trim().eq_ignore_ascii_case(t))
    {
        return Err(SourceError::Rejected(format!("placeholder title: {title}")));
    }
    Ok(())
}

pub fn check_announced_size(bytes: Option<u64>) -> Result<(), SourceError> {
    match bytes {
        Some(b) if b > MAX_DOWNLOAD_BYTES => Err(SourceError::Rejected(format!(
            "file too large ({} MB)",
            b / 1_048_576
        ))),
        _ => Ok(()),
    }
}

/// After download (or from metadata): is it big enough to be a wallpaper?
pub fn check_dimensions(width: u32, height: u32) -> Result<(), SourceError> {
    if width.max(height) < MIN_LONG_SIDE {
        return Err(SourceError::Rejected(format!(
            "too small ({width}×{height})"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_the_nasa_logo_placeholder() {
        let u = Url::parse(
            "https://science.nasa.gov/wp-content/themes/nasa-child/assets/images/nasa-logo@2x.png",
        )
        .unwrap();
        assert!(check_url(&u).is_err());
        assert!(check_title("NASA Science").is_err());
    }

    #[test]
    fn accepts_real_images() {
        let u = Url::parse("https://www.nasa.gov/wp-content/uploads/2026/11/cas-a-webb-miri.png")
            .unwrap();
        assert!(check_url(&u).is_ok());
        assert!(check_title("Cassiopeia A").is_ok());
        assert!(check_dimensions(8256, 5504).is_ok());
    }

    #[test]
    fn rejects_small_huge_and_insecure() {
        assert!(check_dimensions(800, 600).is_err());
        assert!(check_announced_size(Some(2 * MAX_DOWNLOAD_BYTES)).is_err());
        assert!(check_announced_size(Some(208 * 1_048_576)).is_ok());
        assert!(check_url(&Url::parse("http://a.b/c.jpg").unwrap()).is_err());
    }
}
