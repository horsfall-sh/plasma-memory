#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
# Builds OpenSSL 3.5.9 with its FIPS module under a directory of its own and writes <dir>/env.sh,
# the file ci.sh sources (PM_FIPS_ENV). The system's OpenSSL is not touched.
#
#   ci/fips-provider.sh <dir>      then: PM_FIPS_ENV=<dir>/env.sh bash ci.sh
#
# The module's self-test and install run on this machine: its result is never carried from one
# machine to another. 3.5.9 is the version that CMVP certificate #5586 names; a machine that is
# not on the certificate's list of tested environments runs it outside them.
#
# This build is for builds and tests. The certificate's Security Policy (11.1) asks for an install
# to the default location; this one is staged under <dir>, and names --libdir=lib64, which is the
# default on x86_64 Linux and not on every machine. deploy/store.Dockerfile takes the policy's steps.
set -euo pipefail
[ "$#" -eq 1 ] || { echo "usage: ci/fips-provider.sh <dir>" >&2; exit 2; }
mkdir -p "$1"
d="$(cd "$1" && pwd -P)"
case $d in *[!A-Za-z0-9/._-]*) echo "fips-provider: <dir> may hold letters, digits and / . _ - only" >&2; exit 2 ;; esac
version=3.5.9
sum=603f5602e2eef00d77fbd429d34dcd5822bb301757a1bc9cdb24c670f1eb859a
url="https://github.com/openssl/openssl/releases/download/openssl-${version}/openssl-${version}.tar.gz"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

curl -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 20 --max-time 600 \
  -o "$work/openssl.tar.gz" "$url"
echo "${sum}  $work/openssl.tar.gz" | sha256sum -c -
tar -xzf "$work/openssl.tar.gz" -C "$work"
(
  cd "$work/openssl-${version}"
  ./Configure enable-fips --libdir=lib64 >/dev/null
  make -j"$(nproc)" >/dev/null
  make DESTDIR="$d" install_sw install_fips >/dev/null
)

LD_LIBRARY_PATH="$d/usr/local/lib64" OPENSSL_CONF=/dev/null OPENSSL_MODULES="$d/usr/local/lib64/ossl-modules" \
  "$d/usr/local/bin/openssl" fipsinstall -pedantic -module "$d/usr/local/lib64/ossl-modules/fips.so" \
  -out "$d/fipsmodule.cnf" >/dev/null

cat >"$d/openssl.cnf" <<CNF
config_diagnostics = 1
openssl_conf = openssl_init
.include $d/fipsmodule.cnf
[openssl_init]
providers = provider_sect
alg_section = algorithm_sect
[provider_sect]
fips = fips_sect
base = base_sect
[base_sect]
activate = 1
[algorithm_sect]
default_properties = fips=yes
CNF

cat >"$d/env.sh" <<ENV
export OPENSSL_LIB_DIR=$d/usr/local/lib64
export OPENSSL_INCLUDE_DIR=$d/usr/local/include
export OPENSSL_CONF=$d/openssl.cnf
export OPENSSL_MODULES=$d/usr/local/lib64/ossl-modules
export LD_LIBRARY_PATH=$d/usr/local/lib64\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}
ENV
echo "fips-provider: ${d}/env.sh"
