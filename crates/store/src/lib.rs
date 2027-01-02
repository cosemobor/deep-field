//! Everything kept on disk: settings, credits, history, downloaded originals,
//! rendered wallpapers and the cached catalogue.
//!
//! Layout (macOS): `~/Library/Application Support/io.github.cosemobor.deep-field/`
//! ```text
//! settings.toml      user settings
//! catalogue.json     last fetched catalogue
//! history.jsonl      one line per applied wallpaper
//! credits/<id>.json  credit records
//! state.json         scheduler state (owned by the engine)
//! originals/         downloaded sources (the last few and the prefetch queue)
//! renders/           span slices only, unique per content (macOS caches by path)
//! ```
//! Set `DEEP_FIELD_HOME` to use a different directory (tests, dev).
//! All writes are atomic (temp file + rename).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use imaging::FitMode;
use scheduler::Frequency;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sources::Credit;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("no home directory found")]
    NoHome,
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("could not read {path}: {msg}")]
    Format { path: PathBuf, msg: String },
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> StoreError + '_ {
    move |source| StoreError::Io {
        path: path.to_owned(),
        source,
    }
}

/// Which source the daily wallpaper comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DailySource {
    /// NASA Image of the Day, falling back to the catalogue.
    #[default]
    ImageOfTheDay,
    /// The curated catalogue only.
    Catalogue,
    /// APOD (currently broken upstream), falling back as above.
    Apod,
}

/// How images are spread over several monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorMode {
    /// The same image on every screen.
    #[default]
    Same,
    /// A different image on each screen.
    PerMonitor,
    /// One image stretched across all screens.
    Span,
}

/// Category id for the default / migrated "My picks" folder.
pub const DEFAULT_PICKS_ID: &str = "mine";
/// Prefix for user-created custom folder ids.
pub const CUSTOM_FOLDER_PREFIX: &str = "custom:";

/// Whether `id` identifies a user-managed custom folder rather than a built-in
/// curated category.
pub fn is_custom_folder_id(id: &str) -> bool {
    id == DEFAULT_PICKS_ID || id.starts_with(CUSTOM_FOLDER_PREFIX)
}

/// A user-created wallpaper folder (custom selection of NASA images).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomFolder {
    pub id: String,
    pub name: String,
    pub items: Vec<sources::catalogue::Item>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema: u32,
    pub frequency: Frequency,
    pub monitor_mode: MonitorMode,
    pub daily_source: DailySource,
    /// Empty means all categories.
    pub categories: Vec<String>,
    /// Only pick images that fill the connected screens sharply during
    /// automatic rotation (never upscale soft images on single/per-monitor screens).
    pub sharp_only: bool,
    pub fit: FitMode,
    /// Span only: 0.0 = top/left, 0.5 = centre, 1.0 = bottom/right.
    pub crop_position: f64,
    pub cache_limit_mb: u64,
    /// How many upcoming images to download ahead (catalogue-driven slots).
    pub queue_depth: usize,
    /// Optional personal api.nasa.gov key (only APOD needs one).
    pub apod_api_key: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema: 1,
            frequency: Frequency::Daily,
            monitor_mode: MonitorMode::Same,
            daily_source: DailySource::ImageOfTheDay,
            categories: Vec::new(),
            sharp_only: true,
            fit: FitMode::Auto,
            crop_position: 0.5,
            cache_limit_mb: 2000,
            queue_depth: 1,
            apod_api_key: None,
        }
    }
}

