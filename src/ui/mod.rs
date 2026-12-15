//! GTK4 + Libadwaita UI components for VeloShot.

pub mod carousel;
pub mod editor;
pub mod icons;
pub mod main_window;
pub mod overlay;
pub mod preferences;

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;
use std::time::Instant;

use gtk4::{CssProvider, STYLE_PROVIDER_PRIORITY_APPLICATION, cairo, gdk, glib, prelude::*};
use libadwaita as adw;

use crate::capture::CaptureError;
use crate::config::{APP_ID, AfterCaptureAction, AppConfig, DelayedCaptureMode};
use crate::history::{HistoryItem, HistoryStore};
use crate::i18n::tr;
use crate::tray::TrayController;

/// Active delayed-capture countdown state for cancellation from tray, IPC, Esc, or UI.
pub struct ActiveCountdown {
    cancelled: Rc<Cell<bool>>,
    programmatic_close: Rc<Cell<bool>>,
    window: Option<gtk4::Window>,
}

type OverlayCloseSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Shared runtime state passed across windows inside the single-instance GTK application.
#[derive(Clone)]
pub struct AppState {
    pub app: adw::Application,
    pub config: Rc<RefCell<AppConfig>>,
    pub store: HistoryStore,
    pub tray: Rc<RefCell<TrayController>>,
    pub active_countdown: Rc<RefCell<Option<ActiveCountdown>>>,
    pub active_overlay_close: OverlayCloseSlot,
}

impl AppState {
    pub fn new(app: adw::Application) -> Self {
        Self {
            app,
            config: Rc::new(RefCell::new(AppConfig::load())),
            store: HistoryStore::new_default(),
            tray: Rc::new(RefCell::new(TrayController::noop())),
            active_countdown: Rc::new(RefCell::new(None)),
            active_overlay_close: Rc::new(RefCell::new(None)),
        }
    }

    pub fn set_tray_controller(&self, ctrl: TrayController) {
        *self.tray.borrow_mut() = ctrl;
    }

    pub fn reload_config(&self) {
        let cfg = AppConfig::load();
        crate::i18n::set_language(cfg.language);
        *self.config.borrow_mut() = cfg;
    }
}

/// Closes any open fullscreen region overlay so new captures never stack behind a stale one.
pub fn close_active_overlay(state: &AppState) {
    if let Some(close_fn) = state.active_overlay_close.borrow_mut().take() {
        close_fn();
    }
}

