// Push events from the core: what changed, without polling.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The session state lives behind one mutex. Every acquisition goes through
//! [`guard`] (used by `life::lock` and `Server::st`), which returns a [`StateGuard`]. When a
//! guard that has been used mutably is dropped, the state is compared with the snapshot that
//! was last published, and the differences are sent to the subscribers of the [`EventBus`]:
//! component states, cable states, the project's name and saved flag, new notifications, and
//! a conservative `ModelChanged` (any mutable section may have changed the model or a
//! treeview: a subscriber coalesces them).
//!
//! Rules that keep this deadlock-free:
//! - the bus has its own lock, always taken after the State lock, never before;
//! - channels are unbounded and written with `try_send`: publishing never blocks, whatever a
//!   subscriber does (or does not do);
//! - no callback ever runs under a lock: subscribers read their channel in their own thread;
//! - events that do not depend on the State (the traffic of the cables) are published
//!   without taking it.

use crate::model::DevState;
use crate::project::{Notification, State};
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

/// What a subscriber is told.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A project was opened, created, saved, renamed or closed, or its saved flag changed.
    ProjectChanged {
        active: bool,
        file: Option<PathBuf>,
        saved: bool,
    },
    /// The model or a treeview may have changed: refetch what is shown.
    ModelChanged { revision: u64 },
    /// A component appeared or changed state.
    NodeState { name: String, state: DevState },
    /// A component is gone (deleted, or the project closed).
    NodeRemoved { name: String },
    /// A cable appeared or changed (state, plugged, living endpoints, correctness).
    CableState {
        name: String,
        state: DevState,
        connected: bool,
        alive: u8,
        correct: bool,
    },
    /// A cable is gone.
    CableRemoved { name: String },
    /// A notification of the session (as `notifications` lists them).
    Notification(Notification),
    /// Traffic seen on a cable (from the blinker of its wirefilter, throttled).
    Traffic { cable: String },
}

/// The subscribers.
#[derive(Default)]
pub struct EventBus {
    subs: Mutex<Vec<async_channel::Sender<Event>>>,
}

impl EventBus {
    /// A new subscriber: an unbounded channel, read with `recv_blocking` or `.recv().await`.
    pub fn subscribe(&self) -> async_channel::Receiver<Event> {
        let (tx, rx) = async_channel::unbounded();
        self.subscribe_with(tx);
        rx
    }

    /// The same, with a channel that somebody listens to already.
    pub fn subscribe_with(&self, tx: async_channel::Sender<Event>) {
        self.lock().push(tx);
    }

    pub fn has_subscribers(&self) -> bool {
        let mut subs = self.lock();
        subs.retain(|s| !s.is_closed());
        !subs.is_empty()
    }

