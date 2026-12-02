// Reading `.mar` archives (format v3) for comparison purposes.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// This is NOT the persistence layer of the port (that belongs to marionnet-core): it is the
// observer the tests use to look inside an archive written by any backend.

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub kind: char, // 'f' file, 'd' dir, 'l' symlink
    pub size: u64,
    pub mode: u32,
    pub data: Option<Vec<u8>>, // for small text files only (<= 4 MiB, not under states/*.cow)
}

#[derive(Debug, Clone)]
pub struct Mar {
    pub entries: BTreeMap<String, Entry>,
    /// The single root directory of the archive.
    pub root: String,
}

pub fn read(path: &Path) -> Result<Mar, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let gz = flate2::read::GzDecoder::new(f);
    let mut ar = tar::Archive::new(gz);
    let mut entries = BTreeMap::new();
    let mut roots = std::collections::BTreeSet::new();
    for e in ar.entries().map_err(|e| e.to_string())? {
        let mut e = e.map_err(|e| e.to_string())?;
        let p = e
            .path()
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .trim_end_matches('/')
            .to_string();
        if p.is_empty() || p == "." {
            continue;
        }
        roots.insert(p.split('/').next().unwrap().to_string());
        let h = e.header();
        let kind = match h.entry_type() {
            tar::EntryType::Directory => 'd',
            tar::EntryType::Symlink => 'l',
            _ => 'f',
        };
        let size = h.size().unwrap_or(0);
        let mode = h.mode().unwrap_or(0);
        let mut data = None;
        if kind == 'f' && size <= 4 << 20 && !looks_binary_name(&p) {
            let mut b = Vec::new();
            e.read_to_end(&mut b).map_err(|e| e.to_string())?;
            data = Some(b);
        }
        entries.insert(
            p.clone(),
            Entry {
                path: p,
                kind,
                size,
                mode,
                data,
            },
        );
    }
    if roots.len() != 1 {
        return Err(format!("expected one root directory, found {roots:?}"));
    }
    Ok(Mar {
        entries,
        root: roots.into_iter().next().unwrap(),
    })
}

fn looks_binary_name(p: &str) -> bool {
    let base = p.rsplit('/').next().unwrap_or(p);
    base.ends_with(".cow") || base.starts_with("sparse-swap")
}

impl Mar {
    /// Path relative to the root (`netmodel/network.json`).
    pub fn file(&self, rel: &str) -> Option<&[u8]> {
        self.entries
            .get(&format!("{}/{}", self.root, rel))
            .and_then(|e| e.data.as_deref())
    }
    pub fn text(&self, rel: &str) -> Option<String> {
        self.file(rel)
            .map(|b| String::from_utf8_lossy(b).to_string())
    }
    pub fn json(&self, rel: &str) -> Result<Value, String> {
        let t = self
            .file(rel)
            .ok_or_else(|| format!("no {rel} in the archive"))?;
        serde_json::from_slice(t).map_err(|e| format!("{rel}: {e}"))
    }
    /// Relative paths of every entry (root stripped), sorted.
    pub fn listing(&self) -> Vec<String> {
        self.entries
            .keys()
            .filter_map(|k| {
                k.strip_prefix(&format!("{}/", self.root))
                    .map(str::to_string)
            })
            .collect()
    }
    pub fn version(&self) -> Option<String> {
        self.text("version")
    }
}

/// The xforest view of `network.json` / `dotoptions.json`: tag, ordered attributes, children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Tree>,
}

pub fn decode_string(v: &Value) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Object(m) if m.len() == 1 && m.contains_key("b64") => {
            use base64::Engine;
            let b = base64::engine::general_purpose::STANDARD
                .decode(m["b64"].as_str().unwrap_or(""))
                .map_err(|e| e.to_string())?;
            Ok(String::from_utf8_lossy(&b).to_string())
        }
        other => Err(format!("expected a string, found {other}")),
    }
}

pub fn xforest(doc: &Value) -> Result<Vec<Tree>, String> {
    if doc.get("format").and_then(Value::as_str) != Some("marionnet/xforest") {
        return Err("not a marionnet/xforest document".into());
    }
    fn tree(v: &Value) -> Result<Tree, String> {
        let tag = decode_string(v.get("tag").ok_or("no tag")?)?;
        let mut attrs = vec![];
        for a in v.get("attrs").and_then(Value::as_array).ok_or("no attrs")? {
            let pair = a.as_array().ok_or("attr not a pair")?;
            attrs.push((decode_string(&pair[0])?, decode_string(&pair[1])?));
        }
        let mut children = vec![];
        for c in v
            .get("children")
            .and_then(Value::as_array)
            .ok_or("no children")?
        {
            children.push(tree(c)?);
        }
        Ok(Tree {
            tag,
            attrs,
            children,
        })
    }
    doc.get("roots")
        .and_then(Value::as_array)
        .ok_or("no roots")?
        .iter()
        .map(tree)
        .collect()
}

impl Tree {
    pub fn attr(&self, k: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
    }
    /// The component of a network forest with the given name.
    pub fn find(&self, name: &str) -> Option<&Tree> {
        self.children.iter().find(|c| c.attr("name") == Some(name))
    }
}
