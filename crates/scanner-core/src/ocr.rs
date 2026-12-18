use crate::error::{Result, ScannerError};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
    Ready,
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

struct WarmOcrWorker {
    cmd_key: (PathBuf, Vec<String>, Option<String>),
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

static WARM_WORKER: Mutex<Option<WarmOcrWorker>> = Mutex::new(None);

impl WarmOcrWorker {
    fn spawn(cmd: &WorkerCommand) -> Result<Self> {
        let mut proc = build_std_command(cmd);
        proc.arg("--serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = proc.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ScannerError::OcrFailed("Missing warm OCR stdin pipe".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ScannerError::OcrFailed("Missing warm OCR stdout pipe".into()))?;
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut discard = String::new();
                while reader.read_line(&mut discard).unwrap_or(0) > 0 {
                    discard.clear();
                }
            });
        }

        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ScannerError::OcrFailed(
                "Warm OCR worker exited before ready handshake".into(),
            ));
        }
        match serde_json::from_str::<WorkerStreamEvent>(line.trim()) {
            Ok(WorkerStreamEvent::Ready) => Ok(Self {
                cmd_key: (
                    cmd.program.clone(),
                    cmd.base_args.clone(),
                    cmd.pythonpath.clone(),
                ),
                child: Arc::new(Mutex::new(child)),
                stdin,
                stdout: reader,
            }),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                Err(ScannerError::OcrFailed(
                    "Unexpected warm OCR handshake response".into(),
                ))
            }
        }
    }

    fn shutdown(&mut self) {
        let _ = writeln!(self.stdin, "{{\"command\":\"shutdown\"}}");
        let _ = self.stdin.flush();
        if let Ok(mut guard) = self.child.lock() {
            for _ in 0..8 {
                if guard.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = guard.kill();
            let _ = guard.wait();
        }
    }
}

/// Gracefully shuts down the background persistent Docling OCR worker if running.
pub fn shutdown_warm_ocr_worker() {
    if let Ok(mut slot) = WARM_WORKER.lock() {
        if let Some(mut worker) = slot.take() {
            worker.shutdown();
        }
    }
}

