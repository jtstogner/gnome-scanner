use crate::error::{Result, ScannerError};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// OCR backend selectable in Docling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OcrEngine {
    #[default]
    Auto,
    #[serde(rename = "rapidocr")]
    RapidOcr,
    #[serde(rename = "easyocr")]
    EasyOcr,
    Tesseract,
}

impl OcrEngine {
    pub fn as_cli_arg(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::RapidOcr => "rapidocr",
            Self::EasyOcr => "easyocr",
            Self::Tesseract => "tesseract",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Docling Default)",
            Self::RapidOcr => "RapidOCR (ONNX)",
            Self::EasyOcr => "EasyOCR",
            Self::Tesseract => "Tesseract CLI",
        }
    }
}

/// Request options passed to `docling_worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OcrRequestOptions {
    pub engine: OcrEngine,
    pub languages: Vec<String>,
    pub force_full_page_ocr: bool,
    pub confidence_threshold: f32,
    pub det_box_thresh: f32,
    pub ocr_scale: f32,
}

impl Default for OcrRequestOptions {
    fn default() -> Self {
        Self {
            engine: OcrEngine::Auto,
            languages: vec!["en".to_string()],
            force_full_page_ocr: true,
            confidence_threshold: 0.5,
            det_box_thresh: 0.5,
            ocr_scale: 3.0,
        }
    }
}

/// Environment readiness returned by `docling_worker --check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerStatus {
    pub available: bool,
    pub docling_installed: bool,
    pub python_version: String,
    pub docling_version: Option<String>,
    pub executable: String,
    pub message: String,
}

/// Single OCR text span with normalized `[0..1]` top-left coordinates.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OcrTextBlock {
    pub id: String,
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub orig_x: Option<f32>,
    pub orig_y: Option<f32>,
}

/// OCR layout for one page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrPage {
    pub page_index: usize,
    pub width: f32,
    pub height: f32,
    pub blocks: Vec<OcrTextBlock>,
}

impl OcrPage {
    /// Sorts blocks in natural reading order (top-to-bottom rows, left-to-right columns).
    pub fn sort_blocks_reading_order(&mut self) {
        self.blocks.sort_by(|a, b| {
            let ay = a.y + a.h * 0.5;
            let by = b.y + b.h * 0.5;
            let line_tol = (a.h.max(b.h) * 0.5).max(0.012);
            if (ay - by).abs() <= line_tol {
                a.x.total_cmp(&b.x)
            } else {
                ay.total_cmp(&by)
            }
        });
    }
}

/// Full Docling OCR output across all pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrResult {
    pub markdown: String,
    pub plain_text: String,
    #[serde(default)]
    pub html: String,
    pub docling_json: serde_json::Value,
    pub pages: Vec<OcrPage>,
}

impl OcrResult {
    /// Assigns stable IDs and initial coordinates (`orig_x`, `orig_y`) to all blocks.
    pub fn ensure_block_ids(&mut self) {
        for page in &mut self.pages {
            for (idx, block) in page.blocks.iter_mut().enumerate() {
                if block.id.is_empty() {
                    block.id = format!("p{}_b{}", page.page_index, idx);
                }
                if block.orig_x.is_none() {
                    block.orig_x = Some(block.x);
                }
                if block.orig_y.is_none() {
                    block.orig_y = Some(block.y);
                }
            }
        }
    }

