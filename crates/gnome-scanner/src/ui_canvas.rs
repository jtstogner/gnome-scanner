use crate::app::{AnnotationTool, CropHandle, ScannerApp};
use crate::theme::accent_color;
use eframe::egui;
use scanner_core::{AnnotationKind, CropRect};
use std::time::Duration;

fn render_active_banners(app: &mut ScannerApp, ctx: &egui::Context, ui: &mut egui::Ui) {
    if app.is_discovering {
        ctx.request_repaint_after(Duration::from_millis(80));
        let elapsed_secs = app
            .discovery_started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);

        egui::Frame::group(ui.style())
            .fill(accent_color(app.dark_mode).gamma_multiply(0.14))
            .stroke(egui::Stroke::new(1.0_f32, accent_color(app.dark_mode)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.strong("Searching for scanners...");
                    if elapsed_secs > 0 {
                        ui.small(format!("({elapsed_secs}s)"));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.small("App remains ready while scanning for devices");
                    });
                });
                ui.add_space(4.0);
                let t = ctx.input(|i| i.time) as f32;
                let pulse = 0.15 + 0.70 * (0.5 + 0.5 * (t * 2.2).sin());
                ui.add(
                    egui::ProgressBar::new(pulse)
                        .desired_width(f32::INFINITY)
                        .text("Searching for SANE scanners...")
                        .animate(true),
                );
            });
        ui.add_space(6.0);
    } else if app.is_probing_capabilities {
        ctx.request_repaint_after(Duration::from_millis(80));
        let elapsed_secs = app
            .probing_started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);

        egui::Frame::group(ui.style())
            .fill(accent_color(app.dark_mode).gamma_multiply(0.14))
            .stroke(egui::Stroke::new(1.0_f32, accent_color(app.dark_mode)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.strong("Querying scanner capabilities...");
                    if elapsed_secs > 0 {
                        ui.small(format!("({elapsed_secs}s)"));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.small("App remains ready while reading scanner options");
                    });
                });
                ui.add_space(4.0);
                let t = ctx.input(|i| i.time) as f32;
                let pulse = 0.15 + 0.70 * (0.5 + 0.5 * (t * 2.2).sin());
                ui.add(
                    egui::ProgressBar::new(pulse)
                        .desired_width(f32::INFINITY)
                        .text("Reading sources, modes, DPIs, and platen size...")
                        .animate(true),
                );
            });
        ui.add_space(6.0);
    }

    if app.is_scanning {
        ctx.request_repaint_after(Duration::from_millis(80));
        let elapsed_secs = app
            .scan_started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);

        egui::Frame::group(ui.style())
            .fill(accent_color(app.dark_mode).gamma_multiply(0.14))
            .stroke(egui::Stroke::new(1.0_f32, accent_color(app.dark_mode)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.strong(&app.status_message);
                    if app.scan_progress.is_none() && elapsed_secs > 0 {
                        ui.small(format!("({elapsed_secs}s)"));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Cancel").clicked() {
                            app.cancel_active_operation();
                        }
                    });
                });
                ui.add_space(4.0);
                if let Some(frac) = app.scan_progress {
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(f32::INFINITY)
                            .show_percentage()
                            .animate(true),
                    );
                } else {
                    let t = ctx.input(|i| i.time) as f32;
                    let pulse = 0.15 + 0.70 * (0.5 + 0.5 * (t * 2.4).sin());
                    ui.add(
                        egui::ProgressBar::new(pulse)
                            .desired_width(f32::INFINITY)
                            .text("Scanning...")
                            .animate(true),
                    );
                }
            });
        ui.add_space(6.0);
    }

    if app.is_running_ocr {
        ctx.request_repaint_after(Duration::from_millis(80));
        egui::Frame::group(ui.style())
            .fill(accent_color(app.dark_mode).gamma_multiply(0.14))
            .stroke(egui::Stroke::new(1.0_f32, accent_color(app.dark_mode)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.strong(&app.status_message);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Cancel").clicked() {
                            app.cancel_active_operation();
                        }
                    });
                });
                ui.add_space(4.0);
                let frac = app.progress_fraction.unwrap_or(0.0);
                ui.add(
                    egui::ProgressBar::new(frac)
                        .desired_width(f32::INFINITY)
                        .show_percentage()
                        .animate(true),
                );
            });
        ui.add_space(6.0);
    }
}

