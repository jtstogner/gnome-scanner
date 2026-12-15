use crate::error::{Result, ScannerError};
use crate::ocr::{OcrPage, OcrResult, OcrTextBlock};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView};
use lopdf::content::{Content, Operation};
use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::encryption::{EncryptionState, EncryptionVersion, Permissions};
use lopdf::{dictionary, Document, Object, Stream};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

/// Input page image paired with its physical DPI for PDF page sizing.
#[derive(Debug, Clone)]
pub struct RenderedPage {
    pub image: DynamicImage,
    pub dpi: u32,
}

/// Target PDF page dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfPageSize {
    #[default]
    Original,
    Letter,
    A4,
}

impl PdfPageSize {
    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original Scan Size",
            Self::Letter => "US Letter (8.5 × 11 in)",
            Self::A4 => "A4 (210 × 297 mm)",
        }
    }

    fn base_points(self) -> Option<(f32, f32)> {
        match self {
            Self::Original => None,
            Self::Letter => Some((612.0, 792.0)),
            Self::A4 => Some((595.28, 841.89)),
        }
    }
}

/// Options controlling PDF export.
#[derive(Debug, Clone)]
pub struct PdfExportOptions {
    pub jpeg_quality: u8,
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    pub creator: String,
    pub page_size: PdfPageSize,
    pub max_dpi: Option<u32>,
    pub user_password: Option<String>,
    pub owner_password: Option<String>,
}

impl Default for PdfExportOptions {
    fn default() -> Self {
        Self {
            jpeg_quality: 85,
            title: "Scanned Document".to_string(),
            author: String::new(),
            subject: String::new(),
            keywords: String::new(),
            creator: "GNOME Scanner".to_string(),
            page_size: PdfPageSize::Original,
            max_dpi: None,
            user_password: None,
            owner_password: None,
        }
    }
}

/// Exports scanned pages as a standard image-backed PDF.
pub fn export_pdf(
    pages: &[RenderedPage],
    output_path: &Path,
    opts: &PdfExportOptions,
) -> Result<()> {
    build_pdf(pages, None, output_path, opts)
}

/// Exports scanned pages with an invisible searchable OCR text layer on each page.
pub fn export_searchable_pdf(
    pages: &[RenderedPage],
    ocr: &OcrResult,
    output_path: &Path,
    opts: &PdfExportOptions,
) -> Result<()> {
    build_pdf(pages, Some(ocr), output_path, opts)
}

fn sanitize_pdf_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let mapped = match ch {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2013}' | '\u{2014}' => '-',
            '\u{2022}' => '*',
            '\n' | '\r' | '\t' => ' ',
            c if (c as u32) >= 32 && (c as u32) <= 126 => c,
            c if (c as u32) >= 160 && (c as u32) <= 255 => c,
            _ => ' ',
        };
        out.push(mapped);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn compute_page_layout(
    img_w: u32,
    img_h: u32,
    dpi: f32,
    page_size: PdfPageSize,
) -> (f32, f32, f32, f32, f32, f32) {
    let nat_w_pt = (img_w as f32 / dpi) * 72.0;
    let nat_h_pt = (img_h as f32 / dpi) * 72.0;

    let Some((base_w, base_h)) = page_size.base_points() else {
        return (nat_w_pt, nat_h_pt, 0.0, 0.0, nat_w_pt, nat_h_pt);
    };

    // Auto-orient target paper to match the scanned image's aspect ratio.
    let (page_w, page_h) = if img_w > img_h {
        (base_h, base_w)
    } else {
        (base_w, base_h)
    };

    let scale = (page_w / nat_w_pt.max(1.0)).min(page_h / nat_h_pt.max(1.0));
    let draw_w = nat_w_pt * scale;
    let draw_h = nat_h_pt * scale;
    let offset_x = (page_w - draw_w) * 0.5;
    let offset_y = (page_h - draw_h) * 0.5;
    (page_w, page_h, offset_x, offset_y, draw_w, draw_h)
}

