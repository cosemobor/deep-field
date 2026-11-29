//! The curated catalogue: NASA Image Library ids grouped by category, served
//! from the repo. Drives hourly / every-3h changes, categories, and the
//! fallback when the Image of the Day is unusable.
//!
//! **The pick is the same for everyone.** It is a pure function of the
//! catalogue version, the selected categories, the slot ordinal and the
//! monitor rank:
//!
//! 1. Merge the selected categories' items, de-duplicate by `nasa_id`, sort.
//! 2. Shuffle once with Fisher–Yates driven by `splitmix64`, seeded from
//!    `sha256("wallpapers/v1|{version}|{sorted category ids}")`.
//! 3. `pick = perm[(slot × monitor_count + monitor_rank) mod len]`.
//!
//! No repeats within a full cycle, no local history, identical on every
//! machine. Changing this is a breaking change (golden tests guard it).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::SourceError;
use crate::model::Rights;

pub const SCHEMA: u32 = 1;
/// Where the app fetches the live catalogue.
pub const CATALOGUE_URL: &str =
    "https://raw.githubusercontent.com/cosemobor/wallpapers/main/catalogue/catalogue.json";
/// Copy built into the binary, used when the network and cache are unavailable.
pub const EMBEDDED: &str = include_str!("../../../catalogue/catalogue.json");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Catalogue {
    pub schema: u32,
    pub version: u32,
    pub generated: String,
    pub categories: Vec<Category>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub nasa_id: String,
    pub title: String,
    pub credit: String,
    pub width: u32,
    pub height: u32,
    pub rights: Rights,
}

impl Catalogue {
    pub fn parse(json: &str) -> Result<Self, SourceError> {
        let c: Catalogue = serde_json::from_str(json)
            .map_err(|e| SourceError::Parse(format!("catalogue: {e}")))?;
        if c.schema != SCHEMA {
            return Err(SourceError::Parse(format!(
                "unsupported catalogue schema {}",
                c.schema
            )));
        }
        Ok(c)
    }

    pub fn embedded() -> Self {
        Self::parse(EMBEDDED).expect("embedded catalogue is valid (checked by tests)")
    }

