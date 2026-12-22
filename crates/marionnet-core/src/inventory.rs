// The installed UML kernels and filesystems (the oracle's `Disk` module).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Kernels are the files `linux-<epithet>` of `$MARIONNET_KERNELS_PATH`; filesystems the files
//! `<prefix><epithet>` of `$MARIONNET_FILESYSTEMS_PATH` (prefix `machine-` or `router-`),
//! described by a `<file>.conf` (bash assignments: `SUPPORTED_KERNELS`,
//! `MEMORY_SUGGESTED_SIZE`, …). Epithets are listed in lexicographic order, the default one is
//! `default` when it exists and the first one otherwise. A filesystem that supports no
//! installed kernel is not offered at all.

use regex::Regex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Filesystem {
    pub epithet: String,
    pub path: PathBuf,
    pub supported_kernels: Vec<String>,
    pub memory_suggested: Option<i64>,
    pub variants: Vec<String>,
    /// `INIT_SYSTEM` (default `sysv`) and `GHOSTIFICATION` (default `ethghost`).
    pub init_system: String,
    pub ghostification: String,
    /// `<filesystem>.relay`, deposited in the hostfs of the guests when present.
    pub relay_script: Option<PathBuf>,
    /// The console parameters of each supported kernel (`SUPPORTED_KERNELS` statements).
    pub kernel_params: Vec<(String, Option<String>)>,
}

#[derive(Debug, Clone, Default)]
pub struct Installations {
    /// "machine-" or "router-".
    pub prefix: String,
    pub filesystems: Vec<Filesystem>,
    pub kernels: Vec<String>,
    pub default_filesystem: Option<String>,
    pub kernels_dir: PathBuf,
    /// What runs the machines that are containers, when some are installed: the "kernel"
    /// [`crate::container::KERNEL`].
    pub container_program: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct Inventory {
    pub machine: Installations,
    pub router: Installations,
    pub kernels_dir: PathBuf,
    pub filesystems_dir: PathBuf,
}

fn search_list(var: &str, fallback: &str) -> Vec<PathBuf> {
    let v = crate::config::variable(var).unwrap_or_default();
    let mut dirs: Vec<PathBuf> = v
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    if dirs.is_empty() {
        dirs.push(PathBuf::from(fallback));
    }
    dirs
}

/// Where the images may be installed, most personal first: the user's own
/// (`$XDG_DATA_HOME/marionnet`, what `marionnet images fetch` fills without root), the prefix
/// of this executable (`/usr/bin/marionnet` → `/usr/share/marionnet`), then the two system
/// prefixes (`/usr/local`: the oracle's installer; `/usr`: packages).
pub fn installation_prefixes() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(d).join("marionnet"));
    }
    // where `marionnet images fetch` puts them, whatever XDG_DATA_HOME says
    if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(h).join(".local/share/marionnet"));
    }
    if let Some(p) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent()?.parent().map(|p| p.join("share/marionnet")))
    {
        out.push(p);
    }
    out.push(PathBuf::from("/usr/local/share/marionnet"));
    out.push(PathBuf::from("/usr/share/marionnet"));
    let mut seen = Vec::new();
    out.retain(|p| {
        let new = !seen.contains(p);
        seen.push(p.clone());
        new
    });
    out
}

/// A directory holding a UML kernel (`linux-*`, not its `.config`).
fn has_kernel(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("linux-") && !n.ends_with(".config") && !n.ends_with('~')
        })
    })
}

/// A directory holding a machine filesystem.
fn has_machine(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("machine-") && !n.ends_with(".conf") && !n.contains('_')
        })
    })
}

/// The installation to use (kernels and filesystems are taken from the same one, never
/// mixed): the first of `prefixes` that is complete (a kernel and a machine filesystem),
/// else the first with a kernel (a partial personal fetch does not hide a complete system
/// installation), else `/usr/local/share/marionnet`.
pub fn default_prefix(prefixes: &[PathBuf]) -> PathBuf {
    prefixes
        .iter()
        .find(|p| has_kernel(&p.join("kernels")) && has_machine(&p.join("filesystems")))
        .or_else(|| prefixes.iter().find(|p| has_kernel(&p.join("kernels"))))
        .cloned()
        .unwrap_or_else(|| PathBuf::from("/usr/local/share/marionnet"))
}

fn listing(dirs: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                out.entry(name).or_insert_with(|| e.path());
            }
        }
    }
    out
}

