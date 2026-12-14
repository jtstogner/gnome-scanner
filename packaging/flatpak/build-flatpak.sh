#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(awk -F'"' '/^version =/{print $2; exit}' "$ROOT_DIR/Cargo.toml")}"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/dist}"
ARCH="$(uname -m)"

if ! command -v flatpak-builder >/dev/null 2>&1; then
    echo "Error: flatpak-builder is required to build the Flatpak bundle." >&2
    exit 1
fi

WORK_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT

echo "Vendoring Cargo dependencies for offline Flatpak build..."
cargo vendor --manifest-path "$ROOT_DIR/Cargo.toml" "$ROOT_DIR/vendor" >/dev/null

BUILD_DIR="$WORK_DIR/flatpak-build"
REPO_DIR="$WORK_DIR/flatpak-repo"

flatpak-builder \
    --force-clean \
    --disable-rofiles-fuse \
    --repo="$REPO_DIR" \
    "$BUILD_DIR" \
    "$ROOT_DIR/packaging/flatpak/io.github.gnome_scanner.GnomeScanner.yml"

mkdir -p "$OUT_DIR"
OUT_BUNDLE="$OUT_DIR/gnome-scanner-${VERSION}-${ARCH}.flatpak"
flatpak build-bundle \
    "$REPO_DIR" \
    "$OUT_BUNDLE" \
    io.github.gnome_scanner.GnomeScanner

echo "Built Flatpak bundle: $OUT_BUNDLE"
