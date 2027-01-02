//! NASA Image and Video Library (images-api.nasa.gov; no key needed).

use serde::Deserialize;
use url::Url;

use crate::SourceError;
use crate::model::{Candidate, Credit, Rights, SourceKind, clean_credit, clean_text, https};

pub const API: &str = "https://images-api.nasa.gov";
/// Search results are capped at 10,000 (page 101 at page_size 100 is a 400).
pub const MAX_RESULTS: u32 = 10_000;

pub fn page_url(nasa_id: &str) -> Url {
    let mut u = Url::parse("https://images.nasa.gov/details/").expect("valid url");
    let clean: String = nasa_id.chars().filter(|c| !c.is_control()).collect();
    if !clean.is_empty()
        && !crate::validate::is_dot_segment(&clean)
        && let Ok(mut segs) = u.path_segments_mut()
    {
        segs.pop_if_empty().push(&clean);
    }
    u
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchItem {
    pub nasa_id: String,
    pub title: String,
    pub description: Option<String>,
    pub credit: String,
    pub keywords: Vec<String>,
    /// The NASA center that published it (e.g. "JPL", "GSFC").
    pub center: Option<String>,
    /// `~orig` dimensions when the search result carries them.
    pub dims: Option<(u32, u32)>,
    pub thumb: Option<Url>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchPage {
    pub items: Vec<SearchItem>,
    pub total_hits: u64,
}

#[derive(Deserialize)]
struct SearchResponse {
    collection: Collection,
}
#[derive(Deserialize)]
struct Collection {
    #[serde(default)]
    items: Vec<RawItem>,
    #[serde(default)]
    metadata: Option<CollectionMeta>,
}
#[derive(Deserialize)]
struct CollectionMeta {
    total_hits: u64,
}
#[derive(Deserialize)]
struct RawItem {
    #[serde(default)]
    data: Vec<RawData>,
    #[serde(default)]
    links: Vec<RawLink>,
}
#[derive(Deserialize)]
struct RawData {
    nasa_id: String,
    #[serde(default)]
    title: String,
    description: Option<String>,
    photographer: Option<String>,
    secondary_creator: Option<String>,
    center: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
}
#[derive(Deserialize)]
struct RawLink {
    href: String,
    rel: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
}

/// Credit order: photographer, then secondary creator, then centre, then "NASA".
pub fn credit_of(
    photographer: Option<&str>,
    secondary: Option<&str>,
    center: Option<&str>,
) -> String {
    [photographer, secondary, center]
        .into_iter()
        .flatten()
        .map(clean_credit)
        .find(|s| !s.is_empty())
        .map(|s| {
            if center.is_some_and(|c| clean_credit(c) == s) {
                format!("NASA/{s}")
            } else {
                s
            }
        })
        .unwrap_or_else(|| "NASA".to_owned())
}

pub fn parse_search(json: &str) -> Result<SearchPage, SourceError> {
    if let Ok(err) = serde_json::from_str::<serde_json::Value>(json)
        && let Some(reason) = err.get("reason").and_then(|r| r.as_str())
    {
        return Err(SourceError::Api(reason.to_owned()));
    }
    let r: SearchResponse =
        serde_json::from_str(json).map_err(|e| SourceError::Parse(format!("search: {e}")))?;
    let items = r
        .collection
        .items
        .into_iter()
        .filter_map(|it| {
            let d = it.data.into_iter().next()?;
            if !crate::validate::valid_nasa_id(&d.nasa_id) {
                return None;
            }
            let orig = it
                .links
                .iter()
                .find(|l| l.rel.as_deref() == Some("canonical") || l.href.contains("~orig"));
            let dims = orig.and_then(|l| Some((l.width?, l.height?)));
            let thumb = it
                .links
                .iter()
                .find(|l| l.rel.as_deref() == Some("preview"))
                .and_then(|l| https(&l.href).ok())
                .filter(crate::validate::is_nasa_url);
            Some(SearchItem {
                credit: credit_of(
                    d.photographer.as_deref(),
                    d.secondary_creator.as_deref(),
                    d.center.as_deref(),
                ),
                nasa_id: d.nasa_id,
                title: clean_text(&d.title),
                keywords: d.keywords,
                center: d.center.clone(),
                description: d.description.map(|s| clean_text(&s)),
                dims,
                thumb,
            })
        })
        .collect();
    Ok(SearchPage {
        items,
        total_hits: r.collection.metadata.map_or(0, |m| m.total_hits),
    })
}

/// Albums use the same response shape as search.
pub fn parse_album(json: &str) -> Result<SearchPage, SourceError> {
    parse_search(json)
}

/// Asset sizes for one image, from `/asset/{nasa_id}`.
#[derive(Debug, Clone, PartialEq)]
pub struct Assets {
    pub urls: Vec<Url>,
}

pub fn parse_assets(json: &str) -> Result<Assets, SourceError> {
    #[derive(Deserialize)]
    struct R {
        collection: C,
    }
    #[derive(Deserialize)]
    struct C {
        items: Vec<H>,
    }
    #[derive(Deserialize)]
    struct H {
        href: String,
    }
    let r: R =
        serde_json::from_str(json).map_err(|e| SourceError::Parse(format!("assets: {e}")))?;
    let urls = r
        .collection
        .items
        .into_iter()
        .filter_map(|h| https(&h.href).ok())
        .collect();
    Ok(Assets { urls })
}

impl Assets {
    fn find(&self, suffix: &str) -> Option<&Url> {
        self.urls.iter().find(|u| {
            let p = u.path().to_ascii_lowercase();
            let stem = p.rsplit_once('.').map_or(p.as_str(), |(s, _)| s);
            stem.ends_with(suffix) && !p.ends_with(".json")
        })
    }

    /// The best file for wallpapers: `~orig`, falling back to `~large`.
    pub fn best(&self) -> Option<&Url> {
        self.find("~orig").or_else(|| self.find("~large"))
    }

    pub fn thumb(&self) -> Option<&Url> {
        self.find("~thumb").or_else(|| self.find("~small"))
    }
}

/// `/metadata/{nasa_id}` only returns a pointer to the real metadata file.
pub fn parse_metadata_pointer(json: &str) -> Result<Url, SourceError> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| SourceError::Parse(e.to_string()))?;
    let loc = v
        .get("location")
        .and_then(|l| l.as_str())
        .ok_or_else(|| SourceError::Parse("no location".into()))?;
    https(loc).map_err(|e| SourceError::Parse(e.to_string()))
}

