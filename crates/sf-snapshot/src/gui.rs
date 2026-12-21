use crate::autostart::set_autostart;
use crate::tray::{TrayAction, TrayController};
use crate::watcher::{
    normalize_process_target, read_session_telemetry, spawn_update_check_thread,
    trigger_manual_collection, CollectPopupState, SessionTelemetryMeta, SharedWatcherState,
    UpdateUiStatus, WatcherStatus,
};
use chrono::{DateTime, Local, Utc};
use eframe::egui;
use sf_snapshot_core::bundle::{
    create_shareable_zip_selected, list_session_media_files, SessionMediaItem,
};
use sf_snapshot_core::collector::CollectorState;
use sf_snapshot_core::config::{AppConfig, ModManagerKind};
use sf_snapshot_core::discovery::{discover_environment, DiscoveredEnvironment};
use sf_snapshot_core::media::attach_media_file;
use sf_snapshot_core::retention::{apply_retention, list_sessions, SessionRecord};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Starfield-inspired perceptual dark-slate palette (calm elevation ramp + crisp 1px borders)
const BG_CANVAS: egui::Color32 = egui::Color32::from_rgb(13, 19, 31);
const BG_PANEL: egui::Color32 = egui::Color32::from_rgb(18, 26, 42);
const BG_SURFACE: egui::Color32 = egui::Color32::from_rgb(25, 36, 56);
const BG_MODAL: egui::Color32 = egui::Color32::from_rgb(21, 31, 49);
const BG_INPUT: egui::Color32 = egui::Color32::from_rgb(10, 15, 25);
const BG_HOVER: egui::Color32 = egui::Color32::from_rgb(33, 48, 74);
const BG_ACTIVE: egui::Color32 = egui::Color32::from_rgb(42, 62, 96);

const BORDER_SUBTLE: egui::Color32 = egui::Color32::from_rgb(40, 56, 84);
const BORDER_INPUT: egui::Color32 = egui::Color32::from_rgb(58, 82, 118);
const BORDER_STRONG: egui::Color32 = egui::Color32::from_rgb(76, 108, 154);

const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(234, 240, 249);
const TEXT_SECONDARY: egui::Color32 = egui::Color32::from_rgb(186, 200, 222);
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(142, 162, 192);

const ACCENT_CYAN: egui::Color32 = egui::Color32::from_rgb(92, 200, 255);
const ACCENT_CYAN_BG: egui::Color32 = egui::Color32::from_rgb(26, 92, 138);
const ACCENT_CYAN_SUBTLE_BG: egui::Color32 = egui::Color32::from_rgb(20, 52, 78);
const ACCENT_CYAN_SUBTLE_BORDER: egui::Color32 = egui::Color32::from_rgb(48, 126, 174);

const ACCENT_GOLD: egui::Color32 = egui::Color32::from_rgb(245, 196, 74);
const ACCENT_GOLD_BG: egui::Color32 = egui::Color32::from_rgb(56, 46, 22);
const ACCENT_GOLD_BORDER: egui::Color32 = egui::Color32::from_rgb(138, 110, 44);

const ACCENT_AMBER: egui::Color32 = egui::Color32::from_rgb(255, 198, 78);
const ACCENT_AMBER_BG: egui::Color32 = egui::Color32::from_rgb(56, 42, 20);
const ACCENT_AMBER_BORDER: egui::Color32 = egui::Color32::from_rgb(156, 114, 38);

const ACCENT_GREEN: egui::Color32 = egui::Color32::from_rgb(94, 222, 138);
const ACCENT_GREEN_BG: egui::Color32 = egui::Color32::from_rgb(18, 52, 38);
const ACCENT_GREEN_BORDER: egui::Color32 = egui::Color32::from_rgb(44, 128, 82);

const ACCENT_TEAL: egui::Color32 = egui::Color32::from_rgb(78, 214, 198);
const ACCENT_TEAL_BG: egui::Color32 = egui::Color32::from_rgb(18, 52, 56);
const ACCENT_TEAL_BORDER: egui::Color32 = egui::Color32::from_rgb(44, 128, 126);

const ACCENT_RED: egui::Color32 = egui::Color32::from_rgb(255, 124, 128);
const DANGER_BG: egui::Color32 = egui::Color32::from_rgb(132, 34, 42);
const DANGER_BORDER: egui::Color32 = egui::Color32::from_rgb(220, 86, 94);
const DANGER_SUBTLE_BG: egui::Color32 = egui::Color32::from_rgb(54, 24, 32);
const DANGER_SUBTLE_BORDER: egui::Color32 = egui::Color32::from_rgb(136, 56, 66);

const WIDE_BREAKPOINT: f32 = 1060.0;

#[cfg(windows)]
fn find_own_main_hwnd() -> isize {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    extern "system" {
        fn FindWindowExW(
            hwnd_parent: isize,
            hwnd_child_after: isize,
            lpsz_class: *const u16,
            lpsz_window: *const u16,
        ) -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
    }

    let title: Vec<u16> = OsStr::new("Starfield Session Snapshot")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let self_pid = unsafe { GetCurrentProcessId() };
    let mut prev = 0isize;
    loop {
        let hwnd = unsafe { FindWindowExW(0, prev, std::ptr::null(), title.as_ptr()) };
        if hwnd == 0 {
            return 0;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == self_pid {
            return hwnd;
        }
        prev = hwnd;
    }
}

#[cfg(windows)]
fn native_window_is_visible_and_unminimized() -> Option<bool> {
    #[link(name = "user32")]
    extern "system" {
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
    }

    let hwnd = find_own_main_hwnd();
    if hwnd == 0 {
        return None;
    }
    unsafe { Some(IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0) }
}

#[cfg(not(windows))]
fn native_window_is_visible_and_unminimized() -> Option<bool> {
    None
}

#[cfg(windows)]
fn set_window_cloaked_native(cloaked: bool) -> bool {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const i32,
            cb_attribute: u32,
        ) -> i32;
    }

    const DWMWA_CLOAK: u32 = 13;
    let hwnd = find_own_main_hwnd();
    if hwnd == 0 {
        return false;
    }
    let val = i32::from(cloaked);
    let hr = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&raw const val).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    hr >= 0
}

#[cfg(not(windows))]
fn set_window_cloaked_native(_cloaked: bool) -> bool {
    false
}

#[cfg(windows)]
fn focus_window_foreground_native() {
    #[link(name = "user32")]
    extern "system" {
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }

    let hwnd = find_own_main_hwnd();
    if hwnd != 0 {
        unsafe {
            SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(not(windows))]
fn focus_window_foreground_native() {}

fn show_and_focus_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
    ctx.request_repaint_after(Duration::from_millis(50));
}

fn apply_starfield_theme(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();

    // Instrument-grade spacing & 300ms tooltip warm-up delay
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.window_margin = egui::Margin::same(14);
    style.spacing.indent = 16.0;
    style.spacing.interact_size.y = 26.0;
    style.interaction.tooltip_delay = 0.30;

    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_MODAL;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = BG_SURFACE;
    visuals.code.bg_color = BG_INPUT;

    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.window_stroke = egui::Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.window_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 2,
        color: egui::Color32::from_black_alpha(150),
    };
    visuals.menu_corner_radius = egui::CornerRadius::same(6);

    visuals.selection.bg_fill = ACCENT_CYAN_BG;
    visuals.selection.stroke = egui::Stroke::new(1.5_f32, ACCENT_CYAN);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_MUTED);
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_INPUT);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, ACCENT_CYAN);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.5_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.active.bg_fill = BG_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BG_ACTIVE;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.5_f32, ACCENT_CYAN);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.5_f32, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.open.bg_fill = BG_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_HOVER;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, ACCENT_CYAN);
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(6);

    style.visuals = visuals;
    ctx.set_global_style(style);
}

fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).strong().color(TEXT_PRIMARY))
            .fill(ACCENT_CYAN_BG)
            .stroke(egui::Stroke::new(1.0_f32, ACCENT_CYAN)),
    )
}

fn secondary_accent_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(ACCENT_CYAN))
            .fill(ACCENT_CYAN_SUBTLE_BG)
            .stroke(egui::Stroke::new(1.0_f32, ACCENT_CYAN_SUBTLE_BORDER)),
    )
}

fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).strong().color(TEXT_PRIMARY))
            .fill(DANGER_BG)
            .stroke(egui::Stroke::new(1.0_f32, DANGER_BORDER)),
    )
}

fn subtle_danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(ACCENT_RED))
            .fill(BG_SURFACE)
            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE)),
    )
}

fn draw_status_dot(ui: &mut egui::Ui, color: egui::Color32, with_halo: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::hover());
    let center = rect.center();
    if with_halo {
        ui.painter()
            .circle_filled(center, 5.5_f32, color.gamma_multiply(0.24_f32));
    }
    ui.painter().circle_filled(center, 3.6_f32, color);
}

fn status_pill(
    ui: &mut egui::Ui,
    text: &str,
    fg: egui::Color32,
    bg: egui::Color32,
    border: egui::Color32,
) -> egui::Response {
    egui::Frame::NONE
        .fill(bg)
        .stroke(egui::Stroke::new(1.0_f32, border))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(egui::RichText::new(text).monospace().size(11.0).color(fg))
                    .selectable(false),
            );
        })
        .response
}

fn hrow_rtl(ui: &mut egui::Ui, height: f32, add_contents: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::right_to_left(egui::Align::Center),
        add_contents,
    );
}

fn section_card(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    right_badge: Option<&str>,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::NONE
        .fill(BG_PANEL)
        .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(14, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .monospace()
                        .size(11.5)
                        .strong()
                        .color(ACCENT_CYAN),
                );
                if let Some(badge) = right_badge {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        status_pill(ui, badge, TEXT_SECONDARY, BG_SURFACE, BORDER_SUBTLE);
                    });
                }
            });
            if let Some(sub) = subtitle {
                ui.label(
                    egui::RichText::new(sub)
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            }
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(3.0);
            add_contents(ui);
        });
}

fn callout_banner(
    ui: &mut egui::Ui,
    accent: egui::Color32,
    bg: egui::Color32,
    border: egui::Color32,
    tag: &str,
    message: &str,
) {
    let resp = egui::Frame::NONE
        .fill(bg)
        .stroke(egui::Stroke::new(1.0_f32, border))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin {
            left: 12,
            right: 10,
            top: 5,
            bottom: 5,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(tag)
                        .monospace()
                        .size(11.0)
                        .strong()
                        .color(accent),
                );
                ui.label(egui::RichText::new(message).size(12.0).color(TEXT_SECONDARY));
            });
        })
        .response;

    let stripe = egui::Rect::from_min_max(
        resp.rect.min + egui::vec2(1.0, 2.0),
        egui::pos2(resp.rect.min.x + 4.0, resp.rect.max.y - 2.0),
    );
    ui.painter()
        .rect_filled(stripe, egui::CornerRadius::same(2), accent);
}

fn modal_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(BG_MODAL)
        .stroke(egui::Stroke::new(1.0_f32, BORDER_STRONG))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(18))
        .shadow(egui::Shadow {
            offset: [0, 10],
            blur: 28,
            spread: 2,
            color: egui::Color32::from_black_alpha(180),
        })
}

fn modal_header(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>, danger: bool) -> bool {
    let mut close_clicked = false;
    let title_color = if danger { ACCENT_RED } else { TEXT_PRIMARY };
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(title)
                    .size(16.5)
                    .strong()
                    .color(title_color),
            );
            if let Some(sub) = subtitle {
                ui.label(egui::RichText::new(sub).monospace().size(11.5).color(TEXT_MUTED));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            if ui
                .add_sized([24.0, 24.0], egui::Button::new("×"))
                .on_hover_text("Close (Esc)")
                .clicked()
            {
                close_clicked = true;
            }
        });
    });
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(6.0);
    close_clicked
}

fn format_size_mb(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn drag_value_fixed<Num: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    val: &mut Num,
    range: std::ops::RangeInclusive<Num>,
    suffix: &str,
    tip: &str,
) -> bool {
    let mut dv = egui::DragValue::new(val).range(range);
    if !suffix.is_empty() {
        dv = dv.suffix(suffix);
    }
    ui.scope(|ui| {
        ui.style_mut().override_font_id = Some(egui::FontId::monospace(12.5));
        ui.add_sized([92.0, 24.0], dv).on_hover_text(tip).changed()
    })
    .inner
}

fn recessed_list_frame(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(BG_INPUT)
        .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn two_col_layout<S>(
    ui: &mut egui::Ui,
    left_fraction: f32,
    gap: f32,
    state: &mut S,
    add_left: impl FnOnce(&mut egui::Ui, &mut S),
    add_right: impl FnOnce(&mut egui::Ui, &mut S),
) {
    let total_w = ui.available_width();
    let left_w = ((total_w - gap) * left_fraction).floor().max(260.0);
    let right_w = (total_w - gap - left_w).max(260.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.allocate_ui_with_layout(
            egui::vec2(left_w, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_width(left_w);
                ui.set_min_width(left_w);
                ui.set_max_width(left_w);
                add_left(ui, state);
            },
        );
        ui.allocate_ui_with_layout(
            egui::vec2(right_w, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_width(right_w);
                ui.set_min_width(right_w);
                ui.set_max_width(right_w);
                add_right(ui, state);
            },
        );
    });
}

fn middle_truncate(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars || max_chars < 12 {
        return s.to_string();
    }
    let keep = max_chars - 1;
    let head = keep / 2;
    let tail = keep - head;
    let prefix: String = s.chars().take(head).collect();
    let suffix: String = s.chars().skip(total - tail).collect();
    format!("{}…{}", prefix, suffix)
}

fn render_modal_scrim(ctx: &egui::Context, id: &str) {
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique(id))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(178));
        });
}

#[derive(Debug, Clone)]
struct BundlePickerState {
    session_id: String,
    media_items: Vec<(SessionMediaItem, bool)>, // (item, selected - unchecked by default for safety!)
    scrub_usernames: bool,
}

#[derive(Debug, Clone)]
struct DeleteConfirmState {
    session_id: String,
    path: PathBuf,
    archived: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Sessions,
    Setup,
    Media,
    Retention,
}

const DEFAULT_TOAST_TTL: Duration = Duration::from_secs(10);
const IN_FLIGHT_TOAST_TTL: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub(crate) struct StatusToast {
    pub text: String,
    pub set_at: Instant,
    pub ttl: Duration,
    pub msg_seq_at_set: u64,
}

pub(crate) fn remaining_manual_cooldown_secs(
    last_check: Option<Instant>,
    now: Instant,
) -> u64 {
    let Some(prev) = last_check else {
        return 0;
    };
    let window = Duration::from_secs(sf_snapshot_core::updater::MANUAL_CHECK_DEBOUNCE_SECS);
    let elapsed = now.saturating_duration_since(prev);
    if elapsed >= window {
        return 0;
    }
    let rem = window - elapsed;
    rem.as_secs() + u64::from(rem.subsec_nanos() > 0)
}

fn format_verified_timestamp_short(utc: DateTime<Utc>, now_local: DateTime<Local>) -> String {
    let local = utc.with_timezone(&Local);
    if local.date_naive() == now_local.date_naive() {
        local.format("%H:%M:%S").to_string()
    } else {
        local.format("%Y-%m-%d %H:%M").to_string()
    }
}

fn format_verified_timestamp_tooltip(
    utc: Option<DateTime<Utc>>,
    latest_version: Option<&str>,
    from_cache: bool,
) -> String {
    let cur = env!("CARGO_PKG_VERSION");
    let latest_str = latest_version
        .map(|v| format!("v{}", v))
        .unwrap_or_else(|| "unknown".to_string());
    let source_str = if from_cache {
        "Persisted ETag cache (<24h)"
    } else {
        "Live GitHub Releases check"
    };
    match utc {
        Some(ts) => {
            let local = ts.with_timezone(&Local);
            format!(
                "Installed: v{}\nGitHub latest release: {}\nLast verified: {} local ({} UTC)\nSource: {}",
                cur,
                latest_str,
                local.format("%Y-%m-%d %H:%M:%S"),
                ts.format("%Y-%m-%d %H:%M:%S"),
                source_str
            )
        }
        None => format!(
            "Installed: v{}\nGitHub latest release: {}\nSource: {}",
            cur, latest_str, source_str
        ),
    }
}

pub struct SnapshotApp {
    shared: Arc<Mutex<SharedWatcherState>>,
    paused: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    tray: Option<TrayController>,
    window_visible: bool,
    pending_initial_hide: bool,
    cloaked_for_initial_hide: bool,
    restore_repaints_remaining: u8,
    focus_pending_after_show: bool,
    show_window_requested: Arc<AtomicBool>,
    tab: Tab,
    discovered: DiscoveredEnvironment,
    sessions: Vec<SessionRecord>,
    session_telemetry: HashMap<String, SessionTelemetryMeta>,
    selected_session_id: Option<String>,
    session_filter: String,
    zip_scrub_usernames: bool,
    new_watched_proc: String,
    new_redact_term: String,
    status_toast: Option<StatusToast>,
    update_cooldown_notice: bool,
    bundle_picker: Option<BundlePickerState>,
    delete_confirm: Option<DeleteConfirmState>,
    show_update_modal: bool,
}

