// `.mrn` batch scripts: one control-channel command per line, `#` comments, blank lines.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The format is the one `mrnctl -f` plays (oracle: bin/scripts/marionnet-ctl.sh, run_batch).
// Two harness-only conveniences: `@VAR@` placeholders substituted from a map (absolute paths
// of the session), and nothing else — a fixture must stay playable by `mrnctl -f` once
// substituted.

use std::collections::BTreeMap;

pub fn parse(script: &str) -> Vec<String> {
    script
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

pub fn substitute(script: &str, vars: &BTreeMap<String, String>) -> String {
    let mut s = script.to_string();
    for (k, v) in vars {
        s = s.replace(&format!("@{k}@"), v);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_comments_and_blanks() {
        let s = "# c\n\nnew /tmp/a.mar --no-save\n  add hub h1 --ports=4  \n#x\n";
        assert_eq!(
            parse(s),
            vec!["new /tmp/a.mar --no-save", "add hub h1 --ports=4"]
        );
    }
    #[test]
    fn substitutes() {
        let mut m = BTreeMap::new();
        m.insert("WORK".to_string(), "/w".to_string());
        assert_eq!(substitute("new @WORK@/a.mar", &m), "new /w/a.mar");
    }
}
