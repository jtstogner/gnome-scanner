use crate::error::Result;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

/// Opens an image file with a raised 2 GiB decode allocation limit so full-page high-DPI
/// (e.g. 1200 DPI) scans decode reliably without hitting `image`'s default 512 MiB cap.
pub fn open_image(path: &Path) -> image::ImageResult<DynamicImage> {
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(2 * 1024 * 1024 * 1024);
    reader.limits(limits);
    reader.decode()
}

/// Clockwise rotation in 90-degree increments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Rotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl Rotation {
    pub fn rotate_cw(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg90,
            Self::Deg90 => Self::Deg180,
            Self::Deg180 => Self::Deg270,
            Self::Deg270 => Self::Deg0,
        }
    }

    pub fn rotate_ccw(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg270,
            Self::Deg90 => Self::Deg0,
            Self::Deg180 => Self::Deg90,
            Self::Deg270 => Self::Deg180,
        }
    }

    pub fn degrees(self) -> u16 {
        match self {
            Self::Deg0 => 0,
            Self::Deg90 => 90,
            Self::Deg180 => 180,
            Self::Deg270 => 270,
        }
    }
}

/// Normalized inset crop margins (0.0 = no crop from that edge).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct CropRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl CropRect {
    pub fn is_identity(&self) -> bool {
        self.left <= 0.001 && self.top <= 0.001 && self.right <= 0.001 && self.bottom <= 0.001
    }

    /// Clamps margins so at least 5% of width and height always remain.
    pub fn clamped(self) -> Self {
        let mut left = self.left.clamp(0.0, 0.90);
        let mut right = self.right.clamp(0.0, 0.90);
        if left + right > 0.95 {
            let scale = 0.95 / (left + right);
            left *= scale;
            right *= scale;
        }

        let mut top = self.top.clamp(0.0, 0.90);
        let mut bottom = self.bottom.clamp(0.0, 0.90);
        if top + bottom > 0.95 {
            let scale = 0.95 / (top + bottom);
            top *= scale;
            bottom *= scale;
        }

        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// Output color treatment for a scanned page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ColorFilter {
    #[default]
    Original,
    Grayscale,
    DocumentBw {
        threshold: u8,
    },
}

/// Non-destructive cleanup patch applied to rendered page regions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ContentPatch {
    Erase {
        block_id: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Move {
        block_id: String,
        src_x: f32,
        src_y: f32,
        w: f32,
        h: f32,
        dst_x: f32,
        dst_y: f32,
    },
}

impl ContentPatch {
    pub fn block_id(&self) -> &str {
        match self {
            Self::Erase { block_id, .. } | Self::Move { block_id, .. } => block_id,
        }
    }
}

/// Style of manual annotation box drawn on a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AnnotationKind {
    #[default]
    RedactBlack,
    ErasePaper,
    HighlightYellow,
}

impl AnnotationKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::RedactBlack => "Redact (Black)",
            Self::ErasePaper => "Erase (Paper)",
            Self::HighlightYellow => "Highlight (Yellow)",
        }
    }
}

/// Normalized rectangle annotation applied non-destructively during rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageAnnotation {
    pub id: String,
    pub kind: AnnotationKind,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Stamp overlay kind placed non-destructively onto a scanned page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StampKind {
    Image { path: PathBuf },
    Text { text: String, color: [u8; 3] },
}

/// Non-destructive stamp overlay (drawn/imported signature or date/status stamp).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageStamp {
    pub id: String,
    pub kind: StampKind,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub opacity: f32,
}

/// Normalized 4-corner perspective quad (`[x, y]` in `0.0..=1.0`, TL -> TR -> BR -> BL).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PerspectiveQuad {
    pub tl: [f32; 2],
    pub tr: [f32; 2],
    pub br: [f32; 2],
    pub bl: [f32; 2],
}

impl Default for PerspectiveQuad {
    fn default() -> Self {
        Self {
            tl: [0.0, 0.0],
            tr: [1.0, 0.0],
            br: [1.0, 1.0],
            bl: [0.0, 1.0],
        }
    }
}

impl PerspectiveQuad {
    pub fn is_identity(&self) -> bool {
        let d = Self::default();
        let eps = 0.002;
        (self.tl[0] - d.tl[0]).abs() <= eps
            && (self.tl[1] - d.tl[1]).abs() <= eps
            && (self.tr[0] - d.tr[0]).abs() <= eps
            && (self.tr[1] - d.tr[1]).abs() <= eps
            && (self.br[0] - d.br[0]).abs() <= eps
            && (self.br[1] - d.br[1]).abs() <= eps
            && (self.bl[0] - d.bl[0]).abs() <= eps
            && (self.bl[1] - d.bl[1]).abs() <= eps
    }

    pub fn clamped(self) -> Self {
        let c = |pt: [f32; 2]| [pt[0].clamp(0.0, 1.0), pt[1].clamp(0.0, 1.0)];
        Self {
            tl: c(self.tl),
            tr: c(self.tr),
            br: c(self.br),
            bl: c(self.bl),
        }
    }
}

/// Non-destructive per-page transform pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageTransforms {
    pub rotation: Rotation,
    /// Fine straightening angle in degrees (`-15.0..=15.0`).
    pub deskew_degrees: f32,
    pub perspective: PerspectiveQuad,
    pub crop: CropRect,
    /// Brightness adjustment in `-100..=100`.
    pub brightness: i32,
    /// Contrast adjustment in `-100.0..=100.0`.
    pub contrast: f32,
    /// Stretch luma histogram (1st..99th percentile).
    pub auto_contrast: bool,
    /// 3x3 median despeckle filter for scanner dust.
    pub despeckle: bool,
    /// Background bleed-through cleanup strength (`0.0..=1.0`).
    pub bleed_through: f32,
    /// Sharpen strength in `0.0..=2.0`.
    pub sharpen: f32,
    pub filter: ColorFilter,
    /// Visual move/erase cleanup patches derived from OCR content blocks.
    pub content_patches: Vec<ContentPatch>,
    /// Manual redaction, paper-erase, and highlight rectangles.
    pub annotations: Vec<PageAnnotation>,
    /// Signature images and date/text stamps placed on the page.
    pub stamps: Vec<PageStamp>,
}

impl Default for PageTransforms {
    fn default() -> Self {
        Self {
            rotation: Rotation::Deg0,
            deskew_degrees: 0.0,
            perspective: PerspectiveQuad::default(),
            crop: CropRect::default(),
            brightness: 0,
            contrast: 0.0,
            auto_contrast: false,
            despeckle: false,
            bleed_through: 0.0,
            sharpen: 0.0,
            filter: ColorFilter::Original,
            content_patches: Vec::new(),
            annotations: Vec::new(),
            stamps: Vec::new(),
        }
    }
}

/// Supported raster export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ImageExportFormat {
    #[default]
    Png,
    Jpeg,
    Tiff,
    Webp,
}

impl ImageExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Tiff => "tiff",
            Self::Webp => "webp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG (Lossless)",
            Self::Jpeg => "JPEG",
            Self::Tiff => "TIFF",
            Self::Webp => "WebP",
        }
    }
}

/// Applies 90-degree rotation and arbitrary deskew without cropping.
pub fn apply_rotation_and_deskew(
    source: &DynamicImage,
    transforms: &PageTransforms,
) -> DynamicImage {
    let img = match transforms.rotation {
        Rotation::Deg0 => source.clone(),
        Rotation::Deg90 => source.rotate90(),
        Rotation::Deg180 => source.rotate180(),
        Rotation::Deg270 => source.rotate270(),
    };
    if transforms.deskew_degrees.abs() > 0.05 {
        rotate_arbitrary(&img, transforms.deskew_degrees.clamp(-15.0, 15.0))
    } else {
        img
    }
}

