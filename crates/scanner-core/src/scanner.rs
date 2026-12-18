use crate::error::{Result, ScannerError};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Live scan progress emitted while scanning a page.
#[derive(Debug, Clone)]
pub struct ScanProgress {
    pub fraction: f32,
    pub page_number: Option<usize>,
    pub message: String,
    pub preview_image: Option<Arc<image::DynamicImage>>,
}

impl PartialEq for ScanProgress {
    fn eq(&self, other: &Self) -> bool {
        self.fraction == other.fraction
            && self.page_number == other.page_number
            && self.message == other.message
    }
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
    pub supports_duplex: bool,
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
            supports_duplex: false,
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

    /// Returns a concise human-readable capability summary for tooltips, status bar, and CLI output.
    pub fn summary(&self) -> String {
        let mut sources_str = self.sources.join(", ");
        if self.supports_duplex && !sources_str.to_ascii_lowercase().contains("duplex") {
            sources_str.push_str(" (Duplex)");
        }
        let modes_str = self.modes.join(", ");
        let dpi_str = match (self.resolutions.first(), self.resolutions.last()) {
            (Some(lo), Some(hi)) if lo != hi => format!("{lo}-{hi} DPI"),
            (Some(d), _) => format!("{d} DPI"),
            (None, _) => "300 DPI".to_string(),
        };
        if let (Some(w), Some(h)) = (self.max_width_mm, self.max_height_mm) {
            format!(
                "{sources_str} · {modes_str} · {dpi_str} · {:.0}x{:.0} mm",
                w.round(),
                h.round()
            )
        } else {
            format!("{sources_str} · {modes_str} · {dpi_str}")
        }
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

pub(crate) fn is_valid_device_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c.is_control() || c == '\u{FFFD}')
}

pub(crate) fn sanitize_device_field(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && *c != '\u{FFFD}')
        .collect::<String>()
        .trim()
        .to_string()
}

/// Returns `"libsane"` when direct `libsane.so.1` FFI is active, or `"scanimage"` when using the CLI fallback.
pub fn active_scanner_backend() -> &'static str {
    if crate::sane_ffi::is_available() {
        "libsane"
    } else {
        "scanimage"
    }
}

/// Discovers connected SANE scanner devices.
pub fn list_devices(include_video: bool, timeout: Duration) -> Result<Vec<ScannerDevice>> {
    if crate::sane_ffi::is_available() {
        return crate::sane_ffi::list_devices(include_video);
    }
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
    devices.sort_by_key(|d| (backend_priority(&d.name), d.name.clone()));

    devices
}

/// Backend preference order when collapsing duplicate SANE drivers for one physical scanner.
/// Prefers `airscan:` > `escl:` > vendor/USB/network backends > `test` > `v4l:`.
pub fn backend_priority(device_name: &str) -> u8 {
    let lower = device_name.trim().to_ascii_lowercase();
    if lower.starts_with("v4l:") {
        4
    } else if lower == "test" || lower.starts_with("test:") {
        3
    } else if lower.starts_with("airscan:") {
        0
    } else if lower.starts_with("escl:") {
        1
    } else {
        2
    }
}

fn extract_ipv4(text: &str) -> Option<String> {
    let mut start = None;
    for (idx, ch) in text.char_indices() {
        let is_ip_char = ch.is_ascii_digit() || ch == '.';
        if is_ip_char {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            if let Some(ip) = validate_ipv4(&text[s..idx]) {
                return Some(ip);
            }
        }
    }
    if let Some(s) = start {
        if let Some(ip) = validate_ipv4(&text[s..]) {
            return Some(ip);
        }
    }
    None
}

fn validate_ipv4(candidate: &str) -> Option<String> {
    let parts: Vec<&str> = candidate.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    if parts
        .iter()
        .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok())
    {
        Some(parts.join("."))
    } else {
        None
    }
}

fn is_placeholder_vendor(vendor: &str) -> bool {
    let v = vendor.trim().to_ascii_lowercase();
    v.is_empty() || matches!(v.as_str(), "escl" | "wsd" | "noname" | "unknown")
}

