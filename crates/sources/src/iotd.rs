//! NASA Image of the Day: the default daily source.
//!
//! RSS 2.0 at <https://www.nasa.gov/feeds/iotd-feed/>, about one item per
//! weekday. Items have no credit or dimension fields, so the credit is taken
//! from a "credit:" phrase in the caption when present, otherwise "NASA".
//! "Today's" image is the newest valid item, so weekends keep Friday's image
//! and everyone sees the same one.

use chrono::{DateTime, NaiveDate};
use url::Url;

use crate::SourceError;
use crate::model::{Candidate, Credit, Rights, SourceKind, clean_credit, clean_text, https};
use crate::validate;

pub const FEED_URL: &str = "https://www.nasa.gov/feeds/iotd-feed/";

#[derive(Debug, Clone, PartialEq)]
pub struct FeedItem {
    pub title: String,
    pub link: String,
    pub description: String,
    pub enclosure_url: String,
    pub enclosure_type: String,
    pub enclosure_length: Option<u64>,
    pub published: Option<NaiveDate>,
}

/// Parse the feed. Items are returned in feed order (newest first).
pub fn parse_feed(xml: &str) -> Result<Vec<FeedItem>, SourceError> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| SourceError::Parse(format!("feed XML: {e}")))?;
    let text = |n: roxmltree::Node, tag: &str| {
        n.children()
            .find(|c| c.has_tag_name(tag))
            .and_then(|c| c.text())
            .map(str::to_owned)
            .unwrap_or_default()
    };
    let items = doc
        .descendants()
        .filter(|n| n.has_tag_name("item"))
        .filter_map(|item| {
            let enc = item.children().find(|c| c.has_tag_name("enclosure"))?;
            Some(FeedItem {
                title: clean_text(&text(item, "title")),
                link: text(item, "link").trim().to_owned(),
                description: clean_text(&text(item, "description")),
                enclosure_url: enc.attribute("url")?.to_owned(),
                enclosure_type: enc.attribute("type").unwrap_or_default().to_owned(),
                enclosure_length: enc.attribute("length").and_then(|l| l.parse().ok()),
                published: DateTime::parse_from_rfc2822(text(item, "pubDate").trim())
                    .ok()
                    .map(|d| d.date_naive()),
            })
        })
        .collect();
    Ok(items)
}

/// Pull "Image credit: X" / "Credit: X" out of a caption.
pub fn credit_from_description(desc: &str) -> Option<String> {
    let lower = desc.to_ascii_lowercase();
    let start = ["image credit:", "photo credit:", "credit:"]
        .iter()
        .find_map(|k| lower.find(k).map(|i| i + k.len()))?;
    let rest = desc[start..].trim();
    // Stop at the end of the sentence (a period followed by a space and a capital, or the end).
    let mut end = rest.len();
    for (i, _) in rest.match_indices(". ") {
        if rest[i + 2..].chars().next().is_some_and(char::is_uppercase) {
            end = i;
            break;
        }
    }
    let c = clean_credit(rest[..end].trim_end_matches('.'));
    (!c.is_empty() && c.len() < 200).then_some(c)
}

