//! GNOME Adwaita screenshot annotation studio:
//! Rectangle, Arrow, Ellipse, Highlighter, Freehand, Step Badges, Text,
//! Speech Bubble, Blur/Pixelate, Spotlight, Crop, Beautify Frames, and Zoom.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::{cairo, gdk, glib, graphene, prelude::*};
use image::RgbaImage;
use libadwaita as adw;

use crate::annotations::{
    Annotation, AnnotationStack, AnnotationTool, BeautifyStyle, CANVAS_EXPAND_MARGIN, CanvasBounds,
    Color, apply_all_blurs, compute_canvas_bounds, draw_beautify_backdrop_and_clip,
    draw_rounded_rect, draw_selection_box, draw_vector_annotations, normalize_rect,
    render_final_image_with_beautify, rgba_to_cairo_surface,
};
use crate::capture::crop_region;
use crate::clipboard::{copy_rgba_to_clipboard, copy_text_to_clipboard};
use crate::history::HistoryItem;
use crate::i18n::tr;
use crate::ocr;
use crate::ui::{AppState, icons, plain_toast};

#[derive(Clone)]
struct EditorSnapshot {
    base_img: RgbaImage,
    items: Vec<Annotation>,
}

struct EditorState {
    base_img: RgbaImage,
    history_item: Option<HistoryItem>,
    tool: AnnotationTool,
    color: Color,
    fill_color: Color,
    text_color: Option<Color>,
    size_value: f64,
    blur_block_size: u32,
    beautify: BeautifyStyle,
    zoom: f64,
    stack: AnnotationStack,
    undo_snapshots: Vec<EditorSnapshot>,
    redo_snapshots: Vec<EditorSnapshot>,
    preview: Option<Annotation>,
    crop_preview: Option<(f64, f64, f64, f64)>,
    freehand_points: Vec<(f64, f64)>,
    blurred_surface: cairo::ImageSurface,
    last_canvas_bounds: CanvasBounds,
    drag_start: Option<(f64, f64)>,
    drag_start_widget: Option<(f64, f64)>,
    drag_start_scrolled: Option<(f64, f64)>,
    selected_index: Option<usize>,
    move_last_pos: Option<(f64, f64)>,
    dragging_tail: bool,
    move_undo_pushed: bool,
}

impl EditorState {
    fn rebuild_blurred_surface(&mut self) {
        let blurred = apply_all_blurs(&self.base_img, &self.stack.items, self.preview.as_ref());
        if let Ok(surface) = rgba_to_cairo_surface(&blurred) {
            self.blurred_surface = surface;
        }
    }

    fn current_snapshot(&self) -> EditorSnapshot {
        EditorSnapshot {
            base_img: self.base_img.clone(),
            items: self.stack.items.clone(),
        }
    }

    fn apply_snapshot(&mut self, snap: EditorSnapshot) {
        self.base_img = snap.base_img;
        self.stack.items = snap.items;
        self.selected_index = None;
        self.rebuild_blurred_surface();
    }

    fn push_undo_snapshot(&mut self) {
        let snap = self.current_snapshot();
        if self.undo_snapshots.len() >= 40 {
            self.undo_snapshots.remove(0);
        }
        self.undo_snapshots.push(snap);
        self.redo_snapshots.clear();
    }

    fn can_undo(&self) -> bool {
        !self.undo_snapshots.is_empty()
    }

    fn can_redo(&self) -> bool {
        !self.redo_snapshots.is_empty()
    }

    fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_snapshots.pop() {
            let cur = self.current_snapshot();
            self.redo_snapshots.push(cur);
            self.apply_snapshot(prev);
            true
        } else {
            false
        }
    }

    fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_snapshots.pop() {
            let cur = self.current_snapshot();
            self.undo_snapshots.push(cur);
            self.apply_snapshot(next);
            true
        } else {
            false
        }
    }

    fn canvas_bounds(&self) -> CanvasBounds {
        compute_canvas_bounds(
            self.base_img.width() as f64,
            self.base_img.height() as f64,
            &self.stack.items,
            self.preview.as_ref(),
            CANVAS_EXPAND_MARGIN,
        )
    }

    fn widget_to_image(&self, wx: f64, wy: f64) -> (f64, f64) {
        let pad = self.beautify.padding();
        let bounds = self.last_canvas_bounds;
        (
            wx / self.zoom - pad - bounds.ext_left,
            wy / self.zoom - pad - bounds.ext_top,
        )
    }

    fn image_to_widget(&self, ix: f64, iy: f64) -> (f64, f64) {
        let pad = self.beautify.padding();
        let bounds = self.last_canvas_bounds;
        (
            (ix + pad + bounds.ext_left) * self.zoom,
            (iy + pad + bounds.ext_top) * self.zoom,
        )
    }

    fn drag_offset(
        &self,
        area: &gtk4::DrawingArea,
        scrolled: &gtk4::ScrolledWindow,
        wox: f64,
        woy: f64,
    ) -> (f64, f64) {
        if let (Some((wx0, wy0)), Some((scx0, scy0))) =
            (self.drag_start_widget, self.drag_start_scrolled)
            && let Some(cur_sc) = area.compute_point(
                scrolled,
                &graphene::Point::new((wx0 + wox) as f32, (wy0 + woy) as f32),
            )
        {
            (cur_sc.x() as f64 - scx0, cur_sc.y() as f64 - scy0)
        } else {
            (wox, woy)
        }
    }

    fn effective_text_color(&self) -> Color {
        self.text_color.unwrap_or(self.color)
    }

    fn effective_bubble_text_color(&self) -> Color {
        self.text_color
            .unwrap_or_else(|| self.fill_color.contrast_text_color())
    }

    fn canvas_dimensions(&self) -> (i32, i32) {
        let pad = self.beautify.padding() * 2.0;
        let bounds = self.canvas_bounds();
        let w = ((bounds.total_w + pad) * self.zoom).round().max(1.0) as i32;
        let h = ((bounds.total_h + pad) * self.zoom).round().max(1.0) as i32;
        (w, h)
    }
}

fn build_checkerboard_pattern() -> Option<cairo::SurfacePattern> {
    let tile = 12_i32;
    let size = tile * 2;
    let pat_surf = cairo::ImageSurface::create(cairo::Format::Rgb24, size, size).ok()?;
    {
        let pcr = cairo::Context::new(&pat_surf).ok()?;
        pcr.set_source_rgb(0.58, 0.60, 0.64);
        let _ = pcr.paint();
        pcr.set_source_rgb(0.40, 0.42, 0.46);
        pcr.rectangle(tile as f64, 0.0, tile as f64, tile as f64);
        pcr.rectangle(0.0, tile as f64, tile as f64, tile as f64);
        let _ = pcr.fill();
    }
    let pattern = cairo::SurfacePattern::create(&pat_surf);
    pattern.set_extend(cairo::Extend::Repeat);
    pattern.set_filter(cairo::Filter::Nearest);
    Some(pattern)
}

fn draw_transparency_checkerboard(cr: &cairo::Context, w: f64, h: f64) {
    thread_local! {
        static CHECKERBOARD_PATTERN: std::cell::OnceCell<Option<cairo::SurfacePattern>> =
            const { std::cell::OnceCell::new() };
    }
    CHECKERBOARD_PATTERN.with(|cell| {
        let Some(pattern) = cell.get_or_init(build_checkerboard_pattern).as_ref() else {
            return;
        };
        let _ = cr.save();
        cr.rectangle(0.0, 0.0, w, h);
        cr.clip();
        let _ = cr.set_source(pattern);
        let _ = cr.paint();
        let _ = cr.restore();
    });
}

const EDITOR_MIN_ZOOM: f64 = 0.15;
const EDITOR_MAX_ZOOM: f64 = 4.0;
const AUTO_UPSCALE_MAX: f64 = 3.0;
const AUTO_UPSCALE_MIN_STEP: f64 = 1.25;
const AUTO_UPSCALE_FILL_RATIO: f64 = 0.78;
const MONITOR_WIDTH_FRACTION: f64 = 0.90;
const MONITOR_HEIGHT_FRACTION: f64 = 0.88;

#[derive(Debug, Clone, Copy, PartialEq)]
struct EditorInitialLayout {
    win_w: i32,
    win_h: i32,
    min_w: i32,
    hard_min_h: i32,
    zoom: f64,
}

fn editor_chrome_metrics(icon_size: crate::config::EditorIconSize) -> (i32, i32, i32, i32, i32) {
    match icon_size {
        crate::config::EditorIconSize::Small => (920, 560, 520, 112, 160),
        crate::config::EditorIconSize::Medium => (940, 700, 680, 120, 168),
        crate::config::EditorIconSize::Large => (960, 860, 720, 132, 176),
    }
}

/// Computes an intelligent initial window size and zoom level based on image and monitor size.
/// Large captures are fitted into the monitor budget without scrollbars; very small snippets are
/// automatically upscaled in crisp 25% steps up to 300% so they are comfortable to annotate.
fn compute_smart_editor_layout(
    img_w: i32,
    img_h: i32,
    mon_w: i32,
    mon_h: i32,
    icon_size: crate::config::EditorIconSize,
) -> EditorInitialLayout {
    let iw = img_w.max(1) as f64;
    let ih = img_h.max(1) as f64;
    let mw = if mon_w > 0 { mon_w } else { 1920 };
    let mh = if mon_h > 0 { mon_h } else { 1080 };

    let (min_w, default_min_h, hard_min_h, chrome_w, chrome_h) = editor_chrome_metrics(icon_size);

    let max_win_w = ((mw as f64) * MONITOR_WIDTH_FRACTION)
        .round()
        .max(min_w as f64) as i32;
    let max_win_h = ((mh as f64) * MONITOR_HEIGHT_FRACTION)
        .round()
        .max(default_min_h as f64) as i32;

    let avail_max_w = (max_win_w - chrome_w).max(100) as f64;
    let avail_max_h = (max_win_h - chrome_h).max(100) as f64;
    let avail_min_w = (min_w - chrome_w).max(100) as f64;
    let avail_min_h = (default_min_h - chrome_h).max(100) as f64;

    let zoom = if iw > avail_max_w || ih > avail_max_h {
        let raw_fit = (avail_max_w / iw).min(avail_max_h / ih);
        ((raw_fit * 100.0).floor() / 100.0).clamp(EDITOR_MIN_ZOOM, 1.0)
    } else {
        let raw_up = ((avail_min_w * AUTO_UPSCALE_FILL_RATIO) / iw)
            .min((avail_min_h * AUTO_UPSCALE_FILL_RATIO) / ih);
        let snapped_up = ((raw_up * 4.0).floor() / 4.0).min(AUTO_UPSCALE_MAX);
        if snapped_up >= AUTO_UPSCALE_MIN_STEP {
            snapped_up
        } else {
            1.0
        }
    };

    let scaled_w = (iw * zoom).ceil() as i32;
    let scaled_h = (ih * zoom).ceil() as i32;
    let win_w = (scaled_w + chrome_w).clamp(min_w, max_win_w);
    let win_h = (scaled_h + chrome_h).clamp(default_min_h, max_win_h);

    EditorInitialLayout {
        win_w,
        win_h,
        min_w,
        hard_min_h,
        zoom,
    }
}

