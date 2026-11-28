//! `wallpapers`: command-line front end for NASA Wallpapers (unofficial).
//!
//! AppKit must be used from the main thread, so `main` owns the wallpaper
//! setter and drives async network work with a current-thread runtime.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use clap::{Parser, Subcommand, ValueEnum};
use display::Layout;
use imaging::{FitMode, decode_long_side_for, decode_scaled, probe};
use scheduler::{Frequency, Slot};
use sha2::{Digest, Sha256};
use sources::catalogue::{CATALOGUE_URL, Catalogue};
use sources::{Candidate, Http, SourceError, SourceKind, apod, image_library, iotd, validate};
use store::{AppliedRender, DailySource, HistoryEntry, Store};
use url::Url;
use wallpaper::WallpaperSetter;

const DISCLAIMER: &str = "Imagery from NASA. Not affiliated with or endorsed by NASA.";

#[derive(Parser)]
#[command(name = "wallpapers", version, about = "NASA Wallpapers (unofficial): wallpapers from NASA imagery.", after_help = DISCLAIMER)]
struct Cli {
    /// Show progress details.
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set today's wallpaper (NASA Image of the Day by default).
    Today {
        /// Where today's image comes from (defaults to your settings).
        #[arg(long, value_enum)]
        source: Option<SourceArg>,
        #[command(flatten)]
        render: RenderArgs,
        /// Render and report, but don't change the wallpaper.
        #[arg(long)]
        dry_run: bool,
    },
    /// Set a specific NASA Image Library image, e.g. `wallpapers set PIA14417`.
    Set {
        nasa_id: String,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(long)]
        dry_run: bool,
    },
    /// List monitors with their ids, positions and pixel sizes.
    Monitors {
        #[arg(long)]
        json: bool,
    },
    /// Check each screen still shows what we last set (exit code 3 if not).
    Verify,
    /// Print the credit for the current wallpaper.
    Credit,
    /// Show which catalogue image a slot picks (same for everyone).
    Pick {
        /// Slot ordinal (defaults to today's daily slot).
        #[arg(long)]
        slot: Option<i64>,
        /// Comma-separated category ids (default: all).
        #[arg(long, value_delimiter = ',')]
        categories: Vec<String>,
    },
}

#[derive(clap::Args, Clone)]
struct RenderArgs {
    /// How to fit the image (defaults to your settings: auto).
    #[arg(long, value_enum)]
    fit: Option<FitArg>,
    /// Crop position for Fill: 0 = top/left, 0.5 = centre, 1 = bottom/right.
    #[arg(long)]
    crop: Option<f64>,
    /// Also write the rendered PNGs to this directory.
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum SourceArg {
    Iotd,
    Catalogue,
    Apod,
}

#[derive(Clone, Copy, ValueEnum)]
enum FitArg {
    Auto,
    Fill,
    FitBlur,
    Center,
}

impl From<FitArg> for FitMode {
    fn from(f: FitArg) -> Self {
        match f {
            FitArg::Auto => FitMode::Auto,
            FitArg::Fill => FitMode::Fill,
            FitArg::FitBlur => FitMode::FitBlur,
            FitArg::Center => FitMode::Center,
        }
    }
}

fn main() {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(if cli.verbose {
            "info"
        } else {
            "warn"
        }))
        .with_target(false)
        .without_time()
        .init();
    match run(cli) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    }
}

