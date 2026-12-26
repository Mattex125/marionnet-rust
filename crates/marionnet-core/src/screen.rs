// The graphical programs of the guests, on this computer's screen.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The images with graphical programs (Wireshark, xterm…) send them to an X server at
//! 172.23.0.254, port 6000: this computer, in the network that each guest has with it alone
//! (`eth42`). X servers do not listen to the network any more: this module does, and takes each
//! program to the screen of the user, the one of `$DISPLAY` (`bin/x.ml`, `fix_X_problems`).
//!
//! Whoever is let in there sees what is on the screen, and can type. The original lets in
//! anybody, on every address of the computer, and writes the key to the screen in a file that
//! each guest reads and the project keeps. Here:
//! - only that address is listened to, and only this user's guests get in: those that this
//!   computer reaches through a tap of the user;
//! - the key stays here: it is put in what each program says first, as `ssh -X` does.
//!
//! Some images know port 6000 alone, which the first Marionnet of the user has: it takes the
//! programs of the guests of another one to the screen of that one.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

/// This computer, for its guests (`ETH42_HOST_ADDRESS` of the gate that makes their taps).
const HERE: Ipv4Addr = Ipv4Addr::new(172, 23, 0, 254);

/// The port of the X server number 0. The images that move `eth42` out of sight know no other.
const FIRST_PORT: u16 = 6000;

/// The only kind of key that is still in use.
const COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

/// How often the relay looks at what tells nothing: a guest that has ended, a port that is free.
const LOOK: Duration = Duration::from_secs(2);

/// The programs shown at once: as many as an X server takes.
const PROGRAMS: usize = 256;

/// How long an X server may take to answer: some are started by the first who asks.
const ANSWER: Duration = Duration::from_secs(5);

/// Why no window opens on the screen that `$DISPLAY` names, if that is so: its X server is no more
/// (the end of an `ssh -X`), or does not let this user in. One that opened is not asked again.
pub fn closed() -> Option<String> {
    static OPENS: AtomicBool = AtomicBool::new(false);
    let variable = |name: &str| std::env::var_os(name);
    let name = variable("DISPLAY").filter(|name| !name.is_empty())?;
    if OPENS.load(Ordering::Relaxed) {
        return None;
    }
    let why = match Display::of(variable).map(|display| display.refusal()) {
        Some(Ok(None)) => {
            OPENS.store(true, Ordering::Relaxed);
            return None;
        }
        Some(Ok(Some(reason))) => format!("does not let Marionnet in ({reason})"),
        _ => "does not answer".into(),
    };
    let name = name.to_string_lossy();
    Some(format!("the screen {name}, which DISPLAY names, {why}"))
}

/// `x11_display_number`: the X server as a guest has to call it, a number and a screen. The first
/// time that it is asked, the relay begins.
pub fn for_a_guest() -> String {
    static NAME: OnceLock<String> = OnceLock::new();
    let begin = || {
        let display = Display::of(|name| std::env::var_os(name))?;
        // the first ones are taken by another Marionnet, or by an X server that does listen
        let mut ports = FIRST_PORT..FIRST_PORT + 64;
        let door = ports.find_map(|port| Some((port, listen(port).ok()?)))?;
        let name = format!("{}.{}", door.0 - FIRST_PORT, display.screen);
        let of_its_marionnet =
            move |tap: &str| Display::of_the_maker(tap).unwrap_or_else(|| display.clone());
        std::thread::Builder::new()
            .name("screen".into())
            .spawn(move || relay(vec![door], tap_of, of_its_marionnet))
            .ok()?;
        Some(name)
    };
    let name = NAME.get_or_init(|| begin().unwrap_or_else(|| "0.0".into()));
    name.clone()
}

/// An X server, as `$DISPLAY` names it.
#[derive(Debug, Clone, PartialEq)]
struct Display {
    /// `None`: of this computer, through its socket.
    host: Option<String>,
    number: u16,
    screen: u16,
    /// The file of the user's keys (`~/.Xauthority`).
    keys: Option<PathBuf>,
}

impl Display {
    /// The one of an environment.
    fn of(variable: impl Fn(&str) -> Option<OsString>) -> Option<Display> {
        let display = Display::named(variable("DISPLAY")?.to_str()?)?;
        let of_the_home = || Some(PathBuf::from(variable("HOME")?).join(".Xauthority"));
        let keys = variable("XAUTHORITY").map(PathBuf::from);
        Some(Display {
            keys: keys.or_else(of_the_home),
            ..display
        })
    }