/// Installs custom application CSS and registers embedded symbolic icons.
pub fn install_css() {
    icons::register_icons();
    let provider = CssProvider::new();
    let mut css = String::from(
        r#"
        window.overlay-window,
        window.overlay-window.background,
        window.overlay-window toastoverlay {
            background-color: transparent;
            background-image: none;
            box-shadow: none;
        }
        .carousel-backdrop {
            background-color: rgba(0, 0, 0, 0.64);
            transition: background-color 220ms ease;
        }
        .carousel-dock {
            background-color: #1c1c22;
            border: 1px solid rgba(255, 255, 255, 0.14);
            border-radius: 18px;
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12), 0 12px 36px rgba(0, 0, 0, 0.45);
            color: #f3f4f6;
            transition: opacity 220ms ease, transform 260ms cubic-bezier(0.16, 1.0, 0.3, 1.0);
        }
        .carousel-dock.entering-bottom {
            opacity: 0.0;
            transform: translateY(32px) scale(0.97);
        }
        .carousel-dock.entering-top {
            opacity: 0.0;
            transform: translateY(-32px) scale(0.97);
        }
        .carousel-dock.entering-left {
            opacity: 0.0;
            transform: translateX(-32px) scale(0.97);
        }
        .carousel-dock.entering-right {
            opacity: 0.0;
            transform: translateX(32px) scale(0.97);
        }
        .carousel-dock.entering-center {
            opacity: 0.0;
            transform: scale(0.92);
        }
        .carousel-dock.flipping,
        .carousel-preview-stage.flipping {
            transition: none;
        }
        .carousel-dock label {
            color: #f3f4f6;
        }
        .carousel-counter {
            font-variant-numeric: tabular-nums;
            font-size: 16px;
            font-weight: 500;
            opacity: 0.88;
        }
        .carousel-preview-card {
            background-color: #181a21;
            border: 1px solid rgba(255, 255, 255, 0.14);
            border-radius: 18px;
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12), 0 16px 48px rgba(0, 0, 0, 0.55);
            padding: 14px;
        }
        button.carousel-action-btn {
            min-width: 52px;
            min-height: 46px;
            padding: 7px 11px;
            border-radius: 13px;
            background-color: rgba(255, 255, 255, 0.06);
            border: 1px solid rgba(255, 255, 255, 0.11);
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.08);
            transition: background-color 150ms ease, border-color 150ms ease, box-shadow 160ms ease, transform 140ms cubic-bezier(0.2, 0.8, 0.2, 1);
        }
        button.carousel-action-btn:hover {
            background-color: rgba(255, 255, 255, 0.13);
            border-color: rgba(110, 168, 254, 0.45);
            transform: translateY(-2px) scale(1.05);
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.16), 0 6px 16px rgba(0, 0, 0, 0.35);
        }
        button.carousel-action-btn:active {
            transform: translateY(0px) scale(0.94);
        }
        button.carousel-action-primary {
            background-color: rgba(53, 132, 228, 0.22);
            border-color: rgba(110, 168, 254, 0.55);
            box-shadow: inset 0 1px 0 rgba(160, 204, 255, 0.24), 0 4px 14px rgba(53, 132, 228, 0.22);
        }
        button.carousel-action-primary:hover {
            background-color: rgba(53, 132, 228, 0.34);
            border-color: rgba(110, 168, 254, 0.80);
        }
        button.carousel-action-danger {
            background-color: rgba(224, 108, 117, 0.14);
            border-color: rgba(224, 108, 117, 0.34);
        }
        button.carousel-action-danger:hover {
            background-color: rgba(224, 108, 117, 0.28);
            border-color: rgba(224, 108, 117, 0.72);
        }
        button.carousel-close-btn {
            min-width: 42px;
            min-height: 42px;
            padding: 6px;
            border-radius: 999px;
        }
        .carousel-keycap {
            font-size: 11px;
            font-weight: 600;
            font-family: monospace;
            padding: 1px 6px;
            border-radius: 5px;
            background-color: rgba(255, 255, 255, 0.08);
            border: 1px solid rgba(255, 255, 255, 0.14);
            color: rgba(243, 244, 246, 0.86);
        }
        .carousel-hint-label {
            font-size: 11px;
            color: rgba(243, 244, 246, 0.62);
        }
        .carousel-date {
            font-size: 22px;
            font-weight: 700;
            color: #ffffff;
            letter-spacing: 0.3px;
            font-variant-numeric: tabular-nums;
        }
        .carousel-page-badge {
            background-color: rgba(20, 22, 28, 0.78);
            border: 1px solid rgba(255, 255, 255, 0.16);
            border-radius: 999px;
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12), 0 8px 24px rgba(0, 0, 0, 0.42);
            padding: 5px 22px;
        }
        .carousel-page-current {
            font-size: 28px;
            font-weight: 800;
            color: #6ea8fe;
            font-variant-numeric: tabular-nums;
            letter-spacing: 0.4px;
        }
        .carousel-page-sep {
            font-size: 22px;
            font-weight: 600;
            color: rgba(243, 244, 246, 0.42);
        }
        .carousel-page-total {
            font-size: 22px;
            font-weight: 700;
            color: rgba(243, 244, 246, 0.84);
            font-variant-numeric: tabular-nums;
        }
        button.color-swatch {
            min-width: 22px;
            min-height: 22px;
            padding: 0;
            border-radius: 8px;
            border: 2px solid rgba(255, 255, 255, 0.35);
            transition: transform 130ms cubic-bezier(0.2, 0.8, 0.2, 1), box-shadow 130ms ease;
        }
        button.color-swatch:hover {
            transform: scale(1.14);
        }
        button.color-swatch.active-swatch {
            border: 2.5px solid #3584e4;
            box-shadow: 0 0 0 2px rgba(53, 132, 228, 0.35);
        }
        .editor-subbar {
            min-height: 0;
        }
        .editor-subbar spinbutton,
        .editor-subbar spinbutton > text,
        .editor-subbar spinbutton > button,
        .editor-subbar button,
        .editor-subbar menubutton > button,
        .editor-subbar .linked > button {
            min-height: 26px;
            padding-top: 2px;
            padding-bottom: 2px;
            border-radius: 8px;
        }
        .editor-subbar spinbutton > button {
            min-width: 24px;
            padding-left: 4px;
            padding-right: 4px;
        }
        .editor-subbar button.color-swatch {
            min-width: 22px;
            min-height: 22px;
            padding: 0;
        }
        .swatch-chip {
            min-width: 18px;
            min-height: 18px;
            border-radius: 6px;
            border: 1.5px solid rgba(255, 255, 255, 0.45);
        }
        .editor-canvas-frame {
            background-color: #13151b;
        }
        .editor-canvas-stage {
            box-shadow: 0 18px 48px rgba(0, 0, 0, 0.58), 0 0 0 1px rgba(255, 255, 255, 0.10);
        }
        .editor-sidebar-sep {
            min-height: 1px;
            background-color: rgba(255, 255, 255, 0.10);
        }
        .capture-toolbar {
            background-color: rgba(20, 22, 28, 0.84);
            border: 1px solid rgba(255, 255, 255, 0.16);
            border-radius: 18px;
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12), 0 10px 30px rgba(0, 0, 0, 0.50);
            color: #f3f4f6;
            padding: 10px 14px;
            transition: transform 340ms cubic-bezier(0.22, 1.0, 0.36, 1.0), opacity 180ms ease;
        }
        .capture-toolbar.pos-top {
            transform: translateY(0px);
        }
        .capture-toolbar.pos-top.ghost-hidden {
            opacity: 0.0;
            transform: translateY(-16px) scale(0.96);
        }
        .capture-toolbar.ghost-hidden {
            opacity: 0.0;
        }
        .capture-toolbar button {
            color: #f3f4f6;
            border-radius: 12px;
            min-width: 48px;
            min-height: 46px;
            padding: 6px 10px;
            background-color: rgba(255, 255, 255, 0.06);
            border: 1px solid rgba(255, 255, 255, 0.11);
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.08);
            transition: background-color 150ms ease, border-color 150ms ease, box-shadow 160ms ease, transform 140ms cubic-bezier(0.2, 0.8, 0.2, 1);
        }
        .capture-toolbar button:hover {
            background-color: rgba(255, 255, 255, 0.14);
            border-color: rgba(110, 168, 254, 0.45);
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.16), 0 4px 12px rgba(0, 0, 0, 0.30);
            transform: translateY(-2px) scale(1.05);
        }
        .capture-toolbar button:active {
            transform: scale(0.95);
        }
        .capture-toolbar button.capture-toolbar-primary {
            background-color: rgba(53, 132, 228, 0.22);
            border-color: rgba(110, 168, 254, 0.55);
            box-shadow: inset 0 1px 0 rgba(160, 204, 255, 0.24), 0 4px 14px rgba(53, 132, 228, 0.22);
        }
        .capture-toolbar button.capture-toolbar-primary:hover {
            background-color: rgba(53, 132, 228, 0.34);
            border-color: rgba(110, 168, 254, 0.82);
        }
        .capture-toolbar button.capture-toolbar-close {
            min-width: 42px;
            min-height: 42px;
            padding: 6px;
            border-radius: 999px;
            background-color: rgba(224, 108, 117, 0.12);
            border-color: rgba(224, 108, 117, 0.28);
        }
        .capture-toolbar button.capture-toolbar-close:hover {
            background-color: rgba(224, 108, 117, 0.26);
            border-color: rgba(224, 108, 117, 0.68);
        }
        button.tool-icon-btn,
        togglebutton.tool-icon-btn {
            min-width: 36px;
            min-height: 34px;
            padding: 3px;
            background-color: transparent;
            border: 1px solid transparent;
            border-radius: 9px;
            transition: background-color 140ms ease, border-color 140ms ease, box-shadow 150ms ease, transform 120ms cubic-bezier(0.2, 0.8, 0.2, 1);
        }
        .tool-icon-btn.tool-size-small,
        .linked > .tool-icon-btn.tool-size-small {
            min-width: 28px;
            min-height: 26px;
            padding: 3px;
        }
        .tool-icon-btn.tool-size-medium,
        .linked > .tool-icon-btn.tool-size-medium {
            min-width: 36px;
            min-height: 34px;
            padding: 3px;
        }
        .tool-icon-btn.tool-size-large,
        .linked > .tool-icon-btn.tool-size-large {
            min-width: 46px;
            min-height: 44px;
            padding: 4px;
        }
        button.tool-icon-btn:hover,
        togglebutton.tool-icon-btn:hover {
            background-color: rgba(255, 255, 255, 0.08);
            border-color: rgba(255, 255, 255, 0.13);
            transform: scale(1.05);
        }
        button.tool-icon-btn:active,
        togglebutton.tool-icon-btn:active {
            transform: scale(0.95);
        }
        togglebutton.tool-icon-btn:checked {
            background-color: rgba(110, 168, 254, 0.18);
            border-color: rgba(110, 168, 254, 0.55);
            box-shadow: inset 3px 0 0 #6ea8fe, 0 2px 8px rgba(53, 132, 228, 0.22);
        }
        headerbar.editor-headerbar {
            min-height: 44px;
            padding-top: 2px;
            padding-bottom: 2px;
        }
        headerbar.editor-headerbar button.editor-bar-btn {
            margin-top: 0;
            margin-bottom: 0;
            border-radius: 8px;
            background-color: transparent;
            border: 1px solid transparent;
            box-shadow: none;
            transition: background-color 140ms ease, border-color 140ms ease, box-shadow 150ms ease, transform 120ms cubic-bezier(0.2, 0.8, 0.2, 1);
        }
        headerbar.editor-headerbar button.editor-bar-btn:hover {
            background-color: rgba(255, 255, 255, 0.09);
            border-color: rgba(255, 255, 255, 0.14);
            transform: scale(1.05);
        }
        headerbar.editor-headerbar button.editor-bar-btn:active {
            transform: scale(0.94);
        }
        headerbar.editor-headerbar button.editor-bar-btn:disabled {
            opacity: 0.32;
            background-color: transparent;
            border-color: transparent;
            box-shadow: none;
        }
        headerbar.editor-headerbar button.editor-bar-btn.editor-bar-apply {
            background-color: rgba(88, 196, 154, 0.10);
            border-color: transparent;
            box-shadow: none;
        }
        headerbar.editor-headerbar button.editor-bar-btn.editor-bar-apply:hover {
            background-color: rgba(88, 196, 154, 0.24);
            border-color: rgba(88, 196, 154, 0.55);
        }
        headerbar.editor-headerbar button.editor-bar-btn.tool-size-small {
            min-width: 26px;
            min-height: 26px;
            padding: 2px 4px;
        }
        headerbar.editor-headerbar button.editor-bar-btn.tool-size-medium {
            min-width: 30px;
            min-height: 28px;
            padding: 3px 5px;
        }
        headerbar.editor-headerbar button.editor-bar-btn.tool-size-large {
            min-width: 38px;
            min-height: 36px;
            padding: 4px 7px;
        }
        button.copy-success-flash,
        button.copy-success-flash:hover,
        headerbar.editor-headerbar button.copy-success-flash,
        headerbar.editor-headerbar button.copy-success-flash:hover {
            background-color: rgba(88, 196, 154, 0.26);
            border-color: rgba(88, 196, 154, 0.80);
            box-shadow: inset 0 1px 0 rgba(180, 250, 220, 0.28), 0 0 14px rgba(88, 196, 154, 0.35);
        }
        .editor-sidebar {
            transition: opacity 200ms ease, transform 220ms cubic-bezier(0.16, 1.0, 0.3, 1.0);
        }
        .editor-sidebar.entering-left {
            opacity: 0.0;
            transform: translateX(-18px);
        }
        button.countdown-cancel-chip {
            background-color: rgba(20, 22, 28, 0.78);
            border: 1px solid rgba(255, 255, 255, 0.16);
            border-radius: 999px;
            box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.10), 0 6px 18px rgba(0, 0, 0, 0.42);
            color: rgba(243, 244, 246, 0.90);
            font-size: 12px;
            font-weight: 600;
            padding: 4px 14px;
            min-height: 28px;
            transition: background-color 140ms ease, border-color 140ms ease, transform 120ms ease;
        }
        button.countdown-cancel-chip:hover {
            background-color: rgba(224, 49, 49, 0.85);
            border-color: rgba(255, 168, 168, 0.65);
            color: #ffffff;
            transform: scale(1.04);
        }
        window.compact-history-window {
            background-color: #171920;
            color: #f3f4f6;
        }
        .compact-page-badge {
            border-radius: 999px;
            padding: 2px 10px;
            background-color: rgba(255, 255, 255, 0.08);
            border: 1px solid rgba(255, 255, 255, 0.14);
        }
        .compact-page-current {
            color: #6ea8fe;
            font-weight: 800;
            font-size: 13px;
            font-variant-numeric: tabular-nums;
        }
        .compact-page-sep {
            color: rgba(243, 244, 246, 0.45);
            font-size: 12px;
        }
        .compact-page-total {
            color: rgba(243, 244, 246, 0.85);
            font-weight: 600;
            font-size: 12px;
            font-variant-numeric: tabular-nums;
        }
        flowbox.compact-flowbox > flowboxchild.compact-history-card {
            padding: 0;
            border-radius: 12px;
            background-color: #1f222c;
            border: 1.5px solid rgba(255, 255, 255, 0.09);
            transition: background-color 140ms ease, border-color 140ms ease, box-shadow 160ms ease, transform 140ms cubic-bezier(0.2, 0.8, 0.2, 1);
        }
        flowbox.compact-flowbox > flowboxchild.compact-history-card:hover {
            background-color: #252936;
            border-color: rgba(110, 168, 254, 0.42);
            transform: translateY(-2px);
        }
        flowbox.compact-flowbox > flowboxchild.compact-history-card:selected {
            background-color: rgba(53, 132, 228, 0.16);
            border-color: #6ea8fe;
            box-shadow: 0 0 0 2px rgba(110, 168, 254, 0.24), 0 6px 18px rgba(0, 0, 0, 0.36);
        }
        .compact-thumb-frame {
            background-color: #111319;
            border-radius: 8px;
            border: 1px solid rgba(255, 255, 255, 0.07);
        }
        .compact-card-time {
            font-size: 11px;
            font-weight: 600;
            color: rgba(243, 244, 246, 0.88);
            font-variant-numeric: tabular-nums;
        }
        .compact-card-dims {
            font-size: 10px;
            color: rgba(243, 244, 246, 0.56);
            font-variant-numeric: tabular-nums;
        }
        .compact-action-bar {
            background-color: #1c1e26;
            border-top: 1px solid rgba(255, 255, 255, 0.10);
            padding: 8px 12px 10px 12px;
        }
        .compact-meta-label {
            font-size: 12px;
            font-weight: 500;
            color: rgba(243, 244, 246, 0.72);
            font-variant-numeric: tabular-nums;
        }
        button.carousel-action-btn.compact-action-btn {
            min-width: 44px;
            min-height: 38px;
            padding: 5px 9px;
            border-radius: 11px;
        }
        "#,
    );
    for (idx, (_, color)) in crate::annotations::Color::PALETTE.iter().enumerate() {
        css.push_str(&format!(
            ".swatch-chip.swatch-{idx}, button.swatch-{idx} {{ background: rgb({},{},{}); }}\n",
            (color.r * 255.0) as u8,
            (color.g * 255.0) as u8,
            (color.b * 255.0) as u8
        ));
    }
    const NONE_SWATCH_BG: &str =
        "linear-gradient(135deg, #2b2e37 42%, #e01b24 45%, #e01b24 55%, #464b59 58%)";
    for (idx, (_, color)) in crate::annotations::Color::FILL_PRESETS.iter().enumerate() {
        let bg = if idx == 0 {
            NONE_SWATCH_BG.to_string()
        } else {
            format!(
                "rgba({},{},{},{:.2})",
                (color.r * 255.0) as u8,
                (color.g * 255.0) as u8,
                (color.b * 255.0) as u8,
                color.a
            )
        };
        css.push_str(&format!(
            ".swatch-chip.fill-swatch-{idx}, button.fill-swatch-{idx} {{ background: {bg}; }}\n"
        ));
    }
    for (idx, style) in crate::annotations::BeautifyStyle::ALL.iter().enumerate() {
        let bg = if *style == crate::annotations::BeautifyStyle::None {
            NONE_SWATCH_BG.to_string()
        } else {
            let (c1, c2) = style.gradient_stops();
            format!(
                "linear-gradient(135deg, rgb({},{},{}), rgb({},{},{}))",
                (c1.0 * 255.0) as u8,
                (c1.1 * 255.0) as u8,
                (c1.2 * 255.0) as u8,
                (c2.0 * 255.0) as u8,
                (c2.1 * 255.0) as u8,
                (c2.2 * 255.0) as u8
            )
        };
        css.push_str(&format!(
            ".swatch-chip.frame-swatch-{idx}, button.frame-swatch-{idx} {{ background: {bg}; }}\n"
        ));
    }
    provider.load_from_string(&css);

    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// Creates an `adw::Toast` with Pango markup characters safely escaped.
