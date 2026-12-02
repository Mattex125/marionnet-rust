// Reading the spy trace of a session (JSON lines written by mrn-spy and mrn-fake-uml).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Call {
    pub tool: String,
    pub argv: Vec<String>,
    pub raw: Value,
}

impl Call {
    /// For a `setpriv --pdeathsig KILL -- <program> args…` record: the program's basename and
    /// its arguments. Other records are returned as they are.
    pub fn program(&self) -> (String, Vec<String>) {
        if self.tool == "setpriv" {
            if let Some(i) = self.argv.iter().position(|a| a == "--") {
                if let Some(p) = self.argv.get(i + 1) {
                    let base = p.rsplit('/').next().unwrap_or(p).to_string();
                    return (base, self.argv[i + 2..].to_vec());
                }
            }
        }
        (self.tool.clone(), self.argv.clone())
    }
    pub fn str(&self, k: &str) -> Option<&str> {
        self.raw.get(k).and_then(Value::as_str)
    }
}

pub fn read(path: &Path) -> Vec<Call> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|raw| Call {
            tool: raw
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            argv: raw
                .get("argv")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            raw,
        })
        .collect()
}

/// Spawns (through setpriv) of the given program basename, in order, excluding the oracle's
/// own capability probe (`setpriv --pdeathsig KILL -- /bin/true`).
pub fn spawns_of<'a>(calls: &'a [Call], program: &str) -> Vec<Vec<String>> {
    calls
        .iter()
        .filter(|c| c.tool == "setpriv")
        .map(|c| c.program())
        .filter(|(p, _)| p == program)
        .map(|(_, a)| a)
        .collect()
}

pub fn all_spawned_programs(calls: &[Call]) -> Vec<String> {
    calls
        .iter()
        .filter(|c| c.tool == "setpriv")
        .map(|c| c.program().0)
        .filter(|p| p != "true")
        .collect()
}

pub fn of_tool<'a>(calls: &'a [Call], tool: &str) -> Vec<&'a Call> {
    calls.iter().filter(|c| c.tool == tool).collect()
}
