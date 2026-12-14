//! 60+ FPS interactive screenshot history carousel supporting all 5 screen positions.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use gtk4::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use libadwaita as adw;
use libadwaita::prelude::AnimationExt;

use crate::clipboard::copy_rgba_to_clipboard;
use crate::config::CarouselPosition;
use crate::history::HistoryItem;
use crate::i18n::tr;
use crate::ui::{AppState, editor, icons, plain_toast, preferences, trigger_capture_flow};

struct CarouselState {
    items: Vec<HistoryItem>,
    selected: usize,
    hovered_index: Option<usize>,
    hover_lifts: HashMap<usize, f64>,
    visual_index: f64,
    visual_velocity: f64,
    last_frame_us: Option<i64>,
    thumb_cache: HashMap<String, gdk::Texture>,
    preview_cache: HashMap<String, gdk::Texture>,
    preview_loading: HashSet<String>,
    card_rects: Vec<(usize, f64, f64, f64, f64)>,
}

impl CarouselState {
    fn new(items: Vec<HistoryItem>) -> Self {
        Self {
            items,
            selected: 0,
            hovered_index: None,
            hover_lifts: HashMap::new(),
            visual_index: 0.0,
            visual_velocity: 0.0,
            last_frame_us: None,
            thumb_cache: HashMap::new(),
            preview_cache: HashMap::new(),
            preview_loading: HashSet::new(),
            card_rects: Vec::new(),
        }
    }

    fn current_item(&self) -> Option<&HistoryItem> {
        self.items.get(self.selected)
    }

    fn move_selection(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let max = (self.items.len() - 1) as isize;
        let next = (self.selected as isize + delta).clamp(0, max) as usize;
        self.selected = next;
    }

    fn get_or_load_thumb(
        &mut self,
        store: &crate::history::HistoryStore,
        item: &HistoryItem,
    ) -> Option<&gdk::Texture> {
        if !self.thumb_cache.contains_key(&item.id)
            && let Ok(thumb_path) = store.ensure_thumbnail(item)
            && let Ok(tex) = gdk::Texture::from_filename(&thumb_path)
        {
            self.thumb_cache.insert(item.id.clone(), tex);
        }
        self.thumb_cache.get(&item.id)
    }

    fn ensure_preview_loaded(&mut self, store: &crate::history::HistoryStore, item: &HistoryItem) {
        if !self.preview_cache.contains_key(&item.id)
            && let Ok(tex) = gdk::Texture::from_filename(store.image_path(item))
        {
            self.preview_cache.insert(item.id.clone(), tex);
        }
    }
}

