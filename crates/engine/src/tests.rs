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
}

impl FakeSetter {
    fn new(layout: Layout) -> Self {
        Self {
            layout,
            set: RefCell::new(Vec::new()),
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
        .apply(
            &s,
            &l,
            &Settings::default(),
            &chosen,
            false,
            None,
            None,
            false,
        )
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
    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        None,
        false,
    )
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
    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        None,
        false,
    )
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
    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        None,
        false,
    )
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
        .apply(
            &s,
            &l,
            &Settings::default(),
            &chosen,
            true,
            None,
            None,
            false,
        )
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

fn external_only() -> Layout {
    Layout {
        monitors: vec![mon("ULTRAWIDE", 0.0, 0.0, 5120.0, 1440.0, 1.0)],
    }
}

/// Apply `r` as the current wallpaper and record it as this slot's change
/// under `settings`.
fn show(e: &Engine, s: &FakeSetter, l: &Layout, settings: &Settings, r: &Ready) {
    let chosen = vec![(jobs(l, settings.monitor_mode).remove(0), r.clone())];
    e.apply(s, l, settings, &chosen, false, None, None, false)
        .unwrap();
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
    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        None,
        false,
    )
    .unwrap();
    assert_eq!(s.set.borrow().last().unwrap().1, r.path);

    // Focus on the left: a screen-sized copy of that part.
    e.store().set_focus("WIDE", Some((0.0, 0.5))).unwrap();
    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        None,
        false,
    )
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
    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        None,
        false,
    )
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

    e.apply(
        &s,
        &l,
        &Settings::default(),
        &chosen,
        false,
        None,
        None,
        false,
    )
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
        false,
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
        false,
    )
    .unwrap();
    let (_, path, scaling) = s.set.borrow().last().unwrap().clone();
    assert_eq!(scaling, Scaling::Fill);
    assert_eq!(imaging::probe(&path).unwrap().tuple(), (3456, 2234));
}

/// macOS puts its own picture back (as it does when a monitor is unplugged
/// or plugged in), without the layout looking any different to us.
fn macos_resets(s: &FakeSetter, l: &Layout) {
    for m in &l.monitors {
        s.set.borrow_mut().push((
            m.id.clone(),
            PathBuf::from("/System/Library/Desktop Pictures/Default.heic"),
            Scaling::Fill,
        ));
    }
}

#[test]
fn restore_puts_our_image_back_after_macos_resets_a_screen() {
    for frequency in [Frequency::Daily, Frequency::Off] {
        let (d, e) = engine();
        let l = laptop();
        let s = FakeSetter::new(l.clone());
        let settings = Settings {
            frequency,
            queue_depth: 0,
            ..Settings::default()
        };
        e.store().save_settings(&settings).unwrap();
        let r = ready(d.path(), "BIG", 3600, 2400);
        show(&e, &s, &l, &settings, &r);

        // Still ours: nothing to do.
        let before = s.set.borrow().len();
        match e.run(&s, Request::Restore, &Options::default()).unwrap() {
            Outcome::Skipped(_) => {}
            o => panic!("{frequency:?}: {o:?}"),
        }
        assert_eq!(s.set.borrow().len(), before);

        // Same screens, same slot, but macOS swapped the picture. A plain
        // heartbeat doesn't notice; a restore puts the same image back via a
        // fresh alias path so macOS cannot cache-skip it.
        macos_resets(&s, &l);
        match e.run(&s, Request::Scheduled, &Options::default()).unwrap() {
            Outcome::Skipped(_) => {}
            o => panic!("{frequency:?}: {o:?}"),
        }
        match e.run(&s, Request::Restore, &Options::default()).unwrap() {
            Outcome::Applied(shown) => assert_eq!(shown[0].credit.title, "BIG"),
            o => panic!("{frequency:?}: {o:?}"),
        }
        let applied_path = s.set.borrow().last().unwrap().1.clone();
        assert!(applied_path.starts_with(e.store().active_dir()));
        assert_eq!(
            std::fs::read(&applied_path).unwrap(),
            std::fs::read(&r.path).unwrap()
        );
    }
}

#[test]
fn restore_does_nothing_before_the_first_wallpaper() {
    let (_d, e) = engine();
    let s = FakeSetter::new(laptop());
    let settings = Settings {
        frequency: Frequency::Off,
        ..Settings::default()
    };
    e.store().save_settings(&settings).unwrap();
    match e.run(&s, Request::Restore, &Options::default()).unwrap() {
        Outcome::Skipped(why) => assert!(why.contains("off")),
        o => panic!("{o:?}"),
    }
    assert!(s.set.borrow().is_empty());
}

