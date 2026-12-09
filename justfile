# Deep Field (wallpapers from NASA imagery, unofficial): task runner. Run `just` to list recipes.

set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# One-time toolchain setup (Rust targets and the Tauri CLI).
setup:
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    cargo install --locked tauri-cli --version 2.12.6

# Build the whole workspace.
build:
    cargo build --workspace

# NSIS (the installer), LLVM (clang-cl, lld-link), NASM (for the TLS library)
# and cargo-xwin, which downloads Microsoft's CRT and Windows SDK on first use
# (accepting their licence).
# One-time setup for building the Windows app on the Mac.
setup-win:
    brew install nsis llvm nasm
    rustup target add x86_64-pc-windows-msvc
    cargo install --locked cargo-xwin

# The first line needs no C toolchain; the second uses cargo-xwin for the
# crates with C code.
# Type-check everything for Windows (no Windows machine needed).
check-win:
    cargo check --target x86_64-pc-windows-msvc -p display -p wallpaper -p imaging -p scheduler
    PATH="$(brew --prefix llvm)/bin:$PATH" cargo xwin check --target x86_64-pc-windows-msvc --workspace --all-targets

# An unsigned, per-user NSIS setup .exe plus its updater signature, checked
# afterwards. Test it in the Windows VM.
# Build the Windows installer on the Mac.
build-win:
    #!/usr/bin/env bash
    set -euo pipefail
    test -f "{{key_file}}" || { echo "missing {{key_file}} (restore it from your backup)"; exit 1; }
    export TAURI_SIGNING_PRIVATE_KEY="$(cat "{{key_file}}")"
    export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$(security find-generic-password -s "{{key_item}}" -w)"
    export PATH="$(brew --prefix llvm)/bin:$PATH"
    export XWIN_CACHE_DIR="${XWIN_CACHE_DIR:-$HOME/.cache/xwin}"
    cd app && env -u CI cargo tauri build --runner cargo-xwin --target x86_64-pc-windows-msvc --bundles nsis
    cd .. && just verify-win