/// The value of a bash assignment `KEY=...` in a configuration file (quotes removed).
fn conf_value(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('#') {
            continue;
        }
        if let Some(rest) = l.strip_prefix(&format!("{key}=")) {
            let v = rest.trim();
            let v = if (v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2)
                || (v.starts_with('"') && v.ends_with('"') && v.len() >= 2)
            {
                &v[1..v.len() - 1]
            } else {
                v
            };
            found = Some(v.to_string());
        } else if let Some(rest) = l.strip_prefix(&format!("{key}+=")) {
            let v = rest.trim().trim_matches(|c| c == '\'' || c == '"');
            found = Some(format!("{}{}", found.unwrap_or_default(), v));
        }
    }
    found
}

/// `SUPPORTED_KERNELS`: statements `[EPITHET]` or `/REGEXP/`, each possibly followed by
/// console parameters; the kernels they select, in order, without repetition.
#[cfg(test)]
fn supported_kernels(spec: Option<&str>, kernels: &[String]) -> Vec<String> {
    supported_kernels_with_params(spec, kernels)
        .into_iter()
        .map(|(k, _)| k)
        .collect()
}

/// The kernels selected by `SUPPORTED_KERNELS`, each with the console parameters written
/// after its statement (if any).
fn supported_kernels_with_params(
    spec: Option<&str>,
    kernels: &[String],
) -> Vec<(String, Option<String>)> {
    let Some(spec) = spec else {
        return kernels.iter().map(|k| (k.clone(), None)).collect();
    };
    let mut groups: Vec<(String, Vec<String>)> = vec![];
    for tok in spec.split_whitespace() {
        let is_statement = (tok.starts_with('[') && tok.ends_with(']'))
            || (tok.len() > 2 && tok.starts_with('/') && tok.ends_with('/'));
        if is_statement {
            groups.push((tok.to_string(), vec![]));
        } else if let Some(g) = groups.last_mut() {
            g.1.push(tok.to_string());
        }
    }
    let mut out: Vec<(String, Option<String>)> = vec![];
    for (tok, params) in groups {
        let params = (!params.is_empty()).then(|| params.join(" "));
        for k in supported_kernels_raw(&tok, kernels) {
            if !out.iter().any(|(x, _)| *x == k) {
                out.push((k, params.clone()));
            }
        }
    }
    out
}

fn supported_kernels_raw(spec: &str, kernels: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for tok in spec.split_whitespace() {
        let selected: Vec<String> =
            if let Some(e) = tok.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                kernels.iter().filter(|k| *k == e).cloned().collect()
            } else if let Some(r) = tok
                .strip_prefix('/')
                .and_then(|t| t.strip_suffix('/'))
                .filter(|t| !t.is_empty())
            {
                match Regex::new(r) {
                    Ok(re) => kernels.iter().filter(|k| re.is_match(k)).cloned().collect(),
                    Err(_) => vec![],
                }
            } else {
                vec![] // console parameters of the previous statement
            };
        for k in selected {
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

fn installations(
    prefix: &str,
    fs_list: &BTreeMap<String, PathBuf>,
    kernels: &[String],
    default_var: &str,
    kernels_dir: &Path,
) -> Installations {
    let mut filesystems = vec![];
    for (name, path) in fs_list {
        let Some(epithet) = name.strip_prefix(prefix) else {
            continue;
        };
        if epithet.is_empty()
            || epithet.ends_with(".conf")
            || epithet.contains(".relay")
            || epithet.ends_with("_variants")
            || epithet.ends_with('~')
            || path.is_dir()
        {
            continue;
        }
        let conf = std::fs::read_to_string(format!("{}.conf", path.display())).unwrap_or_default();
        let kernel_params = supported_kernels_with_params(
            conf_value(&conf, "SUPPORTED_KERNELS").as_deref(),
            kernels,
        );
        let supported: Vec<String> = kernel_params.iter().map(|(k, _)| k.clone()).collect();
        if supported.is_empty() {
            continue;
        }
        let memory_suggested =
            conf_value(&conf, "MEMORY_SUGGESTED_SIZE").and_then(|v| v.trim().parse::<i64>().ok());
        let variants_dir = PathBuf::from(format!("{}_variants", path.display()));
        let mut variants: Vec<String> = std::fs::read_dir(&variants_dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.starts_with('.') && !n.ends_with(".conf") && !n.ends_with('~'))
                    .collect()
            })
            .unwrap_or_default();
        variants.sort();
        let relay = PathBuf::from(format!("{}.relay", path.display()));
        filesystems.push(Filesystem {
            epithet: epithet.to_string(),
            path: path.clone(),
            supported_kernels: supported,
            memory_suggested,
            variants,
            init_system: conf_value(&conf, "INIT_SYSTEM").unwrap_or_else(|| "sysv".into()),
            ghostification: conf_value(&conf, "GHOSTIFICATION")
                .unwrap_or_else(|| "ethghost".into()),
            relay_script: relay.is_file().then_some(relay),
            kernel_params,
        });
    }
    let wanted = std::env::var(default_var).unwrap_or_else(|_| "default".into());
    let default_filesystem = if filesystems.iter().any(|f| f.epithet == wanted) {
        Some(wanted)
    } else {
        filesystems.first().map(|f| f.epithet.clone())
    };
    Installations {
        prefix: prefix.to_string(),
        filesystems,
        kernels: kernels.to_vec(),
        default_filesystem,
        kernels_dir: kernels_dir.to_path_buf(),
        container_program: None,
    }
}

