use crate::theme::{accent_color, apply_adwaita_theme};
use crate::{ui_canvas, ui_dialogs, ui_inspector, ui_sidebar};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use scanner_core::{
    apply_rotation_and_deskew, available_package_managers, check_for_updates, check_worker,
    compose_email_with_attachment, deduplicate_devices, default_scan_presets, detect_auto_crop,
    detect_install_method, device_identity_key, download_and_apply_update_with_installer,
    estimate_skew_angle, export_docx_from_markdown, export_html, export_image, export_json,
    export_markdown, export_pdf, export_plain_text, export_searchable_pdf, export_tables_csv,
    export_tables_xlsx, export_to_watch_folder, generate_thumbnail, has_auto_installer,
    infer_smart_metadata_from_ocr, list_devices, list_printers, load_settings, open_image,
    print_pdf, probe_capabilities_for_source, run_ocr_cancellable, run_setup_ocr_script,
    save_settings, scan_adf_batch_cancellable, scan_single_cancellable, suggest_export_filename,
    upload_to_paperless_ngx, AnnotationKind, AppSettings, ColorFilter, ContentPatch,
    DocumentSession, ImageExportFormat, OcrEngine, OcrRequestOptions, OcrResult, PageAnnotation,
    PageTransforms, PdfExportOptions, PdfPageSize, RenderedPage, Rotation, ScanJobConfig,
    ScanPreset, ScanRegionMm, ScannerCapabilities, ScannerDevice, ScannerError, UpdateCheckResult,
    UpdateInstallOutcome, WorkerStatus, CURRENT_VERSION,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PREVIEW_MAX_DIM: u32 = 1800;
const DRAFT_MAX_DIM: u32 = 900;
const THUMB_PROXY_MAX_DIM: u32 = 220;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InspectorTab {
    Enhance,
    Export,
    Ocr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OcrPreviewTab {
    Markdown,
    PlainText,
    Html,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageExportScope {
    SelectedPage,
    AllPages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnnotationTool {
    None,
    Redact,
    Erase,
    Highlight,
}

impl AnnotationTool {
    pub(crate) fn kind(self) -> Option<AnnotationKind> {
        match self {
            Self::None => None,
            Self::Redact => Some(AnnotationKind::RedactBlack),
            Self::Erase => Some(AnnotationKind::ErasePaper),
            Self::Highlight => Some(AnnotationKind::HighlightYellow),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CropHandle {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Left,
    Right,
    Top,
    Bottom,
    Move,
}

pub(crate) enum WorkerEvent {
    DevicesLoaded(Result<Vec<ScannerDevice>, String>),
    CapabilitiesLoaded {
        device: String,
        auto_discover_on_fail: bool,
        scanimage_missing: bool,
        result: Result<ScannerCapabilities, String>,
    },
    ScanProgress {
        fraction: f32,
        message: String,
    },
    PageScanned {
        path: PathBuf,
        dpi: u32,
        label: Option<String>,
        auto_deskew: bool,
        auto_crop: bool,
        filter: Option<ColorFilter>,
        enter_crop_mode: bool,
    },
    ScanFinished(Result<usize, String>),
    OcrStatusChecked(Result<WorkerStatus, String>),
    OcrProgress {
        current: usize,
        total: usize,
        message: String,
    },
    OcrFinished(Result<OcrResult, String>),
    OcrInstallLog(String),
    OcrInstallFinished(Result<(), String>),
    ExportFinished(Result<String, String>),
    UpdateCheckFinished {
        silent: bool,
        result: Result<UpdateCheckResult, String>,
    },
    UpdateProgress(String),
    UpdateInstallFinished(Result<UpdateInstallOutcome, String>),
}

pub(crate) enum ContentUndoEntry {
    OcrOnly(Option<OcrResult>),
    SessionAndOcr(Option<OcrResult>),
}

struct DemoCaptureState {
    out_dir: PathBuf,
    stage: usize,
    frame_wait: usize,
    screenshot_requested: bool,
}

pub struct ScannerApp {
    pub(crate) session: DocumentSession,
    pub(crate) selected_page: Option<usize>,

    // Theme & layout
    pub(crate) dark_mode: bool,
    pub(crate) show_inspector: bool,
    pub(crate) inspector_tab: InspectorTab,
    pub(crate) ocr_preview_tab: OcrPreviewTab,
    pub(crate) fit_to_view: bool,
    pub(crate) zoom: f32,

    // Interactive canvas tools
    pub(crate) crop_mode: bool,
    pub(crate) active_crop_handle: Option<CropHandle>,
    pub(crate) dewarp_mode: bool,
    pub(crate) active_dewarp_corner: Option<usize>,
    pub(crate) annotation_tool: AnnotationTool,
    pub(crate) drawing_annotation: Option<([f32; 2], [f32; 2])>,
    pub(crate) annotation_counter: u64,
    pub(crate) is_dragging_slider: bool,
    pub(crate) show_ocr_overlay: bool,
    pub(crate) selected_ocr_block: Option<usize>,
    pub(crate) dragging_ocr_block: Option<(usize, egui::Vec2)>,
    pub(crate) show_search_bar: bool,
    pub(crate) search_query: String,
    pub(crate) search_matches: Vec<(usize, usize)>,
    pub(crate) search_match_idx: usize,
    pub(crate) content_undo_stack: Vec<ContentUndoEntry>,
    pub(crate) content_redo_stack: Vec<ContentUndoEntry>,

    // Scanner hardware & preset state
    pub(crate) all_devices: Vec<ScannerDevice>,
    pub(crate) devices: Vec<ScannerDevice>,
    pub(crate) selected_device_idx: Option<usize>,
    pub(crate) preferred_device_name: Option<String>,
    pub(crate) include_video_devices: bool,
    pub(crate) show_all_backends: bool,
    pub(crate) capabilities: ScannerCapabilities,
    pub(crate) selected_source: String,
    pub(crate) selected_mode: String,
    pub(crate) selected_dpi: u32,
    pub(crate) adf_max_pages: u32,
    pub(crate) presets: Vec<ScanPreset>,
    pub(crate) active_preset_idx: Option<usize>,

    // Post-scan preset automation flags
    pending_auto_deskew: bool,
    pending_auto_crop: bool,
    pending_remove_blanks: bool,
    pending_filter: Option<ColorFilter>,

    // Duplex merge helper
    pub(crate) duplex_front_count: Option<usize>,
    pub(crate) duplex_reverse_backs: bool,

    // Export state
    pub(crate) pdf_title: String,
    pub(crate) pdf_author: String,
    pub(crate) pdf_subject: String,
    pub(crate) pdf_keywords: String,
    pub(crate) pdf_user_password: String,
    pub(crate) pdf_owner_password: String,
    pub(crate) pdf_quality: u8,
    pub(crate) pdf_page_size: PdfPageSize,
    pub(crate) pdf_max_dpi: Option<u32>,
    pub(crate) image_format: ImageExportFormat,
    pub(crate) image_quality: u8,
    pub(crate) image_scope: ImageExportScope,
    pub(crate) last_export_dir: Option<PathBuf>,

    // Workflow dialogs & external integrations
    pub(crate) show_presets_dialog: bool,
    pub(crate) editing_preset_idx: Option<usize>,
    pub(crate) show_print_dialog: bool,
    pub(crate) available_printers: Vec<String>,
    pub(crate) selected_printer: Option<String>,
    pub(crate) print_copies: u32,
    pub(crate) show_batch_split_dialog: bool,
    pub(crate) split_by_blanks: bool,
    pub(crate) split_every_n: usize,
    pub(crate) split_searchable: bool,
    pub(crate) watch_folder: Option<PathBuf>,
    pub(crate) paperless_url: String,
    pub(crate) paperless_token: String,
    pub(crate) paperless_tags: String,

    // Docling OCR state
    pub(crate) worker_status: Option<WorkerStatus>,
    pub(crate) ocr_engine: OcrEngine,
    pub(crate) ocr_languages_input: String,
    pub(crate) ocr_force_full_page: bool,
    pub(crate) ocr_confidence: f32,
    pub(crate) ocr_det_box_thresh: f32,
    pub(crate) ocr_scale: f32,
    pub(crate) ocr_result: Option<OcrResult>,
    pub(crate) ocr_json_pretty: String,
    pub(crate) is_installing_ocr: bool,
    pub(crate) ocr_install_log: Vec<String>,

    // Async background tasks & cancellation
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
    pub(crate) cancel_flag: Option<Arc<AtomicBool>>,
    pub(crate) is_discovering: bool,
    pub(crate) discovery_started_at: Option<Instant>,
    pub(crate) is_probing_capabilities: bool,
    pub(crate) probing_started_at: Option<Instant>,
    pub(crate) is_scanning: bool,
    pub(crate) scan_started_at: Option<Instant>,
    pub(crate) scan_progress: Option<f32>,
    pub(crate) is_running_ocr: bool,
    pub(crate) is_exporting: bool,
    pub(crate) status_message: String,
    pub(crate) progress_fraction: Option<f32>,
    pub(crate) error_banner: Option<String>,

    // GitHub Releases self-update state
    pub(crate) auto_check_updates: bool,
    pub(crate) skipped_update_version: Option<String>,
    pub(crate) update_package_manager: String,
    pub(crate) is_checking_updates: bool,
    pub(crate) is_updating: bool,
    pub(crate) update_check: Option<UpdateCheckResult>,
    pub(crate) update_outcome: Option<UpdateInstallOutcome>,
    pub(crate) update_banner_dismissed: bool,
    pub(crate) show_update_dialog: bool,

    // Texture & decoded proxy cache
    pub(crate) app_icon_tex: Option<TextureHandle>,
    preview_source_cache: Option<(String, DynamicImage, DynamicImage)>,
    thumb_source_cache: HashMap<String, DynamicImage>,
    preview_cache: Option<(String, PageTransforms, bool, TextureHandle, [u32; 2])>,
    uncropped_cache: Option<(String, PageTransforms, bool, TextureHandle, [u32; 2])>,
    thumb_cache: HashMap<String, (PageTransforms, TextureHandle)>,
    demo_capture_state: Option<DemoCaptureState>,
}

impl ScannerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings = load_settings();
        let dark_mode = settings.dark_mode.unwrap_or(true);
        apply_adwaita_theme(&cc.egui_ctx, dark_mode);

        let (tx, rx) = mpsc::channel();
        if let Some(legacy_dir) = dirs::data_local_dir().map(|d| d.join("gnome-scanner/session")) {
            let _ = std::fs::remove_dir_all(&legacy_dir);
        }
        let session = DocumentSession::new().expect("Failed to create temp document session");
        let selected_page = None;

        let (devices, selected_device_idx, preferred_device_name, caps, startup_status) =
            if let Some(saved_dev) = settings.last_device.clone().filter(ScannerDevice::is_valid) {
                let name = saved_dev.name.clone();
                let saved_caps = settings.last_capabilities.clone().unwrap_or_default();
                (
                    vec![saved_dev],
                    Some(0),
                    Some(name),
                    saved_caps,
                    "Searching for scanners...".to_string(),
                )
            } else {
                (
                    Vec::new(),
                    None,
                    None,
                    ScannerCapabilities::default(),
                    "Searching for scanners...".to_string(),
                )
            };

        let selected_source = settings
            .last_source
            .filter(|s| caps.sources.contains(s))
            .or_else(|| caps.flatbed_source_name.clone())
            .or_else(|| caps.sources.first().cloned())
            .unwrap_or_else(|| "Flatbed".to_string());
        let selected_mode = settings
            .last_mode
            .filter(|m| caps.modes.contains(m))
            .or_else(|| caps.modes.first().cloned())
            .unwrap_or_else(|| "Color".to_string());
        let selected_dpi = settings
            .last_dpi
            .filter(|d| caps.resolutions.contains(d))
            .unwrap_or_else(|| {
                if caps.resolutions.contains(&300) {
                    300
                } else {
                    *caps.resolutions.first().unwrap_or(&300)
                }
            });

        let presets = if settings.presets.is_empty() {
            default_scan_presets()
        } else {
            settings.presets
        };

        let app_icon_tex = image::load_from_memory(crate::APP_ICON_PNG)
            .ok()
            .map(|img| {
                cc.egui_ctx.load_texture(
                    "app_icon",
                    dynamic_to_color_image(&img),
                    TextureOptions::LINEAR,
                )
            });

        let mut app = Self {
            session,
            selected_page,
            dark_mode,
            show_inspector: true,
            inspector_tab: InspectorTab::Enhance,
            ocr_preview_tab: OcrPreviewTab::Markdown,
            fit_to_view: true,
            zoom: 1.0,
            crop_mode: false,
            active_crop_handle: None,
            dewarp_mode: false,
            active_dewarp_corner: None,
            annotation_tool: AnnotationTool::None,
            drawing_annotation: None,
            annotation_counter: 0,
            is_dragging_slider: false,
            show_ocr_overlay: false,
            selected_ocr_block: None,
            dragging_ocr_block: None,
            show_search_bar: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_match_idx: 0,
            content_undo_stack: Vec::new(),
            content_redo_stack: Vec::new(),
            all_devices: devices.clone(),
            devices,
            selected_device_idx,
            preferred_device_name,
            include_video_devices: settings.include_video_devices,
            show_all_backends: settings.show_all_backends,
            selected_source,
            selected_mode,
            selected_dpi,
            adf_max_pages: 0,
            capabilities: caps,
            presets,
            active_preset_idx: None,
            pending_auto_deskew: false,
            pending_auto_crop: false,
            pending_remove_blanks: false,
            pending_filter: None,
            duplex_front_count: None,
            duplex_reverse_backs: true,
            pdf_title: "Scanned Document".to_string(),
            pdf_author: String::new(),
            pdf_subject: String::new(),
            pdf_keywords: String::new(),
            pdf_user_password: String::new(),
            pdf_owner_password: String::new(),
            pdf_quality: 85,
            pdf_page_size: PdfPageSize::Original,
            pdf_max_dpi: None,
            image_format: ImageExportFormat::Png,
            image_quality: 90,
            image_scope: ImageExportScope::AllPages,
            last_export_dir: settings.last_export_dir,
            show_presets_dialog: false,
            editing_preset_idx: Some(0),
            show_print_dialog: false,
            available_printers: Vec::new(),
            selected_printer: None,
            print_copies: 1,
            show_batch_split_dialog: false,
            split_by_blanks: true,
            split_every_n: 2,
            split_searchable: true,
            watch_folder: settings.watch_folder,
            paperless_url: settings.paperless_url.unwrap_or_default(),
            paperless_token: settings.paperless_token.unwrap_or_default(),
            paperless_tags: settings.paperless_tags,
            worker_status: None,
            ocr_engine: OcrEngine::Auto,
            ocr_languages_input: "en".to_string(),
            ocr_force_full_page: true,
            ocr_confidence: settings.ocr_confidence.unwrap_or(0.5).clamp(0.05, 0.95),
            ocr_det_box_thresh: settings.ocr_det_box_thresh.unwrap_or(0.5).clamp(0.10, 0.90),
            ocr_scale: settings.ocr_scale.unwrap_or(3.0).clamp(1.5, 5.0),
            ocr_result: None,
            ocr_json_pretty: String::new(),
            is_installing_ocr: false,
            ocr_install_log: Vec::new(),
            tx,
            rx,
            cancel_flag: None,
            is_discovering: false,
            discovery_started_at: None,
            is_probing_capabilities: false,
            probing_started_at: None,
            is_scanning: false,
            scan_started_at: None,
            scan_progress: None,
            is_running_ocr: false,
            is_exporting: false,
            status_message: startup_status,
            progress_fraction: None,
            error_banner: None,
            auto_check_updates: settings.auto_check_updates,
            skipped_update_version: settings.skipped_update_version,
            update_package_manager: settings
                .update_package_manager
                .unwrap_or_else(|| "auto".to_string()),
            is_checking_updates: false,
            is_updating: false,
            update_check: None,
            update_outcome: None,
            update_banner_dismissed: false,
            show_update_dialog: false,
            app_icon_tex,
            preview_source_cache: None,
            thumb_source_cache: HashMap::new(),
            preview_cache: None,
            uncropped_cache: None,
            thumb_cache: HashMap::new(),
            demo_capture_state: None,
        };

        if let (Some(demo_dir), Some(out_dir)) = (
            std::env::var_os("GNOME_SCANNER_DEMO_DIR"),
            std::env::var_os("GNOME_SCANNER_SCREENSHOT_OUT"),
        ) {
            let demo_dir = PathBuf::from(demo_dir);
            let out_dir = PathBuf::from(out_dir);
            let _ = std::fs::create_dir_all(&out_dir);
            let _ = app.session.add_page_from_file(
                demo_dir.join("sample_page_1.png"),
                150,
                Some("Sample Page 1 (Flatbed)".to_string()),
            );
            let _ = app.session.add_page_from_file(
                demo_dir.join("sample_page_2.png"),
                150,
                Some("Sample Page 2 (Flatbed)".to_string()),
            );
            app.selected_page = Some(0);
            app.pdf_title = "Quarterly Greenhouse Sensor Report".to_string();
            app.devices = vec![ScannerDevice {
                name: "escl:sample-mfp-01".to_string(),
                vendor: "Northstar".to_string(),
                model: "Office MFP-4200".to_string(),
                device_type: "flatbed/ADF scanner".to_string(),
                is_video_device: false,
            }];
            app.selected_device_idx = Some(0);
            app.capabilities = ScannerCapabilities {
                sources: vec![
                    "Flatbed".to_string(),
                    "Automatic Document Feeder".to_string(),
                ],
                modes: vec![
                    "Color".to_string(),
                    "Gray".to_string(),
                    "Lineart".to_string(),
                ],
                resolutions: vec![150, 300, 600],
                has_adf: true,
                adf_source_name: Some("Automatic Document Feeder".to_string()),
                flatbed_source_name: Some("Flatbed".to_string()),
                max_width_mm: Some(215.9),
                max_height_mm: Some(297.0),
                supports_duplex: false,
            };
            app.selected_source = "Flatbed".to_string();
            app.selected_mode = "Color".to_string();
            app.selected_dpi = 300;
            app.worker_status = Some(WorkerStatus {
                available: true,
                docling_installed: true,
                python_version: "3.13.9".to_string(),
                docling_version: Some("2.159.0".to_string()),
                executable: "/home/demo/.local/share/gnome-scanner/venv/bin/python3".to_string(),
                message: "Docling OCR ready".to_string(),
            });
            if let Ok(raw) = std::fs::read_to_string(demo_dir.join("sample_ocr.json")) {
                if let Ok(mut ocr) = serde_json::from_str::<OcrResult>(&raw) {
                    ocr.ensure_block_ids();
                    app.ocr_json_pretty =
                        serde_json::to_string_pretty(&ocr.docling_json).unwrap_or_default();
                    app.ocr_result = Some(ocr);
                }
            }
            app.dark_mode = true;
            apply_adwaita_theme(&cc.egui_ctx, true);
            app.inspector_tab = InspectorTab::Enhance;
            app.show_ocr_overlay = false;
            app.crop_mode = false;
            app.status_message = "Ready — 2 sample pages loaded (300 DPI)".to_string();
            app.demo_capture_state = Some(DemoCaptureState {
                out_dir,
                stage: 0,
                frame_wait: 12,
                screenshot_requested: false,
            });
            return app;
        }

        app.refresh_devices(&cc.egui_ctx);
        app.refresh_worker_status(&cc.egui_ctx);
        if app.auto_check_updates {
            app.check_for_updates_async(&cc.egui_ctx, true);
        }
        app
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.is_scanning
            || self.is_running_ocr
            || self.is_exporting
            || self.is_installing_ocr
            || self.is_updating
    }

    pub(crate) fn current_device_name(&self) -> Option<&str> {
        self.selected_device_idx
            .and_then(|i| self.devices.get(i))
            .map(|d| d.name.as_str())
    }

    pub(crate) fn is_adf_selected(&self) -> bool {
        let lower = self.selected_source.to_lowercase();
        lower.contains("adf")
            || lower.contains("feeder")
            || lower.contains("automatic document")
            || lower.contains("duplex")
    }

    pub(crate) fn save_current_settings(&self) {
        let last_device = self
            .selected_device_idx
            .and_then(|i| self.devices.get(i))
            .cloned();
        let settings = AppSettings {
            last_device,
            last_capabilities: Some(self.capabilities.clone()),
            last_source: Some(self.selected_source.clone()),
            last_mode: Some(self.selected_mode.clone()),
            last_dpi: Some(self.selected_dpi),
            include_video_devices: self.include_video_devices,
            show_all_backends: self.show_all_backends,
            last_export_dir: self.last_export_dir.clone(),
            dark_mode: Some(self.dark_mode),
            presets: self.presets.clone(),
            ocr_confidence: Some(self.ocr_confidence),
            ocr_det_box_thresh: Some(self.ocr_det_box_thresh),
            ocr_scale: Some(self.ocr_scale),
            auto_check_updates: self.auto_check_updates,
            skipped_update_version: self.skipped_update_version.clone(),
            update_package_manager: Some(self.update_package_manager.clone())
                .filter(|s| s != "auto"),
            watch_folder: self.watch_folder.clone(),
            paperless_url: if self.paperless_url.trim().is_empty() {
                None
            } else {
                Some(self.paperless_url.trim().to_string())
            },
            paperless_token: if self.paperless_token.trim().is_empty() {
                None
            } else {
                Some(self.paperless_token.trim().to_string())
            },
            paperless_tags: self.paperless_tags.clone(),
        };
        let _ = save_settings(&settings);
    }

    pub(crate) fn check_for_updates_async(&mut self, ctx: &egui::Context, silent: bool) {
        if self.is_checking_updates || self.is_updating {
            return;
        }
        self.is_checking_updates = true;
        if !silent {
            self.error_banner = None;
            self.status_message = "Checking GitHub Releases for updates...".to_string();
        }
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = check_for_updates(CURRENT_VERSION).map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::UpdateCheckFinished { silent, result });
            ctx.request_repaint();
        });
    }

    pub(crate) fn start_install_update(&mut self, ctx: &egui::Context) {
        if self.is_updating {
            return;
        }
        let Some(check) = self.update_check.clone() else {
            return;
        };
        self.is_updating = true;
        self.error_banner = None;
        self.update_outcome = None;
        self.status_message = format!("Downloading update v{}...", check.latest.version);

        let preferred_mgr = self.update_package_manager.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = download_and_apply_update_with_installer(
                &check,
                Some(preferred_mgr.as_str()),
                |msg| {
                    let _ = tx.send(WorkerEvent::UpdateProgress(msg.to_string()));
                    ctx.request_repaint();
                },
            )
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::UpdateInstallFinished(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn has_visible_update(&self) -> bool {
        if self.update_banner_dismissed || self.update_outcome.is_some() {
            return false;
        }
        let Some(ref check) = self.update_check else {
            return false;
        };
        check.update_available
            && self.skipped_update_version.as_deref() != Some(check.latest.version.as_str())
    }

    pub(crate) fn restart_application(&mut self, ctx: &egui::Context) {
        let Some(exe) = self
            .update_outcome
            .as_ref()
            .and_then(|o| o.restart_executable.clone())
        else {
            return;
        };
        match std::process::Command::new(&exe).spawn() {
            Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(err) => {
                self.error_banner = Some(format!(
                    "Updated binary saved, but failed to relaunch '{}': {err}",
                    exe.display()
                ));
            }
        }
    }

    fn open_url_in_browser(url: &str) {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }

    pub(crate) fn apply_preset(&mut self, idx: usize) {
        let Some(preset) = self.presets.get(idx).cloned() else {
            return;
        };
        self.active_preset_idx = Some(idx);

        if let Some(ref hint) = preset.source_hint {
            let hint_lower = hint.to_lowercase();
            if let Some(matched) = self
                .capabilities
                .sources
                .iter()
                .find(|s| s.to_lowercase().contains(&hint_lower))
            {
                self.selected_source = matched.clone();
            }
        }
        if let Some(matched_mode) = self
            .capabilities
            .modes
            .iter()
            .find(|m| m.eq_ignore_ascii_case(&preset.mode))
        {
            self.selected_mode = matched_mode.clone();
        }
        if self.capabilities.resolutions.contains(&preset.dpi) {
            self.selected_dpi = preset.dpi;
        } else if let Some(&closest) = self
            .capabilities
            .resolutions
            .iter()
            .min_by_key(|&&r| r.abs_diff(preset.dpi))
        {
            self.selected_dpi = closest;
        }

        self.pending_auto_deskew = preset.auto_deskew;
        self.pending_auto_crop = preset.auto_crop;
        self.pending_remove_blanks = preset.remove_blanks;
        self.pending_filter = if preset.filter == ColorFilter::Original {
            None
        } else {
            Some(preset.filter)
        };
        self.status_message = format!("Applied preset: {}", preset.name);
        self.save_current_settings();
    }

    pub(crate) fn cancel_active_operation(&mut self) {
        if let Some(ref flag) = self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
            self.status_message = "Cancelling...".to_string();
        }
    }

    pub(crate) fn refresh_devices(&mut self, ctx: &egui::Context) {
        if self.is_discovering {
            return;
        }
        self.is_discovering = true;
        self.discovery_started_at = Some(Instant::now());
        if !self.is_busy() {
            self.status_message = "Searching for scanners...".to_string();
        }
        let include_video = self.include_video_devices;
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let res =
                list_devices(include_video, Duration::from_secs(30)).map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::DevicesLoaded(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn apply_device_list(&mut self, ctx: &egui::Context, probe_selected: bool) {
        let prev_identity = self
            .selected_device_idx
            .and_then(|i| self.devices.get(i))
            .map(device_identity_key);

        self.devices = if self.show_all_backends {
            self.all_devices.clone()
        } else {
            deduplicate_devices(&self.all_devices)
        };

        if self.devices.is_empty() {
            self.selected_device_idx = None;
            if !self.is_busy() {
                self.status_message =
                    "No scanners found. Connect a scanner or import files.".to_string();
            }
            return;
        }

        let matched_idx = self
            .preferred_device_name
            .as_deref()
            .and_then(|pref| self.devices.iter().position(|d| d.name == pref))
            .or_else(|| {
                prev_identity.as_ref().and_then(|id| {
                    self.devices
                        .iter()
                        .position(|d| &device_identity_key(d) == id)
                })
            });
        let idx = matched_idx.unwrap_or(0);
        self.selected_device_idx = Some(idx);
        self.preferred_device_name = Some(self.devices[idx].name.clone());
        if !self.is_busy() {
            self.status_message = format!("Found {} scanner(s)", self.devices.len());
        }
        self.save_current_settings();
        if probe_selected {
            self.probe_selected_device(ctx, false);
        }
    }

    pub(crate) fn probe_selected_device(
        &mut self,
        ctx: &egui::Context,
        auto_discover_on_fail: bool,
    ) {
        self.probe_selected_device_for_source(ctx, None, auto_discover_on_fail);
    }

    pub(crate) fn probe_selected_device_for_source(
        &mut self,
        ctx: &egui::Context,
        source: Option<String>,
        auto_discover_on_fail: bool,
    ) {
        let Some(device) = self.current_device_name().map(str::to_string) else {
            return;
        };
        self.is_probing_capabilities = true;
        self.probing_started_at = Some(Instant::now());
        if !auto_discover_on_fail && !self.is_busy() {
            self.status_message = format!("Querying capabilities for {device}...");
        }
        let timeout = if auto_discover_on_fail {
            Duration::from_secs(12)
        } else {
            Duration::from_secs(20)
        };
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut scanimage_missing = false;
            let res =
                probe_capabilities_for_source(&device, source.as_deref(), timeout).map_err(|e| {
                    scanimage_missing = matches!(e, ScannerError::ScanImageMissing);
                    e.to_string()
                });
            let _ = tx.send(WorkerEvent::CapabilitiesLoaded {
                device,
                auto_discover_on_fail,
                scanimage_missing,
                result: res,
            });
            ctx.request_repaint();
        });
    }

    pub(crate) fn refresh_worker_status(&mut self, ctx: &egui::Context) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = check_worker().map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::OcrStatusChecked(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn start_install_ocr(&mut self, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        self.is_installing_ocr = true;
        self.ocr_install_log.clear();
        self.error_banner = None;
        self.status_message = "Installing Docling OCR Python environment...".to_string();

        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let tx_log = tx.clone();
            let ctx_log = ctx.clone();
            let res = run_setup_ocr_script(move |line| {
                let _ = tx_log.send(WorkerEvent::OcrInstallLog(line));
                ctx_log.request_repaint();
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::OcrInstallFinished(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn start_scan(&mut self, ctx: &egui::Context) {
        let batch_adf = self.is_adf_selected();
        let dpi = self.selected_dpi;
        self.start_scan_internal(ctx, batch_adf, dpi, None, false);
    }

    pub(crate) fn start_preview_scan(&mut self, ctx: &egui::Context) {
        let dpi = if self.capabilities.resolutions.contains(&75) {
            75
        } else {
            self.capabilities
                .resolutions
                .iter()
                .copied()
                .min()
                .unwrap_or(150)
        };
        self.start_scan_internal(ctx, false, dpi, None, true);
    }

    pub(crate) fn start_region_scan(&mut self, ctx: &egui::Context, page_idx: usize) {
        let Some(crop) = self
            .session
            .pages()
            .get(page_idx)
            .map(|p| p.transforms.crop.clamped())
        else {
            return;
        };
        let (bed_w, bed_h) = self.capabilities.bed_size_mm();
        let region = ScanRegionMm {
            left_mm: crop.left * bed_w,
            top_mm: crop.top * bed_h,
            width_mm: (1.0 - crop.left - crop.right).max(0.05) * bed_w,
            height_mm: (1.0 - crop.top - crop.bottom).max(0.05) * bed_h,
        };
        self.crop_mode = false;
        let dpi = self.selected_dpi;
        self.start_scan_internal(ctx, false, dpi, Some(region), false);
    }

    fn start_scan_internal(
        &mut self,
        ctx: &egui::Context,
        batch_adf: bool,
        dpi: u32,
        region: Option<ScanRegionMm>,
        enter_crop_mode: bool,
    ) {
        let Some(device) = self.current_device_name().map(str::to_string) else {
            self.error_banner =
                Some("No scanner selected. Click Refresh or import an image/PDF.".into());
            return;
        };

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.is_scanning = true;
        self.scan_started_at = Some(Instant::now());
        self.scan_progress = None;
        self.error_banner = None;
        self.progress_fraction = None;

        let auto_deskew = if enter_crop_mode {
            false
        } else {
            self.pending_auto_deskew
        };
        let auto_crop = if enter_crop_mode {
            false
        } else {
            self.pending_auto_crop
        };
        let filter = if enter_crop_mode {
            None
        } else {
            self.pending_filter
        };
        let mut source = if enter_crop_mode {
            self.capabilities
                .flatbed_source_name
                .clone()
                .unwrap_or_else(|| self.selected_source.clone())
        } else {
            self.selected_source.clone()
        };
        if !self.capabilities.sources.is_empty() && !self.capabilities.sources.contains(&source) {
            source = self.capabilities.sources[0].clone();
        }

        let mut mode = self.selected_mode.clone();
        if !self.capabilities.modes.is_empty() && !self.capabilities.modes.contains(&mode) {
            mode = self.capabilities.modes[0].clone();
        }

        let mut effective_dpi = dpi;
        if !self.capabilities.resolutions.is_empty()
            && !self.capabilities.resolutions.contains(&effective_dpi)
        {
            if let Some(&nearest) = self
                .capabilities
                .resolutions
                .iter()
                .min_by_key(|&&r| r.abs_diff(effective_dpi))
            {
                effective_dpi = nearest;
            }
        }

        let config = ScanJobConfig {
            device,
            source: Some(source),
            mode: Some(mode),
            dpi: effective_dpi,
            batch_adf,
            max_pages: if batch_adf && self.adf_max_pages > 0 {
                Some(self.adf_max_pages)
            } else {
                None
            },
            region,
        };

        let tx = self.tx.clone();
        let ctx = ctx.clone();

        if batch_adf {
            let Ok(batch_dir) = self.session.allocate_batch_dir() else {
                self.is_scanning = false;
                self.scan_started_at = None;
                self.cancel_flag = None;
                self.error_banner = Some("Failed to allocate ADF scan directory".into());
                return;
            };
            self.status_message = "Connecting to ADF scanner & warming up...".to_string();
            std::thread::spawn(move || {
                let mut count = 0usize;
                let tx_page = tx.clone();
                let ctx_page = ctx.clone();
                let tx_prog = tx.clone();
                let ctx_prog = ctx.clone();
                let res = scan_adf_batch_cancellable(
                    &config,
                    &batch_dir,
                    Duration::from_secs(180),
                    Some(cancel),
                    move |path| {
                        count += 1;
                        let _ = tx_page.send(WorkerEvent::PageScanned {
                            path,
                            dpi: effective_dpi,
                            label: Some(format!("ADF Page {count}")),
                            auto_deskew,
                            auto_crop,
                            filter,
                            enter_crop_mode: false,
                        });
                        ctx_page.request_repaint();
                    },
                    move |prog| {
                        let _ = tx_prog.send(WorkerEvent::ScanProgress {
                            fraction: prog.fraction,
                            message: prog.message,
                        });
                        ctx_prog.request_repaint();
                    },
                );
                let final_res = res.map(|pages| pages.len()).map_err(|e| match e {
                    ScannerError::Cancelled => "Cancelled".to_string(),
                    other => other.to_string(),
                });
                let _ = tx.send(WorkerEvent::ScanFinished(final_res));
                ctx.request_repaint();
            });
        } else {
            let dest = self.session.allocate_scan_path("png");
            self.status_message = if enter_crop_mode {
                format!("Acquiring {effective_dpi} DPI preview...")
            } else if region.is_some() {
                format!("Scanning selected region ({effective_dpi} DPI)...")
            } else if effective_dpi >= 600 {
                format!(
                    "Scanning at {effective_dpi} DPI (high resolution — may take 1–4 minutes)..."
                )
            } else {
                format!("Connecting to scanner & warming up ({effective_dpi} DPI)...")
            };
            let label = if enter_crop_mode {
                Some(format!("Preview ({effective_dpi} DPI)"))
            } else if region.is_some() {
                Some(format!("Region Scan ({effective_dpi} DPI)"))
            } else {
                None
            };
            let scan_timeout = if effective_dpi >= 1200 {
                Duration::from_secs(420)
            } else if effective_dpi >= 600 {
                Duration::from_secs(180)
            } else {
                Duration::from_secs(90)
            };
            std::thread::spawn(move || {
                let tx_prog = tx.clone();
                let ctx_prog = ctx.clone();
                let res = scan_single_cancellable(
                    &config,
                    &dest,
                    scan_timeout,
                    Some(cancel),
                    move |prog| {
                        let _ = tx_prog.send(WorkerEvent::ScanProgress {
                            fraction: prog.fraction,
                            message: prog.message,
                        });
                        ctx_prog.request_repaint();
                    },
                );
                match res {
                    Ok(path) => {
                        let _ = tx.send(WorkerEvent::PageScanned {
                            path,
                            dpi: effective_dpi,
                            label,
                            auto_deskew,
                            auto_crop,
                            filter,
                            enter_crop_mode,
                        });
                        let _ = tx.send(WorkerEvent::ScanFinished(Ok(1)));
                    }
                    Err(ScannerError::Cancelled) => {
                        let _ = tx.send(WorkerEvent::ScanFinished(Err("Cancelled".to_string())));
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::ScanFinished(Err(e.to_string())));
                    }
                }
                ctx.request_repaint();
            });
        }
    }

    pub(crate) fn import_files_dialog(&mut self) {
        let files = rfd::FileDialog::new()
            .set_title("Import Images or PDFs")
            .add_filter(
                "Images & PDFs",
                &[
                    "png", "jpg", "jpeg", "tif", "tiff", "webp", "bmp", "pnm", "pdf",
                ],
            )
            .add_filter("PDF Documents", &["pdf"])
            .add_filter(
                "Images",
                &["png", "jpg", "jpeg", "tif", "tiff", "webp", "bmp", "pnm"],
            )
            .pick_files();

        if let Some(paths) = files {
            self.import_paths(&paths);
        }
    }

    pub(crate) fn import_paths(&mut self, paths: &[PathBuf]) {
        let mut image_paths = Vec::new();
        let mut pdf_paths = Vec::new();
        for p in paths {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "pdf" {
                pdf_paths.push(p.clone());
            } else if matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "tif" | "tiff" | "webp" | "bmp" | "pnm"
            ) {
                image_paths.push(p.clone());
            }
        }

        let mut total_added = 0usize;
        let mut first_added = None;

        if !image_paths.is_empty() {
            match self.session.import_files(&image_paths, self.selected_dpi) {
                Ok(added) => {
                    if first_added.is_none() {
                        first_added = added.first().copied();
                    }
                    total_added += added.len();
                }
                Err(e) => {
                    self.error_banner = Some(format!("Failed to import images: {e}"));
                    return;
                }
            }
        }

        for pdf in pdf_paths {
            match self.session.import_pdf(&pdf, self.selected_dpi.min(300)) {
                Ok(added) => {
                    if first_added.is_none() {
                        first_added = added.first().copied();
                    }
                    total_added += added.len();
                }
                Err(e) => {
                    self.error_banner =
                        Some(format!("Failed to import PDF '{}': {e}", pdf.display()));
                    return;
                }
            }
        }

        if let Some(idx) = first_added {
            self.selected_page = Some(idx);
        }
        if total_added > 0 {
            self.invalidate_ocr();
            self.status_message = format!("Imported {total_added} page(s)");
            self.error_banner = None;
        }
    }

    pub(crate) fn auto_deskew_page(&mut self, page_idx: usize) {
        let Some(page) = self.session.pages().get(page_idx).cloned() else {
            return;
        };
        let angle = {
            let Some((preview_proxy, _draft_proxy)) =
                self.ensure_preview_sources(&page.id, &page.source_path)
            else {
                return;
            };
            // Estimate angle on 90-deg rotated image without existing deskew.
            let mut base_t = page.transforms.clone();
            base_t.deskew_degrees = 0.0;
            let base_img = apply_rotation_and_deskew(preview_proxy, &base_t);
            estimate_skew_angle(&base_img)
        };
        self.session.record_undo_point();
        if let Some(p) = self.session.pages_mut().get_mut(page_idx) {
            p.transforms.deskew_degrees = angle;
        }
        let _ = self.session.save_manifest();
        self.invalidate_ocr();
        self.status_message = if angle.abs() < 0.05 {
            "Page already straight (0.0°)".to_string()
        } else {
            format!("Auto-deskewed page by {angle:+.1}°")
        };
    }

    pub(crate) fn auto_crop_page(&mut self, page_idx: usize) {
        let Some(page) = self.session.pages().get(page_idx).cloned() else {
            return;
        };
        let crop = {
            let Some((preview_proxy, _draft_proxy)) =
                self.ensure_preview_sources(&page.id, &page.source_path)
            else {
                return;
            };
            let base_img = apply_rotation_and_deskew(preview_proxy, &page.transforms);
            detect_auto_crop(&base_img)
        };
        self.session.record_undo_point();
        if let Some(p) = self.session.pages_mut().get_mut(page_idx) {
            p.transforms.crop = crop;
        }
        let _ = self.session.save_manifest();
        self.invalidate_ocr();
        self.status_message = "Applied auto-crop to page margins".to_string();
    }

    pub(crate) fn remove_blank_pages_now(&mut self) {
        match self.session.remove_blank_pages(0.004) {
            Ok(0) => {
                self.status_message = "No blank pages detected".to_string();
            }
            Ok(removed) => {
                if self.session.is_empty() {
                    self.selected_page = None;
                } else if let Some(sel) = self.selected_page {
                    self.selected_page = Some(sel.min(self.session.len() - 1));
                }
                self.invalidate_ocr();
                self.status_message = format!("Removed {removed} blank page(s)");
            }
            Err(e) => {
                self.error_banner = Some(format!("Blank-page detection failed: {e}"));
            }
        }
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.content_undo_stack.is_empty() || self.session.can_undo()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.content_redo_stack.is_empty() || self.session.can_redo()
    }

    fn sync_selected_page_after_history(&mut self) {
        if self.session.is_empty() {
            self.selected_page = None;
        } else if let Some(sel) = self.selected_page {
            self.selected_page = Some(sel.min(self.session.len() - 1));
        } else {
            self.selected_page = Some(0);
        }
    }

    fn restore_ocr_snapshot(&mut self, prev: Option<OcrResult>) {
        self.ocr_result = prev;
        self.show_ocr_overlay = self.ocr_result.is_some();
        self.selected_ocr_block = None;
        self.dragging_ocr_block = None;
        if let Some(ref ocr) = self.ocr_result {
            self.ocr_json_pretty =
                serde_json::to_string_pretty(&ocr.docling_json).unwrap_or_default();
        }
    }

    pub(crate) fn perform_undo(&mut self) {
        if let Some(entry) = self.content_undo_stack.pop() {
            let current = self.ocr_result.clone();
            match entry {
                ContentUndoEntry::OcrOnly(prev_ocr) => {
                    self.content_redo_stack
                        .push(ContentUndoEntry::OcrOnly(current));
                    self.restore_ocr_snapshot(prev_ocr);
                    self.status_message = "Undid OCR selection change".to_string();
                }
                ContentUndoEntry::SessionAndOcr(prev_ocr) => {
                    self.content_redo_stack
                        .push(ContentUndoEntry::SessionAndOcr(current));
                    let _ = self.session.undo();
                    self.sync_selected_page_after_history();
                    self.restore_ocr_snapshot(prev_ocr);
                    self.status_message = "Undid last change".to_string();
                }
            }
        } else if self.session.undo() {
            self.sync_selected_page_after_history();
            self.invalidate_ocr();
            self.status_message = "Undid last change".to_string();
        }
    }

    pub(crate) fn perform_redo(&mut self) {
        if let Some(entry) = self.content_redo_stack.pop() {
            let current = self.ocr_result.clone();
            match entry {
                ContentUndoEntry::OcrOnly(next_ocr) => {
                    self.content_undo_stack
                        .push(ContentUndoEntry::OcrOnly(current));
                    self.restore_ocr_snapshot(next_ocr);
                    self.status_message = "Redid OCR selection change".to_string();
                }
                ContentUndoEntry::SessionAndOcr(next_ocr) => {
                    self.content_undo_stack
                        .push(ContentUndoEntry::SessionAndOcr(current));
                    let _ = self.session.redo();
                    self.sync_selected_page_after_history();
                    self.restore_ocr_snapshot(next_ocr);
                    self.status_message = "Redid change".to_string();
                }
            }
        } else if self.session.redo() {
            self.sync_selected_page_after_history();
            self.invalidate_ocr();
            self.status_message = "Redid change".to_string();
        }
    }

    pub(crate) fn invalidate_ocr(&mut self) {
        self.ocr_result = None;
        self.show_ocr_overlay = false;
        self.selected_ocr_block = None;
        self.dragging_ocr_block = None;
        self.content_undo_stack.clear();
        self.content_redo_stack.clear();
    }

    pub(crate) fn remove_ocr_selection(&mut self, page_idx: usize, block_idx: usize) {
        let has_block = self
            .ocr_result
            .as_ref()
            .and_then(|o| o.pages.iter().find(|p| p.page_index == page_idx))
            .is_some_and(|p| block_idx < p.blocks.len());
        if !has_block {
            return;
        }

        self.content_undo_stack
            .push(ContentUndoEntry::OcrOnly(self.ocr_result.clone()));
        self.content_redo_stack.clear();

        if let Some(ref mut ocr_mut) = self.ocr_result {
            if let Some(p) = ocr_mut.pages.iter_mut().find(|p| p.page_index == page_idx) {
                if block_idx < p.blocks.len() {
                    p.blocks.remove(block_idx);
                }
            }
            ocr_mut.rebuild_exports_from_blocks();
        }

        self.selected_ocr_block = None;
        self.dragging_ocr_block = None;
        self.status_message = "Removed OCR selection only (page image left intact)".to_string();
    }

    pub(crate) fn delete_ocr_element(&mut self, page_idx: usize, block_idx: usize) {
        let Some(ref ocr) = self.ocr_result else {
            return;
        };
        let Some(ocr_page) = ocr.pages.iter().find(|p| p.page_index == page_idx) else {
            return;
        };
        let Some(block) = ocr_page.blocks.get(block_idx).cloned() else {
            return;
        };

        self.content_undo_stack
            .push(ContentUndoEntry::SessionAndOcr(self.ocr_result.clone()));
        self.content_redo_stack.clear();
        self.session.record_undo_point();

        let erase_x = block.orig_x.unwrap_or(block.x);
        let erase_y = block.orig_y.unwrap_or(block.y);
        if let Some(page) = self.session.pages_mut().get_mut(page_idx) {
            page.transforms
                .content_patches
                .retain(|p| p.block_id() != block.id);
            page.transforms.content_patches.push(ContentPatch::Erase {
                block_id: block.id.clone(),
                x: erase_x,
                y: erase_y,
                w: block.w,
                h: block.h,
            });
        }
        let _ = self.session.save_manifest();

        if let Some(ref mut ocr_mut) = self.ocr_result {
            if let Some(p) = ocr_mut.pages.iter_mut().find(|p| p.page_index == page_idx) {
                if block_idx < p.blocks.len() {
                    p.blocks.remove(block_idx);
                }
            }
            ocr_mut.rebuild_exports_from_blocks();
        }

        self.selected_ocr_block = None;
        self.dragging_ocr_block = None;
        self.status_message = "Deleted element from page & OCR".to_string();
    }

    pub(crate) fn move_ocr_block_visual(
        &mut self,
        page_idx: usize,
        block_idx: usize,
        new_x: f32,
        new_y: f32,
    ) {
        let Some(ref ocr) = self.ocr_result else {
            return;
        };
        let Some(ocr_page) = ocr.pages.iter().find(|p| p.page_index == page_idx) else {
            return;
        };
        let Some(block) = ocr_page.blocks.get(block_idx).cloned() else {
            return;
        };

        let clamped_x = new_x.clamp(0.0, (1.0 - block.w).max(0.0));
        let clamped_y = new_y.clamp(0.0, (1.0 - block.h).max(0.0));
        if (clamped_x - block.x).abs() < 0.002 && (clamped_y - block.y).abs() < 0.002 {
            return;
        }

        self.content_undo_stack
            .push(ContentUndoEntry::SessionAndOcr(self.ocr_result.clone()));
        self.content_redo_stack.clear();
        self.session.record_undo_point();

        let orig_x = block.orig_x.unwrap_or(block.x);
        let orig_y = block.orig_y.unwrap_or(block.y);
        let moved_id = block.id.clone();

        if let Some(page) = self.session.pages_mut().get_mut(page_idx) {
            page.transforms
                .content_patches
                .retain(|p| p.block_id() != moved_id);
            page.transforms.content_patches.push(ContentPatch::Move {
                block_id: moved_id.clone(),
                src_x: orig_x,
                src_y: orig_y,
                w: block.w,
                h: block.h,
                dst_x: clamped_x,
                dst_y: clamped_y,
            });
        }
        let _ = self.session.save_manifest();

        if let Some(ref mut ocr_mut) = self.ocr_result {
            if let Some(p) = ocr_mut.pages.iter_mut().find(|p| p.page_index == page_idx) {
                if let Some(b) = p.blocks.get_mut(block_idx) {
                    b.x = clamped_x;
                    b.y = clamped_y;
                }
                p.sort_blocks_reading_order();
                self.selected_ocr_block = p.blocks.iter().position(|b| b.id == moved_id);
            }
            ocr_mut.rebuild_exports_from_blocks();
        }
        self.status_message = "Moved content block & reflowed OCR reading order".to_string();
    }

    pub(crate) fn reorder_ocr_block_flow(
        &mut self,
        page_idx: usize,
        block_idx: usize,
        delta: isize,
    ) {
        let can_swap = self
            .ocr_result
            .as_ref()
            .and_then(|o| o.pages.iter().find(|p| p.page_index == page_idx))
            .is_some_and(|p| {
                let target = block_idx as isize + delta;
                target >= 0 && (target as usize) < p.blocks.len()
            });
        if !can_swap {
            return;
        }
        self.content_undo_stack
            .push(ContentUndoEntry::OcrOnly(self.ocr_result.clone()));
        self.content_redo_stack.clear();

        let target_idx = (block_idx as isize + delta) as usize;
        if let Some(ref mut ocr_mut) = self.ocr_result {
            if let Some(p) = ocr_mut.pages.iter_mut().find(|p| p.page_index == page_idx) {
                p.blocks.swap(block_idx, target_idx);
            }
            ocr_mut.rebuild_exports_from_blocks();
        }
        self.selected_ocr_block = Some(target_idx);
        self.status_message = format!("Moved content block to flow position #{}", target_idx + 1);
    }

    pub(crate) fn reflow_ocr_page_by_position(&mut self, page_idx: usize) {
        if self.ocr_result.is_none() {
            return;
        }
        self.content_undo_stack
            .push(ContentUndoEntry::OcrOnly(self.ocr_result.clone()));
        self.content_redo_stack.clear();

        let selected_id = self.selected_ocr_block.and_then(|bi| {
            self.ocr_result
                .as_ref()
                .and_then(|o| o.pages.iter().find(|p| p.page_index == page_idx))
                .and_then(|p| p.blocks.get(bi))
                .map(|b| b.id.clone())
        });
        if let Some(ref mut ocr_mut) = self.ocr_result {
            if let Some(p) = ocr_mut.pages.iter_mut().find(|p| p.page_index == page_idx) {
                p.sort_blocks_reading_order();
                if let Some(ref sid) = selected_id {
                    self.selected_ocr_block = p.blocks.iter().position(|b| &b.id == sid);
                }
            }
            ocr_mut.rebuild_exports_from_blocks();
            self.status_message = "Reflowed OCR content blocks by page position".to_string();
        }
    }

    pub(crate) fn clear_page_content_patches(&mut self, page_idx: usize) {
        let has_patches = self
            .session
            .pages()
            .get(page_idx)
            .is_some_and(|p| !p.transforms.content_patches.is_empty());
        if !has_patches {
            return;
        }
        self.content_undo_stack
            .push(ContentUndoEntry::SessionAndOcr(self.ocr_result.clone()));
        self.content_redo_stack.clear();
        self.session.record_undo_point();
        if let Some(p) = self.session.pages_mut().get_mut(page_idx) {
            p.transforms.content_patches.clear();
        }
        let _ = self.session.save_manifest();
        self.status_message = "Cleared visual move/erase patches on page".to_string();
    }

    pub(crate) fn start_ocr(&mut self, ctx: &egui::Context) {
        if self.session.is_empty() {
            self.error_banner = Some("Scan or import at least one page before running OCR.".into());
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.is_running_ocr = true;
        self.error_banner = None;
        self.progress_fraction = Some(0.0);
        self.status_message = "Rendering pages for Docling OCR...".to_string();

        let mut temp_paths = Vec::with_capacity(self.session.len());
        let ocr_dir = self.session.work_dir().join("ocr_input");
        if let Err(e) = std::fs::create_dir_all(&ocr_dir) {
            self.is_running_ocr = false;
            self.cancel_flag = None;
            self.error_banner = Some(format!("Failed to prepare OCR directory: {e}"));
            return;
        }

        for i in 0..self.session.len() {
            match self.session.render_page(i) {
                Ok(img) => {
                    let path = ocr_dir.join(format!("page_{:04}.png", i + 1));
                    if let Err(e) = export_image(&img, &path, ImageExportFormat::Png, 95) {
                        self.is_running_ocr = false;
                        self.cancel_flag = None;
                        self.error_banner =
                            Some(format!("Failed to write OCR page {}: {e}", i + 1));
                        return;
                    }
                    temp_paths.push(path);
                }
                Err(e) => {
                    self.is_running_ocr = false;
                    self.cancel_flag = None;
                    self.error_banner = Some(format!("Failed to render page {}: {e}", i + 1));
                    return;
                }
            }
        }

        let languages: Vec<String> = self
            .ocr_languages_input
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let opts = OcrRequestOptions {
            engine: self.ocr_engine,
            languages: if languages.is_empty() {
                vec!["en".to_string()]
            } else {
                languages
            },
            force_full_page_ocr: self.ocr_force_full_page,
            confidence_threshold: self.ocr_confidence,
            det_box_thresh: self.ocr_det_box_thresh,
            ocr_scale: self.ocr_scale,
        };

        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let res = run_ocr_cancellable(&temp_paths, &opts, Some(cancel), |prog| {
                let _ = tx.send(WorkerEvent::OcrProgress {
                    current: prog.current,
                    total: prog.total,
                    message: prog.message,
                });
                ctx.request_repaint();
            })
            .map_err(|e| match e {
                ScannerError::Cancelled => "Cancelled".to_string(),
                other => other.to_string(),
            });
            let _ = tx.send(WorkerEvent::OcrFinished(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn export_pdf_dialog(&mut self, ctx: &egui::Context, searchable: bool) {
        if self.session.is_empty() {
            self.error_banner = Some("No pages to export.".into());
            return;
        }
        if searchable && self.ocr_result.is_none() {
            self.error_banner = Some("Run Docling OCR first to export a searchable PDF.".into());
            return;
        }

        let hint = if searchable {
            format!("{}-searchable", self.pdf_title)
        } else {
            self.pdf_title.clone()
        };
        let default_name = suggest_export_filename(Some(&hint), "pdf");

        let mut dialog = rfd::FileDialog::new()
            .set_title(if searchable {
                "Save Searchable PDF"
            } else {
                "Save PDF Document"
            })
            .set_file_name(&default_name)
            .add_filter("PDF Document", &["pdf"]);
        if let Some(ref dir) = self.last_export_dir {
            if dir.is_dir() {
                dialog = dialog.set_directory(dir);
            }
        }

        let Some(output_path) = dialog.save_file() else {
            return;
        };
        if let Some(parent) = output_path.parent() {
            self.last_export_dir = Some(parent.to_path_buf());
            self.save_current_settings();
        }

        let rendered = match self.render_all_or_report() {
            Some(r) => r,
            None => return,
        };

        let opts = self.build_pdf_export_options();
        let ocr_clone = if searchable {
            self.ocr_result.clone()
        } else {
            None
        };

        self.is_exporting = true;
        self.status_message = format!("Writing PDF to {}...", output_path.display());
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let res = match ocr_clone {
                Some(ref ocr) => export_searchable_pdf(&rendered, ocr, &output_path, &opts),
                None => export_pdf(&rendered, &output_path, &opts),
            }
            .map(|_| format!("Saved PDF to {}", output_path.display()))
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::ExportFinished(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn export_images_dialog(&mut self, ctx: &egui::Context) {
        if self.session.is_empty() {
            self.error_banner = Some("No pages to export.".into());
            return;
        }

        let fmt = self.image_format;
        let quality = self.image_quality;

        match self.image_scope {
            ImageExportScope::SelectedPage => {
                let idx = self.selected_page.unwrap_or(0);
                let default_name = suggest_export_filename(
                    Some(&format!("{}-page-{}", self.pdf_title, idx + 1)),
                    fmt.extension(),
                );
                let mut dialog = rfd::FileDialog::new()
                    .set_title("Save Page Image")
                    .set_file_name(&default_name)
                    .add_filter(fmt.label(), &[fmt.extension()]);
                if let Some(ref dir) = self.last_export_dir {
                    if dir.is_dir() {
                        dialog = dialog.set_directory(dir);
                    }
                }
                let Some(dest) = dialog.save_file() else {
                    return;
                };
                if let Some(parent) = dest.parent() {
                    self.last_export_dir = Some(parent.to_path_buf());
                    self.save_current_settings();
                }

                let rendered = match self.session.render_page(idx) {
                    Ok(img) => img,
                    Err(e) => {
                        self.error_banner = Some(format!("Failed to render page: {e}"));
                        return;
                    }
                };
                self.is_exporting = true;
                self.status_message = format!("Saving image to {}...", dest.display());
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let res = export_image(&rendered, &dest, fmt, quality)
                        .map(|_| format!("Saved image to {}", dest.display()))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(WorkerEvent::ExportFinished(res));
                    ctx.request_repaint();
                });
            }
            ImageExportScope::AllPages => {
                let mut dialog =
                    rfd::FileDialog::new().set_title("Choose Folder for Exported Images");
                if let Some(ref dir) = self.last_export_dir {
                    if dir.is_dir() {
                        dialog = dialog.set_directory(dir);
                    }
                }
                let Some(dir) = dialog.pick_folder() else {
                    return;
                };
                self.last_export_dir = Some(dir.clone());
                self.save_current_settings();

                let rendered = match self.session.render_all() {
                    Ok(items) => items,
                    Err(e) => {
                        self.error_banner = Some(format!("Failed to render pages: {e}"));
                        return;
                    }
                };
                self.is_exporting = true;
                self.status_message = format!("Exporting {} images...", rendered.len());
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let mut count = 0usize;
                    let mut err_msg = None;
                    for (i, (img, _)) in rendered.into_iter().enumerate() {
                        let dest = dir.join(format!("scan_{:03}.{}", i + 1, fmt.extension()));
                        if let Err(e) = export_image(&img, &dest, fmt, quality) {
                            err_msg = Some(e.to_string());
                            break;
                        }
                        count += 1;
                    }
                    let res = match err_msg {
                        Some(err) => Err(err),
                        None => Ok(format!("Exported {count} image(s) to {}", dir.display())),
                    };
                    let _ = tx.send(WorkerEvent::ExportFinished(res));
                    ctx.request_repaint();
                });
            }
        }
    }

    pub(crate) fn export_ocr_dialog(&mut self, ext_kind: &str) {
        let Some(ref ocr) = self.ocr_result else {
            self.error_banner = Some("Run Docling OCR first before exporting.".into());
            return;
        };
        let (title, ext) = match ext_kind {
            "md" => ("Save Docling Markdown", "md"),
            "txt" => ("Save Plain Text", "txt"),
            "html" => ("Save HTML Document", "html"),
            "docx" => ("Save Word Document (.docx)", "docx"),
            "json" => ("Save Docling JSON", "json"),
            "csv" => ("Export OCR Tables (.csv)", "csv"),
            "xlsx" => ("Export OCR Tables (.xlsx)", "xlsx"),
            _ => return,
        };
        let default_name = suggest_export_filename(Some(&self.pdf_title), ext);

        let mut dialog = rfd::FileDialog::new()
            .set_title(title)
            .set_file_name(&default_name)
            .add_filter(title, &[ext]);
        if let Some(ref dir) = self.last_export_dir {
            if dir.is_dir() {
                dialog = dialog.set_directory(dir);
            }
        }

        let Some(path) = dialog.save_file() else {
            return;
        };
        if let Some(parent) = path.parent() {
            self.last_export_dir = Some(parent.to_path_buf());
            self.save_current_settings();
        }

        let res = match ext {
            "md" => export_markdown(ocr, &path),
            "txt" => export_plain_text(ocr, &path),
            "html" => export_html(ocr, &path),
            "docx" => export_docx_from_markdown(&ocr.markdown, &path),
            "json" => export_json(ocr, &path),
            "csv" => export_tables_csv(ocr, &path).map(|_| ()),
            "xlsx" => export_tables_xlsx(ocr, &path).map(|_| ()),
            _ => return,
        };
        match res {
            Ok(()) => {
                self.status_message = format!("Saved OCR output to {}", path.display());
                self.error_banner = None;
            }
            Err(e) => {
                self.error_banner = Some(format!("Failed to save OCR output: {e}"));
            }
        }
    }

    pub(crate) fn suggest_title_from_ocr(&mut self) {
        let Some(ref ocr) = self.ocr_result else {
            return;
        };
        let meta = infer_smart_metadata_from_ocr(ocr);
        self.pdf_title = meta.suggested_title;
        if self.pdf_keywords.trim().is_empty() && !meta.tags.is_empty() {
            self.pdf_keywords = meta.tags.join(", ");
        }
        if self.paperless_tags.trim().is_empty() && !meta.tags.is_empty() {
            self.paperless_tags = meta.tags.join(", ");
        }
        let date_note = meta
            .detected_date
            .map(|d| format!(" · date {d}"))
            .unwrap_or_default();
        self.status_message = format!("Smart-filled title \"{}\"{date_note}", self.pdf_title);
    }

    pub(crate) fn refresh_search_matches(&mut self) {
        self.search_matches.clear();
        self.search_match_idx = 0;
        let needle = self.search_query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return;
        }
        if let Some(ref ocr) = self.ocr_result {
            for p in &ocr.pages {
                for (bi, block) in p.blocks.iter().enumerate() {
                    if block.text.to_ascii_lowercase().contains(&needle) {
                        self.search_matches.push((p.page_index, bi));
                    }
                }
            }
        }
        if let Some(&(page_idx, block_idx)) = self.search_matches.first() {
            self.selected_page = Some(page_idx);
            self.selected_ocr_block = Some(block_idx);
            self.show_ocr_overlay = true;
        }
    }

    pub(crate) fn jump_to_search_match(&mut self, delta: isize) {
        if self.search_matches.is_empty() {
            return;
        }
        let len = self.search_matches.len() as isize;
        let next = ((self.search_match_idx as isize + delta).rem_euclid(len)) as usize;
        self.search_match_idx = next;
        let (page_idx, block_idx) = self.search_matches[next];
        self.selected_page = Some(page_idx);
        self.selected_ocr_block = Some(block_idx);
        self.show_ocr_overlay = true;
    }

    pub(crate) fn add_page_annotation(
        &mut self,
        page_idx: usize,
        kind: AnnotationKind,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) {
        if w < 0.005 || h < 0.005 {
            return;
        }
        self.session.record_undo_point();
        self.annotation_counter += 1;
        let id = format!("ann_{}", self.annotation_counter);
        if let Some(page) = self.session.pages_mut().get_mut(page_idx) {
            page.transforms.annotations.push(PageAnnotation {
                id,
                kind,
                x: x.clamp(0.0, 1.0),
                y: y.clamp(0.0, 1.0),
                w: w.clamp(0.005, 1.0),
                h: h.clamp(0.005, 1.0),
            });
        }
        let _ = self.session.save_manifest();
        self.invalidate_ocr();
        self.status_message = format!("Added {} annotation", kind.label());
    }

    pub(crate) fn build_pdf_export_options(&self) -> PdfExportOptions {
        PdfExportOptions {
            jpeg_quality: self.pdf_quality,
            title: self.pdf_title.clone(),
            author: self.pdf_author.clone(),
            subject: self.pdf_subject.clone(),
            keywords: self.pdf_keywords.clone(),
            creator: "GNOME Scanner".to_string(),
            page_size: self.pdf_page_size,
            max_dpi: self.pdf_max_dpi,
            user_password: (!self.pdf_user_password.trim().is_empty())
                .then(|| self.pdf_user_password.clone()),
            owner_password: (!self.pdf_owner_password.trim().is_empty())
                .then(|| self.pdf_owner_password.clone()),
        }
    }

    fn render_all_or_report(&mut self) -> Option<Vec<RenderedPage>> {
        match self.session.render_all() {
            Ok(items) => Some(
                items
                    .into_iter()
                    .map(|(image, dpi)| RenderedPage { image, dpi })
                    .collect(),
            ),
            Err(e) => {
                self.error_banner = Some(format!("Failed to render pages: {e}"));
                None
            }
        }
    }

    pub(crate) fn export_split_pdfs_dialog(&mut self, ctx: &egui::Context) {
        if self.session.is_empty() {
            return;
        }
        let batches = if self.split_by_blanks {
            match self.session.split_batches_by_blank_pages(0.004) {
                Ok(b) => b,
                Err(e) => {
                    self.error_banner = Some(format!("Failed to analyze blank separators: {e}"));
                    return;
                }
            }
        } else {
            self.session
                .split_batches_by_fixed_count(self.split_every_n)
        };
        if batches.is_empty() {
            self.error_banner = Some("No non-blank batches detected to export.".into());
            return;
        }

        let mut dialog = rfd::FileDialog::new().set_title("Choose Folder for Split PDFs");
        if let Some(ref dir) = self.last_export_dir {
            if dir.is_dir() {
                dialog = dialog.set_directory(dir);
            }
        }
        let Some(dir) = dialog.pick_folder() else {
            return;
        };
        self.last_export_dir = Some(dir.clone());
        self.save_current_settings();

        let Some(all_pages) = self.render_all_or_report() else {
            return;
        };
        let opts = self.build_pdf_export_options();
        let ocr_opt = if self.split_searchable {
            self.ocr_result.clone()
        } else {
            None
        };
        let base_stem = suggest_export_filename(Some(&self.pdf_title), "pdf")
            .trim_end_matches(".pdf")
            .to_string();

        self.is_exporting = true;
        self.status_message = format!("Splitting into {} PDF file(s)...", batches.len());
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let mut exported = 0usize;
            let mut err_msg = None;
            for (bi, indices) in batches.iter().enumerate() {
                let batch_pages: Vec<RenderedPage> = indices
                    .iter()
                    .filter_map(|&idx| all_pages.get(idx).cloned())
                    .collect();
                if batch_pages.is_empty() {
                    continue;
                }
                let out_path = dir.join(format!("{base_stem}_part_{:02}.pdf", bi + 1));
                let res = if let Some(ref ocr) = ocr_opt {
                    let remapped = scanner_core::OcrResult {
                        markdown: ocr.markdown.clone(),
                        plain_text: ocr.plain_text.clone(),
                        html: ocr.html.clone(),
                        docling_json: ocr.docling_json.clone(),
                        pages: indices
                            .iter()
                            .enumerate()
                            .filter_map(|(new_i, &old_i)| {
                                ocr.pages.iter().find(|p| p.page_index == old_i).map(|p| {
                                    let mut cloned = p.clone();
                                    cloned.page_index = new_i;
                                    cloned
                                })
                            })
                            .collect(),
                    };
                    export_searchable_pdf(&batch_pages, &remapped, &out_path, &opts)
                } else {
                    export_pdf(&batch_pages, &out_path, &opts)
                };
                if let Err(e) = res {
                    err_msg = Some(e.to_string());
                    break;
                }
                exported += 1;
            }
            let msg = match err_msg {
                Some(e) => Err(e),
                None => Ok(format!(
                    "Exported {exported} split PDF(s) to {}",
                    dir.display()
                )),
            };
            let _ = tx.send(WorkerEvent::ExportFinished(msg));
            ctx.request_repaint();
        });
    }

    pub(crate) fn open_print_dialog(&mut self) {
        self.available_printers = list_printers();
        self.show_print_dialog = true;
    }

    pub(crate) fn start_print_pdf(&mut self, ctx: &egui::Context) {
        let Some(rendered) = self.render_all_or_report() else {
            return;
        };
        let opts = self.build_pdf_export_options();
        let ocr_clone = self.ocr_result.clone();
        let printer = self.selected_printer.clone();
        let copies = self.print_copies;

        self.is_exporting = true;
        self.status_message = "Preparing document for printing...".to_string();
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let res = (|| -> scanner_core::Result<String> {
                let tmp = tempfile::tempdir()?;
                let pdf_path = tmp.path().join("print_job.pdf");
                match ocr_clone {
                    Some(ref ocr) => export_searchable_pdf(&rendered, ocr, &pdf_path, &opts)?,
                    None => export_pdf(&rendered, &pdf_path, &opts)?,
                }
                print_pdf(&pdf_path, printer.as_deref(), copies)?;
                Ok(format!(
                    "Sent print job ({copies} cop{}) to {}",
                    if copies == 1 { "y" } else { "ies" },
                    printer.as_deref().unwrap_or("default printer")
                ))
            })()
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::ExportFinished(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn start_email_pdf(&mut self, ctx: &egui::Context) {
        let Some(rendered) = self.render_all_or_report() else {
            return;
        };
        let opts = self.build_pdf_export_options();
        let ocr_clone = self.ocr_result.clone();
        let subject = self.pdf_title.clone();
        let filename = self
            .ocr_result
            .as_ref()
            .map(|o| infer_smart_metadata_from_ocr(o).suggested_filename)
            .unwrap_or_else(|| suggest_export_filename(Some(&self.pdf_title), "pdf"));

        self.is_exporting = true;
        self.status_message = "Preparing PDF for email attachment...".to_string();
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let res = (|| -> scanner_core::Result<String> {
                let out_dir = std::env::temp_dir().join("gnome-scanner-share");
                std::fs::create_dir_all(&out_dir)?;
                let pdf_path = out_dir.join(filename);
                match ocr_clone {
                    Some(ref ocr) => export_searchable_pdf(&rendered, ocr, &pdf_path, &opts)?,
                    None => export_pdf(&rendered, &pdf_path, &opts)?,
                }
                compose_email_with_attachment(&pdf_path, &subject)?;
                Ok(format!("Opened email draft with {}", pdf_path.display()))
            })()
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::ExportFinished(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn start_send_to_watch_folder(&mut self, ctx: &egui::Context) {
        let Some(watch_dir) = self.watch_folder.clone() else {
            self.error_banner =
                Some("Configure a Watch Folder in Export settings first.".to_string());
            return;
        };
        let Some(rendered) = self.render_all_or_report() else {
            return;
        };
        let opts = self.build_pdf_export_options();
        let ocr_clone = self.ocr_result.clone();
        let filename = self
            .ocr_result
            .as_ref()
            .map(|o| infer_smart_metadata_from_ocr(o).suggested_filename)
            .unwrap_or_else(|| suggest_export_filename(Some(&self.pdf_title), "pdf"));

        self.is_exporting = true;
        self.status_message = format!("Sending PDF to {}...", watch_dir.display());
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let res = (|| -> scanner_core::Result<String> {
                let tmp = tempfile::tempdir()?;
                let tmp_pdf = tmp.path().join("watch_out.pdf");
                match ocr_clone {
                    Some(ref ocr) => export_searchable_pdf(&rendered, ocr, &tmp_pdf, &opts)?,
                    None => export_pdf(&rendered, &tmp_pdf, &opts)?,
                }
                let final_path = export_to_watch_folder(&tmp_pdf, &watch_dir, &filename)?;
                Ok(format!(
                    "Sent PDF to watch folder: {}",
                    final_path.display()
                ))
            })()
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::ExportFinished(res));
            ctx.request_repaint();
        });
    }

    pub(crate) fn start_upload_paperless(&mut self, ctx: &egui::Context) {
        let url = self.paperless_url.trim().to_string();
        let token = self.paperless_token.trim().to_string();
        if url.is_empty() || token.is_empty() {
            self.error_banner =
                Some("Set Paperless-ngx Server URL and API Token in Export settings first.".into());
            return;
        }
        let Some(rendered) = self.render_all_or_report() else {
            return;
        };
        let opts = self.build_pdf_export_options();
        let ocr_clone = self.ocr_result.clone();
        let title = (!self.pdf_title.trim().is_empty()).then(|| self.pdf_title.clone());
        let tags: Vec<String> = self
            .paperless_tags
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        self.is_exporting = true;
        self.status_message = format!("Uploading PDF to {url}...");
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let res = (|| -> scanner_core::Result<String> {
                let tmp = tempfile::tempdir()?;
                let tmp_pdf = tmp.path().join("paperless_upload.pdf");
                match ocr_clone {
                    Some(ref ocr) => export_searchable_pdf(&rendered, ocr, &tmp_pdf, &opts)?,
                    None => export_pdf(&rendered, &tmp_pdf, &opts)?,
                }
                upload_to_paperless_ngx(&tmp_pdf, &url, &token, title.as_deref(), &tags)
            })()
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::ExportFinished(res));
            ctx.request_repaint();
        });
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                WorkerEvent::DevicesLoaded(res) => {
                    self.is_discovering = false;
                    self.discovery_started_at = None;
                    match res {
                        Ok(devices) => {
                            self.all_devices = devices;
                            self.apply_device_list(ctx, true);
                        }
                        Err(err) => {
                            self.error_banner = Some(err);
                            if !self.is_busy() {
                                self.status_message = "Scanner discovery failed".to_string();
                            }
                        }
                    }
                }
                WorkerEvent::CapabilitiesLoaded {
                    device,
                    auto_discover_on_fail,
                    scanimage_missing,
                    result,
                } => {
                    if self.current_device_name() == Some(device.as_str()) {
                        self.is_probing_capabilities = false;
                        self.probing_started_at = None;
                        match result {
                            Ok(caps) => {
                                if !caps.sources.contains(&self.selected_source) {
                                    self.selected_source = caps
                                        .flatbed_source_name
                                        .clone()
                                        .or_else(|| caps.sources.first().cloned())
                                        .unwrap_or_else(|| "Flatbed".to_string());
                                }
                                if !caps.modes.contains(&self.selected_mode) {
                                    self.selected_mode = caps
                                        .modes
                                        .first()
                                        .cloned()
                                        .unwrap_or_else(|| "Color".to_string());
                                }
                                if !caps.resolutions.contains(&self.selected_dpi) {
                                    self.selected_dpi = if caps.resolutions.contains(&300) {
                                        300
                                    } else {
                                        *caps.resolutions.first().unwrap_or(&300)
                                    };
                                }
                                self.capabilities = caps;
                                if !self.is_busy() {
                                    self.status_message =
                                        format!("Ready — {}", self.capabilities.summary());
                                }
                                self.save_current_settings();
                            }
                            Err(err) => {
                                if auto_discover_on_fail && !scanimage_missing {
                                    self.all_devices.clear();
                                    self.devices.clear();
                                    self.selected_device_idx = None;
                                    self.status_message =
                                        "Saved scanner appears offline — searching for available scanners..."
                                            .to_string();
                                    self.refresh_devices(ctx);
                                } else if !self.is_busy() {
                                    self.status_message = format!("Using default settings ({err})");
                                }
                            }
                        }
                    }
                }
                WorkerEvent::ScanProgress { fraction, message } => {
                    self.scan_progress = Some(fraction);
                    self.status_message = message;
                }
                WorkerEvent::PageScanned {
                    path,
                    dpi,
                    label,
                    auto_deskew,
                    auto_crop,
                    filter,
                    enter_crop_mode,
                } => {
                    self.scan_progress = None;
                    if let Ok(idx) = self.session.add_page_from_file(path, dpi, label) {
                        if let Some(f) = filter {
                            if let Some(p) = self.session.pages_mut().get_mut(idx) {
                                p.transforms.filter = f;
                            }
                        }
                        if auto_deskew {
                            self.auto_deskew_page(idx);
                        }
                        if auto_crop {
                            self.auto_crop_page(idx);
                        }
                        let _ = self.session.save_manifest();
                        self.selected_page = Some(idx);
                        if enter_crop_mode {
                            self.crop_mode = true;
                            self.dewarp_mode = false;
                            self.annotation_tool = AnnotationTool::None;
                        }
                        self.invalidate_ocr();
                        self.status_message = if enter_crop_mode {
                            "Preview ready — adjust crop box then click 'Scan Region'".to_string()
                        } else {
                            format!("Scanned page {} ({} total)", idx + 1, self.session.len())
                        };
                    }
                }
                WorkerEvent::ScanFinished(res) => {
                    self.is_scanning = false;
                    self.scan_started_at = None;
                    self.scan_progress = None;
                    self.progress_fraction = None;
                    self.cancel_flag = None;
                    match res {
                        Ok(count) => {
                            if self.pending_remove_blanks {
                                match self.session.remove_blank_pages(0.004) {
                                    Ok(removed) if removed > 0 => {
                                        self.status_message = format!(
                                            "Scan complete ({count} scanned, {removed} blank dropped)"
                                        );
                                        if !self.session.is_empty() {
                                            self.selected_page = Some(
                                                self.selected_page
                                                    .unwrap_or(0)
                                                    .min(self.session.len() - 1),
                                            );
                                        } else {
                                            self.selected_page = None;
                                        }
                                    }
                                    _ => {
                                        self.status_message =
                                            format!("Scan complete ({count} page(s) added)");
                                    }
                                }
                            } else {
                                self.status_message =
                                    format!("Scan complete ({count} page(s) added)");
                            }
                        }
                        Err(err) if err == "Cancelled" => {
                            self.status_message = "Scan cancelled".to_string();
                        }
                        Err(err) => {
                            self.error_banner = Some(err);
                            self.status_message = "Scan failed".to_string();
                        }
                    }
                }
                WorkerEvent::OcrStatusChecked(res) => match res {
                    Ok(status) => {
                        self.worker_status = Some(status);
                    }
                    Err(err) => {
                        self.worker_status = Some(WorkerStatus {
                            available: false,
                            docling_installed: false,
                            python_version: String::new(),
                            docling_version: None,
                            executable: String::new(),
                            message: err,
                        });
                    }
                },
                WorkerEvent::OcrProgress {
                    current,
                    total,
                    message,
                } => {
                    if total > 0 {
                        self.progress_fraction = Some(current as f32 / total as f32);
                    }
                    self.status_message = message;
                }
                WorkerEvent::OcrFinished(res) => {
                    self.is_running_ocr = false;
                    self.progress_fraction = None;
                    self.cancel_flag = None;
                    match res {
                        Ok(mut ocr) => {
                            ocr.ensure_block_ids();
                            self.ocr_json_pretty =
                                serde_json::to_string_pretty(&ocr.docling_json).unwrap_or_default();
                            let block_count: usize = ocr.pages.iter().map(|p| p.blocks.len()).sum();
                            self.status_message = format!(
                                "Docling OCR complete: {} page(s), {} text region(s)",
                                ocr.pages.len(),
                                block_count
                            );
                            self.ocr_result = Some(ocr);
                            self.show_ocr_overlay = true;
                            self.selected_ocr_block = None;
                            self.dragging_ocr_block = None;
                            self.content_undo_stack.clear();
                            self.content_redo_stack.clear();
                            self.inspector_tab = InspectorTab::Ocr;
                        }
                        Err(err) if err == "Cancelled" => {
                            self.status_message = "Docling OCR cancelled".to_string();
                        }
                        Err(err) => {
                            self.error_banner = Some(err);
                            self.status_message = "Docling OCR failed".to_string();
                        }
                    }
                }
                WorkerEvent::OcrInstallLog(line) => {
                    self.ocr_install_log.push(line);
                    if self.ocr_install_log.len() > 200 {
                        let excess = self.ocr_install_log.len() - 200;
                        self.ocr_install_log.drain(..excess);
                    }
                }
                WorkerEvent::OcrInstallFinished(res) => {
                    self.is_installing_ocr = false;
                    match res {
                        Ok(()) => {
                            self.status_message = "Docling OCR installed successfully!".to_string();
                            self.refresh_worker_status(ctx);
                        }
                        Err(err) => {
                            self.error_banner = Some(err);
                            self.status_message = "Docling OCR installation failed".to_string();
                        }
                    }
                }
                WorkerEvent::ExportFinished(res) => {
                    self.is_exporting = false;
                    match res {
                        Ok(msg) => {
                            self.status_message = msg;
                            self.error_banner = None;
                        }
                        Err(err) => {
                            self.error_banner = Some(err);
                            self.status_message = "Export failed".to_string();
                        }
                    }
                }
                WorkerEvent::UpdateCheckFinished { silent, result } => {
                    self.is_checking_updates = false;
                    match result {
                        Ok(check) => {
                            if check.update_available {
                                self.update_banner_dismissed = false;
                                if !silent {
                                    self.status_message = format!(
                                        "Update available: v{} (current v{})",
                                        check.latest.version, check.current_version
                                    );
                                }
                            } else if !silent {
                                self.status_message =
                                    format!("Already up to date (v{})", check.current_version);
                            }
                            self.update_check = Some(check);
                        }
                        Err(err) => {
                            if !silent {
                                self.error_banner = Some(format!("Update check failed: {err}"));
                                self.status_message = "Update check failed".to_string();
                            }
                        }
                    }
                }
                WorkerEvent::UpdateProgress(msg) => {
                    self.status_message = msg;
                }
                WorkerEvent::UpdateInstallFinished(res) => {
                    self.is_updating = false;
                    match res {
                        Ok(outcome) => {
                            self.status_message = outcome.message.clone();
                            self.update_outcome = Some(outcome);
                            self.error_banner = None;
                        }
                        Err(err) => {
                            self.error_banner = Some(err);
                            self.status_message = "Update failed".to_string();
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn is_editing_interactively(&self) -> bool {
        self.active_crop_handle.is_some()
            || self.active_dewarp_corner.is_some()
            || self.is_dragging_slider
    }

    fn ensure_preview_sources(
        &mut self,
        page_id: &str,
        source_path: &Path,
    ) -> Option<(&DynamicImage, &DynamicImage)> {
        let hit = self
            .preview_source_cache
            .as_ref()
            .is_some_and(|(id, _, _)| id == page_id);
        if !hit {
            let raw = open_image(source_path).ok()?;
            let (w, h) = raw.dimensions();
            let preview_proxy = if w > PREVIEW_MAX_DIM || h > PREVIEW_MAX_DIM {
                raw.resize(PREVIEW_MAX_DIM, PREVIEW_MAX_DIM, FilterType::Triangle)
            } else {
                raw
            };
            let draft_proxy = resize_proxy_if_needed(&preview_proxy, DRAFT_MAX_DIM);
            if !self.thumb_source_cache.contains_key(page_id) {
                let thumb_proxy = resize_proxy_if_needed(&draft_proxy, THUMB_PROXY_MAX_DIM);
                self.thumb_source_cache
                    .insert(page_id.to_string(), thumb_proxy);
            }
            self.preview_source_cache = Some((page_id.to_string(), preview_proxy, draft_proxy));
        }
        let (_, ref preview_proxy, ref draft_proxy) = self.preview_source_cache.as_ref()?;
        Some((preview_proxy, draft_proxy))
    }

    fn ensure_thumb_source(&mut self, page_id: &str, source_path: &Path) -> Option<&DynamicImage> {
        if !self.thumb_source_cache.contains_key(page_id) {
            let thumb_proxy = if let Some((id, _, draft_proxy)) = &self.preview_source_cache {
                if id == page_id {
                    resize_proxy_if_needed(draft_proxy, THUMB_PROXY_MAX_DIM)
                } else {
                    let raw = open_image(source_path).ok()?;
                    resize_proxy_if_needed(&raw, THUMB_PROXY_MAX_DIM)
                }
            } else {
                let raw = open_image(source_path).ok()?;
                resize_proxy_if_needed(&raw, THUMB_PROXY_MAX_DIM)
            };
            self.thumb_source_cache
                .insert(page_id.to_string(), thumb_proxy);
        }
        self.thumb_source_cache.get(page_id)
    }

    pub(crate) fn ensure_preview_texture(
        &mut self,
        ctx: &egui::Context,
        page_idx: usize,
    ) -> Option<(TextureHandle, [u32; 2])> {
        let page = self.session.pages().get(page_idx)?.clone();
        let want_draft = self.is_editing_interactively();
        if let Some((ref cached_id, ref cached_t, cached_draft, ref handle, dims)) =
            self.preview_cache
        {
            if cached_id == &page.id
                && cached_t == &page.transforms
                && (!cached_draft || want_draft)
            {
                return Some((handle.clone(), dims));
            }
        }

        let (stable_dims, rendered) = {
            let (preview_proxy, draft_proxy) =
                self.ensure_preview_sources(&page.id, &page.source_path)?;
            let stable_dims = proxy_output_dimensions(preview_proxy, &page.transforms, true);
            let src = if want_draft {
                draft_proxy
            } else {
                preview_proxy
            };
            let rendered = scanner_core::apply_transforms(src, &page.transforms);
            (stable_dims, rendered)
        };
        let color_img = dynamic_to_color_image(&rendered);
        let handle = ctx.load_texture(
            format!("preview_{}", page.id),
            color_img,
            TextureOptions::LINEAR,
        );
        self.preview_cache = Some((
            page.id,
            page.transforms,
            want_draft,
            handle.clone(),
            stable_dims,
        ));
        Some((handle, stable_dims))
    }

    /// Texture without crop applied, used when `crop_mode` is active so user sees full image + crop handles.
    pub(crate) fn ensure_uncropped_texture(
        &mut self,
        ctx: &egui::Context,
        page_idx: usize,
    ) -> Option<(TextureHandle, [u32; 2])> {
        let page = self.session.pages().get(page_idx)?.clone();
        let mut uncropped_t = page.transforms.clone();
        uncropped_t.crop = Default::default();
        if self.dewarp_mode {
            uncropped_t.perspective = Default::default();
        }
        let want_draft = self.is_editing_interactively();

        if let Some((ref cached_id, ref cached_t, cached_draft, ref handle, dims)) =
            self.uncropped_cache
        {
            if cached_id == &page.id && cached_t == &uncropped_t && (!cached_draft || want_draft) {
                return Some((handle.clone(), dims));
            }
        }

        let (stable_dims, rendered) = {
            let (preview_proxy, draft_proxy) =
                self.ensure_preview_sources(&page.id, &page.source_path)?;
            let stable_dims = proxy_output_dimensions(preview_proxy, &uncropped_t, false);
            let src = if want_draft {
                draft_proxy
            } else {
                preview_proxy
            };
            let rendered = scanner_core::apply_transforms(src, &uncropped_t);
            (stable_dims, rendered)
        };
        let color_img = dynamic_to_color_image(&rendered);
        let handle = ctx.load_texture(
            format!("uncrop_{}", page.id),
            color_img,
            TextureOptions::LINEAR,
        );
        self.uncropped_cache = Some((
            page.id,
            uncropped_t,
            want_draft,
            handle.clone(),
            stable_dims,
        ));
        Some((handle, stable_dims))
    }

    pub(crate) fn ensure_thumb_texture(
        &mut self,
        ctx: &egui::Context,
        page_idx: usize,
    ) -> Option<TextureHandle> {
        let page = self.session.pages().get(page_idx)?.clone();
        if let Some((cached_t, handle)) = self.thumb_cache.get(&page.id) {
            if cached_t == &page.transforms || self.is_editing_interactively() {
                return Some(handle.clone());
            }
        }

        let thumb = {
            let thumb_src = self.ensure_thumb_source(&page.id, &page.source_path)?;
            let rendered = scanner_core::apply_transforms(thumb_src, &page.transforms);
            generate_thumbnail(&rendered, 140)
        };
        let color_img = dynamic_to_color_image(&thumb);
        let handle = ctx.load_texture(
            format!("thumb_{}", page.id),
            color_img,
            TextureOptions::LINEAR,
        );
        self.thumb_cache
            .insert(page.id.clone(), (page.transforms, handle.clone()));
        Some(handle)
    }

    pub(crate) fn remove_thumb_from_cache(&mut self, id: &str) {
        self.thumb_cache.remove(id);
        self.thumb_source_cache.remove(id);
        if self
            .preview_source_cache
            .as_ref()
            .is_some_and(|(cid, _, _)| cid == id)
        {
            self.preview_source_cache = None;
        }
    }

    pub(crate) fn clear_texture_caches(&mut self) {
        self.preview_source_cache = None;
        self.thumb_source_cache.clear();
        self.preview_cache = None;
        self.uncropped_cache = None;
        self.thumb_cache.clear();
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        let wants_text = ctx.wants_keyboard_input();

        let (
            ctrl_enter,
            ctrl_o,
            ctrl_s,
            ctrl_f,
            ctrl_z,
            ctrl_shift_z,
            ctrl_y,
            ctrl_plus,
            ctrl_minus,
            ctrl_zero,
        ) = ctx.input(|i| {
            let ctrl = i.modifiers.ctrl || i.modifiers.mac_cmd;
            (
                ctrl && i.key_pressed(egui::Key::Enter),
                ctrl && i.key_pressed(egui::Key::O),
                ctrl && i.key_pressed(egui::Key::S),
                ctrl && i.key_pressed(egui::Key::F),
                ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z),
                ctrl && i.key_pressed(egui::Key::Y),
                ctrl && (i.key_pressed(egui::Key::Equals) || i.key_pressed(egui::Key::Plus)),
                ctrl && i.key_pressed(egui::Key::Minus),
                ctrl && i.key_pressed(egui::Key::Num0),
            )
        });

        if ctrl_enter && !self.is_busy() && self.selected_device_idx.is_some() {
            self.start_scan(ctx);
        } else if ctrl_o && !self.is_busy() {
            self.import_files_dialog();
        } else if ctrl_s && !self.session.is_empty() && !self.is_busy() {
            self.export_pdf_dialog(ctx, self.ocr_result.is_some());
        } else if ctrl_f && self.ocr_result.is_some() {
            self.show_search_bar = !self.show_search_bar;
            if self.show_search_bar {
                self.show_ocr_overlay = true;
            }
        } else if ctrl_shift_z || ctrl_y {
            if !wants_text && !self.is_busy() {
                self.perform_redo();
            }
        } else if ctrl_z {
            if !wants_text && !self.is_busy() {
                self.perform_undo();
            }
        } else if ctrl_plus {
            self.fit_to_view = false;
            self.zoom = (self.zoom * 1.2).min(4.0);
        } else if ctrl_minus {
            self.fit_to_view = false;
            self.zoom = (self.zoom / 1.2).max(0.2);
        } else if ctrl_zero {
            self.fit_to_view = true;
        }

        if wants_text || self.is_busy() {
            return;
        }

        let (rot_ccw, rot_cw, backspace_key, delete_key, esc_key) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::OpenBracket),
                i.key_pressed(egui::Key::CloseBracket),
                i.key_pressed(egui::Key::Backspace),
                i.key_pressed(egui::Key::Delete),
                i.key_pressed(egui::Key::Escape),
            )
        });

        if esc_key {
            self.selected_ocr_block = None;
            self.dragging_ocr_block = None;
            self.crop_mode = false;
            self.dewarp_mode = false;
            self.annotation_tool = AnnotationTool::None;
            self.drawing_annotation = None;
            self.show_search_bar = false;
            return;
        }

        if let Some(page_idx) = self.selected_page {
            if self.show_ocr_overlay {
                if let Some(block_idx) = self.selected_ocr_block {
                    if backspace_key {
                        self.remove_ocr_selection(page_idx, block_idx);
                        return;
                    }
                    if delete_key {
                        self.delete_ocr_element(page_idx, block_idx);
                        return;
                    }
                }
            }
            if rot_ccw {
                self.session.record_undo_point();
                if let Some(p) = self.session.pages_mut().get_mut(page_idx) {
                    p.transforms.rotation = p.transforms.rotation.rotate_ccw();
                }
                let _ = self.session.save_manifest();
                self.invalidate_ocr();
            } else if rot_cw {
                self.session.record_undo_point();
                if let Some(p) = self.session.pages_mut().get_mut(page_idx) {
                    p.transforms.rotation = p.transforms.rotation.rotate_cw();
                }
                let _ = self.session.save_manifest();
                self.invalidate_ocr();
            } else if delete_key || backspace_key {
                if let Some(removed) = self.session.remove_page(page_idx) {
                    self.remove_thumb_from_cache(&removed.id);
                }
                self.invalidate_ocr();
                if self.session.is_empty() {
                    self.selected_page = None;
                } else {
                    self.selected_page = Some(page_idx.min(self.session.len() - 1));
                }
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() && !self.is_busy() {
            let paths: Vec<PathBuf> = dropped.into_iter().filter_map(|f| f.path).collect();
            if !paths.is_empty() {
                self.import_paths(&paths);
            }
        }

        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop_overlay"),
            ));
            let screen_rect = ctx.screen_rect();
            painter.rect_filled(
                screen_rect,
                0.0,
                egui::Color32::from_rgba_unmultiplied(53, 132, 228, 45),
            );
            painter.rect_stroke(
                screen_rect.shrink(12.0),
                12.0,
                egui::Stroke::new(3.0_f32, accent_color(self.dark_mode)),
                egui::StrokeKind::Inside,
            );
            painter.text(
                screen_rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop images or PDF files to import",
                egui::FontId::proportional(22.0),
                egui::Color32::WHITE,
            );
        }
    }

    fn render_top_toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(ref icon) = self.app_icon_tex {
                    ui.image((icon.id(), egui::vec2(22.0, 22.0)));
                }
                ui.label(egui::RichText::new("GNOME Scanner").strong().size(15.0));
                ui.separator();

                // Preset selector
                let preset_label = self
                    .active_preset_idx
                    .and_then(|i| self.presets.get(i))
                    .map(|p| p.name.as_str())
                    .unwrap_or("Presets");
                let mut picked_preset: Option<usize> = None;
                let mut open_presets_mgr = false;
                egui::ComboBox::from_id_salt("preset_combo")
                    .width(135.0)
                    .selected_text(preset_label)
                    .show_ui(ui, |ui| {
                        for (idx, preset) in self.presets.iter().enumerate() {
                            if ui
                                .selectable_label(self.active_preset_idx == Some(idx), &preset.name)
                                .clicked()
                            {
                                picked_preset = Some(idx);
                            }
                        }
                        ui.separator();
                        if ui.button("Manage Presets...").clicked() {
                            open_presets_mgr = true;
                        }
                    });
                if let Some(idx) = picked_preset {
                    self.apply_preset(idx);
                }
                if open_presets_mgr {
                    self.show_presets_dialog = true;
                }

                // Device selector
                let selected_label = self
                    .selected_device_idx
                    .and_then(|i| self.devices.get(i))
                    .map(ScannerDevice::display_name)
                    .unwrap_or_else(|| {
                        if self.is_discovering {
                            "Searching scanners...".to_string()
                        } else {
                            "No scanner detected".to_string()
                        }
                    });

                let mut newly_selected = self.selected_device_idx;
                let combo_resp = egui::ComboBox::from_id_salt("scanner_combo")
                    .width(210.0)
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        for (idx, dev) in self.devices.iter().enumerate() {
                            ui.selectable_value(&mut newly_selected, Some(idx), dev.display_name());
                        }
                    });
                combo_resp
                    .response
                    .on_hover_text(format!("Capabilities: {}", self.capabilities.summary()));
                if newly_selected != self.selected_device_idx {
                    self.selected_device_idx = newly_selected;
                    self.preferred_device_name = newly_selected
                        .and_then(|i| self.devices.get(i))
                        .map(|d| d.name.clone());
                    self.save_current_settings();
                    self.probe_selected_device(ctx, false);
                }

                if ui
                    .add_enabled(!self.is_discovering, egui::Button::new("Refresh"))
                    .on_hover_text("Rescan SANE devices")
                    .clicked()
                {
                    self.refresh_devices(ctx);
                }
                if self.is_discovering {
                    ui.spinner();
                }

                if ui
                    .checkbox(&mut self.include_video_devices, "Webcams")
                    .on_hover_text("Include v4l video capture devices")
                    .changed()
                {
                    self.save_current_settings();
                    self.refresh_devices(ctx);
                }

                if ui
                    .checkbox(&mut self.show_all_backends, "All drivers")
                    .on_hover_text(
                        "Show all SANE driver backends separately (airscan, escl, hpaio, etc.)",
                    )
                    .changed()
                {
                    self.save_current_settings();
                    if !self.all_devices.is_empty() {
                        self.apply_device_list(ctx, true);
                    }
                }

                ui.separator();

                let prev_source = self.selected_source.clone();
                egui::ComboBox::from_id_salt("source_combo")
                    .width(120.0)
                    .selected_text(&self.selected_source)
                    .show_ui(ui, |ui| {
                        for src in &self.capabilities.sources {
                            ui.selectable_value(&mut self.selected_source, src.clone(), src);
                        }
                    });

                let prev_dpi = self.selected_dpi;
                egui::ComboBox::from_id_salt("dpi_combo")
                    .width(74.0)
                    .selected_text(format!("{} DPI", self.selected_dpi))
                    .show_ui(ui, |ui| {
                        for &dpi in &self.capabilities.resolutions {
                            ui.selectable_value(&mut self.selected_dpi, dpi, format!("{dpi} DPI"));
                        }
                    });

                let prev_mode = self.selected_mode.clone();
                egui::ComboBox::from_id_salt("mode_combo")
                    .width(80.0)
                    .selected_text(&self.selected_mode)
                    .show_ui(ui, |ui| {
                        for mode in &self.capabilities.modes {
                            ui.selectable_value(&mut self.selected_mode, mode.clone(), mode);
                        }
                    });

                if self.selected_source != prev_source
                    || self.selected_dpi != prev_dpi
                    || self.selected_mode != prev_mode
                {
                    self.active_preset_idx = None;
                    self.pending_auto_deskew = false;
                    self.pending_auto_crop = false;
                    self.pending_remove_blanks = false;
                    self.pending_filter = None;
                    self.save_current_settings();
                    if self.selected_source != prev_source {
                        self.probe_selected_device_for_source(
                            ctx,
                            Some(self.selected_source.clone()),
                            false,
                        );
                    }
                }

                ui.separator();

                if self.is_scanning {
                    let btn = egui::Button::new(
                        egui::RichText::new("Cancel Scan").color(egui::Color32::WHITE),
                    )
                    .fill(egui::Color32::from_rgb(192, 28, 40));
                    if ui.add(btn).clicked() {
                        self.cancel_active_operation();
                    }
                } else {
                    let scan_label = if self.is_adf_selected() {
                        "Scan ADF"
                    } else {
                        "Scan Page"
                    };
                    let scan_btn = egui::Button::new(
                        egui::RichText::new(scan_label).color(egui::Color32::WHITE),
                    )
                    .fill(accent_color(self.dark_mode));

                    if ui
                        .add_enabled(
                            !self.is_busy() && self.selected_device_idx.is_some(),
                            scan_btn,
                        )
                        .on_hover_text("Ctrl+Enter")
                        .clicked()
                    {
                        self.start_scan(ctx);
                    }
                    if !self.is_adf_selected()
                        && ui
                            .add_enabled(
                                !self.is_busy() && self.selected_device_idx.is_some(),
                                egui::Button::new("Preview"),
                            )
                            .on_hover_text("Fast 75 DPI flatbed preview scan to select a region")
                            .clicked()
                    {
                        self.start_preview_scan(ctx);
                    }
                }

                if ui
                    .add_enabled(!self.is_busy(), egui::Button::new("Import..."))
                    .on_hover_text("Import images or PDFs (Ctrl+O)")
                    .clicked()
                {
                    self.import_files_dialog();
                }

                if ui
                    .add_enabled(
                        self.can_undo() && !self.is_busy(),
                        egui::Button::new("Undo"),
                    )
                    .on_hover_text("Ctrl+Z")
                    .clicked()
                {
                    self.perform_undo();
                }
                if ui
                    .add_enabled(
                        self.can_redo() && !self.is_busy(),
                        egui::Button::new("Redo"),
                    )
                    .on_hover_text("Ctrl+Y / Ctrl+Shift+Z")
                    .clicked()
                {
                    self.perform_redo();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let theme_label = if self.dark_mode { "Light" } else { "Dark" };
                    if ui
                        .button(theme_label)
                        .on_hover_text("Toggle Dark / Light Adwaita theme")
                        .clicked()
                    {
                        self.dark_mode = !self.dark_mode;
                        apply_adwaita_theme(ctx, self.dark_mode);
                        self.save_current_settings();
                    }
                    let panel_label = if self.show_inspector {
                        "Hide Panel"
                    } else {
                        "Show Panel"
                    };
                    if ui
                        .button(panel_label)
                        .on_hover_text("Collapse or expand the right inspector panel")
                        .clicked()
                    {
                        self.show_inspector = !self.show_inspector;
                    }
                    let available_ver = self
                        .update_check
                        .as_ref()
                        .filter(|c| c.update_available && self.update_outcome.is_none())
                        .map(|c| c.latest.version.clone());
                    if let Some(ver) = available_ver {
                        let upd_btn = egui::Button::new(
                            egui::RichText::new(format!("Update v{ver}"))
                                .color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(38, 162, 105));
                        if ui
                            .add(upd_btn)
                            .on_hover_text("New release available on GitHub — click for details")
                            .clicked()
                        {
                            self.show_update_dialog = true;
                        }
                    } else if ui
                        .button(format!("v{CURRENT_VERSION}"))
                        .on_hover_text("Check for updates & release info")
                        .clicked()
                    {
                        self.show_update_dialog = true;
                    }
                });
            });
            ui.add_space(4.0);
        });
    }

    fn render_status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            if let Some(outcome) = self.update_outcome.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(egui::Color32::from_rgb(46, 194, 126), &outcome.message);
                    if outcome.installed_in_place
                        && outcome.restart_executable.is_some()
                        && ui
                            .small_button("Restart Now")
                            .on_hover_text("Launch the updated executable")
                            .clicked()
                    {
                        self.restart_application(ctx);
                    }
                    if ui.small_button("Dismiss").clicked() {
                        self.update_outcome = None;
                    }
                });
                ui.separator();
            } else if self.has_visible_update() {
                if let Some(check) = self.update_check.clone() {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            egui::Color32::from_rgb(46, 194, 126),
                            format!(
                                "Update available: v{} (current v{})",
                                check.latest.version, check.current_version
                            ),
                        );
                        let action_label = if check.install_method.supports_in_place_update() {
                            "Update Now"
                        } else if has_auto_installer(
                            check.install_method,
                            Some(&self.update_package_manager),
                        ) {
                            "Install Update"
                        } else {
                            "Download Package"
                        };
                        if ui
                            .add_enabled(
                                !self.is_updating && check.recommended_asset.is_some(),
                                egui::Button::new(action_label).small(),
                            )
                            .clicked()
                        {
                            self.start_install_update(ctx);
                        }
                        if ui.small_button("Details").clicked() {
                            self.show_update_dialog = true;
                        }
                        if ui.small_button("Skip").clicked() {
                            self.skipped_update_version = Some(check.latest.version.clone());
                            self.save_current_settings();
                        }
                        if ui.small_button("Dismiss").clicked() {
                            self.update_banner_dismissed = true;
                        }
                    });
                    ui.separator();
                }
            }

            if let Some(err) = self.error_banner.clone() {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(246, 97, 81),
                        format!("Error: {err}"),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Dismiss").clicked() {
                            self.error_banner = None;
                        }
                    });
                });
                ui.separator();
            }

            ui.horizontal(|ui| {
                if self.is_busy() || self.is_discovering || self.is_probing_capabilities {
                    ui.spinner();
                }
                ui.label(&self.status_message);

                if self.is_scanning {
                    let frac = self.scan_progress.unwrap_or_else(|| {
                        let t = ctx.input(|i| i.time) as f32;
                        0.15 + 0.70 * (0.5 + 0.5 * (t * 2.4).sin())
                    });
                    let mut bar = egui::ProgressBar::new(frac)
                        .desired_width(140.0)
                        .animate(true);
                    if self.scan_progress.is_some() {
                        bar = bar.show_percentage();
                    }
                    ui.add(bar);
                } else if self.is_discovering {
                    ctx.request_repaint_after(Duration::from_millis(80));
                    let t = ctx.input(|i| i.time) as f32;
                    let pulse = 0.15 + 0.70 * (0.5 + 0.5 * (t * 2.2).sin());
                    ui.add(
                        egui::ProgressBar::new(pulse)
                            .desired_width(150.0)
                            .text("Searching...")
                            .animate(true),
                    );
                } else if self.is_probing_capabilities {
                    ctx.request_repaint_after(Duration::from_millis(80));
                    let t = ctx.input(|i| i.time) as f32;
                    let pulse = 0.15 + 0.70 * (0.5 + 0.5 * (t * 2.2).sin());
                    ui.add(
                        egui::ProgressBar::new(pulse)
                            .desired_width(150.0)
                            .text("Reading options...")
                            .animate(true),
                    );
                }

                if let Some(idx) = self.selected_page {
                    if let Some(page) = self.session.pages().get(idx) {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.small(format!(
                                "Page {} of {} | {} DPI | Rot {}°",
                                idx + 1,
                                self.session.len(),
                                page.dpi,
                                page.transforms.rotation.degrees()
                            ));
                        });
                    }
                }
            });
        });
    }

    fn render_update_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_update_dialog {
            return;
        }
        let mut open = self.show_update_dialog;
        let mut check_now = false;
        let mut install_now = false;
        let mut restart_now = false;
        let mut open_url: Option<String> = None;

        egui::Window::new("Software Updates")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(480.0)
            .show(ctx, |ui| {
                let install_label = self
                    .update_check
                    .as_ref()
                    .map(|c| c.install_method.label())
                    .unwrap_or_else(|| detect_install_method().label());
                ui.label(format!("Current version: v{CURRENT_VERSION}"));
                ui.small(format!("Detected install method: {install_label}"));
                ui.add_space(6.0);

                if ui
                    .checkbox(
                        &mut self.auto_check_updates,
                        "Automatically check GitHub Releases on startup",
                    )
                    .changed()
                {
                    self.save_current_settings();
                }

                let method = self
                    .update_check
                    .as_ref()
                    .map(|c| c.install_method)
                    .unwrap_or_else(detect_install_method);
                let choices = available_package_managers(method);
                if !choices.is_empty() {
                    ui.add_space(4.0);
                    let mut selected = self.update_package_manager.clone();
                    if !choices.iter().any(|(id, _)| *id == selected) {
                        selected = "auto".to_string();
                    }
                    let selected_label = choices
                        .iter()
                        .find(|(id, _)| *id == selected)
                        .map(|(_, label)| *label)
                        .unwrap_or("Auto (Recommended)");
                    ui.horizontal(|ui| {
                        ui.label("Package manager:");
                        egui::ComboBox::from_id_salt("update_pkg_mgr_combo")
                            .selected_text(selected_label)
                            .show_ui(ui, |ui| {
                                for (id, label) in &choices {
                                    ui.selectable_value(&mut selected, (*id).to_string(), *label);
                                }
                            });
                    });
                    if selected != self.update_package_manager {
                        self.update_package_manager = selected;
                        self.save_current_settings();
                    }
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.is_checking_updates && !self.is_updating,
                            egui::Button::new("Check Now"),
                        )
                        .clicked()
                    {
                        check_now = true;
                    }
                    if self.is_checking_updates || self.is_updating {
                        ui.spinner();
                        ui.label(&self.status_message);
                    }
                });

                ui.separator();

                if let Some(ref outcome) = self.update_outcome {
                    ui.colored_label(egui::Color32::from_rgb(46, 194, 126), &outcome.message);
                    if outcome.installed_in_place && outcome.restart_executable.is_some() {
                        ui.add_space(6.0);
                        if ui.button("Restart Now").clicked() {
                            restart_now = true;
                        }
                    }
                } else if let Some(ref check) = self.update_check {
                    if check.update_available {
                        ui.colored_label(
                            egui::Color32::from_rgb(46, 194, 126),
                            format!(
                                "New release available: v{} ({})",
                                check.latest.version, check.latest.tag_name
                            ),
                        );
                        if let Some(ref asset) = check.recommended_asset {
                            ui.small(format!(
                                "Package: {} ({:.1} MB)",
                                asset.name,
                                asset.size as f64 / (1024.0 * 1024.0)
                            ));
                        }
                        if !check.latest.body.trim().is_empty() {
                            ui.add_space(6.0);
                            ui.strong("Release Notes");
                            egui::ScrollArea::vertical()
                                .max_height(180.0)
                                .show(ui, |ui| {
                                    ui.label(&check.latest.body);
                                });
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let label = if check.install_method.supports_in_place_update() {
                                "Update Now"
                            } else if has_auto_installer(
                                check.install_method,
                                Some(&self.update_package_manager),
                            ) {
                                "Install Update"
                            } else {
                                "Download Package"
                            };
                            if ui
                                .add_enabled(
                                    !self.is_updating && check.recommended_asset.is_some(),
                                    egui::Button::new(label),
                                )
                                .clicked()
                            {
                                install_now = true;
                            }
                            if ui.button("Open GitHub Releases").clicked() {
                                open_url = Some(check.latest.html_url.clone());
                            }
                        });
                    } else {
                        ui.label(format!(
                            "You are up to date (latest: v{}).",
                            check.latest.version
                        ));
                        if ui.button("Open GitHub Releases").clicked() {
                            open_url = Some(check.latest.html_url.clone());
                        }
                    }
                } else {
                    ui.small("Click Check Now to query GitHub Releases.");
                    if ui.button("Open GitHub Releases").clicked() {
                        open_url = Some(format!(
                            "https://github.com/{}/releases",
                            scanner_core::target_github_repo()
                        ));
                    }
                }
            });

        self.show_update_dialog = open;
        if check_now {
            self.check_for_updates_async(ctx, false);
        }
        if install_now {
            self.start_install_update(ctx);
        }
        if restart_now {
            self.restart_application(ctx);
        }
        if let Some(url) = open_url {
            Self::open_url_in_browser(&url);
        }
    }
}

