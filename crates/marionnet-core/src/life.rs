// The life cycle of simulated devices: create, start, stop, suspend, resume, destroy.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from the oracle's user level (`user_level.ml`: `create_right_now`,
//! `startup_right_now`, … and the cables' `alive_endpoint_no`) and the devices of its
//! simulation level (`hub_or_switch`, `cloud`, `world_gateway`, `ethernet_cable`).
//!
//! A node's device is created with its hublets (one `vde_switch -x -n 3` per port) and keeps
//! them while the node is merely stopped; starting spawns the main process, one internal
//! wirefilter per port and the accessories (the terminal of a switch, the `slirpvde` of a
//! gateway). A cable runs one wirefilter between the two hublets of its ports as soon as it is
//! plugged and both endpoint nodes have a device (`alive_endpoint_no` = 3), and only if it is
//! correct (straight or crossover as the polarities require).
//!
//! The functions of a [`State`] run with the session locked, in the task runner, the death
//! monitor or the control thread, like the oracle's `*_right_now` methods. What takes its time
//! (a guest that starts or shuts down, what a bridge asks of this computer) is done by the
//! tasks without holding it: nobody waits for an answer meanwhile.

use crate::model::{DevState, Kind};
use crate::project::State;
use crate::sim::{self, Defects, Process, Spawner};
use crate::treeview::{defect, Row, Treeview};
use crate::uml::NotStarted;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

/// The session state, shared by the control threads, the task runner and the death monitor.
pub type Shared = std::sync::Arc<crate::events::Session>;

/// A task of the runner. It gets the shared state, so that a long operation (a guest that
/// takes its time to shut down) can run without holding the lock.
pub type Task = Box<dyn FnOnce(&Shared) + Send>;

/// Lock the session (the guard publishes, when released, what its holder changed).
pub fn lock(sh: &Shared) -> crate::events::StateGuard<'_> {
    crate::events::guard(sh)
}

/// A task that runs with the session locked.
pub fn task(f: impl FnOnce(&mut State) + Send + 'static) -> Task {
    Box::new(move |sh: &Shared| {
        let mut st = lock(sh);
        f(&mut st)
    })
}

/// The way to the task runner, which runs one task at a time, in order (the oracle's
/// `Task_runner`).
#[derive(Clone)]
pub struct Runner {
    tx: Sender<Task>,
    /// The tasks given and not finished.
    pending: Arc<AtomicUsize>,
}

/// The other end: the runner's thread.
pub struct Tasks {
    rx: Receiver<Task>,
    pending: Arc<AtomicUsize>,
}

impl Runner {
    pub fn new() -> (Runner, Tasks) {
        let (tx, rx) = std::sync::mpsc::channel();
        let pending = Arc::<AtomicUsize>::default();
        let tasks = Tasks {
            rx,
            pending: pending.clone(),
        };
        (Runner { tx, pending }, tasks)
    }

    fn give(&self, t: Task) {
        self.pending.fetch_add(1, Ordering::SeqCst);
        if self.tx.send(t).is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
    }

    pub fn is_idle(&self) -> bool {
        self.pending.load(Ordering::SeqCst) == 0
    }
}

impl Tasks {
    /// A task that fails does not take the next ones with it, nor leave anyone waiting for it.
    pub fn run(self, sh: &Shared) {
        while let Ok(t) = self.rx.recv() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t(sh)));
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// A task about the component `id`, whatever its name is when its turn comes: components start
/// one at a time, and those that wait can be renamed.
pub fn task_of(id: u64, f: impl FnOnce(&mut State, &str) + Send + 'static) -> Task {
    task(move |st| {
        if let Some(name) = st.net.name_of(id) {
            f(st, &name)
        }
    })
}

/// The task of `start` (and of `start-all`, `history-start`, the start half of `restart`) of
/// the component `id`.
pub fn start_task(id: u64) -> Task {
    Box::new(move |sh: &Shared| start_unlocked(sh, id))
}

/// `startup_right_now`, without holding the session lock while a guest is spawned (its COW
/// copy, its 1 GiB sparse swap, its kernel and its mconsole take most of a second): the
/// oracle's control channel never waits for a component's own mutex either (quirk Q-34).
/// Other components keep the locked path: their spawns are short.
pub fn start_unlocked(sh: &Shared, id: u64) {
    while start_once(sh, id) {}
}

