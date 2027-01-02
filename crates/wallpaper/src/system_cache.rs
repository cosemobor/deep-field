//! macOS's WallpaperAgent writes a screen-sized BMP for every distinct image
//! set as a wallpaper and never deletes them (a known Apple bug; reports of
//! 100 GB+ on Tahoe). macOS regenerates any copy it still needs from the
//! source image, so old copies are safe to delete. We do it silently after
//! each change.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Keep at least this many of the newest copies (multiple monitors and Spaces
/// may each reference their own cached BMP; evicting one can trigger a reset).
pub const KEEP_NEWEST: usize = 8;
/// Never delete a copy younger than this (macOS may still be writing or using it).
pub const MIN_AGE: Duration = Duration::from_secs(3 * 3600);

/// The per-user cache of images set from files, if this is macOS.
pub fn dir() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join(
        "Library/Containers/com.apple.wallpaper.agent/Data/Library/Caches/\
         com.apple.wallpaper.caches/extension-com.apple.wallpaper.extension.image",
    ))
}

/// What a prune removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Pruned {
    pub files: usize,
    pub bytes: u64,
}

/// Delete old `.bmp` copies in `dir`, keeping the `keep_newest` newest and
/// anything younger than `min_age`. Missing folder = nothing to do. Errors on
/// single files are skipped: this is best-effort housekeeping.
pub fn prune(dir: &Path, keep_newest: usize, min_age: Duration, now: SystemTime) -> Pruned {
    let Ok(entries) = fs::read_dir(dir) else {
        return Pruned::default();
    };
    let mut files: Vec<(PathBuf, SystemTime, u64)> = entries
        .filter_map(Result::ok)
        .filter(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("bmp"))
        })
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file()
                .then_some((e.path(), m.modified().ok()?, m.len()))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    let mut out = Pruned::default();
    for (path, modified, len) in files.into_iter().skip(keep_newest) {
        let old = now.duration_since(modified).unwrap_or_default() >= min_age;
        if old && fs::remove_file(&path).is_ok() {
            out.files += 1;
            out.bytes += len;
        }
    }
    out
}

/// Prune the real macOS cache with the default policy.
pub fn prune_default() -> Pruned {
    dir().map_or_else(Pruned::default, |d| {
        prune(&d, KEEP_NEWEST, MIN_AGE, SystemTime::now())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    fn make(dir: &Path, name: &str, age_h: u64, now: SystemTime) {
        let p = dir.join(name);
        fs::write(&p, b"bmp").unwrap();
        File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(now - Duration::from_secs(age_h * 3600))
            .unwrap();
    }

    #[test]
    fn keeps_newest_and_young_deletes_old_bmps_only() {
        let t = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        for i in 0..10 {
            make(t.path(), &format!("{i}.bmp"), i, now); // ages 0..9 h
        }
        make(t.path(), "cacheVersion.db", 100, now);
        let r = prune(t.path(), 6, Duration::from_secs(3 * 3600), now);
        // 0..5 are the newest six; 6..9 are older than 3 h.
        assert_eq!(r.files, 4);
        assert_eq!(r.bytes, 12);
        for i in 0..6 {
            assert!(t.path().join(format!("{i}.bmp")).exists());
        }
        assert!(t.path().join("cacheVersion.db").exists());
    }

    #[test]
    fn young_files_survive_beyond_keep_count() {
        let t = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        for i in 0..10 {
            make(t.path(), &format!("{i}.bmp"), 0, now);
        }
        assert_eq!(prune(t.path(), 2, Duration::from_secs(3600), now).files, 0);
    }

    #[test]
    fn missing_folder_is_fine() {
        let r = prune(
            Path::new("/nonexistent/deep-field"),
            6,
            MIN_AGE,
            SystemTime::now(),
        );
        assert_eq!(r, Pruned::default());
    }
}
