use eframe::egui::{self, Color32, Context, Pos2, Rect, RichText, Sense, Vec2};
use std::path::PathBuf;
use std::sync::mpsc::channel;

use crate::icc::{
    add_custom_icc_profile, apply_preview_transform, extract_file_date, extract_file_size,
    is_system_icc_path, is_user_icc_path, is_valid_icc_profile, path_to_icc_entry,
    remove_custom_icc_profile,
};
use crate::processing::{submit_print_jobs_direct_tiff, submit_print_jobs_sync};
use crate::types::{
    CustomSizeMode, IccPickerContext, IccProfileEntry, IccProfileFilter, IccProfileSource,
};
use crate::App;

/// Top-left `default_pos` that centers a window of `size` on screen.
/// Only applies the first time a window opens; egui then remembers the
/// user-dragged position for the session (keyed by window Id/title).
fn centered_default_pos(ctx: &egui::Context, size: egui::Vec2) -> egui::Pos2 {
    let screen = ctx.screen_rect();
    screen.center() - size / 2.0
}

impl App {
    pub(crate) fn show_printer_props(&mut self, ctx: &Context) {
        let Some(caps) = self.state.caps.clone() else {
            self.state.show_props = false;
            return;
        };
        let prev_page_size = self.state.selected_page_size_idx;

        let num_extra = caps.extra_options.len();
        let base_height = if num_extra > 0 { 280.0 } else { 180.0 };
        let extra_height = (num_extra as f32 * 28.0).min(350.0);
        let content_height = base_height + extra_height;

        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.35).clamp(340.0, 520.0);
        let height = (screen.height() * 0.7).clamp(220.0, content_height.max(400.0));

