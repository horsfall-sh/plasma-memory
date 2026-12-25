# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
# The memory service: the Wasm component and the Spin runtime that serves it.
# Build from the repository root:  docker build -f deploy/service.Dockerfile -t plasma-memory:0.1.0 .
# The image holds no caller, no token and no key: mount them (see deploy/compose.yaml).
FROM rust:1.93-bookworm@sha256:7c4ae649a84014c467d79319bbf17ce2632ae8b8be123ac2fb2ea5be46823f31 AS build
COPY Cargo.toml Cargo.lock rust-toolchain.toml /src/
COPY service /src/service
COPY store /src/store
WORKDIR /src
# The image's own Rust is older: rustup installs the compiler and the Wasm target that
# rust-toolchain.toml names.
RUN cargo build --release --locked --target wasm32-wasip2 -p plasma-memory
# Spin 4.2.6, the static linux/amd64 release, checked against a pinned SHA-256.
RUN set -eu; V=4.2.6; T=spin-v$V-static-linux-amd64.tar.gz; \
    curl -fsSL --proto '=https' --proto-redir '=https' --max-time 300 -o "/tmp/$T" \
      "https://github.com/spinframework/spin/releases/download/v$V/$T"; \
    echo "edae4f0106c2d849b62b26171656c6ade8138cf895771cbb41f305018297ae17  /tmp/$T" | sha256sum -c -; \
    mkdir /out; tar -xzf "/tmp/$T" -C /out spin LICENSE

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /out/spin /usr/local/bin/spin
COPY --from=build /out/LICENSE /usr/share/doc/spin/LICENSE
COPY LICENSE NOTICE /usr/share/doc/plasma-memory/
# Spin keeps its own files under the folder it runs in, so that one is the service user's.
RUN install -d -o 65532 -g 65532 /app /app/config /app/runtime
COPY spin.toml /app/spin.toml
COPY --from=build /src/target/wasm32-wasip2/release/plasma_memory.wasm /app/target/wasm32-wasip2/release/plasma_memory.wasm
WORKDIR /app
ENV HOME=/app
USER 65532:65532
ENTRYPOINT ["spin", "up", "--runtime-config-file", "/app/runtime/runtime.toml", "--direct-mounts", "--listen", "0.0.0.0:3000"]
