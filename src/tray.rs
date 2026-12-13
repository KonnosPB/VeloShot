//! System tray / StatusNotifierItem integration via pure-Rust `ksni`.

use std::io::Cursor;
use std::sync::OnceLock;

use gtk4::cairo;
use image::ImageFormat;
use ksni::menu::{MenuItem, StandardItem, SubMenu};
use ksni::{Icon, ToolTip, Tray, TrayMethods};

use crate::annotations::{cairo_surface_to_rgba, draw_rounded_rect};
use crate::i18n::tr;

/// Commands triggered from the desktop top-bar / taskbar tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Capture,
    CaptureDelayed {
        delay_secs: u64,
        fullscreen: Option<bool>,
    },
    CancelCountdown,
    History,
    MainWindow,
    Settings,
    Quit,
}

/// Handle used by the UI thread to show or clear a live countdown badge in the tray icon.
#[derive(Clone)]
pub struct TrayController {
    tx: async_channel::Sender<Option<u64>>,
}

impl TrayController {
    pub fn noop() -> Self {
        let (tx, rx) = async_channel::bounded(1);
        drop(rx);
        Self { tx }
    }

    pub fn set_countdown(&self, remaining_secs: Option<u64>) {
        let _ = self.tx.try_send(remaining_secs);
    }
}

struct SnapTray {
    tx: async_channel::Sender<TrayCommand>,
    countdown_secs: Option<u64>,
}

impl SnapTray {
    fn send(&self, cmd: TrayCommand) {
        let _ = self.tx.try_send(cmd);
    }
}

impl Tray for SnapTray {
    fn id(&self) -> String {
        "veloshot".to_string()
    }

    fn title(&self) -> String {
        "VeloShot".to_string()
    }

    fn icon_name(&self) -> String {
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        if let Some(secs) = self.countdown_secs {
            [22, 32, 48, 64]
                .into_iter()
                .map(|size| render_countdown_tray_icon(size, secs))
                .collect()
        } else {
            tray_icon_pixmaps()
        }
    }