    /// Rebuilds `markdown`, `plain_text`, and `html` from the current `pages[*].blocks` order.
    pub fn rebuild_exports_from_blocks(&mut self) {
        let mut md_pages = Vec::new();
        let mut txt_pages = Vec::new();
        let mut html_sections = Vec::new();

        for page in &self.pages {
            let texts: Vec<&str> = page
                .blocks
                .iter()
                .map(|b| b.text.trim())
                .filter(|t| !t.is_empty())
                .collect();
            if texts.is_empty() {
                continue;
            }
            md_pages.push(texts.join("\n\n"));
            txt_pages.push(texts.join("\n\n"));

            let paras = texts
                .iter()
                .map(|t| format!("<p>{}</p>", escape_html_text(t)))
                .collect::<Vec<_>>()
                .join("\n");
            html_sections.push(format!(
                "<section class=\"ocr-page\" data-page=\"{}\">\n{}\n</section>",
                page.page_index + 1,
                paras
            ));
        }

        self.markdown = md_pages.join("\n\n---\n\n");
        self.plain_text = txt_pages.join("\n\n");
        let joined_sections = html_sections.join("\n<hr class=\"page-break\"/>\n");
        self.html = format!(
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n  <meta charset=\"utf-8\">\n  <title>Scanned Document</title>\n</head>\n<body>\n{joined_sections}\n</body>\n</html>\n"
        );
    }
}

fn escape_html_text(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Streaming progress update emitted during multi-page OCR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrProgress {
    pub current: usize,
    pub total: usize,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct WorkerCommand {
    pub program: PathBuf,
    pub base_args: Vec<String>,
    pub pythonpath: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum WorkerStreamEvent {
    Progress {
        current: usize,
        total: usize,
        message: String,
    },
    Result {
        data: OcrResult,
    },
    Error {
        message: String,
    },
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn candidate_python_src_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // Dev cargo layout: target/{debug,release}/gnome-scanner -> ../../python/src
            dirs.push(exe_dir.join("../../python/src"));
            dirs.push(exe_dir.join("../../../python/src"));
            // Portable / AppImage / prefix layout
            dirs.push(exe_dir.join("../share/gnome-scanner/python/src"));
        }
    }

    dirs.push(PathBuf::from("python/src"));
    dirs.push(PathBuf::from("../python/src"));
    dirs.push(PathBuf::from("../../python/src"));
    if let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR") {
        dirs.push(PathBuf::from(manifest_dir).join("../../python/src"));
    }
    dirs.push(PathBuf::from("/usr/share/gnome-scanner/python/src"));
    dirs.push(PathBuf::from("/usr/local/share/gnome-scanner/python/src"));
    dirs.push(PathBuf::from("/app/share/gnome-scanner/python/src"));

    if let Some(data_dir) = dirs::data_local_dir() {
        dirs.push(data_dir.join("gnome-scanner/python/src"));
    }

    dirs
}

/// Resolves the `gnome-scanner-ocr` executable or falls back to `python3 -m docling_worker`.
pub fn resolve_worker_command() -> Result<WorkerCommand> {
    if let Ok(explicit) = std::env::var("GNOME_SCANNER_OCR_BIN") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(WorkerCommand {
                program: path,
                base_args: Vec::new(),
                pythonpath: None,
            });
        }
    }

    if let Some(data_dir) = dirs::data_local_dir() {
        let user_venv = data_dir.join("gnome-scanner/venv/bin/gnome-scanner-ocr");
        if user_venv.is_file() {
            return Ok(WorkerCommand {
                program: user_venv,
                base_args: Vec::new(),
                pythonpath: None,
            });
        }
    }

    let system_venv = PathBuf::from("/usr/lib/gnome-scanner/venv/bin/gnome-scanner-ocr");
    if system_venv.is_file() {
        return Ok(WorkerCommand {
            program: system_venv,
            base_args: Vec::new(),
            pythonpath: None,
        });
    }

    if let Ok(appdir) = std::env::var("APPDIR") {
        let appimage_bin = PathBuf::from(&appdir).join("usr/bin/gnome-scanner-ocr");
        if appimage_bin.is_file() {
            return Ok(WorkerCommand {
                program: appimage_bin,
                base_args: Vec::new(),
                pythonpath: None,
            });
        }
    }

    if let Some(path_bin) = find_in_path("gnome-scanner-ocr") {
        return Ok(WorkerCommand {
            program: path_bin,
            base_args: Vec::new(),
            pythonpath: None,
        });
    }

    let python = find_in_path("python3").ok_or(ScannerError::OcrWorkerNotFound)?;
    let existing_src: Vec<PathBuf> = candidate_python_src_dirs()
        .into_iter()
        .filter(|p| p.join("docling_worker").is_dir())
        .collect();

    if existing_src.is_empty() {
        // Still allow `python3 -m docling_worker` if installed in global site-packages.
        return Ok(WorkerCommand {
            program: python,
            base_args: vec!["-m".to_string(), "docling_worker".to_string()],
            pythonpath: None,
        });
    }

    let mut path_entries: Vec<String> = existing_src
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if let Ok(existing_py) = std::env::var("PYTHONPATH") {
        if !existing_py.is_empty() {
            path_entries.push(existing_py);
        }
    }

    Ok(WorkerCommand {
        program: python,
        base_args: vec!["-m".to_string(), "docling_worker".to_string()],
        pythonpath: Some(path_entries.join(":")),
    })
}