fn run(cli: Cli) -> Result<i32> {
    let store = Store::open_default()?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match cli.command {
        Command::Monitors { json } => {
            let layout = setter()?.layout()?;
            print_monitors(&layout, json)?;
        }
        Command::Today {
            source,
            render,
            dry_run,
        } => {
            let settings = store.settings()?;
            let source = source.map_or(settings.daily_source, |s| match s {
                SourceArg::Iotd => DailySource::ImageOfTheDay,
                SourceArg::Catalogue => DailySource::Catalogue,
                SourceArg::Apod => DailySource::Apod,
            });
            let http = Http::new()?;
            let candidates = rt.block_on(todays_candidates(&http, &store, source, &settings))?;
            let slot = Slot::now(Frequency::Daily).map(|s| s.id());
            apply(&rt, &http, &store, candidates, &render, dry_run, slot)?;
        }
        Command::Set {
            nasa_id,
            render,
            dry_run,
        } => {
            let http = Http::new()?;
            let cand = rt.block_on(library_candidate(
                &http,
                &nasa_id,
                None,
                None,
                None,
                SourceKind::ImageLibrary,
            ))?;
            apply(&rt, &http, &store, vec![cand], &render, dry_run, None)?;
        }
        Command::Verify => return verify(&store),
        Command::Credit => match store.last_applied()? {
            Some(h) => match store.credit(&h.image_id)? {
                Some(c) => print_credit(&c),
                None => println!("No credit stored for {}", h.image_id),
            },
            None => println!("No wallpaper has been set yet. Try `wallpapers today`."),
        },
        Command::Pick { slot, categories } => {
            let http = Http::new()?;
            let cat = rt.block_on(load_catalogue(&http, &store));
            let slot = slot.unwrap_or_else(|| Slot::now(Frequency::Daily).map_or(0, |s| s.ordinal));
            match cat.pick(&categories, slot, 0, 1, 0) {
                Some(i) => println!(
                    "slot {slot} (catalogue v{}): {} — {} — {} ({}×{})",
                    cat.version, i.nasa_id, i.title, i.credit, i.width, i.height
                ),
                None => println!("no images in those categories"),
            }
        }
    }
    Ok(0)
}

fn setter() -> Result<Box<dyn WallpaperSetter>> {
    wallpaper::platform_setter().context("cannot access the desktop")
}

// ---------- choosing an image ----------

async fn todays_candidates(
    http: &Http,
    store: &Store,
    source: DailySource,
    settings: &store::Settings,
) -> Result<Vec<Candidate>> {
    let mut out = Vec::new();
    if source == DailySource::Apod {
        match apod_candidate(http, settings.apod_api_key.as_deref()).await {
            Ok(c) => out.push(c),
            Err(e) => eprintln!("APOD unavailable ({e}); using the next source."),
        }
    }
    if matches!(source, DailySource::ImageOfTheDay | DailySource::Apod) {
        match iotd_candidates(http).await {
            Ok(mut c) => {
                c.truncate(3); // today's, plus a couple of recent fallbacks
                out.extend(c);
            }
            Err(e) => eprintln!("NASA Image of the Day unavailable ({e}); using the catalogue."),
        }
    }
    // The catalogue is always the last resort (and the only source in Catalogue mode).
    let cat = load_catalogue(http, store).await;
    let slot = Slot::now(Frequency::Daily).map_or(0, |s| s.ordinal);
    for offset in 0..3 {
        if let Some(item) = cat.pick(&settings.categories, slot, 0, 1, offset) {
            match library_candidate(
                http,
                &item.nasa_id,
                Some(&item.title),
                Some(&item.credit),
                Some((item.width, item.height)),
                SourceKind::Catalogue,
            )
            .await
            {
                Ok(c) => out.push(c),
                Err(e) => tracing::info!("catalogue item {} unavailable: {e}", item.nasa_id),
            }
            if out.len() >= 4 {
                break;
            }
        }
    }
    if out.is_empty() {
        bail!("no image source is reachable; the current wallpaper is unchanged");
    }
    Ok(out)
}

async fn iotd_candidates(http: &Http) -> Result<Vec<Candidate>, SourceError> {
    let xml = http
        .get_text(&Url::parse(iotd::FEED_URL).expect("valid"))
        .await?;
    Ok(iotd::candidates(&iotd::parse_feed(&xml)?))
}

async fn apod_candidate(http: &Http, key: Option<&str>) -> Result<Candidate, SourceError> {
    let url = Url::parse_with_params(apod::API, [("api_key", key.unwrap_or(apod::DEMO_KEY))])
        .expect("valid");
    let json = http.get_text(&url).await?;
    apod::parse(&json)?
        .first()
        .ok_or_else(|| SourceError::Parse("empty APOD response".into()))?
        .to_candidate()
}

