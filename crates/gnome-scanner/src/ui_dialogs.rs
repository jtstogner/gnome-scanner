use crate::app::ScannerApp;
use crate::theme::accent_color;
use eframe::egui;
use scanner_core::{
    default_documents_folder, default_images_folder, default_scan_presets, today_date_string,
    ColorFilter, ScanPreset, StampKind,
};

pub(crate) fn render_all(app: &mut ScannerApp, ctx: &egui::Context) {
    render_settings_dialog(app, ctx);
    render_presets_dialog(app, ctx);
    render_print_dialog(app, ctx);
    render_batch_split_dialog(app, ctx);
    render_shortcuts_dialog(app, ctx);
    render_signature_dialog(app, ctx);
}

fn render_settings_dialog(app: &mut ScannerApp, ctx: &egui::Context) {
    if !app.show_settings_dialog {
        return;
    }
    let mut open = app.show_settings_dialog;
    let mut save_needed = false;

    egui::Window::new("Settings")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(500.0)
        .show(ctx, |ui| {
            ui.heading("Default Save Folders");
            ui.small(
                "Used when clicking Scan Image, Scan Document, or quick-saving from the inspector.",
            );
            ui.add_space(8.0);

            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.strong("Images Folder");
                ui.small(app.images_folder.display().to_string());
                ui.horizontal(|ui| {
                    if ui.button("Browse...").clicked() {
                        if let Some(dir) = rfd::FileDialog::new()
                            .set_title("Select Default Images Folder")
                            .set_directory(&app.images_folder)
                            .pick_folder()
                        {
                            app.images_folder = dir;
                            save_needed = true;
                        }
                    }
                    if ui.button("Reset Default").clicked() {
                        app.images_folder = default_images_folder();
                        save_needed = true;
                    }
                });
            });

            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.strong("Documents Folder");
                ui.small(app.documents_folder.display().to_string());
                ui.horizontal(|ui| {
                    if ui.button("Browse...").clicked() {
                        if let Some(dir) = rfd::FileDialog::new()
                            .set_title("Select Default Documents Folder")
                            .set_directory(&app.documents_folder)
                            .pick_folder()
                        {
                            app.documents_folder = dir;
                            save_needed = true;
                        }
                    }
                    if ui.button("Reset Default").clicked() {
                        app.documents_folder = default_documents_folder();
                        save_needed = true;
                    }
                });
            });

            ui.add_space(8.0);
            if ui
                .checkbox(
                    &mut app.auto_save_scans,
                    "Automatically save scanned images and documents to their configured folders",
                )
                .changed()
            {
                save_needed = true;
            }
        });

    app.show_settings_dialog = open;
    if save_needed {
        app.save_current_settings();
    }
}

