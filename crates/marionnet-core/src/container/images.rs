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

use super::{has_image, podman};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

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
/// `debian-13`. The catalogue's have no version in theirs.
fn epithet(image: &str) -> String {
    let short = short_name(&full_reference(image));
    let known = CATALOGUE.iter().any(|k| k.image == short);
    let name = if known {
        short.split(':').next().unwrap_or(&short)
    } else {
        &short
    };
    // a registry's own name says nothing of the machine
    let name = match name.split_once('/') {
        Some((r, rest)) if r.contains(['.', ':']) || r == "localhost" => rest,
        _ => name,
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

/// `podman pull`, its progress shown, a few tries: a registry that says "too many requests" or
/// a network that drops are no reason to start again by hand. `once`: a single one.
fn pull(reference: &str, once: bool) -> bool {
    for wait in if once { &[0][..] } else { &[2, 6, 0] } {
        let done = Command::new("podman")
            .args(["pull", "--", reference])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if done {
            return true;
        }
        std::thread::sleep(Duration::from_secs(*wait));
    }
    false
}

/// Download `image`, unless it is here already, under its usual name.
fn obtain(image: &str) -> Result<(), String> {
    let full = full_reference(image);
    // some version of it: `podman load` brought it, on a computer without a network
    let here = has_image(&full)?;
    if let Some(k) = known(image) {
        let tested = format!("{}@{}", repository(&full), k.digest);
        if has_image(&tested)? || pull(&tested, here) {
            return podman(&["tag", &tested, &full]).map(|_| ());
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
    if here || pull(&full, false) {
        Ok(())
    } else {
        Err(format!("{image} cannot be downloaded"))
    }
}

/// Write the files by which the inventory finds `image`; the names of its machines.
fn install(image: &str) -> Result<Vec<String>, String> {
    let dir = directory().ok_or("HOME is not set")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let kinds = known(image).map_or(&["machine"][..], |k| k.kinds);
    let mut names = vec![];
    for kind in kinds {
        let file = dir.join(format!("{kind}-{}", epithet(image)));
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
        if dry_run {
            println!("{}: would be downloaded with podman", full_reference(image));
            continue;
        }
        println!("{image}...");
        match obtain(image).and_then(|_| install(image)) {
            Ok(names) => println!("{image}: installed ({})", names.join(", ")),
            Err(e) => {
                eprintln!("marionnet images: {e}");
                ok = false;
            }
        }
    }
    ok
}

/// The catalogue and the user's own images, each with its state, for `images list`.
pub fn list() -> String {
    let installed = |kind: &str, image: &str| {
        directory().is_some_and(|d| d.join(format!("{kind}-{}", epithet(image))).is_file())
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
        .filter_map(|e| super::image_of_file(&e.path()))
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
        assert_eq!(epithet("debian:13"), "debian-13");
        assert_eq!(epithet("quay.io/frrouting/frr:10.2"), "frrouting-frr-10.2");
        assert_eq!(epithet("localhost/course"), "course");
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
