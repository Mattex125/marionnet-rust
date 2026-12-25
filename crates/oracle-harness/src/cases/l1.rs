// Level 1 — the .mar format and the control-channel contract.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// No process is started at this level: what is compared is what a backend WRITES (archives),
// what it ACCEPTS (archives written by someone else, including hand-edited ones) and what it
// ANSWERS on the control channel. Decisions of Phase 1 applied here: v3 only (v0–v2 out of
// scope), semantic JSON equivalence after normalization, full bidirectional interoperability.

use super::common::*;
use crate::ensure;
use crate::mar::xforest;
use crate::session::{chown_tree, Backend, LaunchOpts, Session};
use crate::suite::{fail, Case, Ctx, Fault, Level, Need, R};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const ALL_KINDS: &str = include_str!("../../fixtures/all-kinds.mrn");

/// A session with the all-kinds project built and saved; returns (session, path).
fn all_kinds(ctx: &Ctx, name: &str) -> Result<(Session, PathBuf), Fault> {
    let s = ctx.launch_default()?;
    let p = new_project(&s, name)?;
    play(&s, ALL_KINDS)?;
    save(&s)?;
    Ok((s, p))
}

/// Open `path` in `s` and require success.
fn open_ok(s: &Session, path: &Path) -> Result<crate::ctl::Reply, Fault> {
    let r = s.ctl(&format!("open {} --timeout=60", path.display()))?;
    if !r.ok() {
        return fail(format!("open {} refused: {}", path.display(), r.raw));
    }
    Ok(r)
}

/// Reply with its volatile parts normalized for a golden.
fn nreply(s: &Session, line: &str) -> Result<Value, Fault> {
    let r = s.ctl(line)?;
    Ok(normalizer(s).json(&json!({"request": line, "reply": r.json})))
}

// --------------------------------------------------------------------------------------
// L1-01 — the JSON envelope: format, version, well-formedness.
fn l1_01(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("close --no-save")?;
    type Edit = Box<dyn Fn(&Path) -> Result<(), Fault>>;
    let variants: Vec<(&str, Edit)> = vec![
        (
            "network-wrong-format",
            Box::new(|r: &Path| {
                edit_json(&r.join("netmodel/network.json"), |v| {
                    v["format"] = json!("marionnet/other")
                })
            }),
        ),
        (
            "network-version-4",
            Box::new(|r: &Path| {
                edit_json(&r.join("netmodel/network.json"), |v| {
                    v["version"] = json!(4)
                })
            }),
        ),
        (
            "network-version-string",
            Box::new(|r: &Path| {
                edit_json(&r.join("netmodel/network.json"), |v| {
                    v["version"] = json!("3")
                })
            }),
        ),
        (
            "network-not-object",
            Box::new(|r: &Path| {
                Ok(std::fs::write(
                    r.join("netmodel/network.json"),
                    "[1,2,3]\n",
                )?)
            }),
        ),
        (
            "network-malformed",
            Box::new(|r: &Path| {
                Ok(std::fs::write(
                    r.join("netmodel/network.json"),
                    "{\"format\": \"marionnet/xforest\", \n",
                )?)
            }),
        ),
        (
            "network-no-roots",
            Box::new(|r: &Path| {
                edit_json(&r.join("netmodel/network.json"), |v| {
                    v.as_object_mut().unwrap().remove("roots");
                })
            }),
        ),
        (
            "ifconfig-wrong-format",
            Box::new(|r: &Path| {
                edit_json(&r.join("states/ifconfig.json"), |v| {
                    v["format"] = json!("marionnet/xforest")
                })
            }),
        ),
        (
            "defects-malformed",
            Box::new(|r: &Path| Ok(std::fs::write(r.join("states/defects.json"), "not json")?)),
        ),
        (
            "dotoptions-version-2",
            Box::new(|r: &Path| {
                edit_json(&r.join("netmodel/dotoptions.json"), |v| {
                    v["version"] = json!(2)
                })
            }),
        ),
    ];
    let mut observed = serde_json::Map::new();
    for (name, edit) in variants {
        let p = mar_path(&s, &format!("{name}.mar"));
        rewrite_mar(&s, &base, &p, |r| edit(r))?;
        let _ = s.ctl("notifications --clear");
        let r = s.ctl(&format!("open {} --timeout=60", p.display()))?;
        // When the network file is refused, the oracle closes the project ASYNCHRONOUSLY: under
        // load its reply to `open' may be computed before that close (ok:true) or after it
        // (ok:false, "no active project after opening"). The settled state is what is stable:
        // wait for it, and record the reply's verdict only when the project really opened.
        let mut st = s.ok("status")?;
        let t0 = std::time::Instant::now();
        while st.json["active"] == true && !r.ok() && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(200));
            st = s.ok("status")?;
        }
        std::thread::sleep(Duration::from_millis(500));
        let st = s.ok("status")?;
        let ls = s.ctl("ls")?;
        let titles: Vec<Value> = s.ok("notifications")?.json["notifications"]
            .as_array()
            .map(|a| a.iter().map(|x| x["title"].clone()).collect())
            .unwrap_or_default();
        let opened = st.json["active"] == true;
        let mut n = normalizer(&s);
        let mut seen = n.json(&json!({
            "open": if opened { r.json.clone() } else { json!("<refused>") },
            "status_active": st.json["active"],
            "nodes": ls.json.get("count"),
            "notification_titles": titles,
        }));
        let unread = ["ifconfig-wrong-format", "defects-malformed"].contains(&name);
        if unread && ctx.backend != Backend::Oracle {
            // the original leaves the table empty without a word; the port says which one, and
            // the rest is the same (COMPATIBILITY.md)
            let said = std::mem::replace(&mut seen["notification_titles"], json!([]));
            ensure!(
                said == json!(["Part of the project could not be read"]),
                "{name}: nothing was said of the table that cannot be read: {said}"
            );
            seen["open"]["notifications"] = json!([]);
        }
        observed.insert(name.into(), seen);
        let _ = s.ctl("close --no-save");
    }
    ctx.golden("envelope-variants", &Value::Object(observed.clone()))?;
    // Invariant: a broken network.json never leaves a half-loaded project.
    for k in [
        "network-wrong-format",
        "network-version-4",
        "network-not-object",
        "network-malformed",
    ] {
        let o = &observed[k];
        ensure!(
            o["status_active"] == json!(false)
                || o["nodes"] == Value::Null
                || o["nodes"] == json!(0),
            "{k}: a refused network file left components loaded: {o}"
        );
    }
    Ok(())
}

// L1-02 — xforest codec: attribute order and duplicate keys (sequential interpretation).
fn l1_02(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("close --no-save")?;
    let p = mar_path(&s, "dup.mar");
    rewrite_mar(&s, &base, &p, |root| {
        edit_json(&root.join("netmodel/network.json"), |v| {
            let m = component_mut(v, "m2").unwrap();
            let attrs = m["attrs"].as_array_mut().unwrap();
            attrs.reverse(); // order changed: name is now last
            attrs.push(json!(["label", "first-label"]));
            attrs.push(json!(["label", "second-label"])); // duplicate key: last one wins
            attrs.push(json!(["memory", "64"]));
            attrs.push(json!(["memory", "96"]));
        })
    })?;
    open_ok(&s, &p)?;
    let got = s.ok("get m2")?;
    ensure!(
        got.json["fields"]["label"] == "second-label",
        "duplicate attribute: expected the last one, got {}",
        got.raw
    );
    ensure!(
        got.json["fields"]["memory"] == "96",
        "duplicate attribute: expected memory 96, got {}",
        got.raw
    );
    save(&s)?;
    let m = read_mar(&p)?;
    let mut n = normalizer(&s);
    let doc = n.json(&m.json("netmodel/network.json")?);
    ctx.golden("get-m2", &n.json(&got.json))?;
    ctx.golden("network-after-resave", &doc)?;
    // Canonical order restored on save, keys unique.
    let tree = &xforest(&doc).map_err(Fault::Fail)?[0];
    let m2 = tree.find("m2").ok_or(Fault::Fail("m2 lost".into()))?;
    let keys: Vec<&str> = m2.attrs.iter().map(|(k, _)| k.as_str()).collect();
    ensure!(
        keys.first() == Some(&"name"),
        "attributes not rewritten in canonical order: {keys:?}"
    );
    let mut uniq = keys.clone();
    uniq.sort();
    uniq.dedup();
    ensure!(
        uniq.len() == keys.len(),
        "duplicate keys written back: {keys:?}"
    );
    Ok(())
}

// L1-03 — byte-safe strings: UTF-8 kept as text, non-UTF-8 as {"b64": ...}, both round-trip.
fn l1_03(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    // UTF-8 written through the channel (fixture sets m1's label to "Primo nodo è ☃").
    let m = read_mar(&base)?;
    let net = m.json("netmodel/network.json")?;
    let t = &xforest(&net).map_err(Fault::Fail)?[0];
    ensure!(
        t.find("m1").and_then(|c| c.attr("label")) == Some("Primo nodo è ☃"),
        "UTF-8 label not stored as text"
    );
    ensure!(
        !String::from_utf8_lossy(m.file("netmodel/network.json").unwrap()).contains("b64"),
        "valid UTF-8 was base64-encoded"
    );
    s.ok("close --no-save")?;
    // Invalid UTF-8 injected as b64 (bytes ff fe 41) and a b64 tag-free valid string.
    let p = mar_path(&s, "b64.mar");
    rewrite_mar(&s, &base, &p, |root| {
        edit_json(&root.join("netmodel/network.json"), |v| {
            let m = component_mut(v, "m2").unwrap();
            for a in m["attrs"].as_array_mut().unwrap() {
                if a[0] == "label" {
                    a[1] = json!({"b64": "//5B"});
                }
            }
            let h = component_mut(v, "h1").unwrap();
            for a in h["attrs"].as_array_mut().unwrap() {
                if a[0] == "label" {
                    a[1] = json!({"b64": "aHViIMOp"}); // "hub é": valid UTF-8 given as b64
                }
            }
        })
    })?;
    open_ok(&s, &p)?;
    let h1 = s.ok("get h1 label")?;
    ensure!(
        h1.json["fields"]["label"] == "hub é",
        "b64 of valid UTF-8 not decoded: {}",
        h1.raw
    );
    save(&s)?;
    let raw =
        String::from_utf8_lossy(read_mar(&p)?.file("netmodel/network.json").unwrap()).to_string();
    ensure!(
        raw.contains("\"b64\": \"//5B\""),
        "invalid UTF-8 not written back as b64"
    );
    ensure!(
        raw.contains("\"hub é\""),
        "valid UTF-8 given as b64 not normalized to text"
    );
    let mut n = normalizer(&s);
    ctx.golden(
        "m2-and-h1",
        &n.json(&json!({"m2": s.ok("get m2")?.json, "h1": h1.json})),
    )?;
    Ok(())
}

