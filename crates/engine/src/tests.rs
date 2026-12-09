use std::cell::RefCell;
use std::path::{Path, PathBuf};

use display::Rect;
use sources::Rights;
use wallpaper::WallpaperError;

use super::*;

fn mon(id: &str, x: f64, y: f64, w: f64, h: f64, scale: f64) -> Monitor {
    Monitor {
        id: id.into(),
        rect_pt: Rect::new(x, y, w, h),
        px_size: ((w * scale) as u32, (h * scale) as u32),
        scale,
        is_primary: x == 0.0,
    }
}

/// Ultrawide on the left, a Retina laptop to its right.
fn two_screens() -> Layout {
    Layout {
        monitors: vec![
            mon("LAPTOP", 5120.0, 0.0, 1512.0, 982.0, 2.0),
            mon("ULTRAWIDE", 0.0, 0.0, 5120.0, 1440.0, 1.0),
        ],
    }
}

struct FakeSetter {
    layout: Layout,
    set: RefCell<Vec<(MonitorId, PathBuf, Scaling)>>,
    /// Behave like Windows (every screen gets an exact-size render).
    exact: bool,
}

impl FakeSetter {
    /// Behaves like macOS whatever OS the tests run on.
    fn new(layout: Layout) -> Self {
        Self {
            layout,
            set: RefCell::new(Vec::new()),
            exact: false,
        }
    }

    fn windows_like(layout: Layout) -> Self {
        Self {
            exact: true,
            ..Self::new(layout)
        }
    }
}

impl WallpaperSetter for FakeSetter {
    fn layout(&self) -> Result<Layout, WallpaperError> {
        Ok(self.layout.clone())
    }
    fn set(&self, m: &MonitorId, p: &Path, s: Scaling) -> Result<(), WallpaperError> {
        self.set.borrow_mut().push((m.clone(), p.to_owned(), s));
        Ok(())
    }
    fn current(&self, m: &MonitorId) -> Result<Option<PathBuf>, WallpaperError> {
        Ok(self
            .set
            .borrow()
            .iter()
            .rev()
            .find(|(id, _, _)| id == m)
            .map(|(_, p, _)| p.clone()))
    }
    fn exact_renders(&self) -> bool {
        self.exact
    }
}

fn engine() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().to_owned()).unwrap();
    (dir, Engine::new(store).unwrap())
}

fn ready(dir: &Path, id: &str, w: u32, h: u32) -> Ready {
    let path = dir.join(format!("{id}.png"));
    image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
    })
    .save(&path)
    .unwrap();
    Ready {
        id: id.into(),
        credit: Credit {
            title: id.into(),
            credit: "NASA".into(),
            rights: Rights::NasaPublicDomain,
            source: SourceKind::Catalogue,
            source_url: url::Url::parse("https://images.nasa.gov/").unwrap(),
            date: None,
            description: None,
        },
        path,
        dims: (w, h),
    }
}

#[test]
fn jobs_follow_the_monitor_mode() {
    let l = two_screens();
    let same = jobs(&l, MonitorMode::Same);
    assert_eq!(same.len(), 1);
    assert_eq!(same[0].monitors.len(), 2);
    assert!(!same[0].span);

    let per = jobs(&l, MonitorMode::PerMonitor);
    assert_eq!(per.len(), 2);
    // Ranked by position: the ultrawide (x = 0) is rank 0 whatever the OS order.
    assert_eq!(per[0].monitors[0].id, "ULTRAWIDE");
    assert_eq!((per[1].rank, per[1].count), (1, 2));

    let span = jobs(&l, MonitorMode::Span);
    assert_eq!(span.len(), 1);
    assert!(span[0].span);

    // Span with one screen is just Same.
    let one = Layout {
        monitors: vec![l.monitors[1].clone()],
    };
    assert!(!jobs(&one, MonitorMode::Span)[0].span);
}

