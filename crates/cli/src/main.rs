//! `wallpapers`: command-line front end for Deep Field (wallpapers from NASA imagery, unofficial).
//!
//! AppKit must be used from the main thread, so `main` owns the wallpaper
//! setter; the engine drives network work on a current-thread runtime.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{Local, Timelike, Utc};
use clap::{Parser, Subcommand, ValueEnum};
use display::Layout;
use engine::{Engine, Manual, Options, Outcome, Request, State, short};
use imaging::FitMode;
use scheduler::{Frequency, Slot};
use store::{DailySource, MonitorMode, Store};
use wallpaper::WallpaperSetter;

const DISCLAIMER: &str = "Imagery from NASA. Not affiliated with or endorsed by NASA.";
const SPACES_NOTE: &str = "Note: macOS changes the desktop (Space) you're on. Switch desktops and run it again to set others.";

#[derive(Parser)]
#[command(name = "wallpapers", version, about = "Deep Field: wallpapers from NASA imagery (unofficial).", after_help = DISCLAIMER)]
struct Cli {
    /// Show progress details.
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set the wallpaper for now (today's NASA Image of the Day by default).
    Today {
        /// Where the daily image comes from (defaults to your settings).
        #[arg(long, value_enum)]
        source: Option<SourceArg>,
        #[command(flatten)]
        common: Common,
    },
    /// Set a specific NASA Image Library image, e.g. `wallpapers set PIA14417`.
    Set {
        nasa_id: String,
        #[command(flatten)]
        common: Common,
    },
    /// Show the next image in the shared order (until the next scheduled change).
    Next {
        #[command(flatten)]
        common: Common,
    },
    /// Show a random catalogue image (until the next scheduled change).
    Random {
        #[command(flatten)]
        common: Common,
    },
    /// Apply the schedule once: changes the wallpaper only if it's due.
    Tick,
    /// Keep running and change the wallpaper on schedule (checks every minute).
    Daemon,
    /// Show settings, schedule state and the download queue.
    Status,
    /// Show or change settings, e.g. `wallpapers config frequency hourly`.
    Config {
        /// frequency | monitors | fit | source | categories | crop | queue-depth
        key: Option<String>,
        value: Option<String>,
    },
    /// List monitors with their ids, positions and pixel sizes.
    Monitors {
        #[arg(long)]
        json: bool,
    },
    /// Check each screen still shows what we last set (exit code 3 if not).
    Verify,
    /// Print the credit for the current wallpaper(s).
    Credit,
    /// Show which catalogue image a slot picks (same for everyone).
    Pick {
        /// Slot ordinal (defaults to today's daily slot).
        #[arg(long)]
        slot: Option<i64>,
        /// Comma-separated category ids (default: your settings).
        #[arg(long, value_delimiter = ',')]
        categories: Option<Vec<String>>,
    },
}

#[derive(clap::Args, Clone, Default)]
struct Common {
    /// How to fit the image (defaults to your settings).
    #[arg(long, value_enum)]
    fit: Option<FitArg>,
    /// Pick and download, but don't change the wallpaper.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum SourceArg {
    Iotd,
    Catalogue,
    Apod,
}

impl From<SourceArg> for DailySource {
    fn from(s: SourceArg) -> Self {
        match s {
            SourceArg::Iotd => DailySource::ImageOfTheDay,
            SourceArg::Catalogue => DailySource::Catalogue,
            SourceArg::Apod => DailySource::Apod,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum FitArg {
    Auto,
    Fill,
    Fit,
    Center,
}

impl From<FitArg> for FitMode {
    fn from(f: FitArg) -> Self {
        match f {
            FitArg::Auto => FitMode::Auto,
            FitArg::Fill => FitMode::Fill,
            FitArg::Fit => FitMode::FitBlur,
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
            eprintln!("error: {}", clean_term(&format!("{e:#}")));
            std::process::exit(1);
        }
    }
}

fn run(cli: Cli) -> Result<i32> {
    let store = Store::open_default()?;
    match cli.command {
        Command::Monitors { json } => print_monitors(&setter()?.layout()?, json)?,
        Command::Verify => return verify(&store),
        Command::Credit => credit(&store)?,
        Command::Status => status(&store)?,
        Command::Config { key, value } => config(&store, key, value)?,
        Command::Pick { slot, categories } => {
            let engine = Engine::new(store)?;
            let cats = categories.unwrap_or(engine.store().settings()?.categories);
            let cat = engine.catalogue();
            let slot = slot.unwrap_or_else(|| Slot::now(Frequency::Daily).map_or(0, |s| s.ordinal));
            match cat.pick(&cats, slot, 0, 1, 0) {
                Some(i) => println!(
                    "slot {slot} (catalogue v{}): {} — {} — {} ({}×{})",
                    cat.version,
                    clean_term(&i.nasa_id),
                    clean_term(&i.title),
                    clean_term(&i.credit),
                    i.width,
                    i.height
                ),
                None => println!("no images in those categories"),
            }
        }
        Command::Today { source, common } => {
            let opts = Options {
                source: source.map(DailySource::from),
                ..options(&common)
            };
            return once(store, Request::Now, &opts);
        }
        Command::Set { nasa_id, common } => {
            return once(
                store,
                Request::Manual(Manual::Image {
                    id: nasa_id,
                    monitor: None,
                }),
                &options(&common),
            );
        }
        Command::Next { common } => {
            let step = match State::load(&store).manual.map(|m| m.manual) {
                Some(Manual::Next { step }) => step + 1,
                _ => 1,
            };
            return once(
                store,
                Request::Manual(Manual::Next { step }),
                &options(&common),
            );
        }
        Command::Random { common } => {
            let seed = State::load(&store)
                .random_seed
                .unwrap_or_else(|| Utc::now().timestamp_nanos_opt().unwrap_or_default() as u64);
            return once(
                store,
                Request::Manual(Manual::Random { seed }),
                &options(&common),
            );
        }
        Command::Tick => return once(store, Request::Scheduled, &Options::default()),
        Command::Daemon => daemon(store)?,
    }
    Ok(0)
}

fn options(c: &Common) -> Options {
    Options {
        dry_run: c.dry_run,
        fit: c.fit.map(FitMode::from),
        source: None,
    }
}

fn setter() -> Result<Box<dyn WallpaperSetter>> {
    wallpaper::platform_setter().context("cannot access the desktop")
}

/// Run the engine once and report. Exit code 2 if nothing could be applied.
fn once(store: Store, req: Request, opts: &Options) -> Result<i32> {
    let engine = Engine::new(store)?;
    let setter = setter()?;
    let manual = matches!(
        req,
        Request::Manual(Manual::Next { .. } | Manual::Random { .. })
    );
    let outcome = engine.run(setter.as_ref(), req, opts)?;
    let code = report(&outcome, opts.dry_run);
    // After Next/Random, download the following ones so the next press is instant.
    if manual
        && !opts.dry_run
        && matches!(outcome, Outcome::Applied(_))
        && let Err(e) = engine.prepare(setter.as_ref())
    {
        tracing::info!("could not get the next image ready: {e:#}");
    }
    Ok(code)
}

fn report(outcome: &Outcome, dry_run: bool) -> i32 {
    match outcome {
        Outcome::Applied(shown) => {
            println!(
                "{}",
                if dry_run {
                    "Would show:"
                } else {
                    "Now showing:"
                }
            );
            for s in shown {
                for (m, px, how) in &s.screens {
                    println!("  {} {}×{}: {how}", short(m), px.0, px.1);
                }
                for w in &s.warnings {
                    println!("  (warning: {})", clean_term(w));
                }
                print_credit(&s.credit);
            }
            if !dry_run {
                println!("{SPACES_NOTE}");
            }
            println!("{DISCLAIMER}");
            0
        }
        Outcome::Skipped(why) => {
            println!("Nothing to do: {}.", clean_term(why));
            0
        }
        Outcome::Deferred(why) => {
            eprintln!("Not changed: {}.", clean_term(why));
            2
        }
    }
}

/// Check once a minute, on the minute. Reads the wall clock each time, so
/// sleep, wake and clock changes sort themselves out on the next check.
fn daemon(store: Store) -> Result<()> {
    let engine = Engine::new(store)?;
    let setter = setter()?;
    println!("Running. Checking the schedule every minute; press Ctrl-C to stop.");
    loop {
        match engine.run(setter.as_ref(), Request::Scheduled, &Options::default()) {
            Ok(o @ Outcome::Applied(_)) => {
                print!("[{}] ", Local::now().format("%H:%M"));
                report(&o, false);
            }
            Ok(Outcome::Deferred(why)) => {
                eprintln!(
                    "[{}] Not changed: {}.",
                    Local::now().format("%H:%M"),
                    clean_term(&why)
                )
            }
            Ok(Outcome::Skipped(why)) => tracing::info!("{}", clean_term(&why)),
            Err(e) => eprintln!(
                "[{}] error: {}",
                Local::now().format("%H:%M"),
                clean_term(&format!("{e:#}"))
            ),
        }
        let secs = 60 - u64::from(Local::now().second()).min(59);
        std::thread::sleep(Duration::from_secs(secs));
    }
}

fn verify(store: &Store) -> Result<i32> {
    let round = last_round(store)?;
    if round.is_empty() {
        println!("No wallpaper has been set yet.");
        return Ok(0);
    }
    let setter = setter()?;
    let mut ok = true;
    for r in round.iter().flat_map(|e| &e.renders) {
        match setter.current(&r.monitor) {
            Ok(Some(p)) if engine::same_file(&p, &r.path) => {
                println!("  {}: OK", short(&r.monitor))
            }
            Ok(other) => {
                ok = false;
                println!(
                    "  {}: shows {} (expected ours; on another desktop this is normal)",
                    short(&r.monitor),
                    other.map_or("nothing".into(), |p| clean_term(&p.display().to_string()))
                );
            }
            Err(e) => {
                ok = false;
                println!("  {}: {}", short(&r.monitor), clean_term(&e.to_string()));
            }
        }
    }
    Ok(if ok { 0 } else { 3 })
}

/// The entries from the most recent change (one per image).
fn last_round(store: &Store) -> Result<Vec<store::HistoryEntry>> {
    let history = store.history()?;
    let Some(last) = history.last().map(|e| e.applied_at) else {
        return Ok(Vec::new());
    };
    Ok(history
        .into_iter()
        .filter(|e| e.applied_at == last)
        .collect())
}

fn credit(store: &Store) -> Result<()> {
    let round = last_round(store)?;
    if round.is_empty() {
        println!("No wallpaper has been set yet. Try `wallpapers today`.");
        return Ok(());
    }
    for e in round {
        match store.credit(&e.image_id)? {
            Some(c) => print_credit(&c),
            None => println!("No credit stored for {}", clean_term(&e.image_id)),
        }
    }
    println!("{DISCLAIMER}");
    Ok(())
}

fn status(store: &Store) -> Result<()> {
    let s = store.settings()?;
    println!(
        "Settings ({}):",
        store.root().join("settings.toml").display()
    );
    print_settings(&s);
    let st = State::load(store);
    match Slot::now(s.frequency) {
        Some(slot) => println!("Current slot:   {}", slot.id()),
        None => println!("Current slot:   none (automatic changes are off)"),
    }
    match &st.applied {
        Some(a) => println!(
            "Last applied:   {} at {}",
            a.slot.as_deref().unwrap_or("manual"),
            a.at.with_timezone(&Local).format("%Y-%m-%d %H:%M")
        ),
        None => println!("Last applied:   never"),
    }
    if let Some(m) = &st.manual {
        println!(
            "Manual choice:  {} (until the next change)",
            clean_term(&format!("{:?}", m.manual))
        );
    }
    if let Some(f) = &st.failure {
        println!(
            "Problem:        {} (attempt {}, retrying at {})",
            clean_term(&f.reason),
            f.attempts,
            f.next_at.with_timezone(&Local).format("%H:%M")
        );
    }
    println!("Download queue: {} image(s)", st.queue.len());
    for q in &st.queue {
        println!(
            "  slot {} screen {}: {} — {}",
            q.slot,
            q.rank + 1,
            clean_term(&q.id),
            clean_term(&q.credit.title)
        );
    }
    Ok(())
}

fn print_settings(s: &store::Settings) {
    println!("  frequency     {}", enum_name(&s.frequency));
    println!("  monitors      {}", enum_name(&s.monitor_mode));
    println!("  fit           {}", enum_name(&s.fit));
    println!("  source        {}", enum_name(&s.daily_source));
    println!(
        "  categories    {}",
        if s.categories.is_empty() {
            "all".to_owned()
        } else {
            s.categories.join(",")
        }
    );
    println!("  sharp-only    {}", s.sharp_only);
    println!("  crop          {} (span only)", s.crop_position);
    println!("  queue-depth   {}", s.queue_depth);
}

fn enum_name<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.replace('_', "-")))
        .unwrap_or_default()
}

fn config(store: &Store, key: Option<String>, value: Option<String>) -> Result<()> {
    let mut s = store.settings()?;
    let (Some(key), Some(value)) = (key, value) else {
        print_settings(&s);
        return Ok(());
    };
    let v = value.trim().to_lowercase();
    match key.as_str() {
        "frequency" => {
            s.frequency = match v.as_str() {
                "off" => Frequency::Off,
                "hourly" => Frequency::Hourly,
                "every-3h" | "3h" => Frequency::Every3h,
                "daily" => Frequency::Daily,
                _ => bail!("frequency is one of: off, hourly, every-3h, daily"),
            }
        }
        "monitors" => {
            s.monitor_mode = match v.as_str() {
                "same" => MonitorMode::Same,
                "per-monitor" | "different" => MonitorMode::PerMonitor,
                "span" => MonitorMode::Span,
                _ => bail!("monitors is one of: same, per-monitor, span"),
            }
        }
        "fit" => {
            s.fit = match v.as_str() {
                "auto" => FitMode::Auto,
                "fill" => FitMode::Fill,
                "fit" => FitMode::FitBlur,
                "center" => FitMode::Center,
                _ => bail!("fit is one of: auto, fill, fit, center"),
            }
        }
        "source" => {
            s.daily_source = match v.as_str() {
                "iotd" | "image-of-the-day" => DailySource::ImageOfTheDay,
                "catalogue" | "catalog" => DailySource::Catalogue,
                "apod" => DailySource::Apod,
                _ => bail!("source is one of: iotd, catalogue, apod"),
            }
        }
        "categories" => {
            s.categories = if v == "all" {
                Vec::new()
            } else {
                let known = engine::fetch::cached_catalogue(store);
                let ids: Vec<String> = v.split(',').map(|c| c.trim().to_owned()).collect();
                let valid = known.category_ids();
                if let Some(bad) = ids.iter().find(|c| !valid.contains(&c.as_str())) {
                    bail!("unknown category {bad}; choose from: {}", valid.join(", "));
                }
                ids
            }
        }
        "sharp-only" => {
            s.sharp_only = match v.as_str() {
                "true" | "on" | "yes" | "1" => true,
                "false" | "off" | "no" | "0" => false,
                _ => bail!("sharp-only is one of: on, off"),
            }
        }
        "crop" => {
            let c: f64 = v
                .parse()
                .context("crop is a number from 0 (top) to 1 (bottom)")?;
            s.crop_position = c.clamp(0.0, 1.0);
        }
        "queue-depth" => s.queue_depth = v.parse().context("queue-depth is a whole number")?,
        _ => bail!(
            "unknown setting {key}; try: frequency, monitors, fit, source, categories, sharp-only, crop, queue-depth"
        ),
    }
    store.save_settings(&s)?;
    print_settings(&s);
    println!("Saved. The next `wallpapers tick` (or the running daemon) applies it.");
    Ok(())
}

/// Strip C0/C1 terminal control characters and Unicode bidi overrides from
/// remote-sourced text before printing to stdout or stderr.
fn clean_term(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control()
                || matches!(
                    c,
                    '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
                ) =>
            {
                None
            }
            c => Some(c),
        })
        .collect()
}

fn print_credit(c: &sources::Credit) {
    println!("{}", clean_term(&c.one_line()));
    if c.rights == sources::Rights::ThirdParty {
        println!("  (3rd-party image: credit required; ask the owner before reusing it)");
    }
    println!("About this image: {}", clean_term(c.source_url.as_str()));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_term_strips_control_and_bidi_sequences() {
        assert_eq!(
            clean_term("Orion \x1b[31mNebula\x1b[0m\x07 — NASA\u{009b}2J\u{202e}spoof"),
            "Orion [31mNebula[0m — NASA2Jspoof"
        );
        assert_eq!(clean_term("line1\nline2\tline3\r"), "line1 line2 line3 ");
        assert_eq!(clean_term("8256×5504 — NASA/ESA"), "8256×5504 — NASA/ESA");
    }
}
