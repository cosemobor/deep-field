//! Keeping Library search to natural scenery (the same rules the curated
//! collection was built with in `catalogue/curate.py`), and the missions
//! users can narrow a search to.

/// Rejected anywhere in the title or keywords: people, hardware, events, art.
const EXCLUDE: &[&str] = &[
    "astronaut",
    "astronauts",
    "cosmonaut",
    "crew",
    "crewmember",
    "portrait",
    "ceremony",
    "visit",
    "visits",
    "briefing",
    "press",
    "conference",
    "administrator",
    "engineer",
    "engineers",
    "technician",
    "employee",
    "team",
    "training",
    "spacesuit",
    "suit",
    "mission control",
    "workers",
    "award",
    "interview",
    "rollout",
    "launch",
    "liftoff",
    "rocket",
    "spacecraft assembly",
    "clean room",
    "test stand",
    "mockup",
    "artist's concept",
    "artist concept",
    "illustration",
    "rendering",
    "infographic",
    "chart",
    "diagram",
    "animation",
];

/// Rejected in the title only (fine as a keyword).
const TITLE_ONLY: &[&str] = &[
    "festival",
    "patch",
    "group photo",
    "update",
    "map",
    "traverse",
    "testing",
    "airventure",
    "mirror",
    "deployment",
    "conception",
    "speakers",
    "summit",
    "delivery",
    "servicing",
    "sts",
    "mercury 7",
    "simulation",
    "visualization",
    "mcc",
    "gnc",
    "opf",
    "control room",
    "flight control",
    "facility",
    "mission patch",
    "assembly",
    "installation",
    "concept",
    "concepts",
    "lander",
    "event",
    "celebration",
    "prelaunch",
    "creative photography",
    "annotated",
    "labeled",
];

fn has_term(text: &str, term: &str) -> bool {
    text.match_indices(term).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + term.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphabetic())
            && !after.is_some_and(|c| c.is_ascii_alphabetic())
    })
}

/// Whether a Library result looks like natural scenery.
pub fn is_scenery(title: &str, keywords: &[String]) -> bool {
    let title_l = title.to_lowercase().replace('\u{2019}', "'");
    let text = format!("{title_l} {}", keywords.join(" ").to_lowercase());
    !EXCLUDE.iter().any(|t| has_term(&text, t)) && !TITLE_ONLY.iter().any(|t| has_term(&title_l, t))
}

/// Credits that carry their own licence (Creative Commons, ©). NASA's
/// guidelines leave those rights with the holder, so they are left out.
pub fn has_own_licence(credit: &str) -> bool {
    let c = credit.to_lowercase();
    c.contains('©')
        || c.contains("(c)")
        || c.contains("copyright")
        || c.contains("cc by")
        || c.contains("creative commons")
}

/// Centers whose Library images are mostly science and scenery: JPL
/// (planets, Mars), Goddard (Hubble, Webb, the Sun, Earth science), Johnson
/// (station Earth photography, Artemis views) and Marshall (Chandra).
/// Others mostly publish launches, events and people.
const SCENERY_CENTERS: &[&str] = &["JPL", "GSFC", "JSC", "MSFC"];

/// Subjects that are scenery whoever published them (Headquarters and
/// Glenn photograph eclipses; Kennedy catches the odd aurora).
const ALWAYS_SCENERY: &[&str] = &["eclipse", "aurora", "aurora borealis", "northern lights"];

/// Whether a Library result comes from a center that publishes scenery, or
/// is clearly a sky subject from any center.
pub fn from_scenery_source(center: Option<&str>, title: &str, keywords: &[String]) -> bool {
    if center.is_some_and(|c| SCENERY_CENTERS.iter().any(|s| c.eq_ignore_ascii_case(s))) {
        return true;
    }
    let text = format!("{} {}", title, keywords.join(" ")).to_lowercase();
    ALWAYS_SCENERY.iter().any(|t| has_term(&text, t))
}

/// Station photos are titled by their frame id (`iss072e905240`); give them
/// a readable title.
pub fn tidy_title(title: &str) -> String {
    let t = title.trim();
    let lower = t.to_ascii_lowercase();
    let frame_id = lower.starts_with("iss")
        && lower.contains('e')
        && lower
            .chars()
            .skip(3)
            .all(|c| c.is_ascii_digit() || c == 'e');
    if frame_id {
        "Earth from the International Space Station".into()
    } else {
        t.to_owned()
    }
}

/// A mission or observatory to narrow a search to.
#[derive(Debug, Clone, Copy)]
pub struct Mission {
    pub id: &'static str,
    pub label: &'static str,
    /// Added to the search words.
    pub query: &'static str,
}