impl SnapshotApp {
    pub fn new(
        egui_ctx: egui::Context,
        shared: Arc<Mutex<SharedWatcherState>>,
        paused: Arc<AtomicBool>,
        shutdown: Arc<AtomicBool>,
        tray: Option<TrayController>,
        start_visible: bool,
    ) -> Self {
        apply_starfield_theme(&egui_ctx);
        let show_window_requested = Arc::new(AtomicBool::new(false));

        if let Some(ref tc) = tray {
            let ids = tc.ids.clone();
            let shared_bg = Arc::clone(&shared);
            let paused_bg = Arc::clone(&paused);
            let shutdown_bg = Arc::clone(&shutdown);
            let show_req_menu = Arc::clone(&show_window_requested);
            let ctx_bg = egui_ctx.clone();

            // Dedicated blocking menu-event thread: works even when window is hidden on Windows!
            std::thread::spawn(move || {
                let rx = TrayController::menu_receiver();
                while let Ok(ev) = rx.recv() {
                    if let Some(act) = ids.map_menu_event(&ev.id) {
                        match act {
                            TrayAction::Quit => {
                                shutdown_bg.store(true, Ordering::Relaxed);
                                ctx_bg.send_viewport_cmd(egui::ViewportCommand::Close);
                                ctx_bg.request_repaint();
                                // Guarantee immediate exit even if hidden window event loop is asleep
                                std::thread::sleep(Duration::from_millis(120));
                                std::process::exit(0);
                            }
                            TrayAction::OpenGui => {
                                show_req_menu.store(true, Ordering::Release);
                                ctx_bg.request_repaint();
                            }
                            TrayAction::OpenFolder => {
                                let out = {
                                    let st = shared_bg.lock().unwrap();
                                    st.config
                                        .paths
                                        .output_root
                                        .clone()
                                        .unwrap_or_else(AppConfig::default_output_root)
                                };
                                let _ = std::fs::create_dir_all(&out);
                                let _ = open::that(&out);
                            }
                            TrayAction::TogglePause => {
                                let prev = paused_bg.load(Ordering::Relaxed);
                                let next = !prev;
                                paused_bg.store(next, Ordering::Relaxed);
                                ctx_bg.request_repaint();
                            }
                            TrayAction::CollectNow => {
                                let show_pop = {
                                    let mut st = shared_bg.lock().unwrap();
                                    if matches!(st.status, WatcherStatus::Collecting) {
                                        None
                                    } else {
                                        st.status = WatcherStatus::Collecting;
                                        let show = st.config.watcher.show_collect_popup;
                                        if show {
                                            st.collect_popup = CollectPopupState::Running;
                                        }
                                        Some(show)
                                    }
                                };
                                if let Some(show_pop) = show_pop {
                                    if show_pop {
                                        show_req_menu.store(true, Ordering::Release);
                                    }
                                    ctx_bg.request_repaint();
                                    let s = Arc::clone(&shared_bg);
                                    let c = ctx_bg.clone();
                                    std::thread::spawn(move || {
                                        let _ = trigger_manual_collection(&s, true);
                                        c.request_repaint();
                                    });
                                }
                            }
                            TrayAction::BundleLatest => {
                                shared_bg.lock().unwrap().pending_bundle_latest = true;
                                show_req_menu.store(true, Ordering::Release);
                                ctx_bg.request_repaint();
                            }
                            TrayAction::UpdateAction => {
                                {
                                    let mut st = shared_bg.lock().unwrap();
                                    let has_unskipped = match &st.update_status {
                                        UpdateUiStatus::Available { release: rel, .. } => {
                                            st.config.updates.skipped_version.as_deref()
                                                != Some(rel.version.as_str())
                                        }
                                        _ => false,
                                    };
                                    if has_unskipped {
                                        st.pending_open_update_panel = true;
                                    } else {
                                        st.pending_manual_update_check = true;
                                    }
                                }
                                show_req_menu.store(true, Ordering::Release);
                                ctx_bg.request_repaint();
                            }
                        }
                    }
                }
            });

            // Double-click on tray icon restores the window even while hidden
            let ctx_icon = egui_ctx.clone();
            let show_req_icon = Arc::clone(&show_window_requested);
            std::thread::spawn(move || {
                let rx = TrayController::icon_receiver();
                while let Ok(ev) = rx.recv() {
                    if matches!(ev, tray_icon::TrayIconEvent::DoubleClick { .. }) {
                        show_req_icon.store(true, Ordering::Release);
                        ctx_icon.request_repaint();
                    }
                }
            });
        }
        let (cfg, discovered) = {
            let st = shared.lock().unwrap();
            let d = discover_environment(&st.config);
            (st.config.clone(), d)
        };
        let zip_scrub_usernames = cfg.export.zip_scrub_usernames_default;
        let cloaked_for_initial_hide = if !start_visible {
            set_window_cloaked_native(true)
        } else {
            false
        };
        let mut app = Self {
            shared,
            paused,
            shutdown,
            tray,
            window_visible: start_visible,
            pending_initial_hide: !start_visible,
            cloaked_for_initial_hide,
            restore_repaints_remaining: 0,
            focus_pending_after_show: false,
            show_window_requested,
            tab: Tab::Sessions,
            discovered,
            sessions: Vec::new(),
            session_telemetry: HashMap::new(),
            selected_session_id: None,
            session_filter: String::new(),
            zip_scrub_usernames,
            new_watched_proc: String::new(),
            new_redact_term: String::new(),
            status_toast: None,
            update_cooldown_notice: false,
            bundle_picker: None,
            delete_confirm: None,
            show_update_modal: false,
        };
        if start_visible {
            app.refresh_sessions();
        }
        app
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.set_toast_with_ttl(msg, DEFAULT_TOAST_TTL);
    }

    fn set_toast_with_ttl(&mut self, msg: impl Into<String>, ttl: Duration) {
        let seq = self.shared.lock().unwrap().last_message_seq;
        self.update_cooldown_notice = false;
        self.status_toast = Some(StatusToast {
            text: msg.into(),
            set_at: Instant::now(),
            ttl,
            msg_seq_at_set: seq,
        });
    }

    fn clear_transient_notices(&mut self) {
        self.status_toast = None;
        self.update_cooldown_notice = false;
    }

    fn output_root(&self) -> PathBuf {
        let st = self.shared.lock().unwrap();
        st.config
            .paths
            .output_root
            .clone()
            .unwrap_or_else(AppConfig::default_output_root)
    }

    fn is_collecting(&self) -> bool {
        matches!(self.shared.lock().unwrap().status, WatcherStatus::Collecting)
    }

    fn has_active_sessions(&self) -> bool {
        self.sessions.iter().any(|s| !s.archived)
    }

