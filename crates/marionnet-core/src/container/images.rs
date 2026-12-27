// The container images: the catalogue, their files in the inventory, the download.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! An image is installed when a text file names it, in the `containers` folder of the user's
//! data (`~/.local/share/marionnet/containers`): `machine-<name>` or `router-<name>`, one
//! line, the image's reference as `podman` takes it. Beside it, optional, what a UML
//! filesystem may have too: `<file>.conf`, `<file>.relay`, `<file>_variants/` (the variants
//! that the user exports go to `~/.marionnet/filesystems`, whatever the machine is). So any
//! image with a `bash` can be a machine; `marionnet images fetch IMAGE` writes the file.
//!
//! The images themselves are Podman's, and Podman keeps each user's apart: there is no
//! installation for the whole computer.
//!
//! The catalogue is Kathará's own images, amd64 and arm64, at the version this release was
//! tested with. Should a registry no longer have that very version, the current one of the
//! same name is taken: an old release of this program still finds its machines.

use super::{has_image, image_of_file, podman};
use crate::{serve, uml};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// An image of the catalogue.
#[derive(Debug)]
pub struct Known {
    /// As a person writes it (`kathara/frr:9`).
    pub image: &'static str,
    /// The version tested with this release.
    digest: &'static str,
    /// The components it is for.
    kinds: &'static [&'static str],
    pub what: &'static str,
}

pub const CATALOGUE: [Known; 3] = [
    Known {
        image: "kathara/base",
        digest: "sha256:8a2e70ac8f51bb283b8549fd686f65f9a1ef4487fe2c81849cb74d301e61970b",
        kinds: &["machine"],
        what: "Debian 12 with network tools, and web, DNS and DHCP servers",
    },
    Known {
        image: "kathara/frr:9",
        digest: "sha256:b645f8e7d77ffdb8e1cdf5f642adf758b4bfb42c543545ec9cf5df00add5ea84",
        kinds: &["machine"],
        what: "the same tools, with the FRRouting daemons",
    },
    Known {
        image: "kathara/quagga",
        digest: "sha256:280919e451f68633ef51f05527bc035ed9404650e374c670ccec695afbc612b9",
        kinds: &["machine", "router"],
        what: "the same tools, with Quagga: the image of the routers",
    },
];

/// Where the user's files are.
pub fn directory() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".local/share/marionnet/containers"))
}

/// The full reference of an image: `kathara/base` is `docker.io/kathara/base:latest`,
/// `debian:13` is `docker.io/library/debian:13`.
pub fn full_reference(image: &str) -> String {
    let (first, rest) = image.split_once('/').unwrap_or(("", image));
    let registry = first.contains(['.', ':']) || first == "localhost";
    let name = match (registry, first) {
        (true, _) => image.to_string(),
        (false, "") => format!("docker.io/library/{rest}"),
        (false, _) => format!("docker.io/{image}"),
    };
    let last = name.rsplit('/').next().unwrap_or(&name);
    if last.contains([':', '@']) {
        name
    } else {
        format!("{name}:latest")
    }
}

/// An image as a person writes it: without Docker Hub's name, `latest` and the digest.
pub fn short_name(reference: &str) -> String {
    let r = reference.split('@').next().unwrap_or(reference);
    let r = r.strip_prefix("docker.io/").unwrap_or(r);
    let r = r.strip_prefix("library/").unwrap_or(r);
    r.strip_suffix(":latest").unwrap_or(r).to_string()
}

/// A reference without its version: `docker.io/kathara/frr:9` is `docker.io/kathara/frr`.
pub fn repository(reference: &str) -> &str {
    let r = reference.split('@').next().unwrap_or(reference);
    match r.rsplit_once(':') {
        // not the port of a registry
        Some((name, version)) if !version.contains('/') => name,
        _ => r,
    }
}

/// The epithet of an image's machine: `kathara/base` → `kathara-base`, `debian:13` →
/// `debian-13`. The catalogue's have no version in theirs, which are theirs alone: beside
/// `kathara/frr:9`, that is `kathara-frr`, `kathara/frr` is `kathara-frr-latest`.
fn epithet(image: &str) -> String {
    let full = full_reference(image);
    let short = short_name(&full);
    let same = |k: &&Known| repository(k.image) == repository(&short);
    let name = match CATALOGUE.iter().find(same) {
        Some(k) if k.image == short => repository(&short).to_string(),
        Some(_) if full.ends_with(":latest") => format!("{short}-latest"),
        _ => short,
    };
    // a registry's own name says nothing of the machine
    let name = match name.split_once('/') {
        Some((r, rest)) if r.contains(['.', ':']) || r == "localhost" => rest,
        _ => &name,
    };
    name.chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '_' => c,
            _ => '-',
        })
        .collect()
}