pub(crate) fn render(app: &mut ScannerApp, ctx: &egui::Context) {
    egui::CentralPanel::default().show(ctx, |ui| {
        render_active_banners(app, ctx, ui);

        let Some(page_idx) = app.selected_page else {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(36.0);
                    if let Some(ref icon) = app.app_icon_tex {
                        ui.image((icon.id(), egui::vec2(64.0, 64.0)));
                        ui.add_space(10.0);
                    }
                    ui.heading("No Scanned Pages Yet");
                    ui.add_space(8.0);
                    ui.label("Select a SANE scanner above and click Scan Page (or Scan ADF),");
                    ui.label("or drag & drop / Import images or PDFs for editing, PDF export & Docling OCR.");
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !app.is_busy() && app.selected_device_idx.is_some(),
                                egui::Button::new("Scan Page"),
                            )
                            .clicked()
                        {
                            app.start_scan(ctx);
                        }
                        if ui.button("Import Images / PDF...").clicked() {
                            app.import_files_dialog();
                        }
                    });
                });
            });
            return;
        };

        // Canvas action bar
        ui.horizontal_wrapped(|ui| {
            if ui.button("Rotate 90° CCW").on_hover_text("Shortcut: [").clicked() {
                app.session.record_undo_point();
                if let Some(p) = app.session.pages_mut().get_mut(page_idx) {
                    p.transforms.rotation = p.transforms.rotation.rotate_ccw();
                }
                let _ = app.session.save_manifest();
                app.invalidate_ocr();
            }
            if ui.button("Rotate 90° CW").on_hover_text("Shortcut: ]").clicked() {
                app.session.record_undo_point();
                if let Some(p) = app.session.pages_mut().get_mut(page_idx) {
                    p.transforms.rotation = p.transforms.rotation.rotate_cw();
                }
                let _ = app.session.save_manifest();
                app.invalidate_ocr();
            }
            if ui.button("180°").clicked() {
                app.session.record_undo_point();
                if let Some(p) = app.session.pages_mut().get_mut(page_idx) {
                    p.transforms.rotation = p.transforms.rotation.rotate_cw().rotate_cw();
                }
                let _ = app.session.save_manifest();
                app.invalidate_ocr();
            }

            ui.separator();
            if ui
                .button("Auto-Deskew")
                .on_hover_text("Automatically straighten tilted page")
                .clicked()
            {
                app.auto_deskew_page(page_idx);
            }
            if ui
                .button("Auto-Crop")
                .on_hover_text("Trim dark scanner-bed borders and blank outer margins")
                .clicked()
            {
                app.auto_crop_page(page_idx);
            }
            if ui
                .selectable_label(app.crop_mode, "Crop Tool")
                .on_hover_text("Toggle interactive drag-to-crop handles on the canvas")
                .clicked()
            {
                app.crop_mode = !app.crop_mode;
                app.active_crop_handle = None;
                if app.crop_mode {
                    app.dewarp_mode = false;
                    app.annotation_tool = AnnotationTool::None;
                }
            }
            if app.crop_mode && !app.is_adf_selected() && app.selected_device_idx.is_some() {
                let reg_btn = egui::Button::new(
                    egui::RichText::new(format!("Scan Region @ {} DPI", app.selected_dpi))
                        .color(egui::Color32::WHITE),
                )
                .fill(accent_color(app.dark_mode));
                if ui
                    .add_enabled(!app.is_busy(), reg_btn)
                    .on_hover_text("Rescan only the cropped flatbed region at full DPI")
                    .clicked()
                {
                    app.start_region_scan(ctx, page_idx);
                }
            }
            if ui
                .selectable_label(app.dewarp_mode, "Dewarp")
                .on_hover_text("4-corner perspective correction for angled camera/page photos")
                .clicked()
            {
                app.dewarp_mode = !app.dewarp_mode;
                app.active_dewarp_corner = None;
                if app.dewarp_mode {
                    app.crop_mode = false;
                    app.annotation_tool = AnnotationTool::None;
                }
            }

            let ann_label = match app.annotation_tool {
                AnnotationTool::None => "Annotate",
                AnnotationTool::Redact => "Redact (Black)",
                AnnotationTool::Erase => "Erase (Paper)",
                AnnotationTool::Highlight => "Highlight",
            };
            let mut next_tool = app.annotation_tool;
            egui::ComboBox::from_id_salt("canvas_annot_tool")
                .width(120.0)
                .selected_text(ann_label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut next_tool, AnnotationTool::None, "Off (Pan/OCR)");
                    ui.selectable_value(
                        &mut next_tool,
                        AnnotationTool::Redact,
                        "Redact Box (Black)",
                    );
                    ui.selectable_value(
                        &mut next_tool,
                        AnnotationTool::Erase,
                        "Erase Box (Paper)",
                    );
                    ui.selectable_value(
                        &mut next_tool,
                        AnnotationTool::Highlight,
                        "Highlight (Yellow)",
                    );
                });
            if next_tool != app.annotation_tool {
                app.annotation_tool = next_tool;
                app.drawing_annotation = None;
                if next_tool != AnnotationTool::None {
                    app.crop_mode = false;
                    app.dewarp_mode = false;
                }
            }

            if app.ocr_result.is_some() {
                ui.selectable_label(app.show_ocr_overlay, "OCR Boxes")
                    .on_hover_text("Show Docling OCR bounding boxes on the page")
                    .clicked()
                    .then(|| {
                        app.show_ocr_overlay = !app.show_ocr_overlay;
                    });
                if ui
                    .selectable_label(app.show_search_bar, "Find")
                    .on_hover_text("Search across OCR text (Ctrl+F)")
                    .clicked()
                {
                    app.show_search_bar = !app.show_search_bar;
                    if app.show_search_bar {
                        app.show_ocr_overlay = true;
                    }
                }
            }

            if ui.button("Reset Page").clicked() {
                app.session.record_undo_point();
                if let Some(p) = app.session.pages_mut().get_mut(page_idx) {
                    p.transforms = Default::default();
                }
                let _ = app.session.save_manifest();
                app.invalidate_ocr();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("+").on_hover_text("Zoom in (Ctrl+=)").clicked() {
                    app.fit_to_view = false;
                    app.zoom = (app.zoom * 1.2).min(4.0);
                }
                if ui.button("-").on_hover_text("Zoom out (Ctrl+-)").clicked() {
                    app.fit_to_view = false;
                    app.zoom = (app.zoom / 1.2).max(0.2);
                }
                ui.selectable_value(
                    &mut app.fit_to_view,
                    false,
                    format!("{:.0}%", app.zoom * 100.0),
                );
                ui.selectable_value(&mut app.fit_to_view, true, "Fit")
                    .on_hover_text("Fit page (Ctrl+0)");
            });
        });
        ui.separator();

        render_ocr_search_bar(app, ui);
        render_selected_block_bar(app, ui, page_idx);

        let tex_and_dims = if app.crop_mode || app.dewarp_mode {
            app.ensure_uncropped_texture(ctx, page_idx)
        } else {
            app.ensure_preview_texture(ctx, page_idx)
        };
        let Some((tex, dims)) = tex_and_dims else {
            ui.label("Unable to decode selected page image.");
            return;
        };

        let avail = ui.available_size();
        let img_size = egui::vec2(dims[0] as f32, dims[1] as f32);
        let display_size = if app.fit_to_view {
            let scale = ((avail.x - 24.0) / img_size.x.max(1.0))
                .min((avail.y - 24.0) / img_size.y.max(1.0))
                .max(0.05);
            img_size * scale
        } else {
            img_size * app.zoom
        };

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let pad_x = ((avail.x - display_size.x) * 0.5).max(8.0);
                let pad_y = ((avail.y - display_size.y) * 0.5).max(8.0);
                let content_size =
                    egui::vec2(display_size.x + pad_x * 2.0, display_size.y + pad_y * 2.0);
                let (content_rect, resp) =
                    ui.allocate_exact_size(content_size, egui::Sense::drag());

                let img_rect = egui::Rect::from_min_size(
                    content_rect.min + egui::vec2(pad_x, pad_y),
                    display_size,
                );
                egui::Image::new((tex.id(), display_size)).paint_at(ui, img_rect);
                ui.painter().rect_stroke(
                    img_rect,
                    0.0,
                    egui::Stroke::new(1.0_f32, egui::Color32::from_gray(90)),
                    egui::StrokeKind::Outside,
                );

                if app.crop_mode {
                    handle_interactive_crop(app, ui, page_idx, img_rect);
                } else if app.dewarp_mode {
                    handle_interactive_dewarp(app, ui, page_idx, img_rect);
                } else if app.annotation_tool != AnnotationTool::None {
                    handle_interactive_annotation(app, ui, page_idx, img_rect);
                } else {
                    let is_pannable = display_size.x > avail.x || display_size.y > avail.y;
                    if is_pannable {
                        if resp.dragged() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                            ui.scroll_with_delta(resp.drag_delta());
                        } else if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                    }

                    if app.show_ocr_overlay {
                        render_ocr_overlay(app, ui, page_idx, img_rect);
                    }
                }
            });
    });
}

