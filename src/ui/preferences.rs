//! GNOME Adwaita Preferences window for language, carousel position, history limit,
//! default save directory, capture behavior, and GNOME Print-key shortcut redirection.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk4::{Adjustment, StringList, gdk, gio, glib};
use libadwaita as adw;

use crate::clipboard::copy_text_to_clipboard;
use crate::config::{
    APP_ID, AfterCaptureAction, AppConfig, CarouselPosition, CarouselStyle, DelayedCaptureMode,
    Language, default_filename_pattern,
};
use crate::i18n::tr;
use crate::ui::{AppState, plain_toast};
use crate::{ocr, shortcuts};

const PREFERENCES_WINDOW_NAME: &str = "veloshot-preferences-window";

/// Opens (or focuses) the native Libadwaita preferences window, optionally transient for `parent`.
pub fn open_preferences(state: AppState, parent: Option<&gtk4::Window>) {
    if let Some(existing) = state
        .app
        .windows()
        .into_iter()
        .find(|w| w.widget_name() == PREFERENCES_WINDOW_NAME)
    {
        existing.present();
        return;
    }

    let header = adw::HeaderBar::new();
    let toast_overlay = adw::ToastOverlay::new();
    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&toast_overlay));

    let window = adw::ApplicationWindow::builder()
        .application(&state.app)
        .name(PREFERENCES_WINDOW_NAME)
        .title(tr("Einstellungen — VeloShot", "Preferences — VeloShot"))
        .icon_name(APP_ID)
        .default_width(680)
        .default_height(720)
        .content(&toolbar_view)
        .build();
    if let Some(parent_win) = parent {
        window.set_transient_for(Some(parent_win));
    }

    let esc_ctrl = gtk4::EventControllerKey::new();
    let win_esc = window.clone();
    esc_ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            win_esc.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(esc_ctrl);

    let page = build_preferences_page(state, window.clone(), toast_overlay.clone());
    toast_overlay.set_child(Some(&page));
    window.present();
}

