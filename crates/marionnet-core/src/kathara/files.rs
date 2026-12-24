// The files of a Kathará device, packed as Kathará packs them for its container
// (Machine.pack_data and utils.convert_win_2_linux, 3.9.0).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The device's folder and its scripts, with shared's: links are followed (what they lead to is
// copied), folders are 0755 and files 0644 whatever they are here, the Mac's .DS_Store files
// stay behind, and a text written on Windows loses its carriage returns and its byte order
// mark, with which no script runs. `shared/`, which Kathará mounts, goes as it is.
//
// Kathará does not start a lab with a link that leads nowhere, or back to a folder it is in.
// Here such a link stays a link (inside the guest it may lead somewhere), and the report
// tells.

use super::import::Level;
use flate2::{write::GzEncoder, Compression};
use std::ffi::OsString;
use std::fs::Metadata;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use tar::{Builder, EntryType, Header};

/// A bigger file is not a text to convert.
const TEXT_MAX: u64 = 64 << 20;

/// What the report says of the files: how it went, of what, and why.
pub type Note = (Level, String, String);

#[derive(Debug, Default)]
pub struct Packed {
    /// a tar.gz, or empty if the device has no files
    pub tar_gz: Vec<u8>,
    pub notes: Vec<Note>,
}

/// The files of the device `name` of the lab in `lab`, in `max` bytes at most: beyond, its
/// network captures are left out. Of a lab that came in an archive, `inside` is the folder it
/// was unpacked in: no link of its leads out of there, to the files of who imports it.
pub fn pack(lab: &Path, name: &str, max: usize, inside: Option<&Path>) -> Result<Packed, String> {
    let inside = inside.map(|d| d.canonicalize().unwrap_or_else(|_| d.to_path_buf()));
    let mut packer = Packer::new(max, inside.as_deref(), false);
    let mut done = packer.pack(lab, name);
    if packer.is_full() {
        packer = Packer::new(max, inside.as_deref(), true);
        done = packer.pack(lab, name);
    }
    if packer.is_full() {
        packer.biggest.sort_by(|a, b| b.cmp(a));
        let biggest: Vec<String> = packer.biggest.iter().take(3).map(shown).collect();
        return Err(format!(
            "the files of {name} weigh more than {} KiB compressed, which is all that a startup \
             script can carry; the biggest: {}",
            max / 1024,
            biggest.join(", ")
        ));
    }
    done.map_err(|e| format!("cannot pack the files of {name}: {e}"))?;
    Ok(packer.packed(max))
}

/// What of a lab's text file Kathará gives its container: `content` without the byte order mark
/// and the carriage returns of Windows, if it is a text. Kathará guesses with the package
/// binaryornot; a text here is UTF-8, without NUL, and no PDF (its index counts the bytes).
pub fn as_on_linux(content: Vec<u8>) -> Vec<u8> {
    let bom = b"\xef\xbb\xbf";
    if !content.contains(&b'\r') && !content.starts_with(bom)
        || content.contains(&0)
        || content.starts_with(b"%PDF-")
        || std::str::from_utf8(&content).is_err()
    {
        return content;
    }
    let text = content.strip_prefix(bom).unwrap_or(&content);
    let mut out = Vec::with_capacity(text.len());
    for (i, &b) in text.iter().enumerate() {
        match b {
            b'\r' => out.push(b'\n'),
            b'\n' if i > 0 && text[i - 1] == b'\r' => {}
            _ => out.push(b),
        }
    }
    out
}

/// A file with its size, for a message.
fn shown((size, name): &(u64, PathBuf)) -> String {
    let size = match size {
        0..=1023 => format!("{size} bytes"),
        1024..=1048575 => format!("{} KiB", size / 1024),
        _ => format!("{} MiB", size >> 20),
    };
    format!("{} ({size})", name.display())
}

/// The network captures, by their names.
fn is_a_capture(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["pcap", "pcapng", "cap"].contains(&e.to_ascii_lowercase().as_str()))
}

