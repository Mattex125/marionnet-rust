// What this host needs to run networks, checked and explained (`marionnet doctor`).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Every check names what fails, what it costs (which components will not run) and, when the
//! remedy is a command, the command for the distribution found in `/etc/os-release` (apt,
//! pacman or dnf). Nothing here changes the host: the one command run with privileges is the
//! oracle's own start-up probe, `sudo -n marionnet-tap.sh probe`, which never asks for a
//! password.

use crate::inventory::{cannot_run, CannotRun, Installations, Inventory};
use crate::uml::quote;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What there is not when no tap can be made: `eth42`, the card that joins a User-Mode Linux
/// guest to this computer, is one.
const NO_TAP: &str = if crate::container::UML_RUNS_HERE {
    "the guests cannot reach this computer, their graphical programs and the routers' Quagga \
     terminals do not open, no NAT or LAN bridge"
} else {
    "no NAT or LAN bridge"
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone)]
pub struct Check {
    pub level: Level,
    pub title: String,
    pub detail: String,
    /// A command that fixes it, for this distribution.
    pub fix: Option<String>,
    /// The packages missing (gathered into one install command at the end).
    pub packages: Vec<String>,
}

impl Check {
    fn ok(title: &str, detail: impl Into<String>) -> Check {
        Check {
            level: Level::Ok,
            title: title.into(),
            detail: detail.into(),
            fix: None,
            packages: vec![],
        }
    }
    fn bad(level: Level, title: &str, detail: impl Into<String>, fix: Option<String>) -> Check {
        Check {
            level,
            title: title.into(),
            detail: detail.into(),
            fix,
            packages: vec![],
        }
    }
}

/// The family of the distribution: it decides the package names and the install command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Debian,
    Arch,
    Fedora,
    Other,
}

/// The family and the pretty name, from an `os-release` text.
pub fn family_of(os_release: &str) -> (Family, String) {
    let field = |k: &str| {
        os_release
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{k}=")))
            .map(|v| v.trim().trim_matches('"').to_string())
            .unwrap_or_default()
    };
    let ids = format!("{} {}", field("ID"), field("ID_LIKE"));
    let has = |w: &str| ids.split_whitespace().any(|x| x == w);
    let family = if has("debian") || has("ubuntu") {
        Family::Debian
    } else if has("arch") {
        Family::Arch
    } else if has("fedora") || has("rhel") {
        Family::Fedora
    } else {
        Family::Other
    };
    let mut name = field("PRETTY_NAME");
    if name.is_empty() {
        name = "unknown distribution".into();
    }
    (family, name)
}

pub fn family() -> (Family, String) {
    let text = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    family_of(&text)
}

/// The package that provides `what` (a key of the table below) in a family.
pub fn package(f: Family, what: &str) -> &'static str {
    match (what, f) {
        // Fedora (45 at least) packages no VDE at all: it is built from the sources
        ("vde" | "unixterm" | "slirpvde", Family::Fedora) => "",
        ("vde" | "unixterm", _) => "vde2",
        // vde2 2.3.3 (Arch) no longer has it: the marionnet-rs packages build their own copy
        ("slirpvde", Family::Arch) => "",
        ("slirpvde", _) => "vde2",
        ("xterm", _) => "xterm",
        ("dot", _) => "graphviz",
        ("telnet", Family::Arch) => "inetutils",
        ("telnet", _) => "telnet",
        ("ip", Family::Fedora) => "iproute",
        ("ip", _) => "iproute2",
        ("sudo", _) => "sudo",
        ("lib32", Family::Debian) => "libc6-i386",
        ("lib32", Family::Arch) => "lib32-glibc",
        ("lib32", _) => "glibc.i686",
        ("podman", _) => "podman",
        ("newuidmap", Family::Debian) => "uidmap",
        ("newuidmap", Family::Fedora) => "shadow-utils",
        ("newuidmap", _) => "shadow",
        ("curl", _) => "curl",
        ("xz", Family::Debian) => "xz-utils",
        ("xz", _) => "xz",
        ("unzip", _) => "unzip",
        ("jq", _) => "jq",
        ("iptables", Family::Fedora) => "iptables-nft",
        ("iptables", _) => "iptables",
        ("dnsmasq", Family::Debian) => "dnsmasq-base",
        ("dnsmasq", _) => "dnsmasq",
        _ => "",
    }
}

/// The command that installs `pkgs` in a family.
pub fn install_command(f: Family, pkgs: &[String]) -> String {
    let list = pkgs.join(" ");
    match f {
        Family::Debian => format!("sudo apt install {list}"),
        Family::Arch => format!("sudo pacman -S --needed {list}"),
        Family::Fedora => format!("sudo dnf install {list}"),
        Family::Other => format!("install with your package manager: {list}"),
    }
}

/// `name` on the `PATH`, or in the system directories a user's `PATH` may lack.
pub fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        return Path::new(name).is_file().then(|| PathBuf::from(name));
    }
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .chain(["/usr/local/sbin", "/usr/sbin", "/sbin"].map(PathBuf::from))
        .map(|d| d.join(name))
        .find(|p| is_executable(p))
}

/// How to name this program in an instruction: `marionnet` when typing that starts this one,
/// its full path (`/usr/bin/marionnet`) when another `marionnet` comes first in the `PATH`
/// (an original Marionnet in /usr/local would answer the bare name, and not understand).
pub fn command_name() -> String {
    let mine = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("marionnet")))
        .filter(|p| p.is_file());
    let Some(mine) = mine else {
        return "marionnet".into();
    };
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    match which("marionnet") {
        Some(first) if !same(&first, &mine) => mine.display().to_string(),
        _ => "marionnet".into(),
    }
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn quiet_status(c: &mut Command) -> Option<i32> {
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .and_then(|s| s.code())
}

