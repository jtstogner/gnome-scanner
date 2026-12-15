use crate::error::{Result, ScannerError};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Live scan progress emitted while `scanimage --progress` acquires a page.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanProgress {
    pub fraction: f32,
    pub page_number: Option<usize>,
    pub message: String,
}

/// Represents a SANE scanner device discovered via `scanimage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannerDevice {
    pub name: String,
    pub vendor: String,
    pub model: String,
    pub device_type: String,
    pub is_video_device: bool,
}

impl ScannerDevice {
    /// Returns `true` when `name` contains no control characters or UTF-8 replacement characters.
    pub fn is_valid(&self) -> bool {
        is_valid_device_name(&self.name)
    }

    /// Returns a human-friendly display label for UI dropdowns.
    pub fn display_name(&self) -> String {
        let vendor = self.vendor.trim();
        let model = self.model.trim();
        if !vendor.is_empty() && !model.is_empty() {
            if model.to_lowercase().starts_with(&vendor.to_lowercase()) {
                format!("{model} ({})", self.name)
            } else {
                format!("{vendor} {model} ({})", self.name)
            }
        } else if !model.is_empty() {
            format!("{model} ({})", self.name)
        } else {
            self.name.clone()
        }
    }
}

/// Physical scan region on a flatbed platen in millimeters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScanRegionMm {
    pub left_mm: f32,
    pub top_mm: f32,
    pub width_mm: f32,
    pub height_mm: f32,
}

/// Probed options for a specific SANE scanner device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScannerCapabilities {
    pub sources: Vec<String>,
    pub modes: Vec<String>,
    pub resolutions: Vec<u32>,
    pub has_adf: bool,
    pub adf_source_name: Option<String>,
    pub flatbed_source_name: Option<String>,
    pub max_width_mm: Option<f32>,
    pub max_height_mm: Option<f32>,
}

impl Default for ScannerCapabilities {
    fn default() -> Self {
        Self {
            sources: vec!["Flatbed".to_string()],
            modes: vec![
                "Color".to_string(),
                "Gray".to_string(),
                "Lineart".to_string(),
            ],
            resolutions: vec![150, 300, 600],
            has_adf: false,
            adf_source_name: None,
            flatbed_source_name: Some("Flatbed".to_string()),
            max_width_mm: None,
            max_height_mm: None,
        }
    }
}

impl ScannerCapabilities {
    /// Returns the flatbed width and height in millimeters, falling back to A4/Letter max (`215.9 x 297.0 mm`).
    pub fn bed_size_mm(&self) -> (f32, f32) {
        (
            self.max_width_mm.unwrap_or(215.9).max(50.0),
            self.max_height_mm.unwrap_or(297.0).max(50.0),
        )
    }
}

/// Configuration for a single-page or ADF batch scan job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanJobConfig {
    pub device: String,
    pub source: Option<String>,
    pub mode: Option<String>,
    pub dpi: u32,
    pub batch_adf: bool,
    pub max_pages: Option<u32>,
    #[serde(default)]
    pub region: Option<ScanRegionMm>,
}

/// Target destination for `build_scan_args`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanOutputTarget<'a> {
    SingleFile(&'a Path),
    BatchDirectory(&'a Path),
}

fn ensure_scanimage_exists() -> Result<()> {
    match Command::new("scanimage").arg("--version").output() {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err(ScannerError::ScanImageMissing)
        }
        Err(err) => Err(ScannerError::Io(err)),
    }
}

fn wait_with_timeout(mut child: Child, timeout: Duration) -> Result<std::process::Output> {
    let start = Instant::now();
    let stdout_handle = child.stdout.take().map(|out| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let mut reader = out;
            let _ = reader.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|err| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let mut reader = err;
            let _ = reader.read_to_end(&mut buf);
            buf
        })
    });

    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ScannerError::ScannerTimeout(timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn run_scanimage_with_timeout(args: &[&str], timeout: Duration) -> Result<std::process::Output> {
    ensure_scanimage_exists()?;
    let child = Command::new("scanimage")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ScannerError::ScanImageMissing
            } else {
                ScannerError::Io(err)
            }
        })?;
    wait_with_timeout(child, timeout)
}