pub const MISSIONS: &[Mission] = &[
    Mission {
        id: "artemis",
        label: "Artemis",
        query: "Artemis",
    },
    Mission {
        id: "apollo",
        label: "Apollo",
        query: "Apollo",
    },
    Mission {
        id: "iss",
        label: "Space Station (Earth views)",
        query: "Earth observation",
    },
    Mission {
        id: "hubble",
        label: "Hubble",
        query: "Hubble",
    },
    Mission {
        id: "webb",
        label: "James Webb",
        query: "Webb",
    },
    Mission {
        id: "chandra",
        label: "Chandra",
        query: "Chandra",
    },
    Mission {
        id: "spitzer",
        label: "Spitzer",
        query: "Spitzer",
    },
    Mission {
        id: "perseverance",
        label: "Perseverance (Mars)",
        query: "Perseverance Mars",
    },
    Mission {
        id: "curiosity",
        label: "Curiosity (Mars)",
        query: "Curiosity Mars",
    },
    Mission {
        id: "juno",
        label: "Juno (Jupiter)",
        query: "Juno Jupiter",
    },
    Mission {
        id: "cassini",
        label: "Cassini (Saturn)",
        query: "Cassini Saturn",
    },
    Mission {
        id: "new_horizons",
        label: "New Horizons (Pluto)",
        query: "New Horizons",
    },
    Mission {
        id: "voyager",
        label: "Voyager",
        query: "Voyager",
    },
    Mission {
        id: "sdo",
        label: "Solar Dynamics Observatory (Sun)",
        query: "Solar Dynamics Observatory",
    },
    Mission {
        id: "lro",
        label: "Lunar Reconnaissance Orbiter",
        query: "Lunar Reconnaissance Orbiter",
    },
    Mission {
        id: "landsat",
        label: "Landsat (Earth)",
        query: "Landsat",
    },
];

pub fn mission(id: &str) -> Option<&'static Mission> {
    MISSIONS.iter().find(|m| m.id == id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn credits_with_their_own_licence() {
        assert!(super::has_own_licence(
            "Enhanced Image by Gerald Eichstadt and Sean Doran (CC BY-NC-SA)"
        ));
        assert!(super::has_own_licence("© Jane Doe"));
        assert!(!super::has_own_licence("NASA/JPL-Caltech/MSSS"));
        assert!(!super::has_own_licence("ESA/Hubble & NASA"));
    }

    use super::*;

    fn kw(k: &[&str]) -> Vec<String> {
        k.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn keeps_scenery_and_drops_people_and_hardware() {
        assert!(is_scenery("Carina Nebula", &kw(&["Webb", "nebula"])));
        assert!(is_scenery("Saturn's Rings in Natural Color", &[]));
        assert!(!is_scenery("Astronaut Christina Koch", &[]));
        assert!(!is_scenery("Earth", &kw(&["Expedition 70", "crew"])));
        assert!(!is_scenery("Artemis II Launch", &[]));
        assert!(!is_scenery("Artist's Concept of Exoplanet", &[]));
        assert!(!is_scenery("Jezero Crater Map", &[]));
        // Whole words only: "suitable" is not "suit", "teams" is not "team".
        assert!(is_scenery("A Suitable Sunrise", &[]));
        // But "map" as a keyword is fine; only titles are checked for it.
        assert!(is_scenery("Olympus Mons", &kw(&["map"])));
    }

    #[test]
    fn scenery_sources() {
        assert!(from_scenery_source(Some("JPL"), "Saturn", &[]));
        assert!(from_scenery_source(Some("gsfc"), "Sun", &[]));
        assert!(!from_scenery_source(Some("KSC"), "Rollout", &[]));
        assert!(!from_scenery_source(Some("HQ"), "Administrator visit", &[]));
        assert!(!from_scenery_source(None, "Something", &[]));
        assert!(from_scenery_source(
            Some("HQ"),
            "2024 Total Solar Eclipse",
            &[]
        ));
        assert!(from_scenery_source(
            Some("KSC"),
            "Aurora Borealis at Kennedy",
            &[]
        ));
        assert!(!is_scenery(
            "Artists Conception of Cassini Saturn Orbit Insertion",
            &[]
        ));
        assert!(!is_scenery("STS-61", &[]));
        assert!(!is_scenery("Artemis I MCC OPF", &[]));
    }

    #[test]
    fn station_frame_ids_get_a_title() {
        assert_eq!(
            tidy_title("iss072e905240"),
            "Earth from the International Space Station"
        );
        assert_eq!(tidy_title("Aurora over Canada"), "Aurora over Canada");
        assert_eq!(tidy_title("Issue 4"), "Issue 4");
    }

    #[test]
    fn missions_are_unique() {
        for (i, m) in MISSIONS.iter().enumerate() {
            assert!(MISSIONS[i + 1..].iter().all(|o| o.id != m.id));
        }
        assert_eq!(mission("hubble").unwrap().query, "Hubble");
    }
}
