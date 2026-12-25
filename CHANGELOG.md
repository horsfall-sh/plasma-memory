# Changelog

All notable changes to Plasma Memory are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). The version is set once, in the
workspace `Cargo.toml`.

## [Unreleased]

## [0.1.0] - 2026-12-24

The first release.

### Added

- The memory service: MCP over HTTP, with records of six kinds, keyed state with history, search
  by words and by meaning, a session brief, a context pack, a page index and candidates.
- Rights as rows, one token per caller, and a check that refuses text that looks like a secret.
- Delete that can be undone, and purge that removes a deleted record for good.
- The store process: one SQLCipher file, a list of allowed statements, no start without the
  OpenSSL FIPS provider, and encrypted copies for a backup job of your own.
- Session hooks for Claude Code, with a scopes file that sends nothing until you fill it.
- Images, a compose quick start, plain Kubernetes manifests with network rules, and `start.sh`.
- The checks (`ci.sh`), each shown to fail on a planted fault (`tests/faults.sh`).
