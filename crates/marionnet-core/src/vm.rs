// Machines and routers: the device of a User-Mode Linux guest.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from `machine_or_router` (`simulation_level.ml`) and the `make_simulated_device`
//! of `machine.ml` and `router.ml`. A guest with n interfaces has 2n hublets: the outer ones
//! (0..n-1) are where cables plug, the inner ones (n..2n-1) are where the kernel plugs, and
//! one wirefilter per interface joins inner to outer with the port's defects. Creating the
//! device opens a new state in the history (a new COW file), creates the ghost tap and
//! writes the hostfs directory; starting it spawns the kernel and the wirefilters; a machine
//! or a router loses its device at every stop (the next start gets a new COW file).

use crate::life::{terminate_all, NodeDevice, Shared};
use crate::model::{DevState, Kind};
use crate::project::State;
use crate::sim::{self, Defects, Process};
use crate::uml::{Guest, Iface, Uml};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The oracle reports a stopping guest as `on` for a while (its stop runs as a task with a
/// progress dialog on the GTK thread), even when the guest dies at once; scripts — and the
/// restart golden of L2-11 — see that state for about 1.5 s (2.5 s here, a margin for loaded hosts). Quirk Q-27.
pub const STOP_MIN: Duration = Duration::from_millis(2500);

const QUAGGA_PORTS: [(&str, &str, u16); 7] = [
    ("zebra", "zebra.conf", 2601),
    ("rip", "ripd.conf", 2602),
    ("ripng", "ripngd.conf", 2603),
    ("ospf", "ospfd.conf", 2604),
    ("bgp", "bgpd.conf", 2605),
    ("ospf6", "ospf6d.conf", 2606),
    ("isis", "isisd.conf", 2608),
];

/// The router's rc file: its unix script, then one stanza per Quagga service.
fn router_rcfile(n: &crate::model::Node) -> Option<String> {
    let mut xs: Vec<String> = vec![];
    if let Some(rc) = n.rc.as_ref().filter(|rc| rc.active) {
        xs.push(rc.content.clone());
    }
    for q in &n.quagga {
        let content = if q.rc.active {
            q.rc.content.clone()
        } else {
            crate::model::quagga_default_content(q.acronym).to_string()
        };
        // `config_file_of_lowercase_acronym`: "zebra" -> "/etc/quagga/zebra.conf"
        let file = format!(
            "/etc/quagga/{}",
            QUAGGA_PORTS
                .iter()
                .find(|(a, _, _)| *a == q.acronym)
                .map(|(_, f, _)| *f)
                .unwrap_or("")
        );
        xs.push(if q.selected {
            format!("cat >{file} <<EOF\n{content}\nEOF")
        } else {
            format!("if [[ -e '{file}' ]]; then mv -f {file} {file}.backup; fi")
        });
    }
    (!xs.is_empty()).then(|| xs.join("\n"))
}

fn ifaces_of(st: &State, name: &str, port_no: i64) -> Vec<Iface> {
    let tv = &st.net.ifconfig;
    let root = tv.root(name);
    (0..port_no as usize)
        .map(|i| {
            let row = root.and_then(|r| {
                r.children
                    .iter()
                    .find(|c| c.name() == Some(&format!("eth{i}")))
                    .or_else(|| {
                        r.children
                            .iter()
                            .find(|c| c.name() == Some(&format!("port{i}")))
                    })
            });
            let f = |h: &str| row.map(|r| r.str(h)).unwrap_or_default();
            Iface {
                mac: f("MAC address"),
                mtu: f("MTU"),
                ipv4: f("IPv4 address"),
                ipv4_gateway: f("IPv4 gateway"),
                ipv6: f("IPv6 address"),
                ipv6_gateway: f("IPv6 gateway"),
            }
        })
        .collect()
}

/// A container has the kernel of this computer. Where that one has IPv6 turned off, the
/// addresses the user gave are not in the machine, and nothing else would say so.
fn tell_of_no_ipv6(st: &mut State, g: &Guest) {
    let title = "No IPv6 in the machines that are containers";
    if !g.container
        || crate::container::has_ipv6()
        || g.ifaces.iter().all(|f| f.ipv6.is_empty())
        || st.notes.list.iter().any(|n| n.title == title)
    {
        return;
    }
    let body = format!(
        "The kernel of this computer has IPv6 turned off, and a machine that is a container has \
         no other kernel: \"{}\", like every other one, starts without its IPv6 addresses.",
        crate::host::markup_escape(&g.umid)
    );
    st.notes.push("warning", title, &body, vec![]);
}

/// An IPv6 address that the tables take and the guest does not, or that isolates it: said when
/// the guest starts, once for the same words.
fn tell_of_ipv6_at_fault(st: &mut State, g: &Guest) {
    let kind = if g.router { "port" } else { "eth" };
    let cards = g.ifaces.iter().enumerate();
    let faults: Vec<String> = cards
        .flat_map(|(i, f)| {
            let of_card = crate::net::ipv6_at_fault(&f.ipv6, &f.ipv6_gateway, &f.mtu);
            of_card.into_iter().map(move |x| format!("{kind}{i}: {x}"))
        })
        .collect();
    let title = format!("\"{}\": IPv6 settings to correct", g.umid);
    let body = format!(
        "{}\n\nAn IPv6 address is written as 2001:db8:1::10/64: eight groups of digits (\"::\", \
         once, stands for those that are zero), then the length of its network. A gateway has no \
         length.",
        faults.join("\n")
    );
    let mut told = st.notes.list.iter();
    if !faults.is_empty() && !told.any(|n| n.title == title && n.body == body) {
        st.notes.push("warning", &title, &body, vec![]);
    }
}

/// The consoles do not open, or not in the terminal that was chosen: said once.
fn tell_of_the_terminal(st: &mut State, g: &Guest) {
    use crate::config::{marionnet_terminal, no_console, terminal_at_fault, x11};
    // (a router has a console where it was asked for)
    if x11().is_none() || g.console != "xterm" && !g.show_unix_terminal {
        return;
    }
    let fault = || match no_console(g.container) {
        Some(why) if marionnet_terminal().is_some() => {
            Some(format!("The consoles of the machines do not open: {why}"))
        }
        _ => terminal_at_fault(),
    };
    tell_once(st, "The terminal of the consoles", fault);
}

/// So of the terminals of switches and routers.
pub fn tell_of_no_xterm(st: &mut State) {
    let whose = "The terminals of the switches and of the routers";
    let fault = || {
        Some(format!(
            "{whose} do not open: {}",
            crate::config::no_xterm()?
        ))
    };
    tell_once(st, "The terminals of switches and routers", fault);
}

fn tell_once(st: &mut State, title: &str, fault: impl FnOnce() -> Option<String>) {
    if st.notes.list.iter().any(|n| n.title == title) {
        return;
    }
    if let Some(fault) = fault() {
        let body = format!("{}.", crate::host::markup_escape(&fault));
        st.notes.push("warning", title, &body, vec![]);
    }
}

/// The part of `create_right_now` proper to a guest: after the hublets are up, a new history
/// state, the `uml_process` constructor, and (routers) the Quagga terminals.
pub fn prepare(st: &mut State, name: &str, dev: &mut NodeDevice) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    let n = st.net.nodes[i].clone();
    let router = n.kind == Kind::Router;
    let inst = st.net.installations(n.kind).clone();
    let Some(cow) = st.net.history_add_state(name) else {
        return;
    };
    let variant = n
        .variant
        .as_ref()
        .and_then(|v| inst.variant_realpath(&n.epithet, v));
    let source = st.net.history_cow_source(&cow, variant);
    let fs = inst.get(&n.epithet).cloned().unwrap_or_default();
    let half = n.port_no as usize;
    let g = Guest {
        umid: name.to_string(),
        id: n.id,
        router,
        kernel_file: inst.kernel_realpath(&n.kernel),
        kernel_console_arguments: inst.kernel_console_arguments(&n.epithet, &n.kernel),
        init_system: fs.init_system.clone(),
        ghostification: fs.ghostification.clone(),
        relay_script: fs.relay_script.clone(),
        rcfile_content: if router {
            router_rcfile(&n)
        } else {
            n.rc.as_ref()
                .filter(|rc| rc.active)
                .map(|rc| rc.content.clone())
        },
        filesystem_file: inst.filesystem_realpath(&n.epithet).unwrap_or_default(),
        cow_file: st.net.states_dir().join(&cow),
        hostfs: st.net.hostfs_of(name),
        working_dir: st.net.working_dir.clone(),
        ifaces: ifaces_of(st, name, n.port_no),
        hublet_sockets: dev.hublet_sockets.iter().skip(half).cloned().collect(),
        memory: if router { 128 } else { n.memory },
        console_no: if router { 1 } else { n.console_no },
        console: if router {
            "none".into()
        } else {
            "xterm".into()
        },
        show_unix_terminal: router && n.show_unix_terminal,
        container: n.kernel == crate::container::KERNEL,
    };
    tell_of_no_ipv6(st, &g);
    tell_of_ipv6_at_fault(st, &g);
    tell_of_the_terminal(st, &g);
    dev.uml = Some(Uml::prepare(g, source, &mut st.net.rng));
    if router {
        for q in n.quagga.iter().filter(|q| q.terminal) {
            let port = QUAGGA_PORTS
                .iter()
                .find(|(a, _, _)| *a == q.acronym)
                .map(|(_, _, p)| *p)
                .unwrap_or(2601);
            let daemon = q.acronym.to_uppercase();
            let title = format!("{name} Quagga terminal (CISCO-IOS-like {daemon})");
            dev.quagga_terminals.push((title, port));
        }
        if !dev.quagga_terminals.is_empty() {
            tell_of_no_xterm(st);
        }
    }
}