    /// The merged, sorted, de-duplicated pool for these categories (empty
    /// selection means all), plus the sorted category ids used for seeding.
    fn pool(&self, selected: &[String]) -> (Vec<&Item>, Vec<String>) {
        // Unknown ids (e.g. a category removed in a newer catalogue) are
        // ignored; if none of the selection exists, use every category.
        let known = |c: &&Category| selected.contains(&c.id);
        let any_known = self.categories.iter().any(|c| known(&c));
        let mut ids: Vec<String> = self
            .categories
            .iter()
            .filter(|c| selected.is_empty() || !any_known || known(c))
            .map(|c| c.id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        let mut items: Vec<&Item> = self
            .categories
            .iter()
            .filter(|c| ids.contains(&c.id))
            .flat_map(|c| &c.items)
            .collect();
        items.sort_by(|a, b| a.nasa_id.cmp(&b.nasa_id));
        items.dedup_by(|a, b| a.nasa_id == b.nasa_id);
        (items, ids)
    }

    /// The shuffled order for these categories.
    pub fn order(&self, selected: &[String]) -> Vec<&Item> {
        let (mut items, ids) = self.pool(selected);
        let mut digest = Sha256::new();
        digest.update(format!("wallpapers/v1|{}|{}", self.version, ids.join(",")));
        let hash = digest.finalize();
        let seed = u64::from_le_bytes(hash[..8].try_into().expect("8 bytes"));
        let mut rng = SplitMix64(seed);
        for i in (1..items.len()).rev() {
            let j = (rng.next() % (i as u64 + 1)) as usize;
            items.swap(i, j);
        }
        items
    }

    /// The image for a slot and monitor. `offset` steps forward in the same
    /// order (used to skip an image that fails validation, deterministically).
    pub fn pick(
        &self,
        selected: &[String],
        slot: i64,
        monitor_rank: usize,
        monitor_count: usize,
        offset: usize,
    ) -> Option<&Item> {
        let order = self.order(selected);
        if order.is_empty() {
            return None;
        }
        let len = order.len() as i64;
        let idx = (slot * monitor_count.max(1) as i64 + monitor_rank as i64 + offset as i64)
            .rem_euclid(len);
        Some(order[idx as usize])
    }

    pub fn category_ids(&self) -> Vec<&str> {
        self.categories.iter().map(|c| c.id.as_str()).collect()
    }
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn cat(n: usize) -> Catalogue {
        let item = |i: usize| Item {
            nasa_id: format!("ID{i:03}"),
            title: format!("Image {i}"),
            credit: "NASA".into(),
            width: 6000,
            height: 2000,
            rights: Rights::NasaPublicDomain,
        };
        Catalogue {
            schema: 1,
            version: 1,
            generated: "2026-11-28".into(),
            categories: vec![
                Category {
                    id: "webb".into(),
                    name: "Webb".into(),
                    items: (0..n).map(item).collect(),
                },
                // Overlaps with "webb" to exercise de-duplication.
                Category {
                    id: "hubble".into(),
                    name: "Hubble".into(),
                    items: (n / 2..n + 5).map(item).collect(),
                },
            ],
        }
    }

    #[test]
    fn embedded_catalogue_is_valid() {
        let c = Catalogue::embedded();
        assert_eq!(c.schema, SCHEMA);
        assert!(
            c.categories.iter().all(|c| !c.items.is_empty()),
            "every category has items"
        );
    }

    // Golden vector: if this changes, every user's pick changes. Only update
    // deliberately, together with the "wallpapers/v1" salt.
    #[test]
    fn golden_order() {
        let c = cat(10);
        let got: Vec<&str> = c
            .order(&["webb".into()])
            .iter()
            .map(|i| i.nasa_id.as_str())
            .collect();
        assert_eq!(
            got, GOLDEN_WEBB_V1,
            "pick order changed: this breaks same-for-everyone"
        );
    }
    const GOLDEN_WEBB_V1: &[&str] = &[
        "ID001", "ID003", "ID002", "ID006", "ID007", "ID004", "ID005", "ID009", "ID008", "ID000",
    ];

    #[test]
    fn no_repeats_within_a_cycle() {
        let c = cat(40);
        let sel = vec!["webb".to_string()];
        let picks: HashSet<&str> = (0..40)
            .map(|s| c.pick(&sel, s, 0, 1, 0).unwrap().nasa_id.as_str())
            .collect();
        assert_eq!(picks.len(), 40);
    }

    #[test]
    fn monitors_get_different_images() {
        let c = cat(40);
        let sel = vec!["webb".to_string()];
        let a = c.pick(&sel, 7, 0, 2, 0).unwrap();
        let b = c.pick(&sel, 7, 1, 2, 0).unwrap();
        assert_ne!(a.nasa_id, b.nasa_id);
    }

    #[test]
    fn category_order_does_not_matter_and_dedupes() {
        let c = cat(10);
        let a: Vec<_> = c
            .order(&["webb".into(), "hubble".into()])
            .iter()
            .map(|i| &i.nasa_id)
            .cloned()
            .collect();
        let b: Vec<_> = c
            .order(&["hubble".into(), "webb".into()])
            .iter()
            .map(|i| &i.nasa_id)
            .cloned()
            .collect();
        assert_eq!(a, b);
        assert_eq!(a.len(), 15, "ID000..ID014 with overlaps removed");
        // Empty selection means all categories.
        assert_eq!(c.order(&[]).len(), 15);
    }

    #[test]
    fn version_bump_reshuffles() {
        let mut c = cat(20);
        let before: Vec<_> = c.order(&[]).iter().map(|i| i.nasa_id.clone()).collect();
        c.version = 2;
        let after: Vec<_> = c.order(&[]).iter().map(|i| i.nasa_id.clone()).collect();
        assert_ne!(before, after);
    }

    #[test]
    fn negative_slots_and_offsets_are_safe() {
        let c = cat(5);
        assert!(c.pick(&[], -3, 0, 1, 0).is_some());
        assert_ne!(c.pick(&[], 0, 0, 1, 0), c.pick(&[], 0, 0, 1, 1));
        // A category that no longer exists falls back to all categories.
        assert_eq!(
            c.pick(&["nope".into()], 0, 0, 1, 0),
            c.pick(&[], 0, 0, 1, 0)
        );
    }
}
