// Client of the Marionnet control channel (`--control-socket`).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Protocol (oracle: bin/control_server.ml): one request = one line of text, one reply = one
// line of JSON, `{"ok":true,...}` or `{"ok":false,"error":<code>,"detail":<text>,...}`.
// One connection per session, kept open between requests: the servers read request after
// request on it (the oracle's `session` loop, `serve::session`), and dispatch from global
// state only. A connection per request, as `mrnctl` does, made the original create a thread
// per request; under the load of a snapshot (tens of requests in a row, beside a GUI) its GTK
// thread now and then fell 30 s behind. After any failure the connection is dropped and the
// next request opens a new one, so a reply that comes late can never be read as the answer to
// the next request.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Whether a kept connection can carry the next request: the server has not closed it (a
/// read would give end of file) and nothing is waiting on it unread. Checked without
/// blocking, before anything is written.
fn still_open(r: &BufReader<UnixStream>) -> bool {
    use std::io::{ErrorKind, Read};
    if !r.buffer().is_empty() {
        return false;
    }
    let s = r.get_ref();
    if s.set_nonblocking(true).is_err() {
        return false;
    }
    let mut byte = [0u8; 1];
    let open = matches!((&*s).read(&mut byte), Err(e) if e.kind() == ErrorKind::WouldBlock);
    s.set_nonblocking(false).is_ok() && open
}

/// A reply of the channel, parsed.
#[derive(Debug, Clone)]
pub struct Reply {
    pub raw: String,
    pub json: Value,
}

impl Reply {
    pub fn ok(&self) -> bool {
        self.json
            .get("ok")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
    pub fn error(&self) -> Option<&str> {
        self.json.get("error").and_then(Value::as_str)
    }
    pub fn get(&self, k: &str) -> Option<&Value> {
        self.json.get(k)
    }
}

/// The open connection, between two requests.
#[derive(Debug)]
struct Kept {
    r: BufReader<UnixStream>,
    /// Which one it is, from 1.
    no: u64,
    /// The replies that came on it, each with the requests that had it (`Client::its_reply`).
    answered: HashMap<String, Vec<String>>,
}

impl Kept {
    /// The next line that comes, without its end: the reply to `line`.
    fn reply(&mut self, line: &str, within: Duration) -> Result<String, String> {
        self.r.get_ref().set_read_timeout(Some(within)).ok();
        let mut buf = Vec::new();
        self.r
            .read_until(b'\n', &mut buf)
            .map_err(|e| format!("no reply to `{line}` within {within:?}: {e}"))?;
        if buf.is_empty() {
            return Err(format!("connection closed without a reply to `{line}`"));
        }
        if buf.pop() != Some(b'\n') {
            return Err(format!(
                "the reply to `{line}` ended before its end of line"
            ));
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// Whether something more comes, soon enough.
    fn more(&mut self, within: Duration) -> bool {
        self.r.get_ref().set_read_timeout(Some(within)).ok();
        matches!(self.r.fill_buf(), Ok(b) if !b.is_empty())
    }
}

/// How long the line after a copy is waited for (`Client::copies`): in vain where two requests
/// do have the same reply (`notifications`, then `notifications --clear`), some fifteen times in
/// a whole L1.
const AFTER_A_COPY: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 3_000 });

#[derive(Debug)]
pub struct Client {
    pub socket: PathBuf,
    /// The open connection, between two requests.
    conn: Mutex<Option<Kept>>,
    /// Connections opened so far.
    connects: std::sync::atomic::AtomicU64,
    /// On the sessions of the original, where to tell the replies that it sent twice.
    ///
    /// It listens on a port for the X clients of its guests, from 6000 up, and forks at each
    /// connection there; another original that starts tries those ports one after the other,
    /// for a free one. A fork made while a reply is on its way out has it in its own memory,
    /// and writes it once more when it ends, half a second later. Taken as the reply to the
    /// request of that moment, the copy put all those that followed out of step (seen on
    /// GitHub only: without IPv6 in the kernel the original does not open that port). A reply
    /// that another request had already is a copy if one more line comes after it; it is set
    /// aside then, and told. The port has no such excuse: there a reply out of place fails.
    copies: Option<Arc<Mutex<Vec<String>>>>,
    /// The last exchanges (request, reply or error, which connection), for a failure that
    /// needs them to be understood: `Client::recent`.
    trail: Mutex<std::collections::VecDeque<String>>,
}

/// How many exchanges `Client::recent` keeps.
const TRAIL: usize = 40;

/// The read deadline of the project verbs (see `Client::request`).
pub const PROJECT_VERB_READ_TIMEOUT: Duration = Duration::from_secs(180);

/// The transport timeout for a request: the `--timeout=N` it carries plus a margin, else a
/// default — the same rule as `mrnctl` (`transport_timeout_for`).
pub fn transport_timeout_for(line: &str) -> Duration {
    for tok in line.split_whitespace() {
        if let Some(n) = tok.strip_prefix("--timeout=") {
            if let Ok(n) = n.parse::<f64>() {
                return Duration::from_secs_f64(n + 15.0);
            }
        }
    }
    Duration::from_secs(30)
}

impl Client {
    pub fn new(socket: impl AsRef<Path>) -> Self {
        Client {
            socket: socket.as_ref().to_path_buf(),
            conn: Mutex::new(None),
            trail: Mutex::new(std::collections::VecDeque::new()),
            connects: std::sync::atomic::AtomicU64::new(0),
            copies: None,
        }
    }

