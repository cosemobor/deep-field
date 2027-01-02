//! The wallpaper engine: decides what to show on which screen and when, then
//! sets it. Shared by the CLI and (later) the menu-bar app.
//!
//! * **Same for everyone.** Picks are a pure function of the time slot,
//!   categories and catalogue version; screens only decide *skips* (an image
//!   that would look soft on one of your screens moves on to the next one in
//!   the shared order).
//! * **Idempotent.** [`Engine::run`] with [`Request::Scheduled`] does nothing
//!   if the slot, settings and monitor layout are unchanged since the last
//!   apply, so it can be called every minute.
//! * **Never blank.** Any failure leaves the current wallpaper alone and
//!   retries with backoff.

pub mod fetch;
pub mod state;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use display::{Layout, Monitor, MonitorId};
use imaging::{Fit, FitMode};
use scheduler::{Frequency, Slot};
use sha2::{Digest, Sha256};
use sources::catalogue::{Catalogue, Item};
use sources::{Credit, Http, SourceError, SourceKind};
use store::{AppliedRender, DailySource, HistoryEntry, MonitorMode, Settings, Store};
use wallpaper::{Scaling, WallpaperError, WallpaperSetter};

pub use fetch::Ready;
pub use state::{Manual, State};

/// Why `run` was called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// A heartbeat: apply only if something changed.
    Scheduled,
    /// After a wake or a screen change: like `Scheduled`, but also puts our
    /// image back on any screen macOS reset to its own picture (it does that
    /// when a monitor is unplugged or plugged in), even with updates off.
    Restore,
    /// Right after a screen change: like `Restore`, but puts our image back
    /// without asking macOS what it shows (its answer can be stale then).
    Reapply,
    /// Re-apply the current slot now, clearing any manual choice.
    Now,
    /// A manual choice that holds until the next slot.
    Manual(Manual),
}

/// Per-call overrides (CLI flags).
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub dry_run: bool,
    pub fit: Option<FitMode>,
    pub source: Option<DailySource>,
}

/// One image and where it went.
#[derive(Debug, Clone)]
pub struct Shown {
    pub id: String,
    pub credit: Credit,
    /// (monitor, pixel size, how it was fitted)
    pub screens: Vec<(MonitorId, (u32, u32), String)>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum Outcome {
    Applied(Vec<Shown>),
    /// Nothing to do, with the reason.
    Skipped(String),
    /// Failed or waiting to retry; the wallpaper is unchanged.
    Deferred(String),
}

/// A group of monitors that gets one image.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    /// Position rank of this group (0 for Same and Span).
    pub rank: usize,
    /// Number of groups (1 for Same and Span).
    pub count: usize,
    pub monitors: Vec<Monitor>,
    pub span: bool,
}

/// Split the layout into jobs for a monitor mode.
pub fn jobs(layout: &Layout, mode: MonitorMode) -> Vec<Job> {
    let ranked: Vec<Monitor> = layout.ranked().into_iter().cloned().collect();
    match mode {
        MonitorMode::Same => vec![Job {
            rank: 0,
            count: 1,
            monitors: ranked,
            span: false,
        }],
        MonitorMode::Span => vec![Job {
            rank: 0,
            count: 1,
            span: ranked.len() > 1,
            monitors: ranked,
        }],
        MonitorMode::PerMonitor => {
            let n = ranked.len();
            ranked
                .into_iter()
                .enumerate()
                .map(|(rank, m)| Job {
                    rank,
                    count: n,
                    monitors: vec![m],
                    span: false,
                })
                .collect()
        }
    }
}

/// The pixel sizes an image must suit for a job (the whole canvas for span).
pub fn targets(job: &Job, layout: &Layout) -> Vec<(u32, u32)> {
    if job.span {
        let canvas = layout.canvas();
        let scale = job.monitors.iter().map(|m| m.scale).fold(1.0_f64, f64::max);
        vec![(
            (canvas.w * scale).round() as u32,
            (canvas.h * scale).round() as u32,
        )]
    } else {
        job.monitors.iter().map(|m| m.px_size).collect()
    }
}

/// Whether an image fills every target edge to edge without enlarging
/// (no softness) or extreme cropping.
pub fn suits(dims: (u32, u32), targets: &[(u32, u32)]) -> bool {
    targets.iter().all(|&t| imaging::fills_sharply(dims, t))
}

/// The worst fill quality across targets (for ranking fallbacks).
fn fit_rank(dims: (u32, u32), targets: &[(u32, u32)]) -> f64 {
    targets
        .iter()
        .map(|&t| imaging::fill_quality(dims, t))
        .fold(f64::INFINITY, f64::min)
}