fn build_std_command(cmd: &WorkerCommand) -> Command {
    let mut proc = Command::new(&cmd.program);
    proc.args(&cmd.base_args);
    if let Some(ref py_path) = cmd.pythonpath {
        proc.env("PYTHONPATH", py_path);
    }
    proc
}

/// Checks whether the Python Docling OCR worker and `docling` package are installed.
pub fn check_worker() -> Result<WorkerStatus> {
    let cmd = resolve_worker_command()?;
    let output = build_std_command(&cmd)
        .arg("--check")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::OcrFailed(if stderr.is_empty() {
            "Docling worker returned empty check output".to_string()
        } else {
            stderr
        }));
    }

    let mut status: WorkerStatus = serde_json::from_str(&stdout).map_err(|err| {
        ScannerError::OcrFailed(format!(
            "Failed to parse worker check response ({err}): {stdout}"
        ))
    })?;
    if status.executable.is_empty() {
        status.executable = cmd.program.display().to_string();
    }
    Ok(status)
}

/// Runs Docling OCR on the given image files, streaming progress updates via `on_progress`.
pub fn run_ocr<F>(
    image_paths: &[PathBuf],
    options: &OcrRequestOptions,
    on_progress: F,
) -> Result<OcrResult>
where
    F: FnMut(OcrProgress),
{
    run_ocr_cancellable(image_paths, options, None, on_progress)
}

