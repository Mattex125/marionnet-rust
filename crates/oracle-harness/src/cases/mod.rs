// The registry of the differential cases.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

pub mod common;
pub mod containers;
pub mod k1;
pub mod k2;
pub mod klive;
pub mod l1;
pub mod l2;
pub mod l3;

use crate::suite::Case;

pub fn all() -> Vec<&'static Case> {
    let mut v: Vec<&'static Case> = vec![];
    v.extend(l1::CASES.iter());
    v.extend(l2::CASES.iter());
    v.extend(l3::CASES.iter());
    v.extend(k1::CASES.iter());
    v.extend(k2::CASES.iter());
    v.extend(klive::CASES.iter());
    v.extend(containers::CASES.iter());
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{class_of, Class};
    use regex::Regex;
    use std::collections::BTreeSet;

    fn document(name: &str) -> String {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        std::fs::read_to_string(format!("{root}/{name}")).unwrap()
    }

    fn there_are() -> BTreeSet<String> {
        all().iter().map(|c| c.id.to_string()).collect()
    }

    /// What a text names, with what is inside `L1-24 … L1-30` and `L2-01..06`.
    fn named(text: &str) -> BTreeSet<String> {
        let one = Regex::new(
            r"\b(L[1-3]|K[1-4]|C)-(\d\d)\b(?:(?: … (?:L[1-3]|K[1-4]|C)-|\.\.)(\d\d)\b)?",
        );
        let number = |m: regex::Match| m.as_str().parse::<u32>().unwrap();
        let ids = |c: regex::Captures| {
            let (level, first) = (c[1].to_string(), number(c.get(2).unwrap()));
            let last = c.get(3).map_or(first, number);
            (first..=last).map(move |n| format!("{level}-{n:02}"))
        };
        one.unwrap().captures_iter(text).flat_map(ids).collect()
    }

    /// The documents name only cases that there are, the table of the contract has them all, and
    /// the README counts them well.
    #[test]
    fn the_documents_and_the_cases() {
        let there_are = there_are();
        for name in [
            "README.md",
            "USER-GUIDE.md",
            "COMPATIBILITY.md",
            "DEVELOPMENT.md",
            "packaging/release-notes.md",
        ] {
            let named = named(&document(name));
            let gone: Vec<_> = named.difference(&there_are).collect();
            assert!(gone.is_empty(), "{name} names {gone:?}");
        }

        let text = document("COMPATIBILITY.md");
        let table = text.split("\n## ").find(|s| s.starts_with("The contract"));
        let contract = |id: &&String| class_of(id) == Class::Contract;
        let contract: BTreeSet<_> = there_are.iter().filter(contract).cloned().collect();
        assert_eq!(named(table.unwrap()), contract);

        let row = Regex::new(r"(?m)^\| ((?:(?:L[1-3]|K[1-4]|C)(?:, )?)+) \| (\d+) \|").unwrap();
        let mut counted = 0;
        for (_, [levels, said]) in row
            .captures_iter(&document("README.md"))
            .map(|c| c.extract())
        {
            let levels: Vec<&str> = levels.split(", ").collect();
            let of_these = |id: &&String| levels.contains(&id.split('-').next().unwrap());
            let n = there_are.iter().filter(of_these).count();
            assert_eq!(said.parse(), Ok(n), "the README, {levels:?}");
            counted += n;
        }
        assert_eq!(counted, there_are.len(), "the README");
    }
}
