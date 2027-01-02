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

/// Largest text body (JSON, RSS) accepted; real responses are well under 2 MB.
pub const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Path prefix for this project's catalogue files on `raw.githubusercontent.com`.
const GITHUB_CATALOGUE_PREFIX: &str = "/cosemobor/deep-field/";

/// Hosts the app fetches from: NASA, plus this project's GitHub raw files for
/// the image list. Redirects anywhere else are refused.
pub fn is_trusted_host(url: &Url) -> bool {
    is_nasa_url(url)
        || (url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str() == Some("raw.githubusercontent.com")
            && url.path().starts_with(GITHUB_CATALOGUE_PREFIX))
}

/// `nasa.gov` or any subdomain of it.
fn is_nasa_host_name(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "nasa.gov" || host.ends_with(".nasa.gov")
}

/// An https URL on a NASA host (image files and NASA pages), without userinfo.
pub fn is_nasa_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(is_nasa_host_name)
}

/// Whether a URL path segment would be interpreted as a dot-segment (`.` or `..`,
/// including percent-encoded forms handled specially by the `url` crate).
pub(crate) fn is_dot_segment(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "." | ".." | "%2e" | "%2e%2e" | ".%2e" | "%2e."
    )
}

/// Whether `id` is a safe single-segment NASA Image Library identifier.
pub fn valid_nasa_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !is_dot_segment(id)
        && !id
            .chars()
            .any(|c| matches!(c, '/' | '\\' | '?' | '#') || c.is_control())
}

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
    if !is_nasa_url(url) {
        return Err(SourceError::Rejected(format!("not a NASA host: {url}")));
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

    #[test]
    fn only_nasa_and_github_hosts_are_trusted() {
        let ok = |s: &str| is_trusted_host(&Url::parse(s).unwrap());
        assert!(ok("https://images-assets.nasa.gov/image/a/a~orig.jpg"));
        assert!(ok("https://nasa.gov/x"));
        assert!(ok(
            "https://raw.githubusercontent.com/cosemobor/deep-field/main/catalogue/catalogue.json"
        ));
        assert!(!ok(
            "https://raw.githubusercontent.com/someone-else/repo/main/catalogue.json"
        ));
        assert!(!ok(
            "https://raw.githubusercontent.com/cosemobor/deep-field-evil/main/x.jpg"
        ));
        assert!(!ok("https://user:pass@images-assets.nasa.gov/x.jpg"));
        assert!(!ok(
            "https://user@raw.githubusercontent.com/cosemobor/deep-field/main/x"
        ));
        assert!(!ok("http://images-assets.nasa.gov/x.jpg"));
        assert!(!ok("https://evilnasa.gov/x.jpg"));
        assert!(!ok("https://nasa.gov.example.com/x.jpg"));
        assert!(!ok("https://127.0.0.1/x.jpg"));
        assert!(check_url(&Url::parse("https://example.com/photo.jpg").unwrap()).is_err());
    }

    #[test]
    fn valid_nasa_id_checks() {
        assert!(valid_nasa_id("PIA14417"));
        assert!(valid_nasa_id("Artemis II at the pad anamorphic 01282026_3"));
        assert!(valid_nasa_id("A Galactic Spectacle_4862916839_o"));
        assert!(!valid_nasa_id(""));
        assert!(!valid_nasa_id("."));
        assert!(!valid_nasa_id(".."));
        assert!(!valid_nasa_id("%2e%2e"));
        assert!(!valid_nasa_id(".%2E"));
        assert!(!valid_nasa_id("../search"));
        assert!(!valid_nasa_id("PIA14417/extra"));
        assert!(!valid_nasa_id("PIA14417\\extra"));
        assert!(!valid_nasa_id("PIA14417?q=1"));
        assert!(!valid_nasa_id("PIA14417#frag"));
        assert!(!valid_nasa_id("PIA14417\n"));
        assert!(!valid_nasa_id(&"a".repeat(201)));
    }
}