    fn tool_tip(&self) -> ToolTip {
        let description = if let Some(secs) = self.countdown_secs {
            tr(
                "VeloShot — Aufnahme in {secs} s (Klick zum Abbrechen)",
                "VeloShot — Capturing in {secs} s (click to cancel)",
            )
            .replace("{secs}", &secs.to_string())
        } else {
            tr(
                "Klick: Bereich aufnehmen • Rechtsklick: Karussell & Einstellungen",
                "Click: Capture region • Right-click: Carousel & Settings",
            )
            .to_string()
        };
        ToolTip {
            title: "VeloShot".to_string(),
            description,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        if self.countdown_secs.is_some() {
            self.send(TrayCommand::CancelCountdown);
        } else {
            self.send(TrayCommand::Capture);
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let tx_cap = self.tx.clone();
        let tx_hist = self.tx.clone();
        let tx_win = self.tx.clone();
        let tx_prefs = self.tx.clone();
        let tx_quit = self.tx.clone();
        let icons = tray_menu_icons();

        let mut items: Vec<MenuItem<Self>> = Vec::new();
        if let Some(secs) = self.countdown_secs {
            let tx_cancel = self.tx.clone();
            items.push(MenuItem::Standard(StandardItem {
                label: tr(
                    "Countdown abbrechen ({secs} s)",
                    "Cancel Countdown ({secs} s)",
                )
                .replace("{secs}", &secs.to_string()),
                icon_name: String::new(),
                icon_data: icons.quit.clone(),
                activate: Box::new(move |_| {
                    let _ = tx_cancel.try_send(TrayCommand::CancelCountdown);
                }),
                ..Default::default()
            }));
            items.push(MenuItem::Separator);
        }

        let mut delayed_submenu: Vec<MenuItem<Self>> = Vec::new();
        for secs in [3_u64, 5_u64, 10_u64] {
            let tx_d = self.tx.clone();
            delayed_submenu.push(MenuItem::Standard(StandardItem {
                label: format!("{secs} s"),
                icon_name: String::new(),
                icon_data: icons.timer.clone(),
                activate: Box::new(move |_| {
                    let _ = tx_d.try_send(TrayCommand::CaptureDelayed {
                        delay_secs: secs,
                        fullscreen: None,
                    });
                }),
                ..Default::default()
            }));
        }
        delayed_submenu.push(MenuItem::Separator);
        for secs in [3_u64, 5_u64, 10_u64] {
            let tx_df = self.tx.clone();
            delayed_submenu.push(MenuItem::Standard(StandardItem {
                label: tr("{secs} s (Vollbild)", "{secs} s (Fullscreen)")
                    .replace("{secs}", &secs.to_string()),
                icon_name: String::new(),
                icon_data: icons.timer.clone(),
                activate: Box::new(move |_| {
                    let _ = tx_df.try_send(TrayCommand::CaptureDelayed {
                        delay_secs: secs,
                        fullscreen: Some(true),
                    });
                }),
                ..Default::default()
            }));
        }

        items.extend([
            MenuItem::Standard(StandardItem {
                label: tr("Bereich aufnehmen", "Capture Region").to_string(),
                icon_name: String::new(),
                icon_data: icons.capture.clone(),
                activate: Box::new(move |_| {
                    let _ = tx_cap.try_send(TrayCommand::Capture);
                }),
                ..Default::default()
            }),
            MenuItem::SubMenu(SubMenu {
                label: tr("Verzögert aufnehmen", "Delayed Capture").to_string(),
                enabled: true,
                visible: true,
                icon_name: String::new(),
                icon_data: icons.timer.clone(),
                submenu: delayed_submenu,
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: tr("Verlauf-Karussell öffnen", "Open Carousel History").to_string(),
                icon_name: String::new(),
                icon_data: icons.history.clone(),
                activate: Box::new(move |_| {
                    let _ = tx_hist.try_send(TrayCommand::History);
                }),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: tr("Hauptfenster öffnen", "Open Main Window").to_string(),
                icon_name: String::new(),
                icon_data: icons.window.clone(),
                activate: Box::new(move |_| {
                    let _ = tx_win.try_send(TrayCommand::MainWindow);
                }),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: tr("Einstellungen", "Preferences").to_string(),
                icon_name: String::new(),
                icon_data: icons.settings.clone(),
                activate: Box::new(move |_| {
                    let _ = tx_prefs.try_send(TrayCommand::Settings);
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::Standard(StandardItem {
                label: tr("Beenden", "Quit").to_string(),
                icon_name: String::new(),
                icon_data: icons.quit.clone(),
                activate: Box::new(move |_| {
                    let _ = tx_quit.try_send(TrayCommand::Quit);
                }),
                ..Default::default()
            }),
        ]);

        items
    }
}

/// Spawns the StatusNotifierItem tray service in the background Tokio runtime.
pub fn spawn_tray() -> (async_channel::Receiver<TrayCommand>, TrayController) {
    let (tx, rx) = async_channel::unbounded();
    let (update_tx, update_rx) = async_channel::unbounded::<Option<u64>>();
    crate::capture::tokio_runtime().spawn(async move {
        let tray = SnapTray {
            tx,
            countdown_secs: None,
        };
        let res = if crate::shortcuts::is_running_in_snap() {
            tray.disable_dbus_name(true).spawn().await
        } else {
            tray.spawn().await
        };
        match res {
            Ok(handle) => {
                while let Ok(remaining) = update_rx.recv().await {
                    let _ = handle
                        .update(|tray: &mut SnapTray| {
                            tray.countdown_secs = remaining;
                        })
                        .await;
                }
            }
            Err(err) => {
                eprintln!("Taskleisten-Symbol konnte nicht registriert werden: {err}");
            }
        }
    });
    (rx, TrayController { tx: update_tx })
}

/// Returns cached multi-size branded ARGB32 pixmaps (`22`, `32`, `48`, `64` px) for sharp panel rendering.
fn tray_icon_pixmaps() -> Vec<Icon> {
    static CACHE: OnceLock<Vec<Icon>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            [22, 32, 48, 64]
                .into_iter()
                .map(render_branded_tray_icon)
                .collect()
        })
        .clone()
}

/// Renders a high-contrast countdown badge with bold centered digits for the GNOME top bar.
fn render_countdown_tray_icon(size: i32, secs: u64) -> Icon {
    let s = size as f64;
    let mut surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).expect("cairo surface");
    {
        let cr = cairo::Context::new(&surface).expect("cairo context");
        cr.set_operator(cairo::Operator::Clear);
        let _ = cr.paint();
        cr.set_operator(cairo::Operator::Over);

        // Vibrant crimson rounded squircle badge (#e03131) to stand out clearly during countdown
        draw_rounded_rect(&cr, 0.0, 0.0, s, s, s * 0.22);
        cr.set_source_rgba(0.878, 0.192, 0.192, 1.0);
        let _ = cr.fill();

        let text = secs.to_string();
        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
        let font_size = if text.len() >= 2 { s * 0.56 } else { s * 0.68 };
        cr.set_font_size(font_size);
        if let Ok(extents) = cr.text_extents(&text) {
            let x = (s - extents.width()) * 0.5 - extents.x_bearing();
            let y = (s - extents.height()) * 0.5 - extents.y_bearing();
            cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            cr.move_to(x, y);
            let _ = cr.show_text(&text);
        }
    }
    cairo_surface_to_tray_icon(&mut surface, size)
}

fn cairo_surface_to_tray_icon(surface: &mut cairo::ImageSurface, size: i32) -> Icon {
    surface.flush();
    let stride = surface.stride() as usize;
    let raw = surface.data().expect("cairo surface data");
    let mut data = vec![0u8; (size * size * 4) as usize];

    for y in 0..size as usize {
        let src_row = y * stride;
        let dst_row = y * size as usize * 4;
        for x in 0..size as usize {
            let si = src_row + x * 4;
            let di = dst_row + x * 4;
            // Cairo ARgb32 on little-endian: [B, G, R, A] premultiplied
            let b = raw[si];
            let g = raw[si + 1];
            let r = raw[si + 2];
            let a = raw[si + 3];
            let (ur, ug, ub) = if a == 0 {
                (0, 0, 0)
            } else if a == 255 {
                (r, g, b)
            } else {
                let af = a as f64 / 255.0;
                (
                    (r as f64 / af).round().clamp(0.0, 255.0) as u8,
                    (g as f64 / af).round().clamp(0.0, 255.0) as u8,
                    (b as f64 / af).round().clamp(0.0, 255.0) as u8,
                )
            };
            // StatusNotifierItem expects network byte order: [A, R, G, B]
            data[di] = a;
            data[di + 1] = ur;
            data[di + 2] = ug;
            data[di + 3] = ub;
        }
    }

    Icon {
        width: size,
        height: size,
        data,
    }
}

/// Renders the branded VeloShot camera-silhouette tray icon (`#ff9a3c` → `#e8590c` warm
/// amber-orange to coral gradient, crisp white aperture lens ring with dark glass glint,
/// and bright `#fff7e6` flash LED dot).
fn render_branded_tray_icon(size: i32) -> Icon {
    let s = size as f64;
    let mut surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).expect("cairo surface");
    {
        let cr = cairo::Context::new(&surface).expect("cairo context");
        cr.set_operator(cairo::Operator::Clear);
        let _ = cr.paint();
        cr.set_operator(cairo::Operator::Over);

        // Unified camera body + top viewfinder prism silhouette
        let r = s * 0.15;
        let left = s * 0.06;
        let top = s * 0.25;
        let right = s * 0.94;
        let bottom = s * 0.88;
        cr.new_path();
        cr.move_to(left + r, top);
        cr.line_to(s * 0.24, top);
        cr.line_to(s * 0.32, s * 0.145);
        cr.curve_to(s * 0.335, s * 0.13, s * 0.345, s * 0.13, s * 0.36, s * 0.13);
        cr.line_to(s * 0.64, s * 0.13);
        cr.curve_to(
            s * 0.655,
            s * 0.13,
            s * 0.665,
            s * 0.13,
            s * 0.68,
            s * 0.145,
        );
        cr.line_to(s * 0.76, top);
        cr.line_to(right - r, top);
        cr.arc(right - r, top + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
        cr.line_to(right, bottom - r);
        cr.arc(right - r, bottom - r, r, 0.0, std::f64::consts::FRAC_PI_2);
        cr.line_to(left + r, bottom);
        cr.arc(
            left + r,
            bottom - r,
            r,
            std::f64::consts::FRAC_PI_2,
            std::f64::consts::PI,
        );
        cr.line_to(left, top + r);
        cr.arc(
            left + r,
            top + r,
            r,
            std::f64::consts::PI,
            3.0 * std::f64::consts::FRAC_PI_2,
        );
        cr.close_path();

        let grad = cairo::LinearGradient::new(s * 0.07, s * 0.14, s * 0.93, s * 0.88);
        grad.add_color_stop_rgba(0.0, 1.0, 0.604, 0.235, 1.0); // #ff9a3c
        grad.add_color_stop_rgba(1.0, 0.910, 0.349, 0.047, 1.0); // #e8590c
        let _ = cr.set_source(&grad);
        let _ = cr.fill_preserve();

        // Subtle specular outline so the silhouette separates cleanly on both dark & light panels
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.30);
        cr.set_line_width((s * 0.032).max(0.8));
        let _ = cr.stroke();

        // Centered camera lens (warm obsidian glass + subtle amber iris + glint + crisp white ring)
        let cx = s * 0.50;
        let cy = s * 0.565;
        cr.arc(cx, cy, s * 0.215, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(0.094, 0.078, 0.125, 0.88);
        let _ = cr.fill();

        cr.arc(cx, cy, s * 0.105, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(1.0, 0.753, 0.471, 0.42);
        let _ = cr.fill();

        cr.arc(
            cx - s * 0.062,
            cy - s * 0.062,
            (s * 0.042).max(0.9),
            0.0,
            std::f64::consts::TAU,
        );
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.94);
        let _ = cr.fill();

        cr.arc(cx, cy, s * 0.21, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        cr.set_line_width((s * 0.082).max(1.8));
        let _ = cr.stroke();

        // Bright cream-white flash LED / shutter accent dot (#fff7e6)
        cr.arc(
            s * 0.79,
            s * 0.375,
            (s * 0.066).max(1.5),
            0.0,
            std::f64::consts::TAU,
        );
        cr.set_source_rgba(1.0, 0.969, 0.902, 0.96);
        let _ = cr.fill();
    }

    cairo_surface_to_tray_icon(&mut surface, size)
}

struct TrayMenuIcons {
    capture: Vec<u8>,
    timer: Vec<u8>,
    history: Vec<u8>,
    window: Vec<u8>,
    settings: Vec<u8>,
    quit: Vec<u8>,
}

fn tray_menu_icons() -> &'static TrayMenuIcons {
    static CACHE: OnceLock<TrayMenuIcons> = OnceLock::new();
    CACHE.get_or_init(|| TrayMenuIcons {
        capture: render_png_menu_icon(draw_menu_capture),
        timer: render_png_menu_icon(draw_menu_timer),
        history: render_png_menu_icon(draw_menu_history),
        window: render_png_menu_icon(draw_menu_window),
        settings: render_png_menu_icon(draw_menu_settings),
        quit: render_png_menu_icon(draw_menu_quit),
    })
}

fn render_png_menu_icon(draw_fn: fn(&cairo::Context)) -> Vec<u8> {
    let mut surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, 24, 24).expect("cairo surface");
    {
        let cr = cairo::Context::new(&surface).expect("cairo context");
        cr.set_operator(cairo::Operator::Clear);
        let _ = cr.paint();
        cr.set_operator(cairo::Operator::Over);
        draw_fn(&cr);
    }
    let Ok(rgba) = cairo_surface_to_rgba(&mut surface) else {
        return Vec::new();
    };
    let mut buf = Cursor::new(Vec::new());
    if rgba.write_to(&mut buf, ImageFormat::Png).is_ok() {
        buf.into_inner()
    } else {
        Vec::new()
    }
}

fn draw_menu_capture(cr: &cairo::Context) {
    draw_rounded_rect(cr, 2.5, 2.5, 19.0, 19.0, 5.5);
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.18);
    let _ = cr.fill();

    cr.set_source_rgba(0.902, 0.922, 0.949, 0.94);
    cr.set_line_width(1.85);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    for (cx, cy, dx, dy) in [
        (5.0, 5.0, 3.5, 3.5),
        (19.0, 5.0, -3.5, 3.5),
        (5.0, 19.0, 3.5, -3.5),
        (19.0, 19.0, -3.5, -3.5),
    ] {
        cr.move_to(cx + dx, cy);
        cr.line_to(cx, cy);
        cr.line_to(cx, cy + dy);
        let _ = cr.stroke();
    }

    cr.set_source_rgba(0.431, 0.659, 0.996, 0.96);
    cr.set_line_width(1.9);
    cr.move_to(12.0, 8.5);
    cr.line_to(12.0, 15.5);
    let _ = cr.stroke();
    cr.move_to(8.5, 12.0);
    cr.line_to(15.5, 12.0);
    let _ = cr.stroke();
}

fn draw_menu_timer(cr: &cairo::Context) {
    cr.arc(12.0, 13.0, 7.6, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.898, 0.627, 0.294, 0.20);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.902, 0.922, 0.949, 0.92);
    cr.set_line_width(1.65);
    let _ = cr.stroke();