pub fn plain_toast(message: &str) -> adw::Toast {
    adw::Toast::new(&gtk4::glib::markup_escape_text(message))
}

/// Briefly morphs a copy button to an emerald checkmark icon + glow for 900 ms.
pub fn flash_copy_feedback(
    btn: &gtk4::Button,
    flash_gen: &Rc<Cell<u64>>,
    normal_icon: &'static str,
    pixel_size: i32,
) {
    let next = flash_gen.get().wrapping_add(1);
    flash_gen.set(next);
    btn.add_css_class("copy-success-flash");
    btn.set_child(Some(&icons::icon_image("jas-apply", pixel_size)));

    let btn_restore = btn.clone();
    let gen_restore = Rc::clone(flash_gen);
    glib::timeout_add_local_once(std::time::Duration::from_millis(900), move || {
        if gen_restore.get() == next {
            btn_restore.remove_css_class("copy-success-flash");
            btn_restore.set_child(Some(&icons::icon_image(normal_icon, pixel_size)));
        }
    });
}

const PERMISSION_WINDOW_NAME: &str = "veloshot-permission-window";

fn restore_parent_or_main_window(state: &AppState, parent: Option<&gtk4::Window>) {
    if let Some(win) = parent {
        win.set_visible(true);
    } else if state.app.active_window().is_none() {
        main_window::open_main_window(state.clone());
    }
}