#[test]
fn span_targets_the_whole_canvas_at_the_highest_scale() {
    let l = two_screens();
    let span = &jobs(&l, MonitorMode::Span)[0];
    assert_eq!(
        targets(span, &l),
        vec![((5120.0 + 1512.0) as u32 * 2, 1440 * 2)]
    );
    let same = &jobs(&l, MonitorMode::Same)[0];
    assert_eq!(targets(same, &l), vec![(5120, 1440), (3024, 1964)]);
}

#[test]
fn suitability_is_judged_per_screen() {
    const MBP16: (u32, u32) = (3456, 2234);
    const UW49: (u32, u32) = (5120, 1440);
    // A big 3:2 photo fills a MacBook sharply, and is large enough to fill a
    // 32:9 screen too (keeping a 42% band of it).
    assert!(suits((8192, 5464), &[MBP16]));
    assert!(suits((8192, 5464), &[UW49]));
    // A big portrait photo would leave only a sliver on the ultrawide.
    assert!(!suits((8000, 12000), &[UW49]));
    // A wide panorama is the reverse.
    assert!(suits((7000, 2000), &[UW49]));
    assert!(!suits((7000, 2000), &[MBP16]));
    // Too small to fill without enlarging: soft, so never picked automatically.
    assert!(!suits((2800, 1400), &[MBP16]));
    // Every screen must pass.
    assert!(suits((8192, 5464), &[MBP16, UW49]));
    assert!(!suits((7000, 2000), &[MBP16, UW49]));
}

#[test]
fn settings_fingerprint_tracks_what_is_shown() {
    let a = Settings::default();
    let mut b = a.clone();
    b.cache_limit_mb = 10; // housekeeping only
    assert_eq!(settings_fingerprint(&a), settings_fingerprint(&b));
    b.monitor_mode = MonitorMode::PerMonitor;
    assert_ne!(settings_fingerprint(&a), settings_fingerprint(&b));
}

#[test]
fn backoff_grows_then_caps() {
    let mins: Vec<i64> = (1..=7).map(|a| state::backoff(a).num_minutes()).collect();
    assert_eq!(mins, vec![1, 2, 5, 15, 60, 60, 60]);
}

#[test]
fn state_round_trips_and_lock_is_exclusive() {
    let (_d, e) = engine();
    let st = State {
        manual: Some(state::ManualFor {
            slot: Some("d:2026-11-28".into()),
            manual: Manual::Next { step: 2 },
        }),
        ..State::default()
    };
    st.save(e.store()).unwrap();
    assert_eq!(State::load(e.store()), st);

    let first = state::try_lock(e.store()).unwrap();
    assert!(first.is_some());
    assert!(state::try_lock(e.store()).unwrap().is_none());
    drop(first);
    assert!(state::try_lock(e.store()).unwrap().is_some());
}

#[test]
fn same_mode_sets_the_original_on_every_screen() {
    let (d, e) = engine();
    let l = two_screens();
    let s = FakeSetter::new(l.clone());
    let r = ready(d.path(), "PIA1", 6000, 2000);
    let chosen: Vec<(Job, Ready)> = jobs(&l, MonitorMode::Same)
        .into_iter()
        .map(|j| (j, r.clone()))
        .collect();
    let shown = e
        .apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    let set = s.set.borrow();
    assert_eq!(set.len(), 2);
    assert!(set.iter().all(|(_, p, _)| *p == r.path));
    assert!(set.iter().all(|(_, _, sc)| *sc == Scaling::Fill));
    assert_eq!(shown[0].screens.len(), 2);
    assert_eq!(e.store().history().unwrap().len(), 1);
    // No renders folder for plain modes.
    assert!(!e.store().renders_dir().exists());
    // A small thumbnail for History.
    let thumb = imaging::probe(&e.store().thumb_path("PIA1")).unwrap();
    assert_eq!(thumb.long_side(), 480);
}

