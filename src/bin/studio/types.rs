use eframe::egui::{self, ColorImage, TextureHandle};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use uuid::Uuid;

use vibeprint::{
    layout_engine::QueuedImage,
    printer_discovery::{DiscoveryEvent, PrinterCaps, PrinterInfo},
    processor::ResampleEngine,
};

// ── Constants ─────────────────────────────────────────────────────────────────

pub(crate) const LEFT_W: f32 = 260.0;
pub(crate) const RIGHT_W: f32 = 295.0;
pub(crate) const THUMB_PX: u32 = 96;
pub(crate) const RULER_PX: f32 = 22.0;
pub(crate) const FIT_PAGE_IDX: usize = 15; // sentinel index = "Fit to Page"
pub(crate) const QUEUE_SPACING_IN: f32 = 0.25;
pub(crate) const MAX_PREVIEW_PX: u32 = 1024; // longest edge limit for canvas preview

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CustomSizeMode {
    #[default]
    Specific,
    LongSide,
}

/// Standard print sizes (width × height in inches, label). Width is always the shorter side.
pub(crate) const PRINT_SIZES: &[(f32, f32, &str)] = &[
    (24.0, 36.0, "24 × 36"),
    (16.0, 20.0, "16 × 20"),
    (13.0, 19.0, "13 × 19"),
    (12.0, 18.0, "12 × 18"),
    (12.0, 16.0, "12 × 16"),
    (11.0, 17.0, "11 × 17"),
    (11.0, 14.0, "11 × 14"),
    (8.0, 12.0, "8 × 12"),
    (8.0, 10.0, "8 × 10"),
    (5.0, 7.0, "5 × 7"),
    (4.0, 6.0, "4 × 6"),
    (3.5, 5.0, "3.5 × 5"),
    (2.5, 3.5, "2.5 × 3.5"),
    (2.0, 3.0, "2 × 3"),
    (2.0, 2.0, "2 × 2"),
    // FIT_PAGE_IDX (15) = "Fit to Page" — handled as sentinel, not a real entry
];

/// ISO A-series print sizes (width × height in mm, label). Width is always the shorter side.
pub(crate) const METRIC_PRINT_SIZES: &[(f32, f32, &str)] = &[
    (841.0, 1189.0, "A0 (841 × 1189 mm)"),
    (594.0, 841.0, "A1 (594 × 841 mm)"),
    (420.0, 594.0, "A2 (420 × 594 mm)"),
    (297.0, 420.0, "A3 (297 × 420 mm)"),
    (210.0, 297.0, "A4 (210 × 297 mm)"),
    (148.0, 210.0, "A5 (148 × 210 mm)"),
    (105.0, 148.0, "A6 (105 × 148 mm)"),
    (74.0, 105.0, "A7 (74 × 105 mm)"),
    (52.0, 74.0, "A8 (52 × 74 mm)"),
    (37.0, 52.0, "A9 (37 × 52 mm)"),
    (26.0, 37.0, "A10 (26 × 37 mm)"),
    (609.0, 914.0, "A1+ (609 × 914 mm)"),
    (329.0, 483.0, "A3+ (329 × 483 mm)"),
];

pub(crate) fn print_sizes(use_metric: bool) -> &'static [(f32, f32, &'static str)] {
    if use_metric {
        METRIC_PRINT_SIZES
    } else {
        PRINT_SIZES
    }
}

// ── ICC Profile Types ───────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub(crate) struct IccProfileEntry {
    pub path: PathBuf,
    pub description: String,
    pub date: String,
    pub file_size: u64,
    pub source: IccProfileSource,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum IccProfileSource {
    System,
    User,
    UserCurated,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IccProfileFilter {
    All,
    System,
    User,
    UserCurated,
}

impl IccProfileEntry {
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Unknown")
            .to_string()
    }

    pub fn location(&self) -> String {
        self.path
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or("")
            .to_string()
    }
}

// ── Engine & Color Types ────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CutMarks {
    #[default]
    None,
    Crop,
    GuideLines,
}