/// The first half of an unlocked start: the interface wirefilters are spawned, and the
/// guest is taken out of the device, to be spawned without the session lock.
pub fn begin_spawn(st: &mut State, name: &str) -> Option<(Uml, std::sync::Arc<sim::Spawner>)> {
    let i = st.net.node_index(name)?;
    let half = st.net.nodes[i].port_no as usize;
    let sp = st.sim.as_ref().map(|s| s.spawner.clone())?;
    let defects: Vec<(Defects, Defects)> = (0..half)
        .map(|k| crate::life::port_defects(&st.net.defects, name, k))
        .collect();
    let d = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name))?;
    let wirefilter = format!("{}wirefilter", sim::vde_prefix());
    let sockets = d.hublet_sockets.clone();
    for (k, (inward, outward)) in defects.iter().enumerate() {
        let (inner, outer) = (&*sockets[half + k], &*sockets[k]);
        let args = sim::wirefilter_args(None, outward, inward, inner, outer);
        let filter = sp.spawn_plugged(&wirefilter, &args, &[inner, outer]);
        d.internals.extend(filter);
    }
    let uml = d.uml.take()?;
    Some((uml, sp))
}

/// The second half: the guest goes back into its device and the accessories are spawned. If the
/// device went away meanwhile (the component was deleted or changed), the guest is given back,
/// to be ended: that takes its time.
pub fn finish_spawn(st: &mut State, name: &str, uml: Uml) -> Option<Uml> {
    let sp = st.sim.as_ref().map(|s| s.spawner.clone());
    let still_off = st
        .net
        .node_index(name)
        .map(|i| st.net.nodes[i].state == DevState::Off)
        .unwrap_or(false);
    let d = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name));
    match (d, sp, still_off) {
        (Some(d), Some(sp), true) => {
            // (no terminal on the daemons of a kernel that did not start, or ended at once)
            let runs = uml.process.as_ref().is_some_and(|p| p.is_alive());
            for (title, port) in d.quagga_terminals.drain(..).filter(|_| runs) {
                let mut args = vec!["-T".into(), title, "-e".into()];
                args.extend(uml.telnet_words(port));
                d.accessories.extend(sp.spawn_terminal(args));
            }
            d.uml = Some(uml);
            None
        }
        _ => Some(uml),
    }
}