/// One applied wallpaper, as recorded in `history.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub applied_at: DateTime<Utc>,
    pub slot: Option<String>,
    pub image_id: String,
    pub renders: Vec<AppliedRender>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppliedRender {
    pub monitor: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// The standard location (or `DEEP_FIELD_HOME`).
    pub fn open_default() -> Result<Self, StoreError> {
        if let Some(home) = std::env::var_os("DEEP_FIELD_HOME") {
            return Self::open(PathBuf::from(home));
        }
        let dirs = directories::ProjectDirs::from("io.github", "cosemobor", "deep-field")
            .ok_or(StoreError::NoHome)?;
        Self::open(dirs.data_dir().to_owned())
    }

    pub fn open(root: PathBuf) -> Result<Self, StoreError> {
        for sub in ["credits", "originals"] {
            let p = root.join(sub);
            fs::create_dir_all(&p).map_err(io(&p))?;
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn originals_dir(&self) -> PathBuf {
        self.root.join("originals")
    }
    pub fn renders_dir(&self) -> PathBuf {
        self.root.join("renders")
    }
    /// Hardlinked aliases with unique filenames, used when re-applying an image
    /// so macOS cannot cache-hit and skip the update.
    pub fn active_dir(&self) -> PathBuf {
        self.root.join("active")
    }
    pub fn catalogue_path(&self) -> PathBuf {
        self.root.join("catalogue.json")
    }
    /// Over-the-air catalogue update staged for promotion on restart.
    pub fn staged_catalogue_path(&self) -> PathBuf {
        self.root.join("catalogue.staged.json")
    }
    /// Minisign signature accompanying `catalogue.staged.json`.
    pub fn staged_catalogue_sig_path(&self) -> PathBuf {
        self.root.join("catalogue.staged.json.sig")
    }

    // ---- settings ----

    pub fn settings(&self) -> Result<Settings, StoreError> {
        let p = self.root.join("settings.toml");
        match fs::read_to_string(&p) {
            Ok(s) => toml::from_str(&s).map_err(|e| StoreError::Format {
                path: p,
                msg: e.to_string(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(StoreError::Io { path: p, source: e }),
        }
    }

    pub fn save_settings(&self, s: &Settings) -> Result<(), StoreError> {
        let p = self.root.join("settings.toml");
        let text = toml::to_string_pretty(s).map_err(|e| StoreError::Format {
            path: p.clone(),
            msg: e.to_string(),
        })?;
        write_atomic(&p, text.as_bytes())
    }

    // ---- credits ----

    pub fn save_credit(&self, image_id: &str, credit: &Credit) -> Result<(), StoreError> {
        let p = self.credit_path(image_id);
        let json = serde_json::to_vec_pretty(credit).expect("credit serialises");
        write_atomic(&p, &json)
    }

    /// Small JPEG previews of shown images, for History.
    pub fn thumbs_dir(&self) -> PathBuf {
        self.root.join("thumbs")
    }

    pub fn thumb_path(&self, image_id: &str) -> PathBuf {
        self.thumbs_dir()
            .join(format!("{}.jpg", safe_name(image_id)))
    }

    pub fn save_thumb(&self, image_id: &str, jpeg: &[u8]) -> Result<(), StoreError> {
        let dir = self.thumbs_dir();
        fs::create_dir_all(&dir).map_err(io(&dir))?;
        write_atomic(&self.thumb_path(image_id), jpeg)
    }

    /// Delete thumbnails of images not in `keep_ids`.
    pub fn prune_thumbs(&self, keep_ids: &[String]) -> Result<usize, StoreError> {
        let keep: Vec<PathBuf> = keep_ids.iter().map(|id| self.thumb_path(id)).collect();
        let mut deleted = 0;
        if let Ok(rd) = fs::read_dir(self.thumbs_dir()) {
            for e in rd.flatten() {
                let p = e.path();
                if !keep.contains(&p) && fs::remove_file(&p).is_ok() {
                    deleted += 1;
                }
            }
        }
        Ok(deleted)
    }

    fn urls_path(&self) -> PathBuf {
        self.root.join("image-urls.json")
    }

    /// Where an image was downloaded from, so it can be shown again later
    /// (Image of the Day items aren't in NASA's searchable library).
    pub fn image_url(&self, image_id: &str) -> Option<String> {
        let map: std::collections::HashMap<String, String> =
            serde_json::from_slice(&fs::read(self.urls_path()).ok()?).ok()?;
        map.get(image_id).cloned()
    }

    pub fn save_image_url(&self, image_id: &str, url: &str) -> Result<(), StoreError> {
        let path = self.urls_path();
        let mut map: std::collections::HashMap<String, String> = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if map.get(image_id).is_some_and(|u| u == url) {
            return Ok(());
        }
        map.insert(image_id.to_owned(), url.to_owned());
        let json = serde_json::to_vec(&map).map_err(|e| StoreError::Format {
            path: path.clone(),
            msg: e.to_string(),
        })?;
        write_atomic(&path, &json)
    }

    fn focus_path(&self) -> PathBuf {
        self.root.join("focus.json")
    }

    /// The part of an image the user chose to show when it is cropped to fill
    /// a screen: (x, y), each 0–1 (0.5, 0.5 = centred). None = centred.
    pub fn focus(&self, image_id: &str) -> Option<(f64, f64)> {
        let map: std::collections::HashMap<String, (f64, f64)> =
            serde_json::from_slice(&fs::read(self.focus_path()).ok()?).ok()?;
        map.get(image_id).copied()
    }

    /// Remember (or with None, forget) the focus for an image.
    pub fn set_focus(&self, image_id: &str, focus: Option<(f64, f64)>) -> Result<(), StoreError> {
        let path = self.focus_path();
        let mut map: std::collections::HashMap<String, (f64, f64)> = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        match focus {
            Some((x, y)) => {
                map.insert(image_id.to_owned(), (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)));
            }
            None => {
                map.remove(image_id);
            }
        }
        let json = serde_json::to_vec(&map).map_err(|e| StoreError::Format {
            path: path.clone(),
            msg: e.to_string(),
        })?;
        write_atomic(&path, &json)
    }

    fn folders_path(&self) -> PathBuf {
        self.root.join("folders.json")
    }

    /// User-created custom folders, oldest first. Transparently migrates any
    /// legacy `picks.json` into a `"My picks"` folder (`id = "mine"`).
    pub fn folders(&self) -> Vec<CustomFolder> {
        let path = self.folders_path();
        if let Ok(bytes) = fs::read(&path)
            && let Ok(folders) = serde_json::from_slice::<Vec<CustomFolder>>(&bytes)
        {
            return folders;
        }
        let legacy: Vec<sources::catalogue::Item> = fs::read(self.root.join("picks.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if legacy.is_empty() {
            Vec::new()
        } else {
            vec![CustomFolder {
                id: DEFAULT_PICKS_ID.into(),
                name: "My picks".into(),
                items: legacy,
            }]
        }
    }

    fn save_folders(&self, folders: &[CustomFolder]) -> Result<(), StoreError> {
        let path = self.folders_path();
        let json = serde_json::to_vec_pretty(folders).map_err(|e| StoreError::Format {
            path: path.clone(),
            msg: e.to_string(),
        })?;
        write_atomic(&path, &json)
    }

    /// Create a new empty custom folder with a unique `custom:` id.
    pub fn create_folder(&self, name: &str) -> Result<CustomFolder, StoreError> {
        let name = clean_folder_name(name).ok_or_else(|| StoreError::Format {
            path: self.folders_path(),
            msg: "folder name cannot be empty".into(),
        })?;
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut folders = self.folders();
        let slug: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect::<String>()
            .split('-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let slug: String = slug.chars().take(24).collect();
        let stem = if slug.is_empty() { "folder" } else { &slug };
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let id = loop {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = format!(
                "{CUSTOM_FOLDER_PREFIX}{stem}-{:x}{:x}",
                (ms & 0xffff_ffff) as u32,
                seq
            );
            if !folders.iter().any(|f| f.id == candidate) {
                break candidate;
            }
        };
        let folder = CustomFolder {
            id,
            name,
            items: Vec::new(),
        };
        folders.push(folder.clone());
        self.save_folders(&folders)?;
        Ok(folder)
    }

    /// Rename an existing custom folder.
    pub fn rename_folder(&self, id: &str, name: &str) -> Result<CustomFolder, StoreError> {
        let name = clean_folder_name(name).ok_or_else(|| StoreError::Format {
            path: self.folders_path(),
            msg: "folder name cannot be empty".into(),
        })?;
        let mut folders = self.folders();
        let folder = folders
            .iter_mut()
            .find(|f| f.id == id)
            .ok_or_else(|| StoreError::Format {
                path: self.folders_path(),
                msg: format!("folder not found: {id}"),
            })?;
        folder.name = name;
        let updated = folder.clone();
        self.save_folders(&folders)?;
        Ok(updated)
    }

    /// Delete a custom folder and remove it from `settings.categories` if selected.
    pub fn delete_folder(&self, id: &str) -> Result<(), StoreError> {
        let mut folders = self.folders();
        folders.retain(|f| f.id != id);
        self.save_folders(&folders)?;
        if let Ok(mut settings) = self.settings()
            && settings.categories.iter().any(|c| c == id)
        {
            settings.categories.retain(|c| c != id);
            let _ = self.save_settings(&settings);
        }
        Ok(())
    }

    /// Add an image to a custom folder (no-op if already present).
    /// Auto-creates the default `"My picks"` folder if `folder_id == "mine"`.
    pub fn add_to_folder(
        &self,
        folder_id: &str,
        item: sources::catalogue::Item,
    ) -> Result<(), StoreError> {
        let mut folders = self.folders();
        let folder = match folders.iter_mut().find(|f| f.id == folder_id) {
            Some(f) => f,
            None if folder_id == DEFAULT_PICKS_ID => {
                folders.insert(
                    0,
                    CustomFolder {
                        id: DEFAULT_PICKS_ID.into(),
                        name: "My picks".into(),
                        items: Vec::new(),
                    },
                );
                &mut folders[0]
            }
            None => {
                return Err(StoreError::Format {
                    path: self.folders_path(),
                    msg: format!("folder not found: {folder_id}"),
                });
            }
        };
        if folder.items.iter().any(|p| p.nasa_id == item.nasa_id) {
            return Ok(());
        }
        folder.items.push(item);
        self.save_folders(&folders)
    }

    /// Remove an image from a custom folder.
    pub fn remove_from_folder(&self, folder_id: &str, nasa_id: &str) -> Result<(), StoreError> {
        let mut folders = self.folders();
        if let Some(folder) = folders.iter_mut().find(|f| f.id == folder_id) {
            folder.items.retain(|p| p.nasa_id != nasa_id);
            self.save_folders(&folders)?;
        }
        Ok(())
    }

    /// Images the user added to the default `"My picks"` folder, oldest first.
    pub fn picks(&self) -> Vec<sources::catalogue::Item> {
        self.folders()
            .into_iter()
            .find(|f| f.id == DEFAULT_PICKS_ID)
            .map(|f| f.items)
            .unwrap_or_default()
    }

    /// Add an image to `"My picks"` (no-op if it's already there).
    pub fn add_pick(&self, item: sources::catalogue::Item) -> Result<(), StoreError> {
        self.add_to_folder(DEFAULT_PICKS_ID, item)
    }

    /// Remove an image from `"My picks"`.
    pub fn remove_pick(&self, nasa_id: &str) -> Result<(), StoreError> {
        self.remove_from_folder(DEFAULT_PICKS_ID, nasa_id)
    }

    pub fn credit(&self, image_id: &str) -> Result<Option<Credit>, StoreError> {
        let p = self.credit_path(image_id);
        match fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| StoreError::Format {
                    path: p,
                    msg: e.to_string(),
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StoreError::Io { path: p, source: e }),
        }
    }

    fn credit_path(&self, image_id: &str) -> PathBuf {
        self.root
            .join("credits")
            .join(format!("{}.json", safe_name(image_id)))
    }

    // ---- history ----

    pub fn append_history(&self, entry: &HistoryEntry) -> Result<(), StoreError> {
        let p = self.root.join("history.jsonl");
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(io(&p))?;
        let mut line = serde_json::to_vec(entry).expect("history serialises");
        line.push(b'\n');
        f.write_all(&line).map_err(io(&p))
    }

    /// Most recent entries last. Corrupt lines are skipped.
    pub fn history(&self) -> Result<Vec<HistoryEntry>, StoreError> {
        let p = self.root.join("history.jsonl");
        match fs::read_to_string(&p) {
            Ok(s) => Ok(s
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(StoreError::Io { path: p, source: e }),
        }
    }

    pub fn last_applied(&self) -> Result<Option<HistoryEntry>, StoreError> {
        Ok(self.history()?.pop())
    }

    // ---- originals ----

    /// Where to store the original for an image, keeping the URL's extension.
    pub fn original_path(&self, image_id: &str, url_path: &str) -> PathBuf {
        let ext = Path::new(url_path)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 5)
            .unwrap_or("img")
            .to_ascii_lowercase();
        self.originals_dir()
            .join(format!("{}.{ext}", safe_name(image_id)))
    }

    /// Locate the downloaded original for `image_id` on disk, if still present.
    pub fn find_original(&self, image_id: &str) -> Option<PathBuf> {
        if let Some(url) = self.image_url(image_id) {
            let path = url.split(['?', '#']).next().unwrap_or(&url);
            let p = self.original_path(image_id, path);
            if p.is_file() {
                return Some(p);
            }
        }
        let stem = safe_name(image_id);
        let prefix = format!("{stem}.");
        fs::read_dir(self.originals_dir())
            .ok()?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(&prefix) && !n.ends_with(".tmp"))
            })
    }

    /// Delete every original except those in `keep` (the current image, so it
    /// can be re-rendered when monitors change). Returns bytes freed.
    pub fn prune_originals(&self, keep: &[PathBuf]) -> Result<u64, StoreError> {
        let mut freed = 0;
        for entry in read_dir(&self.originals_dir())? {
            if !keep.iter().any(|k| k == &entry.0) {
                freed += entry.1;
                let _ = fs::remove_file(&entry.0);
            }
        }
        Ok(freed)
    }

    // ---- active aliases (fresh paths for forced macOS re-apply) ----

    /// Create a hardlink (falling back to copy) in `active/` with a strictly
    /// unique filename pointing to `source`. Passing a brand-new URL prevents
    /// macOS `NSWorkspace` / `WallpaperAgent` from cache-hitting and silently
    /// ignoring a re-apply of the same wallpaper after a display change.
    pub fn reapply_alias(&self, source: &Path, monitor: &str) -> Result<PathBuf, StoreError> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = self.active_dir();
        fs::create_dir_all(&dir).map_err(io(&dir))?;
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .map(safe_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "wallpaper".into());
        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 5)
            .unwrap_or("img")
            .to_ascii_lowercase();
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let mon: String = safe_name(monitor).chars().take(8).collect();
        let alias = dir.join(format!("{stem}-{mon}-{ms:x}-{seq}.{ext}"));
        if fs::hard_link(source, &alias).is_err() {
            fs::copy(source, &alias).map_err(io(&alias))?;
        }
        Ok(alias)
    }

    /// Delete hardlinked re-apply aliases not in `in_use`. Missing folder is a
    /// no-op. Removes the empty `active/` directory when nothing remains.
    pub fn prune_active(&self, in_use: &[PathBuf]) -> Result<usize, StoreError> {
        let dir = self.active_dir();
        let Ok(rd) = fs::read_dir(&dir) else {
            return Ok(0);
        };
        let mut deleted = 0;
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file()
                && !in_use.iter().any(|u| same_file(u, &p))
                && fs::remove_file(&p).is_ok()
            {
                deleted += 1;
            }
        }
        let _ = fs::remove_dir(&dir);
        Ok(deleted)
    }

    // ---- renders ----

    /// Write a rendered PNG under a content-unique name and return its path.
    /// Only for modes the system can't do itself (span); single images are set
    /// from the original file.
    /// macOS caches wallpapers by path, so new content must never reuse a name.
    pub fn save_render(
        &self,
        monitor: &str,
        size: (u32, u32),
        png: &[u8],
    ) -> Result<PathBuf, StoreError> {
        let dir = self.renders_dir();
        fs::create_dir_all(&dir).map_err(io(&dir))?;
        let hash = Sha256::digest(png);
        let hex: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
        let p = self.renders_dir().join(format!(
            "{hex}-{}-{}x{}.png",
            safe_name(monitor).chars().take(12).collect::<String>(),
            size.0,
            size.1
        ));
        if !p.exists() {
            write_atomic(&p, png)?;
        }
        Ok(p)
    }

    /// Delete old renders. Never deletes anything in `in_use` (what each screen
    /// currently shows) and always keeps the newest `keep_newest`; otherwise
    /// deletes renders older than `min_age`. Returns the number deleted.
    pub fn prune_renders(
        &self,
        in_use: &[PathBuf],
        keep_newest: usize,
        min_age: Duration,
    ) -> Result<usize, StoreError> {
        let mut files: Vec<(PathBuf, SystemTime)> = fs::read_dir(self.renders_dir())
            .map_err(io(&self.renders_dir()))?
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "png"))
            .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.1));
        let now = SystemTime::now();
        let mut deleted = 0;
        for (i, (path, modified)) in files.iter().enumerate() {
            let protected = i < keep_newest || in_use.iter().any(|u| same_file(u, path));
            let old = now.duration_since(*modified).unwrap_or_default() >= min_age;
            if !protected && old && fs::remove_file(path).is_ok() {
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || (a.canonicalize().ok().is_some() && a.canonicalize().ok() == b.canonicalize().ok())
}

fn read_dir(dir: &Path) -> Result<Vec<(PathBuf, u64)>, StoreError> {
    Ok(fs::read_dir(dir)
        .map_err(io(dir))?
        .filter_map(Result::ok)
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.len())))
        .filter(|(p, _)| p.is_file())
        .collect())
}

