// The commands of `marionnet` that open no window: `doctor`, `images`, `--version`.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! `marionnet images` drives the original Marionnet's own installer ([`crate::installer`]): it
//! reads the catalogue of marionnet.org (or of a local mirror, `--from DIR`), checks every
//! artefact against its `SHA256SUMS` while extracting, and lays the kernels and filesystems
//! under `<prefix>/share/marionnet/`, one of the places `marionnet` looks in
//! (`inventory::installation_prefixes`). The container images (all there is on a processor that
//! is not x86) are `marionnet_core::container::images`'s.

use crate::installer::Installer;
use marionnet_core::container::{self, UML_RUNS_HERE};
use marionnet_core::{doctor, serve};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: marionnet doctor
       marionnet images list [--from URL|DIR]
       marionnet images fetch [--system] [--all] [--only PATTERN]... [--from URL|DIR]
                              [--force] [--no-verify] [--dry-run]
       marionnet images fetch --containers | IMAGE...
       marionnet import-kathara LAB_FOLDER|LAB.zip [-o PROJECT.mar] [--force-lab] [--force]
       marionnet recover [--list | --discard] [FOLDER]...
       marionnet --version";

/// What `images` does where the machines are containers only.
const CONTAINERS_HELP: &str = "marionnet images: the container images of the machines.

  list                 what is published, and what is installed here
  fetch                download and install them with Podman, for you alone (Kathará's
                       base, frr and quagga: about 600 MB on the disk)
    --only PATTERN     only those whose name contains PATTERN (repeatable)
    --dry-run          say what would be done, change nothing
  fetch IMAGE...       any container image that has bash, by its name (kathara/bind,
                       debian:13): one more kind of machine";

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
    --force            download again also what is in place
    --no-verify        install also what does not match its published checksum
    --dry-run          say what would be done, change nothing
  fetch --containers   instead, machines that are containers, run by Podman without root:
                       Kathará's base, frr and quagga images (about 600 MB on the disk, for
                       you alone); --only and --dry-run as above
  fetch IMAGE...       any container image that has bash, by its name (kathara/bind,
                       debian:13): one more kind of machine";

const IMPORT_HELP: &str = "\
marionnet import-kathara LAB_FOLDER|LAB.zip [-o PROJECT.mar] [--force-lab] [--force]

