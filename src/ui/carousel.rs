//! 60+ FPS interactive screenshot history carousel supporting Bell Curve, Hero Fly-Out, Classic, and Compact Floating Panel modes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use gtk4::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use libadwaita as adw;
use libadwaita::prelude::AnimationExt;

use crate::clipboard::copy_rgba_to_clipboard;
use crate::config::{CarouselPosition, CarouselStyle};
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

    fn ensure_preview_loaded(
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

#[derive(Clone)]
enum CarouselView {
    Bell {
        stage: BellCarouselCanvas,
    },
    HeroMorph {
        overlay: gtk4::Overlay,
        stage: gtk4::Box,
        strip: StripCanvas,
        hero: HeroMorphCanvas,
    },
    Classic {
        stage: gtk4::Box,
        preview_card: gtk4::Box,
        preview: ClassicPreviewCanvas,
        strip: StripCanvas,
    },
}

impl CarouselView {
    fn queue_draw(&self) {
        match self {
            Self::Bell { stage } => stage.queue_draw(),
            Self::HeroMorph { strip, hero, .. } => {
                strip.queue_draw();
                hero.queue_draw();
            }
            Self::Classic { preview, strip, .. } => {
                preview.queue_draw();
                strip.queue_draw();
            }
        }
    }

    fn stage_widget(&self) -> gtk4::Widget {
        match self {
            Self::Bell { stage } => stage.clone().upcast(),
            Self::HeroMorph { stage, .. } | Self::Classic { stage, .. } => stage.clone().upcast(),
        }
    }

    fn focus_widget(&self) -> gtk4::Widget {
        match self {
            Self::Bell { stage } => stage.clone().upcast(),
            Self::HeroMorph { strip, .. } | Self::Classic { strip, .. } => strip.clone().upcast(),
        }
    }
}

/// Opens the interactive history carousel in the configured presentation style and screen position.
pub fn open_carousel(state: AppState) {
    let (position, style) = {
        let cfg = state.config.borrow();
        (cfg.carousel_position, cfg.carousel_style)
    };
    if style == CarouselStyle::CompactPanel {
        open_compact_panel(state);
        return;
    }
    let animated = style != CarouselStyle::Classic;
    let is_vert = position.is_vertical();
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
        .orientation(if is_vert {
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

    let enter_class = match position {
        CarouselPosition::Top => "entering-top",
        CarouselPosition::Bottom => "entering-bottom",
        CarouselPosition::Left => "entering-left",
        CarouselPosition::Right => "entering-right",
        CarouselPosition::Center => "entering-center",
    };
    let dock = if animated {
        gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .css_classes(["carousel-dock", enter_class])
            .build()
    } else {
        gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .css_classes(["carousel-dock"])
            .build()
    };
    dock.set_vexpand(is_vert);
    dock.set_hexpand(!is_vert);
    configure_dock_placement(&dock, position);

    let view = match style {
        CarouselStyle::BellCurve => {
            let bell = BellCarouselCanvas::new(is_vert);
            bell.bind(&cstate, &state.store);
            bell.set_can_focus(true);
            bell.set_focusable(true);
            CarouselView::Bell { stage: bell }
        }
        CarouselStyle::HeroMorph => {
            let hero_overlay = gtk4::Overlay::builder().hexpand(true).vexpand(true).build();
            hero_overlay.set_child(Some(&backdrop));

            let preview_stage = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .hexpand(true)
                .vexpand(true)
                .build();

            let hero = HeroMorphCanvas::new();
            hero.set_can_target(false);
            hero_overlay.add_overlay(&hero);

            let strip = StripCanvas::new(position, true);
            strip.set_can_focus(true);
            strip.set_focusable(true);
            strip.set_margin_top(if is_vert { 0 } else { 10 });
            strip.bind(&cstate, &state.store, Some(&hero));
            hero.bind_layout(&hero_overlay, &preview_stage, &strip, &cstate, position);

            CarouselView::HeroMorph {
                overlay: hero_overlay,
                stage: preview_stage,
                strip,
                hero,
            }
        }
        CarouselStyle::Classic => {
            let preview_stage = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .hexpand(true)
                .vexpand(true)
                .build();
            let preview_card = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .hexpand(true)
                .vexpand(true)
                .halign(gtk4::Align::Fill)
                .valign(gtk4::Align::Fill)
                .css_classes(["carousel-preview-card"])
                .build();
            let preview = ClassicPreviewCanvas::new();
            preview_card.append(&preview);
            preview_stage.append(&preview_card);

            let strip = StripCanvas::new(position, false);
            strip.set_can_focus(true);
            strip.set_focusable(true);
            strip.set_margin_top(if is_vert { 0 } else { 10 });
            strip.bind(&cstate, &state.store, None);

            CarouselView::Classic {
                stage: preview_stage,
                preview_card,
                preview,
                strip,
            }
        }
        CarouselStyle::CompactPanel => {
            unreachable!("CompactPanel is handled by open_compact_panel")
        }
    };

    let meta_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .halign(gtk4::Align::Start)
        .valign(if is_vert || style == CarouselStyle::BellCurve {
            if is_vert {
                gtk4::Align::End
            } else {
                gtk4::Align::Center
            }
        } else {
            gtk4::Align::End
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
        .orientation(if is_vert {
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
    let flip_btn = if !is_vert {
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

    let dock_strip: Option<&StripCanvas> = match &view {
        CarouselView::Bell { .. } => None,
        CarouselView::HeroMorph { strip, .. } | CarouselView::Classic { strip, .. } => Some(strip),
    };

    if is_vert {
        let top_close = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .halign(gtk4::Align::End)
            .margin_top(10)
            .margin_end(10)
            .build();
        top_close.append(&close_btn);
        dock.append(&top_close);
        if let Some(strip) = dock_strip {
            dock.append(strip);
        } else {
            actions.set_vexpand(true);
        }
        dock.append(&actions);
        meta_box.set_margin_start(14);
        meta_box.set_margin_end(12);
        meta_box.set_margin_bottom(12);
        dock.append(&meta_box);
    } else {
        if let Some(strip) = dock_strip {
            dock.append(strip);
        }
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
            .margin_top(if dock_strip.is_some() { 0 } else { 12 })
            .margin_bottom(12)
            .build();
        footer.set_start_widget(Some(&meta_box));
        footer.set_center_widget(Some(&center_col));
        footer.set_end_widget(Some(&close_btn));
        dock.append(&footer);
    }

    let page_current_lbl = gtk4::Label::builder()
        .css_classes(["carousel-page-current"])
        .build();
    let page_sep_lbl = gtk4::Label::builder()
        .label("/")
        .css_classes(["carousel-page-sep"])
        .build();
    let page_total_lbl = gtk4::Label::builder()
        .css_classes(["carousel-page-total"])
        .build();
    let page_badge = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(7)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Start)
        .css_classes(["carousel-page-badge"])
        .can_target(false)
        .build();
    page_badge.append(&page_current_lbl);
    page_badge.append(&page_sep_lbl);
    page_badge.append(&page_total_lbl);

    let stage_widget = view.stage_widget();
    stage_widget.set_hexpand(true);
    stage_widget.set_vexpand(true);

    let stage_wrapper = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["carousel-preview-stage"])
        .build();
    stage_wrapper.append(&page_badge);
    stage_wrapper.append(&stage_widget);

    match position {
        CarouselPosition::Top | CarouselPosition::Left => {
            content_frame.append(&dock);
            content_frame.append(&stage_wrapper);
        }
        CarouselPosition::Bottom | CarouselPosition::Right | CarouselPosition::Center => {
            content_frame.append(&stage_wrapper);
            content_frame.append(&dock);
        }
    }

    if let CarouselView::HeroMorph { overlay, .. } = &view {
        toast_overlay.set_child(Some(overlay));
    } else {
        toast_overlay.set_child(Some(&backdrop));
    }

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
        let view_preload = view.clone();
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
                    view_preload.queue_draw();
                }
            }
        });
    }

    // Refresh counter label, date, active preview, preloading, and button sensitivity
    let update_ui_meta = {
        let cstate = Rc::clone(&cstate);
        let store = state.store.clone();
        let page_badge = page_badge.clone();
        let page_current_lbl = page_current_lbl.clone();
        let page_total_lbl = page_total_lbl.clone();
        let counter_lbl = counter_lbl.clone();
        let date_lbl = date_lbl.clone();
        let view = view.clone();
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
                page_current_lbl.set_text(&(sel + 1).to_string());
                page_total_lbl.set_text(&total.to_string());
                page_badge.set_visible(true);
                counter_lbl.set_text(&format!("{} × {}", item.width, item.height));
                date_lbl.set_text(&time_str);
                let tex = st.ensure_preview_loaded(&store, &item);
                match &view {
                    CarouselView::Bell { .. } => {}
                    CarouselView::HeroMorph { hero, .. } => {
                        hero.set_preview(&item.id, tex);
                    }
                    CarouselView::Classic {
                        preview_card,
                        preview,
                        ..
                    } => {
                        st.visual_index = sel as f64;
                        st.visual_velocity = 0.0;
                        preview.set_preview(tex);
                        preview_card.set_visible(true);
                    }
                }
                schedule_neighbor_preloads(&mut st, &store, &preload_job_tx);
            } else {
                page_badge.set_visible(false);
                date_lbl.set_text(tr("Verlauf", "History"));
                counter_lbl.set_text(tr(
                    "Keine Screenshots vorhanden",
                    "No screenshots in history",
                ));
                match &view {
                    CarouselView::Bell { .. } => {}
                    CarouselView::HeroMorph { hero, .. } => hero.clear(),
                    CarouselView::Classic {
                        preview_card,
                        preview,
                        ..
                    } => {
                        preview.set_preview(None);
                        preview_card.set_visible(false);
                    }
                }
            }
            drop(st);
            view.queue_draw();
            copy_btn.set_sensitive(has_items);
            edit_btn.set_sensitive(has_items);
            save_btn.set_sensitive(has_items);
            del_btn.set_sensitive(has_items);
        }
    };
    update_ui_meta();

    // 60+ FPS tick callback for animated modes (BellCurve and HeroMorph)
    if animated {
        let cstate_tick = Rc::clone(&cstate);
        let view_tick = view.clone();
        view.focus_widget().add_tick_callback(move |_, clock| {
            let now = clock.frame_time();
            let mut needs_redraw = match &view_tick {
                CarouselView::Bell { stage } => stage.tick_open(now),
                CarouselView::HeroMorph { hero, .. } => hero.tick(now),
                CarouselView::Classic { .. } => false,
            };

            let mut st = cstate_tick.borrow_mut();
            let dt = match st.last_frame_us {
                Some(prev) => ((now - prev) as f64 / 1_000_000.0).clamp(0.001, 0.033),
                None => 1.0 / 60.0,
            };
            st.last_frame_us = Some(now);

            let target = st.selected as f64;
            let diff = target - st.visual_index;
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
            drop(st);
            if needs_redraw {
                view_tick.queue_draw();
            }
            glib::ControlFlow::Continue
        });
    }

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
        let view = view.clone();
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
                view.queue_draw();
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

    let do_flip: Option<Rc<dyn Fn()>> = if !is_vert {
        let at_bottom = Rc::new(Cell::new(position != CarouselPosition::Top));
        let cur_dock_ty = Rc::new(Cell::new(0.0_f64));
        let cur_preview_ty = Rc::new(Cell::new(0.0_f64));
        let active_anim: Rc<RefCell<Option<adw::SpringAnimation>>> = Rc::new(RefCell::new(None));
        let anim_gen = Rc::new(Cell::new(0_u64));
        let dock_flip = dock.clone();
        let preview_flip = stage_wrapper.clone();
        let view_flip = view.clone();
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
            if let CarouselView::HeroMorph { hero, strip, .. } = &view_flip {
                hero.set_position(next_pos);
                strip.set_position(next_pos);
            } else if let CarouselView::Classic { strip, .. } = &view_flip {
                strip.set_position(next_pos);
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

            if !animated {
                view_flip.queue_draw();
                return;
            }

            dock_flip.add_css_class("flipping");
            preview_flip.add_css_class("flipping");
            cur_dock_ty.set(delta_dock);
            cur_preview_ty.set(delta_preview);
            apply_flip_css(&flip_css, delta_dock, delta_preview);

            let flip_css_tick = flip_css.clone();
            let cur_dock_tick = Rc::clone(&cur_dock_ty);
            let cur_preview_tick = Rc::clone(&cur_preview_ty);
            let view_anim = view_flip.clone();
            let target = adw::CallbackAnimationTarget::new(move |val| {
                let d_ty = delta_dock * val;
                let p_ty = delta_preview * val;
                cur_dock_tick.set(d_ty);
                cur_preview_tick.set(p_ty);
                apply_flip_css(&flip_css_tick, d_ty, p_ty);
                if matches!(view_anim, CarouselView::HeroMorph { .. }) {
                    view_anim.queue_draw();
                }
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
            let view_done = view_flip.clone();
            anim.connect_done(move |_| {
                if anim_gen_done.get() == my_gen {
                    dock_done.remove_css_class("flipping");
                    preview_done.remove_css_class("flipping");
                    cur_dock_done.set(0.0);
                    cur_preview_done.set(0.0);
                    flip_css_done.load_from_string("");
                    *active_anim_done.borrow_mut() = None;
                    view_done.queue_draw();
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

    // Mouse / Trackpad scroll anywhere over the backdrop/stage browses smoothly
    let scroll_ctrl = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
    let scroll_accum = Rc::new(Cell::new(0.0_f64));
    let cstate_scroll = Rc::clone(&cstate);
    let view_scroll = view.clone();
    let update_scroll = update_ui_meta.clone();
    scroll_ctrl.connect_scroll(move |_, dx, dy| {
        let delta = if dy.abs() > dx.abs() { dy } else { dx };
        let next = scroll_accum.get() + delta;
        if next >= 0.45 {
            scroll_accum.set(0.0);
            cstate_scroll.borrow_mut().move_selection(1);
            update_scroll();
            view_scroll.queue_draw();
        } else if next <= -0.45 {
            scroll_accum.set(0.0);
            cstate_scroll.borrow_mut().move_selection(-1);
            update_scroll();
            view_scroll.queue_draw();
        } else {
            scroll_accum.set(next);
        }
        glib::Propagation::Stop
    });
    backdrop.add_controller(scroll_ctrl);

    // Smooth card hover tracking & pointer cursor on the interactive card canvas
    let interactive_widget = view.focus_widget();
    let motion_ctrl = gtk4::EventControllerMotion::new();
    let update_hover = Rc::new({
        let cstate = Rc::clone(&cstate);
        let widget = interactive_widget.clone();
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
                    widget.set_cursor(gdk::Cursor::from_name("pointer", None).as_ref());
                } else {
                    widget.set_cursor(None);
                }
                widget.queue_draw();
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
    interactive_widget.add_controller(motion_ctrl);

    // Wire card click, preview double-click, and outside-click close per style
    match &view {
        CarouselView::Bell { stage } => {
            let click_stage = gtk4::GestureClick::new();
            let cstate_click = Rc::clone(&cstate);
            let stage_click = stage.clone();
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
            stage.add_controller(click_stage);

            let click_outside = gtk4::GestureClick::new();
            let dock_ref = dock.clone();
            let stage_ref = stage.clone();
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
        }
        CarouselView::HeroMorph {
            overlay,
            strip,
            hero,
            ..
        } => {
            let click_strip = gtk4::GestureClick::new();
            let cstate_click = Rc::clone(&cstate);
            let view_click = view.clone();
            let update_click = update_ui_meta.clone();
            let do_edit_click = Rc::clone(&do_edit);
            click_strip.connect_pressed(move |_, n_press, x, y| {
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
                    view_click.queue_draw();
                    if n_press >= 2 {
                        do_edit_click();
                    }
                }
            });
            strip.add_controller(click_strip);

            let click_outside = gtk4::GestureClick::new();
            let dock_ref = dock.clone();
            let backdrop_ref = backdrop.clone();
            let overlay_ref = overlay.clone();
            let hero_ref = hero.clone();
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
                        hero_ref.current_hero_rect().map(|(hx, hy, hw, hh)| {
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
        }
        CarouselView::Classic {
            preview_card,
            preview,
            strip,
            ..
        } => {
            let click_strip = gtk4::GestureClick::new();
            let cstate_click = Rc::clone(&cstate);
            let view_click = view.clone();
            let update_click = update_ui_meta.clone();
            let do_edit_click = Rc::clone(&do_edit);
            click_strip.connect_pressed(move |_, n_press, x, y| {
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
                    view_click.queue_draw();
                    if n_press >= 2 {
                        do_edit_click();
                    }
                }
            });
            strip.add_controller(click_strip);

            let click_preview = gtk4::GestureClick::new();
            let do_edit_preview = Rc::clone(&do_edit);
            click_preview.connect_pressed(move |_, n_press, _, _| {
                if n_press >= 2 {
                    do_edit_preview();
                }
            });
            preview.add_controller(click_preview);

            let click_outside = gtk4::GestureClick::new();
            let dock_ref = dock.clone();
            let preview_ref = preview_card.clone();
            let backdrop_ref = backdrop.clone();
            let win_outside = window.clone();
            click_outside.connect_pressed(move |_, _, x, y| {
                let pt = graphene::Point::new(x as f32, y as f32);
                let in_dock = dock_ref
                    .compute_bounds(&backdrop_ref)
                    .is_some_and(|b| b.contains_point(&pt));
                let in_preview = preview_ref.is_visible()
                    && preview_ref
                        .compute_bounds(&backdrop_ref)
                        .is_some_and(|b| b.contains_point(&pt));
                if !in_dock && !in_preview {
                    win_outside.close();
                }
            });
            backdrop.add_controller(click_outside);
        }
    }

    // Keyboard navigation
    let key_ctrl = gtk4::EventControllerKey::new();
    let win_key = window.clone();
    let cstate_key = Rc::clone(&cstate);
    let view_key = view.clone();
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
                view_key.queue_draw();
                glib::Propagation::Stop
            }
            gdk::Key::Right | gdk::Key::Down => {
                cstate_key.borrow_mut().move_selection(1);
                update_key();
                view_key.queue_draw();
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
    if animated {
        let dock_enter = dock.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(16), move || {
            dock_enter.remove_css_class(enter_class);
        });
    }
    interactive_widget.grab_focus();
}

const COMPACT_PANEL_WIDGET_NAME: &str = "veloshot-compact-history";

fn compute_compact_panel_size(mon_w: i32, mon_h: i32) -> (i32, i32) {
    let w = ((f64::from(mon_w) * 0.22).round() as i32).clamp(390, 460);
    let h = ((f64::from(mon_h) * 0.58).round() as i32).clamp(520, 760);
    (w.min((mon_w - 48).max(340)), h.min((mon_h - 64).max(380)))
}

fn compact_panel_default_size() -> (i32, i32) {
    if let Some(display) = gdk::Display::default()
        && let Some(obj) = display.monitors().item(0)
        && let Ok(monitor) = obj.downcast::<gdk::Monitor>()
    {
        let geom = monitor.geometry();
        return compute_compact_panel_size(geom.width(), geom.height());
    }
    (420, 620)
}

fn selected_compact_item(
    flowbox: &gtk4::FlowBox,
    items: &[HistoryItem],
) -> Option<(usize, HistoryItem)> {
    let child = flowbox.selected_children().into_iter().next()?;
    let id = child.widget_name();
    items
        .iter()
        .enumerate()
        .find(|(_, item)| item.id == id.as_str())
        .map(|(idx, item)| (idx, item.clone()))
}

/// Opens a compact, resizable floating history panel that keeps most of the desktop visible.
fn open_compact_panel(state: AppState) {
    for win in state.app.windows() {
        if win.widget_name() == COMPACT_PANEL_WIDGET_NAME {
            win.close();
        }
    }

    let (win_w, win_h) = compact_panel_default_size();
    let items: Rc<RefCell<Vec<HistoryItem>>> = Rc::new(RefCell::new(state.store.list()));

    let header = adw::HeaderBar::new();
    header.add_css_class("editor-headerbar");
    header.set_title_widget(Some(&adw::WindowTitle::new(tr("Verlauf", "History"), "")));

    let page_current_lbl = gtk4::Label::builder()
        .css_classes(["compact-page-current"])
        .build();
    let page_sep_lbl = gtk4::Label::builder()
        .label("/")
        .css_classes(["compact-page-sep"])
        .build();
    let page_total_lbl = gtk4::Label::builder()
        .css_classes(["compact-page-total"])
        .build();
    let page_badge = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .valign(gtk4::Align::Center)
        .css_classes(["compact-page-badge"])
        .build();
    page_badge.append(&page_current_lbl);
    page_badge.append(&page_sep_lbl);
    page_badge.append(&page_total_lbl);
    header.pack_start(&page_badge);

    let new_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-capture-region", 18))
        .css_classes(["editor-bar-btn", "tool-size-medium"])
        .tooltip_text(tr("Neue Aufnahme (N)", "New capture (N)"))
        .build();
    let prefs_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-settings", 18))
        .css_classes(["editor-bar-btn", "tool-size-medium"])
        .tooltip_text(tr("Einstellungen (,)", "Preferences (,)"))
        .build();
    header.pack_end(&prefs_btn);
    header.pack_end(&new_btn);

    let flowbox = gtk4::FlowBox::builder()
        .min_children_per_line(2)
        .max_children_per_line(6)
        .column_spacing(10)
        .row_spacing(10)
        .homogeneous(true)
        .selection_mode(gtk4::SelectionMode::Single)
        .activate_on_single_click(false)
        .valign(gtk4::Align::Start)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .css_classes(["compact-flowbox"])
        .build();

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .hexpand(true)
        .child(&flowbox)
        .build();

    let empty_capture_btn = gtk4::Button::builder()
        .label(tr("Bereich aufnehmen", "Capture Region"))
        .css_classes(["suggested-action", "pill"])
        .halign(gtk4::Align::Center)
        .build();
    let empty_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .valign(gtk4::Align::Center)
        .halign(gtk4::Align::Center)
        .margin_start(24)
        .margin_end(24)
        .margin_top(24)
        .margin_bottom(24)
        .build();
    empty_box.append(&icons::icon_image("jas-history", 48));
    empty_box.append(
        &gtk4::Label::builder()
            .label(tr(
                "Keine Screenshots vorhanden",
                "No screenshots in history",
            ))
            .css_classes(["title-4"])
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .build(),
    );
    empty_box.append(
        &gtk4::Label::builder()
            .label(tr(
                "Noch keine Screenshots — klicke auf Neu oder drücke Druck",
                "No screenshots yet — click New or press Print",
            ))
            .css_classes(["dim-label"])
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .build(),
    );
    empty_box.append(&empty_capture_btn);

    let stack = gtk4::Stack::builder().hexpand(true).vexpand(true).build();
    stack.add_named(&scroller, Some("grid"));
    stack.add_named(&empty_box, Some("empty"));

    let meta_lbl = gtk4::Label::builder()
        .css_classes(["compact-meta-label"])
        .halign(gtk4::Align::Center)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();

    let copy_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-copy", 22))
        .tooltip_text(tr(
            "In Zwischenablage kopieren (Enter / Strg+C)",
            "Copy to clipboard (Enter / Ctrl+C)",
        ))
        .css_classes([
            "carousel-action-btn",
            "carousel-action-primary",
            "compact-action-btn",
        ])
        .build();
    let edit_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-edit", 22))
        .tooltip_text(tr("Im Editor öffnen (E)", "Open in editor (E)"))
        .css_classes(["carousel-action-btn", "compact-action-btn"])
        .build();
    let save_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-save", 22))
        .tooltip_text(tr("Speichern unter… (Strg+S)", "Save as… (Ctrl+S)"))
        .css_classes(["carousel-action-btn", "compact-action-btn"])
        .build();
    let del_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-delete", 22))
        .tooltip_text(tr("Löschen (Entf)", "Delete (Del)"))
        .css_classes([
            "carousel-action-btn",
            "carousel-action-danger",
            "compact-action-btn",
        ])
        .build();

    let btn_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::Center)
        .build();
    btn_row.append(&copy_btn);
    btn_row.append(&edit_btn);
    btn_row.append(&save_btn);
    btn_row.append(&del_btn);

    let footer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(7)
        .css_classes(["compact-action-bar"])
        .build();
    footer.append(&meta_lbl);
    footer.append(&btn_row);

    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(0)
        .hexpand(true)
        .vexpand(true)
        .build();
    root.append(&header);
    root.append(&stack);
    root.append(&footer);

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&root));

    let window = adw::ApplicationWindow::builder()
        .application(&state.app)
        .title(format!("{} — VeloShot", tr("Verlauf", "History")))
        .icon_name(crate::config::APP_ID)
        .default_width(win_w)
        .default_height(win_h)
        .css_classes(["compact-history-window"])
        .content(&toast_overlay)
        .build();
    window.set_widget_name(COMPACT_PANEL_WIDGET_NAME);
    window.set_size_request(340, 380);

    let update_ui_meta = Rc::new({
        let items = Rc::clone(&items);
        let flowbox = flowbox.clone();
        let stack = stack.clone();
        let page_badge = page_badge.clone();
        let page_current_lbl = page_current_lbl.clone();
        let page_total_lbl = page_total_lbl.clone();
        let meta_lbl = meta_lbl.clone();
        let copy_btn = copy_btn.clone();
        let edit_btn = edit_btn.clone();
        let save_btn = save_btn.clone();
        let del_btn = del_btn.clone();
        move || {
            let list = items.borrow();
            let total = list.len();
            if total == 0 {
                stack.set_visible_child_name("empty");
                page_badge.set_visible(false);
                meta_lbl.set_text("");
                copy_btn.set_sensitive(false);
                edit_btn.set_sensitive(false);
                save_btn.set_sensitive(false);
                del_btn.set_sensitive(false);
                return;
            }
            stack.set_visible_child_name("grid");
            page_badge.set_visible(true);
            if let Some((idx, item)) = selected_compact_item(&flowbox, &list) {
                page_current_lbl.set_text(&(idx + 1).to_string());
                page_total_lbl.set_text(&total.to_string());
                meta_lbl.set_text(&format!(
                    "{}  •  {} × {}",
                    item.formatted_time(),
                    item.width,
                    item.height
                ));
                copy_btn.set_sensitive(true);
                edit_btn.set_sensitive(true);
                save_btn.set_sensitive(true);
                del_btn.set_sensitive(true);
            } else {
                page_current_lbl.set_text("—");
                page_total_lbl.set_text(&total.to_string());
                meta_lbl.set_text("");
                copy_btn.set_sensitive(false);
                edit_btn.set_sensitive(false);
                save_btn.set_sensitive(false);
                del_btn.set_sensitive(false);
            }
        }
    });

    let copy_flash_gen = Rc::new(Cell::new(0_u64));
    let do_copy = Rc::new({
        let items = Rc::clone(&items);
        let flowbox = flowbox.clone();
        let store = state.store.clone();
        let toast_overlay = toast_overlay.clone();
        let window = window.clone();
        let copy_btn_flash = copy_btn.clone();
        let copy_flash_gen = Rc::clone(&copy_flash_gen);
        move |close_after: bool| {
            let item = {
                let list = items.borrow();
                selected_compact_item(&flowbox, &list).map(|(_, it)| it)
            };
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
                            22,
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
        let items = Rc::clone(&items);
        let flowbox = flowbox.clone();
        let state = state.clone();
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        move || {
            let item = {
                let list = items.borrow();
                selected_compact_item(&flowbox, &list).map(|(_, it)| it)
            };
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
        let items = Rc::clone(&items);
        let flowbox = flowbox.clone();
        let state = state.clone();
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        move || {
            let item = {
                let list = items.borrow();
                selected_compact_item(&flowbox, &list).map(|(_, it)| it)
            };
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
        let items = Rc::clone(&items);
        let flowbox = flowbox.clone();
        let store = state.store.clone();
        let update_ui_meta = Rc::clone(&update_ui_meta);
        let toast_overlay = toast_overlay.clone();
        move || {
            let selected_child = flowbox.selected_children().into_iter().next();
            let selected = {
                let list = items.borrow();
                selected_compact_item(&flowbox, &list)
            };
            if let (Some(child), Some((idx, item))) = (selected_child, selected) {
                if let Err(err) = store.delete(&item.id) {
                    toast_overlay.add_toast(plain_toast(&format!(
                        "{}: {err}",
                        tr("Löschen fehlgeschlagen", "Delete failed")
                    )));
                    return;
                }
                flowbox.remove(&child);
                let new_len = {
                    let mut list = items.borrow_mut();
                    list.retain(|i| i.id != item.id);
                    list.len()
                };
                if new_len > 0 {
                    let next_idx = idx.min(new_len - 1) as i32;
                    if let Some(next_child) = flowbox.child_at_index(next_idx) {
                        flowbox.select_child(&next_child);
                        next_child.grab_focus();
                    }
                }
                update_ui_meta();
            }
        }
    });

    type CompactThumbSlot = (gtk4::Picture, Rc<RefCell<Option<gdk::Texture>>>);
    let mut missing_thumb_jobs: Vec<HistoryItem> = Vec::new();
    let mut missing_thumb_targets: HashMap<String, CompactThumbSlot> = HashMap::new();

    for item in items.borrow().iter() {
        let thumb_path = state.store.thumbnail_path(item);
        let thumb_tex = thumb_path
            .is_file()
            .then(|| gdk::Texture::from_filename(&thumb_path).ok())
            .flatten();
        let drag_tex: Rc<RefCell<Option<gdk::Texture>>> = Rc::new(RefCell::new(thumb_tex.clone()));

        let picture = gtk4::Picture::builder()
            .content_fit(gtk4::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        if let Some(ref tex) = thumb_tex {
            picture.set_paintable(Some(tex));
        } else {
            missing_thumb_jobs.push(item.clone());
            missing_thumb_targets.insert(item.id.clone(), (picture.clone(), Rc::clone(&drag_tex)));
        }

        let thumb_frame = gtk4::Box::builder()
            .css_classes(["compact-thumb-frame"])
            .height_request(104)
            .overflow(gtk4::Overflow::Hidden)
            .build();
        thumb_frame.append(&picture);

        let local_time = item
            .created_at
            .with_timezone(&chrono::Local)
            .format("%d.%m. %H:%M")
            .to_string();
        let time_lbl = gtk4::Label::builder()
            .label(&local_time)
            .css_classes(["compact-card-time"])
            .hexpand(true)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        let dims_lbl = gtk4::Label::builder()
            .label(format!("{}×{}", item.width, item.height))
            .css_classes(["compact-card-dims"])
            .xalign(1.0)
            .build();
        let card_meta_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();
        card_meta_row.append(&time_lbl);
        card_meta_row.append(&dims_lbl);

        let card_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(5)
            .margin_start(6)
            .margin_end(6)
            .margin_top(6)
            .margin_bottom(6)
            .tooltip_text(format!(
                "{}  •  {} × {}",
                item.formatted_time(),
                item.width,
                item.height
            ))
            .build();
        card_box.append(&thumb_frame);
        card_box.append(&card_meta_row);

        let child = gtk4::FlowBoxChild::builder()
            .css_classes(["compact-history-card"])
            .child(&card_box)
            .build();
        child.set_widget_name(&item.id);

        // Drag-and-drop file export straight from the compact panel
        let drag_source = gtk4::DragSource::new();
        drag_source.set_actions(gdk::DragAction::COPY);
        let img_path = state.store.image_path(item);
        let drag_tex_prepare = Rc::clone(&drag_tex);
        drag_source.connect_prepare(move |src, _, _| {
            if let Some(ref tex) = *drag_tex_prepare.borrow() {
                src.set_icon(Some(tex), 0, 0);
            }
            let file = gtk4::gio::File::for_path(&img_path);
            let file_list = gdk::FileList::from_array(&[file]);
            Some(gdk::ContentProvider::for_value(&file_list.to_value()))
        });
        card_box.add_controller(drag_source);

        // Double-click opens in editor
        let click = gtk4::GestureClick::new();
        let flowbox_dbl = flowbox.clone();
        let child_dbl = child.clone();
        let do_edit_dbl = Rc::clone(&do_edit);
        click.connect_pressed(move |_, n_press, _, _| {
            if n_press >= 2 {
                flowbox_dbl.select_child(&child_dbl);
                do_edit_dbl();
            }
        });
        card_box.add_controller(click);

        flowbox.append(&child);
    }

    if !missing_thumb_jobs.is_empty() {
        let (thumb_tx, thumb_rx) = async_channel::unbounded::<(String, std::path::PathBuf)>();
        let thumb_tx_close = thumb_tx.clone();
        window.connect_destroy(move |_| {
            thumb_tx_close.close();
        });

        let store_bg = state.store.clone();
        crate::capture::tokio_runtime().spawn_blocking(move || {
            for item in missing_thumb_jobs {
                if thumb_tx.is_closed() {
                    break;
                }
                if let Ok(path) = store_bg.ensure_thumbnail(&item)
                    && thumb_tx.send_blocking((item.id, path)).is_err()
                {
                    break;
                }
            }
        });

        glib::spawn_future_local(async move {
            while let Ok((id, path)) = thumb_rx.recv().await {
                if let Some((picture, drag_tex)) = missing_thumb_targets.remove(&id)
                    && let Ok(tex) = gdk::Texture::from_filename(&path)
                {
                    picture.set_paintable(Some(&tex));
                    *drag_tex.borrow_mut() = Some(tex);
                }
            }
        });
    }

    {
        let update_sel = Rc::clone(&update_ui_meta);
        flowbox.connect_selected_children_changed(move |_| {
            update_sel();
        });
    }

    if let Some(first_child) = flowbox.child_at_index(0) {
        flowbox.select_child(&first_child);
    }
    update_ui_meta();

    // Wire action buttons
    {
        let do_copy = Rc::clone(&do_copy);
        copy_btn.connect_clicked(move |_| do_copy(false));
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
        let state_empty = state.clone();
        let win_empty = window.clone();
        empty_capture_btn.connect_clicked(move |_| {
            win_empty.close();
            trigger_capture_flow(state_empty.clone(), None);
        });
    }
    {
        let state_prefs = state.clone();
        let win_prefs = window.clone();
        prefs_btn.connect_clicked(move |_| {
            preferences::open_preferences(state_prefs.clone(), Some(win_prefs.upcast_ref()));
        });
    }

    // Keyboard shortcuts (capture phase so Esc/Enter/C/E/Del/N work while FlowBox holds focus)
    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let win_key = window.clone();
    let state_key = state.clone();
    key_ctrl.connect_key_pressed(move |_, key, _, mods| {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        match key {
            gdk::Key::Escape => {
                win_key.close();
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                do_copy(true);
                glib::Propagation::Stop
            }
            gdk::Key::c | gdk::Key::C if ctrl => {
                do_copy(false);
                glib::Propagation::Stop
            }
            gdk::Key::s | gdk::Key::S if ctrl => {
                do_save();
                glib::Propagation::Stop
            }
            gdk::Key::e | gdk::Key::E if !ctrl => {
                do_edit();
                glib::Propagation::Stop
            }
            gdk::Key::Delete | gdk::Key::KP_Delete => {
                do_delete();
                glib::Propagation::Stop
            }
            gdk::Key::n | gdk::Key::N if !ctrl => {
                win_key.close();
                trigger_capture_flow(state_key.clone(), None);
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
    if let Some(first_child) = flowbox.child_at_index(0) {
        first_child.grab_focus();
    }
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
        0.14 + 0.56 * (-(dist / 0.88).powi(2)).exp() + 0.30 * (-(dist / 2.20).powi(2)).exp();
    let scale = (scale_raw * (1.0 + hover_lift * 0.06)).clamp(0.14, 1.04);

    let (max_w, max_h) = if vertical {
        ((stage_w * 0.86).max(360.0), (stage_h * 0.62).max(260.0))
    } else {
        ((stage_w * 0.62).max(460.0), (stage_h * 0.90).max(300.0))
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
        let dy = (stage_h * 0.232) * (1.46 * offset).asinh();
        (
            stage_w * 0.50 + (1.0 - bell) * (stage_w * 0.10) - cw * 0.5 - hover_lift * 12.0,
            stage_h * 0.50 + dy - ch * 0.5,
        )
    } else {
        let dx = (stage_w * 0.232) * (1.46 * offset).asinh();
        (
            stage_w * 0.50 + dx - cw * 0.5,
            stage_h * 0.50 + (1.0 - bell) * (stage_h * 0.12) - ch * 0.5 - hover_lift * 14.0,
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

fn compute_strip_card_rect(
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

#[allow(clippy::too_many_arguments)]
fn draw_gpu_rounded_card(
    snapshot: &gtk4::Snapshot,
    tex: Option<&gdk::Texture>,
    rect: (f32, f32, f32, f32),
    corner_r: f32,
    border_rgba: gdk::RGBA,
    border_w: f32,
    tex_alpha: f32,
    bg_alpha: f32,
) {
    let (x, y, rw, rh) = rect;
    if rw <= 1.0 || rh <= 1.0 || bg_alpha <= 0.005 {
        return;
    }
    let g_rect = graphene::Rect::new(x, y, rw, rh);
    let rounded = gsk::RoundedRect::from_rect(g_rect, corner_r);

    snapshot.push_rounded_clip(&rounded);
    snapshot.append_color(&gdk::RGBA::new(0.09, 0.10, 0.13, 0.94 * bg_alpha), &g_rect);
    if let Some(tex_ref) = tex {
        let (rx, ry, tw, th) =
            compute_contain_rect(rw, rh, tex_ref.width() as f32, tex_ref.height() as f32);
        if tw > 0.0 && th > 0.0 {
            let draw_rect = graphene::Rect::new(x + rx, y + ry, tw, th);
            if tex_alpha < 0.999 {
                snapshot.push_opacity(tex_alpha as f64);
                snapshot.append_scaled_texture(tex_ref, gsk::ScalingFilter::Trilinear, &draw_rect);
                snapshot.pop();
            } else {
                snapshot.append_scaled_texture(tex_ref, gsk::ScalingFilter::Trilinear, &draw_rect);
            }
        }
    }
    snapshot.pop();
    snapshot.append_border(&rounded, &[border_w; 4], &[border_rgba; 4]);
}

fn draw_card_border_and_glow(
    snapshot: &gtk4::Snapshot,
    rect: (f32, f32, f32, f32),
    corner_r: f32,
    is_selected: bool,
    lift: f64,
    alpha: f32,
) -> (gdk::RGBA, f32) {
    if is_selected {
        let rounded = gsk::RoundedRect::from_rect(
            graphene::Rect::new(rect.0, rect.1, rect.2, rect.3),
            corner_r,
        );
        snapshot.append_outset_shadow(
            &rounded,
            &gdk::RGBA::new(0.24, 0.62, 0.98, (0.30 * alpha).clamp(0.0, 0.42)),
            0.0,
            0.0,
            2.5,
            16.0,
        );
        (
            gdk::RGBA::new(0.431, 0.659, 0.996, (0.96 * alpha).clamp(0.0, 1.0)),
            2.4,
        )
    } else if lift > 0.02 {
        (
            gdk::RGBA::new(
                0.75,
                0.86,
                1.0,
                ((0.24 + lift as f32 * 0.42) * alpha).clamp(0.0, 0.90),
            ),
            1.5,
        )
    } else {
        (
            gdk::RGBA::new(1.0, 1.0, 1.0, (0.16 * alpha).clamp(0.0, 0.28)),
            1.0,
        )
    }
}

fn draw_empty_history_hint(snapshot: &gtk4::Snapshot, widget: &gtk4::Widget, w: f32, h: f32) {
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
                draw_empty_history_hint(snapshot, widget.upcast_ref(), w, h);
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
                let rect = (pose.x, pose.y, pose.w, pose.h);
                hit_rects.push((
                    idx,
                    pose.x as f64,
                    pose.y as f64,
                    pose.w as f64,
                    pose.h as f64,
                ));

                let rounded = gsk::RoundedRect::from_rect(
                    graphene::Rect::new(pose.x, pose.y, pose.w, pose.h),
                    pose.corner_r,
                );
                snapshot.append_outset_shadow(
                    &rounded,
                    &gdk::RGBA::new(
                        0.0,
                        0.0,
                        0.0,
                        (0.38 * pose.bell * pose.alpha).clamp(0.0, 0.65),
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

                let (border_rgba, border_w) = draw_card_border_and_glow(
                    snapshot,
                    rect,
                    pose.corner_r,
                    idx == selected_idx,
                    lift,
                    pose.alpha,
                );
                draw_gpu_rounded_card(
                    snapshot,
                    tex.as_ref(),
                    rect,
                    pose.corner_r,
                    border_rgba,
                    border_w,
                    pose.alpha,
                    pose.alpha,
                );
            }

            if has_open_anim {
                snapshot.pop();
                snapshot.restore();
            }
            snapshot.pop();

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

mod strip_imp {
    use super::*;

    pub struct StripCanvas {
        pub(super) cstate: RefCell<Option<Weak<RefCell<CarouselState>>>>,
        pub(super) store: RefCell<Option<crate::history::HistoryStore>>,
        pub(super) hero: RefCell<Option<super::HeroMorphCanvas>>,
        pub(super) position: Cell<CarouselPosition>,
        pub(super) animated: Cell<bool>,
    }

    impl Default for StripCanvas {
        fn default() -> Self {
            Self {
                cstate: RefCell::new(None),
                store: RefCell::new(None),
                hero: RefCell::new(None),
                position: Cell::new(CarouselPosition::Bottom),
                animated: Cell::new(true),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for StripCanvas {
        const NAME: &'static str = "VeloShotCarouselStripCanvas";
        type Type = super::StripCanvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for StripCanvas {}

    impl WidgetImpl for StripCanvas {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match (self.position.get(), orientation) {
                (CarouselPosition::Top | CarouselPosition::Bottom, gtk4::Orientation::Vertical) => {
                    (195, 195, -1, -1)
                }
                (CarouselPosition::Center, gtk4::Orientation::Vertical) => (310, 310, -1, -1),
                (
                    CarouselPosition::Left | CarouselPosition::Right,
                    gtk4::Orientation::Horizontal,
                ) => (252, 252, -1, -1),
                _ => (0, 640, -1, -1),
            }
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
                draw_empty_history_hint(snapshot, widget.upcast_ref(), w, h);
                return;
            }

            let visual_idx = st.visual_index;
            let selected_idx = st.selected;
            let count = st.items.len();
            let pos = self.position.get();
            let animated = self.animated.get();

            let visible_indices: Vec<usize> = (0..count)
                .filter(|&i| (i as f64 - visual_idx).abs() <= 4.5)
                .collect();
            if let Some(store) = self.store.borrow().as_ref() {
                for &idx in &visible_indices {
                    let item = st.items[idx].clone();
                    let _ = st.get_or_load_thumb(store, &item);
                }
            }

            let mut ordered = visible_indices;
            ordered.sort_by(|&a, &b| {
                let da = (a as f64 - visual_idx).abs();
                let db = (b as f64 - visual_idx).abs();
                db.total_cmp(&da).then_with(|| b.cmp(&a))
            });

            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w, h));
            let hero_opt = self.hero.borrow().clone();
            let mut hit_rects = Vec::with_capacity(ordered.len());
            for idx in ordered {
                let lift = if animated {
                    st.hover_lifts.get(&idx).copied().unwrap_or(0.0)
                } else {
                    0.0
                };
                let (cx, cy, cw, ch, alpha) =
                    compute_strip_card_rect(idx, visual_idx, lift, w as f64, h as f64, pos);
                hit_rects.push((idx, cx, cy, cw, ch));

                let rect = (cx as f32, cy as f32, cw as f32, ch as f32);
                let rounded = gsk::RoundedRect::from_rect(
                    graphene::Rect::new(rect.0, rect.1, rect.2, rect.3),
                    12.0,
                );
                snapshot.append_outset_shadow(
                    &rounded,
                    &gdk::RGBA::new(0.0, 0.0, 0.0, ((0.30 + lift * 0.14) * alpha) as f32),
                    1.5,
                    3.0 + (lift * 3.0) as f32,
                    0.0,
                    8.0,
                );

                let visual_hover = if animated {
                    lift
                } else if st.hovered_index == Some(idx) {
                    0.75
                } else {
                    0.0
                };
                let (border_rgba, border_w) = draw_card_border_and_glow(
                    snapshot,
                    rect,
                    12.0,
                    idx == selected_idx,
                    visual_hover,
                    alpha as f32,
                );

                let item_id = &st.items[idx].id;
                let dim = hero_opt
                    .as_ref()
                    .map(|h| h.tile_dim_factor(item_id))
                    .unwrap_or(0.0);
                let thumb_alpha = (alpha * (1.0 - dim * 0.74)).clamp(0.10, 1.0) as f32;
                let tex = st.thumb_cache.get(item_id).cloned();
                draw_gpu_rounded_card(
                    snapshot,
                    tex.as_ref(),
                    rect,
                    12.0,
                    border_rgba,
                    border_w,
                    thumb_alpha,
                    alpha as f32,
                );
            }
            snapshot.pop();

            hit_rects.reverse();
            st.card_rects = hit_rects;
        }
    }
}

glib::wrapper! {
    pub struct StripCanvas(ObjectSubclass<strip_imp::StripCanvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl StripCanvas {
    fn new(position: CarouselPosition, animated: bool) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        imp.position.set(position);
        imp.animated.set(animated);
        let vert = position.is_vertical();
        obj.set_hexpand(!vert);
        obj.set_vexpand(vert);
        obj
    }

    fn bind(
        &self,
        cstate: &Rc<RefCell<CarouselState>>,
        store: &crate::history::HistoryStore,
        hero: Option<&HeroMorphCanvas>,
    ) {
        let imp = self.imp();
        *imp.cstate.borrow_mut() = Some(Rc::downgrade(cstate));
        *imp.store.borrow_mut() = Some(store.clone());
        *imp.hero.borrow_mut() = hero.cloned();
    }

    fn set_position(&self, position: CarouselPosition) {
        self.imp().position.set(position);
        self.queue_resize();
    }
}

mod classic_imp {
    use super::*;

    #[derive(Default)]
    pub struct ClassicPreviewCanvas {
        pub(super) tex: RefCell<Option<gdk::Texture>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ClassicPreviewCanvas {
        const NAME: &'static str = "VeloShotCarouselClassicPreviewCanvas";
        type Type = super::ClassicPreviewCanvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for ClassicPreviewCanvas {}

    impl WidgetImpl for ClassicPreviewCanvas {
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
            if let Some(tex) = self.tex.borrow().as_ref() {
                let (rx, ry, rw, rh) =
                    compute_contain_rect(w, h, tex.width() as f32, tex.height() as f32);
                if rw > 0.0 && rh > 0.0 {
                    snapshot.append_scaled_texture(
                        tex,
                        gsk::ScalingFilter::Trilinear,
                        &graphene::Rect::new(rx, ry, rw, rh),
                    );
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct ClassicPreviewCanvas(ObjectSubclass<classic_imp::ClassicPreviewCanvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl ClassicPreviewCanvas {
    fn new() -> Self {
        let obj: Self = glib::Object::new();
        obj.set_hexpand(true);
        obj.set_vexpand(true);
        obj
    }

    fn set_preview(&self, tex: Option<gdk::Texture>) {
        *self.imp().tex.borrow_mut() = tex;
        self.queue_draw();
    }
}

mod hero_imp {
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

    pub(super) struct HeroPose {
        pub(super) rect: (f32, f32, f32, f32),
        pub(super) corner_r: f32,
        pub(super) elev: f32,
        pub(super) alpha: f32,
    }

    pub struct HeroMorphCanvas {
        pub(super) active: RefCell<Option<ActiveHero>>,
        pub(super) returning: RefCell<Vec<ReturningHero>>,
        pub(super) overlay_ref: glib::WeakRef<gtk4::Overlay>,
        pub(super) stage_ref: glib::WeakRef<gtk4::Box>,
        pub(super) strip_ref: glib::WeakRef<super::StripCanvas>,
        pub(super) cstate_ref: RefCell<Option<Weak<RefCell<CarouselState>>>>,
        pub(super) position: Cell<CarouselPosition>,
        pub(super) last_tick_us: Cell<Option<i64>>,
    }

    impl Default for HeroMorphCanvas {
        fn default() -> Self {
            Self {
                active: RefCell::new(None),
                returning: RefCell::new(Vec::new()),
                overlay_ref: glib::WeakRef::new(),
                stage_ref: glib::WeakRef::new(),
                strip_ref: glib::WeakRef::new(),
                cstate_ref: RefCell::new(None),
                position: Cell::new(CarouselPosition::Bottom),
                last_tick_us: Cell::new(None),
            }
        }
    }

    impl HeroMorphCanvas {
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
            let strip = self.strip_ref.upgrade()?;
            let area_bounds = strip.compute_bounds(&overlay)?;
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
                compute_strip_card_rect(idx, st.visual_index, lift, aw, ah, self.position.get());
            let (tx, ty, tw, th) =
                compute_thumb_rect_in_card(cx, cy, cw, ch, tex_w as f64, tex_h as f64);
            Some((area_bounds.x() + tx, area_bounds.y() + ty, tw, th))
        }

        pub(super) fn compute_active_pose(&self, hero: &ActiveHero) -> Option<HeroPose> {
            let tex_w = hero.tex.width();
            let tex_h = hero.tex.height();
            let to = self.resolve_stage_target(tex_w, tex_h)?;
            if hero.waiting_for_layout {
                let start = hero
                    .from_rect
                    .or_else(|| self.resolve_tile_rect(&hero.id, tex_w, tex_h))?;
                return Some(HeroPose {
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
            Some(HeroPose {
                rect,
                corner_r: 10.0 + 4.0 * t,
                elev: t,
                alpha: 1.0,
            })
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HeroMorphCanvas {
        const NAME: &'static str = "VeloShotCarouselHeroMorphCanvas";
        type Type = super::HeroMorphCanvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for HeroMorphCanvas {}

    impl WidgetImpl for HeroMorphCanvas {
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

            fn draw_hero_card(snapshot: &gtk4::Snapshot, tex: &gdk::Texture, pose: &HeroPose) {
                let (x, y, rw, rh) = pose.rect;
                if rw <= 1.0 || rh <= 1.0 || pose.alpha <= 0.005 {
                    return;
                }
                let rounded =
                    gsk::RoundedRect::from_rect(graphene::Rect::new(x, y, rw, rh), pose.corner_r);
                if pose.elev > 0.02 {
                    snapshot.append_outset_shadow(
                        &rounded,
                        &gdk::RGBA::new(
                            0.0,
                            0.0,
                            0.0,
                            (0.40 * pose.elev * pose.alpha).clamp(0.0, 0.65),
                        ),
                        0.0,
                        6.0 + 14.0 * pose.elev,
                        0.0,
                        12.0 + 26.0 * pose.elev,
                    );
                    snapshot.append_outset_shadow(
                        &rounded,
                        &gdk::RGBA::new(0.0, 0.0, 0.0, (0.24 * pose.alpha).clamp(0.0, 0.45)),
                        0.0,
                        2.0 + 4.0 * pose.elev,
                        0.0,
                        5.0 + 7.0 * pose.elev,
                    );
                }
                let border = gdk::RGBA::new(
                    1.0,
                    1.0,
                    1.0,
                    ((0.14 + 0.06 * pose.elev) * pose.alpha).clamp(0.0, 0.30),
                );
                draw_gpu_rounded_card(
                    snapshot,
                    Some(tex),
                    pose.rect,
                    pose.corner_r,
                    border,
                    1.0,
                    pose.alpha,
                    pose.alpha,
                );
            }

            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w, h));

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
                    HeroPose {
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
                    HeroPose {
                        rect: r,
                        corner_r: 14.0,
                        elev: (1.0 - t).clamp(0.0, 1.0),
                        alpha: al,
                    }
                };
                ret.last_drawn_rect = Some(pose.rect);
                draw_hero_card(snapshot, &ret.tex, &pose);
            }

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
                draw_hero_card(snapshot, &hero.tex, p);
            }

            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct HeroMorphCanvas(ObjectSubclass<hero_imp::HeroMorphCanvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl HeroMorphCanvas {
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
        strip: &StripCanvas,
        cstate: &Rc<RefCell<CarouselState>>,
        position: CarouselPosition,
    ) {
        let imp = self.imp();
        imp.overlay_ref.set(Some(overlay));
        imp.stage_ref.set(Some(stage));
        imp.strip_ref.set(Some(strip));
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
            returning.push(hero_imp::ReturningHero {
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
            *imp.active.borrow_mut() = Some(hero_imp::ActiveHero {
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
            returning.push(hero_imp::ReturningHero {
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
    fn gaussian_bell_curve_scale_arch_and_contain_fit() {
        assert_eq!(ease_out_quart(-0.5), 0.0);
        assert_eq!(ease_out_quart(0.0), 0.0);
        assert_eq!(ease_out_quart(1.0), 1.0);
        assert_eq!(ease_out_quart(1.5), 1.0);
        let q_mid = ease_out_quart(0.5);
        assert!(q_mid > 0.9 && q_mid < 1.0);

        // Generous HiDPI center peak (> 1400 px wide on 2560x1200 stage)
        let hidpi = compute_bell_card_pose(0.0, 0.0, 2560.0, 1200.0, 1920.0, 1080.0, false);
        assert!(hidpi.w > 1400.0 && hidpi.h > 780.0);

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

        // Bell-curve vertical arch: center peak sits higher (smaller y) than outer tails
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
    fn hero_morph_easing_and_strip_geometry() {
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
        assert_eq!(
            lerp_rect(from, to, 0.5, -24.0),
            (150.0, 276.0, 500.0, 300.0)
        );

        let (cx, cy, cw, ch, alpha) =
            compute_strip_card_rect(1, 1.0, 0.0, 1000.0, 195.0, CarouselPosition::Bottom);
        assert_eq!((cw, ch, alpha), (210.0, 156.0, 1.0));
        assert!((cx - (500.0 - 105.0)).abs() < 1e-6);
        assert!((cy - (97.5 - 78.0)).abs() < 1e-6);

        let (ncx, _, ncw, _, nalpha) =
            compute_strip_card_rect(2, 1.0, 0.0, 1000.0, 195.0, CarouselPosition::Bottom);
        assert!(ncw < cw && nalpha < alpha && ncx > cx);

        let (tx, ty, tw, th) = compute_thumb_rect_in_card(cx, cy, cw, ch, 1600.0, 800.0);
        assert!((tw - 210.0).abs() < 0.01);
        assert!((th - 105.0).abs() < 0.01);
        assert!((tx - cx as f32).abs() < 0.01);
        assert!((ty - (cy as f32 + 25.5)).abs() < 0.01);

        let (hx, hy, hw, hh) =
            compute_hero_target_rect(100.0, 50.0, 832.0, 632.0, 16.0, 1600.0, 800.0);
        assert_eq!((hx, hy, hw, hh), (116.0, 166.0, 800.0, 400.0));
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

        let (dd_tb, dp_tb) =
            compute_flip_deltas(0.0, 254.0, 0.0, 0.0, container_h, dock_h, spacing, true);
        assert_eq!(dd_tb, -660.0);
        assert_eq!(dp_tb, 254.0);

        let (dd_bt, dp_bt) =
            compute_flip_deltas(660.0, 0.0, 0.0, 0.0, container_h, dock_h, spacing, false);
        assert_eq!(dd_bt, 660.0);
        assert_eq!(dp_bt, -254.0);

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

        assert!(step_hover_lifts(&mut lifts, Some(2), 1.0 / 60.0));
        let first = lifts[&2];
        assert!(first > 0.0 && first < 1.0);

        for _ in 0..80 {
            step_hover_lifts(&mut lifts, Some(2), 1.0 / 60.0);
        }
        assert!((lifts[&2] - 1.0).abs() <= 0.005);

        assert!(step_hover_lifts(&mut lifts, None, 1.0 / 60.0));
        for _ in 0..100 {
            step_hover_lifts(&mut lifts, None, 1.0 / 60.0);
        }
        assert!(!lifts.contains_key(&2));
    }

    #[test]
    fn compact_panel_size_leaves_most_screen_visible() {
        let (w1080, h1080) = compute_compact_panel_size(1920, 1080);
        assert!((390..=460).contains(&w1080));
        assert!((520..=760).contains(&h1080));
        assert!(f64::from(w1080 * h1080) / f64::from(1920 * 1080) < 0.20);

        let (w1440, h1440) = compute_compact_panel_size(2560, 1440);
        assert!((390..=460).contains(&w1440));
        assert!((520..=760).contains(&h1440));
        assert!(f64::from(w1440 * h1440) / f64::from(2560 * 1440) < 0.15);

        let (w_small, h_small) = compute_compact_panel_size(800, 600);
        assert!(w_small < 800 && h_small < 600);
        assert!(w_small >= 340 && h_small >= 380);

        let (w_tiny, h_tiny) = compute_compact_panel_size(400, 450);
        assert!((340..400).contains(&w_tiny));
        assert!((380..450).contains(&h_tiny));
    }
}
