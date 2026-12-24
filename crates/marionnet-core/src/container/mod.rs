// Machines that are containers: the second way to run a guest.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The machines of the original Marionnet are User-Mode Linux kernels, which exist for x86
//! only. Elsewhere (ARM), and on x86 for whoever fetches them, a machine is a container run by
//! Podman *as the user*, with Kathará's own images: no privilege on this computer, before or
//! after the installation.
//!
//! Everything else is unchanged, and does not know: `marionnet-container` (the program,
//! [`machine`]) is started in a kernel's place, with a kernel's command line, and answers as a
//! kernel does, on the same control socket. The network stays VDE's: the switches, the cables
//! and their defects are the same processes. So the simulation level ([`crate::uml`],
//! [`crate::vm`]) treats it as one more kernel, called `container`, skipping what only a UML
//! guest needs (the ghost tap and `eth42`, the swap file, the X server's access list).
//!
//! What differs, seen from the user:
//! - one kernel for all the machines: this computer's (its version, its modules);
//! - no memory limit, and no graphical programs in the machines;
//! - a disk state is the list of the changed files (a tar), and only a container can read it.

pub mod images;
mod machine;
mod net;

pub(crate) use machine::{ask_podman, has_image, podman, NO_ANSWER};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Can this processor run the guests of the original Marionnet?
pub const UML_RUNS_HERE: bool = cfg!(any(target_arch = "x86_64", target_arch = "x86"));

/// The epithet of the "kernel" of the container machines.
pub const KERNEL: &str = "container";
/// The program that runs one machine: installed in `<prefix>/lib/marionnet-rs`.
pub const PROGRAM: &str = "marionnet-container";
/// Where, in the folder of a machine, the reason why it does not run is.
const ERROR_FILE: &str = "error";
/// The same for what was lost when it ended.
const LOST_FILE: &str = "lost";

/// Has this computer's kernel IPv6? The machines that are containers have no other kernel.
pub fn has_ipv6() -> bool {
    Path::new("/proc/sys/net/ipv6").is_dir()
}

/// The folder where the program of the machine `umid` keeps its control socket and its log,
/// in the working directory of a session. The address of a socket has 107 bytes: a long name is
/// cut when there is no room for it, and the rest of it is told by a number.
pub fn control_dir(working_dir: &Path, umid: &str) -> PathBuf {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let others = working_dir.as_os_str().len() + "/.container/mconsole".len();
    let room = 107usize.saturating_sub(others);
    if umid.len() <= room {
        return working_dir.join(format!("{umid}.container"));
    }
    let mut h = DefaultHasher::new();
    umid.hash(&mut h);
    let start = umid.get(..room.saturating_sub(9)).unwrap_or("");
    working_dir.join(format!("{start}-{:08x}.container", h.finish() as u32))
}

/// Why the machine `umid` did not start, or ended by itself.
pub fn error_of(working_dir: &Path, umid: &str) -> Option<String> {
    said_in(working_dir, umid, ERROR_FILE)
}

/// What of the machine `umid` was lost when it ended.
pub fn lost_of(working_dir: &Path, umid: &str) -> Option<String> {
    said_in(working_dir, umid, LOST_FILE)
}

/// The same, of the machine whose folder this is.
pub(crate) fn lost_in(control_dir: &Path) -> Option<String> {
    said(control_dir, LOST_FILE)
}

fn said_in(working_dir: &Path, umid: &str, file: &str) -> Option<String> {
    said(&control_dir(working_dir, umid), file)
}

fn said(control_dir: &Path, file: &str) -> Option<String> {
    let text = std::fs::read_to_string(control_dir.join(file)).ok()?;
    let text = text.trim().trim_end_matches('.');
    if text.is_empty() {
        // the file is there, its words are not: the reason of the one is that of the other
        let folder = control_dir.parent().unwrap_or(control_dir);
        return Some(format!("there is no room left in {}", folder.display()));
    }
    Some(text.to_string())
}

/// Save the disks of the machines whose session died together with their guardians, and remove
/// their containers.
pub(crate) fn end_orphans() {
    if let Some(program) = program() {
        let mut orphans = std::process::Command::new(program);
        let _ = orphans.arg("orphans").stdin(Stdio::null()).status();
    }
}

