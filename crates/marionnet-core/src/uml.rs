// User-Mode Linux guests: command line, hostfs, taps, swap, mconsole, termination.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from the oracle's `uml_process` (`simulation_level.ml`), `mconsole.ml` and
//! `tap_provider.ml`. What a guest is given at boot — its argv, the `boot_parameters` file
//! and the scripts of its hostfs directory — and what is said to it on its management
//! console are part of the observable behaviour (L2-07, L2-09, L2-11, L2-18): the formats
//! are the oracle's to the byte. The guest-side scripts are the oracle's own files,
//! deposited verbatim.

use crate::ocaml::Rng;
use crate::sim::{Process, Spawner};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const GUEST_REPORT_DEADLINE: i64 = 45;
pub const UML_HIERARCHY_KILL_DEADLINE: f64 = 75.0;
/// How long a start waits for the kernel to serve its mconsole socket (see `Uml::spawn`).
pub const MCONSOLE_READY_DEADLINE: f64 = 5.0;

const RELAY_IPV6: &str = include_str!("scripts/marionnet-relay.00-ipv6.sh");
const RELAY_00: &str = include_str!("scripts/marionnet-relay.00-journal.sh");
const RELAY_ZZ: &str = include_str!("scripts/marionnet-relay.zz-journal.sh");
const REPORT: &str = include_str!("scripts/marionnet-report.sh");
const WATCH: &str = include_str!("scripts/marionnet-watch.sh");
const UML_XTERM: &str = include_str!("scripts/marionnet-uml-xterm.sh");
const TERMINAL_RECORD: &str = include_str!("scripts/marionnet-terminal-record.sh");

/// Run a command line through the shell, as the oracle's `Unix.system` calls do (the
/// programs it names are those the harness observes).
pub fn system(cmd: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Run a command line through the shell and capture its output.
pub fn run(cmd: &str) -> (String, bool) {
    match Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        Ok(o) => (
            String::from_utf8_lossy(&o.stdout).into_owned(),
            o.status.success(),
        ),
        Err(_) => (String::new(), false),
    }
}

/// Copy the disk that a machine starts from: whole, or not at all. On a part of it (the
/// temporary folder is full) the machine would run, and what is missing would be lost.
fn copy_disk(from: &Path, to: &Path) -> Result<(), NotStarted> {
    let [from, new] = [from, to].map(|p| quote(&p.display().to_string()));
    let (said, copied) = run(&format!("cp --sparse=always {from} {new} 2>&1"));
    if copied {
        return Ok(());
    }
    let _ = std::fs::remove_file(to);
    Err(NotStarted::NoRoom(said.trim().to_string()))
}

/// What a disk says of the image that it was made on.
struct MadeOn {
    image: PathBuf,
    mtime: i64,
    size: u64,
}

impl MadeOn {
    /// `None`: `disk` is not one, or not of a kind that is known here.
    fn read(disk: &Path) -> Option<MadeOn> {
        // (version 3 of `struct cow_header`, which every kernel here writes)
        let mut head = [0; 32 + 4096];
        let file = std::fs::File::open(disk).ok()?;
        file.read_exact_at(&mut head, 0).ok()?;
        let number = |at: usize, long: usize| {
            let bytes = head[at..at + long].iter();
            bytes.fold(0, |n, b| n << 8 | u64::from(*b))
        };
        let known =
            head.starts_with(b"OOOM\0\0\0\x03") && (number(20, 4), number(28, 4)) == (512, 0);
        let path = head[32..].split(|b| *b == 0).next().unwrap_or_default();
        known.then(|| MadeOn {
            image: PathBuf::from(std::ffi::OsStr::from_bytes(path)),
            mtime: number(8, 4) as i64,
            size: number(12, 8),
        })
    }

    /// A kernel takes a disk on the image that it is given, or else on the one that the disk
    /// names, when its date and its length are those of the image that it was made on.
    fn is_taken_on(&self, image: &Path) -> bool {
        [image, &self.image].into_iter().any(|file| {
            let is_it = |m: std::fs::Metadata| m.len() == self.size && m.mtime() == self.mtime;
            file.metadata().is_ok_and(is_it)
        })
    }
}

/// The bytes that this user can still write in a folder.
pub fn room_left(folder: &Path) -> Option<u64> {
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let known = unsafe { libc::statvfs(folder.as_ptr(), &mut st) } == 0;
    known.then(|| st.f_bavail as u64 * st.f_frsize as u64)
}

pub(crate) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

// ---- taps -------------------------------------------------------------------------------

static TAP_SEQ: AtomicU64 = AtomicU64::new(0);

fn tap_script() -> String {
    crate::config::gate("marionnet-tap.sh", "MARIONNET_TAP_SCRIPT")
}

/// `tap_command`: `sudo -n <gate> <args>`, through the shell, output captured.
pub fn tap_command(args: &str) -> Result<String, TapError> {
    let cmd = format!("sudo -n {} {args}", quote(&tap_script()));
    let (out, ok) = run(&format!("LC_ALL=C LANGUAGE= {cmd} 2>&1"));
    if ok {
        Ok(out)
    } else {
        let d = out.trim();
        Err(TapError(if d.is_empty() {
            format!("`{cmd}' failed")
        } else {
            format!("`{cmd}' failed: {d}")
        }))
    }
}

/// `fresh_tap_name`: `mtap<pid>-<seq>`.
pub fn fresh_tap_name() -> String {
    format!(
        "mtap{}-{}",
        std::process::id(),
        TAP_SEQ.fetch_add(1, Ordering::SeqCst)
    )
}

/// `make_eth42_tap`: the ghost tap that routes the guest's eth42 address. The second member of a
/// failure: is the address routed already?
fn make_eth42_tap(ip42: &str) -> Result<String, (TapError, bool)> {
    let tap = fresh_tap_name();
    match tap_command(&format!("create-ghost {tap} {ip42}")) {
        Ok(_) => Ok(tap),
        Err(e) => {
            let _ = tap_command(&format!("delete {tap}"));
            // who routes the address already? (`colliding_session_of_address`)
            let (route, _) = run(&format!(
                "LC_ALL=C LANGUAGE= ip -o route show {ip42}/32 2>&1"
            ));
            Err((e, route.contains(" dev ")))
        }
    }
}