// L1-04 — formatting: byte-stable self round-trip; foreign formatting accepted (interop).
fn l1_04(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    let before = read_mar(&base)?;
    save(&s)?; // save again, no change
    let after = read_mar(&base)?;
    for f in [
        "netmodel/network.json",
        "netmodel/dotoptions.json",
        "states/ifconfig.json",
        "states/defects.json",
        "states/states-forest.json",
        "states/texts.json",
    ] {
        ensure!(
            same_data_file(&before, &after, f)?,
            "{f}: not byte-identical after a no-op save"
        );
    }
    s.ok("close --no-save")?;
    // Minified, reordered-object-keys rewrite of every JSON file: must be accepted, and the
    // model must be the same.
    let snap_ref = {
        open_ok(&s, &base)?;
        let v = norm_snapshot(&s)?;
        s.ok("close --no-save")?;
        v
    };
    let p = mar_path(&s, "minified.mar");
    rewrite_mar(&s, &base, &p, |root| {
        for f in [
            "netmodel/network.json",
            "netmodel/dotoptions.json",
            "states/ifconfig.json",
            "states/defects.json",
            "states/states-forest.json",
            "states/texts.json",
            "states/ifconfig-counters.json",
        ] {
            let path = root.join(f);
            let v: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
            let v = reorder_keys(&v);
            std::fs::write(&path, serde_json::to_string(&v)?)?; // no newline, no indentation
        }
        Ok(())
    })?;
    open_ok(&s, &p)?;
    let snap = norm_snapshot(&s)?;
    if snap != snap_ref {
        return fail(format!(
            "minified project differs:\n{}",
            crate::suite::first_diff(
                &serde_json::to_string_pretty(&snap_ref).unwrap(),
                &serde_json::to_string_pretty(&snap).unwrap()
            )
        ));
    }
    ctx.golden("snapshot", &snap)?;
    Ok(())
}

/// Object members in reverse order (JSON objects are unordered: a reader must not care).
fn reorder_keys(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut o = serde_json::Map::new();
            for (k, x) in m.iter().rev() {
                o.insert(k.clone(), reorder_keys(x));
            }
            Value::Object(o)
        }
        Value::Array(a) => Value::Array(a.iter().map(reorder_keys).collect()),
        x => x.clone(),
    }
}

// L1-05 — every kind of component: attributes written, defaults, unknown attributes.
fn l1_05(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    let m = read_mar(&base)?;
    let mut n = normalizer(&s);
    ctx.golden("network", &n.json(&m.json("netmodel/network.json")?))?;
    ctx.golden("model", &norm_snapshot(&s)?)?;
    s.ok("close --no-save")?;
    // Defaults: optional attributes removed.
    let p = mar_path(&s, "defaults.mar");
    rewrite_mar(&s, &base, &p, |root| {
        edit_json(&root.join("netmodel/network.json"), |v| {
            for (name, drop) in [
                (
                    "s1",
                    vec!["auto_mdix", "activate_fstp", "show_vde_terminal"],
                ),
                ("m2", vec!["label", "console_no", "terminal"]),
                ("g1", vec!["dhcp_enabled"]),
                ("nb1", vec!["ipv6_enabled", "radvd_enabled", "ipv6_address"]),
            ] {
                let c = component_mut(v, name).unwrap();
                c["attrs"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|a| !drop.iter().any(|d| a[0] == *d));
            }
        })
    })?;
    let r = open_ok(&s, &p)?;
    let mut n = normalizer(&s);
    ctx.golden(
        "defaults",
        &n.json(&json!({"open": r.json, "model": model_snapshot(&s)?})),
    )?;
    s.ok("close --no-save")?;
    // Unknown attribute: ignored on a machine (forward compatibility)...
    let p = mar_path(&s, "unknown-machine-attr.mar");
    rewrite_mar(&s, &base, &p, |root| {
        edit_json(&root.join("netmodel/network.json"), |v| {
            component_mut(v, "m2").unwrap()["attrs"]
                .as_array_mut()
                .unwrap()
                .push(json!(["future_field", "x"]));
        })
    })?;
    let r1 = s.ctl(&format!("open {} --timeout=60", p.display()))?;
    ensure!(
        r1.ok(),
        "unknown machine attribute should be ignored: {}",
        r1.raw
    );
    let nodes1 = s.ok("ls")?.json["count"].clone();
    let _ = s.ctl("close --no-save");
    // ... a cable is stricter.
    let p = mar_path(&s, "unknown-cable-attr.mar");
    rewrite_mar(&s, &base, &p, |root| {
        edit_json(&root.join("netmodel/network.json"), |v| {
            component_mut(v, "c1").unwrap()["attrs"]
                .as_array_mut()
                .unwrap()
                .push(json!(["future_field", "x"]));
        })
    })?;
    let r2 = s.ctl(&format!("open {} --timeout=60", p.display()))?;
    let after = s.ctl("ls")?;
    let mut n = normalizer(&s);
    ctx.golden("unknown-attributes", &n.json(&json!({"machine": {"open": r1.json, "nodes": nodes1}, "cable": {"open": r2.json, "ls": after.json}})))?;
    Ok(())
}

// L1-06 — router: Quagga services (selected / terminal / active / file content).
fn l1_06(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let p = new_project(&s, "router.mar")?;
    play(&s, "add router r1 --ports=4\nadd router r2 --ports=6")?;
    let cmds = [
        "rc-set r1 --field=quagga_ospf --unselect",
        "rc-set r1 --field=quagga_rip --terminal",
        "rc-set r1 router rip --field=quagga_rip --enable",
        "rc-set r1 --field=quagga_bgp --unselect",
        "rc-set r1 echo hello from unix rc --enable",
        "rc-set r2 --field=quagga_zebra --no-terminal",
    ];
    let mut replies = vec![];
    for c in cmds {
        replies.push(nreply(&s, c)?);
    }
    save(&s)?;
    let m = read_mar(&p)?;
    let mut n = normalizer(&s);
    let net = m.json("netmodel/network.json")?;
    // rc files referenced by the routers, with their content
    let mut rc = serde_json::Map::new();
    for t in xforest(&net).map_err(Fault::Fail)?[0].children.iter() {
        for (k, v) in &t.attrs {
            if k.ends_with("_file") {
                rc.insert(
                    format!("{}/{}", t.attr("name").unwrap_or("?"), k),
                    json!(m.text(&format!("states/{v}"))),
                );
            }
        }
    }
    let mut rget = vec![];
    for f in ["quagga_rip", "quagga_ospf", "quagga_zebra"] {
        rget.push(s.ok(&format!("rc-get r1 --field={f}"))?.json);
    }
    let rget_unix = s.ok("rc-get r1")?.json;
    ctx.golden("replies", &Value::Array(replies))?;
    ctx.golden(
        "router-model",
        &n.json(&json!({"network": net, "rc_files": rc, "rc_get": rget, "rc_get_unix": rget_unix})),
    )?;
    Ok(())
}

// L1-07 — rc files of components: naming, content, orphan sweep after `del`.
fn l1_07(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let p = new_project(&s, "rc.mar")?;
    play(&s, "add machine m1\nadd machine m2\nadd switch s1")?;
    s.ok("rc-set m1 ip addr add 10.0.0.1/24 dev eth0 --enable")?;
    s.ok("rc-set m2 echo two --disable")?;
    s.ok("rc-set s1 port/create 5 --enable")?;
    save(&s)?;
    let before = read_mar(&p)?;
    let rc_before: Vec<String> = before
        .listing()
        .into_iter()
        .filter(|f| f.starts_with("states/rc_config."))
        .collect();
    s.ok("del m2")?;
    save(&s)?;
    let after = read_mar(&p)?;
    let rc_after: Vec<String> = after
        .listing()
        .into_iter()
        .filter(|f| f.starts_with("states/rc_config."))
        .collect();
    // Indexed by the component that owns the file (the tar listing order is the filesystem's).
    let by_owner = |m: &crate::mar::Mar| -> Result<Value, Fault> {
        let net = m.json("netmodel/network.json")?;
        let mut o = serde_json::Map::new();
        for c in xforest(&net).map_err(Fault::Fail)?[0].children.iter() {
            for (k, v) in &c.attrs {
                if k.ends_with("_file") {
                    let present = m.listing().iter().any(|f| f == &format!("states/{v}"));
                    o.insert(
                        format!("{}/{}", c.attr("name").unwrap_or("?"), k),
                        json!({"present": present, "content": m.text(&format!("states/{v}"))}),
                    );
                }
            }
        }
        Ok(Value::Object(o))
    };
    let mut n = normalizer(&s);
    let obs = json!({
        "before": by_owner(&before)?,
        "after": by_owner(&after)?,
        "rc_files_before": rc_before.len(),
        "rc_files_after": rc_after.len(),
        "rc_get_m1": s.ok("rc-get m1")?.json,
        "rc_get_s1": s.ok("rc-get s1")?.json,
    });
    ensure!(
        rc_after.len() + 1 == rc_before.len(),
        "deleting m2 should sweep exactly its rc file: {rc_before:?} -> {rc_after:?}"
    );
    ctx.golden("rc-files", &n.json(&obs))?;
    Ok(())
}

// L1-08 — dotoptions: values written by a foreign tool are honoured and re-serialized.
fn l1_08(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("close --no-save")?;
    let p = mar_path(&s, "dot.mar");
    rewrite_mar(&s, &base, &p, |root| {
        edit_json(&root.join("netmodel/dotoptions.json"), |v| {
            let attrs = v["roots"][0]["attrs"].as_array_mut().unwrap();
            for a in attrs.iter_mut() {
                let k = a[0].as_str().unwrap().to_string();
                a[1] = match k.as_str() {
                    "iconsize" => json!("small"),
                    "rankdir" => json!("LR"),
                    "curved_lines" => json!("true"),
                    "nodesep" => json!("1."),
                    "labeldistance" => json!("2.25"),
                    "extrasize" => json!("12.5"),
                    "inverted_cable_names" => json!("c1 c3"),
                    _ => a[1].clone(),
                };
            }
        })
    })?;
    open_ok(&s, &p)?;
    save(&s)?;
    let m = read_mar(&p)?;
    let doc = m.json("netmodel/dotoptions.json")?;
    let t = &xforest(&doc).map_err(Fault::Fail)?[0];
    for (k, want) in [
        ("iconsize", "small"),
        ("rankdir", "LR"),
        ("curved_lines", "true"),
        ("inverted_cable_names", "c1 c3"),
    ] {
        ensure!(
            t.attr(k) == Some(want),
            "dotoptions {k}: expected {want}, got {:?}",
            t.attr(k)
        );
    }
    let mut doc = doc;
    mask_dotoptions(&mut doc);
    ctx.golden("dotoptions", &doc)?;
    Ok(())
}

