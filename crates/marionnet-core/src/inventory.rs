// The installed UML kernels and filesystems (the oracle's `Disk` module).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Kernels are the files `linux-<epithet>`, filesystems the files `<prefix><epithet>` (prefix
//! `machine-` or `router-`), described by a `<file>.conf` (bash assignments:
//! `SUPPORTED_KERNELS`, `MEMORY_SUGGESTED_SIZE`, …). They are looked for in the user's own
//! folder first (`~/.marionnet/kernels`, `~/.marionnet/filesystems`), then in the
//! installation's (`$MARIONNET_KERNELS_PATH`, `$MARIONNET_FILESYSTEMS_PATH`): of two files of
//! the same name, the user's is the one.
//!
//! Kernels are listed from the newest to the oldest: the first one a filesystem supports is
//! what a new component gets, and an old kernel does not boot on a recent computer. The
//! epithets of the filesystems are in lexicographic order. The default one is what
//! `MARIONNET_MACHINE_FILESYSTEM` and `MARIONNET_ROUTER_FILESYSTEM` name, else `default`, else
//! the first one; of containers, the first of Kathará's before those that the user added. A
//! filesystem that supports no installed kernel is not offered at all.

use regex::Regex;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct Filesystem {
    pub epithet: String,
    pub path: PathBuf,
    /// Newest first.
    pub supported_kernels: Vec<String>,
    pub memory_suggested: Option<i64>,
    /// The date of the file that was published (`MTIME`), in seconds.
    pub mtime: Option<i64>,
    /// The file of each variant.
    pub variants: BTreeMap<String, PathBuf>,
    /// `INIT_SYSTEM` (default `sysv`) and `GHOSTIFICATION` (default `ethghost`).
    pub init_system: String,
    pub ghostification: String,
    /// `<filesystem>.relay`, deposited in the hostfs of the guests when present.
    pub relay_script: Option<PathBuf>,
    /// The console parameters of each supported kernel (`SUPPORTED_KERNELS` statements).
    pub kernel_params: Vec<(String, Option<String>)>,
}

