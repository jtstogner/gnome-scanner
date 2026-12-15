# GNOME Scanner

A Linux desktop document scanning application built with **Rust** (`eframe`/`egui` + `scanner-core`) and **Python** (`docling_worker` using **Docling** for OCR).

## Screenshots

*All screenshots below use synthetic sample pages.*

### Workspace & Page Enhancement (Dark Theme)
![GNOME Scanner main workspace and enhancement inspector](docs/screenshots/main-workspace-dark.png)

### Docling OCR Overlay & Content Block Editor
![Docling OCR bounding boxes, block selection, and sensitivity controls](docs/screenshots/ocr-overlay-dark.png)

### Interactive Crop & Multi-Format Export
![Interactive canvas crop handles and PDF/image export panel](docs/screenshots/crop-and-export-dark.png)

### Light Adwaita Theme
![GNOME Scanner in Light Adwaita theme with OCR overlay](docs/screenshots/light-theme-ocr.png)

## Features

- **Hardware & Network Scanning (SANE)**
  - Discovers USB and network scanners (AirScan / eSCL / WSD) via `scanimage`
  - Filters out webcam/video devices (`v4l:`) by default (toggleable in toolbar)
  - Probes per-device capabilities (`Flatbed` vs `Automatic Document Feeder`, resolutions, color modes)
  - Multi-page flatbed and streaming ADF batch scanning
- **Non-Destructive Page Editor**
  - Page reordering (move up/down), removal, and multi-page session management
  - 90°/180° rotation, inset margin cropping, brightness/contrast, auto-contrast stretch, sharpen
  - Color filters: Original, Grayscale, and Document Black & White (with adjustable threshold)
- **PDF & Image Export**
  - Multi-page PDF export (`lopdf`) with configurable JPEG quality and page sizing from scan DPI
  - Raster export to PNG, JPEG, TIFF, and WebP (single page or all pages)
- **Docling OCR & Searchable PDF**
  - Powered by [Docling](https://github.com/DS4SD/docling) (`auto`, `rapidocr`, `easyocr`, or `tesseract` backends)
  - Exports structured **Markdown** (`.md`), **Plain Text** (`.txt`), **Docling JSON** (`.json`), and **Searchable PDF** (`.pdf` with an invisible positioned text layer)
- **Headless CLI**
  - `gnome-scanner devices`, `scan`, `ocr`, `export-pdf`, `check-ocr`, and `update`
- **GitHub Releases Auto-Update**
  - Checks GitHub Releases for newer versions, verifies `SHA256SUMS.txt` checksums, and updates AppImage/standalone binaries in place (or downloads `.deb`/`.rpm`/`.flatpak` installers)

## Architecture

- **`crates/scanner-core`**: Pure-Rust library handling SANE device discovery & scanning, image processing (`image`), PDF/searchable-PDF generation (`lopdf`), multi-page sessions, and JSON-lines communication with the Python OCR worker.
- **`crates/gnome-scanner`**: Native Linux GUI (`eframe`/`egui`) with an Adwaita-inspired dark/light theme, plus a `clap` CLI.
- **`python/src/docling_worker`**: Python package (`gnome-scanner-ocr`) wrapping Docling's `DocumentConverter`, coordinate normalization (`TOPLEFT`/`BOTTOMLEFT`), and streaming progress events.

## Development Setup

### Prerequisites (Ubuntu / Debian)

```bash
sudo apt-get install -y \
  pkg-config libgl1-mesa-dev libegl1-mesa-dev libwayland-dev \
  libxkbcommon-dev libx11-dev sane-utils sane-airscan python3 python3-venv
```

### Install via Cargo (crates.io)

```bash
cargo install gnome-scanner
gnome-scanner
```

### Build & Run

```bash
cargo build --release
./target/release/gnome-scanner
```

### Set Up Docling OCR

Install Docling into a dedicated user virtual environment (`~/.local/share/gnome-scanner/venv`):

```bash
./packaging/linux/gnome-scanner-setup-ocr
./target/release/gnome-scanner check-ocr
```

### Running Tests

```bash
# Rust tests & lints
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Python worker tests
PYTHONPATH=python/src python3 -m unittest discover -s python/tests -v
```

## CLI Examples

```bash
# List connected scanners
gnome-scanner devices

# Scan a page at 300 DPI
gnome-scanner scan -d "airscan:e0:HP LaserJet Pro" --dpi 300 -o scan.png

# Run Docling OCR and produce Markdown + Searchable PDF
gnome-scanner ocr page1.png page2.png --engine rapidocr --markdown out.md --searchable-pdf out.pdf

# Assemble images into a standard multi-page PDF
gnome-scanner export-pdf page1.png page2.png -o document.pdf

# Check for updates or install the latest GitHub Release
gnome-scanner update --check
gnome-scanner update
```

## Linux Packaging & GitHub Actions

Packaging scripts live under `packaging/`:

- **Debian/Ubuntu (`.deb`)**: `./packaging/deb/build-deb.sh`
- **Fedora/RHEL (`.rpm`)**: `./packaging/rpm/build-rpm.sh`
- **AppImage**: `./packaging/appimage/build-appimage.sh`
- **Flatpak**: `./packaging/flatpak/build-flatpak.sh`
- **Portable Tarball (`.tar.gz`)**: `./packaging/tarball/build-tarball.sh`

GitHub Actions workflows:
- `.github/workflows/ci.yml`: Runs Rust fmt/clippy/tests, Python ruff/pytest, desktop/AppStream validation, and `.deb`/`.tar.gz` smoke builds on every push and PR.
- `.github/workflows/release-linux.yml`: Builds `.deb`, `.rpm`, `.AppImage`, `.flatpak`, `.tar.gz`, and `SHA256SUMS.txt` on `v*` tags (or manual `workflow_dispatch`).
