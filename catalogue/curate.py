#!/usr/bin/env python3
"""Propose catalogue entries from the NASA Image Library.

Searches each category's queries/albums on images-api.nasa.gov, keeps images
whose original is large and suits wide screens (same scoring as the Rust
`imaging::score`), and writes:

  catalogue/proposed.json  every candidate with its scores
  catalogue/review.html    a contact sheet for the owner to review

Then, after review, `--merge decisions.json` writes catalogue.json from the
accepted ids and bumps the version. `--accept-all` skips review (used for the
unreviewed starter catalogue).

Standard library only. Polite: one request at a time with a short delay.
"""

from __future__ import annotations

import argparse
import datetime as dt
import html
import json
import re
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path

API = "https://images-api.nasa.gov"
HERE = Path(__file__).resolve().parent
UA = "deep-field-unofficial-curation (+https://github.com/cosemobor/deep-field)"

# Category id -> (display name, [seed search queries], [album names])
# Named seeds: famous targets/scenes; the top results of each query are screened.
CATEGORIES: dict[str, tuple[str, list[str], list[str]]] = {
    "galaxies_nebulae": ("Galaxies & nebulae", [
        'Pillars of Creation',
        'Carina Nebula',
        'Orion Nebula',
        'Crab Nebula',
        'Helix Nebula',
        'Ring Nebula',
        'Southern Ring Nebula',
        'Eagle Nebula',
        'Lagoon Nebula',
        'Horsehead Nebula',
        'Tarantula Nebula',
        "Cat's Eye Nebula",
        'Andromeda Galaxy',
        'Whirlpool Galaxy',
        'Sombrero Galaxy',
        'Pinwheel Galaxy',
        'Cartwheel Galaxy',
        "Stephan's Quintet",
        'Antennae Galaxies',
        'Large Magellanic Cloud',
        'Small Magellanic Cloud',
        'Westerlund 2',
        'Butterfly Nebula',
        'Bubble Nebula',
        'Veil Nebula',
        'Rho Ophiuchi',
        'Cosmic Cliffs',
        'Phantom Galaxy',
        'Hubble Ultra Deep Field',
        'Trifid Nebula',
        'Omega Nebula',
        'Cygnus Loop',
        'Cassiopeia A',
        'Centaurus A',
        'Triangulum Galaxy',
        'Black Eye Galaxy',
        'Cigar Galaxy M82',
        'Messier 87',
        'Milky Way galactic center',
        'Sculptor Galaxy',
        'Tadpole Galaxy',
        'Eta Carinae',
        'Serpens Nebula',
        'Flame Nebula',
        'Heart Nebula',
        'North America Nebula',
        'Rosette Nebula',
        'Cone Nebula',
        'Dumbbell Nebula',
        'Owl Nebula',
    ], []),
    "hubble": ("Hubble", [
        'hubble Pillars of Creation',
        'hubble Carina Nebula',
        'hubble Orion Nebula',
        'hubble Crab Nebula',
        'hubble Helix Nebula',
        'hubble Ring Nebula',
        'hubble Eagle Nebula',
        'hubble Lagoon Nebula',
        'hubble Horsehead Nebula',
        'hubble Tarantula Nebula',
        "hubble Cat's Eye Nebula",
        'hubble Andromeda Galaxy',
        'hubble Whirlpool Galaxy',
        'hubble Sombrero Galaxy',
        'hubble Pinwheel Galaxy',
        'hubble Cartwheel Galaxy',
        "hubble Stephan's Quintet",
        'hubble Antennae Galaxies',
        'hubble Butterfly Nebula',
        'hubble Bubble Nebula',
        'hubble Veil Nebula',
        'hubble Ultra Deep Field',
        'hubble Extreme Deep Field',
        'hubble Centaurus A',
        'hubble Triangulum Galaxy',
        'hubble Black Eye Galaxy',
        'hubble Cigar Galaxy',
        'hubble M87 jet',
        'hubble Eta Carinae',
        'hubble Omega Centauri',
        'hubble globular cluster',
        'hubble spiral galaxy',
        'hubble galaxy cluster',
        'hubble gravitational lens',
        'hubble Jupiter',
        'hubble Saturn',
        'hubble Mars',
        'hubble Neptune',
        'hubble Uranus',
        'hubble supernova remnant',
        'hubble planetary nebula',
        'hubble Sculptor Galaxy',
        'hubble Tadpole Galaxy',
        'hubble Trifid Nebula',
        'hubble Hourglass Nebula',
        'hubble Red Spider Nebula',
        'hubble Southern Crab Nebula',
        'hubble Westerlund 2',
        'hubble Hubble Legacy Field',
    ], []),
    "webb": ("Webb", [
        'webb Cosmic Cliffs',
        'webb Southern Ring Nebula',
        "webb Stephan's Quintet",
        'webb Carina Nebula',
        'webb SMACS 0723 deep field',
        'webb Pillars of Creation',
        'webb Cartwheel Galaxy',
        'webb Tarantula Nebula',
        'webb Phantom Galaxy',
        'webb Orion Nebula',
        'webb Ring Nebula',
        'webb Cassiopeia A',
        'webb Jupiter',
        'webb Neptune',
        'webb Uranus',
        'webb Saturn',
        'webb Rho Ophiuchi',
        "webb Pandora's Cluster",
        'webb Sombrero Galaxy',
        'webb Whirlpool Galaxy',
        'webb Butterfly Nebula',
        'webb Crab Nebula',
        'webb Westerlund 1',
        'webb Westerlund 2',
        'webb NGC 346',
        'webb Lynds 483',
        'webb Wolf-Rayet WR 124',
        "webb Cat's Eye Nebula",
        'webb Herbig-Haro 211',
        'webb Sagittarius C',
        'webb Sagittarius B2',
        'webb Webb deep field',
        'webb galaxy cluster',
        'webb Antennae',
        'webb Lyra',
        'webb Trifid Nebula',
        'webb Pismis 24',
        'webb Serpens Nebula',
        'webb Andromeda Galaxy',
        'webb Large Magellanic Cloud',
        'webb exoplanet atmosphere',
        'webb Flame Nebula',
        'webb Horsehead Nebula',
        'webb NGC 604',
        'webb Sunburst Arc',
        'webb Cosmic Owl',
        "webb Hoag's Object",
        'webb Apep',
        'webb Fomalhaut',
        'webb Cygnus X',
    ], []),
    "earth": ("Earth from space", [
        'Sahara',
        'Himalaya',
        'Bahamas',
        'Great Barrier Reef',
        'Amazon river',
        'Grand Canyon',
        'hurricane from space',
        'Earth limb',
        'Nile delta',
        'Icelandic glacier',
        'Mount Everest from space',
        'Namib desert',
        'Richat Structure',
        'Lake Eyre',
        'Mississippi delta',
        'Persian Gulf',
        'Red Sea',
        'Alps from space',
        'Greenland ice',
        'Antarctica',
        'Lake Baikal',
        'Yellowstone',
        'Mount Fuji',
        'Italy from space',
        'Florida from space',
        'Nile River',
        'Ganges delta',
        'Okavango Delta',
        'Lake Chad',
        'Kamchatka volcano',
        'Etna eruption',
        'Hawaii volcano',
        'Galapagos',
        'Maldives atolls',
        'Dubai',
        'Strait of Gibraltar',
        'Tibetan plateau',
        'Gobi desert',
        'Taklamakan',
        'Atacama',
        'Andes',
        'Patagonia glacier',
        'Alaska glacier',
        'Svalbard',
        'Tornado cloud ISS',
        'typhoon ISS',
        'sunset Earth horizon ISS',
        'Earth horizon ISS',
        'phytoplankton bloom',
        'Aral Sea',
        'Dead Sea',
        'Rub al Khali',
        'Earth from Apollo',
        'Earth Blue Marble',
    ], []),
    "planets_moons": ("Planets & moons", [
        'Jupiter Great Red Spot',
        'Jupiter Juno',
        'Saturn rings Cassini',
        'Saturn hexagon',
        'Earth and Moon from Cassini',
        'Pale Blue Dot',
        'Pluto New Horizons',
        'Pluto Charon',
        'Europa',
        'Enceladus plumes',
        'Io volcano',
        'Titan',
        'Neptune Voyager',
        'Uranus rings',
        'Venus Mariner',
        'Venus Magellan',
        'Mercury Messenger',
        'Ceres Dawn',
        'Vesta Dawn',
        'Ganymede',
        'Callisto',
        'Triton',
        'Saturn Cassini storm',
        'Saturn moons',
        'Jupiter Voyager',
        'Jupiter moons Galileo',
        'Mimas',
        'Iapetus',
        'Rhea',
        'Dione',
        'Phobos',
        'Deimos',
        'comet 67P Rosetta',
        'Arrokoth',
        'Bennu',
        'Ryugu',
        'Eros',
        'Charon',
        'Mercury surface',
        'Venus clouds',
        'Uranus Hubble',
        'Neptune Hubble',
        'Saturn Hubble',
        'Jupiter Hubble',
        'Saturn aurora',
        'Jupiter aurora',
        'Saturn rings shadow',
        'Titan lakes',
        'Enceladus',
        'Jupiter south pole',
    ], []),
    "mars": ("Mars", [
        'Gale Crater',
        'Mount Sharp',
        'Valles Marineris',
        'Olympus Mons',
        'Jezero Crater',
        'Victoria Crater',
        'Mars sunset',
        'Mars dust devil',
        'Mars dunes HiRISE',
        'Mars polar ice cap',
        'Endurance crater',
        'Curiosity panorama',
        'Perseverance panorama',
        'Opportunity panorama',
        'Spirit rover Columbia Hills',
        'Mars Reconnaissance Orbiter HiRISE',
        'Mars gullies',
        'Mars recurring slope lineae',
        'Mars north pole',
        'Mars south pole',
        'Mars Viking',
        'Mars Global Surveyor',
        'Mars Odyssey THEMIS',
        'Mars Express',
        'Mars Hellas',
        'Mars Tharsis',
        'Mars canyon',
        'Mars river delta',
        'Mars layered rocks',
        'Mars sand dunes',
        'Mars clouds',
        'Mars Phobos',
        'Mars Cerberus Fossae',
        'Mars crater lake',
        'Mars Arsia Mons',
        'Mars Gusev Crater',
        'Mars Meridiani',
        'Mars Mawrth Vallis',
        'Mars Nili Fossae',
        'Mars avalanche',
        'Mars sunrise',
        'Mars selfie',
        'Mars blue sunset',
        'Mars Kimberley',
        'Mars Yellowknife Bay',
        'Mars Pahrump Hills',
        'Mars Glen Torridon',
        'Mars Santa Maria crater',
        'Mars Eberswalde',
    ], []),
    "moon": ("The Moon", [
        'Earthrise',
        'Blue Marble',
        'lunar far side',
        'Tycho crater',
        'Copernicus crater',
        'full moon',
        'lunar eclipse',
        'supermoon',
        'LRO south pole',
        'Moon from International Space Station',
        'Moon crescent',
        'Moon limb',
        'Moon Earth horizon',
        'Apollo 8 Earthrise',
        'Apollo 17 Blue Marble',
        'Apollo lunar panorama',
        'Apollo moon surface',
        'Orientale basin',
        'Mare Imbrium',
        'Aristarchus crater',
        'Shackleton crater',
        'lunar south pole',
        'lunar north pole',
        'Moon mosaic',
        'LRO Earthrise',
        'Moon Galileo',
        'Moon Clementine',
        'Moon Chandrayaan',
        'Moon GRAIL',
        'lunar craters',
        'moon phases',
        'Moon blood moon',
        'Moon rising',
        'Moon setting',
        'Moon over Earth',
        'Lunar Reconnaissance Orbiter',
        'Moon highlands',
        'Moon Apollo 11 site',
        'Apollo 15 Hadley Rille',
        'Apollo 12 surveyor',
        'Moon Orion flyby',
        'Artemis I Moon',
        'Artemis I Earthrise',
        'Artemis II Moon',
        'Moon far side Orion',
        'Moon Mare Tranquillitatis',
        'Moon Mare Serenitatis',
        'Moon Clavius',
        'Moon Plato crater',
        'Moon Hadley',
    ], []),
    "sun": ("The Sun", [
        'SDO solar flare',
        'solar prominence',
        'coronal mass ejection',
        'total solar eclipse 2017',
        'total solar eclipse 2024',
        'solar corona',
        'sunspot',
        'Parker Solar Probe Venus',
        'SDO ultraviolet',
        'SDO extreme ultraviolet Sun',
        'solar eruption',
        'X-class flare',
        'solar filament',
        'coronal hole',
        'Sun SOHO',
        'Sun STEREO',
        'solar eclipse diamond ring',
        'annular solar eclipse',
        'solar eclipse from space',
        'solar eclipse corona',
        'Sun active region',
        'solar loops',
        'solar granulation',
        'Sun magnetic field',
        'Solar Orbiter',
        'Sun Hinode',
        'Sun IRIS',
        'transit of Venus',
        'transit of Mercury',
        'Sun ISS',
        'sunrise ISS',
        'Sun SDO 304',
        'Sun SDO 171',
        'Sun SDO 193',
        'Sun SDO 131',
        'Sun SDO 335',
        'Sun SDO 211',
        'Sun SDO 94',
        'Sun SDO 1600',
        'sun eruption video still',
        'solar maximum',
        'solar cycle',
        'Sun sunspots HMI',
        'Sun flare 2024',
        'Sun flare 2017',
        'Sun flare 2014',
        'Sun flare 2012',
        'Sun prominence 2012',
        'Sun CME 2012',
        'Sun solar wind',
    ], []),
    "aurora_night": ("Auroras & Earth at night", [
        'Aurora Australis ISS',
        'Aurora Borealis ISS',
        'Earth at night Europe',
        'city lights from ISS',
        'airglow',
        'Milky Way over Earth',
        'aurora from space station',
        'aurora curtains ISS',
        'aurora green ISS',
        'aurora and Milky Way ISS',
        'Earth at night Asia',
        'Earth at night United States',
        'Earth at night Egypt Nile',
        'Earth at night Italy',
        'Earth at night Japan',
        'Earth at night India',
        'Earth at night Africa',
        'Earth at night Brazil',
        'Earth at night Australia',
        'Earth at night Middle East',
        'Earth at night Mediterranean',
        'Earth at night New York',
        'Earth at night Los Angeles',
        'Earth at night Paris',
        'Earth at night London',
        'Earth at night Moscow',
        'Earth at night Tokyo',
        'Earth at night Cairo',
        'Earth at night Chicago',
        'Earth at night Houston',
        'Earth at night Florida',
        'Earth at night Korea',
        'Earth at night Persian Gulf',
        'Earth at night Great Lakes',
        'Earth at night fires',
        'Earth at night lightning',
        'lightning storm ISS',
        'noctilucent clouds',
        'moonlit clouds ISS',
        'stars and Earth limb ISS',
        'night time lapse ISS',
        'sprites ISS',
        'aurora over Canada ISS',
        'aurora Antarctica ISS',
        'aurora Southern Lights',
        'STEVE aurora',
        'city lights Nile',
        'Earth at night Iceland',
        'Earth at night Spain',
        'Earth at night Texas',
    ], []),
}


