# hello-tray (Phase 0 spike, throwaway)

Proves the unsigned Mac release path for NASA Wallpapers (unofficial). It's named "Spike" with its own bundle ID (`io.github.cosemobor.nasa-wallpapers.spike`), so it never mixes with the real app's settings, login item or update identity.

> **Not the app's update key.** The `pubkey` in `src-tauri/tauri.conf.json` belongs to a throwaway spike key. Deep Field's real updater public key is the one in `app/tauri.conf.json`; nothing signed with the spike key is ever trusted by the app.

**Proven on 2026-11-28:**
- `cargo tauri build --target universal-apple-darwin` produces an ad-hoc signed universal `.app` (x86_64 + arm64), a `.dmg` and a signed updater tarball. A cold build takes about 2.5 minutes; rebuilds take about 25 seconds.
- The Intel slice runs under Rosetta and uses about 26 MB of memory when idle.
- A quarantined `.dmg` is blocked on first open. System Settings → Privacy & Security → **Open Anyway** lets it run.
- `NSWorkspace setDesktopImageURL` sets the wallpaper on every screen from a tray menu click.
- The Tauri updater moves 0.0.1 to 0.0.2 using one universal tarball listed under both `darwin-aarch64` and `darwin-x86_64`.

**To rebuild:**
1. Put any large PNG at `src-tauri/test.png`.
2. Create a key with `cargo tauri signer generate --ci -p "" -w ~/.tauri/nasa-wallpapers-spike.key`, and put the public key in `tauri.conf.json`.
3. Run `TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/nasa-wallpapers-spike.key)" just build-mac`.

The updater endpoint is `http://127.0.0.1:8787/latest.json` (a local test server; insecure transport is allowed only in this spike).
