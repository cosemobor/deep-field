# Project brief: NASA wallpaper app (Rust, macOS + Windows)

You're helping me build a desktop wallpaper app in Rust that uses **only NASA imagery**. I'm on macOS (Apple Silicon) and run a **Samsung 49" super-ultrawide (5120×1440, 32:9)**, sometimes alongside other monitors. The app must also work well on Windows. This repo is empty apart from a README.

Before writing code, read this brief, then propose a concrete plan for **Phase 1** (file layout, crates, key types) and wait for my OK.

---

## Goals

1. **No setup and no login.** Install it and it works. No account, no required API key.
2. **Photo of the day by default.** Every day, set NASA's Astronomy Picture of the Day (APOD) as the wallpaper. If today's APOD is a video or anything else that isn't an image, fall back automatically to the most recent APOD image.
3. **Browse the library.** Let users search and browse NASA's wider image library and set any image as the wallpaper in one click.
4. **Multiple monitors.** Support one image on every screen, a different image per screen, and one image spanning all screens.
5. **Look great on ultrawide screens.** Handle aspect ratios like 32:9 well instead of producing a blurry, badly cropped image.
6. **Credit the photographers.** Always show who made each image. This matters to me, so it is not optional.
7. **Native-feeling on both platforms:** a menu-bar app on macOS and a system-tray app on Windows, launching at login, light on resources.

## Data sources

### 1. APOD API (daily picture and APOD archive)
- `GET https://api.nasa.gov/planetary/apod`
- Parameters: `api_key`, `date=YYYY-MM-DD`, `start_date` / `end_date`, `count=N` (random), `thumbs=true`.
- Response fields: `date`, `title`, `explanation`, `url`, `hdurl` (high-res, may be missing), `media_type` (`image` | `video` | `other`), `copyright` (photographer credit; missing means public domain/NASA).
- **Key:** default to `DEMO_KEY`, which is limited to about 30 requests an hour and 50 a day per IP. Design so normal use stays well under that: one check a day plus cached results. Let users optionally paste a free personal key from api.nasa.gov in settings.
- **Video fallback:** if `media_type != "image"`, walk back one day at a time (or fetch a date range in one request) until an image is found. Don't use video thumbnails as wallpapers; they're too low resolution.
- **Time zone:** APOD dates follow US Eastern time. If "today" doesn't exist yet for the user, use yesterday without showing an error.
- **Backup when the API is down:** scrape `https://apod.nasa.gov/apod/astropix.html` (or `apYYMMDD.html` for a given date). It needs no key. Parse the image link, title and credit line.
- Prefer `hdurl` over `url`.

### 2. NASA Image and Video Library (general browsing; no key needed)
- Search: `GET https://images-api.nasa.gov/search?q=...&media_type=image&page=N&page_size=N`
- Each item has `data[0]` (`nasa_id`, `title`, `description`, `center`, `photographer`, `secondary_creator`, `date_created`, `keywords`) and `links` (preview thumbnail).
- Asset files: `GET https://images-api.nasa.gov/asset/{nasa_id}` lists the available sizes (`~orig`, `~large`, `~medium`, `~small`, `~thumb`). Use `~orig` for wallpapers and small versions for the grid.
- Metadata: `GET https://images-api.nasa.gov/metadata/{nasa_id}` points to a JSON file with EXIF data, including pixel dimensions. Use it to check resolution and aspect ratio before downloading the original.
- Offer curated starting points such as Hubble, JWST, Earth from the ISS, nebulae and galaxies, plus free-text search.

## Photo credits (required)
- Store a credit record next to every cached image: title, credit or photographer, source (APOD or Image Library), date, original page URL and description.
- **APOD:** use `copyright` (trim whitespace and newlines). If it's missing, show "NASA / Public domain". Always link to `https://apod.nasa.gov/apod/apYYMMDD.html`.
- **Image Library:** use `photographer`, then `secondary_creator`, then `center`, in that order. Link to the NASA image page.
- Show credits in the tray/menu-bar menu ("Now showing: Title — Credit", plus an "About this image" item that opens the source page) and in the library browser.
- Optional setting, **off by default:** draw a small, subtle credit line onto the wallpaper image, with a choice of corner.