    fn trigger_collect_from_gui(&mut self, ctx: &egui::Context) {
        if self.is_collecting() {
            return;
        }
        {
            let mut st = self.shared.lock().unwrap();
            if st.config.watcher.show_collect_popup {
                st.collect_popup = CollectPopupState::Running;
            }
        }
        let shared = Arc::clone(&self.shared);
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let _ = trigger_manual_collection(&shared, true);
            ctx_clone.request_repaint();
        });
        self.set_toast_with_ttl("Collecting snapshot...", IN_FLIGHT_TOAST_TTL);
    }

    fn open_snapshots_folder(&mut self) {
        let out = self.output_root();
        let _ = std::fs::create_dir_all(&out);
        match open::that(&out) {
            Ok(()) => self.set_toast(format!("Opened {}", out.display())),
            Err(e) => self.set_toast(format!("Could not open folder: {}", e)),
        }
    }

    fn toggle_pause(&mut self) {
        let prev = self.paused.load(Ordering::Relaxed);
        let next = !prev;
        self.paused.store(next, Ordering::Relaxed);
        let msg = if next {
            "Watcher paused. Automatic capture on Starfield exit is suspended."
        } else {
            "Watcher resumed. Watching for Starfield."
        };
        self.set_toast(msg);
    }

    fn refresh_sessions(&mut self) {
        let out = self.output_root();
        let state = CollectorState::load(&out);
        self.sessions = list_sessions(&out, &state.pinned_sessions);
        let mut telemetry = HashMap::new();
        for rec in &self.sessions {
            if !rec.archived {
                telemetry.insert(rec.session_id.clone(), read_session_telemetry(&rec.path));
            }
        }
        self.session_telemetry = telemetry;
        if let Some(ref sel) = self.selected_session_id {
            if !self.sessions.iter().any(|s| &s.session_id == sel) {
                self.selected_session_id = self.sessions.first().map(|s| s.session_id.clone());
            }
        } else {
            self.selected_session_id = self.sessions.first().map(|s| s.session_id.clone());
        }
        let mut st = self.shared.lock().unwrap();
        st.sessions_dirty = false;
    }

    fn filtered_session_indices(&self) -> Vec<usize> {
        let filter_low = self.session_filter.trim().to_ascii_lowercase();
        self.sessions
            .iter()
            .enumerate()
            .filter_map(|(idx, rec)| {
                if filter_low.is_empty() {
                    return Some(idx);
                }
                let id_match = rec.session_id.to_ascii_lowercase().contains(&filter_low);
                let crash_match = filter_low == "crash" && rec.crash_count > 0;
                let pin_match = filter_low == "pinned" && rec.pinned;
                let zip_match = filter_low == "zip" && rec.archived;
                (id_match || crash_match || pin_match || zip_match).then_some(idx)
            })
            .collect()
    }

    fn save_config(&mut self) {
        let save_res = {
            let st = self.shared.lock().unwrap();
            st.config.save(&st.config_path).map(|()| {
                (
                    st.config_path.display().to_string(),
                    discover_environment(&st.config),
                )
            })
        };
        match save_res {
            Ok((path_disp, disc)) => {
                self.discovered = disc;
                self.set_toast(format!("Saved settings to {}", path_disp));
            }
            Err(e) => {
                self.set_toast(format!("Failed to save config: {}", e));
            }
        }
    }

    fn bundle_session(&mut self, session_id: &str) {
        let out = self.output_root();
        let media = list_session_media_files(&out, session_id);
        let media_items: Vec<(SessionMediaItem, bool)> = media
            .into_iter()
            .map(|m| (m, false)) // unchecked by default so nothing sensitive is ever bundled accidentally
            .collect();
        self.bundle_picker = Some(BundlePickerState {
            session_id: session_id.to_string(),
            media_items,
            scrub_usernames: self.zip_scrub_usernames,
        });
    }

    fn execute_bundle_export(&mut self, picker: &BundlePickerState) {
        let out = self.output_root();
        let dest = out.join("exports").join(format!("{}.zip", picker.session_id));
        let selected: std::collections::BTreeSet<String> = picker
            .media_items
            .iter()
            .filter(|(_, checked)| *checked)
            .map(|(item, _)| item.relative_path.clone())
            .collect();
        match create_shareable_zip_selected(
            &out,
            &picker.session_id,
            &dest,
            Some(&selected),
            false,
            picker.scrub_usernames,
        ) {
            Ok(p) => {
                self.set_toast(format!(
                    "Bundled {} ({} media file(s) included)",
                    p.display(),
                    selected.len()
                ));
                if let Some(parent) = p.parent() {
                    let _ = open::that(parent);
                }
            }
            Err(e) => {
                self.set_toast(format!("ZIP export failed: {}", e));
            }
        }
    }

    fn bundle_latest(&mut self) {
        self.refresh_sessions();
        if let Some(latest) = self.sessions.iter().find(|s| !s.archived).cloned() {
            self.bundle_session(&latest.session_id);
        } else {
            self.set_toast("No active sessions available to bundle yet.");
        }
    }

    fn trigger_manual_update_check(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let on_cooldown = {
            let mut st = self.shared.lock().unwrap();
            if matches!(st.update_status, UpdateUiStatus::Checking) {
                return;
            }
            let rem = remaining_manual_cooldown_secs(st.last_manual_update_check, now);
            if rem > 0 {
                true
            } else {
                st.last_manual_update_check = Some(now);
                st.update_status = UpdateUiStatus::Checking;
                false
            }
        };
        if on_cooldown {
            self.status_toast = None;
            self.update_cooldown_notice = true;
            return;
        }
        self.set_toast_with_ttl("Checking GitHub Releases for updates…", IN_FLIGHT_TOAST_TTL);
        let ctx_done = ctx.clone();
        spawn_update_check_thread(
            Arc::clone(&self.shared),
            Arc::clone(&self.shutdown),
            0,
            true,
            Some(Arc::new(move |_| {
                ctx_done.request_repaint();
            })),
        );
    }

    fn active_unskipped_update(&self) -> Option<sf_snapshot_core::updater::ReleaseInfo> {
        let st = self.shared.lock().unwrap();
        match &st.update_status {
            UpdateUiStatus::Available { release: rel, .. }
                if st.config.updates.skipped_version.as_deref() != Some(rel.version.as_str()) =>
            {
                Some(rel.clone())
            }
            _ => None,
        }
    }

    fn handle_tray_events(&mut self, _ctx: &egui::Context) {
        if let Some(ref tray) = self.tray {
            let (status_label, update_label) = {
                let st = self.shared.lock().unwrap();
                let u_label = match &st.update_status {
                    UpdateUiStatus::Available { release: rel, .. }
                        if st.config.updates.skipped_version.as_deref()
                            != Some(rel.version.as_str()) =>
                    {
                        format!("Update Available (v{})...", rel.version)
                    }
                    _ => "Check for Updates".to_string(),
                };
                (st.status.label(), u_label)
            };
            tray.update_status(
                &status_label,
                self.paused.load(Ordering::Relaxed),
                &update_label,
            );
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        let modal_open = self.delete_confirm.is_some()
            || self.bundle_picker.is_some()
            || self.show_update_modal
            || !matches!(
                self.shared.lock().unwrap().collect_popup,
                CollectPopupState::Hidden
            );

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.delete_confirm.is_some() {
                self.delete_confirm = None;
                return;
            }
            if self.bundle_picker.is_some() {
                self.bundle_picker = None;
                return;
            }
            if self.show_update_modal {
                self.show_update_modal = false;
                return;
            }
            let mut st = self.shared.lock().unwrap();
            if matches!(st.collect_popup, CollectPopupState::Finished { .. }) {
                st.collect_popup = CollectPopupState::Hidden;
                return;
            }
            drop(st);
            if self.tab == Tab::Sessions && !self.session_filter.is_empty() {
                self.session_filter.clear();
                return;
            }
        }

        if modal_open || ctx.egui_wants_keyboard_input() {
            return;
        }

        let (
            ctrl_1,
            ctrl_2,
            ctrl_3,
            ctrl_4,
            focus_filter,
            refresh,
            collect,
            bundle,
            open_dir,
            pause,
            arrow_up,
            arrow_down,
            enter_key,
        ) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            let shift = i.modifiers.shift;
            (
                cmd && i.key_pressed(egui::Key::Num1),
                cmd && i.key_pressed(egui::Key::Num2),
                cmd && i.key_pressed(egui::Key::Num3),
                cmd && i.key_pressed(egui::Key::Num4),
                cmd && i.key_pressed(egui::Key::F),
                i.key_pressed(egui::Key::F5) || (cmd && i.key_pressed(egui::Key::R)),
                cmd && shift && i.key_pressed(egui::Key::C),
                cmd && i.key_pressed(egui::Key::E),
                cmd && i.key_pressed(egui::Key::O),
                cmd && i.key_pressed(egui::Key::P),
                !cmd && !shift && i.key_pressed(egui::Key::ArrowUp),
                !cmd && !shift && i.key_pressed(egui::Key::ArrowDown),
                !cmd && !shift && i.key_pressed(egui::Key::Enter),
            )
        });

        if ctrl_1 {
            self.tab = Tab::Sessions;
        } else if ctrl_2 {
            self.tab = Tab::Setup;
        } else if ctrl_3 {
            self.tab = Tab::Media;
        } else if ctrl_4 {
            self.tab = Tab::Retention;
        } else if focus_filter && self.tab == Tab::Sessions && !self.sessions.is_empty() {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("sessions_filter_input")));
        } else if refresh {
            self.refresh_sessions();
            self.set_toast(format!("Refreshed {} session(s).", self.sessions.len()));
        } else if collect {
            self.trigger_collect_from_gui(ctx);
        } else if bundle && self.has_active_sessions() {
            self.bundle_latest();
        } else if open_dir {
            self.open_snapshots_folder();
        } else if pause {
            self.toggle_pause();
        } else if self.tab == Tab::Sessions && (arrow_up || arrow_down || enter_key) {
            let visible = self.filtered_session_indices();
            if !visible.is_empty() {
                let cur_pos = self
                    .selected_session_id
                    .as_deref()
                    .and_then(|sel| {
                        visible
                            .iter()
                            .position(|&idx| self.sessions[idx].session_id == sel)
                    })
                    .unwrap_or(0);
                if arrow_up {
                    let next = cur_pos.saturating_sub(1);
                    self.selected_session_id = Some(self.sessions[visible[next]].session_id.clone());
                } else if arrow_down {
                    let next = (cur_pos + 1).min(visible.len() - 1);
                    self.selected_session_id = Some(self.sessions[visible[next]].session_id.clone());
                } else if enter_key {
                    let rec = &self.sessions[visible[cur_pos]];
                    let out = self.output_root();
                    let target = if rec.archived {
                        rec.path.parent().unwrap_or(&out)
                    } else {
                        &rec.path
                    };
                    let _ = open::that(target);
                }
            }
        }
    }

    fn ui_sessions_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.sessions.is_empty() {
            let out = self.output_root();
            let out_str = out.display().to_string();
            let collecting = self.is_collecting();
            let full_papyrus = self.shared.lock().unwrap().config.capture_full_papyrus_log;
            let mm_label = self.discovered.detected_mod_manager.label();

            ui.add_space(28.0);
            ui.vertical_centered(|ui| {
                egui::Frame::NONE
                    .fill(BG_PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(24))
                    .show(ui, |ui| {
                        ui.set_max_width(560.0);
                        ui.horizontal(|ui| {
                            let badge_w = 132.0_f32;
                            let pad = ((ui.available_width() - badge_w) * 0.5_f32).max(0.0);
                            ui.add_space(pad);
                            status_pill(
                                ui,
                                "READY TO CAPTURE",
                                ACCENT_CYAN,
                                ACCENT_CYAN_SUBTLE_BG,
                                ACCENT_CYAN_SUBTLE_BORDER,
                            );
                        });
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new("No Session Snapshots Yet")
                                .size(18.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(
                                "Snapshots are captured automatically whenever you exit Starfield, or you can capture one manually right now.",
                            )
                            .color(TEXT_SECONDARY),
                        );
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{}  ·  Papyrus.0.log: {}  ·  .jsonl: Intact",
                                mm_label,
                                if full_papyrus { "Full" } else { "Digest" }
                            ))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                        );
                        ui.add_space(8.0);
                        egui::Frame::NONE
                            .fill(BG_INPUT)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(5))
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Output: {}",
                                        middle_truncate(&out_str, 60)
                                    ))
                                    .monospace()
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                                )
                                .on_hover_text(&out_str);
                            });
                        ui.add_space(16.0);
                        ui.allocate_ui(egui::vec2(356.0, 28.0), |ui| {
                            ui.horizontal(|ui| {
                                let collect_btn = ui
                                    .add_enabled_ui(!collecting, |ui| {
                                        ui.add_sized(
                                            [178.0, 28.0],
                                            egui::Button::new(
                                                egui::RichText::new("Collect First Snapshot")
                                                    .strong()
                                                    .color(TEXT_PRIMARY),
                                            )
                                            .fill(ACCENT_CYAN_BG)
                                            .stroke(egui::Stroke::new(1.0_f32, ACCENT_CYAN)),
                                        )
                                    })
                                    .inner
                                    .on_hover_text(
                                        "Capture your current load order, SFSE plugins, and logs now (Ctrl+Shift+C)",
                                    )
                                    .on_disabled_hover_text("A snapshot collection is already in progress.");
                                if collect_btn.clicked() {
                                    self.trigger_collect_from_gui(ctx);
                                }
                                if ui
                                    .add_sized(
                                        [168.0, 28.0],
                                        egui::Button::new("Review Setup & Paths"),
                                    )
                                    .on_hover_text(
                                        "Verify auto-detected Starfield and mod manager paths (Ctrl+2)",
                                    )
                                    .clicked()
                                {
                                    self.tab = Tab::Setup;
                                }
                            });
                        });
                    });
            });
            return;
        }

        let wide_mode = ui.available_width() >= WIDE_BREAKPOINT;
        let toolbar_split = ui.available_width() >= 760.0;
        let mut do_refresh = false;
        let mut scrub_changed = false;

        let render_filter_controls = |ui: &mut egui::Ui, session_filter: &mut String| {
            ui.add(
                egui::TextEdit::singleline(session_filter)
                    .id(egui::Id::unique("sessions_filter_input"))
                    .hint_text("Filter sessions… (Ctrl+F)")
                    .desired_width(180.0),
            )
            .on_hover_text(
                "Filter by session ID or quick tag ('pinned', 'crash', 'zip'). Press Esc to clear.",
            );

            if !session_filter.is_empty()
                && ui
                    .add_sized([24.0, 24.0], egui::Button::new("×"))
                    .on_hover_text("Clear session filter (Esc)")
                    .clicked()
            {
                session_filter.clear();
            }

            let filter_norm = session_filter.trim().to_ascii_lowercase();
            let chips = [
                ("All", "", "Show all captured sessions"),
                ("Pinned", "pinned", "Show only pinned sessions"),
                ("Crashes", "crash", "Show sessions with captured crash logs"),
                ("ZIP", "zip", "Show archived .zip sessions"),
            ];
            for (label, query, tip) in chips {
                let selected = if query.is_empty() {
                    filter_norm.is_empty()
                } else {
                    filter_norm == query
                };
                if ui
                    .selectable_label(selected, label)
                    .on_hover_text(tip)
                    .clicked()
                {
                    if selected && !query.is_empty() {
                        session_filter.clear();
                    } else {
                        *session_filter = query.to_string();
                    }
                }
            }
        };

        if toolbar_split {
            hrow_rtl(ui, 26.0, |ui| {
                if ui
                    .checkbox(&mut self.zip_scrub_usernames, "Scrub ZIP paths")
                    .on_hover_text(
                        "Default privacy setting when exporting a shareable .zip bundle. Replaces your local OS username in file paths with <USER> (Recommended).",
                    )
                    .changed()
                {
                    scrub_changed = true;
                }
                if ui
                    .button("Refresh")
                    .on_hover_text("Rescan Snapshots folder for new or archived sessions (Ctrl+R / F5)")
                    .clicked()
                {
                    do_refresh = true;
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    render_filter_controls(ui, &mut self.session_filter);
                });
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                render_filter_controls(ui, &mut self.session_filter);
                ui.separator();
                if ui
                    .button("Refresh")
                    .on_hover_text("Rescan Snapshots folder for new or archived sessions (Ctrl+R / F5)")
                    .clicked()
                {
                    do_refresh = true;
                }
                if ui
                    .checkbox(&mut self.zip_scrub_usernames, "Scrub ZIP paths")
                    .on_hover_text(
                        "Default privacy setting when exporting a shareable .zip bundle. Replaces your local OS username in file paths with <USER> (Recommended).",
                    )
                    .changed()
                {
                    scrub_changed = true;
                }
            });
        }

        if do_refresh {
            self.refresh_sessions();
            self.set_toast(format!("Refreshed {} session(s).", self.sessions.len()));
        }
        if scrub_changed {
            {
                let mut st = self.shared.lock().unwrap();
                st.config.export.zip_scrub_usernames_default = self.zip_scrub_usernames;
            }
            self.save_config();
        }

        let visible_indices = self.filtered_session_indices();
        let total = self.sessions.len();
        let active = self.sessions.iter().filter(|s| !s.archived).count();
        let archived = total - active;
        let pinned = self.sessions.iter().filter(|s| s.pinned).count();
        let total_bytes: u64 = self.sessions.iter().map(|s| s.bytes).sum();
        let summary_prefix = if visible_indices.len() < total {
            format!("Showing {} of {total} sessions", visible_indices.len())
        } else {
            format!("{total} sessions")
        };

        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(format!(
                "{summary_prefix} · {active} active · {archived} archived · {pinned} pinned · {} total",
                format_size_mb(total_bytes)
            ))
            .monospace()
            .size(11.5)
            .color(TEXT_MUTED),
        );

        if !self.zip_scrub_usernames {
            ui.add_space(4.0);
            callout_banner(
                ui,
                ACCENT_AMBER,
                ACCENT_AMBER_BG,
                ACCENT_AMBER_BORDER,
                "WARNING",
                "Username scrubbing is OFF for ZIP export. Exported logs and paths may expose your local OS username.",
            );
        }
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        // Keep selected session anchored to a visible record for the wide Inspector & keyboard nav
        if !visible_indices.is_empty() {
            let sel_valid = self.selected_session_id.as_deref().is_some_and(|sel| {
                visible_indices
                    .iter()
                    .any(|&idx| self.sessions[idx].session_id == sel)
            });
            if !sel_valid {
                self.selected_session_id =
                    Some(self.sessions[visible_indices[0]].session_id.clone());
            }
        }

        let out = self.output_root();
        let mut action_select: Option<String> = None;
        let mut action_pin: Option<(String, bool)> = None;
        let mut action_zip: Option<String> = None;
        let mut action_attach: Option<PathBuf> = None;
        let mut action_delete: Option<DeleteConfirmState> = None;
        let mut clear_filter = false;

        let render_session_list = |ui: &mut egui::Ui,
                                   sessions: &[SessionRecord],
                                   telemetry_map: &HashMap<String, SessionTelemetryMeta>,
                                   visible: &[usize],
                                   selected_id: Option<&str>,
                                   show_selection: bool,
                                   filter_text: &str,
                                   out_dir: &PathBuf,
                                   action_select: &mut Option<String>,
                                   action_pin: &mut Option<(String, bool)>,
                                   action_zip: &mut Option<String>,
                                   action_attach: &mut Option<PathBuf>,
                                   action_delete: &mut Option<DeleteConfirmState>,
                                   clear_filter: &mut bool| {
            egui::ScrollArea::vertical()
                .id_salt("sessions_list_scroll")
                .show(ui, |ui| {
                    for &idx in visible {
                        let rec = &sessions[idx];
                        let is_selected =
                            show_selection && selected_id == Some(rec.session_id.as_str());
                        let telem = telemetry_map.get(&rec.session_id);

                        let card_fill = if is_selected { BG_SURFACE } else { BG_PANEL };
                        let card_border = if is_selected {
                            ACCENT_CYAN_SUBTLE_BORDER
                        } else {
                            BORDER_SUBTLE
                        };

                        let card_resp = ui
                            .scope_builder(
                                egui::UiBuilder::new()
                                    .id_salt(("session_card", &rec.session_id, idx))
                                    .sense(egui::Sense::click()),
                                |ui| {
                                    egui::Frame::NONE
                                        .fill(card_fill)
                                        .stroke(egui::Stroke::new(1.0_f32, card_border))
                                        .corner_radius(egui::CornerRadius::same(7))
                                        .inner_margin(egui::Margin {
                                            left: 14,
                                            right: 12,
                                            top: 8,
                                            bottom: 8,
                                        })
                                        .show(ui, |ui| {
                                // Row 1: Right-to-left size + critical pills so session_id truncates cleanly with zero overlap
                                hrow_rtl(ui, 22.0, |ui| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(82.0, 20.0),
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(format_size_mb(rec.bytes))
                                                    .monospace()
                                                    .size(12.0)
                                                    .color(TEXT_SECONDARY),
                                            )
                                            .on_hover_text(format!("{} bytes on disk", rec.bytes));
                                        },
                                    );

                                    if rec.papyrus_errors > 0 {
                                        status_pill(
                                            ui,
                                            &format!("{} Papyrus", rec.papyrus_errors),
                                            ACCENT_AMBER,
                                            ACCENT_AMBER_BG,
                                            ACCENT_AMBER_BORDER,
                                        )
                                        .on_hover_text(
                                            "Deduplicated Papyrus script errors recorded in this session",
                                        );
                                    }
                                    if rec.crash_count > 0 {
                                        let label = if rec.crash_count == 1 {
                                            "1 Crash".to_string()
                                        } else {
                                            format!("{} Crashes", rec.crash_count)
                                        };
                                        status_pill(
                                            ui,
                                            &label,
                                            ACCENT_RED,
                                            DANGER_SUBTLE_BG,
                                            DANGER_SUBTLE_BORDER,
                                        )
                                        .on_hover_text("Crash logs captured in this session");
                                    }
                                    if rec.pinned {
                                        status_pill(
                                            ui,
                                            "Pinned",
                                            ACCENT_GOLD,
                                            ACCENT_GOLD_BG,
                                            ACCENT_GOLD_BORDER,
                                        )
                                        .on_hover_text(
                                            "Protected from automatic archiving and retention cleanup",
                                        );
                                    }

                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            if rec.archived {
                                                status_pill(
                                                    ui,
                                                    "ZIP",
                                                    TEXT_MUTED,
                                                    BG_SURFACE,
                                                    BORDER_SUBTLE,
                                                )
                                                .on_hover_text(
                                                    "Archived compressed session stored in archive/*.zip",
                                                );
                                            } else {
                                                status_pill(
                                                    ui,
                                                    "ACTIVE",
                                                    ACCENT_CYAN,
                                                    ACCENT_CYAN_SUBTLE_BG,
                                                    ACCENT_CYAN_SUBTLE_BORDER,
                                                )
                                                .on_hover_text(
                                                    "Active uncompressed session folder ready for inspection or bundling",
                                                );
                                            }

                                            let id_resp = ui
                                                .add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&rec.session_id)
                                                            .monospace()
                                                            .strong()
                                                            .color(TEXT_PRIMARY),
                                                    )
                                                    .truncate()
                                                    .sense(egui::Sense::click()),
                                                )
                                                .on_hover_text(format!(
                                                    "{}\nFull path: {}",
                                                    rec.session_id,
                                                    rec.path.display()
                                                ));
                                            if id_resp.clicked() {
                                                *action_select = Some(rec.session_id.clone());
                                            }
                                        },
                                    );
                                });

                                ui.add_space(5.0);

                                // Row 2: Actions (left) + quiet v0.2.1 telemetry indicators & Delete (right)
                                hrow_rtl(ui, 26.0, |ui| {
                                    if subtle_danger_button(ui, "Delete")
                                        .on_hover_text(
                                            "Permanently remove this session from disk (asks for confirmation)",
                                        )
                                        .clicked()
                                    {
                                        *action_delete = Some(DeleteConfirmState {
                                            session_id: rec.session_id.clone(),
                                            path: rec.path.clone(),
                                            archived: rec.archived,
                                        });
                                    }

                                    if let Some(tm) = telem {
                                        if !tm.truncation_notes.is_empty() {
                                            status_pill(
                                                ui,
                                                "Capped",
                                                ACCENT_AMBER,
                                                ACCENT_AMBER_BG,
                                                ACCENT_AMBER_BORDER,
                                            )
                                            .on_hover_text(tm.truncation_notes.join("\n"));
                                        }
                                        if !tm.jsonl_files.is_empty() {
                                            let label = format!("{} .jsonl", tm.jsonl_files.len());
                                            let tip = format!(
                                                "Intact structured JSONL telemetry (16 MB line-safe cap):\n{}",
                                                tm.jsonl_files.join("\n")
                                            );
                                            status_pill(
                                                ui,
                                                &label,
                                                ACCENT_TEAL,
                                                ACCENT_TEAL_BG,
                                                ACCENT_TEAL_BORDER,
                                            )
                                            .on_hover_text(tip);
                                        }
                                        if tm.papyrus_full_log {
                                            let tip = if tm.papyrus_full_bytes > 0 {
                                                format!(
                                                    "Complete raw logs/Papyrus.0.log ({}) captured alongside papyrus_digest.md",
                                                    format_size_mb(tm.papyrus_full_bytes)
                                                )
                                            } else {
                                                "Complete raw logs/Papyrus.0.log captured alongside papyrus_digest.md"
                                                    .to_string()
                                            };
                                            status_pill(
                                                ui,
                                                "Full Papyrus",
                                                TEXT_SECONDARY,
                                                BG_SURFACE,
                                                BORDER_INPUT,
                                            )
                                            .on_hover_text(tip);
                                        }
                                    }

                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            if !rec.archived
                                                && secondary_accent_button(ui, "Export .zip")
                                                    .on_hover_text(
                                                        "Open the privacy-checked export picker to choose media files and create a shareable .zip",
                                                    )
                                                    .clicked()
                                            {
                                                *action_zip = Some(rec.session_id.clone());
                                            }

                                            if ui
                                                .button("Open")
                                                .on_hover_text(format!(
                                                    "Open {} in your OS file manager",
                                                    rec.path.display()
                                                ))
                                                .clicked()
                                            {
                                                let target = if rec.archived {
                                                    rec.path.parent().unwrap_or(out_dir)
                                                } else {
                                                    &rec.path
                                                };
                                                let _ = open::that(target);
                                            }

                                            if !rec.archived
                                                && ui
                                                    .button("Attach Media…")
                                                    .on_hover_text(
                                                        "Manually copy a screenshot or video clip into this session's media folder",
                                                    )
                                                    .clicked()
                                            {
                                                *action_attach = Some(rec.path.clone());
                                            }

                                            let pin_label = if rec.pinned { "Unpin" } else { "Pin" };
                                            let pin_tip = if rec.pinned {
                                                "Allow automatic retention rules to archive or delete this session"
                                            } else {
                                                "Protect this session from automatic archiving and deletion"
                                            };
                                            if ui.button(pin_label).on_hover_text(pin_tip).clicked()
                                            {
                                                *action_pin =
                                                    Some((rec.session_id.clone(), !rec.pinned));
                                            }
                                        },
                                    );
                                });
                                        });
                                },
                            )
                            .response;

                        if card_resp.clicked() {
                            *action_select = Some(rec.session_id.clone());
                        }

                        // Subtle 3px left state rail for scannability (paired with explicit text pills)
                        let rail_color = if rec.crash_count > 0 {
                            Some(ACCENT_RED)
                        } else if rec.pinned {
                            Some(ACCENT_GOLD)
                        } else if is_selected {
                            Some(ACCENT_CYAN)
                        } else if !rec.archived {
                            Some(ACCENT_CYAN_SUBTLE_BORDER)
                        } else {
                            None
                        };
                        if let Some(color) = rail_color {
                            let stripe = egui::Rect::from_min_max(
                                card_resp.rect.min + egui::vec2(1.0, 4.0),
                                egui::pos2(card_resp.rect.min.x + 4.0, card_resp.rect.max.y - 4.0),
                            );
                            ui.painter()
                                .rect_filled(stripe, egui::CornerRadius::same(2), color);
                        }

                        ui.add_space(5.0);
                    }

                    if visible.is_empty() {
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "No sessions match \"{}\".",
                                    filter_text.trim()
                                ))
                                .color(TEXT_MUTED),
                            );
                            if ui.button("Clear Filter").clicked() {
                                *clear_filter = true;
                            }
                        });
                    }
                });
        };

        if wide_mode {
            let selected_rec = self
                .selected_session_id
                .as_deref()
                .and_then(|sel| self.sessions.iter().find(|s| s.session_id == sel))
                .or_else(|| visible_indices.first().map(|&i| &self.sessions[i]));
            let watcher_status = self.shared.lock().unwrap().status.clone();

            let total_w = ui.available_width();
            let gap = 12.0_f32;
            let right_w = (total_w * 0.31_f32).clamp(340.0, 395.0);
            let left_w = (total_w - gap - right_w).max(540.0);
            let panel_h = ui.available_height();

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    egui::vec2(left_w, panel_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(left_w);
                        ui.set_max_width(left_w);
                        render_session_list(
                            ui,
                            &self.sessions,
                            &self.session_telemetry,
                            &visible_indices,
                            self.selected_session_id.as_deref(),
                            true,
                            &self.session_filter,
                            &out,
                            &mut action_select,
                            &mut action_pin,
                            &mut action_zip,
                            &mut action_attach,
                            &mut action_delete,
                            &mut clear_filter,
                        );
                    },
                );

                ui.allocate_ui_with_layout(
                    egui::vec2(right_w, panel_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(right_w);
                        ui.set_max_width(right_w);
                        egui::ScrollArea::vertical()
                            .id_salt("session_inspector_scroll")
                            .show(ui, |ui| {
                                if let WatcherStatus::GameRunning { pid, started_utc } =
                                    &watcher_status
                                {
                                    callout_banner(
                                        ui,
                                        ACCENT_CYAN,
                                        ACCENT_CYAN_SUBTLE_BG,
                                        ACCENT_CYAN_SUBTLE_BORDER,
                                        "LIVE GAME",
                                        &format!(
                                            "Starfield.exe (PID {pid}) started at {} UTC. Snapshot triggers on exit.",
                                            started_utc.format("%H:%M:%S")
                                        ),
                                    );
                                    ui.add_space(7.0);
                                }

                                if let Some(rec) = selected_rec {
                                    let badge = if rec.archived { "ARCHIVE .ZIP" } else { "ACTIVE" };
                                    let tm = self.session_telemetry.get(&rec.session_id);

                                    section_card(
                                        ui,
                                        "SESSION INSPECTOR",
                                        None,
                                        Some(badge),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&rec.session_id)
                                                        .monospace()
                                                        .size(12.5)
                                                        .strong()
                                                        .color(TEXT_PRIMARY),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(format!(
                                                "{}\n{}",
                                                rec.session_id,
                                                rec.path.display()
                                            ));
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "Captured {} UTC",
                                                    rec.timestamp_utc.format("%Y-%m-%d %H:%M:%S")
                                                ))
                                                .monospace()
                                                .size(11.5)
                                                .color(TEXT_MUTED),
                                            );

                                            ui.add_space(6.0);
                                            egui::Grid::new("session_inspector_grid")
                                                .num_columns(2)
                                                .spacing([12.0, 5.0])
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        egui::RichText::new("Disk Size:")
                                                            .color(TEXT_MUTED),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(format_size_mb(
                                                            rec.bytes,
                                                        ))
                                                        .monospace()
                                                        .color(TEXT_PRIMARY),
                                                    )
                                                    .on_hover_text(format!("{} bytes", rec.bytes));
                                                    ui.end_row();

                                                    ui.label(
                                                        egui::RichText::new("Env Hash:")
                                                            .color(TEXT_MUTED),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(
                                                            rec.env_fingerprint
                                                                .as_deref()
                                                                .unwrap_or("—"),
                                                        )
                                                        .monospace()
                                                        .color(TEXT_SECONDARY),
                                                    )
                                                    .on_hover_text(
                                                        "SHA-256 prefix fingerprinting load order, SFSE DLLs, INIs, and tracked loose files",
                                                    );
                                                    ui.end_row();

                                                    ui.label(
                                                        egui::RichText::new("Crash Logs:")
                                                            .color(TEXT_MUTED),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(
                                                            rec.crash_count.to_string(),
                                                        )
                                                        .monospace()
                                                        .color(if rec.crash_count > 0 {
                                                            ACCENT_RED
                                                        } else {
                                                            TEXT_SECONDARY
                                                        }),
                                                    );
                                                    ui.end_row();

                                                    ui.label(
                                                        egui::RichText::new("Papyrus Errors:")
                                                            .color(TEXT_MUTED),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(
                                                            rec.papyrus_errors.to_string(),
                                                        )
                                                        .monospace()
                                                        .color(if rec.papyrus_errors > 0 {
                                                            ACCENT_AMBER
                                                        } else {
                                                            TEXT_SECONDARY
                                                        }),
                                                    );
                                                    ui.end_row();

                                                    ui.label(
                                                        egui::RichText::new("Full Papyrus.0.log:")
                                                            .color(TEXT_MUTED),
                                                    );
                                                    let (pap_txt, pap_col) = match tm {
                                                        Some(t) if t.papyrus_full_log => {
                                                            let sz = if t.papyrus_full_bytes > 0 {
                                                                format!(
                                                                    "Captured ({})",
                                                                    format_size_mb(
                                                                        t.papyrus_full_bytes
                                                                    )
                                                                )
                                                            } else {
                                                                "Captured".to_string()
                                                            };
                                                            (sz, ACCENT_GREEN)
                                                        }
                                                        _ if rec.archived => {
                                                            ("Inside .zip archive".to_string(), TEXT_MUTED)
                                                        }
                                                        _ => ("Digest only".to_string(), TEXT_MUTED),
                                                    };
                                                    ui.label(
                                                        egui::RichText::new(pap_txt)
                                                            .monospace()
                                                            .color(pap_col),
                                                    );
                                                    ui.end_row();

                                                    ui.label(
                                                        egui::RichText::new("Telemetry (.jsonl):")
                                                            .color(TEXT_MUTED),
                                                    );
                                                    let jcount =
                                                        tm.map_or(0, |t| t.jsonl_files.len());
                                                    let (j_txt, j_col) = if jcount > 0 {
                                                        (
                                                            format!("{jcount} intact file(s)"),
                                                            ACCENT_TEAL,
                                                        )
                                                    } else if rec.archived {
                                                        ("Inside .zip archive".to_string(), TEXT_MUTED)
                                                    } else {
                                                        ("None in session".to_string(), TEXT_MUTED)
                                                    };
                                                    ui.label(
                                                        egui::RichText::new(j_txt)
                                                            .monospace()
                                                            .color(j_col),
                                                    );
                                                    ui.end_row();
                                                });

                                            if let Some(t) = tm {
                                                if !t.jsonl_files.is_empty() {
                                                    ui.add_space(7.0);
                                                    ui.label(
                                                        egui::RichText::new(
                                                            "Captured .jsonl Telemetry",
                                                        )
                                                        .size(11.5)
                                                        .strong()
                                                        .color(TEXT_SECONDARY),
                                                    );
                                                    ui.add_space(2.0);
                                                    recessed_list_frame(ui, |ui| {
                                                        for (idx, rel) in
                                                            t.jsonl_files.iter().take(6).enumerate()
                                                        {
                                                            if idx > 0 {
                                                                ui.separator();
                                                            }
                                                            ui.add(
                                                                egui::Label::new(
                                                                    egui::RichText::new(rel)
                                                                        .monospace()
                                                                        .size(11.5)
                                                                        .color(ACCENT_TEAL),
                                                                )
                                                                .truncate(),
                                                            )
                                                            .on_hover_text(rel);
                                                        }
                                                        if t.jsonl_files.len() > 6 {
                                                            ui.label(
                                                                egui::RichText::new(format!(
                                                                    "+{} more .jsonl file(s)",
                                                                    t.jsonl_files.len() - 6
                                                                ))
                                                                .size(11.0)
                                                                .color(TEXT_MUTED),
                                                            );
                                                        }
                                                    });
                                                }

                                                if !t.truncation_notes.is_empty() {
                                                    ui.add_space(7.0);
                                                    callout_banner(
                                                        ui,
                                                        ACCENT_AMBER,
                                                        ACCENT_AMBER_BG,
                                                        ACCENT_AMBER_BORDER,
                                                        "CAPPED",
                                                        &t.truncation_notes.join(" · "),
                                                    );
                                                }
                                            }

                                            ui.add_space(10.0);
                                            ui.separator();
                                            ui.add_space(6.0);
                                            ui.horizontal_wrapped(|ui| {
                                                if !rec.archived
                                                    && secondary_accent_button(ui, "Export .zip")
                                                        .on_hover_text(
                                                            "Open privacy-checked export picker for this session",
                                                        )
                                                        .clicked()
                                                {
                                                    action_zip = Some(rec.session_id.clone());
                                                }
                                                let open_label = if rec.archived {
                                                    "Open Archive"
                                                } else {
                                                    "Open Folder"
                                                };
                                                if ui
                                                    .button(open_label)
                                                    .on_hover_text(format!(
                                                        "Open {} (Enter)",
                                                        rec.path.display()
                                                    ))
                                                    .clicked()
                                                {
                                                    let target = if rec.archived {
                                                        rec.path.parent().unwrap_or(&out)
                                                    } else {
                                                        &rec.path
                                                    };
                                                    let _ = open::that(target);
                                                }
                                                let pin_label =
                                                    if rec.pinned { "Unpin" } else { "Pin" };
                                                if ui
                                                    .button(pin_label)
                                                    .on_hover_text(if rec.pinned {
                                                        "Allow retention rules to archive or delete this session"
                                                    } else {
                                                        "Protect this session from automatic retention"
                                                    })
                                                    .clicked()
                                                {
                                                    action_pin = Some((
                                                        rec.session_id.clone(),
                                                        !rec.pinned,
                                                    ));
                                                }
                                            });
                                        },
                                    );
                                }
                            });
                    },
                );
            });
        } else {
            render_session_list(
                ui,
                &self.sessions,
                &self.session_telemetry,
                &visible_indices,
                self.selected_session_id.as_deref(),
                false,
                &self.session_filter,
                &out,
                &mut action_select,
                &mut action_pin,
                &mut action_zip,
                &mut action_attach,
                &mut action_delete,
                &mut clear_filter,
            );
        }

        if clear_filter {
            self.session_filter.clear();
        }
        if let Some(sid) = action_select {
            self.selected_session_id = Some(sid);
        }
        if let Some((sid, pin)) = action_pin {
            let mut state = CollectorState::load(&out);
            if pin {
                state.pinned_sessions.insert(sid);
            } else {
                state.pinned_sessions.remove(&sid);
            }
            let _ = state.save(&out);
            self.refresh_sessions();
        }
        if let Some(sid) = action_zip {
            self.bundle_session(&sid);
        }
        if let Some(sdir) = action_attach {
            if let Some(file) = rfd::FileDialog::new()
                .add_filter(
                    "Media",
                    &["png", "jpg", "jpeg", "webp", "mp4", "mkv", "webm", "mov"],
                )
                .pick_file()
            {
                match attach_media_file(&sdir, &file) {
                    Ok(p) => self.set_toast(format!("Attached media: {}", p.display())),
                    Err(e) => self.set_toast(format!("Attach failed: {}", e)),
                }
                self.refresh_sessions();
            }
        }
        if let Some(confirm) = action_delete {
            self.delete_confirm = Some(confirm);
        }
    }

    fn ui_setup_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut changed = false;
        let mut check_updates_now = false;
        let mut open_update_modal_now = false;
        let mut startup_toast: Option<String> = None;
        let now_inst = Instant::now();
        let (mut cfg, update_status_snap, cooldown_rem) = {
            let st = self.shared.lock().unwrap();
            (
                st.config.clone(),
                st.update_status.clone(),
                remaining_manual_cooldown_secs(st.last_manual_update_check, now_inst),
            )
        };
        let platform_badge = format!(
            "{} · {}",
            self.discovered.os_name, self.discovered.platform_tag
        );
        let wide_mode = ui.available_width() >= WIDE_BREAKPOINT;
        let discovered = &self.discovered;
        let new_watched_proc = &mut self.new_watched_proc;

        let render_log_capture = |ui: &mut egui::Ui, cfg: &mut AppConfig, changed: &mut bool| {
            section_card(
                ui,
                "LOG CAPTURE",
                None,
                Some("50 MB Papyrus · 16 MB .jsonl"),
                |ui| {
                    *changed |= ui
                        .checkbox(
                            &mut cfg.capture_full_papyrus_log,
                            "Capture full Papyrus.0.log (alongside digest)",
                        )
                        .on_hover_text(
                            "Copies the complete raw Papyrus.0.log into logs/Papyrus.0.log alongside papyrus_digest.md whenever Papyrus logging is enabled and fresh (line-aligned 50 MB safety cap, secrets redacted, included in .zip exports). Structured *.jsonl telemetry (e.g. RuntimeInspector_*.jsonl) is also captured intact up to 16 MB.",
                        )
                        .changed();
                },
            );
        };

        let render_startup = |ui: &mut egui::Ui,
                              cfg: &mut AppConfig,
                              changed: &mut bool,
                              toast: &mut Option<String>| {
            section_card(ui, "STARTUP & NOTIFICATIONS", None, None, |ui| {
                *changed |= ui
                    .checkbox(
                        &mut cfg.watcher.show_collect_popup,
                        "Show progress & completion popup on manual 'Collect Now'",
                    )
                    .on_hover_text(
                        "Display a progress spinner and verified summary modal whenever you trigger a manual snapshot.",
                    )
                    .changed();

                if ui
                    .checkbox(
                        &mut cfg.watcher.start_on_login,
                        "Start automatically on OS login (minimized to tray)",
                    )
                    .on_hover_text(
                        "Register Starfield Session Snapshot to launch quietly in your system tray when you sign in.",
                    )
                    .changed()
                {
                    match set_autostart(cfg.watcher.start_on_login) {
                        Ok(msg) => *toast = Some(msg),
                        Err(e) => *toast = Some(e),
                    }
                    *changed = true;
                }
            });
        };

        let render_updates = |ui: &mut egui::Ui,
                              cfg: &mut AppConfig,
                              changed: &mut bool,
                              update_status: &UpdateUiStatus,
                              cooldown_secs: u64,
                              want_check: &mut bool,
                              want_open_modal: &mut bool| {
            section_card(
                ui,
                "UPDATES",
                Some("Checks GitHub Releases once every 24 hours with ETag caching. No telemetry or tracking."),
                Some(&format!("v{}", env!("CARGO_PKG_VERSION"))),
                |ui| {
                    *changed |= ui
                        .checkbox(
                            &mut cfg.updates.check_on_startup,
                            "Check for updates automatically on startup (once every 24 hours)",
                        )
                        .on_hover_text(
                            "Performs a single read-only request to GitHub Releases after launch when at least 24 hours have passed since the last check.",
                        )
                        .changed();

                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let is_checking = matches!(update_status, UpdateUiStatus::Checking);
                        let btn_tip = if cooldown_secs > 0 {
                            format!(
                                "Checked recently — manual re-check available in {}s",
                                cooldown_secs
                            )
                        } else {
                            "Check GitHub Releases immediately for a newer version".to_string()
                        };
                        if ui
                            .add_enabled(!is_checking, egui::Button::new("Check for Updates Now"))
                            .on_hover_text(btn_tip)
                            .on_disabled_hover_text("Update check already in progress.")
                            .clicked()
                        {
                            *want_check = true;
                        }

                        let now_local = Local::now();
                        match update_status {
                            UpdateUiStatus::Idle => {
                                ui.label(
                                    egui::RichText::new("Not checked yet")
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                )
                                .on_hover_text(
                                    "Click 'Check for Updates Now' to verify against GitHub Releases.",
                                );
                            }
                            UpdateUiStatus::Checking => {
                                ui.label(
                                    egui::RichText::new("Checking GitHub Releases…")
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                            }
                            UpdateUiStatus::UpToDate {
                                latest_version,
                                checked_utc,
                                from_cache,
                            } => {
                                let cur = env!("CARGO_PKG_VERSION");
                                let base = match latest_version.as_deref() {
                                    Some(lv) if lv != cur => {
                                        format!("Up to date (v{} · GitHub latest v{})", cur, lv)
                                    }
                                    _ => format!("Up to date (v{})", cur),
                                };
                                let label_text = match checked_utc {
                                    Some(ts) => format!(
                                        "{} · Verified {}",
                                        base,
                                        format_verified_timestamp_short(*ts, now_local)
                                    ),
                                    None => base,
                                };
                                let tip = format_verified_timestamp_tooltip(
                                    *checked_utc,
                                    latest_version.as_deref(),
                                    *from_cache,
                                );
                                ui.label(
                                    egui::RichText::new(label_text)
                                        .size(11.5)
                                        .color(ACCENT_GREEN),
                                )
                                .on_hover_text(tip);
                            }
                            UpdateUiStatus::Available {
                                release: rel,
                                checked_utc,
                                from_cache,
                            } => {
                                let tip = format_verified_timestamp_tooltip(
                                    *checked_utc,
                                    Some(rel.version.as_str()),
                                    *from_cache,
                                );
                                if ui
                                    .button(
                                        egui::RichText::new(format!(
                                            "v{} available — View Notes",
                                            rel.version
                                        ))
                                        .size(11.5)
                                        .color(ACCENT_CYAN),
                                    )
                                    .on_hover_text(format!(
                                        "Open release notes and download link\n\n{}",
                                        tip
                                    ))
                                    .clicked()
                                {
                                    *want_open_modal = true;
                                }
                                if let Some(ts) = checked_utc {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Verified {}",
                                            format_verified_timestamp_short(*ts, now_local)
                                        ))
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                    )
                                    .on_hover_text(tip);
                                }
                            }
                            UpdateUiStatus::Error {
                                message,
                                checked_utc,
                            } => {
                                let err_text = match checked_utc {
                                    Some(ts) => format!(
                                        "Check failed ({}): {}",
                                        format_verified_timestamp_short(*ts, now_local),
                                        message
                                    ),
                                    None => format!("Check failed: {}", message),
                                };
                                ui.label(
                                    egui::RichText::new(err_text)
                                        .size(11.5)
                                        .color(ACCENT_AMBER),
                                )
                                .on_hover_text(message);
                            }
                        }
                    });

                    if let Some(skipped) = cfg.updates.skipped_version.clone() {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("Skipped version: v{}", skipped))
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                            if ui
                                .small_button("Reset")
                                .on_hover_text("Show update badge again for this version")
                                .clicked()
                            {
                                cfg.updates.skipped_version = None;
                                *changed = true;
                            }
                        });
                    }
                },
            );
        };

        let render_companions =
            |ui: &mut egui::Ui,
             cfg: &mut AppConfig,
             new_proc: &mut String,
             changed: &mut bool| {
                section_card(
                    ui,
                    "COMPANION PROCESSES",
                    Some("External tools (overlays, audio bridges, mod helpers) recorded as running / not running in each snapshot."),
                    None,
                    |ui| {
                        let mut remove_idx = None;
                        if !cfg.watcher.watched_processes.is_empty() {
                            recessed_list_frame(ui, |ui| {
                                for (i, p) in cfg.watcher.watched_processes.iter().enumerate() {
                                    if i > 0 {
                                        ui.separator();
                                    }
                                    hrow_rtl(ui, 24.0, |ui| {
                                        if subtle_danger_button(ui, "Remove")
                                            .on_hover_text(format!("Stop tracking {}", p))
                                            .clicked()
                                        {
                                            remove_idx = Some(i);
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(p)
                                                        .monospace()
                                                        .color(TEXT_PRIMARY),
                                                );
                                            },
                                        );
                                    });
                                }
                            });
                            ui.add_space(5.0);
                        }
                        if let Some(i) = remove_idx {
                            cfg.watcher.watched_processes.remove(i);
                            *changed = true;
                        }

                        ui.horizontal(|ui| {
                            let browse_w = 78.0_f32;
                            let add_w = 96.0_f32;
                            let gap = ui.spacing().item_spacing.x;
                            let input_w =
                                (ui.available_width() - browse_w - add_w - gap * 2.0).max(120.0);

                            let proc_edit = ui
                                .add(
                                    egui::TextEdit::singleline(new_proc)
                                        .hint_text("Process name or Browse .exe (e.g., CompanionApp.exe)")
                                        .desired_width(input_w),
                                )
                                .on_hover_text(
                                    "Type an executable name or paste a full path (auto-normalized to filename), then press Enter or click Add Process.",
                                );
                            let submit_enter = proc_edit.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));

                            if ui
                                .add_sized([browse_w, 24.0], egui::Button::new("Browse…"))
                                .on_hover_text(
                                    "Pick an executable via File Explorer and add its process name automatically",
                                )
                                .clicked()
                            {
                                let picked = if cfg!(windows) {
                                    rfd::FileDialog::new()
                                        .add_filter("Executables", &["exe"])
                                        .pick_file()
                                } else {
                                    rfd::FileDialog::new().pick_file()
                                };
                                if let Some(path) = picked {
                                    let norm = normalize_process_target(&path.to_string_lossy());
                                    if !norm.is_empty()
                                        && !cfg
                                            .watcher
                                            .watched_processes
                                            .iter()
                                            .any(|x| x.eq_ignore_ascii_case(&norm))
                                    {
                                        cfg.watcher.watched_processes.push(norm);
                                        *changed = true;
                                    }
                                }
                            }

                            let can_add = !new_proc.trim().is_empty();
                            let add_clicked = ui
                                .add_enabled(
                                    can_add,
                                    egui::Button::new("Add Process")
                                        .min_size(egui::vec2(add_w, 24.0)),
                                )
                                .on_hover_text("Add this executable to the companion process checklist")
                                .on_disabled_hover_text("Enter a process name or use Browse… first.")
                                .clicked();

                            if (add_clicked || submit_enter) && can_add {
                                let norm = normalize_process_target(new_proc);
                                if !norm.is_empty()
                                    && !cfg
                                        .watcher
                                        .watched_processes
                                        .iter()
                                        .any(|x| x.eq_ignore_ascii_case(&norm))
                                {
                                    cfg.watcher.watched_processes.push(norm);
                                    new_proc.clear();
                                    *changed = true;
                                }
                            }
                        });
                    },
                );
            };

        egui::ScrollArea::vertical().show(ui, |ui| {
            section_card(
                ui,
                "PATHS & MOD MANAGER",
                Some("Leave path fields blank to use auto-detected locations shown in placeholders."),
                Some(&platform_badge),
                |ui| {
                    let card_inner_w = ui.available_width();
                    let label_col_w = 148.0_f32;
                    let grid_col_gap = 12.0_f32;
                    let browse_w = 78.0_f32;
                    let clear_w = 26.0_f32;
                    let row_gap = ui.spacing().item_spacing.x;
                    let path_input_w = (card_inner_w
                        - label_col_w
                        - grid_col_gap
                        - browse_w
                        - clear_w
                        - row_gap * 2.0
                        - 16.0)
                        .max(160.0);

                    egui::Grid::new("setup_paths_grid")
                        .num_columns(2)
                        .min_col_width(label_col_w)
                        .spacing([grid_col_gap, 3.0])
                        .show(ui, |ui| {
                            ui.label("Mod Manager:").on_hover_text(
                                "Choose how Starfield mods are managed, or leave on Auto-Detect to check MO2, Vortex, and Direct installs.",
                            );
                            egui::ComboBox::from_id_salt("mm_combo")
                                .width(240.0)
                                .selected_text(cfg.mod_manager.kind.label())
                                .show_ui(ui, |ui| {
                                    for kind in [
                                        ModManagerKind::Auto,
                                        ModManagerKind::Direct,
                                        ModManagerKind::Vortex,
                                        ModManagerKind::Mo2,
                                    ] {
                                        if ui
                                            .selectable_value(
                                                &mut cfg.mod_manager.kind,
                                                kind,
                                                kind.label(),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    }
                                })
                                .response
                                .on_hover_text(
                                    "Select Auto-Detect, MO2, Vortex, or Direct / Creations install layout.",
                                );
                            ui.end_row();

                            let path_row = |ui: &mut egui::Ui,
                                            label: &str,
                                            tip: &str,
                                            slot: &mut Option<PathBuf>,
                                            fallback: Option<&PathBuf>,
                                            pick_file: bool|
                             -> bool {
                                let mut row_changed = false;
                                ui.label(label).on_hover_text(tip);
                                ui.horizontal(|ui| {
                                    let mut text = slot
                                        .as_ref()
                                        .map(|p| p.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    let hint = fallback
                                        .map(|p| format!("Auto: {}", p.display()))
                                        .unwrap_or_else(|| "(auto-detect)".to_string());
                                    let full_tip = slot
                                        .as_ref()
                                        .map(|p| format!("Custom path:\n{}", p.display()))
                                        .or_else(|| {
                                            fallback.map(|p| format!("Auto-detected:\n{}", p.display()))
                                        })
                                        .unwrap_or_else(|| tip.to_string());

                                    let edit = ui
                                        .add(
                                            egui::TextEdit::singleline(&mut text)
                                                .hint_text(hint)
                                                .desired_width(path_input_w),
                                        )
                                        .on_hover_text(full_tip);
                                    if edit.changed() {
                                        *slot = if text.trim().is_empty() {
                                            None
                                        } else {
                                            Some(PathBuf::from(text.trim()))
                                        };
                                        row_changed = true;
                                    }

                                    if ui
                                        .add_sized([browse_w, 24.0], egui::Button::new("Browse…"))
                                        .on_hover_text(if pick_file {
                                            format!(
                                                "Browse for {} file",
                                                label.trim_end_matches(':')
                                            )
                                        } else {
                                            format!(
                                                "Browse for {} folder",
                                                label.trim_end_matches(':')
                                            )
                                        })
                                        .clicked()
                                    {
                                        let picked = if pick_file {
                                            rfd::FileDialog::new().pick_file()
                                        } else {
                                            rfd::FileDialog::new().pick_folder()
                                        };
                                        if let Some(p) = picked {
                                            *slot = Some(p);
                                            row_changed = true;
                                        }
                                    }

                                    if slot.is_some() {
                                        if ui
                                            .add_sized([clear_w, 24.0], egui::Button::new("×"))
                                            .on_hover_text(
                                                "Clear custom override and return to auto-detect",
                                            )
                                            .clicked()
                                        {
                                            *slot = None;
                                            row_changed = true;
                                        }
                                    } else {
                                        ui.allocate_space(egui::vec2(clear_w, 24.0));
                                    }
                                });
                                ui.end_row();
                                row_changed
                            };

                            changed |= path_row(
                                ui,
                                "Game Root:",
                                "Folder containing Starfield.exe and the Data directory.",
                                &mut cfg.paths.game_root,
                                discovered.game_root.as_ref(),
                                false,
                            );
                            changed |= path_row(
                                ui,
                                "My Games / Docs:",
                                "Folder containing StarfieldCustom.ini, Logs\\Script, and SFSE logs.",
                                &mut cfg.paths.docs_root,
                                discovered.docs_root.as_ref(),
                                false,
                            );
                            changed |= path_row(
                                ui,
                                "Plugins.txt:",
                                "Active load order file used by Starfield and Creations.",
                                &mut cfg.paths.plugins_txt,
                                discovered.plugins_txt.as_ref(),
                                true,
                            );
                            let default_out = AppConfig::default_output_root();
                            changed |= path_row(
                                ui,
                                "Snapshots Output:",
                                "Destination directory where session folders, env_snapshots, archive/, and exports/ are saved.",
                                &mut cfg.paths.output_root,
                                Some(&default_out),
                                false,
                            );

                            if matches!(
                                cfg.mod_manager.kind,
                                ModManagerKind::Mo2 | ModManagerKind::Auto
                            ) {
                                changed |= path_row(
                                    ui,
                                    "MO2 Instance Dir:",
                                    "Mod Organizer 2 instance root containing ModOrganizer.ini, mods/, and profiles/.",
                                    &mut cfg.mod_manager.mo2_instance_dir,
                                    discovered.mo2_instance_dir.as_ref(),
                                    false,
                                );
                                ui.label("MO2 Profile (optional):").on_hover_text(
                                    "Leave blank to read the currently selected profile directly from ModOrganizer.ini.",
                                );
                                ui.horizontal(|ui| {
                                    let mut prof =
                                        cfg.mod_manager.mo2_profile.clone().unwrap_or_default();
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(&mut prof)
                                                .hint_text("Auto from ModOrganizer.ini")
                                                .desired_width(path_input_w),
                                        )
                                        .on_hover_text("Optional override for the MO2 profile name.")
                                        .changed()
                                    {
                                        cfg.mod_manager.mo2_profile = if prof.trim().is_empty() {
                                            None
                                        } else {
                                            Some(prof.trim().to_string())
                                        };
                                        changed = true;
                                    }
                                });
                                ui.end_row();
                            }

                            if !cfg!(windows) {
                                changed |= path_row(
                                    ui,
                                    "Proton / Wine Prefix:",
                                    "Steam Proton compatdata or Wine prefix containing Starfield's virtual C: drive.",
                                    &mut cfg.paths.wine_prefix,
                                    discovered.wine_prefix.as_ref(),
                                    false,
                                );
                            }
                        });
                },
            );

            ui.add_space(7.0);

            if wide_mode {
                let mut state = (
                    &mut cfg,
                    &mut changed,
                    new_watched_proc,
                    &mut startup_toast,
                    &mut check_updates_now,
                    &mut open_update_modal_now,
                );
                two_col_layout(
                    ui,
                    0.50,
                    10.0,
                    &mut state,
                    |ui, (cfg, changed, _, toast, want_check, want_open)| {
                        render_log_capture(ui, cfg, changed);
                        ui.add_space(7.0);
                        render_startup(ui, cfg, changed, toast);
                        ui.add_space(7.0);
                        render_updates(
                            ui,
                            cfg,
                            changed,
                            &update_status_snap,
                            cooldown_rem,
                            want_check,
                            want_open,
                        );
                    },
                    |ui, (cfg, changed, new_proc, _, _, _)| {
                        render_companions(ui, cfg, new_proc, changed);
                    },
                );
            } else {
                render_log_capture(ui, &mut cfg, &mut changed);
                ui.add_space(7.0);
                render_companions(ui, &mut cfg, new_watched_proc, &mut changed);
                ui.add_space(7.0);
                render_startup(ui, &mut cfg, &mut changed, &mut startup_toast);
                ui.add_space(7.0);
                render_updates(
                    ui,
                    &mut cfg,
                    &mut changed,
                    &update_status_snap,
                    cooldown_rem,
                    &mut check_updates_now,
                    &mut open_update_modal_now,
                );
            }
        });

        if changed {
            cfg.first_run_completed = true;
            self.shared.lock().unwrap().config = cfg;
            self.save_config();
        }
        if let Some(msg) = startup_toast {
            self.set_toast(msg);
        }
        if open_update_modal_now {
            self.show_update_modal = true;
        }
        if check_updates_now {
            self.trigger_manual_update_check(&ctx);
        }
    }

    fn ui_media_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut cfg = self.shared.lock().unwrap().config.clone();
        let wide_mode = ui.available_width() >= WIDE_BREAKPOINT;

        let render_session_media = |ui: &mut egui::Ui, cfg: &mut AppConfig, changed: &mut bool| {
            section_card(
                ui,
                "SESSION MEDIA CAPTURE",
                Some("Automatically associate screenshots and clips recorded during your Starfield play window."),
                None,
                |ui| {
                    *changed |= ui
                        .checkbox(
                            &mut cfg.media.enabled,
                            "Associate screenshots & clips captured during each session",
                        )
                        .on_hover_text(
                            "Match screenshots and video clips created during your play window to each session snapshot.",
                        )
                        .changed();

                    ui.add_space(4.0);
                    ui.add_enabled_ui(cfg.media.enabled, |ui| {
                        ui.indent("media_capture_opts", |ui| {
                            *changed |= ui
                                .checkbox(
                                    &mut cfg.media.auto_detect_dirs,
                                    "Auto-detect Steam, ShareX, Xbox Game Bar, NVIDIA ShadowPlay, and AMD ReLive folders",
                                )
                                .on_hover_text(
                                    "Automatically scan standard capture folders for media saved while Starfield was running.",
                                )
                                .on_disabled_hover_text(
                                    "Enable 'Associate screenshots & clips' above first.",
                                )
                                .changed();
                            *changed |= ui
                                .checkbox(
                                    &mut cfg.media.scan_subfolders,
                                    "Scan nested subfolders (supports ShareX YYYY-MM, OBS date folders, etc.)",
                                )
                                .on_hover_text(
                                    "Recursively inspect date-organized subfolders inside capture directories.",
                                )
                                .on_disabled_hover_text(
                                    "Enable 'Associate screenshots & clips' above first.",
                                )
                                .changed();
                            *changed |= ui
                                .checkbox(
                                    &mut cfg.media.filter_shared_folders_by_game_name,
                                    "Only auto-collect files containing 'Starfield' in shared capture folders (Recommended)",
                                )
                                .on_hover_text(
                                    "Prevents unrelated desktop screenshots (browser, Discord, etc.) in shared folders like ShareX or Pictures\\Screenshots from being swept into a session.",
                                )
                                .on_disabled_hover_text(
                                    "Enable 'Associate screenshots & clips' above first.",
                                )
                                .changed();
                            *changed |= ui
                                .checkbox(
                                    &mut cfg.media.copy_screenshots,
                                    "Copy session screenshots into snapshot folder",
                                )
                                .on_hover_text(
                                    "Copies matched screenshots into the session's media/ folder so they stay preserved even if you clean up your capture directory.",
                                )
                                .on_disabled_hover_text(
                                    "Enable 'Associate screenshots & clips' above first.",
                                )
                                .changed();

                            ui.add_space(3.0);
                            egui::Grid::new("media_numeric_grid")
                                .num_columns(3)
                                .spacing([12.0, 4.0])
                                .show(ui, |ui| {
                                    ui.label("Copy videos smaller than:").on_hover_text(
                                        "Videos under this size are copied into the snapshot; larger videos are linked by file path metadata only.",
                                    );
                                    *changed |= drag_value_fixed(
                                        ui,
                                        &mut cfg.media.copy_videos_under_mb,
                                        0..=500,
                                        " MB",
                                        "Drag or type a limit between 0 and 500 MB (0 = metadata link only).",
                                    );
                                    ui.label(
                                        egui::RichText::new("larger videos are linked by metadata")
                                            .size(12.0)
                                            .color(TEXT_MUTED),
                                    );
                                    ui.end_row();

                                    ui.label("Post-exit grace window:").on_hover_text(
                                        "Includes clips saved shortly after Starfield exits (useful for ShadowPlay / Game Bar instant-replay dumps).",
                                    );
                                    *changed |= drag_value_fixed(
                                        ui,
                                        &mut cfg.media.post_exit_grace_seconds,
                                        0..=300,
                                        " s",
                                        "Seconds after Starfield closes to still match newly written media (0–300s).",
                                    );
                                    ui.label(
                                        egui::RichText::new("catches instant-replay saves after exit")
                                            .size(12.0)
                                            .color(TEXT_MUTED),
                                    );
                                    ui.end_row();
                                });
                        });
                    });
                },
            );
        };

        let render_ffmpeg = |ui: &mut egui::Ui, cfg: &mut AppConfig, changed: &mut bool| {
            section_card(
                ui,
                "FFMPEG CLIP SLICER (OPTIONAL)",
                Some("Zero install required; only used when enabled and ffmpeg is available on PATH."),
                None,
                |ui| {
                    *changed |= ui
                        .checkbox(
                            &mut cfg.media.ffmpeg_slice_enabled,
                            "Slice large videos into compact 720p clips when ffmpeg is installed",
                        )
                        .on_hover_text(
                            "If ffmpeg is available on PATH, trims and compresses the end of large recordings into Discord-friendly 720p clips.",
                        )
                        .changed();
                    if cfg.media.ffmpeg_slice_enabled {
                        ui.add_space(4.0);
                        ui.indent("ffmpeg_indent", |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Target clip size:").on_hover_text(
                                    "Approximate target file size for generated 720p troubleshooting clips (e.g., 8 MB for free Discord uploads).",
                                );
                                *changed |= drag_value_fixed(
                                    ui,
                                    &mut cfg.media.ffmpeg_target_mb,
                                    4..=50,
                                    " MB",
                                    "Target clip size in megabytes (4–50 MB).",
                                );
                                ui.label(
                                    egui::RichText::new("(e.g. 8 MB for Discord)")
                                        .size(12.0)
                                        .color(TEXT_MUTED),
                                );
                            });
                        });
                    }
                },
            );
        };

        let render_watch_folders = |ui: &mut egui::Ui, cfg: &mut AppConfig, changed: &mut bool| {
            section_card(
                ui,
                "CUSTOM WATCH FOLDERS",
                Some("Additional capture directories (OBS, ShareX, custom Capture roots) scanned for session media."),
                None,
                |ui| {
                    let max_chars = ((ui.available_width() - 120.0) / 7.5).clamp(38.0, 84.0) as usize;
                    let mut remove_idx = None;
                    if !cfg.media.watch_dirs.is_empty() {
                        recessed_list_frame(ui, |ui| {
                            for (i, dir) in cfg.media.watch_dirs.iter().enumerate() {
                                if i > 0 {
                                    ui.separator();
                                }
                                let path_str = dir.display().to_string();
                                hrow_rtl(ui, 24.0, |ui| {
                                    if subtle_danger_button(ui, "Remove")
                                        .on_hover_text(format!("Stop watching {}", path_str))
                                        .clicked()
                                    {
                                        remove_idx = Some(i);
                                    }
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(middle_truncate(
                                                        &path_str, max_chars,
                                                    ))
                                                    .monospace()
                                                    .color(TEXT_SECONDARY),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(&path_str);
                                        },
                                    );
                                });
                            }
                        });
                        ui.add_space(5.0);
                    }
                    if let Some(i) = remove_idx {
                        cfg.media.watch_dirs.remove(i);
                        *changed = true;
                    }
                    if ui
                        .button("Add Capture Folder…")
                        .on_hover_text(
                            "Pick an extra folder to scan for Starfield screenshots and clips",
                        )
                        .clicked()
                    {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            if !cfg.media.watch_dirs.contains(&folder) {
                                cfg.media.watch_dirs.push(folder);
                                *changed = true;
                            }
                        }
                    }
                },
            );
        };

        egui::ScrollArea::vertical().show(ui, |ui| {
            if wide_mode {
                let mut state = (&mut cfg, &mut changed);
                two_col_layout(
                    ui,
                    0.52,
                    10.0,
                    &mut state,
                    |ui, (cfg, changed)| {
                        render_session_media(ui, cfg, changed);
                    },
                    |ui, (cfg, changed)| {
                        render_ffmpeg(ui, cfg, changed);
                        ui.add_space(7.0);
                        render_watch_folders(ui, cfg, changed);
                    },
                );
            } else {
                render_session_media(ui, &mut cfg, &mut changed);
                ui.add_space(7.0);
                render_ffmpeg(ui, &mut cfg, &mut changed);
                ui.add_space(7.0);
                render_watch_folders(ui, &mut cfg, &mut changed);
            }
        });

        if changed {
            self.shared.lock().unwrap().config = cfg;
            self.save_config();
        }
    }

    fn ui_retention_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut do_cleanup = false;
        let mut cfg = self.shared.lock().unwrap().config.clone();
        let wide_mode = ui.available_width() >= WIDE_BREAKPOINT;
        let new_redact_term = &mut self.new_redact_term;

        let render_retention =
            |ui: &mut egui::Ui, cfg: &mut AppConfig, changed: &mut bool, cleanup: &mut bool| {
                section_card(ui, "ARCHIVING & RETENTION LIMITS", None, None, |ui| {
                    egui::Grid::new("retention_grid")
                        .num_columns(3)
                        .spacing([12.0, 3.0])
                        .show(ui, |ui| {
                            ui.label("Keep latest active (uncompressed) sessions:").on_hover_text(
                                "Unpinned active sessions beyond this count are archived to archive/*.zip (or deleted if archiving is off).",
                            );
                            *changed |= drag_value_fixed(
                                ui,
                                &mut cfg.retention.max_active_sessions,
                                1..=200,
                                "",
                                "Maximum uncompressed active sessions to keep (1–200).",
                            );
                            ui.label(egui::RichText::new("sessions (1–200)").size(11.5).color(TEXT_MUTED));
                            ui.end_row();

                            ui.label("Archive active sessions older than:").on_hover_text(
                                "Compress unpinned active sessions older than this many days into archive/*.zip. Set to 0 to disable age-based archiving.",
                            );
                            *changed |= drag_value_fixed(
                                ui,
                                &mut cfg.retention.archive_after_days,
                                0..=365,
                                " d",
                                "0 disables age-based archiving.",
                            );
                            ui.label(egui::RichText::new("0 = off").size(11.5).color(TEXT_MUTED));
                            ui.end_row();

                            ui.label("Max total sessions kept (active + archived):").on_hover_text(
                                "Deletes the oldest unpinned sessions once active + archived count exceeds this cap. 0 = unlimited.",
                            );
                            *changed |= drag_value_fixed(
                                ui,
                                &mut cfg.retention.max_total_sessions,
                                0..=1000,
                                "",
                                "0 = unlimited total sessions.",
                            );
                            ui.label(egui::RichText::new("0 = unlimited").size(11.5).color(TEXT_MUTED));
                            ui.end_row();

                            ui.label("Auto-delete unpinned sessions older than:").on_hover_text(
                                "Permanently removes unpinned sessions older than this many days. Pinned sessions are never auto-deleted.",
                            );
                            *changed |= drag_value_fixed(
                                ui,
                                &mut cfg.retention.delete_after_days,
                                0..=3650,
                                " d",
                                "0 = never auto-delete by age.",
                            );
                            ui.label(egui::RichText::new("0 = never").size(11.5).color(TEXT_MUTED));
                            ui.end_row();

                            ui.label("Max total disk usage:").on_hover_text(
                                "Automatically removes the oldest unpinned sessions if total snapshot storage exceeds this cap. 0 = unlimited.",
                            );
                            *changed |= drag_value_fixed(
                                ui,
                                &mut cfg.retention.max_disk_mb,
                                0..=50000,
                                " MB",
                                "0 = no disk usage cap.",
                            );
                            ui.label(egui::RichText::new("0 = unlimited").size(11.5).color(TEXT_MUTED));
                            ui.end_row();
                        });

                    ui.add_space(2.0);
                    *changed |= ui
                        .checkbox(
                            &mut cfg.retention.auto_archive_overflow,
                            "Auto-archive older sessions to archive/*.zip instead of deleting immediately",
                        )
                        .on_hover_text(
                            "When active sessions exceed your keep limit, compress them to archive/*.zip rather than deleting them outright.",
                        )
                        .changed();

                    *changed |= ui
                        .checkbox(
                            &mut cfg.retention.gc_orphan_env_snapshots,
                            "Garbage-collect orphaned env_snapshots automatically",
                        )
                        .on_hover_text(
                            "Removes deduplicated environment snapshot files that are no longer referenced by any remaining session.",
                        )
                        .changed();

                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button("Run Cleanup Now")
                            .on_hover_text(
                                "Apply the archiving, retention, and orphan cleanup rules above immediately (pinned sessions stay safe)",
                            )
                            .clicked()
                        {
                            *cleanup = true;
                        }
                        ui.label(
                            egui::RichText::new("Pinned sessions are always preserved.")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    });
                });
            };

        let render_privacy =
            |ui: &mut egui::Ui, cfg: &mut AppConfig, new_term: &mut String, changed: &mut bool| {
                section_card(ui, "PRIVACY & REDACTION", None, None, |ui| {
                    *changed |= ui
                        .checkbox(
                            &mut cfg.privacy.scrub_usernames,
                            "Scrub local OS username paths (<USER>) in local saved snapshots",
                        )
                        .on_hover_text(
                            "Replaces your OS username with <USER> inside local session folders on disk. Exported .zip bundles already scrub by default.",
                        )
                        .changed();
                    if !cfg.privacy.scrub_usernames {
                        callout_banner(
                            ui,
                            ACCENT_AMBER,
                            ACCENT_AMBER_BG,
                            ACCENT_AMBER_BORDER,
                            "NOTE",
                            "Local snapshots retain your OS username in file paths; exported .zip bundles still scrub by default.",
                        );
                    }
                    *changed |= ui
                        .checkbox(
                            &mut cfg.export.auto_zip_on_exit,
                            "Automatically create a shareable .zip in exports/ on every game exit",
                        )
                        .on_hover_text(
                            "Creates a logs-and-environment-only .zip (no unreviewed media) in exports/ automatically whenever Starfield exits.",
                        )
                        .changed();

                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Extra Custom Redaction Terms")
                            .strong()
                            .color(TEXT_PRIMARY),
                    )
                    .on_hover_text(
                        "Any literal string listed below is replaced with <REDACTED> across captured logs and exported bundles.",
                    );

                    let mut remove_term_idx = None;
                    if !cfg.privacy.extra_redact_terms.is_empty() {
                        recessed_list_frame(ui, |ui| {
                            for (i, term) in cfg.privacy.extra_redact_terms.iter().enumerate() {
                                if i > 0 {
                                    ui.separator();
                                }
                                hrow_rtl(ui, 24.0, |ui| {
                                    if subtle_danger_button(ui, "Remove")
                                        .on_hover_text("Remove this custom redaction term")
                                        .clicked()
                                    {
                                        remove_term_idx = Some(i);
                                    }
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(term)
                                                    .monospace()
                                                    .color(TEXT_PRIMARY),
                                            );
                                        },
                                    );
                                });
                            }
                        });
                        ui.add_space(5.0);
                    }
                    if let Some(i) = remove_term_idx {
                        cfg.privacy.extra_redact_terms.remove(i);
                        *changed = true;
                    }

                    ui.horizontal(|ui| {
                        let add_w = 128.0_f32;
                        let gap = ui.spacing().item_spacing.x;
                        let input_w = (ui.available_width() - add_w - gap).max(140.0);
                        let term_edit = ui
                            .add(
                                egui::TextEdit::singleline(new_term)
                                    .hint_text("Extra custom text to redact (hostname, handle, token)…")
                                    .desired_width(input_w),
                            )
                            .on_hover_text(
                                "Enter a custom name, machine hostname, or token to scrub from snapshots, then press Enter or click Add Redact Term.",
                            );
                        let submit_enter = term_edit.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let can_add = !new_term.trim().is_empty();
                        let add_clicked = ui
                            .add_enabled(
                                can_add,
                                egui::Button::new("Add Redact Term")
                                    .min_size(egui::vec2(add_w, 24.0)),
                            )
                            .on_hover_text("Add this string to your custom redaction list")
                            .on_disabled_hover_text("Type a custom term to redact first.")
                            .clicked();

                        if (add_clicked || submit_enter) && can_add {
                            let term = new_term.trim().to_string();
                            if !cfg
                                .privacy
                                .extra_redact_terms
                                .iter()
                                .any(|t| t.eq_ignore_ascii_case(&term))
                            {
                                cfg.privacy.extra_redact_terms.push(term);
                                *changed = true;
                            }
                            new_term.clear();
                        }
                    });
                });
            };

        egui::ScrollArea::vertical().show(ui, |ui| {
            if wide_mode {
                let mut state = (&mut cfg, &mut changed, &mut do_cleanup, new_redact_term);
                two_col_layout(
                    ui,
                    0.48,
                    10.0,
                    &mut state,
                    |ui, (cfg, changed, cleanup, _)| {
                        render_retention(ui, cfg, changed, cleanup);
                    },
                    |ui, (cfg, changed, _, new_term)| {
                        render_privacy(ui, cfg, new_term, changed);
                    },
                );
            } else {
                render_retention(ui, &mut cfg, &mut changed, &mut do_cleanup);
                ui.add_space(7.0);
                render_privacy(ui, &mut cfg, new_redact_term, &mut changed);
            }
        });

        if do_cleanup {
            let out = self.output_root();
            let state = CollectorState::load(&out);
            let rep = apply_retention(&out, &cfg.retention, &state.pinned_sessions);
            self.set_toast(format!(
                "Cleanup complete: {} archived, {} deleted, {} orphan snapshots removed ({:.2} MB reclaimed).",
                rep.archived_count,
                rep.deleted_count,
                rep.orphan_env_deleted,
                rep.reclaimed_bytes as f64 / (1024.0 * 1024.0)
            ));
            self.refresh_sessions();
        }
        if changed {
            self.shared.lock().unwrap().config = cfg;
            self.save_config();
        }
    }
}