/// Make an id safe as a file name. When the id had to be changed (characters
/// replaced, dots trimmed or the length cut), a short hash of the original is
/// added so two different ids never share a file.
pub fn safe_name(id: &str) -> String {
    let s: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let base: String = s.trim_matches('.').chars().take(100).collect();
    if base == id {
        return base;
    }
    let digest = sha2::Sha256::digest(id.as_bytes());
    let tag: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("{base}-{tag}")
}

/// Normalise a user-entered custom folder name (trim, collapse whitespace,
/// strip control characters, cap at 60 characters).
fn clean_folder_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Write via a temp file in the same directory, then rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    fs::write(&tmp, bytes).map_err(io(&tmp))?;
    fs::rename(&tmp, path).map_err(io(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sources::{Rights, SourceKind};

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path().to_owned()).unwrap();
        (dir, s)
    }

    fn credit() -> Credit {
        Credit {
            title: "Eye of the Sahara".into(),
            credit: "NASA".into(),
            rights: Rights::NasaPublicDomain,
            source: SourceKind::ImageOfTheDay,
            source_url: url::Url::parse("https://www.nasa.gov/image-detail/x/").unwrap(),
            date: None,
            description: None,
        }
    }

    #[test]
    fn settings_default_and_round_trip() {
        let (_d, s) = store();
        assert_eq!(s.settings().unwrap(), Settings::default());
        assert!(s.settings().unwrap().sharp_only);
        let set = Settings {
            frequency: Frequency::Hourly,
            categories: vec!["webb".into()],
            sharp_only: false,
            ..Default::default()
        };
        s.save_settings(&set).unwrap();
        assert_eq!(s.settings().unwrap(), set);
    }

    #[test]
    fn credits_round_trip_with_unsafe_ids() {
        let (_d, s) = store();
        s.save_credit("iotd:eye/of../sahara", &credit()).unwrap();
        assert_eq!(s.credit("iotd:eye/of../sahara").unwrap(), Some(credit()));
        assert_eq!(s.credit("missing").unwrap(), None);
    }

    #[test]
    fn history_appends_and_reads_back() {
        let (_d, s) = store();
        for id in ["a", "b"] {
            s.append_history(&HistoryEntry {
                applied_at: Utc::now(),
                slot: Some("d:2026-11-28".into()),
                image_id: id.into(),
                renders: vec![],
            })
            .unwrap();
        }
        assert_eq!(s.history().unwrap().len(), 2);
        assert_eq!(s.last_applied().unwrap().unwrap().image_id, "b");
    }

    #[test]
    fn renders_are_content_unique() {
        let (_d, s) = store();
        let a = s.save_render("uw", (10, 10), b"one").unwrap();
        let b = s.save_render("uw", (10, 10), b"two").unwrap();
        let a2 = s.save_render("uw", (10, 10), b"one").unwrap();
        assert_ne!(a, b);
        assert_eq!(a, a2);
    }

    #[test]
    fn pruning_never_deletes_files_in_use() {
        let (_d, s) = store();
        let paths: Vec<PathBuf> = (0..5)
            .map(|i| {
                s.save_render("uw", (1, 1), format!("{i}").as_bytes())
                    .unwrap()
            })
            .collect();
        let in_use = vec![paths[0].clone()];
        let deleted = s.prune_renders(&in_use, 1, Duration::ZERO).unwrap();
        assert_eq!(deleted, 3, "5 files - 1 in use - 1 newest kept");
        assert!(paths[0].exists());
    }

    #[test]
    fn young_renders_are_kept() {
        let (_d, s) = store();
        for i in 0..3 {
            s.save_render("uw", (1, 1), format!("{i}").as_bytes())
                .unwrap();
        }
        assert_eq!(
            s.prune_renders(&[], 0, Duration::from_secs(86_400))
                .unwrap(),
            0
        );
    }

    #[test]
    fn originals_are_pruned_except_current() {
        let (_d, s) = store();
        let keep = s.original_path("iotd:today", "/x/today.JPG");
        let old = s.original_path("iotd:yesterday", "/x/yesterday.png");
        assert!(keep.to_string_lossy().ends_with(".jpg"));
        fs::write(&keep, b"1234").unwrap();
        fs::write(&old, b"123456").unwrap();
        assert_eq!(s.prune_originals(std::slice::from_ref(&keep)).unwrap(), 6);
        assert!(keep.exists() && !old.exists());
    }

    #[test]
    fn picks_add_once_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().to_path_buf()).unwrap();
        assert!(store.picks().is_empty());
        let item = |id: &str| sources::catalogue::Item {
            nasa_id: id.into(),
            title: "T".into(),
            credit: "NASA".into(),
            width: 6000,
            height: 4000,
            rights: sources::Rights::NasaPublicDomain,
        };
        store.add_pick(item("A")).unwrap();
        store.add_pick(item("B")).unwrap();
        store.add_pick(item("A")).unwrap();
        let ids: Vec<_> = store.picks().into_iter().map(|p| p.nasa_id).collect();
        assert_eq!(ids, ["A", "B"]);
        store.remove_pick("A").unwrap();
        assert_eq!(store.picks().len(), 1);
    }

    #[test]
    fn custom_folders_crud_and_legacy_picks_migration() {
        let (_d, s) = store();
        let item = |id: &str| sources::catalogue::Item {
            nasa_id: id.into(),
            title: format!("Title {id}"),
            credit: "NASA".into(),
            width: 6000,
            height: 4000,
            rights: sources::Rights::NasaPublicDomain,
        };
        // Legacy picks.json migrates seamlessly into "mine".
        write_atomic(
            &s.root().join("picks.json"),
            &serde_json::to_vec(&vec![item("LEGACY1")]).unwrap(),
        )
        .unwrap();
        let migrated = s.folders();
        assert_eq!(migrated.len(), 1);
        assert_eq!(migrated[0].id, DEFAULT_PICKS_ID);
        assert_eq!(migrated[0].items[0].nasa_id, "LEGACY1");

        // Create, populate, rename, and delete a custom folder.
        assert!(s.create_folder("   \n\t ").is_err());
        let f = s.create_folder("  Apollo   Favorites ").unwrap();
        assert!(f.id.starts_with(CUSTOM_FOLDER_PREFIX));
        assert_eq!(f.name, "Apollo Favorites");
        assert!(is_custom_folder_id(&f.id));
        assert!(!is_custom_folder_id("spacecraft"));

        s.add_to_folder(&f.id, item("AS11")).unwrap();
        s.add_to_folder(&f.id, item("AS11")).unwrap();
        s.add_to_folder(&f.id, item("AS17")).unwrap();
        let renamed = s.rename_folder(&f.id, "Lunar Classics").unwrap();
        assert_eq!(renamed.name, "Lunar Classics");
        assert_eq!(renamed.items.len(), 2);

        s.remove_from_folder(&f.id, "AS11").unwrap();
        let after = s.folders();
        assert_eq!(after.len(), 2);
        assert_eq!(after[1].items.len(), 1);

        // Deleting a folder also cleans it from settings.categories.
        let mut settings = s.settings().unwrap();
        settings.categories = vec![f.id.clone(), "spacecraft".into()];
        s.save_settings(&settings).unwrap();
        s.delete_folder(&f.id).unwrap();
        assert_eq!(s.settings().unwrap().categories, vec!["spacecraft"]);
        assert_eq!(s.folders().len(), 1);
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_name("PIA12345"), "PIA12345");
        assert!(safe_name("iotd:a/b").starts_with("iotd_a_b-"));
        assert!(safe_name("../etc").starts_with("_etc-"));
        assert!(!safe_name("../etc").contains('/'));
        // Ids that used to collide no longer do.
        assert_ne!(safe_name("a/b"), safe_name("a_b"));
        assert_ne!(safe_name("a/b"), safe_name("a:b"));
        let long_a = format!("{}a", "x".repeat(150));
        let long_b = format!("{}b", "x".repeat(150));
        assert_ne!(safe_name(&long_a), safe_name(&long_b));
        assert!(safe_name(&long_a).len() <= 109);
    }

    #[test]
    fn find_original_and_reapply_aliases() {
        let (_d, s) = store();
        let orig = s.original_path("PIA999", "/image/PIA999/PIA999~orig.jpg");
        fs::write(&orig, b"image-bytes").unwrap();
        assert_eq!(s.find_original("PIA999"), Some(orig.clone()));
        assert_eq!(s.find_original("MISSING"), None);

        let a1 = s.reapply_alias(&orig, "MON-A").unwrap();
        let a2 = s.reapply_alias(&orig, "MON-A").unwrap();
        assert_ne!(a1, orig);
        assert_ne!(a2, a1);
        assert!(a1.starts_with(s.active_dir()));
        assert_eq!(fs::read(&a1).unwrap(), b"image-bytes");

        let deleted = s.prune_active(std::slice::from_ref(&a2)).unwrap();
        assert_eq!(deleted, 1);
        assert!(!a1.exists());
        assert!(a2.exists());

        assert_eq!(s.prune_active(&[]).unwrap(), 1);
        assert!(!s.active_dir().exists());
    }
}