fn render_presets_dialog(app: &mut ScannerApp, ctx: &egui::Context) {
    if !app.show_presets_dialog {
        return;
    }
    let mut open = app.show_presets_dialog;
    let mut save_needed = false;

    egui::Window::new("Manage Scan Presets")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .default_height(380.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("+ New Preset").clicked() {
                    app.presets.push(ScanPreset {
                        name: format!("Custom Preset {}", app.presets.len() + 1),
                        ..Default::default()
                    });
                    app.editing_preset_idx = Some(app.presets.len() - 1);
                    save_needed = true;
                }
                if ui
                    .button("Restore Defaults")
                    .on_hover_text("Reset preset list to the 4 built-in scan profiles")
                    .clicked()
                {
                    app.presets = default_scan_presets();
                    app.active_preset_idx = None;
                    app.editing_preset_idx = (!app.presets.is_empty()).then_some(0);
                    save_needed = true;
                }
            });
            ui.separator();

            if app.presets.is_empty() {
                ui.label("No scan presets configured.");
                return;
            }

            let cur_idx = app
                .editing_preset_idx
                .unwrap_or(0)
                .min(app.presets.len().saturating_sub(1));
            app.editing_preset_idx = Some(cur_idx);

            ui.columns(2, |cols| {
                cols[0].strong("Saved Presets");
                egui::ScrollArea::vertical()
                    .id_salt("presets_list_scroll")
                    .max_height(260.0)
                    .show(&mut cols[0], |ui| {
                        for (idx, preset) in app.presets.iter().enumerate() {
                            let selected = app.editing_preset_idx == Some(idx);
                            if ui.selectable_label(selected, &preset.name).clicked() {
                                app.editing_preset_idx = Some(idx);
                            }
                        }
                    });

                cols[0].add_space(6.0);
                let can_delete = app.presets.len() > 1;
                cols[0].horizontal(|ui| {
                    if ui.button("Duplicate").clicked() {
                        if let Some(copy) = app.presets.get(cur_idx).cloned() {
                            app.presets.push(ScanPreset {
                                name: format!("{} (Copy)", copy.name),
                                ..copy
                            });
                            app.editing_preset_idx = Some(app.presets.len() - 1);
                            save_needed = true;
                        }
                    }
                    if ui
                        .add_enabled(can_delete, egui::Button::new("Delete"))
                        .clicked()
                    {
                        app.presets.remove(cur_idx);
                        if app.active_preset_idx == Some(cur_idx) {
                            app.active_preset_idx = None;
                        }
                        app.editing_preset_idx = Some(cur_idx.min(app.presets.len() - 1));
                        save_needed = true;
                    }
                });

                let right = &mut cols[1];
                if let Some(preset) = app.presets.get_mut(cur_idx) {
                    right.strong("Edit Preset");
                    right.horizontal(|ui| {
                        ui.label("Name:");
                        if ui.text_edit_singleline(&mut preset.name).changed() {
                            save_needed = true;
                        }
                    });

                    let mut src_hint = preset.source_hint.clone().unwrap_or_default();
                    right.horizontal(|ui| {
                        ui.label("Source:");
                        if ui
                            .text_edit_singleline(&mut src_hint)
                            .on_hover_text(
                                "Optional match (e.g. Flatbed, ADF) or blank for current",
                            )
                            .changed()
                        {
                            preset.source_hint = if src_hint.trim().is_empty() {
                                None
                            } else {
                                Some(src_hint.trim().to_string())
                            };
                            save_needed = true;
                        }
                    });

                    right.horizontal(|ui| {
                        ui.label("Mode:");
                        egui::ComboBox::from_id_salt("edit_preset_mode")
                            .selected_text(&preset.mode)
                            .show_ui(ui, |ui| {
                                for m in ["Color", "Gray", "Lineart"] {
                                    if ui
                                        .selectable_value(&mut preset.mode, m.to_string(), m)
                                        .changed()
                                    {
                                        save_needed = true;
                                    }
                                }
                            });
                    });

                    right.horizontal(|ui| {
                        ui.label("DPI:");
                        egui::ComboBox::from_id_salt("edit_preset_dpi")
                            .selected_text(format!("{} DPI", preset.dpi))
                            .show_ui(ui, |ui| {
                                for dpi in [75u32, 150, 200, 300, 600, 1200] {
                                    if ui
                                        .selectable_value(
                                            &mut preset.dpi,
                                            dpi,
                                            format!("{dpi} DPI"),
                                        )
                                        .changed()
                                    {
                                        save_needed = true;
                                    }
                                }
                            });
                    });

                    let mut filter_idx = match preset.filter {
                        ColorFilter::Original => 0,
                        ColorFilter::Grayscale => 1,
                        ColorFilter::DocumentBw { .. } => 2,
                    };
                    let prev_f = filter_idx;
                    right.horizontal(|ui| {
                        ui.label("Filter:");
                        egui::ComboBox::from_id_salt("edit_preset_filter")
                            .selected_text(match filter_idx {
                                1 => "Grayscale",
                                2 => "Document B&W",
                                _ => "Original Color",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut filter_idx, 0, "Original Color");
                                ui.selectable_value(&mut filter_idx, 1, "Grayscale");
                                ui.selectable_value(&mut filter_idx, 2, "Document B&W");
                            });
                    });
                    if filter_idx != prev_f {
                        preset.filter = match filter_idx {
                            1 => ColorFilter::Grayscale,
                            2 => ColorFilter::DocumentBw { threshold: 155 },
                            _ => ColorFilter::Original,
                        };
                        save_needed = true;
                    }

                    save_needed |= right
                        .checkbox(&mut preset.auto_deskew, "Auto-Deskew after scan")
                        .changed();
                    save_needed |= right
                        .checkbox(&mut preset.auto_crop, "Auto-Crop margins after scan")
                        .changed();
                    save_needed |= right
                        .checkbox(&mut preset.remove_blanks, "Drop blank ADF pages")
                        .changed();

                    right.add_space(6.0);
                    if right.button("Apply Preset Now").clicked() {
                        app.apply_preset(cur_idx);
                    }
                }
            });
        });

    app.show_presets_dialog = open;
    if save_needed {
        app.save_current_settings();
    }
}

