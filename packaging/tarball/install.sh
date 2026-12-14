#!/usr/bin/env bash
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${HOME}/.local"
WITH_OCR_VENV=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --prefix)
            PREFIX="$2"
            shift 2
            ;;
        --with-ocr-venv)
            WITH_OCR_VENV=1
            shift
            ;;
        -h|--help)
            cat <<EOF
Usage: $0 [--prefix <DIR>] [--with-ocr-venv]

Options:
  --prefix <DIR>     Install prefix (default: ~/.local)
  --with-ocr-venv    Create Docling OCR Python virtualenv after installing files
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
    esac
done

install -Dm755 "$HERE/bin/gnome-scanner" "$PREFIX/bin/gnome-scanner"
install -Dm755 "$HERE/bin/gnome-scanner-setup-ocr" "$PREFIX/bin/gnome-scanner-setup-ocr"

mkdir -p "$PREFIX/share/gnome-scanner/python"
cp -r "$HERE/share/gnome-scanner/python/"* "$PREFIX/share/gnome-scanner/python/"

install -Dm644 "$HERE/share/applications/io.github.gnome_scanner.GnomeScanner.desktop" \
    "$PREFIX/share/applications/io.github.gnome_scanner.GnomeScanner.desktop"
install -Dm644 "$HERE/share/metainfo/io.github.gnome_scanner.GnomeScanner.metainfo.xml" \
    "$PREFIX/share/metainfo/io.github.gnome_scanner.GnomeScanner.metainfo.xml"
install -Dm644 "$HERE/share/icons/hicolor/scalable/apps/io.github.gnome_scanner.GnomeScanner.svg" \
    "$PREFIX/share/icons/hicolor/scalable/apps/io.github.gnome_scanner.GnomeScanner.svg"
install -Dm644 "$HERE/share/icons/hicolor/256x256/apps/io.github.gnome_scanner.GnomeScanner.png" \
    "$PREFIX/share/icons/hicolor/256x256/apps/io.github.gnome_scanner.GnomeScanner.png"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi

echo "Installed gnome-scanner into $PREFIX"

if [[ "$WITH_OCR_VENV" -eq 1 ]]; then
    GNOME_SCANNER_PYTHON_DIR="$PREFIX/share/gnome-scanner/python" \
        "$PREFIX/bin/gnome-scanner-setup-ocr"
else
    echo "To enable Docling OCR, run: $PREFIX/bin/gnome-scanner-setup-ocr"
fi