fn handle_interactive_crop(
    app: &mut ScannerApp,
    ui: &mut egui::Ui,
    page_idx: usize,
    img_rect: egui::Rect,
) {
    let Some(crop) = app
        .session
        .pages()
        .get(page_idx)
        .map(|p| p.transforms.crop.clamped())
    else {
        return;
    };

    let w = img_rect.width().max(1.0);
    let h = img_rect.height().max(1.0);
    let crop_rect = egui::Rect::from_min_max(
        egui::pos2(
            img_rect.left() + crop.left * w,
            img_rect.top() + crop.top * h,
        ),
        egui::pos2(
            img_rect.right() - crop.right * w,
            img_rect.bottom() - crop.bottom * h,
        ),
    );

    // Dimmed regions outside the crop box
    let mask_color = egui::Color32::from_rgba_unmultiplied(0, 0, 0, 120);
    let p = ui.painter();
    p.rect_filled(
        egui::Rect::from_min_max(img_rect.min, egui::pos2(img_rect.right(), crop_rect.top())),
        0.0,
        mask_color,
    );
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(img_rect.left(), crop_rect.bottom()),
            img_rect.max,
        ),
        0.0,
        mask_color,
    );
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(img_rect.left(), crop_rect.top()),
            egui::pos2(crop_rect.left(), crop_rect.bottom()),
        ),
        0.0,
        mask_color,
    );
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(crop_rect.right(), crop_rect.top()),
            egui::pos2(img_rect.right(), crop_rect.bottom()),
        ),
        0.0,
        mask_color,
    );

    let accent = accent_color(app.dark_mode);
    p.rect_stroke(
        crop_rect,
        0.0,
        egui::Stroke::new(2.0_f32, accent),
        egui::StrokeKind::Inside,
    );

    let handles = [
        (CropHandle::TopLeft, crop_rect.left_top()),
        (CropHandle::TopRight, crop_rect.right_top()),
        (CropHandle::BottomLeft, crop_rect.left_bottom()),
        (CropHandle::BottomRight, crop_rect.right_bottom()),
        (
            CropHandle::Left,
            egui::pos2(crop_rect.left(), crop_rect.center().y),
        ),
        (
            CropHandle::Right,
            egui::pos2(crop_rect.right(), crop_rect.center().y),
        ),
        (
            CropHandle::Top,
            egui::pos2(crop_rect.center().x, crop_rect.top()),
        ),
        (
            CropHandle::Bottom,
            egui::pos2(crop_rect.center().x, crop_rect.bottom()),
        ),
    ];

    for &(_, pos) in &handles {
        p.circle(
            pos,
            6.0,
            egui::Color32::WHITE,
            egui::Stroke::new(2.0_f32, accent),
        );
    }

    let interact_rect = img_rect.expand(12.0);
    let drag_resp = ui.interact(
        interact_rect,
        ui.make_persistent_id("crop_canvas_interact"),
        egui::Sense::drag(),
    );

    if drag_resp.drag_started() {
        if let Some(pointer) = drag_resp.interact_pointer_pos() {
            let mut best = None;
            let mut best_dist = 18.0f32;
            for &(kind, pos) in &handles {
                let d = pos.distance(pointer);
                if d < best_dist {
                    best_dist = d;
                    best = Some(kind);
                }
            }
            if best.is_none() && crop_rect.contains(pointer) {
                best = Some(CropHandle::Move);
            }
            if best.is_some() {
                app.session.record_undo_point();
                app.active_crop_handle = best;
            }
        }
    }

    if drag_resp.dragged() {
        if let Some(handle) = app.active_crop_handle {
            let delta = drag_resp.drag_delta();
            let dx = delta.x / w;
            let dy = delta.y / h;
            let mut next = crop;
            match handle {
                CropHandle::TopLeft => {
                    next.left += dx;
                    next.top += dy;
                }
                CropHandle::TopRight => {
                    next.right -= dx;
                    next.top += dy;
                }
                CropHandle::BottomLeft => {
                    next.left += dx;
                    next.bottom -= dy;
                }
                CropHandle::BottomRight => {
                    next.right -= dx;
                    next.bottom -= dy;
                }
                CropHandle::Left => next.left += dx,
                CropHandle::Right => next.right -= dx,
                CropHandle::Top => next.top += dy,
                CropHandle::Bottom => next.bottom -= dy,
                CropHandle::Move => {
                    let max_dx = next.right.min(1.0 - next.left);
                    let min_dx = -next.left;
                    let clamped_dx = dx.clamp(min_dx, max_dx);
                    let max_dy = next.bottom.min(1.0 - next.top);
                    let min_dy = -next.top;
                    let clamped_dy = dy.clamp(min_dy, max_dy);
                    next.left += clamped_dx;
                    next.right -= clamped_dx;
                    next.top += clamped_dy;
                    next.bottom -= clamped_dy;
                }
            }
            let next: CropRect = next.clamped();
            if let Some(page) = app.session.pages_mut().get_mut(page_idx) {
                page.transforms.crop = next;
            }
        }
    }

    if drag_resp.drag_stopped() && app.active_crop_handle.is_some() {
        app.active_crop_handle = None;
        let _ = app.session.save_manifest();
        app.invalidate_ocr();
    }
}

