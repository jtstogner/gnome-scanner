#!/usr/bin/env bash
set -euo pipefail

PREFIX="${1:-${HOME}/.local}"
rm -f \
    "$PREFIX/bin/gnome-scanner" \
    "$PREFIX/bin/gnome-scanner-setup-ocr" \
    "$PREFIX/share/applications/io.github.gnome_scanner.GnomeScanner.desktop" \
    "$PREFIX/share/metainfo/io.github.gnome_scanner.GnomeScanner.metainfo.xml" \
    "$PREFIX/share/icons/hicolor/scalable/apps/io.github.gnome_scanner.GnomeScanner.svg" \
    "$PREFIX/share/icons/hicolor/256x256/apps/io.github.gnome_scanner.GnomeScanner.png"
rm -rf "$PREFIX/share/gnome-scanner"
echo "Uninstalled gnome-scanner from $PREFIX"
