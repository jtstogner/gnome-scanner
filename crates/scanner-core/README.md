# gnome-scanner-core

Pure-Rust core library powering **[gnome-scanner](https://crates.io/crates/gnome-scanner)** — a Linux desktop document scanning application and CLI built with Rust and Docling OCR.

> **Looking for the desktop app / CLI?**
> Install `gnome-scanner` directly instead:
>
> ```bash
> cargo install gnome-scanner
> ```
>
> Use **`gnome-scanner-core`** (imported in Rust code as `scanner_core`) when you want to embed SANE scanner discovery, page acquisition, non-destructive document image cleanup, multi-page PDF / searchable PDF generation, or Docling OCR orchestration in your own Rust application or service without the `eframe`/`egui` GUI.

## Relation to `gnome-scanner`

- **`gnome-scanner`** ([crates.io](https://crates.io/crates/gnome-scanner)): End-user Linux GUI (`eframe`/`egui`) and `clap` CLI (`gnome-scanner devices`, `scan`, `ocr`, `export-pdf`, `check-ocr`).
- **`gnome-scanner-core`** (this crate, lib `scanner_core`): Headless Rust backend library consumed by `gnome-scanner`. Can also be used standalone by third-party Rust tools.

## What It Provides

| Module | Responsibilities |
| --- | --- |
| `scanner` | USB & network scanner discovery (`scanimage` / AirScan / eSCL / WSD), capability probing (sources, color modes, DPI), and cancellable single-page or ADF batch scanning with progress callbacks. |
| `imaging` | Non-destructive transform pipeline (`apply_transforms`): 90°/180°/270° rotation, arbitrary deskew & skew-angle estimation, inset & auto-crop, brightness/contrast/auto-contrast, sharpen, Grayscale / Document B&W filters, blank-page detection, and content block move/erase patches. |
| `document` | Persistent or temporary multi-page `DocumentSession` management, `session.json` recovery, page reordering, duplex interleaving, blank removal, and undo/redo history. |
| `pdf_export` | Multi-page standard PDF (`export_pdf`) and searchable PDF (`export_searchable_pdf` with invisible OCR text layers) via `lopdf`. |
| `pdf_import` | Renders existing PDF pages into PNG images via `pdftoppm` (`poppler-utils`) or the Python `pypdfium2` fallback. |
| `ocr` | Bridge to the `docling_worker` (`gnome-scanner-ocr`) Python CLI over JSON-lines, plus Markdown, Plain Text, HTML, JSON, and DOCX exports. |
| `config` | Persistent user settings and scan presets stored under the XDG config directory. |
| `error` | Unified `ScannerError` and `Result` types across scanning, imaging, PDF, and OCR operations. |

## Usage

Add to `Cargo.toml` (remember the library name is `scanner_core`):

```toml
[dependencies]
gnome-scanner-core = "0.0.2"
```

Example:

```rust
use scanner_core::{list_devices, DocumentSession, PdfExportOptions};

fn main() -> scanner_core::Result<()> {
    let devices = list_devices(false)?;
    for dev in &devices {
        println!("{}", dev.display_name());
    }

    let _session = DocumentSession::new()?;
    let _pdf_opts = PdfExportOptions::default();
    Ok(())
}
```

## System Prerequisites (Linux)

- **`sane-utils`** (`scanimage`): required at runtime for `scanner` device discovery and scanning (`sane-airscan` recommended for network scanners).
- **`poppler-utils`** (`pdftoppm`): used by `pdf_import` (falls back to `pypdfium2` in the Python worker if absent).
- **Docling OCR worker** (`docling_worker` / `gnome-scanner-ocr` with Python >= 3.10): optional, required only when invoking `ocr::run_ocr` / `ocr::check_worker` or DOCX conversion helpers.

## Links

- Repository: <https://github.com/jtstogner/gnome-scanner>
- Desktop App & CLI crate: <https://crates.io/crates/gnome-scanner>