/// The card of a guest that has none, and until it has its own.
const NO_TAP: &str = "wrong-tap-name";

/// The eth42 address of a component, and the tap that routes it. Every Marionnet gives the same
/// addresses, from the first one on: when another one is open and has it, this one takes the
/// next that is free. (The original leaves the machine without, and says it.)
fn ghost_network(id: u64) -> (String, String) {
    let own = ip42_of_id(id);
    let mut address = own.clone();
    for others in 1.. {
        match make_eth42_tap(&address) {
            Ok(tap) => return (address, tap),
            Err((_, true)) if others < 200 => address = ip42_of_id(id + 254 * others),
            Err(_) => break,
        }
    }
    (own, NO_TAP.into())
}

pub fn destroy_tap(tap: &str) {
    if tap != NO_TAP {
        let _ = tap_command(&format!("delete {tap}"));
    }
}

/// `purge_orphan_taps`: remove the taps of the Marionnet that were killed.
pub fn purge_orphan_taps() {
    for tap in crate::host::left_by_the_dead("mtap") {
        destroy_tap(&tap);
    }
}

/// The eth42 address of a component: `172.23.<id/255>.<id mod 254>` up to the 253rd
/// component, as the oracle; beyond, the third octet scales so that no two components
/// collide (Phase 3 decision 3).
pub fn ip42_of_id(id: u64) -> String {
    if id < 254 {
        let t = id % 65535;
        format!("172.23.{}.{}", t / 255, t % 254)
    } else {
        format!("172.23.{}.{}", id / 254, id % 254 + 1)
    }
}

fn random_mac_42(rng: &mut Rng) -> String {
    format!(
        "42:42:{:02x}:{:02x}:{:02x}:{:02x}",
        rng.int(256),
        rng.int(256),
        rng.int(256),
        rng.int(256)
    )
}

/// `get_ipv6_address_of`, else the link-local address predicted from the tap's MAC.
pub fn ipv6_of_tap(tap: &str) -> String {
    if let Ok(t) = std::fs::read_to_string("/proc/net/if_inet6") {
        for l in t.lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            if w.len() >= 6 && w[5] == tap && w[0].len() == 32 {
                let mut a = [0i64; 8];
                for (i, x) in a.iter_mut().enumerate() {
                    *x = i64::from_str_radix(&w[0][i * 4..i * 4 + 4], 16).unwrap_or(0);
                }
                return crate::net::ipv6_to_string(&a);
            }
        }
    }
    match std::fs::read_to_string(format!("/sys/class/net/{tap}/address")) {
        Ok(mac) => link_local_of_mac(mac.trim()).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

fn link_local_of_mac(mac: &str) -> Option<String> {
    let b: Vec<&str> = mac.split(':').collect();
    if b.len() != 6 || b[0].len() != 2 {
        return None;
    }
    let y = u8::from_str_radix(&b[0][1..2], 16).ok()? ^ 2;
    Some(format!(
        "fe80::{}{:x}{}:{}ff:fe{}:{}{}",
        &b[0][0..1],
        y,
        b[1],
        b[2],
        b[3],
        b[4],
        b[5]
    ))
    .map(|s| s.to_lowercase())
}

// ---- the guest's description ------------------------------------------------------------

/// One network interface of a guest, from the ifconfig treeview.
#[derive(Debug, Clone, Default)]
pub struct Iface {
    pub mac: String,
    pub mtu: String,
    pub ipv4: String,
    pub ipv4_gateway: String,
    pub ipv6: String,
    pub ipv6_gateway: String,
}

/// Everything the oracle's `uml_process` constructor is given.
#[derive(Debug, Clone)]
pub struct Guest {
    pub umid: String,
    pub id: u64,
    pub router: bool,
    pub kernel_file: PathBuf,
    pub kernel_console_arguments: Option<String>,
    pub init_system: String,
    pub ghostification: String,
    pub relay_script: Option<PathBuf>,
    pub rcfile_content: Option<String>,
    pub filesystem_file: PathBuf,
    pub cow_file: PathBuf,
    pub hostfs: PathBuf,
    pub working_dir: PathBuf,
    pub ifaces: Vec<Iface>,
    /// The inner hublets, one per interface.
    pub hublet_sockets: Vec<PathBuf>,
    pub memory: i64,
    pub console_no: i64,
    /// `xterm` for a machine, `none` for a router.
    pub console: String,
    pub show_unix_terminal: bool,
    /// The "kernel" is `marionnet-container` ([`crate::container`]).
    pub container: bool,
}

/// What the constructor computed: the processes are spawned later, by [`Uml::spawn`].
#[derive(Debug)]
pub struct Uml {
    pub umid: String,
    pub ip42: String,
    pub tap: String,
    pub swap: PathBuf,
    pub kernel: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub console_journal: Option<PathBuf>,
    /// The file of the disk state that this start has put in the history.
    pub cow_file: PathBuf,
    /// The disk that it starts from, if it is to be copied there.
    pub cow_source: Option<PathBuf>,
    pub process: Option<Process>,
    pub debug: bool,
    /// See [`Guest::container`]: no tap, no swap, no X server's access.
    pub container: bool,
    /// The folder of a container ([`crate::container::control_dir`]).
    pub folder: PathBuf,
    guest: Guest,
    /// It has a tap and a swap of this computer, to be given back.
    lent: bool,
}

/// Where a guest that runs listens to what Marionnet asks of it (mconsole).
#[derive(Debug, Clone)]
pub enum Console {
    /// A container's control socket.
    Container(PathBuf),
    /// A kernel's: it is in the folder that the kernel makes for itself, called as its umid.
    /// But two Marionnet that are open may each have a machine called m1: the second kernel,
    /// like one whose umid is too long, gives its folder another name. What says whose a folder
    /// is, is the pid in it.
    Kernel { umid: String, pid: u32 },
}

/// Write a script that the kernels run: in the project's folder, as the oracle, or where the
/// kernels have theirs if nothing can be run from there (a /tmp mounted `noexec`). There other
/// sessions may be reading it: it is put in place whole.
fn deposit(dir: &Path, name: &str, content: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let elsewhere = || folders_of_kernels().find(|f| made(f) && runs_programs(f));
    let dir = Some(dir.to_path_buf()).filter(|d| runs_programs(d));
    let p = dir.or_else(elsewhere)?.join(name);
    let new = p.with_extension(std::process::id().to_string());
    let written = std::fs::write(&new, content)
        .and_then(|()| std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)))
        .and_then(|()| std::fs::rename(&new, &p));
    written.is_ok().then_some(p)
}