fn render_print_dialog(app: &mut ScannerApp, ctx: &egui::Context) {
    if !app.show_print_dialog {
        return;
    }
    let mut open = app.show_print_dialog;
    let mut do_print = false;
    let mut refresh_printers = false;

    egui::Window::new("Print Document")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(360.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Printer:");
                let sel_label = app
                    .selected_printer
                    .as_deref()
                    .unwrap_or("System Default Printer");
                egui::ComboBox::from_id_salt("printer_combo")
                    .width(210.0)
                    .selected_text(sel_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut app.selected_printer,
                            None,
                            "System Default Printer",
                        );
                        for p in &app.available_printers {
                            ui.selectable_value(&mut app.selected_printer, Some(p.clone()), p);
                        }
                    });
                if ui.small_button("Refresh").clicked() {
                    refresh_printers = true;
                }
            });

            ui.add_space(6.0);
            let mut copies = app.print_copies as i32;
            if ui
                .add(egui::Slider::new(&mut copies, 1..=20).text("Copies"))
                .changed()
            {
                app.print_copies = copies as u32;
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let print_btn =
                    egui::Button::new(egui::RichText::new("Print Now").color(egui::Color32::WHITE))
                        .fill(accent_color(app.dark_mode));
                if ui
                    .add_enabled(!app.session.is_empty() && !app.is_busy(), print_btn)
                    .clicked()
                {
                    do_print = true;
                }
                if ui.button("Cancel").clicked() {
                    app.show_print_dialog = false;
                }
            });
        });

    if !open {
        app.show_print_dialog = false;
    }
    if refresh_printers {
        app.available_printers = scanner_core::list_printers();
    }
    if do_print {
        app.show_print_dialog = false;
        app.start_print_pdf(ctx);
    }
}

fn render_batch_split_dialog(app: &mut ScannerApp, ctx: &egui::Context) {
    if !app.show_batch_split_dialog {
        return;
    }
    let mut open = app.show_batch_split_dialog;
    let mut run_split = false;

    egui::Window::new("Split Batch into Multiple PDFs")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(400.0)
        .show(ctx, |ui| {
            ui.label(format!(
                "Split the {} loaded page(s) into separate PDF files:",
                app.session.len()
            ));
            ui.add_space(6.0);
            ui.radio_value(
                &mut app.split_by_blanks,
                true,
                "Split on blank separator pages (drops separator sheets)",
            );
            ui.radio_value(
                &mut app.split_by_blanks,
                false,
                "Split every N pages (fixed page count)",
            );

            if !app.split_by_blanks {
                let mut n = app.split_every_n as i32;
                if ui
                    .add(egui::Slider::new(&mut n, 1..=25).text("Pages per PDF"))
                    .changed()
                {
                    app.split_every_n = n as usize;
                }
            }

            if app.ocr_result.is_some() {
                ui.add_space(4.0);
                ui.checkbox(
                    &mut app.split_searchable,
                    "Embed searchable OCR text layer in each PDF",
                );
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let go_btn = egui::Button::new(
                    egui::RichText::new("Choose Folder & Split...").color(egui::Color32::WHITE),
                )
                .fill(accent_color(app.dark_mode));
                if ui
                    .add_enabled(!app.session.is_empty() && !app.is_busy(), go_btn)
                    .clicked()
                {
                    run_split = true;
                }
                if ui.button("Cancel").clicked() {
                    app.show_batch_split_dialog = false;
                }
            });
        });

    if !open {
        app.show_batch_split_dialog = false;
    }
    if run_split {
        app.show_batch_split_dialog = false;
        app.export_split_pdfs_dialog(ctx);
    }
}