/// The program, when it is installed.
pub fn program() -> Option<PathBuf> {
    crate::config::private_program(PROGRAM)
}

/// The image a file of the inventory names: its first line that is not a comment.
pub fn image_of_file(file: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    // a disk image given by mistake is not read whole
    std::fs::File::open(file)
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| !l.contains(char::is_whitespace) && !l.starts_with('-'))
        .map(String::from)
}

/// Is this saved disk a container's? It is a tar, or empty when nothing has changed yet; a
/// User-Mode Linux guest's is in a format of its own, and neither reads the other's.
pub fn is_container_disk(file: &Path) -> bool {
    use std::io::Read;
    let mut head = vec![];
    std::fs::File::open(file)
        .and_then(|f| f.take(262).read_to_end(&mut head))
        .is_ok()
        && (head.is_empty() || head.get(257..) == Some(b"ustar"))
}

/// How many ids a `/proc/<pid>/uid_map` maps.
pub(crate) fn ids_of(uid_map: &str) -> u64 {
    uid_map
        .lines()
        .filter_map(|l| l.split_whitespace().nth(2)?.parse::<u64>().ok())
        .sum()
}

/// The command line of `marionnet-container` (`args`: without the program's name).
pub fn main(args: &[String]) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["--version" | "-V"] => {
            println!("{PROGRAM} {}", env!("CARGO_PKG_VERSION"));
            0
        }
        // for `marionnet doctor`: under which AppArmor profile does this program run?
        ["confinement"] => {
            let label = std::fs::read_to_string("/proc/self/attr/current").unwrap_or_default();
            println!("{}", label.trim_end_matches(['\n', '\0']));
            0
        }
        ["orphans"] => {
            machine::end_orphans();
            0
        }
        ["terminal", container] => machine::terminal(container),
        ["telnet", control, port, timeout] => match (port.parse(), timeout.parse()) {
            (Ok(p), Ok(t)) => machine::telnet(Path::new(control), p, t),
            _ => usage(),
        },
        _ if words.iter().any(|w| w.starts_with("umid=")) => machine::run(args),
        _ => usage(),
    }
}

fn usage() -> i32 {
    eprintln!(
        "{PROGRAM}: runs a machine of Marionnet as a container; Marionnet starts it, with the \
         command line of a User-Mode Linux kernel.\n\
         usage: {PROGRAM} umid=NAME hostfs=DIR control=DIR ubda=COW,IMAGE_FILE \
         [ethN=daemon,MAC,unix,SOCKET]...\n\
         \x20      {PROGRAM} terminal CONTAINER\n\
         \x20      {PROGRAM} telnet CONTROL_DIR PORT SECONDS\n\
         \x20      {PROGRAM} orphans | confinement | --version"
    );
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_names_an_image() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("machine-x");
        let named = |text: &str| {
            std::fs::write(&f, text).unwrap();
            image_of_file(&f)
        };
        assert_eq!(
            named("docker.io/kathara/base:latest\n").as_deref(),
            Some("docker.io/kathara/base:latest")
        );
        assert_eq!(
            named("# a course's image\n\n  localhost/course:1  \n").as_deref(),
            Some("localhost/course:1")
        );
        assert_eq!(named(""), None);
        // an option of podman's is no image, nor are two words
        assert_eq!(named("--privileged\n"), None);
        assert_eq!(named("a b\n"), None);
        assert_eq!(image_of_file(&d.path().join("absent")), None);
    }

    #[test]
    fn the_ids_of_a_user() {
        assert_eq!(ids_of("0 1000 1\n1 100000 65536\n"), 65537);
        assert_eq!(ids_of("         0       1000          1\n"), 1);
        assert_eq!(ids_of(""), 0);
    }

    #[test]
    fn the_command_line_without_a_machine_is_a_usage_error() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(main(&v(&[])), 2);
        assert_eq!(main(&v(&["telnet", "r1", "x", "45"])), 2);
        assert_eq!(main(&v(&["--version"])), 0);
    }
}
