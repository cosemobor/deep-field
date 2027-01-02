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
use sources::scenery;
use sources::{Http, SourceError};
use tauri::{AppHandle, Manager, State};
use tokio::sync::Semaphore;
use url::Url;

use crate::{AppState, Cmd};

const PAGE_SIZE: u32 = 100;
/// A search call returns once it has this many images to show...
const WANT: usize = 12;
/// ...or has read this many pages (so one call is at most 3 requests).
const MAX_PAGES_PER_CALL: u32 = 3;
/// Space requests to the NASA API at least this far apart.
const MIN_SPACING: Duration = Duration::from_millis(250);
/// Search responses remembered for the session (back/forward, re-typing).
const CACHE_PAGES: usize = 60;
/// Most images whose size isn't in the search result are looked up at once.
const MAX_DIMS_BATCH: usize = 24;

/// Shared by the window's commands; lives for the app's lifetime (small).
pub struct LibraryState {
    http: Http,
    /// nasa_id -> pixel size (None: unknown even after looking it up).
    dims: Mutex<HashMap<String, Option<(u32, u32)>>>,
    lookups: Semaphore,
    /// One search request at a time, spaced out (polite to the API).
    pacing: tokio::sync::Mutex<Option<std::time::Instant>>,
    pages: Mutex<Vec<(String, std::sync::Arc<image_library::SearchPage>)>>,
}

