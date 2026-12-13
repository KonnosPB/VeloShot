//! Clean GNOME Adwaita hub window for quick capture, carousel launch, and settings.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;

use crate::config::{APP_ID, DelayedCaptureMode};
use crate::i18n::tr;
use crate::ui::{
    AppState, carousel, icons, preferences, trigger_capture_flow, trigger_delayed_capture,
};

fn format_delayed_label(secs: u64) -> String {
    tr("Verzögert ({secs} s)", "Delayed ({secs} s)").replace("{secs}", &secs.to_string())
}

/// Opens (or focuses) the main application window.
pub fn open_main_window(state: AppState) {
    let header = adw::HeaderBar::new();
    header.add_css_class("editor-headerbar");
    let prefs_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-settings", 20))
        .css_classes(["editor-bar-btn", "tool-size-medium"])
        .tooltip_text(tr("Einstellungen", "Preferences"))
        .build();
    header.pack_end(&prefs_btn);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.append(&header);

    let status_page = adw::StatusPage::builder()
        .icon_name(APP_ID)
        .title("VeloShot")
        .description(tr(
            "Schnelles Wayland-Screenshot-Tool mit Lupe, Verlaufs-Karussell und Annotations-Editor.",
            "Fast Wayland screenshot tool with live loupe, carousel history, and annotation editor.",
        ))
        .vexpand(true)
        .build();

    let action_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .halign(gtk4::Align::Center)
        .margin_bottom(16)
        .build();

    let btn_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk4::Align::Center)
        .build();

    let initial_cfg = state.config.borrow().clone();
    let capture_btn = gtk4::Button::builder()
        .label(tr("Bereich aufnehmen", "Capture Region"))
        .css_classes(["suggested-action", "pill"])
        .build();

    let popover_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(10)
        .margin_end(10)
        .build();

    let presets_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .halign(gtk4::Align::Center)
        .css_classes(["linked"])
        .build();

    let delay_spin = gtk4::SpinButton::with_range(1.0, 60.0, 1.0);
    delay_spin.set_digits(0);
    delay_spin.set_value(initial_cfg.custom_delay_secs as f64);

    let custom_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    custom_row.append(
        &gtk4::Label::builder()
            .label(tr("Eigene Zeit (Sek.)", "Custom delay (sec)"))
            .hexpand(true)
            .xalign(0.0)
            .build(),
    );
    custom_row.append(&delay_spin);

    let mode_region_btn = gtk4::ToggleButton::builder()
        .label(tr("Bereich", "Region"))
        .active(initial_cfg.delayed_capture_mode == DelayedCaptureMode::RegionOverlay)
        .build();
    let mode_full_btn = gtk4::ToggleButton::builder()
        .label(tr("Vollbild", "Fullscreen"))
        .active(initial_cfg.delayed_capture_mode == DelayedCaptureMode::Fullscreen)
        .build();
    mode_full_btn.set_group(Some(&mode_region_btn));

    let mode_toggle_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .css_classes(["linked"])
        .build();
    mode_toggle_box.append(&mode_region_btn);
    mode_toggle_box.append(&mode_full_btn);

    let mode_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    mode_row.append(
        &gtk4::Label::builder()
            .label(tr("Nach Ablauf", "After countdown"))
            .hexpand(true)
            .xalign(0.0)
            .build(),
    );
    mode_row.append(&mode_toggle_box);

    popover_box.append(&presets_row);
    popover_box.append(&custom_row);
    popover_box.append(&mode_row);

    let delay_popover = gtk4::Popover::builder().child(&popover_box).build();
    let delayed_btn = adw::SplitButton::builder()
        .label(format_delayed_label(initial_cfg.custom_delay_secs))
        .tooltip_text(tr(
            "Verzögerte Aufnahme starten oder Timer konfigurieren",
            "Start delayed capture or configure timer",
        ))
        .popover(&delay_popover)
        .css_classes(["pill"])
        .build();

    let carousel_btn = gtk4::Button::builder()
        .label(tr("Karussell öffnen", "Open Carousel"))
        .css_classes(["pill"])
        .build();

    btn_row.append(&capture_btn);
    btn_row.append(&delayed_btn);
    btn_row.append(&carousel_btn);
    action_box.append(&btn_row);

    let format_info = |count: usize, cfg: &crate::config::AppConfig| {
        tr(
            "{count} von max. {max} Screenshots in der Historie  •  Karussell: {pos}  •  Kürzel: {cap}",
            "{count} of max {max} screenshots in history  •  Carousel: {pos}  •  Shortcut: {cap}",
        )
        .replace("{count}", &count.to_string())
        .replace("{max}", &cfg.max_history.to_string())
        .replace("{pos}", cfg.carousel_position.label())
        .replace("{cap}", &cfg.capture_shortcut)
    };

    let count = state.store.list().len();
    let cfg = state.config.borrow().clone();
    let info_lbl = gtk4::Label::builder()
        .label(format_info(count, &cfg))
        .css_classes(["dim-label"])
        .build();
    action_box.append(&info_lbl);

    status_page.set_child(Some(&action_box));
    root.append(&status_page);

    let window = adw::ApplicationWindow::builder()
        .application(&state.app)
        .title("VeloShot")
        .icon_name(APP_ID)
        .default_width(620)
        .default_height(500)
        .content(&root)
        .build();

    let sync_guard = Rc::new(Cell::new(false));
    for secs in [3_u64, 5_u64, 10_u64] {
        let p_btn = gtk4::Button::with_label(&format!("{secs} s"));
        let state_p = state.clone();
        let win_p = window.clone();
        let spin_p = delay_spin.clone();
        let split_p = delayed_btn.clone();
        let pop_p = delay_popover.clone();
        let guard_p = Rc::clone(&sync_guard);
        p_btn.connect_clicked(move |_| {
            guard_p.set(true);
            {
                let mut cfg = state_p.config.borrow_mut();
                cfg.custom_delay_secs = secs;
                let _ = cfg.save();
            }
            spin_p.set_value(secs as f64);
            split_p.set_label(&format_delayed_label(secs));
            guard_p.set(false);
            pop_p.popdown();
            trigger_delayed_capture(state_p.clone(), secs, Some(win_p.clone().upcast()), None);
        });
        presets_row.append(&p_btn);
    }

    let state_spin = state.clone();
    let split_spin = delayed_btn.clone();
    let guard_spin = Rc::clone(&sync_guard);
    delay_spin.connect_value_changed(move |spin| {
        if guard_spin.get() {
            return;
        }
        let secs = spin.value().round().clamp(1.0, 60.0) as u64;
        {
            let mut cfg = state_spin.config.borrow_mut();
            cfg.custom_delay_secs = secs;
            let _ = cfg.save();
        }
        split_spin.set_label(&format_delayed_label(secs));
    });

    let state_mode_r = state.clone();
    let guard_mode_r = Rc::clone(&sync_guard);
    mode_region_btn.connect_toggled(move |btn| {
        if guard_mode_r.get() || !btn.is_active() {
            return;
        }
        let mut cfg = state_mode_r.config.borrow_mut();
        cfg.delayed_capture_mode = DelayedCaptureMode::RegionOverlay;
        let _ = cfg.save();
    });

    let state_mode_f = state.clone();
    let guard_mode_f = Rc::clone(&sync_guard);
    mode_full_btn.connect_toggled(move |btn| {
        if guard_mode_f.get() || !btn.is_active() {
            return;
        }
        let mut cfg = state_mode_f.config.borrow_mut();
        cfg.delayed_capture_mode = DelayedCaptureMode::Fullscreen;
        let _ = cfg.save();
    });

    let state_cap = state.clone();
    let win_cap = window.clone();
    capture_btn.connect_clicked(move |_| {
        trigger_capture_flow(state_cap.clone(), Some(win_cap.clone().upcast()));
    });

    let state_del = state.clone();
    let win_del = window.clone();
    delayed_btn.connect_clicked(move |_| {
        let secs = state_del.config.borrow().custom_delay_secs;
        trigger_delayed_capture(
            state_del.clone(),
            secs,
            Some(win_del.clone().upcast()),
            None,
        );
    });

    let state_car = state.clone();
    carousel_btn.connect_clicked(move |_| {
        carousel::open_carousel(state_car.clone());
    });

    let state_prefs = state.clone();
    let win_prefs = window.clone();
    prefs_btn.connect_clicked(move |_| {
        preferences::open_preferences(state_prefs.clone(), Some(win_prefs.upcast_ref()));
    });

    // Update info label and delayed button state whenever window becomes active again
    let state_active = state.clone();
    let info_active = info_lbl.clone();
    let split_active = delayed_btn.clone();
    let spin_active = delay_spin.clone();
    let region_active = mode_region_btn.clone();
    let full_active = mode_full_btn.clone();
    let guard_active = Rc::clone(&sync_guard);
    window.connect_is_active_notify(move |win| {
        if win.is_active() {
            let count = state_active.store.list().len();
            let cfg = state_active.config.borrow().clone();
            info_active.set_text(&format_info(count, &cfg));
            guard_active.set(true);
            split_active.set_label(&format_delayed_label(cfg.custom_delay_secs));
            spin_active.set_value(cfg.custom_delay_secs as f64);
            match cfg.delayed_capture_mode {
                DelayedCaptureMode::RegionOverlay => region_active.set_active(true),
                DelayedCaptureMode::Fullscreen => full_active.set_active(true),
            }
            guard_active.set(false);
        }
    });

    window.present();
}
