// kathara_dump LAB_DIR [--force-lab]: the canonical JSON of marionnet-core's Kathará reader,
// the Rust side of what crates/oracle-harness/kathara/dump_model.py prints (K1).
// kathara_dump --batch < LIST: one `DIR[<TAB>--force-lab]` per line in, one JSON per line out.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use std::io::BufRead;

fn dump(dir: &str, force: bool) -> serde_json::Value {
    let out = marionnet_core::kathara::load(std::path::Path::new(dir), force);
    marionnet_core::kathara::canonical(&out)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--batch"] {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let mut parts = line.split('\t');
            let dir = parts.next().unwrap();
            let force = parts.any(|f| f == "--force-lab");
            println!("{}", serde_json::to_string(&dump(dir, force)).unwrap());
        }
        return;
    }
    let force = args.iter().any(|a| a == "--force-lab");
    println!(
        "{}",
        serde_json::to_string_pretty(&dump(&args[0], force)).unwrap()
    );
}