/// Pixel dimensions from `metadata.json`, when present.
pub fn dims_from_metadata(json: &str) -> Option<(u32, u32)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let num = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_u64().or_else(|| x.as_str()?.parse().ok()))
            .map(|n| n as u32)
    };
    match (num("File:ImageWidth"), num("File:ImageHeight")) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => {
            let s = v.get("Composite:ImageSize")?.as_str()?;
            let (w, h) = s.split_once(['x', ' '])?;
            Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
        }
    }
}

/// Build a candidate once the asset URL is known.
pub fn candidate(
    nasa_id: &str,
    title: &str,
    credit: &str,
    description: Option<String>,
    dims: Option<(u32, u32)>,
    image_url: Url,
    source: SourceKind,
) -> Candidate {
    Candidate {
        id: nasa_id.to_owned(),
        credit: Credit {
            title: title.to_owned(),
            credit: credit.to_owned(),
            rights: Rights::from_credit(credit),
            source,
            source_url: page_url(nasa_id),
            date: None,
            description,
        },
        image_url,
        expected_bytes: None,
        dims,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = include_str!("../tests/fixtures/image_library/search_nebula.json");
    const ALBUM: &str = include_str!("../tests/fixtures/image_library/album_apollo.json");
    const ASSET: &str = include_str!("../tests/fixtures/image_library/asset_PIA14417.json");
    const POINTER: &str =
        include_str!("../tests/fixtures/image_library/metadata_pointer_PIA14417.json");
    const META: &str = include_str!("../tests/fixtures/image_library/metadata_PIA14417.json");
    const CAP: &str = include_str!("../tests/fixtures/image_library/search_page_101_400.json");

    #[test]
    fn parses_search_results() {
        let p = parse_search(SEARCH).unwrap();
        assert_eq!(p.items.len(), 3);
        assert!(p.total_hits > 3);
        assert_eq!(p.items[0].nasa_id, "PIA14417");
        assert!(p.items.iter().all(|i| !i.credit.is_empty()));
    }

    #[test]
    fn parses_albums() {
        let p = parse_album(ALBUM).unwrap();
        assert_eq!(p.items.len(), 3);
    }

    #[test]
    fn result_cap_is_an_api_error() {
        match parse_search(CAP) {
            Err(SourceError::Api(m)) => assert!(m.contains("Maximum number")),
            other => panic!("expected Api error, got {other:?}"),
        }
    }

    #[test]
    fn assets_upgrade_to_https_and_pick_orig() {
        let a = parse_assets(ASSET).unwrap();
        assert!(a.urls.iter().all(|u| u.scheme() == "https"));
        let best = a.best().unwrap();
        assert!(best.path().contains("~orig"), "{best}");
        assert!(a.thumb().is_some());
    }

    #[test]
    fn metadata_pointer_and_dimensions() {
        let loc = parse_metadata_pointer(POINTER).unwrap();
        assert_eq!(loc.scheme(), "https");
        assert!(loc.path().ends_with("metadata.json"));
        assert_eq!(dims_from_metadata(META), Some((2800, 1400)));
        assert_eq!(
            dims_from_metadata(r#"{"Composite:ImageSize":"9725x4862"}"#),
            Some((9725, 4862))
        );
        assert_eq!(dims_from_metadata("{}"), None);
    }

    #[test]
    fn credit_order() {
        assert_eq!(
            credit_of(Some(" Jane Doe "), Some("X"), Some("JPL")),
            "Jane Doe"
        );
        assert_eq!(
            credit_of(None, Some("ESA/Hubble"), Some("GSFC")),
            "ESA/Hubble"
        );
        assert_eq!(credit_of(None, None, Some("JPL")), "NASA/JPL");
        assert_eq!(credit_of(None, None, None), "NASA");
    }

    #[test]
    fn page_url_encodes_and_blocks_traversal() {
        assert_eq!(
            page_url("PIA14417").as_str(),
            "https://images.nasa.gov/details/PIA14417"
        );
        assert_eq!(
            page_url("Artemis II 01").as_str(),
            "https://images.nasa.gov/details/Artemis%20II%2001"
        );
        for bad in ["..", ".", "%2e%2e", ".%2E", ".\t."] {
            let u = page_url(bad);
            assert_eq!(
                u.as_str(),
                "https://images.nasa.gov/details/",
                "bad={bad:?}"
            );
        }
        let injected = page_url("../evil?x=1#frag");
        assert!(injected.path().starts_with("/details/"));
        assert!(injected.query().is_none());
        assert!(injected.fragment().is_none());
    }

    #[test]
    fn search_drops_non_nasa_thumbs_and_bad_ids() {
        let json = r#"{
            "collection": {
                "items": [
                    {
                        "data": [{"nasa_id": "PIA99999", "title": "Good"}],
                        "links": [{"rel": "preview", "href": "data:image/svg+xml,<svg/>"}]
                    },
                    {
                        "data": [{"nasa_id": "PIA99998", "title": "Local"}],
                        "links": [{"rel": "preview", "href": "thumb://localhost/secret"}]
                    },
                    {
                        "data": [{"nasa_id": "PIA99997", "title": "Evil"}],
                        "links": [{"rel": "preview", "href": "https://example.com/a.jpg"}]
                    },
                    {
                        "data": [{"nasa_id": "../escape", "title": "Bad id"}],
                        "links": [{"rel": "preview", "href": "https://images-assets.nasa.gov/x.jpg"}]
                    }
                ]
            }
        }"#;
        let page = parse_search(json).unwrap();
        assert_eq!(page.items.len(), 3);
        assert!(page.items.iter().all(|i| i.thumb.is_none()));
        assert!(page.items.iter().all(|i| i.nasa_id != "../escape"));
    }
}
