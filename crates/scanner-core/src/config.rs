use crate::error::Result;
use crate::imaging::ColorFilter;
use crate::scanner::{ScannerCapabilities, ScannerDevice};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Reusable one-click scanning profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanPreset {
    pub name: String,
    pub source_hint: Option<String>,
    pub mode: String,
    pub dpi: u32,
    pub auto_deskew: bool,
    pub auto_crop: bool,
    pub remove_blanks: bool,
    pub filter: ColorFilter,
}

impl Default for ScanPreset {
    fn default() -> Self {
        Self {
            name: "Document (300 DPI Color)".to_string(),
            source_hint: None,
            mode: "Color".to_string(),
            dpi: 300,
            auto_deskew: false,
            auto_crop: false,
            remove_blanks: false,
            filter: ColorFilter::Original,
        }
    }
}

/// Built-in scanning presets shown in the toolbar dropdown.
pub fn default_scan_presets() -> Vec<ScanPreset> {
    vec![
        ScanPreset {
            name: "Document (300 DPI Gray)".to_string(),
            source_hint: None,
            mode: "Gray".to_string(),
            dpi: 300,
            auto_deskew: true,
            auto_crop: true,
            remove_blanks: false,
            filter: ColorFilter::Grayscale,
        },
        ScanPreset {
            name: "Color Photo (600 DPI)".to_string(),
            source_hint: Some("Flatbed".to_string()),
            mode: "Color".to_string(),
            dpi: 600,
            auto_deskew: false,
            auto_crop: true,
            remove_blanks: false,
            filter: ColorFilter::Original,
        },
        ScanPreset {
            name: "Receipt / Form (300 DPI B&W)".to_string(),
            source_hint: None,
            mode: "Color".to_string(),
            dpi: 300,
            auto_deskew: true,
            auto_crop: true,
            remove_blanks: false,
            filter: ColorFilter::DocumentBw { threshold: 155 },
        },
        ScanPreset {
            name: "ADF Batch (300 DPI, Drop Blanks)".to_string(),
            source_hint: Some("ADF".to_string()),
            mode: "Color".to_string(),
            dpi: 300,
            auto_deskew: true,
            auto_crop: false,
            remove_blanks: true,
            filter: ColorFilter::Original,
        },
    ]
}

fn default_auto_check_updates() -> bool {
    true
}

fn default_auto_save_scans() -> bool {
    true
}

/// Returns the default folder used when saving scanned images.
pub fn default_images_folder() -> PathBuf {
    dirs::picture_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Pictures")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Returns the default folder used when saving scanned PDF documents.
pub fn default_documents_folder() -> PathBuf {
    dirs::document_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Documents")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Returns `dir.join(filename)` if unused, or appends `-2`, `-3`, ... before the extension to avoid overwriting.
pub fn unique_path_in_dir(dir: &Path, filename: &str) -> PathBuf {
    let direct = dir.join(filename);
    if !direct.exists() {
        return direct;
    }
    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("scan");
    let ext = path.extension().and_then(|e| e.to_str());
    for n in 2..10_000 {
        let candidate_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem}-{n}.{e}"),
            _ => format!("{stem}-{n}"),
        };
        let candidate = dir.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    direct
}

/// Persisted user preferences and last-used scanner state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub cached_devices: Vec<ScannerDevice>,
    pub last_device: Option<ScannerDevice>,
    pub last_capabilities: Option<ScannerCapabilities>,
    pub last_source: Option<String>,
    pub last_mode: Option<String>,
    pub last_dpi: Option<u32>,
    pub include_video_devices: bool,
    pub show_all_backends: bool,
    pub last_export_dir: Option<PathBuf>,
    pub dark_mode: Option<bool>,
    pub presets: Vec<ScanPreset>,
    pub ocr_confidence: Option<f32>,
    pub ocr_det_box_thresh: Option<f32>,
    pub ocr_scale: Option<f32>,
    #[serde(default = "default_auto_check_updates")]
    pub auto_check_updates: bool,
    pub skipped_update_version: Option<String>,
    pub update_package_manager: Option<String>,
    pub watch_folder: Option<PathBuf>,
    pub images_folder: Option<PathBuf>,
    pub documents_folder: Option<PathBuf>,
    #[serde(default = "default_auto_save_scans")]
    pub auto_save_scans: bool,
    pub paperless_url: Option<String>,
    pub paperless_token: Option<String>,
    pub paperless_tags: String,
    pub recent_sessions: Vec<PathBuf>,
    pub saved_signature_path: Option<PathBuf>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            cached_devices: Vec::new(),
            last_device: None,
            last_capabilities: None,
            last_source: None,
            last_mode: None,
            last_dpi: None,
            include_video_devices: false,
            show_all_backends: false,
            last_export_dir: None,
            dark_mode: None,
            presets: Vec::new(),
            ocr_confidence: None,
            ocr_det_box_thresh: None,
            ocr_scale: None,
            auto_check_updates: default_auto_check_updates(),
            skipped_update_version: None,
            update_package_manager: None,
            watch_folder: None,
            images_folder: None,
            documents_folder: None,
            auto_save_scans: default_auto_save_scans(),
            paperless_url: None,
            paperless_token: None,
            paperless_tags: String::new(),
            recent_sessions: Vec::new(),
            saved_signature_path: None,
        }
    }
}

/// Returns the XDG config file path (`~/.config/gnome-scanner/settings.json`).
pub fn settings_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("gnome-scanner/settings.json"))
}

