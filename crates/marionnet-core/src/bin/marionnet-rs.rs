// marionnet-rs: the headless Marionnet, driven through its control socket.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! `marionnet-rs --control-socket <path>`: serve the oracle's control protocol on a Unix
//! socket (one request line, one JSON reply line, as many exchanges per connection as the
//! client wants, at most 8 connections at a time).

use marionnet_core::control::{After, Server};
use marionnet_core::inventory::Inventory;
use marionnet_core::ocaml;
use marionnet_core::project::State;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const MAX_SESSIONS: usize = 8;

fn usage() -> ! {
    eprintln!("usage: marionnet-rs --control-socket <path> [--exam] [--debug] [--console-log] [--terminal-log]");
    std::process::exit(2)
}

fn socket_path() -> PathBuf {
    let mut args = std::env::args().skip(1);
    let mut socket = None;
    while let Some(a) = args.next() {
        if a == "--control-socket" {
            socket = args.next();
        } else if let Some(v) = a.strip_prefix("--control-socket=") {
            socket = Some(v.to_string());
        } else if a == "--help" || a == "-h" {
            usage();
        }
    }
    match socket {
        Some(s) => PathBuf::from(s),
        None => usage(),
    }
}

fn prepare(path: &Path) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    match std::fs::metadata(dir) {
        Err(_) => {
            std::fs::create_dir(dir).map_err(|e| {
                format!(
                    "cannot create {}: {e}",
                    ocaml::q(&dir.display().to_string())
                )
            })?;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "{} is not a directory",
                ocaml::q(&dir.display().to_string())
            ))
        }
        Ok(m) => {
            let mode = m.permissions().mode();
            if mode & 0o022 != 0 && mode & 0o1000 == 0 {
                return Err(format!(
                    "{} is writable by group or others without the sticky bit (mode 0{:o}): refusing to put a control socket there",
                    ocaml::q(&dir.display().to_string()),
                    mode & 0o7777
                ));
            }
        }
    }
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(format!(
                "{} is already served by a live process",
                ocaml::q(&path.display().to_string())
            ));
        }
        std::fs::remove_file(path).map_err(|e| {
            format!(
                "cannot remove the stale {}: {e}",
                ocaml::q(&path.display().to_string())
            )
        })?;
    }
    Ok(())
}

fn session(server: Arc<Server>, stream: UnixStream) {
    let mut out = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut buf = vec![];
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        let line = ocaml::string_of_bytes(&buf);
        let (reply, after) = server.dispatch(&line);
        if out.write_all(&reply.to_line()).is_err() {
            return;
        }
        let _ = out.flush();
        if let After::Quit = after {
            let mut st = server.lock();
            st.close();
            // what the close did not give back (the `at_exit` of the two bridge hosts)
            marionnet_core::host::at_exit();
            std::process::exit(0);
        }
    }
}

/// The checks the oracle runs when it starts (`marionnet.ml`, `talking.ml`,
/// `tap_provider.ml`): can the temporary directory hold sparse files, can taps be made
/// without a password, are the VDE tools and Graphviz installed. Their verdicts matter to the
/// simulation of machines; what they run on the host is part of the observable behaviour.
fn startup_probes() {
    let quiet = |c: &mut Command| {
        let _ = c
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    let tmp = marionnet_core::model::temporary_directory();
    quiet(
        Command::new("bash")
            .arg("-c")
            .arg(include_str!(
                "../scripts/can-directory-host-sparse-files.sh"
            ))
            .arg("can-directory-host-sparse-files")
            .arg(&tmp),
    );
    if Path::new("/dev/net/tun").exists() {
        let script =
            std::env::var("MARIONNET_TAP_SCRIPT").unwrap_or_else(|_| "marionnet-tap.sh".into());
        quiet(
            Command::new("sh")
                .arg("-c")
                .arg(format!("sudo -n '{script}' probe")),
        );
    }
    let prefix = marionnet_core::sim::vde_prefix();
    for tool in [
        format!("{prefix}vde_switch"),
        format!("{prefix}slirpvde"),
        "dot".into(),
    ] {
        let base = tool.rsplit('/').next().unwrap_or(&tool).to_string();
        quiet(Command::new("sh").arg("-c").arg(format!("which {base}")));
    }
}

fn main() {
    // a port helper first, before anything else (fd 0 is a console terminal)
    marionnet_core::port_helper::dispatch();
    let args: Vec<String> = std::env::args().skip(1).collect();
    marionnet_core::config::set_options(marionnet_core::config::Options::from_args(&args));
    let path = socket_path();
    startup_probes();
    if let Err(d) = prepare(&path) {
        eprintln!(
            "marionnet-rs: --control-socket: cannot serve {}: {d}",
            path.display()
        );
        std::process::exit(1);
    }
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "marionnet-rs: --control-socket: cannot serve {}: bind failed: {e}",
                path.display()
            );
            std::process::exit(1);
        }
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let inv = Arc::new(Inventory::discover());
    let server = match Server::new(State::new(inv)) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("marionnet-rs: cannot start the simulation threads: {e}");
            std::process::exit(1);
        }
    };
    let sessions = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        if sessions.fetch_add(1, Ordering::SeqCst) >= MAX_SESSIONS {
            sessions.fetch_sub(1, Ordering::SeqCst);
            let _ = stream.write_all(
                format!(
                    "{{\"ok\":false,\"error\":\"internal\",\"detail\":\"too many concurrent control sessions (max {MAX_SESSIONS})\"}}\n"
                )
                .as_bytes(),
            );
            continue;
        }
        let (server, sessions) = (server.clone(), sessions.clone());
        std::thread::spawn(move || {
            session(server, stream);
            sessions.fetch_sub(1, Ordering::SeqCst);
        });
    }
}
