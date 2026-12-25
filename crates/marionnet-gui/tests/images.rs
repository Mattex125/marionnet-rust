// `marionnet images` when the download does not reach its end, or somebody does not answer.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! From a mirror made here, small, with one kernel and one disk image. No network, no window.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const IMAGE: &str = "filesystems/machine-trial-1";
const ARCHIVE: &str = "filesystems_machine-trial-1.tar.gz";

/// Bytes that no compression shortens.
fn noise(n: usize) -> Vec<u8> {
    let mut x = 88172645463325252u64;
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend(x.to_le_bytes());
    }
    out.truncate(n);
    out
}

struct Trial {
    dir: tempfile::TempDir,
    image: Vec<u8>,
    archive: Vec<u8>,
}

impl Trial {
    fn new() -> Trial {
        let dir = tempfile::tempdir().unwrap();
        let (made, mirror) = (dir.path().join("made"), dir.path().join("mirror"));
        for d in [&made.join("kernels"), &made.join("filesystems"), &mirror] {
            std::fs::create_dir_all(d).unwrap();
        }
        // a disk image says how long it is in its superblock
        let mut image = noise(3 << 20);
        let superblock = &mut image[1024..2048];
        superblock[4..8].copy_from_slice(&(3u32 << 10).to_le_bytes());
        superblock[24..28].fill(0);
        superblock[56..58].copy_from_slice(&0xef53u16.to_le_bytes());
        superblock[0x60..0x64].fill(0);
        std::fs::write(made.join(IMAGE), &image).unwrap();
        let conf = made.join(format!("{IMAGE}.conf"));
        std::fs::write(conf, "SUPPORTED_KERNELS=/./\n").unwrap();
        std::fs::write(made.join("kernels/linux-9.9.9"), noise(1000)).unwrap();
        for (archive, folder) in [
            (ARCHIVE, "filesystems"),
            ("kernels_linux-9.9.9.tar.gz", "kernels"),
        ] {
            let mut tar = Command::new("tar");
            tar.arg("czf")
                .arg(mirror.join(archive))
                .arg("-C")
                .arg(&made);
            assert!(tar.arg(folder).status().unwrap().success());
        }
        let sums = Command::new("sh")
            .args(["-c", "sha256sum -- *.tar.gz > SHA256SUMS"])
            .current_dir(&mirror)
            .status();
        assert!(sums.unwrap().success());
        let archive = std::fs::read(mirror.join(ARCHIVE)).unwrap();
        Trial {
            dir,
            image,
            archive,
        }
    }

    fn mirror(&self) -> PathBuf {
        self.dir.path().join("mirror")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_marionnet"));
        c.args(args)
            .env("HOME", self.dir.path().join("home"))
            .env_remove("XDG_DATA_HOME")
            .stdin(Stdio::null());
        c
    }

    fn images(&self, args: &[&str]) -> Output {
        let mut c = self.command(&["images"]);
        c.args(args).arg("--from").arg(self.mirror());
        c.output().unwrap()
    }

    fn installed(&self) -> PathBuf {
        self.dir.path().join("home/.local/share/marionnet")
    }

    /// The image is whole, and so is what goes with it.
    fn is_whole(&self) -> bool {
        std::fs::read(self.installed().join(IMAGE)).is_ok_and(|i| i == self.image)
            && self.installed().join(format!("{IMAGE}.conf")).is_file()
            && self.installed().join("kernels/linux-9.9.9").is_file()
    }

