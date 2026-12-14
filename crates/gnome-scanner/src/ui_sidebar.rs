use crate::app::ScannerApp;
use crate::theme::accent_color;
use eframe::egui;

pub(crate) fn render(app: &mut ScannerApp, ctx: &egui::Context) {
    let max_left = (ctx.screen_rect().width() * 0.28).max(190.0);
    egui::SidePanel::left("pages_sidebar")
        .resizable(true)
        .default_width(195.0)
        .width_range(160.0..=max_left)
        .show(ctx, |ui| {
            ui.set_max_width(ui.available_width());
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

            ui.separator();

            let page_count = app.session.len();
            let mut move_up_req: Option<usize> = None;
            let mut move_down_req: Option<usize> = None;
            let mut delete_req: Option<usize> = None;
            let mut dnd_move: Option<(usize, usize)> = None;

            egui::ScrollArea::vertical().show(ui, |ui| {
                for idx in 0..page_count {
                    let is_selected = app.selected_page == Some(idx);
                    let label = app.session.pages()[idx].label.clone();
                    let dpi = app.session.pages()[idx].dpi;
                    let thumb_opt = app.ensure_thumb_texture(ctx, idx);

                    let item_id = ui.make_persistent_id(format!("page_card_{idx}"));
                    let (_drop_rect, dropped_payload) = ui.dnd_drop_zone::<usize, ()>(
                        egui::Frame::group(ui.style())
                            .fill(if is_selected {
                                accent_color(app.dark_mode).gamma_multiply(0.20)
                            } else {
                                ui.visuals().faint_bg_color
                            })
                            .stroke(if is_selected {
                                egui::Stroke::new(1.5_f32, accent_color(app.dark_mode))
                            } else {
                                ui.visuals().widgets.noninteractive.bg_stroke
                            }),
                        |ui| {
                            ui.set_width(ui.available_width());
                            ui.dnd_drag_source(item_id, idx, |ui| {
                                if let Some(thumb) = thumb_opt {
                                    let size = thumb.size_vec2();
                                    let scale =
                                        (140.0 / size.x.max(1.0)).min(115.0 / size.y.max(1.0));
                                    let img_resp = ui.add(
                                        egui::Image::new((thumb.id(), size * scale))
                                            .sense(egui::Sense::click()),
                                    );
                                    if img_resp.clicked() {
                                        app.selected_page = Some(idx);
                                    }
                                }
                            });

                            ui.horizontal(|ui| {
                                if ui
                                    .selectable_label(is_selected, format!("#{} {label}", idx + 1))
                                    .clicked()
                                {
                                    app.selected_page = Some(idx);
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
                    if let Some(from_idx) = dropped_payload {
                        if *from_idx != idx {
                            dnd_move = Some((*from_idx, idx));
                        }
                    }
                    ui.add_space(4.0);
                }
            });

            if let Some((from_idx, to_idx)) = dnd_move {
                if app.session.move_page(from_idx, to_idx) {
                    app.selected_page = Some(to_idx);
                    app.invalidate_ocr();
                    app.status_message =
                        format!("Moved page {} to position {}", from_idx + 1, to_idx + 1);
                }
            } else if let Some(idx) = move_up_req {
                if let Some(new_idx) = app.session.move_up(idx) {
                    app.selected_page = Some(new_idx);
                    app.invalidate_ocr();
                }
            } else if let Some(idx) = move_down_req {
                if let Some(new_idx) = app.session.move_down(idx) {
                    app.selected_page = Some(new_idx);
                    app.invalidate_ocr();
                }
            } else if let Some(idx) = delete_req {
                if let Some(removed) = app.session.remove_page(idx) {
                    app.remove_thumb_from_cache(&removed.id);
                }
                app.invalidate_ocr();
                if app.session.is_empty() {
                    app.selected_page = None;
                } else if let Some(sel) = app.selected_page {
                    app.selected_page = Some(sel.min(app.session.len() - 1));
                }
            }
        });
}