    /// The client of a session of the original, which now and then sends a reply twice
    /// (`Client::copies`): the copies are set aside, and told in `copies`.
    pub fn of_the_original(socket: impl AsRef<Path>, copies: Arc<Mutex<Vec<String>>>) -> Self {
        Client {
            copies: Some(copies),
            ..Client::new(socket)
        }
    }

    /// Send one request; transport errors are `Err`, refusals are `Ok(Reply{ok:false})`.
    ///
    /// A request that carries no `--timeout=` gets `--timeout=30` appended: the oracle's
    /// default (5 s for its GTK thread to answer) is a latency budget meant for a person, and
    /// a loaded test machine exceeds it now and then ("the GTK main thread did not answer
    /// within 5.0s"). The option is generic in the oracle (`reserved_options`, parsed out of
    /// free tails too), so the request means the same thing. Not for the verbs whose
    /// `--timeout` has a meaning of its own (exec, report, wait, wait-all).
    pub fn request(&self, line: &str) -> Result<Reply, String> {
        let verb = line.split_whitespace().next().unwrap_or("");
        let line = if line.contains("--timeout=")
            || ["exec", "report", "wait", "wait-all"].contains(&verb)
            || verb.is_empty()
        {
            line.to_string()
        } else {
            format!("{line} --timeout=30")
        };
        // The project verbs block for as long as they need (they shut the network down and
        // write or unpack the archive in the serving thread): the oracle's own contract asks a
        // client for "a generous read timeout, not a --timeout" (control_server.ml, the
        // comment of `leave_current_project`). Measured once at the Phase 3 closure: an
        // oracle `close --no-save` unanswered after 45 s under `--jobs 4` (quirk Q-23).
        let mut timeout = transport_timeout_for(&line);
        if ["new", "open", "close", "save", "save-as"].contains(&verb) {
            timeout = timeout.max(PROJECT_VERB_READ_TIMEOUT);
        }
        self.request_with_timeout(&line, timeout)
    }

    pub fn request_with_timeout(&self, line: &str, timeout: Duration) -> Result<Reply, String> {
        let r = self.exchange(line, timeout);
        let mut t = self.trail.lock().unwrap_or_else(|p| p.into_inner());
        if t.len() == TRAIL {
            t.pop_front();
        }
        t.push_back(match &r {
            Ok((reply, conn)) => format!(
                "[conn {conn}] {line} -> {}",
                reply.raw.chars().take(160).collect::<String>()
            ),
            Err(e) => format!("{line} -> ERROR {e}"),
        });
        r.map(|(reply, _)| reply)
    }