    cr.set_source_rgba(0.898, 0.627, 0.294, 0.95);
    cr.set_line_width(1.85);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.move_to(9.5, 3.2);
    cr.line_to(14.5, 3.2);
    let _ = cr.stroke();
    cr.move_to(12.0, 13.0);
    cr.line_to(12.0, 8.6);
    let _ = cr.stroke();
    cr.move_to(12.0, 13.0);
    cr.line_to(15.2, 14.8);
    let _ = cr.stroke();
}

fn draw_menu_history(cr: &cairo::Context) {
    draw_rounded_rect(cr, 2.5, 6.5, 4.6, 11.0, 1.3);
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.30);
    let _ = cr.fill();

    draw_rounded_rect(cr, 16.9, 6.5, 4.6, 11.0, 1.3);
    cr.set_source_rgba(0.655, 0.545, 0.980, 0.30);
    let _ = cr.fill();

    draw_rounded_rect(cr, 7.0, 4.2, 10.0, 15.6, 2.0);
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.24);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.902, 0.922, 0.949, 0.94);
    cr.set_line_width(1.55);
    let _ = cr.stroke();

    cr.arc(12.0, 12.0, 1.7, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.96);
    let _ = cr.fill();
}

fn draw_menu_window(cr: &cairo::Context) {
    draw_rounded_rect(cr, 3.2, 4.2, 17.6, 15.6, 2.2);
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.16);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.902, 0.922, 0.949, 0.92);
    cr.set_line_width(1.65);
    let _ = cr.stroke();

    cr.move_to(3.5, 8.6);
    cr.line_to(20.5, 8.6);
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.90);
    cr.set_line_width(1.5);
    let _ = cr.stroke();

    cr.arc(6.2, 6.4, 0.9, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.902, 0.922, 0.949, 0.92);
    let _ = cr.fill();

    cr.arc(9.0, 6.4, 0.9, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.92);
    let _ = cr.fill();
}

