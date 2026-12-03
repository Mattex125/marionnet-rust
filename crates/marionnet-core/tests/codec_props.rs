// Property tests of the `.mar` v3 codecs (planned in Step 3.1 of docs/FASE3-PLAN.md).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The differential suite checks the codecs against what the oracle writes; these properties
// check what no fixture can enumerate: every byte string, every forest shape, every counter
// survives a write followed by a read.

use marionnet_core::ocaml;
use marionnet_core::persist::counters::{self, Counters};
use marionnet_core::persist::json::{self, Text};
use marionnet_core::persist::treeview::{self, Document, Item, Row};
use marionnet_core::persist::xforest::{self, Forest, Tree};
use proptest::prelude::*;

/// Byte strings biased towards what matters: ASCII, multi-byte UTF-8, and invalid bytes.
fn text() -> impl Strategy<Value = Text> {
    prop_oneof![
        "[a-zA-Z0-9_ .:/-]{0,12}".prop_map(Text::from),
        "\\PC{0,8}".prop_map(Text::from),
        proptest::collection::vec(any::<u8>(), 0..16).prop_map(Text),
    ]
}

fn tree() -> impl Strategy<Value = Tree> {
    let leaf =
        (text(), proptest::collection::vec((text(), text()), 0..4)).prop_map(|(tag, attrs)| Tree {
            tag,
            attrs,
            children: vec![],
        });
    leaf.prop_recursive(3, 24, 4, |inner| {
        (
            text(),
            proptest::collection::vec((text(), text()), 0..4),
            proptest::collection::vec(inner, 0..4),
        )
            .prop_map(|(tag, attrs, children)| Tree {
                tag,
                attrs,
                children,
            })
    })
}

fn item() -> impl Strategy<Value = Item> {
    prop_oneof![
        text().prop_map(Item::String),
        text().prop_map(Item::Icon),
        any::<bool>().prop_map(Item::CheckBox),
    ]
}

fn fields() -> impl Strategy<Value = Vec<(Text, Item)>> {
    proptest::collection::vec((text(), item()), 0..5)
}

fn row() -> impl Strategy<Value = Row> {
    let leaf = fields().prop_map(|fields| Row {
        fields,
        children: vec![],
    });
    leaf.prop_recursive(3, 20, 3, |inner| {
        (fields(), proptest::collection::vec(inner, 0..3))
            .prop_map(|(fields, children)| Row { fields, children })
    })
}

proptest! {
    /// Raw bytes ride through model strings unchanged (private-use characters).
    #[test]
    fn byte_safe_strings_round_trip(b in proptest::collection::vec(any::<u8>(), 0..64)) {
        prop_assert_eq!(ocaml::bytes_of_str(&ocaml::string_of_bytes(&b)), b);
    }

    /// A byte string survives its JSON form (plain string, or the base64 escape).
    #[test]
    fn texts_round_trip_through_json(t in text()) {
        let v = json::json_of_text(&t);
        prop_assert_eq!(json::text_of_json("test", &v).unwrap(), t);
    }

    /// Order and duplicates of attributes, nesting, and non-UTF-8 bytes all survive.
    #[test]
    fn forests_round_trip(forest in proptest::collection::vec(tree(), 0..3)) {
        let forest: Forest = forest;
        let back = xforest::of_text(xforest::to_text(&forest).as_bytes()).unwrap();
        prop_assert_eq!(back, forest);
    }

    /// The four treeviews' documents.
    #[test]
    fn treeview_documents_round_trip(
        next_identifier in 0i64..1_000_000,
        rows in proptest::collection::vec(row(), 0..3),
    ) {
        let d = Document { next_identifier, rows };
        let back = treeview::of_text(treeview::to_text(&d).as_bytes()).unwrap();
        prop_assert_eq!(back, d);
    }

    /// `states/ifconfig-counters.json`, the 64-bit counter included.
    #[test]
    fn counters_round_trip(a in any::<i64>(), b in 0i64..i64::MAX, c in 0i64..i64::MAX) {
        let x = Counters {
            obsolete_mac_address_as_int: a,
            next_ipv4_address_as_int: b,
            next_ipv6_address_as_int: c,
        };
        prop_assert_eq!(counters::of_text(counters::to_text(&x).as_bytes()).unwrap(), x);
    }
}