/// `true`: the component was changed (its name, its memory) while its guest was being spawned,
/// that guest is given up, and what starts is the component as it is now.
fn start_once(sh: &Shared, id: u64) -> bool {
    let begun = {
        let mut st = lock(sh);
        let Some(name) = st.net.name_of(id) else {
            return false;
        };
        let Some(i) = st.net.node_index(&name) else {
            return false;
        };
        if !st.net.nodes[i].state.can_startup() || !supported(st.net.nodes[i].kind) {
            return false;
        }
        if let Some(wanted) = crate::bridge::wanted(&st, &name) {
            create_node(&mut st, &name);
            drop(st);
            return bridge_up(sh, id, wanted, DevState::Off);
        }
        if !st.net.nodes[i].kind.is_vm() {
            startup_node(&mut st, &name);
            return false;
        }
        if let Some(s) = st.sim.as_mut() {
            s.ended.remove(&id);
        }
        if st.net.nodes[i].state == DevState::NoDevice {
            create_node(&mut st, &name);
        }
        crate::vm::begin_spawn(&mut st, &name)
    };
    let Some((mut uml, sp)) = begun else {
        return false;
    };
    let spawned = uml.spawn(&sp);
    if spawned.is_err() {
        uml.terminate(); // while the others do not wait for it
    }
    let kernel = file_name_of(&uml.kernel.display().to_string());
    let mut st = lock(sh);
    // (no name: it was deleted meanwhile)
    let name = st.net.name_of(id).unwrap_or_default();
    let is_it = |n: &crate::model::Node| n.id == id && n.state == DevState::NoDevice;
    // (a change takes the device away, and so does the end of what its network cards are: that
    // was said, and would happen again)
    let ended = st.sim.as_ref().is_some_and(|s| s.ended.contains(&id));
    let changed = !ended && st.net.nodes.iter().any(is_it);
    if let Err(NotStarted::Disk(state, why)) = &spawned {
        without_its_disk(&mut st, &name, state, why);
        return changed;
    }
    if let Some(mut given_up) = crate::vm::finish_spawn(&mut st, &name, uml) {
        // nothing was done with the disk it had been given
        let its_disk = given_up.cow_file.clone();
        if let Some(file) = its_disk.file_name() {
            st.net.history_forget(&file.to_string_lossy());
        }
        drop(st); // the others do not wait for its end
        given_up.terminate();
        let _ = std::fs::remove_file(its_disk);
        return changed;
    }
    if let Some(i) = st.net.node_index(&name) {
        st.net.nodes[i].state = DevState::On;
        st.net.nodes[i].ever_started = true;
    }
    // a guest that ended at once did so while its device was not there yet, and the death
    // monitor found nobody to tell
    match spawned {
        Ok(p) if !p.is_alive() => on_death(&mut st, p.pid),
        Ok(_) => crate::vm::tell_of_little_room(&mut st),
        Err(NotStarted::Disk(..)) => {}
        Err(NotStarted::Kernel(e)) => {
            let what = format!("could not be started ({e})");
            say_that_it_ended(&mut st, &name, &kernel, &what, None);
            destroy_node(&mut st, &name)
        }
    }
    false
}

/// This computer is asked for what a bridge runs on; then it starts, or goes on, unless it is
/// not as it was any more. `true`: it was changed, and what starts is the bridge as it is now.
fn bridge_up(sh: &Shared, id: u64, wanted: crate::bridge::Wanted, was: DevState) -> bool {
    let mut said = vec![];
    let got = wanted.ask(&mut said);
    let mut st = lock(sh);
    let name = st.net.name_of(id).unwrap_or_default();
    let state = st.net.node_index(&name).map(|i| st.net.nodes[i].state);
    if state != Some(was) {
        drop(st);
        got.give_back();
        return state == Some(DevState::NoDevice);
    }
    for (kind, title, body) in said {
        st.notes.push(kind, &title, &body, vec![]);
    }
    crate::bridge::give(&mut st, &name, got);
    match was {
        DevState::Sleeping => resume_node(&mut st, &name),
        _ => startup_node(&mut st, &name),
    }
    false
}

/// A bridge stops, or is suspended: this computer has back what it gave, and takes seconds.
/// Until then it is seen as it was.
fn bridge_down(sh: &Shared, name: &str, to: DevState) {
    let (id, was, running) = {
        let mut st = lock(sh);
        let Some(i) = st.net.node_index(name) else {
            return;
        };
        let (id, was) = (st.net.nodes[i].id, st.net.nodes[i].state);
        if !matches!(was, DevState::On | DevState::Sleeping) {
            return;
        }
        (id, was, crate::bridge::take(&mut st, name))
    };
    if let Some(running) = running {
        running.end();
    }
    let mut st = lock(sh);
    let mut nodes = st.net.nodes.iter_mut();
    if let Some(n) = nodes.find(|n| n.id == id && n.state == was) {
        n.state = to;
    }
}

/// The disk of a guest that was starting could not be copied to its new state: it does not
/// start, and that state never was, so that the next start takes the same disk.
fn without_its_disk(st: &mut State, name: &str, state: &Path, why: &str) {
    if let Some(file) = state.file_name() {
        st.net.history_forget(&file.to_string_lossy());
    }
    let is_off = |n: &crate::model::Node| n.name == name && n.state == DevState::Off;
    if !st.net.nodes.iter().any(is_off) {
        return;
    }
    destroy_node(st, name);
    let body = format!(
        "Its disk could not be copied for this start ({}). Nothing is lost: once there is room in \
         {}, it starts from the state where it was left.",
        crate::host::markup_escape(why),
        st.net.temporary_folder(),
    );
    let title = format!("\"{name}\" was not started");
    st.notes.push("error", &title, &body, vec![]);
}

/// The task of `stop` / `poweroff`. A guest told to shut down is seen `on` for a while.
pub fn stop_task(name: &str, graceful: bool) -> Task {
    let name = name.to_string();
    Box::new(move |sh: &Shared| stop_unlocked(sh, &name, graceful, crate::vm::STOP_MIN))
}

/// The task of `shutdown-all` / `poweroff-all`: all of them at once, as the oracle
/// (`schedule_parallel`). A guest told to shut down is seen `on` for `at_least` that long.
pub fn stop_all_task(names: Vec<String>, graceful: bool, at_least: Duration) -> Task {
    Box::new(move |sh: &Shared| {
        std::thread::scope(|s| {
            for name in &names {
                s.spawn(move || stop_unlocked(sh, name, graceful, at_least));
            }
        });
    })
}