/// Writes up to a number of bytes.
struct Limited {
    out: Vec<u8>,
    max: usize,
    full: bool,
}

impl Write for Limited {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.full || self.out.len() + b.len() > self.max {
            self.full = true;
            return Err(io::Error::other("too many files"));
        }
        self.out.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Packer<'a> {
    tar: Builder<GzEncoder<Limited>>,
    inside: Option<&'a Path>,
    without_captures: bool,
    captures: Vec<(u64, PathBuf)>,
    notes: Vec<Note>,
    entries: usize,
    biggest: Vec<(u64, PathBuf)>,
}

/// What failed, on which file.
fn on(p: &Path) -> impl FnOnce(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", p.display())
}

impl<'a> Packer<'a> {
    fn new(max: usize, inside: Option<&'a Path>, without_captures: bool) -> Packer<'a> {
        let out = Limited {
            out: vec![],
            max,
            full: false,
        };
        Packer {
            tar: Builder::new(GzEncoder::new(out, Compression::default())),
            inside,
            without_captures,
            captures: vec![],
            notes: vec![],
            entries: 0,
            biggest: vec![],
        }
    }

    fn is_full(&self) -> bool {
        self.tar.get_ref().get_ref().full
    }

    fn pack(&mut self, lab: &Path, name: &str) -> Result<(), String> {
        self.lab(lab, name)?;
        self.tar
            .finish()
            .and_then(|()| self.tar.get_mut().try_finish())
            .map_err(|e| e.to_string())
    }

    fn packed(mut self, max: usize) -> Packed {
        if !self.captures.is_empty() {
            let names: Vec<String> = self.captures.iter().take(3).map(shown).collect();
            let more = match self.captures.len() {
                0..=3 => String::new(),
                n => format!(" and {} more", n - 3),
            };
            let why = format!(
                "{}{more}: left out, or the files would weigh more than the {} KiB compressed \
                 that a startup script can carry",
                names.join(", "),
                max / 1024
            );
            self.notes
                .push((Level::Unsupported, "captures".into(), why));
        }
        let tar_gz = match self.entries {
            0 => vec![],
            _ => std::mem::take(&mut self.tar.get_mut().get_mut().out),
        };
        Packed {
            tar_gz,
            notes: self.notes,
        }
    }

    /// Everything of a device: `hostlab` as Kathará fills it, and `shared`.
    fn lab(&mut self, lab: &Path, name: &str) -> Result<(), String> {
        let folder = lab.join(name);
        if folder.is_dir() && self.may_follow(&folder, name.as_ref())? {
            let mut above = vec![folder.canonicalize().map_err(on(&folder))?];
            self.folder(&folder, name.as_ref(), &mut above)?;
        }
        for script in [
            format!("{name}.startup"),
            format!("{name}.shutdown"),
            "shared.startup".into(),
            "shared.shutdown".into(),
        ] {
            let from = lab.join(&script);
            let to = Path::new(&script);
            match from.metadata() {
                Ok(m) if m.is_file() && self.may_follow(&from, to)? => self.file(&from, &m, to)?,
                Ok(m) if m.is_file() => {}
                Ok(_) => self.note(Level::Unsupported, to, "not a file: left out"),
                Err(_) if from.symlink_metadata().is_ok() => self.keep_link(&from, to, NOWHERE)?,
                Err(_) => {}
            }
        }
        let shared = lab.join("shared");
        if shared.is_dir() && self.may_follow(&shared, "shared".as_ref())? {
            let m = shared.metadata().map_err(on(&shared))?;
            self.add(EntryType::Directory, "shared".as_ref(), m.mode(), &m)?;
            self.shared(&shared, "shared".as_ref())?;
        }
        Ok(())
    }

    fn note(&mut self, level: Level, what: &Path, why: impl Into<String>) {
        self.notes
            .push((level, what.display().to_string(), why.into()));
    }

    /// A link stays what it is, and the report says why.
    fn keep_link(&mut self, from: &Path, to: &Path, why: &str) -> Result<(), String> {
        let target = from.read_link().map_err(on(from))?;
        self.note(
            Level::Approximated,
            to,
            format!("a link to {}, {why}", target.display()),
        );
        self.link(from, to, &target)
    }

    fn link(&mut self, from: &Path, to: &Path, target: &Path) -> Result<(), String> {
        let m = from.symlink_metadata().map_err(on(from))?;
        let mut h = header(EntryType::Symlink, 0o777, &m);
        self.entries += 1;
        self.tar.append_link(&mut h, to, target).map_err(on(to))
    }

    /// May `from` be followed, if it is a link? Not out of the archive that the lab came in.
    fn may_follow(&mut self, from: &Path, to: &Path) -> Result<bool, String> {
        let (Some(inside), true) = (self.inside, from.is_symlink()) else {
            return Ok(true);
        };
        if from.canonicalize().is_ok_and(|p| p.starts_with(inside)) {
            return Ok(true);
        }
        self.keep_link(from, to, "outside the lab's archive: it stays a link")?;
        Ok(false)
    }

    fn add(&mut self, t: EntryType, to: &Path, mode: u32, m: &Metadata) -> Result<(), String> {
        let mut h = header(t, mode, m);
        self.entries += 1;
        self.tar
            .append_data(&mut h, to, io::empty())
            .map_err(on(to))
    }

    /// The content of a folder of the device, as Kathará copies it. `above`: the folders that
    /// it is in, with their real names.
    fn folder(&mut self, from: &Path, to: &Path, above: &mut Vec<PathBuf>) -> Result<(), String> {
        for name in names_in(from)? {
            let (from, to) = (from.join(&name), to.join(&name));
            let m = match from.metadata() {
                Ok(m) => m,
                Err(e) if from.is_symlink() && leads_nowhere(&e) => {
                    self.keep_link(&from, &to, NOWHERE)?;
                    continue;
                }
                Err(e) => return Err(on(&from)(e)),
            };
            if !self.may_follow(&from, &to)? {
                continue;
            }
            if m.is_dir() {
                let real = from.canonicalize().map_err(on(&from))?;
                if above.contains(&real) {
                    self.keep_link(&from, &to, ROUND)?;
                    continue;
                }
                self.add(EntryType::Directory, &to, 0o755, &m)?;
                above.push(real);
                self.folder(&from, &to, above)?;
                above.pop();
            } else if !m.is_file() {
                self.note(
                    Level::Unsupported,
                    &to,
                    "neither a file nor a folder: left out",
                );
            } else if name != ".DS_Store" {
                self.file(&from, &m, &to)?;
            }
        }
        Ok(())
    }

    /// A file of the device, or one of its scripts.
    fn file(&mut self, from: &Path, m: &Metadata, to: &Path) -> Result<(), String> {
        if self.left_out(m, to) {
            return Ok(());
        }
        let mut f = std::fs::File::open(from).map_err(on(from))?;
        if m.len() > TEXT_MAX {
            return self.content(m, to, 0o644, m.len(), f);
        }
        let mut content = vec![];
        f.read_to_end(&mut content).map_err(on(from))?;
        let content = as_on_linux(content);
        self.content(m, to, 0o644, content.len() as u64, &content[..])
    }

    /// Is this a capture for which there is no room?
    fn left_out(&mut self, m: &Metadata, to: &Path) -> bool {
        let out = self.without_captures && is_a_capture(to);
        if out {
            self.captures.push((m.len(), to.into()));
        }
        out
    }

    fn content(
        &mut self,
        m: &Metadata,
        to: &Path,
        mode: u32,
        size: u64,
        from: impl Read,
    ) -> Result<(), String> {
        let mut h = header(EntryType::Regular, mode, m);
        h.set_size(size);
        self.entries += 1;
        self.biggest.push((size, to.into()));
        // never fewer bytes than the header says, even of a file that shrinks meanwhile
        let from = from.chain(io::repeat(0)).take(size);
        self.tar.append_data(&mut h, to, from).map_err(on(to))
    }

    /// The content of the folder that the devices share, as it is.
    fn shared(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        for name in names_in(from)? {
            let (from, to) = (from.join(&name), to.join(&name));
            let m = from.symlink_metadata().map_err(on(&from))?;
            if m.is_symlink() {
                let target = from.read_link().map_err(on(&from))?;
                self.link(&from, &to, &target)?;
            } else if m.is_dir() {
                self.add(EntryType::Directory, &to, m.mode(), &m)?;
                self.shared(&from, &to)?;
            } else if !m.is_file() {
                self.note(
                    Level::Unsupported,
                    &to,
                    "neither a file nor a folder: left out",
                );
            } else if !self.left_out(&m, &to) {
                let f = std::fs::File::open(&from).map_err(on(&from))?;
                self.content(&m, &to, m.mode(), m.len(), f)?;
            }
        }
        Ok(())
    }
}

const NOWHERE: &str =
    "which is not there: it stays a link (Kathará does not start a lab that has it)";
const ROUND: &str =
    "a folder that it is in: it stays a link (Kathará does not start a lab that has it)";

fn leads_nowhere(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ELOOP)
}