/// The programs Marionnet runs: (what, programs, level when missing, what it costs).
fn programs() -> Vec<(&'static str, Vec<String>, Level, &'static str)> {
    let p = crate::sim::vde_prefix();
    vec![
        (
            "vde",
            ["vde_switch", "wirefilter"]
                .iter()
                .map(|t| format!("{p}{t}"))
                .collect(),
            Level::Fail,
            "no switch, hub or cable can start",
        ),
        (
            "slirpvde",
            vec![crate::sim::slirpvde_program()],
            Level::Warn,
            "the world gateway (the guests' way to the Internet) cannot start",
        ),
        (
            "unixterm",
            vec![crate::sim::unixterm_program()],
            Level::Warn,
            "the switches' consoles do not open",
        ),
        (
            "xterm",
            vec!["xterm".into()],
            Level::Fail,
            "the machines have no console",
        ),
        (
            "telnet",
            vec!["telnet".into()],
            Level::Warn,
            "the routers' terminals do not open",
        ),
        (
            "dot",
            vec!["dot".into()],
            Level::Warn,
            "new components are not placed automatically, and the classic drawing is unavailable",
        ),
        ("ip", vec!["ip".into()], Level::Warn, NO_TAP),
        ("sudo", vec!["sudo".into()], Level::Warn, NO_TAP),
        (
            "unzip",
            vec!["unzip".into()],
            Level::Warn,
            "a Kathará lab's .zip cannot be imported (its unpacked folder still can)",
        ),
        (
            "jq",
            vec!["jq".into()],
            Level::Warn,
            "no NAT or LAN bridge can be built",
        ),
        (
            "iptables",
            vec!["iptables".into()],
            Level::Warn,
            "no NAT bridge can be built",
        ),
        (
            "dnsmasq",
            vec!["dnsmasq".into()],
            Level::Warn,
            "a NAT bridge gives no addresses (DHCP)",
        ),
    ]
}

fn check_programs(f: Family) -> Vec<Check> {
    programs()
        .into_iter()
        .map(|(what, progs, level, cost)| {
            let missing: Vec<&str> = progs
                .iter()
                .filter(|p| which(p).is_none())
                .map(|p| p.rsplit('/').next().unwrap_or(p))
                .collect();
            let title = format!("Programs: {}", progs_label(what));
            if missing.is_empty() {
                return Check::ok(&title, "installed");
            }
            let pkg = package(f, what).to_string();
            let detail = format!("missing {}: {cost}", missing.join(", "));
            if pkg.is_empty() {
                return Check::bad(
                    level,
                    &title,
                    if what == "slirpvde" && matches!(f, Family::Arch) {
                        format!(
                            "{detail} (vde2 no longer has it here: the marionnet-rs packages for \
                             Arch build it in /usr/lib/marionnet-rs; installed from the sources, \
                             build it with packaging/vde2/build-slirpvde.sh)"
                        )
                    } else {
                        format!("{detail} (no package of this distribution provides it)")
                    },
                    from_sources(what),
                );
            }
            Check {
                level,
                title,
                detail,
                fix: Some(install_command(f, std::slice::from_ref(&pkg))),
                packages: vec![pkg],
            }
        })
        .collect()
}

/// Where to get `what` when no package provides it. The current VDE sources (2.3.3) build
/// vde_switch, wirefilter and vdeterm, but no longer slirpvde: nothing to point at for it.
fn from_sources(what: &str) -> Option<String> {
    matches!(what, "vde" | "unixterm").then(|| format!("build VDE from its sources: {VDE_SOURCES}"))
}

const VDE_SOURCES: &str = "https://github.com/virtualsquare/vde-2";

fn progs_label(what: &str) -> &str {
    match what {
        "vde" => "VDE (switches, hubs, cables)",
        "slirpvde" => "slirpvde (world gateway)",
        "unixterm" => "unixterm (switch consoles)",
        "xterm" => "xterm (consoles)",
        "telnet" => "telnet (router terminals)",
        "dot" => "Graphviz (automatic layout)",
        "ip" => "iproute2 (taps)",
        "sudo" => "sudo (privileged helpers)",
        "unzip" => "unzip (Kathará .zip labs)",
        "jq" => "jq (NAT and LAN bridges)",
        "iptables" => "iptables (NAT bridge)",
        "dnsmasq" => "dnsmasq (NAT bridge)",
        _ => what,
    }
}

/// AMX, of recent Xeons: a processor state too large for the 64-bit UML kernels.
fn has_amx() -> bool {
    std::fs::read_to_string("/proc/cpuinfo")
        .is_ok_and(|t| t.split_whitespace().any(|w| w == "amx_tile"))
}

/// Why the UML kernel `file` cannot run a guest on this computer.
pub fn kernel_trouble(file: &Path) -> Option<String> {
    let doctor = format!("{} doctor says", command_name());
    if let Some(why) = cannot_run(file) {
        let file = file.display();
        return Some(format!(
            "the system cannot run {file}: {why}; {doctor} what to do"
        ));
    }
    let mut head = [0; 5];
    std::fs::File::open(file).ok()?.read_exact(&mut head).ok()?;
    (head == *b"\x7fELF\x02" && has_amx()).then(|| {
        format!(
            "the 64-bit User-Mode Linux kernel does not run on the processor of this computer, a \
             recent Xeon (AMX); {doctor} which machines do"
        )
    })
}