#[test]
fn small_image_is_fitted_not_cropped() {
    let (d, e) = engine();
    let l = Layout {
        monitors: vec![mon("ULTRAWIDE", 0.0, 0.0, 5120.0, 1440.0, 1.0)],
    };
    let s = FakeSetter::new(l.clone());
    let r = ready(d.path(), "PIA14417", 2800, 1400);
    let chosen = vec![(jobs(&l, MonitorMode::Same).remove(0), r)];
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    assert_eq!(s.set.borrow()[0].2, Scaling::Fit);
}

#[test]
fn per_monitor_mode_sets_each_screen_its_own_image() {
    let (d, e) = engine();
    let l = two_screens();
    let s = FakeSetter::new(l.clone());
    let js = jobs(&l, MonitorMode::PerMonitor);
    let chosen = vec![
        (js[0].clone(), ready(d.path(), "A", 6000, 2000)),
        (js[1].clone(), ready(d.path(), "B", 4000, 3000)),
    ];
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    let set = s.set.borrow();
    assert_eq!(set[0].0, "ULTRAWIDE");
    assert!(set[0].1.ends_with("A.png"));
    assert_eq!(set[1].0, "LAPTOP");
    assert!(set[1].1.ends_with("B.png"));
    assert_eq!(e.store().history().unwrap().len(), 2);
}

#[test]
fn span_mode_writes_one_exact_size_slice_per_screen() {
    let (d, e) = engine();
    let l = two_screens();
    let s = FakeSetter::new(l.clone());
    let r = ready(d.path(), "PANO", 3000, 700);
    let chosen = vec![(jobs(&l, MonitorMode::Span).remove(0), r)];
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    let set = s.set.borrow();
    assert_eq!(set.len(), 2);
    for (id, path, _) in set.iter() {
        assert!(path.starts_with(e.store().renders_dir()));
        let m = l.monitors.iter().find(|m| &m.id == id).unwrap();
        let dims = imaging::probe(path).unwrap();
        assert_eq!(dims.tuple(), m.px_size);
    }
}

#[test]
fn dry_run_sets_nothing_and_writes_nothing() {
    let (d, e) = engine();
    let l = two_screens();
    let s = FakeSetter::new(l.clone());
    let r = ready(d.path(), "PANO", 3000, 700);
    let chosen = vec![(jobs(&l, MonitorMode::Span).remove(0), r)];
    let shown = e
        .apply(&s, &l, &Settings::default(), &chosen, true, None, None)
        .unwrap();
    assert_eq!(shown[0].screens.len(), 2);
    assert!(s.set.borrow().is_empty());
    assert!(e.store().history().unwrap().is_empty());
}

#[test]
fn scheduled_run_is_skipped_when_off_or_up_to_date() {
    let (_d, e) = engine();
    let l = two_screens();
    let s = FakeSetter::new(l.clone());
    let mut settings = Settings {
        frequency: Frequency::Off,
        ..Settings::default()
    };
    e.store().save_settings(&settings).unwrap();
    match e.run(&s, Request::Scheduled, &Options::default()).unwrap() {
        Outcome::Skipped(why) => assert!(why.contains("off")),
        o => panic!("{o:?}"),
    }

    // Pretend this slot was applied with the current settings and layout.
    settings.frequency = Frequency::Daily;
    e.store().save_settings(&settings).unwrap();
    let st = State {
        applied: Some(state::Applied {
            slot: Slot::now(Frequency::Daily).map(|s| s.id()),
            frequency: Some(Frequency::Daily),
            settings_fp: settings_fingerprint(&settings),
            layout_fp: l.fingerprint(),
            at: Utc::now(),
        }),
        ..State::default()
    };
    st.save(e.store()).unwrap();
    match e.run(&s, Request::Scheduled, &Options::default()).unwrap() {
        Outcome::Skipped(why) => assert!(why.contains("up to date")),
        o => panic!("{o:?}"),
    }
    assert!(s.set.borrow().is_empty());
}