impl Inventory {
    /// The oracle's `Initialization.Path`: `MARIONNET_KERNELS_PATH` and
    /// `MARIONNET_FILESYSTEMS_PATH` (environment or `marionnet.conf`), else the `kernels/` and
    /// `filesystems/` of `MARIONNET_PREFIX`, else of the first installation found
    /// ([`installation_prefixes`]). To these User-Mode Linux guests, the containers in the
    /// `containers/` of every installation are added.
    pub fn discover() -> Inventory {
        let configured = ["MARIONNET_PREFIX", "MARIONNET_KERNELS_PATH"]
            .iter()
            .any(|k| crate::config::variable(k).is_some());
        let prefix = crate::config::variable("MARIONNET_PREFIX")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_prefix(&installation_prefixes()));
        let mut kdirs = search_list(
            "MARIONNET_KERNELS_PATH",
            &prefix.join("kernels").display().to_string(),
        );
        let mut fdirs = search_list(
            "MARIONNET_FILESYSTEMS_PATH",
            &prefix.join("filesystems").display().to_string(),
        );
        // a configuration (an original Marionnet's marionnet.conf, say) that points where no
        // kernel is installed does not hide the images installed in the usual places
        if configured && !kdirs.iter().any(|d| has_kernel(d)) {
            let p = default_prefix(&installation_prefixes());
            if has_kernel(&p.join("kernels")) {
                kdirs = vec![p.join("kernels")];
                fdirs = vec![p.join("filesystems")];
            }
        }
        // the UML images of another processor's installation (a shared home) are of no use
        if !crate::container::UML_RUNS_HERE && !configured {
            kdirs = vec![PathBuf::from("/nonexistent")];
            fdirs = kdirs.clone();
        }
        let mut inv = Inventory::from_dirs(&kdirs, &fdirs);
        if let Some(program) = crate::container::program() {
            let dirs: Vec<PathBuf> = installation_prefixes()
                .iter()
                .map(|p| p.join("containers"))
                .collect();
            inv.add_containers(&program, &dirs);
        }
        inv
    }

    /// Add the machines that are containers, after the User-Mode Linux ones: those stay the
    /// default where both are installed.
    pub fn add_containers(&mut self, program: &Path, dirs: &[PathBuf]) {
        let files = listing(dirs);
        let kernel = [crate::container::KERNEL.to_string()];
        for (inst, var) in [
            (&mut self.machine, "MARIONNET_MACHINE_FILESYSTEM"),
            (&mut self.router, "MARIONNET_ROUTER_FILESYSTEM"),
        ] {
            let more = installations(&inst.prefix, &files, &kernel, var, Path::new(""));
            if more.filesystems.is_empty() {
                continue;
            }
            let chosen = std::env::var(var).ok().filter(|w| more.exists(w));
            if inst.default_filesystem.is_none() || chosen.is_some() {
                inst.default_filesystem = more.default_filesystem;
            }
            inst.filesystems.extend(more.filesystems);
            inst.kernels.extend(more.kernels);
            inst.container_program = Some(program.to_path_buf());
        }
    }

    /// The installations found in the given directories (what `discover` does with the
    /// search lists of the environment).
    pub fn from_dirs(kdirs: &[PathBuf], fdirs: &[PathBuf]) -> Inventory {
        let kdirs: Vec<PathBuf> = if kdirs.is_empty() {
            vec![PathBuf::from("/usr/local/share/marionnet/kernels")]
        } else {
            kdirs.to_vec()
        };
        let fdirs = fdirs.to_vec();
        let klist = listing(&kdirs);
        let kernels_dir = klist
            .values()
            .next()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| kdirs[0].clone());
        let kernels: Vec<String> = klist
            .into_iter()
            .filter(|(n, p)| {
                n.starts_with("linux-")
                    && !n.ends_with(".config")
                    && !n.ends_with('~')
                    && !p.is_dir()
            })
            .map(|(n, _)| n["linux-".len()..].to_string())
            .collect();
        let fs_list = listing(&fdirs);
        Inventory {
            machine: installations(
                "machine-",
                &fs_list,
                &kernels,
                "MARIONNET_MACHINE_FILESYSTEM",
                &kernels_dir,
            ),
            router: installations(
                "router-",
                &fs_list,
                &kernels,
                "MARIONNET_ROUTER_FILESYSTEM",
                &kernels_dir,
            ),
            kernels_dir: kdirs[0].clone(),
            filesystems_dir: fdirs[0].clone(),
        }
    }
}