    /// The one of the Marionnet that made this tap, when it is another one.
    fn of_the_maker(tap: &str) -> Option<Display> {
        let maker = crate::host::maker_of(tap, "mtap")?;
        if maker == std::process::id() as i32 {
            return None;
        }
        let environment = std::fs::read(format!("/proc/{maker}/environ")).ok()?;
        let variable = |name: &str| {
            let mut all = environment.split(|b| *b == 0);
            let value = |v: &'_ [u8]| -> Option<OsString> {
                let value = v.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
                Some(OsStr::from_bytes(value).to_owned())
            };
            all.find_map(value)
        };
        Display::of(variable)
    }

    fn named(name: &str) -> Option<Display> {
        let (host, numbers) = name.trim().rsplit_once(':')?;
        let (number, screen) = numbers.split_once('.').unwrap_or((numbers, "0"));
        let of_this_computer = matches!(host, "" | "unix") || host.ends_with("/unix");
        let host = host.trim_start_matches('[').trim_end_matches(']');
        Some(Display {
            host: (!of_this_computer).then(|| host.to_string()),
            number: number.parse().ok()?,
            screen: screen.parse().ok()?,
            keys: None,
        })
    }

    /// (One of this computer may listen to the network alone.)
    fn connect(&self) -> std::io::Result<UnixStream> {
        if self.host.is_none() {
            let socket = UnixStream::connect(format!("/tmp/.X11-unix/X{}", self.number));
            if socket.is_ok() {
                return socket;
            }
        }
        let host = self.host.as_deref().unwrap_or("localhost");
        let port = FIRST_PORT.saturating_add(self.number);
        let mut fault = std::io::ErrorKind::NotFound.into();
        for address in (host, port).to_socket_addrs()? {
            match TcpStream::connect_timeout(&address, ANSWER) {
                Ok(connection) => return as_a_stream(connection),
                Err(e) => fault = e,
            }
        }
        Err(fault)
    }

    /// Say what a program says first: why it lets none in, if it does not.
    fn refusal(&self) -> std::io::Result<Option<String>> {
        let mut program = &b"l\0\x0b\0\0\0\0\0\0\0\0\0"[..];
        let words = first_words(&mut program, self.key().as_deref())?;
        let mut server = self.connect()?;
        server.set_read_timeout(Some(ANSWER))?;
        server.write_all(&words)?;
        let mut answer = [0; 8];
        server.read_exact(&mut answer)?;
        if answer[0] == 1 {
            return Ok(None);
        }
        let mut reason = vec![0; answer[1].into()];
        server.read_exact(&mut reason)?;
        let reason = String::from_utf8_lossy(&reason);
        Ok(Some(reason.trim().to_string()))
    }

    /// The user's key to it, if there is one.
    fn key(&self) -> Option<Vec<u8>> {
        let keys = std::fs::read(self.keys.as_ref()?).ok()?;
        key_among(&keys, &self.addresses(), &self.number.to_string())
    }

    /// How the file of the keys calls it: a family of addresses, and the address.
    fn addresses(&self) -> Vec<(u16, Vec<u8>)> {
        const INTERNET: u16 = 0;
        const INTERNET_6: u16 = 6;
        const LOCAL: u16 = 256;
        let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        let this_computer = (LOCAL, name.trim().as_bytes().to_vec());
        let Some(host) = &self.host else {
            return vec![this_computer];
        };
        let all = (host.as_str(), 0).to_socket_addrs().into_iter().flatten();
        all.map(|address| match address.ip() {
            ip if ip.is_loopback() => this_computer.clone(),
            IpAddr::V4(ip) => (INTERNET, ip.octets().to_vec()),
            IpAddr::V6(ip) => (INTERNET_6, ip.octets().to_vec()),
        })
        .collect()
    }
}