/// `poweroff` is asked of a component: if it is shutting down, that ends at once (the task of
/// the power off comes after that of the stop, and finds nothing to do).
pub fn hurry(st: &State, name: &str) {
    if let Some(d) = st.sim.as_ref().and_then(|s| s.nodes.get(name)) {
        d.hurried.store(true, Ordering::SeqCst);
    }
}

fn stop_unlocked(sh: &Shared, name: &str, graceful: bool, at_least: Duration) {
    let kind = {
        let st = lock(sh);
        let i = st.net.node_index(name);
        i.map(|i| st.net.nodes[i].kind)
    };
    match kind {
        Some(k) if k.is_vm() => crate::vm::shutdown_unlocked(sh, name, graceful, at_least),
        Some(k) if crate::bridge::is_bridge(k) => bridge_down(sh, name, DevState::Off),
        _ => shutdown_node(&mut lock(sh), name),
    }
}

/// The task of `suspend`.
pub fn suspend_task(id: u64) -> Task {
    Box::new(move |sh: &Shared| {
        let mut st = lock(sh);
        let running = |n: &&crate::model::Node| n.id == id && n.state == DevState::On;
        let Some(n) = st.net.nodes.iter().find(running) else {
            return;
        };
        let name = n.name.clone();
        if crate::bridge::is_bridge(n.kind) {
            drop(st);
            return bridge_down(sh, &name, DevState::Sleeping);
        }
        suspend_node(&mut st, &name)
    })
}

/// The task of `resume`.
pub fn resume_task(id: u64) -> Task {
    Box::new(move |sh: &Shared| {
        let mut st = lock(sh);
        let asleep = |n: &&crate::model::Node| n.id == id && n.state == DevState::Sleeping;
        let Some(n) = st.net.nodes.iter().find(asleep) else {
            return;
        };
        let name = n.name.clone();
        if let Some(wanted) = crate::bridge::wanted(&st, &name) {
            drop(st);
            bridge_up(sh, id, wanted, DevState::Sleeping);
            return;
        }
        resume_node(&mut st, &name)
    })
}

#[derive(Default)]
pub struct NodeDevice {
    /// The guest of a machine or a router.
    pub uml: Option<crate::uml::Uml>,
    /// The terminals that a router's start opens on its daemons: their titles, and the ports.
    pub quagga_terminals: Vec<(String, u16)>,
    /// What a NAT or LAN bridge has from this computer.
    pub bridge: crate::bridge::BridgeState,
    pub hublets: Vec<Process>,
    pub hublet_sockets: Vec<PathBuf>,
    pub main: Option<Process>,
    pub main_socket: Option<PathBuf>,
    pub mgmt_socket: Option<PathBuf>,
    pub internals: Vec<Process>,
    pub accessories: Vec<Process>,
    /// It has been powered off, perhaps while it was shutting down: nobody waits for it.
    pub hurried: Arc<AtomicBool>,
}

/// The processes of the simulation, by component name.
pub struct SimState {
    pub spawner: Arc<Spawner>,
    pub blinker: sim::Blinker,
    pub nodes: HashMap<String, NodeDevice>,
    pub cables: HashMap<String, Process>,
    /// The components (their ids) stopped since their last start because a process of theirs
    /// ended.
    pub ended: HashSet<u64>,
    pub runner: Runner,
}

/// The kinds whose simulation is ported: all of them.
pub fn supported(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Switch
            | Kind::Hub
            | Kind::Cloud
            | Kind::WorldGateway
            | Kind::Machine
            | Kind::Router
            | Kind::NatBridge
            | Kind::WorldBridge
    )
}

fn hublet_no(kind: Kind, port_no: i64) -> usize {
    match kind {
        Kind::Cloud => 2,
        Kind::WorldGateway => port_no as usize + 1,
        Kind::Machine | Kind::Router => 2 * port_no as usize,
        _ => port_no as usize,
    }
}

fn device_type(kind: Kind) -> &'static str {
    match kind {
        Kind::Machine => "computer",
        Kind::WorldGateway => "world_gateway",
        k => k.name(),
    }
}

pub(crate) fn has_ledgrid(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Router | Kind::Switch | Kind::Hub | Kind::WorldGateway
    )
}

fn defects_of_row(r: Option<&Row>) -> Defects {
    match r {
        None => Defects::default(),
        Some(r) => Defects {
            loss: defect(&r.str("Loss %")),
            duplication: defect(&r.str("Duplication %")),
            flip: defect(&r.str("Flipped bits %")),
            min_delay: defect(&r.str("Minimum delay (ms)")),
            max_delay: defect(&r.str("Maximum delay (ms)")),
        },
    }
}

/// The (inward, outward) defects of the port of index `i` of a node.
pub(crate) fn port_defects(tv: &Treeview, node: &str, i: usize) -> (Defects, Defects) {
    let port = tv.root(node).and_then(|r| r.children.get(i));
    let dir = |d: &str| port.and_then(|p| p.children.iter().find(|c| c.icon("Type") == d));
    (
        defects_of_row(dir("inward")),
        defects_of_row(dir("outward")),
    )
}

