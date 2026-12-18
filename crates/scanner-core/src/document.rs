use crate::error::{Result, ScannerError};
use crate::imaging::{
    apply_transforms, export_image, is_blank_page, split_image_vertically, ImageExportFormat,
    PageTransforms, StampKind,
};
use crate::ocr::OcrResult;
use crate::pdf_import::import_pdf_pages;
use image::DynamicImage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use tempfile::TempDir;
use uuid::Uuid;

const MAX_UNDO_HISTORY: usize = 40;

/// A single scanned or imported page inside a `DocumentSession`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScannedPage {
    pub id: String,
    pub source_path: PathBuf,
    pub dpi: u32,
    pub transforms: PageTransforms,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionManifest {
    page_counter: usize,
    pages: Vec<ScannedPage>,
}

enum SessionStorage {
    Ephemeral(TempDir),
    Persistent(PathBuf),
}

impl SessionStorage {
    fn path(&self) -> &Path {
        match self {
            Self::Ephemeral(dir) => dir.path(),
            Self::Persistent(dir) => dir.as_path(),
        }
    }
}

/// Manages a multi-page scanning session with optional disk persistence and undo/redo history.
pub struct DocumentSession {
    storage: SessionStorage,
    pages: Vec<ScannedPage>,
    page_counter: usize,
    undo_stack: Vec<Vec<ScannedPage>>,
    redo_stack: Vec<Vec<ScannedPage>>,
}