async fn library_candidate(
    http: &Http,
    nasa_id: &str,
    title: Option<&str>,
    credit: Option<&str>,
    dims: Option<(u32, u32)>,
    kind: SourceKind,
) -> Result<Candidate, SourceError> {
    let assets = image_library::parse_assets(
        &http
            .get_text(
                &Url::parse(&format!("{}/asset/{nasa_id}", image_library::API)).expect("valid"),
            )
            .await?,
    )?;
    let image_url = assets
        .best()
        .cloned()
        .ok_or_else(|| SourceError::Rejected(format!("{nasa_id} has no full-size image")))?;
    validate::check_url(&image_url)?;
    let (title, credit) = match (title, credit) {
        (Some(t), Some(c)) => (t.to_owned(), c.to_owned()),
        _ => {
            // Look up title and credit from search when not given.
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

async fn load_catalogue(http: &Http, store: &Store) -> Catalogue {
    let path = store.catalogue_path();
    match http
        .get_text(&Url::parse(CATALOGUE_URL).expect("valid"))
        .await
        .ok()
        .and_then(|t| Catalogue::parse(&t).ok().map(|c| (t, c)))
    {
        Some((text, cat)) => {
            let _ = store::write_atomic(&path, text.as_bytes());
            cat
        }
        None => std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| Catalogue::parse(&t).ok())
            .unwrap_or_else(|| {
                tracing::info!("using the built-in catalogue");
                Catalogue::embedded()
            }),
    }
}

// ---------- applying ----------

fn apply(
    rt: &tokio::runtime::Runtime,
    http: &Http,
    store: &Store,
    candidates: Vec<Candidate>,
    args: &RenderArgs,
    dry_run: bool,
    slot: Option<String>,
) -> Result<()> {
    let settings = store.settings()?;
    let fit_mode = args.fit.map_or(settings.fit, FitMode::from);
    let crop = args.crop.unwrap_or(settings.crop_position).clamp(0.0, 1.0);
    let setter = setter()?;
    let layout = setter.layout()?;

    // Download the first candidate that turns out to be a usable image.
    let (cand, original, dims) = rt.block_on(async {
        let mut last_err = None;
        for c in candidates {
            match fetch(http, store, &c).await {
                Ok((path, dims)) => return Ok((c, path, dims)),
                Err(e) => {
                    eprintln!("Skipping \"{}\": {e}", c.credit.title);
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.map_or_else(
            || anyhow::anyhow!("no candidates"),
            |e| anyhow::anyhow!("no usable image ({e})"),
        ))
    })?;

    // Decode once, at the size the most demanding monitor needs.
    let targets: Vec<(u32, u32)> = layout.monitors.iter().map(|m| m.px_size).collect();
    let decode_px = decode_long_side_for(dims, &targets);
    tracing::info!(
        "decoding {}×{} at long side {decode_px}",
        dims.width,
        dims.height
    );
    let decoded = decode_scaled(&original, decode_px)?;

    let mut renders = Vec::new();
    println!(
        "{}",
        if dry_run {
            "Would show:"
        } else {
            "Now showing:"
        }
    );
    for m in &layout.monitors {
        let decision = imaging::choose_fit(dims.tuple(), m.px_size, fit_mode);
        let seed = seed_for(&cand.id, m.px_size);
        let img = imaging::render(&decoded, m.px_size, decision.fit, crop, seed)?;
        let png = imaging::encode_png(&img)?;
        let path = store.save_render(&m.id, m.px_size, &png)?;
        if let Some(out) = &args.out {
            std::fs::create_dir_all(out)?;
            std::fs::copy(&path, out.join(path.file_name().expect("file name")))?;
        }
        println!(
            "  {} {}×{}: {:?}{}",
            short(&m.id),
            m.px_size.0,
            m.px_size.1,
            decision.fit,
            decision
                .warning
                .map(|w| format!(" (warning: {w})"))
                .unwrap_or_default()
        );
        renders.push(AppliedRender {
            monitor: m.id.clone(),
            path,
        });
    }

    if !dry_run {
        for r in &renders {
            setter
                .set(&r.monitor, &r.path)
                .with_context(|| format!("setting wallpaper on {}", short(&r.monitor)))?;
        }
        confirm(setter.as_ref(), &renders);
        store.save_credit(&cand.id, &cand.credit)?;
        store.append_history(&HistoryEntry {
            applied_at: Utc::now(),
            slot,
            image_id: cand.id.clone(),
            renders: renders.clone(),
        })?;
        // Keep only the current original; never delete a render that is on screen.
        store.prune_originals(std::slice::from_ref(&original))?;
        let in_use: Vec<PathBuf> = renders.iter().map(|r| r.path.clone()).collect();
        store.prune_renders(&in_use, 6, Duration::from_secs(24 * 3600))?;
    }
    print_credit(&cand.credit);
    Ok(())
}

/// Download (or reuse) the original and check it is a usable size.
async fn fetch(
    http: &Http,
    store: &Store,
    c: &Candidate,
) -> Result<(PathBuf, imaging::Dimensions)> {
    let path = store.original_path(&c.id, c.image_url.path());
    if !path.exists() {
        tracing::info!("downloading {}", c.image_url);
        http.download(&c.image_url, &path, validate::MAX_DOWNLOAD_BYTES)
            .await?;
    }
    let dims = match probe(&path) {
        Ok(d) => d,
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            return Err(e.into());
        }
    };
    if let Err(e) = validate::check_dimensions(dims.width, dims.height) {
        let _ = std::fs::remove_file(&path);
        return Err(e.into());
    }
    Ok((path, dims))
}

/// macOS sometimes applies wallpapers late (or not at all on some Tahoe
/// builds): read back and retry once, warning rather than failing.
fn confirm(setter: &dyn WallpaperSetter, renders: &[AppliedRender]) {
    for r in renders {
        let ok = (0..4).any(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(500));
            }
            setter
                .current(&r.monitor)
                .ok()
                .flatten()
                .is_some_and(|p| same(&p, &r.path))
        });
        if !ok {
            let _ = setter.set(&r.monitor, &r.path);
            std::thread::sleep(Duration::from_millis(500));
            if !setter
                .current(&r.monitor)
                .ok()
                .flatten()
                .is_some_and(|p| same(&p, &r.path))
            {
                eprintln!(
                    "warning: macOS hasn't confirmed the new wallpaper on {} yet; it may appear shortly.",
                    short(&r.monitor)
                );
            }
        }
    }
}

