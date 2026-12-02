#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod devices;
mod icc;
mod processing;
mod templates;
mod types;
mod ui;
mod utils;

use std::path::PathBuf;

use app::{save_settings, App};
use types::{Engine, IccProfileFilter, Intent, LEFT_W, RIGHT_W};

use eframe::egui;
use image;

/// VibePrint Studio icon embedded directly in the binary
static APP_ICON_BYTES: &[u8] = include_bytes!("../../../assets/icons/vibeprint-studio.png");

/// Load the embedded icon
fn load_app_icon() -> Option<egui::IconData> {
    if let Ok(img) = image::load_from_memory(APP_ICON_BYTES) {
        let rgba = img.to_rgba8();
        let (width, height) = rgba.dimensions();
        return Some(egui::IconData {
            rgba: rgba.into_raw(),
            width,
            height,
        });
    }
    None
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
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
        save_settings(&types::Settings {
            current_dir: Some(self.state.current_dir.to_string_lossy().into_owned()),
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

    fn update(&mut self, ctx: &eframe::egui::Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);

        // INSERT key stages the highlighted image in Image Properties
        if ctx.input(|i| i.key_pressed(eframe::egui::Key::Insert)) {
            if let Some(path) = self.state.highlighted.clone() {
                self.stage_image(path);
            }
        }

        // DELETE key removes the selected queue item and returns to Printer Settings
        // But only if no text field is currently focused (e.g., border width input)
        if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(eframe::egui::Key::Delete)) {
            if let Some(id) = self.state.selected_queue_id {
                self.state.queue.retain(|q| q.id != id);
                self.state.selected_queue_id = None;
                self.state.right_tab = types::RightTab::PrinterSettings;
                self.relayout_queue();
            }
        }

        // CTRL+A — select all images in the file browser
        if ctx.input(|i| i.key_pressed(eframe::egui::Key::A) && i.modifiers.ctrl) {
            if !ctx.wants_keyboard_input() {
                self.state.selected_paths.clear();
                for path in &self.state.image_files {
                    self.state.selected_paths.insert(path.clone());
                }
                if let Some(first) = self.state.image_files.first() {
                    self.state.highlighted = Some(first.clone());
                }
                self.state.batch_add_mode = true;
                self.state.right_tab = types::RightTab::ImageProperties;
            }
        }

        // F5 — manual refresh
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            self.refresh_full();
        }

        // Arrow key nudge for freehand placement
        if !ctx.wants_keyboard_input() {
            let shift = ctx.input(|i| i.modifiers.shift);
            let step_pt = if self.state.use_metric {
                if shift {
                    5.0 / 25.4 * 72.0
                } else {
                    1.0 / 25.4 * 72.0
                }
            } else {
                if shift {
                    14.4
                } else {
                    1.0
                }
            };
            if let Some(id) = self.state.selected_queue_id {
                let is_freehand = self
                    .state
                    .queue
                    .iter()
                    .any(|q| q.id == id && q.freehand_placement && !q.fit_to_page);
                if is_freehand {
                    let (iw, ih) = self.imageable_size_px();
                    let dpi = self.state.target_dpi as f32;
                    let (bw, bh) = self
                        .state
                        .queue
                        .iter()
                        .find(|q| q.id == id)
                        .map(|q| (q.placed_w_px.max(1), q.placed_h_px.max(1)))
                        .unwrap_or((1, 1));
                    let max_x_pt = iw.saturating_sub(bw) as f32 * 72.0 / dpi;
                    let max_y_pt = ih.saturating_sub(bh) as f32 * 72.0 / dpi;
                    let step = step_pt;
                    let mut moved = false;
                    let mut new_x = 0.0f32;
                    let mut new_y = 0.0f32;
                    if let Some(item) = self.state.queue.iter().find(|q| q.id == id) {
                        new_x = item.freehand_x_pt;
                        new_y = item.freehand_y_pt;
                    }
                    if ctx.input(|i| i.key_pressed(eframe::egui::Key::ArrowLeft)) {
                        new_x = (new_x - step).max(0.0);
                        moved = true;
                    } else if ctx.input(|i| i.key_pressed(eframe::egui::Key::ArrowRight)) {
                        new_x = (new_x + step).min(max_x_pt);
                        moved = true;
                    } else if ctx.input(|i| i.key_pressed(eframe::egui::Key::ArrowUp)) {
                        new_y = (new_y + step).min(max_y_pt);
                        moved = true;
                    } else if ctx.input(|i| i.key_pressed(eframe::egui::Key::ArrowDown)) {
                        new_y = (new_y - step).min(max_y_pt).max(0.0);
                        moved = true;
                    }
                    if moved {
                        if let Some(item) = self.state.queue.iter_mut().find(|q| q.id == id) {
                            item.freehand_x_pt = new_x;
                            item.freehand_y_pt = new_y;
                        }
                        self.relayout_queue();
                    }
                }
            }
        }

        if self.state.show_icc_missing_alert {
            self.show_icc_missing_alert(ctx);
        }
        if self.state.show_props {
            self.show_printer_props(ctx);
        }
        if self.state.show_print_confirm {
            self.show_print_confirm(ctx);
        }
        if self.state.show_icc_picker {
            self.show_icc_picker(ctx);
        }
        if self.state.show_crop_editor {
            self.show_crop_editor(ctx);
        }
        if self.state.show_custom_size_modal {
            self.show_custom_size_modal(ctx);
        }
        if self.state.show_about {
            self.show_about(ctx);
        }
        if self.state.show_preferences {
            self.show_preferences(ctx);
        }
        if self.state.show_manage_presets {
            self.show_manage_presets(ctx);
        }
        if self.state.show_preset_details {
            self.show_preset_details(ctx);
        }
        if self.state.show_preset_notice {
            self.show_preset_notice(ctx);
        }

        // Show splash screen during printer discovery
        if !self.state.discovery_complete {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.3);

                    ui.label(
                        eframe::egui::RichText::new("VibePrint Studio")
                            .size(32.0)
                            .strong(),
                    );
                    ui.add_space(24.0);

                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        let space_each_side = (ui.available_width() - 200.0) / 2.0;
                        ui.add_space(space_each_side.max(0.0));
                        ui.spinner();
                        ui.label(eframe::egui::RichText::new("Discovering printers...").size(16.0));
                    });

                    ui.add_space(ui.available_height() * 0.3);

                    if !self.state.log.is_empty() {
                        ui.separator();
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical()
                            .max_height(120.0)
                            .show(ui, |ui| {
                                for entry in self.state.log.iter().take(5) {
                                    ui.label(
                                        eframe::egui::RichText::new(entry).small().monospace(),
                                    );
                                }
                            });
                    }
                });
            });
            return;
        }

        // Normal UI after discovery complete
        egui::SidePanel::left("assets")
            .default_width(LEFT_W)
            .min_width(140.0)
            .max_width(520.0)
            .resizable(true)
            .show(ctx, |ui| self.draw_left(ui));

        egui::SidePanel::right("sidebar")
            .default_width(RIGHT_W)
            .min_width(220.0)
            .max_width(600.0)
            .resizable(true)
            .show(ctx, |ui| self.draw_right(ui));

        egui::CentralPanel::default().show(ctx, |ui| {
            let toolbar_h = 42.0_f32;
            let canvas_h = (ui.available_height() - toolbar_h).max(0.0);
            ui.allocate_ui(
                eframe::egui::Vec2::new(ui.available_width(), canvas_h),
                |ui| {
                    self.draw_canvas(ui);
                },
            );
            self.draw_canvas_toolbar(ui);
        });
    }
}