impl CutMarks {
    pub fn label(&self) -> &'static str {
        match self {
            CutMarks::None => "None",
            CutMarks::Crop => "Crop Marks",
            CutMarks::GuideLines => "Guide Lines",
        }
    }
    pub fn from_label(s: &str) -> Self {
        match s {
            "Crop Marks" => CutMarks::Crop,
            "Guide Lines" => CutMarks::GuideLines,
            _ => CutMarks::None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Engine {
    Mks,
    MitchellEwa,
    MitchellEwaSharp,
    Iterative,
    Lanczos3,
}

impl Engine {
    pub const ALL: &'static [Engine] = &[
        Engine::MitchellEwa,
        Engine::MitchellEwaSharp,
        Engine::Mks,
        Engine::Lanczos3,
        Engine::Iterative,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Engine::Mks => "Catmull-Rom",
            Engine::MitchellEwa => "Mitchell-EWA",
            Engine::MitchellEwaSharp => "Mitchell-EWA (Sharp)",
            Engine::Iterative => "Iterative Step",
            Engine::Lanczos3 => "Lanczos3",
        }
    }

    pub fn to_proc(&self) -> ResampleEngine {
        match self {
            Engine::Mks => ResampleEngine::Mks,
            Engine::MitchellEwa => ResampleEngine::MitchellEwa,
            Engine::MitchellEwaSharp => ResampleEngine::MitchellEwaSharp,
            Engine::Iterative => ResampleEngine::IterativeStep,
            Engine::Lanczos3 => ResampleEngine::Lanczos3,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Intent {
    Perceptual,
    Relative,
    Saturation,
}

impl Intent {
    pub fn label(&self) -> &'static str {
        match self {
            Intent::Perceptual => "Perceptual",
            Intent::Relative => "Relative Colorimetric",
            Intent::Saturation => "Saturation",
        }
    }

    pub fn to_lcms(&self) -> lcms2::Intent {
        match self {
            Intent::Perceptual => lcms2::Intent::Perceptual,
            Intent::Relative => lcms2::Intent::RelativeColorimetric,
            Intent::Saturation => lcms2::Intent::Saturation,
        }
    }
}

// ── UI State Types ───────────────────────────────────────────────────────────

#[allow(dead_code)]
pub(crate) enum ThumbState {
    Loading,
    Ready(TextureHandle),
    Failed,
}

impl std::fmt::Debug for ThumbState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ThumbState::Loading => write!(f, "Loading"),
            ThumbState::Ready(_) => write!(f, "Ready(<texture>)"),
            ThumbState::Failed => write!(f, "Failed"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum LoadKind {
    Thumb,
    FullResStaged,
    /// On-demand full-resolution load triggered by `ensure_full_image_loaded`.
    /// Used to populate `full_images` for queue items whose original images
    /// were never staged (e.g. drag-and-dropped queue items, or restored from
    /// state) without blocking the UI thread.
    FullResOnDemand,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum RightTab {
    PrinterSettings,
    ImageProperties,
    ImageQueue,
}

#[derive(Debug)]
pub(crate) enum ProcState {
    Idle,
    Running,
    Done(Vec<PathBuf>),
    Failed(String),
}

#[derive(Clone)]
pub(crate) enum ProcessTarget {
    Export,
    Print,
}

#[derive(Clone, Debug)]
pub(crate) enum IccPickerContext {
    Output,
    Monitor,
}

impl Default for IccPickerContext {
    fn default() -> Self {
        IccPickerContext::Output
    }
}

// ── Borders ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Borders {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl Default for Borders {
    fn default() -> Self {
        Self {
            left: 0.25,
            right: 0.25,
            top: 0.25,
            bottom: 0.25,
        }
    }
}

// ── Persistent Settings ────────────────────────────────────────────────────

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub(crate) struct Settings {
    pub current_dir: Option<String>,
    pub printer_name: Option<String>,
    pub page_size_name: Option<String>,
    pub engine: Option<String>,
    pub sharpen: Option<u8>,
    pub depth16: Option<bool>,
    pub target_dpi: Option<u32>,
    pub output_icc: Option<String>,
    pub intent: Option<String>,
    pub bpc: Option<bool>,
    pub output_dir: Option<String>,
    pub user_border_in: Option<f32>,
    pub user_border_l: Option<f32>,
    pub user_border_r: Option<f32>,
    pub user_border_t: Option<f32>,
    pub user_border_b: Option<f32>,
    pub icc_filter: Option<String>,
    pub show_log: Option<bool>,
    pub extra_option_indices: Option<std::collections::HashMap<String, usize>>,
    pub media_type_key: Option<String>,
    pub input_slot_key: Option<String>,
    pub monitor_icc_override: Option<String>,
    pub use_metric: Option<bool>,
    pub safe_8bit_tiff_print_path: Option<bool>,
    pub cut_marks: Option<String>,
    #[serde(default)]
    pub experimental_escp_image_placement: Option<bool>,
}

// ── App State ───────────────────────────────────────────────────────────────

pub(crate) struct AppState {
    // ── Asset manager ──
    pub current_dir: PathBuf,
    pub subdirs: Vec<(String, PathBuf)>,
    pub image_files: Vec<PathBuf>,
    pub thumbs: HashMap<PathBuf, ThumbState>,
    pub thumb_tx: Sender<(PathBuf, ColorImage, Option<Vec<u8>>, LoadKind)>,
    pub thumb_rx: Receiver<(PathBuf, ColorImage, Option<Vec<u8>>, LoadKind)>,
    pub stager_tx: Option<std::sync::mpsc::Sender<PathBuf>>,
    pub staged: Option<PathBuf>,
    pub staged_embedded_icc: Option<Vec<u8>>,
    pub staged_source_image: Option<ColorImage>,
    pub staged_img_size: Option<[usize; 2]>,
    pub selected: Option<PathBuf>,
    pub selected_embedded_icc: Option<Vec<u8>>,
    pub selected_source_image: Option<ColorImage>,
    pub highlighted: Option<PathBuf>,
    pub canvas_tex: Option<TextureHandle>,
    pub canvas_img_size: Option<[usize; 2]>,
    pub full_images: HashMap<PathBuf, ColorImage>,
    pub embedded_icc_by_path: HashMap<PathBuf, Option<Vec<u8>>>,
    /// Paths whose full-resolution image is currently being loaded in the
    /// background. Prevents duplicate spawns while a load is in flight.
    pub loading_images: HashSet<PathBuf>,
    pub preview_textures: HashMap<PathBuf, TextureHandle>,
    /// Cached ICC-transformed images (keyed by path). Only rebuilt when ICC settings change.
    pub preview_icc_images: HashMap<PathBuf, ColorImage>,
    /// Hash of ICC settings that produced the cached preview_icc_images.
    pub preview_icc_settings_hash: u64,
    /// Cached ICC-transformed border colors for soft-proof preview.
    pub preview_border_colors: HashMap<[u8; 3], egui::Color32>,
    pub preview_dirty: bool,
    pub preview_cache_page: Option<usize>,
    pub queue: Vec<QueuedImage>,
    pub selected_queue_id: Option<Uuid>,
    pub current_page: usize,
    pub page_count: usize,
    pub canvas_hit_rects: Vec<(Uuid, eframe::egui::Rect)>,
    pub nav_history: Vec<PathBuf>,
    pub nav_forward: Vec<PathBuf>,
    pub tree_expanded: HashMap<PathBuf, bool>,
    pub tree_children_cache: HashMap<PathBuf, Vec<PathBuf>>,
    /// When true, the FOLDERS tree scrolls the next frame so the current
    /// directory is brought into view. Set by navigate/nav_back/nav_fwd
    /// (e.g. when clicking a Places shortcut for a folder that is currently
    /// below the fold in the tree).
    pub tree_focus_pending: bool,
    pub addr_bar: String,
    pub thumb_zoom: f32,
    pub thumb_pool: rayon::ThreadPool,

    // ── File watcher ──
    pub debouncer: Option<notify_debouncer_mini::Debouncer<notify_debouncer_mini::notify::RecommendedWatcher>>,
    pub refresh_rx: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
    pub watched_dir: Option<PathBuf>,
    /// Timestamp of the last watcher-triggered rescan. Used to suppress the
    /// feedback loop: notify's inotify backend watches `IN_OPEN`, so our own
    /// `read_dir`/`load_thumb` reads generate events that would otherwise cause
    /// an infinite refresh loop. Events arriving within the cooldown window
    /// (see `WATCH_COOLDOWN` in app.rs) are drained but not acted on.
    pub last_watch_refresh: Option<std::time::Instant>,

    // ── CUPS ──
    pub printers: Vec<PrinterInfo>,
    pub all_caps: HashMap<String, PrinterCaps>,
    pub caps: Option<PrinterCaps>,
    pub printer_idx: usize,
    pub discovery_rx: Option<Receiver<DiscoveryEvent>>,

    // ── Removable devices ──
    pub devices: Vec<crate::devices::RemovableDevice>,
    pub device_rx: Option<std::sync::mpsc::Receiver<crate::devices::DeviceEvent>>,
    pub device_action_tx: std::sync::mpsc::Sender<crate::devices::DeviceAction>,
    pub pending_mount_nav: Option<String>, // object_path of a device we clicked-to-mount; navigate to it once mounted

    // ── Printer props modal ──
    pub show_props: bool,
    pub props_media_idx: usize,
    pub props_slot_idx: usize,
    pub selected_page_size_idx: usize,
    pub extra_option_indices: HashMap<String, usize>,
    pub pending_extra_option_indices: Option<HashMap<String, usize>>,
    pub pending_media_type_key: Option<String>,
    pub pending_input_slot_key: Option<String>,

    // ── Border override ──
    pub reported_border: Borders,
    pub user_border: Borders,
    pub border_edit_l: String,
    pub border_edit_r: String,
    pub border_edit_t: String,
    pub border_edit_b: String,
    pub border_width_edit_string: String,
    pub border_width_edit_focus: bool,
    /// Queue item ID that was selected when the border-width field gained focus.
    /// Used to prevent applying an in-progress edit to a different item after
    /// the user changes selection while the field is still focused.
    pub border_width_edit_item_id: Option<uuid::Uuid>,

    // ── Engine settings ──
    pub engine: Engine,
    pub sharpen: u8,
    pub depth16: bool,
    pub target_dpi: u32,

    // ── Color management ──
    pub output_icc: Option<IccProfileEntry>,
    pub intent: Intent,
    pub bpc: bool,
    pub softproof_enabled: bool,

    // ── Output ──
    pub output_dir: PathBuf,
    pub print_to_file: bool,

    // ── Processing ──
    pub proc_state: ProcState,
    pub proc_rx: Option<Receiver<Result<(Vec<PathBuf>, ProcessTarget), String>>>,

    // ── Right-panel tab ──
    pub right_tab: RightTab,

    // ── Status ──
    pub log: Vec<String>,
    pub show_log: bool,

    // ── Saved-settings restoration ──
    pub pending_printer_name: Option<String>,
    pub pending_page_size_name: Option<String>,
    pub pending_user_border: Option<Borders>,

    // ── Splash screen ──
    pub discovery_complete: bool,

    // ── Monitor ICC profile ──
    pub monitor_icc_profile: Option<Vec<u8>>,
    pub monitor_icc_override: Option<String>,
    /// UI-only: tracks whether the Preferences "Override" checkbox is ticked,
    /// independent of whether a profile has actually been chosen yet.
    pub pref_override_checked: bool,

    // ── Printing ──
    pub show_print_confirm: bool,
    pub pending_print_paths: Vec<PathBuf>,
    pub print_rx: Option<Receiver<Result<(), String>>>,
    pub print_log_rx: Option<Receiver<String>>,

    // ── ICC Picker Modal ──
    pub show_icc_picker: bool,
    pub icc_profiles: Vec<IccProfileEntry>,
    pub icc_filter_text: String,
    pub icc_profile_filter: IccProfileFilter,
    pub icc_scan_pending: bool,
    pub icc_scan_rx: Option<Receiver<Vec<IccProfileEntry>>>,
    pub icc_auto_switch_pending: bool,
    pub saved_icc_filter_for_restore: IccProfileFilter,
    pub icc_picker_context: IccPickerContext,
    pub icc_curated_profiles: Vec<IccProfileEntry>,
    pub icc_picker_highlighted_path: Option<PathBuf>,
    pub show_icc_missing_alert: bool,
    pub icc_missing_alert_msg: String,

    // ── CLI auto-load ──
    pub auto_enqueue_path: Option<PathBuf>,
    pub auto_enqueue_pending: bool,

    // ── Custom size modal ──
    pub show_custom_size_modal: bool,
    pub custom_size_mode: CustomSizeMode,
    pub custom_size_w_str: String,
    pub custom_size_h_str: String,
    pub custom_size_long_str: String,
    pub custom_size_input_is_metric: bool,

    // ── Crop editor modal ──
    pub show_crop_editor: bool,
    pub crop_editor_queue_id: Option<Uuid>,
    pub crop_editor_uv: (f32, f32, f32, f32),
    pub crop_editor_zoom: f32, // Zoom level: 1.0 = default crop size
    pub crop_editor_center: (f32, f32), // Center position (u, v) for zoom operations
    pub crop_editor_default_w: f32, // Initial crop width at zoom = 1.0
    pub crop_editor_default_h: f32, // Initial crop height at zoom = 1.0
    pub crop_editor_dragging: bool,
    pub crop_editor_drag_start: Option<egui::Pos2>,
    pub crop_editor_drag_start_uv: Option<(f32, f32, f32, f32)>,
    pub crop_editor_resizing: bool,
    pub crop_editor_resize_start_pos: Option<egui::Pos2>,
    pub crop_editor_resize_start_uv: Option<(f32, f32, f32, f32)>,
    pub crop_editor_inverted: bool,

    // ── Freehand drag state ──
    pub freehand_dragging: bool,
    pub freehand_drag_id: Option<Uuid>,
    pub freehand_drag_start_pos: Option<egui::Pos2>,
    pub freehand_drag_start_pt: Option<(f32, f32)>,

    // ── Preferences modal ──
    pub show_preferences: bool,
    pub use_metric: bool,
    pub safe_8bit_tiff_print_path: bool,
    pub experimental_escp_image_placement: bool,

    // ── About modal ──
    pub show_about: bool,

    // ── Custom border color modal ──
    pub custom_border_color_temp: [u8; 3],

    // ── Cut marks ──
    pub cut_marks: CutMarks,

    // ── Multi-select & drag-and-drop ──
    pub selected_paths: HashSet<PathBuf>,
    pub auto_enqueue_queue: VecDeque<PathBuf>,
    pub drag_active: bool,

    // ── Batch add mode ──
    /// When true, Image Properties tab shows only print sizes and clicking
    /// one enqueues all selected_paths images with that size.
    pub batch_add_mode: bool,
    /// Size index chosen for the current batch (None = Fit to Page).
    pub batch_target_size_idx: Option<usize>,

    // ── Saved presets ──
    pub saved_presets: Vec<(std::path::PathBuf, crate::templates::PresetTemplate)>,
    pub show_manage_presets: bool,
    pub show_preset_details: bool,
    pub show_preset_notice: bool,
    pub preset_notice_lines: Vec<String>,
    pub preset_applied_lines: Vec<String>,
    pub selected_preset_name: Option<String>,
    pub preset_picker_highlighted: Option<std::path::PathBuf>,
}

impl AppState {
    pub fn new(
        thumb_tx: Sender<(PathBuf, ColorImage, Option<Vec<u8>>, LoadKind)>,
        thumb_rx: Receiver<(PathBuf, ColorImage, Option<Vec<u8>>, LoadKind)>,
        home: PathBuf,
        saved_out_dir: PathBuf,
        saved_icc: Option<IccProfileEntry>,
        saved_engine: Engine,
        saved_intent: Intent,
        saved_sharpen: u8,
        saved_depth16: bool,
        saved_target_dpi: u32,
        saved_icc_filter: IccProfileFilter,
        pending_printer_name: Option<String>,
        pending_page_size_name: Option<String>,
        pending_user_border: Option<Borders>,
        monitor_icc_profile: Option<Vec<u8>>,
        discovery_rx: Receiver<DiscoveryEvent>,
        saved_show_log: bool,
        saved_bpc: bool,
        saved_use_metric: bool,
        saved_safe_8bit: bool,
        saved_experimental_escp_image_placement: bool,
        curated_icc_profiles: Vec<IccProfileEntry>,
        devices: Vec<crate::devices::RemovableDevice>,
        device_rx: std::sync::mpsc::Receiver<crate::devices::DeviceEvent>,
        device_action_tx: std::sync::mpsc::Sender<crate::devices::DeviceAction>,
    ) -> Self {
        Self {
            current_dir: home.clone(),
            subdirs: Vec::new(),
            image_files: Vec::new(),
            thumbs: HashMap::new(),
            thumb_tx,
            thumb_rx,
            stager_tx: None,
            staged: None,
            staged_embedded_icc: None,
            staged_source_image: None,
            staged_img_size: None,
            selected: None,
            selected_embedded_icc: None,
            selected_source_image: None,
            highlighted: None,
            canvas_tex: None,
            canvas_img_size: None,
            full_images: HashMap::new(),
            embedded_icc_by_path: HashMap::new(),
            loading_images: HashSet::new(),
            preview_textures: HashMap::new(),
            preview_icc_images: HashMap::new(),
            preview_icc_settings_hash: 0,
            preview_border_colors: HashMap::new(),
            preview_dirty: true,
            preview_cache_page: None,
            queue: Vec::new(),
            selected_queue_id: None,
            current_page: 0,
            page_count: 1,
            canvas_hit_rects: Vec::new(),
            nav_history: Vec::new(),
            nav_forward: Vec::new(),
            tree_expanded: HashMap::new(),
            tree_children_cache: HashMap::new(),
            // Initial true: on startup (restored deep dir), reveal the current
            // directory in the tree as well.
            tree_focus_pending: true,
            addr_bar: String::new(),
            thumb_zoom: 1.0,
            thumb_pool: rayon::ThreadPoolBuilder::new()
                .num_threads(4)
                .build()
                .expect("failed to create thumbnail thread pool"),
            debouncer: None,
            refresh_rx: None,
            watched_dir: None,
            last_watch_refresh: None,
            printers: Vec::new(),
            all_caps: HashMap::new(),
            caps: None,
            printer_idx: 0,
            discovery_rx: Some(discovery_rx),
            devices,
            device_rx: Some(device_rx),
            device_action_tx,
            pending_mount_nav: None,
            show_props: false,
            props_media_idx: 0,
            props_slot_idx: 0,
            selected_page_size_idx: 0,
            extra_option_indices: HashMap::new(),
            pending_extra_option_indices: None,
            pending_media_type_key: None,
            pending_input_slot_key: None,
            reported_border: Borders::default(),
            user_border: Borders::default(),
            border_edit_l: format!("{:.3}", 0.25),
            border_edit_r: format!("{:.3}", 0.25),
            border_edit_t: format!("{:.3}", 0.25),
            border_edit_b: format!("{:.3}", 0.25),
            border_width_edit_string: String::new(),
            border_width_edit_focus: false,
            border_width_edit_item_id: None,
            engine: saved_engine,
            sharpen: saved_sharpen,
            depth16: saved_depth16,
            target_dpi: saved_target_dpi,
            output_icc: saved_icc,
            intent: saved_intent,
            bpc: saved_bpc,
            softproof_enabled: false,
            output_dir: saved_out_dir,
            print_to_file: false,
            proc_state: ProcState::Idle,
            proc_rx: None,
            right_tab: RightTab::PrinterSettings,
            log: Vec::new(),
            show_log: saved_show_log,
            pending_printer_name,
            pending_page_size_name,
            pending_user_border,
            discovery_complete: false,
            monitor_icc_profile,
            monitor_icc_override: None,
            pref_override_checked: false,
            show_print_confirm: false,
            pending_print_paths: Vec::new(),
            print_rx: None,
            print_log_rx: None,
            show_icc_picker: false,
            icc_profiles: Vec::new(),
            icc_filter_text: String::new(),
            icc_profile_filter: saved_icc_filter,
            icc_scan_pending: false,
            icc_scan_rx: None,
            icc_auto_switch_pending: false,
            saved_icc_filter_for_restore: saved_icc_filter,
            auto_enqueue_path: None,
            auto_enqueue_pending: false,
            show_crop_editor: false,
            crop_editor_queue_id: None,
            crop_editor_uv: (0.0, 0.0, 1.0, 1.0),
            crop_editor_zoom: 1.0,
            crop_editor_center: (0.5, 0.5),
            crop_editor_default_w: 1.0,
            crop_editor_default_h: 1.0,
            crop_editor_dragging: false,
            crop_editor_drag_start: None,
            crop_editor_drag_start_uv: None,
            crop_editor_resizing: false,
            crop_editor_resize_start_pos: None,
            crop_editor_resize_start_uv: None,
            crop_editor_inverted: false,
            freehand_dragging: false,
            freehand_drag_id: None,
            freehand_drag_start_pos: None,
            freehand_drag_start_pt: None,
            show_custom_size_modal: false,
            custom_size_mode: CustomSizeMode::Specific,
            custom_size_w_str: String::new(),
            custom_size_h_str: String::new(),
            custom_size_long_str: String::new(),
            custom_size_input_is_metric: false,
            show_preferences: false,
            use_metric: saved_use_metric,
            safe_8bit_tiff_print_path: saved_safe_8bit,
            experimental_escp_image_placement: saved_experimental_escp_image_placement,
            show_about: false,
            custom_border_color_temp: [0, 0, 0],
            icc_picker_context: IccPickerContext::Output,
            icc_curated_profiles: curated_icc_profiles,
            icc_picker_highlighted_path: None,
            show_icc_missing_alert: false,
            icc_missing_alert_msg: String::new(),
            cut_marks: CutMarks::None,
            selected_paths: HashSet::new(),
            auto_enqueue_queue: VecDeque::new(),
            drag_active: false,
            batch_add_mode: false,
            batch_target_size_idx: None,
            saved_presets: Vec::new(),
            show_manage_presets: false,
            show_preset_details: false,
            show_preset_notice: false,
            preset_notice_lines: Vec::new(),
            preset_applied_lines: Vec::new(),
            selected_preset_name: None,
            preset_picker_highlighted: None,
        }
    }
}