impl LibraryState {
    pub fn new() -> Result<Self, SourceError> {
        Ok(Self {
            http: Http::new()?,
            dims: Mutex::new(HashMap::new()),
            lookups: Semaphore::new(3),
            pacing: tokio::sync::Mutex::new(None),
            pages: Mutex::new(Vec::new()),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Card {
    id: String,
    title: String,
    credit: String,
    description: Option<String>,
    dims: Option<(u32, u32)>,
    /// Fills every screen without enlarging (None: size unknown yet).
    fits: Option<bool>,
    /// Panorama-shaped (suits ultrawide screens).
    wide: bool,
    thumb: Option<String>,
    page: String,
    /// In at least one custom folder.
    picked: bool,
    /// Custom folder ids this image belongs to.
    folders: Vec<String>,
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
    /// Where it sits in the arrangement, in points (for the screen map).
    x: f64,
    y: f64,
    w: f64,
    h: f64,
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
        fits: fits(dims, screens),
        wide: dims.is_some_and(|(w, h)| h > 0 && f64::from(w) / f64::from(h) >= 2.3),
        page: image_library::page_url(&id).to_string(),
        id,
        title,
        credit,
        description,
        dims,
        thumb,
        picked: false,
        folders: Vec::new(),
    }
}

/// Annotate cards with the custom folders they belong to.
fn mark_folders(cards: &mut [Card], store: &store::Store) {
    let mut membership: HashMap<String, Vec<String>> = HashMap::new();
    for folder in store.folders() {
        for item in folder.items {
            membership
                .entry(item.nasa_id)
                .or_default()
                .push(folder.id.clone());
        }
    }
    for c in cards {
        c.folders = membership.get(&c.id).cloned().unwrap_or_default();
        c.picked = !c.folders.is_empty();
    }
}

/// `https://images-assets.nasa.gov/image/{id}/{id}~thumb.jpg`, escaped.
fn thumb_url(id: &str) -> Option<String> {
    if !sources::validate::valid_nasa_id(id) {
        return None;
    }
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
            x: m.rect_pt.x,
            y: m.rect_pt.y,
            w: m.rect_pt.w,
            h: m.rect_pt.h,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct CategoryInfo {
    id: String,
    name: String,
    count: usize,
    sharp_count: usize,
    custom: bool,
}

fn sharp_count(items: &[sources::catalogue::Item], screens: &[(u32, u32)]) -> usize {
    if screens.is_empty() {
        return items.len();
    }
    items
        .iter()
        .filter(|i| {
            screens
                .iter()
                .all(|s| imaging::fills_sharply((i.width, i.height), *s))
        })
        .count()
}

#[tauri::command]
pub fn library_categories(app: AppHandle, screens: Option<Vec<(u32, u32)>>) -> Vec<CategoryInfo> {
    let state = app.state::<AppState>();
    let sc = screens.unwrap_or_default();
    let base = engine::fetch::base_catalogue(&state.store);
    let mut out: Vec<CategoryInfo> = base
        .categories
        .iter()
        .map(|c| CategoryInfo {
            id: c.id.clone(),
            name: c.name.clone(),
            count: c.items.len(),
            sharp_count: sharp_count(&c.items, &sc),
            custom: false,
        })
        .collect();
    for f in state.store.folders() {
        out.push(CategoryInfo {
            id: f.id,
            name: f.name,
            count: f.items.len(),
            sharp_count: sharp_count(&f.items, &sc),
            custom: true,
        });
    }
    out
}

/// The hand-picked collection: one category/custom folder, or all curated images.
#[tauri::command]
pub fn library_collection(
    app: AppHandle,
    category: Option<String>,
    screens: Vec<(u32, u32)>,
) -> Results {
    tracing::debug!("library: collection {category:?} for {screens:?}");
    let state = app.state::<AppState>();
    let mut seen = std::collections::HashSet::new();
    let items: Vec<sources::catalogue::Item> = if let Some(ref id) = category
        && store::is_custom_folder_id(id)
    {
        state
            .store
            .folders()
            .into_iter()
            .find(|f| &f.id == id)
            .map(|f| f.items)
            .unwrap_or_default()
    } else {
        let catalogue = engine::fetch::cached_catalogue(&state.store);
        catalogue
            .categories
            .into_iter()
            .filter(|c| category.as_ref().is_none_or(|id| &c.id == id))
            .flat_map(|c| c.items)
            .collect()
    };
    let mut cards: Vec<Card> = items
        .into_iter()
        .filter(|i| seen.insert(i.nasa_id.clone()))
        .map(|i| {
            card(
                i.nasa_id.clone(),
                i.title,
                i.credit,
                None,
                Some((i.width, i.height)),
                thumb_url(&i.nasa_id),
                &screens,
            )
        })
        .collect();
    mark_folders(&mut cards, &state.store);
    Results {
        total: cards.len() as u64,
        cards,
        has_more: false,
        capped: false,
    }
}

#[derive(Debug, Serialize)]
pub struct MissionInfo {
    id: &'static str,
    label: &'static str,
}

#[tauri::command]
pub fn library_missions() -> Vec<MissionInfo> {
    scenery::MISSIONS
        .iter()
        .map(|m| MissionInfo {
            id: m.id,
            label: m.label,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct SearchResults {
    cards: Vec<Card>,
    /// Matches in NASA's library before our filters.
    total: u64,
    /// Pass back as `page` to continue; None when there is no more.
    next_page: Option<u32>,
    /// Reached the API's 10,000-result limit: refine the search.
    capped: bool,
}

impl LibraryState {
    /// One results page, from the session cache or the API (paced).
    async fn page(
        &self,
        url: &Url,
    ) -> Result<std::sync::Arc<image_library::SearchPage>, SourceError> {
        let key = url.to_string();
        if let Some((_, p)) = self.pages.lock().unwrap().iter().find(|(k, _)| *k == key) {
            return Ok(p.clone());
        }
        let text = {
            let mut last = self.pacing.lock().await;
            if let Some(t) = *last {
                let wait = MIN_SPACING.saturating_sub(t.elapsed());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            let r = self.http.get_text(url).await;
            *last = Some(std::time::Instant::now());
            r?
        };
        let page = std::sync::Arc::new(image_library::parse_search(&text)?);
        let mut pages = self.pages.lock().unwrap();
        if pages.len() >= CACHE_PAGES {
            pages.remove(0);
        }
        pages.push((key, page.clone()));
        Ok(page)
    }

    async fn dims_of(&self, id: &str) -> Option<(u32, u32)> {
        if let Some(d) = self.dims.lock().unwrap().get(id).copied() {
            return d;
        }
        let _permit = self.lookups.acquire().await.ok();
        let d = lookup_dims(&self.http, id).await;
        self.dims.lock().unwrap().insert(id.to_owned(), d);
        d
    }
}

/// Search NASA's library for natural scenery (people, hardware and events
/// are filtered out). With `sharp_only`, only images that fill every screen
/// without enlarging are returned; pages are read until there are enough.
#[tauri::command]
pub async fn library_search(
    app: AppHandle,
    lib: State<'_, LibraryState>,
    query: String,
    mission: Option<String>,
    page: u32,
    screens: Vec<(u32, u32)>,
    sharp_only: bool,
) -> Result<SearchResults, String> {
    let mut r = search(&lib, &query, mission.as_deref(), page, &screens, sharp_only).await?;
    mark_folders(&mut r.cards, &app.state::<AppState>().store);
    Ok(r)
}

/// Create a new user-managed custom folder.
#[tauri::command]
pub fn library_create_folder(app: AppHandle, name: String) -> Result<CategoryInfo, String> {
    let store = &app.state::<AppState>().store;
    let f = store.create_folder(&name).map_err(|e| e.to_string())?;
    crate::window::changed(&app);
    Ok(CategoryInfo {
        id: f.id,
        name: f.name,
        count: 0,
        sharp_count: 0,
        custom: true,
    })
}

/// Rename a custom folder.
#[tauri::command]
pub fn library_rename_folder(
    app: AppHandle,
    id: String,
    name: String,
) -> Result<CategoryInfo, String> {
    if !store::is_custom_folder_id(&id) {
        return Err("Built-in folders cannot be renamed.".into());
    }
    let store = &app.state::<AppState>().store;
    let f = store.rename_folder(&id, &name).map_err(|e| e.to_string())?;
    crate::window::changed(&app);
    Ok(CategoryInfo {
        id: f.id,
        name: f.name,
        count: f.items.len(),
        sharp_count: f.items.len(),
        custom: true,
    })
}

/// Delete a custom folder.
#[tauri::command]
pub fn library_delete_folder(app: AppHandle, id: String) -> Result<(), String> {
    if !store::is_custom_folder_id(&id) {
        return Err("Built-in folders cannot be deleted.".into());
    }
    let state = app.state::<AppState>();
    state.store.delete_folder(&id).map_err(|e| e.to_string())?;
    crate::window::changed(&app);
    let _ = state.tx.try_send(Cmd::Tick);
    Ok(())
}

/// Add any NASA image (curated or searched) to a custom folder.
#[tauri::command]
pub async fn library_folder_add(
    app: AppHandle,
    lib: State<'_, LibraryState>,
    folder_id: String,
    id: String,
    title: String,
    credit: String,
    dims: Option<(u32, u32)>,
) -> Result<(), String> {
    if !store::is_custom_folder_id(&folder_id) {
        return Err("Choose one of your custom folders.".into());
    }
    let id = id.trim().to_owned();
    if !sources::validate::valid_nasa_id(&id) {
        return Err("That image can't be added.".into());
    }
    let (width, height) = match dims {
        Some(d) => d,
        None => lib
            .dims_of(&id)
            .await
            .ok_or("Couldn't get that image's size from NASA. Try again later.")?,
    };
    let title: String = title.chars().take(300).collect();
    let credit: String = credit.chars().take(300).collect();
    let store = &app.state::<AppState>().store;
    let first_pick = folder_id == store::DEFAULT_PICKS_ID && store.picks().is_empty();
    store
        .add_to_folder(
            &folder_id,
            sources::catalogue::Item {
                rights: sources::model::Rights::from_credit(&credit),
                nasa_id: id,
                title,
                credit,
                width,
                height,
            },
        )
        .map_err(|e| e.to_string())?;
    if first_pick {
        let mut settings = store.settings().map_err(|e| e.to_string())?;
        let pick = engine::fetch::PICKS.to_owned();
        if !settings.categories.is_empty() && !settings.categories.contains(&pick) {
            settings.categories.push(pick);
            store.save_settings(&settings).map_err(|e| e.to_string())?;
        }
    }
    crate::window::changed(&app);
    Ok(())
}

/// Remove an image from a custom folder.
#[tauri::command]
pub fn library_folder_remove(app: AppHandle, folder_id: String, id: String) -> Result<(), String> {
    if !store::is_custom_folder_id(&folder_id) {
        return Err("Built-in folders cannot be modified.".into());
    }
    let state = app.state::<AppState>();
    state
        .store
        .remove_from_folder(&folder_id, &id)
        .map_err(|e| e.to_string())?;
    crate::window::changed(&app);
    Ok(())
}

/// Add a search result to "My picks" (its size is looked up if not known).
/// The first pick also turns "My picks" on for automatic changes.
#[tauri::command]
pub async fn library_add_pick(
    app: AppHandle,
    lib: State<'_, LibraryState>,
    id: String,
    title: String,
    credit: String,
    dims: Option<(u32, u32)>,
) -> Result<(), String> {
    library_folder_add(
        app,
        lib,
        store::DEFAULT_PICKS_ID.to_owned(),
        id,
        title,
        credit,
        dims,
    )
    .await
}

/// Remove an image from "My picks".
#[tauri::command]
pub fn library_remove_pick(app: AppHandle, id: String) -> Result<(), String> {
    library_folder_remove(app, store::DEFAULT_PICKS_ID.to_owned(), id)
}

async fn search(
    lib: &LibraryState,
    query: &str,
    mission: Option<&str>,
    page: u32,
    screens: &[(u32, u32)],
    sharp_only: bool,
) -> Result<SearchResults, String> {
    let words = [
        query.trim(),
        mission.and_then(scenery::mission).map_or("", |m| m.query),
    ]
    .join(" ");
    let q = words.trim();
    tracing::debug!("library: search {q:?} from page {page}");
    let mut out = SearchResults {
        cards: Vec::new(),
        total: 0,
        next_page: None,
        capped: false,
    };
    if q.is_empty() {
        return Ok(out);
    }
    let mut p = page.max(1);
    for _ in 0..MAX_PAGES_PER_CALL {
        // Never ask past the cap (the API answers 400).
        if (p - 1) * PAGE_SIZE >= MAX_RESULTS {
            out.capped = true;
            out.next_page = None;
            break;
        }
        let url = Url::parse_with_params(
            &format!("{API}/search"),
            [
                ("q", q),
                ("media_type", "image"),
                ("page", &p.to_string()),
                ("page_size", &PAGE_SIZE.to_string()),
            ],
        )
        .map_err(|e| e.to_string())?;
        let parsed = match lib.page(&url).await {
            Ok(x) => x,
            Err(SourceError::Api(reason)) if reason.contains("Maximum") => {
                out.capped = true;
                out.next_page = None;
                break;
            }
            Err(e) if out.cards.is_empty() => return Err(e.to_string()),
            Err(_) => break, // show what we have; Load more can retry
        };
        out.total = parsed.total_hits;
        let scenic: Vec<&image_library::SearchItem> = parsed
            .items
            .iter()
            .filter(|it| {
                scenery::from_scenery_source(it.center.as_deref(), &it.title, &it.keywords)
                    && scenery::is_scenery(&it.title, &it.keywords)
                    && !scenery::has_own_licence(&it.credit)
            })
            .collect();
        // Sizes missing from the results are looked up (3 at a time).
        let dims = futures_util::future::join_all(scenic.iter().map(|it| async {
            match it.dims {
                Some(d) => Some(d),
                None if sharp_only => lib.dims_of(&it.nasa_id).await,
                None => None,
            }
        }))
        .await;
        for (it, d) in scenic.into_iter().zip(dims) {
            let c = card(
                it.nasa_id.clone(),
                scenery::tidy_title(&it.title),
                it.credit.clone(),
                it.description.clone(),
                d,
                it.thumb
                    .as_ref()
                    .filter(|u| sources::validate::is_nasa_url(u))
                    .map(|u| u.to_string()),
                screens,
            );
            if !sharp_only || c.fits == Some(true) {
                out.cards.push(c);
            }
        }
        let reachable = parsed.total_hits.min(u64::from(MAX_RESULTS));
        let more = u64::from(p * PAGE_SIZE) < reachable;
        p += 1;
        out.next_page = more.then_some(p);
        if !more {
            out.capped = parsed.total_hits > u64::from(MAX_RESULTS);
            break;
        }
        if out.cards.len() >= WANT {
            break;
        }
    }
    Ok(out)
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
        let dims = lib.dims_of(&id).await;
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
    if !sources::validate::valid_nasa_id(id) {
        return None;
    }
    let mut u = Url::parse(API).ok()?;
    u.path_segments_mut().ok()?.push("metadata").push(id);
    let pointer = image_library::parse_metadata_pointer(&http.get_text(&u).await.ok()?).ok()?;
    // The second hop must stay on NASA's servers.
    if !sources::validate::is_nasa_url(&pointer) {
        return None;
    }
    image_library::dims_from_metadata(&http.get_text(&pointer).await.ok()?)
}

/// The part of an image the user chose to show (None = centred).
#[tauri::command]
pub fn library_focus(app: AppHandle, id: String) -> Option<(f64, f64)> {
    app.state::<AppState>().store.focus(&id)
}

/// Set an image now, on every screen or one, showing the chosen part of it
/// (`focus`, None = centred). Waits until it is applied.
#[tauri::command]
pub async fn library_set(
    app: AppHandle,
    id: String,
    monitor: Option<String>,
    focus: Option<(f64, f64)>,
) -> Result<(), String> {
    app.state::<AppState>()
        .store
        .set_focus(&id, focus)
        .map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel();
    app.state::<AppState>()
        .tx
        .try_send(Cmd::SetImage {
            id,
            monitor,
            reply: tx,
        })
        .map_err(|e| match e {
            mpsc::TrySendError::Full(_) => "busy — try again in a moment".to_string(),
            mpsc::TrySendError::Disconnected(_) => "the app is shutting down".to_string(),
        })?;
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
    fn live_scenery_search() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let lib = LibraryState::new().unwrap();
        let mbp = [(3456, 2234)];
        rt.block_on(async {
            for (q, m) in [
                ("saturn", None),
                ("", Some("hubble")),
                ("aurora", None),
                ("", Some("artemis")),
            ] {
                let t = std::time::Instant::now();
                let r = search(&lib, q, m, 1, &mbp, true).await.unwrap();
                println!(
                    "{q:?} {m:?}: {} sharp scenery of {} hits, next {:?}, {:?}",
                    r.cards.len(),
                    r.total,
                    r.next_page,
                    t.elapsed()
                );
                for c in r.cards.iter().take(6) {
                    println!("    {} | {} | {:?}", c.id, c.title, c.dims);
                }
                assert!(r.cards.iter().all(|c| c.fits == Some(true)));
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
        assert!(thumb_url("..").is_none());
        assert!(thumb_url("../evil").is_none());
        assert!(thumb_url("PIA12345?x=1").is_none());
    }

    #[test]
    fn fit_badges_need_every_screen() {
        let mbp = (3456, 2234);
        let uw = (5120, 1440);
        assert_eq!(fits(Some((8192, 5464)), &[mbp]), Some(true));
        // Large enough to fill the ultrawide too (cropped to a band).
        assert_eq!(fits(Some((8192, 5464)), &[mbp, uw]), Some(true));
        // A panorama would have to be enlarged to fill the MacBook.
        assert_eq!(fits(Some((7000, 2000)), &[mbp, uw]), Some(false));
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
        assert!(c.wide && c.fits == Some(true));
    }
}