fn render_shortcuts_dialog(app: &mut ScannerApp, ctx: &egui::Context) {
    if !app.show_shortcuts_dialog {
        return;
    }
    let mut open = app.show_shortcuts_dialog;
    egui::Window::new("Keyboard Shortcuts & Controls")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .show(ctx, |ui| {
            egui::Grid::new("shortcuts_grid")
                .num_columns(2)
                .spacing([20.0, 6.0])
                .striped(true)
                .show(ui, |ui| {
                    let rows = [
                        ("Ctrl + Enter", "Start scan with current intent"),
                        ("Ctrl + O", "Import images or PDF files"),
                        ("Ctrl + S", "Export PDF or images"),
                        ("Ctrl + Z / Ctrl + Y", "Undo / Redo"),
                        ("Ctrl + F", "Search across OCR text"),
                        (
                            "Ctrl + Scroll / Ctrl + / -",
                            "Zoom in & out (cursor-centered)",
                        ),
                        ("Ctrl + 0", "Fit whole page to window"),
                        (
                            "Middle Mouse Drag",
                            "Pan canvas even while tools are active",
                        ),
                        ("Hold Space", "Temporarily peek raw unedited scan"),
                        ("[ / ]", "Rotate selected page 90° CCW / CW"),
                        (
                            "Backspace / Delete",
                            "Remove OCR selection / delete element or page",
                        ),
                        (
                            "Ctrl + Click / Shift + Click",
                            "Multi-select pages in sidebar",
                        ),
                        ("Esc", "Exit active canvas tool / close dialogs"),
                        ("? / F1", "Toggle this shortcuts dialog"),
                    ];
                    for (key, desc) in rows {
                        ui.strong(key);
                        ui.label(desc);
                        ui.end_row();
                    }
                });
        });
    app.show_shortcuts_dialog = open;
}