#[test]
fn a_pending_retry_defers_scheduled_runs() {
    let (_d, e) = engine();
    let s = FakeSetter::new(two_screens());
    let st = State {
        failure: Some(state::Failure {
            attempts: 2,
            next_at: Utc::now() + chrono::Duration::minutes(5),
            reason: "network error".into(),
        }),
        ..State::default()
    };
    st.save(e.store()).unwrap();
    match e.run(&s, Request::Scheduled, &Options::default()).unwrap() {
        Outcome::Deferred(why) => assert!(why.contains("retrying")),
        o => panic!("{o:?}"),
    }
}

fn laptop() -> Layout {
    Layout {
        monitors: vec![mon("LAPTOP", 0.0, 0.0, 1728.0, 1117.0, 2.0)],
    }
}

/// Apply `r` as the current wallpaper and record it as this slot's change
/// under `settings`.
fn show(e: &Engine, s: &FakeSetter, l: &Layout, settings: &Settings, r: &Ready) {
    let chosen = vec![(jobs(l, settings.monitor_mode).remove(0), r.clone())];
    e.apply(s, l, settings, &chosen, false, None, None).unwrap();
    State {
        applied: Some(state::Applied {
            slot: Slot::now(settings.frequency).map(|s| s.id()),
            frequency: Some(settings.frequency),
            settings_fp: settings_fingerprint(settings),
            layout_fp: l.fingerprint(),
            at: Utc::now(),
        }),
        ..State::default()
    }
    .save(e.store())
    .unwrap();
}

#[test]
fn changing_a_setting_keeps_the_image_on_screen() {
    let (d, e) = engine();
    let l = laptop();
    let s = FakeSetter::new(l.clone());
    let settings = Settings {
        frequency: Frequency::Daily,
        queue_depth: 0,
        ..Settings::default()
    };
    e.store().save_settings(&settings).unwrap();
    let r = ready(d.path(), "BIG", 3600, 2400);
    show(&e, &s, &l, &settings, &r);

    // Fit changes: re-applied, same image, no new pick.
    let changed = Settings {
        fit: FitMode::Center,
        ..settings.clone()
    };
    e.store().save_settings(&changed).unwrap();
    match e.run(&s, Request::Scheduled, &Options::default()).unwrap() {
        Outcome::Applied(shown) => assert_eq!(shown[0].credit.title, "BIG"),
        o => panic!("{o:?}"),
    }
    let set = s.set.borrow();
    assert_eq!(set.last().unwrap().1, r.path);
    assert_eq!(set.last().unwrap().2, Scaling::Center);
}

#[test]
fn changing_frequency_waits_for_the_next_change() {
    let (d, e) = engine();
    let l = laptop();
    let s = FakeSetter::new(l.clone());
    let settings = Settings {
        frequency: Frequency::Daily,
        queue_depth: 0,
        ..Settings::default()
    };
    show(&e, &s, &l, &settings, &ready(d.path(), "BIG", 3600, 2400));
    let before = s.set.borrow().len();

    let hourly = Settings {
        frequency: Frequency::Hourly,
        ..settings
    };
    e.store().save_settings(&hourly).unwrap();
    match e.run(&s, Request::Scheduled, &Options::default()).unwrap() {
        Outcome::Skipped(why) => assert!(why.contains("up to date")),
        o => panic!("{o:?}"),
    }
    assert_eq!(s.set.borrow().len(), before);
    // Adopted into the hourly schedule, so the next tick is quiet too.
    let a = State::load(e.store()).applied.unwrap();
    assert_eq!(a.frequency, Some(Frequency::Hourly));
    assert_eq!(a.slot, Slot::now(Frequency::Hourly).map(|s| s.id()));
}