/// Computes a canonical identity key so multiple SANE backends (`airscan`, `escl`, `hpaio`, etc.)
/// for the same physical device group together.
pub fn device_identity_key(dev: &ScannerDevice) -> String {
    if dev.is_video_device
        || dev.name.starts_with("v4l:")
        || dev.name == "test"
        || dev.name.starts_with("test:")
    {
        return format!("exact:{}", dev.name);
    }

    if let Some(ip) = extract_ipv4(&dev.name).or_else(|| extract_ipv4(&dev.device_type)) {
        return format!("ip:{ip}");
    }

    let raw_model = if !dev.model.trim().is_empty() {
        dev.model.as_str()
    } else {
        dev.name.split(':').next_back().unwrap_or(&dev.name)
    };
    let normalized = raw_model
        .to_ascii_lowercase()
        .replace(|c: char| !c.is_ascii_alphanumeric(), " ");
    let tokens: Vec<&str> = normalized
        .split_whitespace()
        .filter(|tok| {
            !matches!(
                *tok,
                "hp" | "hewlett"
                    | "packard"
                    | "canon"
                    | "epson"
                    | "brother"
                    | "fujitsu"
                    | "ricoh"
                    | "xerox"
                    | "lexmark"
                    | "samsung"
                    | "kyocera"
                    | "escl"
                    | "wsd"
                    | "ssl"
                    | "usb"
                    | "network"
            )
        })
        .collect();

    if tokens.is_empty() {
        format!("exact:{}", dev.name)
    } else {
        format!("model:{}", tokens.join(" "))
    }
}

/// Collapses duplicate SANE backend entries pointing at the same physical scanner, keeping the
/// highest-priority driver (`airscan` > `escl` > vendor backend) and enriching placeholder vendor names.
pub fn deduplicate_devices(devices: &[ScannerDevice]) -> Vec<ScannerDevice> {
    let mut groups: std::collections::HashMap<String, Vec<ScannerDevice>> =
        std::collections::HashMap::new();
    for dev in devices {
        groups
            .entry(device_identity_key(dev))
            .or_default()
            .push(dev.clone());
    }

    let mut result = Vec::with_capacity(groups.len());
    for (_, mut group) in groups {
        group.sort_by_key(|d| (backend_priority(&d.name), d.name.clone()));
        let mut winner = group.remove(0);
        if is_placeholder_vendor(&winner.vendor) {
            if let Some(better_vendor) = group
                .iter()
                .map(|d| d.vendor.trim())
                .find(|v| !is_placeholder_vendor(v))
            {
                winner.vendor = better_vendor.to_string();
            }
        }
        result.push(winner);
    }

    result.sort_by_key(|d| (backend_priority(&d.name), d.name.clone()));
    result
}

/// Generates alternate `sane-airscan` slot URIs (e.g. flipping `e0` <-> `e1`) because
/// `sane-airscan` can reassign `e0`/`e1` indices across probes.
pub fn airscan_slot_alternates(device: &str) -> Vec<String> {
    let Some(after_prefix) = device.strip_prefix("airscan:") else {
        return Vec::new();
    };
    let Some((slot, tail)) = after_prefix.split_once(':') else {
        return Vec::new();
    };
    let mut chars = slot.chars();
    let Some(kind) = chars.next().filter(|c| c.is_ascii_alphabetic()) else {
        return Vec::new();
    };
    let idx_str: String = chars.collect();
    let Ok(cur_idx) = idx_str.parse::<u32>() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for cand in [0u32, 1, 2] {
        if cand != cur_idx {
            out.push(format!("airscan:{kind}{cand}:{tail}"));
        }
    }
    out
}

fn is_device_open_invalid_arg(err: &ScannerError) -> bool {
    let ScannerError::ScannerCommandFailed(msg) = err else {
        return false;
    };
    let lower = msg.to_ascii_lowercase();
    lower.contains("open of device") && lower.contains("invalid argument")
}

fn resolve_live_airscan_device(device: &str, timeout: Duration) -> Option<String> {
    let tail = device.strip_prefix("airscan:")?.split_once(':')?.1;
    let devices = list_devices(true, timeout).ok()?;
    devices.into_iter().find_map(|d| {
        let cand_tail = d.name.strip_prefix("airscan:")?.split_once(':')?.1;
        (cand_tail.eq_ignore_ascii_case(tail) && d.name != device).then_some(d.name)
    })
}