/// `containers`: some are installed.
fn check_arch(containers: bool) -> Check {
    let a = std::env::consts::ARCH;
    if a == "x86_64" && has_amx() {
        let what = "x86_64 with AMX (a recent Xeon): the 64-bit UML kernel cannot run guests on \
                    it; only the images with the 32-bit kernel do (Debian wheezy, the routers)";
        if containers {
            return Check::ok("Architecture", format!("{what}, and the containers"));
        }
        Check::bad(
            Level::Warn,
            "Architecture",
            what,
            Some(format!(
                "{0} images fetch --containers   (machines that are containers), or \
                 {0} images fetch --all   (adds the wheezy machine image)",
                command_name()
            )),
        )
    } else if a == "x86_64" {
        Check::ok("Architecture", a)
    } else {
        Check::ok(
            "Architecture",
            format!("{a}: the machines are containers (the User-Mode Linux ones are for x86)"),
        )
    }
}

/// The kernels of `inv`, and `more` of each kind of guests: files, each once.
fn files_of(inv: &Inventory, more: impl Fn(&Installations) -> Vec<PathBuf>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = [&inv.machine, &inv.router]
        .into_iter()
        .flat_map(|i| {
            let kernels = i.kernels.iter().map(|k| i.kernel_realpath(k));
            kernels.chain(more(i)).collect::<Vec<_>>()
        })
        .collect();
    files.sort();
    files.dedup();
    files
}

/// The kernels and the disk images of `inv` that are cut short, with what there is of each.
fn cut_short_images(inv: &Inventory) -> Vec<(PathBuf, String)> {
    let images = |i: &Installations| {
        let images = i.filesystems.iter().filter(|f| !i.is_container(&f.epithet));
        images.filter_map(|f| f.path.canonicalize().ok()).collect()
    };
    files_of(inv, images)
        .into_iter()
        .filter_map(|f| crate::inventory::cut_short(&f).map(|left| (f, left)))
        .collect()
}

/// `sudo`, for a command that changes `file`, when it is somebody else's.
fn sudo_for(file: &Path) -> &'static str {
    use std::os::unix::fs::MetadataExt;
    let mine = |m: std::fs::Metadata| m.uid() == unsafe { libc::geteuid() };
    if file.metadata().is_ok_and(mine) {
        ""
    } else {
        "sudo "
    }
}

/// A path as it is typed in a terminal: between quotes only if it needs them.
fn typed(file: &Path) -> String {
    let path = file.display().to_string();
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c);
    if path.chars().all(plain) {
        path
    } else {
        quote(&path)
    }
}

/// The command that gives `file` this date.
pub fn date_command(file: &Path, seconds: i64) -> String {
    format!("{}touch -d @{seconds} {}", sudo_for(file), typed(file))
}

/// The images of `inv` that have not the date of what was published, and the command that gives
/// it to them (a router's image can be a machine's: once each).
fn check_dates(inv: &Inventory) -> Vec<Check> {
    let mut seen = vec![];
    let mut out = vec![];
    for f in [&inv.machine, &inv.router]
        .into_iter()
        .flat_map(|i| &i.filesystems)
    {
        let (Some((_, published)), Ok(file)) = (f.wrong_date(), f.path.canonicalize()) else {
            continue;
        };
        if !seen.contains(&file) {
            out.push(Check::bad(
                Level::Warn,
                "Guest images",
                format!(
                    "{}: it has not the date that it was published with, so the machines of a \
                     project made elsewhere do not start",
                    file.display()
                ),
                Some(date_command(&file, published)),
            ));
            seen.push(file);
        }
    }
    out
}

/// The kernels of `inv` that the system cannot run: copied by hand without their permissions,
/// or to a folder where nothing runs. (The 32-bit C library has a line of its own.)
fn check_kernels(inv: &Inventory) -> Vec<Check> {
    let bad = |file: PathBuf| {
        let why = cannot_run(&file)?;
        let fix = match &why {
            CannotRun::Loader(_, "32-bit") => return None,
            CannotRun::Loader(..) => None,
            CannotRun::Mode => Some(format!("{}chmod a+rx {}", sudo_for(&file), typed(&file))),
            CannotRun::Noexec => {
                let place = file.parent().and_then(Path::parent).unwrap_or(&file);
                Some(format!(
                    "move {} to /usr/local/share (with sudo), or mount its disk without noexec",
                    place.display()
                ))
            }
        };
        let what = format!("{}: the system cannot run it: {why}", file.display());
        Some(Check::bad(Level::Fail, "Guest images", what, fix))
    };
    files_of(inv, |_| vec![])
        .into_iter()
        .filter_map(bad)
        .collect()
}

/// The command that downloads `file` again, a kernel or an image that is cut short.
fn download_again(file: &Path) -> String {
    let all = if file.to_string_lossy().contains("wheezy") {
        " --all"
    } else {
        ""
    };
    fetch_beside(file, all).unwrap_or_else(|| "remove it, and install it again".into())
}

/// The command that downloads `what` where `file` is (`None`: nothing is downloaded there).
fn fetch_beside(file: &Path, what: &str) -> Option<String> {
    let place = file.parent().and_then(Path::parent);
    let fetch = format!("{} images fetch", command_name());
    let mine = std::env::var_os("HOME").and_then(|h| {
        Path::new(&h)
            .join(".local/share/marionnet")
            .canonicalize()
            .ok()
    });
    if place.is_some() && place == mine.as_deref() {
        Some(format!("{fetch}{what}"))
    } else if place == Some(Path::new("/usr/local/share/marionnet")) {
        Some(format!("sudo {fetch} --system{what}"))
    } else {
        None
    }
}

