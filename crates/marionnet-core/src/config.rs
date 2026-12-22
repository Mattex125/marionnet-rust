// Command-line options and configuration variables, as the oracle reads them.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The oracle's `Initialization` and `Configuration` modules: a few command-line switches
//! (`--exam`, `--debug`, `--console-log`, `--terminal-log`), and the `MARIONNET_*` variables,
//! looked up in the environment first, then in `~/.marionnet/marionnet.conf`, then in
//! `/etc/marionnet/marionnet.conf`, then in the defaults of the distributed `marionnet.conf`.

use std::path::Path;
use std::path::PathBuf;
use std::sync::RwLock;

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

/// The options of the session: set from the command line at start-up, some of them
/// changeable afterwards (the oracle's Options menu, see [`crate::api`]).
static OPTIONS: RwLock<Option<Options>> = RwLock::new(None);

/// Set at startup.
pub fn set_options(o: Options) {
    *OPTIONS.write().unwrap_or_else(|p| p.into_inner()) = Some(o);
}

pub fn options() -> Options {
    OPTIONS
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Change the options in place (debug mode, deletion in exam mode).
pub fn update_options(f: impl FnOnce(&mut Options)) {
    let mut g = OPTIONS.write().unwrap_or_else(|p| p.into_inner());
    let mut o = g.clone().unwrap_or_default();
    f(&mut o);
    *g = Some(o);
}

/// Runtime overrides of two configuration variables (the oracle's Options menu).
static KEEP_ALL_SNAPSHOTS: RwLock<Option<bool>> = RwLock::new(None);
static TEMPORARY_DIRECTORY: RwLock<Option<PathBuf>> = RwLock::new(None);

pub fn set_keep_all_snapshots_when_saving(v: bool) {
    *KEEP_ALL_SNAPSHOTS
        .write()
        .unwrap_or_else(|p| p.into_inner()) = Some(v);
}

/// The directory the next project's working directory is created in (`None`: back to
/// `MARIONNET_TMPDIR`/`TMPDIR`).
pub fn set_temporary_directory(d: Option<PathBuf>) {
    *TEMPORARY_DIRECTORY
        .write()
        .unwrap_or_else(|p| p.into_inner()) = d;
}

pub fn temporary_directory_override() -> Option<PathBuf> {
    TEMPORARY_DIRECTORY
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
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

/// The value of `key` in a `marionnet.conf`. The file is meant to be sourced by a shell (the
/// original's packages write `MARIONNET_KERNELS_PATH=${MARIONNET_PREFIX}/kernels`): `$VAR`,
/// `${VAR}` and a leading `~` are expanded, against the assignments above them in the same
/// file, then the environment.
fn from_file(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    assignment(&text, key)
}

fn assignment(text: &str, key: &str) -> Option<String> {
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut found = None;
    for l in text.lines() {
        let l = l.trim();
        let l = l.strip_prefix("export ").unwrap_or(l).trim();
        if l.starts_with('#') {
            continue;
        }
        let Some((k, v)) = l.split_once('=') else {
            continue;
        };
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let v = v.trim();
        let single = v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'');
        let v = v.trim_matches(|c| c == '"' || c == '\'');
        let v = if single {
            v.to_string()
        } else {
            expand(v, &seen)
        };
        if k == key {
            found = Some(v.clone());
        }
        seen.retain(|(n, _)| n != k);
        seen.push((k.to_string(), v));
    }
    found
}

/// `$VAR`, `${VAR}` and a leading `~` of a shell word (no other expansion).
fn expand(v: &str, seen: &[(String, String)]) -> String {
    let lookup = |name: &str| {
        seen.iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(name).ok())
            .unwrap_or_default()
    };
    let mut out = String::new();
    let mut rest = v;
    if let Some(r) = rest.strip_prefix('~') {
        if r.is_empty() || r.starts_with('/') {
            out.push_str(&std::env::var("HOME").unwrap_or_default());
            rest = r;
        }
    }
    let mut chars = rest.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let tail = &rest[i + 1..];
        if let Some(t) = tail.strip_prefix('{') {
            if let Some(end) = t.find('}') {
                out.push_str(&lookup(&t[..end]));
                for _ in 0..end + 2 {
                    chars.next();
                }
                continue;
            }
        }
        let name: String = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            out.push('$');
        } else {
            out.push_str(&lookup(&name));
            for _ in 0..name.len() {
                chars.next();
            }
        }
    }
    out
}