#[test]
fn images_showing_follows_the_files_on_this_desktop() {
    let entry = |id: &str, path: &str| HistoryEntry {
        applied_at: Utc::now(),
        slot: None,
        image_id: id.into(),
        renders: vec![store::AppliedRender {
            monitor: "M".into(),
            path: PathBuf::from(path),
        }],
    };
    let history = vec![entry("OLD", "/a/old.jpg"), entry("NEW", "/a/new.jpg")];
    // Desktop 2 still shows the older image: report that, not the newest.
    assert_eq!(
        images_showing(&history, &[PathBuf::from("/a/old.jpg")]),
        vec!["OLD"]
    );
    // A wallpaper we didn't set.
    assert!(images_showing(&history, &[PathBuf::from("/Users/x/beach.heic")]).is_empty());
    // Two screens with the same image: listed once.
    let both = [PathBuf::from("/a/new.jpg"), PathBuf::from("/a/new.jpg")];
    assert_eq!(images_showing(&history, &both), vec!["NEW"]);
}

#[test]
fn a_chosen_focus_crops_a_copy_and_centre_uses_the_original() {
    let (d, e) = engine();
    let l = laptop();
    let s = FakeSetter::new(l.clone());
    let r = ready(d.path(), "WIDE", 8000, 2400);
    let chosen = vec![(jobs(&l, MonitorMode::Same).remove(0), r.clone())];

    // Centred (the default): the original, scaled by macOS.
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    assert_eq!(s.set.borrow().last().unwrap().1, r.path);

    // Focus on the left: a screen-sized copy of that part.
    e.store().set_focus("WIDE", Some((0.0, 0.5))).unwrap();
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    let (_, path, scaling) = s.set.borrow().last().unwrap().clone();
    assert!(path.starts_with(e.store().renders_dir()));
    assert_eq!(scaling, Scaling::Fill);
    assert_eq!(imaging::probe(&path).unwrap().tuple(), (3456, 2234));
    // The left edge of the copy is the left edge of the source (x = 0 → red 0).
    let img = image::open(&path).unwrap().to_rgb8();
    assert_eq!(img.get_pixel(0, 0)[0], 0);

    // Back to centre: the original again.
    e.store().set_focus("WIDE", None).unwrap();
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    assert_eq!(s.set.borrow().last().unwrap().1, r.path);
}

#[test]
fn a_hand_picked_small_image_fills_the_screen_from_the_chosen_part() {
    let (d, e) = engine();
    let l = laptop();
    let s = FakeSetter::new(l.clone());
    // Far too small for the laptop (Auto would letterbox it).
    let r = ready(d.path(), "SMALL", 1600, 1000);
    let chosen = vec![(jobs(&l, MonitorMode::Same).remove(0), r.clone())];

    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    assert_eq!(s.set.borrow().last().unwrap().2, Scaling::Fit);

    // Picked by hand: Fill, enlarged.
    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        Some("SMALL"),
    )
    .unwrap();
    assert_eq!(s.set.borrow().last().unwrap().2, Scaling::Fill);

    // With a chosen part: a screen-sized copy of that part.
    e.store().set_focus("SMALL", Some((0.0, 0.0))).unwrap();
    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        Some("SMALL"),
    )
    .unwrap();
    let (_, path, scaling) = s.set.borrow().last().unwrap().clone();
    assert_eq!(scaling, Scaling::Fill);
    assert_eq!(imaging::probe(&path).unwrap().tuple(), (3456, 2234));
}

// ---------- Windows-style exact renders ----------

fn win_layout() -> Layout {
    Layout::from_windows(&[
        display::WinMonitor {
            id: r"\\?\DISPLAY#SAM7179#5&1a2b&0&UID4352#{e6f07b5f}".into(),
            rect_px: Rect::new(0.0, 0.0, 5120.0, 1440.0),
        },
        display::WinMonitor {
            id: r"\\?\DISPLAY#DEL4123#5&1a2b&0&UID4353#{e6f07b5f}".into(),
            rect_px: Rect::new(5120.0, 0.0, 1920.0, 1080.0),
        },
    ])
    .unwrap()
}