fn render_selected_block_bar(app: &mut ScannerApp, ui: &mut egui::Ui, page_idx: usize) {
    if !app.show_ocr_overlay || app.crop_mode {
        return;
    }
    let Some(block_idx) = app.selected_ocr_block else {
        return;
    };

    let (block_count, mut block_text, total_blocks) = {
        let Some(ref ocr) = app.ocr_result else {
            return;
        };
        let Some(page) = ocr.pages.iter().find(|p| p.page_index == page_idx) else {
            return;
        };
        let Some(block) = page.blocks.get(block_idx) else {
            return;
        };
        (page.blocks.len(), block.text.clone(), page.blocks.len())
    };
    let _ = total_blocks;

    let mut action: Option<&'static str> = None;
    let mut text_edited = false;

    egui::Frame::group(ui.style())
        .fill(accent_color(app.dark_mode).gamma_multiply(0.12))
        .stroke(egui::Stroke::new(1.0_f32, accent_color(app.dark_mode)))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("Block #{}", block_idx + 1));
                let edit_w = (ui.available_width() - 320.0).clamp(120.0, 360.0);
                if ui
                    .add(egui::TextEdit::singleline(&mut block_text).desired_width(edit_w))
                    .changed()
                {
                    text_edited = true;
                }

                if ui
                    .add_enabled(block_idx > 0, egui::Button::new("↑ Flow").small())
                    .on_hover_text("Move earlier in reading order")
                    .clicked()
                {
                    action = Some("up");
                }
                if ui
                    .add_enabled(
                        block_idx + 1 < block_count,
                        egui::Button::new("↓ Flow").small(),
                    )
                    .on_hover_text("Move later in reading order")
                    .clicked()
                {
                    action = Some("down");
                }
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(block_text.clone());
                    app.status_message = "Copied selected block text".to_string();
                }
                if ui
                    .small_button("Remove Selection")
                    .on_hover_text(
                        "Remove OCR box & text only; keep page image untouched (Backspace)",
                    )
                    .clicked()
                {
                    action = Some("remove_sel");
                }
                let del_btn = egui::Button::new(
                    egui::RichText::new("Delete Element").color(egui::Color32::WHITE),
                )
                .small()
                .fill(egui::Color32::from_rgb(192, 28, 40));
                if ui
                    .add(del_btn)
                    .on_hover_text("Erase region from page AND remove from OCR (Del)")
                    .clicked()
                {
                    action = Some("delete_elem");
                }
                if ui.small_button("Deselect").on_hover_text("Esc").clicked() {
                    action = Some("deselect");
                }
            });
        });
    ui.add_space(4.0);

    if text_edited {
        if let Some(ref mut ocr) = app.ocr_result {
            if let Some(p) = ocr.pages.iter_mut().find(|p| p.page_index == page_idx) {
                if let Some(b) = p.blocks.get_mut(block_idx) {
                    b.text = block_text;
                }
            }
            ocr.rebuild_exports_from_blocks();
        }
    }

    match action {
        Some("up") => app.reorder_ocr_block_flow(page_idx, block_idx, -1),
        Some("down") => app.reorder_ocr_block_flow(page_idx, block_idx, 1),
        Some("remove_sel") => app.remove_ocr_selection(page_idx, block_idx),
        Some("delete_elem") => app.delete_ocr_element(page_idx, block_idx),
        Some("deselect") => {
            app.selected_ocr_block = None;
            app.dragging_ocr_block = None;
        }
        _ => {}
    }
}

