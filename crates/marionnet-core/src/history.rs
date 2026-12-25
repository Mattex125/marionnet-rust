// The history of the disk states of machines and routers (copy-on-write files).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from the oracle's `treeview_history.ml` and `cow_files.ml`. Every start of a
//! machine or a router writes into a NEW copy-on-write file: a state, child of the most recent
//! one, whose content is copied (`cp --sparse=always`) from the nearest ancestor that has a
//! file on disk (or from the variant the component boots, or from nothing). The root of each
//! component is a fictive state: the pristine filesystem.

use crate::model::Network;
use crate::treeview::{Item, Row, HIGHLIGHT, NAME, TYPE};
use std::path::PathBuf;

/// `UnixExtra.date ~dot:" " ()`: `YYYY-MM-DD HH:MM:SS`, local time.
pub fn date_now() -> String {
    let (y, mo, d, h, mi, s) = crate::sim::localtime_now();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

const FILE: &str = "File name";
const STAMP: &str = "Timestamp";

/// Pre-order (depth first, left to right), as `Forest.to_list`.
pub(crate) fn preorder(rows: &[Row]) -> Vec<&Row> {
    let mut out = vec![];
    fn go<'a>(rows: &'a [Row], out: &mut Vec<&'a Row>) {
        for r in rows {
            out.push(r);
            go(&r.children, out);
        }
    }
    go(rows, &mut out);
    out
}

fn parent_of<'a>(rows: &'a [Row], id: &str) -> Option<&'a Row> {
    for r in rows {
        if r.children.iter().any(|c| c.id == id) {
            return Some(r);
        }
        if let Some(p) = parent_of(&r.children, id) {
            return Some(p);
        }
    }
    None
}

impl Network {
    /// `get_the_most_recent_state_with_name`: the state made last. The identifiers of the rows
    /// tell it: they are given in order, and kept in the file. The oracle compares the dates, and
    /// after a clock that went back (another time zone, the end of summer time) takes an older
    /// state for the last one, whose disk it then leaves out of the file it saves.
    pub fn history_most_recent(&self, name: &str) -> Option<Row> {
        let age = |r: &&Row| (r.id.parse::<u64>().ok(), r.str(STAMP));
        let rows = preorder(&self.history.rows).into_iter();
        let last = rows.filter(|r| r.name() == Some(name)).max_by_key(age);
        last.cloned()
    }

    /// `number_of_states_with_name`: the rows of a component, its blank root included.
    pub fn history_states_named(&self, name: &str) -> usize {
        preorder(&self.history.rows)
            .into_iter()
            .filter(|r| r.name() == Some(name))
            .count()
    }

    /// `add_state_for_device`: a new state under the most recent one, or under the one that was
    /// chosen; returns its COW file name (relative to `states/`).
    pub fn history_add_state(&mut self, name: &str) -> Option<String> {
        let chosen = self.start_from.as_ref();
        let chosen = chosen.and_then(|id| self.history.find(id).cloned());
        let parent = chosen
            .filter(|r| r.name() == Some(name))
            .or_else(|| self.history_most_recent(name))?;
        let cow = self.fresh_cow_name();
        let ids: Vec<String> = preorder(&self.history.rows)
            .into_iter()
            .filter(|r| r.name() == Some(name))
            .map(|r| r.id.clone())
            .collect();
        for id in ids {
            self.history.set_field(&id, HIGHLIGHT, Item::Check(false));
        }
        let fields = vec![
            (NAME, Item::Str(name.to_string())),
            ("Comment", Item::Str("[no comment]".into())),
            (TYPE, Item::Icon(parent.icon(TYPE))),
            ("Activation scenario", Item::Str("[no scenario]".into())),
            (STAMP, Item::Str(date_now())),
            (
                "Prefixed filesystem",
                Item::Str(parent.str("Prefixed filesystem")),
            ),
            (FILE, Item::Str(cow.clone())),
        ];
        let rng = &mut self.rng;
        let id = self.history.add_row(Some(&parent.id), fields, rng);
        self.history.set_field(&id, HIGHLIGHT, Item::Check(true));
        Some(cow)
    }

    /// The state whose file could not be made: it never was.
    pub fn history_forget(&mut self, cow: &str) {
        let Some(row) = self.history_row_of_cow(cow) else {
            return;
        };
        self.history.remove_row(&row.id);
        let last = row.name().and_then(|n| self.history_most_recent(n));
        if let Some(last) = last {
            self.history
                .set_field(&last.id, HIGHLIGHT, Item::Check(true));
        }
    }

    /// Every file name of the history (empty ones included).
    pub fn history_file_names(&self) -> Vec<String> {
        preorder(&self.history.rows)
            .into_iter()
            .map(|r| r.str(FILE).to_string())
            .collect()
    }

    pub fn history_row_of_cow(&self, cow: &str) -> Option<Row> {
        preorder(&self.history.rows)
            .into_iter()
            .find(|r| r.str(FILE) == cow)
            .cloned()
    }

    /// The source of the copy that a new state needs: the nearest ancestor with a file, else
    /// the variant the component boots (`None`: nothing to copy).
    pub fn history_cow_source(&self, cow: &str, variant: Option<PathBuf>) -> Option<PathBuf> {
        let dir = self.states_dir();
        let mut current = self.history_row_of_cow(cow)?;
        loop {
            match parent_of(&self.history.rows, &current.id) {
                None => return variant,
                Some(p) => {
                    let f = dir.join(p.str(FILE));
                    if !p.str(FILE).is_empty() && f.exists() {
                        return Some(f);
                    }
                    current = p.clone();
                }
            }
        }
    }

    /// `get_all_row_ids_except_root_and_the_most_recent_ones`.
    fn history_old_state_ids(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .history
            .rows
            .iter()
            .filter_map(|r| r.name().map(String::from))
            .collect();
        names.dedup();
        let mut out = vec![];
        for name in names {
            let roots: Vec<String> = self
                .history
                .rows
                .iter()
                .filter(|r| r.name() == Some(name.as_str()))
                .map(|r| r.id.clone())
                .collect();
            let recent = self.history_most_recent(&name).map(|r| r.id);
            for r in preorder(&self.history.rows) {
                if r.name() == Some(name.as_str())
                    && !roots.contains(&r.id)
                    && Some(&r.id) != recent.as_ref()
                {
                    out.push(r.id.clone());
                }
            }
        }
        out
    }

    /// `get_files_may_not_be_saved`: the files of the old states, left out of the archive.
    pub fn history_files_not_saved(&self) -> Vec<String> {
        if crate::config::keep_all_snapshots_when_saving() {
            return vec![];
        }
        let dir = self.states_dir();
        let old = self.history_old_state_ids();
        preorder(&self.history.rows)
            .into_iter()
            .filter(|r| old.contains(&r.id))
            .map(|r| r.str(FILE))
            .filter(|f| !f.is_empty() && dir.join(f).exists())
            .collect()
    }

    /// The history as saved: the old states left out, their children moved up.
    pub fn history_for_saving(&self) -> crate::treeview::Treeview {
        let mut tv = self.history.clone();
        if crate::config::keep_all_snapshots_when_saving() {
            return tv;
        }
        let old = self.history_old_state_ids();
        fn prune(rows: Vec<Row>, old: &[String]) -> Vec<Row> {
            let mut out = vec![];
            for mut r in rows {
                let children = prune(std::mem::take(&mut r.children), old);
                if old.contains(&r.id) {
                    out.extend(children);
                } else {
                    r.children = children;
                    out.push(r);
                }
            }
            out
        }
        tv.rows = prune(std::mem::take(&mut tv.rows), &old);
        tv
    }
}