/// `numeric_TZ`: the output of `date +%:z`.
fn numeric_tz() -> String {
    match Command::new("date")
        .arg("+%:z")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Err(_) => String::new(),
    }
}

fn netmask_of_cidr(c: i64) -> String {
    let m: u32 = if c <= 0 {
        0
    } else {
        u32::MAX << (32 - c.min(32))
    };
    format!(
        "{}.{}.{}.{}",
        m >> 24,
        (m >> 16) & 255,
        (m >> 8) & 255,
        m & 255
    )
}

fn iface_bindings(i: usize, f: &Iface) -> Vec<(String, String)> {
    let mut v = vec![];
    let x = &f.ipv4;
    match (
        crate::net::is_valid_ipv4(x),
        crate::net::ipv4_config_of_string(x),
    ) {
        (true, None) => v.push((format!("ipv4_address_eth{i}"), x.clone())),
        (false, Some(((a, b, c, d), cidr))) => {
            v.push((format!("ipv4_address_eth{i}"), format!("{a}.{b}.{c}.{d}")));
            v.push((format!("ipv4_netmask_eth{i}"), netmask_of_cidr(cidr)));
        }
        _ => {}
    }
    v.push((format!("mac_address_eth{i}"), f.mac.clone()));
    v.push((format!("mtu_eth{i}"), f.mtu.clone()));
    v.push((format!("ipv4_gateway_eth{i}"), f.ipv4_gateway.clone()));
    v.push((format!("ipv6_address_eth{i}"), f.ipv6.clone()));
    v.push((format!("ipv6_gateway_eth{i}"), f.ipv6_gateway.clone()));
    v
}

impl Uml {
    /// The oracle's `uml_process` constructor: swap name, argv, console journal, and the content
    /// of the hostfs directory. Its tap comes with [`Uml::spawn`]: nobody waits for `sudo`.
    pub fn prepare(g: Guest, cow_source: Option<PathBuf>, rng: &mut Rng) -> Uml {
        let o = crate::config::options();
        let swap = if g.container {
            PathBuf::new()
        } else {
            crate::sim::reserve_socket_name(&g.working_dir, "sparse-swap-", rng)
        };
        let console = if o.debug || g.show_unix_terminal {
            "xterm".to_string()
        } else {
            g.console.clone()
        };
        // A kernel waits for ever for a window that a script of ours cannot open: where there is
        // no terminal it finds that out by itself, and goes on without a console.
        let terminal = crate::config::marionnet_terminal();
        let window = terminal.clone().filter(|_| console == "xterm");
        let mut env: Vec<(String, String)> = vec![];
        let recording = if o.terminal_log {
            window.clone().and_then(|[binary, t, e]| {
                deposit(&g.working_dir, "marionnet-terminal-record", TERMINAL_RECORD).map(|r| {
                    env.push(("MARIONNET_TERMINAL_RECORD_BINARY".into(), binary));
                    env.push(("MARIONNET_TERMINAL_RECORD_EXEC_SWITCH".into(), e.clone()));
                    env.push((
                        "MARIONNET_TERMINAL_RECORD_LOG".into(),
                        g.working_dir
                            .join(format!("{}-terminal.log", g.umid))
                            .display()
                            .to_string(),
                    ));
                    (r, t, e)
                })
            })
        } else {
            None
        };
        let wrapping = window.and_then(|[binary, t, e]| {
            deposit(&g.working_dir, "marionnet-uml-xterm", UML_XTERM).map(|w| {
                let next = recording
                    .as_ref()
                    .map(|(r, _, _)| r.display().to_string())
                    .unwrap_or(binary);
                env.push((
                    "MARIONNET_UML_PORT_HELPER".into(),
                    crate::config::companion_binary_path("marionnet_uml_port_helper"),
                ));
                // the window's colours, for an xterm (not through the recorder)
                let colours = crate::config::xterm_colours();
                if recording.is_none()
                    && next.rsplit('/').next() == Some("xterm")
                    && !colours.is_empty()
                {
                    env.push(("MARIONNET_UML_XTERM_ARGS".into(), colours.join(" ")));
                }
                env.push(("MARIONNET_UML_XTERM_NEXT".into(), next));
                (w, t, e)
            })
        });
        let terminal_spec = match (&wrapping, &recording) {
            (Some((w, t, e)), _) => format!("{},{t},{e}", w.display()),
            (None, Some((r, t, e))) => format!("{},{t},{e}", r.display()),
            (None, None) => terminal.map_or("xterm,-T,-e".into(), |t| t.join(",")),
        };
        let image = path_for_a_kernel(&g);
        let mut args: Vec<String> = g
            .ifaces
            .iter()
            .zip(&g.hublet_sockets)
            .enumerate()
            .map(|(i, (f, h))| format!("eth{i}=daemon,{},unix,{}/ctl", f.mac, h.display()))
            .collect();
        args.push(format!("ubda={},{}", g.cow_file.display(), image.display()));
        if !g.container {
            args.push(format!("ubdb={}", swap.display()));
        }
        args.push(format!("umid={}", g.umid));
        if !g.container {
            args.extend([format!("mem={}M", g.memory), "root=98:0".into()]);
        }
        args.extend([
            format!("hostfs={}", g.hostfs.display()),
            format!("hostname={}", g.umid),
            format!("guestkind={}", if g.router { "router" } else { "machine" }),
            format!("xterm={terminal_spec}"),
        ]);
        if !g.container {
            let mac42 = random_mac_42(rng);
            args.push(format!("eth42=tuntap,{NO_TAP},{mac42},172.23.0.254"));
        }
        args.push(format!("debug_mode={}", if o.debug { "true" } else { "" }));
        // not in ~/.uml/<umid>: two sessions may each have a machine called m1
        let control = crate::container::control_dir(&g.working_dir, &g.umid);
        if g.container {
            args.push(format!("control={}", control.display()));
        } else {
            // it may have been a container before: what that one complained of is not its own
            let _ = std::fs::remove_dir_all(&control);
        }
        let mut head: Vec<String> = vec![format!("console_no={}", g.console_no)];
        head.push(format!("numeric_TZ={}", numeric_tz()));
        if let Some(tz) = crate::config::timezone() {
            head.push(format!("timezone={tz}"));
        }
        if let Some(k) = crate::config::keyboard_layout() {
            head.push(format!("keyboard_layout={k}"));
        }
        if o.exam {
            head.push("exam=1".into());
        }
        head.extend(args);
        let mut args = head;
        // the console
        let kname = g
            .kernel_file
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut console_args: Vec<String> = match &g.kernel_console_arguments {
            Some(a) => vec![a.clone()],
            None if kname.starts_with("linux-2.6.") => vec![
                "con=none".into(),
                format!("ssl={console}"),
                "console=ttyS0".into(),
            ],
            None => {
                let mut v = vec!["ssl=pts".to_string(), "con=none".into()];
                for i in 0..g.console_no.max(1) {
                    v.push(format!("con{i}={console}"));
                }
                v
            }
        };
        let series = kname
            .strip_prefix("linux-")
            .map(|r| {
                let mut p = r.split('.');
                format!("{}.{}", p.next().unwrap_or(""), p.next().unwrap_or(""))
            })
            .unwrap_or_default();
        let has_console = |v: &[String]| v.iter().any(|a| a.starts_with("console="));
        if series == "6.12" && g.init_system == "systemd" && !has_console(&console_args) {
            console_args.push("console=tty0".into());
        }
        let console_journal = o
            .console_log
            .then(|| g.working_dir.join(format!("{}-console.log", g.umid)));
        if let Some(j) = &console_journal {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(j);
            if has_console(&console_args) {
                let mut v = vec!["ssl0=null,fd:1".to_string(), "console=ttyS0".into()];
                if g.init_system == "systemd" {
                    v.push("systemd.mask=serial-getty@ttyS0.service".into());
                }
                v.extend(console_args);
                console_args = v;
            }
        }
        args.extend(console_args);
        if g.init_system == "systemd" {
            args.push("systemd.mask=systemd-networkd-wait-online.service".into());
            args.push("systemd.mask=getty.target".into());
        }
        make_hostfs_content(&g);
        Uml {
            umid: g.umid.clone(),
            ip42: ip42_of_id(g.id),
            tap: NO_TAP.into(),
            swap,
            kernel: g.kernel_file.clone(),
            args,
            env,
            console_journal,
            cow_file: g.cow_file.clone(),
            cow_source,
            process: None,
            debug: o.debug,
            container: g.container,
            folder: control,
            guest: g,
            lent: false,
        }
    }