fn render_ocr_search_bar(app: &mut ScannerApp, ui: &mut egui::Ui) {
    if !app.show_search_bar || app.ocr_result.is_none() {
        return;
    }
    let mut jump: Option<isize> = None;
    let mut close_req = false;

    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Find:");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut app.search_query)
                    .hint_text("Search OCR text across all pages...")
                    .desired_width(220.0),
            );
            if resp.changed() {
                app.refresh_search_matches();
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                jump = Some(1);
                resp.request_focus();
            }
            if ui.small_button("Prev").clicked() {
                jump = Some(-1);
            }
            if ui.small_button("Next").clicked() {
                jump = Some(1);
            }
            let total = app.search_matches.len();
            if app.search_query.trim().is_empty() {
                ui.small("Type to search");
            } else if total == 0 {
                ui.colored_label(egui::Color32::from_rgb(246, 97, 81), "0 matches");
            } else {
                ui.small(format!("Match {} of {total}", app.search_match_idx + 1));
            }
            if ui.small_button("Close").clicked() {
                close_req = true;
            }
        });
    });
    ui.add_space(4.0);

    if let Some(d) = jump {
        app.jump_to_search_match(d);
    }
    if close_req {
        app.show_search_bar = false;
    }
}

fn handle_interactive_dewarp(
    app: &mut ScannerApp,
    ui: &mut egui::Ui,
    page_idx: usize,
    img_rect: egui::Rect,
) {
    let Some(mut quad) = app
        .session
        .pages()
        .get(page_idx)
        .map(|p| p.transforms.perspective.clamped())
    else {
        return;
    };

    let w = img_rect.width().max(1.0);
    let h = img_rect.height().max(1.0);
    let to_screen =
        |pt: [f32; 2]| egui::pos2(img_rect.left() + pt[0] * w, img_rect.top() + pt[1] * h);

    let pts = [
        to_screen(quad.tl),
        to_screen(quad.tr),
        to_screen(quad.br),
        to_screen(quad.bl),
    ];
    let accent = egui::Color32::from_rgb(46, 194, 126);
    let painter = ui.painter();
    for i in 0..4 {
        painter.line_segment(
            [pts[i], pts[(i + 1) % 4]],
            egui::Stroke::new(2.0_f32, accent),
        );
    }
    for &p in &pts {
        painter.circle(
            p,
            7.0,
            egui::Color32::WHITE,
            egui::Stroke::new(2.0_f32, accent),
        );
    }

    let interact_rect = img_rect.expand(14.0);
    let drag_resp = ui.interact(
        interact_rect,
        ui.make_persistent_id("dewarp_canvas_interact"),
        egui::Sense::drag(),
    );

    if drag_resp.drag_started() {
        if let Some(pointer) = drag_resp.interact_pointer_pos() {
            let mut best = None;
            let mut best_dist = 22.0f32;
            for (idx, &p) in pts.iter().enumerate() {
                let d = p.distance(pointer);
                if d < best_dist {
                    best_dist = d;
                    best = Some(idx);
                }
            }
            if best.is_some() {
                app.session.record_undo_point();
                app.active_dewarp_corner = best;
            }
        }
    }

    if drag_resp.dragged() {
        if let Some(corner_idx) = app.active_dewarp_corner {
            let delta = drag_resp.drag_delta();
            let dx = delta.x / w;
            let dy = delta.y / h;
            let target = match corner_idx {
                0 => &mut quad.tl,
                1 => &mut quad.tr,
                2 => &mut quad.br,
                _ => &mut quad.bl,
            };
            target[0] = (target[0] + dx).clamp(0.0, 1.0);
            target[1] = (target[1] + dy).clamp(0.0, 1.0);
            if let Some(page) = app.session.pages_mut().get_mut(page_idx) {
                page.transforms.perspective = quad.clamped();
            }
        }
    }

    if drag_resp.drag_stopped() && app.active_dewarp_corner.is_some() {
        app.active_dewarp_corner = None;
        let _ = app.session.save_manifest();
        app.invalidate_ocr();
        app.status_message =
            "Updated perspective quad (click 'Dewarp' again to preview)".to_string();
    }
}

