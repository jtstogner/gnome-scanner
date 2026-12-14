pub mod config;
pub mod document;
pub mod error;
pub mod imaging;
pub mod ocr;
pub mod pdf_export;
pub mod pdf_import;
pub mod scanner;

pub use config::{
    default_scan_presets, load_settings, save_settings, settings_path, suggest_export_filename,
    AppSettings, ScanPreset,
};
pub use document::{DocumentSession, ScannedPage};
pub use error::{Result, ScannerError};
pub use imaging::{
    apply_content_patches, apply_rotation_and_deskew, apply_transforms, detect_auto_crop,
    estimate_skew_angle, export_image, generate_thumbnail, is_blank_page, non_white_ink_ratio,
    rotate_arbitrary, ColorFilter, ContentPatch, CropRect, ImageExportFormat, PageTransforms,
    Rotation,
};
pub use ocr::{
    check_worker, export_docx_from_markdown, export_html, export_json, export_markdown,
    export_plain_text, resolve_setup_ocr_script, run_ocr, run_ocr_cancellable,
    run_setup_ocr_script, OcrEngine, OcrPage, OcrProgress, OcrRequestOptions, OcrResult,
    OcrTextBlock, WorkerStatus,
};
pub use pdf_export::{
    export_pdf, export_searchable_pdf, PdfExportOptions, PdfPageSize, RenderedPage,
};
pub use pdf_import::import_pdf_pages;
pub use scanner::{
    build_scan_args, list_devices, parse_capabilities, parse_device_list, parse_scanimage_progress,
    probe_capabilities, scan_adf_batch, scan_adf_batch_cancellable, scan_adf_batch_with_progress,
    scan_single, scan_single_cancellable, scan_single_with_progress, ScanJobConfig, ScanProgress,
    ScannerCapabilities, ScannerDevice,
};
