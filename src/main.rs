//! VeloShot — Fast, fluid screenshot tool for Ubuntu Wayland (GNOME).

mod annotations;
mod autostart;
mod capture;
mod clipboard;
mod config;
mod history;
mod i18n;
mod ipc;
mod logging;
mod ocr;
mod shortcuts;
mod tray;
mod ui;

use std::cell::{Cell, RefCell};
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use adw::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;

use crate::config::APP_ID;
use crate::ipc::{CliAction, IpcCommand, IpcRequest, parse_cli_args};
use crate::shortcuts::PortalShortcutEvent;
use crate::tray::TrayCommand;
use crate::ui::{
    AppState, cancel_active_countdown, carousel, main_window, preferences,
    trigger_capture_flow_with_token, trigger_delayed_capture,
};

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn extract_activation_token_from_env() -> Option<String> {
    for var in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
        if let Some(tok) = non_empty_trimmed(env::var(var).ok()) {
            return Some(tok);
        }
    }
    None
}

fn extract_activation_token_from_cmdline(cmdline: &gio::ApplicationCommandLine) -> Option<String> {
    if let Some(data) = cmdline.platform_data() {
        let dict = glib::VariantDict::new(Some(&data));
        for key in ["activation-token", "desktop-startup-id"] {
            if let Ok(Some(val)) = dict.lookup::<String>(key)
                && let Some(tok) = non_empty_trimmed(Some(val))
            {
                return Some(tok);
            }
        }
    }
    for var in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
        if let Some(val) = cmdline.getenv(var)
            && let Some(tok) = non_empty_trimmed(Some(val.to_string()))
        {
            return Some(tok);
        }
    }
    None
}