fn try_warm_ocr<F>(
    cmd: &WorkerCommand,
    image_paths: &[PathBuf],
    options: &OcrRequestOptions,
    cancel: &Option<Arc<AtomicBool>>,
    on_progress: &mut F,
) -> Option<Result<OcrResult>>
where
    F: FnMut(OcrProgress),
{
    let mut slot = match WARM_WORKER.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let desired_key = (
        cmd.program.clone(),
        cmd.base_args.clone(),
        cmd.pythonpath.clone(),
    );

    if let Some(ref mut existing) = *slot {
        let exited = existing
            .child
            .lock()
            .ok()
            .and_then(|mut c| c.try_wait().ok().flatten())
            .is_some();
        if exited || existing.cmd_key != desired_key {
            if let Some(mut old) = slot.take() {
                old.shutdown();
            }
        }
    }

    if slot.is_none() {
        match WarmOcrWorker::spawn(cmd) {
            Ok(w) => *slot = Some(w),
            Err(_) => return None,
        }
    }

    let worker = slot.as_mut()?;
    let langs = if options.languages.is_empty() {
        vec!["en".to_string()]
    } else {
        options.languages.clone()
    };
    let req = serde_json::json!({
        "images": image_paths,
        "engine": options.engine.as_cli_arg(),
        "languages": langs,
        "force_full_page_ocr": options.force_full_page_ocr,
        "confidence_threshold": options.confidence_threshold.clamp(0.05, 0.95),
        "det_box_thresh": options.det_box_thresh.clamp(0.10, 0.90),
        "ocr_scale": options.ocr_scale.clamp(1.5, 5.0),
    });

    if writeln!(worker.stdin, "{req}").is_err() || worker.stdin.flush().is_err() {
        if let Some(mut old) = slot.take() {
            old.shutdown();
        }
        return None;
    }

    let done_flag = Arc::new(AtomicBool::new(false));
    let cancel_watchdog = cancel.as_ref().map(|flag| {
        let flag = Arc::clone(flag);
        let done = Arc::clone(&done_flag);
        let child_ref = Arc::clone(&worker.child);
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

    let mut final_result: Option<OcrResult> = None;
    let mut worker_error: Option<String> = None;
    let mut broken_pipe = false;
    let mut line = String::new();

    loop {
        line.clear();
        match worker.stdout.read_line(&mut line) {
            Ok(0) => {
                broken_pipe = true;
                break;
            }
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(event) = serde_json::from_str::<WorkerStreamEvent>(trimmed) {
                    match event {
                        WorkerStreamEvent::Ready => {}
                        WorkerStreamEvent::Progress {
                            current,
                            total,
                            message,
                        } => on_progress(OcrProgress {
                            current,
                            total,
                            message,
                        }),
                        WorkerStreamEvent::Result { data } => {
                            final_result = Some(data);
                            break;
                        }
                        WorkerStreamEvent::Error { message } => {
                            worker_error = Some(message);
                            break;
                        }
                    }
                }
            }
            Err(_) => {
                broken_pipe = true;
                break;
            }
        }
    }

    done_flag.store(true, Ordering::Relaxed);
    if let Some(h) = cancel_watchdog {
        let _ = h.join();
    }

    if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
        if let Some(old) = slot.take() {
            if let Ok(mut c) = old.child.lock() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        return Some(Err(ScannerError::Cancelled));
    }

    if broken_pipe {
        if let Some(old) = slot.take() {
            if let Ok(mut c) = old.child.lock() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        return None;
    }

    if let Some(err_msg) = worker_error {
        return Some(Err(ScannerError::OcrFailed(err_msg)));
    }
    final_result.map(|mut res| {
        res.ensure_block_ids();
        Ok(res)
    })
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
    if let Some(warm_outcome) = try_warm_ocr(&cmd, image_paths, options, &cancel, &mut on_progress)
    {
        return warm_outcome;
    }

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
                WorkerStreamEvent::Ready => {}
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

fn parse_markdown_table_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let cells: Vec<String> = inner.split('|').map(|c| c.trim().to_string()).collect();
    if cells.len() >= 2 {
        Some(cells)
    } else {
        None
    }
}

fn is_markdown_separator_row(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|c| {
            let clean = c.trim().trim_matches(':');
            !clean.is_empty() && clean.chars().all(|ch| ch == '-')
        })
}

/// Extracts Markdown tables (`| col1 | col2 |`) from OCR markdown output.
pub fn extract_markdown_tables(markdown: &str) -> Vec<Vec<Vec<String>>> {
    let mut tables: Vec<Vec<Vec<String>>> = Vec::new();
    let lines: Vec<&str> = markdown.lines().collect();
    let mut idx = 0usize;

    while idx < lines.len() {
        if let Some(header) = parse_markdown_table_row(lines[idx]) {
            if idx + 1 < lines.len() {
                if let Some(sep) = parse_markdown_table_row(lines[idx + 1]) {
                    if is_markdown_separator_row(&sep) {
                        let mut rows = vec![header];
                        idx += 2;
                        while idx < lines.len() {
                            if let Some(row) = parse_markdown_table_row(lines[idx]) {
                                rows.push(row);
                                idx += 1;
                            } else {
                                break;
                            }
                        }
                        tables.push(rows);
                        continue;
                    }
                }
            }
        }
        idx += 1;
    }

    tables
}

fn csv_escape_cell(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_string()
    }
}

