//! Network side: turning sources into downloaded, validated images.

use std::path::PathBuf;

use anyhow::{Result, anyhow};
use sources::catalogue::{CATALOGUE_URL, Catalogue, SIGNATURE_URL};
use sources::{
    Candidate, Credit, Http, SourceError, SourceKind, apod, image_library, iotd, validate,
};
use store::Store;
use url::Url;

/// An image on disk, ready to set.
#[derive(Debug, Clone, PartialEq)]
pub struct Ready {
    pub id: String,
    pub credit: Credit,
    pub path: PathBuf,
    pub dims: (u32, u32),
}

pub async fn iotd_candidates(http: &Http) -> Result<Vec<Candidate>, SourceError> {
    let xml = http
        .get_text(&Url::parse(iotd::FEED_URL).expect("valid"))
        .await?;
    Ok(iotd::candidates(&iotd::parse_feed(&xml)?))
}

pub async fn apod_candidate(http: &Http, key: Option<&str>) -> Result<Candidate, SourceError> {
    let url = Url::parse_with_params(apod::API, [("api_key", key.unwrap_or(apod::DEMO_KEY))])
        .expect("valid");
    let json = http.get_text(&url).await?;
    apod::parse(&json)?
        .first()
        .ok_or_else(|| SourceError::Parse("empty APOD response".into()))?
        .to_candidate()
}

/// A NASA Image Library image. Title and credit are looked up when not given.
pub async fn library_candidate(
    http: &Http,
    nasa_id: &str,
    known: Option<(&str, &str)>,
    dims: Option<(u32, u32)>,
    kind: SourceKind,
) -> Result<Candidate, SourceError> {
    if !validate::valid_nasa_id(nasa_id) {
        return Err(SourceError::Rejected("invalid NASA image id".into()));
    }
    let mut asset_url = Url::parse(image_library::API).expect("valid");
    asset_url
        .path_segments_mut()
        .expect("valid")
        .push("asset")
        .push(nasa_id);
    let assets = image_library::parse_assets(&http.get_text(&asset_url).await?)?;
    let image_url = assets
        .best()
        .cloned()
        .ok_or_else(|| SourceError::Rejected(format!("{nasa_id} has no full-size image")))?;
    validate::check_url(&image_url)?;
    let (title, credit) = match known {
        Some((t, c)) => (t.to_owned(), c.to_owned()),
        None => {
            let url = Url::parse_with_params(
                &format!("{}/search", image_library::API),
                [("nasa_id", nasa_id)],
            )
            .expect("valid");
            let page = image_library::parse_search(&http.get_text(&url).await?)?;
            let item = page.items.into_iter().find(|i| i.nasa_id == nasa_id);
            (
                item.as_ref()
                    .map_or_else(|| nasa_id.to_owned(), |i| i.title.clone()),
                item.map_or_else(|| "NASA".to_owned(), |i| i.credit),
            )
        }
    };
    Ok(image_library::candidate(
        nasa_id, &title, &credit, None, dims, image_url, kind,
    ))
}

/// How often to look for a new catalogue.
const CATALOGUE_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

/// The catalogue: fresh from GitHub, else the last cached copy, else built in.
pub async fn load_catalogue(http: &Http, store: &Store) -> Catalogue {
    let path = store.catalogue_path();
    // Check for a new catalogue at most every few hours; otherwise every
    // Next press would wait on the network.
    let marker = path.with_extension("checked");
    let fresh = std::fs::metadata(&marker)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < CATALOGUE_CHECK_EVERY);
    if fresh {
        return cached_catalogue(store);
    }
    let _ = std::fs::write(&marker, b"");
    match fetch_signed_catalogue(http).await {
        Some((text, cat)) => {
            let cached = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| Catalogue::parse(&t).ok());
            let (chosen, should_save) = adopt_catalogue(cat, cached);
            if should_save {
                let _ = store::write_atomic(&path, text.as_bytes());
            } else {
                tracing::warn!(
                    "ignoring older downloaded catalogue (floor is v{})",
                    chosen.version
                );
            }
            with_picks(chosen, store)
        }
        None => cached_catalogue(store),
    }
}

/// Category id for the images the user added from search.
pub const PICKS: &str = "mine";

/// Add the user's own picks as the first category (when there are any).
fn with_picks(mut cat: Catalogue, store: &Store) -> Catalogue {
    let items = store.picks();
    if !items.is_empty() {
        cat.categories.insert(
            0,
            sources::catalogue::Category {
                id: PICKS.into(),
                name: "My picks".into(),
                items,
            },
        );
    }
    cat
}

/// Fetch the live catalogue and its signature; only a signed, valid one counts.
async fn fetch_signed_catalogue(http: &Http) -> Option<(String, Catalogue)> {
    let text = http.get_text(&Url::parse(CATALOGUE_URL).ok()?).await.ok()?;
    let sig = http.get_text(&Url::parse(SIGNATURE_URL).ok()?).await.ok()?;
    if let Err(e) = sources::catalogue::verify_signature(&text, &sig) {
        tracing::warn!("ignoring the downloaded catalogue: {e}");
        return None;
    }
    let cat = Catalogue::parse(&text).ok()?;
    Some((text, cat))
}

