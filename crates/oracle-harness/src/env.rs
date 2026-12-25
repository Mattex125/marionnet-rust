// Where things are: the oracle, the images, the run user, the harness's own helper binaries.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Every path can be overridden from the environment, so that the same suite runs on this
// machine, in the Docker image (oracle/Dockerfile) and, in Phase 3, against the Rust backend.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn var(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|s| !s.is_empty())
}

#[derive(Debug, Clone)]
pub struct Env {
    /// The oracle executable (`marionnet.native`).
    pub oracle_bin: PathBuf,
    /// Directories prepended to PATH for the oracle (its companions: marionnet_uml_*, gates…).
    pub oracle_path: Vec<PathBuf>,
    /// Root of the installed UML resources: `<images>/{kernels,filesystems}`.
    pub images: PathBuf,
    /// Unprivileged account the sessions run as (the sudoers socle names it).
    pub run_user: String,
    pub run_uid: u32,
    pub run_gid: u32,
    /// Where the harness's own binaries are (mrn-spy, mrn-fake-uml).
    pub helper_dir: PathBuf,
    /// Scratch root of the sessions.
    pub scratch: PathBuf,
    /// Where the privileged gates are, those the sudoers rules name: the original's, or, where
    /// only a package of the port is installed, that one's (the same files).
    pub gates: PathBuf,
    /// The read-only source tree of the oracle (fixtures such as doc-src/labs).
    pub oracle_src: PathBuf,
    /// Set when the guests are containers (`mrn-suite --guests container`): the home of the
    /// account that has them, Podman's images and the files that name them
    /// (`marionnet images fetch --containers`, run by the run user).
    pub containers: Option<PathBuf>,
    /// The replies that the sessions of the original sent twice (`ctl::Client`): each case has
    /// its own list, and says them in its result.
    pub copies: Arc<Mutex<Vec<String>>>,
    /// The sessions that the case has started, a list of its own too: when its time is over they
    /// are cut off.
    pub sessions: Arc<Mutex<Vec<String>>>,
    /// How ended those of the port that were told to quit and did not end well, a list of its
    /// own as well: the case has failed.
    pub fallen: Arc<Mutex<Vec<String>>>,
}

/// The home directory of an account.
fn home_of(name: &str) -> Option<PathBuf> {
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    let entry = passwd.lines().find(|l| l.split(':').next() == Some(name))?;
    entry.split(':').nth(5).map(PathBuf::from)
}

pub fn lookup_user(name: &str) -> Option<(u32, u32)> {
    let c = CString::new(name).ok()?;
    unsafe {
        let pw = libc::getpwnam(c.as_ptr());
        if pw.is_null() {
            None
        } else {
            Some(((*pw).pw_uid, (*pw).pw_gid))
        }
    }
}

impl Env {
    pub fn discover() -> Env {
        let opam_prefix = var("MARIONNET_ORACLE_PREFIX")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/opt/oracle/opam/5.4.1"));
        let oracle_bin = var("MARIONNET_ORACLE_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| opam_prefix.join("bin/marionnet.native"));
        let run_user = var("MRN_RUN_USER").unwrap_or_else(|| "mrn".into());
        let (run_uid, run_gid) = lookup_user(&run_user)
            .unwrap_or((unsafe { libc::getuid() }, unsafe { libc::getgid() }));
        let helper_dir = var("MRN_HELPER_DIR").map(PathBuf::from).unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .map(|d| {
                    if d.ends_with("deps") || d.ends_with("examples") {
                        d.parent().unwrap().to_path_buf()
                    } else {
                        d
                    }
                })
                .unwrap_or_else(|| PathBuf::from("."))
        });
        Env {
            oracle_bin,
            oracle_path: vec![opam_prefix.join("bin"), PathBuf::from("/usr/local/bin")],
            images: var("MRN_IMAGES")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/opt/oracle/images/share/marionnet")),
            run_user,
            run_uid,
            run_gid,
            helper_dir,
            // (a short name: those of the sockets in it are cut when they have no room)
            scratch: var("MRN_SCRATCH")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp/mrn-harness")),
            gates: ["/usr/local/bin", "/usr/bin"]
                .map(PathBuf::from)
                .into_iter()
                .find(|d| d.join("marionnet-tap.sh").exists())
                .unwrap_or_else(|| PathBuf::from("/usr/local/bin")),
            oracle_src: var("MARIONNET_ORACLE_SRC")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/opt/oracle/src")),
            containers: None,
            copies: Arc::default(),
            sessions: Arc::default(),
            fallen: Arc::default(),
        }
    }

    /// Sessions whose guests are containers.
    pub fn with_containers(mut self) -> Env {
        self.containers = var("MRN_CONTAINERS_HOME")
            .map(PathBuf::from)
            .or_else(|| home_of(&self.run_user));
        self
    }

    /// The folder of the files that name the container images.
    pub fn containers_dir(&self) -> Option<PathBuf> {
        let home = self.containers.as_ref()?;
        Some(home.join(".local/share/marionnet/containers"))
    }

    /// What Podman needs to find the run user's images from a session with a home of its own.
    pub fn podman_env(&self) -> Vec<(String, String)> {
        let Some(home) = &self.containers else {
            return vec![];
        };
        let at = |p: &str| home.join(p).display().to_string();
        let run = var("MRN_CONTAINERS_RUN").unwrap_or(format!("/run/user/{}", self.run_uid));
        vec![
            ("XDG_DATA_HOME".into(), at(".local/share")),
            ("XDG_CONFIG_HOME".into(), at(".config")),
            ("XDG_RUNTIME_DIR".into(), run),
        ]
    }

    pub fn kernels_dir(&self) -> PathBuf {
        self.images.join("kernels")
    }
    pub fn filesystems_dir(&self) -> PathBuf {
        self.images.join("filesystems")
    }
    pub fn have_images(&self) -> bool {
        self.kernels_dir().join("linux-6.12.95").exists()
            && std::fs::read_dir(self.filesystems_dir())
                .map(|d| {
                    d.flatten().any(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with("machine-debian-trixie")
                    })
                })
                .unwrap_or(false)
    }
    pub fn have_net_admin(&self) -> bool {
        Path::new("/dev/net/tun").exists() && self.gates.join("marionnet-tap.sh").exists()
    }
    pub fn helper(&self, name: &str) -> PathBuf {
        self.helper_dir.join(name)
    }
}

/// The directory of this crate (goldens, fixtures, stubs), found at run time so that a moved
/// or freshly cloned checkout works without rebuilding: `MRN_HARNESS_DIR`, else the checkout the
/// running binary belongs to (`<repo>/target/<profile>/<bin>`), else the build-time path.
pub fn harness_dir() -> PathBuf {
    if let Some(d) = var("MRN_HARNESS_DIR") {
        return PathBuf::from(d);
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            let cand = anc.join("crates/oracle-harness");
            if cand.join("golden").is_dir() {
                return cand;
            }
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}
