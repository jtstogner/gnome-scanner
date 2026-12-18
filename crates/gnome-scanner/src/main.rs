mod app;
mod theme;
mod ui_canvas;
mod ui_dialogs;
mod ui_inspector;
mod ui_sidebar;

use app::ScannerApp;
use clap::{Parser, Subcommand, ValueEnum};
use scanner_core::{
    check_for_updates, check_worker, deduplicate_devices, download_and_apply_update_with_installer,
    export_docx_from_markdown, export_html, export_json, export_markdown, export_pdf,
    export_plain_text, export_searchable_pdf, export_tables_csv, export_tables_xlsx,
    infer_smart_metadata_from_ocr, list_devices, probe_capabilities, run_ocr, scan_adf_batch,
    scan_single, OcrEngine, OcrRequestOptions, PdfExportOptions, PdfPageSize, RenderedPage,
    ScanJobConfig,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

#[derive(Debug, Parser)]
#[command(
    name = "gnome-scanner",
    version,
    about = "Linux document scanner with PDF/image export and Docling OCR"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPageSize {
    Original,
    Letter,
    A4,
}

impl From<CliPageSize> for PdfPageSize {
    fn from(value: CliPageSize) -> Self {
        match value {
            CliPageSize::Original => PdfPageSize::Original,
            CliPageSize::Letter => PdfPageSize::Letter,
            CliPageSize::A4 => PdfPageSize::A4,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// List available SANE scanner devices
    Devices {
        /// Include v4l webcam/video devices
        #[arg(long)]
        include_video: bool,
        /// Show all SANE driver backends separately instead of deduplicating identical physical scanners
        #[arg(long)]
        all_drivers: bool,
        /// Query and display each scanner's sources, color modes, DPIs, and platen size
        #[arg(long)]
        capabilities: bool,
    },
    /// Scan one or more pages via SANE
    Scan {
        /// SANE device identifier (e.g. from `gnome-scanner devices`)
        #[arg(short, long)]
        device: String,
        /// Scan source (e.g. Flatbed, Automatic Document Feeder)
        #[arg(short, long)]
        source: Option<String>,
        /// Scan color mode (e.g. Color, Gray, Lineart)
        #[arg(short, long)]
        mode: Option<String>,
        /// Resolution in DPI
        #[arg(long, default_value_t = 300)]
        dpi: u32,
        /// Use ADF batch mode (outputs numbered PNGs in output directory)
        #[arg(long)]
        adf: bool,
        /// Maximum pages in ADF batch mode
        #[arg(long)]
        max_pages: Option<u32>,
        /// Output file path (single scan) or directory (ADF batch scan)
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Run Docling OCR on one or more scanned images
    Ocr {
        /// Input image paths in page order
        #[arg(required = true)]
        images: Vec<PathBuf>,
        /// Docling OCR engine backend
        #[arg(long, value_enum, default_value_t = CliOcrEngine::Auto)]
        engine: CliOcrEngine,
        /// Comma-separated language codes
        #[arg(long, default_value = "en")]
        lang: String,
        /// Force full-page OCR (enabled by default; pass --no-full-page-ocr to disable)
        #[arg(long, conflicts_with = "no_full_page_ocr")]
        full_page_ocr: bool,
        /// Disable full-page OCR (only OCR regions without an existing text layer)
        #[arg(long)]
        no_full_page_ocr: bool,
        /// Minimum OCR confidence threshold (0.05..=0.95)
        #[arg(long, default_value_t = 0.5)]
        confidence: f32,
        /// Text-box detection threshold (0.10..=0.90)
        #[arg(long, default_value_t = 0.5)]
        det_box_thresh: f32,
        /// OCR render scale multiplier (1.5..=5.0)
        #[arg(long, default_value_t = 3.0)]
        ocr_scale: f32,
        /// Write Markdown output to file
        #[arg(long)]
        markdown: Option<PathBuf>,
        /// Write plain text output to file
        #[arg(long)]
        text: Option<PathBuf>,
        /// Write HTML output to file
        #[arg(long)]
        html: Option<PathBuf>,
        /// Write DOCX output to file
        #[arg(long)]
        docx: Option<PathBuf>,
        /// Write structured Docling JSON output to file
        #[arg(long)]
        json: Option<PathBuf>,
        /// Export detected Markdown tables to CSV
        #[arg(long)]
        csv: Option<PathBuf>,
        /// Export detected Markdown tables to Excel (.xlsx)
        #[arg(long)]
        xlsx: Option<PathBuf>,
        /// Write a searchable PDF combining images and Docling OCR text
        #[arg(long)]
        searchable_pdf: Option<PathBuf>,
        /// Target PDF page size for searchable PDF
        #[arg(long, value_enum, default_value_t = CliPageSize::Original)]
        page_size: CliPageSize,
        /// Optional maximum DPI for PDF image compression
        #[arg(long)]
        max_dpi: Option<u32>,
        /// Assumed DPI for searchable PDF sizing
        #[arg(long, default_value_t = 300)]
        dpi: u32,
        /// Optional PDF Author metadata
        #[arg(long, default_value = "")]
        author: String,
        /// Optional PDF Subject metadata
        #[arg(long, default_value = "")]
        subject: String,
        /// Optional PDF Keywords metadata
        #[arg(long, default_value = "")]
        keywords: String,
        /// Optional open password for AES-256 PDF encryption
        #[arg(long)]
        password: Option<String>,
    },
    /// Assemble images into a multi-page PDF
    ExportPdf {
        /// Input image paths in page order
        #[arg(required = true)]
        images: Vec<PathBuf>,
        /// Output PDF path
        #[arg(short, long)]
        output: PathBuf,
        /// Assumed DPI for page dimensions
        #[arg(long, default_value_t = 300)]
        dpi: u32,
        /// JPEG quality (10..=100)
        #[arg(long, default_value_t = 85)]
        quality: u8,
        /// Target PDF page size
        #[arg(long, value_enum, default_value_t = CliPageSize::Original)]
        page_size: CliPageSize,
        /// Optional maximum DPI to downsample pages
        #[arg(long)]
        max_dpi: Option<u32>,
        /// PDF document title
        #[arg(long, default_value = "Scanned Document")]
        title: String,
        /// Optional PDF Author metadata
        #[arg(long, default_value = "")]
        author: String,
        /// Optional PDF Subject metadata
        #[arg(long, default_value = "")]
        subject: String,
        /// Optional PDF Keywords metadata
        #[arg(long, default_value = "")]
        keywords: String,
        /// Optional open password for AES-256 PDF encryption
        #[arg(long)]
        password: Option<String>,
    },
    /// Watch an input folder for new scans/images and convert them to PDFs (optionally searchable)
    Watch {
        /// Folder to monitor for incoming PNG/JPEG/TIFF/WebP/PDF files
        #[arg(short, long)]
        input_dir: PathBuf,
        /// Output folder for generated PDFs
        #[arg(short, long)]
        output_dir: PathBuf,
        /// Run Docling OCR and embed a searchable text layer
        #[arg(long)]
        ocr: bool,
        /// Assumed DPI for raster images
        #[arg(long, default_value_t = 300)]
        dpi: u32,
        /// Poll interval in seconds
        #[arg(long, default_value_t = 3)]
        interval_secs: u64,
        /// Process existing files once and exit
        #[arg(long)]
        once: bool,
    },
    /// Check Python Docling OCR worker availability
    CheckOcr,
    /// Check GitHub Releases for updates or install the latest release
    Update {
        /// Only check if a newer release is available without downloading
        #[arg(long)]
        check: bool,
        /// Download/install even when already on the latest version
        #[arg(long)]
        force: bool,
        /// Package manager for .deb/.rpm/.flatpak updates (auto, apt-get, apt, dpkg, dnf, zypper, rpm, flatpak, software-center, download-only)
        #[arg(long)]
        installer: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliOcrEngine {
    Auto,
    Rapidocr,
    Easyocr,
    Tesseract,
}

impl From<CliOcrEngine> for OcrEngine {
    fn from(value: CliOcrEngine) -> Self {
        match value {
            CliOcrEngine::Auto => OcrEngine::Auto,
            CliOcrEngine::Rapidocr => OcrEngine::RapidOcr,
            CliOcrEngine::Easyocr => OcrEngine::EasyOcr,
            CliOcrEngine::Tesseract => OcrEngine::Tesseract,
        }
    }
}

fn main() -> eframe::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        None => run_gui(),
        Some(cmd) => {
            if let Err(err) = run_cli(cmd) {
                eprintln!("Error: {err}");
                std::process::exit(1);
            }
            Ok(())
        }
    }
}

fn load_window_icon() -> Option<eframe::egui::IconData> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(eframe::egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn run_gui() -> eframe::Result<()> {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([920.0, 640.0])
        .with_title("GNOME Scanner")
        .with_app_id("io.github.gnome_scanner.GnomeScanner");

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "GNOME Scanner",
        options,
        Box::new(|cc| Ok(Box::new(ScannerApp::new(cc)))),
    )
}

fn run_cli(cmd: Commands) -> Result<(), Box<dyn std::error::Error>> {
    match cmd {
        Commands::Devices {
            include_video,
            all_drivers,
            capabilities,
        } => {
            let raw_devices = list_devices(include_video, Duration::from_secs(30))?;
            let devices = if all_drivers {
                raw_devices
            } else {
                deduplicate_devices(&raw_devices)
            };
            if devices.is_empty() {
                println!("No SANE scanner devices found.");
            } else {
                for dev in devices {
                    if capabilities {
                        match probe_capabilities(&dev.name, Duration::from_secs(20)) {
                            Ok(caps) => println!(
                                "{}\t{}\t{}\t{}\t{}",
                                dev.name,
                                dev.vendor,
                                dev.model,
                                dev.device_type,
                                caps.summary()
                            ),
                            Err(err) => println!(
                                "{}\t{}\t{}\t{}\t[probe failed: {err}]",
                                dev.name, dev.vendor, dev.model, dev.device_type
                            ),
                        }
                    } else {
                        println!(
                            "{}\t{}\t{}\t{}",
                            dev.name, dev.vendor, dev.model, dev.device_type
                        );
                    }
                }
            }
        }
        Commands::Scan {
            device,
            source,
            mode,
            dpi,
            adf,
            max_pages,
            output,
        } => {
            let cfg = ScanJobConfig {
                device,
                source,
                mode,
                dpi,
                batch_adf: adf,
                max_pages,
                region: None,
            };
            if adf {
                let pages = scan_adf_batch(&cfg, &output, Duration::from_secs(180), |p| {
                    println!("Scanned {}", p.display());
                })?;
                println!("Completed ADF scan: {} page(s)", pages.len());
            } else {
                let path = scan_single(&cfg, &output, Duration::from_secs(90))?;
                println!("Saved scan to {}", path.display());
            }
        }
        Commands::Ocr {
            images,
            engine,
            lang,
            full_page_ocr: _,
            no_full_page_ocr,
            confidence,
            det_box_thresh,
            ocr_scale,
            markdown,
            text,
            html,
            docx,
            json,
            csv,
            xlsx,
            searchable_pdf,
            page_size,
            max_dpi,
            dpi,
            author,
            subject,
            keywords,
            password,
        } => {
            let languages = lang
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let opts = OcrRequestOptions {
                engine: engine.into(),
                languages,
                force_full_page_ocr: !no_full_page_ocr,
                confidence_threshold: confidence,
                det_box_thresh,
                ocr_scale,
            };
            let result = run_ocr(&images, &opts, |prog| {
                eprintln!("[{}/{}] {}", prog.current, prog.total, prog.message);
            })?;

            if let Some(ref md_path) = markdown {
                export_markdown(&result, md_path)?;
                eprintln!("Wrote Markdown to {}", md_path.display());
            }
            if let Some(ref txt_path) = text {
                export_plain_text(&result, txt_path)?;
                eprintln!("Wrote plain text to {}", txt_path.display());
            }
            if let Some(ref html_path) = html {
                export_html(&result, html_path)?;
                eprintln!("Wrote HTML to {}", html_path.display());
            }
            if let Some(ref docx_path) = docx {
                export_docx_from_markdown(&result.markdown, docx_path)?;
                eprintln!("Wrote DOCX to {}", docx_path.display());
            }
            if let Some(ref json_path) = json {
                export_json(&result, json_path)?;
                eprintln!("Wrote JSON to {}", json_path.display());
            }
            if let Some(ref csv_path) = csv {
                let n = export_tables_csv(&result, csv_path)?;
                eprintln!("Wrote {n} table(s) to {}", csv_path.display());
            }
            if let Some(ref xlsx_path) = xlsx {
                let n = export_tables_xlsx(&result, xlsx_path)?;
                eprintln!("Wrote {n} table(s) to {}", xlsx_path.display());
            }
            if let Some(ref pdf_path) = searchable_pdf {
                let mut rendered = Vec::with_capacity(images.len());
                for path in &images {
                    rendered.push(RenderedPage {
                        image: scanner_core::open_image(path)?,
                        dpi,
                    });
                }
                let pdf_opts = PdfExportOptions {
                    author,
                    subject,
                    keywords,
                    user_password: password,
                    page_size: page_size.into(),
                    max_dpi,
                    ..Default::default()
                };
                export_searchable_pdf(&rendered, &result, pdf_path, &pdf_opts)?;
                eprintln!("Wrote searchable PDF to {}", pdf_path.display());
            }
            if markdown.is_none()
                && text.is_none()
                && html.is_none()
                && docx.is_none()
                && json.is_none()
                && csv.is_none()
                && xlsx.is_none()
                && searchable_pdf.is_none()
            {
                println!("{}", result.markdown);
            }
        }
        Commands::ExportPdf {
            images,
            output,
            dpi,
            quality,
            page_size,
            max_dpi,
            title,
            author,
            subject,
            keywords,
            password,
        } => {
            let mut rendered = Vec::with_capacity(images.len());
            for path in &images {
                rendered.push(RenderedPage {
                    image: scanner_core::open_image(path)?,
                    dpi,
                });
            }
            let opts = PdfExportOptions {
                jpeg_quality: quality,
                title,
                author,
                subject,
                keywords,
                creator: "GNOME Scanner".to_string(),
                page_size: page_size.into(),
                max_dpi,
                user_password: password,
                owner_password: None,
            };
            export_pdf(&rendered, &output, &opts)?;
            println!("Saved PDF to {}", output.display());
        }
        Commands::Watch {
            input_dir,
            output_dir,
            ocr,
            dpi,
            interval_secs,
            once,
        } => {
            std::fs::create_dir_all(&input_dir)?;
            std::fs::create_dir_all(&output_dir)?;
            let mut processed: HashSet<PathBuf> = HashSet::new();
            loop {
                let mut entries: Vec<PathBuf> = std::fs::read_dir(&input_dir)?
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| {
                        p.is_file()
                            && !p
                                .file_name()
                                .and_then(|s| s.to_str())
                                .is_some_and(|s| s.starts_with('.'))
                    })
                    .collect();
                entries.sort();

                for path in entries {
                    if !processed.insert(path.clone()) {
                        continue;
                    }
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !matches!(
                        ext.as_str(),
                        "png" | "jpg" | "jpeg" | "tif" | "tiff" | "webp" | "bmp" | "pnm"
                    ) {
                        continue;
                    }
                    let img = match scanner_core::open_image(&path) {
                        Ok(i) => i,
                        Err(e) => {
                            eprintln!("Skipping '{}': {e}", path.display());
                            continue;
                        }
                    };
                    let pages = vec![RenderedPage { image: img, dpi }];
                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("scan")
                        .to_string();
                    if ocr {
                        match run_ocr(
                            std::slice::from_ref(&path),
                            &OcrRequestOptions::default(),
                            |_| {},
                        ) {
                            Ok(ocr_res) => {
                                let meta = infer_smart_metadata_from_ocr(&ocr_res);
                                let out_pdf = output_dir.join(&meta.suggested_filename);
                                let opts = PdfExportOptions {
                                    title: meta.suggested_title,
                                    keywords: meta.tags.join(", "),
                                    ..Default::default()
                                };
                                export_searchable_pdf(&pages, &ocr_res, &out_pdf, &opts)?;
                                println!(
                                    "Processed (OCR): {} -> {}",
                                    path.display(),
                                    out_pdf.display()
                                );
                            }
                            Err(e) => eprintln!("OCR failed for '{}': {e}", path.display()),
                        }
                    } else {
                        let out_pdf = output_dir.join(format!("{stem}.pdf"));
                        let opts = PdfExportOptions {
                            title: stem,
                            ..Default::default()
                        };
                        export_pdf(&pages, &out_pdf, &opts)?;
                        println!("Processed: {} -> {}", path.display(), out_pdf.display());
                    }
                }

                if once {
                    break;
                }
                std::thread::sleep(Duration::from_secs(interval_secs.max(1)));
            }
        }
        Commands::CheckOcr => {
            let status = check_worker()?;
            println!("{}", serde_json::to_string_pretty(&status)?);
            if !status.available {
                std::process::exit(1);
            }
        }
        Commands::Update {
            check,
            force,
            installer,
        } => {
            let result = check_for_updates(env!("CARGO_PKG_VERSION"))?;
            println!("Current version : v{}", result.current_version);
            println!("Latest release  : v{}", result.latest.version);
            println!("Install mode    : {}", result.install_method.label());
            println!("Release URL     : {}", result.latest.html_url);
            if let Some(ref asset) = result.recommended_asset {
                println!("Matched asset   : {}", asset.name);
            }
            if check {
                if result.update_available {
                    println!("Update available: v{}", result.latest.version);
                } else {
                    println!("Already up to date (v{})", result.current_version);
                }
                return Ok(());
            }
            if !result.update_available && !force {
                println!("Already up to date (v{})", result.current_version);
                return Ok(());
            }
            let outcome =
                download_and_apply_update_with_installer(&result, installer.as_deref(), |msg| {
                    eprintln!("{msg}")
                })?;
            println!("{}", outcome.message);
        }
    }
    Ok(())
}