#[test]
fn reapply_uses_fresh_alias_path_even_when_macos_reports_stale_path() {
    let (d, e) = engine();
    let l = laptop();
    let s = FakeSetter::new(l.clone());
    let settings = Settings {
        frequency: Frequency::Off,
        queue_depth: 0,
        ..Settings::default()
    };
    e.store().save_settings(&settings).unwrap();
    let r = ready(d.path(), "BIG", 3600, 2400);
    show(&e, &s, &l, &settings, &r);
    let first_path = s.set.borrow().last().unwrap().1.clone();

    match e.run(&s, Request::Reapply, &Options::default()).unwrap() {
        Outcome::Applied(shown) => assert_eq!(shown[0].credit.title, "BIG"),
        o => panic!("{o:?}"),
    }
    let second_path = s.set.borrow().last().unwrap().1.clone();
    assert_ne!(
        second_path, first_path,
        "reapply must pass a brand-new URL so macOS doesn't silently no-op"
    );
    assert!(second_path.starts_with(e.store().active_dir()));
    assert_eq!(
        std::fs::read(&second_path).unwrap(),
        std::fs::read(&r.path).unwrap()
    );
}

#[test]
fn clamshell_swap_and_frequency_off_layout_change_keep_the_wallpaper() {
    let (_d, e) = engine();
    let ext = external_only();
    let settings = Settings {
        frequency: Frequency::Off,
        queue_depth: 0,
        ..Settings::default()
    };
    e.store().save_settings(&settings).unwrap();
    let orig_dir = e.store().originals_dir();
    let r = ready(&orig_dir, "BIG", 5568, 3712);
    let s = FakeSetter::new(ext.clone());
    show(&e, &s, &ext, &settings, &r);

    // Unplug external and open MacBook Pro (different monitor UUID, frequency Off):
    // even a plain Scheduled check notices the layout change and keeps BIG.
    let lap = laptop();
    let s2 = FakeSetter::new(lap.clone());
    assert!(e.needs_safety_restore(&s2));
    match e.run(&s2, Request::Scheduled, &Options::default()).unwrap() {
        Outcome::Applied(shown) => assert_eq!(shown[0].credit.title, "BIG"),
        o => panic!("{o:?}"),
    }
    assert_eq!(s2.set.borrow().last().unwrap().0, "LAPTOP");
}

#[test]
fn focus_cropped_wallpaper_survives_display_change_without_network() {
    let (_d, e) = engine();
    let l = laptop();
    let s = FakeSetter::new(l.clone());
    let settings = Settings {
        frequency: Frequency::Off,
        queue_depth: 0,
        ..Settings::default()
    };
    e.store().save_settings(&settings).unwrap();
    let orig_dir = e.store().originals_dir();
    let r = ready(&orig_dir, "WIDE", 6000, 3000);
    e.store().set_focus("WIDE", Some((0.1, 0.5))).unwrap();
    show(&e, &s, &l, &settings, &r);
    assert!(
        s.set
            .borrow()
            .last()
            .unwrap()
            .1
            .starts_with(e.store().renders_dir())
    );

    // Unplug / plug-in triggers Reapply: must find the original in originals/
    // and re-apply the same cropped image cleanly offline.
    match e.run(&s, Request::Reapply, &Options::default()).unwrap() {
        Outcome::Applied(shown) => assert_eq!(shown[0].credit.title, "WIDE"),
        o => panic!("{o:?}"),
    }
}

#[test]
fn deleted_file_and_apple_default_trigger_safety_restore_but_user_photo_does_not() {
    let (d, e) = engine();
    let l = laptop();
    let s = FakeSetter::new(l.clone());
    let settings = Settings {
        frequency: Frequency::Off,
        queue_depth: 0,
        ..Settings::default()
    };
    e.store().save_settings(&settings).unwrap();
    let r = ready(d.path(), "BIG", 3600, 2400);
    show(&e, &s, &l, &settings, &r);
    assert!(!e.needs_safety_restore(&s));

    // macOS reverted to Apple's built-in wallpaper: safety check fires.
    macos_resets(&s, &l);
    assert!(e.needs_safety_restore(&s));

    // User picked their own existing photo from ~/Pictures: safety check stays quiet.
    let user_photo = d.path().join("family.jpg");
    std::fs::write(&user_photo, b"jpg").unwrap();
    s.set
        .borrow_mut()
        .push(("LAPTOP".into(), user_photo, Scaling::Fill));
    assert!(!e.needs_safety_restore(&s));

    // If macOS points to a deleted file, was_reset / safety restore catches it.
    s.set
        .borrow_mut()
        .push(("LAPTOP".into(), d.path().join("deleted.jpg"), Scaling::Fill));
    assert!(e.needs_safety_restore(&s));
    assert!(e.was_reset(&s, &l));
}