fn build_pdf(
    pages: &[RenderedPage],
    ocr: Option<&OcrResult>,
    output_path: &Path,
    opts: &PdfExportOptions,
) -> Result<()> {
    if pages.is_empty() {
        return Err(ScannerError::InvalidDocument(
            "Cannot export an empty document to PDF".to_string(),
        ));
    }

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut ocr_by_page: BTreeMap<usize, &OcrPage> = BTreeMap::new();
    if let Some(ocr_res) = ocr {
        for p in &ocr_res.pages {
            ocr_by_page.insert(p.page_index, p);
        }
    }

    let mut doc = Document::with_version("1.4");
    let pages_id = doc.new_object_id();

    let font_id = if ocr.is_some() {
        Some(doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        }))
    } else {
        None
    };

    let mut page_ids = Vec::with_capacity(pages.len());

    for (page_index, page) in pages.iter().enumerate() {
        let raw_dpi = page.dpi.max(50);
        let (encoded_img, effective_dpi) = match opts.max_dpi {
            Some(target_dpi) if target_dpi >= 50 && raw_dpi > target_dpi => {
                let ratio = target_dpi as f32 / raw_dpi as f32;
                let (w, h) = page.image.dimensions();
                let new_w = ((w as f32) * ratio).round().max(1.0) as u32;
                let new_h = ((h as f32) * ratio).round().max(1.0) as u32;
                (
                    page.image.resize_exact(new_w, new_h, FilterType::Lanczos3),
                    target_dpi as f32,
                )
            }
            _ => (page.image.clone(), raw_dpi as f32),
        };

        let (img_w, img_h) = encoded_img.dimensions();
        let (page_w_pt, page_h_pt, offset_x, offset_y, draw_w_pt, draw_h_pt) =
            compute_page_layout(img_w, img_h, effective_dpi, opts.page_size);

        let mut jpeg_buf = Cursor::new(Vec::new());
        let rgb = encoded_img.to_rgb8();
        let mut encoder =
            JpegEncoder::new_with_quality(&mut jpeg_buf, opts.jpeg_quality.clamp(10, 100));
        encoder.encode_image(&rgb)?;
        let jpeg_bytes = jpeg_buf.into_inner();

        let image_stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => i64::from(img_w),
                "Height" => i64::from(img_h),
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg_bytes,
        );
        let image_id = doc.add_object(image_stream);

        let mut ops = vec![
            Operation::new("q", vec![]),
            Operation::new(
                "cm",
                vec![
                    draw_w_pt.into(),
                    0.into(),
                    0.into(),
                    draw_h_pt.into(),
                    offset_x.into(),
                    offset_y.into(),
                ],
            ),
            Operation::new("Do", vec![Object::Name(b"Im0".to_vec())]),
            Operation::new("Q", vec![]),
        ];

        if let Some(ocr_page) = ocr_by_page.get(&page_index) {
            append_invisible_ocr_ops(
                &mut ops,
                &ocr_page.blocks,
                offset_x,
                offset_y,
                draw_w_pt,
                draw_h_pt,
            );
        }

        let content = Content { operations: ops };
        let content_bytes = content
            .encode()
            .map_err(|e| ScannerError::Pdf(format!("Failed to encode PDF content stream: {e}")))?;
        let content_id = doc.add_object(Stream::new(dictionary! {}, content_bytes));

        let xobjects = dictionary! {
            "Im0" => image_id,
        };

        let resources = if let Some(fid) = font_id {
            dictionary! {
                "XObject" => xobjects,
                "Font" => dictionary! {
                    "F1" => fid,
                },
            }
        } else {
            dictionary! {
                "XObject" => xobjects,
            }
        };

        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), page_w_pt.into(), page_h_pt.into()],
            "Resources" => resources,
            "Contents" => content_id,
        });
        page_ids.push(page_id);
    }

    let kids: Vec<Object> = page_ids.iter().map(|&id| Object::Reference(id)).collect();
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => page_ids.len() as i64,
        }),
    );

    let mut info_dict = dictionary! {
        "Title" => Object::string_literal(opts.title.as_bytes()),
        "Creator" => Object::string_literal(opts.creator.as_bytes()),
        "Producer" => Object::string_literal("gnome-scanner (lopdf)"),
    };
    if !opts.author.trim().is_empty() {
        info_dict.set("Author", Object::string_literal(opts.author.as_bytes()));
    }
    if !opts.subject.trim().is_empty() {
        info_dict.set("Subject", Object::string_literal(opts.subject.as_bytes()));
    }
    if !opts.keywords.trim().is_empty() {
        info_dict.set("Keywords", Object::string_literal(opts.keywords.as_bytes()));
    }
    let info_id = doc.add_object(info_dict);

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });

    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);
    doc.compress();

    let user_pw = opts.user_password.as_deref().unwrap_or("").trim();
    let owner_pw = opts.owner_password.as_deref().unwrap_or("").trim();
    if !user_pw.is_empty() || !owner_pw.is_empty() {
        let effective_owner = if owner_pw.is_empty() {
            user_pw
        } else {
            owner_pw
        };
        let mut key = [0u8; 32];
        key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());

        let crypt_filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
        let permissions = Permissions::PRINTABLE
            | Permissions::COPYABLE
            | Permissions::COPYABLE_FOR_ACCESSIBILITY
            | Permissions::PRINTABLE_IN_HIGH_QUALITY;

        doc.version = "2.0".to_string();
        let state = EncryptionState::try_from(EncryptionVersion::V5 {
            encrypt_metadata: true,
            crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), crypt_filter)]),
            file_encryption_key: &key,
            stream_filter: b"StdCF".to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password: effective_owner,
            user_password: user_pw,
            permissions,
        })
        .map_err(|e| ScannerError::Pdf(format!("Failed to initialize PDF encryption: {e}")))?;
        doc.encrypt(&state)
            .map_err(|e| ScannerError::Pdf(format!("Failed to encrypt PDF: {e}")))?;
    }

    doc.save(output_path)
        .map_err(|e| ScannerError::Pdf(format!("Failed to save PDF: {e}")))?;

    Ok(())
}

