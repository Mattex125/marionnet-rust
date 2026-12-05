// The commands of `marionnet` that open no window: `doctor`, `images`, `--version`.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! `marionnet images` drives the original Marionnet's own installer (`host/marionnet-install.sh`,
//! carried inside this executable, unmodified): it reads the catalogue of marionnet.org (or of
//! a local mirror, `--from DIR`), checks every artefact against its `SHA256SUMS` while
//! extracting, and lays the kernels and filesystems under `<prefix>/share/marionnet/`, one of
//! the places `marionnet` looks in (`inventory::installation_prefixes`).

use marionnet_core::doctor;
use std::path::PathBuf;
use std::process::Command;

const INSTALLER: &str = include_str!("../../../host/marionnet-install.sh");

pub const USAGE: &str = "usage: marionnet doctor
       marionnet images list [--from URL|DIR]
       marionnet images fetch [--system] [--all] [--only PATTERN]... [--from URL|DIR] [--dry-run]
       marionnet --version";

const IMAGES_HELP: &str = "marionnet images: the UML kernels and guest filesystems.

  list                 what is published, and what is installed here
  fetch                download and install them (about 1 GiB; checked against SHA256SUMS)
    --system           for every user of this computer (/usr/local/share/marionnet; asks
                       for sudo), instead of for you alone (~/.local/share/marionnet)
    --all              also the old Debian wheezy machine image (400 MiB more)
    --only PATTERN     only the artefacts whose name contains PATTERN (repeatable; e.g.
                       `--only kernels_` for the kernels alone; names as `list` shows them)
    --from URL|DIR     another release directory, or a local mirror of it (a classroom
                       without Internet access)
    --dry-run          say what would be done, change nothing";

/// The subcommand in `args`, run; `None` when `args` are the GUI's.
pub fn dispatch(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("marionnet {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        Some("doctor") => Some(run_doctor(&args[1..])),
        Some("images") => Some(images(&args[1..])),
        _ => None,
    }
}

fn run_doctor(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("marionnet doctor takes no argument\n{USAGE}");
        return 2;
    }
    let (text, ok) = doctor::report(&doctor::run());
    print!("{text}");
    if ok {
        0
    } else {
        1
    }
}

/// Where `images fetch` installs: the user's prefix, or the system's.
pub fn images_prefix(system: bool) -> Option<PathBuf> {
    if system {
        return Some(PathBuf::from("/usr/local"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local"))
}

/// The installer's arguments for `images <args>`, or a usage error.
pub fn installer_args(args: &[String]) -> Result<Vec<String>, String> {
    let (verb, rest) = args.split_first().ok_or("images: list or fetch?")?;
    let mut system = false;
    let mut all = false;
    let mut out: Vec<String> = vec!["--fetch-only".into(), "--no-choose".into()];
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--system" => system = true,
            "--all" => all = true,
            "--dry-run" => out.push("--dry-run".into()),
            "--only" => {
                let p = it.next().ok_or("--only needs a pattern")?;
                out.extend(["--only".into(), p.clone()]);
            }
            "--from" => {
                let src = it.next().ok_or("--from needs a URL or a directory")?;
                out.extend(["--from".into(), src.clone()]);
            }
            other => return Err(format!("images: unknown option {other}")),
        }
    }
    match verb.as_str() {
        "list" => out.push("--list".into()),
        "fetch" => {
            out.push("--yes".into());
            if !all {
                out.extend(["--exclude".into(), "wheezy".into()]);
            }
        }
        v => return Err(format!("images: unknown command {v}")),
    }
    let prefix = images_prefix(system).ok_or("images: HOME is not set")?;
    out.extend(["--prefix".into(), prefix.display().to_string()]);
    Ok(out)
}

fn images(args: &[String]) -> i32 {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{IMAGES_HELP}");
        return if args.is_empty() { 2 } else { 0 };
    }
    let iargs = match installer_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("marionnet {e}\n\n{IMAGES_HELP}");
            return 2;
        }
    };
    let dir = match tempfile::Builder::new()
        .prefix("marionnet-images-")
        .tempdir()
    {
        Ok(d) => d,
        Err(e) => {
            eprintln!("marionnet images: no temporary directory: {e}");
            return 1;
        }
    };
    // under the name the installer gives its own messages
    let script = dir.path().join("marionnet-install.sh");
    if let Err(e) = std::fs::write(&script, INSTALLER) {
        eprintln!("marionnet images: {e}");
        return 1;
    }
    match Command::new("bash").arg(&script).args(&iargs).status() {
        Ok(s) if s.success() => {
            if args[0] == "fetch" && !iargs.iter().any(|a| a == "--dry-run") {
                println!(
                    "\nThe images are installed (restart Marionnet if it is open). \
                     `marionnet doctor` checks the rest of the host."
                );
            }
            0
        }
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("marionnet images: bash: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn images_arguments() {
        let home = std::env::var("HOME").unwrap();
        let a = installer_args(&v(&["fetch"])).unwrap();
        assert_eq!(
            a,
            v(&[
                "--fetch-only",
                "--no-choose",
                "--yes",
                "--exclude",
                "wheezy",
                "--prefix",
                &format!("{home}/.local")
            ])
        );
        let a = installer_args(&v(&["fetch", "--system", "--all", "--from", "/srv/m"])).unwrap();
        assert!(a.windows(2).any(|w| w == ["--from", "/srv/m"]));
        assert!(!a.contains(&"wheezy".to_string()));
        assert!(a.ends_with(&v(&["--prefix", "/usr/local"])));
        let a = installer_args(&v(&["list"])).unwrap();
        assert!(a.contains(&"--list".to_string()) && !a.contains(&"--yes".to_string()));
        assert!(installer_args(&v(&["fetch", "--frob"])).is_err());
        assert!(installer_args(&v(&["remove"])).is_err());
        assert!(installer_args(&v(&["fetch", "--from"])).is_err());
        let a = installer_args(&v(&["fetch", "--only", "kernels_", "--only", "router"])).unwrap();
        assert!(a.windows(2).any(|w| w == ["--only", "kernels_"]));
        assert!(a.windows(2).any(|w| w == ["--only", "router"]));
        assert!(installer_args(&v(&["fetch", "--only"])).is_err());
    }

    #[test]
    fn the_installer_is_the_original_one() {
        assert!(INSTALLER.contains("--fetch-only"));
        assert!(INSTALLER.contains("SHA256SUMS"));
    }
}
