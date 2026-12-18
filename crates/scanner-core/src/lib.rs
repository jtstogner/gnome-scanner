pub mod config;
pub mod document;
pub mod error;
pub mod imaging;
pub mod integrations;
pub mod ocr;
pub mod pdf_export;
pub mod pdf_import;
pub mod sane_ffi;
pub mod scanner;
pub mod updater;

pub use config::{
    default_documents_folder, default_images_folder, default_scan_presets, load_settings,
    save_settings, settings_path, suggest_export_filename, today_date_string, unique_path_in_dir,
    AppSettings, ScanPreset,
};
pub use document::{DocumentSession, ScannedPage};
pub use error::{Result, ScannerError};
pub use imaging::{
    apply_annotations, apply_bleed_through, apply_content_patches, apply_despeckle,
    apply_perspective_dewarp, apply_rotation_and_deskew, apply_stamps, apply_transforms,
    detect_auto_crop, estimate_skew_angle, export_image, generate_thumbnail, is_blank_page,
    non_white_ink_ratio, open_image, rasterize_signature_strokes, rotate_arbitrary,
    split_image_vertically, AnnotationKind, ColorFilter, ContentPatch, CropRect, ImageExportFormat,
    PageAnnotation, PageStamp, PageTransforms, PerspectiveQuad, Rotation, StampKind,
};
pub use integrations::{
    compose_email_with_attachment, export_to_watch_folder, list_printers,
    normalize_paperless_endpoint, print_pdf, upload_to_paperless_ngx,
};
pub use ocr::{
    check_worker, detect_pii_in_text, export_docx_from_markdown, export_html, export_json,
    export_markdown, export_plain_text, export_tables_csv, export_tables_xlsx,
    extract_markdown_tables, find_pii_blocks, infer_smart_metadata_from_ocr,
    resolve_setup_ocr_script, run_ocr, run_ocr_cancellable, run_setup_ocr_script,
    shutdown_warm_ocr_worker, OcrEngine, OcrPage, OcrProgress, OcrRequestOptions, OcrResult,
    OcrTextBlock, PiiKind, SmartMetadata, WorkerStatus,
};
pub use pdf_export::{
    export_pdf, export_searchable_pdf, PdfExportOptions, PdfPageSize, RenderedPage,
};
pub use pdf_import::import_pdf_pages;
pub use scanner::{
    active_scanner_backend, airscan_slot_alternates, backend_priority, build_scan_args,
    check_cached_devices, deduplicate_devices, device_identity_key, extract_device_ip,
    is_network_scanner_reachable, list_devices, parse_capabilities, parse_device_list,
    parse_scanimage_progress, probe_capabilities, probe_capabilities_for_source,
    probe_capabilities_for_source_resolved, scan_adf_batch, scan_adf_batch_cancellable,
    scan_adf_batch_with_decoded, scan_adf_batch_with_progress, scan_single,
    scan_single_cancellable, scan_single_with_decoded, scan_single_with_progress, ScanJobConfig,
    ScanProgress, ScanRegionMm, ScannerCapabilities, ScannerDevice,
};
pub use updater::{
    atomic_replace_executable, available_package_managers, build_package_install_plan,
    check_for_updates, compute_file_sha256, detect_install_method, download_and_apply_update,
    download_and_apply_update_with_installer, fetch_latest_release, has_auto_installer,
    is_newer_version, parse_sha256_sums, parse_version, relaunch_updated_executable,
    resolve_restart_executable, select_release_asset, strip_deleted_exe_suffix, target_github_repo,
    verify_file_checksum, InstallMethod, PackageInstallPlan, ReleaseAsset, ReleaseInfo,
    UpdateCheckResult, UpdateInstallOutcome, CURRENT_VERSION, DEFAULT_GITHUB_REPO,
};
