#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(awk -F'"' '/^version =/{print $2; exit}' "$ROOT_DIR/Cargo.toml")}"
TARGET_DIR="${CARGO_TARGET_DIR:-$(cargo metadata --no-deps --format-version 1 --manifest-path "$ROOT_DIR/Cargo.toml" 2>/dev/null | python3 -c 'import sys, json; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null || echo "$ROOT_DIR/target")}"
BIN_PATH="${BIN_PATH:-$TARGET_DIR/release/gnome-scanner}"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/dist}"
ARCH="$(uname -m)"

if [[ ! -x "$BIN_PATH" ]]; then
    echo "Release binary not found at $BIN_PATH; building..."
    cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

PKG_NAME="gnome-scanner-${VERSION}-linux-${ARCH}"
STAGE="$WORK_DIR/$PKG_NAME"
mkdir -p \
    "$STAGE/bin" \
    "$STAGE/share/gnome-scanner/python" \
    "$STAGE/share/applications" \
    "$STAGE/share/metainfo" \
    "$STAGE/share/icons/hicolor/scalable/apps" \
    "$STAGE/share/icons/hicolor/256x256/apps"

install -m 0755 "$BIN_PATH" "$STAGE/bin/gnome-scanner"
install -m 0755 "$ROOT_DIR/packaging/linux/gnome-scanner-setup-ocr" \
    "$STAGE/bin/gnome-scanner-setup-ocr"
install -m 0755 "$ROOT_DIR/packaging/tarball/install.sh" "$STAGE/install.sh"
install -m 0755 "$ROOT_DIR/packaging/tarball/uninstall.sh" "$STAGE/uninstall.sh"
install -m 0644 "$ROOT_DIR/README.md" "$STAGE/README.md"
install -m 0644 "$ROOT_DIR/LICENSE" "$STAGE/LICENSE"

cp -r "$ROOT_DIR/python/pyproject.toml" "$STAGE/share/gnome-scanner/python/"
cp -r "$ROOT_DIR/python/src" "$STAGE/share/gnome-scanner/python/"
find "$STAGE/share/gnome-scanner/python" -type d -name '__pycache__' -exec rm -rf {} +

install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.desktop" \
    "$STAGE/share/applications/"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.metainfo.xml" \
    "$STAGE/share/metainfo/"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.svg" \
    "$STAGE/share/icons/hicolor/scalable/apps/"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.png" \
    "$STAGE/share/icons/hicolor/256x256/apps/"

mkdir -p "$OUT_DIR"
OUT_TAR="$OUT_DIR/${PKG_NAME}.tar.gz"
tar -C "$WORK_DIR" -czf "$OUT_TAR" "$PKG_NAME"
echo "Built tarball: $OUT_TAR"
