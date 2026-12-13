//! Lightweight Unix-domain-socket single-instance IPC for strict-confinement Snap runs.
//!
//! Under strict Snap confinement, AppArmor blocks owning custom session D-Bus names
//! (`io.github.konnospb.VeloShot`) unless a manual Snap Store D-Bus slot declaration is
//! granted. Running `adw::Application` with `NON_UNIQUE` and forwarding CLI commands over
//! a socket inside `$XDG_RUNTIME_DIR/snap.<instance>/` (explicitly allowed by snapd's
//! AppArmor profile) preserves full single-instance daemon behavior immediately.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// CLI command forwarded over the Snap single-instance Unix socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcRequest {
    pub command: IpcCommand,
    pub enable_log: bool,
    pub activation_token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcCommand {
    Capture,
    CaptureDelayed {
        delay_secs: u64,
        fullscreen: Option<bool>,
    },
    CancelCountdown,
    History,
    MainWindow,
    Settings,
    Daemon,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    Help,
    Version,
    Run(IpcRequest),
}

const MAX_CLI_DELAY_SECS: u64 = 300;

fn parse_delay_value(raw: &str) -> Result<u64, String> {
    let secs = raw.parse::<u64>().map_err(|_| {
        format!("Ungültige Verzögerung „{raw}“ (erwartet: 0..={MAX_CLI_DELAY_SECS} Sekunden).")
    })?;
    if secs > MAX_CLI_DELAY_SECS {
        return Err(format!(
            "Verzögerung {secs} s überschreitet das Maximum von {MAX_CLI_DELAY_SECS} s."
        ));
    }
    Ok(secs)
}

/// Parses CLI arguments (`argv[1..]`) into a headless action or IPC command request.
pub fn parse_cli_args(args: &[String]) -> Result<CliAction, String> {
    let mut enable_log = false;
    let mut subcommand: Option<&str> = None;
    let mut delay_secs: Option<u64> = None;
    let mut fullscreen: Option<bool> = None;
    let mut i = 0;

    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--help" | "-h" => return Ok(CliAction::Help),
            "--version" | "-V" => return Ok(CliAction::Version),
            "--log" => enable_log = true,
            "--fullscreen" | "-f" => fullscreen = Some(true),
            "--region" => fullscreen = Some(false),
            "--delay" | "-d" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err(format!("Option „{arg}“ erfordert eine Zahl in Sekunden."));
                };
                delay_secs = Some(parse_delay_value(val)?);
            }
            _ if arg.starts_with("--delay=") => {
                let val = &arg["--delay=".len()..];
                delay_secs = Some(parse_delay_value(val)?);
            }
            _ if arg.starts_with("-d=") => {
                let val = &arg["-d=".len()..];
                delay_secs = Some(parse_delay_value(val)?);
            }
            _ if arg.starts_with('-') => {
                return Err(format!(
                    "Unbekannte Option „{arg}“. Starte mit --help für Hilfe."
                ));
            }
            _ => {
                if subcommand.is_some() {
                    return Err(format!(
                        "Unerwartetes Argument „{arg}“. Starte mit --help für Hilfe."
                    ));
                }
                subcommand = Some(arg);
            }
        }
        i += 1;
    }

    let is_capture = matches!(subcommand, None | Some("capture"));
    if (delay_secs.is_some() || fullscreen.is_some()) && !is_capture {
        return Err(
            "Die Optionen --delay/-d, --fullscreen/-f und --region werden nur für „capture“ unterstützt."
                .to_string(),
        );
    }

    let command = match subcommand {
        None | Some("capture") => match (delay_secs, fullscreen) {
            (None, None) | (Some(0), None) => IpcCommand::Capture,
            _ => IpcCommand::CaptureDelayed {
                delay_secs: delay_secs.unwrap_or(0),
                fullscreen,
            },
        },
        Some("history") => IpcCommand::History,
        Some("window") => IpcCommand::MainWindow,
        Some("settings") => IpcCommand::Settings,
        Some("daemon") => IpcCommand::Daemon,
        Some("quit") => IpcCommand::Quit,
        Some(cmd) => {
            return Err(format!(
                "Unbekannter Befehl „{cmd}“. Starte mit --help für Hilfe."
            ));
        }
    };

    Ok(CliAction::Run(IpcRequest {
        command,
        enable_log,
        activation_token: None,
    }))
}

fn sanitize_activation_token(raw: Option<String>) -> Option<String> {
    let trimmed = raw?.trim().to_string();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    Some(trimmed)
}

impl IpcCommand {
    fn format_wire(self, enable_log: bool, activation_token: Option<&str>) -> String {
        let mut out = match self {
            Self::Capture => "capture".to_string(),
            Self::CaptureDelayed {
                delay_secs,
                fullscreen,
            } => {
                let mut s = format!("capture-delayed {delay_secs}");
                match fullscreen {
                    Some(true) => s.push_str(" fullscreen"),
                    Some(false) => s.push_str(" region"),
                    None => {}
                }
                s
            }
            Self::CancelCountdown => "cancel-countdown".to_string(),
            Self::History => "history".to_string(),
            Self::MainWindow => "window".to_string(),
            Self::Settings => "settings".to_string(),
            Self::Daemon => "daemon".to_string(),
            Self::Quit => "quit".to_string(),
        };
        if enable_log {
            out.push_str(" --log");
        }
        if let Some(tok) = sanitize_activation_token(activation_token.map(str::to_string)) {
            out.push_str(" --token=");
            out.push_str(&tok);
        }
        out.push('\n');
        out
    }
}

