use thiserror::Error;

/// Unified error type for scanning, image processing, PDF export, and OCR.
#[derive(Debug, Error)]
pub enum ScannerError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SANE 'scanimage' binary not found in PATH. Install sane-utils / sane-backends.")]
    ScanImageMissing,

    #[error("Scanner command failed: {0}")]
    ScannerCommandFailed(String),

    #[error("Scanner operation timed out after {0}s")]
    ScannerTimeout(u64),

    #[error("Image processing error: {0}")]
    Image(#[from] image::ImageError),

    #[error("PDF generation error: {0}")]
    Pdf(String),

    #[error("Python Docling OCR worker not found. Run 'gnome-scanner-setup-ocr' to install it.")]
    OcrWorkerNotFound,

    #[error("OCR failed: {0}")]
    OcrFailed(String),

    #[error("Invalid document state: {0}")]
    InvalidDocument(String),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Operation cancelled by user")]
    Cancelled,

    #[error("Update failed: {0}")]
    UpdateFailed(String),
}

pub type Result<T> = std::result::Result<T, ScannerError>;