/// The User-Mode Linux images.
fn check_images(f: Family, inv: &Inventory) -> Vec<Check> {
    let place = inv.place.display();
    let fetch = Some(format!("{} images fetch", command_name()));
    let mut out = vec![];
    // a configuration file that sends the search elsewhere (an original Marionnet's)
    for key in [
        "MARIONNET_PREFIX",
        "MARIONNET_KERNELS_PATH",
        "MARIONNET_FILESYSTEMS_PATH",
    ] {
        if let Some(file) = crate::config::variable_source(key) {
            out.push(Check::bad(
                Level::Warn,
                "Configuration",
                format!(
                    "{key} is set by {}: the images are looked for there first",
                    file.display()
                ),
                None,
            ));
        }
    }
    let uml = |i: &Installations| {
        i.filesystems
            .iter()
            .map(|f| f.epithet.clone())
            .filter(|e| !i.is_container(e))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let kernels: Vec<String> = inv
        .machine
        .kernels
        .iter()
        .filter(|k| *k != crate::container::KERNEL)
        .cloned()
        .collect();
    if kernels.is_empty() {
        out.push(Check::bad(
            Level::Fail,
            "Guest images",
            format!("no UML kernel found (looked in {place} and the other installation places)"),
            fetch,
        ));
        return out;
    }
    let (machines, routers) = (uml(&inv.machine), uml(&inv.router));
    let alone = [&inv.machine.without_kernel, &inv.router.without_kernel];
    for image in alone.into_iter().flatten() {
        let name = image.file_name().unwrap_or_default().to_string_lossy();
        let kernels = " --only kernels_";
        out.push(Check::bad(
            Level::Fail,
            "Guest images",
            format!("{name}: no kernel that it is for (SUPPORTED_KERNELS in {name}.conf)"),
            fetch_beside(image, kernels).or_else(|| fetch.as_ref().map(|f| f.clone() + kernels)),
        ));
    }
    if machines.is_empty() && !inv.machine.without_kernel.is_empty() {
        // said above
    } else if machines.is_empty() {
        out.push(Check::bad(
            Level::Fail,
            "Guest images",
            format!("kernels in {place}, but no machine filesystem"),
            fetch.clone(),
        ));
    } else {
        out.push(Check::ok(
            "Guest images",
            format!(
                "{place}: kernels {}; machines {machines}; routers {}",
                kernels.join(", "),
                if routers.is_empty() { "none" } else { &routers }
            ),
        ));
    }
    out.extend(check_kernels(inv));
    let cut = cut_short_images(inv);
    out.extend(cut.into_iter().map(|(file, left)| {
        let what = format!(
            "{}: there is only {left}, its download stopped halfway",
            file.display()
        );
        Check::bad(
            Level::Fail,
            "Guest images",
            what,
            Some(download_again(&file)),
        )
    }));
    out.extend(check_dates(inv));
    if inv.router.filesystems.is_empty() && inv.router.without_kernel.is_empty() {
        out.push(Check::bad(
            Level::Warn,
            "Router images",
            "no router filesystem: routers cannot be started",
            fetch,
        ));
    }
    // the 32-bit kernel of the router images needs the 32-bit C library
    if kernels.iter().any(|k| k.ends_with("-i386")) {
        let loader = ["/lib/ld-linux.so.2", "/usr/lib/ld-linux.so.2"]
            .iter()
            .any(|p| Path::new(p).exists());
        if loader {
            out.push(Check::ok("32-bit C library", "installed (32-bit kernels)"));
        } else {
            let pkg = package(f, "lib32").to_string();
            let fix = match f {
                Family::Arch => format!(
                    "enable the [multilib] repository in /etc/pacman.conf, then: sudo pacman -Syu {pkg}"
                ),
                _ => install_command(f, std::slice::from_ref(&pkg)),
            };
            out.push(Check {
                level: Level::Warn,
                title: "32-bit C library".into(),
                detail: "missing: the 32-bit kernels (the router images) cannot start".into(),
                fix: Some(fix),
                packages: if f == Family::Arch { vec![] } else { vec![pkg] },
            });
        }
    }
    out
}

/// The first of 65536 subordinate ids that nobody has: after the last of those given (`given`:
/// /etc/subuid and /etc/subgid, lines `user:first:count`). Two users with the same ones would
/// be one another's guests.
fn free_ids(given: &str) -> u64 {
    given
        .lines()
        .filter_map(|l| {
            let mut w = l.split(':').skip(1).map(|n| n.trim().parse::<u64>());
            Some(w.next()?.ok()? + w.next()?.ok()?)
        })
        .fold(100_000, u64::max)
}

/// Can the machines be containers? Podman as this user, what the kernel allows, our AppArmor
/// profile. `needed`: nothing else runs machines here, so a failure is one.
pub fn check_containers(f: Family, needed: bool) -> Vec<Check> {
    let level = if needed { Level::Fail } else { Level::Warn };
    let mut out = vec![];
    let title = "Containers";
    let missing: Vec<String> = ["podman", "newuidmap"]
        .into_iter()
        .filter(|p| which(p).is_none())
        .map(|p| package(f, p).to_string())
        .collect();
    if !missing.is_empty() {
        out.push(Check {
            level,
            title: title.into(),
            detail: format!(
                "missing {}: no machine can be a container",
                missing.join(", ")
            ),
            fix: Some(install_command(f, &missing)),
            packages: missing,
        });
        return out;
    }
    let root = unsafe { libc::geteuid() } == 0;
    // one question for all: does Podman work, may this user make namespaces, with how many ids?
    match crate::container::ask_podman(&["unshare", "cat", "/proc/self/uid_map"]) {
        Err(e) if e.starts_with(crate::container::NO_ANSWER) => {
            let what = format!("{e}. Until it does, no machine that is a container starts");
            out.push(Check::bad(level, title, what, None))
        }
        // (to root Podman refuses `unshare`: nothing is learnt from it)
        _ if root => out.push(Check::ok(title, "Podman, as root")),
        Err(e) => {
            // it names the remedy itself, when all that it ran was killed behind its back
            let remedy = "podman system migrate";
            let fix = e.contains(remedy).then(|| remedy.to_string());
            let what = format!("Podman cannot make one for you: {e}");
            out.push(Check::bad(level, title, what, fix))
        }
        Ok(map) if crate::container::ids_of(&map) < 65536 => {
            let user = std::env::var("USER").unwrap_or_else(|_| "$USER".into());
            let given = ["/etc/subuid", "/etc/subgid"]
                .map(|f| std::fs::read_to_string(f).unwrap_or_default())
                .join("\n");
            let first = free_ids(&given);
            let ids = format!("{first}-{}", first + 65_535);
            out.push(Check::bad(
                level,
                title,
                "you have no subordinate ids (/etc/subuid, /etc/subgid): the users inside a \
                 machine cannot exist",
                Some(format!(
                    "sudo usermod --add-subuids {ids} --add-subgids {ids} {user} \
                     && podman system migrate"
                )),
            ))
        }
        Ok(_) => out.push(Check::ok(title, "Podman makes them for you, without root")),
    }
    let Some(program) = crate::container::program() else {
        out.push(Check::bad(
            level,
            title,
            format!("{} is not installed", crate::container::PROGRAM),
            Some("reinstall the marionnet-rs package".into()),
        ));
        return out;
    };
    if !crate::container::has_ipv6() {
        let at_boot = std::fs::read_to_string("/proc/cmdline")
            .is_ok_and(|l| l.split_whitespace().any(|w| w == "ipv6.disable=1"));
        out.push(Check::bad(
            Level::Warn,
            "IPv6",
            "turned off in the kernel of this computer, which is also that of the machines that \
             are containers: they have none, and the P4 switches of Kathará do not start",
            at_boot.then(|| {
                "take ipv6.disable=1 off the kernel's command line, in the configuration of the \
                 boot loader (GRUB: /etc/default/grub, then update-grub), and restart"
                    .into()
            }),
        ));
    }
    let confined = std::fs::read_to_string("/sys/module/apparmor/parameters/enabled")
        .is_ok_and(|t| t.trim() == "Y");
    if confined {
        let label = crate::uml::run(&format!(
            "{} confinement",
            crate::uml::quote(&program.display().to_string())
        ))
        .0;
        if label.starts_with(crate::container::PROGRAM) {
            out.push(Check::ok(
                "AppArmor",
                "the profile of the machines is loaded",
            ));
        } else {
            let profile = "/etc/apparmor.d/marionnet-container";
            out.push(Check::bad(
                Level::Warn,
                "AppArmor",
                "the profile of the machines is not loaded: this computer's own profiles take \
                 hold of the machines' programs (tcpdump cannot write a file, for one)",
                Some(if Path::new(profile).exists() {
                    format!("sudo apparmor_parser -r {profile}")
                } else {
                    "reinstall the marionnet-rs package".into()
                }),
            ));
        }
    }
    out
}

/// The container images that are installed, each still on this computer.
fn check_container_images(inv: &Inventory, needed: bool) -> Vec<Check> {
    let title = "Container images";
    let level = if needed { Level::Fail } else { Level::Warn };
    let fetch = Some(format!(
        "{} images fetch{}",
        command_name(),
        if needed { "" } else { " --containers" }
    ));
    let mut names = vec![];
    let mut gone = vec![];
    let mut trouble = None;
    for (kind, i) in [("machines", &inv.machine), ("routers", &inv.router)] {
        let here: Vec<&crate::inventory::Filesystem> = i
            .filesystems
            .iter()
            .filter(|f| i.is_container(&f.epithet))
            .collect();
        if here.is_empty() {
            continue;
        }
        let list: Vec<String> = here.iter().map(|f| f.epithet.clone()).collect();
        names.push(format!("{kind} {}", list.join(", ")));
        for f in here {
            let Some(image) = crate::container::image_of_file(&f.path) else {
                gone.push(f.path.display().to_string());
                continue;
            };
            match crate::container::has_image(&image) {
                Ok(true) => {}
                Ok(false) => gone.push(crate::container::images::short_name(&image)),
                Err(e) => trouble = Some(e),
            }
        }
    }
    gone.sort();
    gone.dedup();
    let mut out = vec![];
    if names.is_empty() {
        out.push(Check::bad(
            level,
            title,
            "none: machines and routers cannot start",
            fetch.clone(),
        ));
        return out;
    }
    if let Some(e) = trouble {
        let what = format!("Podman cannot tell whether they are here: {e}");
        out.push(Check::bad(level, title, what, None));
    } else if gone.is_empty() {
        out.push(Check::ok(title, names.join("; ")));
    } else {
        out.push(Check::bad(
            level,
            title,
            format!("no longer on this computer: {}", gone.join(", ")),
            fetch.clone(),
        ));
    }
    if inv.router.filesystems.is_empty() {
        out.push(Check::bad(
            Level::Warn,
            "Router images",
            "none: routers cannot be started",
            fetch,
        ));
    }
    out
}

/// `containers`: the machines are, or can be, containers, whose network cards it makes.
fn check_tun(containers: bool) -> Check {
    let (level, cost) = if containers {
        (Level::Fail, "the machines have no network cards")
    } else {
        (Level::Warn, NO_TAP)
    };
    let tun = Path::new("/dev/net/tun");
    if !tun.exists() {
        return Check::bad(
            level,
            "/dev/net/tun",
            format!("missing: {cost}"),
            Some("sudo modprobe tun".into()),
        );
    }
    let c = std::ffi::CString::new("/dev/net/tun").unwrap_or_default();
    // SAFETY: a valid NUL-terminated path, no pointer kept
    let rw = unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) } == 0;
    if rw {
        Check::ok("/dev/net/tun", "usable")
    } else {
        Check::bad(
            level,
            "/dev/net/tun",
            format!("not readable and writable by you: {cost}"),
            Some("sudo chmod 0666 /dev/net/tun".into()),
        )
    }
}