// L1-09 — treeviews: ifconfig, defects, history written through the channel, round trip.
fn l1_09(ctx: &mut Ctx) -> R {
    let (s, p) = all_kinds(ctx, "tv.mar")?;
    let cmds = [
        "ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24",
        "ifconfig-set m1 eth0 ipv4-gateway 10.0.0.254",
        "ifconfig-set m1 eth0 mtu 1400",
        "ifconfig-set m1 eth1 ipv6-address fc00::1/64",
        "ifconfig-set m1 eth1 ipv6-gateway fc00::ff",
        "ifconfig-set m1 eth0 mac-address 02:04:06:11:22:33",
        "ifconfig-set r1 port1 ipv4-address 172.16.0.1/16",
        "ifconfig-set m1 eth0 ipv4-address 300.1.1.1/24",
        "ifconfig-set m1 eth0 mtu 99999",
        "defects-set m1 eth0 inward loss 12.5",
        "defects-set m1 eth0 outward maximum-delay-ms 40",
        "defects-set s1 port2 inward duplication 3",
        "defects-set c1 leftward flipped-bits 0.5",
        "defects-set c1 rightward minimum-delay-ms 10",
        "defects-set c1 rightward loss 150",
    ];
    let mut replies = vec![];
    for c in cmds {
        replies.push(nreply(&s, c)?);
    }
    let hist = s.ok("history m1")?;
    let cow = hist.json["rows"][0]["fields"]["File name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    replies.push(nreply(
        &s,
        &format!("history-set {cow} comment a comment with spaces"),
    )?);
    save(&s)?;
    let snap = norm_snapshot(&s)?;
    ctx.golden("replies", &Value::Array(replies))?;
    ctx.golden("snapshot", &snap)?;
    let m = read_mar(&p)?;
    let mut n = normalizer(&s);
    ctx.golden("documents", &mar_documents(&m, &mut n)?)?;
    // `s` stays alive: its work directory holds the archive the second session opens.
    let (s2, r) = open_fresh(ctx, &p)?;
    ensure!(r.ok(), "reopen failed: {}", r.raw);
    let snap2 = norm_snapshot(&s2)?;
    if snap2 != snap {
        return fail(format!(
            "treeviews not preserved by save/open:\n{}",
            crate::suite::first_diff(
                &serde_json::to_string_pretty(&snap).unwrap(),
                &serde_json::to_string_pretty(&snap2).unwrap()
            )
        ));
    }
    Ok(())
}

// L1-10 — ifconfig counters: the persistent part, and the random field that must be ignored.
fn l1_10(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let p = new_project(&s, "cnt.mar")?;
    play(
        &s,
        "add machine m1 --ports=3\nadd router r1 --ports=4\nadd machine m2",
    )?;
    save(&s)?;
    let c1 = read_mar(&p)?.json("states/ifconfig-counters.json")?;
    save(&s)?;
    let c2 = read_mar(&p)?.json("states/ifconfig-counters.json")?;
    for k in [
        "format",
        "version",
        "next_ipv4_address_as_int",
        "next_ipv6_address_as_int",
    ] {
        ensure!(
            c1.get(k) == c2.get(k),
            "counter {k} changed between two saves: {c1} vs {c2}"
        );
    }
    ensure!(
        c1["obsolete_mac_address_as_int"].is_i64(),
        "obsolete field is not an integer: {c1}"
    );
    let mut c = c1.clone();
    strip_counters_random(&mut c);
    ctx.golden("counters", &c)?;
    // MACs are unique across the whole network.
    let mut macs: Vec<String> = vec![];
    for row in s.ok("ifconfig")?.json["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        for ch in row["children"].as_array().cloned().unwrap_or_default() {
            macs.push(
                ch["fields"]["MAC address"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            );
        }
    }
    let total = macs.len();
    macs.sort();
    macs.dedup();
    ensure!(
        macs.len() == total && total == 8,
        "MACs not unique or missing: {total} ports, {} distinct",
        macs.len()
    );
    ensure!(
        macs.iter().all(|m| m.starts_with("02:04:06:")),
        "unexpected MAC prefix: {macs:?}"
    );
    Ok(())
}

// L1-11 — the tar container: single root, root name sanitization, entries, exclusions.
fn l1_11(ctx: &mut Ctx) -> R {
    let (s, _p) = all_kinds(ctx, "base.mar")?;
    let mut obs = serde_json::Map::new();
    for name in [
        "plain.mar",
        "My Lab (v1).é.mar",
        "dots.in.name.mar",
        "noext",
    ] {
        let target = mar_path(&s, name);
        s.ok(&format!("save-as {}", target.display()))?;
        let m = read_mar(&target)?;
        ensure!(
            m.version().as_deref() == Some("v3"),
            "{name}: version is {:?}",
            m.version()
        );
        ensure!(
            !m.listing()
                .iter()
                .any(|f| f == "tmp" || f.starts_with("tmp/")),
            "{name}: tmp/ archived"
        );
        let mut n = normalizer(&s);
        let listing: Vec<Value> = m
            .entries
            .values()
            .map(|e| {
                json!([
                    n.string(
                        e.path
                            .strip_prefix(&format!("{}/", m.root))
                            .unwrap_or(&e.path)
                    ),
                    e.kind.to_string(),
                    format!("{:o}", e.mode)
                ])
            })
            .collect();
        obs.insert(name.into(), json!({"root": m.root, "entries": listing}));
    }
    ctx.golden("containers", &Value::Object(obs))?;
    Ok(())
}

// L1-12 — refusals at opening: structure of the archive and the version tag.
fn l1_12(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("close --no-save")?;
    let scratch = s.dir.join("l112");
    std::fs::create_dir_all(&scratch)?;
    let mut obs = serde_json::Map::new();
    let mk = |name: &str, script: &str| -> Result<PathBuf, Fault> {
        let p = mar_path(&s, name);
        let d = scratch.join(name.trim_end_matches(".mar"));
        std::fs::create_dir_all(&d)?;
        sh(&format!(
            "cd '{}' && tar -xzf '{}' && {script} && tar -czf '{}' $(ls -A)",
            d.display(),
            base.display(),
            p.display()
        ))?;
        chown_tree(&p, s.env());
        Ok(p)
    };
    let cases: Vec<(&str, PathBuf)> = vec![
        ("no-root", mk("no-root.mar", "mv base/* . && rmdir base")?),
        (
            "two-roots",
            mk("two-roots.mar", "mkdir other && echo x > other/f")?,
        ),
        (
            "unexpected-entry",
            mk("unexpected-entry.mar", "mkdir base/surprise")?,
        ),
        (
            "version-v4",
            mk("version-v4.mar", "printf v4 > base/version")?,
        ),
        (
            "version-garbage",
            mk("version-garbage.mar", "printf hello > base/version")?,
        ),
        (
            "version-absent",
            mk("version-absent.mar", "rm base/version")?,
        ),
        (
            "version-with-newline",
            mk("version-with-newline.mar", "printf 'v3\\n' > base/version")?,
        ),
    ];
    let not_tar = mar_path(&s, "not-a-tar.mar");
    std::fs::write(&not_tar, b"this is not an archive")?;
    crate::session::chown_tree(&not_tar, s.env());
    let missing = mar_path(&s, "missing.mar");
    let mut all = cases;
    all.push(("not-a-tar", not_tar));
    all.push(("missing-file", missing));
    for (name, p) in all {
        let r = s.ctl(&format!("open {} --timeout=60", p.display()))?;
        let st = s.ok("status")?;
        let mut n = normalizer(&s);
        obs.insert(name.into(), n.json(&json!({"open": r.json, "active_after": st.json["active"], "nodes_after": st.json["nodes"]})));
        let _ = s.ctl("close --no-save");
        ensure!(s.is_alive(), "{name}: the session died");
    }
    ctx.golden("refusals", &Value::Object(obs))?;
    Ok(())
}

// L1-13 — version detection with stray legacy files; legacy files removed on save.
fn l1_13(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("close --no-save")?;
    let p = mar_path(&s, "stray.mar");
    rewrite_mar(&s, &base, &p, |root| {
        // v2 names next to the v3 files: garbage content (never Marshal-decoded in v3).
        std::fs::write(root.join("netmodel/network.xml"), b"legacy")?;
        std::fs::write(root.join("netmodel/dotoptions.marshal"), b"legacy")?;
        std::fs::write(root.join("states/ifconfig"), b"legacy")?;
        std::fs::write(root.join("states/ports"), b"legacy")?;
        Ok(())
    })?;
    let r = open_ok(&s, &p)?;
    let snap = norm_snapshot(&s)?;
    save(&s)?;
    let m = read_mar(&p)?;
    let leftovers: Vec<String> = m
        .listing()
        .into_iter()
        .filter(|f| {
            [
                "netmodel/network.xml",
                "netmodel/dotoptions.marshal",
                "states/ifconfig",
                "states/ports",
            ]
            .contains(&f.as_str())
        })
        .collect();
    ensure!(
        leftovers.is_empty(),
        "legacy files not removed on save: {leftovers:?}"
    );
    let mut n = normalizer(&s);
    ctx.golden("open", &n.json(&r.json))?;
    ctx.golden("snapshot", &snap)?;
    Ok(())
}

// L1-14 — idempotence: open + save without change rewrites the same archive.
fn l1_14(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("ifconfig-set m1 eth0 ipv4-address 10.1.1.1/24")?;
    save(&s)?;
    let a = read_mar(&base)?;
    s.ok("close --no-save")?;
    let (s2, r) = open_fresh(ctx, &base)?;
    ensure!(r.ok(), "reopen failed: {}", r.raw);
    save(&s2)?;
    let b = read_mar(&base)?;
    ensure!(
        a.listing() == b.listing(),
        "archive listing changed: {:?} vs {:?}",
        a.listing(),
        b.listing()
    );
    for f in a.listing() {
        if !same_data_file(&a, &b, &f)? {
            return fail(format!(
                "{f}: not identical after open+save (volatile fields masked)"
            ));
        }
    }
    Ok(())
}

// L1-15 — adaptations at import: obsolete kernel, absent distrib, absent variant.
fn l1_15(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("close --no-save")?;
    let p = mar_path(&s, "adapt.mar");
    rewrite_mar(&s, &base, &p, |root| {
        edit_json(&root.join("netmodel/network.json"), |v| {
            let set = |c: &mut Value, k: &str, val: &str| {
                for a in c["attrs"].as_array_mut().unwrap() {
                    if a[0] == k {
                        a[1] = json!(val);
                    }
                }
            };
            set(component_mut(v, "m1").unwrap(), "kernel", "2.6.18-ghost");
            set(
                component_mut(v, "m2").unwrap(),
                "distrib",
                "debian-lenny-2009",
            );
            set(
                component_mut(v, "r1").unwrap(),
                "variant",
                "no-such-variant",
            );
            // a component without any kernel attribute at all
            component_mut(v, "m2").unwrap()["attrs"]
                .as_array_mut()
                .unwrap()
                .retain(|a| a[0] != "kernel");
        })
    })?;
    let r = open_ok(&s, &p)?;
    let mut n = normalizer(&s);
    let obs = json!({
        "open": r.json,
        "m1": s.ok("get m1")?.json["fields"],
        "m2": s.ok("get m2")?.json["fields"],
        "r1": s.ok("get r1")?.json["fields"],
        "notifications": s.ok("notifications")?.json,
    });
    ctx.golden("adaptations", &n.json(&obs))?;
    Ok(())
}