/// Resolves the Snap-private runtime socket path allowed by snapd AppArmor rules.
pub fn snap_socket_path() -> PathBuf {
    resolve_socket_path(
        env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        env::var("SNAP_INSTANCE_NAME").ok().as_deref(),
        env::var("SNAP_USER_COMMON").ok().as_deref(),
    )
}

fn resolve_socket_path(
    xdg_runtime_dir: Option<&str>,
    snap_instance_name: Option<&str>,
    snap_user_common: Option<&str>,
) -> PathBuf {
    if let Some(runtime_dir) = xdg_runtime_dir.filter(|s| !s.trim().is_empty()) {
        let rt = PathBuf::from(runtime_dir);
        if let Some(instance) = snap_instance_name.filter(|s| !s.trim().is_empty()) {
            let snap_segment = format!("snap.{instance}");
            if rt.file_name().and_then(|n| n.to_str()) == Some(snap_segment.as_str()) {
                return rt.join("veloshot.sock");
            }
            return rt.join(snap_segment).join("veloshot.sock");
        }
        return rt.join("veloshot.sock");
    }
    if let Some(common) = snap_user_common.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(common).join("veloshot.sock");
    }
    std::env::temp_dir().join("veloshot-snap.sock")
}

/// Attempts to forward `req` to an already running primary Snap daemon.
///
/// Returns `true` if a running daemon accepted the request, or `false` if no active
/// listener could be reached.
pub fn try_send_request(socket_path: &Path, req: IpcRequest) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket_path) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let line = req
        .command
        .format_wire(req.enable_log, req.activation_token.as_deref());
    if stream.write_all(line.as_bytes()).is_err() || stream.flush().is_err() {
        return false;
    }

    let mut ack = String::new();
    let mut reader = BufReader::new(stream);
    let _ = reader.read_line(&mut ack);
    true
}

/// Starts listening on `socket_path` in a background thread and forwards incoming
/// CLI requests over the returned channel.
pub fn spawn_listener(socket_path: PathBuf) -> Option<async_channel::Receiver<IpcRequest>> {
    if let Some(parent) = socket_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // Remove stale socket left behind after an unclean exit.
    if socket_path.exists() {
        let _ = fs::remove_file(&socket_path);
    }

    let listener = match UnixListener::bind(&socket_path) {
        Ok(l) => l,
        Err(err) => {
            eprintln!(
                "Snap-IPC-Socket konnte nicht gebunden werden ({}): {err}",
                socket_path.display()
            );
            return None;
        }
    };

    let (tx, rx) = async_channel::unbounded();
    thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else {
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_ok()
                && let Some(req) = parse_wire_line(&line)
            {
                let is_quit = req.command == IpcCommand::Quit;
                let _ = tx.send_blocking(req);
                let _ = stream.write_all(b"ok\n");
                let _ = stream.flush();
                if is_quit {
                    break;
                }
            }
        }
        let _ = fs::remove_file(&socket_path);
    });

    Some(rx)
}

/// Removes the IPC socket file on clean daemon shutdown.
pub fn cleanup_socket(socket_path: &Path) {
    let _ = fs::remove_file(socket_path);
}

