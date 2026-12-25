use crate::app::{ImageExportScope, InspectorTab, OcrPreviewTab, ScannerApp};
use crate::theme::accent_color;
use eframe::egui;
use scanner_core::{
    ColorFilter, CropRect, ImageExportFormat, OcrEngine, PageTransforms, PdfPageSize,
};

pub(crate) fn render(app: &mut ScannerApp, ctx: &egui::Context) {
    if !app.show_inspector {
        return;
    }

    let max_width = (ctx.screen_rect().width() * 0.42).max(280.0);
    egui::SidePanel::right("inspector_panel")
        .resizable(true)
        .default_width(320.0)
        .width_range(260.0..=max_width)
        .show(ctx, |ui| {
            let panel_w = ui.available_width();
            let scroll_bar_w = ui.spacing().scroll.allocated_width();
            let content_w = (panel_w - scroll_bar_w - 4.0).max(160.0);
            ui.set_max_width(panel_w);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.style_mut().spacing.slider_width = (content_w - 205.0).clamp(60.0, 130.0);

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut app.inspector_tab, InspectorTab::Enhance, "Enhance");
                ui.selectable_value(&mut app.inspector_tab, InspectorTab::Export, "Export");
                ui.selectable_value(&mut app.inspector_tab, InspectorTab::Ocr, "OCR (Docling)");
            });
            ui.separator();

            egui::ScrollArea::vertical()
                .max_width(panel_w)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_max_width(content_w);
                    match app.inspector_tab {
                        InspectorTab::Enhance => render_enhance_tab(app, ctx, ui),
                        InspectorTab::Export => render_export_tab(app, ctx, ui, content_w),
                        InspectorTab::Ocr => render_ocr_tab(app, ctx, ui, content_w),
                    }
                });
        });
}

fn fitted_text_width(ui: &egui::Ui, extra_right: f32) -> f32 {
    (ui.available_width() - extra_right - 12.0).clamp(48.0, 220.0)
}