# Owner scope: natural scenery only. Reject people, hardware, events, art.
EXCLUDE_TERMS = [
    "astronaut", "cosmonaut", "crew", "crewmember", "portrait", "ceremony", "visit", "visits", "briefing",
    "press", "conference", "administrator", "engineer", "technician", "employee", "team", "training",
    "spacesuit", "suit", "mission control", "workers", "award", "interview", "rollout", "launch", "liftoff",
    "rocket", "spacecraft assembly", "clean room", "test stand", "mockup", "artist's concept", "illustration",
    "rendering", "infographic", "chart", "diagram",
]
EXCLUDE_RES = [(t, re.compile(r"(?<![a-z])" + re.escape(t) + r"(?![a-z])")) for t in EXCLUDE_TERMS]


TITLE_ONLY_TERMS = [
    "festival", "patch", "group photo", "update", "map", "traverse", "testing", "airventure", "mirror",
    "deployment", "tomatoes", "cuberover", "mission patch", "assembly", "installation",
    "concept", "concepts", "illustration", "lander", "event", "celebration", "prelaunch", "creative photography",
]
TITLE_ONLY_RES = [(t, re.compile(r"(?<![a-z])" + re.escape(t) + r"(?![a-z])")) for t in TITLE_ONLY_TERMS]
ISS_ID = re.compile(r"^iss\d+e\d+$", re.I)