impl eframe::App for ScannerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let captured = ctx.input(|i| {
            i.events.iter().find_map(|ev| {
                if let egui::Event::Screenshot { image, .. } = ev {
                    Some(std::sync::Arc::clone(image))
                } else {
                    None
                }
            })
        });
        if let (Some(img), Some(ref mut demo)) = (captured, self.demo_capture_state.as_mut()) {
            let names = [
                "main-workspace-dark.png",
                "ocr-overlay-dark.png",
                "crop-and-export-dark.png",
                "light-theme-ocr.png",
            ];
            if let Some(name) = names.get(demo.stage) {
                let raw: Vec<u8> = img
                    .pixels
                    .iter()
                    .flat_map(|c| [c.r(), c.g(), c.b(), c.a()])
                    .collect();
                if let Some(rgba) =
                    image::RgbaImage::from_raw(img.width() as u32, img.height() as u32, raw)
                {
                    let _ = rgba.save(demo.out_dir.join(name));
                }
            }
            demo.stage += 1;
            demo.frame_wait = 10;
            demo.screenshot_requested = false;
            match demo.stage {
                1 => {
                    self.dark_mode = true;
                    apply_adwaita_theme(ctx, true);
                    self.inspector_tab = InspectorTab::Ocr;
                    self.show_ocr_overlay = true;
                    self.selected_ocr_block = Some(2);
                    self.crop_mode = false;
                    self.status_message =
                        "Docling OCR complete: 2 page(s), 10 text region(s)".to_string();
                }
                2 => {
                    self.dark_mode = true;
                    apply_adwaita_theme(ctx, true);
                    self.inspector_tab = InspectorTab::Export;
                    self.show_ocr_overlay = false;
                    self.selected_ocr_block = None;
                    self.crop_mode = true;
                    if let Some(p) = self.session.pages_mut().get_mut(0) {
                        p.transforms.crop = scanner_core::CropRect {
                            left: 0.04,
                            top: 0.03,
                            right: 0.04,
                            bottom: 0.04,
                        };
                    }
                    self.status_message = "Adjust crop handles on Page 1".to_string();
                }
                3 => {
                    self.dark_mode = false;
                    apply_adwaita_theme(ctx, false);
                    if let Some(p) = self.session.pages_mut().get_mut(0) {
                        p.transforms.crop = scanner_core::CropRect::default();
                    }
                    self.crop_mode = false;
                    self.inspector_tab = InspectorTab::Ocr;
                    self.show_ocr_overlay = true;
                    self.selected_ocr_block = Some(0);
                    self.status_message = "Docling OCR ready · Light Adwaita theme".to_string();
                }
                _ => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        self.poll_events(ctx);
        self.handle_keyboard_shortcuts(ctx);
        self.render_top_toolbar(ctx);
        self.render_status_bar(ctx);
        ui_sidebar::render(self, ctx);
        self.is_dragging_slider = false;
        ui_inspector::render(self, ctx);
        ui_canvas::render(self, ctx);
        self.render_update_dialog(ctx);
        ui_dialogs::render_all(self, ctx);
        self.handle_dropped_files(ctx);

        if let Some(ref mut demo) = self.demo_capture_state {
            if !demo.screenshot_requested {
                if demo.frame_wait > 0 {
                    demo.frame_wait -= 1;
                } else {
                    demo.screenshot_requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                        egui::UserData::default(),
                    ));
                }
            }
            ctx.request_repaint();
        }
    }
}

