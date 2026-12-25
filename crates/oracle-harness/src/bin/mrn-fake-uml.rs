// mrn-fake-uml — stands in for a UML kernel in command-spying scenarios (L2).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Installed as a symlink named like a kernel (`linux-6.12.95`, ...). It:
//  - records its argv, the content of <hostfs>/boot_parameters and the hostfs listing into
//    $MRN_SPY_LOG (tool "uml");
//  - serves the mconsole protocol on $UML_DIR/<umid>/mconsole (else $HOME/.uml/...), the
//    way a UML kernel does (bin/mconsole.ml: magic 0xcafebabe, version 2, 3×u32 header in
//    host byte order + 512 bytes; reply err/more/len + data), recording every request
//    (tool "mconsole") and exiting on `cad`, `halt`, `reboot`;
//  - plays the guest side of the hostfs file protocol of `exec` and `report`
//    (bin/scripts/marionnet-watch.sh), so that the host side can be observed without a guest;
//  - has a session of its own, as a UML kernel.

use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAGIC: u32 = 0xcafe_babe;
const HEADER: usize = 12;
const MAX_DATA: usize = 512;

fn log(obj: serde_json::Value) {
    if let Some(p) = std::env::var_os("MRN_SPY_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(p)
        {
            use std::os::fd::AsRawFd;
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) };
            let _ = writeln!(f, "{}", obj);
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}

fn now_us() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros()
}

fn param<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    let k = format!("{key}=");
    args.iter().find_map(|a| a.strip_prefix(&k))
}

fn reply(sock: &UnixDatagram, to: &SocketAddr, err: u32, data: &str) {
    let mut b = vec![0u8; HEADER + MAX_DATA];
    let d = data.as_bytes();
    let n = d.len().min(MAX_DATA - 1);
    b[0..4].copy_from_slice(&err.to_ne_bytes());
    b[4..8].copy_from_slice(&0u32.to_ne_bytes());
    b[8..12].copy_from_slice(&(n as u32).to_ne_bytes());
    b[HEADER..HEADER + n].copy_from_slice(&d[..n]);
    if let Some(p) = to.as_pathname() {
        let _ = sock.send_to(&b, p);
    } else {
        #[cfg(target_os = "linux")]
        {
            use std::os::linux::net::SocketAddrExt;
            if let Some(name) = to.as_abstract_name() {
                if let Ok(a) = SocketAddr::from_abstract_name(name) {
                    let _ = sock.send_to_addr(&b, &a);
                }
            }
        }
    }
}