/// The configuration file that gives `key` its value, when one does (the environment does
/// not count): `marionnet doctor` names it when it redirects the search for images.
pub fn variable_source(key: &str) -> Option<PathBuf> {
    if std::env::var(key).is_ok_and(|v| !v.is_empty()) {
        return None;
    }
    let mut files = vec![];
    if let Ok(home) = std::env::var("HOME") {
        files.push(Path::new(&home).join(".marionnet/marionnet.conf"));
    }
    files.push(PathBuf::from("/etc/marionnet/marionnet.conf"));
    files
        .into_iter()
        .find(|f| from_file(f, key).is_some_and(|v| !v.is_empty()))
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

static DARK_TERMINALS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the xterms opened from now on take the window's dark colours (the GUI follows its
/// style; headless, they keep xterm's own).
pub fn set_dark_terminals(on: bool) {
    DARK_TERMINALS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The options that give an xterm the window's dark colours, when it is dark; none otherwise.
pub fn xterm_colours() -> Vec<String> {
    if DARK_TERMINALS.load(std::sync::atomic::Ordering::Relaxed) {
        ["-bg", "#1e1e1e", "-fg", "#deddda", "-cr", "#78aeed"]
            .map(String::from)
            .to_vec()
    } else {
        vec![]
    }
}

/// `args` for an xterm, after the colours of [`xterm_colours`].
pub fn xterm_args(args: Vec<String>) -> Vec<String> {
    let mut v = xterm_colours();
    v.extend(args);
    v
}

/// A privileged gate of the original Marionnet (`marionnet-tap.sh`...): the variable `env`
/// when it is set; else the gate installed beside this executable (the package's, by its
/// absolute path, so that an older Marionnet earlier in sudo's `secure_path` is not run
/// instead); else the bare name, found by sudo.
pub fn gate(name: &str, env: &str) -> String {
    if let Some(v) = std::env::var(env).ok().filter(|v| !v.is_empty()) {
        return v;
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.join(name)))
        .filter(|p| p.is_file())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| name.to_string())
}

/// `Initialization.marionnet_terminal`.
pub fn marionnet_terminal() -> String {
    variable("MARIONNET_TERMINAL").unwrap_or_else(|| "xterm,-T,-e".into())
}

pub fn keyboard_layout() -> Option<String> {
    variable("MARIONNET_KEYBOARD_LAYOUT")
}

pub fn keep_all_snapshots_when_saving() -> bool {
    if let Some(v) = *KEEP_ALL_SNAPSHOTS.read().unwrap_or_else(|p| p.into_inner()) {
        return v;
    }
    variable("MARIONNET_KEEP_ALL_SNAPSHOTS_WHEN_SAVING").as_deref() == Some("true")
}

/// `Development_tree.companion_binary_path`: beside the executable, else on the PATH.
/// The port helper is the exception: any of our executables can be one
/// (`port_helper::dispatch`), so without a sibling it is the absolute path of this very
/// executable — never a bare name, which the xterm wrapper would not substitute.
pub fn companion_binary_path(name: &str) -> String {
    let exe = std::env::current_exe().ok();
    if let Some(dir) = exe.as_ref().and_then(|e| e.parent()) {
        let p = dir.join(name);
        if p.exists() {
            return p.display().to_string();
        }
    }
    if name == "marionnet_uml_port_helper" {
        if let Some(e) = exe {
            return e.display().to_string();
        }
    }
    name.to_string()
}

/// A program of ours, or built by our packages, that nobody types: beside this executable (a
/// build tree), in the `lib/marionnet-rs` of its prefix, or in `/usr/lib/marionnet-rs`.
pub fn private_program(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let dir = exe.as_deref().and_then(Path::parent);
    let prefix = dir.and_then(Path::parent);
    [
        dir.map(Path::to_path_buf),
        prefix.map(|p| p.join("lib/marionnet-rs")),
        Some(PathBuf::from("/usr/lib/marionnet-rs")),
    ]
    .into_iter()
    .flatten()
    .map(|d| d.join(name))
    .find(|p| p.is_file())
}

#[cfg(test)]
mod conf_tests {
    use super::*;

    #[test]
    fn a_sourced_marionnet_conf_is_expanded() {
        let text = "# the original's package\nMARIONNET_PREFIX=/usr/share/marionnet\n\
                    MARIONNET_FILESYSTEMS_PATH=${MARIONNET_PREFIX}/filesystems\n\
                    export MARIONNET_KERNELS_PATH=\"$MARIONNET_PREFIX/kernels\"\n\
                    MARIONNET_TERMINAL='xterm,-T,-e'\nMARIONNET_X='$NOT_EXPANDED'\n";
        assert_eq!(
            assignment(text, "MARIONNET_FILESYSTEMS_PATH").as_deref(),
            Some("/usr/share/marionnet/filesystems")
        );
        assert_eq!(
            assignment(text, "MARIONNET_KERNELS_PATH").as_deref(),
            Some("/usr/share/marionnet/kernels")
        );
        assert_eq!(
            assignment(text, "MARIONNET_TERMINAL").as_deref(),
            Some("xterm,-T,-e")
        );
        assert_eq!(
            assignment(text, "MARIONNET_X").as_deref(),
            Some("$NOT_EXPANDED")
        );
        assert_eq!(assignment(text, "MARIONNET_NONE"), None);
        let home = std::env::var("HOME").unwrap_or_default();
        assert_eq!(assignment("P=~/m\n", "P"), Some(format!("{home}/m")));
    }
}
