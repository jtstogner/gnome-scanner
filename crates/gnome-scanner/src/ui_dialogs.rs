use crate::app::ScannerApp;
use crate::theme::accent_color;
use eframe::egui;
use scanner_core::{default_scan_presets, ColorFilter, ScanPreset};

pub(crate) fn render_all(app: &mut ScannerApp, ctx: &egui::Context) {
    render_presets_dialog(app, ctx);
    render_print_dialog(app, ctx);
    render_batch_split_dialog(app, ctx);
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