fn check_gates() -> Vec<Check> {
    let tap = crate::config::gate("marionnet-tap.sh", "MARIONNET_TAP_SCRIPT");
    let sudoers = crate::host::sudoers_script();
    let Some(tap_path) = which(&tap) else {
        return vec![Check::bad(
            Level::Warn,
            "Privileged helpers",
            format!("marionnet-tap.sh is not installed: {NO_TAP} (everything else works)"),
            Some("reinstall the marionnet-rs package".into()),
        )];
    };
    let user = std::env::var("USER").unwrap_or_else(|_| "$USER".into());
    let probe = if which("sudo").is_some() {
        quiet_status(
            Command::new("sudo")
                .args(["-n", "--"])
                .arg(&tap_path)
                .arg("probe"),
        )
    } else {
        None
    };
    if probe == Some(0) {
        vec![Check::ok(
            "Privileged helpers",
            format!("{} usable without a password", tap_path.display()),
        )]
    } else {
        vec![Check::bad(
            Level::Warn,
            "Privileged helpers",
            format!("no sudoers rule for you: {NO_TAP} (everything else works)"),
            Some(format!(
                "sudo {sudoers} install {user}    (`install --enable-natbridge {user}` grants \
                 the NAT bridge too)"
            )),
        )]
    }
}