    /// The last exchanges on this client, oldest first: which request got which reply, and on
    /// which connection (numbered from 1, a new number for each connect).
    pub fn recent(&self) -> String {
        let t = self.trail.lock().unwrap_or_else(|p| p.into_inner());
        t.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }

    fn exchange(&self, line: &str, timeout: Duration) -> Result<(Reply, u64), String> {
        if line.contains('\n') {
            return Err("a request is one line".into());
        }
        let mut slot = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        // the connection is put back only after a complete reply
        // a kept connection the server has closed meanwhile (or that holds bytes nobody asked
        // for) is not written to: the request goes on a new one, sent exactly once
        let mut kept = match slot.take().filter(|k| still_open(&k.r)) {
            Some(kept) => kept,
            None => Kept {
                r: BufReader::new(
                    UnixStream::connect(&self.socket)
                        .map_err(|e| format!("connect {}: {e}", self.socket.display()))?,
                ),
                no: self
                    .connects
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1,
                answered: HashMap::new(),
            },
        };
        kept.r
            .get_ref()
            .set_write_timeout(Some(Duration::from_secs(10)))
            .ok();
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        kept.r
            .get_mut()
            .write_all(&bytes)
            .map_err(|e| format!("sending `{line}`: {e}"))?;
        let raw = self.its_reply(&mut kept, line, timeout)?;
        let conn = kept.no;
        *slot = Some(kept);
        drop(slot);
        let json: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("reply to `{line}` is not JSON ({e}): {raw}"))?;
        Ok((Reply { raw, json }, conn))
    }

    /// The reply to `line`, the copies that the original sends set aside (`copies`).
    fn its_reply(&self, kept: &mut Kept, line: &str, within: Duration) -> Result<String, String> {
        let mut raw = kept.reply(line, within)?;
        let Some(told) = &self.copies else {
            return Ok(raw);
        };
        loop {
            let first = match kept.answered.get(&raw) {
                Some(had) if !had.iter().any(|l| l == line) => had[0].clone(),
                _ => break,
            };
            if !kept.more(AFTER_A_COPY) {
                break;
            }
            told.lock().unwrap_or_else(|p| p.into_inner()).push(format!(
                "the original sent its reply to `{first}` twice, the second time in the place \
                 of the reply to `{line}`: set aside"
            ));
            raw = kept.reply(line, within)?;
        }
        // a refusal is not remembered: many requests in a row may have the same one
        if raw.starts_with(r#"{"ok":true"#) {
            let had = kept.answered.entry(raw.clone()).or_default();
            if !had.iter().any(|l| l == line) {
                had.push(line.to_string());
            }
        }
        Ok(raw)
    }

    /// `request` + require `ok:true`.
    pub fn ok(&self, line: &str) -> Result<Reply, String> {
        let r = self.request(line)?;
        if r.ok() {
            Ok(r)
        } else {
            Err(format!("`{line}` refused: {}", r.raw))
        }
    }

    /// Wait until the channel answers `status`.
    pub fn wait_ready(
        &self,
        deadline: Duration,
        alive: &mut dyn FnMut() -> bool,
    ) -> Result<(), String> {
        let t0 = Instant::now();
        loop {
            if self.socket.exists() {
                if let Ok(r) = self.request_with_timeout("status", Duration::from_secs(5)) {
                    if r.ok() {
                        return Ok(());
                    }
                }
            }
            if !alive() {
                return Err("the session died before its control channel answered".into());
            }
            if t0.elapsed() > deadline {
                return Err(format!("control channel not ready after {deadline:?}"));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    /// A server that answers one request per connection, then closes it: the kept connection
    /// is dead at the second request, which must still go through, once.
    #[test]
    fn a_connection_closed_by_the_server_is_replaced_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("ctl.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (s, _) = listener.accept().unwrap();
                let mut r = BufReader::new(s);
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                seen.push(line.trim_end().to_string());
                r.get_mut().write_all(b"{\"ok\":true}\n").unwrap();
                // closed here, when `r` is dropped
            }
            seen
        });
        let c = Client::new(&sock);
        assert!(c
            .request_with_timeout("status", Duration::from_secs(5))
            .unwrap()
            .ok());
        // let the server close its end
        std::thread::sleep(Duration::from_millis(200));
        assert!(c
            .request_with_timeout("list", Duration::from_secs(5))
            .unwrap()
            .ok());
        assert_eq!(server.join().unwrap(), ["status", "list"]);
    }