/// Is `machine` the epithet of an image of the catalogue?
pub fn is_known(machine: &str) -> bool {
    CATALOGUE.iter().any(|k| epithet(k.image) == machine)
}

fn known(image: &str) -> Option<&'static Known> {
    let full = full_reference(image);
    CATALOGUE.iter().find(|k| full_reference(k.image) == full)
}

/// A registry, or what is between it and us, can accept and then say nothing, and Podman waits
/// for its words for ever: after this long without any, the download is begun again.
const SILENCE: Duration = Duration::from_secs(60);
/// Less than this is nothing: Podman reads some bytes of its own while it waits.
const SOMETHING: u64 = 16 << 10;

/// How a download has ended.
#[derive(Debug, PartialEq)]
enum Ended {
    Well,
    Badly,
    /// By us: nothing arrived any more.
    Silent,
    /// By us, who have been told to end.
    Stopped,
}

/// `podman pull`, its progress shown, a few tries: a registry that says "too many requests" or
/// a network that drops are no reason to start again by hand. `once`: a single one.
fn pull(reference: &str, once: bool) -> Ended {
    let mut waits = if once { &[][..] } else { &[2, 6] }.iter();
    loop {
        let mut podman = Command::new("podman");
        podman.args(["pull", "--", reference]);
        let ended = watched(podman.stdin(Stdio::null()).stdout(Stdio::null()), SILENCE);
        if ended == Ended::Silent {
            let seconds = SILENCE.as_secs();
            eprintln!("marionnet images: nothing has arrived for {seconds} seconds");
            // it has already had the time of two
            waits.next();
        }
        let wait = match waits.next() {
            Some(wait) if matches!(ended, Ended::Badly | Ended::Silent) => *wait,
            _ => return ended,
        };
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(wait) {
            if serve::told_to_end().is_some() {
                return Ended::Stopped;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Run `download` to its end, or end it: when for so long neither it nor those that it has
/// started have read anything, or when we are told to end (`serve::on_ending_signals`).
fn watched(download: &mut Command, silence: Duration) -> Ended {
    let Ok(mut child) = download.spawn() else {
        return Ended::Badly;
    };
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait().is_ok_and(|s| s.success())));
    // (not by the clock: Ctrl+Z stops all of us)
    let step = Duration::from_millis(250);
    let (mut so_far, mut news, mut quiet) = (HashMap::new(), 0, Duration::ZERO);
    let mut folders = HashSet::new();
    let ended = loop {
        let ended = rx.recv_timeout(step);
        let told = serve::told_to_end().is_some();
        match ended {
            Ok(true) => return Ended::Well,
            Ok(false) if told => break Ended::Stopped,
            Ok(false) => break Ended::Badly,
            Err(_) => quiet += step,
        }
        let mut all: Vec<u32> = uml::descendants_of(pid).iter().map(|d| d.0).collect();
        all.push(pid);
        folders.extend(halfway(&all));
        for p in &all {
            if let Some(now) = read_by(*p) {
                news += now.saturating_sub(so_far.insert(*p, now).unwrap_or(0));
            }
        }
        // nor is it a silence when it cannot be told: a script of that name may have somebody
        // else, whom we do not see, do the work
        let itself = |p: &u32| {
            let exe = std::fs::read_link(format!("/proc/{p}/exe"));
            exe.is_ok_and(|exe| exe.file_name() == Some(download.get_program()))
        };
        if news >= SOMETHING || !all.iter().any(itself) {
            (news, quiet) = (0, Duration::ZERO);
        }
        if told || quiet >= silence {
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            if rx.recv_timeout(Duration::from_secs(2)).is_err() {
                uml::kill_descendants_then(pid);
                let _ = rx.recv();
            }
            break if told { Ended::Stopped } else { Ended::Silent };
        }
    };
    for dir in folders {
        let _ = std::fs::remove_dir_all(dir);
    }
    ended
}

/// The bytes that a process has read so far, from the network or from wherever.
fn read_by(pid: u32) -> Option<u64> {
    let io = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    let read = io.lines().find_map(|l| l.strip_prefix("rchar:"))?;
    read.trim().parse().ok()
}

/// The folders where these processes of Podman's are writing what they download: when it is
/// ended, by us or by Ctrl+C, it leaves them, some hundred megabytes, in `/var/tmp`.
fn halfway(processes: &[u32]) -> Vec<PathBuf> {
    let open = |pid: &u32| std::fs::read_dir(format!("/proc/{pid}/fd")).ok();
    let files = processes.iter().filter_map(open).flatten().flatten();
    files
        .filter_map(|fd| Some(fd.path().read_link().ok()?.parent()?.to_path_buf()))
        .filter(|dir| {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("container_images_storage")
        })
        .collect()
}

/// Download `image`, unless it is here already, under its usual name.
fn obtain(image: &str) -> Result<(), String> {
    let full = full_reference(image);
    let because = |ended| match ended {
        Ended::Silent => format!("{image} cannot be downloaded: its registry says nothing"),
        Ended::Stopped => format!("{image}: its download was stopped"),
        _ => format!("{image} cannot be downloaded"),
    };
    // some version of it: `podman load` brought it, on a computer without a network
    let here = has_image(&full)?;
    if let Some(k) = known(image) {
        let tested = format!("{}@{}", repository(&full), k.digest);
        let ended = if has_image(&tested)? {
            Ended::Well
        } else {
            pull(&tested, here)
        };
        match ended {
            Ended::Well => return podman(&["tag", &tested, &full]).map(|_| ()),
            Ended::Badly => {}
            Ended::Silent if here => {}
            _ => return Err(because(ended)),
        }
        println!(
            "{image}: the version tested with this release cannot be downloaded{}",
            if here {
                ": the one already here stays"
            } else {
                ""
            }
        );
    }
    if here {
        return Ok(());
    }
    match pull(&full, false) {
        Ended::Well => Ok(()),
        ended => Err(because(ended)),
    }
}

/// What an image is for.
fn kinds_of(image: &str) -> &'static [&'static str] {
    known(image).map_or(&["machine"], |k| k.kinds)
}

/// The file by which the inventory finds `image`, for a kind of component.
fn file_of(kind: &str, image: &str) -> Option<PathBuf> {
    Some(directory()?.join(format!("{kind}-{}", epithet(image))))
}

/// The image that has the name of this one's machine, when it is another; and the file that says
/// so.
fn namesake(image: &str) -> Option<(String, PathBuf)> {
    let full = full_reference(image);
    kinds_of(image).iter().find_map(|kind| {
        let file = file_of(kind, image)?;
        let there = image_of_file(&file)?;
        (full_reference(&there) != full).then_some((there, file))
    })
}

/// Write the files by which the inventory finds `image`; the names of its machines.
fn install(image: &str) -> Result<Vec<String>, String> {
    let dir = directory().ok_or("HOME is not set")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut names = vec![];
    for kind in kinds_of(image) {
        let file = file_of(kind, image).unwrap_or_default();
        std::fs::write(&file, format!("{}\n", full_reference(image)))
            .map_err(|e| format!("{}: {e}", file.display()))?;
        names.push(format!("{kind} {}", epithet(image)));
    }
    Ok(names)
}

/// What `images fetch` does with the containers: the catalogue (its images whose name holds
/// one of `only`, if any), or the `wanted` images. Returns whether all of it is installed.
pub fn fetch(wanted: &[String], only: &[String], dry_run: bool) -> bool {
    let list: Vec<String> = if wanted.is_empty() {
        CATALOGUE
            .iter()
            .map(|k| k.image.to_string())
            .filter(|i| only.is_empty() || only.iter().any(|o| i.contains(o.as_str())))
            .collect()
    } else {
        wanted.to_vec()
    };
    if list.is_empty() {
        eprintln!("no container image has such a name");
        return false;
    }
    let mut ok = true;
    for image in &list {
        // a name is of one image: what is not of the catalogue leaves it to who has it already
        let before = namesake(image);
        if let (Some((other, file)), None) = (&before, known(image)) {
            eprintln!(
                "marionnet images: {image} is not installed: its machine would be called {}, \
                 which is the name of {other}. To have it in its place, first remove {}",
                epithet(image),
                file.display()
            );
            ok = false;
            continue;
        }
        if dry_run {
            println!("{}: would be downloaded with podman", full_reference(image));
            continue;
        }
        println!("{image}...");
        match obtain(image).and_then(|_| install(image)) {
            Ok(names) => {
                println!("{image}: installed ({})", names.join(", "));
                if let Some((other, _)) = before {
                    println!("{image}: {} was {other} until now", epithet(image));
                }
            }
            Err(e) => {
                eprintln!("marionnet images: {e}");
                ok = false;
                if serve::told_to_end().is_some() {
                    break;
                }
            }
        }
    }
    ok
}

/// The catalogue and the user's own images, each with its state, for `images list`.
pub fn list() -> String {
    let installed = |kind: &str, image: &str| {
        let there = file_of(kind, image).and_then(|file| image_of_file(&file));
        there.is_some_and(|there| full_reference(&there) == full_reference(image))
    };
    let mut out = String::from("Container images (Podman, for you alone):\n");
    let mut works = true;
    for k in &CATALOGUE {
        let state = if !k.kinds.iter().all(|kind| installed(kind, k.image)) {
            "not installed"
        } else {
            // one that does not answer is not asked again
            let here = works.then(|| has_image(&full_reference(k.image)).ok());
            works = !matches!(here, None | Some(None));
            match here.flatten() {
                Some(true) => "installed",
                Some(false) => "installed, but no longer on this computer: fetch it again",
                None => "installed, but Podman does not work: `marionnet doctor` says more",
            }
        };
        out.push_str(&format!("  {:<16} {} ({state})\n", k.image, k.what));
    }
    let mut own: Vec<String> = directory()
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| image_of_file(&e.path()))
        .filter(|i| known(i).is_none())
        .map(|i| short_name(&i))
        .collect();
    own.sort();
    own.dedup();
    for i in own {
        out.push_str(&format!("  {i:<16} added by you\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve::tests::alone;

    #[test]
    fn a_download_that_brings_nothing_more_is_ended() {
        let run = |program: &str, script: &str, silence| {
            let t0 = Instant::now();
            let ended = watched(Command::new(program).args(["-c", script]), silence);
            (ended, t0.elapsed())
        };
        let (second, long) = (Duration::from_secs(1), Duration::from_secs(60));
        assert_eq!(run("bash", "exit 0", long).0, Ended::Well);
        assert_eq!(run("bash", "exit 3", long).0, Ended::Badly);
        assert_eq!(run("/no/such/program", "", long).0, Ended::Badly);
        // it stops halfway, and does not listen when it is told to end
        let some = "head -c 100000 /dev/zero > /dev/null";
        let deaf = format!("trap '' TERM; {some}; sleep 300; sleep 300");
        let (ended, took) = run("bash", &deaf, second);
        assert_eq!(ended, Ended::Silent);
        assert!(took < long, "{took:?}");
        // something arrives all the time, for longer than a silence may last
        let slow = format!("for i in $(seq 25); do {some}; sleep .2; done");
        let (ended, took) = run("bash", &slow, 4 * second);
        assert_eq!(ended, Ended::Well);
        assert!(took > 4 * second, "{took:?}");
        // this is not what its name says: somebody else may do the work, and not say how it goes
        let tmp = tempfile::tempdir().unwrap();
        let podman = tmp.path().join("podman");
        std::os::unix::fs::symlink("/bin/bash", &podman).unwrap();
        let ended = run(podman.to_str().unwrap(), "sleep 3; exit 0", second).0;
        assert_eq!(ended, Ended::Well);
    }

    /// Whoever ends us while Podman downloads finds neither it nor what it had downloaded.
    #[test]
    fn a_download_that_is_stopped_leaves_nothing() {
        let code = alone(|| {
            let tmp = tempfile::tempdir().unwrap();
            let theirs = tmp.path().join("container_images_storage123");
            let other = tmp.path().join("other");
            std::fs::create_dir(&other).unwrap();
            let script = "mkdir \"$1\"; exec 3> \"$2/1\" 4> \"$1/1\"; while :; do sleep .1; done";
            let mut podman = Command::new("bash");
            podman
                .args(["-c", script, "podman"])
                .args([&theirs, &other]);
            serve::on_ending_signals(|_| {});
            let begun = theirs.join("1");
            std::thread::spawn(move || {
                while !begun.exists() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
            });
            assert_eq!(watched(&mut podman, Duration::MAX), Ended::Stopped);
            assert_eq!(uml::descendants_of(std::process::id()), []);
            assert!(!theirs.exists() && other.join("1").exists());
            drop(tmp);
            std::process::exit(42);
        });
        assert_eq!(code, Some(42));
    }

    #[test]
    fn references() {
        for (short, full) in [
            ("kathara/base", "docker.io/kathara/base:latest"),
            ("kathara/frr:9", "docker.io/kathara/frr:9"),
            ("debian:13", "docker.io/library/debian:13"),
            ("alpine", "docker.io/library/alpine:latest"),
            ("quay.io/frrouting/frr:10.2", "quay.io/frrouting/frr:10.2"),
        ] {
            assert_eq!(full_reference(short), full);
            assert_eq!(full_reference(full), full);
            assert_eq!(short_name(full), short);
        }
        assert_eq!(
            full_reference("localhost:5000/course"),
            "localhost:5000/course:latest"
        );
        assert_eq!(
            short_name("docker.io/kathara/base@sha256:8a2e"),
            "kathara/base"
        );
        for (reference, name) in [
            ("docker.io/kathara/frr:9", "docker.io/kathara/frr"),
            ("kathara/base@sha256:8a2e", "kathara/base"),
            ("localhost:5000/course", "localhost:5000/course"),
            ("localhost:5000/course:2", "localhost:5000/course"),
        ] {
            assert_eq!(repository(reference), name);
        }
    }

    #[test]
    fn epithets_are_the_names_of_the_machines() {
        assert_eq!(epithet("kathara/base"), "kathara-base");
        assert_eq!(epithet("docker.io/kathara/base:latest"), "kathara-base");
        // the catalogue's has no version; another version has
        assert_eq!(epithet("kathara/frr:9"), "kathara-frr");
        assert_eq!(epithet("kathara/frr:10"), "kathara-frr-10");
        assert_eq!(epithet("kathara/frr"), "kathara-frr-latest");
        assert_eq!(
            epithet("docker.io/kathara/frr:latest"),
            "kathara-frr-latest"
        );
        assert_eq!(epithet("kathara/base:bookworm"), "kathara-base-bookworm");
        assert_eq!(epithet("kathara/bind"), "kathara-bind");
        assert_eq!(epithet("debian:13"), "debian-13");
        assert_eq!(epithet("quay.io/frrouting/frr:10.2"), "frrouting-frr-10.2");
        assert_eq!(epithet("localhost/course"), "course");
    }

    /// With a Podman that only takes note.
    #[test]
    fn an_image_does_not_take_the_name_of_another() {
        let code = alone(|| {
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let at = |name: &str| tmp.path().join(name);
            let script = "#!/bin/sh\n\
                          case $1 in\n\
                          image) exec grep -qxF -- \"$3\" \"$HOME/images\" ;;\n\
                          pull | tag) echo \"$3\" >> \"$HOME/images\" ;;\n\
                          esac\n";
            std::fs::write(at("images"), "").unwrap();
            std::fs::write(at("podman"), script).unwrap();
            let runs = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(at("podman"), runs).unwrap();
            let path = std::env::var("PATH").unwrap();
            std::env::set_var("PATH", format!("{}:{path}", tmp.path().display()));
            std::env::set_var("HOME", tmp.path());
            let fetched = |image: &str| fetch(&[image.to_string()], &[], false);
            let file = |name: &str| directory().unwrap().join(format!("machine-{name}"));
            let machine = |name: &str| image_of_file(&file(name)).unwrap_or_default();
            // the version that was tested, and the latest: one beside the other
            for image in ["kathara/frr:9", "kathara/frr", "kathara/frr:9"] {
                assert!(fetched(image));
                assert_eq!(machine("kathara-frr"), "docker.io/kathara/frr:9");
            }
            assert_eq!(
                machine("kathara-frr-latest"),
                "docker.io/kathara/frr:latest"
            );
            // two images that would have one name: the second is not even downloaded
            let theirs = "example.org/course";
            assert!(fetched("localhost/course") && !fetched(theirs) && !fetched(theirs));
            assert_eq!(machine("course"), "localhost/course:latest");
            let images = || std::fs::read_to_string(at("images")).unwrap();
            assert!(!images().contains(theirs));
            assert!(list().contains("  localhost/course added by you\n"));
            std::fs::remove_file(file("course")).unwrap();
            assert!(fetched(theirs) && images().contains(theirs));
            // the names of the catalogue are its own
            std::fs::write(file("kathara-frr"), "localhost/mine:1\n").unwrap();
            let state = |said: &str| list().contains(&format!("daemons ({said})\n"));
            assert!(state("not installed") && list().contains("  localhost/mine:1 added by you\n"));
            assert!(fetched("kathara/frr:9") && state("installed"));
            assert_eq!(machine("kathara-frr"), "docker.io/kathara/frr:9");
            drop(tmp);
            std::process::exit(42);
        });
        assert_eq!(code, Some(42));
    }

    #[test]
    fn the_catalogue_is_pinned() {
        for k in &CATALOGUE {
            assert_eq!(k.digest.len(), 7 + 64);
            assert_eq!(known(k.image).unwrap().image, k.image);
            assert_eq!(known(&full_reference(k.image)).unwrap().image, k.image);
        }
        assert!(known("kathara/frr:10").is_none());
    }
}