fn parse_wire_line(line: &str) -> Option<IpcRequest> {
    let mut parts = line.split_whitespace();
    let head = parts.next()?;
    let rest: Vec<&str> = parts.collect();
    let enable_log = rest.contains(&"--log");
    let activation_token = rest
        .iter()
        .find_map(|p| p.strip_prefix("--token="))
        .and_then(|v| sanitize_activation_token(Some(v.to_string())));
    let command = match head {
        "capture" => IpcCommand::Capture,
        "capture-delayed" => {
            let secs = rest
                .iter()
                .find(|arg| !arg.starts_with("--"))?
                .parse::<u64>()
                .ok()?;
            let fullscreen = if rest.contains(&"fullscreen") {
                Some(true)
            } else if rest.contains(&"region") {
                Some(false)
            } else {
                None
            };
            IpcCommand::CaptureDelayed {
                delay_secs: secs.min(MAX_CLI_DELAY_SECS),
                fullscreen,
            }
        }
        "cancel-countdown" => IpcCommand::CancelCountdown,
        "history" => IpcCommand::History,
        "window" => IpcCommand::MainWindow,
        "settings" => IpcCommand::Settings,
        "daemon" => IpcCommand::Daemon,
        "quit" => IpcCommand::Quit,
        _ => return None,
    };
    Some(IpcRequest {
        command,
        enable_log,
        activation_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_snap_runtime_socket_paths() {
        assert_eq!(
            resolve_socket_path(Some("/run/user/1000/snap.veloshot"), Some("veloshot"), None),
            PathBuf::from("/run/user/1000/snap.veloshot/veloshot.sock")
        );
        assert_eq!(
            resolve_socket_path(Some("/run/user/1000"), Some("veloshot"), None),
            PathBuf::from("/run/user/1000/snap.veloshot/veloshot.sock")
        );
        assert_eq!(
            resolve_socket_path(None, Some("veloshot"), Some("/home/u/snap/veloshot/common")),
            PathBuf::from("/home/u/snap/veloshot/common/veloshot.sock")
        );
    }

    #[test]
    fn listener_and_client_roundtrip_and_stale_recovery() {
        let dir = std::env::temp_dir().join(format!("veloshot-ipc-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("veloshot.sock");

        // Stale regular file is replaced cleanly by spawn_listener
        fs::write(&sock, b"stale").unwrap();
        assert!(!try_send_request(
            &sock,
            IpcRequest {
                command: IpcCommand::Capture,
                enable_log: false,
                activation_token: None,
            }
        ));

        let rx = spawn_listener(sock.clone()).expect("bind socket");

        assert!(try_send_request(
            &sock,
            IpcRequest {
                command: IpcCommand::History,
                enable_log: true,
                activation_token: None,
            }
        ));
        let received = rx.recv_blocking().expect("receive history");
        assert_eq!(received.command, IpcCommand::History);
        assert!(received.enable_log);
        assert_eq!(received.activation_token, None);

        assert!(try_send_request(
            &sock,
            IpcRequest {
                command: IpcCommand::CaptureDelayed {
                    delay_secs: 5,
                    fullscreen: Some(true),
                },
                enable_log: false,
                activation_token: None,
            }
        ));
        let delayed = rx.recv_blocking().expect("receive delayed capture");
        assert_eq!(
            delayed.command,
            IpcCommand::CaptureDelayed {
                delay_secs: 5,
                fullscreen: Some(true),
            }
        );
        assert!(!delayed.enable_log);
        assert_eq!(delayed.activation_token, None);

        // Activation token forwarding: valid token preserved; invalid tokens stripped to None
        assert!(try_send_request(
            &sock,
            IpcRequest {
                command: IpcCommand::Capture,
                enable_log: false,
                activation_token: Some("  xdg-act-123_ABC  ".to_string()),
            }
        ));
        let with_tok = rx.recv_blocking().expect("receive capture with token");
        assert_eq!(with_tok.command, IpcCommand::Capture);
        assert_eq!(
            with_tok.activation_token.as_deref(),
            Some("xdg-act-123_ABC")
        );

        for invalid in ["bad token", "line1\nline2", "   ", "\t"] {
            assert!(try_send_request(
                &sock,
                IpcRequest {
                    command: IpcCommand::Capture,
                    enable_log: false,
                    activation_token: Some(invalid.to_string()),
                }
            ));
            let stripped = rx.recv_blocking().expect("receive capture stripped token");
            assert_eq!(stripped.activation_token, None);
        }

        assert!(try_send_request(
            &sock,
            IpcRequest {
                command: IpcCommand::Quit,
                enable_log: false,
                activation_token: None,
            }
        ));
        let quit_req = rx.recv_blocking().expect("receive quit");
        assert_eq!(quit_req.command, IpcCommand::Quit);

        cleanup_socket(&sock);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_parser_supports_delay_and_mode_flags() {
        let to_vec = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        assert_eq!(
            parse_cli_args(&to_vec(&[])),
            Ok(CliAction::Run(IpcRequest {
                command: IpcCommand::Capture,
                enable_log: false,
                activation_token: None,
            }))
        );
        assert_eq!(
            parse_cli_args(&to_vec(&["capture", "--delay", "5"])),
            Ok(CliAction::Run(IpcRequest {
                command: IpcCommand::CaptureDelayed {
                    delay_secs: 5,
                    fullscreen: None,
                },
                enable_log: false,
                activation_token: None,
            }))
        );
        assert_eq!(
            parse_cli_args(&to_vec(&["-d", "10", "--fullscreen", "--log"])),
            Ok(CliAction::Run(IpcRequest {
                command: IpcCommand::CaptureDelayed {
                    delay_secs: 10,
                    fullscreen: Some(true),
                },
                enable_log: true,
                activation_token: None,
            }))
        );
        assert_eq!(
            parse_cli_args(&to_vec(&["capture", "--delay=3", "--region"])),
            Ok(CliAction::Run(IpcRequest {
                command: IpcCommand::CaptureDelayed {
                    delay_secs: 3,
                    fullscreen: Some(false),
                },
                enable_log: false,
                activation_token: None,
            }))
        );
        assert!(parse_cli_args(&to_vec(&["capture", "--delay", "abc"])).is_err());
        assert!(parse_cli_args(&to_vec(&["capture", "--delay"])).is_err());
        assert!(parse_cli_args(&to_vec(&["history", "--delay", "3"])).is_err());
        assert!(parse_cli_args(&to_vec(&["unknown-cmd"])).is_err());
    }
}