    /// Send events to every live subscriber; never blocks.
    pub fn publish(&self, events: Vec<Event>) {
        if events.is_empty() {
            return;
        }
        let mut subs = self.lock();
        subs.retain(|s| !s.is_closed());
        for e in events {
            for s in subs.iter() {
                let _ = s.try_send(e.clone());
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<async_channel::Sender<Event>>> {
        self.subs.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[derive(Debug, Clone, PartialEq)]
struct CableSnap {
    name: String,
    state: DevState,
    connected: bool,
    alive: u8,
    correct: bool,
}

/// What was last published.
#[derive(Debug, Clone)]
pub struct Snapshot {
    nodes: Vec<(String, DevState)>,
    cables: Vec<CableSnap>,
    project: (bool, Option<PathBuf>, bool),
    last_seq: i64,
    /// The subscribers may have missed changes: the next publication is a full one.
    stale: bool,
}

impl Default for Snapshot {
    /// Nothing published yet: the first publication is a full one.
    fn default() -> Snapshot {
        Snapshot {
            nodes: vec![],
            cables: vec![],
            project: (false, None, false),
            last_seq: 0,
            stale: true,
        }
    }
}

impl Snapshot {
    fn of(st: &State) -> Snapshot {
        Snapshot {
            nodes: st
                .net
                .nodes
                .iter()
                .map(|n| (n.name.clone(), n.state))
                .collect(),
            cables: st
                .net
                .cables
                .iter()
                .map(|c| CableSnap {
                    name: c.name.clone(),
                    state: c.state,
                    connected: c.connected,
                    alive: c.alive,
                    correct: st.net.cable_is_correct(c),
                })
                .collect(),
            project: (st.active(), st.filename.clone(), st.saved()),
            last_seq: st.notes.last_seq,
            stale: false,
        }
    }
}

fn cable_event(c: &CableSnap) -> Event {
    Event::CableState {
        name: c.name.clone(),
        state: c.state,
        connected: c.connected,
        alive: c.alive,
        correct: c.correct,
    }
}

/// The events that lead from `old` to `new` (everything, when `old` is stale).
fn diff(old: &Snapshot, new: &Snapshot, notes: &[Notification], revision: u64) -> Vec<Event> {
    let full = old.stale;
    let mut v = vec![];
    if full || old.project != new.project {
        v.push(Event::ProjectChanged {
            active: new.project.0,
            file: new.project.1.clone(),
            saved: new.project.2,
        });
    }
    for (name, state) in &new.nodes {
        let before = old.nodes.iter().find(|(n, _)| n == name).map(|(_, s)| *s);
        if full || before != Some(*state) {
            v.push(Event::NodeState {
                name: name.clone(),
                state: *state,
            });
        }
    }
    for (name, _) in &old.nodes {
        if !new.nodes.iter().any(|(n, _)| n == name) {
            v.push(Event::NodeRemoved { name: name.clone() });
        }
    }
    for c in &new.cables {
        let before = old.cables.iter().find(|o| o.name == c.name);
        if full || before != Some(c) {
            v.push(cable_event(c));
        }
    }
    for c in &old.cables {
        if !new.cables.iter().any(|n| n.name == c.name) {
            v.push(Event::CableRemoved {
                name: c.name.clone(),
            });
        }
    }
    v.extend(
        notes
            .iter()
            .filter(|n| n.seq > old.last_seq)
            .cloned()
            .map(Event::Notification),
    );
    v.push(Event::ModelChanged { revision });
    v
}

impl State {
    /// A new subscriber gets everything at the next publication.
    pub(crate) fn mark_published_stale(&mut self) {
        self.published.stale = true;
    }

    /// Compare with what was last published, publish the differences, remember the new
    /// snapshot. Without subscribers nothing is computed: the snapshot is marked stale, and
    /// the first publication after a subscription is a full one.
    fn publish_changes(&mut self) {
        if !self.events.has_subscribers() {
            self.published.stale = true;
            return;
        }
        self.revision += 1;
        let new = Snapshot::of(self);
        let events = diff(&self.published, &new, &self.notes.list, self.revision);
        self.published = new;
        self.events.publish(events);
    }
}

/// The session state, of one thread at a time, each in its turn. A `Mutex` alone promises no
/// turns: while "start everything" was at work, one component after the other, whoever asked for
/// the state waited for all of them.
pub struct Session {
    state: Mutex<State>,
    next: Mutex<()>,
}

impl Session {
    pub fn new(state: State) -> Session {
        Session {
            state: Mutex::new(state),
            next: Mutex::default(),
        }
    }
}

/// The only way to the session state: a guard which publishes what its holder changed.
pub struct StateGuard<'a> {
    g: MutexGuard<'a, State>,
    touched: bool,
}

/// Lock the session state (a poisoned lock is taken over: the state stays usable).
pub fn guard(m: &Session) -> StateGuard<'_> {
    // who is next waits for the state, and the others for this: so does the one that has the
    // state now, when it wants it again
    let next = m.next.lock().unwrap_or_else(|p| p.into_inner());
    let g = m.state.lock().unwrap_or_else(|p| p.into_inner());
    drop(next);
    StateGuard { g, touched: false }
}

impl StateGuard<'_> {
    /// The state, for who does not change what the session is.
    pub(crate) fn quietly(&mut self) -> &mut State {
        &mut self.g
    }
}

impl Deref for StateGuard<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        &self.g
    }
}