fn render_enhance_tab(app: &mut ScannerApp, ctx: &egui::Context, ui: &mut egui::Ui) {
    let Some(page_idx) = app.selected_page else {
        ui.label("Select a page to adjust deskew, brightness, contrast, crop, or color filter.");
        return;
    };

    ui.horizontal_wrapped(|ui| {
        if ui
            .button("Auto-Deskew")
            .on_hover_text("Estimate and straighten tilted text lines")
            .clicked()
        {
            app.auto_deskew_page(page_idx);
        }
        if ui
            .button("Auto-Crop")
            .on_hover_text("Automatically trim dark borders and outer blank margins")
            .clicked()
        {
            app.auto_crop_page(page_idx);
        }
        ui.toggle_value(&mut app.crop_mode, "Drag Crop");
        ui.toggle_value(&mut app.dewarp_mode, "Dewarp");
        if ui
            .add_enabled(!app.is_busy(), egui::Button::new("Save to Images"))
            .on_hover_text(format!(
                "Save edited page to {}",
                app.images_folder.display()
            ))
            .clicked()
        {
            app.save_current_to_images_folder(ctx, None);
        }
        if ui.small_button("Folder Settings...").clicked() {
            app.show_settings_dialog = true;
        }
    });
    ui.add_space(6.0);

    let mut discrete_changed = false;
    let mut any_slider_dragging = false;
    let mut any_slider_stopped = false;
    let mut apply_all = false;
    let mut reset_page = false;

    // Snapshot for undo before slider drag / filter click
    let snapshot_before = app
        .session
        .pages()
        .get(page_idx)
        .map(|p| p.transforms.clone());
    let mut record_undo_on_release = false;

    if let Some(page) = app.session.pages_mut().get_mut(page_idx) {
        ui.heading("Straighten & Tone");
        let deskew_resp = ui.add(
            egui::Slider::new(&mut page.transforms.deskew_degrees, -15.0..=15.0)
                .step_by(0.1)
                .suffix("°")
                .text("Deskew"),
        );
        any_slider_dragging |= deskew_resp.dragged();
        any_slider_stopped |= deskew_resp.drag_stopped();
        if deskew_resp.changed() && !deskew_resp.dragged() {
            discrete_changed = true;
        }
        record_undo_on_release |= deskew_resp.drag_started();

        let bright_resp = ui
            .add(egui::Slider::new(&mut page.transforms.brightness, -100..=100).text("Brightness"));
        any_slider_dragging |= bright_resp.dragged();
        any_slider_stopped |= bright_resp.drag_stopped();
        if bright_resp.changed() && !bright_resp.dragged() {
            discrete_changed = true;
        }
        record_undo_on_release |= bright_resp.drag_started();

        let contrast_resp = ui
            .add(egui::Slider::new(&mut page.transforms.contrast, -100.0..=100.0).text("Contrast"));
        any_slider_dragging |= contrast_resp.dragged();
        any_slider_stopped |= contrast_resp.drag_stopped();
        if contrast_resp.changed() && !contrast_resp.dragged() {
            discrete_changed = true;
        }
        record_undo_on_release |= contrast_resp.drag_started();

        if ui
            .checkbox(
                &mut page.transforms.auto_contrast,
                "Auto-Contrast (Document Stretch)",
            )
            .changed()
        {
            discrete_changed = true;
        }

        let sharp_resp =
            ui.add(egui::Slider::new(&mut page.transforms.sharpen, 0.0..=2.0).text("Sharpen"));
        any_slider_dragging |= sharp_resp.dragged();
        any_slider_stopped |= sharp_resp.drag_stopped();
        if sharp_resp.changed() && !sharp_resp.dragged() {
            discrete_changed = true;
        }
        record_undo_on_release |= sharp_resp.drag_started();

        if ui
            .checkbox(
                &mut page.transforms.despeckle,
                "Despeckle (Remove Dust Specks)",
            )
            .changed()
        {
            discrete_changed = true;
        }

        let mut bleed_pct = page.transforms.bleed_through * 100.0;
        let bleed_resp = ui
            .add(
                egui::Slider::new(&mut bleed_pct, 0.0..=100.0)
                    .suffix("%")
                    .text("Bleed-Through"),
            )
            .on_hover_text("Suppress faint text/shadows showing through double-sided paper");
        if bleed_resp.changed() {
            page.transforms.bleed_through = (bleed_pct / 100.0).clamp(0.0, 1.0);
            if !bleed_resp.dragged() {
                discrete_changed = true;
            }
        }
        any_slider_dragging |= bleed_resp.dragged();
        any_slider_stopped |= bleed_resp.drag_stopped();
        record_undo_on_release |= bleed_resp.drag_started();

        ui.add_space(8.0);
        ui.heading("Color Mode");
        let mut mode_kind = match page.transforms.filter {
            ColorFilter::Original => 0,
            ColorFilter::Grayscale => 1,
            ColorFilter::DocumentBw { .. } => 2,
        };
        let prev_kind = mode_kind;
        ui.radio_value(&mut mode_kind, 0, "Original Color");
        ui.radio_value(&mut mode_kind, 1, "Grayscale");
        ui.radio_value(&mut mode_kind, 2, "Document Black & White");

        if mode_kind != prev_kind {
            discrete_changed = true;
            page.transforms.filter = match mode_kind {
                1 => ColorFilter::Grayscale,
                2 => ColorFilter::DocumentBw { threshold: 150 },
                _ => ColorFilter::Original,
            };
        }

        if let ColorFilter::DocumentBw { ref mut threshold } = page.transforms.filter {
            let mut t = i32::from(*threshold);
            let th_resp = ui.add(egui::Slider::new(&mut t, 40..=220).text("B&W Threshold"));
            if th_resp.changed() {
                *threshold = t as u8;
                if !th_resp.dragged() {
                    discrete_changed = true;
                }
            }
            any_slider_dragging |= th_resp.dragged();
            any_slider_stopped |= th_resp.drag_stopped();
            record_undo_on_release |= th_resp.drag_started();
        }

        ui.add_space(8.0);
        ui.heading("Crop Margins (%)");
        let mut left_pct = page.transforms.crop.left * 100.0;
        let mut right_pct = page.transforms.crop.right * 100.0;
        let mut top_pct = page.transforms.crop.top * 100.0;
        let mut bottom_pct = page.transforms.crop.bottom * 100.0;

        let r_top = ui.add(egui::Slider::new(&mut top_pct, 0.0..=90.0).text("Top %"));
        let r_bot = ui.add(egui::Slider::new(&mut bottom_pct, 0.0..=90.0).text("Bottom %"));
        let r_left = ui.add(egui::Slider::new(&mut left_pct, 0.0..=90.0).text("Left %"));
        let r_right = ui.add(egui::Slider::new(&mut right_pct, 0.0..=90.0).text("Right %"));

        let crop_dragged =
            r_top.dragged() || r_bot.dragged() || r_left.dragged() || r_right.dragged();
        let crop_stopped = r_top.drag_stopped()
            || r_bot.drag_stopped()
            || r_left.drag_stopped()
            || r_right.drag_stopped();
        let crop_changed =
            r_top.changed() || r_bot.changed() || r_left.changed() || r_right.changed();

        any_slider_dragging |= crop_dragged;
        any_slider_stopped |= crop_stopped;
        if crop_changed {
            page.transforms.crop = CropRect {
                left: left_pct / 100.0,
                top: top_pct / 100.0,
                right: right_pct / 100.0,
                bottom: bottom_pct / 100.0,
            }
            .clamped();
            if !crop_dragged {
                discrete_changed = true;
            }
        }
        record_undo_on_release |= r_top.drag_started()
            || r_bot.drag_started()
            || r_left.drag_started()
            || r_right.drag_started();

        ui.add_space(8.0);
        if !page.transforms.perspective.is_identity()
            && ui.small_button("Reset Dewarp Quad").clicked()
        {
            page.transforms.perspective = Default::default();
            discrete_changed = true;
        }

        if !page.transforms.annotations.is_empty() {
            ui.add_space(6.0);
            ui.heading(format!(
                "Annotations ({})",
                page.transforms.annotations.len()
            ));
            let mut remove_ann: Option<usize> = None;
            for (ai, ann) in page.transforms.annotations.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.small(format!("#{} {}", ai + 1, ann.kind.label()));
                    if ui.small_button("×").clicked() {
                        remove_ann = Some(ai);
                    }
                });
            }
            if let Some(ai) = remove_ann {
                page.transforms.annotations.remove(ai);
                discrete_changed = true;
            }
            if ui.small_button("Clear All Annotations").clicked() {
                page.transforms.annotations.clear();
                discrete_changed = true;
            }
        }

        ui.add_space(6.0);
        ui.heading(format!(
            "Stamps & Signatures ({})",
            page.transforms.stamps.len()
        ));
        let mut remove_stamp: Option<usize> = None;
        for (si, stamp) in page.transforms.stamps.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let lbl = match &stamp.kind {
                    scanner_core::StampKind::Image { .. } => "Signature".to_string(),
                    scanner_core::StampKind::Text { text, .. } => format!("Stamp \"{text}\""),
                };
                ui.small(format!("#{} {lbl}", si + 1));
                if ui.small_button("×").clicked() {
                    remove_stamp = Some(si);
                }
            });
            let op_resp = ui.add(egui::Slider::new(&mut stamp.opacity, 0.2..=1.0).text("Opacity"));
            any_slider_dragging |= op_resp.dragged();
            any_slider_stopped |= op_resp.drag_stopped();
            if op_resp.changed() && !op_resp.dragged() {
                discrete_changed = true;
            }
            record_undo_on_release |= op_resp.drag_started();
        }
        if let Some(si) = remove_stamp {
            page.transforms.stamps.remove(si);
            discrete_changed = true;
        }

        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Add Signature / Stamp...").clicked() {
                app.show_signature_dialog = true;
            }
            if ui.button("Reset Page").clicked() {
                reset_page = true;
            }
            if ui.button("Apply to All Pages").clicked() {
                apply_all = true;
            }
        });
    }

    app.is_dragging_slider = any_slider_dragging;

    if record_undo_on_release {
        if let Some(prev_t) = snapshot_before {
            // Temporarily restore, push undo, then keep new value
            if let Some(cur) = app
                .session
                .pages()
                .get(page_idx)
                .map(|p| p.transforms.clone())
            {
                if let Some(p) = app.session.pages_mut().get_mut(page_idx) {
                    p.transforms = prev_t;
                }
                app.session.record_undo_point();
                if let Some(p) = app.session.pages_mut().get_mut(page_idx) {
                    p.transforms = cur;
                }
            }
        }
    }

    if reset_page {
        app.session.record_undo_point();
        if let Some(p) = app.session.pages_mut().get_mut(page_idx) {
            p.transforms = PageTransforms::default();
        }
        discrete_changed = true;
    }
    if apply_all {
        app.session.apply_transforms_to_all(page_idx);
        discrete_changed = true;
    }
    if discrete_changed || any_slider_stopped {
        let _ = app.session.save_manifest();
        app.invalidate_ocr();
    }
}

