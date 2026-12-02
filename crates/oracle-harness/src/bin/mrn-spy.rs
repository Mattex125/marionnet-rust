// mrn-spy — a transparent shim: records how it was called, then runs the real tool.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Installed as symlinks named after the spied tools (setpriv, sudo, tar, dd, ..., and the VDE
// programs when MARIONNET_VDE_PREFIX points at a spy directory). One JSON object per call is
// appended to $MRN_SPY_LOG (O_APPEND writes below PIPE_BUF are atomic; longer lines are
// written under flock). The real tool is the first executable of that name found in PATH
// once the spy directories are removed from it; if $MRN_SPY_STUBS/<tool> exists, that stub
// runs instead, with the real path in MRN_SPY_REAL.

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};

fn json_str(s: &[u8]) -> String {
    serde_json::to_string(&String::from_utf8_lossy(s)).unwrap()
}

/// Environment variables worth recording (the oracle passes information through them).
const ENV_KEEP: &[&str] = &[
    "MARIONNET_UML_PORT_HELPER",
    "MARIONNET_UML_XTERM_NEXT",
    "MARIONNET_TERMINAL_RECORD_BINARY",
    "MARIONNET_TERMINAL_RECORD_EXEC_SWITCH",
    "MARIONNET_TERMINAL_RECORD_LOG",
    "SUDO_UID",
];

fn find_real(tool: &str, exclude: &[PathBuf]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for d in std::env::split_paths(&path) {
        if exclude.iter().any(|x| same_dir(x, &d)) {
            continue;
        }
        let c = d.join(tool);
        if is_exec(&c) {
            return Some(c);
        }
    }
    for d in [
        "/usr/local/sbin",
        "/usr/local/bin",
        "/usr/sbin",
        "/usr/bin",
        "/sbin",
        "/bin",
    ] {
        let c = Path::new(d).join(tool);
        if is_exec(&c) && !exclude.iter().any(|x| same_dir(x, Path::new(d))) {
            return Some(c);
        }
    }
    None
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b
        || std::fs::canonicalize(a)
            .ok()
            .zip(std::fs::canonicalize(b).ok())
            .map(|(x, y)| x == y)
            .unwrap_or(false)
}

fn is_exec(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let argv0 = PathBuf::from(&args[0]);
    let tool = argv0
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let rest = &args[1..];

    let mut exclude: Vec<PathBuf> = vec![];
    for k in ["MRN_SPY_SHIMS", "MRN_SPY_VDE"] {
        if let Some(v) = std::env::var_os(k) {
            exclude.push(PathBuf::from(v));
        }
    }

    if let Some(log) = std::env::var_os("MRN_SPY_LOG") {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros();
        let argv: Vec<String> = rest.iter().map(|a| json_str(a.as_bytes())).collect();
        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let env: Vec<String> = ENV_KEEP
            .iter()
            .filter_map(|k| {
                std::env::var_os(k)
                    .map(|v| format!("{}:{}", json_str(k.as_bytes()), json_str(v.as_bytes())))
            })
            .collect();
        let line = format!(
            "{{\"ts\":{ts},\"pid\":{},\"ppid\":{},\"uid\":{},\"tool\":{},\"argv0\":{},\"argv\":[{}],\"cwd\":{},\"env\":{{{}}}}}\n",
            std::process::id(),
            unsafe { libc::getppid() },
            unsafe { libc::getuid() },
            json_str(tool.as_bytes()),
            json_str(args[0].as_bytes()),
            argv.join(","),
            json_str(cwd.as_bytes()),
            env.join(",")
        );
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&log)
        {
            use std::os::fd::AsRawFd;
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) };
            let _ = f.write_all(line.as_bytes());
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_UN) };
        }
    }

    let real = find_real(&tool, &exclude);
    let stub = std::env::var_os("MRN_SPY_STUBS")
        .map(|d| PathBuf::from(d).join(&tool))
        .filter(|p| p.exists());
    let (prog, extra_env) = match (stub, &real) {
        (Some(s), _) => (s, real.clone()),
        (None, Some(r)) => (r.clone(), None),
        (None, None) => {
            eprintln!("mrn-spy: no real `{tool}` found");
            std::process::exit(127);
        }
    };
    let mut cmd = std::process::Command::new(&prog);
    cmd.arg0(&args[0]).args(rest);
    if let Some(r) = extra_env {
        cmd.env("MRN_SPY_REAL", r);
    }
    let e = cmd.exec();
    eprintln!("mrn-spy: exec {}: {e}", prog.display());
    std::process::exit(126);
}