fn probe_capabilities_once(
    device: &str,
    source: Option<&str>,
    timeout: Duration,
) -> Result<ScannerCapabilities> {
    let mut args = vec!["-d", device];
    if let Some(src) = source.filter(|s| !s.trim().is_empty()) {
        args.push("--source");
        args.push(src);
    }
    args.push("-A");

    let output = run_scanimage_with_timeout(&args, timeout)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stderr_lower = stderr.to_ascii_lowercase();
    let stdout_lower = stdout.to_ascii_lowercase();

    if !output.status.success()
        || stderr_lower.contains("open of device")
        || !stdout_lower.contains("options specific to device")
    {
        let err = ScannerError::ScannerCommandFailed(if stderr.is_empty() {
            format!("Failed to probe scanner '{device}' ({})", output.status)
        } else {
            stderr
        });
        if source.is_some() && !is_device_open_invalid_arg(&err) {
            return probe_capabilities_once(device, None, timeout);
        }
        return Err(err);
    }
    Ok(parse_capabilities(&stdout))
}

/// Returns the IPv4 address associated with `dev`, if present in its SANE URI or type metadata.
pub fn extract_device_ip(dev: &ScannerDevice) -> Option<String> {
    extract_ipv4(&dev.name).or_else(|| extract_ipv4(&dev.device_type))
}

fn extract_uri_port(name: &str) -> Option<u16> {
    let ip = extract_ipv4(name)?;
    let (_, after_ip) = name.split_once(&ip)?;
    let after_colon = after_ip.strip_prefix(':')?;
    let digits: String = after_colon
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u16>().ok()
}

/// Checks TCP reachability for network scanners (`Some(true)` = reachable, `Some(false)` = offline,
/// `None` = non-IP/local USB scanner).
pub fn is_network_scanner_reachable(
    dev: &ScannerDevice,
    per_port_timeout: Duration,
) -> Option<bool> {
    let ip_str = extract_device_ip(dev)?;
    let ip: std::net::Ipv4Addr = ip_str.parse().ok()?;
    let mut ports: Vec<u16> = Vec::with_capacity(5);
    if let Some(explicit) = extract_uri_port(&dev.name) {
        ports.push(explicit);
    }
    for p in [443u16, 8080, 80, 5357] {
        if !ports.contains(&p) {
            ports.push(p);
        }
    }
    for port in ports {
        let addr = std::net::SocketAddr::from((ip, port));
        if std::net::TcpStream::connect_timeout(&addr, per_port_timeout).is_ok() {
            return Some(true);
        }
    }
    Some(false)
}

/// Queries `libsane` (or `scanimage -d <device> -A` fallback) for capabilities and returns
/// `(resolved_device_name, capabilities)`.
pub fn probe_capabilities_for_source_resolved(
    device: &str,
    source: Option<&str>,
    timeout: Duration,
) -> Result<(String, ScannerCapabilities)> {
    if crate::sane_ffi::is_available() {
        return crate::sane_ffi::probe_capabilities_for_source_resolved(device, source);
    }
    let first_err = match probe_capabilities_once(device, source, timeout) {
        Ok(caps) => return Ok((device.to_string(), caps)),
        Err(err) if is_device_open_invalid_arg(&err) => err,
        Err(err) => return Err(err),
    };

    let mut tried = vec![device.to_string()];
    for alt in airscan_slot_alternates(device) {
        tried.push(alt.clone());
        match probe_capabilities_once(&alt, source, timeout) {
            Ok(caps) => return Ok((alt, caps)),
            Err(err) if is_device_open_invalid_arg(&err) => continue,
            Err(err) => return Err(err),
        }
    }

    if let Some(live) = resolve_live_airscan_device(device, Duration::from_secs(15)) {
        if !tried.contains(&live) {
            let caps = probe_capabilities_once(&live, source, timeout)?;
            return Ok((live, caps));
        }
    }

    Err(first_err)
}

/// Queries `libsane` option descriptors (or `scanimage -d <device> -A` fallback) for sources,
/// modes, DPIs, duplex, and bed bounds, automatically retrying `airscan` slot shifts (`e0`/`e1`).
pub fn probe_capabilities_for_source(
    device: &str,
    source: Option<&str>,
    timeout: Duration,
) -> Result<ScannerCapabilities> {
    probe_capabilities_for_source_resolved(device, source, timeout).map(|(_, caps)| caps)
}

