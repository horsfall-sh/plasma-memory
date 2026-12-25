# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
# The store process: the encrypted file, and the door the service reaches it through.
# Build from the repository root:  docker build -f deploy/store.Dockerfile -t plasma-memory-store:0.1.0 .
#
# SQLCipher is compiled from its bundled source and linked against libcrypto. The store refuses
# to start unless the FIPS validated OpenSSL provider does the work (store/src/provider.rs), so
# the image carries OpenSSL 3.5.9 with its FIPS module (CMVP certificate #5586):
#   - built here from the release source, checked against a pinned SHA-256 (the release
#     signature is not checked here), with `./Configure enable-fips; make; make install` and no
#     other option;
#   - the store is linked against the build base's libcrypto 3.0 and runs on libcrypto 3.5.9;
#   - what installing the module writes is not in the image: store/start.sh does the install at
#     every start, on the machine that uses the module. The last RUN starts the store that same
#     way once, as a check, and removes what was written.
# A machine that is not on the certificate's list of tested environments runs the module
# outside its tested environment.
FROM rust:1.93-bookworm@sha256:7c4ae649a84014c467d79319bbf17ce2632ae8b8be123ac2fb2ea5be46823f31 AS build
COPY Cargo.toml Cargo.lock rust-toolchain.toml /src/
COPY service /src/service
COPY store /src/store
WORKDIR /src
# The image's own Rust is older: rustup installs the compiler that rust-toolchain.toml names.
RUN cargo build --release --locked -p plasma-memory-store \
 && test -x target/release/plasma-memory-store
# After the store is compiled, and staged in a directory of its own, so the compiler above never
# sees these headers or libraries.
RUN set -eu; V=3.5.9; T=openssl-$V.tar.gz; \
    SHA=603f5602e2eef00d77fbd429d34dcd5822bb301757a1bc9cdb24c670f1eb859a; \
    W=$(mktemp -d); cd "$W"; \
    curl -fsSL --proto '=https' --proto-redir '=https' --max-time 300 -o "$T" \
      "https://github.com/openssl/openssl/releases/download/openssl-$V/$T"; \
    echo "$SHA  $T" | sha256sum -c -; \
    tar -xzf "$T"; \
    (cd "openssl-$V" && ./Configure enable-fips && make -j"$(nproc)" && make install DESTDIR="$W/stage"); \
    P=$W/stage/usr/local; \
    LD_LIBRARY_PATH=$P/lib64 "$P/bin/openssl" version | grep -q "^OpenSSL $V "; \
    mkdir /out; \
    cp -L "$P/lib64/libcrypto.so.3" "$P/lib64/libssl.so.3" "$P/lib64/ossl-modules/fips.so" "$P/bin/openssl" /out/; \
    cd /; rm -rf "$W"

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
COPY --from=build /out/libcrypto.so.3 /out/libssl.so.3 /usr/local/lib/
COPY --from=build /out/fips.so /usr/local/lib64/ossl-modules/fips.so
COPY --from=build /out/openssl /usr/local/bin/openssl
COPY --from=build /src/target/release/plasma-memory-store /usr/local/bin/plasma-memory-store
COPY store/start.sh /usr/local/bin/plasma-memory-store-start
COPY LICENSE NOTICE store/README.md /usr/share/doc/plasma-memory-store/
# No image unless the store, started the way the image starts it, says that it uses the provider.
# With no setting of its own it then stops at the first one it misses.
RUN ldconfig && ! ldd /usr/local/bin/plasma-memory-store /usr/local/bin/openssl | grep 'not found' \
 && d=$(mktemp -d) \
 && { MEMSTORE_FIPS_DIR=$d /bin/sh /usr/local/bin/plasma-memory-store-start > "$d/said" 2>&1 || true; } \
 && { grep -qx 'plasma-memory-store: uses the FIPS validated OpenSSL provider' "$d/said" \
      && grep -qx 'plasma-memory-store: MEMSTORE_DB must be set' "$d/said" || { cat "$d/said"; exit 1; }; } \
 && rm -rf "$d" \
 && install -d -o 65532 -g 65532 -m 700 /data /run/plasma-memory-store
USER 65532:65532
ENTRYPOINT ["/bin/sh", "/usr/local/bin/plasma-memory-store-start"]
