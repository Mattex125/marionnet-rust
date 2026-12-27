// The GUI's link to the core: requests off the main thread, replies and events as futures.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The GTK main thread never touches the core's lock. Requests (the control channel's verbs,
//! so that validation and messages are the oracle's) and typed operations (`core::api`) run
//! on worker threads: one ordered queue for everything that changes the session, one for the
//! requests that wait by design (`exec`, `report`, `wait`, `wait-all`), so that they never
//! hold up the others, and one for what cannot wait for them: powering off a guest, while a
//! project that is being closed waits for it to shut down. Their results come back through
//! channels, awaited on the main loop; the core's events arrive the same way, and before the
//! answer to the request that caused them. A remote session (another process's control socket) is
//! a later variant of the same link (Phase 4, step 4.8).

use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::events::Event;
use marionnet_core::project::State;
use serde_json::Value;
use std::sync::{Arc, OnceLock};

type Job = Box<dyn FnOnce(&Server) + Send>;

/// What is said of a job that has no answer: it stopped halfway (`worker`).
pub const FAILED: &str =
    "an internal error stopped this halfway: the terminal that started Marionnet says more";

/// An in-process core.
#[derive(Clone)]
pub struct CoreLink {
    server: Arc<Server>,
    ordered: async_channel::Sender<Job>,
    long: async_channel::Sender<Job>,
    urgent: async_channel::Sender<Job>,
    /// The events that the window has not heard of yet.
    news: Arc<OnceLock<async_channel::Receiver<Event>>>,
    /// Verbs sent so far (tests: what is shown comes from events, not from polling).
    requests: Arc<std::sync::atomic::AtomicU64>,
}

fn worker(name: &str, server: Arc<Server>, rx: async_channel::Receiver<Job>) {
    let _ = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            while let Ok(job) = rx.recv_blocking() {
                // a job that panics loses its answer (its caller gets `None`, or `FAILED`), not
                // the queue: the next jobs still run (the state guard has marked what was
                // published as stale, events.rs)
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&server)));
            }
        });
}

/// Where a request waits for its turn.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Queue {
    Ordered,
    Long,
    Urgent,
}

fn queue_of(line: &str) -> Queue {
    match line.split_whitespace().next() {
        Some("exec" | "report" | "wait" | "wait-all") => Queue::Long,
        // (`can`: the menu that offers the power off asks it first)
        Some("poweroff" | "poweroff-all" | "can") => Queue::Urgent,
        _ => Queue::Ordered,
    }
}

impl CoreLink {
    pub fn new(server: Arc<Server>) -> CoreLink {
        let (ordered, orx) = async_channel::unbounded::<Job>();
        let (long, lrx) = async_channel::unbounded::<Job>();
        let (urgent, urx) = async_channel::unbounded::<Job>();
        worker("core-requests", server.clone(), orx);
        worker("core-long-requests", server.clone(), lrx);
        worker("core-urgent", server.clone(), urx);
        CoreLink {
            server,
            ordered,
            long,
            urgent,
            news: Arc::default(),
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
        queue: Queue,
        f: impl FnOnce(&Server) -> T + Send + 'static,
    ) -> Option<T> {
        let (tx, rx) = async_channel::bounded(1);
        let job: Job = Box::new(move |s| {
            let _ = tx.send_blocking(f(s));
        });
        let queue = match queue {
            Queue::Ordered => &self.ordered,
            Queue::Long => &self.long,
            Queue::Urgent => &self.urgent,
        };
        queue.send(job).await.ok()?;
        let answer = rx.recv().await.ok();
        // what the job did was published before its answer: the window hears of it first
        if self.news.get().is_some_and(|n| !n.is_empty()) {
            glib::timeout_future(std::time::Duration::ZERO).await;
        }
        answer
    }

    /// A request of the control protocol; its JSON reply (`{"ok":false,…}` when there is none).
    pub async fn request(&self, line: impl Into<String>) -> Value {
        let line = line.into();
        self.requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.run(queue_of(&line), move |s| s.dispatch(&line).0.to_value())
            .await
            .unwrap_or_else(
                || serde_json::json!({"ok": false, "error": "internal", "detail": FAILED}),
            )
    }

    /// A read-only verb (`ifconfig`, `history`…) for a view that follows the events: not
    /// counted with the requests, which a view refreshing on an event is not.
    pub async fn read_verb(&self, line: impl Into<String>) -> Value {
        let line = line.into();
        self.run(Queue::Ordered, move |s| s.dispatch(&line).0.to_value())
            .await
            .unwrap_or_else(|| serde_json::json!({"ok": false, "detail": FAILED}))
    }

    /// A typed operation on the locked state (`marionnet_core::api`), in the ordered queue.
    pub async fn with_state<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> T + Send + 'static,
    ) -> Option<T> {
        self.run(Queue::Ordered, move |s| {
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
        self.run(Queue::Ordered, f).await
    }

    /// A read of the state (a read-only guard: reading publishes no event, so a refresh
    /// triggered by an event never triggers another one).
    pub async fn read_state<T: Send + 'static>(
        &self,
        f: impl FnOnce(&State) -> T + Send + 'static,
    ) -> Option<T> {
        self.run(Queue::Ordered, move |s| f(&s.lock())).await
    }

    /// The same, without waiting for what was asked before (a project that is being closed waits
    /// for its machines to shut down): for a question that somebody is waiting for.
    pub async fn read_state_now<T: Send + 'static>(
        &self,
        f: impl FnOnce(&State) -> T + Send + 'static,
    ) -> Option<T> {
        self.run(Queue::Urgent, move |s| f(&s.lock())).await
    }

