//! Multi-desktop keyboard shortcut registration and `Print`-key redirect helper.
//!
//! Automatically detects `GNOME`, `KDE Plasma`, `XFCE`, and `Sway` from session
//! environment variables (`XDG_CURRENT_DESKTOP`, `DESKTOP_SESSION`, `SWAYSOCK`)
//! and applies shortcuts using each desktop's native mechanism.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use ashpd::desktop::Session;
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut, ShortcutsChanged};
use futures_util::{Stream, StreamExt};

use crate::i18n::tr;

const GNOME_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const GNOME_KEY: &str = "custom-keybindings";
const GNOME_SHELL_KEYBINDINGS: &str = "org.gnome.shell.keybindings";
const GNOME_GLOBAL_SHORTCUTS_APPS_KEY: &str =
    "/org/gnome/settings-daemon/global-shortcuts/applications";
const GNOME_GLOBAL_SHORTCUTS_DCONF_DIR: &str =
    "/org/gnome/settings-daemon/global-shortcuts/io.github.konnospb.VeloShot/";
const GNOME_GLOBAL_SHORTCUTS_DCONF_KEY: &str =
    "/org/gnome/settings-daemon/global-shortcuts/io.github.konnospb.VeloShot/shortcuts";
const PATH_CAPTURE: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/veloshot-capture/";
const PATH_HISTORY: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/veloshot-history/";

/// Detected Linux desktop environment / compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopEnv {
    Gnome,
    Kde,
    Xfce,
    Sway,
    Other,
}

impl DesktopEnv {
    pub fn display_name(self) -> &'static str {
        match self {
            DesktopEnv::Gnome => "GNOME",
            DesktopEnv::Kde => "KDE Plasma",
            DesktopEnv::Xfce => "XFCE",
            DesktopEnv::Sway => "Sway",
            DesktopEnv::Other => "Linux Desktop",
        }
    }

    pub fn supports_print_redirect(self) -> bool {
        matches!(self, DesktopEnv::Gnome | DesktopEnv::Xfce | DesktopEnv::Kde)
    }
}

/// Detects the active desktop environment from the current session environment.
pub fn detect_desktop_env() -> DesktopEnv {
    let xdg = env::var("XDG_CURRENT_DESKTOP").ok();
    let sess = env::var("DESKTOP_SESSION").ok();
    let has_swaysock = env::var_os("SWAYSOCK").is_some_and(|v| !v.is_empty());
    detect_desktop_from_vars(xdg.as_deref(), sess.as_deref(), has_swaysock)
}

/// Pure environment-variable classifier for desktop environments (unit-testable).
pub fn detect_desktop_from_vars(
    xdg_current_desktop: Option<&str>,
    desktop_session: Option<&str>,
    has_swaysock: bool,
) -> DesktopEnv {
    if has_swaysock {
        return DesktopEnv::Sway;
    }

    let mut tokens = Vec::new();
    for val in [xdg_current_desktop, desktop_session].into_iter().flatten() {
        for part in val.split([':', ';', ',']) {
            let trimmed = part.trim().to_ascii_lowercase();
            if !trimmed.is_empty() {
                tokens.push(trimmed);
            }
        }
    }

    if tokens.iter().any(|t| t.contains("sway")) {
        DesktopEnv::Sway
    } else if tokens
        .iter()
        .any(|t| t.contains("kde") || t.contains("plasma"))
    {
        DesktopEnv::Kde
    } else if tokens
        .iter()
        .any(|t| t.contains("xfce") || t.contains("xubuntu"))
    {
        DesktopEnv::Xfce
    } else if tokens.iter().any(|t| {
        t.contains("gnome")
            || matches!(t.as_str(), "ubuntu" | "ubuntu-wayland" | "ubuntu-xorg")
            || t.contains("unity")
    }) {
        DesktopEnv::Gnome
    } else {
        DesktopEnv::Other
    }
}

fn is_veloshot_snap(
    snap: Option<&std::ffi::OsStr>,
    snap_name: Option<&str>,
    current_exe: Option<&std::path::Path>,
) -> bool {
    let Some(snap_dir) = snap.filter(|s| !s.is_empty()) else {
        return false;
    };
    if let Some(name) = snap_name.filter(|s| !s.is_empty())
        && name != "veloshot"
    {
        return false;
    }
    current_exe.is_some_and(|exe| exe.starts_with(snap_dir))
}

fn prefers_native_desktop_shortcuts_for(in_snap: bool, env: DesktopEnv) -> bool {
    !in_snap && matches!(env, DesktopEnv::Gnome | DesktopEnv::Xfce | DesktopEnv::Sway)
}

/// Returns `true` when VeloShot should manage shortcuts directly via desktop settings rather than the XDG portal.
pub fn prefers_native_desktop_shortcuts() -> bool {
    prefers_native_desktop_shortcuts_for(is_running_in_snap(), detect_desktop_env())
}

/// Returns `true` only when VeloShot itself is running inside its Snap package.
pub fn is_running_in_snap() -> bool {
    let snap = env::var_os("SNAP");
    let snap_name = env::var("SNAP_NAME").ok();
    let exe = env::current_exe().ok();
    is_veloshot_snap(snap.as_deref(), snap_name.as_deref(), exe.as_deref())
}

fn find_in_path(candidates: &[&'static str]) -> Option<&'static str> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        for &bin in candidates {
            if dir.join(bin).is_file() {
                return Some(bin);
            }
        }
    }
    None
}

fn current_exe_str() -> Result<String> {
    Ok(env::current_exe()
        .context("Konnte Programmpfad nicht ermitteln")?
        .to_string_lossy()
        .into_owned())
}

/// Splits a GTK accelerator string (e.g. `"<Super><Shift>h"`) into lowercase modifier tags and key name.
fn split_gtk_accel(accel: &str) -> (Vec<String>, String) {
    let mut rest = accel.trim();
    let mut mods = Vec::new();
    while let Some(after_lt) = rest.strip_prefix('<') {
        if let Some(end) = after_lt.find('>') {
            let tag = after_lt[..end].trim().to_ascii_lowercase();
            if !tag.is_empty() {
                mods.push(tag);
            }
            rest = &after_lt[end + 1..];
        } else {
            break;
        }
    }
    (mods, rest.trim().to_string())
}

/// Converts a GTK accelerator (e.g. `<Ctrl><Alt>p`) to XFCE format (`<Primary><Alt>p`).
pub fn gtk_accel_to_xfce(accel: &str) -> String {
    let (mods, key) = split_gtk_accel(accel);
    let mut out = String::new();
    for m in mods {
        match m.as_str() {
            "ctrl" | "control" | "primary" => out.push_str("<Primary>"),
            "super" => out.push_str("<Super>"),
            "shift" => out.push_str("<Shift>"),
            "alt" => out.push_str("<Alt>"),
            "meta" => out.push_str("<Meta>"),
            other => {
                out.push('<');
                out.push_str(other);
                out.push('>');
            }
        }
    }
    out.push_str(&key);
    out
}

/// Converts a GTK accelerator (e.g. `<Super><Shift>h`) to KDE format (`Meta+Shift+H`).
pub fn gtk_accel_to_kde(accel: &str) -> String {
    let (mods, key) = split_gtk_accel(accel);
    let mut parts: Vec<String> = mods
        .into_iter()
        .map(|m| match m.as_str() {
            "super" | "meta" => "Meta".to_string(),
            "ctrl" | "control" | "primary" => "Ctrl".to_string(),
            "shift" => "Shift".to_string(),
            "alt" => "Alt".to_string(),
            other => other.to_string(),
        })
        .collect();
    let kde_key = if key.chars().count() == 1 {
        key.to_ascii_uppercase()
    } else {
        key
    };
    if !kde_key.is_empty() {
        parts.push(kde_key);
    }
    parts.join("+")
}