/// The (leftward, rightward) defects of a cable.
fn cable_defects(tv: &Treeview, cable: &str) -> (Defects, Defects) {
    let root = tv.root(cable);
    let dir = |d: &str| root.and_then(|r| r.children.iter().find(|c| c.icon("Type") == d));
    (
        defects_of_row(dir("leftward")),
        defects_of_row(dir("rightward")),
    )
}

fn sim_of(st: &mut State) -> Option<&mut SimState> {
    st.sim.as_mut()
}

fn wd(st: &State) -> PathBuf {
    st.net.working_dir.clone()
}

fn spawner(st: &State) -> Option<Arc<Spawner>> {
    st.sim.as_ref().map(|s| s.spawner.clone())
}

/// Terminate processes concurrently (`Task_runner.do_in_parallel`).
pub fn terminate_all(ps: Vec<Process>) {
    let hs: Vec<_> = ps
        .into_iter()
        .map(|p| std::thread::spawn(move || p.terminate()))
        .collect();
    for h in hs {
        let _ = h.join();
    }
}

// ---- nodes ------------------------------------------------------------------------------

/// `create_right_now`: the device and its hublets; then the cables of the node count one
/// more living endpoint.
pub fn create_node(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    if st.net.nodes[i].state != DevState::NoDevice {
        return;
    }
    let (kind, port_no) = (st.net.nodes[i].kind, st.net.nodes[i].port_no);
    let Some(sp) = spawner(st) else { return };
    let dir = wd(st);
    let mut dev = NodeDevice::default();
    for k in 0..hublet_no(kind, port_no) {
        let socket =
            sim::reserve_socket_name(&dir, &format!("hublet-{k}-socket-"), &mut st.net.rng);
        let args = sim::vde_switch_args(true, 2, None, &socket, None);
        let program = format!("{}vde_switch", sim::vde_prefix());
        if let Ok(p) = sim::spawn_with_sockets(&sp, &program, &args, std::slice::from_ref(&socket))
        {
            dev.hublets.push(p);
        }
        dev.hublet_sockets.push(socket);
    }
    if kind.is_vm() {
        crate::vm::prepare(st, name, &mut dev);
    }
    if let Some(s) = sim_of(st) {
        s.nodes.insert(name.to_string(), dev);
    }
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    st.net.nodes[i].state = DevState::Off;
    for c in st.net.cables_of(name) {
        increment_cable(st, &c);
    }
}

/// `startup_right_now` of a component that is no guest.
fn startup_node(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    if !supported(st.net.nodes[i].kind) {
        return;
    }
    if st.net.nodes[i].state == DevState::NoDevice {
        create_node(st, name);
    }
    let is_off = |n: &crate::model::Node| n.name == name && n.state == DevState::Off;
    if !st.net.nodes.iter().any(is_off) {
        return;
    }
    spawn_node_processes(st, name);
    if let Some(i) = st.net.node_index(name) {
        st.net.nodes[i].state = DevState::On;
        st.net.nodes[i].ever_started = true;
    }
}