fn render_export_tab(app: &mut ScannerApp, ctx: &egui::Context, ui: &mut egui::Ui, content_w: f32) {
    ui.heading("Export as PDF");
    let combo_w = (content_w - 130.0).clamp(80.0, 160.0);

    ui.horizontal(|ui| {
        ui.label("Title:");
        let extra = if app.ocr_result.is_some() { 84.0 } else { 0.0 };
        let w = fitted_text_width(ui, extra);
        ui.add(egui::TextEdit::singleline(&mut app.pdf_title).desired_width(w));
        if app.ocr_result.is_some()
            && ui
                .small_button("Smart Fill")
                .on_hover_text("Infer title, date, and document tags from OCR text")
                .clicked()
        {
            app.suggest_title_from_ocr();
        }
    });

    ui.collapsing("Metadata & Password", |ui| {
        ui.horizontal(|ui| {
            ui.label("Author:");
            let w = fitted_text_width(ui, 0.0);
            ui.add(egui::TextEdit::singleline(&mut app.pdf_author).desired_width(w));
        });
        ui.horizontal(|ui| {
            ui.label("Subject:");
            let w = fitted_text_width(ui, 0.0);
            ui.add(egui::TextEdit::singleline(&mut app.pdf_subject).desired_width(w));
        });
        ui.horizontal(|ui| {
            ui.label("Keywords:");
            let w = fitted_text_width(ui, 0.0);
            ui.add(egui::TextEdit::singleline(&mut app.pdf_keywords).desired_width(w));
        });
        ui.horizontal(|ui| {
            ui.label("Open Password:");
            let w = fitted_text_width(ui, 0.0);
            ui.add(
                egui::TextEdit::singleline(&mut app.pdf_user_password)
                    .password(true)
                    .hint_text("Optional AES-256 open password")
                    .desired_width(w),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Owner Password:");
            let w = fitted_text_width(ui, 0.0);
            ui.add(
                egui::TextEdit::singleline(&mut app.pdf_owner_password)
                    .password(true)
                    .hint_text("Optional permissions password")
                    .desired_width(w),
            );
        });
    });

    egui::ComboBox::from_label("Page Size")
        .width(combo_w)
        .selected_text(app.pdf_page_size.label())
        .show_ui(ui, |ui| {
            for sz in [PdfPageSize::Original, PdfPageSize::Letter, PdfPageSize::A4] {
                ui.selectable_value(&mut app.pdf_page_size, sz, sz.label());
            }
        });

    let dpi_label = match app.pdf_max_dpi {
        None => "Original DPI".to_string(),
        Some(d) => format!("{d} DPI (Compressed)"),
    };
    egui::ComboBox::from_label("Resolution")
        .width(combo_w)
        .selected_text(dpi_label)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut app.pdf_max_dpi, None, "Original DPI");
            ui.selectable_value(&mut app.pdf_max_dpi, Some(300), "300 DPI");
            ui.selectable_value(&mut app.pdf_max_dpi, Some(200), "200 DPI (Balanced)");
            ui.selectable_value(&mut app.pdf_max_dpi, Some(150), "150 DPI (Small Email)");
        });

    let mut q_pdf = i32::from(app.pdf_quality);
    if ui
        .add(egui::Slider::new(&mut q_pdf, 30..=100).text("JPEG Quality"))
        .changed()
    {
        app.pdf_quality = q_pdf as u8;
    }

    ui.horizontal_wrapped(|ui| {
        let save_pdf =
            egui::Button::new(egui::RichText::new("Save PDF...").color(egui::Color32::WHITE))
                .fill(accent_color(app.dark_mode));

        if ui
            .add_enabled(!app.session.is_empty() && !app.is_busy(), save_pdf)
            .on_hover_text("Shortcut: Ctrl+S")
            .clicked()
        {
            app.export_pdf_dialog(ctx, false);
        }

        if ui
            .add_enabled(
                !app.session.is_empty() && !app.is_busy(),
                egui::Button::new("Save to Documents"),
            )
            .on_hover_text(format!(
                "Save PDF immediately to {}",
                app.documents_folder.display()
            ))
            .clicked()
        {
            app.save_current_to_documents_folder(ctx);
        }

        if ui
            .add_enabled(
                app.ocr_result.is_some() && !app.session.is_empty() && !app.is_busy(),
                egui::Button::new("Save Searchable PDF..."),
            )
            .on_hover_text("Embeds invisible Docling OCR text layer on each page")
            .clicked()
        {
            app.export_pdf_dialog(ctx, true);
        }
    });

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !app.session.is_empty() && !app.is_busy(),
                egui::Button::new("Split Batch PDFs..."),
            )
            .on_hover_text("Split multi-page stack by blank separator sheets or every N pages")
            .clicked()
        {
            app.show_batch_split_dialog = true;
        }
        if ui
            .add_enabled(
                !app.session.is_empty() && !app.is_busy(),
                egui::Button::new("Print..."),
            )
            .on_hover_text("Print directly via CUPS")
            .clicked()
        {
            app.open_print_dialog();
        }
        if ui
            .add_enabled(
                !app.session.is_empty() && !app.is_busy(),
                egui::Button::new("Email PDF"),
            )
            .on_hover_text("Attach generated PDF to a new desktop email draft")
            .clicked()
        {
            app.start_email_pdf(ctx);
        }
    });

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !app.session.is_empty() && !app.is_busy() && app.watch_folder.is_some(),
                egui::Button::new("Send to Watch Folder"),
            )
            .clicked()
        {
            app.start_send_to_watch_folder(ctx);
        }
        if ui
            .add_enabled(
                !app.session.is_empty()
                    && !app.is_busy()
                    && !app.paperless_url.trim().is_empty()
                    && !app.paperless_token.trim().is_empty(),
                egui::Button::new("Upload Paperless-ngx"),
            )
            .clicked()
        {
            app.start_upload_paperless(ctx);
        }
    });

    ui.collapsing("Watch Folder & Paperless-ngx", |ui| {
        let mut settings_dirty = false;
        let cur_wf = app
            .watch_folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(Not set)".to_string());
        ui.horizontal_wrapped(|ui| {
            ui.small(format!("Watch dir: {cur_wf}"));
            if ui.small_button("Browse...").clicked() {
                if let Some(dir) = rfd::FileDialog::new()
                    .set_title("Select Watch Folder")
                    .pick_folder()
                {
                    app.watch_folder = Some(dir);
                    settings_dirty = true;
                }
            }
            if app.watch_folder.is_some() && ui.small_button("Clear").clicked() {
                app.watch_folder = None;
                settings_dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Paperless URL:");
            let w = fitted_text_width(ui, 0.0);
            if ui
                .add(
                    egui::TextEdit::singleline(&mut app.paperless_url)
                        .hint_text("https://paperless.example.com")
                        .desired_width(w),
                )
                .changed()
            {
                settings_dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("API Token:");
            let w = fitted_text_width(ui, 0.0);
            if ui
                .add(
                    egui::TextEdit::singleline(&mut app.paperless_token)
                        .password(true)
                        .desired_width(w),
                )
                .changed()
            {
                settings_dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Tags:");
            let w = fitted_text_width(ui, 0.0);
            if ui
                .add(
                    egui::TextEdit::singleline(&mut app.paperless_tags)
                        .hint_text("comma-separated tag IDs")
                        .desired_width(w),
                )
                .changed()
            {
                settings_dirty = true;
            }
        });
        if settings_dirty {
            app.save_current_settings();
        }
    });

    ui.add_space(12.0);
    ui.separator();
    ui.heading("Export as Images");

    egui::ComboBox::from_label("Format")
        .width(combo_w)
        .selected_text(app.image_format.label())
        .show_ui(ui, |ui| {
            for fmt in [
                ImageExportFormat::Png,
                ImageExportFormat::Jpeg,
                ImageExportFormat::Tiff,
                ImageExportFormat::Webp,
            ] {
                ui.selectable_value(&mut app.image_format, fmt, fmt.label());
            }
        });

    if app.image_format == ImageExportFormat::Jpeg {
        let mut q_img = i32::from(app.image_quality);
        if ui
            .add(egui::Slider::new(&mut q_img, 30..=100).text("JPEG Quality"))
            .changed()
        {
            app.image_quality = q_img as u8;
        }
    }

    ui.horizontal_wrapped(|ui| {
        ui.radio_value(
            &mut app.image_scope,
            ImageExportScope::SelectedPage,
            "Selected Page",
        );
        ui.radio_value(
            &mut app.image_scope,
            ImageExportScope::AllPages,
            "All Pages (Folder)",
        );
    });

    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !app.session.is_empty() && !app.is_busy(),
                egui::Button::new("Export Image(s)..."),
            )
            .clicked()
        {
            app.export_images_dialog(ctx);
        }
        if ui
            .add_enabled(
                !app.session.is_empty() && !app.is_busy(),
                egui::Button::new("Save to Images"),
            )
            .on_hover_text(format!(
                "Save selected page immediately to {}",
                app.images_folder.display()
            ))
            .clicked()
        {
            app.save_current_to_images_folder(ctx, None);
        }
        if ui.small_button("Folder Settings...").clicked() {
            app.show_settings_dialog = true;
        }
    });
}

