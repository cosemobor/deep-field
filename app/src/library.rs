//! The Library window: search the NASA Image Library or browse the curated
//! collection, see what fills your screens sharply, and set any image.
//!
//! Network commands are async (off the main thread). Screen sizes come from
//! the synchronous `library_screens` (main thread, where AppKit is allowed)
//! and are passed back in, so fit badges use the same rule as the engine.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;

use serde::Serialize;
use sources::image_library::{self, API, MAX_RESULTS};
use sources::{Http, Rights, SourceError};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::Semaphore;
use url::Url;

use crate::{AppState, Cmd};

const LABEL: &str = "library";
const PAGE_SIZE: u32 = 60;
/// Most images whose size isn't in the search result are looked up at once.
const MAX_DIMS_BATCH: usize = 24;

/// Shared by the window's commands; lives for the app's lifetime (small).
pub struct LibraryState {
    http: Http,
    /// nasa_id -> pixel size (None: unknown even after looking it up).
    dims: Mutex<HashMap<String, Option<(u32, u32)>>>,
    lookups: Semaphore,
}

impl LibraryState {
    pub fn new() -> Result<Self, SourceError> {
        Ok(Self {
            http: Http::new()?,
            dims: Mutex::new(HashMap::new()),
            lookups: Semaphore::new(3),
        })
    }
}