impl SnapshotApp {
    pub(crate) fn run_logic_step(&mut self, ctx: &egui::Context) {
        let mut show_now = self.show_window_requested.swap(false, Ordering::AcqRel);
        if show_now && !self.window_visible {
            self.clear_transient_notices();
            self.shared.lock().unwrap().hydrate_cached_update_status();
        }

        let want_bundle = {
            let mut st = self.shared.lock().unwrap();
            let v = st.pending_bundle_latest;
            st.pending_bundle_latest = false;
            v
        };
        if want_bundle {
            show_now = true;
            self.bundle_latest();
        }

        let (want_open_update, want_manual_update) = {
            let mut st = self.shared.lock().unwrap();
            let o = st.pending_open_update_panel;
            let m = st.pending_manual_update_check;
            st.pending_open_update_panel = false;
            st.pending_manual_update_check = false;
            (o, m)
        };
        if want_open_update {
            show_now = true;
            self.show_update_modal = true;
        }
        if want_manual_update {
            show_now = true;
            self.tab = Tab::Setup;
            self.trigger_manual_update_check(ctx);
        }

        let close_requested = ctx.input(|i| i.viewport().close_requested());

        if show_now {
            self.pending_initial_hide = false;
            if self.cloaked_for_initial_hide {
                self.cloaked_for_initial_hide = false;
                set_window_cloaked_native(false);
            }
            self.window_visible = true;
            self.restore_repaints_remaining = 3;
            self.focus_pending_after_show = true;
            show_and_focus_window(ctx);
            if native_window_is_visible_and_unminimized() == Some(true) {
                focus_window_foreground_native();
                self.focus_pending_after_show = false;
            }
        } else if self.pending_initial_hide {
            // eframe 0.38.1 unconditionally calls window.set_visible(true) in post_rendering()
            // on Frame 1; immediately queue Visible(false) so --minimized launches stay hidden.
            self.pending_initial_hide = false;
            self.window_visible = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            if self.cloaked_for_initial_hide {
                ctx.request_repaint();
            }
        } else if self.cloaked_for_initial_hide {
            self.cloaked_for_initial_hide = false;
            set_window_cloaked_native(false);
        } else if !self.window_visible && !close_requested {
            let os_restored = match native_window_is_visible_and_unminimized() {
                Some(true) => true,
                Some(false) => false,
                None => ctx.input(|i| {
                    (i.viewport().focused == Some(true)
                        || i.events
                            .iter()
                            .any(|e| matches!(e, egui::Event::WindowFocused(true))))
                        && i.viewport().focused != Some(false)
                        && i.viewport().minimized != Some(true)
                }),
            };
            if os_restored {
                self.clear_transient_notices();
                self.shared.lock().unwrap().hydrate_cached_update_status();
                self.window_visible = true;
                self.restore_repaints_remaining = 3;
                ctx.request_repaint();
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }

        self.handle_tray_events(ctx);

        // Hide to tray instead of exiting when user clicks window X
        if close_requested && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.window_visible = false;
            self.pending_initial_hide = false;
            self.restore_repaints_remaining = 0;
            self.focus_pending_after_show = false;
            self.clear_transient_notices();
            let mut st = self.shared.lock().unwrap();
            if matches!(st.collect_popup, CollectPopupState::Finished { .. }) {
                st.collect_popup = CollectPopupState::Hidden;
            }
        }
    }