def title_excluded_by(title: str) -> str | None:
    title = title.lower()
    for t, rx in TITLE_ONLY_RES:
        if rx.search(title):
            return t
    return None


def excluded_by(text: str) -> str | None:
    text = text.lower().replace("\u2019", "'")
    for t, rx in EXCLUDE_RES:
        if rx.search(text):
            return t
    return None


TARGETS = [(5120, 1440), (2560, 1440), (3024, 1964)]
MIN_LONG_SIDE = 3000
# The minimum screen every image must fill without enlarging: a 16-inch
# MacBook Pro (3456×2234; the 14-inch is 3024×1964). Shape is judged per
# screen by the app, so wide panoramas stay for ultrawide monitors.
BASELINE = (3456, 2234)


def big_enough(w: int, h: int) -> bool:
    return max(BASELINE[0] / w, BASELINE[1] / h) <= 1.02
MIN_SCORE = 60.0
PER_CATEGORY = 30
PAGES = 4
# Reject originals that are heavily compressed: bytes per pixel of the ~orig file.
MIN_BYTES_PER_PIXEL = 0.2
# Size-check this many accepted candidates per category (review pool >= PER_CATEGORY).
POOL = 45


def upscale_factor(u: float) -> float:
    if u <= 1.0:
        return 1.0
    if u <= 2.0:
        return 1.0 - 0.6 * (u - 1.0)
    if u <= 4.0:
        return 0.4 * (4.0 - u) / 2.0
    return 0.0