/// Show the Library window, creating it if needed.
pub fn open(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    match WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("library.html".into()))
        .title("NASA Wallpapers — Library")
        .inner_size(1120.0, 760.0)
        .min_inner_size(760.0, 520.0)
        .center()
        .focused(true)
        .build()
    {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => tracing::error!("cannot open the Library: {e}"),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Card {
    id: String,
    title: String,
    credit: String,
    third_party: bool,
    description: Option<String>,
    dims: Option<(u32, u32)>,
    /// Fills every screen without enlarging (None: size unknown yet).
    fits: Option<bool>,
    /// Panorama-shaped (suits ultrawide screens).
    wide: bool,
    thumb: Option<String>,
    page: String,
}

#[derive(Debug, Serialize)]
pub struct Results {
    cards: Vec<Card>,
    total: u64,
    has_more: bool,
    /// The Library returns at most 10,000 results: refine the search.
    capped: bool,
}

#[derive(Debug, Serialize)]
pub struct ScreenInfo {
    id: String,
    label: String,
    width: u32,
    height: u32,
}

fn fits(dims: Option<(u32, u32)>, screens: &[(u32, u32)]) -> Option<bool> {
    let d = dims?;
    if screens.is_empty() {
        return None;
    }
    Some(screens.iter().all(|s| imaging::fills_sharply(d, *s)))
}

fn card(
    id: String,
    title: String,
    credit: String,
    description: Option<String>,
    dims: Option<(u32, u32)>,
    thumb: Option<String>,
    screens: &[(u32, u32)],
) -> Card {
    Card {
        third_party: Rights::from_credit(&credit) != Rights::NasaPublicDomain,
        fits: fits(dims, screens),
        wide: dims.is_some_and(|(w, h)| h > 0 && f64::from(w) / f64::from(h) >= 2.3),
        page: image_library::page_url(&id).to_string(),
        id,
        title,
        credit,
        description,
        dims,
        thumb,
    }
}

/// `https://images-assets.nasa.gov/image/{id}/{id}~thumb.jpg`, escaped.
fn thumb_url(id: &str) -> Option<String> {
    let mut u = Url::parse("https://images-assets.nasa.gov/").ok()?;
    u.path_segments_mut()
        .ok()?
        .push("image")
        .push(id)
        .push(&format!("{id}~thumb.jpg"));
    Some(u.to_string())
}

/// The screens, largest first is not needed: in position order.
#[tauri::command]
pub fn library_screens() -> Vec<ScreenInfo> {
    let Ok(layout) = wallpaper::platform_setter().and_then(|w| w.layout()) else {
        return Vec::new();
    };
    layout
        .ranked()
        .into_iter()
        .enumerate()
        .map(|(i, m)| ScreenInfo {
            id: m.id.clone(),
            label: if m.is_primary {
                "Main screen".into()
            } else {
                format!("Screen {}", i + 1)
            },
            width: m.px_size.0,
            height: m.px_size.1,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct CategoryInfo {
    id: String,
    name: String,
    count: usize,
}

#[tauri::command]
pub fn library_categories(app: AppHandle) -> Vec<CategoryInfo> {
    let state = app.state::<AppState>();
    engine::fetch::cached_catalogue(&state.store)
        .categories
        .iter()
        .map(|c| CategoryInfo {
            id: c.id.clone(),
            name: c.name.clone(),
            count: c.items.len(),
        })
        .collect()
}

/// The hand-picked collection: one category, or all of it.
#[tauri::command]
pub fn library_collection(
    app: AppHandle,
    category: Option<String>,
    screens: Vec<(u32, u32)>,
) -> Results {
    tracing::debug!("library: collection {category:?} for {screens:?}");
    let state = app.state::<AppState>();
    let catalogue = engine::fetch::cached_catalogue(&state.store);
    let cards: Vec<Card> = catalogue
        .categories
        .iter()
        .filter(|c| category.as_ref().is_none_or(|id| &c.id == id))
        .flat_map(|c| &c.items)
        .map(|i| {
            card(
                i.nasa_id.clone(),
                i.title.clone(),
                i.credit.clone(),
                None,
                Some((i.width, i.height)),
                thumb_url(&i.nasa_id),
                &screens,
            )
        })
        .collect();
    Results {
        total: cards.len() as u64,
        cards,
        has_more: false,
        capped: false,
    }
}

/// One page of NASA Image Library search results.
#[tauri::command]
pub async fn library_search(
    lib: State<'_, LibraryState>,
    query: String,
    page: u32,
    screens: Vec<(u32, u32)>,
) -> Result<Results, String> {
    let page = page.max(1);
    let q = query.trim();
    tracing::debug!("library: search {q:?} page {page}");
    if q.is_empty() {
        return Ok(Results {
            cards: Vec::new(),
            total: 0,
            has_more: false,
            capped: false,
        });
    }
    // Never ask for results past the cap (the API answers 400).
    if (page - 1) * PAGE_SIZE >= MAX_RESULTS {
        return Ok(Results {
            cards: Vec::new(),
            total: u64::from(MAX_RESULTS),
            has_more: false,
            capped: true,
        });
    }
    let url = Url::parse_with_params(
        &format!("{API}/search"),
        [
            ("q", q),
            ("media_type", "image"),
            ("page", &page.to_string()),
            ("page_size", &PAGE_SIZE.to_string()),
        ],
    )
    .map_err(|e| e.to_string())?;
    let text = lib.http.get_text(&url).await.map_err(|e| e.to_string())?;
    let parsed = match image_library::parse_search(&text) {
        Ok(p) => p,
        Err(SourceError::Api(reason)) if reason.contains("Maximum") => {
            return Ok(Results {
                cards: Vec::new(),
                total: u64::from(MAX_RESULTS),
                has_more: false,
                capped: true,
            });
        }
        Err(e) => return Err(e.to_string()),
    };
    let seen = u64::from(page * PAGE_SIZE);
    let reachable = parsed.total_hits.min(u64::from(MAX_RESULTS));
    {
        let mut cache = lib.dims.lock().unwrap();
        for it in &parsed.items {
            if let Some(d) = it.dims {
                cache.insert(it.nasa_id.clone(), Some(d));
            }
        }
    }
    let cards = parsed
        .items
        .into_iter()
        .map(|it| {
            card(
                it.nasa_id,
                it.title,
                it.credit,
                it.description,
                it.dims,
                it.thumb.map(|u| u.to_string()),
                &screens,
            )
        })
        .collect();
    Ok(Results {
        cards,
        total: parsed.total_hits,
        has_more: seen < reachable,
        capped: seen >= reachable && parsed.total_hits > u64::from(MAX_RESULTS),
    })
}

#[derive(Debug, Serialize)]
pub struct DimsResult {
    id: String,
    dims: Option<(u32, u32)>,
    fits: Option<bool>,
    wide: bool,
}

/// Look up sizes the search result didn't include (visible items only;
/// three at a time; remembered for the session).
#[tauri::command]
pub async fn library_dims(
    lib: State<'_, LibraryState>,
    ids: Vec<String>,
    screens: Vec<(u32, u32)>,
) -> Result<Vec<DimsResult>, String> {
    let lib = &*lib;
    let screens = &screens;
    let lookups = ids.into_iter().take(MAX_DIMS_BATCH).map(|id| async move {
        let cached = lib.dims.lock().unwrap().get(&id).copied();
        let dims = match cached {
            Some(d) => d,
            None => {
                let _permit = lib.lookups.acquire().await.ok();
                let d = lookup_dims(&lib.http, &id).await;
                lib.dims.lock().unwrap().insert(id.clone(), d);
                d
            }
        };
        DimsResult {
            fits: fits(dims, screens),
            wide: dims.is_some_and(|(w, h)| h > 0 && f64::from(w) / f64::from(h) >= 2.3),
            id,
            dims,
        }
    });
    Ok(futures_util::future::join_all(lookups).await)
}

async fn lookup_dims(http: &Http, id: &str) -> Option<(u32, u32)> {
    let mut u = Url::parse(API).ok()?;
    u.path_segments_mut().ok()?.push("metadata").push(id);
    let pointer = image_library::parse_metadata_pointer(&http.get_text(&u).await.ok()?).ok()?;
    image_library::dims_from_metadata(&http.get_text(&pointer).await.ok()?)
}

/// Set an image now, on every screen or one. Waits until it is applied.
#[tauri::command]
pub async fn library_set(
    app: AppHandle,
    id: String,
    monitor: Option<String>,
) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    app.state::<AppState>()
        .tx
        .lock()
        .unwrap()
        .send(Cmd::SetImage {
            id,
            monitor,
            reply: tx,
        })
        .map_err(|_| "the app is shutting down".to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        rx.recv_timeout(Duration::from_secs(300))
            .unwrap_or_else(|_| Err("timed out".into()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live check against images-api.nasa.gov: `cargo test -p app -- --ignored`.
    #[test]
    #[ignore = "network"]
    fn live_search_and_size_lookup() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let lib = LibraryState::new().unwrap();
        rt.block_on(async {
            let url = Url::parse_with_params(
                &format!("{API}/search"),
                [
                    ("q", "saturn rings"),
                    ("media_type", "image"),
                    ("page_size", "60"),
                ],
            )
            .unwrap();
            let page =
                image_library::parse_search(&lib.http.get_text(&url).await.unwrap()).unwrap();
            let with = page.items.iter().filter(|i| i.dims.is_some()).count();
            println!(
                "{} hits, {} items, {with} with sizes",
                page.total_hits,
                page.items.len()
            );
            assert!(page.items.len() > 10);
            let missing = page
                .items
                .iter()
                .find(|i| i.dims.is_none())
                .map(|i| i.nasa_id.clone());
            if let Some(id) = missing {
                println!("{id}: {:?}", lookup_dims(&lib.http, &id).await);
            }
        });
    }

    #[test]
    fn thumb_urls_escape_odd_ids() {
        assert_eq!(
            thumb_url("PIA12345").unwrap(),
            "https://images-assets.nasa.gov/image/PIA12345/PIA12345~thumb.jpg"
        );
        assert_eq!(
            thumb_url("A Galactic Spectacle_4862916839_o").unwrap(),
            "https://images-assets.nasa.gov/image/A%20Galactic%20Spectacle_4862916839_o/A%20Galactic%20Spectacle_4862916839_o~thumb.jpg"
        );
    }

    #[test]
    fn fit_badges_need_every_screen() {
        let mbp = (3456, 2234);
        let uw = (5120, 1440);
        assert_eq!(fits(Some((8192, 5464)), &[mbp]), Some(true));
        assert_eq!(fits(Some((8192, 5464)), &[mbp, uw]), Some(false));
        assert_eq!(fits(None, &[mbp]), None);
        let c = card(
            "X".into(),
            "t".into(),
            "ESA/Hubble".into(),
            None,
            Some((9000, 3000)),
            None,
            &[uw],
        );
        assert!(c.wide && c.third_party && c.fits == Some(true));
    }
}