/// Runs Docling OCR with optional cancellation flag and progress callback.
pub fn run_ocr_cancellable<F>(
    image_paths: &[PathBuf],
    options: &OcrRequestOptions,
    cancel: Option<Arc<AtomicBool>>,
    mut on_progress: F,
) -> Result<OcrResult>
where
    F: FnMut(OcrProgress),
{
    if image_paths.is_empty() {
        return Err(ScannerError::InvalidDocument(
            "No pages provided for OCR".to_string(),
        ));
    }

    let cmd = resolve_worker_command()?;
    let mut proc = build_std_command(&cmd);
    proc.arg("--json-lines")
        .arg("--engine")
        .arg(options.engine.as_cli_arg());

    let langs = if options.languages.is_empty() {
        "en".to_string()
    } else {
        options.languages.join(",")
    };
    proc.arg("--lang").arg(langs);

    if options.force_full_page_ocr {
        proc.arg("--full-page-ocr");
    } else {
        proc.arg("--no-full-page-ocr");
    }

    proc.arg("--confidence").arg(format!(
        "{:.2}",
        options.confidence_threshold.clamp(0.05, 0.95)
    ));
    proc.arg("--det-box-thresh")
        .arg(format!("{:.2}", options.det_box_thresh.clamp(0.10, 0.90)));
    proc.arg("--ocr-scale")
        .arg(format!("{:.2}", options.ocr_scale.clamp(1.5, 5.0)));

    proc.arg("--images");
    for path in image_paths {
        proc.arg(path);
    }

    proc.stdout(Stdio::piped()).stderr(Stdio::piped());

    let child = Arc::new(std::sync::Mutex::new(proc.spawn()?));
    let (stdout, stderr_pipe) = {
        let mut guard = child
            .lock()
            .map_err(|_| ScannerError::OcrFailed("Worker process lock poisoned".into()))?;
        let out = guard
            .stdout
            .take()
            .ok_or_else(|| ScannerError::OcrFailed("Missing OCR stdout pipe".into()))?;
        let err = guard.stderr.take();
        (out, err)
    };

    let stderr_handle = stderr_pipe.map(|err| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = String::new();
            let mut reader = err;
            let _ = reader.read_to_string(&mut buf);
            buf
        })
    });

    let done_flag = Arc::new(AtomicBool::new(false));
    let cancel_watchdog = cancel.as_ref().map(|flag| {
        let flag = Arc::clone(flag);
        let done = Arc::clone(&done_flag);
        let child_ref = Arc::clone(&child);
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                if flag.load(Ordering::Relaxed) {
                    if let Ok(mut guard) = child_ref.lock() {
                        let _ = guard.kill();
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    });

    let reader = BufReader::new(stdout);
    let mut final_result: Option<OcrResult> = None;
    let mut worker_error: Option<String> = None;

    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(event) = serde_json::from_str::<WorkerStreamEvent>(trimmed) {
            match event {
                WorkerStreamEvent::Progress {
                    current,
                    total,
                    message,
                } => {
                    on_progress(OcrProgress {
                        current,
                        total,
                        message,
                    });
                }
                WorkerStreamEvent::Result { data } => {
                    final_result = Some(data);
                }
                WorkerStreamEvent::Error { message } => {
                    worker_error = Some(message);
                }
            }
        }
    }

    done_flag.store(true, Ordering::Relaxed);
    if let Some(h) = cancel_watchdog {
        let _ = h.join();
    }

    let status = child
        .lock()
        .map_err(|_| ScannerError::OcrFailed("Worker process lock poisoned".into()))?
        .wait()?;
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(ScannerError::Cancelled);
    }

    if let Some(err_msg) = worker_error {
        return Err(ScannerError::OcrFailed(err_msg));
    }

    if !status.success() && final_result.is_none() {
        return Err(ScannerError::OcrFailed(if stderr.trim().is_empty() {
            format!("Docling worker exited with status {status}")
        } else {
            stderr.trim().to_string()
        }));
    }

    let mut final_result = final_result.ok_or_else(|| {
        ScannerError::OcrFailed(if stderr.trim().is_empty() {
            "Docling worker finished without returning an OCR result".to_string()
        } else {
            stderr.trim().to_string()
        })
    })?;
    final_result.ensure_block_ids();
    Ok(final_result)
}

pub fn export_markdown(ocr: &OcrResult, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, &ocr.markdown)?;
    Ok(())
}

pub fn export_plain_text(ocr: &OcrResult, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, &ocr.plain_text)?;
    Ok(())
}

pub fn export_html(ocr: &OcrResult, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let body = if ocr.html.trim().is_empty() {
        format!(
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Scanned Document</title></head><body><pre>{}</pre></body></html>",
            ocr.plain_text
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        )
    } else {
        ocr.html.clone()
    };
    std::fs::write(path, body)?;
    Ok(())
}

/// Converts Markdown text into a `.docx` Word document using the Python worker.
pub fn export_docx_from_markdown(markdown: &str, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let cmd = resolve_worker_command()?;
    let mut proc = build_std_command(&cmd);
    proc.arg("--markdown-to-docx")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = proc.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(markdown.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::OcrFailed(if stderr.is_empty() {
            format!("DOCX export failed with status {}", output.status)
        } else {
            stderr
        }));
    }
    Ok(())
}

pub fn export_json(ocr: &OcrResult, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let formatted = serde_json::to_string_pretty(ocr)?;
    std::fs::write(path, formatted)?;
    Ok(())
}