    /// Why no kernel would start from what this guest has: its kernel or its image are being
    /// installed, or its disk was made on another image. The kernel does not say it, and a disk
    /// made now on half an image would be refused for ever.
    fn refused(&self) -> Option<String> {
        let image = &self.guest.filesystem_file;
        let escape = |file: &Path| crate::host::markup_escape(&file.display().to_string());
        for file in [&self.kernel, image] {
            if let Some(left) = crate::inventory::cut_short(file) {
                return Some(format!(
                    "Of {} there is only {left}: it is being installed, or its download stopped \
                     halfway ({} doctor says then how to download it again).",
                    escape(file),
                    crate::doctor::command_name(),
                ));
            }
        }
        let disk = self.cow_source.as_ref()?;
        let made_on = MadeOn::read(disk).filter(|m| !m.is_taken_on(image))?;
        let (what, instead) = if disk.parent() == self.cow_file.parent() {
            (
                "Its disk".to_string(),
                "To do without that disk, start it from its first state (Snapshots, Start in \
                 This State).",
            )
        } else {
            let variant = escape(Path::new(disk.file_name().unwrap_or_default()));
            (
                format!("Its variant {variant}"),
                "To do without it, choose another variant in its properties, or none.",
            )
        };
        let there = image.metadata().ok()?.len();
        let file = escape(image);
        Some(if there == made_on.size {
            let command = crate::doctor::date_command(image, made_on.mtime);
            format!(
                "{what} was made when {file} had another date, and User-Mode Linux refuses it now. \
                 If it is still the same file, it starts once that date is given back to \
                 it:\n\n<tt>{}</tt>\n\n{instead}",
                crate::host::markup_escape(&command),
            )
        } else {
            let sizes = crate::inventory::two_sizes(made_on.size, "long, and this one is", there);
            format!(
                "{what} was made on another {file}, {sizes}: User-Mode Linux refuses it. {instead}"
            )
        })
    }

