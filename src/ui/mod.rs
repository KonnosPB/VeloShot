//! GTK4 + Libadwaita UI components for VeloShot.

pub mod carousel;
pub mod editor;
pub mod icons;
pub mod main_window;
pub mod overlay;
pub mod preferences;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::{
    CssProvider, STYLE_PROVIDER_PRIORITY_APPLICATION, gdk, glib,
    prelude::{BoxExt, ButtonExt, GtkApplicationExt, GtkWindowExt, WidgetExt},
};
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

/// Shared runtime state passed across windows inside the single-instance GTK application.
#[derive(Clone)]
pub struct AppState {
    pub app: adw::Application,
    pub config: Rc<RefCell<AppConfig>>,
    pub store: HistoryStore,
    pub tray: Rc<RefCell<TrayController>>,
    pub active_countdown: Rc<RefCell<Option<ActiveCountdown>>>,
}

impl AppState {
    pub fn new(app: adw::Application) -> Self {
        Self {
            app,
            config: Rc::new(RefCell::new(AppConfig::load())),
            store: HistoryStore::new_default(),
            tray: Rc::new(RefCell::new(TrayController::noop())),
            active_countdown: Rc::new(RefCell::new(None)),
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
            background-color: rgba(0, 0, 0, 0.60);
            transition: background-color 220ms ease;
        }
        .carousel-dock {
            background-color: #1c1c22;
            border: 1px solid rgba(255, 255, 255, 0.14);
            border-radius: 18px;
            box-shadow: 0 12px 36px rgba(0, 0, 0, 0.45);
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
            box-shadow: 0 16px 48px rgba(0, 0, 0, 0.55);
            padding: 14px;
        }
        .carousel-date {
            font-size: 22px;
            font-weight: 700;
            color: #ffffff;
            letter-spacing: 0.3px;
            font-variant-numeric: tabular-nums;
        }
        button.color-swatch {
            min-width: 22px;
            min-height: 22px;
            padding: 0;
            border-radius: 999px;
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
            background-color: #1c1c20;
        }
        .capture-toolbar {
            background-color: rgba(20, 22, 28, 0.84);
            border: 1px solid rgba(255, 255, 255, 0.16);
            border-radius: 18px;
            box-shadow: 0 10px 30px rgba(0, 0, 0, 0.50);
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
            transition: background-color 140ms ease, transform 140ms cubic-bezier(0.2, 0.8, 0.2, 1);
        }
        .capture-toolbar button:hover {
            transform: translateY(-1px) scale(1.05);
        }
        .capture-toolbar button:active {
            transform: scale(0.95);
        }
        button.tool-icon-btn,
        togglebutton.tool-icon-btn {
            min-width: 44px;
            min-height: 42px;
            padding: 6px 8px;
            transition: background-color 140ms ease, transform 120ms ease;
        }
        .tool-icon-btn.tool-size-small,
        .linked > .tool-icon-btn.tool-size-small {
            min-width: 30px;
            min-height: 30px;
            padding: 3px 5px;
        }
        .tool-icon-btn.tool-size-medium,
        .linked > .tool-icon-btn.tool-size-medium {
            min-width: 44px;
            min-height: 42px;
            padding: 6px 8px;
        }
        .tool-icon-btn.tool-size-large,
        .linked > .tool-icon-btn.tool-size-large {
            min-width: 60px;
            min-height: 56px;
            padding: 10px 12px;
        }
        .editor-bar-btn.tool-size-small,
        .linked > .editor-bar-btn.tool-size-small {
            min-width: 28px;
            min-height: 28px;
            padding: 3px 5px;
        }
        .editor-bar-btn.tool-size-medium,
        .linked > .editor-bar-btn.tool-size-medium {
            min-width: 36px;
            min-height: 36px;
            padding: 5px 8px;
        }
        .editor-bar-btn.tool-size-large,
        .linked > .editor-bar-btn.tool-size-large {
            min-width: 48px;
            min-height: 46px;
            padding: 8px 11px;
        }
        button.tool-icon-btn:hover {
            transform: scale(1.06);
        }
        button.tool-icon-btn:active {
            transform: scale(0.95);
        }
        .editor-sidebar {
            transition: opacity 200ms ease, transform 220ms cubic-bezier(0.16, 1.0, 0.3, 1.0);
        }
        .editor-sidebar.entering-left {
            opacity: 0.0;
            transform: translateX(-18px);
        }
        .countdown-pill {
            background-color: rgba(20, 22, 28, 0.90);
            border: 1px solid rgba(255, 255, 255, 0.16);
            border-radius: 18px;
            box-shadow: 0 10px 30px rgba(0, 0, 0, 0.50);
            color: #f3f4f6;
            padding: 14px 20px;
        }
        .countdown-digits {
            font-size: 32px;
            font-weight: 800;
            font-variant-numeric: tabular-nums;
            color: #6ea8fe;
        }
        .countdown-subtitle {
            font-size: 13px;
            color: rgba(243, 244, 246, 0.85);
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

const PERMISSION_WINDOW_NAME: &str = "veloshot-permission-window";

/// Briefly focuses a small VeloShot window so GNOME Shell permits the portal's one-time
/// screenshot permission dialog ("Only the focused app is allowed to show a system access dialog"),
/// then closes it and takes a clean silent fullscreen capture.
fn request_screenshot_permission_and_capture(
    state: AppState,
    parent_to_hide: Option<gtk4::Window>,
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
    let title_lbl = gtk4::Label::builder()
        .label(tr(
            "Screenshot-Berechtigung erforderlich",
            "Screenshot Permission Required",
        ))
        .css_classes(["title-2"])
        .wrap(true)
        .justify(gtk4::Justification::Center)
        .build();
    let desc_lbl = gtk4::Label::builder()
        .label(tr(
            "Bitte im Systemdialog einmalig „Erlauben“ wählen, damit VeloShot Screenshots direkt aufnehmen kann.",
            "Please choose \"Allow\" once in the system dialog so VeloShot can capture screenshots directly.",
        ))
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

    gtk4::glib::MainContext::default().spawn_local(async move {
        // Give Wayland / GNOME Shell a brief moment to focus perm_win before requesting portal access
        gtk4::glib::timeout_future(std::time::Duration::from_millis(220)).await;
        let rx = crate::capture::spawn_capture_async();
        let res = rx.recv().await;

        match res {
            Ok(Ok(first_img)) => {
                perm_win.close();
                // Permission is now granted & stored; wait for perm_win to unmap and grab a clean frame
                gtk4::glib::timeout_future(std::time::Duration::from_millis(160)).await;
                let clean_rx = crate::capture::spawn_capture_async();
                let img = match clean_rx.recv().await {
                    Ok(Ok(clean)) => clean,
                    _ => first_img,
                };
                overlay::open_region_overlay(state, img);
            }
            Ok(Err(CaptureError::PermissionRequired(msg))) => {
                crate::logging::log_warn("Aufnahme", &msg);
                title_lbl.set_label(tr(
                    "Screenshot-Berechtigung verweigert",
                    "Screenshot Permission Denied",
                ));
                desc_lbl.set_label(tr(
                    "VeloShot darf derzeit keine Screenshots aufnehmen. Bitte in den GNOME-Einstellungen → Apps → VeloShot → Screenshots aktivieren und erneut versuchen.",
                    "VeloShot is currently not allowed to take screenshots. Please enable Screenshots in GNOME Settings → Apps → VeloShot and try again.",
                ));
                while let Some(child) = action_slot.first_child() {
                    action_slot.remove(&child);
                }
                let close_btn = gtk4::Button::builder()
                    .label(tr("Schließen", "Close"))
                    .halign(gtk4::Align::Center)
                    .css_classes(["suggested-action", "pill"])
                    .build();
                let perm_win_close = perm_win.clone();
                let parent_restore = parent_to_hide.clone();
                close_btn.connect_clicked(move |_| {
                    perm_win_close.close();
                    if let Some(win) = &parent_restore {
                        win.set_visible(true);
                    }
                });
                action_slot.append(&close_btn);
                perm_win.present();
            }
            Ok(Err(CaptureError::Cancelled)) => {
                perm_win.close();
                if let Some(win) = &parent_to_hide {
                    win.set_visible(true);
                }
            }
            Ok(Err(err)) => {
                perm_win.close();
                if let Some(win) = &parent_to_hide {
                    win.set_visible(true);
                }
                crate::logging::log_warn("Aufnahme", &err.to_string());
            }
            Err(_) => {
                perm_win.close();
                if let Some(win) = &parent_to_hide {
                    win.set_visible(true);
                }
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
) {
    let rx = crate::capture::spawn_capture_async();
    let result = rx.recv().await;
    match result {
        Ok(Ok(full_img)) => {
            if capture_fullscreen {
                handle_captured_region(state, full_img);
            } else {
                overlay::open_region_overlay(state, full_img);
            }
        }
        Ok(Err(CaptureError::PermissionRequired(_))) => {
            request_screenshot_permission_and_capture(state, parent_to_hide);
        }
        Ok(Err(CaptureError::Cancelled)) => {
            if let Some(win) = &parent_to_hide {
                win.set_visible(true);
            }
        }
        Ok(Err(err)) => {
            if let Some(win) = &parent_to_hide {
                win.set_visible(true);
            }
            crate::logging::log_warn("Aufnahme", &err.to_string());
        }
        Err(_) => {
            if let Some(win) = &parent_to_hide {
                win.set_visible(true);
            }
        }
    }
}

/// Starts an interactive capture flow and executes the configured post-capture action.
pub fn trigger_capture_flow(state: AppState, parent_to_hide: Option<gtk4::Window>) {
    cancel_active_countdown(&state);
    if let Some(win) = &parent_to_hide {
        win.set_visible(false);
    }

    gtk4::glib::MainContext::default().spawn_local(async move {
        // Short yield so a hidden parent window finishes unmapping before portal grabs screen
        if parent_to_hide.is_some() {
            gtk4::glib::timeout_future(std::time::Duration::from_millis(120)).await;
        }
        execute_portal_capture_and_route(state, parent_to_hide, false).await;
    });
}

/// Starts an interactive portal capture (used for Wayland window selection).
pub fn trigger_interactive_capture(state: AppState) {
    let rx = crate::capture::spawn_interactive_capture_async();
    gtk4::glib::MainContext::default().spawn_local(async move {
        gtk4::glib::timeout_future(std::time::Duration::from_millis(120)).await;
        match rx.recv().await {
            Ok(Ok(img)) => handle_captured_region(state, img),
            Ok(Err(err)) => eprintln!("Fenster-Aufnahme abgebrochen/fehlgeschlagen: {err}"),
            Err(_) => {}
        }
    });
}

/// Runs a live, cancelable countdown (`delay_secs`) with tray badge + floating pill, then captures.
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
            execute_portal_capture_and_route(state, parent_to_hide, capture_fullscreen).await;
        });
        return;
    }

    let cancelled = Rc::new(Cell::new(false));
    let programmatic_close = Rc::new(Cell::new(false));

    let digits_lbl = gtk4::Label::builder()
        .label(delay_secs.to_string())
        .css_classes(["countdown-digits"])
        .width_chars(2)
        .xalign(0.5)
        .build();
    let sub_lbl = gtk4::Label::builder()
        .label(
            tr("Aufnahme in {secs} s", "Capturing in {secs} s")
                .replace("{secs}", &delay_secs.to_string()),
        )
        .css_classes(["countdown-subtitle"])
        .xalign(0.0)
        .build();

    let text_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .valign(gtk4::Align::Center)
        .build();
    text_col.append(&sub_lbl);

    let cancel_btn = gtk4::Button::builder()
        .label(tr("Abbrechen", "Cancel"))
        .css_classes(["destructive-action", "pill"])
        .valign(gtk4::Align::Center)
        .build();

    let pill = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(14)
        .valign(gtk4::Align::Center)
        .css_classes(["countdown-pill"])
        .build();
    pill.append(&icons::icon_image("jas-timer", 28));
    pill.append(&digits_lbl);
    pill.append(&text_col);
    pill.append(&cancel_btn);

    let countdown_win = gtk4::Window::builder()
        .application(&state.app)
        .title(tr("Countdown — VeloShot", "Countdown — VeloShot"))
        .decorated(false)
        .resizable(false)
        .css_classes(["overlay-window"])
        .child(&pill)
        .build();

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
            digits_lbl.set_text(&remaining.to_string());
            sub_lbl.set_text(
                &tr("Aufnahme in {secs} s", "Capturing in {secs} s")
                    .replace("{secs}", &remaining.to_string()),
            );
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

        // Allow GNOME Mutter to unmap the countdown pill cleanly before capturing.
        gtk4::glib::timeout_future(std::time::Duration::from_millis(180)).await;
        if cancelled.get() {
            if let Some(win) = &parent_to_hide {
                win.set_visible(true);
            }
            return;
        }

        execute_portal_capture_and_route(state, parent_to_hide, capture_fullscreen).await;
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