// L1-16 — interoperability (Phase 1 decision 3): an archive written by one backend opens in
// the other with the same model, and survives a round trip there. Run against the oracle
// alone, producer and consumer are both the oracle; with `--backend rust` the producer is the
// Rust port and the consumer the oracle (and the reverse direction is L1-09/L1-14 + goldens).
fn l1_16(ctx: &mut Ctx) -> R {
    let (s, p) = all_kinds(ctx, "interop.mar")?;
    play(
        &s,
        "ifconfig-set m1 eth0 ipv4-address 10.2.0.1/24\ndefects-set c2 leftward loss 7",
    )?;
    save(&s)?;
    let produced = norm_snapshot(&s)?;
    s.ok("close --no-save")?;
    // Consumer: ALWAYS the oracle.
    let oracle_ctx = Ctx {
        env: ctx.env.clone(),
        backend: Backend::Oracle,
        mode: ctx.mode,
        case_id: ctx.case_id,
        golden_dir: ctx.golden_dir.clone(),
        notes: vec![],
        goldens_checked: 0,
        diverged: vec![],
    };
    let (o, r) = open_fresh(&oracle_ctx, &p)?;
    ensure!(r.ok(), "the oracle refused the archive: {}", r.raw);
    let consumed = norm_snapshot(&o)?;
    if consumed != produced {
        return fail(format!(
            "model differs once opened by the oracle:\n{}",
            crate::suite::first_diff(
                &serde_json::to_string_pretty(&produced).unwrap(),
                &serde_json::to_string_pretty(&consumed).unwrap()
            )
        ));
    }
    save(&o)?;
    let roundtrip = norm_snapshot(&o)?;
    ensure!(roundtrip == produced, "model changed by the oracle's save");
    ctx.golden("model", &produced)?;
    // Reverse direction: the ORACLE produces the same project, the backend under test reads it,
    // saves it, and the oracle reads that save back. No golden: the reference is the oracle's
    // own snapshot.
    let (o2, p2) = all_kinds(&oracle_ctx, "interop-reverse.mar")?;
    play(
        &o2,
        "ifconfig-set m1 eth0 ipv4-address 10.2.0.1/24\ndefects-set c2 leftward loss 7",
    )?;
    save(&o2)?;
    let reference = norm_snapshot(&o2)?;
    o2.ok("close --no-save")?;
    let (t, r) = open_fresh(ctx, &p2)?;
    ensure!(
        r.ok(),
        "the backend refused the oracle's archive: {}",
        r.raw
    );
    let read = norm_snapshot(&t)?;
    if read != reference {
        return fail(format!(
            "model differs once the oracle's archive is opened by the backend:\n{}",
            crate::suite::first_diff(
                &serde_json::to_string_pretty(&reference).unwrap(),
                &serde_json::to_string_pretty(&read).unwrap()
            )
        ));
    }
    save(&t)?;
    t.ok("close --no-save")?;
    let r = o2.ctl(&format!("open {} --timeout=60", p2.display()))?;
    ensure!(
        r.ok(),
        "the oracle refused the backend's re-save: {}",
        r.raw
    );
    ensure!(
        norm_snapshot(&o2)? == reference,
        "model changed by the backend's save of the oracle's archive"
    );
    Ok(())
}

/// The same context, with the oracle as backend.
fn oracle_ctx_of(ctx: &Ctx) -> Ctx {
    Ctx {
        env: ctx.env.clone(),
        backend: Backend::Oracle,
        mode: ctx.mode,
        case_id: ctx.case_id,
        golden_dir: ctx.golden_dir.clone(),
        notes: vec![],
        goldens_checked: 0,
        diverged: vec![],
    }
}

/// What an archive says, for a semantic comparison between two writers: every JSON document
/// (volatile fields masked, treeview rows as association lists), the rc files by owner, the
/// archive's entries. Names the writers draw at random (MACs, rc files, COW files) are
/// alpha-renamed in one pass.
fn archive_semantics(m: &crate::mar::Mar, s: &Session) -> Result<Value, Fault> {
    let mut n = normalizer(s);
    let docs = mar_documents(m, &mut n)?;
    let net = m.json("netmodel/network.json")?;
    let mut rc = serde_json::Map::new();
    for c in xforest(&net).map_err(Fault::Fail)?[0].children.iter() {
        for (k, v) in &c.attrs {
            if k.ends_with("_file") {
                rc.insert(
                    format!("{}/{}", c.attr("name").unwrap_or("?"), k),
                    json!(m.text(&format!("states/{v}"))),
                );
            }
        }
    }
    let mut entries: Vec<String> = m.listing().into_iter().map(|e| n.string(&e)).collect();
    entries.sort();
    Ok(json!({"documents": docs, "rc_files": rc, "entries": entries}))
}

fn compare(what: &str, want: &Value, got: &Value) -> R {
    if want == got {
        return Ok(());
    }
    fail(format!(
        "{what}:\n{}",
        crate::suite::first_diff(
            &serde_json::to_string_pretty(want).unwrap(),
            &serde_json::to_string_pretty(got).unwrap()
        )
    ))
}

/// Projects of the interoperability matrix: a name, a script, and whether the archive is
/// then retouched by a third-party tool (non-UTF-8 label, foreign drawing options).
fn interop_fixtures() -> Vec<(String, String, bool)> {
    let edits = "\
ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24
ifconfig-set m1 eth0 ipv4-gateway 10.0.0.254
ifconfig-set m1 eth1 ipv6-address fc00::1/64
ifconfig-set m1 eth1 ipv6-gateway fc00::ff
ifconfig-set m1 eth0 mtu 1400
ifconfig-set r1 port1 ipv4-address 172.16.0.1/16
ifconfig-set r1 port0 ipv4-address 10.9.0.1/8
defects-set m1 eth0 inward loss 12.5
defects-set m1 eth1 outward maximum-delay-ms 40
defects-set s1 port2 outward minimum-delay-ms 30
defects-set c1 leftward flipped-bits 0.5
defects-set c4 rightward duplication 3
rc-set m1 ip addr add 10.0.0.1/24 dev eth0 --enable
rc-set s1 port/create 5 --enable
rc-set r1 --field=ospf router ospf --terminal
rc-set r1 --field=bgp --unselect
rc-set r1 echo unix --disable
set m2 memory 96
set m2 console_no 3
set m2 terminal X NEST
set g1 network_address 10.0.8.0";
    let structural = "\
add machine m1 --ports=3
add switch s1 --ports=6
add router r1
connect c1 m1:eth0 s1:port1
connect c2 r1:port0 s1:port2 --crossover
rename m1 alpha
set alpha port_no 5
set s1 port_no 8
set r1 port_no 6
del c2
add hub h1
connect c3 r1:port0 h1:port1
del s1
add machine m2 --distrib=debian-wheezy-08367 --memory=80
set alpha label renamed one
set alpha distrib guignol-18474
add nat_bridge nb1
add nat_bridge nb2
set nb2 ipv6_address fd00:5::1/64
set nb1 ipv6_enabled true
add world_gateway g1 --network_address=10.0.7.0 --dhcp_enabled=false
add world_bridge wb1 --ports=2
add cloud k1 --label=sky
connect c4 k1:port0 alpha:eth4
connect c5 k1:port1 wb1:port2";
    let mut v = vec![
        (
            "all-kinds-edited".to_string(),
            format!("{ALL_KINDS}\n{edits}"),
            false,
        ),
        ("structural".to_string(), structural.to_string(), false),
        ("retouched".to_string(), ALL_KINDS.to_string(), true),
    ];
    for seed in 1..=12u64 {
        v.push((format!("seed-{seed}"), random_topology(seed), false));
    }
    v
}

/// Build a fixture in `p` (its own session), as `name.mar` in its work directory, and return
/// the archive path, the model and the archive's semantics as the producer leaves them.
fn produce(
    p: &Session,
    name: &str,
    script: &str,
    retouch: bool,
) -> Result<(PathBuf, Value, Value), Fault> {
    let path = new_project(p, &format!("{name}.mar"))?;
    play(p, script)?;
    if let Ok(h) = p.ok("history") {
        if let Some(cow) = h.json["rows"][0]["fields"]["File name"].as_str() {
            p.ok(&format!("history-set {cow} comment set by {name}"))?;
        }
    }
    save(p)?;
    let path = if retouch {
        p.ok("close --no-save")?;
        let raw = mar_path(p, &format!("{name}-raw.mar"));
        std::fs::rename(&path, &raw)?;
        rewrite_mar(p, &raw, &path, |root| {
            edit_json(&root.join("netmodel/network.json"), |v| {
                for (c, val) in [
                    ("m2", json!({"b64": "//5B"})),
                    ("h1", json!({"b64": "aHViIMOp"})),
                ] {
                    if let Some(m) = component_mut(v, c) {
                        for a in m["attrs"].as_array_mut().unwrap() {
                            if a[0] == "label" {
                                a[1] = val.clone();
                            }
                        }
                    }
                }
            })?;
            edit_json(&root.join("netmodel/dotoptions.json"), |v| {
                for a in v["roots"][0]["attrs"].as_array_mut().unwrap() {
                    let k = a[0].as_str().unwrap_or("").to_string();
                    match k.as_str() {
                        "iconsize" => a[1] = json!("small"),
                        "rankdir" => a[1] = json!("LR"),
                        "nodesep" => a[1] = json!("1."),
                        "inverted_cable_names" => a[1] = json!("c2 c5"),
                        _ => {}
                    }
                }
            })
        })?;
        let r = p.ctl(&format!("open {} --timeout=60", path.display()))?;
        ensure!(
            r.ok(),
            "{name}: the producer refused its retouched archive: {}",
            r.raw
        );
        save(p)?;
        path
    } else {
        path
    };
    let model = norm_snapshot(p)?;
    let sem = archive_semantics(&read_mar(&path)?, p)?;
    p.ok("close --no-save")?;
    Ok((path, model, sem))
}

// L1-20 — interoperability matrix (Phase 1 decision 3, both directions): every fixture is
// built by one backend and read by the other, then written back by the reader and read again
// by the writer. At each hop the model must be the same, and the reader's save must say the
// same thing as the writer's archive (documents, rc files, entries). Against the oracle alone
// both ends are the oracle: the case then proves that the comparison itself is stable.
fn l1_20(ctx: &mut Ctx) -> R {
    let octx = oracle_ctx_of(ctx);
    let ours = ctx.launch_default()?;
    let oracle = octx.launch_default()?;
    for (name, script, retouch) in interop_fixtures() {
        for (dir, (prod, cons)) in [
            ("backend→oracle", (&ours, &oracle)),
            ("oracle→backend", (&oracle, &ours)),
        ] {
            let tag = format!("{name} [{dir}]");
            let (path, model, sem) = produce(prod, &name, &script, retouch)?;
            // hop 1: the consumer reads the producer's archive
            let r = cons.ctl(&format!("open {} --timeout=60", path.display()))?;
            ensure!(r.ok(), "{tag}: the consumer refused the archive: {}", r.raw);
            compare(
                &format!("{tag}: model read by the consumer"),
                &model,
                &norm_snapshot(cons)?,
            )?;
            // hop 2: the consumer writes it back
            save(cons)?;
            let resaved = archive_semantics(&read_mar(&path)?, cons)?;
            compare(
                &format!("{tag}: archive re-written by the consumer"),
                &sem,
                &resaved,
            )?;
            cons.ok("close --no-save")?;
            // hop 3: the producer reads the consumer's archive
            let r = prod.ctl(&format!("open {} --timeout=60", path.display()))?;
            ensure!(
                r.ok(),
                "{tag}: the producer refused the consumer's archive: {}",
                r.raw
            );
            compare(
                &format!("{tag}: model read back by the producer"),
                &model,
                &norm_snapshot(prod)?,
            )?;
            prod.ok("close --no-save")?;
        }
    }
    Ok(())
}

