use crate::error::{Result, ScannerError};
use crate::ocr::resolve_worker_command;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Renders pages of an existing PDF file into PNG images inside `output_dir`.
/// Prefers `pdftoppm` when available and falls back to the Python `pypdfium2` worker.
pub fn import_pdf_pages(pdf_path: &Path, output_dir: &Path, dpi: u32) -> Result<Vec<PathBuf>> {
    if !pdf_path.is_file() {
        return Err(ScannerError::InvalidDocument(format!(
            "PDF file does not exist: {}",
            pdf_path.display()
        )));
    }
    std::fs::create_dir_all(output_dir)?;
    let dpi = dpi.clamp(72, 600);

    if let Ok(paths) = render_via_pdftoppm(pdf_path, output_dir, dpi) {
        if !paths.is_empty() {
            return Ok(paths);
        }
    }

    render_via_python_worker(pdf_path, output_dir, dpi)
}

fn render_via_pdftoppm(pdf_path: &Path, output_dir: &Path, dpi: u32) -> Result<Vec<PathBuf>> {
    let prefix = output_dir.join("pdf_page");
    let output = Command::new("pdftoppm")
        .arg("-png")
        .arg("-r")
        .arg(dpi.to_string())
        .arg(pdf_path)
        .arg(&prefix)
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::Pdf(if stderr.is_empty() {
            format!("pdftoppm failed with status {}", output.status)
        } else {
            stderr
        }));
    }

    collect_sorted_pngs(output_dir)
}

fn render_via_python_worker(pdf_path: &Path, output_dir: &Path, dpi: u32) -> Result<Vec<PathBuf>> {
    let cmd = resolve_worker_command()?;
    let mut proc = Command::new(&cmd.program);
    proc.args(&cmd.base_args);
    if let Some(ref py_path) = cmd.pythonpath {
        proc.env("PYTHONPATH", py_path);
    }
    let output = proc
        .arg("--render-pdf")
        .arg(pdf_path)
        .arg("--out-dir")
        .arg(output_dir)
        .arg("--dpi")
        .arg(dpi.to_string())
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::Pdf(if stderr.is_empty() {
            "Failed to render PDF pages (install poppler-utils or pypdfium2)".to_string()
        } else {
            stderr
        }));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if let Ok(paths) = serde_json::from_str::<Vec<PathBuf>>(&stdout) {
        let existing: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
        if !existing.is_empty() {
            return Ok(existing);
        }
    }

    collect_sorted_pngs(output_dir)
}

fn collect_sorted_pngs(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("png") {
            paths.push(p);
        }
    }
    paths.sort();
    if paths.is_empty() {
        return Err(ScannerError::Pdf(
            "PDF rendering produced no page images".to_string(),
        ));
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf_export::{export_pdf, PdfExportOptions, RenderedPage};
    use image::{DynamicImage, Rgba, RgbaImage};

    #[test]
    fn imports_exported_pdf_pages_back_into_pngs() {
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("sample.pdf");
        let pages = vec![
            RenderedPage {
                image: DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                    120,
                    160,
                    Rgba([255, 255, 255, 255]),
                )),
                dpi: 150,
            },
            RenderedPage {
                image: DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                    120,
                    160,
                    Rgba([240, 240, 240, 255]),
                )),
                dpi: 150,
            },
        ];
        export_pdf(&pages, &pdf_path, &PdfExportOptions::default()).unwrap();

        let out_dir = dir.path().join("rendered");
        let rendered = import_pdf_pages(&pdf_path, &out_dir, 150).unwrap();
        assert_eq!(rendered.len(), 2);
        assert!(rendered[0].is_file());
        assert!(rendered[1].is_file());
    }
}
