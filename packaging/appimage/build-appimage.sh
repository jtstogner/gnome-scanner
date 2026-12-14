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

if ! command -v appimagetool >/dev/null 2>&1; then
    echo "Error: appimagetool is required to build an AppImage." >&2
    exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

APPDIR="$WORK_DIR/GNOME_Scanner.AppDir"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/gnome-scanner/python" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/metainfo" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps"

install -m 0755 "$ROOT_DIR/packaging/appimage/AppRun" "$APPDIR/AppRun"
install -m 0755 "$BIN_PATH" "$APPDIR/usr/bin/gnome-scanner"
install -m 0755 "$ROOT_DIR/packaging/linux/gnome-scanner-setup-ocr" \
    "$APPDIR/usr/bin/gnome-scanner-setup-ocr"

cp -r "$ROOT_DIR/python/pyproject.toml" "$APPDIR/usr/share/gnome-scanner/python/"
cp -r "$ROOT_DIR/python/src" "$APPDIR/usr/share/gnome-scanner/python/"
find "$APPDIR/usr/share/gnome-scanner/python" -type d -name '__pycache__' -exec rm -rf {} +

install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.desktop" \
    "$APPDIR/io.github.gnome_scanner.GnomeScanner.desktop"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.desktop" \
    "$APPDIR/usr/share/applications/io.github.gnome_scanner.GnomeScanner.desktop"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.metainfo.xml" \
    "$APPDIR/usr/share/metainfo/io.github.gnome_scanner.GnomeScanner.metainfo.xml"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.svg" \
    "$APPDIR/io.github.gnome_scanner.GnomeScanner.svg"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.svg" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps/io.github.gnome_scanner.GnomeScanner.svg"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.png" \
    "$APPDIR/io.github.gnome_scanner.GnomeScanner.png"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.png" \
    "$APPDIR/.DirIcon"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.png" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps/io.github.gnome_scanner.GnomeScanner.png"

mkdir -p "$OUT_DIR"
OUT_APPIMAGE="$OUT_DIR/GNOME_Scanner-${VERSION}-${ARCH}.AppImage"
ARCH="$ARCH" appimagetool --no-appstream "$APPDIR" "$OUT_APPIMAGE"
chmod +x "$OUT_APPIMAGE"
echo "Built AppImage: $OUT_APPIMAGE"
