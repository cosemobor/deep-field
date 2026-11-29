//! Scheduler state (`state.json`) and the single-instance lock.

use std::fs::File;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sources::Credit;
use store::Store;

/// A manual choice that holds until the slot changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Manual {
    /// Step forward in the shared order (Next).
    Next { step: usize },
    /// A random catalogue image.
    Random { seed: u64 },
    /// A specific NASA Image Library id, on every screen or just one.
    Image {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        monitor: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualFor {
    /// The slot this choice was made in (`None` when updates are off).
    pub slot: Option<String>,
    pub manual: Manual,
}

/// What was last applied, to make ticks idempotent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    pub slot: Option<String>,
    /// The frequency `slot` belongs to (absent in older state files).
    #[serde(default)]
    pub frequency: Option<scheduler::Frequency>,
    pub settings_fp: String,
    pub layout_fp: String,
    pub at: DateTime<Utc>,
}

/// Retry bookkeeping after a failed scheduled change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub attempts: u32,
    pub next_at: DateTime<Utc>,
    pub reason: String,
}

/// A prefetched image for an upcoming slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Queued {
    /// Slots are numbered per frequency (days vs hours), so keep both.
    pub frequency: scheduler::Frequency,
    pub slot: i64,
    pub rank: usize,
    pub id: String,
    pub credit: Credit,
    pub path: PathBuf,
    pub dims: (u32, u32),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub applied: Option<Applied>,
    pub manual: Option<ManualFor>,
    pub failure: Option<Failure>,
    pub queue: Vec<Queued>,
    /// Already downloaded for the next Next and Random presses, so they
    /// apply instantly. `slot` is unused here.
    pub ready: Vec<Queued>,
    /// The seed the next Random press uses (its image is in `ready`).
    pub random_seed: Option<u64>,
}

impl State {
    pub fn path(store: &Store) -> PathBuf {
        store.root().join("state.json")
    }

    /// Missing or unreadable state starts fresh (it is only a cache of intent).
    pub fn load(store: &Store) -> Self {
        std::fs::read(Self::path(store))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, store: &Store) -> anyhow::Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        store::write_atomic(&Self::path(store), &json)?;
        Ok(())
    }
}

/// Holds the advisory lock while alive.
pub struct Lock(#[allow(dead_code)] File);

/// Take the single-instance lock, or `None` if another process holds it.
pub fn try_lock(store: &Store) -> anyhow::Result<Option<Lock>> {
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(store.root().join("lock"))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(Lock(f))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Retry delays after consecutive failures (minutes).
pub const BACKOFF_MINUTES: [i64; 5] = [1, 2, 5, 15, 60];

pub fn backoff(attempts: u32) -> chrono::Duration {
    let i = (attempts.max(1) as usize - 1).min(BACKOFF_MINUTES.len() - 1);
    chrono::Duration::minutes(BACKOFF_MINUTES[i])
}