    /// The same command, now that nothing goes wrong.
    fn again(&self) {
        std::fs::write(self.mirror().join(ARCHIVE), &self.archive).unwrap();
        let o = self.images(&["fetch"]);
        assert!(o.status.success() && self.is_whole(), "{}", text(&o));
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}\n{}{}",
        o.status,
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn left_behind(dir: &Path) -> Vec<String> {
    let rd = std::fs::read_dir(dir).unwrap();
    rd.flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_download_that_stops_halfway_is_done_again() {
    if !marionnet_core::container::UML_RUNS_HERE {
        return; // there the images are Podman's
    }
    let t = Trial::new();
    // the network drops
    let part = &t.archive[..t.archive.len() * 6 / 10];
    std::fs::write(t.mirror().join(ARCHIVE), part).unwrap();
    let o = t.images(&["fetch"]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    let said = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(said.contains("transfer or extraction failed"), "{said}");
    assert!(said.contains("had not arrived whole"), "{said}");
    assert!(!t.installed().join(IMAGE).exists());
    t.again();
    // nothing more to do, and then all of it once more
    let o = t.images(&["fetch"]);
    assert!(text(&o).contains("2 artefact(s) already in place"));
    let o = t.images(&["fetch", "--force"]);
    assert!(text(&o).contains("2 artefact(s) installed") && t.is_whole());
}

#[test]
fn ctrl_c_leaves_nothing_halfway() {
    if !marionnet_core::container::UML_RUNS_HERE {
        return;
    }
    let t = Trial::new();
    let archive = t.mirror().join(ARCHIVE);
    std::fs::remove_file(&archive).unwrap();
    let made = Command::new("mkfifo").arg(&archive).status().unwrap();
    assert!(made.success());
    let tmp = t.dir.path().join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    let child = t
        .command(&["images", "fetch", "--from"])
        .arg(t.mirror())
        .env("TMPDIR", &tmp)
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // a network that goes no further than here
    let mut slow = std::fs::OpenOptions::new().write(true).open(&archive);
    let part = &t.archive[..t.archive.len() * 6 / 10];
    slow.as_mut().unwrap().write_all(part).unwrap();
    let image = t.installed().join(IMAGE);
    let start = Instant::now();
    while image.metadata().map_or(0, |m| m.len()) < 1 << 20 {
        assert!(start.elapsed() < Duration::from_secs(20), "nothing arrives");
        std::thread::sleep(Duration::from_millis(20));
    }
    // to all those of the terminal, as Ctrl+C does
    unsafe { libc::kill(-(child.id() as i32), libc::SIGINT) };
    let o = child.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(130), "{}", text(&o));
    assert!(!image.exists(), "{}", text(&o));
    assert_eq!(left_behind(&tmp), Vec::<String>::new());
    drop(slow);
    std::fs::remove_file(&archive).unwrap();
    t.again();
}

#[test]
fn what_was_left_halfway_is_recognized() {
    if !marionnet_core::container::UML_RUNS_HERE {
        return;
    }
    let t = Trial::new();
    t.again();
    // an older version of this program, or a computer switched off
    let image = t.installed().join(IMAGE);
    let own = t.installed().join("filesystems/machine-my-own");
    for f in [&image, &own] {
        std::fs::write(f, &t.image[..2 << 20]).unwrap();
    }
    let what = "machine-trial-1: there is only 3 MB of 4, its download stopped halfway";
    for args in [&["images", "list", "--from"][..], &["doctor"]] {
        let mut c = t.command(args);
        if args.len() > 1 {
            c.arg(t.mirror());
        }
        let o = c.output().unwrap();
        assert!(text(&o).contains(what), "{}", text(&o));
    }
    let o = t.images(&["fetch", "--dry-run"]);
    assert!(text(&o).contains(what) && image.exists(), "{}", text(&o));
    let o = t.images(&["fetch"]);
    assert!(text(&o).contains(what) && t.is_whole(), "{}", text(&o));
    // what the mirror does not have is not touched
    assert!(own.exists());
}

/// A `PATH` where these programs come first: shell scripts, in `dir`.
fn with_programs(dir: &Path, programs: &[(&str, String)]) -> std::ffi::OsString {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    for (name, script) in programs {
        let program = dir.join(name);
        std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut path = vec![dir.to_path_buf()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    std::env::join_paths(path).unwrap()
}

/// A site that does not answer is not waited for as long as wget would, and Podman's images are
/// listed all the same.
#[test]
fn a_site_that_says_nothing_is_not_waited_for() {
    if !marionnet_core::container::UML_RUNS_HERE {
        return;
    }
    let t = Trial::new();
    let asked = t.dir.path().join("asked");
    let wget = format!("echo \"$@\" >> '{}'\nexit 4", asked.display());
    let path = with_programs(&t.dir.path().join("bin"), &[("wget", wget)]);
    let site = "http://127.0.0.1:9/images";
    let mut c = t.command(&["images", "list", "--from", site]);
    let o = c.env("PATH", path).output().unwrap();
    let said = text(&o);
    assert_eq!(o.status.code(), Some(2), "{said}");
    assert!(said.contains(&format!("cannot read the catalogue at {site}")));
    assert!(said.contains("Container images"), "{said}");
    let asked = std::fs::read_to_string(asked).unwrap();
    let words = |file: &str| format!("-T 15 -t 2 -q -O - -- {site}/{file}\n");
    assert_eq!(asked, words("SHA256SUMS") + &words(""));
}

/// A Podman that never answers: the commands that look at its images say so, and end.
#[test]
fn a_podman_that_does_not_answer_is_said() {
    let t = Trial::new();
    let silent = ["podman", "newuidmap"].map(|name| (name, "exec sleep 1000".to_string()));
    let path = &with_programs(&t.dir.path().join("bin"), &silent);
    let installed = t.installed().join("containers");
    std::fs::create_dir_all(&installed).unwrap();
    let image = "docker.io/kathara/base\n";
    std::fs::write(installed.join("machine-kathara-base"), image).unwrap();
    let home = &t.dir.path().join("home");
    let mirror = t.mirror().display().to_string();
    let mut list = vec!["images", "list"];
    if marionnet_core::container::UML_RUNS_HERE {
        list.extend(["--from", &mirror]);
    }
    std::thread::scope(|both| {
        for (args, words) in [
            (vec!["doctor"], "Containers: Podman does not answer"),
            (list, "Podman does not work"),
        ] {
            both.spawn(move || {
                let mut c = Command::new("timeout");
                c.args(["90", env!("CARGO_BIN_EXE_marionnet")]).args(&args);
                c.env("PATH", path)
                    .env("HOME", home)
                    .env_remove("XDG_DATA_HOME");
                let o = c.stdin(Stdio::null()).output().unwrap();
                let said = text(&o);
                assert!(said.contains(words), "{args:?}: {said}");
            });
        }
    });
}