/// Exports detected Markdown tables from OCR output into an RFC-4180 CSV file.
/// Returns the number of tables written.
pub fn export_tables_csv(ocr: &OcrResult, path: &Path) -> Result<usize> {
    let tables = extract_markdown_tables(&ocr.markdown);
    if tables.is_empty() {
        return Err(ScannerError::InvalidDocument(
            "No Markdown tables were detected in the OCR output.".to_string(),
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut out = String::new();
    for (ti, table) in tables.iter().enumerate() {
        if ti > 0 {
            out.push('\n');
        }
        if tables.len() > 1 {
            out.push_str(&format!("# Table {}\n", ti + 1));
        }
        for row in table {
            let line: Vec<String> = row.iter().map(|c| csv_escape_cell(c)).collect();
            out.push_str(&line.join(","));
            out.push('\n');
        }
    }
    std::fs::write(path, out)?;
    Ok(tables.len())
}

/// Exports detected Markdown tables from OCR output into an Excel `.xlsx` workbook
/// via the Python worker (`--markdown-to-xlsx`). Returns the number of tables written.
pub fn export_tables_xlsx(ocr: &OcrResult, path: &Path) -> Result<usize> {
    let tables = extract_markdown_tables(&ocr.markdown);
    if tables.is_empty() {
        return Err(ScannerError::InvalidDocument(
            "No Markdown tables were detected in the OCR output.".to_string(),
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let cmd = resolve_worker_command()?;
    let mut proc = build_std_command(&cmd);
    proc.arg("--markdown-to-xlsx")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = proc.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(ocr.markdown.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::OcrFailed(if stderr.is_empty() {
            format!("XLSX export failed with status {}", output.status)
        } else {
            stderr
        }));
    }
    Ok(tables.len())
}

/// PII categories automatically detectable inside OCR text blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiiKind {
    Email,
    Phone,
    Ssn,
    CardNumber,
}

impl PiiKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Email => "Email",
            Self::Phone => "Phone",
            Self::Ssn => "SSN",
            Self::CardNumber => "Card",
        }
    }
}

fn contains_email(text: &str) -> bool {
    for raw_tok in text.split_whitespace() {
        let tok =
            raw_tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '@' && c != '.');
        let Some((local, domain)) = tok.split_once('@') else {
            continue;
        };
        if local.is_empty()
            || domain.contains('@')
            || local.starts_with('.')
            || local.ends_with('.')
            || !local
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".+-_%".contains(c))
        {
            continue;
        }
        let Some((_, tld)) = domain.rsplit_once('.') else {
            continue;
        };
        if domain.len() >= 4
            && !domain.starts_with('.')
            && tld.len() >= 2
            && tld.chars().all(|c| c.is_ascii_alphabetic())
            && domain
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return true;
        }
    }
    false
}

fn contains_ssn(text: &str) -> bool {
    let b = text.as_bytes();
    if b.len() < 11 {
        return false;
    }
    for i in 0..=b.len() - 11 {
        let prev_ok = i == 0 || !b[i - 1].is_ascii_digit();
        let next_ok = i + 11 == b.len() || !b[i + 11].is_ascii_digit();
        if !prev_ok || !next_ok {
            continue;
        }
        let sep = b[i + 3];
        if (sep == b'-' || sep == b' ')
            && b[i + 6] == sep
            && b[i..i + 3].iter().all(u8::is_ascii_digit)
            && b[i + 4..i + 6].iter().all(u8::is_ascii_digit)
            && b[i + 7..i + 11].iter().all(u8::is_ascii_digit)
        {
            return true;
        }
    }
    false
}

fn luhn_valid(digits: &[u8]) -> bool {
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for &d in digits.iter().rev() {
        let mut val = u32::from(d);
        if double {
            val *= 2;
            if val > 9 {
                val -= 9;
            }
        }
        sum += val;
        double = !double;
    }
    sum % 10 == 0
}