/// Converts a GTK accelerator (e.g. `<Super><Shift>h`) to Sway `bindsym` format (`$mod+Shift+h`).
pub fn gtk_accel_to_sway(accel: &str) -> String {
    let (mods, key) = split_gtk_accel(accel);
    let mut parts: Vec<String> = mods
        .into_iter()
        .map(|m| match m.as_str() {
            "super" | "meta" => "$mod".to_string(),
            "ctrl" | "control" | "primary" => "Ctrl".to_string(),
            "shift" => "Shift".to_string(),
            "alt" => "Mod1".to_string(),
            other => other.to_string(),
        })
        .collect();
    if !key.is_empty() {
        parts.push(key);
    }
    parts.join("+")
}

/// Converts a GTK accelerator (e.g. `<Super><Shift>h`) to XDG GlobalShortcuts trigger format (`LOGO+SHIFT+h`).
pub fn gtk_accel_to_xdg(accel: &str) -> String {
    let (mods, key) = split_gtk_accel(accel);
    let mut parts: Vec<String> = mods
        .into_iter()
        .map(|m| match m.as_str() {
            "super" | "meta" => "LOGO".to_string(),
            "ctrl" | "control" | "primary" => "CTRL".to_string(),
            "shift" => "SHIFT".to_string(),
            "alt" => "ALT".to_string(),
            "caps" => "CAPS".to_string(),
            "num" => "NUM".to_string(),
            other => other.to_ascii_uppercase(),
        })
        .collect();
    if !key.is_empty() {
        parts.push(key);
    }
    parts.join("+")
}

/// Shortcut triggers emitted by `org.freedesktop.portal.GlobalShortcuts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalShortcutEvent {
    Capture,
    History,
}

type PortalBindReply = (Result<String>, Option<ashpd::WindowIdentifier>);

enum PortalShortcutRequest {
    Bind {
        capture_binding: String,
        history_binding: String,
        identifier: Option<ashpd::WindowIdentifier>,
        reply: async_channel::Sender<PortalBindReply>,
    },
}

static PORTAL_CMD_TX: OnceLock<async_channel::Sender<PortalShortcutRequest>> = OnceLock::new();
static PORTAL_AVAILABLE: AtomicBool = AtomicBool::new(false);
static PORTAL_TRIGGERS: OnceLock<Mutex<(Option<String>, Option<String>)>> = OnceLock::new();

fn portal_triggers_lock() -> &'static Mutex<(Option<String>, Option<String>)> {
    PORTAL_TRIGGERS.get_or_init(|| Mutex::new((None, None)))
}

fn update_cached_portal_triggers(shortcuts: &[Shortcut]) {
    let mut cap = None;
    let mut hist = None;
    for sc in shortcuts {
        let trigger = sc.trigger_description().trim();
        if trigger.is_empty() {
            continue;
        }
        match sc.id() {
            "capture" => cap = Some(trigger.to_string()),
            "history" => hist = Some(trigger.to_string()),
            _ => {}
        }
    }
    if let Ok(mut guard) = portal_triggers_lock().lock() {
        *guard = (cap, hist);
    }
}

fn format_portal_triggers(cap: Option<&str>, hist: Option<&str>) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(t) = cap.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("{}: {t}", tr("Aufnahme", "Capture")));
    }
    if let Some(t) = hist.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("{}: {t}", tr("Karussell", "Carousel")));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Returns `true` when the desktop's XDG `GlobalShortcuts` portal is active.
pub fn is_portal_shortcuts_available() -> bool {
    PORTAL_AVAILABLE.load(Ordering::Relaxed)
}

/// Returns a localized summary of shortcuts currently registered in the portal, if any.
pub fn portal_shortcut_summary() -> Option<String> {
    let guard = portal_triggers_lock().lock().ok()?;
    format_portal_triggers(guard.0.as_deref(), guard.1.as_deref())
}

fn build_xdg_shortcuts_for_ids(
    capture_binding: &str,
    history_binding: &str,
    ids: &[&str],
) -> Vec<NewShortcut> {
    let mut shortcuts = Vec::new();
    if ids.contains(&"capture") {
        let cap_xdg = gtk_accel_to_xdg(capture_binding);
        let mut cap = NewShortcut::new(
            "capture",
            tr("VeloShot: Bereich aufnehmen", "VeloShot: Capture Region"),
        );
        if !cap_xdg.is_empty() {
            cap = cap.preferred_trigger(cap_xdg.as_str());
        }
        shortcuts.push(cap);
    }
    if ids.contains(&"history") {
        let hist_xdg = gtk_accel_to_xdg(history_binding);
        let mut hist = NewShortcut::new(
            "history",
            tr(
                "VeloShot: Verlaufs-Karussell öffnen",
                "VeloShot: Open Carousel History",
            ),
        );
        if !hist_xdg.is_empty() {
            hist = hist.preferred_trigger(hist_xdg.as_str());
        }
        shortcuts.push(hist);
    }
    shortcuts
}

fn build_xdg_shortcuts(capture_binding: &str, history_binding: &str) -> Vec<NewShortcut> {
    build_xdg_shortcuts_for_ids(capture_binding, history_binding, &["capture", "history"])
}

fn parse_gnome_portal_shortcut_ids(raw: &str) -> Vec<&'static str> {
    let mut ids = Vec::new();
    if raw.contains("'capture'") {
        ids.push("capture");
    }
    if raw.contains("'history'") {
        ids.push("history");
    }
    ids
}

fn gnome_saved_portal_shortcut_ids() -> Option<Vec<&'static str>> {
    if is_running_in_snap() || detect_desktop_env() != DesktopEnv::Gnome {
        return None;
    }
    let output = Command::new("dconf")
        .args(["read", GNOME_GLOBAL_SHORTCUTS_DCONF_KEY])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    Some(parse_gnome_portal_shortcut_ids(raw.trim()))
}

fn persist_portal_shortcuts_configured() {
    let mut cfg = crate::config::AppConfig::load();
    if !cfg.portal_shortcuts_configured {
        cfg.portal_shortcuts_configured = true;
        let _ = cfg.save();
    }
}

fn session_path_eq<S: serde::Serialize>(session: &S, handle: &str) -> bool {
    matches!(
        serde_json::to_value(session),
        Ok(serde_json::Value::String(path)) if path == handle
    )
}

fn session_matches_handle(
    session: Option<&Session<'_, GlobalShortcuts<'_>>>,
    handle: &str,
) -> bool {
    session.is_some_and(|s| session_path_eq(s, handle))
}

type ShortcutsChangedStream<'a> =
    std::pin::Pin<Box<dyn Stream<Item = ShortcutsChanged> + Send + 'a>>;
type SessionClosedStream<'a> = std::pin::Pin<Box<dyn Stream<Item = ()> + Send + 'a>>;

enum PortalLoopAction {
    Exit,
    SettleRebind,
    ReconnectAfterClose,
    InteractiveBind {
        capture_binding: String,
        history_binding: String,
        identifier: Option<ashpd::WindowIdentifier>,
        reply: async_channel::Sender<PortalBindReply>,
    },
}