/// Fast startup check against cached SANE devices: verifies network reachability (when IP-based)
/// and directly probes the preferred/primary scanner's live capabilities without a slow full-SANE sweep.
/// Returns `(online_devices, Some((resolved_name, caps)))` when at least one cached scanner responds,
/// or `(Vec::new(), None)` when none are online so the caller can fall back to full `list_devices`.
pub fn check_cached_devices(
    cached: &[ScannerDevice],
    preferred_name: Option<&str>,
    include_video: bool,
    probe_timeout: Duration,
) -> (Vec<ScannerDevice>, Option<(String, ScannerCapabilities)>) {
    let mut ip_cache: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    let mut reachable: Vec<ScannerDevice> = Vec::new();

    for dev in cached {
        if !dev.is_valid() || (!include_video && dev.is_video_device) {
            continue;
        }
        if reachable.iter().any(|existing| existing.name == dev.name) {
            continue;
        }
        let is_online = if let Some(ip) = extract_device_ip(dev) {
            if let Some(&cached_ok) = ip_cache.get(&ip) {
                cached_ok
            } else {
                let ok =
                    is_network_scanner_reachable(dev, Duration::from_millis(180)).unwrap_or(true);
                ip_cache.insert(ip, ok);
                ok
            }
        } else {
            true
        };
        if is_online {
            reachable.push(dev.clone());
        }
    }

    if reachable.is_empty() {
        return (Vec::new(), None);
    }

    let preferred_identity = preferred_name.and_then(|pref| {
        reachable
            .iter()
            .find(|d| d.name == pref)
            .map(device_identity_key)
    });

    let mut candidates = deduplicate_devices(&reachable);
    if let Some(pref) = preferred_name {
        if let Some(pos) = candidates.iter().position(|d| d.name == pref) {
            let item = candidates.remove(pos);
            candidates.insert(0, item);
        } else if let Some(ref pref_id) = preferred_identity {
            if let Some(pos) = candidates
                .iter()
                .position(|d| &device_identity_key(d) == pref_id)
            {
                let item = candidates.remove(pos);
                candidates.insert(0, item);
            }
        }
    }

    for cand in &candidates {
        if let Ok((resolved_name, caps)) =
            probe_capabilities_for_source_resolved(&cand.name, None, probe_timeout)
        {
            if let Some(entry) = reachable.iter_mut().find(|d| d.name == cand.name) {
                entry.name = resolved_name.clone();
            }
            reachable.sort_by_key(|d| (backend_priority(&d.name), d.name.clone()));
            return (reachable, Some((resolved_name, caps)));
        }
    }

    (Vec::new(), None)
}

/// Queries `scanimage -d <device> -A` and parses supported sources, modes, DPIs, duplex, and bed bounds.
pub fn probe_capabilities(device: &str, timeout: Duration) -> Result<ScannerCapabilities> {
    probe_capabilities_for_source(device, None, timeout)
}

fn strip_default_bracket(raw: &str) -> &str {
    if let Some(idx) = raw.rfind('[') {
        raw[..idx].trim()
    } else {
        raw.trim()
    }
}

pub(crate) fn is_adf_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("adf")
        || lower.contains("feeder")
        || lower.contains("automatic document")
        || lower.contains("duplex")
}