impl DocumentSession {
    pub fn new() -> Result<Self> {
        let work_dir = tempfile::Builder::new()
            .prefix("gnome-scanner-")
            .tempdir()?;
        Ok(Self {
            storage: SessionStorage::Ephemeral(work_dir),
            pages: Vec::new(),
            page_counter: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    /// Opens or creates a persistent session directory with `session.json` recovery.
    pub fn open_or_create_persistent(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let manifest_path = dir.join("session.json");
        let (pages, page_counter) = if manifest_path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&manifest_path) {
                if let Ok(manifest) = serde_json::from_str::<SessionManifest>(&raw) {
                    let valid_pages = manifest
                        .pages
                        .into_iter()
                        .filter(|p| p.source_path.is_file())
                        .collect::<Vec<_>>();
                    let counter = manifest.page_counter.max(valid_pages.len());
                    (valid_pages, counter)
                } else {
                    (Vec::new(), 0)
                }
            } else {
                (Vec::new(), 0)
            }
        } else {
            (Vec::new(), 0)
        };

        Ok(Self {
            storage: SessionStorage::Persistent(dir),
            pages,
            page_counter,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    /// Saves `session.json` when using persistent storage (no-op for ephemeral sessions).
    pub fn save_manifest(&self) -> Result<()> {
        let SessionStorage::Persistent(ref dir) = self.storage else {
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        let manifest = SessionManifest {
            page_counter: self.page_counter,
            pages: self.pages.clone(),
        };
        let json = serde_json::to_string_pretty(&manifest)?;
        std::fs::write(dir.join("session.json"), json)?;
        Ok(())
    }

    pub fn work_dir(&self) -> &Path {
        self.storage.path()
    }

    pub fn pages(&self) -> &[ScannedPage] {
        &self.pages
    }

    pub fn pages_mut(&mut self) -> &mut Vec<ScannedPage> {
        &mut self.pages
    }

    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    pub fn len(&self) -> usize {
        self.pages.len()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Captures the current page list onto the undo stack and clears redo history.
    pub fn record_undo_point(&mut self) {
        if self
            .undo_stack
            .last()
            .is_some_and(|last| last == &self.pages)
        {
            return;
        }
        self.undo_stack.push(self.pages.clone());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.pages.clone());
        self.pages = prev;
        let _ = self.save_manifest();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.pages.clone());
        self.pages = next;
        let _ = self.save_manifest();
        true
    }

    /// Allocates a fresh destination path inside the session's workspace.
    pub fn allocate_scan_path(&mut self, ext: &str) -> PathBuf {
        self.page_counter += 1;
        let id = Uuid::new_v4();
        self.storage
            .path()
            .join(format!("scan_{:04}_{}.{}", self.page_counter, id, ext))
    }

    /// Allocates a subdirectory for ADF batch scans.
    pub fn allocate_batch_dir(&mut self) -> Result<PathBuf> {
        let dir = self
            .storage
            .path()
            .join(format!("batch_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Registers an already-created image file (e.g. from `scanimage`) as a page.
    pub fn add_page_from_file(
        &mut self,
        source_path: PathBuf,
        dpi: u32,
        label: Option<String>,
    ) -> Result<usize> {
        if !source_path.exists() {
            return Err(ScannerError::InvalidDocument(format!(
                "Image file does not exist: {}",
                source_path.display()
            )));
        }
        self.record_undo_point();
        let idx = self.pages.len();
        let label = label.unwrap_or_else(|| format!("Page {}", idx + 1));
        self.pages.push(ScannedPage {
            id: Uuid::new_v4().to_string(),
            source_path,
            dpi: dpi.max(50),
            transforms: PageTransforms::default(),
            label,
        });
        let _ = self.save_manifest();
        Ok(idx)
    }

    /// Copies external image files into the managed session directory and appends them.
    pub fn import_files(&mut self, paths: &[PathBuf], default_dpi: u32) -> Result<Vec<usize>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        self.record_undo_point();
        let mut added = Vec::with_capacity(paths.len());
        for src in paths {
            let ext = src
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png")
                .to_lowercase();
            let dest = self.allocate_scan_path(&ext);
            std::fs::copy(src, &dest)?;
            let label = src
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string());
            let idx = self.pages.len();
            self.pages.push(ScannedPage {
                id: Uuid::new_v4().to_string(),
                source_path: dest,
                dpi: default_dpi.max(50),
                transforms: PageTransforms::default(),
                label: label.unwrap_or_else(|| format!("Page {}", idx + 1)),
            });
            added.push(idx);
        }
        let _ = self.save_manifest();
        Ok(added)
    }

    /// Renders an existing PDF file into PNG pages and imports them into the session.
    pub fn import_pdf(&mut self, pdf_path: &Path, dpi: u32) -> Result<Vec<usize>> {
        let render_dir = self
            .storage
            .path()
            .join(format!("pdf_import_{}", Uuid::new_v4()));
        let pngs = import_pdf_pages(pdf_path, &render_dir, dpi)?;
        let stem = pdf_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("PDF");

        self.record_undo_point();
        let mut added = Vec::with_capacity(pngs.len());
        for (i, png_path) in pngs.into_iter().enumerate() {
            let idx = self.pages.len();
            self.pages.push(ScannedPage {
                id: Uuid::new_v4().to_string(),
                source_path: png_path,
                dpi: dpi.clamp(72, 600),
                transforms: PageTransforms::default(),
                label: format!("{stem} p.{}", i + 1),
            });
            added.push(idx);
        }
        let _ = self.save_manifest();
        Ok(added)
    }

    pub fn move_up(&mut self, index: usize) -> Option<usize> {
        if index > 0 && index < self.pages.len() {
            self.record_undo_point();
            self.pages.swap(index, index - 1);
            let _ = self.save_manifest();
            Some(index - 1)
        } else {
            None
        }
    }

    pub fn move_down(&mut self, index: usize) -> Option<usize> {
        if index + 1 < self.pages.len() {
            self.record_undo_point();
            self.pages.swap(index, index + 1);
            let _ = self.save_manifest();
            Some(index + 1)
        } else {
            None
        }
    }

    pub fn move_page(&mut self, from: usize, to: usize) -> bool {
        if from >= self.pages.len() || to >= self.pages.len() || from == to {
            return false;
        }
        self.record_undo_point();
        let page = self.pages.remove(from);
        self.pages.insert(to, page);
        let _ = self.save_manifest();
        true
    }

    pub fn remove_page(&mut self, index: usize) -> Option<ScannedPage> {
        if index < self.pages.len() {
            self.record_undo_point();
            let removed = self.pages.remove(index);
            let _ = self.save_manifest();
            Some(removed)
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        if !self.pages.is_empty() {
            self.record_undo_point();
            self.pages.clear();
            let _ = self.save_manifest();
        }
    }

    /// Removes pages detected as blank (ink ratio below `max_ink_ratio`). Returns removed count.
    pub fn remove_blank_pages(&mut self, max_ink_ratio: f32) -> Result<usize> {
        if self.pages.is_empty() {
            return Ok(0);
        }
        let mut keep = Vec::with_capacity(self.pages.len());
        let mut removed = 0usize;
        for (idx, page) in self.pages.iter().enumerate() {
            let rendered = self.render_page(idx)?;
            if is_blank_page(&rendered, max_ink_ratio) {
                removed += 1;
            } else {
                keep.push(page.clone());
            }
        }
        if removed > 0 {
            self.record_undo_point();
            self.pages = keep;
            let _ = self.save_manifest();
        }
        Ok(removed)
    }

    /// Groups contiguous non-blank page indices into batches, splitting on blank separator pages.
    pub fn split_batches_by_blank_pages(&self, max_ink_ratio: f32) -> Result<Vec<Vec<usize>>> {
        let mut batches: Vec<Vec<usize>> = Vec::new();
        let mut current: Vec<usize> = Vec::new();

        for idx in 0..self.pages.len() {
            let rendered = self.render_page(idx)?;
            if is_blank_page(&rendered, max_ink_ratio) {
                if !current.is_empty() {
                    batches.push(std::mem::take(&mut current));
                }
            } else {
                current.push(idx);
            }
        }
        if !current.is_empty() {
            batches.push(current);
        }
        Ok(batches)
    }

    /// Groups page indices into fixed-size batches of `pages_per_doc` pages each.
    pub fn split_batches_by_fixed_count(&self, pages_per_doc: usize) -> Vec<Vec<usize>> {
        let chunk = pages_per_doc.max(1);
        (0..self.pages.len())
            .collect::<Vec<_>>()
            .chunks(chunk)
            .map(|c| c.to_vec())
            .collect()
    }

    /// Interleaves front pages (`0..front_count`) with back pages (`front_count..len`).
    /// When `reverse_backs` is `true`, back pages are paired in reverse order (standard single-sided ADF flip).
    pub fn interleave_duplex(&mut self, front_count: usize, reverse_backs: bool) -> bool {
        if front_count == 0 || front_count >= self.pages.len() {
            return false;
        }
        self.record_undo_point();
        let fronts: Vec<ScannedPage> = self.pages[..front_count].to_vec();
        let mut backs: Vec<ScannedPage> = self.pages[front_count..].to_vec();
        if reverse_backs {
            backs.reverse();
        }
        let mut merged = Vec::with_capacity(self.pages.len());
        let max_len = fronts.len().max(backs.len());
        for i in 0..max_len {
            if let Some(f) = fronts.get(i) {
                merged.push(f.clone());
            }
            if let Some(b) = backs.get(i) {
                merged.push(b.clone());
            }
        }
        self.pages = merged;
        let _ = self.save_manifest();
        true
    }

    /// Copies the transform settings from `source_index` to all pages.
    pub fn apply_transforms_to_all(&mut self, source_index: usize) -> bool {
        let Some(transforms) = self.pages.get(source_index).map(|p| p.transforms.clone()) else {
            return false;
        };
        self.record_undo_point();
        for page in &mut self.pages {
            page.transforms = transforms.clone();
        }
        let _ = self.save_manifest();
        true
    }

    /// Loads and renders a page with its non-destructive transforms applied.
    pub fn render_page(&self, index: usize) -> Result<DynamicImage> {
        let page = self.pages.get(index).ok_or_else(|| {
            ScannerError::InvalidDocument(format!("Page index {index} out of bounds"))
        })?;
        let raw = crate::imaging::open_image(&page.source_path)?;
        Ok(apply_transforms(&raw, &page.transforms))
    }

    /// Renders all pages sequentially or in parallel according to page count.
    pub fn render_all(&self) -> Result<Vec<(DynamicImage, u32)>> {
        let indices: Vec<usize> = (0..self.pages.len()).collect();
        self.render_pages(&indices)
    }

    /// Renders a chosen subset of page indices in parallel while preserving exact output order.
    pub fn render_pages(&self, indices: &[usize]) -> Result<Vec<(DynamicImage, u32)>> {
        if indices.is_empty() {
            return Ok(Vec::new());
        }
        if indices.len() == 1 {
            let idx = indices[0];
            let dpi = self.pages.get(idx).map(|p| p.dpi).ok_or_else(|| {
                ScannerError::InvalidDocument(format!("Page index {idx} out of bounds"))
            })?;
            return Ok(vec![(self.render_page(idx)?, dpi)]);
        }

        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .min(indices.len())
            .min(8);
        type RenderedSlot = Option<Result<(DynamicImage, u32)>>;
        let next_slot = AtomicUsize::new(0);
        let slots: Mutex<Vec<RenderedSlot>> =
            Mutex::new((0..indices.len()).map(|_| None).collect());

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let pos = next_slot.fetch_add(1, Ordering::Relaxed);
                    if pos >= indices.len() {
                        break;
                    }
                    let page_idx = indices[pos];
                    let res = self
                        .render_page(page_idx)
                        .map(|img| (img, self.pages[page_idx].dpi));
                    if let Ok(mut guard) = slots.lock() {
                        guard[pos] = Some(res);
                    }
                });
            }
        });

        let mut guard = slots
            .into_inner()
            .map_err(|_| ScannerError::InvalidDocument("Render lock poisoned".into()))?;
        let mut out = Vec::with_capacity(indices.len());
        for slot in guard.drain(..) {
            match slot {
                Some(Ok(item)) => out.push(item),
                Some(Err(err)) => return Err(err),
                None => {
                    return Err(ScannerError::InvalidDocument(
                        "Parallel page render terminated early".into(),
                    ))
                }
            }
        }
        Ok(out)
    }

    /// Bakes current transforms on page `index` and splits it vertically into two sequential pages.
    pub fn split_page_vertically(
        &mut self,
        index: usize,
        split_ratio: f32,
    ) -> Result<(usize, usize)> {
        let orig = self.pages.get(index).cloned().ok_or_else(|| {
            ScannerError::InvalidDocument(format!("Page index {index} out of bounds"))
        })?;
        let rendered = self.render_page(index)?;
        let (left_img, right_img) = split_image_vertically(&rendered, split_ratio);

        let left_path = self.allocate_scan_path("png");
        let right_path = self.allocate_scan_path("png");
        export_image(&left_img, &left_path, ImageExportFormat::Png, 95)?;
        export_image(&right_img, &right_path, ImageExportFormat::Png, 95)?;

        self.record_undo_point();
        let left_page = ScannedPage {
            id: Uuid::new_v4().to_string(),
            source_path: left_path,
            dpi: orig.dpi,
            transforms: PageTransforms::default(),
            label: format!("{} (Left)", orig.label),
        };
        let right_page = ScannedPage {
            id: Uuid::new_v4().to_string(),
            source_path: right_path,
            dpi: orig.dpi,
            transforms: PageTransforms::default(),
            label: format!("{} (Right)", orig.label),
        };
        self.pages.splice(index..=index, [left_page, right_page]);
        let _ = self.save_manifest();
        Ok((index, index + 1))
    }

    /// Exports the full working session (images, stamps, `session.json`, optional `ocr.json`) to `dest_dir`.
    pub fn export_session_bundle(&self, dest_dir: &Path, ocr: Option<&OcrResult>) -> Result<()> {
        if self.pages.is_empty() {
            return Err(ScannerError::InvalidDocument(
                "No pages in current session to save".to_string(),
            ));
        }
        std::fs::create_dir_all(dest_dir)?;
        let pages_dir = dest_dir.join("pages");
        std::fs::create_dir_all(&pages_dir)?;

        let mut exported_pages = Vec::with_capacity(self.pages.len());
        let mut stamp_counter = 0usize;

        for (i, page) in self.pages.iter().enumerate() {
            let ext = page
                .source_path
                .extension()
                .and_then(|e| e.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("png");
            let rel_page_name = format!("page_{:04}_{}.{}", i + 1, page.id, ext);
            let dst_img = pages_dir.join(&rel_page_name);
            std::fs::copy(&page.source_path, &dst_img)?;

            let mut cloned = page.clone();
            cloned.source_path = PathBuf::from("pages").join(rel_page_name);

            for stamp in &mut cloned.transforms.stamps {
                if let StampKind::Image { ref mut path } = stamp.kind {
                    if path.is_file() {
                        let stamps_dir = dest_dir.join("stamps");
                        std::fs::create_dir_all(&stamps_dir)?;
                        let fname = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("stamp.png");
                        stamp_counter += 1;
                        let rel_stamp = format!("stamp_{:03}_{fname}", stamp_counter);
                        std::fs::copy(&*path, stamps_dir.join(&rel_stamp))?;
                        *path = PathBuf::from("stamps").join(rel_stamp);
                    }
                }
            }
            exported_pages.push(cloned);
        }

        let manifest = SessionManifest {
            page_counter: self.page_counter,
            pages: exported_pages,
        };
        std::fs::write(
            dest_dir.join("session.json"),
            serde_json::to_string_pretty(&manifest)?,
        )?;
        if let Some(ocr_res) = ocr {
            std::fs::write(
                dest_dir.join("ocr.json"),
                serde_json::to_string_pretty(ocr_res)?,
            )?;
        }
        Ok(())
    }

    /// Imports a saved `.gscan` session bundle directory into a fresh `DocumentSession` + optional OCR.
    pub fn import_session_bundle(src_dir: &Path) -> Result<(Self, Option<OcrResult>)> {
        let manifest_path = src_dir.join("session.json");
        if !manifest_path.is_file() {
            return Err(ScannerError::InvalidDocument(format!(
                "No session.json found in {}",
                src_dir.display()
            )));
        }
        let raw = std::fs::read_to_string(&manifest_path)?;
        let manifest: SessionManifest = serde_json::from_str(&raw)?;

        let mut session = Self::new()?;
        session.page_counter = manifest.page_counter;

        for mut page in manifest.pages {
            let src_img = if page.source_path.is_relative() {
                src_dir.join(&page.source_path)
            } else {
                page.source_path.clone()
            };
            if !src_img.is_file() {
                continue;
            }
            let ext = src_img
                .extension()
                .and_then(|e| e.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("png");
            let dest_img = session.allocate_scan_path(ext);
            std::fs::copy(&src_img, &dest_img)?;
            page.source_path = dest_img;

            for stamp in &mut page.transforms.stamps {
                if let StampKind::Image { ref mut path } = stamp.kind {
                    let src_stamp = if path.is_relative() {
                        src_dir.join(&*path)
                    } else {
                        path.clone()
                    };
                    if src_stamp.is_file() {
                        let stamps_dir = session.work_dir().join("stamps");
                        std::fs::create_dir_all(&stamps_dir)?;
                        let fname = src_stamp
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("stamp.png");
                        let dest_stamp = stamps_dir.join(format!("{}_{fname}", Uuid::new_v4()));
                        std::fs::copy(&src_stamp, &dest_stamp)?;
                        *path = dest_stamp;
                    }
                }
            }
            session.pages.push(page);
        }

        if session.pages.is_empty() {
            return Err(ScannerError::InvalidDocument(format!(
                "No readable page images found in {}",
                src_dir.display()
            )));
        }

        let ocr = {
            let ocr_path = src_dir.join("ocr.json");
            if ocr_path.is_file() {
                std::fs::read_to_string(&ocr_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<OcrResult>(&s).ok())
                    .map(|mut o| {
                        o.ensure_block_ids();
                        o
                    })
            } else {
                None
            }
        };

        Ok((session, ocr))
    }

    /// Exports all pages as numbered image files inside `output_dir`.
    pub fn export_all_images(
        &self,
        output_dir: &Path,
        prefix: &str,
        format: ImageExportFormat,
        jpeg_quality: u8,
    ) -> Result<Vec<PathBuf>> {
        if self.pages.is_empty() {
            return Err(ScannerError::InvalidDocument(
                "No pages in document to export".to_string(),
            ));
        }
        std::fs::create_dir_all(output_dir)?;
        let mut paths = Vec::with_capacity(self.pages.len());
        for i in 0..self.pages.len() {
            let rendered = self.render_page(i)?;
            let filename = format!("{}_{:03}.{}", prefix, i + 1, format.extension());
            let dest = output_dir.join(filename);
            export_image(&rendered, &dest, format, jpeg_quality)?;
            paths.push(dest);
        }
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imaging::Rotation;
    use image::{Rgba, RgbaImage};

    fn create_png(path: &Path, w: u32, h: u32) {
        let img = RgbaImage::from_pixel(w, h, Rgba([240, 240, 240, 255]));
        DynamicImage::ImageRgba8(img).save(path).unwrap();
    }

    fn create_inked_png(path: &Path, w: u32, h: u32) {
        let mut img = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
        for y in (h / 4)..(h / 2) {
            for x in (w / 4)..(3 * w / 4) {
                img.put_pixel(x, y, Rgba([20, 20, 20, 255]));
            }
        }
        DynamicImage::ImageRgba8(img).save(path).unwrap();
    }

    #[test]
    fn session_reorders_removes_and_exports_pages() {
        let temp = tempfile::tempdir().unwrap();
        let p1 = temp.path().join("one.png");
        let p2 = temp.path().join("two.png");
        create_png(&p1, 20, 30);
        create_png(&p2, 40, 30);

        let mut session = DocumentSession::new().unwrap();
        let indices = session.import_files(&[p1, p2], 300).unwrap();
        assert_eq!(indices, vec![0, 1]);
        assert_eq!(session.len(), 2);

        assert_eq!(session.move_up(1), Some(0));
        assert_eq!(session.pages()[0].label, "two");
        assert_eq!(session.pages()[1].label, "one");

        session.pages_mut()[0].transforms.rotation = Rotation::Deg90;
        session.apply_transforms_to_all(0);
        assert_eq!(session.pages()[1].transforms.rotation, Rotation::Deg90);

        let out_dir = temp.path().join("exports");
        let exported = session
            .export_all_images(&out_dir, "scan", ImageExportFormat::Png, 90)
            .unwrap();
        assert_eq!(exported.len(), 2);
        assert!(exported[0].exists());
        assert!(exported[1].exists());

        session.remove_page(0);
        assert_eq!(session.len(), 1);
    }

    #[test]
    fn undo_and_redo_restore_deleted_and_reordered_pages() {
        let temp = tempfile::tempdir().unwrap();
        let p1 = temp.path().join("a.png");
        let p2 = temp.path().join("b.png");
        create_png(&p1, 20, 20);
        create_png(&p2, 20, 20);

        let mut session = DocumentSession::new().unwrap();
        session.import_files(&[p1, p2], 300).unwrap();
        assert_eq!(session.len(), 2);

        session.remove_page(0);
        assert_eq!(session.len(), 1);
        assert!(session.can_undo());

        assert!(session.undo());
        assert_eq!(session.len(), 2);
        assert_eq!(session.pages()[0].label, "a");
        assert!(session.can_redo());

        assert!(session.redo());
        assert_eq!(session.len(), 1);
        assert_eq!(session.pages()[0].label, "b");
    }

    #[test]
    fn duplex_interleave_and_blank_removal_and_persistence() {
        let temp = tempfile::tempdir().unwrap();
        let session_dir = temp.path().join("persistent");
        let f1 = temp.path().join("f1.png");
        let f2 = temp.path().join("f2.png");
        let b2_blank = temp.path().join("b2.png");
        let b1 = temp.path().join("b1.png");

        create_inked_png(&f1, 100, 100);
        create_inked_png(&f2, 100, 100);
        create_png(&b2_blank, 100, 100); // nearly white -> blank
        create_inked_png(&b1, 100, 100);

        {
            let mut session =
                DocumentSession::open_or_create_persistent(session_dir.clone()).unwrap();
            session.import_files(&[f1, f2, b2_blank, b1], 300).unwrap();
            assert!(session.interleave_duplex(2, true));
            let labels: Vec<&str> = session.pages().iter().map(|p| p.label.as_str()).collect();
            assert_eq!(labels, vec!["f1", "b1", "f2", "b2"]);

            let removed = session.remove_blank_pages(0.004).unwrap();
            assert_eq!(removed, 1);
            let labels_after: Vec<&str> =
                session.pages().iter().map(|p| p.label.as_str()).collect();
            assert_eq!(labels_after, vec!["f1", "b1", "f2"]);
        }

        // Reopen persistent session and verify recovery
        let reopened = DocumentSession::open_or_create_persistent(session_dir).unwrap();
        let recovered_labels: Vec<&str> =
            reopened.pages().iter().map(|p| p.label.as_str()).collect();
        assert_eq!(recovered_labels, vec!["f1", "b1", "f2"]);
    }

    #[test]
    fn splits_batches_by_blank_separators_and_fixed_count() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = DocumentSession::new().unwrap();
        for i in 0..5 {
            let p = temp.path().join(format!("p{i}.png"));
            if i == 2 {
                create_png(&p, 100, 100);
            } else {
                create_inked_png(&p, 100, 100);
            }
            session.import_files(&[p], 300).unwrap();
        }
        let by_blanks = session.split_batches_by_blank_pages(0.004).unwrap();
        assert_eq!(by_blanks, vec![vec![0, 1], vec![3, 4]]);

        let by_count = session.split_batches_by_fixed_count(2);
        assert_eq!(by_count, vec![vec![0, 1], vec![2, 3], vec![4]]);
    }

    #[test]
    fn splits_page_vertically_renders_parallel_and_round_trips_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path().join("spread.png");
        create_inked_png(&p, 200, 100);

        let mut session = DocumentSession::new().unwrap();
        session.import_files(&[p], 300).unwrap();
        let (li, ri) = session.split_page_vertically(0, 0.5).unwrap();
        assert_eq!((li, ri), (0, 1));
        assert_eq!(session.len(), 2);
        assert!(session.pages()[0].label.ends_with("(Left)"));
        assert!(session.pages()[1].label.ends_with("(Right)"));

        let rendered = session.render_all().unwrap();
        assert_eq!(rendered.len(), 2);
        assert_eq!(rendered[0].0.width(), 100);
        assert_eq!(rendered[1].0.width(), 100);

        let bundle_dir = temp.path().join("work.gscan");
        session.export_session_bundle(&bundle_dir, None).unwrap();
        let (reopened, ocr) = DocumentSession::import_session_bundle(&bundle_dir).unwrap();
        assert!(ocr.is_none());
        assert_eq!(reopened.len(), 2);
        assert_eq!(reopened.pages()[0].label, session.pages()[0].label);

        assert!(session.undo());
        assert_eq!(session.len(), 1);
    }
}
