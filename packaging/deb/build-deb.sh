#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(awk -F'"' '/^version =/{print $2; exit}' "$ROOT_DIR/Cargo.toml")}"
TARGET_DIR="${CARGO_TARGET_DIR:-$(cargo metadata --no-deps --format-version 1 --manifest-path "$ROOT_DIR/Cargo.toml" 2>/dev/null | python3 -c 'import sys, json; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null || echo "$ROOT_DIR/target")}"
BIN_PATH="${BIN_PATH:-$TARGET_DIR/release/gnome-scanner}"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/dist}"

if [[ ! -x "$BIN_PATH" ]]; then
    echo "Release binary not found at $BIN_PATH; building..."
    cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
fi

ARCH="$(dpkg --print-architecture 2>/dev/null || uname -m)"
case "$ARCH" in
    x86_64) DEB_ARCH="amd64" ;;
    aarch64) DEB_ARCH="arm64" ;;
    *) DEB_ARCH="$ARCH" ;;
esac

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

PKG_ROOT="$WORK_DIR/gnome-scanner_${VERSION}_${DEB_ARCH}"
mkdir -p \
    "$PKG_ROOT/DEBIAN" \
    "$PKG_ROOT/usr/bin" \
    "$PKG_ROOT/usr/share/gnome-scanner/python" \
    "$PKG_ROOT/usr/share/applications" \
    "$PKG_ROOT/usr/share/metainfo" \
    "$PKG_ROOT/usr/share/icons/hicolor/scalable/apps" \
    "$PKG_ROOT/usr/share/icons/hicolor/256x256/apps"

install -m 0755 "$BIN_PATH" "$PKG_ROOT/usr/bin/gnome-scanner"
install -m 0755 "$ROOT_DIR/packaging/linux/gnome-scanner-setup-ocr" \
    "$PKG_ROOT/usr/bin/gnome-scanner-setup-ocr"

cp -r "$ROOT_DIR/python/pyproject.toml" "$PKG_ROOT/usr/share/gnome-scanner/python/"
cp -r "$ROOT_DIR/python/src" "$PKG_ROOT/usr/share/gnome-scanner/python/"
find "$PKG_ROOT/usr/share/gnome-scanner/python" -type d -name '__pycache__' -exec rm -rf {} +

install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.desktop" \
    "$PKG_ROOT/usr/share/applications/io.github.gnome_scanner.GnomeScanner.desktop"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.metainfo.xml" \
    "$PKG_ROOT/usr/share/metainfo/io.github.gnome_scanner.GnomeScanner.metainfo.xml"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.svg" \
    "$PKG_ROOT/usr/share/icons/hicolor/scalable/apps/io.github.gnome_scanner.GnomeScanner.svg"
install -m 0644 \
    "$ROOT_DIR/packaging/linux/io.github.gnome_scanner.GnomeScanner.png" \
    "$PKG_ROOT/usr/share/icons/hicolor/256x256/apps/io.github.gnome_scanner.GnomeScanner.png"

cat > "$PKG_ROOT/DEBIAN/control" <<EOF
Package: gnome-scanner
Version: ${VERSION}
Section: graphics
Priority: optional
Architecture: ${DEB_ARCH}
Maintainer: gnome-scanner contributors <maintainers@gnome-scanner.local>
Depends: sane-utils, python3 (>= 3.10), python3-venv, libgl1 | libegl1, libwayland-client0 | libx11-6
Recommends: sane-airscan, tesseract-ocr, poppler-utils
Description: Linux document scanner with PDF, image, and Docling OCR export
 GNOME Scanner discovers SANE flatbed and ADF scanners, provides page
 rotation, cropping, and enhancement tools, assembles multi-page PDFs and
 images, and integrates Docling for structured OCR and searchable PDFs.
EOF

mkdir -p "$OUT_DIR"
OUT_DEB="$OUT_DIR/gnome-scanner_${VERSION}_${DEB_ARCH}.deb"
dpkg-deb --build --root-owner-group "$PKG_ROOT" "$OUT_DEB"
echo "Built Debian package: $OUT_DEB"