fn render_ocr_tab(app: &mut ScannerApp, ctx: &egui::Context, ui: &mut egui::Ui, content_w: f32) {
    ui.heading("Docling OCR Engine");

    egui::Frame::group(ui.style()).show(ui, |ui| {
        match &app.worker_status {
            Some(status) if status.docling_installed => {
                ui.colored_label(
                    egui::Color32::from_rgb(87, 227, 137),
                    format!(
                        "Ready: Docling {}",
                        status.docling_version.as_deref().unwrap_or("installed")
                    ),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "Python {} ({})",
                            status.python_version, status.executable
                        ))
                        .small(),
                    )
                    .wrap(),
                );
            }
            Some(status) => {
                ui.colored_label(
                    egui::Color32::from_rgb(246, 211, 45),
                    "Docling Python package not installed",
                );
                ui.small(&status.message);
            }
            None => {
                ui.label("Checking Docling worker status...");
            }
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !app.is_installing_ocr,
                    egui::Button::new("Re-check").small(),
                )
                .clicked()
            {
                app.refresh_worker_status(ctx);
            }
            let install_label = if app
                .worker_status
                .as_ref()
                .is_some_and(|s| s.docling_installed)
            {
                "Update Docling"
            } else {
                "Install Docling"
            };
            if ui
                .add_enabled(!app.is_busy(), egui::Button::new(install_label).small())
                .on_hover_text("Create/update ~/.local/share/gnome-scanner/venv with Docling")
                .clicked()
            {
                app.start_install_ocr(ctx);
            }
            if app.is_installing_ocr {
                ui.spinner();
            }
        });

        if !app.ocr_install_log.is_empty() {
            ui.add_space(4.0);
            let log_text = app.ocr_install_log.join("\n");
            let mut log_buf = log_text;
            egui::ScrollArea::vertical()
                .max_height(110.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut log_buf)
                            .desired_width(f32::INFINITY)
                            .font(egui::TextStyle::Monospace),
                    );
                });
        }
    });

    ui.add_space(6.0);
    let combo_w = (content_w - 130.0).clamp(80.0, 160.0);

    egui::ComboBox::from_label("OCR Backend")
        .width(combo_w)
        .selected_text(app.ocr_engine.label())
        .show_ui(ui, |ui| {
            for eng in [
                OcrEngine::Auto,
                OcrEngine::RapidOcr,
                OcrEngine::EasyOcr,
                OcrEngine::Tesseract,
            ] {
                ui.selectable_value(&mut app.ocr_engine, eng, eng.label());
            }
        });

    ui.horizontal(|ui| {
        ui.label("Languages:");
        let w = fitted_text_width(ui, 0.0);
        ui.add(egui::TextEdit::singleline(&mut app.ocr_languages_input).desired_width(w))
            .on_hover_text("Comma-separated language codes, e.g. en,fr,de");
    });
    ui.checkbox(&mut app.ocr_force_full_page, "Force full-page OCR");

    ui.add_space(6.0);
    ui.strong("OCR Sensitivity");
    let mut sens_changed = false;
    ui.horizontal_wrapped(|ui| {
        let is_high = (app.ocr_confidence - 0.25).abs() < 0.02
            && (app.ocr_det_box_thresh - 0.30).abs() < 0.02
            && (app.ocr_scale - 4.0).abs() < 0.1;
        let is_bal = (app.ocr_confidence - 0.50).abs() < 0.02
            && (app.ocr_det_box_thresh - 0.50).abs() < 0.02
            && (app.ocr_scale - 3.0).abs() < 0.1;
        let is_strict = (app.ocr_confidence - 0.75).abs() < 0.02
            && (app.ocr_det_box_thresh - 0.65).abs() < 0.02
            && (app.ocr_scale - 2.5).abs() < 0.1;

        if ui
            .selectable_label(is_high, "High (Faint/Small)")
            .on_hover_text("Catches faint, small, or footer text")
            .clicked()
        {
            app.ocr_confidence = 0.25;
            app.ocr_det_box_thresh = 0.30;
            app.ocr_scale = 4.0;
            sens_changed = true;
        }
        if ui
            .selectable_label(is_bal, "Balanced")
            .on_hover_text("Docling default sensitivity")
            .clicked()
        {
            app.ocr_confidence = 0.50;
            app.ocr_det_box_thresh = 0.50;
            app.ocr_scale = 3.0;
            sens_changed = true;
        }
        if ui
            .selectable_label(is_strict, "Strict")
            .on_hover_text("Fewer false-positive boxes on noisy scans")
            .clicked()
        {
            app.ocr_confidence = 0.75;
            app.ocr_det_box_thresh = 0.65;
            app.ocr_scale = 2.5;
            sens_changed = true;
        }
    });

    sens_changed |= ui
        .add(
            egui::Slider::new(&mut app.ocr_confidence, 0.10..=0.90)
                .step_by(0.05)
                .text("Min Confidence"),
        )
        .on_hover_text("Lower catches fainter text; higher filters uncertain characters")
        .changed();
    sens_changed |= ui
        .add(
            egui::Slider::new(&mut app.ocr_det_box_thresh, 0.15..=0.85)
                .step_by(0.05)
                .text("Box Detection"),
        )
        .on_hover_text("Lower detects smaller or low-contrast text regions (RapidOCR)")
        .changed();
    sens_changed |= ui
        .add(
            egui::Slider::new(&mut app.ocr_scale, 1.5..=5.0)
                .step_by(0.5)
                .suffix("×")
                .text("Render Scale"),
        )
        .on_hover_text("Higher resolution improves small/fine-print detection (slower)")
        .changed();

    if sens_changed {
        app.save_current_settings();
    }
    ui.add_space(6.0);

    ui.horizontal(|ui| {
        if app.is_running_ocr {
            let cancel_btn =
                egui::Button::new(egui::RichText::new("Cancel OCR").color(egui::Color32::WHITE))
                    .fill(egui::Color32::from_rgb(192, 28, 40));
            if ui.add(cancel_btn).clicked() {
                app.cancel_active_operation();
            }
            ui.spinner();
        } else {
            let run_btn = egui::Button::new(
                egui::RichText::new("Run Docling OCR").color(egui::Color32::WHITE),
            )
            .fill(accent_color(app.dark_mode));
            if ui
                .add_enabled(!app.session.is_empty() && !app.is_busy(), run_btn)
                .clicked()
            {
                app.start_ocr(ctx);
            }
        }
    });

    if let Some(frac) = app.progress_fraction {
        ui.add(egui::ProgressBar::new(frac).show_percentage());
    }

    if app.ocr_result.is_some() {
        ui.add_space(8.0);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut app.ocr_preview_tab,
                OcrPreviewTab::Markdown,
                "Markdown",
            );
            ui.selectable_value(
                &mut app.ocr_preview_tab,
                OcrPreviewTab::PlainText,
                "Plain Text",
            );
            ui.selectable_value(&mut app.ocr_preview_tab, OcrPreviewTab::Html, "HTML");
            ui.selectable_value(&mut app.ocr_preview_tab, OcrPreviewTab::Json, "JSON");
        });

        let mut export_kind: Option<&'static str> = None;
        let current_text_for_copy = {
            let ocr = app.ocr_result.as_ref().unwrap();
            match app.ocr_preview_tab {
                OcrPreviewTab::Markdown => ocr.markdown.clone(),
                OcrPreviewTab::PlainText => ocr.plain_text.clone(),
                OcrPreviewTab::Html => ocr.html.clone(),
                OcrPreviewTab::Json => app.ocr_json_pretty.clone(),
            }
        };

        ui.horizontal_wrapped(|ui| {
            if ui.small_button("Copy").clicked() {
                ctx.copy_text(current_text_for_copy);
                app.status_message = "Copied OCR output to clipboard".to_string();
            }
            if ui.small_button("Save .md").clicked() {
                export_kind = Some("md");
            }
            if ui.small_button("Save .txt").clicked() {
                export_kind = Some("txt");
            }
            if ui.small_button("Save .html").clicked() {
                export_kind = Some("html");
            }
            if ui.small_button("Save .docx").clicked() {
                export_kind = Some("docx");
            }
            if ui.small_button("Save .json").clicked() {
                export_kind = Some("json");
            }
            if ui.small_button("Tables .csv").clicked() {
                export_kind = Some("csv");
            }
            if ui.small_button("Tables .xlsx").clicked() {
                export_kind = Some("xlsx");
            }
        });
        if let Some(kind) = export_kind {
            app.export_ocr_dialog(kind);
        }

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!app.is_busy(), egui::Button::new("Save Searchable PDF..."))
                .clicked()
            {
                app.export_pdf_dialog(ctx, true);
            }
            if ui
                .add_enabled(
                    !app.session.is_empty() && !app.is_busy(),
                    egui::Button::new("Save to Documents"),
                )
                .on_hover_text(format!(
                    "Save searchable PDF to {}",
                    app.documents_folder.display()
                ))
                .clicked()
            {
                app.save_current_to_documents_folder(ctx);
            }
            if ui.small_button("Folder Settings...").clicked() {
                app.show_settings_dialog = true;
            }
            ui.checkbox(&mut app.show_ocr_overlay, "Show OCR Boxes");
            if ui.small_button("Find (Ctrl+F)").clicked() {
                app.show_search_bar = true;
                app.show_ocr_overlay = true;
            }
            if ui
                .small_button("Auto-Redact PII")
                .on_hover_text(
                    "Detect emails, phone numbers, SSNs, and card numbers in OCR text and add black redaction boxes",
                )
                .clicked()
            {
                app.auto_redact_pii();
            }
        });

        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| match app.ocr_preview_tab {
                OcrPreviewTab::Markdown => {
                    if let Some(ref mut ocr) = app.ocr_result {
                        ui.small("Editable — changes apply to .md and .docx exports:");
                        ui.add(
                            egui::TextEdit::multiline(&mut ocr.markdown)
                                .desired_width(f32::INFINITY)
                                .code_editor(),
                        );
                    }
                }
                OcrPreviewTab::PlainText => {
                    if let Some(ref mut ocr) = app.ocr_result {
                        ui.small(
                            "Editable — changes apply to .txt exports and PDF title suggestions:",
                        );
                        ui.add(
                            egui::TextEdit::multiline(&mut ocr.plain_text)
                                .desired_width(f32::INFINITY)
                                .code_editor(),
                        );
                    }
                }
                OcrPreviewTab::Html => {
                    let mut buf = app
                        .ocr_result
                        .as_ref()
                        .map(|o| o.html.clone())
                        .unwrap_or_default();
                    ui.add(
                        egui::TextEdit::multiline(&mut buf)
                            .desired_width(f32::INFINITY)
                            .code_editor(),
                    );
                }
                OcrPreviewTab::Json => {
                    let mut buf = app.ocr_json_pretty.clone();
                    ui.add(
                        egui::TextEdit::multiline(&mut buf)
                            .desired_width(f32::INFINITY)
                            .code_editor(),
                    );
                }
            });

        if let Some(page_idx) = app.selected_page {
            render_content_blocks_section(app, ui, page_idx);
        }
    }
}

