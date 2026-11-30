# Project brief: Deep Field (wallpapers from NASA imagery, unofficial), Rust, macOS + Windows

A desktop wallpaper app in Rust that uses **only NASA imagery**. The owner is on macOS (Apple Silicon) with a **Samsung 49" super-ultrawide (5120×1440, 32:9)**, sometimes alongside other monitors. The app must also work well on Windows.

**Why:** a free, open-source side project distributed on X (by @calebosemobor) to draw attention to the owner's other businesses. There is no revenue, no backend and no running costs.

Detailed plans for each phase are in the Linear project "Wallpapers: NASA imagery desktop app" (issues 332-379 to 332-385). This brief records the decisions those plans build on.

---

## Goals

1. **No setup and no login.** Install it and it works, with no account and no required API key.
2. **A new NASA picture every day by default,** the same image for everyone. The default source is NASA's Image of the Day; see Data sources.
3. **Choice of frequency and categories.** Change the wallpaper Off (manual only), Hourly, Every 3h or Daily. Optionally limit it to chosen categories.
4. **Browse the library.** Search NASA's image library and set any image in one click.
5. **Multiple monitors and desktops.** Show the same image on every screen, a different image per screen, or one image spanning all screens. A change applies to the desktop (Space) you're on; the app says so plainly rather than working around it.
6. **Look great on ultrawide screens.** Handle 32:9 well instead of producing a blurry, badly cropped image.
7. **Credit the photographers.** Always show who made each image. This is required.
8. **Native-feeling on both platforms.** A menu-bar app on macOS and a system-tray app on Windows, launching at login and light on resources.

## Name and branding

