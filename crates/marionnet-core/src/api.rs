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

/// Move a component (the project then has unsaved changes).
pub fn set_position(st: &mut State, name: &str, x: f64, y: f64) {
    if st.net.node_index(name).is_none() {
        return;
    }
    layout_mut(st).set_position(name, x, y);
    st.changed();
}

pub fn set_view(st: &mut State, view: View) {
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
}