/// Applies the full non-destructive transform pipeline to a decoded image.
pub fn apply_transforms(source: &DynamicImage, transforms: &PageTransforms) -> DynamicImage {
    let mut img = apply_rotation_and_deskew(source, transforms);

    let quad = transforms.perspective.clamped();
    if !quad.is_identity() {
        img = apply_perspective_dewarp(&img, &quad);
    }

    let crop = transforms.crop.clamped();
    if !crop.is_identity() {
        let (w, h) = img.dimensions();
        let x = ((crop.left * w as f32).round() as u32).min(w.saturating_sub(1));
        let y = ((crop.top * h as f32).round() as u32).min(h.saturating_sub(1));
        let right_px = (crop.right * w as f32).round() as u32;
        let bottom_px = (crop.bottom * h as f32).round() as u32;
        let cw = w.saturating_sub(x).saturating_sub(right_px).max(1);
        let ch = h.saturating_sub(y).saturating_sub(bottom_px).max(1);
        img = img.crop_imm(x, y, cw, ch);
    }

    if transforms.brightness != 0 {
        img = img.brighten(transforms.brightness.clamp(-100, 100));
    }

    if transforms.contrast.abs() > 0.01 {
        img = img.adjust_contrast(transforms.contrast.clamp(-100.0, 100.0));
    }

    if transforms.auto_contrast {
        img = apply_auto_contrast(&img);
    }

    if transforms.despeckle {
        img = apply_despeckle(&img);
    }

    if transforms.bleed_through > 0.01 {
        img = apply_bleed_through(&img, transforms.bleed_through.clamp(0.0, 1.0));
    }

    if transforms.sharpen > 0.05 {
        let sigma = (0.6 + transforms.sharpen * 0.7).clamp(0.5, 2.5);
        let threshold = 4;
        img = img.unsharpen(sigma, threshold);
    }

    let mut out = match transforms.filter {
        ColorFilter::Original => img,
        ColorFilter::Grayscale => DynamicImage::ImageRgb8(img.grayscale().to_rgb8()),
        ColorFilter::DocumentBw { threshold } => apply_document_bw(&img, threshold),
    };

    if !transforms.content_patches.is_empty() {
        out = apply_content_patches(&out, &transforms.content_patches);
    }

    if !transforms.annotations.is_empty() {
        out = apply_annotations(&out, &transforms.annotations);
    }

    if !transforms.stamps.is_empty() {
        out = apply_stamps(&out, &transforms.stamps);
    }

    out
}

fn solve_homography(src: [[f64; 2]; 4], dst: [[f64; 2]; 4]) -> Option<[f64; 9]> {
    let mut a = [[0.0f64; 9]; 8];
    for (i, (&[sx, sy], &[dx, dy])) in src.iter().zip(dst.iter()).enumerate() {
        let r0 = i * 2;
        let r1 = i * 2 + 1;
        a[r0] = [sx, sy, 1.0, 0.0, 0.0, 0.0, -dx * sx, -dx * sy, dx];
        a[r1] = [0.0, 0.0, 0.0, sx, sy, 1.0, -dy * sx, -dy * sy, dy];
    }

    for col in 0..8 {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for (row, rdata) in a.iter().enumerate().skip(col + 1) {
            let v = rdata[col].abs();
            if v > best {
                best = v;
                pivot = row;
            }
        }
        if best < 1e-10 {
            return None;
        }
        a.swap(col, pivot);
        let div = a[col][col];
        for val in &mut a[col][col..] {
            *val /= div;
        }
        let pivot_row = a[col];
        for (row, rdata) in a.iter_mut().enumerate() {
            if row == col {
                continue;
            }
            let factor = rdata[col];
            if factor.abs() > 1e-12 {
                for (dst, src) in rdata[col..].iter_mut().zip(&pivot_row[col..]) {
                    *dst -= factor * src;
                }
            }
        }
    }

    Some([
        a[0][8], a[1][8], a[2][8], a[3][8], a[4][8], a[5][8], a[6][8], a[7][8], 1.0,
    ])
}