fn handle_interactive_annotation(
    app: &mut ScannerApp,
    ui: &mut egui::Ui,
    page_idx: usize,
    img_rect: egui::Rect,
) {
    let Some(kind) = app.annotation_tool.kind() else {
        return;
    };
    let w = img_rect.width().max(1.0);
    let h = img_rect.height().max(1.0);
    let to_norm = |pos: egui::Pos2| -> [f32; 2] {
        [
            ((pos.x - img_rect.left()) / w).clamp(0.0, 1.0),
            ((pos.y - img_rect.top()) / h).clamp(0.0, 1.0),
        ]
    };

    let resp = ui.interact(
        img_rect,
        ui.make_persistent_id("annot_canvas_interact"),
        egui::Sense::drag(),
    );
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }

    if resp.drag_started() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let n = to_norm(pos);
            app.drawing_annotation = Some((n, n));
        }
    }
    if resp.dragged() {
        if let (Some(pos), Some((_, ref mut cur))) =
            (resp.interact_pointer_pos(), app.drawing_annotation.as_mut())
        {
            *cur = to_norm(pos);
        }
    }
    if resp.drag_stopped() {
        if let Some((a, b)) = app.drawing_annotation.take() {
            let x = a[0].min(b[0]);
            let y = a[1].min(b[1]);
            let rw = (a[0] - b[0]).abs();
            let rh = (a[1] - b[1]).abs();
            app.add_page_annotation(page_idx, kind, x, y, rw, rh);
        }
    }

    if let Some((a, b)) = app.drawing_annotation {
        let r = egui::Rect::from_two_pos(
            egui::pos2(img_rect.left() + a[0] * w, img_rect.top() + a[1] * h),
            egui::pos2(img_rect.left() + b[0] * w, img_rect.top() + b[1] * h),
        );
        let (fill, stroke) = match kind {
            AnnotationKind::RedactBlack => (
                egui::Color32::from_rgba_unmultiplied(18, 18, 18, 180),
                egui::Color32::BLACK,
            ),
            AnnotationKind::ErasePaper => (
                egui::Color32::from_rgba_unmultiplied(245, 245, 245, 190),
                egui::Color32::from_rgb(120, 120, 120),
            ),
            AnnotationKind::HighlightYellow => (
                egui::Color32::from_rgba_unmultiplied(255, 238, 88, 110),
                egui::Color32::from_rgb(245, 194, 17),
            ),
        };
        ui.painter().rect(
            r,
            1.0,
            fill,
            egui::Stroke::new(1.5_f32, stroke),
            egui::StrokeKind::Inside,
        );
    }
}