def score(w: int, h: int, tw: int, th: int) -> float:
    ar = (w / h) / (tw / th)
    c = min(ar, 1.0 / ar)
    u_fill = max(tw / w, th / h)
    u_fit = min(tw / w, th / h)
    s_fill = 100.0 * upscale_factor(u_fill) * (0.35 + 0.65 * c)
    s_fit = 100.0 * upscale_factor(u_fit) * (0.50 + 0.50 * c)
    return max(s_fill, s_fit)


def get(url: str) -> dict:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    for attempt in range(3):
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            if e.code in (400, 404):
                # 400: the 10,000-result cap; 404: a page past the end.
                return {"reason": f"HTTP {e.code}"}
            if e.code < 500 or attempt == 2:
                raise
        except (urllib.error.URLError, TimeoutError):
            if attempt == 2:
                raise
        time.sleep(1.5 * (attempt + 1))
    raise RuntimeError("unreachable")


def head_size(url: str) -> int | None:
    """Content-Length of `url` via HEAD (http rewritten to https), or None."""
    if url.startswith("http://"):
        url = "https://" + url[len("http://"):]
    url = urllib.parse.quote(url, safe=":/?&=%~")
    req = urllib.request.Request(url, method="HEAD", headers={"User-Agent": UA})
    for attempt in range(3):
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                n = r.headers.get("Content-Length")
                return int(n) if n and n.isdigit() else None
        except urllib.error.HTTPError as e:
            if e.code < 500 or attempt == 2:
                return None
        except (urllib.error.URLError, TimeoutError):
            if attempt == 2:
                return None
        except ValueError:
            return None
        time.sleep(1.5 * (attempt + 1))
    return None