fn show_permission_action_buttons(
    action_slot: &gtk4::Box,
    perm_win: &adw::Window,
    state: &AppState,
    parent_to_hide: &Option<gtk4::Window>,
    on_retry: Rc<dyn Fn()>,
) {
    while let Some(child) = action_slot.first_child() {
        action_slot.remove(&child);
    }
    let btn_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::Center)
        .build();

    let retry_btn = gtk4::Button::builder()
        .label(tr("Erneut versuchen", "Try again"))
        .css_classes(["suggested-action", "pill"])
        .build();
    retry_btn.connect_clicked(move |_| {
        on_retry();
    });

    let close_btn = gtk4::Button::builder()
        .label(tr("Schließen", "Close"))
        .css_classes(["pill"])
        .build();
    let perm_win_close = perm_win.clone();
    let state_close = state.clone();
    let parent_close = parent_to_hide.clone();
    close_btn.connect_clicked(move |_| {
        perm_win_close.close();
        restore_parent_or_main_window(&state_close, parent_close.as_ref());
    });

    btn_box.append(&retry_btn);
    btn_box.append(&close_btn);
    action_slot.append(&btn_box);
}

/// Briefly focuses a small VeloShot window so GNOME Shell permits the portal's one-time
/// screenshot permission dialog ("Only the focused app is allowed to show a system access dialog"),
/// then closes it and takes a clean silent fullscreen capture.
fn request_screenshot_permission_and_capture(
    state: AppState,
    parent_to_hide: Option<gtk4::Window>,
    capture_fullscreen: bool,
) {
    if let Some(existing) = state
        .app
        .windows()
        .into_iter()
        .find(|w| w.widget_name() == PERMISSION_WINDOW_NAME)
    {
        existing.present();
        return;
    }

    let icon = gtk4::Image::builder()
        .icon_name(APP_ID)
        .pixel_size(64)
        .margin_bottom(4)
        .build();
    let ask_title = tr(
        "Screenshot-Berechtigung erforderlich",
        "Screenshot Permission Required",
    );
    let ask_desc = tr(
        "Bitte im Systemdialog einmalig „Erlauben“ wählen, damit VeloShot Screenshots direkt aufnehmen kann.",
        "Please choose \"Allow\" once in the system dialog so VeloShot can capture screenshots directly.",
    );
    let denied_title = tr(
        "Screenshot-Berechtigung verweigert",
        "Screenshot Permission Denied",
    );
    let denied_desc = tr(
        "VeloShot darf derzeit keine Screenshots aufnehmen. Bitte in den GNOME-Einstellungen → Apps → VeloShot → Screenshots aktivieren und erneut versuchen.",
        "VeloShot is currently not allowed to take screenshots. Please enable Screenshots in GNOME Settings → Apps → VeloShot and try again.",
    );

    let title_lbl = gtk4::Label::builder()
        .label(ask_title)
        .css_classes(["title-2"])
        .wrap(true)
        .justify(gtk4::Justification::Center)
        .build();
    let desc_lbl = gtk4::Label::builder()
        .label(ask_desc)
        .css_classes(["dim-label"])
        .wrap(true)
        .max_width_chars(44)
        .justify(gtk4::Justification::Center)
        .build();
    let action_slot = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .halign(gtk4::Align::Center)
        .margin_top(8)
        .build();
    let spinner = gtk4::Spinner::builder().spinning(true).build();
    action_slot.append(&spinner);

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(24)
        .margin_start(28)
        .margin_end(28)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .build();
    body.append(&icon);
    body.append(&title_lbl);
    body.append(&desc_lbl);
    body.append(&action_slot);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content.append(&adw::HeaderBar::new());
    content.append(&body);

    let perm_win = adw::Window::builder()
        .application(&state.app)
        .name(PERMISSION_WINDOW_NAME)
        .title(tr(
            "Screenshot-Berechtigung — VeloShot",
            "Screenshot Permission — VeloShot",
        ))
        .default_width(440)
        .resizable(false)
        .content(&content)
        .build();
    let esc_ctrl = gtk4::EventControllerKey::new();
    let perm_win_esc = perm_win.clone();
    esc_ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            perm_win_esc.close();
            return gtk4::glib::Propagation::Stop;
        }
        gtk4::glib::Propagation::Proceed
    });
    perm_win.add_controller(esc_ctrl);
    perm_win.present();

    type RetrySlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let attempt_fn: RetrySlot = Rc::new(RefCell::new(None));
    {
        let attempt_slot = Rc::clone(&attempt_fn);
        let perm_win_ref = perm_win.clone();
        let state_ref = state.clone();
        let parent_ref = parent_to_hide.clone();
        let title_ref = title_lbl.clone();
        let desc_ref = desc_lbl.clone();
        let slot_ref = action_slot.clone();
        let run_attempt: Rc<dyn Fn()> = Rc::new(move || {
            title_ref.set_label(ask_title);
            desc_ref.set_label(ask_desc);
            while let Some(child) = slot_ref.first_child() {
                slot_ref.remove(&child);
            }
            slot_ref.append(&gtk4::Spinner::builder().spinning(true).build());

            let perm_win_async = perm_win_ref.clone();
            let state_async = state_ref.clone();
            let parent_async = parent_ref.clone();
            let title_async = title_ref.clone();
            let desc_async = desc_ref.clone();
            let slot_async = slot_ref.clone();
            let attempt_retry = Rc::clone(&attempt_slot);

            gtk4::glib::MainContext::default().spawn_local(async move {
                let identifier = ashpd::WindowIdentifier::from_native(&perm_win_async).await;
                let res = crate::capture::run_with_tokio(
                    crate::capture::capture_fullscreen_with_identifier_async(identifier),
                )
                .await;

                match res {
                    Ok(first_img) => {
                        perm_win_async.close();
                        // Permission is now granted & stored; wait for perm_win to unmap and grab a clean frame
                        gtk4::glib::timeout_future(std::time::Duration::from_millis(160)).await;
                        let clean_rx = crate::capture::spawn_capture_async();
                        let img = match clean_rx.recv().await {
                            Ok(Ok(clean)) => clean,
                            _ => first_img,
                        };
                        if capture_fullscreen {
                            handle_captured_region(state_async, img);
                        } else {
                            overlay::open_region_overlay(state_async, img);
                        }
                    }
                    Err(CaptureError::Cancelled) => {
                        perm_win_async.close();
                        if let Some(win) = &parent_async {
                            win.set_visible(true);
                        }
                    }
                    Err(err) => {
                        crate::logging::log_warn("Aufnahme", &err.to_string());
                        title_async.set_label(denied_title);
                        desc_async.set_label(denied_desc);
                        if let Some(retry_cb) = attempt_retry.borrow().as_ref().map(Rc::clone) {
                            show_permission_action_buttons(
                                &slot_async,
                                &perm_win_async,
                                &state_async,
                                &parent_async,
                                retry_cb,
                            );
                        }
                        perm_win_async.present();
                    }
                }
            });
        });
        *attempt_fn.borrow_mut() = Some(run_attempt);
    }

    let perm_win_wait = perm_win.clone();
    let attempt_start = Rc::clone(&attempt_fn);
    gtk4::glib::MainContext::default().spawn_local(async move {
        for _ in 0..30 {
            if perm_win_wait.is_active() || !perm_win_wait.is_visible() {
                break;
            }
            gtk4::glib::timeout_future(std::time::Duration::from_millis(50)).await;
        }
        if !perm_win_wait.is_visible() {
            return;
        }
        if perm_win_wait.is_active() {
            if let Some(start_cb) = attempt_start.borrow().as_ref() {
                start_cb();
            }
        } else {
            crate::logging::log_warn(
                "Aufnahme",
                "Permission window did not receive compositor focus within 1500ms; waiting for user click",
            );
            title_lbl.set_label(ask_title);
            desc_lbl.set_label(ask_desc);
            if let Some(retry_cb) = attempt_start.borrow().as_ref().map(Rc::clone) {
                show_permission_action_buttons(
                    &action_slot,
                    &perm_win_wait,
                    &state,
                    &parent_to_hide,
                    retry_cb,
                );
            }
        }
    });
}

