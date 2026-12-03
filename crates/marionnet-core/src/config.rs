// Command-line options and configuration variables, as the oracle reads them.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The oracle's `Initialization` and `Configuration` modules: a few command-line switches
//! (`--exam`, `--debug`, `--console-log`, `--terminal-log`), and the `MARIONNET_*` variables,
//! looked up in the environment first, then in `~/.marionnet/marionnet.conf`, then in
//! `/etc/marionnet/marionnet.conf`, then in the defaults of the distributed `marionnet.conf`.

use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub exam: bool,
    /// `--exam-allow-delete`: in exam mode, components which have already run may be removed.
    pub exam_allow_delete: bool,
    pub debug: bool,
    pub console_log: bool,
    pub terminal_log: bool,
}

impl Options {
    pub fn from_args(args: &[String]) -> Options {
        let has = |f: &str| args.iter().any(|a| a == f);
        let exam = has("--exam");
        Options {
            exam,
            exam_allow_delete: has("--exam-allow-delete"),
            debug: has("--debug") || variable("MARIONNET_DEBUG").as_deref() == Some("true"),
            // the exam mode records consoles and terminals
            console_log: exam || has("--console-log"),
            terminal_log: exam || has("--terminal-log"),
        }
    }
}

impl Options {
    /// `Initialization.are_we_allowed_to_poweroff`.
    pub fn poweroff_allowed(&self) -> bool {
        !self.exam
    }
    /// `Initialization.are_we_allowed_to_delete`.
    pub fn delete_allowed(&self) -> bool {
        !self.exam || self.exam_allow_delete
    }
}

static OPTIONS: OnceLock<Options> = OnceLock::new();

/// Set once, at startup.
pub fn set_options(o: Options) {
    let _ = OPTIONS.set(o);
}

pub fn options() -> Options {
    OPTIONS.get().cloned().unwrap_or_default()
}

/// The defaults of the distributed `etc/marionnet.conf`.
const DEFAULTS: &[(&str, &str)] = &[
    ("MARIONNET_KEYBOARD_LAYOUT", "us"),
    ("MARIONNET_DEBUG", "false"),
    ("MARIONNET_VDE_PREFIX", ""),
    (
        "MARIONNET_ROUTER_PORT0_DEFAULT_IPV4_CONFIG",
        "192.168.1.254/24",
    ),
    ("MARIONNET_KEEP_ALL_SNAPSHOTS_WHEN_SAVING", "false"),
];

fn from_file(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut found = None;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('#') {
            continue;
        }
        if let Some(v) = l.strip_prefix(&format!("{key}=")) {
            found = Some(v.trim().trim_matches(|c| c == '"' || c == '\'').to_string());
        }
    }
    found
}

/// `Configuration.get_string_variable`: an empty value counts as absent.
pub fn variable(key: &str) -> Option<String> {
    let non_empty = |v: Option<String>| v.filter(|s| !s.is_empty());
    if let Some(v) = non_empty(std::env::var(key).ok()) {
        return Some(v);
    }
    if let Ok(home) = std::env::var("HOME") {
        if let Some(v) = non_empty(from_file(
            &Path::new(&home).join(".marionnet/marionnet.conf"),
            key,
        )) {
            return Some(v);
        }
    }
    if let Some(v) = non_empty(from_file(Path::new("/etc/marionnet/marionnet.conf"), key)) {
        return Some(v);
    }
    non_empty(
        DEFAULTS
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.to_string()),
    )
}

/// `Initialization.marionnet_timezone`: the first of `MARIONNET_TIMEZONE`, `TZ`,
/// `/etc/timezone` that names a zone of `/usr/share/zoneinfo`.
pub fn timezone() -> Option<String> {
    let candidates = [
        variable("MARIONNET_TIMEZONE"),
        std::env::var("TZ").ok(),
        std::fs::read_to_string("/etc/timezone")
            .ok()
            .and_then(|t| t.lines().next().map(|l| l.to_string())),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|tz| !tz.is_empty() && Path::new("/usr/share/zoneinfo").join(tz).exists())
}

/// `Initialization.marionnet_terminal`.
pub fn marionnet_terminal() -> String {
    variable("MARIONNET_TERMINAL").unwrap_or_else(|| "xterm,-T,-e".into())
}

pub fn keyboard_layout() -> Option<String> {
    variable("MARIONNET_KEYBOARD_LAYOUT")
}

pub fn keep_all_snapshots_when_saving() -> bool {
    variable("MARIONNET_KEEP_ALL_SNAPSHOTS_WHEN_SAVING").as_deref() == Some("true")
}

/// `Development_tree.companion_binary_path`: beside the executable, else on the PATH.
pub fn companion_binary_path(name: &str) -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join(name);
            if p.exists() {
                return p.display().to_string();
            }
        }
    }
    name.to_string()
}