#[test]
fn windows_gets_an_exact_png_per_screen_set_with_fill() {
    let (d, e) = engine();
    let l = win_layout();
    let s = FakeSetter::windows_like(l.clone());
    let r = ready(d.path(), "PIA1", 6000, 2000);
    let chosen = vec![(jobs(&l, MonitorMode::Same).remove(0), r.clone())];
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    let set = s.set.borrow().clone();
    assert_eq!(set.len(), 2);
    for (id, path, scaling) in &set {
        let m = l.monitors.iter().find(|m| &m.id == id).unwrap();
        assert_eq!(*scaling, Scaling::Fill, "always Fill: the fit is baked in");
        assert!(path.starts_with(e.store().renders_dir()));
        assert_eq!(path.extension().unwrap(), "png");
        assert_eq!(imaging::probe(path).unwrap().tuple(), m.px_size);
        // Device paths never leak into file names.
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(!name.contains('\\') && !name.contains('?') && !name.contains('#'));
    }
    // History points at the renders, so "Now showing" finds the image.
    let history = e.store().history().unwrap();
    let current: Vec<PathBuf> = set.iter().map(|(_, p, _)| p.clone()).collect();
    assert_eq!(images_showing(&history, &current), vec!["PIA1".to_string()]);
}

#[test]
fn windows_small_image_is_fitted_into_an_exact_render() {
    let (d, e) = engine();
    let l = Layout {
        monitors: vec![win_layout().monitors[1].clone()],
    };
    let s = FakeSetter::windows_like(l.clone());
    // Too small to fill 5120x1440 without enlarging it a lot: Auto fits it.
    let r = ready(d.path(), "SMALL", 900, 900);
    let chosen = vec![(jobs(&l, MonitorMode::Same).remove(0), r)];
    let shown = e
        .apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    assert_eq!(shown[0].screens[0].2, "Fit", "reported as fitted");
    let (_, path, scaling) = s.set.borrow()[0].clone();
    assert_eq!(scaling, Scaling::Fill);
    assert_eq!(imaging::probe(&path).unwrap().tuple(), (5120, 1440));
}

#[test]
fn windows_renders_are_reused_for_the_same_image() {
    let (d, e) = engine();
    let l = win_layout();
    let s = FakeSetter::windows_like(l.clone());
    let r = ready(d.path(), "PIA2", 900, 900); // fitted: uses the dithered blur
    let chosen = vec![(jobs(&l, MonitorMode::Same).remove(0), r)];
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    let first: Vec<PathBuf> = s.set.borrow().iter().map(|x| x.1.clone()).collect();
    e.apply(&s, &l, &Settings::default(), &chosen, false, None, None)
        .unwrap();
    let second: Vec<PathBuf> = s.set.borrow()[2..].iter().map(|x| x.1.clone()).collect();
    assert_eq!(first, second, "same image, same files");
}

#[test]
fn windows_dry_run_renders_nothing() {
    let (d, e) = engine();
    let l = win_layout();
    let s = FakeSetter::windows_like(l.clone());
    let r = ready(d.path(), "PIA3", 6000, 2000);
    let chosen = vec![(jobs(&l, MonitorMode::Same).remove(0), r)];
    e.apply(&s, &l, &Settings::default(), &chosen, true, None, None)
        .unwrap();
    assert!(s.set.borrow().is_empty());
    assert!(!e.store().renders_dir().exists());
}

#[test]
fn short_monitor_labels() {
    assert_eq!(short("37D8832A-2D66-02CA-B9F7-8F30A301B230"), "37D8832A");
    assert_eq!(
        short(r"\\?\DISPLAY#SAM7179#5&1a2b&0&UID4352#{x}"),
        "SAM7179#"
    );
    assert_eq!(short("abc"), "abc");
}