impl Filesystem {
    /// The date of its file, and the one of the file that was published, when they are not the
    /// same: a kernel refuses the disks that were made on another computer. (One that is still
    /// being installed has no date yet.)
    pub fn wrong_date(&self) -> Option<(i64, i64)> {
        use std::os::unix::fs::MetadataExt;
        let there = self.path.metadata().ok()?.mtime();
        let published = self.mtime.filter(|m| *m != there)?;
        cut_short(&self.path)
            .is_none()
            .then_some((there, published))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Installations {
    /// "machine-" or "router-".
    pub prefix: String,
    pub filesystems: Vec<Filesystem>,
    /// Those that are there without a kernel they are for: nothing can start them.
    pub without_kernel: Vec<PathBuf>,
    /// Newest first.
    pub kernels: Vec<String>,
    pub default_filesystem: Option<String>,
    /// The file of each kernel; of [`crate::container::KERNEL`], the program that runs the
    /// machines that are containers.
    pub kernel_files: BTreeMap<String, PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct Inventory {
    pub machine: Installations,
    pub router: Installations,
    /// The installation in use (its `kernels` and `filesystems` folders).
    pub place: PathBuf,
    /// When this computer was looked at (`None`: an inventory made otherwise).
    discovered: Option<Instant>,
}

/// How long the oracle trusts what it found (`Lazy_perishable`, disk.ml).
const LIFETIME: Duration = Duration::from_secs(60);

fn search_list(var: &str, fallback: &Path) -> Vec<PathBuf> {
    let v = crate::config::variable(var).unwrap_or_default();
    let mut dirs: Vec<PathBuf> = v
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    if dirs.is_empty() {
        dirs.push(fallback.to_path_buf());
    }
    dirs
}

/// The user's own folder, `~/.marionnet`: their kernels, images and variants.
pub fn own_folder() -> PathBuf {
    let variable = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let home = variable("HOME")
        .or_else(|| variable("USER").map(|u| format!("/home/{u}")))
        .unwrap_or_else(|| ".".into());
    PathBuf::from(home).join(".marionnet")
}

/// Where a variant of `filesystem` (its name with the prefix) goes when a disk state is
/// exported: always to the user, who may well not own the installation.
pub fn export_folder(filesystem: &str) -> PathBuf {
    own_folder()
        .join("filesystems")
        .join(format!("{filesystem}_variants"))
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

/// The files `<prefix><name>` of `dirs`: a name found twice is the first folder's. What goes
/// with a file (`.conf`, `.relay`, `.config`) is not one, nor is a hidden file, an editor's
/// backup, or a link that leads nowhere.
fn files_of(dirs: &[PathBuf], prefix: &str) -> BTreeMap<String, PathBuf> {
    let companion = Regex::new(r"^\.|\.(conf|config)$|\.relay($|[._-][a-zA-Z0-9._-]*$)|~$")
        .expect("a valid expression");
    let mut out = BTreeMap::new();
    for e in dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|d| d.flatten())
    {
        let file = e.file_name().to_string_lossy().into_owned();
        let Some(name) = file.strip_prefix(prefix).filter(|n| !n.is_empty()) else {
            continue;
        };
        if companion.is_match(name) || std::fs::metadata(e.path()).map_or(true, |m| m.is_dir()) {
            continue;
        }
        out.entry(name.to_string()).or_insert_with(|| e.path());
    }
    out
}

/// The numbers an epithet begins its version with: `3.2.64-ghost` is 3, 2, 64; `default` has
/// none.
fn version_of(epithet: &str) -> Vec<u64> {
    let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let mut out = vec![];
    let mut rest = epithet.trim_start_matches(|c: char| !c.is_ascii_digit());
    while let Ok(n) = rest[..digits(rest)].parse() {
        out.push(n);
        rest = &rest[digits(rest)..];
        match rest.strip_prefix('.') {
            Some(r) if digits(r) > 0 => rest = r,
            _ => break,
        }
    }
    out
}

/// From the newest kernel to the oldest, the ones without a version last; of two of the same
/// version, the plain one before `-i386`.
fn newest_first(kernels: &mut [String]) {
    kernels.sort_by(|a, b| version_of(b).cmp(&version_of(a)).then_with(|| a.cmp(b)));
}

/// A regular expression as OCaml's `Str` takes it, the syntax of the `.conf` files: a group is
/// `\(a\|b\)`, and a bare parenthesis, bar or brace is that character (`pupisto`, the
/// original's builder of images, writes `/6.12.95\(-ghost\)?$/`).
fn str_regexp(text: &str) -> Option<Regex> {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    let mut begins = true; // where an operator would have nothing to repeat
    while let Some(c) = chars.next() {
        let was = std::mem::replace(&mut begins, false);
        match c {
            '\\' => match chars.next() {
                Some(g @ ('(' | '|')) => {
                    out.push(g);
                    begins = true;
                }
                Some(')') => out.push(')'),
                Some('b') => out.push_str(r"\b"),
                Some('1'..='9') => return None, // what a group matched: not in an epithet
                other => out.push_str(&regex::escape(&other.unwrap_or('\\').to_string())),
            },
            '[' => {
                out.push('[');
                if chars.next_if_eq(&'^').is_some() {
                    out.push('^');
                }
                let mut first = true;
                loop {
                    match chars.next()? {
                        ']' if !first => break,
                        '-' if !first && chars.peek() != Some(&']') => out.push('-'),
                        other => {
                            if other.is_ascii_punctuation() {
                                out.push('\\');
                            }
                            out.push(other);
                        }
                    }
                    first = false;
                }
                out.push(']');
            }
            '.' | '^' | '$' => out.push(c),
            '*' | '+' | '?' if !was => out.push(c),
            _ => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    Regex::new(&out).ok()
}

/// The kernels a filesystem supports, in their order, with the console parameters of each:
/// `SUPPORTED_KERNELS` is a list of `[EPITHET]` and `/REGEXP/`, each possibly followed by
/// console parameters, and the first one a kernel satisfies is its own. `None`: the list is
/// not well formed, and the oracle ignores it.
fn supported_kernels(spec: &str, kernels: &[String]) -> Option<Vec<(String, Option<String>)>> {
    enum Which<'a> {
        Named(&'a str),
        Like(Regex),
    }
    let mut statements: Vec<(Which, Vec<&str>)> = vec![];
    for word in spec.split_whitespace() {
        let within = |a: char, b: char| word.strip_prefix(a).and_then(|w| w.strip_suffix(b));
        if let Some(name) = within('[', ']') {
            statements.push((Which::Named(name), vec![]));
        } else if let Some(like) = within('/', '/') {
            statements.push((Which::Like(str_regexp(like)?), vec![]));
        } else {
            statements.last_mut()?.1.push(word);
        }
    }
    let of = |k: &String| {
        let (_, params) = statements.iter().find(|(which, _)| match which {
            Which::Named(name) => k == name,
            Which::Like(r) => r.is_match(k),
        })?;
        Some((k.clone(), (!params.is_empty()).then(|| params.join(" "))))
    };
    Some(kernels.iter().filter_map(of).collect())
}

fn realpath(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The filesystems `<prefix>…` of `dirs`, with their variants in `variant_dirs`.
fn installations(
    prefix: &str,
    dirs: &[PathBuf],
    variant_dirs: &[PathBuf],
    kernel_files: &BTreeMap<String, PathBuf>,
    default_var: &str,
) -> Installations {
    let mut kernels: Vec<String> = kernel_files.keys().cloned().collect();
    newest_first(&mut kernels);
    let containers = kernel_files.contains_key(crate::container::KERNEL);
    let files = files_of(dirs, prefix);
    let (mut filesystems, mut without_kernel) = (vec![], vec![]);
    for (epithet, path) in &files {
        let beside = |suffix: &str| {
            let mut p = path.clone().into_os_string();
            p.push(suffix);
            PathBuf::from(p)
        };
        let conf = std::fs::read(beside(".conf")).ok();
        let conf = conf.map(|text| String::from_utf8_lossy(&text).into_owned());
        let value = |key: &str| crate::config::assignment(conf.as_deref()?, key);
        let kernel_params = if conf.is_none() || containers {
            None
        } else {
            // a description that names no kernel supports none
            supported_kernels(&value("SUPPORTED_KERNELS").unwrap_or_default(), &kernels)
        }
        .unwrap_or_else(|| kernels.iter().map(|k| (k.clone(), None)).collect());
        if kernel_params.is_empty() {
            without_kernel.push(path.clone());
            continue;
        }
        // its own variants, then those of the other names of the same file
        let this = realpath(path);
        let twins = files
            .iter()
            .filter(|(e, p)| *e != epithet && realpath(p) == this)
            .map(|(e, _)| e);
        let folders: Vec<PathBuf> = std::iter::once(epithet)
            .chain(twins)
            .flat_map(|e| {
                variant_dirs
                    .iter()
                    .map(move |d| d.join(format!("{prefix}{e}_variants")))
            })
            .collect();
        filesystems.push(Filesystem {
            epithet: epithet.clone(),
            path: path.clone(),
            supported_kernels: kernel_params.iter().map(|(k, _)| k.clone()).collect(),
            memory_suggested: value("MEMORY_SUGGESTED_SIZE").and_then(|v| v.trim().parse().ok()),
            mtime: value("MTIME").and_then(|v| v.trim().parse().ok()),
            variants: files_of(&folders, ""),
            init_system: value("INIT_SYSTEM").unwrap_or_else(|| "sysv".into()),
            ghostification: value("GHOSTIFICATION").unwrap_or_else(|| "ethghost".into()),
            relay_script: Some(beside(".relay")).filter(|r| r.is_file()),
            kernel_params,
        });
    }
    let wanted = crate::config::variable(default_var).unwrap_or_else(|| "default".into());
    // of the containers, one of the catalogue before those that the user added: `images fetch
    // debian:13` brings one more kind of machine, without the network tools
    let of_the_catalogue =
        |f: &&Filesystem| containers && crate::container::images::is_known(&f.epithet);
    let default_filesystem = filesystems
        .iter()
        .find(|f| f.epithet == wanted)
        .or_else(|| filesystems.iter().find(of_the_catalogue))
        .or(filesystems.first())
        .map(|f| f.epithet.clone());
    Installations {
        prefix: prefix.to_string(),
        filesystems,
        without_kernel,
        kernels,
        default_filesystem,
        kernel_files: kernel_files.clone(),
    }
}

/// The first 2 KiB of a file.
fn head_of(file: &Path) -> Option<Vec<u8>> {
    let mut head = vec![];
    let f = std::fs::File::open(file).ok()?;
    f.take(2048).read_to_end(&mut head).ok()?;
    Some(head)
}

/// The number that `n` bytes make, the smallest part first.
fn number(head: &[u8], o: usize, n: usize) -> Option<u64> {
    let bytes = head.get(o..o.checked_add(n)?)?;
    Some(bytes.iter().rev().fold(0, |v, b| v << 8 | u64::from(*b)))
}

/// The length that a disk image (ext2, ext3, ext4) or a program (ELF) says to have, in its own
/// first 2 KiB.
fn whole_length(head: &[u8]) -> Option<u64> {
    let at = |o: usize, n: usize| number(head, o, n);
    if head.starts_with(b"\x7fELF") {
        // its last part is the table of its sections
        let (table, one, sections) = match (at(4, 1)?, at(5, 1)?) {
            (1, 1) => (at(32, 4)?, at(46, 2)?, at(48, 2)?),
            (2, 1) => (at(40, 8)?, at(58, 2)?, at(60, 2)?),
            _ => return None,
        };
        return table.checked_add(one * sections).filter(|_| table > 0);
    }
    // the superblock is after the first KiB
    let ext = |o: usize, n: usize| at(1024 + o, n);
    let block = ext(24, 4).filter(|log| *log <= 6)?;
    let high = if ext(0x60, 4)? & 0x80 == 0 {
        0
    } else {
        ext(0x150, 4)?
    };
    (ext(56, 2)? == 0xef53)
        .then(|| (high << 32 | ext(4, 4)?).checked_mul(1024 << block))
        .flatten()
}

/// `None`: `file` is whole, or it is something that does not say how long it is. Otherwise,
/// what there is of it: a disk image or a kernel whose download was interrupted is there, with
/// its name, and nothing that uses it says why it does not work.
pub fn cut_short(file: &Path) -> Option<String> {
    let there = file.metadata().ok().filter(|m| m.is_file())?.len();
    let whole = whole_length(&head_of(file)?)?;
    (there < whole).then(|| two_sizes(there, "of", whole))
}

/// Two sizes that are not the same, and do not look the same: `3 MB of 4`.
pub fn two_sizes(one: u64, between: &str, other: u64) -> String {
    let [m, n] = [one, other].map(|n| n.div_ceil(1_000_000));
    if m != n {
        format!("{m} MB {between} {n}")
    } else {
        format!("{one} bytes {between} {other}")
    }
}

/// Why the system cannot run a program, which is there, at all.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CannotRun {
    #[error("it is not executable")]
    Mode,
    #[error("its folder is mounted noexec")]
    Noexec,
    /// What loads it into the memory.
    #[error("it needs {0}, of the {1} C library, which is not installed")]
    Loader(String, &'static str),
}

/// What has to load the program (ELF) that begins with `head`, and for which C library.
fn loader(head: &[u8]) -> Option<(String, &'static str)> {
    let at = |o: usize, n: usize| Some(number(head, o, n)? as usize);
    // where the table of its segments is, how large one of them is, and how many; of a
    // segment, in how many bytes and where it is written where it is, and how long
    let ((table, one, segments), (n, place, length), library) =
        match (head.starts_with(b"\x7fELF"), at(4, 1)?, at(5, 1)?) {
            (true, 1, 1) => ((at(28, 4)?, at(42, 2)?, at(44, 2)?), (4, 4, 16), "32-bit"),
            (true, 2, 1) => ((at(32, 8)?, at(54, 2)?, at(56, 2)?), (8, 8, 32), "64-bit"),
            _ => return None,
        };
    (0..segments).find_map(|i| {
        let segment = table.checked_add(i * one).filter(|s| *s < head.len())?;
        if at(segment, 4)? != 3 {
            return None;
        }
        let (from, long) = (at(segment + place, n)?, at(segment + length, n)?);
        let name = head.get(from..from.checked_add(long)?)?;
        let name = String::from_utf8_lossy(name);
        Some((name.trim_end_matches('\0').to_string(), library))
    })
}

/// `None`: the system can run `file`, or it is not there. Who starts a program is told only
/// that it has ended.
pub fn cannot_run(file: &Path) -> Option<CannotRun> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(file.as_os_str().as_bytes()).ok()?;
    unsafe {
        let mut fs: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut fs) != 0 {
            return None;
        }
        if fs.f_flag & libc::ST_NOEXEC != 0 {
            return Some(CannotRun::Noexec);
        }
        if libc::access(path.as_ptr(), libc::X_OK) != 0 {
            return Some(CannotRun::Mode);
        }
    }
    let (loader, library) = loader(&head_of(file)?)?;
    (!Path::new(&loader).exists()).then_some(CannotRun::Loader(loader, library))
}

const MACHINES: (&str, &str) = ("machine-", "MARIONNET_MACHINE_FILESYSTEM");
const ROUTERS: (&str, &str) = ("router-", "MARIONNET_ROUTER_FILESYSTEM");

impl Inventory {
    /// Is there a machine that can start: an image, and a kernel for it, both whole?
    pub fn has_a_machine(&self) -> bool {
        let whole = |file: &Path| cut_short(file).is_none();
        let machine = &self.machine;
        machine.filesystems.iter().any(|f| {
            let mut kernels = f.supported_kernels.iter();
            whole(&f.path) && kernels.any(|k| whole(&machine.kernel_realpath(k)))
        })
    }

    /// The oracle's `Initialization.Path`: the user's own folder, then `MARIONNET_KERNELS_PATH`
    /// and `MARIONNET_FILESYSTEMS_PATH` (environment or `marionnet.conf`), else the `kernels/`
    /// and `filesystems/` of `MARIONNET_PREFIX`, else of the first installation found
    /// ([`installation_prefixes`]). To these User-Mode Linux guests, the containers in the
    /// `containers/` of every installation are added.
    pub fn discover() -> Inventory {
        let configured = ["MARIONNET_PREFIX", "MARIONNET_KERNELS_PATH"]
            .iter()
            .any(|k| crate::config::variable(k).is_some());
        let prefix = crate::config::variable("MARIONNET_PREFIX")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_prefix(&installation_prefixes()));
        let mut kdirs = search_list("MARIONNET_KERNELS_PATH", &prefix.join("kernels"));
        let mut fdirs = search_list("MARIONNET_FILESYSTEMS_PATH", &prefix.join("filesystems"));
        // a configuration (an original Marionnet's marionnet.conf, say) that points where no
        // kernel is installed does not hide the images installed in the usual places
        if configured && !kdirs.iter().any(|d| has_kernel(d)) {
            let p = default_prefix(&installation_prefixes());
            if has_kernel(&p.join("kernels")) {
                kdirs = vec![p.join("kernels")];
                fdirs = vec![p.join("filesystems")];
            }
        }
        let place = kdirs[0].parent().unwrap_or(&kdirs[0]).to_path_buf();
        let own = own_folder();
        kdirs.insert(0, own.join("kernels"));
        fdirs.insert(0, own.join("filesystems"));
        // the UML images of another processor's installation (a shared home) are of no use
        if !crate::container::UML_RUNS_HERE && !configured {
            kdirs.clear();
        }
        let mut inv = Inventory::from_dirs(&kdirs, &fdirs);
        if let Some(program) = crate::container::program() {
            let dirs: Vec<PathBuf> = installation_prefixes()
                .iter()
                .map(|p| p.join("containers"))
                .collect();
            inv.add_containers(&program, &dirs);
        }
        inv.place = place;
        inv.discovered = Some(Instant::now());
        inv
    }

    /// Is it time to look at this computer again? The oracle does every minute: an image or a
    /// variant installed meanwhile is offered without restarting.
    pub fn is_old(&self) -> bool {
        self.discovered.is_some_and(|t| t.elapsed() >= LIFETIME)
    }

    /// This computer as it is now (`None`: these are not the images of this computer).
    pub fn again(&self) -> Option<Inventory> {
        self.discovered.map(|_| Inventory::discover())
    }

    /// Add the machines that are containers, after the User-Mode Linux ones: those stay the
    /// default where both are installed.
    pub fn add_containers(&mut self, program: &Path, dirs: &[PathBuf]) {
        let kernel = [(crate::container::KERNEL.to_string(), program.to_path_buf())].into();
        let mut variant_dirs = vec![own_folder().join("filesystems")];
        variant_dirs.extend(dirs.iter().cloned());
        for (inst, (prefix, var)) in [(&mut self.machine, MACHINES), (&mut self.router, ROUTERS)] {
            let more = installations(prefix, dirs, &variant_dirs, &kernel, var);
            if more.filesystems.is_empty() {
                continue;
            }
            let chosen = crate::config::variable(var).filter(|w| more.exists(w));
            if inst.default_filesystem.is_none() || chosen.is_some() {
                inst.default_filesystem = more.default_filesystem;
            }
            inst.filesystems.extend(more.filesystems);
            inst.kernels.extend(more.kernels);
            inst.kernel_files.extend(more.kernel_files);
        }
    }

    /// What is installed in the given folders, the first ones winning.
    pub fn from_dirs(kdirs: &[PathBuf], fdirs: &[PathBuf]) -> Inventory {
        let kernels = files_of(kdirs, "linux-");
        let of = |(prefix, var): (&str, &str)| installations(prefix, fdirs, fdirs, &kernels, var);
        Inventory {
            machine: of(MACHINES),
            router: of(ROUTERS),
            ..Default::default()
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
            .map(|f| f.variants.keys().cloned().collect())
            .unwrap_or_default()
    }
    /// The file of a variant (symbolic links resolved).
    pub fn variant_realpath(&self, epithet: &str, variant: &str) -> Option<PathBuf> {
        Some(realpath(self.get(epithet)?.variants.get(variant)?))
    }
    pub fn memory_suggested_of(&self, epithet: &str) -> Option<i64> {
        self.get(epithet).and_then(|f| f.memory_suggested)
    }
    /// Is this filesystem a container image?
    pub fn is_container(&self, epithet: &str) -> bool {
        self.get(epithet)
            .is_some_and(|f| f.supported_kernels == [crate::container::KERNEL])
    }
    /// The kernel a new component of this filesystem gets: the newest it supports.
    pub fn default_kernel_of(&self, epithet: &str) -> Option<String> {
        self.supported_kernels_of(epithet)
            .first()
            .cloned()
            .or_else(|| self.kernels.first().cloned())
    }
    /// `realpath_of_epithet` of a filesystem (symbolic links resolved).
    pub fn filesystem_realpath(&self, epithet: &str) -> Option<PathBuf> {
        Some(realpath(&self.get(epithet)?.path))
    }
    /// The file of a kernel (symbolic links resolved).
    pub fn kernel_realpath(&self, kernel: &str) -> PathBuf {
        match self.kernel_files.get(kernel) {
            Some(p) => realpath(p),
            None => PathBuf::from(format!("/nonexistent/linux-{kernel}")),
        }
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

    fn names(ks: &[&str]) -> Vec<String> {
        ks.iter().map(|s| s.to_string()).collect()
    }

    /// The head of a program (ELF) for a processor of 32 or 64 bits, which asks for `loader`.
    fn a_program(wide: bool, loader: &str) -> Vec<u8> {
        let mut head = vec![0; 512];
        let mut put = |o: usize, bytes: &[u8]| head[o..][..bytes.len()].copy_from_slice(bytes);
        put(0, b"\x7fELF");
        put(4, &[if wide { 2 } else { 1 }, 1]);
        // two segments, from the byte 64 on: the second one is the name, at the byte 256
        let long = loader.len() as u8 + 1;
        let (table, one, segments, size, place, length) = match wide {
            true => (32, 54, 56, 56, 8, 32),
            false => (28, 42, 44, 32, 4, 16),
        };
        put(table, &[64]);
        put(one, &[size]);
        put(segments, &[2]);
        let second = 64 + usize::from(size);
        put(64, &[1]);
        put(second, &[3]);
        put(second + place, &[0, 1]);
        put(second + length, &[long]);
        put(256, loader.as_bytes());
        head
    }

    #[test]
    fn a_kernel_that_the_system_cannot_run_is_told_why() {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(cannot_run(&std::env::current_exe().unwrap()), None);
        assert_eq!(cannot_run(Path::new("/nowhere")), None);
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("linux-9");
        let why = |bytes: &[u8], mode: u32| {
            std::fs::write(&file, bytes).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
            cannot_run(&file)
        };
        let absent = |library| CannotRun::Loader("/lib/no.so.2".into(), library);
        assert_eq!(why(b"", 0o644), Some(CannotRun::Mode));
        assert_eq!(why(b"#!/bin/sh\n", 0o755), None);
        assert_eq!(
            why(&a_program(false, "/lib/no.so.2"), 0o755),
            Some(absent("32-bit"))
        );
        assert_eq!(
            why(&a_program(true, "/lib/no.so.2"), 0o755),
            Some(absent("64-bit"))
        );
        assert_eq!(why(&a_program(true, "/"), 0o755), None);
        // a file that is not what it says
        for n in 0..300 {
            for wide in [false, true] {
                let mut head = a_program(wide, "/lib/no.so.2");
                head[n] = 0xff;
                loader(&head);
                loader(&head[..n]);
            }
        }
    }

    #[test]
    fn supported_kernels_statements() {
        let ks = names(&["6.12.95", "6.12.95-i386", "3.2.64-ghost"]);
        let of = |spec: &str| {
            supported_kernels(spec, &ks).map(|v| v.into_iter().map(|(k, _)| k).collect::<Vec<_>>())
        };
        assert_eq!(of("/6.12.95$/").unwrap(), ["6.12.95"]);
        // in the order of the kernels, not of the statements
        assert_eq!(
            of("/3.2.[6-9]/ /-i386$/").unwrap(),
            ["6.12.95-i386", "3.2.64-ghost"]
        );
        assert_eq!(of(r"/6.12.95\(-ghost\)?$/").unwrap(), ["6.12.95"]);
        assert!(of("").unwrap().is_empty() && of("[9.9.9]").unwrap().is_empty());
        // not well formed
        assert_eq!(of("con=null [6.12.95]"), None);
        assert_eq!(of("/[6/"), None);
        assert_eq!(
            supported_kernels("[6.12.95] con0=xterm con=null /./", &ks).unwrap()[..2],
            [
                ("6.12.95".into(), Some("con0=xterm con=null".into())),
                ("6.12.95-i386".into(), None)
            ]
        );
    }

    /// The answers of OCaml's `Str`.
    #[test]
    fn the_regular_expressions_are_those_of_str() {
        for (r, s, matches) in [
            (r"6.12.95\(-ghost\)?$", "6.12.95", true),
            (r"6.12.95\(-ghost\)?$", "6.12.95-ghost", true),
            (r"6.12.95\(-ghost\)?$", "6.12.95-i386", false),
            ("6.12.95(-ghost)?$", "6.12.95", false),
            (r"\(6\|3\)[.]", "3.2.64", true),
            ("(6|3)[.]", "3.2.64", false),
            ("[]6]", "6", true),
            ("[6-]", "-", true),
            ("[^6]", "6", false),
            ("*", "*", true),
            ("+a", "+a", true),
            ("a*?", "b", true),
            (r"6\", r"6\", true),
            (r"[\.]", r"\", true),
            ("^6[.]1", "6.12", true),
            ("a{2}", "aa", false),
            ("a{2}", "a{2}", true),
            (r"\b12", "6.12", true),
            ("", "x", true),
            ("[a-c-e]", "-", true),
            (r"6\.12", "6x12", false),
            (r"\(*a\)", "*a", true),
            (r"a\|*b", "*b", true),
        ] {
            let found = str_regexp(r).map(|r| r.is_match(s));
            assert_eq!(found, Some(matches), "{r} on {s}");
        }
        for r in ["[6", r"\(6", r"6\)"] {
            assert!(str_regexp(r).is_none(), "{r}");
        }
    }

    #[test]
    fn the_newest_kernel_is_the_first() {
        let mut ks = names(&[
            "3.2.64-ghost",
            "4.4.302",
            "mine",
            "6.12.95-i386",
            "6.9.1",
            "6.12.95",
            "6.12",
        ]);
        newest_first(&mut ks);
        assert_eq!(
            ks,
            [
                "6.12.95",
                "6.12.95-i386",
                "6.12",
                "6.9.1",
                "4.4.302",
                "3.2.64-ghost",
                "mine"
            ]
        );
        assert_eq!(version_of("x-10.2.a.3"), [10, 2]);
        assert_eq!(version_of("99999999999999999999.1"), [0u64; 0]);
    }

    #[test]
    fn the_users_own_files_come_first() {
        let t = tempfile::tempdir().unwrap();
        let file = |p: &str, text: &str| {
            let p = t.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let link = |to: &str, p: &str| {
            std::os::unix::fs::symlink(to, t.path().join(p)).unwrap();
        };
        file("sys/k/linux-6.12.95", "");
        file("sys/k/linux-6.12.95.config", "");
        file("sys/f/machine-a", "");
        file("sys/f/machine-a.conf", "SUPPORTED_KERNELS='[6.12.95]'\n");
        file("sys/f/machine-a_variants/v", "");
        file("sys/f/machine-a_variants/w", "");
        file("sys/f/machine-silent", "");
        file("sys/f/machine-silent.conf", "MEMORY_SUGGESTED_SIZE=64\n");
        link("machine-a", "sys/f/machine-b");
        file("sys/f/machine-b_variants/x", "");
        link("nowhere", "sys/f/machine-lost");
        let kernel = file("own/k/linux-6.12.95", "");
        let mine = file("own/f/machine-c", "");
        let v = file("own/f/machine-a_variants/v", "");
        file("own/f/machine-a_variants/v.conf", "");
        let dirs = |d: &str| [t.path().join("own").join(d), t.path().join("sys").join(d)];
        let inv = Inventory::from_dirs(&dirs("k"), &dirs("f"));
        let m = &inv.machine;
        assert_eq!(m.epithets(), ["a", "b", "c"]);
        assert_eq!(m.kernels, ["6.12.95"]);
        let real = |p: &Path| p.canonicalize().unwrap();
        assert_eq!(m.kernel_realpath("6.12.95"), real(&kernel));
        assert_eq!(m.filesystem_realpath("c"), Some(real(&mine)));
        assert_eq!(m.variants_of("a"), ["v", "w", "x"]);
        assert_eq!(m.variants_of("b"), ["v", "w", "x"]);
        assert_eq!(m.variant_realpath("a", "v"), Some(real(&v)));
        assert_eq!(m.variant_realpath("a", "u"), None);
        assert!(m.variants_of("c").is_empty());
        // made by hand: this computer is not looked at in its place
        assert!(inv.again().is_none());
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
            "machine-debian-13",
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
            [
                "debian-trixie-1",
                "debian-13",
                "kathara-base",
                "kathara-frr"
            ]
        );
        assert_eq!(m.default_filesystem.as_deref(), Some("debian-trixie-1"));
        assert_eq!(m.supported_kernels_of("debian-trixie-1"), ["6.12.95"]);
        assert_eq!(m.supported_kernels_of("kathara-base"), ["container"]);
        assert!(m.is_container("kathara-base") && !m.is_container("debian-trixie-1"));
        assert!(m.kernel_realpath("6.12.95").ends_with("linux-6.12.95"));
    }

    // What the window says of a computer without images depends on it, also while they arrive.
    #[test]
    fn a_machine_can_start_once_its_image_and_its_kernel_are_whole() {
        let t = tempfile::tempdir().unwrap();
        let d = |n: &str| t.path().join(n);
        for n in ["kernels", "filesystems", "containers"] {
            std::fs::create_dir_all(d(n)).unwrap();
        }
        let has_one = |containers: &[PathBuf]| {
            let mut inv = Inventory::from_dirs(&[d("kernels")], &[d("filesystems")]);
            inv.add_containers(&d("marionnet-container"), containers);
            inv.has_a_machine()
        };
        assert!(!has_one(&[]), "nothing");
        // a file system of 4 MiB, of which there are two
        let mut image = vec![0; 2 << 20];
        image[1024 + 4..][..4].copy_from_slice(&4096u32.to_le_bytes());
        image[1024 + 56..][..2].copy_from_slice(&0xef53u16.to_le_bytes());
        std::fs::write(d("filesystems").join("machine-one"), &image).unwrap();
        assert!(!has_one(&[]), "no kernel");
        std::fs::write(d("kernels").join("linux-6.12.95"), "").unwrap();
        assert!(!has_one(&[]), "half an image");
        image.resize(4 << 20, 0);
        std::fs::write(d("filesystems").join("machine-one"), &image).unwrap();
        assert!(has_one(&[]), "a whole one");
        std::fs::remove_file(d("filesystems").join("machine-one")).unwrap();
        std::fs::write(d("containers").join("machine-two"), "kathara/base\n").unwrap();
        assert!(!has_one(&[]) && has_one(&[d("containers")]), "a container");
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