/// Cancels any active delayed-capture countdown, hides its pill, and clears the tray badge.
pub fn cancel_active_countdown(state: &AppState) {
    if let Some(active) = state.active_countdown.borrow_mut().take() {
        active.cancelled.set(true);
        active.programmatic_close.set(true);
        if let Some(win) = active.window {
            win.close();
        }
    }
    state.tray.borrow().set_countdown(None);
}

async fn execute_portal_capture_and_route(
    state: AppState,
    parent_to_hide: Option<gtk4::Window>,
    capture_fullscreen: bool,
    activation_token: Option<String>,
) {
    let rx = crate::capture::spawn_capture_async();
    let result = rx.recv().await;
    match result {
        Ok(Ok(full_img)) => {
            if capture_fullscreen {
                handle_captured_region(state, full_img);
            } else {
                overlay::open_region_overlay_with_token(state, full_img, activation_token);
            }
        }
        Ok(Err(CaptureError::PermissionRequired(msg))) => {
            crate::logging::log_warn(
                "Aufnahme",
                &format!(
                    "Initial silent capture rejected ({msg}); opening focused permission window"
                ),
            );
            request_screenshot_permission_and_capture(state, parent_to_hide, capture_fullscreen);
        }
        Ok(Err(CaptureError::Cancelled)) => {
            if let Some(win) = &parent_to_hide {
                win.set_visible(true);
            }
        }
        Ok(Err(err)) => {
            crate::logging::log_warn("Aufnahme", &err.to_string());
            restore_parent_or_main_window(&state, parent_to_hide.as_ref());
        }
        Err(_) => {
            crate::logging::log_warn("Aufnahme", "Capture worker channel closed unexpectedly");
            restore_parent_or_main_window(&state, parent_to_hide.as_ref());
        }
    }
}

