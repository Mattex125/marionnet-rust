// A save that cannot be written: a full disk, a folder that is not there, a file that `tar`
// cannot read. The project is still there, and nobody is told that it is saved.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

/// The `tar` of a computer in trouble: `$TROUBLE` says which.
const TAR: &str = r#"#!/bin/sh
PATH=$REAL_PATH
case "$1 $(cat "$TROUBLE")" in
  "-cSvzf full disk")
    echo "half an archive" > "$2"
    echo "tar: $2: Wrote only 4096 of 10240 bytes" >&2
    echo "tar: Error is not recoverable: exiting now" >&2
    exit 2 ;;
  "-cSvzf room for one only")
    for other in "$2".*; do [ ! -e "$other" ] || { echo "tar: No space left" >&2; exit 2; }; done ;;
  "-cSvzf unreadable file")
    tar "$@"
    echo "tar: lab/hostfs/m1/secret: Cannot open: Permission denied" >&2
    exit 2 ;;
esac
exec tar "$@"
"#;

#[test]
fn a_failed_save_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let [programs, trouble, mar, copy] =
        ["bin", "trouble", "lab.mar", "copy.mar"].map(|n| dir.path().join(n));
    std::fs::create_dir(&programs).unwrap();
    let tar = programs.join("tar");
    std::fs::write(&tar, TAR).unwrap();
    std::fs::set_permissions(&tar, PermissionsExt::from_mode(0o755)).unwrap();
    let path = std::env::var("PATH").unwrap();
    std::env::set_var("REAL_PATH", &path);
    std::env::set_var("PATH", format!("{}:{path}", programs.display()));
    std::env::set_var("TROUBLE", &trouble);
    std::env::set_var("MARIONNET_TMPDIR", dir.path());
    let now = |what: &str| std::fs::write(&trouble, what).unwrap();
    let files = || -> Vec<String> {
        let all = std::fs::read_dir(dir.path()).unwrap().flatten();
        let names = all.map(|e| e.file_name().into_string().unwrap());
        let mut v: Vec<String> = names.filter(|n| n.contains(".mar")).collect();
        v.sort();
        v
    };
    let server = Server::new(State::new(Arc::new(Inventory::default()))).unwrap();
    let ask = |line: &str| -> Value { server.dispatch(line).0.to_value() };
    let done = |line: &str| {
        let r = ask(line);
        assert_eq!(r["ok"], true, "{line}: {r}");
        r
    };
    let refused = |line: &str, why: &str| {
        let r = ask(line);
        let detail = r["detail"].as_str().unwrap_or_default();
        assert!(r["ok"] == false && detail.contains(why), "{line}: {r}");
    };
    let project = || {
        let s = done("status");
        json!([
            s["file"],
            s["saved"],
            done("ls")["nodes"].as_array().map(Vec::len)
        ])
    };

    now("");
    done(&format!("new {}", mar.display()));
    done("add hub h1");
    done("save");
    let first = std::fs::read(&mar).unwrap();
    std::fs::set_permissions(&mar, PermissionsExt::from_mode(0o640)).unwrap();

    now("full disk");
    done("add hub h2");
    let unsaved = json!([mar, false, 2]);
    refused("save", "lab.mar cannot be written (Wrote only ");
    refused("save", "Wrote only 4096 of 10240 bytes)");
    refused("close --save", "nothing was closed");
    refused("new /tmp/never.mar --save", "nothing was closed");
    refused(&format!("save-as {}", copy.display()), "copy.mar cannot");
    assert_eq!(server.copy_to(&copy).to_value()["ok"], false);
    assert_eq!(project(), unsaved);
    assert!(
        std::fs::read(&mar).unwrap() == first,
        "the last save is not what it was"
    );
    assert_eq!(files(), ["lab.mar"]);

    now("room for one only");
    done("save");
    assert_eq!(project(), json!([mar, true, 2]));
    assert_eq!(files(), ["lab.mar"]);
    done("set h2 label again");

    now("");
    let nowhere = dir.path().join("nowhere/lab.mar");
    refused(&format!("save-as {}", nowhere.display()), "No such file");
    assert_eq!(project(), unsaved);

    now("unreadable file");
    let r = done("save");
    let told = r["notifications"][0]["body"].as_str().unwrap_or_default();
    assert!(told.contains("hostfs/m1/secret"), "{r}");
    assert_eq!(project(), json!([mar, true, 2]));
    let mode = std::fs::metadata(&mar).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
    assert_eq!(server.copy_to(&copy).to_value()["ok"], true);
    assert_eq!(files(), ["copy.mar", "lab.mar"]);

    now("");
    done("close");
    for f in [&copy, &mar] {
        done(&format!("open {}", f.display()));
        assert_eq!(project(), json!([f, true, 2]));
        done("close");
    }
}
