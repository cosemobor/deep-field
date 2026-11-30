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

# Publish a draft GitHub release for the built version (review it, then
# publish it on GitHub; drafts are invisible to the updater).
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
    scripts/make-latest-json.sh "$v" "$url" "$tar.sig" "$NOTES" > "$b/latest.json"
    gh release create "v$v" --draft --title "Deep Field $v" --notes "$NOTES" \
      "$dmg" "$tar" "$tar.sig" "$b/latest.json"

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
