// The GUI's link to the core: requests off the main thread, replies and events as futures.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The GTK main thread never touches the core's lock. Requests (the control channel's verbs,
//! so that validation and messages are the oracle's) and typed operations (`core::api`) run
//! on worker threads: one ordered queue for everything that changes the session, one for the
//! requests that wait by design (`exec`, `report`, `wait`, `wait-all`), so that they never
//! hold up the others. Their results come back through channels, awaited on the main loop;
//! the core's events arrive the same way. A remote session (another process's control
//! socket) is a later variant of the same link (Phase 4, step 4.8).

use marionnet_core::control::Server;
use marionnet_core::events::Event;
use marionnet_core::project::State;
use serde_json::Value;
use std::sync::Arc;

type Job = Box<dyn FnOnce(&Server) + Send>;

/// An in-process core.
#[derive(Clone)]
pub struct CoreLink {
    server: Arc<Server>,
    ordered: async_channel::Sender<Job>,
    long: async_channel::Sender<Job>,
    /// Verbs sent so far (tests: what is shown comes from events, not from polling).
    requests: Arc<std::sync::atomic::AtomicU64>,
}

fn worker(name: &str, server: Arc<Server>, rx: async_channel::Receiver<Job>) {
    let _ = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            while let Ok(job) = rx.recv_blocking() {
                job(&server);
            }
        });
}

/// The verbs whose answer waits on purpose: they get their own queue.
fn is_long(line: &str) -> bool {
    matches!(
        line.split_whitespace().next(),
        Some("exec" | "report" | "wait" | "wait-all")
    )
}

impl CoreLink {
    pub fn new(server: Arc<Server>) -> CoreLink {
        let (ordered, orx) = async_channel::unbounded::<Job>();
        let (long, lrx) = async_channel::unbounded::<Job>();
        worker("core-requests", server.clone(), orx);
        worker("core-long-requests", server.clone(), lrx);
        CoreLink {
            server,
            ordered,
            long,
            requests: Arc::default(),
        }
    }

    /// How many verbs were sent through this link.
    pub fn requests_sent(&self) -> u64 {
        self.requests.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn server(&self) -> &Arc<Server> {
        &self.server
    }

    async fn run<T: Send + 'static>(
        &self,
        long: bool,
        f: impl FnOnce(&Server) -> T + Send + 'static,
    ) -> Option<T> {
        let (tx, rx) = async_channel::bounded(1);
        let job: Job = Box::new(move |s| {
            let _ = tx.send_blocking(f(s));
        });
        let q = if long { &self.long } else { &self.ordered };
        q.send(job).await.ok()?;
        rx.recv().await.ok()
    }

    /// A request of the control protocol; its JSON reply (`{"ok":false,…}` when the core is
    /// gone).
    pub async fn request(&self, line: impl Into<String>) -> Value {
        let line = line.into();
        self.requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let long = is_long(&line);
        self.run(long, move |s| s.dispatch(&line).0.to_value())
            .await
            .unwrap_or_else(|| serde_json::json!({"ok": false, "error": "internal", "detail": "the core is gone"}))
    }

    /// A read-only verb (`ifconfig`, `history`…) for a view that follows the events: not
    /// counted with the requests, which a view refreshing on an event is not.
    pub async fn read_verb(&self, line: impl Into<String>) -> Value {
        let line = line.into();
        self.run(false, move |s| s.dispatch(&line).0.to_value())
            .await
            .unwrap_or_else(|| serde_json::json!({"ok": false, "detail": "the core is gone"}))
    }

    /// A typed operation on the locked state (`marionnet_core::api`), in the ordered queue.
    pub async fn with_state<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> T + Send + 'static,
    ) -> Option<T> {
        self.run(false, move |s| {
            let mut g = s.lock();
            f(&mut g)
        })
        .await
    }

    /// Several steps as one job of the ordered queue (nothing else runs in between): e.g. a
    /// verb and the typed operation that completes it.
    pub async fn with_server<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Server) -> T + Send + 'static,
    ) -> Option<T> {
        self.run(false, f).await
    }

    /// A read of the state (a read-only guard: reading publishes no event, so a refresh
    /// triggered by an event never triggers another one).
    pub async fn read_state<T: Send + 'static>(
        &self,
        f: impl FnOnce(&State) -> T + Send + 'static,
    ) -> Option<T> {
        self.run(false, move |s| {
            let g = s.lock();
            f(&g)
        })
        .await
    }

    /// The core's events (the complete state first, then the changes).
    pub fn events(&self) -> async_channel::Receiver<Event> {
        self.server.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_verbs_have_their_own_queue() {
        assert!(is_long("exec m1 true --timeout=10"));
        assert!(is_long("wait-all --state=on"));
        assert!(!is_long("start m1"));
        assert!(!is_long(""));
    }
}