/// Fingerprint of the settings that change what is shown.
pub fn settings_fingerprint(s: &Settings) -> String {
    let key = serde_json::json!({
        "mode": s.monitor_mode,
        "source": s.daily_source,
        "categories": s.categories,
        "sharp_only": s.sharp_only,
        "fit": s.fit,
        "crop": s.crop_position,
    });
    let h = Sha256::digest(key.to_string());
    h[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Thumbnails are kept for this many recent images (the window previews
/// whatever a desktop shows, which may be a few changes old).
const THUMBS_KEPT: usize = 12;

/// How many catalogue steps to try before giving up on a job.
const MAX_TRIES: usize = 8;
/// Originals kept from recent changes: other desktops (Spaces) may still
/// show them, and deleting one would blank that desktop.
const KEEP_RECENT_ROUNDS: usize = 3;

pub struct Engine {
    store: Store,
    http: Http,
    rt: tokio::runtime::Runtime,
    /// When true (menu-bar app), keep using the active cached catalogue for
    /// the current process lifetime so over-the-air updates only activate via
    /// "Restart to update" (or next app launch).
    staged_ota: bool,
}

impl Engine {
    pub fn new(store: Store) -> Result<Self> {
        Self::build(store, false)
    }

    /// Engine for the desktop app: reads the active cached catalogue (plus
    /// custom folders) without swapping it mid-session; OTA updates are staged
    /// separately and applied on restart.
    pub fn new_staged(store: Store) -> Result<Self> {
        Self::build(store, true)
    }

    fn build(store: Store, staged_ota: bool) -> Result<Self> {
        Ok(Self {
            store,
            http: Http::new()?,
            rt: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?,
            staged_ota,
        })
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The active catalogue (fetching a fresh copy when online unless staged OTA
    /// mode is enabled).
    pub fn catalogue(&self) -> Catalogue {
        if self.staged_ota {
            fetch::cached_catalogue(&self.store)
        } else {
            self.rt
                .block_on(fetch::load_catalogue(&self.http, &self.store))
        }
    }

    /// Decide and apply. Must be called on the thread that owns `setter`.
    pub fn run(
        &self,
        setter: &dyn WallpaperSetter,
        req: Request,
        opts: &Options,
    ) -> Result<Outcome> {
        let Some(_lock) = state::try_lock(&self.store)? else {
            return Ok(Outcome::Skipped(
                "another Deep Field process is busy".into(),
            ));
        };
        let now = Utc::now();
        let mut settings = self.store.settings()?;
        if let Some(f) = opts.fit {
            settings.fit = f;
        }
        if let Some(s) = opts.source {
            settings.daily_source = s;
        }
        let layout = setter.layout()?;
        if layout.monitors.is_empty() {
            return Ok(Outcome::Skipped("no screens connected".into()));
        }
        let slot = Slot::now(settings.frequency);
        let slot_id = slot.map(|s| s.id());
        // `today`, Next and friends still work with updates off: use today's date.
        let ordinal = pick_ordinal(slot);
        let daily_like = matches!(settings.frequency, Frequency::Daily | Frequency::Off);

        let mut st = State::load(&self.store);
        if st.manual.as_ref().is_some_and(|m| m.slot != slot_id) {
            st.manual = None;
        }
        let sfp = settings_fingerprint(&settings);
        let lfp = layout.fingerprint();
        let layout_changed = st.applied.as_ref().is_some_and(|a| a.layout_fp != lfp);
        let mut keep_current = false;
        let mut force_fresh_path = false;
        // Next and Random never re-show what is on screen at the press.
        let mut avoid: Vec<String> = Vec::new();
        match &req {
            Request::Scheduled | Request::Restore | Request::Reapply => {
                let reset = st.applied.is_some()
                    && (req == Request::Reapply
                        || (req == Request::Restore && self.was_reset(setter, &layout)));
                if !reset && !layout_changed {
                    if slot.is_none() {
                        return Ok(Outcome::Skipped("automatic changes are off".into()));
                    }
                    if let Some(f) = &st.failure
                        && f.next_at > now
                    {
                        return Ok(Outcome::Deferred(format!(
                            "{} (retrying at {})",
                            f.reason,
                            f.next_at.with_timezone(&chrono::Local).format("%H:%M")
                        )));
                    }
                }
                if let Some(a) = &st.applied {
                    // A frequency change keeps today's image; the new
                    // schedule starts at its next change.
                    let freq_changed = a.frequency.is_some_and(|f| f != settings.frequency);
                    let slot_changed = slot.is_some() && a.slot != slot_id && !freq_changed;
                    let changed = a.settings_fp != sfp || layout_changed;
                    if !slot_changed && !changed && !reset {
                        if freq_changed {
                            st.applied = Some(state::Applied {
                                slot: slot_id.clone(),
                                frequency: Some(settings.frequency),
                                ..a.clone()
                            });
                            st.save(&self.store)?;
                        }
                        return Ok(Outcome::Skipped("already up to date".into()));
                    }
                    if !slot_changed {
                        // Settings or screens changed, or macOS reset a
                        // screen: keep what was showing where it still works.
                        if reset {
                            tracing::info!("putting our wallpaper back");
                        } else {
                            tracing::info!("settings or screens changed; re-applying");
                        }
                        keep_current = true;
                        force_fresh_path = reset || layout_changed;
                    }
                }
            }
            Request::Now => st.manual = None,
            Request::Manual(m) => {
                if matches!(m, Manual::Next { .. } | Manual::Random { .. }) {
                    avoid = self.on_screen();
                }
                st.manual = Some(state::ManualFor {
                    slot: slot_id.clone(),
                    manual: m.clone(),
                });
            }
        }

        let mut jobs = jobs(&layout, settings.monitor_mode);
        // Setting one screen by hand touches only that screen.
        if let Request::Manual(Manual::Image {
            monitor: Some(m), ..
        }) = &req
            && let Some(mon) = layout.monitors.iter().find(|x| &x.id == m)
        {
            jobs = vec![Job {
                rank: 0,
                count: 1,
                monitors: vec![mon.clone()],
                span: false,
            }];
        }
        let ctx = PickCtx {
            settings: &settings,
            ordinal,
            daily_like,
            manual: st.manual.as_ref().map(|m| &m.manual),
        };
        let keep = if keep_current {
            self.current_picks(&jobs, &layout, &settings, st.manual.is_some())
        } else {
            vec![None; jobs.len()]
        };
        let chosen = match self.choose_all(&jobs, &layout, &ctx, &st, &avoid, keep) {
            Ok(c) => c,
            Err(e) => {
                let reason = format!("{e:#}");
                if !opts.dry_run
                    && matches!(
                        req,
                        Request::Scheduled | Request::Restore | Request::Reapply
                    )
                {
                    let attempts = st.failure.as_ref().map_or(0, |f| f.attempts) + 1;
                    let wait = retry_wait(attempts, e.downcast_ref::<SourceError>());
                    let next_at = now
                        .checked_add_signed(wait)
                        .unwrap_or_else(|| now + chrono::Duration::hours(24));
                    st.failure = Some(state::Failure {
                        attempts,
                        next_at,
                        reason: reason.clone(),
                    });
                    st.save(&self.store)?;
                }
                return Ok(Outcome::Deferred(format!(
                    "{reason}; the current wallpaper is unchanged"
                )));
            }
        };

        // An image picked by hand fills the screen from the part the user
        // chose, even if that means enlarging it (Auto would letterbox it).
        let picked = match st.manual.as_ref().map(|m| &m.manual) {
            Some(Manual::Image { id, .. }) => Some(id.as_str()),
            _ => None,
        };
        let shown = self.apply(
            setter,
            &layout,
            &settings,
            &chosen,
            opts.dry_run,
            slot_id.clone(),
            picked,
            force_fresh_path,
        )?;
        if opts.dry_run {
            return Ok(Outcome::Applied(shown));
        }
        st.applied = Some(state::Applied {
            slot: slot_id,
            frequency: Some(settings.frequency),
            settings_fp: sfp,
            layout_fp: lfp,
            at: now,
        });
        st.failure = None;
        st.queue
            .retain(|q| q.frequency == settings.frequency && q.slot > ordinal && q.path.exists());
        st.save(&self.store)?;
        self.cleanup(&st, &chosen)?;

        // Download upcoming images while online, so later slots work offline.
        if let Some(slot) = slot {
            self.prefetch(&jobs, &layout, &settings, slot, &mut st);
            st.save(&self.store)?;
        }
        Ok(Outcome::Applied(shown))
    }

    fn choose_all(
        &self,
        jobs: &[Job],
        layout: &Layout,
        ctx: &PickCtx<'_>,
        st: &State,
        avoid: &[String],
        keep: Vec<Option<Ready>>,
    ) -> Result<Vec<(Job, Ready)>> {
        let mut catalogue: Option<Catalogue> = None; // loaded only if needed
        let mut used: Vec<String> = avoid.to_vec();
        let mut out = Vec::new();
        for (job, kept) in jobs.iter().zip(keep) {
            if let Some(r) = kept.filter(|r| !used.contains(&r.id)) {
                used.push(r.id.clone());
                out.push((job.clone(), r));
                continue;
            }
            let ready = self
                .choose(
                    job,
                    layout,
                    ctx,
                    st,
                    catalogue.get_or_insert_with(|| self.catalogue()),
                    &used,
                )
                .with_context(|| format!("no usable image for screen group {}", job.rank + 1))?;
            used.push(ready.id.clone());
            out.push((job.clone(), ready));
        }
        Ok(out)
    }

    /// The first usable image for a job, in the shared order.
    fn choose(
        &self,
        job: &Job,
        layout: &Layout,
        ctx: &PickCtx<'_>,
        st: &State,
        catalogue: &Catalogue,
        used: &[String],
    ) -> Result<Ready> {
        let targets = targets(job, layout);
        let mut last_err: Option<anyhow::Error> = None;
        let mut try_ready = |r: Result<Ready>, check: bool| -> Option<Ready> {
            match r {
                Ok(r) if used.contains(&r.id) => None,
                Ok(r) if check && !suits(r.dims, &targets) => {
                    tracing::info!(
                        "skipping {} ({}×{}): would look soft on this screen",
                        r.id,
                        r.dims.0,
                        r.dims.1
                    );
                    None
                }
                Ok(r) => Some(r),
                Err(e) => {
                    tracing::info!("skipping: {e:#}");
                    last_err = Some(e);
                    None
                }
            }
        };

        // A one-screen choice leaves the other screens on the schedule.
        let manual = ctx.manual.filter(|m| match m {
            Manual::Image {
                monitor: Some(mon), ..
            } => job.monitors.iter().any(|x| &x.id == mon),
            _ => true,
        });
        // Catalogue steps for this job: (slot, rank, count, step).
        let (base_step, random) = match manual {
            Some(Manual::Image { id, .. }) => {
                // Shown before (e.g. from History): reuse what we know, which
                // also covers Image of the Day items the Library can't find.
                let known = self
                    .store
                    .credit(id)
                    .ok()
                    .flatten()
                    .zip(self.store.image_url(id))
                    .and_then(|(credit, url)| {
                        Some(sources::Candidate {
                            id: id.clone(),
                            credit,
                            image_url: url::Url::parse(&url).ok()?,
                            expected_bytes: None,
                            dims: None,
                        })
                    });
                if let Some(c) = known {
                    return self
                        .rt
                        .block_on(fetch::download(&self.http, &self.store, &c));
                }
                let r = self.rt.block_on(async {
                    let c = fetch::library_candidate(
                        &self.http,
                        id,
                        None,
                        None,
                        SourceKind::ImageLibrary,
                    )
                    .await?;
                    fetch::download(&self.http, &self.store, &c).await
                });
                return r; // an explicit choice is shown even if soft
            }
            Some(Manual::Next { step }) => (*step, None),
            Some(Manual::Random { seed }) => (0, Some(*seed)),
            None => (0, None),
        };

        // The daily source (Image of the Day) leads for the first group.
        if manual.is_none()
            && ctx.daily_like
            && job.rank == 0
            && ctx.settings.daily_source != DailySource::Catalogue
        {
            for c in self.daily_candidates(ctx.settings) {
                let r = self
                    .rt
                    .block_on(fetch::download(&self.http, &self.store, &c));
                if let Some(r) = try_ready(r, true) {
                    return Ok(r);
                }
            }
        }

        let order = catalogue.order(&ctx.settings.categories);
        if order.is_empty() {
            bail!("no images in the selected folders");
        }
        let (pool, sharp_pool) = job_pool(&order, &targets, ctx.settings.sharp_only, job.span);
        if pool.is_empty() {
            bail!("no images in the selected folders are sharp on this screen");
        }
        if !sharp_pool {
            // Nothing fills these screens sharply (only reached in Span mode or
            // when sharp_only is disabled): pick the highest-quality fallback.
            let mut candidates = pool;
            candidates.sort_by(|a, b| {
                fit_rank((b.width, b.height), &targets)
                    .total_cmp(&fit_rank((a.width, a.height), &targets))
            });
            for item in candidates.into_iter().take(MAX_TRIES) {
                if used.contains(&item.nasa_id) {
                    continue;
                }
                tracing::info!(
                    "nothing fills these screens sharply; using the closest, {}",
                    item.nasa_id
                );
                if let Some(r) = try_ready(self.resolve_item(item, st), false) {
                    return Ok(r);
                }
            }
            return Err(
                last_err.unwrap_or_else(|| anyhow!("nothing in the catalogue suits these screens"))
            );
        }
        // Walk the sharp-only shuffled pool so every slot advances cleanly to
        // a distinct sharp image without collapsing onto the same item.
        let mut downloads = 0;
        for k in 0..pool.len() {
            let Some(item) = pick_from_pool(&pool, ctx.ordinal, job, base_step, random, k) else {
                break;
            };
            if used.contains(&item.nasa_id) {
                continue;
            }
            if downloads == MAX_TRIES {
                break;
            }
            downloads += 1;
            let r = self.resolve_item(item, st);
            if let Some(r) = try_ready(r, true) {
                return Ok(r);
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("nothing in the catalogue suits these screens")))
    }

    /// Image of the Day (and APOD when chosen): newest first, with fallbacks.
    fn daily_candidates(&self, settings: &Settings) -> Vec<sources::Candidate> {
        self.rt.block_on(async {
            let mut out = Vec::new();
            if settings.daily_source == DailySource::Apod {
                match fetch::apod_candidate(&self.http, settings.apod_api_key.as_deref()).await {
                    Ok(c) => out.push(c),
                    Err(e) => tracing::warn!("APOD unavailable ({e})"),
                }
            }
            match fetch::iotd_candidates(&self.http).await {
                Ok(mut c) => {
                    c.truncate(3);
                    out.extend(c);
                }
                Err(e) => {
                    tracing::warn!("NASA Image of the Day unavailable ({e}); using the catalogue")
                }
            }
            out
        })
    }

    /// A catalogue item: from the prefetch queue if downloaded, else fetched.
    fn resolve_item(&self, item: &Item, st: &State) -> Result<Ready> {
        if let Some(q) = st
            .queue
            .iter()
            .chain(&st.ready)
            .find(|q| q.id == item.nasa_id && q.path.exists())
        {
            return Ok(Ready {
                id: q.id.clone(),
                credit: q.credit.clone(),
                path: q.path.clone(),
                dims: q.dims,
            });
        }
        self.rt.block_on(async {
            let c = fetch::library_candidate(
                &self.http,
                &item.nasa_id,
                Some((&item.title, &item.credit)),
                Some((item.width, item.height)),
                SourceKind::Catalogue,
            )
            .await?;
            fetch::download(&self.http, &self.store, &c).await
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply(
        &self,
        setter: &dyn WallpaperSetter,
        layout: &Layout,
        settings: &Settings,
        chosen: &[(Job, Ready)],
        dry_run: bool,
        slot: Option<String>,
        picked: Option<&str>,
        fresh_alias: bool,
    ) -> Result<Vec<Shown>> {
        let mut shown = Vec::new();
        let mut sets: Vec<(usize, AppliedRender, Scaling)> = Vec::new();
        let mut rounds: Vec<HistoryEntry> = Vec::new();
        let now = Utc::now();
        for (round_idx, (job, ready)) in chosen.iter().enumerate() {
            let mut s = Shown {
                id: ready.id.clone(),
                credit: ready.credit.clone(),
                screens: Vec::new(),
                warnings: Vec::new(),
            };
            let mut renders = Vec::new();
            if job.span {
                for (m, path) in self.render_span(job, layout, settings, ready, dry_run)? {
                    s.screens.push((m.id.clone(), m.px_size, "span".into()));
                    renders.push((
                        AppliedRender {
                            monitor: m.id.clone(),
                            path,
                        },
                        Scaling::Fill,
                    ));
                }
            } else {
                // A chosen focus other than the centre needs a cropped copy
                // per screen (macOS's own Fill always centres).
                let focus = self
                    .store
                    .focus(&ready.id)
                    .filter(|f| (f.0 - 0.5).abs() > 0.01 || (f.1 - 0.5).abs() > 0.01);
                let mut decoded = None;
                let fit_mode = match settings.fit {
                    FitMode::Auto if picked == Some(ready.id.as_str()) => FitMode::Fill,
                    other => other,
                };
                for m in &job.monitors {
                    let d = imaging::choose_fit(ready.dims, m.px_size, fit_mode);
                    let scaling = match d.fit {
                        Fit::Fill => Scaling::Fill,
                        Fit::FitBlur => Scaling::Fit,
                        Fit::Center => Scaling::Center,
                    };
                    if let Some(w) = d.warning {
                        s.warnings.push(w);
                    }
                    s.screens
                        .push((m.id.clone(), m.px_size, format!("{scaling:?}")));
                    let path = match focus {
                        Some(f) if scaling == Scaling::Fill && !dry_run => {
                            if decoded.is_none() {
                                let src = imaging::Dimensions {
                                    width: ready.dims.0,
                                    height: ready.dims.1,
                                };
                                let need =
                                    imaging::decode_long_side_for(src, &targets(job, layout));
                                decoded = Some(imaging::decode_scaled(&ready.path, need)?);
                            }
                            let img = decoded.as_ref().expect("decoded above");
                            let crop = imaging::geometry::fill_crop_focus(
                                (f64::from(img.width()), f64::from(img.height())),
                                (f64::from(m.px_size.0), f64::from(m.px_size.1)),
                                f,
                            );
                            let out = imaging::resize_region(img, crop, m.px_size)?;
                            self.store
                                .save_render(&m.id, m.px_size, &imaging::encode_png(&out)?)?
                        }
                        _ => ready.path.clone(),
                    };
                    renders.push((
                        AppliedRender {
                            monitor: m.id.clone(),
                            path,
                        },
                        scaling,
                    ));
                }
            }
            if !dry_run && fresh_alias {
                for (r, _) in &mut renders {
                    r.path = self.store.reapply_alias(&r.path, &r.monitor)?;
                }
            }
            rounds.push(HistoryEntry {
                applied_at: now,
                slot: slot.clone(),
                image_id: ready.id.clone(),
                renders: renders.iter().map(|(r, _)| r.clone()).collect(),
            });
            for (r, scaling) in renders {
                sets.push((round_idx, r, scaling));
            }
            shown.push(s);
        }
        if dry_run {
            return Ok(shown);
        }
        let mut applied_sets: Vec<(usize, AppliedRender, Scaling)> = Vec::new();
        let mut last_gone: Option<anyhow::Error> = None;
        for (round_idx, r, scaling) in sets {
            match setter.set(&r.monitor, &r.path, scaling) {
                Ok(()) => applied_sets.push((round_idx, r, scaling)),
                Err(WallpaperError::MonitorGone(id)) => {
                    tracing::info!("screen {} disconnected mid-apply; skipping", short(&id));
                    last_gone = Some(WallpaperError::MonitorGone(id.clone()).into());
                }
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("setting the wallpaper on {}", short(&r.monitor))
                    });
                }
            }
        }
        if applied_sets.is_empty()
            && let Some(e) = last_gone
        {
            return Err(e);
        }
        confirm(&self.store, setter, &mut applied_sets);
        // Reflect any fresh retry path chosen by `confirm` in the history entry.
        for (round_idx, r, _) in &applied_sets {
            if let Some(entry) = rounds.get_mut(*round_idx)
                && let Some(existing) = entry.renders.iter_mut().find(|x| x.monitor == r.monitor)
            {
                existing.path = r.path.clone();
            }
        }
        for ((_, ready), entry) in chosen.iter().zip(&rounds) {
            self.store.save_credit(&ready.id, &ready.credit)?;
            self.store.append_history(entry)?;
            self.save_thumb(ready);
        }
        Ok(shown)
    }

    /// Slice one image across the job's monitors (Fill over the whole canvas).
    fn render_span(
        &self,
        job: &Job,
        layout: &Layout,
        settings: &Settings,
        ready: &Ready,
        dry_run: bool,
    ) -> Result<Vec<(Monitor, PathBuf)>> {
        let targets = targets(job, layout);
        let src = imaging::Dimensions {
            width: ready.dims.0,
            height: ready.dims.1,
        };
        let decoded =
            imaging::decode_scaled(&ready.path, imaging::decode_long_side_for(src, &targets))?;
        let sub = Layout {
            monitors: job.monitors.clone(),
        };
        let slices = imaging::geometry::span_fill(
            (f64::from(decoded.width()), f64::from(decoded.height())),
            &sub,
            settings.crop_position.clamp(0.0, 1.0),
        );
        let mut out = Vec::new();
        for slice in slices {
            let m = job
                .monitors
                .iter()
                .find(|m| m.id == slice.monitor)
                .expect("slice for a known monitor")
                .clone();
            let path = if dry_run {
                PathBuf::new()
            } else {
                let img = imaging::resize_region(&decoded, slice.src, slice.px_size)?;
                self.store
                    .save_render(&m.id, slice.px_size, &imaging::encode_png(&img)?)?
            };
            out.push((m, path));
        }
        Ok(out)
    }

    /// Delete what is no longer needed: old originals, unused span renders,
    /// old re-apply aliases, and macOS's own old wallpaper copies.
    fn cleanup(&self, st: &State, chosen: &[(Job, Ready)]) -> Result<()> {
        let history = self.store.history()?;
        let mut keep: Vec<PathBuf> = chosen.iter().map(|(_, r)| r.path.clone()).collect();
        let mut rounds: Vec<DateTime<Utc>> = Vec::new();
        for e in history.iter().rev() {
            if !rounds.contains(&e.applied_at) {
                if rounds.len() == KEEP_RECENT_ROUNDS {
                    break;
                }
                rounds.push(e.applied_at);
            }
            keep.extend(e.renders.iter().map(|r| r.path.clone()));
            // Keep the underlying original even when history points to a
            // cropped render or a re-apply hardlink alias.
            if let Some(orig) = self.store.find_original(&e.image_id) {
                keep.push(orig);
            }
        }
        keep.extend(st.queue.iter().chain(&st.ready).map(|q| q.path.clone()));
        self.store.prune_originals(&keep)?;
        // Screen-sized copies (span slices, off-centre crops): keep only what
        // recent changes still show; drop the folder when nothing is left.
        let renders = self.store.renders_dir();
        if renders.exists() {
            self.store.prune_renders(&keep, 0, Duration::ZERO)?;
            let _ = std::fs::remove_dir(&renders); // only succeeds when empty
        }
        let _ = self.store.prune_active(&keep);
        // Thumbnails only for recent images.
        let mut ids: Vec<String> = Vec::new();
        for e in history.iter().rev() {
            if !ids.contains(&e.image_id) {
                ids.push(e.image_id.clone());
                if ids.len() == THUMBS_KEPT {
                    break;
                }
            }
        }
        let _ = self.store.prune_thumbs(&ids);
        let pruned = wallpaper::system_cache::prune_default();
        if pruned.files > 0 {
            tracing::info!(
                "cleared {} old macOS wallpaper copies ({} MB)",
                pruned.files,
                pruned.bytes / 1_000_000
            );
        }
        Ok(())
    }

    /// The original image file for a history entry (handles direct originals,
    /// cropped/spanned renders, and hardlinked `active/` aliases).
    fn original_for_entry(&self, entry: &HistoryEntry) -> Option<PathBuf> {
        let renders = self.store.renders_dir();
        let active = self.store.active_dir();
        if let Some(p) = entry.renders.iter().find_map(|r| {
            (!r.path.starts_with(&renders) && !r.path.starts_with(&active) && r.path.is_file())
                .then(|| r.path.clone())
        }) {
            return Some(p);
        }
        self.store.find_original(&entry.image_id)
    }

    /// For each job, the image already on its screens, if it can stay:
    /// the original is still on disk, it is still in the selected
    /// categories (for automatic picks), and it suits the screens (or was
    /// chosen by hand).
    fn current_picks(
        &self,
        jobs: &[Job],
        layout: &Layout,
        settings: &Settings,
        manual: bool,
    ) -> Vec<Option<Ready>> {
        let history = self.store.history().unwrap_or_default();
        let catalogue = fetch::cached_catalogue(&self.store);
        let all = catalogue.order(&[]);
        let allowed = catalogue.order(&settings.categories);
        let single_job = jobs.len() == 1;
        jobs.iter()
            .map(|job| {
                // Prefer the most recent entry applied to one of this job's
                // monitors (survives single-screen manual sets and unplugs).
                let matched = history.iter().rev().find_map(|e| {
                    let hits_monitor = e
                        .renders
                        .iter()
                        .any(|r| job.monitors.iter().any(|m| m.id == r.monitor));
                    if !hits_monitor {
                        return None;
                    }
                    Some((e, self.original_for_entry(e)?))
                });
                // In Same / Span mode, a clamshell swap (external <-> built-in)
                // replaces the monitor UUID completely: fall back to the most
                // recent image rather than losing the wallpaper.
                let (entry, path) = matched.or_else(|| {
                    single_job.then(|| {
                        history
                            .iter()
                            .rev()
                            .find_map(|e| Some((e, self.original_for_entry(e)?)))
                    })?
                })?;
                let id = &entry.image_id;
                let in_catalogue = all.iter().any(|i| &i.nasa_id == id);
                if !manual && in_catalogue && !allowed.iter().any(|i| &i.nasa_id == id) {
                    return None;
                }
                let dims = imaging::probe(&path).ok()?.tuple();
                if !manual && settings.sharp_only && !suits(dims, &targets(job, layout)) {
                    return None;
                }
                let credit = self.store.credit(id).ok().flatten()?;
                Some(Ready {
                    id: id.clone(),
                    credit,
                    path,
                    dims,
                })
            })
            .collect()
    }

    /// Whether any screen shows something we never set — or a file that was
    /// deleted or is a directory (which causes macOS to fall back to its own
    /// default wallpaper).
    fn was_reset(&self, setter: &dyn WallpaperSetter, layout: &Layout) -> bool {
        let history = self.store.history().unwrap_or_default();
        layout.monitors.iter().any(|m| {
            let Some(path) = setter.current(&m.id).ok().flatten() else {
                return true;
            };
            !path.exists() || path.is_dir() || images_showing(&history, &[path]).is_empty()
        })
    }

    /// Periodic safety check for the menu-bar app: returns true when Deep Field
    /// has already set a wallpaper and either the connected display layout
    /// changed since our last apply, or macOS reverted any screen to a built-in
    /// Apple wallpaper / missing file. Leaves a user's own custom photo alone.
    pub fn needs_safety_restore(&self, setter: &dyn WallpaperSetter) -> bool {
        let st = State::load(&self.store);
        let Some(applied) = st.applied else {
            return false;
        };
        let Ok(layout) = setter.layout() else {
            return false;
        };
        if layout.monitors.is_empty() {
            return false;
        }
        if applied.layout_fp != layout.fingerprint() {
            return true;
        }
        layout.monitors.iter().any(|m| match setter.current(&m.id) {
            Ok(Some(p)) => is_system_default_path(&p),
            Ok(None) => true,
            Err(_) => false,
        })
    }

    /// A small preview for History (best effort; once per image).
    fn save_thumb(&self, ready: &Ready) {
        if self.store.thumb_path(&ready.id).exists() {
            return;
        }
        let r = imaging::decode_scaled(&ready.path, 480)
            .map_err(anyhow::Error::from)
            .and_then(|img| Ok(imaging::encode_jpeg(&img, 80)?))
            .and_then(|jpg| Ok(self.store.save_thumb(&ready.id, &jpg)?));
        if let Err(e) = r {
            tracing::info!("no thumbnail for {}: {e:#}", ready.id);
        }
    }

    /// Image ids shown by the last change.
    fn on_screen(&self) -> Vec<String> {
        let history = self.store.history().unwrap_or_default();
        let last = history.last().map(|e| e.applied_at);
        history
            .iter()
            .filter(|e| Some(e.applied_at) == last)
            .map(|e| e.image_id.clone())
            .collect()
    }

    /// Download what the next Next and Random presses will show, so they
    /// apply instantly. Best effort: call after `run`, off the UI's critical
    /// path. Holds the lock while downloading.
    pub fn prepare(&self, setter: &dyn WallpaperSetter) -> Result<()> {
        let Some(_lock) = state::try_lock(&self.store)? else {
            return Ok(());
        };
        let settings = self.store.settings()?;
        let layout = setter.layout()?;
        if layout.monitors.is_empty() {
            return Ok(());
        }
        let slot = Slot::now(settings.frequency);
        let slot_id = slot.map(|s| s.id());
        let ordinal = pick_ordinal(slot);
        let mut st = State::load(&self.store);
        let next_step = match st.manual.as_ref().filter(|m| m.slot == slot_id) {
            Some(state::ManualFor {
                manual: Manual::Next { step },
                ..
            }) => step + 1,
            _ => 1,
        };
        let seed = Utc::now().timestamp_nanos_opt().unwrap_or_default() as u64;
        let catalogue = self.catalogue();
        let order = catalogue.order(&settings.categories);
        let jobs = jobs(&layout, settings.monitor_mode);
        let on_screen = self.on_screen();
        let plan = |base_step: usize, random: Option<u64>| -> Vec<(usize, Item)> {
            let mut used: Vec<&str> = on_screen.iter().map(String::as_str).collect();
            let mut out = Vec::new();
            for job in &jobs {
                let targets = targets(job, &layout);
                let (pool, sharp_pool) = job_pool(&order, &targets, settings.sharp_only, job.span);
                if !sharp_pool || pool.is_empty() {
                    continue;
                }
                let found = (0..pool.len())
                    .map_while(|k| pick_from_pool(&pool, ordinal, job, base_step, random, k))
                    .find(|i| !used.contains(&i.nasa_id.as_str()));
                if let Some(i) = found {
                    used.push(&i.nasa_id);
                    out.push((job.rank, i.clone()));
                }
            }
            out
        };
        let wanted: Vec<(usize, Item)> = plan(next_step, None)
            .into_iter()
            .chain(plan(0, Some(seed)))
            .collect();

        let mut ready = Vec::new();
        let mut missing = Vec::new();
        for (rank, item) in wanted {
            match st
                .queue
                .iter()
                .chain(&st.ready)
                .find(|q| q.id == item.nasa_id && q.path.exists())
            {
                Some(q) => ready.push(state::Queued { rank, ..q.clone() }),
                None => missing.push((rank, item)),
            }
        }
        // Both downloads at once: the Next and Random images.
        let fetched = self.rt.block_on(async {
            let tasks = missing.iter().map(|(rank, item)| async move {
                let c = fetch::library_candidate(
                    &self.http,
                    &item.nasa_id,
                    Some((&item.title, &item.credit)),
                    Some((item.width, item.height)),
                    SourceKind::Catalogue,
                )
                .await?;
                let r = fetch::download(&self.http, &self.store, &c).await?;
                anyhow::Ok((*rank, r))
            });
            futures_util::future::join_all(tasks).await
        });
        for f in fetched {
            match f {
                Ok((rank, r)) => ready.push(state::Queued {
                    frequency: settings.frequency,
                    slot: 0,
                    rank,
                    id: r.id,
                    credit: r.credit,
                    path: r.path,
                    dims: r.dims,
                }),
                Err(e) => tracing::info!("could not get the next image ready: {e:#}"),
            }
        }
        st.ready = ready;
        st.random_seed = Some(seed);
        st.save(&self.store)
    }

    /// Download the next few catalogue images. Best effort: stops quietly
    /// when offline.
    fn prefetch(
        &self,
        jobs: &[Job],
        layout: &Layout,
        settings: &Settings,
        slot: Slot,
        st: &mut State,
    ) {
        let depth = match settings.frequency {
            Frequency::Daily => settings.queue_depth.min(1),
            _ => settings.queue_depth,
        };
        if depth == 0 {
            return;
        }
        let catalogue = fetch::cached_catalogue(&self.store);
        let order = catalogue.order(&settings.categories);
        let daily_like = settings.frequency == Frequency::Daily;
        for ahead in 1..=depth as i64 {
            let ordinal = slot.ordinal + ahead;
            for job in jobs {
                // Tomorrow's Image of the Day isn't known yet.
                if daily_like && job.rank == 0 && settings.daily_source != DailySource::Catalogue {
                    continue;
                }
                if st.queue.iter().any(|q| {
                    q.frequency == settings.frequency && q.slot == ordinal && q.rank == job.rank
                }) {
                    continue;
                }
                let targets = targets(job, layout);
                let (pool, sharp_pool) = job_pool(&order, &targets, settings.sharp_only, job.span);
                if !sharp_pool || pool.is_empty() {
                    continue;
                }
                let Some(item) = pick_from_pool(&pool, ordinal, job, 0, None, 0) else {
                    continue;
                };
                match self.resolve_item(item, st) {
                    Ok(r) => st.queue.push(state::Queued {
                        frequency: settings.frequency,
                        slot: ordinal,
                        rank: job.rank,
                        id: r.id,
                        credit: r.credit,
                        path: r.path,
                        dims: r.dims,
                    }),
                    Err(e) => {
                        tracing::info!("prefetch stopped: {e:#}");
                        return;
                    }
                }
            }
        }
    }
}

struct PickCtx<'a> {
    settings: &'a Settings,
    ordinal: i64,
    daily_like: bool,
    manual: Option<&'a Manual>,
}

/// The catalogue ordinal for picks: the slot's, or today's date when
/// automatic changes are off (so Next and friends still work).
fn pick_ordinal(slot: Option<Slot>) -> i64 {
    slot.or_else(|| Slot::now(Frequency::Daily))
        .map_or(0, |s| s.ordinal)
}

/// Filter a shuffled catalogue order to images that fill every screen in
/// `targets` sharply. Returning the sharp-only slice lets rotation advance
/// through every sharp image in a folder without repeating after runs of
/// non-sharp items.
pub(crate) fn job_pool<'c>(
    order: &[&'c Item],
    targets: &[(u32, u32)],
    sharp_only: bool,
    span: bool,
) -> (Vec<&'c Item>, bool) {
    let sharp: Vec<&Item> = order
        .iter()
        .copied()
        .filter(|i| suits((i.width, i.height), targets))
        .collect();
    if !sharp.is_empty() {
        return (sharp, true);
    }
    if sharp_only && !span {
        return (Vec::new(), true);
    }
    (order.to_vec(), false)
}

/// The `k`-th candidate from a job's pool: stepping cleanly through the
/// deterministic order for scheduled/Next slots, or from a random seed.
pub(crate) fn pick_from_pool<'c>(
    pool: &[&'c Item],
    ordinal: i64,
    job: &Job,
    base_step: usize,
    random: Option<u64>,
    k: usize,
) -> Option<&'c Item> {
    if pool.is_empty() {
        return None;
    }
    let idx = match random {
        Some(seed) => {
            (seed as usize)
                .wrapping_add(job.rank * 7919)
                .wrapping_add(k)
                % pool.len()
        }
        None => {
            let step = base_step * job.count + k;
            (ordinal * job.count.max(1) as i64 + job.rank as i64 + step as i64)
                .rem_euclid(pool.len() as i64) as usize
        }
    };
    Some(pool[idx])
}

/// Whether a wallpaper path reported by macOS looks like a built-in Apple
/// default wallpaper, a folder, or a missing file.
pub fn is_system_default_path(path: &std::path::Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("/System/Library/")
        || s.starts_with("/Library/Desktop Pictures/")
        || path.is_dir()
        || !path.exists()
}

/// macOS sometimes applies wallpapers late (or silently ignores a cached URL on
/// recent macOS releases): read back and retry once with a fresh alias path,
/// warning rather than failing.
fn confirm(
    store: &Store,
    setter: &dyn WallpaperSetter,
    sets: &mut [(usize, AppliedRender, Scaling)],
) {
    for (_, r, scaling) in sets {
        let shows = |expected: &std::path::Path| {
            setter
                .current(&r.monitor)
                .ok()
                .flatten()
                .is_some_and(|p| same_file(&p, expected))
        };
        // Poll briefly: usually confirmed at once, sometimes ~0.1-0.5 s later.
        let ok = (0..20).any(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            shows(&r.path)
        });
        if !ok {
            let retry_path = store
                .reapply_alias(&r.path, &r.monitor)
                .unwrap_or_else(|_| r.path.clone());
            if setter.set(&r.monitor, &retry_path, *scaling).is_ok() {
                std::thread::sleep(Duration::from_millis(500));
                if shows(&retry_path) {
                    r.path = retry_path;
                    continue;
                }
            }
            tracing::warn!(
                "macOS hasn't confirmed the new wallpaper on {} yet; it may appear shortly",
                short(&r.monitor)
            );
        }
    }
}

/// Which of our images are showing, given the files macOS reports for each
/// screen of the current desktop (in screen order, without repeats).
/// Files we didn't set are ignored.
pub fn images_showing(history: &[HistoryEntry], current: &[PathBuf]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for path in current {
        let hit = history
            .iter()
            .rev()
            .find(|e| e.renders.iter().any(|r| same_file(&r.path, path)));
        if let Some(e) = hit
            && !ids.contains(&e.image_id)
        {
            ids.push(e.image_id.clone());
        }
    }
    ids
}

pub fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

pub fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// Compute the retry delay after a failure, clamping any server-supplied
/// `Retry-After` to [`sources::http::MAX_RETRY_AFTER_SECS`] so an oversized
/// header can neither panic `chrono` nor lock out scheduled updates.
pub(crate) fn retry_wait(attempts: u32, source_err: Option<&SourceError>) -> chrono::Duration {
    let mut wait = state::backoff(attempts);
    if let Some(SourceError::RateLimited { retry_after_secs }) = source_err {
        let clamped = (*retry_after_secs).min(sources::http::MAX_RETRY_AFTER_SECS);
        if let Some(d) = chrono::Duration::try_seconds(clamped as i64) {
            wait = wait.max(d);
        }
    }
    wait
}

#[cfg(test)]
mod tests;
