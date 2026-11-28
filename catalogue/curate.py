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
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path

API = "https://images-api.nasa.gov"
HERE = Path(__file__).resolve().parent
UA = "nasa-wallpapers-unofficial-curation (+https://github.com/cosemobor/wallpapers)"

# Category id -> (display name, [search queries], [album names])
CATEGORIES: dict[str, tuple[str, list[str], list[str]]] = {
    "galaxies_nebulae": ("Galaxies & nebulae", ["nebula", "galaxy"], []),
    "hubble": ("Hubble", ["hubble space telescope image"], []),
    "webb": ("Webb", ["james webb space telescope image"], []),
    "earth": ("Earth from space", ["earth from space station", "earth observation"], []),
    "planets_moons": ("Planets & moons", ["jupiter juno", "saturn cassini", "moon surface"], []),
    "mars": ("Mars", ["mars panorama", "mars surface"], []),
    "apollo": ("Apollo & history", [], ["Apollo"]),
    "launches": ("Launches", ["rocket launch", "artemis launch"], []),
}

TARGETS = [(5120, 1440), (2560, 1440), (3024, 1964)]
MIN_LONG_SIDE = 3000
MIN_SCORE = 60.0
PER_CATEGORY = 30
PAGES = 3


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


def credit_of(d: dict) -> str:
    for key in ("photographer", "secondary_creator"):
        v = " ".join((d.get(key) or "").split())
        if v:
            return v
    center = " ".join((d.get("center") or "").split())
    return f"NASA/{center}" if center else "NASA"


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
        out.append(
            {
                "nasa_id": d["nasa_id"],
                "title": " ".join((d.get("title") or "").split()),
                "credit": credit,
                "width": w,
                "height": h,
                "rights": rights_of(credit),
                "thumb": thumb["href"] if thumb else None,
                "score": round(min(score(w, h, tw, th) for tw, th in TARGETS), 1),
            }
        )
    return out


def propose(delay: float) -> dict[str, list[dict]]:
    proposed: dict[str, list[dict]] = {}
    for cat_id, (name, queries, albums) in CATEGORIES.items():
        seen: dict[str, dict] = {}
        urls = []
        for q in queries:
            for page in range(1, PAGES + 1):
                qs = urllib.parse.urlencode({"q": q, "media_type": "image", "page": page, "page_size": 100})
                urls.append(f"{API}/search?{qs}")
        for a in albums:
            for page in range(1, PAGES + 1):
                urls.append(f"{API}/album/{urllib.parse.quote(a)}?page={page}")
        for url in urls:
            resp = get(url)
            time.sleep(delay)
            if "reason" in resp:
                break
            for item in items_from(resp):
                if max(item["width"], item["height"]) < MIN_LONG_SIDE or item["score"] < MIN_SCORE:
                    continue
                seen.setdefault(item["nasa_id"], item)
        ranked = sorted(seen.values(), key=lambda i: (-i["score"], i["nasa_id"]))
        proposed[cat_id] = ranked
        print(f"{cat_id:18} {len(ranked):4} candidates", file=sys.stderr)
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
                "items": [{k: i[k] for k in ("nasa_id", "title", "credit", "width", "height", "rights")} for i in keep],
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
        print(f"wrote catalogue.json v{version}", file=sys.stderr)
        return

    proposed = propose(args.delay)
    (HERE / "proposed.json").write_text(json.dumps(proposed, indent=1) + "\n")
    write_review(proposed)
    print("wrote proposed.json and review.html", file=sys.stderr)
    if args.accept_all:
        current.write_text(json.dumps(build(proposed, None, version), indent=1) + "\n")
        print(f"wrote catalogue.json v{version} (unreviewed)", file=sys.stderr)


if __name__ == "__main__":
    main()