fn spawn_node_processes(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    let n = st.net.nodes[i].clone();
    if crate::bridge::is_bridge(n.kind) {
        crate::bridge::spawn(st, name);
        return;
    }
    let Some(sp) = spawner(st) else { return };
    let dir = wd(st);
    let Some(hublet_sockets) = st
        .sim
        .as_ref()
        .and_then(|s| s.nodes.get(name))
        .map(|d| d.hublet_sockets.clone())
    else {
        return;
    };
    let wirefilter = format!("{}wirefilter", sim::vde_prefix());
    if n.kind == Kind::Cloud {
        let (inward, outward) = port_defects(&st.net.defects, name, 0);
        let args = sim::wirefilter_args(
            None,
            &outward,
            &inward,
            &hublet_sockets[0],
            &hublet_sockets[1],
        );
        if let Ok(p) = sp.spawn(&wirefilter, &args) {
            if let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) {
                d.internals = vec![p];
            }
        }
        return;
    }
    // hub, switch, world gateway: the main vde_switch
    let hub = n.kind == Kind::Hub;
    let switch_like = matches!(n.kind, Kind::Switch | Kind::WorldGateway);
    let prefix = format!("{}-{name}-socket-", if hub { "hub" } else { "switch" });
    let socket = sim::reserve_socket_name(&dir, &prefix, &mut st.net.rng);
    let mgmt = switch_like.then(|| sim::reserve_management_name(&dir, &prefix, &mut st.net.rng));
    let fstp = (n.kind == Kind::Switch).then_some(n.activate_fstp);
    let hn = hublet_sockets.len();
    let args = sim::vde_switch_args(hub, hn, fstp, &socket, mgmt.as_deref());
    let mut sockets = vec![socket.clone()];
    sockets.extend(mgmt.clone());
    let program = format!("{}vde_switch", sim::vde_prefix());
    let main = sim::spawn_with_sockets(&sp, &program, &args, &sockets).ok();
    // internal cables: main socket ↔ hublet i
    let last_visible = if n.kind == Kind::WorldGateway {
        n.port_no as usize - 1
    } else {
        hn.saturating_sub(1)
    };
    let internal_args: Vec<Vec<String>> = (0..hn)
        .map(|k| {
            let (inward, outward) = if k <= last_visible {
                port_defects(&st.net.defects, name, k)
            } else {
                (Defects::default(), Defects::default())
            };
            sim::wirefilter_args(None, &outward, &inward, &socket, &hublet_sockets[k])
        })
        .collect();
    let mut internals = vec![];
    let rc_content = match (&n.rc, n.kind) {
        (Some(rc), Kind::Switch) if rc.active => Some(rc.content.clone()),
        _ => None,
    };
    let terminal = n.kind == Kind::Switch && n.show_vde_terminal;
    let journal = sim::rc_journal_path(&dir, name);
    if switch_like && (terminal || rc_content.is_some()) {
        // allocate the ports one by one, so that hublet i is port i+1 of the switch
        let m = mgmt.clone().unwrap_or_default();
        let active_before = sim::Mgmt::connect(&m, None)
            .and_then(|mut c| c.count_active_ports())
            .unwrap_or(0);
        for a in &internal_args {
            let Ok(filter) = sp.spawn(&wirefilter, a) else {
                continue;
            };
            // (one that ended has no port, nor takes any)
            let before = internals.iter().filter(|p: &&Process| p.is_alive());
            let numports = active_before + before.count() + 1;
            if let Ok(mut c) = sim::Mgmt::connect(&m, None) {
                let t0 = std::time::Instant::now();
                while filter.is_alive()
                    && c.count_active_ports()
                        .map(|k| k < numports)
                        .unwrap_or(false)
                    && t0.elapsed().as_secs() < 30
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            internals.push(filter);
        }
        match rc_content {
            None => sim::write_rc_journal_without_rc(&journal, name),
            Some(commands) => {
                let name = name.to_string();
                std::thread::spawn(move || {
                    sim::send_commands_and_journal(&m, &commands, &name, &journal)
                });
            }
        }
    } else {
        if switch_like {
            sim::write_rc_journal_without_rc(&journal, name);
        }
        for a in &internal_args {
            if let Ok(p) = sp.spawn(&wirefilter, a) {
                internals.push(p);
            }
        }
    }
    // accessories
    let mut accessories = vec![];
    if terminal {
        crate::vm::tell_of_no_xterm(st);
        if let Some(m) = &mgmt {
            let args = vec![
                "-T".to_string(),
                format!("{name} terminal"),
                "-e".into(),
                sim::unixterm_command(m),
            ];
            accessories.extend(sp.spawn_terminal(args));
        }
    }
    if n.kind == Kind::WorldGateway {
        let mut args = vec![
            "--mod".to_string(),
            "777".into(),
            "--unix".into(),
            hublet_sockets[n.port_no as usize].display().to_string(),
            "--network".into(),
            n.network_address.clone(),
        ];
        if n.dhcp_enabled {
            args.push("--dhcp".into());
        }
        if let Ok(p) = sp.spawn(&sim::slirpvde_program(), &args) {
            accessories.push(p);
        }
    }
    if let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) {
        d.main = main;
        d.main_socket = Some(socket);
        d.mgmt_socket = mgmt;
        d.internals = internals;
        d.accessories = accessories;
    }
}

/// `terminate_processes` of a node's device (the hublets stay).
fn terminate_node_processes(st: &mut State, name: &str) {
    if st
        .net
        .node_index(name)
        .map(|i| st.net.nodes[i].kind.is_vm())
        .unwrap_or(false)
    {
        crate::vm::poweroff_in_place(st, name);
        return;
    }
    if st
        .net
        .node_index(name)
        .map(|i| crate::bridge::is_bridge(st.net.nodes[i].kind))
        .unwrap_or(false)
    {
        if let Some(running) = crate::bridge::take(st, name) {
            running.end();
        }
        return;
    }
    let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) else {
        return;
    };
    let acc = std::mem::take(&mut d.accessories);
    terminate_all(acc);
    let mut ps: Vec<Process> = d.main.take().into_iter().collect();
    ps.extend(std::mem::take(&mut d.internals));
    terminate_all(ps);
    d.main_socket = None;
    d.mgmt_socket = None;
}

/// `gracefully_shutdown_right_now` (and `poweroff_right_now`: the same for VDE devices).
pub fn shutdown_node(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    match st.net.nodes[i].state {
        DevState::Sleeping => {
            resume_node(st, name);
            shutdown_node(st, name);
        }
        DevState::On => {
            terminate_node_processes(st, name);
            if let Some(i) = st.net.node_index(name) {
                st.net.nodes[i].state = DevState::Off;
            }
        }
        _ => {}
    }
}

fn suspend_node(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    if st.net.nodes[i].state != DevState::On {
        return;
    }
    let kind = st.net.nodes[i].kind;
    if kind.is_vm() {
        crate::vm::suspend(st, name);
        st.net.nodes[i].state = DevState::Sleeping;
        return;
    }
    if let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) {
        if kind == Kind::Cloud {
            terminate_all(std::mem::take(&mut d.internals));
        } else {
            for p in &d.accessories {
                p.stop();
            }
            if let Some(p) = &d.main {
                p.stop();
            }
        }
    }
    st.net.nodes[i].state = DevState::Sleeping;
}

pub fn resume_node(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    if st.net.nodes[i].state != DevState::Sleeping {
        return;
    }
    let kind = st.net.nodes[i].kind;
    st.net.nodes[i].state = DevState::On;
    if kind.is_vm() {
        crate::vm::resume(st, name);
        return;
    }
    if kind == Kind::Cloud || crate::bridge::is_bridge(kind) {
        spawn_node_processes(st, name);
        return;
    }
    if let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) {
        if let Some(p) = &d.main {
            p.cont();
        }
        for p in d.accessories.iter().rev() {
            p.cont();
        }
    }
}

