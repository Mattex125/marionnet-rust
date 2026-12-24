// The original Marionnet's installer of kernels and disk images, and what it leaves halfway.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The script is the original's, unmodified (`host/README.md`): it takes an artefact for
//! installed when a file with its name is in place. But when the network drops, the disk fills
//! up or somebody presses Ctrl+C, the file stays as far as it had got, and from then on it is
//! "already in place". So this module listens to what the script says while it says it, knows
//! which artefact it was at, and removes what there is of that one. A file that is cut short
//! for another reason (a computer switched off, an older version of this program) is found
//! before the script starts: it says itself how long it should be (`inventory::cut_short`).

use marionnet_core::{inventory, serve, uml};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};

const SCRIPT: &str = include_str!("../../../host/marionnet-install.sh");

/// What bash reads before the script. To a server that accepts and then says nothing, the script
/// gives all the time that wget (15 minutes, 20 times) and curl (for ever) do, without a word.
/// The list is short, and somebody waits for it; an image is long, and wget goes on with it from
/// where it had got.
const PATIENCE: &str = r#"
if command -v wget > /dev/null; then
  wget() {
    case ${!#} in
      */ | */SHA256SUMS) command wget -T 15 -t 2 "$@" ;;
      *) command wget -T 30 -t 10 "$@" ;;
    esac
  }
fi
if command -v curl > /dev/null; then
  curl() {
    case ${!#} in
      */ | */SHA256SUMS) command curl --connect-timeout 15 --speed-time 15 "$@" ;;
      *) command curl --connect-timeout 30 --speed-time 60 "$@" ;;
    esac
  }
fi
"#;

/// The signal by which we were told to end.
static TOLD: AtomicI32 = AtomicI32::new(0);

pub struct Installer {
    /// The script, under the name that it gives its own messages; its temporary files.
    dir: tempfile::TempDir,
    args: Vec<String>,
    /// Its `kernels` and `filesystems` are what the script fills.
    installation: PathBuf,
}

impl Installer {
    /// `args`: the script's; `prefix`: the one that they name.
    pub fn new(args: &[String], prefix: &Path) -> Result<Installer, String> {
        let dir = tempfile::Builder::new()
            .prefix("marionnet-images-")
            .tempdir()
            .map_err(|e| format!("no temporary directory: {e}"))?;
        for (name, text) in [("marionnet-install.sh", SCRIPT), ("patience.sh", PATIENCE)] {
            let file = dir.path().join(name);
            std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
        }
        Ok(Installer {
            dir,
            args: args.to_vec(),
            installation: prefix.join("share/marionnet"),
        })
    }

    fn command(&self) -> Command {
        let mut c = Command::new("bash");
        c.arg(self.dir.path().join("marionnet-install.sh"))
            .args(&self.args)
            .env("BASH_ENV", self.dir.path().join("patience.sh"))
            .env("TMPDIR", self.dir.path());
        c
    }

    /// What is published and what is installed; what of this is not whole.
    pub fn list(&self) -> i32 {
        let code = match self.command().status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(e) => return failed(&e),
        };
        for (file, left) in self.cut_short() {
            println!(
                "\n{}: there is only {left}, its download stopped halfway; `images fetch` \
                 downloads it again",
                file.display()
            );
        }
        code
    }

    /// Download and install what is not in place.
    pub fn fetch(&self, dry_run: bool) -> i32 {
        let cut = self.cut_short();
        if !cut.is_empty() {
            // only what the script is about to download again: the others may be the user's own
            let known = self.published();
            for (file, left) in cut.into_iter().filter(|(f, _)| known.contains(f)) {
                println!(
                    "{}: there is only {left}, its download stopped halfway: it is to be \
                     downloaded again",
                    file.display()
                );
                if !dry_run {
                    remove(&file);
                }
            }
        }
        serve::on_ending_signals(|signal| {
            TOLD.store(signal, Ordering::Relaxed);
            for (pid, _) in uml::descendants_of(std::process::id()) {
                unsafe { libc::kill(pid as i32, signal) };
            }
        });
        let (status, said) = match self.run() {
            Ok(r) => r,
            Err(e) => return failed(&e),
        };
        if status.success() {
            return 0;
        }
        let halfway = unfinished(&said).and_then(|a| target(&self.installation, a));
        if let Some(file) = halfway.filter(|f| f.symlink_metadata().is_ok()) {
            if remove(&file) {
                eprintln!(
                    "marionnet images: {} had not arrived whole, and what there was of it is \
                     removed: the same command downloads what is missing",
                    file.display()
                );
            }
        }
        match TOLD.load(Ordering::Relaxed) {
            0 => status.code().unwrap_or(1),
            signal => 128 + signal,
        }
    }

    /// The files of the installation that are not whole, with what there is of each.
    fn cut_short(&self) -> Vec<(PathBuf, String)> {
        let mut files: Vec<PathBuf> = ["kernels", "filesystems"]
            .iter()
            .filter_map(|kind| std::fs::read_dir(self.installation.join(kind)).ok())
            .flat_map(|entries| entries.flatten())
            // an image of the routers is a link to that of the machines
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .collect();
        files.sort();
        files
            .into_iter()
            .filter_map(|f| inventory::cut_short(&f).map(|left| (f, left)))
            .collect()
    }

    /// The files that the script would install, or finds in place.
    fn published(&self) -> Vec<PathBuf> {
        let Ok(o) = self.command().arg("--list").output() else {
            return vec![];
        };
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter_map(|l| target(&self.installation, l.split_whitespace().next()?))
            .collect()
    }

    /// Run the script: what it says passes through, and is also returned.
    fn run(&self) -> std::io::Result<(ExitStatus, String)> {
        let mut child = self
            .command()
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
        let mut said = vec![];
        let mut last = b'\n';
        let mut words = [0; 4096];
        while out.is_some() || err.is_some() {
            let wait = |fd: Option<RawFd>| libc::pollfd {
                fd: fd.unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            };
            let mut fds = [
                wait(out.as_ref().map(AsRawFd::as_raw_fd)),
                wait(err.as_ref().map(AsRawFd::as_raw_fd)),
            ];
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            // when both are waiting, "FAILED" comes before its explanation
            if let Some(pipe) = out.as_mut().filter(|_| fds[0].revents != 0) {
                match pipe.read(&mut words) {
                    Ok(n) if n > 0 => {
                        last = words[n - 1];
                        said.extend(&words[..n]);
                        let mut ours = std::io::stdout();
                        let _ = ours.write_all(&words[..n]).and_then(|()| ours.flush());
                    }
                    _ => out = None,
                }
            } else if let Some(pipe) = err.as_mut() {
                match pipe.read(&mut words) {
                    Ok(n) if n > 0 => {
                        last = words[n - 1];
                        let _ = std::io::stderr().write_all(&words[..n]);
                    }
                    _ => err = None,
                }
            }
        }
        // interrupted in the middle of a line: what follows begins its own
        if last != b'\n' {
            let _ = writeln!(std::io::stdout());
        }
        let said = String::from_utf8_lossy(&said).into_owned();
        Ok((child.wait()?, said))
    }
}