    /// `uml_process#spawn`: the COW copy, the X server access, the swap, the kernel; before the
    /// last three, the tap and what the guest is told of it.
    pub fn spawn(&mut self, sp: &Spawner) -> Result<Process, NotStarted> {
        if let Some(why) = Some(&*self).filter(|u| !u.container).and_then(Uml::refused) {
            return Err(NotStarted::Refused(why));
        }
        if let Some(from) = &self.cow_source {
            copy_disk(from, &self.cow_file)?;
        }
        if !self.container {
            self.lent = true;
            (self.ip42, self.tap) = ghost_network(self.guest.id);
            for a in self.args.iter_mut().filter(|a| a.starts_with("eth42=")) {
                *a = a.replace(NO_TAP, &self.tap);
            }
        }
        write_boot_parameters(&self.guest, &self.ip42, &self.tap);
        if !self.container {
            let redirection = if self.debug {
                ""
            } else {
                " 1>/dev/null 2>/dev/null"
            };
            // (it would wait for ever for a screen that does not answer)
            if crate::screen::closed().is_none() {
                system(&format!("xhost +{}{redirection}", self.ip42));
            }
            let swap = self.swap.display().to_string();
            system(&format!(
                "dd if=/dev/zero bs=1024 seek={} count=1 of={}",
                1024 * 1024,
                quote(&swap)
            ));
            system(&format!(
                "export PATH=$PATH:/sbin:/usr/sbin:/usr/local/sbin; mkswap {}",
                quote(&swap)
            ));
        }
        let stdout = match &self.console_journal {
            Some(j) => std::fs::OpenOptions::new().append(true).open(j).ok(),
            None => None,
        };
        let mut env = self.env.clone();
        if let (false, Ok(Some(folder))) = (self.container, memory_folder()) {
            env.push(("TMPDIR".into(), folder.display().to_string()));
        }
        // (it plugs into them when it boots)
        for hublet in &self.guest.hublet_sockets {
            sp.wait_plugged(hublet);
        }
        let p = sp.spawn_full(
            &self.kernel.display().to_string(),
            &self.args,
            &env,
            stdout,
            !self.container,
        );
        let p = p.map_err(NotStarted::Kernel)?;
        // Not in the oracle, whose GUI thread is slow enough to hide it: the device is
        // declared `on' only once the kernel serves its mconsole (early in the boot), so a
        // `stop' right after a `start' reaches it at the first try (quirk Q-28).
        let t0 = std::time::Instant::now();
        self.process = Some(p.clone());
        while p.is_alive()
            && self.console().is_some_and(|c| c.socket().is_none())
            && t0.elapsed() < Duration::from_secs_f64(MCONSOLE_READY_DEADLINE)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(p)
    }

    /// `None`: it does not run.
    pub fn console(&self) -> Option<Console> {
        let pid = self.process.as_ref()?.pid;
        Some(if self.container {
            Console::Container(self.folder.join("mconsole"))
        } else {
            Console::Kernel {
                umid: self.umid.clone(),
                pid,
            }
        })
    }

    /// What follows `xterm … -e` for a terminal on a daemon of the guest (Quagga's).
    pub fn telnet_words(&self, port: u16) -> Vec<String> {
        if self.container {
            // its network is reached from inside: it has no eth42
            let program = self.kernel.display().to_string();
            let folder = self.folder.display().to_string();
            [&program, "telnet", &folder, &port.to_string(), "45"]
                .map(String::from)
                .to_vec()
        } else {
            vec![format!("marionnet_telnet.sh {} {port} 45", self.ip42)]
        }
    }

    /// Freeze the guest, or thaw it. A UML kernel is a process like another; a container is
    /// not, and is asked to do it.
    pub fn suspend(&self, on: bool) {
        match (&self.process, self.console()) {
            (Some(_), Some(c)) if self.container => {
                let _ = c.ask(if on { "stop" } else { "go" }, 5.0);
            }
            (Some(p), _) if on => p.stop(),
            (Some(p), _) => p.cont(),
            (None, _) => {}
        }
    }

    /// What it was lent is given back, once.
    fn cleanup(&mut self) {
        if !std::mem::take(&mut self.lent) {
            return;
        }
        system(&format!(
            "rm -f {}",
            quote(&self.swap.display().to_string())
        ));
        destroy_tap(&self.tap);
    }

