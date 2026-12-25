// A frame goes out of the port that commands.txt gives to its destination; the others nowhere.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
#include <core.p4>
#include <v1model.p4>

header ethernet_t {
    bit<48> destination;
    bit<48> source;
    bit<16> type;
}

struct headers { ethernet_t ethernet; }
struct metadata { }

parser OurParser(packet_in packet, out headers hdr, inout metadata meta, inout standard_metadata_t standard) {
    state start {
        packet.extract(hdr.ethernet);
        transition accept;
    }
}

control OurVerify(inout headers hdr, inout metadata meta) { apply { } }

control OurIngress(inout headers hdr, inout metadata meta, inout standard_metadata_t standard) {
    action drop() { mark_to_drop(standard); }
    action forward(bit<9> port) { standard.egress_spec = port; }
    table by_destination {
        key = { hdr.ethernet.destination: exact; }
        actions = { forward; drop; }
        default_action = drop();
    }
    apply { by_destination.apply(); }
}

control OurEgress(inout headers hdr, inout metadata meta, inout standard_metadata_t standard) { apply { } }

control OurCompute(inout headers hdr, inout metadata meta) { apply { } }

control OurDeparser(packet_out packet, in headers hdr) { apply { packet.emit(hdr.ethernet); } }

V1Switch(OurParser(), OurVerify(), OurIngress(), OurEgress(), OurCompute(), OurDeparser()) main;