fn render_signature_dialog(app: &mut ScannerApp, ctx: &egui::Context) {
    if !app.show_signature_dialog {
        return;
    }
    let mut open = app.show_signature_dialog;
    let mut place_drawn = false;
    let mut import_img = false;
    let mut use_saved = false;
    let mut place_text = false;

    egui::Window::new("Signature & Date Stamp")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(480.0)
        .show(ctx, |ui| {
            ui.heading("Draw or Import Signature");
            ui.horizontal(|ui| {
                ui.label("Ink:");
                for (lbl, rgb) in [
                    ("Navy Ink", [20, 30, 90]),
                    ("Black", [18, 18, 18]),
                    ("Blue", [26, 95, 180]),
                    ("Red", [192, 28, 40]),
                ] {
                    ui.selectable_value(&mut app.sig_ink_color, rgb, lbl);
                }
            });

            let pad_size = egui::vec2(440.0, 140.0);
            let (pad_rect, pad_resp) = ui.allocate_exact_size(pad_size, egui::Sense::drag());
            ui.painter()
                .rect_filled(pad_rect, 4.0, egui::Color32::WHITE);
            ui.painter().rect_stroke(
                pad_rect,
                4.0,
                egui::Stroke::new(1.0_f32, egui::Color32::from_gray(170)),
                egui::StrokeKind::Inside,
            );
            // Baseline guide
            let line_y = pad_rect.bottom() - 32.0;
            ui.painter().line_segment(
                [
                    egui::pos2(pad_rect.left() + 18.0, line_y),
                    egui::pos2(pad_rect.right() - 18.0, line_y),
                ],
                egui::Stroke::new(1.0_f32, egui::Color32::from_gray(220)),
            );

            if pad_resp.drag_started() {
                if let Some(pos) = pad_resp.interact_pointer_pos() {
                    let nx = ((pos.x - pad_rect.left()) / pad_rect.width()).clamp(0.0, 1.0);
                    let ny = ((pos.y - pad_rect.top()) / pad_rect.height()).clamp(0.0, 1.0);
                    app.sig_active_stroke = Some(vec![[nx, ny]]);
                }
            }
            if pad_resp.dragged() {
                if let (Some(pos), Some(ref mut stroke)) = (
                    pad_resp.interact_pointer_pos(),
                    app.sig_active_stroke.as_mut(),
                ) {
                    let nx = ((pos.x - pad_rect.left()) / pad_rect.width()).clamp(0.0, 1.0);
                    let ny = ((pos.y - pad_rect.top()) / pad_rect.height()).clamp(0.0, 1.0);
                    if stroke
                        .last()
                        .map_or(true, |p| (p[0] - nx).hypot(p[1] - ny) > 0.004)
                    {
                        stroke.push([nx, ny]);
                    }
                }
            }
            if pad_resp.drag_stopped() {
                if let Some(stroke) = app.sig_active_stroke.take() {
                    if !stroke.is_empty() {
                        app.sig_strokes.push(stroke);
                    }
                }
            }

            let ink_c = egui::Color32::from_rgb(
                app.sig_ink_color[0],
                app.sig_ink_color[1],
                app.sig_ink_color[2],
            );
            for stroke in app.sig_strokes.iter().chain(app.sig_active_stroke.iter()) {
                if stroke.len() == 1 {
                    let p = stroke[0];
                    let sp = egui::pos2(
                        pad_rect.left() + p[0] * pad_rect.width(),
                        pad_rect.top() + p[1] * pad_rect.height(),
                    );
                    ui.painter().circle_filled(sp, 2.0, ink_c);
                } else {
                    for pair in stroke.windows(2) {
                        let p0 = egui::pos2(
                            pad_rect.left() + pair[0][0] * pad_rect.width(),
                            pad_rect.top() + pair[0][1] * pad_rect.height(),
                        );
                        let p1 = egui::pos2(
                            pad_rect.left() + pair[1][0] * pad_rect.width(),
                            pad_rect.top() + pair[1][1] * pad_rect.height(),
                        );
                        ui.painter()
                            .line_segment([p0, p1], egui::Stroke::new(2.5_f32, ink_c));
                    }
                }
            }

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let save_btn = egui::Button::new(
                    egui::RichText::new("Save & Place Signature").color(egui::Color32::WHITE),
                )
                .fill(accent_color(app.dark_mode));
                if ui
                    .add_enabled(!app.sig_strokes.is_empty(), save_btn)
                    .clicked()
                {
                    place_drawn = true;
                }
                if ui.button("Clear Pad").clicked() {
                    app.sig_strokes.clear();
                    app.sig_active_stroke = None;
                }
                if ui.button("Import PNG...").clicked() {
                    import_img = true;
                }
                if app
                    .saved_signature_path
                    .as_ref()
                    .is_some_and(|p| p.is_file())
                    && ui.button("Place Saved Signature").clicked()
                {
                    use_saved = true;
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.heading("Date & Text Stamp");
            ui.horizontal(|ui| {
                ui.label("Text:");
                ui.add(egui::TextEdit::singleline(&mut app.stamp_date_text).desired_width(220.0));
                if ui.small_button("Today").clicked() {
                    app.stamp_date_text = today_date_string();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Presets:");
                for preset in ["APPROVED", "PAID", "CONFIDENTIAL", "RECEIVED"] {
                    if ui.small_button(preset).clicked() {
                        app.stamp_date_text = format!("{preset} {}", today_date_string());
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Stamp color:");
                for (lbl, rgb) in [
                    ("Red", [192, 28, 40]),
                    ("Blue", [26, 95, 180]),
                    ("Black", [30, 30, 30]),
                ] {
                    ui.selectable_value(&mut app.stamp_text_color, rgb, lbl);
                }
            });
            ui.add_space(6.0);
            let txt_btn = egui::Button::new(
                egui::RichText::new("Place Text Stamp").color(egui::Color32::WHITE),
            )
            .fill(accent_color(app.dark_mode));
            if ui
                .add_enabled(!app.stamp_date_text.trim().is_empty(), txt_btn)
                .clicked()
            {
                place_text = true;
            }
        });

    app.show_signature_dialog = open;
    if (place_drawn && app.save_signature_from_strokes())
        || (import_img && app.import_signature_image_dialog())
    {
        app.show_signature_dialog = false;
    } else if use_saved {
        if let Some(path) = app.saved_signature_path.clone() {
            app.placing_stamp = Some(StampKind::Image { path });
            app.show_signature_dialog = false;
            app.crop_mode = false;
            app.dewarp_mode = false;
            app.book_split_mode = false;
            app.compare_mode = false;
            app.annotation_tool = crate::app::AnnotationTool::None;
            app.status_message = "Click on the page to place saved signature".to_string();
        }
    } else if place_text {
        app.placing_stamp = Some(StampKind::Text {
            text: app.stamp_date_text.trim().to_string(),
            color: app.stamp_text_color,
        });
        app.show_signature_dialog = false;
        app.crop_mode = false;
        app.dewarp_mode = false;
        app.book_split_mode = false;
        app.compare_mode = false;
        app.annotation_tool = crate::app::AnnotationTool::None;
        app.status_message = "Click on the page to place stamp".to_string();
    }
}