/// The names in a folder, in order: the same lab always gives the same archive.
fn names_in(folder: &Path) -> Result<Vec<OsString>, String> {
    let mut names = std::fs::read_dir(folder)
        .and_then(|d| {
            d.map(|e| e.map(|e| e.file_name()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(on(folder))?;
    names.sort();
    Ok(names)
}

fn header(t: EntryType, mode: u32, m: &Metadata) -> Header {
    let mut h = Header::new_gnu();
    h.set_entry_type(t);
    h.set_mode(mode & 0o7777);
    h.set_uid(0);
    h.set_gid(0);
    h.set_mtime(m.mtime().max(0) as u64);
    h.set_size(0);
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const MAX: usize = 1 << 20;

    /// What is in an archive: a file's mode and content, `-> target` for a link, `/` for a folder.
    fn unpacked(p: &Packed) -> BTreeMap<String, String> {
        let mut t = tar::Archive::new(flate2::read::GzDecoder::new(&p.tar_gz[..]));
        t.entries()
            .unwrap()
            .map(|e| {
                let mut e = e.unwrap();
                let name = e.path().unwrap().display().to_string();
                let mode = e.header().mode().unwrap();
                let what = match e.header().entry_type() {
                    EntryType::Directory => format!("{mode:o} /"),
                    EntryType::Symlink => {
                        format!("-> {}", e.link_name().unwrap().unwrap().display())
                    }
                    _ => {
                        let mut s = String::new();
                        e.read_to_string(&mut s).unwrap();
                        format!("{mode:o} {s}")
                    }
                };
                (name, what)
            })
            .collect()
    }

    fn write(lab: &Path, file: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let p = lab.join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, content).unwrap();
        p
    }

    #[test]
    fn a_text_written_on_windows_is_converted() {
        let same = |s: &[u8]| assert_eq!(as_on_linux(s.to_vec()), s);
        let to = |s: &[u8], t: &[u8]| assert_eq!(as_on_linux(s.to_vec()), t);
        to(b"ip a\r\nip r\r\n", b"ip a\nip r\n");
        to(b"\xef\xbb\xbfip a\n", b"ip a\n");
        to(b"\xef\xbb\xbf", b"");
        to("perché\r\r\n\r".as_bytes(), "perché\n\n\n".as_bytes());
        same(b"ip a\n\xef\xbb\xbf");
        same(b"perch\xe9\r\n");
        same(b"a\0\r\n");
        same(b"%PDF-1.4\r\n");
        same(b"");
    }

    #[test]
    fn the_files_of_a_device_are_those_that_kathara_gives_it() {
        let d = tempfile::tempdir().unwrap();
        let lab = d.path().join("lab");
        let x = write(&lab, "pc1/etc/x.sh", "#!/bin/sh\r\n");
        std::fs::set_permissions(&x, std::fs::Permissions::from_mode(0o700)).unwrap();
        write(&lab, "pc1/root/a.pcap", "capture");
        write(&lab, "pc1/.DS_Store", "");
        write(&lab, "pc1/.hidden", "");
        write(&lab, "pc1.startup", "\u{feff}ip a\r\n");
        write(&lab, "pc11.startup", "of another device");
        write(&d.path().join("common"), "f", "common\n");
        symlink("../../../common", lab.join("pc1/etc/common")).unwrap();
        symlink("/no/where", lab.join("pc1/etc/nowhere")).unwrap();
        symlink("itself", lab.join("pc1/etc/itself")).unwrap();
        symlink("..", lab.join("pc1/etc/round")).unwrap();
        write(&lab, "shared/t.txt", "as it is\r\n");
        symlink("t.txt", lab.join("shared/l")).unwrap();
        let p = pack(&lab, "pc1", MAX, None).unwrap();
        let want = [
            ("pc1.startup", "644 ip a\n"),
            ("pc1/.hidden", "644 "),
            ("pc1/etc", "755 /"),
            ("pc1/etc/common", "755 /"),
            ("pc1/etc/common/f", "644 common\n"),
            ("pc1/etc/itself", "-> itself"),
            ("pc1/etc/nowhere", "-> /no/where"),
            ("pc1/etc/round", "-> .."),
            ("pc1/etc/x.sh", "644 #!/bin/sh\n"),
            ("pc1/root", "755 /"),
            ("pc1/root/a.pcap", "644 capture"),
            ("shared/l", "-> t.txt"),
            ("shared/t.txt", "644 as it is\r\n"),
        ];
        let got = unpacked(&p);
        for (name, what) in want {
            assert_eq!(got.get(name).map(String::as_str), Some(what), "{name}");
        }
        assert_eq!(got.len(), want.len() + 1, "{got:?}");
        let told: Vec<&str> = p.notes.iter().map(|n| n.1.as_str()).collect();
        assert_eq!(
            told,
            ["pc1/etc/itself", "pc1/etc/nowhere", "pc1/etc/round"],
            "{:?}",
            p.notes
        );
        // the lab of an archive does not reach the files around it
        let p = pack(&lab, "pc1", MAX, Some(&lab)).unwrap();
        let got = unpacked(&p);
        assert_eq!(got["pc1/etc/common"], "-> ../../../common");
        assert!(p.notes.iter().any(|n| n.1 == "pc1/etc/common"));
        assert!(pack(&lab, "pc2", MAX, None).unwrap().tar_gz.len() > 1);
        std::fs::remove_dir_all(lab.join("shared")).unwrap();
        assert!(pack(&lab, "pc2", MAX, None).unwrap().tar_gz.is_empty());
    }

    #[test]
    fn captures_stay_behind_only_when_there_is_no_room() {
        let d = tempfile::tempdir().unwrap();
        // bytes that do not compress
        let mut x = 1u32;
        let noise: Vec<u8> = (0..3000)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 24) as u8
            })
            .collect();
        write(d.path(), "pc1/a.pcapng", &noise);
        write(d.path(), "pc1/b.txt", "b");
        let all = pack(d.path(), "pc1", 5000, None).unwrap();
        assert!(all.notes.is_empty());
        assert_eq!(
            all.tar_gz,
            pack(d.path(), "pc1", 5000, None).unwrap().tar_gz
        );
        let some = pack(d.path(), "pc1", 1000, None).unwrap();
        assert_eq!(unpacked(&some).keys().collect::<Vec<_>>(), ["pc1/b.txt"]);
        assert_eq!(some.notes.len(), 1);
        assert!(some.notes[0].2.contains("pc1/a.pcapng (2 KiB): left out"));
        write(d.path(), "pc1/c.bin", &noise);
        let e = pack(d.path(), "pc1", 1000, None).unwrap_err();
        assert!(e.contains("pc1/c.bin (2 KiB)"), "{e}");
    }
}
