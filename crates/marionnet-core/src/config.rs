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

/// The options that a command line can have, of the window or without one.
pub const SWITCHES: [&str; 5] = [
    "--exam",
    "--exam-allow-delete",
    "--debug",
    "--console-log",
    "--terminal-log",
];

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

/// The options of the session: set from the command line at start-up. Only the debug mode can
/// be changed afterwards (see [`crate::api`]): the locks of an exam are not the student's.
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

/// Change the options in place (debug mode).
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

/// The value of `key` in a `marionnet.conf` (the original's packages write
/// `MARIONNET_KERNELS_PATH=${MARIONNET_PREFIX}/kernels`).
fn from_file(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read(path).ok()?;
    assignment(&String::from_utf8_lossy(&text), key)
}

/// The value that sourcing `text` in a shell would leave in `key`.
pub(crate) fn assignment(text: &str, key: &str) -> Option<String> {
    assignments(text)
        .into_iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
}

/// The assignments of a file meant to be sourced by a shell, in order (the last one of a
/// variable is its value): quotes, `+=`, `export`, comments. `$VAR`, `${VAR}` and a leading `~`
/// are expanded, against the assignments above, then the environment. No command is run: those
/// of the file are skipped, with the assignments before them on their line.
fn assignments(text: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = vec![];
    let mut rest = text;
    let mut before = 0; // how many there were when this statement began
    let mut command = false; // this statement is one
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        if c == '\n' || c == ';' {
            (rest, before, command) = (after, found.len(), false);
        } else if c.is_whitespace() {
            rest = after;
        } else if c == '#' {
            rest = rest.find('\n').map_or("", |i| &rest[i..]);
        } else if let Some((name, adds, value)) = assignment_word(rest).filter(|_| !command) {
            let (mut v, end) = shell_word(value, &found);
            if adds {
                v.insert_str(0, &value_of(&found, name));
            }
            found.push((name.to_string(), v));
            rest = end;
        } else {
            let (word, end) = shell_word(rest, &found);
            if !["export", "declare", "readonly"].contains(&word.as_str()) {
                command = true;
                found.truncate(before);
            }
            // an operator (`&&`, `|`…) is no word
            rest = if end.len() == rest.len() { after } else { end };
        }
    }
    found
}

/// `NAME=…` or `NAME+=…` at the beginning of `text`: the name, whether it adds, what follows.
fn assignment_word(text: &str) -> Option<(&str, bool, &str)> {
    let end = text.find(|c: char| !c.is_ascii_alphanumeric() && c != '_')?;
    let (name, rest) = text.split_at(end);
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    match rest.strip_prefix("+=") {
        Some(value) => Some((name, true, value)),
        None => Some((name, false, rest.strip_prefix('=')?)),
    }
}

/// The value of a shell variable, empty when it has none.
fn value_of(found: &[(String, String)], name: &str) -> String {
    match found.iter().rev().find(|(n, _)| n == name) {
        Some((_, v)) => v.clone(),
        None => std::env::var(name).unwrap_or_default(),
    }
}

/// The word at the beginning of `text`, expanded and without its quotes, and what follows it.
fn shell_word<'a>(text: &'a str, found: &[(String, String)]) -> (String, &'a str) {
    let mut out = String::new();
    let mut quoted = false; // inside "…"
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if !quoted && (c.is_whitespace() || ";&|()<>".contains(c)) {
            break;
        }
        let after = &rest[c.len_utf8()..];
        rest = match c {
            '\'' if !quoted => {
                let (inside, after) = after.split_once('\'').unwrap_or((after, ""));
                out.push_str(inside);
                after
            }
            '"' => {
                quoted = !quoted;
                after
            }
            '\\' => match after.chars().next() {
                Some('\n') => &after[1..],
                Some(n) => {
                    if quoted && !"$`\"\\".contains(n) {
                        out.push('\\');
                    }
                    out.push(n);
                    &after[n.len_utf8()..]
                }
                None => after,
            },
            '$' => {
                let (name, after) = variable_name(after);
                if name.is_empty() {
                    out.push('$');
                } else {
                    out.push_str(&value_of(found, name));
                }
                after
            }
            '~' if rest.len() == text.len()
                && after
                    .chars()
                    .next()
                    .is_none_or(|n| n == '/' || n.is_whitespace()) =>
            {
                out.push_str(&std::env::var("HOME").unwrap_or_default());
                after
            }
            _ => {
                out.push(c);
                after
            }
        };
    }
    (out, rest)
}