    /// `gracefully_terminate`: arm the deferred hierarchy kill (75 s), then `cad` (5 tries,
    /// 1 s apart), else `halt` (3 tries, 2 s apart), else kill; wait for the end; clean up.
    /// `hurried`: it is powered off meanwhile, and the wait is over. (The original waits all the
    /// same.) Blocking: call it without holding the session lock.
    pub fn gracefully_terminate(&mut self, hurried: &AtomicBool) {
        let Some(console) = self.console() else {
            return;
        };
        let Some(p) = self.process.take() else { return };
        let pid = p.pid;
        let start = starttime(pid);
        let descendants = descendants_of(pid);
        {
            let p2 = p.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f64(UML_HIERARCHY_KILL_DEADLINE));
                if p2.is_alive() && starttime(pid) == start {
                    kill_descendants_then(pid);
                }
                for (d, t) in descendants {
                    if starttime(d).is_some() && starttime(d) == t {
                        unsafe {
                            libc::kill(d as i32, libc::SIGKILL);
                        }
                    }
                }
            });
        }
        p.stop_monitoring();
        let ok =
            console.ask_again(&p, "cad", 5, 1.0, 2.0) || console.ask_again(&p, "halt", 3, 2.0, 2.0);
        if !ok && p.is_alive() {
            kill_descendants_then(pid);
        }
        while p.is_alive() {
            if hurried.load(Ordering::SeqCst) {
                self.power_off(&console, &p);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.cleanup();
    }

    /// `terminate` (poweroff). A guest whose kernel never started, or ended, has only something to
    /// give back. Blocking, too.
    pub fn terminate(&mut self) {
        if let (Some(console), Some(p)) = (self.console(), self.process.take()) {
            p.stop_monitoring();
            self.power_off(&console, &p);
        }
        self.cleanup();
    }

    /// `sysrq e`, `sysrq i`, `halt`, then signals, until it has ended.
    fn power_off(&self, console: &Console, p: &Process) {
        let pid = p.pid;
        let _ = console.ask_again(p, "sysrq e", 1, 1.0, 2.0);
        let _ = console.ask_again(p, "sysrq i", 1, 1.0, 2.0);
        if !console.ask_again(p, "halt", 1, 1.0, 2.0) && p.is_alive() {
            kill_descendants_then(pid);
        }
        let allow = |secs: f64| {
            let t0 = Instant::now();
            while p.is_alive() && t0.elapsed().as_secs_f64() < secs {
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        // a container's disk state is written once it has ended: a large one takes its time
        allow(if self.container { 60.0 } else { 2.0 });
        while p.is_alive() {
            allow(2.0);
            unsafe {
                libc::kill(pid as i32, libc::SIGINT);
            }
            allow(2.0);
            for _ in 0..5 {
                if !p.is_alive() {
                    break;
                }
                unsafe {
                    libc::kill(pid as i32, libc::SIGKILL);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// A file of a guest's hostfs directory, to be read. The guest's root can put there what it
/// likes, and a link would be followed on this side: only a file of its own will do, not a link
/// to one of this computer, nor a pipe (whose reader would wait for ever).
pub(crate) fn guest_file(path: &Path) -> Option<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()
        .filter(|f| f.metadata().is_ok_and(|m| m.is_file()))
}

/// A new file there, with its content, in the place of what the guest had: never through a
/// link that its root left, or puts back meanwhile (a file of this computer would be written
/// over).
pub(crate) fn new_guest_file(
    path: &Path,
    content: impl AsRef<[u8]>,
    mode: u32,
) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let new = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path);
    new?.write_all(content.as_ref())
}

/// Give this user back what a guest's root took away: without its permissions, a hostfs could
/// be neither written for the next boot, nor archived with the project, nor removed. `false`:
/// something there belongs to someone else.
pub(crate) fn reopen(path: &Path) -> bool {
    let Ok(m) = path.symlink_metadata() else {
        return true;
    };
    let mut mine = m.uid() == unsafe { libc::geteuid() };
    let (mode, needed) = (m.mode() & 0o7777, if m.is_dir() { 0o700 } else { 0o400 });
    if mine && !m.is_symlink() && mode & needed != needed {
        let _ = std::fs::set_permissions(path, PermissionsExt::from_mode(mode | needed));
    }
    if m.is_dir() {
        for e in std::fs::read_dir(path).into_iter().flatten().flatten() {
            mine &= reopen(&e.path());
        }
    }
    mine
}

/// The image of a guest by a path that its kernel takes: its own or, if the images are in a folder
/// with a space in its name, say, that of a link to it in the working folder.
fn path_for_a_kernel(g: &Guest) -> PathBuf {
    let image = &g.filesystem_file;
    if crate::model::not_for_the_networks(image).is_none() {
        return image.clone();
    }
    let link = g.working_dir.join(format!("{}-image", g.umid));
    let _ = std::fs::remove_file(&link);
    match std::os::unix::fs::symlink(image, &link) {
        Ok(()) => link,
        Err(_) => image.clone(),
    }
}

/// Has this guest a card that its image would leave down, with an IPv6 address and no IPv4 one?
/// The images with systemd, the newer ones, bring it up; a container's cards are configured from
/// outside.
fn left_down_by_its_relay(g: &Guest) -> bool {
    let only_ipv6 = |f: &Iface| !f.ipv6.is_empty() && f.ipv4.is_empty();
    !g.container && g.init_system != "systemd" && g.ifaces.iter().any(only_ipv6)
}

/// The hostfs directory of a guest, written when its device is created.
fn make_hostfs_content(g: &Guest) {
    let h = &g.hostfs;
    let _ = std::fs::create_dir_all(h);
    reopen(h);
    let write = |name: &std::ffi::OsStr, content: &[u8], mode: u32| {
        let _ = new_guest_file(&h.join(name), content, mode);
    };
    if let Some((r, name)) = g
        .relay_script
        .as_ref()
        .and_then(|r| Some((r, r.file_name()?)))
    {
        if let (Ok(b), Ok(m)) = (std::fs::read(r), std::fs::metadata(r)) {
            write(name, &b, m.mode() & 0o777);
        }
    }
    let rc = g
        .rcfile_content
        .clone()
        .unwrap_or_else(|| "# Nothing to do this time\n".into());
    let deadline = format!("{GUEST_REPORT_DEADLINE}\n");
    for (name, content) in [
        ("marionnet-relay.rcfile", &*crate::ocaml::bytes_of_str(&rc)),
        ("marionnet-relay.00-journal", RELAY_00.as_bytes()),
        ("marionnet-relay.zz-journal", RELAY_ZZ.as_bytes()),
        ("marionnet-report", REPORT.as_bytes()),
        ("marionnet-watch", WATCH.as_bytes()),
        ("report_deadline", deadline.as_bytes()),
    ] {
        write(name.as_ref(), content, 0o666);
    }
    let relay_ipv6 = "marionnet-relay.00-ipv6";
    if left_down_by_its_relay(g) {
        write(relay_ipv6.as_ref(), RELAY_IPV6.as_bytes(), 0o666);
    } else {
        let _ = std::fs::remove_file(h.join(relay_ipv6));
    }
}

/// What a guest is told of its network cards, and of the way to this computer.
fn write_boot_parameters(g: &Guest, ip42: &str, tap: &str) {
    // (a container has no way to the screen)
    let screen = match g.container {
        true => "0.0".to_string(),
        false => crate::screen::for_a_guest(),
    };
    let mut bp = vec![("x11_display_number".to_string(), screen)];
    bp.push(("ethernet_interfaces_no".into(), g.ifaces.len().to_string()));
    for (i, f) in g.ifaces.iter().enumerate() {
        bp.extend(iface_bindings(i, f));
    }
    bp.extend([
        ("ip42".to_string(), ip42.to_string()),
        ("host_ipv4_address_eth42".into(), ip42.to_string()),
        ("host_ipv6_address_eth42".into(), ipv6_of_tap(tap)),
        ("hostname".into(), g.umid.clone()),
        ("init_system".into(), g.init_system.clone()),
    ]);
    if g.ghostification == "netns" {
        bp.push(("host_display_ip".into(), "172.23.0.254".into()));
    }
    let text: String = bp.iter().map(|(k, v)| format!("{k}='{v}'\n")).collect();
    let text = crate::ocaml::bytes_of_str(&text);
    let _ = new_guest_file(&g.hostfs.join("boot_parameters"), text, 0o777);
}

// ---- processes ---------------------------------------------------------------------------

/// Why a guest did not start.
pub enum NotStarted {
    /// The disk that it starts from could not be copied: why.
    NoRoom(String),
    /// Its kernel would refuse its disk, or its image: why, and what to do.
    Refused(String),
    /// Its kernel could not be run.
    Kernel(std::io::Error),
}

/// The start time of a process (`/proc/<pid>/stat`, field 22): identifies it against pid
/// recycling.
pub fn starttime(pid: u32) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = s.rsplit_once(')')?.1;
    rest.split_whitespace().nth(19)?.parse().ok()
}

fn ppid_of(pid: u32) -> Option<u32> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = s.rsplit_once(')')?.1;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Every descendant of a process, with its start time.
pub fn descendants_of(root: u32) -> Vec<(u32, Option<u64>)> {
    let pids: Vec<u32> = std::fs::read_dir("/proc")
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
                .collect()
        })
        .unwrap_or_default();
    let parents: Vec<(u32, u32)> = pids
        .iter()
        .filter_map(|&p| ppid_of(p).map(|pp| (p, pp)))
        .collect();
    let mut out: Vec<u32> = vec![];
    let mut frontier = vec![root];
    while let Some(x) = frontier.pop() {
        for (p, pp) in &parents {
            if *pp == x && !out.contains(p) {
                out.push(*p);
                frontier.push(*p);
            }
        }
    }
    out.into_iter().map(|p| (p, starttime(p))).collect()
}

/// `kill_descendants_then_myself`.
pub fn kill_descendants_then(pid: u32) {
    for _ in 0..2 {
        for (d, _) in descendants_of(pid) {
            unsafe {
                libc::kill(d as i32, libc::SIGKILL);
            }
        }
    }
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
}

// ---- mconsole ----------------------------------------------------------------------------

const MAGIC: u32 = 0xcafe_babe;
const VERSION: u32 = 2;
const MAX_DATA: usize = 512;
const HEADER: usize = 12;
static BIND_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Why an mconsole request failed (`Mconsole.error`).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum McError {
    #[error("no mconsole socket")]
    NoSocket,
    #[error("no answer")]
    NoAnswer,
    #[error("refused: {0}")]
    Refused(String),
    #[error("system error: {0}")]
    System(String),
}

/// A failure of the tap gate (`marionnet-tap.sh`): its words, verbatim.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct TapError(pub String);

/// Can a file made in this folder be mapped as a program? Not where it is mounted `noexec`.
fn runs_programs(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe {
        let mut fs: libc::statvfs = std::mem::zeroed();
        libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) == 0
            && libc::statvfs(path.as_ptr(), &mut fs) == 0
            && fs.f_flag & libc::ST_NOEXEC == 0
    }
}