fn contains_card_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut digits = Vec::new();
            let mut j = i;
            while j < bytes.len() {
                if bytes[j].is_ascii_digit() {
                    digits.push(bytes[j] - b'0');
                    j += 1;
                } else if (bytes[j] == b'-' || bytes[j] == b' ')
                    && j + 1 < bytes.len()
                    && bytes[j + 1].is_ascii_digit()
                {
                    j += 1;
                } else {
                    break;
                }
            }
            if digits.len() >= 13 && luhn_valid(&digits) {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

fn contains_phone(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() || bytes[i] == b'(' || bytes[i] == b'+' {
            let mut digit_count = 0usize;
            let mut sep_count = 0usize;
            let mut has_dash_dot_or_paren = false;
            let mut j = i;
            while j < bytes.len() {
                let c = bytes[j];
                if c.is_ascii_digit() {
                    digit_count += 1;
                    j += 1;
                } else if matches!(c, b'-' | b'.' | b'(' | b')' | b' ' | b'+') {
                    if c != b'+' {
                        sep_count += 1;
                    }
                    if matches!(c, b'-' | b'.' | b'(' | b')') {
                        has_dash_dot_or_paren = true;
                    }
                    j += 1;
                } else {
                    break;
                }
            }
            if (10..=13).contains(&digit_count) && sep_count >= 2 && has_dash_dot_or_paren {
                return true;
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    false
}

/// Inspects a text snippet for sensitive personal identifiers (SSN, payment card, email, phone).
pub fn detect_pii_in_text(text: &str) -> Option<PiiKind> {
    if contains_ssn(text) {
        Some(PiiKind::Ssn)
    } else if contains_card_number(text) {
        Some(PiiKind::CardNumber)
    } else if contains_email(text) {
        Some(PiiKind::Email)
    } else if contains_phone(text) {
        Some(PiiKind::Phone)
    } else {
        None
    }
}

/// Scans all OCR text blocks across all pages and returns `(page_index, block_index, kind)` matches.
pub fn find_pii_blocks(ocr: &OcrResult) -> Vec<(usize, usize, PiiKind)> {
    let mut hits = Vec::new();
    for page in &ocr.pages {
        for (bi, block) in page.blocks.iter().enumerate() {
            if let Some(kind) = detect_pii_in_text(&block.text) {
                hits.push((page.page_index, bi, kind));
            }
        }
    }
    hits
}

/// Smart metadata inferred heuristically from OCR text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartMetadata {
    pub suggested_title: String,
    pub detected_date: Option<String>,
    pub suggested_filename: String,
    pub tags: Vec<String>,
}

fn find_iso_date(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if i + 10 <= bytes.len() {
            let s = &text[i..i + 10];
            let b = s.as_bytes();
            if b[0..4].iter().all(u8::is_ascii_digit)
                && (b[4] == b'-' || b[4] == b'/')
                && b[5..7].iter().all(u8::is_ascii_digit)
                && b[7] == b[4]
                && b[8..10].iter().all(u8::is_ascii_digit)
            {
                let month: u32 = s[5..7].parse().unwrap_or(0);
                let day: u32 = s[8..10].parse().unwrap_or(0);
                if (1..=12).contains(&month) && (1..=31).contains(&day) {
                    return Some(format!("{}-{month:02}-{day:02}", &s[0..4]));
                }
            }
            if b[0..2].iter().all(u8::is_ascii_digit)
                && (b[2] == b'/' || b[2] == b'-')
                && b[3..5].iter().all(u8::is_ascii_digit)
                && b[5] == b[2]
                && b[6..10].iter().all(u8::is_ascii_digit)
            {
                let month: u32 = s[0..2].parse().unwrap_or(0);
                let day: u32 = s[3..5].parse().unwrap_or(0);
                let year: u32 = s[6..10].parse().unwrap_or(0);
                if (1900..=2100).contains(&year)
                    && (1..=12).contains(&month)
                    && (1..=31).contains(&day)
                {
                    return Some(format!("{year:04}-{month:02}-{day:02}"));
                }
            }
        }
    }
    None
}

/// Extracts a clean document title, detected date, and document-type tags from OCR text.
pub fn infer_smart_metadata_from_ocr(ocr: &OcrResult) -> SmartMetadata {
    let source_lines = if ocr.plain_text.trim().is_empty() {
        ocr.markdown.as_str()
    } else {
        ocr.plain_text.as_str()
    };

    let suggested_title = source_lines
        .lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| {
            !l.is_empty()
                && !l.starts_with("<!--")
                && !l.starts_with("---")
                && !l.chars().all(|c| c == '-' || c == '|' || c == ' ')
        })
        .unwrap_or("Scanned Document")
        .chars()
        .take(64)
        .collect::<String>();

    let combined = format!("{}\n{}", ocr.plain_text, ocr.markdown);
    let lower = combined.to_ascii_lowercase();
    let detected_date = find_iso_date(&combined);

    let mut tags = Vec::new();
    for (kw, tag) in [
        ("invoice", "invoice"),
        ("receipt", "receipt"),
        ("contract", "contract"),
        ("agreement", "contract"),
        ("statement", "statement"),
        ("medical", "medical"),
        ("patient", "medical"),
        ("tax", "tax"),
        ("w-2", "tax"),
        ("1099", "tax"),
        ("report", "report"),
        ("letter", "letter"),
        ("form", "form"),
    ] {
        if lower.contains(kw) && !tags.iter().any(|t| t == tag) {
            tags.push(tag.to_string());
        }
    }

    let slug: String = suggested_title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(48)
        .collect();
    let stem = if slug.is_empty() {
        "scan".to_string()
    } else {
        slug
    };
    let suggested_filename = if let Some(ref d) = detected_date {
        format!("{d}_{stem}.pdf")
    } else {
        crate::config::suggest_export_filename(Some(&suggested_title), "pdf")
    };

    SmartMetadata {
        suggested_title,
        detected_date,
        suggested_filename,
        tags,
    }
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

    #[test]
    fn extracts_markdown_tables_to_csv_and_infers_smart_metadata() {
        let ocr = OcrResult {
            markdown: "# ACME Corp Invoice #402\n\nDate: 2026-11-08\n\n| Item | Qty | Total |\n| --- | --- | --- |\n| Bolt \"M6\" | 10 | $5.00 |\n| Washer, Zinc | 20 | $4.00 |\n".into(),
            plain_text: "ACME Corp Invoice #402\nDate: 2026-11-08\nTotal: $9.00".into(),
            html: String::new(),
            docling_json: serde_json::json!({}),
            pages: Vec::new(),
        };

        let tables = extract_markdown_tables(&ocr.markdown);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].len(), 3);
        assert_eq!(tables[0][1][0], "Bolt \"M6\"");

        let dir = tempfile::tempdir().unwrap();
        let csv_path = dir.path().join("tables.csv");
        let count = export_tables_csv(&ocr, &csv_path).unwrap();
        assert_eq!(count, 1);
        let csv = std::fs::read_to_string(&csv_path).unwrap();
        assert!(csv.contains("\"Bolt \"\"M6\"\"\""));
        assert!(csv.contains("\"Washer, Zinc\""));

        let meta = infer_smart_metadata_from_ocr(&ocr);
        assert_eq!(meta.suggested_title, "ACME Corp Invoice #402");
        assert_eq!(meta.detected_date.as_deref(), Some("2026-11-08"));
        assert!(meta.tags.contains(&"invoice".to_string()));
        assert_eq!(
            meta.suggested_filename,
            "2026-11-08_acme-corp-invoice-402.pdf"
        );
    }

    #[test]
    fn detects_pii_in_ocr_blocks_without_false_positives() {
        assert_eq!(
            detect_pii_in_text("Contact: jane.doe@example.org"),
            Some(PiiKind::Email)
        );
        assert_eq!(detect_pii_in_text("SSN: 123-45-6789"), Some(PiiKind::Ssn));
        assert_eq!(
            detect_pii_in_text("Call (555) 234-5678 ext 2"),
            Some(PiiKind::Phone)
        );
        assert_eq!(
            detect_pii_in_text("Card: 4532 0151 1283 0366"),
            Some(PiiKind::CardNumber)
        );
        assert_eq!(detect_pii_in_text("Invoice Date: 2026-12-18 #90210"), None);
    }
}