/// Opens the interactive Gaussian bell-curve history carousel at the user-configured position.
pub fn open_carousel(state: AppState) {
    let position = state.config.borrow().carousel_position;
    let items = state.store.list();
    let cstate = Rc::new(RefCell::new(CarouselState::new(items)));

    let toast_overlay = adw::ToastOverlay::new();
    let window = gtk4::ApplicationWindow::builder()
        .application(&state.app)
        .title(tr(
            "Verlauf-Karussell — VeloShot",
            "Carousel History — VeloShot",
        ))
        .decorated(false)
        .maximized(true)
        .css_classes(["overlay-window"])
        .child(&toast_overlay)
        .build();

    let (outer_x, outer_y) = compute_outer_margins();
    let backdrop = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(0)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["carousel-backdrop"])
        .build();

    let content_frame = gtk4::Box::builder()
        .orientation(if position.is_vertical() {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        })
        .spacing(14)
        .hexpand(true)
        .vexpand(true)
        .margin_start(outer_x)
        .margin_end(outer_x)
        .margin_top(outer_y)
        .margin_bottom(outer_y)
        .build();
    backdrop.append(&content_frame);

    let is_vert = position.is_vertical();
    let bell_stage = BellCarouselCanvas::new(is_vert);
    bell_stage.bind(&cstate, &state.store);
    bell_stage.add_css_class("carousel-preview-stage");
    bell_stage.set_can_focus(true);
    bell_stage.set_focusable(true);

    let enter_class = match position {
        CarouselPosition::Top => "entering-top",
        CarouselPosition::Bottom => "entering-bottom",
        CarouselPosition::Left => "entering-left",
        CarouselPosition::Right => "entering-right",
        CarouselPosition::Center => "entering-center",
    };
    let dock = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .css_classes(["carousel-dock", enter_class])
        .build();
    dock.set_vexpand(is_vert);
    dock.set_hexpand(!is_vert);
    configure_dock_placement(&dock, position);

    let meta_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .halign(gtk4::Align::Start)
        .valign(if is_vert {
            gtk4::Align::End
        } else {
            gtk4::Align::Center
        })
        .build();

    let date_lbl = gtk4::Label::builder()
        .css_classes(["carousel-date"])
        .halign(gtk4::Align::Start)
        .build();

    let counter_lbl = gtk4::Label::builder()
        .css_classes(["carousel-counter"])
        .halign(gtk4::Align::Start)
        .build();

    meta_box.append(&date_lbl);
    meta_box.append(&counter_lbl);

    let close_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-close", 24))
        .tooltip_text(tr("Schließen (Esc)", "Close (Esc)"))
        .css_classes(["carousel-action-btn", "carousel-close-btn"])
        .valign(gtk4::Align::Center)
        .build();
    let win_close_btn = window.clone();
    close_btn.connect_clicked(move |_| win_close_btn.close());

    // Action bar buttons
    let actions = gtk4::Box::builder()
        .orientation(if position.is_vertical() {
            gtk4::Orientation::Vertical
        } else {
            gtk4::Orientation::Horizontal
        })
        .spacing(8)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .margin_start(12)
        .margin_end(12)
        .build();

    let row_primary = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::Center)
        .build();
    let row_secondary = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::Center)
        .build();

    let copy_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-copy", 30))
        .tooltip_text(tr(
            "In Zwischenablage kopieren (Enter / Ctrl+C)",
            "Copy to clipboard (Enter / Ctrl+C)",
        ))
        .css_classes(["carousel-action-btn", "carousel-action-primary"])
        .build();
    let edit_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-edit", 30))
        .tooltip_text(tr("Im Editor öffnen (E)", "Open in editor (E)"))
        .css_classes(["carousel-action-btn"])
        .build();
    let save_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-save", 30))
        .tooltip_text(tr("Speichern unter… (Ctrl+S)", "Save as… (Ctrl+S)"))
        .css_classes(["carousel-action-btn"])
        .build();
    let del_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-delete", 30))
        .tooltip_text(tr("Löschen (Entf)", "Delete (Del)"))
        .css_classes(["carousel-action-btn", "carousel-action-danger"])
        .build();
    let new_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-capture-region", 30))
        .tooltip_text(tr("Neue Aufnahme (N)", "New capture (N)"))
        .css_classes(["carousel-action-btn"])
        .build();
    let prefs_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-settings", 30))
        .tooltip_text(tr("Einstellungen (,)", "Preferences (,)"))
        .css_classes(["carousel-action-btn"])
        .build();
    let flip_btn = if !position.is_vertical() {
        let tooltip = format!(
            "{} (F / Tab)",
            tr(
                "Leiste nach oben / unten verschieben",
                "Move dock to top / bottom",
            )
        );
        Some(
            gtk4::Button::builder()
                .child(&icons::icon_image("jas-flip-vertical", 30))
                .tooltip_text(&tooltip)
                .css_classes(["carousel-action-btn"])
                .build(),
        )
    } else {
        None
    };

    row_primary.append(&copy_btn);
    row_primary.append(&edit_btn);
    row_secondary.append(&save_btn);
    row_secondary.append(&del_btn);
    row_secondary.append(&new_btn);
    row_secondary.append(&prefs_btn);
    if let Some(fb) = &flip_btn {
        row_secondary.append(fb);
    }

    actions.append(&row_primary);
    actions.append(&row_secondary);

    if position.is_vertical() {
        let top_close = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .halign(gtk4::Align::End)
            .margin_top(10)
            .margin_end(10)
            .build();
        top_close.append(&close_btn);
        dock.append(&top_close);
        actions.set_vexpand(true);
        dock.append(&actions);
        meta_box.set_margin_start(14);
        meta_box.set_margin_end(12);
        meta_box.set_margin_bottom(12);
        dock.append(&meta_box);
    } else {
        let hints_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .halign(gtk4::Align::Center)
            .build();
        let add_hint = |keys: &str, label: &str| {
            let item = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            item.append(
                &gtk4::Label::builder()
                    .label(keys)
                    .css_classes(["carousel-keycap"])
                    .build(),
            );
            item.append(
                &gtk4::Label::builder()
                    .label(label)
                    .css_classes(["carousel-hint-label"])
                    .build(),
            );
            hints_row.append(&item);
        };
        add_hint("← →", tr("Blättern", "Browse"));
        add_hint("Enter", tr("Kopieren", "Copy"));
        add_hint("E", tr("Bearbeiten", "Edit"));
        add_hint("Del", tr("Löschen", "Delete"));
        add_hint("Esc", tr("Schließen", "Close"));

        let center_col = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .build();
        center_col.append(&actions);
        center_col.append(&hints_row);

        let footer = gtk4::CenterBox::builder()
            .margin_start(18)
            .margin_end(14)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        footer.set_start_widget(Some(&meta_box));
        footer.set_center_widget(Some(&center_col));
        footer.set_end_widget(Some(&close_btn));
        dock.append(&footer);
    }

    match position {
        CarouselPosition::Top | CarouselPosition::Left => {
            content_frame.append(&dock);
            content_frame.append(&bell_stage);
        }
        CarouselPosition::Bottom | CarouselPosition::Right | CarouselPosition::Center => {
            content_frame.append(&bell_stage);
            content_frame.append(&dock);
        }
    }
    toast_overlay.set_child(Some(&backdrop));

    // Single reused worker on Tokio's blocking pool for neighbor full-res preloading
    let (preload_job_tx, preload_job_rx) =
        async_channel::unbounded::<(String, std::path::PathBuf)>();
    let (preload_tx, preload_rx) = async_channel::unbounded::<(String, i32, i32, Vec<u8>)>();
    {
        let result_tx = preload_tx.clone();
        crate::capture::tokio_runtime().spawn_blocking(move || {
            while let Ok((id, path)) = preload_job_rx.recv_blocking() {
                if result_tx.is_closed() {
                    break;
                }
                if let Ok(dyn_img) = image::open(&path) {
                    let rgba = dyn_img.to_rgba8();
                    let w = rgba.width() as i32;
                    let h = rgba.height() as i32;
                    if w > 0
                        && h > 0
                        && result_tx
                            .send_blocking((id, w, h, rgba.into_raw()))
                            .is_err()
                    {
                        break;
                    }
                }
            }
        });
    }
    {
        let cstate_preload = Rc::clone(&cstate);
        let stage_preload = bell_stage.clone();
        glib::spawn_future_local(async move {
            while let Ok((id, w, h, raw)) = preload_rx.recv().await {
                let mut st = cstate_preload.borrow_mut();
                st.preview_loading.remove(&id);
                if st.items.iter().any(|item| item.id == id) && !st.preview_cache.contains_key(&id)
                {
                    let stride = (w as usize) * 4;
                    let tex = gdk::MemoryTexture::new(
                        w,
                        h,
                        gdk::MemoryFormat::R8g8b8a8,
                        &glib::Bytes::from_owned(raw),
                        stride,
                    )
                    .upcast::<gdk::Texture>();
                    st.preview_cache.insert(id, tex);
                    drop(st);
                    stage_preload.queue_draw();
                }
            }
        });
    }

    // Helper to refresh counter label, date, full-res preview preloading, and button sensitivity
    let update_ui_meta = {
        let cstate = Rc::clone(&cstate);
        let store = state.store.clone();
        let counter_lbl = counter_lbl.clone();
        let date_lbl = date_lbl.clone();
        let stage = bell_stage.clone();
        let preload_job_tx = preload_job_tx.clone();
        let copy_btn = copy_btn.clone();
        let edit_btn = edit_btn.clone();
        let save_btn = save_btn.clone();
        let del_btn = del_btn.clone();
        move || {
            let mut st = cstate.borrow_mut();
            let has_items = !st.items.is_empty();
            let total = st.items.len();
            let sel = st.selected;
            if let Some(item) = st.current_item().cloned() {
                let time_str = item.formatted_time();
                let summary = format!("{} / {}  •  {}×{}", sel + 1, total, item.width, item.height);
                counter_lbl.set_text(&summary);
                date_lbl.set_text(&time_str);
                st.ensure_preview_loaded(&store, &item);
                schedule_neighbor_preloads(&mut st, &store, &preload_job_tx);
            } else {
                date_lbl.set_text(tr("Verlauf", "History"));
                counter_lbl.set_text(tr(
                    "Keine Screenshots vorhanden",
                    "No screenshots in history",
                ));
            }
            drop(st);
            stage.queue_draw();
            copy_btn.set_sensitive(has_items);
            edit_btn.set_sensitive(has_items);
            save_btn.set_sensitive(has_items);
            del_btn.set_sensitive(has_items);
        }
    };
    update_ui_meta();

    // 60+ FPS critically damped spring physics tick callback driving the Gaussian bell-curve stage
    let cstate_tick = Rc::clone(&cstate);
    bell_stage.add_tick_callback(move |stage, clock| {
        let now = clock.frame_time();
        let opening = stage.tick_open(now);
        let mut st = cstate_tick.borrow_mut();
        let dt = match st.last_frame_us {
            Some(prev) => ((now - prev) as f64 / 1_000_000.0).clamp(0.001, 0.033),
            None => 1.0 / 60.0,
        };
        st.last_frame_us = Some(now);

        let target = st.selected as f64;
        let diff = target - st.visual_index;
        let mut needs_redraw = opening;
        if diff.abs() > 0.001 || st.visual_velocity.abs() > 0.002 {
            let stiffness = 190.0;
            let damping = 24.0;
            let accel = stiffness * diff - damping * st.visual_velocity;
            st.visual_velocity += accel * dt;
            st.visual_index += st.visual_velocity * dt;
            if (target - st.visual_index).abs() <= 0.001 && st.visual_velocity.abs() <= 0.002 {
                st.visual_index = target;
                st.visual_velocity = 0.0;
            }
            needs_redraw = true;
        }
        let hovered = st.hovered_index;
        if step_hover_lifts(&mut st.hover_lifts, hovered, dt) {
            needs_redraw = true;
        }
        if needs_redraw {
            stage.queue_draw();
        }
        glib::ControlFlow::Continue
    });

    // Actions closures
    let copy_flash_gen = Rc::new(Cell::new(0_u64));
    let do_copy = Rc::new({
        let cstate = Rc::clone(&cstate);
        let store = state.store.clone();
        let toast_overlay = toast_overlay.clone();
        let window = window.clone();
        let copy_btn_flash = copy_btn.clone();
        let copy_flash_gen = Rc::clone(&copy_flash_gen);
        move |close_after: bool| {
            let item = cstate.borrow().current_item().cloned();
            if let Some(item) = item {
                match store
                    .load_image(&item)
                    .and_then(|img| copy_rgba_to_clipboard(&img))
                {
                    Ok(()) => {
                        crate::ui::flash_copy_feedback(
                            &copy_btn_flash,
                            &copy_flash_gen,
                            "jas-copy",
                            30,
                        );
                        if close_after {
                            let win_close = window.clone();
                            glib::timeout_add_local_once(
                                std::time::Duration::from_millis(180),
                                move || win_close.close(),
                            );
                        } else {
                            toast_overlay.add_toast(plain_toast(tr(
                                "In Zwischenablage kopiert",
                                "Copied to clipboard",
                            )));
                        }
                    }
                    Err(err) => {
                        toast_overlay
                            .add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error"))));
                    }
                }
            }
        }
    });

    let do_edit = Rc::new({
        let cstate = Rc::clone(&cstate);
        let state = state.clone();
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        move || {
            let item = cstate.borrow().current_item().cloned();
            if let Some(item) = item {
                match state.store.load_image(&item) {
                    Ok(img) => {
                        window.close();
                        editor::open_editor(state.clone(), img, Some(item));
                    }
                    Err(err) => {
                        toast_overlay
                            .add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error"))));
                    }
                }
            }
        }
    });

    let do_save = Rc::new({
        let cstate = Rc::clone(&cstate);
        let state = state.clone();
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        move || {
            let item = cstate.borrow().current_item().cloned();
            if let Some(item) = item {
                let (save_dir, initial_name) = {
                    let cfg = state.config.borrow();
                    (
                        cfg.ensure_effective_save_dir(),
                        cfg.format_export_filename(item.created_at, item.width, item.height),
                    )
                };
                let dialog = gtk4::FileDialog::builder()
                    .title(tr("Screenshot speichern", "Save Screenshot"))
                    .initial_name(&initial_name)
                    .initial_folder(&gtk4::gio::File::for_path(save_dir))
                    .build();
                let store = state.store.clone();
                let export_fmt = state.config.borrow().export_format;
                let toast_overlay = toast_overlay.clone();
                dialog.save(Some(&window), gtk4::gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res
                        && let Some(dest) = file.path()
                    {
                        match store.load_image(&item).and_then(|img| {
                            crate::capture::export_rgba_image(&img, &dest, export_fmt)
                        }) {
                            Ok(()) => toast_overlay.add_toast(plain_toast(&format!(
                                "{}: {}",
                                tr("Gespeichert", "Saved"),
                                dest.file_name().and_then(|n| n.to_str()).unwrap_or("Bild")
                            ))),
                            Err(err) => toast_overlay.add_toast(plain_toast(&format!(
                                "{}: {err}",
                                tr("Fehler", "Error")
                            ))),
                        }
                    }
                });
            }
        }
    });

    let do_delete = Rc::new({
        let cstate = Rc::clone(&cstate);
        let store = state.store.clone();
        let stage = bell_stage.clone();
        let update_ui_meta = update_ui_meta.clone();
        let toast_overlay = toast_overlay.clone();
        move || {
            let item = cstate.borrow().current_item().cloned();
            if let Some(item) = item {
                if let Err(err) = store.delete(&item.id) {
                    toast_overlay.add_toast(plain_toast(&format!(
                        "{}: {err}",
                        tr("Löschen fehlgeschlagen", "Delete failed")
                    )));
                    return;
                }
                let mut st = cstate.borrow_mut();
                st.thumb_cache.remove(&item.id);
                st.preview_cache.remove(&item.id);
                st.preview_loading.remove(&item.id);
                st.items.retain(|i| i.id != item.id);
                if st.selected >= st.items.len() && !st.items.is_empty() {
                    st.selected = st.items.len() - 1;
                }
                st.visual_index = st.selected as f64;
                drop(st);
                update_ui_meta();
                stage.queue_draw();
            }
        }
    });

    // Wire buttons
    {
        let do_copy = Rc::clone(&do_copy);
        copy_btn.connect_clicked(move |_| do_copy(true));
    }
    {
        let do_edit = Rc::clone(&do_edit);
        edit_btn.connect_clicked(move |_| do_edit());
    }
    {
        let do_save = Rc::clone(&do_save);
        save_btn.connect_clicked(move |_| do_save());
    }
    {
        let do_delete = Rc::clone(&do_delete);
        del_btn.connect_clicked(move |_| do_delete());
    }
    {
        let state_new = state.clone();
        let win_new = window.clone();
        new_btn.connect_clicked(move |_| {
            win_new.close();
            trigger_capture_flow(state_new.clone(), None);
        });
    }
    {
        let state_prefs = state.clone();
        let win_prefs = window.clone();
        prefs_btn.connect_clicked(move |_| {
            preferences::open_preferences(state_prefs.clone(), Some(win_prefs.upcast_ref()));
        });
    }
    let flip_css = gtk4::CssProvider::new();
    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &flip_css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
    }
    {
        let flip_css = flip_css.clone();
        let preload_job_tx_close = preload_job_tx.clone();
        let preload_tx_close = preload_tx.clone();
        window.connect_destroy(move |_| {
            preload_job_tx_close.close();
            preload_tx_close.close();
            if let Some(display) = gdk::Display::default() {
                gtk4::style_context_remove_provider_for_display(&display, &flip_css);
            }
        });
    }

    let do_flip: Option<Rc<dyn Fn()>> = if !position.is_vertical() {
        let at_bottom = Rc::new(Cell::new(position != CarouselPosition::Top));
        let cur_dock_ty = Rc::new(Cell::new(0.0_f64));
        let cur_preview_ty = Rc::new(Cell::new(0.0_f64));
        let active_anim: Rc<RefCell<Option<adw::SpringAnimation>>> = Rc::new(RefCell::new(None));
        let anim_gen = Rc::new(Cell::new(0_u64));
        let dock_flip = dock.clone();
        let preview_flip = bell_stage.clone();
        let frame_flip = content_frame.clone();
        let state_flip = state.clone();
        let flip_css = flip_css.clone();

        Some(Rc::new(move || {
            let old_dock_y = dock_flip
                .compute_bounds(&frame_flip)
                .map(|b| f64::from(b.y()))
                .unwrap_or(0.0);
            let old_preview_y = preview_flip
                .compute_bounds(&frame_flip)
                .map(|b| f64::from(b.y()))
                .unwrap_or(0.0);
            let container_h = f64::from(frame_flip.height());
            let dock_h = f64::from(dock_flip.height());
            let prev_dock_ty = cur_dock_ty.get();
            let prev_preview_ty = cur_preview_ty.get();

            let my_gen = anim_gen.get().wrapping_add(1);
            anim_gen.set(my_gen);
            if let Some(prev_anim) = active_anim.borrow_mut().take() {
                prev_anim.skip();
            }

            let next_bottom = !at_bottom.get();
            at_bottom.set(next_bottom);
            let next_pos = if next_bottom {
                CarouselPosition::Bottom
            } else {
                CarouselPosition::Top
            };
            {
                let mut cfg = state_flip.config.borrow_mut();
                cfg.carousel_position = next_pos;
                let _ = cfg.save();
            }

            let (delta_dock, delta_preview) = compute_flip_deltas(
                old_dock_y,
                old_preview_y,
                prev_dock_ty,
                prev_preview_ty,
                container_h,
                dock_h,
                14.0,
                next_bottom,
            );

            configure_dock_placement(&dock_flip, next_pos);
            if next_bottom {
                frame_flip.reorder_child_after(&dock_flip, Some(&preview_flip));
            } else {
                frame_flip.reorder_child_after(&preview_flip, Some(&dock_flip));
            }

            dock_flip.add_css_class("flipping");
            preview_flip.add_css_class("flipping");
            cur_dock_ty.set(delta_dock);
            cur_preview_ty.set(delta_preview);
            apply_flip_css(&flip_css, delta_dock, delta_preview);

            let flip_css_tick = flip_css.clone();
            let cur_dock_tick = Rc::clone(&cur_dock_ty);
            let cur_preview_tick = Rc::clone(&cur_preview_ty);
            let target = adw::CallbackAnimationTarget::new(move |val| {
                let d_ty = delta_dock * val;
                let p_ty = delta_preview * val;
                cur_dock_tick.set(d_ty);
                cur_preview_tick.set(p_ty);
                apply_flip_css(&flip_css_tick, d_ty, p_ty);
            });

            let anim = adw::SpringAnimation::new(
                &dock_flip,
                1.0,
                0.0,
                adw::SpringParams::new(0.90, 1.0, 280.0),
                target,
            );

            let anim_gen_done = Rc::clone(&anim_gen);
            let dock_done = dock_flip.clone();
            let preview_done = preview_flip.clone();
            let cur_dock_done = Rc::clone(&cur_dock_ty);
            let cur_preview_done = Rc::clone(&cur_preview_ty);
            let flip_css_done = flip_css.clone();
            let active_anim_done = Rc::clone(&active_anim);
            anim.connect_done(move |_| {
                if anim_gen_done.get() == my_gen {
                    dock_done.remove_css_class("flipping");
                    preview_done.remove_css_class("flipping");
                    cur_dock_done.set(0.0);
                    cur_preview_done.set(0.0);
                    flip_css_done.load_from_string("");
                    *active_anim_done.borrow_mut() = None;
                    preview_done.queue_draw();
                }
            });

            *active_anim.borrow_mut() = Some(anim.clone());
            anim.play();
        }))
    } else {
        None
    };

    if let (Some(fb), Some(flip)) = (flip_btn, do_flip.as_ref().map(Rc::clone)) {
        fb.connect_clicked(move |_| flip());
    }

    // Mouse / Trackpad scroll anywhere over the carousel rides the Gaussian bell curve
    let scroll_ctrl = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
    let scroll_accum = Rc::new(Cell::new(0.0_f64));
    let cstate_scroll = Rc::clone(&cstate);
    let stage_scroll = bell_stage.clone();
    let update_scroll = update_ui_meta.clone();
    scroll_ctrl.connect_scroll(move |_, dx, dy| {
        let delta = if dy.abs() > dx.abs() { dy } else { dx };
        let next = scroll_accum.get() + delta;
        if next >= 0.45 {
            scroll_accum.set(0.0);
            cstate_scroll.borrow_mut().move_selection(1);
            update_scroll();
            stage_scroll.queue_draw();
        } else if next <= -0.45 {
            scroll_accum.set(0.0);
            cstate_scroll.borrow_mut().move_selection(-1);
            update_scroll();
            stage_scroll.queue_draw();
        } else {
            scroll_accum.set(next);
        }
        glib::Propagation::Stop
    });
    backdrop.add_controller(scroll_ctrl);

    // Smooth card hover tracking & pointer cursor on the Gaussian bell-curve stage
    let motion_ctrl = gtk4::EventControllerMotion::new();
    let update_hover = Rc::new({
        let cstate = Rc::clone(&cstate);
        let stage = bell_stage.clone();
        move |pos: Option<(f64, f64)>| {
            let mut st = cstate.borrow_mut();
            let next_hover = pos.and_then(|(px, py)| {
                st.card_rects
                    .iter()
                    .find(|(_, cx, cy, cw, ch)| {
                        px >= *cx && px <= *cx + *cw && py >= *cy && py <= *cy + *ch
                    })
                    .map(|(idx, _, _, _, _)| *idx)
            });
            if st.hovered_index != next_hover {
                st.hovered_index = next_hover;
                drop(st);
                if next_hover.is_some() {
                    stage.set_cursor(gdk::Cursor::from_name("pointer", None).as_ref());
                } else {
                    stage.set_cursor(None);
                }
                stage.queue_draw();
            }
        }
    });
    {
        let hover_enter = Rc::clone(&update_hover);
        motion_ctrl.connect_enter(move |_, x, y| hover_enter(Some((x, y))));
    }
    {
        let hover_move = Rc::clone(&update_hover);
        motion_ctrl.connect_motion(move |_, x, y| hover_move(Some((x, y))));
    }
    {
        let hover_leave = Rc::clone(&update_hover);
        motion_ctrl.connect_leave(move |_| hover_leave(None));
    }
    bell_stage.add_controller(motion_ctrl);

    // Click card to climb to bell peak; double-click to edit; click empty sky to close
    let click_stage = gtk4::GestureClick::new();
    let cstate_click = Rc::clone(&cstate);
    let stage_click = bell_stage.clone();
    let update_click = update_ui_meta.clone();
    let do_edit_click = Rc::clone(&do_edit);
    let win_stage_click = window.clone();
    click_stage.connect_pressed(move |gesture, n_press, x, y| {
        gesture.set_state(gtk4::EventSequenceState::Claimed);
        let hit = {
            let st = cstate_click.borrow();
            st.card_rects
                .iter()
                .find(|(_, cx, cy, cw, ch)| {
                    x >= *cx && x <= *cx + *cw && y >= *cy && y <= *cy + *ch
                })
                .map(|(idx, _, _, _, _)| *idx)
        };
        if let Some(idx) = hit {
            cstate_click.borrow_mut().selected = idx;
            update_click();
            stage_click.queue_draw();
            if n_press >= 2 {
                do_edit_click();
            }
        } else {
            win_stage_click.close();
        }
    });
    bell_stage.add_controller(click_stage);

    // Click in outer margin outside dock & bell stage closes carousel
    let click_outside = gtk4::GestureClick::new();
    let dock_ref = dock.clone();
    let stage_ref = bell_stage.clone();
    let backdrop_ref = backdrop.clone();
    let win_outside = window.clone();
    click_outside.connect_pressed(move |_, _, x, y| {
        let pt = graphene::Point::new(x as f32, y as f32);
        let in_dock = dock_ref
            .compute_bounds(&backdrop_ref)
            .is_some_and(|b| b.contains_point(&pt));
        let in_stage = stage_ref
            .compute_bounds(&backdrop_ref)
            .is_some_and(|b| b.contains_point(&pt));
        if !in_dock && !in_stage {
            win_outside.close();
        }
    });
    backdrop.add_controller(click_outside);

    // Keyboard navigation
    let key_ctrl = gtk4::EventControllerKey::new();
    let win_key = window.clone();
    let cstate_key = Rc::clone(&cstate);
    let stage_key = bell_stage.clone();
    let update_key = update_ui_meta.clone();
    let do_copy_key = Rc::clone(&do_copy);
    let do_edit_key = Rc::clone(&do_edit);
    let do_save_key = Rc::clone(&do_save);
    let do_delete_key = Rc::clone(&do_delete);
    let do_flip_key = do_flip.clone();
    let state_key = state.clone();

    key_ctrl.connect_key_pressed(move |_, key, _, mods| {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        match key {
            gdk::Key::Escape => {
                win_key.close();
                glib::Propagation::Stop
            }
            gdk::Key::Left | gdk::Key::Up => {
                cstate_key.borrow_mut().move_selection(-1);
                update_key();
                stage_key.queue_draw();
                glib::Propagation::Stop
            }
            gdk::Key::Right | gdk::Key::Down => {
                cstate_key.borrow_mut().move_selection(1);
                update_key();
                stage_key.queue_draw();
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                do_copy_key(true);
                glib::Propagation::Stop
            }
            gdk::Key::c | gdk::Key::C if ctrl => {
                do_copy_key(false);
                glib::Propagation::Stop
            }
            gdk::Key::s | gdk::Key::S if ctrl => {
                do_save_key();
                glib::Propagation::Stop
            }
            gdk::Key::e | gdk::Key::E => {
                do_edit_key();
                glib::Propagation::Stop
            }
            gdk::Key::Delete => {
                do_delete_key();
                glib::Propagation::Stop
            }
            gdk::Key::n | gdk::Key::N => {
                win_key.close();
                trigger_capture_flow(state_key.clone(), None);
                glib::Propagation::Stop
            }
            gdk::Key::f | gdk::Key::F | gdk::Key::Tab if !ctrl => {
                if let Some(flip) = &do_flip_key {
                    flip();
                }
                glib::Propagation::Stop
            }
            gdk::Key::comma => {
                preferences::open_preferences(state_key.clone(), Some(win_key.upcast_ref()));
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(key_ctrl);

    window.present();
    let dock_enter = dock.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(16), move || {
        dock_enter.remove_css_class(enter_class);
    });
    bell_stage.grab_focus();
}

fn outer_margins_from_size(width: i32, height: i32) -> (i32, i32) {
    let mx = ((width as f64) * 0.05).round() as i32;
    let my = ((height as f64) * 0.05).round() as i32;
    (mx.clamp(40, 180), my.clamp(28, 120))
}

fn compute_outer_margins() -> (i32, i32) {
    if let Some(display) = gdk::Display::default()
        && let Some(obj) = display.monitors().item(0)
        && let Ok(monitor) = obj.downcast::<gdk::Monitor>()
    {
        let geom = monitor.geometry();
        return outer_margins_from_size(geom.width(), geom.height());
    }
    (72, 48)
}

fn configure_dock_placement(dock: &gtk4::Box, position: CarouselPosition) {
    match position {
        CarouselPosition::Top => {
            dock.set_halign(gtk4::Align::Fill);
            dock.set_valign(gtk4::Align::Start);
            dock.set_width_request(-1);
            dock.set_margin_top(0);
            dock.set_margin_bottom(0);
            dock.set_margin_start(0);
            dock.set_margin_end(0);
        }
        CarouselPosition::Bottom => {
            dock.set_halign(gtk4::Align::Fill);
            dock.set_valign(gtk4::Align::End);
            dock.set_width_request(-1);
            dock.set_margin_top(0);
            dock.set_margin_bottom(0);
            dock.set_margin_start(0);
            dock.set_margin_end(0);
        }
        CarouselPosition::Left => {
            dock.set_halign(gtk4::Align::Start);
            dock.set_valign(gtk4::Align::Fill);
            dock.set_margin_start(0);
            dock.set_margin_top(0);
            dock.set_margin_bottom(0);
        }
        CarouselPosition::Right => {
            dock.set_halign(gtk4::Align::End);
            dock.set_valign(gtk4::Align::Fill);
            dock.set_margin_end(0);
            dock.set_margin_top(0);
            dock.set_margin_bottom(0);
        }
        CarouselPosition::Center => {
            dock.set_halign(gtk4::Align::Center);
            dock.set_valign(gtk4::Align::End);
            dock.set_width_request(920);
            dock.set_margin_bottom(0);
        }
    }
}

fn apply_flip_css(provider: &gtk4::CssProvider, dock_ty: f64, preview_ty: f64) {
    let css = format!(
        ".carousel-dock.flipping {{ transform: translateY({dock_ty:.2}px); }}\n\
         .carousel-preview-stage.flipping {{ transform: translateY({preview_ty:.2}px); }}"
    );
    provider.load_from_string(&css);
}

#[allow(clippy::too_many_arguments)]
fn compute_flip_deltas(
    old_dock_y: f64,
    old_preview_y: f64,
    cur_dock_ty: f64,
    cur_preview_ty: f64,
    container_h: f64,
    dock_h: f64,
    spacing: f64,
    next_bottom: bool,
) -> (f64, f64) {
    let (new_dock_y, new_preview_y) = if next_bottom {
        ((container_h - dock_h).max(0.0), 0.0)
    } else {
        (0.0, dock_h + spacing)
    };
    (
        (old_dock_y + cur_dock_ty) - new_dock_y,
        (old_preview_y + cur_preview_ty) - new_preview_y,
    )
}

fn ease_out_quart(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(4)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct BellCardPose {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    scale: f32,
    bell: f32,
    alpha: f32,
    corner_r: f32,
}

/// Computes the 2D Gaussian bell-curve size, position, opacity, and corner radius for a carousel card.
fn compute_bell_card_pose(
    offset: f64,
    hover_lift: f64,
    stage_w: f64,
    stage_h: f64,
    tex_w: f64,
    tex_h: f64,
    vertical: bool,
) -> BellCardPose {
    let dist = offset.abs();
    let bell = (-(dist / 1.25).powi(2)).exp();
    let scale_raw =
        0.14 + 0.54 * (-(dist / 0.92).powi(2)).exp() + 0.32 * (-(dist / 2.25).powi(2)).exp();
    let scale = (scale_raw * (1.0 + hover_lift * 0.06)).clamp(0.14, 1.04);

    let (max_w, max_h) = if vertical {
        (
            (stage_w * 0.78).clamp(320.0, 1080.0),
            (stage_h * 0.50).clamp(220.0, 620.0),
        )
    } else {
        (
            (stage_w * 0.50).clamp(380.0, 1080.0),
            (stage_h * 0.80).clamp(240.0, 820.0),
        )
    };
    let (_, _, fit_w, fit_h) =
        compute_contain_rect(max_w as f32, max_h as f32, tex_w as f32, tex_h as f32);
    let (hero_w, hero_h) = if fit_w > 0.0 && fit_h > 0.0 {
        (fit_w as f64, fit_h as f64)
    } else {
        (max_w, max_h * 0.65)
    };

    let cw = hero_w * scale;
    let ch = hero_h * scale;
    let (cx, cy) = if vertical {
        let dy = (max_h * 0.51) * (1.38 * offset).asinh();
        (
            stage_w * 0.5 + (1.0 - bell) * (stage_w * 0.10) - cw * 0.5 - hover_lift * 12.0,
            stage_h * 0.5 + dy - ch * 0.5,
        )
    } else {
        let dx = (max_w * 0.51) * (1.38 * offset).asinh();
        (
            stage_w * 0.5 + dx - cw * 0.5,
            stage_h * 0.48 + (1.0 - bell) * (stage_h * 0.14) - ch * 0.5 - hover_lift * 14.0,
        )
    };
    let alpha = (0.18 + 0.82 * (-(dist / 2.35).powi(2)).exp() + hover_lift * 0.18).clamp(0.12, 1.0);
    BellCardPose {
        x: cx as f32,
        y: cy as f32,
        w: cw as f32,
        h: ch as f32,
        scale: scale as f32,
        bell: bell as f32,
        alpha: alpha as f32,
        corner_r: (8.0 + 8.0 * bell) as f32,
    }
}

fn step_hover_lifts(lifts: &mut HashMap<usize, f64>, hovered: Option<usize>, dt: f64) -> bool {
    if let Some(idx) = hovered {
        lifts.entry(idx).or_insert(0.0);
    }
    if lifts.is_empty() {
        return false;
    }
    let factor = 1.0 - (-14.0 * dt.clamp(0.001, 0.05)).exp();
    let mut changed = false;
    let mut to_remove = Vec::new();
    for (&idx, val) in lifts.iter_mut() {
        let target = if hovered == Some(idx) { 1.0 } else { 0.0 };
        if (target - *val).abs() > 0.004 {
            let next = *val + (target - *val) * factor;
            *val = if (target - next).abs() <= 0.004 {
                target
            } else {
                next
            };
            changed = true;
        } else if (*val - target).abs() > f64::EPSILON {
            *val = target;
            changed = true;
        }
        if target == 0.0 && *val < 0.005 {
            to_remove.push(idx);
        }
    }
    for idx in to_remove {
        lifts.remove(&idx);
    }
    changed
}

fn schedule_neighbor_preloads(
    st: &mut CarouselState,
    store: &crate::history::HistoryStore,
    job_tx: &async_channel::Sender<(String, std::path::PathBuf)>,
) {
    if st.items.len() <= 1 || job_tx.is_closed() {
        return;
    }
    let len = st.items.len() as isize;
    let sel = st.selected as isize;
    for offset in [-1_isize, 1, -2, 2, -3, 3] {
        let idx = sel + offset;
        if idx >= 0 && idx < len {
            let item = &st.items[idx as usize];
            if !st.preview_cache.contains_key(&item.id)
                && st.preview_loading.insert(item.id.clone())
                && job_tx
                    .try_send((item.id.clone(), store.image_path(item)))
                    .is_err()
            {
                st.preview_loading.remove(&item.id);
                break;
            }
        }
    }
}

fn compute_contain_rect(
    bounds_w: f32,
    bounds_h: f32,
    tex_w: f32,
    tex_h: f32,
) -> (f32, f32, f32, f32) {
    if bounds_w <= 0.0 || bounds_h <= 0.0 || tex_w <= 0.0 || tex_h <= 0.0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let fit = (bounds_w / tex_w).min(bounds_h / tex_h);
    let dw = tex_w * fit;
    let dh = tex_h * fit;
    let dx = (bounds_w - dw) * 0.5;
    let dy = (bounds_h - dh) * 0.5;
    (dx, dy, dw, dh)
}

mod bell_imp {
    use super::*;

    pub struct BellCarouselCanvas {
        pub(super) cstate: RefCell<Option<Weak<RefCell<CarouselState>>>>,
        pub(super) store: RefCell<Option<crate::history::HistoryStore>>,
        pub(super) vertical: Cell<bool>,
        pub(super) open_progress: Cell<f32>,
        pub(super) last_tick_us: Cell<Option<i64>>,
    }

    impl Default for BellCarouselCanvas {
        fn default() -> Self {
            Self {
                cstate: RefCell::new(None),
                store: RefCell::new(None),
                vertical: Cell::new(false),
                open_progress: Cell::new(0.0),
                last_tick_us: Cell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BellCarouselCanvas {
        const NAME: &'static str = "VeloShotBellCarouselCanvas";
        type Type = super::BellCarouselCanvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for BellCarouselCanvas {}

    impl WidgetImpl for BellCarouselCanvas {
        fn measure(&self, _orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let widget = self.obj();
            let w = widget.width() as f32;
            let h = widget.height() as f32;
            if w <= 1.0 || h <= 1.0 {
                return;
            }

            let Some(cstate_rc) = self.cstate.borrow().as_ref().and_then(|wk| wk.upgrade()) else {
                return;
            };
            let Ok(mut st) = cstate_rc.try_borrow_mut() else {
                return;
            };
            st.card_rects.clear();

            if st.items.is_empty() {
                let msg = tr(
                    "Noch keine Screenshots in der Historie — Taste „Neu“ oder Druck drücken",
                    "No screenshots yet — click New or press Print",
                );
                let layout = widget.create_pango_layout(Some(msg));
                let (pw, ph) = layout.pixel_size();
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    (w - pw as f32) * 0.5,
                    (h - ph as f32) * 0.5,
                ));
                snapshot.append_layout(&layout, &gdk::RGBA::new(0.85, 0.87, 0.92, 0.72));
                snapshot.restore();
                return;
            }

            let visual_idx = st.visual_index;
            let selected_idx = st.selected;
            let count = st.items.len();
            let vert = self.vertical.get();

            let visible_indices: Vec<usize> = (0..count)
                .filter(|&i| (i as f64 - visual_idx).abs() <= 3.8)
                .collect();
            if let Some(store) = self.store.borrow().as_ref() {
                for &idx in &visible_indices {
                    let item = st.items[idx].clone();
                    if !st.preview_cache.contains_key(&item.id) {
                        let _ = st.get_or_load_thumb(store, &item);
                    }
                }
            }

            let mut ordered = visible_indices;
            ordered.sort_by(|&a, &b| {
                let da = (a as f64 - visual_idx).abs();
                let db = (b as f64 - visual_idx).abs();
                db.total_cmp(&da).then_with(|| b.cmp(&a))
            });

            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w, h));
            let open_prog = self.open_progress.get();
            let has_open_anim = open_prog < 0.999;
            if has_open_anim {
                let open_t = ease_out_quart(open_prog);
                let open_scale = 0.92 + 0.08 * open_t;
                snapshot.save();
                snapshot.push_opacity(open_t as f64);
                snapshot.translate(&graphene::Point::new(w * 0.5, h * 0.5));
                snapshot.scale(open_scale, open_scale);
                snapshot.translate(&graphene::Point::new(-w * 0.5, -h * 0.5));
            }

            let mut hit_rects = Vec::with_capacity(ordered.len());
            for idx in ordered {
                let offset = idx as f64 - visual_idx;
                let lift = st.hover_lifts.get(&idx).copied().unwrap_or(0.0);
                let (tex_w, tex_h, tex) = {
                    let item = &st.items[idx];
                    let t = st
                        .preview_cache
                        .get(&item.id)
                        .or_else(|| st.thumb_cache.get(&item.id));
                    let (tw, th) = if item.width > 0 && item.height > 0 {
                        (item.width as f64, item.height as f64)
                    } else if let Some(tx) = t {
                        (tx.width() as f64, tx.height() as f64)
                    } else {
                        (1600.0, 900.0)
                    };
                    (tw, th, t.cloned())
                };

                let pose =
                    compute_bell_card_pose(offset, lift, w as f64, h as f64, tex_w, tex_h, vert);
                hit_rects.push((
                    idx,
                    pose.x as f64,
                    pose.y as f64,
                    pose.w as f64,
                    pose.h as f64,
                ));

                let rect = graphene::Rect::new(pose.x, pose.y, pose.w, pose.h);
                let rounded = gsk::RoundedRect::from_rect(rect, pose.corner_r);

                // Two-layer drop shadow + luminous blue focus halo on the active peak card
                snapshot.append_outset_shadow(
                    &rounded,
                    &gdk::RGBA::new(
                        0.0,
                        0.0,
                        0.0,
                        (0.36 * pose.bell * pose.alpha).clamp(0.0, 0.65),
                    ),
                    0.0,
                    4.0 + 16.0 * pose.bell,
                    0.0,
                    10.0 + 28.0 * pose.bell,
                );
                snapshot.append_outset_shadow(
                    &rounded,
                    &gdk::RGBA::new(0.0, 0.0, 0.0, (0.24 * pose.alpha).clamp(0.0, 0.45)),
                    0.0,
                    2.0 + 4.0 * pose.bell,
                    0.0,
                    4.0 + 8.0 * pose.bell,
                );
                if idx == selected_idx {
                    snapshot.append_outset_shadow(
                        &rounded,
                        &gdk::RGBA::new(0.24, 0.62, 0.98, (0.30 * pose.alpha).clamp(0.0, 0.40)),
                        0.0,
                        0.0,
                        2.5,
                        18.0,
                    );
                }

                snapshot.push_rounded_clip(&rounded);
                snapshot.append_color(
                    &gdk::RGBA::new(0.086, 0.094, 0.125, 0.94 * pose.alpha),
                    &rect,
                );
                if let Some(tex_ref) = tex {
                    if pose.alpha < 0.999 {
                        snapshot.push_opacity(pose.alpha as f64);
                        snapshot.append_scaled_texture(
                            &tex_ref,
                            gsk::ScalingFilter::Trilinear,
                            &rect,
                        );
                        snapshot.pop();
                    } else {
                        snapshot.append_scaled_texture(
                            &tex_ref,
                            gsk::ScalingFilter::Trilinear,
                            &rect,
                        );
                    }
                }
                snapshot.pop();

                let (border_rgba, border_w) = if idx == selected_idx {
                    (
                        gdk::RGBA::new(0.431, 0.659, 0.996, (0.95 * pose.alpha).clamp(0.0, 1.0)),
                        2.2,
                    )
                } else if lift > 0.02 {
                    (
                        gdk::RGBA::new(
                            0.75,
                            0.86,
                            1.0,
                            ((0.24 + lift as f32 * 0.42) * pose.alpha).clamp(0.0, 0.90),
                        ),
                        1.5,
                    )
                } else {
                    (
                        gdk::RGBA::new(1.0, 1.0, 1.0, (0.16 * pose.alpha).clamp(0.0, 0.28)),
                        1.0,
                    )
                };
                snapshot.append_border(&rounded, &[border_w; 4], &[border_rgba; 4]);
            }

            if has_open_anim {
                snapshot.pop();
                snapshot.restore();
            }
            snapshot.pop();

            // Store front-to-back for pointer hit-testing
            hit_rects.reverse();
            st.card_rects = hit_rects;
        }
    }
}

glib::wrapper! {
    pub struct BellCarouselCanvas(ObjectSubclass<bell_imp::BellCarouselCanvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl BellCarouselCanvas {
    fn new(vertical: bool) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().vertical.set(vertical);
        obj.set_hexpand(true);
        obj.set_vexpand(true);
        obj
    }

    fn bind(&self, cstate: &Rc<RefCell<CarouselState>>, store: &crate::history::HistoryStore) {
        let imp = self.imp();
        *imp.cstate.borrow_mut() = Some(Rc::downgrade(cstate));
        *imp.store.borrow_mut() = Some(store.clone());
    }

    fn tick_open(&self, now_us: i64) -> bool {
        let imp = self.imp();
        let prog = imp.open_progress.get();
        if prog >= 1.0 {
            imp.last_tick_us.set(None);
            return false;
        }
        let dt = match imp.last_tick_us.get() {
            Some(prev) => ((now_us - prev) as f32 / 1_000_000.0).clamp(0.001, 0.05),
            None => 1.0 / 60.0,
        };
        imp.last_tick_us.set(Some(now_us));
        let next = (prog + dt / 0.24).min(1.0);
        imp.open_progress.set(next);
        if next >= 1.0 {
            imp.last_tick_us.set(None);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_bell_curve_scale_arch_and_contain_fit() {
        assert_eq!(ease_out_quart(-0.5), 0.0);
        assert_eq!(ease_out_quart(0.0), 0.0);
        assert_eq!(ease_out_quart(1.0), 1.0);
        assert_eq!(ease_out_quart(1.5), 1.0);
        let q_mid = ease_out_quart(0.5);
        assert!(q_mid > 0.9 && q_mid < 1.0);

        // Horizontal Gaussian bell curve: giant center peak tapering monotonically outward
        let p0 = compute_bell_card_pose(0.0, 0.0, 1800.0, 720.0, 1600.0, 900.0, false);
        let p1 = compute_bell_card_pose(1.0, 0.0, 1800.0, 720.0, 1600.0, 900.0, false);
        let pm1 = compute_bell_card_pose(-1.0, 0.0, 1800.0, 720.0, 1600.0, 900.0, false);
        let p2 = compute_bell_card_pose(2.0, 0.0, 1800.0, 720.0, 1600.0, 900.0, false);
        let pm2 = compute_bell_card_pose(-2.0, 0.0, 1800.0, 720.0, 1600.0, 900.0, false);
        let p3 = compute_bell_card_pose(3.0, 0.0, 1800.0, 720.0, 1600.0, 900.0, false);

        assert!((p0.scale - 1.0).abs() < 1e-5);
        assert!(p0.w > p1.w && p1.w > p2.w && p2.w > p3.w);
        assert!(p0.bell > p1.bell && p1.bell > p2.bell && p2.bell > p3.bell);
        assert!(p0.alpha > p1.alpha && p1.alpha > p2.alpha && p2.alpha > p3.alpha);
        assert!(p0.corner_r > p1.corner_r && p1.corner_r > p2.corner_r);

        // Monotonic left-to-right ordering & symmetry around stage center (900.0)
        assert!(pm2.x < pm1.x && pm1.x < p0.x && p0.x < p1.x && p1.x < p2.x);
        let c0 = p0.x + p0.w * 0.5;
        let cm1 = pm1.x + pm1.w * 0.5;
        let cp1 = p1.x + p1.w * 0.5;
        assert!((c0 - 900.0).abs() < 1e-2);
        assert!(((900.0 - cm1) - (cp1 - 900.0)).abs() < 1e-2);

        // Bell-curve vertical arch: center peak center sits higher (smaller y) than outer tails
        let cy0 = p0.y + p0.h * 0.5;
        let cy1 = p1.y + p1.h * 0.5;
        let cy2 = p2.y + p2.h * 0.5;
        assert!(cy0 < cy1 && cy1 < cy2);

        // Hover lift boosts scale and raises card
        let p1_hover = compute_bell_card_pose(1.0, 1.0, 1800.0, 720.0, 1600.0, 900.0, false);
        assert!(p1_hover.w > p1.w && p1_hover.y < p1.y && p1_hover.alpha > p1.alpha);

        // Vertical mode symmetry along Y axis
        let v0 = compute_bell_card_pose(0.0, 0.0, 1200.0, 900.0, 1600.0, 900.0, true);
        let vp1 = compute_bell_card_pose(1.0, 0.0, 1200.0, 900.0, 1600.0, 900.0, true);
        let vm1 = compute_bell_card_pose(-1.0, 0.0, 1200.0, 900.0, 1600.0, 900.0, true);
        assert!(v0.h > vp1.h && vm1.y < v0.y && v0.y < vp1.y);
        assert!(((v0.y + v0.h * 0.5) - 450.0).abs() < 1e-2);

        // Wide texture in taller box fits width and centers vertically
        let (x, y, w, h) = compute_contain_rect(800.0, 600.0, 1600.0, 800.0);
        assert_eq!((x, y, w, h), (0.0, 100.0, 800.0, 400.0));

        // Portrait texture in wide box fits height and centers horizontally
        let (px, py, pw, ph) = compute_contain_rect(800.0, 600.0, 300.0, 600.0);
        assert_eq!((px, py, pw, ph), (250.0, 0.0, 300.0, 600.0));

        // Zero dimensions do not divide by zero
        assert_eq!(
            compute_contain_rect(0.0, 600.0, 800.0, 600.0),
            (0.0, 0.0, 0.0, 0.0)
        );
        assert_eq!(
            compute_contain_rect(800.0, 600.0, 0.0, 600.0),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn five_percent_outer_margins() {
        assert_eq!(outer_margins_from_size(1920, 1080), (96, 54));
        assert_eq!(outer_margins_from_size(2560, 1440), (128, 72));
        assert_eq!(outer_margins_from_size(640, 480), (40, 28));
    }

    #[test]
    fn flip_deltas_top_bottom_and_midflight_reversal() {
        let container_h = 900.0;
        let dock_h = 240.0;
        let spacing = 14.0;

        // Top -> Bottom from rest
        let (dd_tb, dp_tb) =
            compute_flip_deltas(0.0, 254.0, 0.0, 0.0, container_h, dock_h, spacing, true);
        assert_eq!(dd_tb, -660.0);
        assert_eq!(dp_tb, 254.0);

        // Bottom -> Top from rest
        let (dd_bt, dp_bt) =
            compute_flip_deltas(660.0, 0.0, 0.0, 0.0, container_h, dock_h, spacing, false);
        assert_eq!(dd_bt, 660.0);
        assert_eq!(dp_bt, -254.0);

        // Mid-flight reversal while dock has animated halfway down from Top -> Bottom
        // Visual dock y was 660 + (-330) = 330; reversing back to Top (new_dock_y = 0) -> delta +330.
        // Visual preview y was 0 + 127 = 127; reversing back to Top (new_preview_y = 254) -> delta -127.
        let (dd_mid, dp_mid) = compute_flip_deltas(
            660.0,
            0.0,
            -330.0,
            127.0,
            container_h,
            dock_h,
            spacing,
            false,
        );
        assert_eq!(dd_mid, 330.0);
        assert_eq!(dp_mid, -127.0);
    }

    #[test]
    fn hover_lift_animates_smoothly_and_prunes_settled_entries() {
        let mut lifts = HashMap::new();
        assert!(!step_hover_lifts(&mut lifts, None, 1.0 / 60.0));
        assert!(lifts.is_empty());

        // Hovering card 2 ramps lift smoothly toward 1.0
        assert!(step_hover_lifts(&mut lifts, Some(2), 1.0 / 60.0));
        let first = lifts[&2];
        assert!(first > 0.0 && first < 1.0);

        for _ in 0..80 {
            step_hover_lifts(&mut lifts, Some(2), 1.0 / 60.0);
        }
        assert!((lifts[&2] - 1.0).abs() <= 0.005);

        // Moving pointer away settles back to 0 and prunes the map entry
        assert!(step_hover_lifts(&mut lifts, None, 1.0 / 60.0));
        for _ in 0..100 {
            step_hover_lifts(&mut lifts, None, 1.0 / 60.0);
        }
        assert!(!lifts.contains_key(&2));
    }
}