fn verify(store: &Store) -> Result<i32> {
    let Some(last) = store.last_applied()? else {
        println!("No wallpaper has been set yet.");
        return Ok(0);
    };
    let setter = setter()?;
    let mut ok = true;
    for r in &last.renders {
        match setter.current(&r.monitor) {
            Ok(Some(p)) if same(&p, &r.path) => println!("  {}: OK", short(&r.monitor)),
            Ok(other) => {
                ok = false;
                println!(
                    "  {}: shows {} (expected ours)",
                    short(&r.monitor),
                    other.map_or("nothing".into(), |p| p.display().to_string())
                );
            }
            Err(e) => {
                ok = false;
                println!("  {}: {e}", short(&r.monitor));
            }
        }
    }
    Ok(if ok { 0 } else { 3 })
}

// ---------- output helpers ----------

fn print_credit(c: &sources::Credit) {
    println!("{}", c.one_line());
    if c.rights == sources::Rights::ThirdParty {
        println!("  (3rd-party image: credit required; ask the owner before reusing it)");
    }
    println!("About this image: {}", c.source_url);
    println!("{DISCLAIMER}");
}

fn print_monitors(layout: &Layout, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(layout)?);
        return Ok(());
    }
    for (rank, m) in layout.ranked().iter().enumerate() {
        println!(
            "{rank}: {} {}×{} px @{}x at ({}, {}) pt{}",
            m.id,
            m.px_size.0,
            m.px_size.1,
            m.scale,
            m.rect_pt.x,
            m.rect_pt.y,
            if m.is_primary { " (primary)" } else { "" }
        );
    }
    Ok(())
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn seed_for(id: &str, size: (u32, u32)) -> u64 {
    let h = Sha256::digest(format!("{id}|{}x{}", size.0, size.1));
    u64::from_le_bytes(h[..8].try_into().expect("8 bytes"))
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}