fn active_monitor_logical_size(app: &adw::Application) -> (i32, i32) {
    let Some(display) = gdk::Display::default() else {
        return (1920, 1080);
    };
    if let Some(monitor) = app
        .active_window()
        .or_else(|| app.windows().into_iter().next())
        .and_then(|w| w.surface())
        .and_then(|s| display.monitor_at_surface(&s))
    {
        let geom = monitor.geometry();
        return (geom.width().max(1), geom.height().max(1));
    }
    if let Some(obj) = display.monitors().item(0)
        && let Ok(monitor) = obj.downcast::<gdk::Monitor>()
    {
        let geom = monitor.geometry();
        return (geom.width().max(1), geom.height().max(1));
    }
    (1920, 1080)
}

/// Opens the annotation editor for `image` (optionally linked to a `HistoryItem`).
pub fn open_editor(state: AppState, image: RgbaImage, history_item: Option<HistoryItem>) {
    let initial_surface = match rgba_to_cairo_surface(&image) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Editor-Surface konnte nicht erstellt werden: {err}");
            return;
        }
    };

    let img_w = image.width() as i32;
    let img_h = image.height() as i32;
    let icon_size = state.config.borrow().editor_icon_size;
    let (mon_w, mon_h) = active_monitor_logical_size(&state.app);
    let initial_layout = compute_smart_editor_layout(img_w, img_h, mon_w, mon_h, icon_size);

    let ed = Rc::new(RefCell::new(EditorState {
        base_img: image,
        history_item,
        tool: AnnotationTool::Rectangle,
        color: Color::RED,
        fill_color: Color::TRANSPARENT,
        text_color: None,
        size_value: 4.0,
        blur_block_size: 14,
        beautify: BeautifyStyle::None,
        zoom: initial_layout.zoom,
        stack: AnnotationStack::default(),
        undo_snapshots: Vec::new(),
        redo_snapshots: Vec::new(),
        preview: None,
        crop_preview: None,
        freehand_points: Vec::new(),
        blurred_surface: initial_surface,
        last_canvas_bounds: CanvasBounds {
            ext_left: 0.0,
            ext_top: 0.0,
            ext_right: 0.0,
            ext_bottom: 0.0,
            total_w: img_w as f64,
            total_h: img_h as f64,
        },
        drag_start: None,
        drag_start_widget: None,
        drag_start_scrolled: None,
        selected_index: None,
        move_last_pos: None,
        dragging_tail: false,
        move_undo_pushed: false,
    }));
    let syncing_controls = Rc::new(Cell::new(false));

    let toast_overlay = adw::ToastOverlay::new();
    let main_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    toast_overlay.set_child(Some(&main_box));

    let window = adw::ApplicationWindow::builder()
        .application(&state.app)
        .title("Editor — VeloShot")
        .default_width(initial_layout.win_w)
        .default_height(initial_layout.win_h)
        .content(&toast_overlay)
        .build();
    window.set_size_request(initial_layout.min_w, initial_layout.hard_min_h);

    let hdr_px = icon_size.header_px();
    let tool_px = icon_size.tool_px();
    let tool_size_cls = icon_size.css_class();
    let sidebar_pad = match icon_size {
        crate::config::EditorIconSize::Small => 4,
        crate::config::EditorIconSize::Medium => 5,
        crate::config::EditorIconSize::Large => 6,
    };

    // --- HeaderBar: Undo/Redo, Title, Copy/Export/Apply ---
    let header = adw::HeaderBar::new();
    header.add_css_class("editor-headerbar");

    let undo_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-undo", hdr_px))
        .tooltip_text(tr("Rückgängig (Ctrl+Z)", "Undo (Ctrl+Z)"))
        .css_classes(["editor-bar-btn", tool_size_cls])
        .sensitive(false)
        .build();
    let redo_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-redo", hdr_px))
        .tooltip_text(tr("Wiederholen (Ctrl+Y)", "Redo (Ctrl+Y)"))
        .css_classes(["editor-bar-btn", tool_size_cls])
        .sensitive(false)
        .build();
    let hist_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .build();
    hist_box.append(&undo_btn);
    hist_box.append(&redo_btn);
    header.pack_start(&hist_box);

    let history_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-history", hdr_px))
        .tooltip_text(tr(
            "Verlauf-Karussell öffnen (Ctrl+H)",
            "Open Carousel History (Ctrl+H)",
        ))
        .css_classes(["editor-bar-btn", tool_size_cls])
        .build();
    {
        let state_hist = state.clone();
        history_btn.connect_clicked(move |_| {
            crate::ui::carousel::open_carousel(state_hist.clone());
        });
    }
    header.pack_start(&history_btn);

    let apply_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-apply", hdr_px))
        .tooltip_text(tr(
            "Übernehmen — in Historie speichern & kopieren",
            "Apply — save to history & copy",
        ))
        .css_classes(["editor-bar-btn", "editor-bar-apply", tool_size_cls])
        .build();
    let copy_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-copy", hdr_px))
        .tooltip_text(tr(
            "In Zwischenablage kopieren (Ctrl+C)",
            "Copy to clipboard (Ctrl+C)",
        ))
        .css_classes(["editor-bar-btn", tool_size_cls])
        .build();
    let save_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-save", hdr_px))
        .tooltip_text(tr("Exportieren… (Ctrl+S)", "Export… (Ctrl+S)"))
        .css_classes(["editor-bar-btn", tool_size_cls])
        .build();
    let ocr_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-ocr", hdr_px))
        .tooltip_text(tr(
            "Text im Bild per OCR (Tesseract) erkennen & kopieren",
            "Recognize & copy text via OCR (Tesseract)",
        ))
        .css_classes(["editor-bar-btn", tool_size_cls])
        .build();
    header.pack_end(&apply_btn);
    header.pack_end(&save_btn);
    header.pack_end(&copy_btn);
    if ocr::is_tesseract_available() {
        header.pack_end(&ocr_btn);
    }
    main_box.append(&header);

    // --- Left Vertical Tool Sidebar ---
    let tool_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_width(true)
        .halign(gtk4::Align::Start)
        .vexpand(true)
        .css_classes(["editor-sidebar", "entering-left"])
        .build();

    let tool_group = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(3)
        .valign(gtk4::Align::Start)
        .margin_top(sidebar_pad)
        .margin_bottom(sidebar_pad)
        .margin_start(sidebar_pad)
        .margin_end(sidebar_pad)
        .build();

    let select_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-select", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .tooltip_text(tr(
            "Objekte anklicken, verschieben & mit Entf löschen (V)",
            "Select, move & delete objects with Del (V)",
        ))
        .build();
    let rect_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-rect", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .active(true)
        .group(&select_btn)
        .tooltip_text(tr("Rechteck zeichnen (1)", "Draw rectangle (1)"))
        .build();
    let arrow_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-arrow", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr("Pfeil ziehen (2)", "Draw arrow (2)"))
        .build();
    let ellipse_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-ellipse", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr(
            "Kreis / Ellipse ziehen (3)",
            "Draw circle / ellipse (3)",
        ))
        .build();
    let marker_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-marker", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr(
            "Halbtransparenter Textmarker (4)",
            "Semi-transparent highlighter (4)",
        ))
        .build();
    let pen_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-pen", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr("Freihand zeichnen (5)", "Freehand drawing (5)"))
        .build();
    let step_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-step", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr(
            "Nummerierte Schritte per Klick setzen (6)",
            "Place numbered steps on click (6)",
        ))
        .build();
    let text_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-text", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr("Text platzieren (7)", "Place text (7)"))
        .build();
    let bubble_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-bubble", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr(
            "Sprechblase ziehen & beschriften (8)",
            "Draw & label speech bubble (8)",
        ))
        .build();
    let blur_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-blur", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr(
            "Bereich verpixeln / unkenntlich machen (9)",
            "Pixelate / redact region (9)",
        ))
        .build();
    let spotlight_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-spotlight", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr(
            "Umgebung abdunkeln & Bereich hervorheben (0)",
            "Dim surroundings & highlight region (0)",
        ))
        .build();
    let crop_btn = gtk4::ToggleButton::builder()
        .child(&icons::icon_image("jas-crop", tool_px))
        .css_classes(["flat", "tool-icon-btn", tool_size_cls])
        .group(&select_btn)
        .tooltip_text(tr("Bild zuschneiden (C)", "Crop image (C)"))
        .build();

    let make_sidebar_sep = || {
        gtk4::Separator::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .margin_top(3)
            .margin_bottom(3)
            .margin_start(4)
            .margin_end(4)
            .css_classes(["editor-sidebar-sep"])
            .build()
    };

    for btn in [&select_btn, &rect_btn, &arrow_btn, &ellipse_btn] {
        tool_group.append(btn);
    }
    tool_group.append(&make_sidebar_sep());
    for btn in [&marker_btn, &pen_btn, &step_btn, &text_btn, &bubble_btn] {
        tool_group.append(btn);
    }
    tool_group.append(&make_sidebar_sep());
    for btn in [&blur_btn, &spotlight_btn, &crop_btn] {
        tool_group.append(btn);
    }
    tool_scroller.set_child(Some(&tool_group));

    // --- Bottom Color, Style & Zoom Strip (Variant A: clean single HeaderBar on top) ---
    let bottom_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .margin_start(12)
        .margin_end(12)
        .margin_top(4)
        .margin_bottom(4)
        .css_classes(["editor-subbar", "editor-bottom-bar"])
        .build();

    let mut swatch_buttons: Vec<(Color, gtk4::Button)> = Vec::new();
    for (idx, (_, color)) in Color::PALETTE.iter().enumerate() {
        let swatch_cls = format!("swatch-{idx}");
        let btn = gtk4::Button::builder()
            .tooltip_text(Color::palette_label(idx))
            .valign(gtk4::Align::Center)
            .css_classes(if idx == 0 {
                vec!["color-swatch", &swatch_cls, "active-swatch"]
            } else {
                vec!["color-swatch", &swatch_cls]
            })
            .build();
        bottom_bar.append(&btn);
        swatch_buttons.push((*color, btn));
    }

    let (init_cw, init_ch) = ed.borrow().canvas_dimensions();
    let drawing_area = gtk4::DrawingArea::builder()
        .content_width(init_cw)
        .content_height(init_ch)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .css_classes(["editor-canvas-stage"])
        .can_focus(true)
        .focusable(true)
        .build();
    if let Some(cursor) = gdk::Cursor::from_name("crosshair", None) {
        drawing_area.set_cursor(Some(&cursor));
    }

    let swatch_buttons_rc = Rc::new(swatch_buttons);

    fn set_primary_swatch_ui(swatches: &[(Color, gtk4::Button)], active_idx: Option<usize>) {
        for (s_idx, (_, s_btn)) in swatches.iter().enumerate() {
            if active_idx == Some(s_idx) {
                s_btn.add_css_class("active-swatch");
            } else {
                s_btn.remove_css_class("active-swatch");
            }
        }
    }

    bottom_bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    let size_icon = icons::icon_image("jas-stroke-width", 20);
    size_icon.set_tooltip_text(Some(tr("Linien- & Schriftstärke", "Stroke & font size")));
    bottom_bar.append(&size_icon);
    let size_spin = gtk4::SpinButton::with_range(1.0, 64.0, 1.0);
    size_spin.set_value(4.0);
    size_spin.set_valign(gtk4::Align::Center);
    size_spin.set_tooltip_text(Some(tr("Linien- & Schriftstärke", "Stroke & font size")));
    {
        let ed_size = Rc::clone(&ed);
        let area_size = drawing_area.clone();
        let sync_size = Rc::clone(&syncing_controls);
        size_spin.connect_value_changed(move |s| {
            let val = s.value();
            let mut st = ed_size.borrow_mut();
            st.size_value = val;
            let mut changed = false;
            if !sync_size.get()
                && let Some(sel) = st.selected_index
                && let Some(ann) = st.stack.items.get_mut(sel)
            {
                changed = ann.set_size(val);
            }
            drop(st);
            if changed {
                area_size.queue_draw();
            }
        });
    }
    bottom_bar.append(&size_spin);

    let blur_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .visible(false)
        .build();
    let blur_icon = icons::icon_image("jas-blur", 20);
    blur_icon.set_tooltip_text(Some(tr("Verpixelungsstärke", "Pixelation strength")));
    blur_box.append(&blur_icon);
    let blur_spin = gtk4::SpinButton::with_range(6.0, 48.0, 2.0);
    blur_spin.set_value(14.0);
    blur_spin.set_valign(gtk4::Align::Center);
    blur_spin.set_tooltip_text(Some(tr("Verpixelungsstärke", "Pixelation strength")));
    {
        let ed_blur = Rc::clone(&ed);
        let area_blur = drawing_area.clone();
        let sync_blur = Rc::clone(&syncing_controls);
        blur_spin.connect_value_changed(move |s| {
            let bs = s.value().round() as u32;
            let mut st = ed_blur.borrow_mut();
            st.blur_block_size = bs;
            let mut changed = false;
            if !sync_blur.get()
                && let Some(sel) = st.selected_index
                && let Some(ann) = st.stack.items.get_mut(sel)
            {
                changed = ann.set_blur_block_size(bs);
            }
            if changed {
                st.rebuild_blurred_surface();
            }
            drop(st);
            if changed {
                area_blur.queue_draw();
            }
        });
    }
    blur_box.append(&blur_spin);
    bottom_bar.append(&blur_box);

    fn update_swatch_picker_ui(
        chip: &gtk4::Box,
        buttons: &[gtk4::Button],
        prefix: &str,
        active_idx: Option<usize>,
    ) {
        for (i, btn) in buttons.iter().enumerate() {
            chip.remove_css_class(&format!("{prefix}{i}"));
            if active_idx == Some(i) {
                btn.add_css_class("active-swatch");
            } else {
                btn.remove_css_class("active-swatch");
            }
        }
        if let Some(idx) = active_idx {
            chip.add_css_class(&format!("{prefix}{idx}"));
        }
    }

    bottom_bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    let fill_tooltip = tr(
        "Hintergrundfarbe für Formen, Text & Sprechblasen (Standard: Transparent)",
        "Background fill for shapes, text & speech bubbles (default: Transparent)",
    );
    let fill_preview_chip = gtk4::Box::builder()
        .css_classes(["swatch-chip", "fill-swatch-0"])
        .valign(gtk4::Align::Center)
        .build();
    let fill_btn_content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    fill_btn_content.append(&icons::icon_image("jas-fill", 20));
    fill_btn_content.append(&fill_preview_chip);

    let fill_popover = gtk4::Popover::new();
    fill_popover.set_position(gtk4::PositionType::Top);
    let fill_grid = gtk4::Grid::builder()
        .row_spacing(6)
        .column_spacing(6)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();
    let mut fill_buttons: Vec<gtk4::Button> = Vec::new();
    for idx in 0..Color::FILL_PRESETS.len() {
        let swatch_cls = format!("fill-swatch-{idx}");
        let btn = gtk4::Button::builder()
            .tooltip_text(Color::preset_label(idx))
            .css_classes(if idx == 0 {
                vec!["color-swatch", &swatch_cls, "active-swatch"]
            } else {
                vec!["color-swatch", &swatch_cls]
            })
            .build();
        fill_grid.attach(&btn, (idx % 5) as i32, (idx / 5) as i32, 1, 1);
        fill_buttons.push(btn);
    }
    fill_popover.set_child(Some(&fill_grid));
    let fill_buttons_rc = Rc::new(fill_buttons);
    let set_fill_ui_index = Rc::new({
        let chip = fill_preview_chip.clone();
        let btns = Rc::clone(&fill_buttons_rc);
        move |idx: usize| {
            update_swatch_picker_ui(&chip, &btns, "fill-swatch-", Some(idx));
        }
    });
    let fill_menu_btn = gtk4::MenuButton::builder()
        .child(&fill_btn_content)
        .popover(&fill_popover)
        .tooltip_text(fill_tooltip)
        .valign(gtk4::Align::Center)
        .build();
    bottom_bar.append(&fill_menu_btn);

    let text_color_tooltip = tr(
        "Textfarbe für Text & Sprechblasen",
        "Text color for text & speech bubbles",
    );
    let text_color_preview_chip = gtk4::Box::builder()
        .css_classes(["swatch-chip", "swatch-0"])
        .valign(gtk4::Align::Center)
        .build();
    let text_color_btn_content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    text_color_btn_content.append(&icons::icon_image("jas-text", 20));
    text_color_btn_content.append(&text_color_preview_chip);

    let text_color_popover = gtk4::Popover::new();
    text_color_popover.set_position(gtk4::PositionType::Top);
    let text_color_grid = gtk4::Grid::builder()
        .row_spacing(6)
        .column_spacing(6)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();
    let mut text_color_buttons: Vec<gtk4::Button> = Vec::new();
    for idx in 0..Color::PALETTE.len() {
        let swatch_cls = format!("swatch-{idx}");
        let btn = gtk4::Button::builder()
            .tooltip_text(Color::palette_label(idx))
            .css_classes(if idx == 0 {
                vec!["color-swatch", &swatch_cls, "active-swatch"]
            } else {
                vec!["color-swatch", &swatch_cls]
            })
            .build();
        text_color_grid.attach(&btn, (idx % 3) as i32, (idx / 3) as i32, 1, 1);
        text_color_buttons.push(btn);
    }
    text_color_popover.set_child(Some(&text_color_grid));
    let text_color_buttons_rc = Rc::new(text_color_buttons);
    let set_text_color_ui = Rc::new({
        let chip = text_color_preview_chip.clone();
        let btns = Rc::clone(&text_color_buttons_rc);
        move |active_idx: Option<usize>| {
            update_swatch_picker_ui(&chip, &btns, "swatch-", active_idx);
        }
    });
    let text_color_menu_btn = gtk4::MenuButton::builder()
        .child(&text_color_btn_content)
        .popover(&text_color_popover)
        .tooltip_text(text_color_tooltip)
        .valign(gtk4::Align::Center)
        .visible(false)
        .build();
    bottom_bar.append(&text_color_menu_btn);

    let frame_tooltip = tr(
        "Beautify-Rahmen (Verlauf-Hintergrund, abgerundete Ecken & Schatten)",
        "Beautify frame (gradient backdrop, rounded corners & drop shadow)",
    );
    let frame_preview_chip = gtk4::Box::builder()
        .css_classes(["swatch-chip", "frame-swatch-0"])
        .valign(gtk4::Align::Center)
        .build();
    let frame_btn_content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    frame_btn_content.append(&icons::icon_image("jas-frame", 20));
    frame_btn_content.append(&frame_preview_chip);

    let frame_popover = gtk4::Popover::new();
    frame_popover.set_position(gtk4::PositionType::Top);
    let frame_grid = gtk4::Grid::builder()
        .row_spacing(6)
        .column_spacing(6)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();
    let mut frame_buttons: Vec<gtk4::Button> = Vec::new();
    for (idx, style) in BeautifyStyle::ALL.iter().enumerate() {
        let swatch_cls = format!("frame-swatch-{idx}");
        let btn = gtk4::Button::builder()
            .tooltip_text(style.label())
            .css_classes(if idx == 0 {
                vec!["color-swatch", &swatch_cls, "active-swatch"]
            } else {
                vec!["color-swatch", &swatch_cls]
            })
            .build();
        frame_grid.attach(&btn, (idx % 5) as i32, (idx / 5) as i32, 1, 1);
        frame_buttons.push(btn);
    }
    frame_popover.set_child(Some(&frame_grid));
    let frame_buttons_rc = Rc::new(frame_buttons);
    let frame_menu_btn = gtk4::MenuButton::builder()
        .child(&frame_btn_content)
        .popover(&frame_popover)
        .tooltip_text(frame_tooltip)
        .valign(gtk4::Align::Center)
        .build();
    bottom_bar.append(&frame_menu_btn);

    let transform_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .valign(gtk4::Align::Center)
        .css_classes(["linked"])
        .build();
    let rotate_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-rotate", 18))
        .tooltip_text(tr(
            "Bild um 90° im Uhrzeigersinn drehen",
            "Rotate image 90° clockwise",
        ))
        .build();
    let flip_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-flip", 18))
        .tooltip_text(tr("Bild horizontal spiegeln", "Flip image horizontally"))
        .build();
    transform_box.append(&rotate_btn);
    transform_box.append(&flip_btn);
    bottom_bar.append(&transform_box);

    let zoom_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .hexpand(true)
        .halign(gtk4::Align::End)
        .valign(gtk4::Align::Center)
        .css_classes(["linked"])
        .build();
    let zoom_out_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-zoom-out", 18))
        .tooltip_text(tr("Herauszoomen", "Zoom out"))
        .build();
    let zoom_reset_btn = gtk4::Button::builder()
        .label(format!("{}%", (initial_layout.zoom * 100.0).round() as u32))
        .tooltip_text(tr(
            "Zwischen 100 % und Start-Zoom wechseln",
            "Toggle between 100% and smart-fit zoom",
        ))
        .build();
    let zoom_in_btn = gtk4::Button::builder()
        .child(&icons::icon_image("jas-zoom-in", 18))
        .tooltip_text(tr("Hineinzoomen", "Zoom in"))
        .build();
    zoom_box.append(&zoom_out_btn);
    zoom_box.append(&zoom_reset_btn);
    zoom_box.append(&zoom_in_btn);
    bottom_bar.append(&zoom_box);

    // --- Canvas inside ScrolledWindow ---
    let scrolled = gtk4::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .css_classes(["editor-canvas-frame"])
        .build();
    scrolled.set_child(Some(&drawing_area));

    let body_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .hexpand(true)
        .vexpand(true)
        .build();
    body_box.append(&tool_scroller);
    body_box.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    body_box.append(&scrolled);
    main_box.append(&body_box);
    main_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    main_box.append(&bottom_bar);

    // Inline popover for Text / SpeechBubble text input (includes live text color swatches)
    let popover = gtk4::Popover::new();
    popover.set_parent(&drawing_area);
    let pop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let pop_input_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let pop_entry = gtk4::Entry::builder()
        .placeholder_text(tr("Text eingeben…", "Enter text…"))
        .width_chars(24)
        .build();
    let pop_ok = gtk4::Button::builder()
        .label("OK")
        .css_classes(["suggested-action"])
        .build();
    pop_input_row.append(&pop_entry);
    pop_input_row.append(&pop_ok);
    pop_box.append(&pop_input_row);

    let pop_color_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(5)
        .halign(gtk4::Align::Start)
        .build();
    pop_color_row.append(&icons::icon_image("jas-text", 16));
    let mut pop_swatch_buttons: Vec<(Color, gtk4::Button)> = Vec::new();
    for (idx, (_, color)) in Color::PALETTE.iter().enumerate() {
        let swatch_cls = format!("swatch-{idx}");
        let btn = gtk4::Button::builder()
            .tooltip_text(Color::palette_label(idx))
            .valign(gtk4::Align::Center)
            .css_classes(["color-swatch", &swatch_cls])
            .build();
        pop_color_row.append(&btn);
        pop_swatch_buttons.push((*color, btn));
    }
    let pop_swatches_rc = Rc::new(pop_swatch_buttons);
    pop_box.append(&pop_color_row);
    popover.set_child(Some(&pop_box));

    #[derive(Clone)]
    enum PendingTextTarget {
        Text { x: f64, y: f64 },
        Bubble { x: f64, y: f64, w: f64, h: f64 },
        EditExisting { index: usize },
    }
    let pending_target: Rc<RefCell<Option<PendingTextTarget>>> = Rc::new(RefCell::new(None));
    let pending_text_color = Rc::new(Cell::new(Color::RED));
    let edit_color_undo_pushed = Rc::new(Cell::new(false));

    fn set_pop_swatch_ui(swatches: &[(Color, gtk4::Button)], color: Color) {
        let active_idx = color.palette_index();
        for (idx, (_, btn)) in swatches.iter().enumerate() {
            if active_idx == Some(idx) {
                btn.add_css_class("active-swatch");
            } else {
                btn.remove_css_class("active-swatch");
            }
        }
    }

    let popup_text_editor = Rc::new({
        let popover = popover.clone();
        let entry = pop_entry.clone();
        let pop_swatches = Rc::clone(&pop_swatches_rc);
        let pending_color_slot = Rc::clone(&pending_text_color);
        let edit_undo_slot = Rc::clone(&edit_color_undo_pushed);
        move |initial_text: &str, initial_color: Color, wx: f64, wy: f64| {
            pending_color_slot.set(initial_color);
            edit_undo_slot.set(false);
            set_pop_swatch_ui(&pop_swatches, initial_color);
            entry.set_text(initial_text);
            if !initial_text.is_empty() {
                entry.select_region(0, -1);
            }
            popover.set_pointing_to(Some(&gdk::Rectangle::new(
                wx.round() as i32,
                wy.round() as i32,
                1,
                1,
            )));
            popover.popup();
            entry.grab_focus();
        }
    });

    let pop_cleanup = popover.clone();
    window.connect_close_request(move |_| {
        pop_cleanup.unparent();
        glib::Propagation::Proceed
    });

    let sync_history_btns = {
        let ed = Rc::clone(&ed);
        let undo_btn = undo_btn.clone();
        let redo_btn = redo_btn.clone();
        move || {
            let st = ed.borrow();
            undo_btn.set_sensitive(st.can_undo());
            redo_btn.set_sensitive(st.can_redo());
        }
    };

    let sync_canvas_size = {
        let ed = Rc::clone(&ed);
        let area = drawing_area.clone();
        let scrolled = scrolled.clone();
        let zoom_reset_btn = zoom_reset_btn.clone();
        move || {
            let (cw, ch, d_left, d_top, zoom) = {
                let mut st = ed.borrow_mut();
                let new_bounds = st.canvas_bounds();
                let d_left = new_bounds.ext_left - st.last_canvas_bounds.ext_left;
                let d_top = new_bounds.ext_top - st.last_canvas_bounds.ext_top;
                st.last_canvas_bounds = new_bounds;
                let (cw, ch) = st.canvas_dimensions();
                (cw, ch, d_left, d_top, st.zoom)
            };
            zoom_reset_btn.set_label(&format!("{}%", (zoom * 100.0).round() as u32));
            area.set_content_width(cw);
            area.set_content_height(ch);
            if d_left.abs() > 0.001 {
                let hadj = scrolled.hadjustment();
                hadj.set_value((hadj.value() + d_left * zoom).max(0.0));
            }
            if d_top.abs() > 0.001 {
                let vadj = scrolled.vadjustment();
                vadj.set_value((vadj.value() + d_top * zoom).max(0.0));
            }
            area.queue_draw();
        }
    };

    let sync_contextual_controls = Rc::new({
        let ed = Rc::clone(&ed);
        let blur_box = blur_box.clone();
        let text_color_btn = text_color_menu_btn.clone();
        let set_text_ui = Rc::clone(&set_text_color_ui);
        move || {
            let st = ed.borrow();
            let selected = st.selected_index.and_then(|idx| st.stack.items.get(idx));
            let show_blur = st.tool == AnnotationTool::Blur
                || selected.is_some_and(|ann| ann.current_blur_block_size().is_some());
            blur_box.set_visible(show_blur);

            let selected_tc = selected.and_then(|ann| ann.current_text_color());
            let show_tc = matches!(st.tool, AnnotationTool::Text | AnnotationTool::SpeechBubble)
                || selected_tc.is_some();
            text_color_btn.set_visible(show_tc);
            if show_tc {
                let effective = selected_tc.unwrap_or_else(|| match st.tool {
                    AnnotationTool::Text => st.effective_text_color(),
                    _ => st.effective_bubble_text_color(),
                });
                set_text_ui(effective.palette_index());
            }
        }
    });

    // Primary color palette clicks
    for (idx, (color, btn)) in swatch_buttons_rc.iter().enumerate() {
        let ed_color = Rc::clone(&ed);
        let swatches = Rc::clone(&swatch_buttons_rc);
        let area_color = drawing_area.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        let c = *color;
        btn.connect_clicked(move |_| {
            let mut st = ed_color.borrow_mut();
            st.color = c;
            let mut changed = false;
            let mut is_text_ann = false;
            if let Some(sel) = st.selected_index
                && let Some(ann) = st.stack.items.get_mut(sel)
            {
                changed = ann.set_color(c);
                is_text_ann = matches!(ann, Annotation::Text { .. });
            }
            if st.tool == AnnotationTool::Text || is_text_ann {
                st.text_color = Some(c);
            }
            drop(st);
            set_primary_swatch_ui(&swatches, Some(idx));
            sync_ctx();
            if changed {
                area_color.queue_draw();
            }
        });
    }

    // Background fill swatch clicks
    for (idx, btn) in fill_buttons_rc.iter().enumerate() {
        let ed_bf = Rc::clone(&ed);
        let area_bf = drawing_area.clone();
        let set_ui = Rc::clone(&set_fill_ui_index);
        let pop = fill_popover.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        btn.connect_clicked(move |_| {
            let fill = Color::FILL_PRESETS
                .get(idx)
                .map(|(_, c)| *c)
                .unwrap_or(Color::TRANSPARENT);
            let mut st = ed_bf.borrow_mut();
            st.fill_color = fill;
            let mut changed = false;
            if let Some(sel) = st.selected_index
                && let Some(ann) = st.stack.items.get_mut(sel)
            {
                changed = ann.set_fill(fill);
            }
            drop(st);
            set_ui(idx);
            sync_ctx();
            pop.popdown();
            if changed {
                area_bf.queue_draw();
            }
        });
    }

    // Dedicated Text Color picker clicks
    for (idx, btn) in text_color_buttons_rc.iter().enumerate() {
        let ed_tc = Rc::clone(&ed);
        let area_tc = drawing_area.clone();
        let swatches = Rc::clone(&swatch_buttons_rc);
        let pop = text_color_popover.clone();
        let sync_hist = sync_history_btns.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        let c = Color::PALETTE[idx].1;
        btn.connect_clicked(move |_| {
            let mut st = ed_tc.borrow_mut();
            st.text_color = Some(c);
            let mut sync_primary = st.tool == AnnotationTool::Text;
            let mut changed = false;
            if let Some(sel) = st.selected_index {
                let needs_undo = st
                    .stack
                    .items
                    .get(sel)
                    .is_some_and(|ann| ann.current_text_color().is_some_and(|cur| cur != c));
                if needs_undo {
                    st.push_undo_snapshot();
                }
                if let Some(ann) = st.stack.items.get_mut(sel) {
                    changed = ann.set_text_color(c);
                    if matches!(ann, Annotation::Text { .. }) {
                        sync_primary = true;
                    }
                }
            }
            if sync_primary {
                st.color = c;
            }
            drop(st);
            if sync_primary {
                set_primary_swatch_ui(&swatches, Some(idx));
            }
            sync_ctx();
            sync_hist();
            pop.popdown();
            if changed {
                area_tc.queue_draw();
            }
        });
    }

    // Inline text-popover text color swatch clicks
    for (idx, (color, btn)) in pop_swatches_rc.iter().enumerate() {
        let ed_ptc = Rc::clone(&ed);
        let pending_target_ptc = Rc::clone(&pending_target);
        let pending_color_ptc = Rc::clone(&pending_text_color);
        let edit_undo_ptc = Rc::clone(&edit_color_undo_pushed);
        let pop_swatches_ptc = Rc::clone(&pop_swatches_rc);
        let primary_swatches_ptc = Rc::clone(&swatch_buttons_rc);
        let area_ptc = drawing_area.clone();
        let entry_ptc = pop_entry.clone();
        let sync_hist_ptc = sync_history_btns.clone();
        let sync_ctx_ptc = Rc::clone(&sync_contextual_controls);
        let c = *color;
        btn.connect_clicked(move |_| {
            pending_color_ptc.set(c);
            set_pop_swatch_ui(&pop_swatches_ptc, c);
            let target = pending_target_ptc.borrow().clone();
            let mut st = ed_ptc.borrow_mut();
            st.text_color = Some(c);
            let mut sync_primary = matches!(target, Some(PendingTextTarget::Text { .. }));
            let mut changed = false;
            if let Some(PendingTextTarget::EditExisting { index }) = target
                && index < st.stack.items.len()
            {
                let needs_undo =
                    !edit_undo_ptc.get()
                        && st.stack.items.get(index).is_some_and(|ann| {
                            ann.current_text_color().is_some_and(|cur| cur != c)
                        });
                if needs_undo {
                    st.push_undo_snapshot();
                    edit_undo_ptc.set(true);
                }
                if let Some(ann) = st.stack.items.get_mut(index) {
                    changed = ann.set_text_color(c);
                    if matches!(ann, Annotation::Text { .. }) {
                        sync_primary = true;
                    }
                }
            }
            if sync_primary {
                st.color = c;
            }
            drop(st);
            if sync_primary {
                set_primary_swatch_ui(&primary_swatches_ptc, Some(idx));
            }
            sync_ctx_ptc();
            sync_hist_ptc();
            if changed {
                area_ptc.queue_draw();
            }
            entry_ptc.grab_focus();
        });
    }

    // Beautify frame swatch clicks
    for (idx, btn) in frame_buttons_rc.iter().enumerate() {
        let ed = Rc::clone(&ed);
        let sync_canvas_size = sync_canvas_size.clone();
        let chip = frame_preview_chip.clone();
        let btns = Rc::clone(&frame_buttons_rc);
        let pop = frame_popover.clone();
        btn.connect_clicked(move |_| {
            ed.borrow_mut().beautify = BeautifyStyle::from_index(idx as u32);
            update_swatch_picker_ui(&chip, &btns, "frame-swatch-", Some(idx));
            pop.popdown();
            sync_canvas_size();
        });
    }

    // Zoom buttons + Ctrl+Scroll
    {
        let ed = Rc::clone(&ed);
        let sync_canvas_size = sync_canvas_size.clone();
        zoom_out_btn.connect_clicked(move |_| {
            let mut st = ed.borrow_mut();
            st.zoom = (st.zoom - 0.15).clamp(EDITOR_MIN_ZOOM, EDITOR_MAX_ZOOM);
            drop(st);
            sync_canvas_size();
        });
    }
    {
        let ed = Rc::clone(&ed);
        let sync_canvas_size = sync_canvas_size.clone();
        let initial_zoom = initial_layout.zoom;
        zoom_reset_btn.connect_clicked(move |_| {
            let mut st = ed.borrow_mut();
            if (st.zoom - 1.0).abs() > 0.005 {
                st.zoom = 1.0;
            } else if (initial_zoom - 1.0).abs() > 0.005 {
                st.zoom = initial_zoom;
            }
            drop(st);
            sync_canvas_size();
        });
    }
    {
        let ed = Rc::clone(&ed);
        let sync_canvas_size = sync_canvas_size.clone();
        zoom_in_btn.connect_clicked(move |_| {
            let mut st = ed.borrow_mut();
            st.zoom = (st.zoom + 0.15).clamp(EDITOR_MIN_ZOOM, EDITOR_MAX_ZOOM);
            drop(st);
            sync_canvas_size();
        });
    }
    {
        let scroll_zoom =
            gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
        let ed = Rc::clone(&ed);
        let sync_canvas_size = sync_canvas_size.clone();
        scroll_zoom.connect_scroll(move |ctrl, _dx, dy| {
            let mods = ctrl.current_event_state();
            if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                let mut st = ed.borrow_mut();
                st.zoom = (st.zoom - dy * 0.1).clamp(EDITOR_MIN_ZOOM, EDITOR_MAX_ZOOM);
                drop(st);
                sync_canvas_size();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        scrolled.add_controller(scroll_zoom);
    }

    // Draw func (handles Zoom, Beautify gradient + shadow, Transparency checkerboard, Base image, Annotations, Crop preview)
    let ed_draw = Rc::clone(&ed);
    drawing_area.set_draw_func(move |_area, cr, _w, _h| {
        let Ok(st) = ed_draw.try_borrow() else {
            return;
        };
        let img_w = st.base_img.width() as f64;
        let img_h = st.base_img.height() as f64;
        let bounds = st.canvas_bounds();
        let pad = st.beautify.padding();

        let _ = cr.save();
        cr.scale(st.zoom, st.zoom);

        if pad > 0.0 {
            let _ =
                draw_beautify_backdrop_and_clip(cr, st.beautify, bounds.total_w, bounds.total_h);
            draw_rounded_rect(cr, pad, pad, bounds.total_w, bounds.total_h, 14.0);
            cr.clip();
            cr.translate(pad, pad);
        }

        draw_transparency_checkerboard(cr, bounds.total_w, bounds.total_h);

        let _ = cr.set_source_surface(&st.blurred_surface, bounds.ext_left, bounds.ext_top);
        let _ = cr.paint();

        if bounds.is_expanded() {
            let _ = cr.save();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
            cr.set_line_width(1.0);
            cr.set_dash(&[4.0, 4.0], 0.0);
            cr.rectangle(bounds.ext_left + 0.5, bounds.ext_top + 0.5, img_w, img_h);
            let _ = cr.stroke();
            let _ = cr.restore();
        }

        cr.translate(bounds.ext_left, bounds.ext_top);
        let _ = draw_vector_annotations(cr, &st.stack.items, st.preview.as_ref(), img_w, img_h);

        if st.tool == AnnotationTool::Select
            && let Some(idx) = st.selected_index
            && let Some(ann) = st.stack.items.get(idx)
        {
            let _ = draw_selection_box(cr, ann);
        }

        if let Some((cx, cy, cw, ch)) = st.crop_preview {
            let (nx, ny, nw, nh) = normalize_rect(cx, cy, cw, ch);
            if nw >= 2.0 && nh >= 2.0 {
                let _ = cr.save();
                cr.set_fill_rule(cairo::FillRule::EvenOdd);
                cr.rectangle(0.0, 0.0, img_w, img_h);
                cr.rectangle(nx, ny, nw, nh);
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.50);
                let _ = cr.fill();

                cr.set_source_rgba(0.98, 0.80, 0.14, 0.96);
                cr.set_line_width(2.0);
                cr.set_dash(&[6.0, 4.0], 0.0);
                cr.rectangle(nx, ny, nw, nh);
                let _ = cr.stroke();
                let _ = cr.restore();
            }
        }
        let _ = cr.restore();
    });

    // Tool selection wiring
    let bind_tool = |btn: &gtk4::ToggleButton, tool: AnnotationTool, default_size: Option<f64>| {
        let ed = Rc::clone(&ed);
        let size_spin = size_spin.clone();
        let area = drawing_area.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        btn.connect_toggled(move |b| {
            if b.is_active() {
                let mut st = ed.borrow_mut();
                st.tool = tool;
                if tool != AnnotationTool::Select {
                    st.selected_index = None;
                }
                drop(st);
                if let Some(sz) = default_size {
                    size_spin.set_value(sz);
                }
                sync_ctx();
                area.queue_draw();
            }
        });
    };
    bind_tool(&select_btn, AnnotationTool::Select, None);
    bind_tool(&rect_btn, AnnotationTool::Rectangle, Some(4.0));
    bind_tool(&arrow_btn, AnnotationTool::Arrow, Some(4.0));
    bind_tool(&ellipse_btn, AnnotationTool::Ellipse, Some(4.0));
    bind_tool(&marker_btn, AnnotationTool::Highlighter, Some(18.0));
    bind_tool(&pen_btn, AnnotationTool::Freehand, Some(4.0));
    bind_tool(&step_btn, AnnotationTool::StepBadge, Some(16.0));
    bind_tool(&text_btn, AnnotationTool::Text, Some(20.0));
    bind_tool(&bubble_btn, AnnotationTool::SpeechBubble, Some(16.0));
    bind_tool(&blur_btn, AnnotationTool::Blur, None);
    bind_tool(&spotlight_btn, AnnotationTool::Spotlight, None);
    bind_tool(&crop_btn, AnnotationTool::Crop, None);

    // Commit pending text / speech bubble
    let commit_text_entry = Rc::new({
        let ed = Rc::clone(&ed);
        let pending_target = Rc::clone(&pending_target);
        let pending_text_color = Rc::clone(&pending_text_color);
        let edit_color_undo_pushed = Rc::clone(&edit_color_undo_pushed);
        let pop_entry = pop_entry.clone();
        let popover = popover.clone();
        let sync_history_btns = sync_history_btns.clone();
        let sync_canvas_size = sync_canvas_size.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        move || {
            let text = pop_entry.text().trim().to_string();
            let chosen_color = pending_text_color.get();
            popover.popdown();
            let target = pending_target.borrow_mut().take();
            let already_pushed_undo = edit_color_undo_pushed.replace(false);
            if text.is_empty() {
                return;
            }
            if let Some(target) = target {
                let mut st = ed.borrow_mut();
                match target {
                    PendingTextTarget::EditExisting { index } => {
                        let text_changed = st.stack.items.get(index).and_then(|a| a.current_text())
                            != Some(text.as_str());
                        let color_changed = st
                            .stack
                            .items
                            .get(index)
                            .and_then(|a| a.current_text_color())
                            != Some(chosen_color);
                        if (text_changed || color_changed) && index < st.stack.items.len() {
                            if !already_pushed_undo {
                                st.push_undo_snapshot();
                            }
                            if let Some(ann) = st.stack.items.get_mut(index) {
                                ann.set_text(text);
                                ann.set_text_color(chosen_color);
                            }
                            drop(st);
                            sync_history_btns();
                            sync_ctx();
                            sync_canvas_size();
                        }
                    }
                    PendingTextTarget::Text { x, y } => {
                        let fill_color = st.fill_color;
                        let font_size = st.size_value.max(12.0);
                        st.text_color = Some(chosen_color);
                        st.push_undo_snapshot();
                        st.stack.items.push(Annotation::Text {
                            x,
                            y,
                            text,
                            color: chosen_color,
                            fill: fill_color,
                            font_size,
                        });
                        drop(st);
                        sync_history_btns();
                        sync_ctx();
                        sync_canvas_size();
                    }
                    PendingTextTarget::Bubble { x, y, w, h } => {
                        let color = st.color;
                        let fill_color = st.fill_color;
                        let font_size = st.size_value.max(12.0);
                        st.text_color = Some(chosen_color);
                        st.push_undo_snapshot();
                        st.stack.items.push(Annotation::SpeechBubble {
                            x,
                            y,
                            w,
                            h,
                            tail_x: x + w * 0.25,
                            tail_y: y + h + 26.0,
                            text,
                            fill: fill_color,
                            border: color,
                            text_color: chosen_color,
                            font_size,
                        });
                        drop(st);
                        sync_history_btns();
                        sync_ctx();
                        sync_canvas_size();
                    }
                }
            }
        }
    });

    {
        let commit = Rc::clone(&commit_text_entry);
        pop_entry.connect_activate(move |_| commit());
    }
    {
        let commit = Rc::clone(&commit_text_entry);
        pop_ok.connect_clicked(move |_| commit());
    }

    // Drag gesture for all drawing/manipulation tools
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);

    {
        let ed = Rc::clone(&ed);
        let pending_target = Rc::clone(&pending_target);
        let open_text_pop = Rc::clone(&popup_text_editor);
        let primary_swatches_begin = Rc::clone(&swatch_buttons_rc);
        let area = drawing_area.clone();
        let sync_history_btns = sync_history_btns.clone();
        let sync_ctrl_begin = Rc::clone(&syncing_controls);
        let size_spin_begin = size_spin.clone();
        let blur_spin_begin = blur_spin.clone();
        let set_fill_ui_begin = Rc::clone(&set_fill_ui_index);
        let sync_ctx_begin = Rc::clone(&sync_contextual_controls);
        let scrolled_begin = scrolled.clone();
        let sync_canvas_begin = sync_canvas_size.clone();
        drag.connect_drag_begin(move |_, wx, wy| {
            let Ok(mut st) = ed.try_borrow_mut() else {
                return;
            };
            let (ix, iy) = st.widget_to_image(wx, wy);
            let start_scrolled = area
                .compute_point(&scrolled_begin, &graphene::Point::new(wx as f32, wy as f32))
                .map(|p| (p.x() as f64, p.y() as f64));
            st.drag_start_widget = Some((wx, wy));
            st.drag_start_scrolled = start_scrolled;
            st.move_undo_pushed = false;
            match st.tool {
                AnnotationTool::Select => {
                    // Check if grabbing the draggable speech-bubble tail handle first
                    let grabbing_tail = st
                        .selected_index
                        .and_then(|idx| st.stack.items.get(idx))
                        .and_then(|ann| ann.speech_bubble_tail())
                        .is_some_and(|(tx, ty)| (ix - tx).hypot(iy - ty) <= 14.0);

                    if grabbing_tail {
                        st.dragging_tail = true;
                        st.drag_start = Some((ix, iy));
                        st.move_last_pos = Some((ix, iy));
                        drop(st);
                        area.queue_draw();
                        return;
                    }

                    st.dragging_tail = false;
                    let hit = st.stack.hit_test_topmost(ix, iy);
                    st.selected_index = hit;
                    st.drag_start = hit.map(|_| (ix, iy));
                    st.move_last_pos = hit.map(|_| (ix, iy));
                    let sel_color = hit
                        .and_then(|idx| st.stack.items.get(idx))
                        .and_then(|ann| ann.current_color());
                    let sel_size = hit
                        .and_then(|idx| st.stack.items.get(idx))
                        .and_then(|ann| ann.current_size());
                    let sel_blur = hit
                        .and_then(|idx| st.stack.items.get(idx))
                        .and_then(|ann| ann.current_blur_block_size());
                    let sel_fill = hit
                        .and_then(|idx| st.stack.items.get(idx))
                        .and_then(|ann| ann.current_fill());
                    drop(st);
                    if let Some(c) = sel_color {
                        set_primary_swatch_ui(&primary_swatches_begin, c.palette_index());
                    }
                    if sel_size.is_some() || sel_blur.is_some() || sel_fill.is_some() {
                        sync_ctrl_begin.set(true);
                        if let Some(sz) = sel_size {
                            size_spin_begin.set_value(sz);
                        }
                        if let Some(bs) = sel_blur {
                            blur_spin_begin.set_value(bs as f64);
                        }
                        if let Some(bf) = sel_fill {
                            set_fill_ui_begin(bf.preset_index() as usize);
                        }
                        sync_ctrl_begin.set(false);
                    }
                    sync_ctx_begin();
                    area.queue_draw();
                }
                AnnotationTool::Text => {
                    // Release RefCell borrow BEFORE popover.popup(), which synchronously
                    // cancels GestureDrag and fires drag_end!
                    let initial_color = st.effective_text_color();
                    drop(st);
                    *pending_target.borrow_mut() = Some(PendingTextTarget::Text { x: ix, y: iy });
                    open_text_pop("", initial_color, wx, wy);
                }
                AnnotationTool::StepBadge => {
                    let num = st.stack.next_step_number();
                    let color = st.color;
                    let radius = st.size_value.clamp(12.0, 32.0);
                    st.push_undo_snapshot();
                    st.stack.items.push(Annotation::StepBadge {
                        x: ix,
                        y: iy,
                        number: num,
                        color,
                        radius,
                    });
                    drop(st);
                    sync_history_btns();
                    sync_canvas_begin();
                }
                AnnotationTool::Freehand => {
                    st.drag_start = Some((ix, iy));
                    st.freehand_points = vec![(ix, iy)];
                }
                _ => {
                    st.drag_start = Some((ix, iy));
                }
            }
        });
    }

    {
        let ed = Rc::clone(&ed);
        let area = drawing_area.clone();
        let scrolled_upd = scrolled.clone();
        let sync_canvas_upd = sync_canvas_size.clone();
        drag.connect_drag_update(move |_, wox, woy| {
            let Ok(mut st) = ed.try_borrow_mut() else {
                return;
            };
            if st.tool == AnnotationTool::Select {
                if let (Some(idx), Some((sx, sy)), Some((lx, ly))) =
                    (st.selected_index, st.drag_start, st.move_last_pos)
                {
                    let (dsx, dsy) = st.drag_offset(&area, &scrolled_upd, wox, woy);
                    let cur_x = sx + dsx / st.zoom;
                    let cur_y = sy + dsy / st.zoom;
                    let dx = cur_x - lx;
                    let dy = cur_y - ly;
                    st.move_last_pos = Some((cur_x, cur_y));
                    if !st.move_undo_pushed && (dx.abs() > 0.1 || dy.abs() > 0.1) {
                        st.push_undo_snapshot();
                        st.move_undo_pushed = true;
                    }
                    if st.dragging_tail {
                        if let Some(Annotation::SpeechBubble { tail_x, tail_y, .. }) =
                            st.stack.items.get_mut(idx)
                        {
                            *tail_x = cur_x;
                            *tail_y = cur_y;
                        }
                    } else {
                        let mut is_blur = false;
                        if let Some(ann) = st.stack.items.get_mut(idx) {
                            ann.translate(dx, dy);
                            is_blur = matches!(ann, Annotation::Blur { .. });
                        }
                        if is_blur {
                            st.rebuild_blurred_surface();
                        }
                    }
                    let bounds_changed = st.canvas_bounds() != st.last_canvas_bounds;
                    drop(st);
                    if bounds_changed {
                        sync_canvas_upd();
                    } else {
                        area.queue_draw();
                    }
                }
                return;
            }
            let Some((sx, sy)) = st.drag_start else {
                return;
            };
            let (dsx, dsy) = st.drag_offset(&area, &scrolled_upd, wox, woy);
            let ox = dsx / st.zoom;
            let oy = dsy / st.zoom;
            let ex = sx + ox;
            let ey = sy + oy;
            let tool = st.tool;
            let color = st.color;
            let fill = st.fill_color;
            let size = st.size_value;
            let block_size = st.blur_block_size;

            if tool == AnnotationTool::Crop {
                st.crop_preview = Some((sx, sy, ox, oy));
                area.queue_draw();
                return;
            }

            if tool == AnnotationTool::Freehand {
                let should_push = st
                    .freehand_points
                    .last()
                    .map(|&(lx, ly)| (ex - lx).hypot(ey - ly) >= 2.0)
                    .unwrap_or(true);
                if should_push {
                    st.freehand_points.push((ex, ey));
                }
                st.preview = Some(Annotation::Freehand {
                    points: st.freehand_points.clone(),
                    color,
                    line_width: size.clamp(1.0, 24.0),
                });
                let bounds_changed = st.canvas_bounds() != st.last_canvas_bounds;
                drop(st);
                if bounds_changed {
                    sync_canvas_upd();
                } else {
                    area.queue_draw();
                }
                return;
            }

            let preview = match tool {
                AnnotationTool::Rectangle => Some(Annotation::Rectangle {
                    x: sx,
                    y: sy,
                    w: ox,
                    h: oy,
                    color,
                    fill,
                    line_width: size.clamp(1.0, 24.0),
                }),
                AnnotationTool::Arrow => Some(Annotation::Arrow {
                    x1: sx,
                    y1: sy,
                    x2: ex,
                    y2: ey,
                    color,
                    line_width: size.clamp(2.0, 24.0),
                }),
                AnnotationTool::Ellipse => Some(Annotation::Ellipse {
                    x: sx,
                    y: sy,
                    w: ox,
                    h: oy,
                    color,
                    fill,
                    line_width: size.clamp(1.0, 24.0),
                }),
                AnnotationTool::Highlighter => Some(Annotation::Highlighter {
                    x1: sx,
                    y1: sy,
                    x2: ex,
                    y2: ey,
                    color,
                    width: size.max(14.0),
                }),
                AnnotationTool::SpeechBubble => Some(Annotation::SpeechBubble {
                    x: sx,
                    y: sy,
                    w: ox,
                    h: oy,
                    tail_x: sx + ox * 0.25,
                    tail_y: sy + oy + 26.0,
                    text: "…".to_string(),
                    fill,
                    border: color,
                    text_color: st.effective_bubble_text_color(),
                    font_size: size.max(12.0),
                }),
                AnnotationTool::Blur => Some(Annotation::Blur {
                    x: sx,
                    y: sy,
                    w: ox,
                    h: oy,
                    block_size,
                }),
                AnnotationTool::Spotlight => Some(Annotation::Spotlight {
                    x: sx,
                    y: sy,
                    w: ox,
                    h: oy,
                }),
                _ => None,
            };
            st.preview = preview;
            if tool == AnnotationTool::Blur {
                st.rebuild_blurred_surface();
            }
            let bounds_changed = st.canvas_bounds() != st.last_canvas_bounds;
            drop(st);
            if bounds_changed {
                sync_canvas_upd();
            } else {
                area.queue_draw();
            }
        });
    }

    {
        let ed = Rc::clone(&ed);
        let area = drawing_area.clone();
        let sync_history_btns = sync_history_btns.clone();
        let sync_canvas_size = sync_canvas_size.clone();
        let sync_ctx_end = Rc::clone(&sync_contextual_controls);
        let scrolled_end = scrolled.clone();
        let pending_target = Rc::clone(&pending_target);
        let open_text_pop_end = Rc::clone(&popup_text_editor);
        let toast_overlay = toast_overlay.clone();

        drag.connect_drag_end(move |_, wox, woy| {
            let Ok(mut st) = ed.try_borrow_mut() else {
                return;
            };
            let Some((sx, sy)) = st.drag_start.take() else {
                return;
            };
            let (dsx, dsy) = st.drag_offset(&area, &scrolled_end, wox, woy);
            st.drag_start_widget = None;
            st.drag_start_scrolled = None;
            let ox = dsx / st.zoom;
            let oy = dsy / st.zoom;
            let ex = sx + ox;
            let ey = sy + oy;
            st.preview = None;
            st.crop_preview = None;
            let (nx, ny, nw, nh) = normalize_rect(sx, sy, ox, oy);
            let tool = st.tool;
            let color = st.color;
            let fill = st.fill_color;
            let size = st.size_value;
            let block_size = st.blur_block_size;

            match tool {
                AnnotationTool::Select => {
                    st.move_last_pos = None;
                    st.dragging_tail = false;
                    let pushed_undo = std::mem::take(&mut st.move_undo_pushed);
                    let bounds_changed = st.canvas_bounds() != st.last_canvas_bounds;
                    drop(st);
                    if pushed_undo {
                        sync_history_btns();
                    }
                    if bounds_changed {
                        sync_canvas_size();
                    } else {
                        area.queue_draw();
                    }
                    return;
                }
                AnnotationTool::Rectangle if nw >= 4.0 && nh >= 4.0 => {
                    st.push_undo_snapshot();
                    st.stack.items.push(Annotation::Rectangle {
                        x: nx,
                        y: ny,
                        w: nw,
                        h: nh,
                        color,
                        fill,
                        line_width: size.clamp(1.0, 24.0),
                    });
                }
                AnnotationTool::Arrow if (ex - sx).hypot(ey - sy) >= 8.0 => {
                    st.push_undo_snapshot();
                    st.stack.items.push(Annotation::Arrow {
                        x1: sx,
                        y1: sy,
                        x2: ex,
                        y2: ey,
                        color,
                        line_width: size.clamp(2.0, 24.0),
                    });
                }
                AnnotationTool::Ellipse if nw >= 4.0 && nh >= 4.0 => {
                    st.push_undo_snapshot();
                    st.stack.items.push(Annotation::Ellipse {
                        x: nx,
                        y: ny,
                        w: nw,
                        h: nh,
                        color,
                        fill,
                        line_width: size.clamp(1.0, 24.0),
                    });
                }
                AnnotationTool::Highlighter if (ex - sx).hypot(ey - sy) >= 6.0 => {
                    st.push_undo_snapshot();
                    st.stack.items.push(Annotation::Highlighter {
                        x1: sx,
                        y1: sy,
                        x2: ex,
                        y2: ey,
                        color,
                        width: size.max(14.0),
                    });
                }
                AnnotationTool::Freehand => {
                    let pts = std::mem::take(&mut st.freehand_points);
                    if pts.len() >= 2 {
                        st.push_undo_snapshot();
                        st.stack.items.push(Annotation::Freehand {
                            points: pts,
                            color,
                            line_width: size.clamp(1.0, 24.0),
                        });
                    }
                }
                AnnotationTool::Blur if nw >= 4.0 && nh >= 4.0 => {
                    st.push_undo_snapshot();
                    st.stack.items.push(Annotation::Blur {
                        x: nx,
                        y: ny,
                        w: nw,
                        h: nh,
                        block_size,
                    });
                    st.rebuild_blurred_surface();
                }
                AnnotationTool::Spotlight if nw >= 6.0 && nh >= 6.0 => {
                    st.push_undo_snapshot();
                    st.stack.items.push(Annotation::Spotlight {
                        x: nx,
                        y: ny,
                        w: nw,
                        h: nh,
                    });
                }
                AnnotationTool::Crop if nw >= 10.0 && nh >= 10.0 => {
                    let cx = nx.round().max(0.0) as u32;
                    let cy = ny.round().max(0.0) as u32;
                    let cw = nw.round().max(1.0) as u32;
                    let ch = nh.round().max(1.0) as u32;
                    if let Ok(cropped) = crop_region(&st.base_img, cx, cy, cw, ch) {
                        st.push_undo_snapshot();
                        st.base_img = cropped;
                        for ann in &mut st.stack.items {
                            ann.translate(-(cx as f64), -(cy as f64));
                        }
                        st.selected_index = None;
                        st.rebuild_blurred_surface();
                        drop(st);
                        sync_history_btns();
                        sync_ctx_end();
                        sync_canvas_size();
                        toast_overlay
                            .add_toast(plain_toast(tr("Bild zugeschnitten", "Image cropped")));
                        return;
                    }
                }
                AnnotationTool::SpeechBubble => {
                    let bw = if nw < 24.0 { 170.0 } else { nw.max(90.0) };
                    let bh = if nh < 20.0 { 72.0 } else { nh.max(48.0) };
                    let (px, py) = st.image_to_widget(nx + bw * 0.5, ny + bh * 0.5);
                    let initial_color = st.effective_bubble_text_color();
                    *pending_target.borrow_mut() = Some(PendingTextTarget::Bubble {
                        x: nx,
                        y: ny,
                        w: bw,
                        h: bh,
                    });
                    drop(st);
                    open_text_pop_end("", initial_color, px, py);
                    area.queue_draw();
                    return;
                }
                _ => {
                    if tool == AnnotationTool::Blur {
                        st.rebuild_blurred_surface();
                    }
                }
            }
            st.freehand_points.clear();
            st.move_undo_pushed = false;
            drop(st);
            sync_history_btns();
            sync_canvas_size();
        });
    }
    drawing_area.add_controller(drag);

    // Double-click any Text or SpeechBubble annotation to edit its text & color inline
    let dbl_click = gtk4::GestureClick::new();
    dbl_click.set_button(1);
    {
        let ed = Rc::clone(&ed);
        let pending_target = Rc::clone(&pending_target);
        let open_text_pop_dbl = Rc::clone(&popup_text_editor);
        let area = drawing_area.clone();
        let sync_ctx_dbl = Rc::clone(&sync_contextual_controls);
        dbl_click.connect_pressed(move |_, n_press, wx, wy| {
            if n_press != 2 {
                return;
            }
            let Ok(mut st) = ed.try_borrow_mut() else {
                return;
            };
            let (ix, iy) = st.widget_to_image(wx, wy);
            let Some(idx) = st.stack.hit_test_topmost(ix, iy) else {
                return;
            };
            let Some(ann) = st.stack.items.get(idx) else {
                return;
            };
            let Some(existing) = ann.current_text().map(str::to_string) else {
                return;
            };
            let existing_color = ann.current_text_color().unwrap_or(st.color);
            st.selected_index = Some(idx);
            st.drag_start = None;
            st.move_last_pos = None;
            st.dragging_tail = false;
            st.preview = None;
            st.crop_preview = None;
            // Release RefCell borrow before popover.popup(), which cancels GestureDrag!
            drop(st);
            *pending_target.borrow_mut() = Some(PendingTextTarget::EditExisting { index: idx });
            sync_ctx_dbl();
            open_text_pop_dbl(&existing, existing_color, wx, wy);
            area.queue_draw();
        });
    }
    drawing_area.add_controller(dbl_click);

    // Undo / Redo actions
    let do_undo = Rc::new({
        let ed = Rc::clone(&ed);
        let sync_history_btns = sync_history_btns.clone();
        let sync_canvas_size = sync_canvas_size.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        move || {
            let changed = ed.borrow_mut().undo();
            if changed {
                sync_history_btns();
                sync_ctx();
                sync_canvas_size();
            }
        }
    });

    let do_redo = Rc::new({
        let ed = Rc::clone(&ed);
        let sync_history_btns = sync_history_btns.clone();
        let sync_canvas_size = sync_canvas_size.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        move || {
            let changed = ed.borrow_mut().redo();
            if changed {
                sync_history_btns();
                sync_ctx();
                sync_canvas_size();
            }
        }
    });

    {
        let do_undo = Rc::clone(&do_undo);
        undo_btn.connect_clicked(move |_| do_undo());
    }
    {
        let do_redo = Rc::clone(&do_redo);
        redo_btn.connect_clicked(move |_| do_redo());
    }

    // Export / Copy / Apply actions (include active Beautify frame!)
    let render_current = Rc::new({
        let ed = Rc::clone(&ed);
        move || {
            let st = ed.borrow();
            render_final_image_with_beautify(&st.base_img, &st.stack.items, st.beautify)
        }
    });

    let copy_flash_gen = Rc::new(Cell::new(0_u64));
    let do_copy = Rc::new({
        let render_current = Rc::clone(&render_current);
        let toast_overlay = toast_overlay.clone();
        let copy_btn_flash = copy_btn.clone();
        let copy_flash_gen = Rc::clone(&copy_flash_gen);
        move || match render_current().and_then(|img| copy_rgba_to_clipboard(&img)) {
            Ok(()) => {
                crate::ui::flash_copy_feedback(
                    &copy_btn_flash,
                    &copy_flash_gen,
                    "jas-copy",
                    hdr_px,
                );
                toast_overlay.add_toast(plain_toast(tr(
                    "Bearbeitetes Bild kopiert",
                    "Edited image copied",
                )));
            }
            Err(err) => {
                toast_overlay.add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error"))))
            }
        }
    });

    let do_save = Rc::new({
        let render_current = Rc::clone(&render_current);
        let state = state.clone();
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        let ed = Rc::clone(&ed);
        move || {
            let (created_at, bounds) = {
                let st = ed.borrow();
                (
                    st.history_item
                        .as_ref()
                        .map(|i| i.created_at)
                        .unwrap_or_else(chrono::Utc::now),
                    st.canvas_bounds(),
                )
            };
            let (save_dir, suggested_name) = {
                let cfg = state.config.borrow();
                (
                    cfg.ensure_effective_save_dir(),
                    cfg.format_export_filename(
                        created_at,
                        bounds.total_w.round().max(1.0) as u32,
                        bounds.total_h.round().max(1.0) as u32,
                    ),
                )
            };
            let dialog = gtk4::FileDialog::builder()
                .title(tr("Screenshot exportieren", "Export Screenshot"))
                .initial_name(&suggested_name)
                .initial_folder(&gtk4::gio::File::for_path(save_dir))
                .build();
            let render_current = Rc::clone(&render_current);
            let export_fmt = state.config.borrow().export_format;
            let toast_overlay = toast_overlay.clone();
            dialog.save(Some(&window), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dest) = file.path()
                {
                    match render_current()
                        .and_then(|img| crate::capture::export_rgba_image(&img, &dest, export_fmt))
                    {
                        Ok(()) => toast_overlay.add_toast(plain_toast(&format!(
                            "{}: {}",
                            tr("Exportiert", "Exported"),
                            dest.file_name().and_then(|n| n.to_str()).unwrap_or("Bild")
                        ))),
                        Err(err) => toast_overlay
                            .add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error")))),
                    }
                }
            });
        }
    });

    let do_apply = Rc::new({
        let ed = Rc::clone(&ed);
        let state = state.clone();
        let render_current = Rc::clone(&render_current);
        let toast_overlay = toast_overlay.clone();
        move || match render_current() {
            Ok(rendered) => {
                let existing_id = ed.borrow().history_item.as_ref().map(|i| i.id.clone());
                let max_hist = state.config.borrow().max_history;
                let res = match existing_id {
                    Some(id) => state.store.update_image(&id, &rendered),
                    None => state.store.add_image(&rendered, max_hist),
                };
                match res {
                    Ok(updated) => {
                        ed.borrow_mut().history_item = Some(updated);
                        let _ = copy_rgba_to_clipboard(&rendered);
                        toast_overlay.add_toast(plain_toast(tr(
                            "In Historie übernommen & in Zwischenablage kopiert",
                            "Saved to history & copied to clipboard",
                        )));
                    }
                    Err(err) => {
                        toast_overlay
                            .add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error"))));
                    }
                }
            }
            Err(err) => {
                toast_overlay.add_toast(plain_toast(&format!("{}: {err}", tr("Fehler", "Error"))))
            }
        }
    });

    {
        let do_copy = Rc::clone(&do_copy);
        copy_btn.connect_clicked(move |_| do_copy());
    }
    {
        let do_save = Rc::clone(&do_save);
        save_btn.connect_clicked(move |_| do_save());
    }
    {
        let do_apply = Rc::clone(&do_apply);
        apply_btn.connect_clicked(move |_| do_apply());
    }

    // Rotate 90° CW & Flip Horizontal
    {
        let ed = Rc::clone(&ed);
        let sync_canvas_size = sync_canvas_size.clone();
        let sync_history_btns = sync_history_btns.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        let toast_overlay = toast_overlay.clone();
        rotate_btn.connect_clicked(move |_| {
            let mut st = ed.borrow_mut();
            st.push_undo_snapshot();
            let old_h = st.base_img.height() as f64;
            st.base_img = image::imageops::rotate90(&st.base_img);
            for ann in &mut st.stack.items {
                ann.rotate_90_cw(old_h);
            }
            st.selected_index = None;
            st.rebuild_blurred_surface();
            drop(st);
            sync_history_btns();
            sync_ctx();
            sync_canvas_size();
            toast_overlay.add_toast(plain_toast(tr("Um 90° gedreht", "Rotated 90°")));
        });
    }
    {
        let ed = Rc::clone(&ed);
        let sync_canvas_size = sync_canvas_size.clone();
        let sync_history_btns = sync_history_btns.clone();
        let sync_ctx = Rc::clone(&sync_contextual_controls);
        let toast_overlay = toast_overlay.clone();
        flip_btn.connect_clicked(move |_| {
            let mut st = ed.borrow_mut();
            st.push_undo_snapshot();
            let width = st.base_img.width() as f64;
            st.base_img = image::imageops::flip_horizontal(&st.base_img);
            for ann in &mut st.stack.items {
                ann.flip_horizontal(width);
            }
            st.selected_index = None;
            st.rebuild_blurred_surface();
            drop(st);
            sync_history_btns();
            sync_ctx();
            sync_canvas_size();
            toast_overlay.add_toast(plain_toast(tr(
                "Horizontal gespiegelt",
                "Flipped horizontally",
            )));
        });
    }

    // Offline OCR via Tesseract
    {
        let render_current = Rc::clone(&render_current);
        let toast_overlay = toast_overlay.clone();
        let ocr_btn_ref = ocr_btn.clone();
        ocr_btn.connect_clicked(move |btn| {
            let img = match render_current() {
                Ok(img) => img,
                Err(err) => {
                    toast_overlay.add_toast(plain_toast(&format!(
                        "{}: {err}",
                        tr("OCR-Fehler", "OCR error")
                    )));
                    return;
                }
            };
            btn.set_sensitive(false);
            let rx = ocr::spawn_ocr_async(img);
            let toast_overlay = toast_overlay.clone();
            let btn_done = ocr_btn_ref.clone();
            glib::MainContext::default().spawn_local(async move {
                match rx.recv().await {
                    Ok(Ok(text)) => {
                        let chars = text.chars().count();
                        match copy_text_to_clipboard(&text) {
                            Ok(()) => toast_overlay.add_toast(plain_toast(
                                &tr(
                                    "Text erkannt & kopiert ({chars} Zeichen)",
                                    "Text recognized & copied ({chars} chars)",
                                )
                                .replace("{chars}", &chars.to_string()),
                            )),
                            Err(err) => toast_overlay.add_toast(plain_toast(&format!(
                                "{}: {err}",
                                tr("Fehler", "Error")
                            ))),
                        }
                    }
                    Ok(Err(err)) => {
                        toast_overlay.add_toast(plain_toast(&format!("{err}")));
                    }
                    Err(_) => {}
                }
                btn_done.set_sensitive(true);
            });
        });
    }

    // Keyboard shortcuts inside editor
    let key_ctrl = gtk4::EventControllerKey::new();
    let win_key = window.clone();
    let do_undo_k = Rc::clone(&do_undo);
    let do_redo_k = Rc::clone(&do_redo);
    let do_copy_k = Rc::clone(&do_copy);
    let do_save_k = Rc::clone(&do_save);
    let ed_key = Rc::clone(&ed);
    let pop_key = popover.clone();
    let sync_hist_key = sync_history_btns.clone();
    let sync_ctx_key = Rc::clone(&sync_contextual_controls);
    let sync_canvas_key = sync_canvas_size.clone();
    let state_key = state.clone();

    key_ctrl.connect_key_pressed(move |_, key, _, mods| {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        match key {
            gdk::Key::Escape => {
                win_key.close();
                glib::Propagation::Stop
            }
            gdk::Key::h | gdk::Key::H if ctrl => {
                crate::ui::carousel::open_carousel(state_key.clone());
                glib::Propagation::Stop
            }
            gdk::Key::Delete | gdk::Key::BackSpace if !pop_key.is_visible() => {
                let mut st = ed_key.borrow_mut();
                if let Some(idx) = st.selected_index.take()
                    && idx < st.stack.items.len()
                {
                    st.push_undo_snapshot();
                    st.stack.remove_at(idx);
                    st.rebuild_blurred_surface();
                    drop(st);
                    sync_hist_key();
                    sync_ctx_key();
                    sync_canvas_key();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
            gdk::Key::z | gdk::Key::Z if ctrl => {
                do_undo_k();
                glib::Propagation::Stop
            }
            gdk::Key::y | gdk::Key::Y if ctrl => {
                do_redo_k();
                glib::Propagation::Stop
            }
            gdk::Key::c | gdk::Key::C if ctrl => {
                do_copy_k();
                glib::Propagation::Stop
            }
            gdk::Key::s | gdk::Key::S if ctrl => {
                do_save_k();
                glib::Propagation::Stop
            }
            gdk::Key::v | gdk::Key::V if !ctrl => {
                select_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_1 if !ctrl => {
                rect_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_2 if !ctrl => {
                arrow_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_3 if !ctrl => {
                ellipse_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_4 if !ctrl => {
                marker_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_5 if !ctrl => {
                pen_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_6 if !ctrl => {
                step_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_7 if !ctrl => {
                text_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_8 if !ctrl => {
                bubble_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_9 if !ctrl => {
                blur_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::_0 if !ctrl => {
                spotlight_btn.set_active(true);
                glib::Propagation::Stop
            }
            gdk::Key::c | gdk::Key::C if !ctrl => {
                crop_btn.set_active(true);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(key_ctrl);

    if state.config.borrow().auto_copy_clipboard {
        let ed_clip = Rc::clone(&ed);
        let copied_once = Rc::new(Cell::new(false));
        let schedule_initial_copy = {
            let ed_c = Rc::clone(&ed_clip);
            let done = Rc::clone(&copied_once);
            move || {
                if done.get() {
                    return;
                }
                done.set(true);
                let ed_delayed = Rc::clone(&ed_c);
                glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                    let _ = copy_rgba_to_clipboard(&ed_delayed.borrow().base_img);
                });
            }
        };
        {
            let trigger = schedule_initial_copy.clone();
            window.connect_is_active_notify(move |win| {
                if win.is_active() {
                    trigger();
                }
            });
        }
        window.present();
        if window.is_active() {
            schedule_initial_copy();
        }
    } else {
        window.present();
    }
    let sidebar_enter = tool_scroller.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(16), move || {
        sidebar_enter.remove_css_class("entering-left");
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EditorIconSize;

    #[test]
    fn smart_layout_large_capture_on_1080p_fits_without_scrollbars() {
        let layout = compute_smart_editor_layout(1920, 1080, 1920, 1080, EditorIconSize::Medium);
        let (_, _, _, chrome_w, chrome_h) = editor_chrome_metrics(EditorIconSize::Medium);
        let max_win_w = (1920.0 * MONITOR_WIDTH_FRACTION).round() as i32;
        let max_win_h = (1080.0 * MONITOR_HEIGHT_FRACTION).round() as i32;

        assert!(layout.zoom < 1.0);
        assert!(layout.win_w <= max_win_w);
        assert!(layout.win_h <= max_win_h);
        assert!(layout.win_w < max_win_w, "width should tighten to aspect");
        assert!((1920.0 * layout.zoom).ceil() as i32 <= layout.win_w - chrome_w);
        assert!((1080.0 * layout.zoom).ceil() as i32 <= layout.win_h - chrome_h);
    }

    #[test]
    fn smart_layout_1080p_capture_on_1440p_opens_100_percent_uncropped() {
        let layout = compute_smart_editor_layout(1920, 1080, 2560, 1440, EditorIconSize::Medium);
        let (_, _, _, chrome_w, chrome_h) = editor_chrome_metrics(EditorIconSize::Medium);

        assert!((layout.zoom - 1.0).abs() < f64::EPSILON);
        assert_eq!(layout.win_w, 1920 + chrome_w);
        assert_eq!(layout.win_h, 1080 + chrome_h);
    }

    #[test]
    fn smart_layout_tiny_snippets_auto_upscale_cleanly() {
        let (_, _, _, chrome_w, chrome_h) = editor_chrome_metrics(EditorIconSize::Medium);

        let tiny = compute_smart_editor_layout(80, 40, 1920, 1080, EditorIconSize::Medium);
        assert!((tiny.zoom - AUTO_UPSCALE_MAX).abs() < f64::EPSILON);
        assert!((80.0 * tiny.zoom).ceil() as i32 <= tiny.win_w - chrome_w);
        assert!((40.0 * tiny.zoom).ceil() as i32 <= tiny.win_h - chrome_h);

        let small = compute_smart_editor_layout(220, 140, 1920, 1080, EditorIconSize::Medium);
        assert!(small.zoom >= 2.0);
        assert!(((small.zoom * 4.0) - (small.zoom * 4.0).round()).abs() < f64::EPSILON);
        assert!((220.0 * small.zoom).ceil() as i32 <= small.win_w - chrome_w);
        assert!((140.0 * small.zoom).ceil() as i32 <= small.win_h - chrome_h);

        let medium_small =
            compute_smart_editor_layout(400, 250, 1920, 1080, EditorIconSize::Medium);
        assert!((medium_small.zoom - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn smart_layout_medium_capture_stays_100_percent() {
        let layout = compute_smart_editor_layout(900, 550, 1920, 1080, EditorIconSize::Medium);
        let (_, _, _, chrome_w, chrome_h) = editor_chrome_metrics(EditorIconSize::Medium);

        assert!((layout.zoom - 1.0).abs() < f64::EPSILON);
        assert_eq!(layout.win_w, 900 + chrome_w);
        assert_eq!(layout.win_h, 550 + chrome_h);
    }

    #[test]
    fn smart_layout_dual_monitor_ultrawide_fits_completely() {
        let layout = compute_smart_editor_layout(3840, 1080, 1920, 1080, EditorIconSize::Medium);
        let (_, _, _, chrome_w, chrome_h) = editor_chrome_metrics(EditorIconSize::Medium);

        assert!(layout.zoom < 0.5);
        assert!(layout.zoom >= EDITOR_MIN_ZOOM);
        assert!((3840.0 * layout.zoom).ceil() as i32 <= layout.win_w - chrome_w);
        assert!((1080.0 * layout.zoom).ceil() as i32 <= layout.win_h - chrome_h);
    }

    #[test]
    fn smart_layout_extreme_tall_respects_min_zoom_floor() {
        let layout = compute_smart_editor_layout(400, 9000, 1920, 1080, EditorIconSize::Medium);
        assert!((layout.zoom - EDITOR_MIN_ZOOM).abs() < f64::EPSILON);
    }

    #[test]
    fn smart_layout_respects_icon_size_variants() {
        for icon_size in [
            EditorIconSize::Small,
            EditorIconSize::Medium,
            EditorIconSize::Large,
        ] {
            let (min_w, _, hard_min_h, _, _) = editor_chrome_metrics(icon_size);
            let layout = compute_smart_editor_layout(300, 200, 1920, 1080, icon_size);
            assert_eq!(layout.min_w, min_w);
            assert_eq!(layout.hard_min_h, hard_min_h);
            assert!(layout.win_w >= layout.min_w);
            assert!(layout.win_h >= layout.hard_min_h);
        }
    }
}