fn draw_menu_settings(cr: &cairo::Context) {
    let cx = 12.0;
    let cy = 12.0;

    for i in 0..8 {
        let ang = (i as f64) * std::f64::consts::FRAC_PI_4;
        cr.save().ok();
        cr.translate(cx, cy);
        cr.rotate(ang);
        draw_rounded_rect(cr, -1.5, -9.2, 3.0, 3.5, 0.8);
        cr.set_source_rgba(0.902, 0.922, 0.949, 0.92);
        let _ = cr.fill();
        cr.restore().ok();
    }

    cr.arc(cx, cy, 6.4, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.24);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.902, 0.922, 0.949, 0.92);
    cr.set_line_width(1.5);
    let _ = cr.stroke();

    cr.arc(cx, cy, 2.7, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.137, 0.153, 0.196, 0.95);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.431, 0.659, 0.996, 0.95);
    cr.set_line_width(1.55);
    let _ = cr.stroke();
}

fn draw_menu_quit(cr: &cairo::Context) {
    cr.arc(12.0, 12.0, 8.4, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.878, 0.424, 0.459, 0.24);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.878, 0.424, 0.459, 0.90);
    cr.set_line_width(1.65);
    let _ = cr.stroke();

    cr.set_source_rgba(0.902, 0.922, 0.949, 0.96);
    cr.set_line_width(1.85);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.move_to(9.0, 9.0);
    cr.line_to(15.0, 15.0);
    let _ = cr.stroke();
    cr.move_to(15.0, 9.0);
    cr.line_to(9.0, 15.0);
    let _ = cr.stroke();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_pixmaps_have_expected_sizes_and_colored_pixels() {
        let icons = tray_icon_pixmaps();
        assert_eq!(icons.len(), 4);
        for (icon, expected) in icons.iter().zip([22, 32, 48, 64]) {
            let w = expected as usize;
            assert_eq!(icon.width, expected);
            assert_eq!(icon.height, expected);
            assert_eq!(icon.data.len(), w * w * 4);
            // Outer top-left corner stays transparent around camera silhouette
            assert_eq!(icon.data[0], 0);

            let px_at = |x: usize, y: usize| -> &[u8] {
                let off = (y * w + x) * 4;
                &icon.data[off..off + 4]
            };

            // Top viewfinder prism pixel is opaque warm amber-orange
            let prism = px_at(w / 2, (expected as f64 * 0.20).round() as usize);
            assert_eq!(prism[0], 255);
            assert!(prism[1] > 200 && prism[3] < 110);

            // Camera body pixel left of lens is opaque warm amber-orange
            let body = px_at(
                (expected as f64 * 0.18).round() as usize,
                (expected as f64 * 0.565).round() as usize,
            );
            assert_eq!(body[0], 255);
            assert!(body[1] > 200 && body[3] < 110);

            // White outer lens ring pixel is crisp white
            let lens_ring = px_at(w / 2, (expected as f64 * 0.355).round() as usize);
            assert_eq!(lens_ring[0], 255);
            assert!(lens_ring[1] > 180 && lens_ring[2] > 180 && lens_ring[3] > 180);

            // Bright cream-white flash LED dot (#fff7e6)
            let shutter = px_at(
                (expected as f64 * 0.79).round() as usize,
                (expected as f64 * 0.375).round() as usize,
            );
            assert_eq!(shutter[0], 255);
            assert!(shutter[1] > 220 && shutter[2] > 205 && shutter[3] > 180);
        }
    }

    #[test]
    fn countdown_tray_icons_render_valid_argb_buffers() {
        for secs in [3_u64, 10_u64] {
            for expected in [22, 32, 48, 64] {
                let icon = render_countdown_tray_icon(expected, secs);
                assert_eq!(icon.width, expected);
                assert_eq!(icon.height, expected);
                assert_eq!(icon.data.len(), (expected * expected * 4) as usize);
                assert_eq!(icon.data[0], 0);
                let badge =
                    (expected as usize / 6) * expected as usize * 4 + (expected as usize / 2) * 4;
                assert_eq!(icon.data[badge], 255);
            }
        }
    }

    #[test]
    fn tray_menu_icons_are_valid_pngs() {
        let icons = tray_menu_icons();
        for png in [
            &icons.capture,
            &icons.timer,
            &icons.history,
            &icons.window,
            &icons.settings,
            &icons.quit,
        ] {
            assert!(png.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]));
            let decoded = image::load_from_memory_with_format(png, ImageFormat::Png).unwrap();
            assert_eq!(decoded.width(), 24);
            assert_eq!(decoded.height(), 24);
        }
    }
}
