//! 60+ FPS interactive screenshot history carousel supporting all 5 screen positions.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use gtk4::{cairo, gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use libadwaita as adw;
use libadwaita::prelude::AnimationExt;

use crate::annotations::{draw_rounded_rect, rgba_to_cairo_surface};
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
    thumb_cache: HashMap<String, cairo::ImageSurface>,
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
    ) -> Option<&cairo::ImageSurface> {
        if !self.thumb_cache.contains_key(&item.id)
            && let Ok(thumb_path) = store.ensure_thumbnail(item)
            && let Ok(dyn_img) = image::open(&thumb_path)
            && let Ok(surface) = rgba_to_cairo_surface(&dyn_img.to_rgba8())
        {
            self.thumb_cache.insert(item.id.clone(), surface);
        }
        self.thumb_cache.get(&item.id)
    }

    fn get_or_load_preview(
        &mut self,
        store: &crate::history::HistoryStore,
        item: &HistoryItem,
    ) -> Option<gdk::Texture> {
        if !self.preview_cache.contains_key(&item.id)
            && let Ok(tex) = gdk::Texture::from_filename(store.image_path(item))
        {
            self.preview_cache.insert(item.id.clone(), tex);
        }
        self.preview_cache.get(&item.id).cloned()
    }
}

/// Opens the interactive history carousel at the user-configured screen position.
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
    let hero_overlay = gtk4::Overlay::builder().hexpand(true).vexpand(true).build();
    let backdrop = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(0)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["carousel-backdrop"])
        .build();
    hero_overlay.set_child(Some(&backdrop));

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

    // Frameless layout stage spanning free space; PreviewCanvas floats above it inside hero_overlay
    let preview_stage = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["carousel-preview-stage"])
        .build();

    let preview_canvas = PreviewCanvas::new();
    preview_canvas.set_can_target(false);
    hero_overlay.add_overlay(&preview_canvas);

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
    let is_vert = position.is_vertical();
    dock.set_vexpand(is_vert);
    dock.set_hexpand(!is_vert);
    configure_dock_placement(&dock, position);

    let meta_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .halign(gtk4::Align::Start)
        .valign(gtk4::Align::End)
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

    // Carousel DrawingArea
    let drawing_area = gtk4::DrawingArea::builder()
        .hexpand(!is_vert)
        .vexpand(is_vert)
        .margin_top(if is_vert { 0 } else { 10 })
        .can_focus(true)
        .focusable(true)
        .build();
    match position {
        CarouselPosition::Top | CarouselPosition::Bottom => {
            drawing_area.set_content_height(195);
        }
        CarouselPosition::Left | CarouselPosition::Right => {
            drawing_area.set_content_width(252);
        }
        CarouselPosition::Center => {
            drawing_area.set_content_height(310);
        }
    }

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
        dock.append(&drawing_area);
        dock.append(&actions);
        meta_box.set_margin_start(14);
        meta_box.set_margin_end(12);
        meta_box.set_margin_bottom(12);
        dock.append(&meta_box);
    } else {
        dock.append(&drawing_area);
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
            content_frame.append(&preview_stage);
        }
        CarouselPosition::Bottom | CarouselPosition::Right | CarouselPosition::Center => {
            content_frame.append(&preview_stage);
            content_frame.append(&dock);
        }
    }
    toast_overlay.set_child(Some(&hero_overlay));
    preview_canvas.bind_layout(
        &hero_overlay,
        &preview_stage,
        &drawing_area,
        &cstate,
        position,
    );

    // Single reused worker on Tokio's blocking pool for neighbor preview preloading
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
                }
            }
        });
    }

    // Helper to refresh counter label, prominent date, Hero-Morph preview, and button sensitivity
    let update_ui_meta = {
        let cstate = Rc::clone(&cstate);
        let store = state.store.clone();
        let counter_lbl = counter_lbl.clone();
        let date_lbl = date_lbl.clone();
        let preview_canvas = preview_canvas.clone();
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
                let tex = st.get_or_load_preview(&store, &item);
                preview_canvas.set_preview(&item.id, tex);
                schedule_neighbor_preloads(&mut st, &store, &preload_job_tx);
            } else {
                date_lbl.set_text(tr("Verlauf", "History"));
                counter_lbl.set_text(tr(
                    "Keine Screenshots vorhanden",
                    "No screenshots in history",
                ));
                preview_canvas.clear();
            }
            drop(st);
            copy_btn.set_sensitive(has_items);
            edit_btn.set_sensitive(has_items);
            save_btn.set_sensitive(has_items);
            del_btn.set_sensitive(has_items);
        }
    };
    update_ui_meta();

    // 60+ FPS critically damped spring physics tick callback (drives both strip and Hero-Morph)
    let cstate_tick = Rc::clone(&cstate);
    let area_tick = drawing_area.clone();
    let preview_canvas_tick = preview_canvas.clone();
    drawing_area.add_tick_callback(move |area, clock| {
        let now = clock.frame_time();
        let hero_animating = preview_canvas_tick.tick(now);
        let mut st = cstate_tick.borrow_mut();
        let dt = match st.last_frame_us {
            Some(prev) => ((now - prev) as f64 / 1_000_000.0).clamp(0.001, 0.033),
            None => 1.0 / 60.0,
        };
        st.last_frame_us = Some(now);

        let target = st.selected as f64;
        let diff = target - st.visual_index;
        let mut needs_redraw = false;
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
        if needs_redraw || hero_animating {
            area.queue_draw();
            preview_canvas_tick.queue_draw();
        }
        let _ = &area_tick;
        glib::ControlFlow::Continue
    });

    // Draw function
    let cstate_draw = Rc::clone(&cstate);
    let store_draw = state.store.clone();
    let preview_draw = preview_canvas.clone();
    drawing_area.set_draw_func(move |_area, cr, width, height| {
        let w = width as f64;
        let h = height as f64;
        let mut st = cstate_draw.borrow_mut();
        st.card_rects.clear();

        if st.items.is_empty() {
            let _ = cr.save();
            cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
            cr.set_font_size(15.0);
            cr.set_source_rgba(0.85, 0.87, 0.92, 0.72);
            let msg = tr(
                "Noch keine Screenshots in der Historie — Taste „Neu“ oder Druck drücken",
                "No screenshots yet — click New or press Print",
            );
            if let Ok(ext) = cr.text_extents(msg) {
                cr.move_to((w - ext.width()) * 0.5, h * 0.5 + 5.0);
                let _ = cr.show_text(msg);
            }
            let _ = cr.restore();
            return;
        }

        let visual_idx = st.visual_index;
        let selected_idx = st.selected;
        let count = st.items.len();

        // Preload surfaces for visible items
        let visible_indices: Vec<usize> = (0..count)
            .filter(|&i| (i as f64 - visual_idx).abs() <= 4.5)
            .collect();
        for &idx in &visible_indices {
            let item = st.items[idx].clone();
            let _ = st.get_or_load_thumb(&store_draw, &item);
        }

        // Draw back-to-front so centered card sits cleanly on top
        let mut ordered = visible_indices;
        ordered.sort_by(|&a, &b| {
            let da = (a as f64 - visual_idx).abs();
            let db = (b as f64 - visual_idx).abs();
            db.total_cmp(&da)
        });

        let mut hit_rects = Vec::with_capacity(ordered.len());
        for idx in ordered {
            let lift = st.hover_lifts.get(&idx).copied().unwrap_or(0.0);
            let (cx, cy, cw, ch, alpha) = compute_card_rect(idx, visual_idx, lift, w, h, position);

            hit_rects.push((idx, cx, cy, cw, ch));

            // Card shadow
            let _ = cr.save();
            draw_rounded_rect(cr, cx + 2.0, cy + 4.0 + lift * 3.0, cw, ch, 12.0);
            cr.set_source_rgba(0.0, 0.0, 0.0, (0.35 + lift * 0.14) * alpha);
            let _ = cr.fill();
            let _ = cr.restore();

            // Card background & thumbnail (dimmed gently while physically lifted to center hero stage)
            let _ = cr.save();
            draw_rounded_rect(cr, cx, cy, cw, ch, 12.0);
            cr.clip();

            cr.set_source_rgba(0.14, 0.15, 0.19, alpha);
            cr.rectangle(cx, cy, cw, ch);
            let _ = cr.fill();

            let item_id = &st.items[idx].id;
            let dim = preview_draw.tile_dim_factor(item_id);
            let thumb_alpha = (alpha * (1.0 - dim * 0.74)).clamp(0.10, 1.0);
            if let Some(surface) = st.thumb_cache.get(item_id) {
                let sw = surface.width() as f64;
                let sh = surface.height() as f64;
                if sw > 0.0 && sh > 0.0 {
                    let fit = (cw / sw).min(ch / sh);
                    let dw = sw * fit;
                    let dh = sh * fit;
                    let dx = cx + (cw - dw) * 0.5;
                    let dy = cy + (ch - dh) * 0.5;
                    let _ = cr.save();
                    cr.translate(dx, dy);
                    cr.scale(fit, fit);
                    let _ = cr.set_source_surface(surface, 0.0, 0.0);
                    let _ = cr.paint_with_alpha(thumb_alpha);
                    let _ = cr.restore();
                }
            }
            let _ = cr.restore();

            // Soft 2-layer glow halo behind the selected card border
            if idx == selected_idx {
                for (pad, halo_alpha, lw) in [(5.0, 0.12, 4.0), (2.5, 0.24, 2.5)] {
                    let _ = cr.save();
                    draw_rounded_rect(
                        cr,
                        cx - pad,
                        cy - pad,
                        cw + pad * 2.0,
                        ch + pad * 2.0,
                        12.0 + pad * 0.6,
                    );
                    cr.set_source_rgba(0.24, 0.62, 0.98, halo_alpha);
                    cr.set_line_width(lw);
                    let _ = cr.stroke();
                    let _ = cr.restore();
                }
            }

            // Border / active focus ring / hover highlight
            let _ = cr.save();
            draw_rounded_rect(cr, cx, cy, cw, ch, 12.0);
            if idx == selected_idx {
                cr.set_source_rgba(0.35, 0.68, 1.0, 0.98);
                cr.set_line_width(3.0);
            } else if lift > 0.02 {
                let border_a = ((0.18 + lift * 0.36) * alpha).clamp(0.0, 0.85);
                cr.set_source_rgba(0.75, 0.86, 1.0, border_a);
                cr.set_line_width(1.2 + lift * 0.8);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.18 * alpha);
                cr.set_line_width(1.2);
            }
            let _ = cr.stroke();
            let _ = cr.restore();
        }
        // Store front-to-back for hit-testing
        hit_rects.reverse();
        st.card_rects = hit_rects;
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
        let area = drawing_area.clone();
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
                area.queue_draw();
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
        let preview_flip = preview_stage.clone();
        let preview_canvas_flip = preview_canvas.clone();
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
            preview_canvas_flip.set_position(next_pos);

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
            let preview_canvas_anim = preview_canvas_flip.clone();
            let target = adw::CallbackAnimationTarget::new(move |val| {
                let d_ty = delta_dock * val;
                let p_ty = delta_preview * val;
                cur_dock_tick.set(d_ty);
                cur_preview_tick.set(p_ty);
                apply_flip_css(&flip_css_tick, d_ty, p_ty);
                preview_canvas_anim.queue_draw();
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
            let preview_canvas_done = preview_canvas_flip.clone();
            anim.connect_done(move |_| {
                if anim_gen_done.get() == my_gen {
                    dock_done.remove_css_class("flipping");
                    preview_done.remove_css_class("flipping");
                    cur_dock_done.set(0.0);
                    cur_preview_done.set(0.0);
                    flip_css_done.load_from_string("");
                    *active_anim_done.borrow_mut() = None;
                    preview_canvas_done.queue_draw();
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

    // Mouse / Trackpad scroll
    let scroll_ctrl = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
    let scroll_accum = Rc::new(Cell::new(0.0_f64));
    let cstate_scroll = Rc::clone(&cstate);
    let area_scroll = drawing_area.clone();
    let update_scroll = update_ui_meta.clone();
    scroll_ctrl.connect_scroll(move |_, dx, dy| {
        let delta = if dy.abs() > dx.abs() { dy } else { dx };
        let next = scroll_accum.get() + delta;
        if next >= 0.45 {
            scroll_accum.set(0.0);
            cstate_scroll.borrow_mut().move_selection(1);
            update_scroll();
            area_scroll.queue_draw();
        } else if next <= -0.45 {
            scroll_accum.set(0.0);
            cstate_scroll.borrow_mut().move_selection(-1);
            update_scroll();
            area_scroll.queue_draw();
        } else {
            scroll_accum.set(next);
        }
        glib::Propagation::Stop
    });
    backdrop.add_controller(scroll_ctrl);

    // Smooth card hover tracking & pointer cursor
    let motion_ctrl = gtk4::EventControllerMotion::new();
    let update_hover = Rc::new({
        let cstate = Rc::clone(&cstate);
        let area = drawing_area.clone();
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
                    area.set_cursor(gdk::Cursor::from_name("pointer", None).as_ref());
                } else {
                    area.set_cursor(None);
                }
                area.queue_draw();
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
    drawing_area.add_controller(motion_ctrl);

    // Click card to select; double-click to edit
    let click_card = gtk4::GestureClick::new();
    let cstate_click = Rc::clone(&cstate);
    let area_click = drawing_area.clone();
    let update_click = update_ui_meta.clone();
    let do_edit_click = Rc::clone(&do_edit);
    click_card.connect_pressed(move |_, n_press, x, y| {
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
            area_click.queue_draw();
            if n_press >= 2 {
                do_edit_click();
            }
        }
    });
    drawing_area.add_controller(click_card);

    // Double-click floating hero preview to edit; click outside dock & hero preview closes carousel
    let click_outside = gtk4::GestureClick::new();
    let dock_ref = dock.clone();
    let backdrop_ref = backdrop.clone();
    let overlay_ref = hero_overlay.clone();
    let preview_ref = preview_canvas.clone();
    let do_edit_hero = Rc::clone(&do_edit);
    let win_outside = window.clone();
    click_outside.connect_pressed(move |_, n_press, x, y| {
        let pt_backdrop = graphene::Point::new(x as f32, y as f32);
        if dock_ref
            .compute_bounds(&backdrop_ref)
            .is_some_and(|b| b.contains_point(&pt_backdrop))
        {
            return;
        }
        let in_hero = backdrop_ref
            .compute_point(&overlay_ref, &pt_backdrop)
            .and_then(|pt_overlay| {
                preview_ref.current_hero_rect().map(|(hx, hy, hw, hh)| {
                    graphene::Rect::new(hx, hy, hw, hh).contains_point(&pt_overlay)
                })
            })
            .unwrap_or(false);
        if in_hero {
            if n_press >= 2 {
                do_edit_hero();
            }
        } else {
            win_outside.close();
        }
    });
    backdrop.add_controller(click_outside);

    // Keyboard navigation
    let key_ctrl = gtk4::EventControllerKey::new();
    let win_key = window.clone();
    let cstate_key = Rc::clone(&cstate);
    let area_key = drawing_area.clone();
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
                area_key.queue_draw();
                glib::Propagation::Stop
            }
            gdk::Key::Right | gdk::Key::Down => {
                cstate_key.borrow_mut().move_selection(1);
                update_key();
                area_key.queue_draw();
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
    drawing_area.grab_focus();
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

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn compute_card_rect(
    idx: usize,
    visual_index: f64,
    hover_lift: f64,
    area_w: f64,
    area_h: f64,
    position: CarouselPosition,
) -> (f64, f64, f64, f64, f64) {
    let vertical = position.is_vertical();
    let center_x = area_w * 0.5;
    let center_y = area_h * 0.5;
    let base_card_w = if vertical {
        (area_w - 36.0).clamp(140.0, 220.0)
    } else if position == CarouselPosition::Center {
        280.0
    } else {
        210.0
    };
    let base_card_h = if vertical {
        132.0
    } else if position == CarouselPosition::Center {
        (area_h - 46.0).clamp(140.0, 220.0)
    } else {
        (area_h - 32.0).clamp(110.0, 156.0)
    };
    let spacing = if vertical {
        base_card_h * 0.92
    } else {
        base_card_w * 0.92
    };
    let offset = idx as f64 - visual_index;
    let dist = offset.abs();
    let scale = (1.0 - dist * 0.14 + hover_lift * 0.03).clamp(0.62, 1.03);
    let alpha = (1.0 - dist * 0.24 + hover_lift * 0.12).clamp(0.22, 1.0);
    let cw = base_card_w * scale;
    let ch = base_card_h * scale;
    let (cx, cy) = if vertical {
        (
            center_x - cw * 0.5 - hover_lift * 5.0,
            center_y + offset * spacing - ch * 0.5,
        )
    } else {
        (
            center_x + offset * spacing - cw * 0.5,
            center_y - ch * 0.5 - hover_lift * 7.0,
        )
    };
    (cx, cy, cw, ch, alpha)
}

fn compute_thumb_rect_in_card(
    cx: f64,
    cy: f64,
    cw: f64,
    ch: f64,
    tex_w: f64,
    tex_h: f64,
) -> (f32, f32, f32, f32) {
    if cw <= 0.0 || ch <= 0.0 || tex_w <= 0.0 || tex_h <= 0.0 {
        return (cx as f32, cy as f32, cw.max(0.0) as f32, ch.max(0.0) as f32);
    }
    let fit = (cw / tex_w).min(ch / tex_h);
    let dw = tex_w * fit;
    let dh = tex_h * fit;
    let dx = cx + (cw - dw) * 0.5;
    let dy = cy + (ch - dh) * 0.5;
    (dx as f32, dy as f32, dw as f32, dh as f32)
}

fn compute_hero_target_rect(
    stage_x: f32,
    stage_y: f32,
    stage_w: f32,
    stage_h: f32,
    pad: f32,
    tex_w: f32,
    tex_h: f32,
) -> (f32, f32, f32, f32) {
    let inner_w = (stage_w - pad * 2.0).max(0.0);
    let inner_h = (stage_h - pad * 2.0).max(0.0);
    let (rx, ry, rw, rh) = compute_contain_rect(inner_w, inner_h, tex_w, tex_h);
    if rw <= 0.0 || rh <= 0.0 {
        return (stage_x + pad, stage_y + pad, 0.0, 0.0);
    }
    (stage_x + pad + rx, stage_y + pad + ry, rw, rh)
}

fn lerp_rect(
    from: (f32, f32, f32, f32),
    to: (f32, f32, f32, f32),
    t: f32,
    arc_y: f32,
) -> (f32, f32, f32, f32) {
    let t = t.clamp(0.0, 1.0);
    let lift = arc_y * 4.0 * t * (1.0 - t);
    (
        from.0 + (to.0 - from.0) * t,
        from.1 + (to.1 - from.1) * t + lift,
        from.2 + (to.2 - from.2) * t,
        from.3 + (to.3 - from.3) * t,
    )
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
    for offset in [-1_isize, 1, -2, 2] {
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

mod preview_imp {
    use super::*;

    #[derive(Clone)]
    pub(super) struct ActiveHero {
        pub(super) id: String,
        pub(super) tex: gdk::Texture,
        pub(super) from_rect: Option<(f32, f32, f32, f32)>,
        pub(super) progress: f32,
        pub(super) waiting_for_layout: bool,
        pub(super) last_drawn_rect: Option<(f32, f32, f32, f32)>,
    }

    #[derive(Clone)]
    pub(super) struct ReturningHero {
        pub(super) id: String,
        pub(super) tex: gdk::Texture,
        pub(super) start_rect: (f32, f32, f32, f32),
        pub(super) progress: f32,
        pub(super) last_drawn_rect: Option<(f32, f32, f32, f32)>,
    }

    pub(super) struct CardPose {
        pub(super) rect: (f32, f32, f32, f32),
        pub(super) corner_r: f32,
        pub(super) elev: f32,
        pub(super) alpha: f32,
    }

    pub struct PreviewCanvas {
        pub(super) active: RefCell<Option<ActiveHero>>,
        pub(super) returning: RefCell<Vec<ReturningHero>>,
        pub(super) overlay_ref: glib::WeakRef<gtk4::Overlay>,
        pub(super) stage_ref: glib::WeakRef<gtk4::Box>,
        pub(super) area_ref: glib::WeakRef<gtk4::DrawingArea>,
        pub(super) cstate_ref: RefCell<Option<Weak<RefCell<CarouselState>>>>,
        pub(super) position: Cell<CarouselPosition>,
        pub(super) last_tick_us: Cell<Option<i64>>,
    }

    impl Default for PreviewCanvas {
        fn default() -> Self {
            Self {
                active: RefCell::new(None),
                returning: RefCell::new(Vec::new()),
                overlay_ref: glib::WeakRef::new(),
                stage_ref: glib::WeakRef::new(),
                area_ref: glib::WeakRef::new(),
                cstate_ref: RefCell::new(None),
                position: Cell::new(CarouselPosition::Bottom),
                last_tick_us: Cell::new(None),
            }
        }
    }

    impl PreviewCanvas {
        pub(super) fn resolve_stage_target(
            &self,
            tex_w: i32,
            tex_h: i32,
        ) -> Option<(f32, f32, f32, f32)> {
            let overlay = self.overlay_ref.upgrade()?;
            let stage = self.stage_ref.upgrade()?;
            let bounds = stage.compute_bounds(&overlay)?;
            if bounds.width() <= 2.0 || bounds.height() <= 2.0 {
                return None;
            }
            Some(compute_hero_target_rect(
                bounds.x(),
                bounds.y(),
                bounds.width(),
                bounds.height(),
                16.0,
                tex_w as f32,
                tex_h as f32,
            ))
        }

        pub(super) fn resolve_tile_rect(
            &self,
            item_id: &str,
            tex_w: i32,
            tex_h: i32,
        ) -> Option<(f32, f32, f32, f32)> {
            let overlay = self.overlay_ref.upgrade()?;
            let area = self.area_ref.upgrade()?;
            let area_bounds = area.compute_bounds(&overlay)?;
            let aw = area_bounds.width() as f64;
            let ah = area_bounds.height() as f64;
            if aw <= 2.0 || ah <= 2.0 {
                return None;
            }
            let cstate_rc = self
                .cstate_ref
                .borrow()
                .as_ref()
                .and_then(|w| w.upgrade())?;
            let st = cstate_rc.try_borrow().ok()?;
            let idx = st.items.iter().position(|item| item.id == item_id)?;
            let lift = st.hover_lifts.get(&idx).copied().unwrap_or(0.0);
            let (cx, cy, cw, ch, _) =
                compute_card_rect(idx, st.visual_index, lift, aw, ah, self.position.get());
            let (tx, ty, tw, th) =
                compute_thumb_rect_in_card(cx, cy, cw, ch, tex_w as f64, tex_h as f64);
            Some((area_bounds.x() + tx, area_bounds.y() + ty, tw, th))
        }

        pub(super) fn compute_active_pose(&self, hero: &ActiveHero) -> Option<CardPose> {
            let tex_w = hero.tex.width();
            let tex_h = hero.tex.height();
            let to = self.resolve_stage_target(tex_w, tex_h)?;
            if hero.waiting_for_layout {
                let start = hero
                    .from_rect
                    .or_else(|| self.resolve_tile_rect(&hero.id, tex_w, tex_h))?;
                return Some(CardPose {
                    rect: start,
                    corner_r: 10.0,
                    elev: 0.0,
                    alpha: 1.0,
                });
            }
            let from = hero
                .from_rect
                .or_else(|| self.resolve_tile_rect(&hero.id, tex_w, tex_h))
                .unwrap_or(to);
            let t = ease_out_quart(hero.progress);
            let from_cy = from.1 + from.3 * 0.5;
            let to_cy = to.1 + to.3 * 0.5;
            let arc_y = if (from_cy - to_cy).abs() < 24.0 {
                -18.0
            } else if to_cy < from_cy {
                -24.0
            } else {
                18.0
            };
            let rect = lerp_rect(from, to, t, arc_y);
            Some(CardPose {
                rect,
                corner_r: 10.0 + 4.0 * t,
                elev: t,
                alpha: 1.0,
            })
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PreviewCanvas {
        const NAME: &'static str = "VeloShotCarouselPreviewCanvas";
        type Type = super::PreviewCanvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for PreviewCanvas {}

    impl WidgetImpl for PreviewCanvas {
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

            fn draw_floating_card(snapshot: &gtk4::Snapshot, tex: &gdk::Texture, pose: &CardPose) {
                let (x, y, rw, rh) = pose.rect;
                let corner_r = pose.corner_r;
                let elev = pose.elev;
                let alpha = pose.alpha;
                if rw <= 1.0 || rh <= 1.0 || alpha <= 0.005 {
                    return;
                }
                let g_rect = graphene::Rect::new(x, y, rw, rh);
                let rounded = gsk::RoundedRect::from_rect(g_rect, corner_r);

                if elev > 0.02 {
                    snapshot.append_outset_shadow(
                        &rounded,
                        &gdk::RGBA::new(0.0, 0.0, 0.0, (0.40 * elev * alpha).clamp(0.0, 0.65)),
                        0.0,
                        6.0 + 14.0 * elev,
                        0.0,
                        12.0 + 26.0 * elev,
                    );
                    snapshot.append_outset_shadow(
                        &rounded,
                        &gdk::RGBA::new(0.0, 0.0, 0.0, (0.24 * alpha).clamp(0.0, 0.45)),
                        0.0,
                        2.0 + 4.0 * elev,
                        0.0,
                        5.0 + 7.0 * elev,
                    );
                }

                snapshot.push_rounded_clip(&rounded);
                snapshot.append_color(&gdk::RGBA::new(0.09, 0.10, 0.13, 0.94 * alpha), &g_rect);
                if alpha < 0.999 {
                    snapshot.push_opacity(alpha as f64);
                    snapshot.append_scaled_texture(tex, gsk::ScalingFilter::Trilinear, &g_rect);
                    snapshot.pop();
                } else {
                    snapshot.append_scaled_texture(tex, gsk::ScalingFilter::Trilinear, &g_rect);
                }
                snapshot.pop();

                let border = gdk::RGBA::new(
                    1.0,
                    1.0,
                    1.0,
                    ((0.14 + 0.06 * elev) * alpha).clamp(0.0, 0.30),
                );
                snapshot.append_border(&rounded, &[1.0; 4], &[border; 4]);
            }

            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w, h));

            // Render returning screenshots flying back down into their strip tiles first
            for ret in self.returning.borrow_mut().iter_mut() {
                let tex_w = ret.tex.width();
                let tex_h = ret.tex.height();
                let t = ease_in_out_cubic(ret.progress);
                let pose = if let Some(tile) = self.resolve_tile_rect(&ret.id, tex_w, tex_h) {
                    let start_cy = ret.start_rect.1 + ret.start_rect.3 * 0.5;
                    let tile_cy = tile.1 + tile.3 * 0.5;
                    let arc_y = if tile_cy > start_cy { 16.0 } else { -12.0 };
                    let r = lerp_rect(ret.start_rect, tile, t, arc_y);
                    let el = (1.0 - t).clamp(0.0, 1.0);
                    let al =
                        (1.0 - smoothstep((ret.progress - 0.72) / 0.28) * 0.15).clamp(0.0, 1.0);
                    CardPose {
                        rect: r,
                        corner_r: 10.0 + 4.0 * el,
                        elev: el,
                        alpha: al,
                    }
                } else {
                    let scale = 1.0 - 0.14 * t;
                    let (sx, sy, sw, sh) = ret.start_rect;
                    let nw = sw * scale;
                    let nh = sh * scale;
                    let r = (sx + (sw - nw) * 0.5, sy + (sh - nh) * 0.5, nw, nh);
                    let al = (1.0 - smoothstep(ret.progress)).clamp(0.0, 1.0);
                    CardPose {
                        rect: r,
                        corner_r: 14.0,
                        elev: (1.0 - t).clamp(0.0, 1.0),
                        alpha: al,
                    }
                };
                ret.last_drawn_rect = Some(pose.rect);
                draw_floating_card(snapshot, &ret.tex, &pose);
            }

            // Render currently selected hero screenshot on top
            let pose = {
                let active_borrow = self.active.borrow();
                active_borrow
                    .as_ref()
                    .and_then(|hero| self.compute_active_pose(hero))
            };
            if let Some(ref p) = pose
                && let Some(hero) = self.active.borrow_mut().as_mut()
            {
                hero.last_drawn_rect = Some(p.rect);
                draw_floating_card(snapshot, &hero.tex, p);
            }

            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct PreviewCanvas(ObjectSubclass<preview_imp::PreviewCanvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl PreviewCanvas {
    fn new() -> Self {
        let obj: Self = glib::Object::new();
        obj.set_hexpand(true);
        obj.set_vexpand(true);
        obj
    }

    fn bind_layout(
        &self,
        overlay: &gtk4::Overlay,
        stage: &gtk4::Box,
        area: &gtk4::DrawingArea,
        cstate: &Rc<RefCell<CarouselState>>,
        position: CarouselPosition,
    ) {
        let imp = self.imp();
        imp.overlay_ref.set(Some(overlay));
        imp.stage_ref.set(Some(stage));
        imp.area_ref.set(Some(area));
        *imp.cstate_ref.borrow_mut() = Some(Rc::downgrade(cstate));
        imp.position.set(position);
    }

    fn set_position(&self, position: CarouselPosition) {
        self.imp().position.set(position);
    }

    fn current_hero_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let imp = self.imp();
        let active = imp.active.borrow();
        let hero = active.as_ref()?;
        hero.last_drawn_rect
            .or_else(|| imp.compute_active_pose(hero).map(|p| p.rect))
    }

    fn tile_dim_factor(&self, item_id: &str) -> f64 {
        let imp = self.imp();
        if let Some(hero) = imp.active.borrow().as_ref()
            && hero.id == item_id
        {
            if hero.waiting_for_layout {
                return 0.0;
            }
            return (ease_out_quart(hero.progress) as f64).clamp(0.0, 1.0);
        }
        let mut returning_dim = 0.0_f64;
        for ret in imp.returning.borrow().iter() {
            if ret.id == item_id {
                let d = (1.0 - smoothstep((ret.progress - 0.15) / 0.85)) as f64;
                returning_dim = returning_dim.max(d.clamp(0.0, 1.0));
            }
        }
        returning_dim
    }

    fn tick(&self, now_us: i64) -> bool {
        let imp = self.imp();
        let dt = match imp.last_tick_us.get() {
            Some(prev) => ((now_us - prev) as f32 / 1_000_000.0).clamp(0.001, 0.05),
            None => 1.0 / 60.0,
        };

        let mut animating = false;
        {
            let mut returning = imp.returning.borrow_mut();
            for ret in returning.iter_mut() {
                ret.progress = (ret.progress + dt / 0.30).min(1.0);
            }
            returning.retain(|ret| ret.progress < 1.0);
            if !returning.is_empty() {
                animating = true;
            }
        }

        let maybe_waiting_tex = {
            let active = imp.active.borrow();
            active.as_ref().and_then(|h| {
                if h.waiting_for_layout {
                    Some((h.id.clone(), h.tex.width(), h.tex.height()))
                } else {
                    None
                }
            })
        };
        let layout_ready = if let Some((ref id, tw, th)) = maybe_waiting_tex {
            imp.resolve_stage_target(tw, th).is_some()
                && imp.resolve_tile_rect(id, tw, th).is_some()
        } else {
            false
        };

        {
            let mut active = imp.active.borrow_mut();
            if let Some(hero) = active.as_mut() {
                if hero.waiting_for_layout {
                    if layout_ready {
                        hero.waiting_for_layout = false;
                        hero.progress = 0.0;
                    }
                    animating = true;
                } else if hero.progress < 1.0 {
                    hero.progress = (hero.progress + dt / 0.36).min(1.0);
                    animating = true;
                }
            }
        }

        if animating {
            imp.last_tick_us.set(Some(now_us));
            self.queue_draw();
        } else {
            imp.last_tick_us.set(None);
        }
        animating
    }

    fn set_preview(&self, id: &str, tex: Option<gdk::Texture>) {
        let imp = self.imp();
        if imp.active.borrow().as_ref().is_some_and(|a| a.id == id) {
            return;
        }

        let revived_from = {
            let mut returning = imp.returning.borrow_mut();
            if let Some(pos) = returning.iter().position(|r| r.id == id) {
                let entry = returning.remove(pos);
                entry.last_drawn_rect.or(Some(entry.start_rect))
            } else {
                None
            }
        };

        let prev_pose = {
            let active = imp.active.borrow();
            active.as_ref().and_then(|prev| {
                let start = prev
                    .last_drawn_rect
                    .or_else(|| imp.compute_active_pose(prev).map(|p| p.rect));
                start.map(|sr| (prev.id.clone(), prev.tex.clone(), sr))
            })
        };

        if let Some((prev_id, prev_tex, start_rect)) = prev_pose {
            let mut returning = imp.returning.borrow_mut();
            if returning.len() >= 3 {
                returning.remove(0);
            }
            returning.push(preview_imp::ReturningHero {
                id: prev_id,
                tex: prev_tex,
                start_rect,
                progress: 0.0,
                last_drawn_rect: Some(start_rect),
            });
        }

        if let Some(new_tex) = tex {
            let tw = new_tex.width();
            let th = new_tex.height();
            let waiting_for_layout = imp.resolve_stage_target(tw, th).is_none()
                || (revived_from.is_none() && imp.resolve_tile_rect(id, tw, th).is_none());
            *imp.active.borrow_mut() = Some(preview_imp::ActiveHero {
                id: id.to_string(),
                tex: new_tex,
                from_rect: revived_from,
                progress: 0.0,
                waiting_for_layout,
                last_drawn_rect: revived_from,
            });
        } else {
            *imp.active.borrow_mut() = None;
        }
        imp.last_tick_us.set(None);
        self.queue_draw();
    }

    fn clear(&self) {
        let imp = self.imp();
        let prev_pose = {
            let active = imp.active.borrow();
            active.as_ref().and_then(|prev| {
                let start = prev
                    .last_drawn_rect
                    .or_else(|| imp.compute_active_pose(prev).map(|p| p.rect));
                start.map(|sr| (prev.id.clone(), prev.tex.clone(), sr))
            })
        };
        if let Some((prev_id, prev_tex, start_rect)) = prev_pose {
            let mut returning = imp.returning.borrow_mut();
            if returning.len() >= 3 {
                returning.remove(0);
            }
            returning.push(preview_imp::ReturningHero {
                id: prev_id,
                tex: prev_tex,
                start_rect,
                progress: 0.0,
                last_drawn_rect: Some(start_rect),
            });
        }
        *imp.active.borrow_mut() = None;
        imp.last_tick_us.set(None);
        self.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hero_morph_easing_interpolation_and_layout_math() {
        assert_eq!(ease_out_quart(-0.5), 0.0);
        assert_eq!(ease_out_quart(0.0), 0.0);
        assert_eq!(ease_out_quart(1.0), 1.0);
        assert_eq!(ease_out_quart(1.5), 1.0);
        let q_mid = ease_out_quart(0.5);
        assert!(q_mid > 0.9 && q_mid < 1.0);

        assert_eq!(ease_in_out_cubic(-0.2), 0.0);
        assert_eq!(ease_in_out_cubic(0.0), 0.0);
        assert!((ease_in_out_cubic(0.5) - 0.5).abs() < 1e-6);
        assert_eq!(ease_in_out_cubic(1.0), 1.0);
        assert_eq!(ease_in_out_cubic(1.2), 1.0);

        assert_eq!(smoothstep(-0.5), 0.0);
        assert_eq!(smoothstep(0.0), 0.0);
        assert_eq!(smoothstep(0.5), 0.5);
        assert_eq!(smoothstep(1.0), 1.0);
        assert_eq!(smoothstep(1.5), 1.0);

        let from = (100.0, 500.0, 200.0, 120.0);
        let to = (200.0, 100.0, 800.0, 480.0);
        assert_eq!(lerp_rect(from, to, 0.0, -24.0), from);
        assert_eq!(lerp_rect(from, to, 1.0, -24.0), to);
        let mid = lerp_rect(from, to, 0.5, -24.0);
        assert_eq!(mid, (150.0, 276.0, 500.0, 300.0));

        // Centered selected card in bottom dock aligns cleanly around strip center
        let (cx, cy, cw, ch, alpha) =
            compute_card_rect(1, 1.0, 0.0, 1000.0, 195.0, CarouselPosition::Bottom);
        assert_eq!((cw, ch, alpha), (210.0, 156.0, 1.0));
        assert!((cx - (500.0 - 105.0)).abs() < 1e-6);
        assert!((cy - (97.5 - 78.0)).abs() < 1e-6);

        // Neighbor card shifts by spacing and scales down gently
        let (ncx, _, ncw, _, nalpha) =
            compute_card_rect(2, 1.0, 0.0, 1000.0, 195.0, CarouselPosition::Bottom);
        assert!(ncw < cw && nalpha < alpha && ncx > cx);

        // Thumbnail aspect ratio matches contain-fit inside card bounds
        let (tx, ty, tw, th) = compute_thumb_rect_in_card(cx, cy, cw, ch, 1600.0, 800.0);
        assert!((tw - 210.0).abs() < 0.01);
        assert!((th - 105.0).abs() < 0.01);
        assert!((tx - cx as f32).abs() < 0.01);
        assert!((ty - (cy as f32 + 25.5)).abs() < 0.01);

        // Stage hero target respects outer padding while centering screenshot
        let (hx, hy, hw, hh) =
            compute_hero_target_rect(100.0, 50.0, 832.0, 632.0, 16.0, 1600.0, 800.0);
        assert_eq!((hx, hy, hw, hh), (116.0, 166.0, 800.0, 400.0));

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