async fn execute_interactive_bind<'a>(
    portal: &GlobalShortcuts<'a>,
    capture_binding: &str,
    history_binding: &str,
    identifier: Option<ashpd::WindowIdentifier>,
    startup_rebind: &mut Vec<NewShortcut>,
) -> (Option<Session<'a, GlobalShortcuts<'a>>>, PortalBindReply) {
    let new_session = match portal.create_session().await {
        Ok(s) => s,
        Err(err) => return (None, (Err(err.into()), identifier)),
    };
    let new_shortcuts = build_xdg_shortcuts(capture_binding, history_binding);
    let res = match portal
        .bind_shortcuts(&new_session, &new_shortcuts, identifier.as_ref())
        .await
    {
        Ok(req) => match req.response() {
            Ok(bound) => {
                update_cached_portal_triggers(bound.shortcuts());
                if !bound.shortcuts().is_empty() {
                    persist_portal_shortcuts_configured();
                    *startup_rebind = build_xdg_shortcuts(capture_binding, history_binding);
                }
                if !is_running_in_snap() && detect_desktop_env() == DesktopEnv::Gnome {
                    let _ = remove_gnome_custom_bindings_only();
                }
                Ok(format_bound_shortcuts_summary(&bound))
            }
            Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => Ok(tr(
                "Portal-Einrichtung abgebrochen",
                "Portal shortcut setup cancelled",
            )
            .to_string()),
            Err(err) => Err(err.into()),
        },
        Err(err) => Err(err.into()),
    };
    (Some(new_session), (res, identifier))
}

async fn next_shortcuts_changed(
    stream: &mut Option<ShortcutsChangedStream<'_>>,
) -> ShortcutsChanged {
    if let Some(s) = stream.as_mut()
        && let Some(changed) = s.next().await
    {
        return changed;
    }
    *stream = None;
    std::future::pending().await
}

async fn next_session_closed(stream: &mut Option<SessionClosedStream<'_>>) {
    if let Some(s) = stream.as_mut()
        && s.next().await.is_some()
    {
        return;
    }
    *stream = None;
    std::future::pending::<()>().await;
}

async fn sleep_until_optional(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending::<()>().await,
    }
}

fn migrate_host_gnome_portal_to_native_if_needed() {
    if is_running_in_snap() || detect_desktop_env() != DesktopEnv::Gnome {
        return;
    }
    ensure_gnome_shortcut_commands_current();
    let mut cfg = crate::config::AppConfig::load();
    let had_portal = cfg.portal_shortcuts_configured
        || gnome_saved_portal_shortcut_ids().is_some_and(|ids| !ids.is_empty());
    if is_gnome_default_print_disabled() && !is_gnome_print_redirect_active() && had_portal {
        let _ = apply_gnome_shortcuts(&cfg.capture_shortcut, &cfg.history_shortcut);
    } else if had_portal {
        clear_gnome_portal_shortcuts_entry();
    }
    if had_portal && cfg.portal_shortcuts_configured {
        cfg.portal_shortcuts_configured = false;
        let _ = cfg.save();
    }
}

fn format_bound_shortcuts_summary(
    bound: &ashpd::desktop::global_shortcuts::BindShortcuts,
) -> String {
    let triggers: Vec<String> = bound
        .shortcuts()
        .iter()
        .filter(|s| !s.trigger_description().trim().is_empty())
        .map(|s| format!("{} ({})", s.description(), s.trigger_description()))
        .collect();
    if triggers.is_empty() {
        tr(
            "Portal-Tastenkürzel aktualisiert",
            "Portal shortcuts updated",
        )
        .to_string()
    } else {
        format!(
            "{}: {}",
            tr("Portal-Tastenkürzel gespeichert", "Portal shortcuts saved"),
            triggers.join(", ")
        )
    }
}

async fn rebind_portal_session<'a>(
    portal: &GlobalShortcuts<'a>,
    startup_rebind: &[NewShortcut],
) -> Option<Session<'a, GlobalShortcuts<'a>>> {
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        let Ok(new_sess) = portal.create_session().await else {
            continue;
        };
        if !startup_rebind.is_empty() {
            if let Ok(req) = portal.bind_shortcuts(&new_sess, startup_rebind, None).await
                && let Ok(bound) = req.response()
            {
                update_cached_portal_triggers(bound.shortcuts());
                return Some(new_sess);
            }
            let _ = new_sess.close().await;
            continue;
        }
        return Some(new_sess);
    }
    None
}

/// Starts the background XDG `GlobalShortcuts` listener (or host GNOME migration) and app registration.
pub fn spawn_portal_shortcuts() -> async_channel::Receiver<PortalShortcutEvent> {
    let (event_tx, event_rx) = async_channel::unbounded();
    if prefers_native_desktop_shortcuts() {
        crate::capture::tokio_runtime().spawn(async move {
            migrate_host_gnome_portal_to_native_if_needed();
        });
        return event_rx;
    }

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let _ = PORTAL_CMD_TX.set(cmd_tx);

    crate::capture::tokio_runtime().spawn(async move {
        // Cover GNOME 50 cold-boot stalls where xdg-desktop-portal-gnome / UDisks2 can take 25–30s.
        const STARTUP_RETRY_DELAYS_MS: [u64; 10] = [
            1000, 2000, 3000, 5000, 5000, 8000, 8000, 10000, 10000, 10000,
        ];

        let cfg = crate::config::AppConfig::load();
        let mut startup_rebind = match gnome_saved_portal_shortcut_ids() {
            Some(ids) => {
                build_xdg_shortcuts_for_ids(&cfg.capture_shortcut, &cfg.history_shortcut, &ids)
            }
            None if cfg.portal_shortcuts_configured => {
                build_xdg_shortcuts(&cfg.capture_shortcut, &cfg.history_shortcut)
            }
            None => Vec::new(),
        };

        let mut portal = None;
        let mut session = None;
        let mut activated_stream = None;
        let mut shortcuts_changed_stream: Option<ShortcutsChangedStream<'_>> = None;
        let mut did_startup_bind = false;

        for attempt in 0..=STARTUP_RETRY_DELAYS_MS.len() {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(STARTUP_RETRY_DELAYS_MS[attempt - 1]))
                    .await;
            }

            if !is_running_in_snap()
                && let Ok(app_id) = crate::config::APP_ID.parse()
            {
                let _ = ashpd::register_host_app(app_id).await;
            }

            let Ok(p) = GlobalShortcuts::new().await else {
                continue;
            };
            let Ok(act) = p.receive_activated().await else {
                continue;
            };
            let changed_opt: Option<ShortcutsChangedStream<'_>> = p
                .receive_shortcuts_changed()
                .await
                .ok()
                .map(|s| Box::pin(s) as ShortcutsChangedStream<'_>);

            let Ok(sess) = p.create_session().await else {
                continue;
            };

            PORTAL_AVAILABLE.store(true, Ordering::Relaxed);

            // In GNOME 50, ListShortcuts only reports shortcuts bound in the current session
            // and GrabAccelerators can return action_id=0 silently if called before gnome-shell settles.
            let mut ready = false;
            if !startup_rebind.is_empty() {
                if let Ok(bind_req) = p.bind_shortcuts(&sess, &startup_rebind, None).await {
                    match bind_req.response() {
                        Ok(bound) => {
                            update_cached_portal_triggers(bound.shortcuts());
                            if !bound.shortcuts().is_empty() {
                                persist_portal_shortcuts_configured();
                                did_startup_bind = true;
                            }
                            ready = true;
                        }
                        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => {
                            ready = true;
                        }
                        Err(_) => {}
                    }
                }
            } else {
                if let Ok(req) = p.list_shortcuts(&sess).await
                    && let Ok(list) = req.response()
                {
                    update_cached_portal_triggers(list.shortcuts());
                }
                ready = true;
            }

            if ready || attempt == STARTUP_RETRY_DELAYS_MS.len() {
                portal = Some(p);
                session = Some(sess);
                activated_stream = Some(act);
                shortcuts_changed_stream = changed_opt;
                break;
            }

            let _ = sess.close().await;
        }

        let (Some(portal), Some(activated_stream)) = (portal, activated_stream) else {
            while let Ok(PortalShortcutRequest::Bind {
                identifier, reply, ..
            }) = cmd_rx.recv().await
            {
                let _ = reply
                    .send((
                        Err(anyhow!(tr(
                            "Wayland-Portal für globale Tastenkürzel auf diesem Desktop nicht verfügbar",
                            "Wayland GlobalShortcuts portal is not available on this desktop",
                        ))),
                        identifier,
                    ))
                    .await;
            }
            return;
        };

        let mut activated = std::pin::pin!(activated_stream);
        let mut pending_settle_delays: std::collections::VecDeque<Duration> = if did_startup_bind {
            [Duration::from_secs(12), Duration::from_secs(25)]
                .into_iter()
                .collect()
        } else {
            std::collections::VecDeque::new()
        };
        let mut settle_rebind_deadline = pending_settle_delays
            .pop_front()
            .map(|d| tokio::time::Instant::now() + d);

        loop {
            let Some(active_sess) = session.take() else {
                match cmd_rx.recv().await {
                    Ok(PortalShortcutRequest::Bind {
                        capture_binding,
                        history_binding,
                        identifier,
                        reply,
                    }) => {
                        pending_settle_delays.clear();
                        settle_rebind_deadline = None;
                        let (new_sess, out) = execute_interactive_bind(
                            &portal,
                            &capture_binding,
                            &history_binding,
                            identifier,
                            &mut startup_rebind,
                        )
                        .await;
                        session = new_sess;
                        let _ = reply.send(out).await;
                    }
                    Err(_) => break,
                }
                continue;
            };

            let mut closed_stream: Option<SessionClosedStream<'_>> = active_sess
                .receive_closed()
                .await
                .ok()
                .map(|s| Box::pin(s) as SessionClosedStream<'_>);

            let action = loop {
                tokio::select! {
                    Some(ev) = activated.next() => {
                        if session_matches_handle(Some(&active_sess), ev.session_handle().as_str()) {
                            match ev.shortcut_id() {
                                "capture" => {
                                    let _ = event_tx.try_send(PortalShortcutEvent::Capture);
                                }
                                "history" => {
                                    let _ = event_tx.try_send(PortalShortcutEvent::History);
                                }
                                _ => {}
                            }
                        }
                    }
                    changed = next_shortcuts_changed(&mut shortcuts_changed_stream) => {
                        if session_matches_handle(Some(&active_sess), changed.session_handle().as_str()) {
                            update_cached_portal_triggers(changed.shortcuts());
                        }
                    }
                    _ = next_session_closed(&mut closed_stream) => {
                        break PortalLoopAction::ReconnectAfterClose;
                    }
                    _ = sleep_until_optional(settle_rebind_deadline) => {
                        break PortalLoopAction::SettleRebind;
                    }
                    msg = cmd_rx.recv() => {
                        let Ok(PortalShortcutRequest::Bind {
                            capture_binding,
                            history_binding,
                            identifier,
                            reply,
                        }) = msg else {
                            break PortalLoopAction::Exit;
                        };
                        break PortalLoopAction::InteractiveBind {
                            capture_binding,
                            history_binding,
                            identifier,
                            reply,
                        };
                    }
                }
            };

            drop(closed_stream);
            let _ = active_sess.close().await;

            match action {
                PortalLoopAction::Exit => break,
                PortalLoopAction::SettleRebind => {
                    settle_rebind_deadline = pending_settle_delays
                        .pop_front()
                        .map(|d| tokio::time::Instant::now() + d);
                    session = rebind_portal_session(&portal, &startup_rebind).await;
                }
                PortalLoopAction::ReconnectAfterClose => {
                    pending_settle_delays.clear();
                    settle_rebind_deadline = None;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    session = rebind_portal_session(&portal, &startup_rebind).await;
                }
                PortalLoopAction::InteractiveBind {
                    capture_binding,
                    history_binding,
                    identifier,
                    reply,
                } => {
                    pending_settle_delays.clear();
                    settle_rebind_deadline = None;
                    let (new_sess, out) = execute_interactive_bind(
                        &portal,
                        &capture_binding,
                        &history_binding,
                        identifier,
                        &mut startup_rebind,
                    )
                    .await;
                    session = new_sess;
                    let _ = reply.send(out).await;
                }
            }
        }
    });

    event_rx
}