fn render_ocr_overlay(
    app: &mut ScannerApp,
    ui: &mut egui::Ui,
    page_idx: usize,
    img_rect: egui::Rect,
) {
    let Some(blocks) = app
        .ocr_result
        .as_ref()
        .and_then(|ocr| ocr.pages.iter().find(|p| p.page_index == page_idx))
        .map(|p| p.blocks.clone())
    else {
        return;
    };

    let mut clicked_idx: Option<(usize, String)> = None;
    let mut commit_move: Option<(usize, f32, f32)> = None;

    for (i, block) in blocks.iter().enumerate() {
        let bx = img_rect.left() + block.x.clamp(0.0, 1.0) * img_rect.width();
        let by = img_rect.top() + block.y.clamp(0.0, 1.0) * img_rect.height();
        let bw = (block.w.clamp(0.0, 1.0) * img_rect.width()).max(6.0);
        let bh = (block.h.clamp(0.0, 1.0) * img_rect.height()).max(6.0);
        let rect = egui::Rect::from_min_size(egui::pos2(bx, by), egui::vec2(bw, bh));

        let is_selected = app.selected_ocr_block == Some(i);
        let needle = app.search_query.trim().to_ascii_lowercase();
        let is_search_hit = app.show_search_bar
            && !needle.is_empty()
            && block.text.to_ascii_lowercase().contains(&needle);
        let resp = ui.interact(
            rect,
            ui.make_persistent_id(("ocr_box", page_idx, i)),
            egui::Sense::click_and_drag(),
        );

        if resp.drag_started() {
            app.selected_ocr_block = Some(i);
            app.dragging_ocr_block = Some((i, egui::Vec2::ZERO));
        }

        if resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some((drag_idx, ref mut total_delta)) = app.dragging_ocr_block {
                if drag_idx == i {
                    *total_delta += resp.drag_delta();
                }
            }
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }

        if resp.drag_stopped() {
            if let Some((drag_idx, total_delta)) = app.dragging_ocr_block.take() {
                if drag_idx == i {
                    let nx = block.x + total_delta.x / img_rect.width().max(1.0);
                    let ny = block.y + total_delta.y / img_rect.height().max(1.0);
                    commit_move = Some((i, nx, ny));
                }
            }
        }

        let stroke_color = if is_selected {
            egui::Color32::from_rgb(46, 194, 126)
        } else if is_search_hit {
            egui::Color32::from_rgb(245, 194, 17)
        } else if resp.hovered() {
            egui::Color32::from_rgb(98, 160, 234)
        } else {
            egui::Color32::from_rgb(53, 132, 228)
        };
        let fill = if is_selected {
            egui::Color32::from_rgba_unmultiplied(46, 194, 126, 48)
        } else if is_search_hit {
            egui::Color32::from_rgba_unmultiplied(246, 211, 45, 65)
        } else if resp.hovered() {
            egui::Color32::from_rgba_unmultiplied(53, 132, 228, 52)
        } else {
            egui::Color32::from_rgba_unmultiplied(53, 132, 228, 22)
        };

        ui.painter().rect(
            rect,
            2.0,
            fill,
            egui::Stroke::new(
                if is_selected || resp.hovered() {
                    1.8_f32
                } else {
                    1.0_f32
                },
                stroke_color,
            ),
            egui::StrokeKind::Inside,
        );

        // Draw live drag preview destination rectangle
        if let Some((drag_idx, delta)) = app.dragging_ocr_block {
            if drag_idx == i && delta.length_sq() > 1.0 {
                let ghost = rect.translate(delta);
                ui.painter().rect(
                    ghost,
                    2.0,
                    egui::Color32::from_rgba_unmultiplied(246, 211, 45, 55),
                    egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(246, 211, 45)),
                    egui::StrokeKind::Inside,
                );
            }
        }

        if resp.clicked() {
            clicked_idx = Some((i, block.text.clone()));
        }
        resp.on_hover_text(format!(
            "Drag to move · Click to select · Backspace: remove selection · Del: delete element\n{}",
            block.text
        ));
    }

    if let Some((idx, nx, ny)) = commit_move {
        app.move_ocr_block_visual(page_idx, idx, nx, ny);
    } else if let Some((idx, text)) = clicked_idx {
        app.selected_ocr_block = Some(idx);
        let preview: String = text.chars().take(40).collect();
        app.status_message = format!("Selected block #{}: \"{preview}\"", idx + 1);
    }
}
