#!/usr/bin/env bash
# Double-click in Finder to build the code in this folder and start Material Painter (macOS).
# Builds only for this Mac, so it is faster than scripts/package-macos.sh (which makes the .dmg).
cd "$(dirname "$0")" || exit 1

fail() {
    echo
    echo "Error: $1"
    read -r -p "Press Enter to close."
    exit 1
}

if [[ -f "$HOME/.cargo/env" ]]; then source "$HOME/.cargo/env"; fi
if ! command -v cargo >/dev/null; then
    echo "== Installing Rust (one time)"
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path \
        || fail "Rust could not be installed."
    source "$HOME/.cargo/env"
fi

echo "== Building (the first build takes a few minutes, later ones are quick)"
export MACOSX_DEPLOYMENT_TARGET=11.0
cargo build --release || fail "The build failed, see the messages above."

echo "== Starting Material Painter"
nohup ./target/release/material_painter >/dev/null 2>&1 &
disown
echo "Started. You can close this window."