fn resize_proxy_if_needed(img: &DynamicImage, max_dim: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w > max_dim || h > max_dim {
        img.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        img.clone()
    }
}

fn proxy_output_dimensions(
    src: &DynamicImage,
    transforms: &PageTransforms,
    include_crop: bool,
) -> [u32; 2] {
    let (sw, sh) = src.dimensions();
    let (rw, rh) = match transforms.rotation {
        Rotation::Deg0 | Rotation::Deg180 => (sw, sh),
        Rotation::Deg90 | Rotation::Deg270 => (sh, sw),
    };
    if !include_crop {
        return [rw.max(1), rh.max(1)];
    }
    let crop = transforms.crop.clamped();
    if crop.is_identity() {
        return [rw.max(1), rh.max(1)];
    }
    let x = ((crop.left * rw as f32).round() as u32).min(rw.saturating_sub(1));
    let y = ((crop.top * rh as f32).round() as u32).min(rh.saturating_sub(1));
    let right_px = (crop.right * rw as f32).round() as u32;
    let bottom_px = (crop.bottom * rh as f32).round() as u32;
    let cw = rw.saturating_sub(x).saturating_sub(right_px).max(1);
    let ch = rh.saturating_sub(y).saturating_sub(bottom_px).max(1);
    [cw, ch]
}

fn dynamic_to_color_image(img: &DynamicImage) -> ColorImage {
    match img {
        DynamicImage::ImageRgb8(rgb) => {
            ColorImage::from_rgb([rgb.width() as usize, rgb.height() as usize], rgb.as_raw())
        }
        DynamicImage::ImageRgba8(rgba) => ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            rgba.as_raw(),
        ),
        _ => {
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
        }
    }
}