fn failed(e: &std::io::Error) -> i32 {
    eprintln!("marionnet images: bash: {e}");
    1
}

/// The artefact that the script was at: it writes `* NAME.tar.gz (54 MiB) ... `, then `ok` once
/// the artefact is in place.
fn unfinished(said: &str) -> Option<&str> {
    let last = said.lines().rev().find_map(|l| l.strip_prefix("* "))?;
    let (name, rest) = last.split_once(" (")?;
    let in_place = rest
        .split_once(" ... ")
        .is_some_and(|(_, end)| end.starts_with("ok"));
    let name = name
        .strip_suffix(".tar.gz")
        .or(name.strip_suffix(".tar.xz"))?;
    (!in_place).then_some(name)
}

/// The file that an artefact becomes: `kernels_linux-6.12.95_glibc2.36` is
/// `kernels/linux-6.12.95` (the rest is what it asks of the computer).
fn target(installation: &Path, artefact: &str) -> Option<PathBuf> {
    let (kind, base) = artefact.split_once('_')?;
    let base = match base.rsplit_once("_glibc") {
        Some((b, version)) if version.starts_with(|c: char| c.is_ascii_digit()) => b,
        _ => base,
    };
    ["kernels", "filesystems"]
        .contains(&kind)
        .then(|| installation.join(kind).join(base))
}

/// Remove `file`, whose folder may be root's: the script asked for `sudo` then, and so do we.
fn remove(file: &Path) -> bool {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Command::new("sudo")
            .args(["rm", "-f", "--"])
            .arg(file)
            .status()
            .is_ok_and(|s| s.success()),
        r => r.is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_is_the_original_s() {
        assert!(SCRIPT.contains("--fetch-only") && SCRIPT.contains("SHA256SUMS"));
        // what `unfinished` listens to
        assert!(SCRIPT.contains(r#"echo -n "* $file ($(human "${size:-}")) ... ""#));
        assert!(SCRIPT.contains(r#"echo "ok, verified ($(( SECONDS - started ))s)""#));
        assert!(SCRIPT.contains(r#"echo "ok ($(( SECONDS - started ))s)""#));
    }

    #[test]
    fn where_the_script_was() {
        let ok = "==> to install  : 2\n* kernels_linux-9.tar.gz (1 KiB) ... ok, verified (0s)\n";
        assert_eq!(unfinished(ok), None);
        assert_eq!(unfinished("==> source: x\n"), None);
        for end in ["", "FAILED\n"] {
            let said = format!("{ok}* filesystems_machine-a-1.tar.xz (5.1 GiB) ... {end}");
            assert_eq!(unfinished(&said), Some("filesystems_machine-a-1"));
        }
        let of = |a: &str| target(Path::new("/s"), a);
        let kernel = Some(PathBuf::from("/s/kernels/linux-6.12.95-i386"));
        assert_eq!(of("kernels_linux-6.12.95-i386_glibc2.36"), kernel);
        assert_eq!(of("kernels_linux-6.12.95-i386"), kernel);
        assert_eq!(
            of("filesystems_machine-a-1"),
            Some(PathBuf::from("/s/filesystems/machine-a-1"))
        );
        assert_eq!(of("marionnet_1.0-r1_amd64_glibc2.36"), None);
        assert_eq!(of("ARTEFACT"), None);
    }
}