    pub(crate) fn render_ui(&mut self, ui: &mut egui::Ui) {
        // Guard against rendering or scheduling timers while hidden in the system tray
        if !self.window_visible {
            return;
        }

        let ctx = ui.ctx().clone();

        if self.focus_pending_after_show && native_window_is_visible_and_unminimized() != Some(false) {
            focus_window_foreground_native();
            self.focus_pending_after_show = false;
        }

        if self.shared.lock().unwrap().sessions_dirty {
            self.refresh_sessions();
        }

        self.handle_keyboard_shortcuts(&ctx);

        let collecting = self.is_collecting();
        let now_inst = Instant::now();
        let (last_seq_now, cooldown_rem_now) = {
            let st = self.shared.lock().unwrap();
            (
                st.last_message_seq,
                remaining_manual_cooldown_secs(st.last_manual_update_check, now_inst),
            )
        };
        if cooldown_rem_now == 0 {
            self.update_cooldown_notice = false;
        }
        if let Some(ref t) = self.status_toast {
            if t.msg_seq_at_set != last_seq_now
                || now_inst.saturating_duration_since(t.set_at) >= t.ttl
            {
                self.status_toast = None;
            }
        }
        if self.restore_repaints_remaining > 0 {
            self.restore_repaints_remaining -= 1;
            ctx.request_repaint_after(Duration::from_millis(32));
        } else if collecting {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.update_cooldown_notice && cooldown_rem_now > 0 {
            ctx.request_repaint_after(Duration::from_millis(1000));
        } else if let Some(ref t) = self.status_toast {
            let elapsed = now_inst.saturating_duration_since(t.set_at);
            let rem_ms = t.ttl.saturating_sub(elapsed).as_millis().clamp(100, 2000) as u64;
            ctx.request_repaint_after(Duration::from_millis(rem_ms));
        } else {
            ctx.request_repaint_after(Duration::from_millis(2000));
        }

        egui::Panel::top("top_bar")
            .frame(
                egui::Frame::side_top_panel(ui.style().as_ref())
                    .fill(BG_PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(14, 9)),
            )
            .show(ui, |ui| {
                // Row 1: App title (left) + Global actions (right)
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Starfield Session Snapshot")
                            .size(16.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let collect_label = if collecting {
                            "Collecting…"
                        } else {
                            "Collect Now"
                        };
                        let collect_btn = ui
                            .add_enabled_ui(!collecting, |ui| primary_button(ui, collect_label))
                            .inner
                            .on_hover_text(
                                "Capture a troubleshooting snapshot right now without waiting for Starfield to exit (Ctrl+Shift+C)",
                            )
                            .on_disabled_hover_text("A snapshot collection is already in progress.");
                        if collect_btn.clicked() {
                            self.trigger_collect_from_gui(&ctx);
                        }

                        let has_active = self.has_active_sessions();
                        let bundle_btn = if has_active {
                            secondary_accent_button(ui, "Bundle Latest (.zip)")
                        } else {
                            ui.add_enabled(false, egui::Button::new("Bundle Latest (.zip)"))
                        }
                        .on_hover_text(
                            "Open the privacy-checked export picker for your latest active session (Ctrl+E)",
                        )
                        .on_disabled_hover_text(
                            "No active sessions yet. Play Starfield or click Collect Now first.",
                        );
                        if bundle_btn.clicked() {
                            self.bundle_latest();
                        }

                        let is_paused = self.paused.load(Ordering::Relaxed);
                        let pause_label = if is_paused { "Resume" } else { "Pause" };
                        if ui
                            .button(pause_label)
                            .on_hover_text(if is_paused {
                                "Resume automatic exit watching for Starfield (Ctrl+P)"
                            } else {
                                "Temporarily pause automatic capture on Starfield exit (Ctrl+P)"
                            })
                            .clicked()
                        {
                            self.toggle_pause();
                        }

                        let out_dir = self.output_root();
                        if ui
                            .button("Open Folder")
                            .on_hover_text(format!(
                                "Open Snapshots Output folder in file manager (Ctrl+O)\n{}",
                                out_dir.display()
                            ))
                            .clicked()
                        {
                            self.open_snapshots_folder();
                        }
                    });
                });

                ui.add_space(6.0);

                // Row 2: Navigation tabs (left) + Live Watcher Status Pill (right)
                ui.horizontal(|ui| {
                    let sessions_label = if self.sessions.is_empty() {
                        "Sessions".to_string()
                    } else {
                        format!("Sessions ({})", self.sessions.len())
                    };
                    ui.selectable_value(&mut self.tab, Tab::Sessions, sessions_label)
                        .on_hover_text(
                            "Browse, pin, attach media to, or bundle captured sessions (Ctrl+1)",
                        );
                    ui.selectable_value(&mut self.tab, Tab::Setup, "Setup & Paths")
                        .on_hover_text(
                            "Configure game folders, mod manager, log capture, companion processes, and autostart (Ctrl+2)",
                        );
                    ui.selectable_value(&mut self.tab, Tab::Media, "Media Helper")
                        .on_hover_text(
                            "Configure screenshot/clip matching, privacy filtering, and FFmpeg slicing (Ctrl+3)",
                        );
                    ui.selectable_value(&mut self.tab, Tab::Retention, "Storage & Privacy")
                        .on_hover_text(
                            "Configure auto-archiving, cleanup limits, username scrubbing, and custom redaction (Ctrl+4)",
                        );

                    let status = self.shared.lock().unwrap().status.clone();
                    let is_error = matches!(status, WatcherStatus::Error(_));
                    let (dot_color, pill_bg, pill_border, status_text, status_tip, halo) =
                        match &status {
                            WatcherStatus::Idle => (
                                ACCENT_GREEN,
                                ACCENT_GREEN_BG,
                                ACCENT_GREEN_BORDER,
                                "Idle · Watching".to_string(),
                                "Background watcher is active and will automatically capture a snapshot when Starfield exits.",
                                false,
                            ),
                            WatcherStatus::Paused => (
                                ACCENT_AMBER,
                                ACCENT_AMBER_BG,
                                ACCENT_AMBER_BORDER,
                                "Paused".to_string(),
                                "Automatic capture on game exit is paused. Click Resume or press Ctrl+P to re-enable.",
                                false,
                            ),
                            WatcherStatus::GameRunning { pid, .. } => (
                                ACCENT_CYAN,
                                ACCENT_CYAN_SUBTLE_BG,
                                ACCENT_CYAN_SUBTLE_BORDER,
                                format!("Starfield · PID {}", pid),
                                "Starfield is currently running. A snapshot will be captured automatically when you exit.",
                                true,
                            ),
                            WatcherStatus::Collecting => (
                                ACCENT_CYAN,
                                ACCENT_CYAN_SUBTLE_BG,
                                ACCENT_CYAN_SUBTLE_BORDER,
                                "Collecting…".to_string(),
                                "Snapshot collection is currently in progress.",
                                true,
                            ),
                            WatcherStatus::Error(_) => (
                                ACCENT_RED,
                                DANGER_SUBTLE_BG,
                                DANGER_SUBTLE_BORDER,
                                "Error · Check Setup".to_string(),
                                "The last collection failed. Click to open Setup & Paths and review paths or permissions.",
                                false,
                            ),
                        };

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let pill_resp = egui::Frame::NONE
                            .fill(pill_bg)
                            .stroke(egui::Stroke::new(1.0_f32, pill_border))
                            .corner_radius(egui::CornerRadius::same(12))
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                // RTL layout: label first -> dot second places dot on the left
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(status_text)
                                            .size(11.5)
                                            .color(TEXT_PRIMARY),
                                    )
                                    .selectable(false),
                                );
                                draw_status_dot(ui, dot_color, halo);
                            })
                            .response;
                        let pill_resp = if is_error {
                            pill_resp
                                .interact(egui::Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                        } else {
                            pill_resp
                        };
                        if pill_resp.on_hover_text(status_tip).clicked() && is_error {
                            self.tab = Tab::Setup;
                        }
                    });
                });
            });

        egui::Panel::bottom("status_bar")
            .frame(
                egui::Frame::side_top_panel(ui.style().as_ref())
                    .fill(BG_PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(14, 6)),
            )
            .show(ui, |ui| {
                let (last_msg, checked_utc_bar) = {
                    let st = self.shared.lock().unwrap();
                    (st.last_message.clone(), st.update_status.checked_utc())
                };
                let status_text = if self.update_cooldown_notice && cooldown_rem_now > 0 {
                    match checked_utc_bar {
                        Some(ts) => format!(
                            "Already verified against GitHub at {} — please wait {}s before checking again.",
                            format_verified_timestamp_short(ts, Local::now()),
                            cooldown_rem_now
                        ),
                        None => format!(
                            "Already checked for updates recently — please wait {}s before checking again.",
                            cooldown_rem_now
                        ),
                    }
                } else if let Some(ref t) = self.status_toast {
                    t.text.clone()
                } else {
                    last_msg
                };
                let display = status_text.as_str();
                let active_update = self.active_unskipped_update();
                hrow_rtl(ui, 18.0, |ui| {
                    ui.label(
                        egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                    )
                    .on_hover_text(
                        "Shortcuts: Ctrl+1..4 Tabs | Ctrl+F Filter | Up/Down Select | Enter Open | Ctrl+Shift+C Collect | Ctrl+E Bundle | Ctrl+O Folder | Ctrl+P Pause | Ctrl+R Refresh | Esc Clear/Close",
                    );

                    if let Some(ref rel) = active_update {
                        let btn = egui::Button::new(
                            egui::RichText::new(format!("Update v{}", rel.version))
                                .size(11.0)
                                .strong()
                                .color(ACCENT_CYAN),
                        )
                        .fill(ACCENT_CYAN_SUBTLE_BG)
                        .stroke(egui::Stroke::new(1.0_f32, ACCENT_CYAN_SUBTLE_BORDER))
                        .corner_radius(egui::CornerRadius::same(10));
                        if ui
                            .add(btn)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!(
                                "Starfield Session Snapshot v{} is available — click to view release notes and download",
                                rel.version
                            ))
                            .clicked()
                        {
                            self.show_update_modal = true;
                        }
                    }

                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(display).size(11.5).color(TEXT_MUTED),
                            )
                            .truncate(),
                        )
                        .on_hover_text(display);
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(ui.style().as_ref())
                    .fill(BG_CANVAS)
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ui, |ui| {
                let active_error = match &self.shared.lock().unwrap().status {
                    WatcherStatus::Error(msg) => Some(msg.clone()),
                    _ => None,
                };
                if let Some(err_msg) = active_error {
                    let mut open_setup = false;
                    let mut retry_now = false;
                    let mut dismiss_err = false;
                    let resp = egui::Frame::NONE
                        .fill(DANGER_SUBTLE_BG)
                        .stroke(egui::Stroke::new(1.0_f32, DANGER_SUBTLE_BORDER))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin {
                            left: 12,
                            right: 10,
                            top: 6,
                            bottom: 6,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            hrow_rtl(ui, 24.0, |ui| {
                                if ui
                                    .add_sized([24.0, 22.0], egui::Button::new("×"))
                                    .on_hover_text("Dismiss error banner")
                                    .clicked()
                                {
                                    dismiss_err = true;
                                }
                                if ui
                                    .add_enabled(!collecting, egui::Button::new("Retry"))
                                    .on_hover_text("Attempt snapshot collection again (Ctrl+Shift+C)")
                                    .on_disabled_hover_text("Collection already in progress.")
                                    .clicked()
                                {
                                    retry_now = true;
                                }
                                if self.tab != Tab::Setup
                                    && ui
                                        .button("Open Setup")
                                        .on_hover_text("Review Starfield paths and permissions in Setup & Paths (Ctrl+2)")
                                        .clicked()
                                {
                                    open_setup = true;
                                }
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new("ERROR")
                                                .monospace()
                                                .size(11.0)
                                                .strong()
                                                .color(ACCENT_RED),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&err_msg)
                                                    .size(12.0)
                                                    .color(TEXT_PRIMARY),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(&err_msg);
                                    },
                                );
                            });
                        })
                        .response;

                    let stripe = egui::Rect::from_min_max(
                        resp.rect.min + egui::vec2(1.0, 2.0),
                        egui::pos2(resp.rect.min.x + 4.0, resp.rect.max.y - 2.0),
                    );
                    ui.painter()
                        .rect_filled(stripe, egui::CornerRadius::same(2), ACCENT_RED);

                    if open_setup {
                        self.tab = Tab::Setup;
                    }
                    if retry_now {
                        self.trigger_collect_from_gui(&ctx);
                    }
                    if dismiss_err {
                        let mut st = self.shared.lock().unwrap();
                        st.status = if self.paused.load(Ordering::Relaxed) {
                            WatcherStatus::Paused
                        } else {
                            WatcherStatus::Idle
                        };
                    }
                    ui.add_space(7.0);
                }

                match self.tab {
                    Tab::Sessions => self.ui_sessions_tab(ui, &ctx),
                    Tab::Setup => self.ui_setup_tab(ui),
                    Tab::Media => self.ui_media_tab(ui),
                    Tab::Retention => self.ui_retention_tab(ui),
                }
            });

        let screen = ctx.content_rect();

        // 1. Collect Progress & Verified Completion Modal
        let popup_state = self.shared.lock().unwrap().collect_popup.clone();
        if !matches!(popup_state, CollectPopupState::Hidden) {
            render_modal_scrim(&ctx, "collect_scrim");
            let mut close_popup = false;
            let mut bundle_sid: Option<String> = None;
            let mut open_dir: Option<PathBuf> = None;
            let mut open_setup = false;
            let mut retry_collect = false;
            let mut toggle_dont_show = false;

            let is_err_modal = matches!(popup_state, CollectPopupState::Finished { ok: false, .. });
            let title = match &popup_state {
                CollectPopupState::Running => "Collecting Snapshot…",
                CollectPopupState::Finished { headline, .. } => headline.as_str(),
                CollectPopupState::Hidden => "",
            };
            let modal_w = (screen.width() - 48.0).clamp(440.0, 560.0);
            let inner_w = (modal_w - 36.0).max(400.0);

            egui::Window::new(title)
                .order(egui::Order::Foreground)
                .fade_in(false)
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .frame(modal_frame())
                .min_width(modal_w)
                .max_width(modal_w)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.set_width(inner_w);
                    if modal_header(ui, title, None, is_err_modal)
                        && matches!(popup_state, CollectPopupState::Finished { .. })
                    {
                        close_popup = true;
                    }
                    match &popup_state {
                        CollectPopupState::Running => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Waiting for log handles to settle and building snapshot…");
                            });
                        }
                        CollectPopupState::Finished {
                            ok,
                            skipped,
                            details,
                            session_id,
                            session_dir,
                            ..
                        } => {
                            let border_col = if !*ok {
                                DANGER_SUBTLE_BORDER
                            } else {
                                BORDER_SUBTLE
                            };
                            let text_col = if !*ok {
                                ACCENT_RED
                            } else if *skipped {
                                ACCENT_AMBER
                            } else {
                                TEXT_PRIMARY
                            };
                            egui::Frame::NONE
                                .fill(BG_INPUT)
                                .stroke(egui::Stroke::new(1.0_f32, border_col))
                                .corner_radius(egui::CornerRadius::same(6))
                                .inner_margin(egui::Margin::same(11))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    if *ok && !*skipped {
                                        egui::Grid::new("collect_ok_details_grid")
                                            .num_columns(2)
                                            .spacing([12.0, 4.0])
                                            .show(ui, |ui| {
                                                for line in details.lines() {
                                                    if let Some((k, v)) = line.split_once(':') {
                                                        let val = v.trim();
                                                        ui.label(
                                                            egui::RichText::new(format!("{}:", k.trim()))
                                                                .size(12.0)
                                                                .color(TEXT_MUTED),
                                                        );
                                                        let val_color = if k.trim() == "Session" {
                                                            ACCENT_GREEN
                                                        } else {
                                                            TEXT_PRIMARY
                                                        };
                                                        ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(val)
                                                                    .monospace()
                                                                    .size(12.0)
                                                                    .color(val_color),
                                                            )
                                                            .truncate(),
                                                        )
                                                        .on_hover_text(val);
                                                        ui.end_row();
                                                    } else if !line.trim().is_empty() {
                                                        ui.label(
                                                            egui::RichText::new(line)
                                                                .monospace()
                                                                .size(12.0)
                                                                .color(text_col),
                                                        );
                                                        ui.label("");
                                                        ui.end_row();
                                                    }
                                                }
                                            });
                                    } else {
                                        ui.label(
                                            egui::RichText::new(details)
                                                .monospace()
                                                .size(12.0)
                                                .color(text_col),
                                        );
                                    }
                                });

                            if *ok {
                                ui.add_space(10.0);
                                let mut dont_show =
                                    !self.shared.lock().unwrap().config.watcher.show_collect_popup;
                                if ui
                                    .checkbox(&mut dont_show, "Don't show this popup again")
                                    .on_hover_text(
                                        "You can re-enable this popup anytime in Setup & Paths.",
                                    )
                                    .changed()
                                {
                                    toggle_dont_show = true;
                                }
                            } else {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Verify your Starfield paths and folder permissions in Setup & Paths, then retry.",
                                    )
                                    .size(12.0)
                                    .color(TEXT_SECONDARY),
                                );
                            }

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);
                            hrow_rtl(ui, 28.0, |ui| {
                                if !*ok {
                                    if primary_button(ui, "Open Setup & Paths")
                                        .on_hover_text("Inspect paths and permissions (Ctrl+2)")
                                        .clicked()
                                    {
                                        open_setup = true;
                                        close_popup = true;
                                    }
                                    if ui
                                        .button("Retry Collect")
                                        .on_hover_text("Attempt snapshot collection again")
                                        .clicked()
                                    {
                                        retry_collect = true;
                                    }
                                    if ui
                                        .button("Close")
                                        .on_hover_text("Dismiss this error (Esc)")
                                        .clicked()
                                    {
                                        close_popup = true;
                                    }
                                } else {
                                    if let Some(ref sid) = session_id {
                                        if primary_button(ui, "Bundle .zip")
                                            .on_hover_text(
                                                "Open the privacy-checked export picker for this session",
                                            )
                                            .clicked()
                                        {
                                            bundle_sid = Some(sid.clone());
                                            close_popup = true;
                                        }
                                    }
                                    if ui
                                        .button("Close")
                                        .on_hover_text("Dismiss this summary (Esc)")
                                        .clicked()
                                    {
                                        close_popup = true;
                                    }
                                    if let Some(ref sdir) = session_dir {
                                        if ui
                                            .button("Open Session Folder")
                                            .on_hover_text(format!("Open {}", sdir.display()))
                                            .clicked()
                                        {
                                            open_dir = Some(sdir.clone());
                                        }
                                    }
                                }
                            });
                        }
                        CollectPopupState::Hidden => {}
                    }
                });

            if toggle_dont_show {
                {
                    let mut st = self.shared.lock().unwrap();
                    st.config.watcher.show_collect_popup = !st.config.watcher.show_collect_popup;
                }
                self.save_config();
            }
            if let Some(dir) = open_dir {
                let _ = open::that(&dir);
            }
            if let Some(sid) = bundle_sid {
                self.bundle_session(&sid);
            }
            if open_setup {
                self.tab = Tab::Setup;
            }
            if retry_collect {
                self.trigger_collect_from_gui(&ctx);
            } else if close_popup {
                self.shared.lock().unwrap().collect_popup = CollectPopupState::Hidden;
            }
        }

        // 2. Privacy-Checked Export Shareable Bundle Modal
        if let Some(mut picker) = self.bundle_picker.take() {
            render_modal_scrim(&ctx, "bundle_scrim");
            let mut do_export = false;
            let mut keep_open = true;
            let modal_w = (screen.width() - 48.0).clamp(540.0, 620.0);
            let inner_w = (modal_w - 36.0).max(500.0);
            let media_max_h = (screen.height() - 290.0).clamp(130.0, 240.0);
            let media_trunc_chars = ((inner_w - 175.0) / 7.2).clamp(44.0, 58.0) as usize;

            egui::Window::new(format!("bundle_modal_{}", picker.session_id))
                .order(egui::Order::Foreground)
                .fade_in(false)
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .frame(modal_frame())
                .min_width(modal_w)
                .max_width(modal_w)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.set_width(inner_w);
                    if modal_header(
                        ui,
                        "Export Shareable Bundle",
                        Some(&picker.session_id),
                        false,
                    ) {
                        keep_open = false;
                    }

                    ui.checkbox(
                        &mut picker.scrub_usernames,
                        "Scrub OS username paths (<USER>) in exported ZIP (Recommended)",
                    )
                    .on_hover_text(
                        "Replaces your local OS account name with <USER> inside exported logs and manifests.",
                    );
                    if !picker.scrub_usernames {
                        ui.add_space(4.0);
                        callout_banner(
                            ui,
                            ACCENT_AMBER,
                            ACCENT_AMBER_BG,
                            ACCENT_AMBER_BORDER,
                            "WARNING",
                            "Exported logs and paths may expose your local OS username.",
                        );
                    }

                    ui.add_space(8.0);

                    if picker.media_items.is_empty() {
                        egui::Frame::NONE
                            .fill(BG_INPUT)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    egui::RichText::new(
                                        "No media files attached to this session (logs & environment snapshot only).",
                                    )
                                    .color(TEXT_MUTED),
                                );
                            });
                    } else {
                        let selected_now = picker.media_items.iter().filter(|(_, c)| *c).count();
                        hrow_rtl(ui, 26.0, |ui| {
                            if ui
                                .button("Select None")
                                .on_hover_text(
                                    "Uncheck all media files (export logs and environment only)",
                                )
                                .clicked()
                            {
                                for (_, checked) in &mut picker.media_items {
                                    *checked = false;
                                }
                            }
                            if ui
                                .button("Select All")
                                .on_hover_text(
                                    "Check every media file in this session for inclusion",
                                )
                                .clicked()
                            {
                                for (_, checked) in &mut picker.media_items {
                                    *checked = true;
                                }
                            }
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Media Files ({} of {} selected)",
                                            selected_now,
                                            picker.media_items.len()
                                        ))
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                    );
                                },
                            );
                        });

                        ui.add_space(4.0);

                        egui::Frame::NONE
                            .fill(BG_INPUT)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(media_max_h)
                                    .show(ui, |ui| {
                                        for (item, checked) in &mut picker.media_items {
                                            hrow_rtl(ui, 24.0, |ui| {
                                                if ui
                                                    .add_sized([64.0, 22.0], egui::Button::new("Preview"))
                                                    .on_hover_text(format!(
                                                        "Open {} to inspect it before sharing",
                                                        item.full_path.display()
                                                    ))
                                                    .clicked()
                                                {
                                                    let _ = open::that(&item.full_path);
                                                }

                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(72.0, 22.0),
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        ui.label(
                                                            egui::RichText::new(format_size_mb(
                                                                item.bytes,
                                                            ))
                                                            .monospace()
                                                            .size(11.5)
                                                            .color(TEXT_MUTED),
                                                        )
                                                        .on_hover_text(format!("{} bytes", item.bytes));
                                                    },
                                                );

                                                ui.with_layout(
                                                    egui::Layout::left_to_right(egui::Align::Center),
                                                    |ui| {
                                                        ui.checkbox(
                                                            checked,
                                                            egui::RichText::new(middle_truncate(
                                                                &item.relative_path,
                                                                media_trunc_chars,
                                                            ))
                                                            .monospace()
                                                            .size(12.0)
                                                            .color(TEXT_PRIMARY),
                                                        )
                                                        .on_hover_text(format!(
                                                            "{}\n{}",
                                                            item.relative_path,
                                                            item.full_path.display()
                                                        ));
                                                    },
                                                );
                                            });
                                        }
                                    });
                            });
                    }

                    let selected_count = picker.media_items.iter().filter(|(_, c)| *c).count();
                    let selected_media_bytes: u64 = picker
                        .media_items
                        .iter()
                        .filter(|(_, c)| *c)
                        .map(|(item, _)| item.bytes)
                        .sum();
                    let bundle_scope_note = if selected_count == 0 {
                        "Includes logs, env snapshot, Papyrus.0.log & .jsonl telemetry (no media)."
                            .to_string()
                    } else {
                        format!(
                            "Includes logs, env snapshot, Papyrus.0.log & .jsonl telemetry + {} media ({}).",
                            selected_count,
                            format_size_mb(selected_media_bytes)
                        )
                    };
                    let cta_label = if selected_count == 0 {
                        "Create Shareable .zip (Logs Only)".to_string()
                    } else {
                        format!("Create Shareable .zip ({} Media)", selected_count)
                    };

                    ui.add_space(7.0);
                    ui.label(
                        egui::RichText::new(bundle_scope_note)
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    hrow_rtl(ui, 28.0, |ui| {
                        if primary_button(ui, &cta_label)
                            .on_hover_text(
                                "Build the shareable .zip in exports/ and open the folder",
                            )
                            .clicked()
                        {
                            do_export = true;
                            keep_open = false;
                        }
                        if ui
                            .button("Cancel")
                            .on_hover_text("Close without creating a bundle (Esc)")
                            .clicked()
                        {
                            keep_open = false;
                        }
                    });
                });

            if do_export {
                self.execute_bundle_export(&picker);
            }
            if keep_open {
                self.bundle_picker = Some(picker);
            }
        }

        // 3. Destructive Delete Confirmation Modal
        if let Some(confirm) = self.delete_confirm.clone() {
            render_modal_scrim(&ctx, "delete_scrim");
            let mut confirmed = false;
            let mut cancelled = false;
            let modal_w = (screen.width() - 48.0).clamp(460.0, 560.0);
            let inner_w = (modal_w - 36.0).max(420.0);

            egui::Window::new("Delete Session Permanently?")
                .order(egui::Order::Foreground)
                .fade_in(false)
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .frame(modal_frame())
                .min_width(modal_w)
                .max_width(modal_w)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.set_width(inner_w);
                    if modal_header(ui, "Delete Session Permanently?", None, true) {
                        cancelled = true;
                    }

                    let kind = if confirm.archived {
                        "archived ZIP"
                    } else {
                        "active session folder"
                    };
                    ui.label(
                        egui::RichText::new(format!(
                            "This will permanently delete the {} for:",
                            kind
                        ))
                        .color(TEXT_SECONDARY),
                    );
                    ui.add_space(6.0);

                    egui::Frame::NONE
                        .fill(BG_INPUT)
                        .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&confirm.session_id)
                                        .monospace()
                                        .size(12.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&confirm.session_id);
                            ui.add_space(3.0);
                            let path_str = confirm.path.display().to_string();
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(middle_truncate(&path_str, 68))
                                        .monospace()
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&path_str);
                        });

                    ui.add_space(8.0);
                    callout_banner(
                        ui,
                        ACCENT_RED,
                        DANGER_SUBTLE_BG,
                        DANGER_SUBTLE_BORDER,
                        "IRREVERSIBLE",
                        "This action cannot be undone.",
                    );

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);
                    hrow_rtl(ui, 28.0, |ui| {
                        if danger_button(ui, "Delete Permanently")
                            .on_hover_text("Remove this session from disk immediately")
                            .clicked()
                        {
                            confirmed = true;
                        }
                        let cancel_resp = ui
                            .button("Cancel")
                            .on_hover_text("Keep this session (Esc)");
                        if ctx.memory(|m| m.focused().is_none()) {
                            cancel_resp.request_focus();
                        }
                        if cancel_resp.clicked() {
                            cancelled = true;
                        }
                    });
                });

            if confirmed {
                let res = if confirm.archived {
                    std::fs::remove_file(&confirm.path)
                } else {
                    std::fs::remove_dir_all(&confirm.path)
                };
                match res {
                    Ok(()) => {
                        self.set_toast(format!("Deleted session {}.", confirm.session_id));
                    }
                    Err(e) => {
                        self.set_toast(format!("Delete failed: {}", e));
                    }
                }
                self.delete_confirm = None;
                self.refresh_sessions();
            } else if cancelled {
                self.delete_confirm = None;
            }
        }

        if self.show_update_modal {
            let release_opt = match &self.shared.lock().unwrap().update_status {
                UpdateUiStatus::Available { release: rel, .. } => Some(rel.clone()),
                _ => None,
            };
            if let Some(rel) = release_opt {
                let mut close_modal = false;
                let mut skip_version = false;
                let mut open_url: Option<String> = None;

                render_modal_scrim(&ctx, "update_available_scrim");
                let modal_w = (ctx.content_rect().width() - 48.0).clamp(360.0, 540.0);
                let inner_w = modal_w - 28.0;
                let subtitle = match rel.published_at.as_deref() {
                    Some(ts) if ts.len() >= 10 => {
                        format!(
                            "v{} → v{} · Released {}",
                            env!("CARGO_PKG_VERSION"),
                            rel.version,
                            &ts[..10]
                        )
                    }
                    _ => format!("v{} → v{}", env!("CARGO_PKG_VERSION"), rel.version),
                };

                egui::Window::new("Update Available")
                    .id(egui::Id::unique("update_available_modal"))
                    .order(egui::Order::Foreground)
                    .fade_in(false)
                    .title_bar(false)
                    .collapsible(false)
                    .resizable(false)
                    .frame(modal_frame())
                    .min_width(modal_w)
                    .max_width(modal_w)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(&ctx, |ui| {
                        ui.set_width(inner_w);
                        if modal_header(ui, "Update Available", Some(&subtitle), false) {
                            close_modal = true;
                        }

                        let notes_text = if rel.body.trim().is_empty() {
                            "No release notes were included with this release. Click View on GitHub for details."
                        } else {
                            rel.body.as_str()
                        };

                        egui::Frame::NONE
                            .fill(BG_INPUT)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                egui::ScrollArea::vertical()
                                    .id_salt("update_notes_scroll")
                                    .max_height(240.0)
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(notes_text)
                                                    .size(12.0)
                                                    .color(TEXT_SECONDARY),
                                            )
                                            .wrap(),
                                        );
                                    });
                            });

                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(6.0);
                        hrow_rtl(ui, 28.0, |ui| {
                            let dl_url = rel
                                .download_url
                                .clone()
                                .unwrap_or_else(|| rel.html_url.clone());
                            let dl_label = if rel.download_url.is_some() {
                                sf_snapshot_core::updater::platform_download_label()
                            } else {
                                "Open Release Page"
                            };
                            if primary_button(ui, dl_label)
                                .on_hover_text(format!("Open {} in your default browser", dl_url))
                                .clicked()
                            {
                                open_url = Some(dl_url);
                                close_modal = true;
                            }
                            if ui
                                .button("View on GitHub")
                                .on_hover_text(format!("Open {}", rel.html_url))
                                .clicked()
                            {
                                open_url = Some(rel.html_url.clone());
                            }
                            if ui
                                .button("Skip This Version")
                                .on_hover_text(format!(
                                    "Hide the update badge for v{} until a newer release ships",
                                    rel.version
                                ))
                                .clicked()
                            {
                                skip_version = true;
                                close_modal = true;
                            }
                            if ui
                                .button("Later")
                                .on_hover_text("Close this window (Esc)")
                                .clicked()
                            {
                                close_modal = true;
                            }
                        });
                    });

                if let Some(url) = open_url {
                    let _ = open::that(&url);
                    self.set_toast(format!(
                        "Opened release download in browser (v{}).",
                        rel.version
                    ));
                }
                if skip_version {
                    self.shared.lock().unwrap().config.updates.skipped_version =
                        Some(rel.version.clone());
                    self.save_config();
                    self.set_toast(format!(
                        "Skipped v{} — you can reset this anytime in Setup & Paths > Updates.",
                        rel.version
                    ));
                }
                if close_modal {
                    self.show_update_modal = false;
                }
            } else {
                self.show_update_modal = false;
            }
        }
    }
}

