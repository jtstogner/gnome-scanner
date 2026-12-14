mod app;
mod theme;
mod ui_canvas;
mod ui_inspector;
mod ui_sidebar;

use app::ScannerApp;
use clap::{Parser, Subcommand, ValueEnum};
use scanner_core::{
    check_worker, export_docx_from_markdown, export_html, export_json, export_markdown, export_pdf,
    export_plain_text, export_searchable_pdf, list_devices, run_ocr, scan_adf_batch, scan_single,
    OcrEngine, OcrRequestOptions, PdfExportOptions, PdfPageSize, RenderedPage, ScanJobConfig,
};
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
    },
    /// Check Python Docling OCR worker availability
    CheckOcr,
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
        Commands::Devices { include_video } => {
            let devices = list_devices(include_video, Duration::from_secs(30))?;
            if devices.is_empty() {
                println!("No SANE scanner devices found.");
            } else {
                for dev in devices {
                    println!(
                        "{}\t{}\t{}\t{}",
                        dev.name, dev.vendor, dev.model, dev.device_type
                    );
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
            searchable_pdf,
            page_size,
            max_dpi,
            dpi,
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
            if let Some(ref pdf_path) = searchable_pdf {
                let mut rendered = Vec::with_capacity(images.len());
                for path in &images {
                    rendered.push(RenderedPage {
                        image: image::open(path)?,
                        dpi,
                    });
                }
                let pdf_opts = PdfExportOptions {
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
        } => {
            let mut rendered = Vec::with_capacity(images.len());
            for path in &images {
                rendered.push(RenderedPage {
                    image: image::open(path)?,
                    dpi,
                });
            }
            let opts = PdfExportOptions {
                jpeg_quality: quality,
                title,
                creator: "GNOME Scanner".to_string(),
                page_size: page_size.into(),
                max_dpi,
            };
            export_pdf(&rendered, &output, &opts)?;
            println!("Saved PDF to {}", output.display());
        }
        Commands::CheckOcr => {
            let status = check_worker()?;
            println!("{}", serde_json::to_string_pretty(&status)?);
            if !status.available {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}