// L1-21 — the GUI's positions: `<root>/netmodel/layout.json` goes through an open and a save
// untouched, on either backend; at the root level the project is refused (as any unexpected
// entry, L1-12). Added for Phase 4 (docs/FASE4-PLAN.md, B5).
const LAYOUT_BYTES: &str = "{\n  \"format\": \"marionnet-rs/layout\",\n  \"version\": 1,\n  \"nodes\": {\"s1\": {\"x\": 120.5, \"y\": 80}, \"h1\": {\"x\": 300, \"y\": 80}, \"ghost\": {\"x\": 1, \"y\": 2}},\n  \"labels\": {\"ports\": true, \"ip\": false}\n}\n";

fn l1_21(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let base = new_project(&s, "lay.mar")?;
    play(
        &s,
        "add switch s1\nadd hub h1\nconnect c1 s1:port1 h1:port1",
    )?;
    save(&s)?;
    s.ok("close --no-save")?;
    let scratch = s.dir.join("l121");
    std::fs::create_dir_all(&scratch)?;
    std::fs::write(scratch.join("layout.json"), LAYOUT_BYTES)?;
    let mk = |name: &str, script: &str| -> Result<PathBuf, Fault> {
        let p = mar_path(&s, name);
        let d = scratch.join(name.trim_end_matches(".mar"));
        std::fs::create_dir_all(&d)?;
        sh(&format!(
            "cd '{}' && tar -xzf '{}' && {script} && tar -czf '{}' $(ls -A)",
            d.display(),
            base.display(),
            p.display()
        ))?;
        chown_tree(&p, s.env());
        Ok(p)
    };
    let inside = mk("inside.mar", "cp ../layout.json lay/netmodel/layout.json")?;
    let at_root = mk("at-root.mar", "cp ../layout.json lay/layout.json")?;
    // inside netmodel/: kept byte for byte by an open and a save
    open_ok(&s, &inside)?;
    save(&s)?;
    let m = read_mar(&inside)?;
    let kept = m.file("netmodel/layout.json") == Some(LAYOUT_BYTES.as_bytes());
    ensure!(
        kept,
        "netmodel/layout.json was not kept byte for byte: {:?}",
        m.file("netmodel/layout.json").map(String::from_utf8_lossy)
    );
    let parsed = marionnet_core::layout::Layout::parse(LAYOUT_BYTES.as_bytes())
        .ok_or_else(|| Fault::Fail("the core does not read the layout".into()))?;
    ensure!(
        parsed.nodes.get("s1") == Some(&(120.5, 80.0)) && parsed.labels.ports,
        "the core reads the layout wrongly: {parsed:?}"
    );
    s.ok("close --no-save")?;
    // written by the GUI's own path (positions, view and labels through `marionnet_core::api`,
    // then the core's save): kept byte for byte too
    let gui = mar_path(&s, "gui.mar");
    std::fs::copy(&base, &gui)?;
    let written = {
        use marionnet_core::{api, layout};
        let mut st = marionnet_core::project::State::new(std::sync::Arc::new(
            marionnet_core::inventory::Inventory::default(),
        ));
        st.open_project(&gui);
        api::set_positions(
            &mut st,
            &[("s1".into(), 140.0, 90.0), ("h1".into(), 330.5, -12.25)],
        );
        api::set_view(
            &mut st,
            layout::View {
                zoom: 1.25,
                cx: 200.0,
                cy: 40.0,
            },
        );
        api::set_labels(
            &mut st,
            layout::Labels {
                ports: true,
                ip: true,
            },
        );
        st.save_project(None).map_err(|e| Fault::Fail(e.0))?;
        st.close();
        read_mar(&gui)?
            .file("netmodel/layout.json")
            .map(<[u8]>::to_vec)
            .ok_or_else(|| Fault::Fail("the core wrote no netmodel/layout.json".into()))?
    };
    crate::session::chown_tree(&gui, s.env());
    open_ok(&s, &gui)?;
    save(&s)?;
    let gui_kept = read_mar(&gui)?.file("netmodel/layout.json") == Some(written.as_slice());
    ensure!(
        gui_kept,
        "the layout written by the GUI's path was not kept byte for byte"
    );
    s.ok("close --no-save")?;
    // at the root level: refused
    let r = s.ctl(&format!("open {} --timeout=60", at_root.display()))?;
    let st = s.ok("status")?;
    let mut n = normalizer(&s);
    ctx.golden(
        "layout",
        &json!({
            "kept": kept,
            "gui_written_kept": gui_kept,
            "root_level": n.json(&json!({"open": r.json, "active_after": st.json["active"]})),
        }),
    )?;
    Ok(())
}

// L1-17 — property: random topologies (seeded) survive build → save → reopen.
fn l1_17(ctx: &mut Ctx) -> R {
    let seeds: Vec<u64> = (1..=12).collect();
    let s = ctx.launch_default()?;
    let mut goldens = serde_json::Map::new();
    for seed in seeds {
        let script = random_topology(seed);
        let p = new_project(&s, &format!("rand-{seed}.mar"))?;
        play(&s, &script)?;
        save(&s)?;
        let built = norm_snapshot(&s)?;
        s.ok("close --no-save")?;
        let r = s.ctl(&format!("open {} --timeout=60", p.display()))?;
        ensure!(r.ok(), "seed {seed}: reopen failed: {}", r.raw);
        let reopened = norm_snapshot(&s)?;
        if built != reopened {
            return fail(format!(
                "seed {seed}: model changed by save/open:\n{}",
                crate::suite::first_diff(
                    &serde_json::to_string_pretty(&built).unwrap(),
                    &serde_json::to_string_pretty(&reopened).unwrap()
                )
            ));
        }
        let m = read_mar(&p)?;
        let mut n = normalizer(&s);
        goldens.insert(
            format!("seed-{seed}"),
            json!({"script": script, "network": n.json(&m.json("netmodel/network.json")?)}),
        );
        s.ok("close --no-save")?;
    }
    ctx.golden("topologies", &Value::Object(goldens))?;
    Ok(())
}

/// Deterministic random topology (xorshift): nodes of every kind, then cables between free
/// ports, then a few field changes. Only legal commands are produced.
pub fn random_topology(seed: u64) -> String {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut rnd = |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    let mut lines = vec![];
    // (name, ports as user names)
    let mut ports: Vec<(String, Vec<String>)> = vec![];
    let n_nodes = 3 + rnd(6);
    for i in 0..n_nodes {
        match rnd(6) {
            0 => {
                let p = 1 + rnd(4);
                lines.push(format!("add machine m{i} --ports={p}"));
                ports.push((format!("m{i}"), (0..p).map(|k| format!("eth{k}")).collect()));
            }
            1 => {
                let p = 4 + rnd(3);
                lines.push(format!("add router r{i} --ports={p}"));
                ports.push((
                    format!("r{i}"),
                    (0..p).map(|k| format!("port{k}")).collect(),
                ));
            }
            2 => {
                let p = 4 + rnd(5);
                lines.push(format!("add switch s{i} --ports={p}"));
                ports.push((
                    format!("s{i}"),
                    (1..=p).map(|k| format!("port{k}")).collect(),
                ));
            }
            3 => {
                let p = 4 + rnd(4);
                lines.push(format!("add hub h{i} --ports={p}"));
                ports.push((
                    format!("h{i}"),
                    (1..=p).map(|k| format!("port{k}")).collect(),
                ));
            }
            4 => {
                lines.push(format!("add cloud k{i}"));
                ports.push((format!("k{i}"), vec!["port0".into(), "port1".into()]));
            }
            _ => {
                lines.push(format!("add world_gateway g{i}"));
                ports.push((
                    format!("g{i}"),
                    (1..=4).map(|k| format!("port{k}")).collect(),
                ));
            }
        }
    }
    let n_cables = rnd(2 * n_nodes);
    for c in 0..n_cables {
        let a = rnd(ports.len() as u64) as usize;
        let b = rnd(ports.len() as u64) as usize;
        if a == b || ports[a].1.is_empty() || ports[b].1.is_empty() {
            continue;
        }
        let ia = rnd(ports[a].1.len() as u64) as usize;
        let pa = ports[a].1.remove(ia);
        let ib = rnd(ports[b].1.len() as u64) as usize;
        let pb = ports[b].1.remove(ib);
        let cross = if rnd(3) == 0 { " --crossover" } else { "" };
        lines.push(format!(
            "connect c{c} {}:{pa} {}:{pb}{cross}",
            ports[a].0, ports[b].0
        ));
    }
    for (name, _) in ports.iter() {
        if rnd(3) == 0 {
            lines.push(format!("set {name} label L{}", rnd(1000)));
        }
    }
    lines.join("\n")
}

// L1-18 — the control-channel contract without processes: vocabulary, listings, refusals.
fn l1_18(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let base = s.work().display().to_string();
    let reqs: Vec<String> = vec![
        "help",
        "help add",
        "help nosuchverb",
        "status",
        "ls",
        "can",
        "frobnicate",
        "add machine m0",
        "new relative.mar",
        "new @W@/c.mar",
        "status",
        "add machine m1 --ports=2 --memory=256 --label=Hello",
        "add machine m1",
        "add machine m9 --ports=0",
        "add machine m9 --ports=9",
        "add router r9 --ports=3",
        "add router r1 --ports=17",
        "add router r1",
        "add switch s1 --ports=3",
        "add switch s1 --ports=17",
        "add switch s1",
        "add hub h1 --ports=8",
        "add hub h9 --ports=2",
        "add cloud cl --ports=3",
        "add cloud cl",
        "add world_gateway g1",
        "add world_bridge wb1",
        "add nat_bridge nb1",
        "add bogus x1",
        "add machine bad/name",
        "add machine",
        "add cable c1",
        "add machine m2 --memory=4096",
        "add machine m3 --distrib=nosuch",
        "connect c1 m1:eth0 h1:port1",
        "connect c2 m1:eth0 h1:port2",
        "connect c3 m1:eth9 h1:port2",
        "connect c4 m1:eth1 m1:eth1",
        "connect c5 m1:eth1 h1:port2 --crossover",
        "connect c1 r1:port0 s1:port1",
        "connect c6 r1:port0 nosuch:port1",
        "connect c7 r1:port0",
        "connect c8 r1:port0 s1:port1",
        "connect c9 s1:port2 h1:port3",
        "connect c10 s1:port3 h1:port4 --crossover",
        "get m1",
        "get m1 label",
        "get m1 nosuchfield",
        "get nosuch",
        "get c5",
        "set m1 memory abc",
        "set m1 memory 4096",
        "set m1 memory 512",
        "set m1 label Bonjour è ☃",
        "set m1 port_no 1",
        "set m1 port_no 3",
        "set s1 auto_mdix maybe",
        "set s1 auto_mdix true",
        "set c5 crossover false",
        "set g1 network_address 10.9.9.0",
        "set g1 network_address nonsense",
        "set nb1 ipv6_address fd00:1::1/64",
        "set nb1 ipv6_address nonsense",
        "rename m1 m2",
        "rename m2 h1",
        "rename c5 c55",
        "rename m2 bad/name",
        "ls",
        "ls --kind=machine",
        "ls --kind=cable",
        "ls --can=start",
        "ls --can=suspend",
        "can",
        "can c55",
        "can m2",
        "ifconfig m2",
        "ifconfig nosuch",
        "defects r1",
        "history",
        "documents",
        "ifconfig-set m2 eth0 ipv4-address 10.0.0.1/24",
        "ifconfig-set m2 eth0 ipv4-address bogus",
        "ifconfig-set m2 eth7 mtu 1400",
        "ifconfig-set m2 eth0 nosuchfield 1",
        "ifconfig-set m2 eth0 ipv4-address",
        "defects-set m2 eth0 inward loss 10",
        "defects-set m2 eth0 sideways loss 10",
        "defects-set c55 leftward delay 3",
        "defects-set c55 leftward loss 5",
        "defects-set c55 eth0 inward loss 5",
        "rc-get m2",
        "rc-set m2 hello --enable",
        "rc-get m2",
        "rc-set h1 x",
        "rc-set m2 --select",
        "log m2",
        "log m2 nosuchlog",
        "switch-info s1",
        "switch-info h1",
        "start nosuch",
        "stop m2",
        "suspend m2",
        "resume m2",
        "poweroff m2",
        "restart m2",
        "wait m2",
        "wait m2 --state=off --timeout=1",
        "wait-all --state=off --timeout=1",
        "notifications",
        "notifications --clear",
        "notifications",
        "del nosuch",
        "del c55",
        "del h1",
        "ls",
        "save-as relative.mar",
        "save-as @W@/sub/deeper/x.mar",
        "save",
        "close",
        "status",
        "close --no-save",
        "status",
        "open @W@/nosuch.mar",
        "open @W@/c.mar",
        "ls",
        "status",
        "close --no-save",
    ]
    .into_iter()
    .map(|l| l.replace("@W@", &base))
    .collect();
    // (the oracle says "saved" even without this folder, where nothing can be written)
    std::fs::create_dir_all(s.work().join("sub/deeper"))?;
    chown_tree(&s.work().join("sub"), s.env());
    let mut out = vec![];
    let mut n = normalizer(&s);
    for r in &reqs {
        let mut rep = s.ctl(r)?;
        crate::contract::strip_extension_verbs(&mut rep.json);
        out.push(n.json(&json!({"request": r, "reply": rep.json})));
    }
    ensure!(s.is_alive(), "the session died during the contract run");
    ctx.golden("contract", &Value::Array(out))?;
    Ok(())
}

