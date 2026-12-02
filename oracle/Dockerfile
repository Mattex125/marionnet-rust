# The OCaml Marionnet oracle (a13af26), reproducible.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# Build (the oracle's sources are passed as a named build context, never copied by hand):
#   docker build -t marionnet-oracle:a13af26 [--target oracle] \
#     --build-context oracle-src=/path/to/marionnet \
#     -f oracle/Dockerfile oracle/
#
# Run the suite inside (UML images cached on the host, mounted read-only):
#   docker run --rm -it --cap-add NET_ADMIN --device /dev/net/tun \
#     --security-opt seccomp=unconfined --shm-size=2g \
#     -v /opt/oracle/images:/opt/oracle/images:ro \
#     -v "$PWD":/work -w /work marionnet-oracle:a13af26 \
#     bash -lc 'cargo build && ./target/debug/mrn-suite check'
#
# Everything the image does is oracle/setup-native.sh: the same script builds the oracle on a
# bare machine, so the two environments cannot drift apart.
FROM ubuntu:24.04 AS oracle
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8
RUN apt-get update -q && apt-get install -y -q --no-install-recommends ca-certificates curl git sudo \
 && rm -rf /var/lib/apt/lists/*
COPY --from=oracle-src . /src/marionnet
COPY setup-native.sh /opt/setup-native.sh
RUN ORACLE_SRC_ORIGIN=/src/marionnet bash /opt/setup-native.sh \
 && rm -rf /opt/oracle/opam/download-cache /opt/oracle/opam/repo/*/cache
# Rust toolchain for the harness (pinned).
FROM oracle AS harness
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.0
ENV PATH=/root/.cargo/bin:$PATH