/// Opens the desktop's interactive XDG `GlobalShortcuts` configuration dialog.
pub fn request_portal_shortcut_bind(
    capture_binding: &str,
    history_binding: &str,
    identifier: Option<ashpd::WindowIdentifier>,
) -> async_channel::Receiver<PortalBindReply> {
    let (reply_tx, reply_rx) = async_channel::bounded(1);
    if let Some(tx) = PORTAL_CMD_TX.get() {
        let _ = tx.try_send(PortalShortcutRequest::Bind {
            capture_binding: capture_binding.to_string(),
            history_binding: history_binding.to_string(),
            identifier,
            reply: reply_tx,
        });
    } else {
        let _ = reply_tx.try_send((
            Err(anyhow!(tr(
                "Wayland-Portal für globale Tastenkürzel auf diesem Desktop nicht verfügbar",
                "Wayland GlobalShortcuts portal is not available on this desktop",
            ))),
            identifier,
        ));
    }
    reply_rx
}

/// Formats a drop-in Sway config snippet for VeloShot bindings.
pub fn format_sway_snippet(exe: &str, capture_binding: &str, history_binding: &str) -> String {
    let sway_cap = gtk_accel_to_sway(capture_binding);
    let sway_hist = gtk_accel_to_sway(history_binding);
    format!(
        "# Managed by VeloShot\nbindsym {sway_cap} exec {exe} capture\nbindsym {sway_hist} exec {exe} history\n"
    )
}

/// Registers custom keyboard shortcuts using the active desktop environment's backend.
pub fn apply_desktop_shortcuts(capture_binding: &str, history_binding: &str) -> Result<String> {
    let env = detect_desktop_env();
    if is_running_in_snap() {
        return Ok(snap_shortcut_notice(env));
    }

    match env {
        DesktopEnv::Gnome => apply_gnome_shortcuts(capture_binding, history_binding),
        DesktopEnv::Xfce => apply_xfce_shortcuts(capture_binding, history_binding),
        DesktopEnv::Kde => apply_kde_shortcuts(capture_binding, history_binding),
        DesktopEnv::Sway => apply_sway_shortcuts(capture_binding, history_binding),
        DesktopEnv::Other => Ok(format!(
            "{}: {} (veloshot capture / veloshot history)",
            env.display_name(),
            tr(
                "Tastenkombinationen bitte in den System-Einstellungen hinterlegen",
                "Please assign shortcuts in your system keyboard settings",
            )
        )),
    }
}

/// Returns `true` when the desktop's built-in `Print` key is currently redirected to VeloShot.
pub fn is_print_redirect_active() -> bool {
    if is_running_in_snap() {
        return false;
    }
    match detect_desktop_env() {
        DesktopEnv::Gnome => is_gnome_print_redirect_active(),
        DesktopEnv::Xfce => is_xfce_print_redirect_active(),
        DesktopEnv::Kde => is_kde_print_redirect_active(),
        DesktopEnv::Sway | DesktopEnv::Other => false,
    }
}

/// Unbinds the desktop's built-in `Print` screenshot shortcut and assigns it to VeloShot.
pub fn redirect_print_shortcut(capture_binding: &str, history_binding: &str) -> Result<String> {
    let env = detect_desktop_env();
    if is_running_in_snap() {
        return Ok(snap_redirect_notice(env));
    }

    match env {
        DesktopEnv::Gnome => redirect_gnome_print_shortcut(capture_binding, history_binding),
        DesktopEnv::Xfce => redirect_xfce_print_shortcut(capture_binding, history_binding),
        DesktopEnv::Kde => redirect_kde_print_shortcut(capture_binding, history_binding),
        DesktopEnv::Sway | DesktopEnv::Other => {
            apply_desktop_shortcuts(capture_binding, history_binding)
        }
    }
}