def credit_of(d: dict) -> str:
    for key in ("photographer", "secondary_creator"):
        v = " ".join((d.get(key) or "").split())
        if v:
            return v
    center = " ".join((d.get("center") or "").split())
    return f"NASA/{center}" if center else "NASA"


def has_own_licence(credit: str) -> bool:
    """Creative Commons or (c) credits: those rights stay with the holder."""
    c = credit.lower()
    return any(t in c for t in ("\u00a9", "(c)", "copyright", "cc by", "creative commons"))


def rights_of(credit: str) -> str:
    c = credit.strip()
    nasa_only = c.lower() == "nasa" or (
        (c.startswith("NASA/") or c.startswith("NASA /")) and "," not in c and ";" not in c and " and " not in c
    )
    return "nasa_public_domain" if nasa_only else "third_party"


def items_from(resp: dict) -> list[dict]:
    out = []
    for it in resp.get("collection", {}).get("items", []):
        if not it.get("data"):
            continue
        d = it["data"][0]
        orig = next((l for l in it.get("links", []) if l.get("rel") == "canonical"), None)
        thumb = next((l for l in it.get("links", []) if l.get("rel") == "preview"), None)
        if not orig or not orig.get("width") or not orig.get("height"):
            continue
        if d.get("media_type", "image") != "image":
            continue
        w, h = int(orig["width"]), int(orig["height"])
        credit = credit_of(d)
        if has_own_licence(credit):
            continue
        out.append(
            {
                "nasa_id": d["nasa_id"],
                "title": " ".join((d.get("title") or "").split()),
                "credit": credit,
                "width": w,
                "height": h,
                "rights": rights_of(credit),
                "orig": orig.get("href"),
                "filter_text": " ".join([d.get("title") or "", " ".join(d.get("keywords") or [])]),
                "aurora": "aurora" in " ".join([d.get("description") or "", " ".join(d.get("keywords") or [])]).lower(),
                "thumb": thumb["href"] if thumb else None,
                "score": round(min(score(w, h, tw, th) for tw, th in TARGETS), 1),
            }
        )
    return out