/// The cached or built-in catalogue, without touching the network.
pub fn cached_catalogue(store: &Store) -> Catalogue {
    let cat = std::fs::read_to_string(store.catalogue_path())
        .ok()
        .and_then(|t| Catalogue::parse(&t).ok())
        .map(newest)
        .unwrap_or_else(|| {
            tracing::info!("using the built-in catalogue");
            Catalogue::embedded()
        });
    with_picks(cat, store)
}

/// Decide whether a freshly downloaded (and signature-verified) catalogue
/// should replace the cached copy on disk. Never rolls back below either the
/// built-in version or an already-cached newer version.
fn adopt_catalogue(downloaded: Catalogue, cached: Option<Catalogue>) -> (Catalogue, bool) {
    let floor = cached.as_ref().map_or(Catalogue::embedded().version, |c| {
        c.version.max(Catalogue::embedded().version)
    });
    if downloaded.version >= floor {
        (downloaded, true)
    } else {
        let fallback = cached.map(newest).unwrap_or_else(Catalogue::embedded);
        (fallback, false)
    }
}

/// A downloaded catalogue counts only if it is at least as new as the one
/// built into this version of the app (a new build can be ahead of GitHub).
fn newest(downloaded: Catalogue) -> Catalogue {
    let built_in = Catalogue::embedded();
    if built_in.version > downloaded.version {
        built_in
    } else {
        downloaded
    }
}

/// Download (or reuse) a candidate's original and check it is a usable image.
pub async fn download(http: &Http, store: &Store, c: &Candidate) -> Result<Ready> {
    // Every image URL is checked here, including ones read back from disk.
    validate::check_url(&c.image_url)?;
    let path = store.original_path(&c.id, c.image_url.path());
    let _ = store.save_image_url(&c.id, c.image_url.as_str());
    if !path.exists() {
        tracing::info!("downloading {}", c.image_url);
        http.download(&c.image_url, &path, validate::MAX_DOWNLOAD_BYTES)
            .await?;
    }
    let dims = match imaging::probe(&path) {
        Ok(d) => d,
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            return Err(anyhow!(e));
        }
    };
    if let Err(e) = validate::check_dimensions(dims.width, dims.height) {
        let _ = std::fs::remove_file(&path);
        return Err(anyhow!(e));
    }
    if u64::from(dims.width) * u64::from(dims.height)
        > imaging::decode::MAX_SOURCE_MEGAPIXELS * 1_000_000
    {
        let _ = std::fs::remove_file(&path);
        return Err(anyhow!(imaging::ImagingError::TooLarge(
            dims.width,
            dims.height
        )));
    }
    Ok(Ready {
        id: c.id.clone(),
        credit: c.credit.clone(),
        path,
        dims: dims.tuple(),
    })
}

#[cfg(test)]
mod catalogue_tests {
    use super::*;

    #[test]
    fn an_older_downloaded_catalogue_loses_to_the_built_in_one() {
        let built_in = Catalogue::embedded();
        let mut old = built_in.clone();
        old.version -= 1;
        old.categories.truncate(1);
        assert_eq!(newest(old).categories.len(), built_in.categories.len());
        let mut new = built_in.clone();
        new.version += 1;
        new.categories.truncate(1);
        assert_eq!(newest(new).categories.len(), 1);
    }

    #[test]
    fn catalogue_never_rolls_back_below_cached_or_embedded() {
        let built_in = Catalogue::embedded();
        let mut older_than_embedded = built_in.clone();
        older_than_embedded.version = built_in.version.saturating_sub(1);
        let (chosen, save) = adopt_catalogue(older_than_embedded, None);
        assert_eq!(chosen.version, built_in.version);
        assert!(!save);

        let mut cached = built_in.clone();
        cached.version = built_in.version + 3;
        let mut replay = built_in.clone();
        replay.version = built_in.version + 2;
        let (chosen, save) = adopt_catalogue(replay, Some(cached.clone()));
        assert_eq!(chosen.version, cached.version);
        assert!(!save);

        let mut newer = built_in.clone();
        newer.version = cached.version + 1;
        let (chosen, save) = adopt_catalogue(newer.clone(), Some(cached));
        assert_eq!(chosen.version, newer.version);
        assert!(save);
    }

    #[tokio::test]
    async fn library_candidate_rejects_traversal_and_query_ids() {
        let http = Http::new().unwrap();
        for bad in ["../search", "PIA1?q=1", "PIA1#frag", "..", "%2e%2e", ""] {
            assert!(matches!(
                library_candidate(&http, bad, None, None, SourceKind::ImageLibrary).await,
                Err(SourceError::Rejected(_))
            ));
        }
    }
}
