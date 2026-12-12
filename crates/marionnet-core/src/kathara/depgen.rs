// Kathará's boot order from lab.dep (its trdparty/depgen module), transcribed with Python's
// dict semantics: a dict keeps its keys in first-insertion order, and assigning an existing
// key leaves it where it was. The order of the devices in a level comes from there.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

/// An insertion-ordered map, as a Python dict.
#[derive(Debug, Clone)]
pub struct Dict<V>(pub Vec<(String, V)>);

impl<V> Default for Dict<V> {
    fn default() -> Self {
        Dict(vec![])
    }
}

impl<V: Clone> Dict<V> {
    pub fn get(&self, k: &str) -> Option<&V> {
        self.0.iter().find(|(x, _)| x == k).map(|(_, v)| v)
    }
    fn get_mut(&mut self, k: &str) -> Option<&mut V> {
        self.0.iter_mut().find(|(x, _)| x == k).map(|(_, v)| v)
    }
    /// `d[k] = v`
    pub fn set(&mut self, k: &str, v: V) {
        match self.get_mut(k) {
            Some(x) => *x = v,
            None => self.0.push((k.to_string(), v)),
        }
    }
    fn setdefault(&mut self, k: &str, v: V) {
        if self.get(k).is_none() {
            self.0.push((k.to_string(), v));
        }
    }
}

/// `has_loop(depdict)`.
pub fn has_loop(dep: &Dict<Vec<String>>) -> bool {
    fn from(dep: &Dict<Vec<String>>, mut seen: Vec<String>, val: &str) -> bool {
        if seen.iter().any(|s| s == val) {
            return true;
        }
        seen.push(val.to_string());
        let deps = dep.get(val).cloned().unwrap_or_default();
        deps.iter().any(|d| from(dep, seen.clone(), d))
    }
    dep.0
        .iter()
        .any(|(_, v)| v.iter().any(|val| from(dep, vec![], val)))
}

/// `_invert` of a dict of lists.
fn invert_lists(d: &Dict<Vec<String>>) -> Dict<Vec<String>> {
    let mut i: Dict<Vec<String>> = Dict::default();
    for (k, v) in &d.0 {
        for dep in v {
            let mut l = i.get(dep).cloned().unwrap_or_default();
            l.push(k.clone());
            i.set(dep, l);
        }
    }
    i
}

/// `_order(idepdict, val, level)`.
fn order_from(idep: &Dict<Vec<String>>, val: &str, level: u64) -> Dict<u64> {
    let mut results: Dict<u64> = Dict::default();
    results.set(val, level);
    match idep.get(val) {
        None => results,
        Some(deps) if deps.is_empty() => results,
        Some(deps) => {
            for dep in deps.clone() {
                let d = order_from(idep, &dep, level + 1);
                for (dk, dv) in d.0 {
                    if dv > results.get(&dk).copied().unwrap_or(0) {
                        results.set(&dk, dv);
                    }
                }
            }
            results
        }
    }
}

/// `_order(idepdict)`.
fn order(idep: &Dict<Vec<String>>) -> Dict<u64> {
    let mut results: Dict<u64> = Dict::default();
    for (k, v) in &idep.0 {
        for dep in v {
            results.setdefault(k, 0);
            let d = order_from(idep, dep, 1);
            for (dk, dv) in d.0 {
                if dv > results.get(&dk).copied().unwrap_or(0) {
                    results.set(&dk, dv);
                }
            }
        }
    }
    results
}

/// `flatten(depdict)`: the devices, level by level.
pub fn flatten(dep: &Dict<Vec<String>>) -> Vec<String> {
    let ord = order(&invert_lists(dep));
    // `_invert` of a dict of ints: level -> names, in the order the names were inserted
    let mut levels: Dict<Vec<String>> = Dict::default();
    for (k, lv) in &ord.0 {
        let key = lv.to_string();
        let mut l = levels.get(&key).cloned().unwrap_or_default();
        l.push(k.clone());
        levels.set(&key, l);
    }
    let mut keys: Vec<u64> = ord.0.iter().map(|(_, v)| *v).collect();
    keys.sort_unstable();
    keys.dedup();
    keys.iter()
        .flat_map(|k| levels.get(&k.to_string()).cloned().unwrap_or_default())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(items: &[(&str, &[&str])]) -> Dict<Vec<String>> {
        Dict(
            items
                .iter()
                .map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect()))
                .collect(),
        )
    }

    // expectations measured with Kathará 3.9.0's own depgen
    #[test]
    fn orders_like_kathara() {
        assert_eq!(flatten(&dict(&[("pc2", &["pc1"])])), ["pc1", "pc2"]);
        assert_eq!(
            flatten(&dict(&[("c", &["b"]), ("b", &["a"]), ("d", &["a"])])),
            ["a", "b", "d", "c"]
        );
        assert_eq!(
            flatten(&dict(&[
                ("r3", &["r1", "r2"]),
                ("r2", &["r1"]),
                ("pc", &["r3", "x"]),
                ("x", &["y"]),
            ])),
            ["r1", "y", "r2", "x", "r3", "pc"]
        );
        assert!(flatten(&dict(&[])).is_empty());
    }

    #[test]
    fn loops() {
        assert!(has_loop(&dict(&[("a", &["a"])])));
        assert!(has_loop(&dict(&[("a", &["b"]), ("b", &["a"])])));
        assert!(!has_loop(&dict(&[("a", &["b"]), ("c", &["b"])])));
    }
}