/// Finds `gnome-scanner-setup-ocr` in PATH or common repo/installed locations.
pub fn resolve_setup_ocr_script() -> Option<PathBuf> {
    if let Some(bin) = find_in_path("gnome-scanner-setup-ocr") {
        return Some(bin);
    }

    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("gnome-scanner-setup-ocr"));
            candidates.push(exe_dir.join("../bin/gnome-scanner-setup-ocr"));
        }
    }
    candidates.push(PathBuf::from("packaging/linux/gnome-scanner-setup-ocr"));
    candidates.push(PathBuf::from("../packaging/linux/gnome-scanner-setup-ocr"));
    candidates.push(PathBuf::from(
        "../../packaging/linux/gnome-scanner-setup-ocr",
    ));
    if let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR") {
        candidates.push(
            PathBuf::from(manifest_dir).join("../../packaging/linux/gnome-scanner-setup-ocr"),
        );
    }
    candidates.push(PathBuf::from("/usr/bin/gnome-scanner-setup-ocr"));
    candidates.push(PathBuf::from("/usr/local/bin/gnome-scanner-setup-ocr"));

    candidates.into_iter().find(|p| p.is_file())
}

/// Runs `gnome-scanner-setup-ocr` and streams merged stdout/stderr lines.
pub fn run_setup_ocr_script<F>(mut on_line: F) -> Result<()>
where
    F: FnMut(String),
{
    let script = resolve_setup_ocr_script().ok_or_else(|| {
        ScannerError::OcrFailed("Could not locate gnome-scanner-setup-ocr script".to_string())
    })?;

    let mut child = Command::new("bash")
        .arg(&script)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel::<String>();

    let t_out = stdout.map(|out| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(|r| r.ok()) {
                let _ = tx.send(line);
            }
        })
    });
    let t_err = stderr.map(|err| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(|r| r.ok()) {
                let _ = tx.send(line);
            }
        })
    });
    drop(tx);

    for line in rx {
        on_line(line);
    }

    if let Some(h) = t_out {
        let _ = h.join();
    }
    if let Some(h) = t_err {
        let _ = h.join();
    }

    let status = child.wait()?;
    if !status.success() {
        return Err(ScannerError::OcrFailed(format!(
            "Docling setup exited with status {status}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_worker_runs_in_repo_workspace() {
        // Ensures Rust -> Python worker resolution works in the repository tree.
        let status = check_worker().expect("python3 docling_worker --check should execute");
        assert!(status.available);
        assert!(!status.python_version.is_empty());
    }

    #[test]
    fn ocr_result_reflow_and_delete_updates_exports() {
        let mut ocr = OcrResult {
            markdown: String::new(),
            plain_text: String::new(),
            html: String::new(),
            docling_json: serde_json::json!({}),
            pages: vec![OcrPage {
                page_index: 0,
                width: 1000.0,
                height: 1000.0,
                blocks: vec![
                    OcrTextBlock {
                        text: "Footer".into(),
                        x: 0.1,
                        y: 0.85,
                        w: 0.3,
                        h: 0.05,
                        ..Default::default()
                    },
                    OcrTextBlock {
                        text: "Header".into(),
                        x: 0.1,
                        y: 0.05,
                        w: 0.3,
                        h: 0.05,
                        ..Default::default()
                    },
                ],
            }],
        };

        ocr.ensure_block_ids();
        assert_eq!(ocr.pages[0].blocks[0].id, "p0_b0");
        assert_eq!(ocr.pages[0].blocks[1].orig_y, Some(0.05));

        ocr.pages[0].sort_blocks_reading_order();
        ocr.rebuild_exports_from_blocks();
        assert!(ocr.markdown.starts_with("Header"));
        assert!(ocr.html.contains("<p>Header</p>"));

        // Deleting "Footer" updates markdown/plain_text/html immediately
        ocr.pages[0].blocks.retain(|b| b.text != "Footer");
        ocr.rebuild_exports_from_blocks();
        assert!(!ocr.markdown.contains("Footer"));
        assert!(!ocr.plain_text.contains("Footer"));
    }
}