fn append_invisible_ocr_ops(
    ops: &mut Vec<Operation>,
    blocks: &[OcrTextBlock],
    offset_x_pt: f32,
    offset_y_pt: f32,
    draw_w_pt: f32,
    draw_h_pt: f32,
) {
    if blocks.is_empty() {
        return;
    }

    ops.push(Operation::new("q", vec![]));
    ops.push(Operation::new("BT", vec![]));
    // Text rendering mode 3 = neither fill nor stroke (invisible searchable overlay).
    ops.push(Operation::new("Tr", vec![3.into()]));

    for block in blocks {
        let clean = sanitize_pdf_text(&block.text);
        if clean.is_empty() {
            continue;
        }

        let x_pt = offset_x_pt + block.x.clamp(0.0, 1.0) * draw_w_pt;
        let box_w_pt = (block.w.clamp(0.01, 1.0) * draw_w_pt).max(8.0);
        let box_h_pt = (block.h.clamp(0.005, 1.0) * draw_h_pt).clamp(6.0, 72.0);
        // PDF origin is bottom-left; normalized bbox y is from top within the drawn image rect.
        let y_pt = offset_y_pt
            + (draw_h_pt - (block.y.clamp(0.0, 1.0) + block.h.clamp(0.0, 1.0)) * draw_h_pt)
                .clamp(0.0, draw_h_pt);

        let font_size = (box_h_pt * 0.85).clamp(5.0, 64.0);
        let approx_text_width = (clean.len() as f32) * font_size * 0.52;
        let h_scale = if approx_text_width > 1.0 {
            ((box_w_pt / approx_text_width) * 100.0).clamp(25.0, 400.0)
        } else {
            100.0
        };

        ops.push(Operation::new(
            "Tf",
            vec![Object::Name(b"F1".to_vec()), font_size.into()],
        ));
        ops.push(Operation::new("Tz", vec![h_scale.into()]));
        ops.push(Operation::new(
            "Tm",
            vec![
                1.into(),
                0.into(),
                0.into(),
                1.into(),
                x_pt.into(),
                y_pt.into(),
            ],
        ));
        ops.push(Operation::new(
            "Tj",
            vec![Object::string_literal(clean.as_bytes())],
        ));
    }

    ops.push(Operation::new("ET", vec![]));
    ops.push(Operation::new("Q", vec![]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn blank_page(w: u32, h: u32, dpi: u32) -> RenderedPage {
        let img = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
        RenderedPage {
            image: DynamicImage::ImageRgba8(img),
            dpi,
        }
    }

    #[test]
    fn exports_multipage_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("plain.pdf");
        let pages = vec![blank_page(200, 300, 150), blank_page(200, 300, 150)];
        export_pdf(&pages, &pdf_path, &PdfExportOptions::default()).unwrap();

        let loaded = Document::load(&pdf_path).unwrap();
        assert_eq!(loaded.get_pages().len(), 2);
    }

    #[test]
    fn exports_searchable_pdf_with_extractable_ocr_text_and_letter_size() {
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("searchable.pdf");
        let pages = vec![blank_page(800, 1200, 300), blank_page(800, 1200, 300)];

        let ocr = OcrResult {
            markdown: "Invoice #42\n\n---\n\nTotal Due: $125.00".to_string(),
            plain_text: "Invoice #42\n\nTotal Due: $125.00".to_string(),
            html: String::new(),
            docling_json: serde_json::json!({"pages": []}),
            pages: vec![
                OcrPage {
                    page_index: 0,
                    width: 800.0,
                    height: 1200.0,
                    blocks: vec![OcrTextBlock {
                        text: "Invoice #42".to_string(),
                        x: 0.1,
                        y: 0.1,
                        w: 0.4,
                        h: 0.05,
                        ..Default::default()
                    }],
                },
                OcrPage {
                    page_index: 1,
                    width: 800.0,
                    height: 1200.0,
                    blocks: vec![OcrTextBlock {
                        text: "Total Due: $125.00".to_string(),
                        x: 0.1,
                        y: 0.2,
                        w: 0.5,
                        h: 0.05,
                        ..Default::default()
                    }],
                },
            ],
        };

        let opts = PdfExportOptions {
            page_size: PdfPageSize::Letter,
            max_dpi: Some(150),
            ..Default::default()
        };
        export_searchable_pdf(&pages, &ocr, &pdf_path, &opts).unwrap();

        let loaded = Document::load(&pdf_path).unwrap();
        assert_eq!(loaded.get_pages().len(), 2);

        let page1_id = loaded.get_pages()[&1];
        let media_box = loaded
            .get_dictionary(page1_id)
            .unwrap()
            .get(b"MediaBox")
            .unwrap()
            .as_array()
            .unwrap();
        let w = media_box[2].as_float().unwrap();
        let h = media_box[3].as_float().unwrap();
        assert!((w - 612.0).abs() < 0.1);
        assert!((h - 792.0).abs() < 0.1);

        let text = loaded.extract_text(&[1, 2]).unwrap();
        assert!(
            text.contains("Invoice #42"),
            "Expected page 1 OCR text in extracted PDF text, got: {text}"
        );
        assert!(
            text.contains("Total Due: $125.00"),
            "Expected page 2 OCR text in extracted PDF text, got: {text}"
        );
    }

    #[test]
    fn exports_password_protected_pdf_with_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("protected.pdf");
        let pages = vec![RenderedPage {
            image: DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                200,
                200,
                Rgba([255, 255, 255, 255]),
            )),
            dpi: 150,
        }];
        let opts = PdfExportOptions {
            title: "Confidential Brief".to_string(),
            author: "Jane Doe".to_string(),
            subject: "Q4 Review".to_string(),
            keywords: "confidential, review".to_string(),
            user_password: Some("open-secret".to_string()),
            owner_password: Some("owner-secret".to_string()),
            ..Default::default()
        };
        export_pdf(&pages, &pdf_path, &opts).unwrap();

        let mut loaded = Document::load(&pdf_path).unwrap();
        assert!(loaded.is_encrypted());
        assert!(loaded.decrypt("wrong-password").is_err());
        loaded.decrypt("open-secret").unwrap();
        assert_eq!(loaded.get_pages().len(), 1);
    }
}