A Kathará lab as a Marionnet project: every device a machine, every collision
domain a cable or a hub, the lab's files and scripts run at boot as Kathará runs
them. What does not translate is listed, never dropped silently.

  -o PROJECT.mar  where to write it (default: the lab's name, here)
  --force-lab     a lab without lab.conf: one device per folder (kathara lstart -F)
  --force         replace PROJECT.mar if it exists

Images: the lab's own, if `marionnet images fetch IMAGE` installed them; else
kathara/base, frr, core, bind and apache run on the Debian trixie guest,
kathara/quagga on guignol. ~/.config/marionnet/kathara-images.conf (lines
`image = epithet`) chooses otherwise.";

const DOCTOR_HELP: &str = "\
marionnet doctor: checks this computer for Marionnet (guest images, programs, \
/dev/net/tun, the privileged helpers, the display) and says how to fix what is missing";

/// The subcommand in `args`, run; `None` when `args` are the GUI's.
pub fn dispatch(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("marionnet {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        Some("doctor") => Some(run_doctor(&args[1..])),
        Some("images") => Some(images(&args[1..])),
        Some("import-kathara") => Some(import_kathara(&args[1..])),
        Some("recover") => Some(marionnet_core::recovery::command(&args[1..])),
        _ => None,
    }
}

/// `marionnet import-kathara LAB [-o OUT] [--force-lab] [--force]`: a Kathará lab (its
/// folder, or the .zip the official labs come in) as a Marionnet project.
fn import_kathara(args: &[String]) -> i32 {
    let mut src: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut opts = marionnet_core::kathara::import::Options {
        images: marionnet_core::kathara::import::user_images(),
        ..Default::default()
    };
    let mut force = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => out = it.next().map(PathBuf::from),
            "--force-lab" => opts.force_lab = true,
            "--force" => force = true,
            "-h" | "--help" => {
                println!("{IMPORT_HELP}");
                return 0;
            }
            x if !x.starts_with('-') && src.is_none() => src = Some(PathBuf::from(x)),
            x => {
                eprintln!("marionnet import-kathara: unknown argument `{x}`\n{USAGE}");
                return 2;
            }
        }
    }
    let Some(src) = src else {
        eprintln!("marionnet import-kathara: which lab?\n{USAGE}");
        return 2;
    };
    let out = out.unwrap_or_else(|| {
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "lab".into());
        PathBuf::from(format!("{stem}.mar"))
    });
    let out = std::path::absolute(&out).unwrap_or(out);
    if out.exists() && !force {
        eprintln!(
            "marionnet import-kathara: {} exists (--force replaces it)",
            out.display()
        );
        return 1;
    }
    // the project is made beside its destination, under the same name, and replaces an
    // existing one only once the import succeeded: a refused lab leaves the old one as it was
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = match tempfile::Builder::new()
        .prefix(".marionnet-import-")
        .tempdir_in(parent)
    {
        Ok(d) => d,
        Err(e) => {
            eprintln!(
                "marionnet import-kathara: cannot write in {}: {e}",
                parent.display()
            );
            return 1;
        }
    };
    let staged = staging.path().join(out.file_name().unwrap_or_default());
    match marionnet_core::kathara::import::import(&src, &staged, &opts) {
        Ok(report) => {
            if let Err(e) = std::fs::rename(&staged, &out) {
                eprintln!(
                    "marionnet import-kathara: cannot write {}: {e}",
                    out.display()
                );
                return 1;
            }
            print!("{}", report.text());
            println!("Project: {}", out.display());
            0
        }
        Err(e) => {
            eprintln!("marionnet import-kathara: {e}");
            1
        }
    }
}

fn run_doctor(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{DOCTOR_HELP}");
        return 0;
    }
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
            "--dry-run" | "--force" | "--no-verify" => out.push(a.clone()),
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

/// What `images fetch` is asked of the containers.
#[derive(Debug, Default, PartialEq)]
pub struct Containers {
    wanted: Vec<String>,
    only: Vec<String>,
    dry_run: bool,
}

/// `images <args>` when it is about containers; `None` when it is about the User-Mode Linux
/// guests, which `uml` says can run here.
pub fn containers_request(args: &[String], uml: bool) -> Option<Result<Containers, String>> {
    let (verb, rest) = args.split_first()?;
    if verb != "fetch" {
        return None;
    }
    let mut r = Containers::default();
    let mut asked = !uml;
    let mut refused = None;
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--containers" => asked = true,
            "--dry-run" => r.dry_run = true,
            "--all" => {}
            "--only" => match it.next() {
                Some(p) => r.only.push(p.clone()),
                None => refused = Some("--only needs a pattern".to_string()),
            },
            "--system" => {
                refused = Some(
                    "--system: Podman keeps the images of each user apart; fetch them as the \
                     user who runs Marionnet"
                        .into(),
                )
            }
            "--from" => {
                it.next();
                refused = Some(
                    "--from is for the User-Mode Linux images; without a network, `podman save` \
                     and `podman load` carry the containers, then `images fetch` finds them"
                        .into(),
                )
            }
            x if x.starts_with('-') => refused = Some(format!("images: unknown option {x}")),
            x => {
                asked = true;
                r.wanted.push(x.to_string());
            }
        }
    }
    asked.then(|| refused.map_or(Ok(r), Err))
}

