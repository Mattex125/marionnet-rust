// VM templates: a component's settings, kept outside any project, applied to new ones.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A template is a JSON file (`marionnet-rs/template` v1) in
//! `$MARIONNET_TEMPLATES_DIR`, else `$XDG_DATA_HOME/marionnet/templates`, else
//! `~/.local/share/marionnet/templates`: the kind, the values of the registry's fields (the
//! name aside), the scripts (content and whether they run) and the interface settings (MAC
//! addresses aside). Applying one makes a normal component with the same verbs a person or a
//! script would send: a project stays a plain `.mar`, the oracle reads it as any other.

use marionnet_core::control::Server;
use marionnet_core::registry::{self, FieldType};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const FORMAT: &str = "marionnet-rs/template";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Template {
    pub name: String,
    pub kind: String,
    pub fields: BTreeMap<String, String>,
    /// Field → (runs, content).
    pub scripts: BTreeMap<String, (bool, String)>,
    /// Port → slug (`mtu`, `ipv4-address`…) → value.
    pub interfaces: BTreeMap<String, BTreeMap<String, String>>,
}

impl Template {
    pub fn to_json(&self) -> String {
        let scripts: Map<String, Value> = self
            .scripts
            .iter()
            .map(|(k, (on, c))| (k.clone(), json!({"enabled": on, "content": c})))
            .collect();
        let v = json!({
            "format": FORMAT,
            "version": 1,
            "name": self.name,
            "kind": self.kind,
            "fields": self.fields,
            "scripts": scripts,
            "interfaces": self.interfaces,
        });
        serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
    }

    pub fn parse(text: &str) -> Option<Template> {
        let v: Value = serde_json::from_str(text).ok()?;
        if v["format"] != FORMAT || v["version"].as_i64()? > 1 {
            return None;
        }
        let strs = |v: &Value| -> BTreeMap<String, String> {
            v.as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, x)| Some((k.clone(), x.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default()
        };
        let kind = v["kind"].as_str()?.to_string();
        registry::by_key(&kind)?;
        Some(Template {
            name: v["name"].as_str()?.to_string(),
            kind,
            fields: strs(&v["fields"]),
            scripts: v["scripts"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, x)| {
                            (
                                k.clone(),
                                (
                                    x["enabled"] == true,
                                    x["content"].as_str().unwrap_or("").to_string(),
                                ),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
            interfaces: v["interfaces"]
                .as_object()
                .map(|m| m.iter().map(|(p, x)| (p.clone(), strs(x))).collect())
                .unwrap_or_default(),
        })
    }
}

pub fn dir() -> PathBuf {
    if let Ok(d) = std::env::var("MARIONNET_TEMPLATES_DIR") {
        return PathBuf::from(d);
    }
    let data = std::env::var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".local/share")
        });
    data.join("marionnet/templates")
}

/// The file name a template's name suggests (letters, digits, `-`, `_`; anything else `_`).
fn stem_of(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The templates, with their files.
fn entries() -> Vec<(PathBuf, Template)> {
    let mut v: Vec<(PathBuf, Template)> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| {
            let t = Template::parse(&std::fs::read_to_string(&p).ok()?)?;
            Some((p, t))
        })
        .collect();
    v.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    v
}

/// The templates, by name.
pub fn list() -> Vec<Template> {
    entries().into_iter().map(|(_, t)| t).collect()
}

/// Save a template: in the file of the template of the same name, or a new one (two names
/// that suggest the same file name do not overwrite each other).
pub fn save(t: &Template) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir()).map_err(|e| format!("{}: {e}", dir().display()))?;
    let existing = entries()
        .into_iter()
        .find(|(_, x)| x.name == t.name)
        .map(|(p, _)| p);
    let p = existing.unwrap_or_else(|| {
        let stem = stem_of(&t.name);
        (1..)
            .map(|k| {
                dir().join(if k == 1 {
                    format!("{stem}.json")
                } else {
                    format!("{stem}-{k}.json")
                })
            })
            .find(|p| !p.exists())
            .unwrap_or_else(|| dir().join(format!("{stem}.json")))
    });
    std::fs::write(&p, t.to_json()).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(p)
}

pub fn delete(name: &str) -> Result<(), String> {
    let p = entries()
        .into_iter()
        .find(|(_, t)| t.name == name)
        .map(|(p, _)| p)
        .ok_or_else(|| format!("no template named {name}"))?;
    std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))
}