impl eframe::App for SnapshotApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG_CANVAS.to_normalized_gamma_f32()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.run_logic_step(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui(ui);
    }
}

#[cfg(test)]
mod ui_audit;

#[cfg(test)]
mod hidden_tray_tests {
    use super::*;

    fn test_raw_input(frame_idx: u32) -> egui::RawInput {
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 680.0));
        let mut input = egui::RawInput {
            screen_rect: Some(screen_rect),
            time: Some(f64::from(frame_idx) * 0.1),
            focused: true,
            ..Default::default()
        };
        let vp = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        vp.native_pixels_per_point = Some(1.0);
        vp.inner_rect = Some(screen_rect);
        input
    }

    #[test]
    fn test_hidden_window_fast_path_skips_rendering_and_preserves_sessions_dirty() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sf_snapshot_hidden_fast_path_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.output_root = Some(tmp_dir.clone());
        let shared = Arc::new(Mutex::new(SharedWatcherState::new(
            cfg,
            tmp_dir.join("config.toml"),
        )));
        let paused = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));

        let ctx = egui::Context::default();
        let mut app = SnapshotApp::new(
            ctx.clone(),
            Arc::clone(&shared),
            paused,
            shutdown,
            None,
            false,
        );

        assert!(!app.window_visible);
        assert!(app.pending_initial_hide);
        assert!(
            shared.lock().unwrap().sessions_dirty,
            "sessions_dirty should remain true when started minimized"
        );

        // Frame 0 (--minimized startup): emits ViewportCommand::Visible(false) once
        // to counter eframe 0.38.1's post_rendering() show, renders zero shapes, preserves sessions_dirty.
        let frame0_logic = ctx.run_logic(&test_raw_input(0), |ctx| {
            app.run_logic_step(ctx);
        });
        assert!(!app.window_visible);
        assert!(!app.pending_initial_hide);
        assert!(
            frame0_logic
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|cmds| cmds.contains(&egui::ViewportCommand::Visible(false))),
            "Frame 0 on --minimized launch must emit ViewportCommand::Visible(false)"
        );
        let frame0_ui = ctx.run_ui(test_raw_input(0), |ui| {
            app.render_ui(ui);
        });
        assert!(frame0_ui.shapes.is_empty());
        assert!(shared.lock().unwrap().sessions_dirty);
        frame0_ui.drop_without_applying_deltas();

        // Frames 1..3 (steady-state hidden idle): zero viewport commands, zero shapes,
        // sessions_dirty untouched, and repaint_delay == Duration::MAX (0% background CPU).
        let mut settled_hidden_delay = Duration::ZERO;
        for frame_idx in 1..4_u32 {
            let input = test_raw_input(frame_idx);
            let logic_out = ctx.run_logic(&input, |ctx| {
                app.run_logic_step(ctx);
            });
            assert!(
                !app.window_visible,
                "hidden logic pass must keep window_visible=false (frame {})",
                frame_idx
            );
            assert!(
                logic_out
                    .viewport_commands
                    .get(&egui::ViewportId::ROOT)
                    .is_none_or(|cmds| cmds.is_empty()),
                "steady hidden idle logic pass must not emit viewport commands (frame {})",
                frame_idx
            );

            let hidden_out = ctx.run_ui(input, |ui| {
                app.render_ui(ui);
            });
            assert!(
                hidden_out.shapes.is_empty(),
                "hidden fast path must not render any panels or widgets (frame {})",
                frame_idx
            );
            assert!(
                shared.lock().unwrap().sessions_dirty,
                "hidden fast path must preserve sessions_dirty=true for lazy refresh (frame {})",
                frame_idx
            );
            settled_hidden_delay = hidden_out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map(|v| v.repaint_delay)
                .unwrap_or(Duration::MAX);
            hidden_out.drop_without_applying_deltas();
        }
        assert_eq!(
            settled_hidden_delay,
            Duration::MAX,
            "settled hidden fast path must not schedule periodic background repaints"
        );

        // Even when an update becomes available while minimized to tray, the hidden fast path
        // must remain zero-shape and keep repaint_delay == Duration::MAX (0% idle CPU).
        shared.lock().unwrap().update_status = UpdateUiStatus::Available {
            release: sf_snapshot_core::updater::ReleaseInfo {
                version: "9.9.9".to_string(),
                tag_name: "v9.9.9".to_string(),
                name: "v9.9.9".to_string(),
                html_url: "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/tag/v9.9.9".to_string(),
                download_url: None,
                asset_name: None,
                published_at: Some("2026-12-18T00:00:00Z".to_string()),
                body: "Test release notes".to_string(),
            },
            checked_utc: Some(Utc::now()),
            from_cache: false,
        };
        let hidden_upd_input = test_raw_input(4);
        let _ = ctx.run_logic(&hidden_upd_input, |ctx| {
            app.run_logic_step(ctx);
        });
        let hidden_upd_out = ctx.run_ui(hidden_upd_input, |ui| {
            app.render_ui(ui);
        });
        assert!(
            hidden_upd_out.shapes.is_empty(),
            "hidden fast path with available update must still render zero shapes"
        );
        assert_eq!(
            hidden_upd_out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map(|v| v.repaint_delay)
                .unwrap_or(Duration::MAX),
            Duration::MAX,
            "hidden fast path with available update must preserve Duration::MAX idle"
        );
        hidden_upd_out.drop_without_applying_deltas();

        // Flip window visible via tray wakeup atomic: run_logic_step restores visibility
        // and emits Visible(true) + Minimized(false) + Focus, then run_ui renders panels,
        // schedules short restore follow-up repaints, and eventually settles to 2000ms.
        app.show_window_requested.store(true, Ordering::Release);
        let wake_input = test_raw_input(4);
        let wake_logic_out = ctx.run_logic(&wake_input, |ctx| {
            app.run_logic_step(ctx);
        });
        assert!(app.window_visible);
        let cmds = wake_logic_out
            .viewport_commands
            .get(&egui::ViewportId::ROOT)
            .expect("tray wakeup should emit viewport commands");
        assert!(cmds.iter().any(|c| matches!(c, egui::ViewportCommand::Visible(true))));
        assert!(cmds.iter().any(|c| matches!(c, egui::ViewportCommand::Minimized(false))));
        assert!(cmds.iter().any(|c| matches!(c, egui::ViewportCommand::Focus)));

        let visible_out = ctx.run_ui(test_raw_input(5), |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        assert!(app.window_visible);
        assert!(
            !visible_out.shapes.is_empty(),
            "visible window should render UI panels"
        );
        let first_restore_delay = visible_out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(Duration::MAX);
        assert!(
            first_restore_delay <= Duration::from_millis(50),
            "first restore frame should schedule short follow-up repaint, got {:?}",
            first_restore_delay
        );
        assert!(
            !shared.lock().unwrap().sessions_dirty,
            "visible frame should lazily refresh sessions and clear sessions_dirty"
        );
        visible_out.drop_without_applying_deltas();

        // Drain the remaining restore follow-up frames and confirm calm 2000ms cadence returns.
        let mut settled_visible_delay = Duration::ZERO;
        for frame_idx in 6..10_u32 {
            let out = ctx.run_ui(test_raw_input(frame_idx), |ui| {
                app.run_logic_step(ui.ctx());
                app.render_ui(ui);
            });
            settled_visible_delay = out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map(|v| v.repaint_delay)
                .unwrap_or(Duration::MAX);
            out.drop_without_applying_deltas();
        }
        assert!(
            settled_visible_delay >= Duration::from_millis(500)
                && settled_visible_delay <= Duration::from_millis(2000),
            "settled visible window should return to calm ~2000ms repaint, got {:?}",
            settled_visible_delay
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_os_focus_event_restores_hidden_window_and_renders_ui() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sf_snapshot_os_focus_restore_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.output_root = Some(tmp_dir.clone());
        let shared = Arc::new(Mutex::new(SharedWatcherState::new(
            cfg,
            tmp_dir.join("config.toml"),
        )));
        let ctx = egui::Context::default();
        let mut app = SnapshotApp::new(
            ctx.clone(),
            Arc::clone(&shared),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            None,
            false,
        );

        // Frame 0 initial hide + Frame 1 settled hidden
        let _ = ctx.run_logic(&test_raw_input(0), |c| app.run_logic_step(c));
        let _ = ctx.run_logic(&test_raw_input(1), |c| app.run_logic_step(c));
        assert!(!app.window_visible);

        // Stale WindowFocused(true) with viewport.focused == Some(false) must NOT unhide
        let mut stale_input = test_raw_input(2);
        stale_input.events.push(egui::Event::WindowFocused(true));
        stale_input.focused = false;
        stale_input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .focused = Some(false);
        let _ = ctx.run_logic(&stale_input, |c| app.run_logic_step(c));
        assert!(!app.window_visible);

        // Real OS activation/restore (WindowFocused(true) + focused=true + minimized=false)
        let mut focus_input = test_raw_input(3);
        focus_input.events.push(egui::Event::WindowFocused(true));
        let vp = focus_input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        vp.focused = Some(true);
        vp.minimized = Some(false);
        let _ = ctx.run_logic(&focus_input, |c| app.run_logic_step(c));
        assert!(app.window_visible);

        let vis_out = ctx.run_ui(test_raw_input(4), |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        assert!(!vis_out.shapes.is_empty());
        vis_out.drop_without_applying_deltas();

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_visible_close_to_tray_then_restore_cycle() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sf_snapshot_close_restore_cycle_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.output_root = Some(tmp_dir.clone());
        let shared = Arc::new(Mutex::new(SharedWatcherState::new(
            cfg,
            tmp_dir.join("config.toml"),
        )));
        let ctx = egui::Context::default();
        let mut app = SnapshotApp::new(
            ctx.clone(),
            Arc::clone(&shared),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            None,
            true,
        );
        assert!(app.window_visible);

        let initial_out = ctx.run_ui(test_raw_input(0), |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        assert!(!initial_out.shapes.is_empty());
        initial_out.drop_without_applying_deltas();

        // Hide to tray and mark sessions_dirty
        app.window_visible = false;
        app.restore_repaints_remaining = 0;
        shared.lock().unwrap().sessions_dirty = true;
        let mut settled_hidden_delay = Duration::ZERO;
        for frame_idx in 1..3_u32 {
            let hidden_out = ctx.run_ui(test_raw_input(frame_idx), |ui| {
                app.run_logic_step(ui.ctx());
                app.render_ui(ui);
            });
            assert!(hidden_out.shapes.is_empty());
            settled_hidden_delay = hidden_out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map(|v| v.repaint_delay)
                .unwrap_or(Duration::MAX);
            hidden_out.drop_without_applying_deltas();
        }
        assert_eq!(settled_hidden_delay, Duration::MAX);

        // Restore via tray wakeup
        app.show_window_requested.store(true, Ordering::Release);
        let restored_out = ctx.run_ui(test_raw_input(3), |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        assert!(app.window_visible);
        assert!(!restored_out.shapes.is_empty());
        assert!(!shared.lock().unwrap().sessions_dirty);
        restored_out.drop_without_applying_deltas();

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    fn find_text_center_in_shape(shape: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(ts) if ts.galley.text() == needle => {
                Some(ts.pos + ts.galley.rect.center().to_vec2())
            }
            egui::Shape::Vec(children) => children
                .iter()
                .find_map(|child| find_text_center_in_shape(child, needle)),
            _ => None,
        }
    }

    fn find_text_center(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Pos2> {
        shapes
            .iter()
            .find_map(|cs| find_text_center_in_shape(&cs.shape, needle))
    }

    fn click_at(
        ctx: &egui::Context,
        app: &mut SnapshotApp,
        frame_base: u32,
        pos: egui::Pos2,
    ) {
        let mut hover_in = test_raw_input(frame_base);
        hover_in.events.push(egui::Event::PointerMoved(pos));
        let out0 = ctx.run_ui(hover_in, |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        out0.drop_without_applying_deltas();

        let mut down_in = test_raw_input(frame_base + 1);
        down_in.events.push(egui::Event::PointerMoved(pos));
        down_in.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let out1 = ctx.run_ui(down_in, |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        out1.drop_without_applying_deltas();

        let mut up_in = test_raw_input(frame_base + 2);
        up_in.events.push(egui::Event::PointerMoved(pos));
        up_in.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let out2 = ctx.run_ui(up_in, |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        out2.drop_without_applying_deltas();
    }

    #[test]
    fn test_session_card_buttons_receive_clicks_without_card_stealing() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sf_snapshot_card_buttons_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let session_dir = tmp_dir.join("sessions").join("session_2026-12-17_120000");
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(session_dir.join("summary.md"), "# Test session\n").unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.output_root = Some(tmp_dir.clone());
        let shared = Arc::new(Mutex::new(SharedWatcherState::new(
            cfg,
            tmp_dir.join("config.toml"),
        )));
        let ctx = egui::Context::default();
        let mut app = SnapshotApp::new(
            ctx.clone(),
            Arc::clone(&shared),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            None,
            true,
        );

        let layout_out = ctx.run_ui(test_raw_input(0), |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        let export_pos = find_text_center(&layout_out.shapes, "Export .zip")
            .expect("Export .zip button should render in session card");
        let pin_pos = find_text_center(&layout_out.shapes, "Pin")
            .expect("Pin button should render in session card");
        let delete_pos = find_text_center(&layout_out.shapes, "Delete")
            .expect("Delete button should render in session card");
        layout_out.drop_without_applying_deltas();

        // Clicking Export .zip must open the bundle picker modal
        click_at(&ctx, &mut app, 1, export_pos);
        assert!(
            app.bundle_picker.is_some(),
            "Export .zip click must not be swallowed by the parent session card"
        );
        app.bundle_picker = None;

        // Clicking Delete must open the delete confirmation modal
        click_at(&ctx, &mut app, 4, delete_pos);
        assert!(
            app.delete_confirm.is_some(),
            "Delete click must not be swallowed by the parent session card"
        );
        app.delete_confirm = None;

        // Clicking Pin must toggle the session's pinned state
        assert!(!app.sessions[0].pinned);
        click_at(&ctx, &mut app, 7, pin_pos);
        assert!(
            app.sessions[0].pinned,
            "Pin click must not be swallowed by the parent session card"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    fn collect_shape_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(ts) => out.push(ts.galley.text().to_string()),
            egui::Shape::Vec(children) => {
                for child in children {
                    collect_shape_texts(child, out);
                }
            }
            _ => {}
        }
    }

    fn all_rendered_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        let mut texts = Vec::new();
        for cs in shapes {
            collect_shape_texts(&cs.shape, &mut texts);
        }
        texts
    }

    fn test_tall_raw_input(frame_idx: u32) -> egui::RawInput {
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 1400.0));
        let mut input = egui::RawInput {
            screen_rect: Some(screen_rect),
            time: Some(f64::from(frame_idx) * 0.1),
            focused: true,
            ..Default::default()
        };
        let vp = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        vp.native_pixels_per_point = Some(1.0);
        vp.inner_rect = Some(screen_rect);
        input
    }

    /// Runs a single headless frame and immediately disarms `FullOutput`'s debug `Drop` guard
    /// (`drop_without_applying_deltas`) BEFORE returning to callers, so any subsequent `assert!`
    /// failure unwinds cleanly instead of double-panicking (`0xc0000409`) during unwind.
    fn run_test_frame(
        ctx: &egui::Context,
        app: &mut SnapshotApp,
        input: egui::RawInput,
    ) -> (Vec<String>, Duration, usize) {
        let out = ctx.run_ui(input, |ui| {
            app.run_logic_step(ui.ctx());
            app.render_ui(ui);
        });
        let texts = all_rendered_texts(&out.shapes);
        let shape_count = out.shapes.len();
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(Duration::MAX);
        out.drop_without_applying_deltas();
        (texts, delay, shape_count)
    }

    #[test]
    fn test_update_card_shows_verified_info_and_tray_reopen_clears_stale_cooldown_toast() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sf_snapshot_update_truthfulness_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let cfg_path = tmp_dir.join("config.toml");
        let cache_path = sf_snapshot_core::updater::UpdateCacheState::cache_path_for_config(&cfg_path);
        let checked_utc = Utc::now();
        let cur_ver = env!("CARGO_PKG_VERSION").to_string();
        let cache = sf_snapshot_core::updater::UpdateCacheState {
            etag: Some("W/\"verified-etag\"".to_string()),
            last_checked_utc: Some(checked_utc),
            latest_release: Some(sf_snapshot_core::updater::ReleaseInfo {
                version: cur_ver.clone(),
                tag_name: format!("v{}", cur_ver),
                name: format!("v{}", cur_ver),
                html_url: format!(
                    "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/tag/v{}",
                    cur_ver
                ),
                download_url: None,
                asset_name: None,
                published_at: Some("2026-12-20T00:00:00Z".to_string()),
                body: "Verified release".to_string(),
            }),
        };
        cache.save(&cache_path).unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.output_root = Some(tmp_dir.clone());
        let shared = Arc::new(Mutex::new(SharedWatcherState::new(cfg, cfg_path)));
        let ctx = egui::Context::default();
        let mut app = SnapshotApp::new(
            ctx.clone(),
            Arc::clone(&shared),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            None,
            true,
        );
        app.tab = Tab::Setup;

        // 1. Startup cache hydration immediately renders verified timestamp in Setup & Paths > UPDATES
        let (texts0, _, count0) = run_test_frame(&ctx, &mut app, test_tall_raw_input(0));
        assert!(count0 > 0);
        assert!(
            texts0.iter().any(|t| t.contains("Up to date") && t.contains("Verified ")),
            "UPDATES card must display verified timestamp from update_state.json, got: {:?}",
            texts0
        );

        // 2. Background push_log automatically supersedes an in-flight "Checking..." toast
        app.set_toast_with_ttl("Checking GitHub Releases for updates…", IN_FLIGHT_TOAST_TTL);
        shared
            .lock()
            .unwrap()
            .push_log("Update check: up to date (verified live).");
        let (texts1, _, _) = run_test_frame(&ctx, &mut app, test_tall_raw_input(1));
        assert!(
            !texts1.iter().any(|t| t.contains("Checking GitHub Releases for updates")),
            "in-flight toast must clear once background push_log completes"
        );
        assert!(
            texts1.iter().any(|t| t.contains("Update check: up to date (verified live).")),
            "status bar must display latest verified background log message"
        );

        // 3. Second click within 60s shows live cooldown wait notice, and hiding + reopening via tray
        //    clears the stale warning while preserving verified info and Duration::MAX hidden idle.
        shared.lock().unwrap().last_manual_update_check =
            Some(Instant::now() - Duration::from_secs(4));
        app.trigger_manual_update_check(&ctx);
        assert!(app.update_cooldown_notice);

        let (texts2, delay2, _) = run_test_frame(&ctx, &mut app, test_tall_raw_input(2));
        assert!(
            texts2.iter().any(|t| t.contains("please wait ") && t.contains("before checking again")),
            "status bar should display live cooldown wait notice while open"
        );
        assert_eq!(
            delay2,
            Duration::from_millis(1000),
            "visible window during active cooldown notice should tick at 1 Hz"
        );

        // Hide to tray (as on window X close) -> verify 0% CPU Duration::MAX while hidden
        app.window_visible = false;
        app.restore_repaints_remaining = 0;
        let (_, hidden_delay, hidden_count) = run_test_frame(&ctx, &mut app, test_tall_raw_input(3));
        assert_eq!(hidden_count, 0);
        assert_eq!(
            hidden_delay,
            Duration::MAX,
            "hidden window during cooldown must still remain at Duration::MAX idle"
        );

        // Reopen via tray Open Sessions & Settings -> stale cooldown notice must be cleared!
        app.show_window_requested.store(true, Ordering::Release);
        let (texts4, _, _) = run_test_frame(&ctx, &mut app, test_tall_raw_input(4));
        assert!(app.window_visible);
        assert!(!app.update_cooldown_notice);
        assert!(
            !texts4.iter().any(|t| t.contains("please wait ")),
            "reopening from tray must not show stale frozen cooldown toast, got: {:?}",
            texts4
        );
        assert!(
            texts4.iter().any(|t| t.contains("Up to date") && t.contains("Verified ")),
            "reopening from tray must still display verified update status"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