/// The folder is there, or is made now.
fn made(folder: &Path) -> bool {
    std::fs::create_dir_all(folder).is_ok()
}

/// The folder where a UML kernel makes the file of its guest's memory, if left to itself
/// (arch/um/os-Linux/mem.c).
fn memory_folder_of_kernels() -> PathBuf {
    let of = |v| std::env::var_os(v).filter(|d| !d.is_empty());
    let chosen = ["TMPDIR", "TMP", "TEMP"].into_iter().find_map(of);
    let in_memory = || {
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
        let shm = mounts.lines().any(|l| l.contains(" /dev/shm tmpfs "));
        if shm { "/dev/shm" } else { "/tmp" }.into()
    };
    chosen.map_or_else(in_memory, PathBuf::from)
}

/// A UML kernel maps the memory of its guest as a program, and ends at once if the folder where
/// it keeps it is mounted `noexec`, as /dev/shm is in Docker and on hardened computers. The
/// folder to give it instead of its own, if that one will not do; an error if none does.
pub fn memory_folder() -> Result<Option<PathBuf>, String> {
    let common = ["/dev/shm", "/tmp", "/var/tmp"].map(PathBuf::from);
    let others = common.into_iter().chain(folders_of_kernels());
    memory_folder_instead_of(&memory_folder_of_kernels(), others, runs_programs)
}