#[cfg(feature = "monitor-icc")]
fn init_x11_threads() {
    // Must be called before any other X11 call (including XOpenDisplay).
    // Required for thread-safe X11 calls from background threads (e.g. monitor
    // ICC profile extraction during printer caps query).
    unsafe {
        x11::xlib::XInitThreads();
    }
}

#[cfg(not(feature = "monitor-icc"))]
fn init_x11_threads() {}

fn main() -> eframe::Result<()> {
    init_x11_threads();

    // Parse CLI arguments for optional image path
    let args: Vec<String> = std::env::args().collect();
    let auto_image_path = if args.len() > 1 {
        let arg = &args[1];
        if arg == "--help" || arg == "-h" {
            println!("VibePrint Studio - Image Printing Application");
            println!("Usage: studio --image IMAGE_PATH");
            println!();
            println!("Options:");
            println!("  --image PATH      Path to image file to auto-load with 'Fit to Page'");
            println!("  --help, -h        Show this help message");
            std::process::exit(0);
        } else if arg == "--image" {
            if args.len() > 2 {
                Some(PathBuf::from(&args[2]))
            } else {
                eprintln!("Error: --image requires a path argument");
                std::process::exit(1);
            }
        } else {
            eprintln!("Error: Unknown argument '{}'", arg);
            eprintln!("Use --help for usage information");
            std::process::exit(1);
        }
    } else {
        None
    };

    // Build viewport with optional custom icon
    let mut viewport_builder = eframe::egui::ViewportBuilder::default()
        .with_title("VibePrint Studio")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([900.0, 600.0]);

    if let Some(icon) = load_app_icon() {
        viewport_builder = viewport_builder.with_icon(icon);
    }

    let opts = eframe::NativeOptions {
        viewport: viewport_builder,
        ..Default::default()
    };

    eframe::run_native(
        "VibePrint Studio",
        opts,
        Box::new(|cc| Ok(Box::new(App::new(cc, auto_image_path)) as Box<dyn eframe::App>)),
    )
}