/// What a component is, as a template named `name` (a job of the ordered queue).
pub fn capture(s: &Server, node: &str, name: &str) -> Result<Template, String> {
    let get = s.dispatch(&format!("get {node}")).0.to_value();
    if get["ok"] != true {
        return Err(get["detail"]
            .as_str()
            .unwrap_or("no such component")
            .to_string());
    }
    let kind = get["kind"].as_str().unwrap_or_default().to_string();
    let d = registry::by_key(&kind).ok_or_else(|| format!("{node} is a {kind}: no template"))?;
    let mut t = Template {
        name: name.to_string(),
        kind,
        ..Template::default()
    };
    for f in &d.fields {
        if f.key == "name" {
            continue;
        }
        if f.ty == FieldType::Script {
            let r = s
                .dispatch(&format!("rc-get {node} --field={}", f.key))
                .0
                .to_value();
            if r["ok"] == true {
                t.scripts.insert(
                    f.key.clone(),
                    (
                        r["enabled"] == true,
                        r["content"].as_str().unwrap_or("").to_string(),
                    ),
                );
            }
        } else if let Some(v) = get["fields"][&f.key].as_str() {
            t.fields.insert(f.key.clone(), v.to_string());
        }
    }
    let ifc = s.dispatch(&format!("ifconfig {node}")).0.to_value();
    let slugs = ifc["slugs"].as_array().cloned().unwrap_or_default();
    let columns = ifc["columns"].as_array().cloned().unwrap_or_default();
    for p in ifc["rows"][0]["children"].as_array().into_iter().flatten() {
        let port = p["fields"]["Name"].as_str().unwrap_or_default().to_string();
        let mut m = BTreeMap::new();
        // slugs follow the editable columns, in order (`MAC address` first)
        for (slug, col) in slugs.iter().zip(columns.iter().skip(3)) {
            let (Some(slug), Some(col)) = (slug.as_str(), col.as_str()) else {
                continue;
            };
            if slug == "mac-address" {
                continue;
            }
            let v = p["fields"][col].as_str().unwrap_or_default();
            if !v.is_empty() {
                m.insert(slug.to_string(), v.to_string());
            }
        }
        if !m.is_empty() {
            t.interfaces.insert(port, m);
        }
    }
    Ok(t)
}

/// Make `node` (a new component of the template's kind) what the template says: the
/// fields in the registry's order (the number of ports and the distribution before what
/// depends on them), the scripts, the interfaces. The first refusal stops it.
pub fn apply(s: &Server, t: &Template, node: &str) -> Value {
    let Some(d) = registry::by_key(&t.kind) else {
        return json!({"ok": false, "detail": format!("no kind {}", t.kind)});
    };
    // field by field, in the registry's order, each against what the component has then
    // (a distribution changes its kernel and variant): only what differs is set
    for f in &d.fields {
        let Some(v) = t.fields.get(&f.key) else {
            continue;
        };
        let now = s.dispatch(&format!("get {node} {}", f.key)).0.to_value();
        if now["fields"][&f.key].as_str() == Some(v.as_str()) {
            continue;
        }
        let r = s.set_field(node, &f.key, v).to_value();
        if r["ok"] != true {
            return r;
        }
    }
    for (port, m) in &t.interfaces {
        for (slug, v) in m {
            let r = s
                .dispatch(&format!("ifconfig-set {node} {port} {slug} {v}"))
                .0
                .to_value();
            if r["ok"] != true {
                return r;
            }
        }
    }
    for (key, (on, content)) in &t.scripts {
        let r = rc_set_job(s, node, key, content, *on);
        if r["ok"] != true {
            return r;
        }
    }
    json!({"ok": true})
}

/// `rc-set <node> --field=<key> --from=<file>`: the content goes through a file of its own
/// (created exclusively, mode 0600, removed when done), in a directory without spaces (the
/// request line splits on them).
pub fn rc_set_job(s: &Server, node: &str, key: &str, content: &str, enabled: bool) -> Value {
    use std::io::Write;
    let dir = marionnet_core::model::temporary_directory();
    let dir = if dir.to_string_lossy().contains(char::is_whitespace) {
        std::env::temp_dir()
    } else {
        dir
    };
    let mut file = match tempfile::Builder::new()
        .prefix(".marionnet-script-")
        .tempfile_in(&dir)
    {
        Ok(f) => f,
        Err(e) => {
            return json!({"ok": false, "detail": format!("cannot write a temporary file in {}: {e}", dir.display())})
        }
    };
    if let Err(e) = file
        .write_all(content.as_bytes())
        .and_then(|_| file.flush())
    {
        return json!({"ok": false, "detail": format!("cannot write a temporary file: {e}")});
    }
    let line = format!(
        "rc-set {node} --field={key} --from={} {}",
        file.path().display(),
        if enabled { "--enable" } else { "--disable" }
    );
    s.dispatch(&line).0.to_value()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_round_trips_and_lives_in_its_directory() {
        let d = std::env::temp_dir().join(format!("mrn-templates-{}", std::process::id()));
        std::env::set_var("MARIONNET_TEMPLATES_DIR", &d);
        let mut t = Template {
            name: "web server".into(),
            kind: "machine".into(),
            ..Template::default()
        };
        t.fields.insert("memory".into(), "128".into());
        t.scripts
            .insert("rc_config".into(), (true, "service apache2 start\n".into()));
        t.interfaces
            .entry("eth0".into())
            .or_default()
            .insert("mtu".into(), "1400".into());
        assert_eq!(Template::parse(&t.to_json()), Some(t.clone()));
        save(&t).unwrap();
        assert_eq!(list(), vec![t.clone()]);
        assert!(d.join("web_server.json").exists());
        // another name, the same file name: two files
        let mut u = t.clone();
        u.name = "web_server".into();
        save(&u).unwrap();
        assert_eq!(list().len(), 2);
        assert!(d.join("web_server-2.json").exists());
        // saved again: the same file
        save(&t).unwrap();
        assert_eq!(list().len(), 2);
        delete("web server").unwrap();
        assert_eq!(list(), vec![u]);
        delete("web_server").unwrap();
        assert!(list().is_empty());
        assert_eq!(Template::parse("{\"format\":\"x\"}"), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