const DEVICE_RECORD_START: &str = "@@GNOME_SCANNER_DEV@@\t";
const DEVICE_RECORD_END: &str = "\t@@END@@";

fn is_valid_device_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c.is_control() || c == '\u{FFFD}')
}

fn sanitize_device_field(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && *c != '\u{FFFD}')
        .collect::<String>()
        .trim()
        .to_string()
}

/// Discovers connected SANE scanner devices.
pub fn list_devices(include_video: bool, timeout: Duration) -> Result<Vec<ScannerDevice>> {
    let output = run_scanimage_with_timeout(
        &["-f", "%n@@GNOME_SCANNER_DEV@@\t%d\t%v\t%m\t%t\t@@END@@%n"],
        timeout,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::ScannerCommandFailed(if stderr.is_empty() {
            format!("scanimage exited with status {}", output.status)
        } else {
            stderr
        }));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_device_list_inner(&text, include_video, true))
}

/// Parses tab-separated output of `scanimage -f "%d\t%v\t%m\t%t%n"` (and framed sentinel records).
pub fn parse_device_list(stdout: &str, include_video: bool) -> Vec<ScannerDevice> {
    parse_device_list_inner(stdout, include_video, false)
}

fn parse_device_list_inner(
    stdout: &str,
    include_video: bool,
    require_sentinels: bool,
) -> Vec<ScannerDevice> {
    let use_sentinels = require_sentinels || stdout.contains(DEVICE_RECORD_START);
    let mut devices = Vec::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = if use_sentinels {
            let Some((_, after_start)) = line.split_once(DEVICE_RECORD_START) else {
                continue;
            };
            let Some((payload, _)) = after_start.split_once(DEVICE_RECORD_END) else {
                continue;
            };
            payload.split('\t').collect()
        } else {
            if line.trim().is_empty() {
                continue;
            }
            let raw_parts: Vec<&str> = line.split('\t').collect();
            if raw_parts.len() < 4
                || raw_parts.iter().any(|f| {
                    f.chars()
                        .any(|c| c == '\0' || c == '\u{FFFD}' || c.is_control())
                })
            {
                continue;
            }
            raw_parts
        };

        let name = parts[0].trim().to_string();
        if !is_valid_device_name(&name) {
            continue;
        }
        if devices.iter().any(|d: &ScannerDevice| d.name == name) {
            continue;
        }
        let vendor = parts
            .get(1)
            .map(|s| sanitize_device_field(s))
            .unwrap_or_default();
        let model = parts
            .get(2)
            .map(|s| sanitize_device_field(s))
            .unwrap_or_default();
        let device_type = parts
            .get(3)
            .map(|s| sanitize_device_field(s))
            .unwrap_or_default();

        let is_video_device = name.starts_with("v4l:")
            || device_type.to_lowercase().contains("video")
            || device_type.to_lowercase().contains("camera");

        if !include_video && is_video_device {
            continue;
        }

        devices.push(ScannerDevice {
            name,
            vendor,
            model,
            device_type,
            is_video_device,
        });
    }

    // Sort physical/network scanners before video devices and test backend.
    devices.sort_by_key(|d| {
        let priority = if d.is_video_device {
            2
        } else if d.name == "test" || d.name.starts_with("test:") {
            1
        } else {
            0
        };
        (priority, d.name.clone())
    });

    devices
}

/// Queries `scanimage -d <device> --help` and parses supported sources, modes, and DPIs.
pub fn probe_capabilities(device: &str, timeout: Duration) -> Result<ScannerCapabilities> {
    let output = run_scanimage_with_timeout(&["-d", device, "--help"], timeout)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::ScannerCommandFailed(if stderr.is_empty() {
            format!("Failed to probe scanner '{device}'")
        } else {
            stderr
        }));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_capabilities(&text))
}

fn strip_default_bracket(raw: &str) -> &str {
    if let Some(idx) = raw.rfind('[') {
        raw[..idx].trim()
    } else {
        raw.trim()
    }
}

fn is_adf_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("adf")
        || lower.contains("feeder")
        || lower.contains("automatic document")
        || lower.contains("duplex")
}

fn is_flatbed_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("flatbed") || lower.contains("platen")
}