/// Another `marionnet` earlier in the `PATH` than this one (an original Marionnet built in
/// /usr/local, a launcher in ~/.local/bin or ~/bin): it is what a terminal starts (the menu
/// entry names this one by its full path); likewise for the gates a bare `sudo
/// marionnet-sudoers.sh` runs. The fix renames it, never deletes it.
fn check_shadowing() -> Option<Check> {
    let me = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = me.parent()?.to_path_buf();
    let mut found = vec![];
    let mut renames = vec![];
    for name in ["marionnet", "marionnet-sudoers.sh", "marionnet-tap.sh"] {
        let ours = dir.join(name);
        if !ours.is_file() {
            continue;
        }
        if let Some(first) = which(name) {
            let first_c = first.canonicalize().unwrap_or(first.clone());
            let ours_c = ours.canonicalize().unwrap_or(ours.clone());
            if first_c != ours_c {
                found.push(format!("{} (not {})", first.display(), ours.display()));
                let writable = first.parent().is_some_and(|d| {
                    std::ffi::CString::new(d.as_os_str().as_encoded_bytes())
                        .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
                });
                renames.push(format!(
                    "{}mv {} {}-original",
                    if writable { "" } else { "sudo " },
                    first.display(),
                    first.display()
                ));
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    Some(Check::bad(
        Level::Warn,
        "Another Marionnet",
        format!(
            "found first in the PATH: {}. Typed by name, these commands start that one (an \
             original Marionnet, or another launcher) instead of this one. Renaming it keeps it \
             usable under its new name; or type this one's full path",
            found.join(", ")
        ),
        Some(renames.join("; ")),
    ))
}

fn check_working_directory(folders: Vec<PathBuf>) -> Check {
    let title = "Working directory";
    let mut refused = vec![];
    for tmp in folders {
        let why = crate::model::why_not_temporary(&tmp).or_else(|| why_not_a_file(&tmp));
        match why {
            Some(why) => refused.push(format!("{}: {why}", tmp.display())),
            None if refused.is_empty() => return check_sparse_files(title, &tmp),
            None => {
                let instead = tmp.display();
                refused.push(format!("projects are unpacked in {instead} instead"));
                let fix = format!("export MARIONNET_TMPDIR={instead}");
                return Check::bad(Level::Warn, title, refused.join("; "), Some(fix));
            }
        }
    }
    let fix = "export MARIONNET_TMPDIR=FOLDER   (a writable one, with free space)".into();
    Check::bad(Level::Fail, title, refused.join("; "), Some(fix))
}

/// What sessions that died left: only said when there is something.
fn check_unsaved_work() -> Option<Check> {
    let found = crate::recovery::unsaved_work();
    let of = |l: &crate::recovery::Leftover| {
        format!("{} ({}, in {})", l.name(), l.when(), l.dir.display())
    };
    let found: Vec<String> = found.iter().map(of).collect();
    (!found.is_empty()).then(|| {
        Check::bad(
            Level::Warn,
            "Unsaved work",
            format!("of sessions that ended abruptly: {}", found.join(", ")),
            Some(format!("{} recover", command_name())),
        )
    })
}

/// Where the UML kernels can keep the memory of their machines; nothing to say when that is
/// where they do by themselves.
fn check_memory_folder() -> Option<Check> {
    let title = "Memory of the machines";
    match crate::uml::memory_folder() {
        Ok(None) => None,
        Ok(Some(folder)) => Some(Check::ok(
            title,
            format!(
                "in {}: the usual folder is mounted noexec",
                folder.display()
            ),
        )),
        Err(why) => Some(Check::bad(
            Level::Fail,
            title,
            why,
            Some("sudo mount -o remount,exec /dev/shm".into()),
        )),
    }
}

fn check_sparse_files(title: &str, tmp: &Path) -> Check {
    let sparse = quiet_status(
        Command::new("bash")
            .arg("-c")
            .arg(include_str!("scripts/can-directory-host-sparse-files.sh"))
            .arg("can-directory-host-sparse-files")
            .arg(tmp),
    );
    if sparse == Some(0) {
        Check::ok(title, format!("{} (sparse files)", tmp.display()))
    } else {
        Check::bad(
            Level::Warn,
            title,
            format!(
                "{} cannot hold sparse files (a network or FUSE file system?): every machine \
                 writes gigabytes instead of megabytes",
                tmp.display()
            ),
            Some("export MARIONNET_TMPDIR=FOLDER   (one on a local disk)".into()),
        )
    }
}

/// Why nothing can be written there, when it cannot.
fn why_not_a_file(dir: &Path) -> Option<String> {
    let p = dir.join(format!(".marionnet-doctor-{}", std::process::id()));
    let written = std::fs::write(&p, [1; 4096]);
    let _ = std::fs::remove_file(&p);
    written.err().map(|e| e.to_string())
}

/// The terminal of the consoles, where another one than xterm was chosen.
fn check_terminal() -> Option<Check> {
    let title = "Terminal of the consoles";
    let chosen = crate::config::variable("MARIONNET_TERMINAL")?;
    if chosen.split(',').next() == Some("xterm") {
        return None;
    }
    if let Some(fault) = crate::config::terminal_at_fault() {
        return Some(Check::bad(Level::Warn, title, fault, None));
    }
    let [program, ..] = crate::config::marionnet_terminal()?;
    Some(Check::ok(title, format!("{program}, installed")))
}

fn check_display() -> Check {
    match crate::config::x11() {
        Some(true) => match crate::screen::closed() {
            None => Check::ok("Display", "X11 available (the consoles need it)"),
            Some(why) => Check::bad(Level::Warn, "Display", why, None),
        },
        Some(false) => Check::bad(
            Level::Warn,
            "Display",
            "Wayland without X11 (XWayland): the window opens, the consoles do not",
            Some("enable XWayland in your compositor".into()),
        ),
        None => Check::bad(
            Level::Warn,
            "Display",
            "no graphical session: only `marionnet --headless` works here",
            None,
        ),
    }
}

/// Every check, in the order they are shown.
pub fn run() -> Vec<Check> {
    let (f, _) = family();
    let inv = Inventory::discover();
    let containers = [&inv.machine, &inv.router]
        .iter()
        .any(|i| i.kernel_exists(crate::container::KERNEL));
    // on x86 the containers are for whoever fetched some; elsewhere, the only machines
    let needed = !crate::container::UML_RUNS_HERE;
    let mut out = vec![check_arch(containers)];
    if !needed && !(containers && inv.machine.kernels.len() == 1) {
        out.extend(check_images(f, &inv));
    }
    if needed || containers {
        let podman = check_containers(f, needed);
        // the same question again would wait as much
        let answers = |c: &Check| !c.detail.starts_with(crate::container::NO_ANSWER);
        let it_answers = podman.iter().all(answers);
        out.extend(podman);
        if it_answers {
            out.extend(check_container_images(&inv, needed));
        }
    }
    out.extend(check_programs(f));
    out.extend(check_terminal());
    out.push(check_tun(needed || containers));
    out.extend(check_gates());
    out.extend(check_shadowing());
    out.push(check_working_directory(
        crate::model::temporary_directories(),
    ));
    out.extend(check_unsaved_work());
    if !needed {
        out.extend(check_memory_folder());
    }
    out.push(check_display());
    out
}

/// The report as text, and whether nothing failed.
pub fn report(checks: &[Check]) -> (String, bool) {
    let (f, name) = family();
    let mut s = format!("Marionnet system check ({name})\n\n");
    for c in checks {
        let tag = match c.level {
            Level::Ok => "ok  ",
            Level::Warn => "WARN",
            Level::Fail => "FAIL",
        };
        s.push_str(&format!("  {tag}  {}: {}\n", c.title, c.detail));
        if let Some(fix) = &c.fix {
            s.push_str(&format!("        fix: {fix}\n"));
        }
    }
    let fails = checks.iter().filter(|c| c.level == Level::Fail).count();
    let warns = checks.iter().filter(|c| c.level == Level::Warn).count();
    let mut pkgs: Vec<String> = checks.iter().flat_map(|c| c.packages.clone()).collect();
    pkgs.sort();
    pkgs.dedup();
    s.push('\n');
    if pkgs.len() > 1 {
        s.push_str(&format!(
            "All the missing packages at once:\n    {}\n\n",
            install_command(f, &pkgs)
        ));
    }
    s.push_str(&match (fails, warns) {
        (0, 0) => "Everything is in place.\n".to_string(),
        (0, w) => format!("Networks run; {w} warning(s) above limit what they can do.\n"),
        (n, w) => format!("{n} problem(s) and {w} warning(s): fix the problems first.\n"),
    });
    (s, fails == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_subordinate_ids_to_ask_for_are_nobody_s() {
        assert_eq!(free_ids(""), 100_000);
        assert_eq!(free_ids("anna:100000:65536\n"), 165_536);
        assert_eq!(free_ids("anna:165536:65536\nroot:1:10\nbroken\n"), 231_072);
    }

    #[test]
    fn a_64_bit_kernel_is_told_from_the_others() {
        let mine = std::env::current_exe().unwrap();
        assert_eq!(kernel_trouble(&mine).is_some(), has_amx());
        let passwd = kernel_trouble(Path::new("/etc/passwd"));
        assert!(passwd.is_some_and(|why| why.contains("it is not executable")));
        assert_eq!(kernel_trouble(Path::new("/nowhere")), None);
    }

    /// An image without its kernel is named, not said to be missing.
    #[test]
    fn an_image_without_its_kernel_is_not_a_missing_image() {
        let d = tempfile::tempdir().unwrap();
        let (kernels, images) = (d.path().join("kernels"), d.path().join("filesystems"));
        let put = |p: PathBuf, text: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        put(kernels.join("linux-9"), "");
        let executable = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(kernels.join("linux-9"), executable).unwrap();
        put(images.join("machine-old"), "");
        put(
            images.join("machine-old.conf"),
            "SUPPORTED_KERNELS='[8] /7$/'\n",
        );
        put(images.join("router-any"), "");
        let said = |images: &Path| -> Vec<String> {
            let inv = Inventory::from_dirs(std::slice::from_ref(&kernels), &[images.to_path_buf()]);
            check_images(Family::Debian, &inv)
                .into_iter()
                .filter(|c| c.level != Level::Ok && c.title.ends_with("images"))
                .map(|c| c.detail)
                .collect()
        };
        assert_eq!(
            said(&images),
            ["machine-old: no kernel that it is for (SUPPORTED_KERNELS in machine-old.conf)"]
        );
        let nothing = said(&d.path().join("empty"));
        assert_eq!(nothing.len(), 2);
        assert!(nothing[0].contains("no machine filesystem"));
    }

    /// The remedy names a folder that will do, not one of those that will not.
    #[test]
    fn the_folder_of_the_projects() {
        let d = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
        let (absent, good) = (d.path().join("absent"), d.path().to_path_buf());
        let said = |folders: &[&PathBuf]| {
            check_working_directory(folders.iter().map(|f| f.to_path_buf()).collect())
        };
        assert_eq!(said(&[&good, &absent]).level, Level::Ok);
        let c = said(&[&absent, &good]);
        let fix = format!("export MARIONNET_TMPDIR={}", good.display());
        assert_eq!((c.level, c.fix), (Level::Warn, Some(fix)));
        assert!(c.detail.contains("there is no such folder"), "{}", c.detail);
        assert_eq!(said(&[&absent]).level, Level::Fail);
    }

    #[test]
    fn families_from_os_release() {
        let f = |t: &str| family_of(t).0;
        assert_eq!(f("ID=ubuntu\nID_LIKE=debian\n"), Family::Debian);
        assert_eq!(f("ID=debian\n"), Family::Debian);
        assert_eq!(
            f("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n"),
            Family::Debian
        );
        assert_eq!(f("ID=arch\n"), Family::Arch);
        assert_eq!(f("ID=endeavouros\nID_LIKE=arch\n"), Family::Arch);
        assert_eq!(f("ID=fedora\n"), Family::Fedora);
        assert_eq!(f("ID=void\n"), Family::Other);
        assert_eq!(
            family_of("PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nID=debian").1,
            "Debian GNU/Linux 13 (trixie)"
        );
    }

    #[test]
    fn fedora_has_no_vde_package_and_points_at_the_sources() {
        for what in ["vde", "unixterm", "slirpvde"] {
            assert_eq!(package(Family::Fedora, what), "", "{what}");
        }
        assert_eq!(package(Family::Fedora, "xterm"), "xterm");
        assert_eq!(package(Family::Debian, "vde"), "vde2");
        assert!(from_sources("vde").unwrap().contains(VDE_SOURCES));
        assert!(from_sources("unixterm").is_some());
        assert_eq!(from_sources("slirpvde"), None);
    }

    #[test]
    fn install_commands_per_family() {
        let p = vec![
            "vde2".to_string(),
            package(Family::Arch, "telnet").to_string(),
        ];
        assert_eq!(
            install_command(Family::Arch, &p),
            "sudo pacman -S --needed vde2 inetutils"
        );
        assert_eq!(
            install_command(Family::Debian, &["libc6-i386".into()]),
            "sudo apt install libc6-i386"
        );
    }

    #[test]
    fn the_report_counts_and_gathers_packages() {
        let mut a = Check::bad(Level::Fail, "A", "x", None);
        a.packages = vec!["vde2".into()];
        let mut b = Check::bad(Level::Warn, "B", "y", None);
        b.packages = vec!["xterm".into()];
        let (text, ok) = report(&[a, b, Check::ok("C", "z")]);
        assert!(!ok);
        assert!(text.contains("FAIL  A: x"));
        assert!(text.contains("vde2 xterm"));
        assert!(text.contains("1 problem(s) and 1 warning(s)"));
    }
}
