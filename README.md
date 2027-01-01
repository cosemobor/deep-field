# Deep Field

Desktop wallpapers from NASA imagery (unofficial). A small, free Mac menu-bar app that puts NASA's space and Earth imagery on your desktop: nebulae, galaxies, planets, the Sun, Earth from orbit, aurora, Mars and Moon landscapes, plus spacecraft, the International Space Station, astronauts & spacewalks, the flag in space, and rockets & launches.

- **Daily, every 3 hours, hourly or manual.** By default it shows NASA's Image of the Day.
- **Sharp on your screen.** It only picks images that fill each screen without being enlarged, from a 14" MacBook Pro up to 5K, 6K and super-ultrawide monitors.
- **Several screens.** Show the same image on every screen, a different one on each, or one image across all of them.
- **Stays put.** When you unplug or plug in a monitor, wake your Mac or unlock it and macOS swaps in its own wallpaper, Deep Field puts yours back.
- **Next and Random** in the menu bar, with the title and credit of what's showing.
- **Light.** Written in Rust. It has no account, ads or tracking.

Imagery from NASA. Not affiliated with or endorsed by NASA.

## Install

Requires macOS 12 or later, on Apple Silicon or Intel.

1. [Download Deep Field](https://github.com/cosemobor/deep-field/releases/latest/download/Deep-Field.dmg) (a `.dmg` file).
2. Open it and drag **Deep Field** into **Applications**.
3. Open Deep Field from Applications.

### "Apple could not verify…" (first open only)

The app is not yet signed with an Apple Developer ID, so macOS blocks it the first time. To open it:

1. When macOS says it can't verify the app, click **Done** (or **Cancel**).
2. Open **System Settings → Privacy & Security** and scroll down to Security.
3. Next to "Deep Field was blocked…", click **Open Anyway**, then confirm with your password or Touch ID.

You only need to do this once. Updates install without it.

If you prefer Terminal, this does the same thing:

```sh
xattr -dr com.apple.quarantine "/Applications/Deep Field.app"
```

## Using it

The app lives in the menu bar (the ringed planet, top right). From there:

- **What's showing:** click it to open that image in the window.
- **Next image** and **Random image**
- **Browse images…** opens the window: browse the collection by category or search NASA's scenery, preview an image, choose which part of it shows, and set it on one screen or all.
- **Automatic change:** Off, Hourly, Every 3 hours or Daily.

The window also has the settings: which categories are used for automatic changes (tick them in the sidebar), how several screens are handled, fit, launch at login and updates.

It starts when you log in. macOS may notify you that it "can run in the background". You can turn that off in Settings.

**Desktops (Spaces):** macOS only lets apps set the wallpaper on the desktop you're on. To use it on your other desktops, switch to each one and choose **Next image**.

## Privacy

There is no telemetry and no account. The app only contacts:

- `images-api.nasa.gov` and `images-assets.nasa.gov` for images,
- `www.nasa.gov` for the Image of the Day,
- `raw.githubusercontent.com` and `github.com` for the image list and app updates.

Downloaded images stay in `~/Library/Application Support/` and old ones are deleted automatically. The app also removes old copies that macOS keeps of past wallpapers, which would otherwise pile up.

## Uninstall

1. Turn off **Launch at login** in the window's Settings.
2. Quit Deep Field.
3. Delete it from Applications.

## Building from source

Requires Rust (see `rust-toolchain.toml`) and [just](https://github.com/casey/just).

```sh
just setup     # Rust targets and the Tauri CLI, once
just test      # all tests (no network)
just run today # the command-line version: set today's wallpaper
cargo run -p app   # the menu-bar app (debug)
```

Releases use `just release-build` and then `just release-draft "notes"`. Updates are signed with the project's own updater key, which is separate from Apple signing. Each update's signature also covers its version number, so an older build can't be passed off as a newer one.

The image list (`catalogue/catalogue.json`) is signed with the same key. After editing it, run `just sign-catalogue`; the app ignores a downloaded list whose signature doesn't match, and `just test` fails until it is signed.

## Credits

Images are from the [NASA Image and Video Library](https://images.nasa.gov/) and NASA's Image of the Day. NASA imagery is generally not subject to copyright in the United States, but some images credit other organisations. Each image's credit is shown in the menu and on its NASA page. See [NASA's media usage guidelines](https://www.nasa.gov/nasa-brand-center/images-and-media/).

This project is not affiliated with or endorsed by NASA, and does not use the NASA insignia.

## Licence

The code is under the [MIT License](LICENSE). It covers the code only, not the images: those follow NASA's media usage guidelines and each image's credit.