// L1-19 — the persistence layer of marionnet-core against the oracle, both ways: an archive
// written by the producing backend is read by `marionnet_core::persist`, every document must
// decode to the same JSON, is rewritten with the core's own formatting and `tar` call, and the
// ORACLE must open the rewritten archive with exactly the same model. No golden: the rewritten
// files come from Rust, and goldens come from the oracle only.
fn l1_19(ctx: &mut Ctx) -> R {
    use marionnet_core::persist::mar::{self, Documents, ProjectPaths};
    let (s, base) = all_kinds(ctx, "base.mar")?;
    play(&s, "ifconfig-set m1 eth0 ipv4-address 10.3.0.1/24\nifconfig-set m1 eth1 ipv6-address fc00::1/64\ndefects-set c2 leftward loss 7\ndefects-set s1 port2 inward duplication 3")?;
    save(&s)?;
    s.ok("close --no-save")?;
    let scratch = s.dir.join("core");
    let (wd_in, wd_out) = (scratch.join("in"), scratch.join("out"));
    std::fs::create_dir_all(&wd_in)?;
    std::fs::create_dir_all(&wd_out)?;
    let root = mar::extract(&base, &wd_in)
        .map_err(|e| Fault::Fail(format!("core cannot unpack the oracle's archive: {e}")))?;
    let paths_in = ProjectPaths::new(&wd_in, &root);
    let docs = Documents::load(&paths_in)
        .map_err(|e| Fault::Fail(format!("core cannot read the oracle's documents: {e}")))?;
    // Rewrite: the whole project tree (rc files, hostfs…), with every document re-encoded.
    sh(&format!(
        "cp -a '{}' '{}'",
        paths_in.root.display(),
        wd_out.display()
    ))?;
    let paths_out = ProjectPaths::new(&wd_out, &root);
    docs.save(&paths_out).map_err(|e| Fault::Fail(e.0))?;
    let a = read_mar(&base)?;
    for (f, p) in [
        ("netmodel/network.json", paths_out.network()),
        ("netmodel/dotoptions.json", paths_out.dotoptions()),
        ("states/ifconfig.json", paths_out.ifconfig()),
        (
            "states/ifconfig-counters.json",
            paths_out.ifconfig_counters(),
        ),
        ("states/defects.json", paths_out.defects()),
        ("states/states-forest.json", paths_out.states_forest()),
        ("states/texts.json", paths_out.texts()),
    ] {
        let ours: Value = serde_json::from_slice(&std::fs::read(&p)?)?;
        ensure!(
            ours == a.json(f)?,
            "{f}: the core's rewrite is not the same JSON value"
        );
    }
    let rewritten = mar_path(&s, "rewritten.mar");
    mar::create(&rewritten, &wd_out, &root, &[]).map_err(|e| Fault::Fail(e.0))?;
    crate::session::chown_tree(&rewritten, s.env());
    // Consumer: always the oracle.
    let oracle_ctx = Ctx {
        env: ctx.env.clone(),
        backend: Backend::Oracle,
        mode: ctx.mode,
        case_id: ctx.case_id,
        golden_dir: ctx.golden_dir.clone(),
        notes: vec![],
        goldens_checked: 0,
        diverged: vec![],
    };
    let o = oracle_ctx.launch_default()?;
    open_ok(&o, &base)?;
    let reference = norm_snapshot(&o)?;
    o.ok("close --no-save")?;
    open_ok(&o, &rewritten)?;
    let reopened = norm_snapshot(&o)?;
    if reopened != reference {
        return fail(format!(
            "the oracle sees another model in the core's archive:\n{}",
            crate::suite::first_diff(
                &serde_json::to_string_pretty(&reference).unwrap(),
                &serde_json::to_string_pretty(&reopened).unwrap()
            )
        ));
    }
    save(&o)?;
    let b = read_mar(&rewritten)?;
    ensure!(
        b.version().as_deref() == Some("v3"),
        "the oracle did not keep v3"
    );
    Ok(())
}

pub static CASES: &[Case] = &[
    Case {
        id: "L1-00",
        level: Level::L1,
        title: "smoke: a session answers status",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: smoke,
    },
    Case {
        id: "L1-01",
        level: Level::L1,
        title: "JSON envelope: format, version, well-formedness",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l1_01,
    },
    Case {
        id: "L1-02",
        level: Level::L1,
        title: "xforest: attribute order and duplicate keys",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_02,
    },
    Case {
        id: "L1-03",
        level: Level::L1,
        title: "byte-safe strings: UTF-8 text and {b64} round trip",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_03,
    },
    Case {
        id: "L1-04",
        level: Level::L1,
        title: "formatting: byte-stable self round trip, foreign formatting accepted",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_04,
    },
    Case {
        id: "L1-05",
        level: Level::L1,
        title: "every component kind: attributes, defaults, unknown attributes",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l1_05,
    },
    Case {
        id: "L1-06",
        level: Level::L1,
        title: "router: Quagga services and rc files",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_06,
    },
    Case {
        id: "L1-07",
        level: Level::L1,
        title: "rc files: naming, content, orphan sweep",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_07,
    },
    Case {
        id: "L1-08",
        level: Level::L1,
        title: "dotoptions: foreign values honoured and re-serialized",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_08,
    },
    Case {
        id: "L1-09",
        level: Level::L1,
        title: "treeviews: ifconfig/defects/history through the channel, round trip",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l1_09,
    },
    Case {
        id: "L1-10",
        level: Level::L1,
        title: "ifconfig counters and MAC allocation",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_10,
    },
    Case {
        id: "L1-11",
        level: Level::L1,
        title: "tar container: root name, entries, exclusions",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_11,
    },
    Case {
        id: "L1-12",
        level: Level::L1,
        title: "refusals at opening: archive structure and version tag",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l1_12,
    },
    Case {
        id: "L1-13",
        level: Level::L1,
        title: "version detection with stray legacy files; legacy files dropped",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_13,
    },
    Case {
        id: "L1-14",
        level: Level::L1,
        title: "idempotence: open + save rewrites the same archive",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l1_14,
    },
    Case {
        id: "L1-15",
        level: Level::L1,
        title: "import adaptations: kernel, distrib, variant",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_15,
    },
    Case {
        id: "L1-16",
        level: Level::L1,
        title: "interoperability: archive of the backend opened by the oracle",
        needs: &[Need::Oracle],
        timeout: Duration::from_secs(240),
        run: l1_16,
    },
    Case {
        id: "L1-17",
        level: Level::L1,
        title: "property: 12 seeded random topologies survive save/open",
        needs: &[],
        timeout: Duration::from_secs(600),
        run: l1_17,
    },
    Case {
        id: "L1-19",
        level: Level::L1,
        title: "marionnet-core persistence: oracle archive → core rewrite → oracle reads the same model",
        needs: &[Need::Oracle],
        timeout: Duration::from_secs(240),
        run: l1_19,
    },
    Case {
        id: "L1-21",
        level: Level::L1,
        title: "GUI positions: netmodel/layout.json kept by open + save, refused at the root",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: l1_21,
    },
    Case {
        id: "L1-20",
        level: Level::L1,
        title: "interoperability matrix: 15 projects, both directions, three hops",
        needs: &[Need::Oracle],
        timeout: Duration::from_secs(900),
        run: l1_20,
    },
    Case {
        id: "L1-23",
        level: Level::L1,
        title: "projects before v3 (Marshal): converted warning, same model, saved as v3",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_23,
    },
    Case {
        id: "L1-24",
        level: Level::L1,
        title: "the address a new router has: environment and configuration file, IPv4 and IPv6",
        needs: &[],
        timeout: Duration::from_secs(400),
        run: l1_24,
    },
    Case {
        id: "L1-25",
        level: Level::L1,
        title: "what is taken for an IPv6 address: by a port, as its gateway, by a NAT bridge",
        needs: &[],
        timeout: Duration::from_secs(400),
        run: l1_25,
    },
    Case {
        id: "L1-26",
        level: Level::L1,
        title: "what is taken for an IPv4 address, a MAC, an MTU, a defect, a machine's memory",
        needs: &[],
        timeout: Duration::from_secs(400),
        run: l1_26,
    },
    Case {
        id: "L1-27",
        level: Level::L1,
        title: "a project that was not loaded, one that cannot be written: not said to be saved",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l1_27,
    },
    Case {
        id: "L1-28",
        level: Level::L1,
        title: "a table of the project that cannot be read: the rest opens, and it is said",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l1_28,
    },
    Case {
        id: "L1-29",
        level: Level::L1,
        title: "a temporary folder that cannot be used: the project is unpacked in the next one",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l1_29,
    },
    Case {
        id: "L1-30",
        level: Level::L1,
        title: "what is said at the start: to root, and of an image with another date than its own",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: l1_30,
    },
    Case {
        id: "L1-18",
        level: Level::L1,
        title: "control-channel contract without processes (~130 requests)",
        needs: &[],
        timeout: Duration::from_secs(400),
        run: l1_18,
    },
];