/// Fetch container images, once Podman is known to work.
fn fetch_containers(r: &Containers) -> i32 {
    if !r.dry_run {
        let problem = doctor::check_containers(doctor::family().0, true)
            .into_iter()
            .find(|c| c.level == doctor::Level::Fail);
        if let Some(c) = problem {
            eprintln!("marionnet images: {}", c.detail);
            if let Some(fix) = c.fix {
                eprintln!("  fix: {fix}");
            }
            return 1;
        }
    }
    // (it notes them, and ends in order what it is downloading)
    serve::on_ending_signals(|_| {});
    if !container::images::fetch(&r.wanted, &r.only, r.dry_run) {
        return serve::told_to_end().map_or(1, |signal| 128 + signal);
    }
    if !r.dry_run {
        println!("{}", fetched());
    }
    0
}

fn fetched() -> String {
    format!(
        "\nThe images are installed: if Marionnet is open, it offers them within a minute. \
         `{} doctor` checks the rest of the host.",
        doctor::command_name()
    )
}

fn images(args: &[String]) -> i32 {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "{}",
            if UML_RUNS_HERE {
                IMAGES_HELP
            } else {
                CONTAINERS_HELP
            }
        );
        return if args.is_empty() { 2 } else { 0 };
    }
    match containers_request(args, UML_RUNS_HERE) {
        Some(Ok(r)) => return fetch_containers(&r),
        Some(Err(e)) => {
            eprintln!("marionnet images: {e}");
            return 2;
        }
        None => {}
    }
    if !UML_RUNS_HERE && args == ["list"] {
        print!("{}", container::images::list());
        return 0;
    }
    let iargs = match installer_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("marionnet {e}\n\n{IMAGES_HELP}");
            return 2;
        }
    };
    // the last of the arguments, which names it
    let prefix = iargs.last().map(PathBuf::from).unwrap_or_default();
    let installer = match Installer::new(&iargs, &prefix) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("marionnet images: {e}");
            return 1;
        }
    };
    let dry_run = iargs.iter().any(|a| a == "--dry-run");
    if args[0] == "list" {
        let code = installer.list();
        // (those of Podman do not depend on that site)
        print!("\n{}", container::images::list());
        return code;
    }
    let code = installer.fetch(dry_run);
    if code == 0 && !dry_run {
        println!("{}", fetched());
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// The help of the import names each image that a guest stands for, on the guest that does.
    #[test]
    fn the_guests_that_stand_for_the_images() {
        let help = IMPORT_HELP
            .split_once("else\n")
            .unwrap()
            .1
            .replace('\n', " ");
        let (trixie, guignol) = help.split_once("trixie guest,").unwrap();
        for (image, guest, _) in marionnet_core::kathara::import::DEFAULT_IMAGES {
            let text = if *guest == "trixie" { trixie } else { guignol };
            let name = image.trim_start_matches("kathara/");
            assert!(text.contains(name) && help.contains(guest), "{image}");
        }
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
        // what the installer itself advises
        let a = installer_args(&v(&["fetch", "--force", "--no-verify"])).unwrap();
        assert!(a.contains(&"--force".to_string()) && a.contains(&"--no-verify".to_string()));
    }

    #[test]
    fn what_is_asked_of_the_containers() {
        let of = |a: &[&str], uml: bool| containers_request(&v(a), uml);
        // on x86, only when named
        assert_eq!(of(&["fetch"], true), None);
        assert_eq!(of(&["fetch", "--system", "--from", "/srv/m"], true), None);
        assert_eq!(of(&["list"], true), None);
        let all = Some(Ok(Containers::default()));
        assert_eq!(of(&["fetch", "--containers"], true), all);
        assert_eq!(of(&["fetch"], false), all);
        assert_eq!(of(&["fetch", "--all"], false), all);
        let r = of(&["fetch", "kathara/bind", "debian:13", "--dry-run"], true);
        assert_eq!(
            r,
            Some(Ok(Containers {
                wanted: v(&["kathara/bind", "debian:13"]),
                only: vec![],
                dry_run: true
            }))
        );
        for bad in [
            &["fetch", "--system"][..],
            &["fetch", "--from", "/srv/m"],
            &["fetch", "--only"],
            &["fetch", "--frob"],
        ] {
            assert!(matches!(of(bad, false), Some(Err(_))), "{bad:?}");
        }
    }
}