    /// A server that keeps the connection: both requests go on the same one.
    #[test]
    fn an_open_connection_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("ctl.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut r = BufReader::new(s);
            let mut n = 0;
            for _ in 0..2 {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                r.get_mut().write_all(b"{\"ok\":true}\n").unwrap();
                n += 1;
            }
            n
        });
        let c = Client::new(&sock);
        assert!(c
            .request_with_timeout("status", Duration::from_secs(5))
            .unwrap()
            .ok());
        assert!(c
            .request_with_timeout("list", Duration::from_secs(5))
            .unwrap()
            .ok());
        assert_eq!(server.join().unwrap(), 2);
    }

    /// A server that keeps one connection and answers each request with the lines it is given.
    fn that_answers(replies: &'static [&'static [&'static str]]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("ctl.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut r = BufReader::new(s);
            for lines in replies {
                let mut asked = String::new();
                r.read_line(&mut asked).unwrap();
                for l in *lines {
                    std::thread::sleep(Duration::from_millis(50));
                    writeln!(r.get_mut(), "{l}").unwrap();
                }
            }
            // open until the client goes
            r.read_line(&mut String::new()).ok();
        });
        (dir, sock)
    }

    const ALL: &str = r#"{"ok":true,"components":["m1","m2"]}"#;
    const M1: &str = r#"{"ok":true,"component":"m1"}"#;
    const M2: &str = r#"{"ok":true,"component":"m2"}"#;

    /// The original's fork writes again a reply already given (`Client::copies`): not the reply
    /// to the request of that moment, which comes next.
    #[test]
    fn a_reply_that_the_original_sends_twice_is_set_aside() {
        let (_dir, sock) = that_answers(&[&[ALL], &[M1], &[ALL, M2]]);
        let copies = Arc::default();
        let c = Client::of_the_original(&sock, Arc::clone(&copies));
        for (line, reply) in [("can", ALL), ("get m1", M1), ("get m2", M2)] {
            assert_eq!(c.ok(line).unwrap().raw, reply);
        }
        let told = copies.lock().unwrap();
        assert_eq!(told.len(), 1);
        assert!(
            told[0].contains("`can --timeout=30` twice") && told[0].contains("`get m2"),
            "{told:?}"
        );
    }

    /// Two requests may have the same reply; and the port is not excused.
    #[test]
    fn a_reply_that_comes_again_alone_or_from_the_port_is_the_reply() {
        let (_dir, sock) = that_answers(&[&[M1], &[M1], &[M1]]);
        let copies = Arc::default();
        let c = Client::of_the_original(&sock, Arc::clone(&copies));
        assert_eq!(c.ok("get m1").unwrap().raw, M1);
        assert_eq!(c.ok("get m1 again").unwrap().raw, M1);
        let t0 = Instant::now();
        assert_eq!(c.ok("get m1 again").unwrap().raw, M1);
        assert!(t0.elapsed() < AFTER_A_COPY, "waited for twice");
        assert!(copies.lock().unwrap().is_empty());

        let (_dir, sock) = that_answers(&[&[ALL], &[ALL, M1]]);
        let c = Client::new(&sock);
        assert_eq!(c.ok("can").unwrap().raw, ALL);
        assert_eq!(c.ok("get m1").unwrap().raw, ALL);
    }
}
