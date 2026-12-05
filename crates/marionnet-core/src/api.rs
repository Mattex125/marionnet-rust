// Operations of a front-end that the control channel has no verb for.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The control channel covers what scripts do with the oracle (its 44 verbs). A graphical
//! front-end also does what only the oracle's GUI did: place the components, import and
//! remove documents, copy the project elsewhere, change some options while running. These
//! are the typed operations for it, on the locked state (from a worker thread: never from the
//! GTK main thread). Everything else goes through the verbs, so that validation and messages
//! are the oracle's.

use crate::layout::{Labels, Layout, View};
use crate::project::{SaveError, State};
use std::path::{Path, PathBuf};

// ---- positions ----------------------------------------------------------------------------

pub fn layout(st: &State) -> Option<Layout> {
    st.net.layout.clone()
}

fn layout_mut(st: &mut State) -> &mut Layout {
    st.net.layout.get_or_insert_with(Layout::default)
}

/// Move a component (the project then has unsaved changes). A position that is not a finite
/// pair of numbers is ignored.
pub fn set_position(st: &mut State, name: &str, x: f64, y: f64) {
    if st.net.node_index(name).is_none() || !(x.is_finite() && y.is_finite()) {
        return;
    }
    layout_mut(st).set_position(name, x, y);
    st.changed();
}

/// Move several components at once (a drag of a selection, an auto-arrangement): the
/// project then has unsaved changes. Unknown names are ignored.
pub fn set_positions(st: &mut State, positions: &[(String, f64, f64)]) {
    let known: Vec<&(String, f64, f64)> = positions
        .iter()
        .filter(|(n, x, y)| st.net.node_index(n).is_some() && x.is_finite() && y.is_finite())
        .collect();
    if known.is_empty() {
        return;
    }
    let l = layout_mut(st);
    for (n, x, y) in known {
        l.set_position(n, *x, *y);
    }
    st.changed();
}

/// The view is remembered with the positions, without making the project unsaved (as a
/// scroll does not, in an editor).
pub fn set_view(st: &mut State, view: View) {
    if !view.is_valid() {
        return;
    }
    let l = layout_mut(st);
    if l.view != Some(view) {
        l.view = Some(view);
        l.modified = true;
    }
}

pub fn set_labels(st: &mut State, labels: Labels) {
    let l = layout_mut(st);
    if l.labels != labels {
        l.labels = labels;
        l.modified = true;
        st.changed();
    }
}

/// The options of the oracle's drawing that the GUI's auto-arrangement honours too
/// (`dotoptions.json`): the direction (`TB` or `LR`), the spacing (inches), curved lines.
pub fn set_dot_options(st: &mut State, rankdir: &str, nodesep: f64, curved: bool) {
    let d = &mut st.net.dot;
    let rankdir = if rankdir == "LR" { "LR" } else { "TB" };
    let nodesep = if nodesep.is_finite() {
        nodesep.clamp(0.1, 5.0)
    } else {
        d.nodesep
    };
    if d.rankdir != rankdir || d.nodesep != nodesep || d.curved_lines != curved {
        d.rankdir = rankdir.into();
        d.nodesep = nodesep;
        d.curved_lines = curved;
        st.changed();
    }
}

// ---- documents ------------------------------------------------------------------------------

/// "Import a document": the id of the new row, `None` for a format the documents do not know.
pub fn import_document(st: &mut State, path: &Path) -> Option<String> {
    let id = crate::documents::import_user_document(st, path)?;
    st.changed();
    Some(id)
}

/// "Remove this document": its file and its row.
pub fn remove_document(st: &mut State, id: &str) -> bool {
    let done = crate::documents::remove_document(st, id);
    if done {
        st.changed();
    }
    done
}

/// The file to open to display a document.
pub fn document_path(st: &State, id: &str) -> Option<PathBuf> {
    crate::documents::document_path(st, id)
}

// ---- project ----------------------------------------------------------------------------------

/// "Copy to": the project saved as another file; it keeps its own name.
pub fn copy_to(st: &mut State, filename: &Path) -> Result<(), SaveError> {
    st.copy_project_to(filename)
}

// ---- consoles -------------------------------------------------------------------------------

