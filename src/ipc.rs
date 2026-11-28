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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpcRequest {
    pub command: IpcCommand,
    pub enable_log: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcCommand {
    Capture,
    History,
    MainWindow,
    Settings,
    Daemon,
    Quit,
}

impl IpcCommand {
    pub fn from_cli(subcommand: Option<&str>) -> Option<Self> {
        match subcommand {
            None | Some("capture") => Some(Self::Capture),
            Some("history") => Some(Self::History),
            Some("window") => Some(Self::MainWindow),
            Some("settings") => Some(Self::Settings),
            Some("daemon") => Some(Self::Daemon),
            Some("quit") => Some(Self::Quit),
            _ => None,
        }
    }

    fn as_wire(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::History => "history",
            Self::MainWindow => "window",
            Self::Settings => "settings",
            Self::Daemon => "daemon",
            Self::Quit => "quit",
        }
    }

    fn from_wire(s: &str) -> Option<Self> {
        match s {
            "capture" => Some(Self::Capture),
            "history" => Some(Self::History),
            "window" => Some(Self::MainWindow),
            "settings" => Some(Self::Settings),
            "daemon" => Some(Self::Daemon),
            "quit" => Some(Self::Quit),
            _ => None,
        }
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

    let line = if req.enable_log {
        format!("{} --log\n", req.command.as_wire())
    } else {
        format!("{}\n", req.command.as_wire())
    };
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
    let cmd = IpcCommand::from_wire(parts.next()?)?;
    let enable_log = parts.any(|tok| tok == "--log");
    Some(IpcRequest {
        command: cmd,
        enable_log,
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
            }
        ));

        let rx = spawn_listener(sock.clone()).expect("bind socket");

        assert!(try_send_request(
            &sock,
            IpcRequest {
                command: IpcCommand::History,
                enable_log: true,
            }
        ));
        let received = rx.recv_blocking().expect("receive history");
        assert_eq!(received.command, IpcCommand::History);
        assert!(received.enable_log);

        assert!(try_send_request(
            &sock,
            IpcRequest {
                command: IpcCommand::Quit,
                enable_log: false,
            }
        ));
        let quit_req = rx.recv_blocking().expect("receive quit");
        assert_eq!(quit_req.command, IpcCommand::Quit);

        cleanup_socket(&sock);
        let _ = fs::remove_dir_all(&dir);
    }
}