REJECTED: dict[str, int] = {}
ID_TITLE = re.compile(r"^[A-Z]{2,5}[-_]?\d")
PHOTO_CATEGORIES = {"earth", "aurora_night"}
PER_QUERY = 2  # best results kept per seed query


def propose(delay: float) -> dict[str, list[dict]]:
    proposed: dict[str, list[dict]] = {}
    for cat_id, (name, queries, albums) in CATEGORIES.items():
        min_bpp = 0.2 if cat_id in PHOTO_CATEGORIES else 0.05
        kept: list[dict] = []
        taken: set[str] = set()
        prefix_count: dict[str, int] = {}
        filtered: dict[str, int] = {}
        rejected = deduped = 0
        for q in queries:
            qs = urllib.parse.urlencode({"q": q, "media_type": "image", "page": 1, "page_size": 40})
            resp = get(f"{API}/search?{qs}")
            time.sleep(delay)
            if "reason" in resp:
                continue
            got = 0
            for item in items_from(resp):
                if got >= PER_QUERY:
                    break
                if item["nasa_id"] in taken:
                    continue
                if not big_enough(item["width"], item["height"]) or item["score"] < MIN_SCORE:
                    continue
                hit = excluded_by(item["filter_text"]) or title_excluded_by(item["title"])
                if hit:
                    filtered[hit] = filtered.get(hit, 0) + 1
                    continue
                renamed = False
                if ISS_ID.match(item["title"]):
                    if cat_id == "earth":
                        item["title"], renamed = "Earth from the International Space Station", True
                    elif cat_id == "aurora_night":
                        item["title"], renamed = (
                            "Aurora from the International Space Station"
                            if item["aurora"]
                            else "Earth at night from the International Space Station"
                        ), True
                if not renamed and ID_TITLE.match(item["title"]):
                    filtered["(id-like title)"] = filtered.get("(id-like title)", 0) + 1
                    continue
                if not renamed:
                    key = item["title"][:40].lower()
                    if prefix_count.get(key, 0) >= 2:
                        deduped += 1
                        continue
                n = head_size(item["orig"]) if item.get("orig") else None
                time.sleep(delay)
                if n is None or n / (item["width"] * item["height"]) < min_bpp:
                    rejected += 1
                    continue
                item["bytes"] = n
                item.pop("filter_text", None)
                item.pop("aurora", None)
                taken.add(item["nasa_id"])
                if not renamed:
                    key = item["title"][:40].lower()
                    prefix_count[key] = prefix_count.get(key, 0) + 1
                kept.append(item)
                got += 1
        kept.sort(key=lambda i: (-i["score"], i["nasa_id"]))
        proposed[cat_id] = kept
        REJECTED[cat_id] = rejected
        print(f"  {cat_id} content-filter rejections: {dict(sorted(filtered.items(), key=lambda kv: -kv[1]))}", file=sys.stderr)
        print(f"{cat_id:18} {len(kept)} kept, {rejected} rejected (compression/HEAD), {deduped} deduped", file=sys.stderr)
    return proposed