fn build_preferences_page(
    state: AppState,
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(tr("Allgemein", "General"))
        .icon_name("preferences-system-symbolic")
        .build();

    // --- Group 0: Sprache / Language ---
    let lang_group = adw::PreferencesGroup::builder()
        .title(tr("Sprache", "Language"))
        .build();

    let lang_labels: Vec<String> = Language::ALL
        .iter()
        .map(|&l| {
            let lbl = l.label();
            if l == Language::Auto && !lbl.starts_with("Auto") {
                format!("Auto — {lbl}")
            } else {
                lbl.to_string()
            }
        })
        .collect();
    let lang_label_refs: Vec<&str> = lang_labels.iter().map(String::as_str).collect();
    let lang_model = StringList::new(&lang_label_refs);
    let lang_title = {
        let local = tr("Anzeigesprache", "Display Language");
        if local.contains("Language") {
            local.to_string()
        } else {
            format!("{local} / Language")
        }
    };
    let lang_row = adw::ComboRow::builder()
        .title(lang_title)
        .subtitle(tr(
            "Automatisch (System) oder feste Sprache wählen",
            "Automatic (system locale) or choose a fixed language",
        ))
        .model(&lang_model)
        .selected(state.config.borrow().language.to_index())
        .build();
    lang_row.add_prefix(&gtk4::Image::from_icon_name(
        "preferences-desktop-locale-symbolic",
    ));

    let state_lang = state.clone();
    let win_lang = window.clone();
    let toast_lang = toast_overlay.clone();
    lang_row.connect_selected_notify(move |row| {
        let lang = Language::from_index(row.selected());
        if lang == state_lang.config.borrow().language {
            return;
        }
        crate::i18n::set_language(lang);
        {
            let mut cfg = state_lang.config.borrow_mut();
            cfg.language = lang;
            let _ = cfg.save();
        }
        let state_cb = state_lang.clone();
        let win_cb = win_lang.clone();
        let toast_cb = toast_lang.clone();
        glib::idle_add_local_once(move || {
            win_cb.set_title(Some(tr(
                "Einstellungen — VeloShot",
                "Preferences — VeloShot",
            )));
            let new_page = build_preferences_page(state_cb, win_cb, toast_cb.clone());
            toast_cb.set_child(Some(&new_page));
            toast_cb.add_toast(plain_toast(tr(
                "Sprache gespeichert — gilt sofort für neu geöffnete Fenster",
                "Language saved — applies to newly opened windows",
            )));
        });
    });
    lang_group.add(&lang_row);

    let icon_size_labels: Vec<&str> = crate::config::EditorIconSize::ALL
        .iter()
        .map(|s| s.label())
        .collect();
    let icon_size_model = StringList::new(&icon_size_labels);
    let icon_size_row = adw::ComboRow::builder()
        .title(tr("Icon-Größe im Editor", "Editor Icon Size"))
        .subtitle(tr(
            "Größe der Werkzeug- und Symbolleisten-Icons im Editor",
            "Size of toolbar and tool icons in the editor",
        ))
        .model(&icon_size_model)
        .selected(state.config.borrow().editor_icon_size.to_index())
        .build();

    let state_icon = state.clone();
    icon_size_row.connect_selected_notify(move |row| {
        let size = crate::config::EditorIconSize::from_index(row.selected());
        let mut cfg = state_icon.config.borrow_mut();
        cfg.editor_icon_size = size;
        let _ = cfg.save();
    });
    lang_group.add(&icon_size_row);

    let autostart_row = adw::SwitchRow::builder()
        .title(tr(
            "Automatisch beim Anmelden starten",
            "Start automatically at login",
        ))
        .subtitle(tr(
            "Startet den VeloShot-Hintergrunddienst (Tray-Symbol &amp; Kürzel) nach dem Neustart automatisch",
            "Starts the VeloShot background daemon (tray icon &amp; shortcuts) automatically after reboot",
        ))
        .active(crate::autostart::is_autostart_enabled())
        .build();
    let autostart_guard = Rc::new(Cell::new(false));
    let toast_autostart = toast_overlay.clone();
    autostart_row.connect_active_notify(move |row| {
        if autostart_guard.get() {
            return;
        }
        let target = row.is_active();
        match crate::autostart::set_autostart_enabled(target) {
            Ok(msg) => toast_autostart.add_toast(plain_toast(&msg)),
            Err(err) => {
                autostart_guard.set(true);
                row.set_active(!target);
                autostart_guard.set(false);
                toast_autostart.add_toast(plain_toast(&format!(
                    "{}: {err}",
                    tr("Einrichtungsfehler", "Setup error")
                )));
            }
        }
    });
    lang_group.add(&autostart_row);
    page.add(&lang_group);

    // --- Group 1: Karussell & Historie ---
    let carousel_group = adw::PreferencesGroup::builder()
        .title(tr("Karussell &amp; Historie", "Carousel &amp; History"))
        .description(tr(
            "Position des Verlaufs-Karussells und maximale Anzahl gespeicherter Bilder.",
            "Placement of the history carousel and maximum number of stored screenshots.",
        ))
        .build();

    let style_labels: Vec<&str> = CarouselStyle::ALL.iter().map(|s| s.label()).collect();
    let style_model = StringList::new(&style_labels);
    let style_row = adw::ComboRow::builder()
        .title(tr("Karussell-Stil", "Carousel Style"))
        .subtitle(tr(
            "Wähle zwischen Gauß-Glocke, Herausfliegen, Klassisch oder kompaktem schwebendem Fenster",
            "Choose between Bell Curve, Hero Fly-Out, Classic, or Compact Floating Panel",
        ))
        .model(&style_model)
        .selected(state.config.borrow().carousel_style.to_index())
        .build();

    let position_labels: Vec<&str> = CarouselPosition::ALL.iter().map(|p| p.label()).collect();
    let position_model = StringList::new(&position_labels);
    let position_row = adw::ComboRow::builder()
        .title(tr("Karussell-Position", "Carousel Position"))
        .subtitle(tr(
            "Wähle, wo das Karussell auf dem Bildschirm erscheint",
            "Choose where the carousel docks on screen",
        ))
        .model(&position_model)
        .selected(state.config.borrow().carousel_position.to_index())
        .build();
    position_row.set_sensitive(state.config.borrow().carousel_style != CarouselStyle::CompactPanel);

    let state_style = state.clone();
    let position_row_for_style = position_row.clone();
    style_row.connect_selected_notify(move |row| {
        let style = CarouselStyle::from_index(row.selected());
        position_row_for_style.set_sensitive(style != CarouselStyle::CompactPanel);
        let mut cfg = state_style.config.borrow_mut();
        cfg.carousel_style = style;
        let _ = cfg.save();
    });
    carousel_group.add(&style_row);

    let state_pos = state.clone();
    position_row.connect_selected_notify(move |row| {
        let pos = CarouselPosition::from_index(row.selected());
        let mut cfg = state_pos.config.borrow_mut();
        cfg.carousel_position = pos;
        let _ = cfg.save();
    });
    carousel_group.add(&position_row);

    let history_adj = Adjustment::new(
        state.config.borrow().max_history as f64,
        1.0,
        200.0,
        1.0,
        10.0,
        0.0,
    );
    let history_row = adw::SpinRow::builder()
        .title(tr("Maximale Bildhistorie", "Maximum History Count"))
        .subtitle(tr(
            "Ältere Screenshots werden automatisch bereinigt",
            "Older screenshots are pruned automatically",
        ))
        .adjustment(&history_adj)
        .digits(0)
        .build();

    let state_hist = state.clone();
    history_row.connect_value_notify(move |row| {
        let max_hist = row.value().round().clamp(1.0, 200.0) as usize;
        {
            let mut cfg = state_hist.config.borrow_mut();
            cfg.max_history = max_hist;
            let _ = cfg.save();
        }
        let _ = state_hist.store.enforce_limit(max_hist);
    });
    carousel_group.add(&history_row);
    page.add(&carousel_group);

    // --- Group 2: Aufnahme & Speicherort ---
    let capture_group = adw::PreferencesGroup::builder()
        .title(tr("Aufnahme &amp; Speicherort", "Capture &amp; Storage"))
        .description(tr(
            "Verhalten nach der Aufnahme sowie Standardordner zum Speichern.",
            "Post-capture workflow and default directory for exported screenshots.",
        ))
        .build();

    let action_labels: Vec<&str> = AfterCaptureAction::ALL.iter().map(|a| a.label()).collect();
    let action_model = StringList::new(&action_labels);
    let action_row = adw::ComboRow::builder()
        .title(tr("Aktion nach Aufnahme", "After Capture Action"))
        .model(&action_model)
        .selected(state.config.borrow().after_capture.to_index())
        .build();

    let state_act = state.clone();
    action_row.connect_selected_notify(move |row| {
        let act = AfterCaptureAction::from_index(row.selected());
        let mut cfg = state_act.config.borrow_mut();
        cfg.after_capture = act;
        let _ = cfg.save();
    });
    capture_group.add(&action_row);

    let clipboard_row = adw::SwitchRow::builder()
        .title(tr(
            "Automatisch in Zwischenablage kopieren",
            "Auto-copy to clipboard",
        ))
        .subtitle(tr(
            "Kopiert neue Screenshots sofort beim Loslassen",
            "Copies new screenshots as soon as selection finishes",
        ))
        .active(state.config.borrow().auto_copy_clipboard)
        .build();

    let state_clip = state.clone();
    clipboard_row.connect_active_notify(move |row| {
        let mut cfg = state_clip.config.borrow_mut();
        cfg.auto_copy_clipboard = row.is_active();
        let _ = cfg.save();
    });
    capture_group.add(&clipboard_row);

    let delay_adj = Adjustment::new(
        state.config.borrow().custom_delay_secs as f64,
        1.0,
        60.0,
        1.0,
        5.0,
        0.0,
    );
    let delay_row = adw::SpinRow::builder()
        .title(tr(
            "Standard-Verzögerung (Sek.)",
            "Default Timer Delay (sec)",
        ))
        .subtitle(tr(
            "Zeit für die verzögerte Aufnahme im Hauptfenster &amp; Overlay",
            "Duration used for delayed capture in the main window &amp; overlay",
        ))
        .adjustment(&delay_adj)
        .digits(0)
        .build();

    let state_delay = state.clone();
    delay_row.connect_value_notify(move |row| {
        let secs = row.value().round().clamp(1.0, 60.0) as u64;
        let mut cfg = state_delay.config.borrow_mut();
        cfg.custom_delay_secs = secs;
        let _ = cfg.save();
    });
    capture_group.add(&delay_row);

    let delayed_mode_labels: Vec<&str> =
        DelayedCaptureMode::ALL.iter().map(|m| m.label()).collect();
    let delayed_mode_model = StringList::new(&delayed_mode_labels);
    let delayed_mode_row = adw::ComboRow::builder()
        .title(tr("Modus nach Zeitverzögerung", "Delayed Capture Mode"))
        .subtitle(tr(
            "Legt fest, ob nach Ablauf die Bereichsauswahl startet oder direkt Vollbild aufgenommen wird",
            "Choose whether delayed capture opens region selection or saves fullscreen immediately",
        ))
        .model(&delayed_mode_model)
        .selected(state.config.borrow().delayed_capture_mode.to_index())
        .build();

    let state_dmode = state.clone();
    delayed_mode_row.connect_selected_notify(move |row| {
        let mode = DelayedCaptureMode::from_index(row.selected());
        let mut cfg = state_dmode.config.borrow_mut();
        cfg.delayed_capture_mode = mode;
        let _ = cfg.save();
    });
    capture_group.add(&delayed_mode_row);

    // Default save folder row (defaults to ~/Bilder/VeloShot or ~/Pictures/VeloShot)
    let save_dir_text = gtk4::glib::markup_escape_text(
        &state
            .config
            .borrow()
            .effective_save_dir()
            .display()
            .to_string(),
    );
    let save_dir_row = adw::ActionRow::builder()
        .title(tr("Standard-Speicherordner", "Default Save Folder"))
        .subtitle(save_dir_text)
        .build();

    let choose_dir_btn = gtk4::Button::builder()
        .label(tr("Ordner wählen…", "Choose…"))
        .valign(gtk4::Align::Center)
        .build();
    let reset_dir_btn = gtk4::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text(tr(
            "Auf Standardordner (unterhalb von Bilder) zurücksetzen",
            "Reset to default folder inside Pictures",
        ))
        .valign(gtk4::Align::Center)
        .build();
    let dir_btn_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .build();
    dir_btn_box.append(&choose_dir_btn);
    dir_btn_box.append(&reset_dir_btn);
    save_dir_row.add_suffix(&dir_btn_box);

    {
        let state_dir = state.clone();
        let row_ref = save_dir_row.clone();
        let win_ref = window.clone();
        let toast_ref = toast_overlay.clone();
        choose_dir_btn.connect_clicked(move |_| {
            let current = state_dir.config.borrow().ensure_effective_save_dir();
            let fd = gtk4::FileDialog::builder()
                .title(tr("Speicherordner wählen", "Choose Save Folder"))
                .initial_folder(&gio::File::for_path(current))
                .build();
            let state_cb = state_dir.clone();
            let row_cb = row_ref.clone();
            let toast_cb = toast_ref.clone();
            fd.select_folder(Some(&win_ref), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    {
                        let mut cfg = state_cb.config.borrow_mut();
                        cfg.save_dir = Some(path.clone());
                        let _ = cfg.save();
                    }
                    row_cb
                        .set_subtitle(&gtk4::glib::markup_escape_text(&path.display().to_string()));
                    toast_cb.add_toast(plain_toast(tr(
                        "Standard-Speicherordner aktualisiert",
                        "Default save folder updated",
                    )));
                }
            });
        });
    }
    {
        let state_rst = state.clone();
        let row_ref = save_dir_row.clone();
        let toast_ref = toast_overlay.clone();
        reset_dir_btn.connect_clicked(move |_| {
            {
                let mut cfg = state_rst.config.borrow_mut();
                cfg.save_dir = None;
                let _ = cfg.save();
            }
            let def = AppConfig::default_save_dir();
            row_ref.set_subtitle(&gtk4::glib::markup_escape_text(&def.display().to_string()));
            toast_ref.add_toast(plain_toast(tr(
                "Standard-Speicherordner zurückgesetzt",
                "Default save folder reset",
            )));
        });
    }
    capture_group.add(&save_dir_row);

    let format_labels: Vec<&str> = crate::config::ExportFormat::ALL
        .iter()
        .map(|f| f.label())
        .collect();
    let format_model = StringList::new(&format_labels);
    let format_row = adw::ComboRow::builder()
        .title(tr("Export-Format", "Export Format"))
        .subtitle(tr(
            "Standard-Dateiformat beim Speichern von Screenshots",
            "Default file format when saving screenshots",
        ))
        .model(&format_model)
        .selected(state.config.borrow().export_format.to_index())
        .build();
    capture_group.add(&format_row);

    let pattern_entry = adw::EntryRow::builder()
        .title(tr("Dateinamen-Muster", "Filename Pattern"))
        .text(&state.config.borrow().filename_pattern)
        .build();

    fn format_pattern_hint(cfg: &AppConfig) -> String {
        let example = cfg.format_export_filename(chrono::Utc::now(), 1920, 1080);
        gtk4::glib::markup_escape_text(&format!(
            "{}: {example}\n<year> <month> <day> <hour> <minute> <second> <width> <height>",
            tr("Vorschau", "Preview")
        ))
        .to_string()
    }

    let pattern_preview_row = adw::ActionRow::builder()
        .title(tr(
            "Vorschau &amp; Platzhalter",
            "Preview &amp; Placeholders",
        ))
        .subtitle(format_pattern_hint(&state.config.borrow()))
        .build();
    let reset_pattern_btn = gtk4::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text(tr(
            "Standard-Muster wiederherstellen",
            "Reset default pattern",
        ))
        .valign(gtk4::Align::Center)
        .build();
    pattern_preview_row.add_suffix(&reset_pattern_btn);

    {
        let state_fmt = state.clone();
        let preview_ref = pattern_preview_row.clone();
        format_row.connect_selected_notify(move |row| {
            let fmt = crate::config::ExportFormat::from_index(row.selected());
            let mut cfg = state_fmt.config.borrow_mut();
            cfg.export_format = fmt;
            let _ = cfg.save();
            preview_ref.set_subtitle(&format_pattern_hint(&cfg));
        });
    }
    {
        let state_pat = state.clone();
        let preview_ref = pattern_preview_row.clone();
        pattern_entry.connect_changed(move |entry| {
            let mut cfg = state_pat.config.borrow_mut();
            cfg.filename_pattern = entry.text().to_string();
            let _ = cfg.save();
            preview_ref.set_subtitle(&format_pattern_hint(&cfg));
        });
    }
    {
        let entry_ref = pattern_entry.clone();
        let toast_ref = toast_overlay.clone();
        reset_pattern_btn.connect_clicked(move |_| {
            entry_ref.set_text(&default_filename_pattern());
            toast_ref.add_toast(plain_toast(tr(
                "Dateinamen-Muster zurückgesetzt",
                "Filename pattern reset",
            )));
        });
    }
    capture_group.add(&pattern_entry);
    capture_group.add(&pattern_preview_row);
    page.add(&capture_group);

    // --- Group 3: Tastenkombinationen ---
    let desktop = shortcuts::detect_desktop_env();
    let use_portal_ui = !shortcuts::prefers_native_desktop_shortcuts()
        && (shortcuts::is_portal_shortcuts_available() || shortcuts::is_running_in_snap());
    let shortcut_group = if use_portal_ui {
        adw::PreferencesGroup::builder()
            .title(tr("Tastenkombinationen", "Keyboard Shortcuts"))
            .description(tr(
                "Lege globale Tastenkürzel direkt über den Systemdialog fest.",
                "Assign global shortcuts directly via the system dialog.",
            ))
            .build()
    } else {
        let title = gtk4::glib::markup_escape_text(&format!(
            "{} ({})",
            tr("Tastenkombinationen", "Keyboard Shortcuts"),
            desktop.display_name()
        ));
        adw::PreferencesGroup::builder()
            .title(title)
            .description(gtk4::glib::markup_escape_text(tr(
                "GTK-Kürzelformat, z. B. „Print“, „<Super><Shift>s“ oder „<Ctrl><Alt>p“.",
                "GTK accelerator format, e.g. \"Print\", \"<Super><Shift>s\", or \"<Ctrl><Alt>p\".",
            )))
            .build()
    };

    if use_portal_ui {
        let portal_subtitle_text = || {
            gtk4::glib::markup_escape_text(&shortcuts::portal_shortcut_summary().unwrap_or_else(
                || {
                    tr(
                        "Noch nicht eingerichtet — im Systemdialog zuweisen",
                        "Not configured yet — assign in the system dialog",
                    )
                    .to_string()
                },
            ))
            .to_string()
        };

        let portal_btn = gtk4::Button::builder()
            .label(tr("Einrichten…", "Configure…"))
            .valign(gtk4::Align::Center)
            .css_classes(["suggested-action"])
            .build();

        let portal_row = adw::ActionRow::builder()
            .title(tr("Tastenkombinationen festlegen", "Configure Shortcuts"))
            .subtitle(portal_subtitle_text())
            .build();
        portal_row.add_suffix(&portal_btn);
        portal_row.set_activatable_widget(Some(&portal_btn));
        {
            let state_portal = state.clone();
            let toast_portal = toast_overlay.clone();
            let row_portal = portal_row.clone();
            let win_portal = window.clone();
            portal_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                toast_portal.add_toast(plain_toast(tr(
                    "Systemdialog wird geöffnet…",
                    "Waiting for system dialog…",
                )));
                let cfg = state_portal.config.borrow().clone();
                let btn_done = btn.clone();
                let state_done = state_portal.clone();
                let toast_done = toast_portal.clone();
                let row_done = row_portal.clone();
                let win_handle = win_portal.clone();
                glib::MainContext::default().spawn_local(async move {
                    let identifier = ashpd::WindowIdentifier::from_native(&win_handle).await;
                    let rx = shortcuts::request_portal_shortcut_bind(
                        &cfg.capture_shortcut,
                        &cfg.history_shortcut,
                        identifier,
                    );
                    if let Ok((res, _returned_id)) = rx.recv().await {
                        let msg = match res {
                            Ok(info) => {
                                state_done.reload_config();
                                info
                            }
                            Err(err) => {
                                format!("{}: {err}", tr("Fehler beim Einrichten", "Setup error"))
                            }
                        };
                        row_done.set_subtitle(&portal_subtitle_text());
                        toast_done.add_toast(plain_toast(&msg));
                    }
                    btn_done.set_sensitive(true);
                });
            });
        }
        shortcut_group.add(&portal_row);

        if desktop == shortcuts::DesktopEnv::Gnome && !shortcuts::is_running_in_snap() {
            let unbind_row = adw::SwitchRow::builder()
                .title(tr(
                    "System-Screenshot auf Druck deaktivieren",
                    "Disable system screenshot on Print",
                ))
                .subtitle(tr(
                    "Gibt die Druck-Taste für VeloShot frei",
                    "Frees the Print key for VeloShot",
                ))
                .active(shortcuts::is_gnome_default_print_disabled())
                .build();

            let updating_switch = Rc::new(Cell::new(false));
            let toast_unbind = toast_overlay.clone();
            let guard = Rc::clone(&updating_switch);
            unbind_row.connect_active_notify(move |row| {
                if guard.get() {
                    return;
                }
                let want_disabled = row.is_active();
                match shortcuts::set_gnome_default_print_disabled(want_disabled) {
                    Ok(info) => toast_unbind.add_toast(plain_toast(&info)),
                    Err(err) => {
                        guard.set(true);
                        row.set_active(!want_disabled);
                        guard.set(false);
                        toast_unbind
                            .add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error"))));
                    }
                }
            });
            shortcut_group.add(&unbind_row);
        }
    } else {
        let capture_entry = adw::EntryRow::builder()
            .title(tr("Screenshot aufnehmen", "Capture screenshot"))
            .text(&state.config.borrow().capture_shortcut)
            .show_apply_button(true)
            .build();
        let state_cap_key = state.clone();
        capture_entry.connect_changed(move |entry| {
            let mut cfg = state_cap_key.config.borrow_mut();
            cfg.capture_shortcut = entry.text().to_string();
            let _ = cfg.save();
        });
        {
            let state_cap_apply = state.clone();
            let toast_cap_apply = toast_overlay.clone();
            capture_entry.connect_apply(move |entry| {
                let text = entry.text().to_string();
                let cfg = {
                    let mut cfg = state_cap_apply.config.borrow_mut();
                    cfg.capture_shortcut = text;
                    let _ = cfg.save();
                    cfg.clone()
                };
                let msg = match shortcuts::apply_desktop_shortcuts(
                    &cfg.capture_shortcut,
                    &cfg.history_shortcut,
                ) {
                    Ok(info) => info,
                    Err(err) => format!("{}: {err}", tr("Fehler beim Einrichten", "Setup error")),
                };
                toast_cap_apply.add_toast(plain_toast(&msg));
            });
        }
        shortcut_group.add(&capture_entry);

        let history_entry = adw::EntryRow::builder()
            .title(tr("Karussell-Historie öffnen", "Open carousel history"))
            .text(&state.config.borrow().history_shortcut)
            .show_apply_button(true)
            .build();
        let state_hist_key = state.clone();
        history_entry.connect_changed(move |entry| {
            let mut cfg = state_hist_key.config.borrow_mut();
            cfg.history_shortcut = entry.text().to_string();
            let _ = cfg.save();
        });
        {
            let state_hist_apply = state.clone();
            let toast_hist_apply = toast_overlay.clone();
            history_entry.connect_apply(move |entry| {
                let text = entry.text().to_string();
                let cfg = {
                    let mut cfg = state_hist_apply.config.borrow_mut();
                    cfg.history_shortcut = text;
                    let _ = cfg.save();
                    cfg.clone()
                };
                let msg = match shortcuts::apply_desktop_shortcuts(
                    &cfg.capture_shortcut,
                    &cfg.history_shortcut,
                ) {
                    Ok(info) => info,
                    Err(err) => format!("{}: {err}", tr("Fehler beim Einrichten", "Setup error")),
                };
                toast_hist_apply.add_toast(plain_toast(&msg));
            });
        }
        shortcut_group.add(&history_entry);

        // Comfort switch: redirect desktop's default Print screenshot shortcut to VeloShot
        if desktop.supports_print_redirect() {
            let redirect_row = adw::SwitchRow::builder()
                .title(tr(
                    "Druck-Taste auf VeloShot umleiten",
                    "Redirect Print key to VeloShot",
                ))
                .subtitle(tr(
                    "Aktiv: nutzt diese App · Deaktiviert: stellt den Standard wieder her",
                    "Enabled: uses this app · Disabled: restores desktop default",
                ))
                .active(shortcuts::is_print_redirect_active())
                .build();

            let updating_switch = Rc::new(Cell::new(false));
            let state_redir = state.clone();
            let toast_redir = toast_overlay.clone();
            let guard = Rc::clone(&updating_switch);
            redirect_row.connect_active_notify(move |row| {
                if guard.get() {
                    return;
                }
                let want_active = row.is_active();
                let res = if want_active {
                    let cfg = state_redir.config.borrow().clone();
                    shortcuts::redirect_print_shortcut(&cfg.capture_shortcut, &cfg.history_shortcut)
                } else {
                    shortcuts::restore_default_print_shortcut()
                };
                match res {
                    Ok(info) => toast_redir.add_toast(plain_toast(&info)),
                    Err(err) => {
                        guard.set(true);
                        row.set_active(!want_active);
                        guard.set(false);
                        toast_redir
                            .add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error"))));
                    }
                }
            });
            shortcut_group.add(&redirect_row);
        } else {
            let apply_btn = gtk4::Button::builder()
                .label(tr("Im Desktop einrichten", "Apply in Desktop"))
                .valign(gtk4::Align::Center)
                .build();

            let apply_row = adw::ActionRow::builder()
                .title(tr(
                    "Nur eigene Kürzel übernehmen",
                    "Apply custom shortcuts only",
                ))
                .subtitle(tr(
                    "Schreibt die Tastenkürzel direkt in die Einstellungen deiner Desktop-Umgebung",
                    "Writes the shortcuts directly into your desktop environment settings",
                ))
                .build();
            apply_row.add_suffix(&apply_btn);
            apply_row.set_activatable_widget(Some(&apply_btn));

            let state_apply = state.clone();
            let toast_apply = toast_overlay.clone();
            apply_btn.connect_clicked(move |_| {
                let cfg = state_apply.config.borrow().clone();
                let msg = match shortcuts::apply_desktop_shortcuts(
                    &cfg.capture_shortcut,
                    &cfg.history_shortcut,
                ) {
                    Ok(info) => info,
                    Err(err) => format!("{}: {err}", tr("Fehler beim Einrichten", "Setup error")),
                };
                toast_apply.add_toast(plain_toast(&msg));
            });
            shortcut_group.add(&apply_row);
        }
    }
    page.add(&shortcut_group);

    // --- Group 4: Texterkennung (OCR / optional Tesseract) ---
    let ocr_group = adw::PreferencesGroup::builder()
        .title(tr("Texterkennung (OCR)", "Text Recognition (OCR)"))
        .description(tr(
            "Nutzt optionales System-Tesseract für Offline-OCR im Editor.",
            "Uses optional system Tesseract for offline OCR in the editor.",
        ))
        .build();

    let installed = ocr::is_tesseract_available();
    let ocr_row = adw::ActionRow::builder()
        .title("Tesseract OCR")
        .subtitle(if installed {
            tr(
                "Installiert — OCR-Symbol ist im Editor aktiv",
                "Installed — OCR icon is active in the editor",
            )
        } else {
            tr(
                "Nicht installiert — OCR-Symbol im Editor ausgeblendet",
                "Not installed — OCR icon is hidden in the editor",
            )
        })
        .build();

    let install_btn = gtk4::Button::builder()
        .label(tr("Installieren", "Install"))
        .valign(gtk4::Align::Center)
        .css_classes(["suggested-action"])
        .visible(!installed && !shortcuts::is_running_in_snap())
        .build();
    let guide_btn = gtk4::Button::builder()
        .label(tr("Anleitung", "Guide"))
        .tooltip_text(tr(
            "Installationsbefehl anzeigen & kopieren",
            "Show & copy install command",
        ))
        .valign(gtk4::Align::Center)
        .build();
    let ocr_btn_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .build();
    ocr_btn_box.append(&install_btn);
    ocr_btn_box.append(&guide_btn);
    ocr_row.add_suffix(&ocr_btn_box);

    {
        let row_ref = ocr_row.clone();
        let toast_ocr = toast_overlay.clone();
        install_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            row_ref.set_subtitle(tr(
                "Installation läuft (Passwort-Dialog)…",
                "Installing (password prompt)…",
            ));
            let rx = ocr::spawn_tesseract_install_async();
            let row_done = row_ref.clone();
            let toast_done = toast_ocr.clone();
            let btn_done = btn.clone();
            glib::MainContext::default().spawn_local(async move {
                match rx.recv().await {
                    Ok(Ok(msg)) => {
                        row_done.set_subtitle(tr(
                            "Installiert — OCR-Symbol ist im Editor aktiv",
                            "Installed — OCR icon is active in the editor",
                        ));
                        btn_done.set_visible(false);
                        toast_done.add_toast(plain_toast(&msg));
                    }
                    Ok(Err(err)) => {
                        if ocr::is_tesseract_available() {
                            row_done.set_subtitle(tr(
                                "Installiert — OCR-Symbol ist im Editor aktiv",
                                "Installed — OCR icon is active in the editor",
                            ));
                            btn_done.set_visible(false);
                        } else {
                            row_done.set_subtitle(tr(
                                "Nicht installiert — OCR-Symbol im Editor ausgeblendet",
                                "Not installed — OCR icon is hidden in the editor",
                            ));
                            btn_done.set_sensitive(true);
                        }
                        toast_done
                            .add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error"))));
                    }
                    Err(_) => {
                        btn_done.set_sensitive(true);
                    }
                }
            });
        });
    }

    {
        let win_guide = window.clone();
        let toast_guide = toast_overlay.clone();
        guide_btn.connect_clicked(move |_| {
            let cmd = ocr::install_command();
            let body = format!(
                "{}\n\n{}",
                tr(
                    "Für die Texterkennung im Editor nutzt VeloShot das Paket „tesseract-ocr“ samt den Sprachdaten deiner aktiven Sprache (sowie Englisch). Terminal-Befehl:",
                    "For text recognition in the editor, VeloShot uses \"tesseract-ocr\" with language data for your active language (plus English). Terminal command:"
                ),
                cmd
            );
            let alert = adw::AlertDialog::builder()
                .heading(tr("Tesseract OCR einrichten", "Set up Tesseract OCR"))
                .body(&body)
                .build();
            alert.add_response("close", tr("Schließen", "Close"));
            alert.add_response("copy", tr("Befehl kopieren", "Copy Command"));
            alert.set_response_appearance("copy", adw::ResponseAppearance::Suggested);
            alert.set_default_response(Some("copy"));
            alert.set_close_response("close");

            let toast_copy = toast_guide.clone();
            alert.connect_response(None, move |_, resp| {
                if resp == "copy" {
                    let msg = match copy_text_to_clipboard(&cmd) {
                        Ok(()) => tr(
                            "Installationsbefehl in Zwischenablage kopiert",
                            "Install command copied to clipboard",
                        )
                        .to_string(),
                        Err(err) => format!("{}: {err}", tr("Fehler", "Error")),
                    };
                    toast_copy.add_toast(plain_toast(&msg));
                }
            });
            alert.present(Some(&win_guide));
        });
    }

    ocr_group.add(&ocr_row);
    page.add(&ocr_group);

    page
}
