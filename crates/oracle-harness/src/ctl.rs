// Client of the Marionnet control channel (`--control-socket`).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Protocol (oracle: bin/control_server.ml): one request = one line of text, one reply = one
// line of JSON, `{"ok":true,...}` or `{"ok":false,"error":<code>,"detail":<text>,...}`.
// One connection per session, kept open between requests: the servers read request after
// request on it (the oracle's `session` loop, `serve::session`), and dispatch from global
// state only. A connection per request, as `mrnctl` does, made the original create a thread
// per request; under the load of a snapshot (tens of requests in a row, beside a GUI) it now
// and then closed one unanswered or let its GTK thread fall 30 s behind (quirk Q-43). After
// any failure the connection is dropped and the next request opens a new one, so a reply
// that comes late can never be read as the answer to the next request.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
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

#[derive(Debug)]
pub struct Client {
    pub socket: PathBuf,
    /// The open connection, between two requests.
    conn: Mutex<Option<(BufReader<UnixStream>, u64)>>,
    /// Connections opened so far.
    connects: std::sync::atomic::AtomicU64,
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
        let (mut r, conn) = match slot.take().filter(|(r, _)| still_open(r)) {
            Some(kept) => kept,
            None => (
                BufReader::new(
                    UnixStream::connect(&self.socket)
                        .map_err(|e| format!("connect {}: {e}", self.socket.display()))?,
                ),
                self.connects
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1,
            ),
        };
        r.get_ref().set_read_timeout(Some(timeout)).ok();
        r.get_ref()
            .set_write_timeout(Some(Duration::from_secs(10)))
            .ok();
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        r.get_mut()
            .write_all(&bytes)
            .map_err(|e| format!("sending `{line}`: {e}"))?;
        let mut buf = Vec::new();
        r.read_until(b'\n', &mut buf)
            .map_err(|e| format!("no reply to `{line}` within {timeout:?}: {e}"))?;
        if buf.is_empty() {
            return Err(format!("connection closed without a reply to `{line}`"));
        }
        if buf.last() != Some(&b'\n') {
            return Err(format!(
                "the reply to `{line}` ended before its end of line"
            ));
        }
        *slot = Some((r, conn));
        drop(slot);
        let raw = String::from_utf8_lossy(&buf)
            .trim_end_matches('\n')
            .to_string();
        let json: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("reply to `{line}` is not JSON ({e}): {raw}"))?;
        Ok((Reply { raw, json }, conn))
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
}