/// Where a kernel has its sockets. As a real one does: a name that is too long, or that another
/// kernel has, gives way to one at random; whose a folder is, its file `pid` says.
fn folder(umid: &str) -> PathBuf {
    let all = std::env::var_os("UML_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".uml")))
        .unwrap_or_else(|| PathBuf::from("/tmp/uml"));
    let own = all.join(umid);
    let owner = std::fs::read_to_string(own.join("pid")).unwrap_or_default();
    let owner = owner.trim().parse::<u32>();
    let taken = owner.is_ok_and(|p| Path::new(&format!("/proc/{p}")).exists());
    if umid.len() < 64 && !taken {
        own
    } else {
        all.join(format!("r{}", std::process::id()))
    }
}

fn serve_hostfs(hostfs: &Path, umid: &str) {
    // exec.request: first line `id=<nonce> timeout=<s>`, then the command.
    let req = hostfs.join("exec.request");
    if let Ok(text) = std::fs::read_to_string(&req) {
        let _ = std::fs::remove_file(&req);
        let mut lines = text.splitn(2, '\n');
        let head = lines.next().unwrap_or("");
        let cmd = lines.next().unwrap_or("").trim_end().to_string();
        let id = head
            .split_whitespace()
            .find_map(|t| t.strip_prefix("id="))
            .unwrap_or("")
            .to_string();
        log(
            serde_json::json!({"ts": now_us(), "tool": "guest-exec", "umid": umid, "head": head, "command": cmd}),
        );
        let out = format!("fake-uml {umid}: {cmd}\n");
        let _ = std::fs::write(hostfs.join(".exec.out.part"), &out);
        let _ = std::fs::rename(hostfs.join(".exec.out.part"), hostfs.join("exec.out"));
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let _ = std::fs::write(
            hostfs.join("exec.done"),
            format!("id={id} status=0 epoch={epoch} lines=1 seconds=0\n"),
        );
    }
    let rreq = hostfs.join("report.request");
    if rreq.exists() {
        let _ = std::fs::remove_file(&rreq);
        log(serde_json::json!({"ts": now_us(), "tool": "guest-report", "umid": umid}));
        let _ = std::fs::write(
            hostfs.join(".report.md.part"),
            format!("# fake report of {umid}\n"),
        );
        let _ = std::fs::rename(hostfs.join(".report.md.part"), hostfs.join("report.md"));
        let _ = std::fs::write(hostfs.join("report.done"), b"");
    }
}

/// The header of a disk made for this image (`struct cow_header_v3`, in arch/um/drivers).
fn made_on(image: &Path) -> Option<Vec<u8>> {
    let file = image.metadata().ok()?;
    let mut header = b"OOOM\0\0\0\x03".to_vec();
    header.extend((file.mtime() as u32).to_be_bytes());
    header.extend(file.len().to_be_bytes());
    for n in [512u32, 4096, 0] {
        header.extend(n.to_be_bytes());
    }
    header.extend(image.as_os_str().as_bytes());
    header.resize(32 + 4096, 0);
    Some(header)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let argv0 = std::env::args().next().unwrap_or_default();
    let umid = param(&args, "umid").unwrap_or("uml-unknown").to_string();
    let hostfs = param(&args, "hostfs").map(|s| PathBuf::from(s.replace('\\', "")));
    let boot = hostfs
        .as_ref()
        .and_then(|h| std::fs::read_to_string(h.join("boot_parameters")).ok());
    let listing: Vec<String> = hostfs
        .as_ref()
        .and_then(|h| std::fs::read_dir(h).ok())
        .map(|rd| {
            let mut v: Vec<String> = rd
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
            v.sort();
            v
        })
        .unwrap_or_default();
    log(serde_json::json!({
        "ts": now_us(), "pid": std::process::id(), "tool": "uml", "argv0": argv0, "argv": args,
        "boot_parameters": boot, "hostfs_listing": listing
    }));

    unsafe { libc::setsid() };
    // MRN_FAKE_UML_LEAVES=1: what does not end with a kernel, one process in its session (as
    // those of a guest) and one in another (as the port helper), deaf to all but SIGKILL.
    if std::env::var_os("MRN_FAKE_UML_LEAVES").is_some() {
        for session in ["", "setsid "] {
            let line = format!("trap '' HUP INT TERM; exec {session}sleep 600");
            let sh = std::process::Command::new("sh").args(["-c", &line]).spawn();
            if let Err(e) = sh {
                eprintln!("mrn-fake-uml: sh: {e}");
            }
        }
    }

    // MRN_FAKE_UML_DIES=1: a kernel that this computer cannot run.
    if std::env::var_os("MRN_FAKE_UML_DIES").is_some() {
        std::process::exit(1);
    }

    // Like a real kernel, create the COW file of ubda= (`ubda=<cow>,<backing>`) if absent, so
    // that the history treeview has a state to copy (L2-08).
    let mut disk = param(&args, "ubda").unwrap_or_default().split(',');
    let mut next = || PathBuf::from(disk.next().unwrap_or_default().replace('\\', ""));
    let (cow, image) = (Some(next()).filter(|c| !c.as_os_str().is_empty()), next());
    // MRN_FAKE_UML_LOOKS=1: like a real kernel in this too, it makes a disk for the image that it
    // is given, and refuses one that was made for another.
    let looks = std::env::var_os("MRN_FAKE_UML_LOOKS").is_some();
    if let Some(c) = cow.as_ref().filter(|c| !c.exists()) {
        let made = if looks { made_on(&image) } else { None };
        let _ = std::fs::write(c, made.as_deref().unwrap_or(b"fake-uml COW\n"));
    } else if let Some(c) = cow.as_ref().filter(|_| looks) {
        let disk = std::fs::read(c).unwrap_or_default();
        let named = disk.get(32..).unwrap_or_default();
        let named = named.split(|b| *b == 0).next().unwrap_or_default();
        let named = PathBuf::from(std::ffi::OsStr::from_bytes(named));
        // (its first bytes: the date and the length of the image are among them)
        let is_it = |image: &Path| made_on(image).is_some_and(|m| disk.starts_with(&m[..32]));
        if !is_it(&image) && !is_it(&named) {
            std::process::exit(1);
        }
    }
    // MRN_FAKE_UML_BOOTS=2: a kernel that takes so many seconds to begin to answer.
    let boots = std::env::var("MRN_FAKE_UML_BOOTS").ok();
    if let Some(s) = boots.and_then(|s| s.parse().ok()) {
        std::thread::sleep(Duration::from_secs(s));
    }
    let dir = folder(&umid);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("pid"), format!("{}\n", std::process::id()));
    let sockp = dir.join("mconsole");
    let _ = std::fs::remove_file(&sockp);
    let sock = match UnixDatagram::bind(&sockp) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mrn-fake-uml: bind {}: {e}", sockp.display());
            std::process::exit(1);
        }
    };
    sock.set_read_timeout(Some(Duration::from_millis(200))).ok();
    let mut buf = vec![0u8; HEADER + MAX_DATA];
    loop {
        if let Some(h) = &hostfs {
            serve_hostfs(h, &umid);
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                if n < HEADER {
                    continue;
                }
                let magic = u32::from_ne_bytes(buf[0..4].try_into().unwrap());
                let version = u32::from_ne_bytes(buf[4..8].try_into().unwrap());
                let len =
                    (u32::from_ne_bytes(buf[8..12].try_into().unwrap()) as usize).min(n - HEADER);
                let cmd = String::from_utf8_lossy(&buf[HEADER..HEADER + len]).to_string();
                log(serde_json::json!({
                    "ts": now_us(), "tool": "mconsole", "umid": umid, "packet_len": n,
                    "magic_ok": magic == MAGIC, "version": version, "command": cmd
                }));
                // MRN_FAKE_UML_REFUSE="cad": answer these commands with an mconsole error.
                let refused = std::env::var("MRN_FAKE_UML_REFUSE")
                    .map(|v| v.split(',').any(|c| c == cmd))
                    .unwrap_or(false);
                let (err, data) = if refused {
                    (1, "refused by mrn-fake-uml")
                } else {
                    match cmd.split_whitespace().next().unwrap_or("") {
                        "version" => (0, "fake-uml 6.12.95"),
                        "config" => (0, "pts:/dev/pts/0"),
                        "cad" | "halt" | "reboot" | "sysrq" | "stop" | "go" => (0, ""),
                        _ => (1, "unknown command"),
                    }
                };
                reply(&sock, &from, err, data);
                // MRN_FAKE_UML_IGNORE="cad,halt": answer but do not die (a guest that does
                // not shut down), to observe the oracle's retry and kill policy.
                let ignored = std::env::var("MRN_FAKE_UML_IGNORE")
                    .map(|v| v.split(',').any(|c| c == cmd))
                    .unwrap_or(false);
                if !ignored && !refused && matches!(cmd.as_str(), "cad" | "halt" | "reboot") {
                    std::thread::sleep(Duration::from_millis(100));
                    // MRN_FAKE_UML_LAST_WORDS=3: a guest that takes so many seconds to shut
                    // down, and writes its disk last of all.
                    let last_words = std::env::var("MRN_FAKE_UML_LAST_WORDS");
                    if let (Some(s), Some(c)) = (last_words.ok(), &cow) {
                        std::thread::sleep(Duration::from_secs(s.parse().unwrap_or(1)));
                        let _ = std::fs::write(c, b"the last words of a guest\n");
                    }
                    let _ = std::fs::remove_file(&sockp);
                    std::process::exit(0);
                }
            }
            Err(_) => continue,
        }
    }
}