# Check a built Windows installer: present, signed for the updater, x64.
verify-win:
    #!/usr/bin/env bash
    set -euo pipefail
    v=$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name=="app") | .version')
    exe=$(ls target/x86_64-pc-windows-msvc/release/bundle/nsis/*"_${v}_x64-setup.exe")
    test -s "$exe.sig" || { echo "no updater signature next to $exe"; exit 1; }
    file "$exe" | grep -q "PE32+ executable.*x86-64" || { file "$exe"; echo "not an x64 Windows executable"; exit 1; }
    app_exe=target/x86_64-pc-windows-msvc/release/deep-field.exe
    file "$app_exe" | grep -q "(GUI)" || { file "$app_exe"; echo "the app would open a console window"; exit 1; }
    echo "OK: $exe"
    shasum -a 256 "$exe"

# Run all tests. They never touch the network.
test:
    cargo test --workspace

# Lint and format checks.
lint:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings

# Run the CLI, e.g. `just run monitors`.
run *ARGS:
    cargo run -q -p cli -- {{ARGS}}

# Updater signing key (password kept in the macOS Keychain, never in the repo).
key_file := env_var("HOME") / ".tauri/deep-field.key"
key_item := "deep-field-updater-key"

# Sign catalogue/catalogue.json after every edit (the app ignores a fetched
# catalogue whose signature doesn't match, and `just test` fails until it's signed).
sign-catalogue:
    #!/usr/bin/env bash
    set -euo pipefail
    test -f "{{key_file}}" || { echo "missing {{key_file}} (restore it from your backup)"; exit 1; }
    TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$(security find-generic-password -s "{{key_item}}" -w)" \
      cargo tauri signer sign -f "{{key_file}}" catalogue/catalogue.json

# Build the menu-bar app for release: universal .app, .dmg and signed updater
# tarball, then check it. Run from a desktop Terminal (the DMG step drives Finder).
release-build:
    #!/usr/bin/env bash
    set -euo pipefail
    test -f "{{key_file}}" || { echo "missing {{key_file}} (restore it from your backup)"; exit 1; }
    export TAURI_SIGNING_PRIVATE_KEY="$(cat "{{key_file}}")"
    export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$(security find-generic-password -s "{{key_item}}" -w)"
    cd app && env -u CI cargo tauri build --target universal-apple-darwin
    cd .. && just verify-mac "target/universal-apple-darwin/release/bundle/macos/Deep Field.app"

# Review the draft, then publish it on GitHub (drafts are invisible to the
# updater). Includes the Windows installer if `just build-win` built this version.
# Publish a draft GitHub release for the built version.
release-draft $NOTES="":
    #!/usr/bin/env bash
    set -euo pipefail
    v=$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name=="app") | .version')
    b=target/universal-apple-darwin/release/bundle
    tar="$b/macos/Deep Field.app.tar.gz"
    # Upload the DMG under a fixed name so this link always gets the newest:
    # https://github.com/cosemobor/deep-field/releases/latest/download/Deep-Field.dmg
    built=$(ls "$b"/dmg/*"_${v}_"*.dmg)
    dmg="$b/Deep-Field.dmg"
    cp "$built" "$dmg"
    url="https://github.com/cosemobor/deep-field/releases/download/v$v/Deep.Field.app.tar.gz"
    assets=("$dmg" "$tar" "$tar.sig")
    # Windows: the same fixed-name idea (Deep-Field-Setup.exe); the copy keeps
    # the bytes, so the updater signature still matches.
    w=target/x86_64-pc-windows-msvc/release/bundle/nsis
    if win_built=$(ls "$w"/*"_${v}_x64-setup.exe" 2>/dev/null); then
      cp "$win_built" "$w/Deep-Field-Setup.exe"
      cp "$win_built.sig" "$w/Deep-Field-Setup.exe.sig"
      export WIN_URL="https://github.com/cosemobor/deep-field/releases/download/v$v/Deep-Field-Setup.exe"
      export WIN_SIG="$w/Deep-Field-Setup.exe.sig"
      NOTES="$NOTES"$'\n\n'"Windows installer SHA-256: $(shasum -a 256 "$w/Deep-Field-Setup.exe" | cut -d' ' -f1)"
      assets+=("$w/Deep-Field-Setup.exe" "$w/Deep-Field-Setup.exe.sig")
    else
      echo "No Windows build for $v: releasing macOS only (run just build-win first to include it)."
    fi
    scripts/make-latest-json.sh "$v" "$url" "$tar.sig" "$NOTES" > "$b/latest.json"
    gh release create "v$v" --draft --title "Deep Field $v" --notes "$NOTES" \
      "${assets[@]}" "$b/latest.json"

# Build a Tauri app as a universal (Apple Silicon + Intel), ad-hoc signed .app,
# .dmg and signed updater tarball. Unsigned for Apple until a new Developer ID
# exists. Run from a desktop Terminal: creating the DMG drives Finder.
# Needs TAURI_SIGNING_PRIVATE_KEY (and _PASSWORD if the key has one).
build-mac DIR="spikes/hello-tray/src-tauri":
    @test -n "${TAURI_SIGNING_PRIVATE_KEY:-}" || { echo "TAURI_SIGNING_PRIVATE_KEY is not set"; exit 1; }
    cd {{DIR}} && env -u CI cargo tauri build --target universal-apple-darwin

# Check a built .app: both architectures present and a valid (ad-hoc) signature.
verify-mac APP:
    lipo -archs "{{APP}}/Contents/MacOS/"*
    codesign --verify --deep --strict --verbose=2 "{{APP}}"
    codesign -dv "{{APP}}" 2>&1 | grep -E "Signature|flags"

# Write the updater manifest, e.g.
# just latest-json 0.1.0 https://github.com/cosemobor/deep-field/releases/download/v0.1.0/App.app.tar.gz path/to/App.app.tar.gz.sig > latest.json
latest-json VERSION URL SIG $NOTES="":
    scripts/make-latest-json.sh "{{VERSION}}" "{{URL}}" "{{SIG}}" "$NOTES"

# Build the release CLI and set today's wallpaper (pass e.g. `--dry-run`).
today *ARGS:
    cargo build -q --release -p cli
    ./target/release/wallpapers today {{ARGS}}

# Re-run the catalogue curation (then review catalogue/review.html).
curate *ARGS:
    python3 -I catalogue/curate.py {{ARGS}}