- **Name: "Deep Field" (renamed from "NASA Wallpapers" on 2026-11-29: NASA's brand guidance says others may not use its identifier in product names). Describe it as "wallpapers from NASA imagery (unofficial)"; the earlier rule follows.** Add "Unofficial" next to the name in the app's About box, the README, the `.dmg` and X posts. Show this line in the app and README: *"Imagery from NASA. Not affiliated with or endorsed by NASA."*
  - US law (51 U.S.C. § 20141, to be verified) prohibits using "NASA" in a way that suggests NASA endorsement. The "unofficial" labelling is how we stay clear of that.
- **No NASA insignia.** Never use the meatball, worm or seal in the icon or anywhere else.
- **Promo material** (X videos, screenshots) uses public-domain NASA images only. Third-party images, including many APOD images, need the photographer's permission, which NASA can't grant.
- **Bundle ID:** `io.github.cosemobor.deep-field`.
- **Repo:** `github.com/cosemobor/wallpapers`. **Licence:** MIT.

## Data sources

Verified 2026-11-28.

### 1. NASA Image of the Day (default daily source)

- RSS 2.0 feed at `https://www.nasa.gov/feeds/iotd-feed/`. It has about 60 items, roughly one per weekday, and each has an `enclosure` linking to the original image.
- **The feed has no credit or dimension fields.** Credit the image as "NASA" plus any credit text found in the item description, and link to the item page.
- **Weekends and gaps:** keep showing the most recent Image of the Day. That is still the same for everyone.
- **Files can be very large** (one was 208 MB).
  - Stream downloads to disk.
  - For huge JPEGs, decode at reduced resolution (DCT scaling at 1/2, 1/4 or 1/8). The result is still far sharper than any screen needs.
  - Keep the originals of the 3 most recent changes (other desktops may still show them) and delete older ones. Size is fine; this is a desktop app on home networks.
- **Validation:** reject logos, placeholders, and images whose long side is under about 1000 px. If an image fails, fall back to the curated catalogue.

### 2. NASA Image and Video Library (catalogue, categories, browsing; no key)

- **Search:** `GET https://images-api.nasa.gov/search?q=...&media_type=image&page=N&page_size=N`.
  - Results are capped at 10,000. Page 101 at a page size of 100 returns HTTP 400.
  - Results often include `~orig` width and height in `links[]`.
- **Albums:** `GET https://images-api.nasa.gov/album/{Name}`. Names are case-sensitive.
- **Assets:** `GET /asset/{nasa_id}` lists the `~orig`, `~large`, `~medium`, `~small` and `~thumb` sizes.
  - The URLs are **http**, so rewrite them to https.
  - `~orig` isn't always a `.jpg`.
- **Metadata:** `GET /metadata/{nasa_id}` returns `{"location": ".../metadata.json"}`, so a second fetch is needed.
  - Dimensions are in `File:ImageWidth` and `File:ImageHeight`, when present.
- **Credit order:** `photographer`, then `secondary_creator`, then `center`. Treat only NASA-credited items as public domain.

### 3. Curated catalogue (hourly, every 3h, categories, fallback)

- A JSON file of Image Library IDs per category, kept in this repo under `catalogue/`. It's served free from `raw.githubusercontent.com`, and the app fetches it about once a day.
- **Picks are the same for everyone.** The pick is a pure function of (time slot, selected categories, catalogue version).
  - It uses a seeded Fisher-Yates permutation with a hand-rolled `splitmix64`, seeded from `sha256("wallpapers/v1|{version}|{sorted categories}")`.
  - `pick = perm[(slot_ordinal × monitor_count + monitor_rank) mod len]`.
  - This gives no repeats within a cycle, and needs no local history.
- **Only good-quality images go in.** Reject heavily compressed files (under about 0.5 bytes per pixel) as well as small ones. Whether an image is sharp enough is judged per screen, not by a global size floor: PIA14417 (2800×1400, 500 KB) is fine on a laptop but soft on a 5120×1440 ultrawide.
- **Picks respect your screens.** An automatic pick that would look soft on any of your screens is skipped for the next image in the shared order. People with similar screens still get the same image; a much bigger screen may skip ahead.
- **Draft categories:** Galaxies & nebulae, Hubble, Webb, Earth from space, Today's Earth (EPIC), Planets & moons, Mars, Apollo & history, Launches, and NASA Image of the Day.
- **Curation:** a Python script proposes candidates that pass the scoring threshold, and the owner reviews them.

### 4. Other sources

- **EPIC** (`https://epic.gsfc.nasa.gov/api/natural`, no key) provides daily whole-Earth photos. They're square at about 2048×2048, so they're always shown with Fit. Used for the "Today's Earth" category.
- **APOD** (`api.nasa.gov/planetary/apod`) **is broken at NASA's end.**
  - It returns HTTP 200 with NASA's logo as the "image" for every date tested, including 2024.
  - `apod.nasa.gov` now redirects to a generic page with no photo, so the HTML-scraping backup is dead.
  - APOD is an optional source that switches itself back on only when its responses pass validation.
  - The DEMO_KEY limit is **10 requests per hour** (from the response headers). Read `X-RateLimit-Remaining`.
- **GIBS** satellite tiles can be stitched to any aspect ratio, which makes a true 32:9 Earth view possible. Possible later feature.
- **Mars raw-image feeds** have poor wallpaper quality and are low priority. The old Mars Rover Photos API returns 404.

## Rendering and monitors

- **Set the original file as-is and let the system scale it.** Don't crop, blur or re-encode copies of images. Use the monitor's pixel size (`frame × backingScaleFactor` on macOS) only to choose the fit and judge sharpness.
- **Fit modes** (native macOS options):
  - **Auto** (default): Fill (crop, centred) whenever that stays sharp (`u_fill ≤ 1.5`), whatever the aspect ratio; otherwise Fit.
  - Fill, Fit (black bars) and Center.
  - Span is the one exception: it needs a slice per monitor, so it renders files (see Span).
- **Screen standards (2026-11-28).** The minimum is a 14-inch MacBook Pro; every catalogue image must fill a 16-inch MacBook Pro (3456×2234) without enlarging. Reference screens (native pixels):

  | Screen | Pixels | Shape |
  |---|---|---|
  | MacBook Pro 14" | 3024×1964 | 1.54:1 |
  | MacBook Pro 16" | 3456×2234 | 1.55:1 |
  | 21.5"/24" 4K–4.5K | 4096×2304 / 4480×2520 | 16:9 |
  | 27" 4K / 5K (Studio Display) | 3840×2160 / 5120×2880 | 16:9 |
  | 32" 6K (Pro Display XDR) | 6016×3384 | 16:9 |
  | 34" ultrawide | 3440×1440 | 21:9 |
  | 34"/40" 5K2K | 5120×2160 | 21:9 |
  | 49" super ultrawide | 5120×1440 | 32:9 |
  | 57" super ultrawide | 7680×2160 | 32:9 |

- **Automatic picks must fill each screen sharply:** no enlargement (`u_fill ≤ 1.02`) and at most half the image cropped away (`c ≥ 0.5`). If nothing in the shared order qualifies, the closest image is used rather than leaving the wallpaper unchanged. Catalogue v4 (119 images) fills: MacBook Pro 113, 27" 4K 93, 27" 5K 56, 32" 6K 40, 34" ultrawide 75, 5K2K 52, 49" 15, 57" 9; big ultrawides need more panoramas.
- **Scoring:**
  - For source w×h on target W×H: `c = min(Ar, 1/Ar)` where `Ar = (w/h)/(W/H)`, `u_fill = max(W/w, H/h)` and `u_fit = min(W/w, H/h)`.
  - `S_fill = 100·r(u_fill)·(0.35 + 0.65c)` and `S_fit = 100·r(u_fit)·(0.5 + 0.5c)`.
  - Automatic picks need `max(S) ≥ 50` on every connected screen. The "Fits my screens" badge needs `S ≥ 70`.
  - The library browser detects the connected screens, marks images that fit them, and hides ones that would look soft by default (a toggle shows them).
- **Quality (span renders only):**
  - Work in f32 and add a seeded dither to avoid banding.
  - Convert ICC profiles to sRGB with `moxcms`.
  - Apply EXIF orientation.
  - Set decode limits and streaming size caps.
  - Output PNG on both platforms.
- **Span:**
  - One rule for both operating systems.
  - Each monitor takes a crop of the source proportional to its rect in points, resampled straight to its own pixel size.
  - Never build a full-canvas buffer. Gaps aren't drawn.
  - Span follows the screen arrangement set in System Settings.

## Setting the wallpaper

- **macOS:** call `NSWorkspace.setDesktopImageURL:forScreen:options:error:` via `objc2`, on the main thread.
  - **Monitors:** key them by `CGDisplayCreateUUIDFromDisplayID`.
  - **Read-back:** read the value back after setting it to confirm it applied, and retry if not. macOS Tahoe has reported bugs.
  - **macOS wallpaper cache (known Apple bug):** every distinct wallpaper set makes WallpaperAgent write a screen-sized BMP (about 13–52 MB at 5120×1440) to `~/Library/Containers/com.apple.wallpaper.agent/Data/Library/Caches/com.apple.wallpaper.caches/extension-com.apple.wallpaper.extension.image/`. Reports say it can grow without limit (100 GB+ on Tahoe for apps that change wallpapers often). Measured 6 files / 139 MB after one morning of testing. Decision: after each change the app silently deletes old copies there (keeps the newest 6 and anything under 3 hours old; `.bmp` only). macOS regenerates any copy it still needs from the source file. Deleting from the CLI raised no permission prompt; re-check that the unsigned app bundle doesn't trigger an "access data from other apps" prompt.
  - **Filenames:** originals are named by image id; span renders use `{hash}-{uuid}-{w}x{h}.png`. Never delete a file that's currently set.
  - **Spaces:** macOS only changes the Space each screen is currently showing, and there's no API for all Spaces. Tested on Tahoe: System Settings' "Show on all Spaces" does not change this.
    - Don't work around it (no re-applying on Space switches, never write to the wallpaper store plist). Tell the user instead: the app sets the desktop you're on, so switch to another desktop and set it there too if you want it everywhere.
- **Windows:** call `IDesktopWallpaper` through the `windows` crate, on a dedicated COM thread.
  - Set one image per monitor. Use our own per-monitor slices for span.
  - Write PNG, because Windows recompresses JPEG wallpapers.
- **Keep all platform code behind traits,** so the core can be tested on any operating system.

## Architecture and stack

- **Tauri v2, tray-only.**
  - No windows at launch; no Dock icon (Accessory policy).
  - Windows are created only when opened and destroyed on close.
  - Only one copy runs at a time.
  - The frontend is vanilla TypeScript with Vite.
- **Cargo workspace crates:**
  - `sources`: Image of the Day, catalogue, Image Library, EPIC, APOD, and validation.
  - `imaging`: scoring, fit, blur, span, colour, encoding.
  - `display`: the monitor layout model.
  - `wallpaper`: the `WallpaperSetter` trait and its platform implementations.
  - `store`: cache, credits, settings, history.
  - `scheduler`: slots and the tick loop.
  - `cli`: the `wallpapers` command-line tool.
  - The Tauri app lives in `app/`.
  - Use `reqwest` with `rustls`, `thiserror` in libraries, and `anyhow` only in the app.
- **Scheduling:**
  - Check every 60 s against a saved "last applied" slot, plus on wake and at login. Never use long timers, which stall across sleep.
  - Daily changes at local midnight; Hourly and Every 3h follow UTC.
  - Missed slots aren't replayed.
- **Prefetch:**
  - Keep the next 3 images downloaded.
  - Default cache cap is 2 GB.
  - Hourly mode shows a data-use note.
- **Offline:** keep the current wallpaper and the last good credits. Never leave the desktop blank.
- **HTTP:**
  - Retry 5xx errors and timeouts with jittered backoff.
  - On 429, honour `Retry-After`.
  - There are no ETags, so cache by slot.

## Tray / menu-bar menu

- Now showing: Title — Credit
- About this image (opens the source page)
- Next
- Random
- Change wallpaper ▸ Off / Hourly / Every 3h / Daily
- Categories ▸ (checkboxes)
- Browse library…
- Settings… (monitor mode, fit mode, frequency, categories, credit overlay, launch at login, cache size, optional APOD key)
- Quit

Escape `&` in titles and truncate long ones. Use a monochrome template icon on macOS.

## Defaults and behaviour

- Launch at login is on by default.
- Setting an image by hand lasts until the next scheduled change.
- Setting an image on one monitor leaves the others on the scheduled image.
- Span uses the normal pool, so "same for everyone" still holds.
- Credits that aren't clearly NASA are labelled "3rd party".
- The minimum macOS version is 12. Windows 10 and 11 are supported, Windows 10 on a best-effort basis.
- The Windows installer is per-user and needs no admin rights. A first-run window tells Windows users how to pin the tray icon.

## Building and distribution

- **No CI.** Every build happens on the owner's Mac.
- **macOS:**
  - A universal build (`aarch64` plus `x86_64`), signed with Developer ID, notarized, and shipped as a `.dmg`.
  - **Ship unsigned for now.** The owner's Apple Developer account lapsed. Public releases are ad-hoc signed only, with no Developer ID and no notarization.
    - On macOS 15+, users must approve the app once via System Settings → Privacy & Security → **Open Anyway**.
    - The README and download page include a short walkthrough with screenshots, plus the Terminal alternative `xattr -dr com.apple.quarantine "/Applications/Deep Field.app"`.
    - The Tauri updater works without Apple signing, because it uses its own key. Once a new developer account exists, signed and notarized builds ship through the updater with no reinstall. Keep the bundle ID unchanged so that path works.
    - No Homebrew cask until the app is signed, since Homebrew is phasing out unsigned casks.
- **Windows (deferred; macOS is the release path for now):**
  - Cross-compile from the Mac: `cargo tauri build --runner cargo-xwin --target x86_64-pc-windows-msvc --bundles nsis`.
  - Tauri calls this route "not tested as much", so it's proven early.
  - Builds are unsigned for now, so users will see the SmartScreen warning.
- **Auto-updater in the first public release:** `tauri-plugin-updater` with `latest.json` on GitHub Releases. Back up the updater signing key; if it's lost, existing users can never be updated.
- **`justfile` recipes:** `build-mac`, `build-win`, `check-win`, `test`, `release`, `bump`, `check-version`.
- **No secrets in the repo.** Signing credentials come from environment variables or the Keychain.

## Testing

- Use saved sample responses so tests don't need the network. These include APOD's logo response and the Image of the Day feed.
- Unit-test:
  - scoring;
  - fit, crop, blur and span maths (13 defined monitor-layout cases, including 5120×1440 next to a 2560×1440 screen and next to a Retina laptop);
  - the deterministic pick, with golden vectors;
  - slot maths across DST changes;
  - validation;
  - credit extraction;
  - cache cleanup.
- Hand-test on the owner's Mac with the ultrawide plus a second display, and in a Windows VM.

## Phases

0. **Trial builds:** save source fixtures, set up the workspace skeleton, and build a hello-world tray app. Prove the unsigned release path: a browser download, the Open Anyway flow, and an update from 0.0.1 to 0.0.2.
1. **Command-line core (macOS):** sources (Image of the Day default, catalogue fallback) with validation; setting the original with native fit; setting the wallpaper with read-back; credits; tests.
2. **Monitors, spanning, scheduling:** all monitor and fit modes, per-screen quality checks for picks, update frequency, categories, prefetch, offline handling.
3. **Menu-bar app:** Tauri tray app, re-apply on wake and display changes, a note that changes apply to the current desktop, settings, updater, launch at login. Public unsigned Mac release on X.
4. **Library browser:** search, categories, "Fits my screens", previews, set per monitor.
5. **Windows (deferred, 2026-11-28):** `IDesktopWallpaper`, NSIS installer, VM testing. macOS is the release path for now. Keep platform code behind traits so Windows can be added later without rework.
6. **Polish:** icons, README and landing page, demo video, optional credit overlay.

## Working style

- Keep the code idiomatic and well structured.
- Ask the owner before adding large dependencies or making product decisions this brief doesn't settle.
- After each phase, give exact commands to build and try it.