/// Rectifies a 4-corner perspective quad (`tl`, `tr`, `br`, `bl` in `0.0..=1.0`) back to a rectangle.
pub fn apply_perspective_dewarp(img: &DynamicImage, quad: &PerspectiveQuad) -> DynamicImage {
    let quad = quad.clamped();
    if quad.is_identity() {
        return img.clone();
    }
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    if w < 4 || h < 4 {
        return img.clone();
    }

    let fw = (w - 1) as f64;
    let fh = (h - 1) as f64;
    let dst_rect = [[0.0, 0.0], [fw, 0.0], [fw, fh], [0.0, fh]];
    let src_quad = [
        [f64::from(quad.tl[0]) * fw, f64::from(quad.tl[1]) * fh],
        [f64::from(quad.tr[0]) * fw, f64::from(quad.tr[1]) * fh],
        [f64::from(quad.br[0]) * fw, f64::from(quad.br[1]) * fh],
        [f64::from(quad.bl[0]) * fw, f64::from(quad.bl[1]) * fh],
    ];

    let Some(hm) = solve_homography(dst_rect, src_quad) else {
        return img.clone();
    };

    let mut out = RgbImage::from_pixel(w, h, Rgb([255, 255, 255]));
    let src_raw = rgb.as_raw();
    let dst_raw = out.as_mut();
    let stride = w as usize * 3;
    let max_x = (w - 1) as i32;
    let max_y = (h - 1) as i32;

    for y in 0..h {
        let fy_out = f64::from(y);
        let row_off = y as usize * stride;
        for x in 0..w {
            let fx_out = f64::from(x);
            let denom = hm[6] * fx_out + hm[7] * fy_out + hm[8];
            if denom.abs() < 1e-8 {
                continue;
            }
            let sx = ((hm[0] * fx_out + hm[1] * fy_out + hm[2]) / denom) as f32;
            let sy = ((hm[3] * fx_out + hm[4] * fy_out + hm[5]) / denom) as f32;
            if sx < 0.0 || sy < 0.0 || sx > max_x as f32 || sy > max_y as f32 {
                continue;
            }

            let x0 = (sx.floor() as i32).clamp(0, max_x) as u32;
            let y0 = (sy.floor() as i32).clamp(0, max_y) as u32;
            let x1 = (x0 + 1).min(w - 1);
            let y1 = (y0 + 1).min(h - 1);
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let inv_fx = 1.0 - fx;
            let inv_fy = 1.0 - fy;

            let i00 = y0 as usize * stride + x0 as usize * 3;
            let i10 = y0 as usize * stride + x1 as usize * 3;
            let i01 = y1 as usize * stride + x0 as usize * 3;
            let i11 = y1 as usize * stride + x1 as usize * 3;
            let dst_off = row_off + x as usize * 3;

            for c in 0..3 {
                let top = f32::from(src_raw[i00 + c]) * inv_fx + f32::from(src_raw[i10 + c]) * fx;
                let bot = f32::from(src_raw[i01 + c]) * inv_fx + f32::from(src_raw[i11 + c]) * fx;
                let val = top * inv_fy + bot * fy;
                dst_raw[dst_off + c] = val.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    DynamicImage::ImageRgb8(out)
}

/// Applies a fast 3x3 median despeckle filter to suppress isolated scanner dust specks.
pub fn apply_despeckle(img: &DynamicImage) -> DynamicImage {
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    if w < 3 || h < 3 {
        return img.clone();
    }
    let src = rgb.as_raw();
    let mut out = rgb.clone();
    let dst = out.as_mut();
    let stride = w as usize * 3;

    for y in 1..(h as usize - 1) {
        let row_prev = (y - 1) * stride;
        let row_curr = y * stride;
        let row_next = (y + 1) * stride;
        for x in 1..(w as usize - 1) {
            let x_prev = (x - 1) * 3;
            let x_curr = x * 3;
            let x_next = (x + 1) * 3;
            for c in 0..3 {
                let mut vals = [
                    src[row_prev + x_prev + c],
                    src[row_prev + x_curr + c],
                    src[row_prev + x_next + c],
                    src[row_curr + x_prev + c],
                    src[row_curr + x_curr + c],
                    src[row_curr + x_next + c],
                    src[row_next + x_prev + c],
                    src[row_next + x_curr + c],
                    src[row_next + x_next + c],
                ];
                vals.sort_unstable();
                dst[row_curr + x_curr + c] = vals[4];
            }
        }
    }

    DynamicImage::ImageRgb8(out)
}

/// Suppresses faint show-through / bleed-through from thin double-sided paper.
pub fn apply_bleed_through(img: &DynamicImage, strength: f32) -> DynamicImage {
    let s = strength.clamp(0.0, 1.0);
    if s <= 0.01 {
        return img.clone();
    }
    let mut rgb = img.to_rgb8();
    // Cutoff lifts faint gray/pastel bleed-through toward crisp white while keeping darker text ink.
    let cutoff = 238.0 - s * 78.0;
    let ramp = ((255.0 - cutoff) * 0.55).max(1.0);

    for px in rgb.as_mut().chunks_exact_mut(3) {
        let lum = 0.299 * f32::from(px[0]) + 0.587 * f32::from(px[1]) + 0.114 * f32::from(px[2]);
        if lum >= cutoff {
            let t = ((lum - cutoff) / ramp).clamp(0.0, 1.0);
            let boost = t * (0.75 + 0.25 * s);
            for c in px.iter_mut() {
                let cur = f32::from(*c);
                *c = (cur + (255.0 - cur) * boost).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    DynamicImage::ImageRgb8(rgb)
}

/// Applies manual redaction, paper-erase, and yellow highlight annotations onto `img`.
pub fn apply_annotations(img: &DynamicImage, annotations: &[PageAnnotation]) -> DynamicImage {
    if annotations.is_empty() {
        return img.clone();
    }
    let mut rgb = img.to_rgb8();
    let (img_w, img_h) = rgb.dimensions();

    for ann in annotations {
        let Some((x0, y0, pw, ph)) = norm_rect_to_px(ann.x, ann.y, ann.w, ann.h, img_w, img_h)
        else {
            continue;
        };
        match ann.kind {
            AnnotationKind::RedactBlack => {
                let black = Rgb([18, 18, 18]);
                for py in y0..(y0 + ph) {
                    for px in x0..(x0 + pw) {
                        rgb.put_pixel(px, py, black);
                    }
                }
            }
            AnnotationKind::ErasePaper => {
                let bg = sample_border_background(&rgb, x0, y0, pw, ph);
                for py in y0..(y0 + ph) {
                    for px in x0..(x0 + pw) {
                        rgb.put_pixel(px, py, bg);
                    }
                }
            }
            AnnotationKind::HighlightYellow => {
                for py in y0..(y0 + ph) {
                    for px in x0..(x0 + pw) {
                        let [r, g, b] = rgb.get_pixel(px, py).0;
                        let hr = r;
                        let hg = ((u16::from(g) * 242) / 255) as u8;
                        let hb = ((u16::from(b) * 110) / 255) as u8;
                        rgb.put_pixel(px, py, Rgb([hr, hg, hb]));
                    }
                }
            }
        }
    }

    DynamicImage::ImageRgb8(rgb)
}

fn norm_rect_to_px(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    img_w: u32,
    img_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    if img_w == 0 || img_h == 0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let x0 = ((x.clamp(0.0, 1.0) * img_w as f32).floor() as u32).min(img_w.saturating_sub(1));
    let y0 = ((y.clamp(0.0, 1.0) * img_h as f32).floor() as u32).min(img_h.saturating_sub(1));
    let pw = ((w.clamp(0.0, 1.0) * img_w as f32).ceil() as u32)
        .max(1)
        .min(img_w - x0);
    let ph = ((h.clamp(0.0, 1.0) * img_h as f32).ceil() as u32)
        .max(1)
        .min(img_h - y0);
    Some((x0, y0, pw, ph))
}

fn sample_border_background(rgb: &RgbImage, x0: u32, y0: u32, pw: u32, ph: u32) -> Rgb<u8> {
    let (img_w, img_h) = rgb.dimensions();
    let x1 = (x0 + pw).min(img_w);
    let y1 = (y0 + ph).min(img_h);
    let pad = 3u32;

    let rx0 = x0.saturating_sub(pad);
    let ry0 = y0.saturating_sub(pad);
    let rx1 = (x1 + pad).min(img_w);
    let ry1 = (y1 + pad).min(img_h);

    let mut rs = Vec::new();
    let mut gs = Vec::new();
    let mut bs = Vec::new();

    for py in ry0..ry1 {
        for px in rx0..rx1 {
            let inside = px >= x0 && px < x1 && py >= y0 && py < y1;
            if inside {
                continue;
            }
            let p = rgb.get_pixel(px, py).0;
            rs.push(p[0]);
            gs.push(p[1]);
            bs.push(p[2]);
        }
    }

    if rs.is_empty() {
        return Rgb([255, 255, 255]);
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;
    Rgb([rs[mid], gs[mid], bs[mid]])
}

/// Applies `Erase` and `Move` content patches in order onto `img`.
pub fn apply_content_patches(img: &DynamicImage, patches: &[ContentPatch]) -> DynamicImage {
    if patches.is_empty() {
        return img.clone();
    }
    let mut rgb = img.to_rgb8();
    let (img_w, img_h) = rgb.dimensions();

    for patch in patches {
        match patch {
            ContentPatch::Erase { x, y, w, h, .. } => {
                if let Some((x0, y0, pw, ph)) = norm_rect_to_px(*x, *y, *w, *h, img_w, img_h) {
                    let bg = sample_border_background(&rgb, x0, y0, pw, ph);
                    for py in y0..(y0 + ph) {
                        for px in x0..(x0 + pw) {
                            rgb.put_pixel(px, py, bg);
                        }
                    }
                }
            }
            ContentPatch::Move {
                src_x,
                src_y,
                w,
                h,
                dst_x,
                dst_y,
                ..
            } => {
                let Some((sx0, sy0, pw, ph)) =
                    norm_rect_to_px(*src_x, *src_y, *w, *h, img_w, img_h)
                else {
                    continue;
                };
                // Capture source pixels first before erasing origin
                let mut captured = Vec::with_capacity((pw * ph) as usize);
                for py in sy0..(sy0 + ph) {
                    for px in sx0..(sx0 + pw) {
                        captured.push(*rgb.get_pixel(px, py));
                    }
                }
                let bg = sample_border_background(&rgb, sx0, sy0, pw, ph);
                for py in sy0..(sy0 + ph) {
                    for px in sx0..(sx0 + pw) {
                        rgb.put_pixel(px, py, bg);
                    }
                }

                let dx0 = ((dst_x.clamp(0.0, 1.0) * img_w as f32).round() as u32)
                    .min(img_w.saturating_sub(pw));
                let dy0 = ((dst_y.clamp(0.0, 1.0) * img_h as f32).round() as u32)
                    .min(img_h.saturating_sub(ph));

                for row in 0..ph {
                    for col in 0..pw {
                        let px = captured[(row * pw + col) as usize];
                        rgb.put_pixel(dx0 + col, dy0 + row, px);
                    }
                }
            }
        }
    }

    DynamicImage::ImageRgb8(rgb)
}

/// Rotates `img` clockwise by `degrees` using bilinear interpolation and white background fill.
pub fn rotate_arbitrary(img: &DynamicImage, degrees: f32) -> DynamicImage {
    if degrees.abs() <= 0.01 {
        return img.clone();
    }
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    if w == 0 || h == 0 {
        return img.clone();
    }

    let rad = degrees.to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let cx = (w as f32 - 1.0) * 0.5;
    let cy = (h as f32 - 1.0) * 0.5;

    let mut out = RgbImage::from_pixel(w, h, Rgb([255, 255, 255]));
    let max_x = (w - 1) as i32;
    let max_y = (h - 1) as i32;
    let src_raw = rgb.as_raw();
    let dst_raw = out.as_mut();
    let stride = w as usize * 3;

    for y in 0..h {
        let dy = y as f32 - cy;
        let row_dst_off = y as usize * stride;
        for x in 0..w {
            let dx = x as f32 - cx;
            // Inverse mapping for clockwise screen rotation
            let sx = dx * cos_a + dy * sin_a + cx;
            let sy = -dx * sin_a + dy * cos_a + cy;

            if sx < 0.0 || sy < 0.0 || sx > max_x as f32 || sy > max_y as f32 {
                continue;
            }

            let x0 = (sx.floor() as i32).clamp(0, max_x) as u32;
            let y0 = (sy.floor() as i32).clamp(0, max_y) as u32;
            let x1 = (x0 + 1).min(w - 1);
            let y1 = (y0 + 1).min(h - 1);
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let inv_fx = 1.0 - fx;
            let inv_fy = 1.0 - fy;

            let i00 = y0 as usize * stride + x0 as usize * 3;
            let i10 = y0 as usize * stride + x1 as usize * 3;
            let i01 = y1 as usize * stride + x0 as usize * 3;
            let i11 = y1 as usize * stride + x1 as usize * 3;
            let dst_off = row_dst_off + x as usize * 3;

            for c in 0..3 {
                let top = f32::from(src_raw[i00 + c]) * inv_fx + f32::from(src_raw[i10 + c]) * fx;
                let bot = f32::from(src_raw[i01 + c]) * inv_fx + f32::from(src_raw[i11 + c]) * fx;
                let val = top * inv_fy + bot * fy;
                dst_raw[dst_off + c] = val.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    DynamicImage::ImageRgb8(out)
}

fn projection_variance_score(gray: &image::GrayImage, degrees: f32) -> f64 {
    let (w, h) = gray.dimensions();
    if w == 0 || h == 0 {
        return 0.0;
    }
    let rad = degrees.to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let cx = (w as f32) * 0.5;
    let cy = (h as f32) * 0.5;

    let mut row_sums = vec![0f64; h as usize];
    for y in 0..h {
        let dy = y as f32 - cy;
        for x in 0..w {
            let v = gray.get_pixel(x, y).0[0];
            if v < 190 {
                let dx = x as f32 - cx;
                let ry = (-dx * sin_a + dy * cos_a + cy).round() as i32;
                if ry >= 0 && ry < h as i32 {
                    row_sums[ry as usize] += f64::from(255 - v);
                }
            }
        }
    }

    let n = row_sums.len() as f64;
    let mean = row_sums.iter().sum::<f64>() / n.max(1.0);
    row_sums
        .iter()
        .map(|&s| {
            let d = s - mean;
            d * d
        })
        .sum::<f64>()
        / n.max(1.0)
}

/// Estimates the clockwise deskew correction angle (in `-10.0..=10.0` degrees).
pub fn estimate_skew_angle(img: &DynamicImage) -> f32 {
    let small = img.resize(480, 480, FilterType::Triangle).to_luma8();
    let mut best_angle = 0.0f32;
    let mut best_score = projection_variance_score(&small, 0.0);

    for step in -20..=20 {
        let angle = step as f32 * 0.5;
        let score = projection_variance_score(&small, angle);
        if score > best_score {
            best_score = score;
            best_angle = angle;
        }
    }

    let coarse = best_angle;
    for step in -5..=5 {
        let angle = (coarse + step as f32 * 0.1).clamp(-10.0, 10.0);
        let score = projection_variance_score(&small, angle);
        if score > best_score {
            best_score = score;
            best_angle = angle;
        }
    }

    if best_angle.abs() < 0.15 {
        0.0
    } else {
        (-best_angle * 10.0).round() / 10.0
    }
}

fn rgb_max_diff(a: [u8; 3], b: [u8; 3]) -> u8 {
    a[0].abs_diff(b[0])
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}

fn median_from_hist(hist: &[u32; 256], count: u32) -> u8 {
    let target = count.div_ceil(2);
    let mut acc = 0u32;
    for (idx, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= target {
            return idx as u8;
        }
    }
    0
}

fn median_rgb_rect(rgb: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> [u8; 3] {
    let mut hr = [0u32; 256];
    let mut hg = [0u32; 256];
    let mut hb = [0u32; 256];
    let mut count = 0u32;

    for y in y0..=y1 {
        for x in x0..=x1 {
            let [r, g, b] = rgb.get_pixel(x, y).0;
            hr[usize::from(r)] += 1;
            hg[usize::from(g)] += 1;
            hb[usize::from(b)] += 1;
            count += 1;
        }
    }

    if count == 0 {
        return [255, 255, 255];
    }
    [
        median_from_hist(&hr, count),
        median_from_hist(&hg, count),
        median_from_hist(&hb, count),
    ]
}

fn slice_content_metrics(
    rgb: &RgbImage,
    is_row: bool,
    coord: u32,
    span_a: u32,
    span_b: u32,
    ref_bg: [u8; 3],
) -> (bool, bool, [u8; 3]) {
    let (x0, y0, x1, y1) = if is_row {
        (span_a, coord, span_b, coord)
    } else {
        (coord, span_a, coord, span_b)
    };
    let med = median_rgb_rect(rgb, x0, y0, x1, y1);
    let span = span_b.saturating_sub(span_a).saturating_add(1).max(1);

    let mut diff_from_slice = 0u32;
    let mut diff_from_bg = 0u32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let px = rgb.get_pixel(x, y).0;
            if rgb_max_diff(px, med) > 24 {
                diff_from_slice += 1;
            }
            if rgb_max_diff(px, ref_bg) > 28 {
                diff_from_bg += 1;
            }
        }
    }

    let noise_floor = ((span as f32) * 0.008).round().max(2.0) as u32;
    let bg_floor = ((span as f32) * 0.03).round().max(4.0) as u32;
    let med_shift = rgb_max_diff(med, ref_bg);

    let has_content = diff_from_slice > noise_floor || diff_from_bg > bg_floor || med_shift > 45;
    let strong_content =
        diff_from_slice > (span / 20).max(4) || diff_from_bg > (span / 10).max(6) || med_shift > 55;

    (has_content, strong_content, med)
}

fn rgb_luma(px: [u8; 3]) -> u16 {
    ((u16::from(px[0]) * 77) + (u16::from(px[1]) * 150) + (u16::from(px[2]) * 29)) >> 8
}

fn scan_inward_edge(
    rgb: &RgbImage,
    is_row: bool,
    start: u32,
    limit: u32,
    step: i32,
    span_a: u32,
    span_b: u32,
) -> (u32, bool) {
    if start.abs_diff(limit) <= 8 {
        return (start, false);
    }

    let second = if step > 0 {
        start.saturating_add(1).min(limit)
    } else {
        start.saturating_sub(1).max(limit)
    };
    let (sy0, sy1) = if is_row {
        (start.min(second), start.max(second))
    } else {
        (span_a, span_b)
    };
    let (sx0, sx1) = if is_row {
        (span_a, span_b)
    } else {
        (start.min(second), start.max(second))
    };

    let initial_bg = median_rgb_rect(rgb, sx0, sy0, sx1, sy1);
    let mut ref_bg = initial_bg;
    let mut coord = start;
    let mut jumped_onto_brighter = false;

    while coord.abs_diff(limit) > 8 {
        let (has_content, strong_content, med) =
            slice_content_metrics(rgb, is_row, coord, span_a, span_b, ref_bg);
        if !has_content {
            if rgb_max_diff(med, initial_bg) <= 35 {
                ref_bg = med;
            }
            coord = (coord as i32 + step) as u32;
        } else if !strong_content {
            let next = (coord as i32 + step) as u32;
            let (next_has, _, _) = slice_content_metrics(rgb, is_row, next, span_a, span_b, ref_bg);
            if !next_has {
                coord = next;
                continue;
            }
            jumped_onto_brighter = rgb_luma(med) > rgb_luma(ref_bg) + 35;
            break;
        } else {
            jumped_onto_brighter = rgb_luma(med) > rgb_luma(ref_bg) + 35;
            break;
        }
    }

    (coord, jumped_onto_brighter)
}

/// Detects empty scanner-bed borders (dark, gray, or shaded white lid) and uniform margins,
/// returning an adaptive `CropRect` while tolerating isolated dust specks.
pub fn detect_auto_crop(img: &DynamicImage) -> CropRect {
    let small = if img.width() > 480 || img.height() > 480 {
        img.resize(480, 480, FilterType::Triangle).to_rgb8()
    } else {
        img.to_rgb8()
    };
    let (w, h) = small.dimensions();
    if w < 16 || h < 16 {
        return CropRect::default();
    }

    // Pass 1: ignore extreme 2% outer side strips while scanning initial top/bottom so thin lid
    // seams along the left/right edges cannot block vertical trimming.
    let inset_x = (w / 50).min(8);
    let x0_p1 = inset_x.min(w.saturating_sub(2));
    let x1_p1 = w.saturating_sub(1 + inset_x).max(x0_p1 + 1);

    let (top_p1, _) = scan_inward_edge(&small, true, 0, h - 1, 1, x0_p1, x1_p1);
    let (bot_p1, _) = scan_inward_edge(&small, true, h - 1, top_p1, -1, x0_p1, x1_p1);

    let (left_p1, _) = scan_inward_edge(&small, false, 0, w - 1, 1, top_p1, bot_p1);
    let (right_p1, _) = scan_inward_edge(&small, false, w - 1, left_p1, -1, top_p1, bot_p1);

    // Pass 2: refine all four edges within the cropped horizontal and vertical spans.
    let (top, top_dark_edge) = scan_inward_edge(&small, true, 0, h - 1, 1, left_p1, right_p1);
    let (bottom, bot_dark_edge) = scan_inward_edge(&small, true, h - 1, top, -1, left_p1, right_p1);
    let (left, left_dark_edge) = scan_inward_edge(&small, false, 0, w - 1, 1, top, bottom);
    let (right, right_dark_edge) = scan_inward_edge(&small, false, w - 1, left, -1, top, bottom);

    let kept_w = right.saturating_sub(left).saturating_add(1);
    let kept_h = bottom.saturating_sub(top).saturating_add(1);
    if kept_w < (w / 16).max(8) || kept_h < (h / 16).max(8) {
        return CropRect::default();
    }

    let pad_x = ((w as f32) * 0.015).max(2.0);
    let pad_y = ((h as f32) * 0.015).max(2.0);

    let edge_inset = |raw_margin: u32, jumped_from_dark: bool, pad: f32, dim: u32| -> f32 {
        if raw_margin == 0 {
            return 0.0;
        }
        let adjusted = if jumped_from_dark {
            raw_margin as f32 + 1.0
        } else {
            raw_margin as f32 - pad
        };
        (adjusted / dim as f32).max(0.0)
    };

    let left_frac = edge_inset(left, left_dark_edge, pad_x, w);
    let top_frac = edge_inset(top, top_dark_edge, pad_y, h);
    let right_frac = edge_inset(w - 1 - right, right_dark_edge, pad_x, w);
    let bottom_frac = edge_inset(h - 1 - bottom, bot_dark_edge, pad_y, h);

    CropRect {
        left: left_frac,
        top: top_frac,
        right: right_frac,
        bottom: bottom_frac,
    }
    .clamped()
}

/// Computes the fraction (`0.0..=1.0`) of non-white ink pixels inside the page (excluding 3% edges).
pub fn non_white_ink_ratio(img: &DynamicImage) -> f32 {
    let small = img.resize(320, 320, FilterType::Triangle).to_luma8();
    let (w, h) = small.dimensions();
    if w < 10 || h < 10 {
        return 0.0;
    }
    let margin_x = ((w as f32) * 0.03).round() as u32;
    let margin_y = ((h as f32) * 0.03).round() as u32;
    let x0 = margin_x.min(w / 4);
    let x1 = w.saturating_sub(margin_x).max(x0 + 1);
    let y0 = margin_y.min(h / 4);
    let y1 = h.saturating_sub(margin_y).max(y0 + 1);

    let mut dark = 0u64;
    let mut total = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            total += 1;
            if small.get_pixel(x, y).0[0] < 210 {
                dark += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        dark as f32 / total as f32
    }
}

/// Returns `true` when the page's ink ratio is below `max_ink_ratio` (e.g. `0.004`).
pub fn is_blank_page(img: &DynamicImage, max_ink_ratio: f32) -> bool {
    non_white_ink_ratio(img) < max_ink_ratio
}

fn luma(rgb: &Rgb<u8>) -> u8 {
    let [r, g, b] = rgb.0;
    ((0.299 * f32::from(r)) + (0.587 * f32::from(g)) + (0.114 * f32::from(b)))
        .round()
        .clamp(0.0, 255.0) as u8
}

fn apply_auto_contrast(img: &DynamicImage) -> DynamicImage {
    let mut rgb = img.to_rgb8();
    let mut hist = [0u64; 256];
    let total = (rgb.width() as u64) * (rgb.height() as u64);
    if total == 0 {
        return img.clone();
    }

    for px in rgb.pixels() {
        hist[usize::from(luma(px))] += 1;
    }

    let low_target = total / 100;
    let high_target = (total * 99) / 100;

    let mut acc = 0u64;
    let mut low = 0u8;
    for (i, &count) in hist.iter().enumerate() {
        acc += count;
        if acc >= low_target {
            low = i as u8;
            break;
        }
    }

    acc = 0;
    let mut high = 255u8;
    for (i, &count) in hist.iter().enumerate() {
        acc += count;
        if acc >= high_target {
            high = i as u8;
            break;
        }
    }

    if high <= low.saturating_add(4) {
        return img.clone();
    }

    let span = f32::from(high - low);
    let mut lut = [0u8; 256];
    for (c, entry) in lut.iter_mut().enumerate() {
        let norm = (c as f32 - f32::from(low)) / span;
        *entry = (norm * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    for byte in rgb.as_mut() {
        *byte = lut[usize::from(*byte)];
    }
    DynamicImage::ImageRgb8(rgb)
}

fn apply_document_bw(img: &DynamicImage, threshold: u8) -> DynamicImage {
    let gray = img.to_luma8();
    let mut out = RgbImage::new(gray.width(), gray.height());
    for (&l, dst) in gray.as_raw().iter().zip(out.as_mut().chunks_exact_mut(3)) {
        let v = if l >= threshold { 255 } else { 0 };
        dst[0] = v;
        dst[1] = v;
        dst[2] = v;
    }
    DynamicImage::ImageRgb8(out)
}

/// Exports an image to disk in the chosen format.
pub fn export_image(
    img: &DynamicImage,
    path: &Path,
    format: ImageExportFormat,
    jpeg_quality: u8,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    match format {
        ImageExportFormat::Png => img.save_with_format(path, ImageFormat::Png)?,
        ImageExportFormat::Jpeg => {
            let file = File::create(path)?;
            let writer = BufWriter::new(file);
            let rgb = img.to_rgb8();
            let mut encoder = JpegEncoder::new_with_quality(writer, jpeg_quality.clamp(10, 100));
            encoder.encode_image(&rgb)?;
        }
        ImageExportFormat::Tiff => img.save_with_format(path, ImageFormat::Tiff)?,
        ImageExportFormat::Webp => img.save_with_format(path, ImageFormat::WebP)?,
    }
    Ok(())
}

/// Splits an image vertically at `split_ratio` (clamped `0.15..=0.85`) into `(left, right)`.
pub fn split_image_vertically(
    img: &DynamicImage,
    split_ratio: f32,
) -> (DynamicImage, DynamicImage) {
    let (w, h) = img.dimensions();
    if w < 2 || h == 0 {
        return (img.clone(), img.clone());
    }
    let ratio = split_ratio.clamp(0.15, 0.85);
    let split_x = ((w as f32 * ratio).round() as u32).clamp(1, w - 1);
    let left = img.crop_imm(0, 0, split_x, h);
    let right = img.crop_imm(split_x, 0, w - split_x, h);
    (left, right)
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        ':' => [
            0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100,
        ],
        ',' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000,
        ],
        '!' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
        '#' => [
            0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000,
        ],
        '@' => [
            0b01110, 0b10001, 0b10111, 0b10101, 0b10110, 0b10000, 0b01110,
        ],
        _ => [0; 7],
    }
}

fn render_text_stamp_rgba(text: &str, color: [u8; 3]) -> RgbaImage {
    let chars: Vec<char> = if text.trim().is_empty() {
        vec!['S', 'T', 'A', 'M', 'P']
    } else {
        text.trim().chars().take(32).collect()
    };
    let char_w = 5u32;
    let char_h = 7u32;
    let scale = 4u32;
    let advance = (char_w + 2) * scale;
    let pad_x = 14u32;
    let pad_y = 12u32;
    let border = 3u32;
    let w = (chars.len() as u32 * advance).saturating_sub(2 * scale) + pad_x * 2;
    let h = char_h * scale + pad_y * 2;
    let mut img = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 0]));

    for y in 0..h {
        for x in 0..w {
            let on_border = x < border || y < border || x >= w - border || y >= h - border;
            if on_border {
                img.put_pixel(x, y, Rgba([color[0], color[1], color[2], 235]));
            }
        }
    }

    for (ci, ch) in chars.iter().enumerate() {
        let rows = glyph_5x7(*ch);
        let base_x = pad_x + (ci as u32) * advance;
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..char_w {
                if (bits >> (4 - rx)) & 1 != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = base_x + rx * scale + sx;
                            let py = pad_y + (ry as u32) * scale + sy;
                            if px < w && py < h {
                                img.put_pixel(px, py, Rgba([color[0], color[1], color[2], 255]));
                            }
                        }
                    }
                }
            }
        }
    }

    img
}

/// Rasterizes normalized `[0..1]` freehand signature strokes into a tightly cropped transparent PNG `RgbaImage`.
pub fn rasterize_signature_strokes(
    strokes: &[Vec<[f32; 2]>],
    width: u32,
    height: u32,
    ink_rgb: [u8; 3],
) -> RgbaImage {
    let w = width.clamp(16, 2000);
    let h = height.clamp(16, 2000);
    let mut canvas = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 0]));
    let radius = ((w.min(h) as f32) * 0.014).clamp(1.5, 4.5);
    let r2 = radius * radius;
    let r_ceil = radius.ceil() as i32;

    let mut draw_disc = |cx: f32, cy: f32| {
        let min_x = ((cx.floor() as i32) - r_ceil).max(0);
        let max_x = ((cx.ceil() as i32) + r_ceil).min(w as i32 - 1);
        let min_y = ((cy.floor() as i32) - r_ceil).max(0);
        let max_y = ((cy.ceil() as i32) + r_ceil).min(h as i32 - 1);
        for py in min_y..=max_y {
            for px in min_x..=max_x {
                let dx = px as f32 - cx;
                let dy = py as f32 - cy;
                if dx * dx + dy * dy <= r2 {
                    canvas.put_pixel(
                        px as u32,
                        py as u32,
                        Rgba([ink_rgb[0], ink_rgb[1], ink_rgb[2], 255]),
                    );
                }
            }
        }
    };

    for stroke in strokes {
        if stroke.is_empty() {
            continue;
        }
        if stroke.len() == 1 {
            let p = stroke[0];
            draw_disc(
                p[0].clamp(0.0, 1.0) * (w - 1) as f32,
                p[1].clamp(0.0, 1.0) * (h - 1) as f32,
            );
            continue;
        }
        for pair in stroke.windows(2) {
            let x0 = pair[0][0].clamp(0.0, 1.0) * (w - 1) as f32;
            let y0 = pair[0][1].clamp(0.0, 1.0) * (h - 1) as f32;
            let x1 = pair[1][0].clamp(0.0, 1.0) * (w - 1) as f32;
            let y1 = pair[1][1].clamp(0.0, 1.0) * (h - 1) as f32;
            let dist = ((x1 - x0).hypot(y1 - y0)).max(1.0);
            let steps = dist.ceil() as u32;
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                draw_disc(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
            }
        }
    }

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;
    for (x, y, px) in canvas.enumerate_pixels() {
        if px.0[3] > 0 {
            found = true;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if !found {
        return RgbaImage::from_pixel(64, 32, Rgba([0, 0, 0, 0]));
    }
    let x0 = min_x.saturating_sub(8);
    let y0 = min_y.saturating_sub(8);
    let x1 = (max_x + 9).min(w);
    let y1 = (max_y + 9).min(h);
    DynamicImage::ImageRgba8(canvas)
        .crop_imm(x0, y0, x1 - x0, y1 - y0)
        .to_rgba8()
}

/// Alpha-blends signature and date/text stamps onto a copy of `img`.
pub fn apply_stamps(img: &DynamicImage, stamps: &[PageStamp]) -> DynamicImage {
    if stamps.is_empty() {
        return img.clone();
    }
    let mut out = img.to_rgb8();
    let (w, h) = out.dimensions();
    if w < 2 || h < 2 {
        return img.clone();
    }

    for stamp in stamps {
        let opacity = stamp.opacity.clamp(0.05, 1.0);
        let dst_x = ((stamp.x.clamp(0.0, 0.98) * w as f32).round() as u32).min(w - 1);
        let dst_y = ((stamp.y.clamp(0.0, 0.98) * h as f32).round() as u32).min(h - 1);
        let dst_w = ((stamp.w.clamp(0.02, 1.0) * w as f32).round() as u32).clamp(4, w - dst_x);
        let dst_h = ((stamp.h.clamp(0.02, 1.0) * h as f32).round() as u32).clamp(4, h - dst_y);

        let overlay_rgba = match &stamp.kind {
            StampKind::Image { path } => {
                let Ok(loaded) = open_image(path) else {
                    continue;
                };
                loaded
                    .resize_exact(dst_w, dst_h, FilterType::Triangle)
                    .to_rgba8()
            }
            StampKind::Text { text, color } => {
                let rendered = DynamicImage::ImageRgba8(render_text_stamp_rgba(text, *color));
                rendered
                    .resize_exact(dst_w, dst_h, FilterType::Triangle)
                    .to_rgba8()
            }
        };

        for sy in 0..dst_h {
            let py = dst_y + sy;
            if py >= h {
                break;
            }
            for sx in 0..dst_w {
                let px = dst_x + sx;
                if px >= w {
                    break;
                }
                let src_px = overlay_rgba.get_pixel(sx, sy).0;
                let a = (f32::from(src_px[3]) / 255.0) * opacity;
                if a <= 0.002 {
                    continue;
                }
                let dst_px = out.get_pixel(px, py).0;
                let inv = 1.0 - a;
                let r = (f32::from(src_px[0]) * a + f32::from(dst_px[0]) * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let g = (f32::from(src_px[1]) * a + f32::from(dst_px[1]) * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let b = (f32::from(src_px[2]) * a + f32::from(dst_px[2]) * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                out.put_pixel(px, py, Rgb([r, g, b]));
            }
        }
    }

    DynamicImage::ImageRgb8(out)
}

/// Generates a fast aspect-preserving thumbnail constrained to `max_dim`.
pub fn generate_thumbnail(img: &DynamicImage, max_dim: u32) -> DynamicImage {
    let max_dim = max_dim.max(16);
    img.thumbnail(max_dim, max_dim)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn sample_image(w: u32, h: u32) -> DynamicImage {
        let mut img = RgbaImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let r = ((x * 255) / w.max(1)) as u8;
            let g = ((y * 255) / h.max(1)) as u8;
            *px = Rgba([r, g, 128, 255]);
        }
        DynamicImage::ImageRgba8(img)
    }

    #[test]
    fn rotation_and_crop_change_dimensions_as_expected() {
        let src = sample_image(100, 200);
        let mut t = PageTransforms {
            rotation: Rotation::Deg90,
            ..Default::default()
        };
        let rotated = apply_transforms(&src, &t);
        assert_eq!(rotated.dimensions(), (200, 100));

        t.crop = CropRect {
            left: 0.1,
            right: 0.1,
            top: 0.2,
            bottom: 0.2,
        };
        let cropped = apply_transforms(&src, &t);
        assert_eq!(cropped.dimensions(), (160, 60));
    }

    #[test]
    fn document_bw_produces_only_black_and_white_pixels() {
        let src = sample_image(32, 32);
        let t = PageTransforms {
            filter: ColorFilter::DocumentBw { threshold: 128 },
            ..Default::default()
        };
        let bw = apply_transforms(&src, &t).to_rgb8();
        for px in bw.pixels() {
            assert!(px.0 == [0, 0, 0] || px.0 == [255, 255, 255]);
        }
    }

    #[test]
    fn auto_contrast_and_sharpen_preserve_dimensions() {
        let src = sample_image(40, 30);
        let t = PageTransforms {
            brightness: 10,
            contrast: 15.0,
            auto_contrast: true,
            sharpen: 1.0,
            filter: ColorFilter::Grayscale,
            ..Default::default()
        };
        let out = apply_transforms(&src, &t);
        assert_eq!(out.dimensions(), (40, 30));
    }

    #[test]
    fn exports_all_image_formats() {
        let dir = tempfile::tempdir().unwrap();
        let src = sample_image(24, 24);
        for fmt in [
            ImageExportFormat::Png,
            ImageExportFormat::Jpeg,
            ImageExportFormat::Tiff,
            ImageExportFormat::Webp,
        ] {
            let out_path = dir.path().join(format!("test.{}", fmt.extension()));
            export_image(&src, &out_path, fmt, 85).unwrap();
            assert!(out_path.exists());
            assert!(std::fs::metadata(&out_path).unwrap().len() > 0);
        }
    }

    #[test]
    fn estimate_skew_angle_detects_tilted_lines() {
        let mut img = RgbaImage::from_pixel(300, 300, Rgba([255, 255, 255, 255]));
        for row in [60u32, 100, 140, 180, 220] {
            for x in 40..260 {
                for dy in 0..4 {
                    img.put_pixel(x, row + dy, Rgba([20, 20, 20, 255]));
                }
            }
        }
        let tilted = rotate_arbitrary(&DynamicImage::ImageRgba8(img), 4.0);
        let est = estimate_skew_angle(&tilted);
        // Should propose a negative correction around -4.0 degrees to straighten +4.0 tilt.
        assert!(
            (est + 4.0).abs() <= 1.2,
            "Expected skew correction around -4.0 deg, got {est}"
        );
    }

    #[test]
    fn detect_auto_crop_trims_dark_scanner_border() {
        let mut img = RgbaImage::from_pixel(200, 200, Rgba([10, 10, 10, 255]));
        for y in 30..170 {
            for x in 25..175 {
                img.put_pixel(x, y, Rgba([250, 250, 250, 255]));
            }
        }
        for x in 50..150 {
            for y in 70..80 {
                img.put_pixel(x, y, Rgba([30, 30, 30, 255]));
            }
        }
        let crop = detect_auto_crop(&DynamicImage::ImageRgba8(img));
        assert!(crop.left > 0.08 && crop.right > 0.08);
        assert!(crop.top > 0.08 && crop.bottom > 0.08);
    }

    #[test]
    fn detect_auto_crop_trims_shaded_white_flatbed_with_dust() {
        let (w, h) = (400u32, 400u32);
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            // Gradual white lid shading from 248 at top-left to 220 at bottom-right
            let shade = (248 - ((y * 28) / h)) as u8;
            for x in 0..w {
                img.put_pixel(x, y, Rgba([shade, shade, shade, 255]));
            }
        }
        // Small document placed inside top-left 35% x 35%
        for y in 12..140 {
            for x in 12..140 {
                img.put_pixel(x, y, Rgba([252, 252, 252, 255]));
            }
        }
        for row in [35u32, 65, 95, 120] {
            for x in 24..125 {
                for dy in 0..6 {
                    img.put_pixel(x, row + dy, Rgba([25, 25, 25, 255]));
                }
            }
        }
        // Scattered isolated dust specks on empty flatbed
        for (dx, dy) in [(250, 260), (310, 190), (180, 340), (355, 315)] {
            img.put_pixel(dx, dy, Rgba([70, 70, 70, 255]));
        }

        let crop = detect_auto_crop(&DynamicImage::ImageRgba8(img));
        assert!(crop.left < 0.12 && crop.top < 0.12, "crop: {crop:?}");
        assert!(crop.right > 0.55 && crop.bottom > 0.55, "crop: {crop:?}");
    }

    #[test]
    fn detect_auto_crop_trims_mid_gray_scanner_bed() {
        let (w, h) = (300u32, 300u32);
        let mut img = RgbaImage::from_pixel(w, h, Rgba([95, 95, 95, 255]));
        for y in 45..255 {
            for x in 45..255 {
                img.put_pixel(x, y, Rgba([250, 250, 250, 255]));
            }
        }
        for x in 75..225 {
            for y in 120..130 {
                img.put_pixel(x, y, Rgba([20, 20, 20, 255]));
            }
        }
        let crop = detect_auto_crop(&DynamicImage::ImageRgba8(img));
        assert!(
            crop.left > 0.11 && crop.right > 0.11 && crop.top > 0.11 && crop.bottom > 0.11,
            "crop: {crop:?}"
        );
        assert!(
            crop.left < 0.17 && crop.right < 0.17 && crop.top < 0.17 && crop.bottom < 0.17,
            "crop: {crop:?}"
        );
    }

    #[test]
    fn detect_auto_crop_handles_side_seam_shadow_in_two_passes() {
        let (w, h) = (400u32, 400u32);
        let mut img = RgbaImage::from_pixel(w, h, Rgba([244, 244, 244, 255]));
        // 8px dark lid seam along the right edge
        for y in 0..h {
            for x in (w - 8)..w {
                img.put_pixel(x, y, Rgba([30, 30, 30, 255]));
            }
        }
        // Content lines only in the top 40%
        for row in [40u32, 80, 120, 150] {
            for x in 40..320 {
                for dy in 0..6 {
                    img.put_pixel(x, row + dy, Rgba([25, 25, 25, 255]));
                }
            }
        }
        let crop = detect_auto_crop(&DynamicImage::ImageRgba8(img));
        assert!(crop.bottom > 0.50, "expected bottom > 0.50, got {crop:?}");
        assert!(crop.right > 0.02, "expected right > 0.02, got {crop:?}");
    }

    #[test]
    fn detect_auto_crop_leaves_blank_page_uncropped() {
        let blank =
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(300, 300, Rgba([250, 250, 250, 255])));
        let crop = detect_auto_crop(&blank);
        assert!(crop.is_identity(), "expected identity crop, got {crop:?}");
    }

    #[test]
    fn blank_page_detector_distinguishes_blank_and_inked_pages() {
        let blank =
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(200, 200, Rgba([252, 252, 252, 255])));
        assert!(is_blank_page(&blank, 0.004));

        let mut inked = RgbaImage::from_pixel(200, 200, Rgba([255, 255, 255, 255]));
        for y in 60..80 {
            for x in 40..160 {
                inked.put_pixel(x, y, Rgba([20, 20, 20, 255]));
            }
        }
        assert!(!is_blank_page(&DynamicImage::ImageRgba8(inked), 0.004));
    }

    #[test]
    fn content_patch_erase_removes_ink_using_paper_background() {
        let mut img = RgbaImage::from_pixel(100, 100, Rgba([245, 242, 238, 255]));
        for y in 20..40 {
            for x in 20..60 {
                img.put_pixel(x, y, Rgba([15, 15, 15, 255]));
            }
        }
        let patches = vec![ContentPatch::Erase {
            block_id: "b1".into(),
            x: 0.2,
            y: 0.2,
            w: 0.4,
            h: 0.2,
        }];
        let out = apply_content_patches(&DynamicImage::ImageRgba8(img), &patches).to_rgb8();
        let px = out.get_pixel(30, 30).0;
        assert_eq!(px, [245, 242, 238]);
    }

    #[test]
    fn content_patch_move_relocates_ink_and_clears_origin() {
        let mut img = RgbaImage::from_pixel(100, 100, Rgba([255, 255, 255, 255]));
        for y in 10..20 {
            for x in 10..30 {
                img.put_pixel(x, y, Rgba([10, 20, 30, 255]));
            }
        }
        let patches = vec![ContentPatch::Move {
            block_id: "b1".into(),
            src_x: 0.1,
            src_y: 0.1,
            w: 0.2,
            h: 0.1,
            dst_x: 0.5,
            dst_y: 0.6,
        }];
        let out = apply_content_patches(&DynamicImage::ImageRgba8(img), &patches).to_rgb8();
        // Original spot erased to white
        assert_eq!(out.get_pixel(15, 15).0, [255, 255, 255]);
        // Destination spot contains the moved pixels
        assert_eq!(out.get_pixel(55, 65).0, [10, 20, 30]);
    }

    #[test]
    fn despeckle_removes_single_pixel_dust_speck() {
        let mut img = RgbaImage::from_pixel(40, 40, Rgba([250, 250, 250, 255]));
        img.put_pixel(20, 20, Rgba([10, 10, 10, 255]));
        let out = apply_despeckle(&DynamicImage::ImageRgba8(img)).to_rgb8();
        assert_eq!(out.get_pixel(20, 20).0, [250, 250, 250]);
    }

    #[test]
    fn bleed_through_lifts_faint_background_while_keeping_dark_ink() {
        let mut img = RgbaImage::from_pixel(40, 40, Rgba([210, 210, 210, 255]));
        img.put_pixel(10, 10, Rgba([25, 25, 25, 255]));
        let out = apply_bleed_through(&DynamicImage::ImageRgba8(img), 0.9).to_rgb8();
        assert!(out.get_pixel(30, 30).0[0] >= 245);
        assert_eq!(out.get_pixel(10, 10).0, [25, 25, 25]);
    }

    #[test]
    fn annotations_apply_redact_erase_and_highlight() {
        let mut img = RgbaImage::from_pixel(100, 100, Rgba([248, 248, 248, 255]));
        img.put_pixel(50, 50, Rgba([20, 20, 20, 255]));
        let anns = vec![
            PageAnnotation {
                id: "a1".into(),
                kind: AnnotationKind::RedactBlack,
                x: 0.1,
                y: 0.1,
                w: 0.2,
                h: 0.2,
            },
            PageAnnotation {
                id: "a2".into(),
                kind: AnnotationKind::ErasePaper,
                x: 0.4,
                y: 0.4,
                w: 0.2,
                h: 0.2,
            },
            PageAnnotation {
                id: "a3".into(),
                kind: AnnotationKind::HighlightYellow,
                x: 0.7,
                y: 0.7,
                w: 0.2,
                h: 0.2,
            },
        ];
        let out = apply_annotations(&DynamicImage::ImageRgba8(img), &anns).to_rgb8();
        assert_eq!(out.get_pixel(15, 15).0, [18, 18, 18]);
        assert_eq!(out.get_pixel(50, 50).0, [248, 248, 248]);
        let hi = out.get_pixel(75, 75).0;
        assert!(hi[0] > 230 && hi[1] > 210 && hi[2] < 130);
    }

    #[test]
    fn perspective_dewarp_rectifies_inset_quad_corners() {
        let mut img = RgbaImage::from_pixel(100, 100, Rgba([255, 255, 255, 255]));
        for y in 20..80 {
            for x in 20..80 {
                img.put_pixel(x, y, Rgba([30, 80, 180, 255]));
            }
        }
        let quad = PerspectiveQuad {
            tl: [0.2, 0.2],
            tr: [0.8, 0.2],
            br: [0.8, 0.8],
            bl: [0.2, 0.8],
        };
        let out = apply_perspective_dewarp(&DynamicImage::ImageRgba8(img), &quad).to_rgb8();
        assert_eq!(out.get_pixel(5, 5).0, [30, 80, 180]);
        assert_eq!(out.get_pixel(94, 94).0, [30, 80, 180]);
    }

    #[test]
    fn split_image_vertically_divides_width_accurately() {
        let img = sample_image(200, 100);
        let (left, right) = split_image_vertically(&img, 0.4);
        assert_eq!(left.dimensions(), (80, 100));
        assert_eq!(right.dimensions(), (120, 100));
    }

    #[test]
    fn signature_rasterization_and_stamps_blend_onto_page() {
        let sig = rasterize_signature_strokes(
            &[vec![[0.1, 0.2], [0.5, 0.8], [0.9, 0.3]]],
            200,
            80,
            [20, 40, 120],
        );
        assert!(sig.width() > 20 && sig.height() > 10);
        assert!(sig.pixels().any(|p| p.0[3] == 255));

        let dir = tempfile::tempdir().unwrap();
        let sig_path = dir.path().join("sig.png");
        DynamicImage::ImageRgba8(sig).save(&sig_path).unwrap();

        let blank = DynamicImage::ImageRgb8(RgbImage::from_pixel(200, 200, Rgb([250, 250, 250])));
        let stamped = apply_stamps(
            &blank,
            &[
                PageStamp {
                    id: "s1".into(),
                    kind: StampKind::Image { path: sig_path },
                    x: 0.1,
                    y: 0.1,
                    w: 0.4,
                    h: 0.2,
                    opacity: 1.0,
                },
                PageStamp {
                    id: "s2".into(),
                    kind: StampKind::Text {
                        text: "2026-12-18".into(),
                        color: [190, 25, 25],
                    },
                    x: 0.1,
                    y: 0.5,
                    w: 0.5,
                    h: 0.15,
                    opacity: 1.0,
                },
            ],
        )
        .to_rgb8();

        // Top-left border of the text stamp box is red
        assert!(stamped.get_pixel(20, 100).0[0] > 150);
    }
}