fn slug(link: &str, fallback: &str) -> String {
    link.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

impl FeedItem {
    /// Turn a feed item into a candidate, or explain why it can't be used.
    pub fn to_candidate(&self) -> Result<Candidate, SourceError> {
        if !self.enclosure_type.starts_with("image/") {
            return Err(SourceError::Rejected(format!(
                "not an image ({})",
                self.enclosure_type
            )));
        }
        let image_url =
            https(&self.enclosure_url).map_err(|e| SourceError::Parse(e.to_string()))?;
        validate::check_url(&image_url)?;
        validate::check_title(&self.title)?;
        validate::check_announced_size(self.enclosure_length)?;
        let credit =
            credit_from_description(&self.description).unwrap_or_else(|| "NASA".to_owned());
        // The "View on NASA" link must stay on NASA's site.
        let page = https(&self.link)
            .ok()
            .filter(validate::is_nasa_url)
            .map_or_else(|| Url::parse(crate::iotd::FEED_URL), Ok)
            .map_err(|e| SourceError::Parse(e.to_string()))?;
        Ok(Candidate {
            id: format!("iotd:{}", slug(&self.link, &self.title)),
            credit: Credit {
                title: self.title.clone(),
                rights: Rights::from_credit(&credit),
                credit,
                source: SourceKind::ImageOfTheDay,
                source_url: page,
                date: self.published,
                description: Some(self.description.clone()).filter(|d| !d.is_empty()),
            },
            image_url,
            expected_bytes: self.enclosure_length,
            dims: None,
        })
    }
}

/// Valid scenery candidates, newest first. The caller tries them in order
/// (the first is "today's"; later ones are fallbacks if a download turns out
/// unusable). Photos of people, events and hardware are skipped, so on those
/// days the newest nature or space scene is shown instead.
pub fn candidates(items: &[FeedItem]) -> Vec<Candidate> {
    items
        .iter()
        .filter(|i| is_scenery(&i.title))
        .filter_map(|i| i.to_candidate().ok())
        .collect()
}

/// Title words that mark a photo of people, an event or hardware rather than
/// a natural scene. The feed has no tags, so titles are all we have; the list
/// is tuned against real feed titles (see the tests).
const NOT_SCENERY_WORDS: &[&str] = &[
    "administrator",
    "aircraft",
    "annotations",
    "astronaut",
    "astronauts",
    "attends",
    "briefing",
    "building",
    "cells",
    "ceremony",
    "chapea",
    "conference",
    "cosmonaut",
    "crew",
    "encapsulation",
    "engine",
    "engineer",
    "engineers",
    "engines",
    "igniting",
    "interview",
    "kennedy",
    "launch",
    "launches",
    "liftoff",
    "marshall",
    "mockup",
    "pilot",
    "pilots",
    "practicing",
    "probe",
    "processing",
    "rocket",
    "rover",
    "samples",
    "selfie",
    "shuttle",
    "spacesuit",
    "spacewalk",
    "splashdown",
    "stage",
    "stennis",
    "sunshade",
    "team",
    "technician",
    "technicians",
    "test",
    "testing",
    "tests",
    "thunderbirds",
    "tour",
    "training",
    "unveils",
    "visit",
    "visits",
    "vs",
];
const NOT_SCENERY_PHRASES: &[&str] = &["comes together", "heat shield"];

/// Whether a feed title looks like a nature or space scene.
pub fn is_scenery(title: &str) -> bool {
    let lower = title.to_lowercase();
    if NOT_SCENERY_PHRASES.iter().any(|p| lower.contains(p)) {
        return false;
    }
    !lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| NOT_SCENERY_WORDS.contains(&w))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = include_str!("../tests/fixtures/iotd/iotd-feed_2026-11-28.xml");
    const ONE: &str = include_str!("../tests/fixtures/iotd/iotd-feed_one_item_png.xml");
    const EMPTY: &str = include_str!("../tests/fixtures/iotd/iotd-feed_empty.xml");

    #[test]
    fn parses_the_real_feed() {
        let items = parse_feed(FEED).unwrap();
        assert_eq!(items.len(), 60);
        assert!(
            items
                .iter()
                .all(|i| i.enclosure_url.starts_with("https://"))
        );
        assert!(items.iter().all(|i| i.published.is_some()));
        // Newest first.
        assert!(items[0].published >= items[59].published);
        let c = candidates(&items);
        assert!(!c.is_empty());
        assert!(c[0].id.starts_with("iotd:"));
        assert_eq!(c[0].credit.source, SourceKind::ImageOfTheDay);
    }

    #[test]
    fn extracts_credit_and_escapes() {
        let items = parse_feed(ONE).unwrap();
        assert_eq!(
            items[0].title,
            "Cassiopeia A & Webb MIRI (trimmed test item)"
        );
        let c = items[0].to_candidate().unwrap();
        assert_eq!(
            c.credit.credit,
            "NASA, ESA, CSA, STScI, Danny Milisavljevic (Purdue University)"
        );
        assert_eq!(c.credit.rights, Rights::ThirdParty);
        assert_eq!(c.id, "iotd:cas-a-webb-miri");
        assert_eq!(c.expected_bytes, Some(9_075_188));
    }

    #[test]
    fn defaults_credit_to_nasa() {
        assert_eq!(
            credit_from_description("An astronaut stands in the VAB."),
            None
        );
        assert_eq!(
            credit_from_description("Shot at dawn. Credit: NASA/Bill Ingalls").as_deref(),
            Some("NASA/Bill Ingalls")
        );
    }

    #[test]
    fn keeps_scenery_and_skips_people_events_and_hardware() {
        let items = parse_feed(FEED).unwrap();
        let kept: Vec<String> = candidates(&items)
            .into_iter()
            .map(|c| c.credit.title)
            .collect();
        // Today's item is an astronaut photo, so the newest scene leads.
        assert_eq!(kept[0], "Eye of the Sahara");
        for t in [
            "Webb Reveals New Details in Supernova Remnant",
            "Lake Pelku",
            "Midwestern City Lights",
            "Martian Dawn",
            "Star Trails",
            "Space Station View of Earth at Night",
            "Indonesia's Anak Krakatau",
            "August Lunar Eclipse Rises Over Louisiana",
        ] {
            assert!(kept.iter().any(|k| k == t), "should keep {t}");
        }
        for t in [
            "Artemis III Astronaut Andre Douglas Visits VAB",
            "NASA Astronaut Christina Koch at Eagles vs. Rams",
            "CHAPEA Crew Leaves a Mark",
            "RS-25 Engine Tests at NASA Stennis",
            "NASA's X-59 Aircraft and Test Pilot",
            "Empire State Building Goes Gold for Voyager",
            "Artemis II Heat Shield After Splashdown",
            "COSI Telescope Comes Together",
            "Space Selfie",
        ] {
            assert!(!kept.iter().any(|k| k == t), "should skip {t}");
        }
        assert!(kept.len() >= 25, "kept {}", kept.len());
    }

    #[test]
    fn empty_feed_has_no_candidates() {
        assert!(candidates(&parse_feed(EMPTY).unwrap()).is_empty());
    }

    #[test]
    fn rejects_non_images() {
        let mut item = parse_feed(ONE).unwrap().remove(0);
        item.enclosure_type = "video/mp4".into();
        assert!(item.to_candidate().is_err());
    }
}