pub(crate) fn is_flatbed_name(name: &str) -> bool {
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

/// Parses `--source`, `--mode`, `--resolution`, `-x`, `-y`, and `--duplex` from `scanimage -A` / `--help` output.
pub fn parse_capabilities(help_output: &str) -> ScannerCapabilities {
    let mut sources: Vec<String> = Vec::new();
    let mut modes: Vec<String> = Vec::new();
    let mut resolutions: Vec<u32> = Vec::new();
    let mut max_width_mm: Option<f32> = None;
    let mut max_height_mm: Option<f32> = None;
    let mut has_duplex_option = false;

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
        if let Some(rest) = trimmed
            .strip_prefix("--duplex")
            .filter(|r| r.starts_with(' ') || r.starts_with('['))
        {
            if !rest.contains("[inactive]") {
                has_duplex_option = true;
            }
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("--source ")
            .or_else(|| trimmed.strip_prefix("--source="))
        {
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
        } else if let Some(rest) = trimmed
            .strip_prefix("--mode ")
            .or_else(|| trimmed.strip_prefix("--mode="))
        {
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
        } else if let Some(rest) = trimmed
            .strip_prefix("--resolution ")
            .or_else(|| trimmed.strip_prefix("--resolution="))
        {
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
    let supports_duplex = has_duplex_option
        || sources
            .iter()
            .any(|s| s.to_ascii_lowercase().contains("duplex"));

    ScannerCapabilities {
        sources,
        modes,
        resolutions,
        has_adf,
        adf_source_name,
        flatbed_source_name,
        max_width_mm,
        max_height_mm,
        supports_duplex,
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
                    preview_image: None,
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
    scan_single_with_decoded(config, output_path, timeout, cancel, on_progress).map(|(p, _)| p)
}

/// Scans a single page and also returns the in-memory decoded image when acquired via `libsane`
/// so callers can populate preview caches without re-reading the encoded PNG from disk.
pub fn scan_single_with_decoded<F>(
    config: &ScanJobConfig,
    output_path: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    on_progress: F,
) -> Result<(PathBuf, Option<image::DynamicImage>)>
where
    F: FnMut(ScanProgress) + Send + 'static,
{
    if crate::sane_ffi::is_available() {
        return crate::sane_ffi::scan_single_with_decoded(
            config,
            output_path,
            timeout,
            cancel,
            on_progress,
        );
    }
    ensure_scanimage_exists()?;
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let progress_cb = Arc::new(std::sync::Mutex::new(on_progress));
    let first_err = match scan_single_once(
        config,
        output_path,
        timeout,
        cancel.as_ref(),
        Arc::clone(&progress_cb),
    ) {
        Ok(path) => return Ok((path, None)),
        Err(err) if is_device_open_invalid_arg(&err) => err,
        Err(err) => return Err(err),
    };

    let mut tried = vec![config.device.clone()];
    for alt in airscan_slot_alternates(&config.device) {
        if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
            return Err(ScannerError::Cancelled);
        }
        tried.push(alt.clone());
        let mut retry_cfg = config.clone();
        retry_cfg.device = alt;
        match scan_single_once(
            &retry_cfg,
            output_path,
            timeout,
            cancel.as_ref(),
            Arc::clone(&progress_cb),
        ) {
            Ok(path) => return Ok((path, None)),
            Err(err) if is_device_open_invalid_arg(&err) => continue,
            Err(err) => return Err(err),
        }
    }

    if let Some(live) = resolve_live_airscan_device(&config.device, Duration::from_secs(15)) {
        if !tried.contains(&live) {
            if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
                return Err(ScannerError::Cancelled);
            }
            let mut retry_cfg = config.clone();
            retry_cfg.device = live;
            return scan_single_once(
                &retry_cfg,
                output_path,
                timeout,
                cancel.as_ref(),
                progress_cb,
            )
            .map(|p| (p, None));
        }
    }

    Err(first_err)
}

fn scan_single_once<F>(
    config: &ScanJobConfig,
    output_path: &Path,
    timeout: Duration,
    cancel: Option<&Arc<AtomicBool>>,
    progress_cb: Arc<std::sync::Mutex<F>>,
) -> Result<PathBuf>
where
    F: FnMut(ScanProgress) + Send + 'static,
{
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
    let stderr_handle = child.stderr.take().map(|err| {
        spawn_stderr_progress_reader(err, None, move |prog| {
            if let Ok(mut cb) = progress_cb.lock() {
                cb(prog);
            }
        })
    });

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
    scan_adf_batch_with_decoded(
        config,
        output_dir,
        timeout,
        cancel,
        move |p, _| on_page_scanned(p),
        on_progress,
    )
}

/// Scans pages from an ADF into `output_dir`, also passing each page's decoded `DynamicImage`
/// when acquired via `libsane` so callers can populate preview caches with zero re-decoding.
pub fn scan_adf_batch_with_decoded<FP, FG>(
    config: &ScanJobConfig,
    output_dir: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    mut on_page_scanned: FP,
    on_progress: FG,
) -> Result<Vec<PathBuf>>
where
    FP: FnMut(PathBuf, Option<image::DynamicImage>),
    FG: FnMut(ScanProgress) + Send + 'static,
{
    if crate::sane_ffi::is_available() {
        return crate::sane_ffi::scan_adf_batch_with_decoded(
            config,
            output_dir,
            timeout,
            cancel,
            on_page_scanned,
            on_progress,
        );
    }
    ensure_scanimage_exists()?;
    std::fs::create_dir_all(output_dir)?;

    let mut forward = |p: PathBuf| on_page_scanned(p, None);
    let progress_cb = Arc::new(std::sync::Mutex::new(on_progress));
    let first_err = match scan_adf_batch_once(
        config,
        output_dir,
        timeout,
        cancel.as_ref(),
        &mut forward,
        Arc::clone(&progress_cb),
    ) {
        Ok(pages) => return Ok(pages),
        Err(err) if is_device_open_invalid_arg(&err) => err,
        Err(err) => return Err(err),
    };

    let mut tried = vec![config.device.clone()];
    for alt in airscan_slot_alternates(&config.device) {
        if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
            return Err(ScannerError::Cancelled);
        }
        tried.push(alt.clone());
        let mut retry_cfg = config.clone();
        retry_cfg.device = alt;
        match scan_adf_batch_once(
            &retry_cfg,
            output_dir,
            timeout,
            cancel.as_ref(),
            &mut forward,
            Arc::clone(&progress_cb),
        ) {
            Ok(pages) => return Ok(pages),
            Err(err) if is_device_open_invalid_arg(&err) => continue,
            Err(err) => return Err(err),
        }
    }

    if let Some(live) = resolve_live_airscan_device(&config.device, Duration::from_secs(15)) {
        if !tried.contains(&live) {
            if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
                return Err(ScannerError::Cancelled);
            }
            let mut retry_cfg = config.clone();
            retry_cfg.device = live;
            return scan_adf_batch_once(
                &retry_cfg,
                output_dir,
                timeout,
                cancel.as_ref(),
                &mut forward,
                progress_cb,
            );
        }
    }

    Err(first_err)
}