/// The name of the variable after a `$` (none: it is only a dollar), and what follows it.
fn variable_name(text: &str) -> (&str, &str) {
    if let Some(braced) = text.strip_prefix('{').and_then(|t| t.split_once('}')) {
        return braced;
    }
    let end = text.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    text.split_at(end.unwrap_or(text.len()))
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
/// `/etc/timezone` that names a zone of `/usr/share/zoneinfo`. That file is no longer written
/// by Debian 13 and Ubuntu 26.04, and never was by Arch: there, the zone that
/// `/etc/localtime` is a link to.
pub fn timezone() -> Option<String> {
    let asked = [variable("MARIONNET_TIMEZONE"), std::env::var("TZ").ok()];
    zone_of(asked, Path::new("/"))
}

/// The first zone `asked` for that there is under `root`, else its own.
fn zone_of(asked: [Option<String>; 2], root: &Path) -> Option<String> {
    let written = std::fs::read_to_string(root.join("etc/timezone"))
        .ok()
        .and_then(|t| Some(t.lines().next()?.to_string()));
    let linked = std::fs::read_link(root.join("etc/localtime"))
        .ok()
        .and_then(|zone| Some(zone.to_str()?.split_once("/zoneinfo/")?.1.to_string()));
    asked
        .into_iter()
        .chain([written, linked])
        .flatten()
        .find(|tz| root.join(format!("usr/share/zoneinfo/{tz}")).is_file())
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

/// The terminal of the consoles, its option for the title, its option for what to run.
const XTERM: [&str; 3] = ["xterm", "-T", "-e"];

/// `Initialization.marionnet_terminal`, the three words of `MARIONNET_TERMINAL`: an xterm in the
/// place of a terminal that is not installed, and none when there is no xterm either.
pub fn marionnet_terminal() -> Option<[String; 3]> {
    let asked = variable("MARIONNET_TERMINAL").unwrap_or_default();
    terminal_of(&asked, |t| crate::doctor::which(t).is_some())
}

fn terminal_of(asked: &str, installed: impl Fn(&str) -> bool) -> Option<[String; 3]> {
    let terminals = [terminal_words(asked), XTERM.map(String::from)];
    terminals.into_iter().find(|t| installed(&t[0]))
}

/// In the place of the words that are not written, the usual ones, as the kernel does.
fn terminal_words(asked: &str) -> [String; 3] {
    let mut words = asked.split(',').map(str::trim);
    XTERM.map(|usual| {
        let word = words.next().filter(|w| !w.is_empty());
        word.unwrap_or(usual).to_string()
    })
}

/// What there is to say when the terminal of the consoles is not installed.
pub fn terminal_at_fault() -> Option<String> {
    let [asked, ..] = terminal_words(&variable("MARIONNET_TERMINAL").unwrap_or_default());
    let instead = match marionnet_terminal() {
        Some([found, ..]) if found == asked => return None,
        Some(_) => "the consoles of the machines open in an xterm",
        None => "the machines have no console",
    };
    let place = variable_source("MARIONNET_TERMINAL");
    let place = place.map_or("the environment".into(), |f| f.display().to_string());
    let wish = format!(", which MARIONNET_TERMINAL asks for in {place},");
    let wish = if asked == XTERM[0] { "" } else { &wish };
    Some(format!(
        "{asked}{wish} is not installed on this computer: {instead}"
    ))
}

fn has_a_screen(variable: &str) -> bool {
    std::env::var_os(variable).is_some_and(|v| !v.is_empty())
}

/// Whether this desktop has X11. There is no answer without any screen, where nobody expects a
/// window.
pub fn x11() -> Option<bool> {
    let x11 = has_a_screen("DISPLAY");
    (x11 || has_a_screen("WAYLAND_DISPLAY")).then_some(x11)
}

pub const NO_X11: &str = "this desktop has no X11. Enable XWayland in your compositor";

fn why_none(opens: bool, installed: bool) -> Option<String> {
    let why = match (opens, installed) {
        (true, true) => return None,
        (true, false) => "xterm is not installed on this computer",
        (false, _) => NO_X11,
    };
    Some(why.into())
}

/// Why no xterm opens, when none does: the terminals of switches and routers are xterms.
pub fn no_xterm() -> Option<String> {
    let installed = crate::doctor::which(XTERM[0]).is_some();
    why_none(x11()?, installed).or_else(crate::screen::closed)
}

/// Why no console of a machine does. A kernel opens none without X11, a container those that
/// do without it.
pub fn no_console(container: bool) -> Option<String> {
    let terminal = marionnet_terminal();
    let own = terminal.as_ref().is_some_and(|t| t[0] != XTERM[0]);
    let why = why_none(x11()? || container && own, terminal.is_some());
    // (one that may do without it is not asked for)
    let of_x11 = || !(own && has_a_screen("WAYLAND_DISPLAY"));
    why.or_else(|| of_x11().then(crate::screen::closed)?)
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

    #[test]
    fn the_terminal_of_the_consoles_is_one_that_is_installed() {
        let here = |t: &str| ["xterm", "rxvt", "/opt/kitty"].contains(&t);
        let xterm = ["xterm", "-T", "-e"];
        for (asked, words) in [
            ("", xterm),
            ("rxvt,-title,-e", ["rxvt", "-title", "-e"]),
            ("rxvt, -title", ["rxvt", "-title", "-e"]),
            ("/opt/kitty", ["/opt/kitty", "-T", "-e"]),
            ("rxvt,,-x", ["rxvt", "-T", "-x"]),
            (",-title,-x", ["xterm", "-title", "-x"]),
            ("gnome-terminal,-t,-x", xterm),
            ("rxvt --hold,-title,-e", xterm),
        ] {
            assert_eq!(terminal_of(asked, here), Some(words.map(String::from)));
        }
        for asked in ["", "rxvt,-title,-e"] {
            assert_eq!(terminal_of(asked, |_| false), None);
        }
    }

    /// As `bash` answers (each line was tried in it).
    #[test]
    fn a_sourced_file_is_read_as_a_shell_does() {
        let is = |text: &str, value: Option<&str>| {
            assert_eq!(assignment(text, "A").as_deref(), value, "{text}");
        };
        is("A='[6.1] con=null'  # a comment\n", Some("[6.1] con=null"));
        is("A=b#c d=e\n", Some("b#c"));
        is("A='/3.2/'\nA+=' /-i386$/'\n", Some("/3.2/ /-i386$/"));
        is(r#"A="/6.12\(-ghost\)?\$/""#, Some(r"/6.12\(-ghost\)?$/"));
        is(r#"A="a \"b\" 'c'"'d "'\ e"#, Some(r#"a "b" 'c'd " e"#));
        is("L='one\nA=two\nthree'\nA=four", Some("four"));
        is("L='one\nA=two'\n", None);
        is("export A=1 B=2; C=3\n", Some("1"));
        is("A=xterm -T -e\n", None);
        is("A=1\necho 'x' A=2 \"y\"\nB=$A\n", Some("1"));
        is("P=/usr\nA=${P}/x$P-$\n", Some("/usr/x/usr-$"));
        is("A=\n", Some(""));
        is("1A=2\n# A=3\nBA=4", None);
        is("A='not closed", Some("not closed"));
        assert_eq!(assignment("è=1\nA=caffè\n", "A").as_deref(), Some("caffè"));
    }

    #[test]
    fn the_time_zone_is_found_where_each_distribution_writes_it() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let zones = root.join("usr/share/zoneinfo");
        std::fs::create_dir_all(zones.join("Europe")).unwrap();
        std::fs::create_dir_all(root.join("etc")).unwrap();
        for zone in ["Europe/Rome", "Europe/Paris", "UTC"] {
            std::fs::write(zones.join(zone), "").unwrap();
        }
        let zone = |marionnet: Option<&str>, tz: Option<&str>| {
            zone_of([marionnet, tz].map(|z| z.map(String::from)), root)
        };
        assert_eq!(zone(None, None), None);
        let link = root.join("etc/localtime");
        // Debian 13, Ubuntu 26.04, Arch; what systemd writes; a zone that is not there; a copy
        for (to, found) in [
            ("/usr/share/zoneinfo/Europe/Rome", Some("Europe/Rome")),
            ("../usr/share/zoneinfo/Europe/Rome", Some("Europe/Rome")),
            ("/usr/share/zoneinfo/Mars/Olympus", None),
            ("/usr/share/zoneinfo/Europe", None),
            ("/var/zone", None),
        ] {
            symlink(to, &link).unwrap();
            assert_eq!(zone(None, None).as_deref(), found, "{to}");
            std::fs::remove_file(&link).unwrap();
        }
        std::fs::write(&link, "TZif2").unwrap();
        assert_eq!(zone(None, None), None);
        std::fs::remove_file(&link).unwrap();
        // the file of the others comes first, and what the user asks for before it
        symlink("/usr/share/zoneinfo/Europe/Rome", &link).unwrap();
        std::fs::write(root.join("etc/timezone"), "Europe/Paris\n").unwrap();
        assert_eq!(zone(None, None).as_deref(), Some("Europe/Paris"));
        assert_eq!(zone(None, Some("UTC")).as_deref(), Some("UTC"));
        assert_eq!(
            zone(Some("Europe/Rome"), Some("UTC")).as_deref(),
            Some("Europe/Rome")
        );
        for unknown in ["", ":UTC", "/etc/localtime", "Europe"] {
            assert_eq!(zone(None, Some(unknown)).as_deref(), Some("Europe/Paris"));
        }
        std::fs::write(root.join("etc/timezone"), "").unwrap();
        assert_eq!(zone(None, None).as_deref(), Some("Europe/Rome"));
    }
}
