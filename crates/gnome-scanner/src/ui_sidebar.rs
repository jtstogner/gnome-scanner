use crate::app::ScannerApp;
use crate::theme::accent_color;
use eframe::egui;
use std::time::Duration;

fn handle_thumbnail_click(app: &mut ScannerApp, ctx: &egui::Context, idx: usize) {
    let (ctrl, shift) = ctx.input(|i| (i.modifiers.ctrl || i.modifiers.mac_cmd, i.modifiers.shift));
    if shift {
        let anchor = app.selected_page.unwrap_or(idx);
        let lo = anchor.min(idx);
        let hi = anchor.max(idx);
        app.selected_pages.clear();
        for p in lo..=hi {
            app.selected_pages.insert(p);
        }
        app.selected_page = Some(idx);
    } else if ctrl {
        if app.selected_pages.contains(&idx) {
            if app.selected_pages.len() > 1 {
                app.selected_pages.remove(&idx);
                if app.selected_page == Some(idx) {
                    app.selected_page = app.selected_pages.iter().next().copied();
                }
            }
        } else {
            app.selected_pages.insert(idx);
            app.selected_page = Some(idx);
        }
    } else {
        app.select_single_page(idx);
    }
}

pub(crate) fn render(app: &mut ScannerApp, ctx: &egui::Context) {
    let max_left = (ctx.screen_rect().width() * 0.28).max(190.0);
    egui::SidePanel::left("pages_sidebar")
        .resizable(true)
        .default_width(195.0)
        .width_range(160.0..=max_left)
        .show(ctx, |ui| {
            let panel_w = ui.available_width();
            let scroll_bar_w = ui.spacing().scroll.allocated_width();
            let content_w = (panel_w - scroll_bar_w - 4.0).max(120.0);
            ui.set_max_width(panel_w);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading(format!("Pages ({})", app.session.len()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            !app.session.is_empty() && !app.is_busy(),
                            egui::Button::new("Clear").small(),
                        )
                        .on_hover_text("Clear all pages from the current session")
                        .clicked()
                    {
                        app.session.clear();
                        app.selected_page = None;
                        app.selected_pages.clear();
                        app.selected_stamp_id = None;
                        app.duplex_front_count = None;
                        app.invalidate_ocr();
                        app.clear_texture_caches();
                    }
                });
            });

            // Quick batch tools: Remove Blanks & Manual Duplex Interleave
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        !app.session.is_empty() && !app.is_busy(),
                        egui::Button::new("Drop Blanks").small(),
                    )
                    .on_hover_text("Automatically detect and remove blank pages")
                    .clicked()
                {
                    app.remove_blank_pages_now();
                }

                match app.duplex_front_count {
                    None => {
                        if ui
                            .add_enabled(
                                !app.session.is_empty() && !app.is_busy(),
                                egui::Button::new("Duplex...").small(),
                            )
                            .on_hover_text(
                                "Mark current pages as front sides, then scan flipped backs",
                            )
                            .clicked()
                        {
                            app.duplex_front_count = Some(app.session.len());
                            app.status_message = format!(
                                "Marked {} front page(s). Scan flipped backs, then click Merge.",
                                app.session.len()
                            );
                        }
                    }
                    Some(front_count) => {
                        let ready = app.session.len() > front_count;
                        if ui
                            .add_enabled(
                                ready && !app.is_busy(),
                                egui::Button::new("Merge Duplex").small(),
                            )
                            .on_hover_text("Interleave front pages with back pages")
                            .clicked()
                        {
                            let rev = app.duplex_reverse_backs;
                            if app.session.interleave_duplex(front_count, rev) {
                                app.duplex_front_count = None;
                                app.invalidate_ocr();
                                app.status_message = "Interleaved front & back pages".to_string();
                            }
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("Cancel duplex merge")
                            .clicked()
                        {
                            app.duplex_front_count = None;
                        }
                    }
                }
            });

            if let Some(fronts) = app.duplex_front_count {
                ui.horizontal(|ui| {
                    ui.small(format!("Fronts: {fronts}"));
                    ui.checkbox(&mut app.duplex_reverse_backs, "Reverse backs");
                });
            }

            if app.selected_pages.len() > 1 {
                ui.add_space(4.0);
                egui::Frame::group(ui.style())
                    .fill(accent_color(app.dark_mode).gamma_multiply(0.14))
                    .show(ui, |ui| {
                        ui.small(format!(
                            "{} pages selected (Ctrl/Shift+Click)",
                            app.selected_pages.len()
                        ));
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(
                                    !app.is_busy(),
                                    egui::Button::new("Rotate 90°").small(),
                                )
                                .clicked()
                            {
                                app.rotate_selected_pages_cw();
                            }
                            if ui
                                .add_enabled(
                                    !app.is_busy(),
                                    egui::Button::new("Export PDF...").small(),
                                )
                                .clicked()
                            {
                                app.export_selected_pages_pdf_dialog(ctx);
                            }
                            if ui
                                .add_enabled(!app.is_busy(), egui::Button::new("Delete").small())
                                .clicked()
                            {
                                app.delete_selected_pages();
                            }
                        });
                    });
            }

            ui.separator();

            let page_count = app.session.len();
            let mut move_up_req: Option<usize> = None;
            let mut move_down_req: Option<usize> = None;
            let mut delete_req: Option<usize> = None;
            let mut dnd_move: Option<(usize, usize)> = None;
            let mut clicked_idx: Option<usize> = None;
            let mut any_pending_thumb = false;

            egui::ScrollArea::vertical()
                .max_width(panel_w)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_max_width(content_w);
                    let card_frame = egui::Frame::group(ui.style());
                    let card_pad = card_frame.total_margin().sum().x;
                    let card_inner_w = (content_w - card_pad - 6.0).max(100.0);
                    for idx in 0..page_count {
                        let is_primary = app.selected_page == Some(idx);
                        let is_multi = app.selected_pages.contains(&idx);
                        let label = app.session.pages()[idx].label.clone();
                        let dpi = app.session.pages()[idx].dpi;
                        let thumb_opt = app.ensure_thumb_texture(ctx, idx);
                        if thumb_opt.is_none() {
                            any_pending_thumb = true;
                        }

                        let item_id = ui.make_persistent_id(format!("page_card_{idx}"));
                        let (drop_resp, dropped_payload) = ui.dnd_drop_zone::<usize, ()>(
                            egui::Frame::group(ui.style())
                                .fill(if is_primary || is_multi {
                                    accent_color(app.dark_mode).gamma_multiply(0.20)
                                } else {
                                    ui.visuals().faint_bg_color
                                })
                                .stroke(if is_primary {
                                    egui::Stroke::new(2.0_f32, accent_color(app.dark_mode))
                                } else if is_multi {
                                    egui::Stroke::new(
                                        1.0_f32,
                                        accent_color(app.dark_mode).gamma_multiply(0.75),
                                    )
                                } else {
                                    ui.visuals().widgets.noninteractive.bg_stroke
                                }),
                            |ui| {
                                ui.set_width(card_inner_w);
                                ui.dnd_drag_source(item_id, idx, |ui| {
                                    let thumb_max_w = (card_inner_w - 4.0).clamp(80.0, 140.0);
                                    if let Some(thumb) = thumb_opt {
                                        let size = thumb.size_vec2();
                                        let scale = (thumb_max_w / size.x.max(1.0))
                                            .min(115.0 / size.y.max(1.0));
                                        let img_resp = ui.add(
                                            egui::Image::new((thumb.id(), size * scale))
                                                .sense(egui::Sense::click()),
                                        );
                                        if img_resp.clicked() {
                                            clicked_idx = Some(idx);
                                        }
                                    } else {
                                        let ph_w = (card_inner_w - 4.0).clamp(80.0, 130.0);
                                        let (box_rect, ph_resp) = ui.allocate_exact_size(
                                            egui::vec2(ph_w, 96.0),
                                            egui::Sense::click(),
                                        );
                                        ui.painter().rect_filled(
                                            box_rect,
                                            4.0,
                                            ui.visuals().extreme_bg_color,
                                        );
                                        ui.put(
                                            egui::Rect::from_center_size(
                                                box_rect.center(),
                                                egui::vec2(20.0, 20.0),
                                            ),
                                            egui::Spinner::new(),
                                        );
                                        if ph_resp.clicked() {
                                            clicked_idx = Some(idx);
                                        }
                                    }
                                });

                                ui.horizontal(|ui| {
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                    if ui
                                        .selectable_label(
                                            is_primary || is_multi,
                                            format!("#{} {label}", idx + 1),
                                        )
                                        .clicked()
                                    {
                                        clicked_idx = Some(idx);
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.small(format!("{dpi} DPI"));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .add_enabled(
                                                    !app.is_busy(),
                                                    egui::Button::new("×").small(),
                                                )
                                                .on_hover_text("Remove page (Delete)")
                                                .clicked()
                                            {
                                                delete_req = Some(idx);
                                            }
                                            if ui
                                                .add_enabled(
                                                    idx + 1 < page_count && !app.is_busy(),
                                                    egui::Button::new("↓").small(),
                                                )
                                                .on_hover_text("Move down")
                                                .clicked()
                                            {
                                                move_down_req = Some(idx);
                                            }
                                            if ui
                                                .add_enabled(
                                                    idx > 0 && !app.is_busy(),
                                                    egui::Button::new("↑").small(),
                                                )
                                                .on_hover_text("Move up")
                                                .clicked()
                                            {
                                                move_up_req = Some(idx);
                                            }
                                        },
                                    );
                                });
                            },
                        );
                        if drop_resp.response.contains_pointer()
                            && egui::DragAndDrop::has_payload_of_type::<usize>(ctx)
                        {
                            ui.painter().line_segment(
                                [
                                    drop_resp.response.rect.left_top(),
                                    drop_resp.response.rect.right_top(),
                                ],
                                egui::Stroke::new(3.0_f32, accent_color(app.dark_mode)),
                            );
                        }
                        if let Some(from_idx) = dropped_payload {
                            if *from_idx != idx {
                                dnd_move = Some((*from_idx, idx));
                            }
                        }
                        ui.add_space(4.0);
                    }
                });

            if any_pending_thumb {
                ctx.request_repaint_after(Duration::from_millis(60));
            }

            if let Some(idx) = clicked_idx {
                handle_thumbnail_click(app, ctx, idx);
            } else if let Some((from_idx, to_idx)) = dnd_move {
                if app.session.move_page(from_idx, to_idx) {
                    app.select_single_page(to_idx);
                    app.invalidate_ocr();
                    app.status_message =
                        format!("Moved page {} to position {}", from_idx + 1, to_idx + 1);
                }
            } else if let Some(idx) = move_up_req {
                if let Some(new_idx) = app.session.move_up(idx) {
                    app.select_single_page(new_idx);
                    app.invalidate_ocr();
                }
            } else if let Some(idx) = move_down_req {
                if let Some(new_idx) = app.session.move_down(idx) {
                    app.select_single_page(new_idx);
                    app.invalidate_ocr();
                }
            } else if let Some(idx) = delete_req {
                if let Some(removed) = app.session.remove_page(idx) {
                    app.remove_thumb_from_cache(&removed.id);
                }
                app.selected_pages.clear();
                app.invalidate_ocr();
                if app.session.is_empty() {
                    app.selected_page = None;
                } else {
                    let next = app.selected_page.unwrap_or(0).min(app.session.len() - 1);
                    app.select_single_page(next);
                }
            }
        });
}
