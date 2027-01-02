use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use url::Url;

/// Where an image came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    ImageOfTheDay,
    Catalogue,
    ImageLibrary,
    Apod,
}

/// Usage rights, as far as we can tell from the credit line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rights {
    /// Credited to NASA alone: US public domain.
    NasaPublicDomain,
    /// Credited (at least partly) to someone else: show a "3rd party" label
    /// and never use in promo material without permission.
    ThirdParty,
}

impl Rights {
    /// NASA alone (including "NASA/Photographer Name") is public domain;
    /// anything naming other organisations or people is treated as third party.
    pub fn from_credit(credit: &str) -> Rights {
        let c = credit.trim();
        let nasa_only = c.eq_ignore_ascii_case("nasa")
            || ((c.starts_with("NASA/") || c.starts_with("NASA /"))
                && !c.contains(',')
                && !c.contains(';')
                && !c.contains(" and "));
        if nasa_only {
            Rights::NasaPublicDomain
        } else {
            Rights::ThirdParty
        }
    }
}

/// The credit record stored next to every image.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Credit {
    pub title: String,
    pub credit: String,
    pub rights: Rights,
    pub source: SourceKind,
    /// The page to open from "About this image".
    pub source_url: Url,
    pub date: Option<NaiveDate>,
    pub description: Option<String>,
}

impl Credit {
    /// "Title — Credit", for menus and terminal output.
    pub fn one_line(&self) -> String {
        format!("{} — {}", self.title, self.credit)
    }
}

/// An image we could download and render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// Stable id: `iotd:<slug>`, a NASA Image Library `nasa_id`, or `apod:<date>`.
    pub id: String,
    pub credit: Credit,
    pub image_url: Url,
    /// Size announced by the source, if any (used to refuse absurd files early).
    pub expected_bytes: Option<u64>,
    /// Pixel dimensions announced by the source, if any.
    pub dims: Option<(u32, u32)>,
}

/// Collapse runs of whitespace (including newlines and tabs) and trim.
pub fn clean_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalise a credit line: collapse whitespace and drop a leading "©".
pub fn clean_credit(s: &str) -> String {
    clean_text(s.trim().trim_start_matches('©').trim_start_matches("(c)"))
}

/// Upgrade `http://` to `https://` (NASA asset links are often plain http)
/// and refuse any non-HTTP(S) scheme.
pub fn https(url: &str) -> Result<Url, url::ParseError> {
    let mut u = Url::parse(url.trim())?;
    match u.scheme() {
        "https" => Ok(u),
        "http" => {
            let _ = u.set_scheme("https");
            Ok(u)
        }
        _ => Err(url::ParseError::RelativeUrlWithoutBase),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rights_from_credit() {
        assert_eq!(Rights::from_credit("NASA"), Rights::NasaPublicDomain);
        assert_eq!(
            Rights::from_credit("NASA/Joel Kowsky"),
            Rights::NasaPublicDomain
        );
        assert_eq!(
            Rights::from_credit("NASA, ESA, CSA, STScI"),
            Rights::ThirdParty
        );
        assert_eq!(
            Rights::from_credit("Danny Milisavljevic"),
            Rights::ThirdParty
        );
    }

    #[test]
    fn credit_cleaning() {
        assert_eq!(clean_credit("\n© Jane  Doe\n"), "Jane Doe");
        assert_eq!(clean_text("a\t\tb\n c"), "a b c");
    }

    #[test]
    fn http_is_upgraded() {
        assert_eq!(
            https("http://images-assets.nasa.gov/x.jpg")
                .unwrap()
                .scheme(),
            "https"
        );
        assert_eq!(https("https://a.b/c").unwrap().as_str(), "https://a.b/c");
        assert!(https("data:image/svg+xml,<svg/>").is_err());
        assert!(https("thumb://localhost/PIA14417").is_err());
        assert!(https("file:///etc/passwd").is_err());
        assert!(https("javascript:alert(1)").is_err());
    }
}