fn dispatch_command(
    cmd: IpcCommand,
    state: AppState,
    app: &adw::Application,
    hold: &Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
    snap_sock: Option<&PathBuf>,
    activation_token: Option<String>,
) -> bool {
    state.reload_config();
    match cmd {
        IpcCommand::Capture => {
            trigger_capture_flow_with_token(state, None, activation_token);
            false
        }
        IpcCommand::CaptureDelayed {
            delay_secs,
            fullscreen,
        } => {
            trigger_delayed_capture(state, delay_secs, None, fullscreen);
            false
        }
        IpcCommand::CancelCountdown => {
            cancel_active_countdown(&state);
            false
        }
        IpcCommand::History => {
            carousel::open_carousel(state);
            false
        }
        IpcCommand::MainWindow => {
            if let Some(win) = app.active_window() {
                win.present();
            } else {
                main_window::open_main_window(state);
            }
            false
        }
        IpcCommand::Settings => {
            let win = app.active_window();
            preferences::open_preferences(state, win.as_ref());
            false
        }
        IpcCommand::Daemon => false,
        IpcCommand::Quit => {
            if let Some(sock) = snap_sock {
                ipc::cleanup_socket(sock);
            }
            hold.borrow_mut().take();
            app.quit();
            true
        }
    }
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_help() {
    let log_path = logging::log_file_path();
    println!(
        "{}",
        i18n::tr(
            "VeloShot v{VERSION}
Schnelles Ubuntu-Wayland-Screenshot-Tool mit Lupe, Verlaufs-Karussell und Editor.

NUTZUNG:
    veloshot [OPTIONEN] [BEFEHL]

BEFEHLE:
    (ohne Befehl)  Bereichsaufnahme (Fadenkreuz & Lupe) direkt starten + Tray aktivieren
    capture       Bereichsaufnahme (mit Lupe) sofort starten
    history       Verlaufs-Karussell öffnen
    window        Hauptfenster öffnen
    settings      Einstellungen öffnen
    daemon        Nur Hintergrunddienst + Taskleisten-Symbol starten
    quit          Laufenden Hintergrunddienst sauber beenden

OPTIONEN:
    --delay, -d <SEK>   Aufnahme um N Sekunden verzögern (0..=300)
    --fullscreen, -f    Nach Verzögerung direkt Vollbild aufnehmen
    --region            Nach Verzögerung Bereichsauswahl öffnen
    --log               Warnungen & GTK-Logs zusätzlich protokollieren (oder VELOSHOT_LOG=1)
    --help, -h          Diese Hilfe anzeigen
    --version, -V       Versionsnummer anzeigen",
            "VeloShot v{VERSION}
Fast Ubuntu Wayland screenshot tool with live loupe, carousel history, and annotation editor.

USAGE:
    veloshot [OPTIONS] [COMMAND]

COMMANDS:
    (no command)  Start region capture directly (loupe + mini-bar) and keep tray active
    capture       Start region capture immediately
    history       Open carousel history
    window        Open main hub window
    settings      Open preferences dialog
    daemon        Run background tray service quietly
    quit          Quit running background instance cleanly

OPTIONS:
    --delay, -d <SEC>   Delay capture by N seconds (0..=300)
    --fullscreen, -f    Capture fullscreen directly after delay
    --region            Open region overlay after delay
    --log               Also write GLib/GTK warnings to log file (or VELOSHOT_LOG=1)
    --help, -h          Show this help message
    --version, -V       Show version information",
        )
        .replace("{VERSION}", VERSION)
    );
    println!(
        "    {}: {}",
        i18n::tr("Logdatei", "Log file"),
        log_path.display()
    );
}

fn main() -> ExitCode {
    i18n::set_language(config::AppConfig::load().language);
    let cli_args: Vec<String> = env::args().skip(1).collect();
    let log_env = matches!(
        env::var("VELOSHOT_LOG").ok().as_deref(),
        Some("1" | "true" | "TRUE" | "yes")
    );
    let log_enabled_cli;
    let parsed_req = match parse_cli_args(&cli_args) {
        Ok(CliAction::Help) => {
            print_help();
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Version) => {
            println!("veloshot {VERSION}");
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Run(req)) => {
            log_enabled_cli = req.enable_log;
            req
        }
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    let log_enabled = log_env || log_enabled_cli;

    // Handle `quit` headlessly before initializing GTK/display.
    if parsed_req.command == IpcCommand::Quit {
        if shortcuts::is_running_in_snap() {
            let sock = ipc::snap_socket_path();
            let _ = ipc::try_send_request(
                &sock,
                IpcRequest {
                    command: IpcCommand::Quit,
                    enable_log: log_enabled,
                    activation_token: None,
                },
            );
            return ExitCode::SUCCESS;
        }
        // Forward `quit` headlessly over GIO D-Bus without initializing GTK4/Libadwaita/GL
        // or spawning the tray service when no background daemon is running.
        let app = gio::Application::new(Some(APP_ID), gio::ApplicationFlags::HANDLES_COMMAND_LINE);
        app.connect_command_line(|_, _| 0);
        let code = app.run();
        return ExitCode::from(code.value() as u8);
    }

    let in_snap = shortcuts::is_running_in_snap();
    let snap_sock = if in_snap {
        let sock = ipc::snap_socket_path();
        if ipc::try_send_request(
            &sock,
            IpcRequest {
                command: parsed_req.command,
                enable_log: log_enabled,
                activation_token: extract_activation_token_from_env(),
            },
        ) {
            return ExitCode::SUCCESS;
        }
        Some(sock)
    } else {
        None
    };

    // Prefer GL GSK renderer on Wayland unless overridden by the user: avoids GTK 4.22 Vulkan
    // swapchain rebuild warnings (VK_SUBOPTIMAL_KHR / VK_ERROR_OUT_OF_DATE_KHR) and stutter.
    if env::var_os("GSK_RENDERER").is_none() {
        // SAFETY: Executed at startup on the single main thread before any other threads or GTK init.
        unsafe {
            env::set_var("GSK_RENDERER", "gl");
        }
    }

    adw::init().expect("Libadwaita konnte nicht initialisiert werden");
    logging::init(log_enabled);

    let app_flags = if in_snap {
        // Under strict Snap confinement AppArmor blocks owning custom D-Bus service names;
        // single-instance CLI forwarding is handled via `snap_sock` instead.
        gio::ApplicationFlags::HANDLES_COMMAND_LINE | gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::HANDLES_COMMAND_LINE
    };
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(app_flags)
        .build();

    let shared_state: Rc<RefCell<Option<AppState>>> = Rc::new(RefCell::new(None));
    let daemon_hold: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));
    let initialized = Rc::new(Cell::new(false));

    let state_startup = Rc::clone(&shared_state);
    app.connect_startup(move |app| {
        *state_startup.borrow_mut() = Some(AppState::new(app.clone()));
    });

    let state_cmd = Rc::clone(&shared_state);
    let hold_cmd = Rc::clone(&daemon_hold);
    let init_cmd = Rc::clone(&initialized);
    let snap_sock_cmd = snap_sock.clone();
    app.connect_command_line(move |app, cmdline| {
        let args: Vec<String> = cmdline
            .arguments()
            .into_iter()
            .skip(1)
            .filter_map(|s| s.into_string().ok())
            .collect();
        let parsed = parse_cli_args(&args);
        if let Ok(CliAction::Run(req)) = &parsed
            && req.enable_log
        {
            logging::set_enabled(true);
        }

        let state = state_cmd
            .borrow()
            .clone()
            .unwrap_or_else(|| AppState::new(app.clone()));

        if !init_cmd.get() {
            ui::install_css();
            autostart::ensure_snap_autostart_default();
            init_cmd.set(true);

            // Keep single-instance app alive so tray menu & Wayland clipboard persist.
            let mut guard = hold_cmd.borrow_mut();
            if guard.is_none() {
                *guard = Some(app.hold());
            }
            drop(guard);

            // Listen to System Tray / Top-Bar indicator commands.
            let (tray_rx, tray_ctrl) = tray::spawn_tray();
            state.set_tray_controller(tray_ctrl);
            let state_tray = state.clone();
            let app_tray = app.clone();
            let hold_tray = Rc::clone(&hold_cmd);
            let snap_sock_tray = snap_sock_cmd.clone();
            glib::MainContext::default().spawn_local(async move {
                while let Ok(cmd) = tray_rx.recv().await {
                    let ipc_cmd = match cmd {
                        TrayCommand::Capture => IpcCommand::Capture,
                        TrayCommand::CaptureDelayed {
                            delay_secs,
                            fullscreen,
                        } => IpcCommand::CaptureDelayed {
                            delay_secs,
                            fullscreen,
                        },
                        TrayCommand::CancelCountdown => IpcCommand::CancelCountdown,
                        TrayCommand::History => IpcCommand::History,
                        TrayCommand::MainWindow => IpcCommand::MainWindow,
                        TrayCommand::Settings => IpcCommand::Settings,
                        TrayCommand::Quit => IpcCommand::Quit,
                    };
                    if dispatch_command(
                        ipc_cmd,
                        state_tray.clone(),
                        &app_tray,
                        &hold_tray,
                        snap_sock_tray.as_ref(),
                        None,
                    ) {
                        break;
                    }
                }
            });

            // Listen to Wayland XDG GlobalShortcuts portal activations (GNOME/KDE/Snap).
            let portal_sc_rx = shortcuts::spawn_portal_shortcuts();
            let state_portal_sc = state.clone();
            let app_portal_sc = app.clone();
            let hold_portal_sc = Rc::clone(&hold_cmd);
            let snap_sock_portal_sc = snap_sock_cmd.clone();
            glib::MainContext::default().spawn_local(async move {
                while let Ok(ev) = portal_sc_rx.recv().await {
                    let ipc_cmd = match ev {
                        PortalShortcutEvent::Capture => IpcCommand::Capture,
                        PortalShortcutEvent::History => IpcCommand::History,
                    };
                    if dispatch_command(
                        ipc_cmd,
                        state_portal_sc.clone(),
                        &app_portal_sc,
                        &hold_portal_sc,
                        snap_sock_portal_sc.as_ref(),
                        None,
                    ) {
                        break;
                    }
                }
            });

            // In Snap mode, also listen on the Snap-private Unix socket for CLI commands.
            if let Some(sock) = snap_sock_cmd.clone()
                && let Some(ipc_rx) = ipc::spawn_listener(sock.clone())
            {
                let state_ipc = state.clone();
                let app_ipc = app.clone();
                let hold_ipc = Rc::clone(&hold_cmd);
                glib::MainContext::default().spawn_local(async move {
                    while let Ok(req) = ipc_rx.recv().await {
                        if req.enable_log {
                            logging::set_enabled(true);
                        }
                        if dispatch_command(
                            req.command,
                            state_ipc.clone(),
                            &app_ipc,
                            &hold_ipc,
                            Some(&sock),
                            req.activation_token,
                        ) {
                            break;
                        }
                    }
                });
            }
        }

        let activation_token = extract_activation_token_from_cmdline(cmdline);
        match parsed {
            Ok(CliAction::Run(req)) => {
                dispatch_command(
                    req.command,
                    state,
                    app,
                    &hold_cmd,
                    snap_sock_cmd.as_ref(),
                    activation_token,
                );
            }
            Ok(CliAction::Help | CliAction::Version) => {}
            Err(err) => {
                eprintln!("{err}");
                state.reload_config();
            }
        }
        0
    });

    let code = app.run();
    if let Some(sock) = &snap_sock {
        ipc::cleanup_socket(sock);
    }
    ExitCode::from(code.value() as u8)
}

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_is_non_empty() {
        assert!(!VERSION.is_empty());
    }
}