def write_review(proposed: dict[str, list[dict]]) -> None:
    parts = ["<!doctype html><meta charset=utf-8><title>Catalogue review</title>",
             "<style>body{font:14px system-ui;background:#111;color:#ddd}figure{display:inline-block;width:260px;margin:6px;vertical-align:top}"
             "img{width:260px;height:146px;object-fit:cover;background:#222}figcaption{font-size:12px}</style>"]
    for cat_id, items in proposed.items():
        parts.append(f"<h2>{html.escape(CATEGORIES[cat_id][0])} ({len(items)})</h2>")
        for i in items:
            parts.append(
                f"<figure><img loading=lazy src='{html.escape(i['thumb'] or '')}'>"
                f"<figcaption><b>{html.escape(i['nasa_id'])}</b> · {i['width']}×{i['height']} · score {i['score']}"
                f"<br>{html.escape(i['title'][:80])}<br><i>{html.escape(i['credit'][:80])}</i> · {i['rights']}</figcaption></figure>"
            )
    (HERE / "review.html").write_text("\n".join(parts))


def build(proposed: dict[str, list[dict]], accepted: set[str] | None, version: int) -> dict:
    cats = []
    for cat_id, items in proposed.items():
        keep = [i for i in items if accepted is None or i["nasa_id"] in accepted][:PER_CATEGORY]
        cats.append(
            {
                "id": cat_id,
                "name": CATEGORIES[cat_id][0],
                "items": [{k: i[k] for k in ("nasa_id", "title", "credit", "width", "height", "rights", "bytes") if k in i} for i in keep],
            }
        )
    return {"schema": 1, "version": version, "generated": dt.date.today().isoformat(), "categories": cats}


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--delay", type=float, default=0.4, help="seconds between requests")
    ap.add_argument("--accept-all", action="store_true", help="write catalogue.json without review")
    ap.add_argument("--merge", type=Path, help="decisions.json: {\"accept\": [nasa_id, ...]}")
    args = ap.parse_args()

    current = HERE / "catalogue.json"
    version = (json.loads(current.read_text())["version"] + 1) if current.exists() else 1

    if args.merge:
        proposed = json.loads((HERE / "proposed.json").read_text())
        accepted = set(json.loads(args.merge.read_text())["accept"])
        current.write_text(json.dumps(build(proposed, accepted, version), indent=1) + "\n")
        print(f"wrote catalogue.json v{version}; now run: just sign-catalogue", file=sys.stderr)
        return

    proposed = propose(args.delay)
    (HERE / "proposed.json").write_text(json.dumps(proposed, indent=1) + "\n")
    write_review(proposed)
    print("wrote proposed.json and review.html", file=sys.stderr)
    if args.accept_all:
        current.write_text(json.dumps(build(proposed, None, version), indent=1) + "\n")
        print(f"wrote catalogue.json v{version} (unreviewed); now run: just sign-catalogue", file=sys.stderr)


if __name__ == "__main__":
    main()