/// `destroy_right_now`: power off, release the cables, kill the hublets.
pub fn destroy_node(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    match st.net.nodes[i].state {
        DevState::On | DevState::Sleeping => {
            if st.net.nodes[i].state == DevState::Sleeping {
                resume_node(st, name);
            }
            if st.net.nodes[i].kind.is_vm() {
                // `poweroff_right_now`
                crate::vm::poweroff_in_place(st, name);
                if let Some(i) = st.net.node_index(name) {
                    st.net.nodes[i].state = DevState::Off;
                }
            } else {
                shutdown_node(st, name);
            }
            destroy_node(st, name);
        }
        DevState::NoDevice => {}
        DevState::Off => {
            for c in st.net.cables_of(name) {
                decrement_cable(st, &c);
            }
            terminate_node_processes(st, name);
            if let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.remove(name)) {
                for h in &d.hublets {
                    h.cont();
                }
                terminate_all(d.hublets);
            }
            if let Some(i) = st.net.node_index(name) {
                st.net.nodes[i].state = DevState::NoDevice;
            }
        }
    }
}

// ---- cables -------------------------------------------------------------------------------

pub fn increment_cable(st: &mut State, name: &str) {
    let Some(c) = st.net.cable_index(name) else {
        return;
    };
    st.net.cables[c].alive = (st.net.cables[c].alive + 1).min(3);
    if st.net.cables[c].alive == 3 {
        startup_cable(st, name);
    }
}

pub fn decrement_cable(st: &mut State, name: &str) {
    let Some(c) = st.net.cable_index(name) else {
        return;
    };
    st.net.cables[c].alive = st.net.cables[c].alive.saturating_sub(1);
    if st.net.cables[c].alive < 3 {
        destroy_cable(st, name);
    }
}

fn hublet_socket(st: &State, node: &str, port: &str) -> Option<(PathBuf, String, Led)> {
    let i = st.net.node_index(node)?;
    let n = &st.net.nodes[i];
    let index = st.net.user_port_names(n).iter().position(|p| p == port)?;
    let socket = st
        .sim
        .as_ref()?
        .nodes
        .get(node)?
        .hublet_sockets
        .get(index)?
        .clone();
    let key = if has_ledgrid(n.kind) {
        (n.id as i64, index as i64)
    } else {
        (-1, -1)
    };
    let blink = format!("(id: {}; port: {})", key.0, key.1);
    Some((socket, blink, key))
}

/// A port, as the leds know it: its component's id, and its index.
type Led = (i64, i64);

/// The command line of a cable's wirefilter, as the tables are now, and its two ports.
/// `None`: its ends do not run.
fn wirefilter_of(st: &State, name: &str) -> Option<(Vec<String>, [Led; 2])> {
    let cable = &st.net.cables[st.net.cable_index(name)?];
    let (ls, lb, lk) = hublet_socket(st, &cable.left.0, &cable.left.1)?;
    let (rs, rb, rk) = hublet_socket(st, &cable.right.0, &cable.right.1)?;
    let blinker = st.sim.as_ref()?.blinker.path.clone();
    let (leftward, rightward) = cable_defects(&st.net.defects, name);
    let id = format!("({lb}{rb})");
    let args = sim::wirefilter_args(Some((&blinker, &id)), &rightward, &leftward, &ls, &rs);
    Some((args, [lk, rk]))
}

/// `startup_right_now` of a cable: only a correct cable runs.
pub fn startup_cable(st: &mut State, name: &str) {
    let Some(c) = st.net.cable_index(name) else {
        return;
    };
    let cable = &st.net.cables[c];
    if !st.net.cable_is_correct(cable) || cable.state == DevState::On {
        return;
    }
    let (Some((args, ports)), Some(sp)) = (wirefilter_of(st, name), spawner(st)) else {
        return;
    };
    if let Ok(p) = sp.spawn(&format!("{}wirefilter", sim::vde_prefix()), &args) {
        if let Some(s) = sim_of(st) {
            s.blinker.register(name, &ports);
            s.cables.insert(name.to_string(), p);
        }
    }
    if let Some(c) = st.net.cable_index(name) {
        st.net.cables[c].state = DevState::On;
    }
}

/// Reconnect a cable that runs with other defects than those its table has now, or that
/// [`cable_died`] left as it was.
pub fn renew_cable(st: &mut State, name: &str) {
    let to_run = |c: usize| st.net.cables[c].alive == 3;
    if !st.net.cable_index(name).is_some_and(to_run) {
        return;
    }
    let running = st.sim.as_ref().and_then(|s| s.cables.get(name));
    let running = running.map(|p| p.args.clone());
    if wirefilter_of(st, name).is_some_and(|(args, _)| Some(args) != running) {
        disconnect_cable(st, name);
        connect_cable(st, name);
    }
}

/// `destroy_right_now` of a cable.
pub fn destroy_cable(st: &mut State, name: &str) {
    if let Some(s) = st.sim.as_ref() {
        s.blinker.unregister(name);
    }
    if let Some(p) = st.sim.as_mut().and_then(|s| s.cables.remove(name)) {
        p.terminate();
    }
    if let Some(c) = st.net.cable_index(name) {
        st.net.cables[c].state = DevState::NoDevice;
    }
}

