# Test fixtures

Saved responses from NASA services, captured 2026-11-28. Tests read these instead of the network. Treat them as read-only: re-capture rather than edit, except for the hand-made edge cases marked below.

## apod/
| File | Source | Notes |
|---|---|---|
| `logo_placeholder_2026-11-28.json` | `api.nasa.gov/planetary/apod?api_key=DEMO_KEY` | Broken upstream: HTTP 200, `media_type: image`, but the URL is NASA's logo. Must be rejected by validation. |
| `logo_placeholder_range.json` | same, `start_date=2026-10-01&end_date=2026-11-28`, first 3 entries | Every entry is the logo placeholder. |
| `future_date_400.json` | same, `date=2027-01-01` | HTTP 400; the message states the valid max date. |
| `science_nasa_gov_apod_page.html` | `apod.nasa.gov/apod/astropix.html` (301 redirects to `science.nasa.gov/apod/`) | Generic page with no photo. Proves the old scraping backup is dead. |

## image_library/
| File | Source | Notes |
|---|---|---|
| `search_nebula.json` | `images-api.nasa.gov/search?q=nebula&media_type=image&page_size=3` | |
| `asset_PIA14417.json` | `/asset/PIA14417` | Asset URLs are `http://`, so the client must rewrite them to https. |
| `metadata_pointer_PIA14417.json` | `/metadata/PIA14417` | Returns `{"location": ...}` only. |
| `metadata_PIA14417.json` | the `location` above | `File:ImageWidth` 2800, `File:ImageHeight` 1400. |
| `album_apollo.json` | `/album/Apollo`, trimmed to 3 items | Album names are case-sensitive. |
| `search_page_101_400.json` | `/search?...&page=101&page_size=100` | HTTP 400: the 10,000-result cap. |

## epic/
| File | Source | Notes |
|---|---|---|
| `natural.json` | `epic.gsfc.nasa.gov/api/natural`, first 2 entries | |

## iotd/
| File | Source | Notes |
|---|---|---|
| `iotd-feed_2026-11-28.xml` | `www.nasa.gov/feeds/iotd-feed/` | 60 items. No credit or dimension fields. Enclosures range from 86 KB to 208 MB (jpg, png, webp). |
| `iotd-feed_one_item_png.xml` | hand-made from the feed | Edge case: one PNG item with an `&` in the title and a credit line in the description. |
| `iotd-feed_empty.xml` | hand-made | Edge case: channel with no items. |