fn render_content_blocks_section(app: &mut ScannerApp, ui: &mut egui::Ui, page_idx: usize) {
    let blocks: Vec<(usize, String)> = app
        .ocr_result
        .as_ref()
        .and_then(|ocr| ocr.pages.iter().find(|p| p.page_index == page_idx))
        .map(|p| {
            p.blocks
                .iter()
                .enumerate()
                .map(|(i, b)| (i, b.text.clone()))
                .collect()
        })
        .unwrap_or_default();

    if blocks.is_empty() {
        return;
    }

    let has_patches = app
        .session
        .pages()
        .get(page_idx)
        .is_some_and(|p| !p.transforms.content_patches.is_empty());

    ui.add_space(10.0);
    ui.separator();
    ui.heading(format!("Content Blocks ({})", blocks.len()));
    ui.small("− removes OCR selection only; × erases element from page & OCR.");

    ui.horizontal_wrapped(|ui| {
        if ui
            .small_button("Reflow by Position")
            .on_hover_text("Re-sort blocks top-to-bottom, left-to-right")
            .clicked()
        {
            app.reflow_ocr_page_by_position(page_idx);
        }
        if ui
            .add_enabled(has_patches, egui::Button::new("Clear Visual Edits").small())
            .on_hover_text("Restore original pixels for moved/erased blocks on this page")
            .clicked()
        {
            app.clear_page_content_patches(page_idx);
        }
    });

    ui.add_space(4.0);
    let mut select_req: Option<usize> = None;
    let mut move_req: Option<(usize, isize)> = None;
    let mut remove_req: Option<usize> = None;
    let mut delete_req: Option<usize> = None;
    let total = blocks.len();

    egui::ScrollArea::vertical()
        .id_salt("ocr_blocks_list")
        .max_height(200.0)
        .show(ui, |ui| {
            for (idx, text) in blocks {
                let is_sel = app.selected_ocr_block == Some(idx);
                let snippet: String = text.replace('\n', " ").chars().take(28).collect();
                let suffix = if text.chars().count() > 28 { "…" } else { "" };

                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(is_sel, format!("#{} {snippet}{suffix}", idx + 1))
                        .clicked()
                    {
                        select_req = Some(idx);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("Delete element: erase from page AND remove from OCR (Del)")
                            .clicked()
                        {
                            delete_req = Some(idx);
                        }
                        if ui
                            .small_button("−")
                            .on_hover_text("Remove selection: keep page image, remove OCR box & text (Backspace)")
                            .clicked()
                        {
                            remove_req = Some(idx);
                        }
                        if ui
                            .add_enabled(idx + 1 < total, egui::Button::new("↓").small())
                            .clicked()
                        {
                            move_req = Some((idx, 1));
                        }
                        if ui
                            .add_enabled(idx > 0, egui::Button::new("↑").small())
                            .clicked()
                        {
                            move_req = Some((idx, -1));
                        }
                    });
                });
            }
        });

    if let Some(idx) = select_req {
        app.selected_ocr_block = Some(idx);
        app.show_ocr_overlay = true;
    } else if let Some((idx, delta)) = move_req {
        app.reorder_ocr_block_flow(page_idx, idx, delta);
    } else if let Some(idx) = remove_req {
        app.remove_ocr_selection(page_idx, idx);
    } else if let Some(idx) = delete_req {
        app.delete_ocr_element(page_idx, idx);
    }
}