/// Restores the desktop's built-in `Print` screenshot shortcut and removes VeloShot's override.
pub fn restore_default_print_shortcut() -> Result<String> {
    let env = detect_desktop_env();
    if is_running_in_snap() {
        return Ok(tr(
            "Im Snap-Modus bitte in den System-Einstellungen → Tastatur zurücksetzen.",
            "In Snap mode, please reset in your system Keyboard Settings.",
        )
        .to_string());
    }

    match env {
        DesktopEnv::Gnome => restore_gnome_default_print_shortcut(),
        DesktopEnv::Xfce => restore_xfce_default_print_shortcut(),
        DesktopEnv::Kde => restore_kde_default_print_shortcut(),
        DesktopEnv::Sway | DesktopEnv::Other => Ok(tr(
            "Standard-Screenshot-Kürzel (Druck-Taste) wiederhergestellt",
            "Default screenshot shortcut (Print) restored",
        )
        .to_string()),
    }
}

fn snap_shortcut_notice(env: DesktopEnv) -> String {
    if env == DesktopEnv::Gnome {
        tr(
            "Im Snap-Paket bitte die Tastenkombination in den GNOME-Einstellungen → Tastatur → Tastenkombinationen manuell anlegen (Befehl: „veloshot capture“ bzw. „veloshot history“).",
            "Inside a Snap package, please add the shortcut in GNOME Settings → Keyboard → Keyboard Shortcuts (command: \"veloshot capture\" or \"veloshot history\").",
        )
        .to_string()
    } else {
        format!(
            "{}: veloshot capture / veloshot history",
            env.display_name()
        )
    }
}

fn snap_redirect_notice(env: DesktopEnv) -> String {
    if env == DesktopEnv::Gnome {
        tr(
            "Im Snap-Modus bitte in den GNOME-Einstellungen → Tastatur den Standard-Screenshot deaktivieren und „veloshot capture“ auf Druck legen.",
            "In Snap mode, please unbind the default GNOME screenshot shortcut in Settings → Keyboard and bind \"veloshot capture\" to Print.",
        )
        .to_string()
    } else {
        format!("{}: Print → veloshot capture", env.display_name())
    }
}

fn saved_summary(label: &str, capture_binding: &str, history_binding: &str) -> String {
    format!(
        "{label}: {} ({capture_binding}), {} ({history_binding})",
        tr("Aufnahme", "Capture"),
        tr("Karussell", "Carousel")
    )
}

// ---------------------------------------------------------------------------
// GNOME (`gsettings`)
// ---------------------------------------------------------------------------

/// Removes VeloShot's `GlobalShortcuts` portal entry from GNOME `dconf` so it never collides with native `gsd-media-keys`.
fn remove_portal_app_id(apps: &[String], app_id: &str) -> Vec<String> {
    apps.iter()
        .filter(|id| id.as_str() != app_id)
        .cloned()
        .collect()
}

fn clear_gnome_portal_shortcuts_entry() {
    if is_running_in_snap() || detect_desktop_env() != DesktopEnv::Gnome {
        return;
    }
    if let Ok(out) = Command::new("dconf")
        .args(["read", GNOME_GLOBAL_SHORTCUTS_APPS_KEY])
        .output()
        && out.status.success()
    {
        let existing = parse_gsettings_str_array(&String::from_utf8_lossy(&out.stdout));
        let remaining = remove_portal_app_id(&existing, crate::config::APP_ID);
        if remaining.len() != existing.len() {
            let formatted = format_gsettings_str_array(&remaining);
            let _ = Command::new("dconf")
                .args(["write", GNOME_GLOBAL_SHORTCUTS_APPS_KEY, &formatted])
                .output();
        }
    }
    let _ = Command::new("dconf")
        .args(["reset", "-f", GNOME_GLOBAL_SHORTCUTS_DCONF_DIR])
        .output();
}

fn command_needs_exe_update(existing_cmd: &str, expected_exe: &str, subcommand: &str) -> bool {
    let cleaned = existing_cmd
        .trim()
        .trim_matches('\'')
        .trim_matches('"')
        .trim();
    if cleaned.is_empty() {
        return true;
    }
    cleaned != format!("{expected_exe} {subcommand}")
}

fn should_auto_update_gnome_shortcut_command(
    existing_cmd: &str,
    expected_exe: &str,
    subcommand: &str,
) -> bool {
    // Never let a local Cargo dev/test binary hijack installed GNOME keybindings.
    if expected_exe.contains("/target/debug/") || expected_exe.contains("/target/release/") {
        return false;
    }
    let cleaned = existing_cmd
        .trim()
        .trim_matches('\'')
        .trim_matches('"')
        .trim();
    // Never overwrite a Snap keybinding command from an outside host run.
    if cleaned.starts_with("/snap/bin/veloshot") || cleaned.starts_with("/snap/veloshot/") {
        return false;
    }
    command_needs_exe_update(existing_cmd, expected_exe, subcommand)
}

fn read_gsettings_string(schema: &str, key: &str) -> Option<String> {
    let out = Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .trim_matches('\'')
            .trim_matches('"')
            .to_string(),
    )
}

/// Ensures registered GNOME custom keybinding commands point at the active VeloShot binary,
/// preserving the user's configured bindings and labels.
fn ensure_gnome_shortcut_commands_current() {
    if is_running_in_snap() || detect_desktop_env() != DesktopEnv::Gnome {
        return;
    }
    if !is_gnome_print_redirect_active() {
        return;
    }
    let Ok(exe) = current_exe_str() else {
        return;
    };
    let Ok(paths) = read_gsettings_array(GNOME_SCHEMA, GNOME_KEY) else {
        return;
    };
    for (path, subcmd) in [(PATH_CAPTURE, "capture"), (PATH_HISTORY, "history")] {
        if !paths.iter().any(|p| p == path) {
            continue;
        }
        let rel_schema = format!("{GNOME_SCHEMA}.custom-keybinding:{path}");
        let existing = read_gsettings_string(&rel_schema, "command").unwrap_or_default();
        if should_auto_update_gnome_shortcut_command(&existing, &exe, subcmd) {
            let expected = format!("{exe} {subcmd}");
            let _ = run_gsettings(&["set", &rel_schema, "command", &expected]);
        }
    }
}

/// Registers or updates GNOME custom keybindings for capture and carousel history.
pub fn apply_gnome_shortcuts(capture_binding: &str, history_binding: &str) -> Result<String> {
    if is_running_in_snap() {
        return Ok(snap_shortcut_notice(DesktopEnv::Gnome));
    }

    clear_gnome_portal_shortcuts_entry();

    let exe = current_exe_str()?;
    let mut paths = read_gsettings_array(GNOME_SCHEMA, GNOME_KEY)?;
    for required in [PATH_CAPTURE, PATH_HISTORY] {
        if !paths.iter().any(|p| p == required) {
            paths.push(required.to_string());
        }
    }

    let formatted_array = format_gsettings_str_array(&paths);
    run_gsettings(&["set", GNOME_SCHEMA, GNOME_KEY, &formatted_array])?;

    set_custom_binding(
        PATH_CAPTURE,
        "VeloShot: Aufnahme",
        &format!("{exe} capture"),
        capture_binding,
    )?;
    set_custom_binding(
        PATH_HISTORY,
        "VeloShot: Karussell",
        &format!("{exe} history"),
        history_binding,
    )?;

    Ok(saved_summary(
        tr("GNOME-Tastenkürzel gespeichert", "GNOME shortcuts saved"),
        capture_binding,
        history_binding,
    ))
}