## Multiple monitors and ultrawide screens
- Detect every monitor with its position, logical size, scale factor (pixel density) and aspect ratio.
- Modes: **Same on all**, **Different per monitor** (for example, today's APOD on the main screen and recent APODs or library picks on the others), and **Span** (one image across the whole desktop).
- **Fitting modes:** Fill (crop), Fit with a blurred and darkened copy of the image behind it (a good default for big aspect-ratio mismatches), Center, and adjustable crop position (top, centre or bottom, or a value from 0.0 to 1.0).
- Render each wallpaper to the monitor's **exact pixel size** in the app itself, so we don't depend on how each operating system scales images.
- **Choosing images for a monitor:** score each image by aspect-ratio match and enough resolution. When a choice is automatic (an extra monitor or a fallback), prefer good matches. In the library browser, add a "Fits my screens" filter and show a badge for images that suit ultrawide.
- **Span on macOS:** there's no native span mode, so slice the image ourselves using the screens' arrangement and set each slice per screen.

## Setting the wallpaper on each platform
- **Windows:** use the `IDesktopWallpaper` COM interface through the `windows` crate (`GetMonitorDevicePathCount`/`At`, `GetMonitorRECT`, `SetWallpaper(monitor_id, path)`, `SetPosition`). Hide this behind a `WallpaperSetter` trait.
- **macOS:** use `NSWorkspace.setDesktopImageURL:forScreen:options:error:` for each `NSScreen` through `objc2` / `objc2-app-kit`.
  - **Spaces:** macOS only changes the wallpaper on the Space each screen is currently showing. Listen for `NSWorkspaceActiveSpaceDidChangeNotification` and re-apply the current wallpaper when the user switches Space. Document this behaviour.
  - **Caching by path:** macOS caches wallpapers by file path, so every rendered file needs a unique name (for example, include a content hash). Clean up old files.
- Keep platform code behind traits, so the core logic can be tested on any operating system.

## Architecture and stack
- **Tauri v2.** Rust backend with a web-page interface for the library browser (a thumbnail grid with search, previews and a monitor-layout picker). Use Tauri's built-in tray icon and its autostart plugin. Keep the frontend simple: plain TypeScript or a small framework.
- Suggested Rust structure, split into crates or modules:
  - `nasa` — API clients for APOD and the image library, the scraping backup, data models. Uses `reqwest` with `rustls` (avoid depending on OpenSSL; it makes cross-compiling harder), `serde`, `tokio`.
  - `imaging` — fit, crop, blur-behind, span slicing, credit overlay, resizing. Uses `image` and `fast_image_resize`.
  - `display` — monitor detection.
  - `wallpaper` — the `WallpaperSetter` trait with macOS and Windows versions.
  - `store` — cache of originals and renders, credit records, settings (TOML or JSON in the standard app-data folder via `directories`), cache size limit with oldest-first cleanup.
  - `scheduler` — daily APOD check (and on wake or login), optional rotation interval.
  - `app` — the Tauri shell, tray menu, commands.
- **Offline:** if the network is down, keep the current wallpaper and show the last good image's credits. Never leave the desktop blank.
- Retry with backoff, use HTTP caching headers where available, and respect the rate limits.

## Tray / menu-bar menu (minimum)
- Now showing: Title — Credit
- About this image (opens the source page)
- Today's APOD
- Next / Random (from APOD archive or the image library)
- Browse library…
- Settings… (API key, monitor mode, fit mode, credit overlay, rotation, launch at login, cache size)
- Quit

## Building and distribution (constraints)
- **No GitHub Actions or CI.** I'm out of free minutes. Every build happens on my Mac.
- **macOS:** universal build (`aarch64-apple-darwin` + `x86_64-apple-darwin`). I have an **Apple Developer account**, so sign with Developer ID and **notarize** (through Tauri's macOS signing config / `notarytool`). Ship a `.dmg`.
- **Windows:** cross-compile from my Mac with **`cargo-xwin`** (`x86_64-pc-windows-msvc`), and produce the Tauri **NSIS** installer. `.msi` needs Windows, so skip it. Unsigned at first; users will see the SmartScreen warning, which is acceptable for now. I'll test in a Windows VM.
- Add a `Makefile` or `justfile` with commands like `build-mac`, `build-win`, `sign-notarize`, `test`, plus a short README covering the toolchain setup.
- No secrets in the repo. Signing credentials come from environment variables or the macOS Keychain.

## Testing
- Unit tests for: APOD parsing (including the video, `other` and missing-`hdurl` cases), the video fallback walk, time-zone and date edge cases, credit extraction, aspect-ratio scoring, fit/crop/blur/span maths (for example, 5120×1440 next to a 2560×1440 screen, with mixed scale factors), cache cleanup.
- Use saved sample API responses so tests don't need the network.
- Hand-test the wallpaper code on my Mac with the ultrawide plus a second display, and in a Windows VM.

## Phases
1. **Command-line proof of concept (macOS):** fetch today's APOD, with the video fallback and the scraping backup; download; render to fit each monitor; set per screen; store credits; print the credit. Include tests for the core logic.
2. **Monitors and ultrawide:** all monitor modes, all fitting modes, span slicing, re-applying on Space switch, a daily schedule, offline handling.
3. **Tauri app:** tray/menu-bar menu, settings, launch at login, credits in the interface.
4. **Library browser:** search, curated collections, "Fits my screens" filter, previews, set per monitor.
5. **Windows:** `IDesktopWallpaper` support, `cargo-xwin` build, NSIS installer, VM testing.
6. **Release polish:** signing and notarization, `.dmg`, icons, README, optional credit overlay.

## Working style
- Keep the code idiomatic and well-structured; use `thiserror` for library errors and `anyhow` only at the application level.
- Ask me before adding large dependencies or making product decisions this brief doesn't settle.
- After each phase, give me exact commands to build and try it.