    /// The core's events (the complete state first, then the changes). Subscribing takes the
    /// core's lock: it is done by the ordered worker, never by the caller (the GTK thread).
    pub fn events(&self) -> async_channel::Receiver<Event> {
        let (tx, rx) = async_channel::unbounded();
        let job: Job = Box::new(move |s| s.subscribe_with(tx));
        let _ = self.ordered.send_blocking(job);
        rx
    }

    /// The window hears every event, on the main loop, until `hear` says that it is gone
    /// (`false`). Before anything else that waits there: whoever asked for something finds the
    /// window as the answer says.
    pub fn listen(&self, hear: impl Fn(Event) -> bool + 'static) {
        let news = self.events();
        let _ = self.news.set(news.clone());
        let heard = async move {
            while let Ok(e) = news.recv().await {
                if !hear(e) {
                    break;
                }
            }
            news.close();
        };
        glib::MainContext::ref_thread_default()
            .spawn_local_with_priority(glib::Priority::HIGH, heard);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    fn new_link() -> CoreLink {
        let inventory = marionnet_core::inventory::Inventory::default();
        let server = Server::new(State::new(Arc::new(inventory))).unwrap();
        CoreLink::new(Arc::new(server))
    }

    /// Wait for an answer in a main loop of one's own: the tests run together, and the
    /// application's belongs to one thread at a time.
    fn wait<T>(f: impl std::future::Future<Output = T>) -> T {
        glib::MainContext::new().block_on(f)
    }

    #[test]
    fn what_a_request_did_is_heard_before_its_answer() {
        let link = new_link();
        let file = std::env::temp_dir().join(format!("mrn-news-{}.mar", std::process::id()));
        let (last, listens) = (Rc::new(RefCell::default()), Rc::new(Cell::new(true)));
        let (heard, still) = (last.clone(), listens.clone());
        let requests = async {
            link.listen(move |e| {
                if let Event::NodeState { name, .. } = e {
                    *heard.borrow_mut() = name;
                }
                still.get()
            });
            link.request(format!("new {}", file.display())).await;
            let mut first = vec![];
            for k in 0..300 {
                let name = format!("h{k}");
                let answer = link.request(format!("add hub {name}")).await;
                if answer["ok"] != true || *last.borrow() != name {
                    first.push(answer);
                }
            }
            // (its loop goes away after this: nobody may be listening there)
            listens.set(false);
            link.request("close --no-save").await;
            first
        };
        let main_loop = glib::MainContext::new();
        let first = main_loop.with_thread_default(|| main_loop.block_on(requests));
        assert_eq!(
            first.unwrap(),
            Vec::<Value>::new(),
            "answers before the news"
        );
    }

    #[test]
    fn a_panicking_job_does_not_stop_the_queue() {
        let link = new_link();
        let none = wait(link.with_server(|_| -> u32 { panic!("boom") }));
        assert_eq!(none, None);
        assert_eq!(wait(link.with_server(|_| 7)), Some(7));
    }

    #[test]
    fn waiting_verbs_have_their_own_queue() {
        assert_eq!(queue_of("exec m1 true --timeout=10"), Queue::Long);
        assert_eq!(queue_of("wait-all --state=on"), Queue::Long);
        assert_eq!(queue_of("start m1"), Queue::Ordered);
        assert_eq!(queue_of("stop m1"), Queue::Ordered);
        assert_eq!(queue_of(""), Queue::Ordered);
    }

    /// While a project is being closed, and a guest does not want to shut down.
    #[test]
    fn a_power_off_does_not_wait_for_what_waits_for_the_guest() {
        let link = new_link();
        let (go_on, closing) = std::sync::mpsc::channel::<()>();
        let close: Job = Box::new(move |_| {
            let _ = closing.recv_timeout(std::time::Duration::from_secs(20));
        });
        link.ordered.send_blocking(close).unwrap();
        for request in ["can m1", "poweroff m1", "poweroff-all"] {
            let t0 = std::time::Instant::now();
            let answer = wait(link.request(request));
            assert!(answer["error"].is_string() || answer["ok"] == true);
            let waited = t0.elapsed();
            assert!(waited.as_secs() < 10, "`{request}` waited {waited:?}");
        }
        go_on.send(()).unwrap();
    }
}