/// Unbinds GNOME's built-in Print screenshot UI and binds the shortcut to VeloShot.
pub fn redirect_gnome_print_shortcut(
    capture_binding: &str,
    history_binding: &str,
) -> Result<String> {
    if is_running_in_snap() {
        return Ok(snap_redirect_notice(DesktopEnv::Gnome));
    }

    run_gsettings(&[
        "set",
        GNOME_SHELL_KEYBINDINGS,
        "show-screenshot-ui",
        "@as []",
    ])?;
    apply_gnome_shortcuts(capture_binding, history_binding)?;

    Ok(format!(
        "{} ({capture_binding})",
        tr(
            "GNOME-Standard-Screenshot deaktiviert & Taste auf VeloShot umgeleitet",
            "GNOME default screenshot disabled & Print key redirected to VeloShot"
        )
    ))
}

/// Returns `true` when GNOME's built-in Print screenshot UI is unbound and our capture shortcut is registered.
pub fn is_gnome_print_redirect_active() -> bool {
    if is_running_in_snap() {
        return false;
    }
    let Ok(shell_bindings) = read_gsettings_array(GNOME_SHELL_KEYBINDINGS, "show-screenshot-ui")
    else {
        return false;
    };
    if !shell_bindings.is_empty() {
        return false;
    }
    let Ok(custom_paths) = read_gsettings_array(GNOME_SCHEMA, GNOME_KEY) else {
        return false;
    };
    custom_paths.iter().any(|p| p == PATH_CAPTURE)
}

/// Removes VeloShot's custom-keybinding paths while preserving unrelated entries.
pub fn remove_app_keybinding_paths(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|p| p.as_str() != PATH_CAPTURE && p.as_str() != PATH_HISTORY)
        .cloned()
        .collect()
}

/// Removes VeloShot's legacy GNOME custom keybindings without touching `show-screenshot-ui`.
pub fn remove_gnome_custom_bindings_only() -> Result<()> {
    if is_running_in_snap() {
        return Ok(());
    }
    let existing = read_gsettings_array(GNOME_SCHEMA, GNOME_KEY)?;
    let remaining = remove_app_keybinding_paths(&existing);
    if remaining.len() != existing.len() {
        let formatted_array = format_gsettings_str_array(&remaining);
        run_gsettings(&["set", GNOME_SCHEMA, GNOME_KEY, &formatted_array])?;
    }
    for path in [PATH_CAPTURE, PATH_HISTORY] {
        let rel_schema = format!("{GNOME_SCHEMA}.custom-keybinding:{path}");
        for key in ["name", "command", "binding"] {
            let _ = run_gsettings(&["reset", &rel_schema, key]);
        }
    }
    Ok(())
}

/// Returns `true` when GNOME's built-in `Print` screenshot UI is currently disabled.
pub fn is_gnome_default_print_disabled() -> bool {
    if is_running_in_snap() {
        return false;
    }
    read_gsettings_array(GNOME_SHELL_KEYBINDINGS, "show-screenshot-ui").is_ok_and(|v| v.is_empty())
}

/// Enables or disables GNOME's built-in `Print` screenshot UI while keeping custom keybindings clean.
pub fn set_gnome_default_print_disabled(disabled: bool) -> Result<String> {
    if is_running_in_snap() {
        return Ok(snap_redirect_notice(DesktopEnv::Gnome));
    }
    if disabled {
        run_gsettings(&[
            "set",
            GNOME_SHELL_KEYBINDINGS,
            "show-screenshot-ui",
            "@as []",
        ])?;
        let _ = remove_gnome_custom_bindings_only();
        Ok(tr(
            "System-Screenshot auf Druck deaktiviert",
            "System screenshot on Print disabled",
        )
        .to_string())
    } else {
        run_gsettings(&["reset", GNOME_SHELL_KEYBINDINGS, "show-screenshot-ui"])?;
        Ok(tr(
            "GNOME-Standard-Screenshot (Druck-Taste) wiederhergestellt",
            "GNOME default screenshot shortcut (Print) restored",
        )
        .to_string())
    }
}

/// Restores GNOME's built-in `Print` screenshot shortcut (`show-screenshot-ui`) and removes our custom keybindings.
pub fn restore_gnome_default_print_shortcut() -> Result<String> {
    if is_running_in_snap() {
        return Ok(snap_redirect_notice(DesktopEnv::Gnome));
    }

    remove_gnome_custom_bindings_only()?;
    run_gsettings(&["reset", GNOME_SHELL_KEYBINDINGS, "show-screenshot-ui"])?;
    Ok(tr(
        "GNOME-Standard-Screenshot (Druck-Taste) wiederhergestellt",
        "GNOME default screenshot shortcut (Print) restored",
    )
    .to_string())
}

// ---------------------------------------------------------------------------
// XFCE (`xfconf-query`)
// ---------------------------------------------------------------------------

fn run_xfconf(args: &[&str]) -> Result<String> {
    let bin = find_in_path(&["xfconf-query"])
        .ok_or_else(|| anyhow!("xfconf-query wurde nicht gefunden"))?;
    let out = Command::new(bin)
        .args(args)
        .output()
        .with_context(|| format!("Konnte xfconf-query {:?} nicht ausführen", args))?;
    if !out.status.success() {
        return Err(anyhow!(
            "xfconf-query fehlgeschlagen: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn apply_xfce_shortcuts(capture_binding: &str, history_binding: &str) -> Result<String> {
    let exe = current_exe_str()?;
    let cap_prop = format!("/commands/custom/{}", gtk_accel_to_xfce(capture_binding));
    let hist_prop = format!("/commands/custom/{}", gtk_accel_to_xfce(history_binding));

    run_xfconf(&[
        "-c",
        "xfce4-keyboard-shortcuts",
        "-p",
        &cap_prop,
        "-n",
        "-t",
        "string",
        "-s",
        &format!("{exe} capture"),
    ])?;
    run_xfconf(&[
        "-c",
        "xfce4-keyboard-shortcuts",
        "-p",
        &hist_prop,
        "-n",
        "-t",
        "string",
        "-s",
        &format!("{exe} history"),
    ])?;

    Ok(saved_summary(
        tr(
            "Desktop-Tastenkürzel gespeichert",
            "Desktop shortcuts saved",
        ),
        capture_binding,
        history_binding,
    ))
}

fn is_xfce_print_redirect_active() -> bool {
    run_xfconf(&[
        "-c",
        "xfce4-keyboard-shortcuts",
        "-p",
        "/commands/custom/Print",
    ])
    .is_ok_and(|val| val.contains("veloshot"))
}

fn redirect_xfce_print_shortcut(capture_binding: &str, history_binding: &str) -> Result<String> {
    let exe = current_exe_str()?;
    run_xfconf(&[
        "-c",
        "xfce4-keyboard-shortcuts",
        "-p",
        "/commands/custom/Print",
        "-n",
        "-t",
        "string",
        "-s",
        &format!("{exe} capture"),
    ])?;
    apply_xfce_shortcuts(capture_binding, history_binding)?;
    Ok(format!("XFCE: Print → {exe} capture"))
}

fn restore_xfce_default_print_shortcut() -> Result<String> {
    let _ = run_xfconf(&[
        "-c",
        "xfce4-keyboard-shortcuts",
        "-p",
        "/commands/custom/Print",
        "-r",
    ]);
    Ok(tr(
        "Standard-Screenshot-Kürzel (Druck-Taste) wiederhergestellt",
        "Default screenshot shortcut (Print) restored",
    )
    .to_string())
}

// ---------------------------------------------------------------------------
// KDE Plasma (`kwriteconfig6`/`kwriteconfig5` + helper .desktop launchers)
// ---------------------------------------------------------------------------

fn write_kde_helper_desktop(file_name: &str, name: &str, exec_cmd: &str) -> Result<()> {
    let apps_dir = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from(".local/share"))
        .join("applications");
    fs::create_dir_all(&apps_dir)?;
    let content = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec_cmd}\nIcon=io.github.konnospb.VeloShot\nNoDisplay=true\n"
    );
    fs::write(apps_dir.join(file_name), content)?;
    Ok(())
}