/// `disconnect_right_now` / `connect_right_now` (a cable's suspend and resume).
pub fn disconnect_cable(st: &mut State, name: &str) {
    let Some(c) = st.net.cable_index(name) else {
        return;
    };
    if st.net.cables[c].connected {
        st.net.cables[c].connected = false;
        decrement_cable(st, name);
    }
}

pub fn connect_cable(st: &mut State, name: &str) {
    let Some(c) = st.net.cable_index(name) else {
        return;
    };
    if !st.net.cables[c].connected {
        st.net.cables[c].connected = true;
        increment_cable(st, name);
    }
}

// ---- the whole network ------------------------------------------------------------------------

/// Kill everything (closing the project, quitting).
pub fn destroy_everything(st: &mut State) {
    let names: Vec<String> = st.net.nodes.iter().map(|n| n.name.clone()).collect();
    for n in names {
        destroy_node(st, &n);
    }
    let cables: Vec<String> = st.net.cables.iter().map(|c| c.name.clone()).collect();
    for c in cables {
        destroy_cable(st, &c);
    }
}

/// Enqueue a task on the runner.
pub fn enqueue(st: &State, t: Task) {
    if let Some(s) = &st.sim {
        s.runner.give(t);
    }
}

/// `gracefully_restart`: stop now, start again 7 s later.
pub fn gracefully_restart(st: &State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    let id = st.net.nodes[i].id;
    enqueue(st, stop_task(name, true));
    // the "Restarting" task: 7 s, then a start (the runner waits, the session does not)
    enqueue(
        st,
        Box::new(move |sh: &Shared| {
            std::thread::sleep(Duration::from_secs(7));
            start_unlocked(sh, id);
        }),
    );
}

// ---- unexpected deaths ----------------------------------------------------------------------

/// The death monitor's callback: `pid` died while still monitored.
pub fn on_death(st: &mut State, pid: u32) {
    let Some(sim) = st.sim.as_ref() else { return };
    let mut cables = sim.cables.iter();
    if let Some((cable, p)) = cables.find(|(_, p)| p.pid == pid && !p.is_alive()) {
        let (cable, dead) = (cable.clone(), p.clone());
        return cable_died(st, &cable, dead);
    }
    let Some((name, dead)) = owner_of(st, pid) else {
        return;
    };
    if takes_its_time(st, &name) {
        // (a task: nobody waits for it meanwhile, and no other touches the component)
        return enqueue(st, Box::new(move |sh: &Shared| left_without(sh, pid)));
    }
    say_that_it_died(st, &name, &dead);
    // (what this computer lent to a guest is given back by a task: `sudo` may take its time)
    let device = st.sim.as_mut().and_then(|s| s.nodes.get_mut(&name));
    if let Some(mut guest) = device.and_then(|d| d.uml.take()) {
        enqueue(st, Box::new(move |_: &Shared| guest.terminate()));
    }
    destroy_node(st, &name);
}

/// The component that `pid`, which ended, was a process of. (Another may have its number by now.)
fn owner_of(st: &State, pid: u32) -> Option<(String, Process)> {
    st.sim.as_ref()?.nodes.iter().find_map(|(name, d)| {
        d.hublets
            .iter()
            .chain(d.uml.iter().filter_map(|u| u.process.as_ref()))
            .chain(d.main.iter())
            .chain(d.internals.iter())
            .chain(d.accessories.iter())
            .find(|p| p.pid == pid && !p.is_alive())
            .map(|p| (name.clone(), p.clone()))
    })
}

/// Its guest still runs, or this computer has something to have back: seconds, to stop it.
fn takes_its_time(st: &State, name: &str) -> bool {
    let of_name = |i: usize| (st.net.nodes[i].kind, st.net.nodes[i].state);
    let Some((kind, DevState::On | DevState::Sleeping)) = st.net.node_index(name).map(of_name)
    else {
        return false;
    };
    let device = st.sim.as_ref().and_then(|s| s.nodes.get(name));
    let kernel = device.and_then(|d| d.uml.as_ref()?.process.as_ref());
    crate::bridge::is_bridge(kind) || kernel.is_some_and(|p| p.is_alive())
}

/// `pid` died, and what it was a process of takes its time to stop.
fn left_without(sh: &Shared, pid: u32) {
    let name = {
        let mut st = lock(sh);
        // (none: it was stopped before this task came)
        let Some((name, dead)) = owner_of(&st, pid) else {
            return;
        };
        say_that_it_died(&mut st, &name, &dead);
        name
    };
    stop_unlocked(sh, &name, false, Duration::ZERO);
    destroy_node(&mut lock(sh), &name);
}

/// The process of a cable is dead: another takes its place, unless it is the third that ends
/// as soon as it begins.
fn cable_died(st: &mut State, cable: &str, dead: Process) {
    let in_a_row = match dead.born.elapsed() < Duration::from_secs(1) {
        true => dead.replaces + 1,
        false => 1,
    };
    if let Some(s) = st.sim.as_mut() {
        s.cables.remove(cable);
    }
    if let Some(c) = st.net.cable_index(cable) {
        st.net.cables[c].state = DevState::NoDevice;
    }
    let what_was_done = if in_a_row < 3 {
        disconnect_cable(st, cable);
        connect_cable(st, cable);
        if let Some(p) = st.sim.as_mut().and_then(|s| s.cables.get_mut(cable)) {
            p.replaces = in_a_row;
        }
        format!("It was necessary to restart \"{cable}\" to maintain a consistent state.")
    } else {
        format!(
            "So did the two before it, as soon as they were started: \"{cable}\" carries nothing \
             now. Disconnect it and reconnect it to try again."
        )
    };
    let body = format!(
        "The process {} with pid {} allowing the simulation of Ethernet cable {cable} died \
         unexpectedly. {what_was_done}",
        file_name_of(&dead.program),
        dead.pid,
    );
    st.notes
        .push("warning", "A process died unexpectedly", &body, vec![]);
}