impl DerefMut for StateGuard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.touched = true;
        &mut self.g
    }
}

impl Drop for StateGuard<'_> {
    fn drop(&mut self) {
        if !self.touched {
            return;
        }
        self.g.keeper.tell();
        if std::thread::panicking() {
            // what the section did is unknown: the next guard publishes everything
            self.g.published.stale = true;
            return;
        }
        self.g.publish_changes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Inventory;
    use std::sync::Arc;

    fn shared() -> Session {
        Session::new(State::new(Arc::new(Inventory::default())))
    }

    /// Who does one thing after the other with the state lets the others have it in between.
    #[test]
    fn the_state_is_given_in_turns() {
        let m = Arc::new(shared());
        let busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (its, count) = (m.clone(), busy.clone());
        let one_after_the_other = std::thread::spawn(move || {
            for _ in 0..20 {
                let _g = guard(&its);
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        let done = || busy.load(std::sync::atomic::Ordering::SeqCst);
        for _ in 0..4 {
            while done() == 0 {
                std::thread::yield_now();
            }
            let asked = done();
            drop(guard(&m));
            let waited = done() - asked;
            assert!(waited <= 2, "{waited} things were done first");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        one_after_the_other.join().unwrap();
    }

    fn drain(rx: &async_channel::Receiver<Event>) -> Vec<Event> {
        let mut v = vec![];
        while let Ok(e) = rx.try_recv() {
            v.push(e);
        }
        v
    }

    #[test]
    fn a_read_only_guard_publishes_nothing() {
        let m = shared();
        let rx = guard(&m).events.subscribe();
        {
            let g = guard(&m);
            let _ = g.active();
        }
        assert!(drain(&rx).is_empty());
    }

    #[test]
    fn the_first_publication_after_a_subscription_is_full_then_diffs_follow() {
        let m = shared();
        let rx = guard(&m).events.subscribe();
        {
            let mut g = guard(&m);
            g.notes.push("warning", "t", "b", vec![]);
        }
        let first = drain(&rx);
        assert!(first
            .iter()
            .any(|e| matches!(e, Event::ProjectChanged { active: false, .. })));
        assert!(first.iter().any(|e| matches!(e, Event::Notification(_))));
        {
            let mut g = guard(&m);
            g.changed();
        }
        let second = drain(&rx);
        // nothing visible changed but the model may have: one ModelChanged, no repeats
        assert_eq!(second.len(), 1);
        assert!(matches!(second[0], Event::ModelChanged { .. }));
    }

    #[test]
    fn a_subscriber_which_never_reads_does_not_block_publishers() {
        let m = shared();
        let _rx = guard(&m).events.subscribe();
        for _ in 0..10_000 {
            let mut g = guard(&m);
            g.changed();
        }
    }

    #[test]
    fn a_dropped_subscriber_is_pruned() {
        let m = shared();
        let rx = guard(&m).events.subscribe();
        drop(rx);
        assert!(!guard(&m).events.has_subscribers());
    }

    #[test]
    fn a_panicking_section_publishes_nothing_and_the_next_one_resyncs() {
        let m = Arc::new(shared());
        let rx = guard(&m).events.subscribe();
        {
            let mut g = guard(&m);
            g.changed();
        }
        drain(&rx);
        let m2 = m.clone();
        let r = std::thread::spawn(move || {
            let mut g = guard(&m2);
            g.notes.push("error", "x", "y", vec![]);
            panic!("boom");
        })
        .join();
        assert!(r.is_err());
        assert!(drain(&rx).is_empty());
        {
            let mut g = guard(&m);
            g.changed();
        }
        let after = drain(&rx);
        assert!(after
            .iter()
            .any(|e| matches!(e, Event::ProjectChanged { .. })));
        assert!(after.iter().any(|e| matches!(e, Event::Notification(_))));
    }
}
