use crate::error::Result;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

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

/// Non-destructive per-page transform pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageTransforms {
    pub rotation: Rotation,
    /// Fine straightening angle in degrees (`-15.0..=15.0`).
    pub deskew_degrees: f32,
    pub crop: CropRect,
    /// Brightness adjustment in `-100..=100`.
    pub brightness: i32,
    /// Contrast adjustment in `-100.0..=100.0`.
    pub contrast: f32,
    /// Stretch luma histogram (1st..99th percentile).
    pub auto_contrast: bool,
    /// Sharpen strength in `0.0..=2.0`.
    pub sharpen: f32,
    pub filter: ColorFilter,
    /// Visual move/erase cleanup patches derived from OCR content blocks.
    pub content_patches: Vec<ContentPatch>,
}

impl Default for PageTransforms {
    fn default() -> Self {
        Self {
            rotation: Rotation::Deg0,
            deskew_degrees: 0.0,
            crop: CropRect::default(),
            brightness: 0,
            contrast: 0.0,
            auto_contrast: false,
            sharpen: 0.0,
            filter: ColorFilter::Original,
            content_patches: Vec::new(),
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

    out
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

/// Detects dark scanner-bed borders or excessive uniform margins and returns a `CropRect`.
pub fn detect_auto_crop(img: &DynamicImage) -> CropRect {
    let small = img.resize(400, 400, FilterType::Triangle).to_luma8();
    let (w, h) = small.dimensions();
    if w < 16 || h < 16 {
        return CropRect::default();
    }

    // Trim dark outer scanner lid/bed border first, then trim uniform outer blank margins
    // while leaving a small safety inset so text near edges is never clipped.
    let is_border_row = |y: u32| -> bool {
        let mut dark = 0u32;
        let mut content = 0u32;
        for x in 0..w {
            let v = small.get_pixel(x, y).0[0];
            if v < 45 {
                dark += 1;
            } else if v < 235 {
                content += 1;
            }
        }
        dark > (w * 70) / 100 || content == 0
    };

    let is_border_col = |x: u32, y_top: u32, y_bot: u32| -> bool {
        let span = y_bot.saturating_sub(y_top).max(1);
        let mut dark = 0u32;
        let mut content = 0u32;
        for y in y_top..=y_bot {
            let v = small.get_pixel(x, y).0[0];
            if v < 45 {
                dark += 1;
            } else if v < 235 {
                content += 1;
            }
        }
        dark > (span * 70) / 100 || content == 0
    };

    let mut top = 0u32;
    while top + 8 < h && is_border_row(top) {
        top += 1;
    }

    let mut bottom = h - 1;
    while bottom > top + 8 && is_border_row(bottom) {
        bottom -= 1;
    }

    let mut left = 0u32;
    while left + 8 < w && is_border_col(left, top, bottom) {
        left += 1;
    }

    let mut right = w - 1;
    while right > left + 8 && is_border_col(right, top, bottom) {
        right -= 1;
    }

    let pad_x = ((w as f32) * 0.015).max(1.0);
    let pad_y = ((h as f32) * 0.015).max(1.0);

    let left_frac = ((left as f32 - pad_x) / w as f32).max(0.0);
    let top_frac = ((top as f32 - pad_y) / h as f32).max(0.0);
    let right_frac = (((w - 1 - right) as f32 - pad_x) / w as f32).max(0.0);
    let bottom_frac = (((h - 1 - bottom) as f32 - pad_y) / h as f32).max(0.0);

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
}