/// What a guest runs, taken from its device to be ended.
struct Running {
    uml: Option<Uml>,
    internals: Vec<Process>,
    accessories: Vec<Process>,
    hurried: Arc<AtomicBool>,
}

fn take_processes(st: &mut State, name: &str) -> Option<Running> {
    let d = st.sim.as_mut()?.nodes.get_mut(name)?;
    Some(Running {
        uml: d.uml.take(),
        internals: std::mem::take(&mut d.internals),
        accessories: std::mem::take(&mut d.accessories),
        hurried: d.hurried.clone(),
    })
}

/// The processes of a guest, terminated: gracefully (mconsole `cad`, …) or not.
fn terminate(running: Running, graceful: bool) {
    let Running { uml, hurried, .. } = running;
    terminate_all(running.accessories);
    let h = std::thread::spawn(move || {
        if let Some(mut u) = uml {
            if graceful {
                u.gracefully_terminate(&hurried);
            } else {
                u.terminate();
            }
        }
    });
    terminate_all(running.internals);
    let _ = h.join();
}

/// After how long it is worth saying that a guest is still shutting down: a healthy one takes
/// a few seconds.
const SLOW: Duration = Duration::from_secs(20);

/// Why nothing happens, and what to do about it. (The original waits up to 75 s, in silence.)
fn tell_that_it_waits(st: &mut State, name: &str) {
    let what_now = match crate::config::options().poweroff_allowed() {
        true => "Power Off ends it now; else it is ended in a minute, whatever it is doing.",
        false => "It is ended in a minute, whatever it is doing.",
    };
    let body = format!(
        "It was asked {} seconds ago: something in it does not want to stop, or its startup \
         script never ends. {what_now}",
        SLOW.as_secs(),
    );
    let title = format!("\"{name}\" is still shutting down");
    st.notes.push("warning", &title, &body, vec![]);
}