fn scan_adf_batch_once<FP, FG>(
    config: &ScanJobConfig,
    output_dir: &Path,
    timeout: Duration,
    cancel: Option<&Arc<AtomicBool>>,
    on_page_scanned: &mut FP,
    progress_cb: Arc<std::sync::Mutex<FG>>,
) -> Result<Vec<PathBuf>>
where
    FP: FnMut(PathBuf),
    FG: FnMut(ScanProgress) + Send + 'static,
{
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
    let stderr_handle = child.stderr.take().map(|err| {
        spawn_stderr_progress_reader(err, Some(Arc::clone(&current_page)), move |prog| {
            if let Ok(mut cb) = progress_cb.lock() {
                cb(prog);
            }
        })
    });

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

    #[test]
    fn deduplicates_multi_backend_network_and_model_scanners() {
        let raw = vec![
            ScannerDevice {
                name: "escl:https://10.0.2.247:443".into(),
                vendor: "HP".into(),
                model: "LaserJet Pro MFP 3101-3108 [C2C1A8] SSL".into(),
                device_type: "platen,adf scanner".into(),
                is_video_device: false,
            },
            ScannerDevice {
                name: "hpaio:/net/laserjet_pro_mfp_3101-3108?ip=10.0.2.247&queue=false".into(),
                vendor: "Hewlett-Packard".into(),
                model: "laserjet_pro_mfp_3101-3108".into(),
                device_type: "all-in-one".into(),
                is_video_device: false,
            },
            ScannerDevice {
                name: "airscan:e0:HP LaserJet Pro MFP 3101-3108 [C2C1A8]".into(),
                vendor: "eSCL".into(),
                model: "HP LaserJet Pro MFP 3101-3108 [C2C1A8]".into(),
                device_type: "ip=10.0.2.247".into(),
                is_video_device: false,
            },
            ScannerDevice {
                name: "escl:https://10.0.2.250:443".into(),
                vendor: "Canon".into(),
                model: "MF753Cdw".into(),
                device_type: "platen,adf scanner".into(),
                is_video_device: false,
            },
            ScannerDevice {
                name: "v4l:/dev/video0".into(),
                vendor: "Noname".into(),
                model: "Dell Webcam WB7022".into(),
                device_type: "virtual device".into(),
                is_video_device: true,
            },
            ScannerDevice {
                name: "v4l:/dev/video2".into(),
                vendor: "Noname".into(),
                model: "Dell Webcam WB7022".into(),
                device_type: "virtual device".into(),
                is_video_device: true,
            },
        ];

        let deduped = deduplicate_devices(&raw);
        assert_eq!(deduped.len(), 4);
        assert_eq!(
            deduped[0].name,
            "airscan:e0:HP LaserJet Pro MFP 3101-3108 [C2C1A8]"
        );
        // Placeholder vendor "eSCL" is enriched from the grouped HP/Hewlett-Packard entry.
        assert_eq!(deduped[0].vendor, "HP");
        assert_eq!(deduped[1].name, "escl:https://10.0.2.250:443");
        assert_eq!(deduped[2].name, "v4l:/dev/video0");
        assert_eq!(deduped[3].name, "v4l:/dev/video2");
    }

    #[test]
    fn parses_airscan_all_options_capabilities() {
        let all_opts = "\
All options specific to device `airscan:e0:HP LaserJet Pro MFP 3101-3108 [C2C1A8]':
  Standard:
    --resolution 75|100|150|200|300|400|600|1200dpi [300]
    --mode Color|Gray [Color]
    --source Flatbed|ADF [Flatbed]
  Geometry:
    -l 0..215.9mm [0]
    -t 0..297.011mm [0]
    -x 0..215.9mm [215.9]
    -y 0..297.011mm [297.011]
";
        let caps = parse_capabilities(all_opts);
        assert_eq!(caps.sources, vec!["Flatbed", "ADF"]);
        assert_eq!(caps.modes, vec!["Color", "Gray"]);
        assert_eq!(
            caps.resolutions,
            vec![75, 100, 150, 200, 300, 400, 600, 1200]
        );
        assert!(caps.has_adf);
        assert_eq!(caps.adf_source_name.as_deref(), Some("ADF"));
        assert!((caps.max_width_mm.unwrap() - 215.9).abs() < 0.01);
        assert!((caps.max_height_mm.unwrap() - 297.011).abs() < 0.01);
        assert!(caps.summary().contains("75-1200 DPI"));
        assert!(caps.summary().contains("216x297 mm"));
    }

    #[test]
    fn generates_airscan_slot_alternates() {
        assert_eq!(
            airscan_slot_alternates("airscan:e0:HP LaserJet Pro MFP 3101-3108 [C2C1A8]"),
            vec![
                "airscan:e1:HP LaserJet Pro MFP 3101-3108 [C2C1A8]",
                "airscan:e2:HP LaserJet Pro MFP 3101-3108 [C2C1A8]",
            ]
        );
        assert_eq!(
            airscan_slot_alternates("airscan:e1:HP LaserJet Pro MFP 3101-3108 [C2C1A8]"),
            vec![
                "airscan:e0:HP LaserJet Pro MFP 3101-3108 [C2C1A8]",
                "airscan:e2:HP LaserJet Pro MFP 3101-3108 [C2C1A8]",
            ]
        );
        assert!(airscan_slot_alternates("escl:https://10.0.2.247:443").is_empty());
    }

    #[test]
    fn extracts_ip_and_uri_port_for_reachability() {
        let escl = ScannerDevice {
            name: "escl:https://10.0.2.247:443".into(),
            vendor: "HP".into(),
            model: "MFP".into(),
            device_type: "platen".into(),
            is_video_device: false,
        };
        assert_eq!(extract_device_ip(&escl).as_deref(), Some("10.0.2.247"));
        assert_eq!(extract_uri_port(&escl.name), Some(443));

        let airscan = ScannerDevice {
            name: "airscan:e0:HP MFP".into(),
            vendor: "HP".into(),
            model: "MFP".into(),
            device_type: "ip=10.0.2.247".into(),
            is_video_device: false,
        };
        assert_eq!(extract_device_ip(&airscan).as_deref(), Some("10.0.2.247"));
        assert_eq!(extract_uri_port(&airscan.name), None);

        let usb = ScannerDevice {
            name: "genesys:libusb:001:004".into(),
            vendor: "Canon".into(),
            model: "LiDE".into(),
            device_type: "flatbed scanner".into(),
            is_video_device: false,
        };
        assert_eq!(extract_device_ip(&usb), None);
        assert_eq!(
            is_network_scanner_reachable(&usb, Duration::from_millis(50)),
            None
        );
    }

    #[test]
    fn check_cached_devices_returns_empty_for_empty_or_invalid_cache() {
        let (devs, caps) = check_cached_devices(&[], None, false, Duration::from_secs(1));
        assert!(devs.is_empty());
        assert!(caps.is_none());

        let only_bad = vec![ScannerDevice {
            name: "\u{FFFD}bad".into(),
            vendor: "V".into(),
            model: "M".into(),
            device_type: "T".into(),
            is_video_device: false,
        }];
        let (devs2, caps2) = check_cached_devices(&only_bad, None, true, Duration::from_secs(1));
        assert!(devs2.is_empty());
        assert!(caps2.is_none());
    }
}