impl Installations {
    pub fn epithets(&self) -> Vec<String> {
        self.filesystems.iter().map(|f| f.epithet.clone()).collect()
    }
    pub fn get(&self, epithet: &str) -> Option<&Filesystem> {
        self.filesystems.iter().find(|f| f.epithet == epithet)
    }
    pub fn exists(&self, epithet: &str) -> bool {
        self.get(epithet).is_some()
    }
    pub fn kernel_exists(&self, k: &str) -> bool {
        self.kernels.iter().any(|x| x == k)
    }
    /// The kernels a filesystem supports (all of them for an unknown filesystem, as the
    /// oracle's mapping answers).
    pub fn supported_kernels_of(&self, epithet: &str) -> Vec<String> {
        match self.get(epithet) {
            Some(f) => f.supported_kernels.clone(),
            None => self.kernels.clone(),
        }
    }
    pub fn variants_of(&self, epithet: &str) -> Vec<String> {
        self.get(epithet)
            .map(|f| f.variants.clone())
            .unwrap_or_default()
    }
    pub fn memory_suggested_of(&self, epithet: &str) -> Option<i64> {
        self.get(epithet).and_then(|f| f.memory_suggested)
    }
    /// Is this filesystem a container image?
    pub fn is_container(&self, epithet: &str) -> bool {
        self.get(epithet)
            .is_some_and(|f| f.supported_kernels == [crate::container::KERNEL])
    }
    /// The kernel a new component of this filesystem gets.
    pub fn default_kernel_of(&self, epithet: &str) -> Option<String> {
        self.supported_kernels_of(epithet)
            .first()
            .cloned()
            .or_else(|| self.kernels.first().cloned())
    }
    pub fn path_of(&self, epithet: &str) -> Option<&Path> {
        self.get(epithet).map(|f| f.path.as_path())
    }
    /// `realpath_of_epithet` of a filesystem (symbolic links resolved).
    pub fn filesystem_realpath(&self, epithet: &str) -> Option<PathBuf> {
        let p = self.path_of(epithet)?;
        Some(std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
    }
    /// The file of a kernel (`<kernels dir>/linux-<epithet>`, symbolic links resolved).
    pub fn kernel_realpath(&self, kernel: &str) -> PathBuf {
        if let (crate::container::KERNEL, Some(p)) = (kernel, &self.container_program) {
            return p.clone();
        }
        let p = self.kernels_dir.join(format!("linux-{kernel}"));
        std::fs::canonicalize(&p).unwrap_or(p)
    }
    /// `get_kernel_console_arguments`.
    pub fn kernel_console_arguments(&self, epithet: &str, kernel: &str) -> Option<String> {
        self.get(epithet)?
            .kernel_params
            .iter()
            .find(|(k, _)| k == kernel)
            .and_then(|(_, p)| p.clone())
    }
}

/// The terminal choices of a virtual machine.
pub const TERMINAL_CHOICES: [&str; 3] = ["X HOST", "X NEST", "No X"];
pub const TERMINAL_DEFAULT: &str = "X HOST";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_kernels_statements() {
        let ks: Vec<String> = ["6.12.95", "6.12.95-i386"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(supported_kernels(Some("/6.12.95$/"), &ks), vec!["6.12.95"]);
        assert_eq!(
            supported_kernels(Some("/3.2.[6-9]/ /-i386$/"), &ks),
            vec!["6.12.95-i386"]
        );
        assert_eq!(
            supported_kernels(Some("[6.12.95] con=null"), &ks),
            vec!["6.12.95"]
        );
        assert_eq!(supported_kernels(None, &ks), ks);
    }

    #[test]
    fn the_containers_come_after_the_uml_guests() {
        let t = tempfile::tempdir().unwrap();
        let d = |n: &str| t.path().join(n);
        for n in ["kernels", "filesystems", "containers"] {
            std::fs::create_dir_all(d(n)).unwrap();
        }
        let program = d("marionnet-container");
        for f in [
            "machine-kathara-base",
            "machine-kathara-frr",
            "router-kathara-quagga",
        ] {
            std::fs::write(d("containers").join(f), "docker.io/kathara/base:latest\n").unwrap();
        }
        // alone: they are what a new component gets
        let mut inv = Inventory::from_dirs(&[d("kernels")], &[d("filesystems")]);
        inv.add_containers(&program, &[d("absent")]);
        assert!(inv.machine.kernels.is_empty() && inv.machine.default_filesystem.is_none());
        inv.add_containers(&program, &[d("containers")]);
        let m = &inv.machine;
        assert_eq!(m.default_filesystem.as_deref(), Some("kathara-base"));
        assert_eq!(
            m.default_kernel_of("kathara-frr").as_deref(),
            Some("container")
        );
        assert_eq!(m.kernel_realpath("container"), program);
        assert_eq!(
            inv.router.default_filesystem.as_deref(),
            Some("kathara-quagga")
        );
        // beside UML guests: these stay the default, and neither runs on the other's kernel
        std::fs::write(d("kernels").join("linux-6.12.95"), "").unwrap();
        std::fs::write(d("filesystems").join("machine-debian-trixie-1"), "").unwrap();
        let mut inv = Inventory::from_dirs(&[d("kernels")], &[d("filesystems")]);
        inv.add_containers(&program, &[d("containers")]);
        let m = &inv.machine;
        assert_eq!(
            m.epithets(),
            ["debian-trixie-1", "kathara-base", "kathara-frr"]
        );
        assert_eq!(m.default_filesystem.as_deref(), Some("debian-trixie-1"));
        assert_eq!(m.supported_kernels_of("debian-trixie-1"), ["6.12.95"]);
        assert_eq!(m.supported_kernels_of("kathara-base"), ["container"]);
        assert!(m.is_container("kathara-base") && !m.is_container("debian-trixie-1"));
        assert!(m.kernel_realpath("6.12.95").ends_with("linux-6.12.95"));
    }

    #[test]
    fn the_first_complete_installation_is_the_default() {
        let t = tempfile::tempdir().unwrap();
        let (user, empty, sys) = (t.path().join("u"), t.path().join("e"), t.path().join("s"));
        std::fs::create_dir_all(user.join("kernels")).unwrap();
        std::fs::write(user.join("kernels/linux-6.12.95.config"), "").unwrap();
        for d in ["kernels", "filesystems"] {
            std::fs::create_dir_all(sys.join(d)).unwrap();
        }
        std::fs::write(sys.join("kernels/linux-6.12.95"), "").unwrap();
        let all = [user.clone(), empty.clone(), sys.clone()];
        // a configuration file alone is not a kernel
        assert_eq!(default_prefix(&all), sys);
        // kernels alone, everywhere: the first
        std::fs::write(user.join("kernels/linux-6.12.95"), "").unwrap();
        assert_eq!(default_prefix(&all), user);
        // a complete installation wins over a partial one before it
        std::fs::write(sys.join("filesystems/machine-debian-trixie-16341"), "").unwrap();
        assert_eq!(default_prefix(&all), sys);
        std::fs::create_dir_all(user.join("filesystems")).unwrap();
        std::fs::write(user.join("filesystems/machine-debian-trixie-16341"), "").unwrap();
        assert_eq!(default_prefix(&all), user);
        assert_eq!(
            default_prefix(&[empty]),
            PathBuf::from("/usr/local/share/marionnet")
        );
        let p = installation_prefixes();
        assert!(p.ends_with(&[
            PathBuf::from("/usr/local/share/marionnet"),
            PathBuf::from("/usr/share/marionnet")
        ]));
    }
}