/// Loads settings from `path`, returning defaults when missing or invalid.
pub fn load_settings_from(path: &Path) -> AppSettings {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return AppSettings::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Saves settings as pretty-printed JSON to `path`, creating parent directories.
pub fn save_settings_to(path: &Path, settings: &AppSettings) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let json = serde_json::to_string_pretty(settings)?;
    std::fs::write(path, json)?;
    Ok(())
}

/// Loads settings from the user's XDG config path.
pub fn load_settings() -> AppSettings {
    match settings_path() {
        Some(path) => load_settings_from(&path),
        None => AppSettings::default(),
    }
}

/// Saves settings to the user's XDG config path.
pub fn save_settings(settings: &AppSettings) -> Result<()> {
    let Some(path) = settings_path() else {
        return Ok(());
    };
    save_settings_to(&path, settings)
}

fn utc_date_prefix() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    // Howard Hinnant civil_from_days algorithm (UTC date)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}

/// Returns today's UTC date string (`YYYY-MM-DD`) suitable for stamps and filenames.
pub fn today_date_string() -> String {
    utc_date_prefix()
}

/// Generates a dated, filesystem-safe export filename (e.g. `2026-12-14_invoice.pdf`).
pub fn suggest_export_filename(hint: Option<&str>, ext: &str) -> String {
    let date = utc_date_prefix();
    let slug = hint
        .unwrap_or("scan")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>();
    let collapsed = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let stem = if collapsed.is_empty() {
        "scan".to_string()
    } else {
        collapsed.chars().take(48).collect()
    };
    let clean_ext = ext.trim_start_matches('.');
    format!("{date}_{stem}.{clean_ext}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_save_and_load_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gnome-scanner/settings.json");

        let settings = AppSettings {
            cached_devices: vec![ScannerDevice {
                name: "airscan:e0:HP LaserJet Pro".to_string(),
                vendor: "HP".to_string(),
                model: "LaserJet Pro".to_string(),
                device_type: "network scanner".to_string(),
                is_video_device: false,
            }],
            last_device: Some(ScannerDevice {
                name: "airscan:e0:HP LaserJet Pro".to_string(),
                vendor: "HP".to_string(),
                model: "LaserJet Pro".to_string(),
                device_type: "network scanner".to_string(),
                is_video_device: false,
            }),
            last_capabilities: Some(ScannerCapabilities {
                sources: vec!["Flatbed".into(), "ADF".into()],
                modes: vec!["Color".into(), "Gray".into()],
                resolutions: vec![150, 300, 600],
                has_adf: true,
                adf_source_name: Some("ADF".into()),
                flatbed_source_name: Some("Flatbed".into()),
                ..Default::default()
            }),
            last_source: Some("ADF".into()),
            last_mode: Some("Gray".into()),
            last_dpi: Some(300),
            include_video_devices: false,
            show_all_backends: true,
            last_export_dir: Some(PathBuf::from("/tmp/scans")),
            dark_mode: Some(true),
            presets: default_scan_presets(),
            ocr_confidence: Some(0.35),
            ocr_det_box_thresh: Some(0.4),
            ocr_scale: Some(3.5),
            auto_check_updates: false,
            skipped_update_version: Some("0.0.4".to_string()),
            update_package_manager: Some("apt-get".to_string()),
            watch_folder: Some(PathBuf::from("/tmp/consume")),
            images_folder: Some(PathBuf::from("/tmp/pictures")),
            documents_folder: Some(PathBuf::from("/tmp/documents")),
            auto_save_scans: false,
            paperless_url: Some("https://paperless.local".to_string()),
            paperless_token: Some("tok-123".to_string()),
            paperless_tags: "scanned, inbox".to_string(),
            recent_sessions: vec![PathBuf::from("/tmp/session.gscan")],
            saved_signature_path: Some(PathBuf::from("/tmp/sig.png")),
        };

        save_settings_to(&path, &settings).unwrap();
        let loaded = load_settings_from(&path);
        assert_eq!(loaded, settings);
    }

    #[test]
    fn legacy_settings_default_auto_check_updates_to_true() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.json");
        std::fs::write(&path, r#"{"include_video_devices": true}"#).unwrap();
        let loaded = load_settings_from(&path);
        assert!(loaded.include_video_devices);
        assert!(loaded.auto_check_updates);
        assert_eq!(loaded.skipped_update_version, None);
    }

    #[test]
    fn missing_and_malformed_settings_return_default() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        assert_eq!(load_settings_from(&missing), AppSettings::default());

        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, "{ not valid json").unwrap();
        assert_eq!(load_settings_from(&corrupt), AppSettings::default());
    }

    #[test]
    fn suggests_clean_dated_filenames() {
        let name = suggest_export_filename(Some("Invoice #42 / Acme Corp!"), "pdf");
        assert!(name.ends_with("_invoice-42-acme-corp.pdf"));
        assert_eq!(&name[4..5], "-");
        assert_eq!(&name[7..8], "-");
    }

    #[test]
    fn unique_path_in_dir_avoids_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let first = unique_path_in_dir(dir.path(), "2026-12-18_scan.png");
        assert_eq!(first, dir.path().join("2026-12-18_scan.png"));
        std::fs::write(&first, b"a").unwrap();

        let second = unique_path_in_dir(dir.path(), "2026-12-18_scan.png");
        assert_eq!(second, dir.path().join("2026-12-18_scan-2.png"));
        std::fs::write(&second, b"b").unwrap();

        let third = unique_path_in_dir(dir.path(), "2026-12-18_scan.png");
        assert_eq!(third, dir.path().join("2026-12-18_scan-3.png"));
    }
}