// L1-23 — projects in the formats before v3 (`Marshal` files, fixtures/legacy): opened with
// the warning that they will be converted, read into the same model as the oracle reads
// (components and their fields, startup scripts, interfaces, defects, history, documents),
// saved as v3 without the old files. Added for Phase 5 (docs/FASE5-PLAN.md, step 5.6).
const LEGACY_FIXTURES: &[&str] = &["v2-empty", "v2-lab", "v2-history"];

fn l1_23(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let dir = crate::env::harness_dir().join("fixtures/legacy");
    for name in LEGACY_FIXTURES {
        let p = mar_path(&s, &format!("{name}.mar"));
        std::fs::copy(dir.join(format!("{name}.mar")), &p)?;
        chown_tree(&p, s.env());
        let r = open_ok(&s, &p)?;
        ctx.golden(
            &format!("{name}-open"),
            &normalizer(&s).json(&json!({"reply": r.json})),
        )?;
        let ls = s.ok("ls")?;
        ctx.golden(&format!("{name}-ls"), &normalizer(&s).json(&ls.json))?;
        let nodes: Vec<String> = ls.json["nodes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|n| n["name"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let mut fields = vec![];
        for n in &nodes {
            fields.push(nreply(&s, &format!("get {n}"))?);
            fields.push(nreply(&s, &format!("rc-get {n}"))?);
        }
        ctx.golden(&format!("{name}-components"), &Value::Array(fields))?;
        let mut tables = vec![];
        for v in ["ifconfig", "defects", "history", "documents", "status"] {
            tables.push(nreply(&s, v)?);
        }
        ctx.golden(&format!("{name}-tables"), &Value::Array(tables))?;
        // saved: v3, and none of the Marshal files left
        let v3 = mar_path(&s, &format!("{name}-v3.mar"));
        s.ok(&format!("save-as {}", v3.display()))?;
        s.ok("close --no-save")?;
        let m = read_mar(&v3)?;
        ensure!(
            m.version().as_deref() == Some("v3"),
            "{name} saved as {:?}",
            m.version()
        );
        let mut listing: Vec<String> = m
            .listing()
            .into_iter()
            .filter(|f| !f.ends_with(".cow") && !f.starts_with("hostfs/"))
            .collect();
        listing.sort();
        let listing = normalizer(&s).json(&json!(listing));
        ctx.golden(&format!("{name}-saved-files"), &listing)?;
    }
    Ok(())
}

fn smoke(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let r = s.ok("status")?;
    ensure!(r.get("pid").is_some(), "status has no pid: {}", r.raw);
    ctx.golden("status", &normalizer(&s).json(&r.json))?;
    Ok(())
}

// L1-24 — the address of port 0 of a new router: from the environment, else from the user's
// configuration file, by IPv4 and by IPv6; written the canonical way, and what is no address
// with its prefix counts for nothing.
fn l1_24(ctx: &mut Ctx) -> R {
    const V4: &str = "MARIONNET_ROUTER_PORT0_DEFAULT_IPV4_CONFIG";
    const V6: &str = "MARIONNET_ROUTER_PORT0_DEFAULT_IPV6_CONFIG";
    let file = format!("# mine\n{V4}=10.20.30.40/16\n{V6}=\"2001:db8:0:1::9/64\"\n");
    let settings = [
        ("none", None, vec![]),
        (
            "environment",
            None,
            vec![(V4, "10.1.2.3/8"), (V6, "2001:DB8:0:0:0::0a/48")],
        ),
        ("file", Some(file.clone()), vec![]),
        (
            "environment-first",
            Some(file),
            vec![(V6, "fd00:0:0:7::1/64")],
        ),
        (
            "not-addresses",
            None,
            vec![(V4, "10.1.2.300/8"), (V6, "2001:db8::1::2/64")],
        ),
        (
            "no-prefix",
            None,
            vec![(V4, "10.1.2.3"), (V6, "2001:db8::1")],
        ),
    ];
    let mut seen = serde_json::Map::new();
    for (what, user_conf, environment) in settings {
        let s = ctx.launch(&LaunchOpts {
            user_conf,
            extra_env: environment
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..LaunchOpts::default()
        })?;
        new_project(&s, "port0.mar")?;
        play(&s, "add router r1\nadd machine m1")?;
        let rows = s.ok("ifconfig")?.json["rows"].clone();
        let of = |name: &str| {
            let row = rows
                .as_array()?
                .iter()
                .find(|r| r["fields"]["Name"] == name)?;
            let port = &row["children"][0]["fields"];
            Some(json!({"IPv4": port["IPv4 address"], "IPv6": port["IPv6 address"]}))
        };
        seen.insert(what.into(), json!({"r1": of("r1"), "m1": of("m1")}));
    }
    ctx.golden("port0", &Value::Object(seen))
}

// L1-25 — a hundred texts, right and wrong, written for an IPv6 address: which are taken by a
// port (with the length of its network, or without), as its gateway and by a NAT bridge, and
// what is kept. The original's rule is its own: `2001:db8:1:10/64`, a "::" forgotten, is taken.
const IPV6_TEXTS: &str = "\
2001:db8:1::10/64
2001:DB8:1::10/64
2001:0db8:0001:0000:0000:0000:0000:0010/64
2001:db8:1:2:3:4:5:6/64
2001:db8:1:2:3:4:5:6:7/64
2001:db8:1:10/64
2001:db8/64
2001:db8:1::10
2001:db8::1::2/64
2001:db8:::1/64
2001:db8::1/128
2001:db8::1/129
2001:db8::1/0
2001:db8::1/-1
2001:db8::1/+64
2001:db8::1/064
2001:db8::1/0x40
2001:db8::1/0b11
2001:db8::1/1_0
2001:db8::1/
2001:db8::1/64x
2001:db8::1/64/64
2001:db8::1/64 eth0
2001:db8::1 /64
2001:db8::1 eth0
2001:db8::g/64
2001:db8::12345/64
2001:db8::1%eth0/64
[2001:db8::1]/64
2001:db8:0:0:1:0:0:1/64
1:0:0:2:0:0:0:3/64
1:0:0:2:0:0:3:4/64
1:2:3:4:5:6:7:0/64
1:2:3:4:5:6:7:8
1:2:3:4:5:6:7::/64
1:2:3:4:5:6:7:8::/64
1:2:3:4::5:6:7:8/64
1:2:3::4:5:6:7:8:9/64
1::3:4:5:6:7:8/64
1::/64
1_0::2/64
0x1::2/64
1::0x2/64
+1::2/64
-1::2/64
::2:3:4:5:6:7:8/64
::1/64
::1/128
::1
::/0
::
:::
:::/64
::::/64
:
:/64
/
/64
0::1/64
0:0:0:0::1/64
0:0:0:0:0:0:0:0/0
0:0:0:0:0:0:0:1/64
0000::0001/64
fe80::1
fe80::1/64
fe80::1%eth0
fe7f::1/64
febf::1/64
fec0::1/64
ff02::1/64
FD00::1/64
fd00:1::1/64
fd00:1::1/48
fd00:1::2/64
fd00:1:0:0:0:0:0:1/64
fd00:0:0:7::1/64
fd00:0:0:7:0::1/64
fc00::1/64
fc00::ff
::ffff:192.168.0.1/96
::192.168.0.1/96
::a.b/64
1_50::2/64
1_500::2/64
1__0::2/64
fd00:1::1 /64
fd00:1::1/0O100
10.0.0.1/24
10.0.0.1
bogus
none";

fn l1_25(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    new_project(&s, "ipv6.mar")?;
    play(&s, "add machine m1\nadd nat_bridge nb1")?;
    let port = |column: &str| -> Result<Value, Fault> {
        Ok(s.ok("ifconfig m1")?.json["rows"][0]["children"][0]["fields"][column].clone())
    };
    let mut seen = serde_json::Map::new();
    for text in IPV6_TEXTS.lines() {
        let mut by = vec![];
        for (field, column) in [
            ("ipv6-address", "IPv6 address"),
            ("ipv6-gateway", "IPv6 gateway"),
        ] {
            let r = s.ctl(&format!("ifconfig-set m1 eth0 {field} {text}"))?;
            if r.ok() {
                by.push(format!("{field}: {}", port(column)?));
            } else {
                ensure!(
                    r.error() == Some("constraint_violated"),
                    "{field} {text}: {}",
                    r.raw
                );
            }
        }
        let r = s.ctl(&format!("set nb1 ipv6_address {text}"))?;
        if r.ok() {
            let kept = s.ok("get nb1 ipv6_address")?.json["fields"]["ipv6_address"].clone();
            by.push(format!("NAT bridge: {kept}"));
        } else {
            ensure!(r.error() == Some("bad_argument"), "nb1 {text}: {}", r.raw);
        }
        seen.insert(text.into(), json!(by.join(", ")));
    }
    ctx.golden("taken", &Value::Object(seen))
}

// L1-26 — the same for the other columns and for the numbers: the original reads most of them
// with `Scanf`, which has its own idea of a number (`0x1f`, `1_0`, `.5`, what follows ignored).
const OTHER_TEXTS: &str = "\
0
.5
5.
.
+5
-5
1e1
1e
1_0.5
1._5
_1
8
99.5
100
100.5
100000
100001
1e6
nan
0x10
0x1.8
0b11
0B11
0o17
0O17
0u5
00005
12abc
5%
5 6
1024
1025
1521
1522
99999999999999999999
10.0.0.1/24
10.0.0.1
10.0.0.1/0
10.0.0.1/33
10.0.0.1/-1
10.0.0.1/+24
10.0.0.1/2_4
10.0.0.1/0O30
10.0.0.1/255.255.255.0
10.0.0.1 /24
10.0.0.1/ 24
10. 0.0.1/24
10.0.0.1/24 x
10.0.0.1:80
10.0.0/24
10.0.0.1.1/24
010.0.0.1/0x18
0x0a.0b1.0o7.1_0/24
0O7.0.0.1/24
256.0.0.1/24
0.0.0.0
224.0.0.1/4
a.b.c.d/24
02:04:06:00:00:01
FF:ff:Aa:00:00:01
02:04:06:00:00:01 x
02:04:06:00:00:0g
02:04:06:00:00:g1
02:04:06:00:00:1
02:04:06:00:00:001
02:04:06:00:00
2:4:6:0:0:1
2_:04:06:00:00:01
_2:04:06:00:00:01
+2:04:06:00:00:01
02-04-06-00-00-01
bogus";

fn l1_26(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    new_project(&s, "numbers.mar")?;
    play(&s, "add machine m1")?;
    let mut seen = serde_json::Map::new();
    for text in OTHER_TEXTS.lines() {
        let mut by = vec![];
        for (command, field) in [
            ("ifconfig-set m1 eth0", "ipv4-address"),
            ("ifconfig-set m1 eth0", "ipv4-gateway"),
            ("ifconfig-set m1 eth0", "mac-address"),
            ("ifconfig-set m1 eth0", "mtu"),
            ("defects-set m1 eth0 inward", "loss"),
            ("defects-set m1 eth0 inward", "duplication"),
            ("defects-set m1 eth0 inward", "flipped-bits"),
            ("defects-set m1 eth0 inward", "minimum-delay-ms"),
            ("defects-set m1 eth0 inward", "maximum-delay-ms"),
            ("set m1", "memory"),
            ("set m1", "console_no"),
        ] {
            let r = s.ctl(&format!("{command} {field} {text}"))?;
            if r.ok() {
                by.push(field);
            } else {
                let known = matches!(r.error(), Some("constraint_violated" | "bad_argument"));
                ensure!(known, "{command} {field} {text}: {}", r.raw);
            }
        }
        seen.insert(text.into(), json!(by.join(", ")));
    }
    ctx.golden("taken", &Value::Object(seen))?;
    // what was written last, or put right by another column, is what is there
    let rows =
        |v: &str| -> Result<Value, Fault> { Ok(s.ok(v)?.json["rows"][0]["children"][0].clone()) };
    let (mut card, defects) = (rows("ifconfig m1")?, rows("defects m1")?);
    let memory = s.ok("get m1 memory")?.json["fields"]["memory"].clone();
    ctx.golden(
        "kept",
        &json!({"card": card["fields"].take(), "defects": defects["children"][0]["fields"], "memory": memory}),
    )
}

// L1-27 — what cannot be kept is not said to be kept. A project that was not loaded, because
// its file is cut short, is not saved, with its name or another; the port takes no component in
// it either. One that can be read and not written stays to be saved (the original says that it
// is saved).
fn l1_27(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("close --no-save")?;
    let whole = std::fs::read(&base)?;
    let half = &whole[..whole.len() / 2];
    let (cut, other) = (mar_path(&s, "cut.mar"), mar_path(&s, "other.mar"));
    std::fs::write(&cut, half)?;
    chown_tree(&cut, s.env());
    let mut told = vec![];
    for line in [
        &format!("open {}", cut.display()),
        "save",
        &format!("save-as {}", other.display()),
        "status",
    ] {
        let mut r = nreply(&s, line)?;
        // (of an error inside the original, the text is a line number of its own)
        if line.starts_with("save") {
            r["reply"]["detail"].take();
        }
        told.push(r);
    }
    ctx.golden("not-loaded", &Value::Array(told))?;
    if !matches!(ctx.backend, Backend::Oracle) {
        let r = s.ctl("add switch S9")?;
        ensure!(!r.ok(), "a switch in no project: {}", r.raw);
    }
    ensure!(!other.exists(), "a project that was not loaded was written");
    ensure!(
        std::fs::read(&cut)? == half,
        "the file cut short was changed"
    );
    let _ = s.ctl("close --no-save");

    // the folder of somebody else
    let lab = s.work().join("shelf/lab.mar");
    std::fs::create_dir(s.work().join("shelf"))?;
    std::fs::write(&lab, &whole)?;
    open_ok(&s, &lab)?;
    s.ok("add switch S9")?;
    let saved = s.ctl("save")?;
    if !matches!(ctx.backend, Backend::Oracle) {
        let after = s.ok("status")?;
        ensure!(
            !saved.ok()
                && saved.raw.contains("Permission denied")
                && after.json["saved"] == json!(false),
            "{} then {}",
            saved.raw,
            after.raw
        );
        ensure!(!s.ctl("close")?.ok(), "closed, with changes that are lost");
    }
    ensure!(std::fs::read(&lab)? == whole, "a file of somebody else");
    Ok(())
}

// L1-28 — a project one of whose tables cannot be read opens with the others, and the rows of
// that one are as if new. The port says which one, and that to save the project is to lose it
// for good (the original says it of the interfaces only, and only when their file is not there).
fn l1_28(ctx: &mut Ctx) -> R {
    let (s, base) = all_kinds(ctx, "base.mar")?;
    s.ok("close --no-save")?;
    let mut opened = serde_json::Map::new();
    for (file, table, what) in [
        ("ifconfig", "ifconfig", "the settings of the interfaces"),
        ("defects", "defects", "the defects of the cables"),
        (
            "states-forest",
            "history",
            "the saved disks of the machines",
        ),
        ("texts", "documents", "the documents"),
    ] {
        for how in ["gone", "broken"] {
            let p = mar_path(&s, &format!("{how}-{file}.mar"));
            rewrite_mar(&s, &base, &p, |root| {
                let f = root.join(format!("states/{file}.json"));
                if how == "gone" {
                    std::fs::remove_file(&f)?;
                } else {
                    let half = std::fs::metadata(&f)?.len() / 2;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(&f)?
                        .set_len(half)?;
                }
                Ok(())
            })?;
            s.ok("notifications --clear")?;
            open_ok(&s, &p)?;
            let nodes = s.ok("status")?.json["nodes"].clone();
            let rows = |t: &str| -> Result<usize, Fault> {
                let r = s.ok(t)?.json["rows"].as_array().map_or(0, Vec::len);
                Ok(r)
            };
            opened.insert(
                format!("{file} {how}"),
                json!({"nodes": nodes, "rows": rows(table)?}),
            );
            let told = s.ok("notifications")?.raw;
            if !matches!(ctx.backend, Backend::Oracle) {
                let title = "Part of the project could not be read";
                ensure!(
                    told.contains(title) && told.contains(what),
                    "{how} {file}: {told}"
                );
            }
            s.ok("close --no-save")?;
        }
    }
    ctx.golden("opened", &Value::Object(opened))
}

// L1-29 — the temporary folder of the settings is not there, belongs to somebody else, is a file:
// the project is unpacked in the next one ($TMPDIR, then /tmp), and works. The port says which
// folder it did not use and why, once for each, however many settings name it. Nor does it use one
// where no machine could start, for the name that it has (the original does, and none starts).
fn l1_29(ctx: &mut Ctx) -> R {
    let absent = "there is no such folder";
    let refused =
        |c: &str| format!("there is {c} in its path, which the virtual networks do not take");
    let names = (ctx.env.scratch).join(format!("names-{}", std::process::id()));
    let mut chosen: Vec<(String, String, bool)> = [
        ("/nowhere/at-all", absent, false),
        ("/usr", "it is not writable", false),
        ("/etc/passwd", absent, false),
        ("/usr", "it is not writable", true),
    ]
    .map(|(folder, why, both)| (folder.into(), why.into(), both))
    .to_vec();
    if !matches!(ctx.backend, Backend::Oracle) {
        for (name, what) in [
            ("New folder", "a space"),
            ("Universit\u{e0}", "&quot;\u{e0}&quot;"),
        ] {
            let folder = names.join(name);
            std::fs::create_dir_all(&folder)?;
            sh(&format!("chmod 1777 '{}'", folder.display()))?;
            chosen.push((folder.display().to_string(), refused(what), false));
        }
    }
    for (chosen, why, both) in chosen {
        let mut o = LaunchOpts::default();
        for var in ["MARIONNET_TMPDIR", "TMPDIR"] {
            if both || var == "MARIONNET_TMPDIR" {
                o.extra_env.push((var.into(), chosen.clone()));
            }
        }
        let s = ctx.launch(&o)?;
        let lab = new_project(&s, "lab.mar")?;
        play(&s, "add hub h1\nsave")?;
        let saved = read_mar(&lab)?.text("netmodel/network.json");
        ensure!(
            saved.is_some_and(|t| t.contains("\"h1\"")),
            "{chosen}: the project was not saved"
        );
        let own = s.dir.join("tmp");
        let mut there = std::fs::read_dir(&own)?.flatten();
        let unpacked = there.any(|e| e.file_name().to_string_lossy().starts_with("marionnet-"));
        ensure!(unpacked != both, "{chosen}: not where it had to be");
        if !matches!(ctx.backend, Backend::Oracle) {
            let told = s.ok("notifications")?.json["notifications"].clone();
            let bodies: Vec<&str> = (told.as_array().into_iter().flatten())
                .filter(|n| n["title"] == "Another temporary folder is used")
                .filter_map(|n| n["body"].as_str())
                .collect();
            let used = if both { Path::new("/tmp") } else { &own };
            let expected = format!(
                "{chosen}: {why}\n\nThe project is unpacked in {} instead.",
                used.display()
            );
            ensure!(bodies == [expected.as_str()], "{chosen}: {told}");
        }
        s.ok("close")?;
    }
    let _ = std::fs::remove_dir_all(&names);
    Ok(())
}

// L1-30 — started by root: it says that it should not be, once, and works. Nobody else is told.
// Of an image whose file has not the date of the published one (copied without it, say), which
// the kernels want: the command that gives it back.
fn l1_30(ctx: &mut Ctx) -> R {
    for as_root in [true, false] {
        let s = ctx.launch(&LaunchOpts {
            as_root,
            ..Default::default()
        })?;
        let lab = new_project(&s, "lab.mar")?;
        play(&s, "add hub h1\nsave")?;
        let saved = read_mar(&lab)?.text("netmodel/network.json");
        ensure!(
            saved.is_some_and(|t| t.contains("\"h1\"")),
            "the project was not saved"
        );
        let all = s.ok("notifications")?.json["notifications"].clone();
        let told: Vec<_> = (all.as_array().into_iter().flatten())
            .map(|n| (&n["kind"], &n["title"], &n["body"]))
            .collect();
        let expected = (
            &json!("warning"),
            &json!("You should not be root!"),
            &json!(
                "Marionnet is running with UID 0; this is bad from a security point of view... \
                 Continuing anyway."
            ),
        );
        let right = if as_root {
            told == [expected]
        } else {
            told.is_empty()
        };
        ensure!(right, "started by root: {as_root}; it is told {all}");
        s.ok("close")?;
    }

    // the images that there are, but one
    let at = (ctx.env.scratch).join(format!("dates-{}", std::process::id()));
    std::fs::create_dir_all(&at)?;
    let copied = at.join("machine-debian-wheezy-08367");
    sh(&format!(
        "ln -s '{}/filesystems/'* '{}' && rm -f '{2}' && echo an image > '{2}' && \
         touch -d @1500000000 '{2}' && chmod -R a+rX '{1}'",
        ctx.env.images.display(),
        at.display(),
        copied.display()
    ))?;
    let mut o = LaunchOpts::default();
    let folder = at.display().to_string();
    o.extra_env
        .push(("MARIONNET_FILESYSTEMS_PATH".into(), folder));
    let s = ctx.launch(&o)?;
    let all = s.ok("notifications")?.json["notifications"].clone();
    let told: Vec<_> = (all.as_array().into_iter().flatten())
        .map(|n| {
            // (for whom owns the file, `sudo` is not needed)
            let body = n["body"].as_str().unwrap_or_default();
            let body = body.replace("sudo touch", "touch");
            (n["kind"].clone(), n["title"].clone(), body)
        })
        .collect();
    let expected = (
        json!("warning"),
        json!("Modification time (MTIME) inconsistency"),
        format!(
            "The filesystem `machine-debian-wheezy-08367' has the mtime 1500000000, but the \
             expected value was 1404061349.\nPlease run the command:\n\n<tt><small>touch -d \
             @1404061349 {}</small></tt>\n\nin order to fix this inconsistency. Otherwise, \
             machines or routers with this filesystem defined in a project created elsewhere \
             can not be restarted.",
            copied.display()
        ),
    );
    ensure!(told == [expected], "an image with another date: {all}");
    Ok(std::fs::remove_dir_all(&at)?)
}