fn file_name_of(program: &str) -> String {
    program.rsplit('/').next().unwrap_or(program).to_string()
}

/// What of this computer can be the reason why the kernel of `name` ended.
fn why_a_kernel_ends(st: &State, name: &str, kernel: &Path) -> Option<String> {
    let node = &st.net.nodes[st.net.node_index(name)?];
    let image = st
        .net
        .installations(node.kind)
        .filesystem_realpath(&node.epithet);
    let cut = std::iter::once(kernel.to_path_buf())
        .chain(image)
        .find_map(|f| crate::inventory::cut_short(&f).map(|left| (f, left)));
    match cut {
        Some((file, left)) => Some(format!(
            "of {} there is only {left}, its download stopped halfway; {} doctor says how to \
             download it again",
            file.display(),
            crate::doctor::command_name()
        )),
        None => crate::doctor::kernel_trouble(kernel).or_else(|| crate::uml::memory_folder().err()),
    }
}

fn say_that_it_died(st: &mut State, name: &str, dead: &Process) {
    let program = file_name_of(&dead.program);
    // (one that is not there ends as soon as it begins)
    let missing = crate::doctor::which(&dead.program).is_none();
    let reason = missing.then(|| {
        let doctor = crate::doctor::command_name();
        format!("{program} is not installed on this computer; {doctor} doctor says what to do")
    });
    let process = format!("{program} with pid {}", dead.pid);
    say_that_it_ended(st, name, &process, "died unexpectedly", reason);
}

/// A process that `name` needs is not there any more: why, and that the component is stopped.
fn say_that_it_ended(
    st: &mut State,
    name: &str,
    process: &str,
    what: &str,
    reason: Option<String>,
) {
    let node = st.net.node_index(name).map(|i| &st.net.nodes[i]);
    let (kind, id) = node.map_or((Kind::Switch, None), |n| (n.kind, Some(n.id)));
    if let Some(s) = st.sim.as_mut() {
        s.ended.extend(id);
    }
    // a container machine says why; a UML kernel does not, and this computer may be the reason
    let reason = crate::container::error_of(&st.net.working_dir, name)
        .or_else(|| {
            let uml = st.sim.as_ref()?.nodes.get(name)?.uml.as_ref()?;
            let kernel = file_name_of(&uml.kernel.display().to_string());
            let it_ended = !uml.container && process.starts_with(&kernel);
            it_ended.then(|| why_a_kernel_ends(st, name, &uml.kernel))?
        })
        .or(reason)
        .map(|r| format!(" The reason: {r}."))
        .unwrap_or_default();
    let body = format!(
        "The process {process} allowing the simulation of {} {name} {what}. It was necessary to stop \"{name}\" to maintain a consistent state.{reason}",
        device_type(kind)
    );
    st.notes
        .push("warning", "A process died unexpectedly", &body, vec![]);
}

/// The management socket of a running switch.
pub fn management_socket(st: &State, name: &str) -> Option<PathBuf> {
    let i = st.net.node_index(name)?;
    if st.net.nodes[i].state != DevState::On {
        return None;
    }
    st.sim.as_ref()?.nodes.get(name)?.mgmt_socket.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn whoever_waits_for_the_tasks_waits_for_all_of_them_and_never_forever() {
        let inventory = Arc::new(crate::inventory::Inventory::default());
        let sh: Shared = Arc::new(crate::events::Session::new(State::new(inventory)));
        let (runner, tasks) = Runner::new();
        assert!(runner.is_idle());
        let done = Arc::<Mutex<Vec<&str>>>::default();
        let note = |what: &'static str| {
            let done = done.clone();
            Box::new(move |_: &Shared| {
                std::thread::sleep(Duration::from_millis(50));
                done.lock().unwrap().push(what);
            })
        };
        runner.give(note("the first"));
        // a defect, with the session locked
        runner.give(task(|_| {
            panic!("a task that fails (it is part of this test)")
        }));
        runner.give(note("the last"));
        assert!(!runner.is_idle());

        let of_the_session = sh.clone();
        let thread = std::thread::spawn(move || tasks.run(&of_the_session));
        let t0 = std::time::Instant::now();
        while !runner.is_idle() {
            assert!(t0.elapsed() < Duration::from_secs(20), "waiting forever");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(*done.lock().unwrap(), ["the first", "the last"]);
        assert!(!lock(&sh).active(), "the session can still be used");

        // the program is ending, and nobody does the tasks any more
        let (ended, tasks) = Runner::new();
        drop(tasks);
        ended.give(note("given to nobody"));
        assert!(ended.is_idle());
        drop(runner);
        thread.join().unwrap();
        assert_eq!(done.lock().unwrap().len(), 2);
    }
}