fn parse_mm_upper_bound(rest: &str) -> Option<f32> {
    let opts = strip_default_bracket(rest);
    let cleaned = opts.split_whitespace().next().unwrap_or("");
    let range_str = cleaned.trim_end_matches("mm");
    let (_, upper) = range_str.split_once("..")?;
    let val = upper.trim().trim_end_matches("mm").parse::<f32>().ok()?;
    if val.is_finite() && val >= 20.0 {
        Some(val)
    } else {
        None
    }
}

/// Parses `--source`, `--mode`, `--resolution`, `-x`, and `-y` from `scanimage --help` output.
pub fn parse_capabilities(help_output: &str) -> ScannerCapabilities {
    let mut sources: Vec<String> = Vec::new();
    let mut modes: Vec<String> = Vec::new();
    let mut resolutions: Vec<u32> = Vec::new();
    let mut max_width_mm: Option<f32> = None;
    let mut max_height_mm: Option<f32> = None;

    for line in help_output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("-x ") {
            if !rest.contains("[inactive]") {
                if let Some(v) = parse_mm_upper_bound(rest) {
                    max_width_mm = Some(v);
                }
            }
            continue;
        } else if let Some(rest) = trimmed.strip_prefix("-y ") {
            if !rest.contains("[inactive]") {
                if let Some(v) = parse_mm_upper_bound(rest) {
                    max_height_mm = Some(v);
                }
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("--source ") {
            if rest.contains("[inactive]") {
                continue;
            }
            let opts_str = strip_default_bracket(rest);
            for item in opts_str.split('|') {
                let item = item.trim();
                if !item.is_empty() && !sources.iter().any(|s| s == item) {
                    sources.push(item.to_string());
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("--mode ") {
            if rest.contains("[inactive]") {
                continue;
            }
            let opts_str = strip_default_bracket(rest);
            for item in opts_str.split('|') {
                let item = item.trim();
                if !item.is_empty() && !modes.iter().any(|m| m == item) {
                    modes.push(item.to_string());
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("--resolution ") {
            if rest.contains("[inactive]") {
                continue;
            }
            let opts_str = strip_default_bracket(rest);
            let cleaned = opts_str.trim_end_matches("dpi").trim();
            if cleaned.contains("..") {
                // Range such as `1..1200dpi (in steps of 1)` -> map to standard DPI presets within bounds.
                let range_part = cleaned.split_whitespace().next().unwrap_or("");
                let bounds: Vec<&str> = range_part.split("..").collect();
                if bounds.len() == 2 {
                    let min_dpi = bounds[0].trim().parse::<u32>().unwrap_or(50);
                    let max_dpi = bounds[1]
                        .trim()
                        .trim_end_matches("dpi")
                        .parse::<u32>()
                        .unwrap_or(600);
                    for preset in [75u32, 100, 150, 200, 300, 600, 1200] {
                        if preset >= min_dpi && preset <= max_dpi && !resolutions.contains(&preset)
                        {
                            resolutions.push(preset);
                        }
                    }
                }
            } else {
                for item in cleaned.split('|') {
                    if let Ok(val) = item.trim().trim_end_matches("dpi").trim().parse::<u32>() {
                        if !resolutions.contains(&val) {
                            resolutions.push(val);
                        }
                    }
                }
            }
        }
    }

    if sources.is_empty() {
        sources.push("Flatbed".to_string());
    }
    if modes.is_empty() {
        modes = vec![
            "Color".to_string(),
            "Gray".to_string(),
            "Lineart".to_string(),
        ];
    }
    if resolutions.is_empty() {
        resolutions = vec![150, 300, 600];
    }
    resolutions.sort_unstable();

    let adf_source_name = sources.iter().find(|s| is_adf_name(s)).cloned();
    let flatbed_source_name = sources.iter().find(|s| is_flatbed_name(s)).cloned();
    let has_adf = adf_source_name.is_some();

    ScannerCapabilities {
        sources,
        modes,
        resolutions,
        has_adf,
        adf_source_name,
        flatbed_source_name,
        max_width_mm,
        max_height_mm,
    }
}

/// Parses a single `scanimage --progress` segment (e.g. `Progress: 42.5%`) into `0.0..=1.0`.
pub fn parse_scanimage_progress(segment: &str) -> Option<f32> {
    let trimmed = segment.trim();
    let lower = trimmed.to_ascii_lowercase();
    let idx = lower.find("progress:")?;
    let after = trimmed[idx + "progress:".len()..].trim();
    let pct_str = after.strip_suffix('%').unwrap_or(after).trim();
    let pct: f32 = pct_str.parse().ok()?;
    if !pct.is_finite() {
        return None;
    }
    Some((pct / 100.0).clamp(0.0, 1.0))
}

fn spawn_stderr_progress_reader<F>(
    stderr: ChildStderr,
    current_page: Option<Arc<AtomicUsize>>,
    mut on_progress: F,
) -> JoinHandle<String>
where
    F: FnMut(ScanProgress) + Send + 'static,
{
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut buf = [0u8; 256];
        let mut pending = Vec::new();
        let mut non_progress_lines = Vec::new();

        let mut handle_segment = |raw: &[u8]| {
            let seg = String::from_utf8_lossy(raw).trim().to_string();
            if seg.is_empty() {
                return;
            }
            if let Some(fraction) = parse_scanimage_progress(&seg) {
                let page_number = current_page.as_ref().map(|p| p.load(Ordering::Relaxed));
                let pct = (fraction * 100.0).round() as u32;
                let message = match page_number {
                    Some(n) => format!("Scanning ADF page {n}... {pct}%"),
                    None => format!("Scanning page... {pct}%"),
                };
                on_progress(ScanProgress {
                    fraction,
                    page_number,
                    message,
                });
            } else {
                non_progress_lines.push(seg);
            }
        };

        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b == b'\r' || b == b'\n' {
                            handle_segment(&pending);
                            pending.clear();
                        } else {
                            pending.push(b);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        if !pending.is_empty() {
            handle_segment(&pending);
        }
        non_progress_lines.join("\n")
    })
}

/// Builds the CLI argument vector for `scanimage`.
pub fn build_scan_args(config: &ScanJobConfig, target: ScanOutputTarget<'_>) -> Vec<String> {
    let mut args = vec![
        "-d".to_string(),
        config.device.clone(),
        "--format=png".to_string(),
        "--progress".to_string(),
    ];

    if let Some(source) = config.source.as_deref().filter(|s| !s.trim().is_empty()) {
        args.push("--source".to_string());
        args.push(source.to_string());
    }

    if let Some(mode) = config.mode.as_deref().filter(|m| !m.trim().is_empty()) {
        args.push("--mode".to_string());
        args.push(mode.to_string());
    }

    if config.dpi > 0 {
        args.push("--resolution".to_string());
        args.push(config.dpi.to_string());
    }

    if !config.batch_adf {
        if let Some(region) = config.region {
            if region.width_mm >= 1.0 && region.height_mm >= 1.0 {
                args.push("-l".to_string());
                args.push(format!("{:.1}", region.left_mm.max(0.0)));
                args.push("-t".to_string());
                args.push(format!("{:.1}", region.top_mm.max(0.0)));
                args.push("-x".to_string());
                args.push(format!("{:.1}", region.width_mm));
                args.push("-y".to_string());
                args.push(format!("{:.1}", region.height_mm));
            }
        }
    }

    match target {
        ScanOutputTarget::SingleFile(path) => {
            args.push(format!("--output-file={}", path.display()));
        }
        ScanOutputTarget::BatchDirectory(dir) => {
            let pattern = dir.join("page_%04d.png");
            args.push(format!("--batch={}", pattern.display()));
            args.push("--batch-print".to_string());
            if let Some(max_pages) = config.max_pages.filter(|&n| n > 0) {
                args.push(format!("--batch-count={max_pages}"));
            }
        }
    }

    args
}

/// Scans a single page to `output_path` and returns the path on success.
pub fn scan_single(
    config: &ScanJobConfig,
    output_path: &Path,
    timeout: Duration,
) -> Result<PathBuf> {
    scan_single_with_progress(config, output_path, timeout, |_| {})
}

/// Scans a single page to `output_path`, streaming live `ScanProgress` updates.
pub fn scan_single_with_progress<F>(
    config: &ScanJobConfig,
    output_path: &Path,
    timeout: Duration,
    on_progress: F,
) -> Result<PathBuf>
where
    F: FnMut(ScanProgress) + Send + 'static,
{
    scan_single_cancellable(config, output_path, timeout, None, on_progress)
}

/// Scans a single page to `output_path`, supporting cancellation and progress callbacks.
pub fn scan_single_cancellable<F>(
    config: &ScanJobConfig,
    output_path: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    on_progress: F,
) -> Result<PathBuf>
where
    F: FnMut(ScanProgress) + Send + 'static,
{
    ensure_scanimage_exists()?;
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let args = build_scan_args(config, ScanOutputTarget::SingleFile(output_path));
    let mut child = Command::new("scanimage")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout_handle = child.stdout.take().map(|out| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut reader = out;
            let _ = reader.read_to_end(&mut buf);
        })
    });
    let stderr_handle = child
        .stderr
        .take()
        .map(|err| spawn_stderr_progress_reader(err, None, on_progress));

    let start = Instant::now();
    let status = loop {
        if cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stdout_handle {
                let _ = h.join();
            }
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(ScannerError::Cancelled);
        }
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ScannerError::ScannerTimeout(timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }
    };

    if let Some(h) = stdout_handle {
        let _ = h.join();
    }
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if !status.success() {
        return Err(ScannerError::ScannerCommandFailed(
            if stderr.trim().is_empty() {
                format!("scanimage exited with status {status}")
            } else {
                stderr.trim().to_string()
            },
        ));
    }

    if !output_path.exists() {
        return Err(ScannerError::ScannerCommandFailed(
            "scanimage completed without creating the output image".to_string(),
        ));
    }

    Ok(output_path.to_path_buf())
}

/// Scans pages from an Automatic Document Feeder (ADF) into `output_dir`.
/// Invokes `on_page_scanned` as each page finishes writing.
pub fn scan_adf_batch<F>(
    config: &ScanJobConfig,
    output_dir: &Path,
    timeout: Duration,
    on_page_scanned: F,
) -> Result<Vec<PathBuf>>
where
    F: FnMut(PathBuf),
{
    scan_adf_batch_with_progress(config, output_dir, timeout, on_page_scanned, |_| {})
}

/// Scans pages from an ADF into `output_dir`, streaming both completed pages and live progress.
pub fn scan_adf_batch_with_progress<FP, FG>(
    config: &ScanJobConfig,
    output_dir: &Path,
    timeout: Duration,
    on_page_scanned: FP,
    on_progress: FG,
) -> Result<Vec<PathBuf>>
where
    FP: FnMut(PathBuf),
    FG: FnMut(ScanProgress) + Send + 'static,
{
    scan_adf_batch_cancellable(
        config,
        output_dir,
        timeout,
        None,
        on_page_scanned,
        on_progress,
    )
}

/// Scans pages from an ADF into `output_dir`, supporting cancellation, page streaming, and progress.
pub fn scan_adf_batch_cancellable<FP, FG>(
    config: &ScanJobConfig,
    output_dir: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    mut on_page_scanned: FP,
    on_progress: FG,
) -> Result<Vec<PathBuf>>
where
    FP: FnMut(PathBuf),
    FG: FnMut(ScanProgress) + Send + 'static,
{
    ensure_scanimage_exists()?;
    std::fs::create_dir_all(output_dir)?;

    let mut adf_config = config.clone();
    adf_config.batch_adf = true;

    let args = build_scan_args(&adf_config, ScanOutputTarget::BatchDirectory(output_dir));
    let mut child = Command::new("scanimage")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let current_page = Arc::new(AtomicUsize::new(1));
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ScannerError::ScannerCommandFailed("Missing scanimage stdout".into()))?;
    let stderr_handle = child
        .stderr
        .take()
        .map(|err| spawn_stderr_progress_reader(err, Some(Arc::clone(&current_page)), on_progress));

    let (line_tx, line_rx) = mpsc::channel::<std::io::Result<String>>();
    let stdout_handle = std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });

    let start = Instant::now();
    let mut pages = Vec::new();

    loop {
        if cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(ScannerError::Cancelled);
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            return Err(ScannerError::ScannerTimeout(timeout.as_secs()));
        }

        match line_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(Ok(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let path = PathBuf::from(trimmed);
                if path.exists() {
                    on_page_scanned(path.clone());
                    pages.push(path);
                    current_page.fetch_add(1, Ordering::Relaxed);
                }
            }
            Ok(Err(err)) => return Err(ScannerError::Io(err)),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let _ = stdout_handle.join();

    let status = child.wait()?;
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    // SANE frequently exits with non-zero (SANE_STATUS_NO_DOCS = 7) when the ADF empties
    // after scanning the final sheet; treat that as success if at least one page was scanned.
    if pages.is_empty() && !status.success() {
        return Err(ScannerError::ScannerCommandFailed(
            if stderr.trim().is_empty() {
                format!("ADF scan failed with exit status {status}")
            } else {
                stderr.trim().to_string()
            },
        ));
    }

    // Fallback check in case stdout didn't flush filenames cleanly.
    if pages.is_empty() {
        let mut fallback = Vec::new();
        for entry in std::fs::read_dir(output_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("png") {
                fallback.push(path);
            }
        }
        fallback.sort();
        for p in &fallback {
            on_page_scanned(p.clone());
        }
        pages = fallback;
    }

    if pages.is_empty() {
        return Err(ScannerError::ScannerCommandFailed(
            "No pages were scanned from the feeder".to_string(),
        ));
    }

    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devices_and_filters_v4l_by_default() {
        let sample = "\
v4l:/dev/video2\tNoname\tIntegrated Camera\tvirtual device
v4l:/dev/video0\tNoname\tWebcam\tvirtual device
airscan:e0:HP LaserJet Pro MFP\tHP\tLaserJet Pro MFP\tnetwork scanner
test\tNoname\tfrontend-tester\tvirtual device
";
        let filtered = parse_device_list(sample, false);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].name, "airscan:e0:HP LaserJet Pro MFP");
        assert_eq!(filtered[1].name, "test");

        let all = parse_device_list(sample, true);
        assert_eq!(all.len(), 4);
        assert!(all[2].is_video_device);
    }

    #[test]
    fn parses_capabilities_sources_modes_and_resolutions() {
        let help = "\
Options specific to device `test':
  Scan Mode:
    --mode Gray|Color|Lineart [Color]
    --resolution 1..1200dpi (in steps of 1) [50]
    --source Flatbed|Automatic Document Feeder [Flatbed]
";
        let caps = parse_capabilities(help);
        assert_eq!(caps.sources, vec!["Flatbed", "Automatic Document Feeder"]);
        assert!(caps.has_adf);
        assert_eq!(
            caps.adf_source_name.as_deref(),
            Some("Automatic Document Feeder")
        );
        assert_eq!(caps.flatbed_source_name.as_deref(), Some("Flatbed"));
        assert_eq!(caps.modes, vec!["Gray", "Color", "Lineart"]);
        assert_eq!(caps.resolutions, vec![75, 100, 150, 200, 300, 600, 1200]);
    }

    #[test]
    fn parses_discrete_resolutions() {
        let help = "\
    --mode Color|Gray [Color]
    --resolution 75|150|300|600dpi [300]
    --source Platen|ADF Duplex [Platen]
";
        let caps = parse_capabilities(help);
        assert_eq!(caps.resolutions, vec![75, 150, 300, 600]);
        assert!(caps.has_adf);
        assert_eq!(caps.adf_source_name.as_deref(), Some("ADF Duplex"));
        assert_eq!(caps.flatbed_source_name.as_deref(), Some("Platen"));
    }

    #[test]
    fn builds_single_and_adf_scan_args() {
        let cfg = ScanJobConfig {
            device: "airscan:e0:HP".to_string(),
            source: Some("Flatbed".to_string()),
            mode: Some("Color".to_string()),
            dpi: 300,
            batch_adf: false,
            max_pages: None,
            region: None,
        };
        let args = build_scan_args(&cfg, ScanOutputTarget::SingleFile(Path::new("/tmp/p1.png")));
        assert_eq!(
            args,
            vec![
                "-d",
                "airscan:e0:HP",
                "--format=png",
                "--progress",
                "--source",
                "Flatbed",
                "--mode",
                "Color",
                "--resolution",
                "300",
                "--output-file=/tmp/p1.png",
            ]
        );

        let region_cfg = ScanJobConfig {
            region: Some(ScanRegionMm {
                left_mm: 10.0,
                top_mm: 20.5,
                width_mm: 150.0,
                height_mm: 200.0,
            }),
            ..cfg
        };
        let region_args = build_scan_args(
            &region_cfg,
            ScanOutputTarget::SingleFile(Path::new("/tmp/reg.png")),
        );
        assert!(region_args.windows(2).any(|w| w == ["-l", "10.0"]));
        assert!(region_args.windows(2).any(|w| w == ["-t", "20.5"]));
        assert!(region_args.windows(2).any(|w| w == ["-x", "150.0"]));
        assert!(region_args.windows(2).any(|w| w == ["-y", "200.0"]));

        let adf_cfg = ScanJobConfig {
            device: "airscan:e0:HP".to_string(),
            source: Some("ADF".to_string()),
            mode: Some("Gray".to_string()),
            dpi: 200,
            batch_adf: true,
            max_pages: Some(5),
            region: None,
        };
        let adf_args = build_scan_args(
            &adf_cfg,
            ScanOutputTarget::BatchDirectory(Path::new("/tmp/batch")),
        );
        assert_eq!(
            adf_args,
            vec![
                "-d",
                "airscan:e0:HP",
                "--format=png",
                "--progress",
                "--source",
                "ADF",
                "--mode",
                "Gray",
                "--resolution",
                "200",
                "--batch=/tmp/batch/page_%04d.png",
                "--batch-print",
                "--batch-count=5",
            ]
        );
    }

    #[test]
    fn parses_scanimage_progress_segments() {
        assert_eq!(parse_scanimage_progress("Progress: 0.0%"), Some(0.0));
        let mid = parse_scanimage_progress("progress: 42.5%\r").unwrap();
        assert!((mid - 0.425).abs() < 1e-4);
        assert_eq!(parse_scanimage_progress("Progress: 120.0%"), Some(1.0));
        assert_eq!(
            parse_scanimage_progress("scanimage: rounded value of br-x"),
            None
        );
    }

    #[test]
    fn ignores_leaked_binary_garbage_in_device_list() {
        // Simulates a SANE backend writing raw gzip/binary chunks to stdout before framed devices,
        // including embedded newlines, tabs, control chars, U+FFFD, and no newline before the first record.
        let framed = concat!(
            "\u{001f}\u{FFFD}\u{0008}\0\t\u{001b}1\n",
            "more\tgarbage\u{0007}\u{FFFD}lines\twith\tfour\tcolumns\n",
            "raw_binary_without_newline@@GNOME_SCANNER_DEV@@\tv4l:/dev/video0\tNoname\tWebcam\tvirtual device\t@@END@@\n",
            "@@GNOME_SCANNER_DEV@@\tairscan:e0:HP MFP\tHP\tLaserJet Pro MFP\tnetwork scanner\t@@END@@\n",
        );

        let no_video = parse_device_list(framed, false);
        assert_eq!(no_video.len(), 1);
        assert_eq!(no_video[0].name, "airscan:e0:HP MFP");
        assert!(no_video[0].is_valid());

        let with_video = parse_device_list(framed, true);
        assert_eq!(with_video.len(), 2);
        assert_eq!(with_video[0].name, "airscan:e0:HP MFP");
        assert_eq!(with_video[1].name, "v4l:/dev/video0");

        // Strict sentinel mode (used by list_devices) yields 0 devices when only binary garbage appears.
        let binary_only = "\u{001f}\u{FFFD}\u{0008}\0garbage\ta\tb\tc\nd\te\tf\tg\n";
        assert!(parse_device_list_inner(binary_only, true, true).is_empty());

        // Legacy unframed parser rejects control/replacement chars and <4 column garbage lines.
        let legacy_mixed = concat!(
            "\u{FFFD}bad\tV\tM\tscanner\n",
            "short_garbage_line\n",
            "ok:scanner\tVendor\tModel\tflatbed\n",
        );
        let parsed_legacy = parse_device_list(legacy_mixed, false);
        assert_eq!(parsed_legacy.len(), 1);
        assert_eq!(parsed_legacy[0].name, "ok:scanner");
    }
}
