// The control channel: one request line in, one JSON line out, with the oracle's vocabulary.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A port of the oracle's `bin/control_server.ml`: the same 44 verbs, the same arities, the
//! same option rules, the same replies — key order and error texts included (Phase 3
//! decision 1). The JSON is written the way the oracle writes it: no blanks, strings escaped
//! for `"`, `\`, the C0 controls only, every other byte as is, floats as `%.3f`.

use crate::events::StateGuard;
use crate::inventory::Inventory;
use crate::life::{self, SimState, Task};
use crate::model::{cable_icon, DevState, Kind, Network, KNOWN_KINDS, RECONNECTION_DELAY};
use crate::ocaml::{self, now, q, Exn};
use crate::project::{Notification, State, NOT_LOADED};
use crate::treeview::{defects_edit_side_effects, slug_of_header, Item, Row, Treeview, Verdict};
use crate::uml::{guest_file, new_guest_file};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ---- JSON ----------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum J {
    S(String),
    B(bool),
    I(i64),
    F(f64),
    Null,
    L(Vec<J>),
    O(Vec<(String, J)>),
}

impl J {
    fn from_value(v: &serde_json::Value) -> J {
        use serde_json::Value as V;
        match v {
            V::Null => J::Null,
            V::Bool(b) => J::B(*b),
            V::Number(n) => n
                .as_i64()
                .map(J::I)
                .unwrap_or_else(|| J::F(n.as_f64().unwrap_or(0.0))),
            V::String(s) => J::S(s.clone()),
            V::Array(a) => J::L(a.iter().map(J::from_value).collect()),
            V::Object(o) => J::O(
                o.iter()
                    .map(|(k, v)| (k.clone(), J::from_value(v)))
                    .collect(),
            ),
        }
    }
}

fn js(s: impl Into<String>) -> J {
    J::S(s.into())
}

fn jopt(s: Option<String>) -> J {
    s.map(J::S).unwrap_or(J::Null)
}

fn jlist_str<S: AsRef<str>>(xs: &[S]) -> J {
    J::L(xs.iter().map(|x| js(x.as_ref())).collect())
}

fn escape_into(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    for b in ocaml::bytes_of_str(s) {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            c if c < 0x20 => out.extend_from_slice(format!("\\u{:04x}", c).as_bytes()),
            c => out.push(c),
        }
    }
    out.push(b'"');
}

impl J {
    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            J::S(s) => escape_into(out, s),
            J::B(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
            J::I(i) => out.extend_from_slice(i.to_string().as_bytes()),
            J::F(x) => out.extend_from_slice(format!("{x:.3}").as_bytes()),
            J::Null => out.extend_from_slice(b"null"),
            J::L(xs) => {
                out.push(b'[');
                for (i, x) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    x.write(out);
                }
                out.push(b']');
            }
            J::O(fs) => {
                out.push(b'{');
                for (i, (k, v)) in fs.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    escape_into(out, k);
                    out.push(b':');
                    v.write(out);
                }
                out.push(b'}');
            }
        }
    }
}

type Fields = Vec<(String, J)>;

macro_rules! fields {
    ($($k:expr => $v:expr),* $(,)?) => { vec![$(($k.to_string(), $v)),*] };
}

pub struct Reply(pub J);

fn ok(fields: Fields) -> Reply {
    let mut f = fields!["ok" => J::B(true)];
    f.extend(fields);
    Reply(J::O(f))
}

fn err_with(code: &str, detail: impl Into<String>, extra: Fields) -> Reply {
    let mut f = fields!["ok" => J::B(false), "error" => js(code), "detail" => js(detail)];
    f.extend(extra);
    Reply(J::O(f))
}

fn err(code: &str, detail: impl Into<String>) -> Reply {
    err_with(code, detail, vec![])
}

/// The reply of a request, or why it has none (it panicked): `internal`, as for what the original
/// did not foresee.
fn answered(request: impl FnOnce() -> (Reply, After)) -> (Reply, After) {
    let played = std::panic::catch_unwind(std::panic::AssertUnwindSafe(request));
    played.unwrap_or_else(|why| {
        let text = why.downcast_ref::<String>().map(String::as_str);
        let text = text.or_else(|| why.downcast_ref::<&str>().copied());
        let text = text.unwrap_or("the request failed");
        (err("internal", text), After::Continue)
    })
}

fn bad(detail: impl Into<String>) -> Reply {
    err("bad_argument", detail)
}

impl Reply {
    pub fn to_line(&self) -> Vec<u8> {
        let mut out = vec![];
        self.0.write(&mut out);
        out.push(b'\n');
        out
    }

    /// The reply as JSON (what a client of the socket reads), for an in-process front-end.
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::from_slice(&self.to_line()).unwrap_or(serde_json::Value::Null)
    }

    pub fn is_ok(&self) -> bool {
        self.to_value().get("ok") == Some(&serde_json::Value::Bool(true))
    }
}

fn jnotifications(ns: &[Notification]) -> J {
    J::L(
        ns.iter()
            .map(|n| {
                J::O(fields![
                    "seq" => J::I(n.seq),
                    "time" => J::F(n.time),
                    "kind" => js(n.kind),
                    "title" => js(&n.title),
                    "body" => js(&n.body),
                    "items" => J::L(n.items.iter().map(|i| J::O(fields![
                        "summary" => js(&i.summary),
                        "detail" => js(&i.detail),
                        "severity" => js(i.severity),
                    ])).collect()),
                ])
            })
            .collect(),
    )
}

// ---- requests ------------------------------------------------------------------------

struct Arity {
    min: usize,
    max: usize,
    free_tail: bool,
    syntax: &'static str,
}

const fn ar(min: usize, max: usize, free_tail: bool, syntax: &'static str) -> Arity {
    Arity {
        min,
        max,
        free_tail,
        syntax,
    }
}

const TRANSITIONS: [&str; 6] = ["start", "stop", "suspend", "resume", "poweroff", "restart"];
const TRANSITIONS_ALL: [&str; 3] = ["start-all", "shutdown-all", "poweroff-all"];
const BEYOND_GUI: [&str; 2] = ["poweroff", "restart"];
const KNOWN_ACTIONS: [&str; 8] = [
    "set", "del", "start", "stop", "suspend", "resume", "poweroff", "restart",
];
const JOURNALS: [(&str, &str); 7] = [
    ("rc_config", "rc_config.log"),
    ("boot", "boot.log"),
    ("commands", "bash_history.text"),
    ("console", "console.log"),
    ("terminal", "terminal.log"),
    ("report", "report.md"),
    ("exec", "exec.log"),
];
const SWITCH_TABLES: [&str; 4] = ["ports", "macs", "vlans", "fstp"];

fn arities() -> Vec<(&'static str, Arity)> {
    let mut v = vec![
        ("help", ar(0, 1, false, "help [<command>]")),
        ("status", ar(0, 0, false, "status")),
        ("ls", ar(0, 0, false, "ls [--kind=<kind>] [--can=<action>]")),
        ("can", ar(0, 1, false, "can [<component>]")),
        ("add", ar(2, 2, false, "add <kind> <name> [--ports=<n>] [--<field>=<value>]…")),
        ("del", ar(1, 1, false, "del <component>")),
        ("get", ar(1, 2, false, "get <component> [<field>]")),
        ("set", ar(3, 3, true, "set <component> <field> <value>")),
        ("rename", ar(2, 2, false, "rename <component> <new name>")),
        ("connect", ar(3, 3, false, "connect <cable> <node>:<port> <node>:<port> [--crossover]")),
        ("rc-get", ar(1, 2, false, "rc-get <component> [<field>|--field=<field>]")),
        ("rc-set", ar(1, 2, true, "rc-set <component> [<one-line content>] [--from=<absolute path>] [--enable|--disable] [--select|--unselect] [--terminal|--no-terminal] [--field=<field>]")),
        ("ifconfig", ar(0, 1, false, "ifconfig [<node>]")),
        ("defects", ar(0, 1, false, "defects [<node>]")),
        ("history", ar(0, 1, false, "history [<node>]")),
        ("documents", ar(0, 0, false, "documents")),
        ("ifconfig-set", ar(3, 4, true, "ifconfig-set <node> <port> <field> [<value>] [--restart|--no-restart]")),
        ("defects-set", ar(3, 5, true, "defects-set <node> <port> <inward|outward> <field> [<value>] [--restart|--no-restart]  |  defects-set <cable> <leftward|rightward> <field> [<value>]")),
        ("history-start", ar(1, 1, false, "history-start <cow file>")),
        ("history-del", ar(1, 1, false, "history-del <cow file> [--except]")),
        ("history-set", ar(2, 3, true, "history-set <cow file> <field> [<value>]")),
        ("history-export", ar(2, 2, false, "history-export <cow file> <variant name> [--force]")),
        ("open", ar(1, 1, true, "open <absolute path>")),
        ("new", ar(1, 1, true, "new <absolute path> [--save|--no-save]")),
        ("save", ar(0, 0, false, "save")),
        ("save-as", ar(1, 1, true, "save-as <absolute path>")),
        ("close", ar(0, 0, false, "close [--save|--no-save]")),
        ("notifications", ar(0, 0, false, "notifications [--since=<n>] [--clear]")),
        ("log", ar(1, 2, false, "log <component> [<file>|--file=<file>] [--tail=<n>]")),
        ("switch-info", ar(1, 2, false, "switch-info <switch> [<table>|--table=<table>]")),
        ("report", ar(1, 1, false, "report <component> [--timeout=<s>]")),
        ("exec", ar(2, 2, true, "exec <component> <command-line> [--timeout=<s>]")),
        ("wait", ar(1, 1, false, "wait <component> (--state=on|off|sleeping | --ready) [--timeout=<s>]")),
        ("wait-all", ar(0, 0, false, "wait-all --state=on|off|sleeping [--timeout=<s>]")),
        ("quit", ar(0, 0, false, "quit")),
        // extensions of the port (the original's 44 above stay as they are: COMPATIBILITY.md)
        ("import-kathara", ar(2, 2, false, "import-kathara <lab folder|lab .zip> <absolute path of the new .mar> [--force-lab] [--force] [--save|--no-save]")),
    ];
    for t in TRANSITIONS {
        let s: &'static str = Box::leak(format!("{t} <component>").into_boxed_str());
        v.push((t, ar(1, 1, false, s)));
    }
    for t in TRANSITIONS_ALL {
        v.push((t, ar(0, 0, false, t)));
    }
    v
}

fn arity_table() -> &'static Vec<(&'static str, Arity)> {
    static T: std::sync::OnceLock<Vec<(&'static str, Arity)>> = std::sync::OnceLock::new();
    T.get_or_init(arities)
}

fn arity_of(verb: &str) -> Option<&'static Arity> {
    arity_table()
        .iter()
        .find(|(v, _)| *v == verb)
        .map(|(_, a)| a)
}

fn syntax_of(verb: &str) -> &'static str {
    arity_of(verb).map(|a| a.syntax).unwrap_or("")
}

fn unknown_command(verb: &str) -> Reply {
    let known: Vec<&str> = arity_table().iter().map(|(v, _)| *v).collect();
    err(
        "unknown_command",
        format!(
            "unknown command {}; known commands: {}",
            q(verb),
            known.join(", ")
        ),
    )
}

pub struct Request {
    pub verb: String,
    pub args: Vec<String>,
    pub opts: Vec<(String, String)>,
}

impl Request {
    fn opt(&self, k: &str) -> Option<&str> {
        self.opts
            .iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
    }
    fn has(&self, k: &str) -> bool {
        self.opt(k).is_some()
    }
    fn arg(&self, i: usize) -> String {
        self.args.get(i).cloned().unwrap_or_default()
    }
    fn arg_opt(&self, i: usize) -> Option<String> {
        self.args.get(i).cloned()
    }
}

fn check_arity(verb: &str, args: Vec<String>) -> Result<Vec<String>, String> {
    let Some(a) = arity_of(verb) else {
        return Ok(args);
    };
    let n = args.len();
    let plural = |k: usize| if k == 1 { "" } else { "s" };
    if n < a.min {
        return Err(format!(
            "{verb} expects {} positional argument{}, got {n} — usage: {}",
            a.min,
            plural(a.min),
            a.syntax
        ));
    }
    if n <= a.max {
        return Ok(args);
    }
    if a.free_tail {
        let mut head: Vec<String> = args[..a.max - 1].to_vec();
        head.push(args[a.max - 1..].join(" "));
        return Ok(head);
    }
    if a.max == 0 {
        return Err(format!(
            "{verb} takes no positional argument, got {n} — usage: {}",
            a.syntax
        ));
    }
    Err(format!(
        "{verb} accepts at most {} positional argument{}, got {n} — usage: {}",
        a.max,
        plural(a.max),
        a.syntax
    ))
}

pub fn parse_request(line: &str) -> Option<Result<Request, String>> {
    let tokens: Vec<String> = line
        .trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
        .split(' ')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let (verb, rest) = tokens.split_first()?;
    let is_option = |t: &str| t.len() > 2 && t.starts_with("--");
    let (before, after): (Vec<String>, Vec<String>) = match rest.iter().position(|t| t == "--") {
        None => (rest.to_vec(), vec![]),
        Some(i) => (rest[..i].to_vec(), rest[i + 1..].to_vec()),
    };
    let (opt_tokens, mut arg_tokens): (Vec<String>, Vec<String>) =
        before.into_iter().partition(|t| is_option(t));
    arg_tokens.extend(after);
    Some(match check_arity(verb, arg_tokens) {
        Err(d) => Err(d),
        Ok(args) => Ok(Request {
            verb: verb.clone(),
            args,
            opts: opt_tokens
                .iter()
                .map(|t| {
                    let t = &t[2..];
                    match t.find('=') {
                        None => (t.to_string(), String::new()),
                        Some(i) => (t[..i].to_string(), t[i + 1..].to_string()),
                    }
                })
                .collect(),
        }),
    })
}

// ---- the server state --------------------------------------------------------------------

pub struct Server {
    state: life::Shared,
    runner: life::Runner,
    exec_counter: std::sync::atomic::AtomicU64,
    guest_locks: Mutex<std::collections::HashMap<String, Arc<Mutex<()>>>>,
}

pub enum After {
    Continue,
    Quit,
}

const DEFAULT_WAIT_TIMEOUT: f64 = 60.0;
const DEFAULT_REPORT_TIMEOUT: f64 = 180.0;
const DEFAULT_EXEC_TIMEOUT: f64 = 180.0;
const EXEC_GRACE: f64 = 15.0;
const MAX_EXEC_LINES: usize = 200;
const MAX_JOURNAL_LINES: usize = 400;
const MAX_JOURNAL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_RC_BYTES: u64 = 1024 * 1024;

impl Server {
    /// The server, with its runtime: the spawner, the task runner (one task at a time, as
    /// the oracle's) and the death monitor.
    pub fn new(mut state: State) -> std::io::Result<Server> {
        let (death_tx, death_rx) = std::sync::mpsc::channel::<u32>();
        let (runner, tasks) = life::Runner::new();
        state.sim = Some(SimState {
            spawner: Arc::new(crate::sim::Spawner::new(death_tx)?),
            blinker: crate::sim::Blinker::start(&mut state.net.rng, state.events.clone()),
            nodes: Default::default(),
            cables: Default::default(),
            ended: Default::default(),
            runner: runner.clone(),
        });
        let state = Arc::new(crate::events::Session::new(state));
        let st = state.clone();
        std::thread::Builder::new()
            .name("task-runner".into())
            .spawn(move || tasks.run(&st))?;
        let st = state.clone();
        std::thread::Builder::new()
            .name("death-monitor".into())
            .spawn(move || {
                while let Ok(pid) = death_rx.recv() {
                    let mut g = life::lock(&st);
                    life::on_death(&mut g, pid);
                }
            })?;
        Ok(Server {
            state,
            runner,
            exec_counter: std::sync::atomic::AtomicU64::new(0),
            guest_locks: Mutex::new(Default::default()),
        })
    }