/// The first key in the file for the display of this number at one of these addresses. An entry
/// is the family of an address, then the address, the number, the kind of key and the key, each
/// with its length before it.
fn key_among(mut file: &[u8], whose: &[(u16, Vec<u8>)], number: &str) -> Option<Vec<u8>> {
    const ANY_COMPUTER: u16 = 0xffff;
    fn word(file: &mut &[u8]) -> Option<u16> {
        let (word, rest) = file.split_first_chunk::<2>()?;
        *file = rest;
        Some(u16::from_be_bytes(*word))
    }
    fn text<'a>(file: &mut &'a [u8]) -> Option<&'a [u8]> {
        let length = word(file)?;
        let (text, rest) = file.split_at_checked(length.into())?;
        *file = rest;
        Some(text)
    }
    loop {
        let family = word(&mut file)?;
        let [address, its_number] = [text(&mut file)?, text(&mut file)?];
        let [kind, key] = [text(&mut file)?, text(&mut file)?];
        let of_it = |(f, a): &(u16, Vec<u8>)| (*f, a.as_slice()) == (family, address);
        if (family == ANY_COMPUTER || whose.iter().any(of_it))
            && (its_number.is_empty() || its_number == number.as_bytes())
            && kind == COOKIE
        {
            return Some(key.to_vec());
        }
    }
}

/// What a program says first to an X server, with this key in the place of its own.
fn first_words(program: &mut impl Read, key: Option<&[u8]>) -> std::io::Result<Vec<u8>> {
    let mut said = [0; 12];
    program.read_exact(&mut said)?;
    // the order of the bytes of its numbers
    let big = match said[0] {
        b'B' => true,
        b'l' => false,
        _ => return Err(std::io::ErrorKind::InvalidData.into()),
    };
    let number = |at: usize| match [said[at], said[at + 1]] {
        n if big => usize::from(u16::from_be_bytes(n)),
        n => usize::from(u16::from_le_bytes(n)),
    };
    let padded = |length: usize| length.next_multiple_of(4);
    let mut own = vec![0; padded(number(6)) + padded(number(8))];
    program.read_exact(&mut own)?;
    let Some(key) = key else {
        return Ok([&said[..], &own].concat());
    };
    for (at, text) in [(6, COOKIE), (8, key)] {
        let length = text.len() as u16;
        let length = match big {
            true => length.to_be_bytes(),
            false => length.to_le_bytes(),
        };
        said[at..at + 2].copy_from_slice(&length);
    }
    let mut words = said.to_vec();
    for text in [COOKIE, key] {
        words.extend(text);
        words.resize(padded(words.len()), 0);
    }
    Ok(words)
}

/// Listen to what comes to [`HERE`], an address that is there only while a guest is on.
fn listen(port: u16) -> std::io::Result<TcpListener> {
    let done = |result: i32| match result {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    };
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let door = unsafe { OwnedFd::from_raw_fd(fd) };
    let on: libc::c_int = 1;
    let size = |bytes: usize| bytes as libc::socklen_t;
    for (level, option) in [
        (libc::SOL_SOCKET, libc::SO_REUSEADDR),
        (libc::IPPROTO_IP, libc::IP_FREEBIND),
    ] {
        let value = (&raw const on).cast();
        done(unsafe { libc::setsockopt(fd, level, option, value, size(size_of_val(&on))) })?;
    }
    let mut address: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    address.sin_family = libc::AF_INET as libc::sa_family_t;
    address.sin_port = port.to_be();
    address.sin_addr.s_addr = u32::from_ne_bytes(HERE.octets());
    let there = (&raw const address).cast();
    done(unsafe { libc::bind(fd, there, size(size_of_val(&address))) })?;
    done(unsafe { libc::listen(fd, 16) })?;
    let door = TcpListener::from(door);
    door.set_nonblocking(true)?;
    Ok(door)
}

/// The tap behind which this user has a guest of this address. Who pretends to have it is not
/// answered: the guest is.
fn tap_of(guest: Ipv4Addr) -> Option<String> {
    let routes = std::fs::read_to_string("/proc/net/route").ok()?;
    let tap = route_to(&routes, guest)?;
    let owner = std::fs::read_to_string(format!("/sys/class/net/{tap}/owner")).ok()?;
    (owner.trim() == unsafe { libc::geteuid() }.to_string()).then(|| tap.to_string())
}

/// The interface of the route to this address alone, in a `/proc/net/route`.
fn route_to(routes: &str, address: Ipv4Addr) -> Option<&str> {
    routes.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let number = |i: usize| u32::from_str_radix(fields.get(i)?, 16).ok();
        let to = Ipv4Addr::from(number(1)?.to_ne_bytes());
        (to == address && number(7)? == u32::MAX).then_some(fields[0])
    })
}

/// A program of a guest that is on the screen.
struct Program {
    address: Ipv4Addr,
    tap: String,
    guest: UnixStream,
    screen: OnceLock<UnixStream>,
}