        egui::Window::new(format!("Properties — {}", caps.name))
            .collapsible(false)
            .resizable(true)
            .default_size([width, height])
            .default_pos(centered_default_pos(ctx, egui::vec2(width, height)))
            .show(ctx, |ui| {
                let combo_width = ui.available_width() * 0.55;

                egui::Grid::new("props_grid")
                    .num_columns(2)
                    .spacing([ui.available_width() * 0.03, 6.0])
                    .striped(true)
                    .show(ui, |ui| {
                        // ── Media Type ───────────────────────────────────
                        ui.label("Media Type:");
                        if caps.media_types.is_empty() {
                            ui.label(RichText::new("—").weak());
                        } else {
                            egui::ComboBox::from_id_salt("props_media")
                                .width(combo_width)
                                .selected_text(
                                    caps.media_types
                                        .get(self.state.props_media_idx)
                                        .map(|s| s.1.as_str())
                                        .unwrap_or("—"),
                                )
                                .show_ui(ui, |ui| {
                                    for (i, (_, label)) in caps.media_types.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut self.state.props_media_idx,
                                            i,
                                            label,
                                        );
                                    }
                                });
                        }
                        ui.end_row();

                        // ── Paper Size ───────────────────────────────────
                        ui.label("Paper Size:");
                        if caps.page_sizes.is_empty() {
                            ui.label(RichText::new("—").weak());
                        } else {
                            let ps_label = caps
                                .page_sizes
                                .get(self.state.selected_page_size_idx)
                                .map(|p| p.label.as_str())
                                .unwrap_or("—");
                            egui::ComboBox::from_id_salt("props_paper")
                                .width(combo_width)
                                .selected_text(ps_label)
                                .show_ui(ui, |ui| {
                                    for i in 0..caps.page_sizes.len() {
                                        let label = caps.page_sizes[i].label.clone();
                                        ui.selectable_value(
                                            &mut self.state.selected_page_size_idx,
                                            i,
                                            label,
                                        );
                                    }
                                });
                        }
                        ui.end_row();

                        // ── Input Slot / Source Tray ─────────────────────
                        if !caps.input_slots.is_empty() {
                            ui.label("Input Slot:");
                            egui::ComboBox::from_id_salt("props_slot")
                                .width(combo_width)
                                .selected_text(
                                    caps.input_slots
                                        .get(self.state.props_slot_idx)
                                        .map(|s| s.1.as_str())
                                        .unwrap_or("—"),
                                )
                                .show_ui(ui, |ui| {
                                    for (i, (_, label)) in caps.input_slots.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut self.state.props_slot_idx,
                                            i,
                                            label,
                                        );
                                    }
                                });
                            ui.end_row();
                        }
                    });

                // ── Additional CUPS options ───────────────────────────────────
                if !caps.extra_options.is_empty() {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(RichText::new("Advanced / Printer-specific").small().weak());
                    ui.add_space(4.0);

                    let remaining = ui.available_height() - 40.0;
                    egui::ScrollArea::vertical()
                        .id_salt("props_extra_scroll")
                        .max_height(remaining.max(100.0))
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            let extra_combo_width = ui.available_width() * 0.50;
                            egui::Grid::new("props_extra_grid")
                                .num_columns(2)
                                .spacing([ui.available_width() * 0.03, 6.0])
                                .striped(true)
                                .show(ui, |ui| {
                                    for opt in &caps.extra_options {
                                        let label_text = if opt.label.len() > 35 {
                                            format!("{:.32}...", opt.label)
                                        } else {
                                            opt.label.clone()
                                        };
                                        ui.label(label_text);

                                        let idx = self
                                            .state
                                            .extra_option_indices
                                            .entry(opt.key.clone())
                                            .or_insert(opt.default_idx);
                                        let sel_text = opt
                                            .choices
                                            .get(*idx)
                                            .map(|(_, l)| {
                                                if l.len() > 30 {
                                                    format!("{:.27}...", l)
                                                } else {
                                                    l.clone()
                                                }
                                            })
                                            .unwrap_or("—".to_string());

                                        egui::ComboBox::from_id_salt(format!(
                                            "props_extra_{}",
                                            opt.key
                                        ))
                                        .width(extra_combo_width)
                                        .selected_text(sel_text)
                                        .show_ui(
                                            ui,
                                            |ui| {
                                                for (i, (_, cl)) in opt.choices.iter().enumerate() {
                                                    let display_cl = if cl.len() > 35 {
                                                        format!("{:.32}...", cl)
                                                    } else {
                                                        cl.clone()
                                                    };
                                                    ui.selectable_value(idx, i, display_cl);
                                                }
                                            },
                                        );
                                        ui.end_row();
                                    }
                                });
                        });
                }

                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            self.state.show_props = false;
                        }
                    });
                });
            });

        if self.state.selected_page_size_idx != prev_page_size {
            self.relayout_queue();
        }
    }

    pub(crate) fn show_print_confirm(&mut self, ctx: &Context) {
        let Some(caps) = self.state.caps.clone() else {
            self.state.show_print_confirm = false;
            return;
        };
        let printer_name = self
            .state
            .printers
            .get(self.state.printer_idx)
            .map(|p| p.name.clone());
        let Some(printer_name) = printer_name else {
            self.state.show_print_confirm = false;
            return;
        };
        if self.state.pending_print_paths.is_empty() {
            self.state.show_print_confirm = false;
            return;
        };
        let temp_paths = self.state.pending_print_paths.clone();

        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.30).clamp(320.0, 480.0);
        let scale = (screen.height() / 1080.0).clamp(1.0, 1.5);
        let btn_size = [90.0 * scale, 30.0 * scale];

        egui::Window::new(
            RichText::new("Confirm Print")
                .strong()
                .color(Color32::WHITE),
        )
        .collapsible(false)
        .resizable(false)
        .fixed_size([width, 0.0])
        .default_pos(centered_default_pos(ctx, egui::vec2(width, 420.0)))
        .show(ctx, |ui| {
            ui.add_space(4.0);

            ui.label(RichText::new("Printer:").weak());
            ui.label(&printer_name);
            ui.add_space(4.0);

            let paper = caps
                .page_sizes
                .get(self.state.selected_page_size_idx)
                .map(|p| p.label.as_str())
                .unwrap_or("—");
            ui.label(RichText::new("Paper:").weak());
            ui.label(paper);
            ui.add_space(4.0);
            ui.label(RichText::new("Pages:").weak());
            ui.label(format!("{}", temp_paths.len()));
            ui.add_space(4.0);

            if !caps.media_types.is_empty() {
                let media = caps
                    .media_types
                    .get(self.state.props_media_idx)
                    .map(|m| m.1.as_str())
                    .unwrap_or("—");
                ui.label(RichText::new("Media Type:").weak());
                ui.label(media);
                ui.add_space(4.0);
            }

            if !caps.input_slots.is_empty() {
                let slot = caps
                    .input_slots
                    .get(self.state.props_slot_idx)
                    .map(|s| s.1.as_str())
                    .unwrap_or("—");
                ui.label(RichText::new("Input Slot:").weak());
                ui.label(slot);
                ui.add_space(4.0);
            }

            if !caps.extra_options.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("Additional Options:").weak());
                egui::ScrollArea::vertical()
                    .max_height(80.0)
                    .show(ui, |ui| {
                        for opt in &caps.extra_options {
                            if let Some(&idx) = self.state.extra_option_indices.get(&opt.key) {
                                if let Some((_, label)) = opt.choices.get(idx) {
                                    ui.label(format!("• {}: {}", opt.label, label));
                                }
                            }
                        }
                    });
            }

            ui.add_space(8.0);
            ui.separator();
            ui.label(RichText::new("lpr command:").weak());
            {
                let mut lpr_parts = vec![
                    format!("lpr -P '{}'", printer_name),
                    "-o print-scaling=none".to_string(),
                ];
                if let Some(ps) = caps.page_sizes.get(self.state.selected_page_size_idx) {
                    lpr_parts.push(format!("-o media={}", ps.name));
                }
                if let Some((key, _)) = caps.media_types.get(self.state.props_media_idx) {
                    lpr_parts.push(format!("-o media-type={}", key));
                }
                if let Some((key, _)) = caps.input_slots.get(self.state.props_slot_idx) {
                    lpr_parts.push(format!("-o media-source={}", key));
                }
                for opt in &caps.extra_options {
                    if let Some(&idx) = self.state.extra_option_indices.get(&opt.key) {
                        if let Some((choice_key, _)) = opt.choices.get(idx) {
                            lpr_parts.push(format!("-o {}={}", opt.key, choice_key));
                        }
                    }
                }
                lpr_parts.push("<file.pdf>".to_string());
                let cmd = lpr_parts.join(" ");
                egui::ScrollArea::horizontal()
                    .id_salt("lpr_cmd_scroll")
                    .show(ui, |ui| {
                        ui.label(RichText::new(&cmd).monospace().small().weak());
                    });
            }

            ui.add_space(12.0);

            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let print_btn = ui.add_sized(
                        btn_size,
                        egui::Button::new(RichText::new("Print").strong().color(Color32::WHITE)),
                    );
                    if print_btn.clicked() {
                        self.state.show_print_confirm = false;
                        let temp_paths_clone = temp_paths.clone();
                        let (tx, rx) = channel::<Result<(), String>>();
                        let (log_tx, log_rx) = channel::<String>();
                        self.state.print_rx = Some(rx);
                        self.state.print_log_rx = Some(log_rx);
                        self.state.log.push("Submitting print jobs...".into());
                        let caps = self.state.caps.clone();
                        let printer_idx = self.state.printer_idx;
                        let printers = self.state.printers.clone();
                        let selected_page_size_idx = self.state.selected_page_size_idx;
                        let props_media_idx = self.state.props_media_idx;
                        let props_slot_idx = self.state.props_slot_idx;
                        let extra_option_indices = self.state.extra_option_indices.clone();
                        let experimental = self.state.experimental_escp_image_placement;
                        // The direct-TIFF path has no PostScript translate, so to apply the
                        // experimental full-page placement force the PDF path when enabled.
                        let use_safe_8bit =
                            self.state.safe_8bit_tiff_print_path && !experimental;
                        std::thread::spawn(move || {
                            let result = if use_safe_8bit {
                                submit_print_jobs_direct_tiff(
                                    &temp_paths_clone,
                                    caps,
                                    printer_idx,
                                    &printers,
                                    selected_page_size_idx,
                                    props_media_idx,
                                    props_slot_idx,
                                    &extra_option_indices,
                                    &log_tx,
                                )
                            } else {
                                submit_print_jobs_sync(
                                    &temp_paths_clone,
                                    caps,
                                    printer_idx,
                                    &printers,
                                    selected_page_size_idx,
                                    props_media_idx,
                                    props_slot_idx,
                                    &extra_option_indices,
                                    &log_tx,
                                    experimental,
                                )
                            };
                            let _ = tx.send(result);
                        });
                        self.state.pending_print_paths.clear();
                    }

                    if ui
                        .add_sized(btn_size, egui::Button::new("Cancel"))
                        .clicked()
                    {
                        self.state.show_print_confirm = false;
                        for p in &temp_paths {
                            let _ = std::fs::remove_file(p);
                        }
                        self.state.pending_print_paths.clear();
                    }
                });
            });
        });
    }

    pub(crate) fn show_icc_picker(&mut self, ctx: &Context) {
        if self.state.icc_auto_switch_pending {
            self.state.icc_profile_filter = self.state.saved_icc_filter_for_restore;
            self.state.icc_auto_switch_pending = false;
        }

        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.50).clamp(600.0, 900.0);
        let height = (screen.height() * 0.70).clamp(500.0, 700.0);
        let scale = (screen.height() / 1080.0).clamp(1.0, 1.5);
        let btn_size = [90.0 * scale, 30.0 * scale];

        egui::Window::new("Select ICC Profile")
            .collapsible(false)
            .resizable(false)
            .min_size([width, height])
            .max_size([width, height])
            .default_pos(centered_default_pos(ctx, egui::vec2(width, height)))
            .show(ctx, |ui| {
                ui.add_space(8.0);

                // Profile filter radio buttons
                ui.horizontal(|ui| {
                    ui.label("Show:");
                    let previous_filter = self.state.icc_profile_filter;
                    ui.radio_value(
                        &mut self.state.icc_profile_filter,
                        IccProfileFilter::All,
                        "All profiles",
                    );
                    ui.radio_value(
                        &mut self.state.icc_profile_filter,
                        IccProfileFilter::System,
                        "System level profiles",
                    );
                    ui.radio_value(
                        &mut self.state.icc_profile_filter,
                        IccProfileFilter::User,
                        "User profiles",
                    );
                    ui.radio_value(
                        &mut self.state.icc_profile_filter,
                        IccProfileFilter::UserCurated,
                        "User Curated",
                    );
                    if previous_filter != self.state.icc_profile_filter {
                        use crate::app::save_settings;
                        use crate::types::{Engine, IccProfileFilter, Intent};

                        let engine_str = match self.state.engine {
                            Engine::Lanczos3 => "lanczos3",
                            Engine::Iterative => "iterative",
                            Engine::MitchellEwa => "mitchell",
                            Engine::MitchellEwaSharp => "mitchell-sharp",
                            Engine::Mks => "catmullrom",
                        };
                        let intent_str = match self.state.intent {
                            Intent::Perceptual => "perceptual",
                            Intent::Saturation => "saturation",
                            Intent::Relative => "relative",
                        };
                        let icc_filter_str = match self.state.icc_profile_filter {
                            IccProfileFilter::All => "all",
                            IccProfileFilter::System => "system",
                            IccProfileFilter::User => "user",
                            IccProfileFilter::UserCurated => "user_curated",
                        };
                        let printer_name = self
                            .state
                            .printers
                            .get(self.state.printer_idx)
                            .map(|p| p.name.clone());
                        save_settings(&crate::types::Settings {
                            current_dir: Some(
                                self.state.current_dir.to_string_lossy().into_owned(),
                            ),
                            printer_name,
                            page_size_name: self
                                .state
                                .caps
                                .as_ref()
                                .and_then(|c| c.page_sizes.get(self.state.selected_page_size_idx))
                                .map(|ps| ps.name.clone()),
                            engine: Some(engine_str.into()),
                            sharpen: Some(self.state.sharpen),
                            depth16: Some(self.state.depth16),
                            target_dpi: Some(self.state.target_dpi),
                            output_icc: self
                                .state
                                .output_icc
                                .as_ref()
                                .map(|e| e.path.to_string_lossy().into_owned()),
                            intent: Some(intent_str.into()),
                            bpc: Some(self.state.bpc),
                            output_dir: Some(self.state.output_dir.to_string_lossy().into_owned()),
                            user_border_in: None,
                            user_border_l: Some(self.state.user_border.left),
                            user_border_r: Some(self.state.user_border.right),
                            user_border_t: Some(self.state.user_border.top),
                            user_border_b: Some(self.state.user_border.bottom),
                            icc_filter: Some(icc_filter_str.into()),
                            show_log: Some(self.state.show_log),
                            extra_option_indices: Some(self.state.extra_option_indices.clone()),
                            media_type_key: self
                                .state
                                .caps
                                .as_ref()
                                .and_then(|c| c.media_types.get(self.state.props_media_idx))
                                .map(|(k, _)| k.clone()),
                            input_slot_key: self
                                .state
                                .caps
                                .as_ref()
                                .and_then(|c| c.input_slots.get(self.state.props_slot_idx))
                                .map(|(k, _)| k.clone()),
                            monitor_icc_override: self.state.monitor_icc_override.clone(),
                            use_metric: Some(self.state.use_metric),
                            safe_8bit_tiff_print_path: Some(self.state.safe_8bit_tiff_print_path),
                            experimental_escp_image_placement: Some(
                                self.state.experimental_escp_image_placement,
                            ),
                            cut_marks: Some(self.state.cut_marks.label().to_string()),
                        });
                    }

                    if self.state.icc_profile_filter == IccProfileFilter::UserCurated {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let can_remove = self
                                .state
                                .icc_picker_highlighted_path
                                .as_ref()
                                .and_then(|path| {
                                    self.state
                                        .icc_curated_profiles
                                        .iter()
                                        .find(|e| &e.path == path)
                                })
                                .map(|e| e.source == IccProfileSource::UserCurated)
                                .unwrap_or(false);
                            let btn_size = egui::Vec2::new(80.0, 24.0);
                            let add_btn = egui::Button::new("Add").min_size(btn_size);
                            if ui.add(add_btn).clicked() {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("ICC Profile", &["icc", "icm"])
                                    .pick_file()
                                {
                                    if !is_valid_icc_profile(&path) {
                                        self.state.log.push(format!("⚠ Selected file is not a valid ICC profile: {}", path.display()));
                                    } else if let Err(e) = add_custom_icc_profile(path.clone()) {
                                        self.state.log.push(format!("⚠ Failed to add curated profile: {}", e));
                                    } else if self.state.icc_curated_profiles.iter().any(|e| e.path == path) {
                                        self.state.log.push(format!("Profile is already in curated list: {}", path.display()));
                                    } else if let Some(entry) = path_to_icc_entry(&path) {
                                        self.state.icc_curated_profiles.push(entry);
                                        self.state.log.push(format!("Added curated ICC profile: {}", path.display()));
                                    } else {
                                        self.state.log.push(format!("⚠ Failed to read curated ICC profile: {}", path.display()));
                                    }
                                }
                            }
                            let remove_btn = egui::Button::new("Remove").min_size(btn_size);
                            if ui.add_enabled(can_remove, remove_btn).clicked() {
                                if let Some(ref path) = self.state.icc_picker_highlighted_path {
                                    if let Err(e) = remove_custom_icc_profile(path) {
                                        self.state.log.push(format!("⚠ Failed to remove curated profile: {}", e));
                                    } else {
                                        self.state.icc_curated_profiles.retain(|e| &e.path != path);
                                        self.state.icc_picker_highlighted_path = None;
                                        self.state.log.push("Removed curated ICC profile from list.".into());
                                    }
                                }
                            }
                        });
                    }

                });

                ui.add_space(8.0);

                // Search/filter input
                ui.horizontal(|ui| {
                    ui.label("Filter:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.state.icc_filter_text)
                            .hint_text("Search profiles...")
                            .desired_width(f32::INFINITY),
                    );
                });

                ui.add_space(8.0);

                // Profile list
                // Build merged display list: curated first, then scanned (deduped by path)
                let mut display_profiles: Vec<IccProfileEntry> = self.state.icc_curated_profiles.clone();
                let curated_paths: std::collections::HashSet<PathBuf> =
                    display_profiles.iter().map(|e| e.path.clone()).collect();
                for p in &self.state.icc_profiles {
                    if !curated_paths.contains(&p.path) {
                        display_profiles.push(p.clone());
                    }
                }

                let filter_lower = self.state.icc_filter_text.to_lowercase();
                let mut filtered: Vec<&IccProfileEntry> = display_profiles
                    .iter()
                    .filter(|p| {
                        let location_match = match self.state.icc_profile_filter {
                            IccProfileFilter::All => true,
                            IccProfileFilter::System => {
                                p.source == IccProfileSource::System
                                    || (p.source == IccProfileSource::UserCurated
                                        && is_system_icc_path(&p.path))
                            }
                            IccProfileFilter::User => {
                                p.source == IccProfileSource::User
                                    || (p.source == IccProfileSource::UserCurated
                                        && is_user_icc_path(&p.path))
                            }
                            IccProfileFilter::UserCurated => {
                                p.source == IccProfileSource::UserCurated
                            }
                        };

                        let text_match = filter_lower.is_empty()
                            || p.description.to_lowercase().contains(&filter_lower)
                            || p.file_name().to_lowercase().contains(&filter_lower)
                            || p.location().to_lowercase().contains(&filter_lower);

                        location_match && text_match
                    })
                    .collect();

                // For "All", sort curated first, then by description
                if self.state.icc_profile_filter == IccProfileFilter::All {
                    filtered.sort_by(|a, b| {
                        let a_curated = (a.source == IccProfileSource::UserCurated) as u8;
                        let b_curated = (b.source == IccProfileSource::UserCurated) as u8;
                        b_curated.cmp(&a_curated).then_with(|| {
                            a.description.to_lowercase().cmp(&b.description.to_lowercase())
                        })
                    });
                }

                let scroll_height = height - 200.0;

                egui::ScrollArea::vertical()
                    .max_height(scroll_height)
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.centered_and_justified(|ui| {
                                if display_profiles.is_empty() {
                                    ui.label("No ICC profiles found in standard directories.");
                                } else {
                                    ui.label("No profiles match your filter.");
                                }
                            });
                        } else {
                            use egui_extras::{Column, TableBuilder};

                            let table_width = ui.available_width();
                            let desc_width = table_width * 0.50;
                            let loc_width = table_width * 0.35;
                            let file_width = table_width * 0.15;

                            TableBuilder::new(ui)
                                .striped(true)
                                .resizable(true)
                                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                                .column(Column::initial(desc_width))
                                .column(Column::initial(loc_width))
                                .column(Column::initial(file_width))
                                .column(Column::remainder())
                                .header(20.0, |mut header| {
                                    header.col(|ui| {
                                        ui.strong("Description");
                                    });
                                    header.col(|ui| {
                                        ui.strong("Location");
                                    });
                                    header.col(|ui| {
                                        ui.strong("Filename");
                                    });
                                    header.col(|ui| {
                                        ui.strong("Date");
                                    });
                                })
                                .body(|mut body| {
                                    for profile in filtered {
                                        body.row(22.0, |mut row| {
                                            row.col(|ui| {
                                                let is_highlighted = self
                                                    .state
                                                    .icc_picker_highlighted_path
                                                    .as_ref()
                                                    == Some(&profile.path);
                                                let resp = ui
                                                    .selectable_label(is_highlighted, &profile.description);
                                                if resp.clicked() {
                                                    self.state.icc_picker_highlighted_path = Some(profile.path.clone());
                                                }
                                                if resp.double_clicked() {
                                                    match self.state.icc_picker_context {
                                                        IccPickerContext::Output => {
                                                            self.state.output_icc = Some(profile.clone());
                                                        }
                                                        IccPickerContext::Monitor => {
                                                            match std::fs::read(&profile.path) {
                                                                Ok(bytes) => {
                                                                    self.state.monitor_icc_override =
                                                                        Some(profile.path.to_string_lossy().into_owned());
                                                                    self.state.monitor_icc_profile = Some(bytes);
                                                                }
                                                                Err(e) => {
                                                                    self.state.log.push(format!(
                                                                        "Failed to read ICC {}: {}",
                                                                        profile.path.display(),
                                                                        e
                                                                    ));
                                                                }
                                                            }
                                                        }
                                                    }
                                                    self.state.show_icc_picker = false;
                                                    self.mark_preview_dirty();
                                                }
                                            });
                                            row.col(|ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&profile.location()).weak(),
                                                    )
                                                    .truncate(),
                                                );
                                            });
                                            row.col(|ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(profile.file_name())
                                                            .monospace()
                                                            .weak(),
                                                    )
                                                    .truncate(),
                                                );
                                            });
                                            row.col(|ui| {
                                                ui.label(RichText::new(&profile.date).weak());
                                            });
                                        });
                                    }
                                });
                        }
                    });

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    if ui
                        .add_sized(btn_size, egui::Button::new("Browse for File..."))
                        .clicked()
                    {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("ICC Profile", &["icc", "icm"])
                            .pick_file()
                        {
                            use crate::types::IccPickerContext;
                            match self.state.icc_picker_context {
                                IccPickerContext::Output => {
                                    let date = extract_file_date(&p);
                                    let description = if let Ok(bytes) = std::fs::read(&p) {
                                        if let Ok(profile) = lcms2::Profile::new_icc(&bytes) {
                                            profile
                                                .info(
                                                    lcms2::InfoType::Description,
                                                    lcms2::Locale::none(),
                                                )
                                                .unwrap_or_else(|| {
                                                    p.file_name()
                                                        .and_then(|n| n.to_str())
                                                        .unwrap_or("Unknown")
                                                        .to_string()
                                                })
                                        } else {
                                            p.file_name()
                                                .and_then(|n| n.to_str())
                                                .unwrap_or("Unknown")
                                                .to_string()
                                        }
                                    } else {
                                        p.file_name()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or("Unknown")
                                            .to_string()
                                    };
                                    let file_size = extract_file_size(&p);
                                    self.state.output_icc = Some(IccProfileEntry {
                                        path: p,
                                        description,
                                        date,
                                        file_size,
                                        source: IccProfileSource::User,
                                    });
                                }
                                IccPickerContext::Monitor => match std::fs::read(&p) {
                                    Ok(bytes) => {
                                        self.state.monitor_icc_override =
                                            Some(p.to_string_lossy().into_owned());
                                        self.state.monitor_icc_profile = Some(bytes);
                                    }
                                    Err(e) => {
                                        self.state.log.push(format!(
                                            "Failed to read ICC {}: {}",
                                            p.display(),
                                            e
                                        ));
                                    }
                                },
                            }
                            self.state.show_icc_picker = false;
                            self.mark_preview_dirty();
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_sized(btn_size, egui::Button::new("Close")).clicked() {
                            self.state.show_icc_picker = false;
                            self.state.icc_scan_rx = None;
                            self.state.icc_scan_pending = false;
                        }
                    });
                });
            });
    }

    pub(crate) fn show_icc_missing_alert(&mut self, ctx: &Context) {
        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.30).clamp(320.0, 480.0);
        let scale = (screen.height() / 1080.0).clamp(1.0, 1.5);
        let btn_size = [90.0 * scale, 30.0 * scale];

        egui::Window::new(
            RichText::new("ICC Profile Missing")
                .strong()
                .color(Color32::WHITE),
        )
        .collapsible(false)
        .resizable(false)
        .fixed_size([width, 0.0])
        .default_pos(centered_default_pos(ctx, egui::vec2(width, 260.0)))
        .show(ctx, |ui| {
            ui.add_space(8.0);
            ui.label(
                RichText::new("⚠")
                    .size(24.0)
                    .color(Color32::YELLOW),
            );
            ui.add_space(4.0);
            for line in self.state.icc_missing_alert_msg.lines() {
                ui.label(line);
            }
            ui.add_space(12.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_sized(btn_size, egui::Button::new("OK")).clicked() {
                        self.state.show_icc_missing_alert = false;
                        self.open_icc_picker_for_output();
                    }
                });
            });
        });
    }

    /// Compute crop-editor dimensions for a queued image given an inversion state.
    /// Returns (target_w, target_h, final_w, final_h).
    fn crop_editor_dimensions(
        &self,
        q: &vibeprint::layout_engine::QueuedImage,
        src_w: f32,
        src_h: f32,
        will_rotate: bool,
        inverted: bool,
    ) -> (f32, f32, f32, f32) {
        let (ia_w_in, ia_h_in) = self.imageable_size_in();
        let (w_in, h_in) = if q.fit_to_page {
            (ia_w_in, ia_h_in)
        } else {
            q.size.as_inches()
        };

        let src_landscape = src_w > src_h;
        let (oriented_w, oriented_h) = if src_landscape {
            (h_in, w_in)
        } else {
            (w_in, h_in)
        };

        let (target_w, target_h) = if q.force_original_orientation && inverted {
            (oriented_h, oriented_w)
        } else if will_rotate {
            (oriented_h, oriented_w)
        } else {
            (oriented_w, oriented_h)
        };

        let (final_w, final_h) =
            if q.border_type == vibeprint::layout_engine::BorderType::Outer
                && q.border_width_pt > 0.0
            {
                let border_in = q.border_width_pt / 72.0;
                let (expand_w, expand_h) = if inverted && !q.force_original_orientation {
                    (target_h, target_w)
                } else {
                    (target_w, target_h)
                };
                let (expanded_w, expanded_h) = (
                    expand_w + border_in * 2.0,
                    expand_h + border_in * 2.0,
                );
                if inverted && !q.force_original_orientation {
                    (expanded_h, expanded_w)
                } else {
                    (expanded_w, expanded_h)
                }
            } else if q.border_type == vibeprint::layout_engine::BorderType::Inner
                && q.border_width_pt > 0.0
            {
                let border_in = q.border_width_pt / 72.0;
                let (shrink_w, shrink_h) = if inverted && !q.force_original_orientation {
                    (target_h, target_w)
                } else {
                    (target_w, target_h)
                };
                let (shrunk_w, shrunk_h) = (
                    (shrink_w - border_in * 2.0).max(0.1),
                    (shrink_h - border_in * 2.0).max(0.1),
                );
                if inverted && !q.force_original_orientation {
                    (shrunk_h, shrunk_w)
                } else {
                    (shrunk_w, shrunk_h)
                }
            } else {
                (target_w, target_h)
            };

        (target_w, target_h, final_w, final_h)
    }

    pub(crate) fn show_crop_editor(&mut self, ctx: &Context) {
        let Some(queue_id) = self.state.crop_editor_queue_id else {
            self.state.show_crop_editor = false;
            return;
        };

        let Some(q) = self
            .state
            .queue
            .iter()
            .find(|qi| qi.id == queue_id)
            .cloned()
        else {
            self.state.show_crop_editor = false;
            return;
        };

        let Some(full_image) = self.state.full_images.get(&q.filepath).cloned() else {
            self.state.show_crop_editor = false;
            return;
        };

        // Extract data needed inside closure before borrowing
        let q_filepath_str = q.filepath.to_string_lossy().to_string();
        let q_fit_to_page = q.fit_to_page;
        let q_size = q.size;
        let q_src_size_px = q.src_size_px;
        let _q_border_type = q.border_type;
        let _q_border_width_pt = q.border_width_pt;
        let q_force_original_orientation = q.force_original_orientation;

        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.90).clamp(800.0, 1400.0);
        let height = (screen.height() * 0.90).clamp(700.0, 1000.0);
        let scale = (screen.height() / 1080.0).clamp(1.0, 1.5);
        let btn_size = [90.0 * scale, 30.0 * scale];

        egui::Window::new("Crop Editor")
            .collapsible(false)
            .resizable(true)
            .default_size([width, height])
            .default_pos(centered_default_pos(ctx, egui::vec2(width, height)))
            .show(ctx, |ui| {
                ui.add_space(8.0);

                // Get target aspect ratio from print size
                // IMPORTANT: Calculate what rotation the layout engine WILL decide
                // based on current source image vs target box, not what it WAS
                let (ia_w_in, ia_h_in) = self.imageable_size_in();
                let (w_in, h_in) = if q_fit_to_page {
                    (ia_w_in, ia_h_in)
                } else {
                    q_size.as_inches()
                };

                // Calculate if layout engine will rotate - same logic as layout_engine.rs
                // IMPORTANT: Use ORIGINAL dimensions, not swapped (inversion affects UVs, not will_rotate)
                let src_w = if let Some((sw, _sh)) = q_src_size_px {
                    sw as f32
                } else {
                    full_image.size[0] as f32
                };
                let src_h = if let Some((_sw, sh)) = q_src_size_px {
                    sh as f32
                } else {
                    full_image.size[1] as f32
                };

                // Determine image orientation and orient print size to match
                // (same logic as layout_engine.rs choose_orientation_for_flow_with_state)
                let src_landscape = src_w > src_h;
                let (oriented_w, oriented_h) = if src_landscape {
                    (h_in, w_in) // Swap for landscape images
                } else {
                    (w_in, h_in) // Keep as-is for portrait images
                };

                // Now calculate if rotation is needed within the oriented box
                let fitted_area_no_rotate = {
                    let s = (oriented_w / src_w).min(oriented_h / src_h);
                    let fw = src_w * s;
                    let fh = src_h * s;
                    fw * fh
                };
                let fitted_area_rotate = {
                    let s = (oriented_w / src_h).min(oriented_h / src_w);
                    let fw = src_h * s;
                    let fh = src_w * s;
                    fw * fh
                };
                let will_rotate = fitted_area_rotate > fitted_area_no_rotate;
                let will_rotate = if q_force_original_orientation {
                    false
                } else {
                    will_rotate
                };

                let (target_w, target_h, final_w, final_h) =
                    self.crop_editor_dimensions(&q, src_w, src_h, will_rotate, self.state.crop_editor_inverted);

                // Aspect for the crop selection box
                // When inverted, the rotation flip will cause the opposite aspect
                let crop_aspect = final_w / final_h;

                // Downsample image for preview if too large
                let max_preview_dim = 1024;
                let (img_w, img_h) = (full_image.size[0] as f32, full_image.size[1] as f32);
                let scale = (max_preview_dim as f32 / img_w.max(img_h)).min(1.0);

                // Load/create preview texture once and cache it
                let tex_name = format!("crop_preview_{}", q_filepath_str);
                let tex_name_path: std::path::PathBuf = tex_name.clone().into();
                let tex = if let Some(tex) = self.state.preview_textures.get(&tex_name_path) {
                    tex.clone()
                } else {
                    // Step 1: Start with full resolution image
                    let mut preview_img = full_image.clone();

                    // Step 2: Downscale BEFORE ICC transform (saves ~16× pixel work)
                    if scale < 1.0 {
                        let preview_w = (img_w * scale) as u32;
                        let preview_h = (img_h * scale) as u32;
                        let rgb_img = image::RgbImage::from_raw(
                            preview_img.size[0] as u32,
                            preview_img.size[1] as u32,
                            preview_img
                                .pixels
                                .iter()
                                .flat_map(|p| [p.r(), p.g(), p.b()])
                                .collect(),
                        )
                        .unwrap_or_else(|| {
                            image::RgbImage::new(
                                preview_img.size[0] as u32,
                                preview_img.size[1] as u32,
                            )
                        });
                        let resized = image::imageops::resize(
                            &rgb_img,
                            preview_w,
                            preview_h,
                            image::imageops::FilterType::CatmullRom,
                        );
                        preview_img = eframe::egui::ColorImage {
                            size: [preview_w as usize, preview_h as usize],
                            pixels: resized
                                .into_raw()
                                .chunks_exact(3)
                                .map(|p| Color32::from_rgb(p[0], p[1], p[2]))
                                .collect(),
                        };
                    }

                    // Step 3: Apply ICC transform on the (now smaller) preview
                    if let Some(ref monitor_profile) = self.state.monitor_icc_profile {
                        let mut pixel_bytes: Vec<u8> = preview_img
                            .pixels
                            .iter()
                            .flat_map(|c| [c.r(), c.g(), c.b()])
                            .collect();

                        let src_icc = self
                            .state
                            .embedded_icc_by_path
                            .get(&q.filepath)
                            .and_then(|v| v.as_deref());

                        if apply_preview_transform(
                            monitor_profile,
                            src_icc,
                            self.state.output_icc.as_ref().map(|e| &e.path),
                            &mut pixel_bytes,
                            self.state.intent.to_lcms(),
                            self.state.bpc,
                            false,
                        )
                        .is_some()
                        {
                            preview_img.pixels = pixel_bytes
                                .chunks_exact(3)
                                .map(|p| Color32::from_rgb(p[0], p[1], p[2]))
                                .collect();
                        }
                    }

                    let tex =
                        ctx.load_texture(&tex_name, preview_img, egui::TextureOptions::LINEAR);
                    self.state
                        .preview_textures
                        .insert(tex_name_path, tex.clone());
                    tex
                };

                // Inverted crop toggle
                ui.horizontal(|ui| {
                    let cb = ui.checkbox(&mut self.state.crop_editor_inverted, "Inverted Crop");

                    // Display the actual cell dimensions (don't swap for inverted)
                    if self.state.use_metric {
                        let mm_w = vibeprint::layout_engine::inches_to_mm(target_w);
                        let mm_h = vibeprint::layout_engine::inches_to_mm(target_h);
                        ui.label(format!("({:.1}\u{00d7}{:.1} mm cell)", mm_w, mm_h));
                    } else {
                        ui.label(format!("({:.1}\u{00d7}{:.1} in cell)", target_w, target_h));
                    }

                    if cb.changed() {
                        let inverted = self.state.crop_editor_inverted;
                        let (_target_w, _target_h, final_w, final_h) =
                            self.crop_editor_dimensions(&q, src_w, src_h, will_rotate, inverted);
                        // Reset crop to auto-calculated for the new orientation.
                        // When inverted, flip the rotation decision to match processor logic.
                        let will_rotate_for_uv = if q_force_original_orientation {
                            false
                        } else if inverted {
                            !will_rotate
                        } else {
                            will_rotate
                        };
                        let auto_uv = if let Some((sw, sh)) = q_src_size_px {
                            crate::utils::calc_crop_uv(final_w, final_h, sw, sh, will_rotate_for_uv, true, None)
                        } else {
                            (0.0, 0.0, 1.0, 1.0)
                        };
                        let (u0, v0, u1, v1) = auto_uv;
                        self.state.crop_editor_uv = auto_uv;
                        self.state.crop_editor_default_w = u1 - u0;
                        self.state.crop_editor_default_h = v1 - v0;
                        self.state.crop_editor_zoom = 1.0;
                        self.state.crop_editor_center = ((u0 + u1) / 2.0, (v0 + v1) / 2.0);
                    }
                });
                ui.add_space(8.0);

                let preview_aspect = img_w / img_h;

                // Central panel for image display
                let available_width = ui.available_width() - 16.0; // Small margin
                let available_height = ui.available_height() - 80.0; // Reserve space for buttons
                let image_rect = Rect::from_min_size(
                    ui.cursor().min,
                    Vec2::new(available_width, available_height),
                );

                // Calculate display size to fit image_rect while maintaining aspect ratio
                let rect_aspect = image_rect.width() / image_rect.height();
                let (display_w, display_h) = if preview_aspect > rect_aspect {
                    (image_rect.width(), image_rect.width() / preview_aspect)
                } else {
                    (image_rect.height() * preview_aspect, image_rect.height())
                };

                let image_display_rect =
                    Rect::from_center_size(image_rect.center(), Vec2::new(display_w, display_h));

                // Draw the image
                let painter = ui.painter_at(image_rect);
                painter.image(
                    tex.id(),
                    image_display_rect,
                    Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );

                // Calculate crop window rect in display coordinates
                let (u0, v0, u1, v1) = self.state.crop_editor_uv;
                let crop_w = (u1 - u0) * display_w;
                let crop_h = (v1 - v0) * display_h;
                let crop_rect = Rect::from_min_size(
                    image_display_rect.min + Vec2::new(u0 * display_w, v0 * display_h),
                    Vec2::new(crop_w, crop_h),
                );

                // Draw dimmed overlay outside crop (4 rectangles: top, bottom, left, right)
                let overlay_color = Color32::from_rgba_premultiplied(0, 0, 0, 180);
                // Top
                painter.rect_filled(
                    Rect::from_min_max(
                        image_display_rect.min,
                        Pos2::new(image_display_rect.max.x, crop_rect.min.y),
                    ),
                    0.0,
                    overlay_color,
                );
                // Bottom
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(image_display_rect.min.x, crop_rect.max.y),
                        image_display_rect.max,
                    ),
                    0.0,
                    overlay_color,
                );
                // Left
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(image_display_rect.min.x, crop_rect.min.y),
                        Pos2::new(crop_rect.min.x, crop_rect.max.y),
                    ),
                    0.0,
                    overlay_color,
                );
                // Right
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(crop_rect.max.x, crop_rect.min.y),
                        Pos2::new(image_display_rect.max.x, crop_rect.max.y),
                    ),
                    0.0,
                    overlay_color,
                );

                // Draw crop window outline with thicker border
                painter.rect_stroke(crop_rect, 0.0, egui::Stroke::new(3.0, Color32::WHITE));

                // Rule of thirds grid lines
                let thirds_color = Color32::from_rgba_premultiplied(255, 255, 255, 50);
                let thirds_stroke = egui::Stroke::new(1.0, thirds_color);
                // Vertical lines
                let v1 = crop_rect.min.x + crop_w / 3.0;
                let v2 = crop_rect.min.x + 2.0 * crop_w / 3.0;
                painter.line_segment(
                    [Pos2::new(v1, crop_rect.min.y), Pos2::new(v1, crop_rect.max.y)],
                    thirds_stroke,
                );
                painter.line_segment(
                    [Pos2::new(v2, crop_rect.min.y), Pos2::new(v2, crop_rect.max.y)],
                    thirds_stroke,
                );
                // Horizontal lines
                let h1 = crop_rect.min.y + crop_h / 3.0;
                let h2 = crop_rect.min.y + 2.0 * crop_h / 3.0;
                painter.line_segment(
                    [Pos2::new(crop_rect.min.x, h1), Pos2::new(crop_rect.max.x, h1)],
                    thirds_stroke,
                );
                painter.line_segment(
                    [Pos2::new(crop_rect.min.x, h2), Pos2::new(crop_rect.max.x, h2)],
                    thirds_stroke,
                );

                // Draw corner resize handle (bottom-right) - larger and more visible
                let handle_size = 16.0;
                let handle_rect = Rect::from_min_size(
                    Pos2::new(crop_rect.max.x - handle_size, crop_rect.max.y - handle_size),
                    Vec2::new(handle_size, handle_size),
                );
                let handle_color = if self.state.crop_editor_resizing {
                    Color32::from_rgb(100, 200, 255)
                } else {
                    Color32::WHITE
                };
                painter.rect_filled(handle_rect, 3.0, handle_color);
                painter.rect_stroke(handle_rect, 3.0, egui::Stroke::new(2.0, Color32::BLACK));
                // Draw diagonal lines to indicate resize direction
                let line_offset = 4.0;
                painter.line_segment(
                    [
                        handle_rect.min + Vec2::new(line_offset, handle_size - line_offset),
                        handle_rect.max - Vec2::new(line_offset, line_offset),
                    ],
                    egui::Stroke::new(2.0, Color32::BLACK),
                );

                // Get pointer position for interactions
                let pointer_pos = ui.input(|i| i.pointer.latest_pos());

                // 1. RESIZE HANDLE INTERACTION
                // Expand interaction area slightly beyond visual handle for easier grabbing
                let handle_interact_rect = handle_rect.expand(4.0);
                let handle_sense = Sense::click_and_drag();
                let handle_response = ui.allocate_rect(handle_interact_rect, handle_sense);

                // Only respond to primary (left) button drags
                let handle_primary_dragged = ui.input(|i| i.pointer.primary_down()) && handle_response.dragged();
                if handle_primary_dragged {
                    if !self.state.crop_editor_resizing {
                        self.state.crop_editor_resizing = true;
                        self.state.crop_editor_resize_start_pos = pointer_pos;
                        self.state.crop_editor_resize_start_uv = Some(self.state.crop_editor_uv);
                    }

                    if let Some(start_pos) = self.state.crop_editor_resize_start_pos {
                        if let Some(start_uv) = self.state.crop_editor_resize_start_uv {
                            let current_pos = pointer_pos.unwrap_or(start_pos);
                            let delta = current_pos - start_pos;

                            // Calculate resize - using diagonal drag with aspect ratio maintained
                            // Positive delta (drag down-right) = grow, negative = shrink
                            let delta_pixels = (delta.x + delta.y * crop_aspect) / 2.0;

                            // Convert pixel delta to UV delta based on current crop display size
                            let (su0, sv0, su1, sv1) = start_uv;
                            let start_crop_w_pixels = (su1 - su0) * display_w;
                            let uv_per_pixel = (su1 - su0) / start_crop_w_pixels.max(1.0);
                            let delta_u = delta_pixels * uv_per_pixel;

                            let current_crop_w = su1 - su0;
                            let _current_crop_h = sv1 - sv0;

                            // Grow/shrink from center while maintaining aspect
                            let new_crop_w = (current_crop_w + delta_u).max(0.05).min(1.0);
                            let new_crop_h = new_crop_w / crop_aspect;

                            let center_u = (su0 + su1) / 2.0;
                            let center_v = (sv0 + sv1) / 2.0;

                            // Calculate new bounds centered on same point
                            let mut new_u0 = center_u - new_crop_w / 2.0;
                            let mut new_v0 = center_v - new_crop_h / 2.0;
                            let mut new_u1 = new_u0 + new_crop_w;
                            let mut new_v1 = new_v0 + new_crop_h;

                            // Clamp to image bounds
                            if new_u0 < 0.0 {
                                new_u0 = 0.0;
                                new_u1 = new_crop_w;
                            }
                            if new_u1 > 1.0 {
                                new_u1 = 1.0;
                                new_u0 = 1.0 - new_crop_w;
                            }
                            if new_v0 < 0.0 {
                                new_v0 = 0.0;
                                new_v1 = new_crop_h;
                            }
                            if new_v1 > 1.0 {
                                new_v1 = 1.0;
                                new_v0 = 1.0 - new_crop_h;
                            }

                            self.state.crop_editor_uv = (new_u0, new_v0, new_u1, new_v1);
                            // Update center and zoom for consistent scroll wheel behavior
                            self.state.crop_editor_center =
                                ((new_u0 + new_u1) / 2.0, (new_v0 + new_v1) / 2.0);
                            // Calculate zoom as ratio of current to default dimension
                            let current_w = new_u1 - new_u0;
                            self.state.crop_editor_zoom =
                                current_w / self.state.crop_editor_default_w;
                        }
                    }
                } else {
                    self.state.crop_editor_resizing = false;
                    self.state.crop_editor_resize_start_pos = None;
                    self.state.crop_editor_resize_start_uv = None;
                }

                // 2. CROP WINDOW DRAG INTERACTION
                if !self.state.crop_editor_resizing {
                    let crop_sense = Sense::click_and_drag();
                    let crop_response = ui.allocate_rect(crop_rect, crop_sense);

                    // Only respond to primary (left) button drags to allow right-click for inversion toggle
                    let primary_dragged = ui.input(|i| i.pointer.primary_down()) && crop_response.dragged();
                    if primary_dragged {
                        if !self.state.crop_editor_dragging {
                            self.state.crop_editor_dragging = true;
                            self.state.crop_editor_drag_start = pointer_pos;
                            self.state.crop_editor_drag_start_uv = Some(self.state.crop_editor_uv);
                        }

                        if let Some(start_pos) = self.state.crop_editor_drag_start {
                            if let Some(start_uv) = self.state.crop_editor_drag_start_uv {
                                let current_pos = pointer_pos.unwrap_or(start_pos);
                                let delta = current_pos - start_pos;
                                let delta_uv = Vec2::new(delta.x / display_w, delta.y / display_h);
                                let (su0, sv0, su1, sv1) = start_uv;

                                let crop_w_uv = su1 - su0;
                                let crop_h_uv = sv1 - sv0;

                                // Calculate new position clamped to image bounds
                                let new_u0 = (su0 + delta_uv.x).max(0.0).min(1.0 - crop_w_uv);
                                let new_v0 = (sv0 + delta_uv.y).max(0.0).min(1.0 - crop_h_uv);
                                let new_u1 = new_u0 + crop_w_uv;
                                let new_v1 = new_v0 + crop_h_uv;

                                self.state.crop_editor_uv = (new_u0, new_v0, new_u1, new_v1);
                                // Update center position for zoom operations
                                self.state.crop_editor_center =
                                    ((new_u0 + new_u1) / 2.0, (new_v0 + new_v1) / 2.0);
                            }
                        }
                    } else {
                        self.state.crop_editor_dragging = false;
                        self.state.crop_editor_drag_start = None;
                        self.state.crop_editor_drag_start_uv = None;
                    }
                }

                // 2.5 INVERTED CROP TOGGLE (right-click on image, secondary shortcut)
                let invert_sense = Sense::click();
                let invert_response = ui.allocate_rect(image_rect, invert_sense);
                if !self.state.crop_editor_dragging
                    && !self.state.crop_editor_resizing
                    && invert_response.clicked_by(egui::PointerButton::Secondary)
                {
                    self.state.crop_editor_inverted = !self.state.crop_editor_inverted;
                    let inverted = self.state.crop_editor_inverted;
                    let (_target_w, _target_h, final_w, final_h) =
                        self.crop_editor_dimensions(&q, src_w, src_h, will_rotate, inverted);
                    // Reset crop to auto-calculated for the new orientation.
                    // When inverted, flip the rotation decision to compute opposite aspect.
                    let will_rotate_for_uv = if q_force_original_orientation {
                        false
                    } else if inverted {
                        !will_rotate
                    } else {
                        will_rotate
                    };
                    let auto_uv = if let Some((sw, sh)) = q_src_size_px {
                        crate::utils::calc_crop_uv(
                            final_w,
                            final_h,
                            sw,
                            sh,
                            will_rotate_for_uv,
                            true,
                            None,
                        )
                    } else {
                        (0.0, 0.0, 1.0, 1.0)
                    };
                    let (u0, v0, u1, v1) = auto_uv;
                    self.state.crop_editor_uv = auto_uv;
                    self.state.crop_editor_default_w = u1 - u0;
                    self.state.crop_editor_default_h = v1 - v0;
                    self.state.crop_editor_zoom = 1.0;
                    self.state.crop_editor_center = ((u0 + u1) / 2.0, (v0 + v1) / 2.0);
                }

                // 3. MOUSE WHEEL ZOOM (when hovering over image)
                let image_sense = Sense::hover();
                let image_response = ui.allocate_rect(image_rect, image_sense);

                if image_response.hovered()
                    && !self.state.crop_editor_dragging
                    && !self.state.crop_editor_resizing
                {
                    let scroll_delta = ui.input(|i| i.raw_scroll_delta);
                    if scroll_delta.y != 0.0 {
                        let zoom_delta = 1.0 + (scroll_delta.y * 0.001).clamp(-0.5, 0.5);
                        let (center_u, center_v) = self.state.crop_editor_center;

                        // Get the default dimensions stored at editor open time
                        let default_w = self.state.crop_editor_default_w;
                        let default_h = self.state.crop_editor_default_h;

                        // Update zoom level and calculate new dimensions
                        let new_zoom = (self.state.crop_editor_zoom * zoom_delta).max(0.05);
                        self.state.crop_editor_zoom = new_zoom;

                        // Scale from default dimensions (always maintain aspect ratio)
                        let mut new_w = default_w * new_zoom;
                        let mut new_h = default_h * new_zoom;

                        // Clamp to image bounds while maintaining aspect ratio
                        // If we hit a bound, scale both dimensions proportionally
                        let max_w = center_u.min(1.0 - center_u) * 2.0; // Max width that fits at center
                        let max_h = center_v.min(1.0 - center_v) * 2.0; // Max height that fits at center

                        let scale_w = if new_w > max_w { max_w / new_w } else { 1.0 };
                        let scale_h = if new_h > max_h { max_h / new_h } else { 1.0 };
                        let scale = scale_w.min(scale_h);

                        new_w *= scale;
                        new_h *= scale;

                        // Enforce minimum size
                        if new_w < 0.05 {
                            let min_scale = 0.05 / new_w;
                            new_w = 0.05;
                            new_h *= min_scale;
                        }

                        // Calculate final bounds centered on current center
                        let half_w = new_w / 2.0;
                        let half_h = new_h / 2.0;
                        let new_u0 = (center_u - half_w).max(0.0);
                        let new_v0 = (center_v - half_h).max(0.0);
                        let new_u1 = (new_u0 + new_w).min(1.0);
                        let new_v1 = (new_v0 + new_h).min(1.0);

                        self.state.crop_editor_uv = (new_u0, new_v0, new_u1, new_v1);
                    }
                }

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);

                // Buttons
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Apply button (rightmost due to right_to_left layout)
                        let apply_btn = ui.add_sized(
                            btn_size,
                            egui::Button::new(
                                RichText::new("Apply").strong().color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(60, 120, 200)),
                        );