    fn st(&self) -> StateGuard<'_> {
        life::lock(&self.state)
    }

    pub(crate) fn shared(&self) -> life::Shared {
        self.state.clone()
    }

    /// The session, once the task runner has done all it was given (the oracle's
    /// `wait_for_all_currently_scheduled_tasks`), or as soon as `enough` says so: until then a
    /// guest that shuts down is still writing its disk, and one that starts is being given its
    /// own.
    fn settled(&self, enough: impl Fn(&State) -> bool) -> StateGuard<'_> {
        loop {
            let st = self.st();
            if self.runner.is_idle() || enough(&st) {
                return st;
            }
            drop(st);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The session state, for a worker thread (never the GTK main thread): the guard
    /// publishes what its holder changed when it is released.
    pub fn lock(&self) -> StateGuard<'_> {
        self.st()
    }

    /// Subscribe to the session's events (see [`crate::events`]).
    /// The subscriber receives the complete state at once (this guard is released mutably),
    /// then the changes.
    pub fn subscribe(&self) -> async_channel::Receiver<crate::events::Event> {
        let (tx, rx) = async_channel::unbounded();
        self.subscribe_with(tx);
        rx
    }

    /// The same, with a channel that somebody listens to already.
    pub fn subscribe_with(&self, tx: async_channel::Sender<crate::events::Event>) {
        let mut g = self.st();
        g.events.subscribe_with(tx);
        g.mark_published_stale();
    }

    /// The reply to a request, and what its session does then. One that fails in here, where
    /// nothing should, has a reply too, and the state can be used all the same
    /// ([`crate::events::StateGuard`]).
    pub fn dispatch(&self, line: &str) -> (Reply, After) {
        answered(|| self.play(line))
    }

    fn play(&self, line: &str) -> (Reply, After) {
        let r = match parse_request(line) {
            None => return (err("unknown_command", "empty request"), After::Continue),
            Some(Err(d)) => return (bad(d), After::Continue),
            Some(Ok(r)) => r,
        };
        let timeout = match r.opt("timeout") {
            None => 5.0,
            Some(s) => match ocaml::float_of_string_opt(s) {
                Some(t) if t > 0.0 => t,
                _ => {
                    return (
                        bad(format!(
                            "--timeout expects a positive number of seconds, got {}",
                            q(s)
                        )),
                        After::Continue,
                    )
                }
            },
        };
        let reply = match r.verb.as_str() {
            "status" => self.cmd_status(),
            "ls" => self.cmd_ls(r.opt("kind"), r.opt("can")),
            "can" => self.cmd_can(&r.arg(0)),
            "add" => {
                let extra: Vec<(String, String)> = r
                    .opts
                    .iter()
                    .filter(|(k, _)| k != "timeout" && k != "ports")
                    .cloned()
                    .collect();
                self.cmd_add(&r.arg(0), &r.arg(1), r.opt("ports"), extra)
            }
            "del" => self.cmd_del(&r.arg(0)),
            "get" => self.cmd_get(&r.arg(0), r.arg_opt(1)),
            "set" => self.cmd_set(&r.arg(0), &r.arg(1), &r.arg(2)),
            "rename" => self.cmd_set(&r.arg(0), "name", &r.arg(1)),
            "connect" => match r
                .opts
                .iter()
                .find(|(k, _)| k != "timeout" && k != "crossover")
            {
                Some((k, _)) => bad(format!(
                    "no option --{k} here; syntax: {}",
                    syntax_of("connect")
                )),
                None => self.cmd_connect(&r.arg(0), &r.arg(1), &r.arg(2), r.has("crossover")),
            },
            "rc-get" | "rc-set" => self.cmd_rc(&r),
            "ifconfig" | "defects" | "history" | "documents" => {
                self.cmd_treeview(&r.verb, r.arg_opt(0))
            }
            "ifconfig-set" | "defects-set" => match (r.has("restart"), r.has("no-restart")) {
                (true, true) => bad("--restart and --no-restart cannot be given together"),
                (a, b) => {
                    let restart = if a {
                        Some(true)
                    } else if b {
                        Some(false)
                    } else {
                        None
                    };
                    if r.verb == "defects-set" {
                        self.cmd_defects_set(&r.args, restart)
                    } else {
                        self.cmd_ifconfig_set(
                            &r.arg(0),
                            &r.arg(1),
                            &r.arg(2),
                            &r.arg_opt(3).unwrap_or_default(),
                            restart,
                        )
                    }
                }
            },
            "history-start" => self.cmd_history_start(&r.arg(0)),
            "history-del" => self.cmd_history_del(&r.arg(0), r.has("except")),
            "history-export" => self.cmd_history_export(&r.arg(0), &r.arg(1), r.has("force")),
            "history-set" => {
                self.cmd_history_set(&r.arg(0), &r.arg(1), &r.arg_opt(2).unwrap_or_default())
            }
            "open" => match r.arg(0) {
                f if f.is_empty() => bad("open expects a file name"),
                f => self.open(Path::new(&f)),
            },
            "new" | "close" => match (r.has("save"), r.has("no-save")) {
                (true, true) => bad("--save and --no-save cannot be given together"),
                (s, n) => {
                    let policy = if s {
                        Some(true)
                    } else if n {
                        Some(false)
                    } else {
                        None
                    };
                    if r.verb == "close" {
                        self.close(policy)
                    } else {
                        self.new_project(Path::new(&r.arg(0)), policy)
                    }
                }
            },
            "import-kathara" => match r.opts.iter().find(|(k, _)| {
                !["timeout", "force-lab", "force", "save", "no-save"].contains(&k.as_str())
            }) {
                Some((k, _)) => bad(format!(
                    "no option --{k} here; syntax: {}",
                    syntax_of("import-kathara")
                )),
                None => match (r.has("save"), r.has("no-save")) {
                    (true, true) => bad("--save and --no-save cannot be given together"),
                    (sv, ns) => self.cmd_import_kathara(
                        &r.arg(0),
                        &r.arg(1),
                        r.has("force-lab"),
                        r.has("force"),
                        (sv || ns).then_some(sv),
                    ),
                },
            },
            "save" => self.save(None, false),
            "save-as" => self.save_as(Path::new(&r.arg(0))),
            "notifications" => self.cmd_notifications(r.opt("since"), r.has("clear")),
            v if TRANSITIONS.contains(&v) => self.cmd_transition(v, &r.arg(0)),
            v if TRANSITIONS_ALL.contains(&v) => self.cmd_transition_all(v),
            "log" => match optional_choice(&r, "log", "file", "journal", &["timeout", "tail"]) {
                Err(d) => bad(d),
                Ok(file) => self.cmd_log(&r.arg(0), file, r.opt("tail")),
            },
            "switch-info" => {
                match optional_choice(&r, "switch-info", "table", "table", &["timeout"]) {
                    Err(d) => bad(d),
                    Ok(table) => self.cmd_switch_info(&r.arg(0), table),
                }
            }
            "report" => {
                let wait = if r.has("timeout") {
                    timeout
                } else {
                    DEFAULT_REPORT_TIMEOUT
                };
                self.cmd_report(&r.arg(0), wait)
            }
            "exec" => {
                let ct = if r.has("timeout") {
                    timeout
                } else {
                    DEFAULT_EXEC_TIMEOUT
                };
                match r.opts.iter().find(|(k, _)| k != "timeout") {
                    Some((k, _)) => bad(format!(
                        "no option --{k} here: exec takes only --timeout=<s>. An option meant for the command itself must come after a bare --, as in `exec {} -- ls --all'; without it, this channel would take --{k} for its own and run a mutilated command",
                        r.arg(0)
                    )),
                    None => self.cmd_exec(&r.arg(0), &r.arg_opt(1).unwrap_or_default(), ct),
                }
            }
            "wait" | "wait-all" => {
                let wt = if r.has("timeout") {
                    timeout
                } else {
                    DEFAULT_WAIT_TIMEOUT
                };
                let state = r.opt("state").map(String::from);
                let ready = r.has("ready");
                match (r.verb.as_str(), &state, ready) {
                    (_, Some(_), true) => bad("--state and --ready cannot be given together: the first waits for the state Marionnet knows, the second for the signal the guest writes in its hostfs directory"),
                    ("wait-all", _, true) => bad("--ready applies to one component at a time: wait <component> --ready"),
                    ("wait", None, false) => bad(format!("wait expects --state or --ready — usage: {}", syntax_of("wait"))),
                    ("wait", _, true) => self.cmd_wait_ready(&r.arg(0), wt),
                    ("wait", _, false) => self.cmd_wait(&r.arg(0), state, wt),
                    _ => self.cmd_wait_all(state, wt),
                }
            }
            "help" => cmd_help(r.arg_opt(0)),
            "quit" => {
                if let Some(r) = self.exam_refusal_of_quit() {
                    return (r, After::Continue);
                }
                return (
                    ok(fields!["quitting" => J::B(true), "pid" => J::I(std::process::id() as i64)]),
                    After::Quit,
                );
            }
            v => unknown_command(v),
        };
        (reply, After::Continue)
    }

    // ---- status, listings -----------------------------------------------------------

    fn cmd_status(&self) -> Reply {
        let st = self.st();
        ok(fields![
            "active" => J::B(st.active()),
            "file" => jopt(st.filename.as_ref().map(|f| f.display().to_string())),
            "runnable" => J::B(st.runnable()),
            "saved" => J::B(st.saved()),
            "nodes" => J::I(st.net.nodes.len() as i64),
            "exam" => J::B(crate::config::options().exam),
            "pid" => J::I(std::process::id() as i64),
        ])
    }

    fn cmd_ls(&self, kind: Option<&str>, can: Option<&str>) -> Reply {
        if let Some(a) = can {
            if !KNOWN_ACTIONS.contains(&a) {
                return err(
                    "unknown_can",
                    format!(
                        "no such action {} (expected one of: {})",
                        q(a),
                        KNOWN_ACTIONS.join(", ")
                    ),
                );
            }
        }
        let st = self.st();
        let es: Vec<Elig> = st
            .net
            .nodes
            .iter()
            .map(|n| elig_node(&st.net, n))
            .filter(|e| kind.map(|k| e.kind == k).unwrap_or(true))
            .filter(|e| can.map(|a| e.allowed().contains(&a)).unwrap_or(true))
            .collect();
        ok(fields![
            "count" => J::I(es.len() as i64),
            "nodes" => J::L(es.iter().map(|e| J::O(fields![
                "name" => js(&e.name), "kind" => js(e.kind), "state" => js(e.state)
            ])).collect()),
        ])
    }

    fn cmd_can(&self, name: &str) -> Reply {
        let st = self.st();
        let es: Vec<Elig> = st
            .net
            .nodes
            .iter()
            .map(|n| elig_node(&st.net, n))
            .chain(st.net.cables.iter().map(elig_cable))
            .collect();
        if name.is_empty() {
            return ok(fields![
                "count" => J::I(es.len() as i64),
                "components" => J::L(es.iter().map(|e| J::O(e.fields())).collect()),
            ]);
        }
        match es.iter().find(|e| e.name == name) {
            Some(e) => ok(e.fields()),
            None => err("unknown_node", format!("no component named {}", q(name))),
        }
    }

    // ---- components ------------------------------------------------------------------

    fn cmd_get(&self, name: &str, field: Option<String>) -> Reply {
        let st = self.st();
        if !st.active() {
            return no_project();
        }
        let Some((kind, fields)) = st.net.fields_of(name) else {
            return unknown_node(name);
        };
        match field {
            None => co_read(name, &kind, &fields),
            Some(f) => match fields.iter().find(|(k, _)| *k == f) {
                Some((k, v)) => co_read(name, &kind, &[(k.clone(), v.clone())]),
                None => bad(format!(
                    "no field {} on {} (kind {kind}); known fields: {}",
                    q(&f),
                    q(name),
                    field_names(&fields)
                )),
            },
        }
    }

    /// `set` without the request line: any value, the empty one and spaces included (a
    /// front-end's field), with the same validation and the same answers.
    pub fn set_field(&self, name: &str, field: &str, value: &str) -> Reply {
        self.change(name, field, value, false)
    }

    /// The same, by the hand of a person: as in the dialog of the original, another distribution
    /// brings the memory that it suggests, if the machine has less (it is among what is
    /// `adjusted`). Who sets it in a script has the memory written there, in the original too.
    pub fn set_by_hand(&self, name: &str, field: &str, value: &str) -> Reply {
        self.change(name, field, value, true)
    }

    fn cmd_set(&self, name: &str, field: &str, value: &str) -> Reply {
        self.change(name, field, value, false)
    }

    fn change(&self, name: &str, field: &str, value: &str, by_hand: bool) -> Reply {
        let mut st = up_to_date(self.st());
        if !st.active() {
            return no_project();
        }
        let Some((kind, fields)) = st.net.fields_of(name) else {
            return unknown_node(name);
        };
        let Some(old) = fields
            .iter()
            .find(|(k, _)| k == field)
            .map(|(_, v)| v.clone())
        else {
            return bad(format!(
                "no field {} on {} (kind {kind}); known fields: {}",
                q(field),
                q(name),
                field_names(&fields)
            ));
        };
        if rc_file_fields(&fields).iter().any(|f| f == field) {
            return bad(format!("the field {} names the file holding a startup configuration: writing it would replace the script by the content of another file. The script itself is written by rc-set; the neighbouring booleans (_active…) are ordinary fields", q(field)));
        }
        if let Some(r) = forbidden_unless_modifiable(&st, name, "modified") {
            return r;
        }
        let node = st.net.node_index(name);
        if field == "name" || field == "port_no" {
            let Some(i) = node else {
                return bad("a cable is not renamed in place: the GUI destroys it and creates it again (cable.ml:158-176). Use del + connect (§ 4.5)");
            };
            return set_structural(&mut st, i, &kind, field, value, &old);
        }
        let refusal = match (node, field) {
            (Some(i), "kernel") => unsupported_kernel(&st.net, i, value),
            (Some(i), "distrib") => {
                unknown_distrib(&st.net, i, value).or_else(|| variant_lost(&st.net, i, value))
            }
            (Some(i), "variant") => unknown_variant(&st.net, i, value),
            _ => None,
        };
        if let Some(d) = refusal {
            return bad(d);
        }
        let r = match node {
            Some(i) => st.net.eval_node_attr(i, field, value),
            None => {
                let c = st.net.cable_index(name).unwrap_or(0);
                st.net.eval_cable_attr(c, field, value)
            }
        };
        st.changed();
        if let Err(e) = r {
            return bad(format!(
                "the model refused {} = {}: {e}",
                q(field),
                q(value)
            ));
        }
        let mut adjusted = vec![];
        if field == "distrib" {
            if let Some(i) = node {
                adjusted = st.net.adjust_kernel_after_distrib_change(i);
                if by_hand {
                    adjusted.extend(st.net.raise_memory_to_distrib(i));
                }
            }
        }
        let new_name = if field == "name" { value } else { name };
        let now = st
            .net
            .fields_of(new_name)
            .and_then(|(_, fs)| fs.into_iter().find(|(k, _)| k == field).map(|(_, v)| v))
            .unwrap_or_else(|| old.clone());
        co_set(name, &kind, field, &old, &now, adjusted)
    }

    fn cmd_del(&self, name: &str) -> Reply {
        let mut st = self.st();
        if !st.active() {
            return no_project();
        }
        let Some((kind, _)) = st.net.fields_of(name) else {
            return unknown_node(name);
        };
        if let Some(i) = st.net.node_index(name) {
            let n = &st.net.nodes[i];
            let has_left_traces = st.net.has_run(n);
            if !crate::config::options().delete_allowed() && has_left_traces && n.state.can_modify()
            {
                return err(
                    "forbidden_in_exam_mode",
                    format!("{} has already run: removing it in exam mode would throw away its disk states, its hostfs and its journals. Restart Marionnet with --exam-allow-delete to allow it.", q(name)),
                );
            }
        }
        if let Some(r) = forbidden_unless_modifiable(&st, name, "deleted") {
            return r;
        }
        let doomed = if st.net.node_index(name).is_some() {
            st.net.cables_of(name)
        } else {
            vec![]
        };
        if st.net.node_index(name).is_some() {
            life::destroy_node(&mut st, name);
            for c in &doomed {
                life::destroy_cable(&mut st, c);
            }
            st.net.destroy_node(name);
        } else {
            life::destroy_cable(&mut st, name);
            st.net.destroy_cable(name);
        }
        st.changed();
        ok(fields![
            "component" => js(name),
            "kind" => js(kind),
            "deleted" => J::B(true),
            "cables_destroyed" => jlist_str(&doomed),
        ])
    }

    fn cmd_add(
        &self,
        kind: &str,
        name: &str,
        ports: Option<&str>,
        extra: Vec<(String, String)>,
    ) -> Reply {
        let ports = match ports {
            None => None,
            Some(s) => match ocaml::int_of_string_opt(s) {
                Some(n) if n >= 0 => Some(n),
                _ => {
                    return bad(format!(
                        "--ports expects a non-negative integer, got {}",
                        q(s)
                    ))
                }
            },
        };
        let mut st = up_to_date(self.st());
        if !st.active() {
            return no_project();
        }
        if st.net.name_exists(name) {
            return bad(format!(
                "the name {} is already used in this network",
                q(name)
            ));
        }
        let k = match kind {
            "cable" => return bad(
                "a cable is created by the connect command, which needs its two endpoints (§ 4.5)",
            ),
            _ => match Kind::of_name(kind) {
                Some(k) => k,
                None => {
                    return bad(format!(
                        "no such kind {}; known kinds: {}",
                        q(kind),
                        KNOWN_KINDS.join(", ")
                    ))
                }
            },
        };
        let (min, max, _) = k.port_bounds();
        if k == Kind::Cloud {
            if ports.is_some() {
                return bad(format!(
                    "a {kind} has a fixed number of ports: --ports does not apply"
                ));
            }
        } else if let Some(n) = ports {
            if n > max {
                return bad(format!("a {kind} cannot have more than {max} ports"));
            }
            if n < min {
                return bad(format!("a {kind} cannot have fewer than {min} port(s): this is the minimum of this kind of component"));
            }
        }
        if !st.loaded() {
            return bad(format!("creating {} failed: {NOT_LOADED}", q(name)));
        }
        st.changed();
        if let Err(e) = st.net.new_node(k, name, ports) {
            if st.net.node_index(name).is_some() {
                st.net.destroy_node(name);
            }
            return bad(format!("creating {} failed: {e}", q(name)));
        }
        let fields = st.net.fields_of(name).map(|(_, f)| f).unwrap_or_default();
        let rollback = |st: &mut State, d: String| -> Reply {
            st.net.destroy_node(name);
            bad(d)
        };
        let (distrib, others): (Vec<_>, Vec<_>) =
            extra.into_iter().partition(|(k, _)| k == "distrib");
        let extra_sorted: Vec<(String, String)> = distrib.into_iter().chain(others).collect();
        let memory_given = extra_sorted.iter().any(|(k, _)| k == "memory");
        for (k2, v) in &extra_sorted {
            if !fields.iter().any(|(f, _)| f == k2) {
                return rollback(
                    &mut st,
                    format!(
                        "no field {} on a {kind}; known fields: {}",
                        q(k2),
                        field_names(&fields)
                    ),
                );
            }
            if k2 == "name" || k2 == "port_no" {
                return rollback(&mut st, format!("the field {} cannot be set here: the name is the second argument of add, and the number of ports is --ports", q(k2)));
            }
            if rc_file_fields(&fields).contains(k2) {
                return rollback(&mut st, format!("the field {} names the file holding a startup configuration; the script itself is written by rc-set", q(k2)));
            }
            let i = st.net.node_index(name).unwrap_or(0);
            let refusal = match k2.as_str() {
                "kernel" => unsupported_kernel(&st.net, i, v),
                "distrib" => unknown_distrib(&st.net, i, v),
                "variant" => unknown_variant(&st.net, i, v),
                _ => None,
            };
            if let Some(d) = refusal {
                return rollback(&mut st, d);
            }
            if let Err(e) = st.net.eval_node_attr(i, k2, v) {
                return rollback(
                    &mut st,
                    format!("the model refused {} = {}: {e}", q(k2), q(v)),
                );
            }
        }
        if let Some(i) = st.net.node_index(name) {
            st.net.adjust_kernel_after_distrib_change(i);
            if !memory_given {
                st.net.adjust_memory_to_distrib(i);
            }
        }
        let fields = st.net.fields_of(name).map(|(_, f)| f).unwrap_or_default();
        ok(fields![
            "component" => js(name),
            "kind" => js(kind),
            "added" => J::B(true),
            "fields" => jfields(&fields),
            "omitted" => J::L(vec![]),
        ])
    }

    fn cmd_connect(&self, name: &str, left: &str, right: &str, crossover: bool) -> Reply {
        let endpoint = |s: &str| -> Result<(String, String), String> {
            let malformed = || {
                format!(
                    "{} is not an endpoint: expected <node>:<port>, as in m1:eth0",
                    q(s)
                )
            };
            let i = s.find(':').ok_or_else(malformed)?;
            let (n, p) = (&s[..i], &s[i + 1..]);
            if n.is_empty() || p.is_empty() {
                return Err(malformed());
            }
            Ok((n.to_string(), p.to_string()))
        };
        let l = match endpoint(left) {
            Ok(x) => x,
            Err(d) => return bad(d),
        };
        let r = match endpoint(right) {
            Ok(x) => x,
            Err(d) => return bad(d),
        };
        let mut st = self.st();
        if !st.active() {
            return no_project();
        }
        if !ocaml::identifierp(name, false) {
            return bad(format!("{} is not a well-formed name: admissible characters are letters, digits and underscores", q(name)));
        }
        if st.net.name_exists(name) {
            return bad(format!(
                "the name {} is already used in this network",
                q(name)
            ));
        }
        for (node, port) in [&l, &r] {
            let Some(i) = st.net.node_index(node) else {
                return bad(format!("no node named {} in this network", q(node)));
            };
            let n = &st.net.nodes[i];
            let ports = st.net.user_port_names(n);
            let free = st.net.free_user_port_names(n);
            if !ports.contains(port) {
                return bad(format!(
                    "node {} has no port {}; its ports are: {}",
                    q(node),
                    q(port),
                    ports.join(", ")
                ));
            }
            if !free.contains(port) {
                return bad(format!(
                    "port {node}:{port} is already taken by a cable; free ports of {}: {}",
                    q(node),
                    if free.is_empty() {
                        "none".to_string()
                    } else {
                        free.join(", ")
                    }
                ));
            }
        }
        if l == r {
            return bad(format!("a cable cannot have both ends on {}:{}", l.0, l.1));
        }
        st.changed();
        match st
            .net
            .new_cable(name, crossover, (&l.0, &l.1), (&r.0, &r.1))
        {
            Err(e) => bad(format!("connecting {} failed: {e}", q(name))),
            Ok(c) => {
                if st.net.cables[c].alive == 3 {
                    life::startup_cable(&mut st, name);
                }
                let correct = st.net.cable_is_correct(&st.net.cables[c]);
                let fields = st.net.fields_of(name).map(|(_, f)| f).unwrap_or_default();
                ok(fields![
                    "component" => js(name),
                    "kind" => js("cable"),
                    "added" => J::B(true),
                    "fields" => jfields(&fields),
                    "omitted" => J::L(vec![]),
                    "correct" => J::B(correct),
                ])
            }
        }
    }

    /// A cable under another name or of the other kind: what the dialog of the original does by
    /// making a new cable (`cable.ml`, `Update.reaction`), and the channel with `del` and
    /// `connect`. Here its label, its defects and its place among the others stay, and a cable
    /// that is unplugged stays so.
    pub fn remake_cable(&self, name: &str, new: &str, crossover: bool) -> Reply {
        let mut st = self.st();
        if !st.active() {
            return no_project();
        }
        let Some(i) = st.net.cable_index(name) else {
            return unknown_node(name);
        };
        if new != name && !ocaml::identifierp(new, false) {
            return bad(format!("{} is not a well-formed name: admissible characters are letters, digits and underscores", q(new)));
        }
        if new != name && st.net.name_exists(new) {
            return bad(format!(
                "the name {} is already used in this network",
                q(new)
            ));
        }
        life::destroy_cable(&mut st, name);
        // (it is the same cable: what is to plug it in again after a change still finds it)
        let c = &mut st.net.cables[i];
        c.name = new.to_string();
        c.ctor_name = new.to_string();
        c.crossover = crossover;
        let runs = c.alive == 3;
        st.net.defects.rename_root(name, new);
        if let Some(row) = st.net.defects.root_mut(new) {
            row.set("Type", Item::Icon(cable_icon(crossover).into()));
        }
        if runs {
            life::startup_cable(&mut st, new);
        }
        st.changed();
        ok(fields!["component" => js(new), "kind" => js("cable")])
    }

    // ---- startup configurations --------------------------------------------------------

    fn cmd_rc(&self, r: &Request) -> Reply {
        let is_get = r.verb == "rc-get";
        let allowed: &[&str] = if is_get {
            &["timeout", "field"]
        } else {
            &[
                "timeout",
                "field",
                "from",
                "enable",
                "disable",
                "select",
                "unselect",
                "terminal",
                "no-terminal",
            ]
        };
        let field = match (r.opt("field"), if is_get { r.arg_opt(1) } else { None }) {
            (Some(_), Some(_)) => {
                return bad(
                    "the field is given twice (positional argument and --field): give it once",
                )
            }
            (Some(f), None) => Some(f.to_string()),
            (None, f) => f,
        };
        if let Some((k, _)) = r.opts.iter().find(|(k, _)| !allowed.contains(&k.as_str())) {
            return bad(format!(
                "no option --{k} here{}; syntax: {}",
                if is_get {
                    ""
                } else {
                    " (a one-line content cannot hold a word starting with --: use --from=<file>)"
                },
                syntax_of(&r.verb)
            ));
        }
        if is_get {
            return self.cmd_rc_get(&r.arg(0), field);
        }
        let flag = |yes: &str, no: &str| match (r.has(yes), r.has(no)) {
            (true, true) => Err(format!("--{yes} and --{no} cannot be given together")),
            (true, false) => Ok(Some(true)),
            (false, true) => Ok(Some(false)),
            (false, false) => Ok(None),
        };
        let (enable, select, terminal) = match (
            flag("enable", "disable"),
            flag("select", "unselect"),
            flag("terminal", "no-terminal"),
        ) {
            (Err(d), _, _) | (_, Err(d), _) | (_, _, Err(d)) => return bad(d),
            (Ok(a), Ok(b), Ok(c)) => (a, b, c),
        };
        self.cmd_rc_set(
            &r.arg(0),
            field,
            r.opt("from"),
            r.arg_opt(1),
            enable,
            select,
            terminal,
        )
    }

    fn cmd_rc_get(&self, name: &str, field: Option<String>) -> Reply {
        let st = self.st();
        if !st.active() {
            return no_project();
        }
        let Some((kind, fields)) = st.net.fields_of(name) else {
            return unknown_node(name);
        };
        let target = match rc_target_of(&kind, name, field.as_deref(), &fields) {
            Ok(t) => t,
            Err(d) => return bad(d),
        };
        let contents = rc_contents_of(&st.net, name);
        let ((enabled, content), service) = rc_state_of(&target, &contents, &fields);
        let mut f = fields![
            "component" => js(name),
            "kind" => js(&kind),
            "field" => js(&target.public),
            "enabled" => J::B(enabled),
            "content" => js(&content),
            "bytes" => J::I(ocaml::bytes_of_str(&content).len() as i64),
        ];
        f.extend(rc_service_fields(None, service));
        f.extend(fields![
            "available" => jlist_str(&rc_targets(&fields).iter().map(|t| t.public.clone()).collect::<Vec<_>>()),
            "hostfs" => jopt(hostfs_of(&st.net, name)),
        ]);
        ok(f)
    }

    /// `rc-set <component> --field=<field> --from=<file> --enable|--disable`, for a script that
    /// is in no file (`field`: `None`, the only one).
    pub fn write_script(
        &self,
        component: &str,
        field: Option<&str>,
        script: String,
        enabled: bool,
    ) -> Reply {
        let field = field.map(String::from);
        self.cmd_rc_set(
            component,
            field,
            None,
            Some(script),
            Some(enabled),
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn cmd_rc_set(
        &self,
        name: &str,
        field: Option<String>,
        from: Option<&str>,
        inline: Option<String>,
        enable: Option<bool>,
        select: Option<bool>,
        terminal: Option<bool>,
    ) -> Reply {
        let asked: Result<Option<String>, String> = match (from, &inline) {
            (Some(_), Some(_)) => {
                Err("--from=<file> and an inline content cannot be given together".into())
            }
            (Some(p), None) => rc_content_of_file(p).map(Some),
            (None, Some(s)) => Ok(Some(s.clone())),
            (None, None) => Ok(None),
        };
        let asked = asked.and_then(|c| match c {
            None if enable.is_none() && select.is_none() && terminal.is_none() => Err("nothing to do: give a content (--from=<file> or an inline one) or a flag (--enable|--disable, --select|--unselect, --terminal|--no-terminal)".to_string()),
            None => Ok(None),
            Some(c) => {
                if ocaml::is_valid_utf8(&c) {
                    Ok(Some(c))
                } else {
                    Err("the content is not valid UTF-8: this channel answers in JSON, and rc-get could not serve it back on a line".to_string())
                }
            }
        });
        let content = match asked {
            Ok(c) => c,
            Err(d) => return bad(d),
        };
        let mut st = self.st();
        if !st.active() {
            return no_project();
        }
        let Some((kind, fields)) = st.net.fields_of(name) else {
            return unknown_node(name);
        };
        let target = match rc_target_of(&kind, name, field.as_deref(), &fields) {
            Ok(t) => t,
            Err(d) => return bad(d),
        };
        let contents = rc_contents_of(&st.net, name);
        let before = rc_state_of(&target, &contents, &fields);
        if !target.service && (select.is_some() || terminal.is_some()) {
            return bad(format!("--select/--unselect and --terminal/--no-terminal apply to a service startup configuration (a Quagga tab of a router); {} is a plain one", q(&target.public)));
        }
        if let Some(r) = forbidden_unless_modifiable(&st, name, "modified") {
            return r;
        }
        let ((was_enabled, was_content), before_service) = before.clone();
        let new_content = content.clone().unwrap_or_else(|| was_content.clone());
        let new_enabled = enable.unwrap_or(if content.is_some() { true } else { was_enabled });
        let after_service = before_service.map(|(s, t)| {
            (
                select.unwrap_or(if content.is_some() { true } else { s }),
                terminal.unwrap_or(t),
            )
        });
        let mut writes: Vec<(String, String)> = vec![];
        let flag = |w: &mut Vec<(String, String)>, suffix: &str, was: bool, now: bool| {
            if was != now {
                w.push((
                    format!("{}{suffix}", target.stem),
                    ocaml::string_of_bool(now),
                ));
            }
        };
        flag(&mut writes, "_active", was_enabled, new_enabled);
        if let (Some((bs, bt)), Some((a_s, a_t))) = (before_service, after_service) {
            flag(&mut writes, "_selected", bs, a_s);
            flag(&mut writes, "_terminal", bt, a_t);
        }
        let content_write = if new_content == was_content {
            None
        } else {
            rc_basename(&target, &fields)
        };
        let hostfs = hostfs_of(&st.net, name);
        if writes.is_empty() && content_write.is_none() {
            return co_rc_set(name, &kind, &target.public, &before, &before, hostfs);
        }
        let i = st.net.node_index(name);
        let mut failure: Option<Exn> = None;
        if let Some(i) = i {
            for (k, v) in &writes {
                if let Err(e) = st.net.eval_node_attr(i, k, v) {
                    failure = Some(e);
                    break;
                }
            }
            if failure.is_none() {
                if let Some(b) = &content_write {
                    if !set_rc_content(&mut st.net, i, b, &new_content) {
                        failure = Some(Exn::Failure(format!(
                            "the component does not own the file {} the forest attributes to it",
                            q(b)
                        )));
                    }
                }
            }
        }
        st.changed();
        if let Some(e) = failure {
            return bad(format!(
                "the model refused the startup configuration {}: {e}",
                q(&target.public)
            ));
        }
        let (_, fields2) = st.net.fields_of(name).unwrap_or_default();
        let contents2 = rc_contents_of(&st.net, name);
        let after = rc_state_of(&target, &contents2, &fields2);
        co_rc_set(name, &kind, &target.public, &before, &after, hostfs)
    }

    // ---- treeviews ---------------------------------------------------------------------

    fn cmd_treeview(&self, which: &str, name: Option<String>) -> Reply {
        let st = self.st();
        if !st.active() {
            return no_project();
        }
        let tv = treeview_of(&st.net, which);
        let headers = tv.visible_headers();
        let slugs: Vec<String> = tv
            .editable_headers()
            .iter()
            .map(|h| slug_of_header(h))
            .collect();
        let roots: Vec<&Row> = match &name {
            None => tv.rows.iter().collect(),
            Some(w) => {
                let kept: Vec<&Row> = tv
                    .rows
                    .iter()
                    .filter(|r| r.name() == Some(w.as_str()))
                    .collect();
                if kept.is_empty() {
                    let mut names: Vec<String> = tv
                        .rows
                        .iter()
                        .filter_map(|r| r.name().map(String::from))
                        .collect();
                    names.sort();
                    names.dedup();
                    return err(
                        "unknown_node",
                        format!(
                            "no row named {} in the {which} treeview; known: {}",
                            q(w),
                            names.join(", ")
                        ),
                    );
                }
                kept
            }
        };
        ok(fields![
            "treeview" => js(which),
            "columns" => jlist_str(&headers),
            "slugs" => jlist_str(&slugs),
            "count" => J::I(roots.len() as i64),
            "rows" => J::L(roots.iter().map(|r| json_of_row(r, &headers)).collect()),
        ])
    }

    fn cmd_ifconfig_set(
        &self,
        node: &str,
        port: &str,
        field: &str,
        value: &str,
        restart: Option<bool>,
    ) -> Reply {
        let mut st = self.st();
        if !st.active() {
            return no_project();
        }
        let tv = &st.net.ifconfig;
        let Some(dev) = tv.root(node) else {
            let mut names: Vec<String> = tv
                .rows
                .iter()
                .filter_map(|r| r.name().map(String::from))
                .collect();
            names.sort();
            names.dedup();
            return err(
                "unknown_node",
                format!(
                    "no row named {} in the ifconfig treeview; addressable components: {}",
                    q(node),
                    names.join(", ")
                ),
            );
        };
        let Some(port_row) = dev
            .children
            .iter()
            .find(|r| r.name() == Some(port))
            .cloned()
        else {
            let names: Vec<String> = dev
                .children
                .iter()
                .filter_map(|r| r.name().map(String::from))
                .collect();
            return err(
                "unknown_port",
                format!(
                    "{} has no port named {}; its ports are: {}",
                    q(node),
                    q(port),
                    names.join(", ")
                ),
            );
        };
        let headers = tv.editable_headers();
        let Some(header) = headers.iter().find(|h| slug_of_header(h) == field).copied() else {
            let slugs: Vec<String> = headers.iter().map(|h| slug_of_header(h)).collect();
            return err(
                "unknown_field",
                format!(
                    "no writable field {} in ifconfig; writable fields: {}",
                    q(field),
                    slugs.join(", ")
                ),
            );
        };
        let old = port_row.str(header);
        if value == old {
            return if_written(node, port, header, &old, &old, false);
        }
        let mut new_row = port_row.clone();
        new_row.set(header, Item::Str(value.into()));
        if let Some(v) = tv.constraints_verdict(&new_row) {
            return verdict_reply(v, value);
        }
        // a row without its component (an orphan) has nothing to restart
        let running = running_state(&st.net, node);
        if let (Some(s), None) = (running, restart) {
            return restart_choice_required(node, s);
        }
        st.net
            .ifconfig
            .set_field(&port_row.id, header, Item::Str(value.into()));
        st.changed();
        let restarted = running.is_some() && restart == Some(true);
        if restarted {
            life::gracefully_restart(&st, node);
        }
        let written = st.net.ifconfig.field(&port_row.id, header);
        if_written(node, port, header, &old, &written, restarted)
    }

    fn cmd_defects_set(&self, args: &[String], restart: Option<bool>) -> Reply {
        let target = args.first().cloned().unwrap_or_default();
        let mut st = self.st();
        if !st.active() {
            return no_project();
        }
        let tv = &st.net.defects;
        let Some(root) = tv.root(&target).cloned() else {
            let mut names: Vec<String> = tv
                .rows
                .iter()
                .filter_map(|r| r.name().map(String::from))
                .collect();
            names.sort();
            names.dedup();
            return err(
                "unknown_target",
                format!(
                    "no row named {} in the defects treeview; known: {}",
                    q(&target),
                    names.join(", ")
                ),
            );
        };
        let is_cable = matches!(
            root.icon("Type").as_str(),
            "straight-cable" | "crossover-cable"
        );
        let shape: Result<(Option<String>, String, String, String), String> = match (is_cable, args.len()) {
            (true, 3) => Ok((None, args[1].clone(), args[2].clone(), String::new())),
            (true, 4) => Ok((None, args[1].clone(), args[2].clone(), args[3].clone())),
            (true, _) => Err(format!("{} is a cable, whose entry has no ports — usage: defects-set <cable> <leftward|rightward> <field> [<value>]", q(&target))),
            (false, 4) => Ok((Some(args[1].clone()), args[2].clone(), args[3].clone(), String::new())),
            (false, 5) => Ok((Some(args[1].clone()), args[2].clone(), args[3].clone(), args[4].clone())),
            (false, _) => Err(format!("{} is a node, whose entry has one level per port — usage: defects-set <node> <port> <inward|outward> <field> [<value>] [--restart|--no-restart]", q(&target))),
        };
        let (port, direction, field, value) = match shape {
            Err(d) => return bad(d),
            Ok(_) if is_cable && restart.is_some() => {
                return bad(format!("{} is a cable: it is reconnected right away, as the GUI does, so neither --restart nor --no-restart applies here", q(&target)))
            }
            Ok(s) => s,
        };
        let directions: Vec<Row> = match &port {
            None => root.children.clone(),
            Some(p) => match root.children.iter().find(|r| r.name() == Some(p.as_str())) {
                None => {
                    let names: Vec<String> = root
                        .children
                        .iter()
                        .filter_map(|r| r.name().map(String::from))
                        .collect();
                    return err(
                        "unknown_port",
                        format!(
                            "{} has no port named {}; its ports are: {}",
                            q(&target),
                            q(p),
                            names.join(", ")
                        ),
                    );
                }
                Some(pr) => pr.children.clone(),
            },
        };
        let Some(drow) = directions
            .iter()
            .find(|r| r.icon("Type") == direction)
            .cloned()
        else {
            let names: Vec<String> = directions.iter().map(|r| r.icon("Type")).collect();
            return err(
                "unknown_direction",
                format!("no such direction here; available: {}", names.join(", ")),
            );
        };
        let headers = tv.editable_headers();
        let Some(header) = headers.iter().find(|h| slug_of_header(h) == field).copied() else {
            let slugs: Vec<String> = headers.iter().map(|h| slug_of_header(h)).collect();
            return err(
                "unknown_field",
                format!(
                    "no writable field in defects; writable fields: {}",
                    slugs.join(", ")
                ),
            );
        };
        let old = drow.str(header);
        let applied_key = if is_cable { "reconnected" } else { "restarted" };
        let written = |new: &str, adjusted: J, warning: J, applied: bool| {
            ok(fields![
                "target" => js(&target),
                "port" => jopt(port.clone()),
                "direction" => js(&direction),
                "field" => js(header),
                "old" => js(&old),
                "new" => js(new),
                "changed" => J::B(old != new),
                "adjusted" => adjusted,
                "warning" => warning,
                applied_key => J::B(applied),
            ])
        };
        if value == old {
            return written(&old, J::Null, J::Null, false);
        }
        let mut new_row = drow.clone();
        new_row.set(header, Item::Str(value.clone()));
        if let Some(v) = tv.constraints_verdict(&new_row) {
            return verdict_reply(v, &value);
        }
        let running = running_state(&st.net, &target).filter(|_| !is_cable);
        if let (Some(s), None) = (running, restart) {
            return restart_choice_required(&target, s);
        }
        st.net
            .defects
            .set_field(&drow.id, header, Item::Str(value.clone()));
        let (adjusted, warning) =
            defects_edit_side_effects(&mut st.net.defects, &drow.id, header, &value);
        st.changed();
        let applied = if is_cable {
            let cable = st.net.cable_index(&target).map(|c| &mut st.net.cables[c]);
            match cable.filter(|c| c.is_connected()) {
                Some(c) if c.reconnection_in_flight() => {
                    // it may have been started again already, with the value of before
                    let id = c.id;
                    life::enqueue(&st, life::task_of(id, life::renew_cable));
                    false
                }
                Some(c) => {
                    c.reconnect_at = Some(now() + RECONNECTION_DELAY);
                    let id = c.id;
                    life::enqueue(&st, life::task_of(id, life::disconnect_cable));
                    life::enqueue(&st, life::task_of(id, life::connect_cable));
                    true
                }
                None => false,
            }
        } else if running.is_some() && restart == Some(true) {
            life::gracefully_restart(&st, &target);
            true
        } else {
            false
        };
        let now_v = st.net.defects.field(&drow.id, header);
        let adjusted = match adjusted {
            None => J::Null,
            Some((h, _)) => J::O(fields![
                "field" => js(slug_of_header(&h)),
                "new" => js(st.net.defects.field(&drow.id, &h)),
            ]),
        };
        written(&now_v, adjusted, jopt(warning), applied)
    }

    // ---- history -----------------------------------------------------------------------

    fn history_row(&self, st: &State, cow: &str) -> Result<(String, String), Reply> {
        if !st.active() {
            return Err(no_project());
        }
        let base = Path::new(cow)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let rows: Vec<&Row> = st
            .net
            .history
            .all_rows()
            .into_iter()
            .filter(|r| r.str("File name") == base)
            .collect();
        match rows.as_slice() {
            [r] => Ok((r.id.clone(), r.name().unwrap_or("").to_string())),
            _ => {
                let mut files: Vec<String> = st
                    .net
                    .history
                    .all_rows()
                    .iter()
                    .map(|r| r.str("File name"))
                    .collect();
                files.sort();
                files.dedup();
                Err(err("unknown_state", format!("no state {} in the history treeview; a state is named by its cow file, and these exist: {}", q(cow), files.join(", "))))
            }
        }
    }

    fn cmd_history_start(&self, cow: &str) -> Reply {
        let mut st = self.st();
        let (id, name) = match self.history_row(&st, cow) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let Some(i) = st.net.node_index(&name) else {
            return err(
                "unknown_node",
                format!(
                    "the history row belongs to {}, which is not in the network",
                    q(&name)
                ),
            );
        };
        let s = st.net.nodes[i].state;
        if !s.can_startup() {
            return err(
                "forbidden_transition",
                format!(
                    "{} is {}: the GUI greys out \"Start in this state\" here",
                    q(&name),
                    s.script_name()
                ),
            );
        }
        // `startup_in_state`: the new state is a child of this one (whose date the oracle makes
        // the last one of all until then)
        life::enqueue(&st, life::task(|st| st.net.start_from = Some(id)));
        life::enqueue(&st, life::start_task(st.net.nodes[i].id));
        life::enqueue(&st, life::task(|st| st.net.start_from = None));
        st.changed();
        ok(fields![
            "node" => js(&name),
            "state" => js(cow),
            "accepted" => J::B(true),
        ])
    }

    fn cmd_history_del(&self, cow: &str, except: bool) -> Reply {
        let mut st = self.st();
        let (id, name) = match self.history_row(&st, cow) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let count = st.net.history_row_ids_of(&name).len();
        if count <= 1 {
            return err(
                "forbidden_transition",
                format!(
                    "{} has a single state: the GUI does not offer to delete it either",
                    q(&name)
                ),
            );
        }
        let before: Vec<String> = all_cows(&st.net.history);
        remove_history_state(&mut st.net, &id, &name, except);
        let after = all_cows(&st.net.history);
        st.changed();
        let removed: Vec<String> = before.into_iter().filter(|f| !after.contains(f)).collect();
        ok(fields![
            "node" => js(&name),
            "removed" => jlist_str(&removed),
            "count" => J::I(removed.len() as i64),
        ])
    }

    fn cmd_history_export(&self, cow: &str, variant: &str, force: bool) -> Reply {
        let mut st = self.st();
        let (id, name) = match self.history_row(&st, cow) {
            Ok(x) => x,
            Err(r) => return r,
        };
        if !ocaml::identifierp(variant, true) {
            return err("constraint_violated", format!("{} is not a variant name: it must begin with a letter and hold only letters, digits, dashes and underscores (the GUI dialog refuses it too)", q(variant)));
        }
        if st.net.node_index(&name).is_none() {
            return err(
                "unknown_node",
                format!(
                    "the history row belongs to {}, which is not in the network",
                    q(&name)
                ),
            );
        }
        if let Some(s) = running_state(&st.net, &name) {
            return err(
                "forbidden_transition",
                format!("{} is {}: the GUI refuses to export the state of a running device (\"You have to shut it down first\") \u{2014} its cow file is a filesystem nobody unmounted", q(&name), s.script_name()),
            );
        }
        let field = |f: &str| st.net.history.field(&id, f);
        let variant_dir = crate::inventory::export_folder(&field("Prefixed filesystem"));
        let target = variant_dir.join(variant);
        let cow_file = field("File name");
        let cow_full = st.net.states_dir().join(&cow_file);
        if target.exists() && !force {
            return err(
                "constraint_violated",
                format!("a variant named {variant} already exists here"),
            );
        }
        if !cow_full.exists() {
            return err(
                "constraint_violated",
                format!(
                    "the state file {cow_file} does not exist (was this machine ever started?)"
                ),
            );
        }
        // no shell: the names come from the project and the request
        let status = std::fs::create_dir_all(&variant_dir).and_then(|()| {
            std::process::Command::new("cp")
                .arg("--sparse=always")
                .arg("--")
                .arg(&cow_full)
                .arg(&target)
                .status()
        });
        match status {
            Ok(s) if s.success() => {
                let bytes = std::fs::metadata(&target)
                    .map(|m| m.len() as i64)
                    .unwrap_or(0);
                // a new machine is offered it at once
                st.look_again();
                ok(fields![
                    "node" => js(&name),
                    "state" => js(cow),
                    "variant" => js(variant),
                    "path" => js(target.display().to_string()),
                    "bytes" => J::I(bytes),
                ])
            }
            _ => {
                // a part of a disk is no variant
                let _ = std::fs::remove_file(&target);
                err("constraint_violated", "the copy failed (Failure(\"cp\"))")
            }
        }
    }

    fn cmd_history_set(&self, cow: &str, field: &str, value: &str) -> Reply {
        let mut st = self.st();
        let (id, _) = match self.history_row(&st, cow) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let headers = st.net.history.editable_headers();
        let Some(header) = headers.iter().find(|h| slug_of_header(h) == field).copied() else {
            let slugs: Vec<String> = headers.iter().map(|h| slug_of_header(h)).collect();
            return err(
                "unknown_field",
                format!(
                    "no writable field {} in history; writable fields: {}",
                    q(field),
                    slugs.join(", ")
                ),
            );
        };
        let old = st.net.history.field(&id, header);
        let reply = |old: &str, new: &str| {
            ok(fields![
                "state" => js(cow), "field" => js(header), "old" => js(old),
                "new" => js(new), "changed" => J::B(old != new),
            ])
        };
        if value == old {
            return reply(&old, &old);
        }
        st.net
            .history
            .set_field(&id, header, Item::Str(value.into()));
        st.changed();
        let written = st.net.history.field(&id, header);
        reply(&old, &written)
    }

    // ---- projects ----------------------------------------------------------------------

    /// The verb `open`. (The functions that take a path take it as it is; in the line of a
    /// request two spaces are one, and a word that begins with `--` is an option.)
    pub fn open(&self, filename: &Path) -> Reply {
        let name = filename.display().to_string();
        if !filename.is_absolute() {
            return absolute_path_required(&name);
        }
        if !filename.exists() {
            let before = crate::persist::mar::before_its_last_save(filename).map(|before| {
                let before = q(&before.display().to_string());
                format!(" (what it was before a save that did not end is in {before})")
            });
            let before = before.unwrap_or_default();
            return bad(format!("no such file: {}{before}", q(&name)));
        }
        let mut st = up_to_date(self.settled(|_| false));
        let since = st.notes.last_seq;
        st.open_project(filename);
        let extra = fields!["notifications" => jnotifications(&st.notes.since(since))];
        match &st.filename {
            Some(f) if f == filename && st.saved() => {
                let mut fs = fields![
                    "file" => js(&name),
                    "nodes" => J::I(st.net.nodes.len() as i64),
                    "runnable" => J::B(st.runnable()),
                ];
                fs.extend(extra);
                ok(fs)
            }
            Some(_) => err_with("internal", format!("loading {} did not complete: the project is flagged as unsaved right after opening (malformed file? see the log)", q(&name)), extra),
            None => err_with("internal", format!("no active project after opening {} (see the log)", q(&name)), extra),
        }
    }

    /// Leave the current project as `close` and `new` do: `shutdown_everything`, the wait for
    /// it, the save. The session, and whether the project was saved (`None`: none was open).
    fn leave(
        &self,
        policy: Option<bool>,
        since: i64,
    ) -> Result<(StateGuard<'_>, Option<bool>), Reply> {
        let extra = |st: &State| fields!["notifications" => jnotifications(&st.notes.since(since))];
        let mut st = self.st();
        if !st.active() {
            return Ok((st, None));
        }
        if crate::config::options().exam && policy == Some(false) && st.loaded() {
            return Err(err_with("forbidden_in_exam_mode", "--no-save is refused in exam mode: the session archives (report, command history, recorded consoles) reach the .mar through the save only. Use --save.", extra(&st)));
        }
        if policy.is_none() && !st.saved() {
            return Err(err_with("unsaved_changes", "the project has unsaved changes: pass --save or --no-save to say what to do with them", extra(&st)));
        }
        let project = st.working_dir.clone();
        // what someone starts meanwhile takes one round more (not for ever)
        for round in 0.. {
            drop(st);
            st = self.settled(|_| false);
            if st.working_dir != project {
                // someone else has left it: this is about the project there is now
                drop(st);
                return self.leave(policy, since);
            }
            let running = running(&st);
            if running.is_empty() || round == 3 {
                break;
            }
            life::enqueue(&st, life::stop_all_task(running, true, Duration::ZERO));
        }
        let want_save = policy == Some(true);
        if want_save {
            let new = st.notes.since(since);
            if let Some(n) = new.iter().find(|n| n.title.ends_with(crate::vm::LOST)) {
                let detail = format!("{}: nothing was closed ({})", n.title, n.body);
                return Err(err_with("internal", detail, extra(&st)));
            }
            if let Err(e) = st.save_project(None) {
                let detail = format!("saving the project failed: nothing was closed ({e})");
                return Err(err_with("internal", detail, extra(&st)));
            }
        }
        st.close();
        Ok((st, Some(want_save)))
    }

    /// The verb `close`; `policy` as for `new`.
    pub fn close(&self, policy: Option<bool>) -> Reply {
        let since = self.st().notes.last_seq;
        let (st, left) = match self.leave(policy, since) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let notifications = jnotifications(&st.notes.since(since));
        match left {
            None => err_with(
                "no_active_project",
                "no project is open",
                fields!["notifications" => notifications],
            ),
            Some(saved) => ok(fields![
                "closed" => J::B(true),
                "saved" => J::B(saved),
                "notifications" => notifications,
            ]),
        }
    }

    /// The verb `new`; `policy`: `--save`, `--no-save` or neither, for the project open before.
    pub fn new_project(&self, filename: &Path, policy: Option<bool>) -> Reply {
        let name = filename.display().to_string();
        if !filename.is_absolute() {
            return absolute_path_required(&name);
        }
        let since = self.st().notes.last_seq;
        let mut st = match self.leave(policy, since) {
            Ok((st, _)) => st,
            Err(r) => return r,
        };
        let t0 = now();
        let created = st.new_project(filename);
        let notifications = jnotifications(&st.notes.since(since));
        if let Err(why) = created {
            return err_with(
                "internal",
                format!("creating {} failed: {why}", q(&name)),
                fields!["notifications" => notifications],
            );
        }
        ok(fields![
            "file" => js(&name),
            "created" => J::B(true),
            "waited" => J::F(now() - t0),
            "notifications" => notifications,
        ])
    }

    /// What is installed on this computer.
    pub fn installed(&self) -> Arc<Inventory> {
        up_to_date(self.st()).inv.clone()
    }

    /// Something was installed: the session looks at this computer now, not when it is time to.
    pub fn look_again(&self) {
        self.st().look_again();
    }

    /// Import a Kathará lab (its folder, or a .zip of one) as the new project `out`, saved and
    /// left open, as after `new`; `policy` leaves the project open before as `new` does. `out`
    /// is replaced if it exists. The verb `import-kathara` and the window's File menu.
    pub fn import_kathara(
        &self,
        src: &Path,
        out: &Path,
        force_lab: bool,
        policy: Option<bool>,
    ) -> Result<crate::kathara::import::Report, String> {
        let inv = self.installed();
        let opts = crate::kathara::import::Options {
            force_lab,
            images: crate::kathara::import::user_images(),
        };
        crate::kathara::import::import_into(self, &inv, src, out, &opts, policy, true)
    }

    /// `import-kathara`: see [`Server::import_kathara`]; the reply carries the import report.
    fn cmd_import_kathara(
        &self,
        src: &str,
        out: &str,
        force_lab: bool,
        force: bool,
        policy: Option<bool>,
    ) -> Reply {
        for p in [src, out] {
            if !p.starts_with('/') {
                return absolute_path_required(p);
            }
        }
        if !Path::new(src).exists() {
            return bad(format!("no such file or folder: {}", q(src)));
        }
        if Path::new(out).exists() && !force {
            return bad(format!("{} exists: --force replaces it", q(out)));
        }
        match self.import_kathara(Path::new(src), Path::new(out), force_lab, policy) {
            Err(e) => err("import_failed", e),
            Ok(report) => {
                let st = self.st();
                ok(fields![
                    "file" => js(out),
                    "nodes" => J::I(st.net.nodes.len() as i64),
                    "runnable" => J::B(st.runnable()),
                    "report" => J::from_value(&report.json()),
                ])
            }
        }
    }

    /// The verb `save-as`.
    pub fn save_as(&self, filename: &Path) -> Reply {
        self.save(Some(filename), false)
    }

    /// "Copy to" of the window: the project saved as another file; it keeps its own name.
    pub fn copy_to(&self, filename: &Path) -> Reply {
        self.save(Some(filename), true)
    }

    fn save(&self, filename: Option<&Path>, copy: bool) -> Reply {
        if let Some(f) = filename.filter(|f| !f.is_absolute()) {
            return absolute_path_required(&f.display().to_string());
        }
        // something is on (refused), or nothing is and nothing is about to be
        let mut st = self.settled(|st| !running(st).is_empty());
        let since = st.notes.last_seq;
        let extra = |st: &State| fields!["notifications" => jnotifications(&st.notes.since(since))];
        if !st.active() {
            let e = extra(&st);
            return err_with("no_active_project", "no project is open", e);
        }
        let running = running(&st);
        if !running.is_empty() {
            let x = extra(&st);
            return err_with("components_running", components_running(&running), x);
        }
        let r = match filename {
            Some(f) if copy => st.copy_project_to(f),
            f => st.save_project(f),
        };
        if let Err(e) = r {
            let x = extra(&st);
            return err_with("internal", e.to_string(), x);
        }
        let mut f = fields![
            "saved" => J::B(true),
            "file" => jopt(st.filename.as_ref().map(|f| f.display().to_string())),
        ];
        f.extend(extra(&st));
        ok(f)
    }

    fn cmd_notifications(&self, since: Option<&str>, clear: bool) -> Reply {
        let raw = since.unwrap_or("");
        let since = match since {
            None => Some(0),
            Some(s) => ocaml::int_of_string_opt(s),
        };
        let Some(since) = since else {
            return bad(format!(
                "--since expects an integer sequence number, got {}",
                q(raw)
            ));
        };
        let mut st = self.st();
        let ns = st.notes.since(since);
        if clear {
            st.notes.clear();
        }
        ok(fields![
            "enabled" => J::B(true),
            "count" => J::I(ns.len() as i64),
            "last_seq" => J::I(st.notes.last_seq),
            "notifications" => jnotifications(&ns),
        ])
    }

    // ---- life cycle --------------------------------------------------------------------

    /// `cmd_quit` in exam mode: refused while a project is open and something still runs or
    /// the project carries unsaved changes (`close --save` first, then `quit`).
    fn exam_refusal_of_quit(&self) -> Option<Reply> {
        if !crate::config::options().exam {
            return None;
        }
        let st = self.st();
        if !st.loaded() {
            return None;
        }
        let running = st
            .net
            .nodes
            .iter()
            .any(|n| matches!(n.state, DevState::On | DevState::Sleeping));
        let saved = st.saved();
        if !running && saved {
            return None;
        }
        let why = match (running, saved) {
            (true, true) => "components are still running",
            (true, false) => "components are still running, and the project has unsaved changes",
            _ => "the project has unsaved changes",
        };
        Some(err(
            "forbidden_in_exam_mode",
            format!("quitting now would throw the exam copy away ({why}): quitting cuts the power of every running component and saves nothing. Run \"close --save\" first, then quit."),
        ))
    }

    fn cmd_transition(&self, action: &str, name: &str) -> Reply {
        if name.is_empty() {
            return bad(format!("{action} expects the name of a component"));
        }
        if let Some(r) = exam_refusal_of_action(action) {
            return r;
        }
        let st = self.st();
        let accepted = || {
            ok(fields![
                "component" => js(name),
                "action" => js(action),
                "accepted" => J::B(true),
                "beyond_gui" => J::B(BEYOND_GUI.contains(&action)),
            ])
        };
        let forbidden = |state: &str| {
            err(
                "forbidden_transition",
                format!("{} cannot {action} from state {}", q(name), q(state)),
            )
        };
        if let Some(i) = st.net.node_index(name) {
            let n = &st.net.nodes[i];
            let s = n.state;
            let allowed = match action {
                "start" => s.can_startup(),
                "stop" | "restart" => s.can_gracefully_shutdown(),
                "suspend" => s.can_suspend(),
                "resume" => s.can_resume(),
                _ => s.can_gracefully_shutdown(), // poweroff
            };
            if !allowed {
                return forbidden(s.script_name());
            }
            if !life::supported(n.kind) {
                return not_simulated(name);
            }
            let task: Task = match action {
                // `start_unlocked` checks again that the node can start
                "start" => life::start_task(n.id),
                "stop" => life::stop_task(name, true),
                "poweroff" => {
                    life::hurry(&st, name);
                    life::stop_task(name, false)
                }
                "suspend" => life::suspend_task(n.id),
                "resume" => life::resume_task(n.id),
                _ => {
                    life::gracefully_restart(&st, name);
                    return accepted();
                }
            };
            life::enqueue(&st, task);
            return accepted();
        }
        if let Some(c) = st.net.cable_index(name) {
            let connected = st.net.cables[c].is_connected();
            let state = st.net.cables[c].state.script_name();
            return match action {
                "suspend" | "resume" => {
                    let can = if action == "suspend" {
                        connected
                    } else {
                        !connected
                    };
                    if !can {
                        return forbidden(state);
                    }
                    let id = st.net.cables[c].id;
                    let task: Task = if action == "suspend" {
                        life::task_of(id, life::disconnect_cable)
                    } else {
                        life::task_of(id, life::connect_cable)
                    };
                    life::enqueue(&st, task);
                    accepted()
                }
                _ => bad(format!(
                    "the action {} does not apply to {} (kind cable)",
                    q(action),
                    q(name)
                )),
            };
        }
        err("unknown_node", format!("no component named {}", q(name)))
    }

    fn cmd_transition_all(&self, action: &str) -> Reply {
        if let Some(r) = exam_refusal_of_action(action) {
            return r;
        }
        let mut st = self.st();
        let selected = if action == "start-all" {
            let off = st.net.nodes.iter().filter(|n| n.state.can_startup());
            let off: Vec<(u64, Kind)> = off.map(|n| (n.id, n.kind)).collect();
            if off.iter().any(|(_, k)| !life::supported(*k)) {
                return not_simulated("start-all");
            }
            // `virgin_project_needs_saving`: the work drawn so far is put away before anything
            // runs, when it costs next to nothing; the network starts even if it cannot be. Not
            // over a file of which something would be lost: that is the user's choice
            let virgin = self.runner.is_idle() && !st.net.nodes.iter().any(|n| st.net.has_run(n));
            if st.loaded() && !st.saved() && virgin && !st.net.incomplete {
                if let Err(e) = st.save_project(None) {
                    let title = "The project could not be saved";
                    st.notes.push("error", title, &e.to_string(), vec![]);
                }
            }
            for (id, _) in &off {
                life::enqueue(&st, life::start_task(*id));
            }
            off.len()
        } else {
            let on = running(&st);
            let n = on.len();
            let graceful = action == "shutdown-all";
            if !graceful {
                on.iter().for_each(|name| life::hurry(&st, name));
            }
            life::enqueue(&st, life::stop_all_task(on, graceful, crate::vm::STOP_MIN));
            n
        };
        ok(fields![
            "action" => js(action),
            "accepted" => J::B(true),
            "count" => J::I(selected as i64),
        ])
    }

    fn state_of(&self, name: &str) -> Option<String> {
        let st = self.st();
        if let Some(i) = st.net.node_index(name) {
            return Some(st.net.nodes[i].state.script_name().to_string());
        }
        st.net
            .cable_index(name)
            .map(|c| st.net.cables[c].state.script_name().to_string())
    }

    fn cmd_wait(&self, name: &str, state: Option<String>, wait_timeout: f64) -> Reply {
        let target = match check_state(state.as_deref()) {
            Ok(s) => s,
            Err(d) => return bad(d),
        };
        if name.is_empty() {
            return bad("wait expects the name of a component");
        }
        let t0 = now();
        loop {
            let v = self.state_of(name);
            let elapsed = now() - t0;
            match &v {
                None => return err("unknown_node", format!("no component named {}", q(name))),
                Some(s) if *s == target => {
                    return ok(fields![
                        "component" => js(name), "state" => js(s), "waited" => J::F(elapsed),
                    ])
                }
                Some(s) => {
                    if now() >= t0 + wait_timeout {
                        return err(
                            "timeout",
                            format!(
                                "{} was still {} after {elapsed:.1}s (expected {})",
                                q(name),
                                q(s),
                                q(&target)
                            ),
                        );
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn cmd_wait_all(&self, state: Option<String>, wait_timeout: f64) -> Reply {
        let target = match check_state(state.as_deref()) {
            Ok(s) => s,
            Err(d) => return bad(d),
        };
        let t0 = now();
        loop {
            let l: Vec<(String, String)> = {
                let st = self.st();
                st.net
                    .nodes
                    .iter()
                    .map(|n| (n.name.clone(), n.state.script_name().to_string()))
                    .collect()
            };
            let pending: Vec<&(String, String)> = l.iter().filter(|(_, s)| *s != target).collect();
            let elapsed = now() - t0;
            if pending.is_empty() {
                return ok(fields![
                    "state" => js(&target), "count" => J::I(l.len() as i64), "waited" => J::F(elapsed),
                ]);
            }
            if now() >= t0 + wait_timeout {
                return err_with(
                    "timeout",
                    format!(
                        "{} of {} nodes were still not {} after {elapsed:.1}s",
                        pending.len(),
                        l.len(),
                        q(&target)
                    ),
                    fields!["pending" => J::L(pending.iter().map(|(n, s)| J::O(fields!["name" => js(n), "state" => js(s)])).collect())],
                );
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// `cmd_wait_ready` of the oracle: the guest says it is ready by writing
    /// `<hostfs>/marionnet-guest-ready` (the scenario writes it, from its startup script); it
    /// counts only on a RUNNING component, and only if newer than the `boot_parameters` of the
    /// boot under way (L2-24).
    fn cmd_wait_ready(&self, name: &str, wait_timeout: f64) -> Reply {
        const MARKER: &str = "marionnet-guest-ready";
        const BOOT: &str = "boot_parameters";
        enum Probe {
            Gone,
            NoHostfs,
            NotRunning(String, bool),
            Waiting(Option<f64>, Option<f64>),
            Ready(PathBuf, f64, Option<String>),
        }
        fn mtime(p: &std::path::Path) -> Option<f64> {
            let m = std::fs::metadata(p).ok().filter(|m| m.is_file())?;
            let t = m
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            Some(t.as_secs_f64())
        }
        if name.is_empty() {
            return bad("wait expects the name of a component");
        }
        let t0 = now();
        loop {
            let found = {
                let st = self.st();
                match st.net.node_index(name) {
                    Some(i) => {
                        let n = &st.net.nodes[i];
                        let dir = n.kind.is_vm().then(|| st.net.hostfs_of(name));
                        Some((dir, n.state.script_name().to_string()))
                    }
                    None => st.net.cable_index(name).map(|_| (None, "off".to_string())),
                }
            };
            let probe = match found {
                None => Probe::Gone,
                Some((None, _)) => Probe::NoHostfs,
                Some((Some(dir), state)) if state != "on" => {
                    Probe::NotRunning(state, mtime(&dir.join(BOOT)).is_some())
                }
                Some((Some(dir), _)) => {
                    let marker = dir.join(MARKER);
                    match (mtime(&marker), mtime(&dir.join(BOOT))) {
                        (Some(m), Some(b)) if m >= b => {
                            let line = first_line_of(&marker);
                            Probe::Ready(marker, m, line)
                        }
                        (m, b) => Probe::Waiting(m, b),
                    }
                }
            };
            let elapsed = now() - t0;
            match probe {
                Probe::Gone => return err("unknown_node", format!("no component named {}", q(name))),
                Probe::NoHostfs => return bad(format!("{} runs no guest system of its own, hence has no hostfs directory: --ready applies to a machine or a router; use --state to wait for the state Marionnet knows", q(name))),
                Probe::Ready(marker, m, line) => {
                    return ok(fields![
                        "component" => js(name),
                        "ready" => J::B(true),
                        "line" => jopt(line),
                        "marker" => js(marker.display().to_string()),
                        "mtime" => J::F(m),
                        "waited" => J::F(elapsed),
                    ])
                }
                p if now() >= t0 + wait_timeout => {
                    let detail = match p {
                        Probe::Waiting(_, None) => format!("{} has no {BOOT} in its hostfs directory, hence nothing could have written {MARKER} ({elapsed:.1}s waited)", q(name)),
                        Probe::Waiting(None, Some(_)) => format!("{} wrote no {MARKER} in its hostfs directory after {elapsed:.1}s: the guest may still be booting, or its startup configuration may be disabled, or may simply not write the marker (see rc-get, and \u{a7} 4.7)", q(name)),
                        Probe::Waiting(Some(m), Some(b)) => format!("{} has a {MARKER}, but it was written {:.1}s *before* its current boot: it was left by a previous run and is ignored ({elapsed:.1}s waited)", q(name), b - m),
                        Probe::NotRunning(state, false) => format!("{} has not been started since this project was opened (it is {}, and its hostfs directory holds no {BOOT}), hence nothing could have written {MARKER} ({elapsed:.1}s waited)", q(name), q(&state)),
                        Probe::NotRunning(state, true) => format!("{} is {}, not \"on\": --ready reports on the guest of a RUNNING component, and what a stopped one left in its hostfs directory says nothing about a boot under way. Start it (and remember that start answers before the startup is done) ({elapsed:.1}s waited)", q(name), q(&state)),
                        _ => String::new(),
                    };
                    return err("timeout", detail);
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    // ---- journals, switches, guests --------------------------------------------------------

    fn cmd_log(&self, name: &str, file: Option<String>, tail: Option<&str>) -> Reply {
        if name.is_empty() {
            return bad("log expects the name of a component");
        }
        let key = file.unwrap_or_else(|| "rc_config".into());
        if !JOURNALS.iter().any(|(k, _)| *k == key) {
            let names: Vec<&str> = JOURNALS.iter().map(|(k, _)| *k).collect();
            return bad(format!("no journal named {}; this channel serves {} — the files a guest writes in its hostfs directory (the first of which a switch has too), and the two Marionnet records host-side for a guest, its console and its terminal session (help publishes them as \"logs\")", q(&key), names.join(", ")));
        }
        let tail = match tail {
            None => MAX_JOURNAL_LINES,
            Some(s) => match ocaml::int_of_string_opt(s) {
                Some(n) if n > 0 => n as usize,
                _ => {
                    return bad(format!(
                        "--tail expects a positive number of lines, got {}",
                        q(s)
                    ))
                }
            },
        };
        let journals = {
            let st = self.st();
            journals_of(&st.net, name)
        };
        let Some((entries, note)) = journals else {
            return err("unknown_node", format!("no component named {}", q(name)));
        };
        if entries.is_empty() {
            return bad(format!("{} {note}", q(name)));
        }
        let available: Vec<String> = entries.iter().map(|e| e.0.clone()).collect();
        let Some((_, path, missing)) = entries.iter().find(|e| e.0 == key) else {
            return bad(format!(
                "{} has no journal named {}: {note} (it serves {})",
                q(name),
                q(&key),
                available.join(", ")
            ));
        };
        match read_journal_tail(path, tail) {
            Err(None) => bad(format!(
                "{} has written no {key} journal yet ({}): {missing}",
                q(name),
                path.display()
            )),
            Err(Some(d)) => bad(d),
            Ok(r) => ok(fields![
                "component" => js(name),
                "file" => js(&key),
                "path" => js(path.display().to_string()),
                "content" => js(&r.content),
                "lines" => J::I(r.lines as i64),
                "total_lines" => J::I(r.total as i64),
                "dropped_lines" => J::I(r.dropped as i64),
                "truncated" => J::B(r.truncated),
                "bytes" => J::I(ocaml::bytes_of_str(&r.content).len() as i64),
                "file_bytes" => J::I(r.bytes as i64),
                "mtime" => J::F(r.mtime),
                "available" => jlist_str(&available),
            ]),
        }
    }

    fn cmd_switch_info(&self, name: &str, table: Option<String>) -> Reply {
        if name.is_empty() {
            return bad("switch-info expects the name of a switch");
        }
        if let Some(t) = &table {
            if !SWITCH_TABLES.contains(&t.as_str()) {
                return bad(format!("no table named {}; a switch answers about {} (help publishes them as \"switch_tables\")", q(t), SWITCH_TABLES.join(", ")));
            }
        }
        let st = self.st();
        if let Some(i) = st.net.node_index(name) {
            let n = &st.net.nodes[i];
            if n.kind != Kind::Switch {
                return bad(format!("{} is a {}: switch-info applies to a switch, the only kind Marionnet gives a management socket — a hub runs the very same vde_switch without one, and a machine or a router answers by writing (see log)", q(name), n.kind.name()));
            }
            let Some(socket) = life::management_socket(&st, name) else {
                return bad(format!("{} is {}: these tables are the memory of a running vde_switch and exist nowhere else — start it (or resume it) and ask again. What it did say at startup outlives it, though: see log {name}", q(name), n.state.script_name()));
            };
            drop(st);
            let tables: Vec<&str> = match &table {
                Some(t) => vec![t.as_str()],
                None => SWITCH_TABLES.to_vec(),
            };
            return match crate::sim::ask_snapshot(&socket, &tables) {
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    err(
                        "timeout",
                        format!(
                            "{} did not answer on its management socket ({}) within {:.1}s",
                            q(name),
                            socket.display(),
                            crate::sim::VDE_ANSWER_TIMEOUT
                        ),
                    )
                }
                Err(e) => err(
                    "internal",
                    format!(
                        "the exchange with the vde_switch of {} ({}) failed: {}",
                        q(name),
                        socket.display(),
                        crate::sim::io_exn(&e)
                    ),
                ),
                Ok(ts) => ok(fields![
                    "component" => js(name),
                    "socket" => js(socket.display().to_string()),
                    "tables" => J::L(ts.iter().map(json_of_vde_table).collect()),
                    "available" => jlist_str(&SWITCH_TABLES),
                ]),
            };
        }
        if st.net.cable_index(name).is_some() {
            return bad(format!("{} is a cable: switch-info applies to a switch, the only kind Marionnet gives a management socket — a hub runs the very same vde_switch without one, and a machine or a router answers by writing (see log)", q(name)));
        }
        err("unknown_node", format!("no component named {}", q(name)))
    }

    fn guest_target(&self, name: &str) -> Result<PathBuf, (Option<String>, String)> {
        let st = self.st();
        if let Some(i) = st.net.node_index(name) {
            let n = &st.net.nodes[i];
            if !n.kind.is_vm() {
                return Err((Some(n.kind.name().to_string()), String::new()));
            }
            if n.state == DevState::On {
                return Ok(st.net.hostfs_of(name));
            }
            return Err((None, n.state.script_name().to_string()));
        }
        if st.net.cable_index(name).is_some() {
            return Err((Some("cable".into()), String::new()));
        }
        Err((None, String::new()))
    }

    fn guest_lock(&self, name: &str) -> Arc<Mutex<()>> {
        let mut m = self.guest_locks.lock().unwrap_or_else(|p| p.into_inner());
        m.entry(name.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn cmd_report(&self, name: &str, wait_timeout: f64) -> Reply {
        if name.is_empty() {
            return bad("report expects the name of a component");
        }
        let dir = match self.guest_target(name) {
            Ok(d) => d,
            Err((Some(kind), _)) => return bad(format!(
                "{} is a {kind}: report applies to a machine or a router, the only kinds which run a guest system able to describe itself{}",
                q(name),
                if kind == "switch" || kind == "hub" { " — what a switch knows is asked with switch-info" } else { "" }
            )),
            Err((None, s)) if s.is_empty() => return err("unknown_node", format!("no component named {}", q(name))),
            Err((None, s)) => return bad(format!("{} is {s}: a report is taken *inside* a running guest, so there is nobody to take it — start it (or resume it) and ask again. The report of its last session, if it had one, outlives it: see log {name} report", q(name))),
        };
        let lock = self.guest_lock(name);
        let _g = lock.lock().unwrap_or_else(|p| p.into_inner());
        let request = dir.join("report.request");
        let answer = dir.join("report.done");
        let report = dir.join("report.md");
        let _ = std::fs::remove_file(&answer);
        if let Err(e) = new_guest_file(&request, format!("{:.0}\n", now()), 0o666) {
            return err(
                "internal",
                format!(
                    "could not ask {} for a report: writing {} failed ({})",
                    q(name),
                    request.display(),
                    crate::sim::io_exn(&e)
                ),
            );
        }
        let t0 = now();
        loop {
            let elapsed = now() - t0;
            if !dir.exists() {
                return err(
                    "internal",
                    format!(
                        "the hostfs directory of {} ({}) has disappeared",
                        q(name),
                        dir.display()
                    ),
                );
            }
            if let Some(line) = first_line_of(&answer) {
                let f = |k: &str| done_field(&line, k);
                if let (Some(st), Some(ep), Some(li)) = (f("status"), f("epoch"), f("lines")) {
                    if let (Some(status), Some(epoch), Some(lines)) = (
                        ocaml::int_of_string_opt(&st),
                        ocaml::float_of_string_opt(&ep),
                        ocaml::int_of_string_opt(&li),
                    ) {
                        if status != 0 {
                            return err("internal", format!("the guest of {} answered, but its report producer failed (status {status}): {}", q(name), report.display()));
                        }
                        return ok(fields![
                            "component" => js(name),
                            "file" => js("report"),
                            "path" => js(report.display().to_string()),
                            "lines" => J::I(lines),
                            "epoch" => J::F(epoch),
                            "waited" => J::F(elapsed),
                        ]);
                    }
                }
            }
            if elapsed >= wait_timeout {
                return err("timeout", format!("{} did not answer the request for a report within {elapsed:.1}s. Its guest may still be booting (see wait --ready) — the watcher is started at the very end of the boot, later than the marker --ready waits for, so a request may legitimately wait for it. Or it runs no watcher at all: a guest booted by an older Marionnet, or one whose boot never reached its relay, has none (see log {name} boot)", q(name)));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn cmd_exec(&self, name: &str, command: &str, command_timeout: f64) -> Reply {
        if name.is_empty() {
            return bad("exec expects the name of a component");
        }
        if command.trim().is_empty() {
            return bad("exec expects something to run: exec <component> <command>");
        }
        let dir = match self.guest_target(name) {
            Ok(d) => d,
            Err((Some(kind), _)) => return bad(format!(
                "{} is a {kind}: exec runs a command inside a guest system, which only a machine or a router has{}",
                q(name),
                if kind == "switch" || kind == "hub" { " — what a switch knows is asked with switch-info" } else { "" }
            )),
            Err((None, s)) if s.is_empty() => return err("unknown_node", format!("no component named {}", q(name))),
            Err((None, s)) => return bad(format!("{} is {s}: a command runs *inside* a running guest, so there is nobody to run it — start it (or resume it) and ask again", q(name))),
        };
        let lock = self.guest_lock(name);
        let _g = lock.lock().unwrap_or_else(|p| p.into_inner());
        let n = self
            .exec_counter
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let id = format!("{}.{:.0}.{n}", std::process::id(), now() * 1000.0);
        let request = dir.join("exec.request");
        let answer = dir.join("exec.done");
        let output = dir.join("exec.out");
        let _ = std::fs::remove_file(&answer);
        if let Err(e) = new_guest_file(
            &request,
            format!("id={id} timeout={command_timeout:.0}\n{command}\n"),
            0o666,
        ) {
            return err(
                "internal",
                format!(
                    "could not ask {} to run a command: writing {} failed ({})",
                    q(name),
                    request.display(),
                    crate::sim::io_exn(&e)
                ),
            );
        }
        let wait_timeout = command_timeout + EXEC_GRACE;
        let t0 = now();
        loop {
            let elapsed = now() - t0;
            if !dir.exists() {
                return err(
                    "internal",
                    format!(
                        "the hostfs directory of {} ({}) has disappeared",
                        q(name),
                        dir.display()
                    ),
                );
            }
            if let Some(line) = first_line_of(&answer) {
                let f = |k: &str| done_field(&line, k);
                if f("id").as_deref() == Some(id.as_str()) {
                    if let (Some(st), Some(ep), Some(se)) = (f("status"), f("epoch"), f("seconds"))
                    {
                        if let (Some(status), Some(epoch), Some(seconds)) = (
                            ocaml::int_of_string_opt(&st),
                            ocaml::float_of_string_opt(&ep),
                            ocaml::int_of_string_opt(&se),
                        ) {
                            let r = read_journal_tail(&output, MAX_EXEC_LINES).ok();
                            let (content, lines, total, dropped, truncated) = match r {
                                Some(r) => (r.content, r.lines, r.total, r.dropped, r.truncated),
                                None => (String::new(), 0, 0, 0, false),
                            };
                            return ok(fields![
                                "component" => js(name),
                                "command" => js(command),
                                "status" => J::I(status),
                                "timed_out" => J::B(status == 124),
                                "output" => js(content),
                                "lines" => J::I(lines as i64),
                                "total_lines" => J::I(total as i64),
                                "dropped_lines" => J::I(dropped as i64),
                                "truncated" => J::B(truncated),
                                "seconds" => J::I(seconds),
                                "epoch" => J::F(epoch),
                                "waited" => J::F(elapsed),
                                "journal" => js("exec"),
                            ]);
                        }
                    }
                }
            }
            if elapsed >= wait_timeout {
                return err("timeout", format!("{} did not answer the request to run a command within {elapsed:.1}s. The command itself was bounded by a shorter delay inside the guest, so it has been killed there if it was still running — log {name} exec says which. Its guest may also still be booting (see wait --ready): the watcher is started at the very end of the boot, later than the marker --ready waits for. Or it runs no watcher at all: a guest booted by an older Marionnet, or one whose boot never reached its relay, has none (see log {name} boot)", q(name)));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// `first_line_of`: the first line of a file (at most 4096 bytes), trimmed; `None` when
/// absent, empty or not UTF-8.
fn first_line_of(path: &Path) -> Option<String> {
    let mut b = vec![];
    guest_file(path)?.take(4096).read_to_end(&mut b).ok()?;
    let line = b.split(|&c| c == b'\n').next().unwrap_or(&b);
    let line = std::str::from_utf8(line).ok()?.trim().to_string();
    (!line.is_empty()).then_some(line)
}

/// `done_field`: the value of `key=` among the words of a line.
fn done_field(line: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    line.trim()
        .split(' ')
        .find(|w| w.len() > prefix.len() && w.starts_with(&prefix))
        .map(|w| w[prefix.len()..].to_string())
}

// ---- helpers -------------------------------------------------------------------------

/// `Co_forbidden`: a node that runs cannot be modified nor deleted.
fn forbidden_unless_modifiable(st: &State, name: &str, participle: &str) -> Option<Reply> {
    let i = st.net.node_index(name)?;
    let s = st.net.nodes[i].state;
    (!s.can_modify()).then(|| {
        err(
            "forbidden_transition",
            format!(
                "{} cannot be {participle} in state {}",
                q(name),
                q(s.script_name())
            ),
        )
    })
}

/// `exam_refusal_of_action`: an ungraceful power cut is refused in exam mode, naming the
/// gesture which works (the exam copy is archived by the graceful shutdown only).
fn exam_refusal_of_action(action: &str) -> Option<Reply> {
    (matches!(action, "poweroff" | "poweroff-all") && !crate::config::options().poweroff_allowed())
        .then(|| {
            err(
                "forbidden_in_exam_mode",
                format!("{} is refused in exam mode: an ungraceful power cut would throw away the session report, the command history and the recorded consoles, which are archived by the graceful shutdown only. Use \"stop\" (or \"shutdown-all\") instead.", q(action)),
            )
        })
}

/// A defensive guard: every kind of component is simulated since step 3.6, so this refusal
/// is only reached by a kind added to the model without a simulation.
fn not_simulated(name: &str) -> Reply {
    err(
        "internal",
        format!(
            "{}: this kind of component is not simulated by marionnet-rs, so it cannot be started",
            q(name)
        ),
    )
}

fn no_project() -> Reply {
    err("no_active_project", "no project is open")
}

fn absolute_path_required(got: &str) -> Reply {
    bad(format!("an absolute path is required (got {})", q(got)))
}

fn unknown_node(name: &str) -> Reply {
    err("unknown_node", format!("no component named {}", q(name)))
}

fn jfields(fields: &[(String, String)]) -> J {
    J::O(fields.iter().map(|(k, v)| (k.clone(), js(v))).collect())
}

fn field_names(fields: &[(String, String)]) -> String {
    fields
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn co_read(name: &str, kind: &str, fields: &[(String, String)]) -> Reply {
    ok(fields![
        "component" => js(name),
        "kind" => js(kind),
        "fields" => jfields(fields),
        "omitted" => J::L(vec![]),
    ])
}

fn co_set(
    name: &str,
    kind: &str,
    field: &str,
    old: &str,
    new: &str,
    adjusted: Vec<(String, String, String)>,
) -> Reply {
    ok(fields![
        "component" => js(name),
        "kind" => js(kind),
        "field" => js(field),
        "old" => js(old),
        "new" => js(new),
        "changed" => J::B(old != new),
        "adjusted" => J::L(adjusted.into_iter().map(|(f, o, n)| J::O(fields![
            "field" => js(f), "old" => js(o), "new" => js(n)
        ])).collect()),
    ])
}

fn set_structural(
    st: &mut State,
    i: usize,
    kind: &str,
    field: &str,
    value: &str,
    old: &str,
) -> Reply {
    let n = st.net.nodes[i].clone();
    let name = n.name.clone();
    let apply = |st: &mut State, new_name: &str, port_no: i64| -> Reply {
        st.changed();
        // `update_with` destroys the simulated device first
        life::destroy_node(st, &name);
        match st.net.update_structural(i, new_name, port_no) {
            Err(e) => bad(format!(
                "the model refused {} = {}: {e}",
                q(field),
                q(value)
            )),
            Ok(()) => {
                let now = st
                    .net
                    .fields_of(new_name)
                    .and_then(|(_, fs)| fs.into_iter().find(|(k, _)| k == field).map(|(_, v)| v))
                    .unwrap_or_else(|| old.to_string());
                co_set(&name, kind, field, old, &now, vec![])
            }
        }
    };
    if field == "name" {
        if value == n.name {
            return co_set(&name, kind, field, old, old, vec![]);
        }
        if !ocaml::identifierp(value, false) {
            return bad(format!("{} is not a well-formed name: admissible characters are letters, digits and underscores", q(value)));
        }
        if st.net.name_exists(value) {
            return bad(format!(
                "the name {} is already used in this network",
                q(value)
            ));
        }
        return apply(st, value, n.port_no);
    }
    let (kind_min, max, _) = n.kind.port_bounds();
    let lower = st.net.port_no_lower_of(&n);
    match ocaml::int_of_string_opt(value) {
        None => bad(format!("{} expects an integer, got {}", q(field), q(value))),
        Some(p) if p == n.port_no => co_set(&name, kind, field, old, old, vec![]),
        Some(p) if p < lower => bad(format!(
            "a {kind} cannot have fewer than {lower} port(s) here: {}",
            if kind_min == max {
                "this kind of component has a fixed number of ports".to_string()
            } else if lower > kind_min {
                format!("cables are plugged too high for that, and this kind of component is sized by multiples of {kind_min} (user_level.ml:1872): freeing a port means removing its cable (del)")
            } else {
                "this is the minimum of this kind of component".to_string()
            }
        )),
        Some(p) if p > max => bad(format!("a {kind} cannot have more than {max} ports")),
        Some(p) => apply(st, &n.name.clone(), p),
    }
}

fn supported_kernels_and_distrib(net: &Network, i: usize) -> Option<(Vec<String>, String)> {
    let n = &net.nodes[i];
    if !n.kind.is_vm() {
        return None;
    }
    let ks = net.installations(n.kind).supported_kernels_of(&n.epithet);
    if ks.is_empty() {
        None
    } else {
        Some((ks, n.epithet.clone()))
    }
}

fn unsupported_kernel(net: &Network, i: usize, value: &str) -> Option<String> {
    let (ks, distrib) = supported_kernels_and_distrib(net, i)?;
    if ks.iter().any(|k| k == value) {
        return None;
    }
    Some(format!("the filesystem {} does not support the kernel {}; supported kernels: {}. The GUI dialog offers no other one either (gui_bricks.ml:540-541); a kernel outside this list produces a component that never boots", q(&distrib), q(value), ks.join(", ")))
}

fn unknown_distrib(net: &Network, i: usize, value: &str) -> Option<String> {
    let n = &net.nodes[i];
    if !n.kind.is_vm() {
        return None;
    }
    let ds = net.installations(n.kind).epithets();
    if ds.is_empty() || ds.iter().any(|d| d == value) {
        return None;
    }
    let pad = " ".repeat(16);
    Some(format!("no filesystem {} is installed here; installed filesystems: {}. The GUI dialog{pad}offers no other one either (gui_bricks.ml, distribution_choices); the model would{pad}have silently switched to a neighbour of the same family, as it does when loading{pad}a project that names an absent filesystem", q(value), ds.join(", ")))
}

const NO_VARIANT: [&str; 2] = ["", "aucune"];

fn unknown_variant(net: &Network, i: usize, value: &str) -> Option<String> {
    if NO_VARIANT.contains(&value) {
        return None;
    }
    let n = &net.nodes[i];
    if !n.kind.is_vm() {
        return None;
    }
    let inst = net.installations(n.kind);
    if !inst.exists(&n.epithet) {
        return None;
    }
    let vs = inst.variants_of(&n.epithet);
    if vs.iter().any(|v| v == value) {
        return None;
    }
    if vs.is_empty() {
        return Some(format!("no variant is installed for the filesystem {}: the only value it accepts is {} (no variant). The model would have dropped {} in silence, as it does when loading a project which names a variant that disappeared", q(&n.epithet), q("aucune"), q(value)));
    }
    Some(format!("no variant {} for the filesystem {}; available variants: {} (or {} for no variant). The GUI dialog offers no other one either; the model would have dropped it in silence, as it does when loading a project which names a variant that disappeared", q(value), q(&n.epithet), vs.join(", "), q("aucune")))
}

fn variant_lost(net: &Network, i: usize, value: &str) -> Option<String> {
    let n = &net.nodes[i];
    let v = n.variant.clone()?;
    if NO_VARIANT.contains(&v.as_str()) {
        return None;
    }
    let inst = net.installations(n.kind);
    if !inst.exists(value) {
        return None;
    }
    if inst.variants_of(value).contains(&v) {
        return None;
    }
    Some(format!("the component carries the variant {}, which does not exist for the filesystem {}; remove it first (set <name> variant aucune), then change the filesystem", q(&v), q(value)))
}

fn check_state(state: Option<&str>) -> Result<String, String> {
    let known = ["on", "off", "sleeping"];
    match state {
        None => Err(format!(
            "--state is required (one of: {})",
            known.join(", ")
        )),
        Some(s) if known.contains(&s) => Ok(s.to_string()),
        Some(s) => Err(format!(
            "no such state {} (expected one of: {})",
            q(s),
            known.join(", ")
        )),
    }
}

fn optional_choice(
    r: &Request,
    verb: &str,
    option_name: &str,
    what: &str,
    others: &[&str],
) -> Result<Option<String>, String> {
    if let Some((k, _)) = r
        .opts
        .iter()
        .find(|(k, _)| k != option_name && !others.contains(&k.as_str()))
    {
        return Err(format!("no option --{k} here; syntax: {}", syntax_of(verb)));
    }
    match (r.opt(option_name), r.arg_opt(1)) {
        (Some(_), Some(_)) => Err(format!(
            "the {what} is given twice (positional argument and --{option_name}): give it once"
        )),
        (Some(o), None) => Ok(Some(o.to_string())),
        (None, p) => Ok(p),
    }
}

fn cmd_help(verb: Option<String>) -> Reply {
    let selected: Vec<&(&str, Arity)> = match &verb {
        None => arity_table().iter().collect(),
        Some(v) => match arity_table().iter().find(|(x, _)| x == v) {
            Some(a) => vec![a],
            None => return unknown_command(v),
        },
    };
    let mut f = fields![
        "count" => J::I(selected.len() as i64),
        "commands" => J::L(selected.iter().map(|(v, a)| J::O(fields![
            "verb" => js(*v),
            "syntax" => js(a.syntax),
            "min_args" => J::I(a.min as i64),
            "max_args" => J::I(a.max as i64),
            "free_tail" => J::B(a.free_tail),
        ])).collect()),
    ];
    if verb.is_none() {
        f.extend(fields![
            "kinds" => jlist_str(&KNOWN_KINDS),
            "actions" => jlist_str(&KNOWN_ACTIONS),
            "beyond_gui" => jlist_str(&BEYOND_GUI),
            "logs" => jlist_str(&JOURNALS.iter().map(|(k, _)| *k).collect::<Vec<_>>()),
            "switch_tables" => jlist_str(&SWITCH_TABLES),
        ]);
    }
    ok(f)
}

struct Elig {
    name: String,
    kind: &'static str,
    state: &'static str,
    can: Vec<(&'static str, bool)>,
}

impl Elig {
    fn allowed(&self) -> Vec<&'static str> {
        self.can
            .iter()
            .filter(|(_, b)| *b)
            .map(|(a, _)| *a)
            .collect()
    }
    fn fields(&self) -> Fields {
        let allowed = self.allowed();
        let beyond: Vec<&str> = allowed
            .iter()
            .filter(|a| BEYOND_GUI.contains(a))
            .copied()
            .collect();
        fields![
            "name" => js(&self.name),
            "kind" => js(self.kind),
            "state" => js(self.state),
            "can" => jlist_str(&allowed),
            "beyond_gui" => jlist_str(&beyond),
        ]
    }
}

fn elig_node(net: &Network, n: &crate::model::Node) -> Elig {
    let s = n.state;
    Elig {
        name: n.name.clone(),
        kind: n.kind.name(),
        state: s.script_name(),
        can: vec![
            ("set", s.can_modify()),
            (
                "del",
                s.can_modify() && (crate::config::options().delete_allowed() || !net.has_run(n)),
            ),
            ("start", s.can_startup()),
            ("stop", s.can_gracefully_shutdown()),
            ("suspend", s.can_suspend()),
            ("resume", s.can_resume()),
            (
                "poweroff",
                crate::config::options().poweroff_allowed() && s.can_gracefully_shutdown(),
            ),
            ("restart", s.can_gracefully_shutdown()),
        ],
    }
}

fn elig_cable(c: &crate::model::Cable) -> Elig {
    let connected = c.is_connected();
    Elig {
        name: c.name.clone(),
        kind: "cable",
        state: c.state.script_name(),
        can: vec![
            ("set", true),
            ("del", true),
            ("suspend", connected),
            ("resume", !connected),
        ],
    }
}

fn json_of_vde_value(v: &crate::sim::V) -> J {
    use crate::sim::V;
    match v {
        V::S(s) => js(s),
        V::I(i) => J::I(*i),
        V::B(b) => J::B(*b),
        V::O(fs) => J::O(
            fs.iter()
                .map(|(k, v)| (k.clone(), json_of_vde_value(v)))
                .collect(),
        ),
        V::L(l) => J::L(l.iter().map(json_of_vde_value).collect()),
    }
}

fn json_of_vde_table(t: &crate::sim::VdeTable) -> J {
    J::O(fields![
        "name" => js(&t.name),
        "command" => js(&t.command),
        "ok" => J::B(t.code == 1000),
        "code" => J::I(t.code),
        "message" => js(&t.message),
        "count" => J::I(t.entries.len() as i64),
        "entries" => J::L(t.entries.iter().map(|row| J::O(row.iter().map(|(k, v)| (k.clone(), json_of_vde_value(v))).collect())).collect()),
        "lines" => jlist_str(&t.lines),
    ])
}

// ---- startup configuration targets ----------------------------------------------------------

#[derive(Clone)]
struct RcTarget {
    stem: String,
    public: String,
    service: bool,
}

fn rc_stems(fields: &[(String, String)]) -> Vec<(String, bool)> {
    let has = |k: &str| fields.iter().any(|(f, _)| f == k);
    fields
        .iter()
        .filter_map(|(k, _)| {
            let stem = k.strip_suffix("_active")?;
            if !has(&format!("{stem}_file")) {
                return None;
            }
            Some((
                stem.to_string(),
                has(&format!("{stem}_selected")) && has(&format!("{stem}_terminal")),
            ))
        })
        .collect()
}

fn rc_file_fields(fields: &[(String, String)]) -> Vec<String> {
    rc_stems(fields)
        .into_iter()
        .map(|(s, _)| format!("{s}_file"))
        .collect()
}

fn rc_targets(fields: &[(String, String)]) -> Vec<RcTarget> {
    let stems = rc_stems(fields);
    let shorten = |(stem, service): &(String, bool)| -> String {
        if *service {
            stem.strip_prefix("quagga_")
                .map(String::from)
                .unwrap_or_else(|| stem.clone())
        } else {
            stem.clone()
        }
    };
    stems
        .iter()
        .map(|s| {
            let short = shorten(s);
            let ambiguous = stems.iter().any(|(st, _)| *st == short)
                || stems.iter().filter(|x| shorten(x) == short).count() > 1;
            let public = if short == s.0 || ambiguous {
                s.0.clone()
            } else {
                short
            };
            RcTarget {
                stem: s.0.clone(),
                public,
                service: s.1,
            }
        })
        .collect()
}

fn rc_bool(fields: &[(String, String)], key: &str) -> bool {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v == "true")
        .unwrap_or(false)
}

fn rc_basename(t: &RcTarget, fields: &[(String, String)]) -> Option<String> {
    fields
        .iter()
        .find(|(k, _)| *k == format!("{}_file", t.stem))
        .map(|(_, v)| v.clone())
}

type RcState = ((bool, String), Option<(bool, bool)>);

fn rc_state_of(
    t: &RcTarget,
    contents: &[(String, String)],
    fields: &[(String, String)],
) -> RcState {
    let enabled = rc_bool(fields, &format!("{}_active", t.stem));
    let content = rc_basename(t, fields)
        .and_then(|b| {
            contents
                .iter()
                .find(|(k, _)| *k == b)
                .map(|(_, c)| c.clone())
        })
        .unwrap_or_default();
    let service = t.service.then(|| {
        (
            rc_bool(fields, &format!("{}_selected", t.stem)),
            rc_bool(fields, &format!("{}_terminal", t.stem)),
        )
    });
    ((enabled, content), service)
}

fn rc_target_of(
    kind: &str,
    name: &str,
    field: Option<&str>,
    fields: &[(String, String)],
) -> Result<RcTarget, String> {
    let targets = rc_targets(fields);
    let vocabulary = targets
        .iter()
        .map(|t| t.public.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let with_vocabulary = if targets.is_empty() {
        String::new()
    } else {
        format!("; here they are: {vocabulary}")
    };
    match field {
        None => {
            let plain: Vec<&RcTarget> = targets.iter().filter(|t| !t.service).collect();
            match plain.as_slice() {
                [t] => Ok((*t).clone()),
                [] => Err(format!("{} (kind {kind}) has no startup configuration: today a machine, a switch and a router have one{with_vocabulary}", q(name))),
                several => Err(format!("{} (kind {kind}) has several startup configuration fields ({}): name the one you mean", q(name), several.iter().map(|t| t.public.clone()).collect::<Vec<_>>().join(", "))),
            }
        }
        Some(f) => match targets.iter().find(|t| t.public == f || t.stem == f) {
            Some(t) => Ok(t.clone()),
            None => {
                if fields.iter().any(|(k, _)| k == f) {
                    Err(format!("the field {} is not a startup configuration (no {} beside it){with_vocabulary}", q(f), q(&format!("{f}_file"))))
                } else {
                    Err(format!(
                        "no startup configuration {} on {} (kind {kind}){with_vocabulary}",
                        q(f),
                        q(name)
                    ))
                }
            }
        },
    }
}

fn rc_service_fields(before: Option<(bool, bool)>, after: Option<(bool, bool)>) -> Fields {
    let Some((s, t)) = after else {
        return vec![];
    };
    let pair = |key: &str, was: Option<bool>, now: bool| -> Fields {
        match was {
            None => fields![key => J::B(now)],
            Some(w) => fields![format!("{key}_before") => J::B(w), key => J::B(now)],
        }
    };
    let mut f = pair("selected", before.map(|b| b.0), s);
    f.extend(pair("terminal", before.map(|b| b.1), t));
    f
}

fn co_rc_set(
    name: &str,
    kind: &str,
    field: &str,
    before: &RcState,
    after: &RcState,
    hostfs: Option<String>,
) -> Reply {
    let ((was_enabled, was), was_service) = before;
    let ((enabled, content), service) = after;
    let mut f = fields![
        "component" => js(name),
        "kind" => js(kind),
        "field" => js(field),
        "enabled_before" => J::B(*was_enabled),
        "enabled" => J::B(*enabled),
        "old_bytes" => J::I(ocaml::bytes_of_str(was).len() as i64),
        "bytes" => J::I(ocaml::bytes_of_str(content).len() as i64),
    ];
    f.extend(rc_service_fields(*was_service, *service));
    f.extend(fields![
        "changed" => J::B(before != after),
        "hostfs" => jopt(hostfs),
    ]);
    ok(f)
}

fn rc_contents_of(net: &Network, name: &str) -> Vec<(String, String)> {
    net.node_index(name)
        .map(|i| Network::rc_contents(&net.nodes[i]))
        .unwrap_or_default()
}

fn set_rc_content(net: &mut Network, i: usize, basename: &str, content: &str) -> bool {
    let n = &mut net.nodes[i];
    if let Some(rc) = n.rc.as_mut() {
        if rc.file == basename {
            rc.content = content.to_string();
            return true;
        }
    }
    for qg in n.quagga.iter_mut() {
        if qg.rc.file == basename {
            qg.rc.content = content.to_string();
            return true;
        }
    }
    false
}

fn hostfs_of(net: &Network, name: &str) -> Option<String> {
    let i = net.node_index(name)?;
    net.nodes[i]
        .kind
        .is_vm()
        .then(|| net.hostfs_of(name).display().to_string())
}

fn rc_content_of_file(path: &str) -> Result<String, String> {
    if !path.starts_with('/') {
        return Err(format!("--from expects an absolute path (got {})", q(path)));
    }
    let md = match std::fs::metadata(path) {
        Err(_) => return Err(format!("--from: no such file: {}", q(path))),
        Ok(m) => m,
    };
    if !md.is_file() {
        return Err(format!("--from: {} is not a regular file", q(path)));
    }
    if md.len() > MAX_RC_BYTES {
        return Err(format!(
            "--from: {} holds {} bytes, more than the {} allowed for a startup configuration",
            q(path),
            md.len(),
            MAX_RC_BYTES
        ));
    }
    std::fs::read(path)
        .map(|b| ocaml::string_of_bytes(&b))
        .map_err(|e| format!("--from: cannot read {}: {e}", q(path)))
}

// ---- treeview rendering ------------------------------------------------------------------

fn treeview_of<'a>(net: &'a Network, which: &str) -> &'a Treeview {
    match which {
        "ifconfig" => &net.ifconfig,
        "defects" => &net.defects,
        "history" => &net.history,
        _ => &net.documents,
    }
}

fn json_of_row(r: &Row, headers: &[&str]) -> J {
    let fs: Fields = headers
        .iter()
        .filter_map(|h| {
            r.get(h).map(|v| {
                (
                    h.to_string(),
                    match v {
                        Item::Str(s) | Item::Icon(s) => js(s),
                        Item::Check(b) => J::B(*b),
                    },
                )
            })
        })
        .collect();
    J::O(fields![
        "fields" => J::O(fs),
        "children" => J::L(r.children.iter().map(|c| json_of_row(c, headers)).collect()),
    ])
}

fn verdict_reply(v: Verdict, value: &str) -> Reply {
    match v {
        Verdict::Row(name) => err(
            "constraint_violated",
            format!("the treeview row constraint \"{name}\" refuses this write (the GUI refuses it too)"),
        ),
        Verdict::Column(h) => err(
            "constraint_violated",
            format!("the column {} does not accept {}", q(&h), q(value)),
        ),
    }
}

/// The session, for a command that chooses among what is installed ([`Inventory::is_old`]).
fn up_to_date(mut st: StateGuard<'_>) -> StateGuard<'_> {
    if st.inv.is_old() {
        st.look_again();
    }
    st
}

fn if_written(
    node: &str,
    port: &str,
    header: &str,
    old: &str,
    new: &str,
    restarted: bool,
) -> Reply {
    ok(fields![
        "node" => js(node),
        "port" => js(port),
        "field" => js(header),
        "old" => js(old),
        "new" => js(new),
        "changed" => J::B(old != new),
        "restarted" => J::B(restarted),
    ])
}

/// The state of a component that is on or sleeping.
fn running_state(net: &Network, name: &str) -> Option<DevState> {
    let i = net.node_index(name)?;
    Some(net.nodes[i].state).filter(|s| s.can_gracefully_shutdown())
}

/// The components that are on or sleeping.
fn running(st: &State) -> Vec<String> {
    st.net
        .nodes
        .iter()
        .filter(|n| n.state.can_gracefully_shutdown())
        .map(|n| n.name.clone())
        .collect()
}

fn restart_choice_required(name: &str, s: DevState) -> Reply {
    err("restart_choice_required", format!("{} is {}: the GUI asks here whether to reboot it, so the script must say --restart or --no-restart", q(name), s.script_name()))
}

fn components_running(names: &[String]) -> String {
    format!("the project cannot be written while components are on or sleeping ({}): their disks would be archived in mid-flight. Stop them first, or use \"close --save\", which shuts everything down and then saves.", names.join(", "))
}

fn all_cows(h: &Treeview) -> Vec<String> {
    let mut v: Vec<String> = h.all_rows().iter().map(|r| r.str("File name")).collect();
    v.sort();
    v.dedup();
    v
}

/// `delete_state` / `delete_states_except_this` of the history (a component with a single
/// state never gets here).
fn remove_history_state(net: &mut Network, id: &str, name: &str, except: bool) {
    fn prune(rows: &mut Vec<Row>, keep: &dyn Fn(&Row) -> bool) {
        let mut out = vec![];
        for mut r in rows.drain(..) {
            if keep(&r) {
                prune(&mut r.children, keep);
                out.push(r);
            } else {
                // the children of a removed state move up
                let mut ch = std::mem::take(&mut r.children);
                prune(&mut ch, keep);
                out.extend(ch);
            }
        }
        *rows = out;
    }
    let dir = net.states_dir();
    let id = id.to_string();
    let name = name.to_string();
    // `delete_states_except_this`: every state of the component but this one and its root
    // (`ListExtra.substract row_ids [root_id; row_id]`, treeview_history.ml), L2-23
    let root = net
        .history
        .all_rows()
        .iter()
        .find(|r| r.name() == Some(name.as_str()))
        .map(|r| r.id.clone());
    let victims: Vec<String> = net
        .history
        .all_rows()
        .iter()
        .filter(|r| {
            if except {
                r.name() == Some(name.as_str()) && r.id != id && Some(&r.id) != root.as_ref()
            } else {
                r.id == id
            }
        })
        .map(|r| r.str("File name"))
        .collect();
    for v in &victims {
        let _ = std::fs::remove_file(dir.join(v));
    }
    let keep = move |r: &Row| !victims.contains(&r.str("File name"));
    prune(&mut net.history.rows, &keep);
}

// ---- journals -------------------------------------------------------------------------------

type JournalEntry = (String, PathBuf, String);

fn journals_of(net: &Network, name: &str) -> Option<(Vec<JournalEntry>, &'static str)> {
    let wd = &net.working_dir;
    if let Some(i) = net.node_index(name) {
        let n = &net.nodes[i];
        if n.kind.is_vm() {
            let dir = net.hostfs_of(name);
            let mut es: Vec<JournalEntry> = JOURNALS
                .iter()
                .filter(|(k, _)| *k != "console" && *k != "terminal")
                .map(|(k, b)| {
                    let missing = match *k {
                        "commands" => "no interactive shell of this guest has typed a command yet: the history is appended at every prompt, so it appears with the first one",
                        "report" => "nobody has asked this guest for its state yet: run report on it, or let it shut down gracefully — the same producer also runs at the end of a session",
                        "exec" => "nothing has been run in this guest through the channel: this journal is written by exec, and by nothing else",
                        _ => "it has not been started since this project was opened, or its guest has not reached the end of its boot — see wait --ready",
                    };
                    (k.to_string(), dir.join(b), missing.to_string())
                })
                .collect();
            es.push((
                "console".into(),
                wd.join(format!("{name}-console.log")),
                "this session does not record consoles: restart Marionnet with --console-log (implied by --exam)".into(),
            ));
            es.push((
                "terminal".into(),
                wd.join(format!("{name}-terminal.log")),
                "this session does not record terminals: restart Marionnet with --terminal-log (implied by --exam)".into(),
            ));
            return Some((es, "a machine or a router serves the files its guest writes in its hostfs directory, plus the console and the terminal session Marionnet records for it"));
        }
        if n.kind == Kind::Switch {
            return Some((
                vec![(
                    "rc_config".into(),
                    wd.join(format!("{name}-rc_config.log")),
                    "it has not been started since this project was opened".into(),
                )],
                "a switch runs no guest system of its own: it boots nothing and has no console, so the only journal it has is what Marionnet sent to vde_switch as a startup configuration, and what vde_switch answered",
            ));
        }
        return Some((vec![], "it runs no guest system of its own and has no startup configuration either, hence no journal at all: log applies to a machine, a router or a switch"));
    }
    if net.cable_index(name).is_some() {
        return Some((vec![], "a cable runs no process of its own, hence writes no journal: log applies to a machine, a router or a switch"));
    }
    None
}

struct JournalRead {
    content: String,
    lines: usize,
    total: usize,
    dropped: usize,
    truncated: bool,
    bytes: u64,
    mtime: f64,
}

/// `Err(None)`: not found.
fn read_journal_tail(path: &Path, tail: usize) -> Result<JournalRead, Option<String>> {
    let refused = |why: &str| Some(format!("{} {why}", q(&path.display().to_string())));
    let md = std::fs::symlink_metadata(path).map_err(|_| None)?;
    if !md.is_file() {
        return Err(refused("is not a regular file"));
    }
    let mut raw = vec![];
    let (len, skipped) = guest_file(path)
        .and_then(|mut f| {
            let len = f.metadata().ok()?.len();
            let skipped = len.saturating_sub(MAX_JOURNAL_BYTES);
            f.seek(SeekFrom::Start(skipped)).ok()?;
            f.take(len - skipped).read_to_end(&mut raw).ok()?;
            Some((len, skipped))
        })
        .ok_or_else(|| refused("could not be read"))?;
    let mut lines: Vec<&[u8]> = raw.split(|&b| b == b'\n').collect();
    if lines.last() == Some(&&b""[..]) {
        lines.pop();
    }
    if skipped > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let (kept, bad): (Vec<&[u8]>, Vec<&[u8]>) = lines
        .into_iter()
        .partition(|l| std::str::from_utf8(l).is_ok());
    let total = kept.len();
    let served: Vec<&str> = kept
        .iter()
        .skip(total.saturating_sub(tail))
        .map(|l| std::str::from_utf8(l).unwrap_or(""))
        .collect();
    let content = if served.is_empty() {
        String::new()
    } else {
        served.join("\n") + "\n"
    };
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    Ok(JournalRead {
        lines: served.len(),
        content,
        total,
        dropped: bad.len(),
        truncated: skipped > 0 || total > tail,
        bytes: len,
        mtime,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arity_rules() {
        let e = |l: &str| match parse_request(l) {
            Some(Err(d)) => d,
            _ => String::new(),
        };
        assert_eq!(
            e("add machine"),
            "add expects 2 positional arguments, got 1 — usage: add <kind> <name> [--ports=<n>] [--<field>=<value>]…"
        );
        assert_eq!(
            e("status x"),
            "status takes no positional argument, got 1 — usage: status"
        );
        let r = parse_request("set m1 label Bonjour è ☃").unwrap().unwrap();
        assert_eq!(r.args, vec!["m1", "label", "Bonjour è ☃"]);
        let r = parse_request("exec m1 -- ls --all --timeout=3")
            .unwrap()
            .unwrap();
        assert_eq!(r.args, vec!["m1", "ls --all --timeout=3"]);
        assert!(parse_request("   ").is_none());
    }

    /// A machine gets what its image suggests, as far as a machine can.
    #[test]
    fn an_image_that_suggests_too_much_memory_gets_the_most() {
        let mut inv = Inventory::default();
        inv.machine.filesystems = [("large", 2048), ("small", 96)]
            .map(|(epithet, suggested)| crate::inventory::Filesystem {
                epithet: epithet.into(),
                supported_kernels: vec!["k".into()],
                memory_suggested: Some(suggested),
                ..Default::default()
            })
            .into();
        inv.machine.kernels = vec!["k".into()];
        inv.machine.default_filesystem = Some("small".into());
        let s = Server::new(State::new(Arc::new(inv))).unwrap();
        let ask = |line: &str| {
            let reply = s.dispatch(line).0.to_value();
            assert_eq!(reply["ok"], true, "{line}: {reply}");
            reply["fields"]["memory"].clone()
        };
        let tmp = tempfile::tempdir().unwrap();
        ask(&format!("new {}", tmp.path().join("p.mar").display()));
        assert_eq!(ask("add machine m1"), "96");
        assert_eq!(ask("add machine m2 --distrib=large"), "1024");
        assert_eq!(ask("add machine m3 --distrib=large --memory=64"), "64");
        // another one, by a script or a template, and by hand: up to what it suggests, never down
        let memory = || ask("get m1 memory");
        ask("set m1 distrib large");
        assert_eq!(memory(), "96");
        assert!(s.set_field("m1", "distrib", "small").is_ok());
        assert!(s.set_field("m1", "distrib", "large").is_ok());
        assert_eq!(memory(), "96");
        for (distribution, has, adjusted) in [("large", "1024", 1), ("small", "1024", 0)] {
            let reply = s.set_by_hand("m1", "distrib", distribution).to_value();
            assert_eq!(reply["adjusted"].as_array().map(Vec::len), Some(adjusted));
            assert_eq!(memory(), has);
        }
        ask("close --no-save");
    }

    #[test]
    fn a_request_that_fails_in_here_has_a_reply() {
        let of = |request: fn() -> (Reply, After)| {
            let (reply, after) = answered(request);
            assert!(matches!(after, After::Continue));
            reply.to_value()
        };
        let reply = of(|| panic!("no {}", "way"));
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"], "internal");
        assert_eq!(reply["detail"], "no way");
        assert_eq!(of(|| panic!("never"))["detail"], "never");
        assert_eq!(of(|| (bad("no"), After::Continue))["error"], "bad_argument");
    }

    #[test]
    fn json_like_the_oracle() {
        let mut out = vec![];
        J::O(fields!["a" => js("x\"y\n"), "b" => J::F(1.23456), "c" => J::Null]).write(&mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"a":"x\"y\n","b":1.235,"c":null}"#
        );
    }
}