/// How the title of the message ends.
pub const LOST: &str = ": something was lost";

/// A container writes its disk state when it ends: say so if it could not.
fn tell_what_was_lost(st: &mut State, name: &str) {
    if let Some(e) = crate::container::lost_of(&st.net.working_dir, name) {
        let e = crate::host::markup_escape(&e);
        let body = format!("{e}. At its next start it has the disk that it had at this one.");
        st.notes
            .push("warning", &format!("{name}{LOST}"), &body, vec![]);
    }
}

/// What the machines write is in the temporary folder: say it when it is about to be full.
pub fn tell_of_little_room(st: &mut State) {
    const LITTLE: u64 = 100 << 20;
    let title = "Little room is left for the disks of the machines";
    let left = crate::uml::room_left(&st.net.working_dir);
    let Some(left) = left.filter(|left| *left < LITTLE) else {
        return;
    };
    if st.notes.list.iter().any(|n| n.title == title) {
        return;
    }
    let body = format!(
        "{} MB in {}. When there is none, what the machines write is lost. To have more: delete \
         files of yours there, delete the old states of the disks (the Snapshots view), or save \
         the project, choose another temporary folder and open the project again.",
        left >> 20,
        st.net.temporary_folder(),
    );
    st.notes.push("warning", title, &body, vec![]);
}

/// Stop (or power off) a guest WITHOUT holding the session lock while the guest shuts down
/// (it may take up to the 75 s of the deferred kill). When it is told to shut down it is seen
/// `on` for `at_least` that long.
pub fn shutdown_unlocked(sh: &Shared, name: &str, graceful: bool, at_least: Duration) {
    let t0 = Instant::now();
    let taken = {
        let mut st = crate::life::lock(sh);
        let Some(i) = st.net.node_index(name) else {
            return;
        };
        match st.net.nodes[i].state {
            DevState::Sleeping => {
                crate::life::resume_node(&mut st, name);
            }
            DevState::On => {}
            _ => return,
        }
        take_processes(&mut st, name)
    };
    if let Some(running) = taken {
        let hurried = running.hurried.clone();
        std::thread::scope(|s| {
            let (ended, end) = std::sync::mpsc::channel::<()>();
            if graceful {
                s.spawn(move || {
                    let waits = end.recv_timeout(SLOW) == Err(RecvTimeoutError::Timeout);
                    if waits && !hurried.load(Ordering::SeqCst) {
                        tell_that_it_waits(&mut crate::life::lock(sh), name);
                    }
                });
            }
            terminate(running, graceful);
            drop(ended);
        });
    }
    if graceful {
        std::thread::sleep(at_least.saturating_sub(t0.elapsed()));
    }
    let mut st = crate::life::lock(sh);
    tell_what_was_lost(&mut st, name);
    if let Some(i) = st.net.node_index(name) {
        if st.net.nodes[i].state.can_gracefully_shutdown() {
            st.net.nodes[i].state = DevState::Off;
        }
    }
    // `machine.ml`/`router.ml`: in exam mode a graceful stop archives the session first
    if graceful {
        crate::documents::import_exam_documents(&mut st, name);
    }
    crate::life::destroy_node(&mut st, name);
}

pub fn suspend(st: &mut State, name: &str) {
    if let Some(d) = st.sim.as_ref().and_then(|s| s.nodes.get(name)) {
        for p in &d.accessories {
            p.stop();
        }
        if let Some(u) = &d.uml {
            u.suspend(true);
        }
    }
}

pub fn resume(st: &mut State, name: &str) {
    if let Some(d) = st.sim.as_ref().and_then(|s| s.nodes.get(name)) {
        if let Some(u) = &d.uml {
            u.suspend(false);
        }
        for p in d.accessories.iter().rev() {
            p.cont();
        }
    }
}

/// Is `pid` the kernel of this device?
pub fn owns_kernel(d: &NodeDevice, pid: u32) -> bool {
    d.uml
        .as_ref()
        .and_then(|u| u.process.as_ref())
        .map(|p| p.pid == pid)
        .unwrap_or(false)
}

/// Power off the guest of a device whose node is being destroyed (lock held).
pub fn poweroff_in_place(st: &mut State, name: &str) {
    if let Some(running) = take_processes(st, name) {
        terminate(running, false);
    }
}

/// The kinds which run a guest.
pub fn is_guest(kind: Kind) -> bool {
    kind.is_vm()
}