#[test]
fn oversized_retry_after_is_clamped_without_panicking() {
    let cap = chrono::Duration::seconds(sources::http::MAX_RETRY_AFTER_SECS as i64);
    for secs in [u64::MAX, i64::MAX as u64, 10_000_000_000_000, 365 * 86_400] {
        let err = sources::SourceError::RateLimited {
            retry_after_secs: secs,
        };
        assert_eq!(retry_wait(1, Some(&err)), cap);
    }
    let small = sources::SourceError::RateLimited {
        retry_after_secs: 600,
    };
    assert_eq!(retry_wait(1, Some(&small)), chrono::Duration::seconds(600));
}

#[test]
fn job_pool_filters_to_sharp_images_and_cycles_without_repeats() {
    let item = |id: &str, w: u32, h: u32| Item {
        nasa_id: id.into(),
        title: id.into(),
        credit: "NASA".into(),
        rights: Rights::NasaPublicDomain,
        width: w,
        height: h,
    };
    let items = [
        item("SOFT1", 1920, 1080),
        item("SHARP1", 5568, 3712),
        item("SOFT2", 2048, 1365),
        item("SHARP2", 8256, 5504),
        item("SHARP3", 4096, 2731),
    ];
    let order: Vec<&Item> = items.iter().collect();
    let mbp = [(3456, 2234)];
    let (pool, sharp_pool) = job_pool(&order, &mbp, true, false);
    assert!(sharp_pool);
    assert_eq!(pool.len(), 3);
    assert!(pool.iter().all(|i| i.nasa_id.starts_with("SHARP")));

    let job = Job {
        rank: 0,
        count: 1,
        monitors: vec![mon("LAPTOP", 0.0, 0.0, 1728.0, 1117.0, 2.0)],
        span: false,
    };
    let mut seen = std::collections::HashSet::new();
    for slot in 0..3 {
        let picked = pick_from_pool(&pool, slot, &job, 0, None, 0).unwrap();
        seen.insert(picked.nasa_id.clone());
    }
    assert_eq!(
        seen.len(),
        3,
        "3 consecutive slots visit all 3 sharp images"
    );

    // Folder with only non-sharp items: refused when sharp_only=true on single/per-monitor,
    // allowed as fallback when sharp_only=false or span=true.
    let small_only: Vec<&Item> = vec![&items[0], &items[2]];
    let (empty, strict) = job_pool(&small_only, &mbp, true, false);
    assert!(strict && empty.is_empty());

    let (fallback, is_sharp) = job_pool(&small_only, &mbp, false, false);
    assert!(!is_sharp && fallback.len() == 2);

    let (span_fb, span_sharp) = job_pool(&small_only, &[(10240, 2880)], true, true);
    assert!(!span_sharp && span_fb.len() == 2);
}

#[test]
fn custom_folder_is_exposed_in_catalogue_and_rotatable() {
    let (_d, e) = engine();
    let folder = e.store().create_folder("Apollo Favorites").unwrap();
    let item = |id: &str, w: u32, h: u32| Item {
        nasa_id: id.into(),
        title: id.into(),
        credit: "NASA".into(),
        rights: Rights::NasaPublicDomain,
        width: w,
        height: h,
    };
    e.store()
        .add_to_folder(&folder.id, item("A1", 8256, 5504))
        .unwrap();
    e.store()
        .add_to_folder(&folder.id, item("A2", 1600, 900))
        .unwrap();
    e.store()
        .add_to_folder(&folder.id, item("A3", 5568, 3712))
        .unwrap();

    let cat = fetch::cached_catalogue(e.store());
    let order = cat.order(std::slice::from_ref(&folder.id));
    assert_eq!(order.len(), 3);
    let (pool, sharp) = job_pool(&order, &[(3456, 2234)], true, false);
    assert!(sharp);
    assert_eq!(pool.len(), 2);

    let mut s = Settings::default();
    let fp1 = settings_fingerprint(&s);
    s.sharp_only = false;
    assert_ne!(fp1, settings_fingerprint(&s));
}
