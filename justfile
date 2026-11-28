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