fn run_kde_write(group: &str, key: &str, value: &str) -> Result<()> {
    let bin = find_in_path(&["kwriteconfig6", "kwriteconfig5"])
        .ok_or_else(|| anyhow!("kwriteconfig6/kwriteconfig5 wurde nicht gefunden"))?;
    let out = Command::new(bin)
        .args([
            "--file",
            "kglobalshortcutsrc",
            "--group",
            "services",
            "--group",
            group,
            "--key",
            key,
            value,
        ])
        .output()
        .with_context(|| format!("Konnte {bin} nicht ausführen"))?;
    if !out.status.success() {
        return Err(anyhow!(
            "{bin} fehlgeschlagen: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

fn read_kde_key(group: &str, key: &str) -> Option<String> {
    let bin = find_in_path(&["kreadconfig6", "kreadconfig5"])?;
    let out = Command::new(bin)
        .args([
            "--file",
            "kglobalshortcutsrc",
            "--group",
            "services",
            "--group",
            group,
            "--key",
            key,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn reload_kde_global_accel() {
    if let Some(dbus) = find_in_path(&["dbus-send"]) {
        let _ = Command::new(dbus)
            .args([
                "--session",
                "--type=method_call",
                "--dest=org.kde.kglobalaccel",
                "/kglobalaccel",
                "org.kde.KGlobalAccel.reloadConfig",
            ])
            .output();
    }
}

fn apply_kde_shortcuts(capture_binding: &str, history_binding: &str) -> Result<String> {
    let exe = current_exe_str()?;
    write_kde_helper_desktop(
        "veloshot-capture.desktop",
        "VeloShot Capture",
        &format!("{exe} capture"),
    )?;
    write_kde_helper_desktop(
        "veloshot-history.desktop",
        "VeloShot History",
        &format!("{exe} history"),
    )?;

    let kde_cap = gtk_accel_to_kde(capture_binding);
    let kde_hist = gtk_accel_to_kde(history_binding);

    run_kde_write(
        "veloshot-capture.desktop",
        "_launch",
        &format!("{kde_cap},none,VeloShot: Capture"),
    )?;
    run_kde_write(
        "veloshot-history.desktop",
        "_launch",
        &format!("{kde_hist},none,VeloShot: Carousel"),
    )?;
    reload_kde_global_accel();

    Ok(saved_summary(
        tr(
            "Desktop-Tastenkürzel gespeichert",
            "Desktop shortcuts saved",
        ),
        &kde_cap,
        &kde_hist,
    ))
}

fn is_kde_print_redirect_active() -> bool {
    read_kde_key("veloshot-capture.desktop", "_launch")
        .is_some_and(|val| val.split(',').next().is_some_and(|k| k == "Print"))
}

fn redirect_kde_print_shortcut(capture_binding: &str, history_binding: &str) -> Result<String> {
    let _ = run_kde_write(
        "org.kde.spectacle.desktop",
        "_launch",
        "none,Print,Spectacle",
    );
    apply_kde_shortcuts(capture_binding, history_binding)?;
    Ok(format!("KDE Plasma: Print → VeloShot ({capture_binding})"))
}

fn restore_kde_default_print_shortcut() -> Result<String> {
    let _ = run_kde_write(
        "veloshot-capture.desktop",
        "_launch",
        "none,none,VeloShot: Capture",
    );
    let _ = run_kde_write(
        "org.kde.spectacle.desktop",
        "_launch",
        "Print,Print,Spectacle",
    );
    reload_kde_global_accel();
    Ok(tr(
        "Standard-Screenshot-Kürzel (Druck-Taste) wiederhergestellt",
        "Default screenshot shortcut (Print) restored",
    )
    .to_string())
}

// ---------------------------------------------------------------------------
// Sway (`~/.config/sway/config.d/90-veloshot.conf` + `swaymsg reload`)
// ---------------------------------------------------------------------------

fn apply_sway_shortcuts(capture_binding: &str, history_binding: &str) -> Result<String> {
    let exe = current_exe_str()?;
    let dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("sway")
        .join("config.d");
    fs::create_dir_all(&dir)?;
    let conf_path = dir.join("90-veloshot.conf");
    let snippet = format_sway_snippet(&exe, capture_binding, history_binding);
    fs::write(&conf_path, snippet)?;

    if let Some(swaymsg) = find_in_path(&["swaymsg"]) {
        let _ = Command::new(swaymsg).arg("reload").output();
    }

    Ok(format!(
        "{} ({})",
        tr(
            "Desktop-Tastenkürzel gespeichert",
            "Desktop shortcuts saved"
        ),
        conf_path.display()
    ))
}

fn read_gsettings_array(schema: &str, key: &str) -> Result<Vec<String>> {
    let out = Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .with_context(|| format!("Konnte gsettings get {schema} {key} nicht ausführen"))?;
    if !out.status.success() {
        return Err(anyhow!(
            "gsettings get {schema} {key} fehlgeschlagen: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(parse_gsettings_str_array(&String::from_utf8_lossy(
        &out.stdout,
    )))
}

fn set_custom_binding(path: &str, name: &str, command: &str, binding: &str) -> Result<()> {
    let rel_schema = format!("{GNOME_SCHEMA}.custom-keybinding:{path}");
    run_gsettings(&["set", &rel_schema, "name", name])?;
    run_gsettings(&["set", &rel_schema, "command", command])?;
    run_gsettings(&["set", &rel_schema, "binding", binding])?;
    Ok(())
}

fn run_gsettings(args: &[&str]) -> Result<()> {
    let out = Command::new("gsettings")
        .args(args)
        .output()
        .with_context(|| format!("Konnte gsettings {:?} nicht ausführen", args))?;
    if !out.status.success() {
        return Err(anyhow!(
            "gsettings {:?} fehlgeschlagen: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

pub fn parse_gsettings_str_array(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed == "@as []" || trimmed == "[]" {
        return Vec::new();
    }
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    inner
        .split(',')
        .map(|part| part.trim().trim_matches('\'').trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn format_gsettings_str_array(items: &[String]) -> String {
    if items.is_empty() {
        return "@as []".to_string();
    }
    let quoted: Vec<String> = items
        .iter()
        .map(|s| format!("'{}'", s.replace('\'', "\\'")))
        .collect();
    format!("[{}]", quoted.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gsettings_array_parse_and_format() {
        assert!(parse_gsettings_str_array("@as []").is_empty());
        assert!(parse_gsettings_str_array("[]").is_empty());

        let parsed = parse_gsettings_str_array("['/org/foo/', '/org/bar/']");
        assert_eq!(parsed, vec!["/org/foo/", "/org/bar/"]);
        assert_eq!(
            format_gsettings_str_array(&parsed),
            "['/org/foo/', '/org/bar/']"
        );
    }

    #[test]
    fn remove_app_keybinding_paths_preserves_other_entries() {
        let input = vec![
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/".to_string(),
            PATH_CAPTURE.to_string(),
            PATH_HISTORY.to_string(),
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/".to_string(),
        ];
        assert_eq!(
            remove_app_keybinding_paths(&input),
            vec![
                "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/",
                "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/",
            ]
        );
        assert!(
            remove_app_keybinding_paths(&[PATH_CAPTURE.to_string(), PATH_HISTORY.to_string()])
                .is_empty()
        );
    }

    #[test]
    fn detect_desktop_variants() {
        assert_eq!(
            detect_desktop_from_vars(Some("ubuntu:GNOME"), Some("ubuntu"), false),
            DesktopEnv::Gnome
        );
        assert_eq!(
            detect_desktop_from_vars(Some("KDE"), Some("plasma"), false),
            DesktopEnv::Kde
        );
        assert_eq!(
            detect_desktop_from_vars(Some("XFCE"), Some("xubuntu"), false),
            DesktopEnv::Xfce
        );
        assert_eq!(
            detect_desktop_from_vars(Some("GNOME"), None, true),
            DesktopEnv::Sway
        );
        assert_eq!(
            detect_desktop_from_vars(Some("sway"), None, false),
            DesktopEnv::Sway
        );
        assert_eq!(
            detect_desktop_from_vars(Some("LXQt"), Some("Lubuntu"), false),
            DesktopEnv::Other
        );
        assert_eq!(
            detect_desktop_from_vars(None, None, false),
            DesktopEnv::Other
        );
    }

    #[test]
    fn accelerator_conversions_for_xfce_kde_and_sway() {
        assert_eq!(gtk_accel_to_xfce("Print"), "Print");
        assert_eq!(gtk_accel_to_xfce("<Ctrl><Alt>p"), "<Primary><Alt>p");
        assert_eq!(gtk_accel_to_xfce("<Super><Shift>h"), "<Super><Shift>h");

        assert_eq!(gtk_accel_to_kde("Print"), "Print");
        assert_eq!(gtk_accel_to_kde("<Super><Shift>h"), "Meta+Shift+H");
        assert_eq!(gtk_accel_to_kde("<Ctrl><Alt>p"), "Ctrl+Alt+P");

        assert_eq!(gtk_accel_to_sway("Print"), "Print");
        assert_eq!(gtk_accel_to_sway("<Super><Shift>h"), "$mod+Shift+h");
        assert_eq!(gtk_accel_to_sway("<Ctrl><Alt>p"), "Ctrl+Mod1+p");

        assert_eq!(gtk_accel_to_xdg("Print"), "Print");
        assert_eq!(gtk_accel_to_xdg("<Super><Shift>h"), "LOGO+SHIFT+h");
        assert_eq!(gtk_accel_to_xdg("<Ctrl><Alt>p"), "CTRL+ALT+p");
        assert_eq!(
            gtk_accel_to_xdg("<Control><Shift>Print"),
            "CTRL+SHIFT+Print"
        );

        let snippet = format_sway_snippet("/usr/bin/veloshot", "Print", "<Super><Shift>h");
        assert!(snippet.contains("bindsym Print exec /usr/bin/veloshot capture"));
        assert!(snippet.contains("bindsym $mod+Shift+h exec /usr/bin/veloshot history"));
    }

    #[test]
    fn snap_detection_ignores_inherited_parent_snap_env() {
        use std::ffi::OsStr;
        use std::path::Path;

        assert!(!is_veloshot_snap(
            None,
            None,
            Some(Path::new("/usr/local/bin/veloshot"))
        ));
        assert!(is_veloshot_snap(
            Some(OsStr::new("/snap/veloshot/2")),
            Some("veloshot"),
            Some(Path::new("/snap/veloshot/2/bin/veloshot"))
        ));
        assert!(!is_veloshot_snap(
            Some(OsStr::new("/snap/antigravity-ide-snap/19")),
            Some("antigravity-ide-snap"),
            Some(Path::new("/home/u/.local/bin/veloshot"))
        ));
        assert!(!is_veloshot_snap(
            Some(OsStr::new("/snap/veloshot/2")),
            Some("veloshot"),
            Some(Path::new("/home/u/.local/bin/veloshot"))
        ));
    }

    #[test]
    fn format_portal_triggers_summary() {
        crate::i18n::set_language(crate::config::Language::En);
        assert_eq!(format_portal_triggers(None, None), None);
        assert_eq!(format_portal_triggers(Some("  "), Some("")), None);
        assert_eq!(
            format_portal_triggers(Some("Print"), None).as_deref(),
            Some("Capture: Print")
        );
        assert_eq!(
            format_portal_triggers(Some("Print"), Some("Shift+Super+H")).as_deref(),
            Some("Capture: Print · Carousel: Shift+Super+H")
        );
    }

    #[test]
    fn gnome_portal_shortcut_id_parsing_and_filtered_build() {
        assert!(parse_gnome_portal_shortcut_ids("").is_empty());
        assert_eq!(
            parse_gnome_portal_shortcut_ids(
                "[('capture', {'shortcuts': <['Print']>, 'description': <'VeloShot'>})]"
            ),
            vec!["capture"]
        );
        assert_eq!(
            parse_gnome_portal_shortcut_ids(
                "[('capture', {'shortcuts': <['Print']>}), ('history', {'shortcuts': <['<Shift><Super>h']>})]"
            ),
            vec!["capture", "history"]
        );

        let filtered = build_xdg_shortcuts_for_ids("Print", "<Super><Shift>h", &["capture"]);
        assert_eq!(filtered.len(), 1);
        let debug_repr = format!("{filtered:?}");
        assert!(debug_repr.contains("\"capture\""));
        assert!(!debug_repr.contains("\"history\""));
    }

    #[test]
    fn serialized_session_path_matching_avoids_debug_formatting() {
        let obj = "/org/freedesktop/portal/desktop/session/1_42/ashpd_test";
        assert!(session_path_eq(&obj, obj));
        assert!(!session_path_eq(
            &obj,
            "/org/freedesktop/portal/desktop/session/1_42/other"
        ));
        assert!(!session_path_eq(&42_u32, "42"));
    }

    #[test]
    fn remove_portal_app_id_and_native_preference_checks() {
        let apps = vec![
            "com.example.Other".to_string(),
            crate::config::APP_ID.to_string(),
            "org.example.Two".to_string(),
        ];
        assert_eq!(
            remove_portal_app_id(&apps, crate::config::APP_ID),
            vec!["com.example.Other", "org.example.Two"]
        );
        assert!(
            remove_portal_app_id(&[crate::config::APP_ID.to_string()], crate::config::APP_ID)
                .is_empty()
        );

        assert!(prefers_native_desktop_shortcuts_for(
            false,
            DesktopEnv::Gnome
        ));
        assert!(prefers_native_desktop_shortcuts_for(
            false,
            DesktopEnv::Xfce
        ));
        assert!(prefers_native_desktop_shortcuts_for(
            false,
            DesktopEnv::Sway
        ));
        assert!(!prefers_native_desktop_shortcuts_for(
            false,
            DesktopEnv::Kde
        ));
        assert!(!prefers_native_desktop_shortcuts_for(
            false,
            DesktopEnv::Other
        ));
        assert!(!prefers_native_desktop_shortcuts_for(
            true,
            DesktopEnv::Gnome
        ));

        assert!(command_needs_exe_update("", "/usr/bin/veloshot", "capture"));
        assert!(command_needs_exe_update(
            "'/tmp/old/veloshot capture'",
            "/usr/bin/veloshot",
            "capture"
        ));
        assert!(!command_needs_exe_update(
            "'/usr/bin/veloshot capture'",
            "/usr/bin/veloshot",
            "capture"
        ));
        assert!(!command_needs_exe_update(
            "/usr/bin/veloshot history",
            "/usr/bin/veloshot",
            "history"
        ));

        // Dev Cargo builds and Snap commands must never be hijacked automatically
        assert!(!should_auto_update_gnome_shortcut_command(
            "/snap/bin/veloshot capture",
            "/usr/local/bin/veloshot",
            "capture"
        ));
        assert!(!should_auto_update_gnome_shortcut_command(
            "/usr/local/bin/veloshot capture",
            "/tmp/repo/target/release/veloshot",
            "capture"
        ));
        assert!(!should_auto_update_gnome_shortcut_command(
            "/usr/local/bin/veloshot capture",
            "/tmp/repo/target/debug/veloshot",
            "capture"
        ));
        assert!(should_auto_update_gnome_shortcut_command(
            "/tmp/old/veloshot capture",
            "/usr/local/bin/veloshot",
            "capture"
        ));
    }
}