if apply_btn.clicked() {
                             // Save UVs to queue item
                             if let Some(item) =
                                 self.state.queue.iter_mut().find(|qi| qi.id == queue_id)
                             {
                                 let (u0, v0, u1, v1) = self.state.crop_editor_uv;
                                 item.crop_u0 = Some(u0);
                                 item.crop_v0 = Some(v0);
                                 item.crop_u1 = Some(u1);
                                 item.crop_v1 = Some(v1);
                                 item.crop_inverted = self.state.crop_editor_inverted;
                                 self.relayout_queue();
                             }
                             self.state.show_crop_editor = false;
                        }

                        // Reset button (middle)
                        if ui.add_sized(btn_size, egui::Button::new("Reset")).clicked() {
                            let inverted = self.state.crop_editor_inverted;
                            let (_target_w, _target_h, final_w, final_h) =
                                self.crop_editor_dimensions(&q, src_w, src_h, will_rotate, inverted);
                            // Reset to auto-calculated centered crop
                            // Use final_w/final_h which accounts for crop_editor_inverted.
                            // When inverted, flip the rotation decision to match processor logic.
                            let will_rotate_for_uv = if q_force_original_orientation {
                                false
                            } else if inverted {
                                !will_rotate
                            } else {
                                will_rotate
                            };
                            let auto_uv = if let Some((sw, sh)) = q_src_size_px {
                                crate::utils::calc_crop_uv(
                                    final_w, final_h, sw, sh, will_rotate_for_uv, true, None,
                                )
                            } else {
                                (0.0, 0.0, 1.0, 1.0)
                            };
                            self.state.crop_editor_uv = auto_uv;
                            // Reset default dimensions, zoom and center to match the auto-calculated crop
                            let (u0, v0, u1, v1) = auto_uv;
                            self.state.crop_editor_default_w = u1 - u0;
                            self.state.crop_editor_default_h = v1 - v0;
                            self.state.crop_editor_zoom = 1.0;
                            self.state.crop_editor_center = ((u0 + u1) / 2.0, (v0 + v1) / 2.0);
                        }

                        // Cancel button (leftmost due to right_to_left layout)
                        if ui
                            .add_sized(btn_size, egui::Button::new("Cancel"))
                            .clicked()
                        {
                            self.state.show_crop_editor = false;
                        }

                        ui.add_space(20.0);

                        // Instruction text on the left
                        let instruction = "Drag to move selection, resize with scroll wheel, right-click to inverse crop";
                        ui.label(
                            egui::RichText::new(instruction)
                                .color(Color32::from_gray(200))
                                .size(14.0),
                        );
                    });
                });
            });
    }

    pub(crate) fn show_custom_size_modal(&mut self, ctx: &Context) {
        let (ia_w_in, ia_h_in) = self.imageable_size_in();

        // Compute aspect ratio from staged or selected queue item
        let aspect: Option<f32> = if let Some(src) = self.state.staged_source_image.as_ref() {
            let [w, h] = src.size;
            if h > 0 {
                Some(w as f32 / h as f32)
            } else {
                None
            }
        } else if let Some(qi) = self.selected_queue() {
            qi.src_size_px
                .map(|(w, h)| if h > 0 { w as f32 / h as f32 } else { 1.0 })
        } else {
            None
        };

        // Convert input values if unit preference changed while modal was open
        if self.state.use_metric != self.state.custom_size_input_is_metric {
            let convert = |s: &mut String, f: fn(f32) -> f32| {
                if let Ok(v) = s.parse::<f32>() {
                    *s = format!("{:.3}", f(v));
                }
            };
            if self.state.use_metric {
                convert(
                    &mut self.state.custom_size_w_str,
                    vibeprint::layout_engine::inches_to_mm,
                );
                convert(
                    &mut self.state.custom_size_h_str,
                    vibeprint::layout_engine::inches_to_mm,
                );
                convert(
                    &mut self.state.custom_size_long_str,
                    vibeprint::layout_engine::inches_to_mm,
                );
            } else {
                convert(
                    &mut self.state.custom_size_w_str,
                    vibeprint::layout_engine::mm_to_inches,
                );
                convert(
                    &mut self.state.custom_size_h_str,
                    vibeprint::layout_engine::mm_to_inches,
                );
                convert(
                    &mut self.state.custom_size_long_str,
                    vibeprint::layout_engine::mm_to_inches,
                );
            }
            self.state.custom_size_input_is_metric = self.state.use_metric;
        }

        let to_inches = |val: f32| -> f32 {
            if self.state.use_metric {
                vibeprint::layout_engine::mm_to_inches(val)
            } else {
                val
            }
        };

        let mut close = false;
        let mut confirmed: Option<(f32, f32)> = None;
        let mut parsed_w: Option<f32> = None;
        let mut parsed_h: Option<f32> = None;

        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.25).clamp(320.0, 450.0);
        let height = (screen.height() * 0.22).clamp(180.0, 260.0);

        egui::Window::new("Custom Print Size")
            .collapsible(false)
            .resizable(false)
            .fixed_size([width, height])
            .default_pos(centered_default_pos(ctx, egui::vec2(width, height)))
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Printable area: {}",
                            if self.state.use_metric {
                                let (w_mm, h_mm) = (
                                    vibeprint::layout_engine::inches_to_mm(ia_w_in),
                                    vibeprint::layout_engine::inches_to_mm(ia_h_in),
                                );
                                format!("{:.1} × {:.1} mm", w_mm, h_mm)
                            } else {
                                format!("{:.2}\" × {:.2}\"", ia_w_in, ia_h_in)
                            }
                        ))
                        .color(Color32::WHITE)
                        .size(11.0),
                    );
                });
                ui.add_space(6.0);

                // Two-pane layout: left for mode selection, right for inputs
                ui.horizontal(|ui| {
                    // ── Left pane: Mode selection ─────────────────────────────
                    ui.vertical(|ui| {
                        ui.set_width(120.0);
                        ui.add_space(4.0);
                        ui.radio_value(
                            &mut self.state.custom_size_mode,
                            CustomSizeMode::Specific,
                            "Specific size",
                        );
                        ui.add_space(8.0);
                        ui.radio_value(
                            &mut self.state.custom_size_mode,
                            CustomSizeMode::LongSide,
                            "Long side",
                        );
                    });

                    ui.add_space(8.0);

                    // ── Right pane: Input area (fixed height) ───────────────
                    ui.vertical(|ui| {
                        ui.set_min_width(180.0);
                        ui.set_min_height(100.0);

                        match self.state.custom_size_mode {
                            CustomSizeMode::Specific => {
                                ui.label("Print size:");
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label("W");
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut self.state.custom_size_w_str,
                                        )
                                        .desired_width(60.0),
                                    );
                                    ui.label("× H");
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut self.state.custom_size_h_str,
                                        )
                                        .desired_width(60.0),
                                    );
                                    ui.label(if self.state.use_metric { "mm" } else { "in" });
                                });
                                parsed_w = self
                                    .state
                                    .custom_size_w_str
                                    .parse::<f32>()
                                    .ok()
                                    .map(to_inches);
                                parsed_h = self
                                    .state
                                    .custom_size_h_str
                                    .parse::<f32>()
                                    .ok()
                                    .map(to_inches);

                                // Reserve space for result line to maintain height
                                ui.add_space(4.0);
                                ui.label(RichText::new(" ").size(11.0));
                            }
                            CustomSizeMode::LongSide => {
                                ui.label("Print size:");
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut self.state.custom_size_long_str,
                                        )
                                        .desired_width(60.0),
                                    );
                                    ui.label(if self.state.use_metric {
                                        "mm (long side)"
                                    } else {
                                        "in (long side)"
                                    });
                                });

                                if let Some(asp) = aspect {
                                    if let Ok(long) = self.state.custom_size_long_str.parse::<f32>()
                                    {
                                        let long_in = to_inches(long);

                                        let max_long_in = if asp >= 1.0 {
                                            let portrait_max = ia_w_in.min(ia_h_in * asp);
                                            let landscape_max = (ia_w_in * asp).min(ia_h_in);
                                            portrait_max.max(landscape_max)
                                        } else {
                                            let portrait_max = (ia_w_in / asp).min(ia_h_in);
                                            let landscape_max = ia_w_in.min(ia_h_in / asp);
                                            portrait_max.max(landscape_max)
                                        } - 0.0001;

                                        let clamped_long_in = long_in.min(max_long_in);
                                        if (clamped_long_in - long_in).abs() > 0.0001 {
                                            let display_val = if self.state.use_metric {
                                                vibeprint::layout_engine::inches_to_mm(
                                                    clamped_long_in,
                                                )
                                            } else {
                                                clamped_long_in
                                            };
                                            self.state.custom_size_long_str =
                                                format!("{:.3}", display_val);
                                        }

                                        let (w, h) = if asp >= 1.0 {
                                            (clamped_long_in, clamped_long_in / asp)
                                        } else {
                                            (clamped_long_in * asp, clamped_long_in)
                                        };
                                        parsed_w = Some(w);
                                        parsed_h = Some(h);
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(if self.state.use_metric {
                                                format!(
                                                    "→  {:.3} mm × {:.3} mm",
                                                    vibeprint::layout_engine::inches_to_mm(w),
                                                    vibeprint::layout_engine::inches_to_mm(h)
                                                )
                                            } else {
                                                format!("→  {:.3}\" × {:.3}\"", w, h)
                                            })
                                            .weak()
                                            .size(11.0),
                                        );
                                    } else {
                                        parsed_w = None;
                                        parsed_h = None;
                                        // Reserve space
                                        ui.add_space(4.0);
                                        ui.label(RichText::new(" ").size(11.0));
                                    }
                                } else {
                                    parsed_w = None;
                                    parsed_h = None;
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new("No aspect ratio available")
                                            .weak()
                                            .size(11.0),
                                    );
                                }
                            }
                        }

                        // ── Validation message (fixed position) ───────────────
                        let size_ok = match (parsed_w, parsed_h) {
                            (Some(w), Some(h)) => w > 0.0 && h > 0.0,
                            _ => false,
                        };
                        let fits = match (parsed_w, parsed_h) {
                            (Some(w), Some(h)) => {
                                let (fits, _) =
                                    crate::utils::check_size_fit(w, h, ia_w_in, ia_h_in);
                                fits
                            }
                            _ => false,
                        };

                        ui.add_space(4.0);
                        if size_ok && !fits {
                            ui.label(
                                RichText::new("⚠ Exceeds printable area")
                                    .color(Color32::from_rgb(220, 120, 40))
                                    .size(11.0),
                            );
                        } else {
                            ui.label(RichText::new(" ").size(11.0));
                        }
                    });
                });

                ui.add_space(8.0);

                // ── Buttons ─────────────────────────────────────────────────
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let size_ok = match (parsed_w, parsed_h) {
                            (Some(w), Some(h)) => w > 0.0 && h > 0.0,
                            _ => false,
                        };
                        let fits = match (parsed_w, parsed_h) {
                            (Some(w), Some(h)) => {
                                let (f, _) = crate::utils::check_size_fit(w, h, ia_w_in, ia_h_in);
                                f
                            }
                            _ => false,
                        };
                        if ui
                            .add_enabled(size_ok && fits, egui::Button::new("OK"))
                            .clicked()
                        {
                            if let (Some(w), Some(h)) = (parsed_w, parsed_h) {
                                confirmed = Some((w, h));
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            });

        if close {
            self.state.show_custom_size_modal = false;
        }

        if let Some((w, h)) = confirmed {
            self.state.show_custom_size_modal = false;
            if self.state.staged.is_some() {
                let _ = self.enqueue_staged_with_size(w, h);
            } else {
                self.update_selected_queue_size(w, h);
            }
        }
    }

    pub(crate) fn show_preferences(&mut self, ctx: &Context) {
        use crate::types::IccPickerContext;

        // Hide preferences modal while ICC picker is open
        if self.state.show_icc_picker {
            return;
        }

        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.30).clamp(300.0, 440.0);

        egui::Window::new("Preferences")
            .collapsible(false)
            .resizable(false)
            .default_pos(centered_default_pos(ctx, egui::vec2(width, 500.0)))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.add_space(12.0);

                // Current profile display (description from ICC, or filename fallback)
                let current_label = if let Some(ref bytes) = self.state.monitor_icc_profile {
                    if let Ok(profile) = lcms2::Profile::new_icc(bytes) {
                        profile
                            .info(lcms2::InfoType::Description, lcms2::Locale::none())
                            .unwrap_or_else(|| "Unknown".to_string())
                    } else {
                        "Auto-detected".to_string()
                    }
                } else {
                    "Auto-detected".to_string()
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Current monitor profile:").weak().size(12.0));
                    ui.add(
                        egui::Label::new(RichText::new(current_label).monospace().size(12.0))
                            .truncate(),
                    );
                });

                ui.add_space(12.0);

                // Checkbox with browse button inline
                ui.horizontal(|ui| {
                    let mut checked = self.state.pref_override_checked;
                    if ui
                        .checkbox(&mut checked, "Override auto-detected monitor ICC profile")
                        .changed()
                    {
                        self.state.pref_override_checked = checked;
                        if !checked {
                            self.state.monitor_icc_override = None;
                            self.state.monitor_icc_profile =
                                vibeprint::monitor_icc::get_monitor_profile();
                            self.mark_preview_dirty();
                        }
                    }

                    ui.add_space(8.0);

                    if self.state.pref_override_checked {
                        if self.state.icc_scan_pending {
                            ui.spinner();
                            ui.label("Scanning…");
                        } else if ui.button("Browse…").clicked() {
                            self.state.icc_picker_context = IccPickerContext::Monitor;
                            use crate::icc::scan_icc_directories;
                            use std::sync::mpsc::channel;
                            let (tx, rx) = channel::<Vec<crate::types::IccProfileEntry>>();
                            self.state.icc_scan_rx = Some(rx);
                            self.state.icc_scan_pending = true;
                            self.state.icc_profiles.clear();
                            self.state.icc_filter_text.clear();
                            std::thread::spawn(move || scan_icc_directories(tx));
                            self.state.show_icc_picker = true;
                        }
                    }
                });

                ui.add_space(4.0);

                if ui
                    .checkbox(
                        &mut self.state.use_metric,
                        "Use the metric measuring system",
                    )
                    .changed()
                {
                    ctx.request_repaint();
                    self.mark_preview_dirty();
                    self.state.border_edit_l = crate::app::format_border_edit(
                        self.state.user_border.left,
                        self.state.use_metric,
                    );
                    self.state.border_edit_r = crate::app::format_border_edit(
                        self.state.user_border.right,
                        self.state.use_metric,
                    );
                    self.state.border_edit_t = crate::app::format_border_edit(
                        self.state.user_border.top,
                        self.state.use_metric,
                    );
                    self.state.border_edit_b = crate::app::format_border_edit(
                        self.state.user_border.bottom,
                        self.state.use_metric,
                    );
                    self.state.border_width_edit_string.clear();
                }

                if ui
                    .checkbox(
                        &mut self.state.safe_8bit_tiff_print_path,
                        "Use safe 8 bit tiff print path",
                    )
                    .changed()
                {
                    ctx.request_repaint();
                }

                if ui
                    .checkbox(
                        &mut self.state.experimental_escp_image_placement,
                        "Send full-sheet output (experimental)",
                    )
                    .changed()
                {
                    self.refresh_reported_border();
                    // Turning OFF restores the printer margins; raise the user borders
                    // back to those minimums so nothing is clipped.
                    if !self.state.experimental_escp_image_placement {
                        let rb = self.state.reported_border;
                        self.state.user_border.left =
                            self.state.user_border.left.max(rb.left);
                        self.state.user_border.right =
                            self.state.user_border.right.max(rb.right);
                        self.state.user_border.top =
                            self.state.user_border.top.max(rb.top);
                        self.state.user_border.bottom =
                            self.state.user_border.bottom.max(rb.bottom);
                        self.state.border_edit_l = crate::app::format_border_edit(
                            self.state.user_border.left,
                            self.state.use_metric,
                        );
                        self.state.border_edit_r = crate::app::format_border_edit(
                            self.state.user_border.right,
                            self.state.use_metric,
                        );
                        self.state.border_edit_t = crate::app::format_border_edit(
                            self.state.user_border.top,
                            self.state.use_metric,
                        );
                        self.state.border_edit_b = crate::app::format_border_edit(
                            self.state.user_border.bottom,
                            self.state.use_metric,
                        );
                    }
                    // relayout_queue() already calls mark_preview_dirty() (app.rs:963).
                    self.relayout_queue();
                    ctx.request_repaint();
                }
                ui.horizontal(|ui| {
                    let indent = ui.spacing().icon_width + ui.spacing().item_spacing.x;
                    ui.add_space(indent);
                    ui.label("May fix centering on printers with asymmetric margins");
                });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let btn_size = Vec2::new(60.0, 26.0);
                        if ui.add_sized(btn_size, egui::Button::new("OK")).clicked() {
                            self.state.show_preferences = false;
                        }
                    });
                });

                ui.add_space(4.0);
            });
    }

    pub(crate) fn show_about(&mut self, ctx: &Context) {
        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.30).clamp(340.0, 460.0);

        egui::Window::new("About VibePrint Studio")
            .collapsible(false)
            .resizable(false)
            .default_pos(centered_default_pos(ctx, egui::vec2(width, 380.0)))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.add_space(16.0);

                // Icon - embedded in binary via include_bytes!
                static ICON_BYTES: &[u8] =
                    include_bytes!("../../../../assets/icons/vibeprint-studio.png");
                if let Ok(img) = image::load_from_memory(ICON_BYTES) {
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    let color_image =
                        egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    ui.vertical_centered(|ui| {
                        let icon_size = 64.0;
                        let texture = ui.ctx().load_texture(
                            "about_icon",
                            color_image,
                            egui::TextureOptions::LINEAR,
                        );
                        ui.image(egui::load::SizedTexture::new(
                            texture.id(),
                            [icon_size, icon_size],
                        ));
                    });
                    ui.add_space(8.0);
                }

                // App name
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("VibePrint Studio").size(18.0).strong());
                });
                ui.add_space(4.0);

                // Version
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).weak());
                });

                ui.add_space(16.0);
                ui.separator();
                ui.add_space(12.0);

                // Description
                ui.label(
                    RichText::new("ICC-aware print layout engine built entirely in Rust.")
                    .size(14.0)
                        .color(egui::Color32::from_gray(200)),
                );
                ui.add_space(12.0);

                // Repository
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Repository:").weak().size(11.0));
                    ui.hyperlink_to(
                        RichText::new("github.com/crenedecotret/vibeprint")
                            .monospace()
                            .size(11.0)
                            .color(egui::Color32::from_gray(180)),
                        "https://github.com/crenedecotret/vibeprint",
                    );
                });
                ui.add_space(4.0);

                // License
                ui.horizontal(|ui| {
                    ui.label(RichText::new("License:").weak().size(11.0));
                    ui.label(
                        RichText::new("GPL v3")
                            .monospace()
                            .size(11.0)
                            .color(egui::Color32::from_gray(180)),
                    );
                });

                ui.add_space(20.0);
                ui.separator();
                ui.add_space(12.0);

                // Close button - larger and centered
                ui.vertical_centered(|ui| {
                    let ok_btn = egui::Button::new(RichText::new("OK").size(13.0))
                        .min_size(Vec2::new(120.0, 32.0));
                    if ui.add(ok_btn).clicked() {
                        self.state.show_about = false;
                    }
                });
                ui.add_space(8.0);
            });
    }

    pub(crate) fn show_manage_presets(&mut self, ctx: &Context) {
        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.85).clamp(720.0, 1400.0);
        let height = (screen.height() * 0.60).clamp(420.0, 680.0);
        let scale = (screen.height() / 1080.0).clamp(1.0, 1.5);
        let btn_size = [90.0 * scale, 30.0 * scale];

        egui::Window::new("Manage Presets")
            .collapsible(false)
            .resizable(false)
            .min_size([width, height])
            .max_size([width, height])
            .default_pos(centered_default_pos(ctx, egui::vec2(width, height)))
            .show(ctx, |ui| {
                ui.add_space(8.0);

                // Preset list
                let saved_presets_clone = self.state.saved_presets.clone();
                let highlighted = self.state.preset_picker_highlighted.clone();

                if saved_presets_clone.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label("No saved presets yet.");
                    });
                } else {
                    use egui_extras::{Column, TableBuilder};

                    egui::ScrollArea::vertical()
                        .max_height(height - 190.0)
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            let table_width = ui.available_width();
                            TableBuilder::new(ui)
                                .id_salt("manage_presets_table")
                                .striped(true)
                                .resizable(true)
                                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                                .column(Column::initial(table_width * 0.14).at_least(table_width * 0.10))
                                .column(Column::initial(table_width * 0.13).at_least(70.0))
                                .column(Column::initial(table_width * 0.18).at_least(90.0))
                                .column(Column::initial(table_width * 0.10).at_least(60.0))
                                .column(Column::initial(table_width * 0.09).at_least(60.0))
                                .column(Column::initial(table_width * 0.16).at_least(100.0))
                                .column(Column::remainder().at_least(100.0))
                                .header(22.0, |mut header| {
                                    header.col(|ui| { ui.strong("Name"); });
                                    header.col(|ui| { ui.strong("Printer"); });
                                    header.col(|ui| { ui.strong("Paper"); });
                                    header.col(|ui| { ui.strong("Media"); });
                                    header.col(|ui| { ui.strong("Slot"); });
                                    header.col(|ui| { ui.strong("Borders (in)"); });
                                    header.col(|ui| { ui.strong("ICC"); });
                                })
                                .body(|body| {
                                    body.rows(24.0, saved_presets_clone.len(), |mut row| {
                                        let idx = row.index();
                                        let (path, t) = &saved_presets_clone[idx];
                                        let is_hl = highlighted.as_ref() == Some(path);

                                        row.col(|ui| {
                                            ui.add_space(8.0);
                                            let resp = ui
                                                .selectable_label(is_hl, RichText::new(&t.name).strong());
                                            if resp.clicked() {
                                                self.state.preset_picker_highlighted = Some(path.clone());
                                            }
                                            if resp.double_clicked() {
                                                let t = t.clone();
                                                self.apply_preset(&t);
                                                self.state.show_manage_presets = false;
                                                self.state.show_preset_details = false;
                                            }
                                        });
                                        row.col(|ui| {
                                            let printer = t.printer_name.as_deref().unwrap_or("none");
                                            ui.add(egui::Label::new(RichText::new(printer).weak()).truncate());
                                        });
                                        row.col(|ui| {
                                            let paper = match (t.page_size_label.as_deref(), t.page_size_dims_pt) {
                                                (Some(label), Some((w, h))) => format!("{} ({:.1} x {:.1} pt)", label, w, h),
                                                (Some(label), None) => label.to_string(),
                                                (None, Some((w, h))) => format!("{:.1} x {:.1} pt", w, h),
                                                (None, None) => "None".to_string(),
                                            };
                                            ui.add(egui::Label::new(RichText::new(paper).weak()).truncate());
                                        });
                                        row.col(|ui| {
                                            let media = t.media_type_label.as_deref().unwrap_or("None");
                                            ui.add(egui::Label::new(RichText::new(media).weak()).truncate());
                                        });
                                        row.col(|ui| {
                                            let slot = t.input_slot_label.as_deref().unwrap_or("None");
                                            ui.add(egui::Label::new(RichText::new(slot).weak()).truncate());
                                        });
                                        row.col(|ui| {
                                            let borders = format!(
                                                "{:.3} / {:.3} / {:.3} / {:.3}",
                                                t.borders.left, t.borders.right, t.borders.top, t.borders.bottom
                                            );
                                            ui.add(egui::Label::new(RichText::new(borders).monospace().weak()).truncate())
                                                .on_hover_text("Left / Right / Top / Bottom");
                                        });
                                        row.col(|ui| {
                                            let icc_full = match (&t.output_icc_path, &t.output_icc_description) {
                                                (Some(p), Some(d)) => format!("{} ({})", p, d),
                                                (Some(p), None) => p.clone(),
                                                (None, Some(d)) => format!("None ({})", d),
                                                (None, None) => "None (sRGB default)".to_string(),
                                            };
                                            let icc_short = t
                                                .output_icc_description
                                                .clone()
                                                .unwrap_or_else(|| {
                                                    t.output_icc_path
                                                        .as_deref()
                                                        .and_then(|p| std::path::Path::new(p).file_name())
                                                        .and_then(|n| n.to_str())
                                                        .map(|s| s.to_string())
                                                        .unwrap_or_else(|| "sRGB default".to_string())
                                                });
                                            ui.add(egui::Label::new(RichText::new(icc_short).weak()).truncate())
                                                .on_hover_text(icc_full);
                                        });
                                    });
                                });
                        });
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    // Load
                    if ui.add_sized(btn_size, egui::Button::new("Load")).clicked() {
                        let mut dlg = rfd::FileDialog::new()
                            .add_filter("Preset Template", &["vsp"]);
                        if let Some(dir) = crate::templates::templates_dir() {
                            dlg = dlg.set_directory(dir);
                        }
                        if let Some(path) = dlg.pick_file() {
                            match crate::templates::import_template_file(&path) {
                                Ok(t) => {
                                    match crate::templates::save_template_unique(&t) {
                                        Ok(_new_path) => {
                                            let (presets, warns) =
                                                crate::templates::list_templates();
                                            self.state.saved_presets = presets;
                                            for w in warns {
                                                self.state.log.push(w);
                                            }
                                            self.state.log.push(format!(
                                                "Imported preset '{}'",
                                                t.name
                                            ));
                                        }
                                        Err(e) => {
                                            self.state.log.push(format!(
                                                "Failed to import preset: {}",
                                                e
                                            ));
                                        }
                                    }
                                }
                                Err(e) => {
                                    self.state.log.push(format!(
                                        "Failed to import preset: {}",
                                        e
                                    ));
                                }
                            }
                        }
                    }

                    // Details
                    let can_details = self.state.preset_picker_highlighted.is_some();
                    let det_btn = egui::Button::new("Details").min_size(btn_size.into());
                    if ui.add_enabled(can_details, det_btn).clicked() {
                        self.state.show_preset_details = true;
                    }

                    // Delete
                    let can_delete = self.state.preset_picker_highlighted.is_some();
                    let del_btn = egui::Button::new("Delete").min_size(btn_size.into());
                    if ui
                        .add_enabled(can_delete, del_btn)
                        .clicked()
                    {
                        if let Some(ref highlighted_path) = self.state.preset_picker_highlighted {
                            let highlighted_path = highlighted_path.clone();
                            let name = self.state.saved_presets.iter()
                                .find(|(p, _)| *p == highlighted_path)
                                .map(|(_, t)| t.name.clone())
                                .unwrap_or_default();
                            match crate::templates::delete_template_at(&highlighted_path) {
                                Ok(()) => {
                                    self.state.log.push(format!("Deleted preset '{}'", name));
                                }
                                Err(e) => {
                                    self.state.log.push(format!("Failed to delete preset: {}", e));
                                }
                            }
                            let (presets, warns) = crate::templates::list_templates();
                            self.state.saved_presets = presets;
                            for w in warns {
                                self.state.log.push(w);
                            }
                            self.state.preset_picker_highlighted = None;
                        }
                    }

                    // right-aligned: Cancel + OK
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_apply = self.state.preset_picker_highlighted.is_some();
                        let ok_btn = egui::Button::new("OK").min_size(btn_size.into());
                        if ui
                            .add_enabled(can_apply, ok_btn)
                            .clicked()
                        {
                            if let Some(ref highlighted_path) = self.state.preset_picker_highlighted {
                                if let Some((_, t)) = self.state.saved_presets.iter()
                                    .find(|(p, _)| p == highlighted_path)
                                {
                                    let t = t.clone();
                                    self.apply_preset(&t);
                                }
                            }
                            self.state.show_manage_presets = false;
                            self.state.preset_picker_highlighted = None;
                            self.state.show_preset_details = false;
                        }
                        if ui.add_sized(btn_size, egui::Button::new("Cancel")).clicked() {
                            self.state.show_manage_presets = false;
                            self.state.preset_picker_highlighted = None;
                            self.state.show_preset_details = false;
                        }
                    });
                });
            });
    }

    pub(crate) fn show_preset_notice(&mut self, ctx: &Context) {
        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.35).clamp(340.0, 520.0);

        egui::Window::new("Preset applied - adjustments")
            .collapsible(false)
            .resizable(false)
            .default_pos(centered_default_pos(ctx, egui::vec2(width, 300.0)))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.add_space(12.0);

                let name_label = self
                    .state
                    .selected_preset_name
                    .as_deref()
                    .unwrap_or("The preset");
                ui.label(
                    RichText::new(format!(
                        "Some settings in the preset '{}' are not available",
                        name_label
                    ))
                    .strong()
                    .size(14.0)
                    .color(egui::Color32::WHITE),
                );
                ui.add_space(12.0);

                egui::ScrollArea::vertical()
                    .max_height(screen.height() * 0.40)
                    .show(ui, |ui| {
                        if !self.state.preset_applied_lines.is_empty() {
                            ui.label(
                                RichText::new("Applied:")
                                    .strong()
                                    .size(14.0)
                                    .color(egui::Color32::from_rgb(120, 200, 120)),
                            );
                            ui.add_space(2.0);
                            for line in &self.state.preset_applied_lines {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("  \u{2713} ").size(14.0));
                                    ui.label(
                                        RichText::new(line).size(14.0),
                                    );
                                });
                            }
                            ui.add_space(6.0);
                        }
                        if !self.state.preset_notice_lines.is_empty() {
                            ui.label(
                                RichText::new("Adjusted / skipped:")
                                    .strong()
                                    .size(14.0)
                                    .color(egui::Color32::from_rgb(220, 180, 80)),
                            );
                            ui.add_space(2.0);
                            for line in &self.state.preset_notice_lines {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("  \u{2022} ").size(14.0));
                                    ui.label(
                                        RichText::new(line).size(14.0),
                                    );
                                });
                            }
                        }
                    });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);

                ui.vertical_centered(|ui| {
                    let ok_btn = egui::Button::new(RichText::new("OK").size(13.0))
                        .min_size(Vec2::new(120.0, 32.0));
                    if ui.add(ok_btn).clicked() {
                        self.state.show_preset_notice = false;
                        self.state.preset_notice_lines.clear();
                        self.state.preset_applied_lines.clear();
                    }
                });
                ui.add_space(8.0);
            });
    }

    pub(crate) fn show_preset_details(&mut self, ctx: &Context) {
        // Resolve the currently highlighted preset (the one whose Details were requested).
        let preset = self
            .state
            .preset_picker_highlighted
            .as_ref()
            .and_then(|p| {
                self.state
                    .saved_presets
                    .iter()
                    .find(|(path, _)| path == p)
                    .map(|(path, t)| (path.clone(), t.clone()))
            });

        let Some((path, t)) = preset else {
            // Nothing to show anymore (e.g. preset was deleted) - close the popup.
            self.state.show_preset_details = false;
            return;
        };

        let screen = ctx.screen_rect();
        let width = (screen.width() * 0.40).clamp(420.0, 640.0);
        let height = (screen.height() * 0.65).clamp(380.0, 640.0);
        let scale = (screen.height() / 1080.0).clamp(1.0, 1.5);
        let btn_size = [90.0 * scale, 30.0 * scale];

        egui::Window::new("Preset Details")
            .collapsible(false)
            .resizable(false)
            .min_size([width, height])
            .max_size([width, height])
            .default_pos(centered_default_pos(ctx, egui::vec2(width, height)))
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.label(RichText::new(&t.name).strong().size(15.0));
                ui.add_space(6.0);

                egui::ScrollArea::vertical()
                    .max_height(height - 110.0)
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        let paper = match (t.page_size_label.as_deref(), t.page_size_dims_pt) {
                            (Some(label), Some((w, h))) => {
                                format!("{} ({:.1} x {:.1} pt)", label, w, h)
                            }
                            (Some(label), None) => label.to_string(),
                            (None, Some((w, h))) => format!("{:.1} x {:.1} pt", w, h),
                            (None, None) => "None".to_string(),
                        };
                        let extra = if t.extra_option_indices.is_empty() {
                            "\u{2014}".to_string()
                        } else {
                            let mut parts: Vec<String> = t
                                .extra_option_indices
                                .iter()
                                .map(|(k, v)| format!("{}: {}", k, v))
                                .collect();
                            parts.sort();
                            parts.join(", ")
                        };
                        let intent = match t.intent.as_str() {
                            "perceptual" => "Perceptual",
                            "saturation" => "Saturation",
                            "relative" => "Relative",
                            other => other,
                        };
                        let date = t.created_at.split('T').next().unwrap_or(&t.created_at);

                        let rows: Vec<(&str, String)> = vec![
                            ("Saved", date.to_string()),
                            (
                                "Printer",
                                t.printer_name
                                    .clone()
                                    .unwrap_or_else(|| "none".to_string()),
                            ),
                            ("Paper", paper),
                            (
                                "Media",
                                t.media_type_label
                                    .clone()
                                    .unwrap_or_else(|| "None".to_string()),
                            ),
                            (
                                "Slot",
                                t.input_slot_label
                                    .clone()
                                    .unwrap_or_else(|| "None".to_string()),
                            ),
                            ("Extra options", extra),
                            (
                                "Borders (in)",
                                format!(
                                    "L: {:.3}  R: {:.3}  T: {:.3}  B: {:.3}",
                                    t.borders.left,
                                    t.borders.right,
                                    t.borders.top,
                                    t.borders.bottom
                                ),
                            ),
                            (
                                "ICC path",
                                t.output_icc_path
                                    .clone()
                                    .unwrap_or_else(|| "None (sRGB default)".to_string()),
                            ),
                            (
                                "ICC description",
                                t.output_icc_description
                                    .clone()
                                    .unwrap_or_else(|| "\u{2014}".to_string()),
                            ),
                            ("Intent", intent.to_string()),
                            ("BPC", if t.bpc { "Yes" } else { "No" }.to_string()),
                            ("Engine", t.engine.clone()),
                            ("Sharpen", t.sharpen.to_string()),
                            (
                                "Depth",
                                if t.depth16 { "16-bit" } else { "8-bit" }.to_string(),
                            ),
                            ("Target DPI", t.target_dpi.to_string()),
                            ("Cut marks", t.cut_marks.clone()),
                            ("Template file", path.display().to_string()),
                        ];
                        for (label, value) in rows {
                            preset_detail_row(ui, label, value);
                        }
                    });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);

                ui.vertical_centered(|ui| {
                    if ui.add_sized(btn_size, egui::Button::new("Close")).clicked() {
                        self.state.show_preset_details = false;
                    }
                });
                ui.add_space(8.0);
            });
    }
}

/// One label/value row in the preset details popup.
fn preset_detail_row(ui: &mut egui::Ui, label: &str, value: String) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [110.0, 18.0],
            egui::Label::new(RichText::new(label).weak()).truncate(),
        );
        ui.add(egui::Label::new(RichText::new(value)).wrap());
    });
    ui.add_space(2.0);
}