fn memory_folder_instead_of(
    own: &Path,
    mut others: impl Iterator<Item = PathBuf>,
    will_do: impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, String> {
    if will_do(own) {
        return Ok(None);
    }
    let found = others.find(|f| made(f) && will_do(f));
    found.map(Some).ok_or_else(|| {
        format!(
            "{} is mounted noexec, and so is every other temporary folder: the kernel cannot \
             keep the memory of the machine there",
            own.display()
        )
    })
}

/// Where the kernels of this user make their folders (`uml_mconsole` looks there too).
fn folders_of_kernels() -> impl Iterator<Item = PathBuf> {
    let of = |variable| std::env::var_os(variable).map(PathBuf::from);
    let homes = [of("UML_DIR"), of("HOME").map(|h| h.join(".uml"))];
    let homes = homes.into_iter().flatten();
    homes.chain([PathBuf::from("/tmp/uml")])
}

/// The folder of the kernel `pid`, that was given this umid.
fn folder_of_kernel(umid: &str, pid: u32) -> Option<PathBuf> {
    let its_own = |f: &PathBuf| {
        let written = std::fs::read_to_string(f.join("pid"));
        written.is_ok_and(|t| t.trim().parse() == Ok(pid))
    };
    let named = folders_of_kernels().map(|d| d.join(umid)).find(its_own);
    named.or_else(|| {
        let all = folders_of_kernels().filter_map(|d| d.read_dir().ok());
        all.flatten().flatten().map(|e| e.path()).find(its_own)
    })
}

impl Console {
    fn socket(&self) -> Option<PathBuf> {
        let path = match self {
            Console::Container(path) => path.clone(),
            Console::Kernel { umid, pid } => folder_of_kernel(umid, *pid)?.join("mconsole"),
        };
        Some(path).filter(|p| p.exists())
    }

    /// One request, and its answer.
    pub fn ask(&self, cmd: &str, timeout: f64) -> Result<String, McError> {
        mconsole(&self.socket().ok_or(McError::NoSocket)?, cmd, timeout)
    }

    /// `gracefully_terminate_with_mconsole`: up to `tries` attempts, `delay` apart.
    fn ask_again(&self, p: &Process, cmd: &str, tries: u32, delay: f64, timeout: f64) -> bool {
        for _ in 0..tries {
            if self.ask(cmd, timeout).is_ok() {
                return true;
            }
            // (nobody will answer for a process that has ended)
            if p.ends_within(Duration::from_secs_f64(delay)) {
                break;
            }
        }
        false
    }
}

/// `Mconsole.command`: one request, one (possibly multi-part) answer.
fn mconsole(socket: &Path, cmd: &str, timeout: f64) -> Result<String, McError> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    let n = BIND_COUNTER.fetch_add(1, Ordering::SeqCst) + 1;
    let name = format!("marionnet-mconsole-{}-{n}", std::process::id());
    let addr = SocketAddr::from_abstract_name(name.as_bytes())
        .map_err(|e| McError::System(e.to_string()))?;
    let sock = UnixDatagram::bind_addr(&addr).map_err(|e| McError::System(e.to_string()))?;
    let mut req = vec![0u8; HEADER + MAX_DATA];
    let len = cmd.len().min(MAX_DATA - 1);
    req[0..4].copy_from_slice(&MAGIC.to_ne_bytes());
    req[4..8].copy_from_slice(&VERSION.to_ne_bytes());
    req[8..12].copy_from_slice(&(len as u32).to_ne_bytes());
    req[HEADER..HEADER + len].copy_from_slice(&cmd.as_bytes()[..len]);
    sock.send_to(&req, socket)
        .map_err(|e| McError::System(format!("sendto: {e}")))?;
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    let mut failed = false;
    let mut answer = String::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(McError::NoAnswer);
        }
        let _ = sock.set_read_timeout(Some(remaining));
        let mut buf = vec![0u8; HEADER + MAX_DATA];
        let got = match sock.recv(&mut buf) {
            Ok(n) => n,
            Err(_) => return Err(McError::NoAnswer),
        };
        if got < HEADER {
            break;
        }
        let err = u32::from_ne_bytes(buf[0..4].try_into().unwrap_or([0; 4]));
        let more = u32::from_ne_bytes(buf[4..8].try_into().unwrap_or([0; 4]));
        let data = &buf[HEADER..got];
        let stop = data.iter().position(|&b| b == 0).unwrap_or(data.len());
        answer.push_str(&String::from_utf8_lossy(&data[..stop]));
        failed |= err != 0;
        if more == 0 {
            break;
        }
    }
    if failed {
        Err(McError::Refused(answer))
    } else {
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_of_a_guest_is_kept_where_programs_run() {
        let d = tempfile::tempdir().unwrap();
        let [first, second] = ["1", "2"].map(|n| d.path().join(n));
        let others = || [&first, &second].map(PathBuf::from).into_iter();
        let its_own = d.path().join("own");
        let choose = |will_do: &Path| {
            memory_folder_instead_of(&its_own, others(), |f| f.starts_with(will_do))
        };
        assert_eq!(choose(d.path()), Ok(None));
        assert_eq!(choose(&second), Ok(Some(second.clone())));
        let none = choose(Path::new("/nowhere"));
        assert!(none.is_err_and(|e| e.contains("mounted noexec")));
        // (the folder of this test, which runs; and what this computer has mounted so)
        let here = std::env::current_exe().unwrap();
        assert!(runs_programs(here.parent().unwrap()));
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap();
        let mounts = mounts.lines().map(|m| m.split(' ').skip(1));
        let mounts = mounts.filter_map(|mut m| Some((m.next()?, m.nth(1)?)));
        // (of two on the same folder the last is what is seen)
        let seen: std::collections::BTreeMap<&str, &str> = mounts.collect();
        for (folder, _) in seen.iter().filter(|(_, how)| how.contains("noexec")) {
            assert!(!runs_programs(Path::new(folder)), "{folder}");
        }
    }

    #[test]
    fn only_a_file_of_the_guest_itself_is_read_or_written() {
        let d = tempfile::tempdir().unwrap();
        let [file, link, pipe] = ["f", "l", "p"].map(|n| d.path().join(n));
        std::fs::write(&file, "x").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let name = std::ffi::CString::new(pipe.display().to_string()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(guest_file(&file).is_some());
        for no in [&link, &pipe, &d.path().join("absent")] {
            assert!(guest_file(no).is_none(), "{}", no.display());
        }
        new_guest_file(&link, "y", 0o666).unwrap();
        let read = |p| std::fs::read_to_string(p).unwrap();
        assert_eq!((read(&file), read(&link)), ("x".into(), "y".into()));
    }

    #[test]
    fn a_guest_s_folder_that_its_root_closed_is_written_again() {
        let d = tempfile::tempdir().unwrap();
        let theirs = d.path().join("theirs");
        std::fs::write(&theirs, "x").unwrap();
        let hostfs = d.path().join("m1");
        let secret = hostfs.join("a/b/secret");
        std::fs::create_dir_all(secret.parent().unwrap()).unwrap();
        std::fs::write(&secret, "s").unwrap();
        std::os::unix::fs::symlink(&theirs, hostfs.join("boot_parameters")).unwrap();
        let mode = |p: &Path, m: u32| {
            std::fs::set_permissions(p, PermissionsExt::from_mode(m)).unwrap();
        };
        mode(&theirs, 0o444);
        mode(&secret, 0);
        mode(secret.parent().unwrap(), 0);
        mode(&hostfs, 0o555);
        assert!(reopen(&hostfs));
        // what the link leads to is left as it is
        let of = |p: &Path| p.metadata().unwrap().mode() & 0o777;
        assert_eq!(
            (of(&hostfs), of(&secret), of(&theirs)),
            (0o755, 0o400, 0o444)
        );
        new_guest_file(&hostfs.join("boot_parameters"), "y", 0o777).unwrap();
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "x");
    }

    #[test]
    fn ip42_is_the_oracles_then_scales() {
        assert_eq!(ip42_of_id(1), "172.23.0.1");
        assert_eq!(ip42_of_id(253), "172.23.0.253");
        assert_eq!(ip42_of_id(254), "172.23.1.1");
        assert_eq!(ip42_of_id(507), "172.23.1.254");
        assert_eq!(ip42_of_id(508), "172.23.2.1");
    }

    #[test]
    fn netmasks() {
        assert_eq!(netmask_of_cidr(24), "255.255.255.0");
        assert_eq!(netmask_of_cidr(16), "255.255.0.0");
        assert_eq!(netmask_of_cidr(0), "0.0.0.0");
    }

    #[test]
    fn link_local() {
        assert_eq!(
            link_local_of_mac("02:04:06:11:22:33").unwrap(),
            "fe80::0004:06ff:fe11:2233"
        );
    }
}
