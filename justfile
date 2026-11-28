# NASA Wallpapers (unofficial): task runner. Run `just` to list recipes.

set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# One-time toolchain setup (Rust targets and the Tauri CLI).
setup:
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    cargo install --locked tauri-cli --version '^2'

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
# just latest-json 0.1.0 https://github.com/cosemobor/wallpapers/releases/download/v0.1.0/App.app.tar.gz path/to/App.app.tar.gz.sig > latest.json
latest-json VERSION URL SIG NOTES="":
    scripts/make-latest-json.sh "{{VERSION}}" "{{URL}}" "{{SIG}}" "{{NOTES}}"

# Build the release CLI and set today's wallpaper (pass e.g. `--dry-run`).
today *ARGS:
    cargo build -q --release -p cli
    ./target/release/wallpapers today {{ARGS}}

# Re-run the catalogue curation (then review catalogue/review.html).
curate *ARGS:
    python3 -I catalogue/curate.py {{ARGS}}