/// Open again the terminal of a running component (the GUI's double-click): the first
/// console of a machine (its guest is asked through mconsole to attach `con0` to a new
/// xterm, the specification of its start; refused while the console is still open), the
/// zebra terminal of a router, the VDE terminal of a switch (the accessories their start
/// spawns, `life.rs` and `vm.rs`). Nothing runs under the session lock but the lookups.
pub fn open_console(server: &crate::control::Server, name: &str) -> Result<String, String> {
    use crate::model::{DevState, Kind};
    enum Plan {
        Mconsole(String),
        Spawn(std::sync::Arc<crate::sim::Spawner>, Vec<String>),
    }
    let plan = {
        let st = server.lock();
        let i = st
            .net
            .node_index(name)
            .ok_or_else(|| format!("no component named {name}"))?;
        let n = &st.net.nodes[i];
        if n.state != DevState::On {
            return Err(format!("{name} is not running"));
        }
        let sim = st.sim.as_ref().ok_or("no simulation")?;
        let dev = sim
            .nodes
            .get(name)
            .ok_or_else(|| format!("{name} has no device"))?;
        match n.kind {
            Kind::Machine => Plan::Mconsole(
                dev.uml
                    .as_ref()
                    .map(|u| u.umid.clone())
                    .ok_or_else(|| format!("{name} has no guest"))?,
            ),
            Kind::Router => {
                let ip42 = dev
                    .uml
                    .as_ref()
                    .map(|u| u.ip42.clone())
                    .ok_or_else(|| format!("{name} has no guest"))?;
                Plan::Spawn(
                    sim.spawner.clone(),
                    vec![
                        "-T".into(),
                        format!("{name} Quagga terminal (CISCO-IOS-like ZEBRA)"),
                        "-e".into(),
                        format!("marionnet_telnet.sh {ip42} 2601 45"),
                    ],
                )
            }
            Kind::Switch => {
                let m = dev
                    .mgmt_socket
                    .as_ref()
                    .ok_or_else(|| format!("{name} has no management socket"))?;
                Plan::Spawn(
                    sim.spawner.clone(),
                    vec![
                        "-T".into(),
                        format!("{name} terminal"),
                        "-e".into(),
                        crate::sim::unixterm_command(m),
                    ],
                )
            }
            k => return Err(format!("a {} has no terminal", k.name().replace('_', " "))),
        }
    };
    match plan {
        Plan::Mconsole(umid) => crate::uml::mconsole(&umid, "config con0=xterm", 5.0)
            .map(|_| format!("the console of {name} is open"))
            .map_err(|e| {
                format!("the console of {name} could not be opened ({e}): is it still open?")
            }),
        Plan::Spawn(sp, args) => {
            let p = sp
                .spawn("xterm", &crate::config::xterm_args(args))
                .map_err(|e| format!("xterm: {e}"))?;
            p.stop_monitoring();
            let mut st = server.lock();
            match st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) {
                Some(dev) => dev.accessories.push(p),
                None => drop(p),
            }
            Ok(format!("a terminal of {name} is open"))
        }
    }
}

// ---- options (the oracle's Options menu) ------------------------------------------------------

pub fn set_debug(on: bool) {
    crate::config::update_options(|o| o.debug = on);
}

/// "Exam mode: forbid removing components which have run" (checked = forbidden).
pub fn set_exam_forbids_deletion(forbid: bool) {
    crate::config::update_options(|o| o.exam_allow_delete = !forbid);
}

pub fn set_keep_all_snapshots_when_saving(keep: bool) {
    crate::config::set_keep_all_snapshots_when_saving(keep);
}

/// "Change the temporary working directory": where the next project is unpacked.
pub fn set_temporary_directory(dir: Option<PathBuf>) {
    crate::config::set_temporary_directory(dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Inventory;
    use crate::model::Kind;
    use std::sync::Arc;

    #[test]
    fn positions_follow_the_components_and_mark_the_project_changed() {
        let mut st = State::new(Arc::new(Inventory::default()));
        st.net.new_node(Kind::Switch, "s1", None).unwrap();
        st.dirty = false;
        set_position(&mut st, "s1", 10.0, 20.0);
        set_position(&mut st, "ghost", 1.0, 1.0);
        let l = layout(&st).unwrap();
        assert_eq!(l.nodes.get("s1"), Some(&(10.0, 20.0)));
        assert!(!l.nodes.contains_key("ghost"));
        assert!(st.dirty && l.modified);
        st.net.destroy_node("s1");
        assert!(layout(&st).unwrap().nodes.is_empty());
    }

    #[test]
    fn a_batch_of_positions_and_the_view() {
        let mut st = State::new(Arc::new(Inventory::default()));
        st.net.new_node(Kind::Switch, "s1", None).unwrap();
        st.net.new_node(Kind::Hub, "h1", None).unwrap();
        st.dirty = false;
        set_positions(&mut st, &[("ghost".into(), 0.0, 0.0)]);
        assert!(!st.dirty && layout(&st).is_none());
        set_positions(
            &mut st,
            &[
                ("s1".into(), 1.0, 2.0),
                ("h1".into(), 3.0, 4.0),
                ("h1".into(), f64::NAN, 0.0),
            ],
        );
        let l = layout(&st).unwrap();
        assert_eq!(l.nodes.get("h1"), Some(&(3.0, 4.0)));
        assert!(st.dirty);
        st.dirty = false;
        set_view(
            &mut st,
            View {
                zoom: 2.0,
                cx: 1.0,
                cy: 1.0,
            },
        );
        assert!(!st.dirty && layout(&st).unwrap().modified);
    }

    #[test]
    fn the_drawing_options() {
        let mut st = State::new(Arc::new(Inventory::default()));
        st.dirty = false;
        let (sep, curved) = (st.net.dot.nodesep, st.net.dot.curved_lines);
        set_dot_options(&mut st, "TB", sep, curved);
        assert!(!st.dirty);
        set_dot_options(&mut st, "LR", 9.0, true);
        assert_eq!(
            (
                st.net.dot.rankdir.as_str(),
                st.net.dot.nodesep,
                st.net.dot.curved_lines
            ),
            ("LR", 5.0, true)
        );
        assert!(st.dirty);
        set_dot_options(&mut st, "sideways", 1.0, true);
        assert_eq!(st.net.dot.rankdir, "TB");
    }
}