/// Starts an interactive capture flow and executes the configured post-capture action.
pub fn trigger_capture_flow(state: AppState, parent_to_hide: Option<gtk4::Window>) {
    trigger_capture_flow_with_token(state, parent_to_hide, None);
}

/// Starts an interactive capture flow, optionally preserving a Wayland activation token
/// so the resulting overlay window is raised cleanly above active windows.
pub fn trigger_capture_flow_with_token(
    state: AppState,
    parent_to_hide: Option<gtk4::Window>,
    activation_token: Option<String>,
) {
    cancel_active_countdown(&state);
    close_active_overlay(&state);
    if let Some(win) = &parent_to_hide {
        win.set_visible(false);
    }

    gtk4::glib::MainContext::default().spawn_local(async move {
        // Short yield so a hidden parent window finishes unmapping before portal grabs screen
        if parent_to_hide.is_some() {
            gtk4::glib::timeout_future(std::time::Duration::from_millis(120)).await;
        }
        execute_portal_capture_and_route(state, parent_to_hide, false, activation_token).await;
    });
}

/// Starts an interactive portal capture (used for Wayland window selection).
pub fn trigger_interactive_capture(state: AppState) {
    gtk4::glib::MainContext::default().spawn_local(async move {
        let identifier = if let Some(win) = state.app.active_window() {
            ashpd::WindowIdentifier::from_native(&win).await
        } else {
            None
        };
        gtk4::glib::timeout_future(std::time::Duration::from_millis(120)).await;
        match crate::capture::run_with_tokio(
            crate::capture::capture_interactive_with_identifier_async(identifier),
        )
        .await
        {
            Ok(img) => handle_captured_region(state, img),
            Err(err) => {
                crate::logging::log_warn("Fenster-Aufnahme", &err.to_string());
                eprintln!("Fenster-Aufnahme abgebrochen/fehlgeschlagen: {err}");
            }
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct CountdownBeatFrame {
    scale: f64,
    alpha: f64,
    ring_progress: f64,
}

/// Computes the visual scale, opacity, and circular arc progress for one 1-second countdown beat.
/// Starts large (`1.0x`) and shrinks smoothly down to `0.40x` across `progress` in `0.0..=1.0`.
fn compute_countdown_beat_frame(progress: f64) -> CountdownBeatFrame {
    let p = progress.clamp(0.0, 1.0);
    let smooth = p * p * (3.0 - 2.0 * p);
    let scale = 1.0 - 0.60 * smooth;
    let fade = ((p - 0.25) / 0.75).clamp(0.0, 1.0);
    let alpha = 1.0 - 0.82 * (fade * fade);
    let ring_progress = 1.0 - p;
    CountdownBeatFrame {
        scale,
        alpha,
        ring_progress,
    }
}

/// Runs a live, cancelable countdown (`delay_secs`) with a large shrinking top-right digit HUD
/// and tray badge, then captures.
pub fn trigger_delayed_capture(
    state: AppState,
    delay_secs: u64,
    parent_to_hide: Option<gtk4::Window>,
    fullscreen_override: Option<bool>,
) {
    cancel_active_countdown(&state);
    if let Some(win) = &parent_to_hide {
        win.set_visible(false);
    }

    let capture_fullscreen = fullscreen_override.unwrap_or_else(|| {
        state.config.borrow().delayed_capture_mode == DelayedCaptureMode::Fullscreen
    });

    if delay_secs == 0 {
        gtk4::glib::MainContext::default().spawn_local(async move {
            if parent_to_hide.is_some() {
                gtk4::glib::timeout_future(std::time::Duration::from_millis(120)).await;
            }
            execute_portal_capture_and_route(state, parent_to_hide, capture_fullscreen, None).await;
        });
        return;
    }

    let cancelled = Rc::new(Cell::new(false));
    let programmatic_close = Rc::new(Cell::new(false));
    let beat_state = Rc::new(Cell::new((delay_secs, Instant::now())));

    let digit_area = gtk4::DrawingArea::builder()
        .content_width(200)
        .content_height(200)
        .halign(gtk4::Align::Center)
        .can_target(false)
        .build();

    let beat_draw = Rc::clone(&beat_state);
    digit_area.set_draw_func(move |_, cr, w, h| {
        let (remaining, started_at) = beat_draw.get();
        let p = started_at.elapsed().as_secs_f64().clamp(0.0, 1.0);
        let frame = compute_countdown_beat_frame(p);

        let _ = cr.save();
        cr.translate(f64::from(w) * 0.5, f64::from(h) * 0.5);
        cr.scale(frame.scale, frame.scale);

        // Soft radial dark halo so digits stay legible over light or dark windows without boxing.
        let halo = cairo::RadialGradient::new(0.0, 0.0, 18.0, 0.0, 0.0, 88.0);
        halo.add_color_stop_rgba(
            0.0,
            14.0 / 255.0,
            16.0 / 255.0,
            22.0 / 255.0,
            0.76 * frame.alpha,
        );
        halo.add_color_stop_rgba(
            0.62,
            14.0 / 255.0,
            16.0 / 255.0,
            22.0 / 255.0,
            0.44 * frame.alpha,
        );
        halo.add_color_stop_rgba(1.0, 14.0 / 255.0, 16.0 / 255.0, 22.0 / 255.0, 0.0);
        if cr.set_source(&halo).is_ok() {
            cr.arc(0.0, 0.0, 88.0, 0.0, TAU);
            let _ = cr.fill();
        }

        // Circular progress ring (faint track + draining amber/crimson arc).
        let ring_r = 74.0;
        cr.set_line_width(6.5);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.14 * frame.alpha);
        cr.arc(0.0, 0.0, ring_r, 0.0, TAU);
        let _ = cr.stroke();

        if frame.ring_progress > 0.005 {
            if remaining <= 1 {
                cr.set_source_rgba(0.94, 0.24, 0.24, 0.98 * frame.alpha);
            } else {
                cr.set_source_rgba(1.0, 0.60, 0.24, 0.95 * frame.alpha);
            }
            cr.arc(
                0.0,
                0.0,
                ring_r,
                -FRAC_PI_2,
                -FRAC_PI_2 + TAU * frame.ring_progress,
            );
            let _ = cr.stroke();
        }

        // Huge bold digit centered inside the ring.
        let text = remaining.to_string();
        let font_size = if remaining >= 10 { 84.0 } else { 116.0 };
        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
        cr.set_font_size(font_size);
        if let Ok(ext) = cr.text_extents(&text) {
            let tx = -(ext.x_bearing() + ext.width() * 0.5);
            let ty = -(ext.y_bearing() + ext.height() * 0.5);
            cr.move_to(tx, ty);
            cr.text_path(&text);
            cr.set_source_rgba(10.0 / 255.0, 12.0 / 255.0, 18.0 / 255.0, 0.88 * frame.alpha);
            cr.set_line_width(7.0);
            cr.set_line_join(cairo::LineJoin::Round);
            let _ = cr.stroke_preserve();
            cr.set_source_rgba(1.0, 1.0, 1.0, frame.alpha);
            let _ = cr.fill();
        }

        let _ = cr.restore();
    });

    let cancel_btn = gtk4::Button::builder()
        .label(tr("Abbrechen", "Cancel"))
        .tooltip_text("Esc")
        .css_classes(["countdown-cancel-chip"])
        .halign(gtk4::Align::Center)
        .build();

    let corner_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .halign(gtk4::Align::End)
        .valign(gtk4::Align::Start)
        .margin_top(28)
        .margin_end(36)
        .build();
    corner_box.append(&digit_area);
    corner_box.append(&cancel_btn);

    let hud_root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .hexpand(true)
        .vexpand(true)
        .build();
    hud_root.append(&corner_box);

    let countdown_win = gtk4::Window::builder()
        .application(&state.app)
        .title(tr("Countdown — VeloShot", "Countdown — VeloShot"))
        .decorated(false)
        .maximized(true)
        .css_classes(["overlay-window"])
        .child(&hud_root)
        .build();

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct InputRect(i32, i32, i32, i32);

    let last_input_rect: Rc<Cell<Option<InputRect>>> = Rc::new(Cell::new(None));
    let cancel_tick = Rc::clone(&cancelled);
    let prog_tick = Rc::clone(&programmatic_close);
    let win_tick = countdown_win.clone();
    let btn_tick = cancel_btn.clone();
    digit_area.add_tick_callback(move |area, _| {
        if cancel_tick.get() || prog_tick.get() {
            return glib::ControlFlow::Break;
        }
        if let Some(surface) = win_tick.surface() {
            let next_rect = btn_tick.compute_bounds(&win_tick).and_then(|b| {
                let rw = b.width().ceil() as i32;
                let rh = b.height().ceil() as i32;
                if rw > 0 && rh > 0 {
                    Some(InputRect(
                        b.x().floor() as i32,
                        b.y().floor() as i32,
                        rw,
                        rh,
                    ))
                } else {
                    None
                }
            });
            if last_input_rect.get() != next_rect {
                last_input_rect.set(next_rect);
                let region = cairo::Region::create();
                if let Some(InputRect(rx, ry, rw, rh)) = next_rect {
                    let _ = region.union_rectangle(&cairo::RectangleInt::new(rx, ry, rw, rh));
                }
                surface.set_input_region(&region);
            }
        }
        area.queue_draw();
        glib::ControlFlow::Continue
    });

    let state_btn = state.clone();
    cancel_btn.connect_clicked(move |_| {
        cancel_active_countdown(&state_btn);
    });

    let esc_ctrl = gtk4::EventControllerKey::new();
    let state_esc = state.clone();
    esc_ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            cancel_active_countdown(&state_esc);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    countdown_win.add_controller(esc_ctrl);

    let cancel_close = Rc::clone(&cancelled);
    let prog_close = Rc::clone(&programmatic_close);
    let state_close = state.clone();
    countdown_win.connect_close_request(move |_| {
        if !prog_close.get() {
            cancel_close.set(true);
            state_close.tray.borrow().set_countdown(None);
            state_close.active_countdown.borrow_mut().take();
        }
        glib::Propagation::Proceed
    });

    *state.active_countdown.borrow_mut() = Some(ActiveCountdown {
        cancelled: Rc::clone(&cancelled),
        programmatic_close: Rc::clone(&programmatic_close),
        window: Some(countdown_win.clone()),
    });

    // Present once at start — never re-focus on ticks so menus/hover states remain undisturbed.
    countdown_win.present();

    gtk4::glib::MainContext::default().spawn_local(async move {
        for remaining in (1..=delay_secs).rev() {
            if cancelled.get() {
                break;
            }
            beat_state.set((remaining, Instant::now()));
            digit_area.queue_draw();
            state.tray.borrow().set_countdown(Some(remaining));

            for _ in 0..10 {
                if cancelled.get() {
                    break;
                }
                gtk4::glib::timeout_future(std::time::Duration::from_millis(100)).await;
            }
        }

        state.tray.borrow().set_countdown(None);
        state.active_countdown.borrow_mut().take();
        programmatic_close.set(true);
        countdown_win.close();

        if cancelled.get() {
            if let Some(win) = &parent_to_hide {
                win.set_visible(true);
            }
            return;
        }

        // Allow GNOME Mutter to unmap the countdown HUD cleanly before capturing.
        gtk4::glib::timeout_future(std::time::Duration::from_millis(180)).await;
        if cancelled.get() {
            if let Some(win) = &parent_to_hide {
                win.set_visible(true);
            }
            return;
        }

        execute_portal_capture_and_route(state, parent_to_hide, capture_fullscreen, None).await;
    });
}

/// Handles a freshly cropped screenshot: saves to history, optionally copies, and routes UI.
pub fn handle_captured_region(state: AppState, cropped: image::RgbaImage) {
    let cfg = state.config.borrow().clone();
    if cfg.auto_copy_clipboard
        && let Err(err) = crate::clipboard::copy_rgba_to_clipboard(&cropped)
    {
        eprintln!("Zwischenablage-Fehler: {err}");
    }

    let item: Option<HistoryItem> = match state.store.add_image(&cropped, cfg.max_history) {
        Ok(item) => Some(item),
        Err(err) => {
            eprintln!("Historie konnte nicht gespeichert werden: {err}");
            None
        }
    };

    match cfg.after_capture {
        AfterCaptureAction::OpenEditor => {
            editor::open_editor(state, cropped, item);
        }
        AfterCaptureAction::OpenCarousel => {
            carousel::open_carousel(state);
        }
        AfterCaptureAction::CopyOnly => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_beat_frame_shrinks_and_drains_monotonically() {
        let start = compute_countdown_beat_frame(0.0);
        let mid = compute_countdown_beat_frame(0.5);
        let end = compute_countdown_beat_frame(1.0);

        assert!((start.scale - 1.0).abs() < 1e-6);
        assert!((mid.scale - 0.70).abs() < 1e-6);
        assert!((end.scale - 0.40).abs() < 1e-6);
        assert!(start.scale > mid.scale && mid.scale > end.scale);

        assert!((start.alpha - 1.0).abs() < 1e-6);
        assert!(mid.alpha < start.alpha && end.alpha < mid.alpha);
        assert!((end.alpha - 0.18).abs() < 1e-6);

        assert!((start.ring_progress - 1.0).abs() < 1e-6);
        assert!((mid.ring_progress - 0.5).abs() < 1e-6);
        assert!(end.ring_progress.abs() < 1e-6);

        assert_eq!(compute_countdown_beat_frame(-0.5), start);
        assert_eq!(compute_countdown_beat_frame(1.5), end);
    }
}