impl Program {
    /// Take what each side says to the other one, until both have finished.
    fn show(self: Arc<Program>, display: &Display) -> std::io::Result<()> {
        let words = first_words(&mut &self.guest, display.key().as_deref())?;
        let screen = display.connect()?;
        let screen = self.screen.get_or_init(|| screen);
        (&mut &*screen).write_all(&words)?;
        let program = self.clone();
        std::thread::Builder::new().spawn(move || {
            if let Some(screen) = program.screen.get() {
                let _ = std::io::copy(&mut &*screen, &mut &program.guest);
            }
            program.guest.shutdown(Shutdown::Write)
        })?;
        let _ = std::io::copy(&mut &self.guest, &mut &*screen);
        screen.shutdown(Shutdown::Write)
    }

    fn end(&self) {
        for side in [Some(&self.guest), self.screen.get()].iter().flatten() {
            let _ = side.shutdown(Shutdown::Both);
        }
    }
}

/// A connection of the network, for who takes any stream.
fn as_a_stream(connection: TcpStream) -> std::io::Result<UnixStream> {
    connection.set_nodelay(true)?;
    Ok(UnixStream::from(OwnedFd::from(connection)))
}

/// Answer at these doors (each has its port) for ever: a program of a guest, which is behind a
/// tap, goes to the screen that the tap says.
fn relay(
    mut doors: Vec<(u16, TcpListener)>,
    tap_of: impl Fn(Ipv4Addr) -> Option<String>,
    screen_of: impl Fn(&str) -> Display,
) {
    let mut programs: Vec<Weak<Program>> = vec![];
    loop {
        // a guest that is no more does not say that its programs have ended
        programs.retain(|p| {
            p.upgrade().is_some_and(|p| {
                let goes_on = tap_of(p.address).as_ref() == Some(&p.tap);
                if !goes_on {
                    p.end();
                }
                goes_on
            })
        });
        // the first port is free when the Marionnet that had it has ended
        let mut has_the_first = doors.iter().any(|d| d.0 == FIRST_PORT);
        if let (false, Ok(door)) = (has_the_first, listen(FIRST_PORT)) {
            doors.push((FIRST_PORT, door));
            has_the_first = true;
        }
        let quiet = has_the_first && programs.is_empty();
        let wait = if quiet { -1 } else { LOOK.as_millis() as i32 };
        let asked = |d: &(u16, TcpListener)| libc::pollfd {
            fd: d.1.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let mut asked: Vec<libc::pollfd> = doors.iter().map(asked).collect();
        unsafe { libc::poll(asked.as_mut_ptr(), asked.len() as libc::nfds_t, wait) };
        for ((_, door), asked) in doors.iter().zip(&asked) {
            if asked.revents == 0 {
                continue;
            }
            let Ok((guest, address)) = door.accept() else {
                // (no more files can be opened: not now)
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let IpAddr::V4(address) = address.ip() else {
                continue;
            };
            let (Some(tap), Ok(guest)) = (tap_of(address), as_a_stream(guest)) else {
                continue;
            };
            if programs.len() == PROGRAMS {
                continue;
            }
            let display = screen_of(&tap);
            let program = Arc::new(Program {
                address,
                tap,
                guest,
                screen: OnceLock::new(),
            });
            programs.push(Arc::downgrade(&program));
            let _ = std::thread::Builder::new().spawn(move || program.show(&display));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicU8, Ordering};

    #[test]
    fn a_display_has_a_host_a_number_and_a_screen() {
        let of = |host: Option<&str>, number, screen| {
            let host = host.map(String::from);
            Some(Display {
                host,
                number,
                screen,
                keys: None,
            })
        };
        for (name, display) in [
            (":0", of(None, 0, 0)),
            (":1.2", of(None, 1, 2)),
            ("unix:3", of(None, 3, 0)),
            ("here/unix:0.1", of(None, 0, 1)),
            ("localhost:10.0", of(Some("localhost"), 10, 0)),
            ("[::1]:0", of(Some("::1"), 0, 0)),
            ("", None),
            ("0", None),
            (":", None),
            (":x", None),
        ] {
            assert_eq!(Display::named(name), display, "{name}");
        }
    }

    #[test]
    fn the_key_is_the_one_of_the_display() {
        let entry = |family: u16, texts: [&[u8]; 4]| {
            let mut entry = family.to_be_bytes().to_vec();
            for text in texts {
                entry.extend((text.len() as u16).to_be_bytes());
                entry.extend(text);
            }
            entry
        };
        let file = [
            entry(256, [b"here", b"0", b"XDM-AUTHORIZATION-1", b"old"]),
            entry(256, [b"there", b"0", COOKIE, b"of another computer"]),
            entry(256, [b"here", b"1", COOKIE, b"of another display"]),
            entry(256, [b"here", b"0", COOKIE, b"the right one"]),
            entry(0, [&[192, 0, 2, 7], b"", COOKIE, b"of any display there"]),
            entry(0xffff, [b"", b"5", COOKIE, b"of any computer"]),
        ]
        .concat();
        let key = |family, address: &[u8], number| {
            let key = key_among(&file, &[(family, address.to_vec())], number)?;
            Some(String::from_utf8(key).unwrap())
        };
        assert_eq!(key(256, b"here", "0").as_deref(), Some("the right one"));
        let of_the_network = key(0, &[192, 0, 2, 7], "3");
        assert_eq!(of_the_network.as_deref(), Some("of any display there"));
        assert_eq!(key(256, b"x", "5").as_deref(), Some("of any computer"));
        assert_eq!(key(256, b"here", "4"), None);
        // a file that ends too early
        let whose = [(256, b"here".to_vec())];
        for end in 0..file.len() {
            key_among(&file[..end], &whose, "9");
        }
    }

    #[test]
    fn what_a_program_says_first_has_the_key_of_the_user() {
        let words = |order: u8, kind: &[u8], key: &[u8]| {
            let number = |n: usize| match order {
                b'B' => (n as u16).to_be_bytes(),
                _ => (n as u16).to_le_bytes(),
            };
            let mut words = vec![order, 0];
            for n in [11, 0, kind.len(), key.len(), 0] {
                words.extend(number(n));
            }
            for text in [kind, key] {
                words.extend(text);
                words.resize(words.len().next_multiple_of(4), 0);
            }
            words
        };
        for order in *b"Bl" {
            for own in [words(order, b"", b""), words(order, b"OTHER", b"its key")] {
                let then = [&own[..], b"the rest"].concat();
                let said = |key| {
                    let mut program = &then[..];
                    let words = first_words(&mut program, key).unwrap();
                    assert_eq!(program, b"the rest");
                    words
                };
                assert_eq!(said(None), own);
                assert_eq!(said(Some(b"secret")), words(order, COOKIE, b"secret"));
                assert!(first_words(&mut &own[..own.len() - 1], None).is_err());
            }
        }
        assert!(first_words(&mut &b"GET / HTTP/1.1\r\n\r\n"[..], None).is_err());
    }

    /// (Here there is no socket of the usual place: it is asked through the network.)
    #[test]
    fn a_screen_lets_in_or_says_why_not() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let display = Display {
            host: None,
            number: server.local_addr().unwrap().port() - FIRST_PORT,
            screen: 0,
            keys: None,
        };
        let who_is_told = |answer: &[u8]| {
            std::thread::scope(|s| {
                s.spawn(|| {
                    let (mut program, _) = server.accept().unwrap();
                    program.read_exact(&mut [0; 12]).unwrap();
                    program.write_all(answer).unwrap();
                });
                display.refusal()
            })
        };
        let yes = b"\x01\0\x0b\0\0\0\x02\0and the rest";
        assert_eq!(who_is_told(yes).unwrap(), None);
        let no = b"\0\x0b\x0b\0\0\0\x03\0Not today.\n\0";
        assert_eq!(who_is_told(no).unwrap().as_deref(), Some("Not today."));
        assert!(who_is_told(b"").is_err());
        drop(server);
        assert!(display.refusal().is_err());
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn a_guest_is_behind_the_route_to_it_alone() {
        let routes = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\n\
             eth0\t00000000\t010011AC\t0003\t0\t0\t0\t00000000\t0\n\
             br0\t000017AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\n\
             mtap7-1\t010017AC\t00000000\t0005\t0\t0\t0\tFFFFFFFF\t0\n";
        let to = |last| route_to(routes, Ipv4Addr::new(172, 23, 0, last));
        assert_eq!([to(1), to(2), to(0)], [Some("mtap7-1"), None, None]);
        assert_eq!(tap_of(HERE), None);
        assert_eq!(tap_of(Ipv4Addr::LOCALHOST), None);
    }

    /// Another Marionnet of the user has the screen that it was begun on, with the key to it.
    #[test]
    fn the_screen_of_another_marionnet_is_in_its_environment() {
        let begun_with = |variables: &[(&str, &str)]| {
            let mut other = Command::new("sleep");
            other.arg("60").env_clear().env("PATH", "/usr/bin:/bin");
            let mut other = other.envs(variables.iter().copied()).spawn().unwrap();
            let tap = format!("mtap{}-3", other.id());
            let of_it = Display::of_the_maker(&tap);
            other.kill().unwrap();
            other.wait().unwrap();
            assert_eq!(Display::of_the_maker(&tap), None, "of one that has ended");
            of_it.map(|d| (d.number, d.screen, d.keys))
        };
        let home = ("HOME", "/home/me");
        let keys = |file: &str| Some(PathBuf::from(file));
        let own = begun_with(&[("DISPLAY", ":7.1"), home]);
        assert_eq!(own, Some((7, 1, keys("/home/me/.Xauthority"))));
        let own = begun_with(&[home, ("XAUTHORITY", "/run/keys"), ("DISPLAY", ":8")]);
        assert_eq!(own, Some((8, 0, keys("/run/keys"))));
        assert_eq!(begun_with(&[("OLD_DISPLAY", ":9"), home]), None);
        let mine = format!("mtap{}-1", std::process::id());
        for tap in [&mine, "mtap", "mtapx-1", "eth0"] {
            assert_eq!(Display::of_the_maker(tap), None, "{tap}");
        }
    }

    /// A program is shown while its guest is there, on the screen of the guest's Marionnet; who
    /// is no guest is not answered.
    #[test]
    fn the_programs_of_a_guest_are_shown_until_it_ends() {
        static ITS_MARIONNET: AtomicU8 = AtomicU8::new(0);
        let tap_of = |_| match ITS_MARIONNET.load(Ordering::SeqCst) {
            0 => None,
            pid => Some(format!("mtap{pid}-1")),
        };
        let at = |l: &TcpListener| l.local_addr().unwrap();
        let [door, screen, other] = [(); 3].map(|()| TcpListener::bind("127.0.0.1:0").unwrap());
        let there = at(&door);
        let [first, second] = [&screen, &other].map(|screen| Display {
            host: Some("127.0.0.1".into()),
            number: at(screen).port() - FIRST_PORT,
            screen: 0,
            keys: None,
        });
        let screen_of = move |tap: &str| match tap {
            "mtap7-1" => first.clone(),
            _ => second.clone(),
        };
        std::thread::spawn(move || relay(vec![(FIRST_PORT, door)], tap_of, screen_of));
        let hello = |who: u8| [b'l', 0, 11, 0, who, 0, 0, 0, 0, 0, 0, 0];
        let program = |who| {
            let mut program = TcpStream::connect(there).unwrap();
            let long = Some(Duration::from_secs(20));
            program.set_read_timeout(long).unwrap();
            program.write_all(&hello(who)).unwrap();
            program
        };
        let heard = |mut from: &TcpStream, length: usize| {
            let mut heard = vec![0; length];
            from.read_exact(&mut heard).map(|()| heard)
        };
        // (two programs come to the screen in any order)
        let shown = |screen: &TcpListener| {
            let (shown, _) = screen.accept().unwrap();
            let who = heard(&shown, 12).unwrap()[4];
            (who, shown)
        };

        let nobody = program(0);
        assert!(heard(&nobody, 1).is_err(), "nobody's program was shown");
        ITS_MARIONNET.store(7, Ordering::SeqCst);
        let (one, two) = (program(1), program(2));
        let mut both = [shown(&screen), shown(&screen)];
        both.sort_by_key(|(who, _)| *who);
        let [(1, first), (2, second)] = both else {
            panic!("{both:?}");
        };
        (&first).write_all(b"welcome").unwrap();
        assert_eq!(heard(&one, 7).unwrap(), b"welcome");
        (&one).write_all(b"draw").unwrap();
        assert_eq!(heard(&first, 4).unwrap(), b"draw");
        // it ends by itself, and the other one with its guest
        drop(one);
        assert!(heard(&first, 1).is_err());
        ITS_MARIONNET.store(8, Ordering::SeqCst);
        assert!(heard(&second, 1).is_err() && heard(&two, 1).is_err());
        // a guest of another Marionnet, which is on another screen
        let _three = program(3);
        assert_eq!(shown(&other).0, 3);
    }
}
