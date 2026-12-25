// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The start check, on the real program.
//!
//! Without the FIPS validated OpenSSL provider in force the store stops with a
//! named error before it reads anything, and with it the store says so in one
//! line. Each case is its own process, because libcrypto reads its
//! configuration once.
//!
//! The refusals need nothing but the program. The two cases that need the real
//! provider take it from a file that sets `OPENSSL_CONF`, `OPENSSL_MODULES` and
//! the library path, and that `MEMSTORE_FIPS_ENV` names. With no such file they fail and say so; they never pass unrun.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_plasma-memory-store");
const LINE: &str = "plasma-memory-store: uses the FIPS validated OpenSSL provider";
const OURS: [&str; 5] = [
    "MEMSTORE_DB",
    "MEMSTORE_KEY_FILE",
    "MEMSTORE_TOKEN_FILE",
    "MEMSTORE_LISTEN",
    "MEMSTORE_BACKUP_TOKEN_FILE",
];

/// A fresh directory for one case.
fn scratch(case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("memstore-start-{}-{case}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The store with none of its own settings and no OpenSSL setting of the caller's.
fn store() -> Command {
    let mut command = Command::new(BIN);
    for name in OURS.iter().chain(&["OPENSSL_CONF", "OPENSSL_MODULES"]) {
        command.env_remove(name);
    }
    command
}

fn lines(out: &Output) -> Vec<String> {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(str::to_string)
        .collect()
}

/// The store stopped with exit 2 and this one line, and wrote nothing else.
fn refused(out: &Output, code: &str) {
    assert_eq!(lines(out), [format!("plasma-memory-store: {code}")]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "{:?}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn a_config_file_that_is_not_there_is_refused() {
    let dir = scratch("absent");
    let out = store().env("OPENSSL_CONF", dir.join("absent.cnf")).output().unwrap();
    refused(&out, "provider_not_loaded");
}

#[test]
fn an_empty_config_is_refused() {
    // an empty configuration loads the default provider only
    let out = store().env("OPENSSL_CONF", "/dev/null").output().unwrap();
    refused(&out, "provider_not_loaded");
}

#[test]
fn a_broken_config_is_refused() {
    let dir = scratch("broken");
    let conf = dir.join("openssl.cnf");
    std::fs::write(&conf, "openssl_conf = openssl_init\n[openssl_init\nproviders = = [\n").unwrap();
    let out = store().env("OPENSSL_CONF", &conf).output().unwrap();
    refused(&out, "provider_not_loaded");
}

#[test]
fn a_config_whose_module_is_missing_is_refused() {
    let dir = scratch("nomodule");
    let conf = dir.join("openssl.cnf");
    // the right shape, and a module directory with nothing in it
    std::fs::write(
        &conf,
        "openssl_conf = openssl_init\n\
         [openssl_init]\n\
         providers = provider_sect\n\
         alg_section = algorithm_sect\n\
         [provider_sect]\n\
         fips = fips_sect\n\
         [fips_sect]\n\
         activate = 1\n\
         [algorithm_sect]\n\
         default_properties = fips=yes\n",
    )
    .unwrap();
    let modules = dir.join("modules");
    std::fs::create_dir_all(&modules).unwrap();
    let out = store()
        .env("OPENSSL_CONF", &conf)
        .env("OPENSSL_MODULES", &modules)
        .output()
        .unwrap();
    refused(&out, "provider_not_loaded");
}

#[test]
fn the_refusal_comes_before_the_key_or_the_file_is_touched() {
    let dir = scratch("order");
    let db = dir.join("memory.db");
    // every setting is given and the key file does not exist: were the key read
    // first, the answer would be `key_file`
    let out = store()
        .env("OPENSSL_CONF", "/dev/null")
        .env("MEMSTORE_DB", &db)
        .env("MEMSTORE_KEY_FILE", dir.join("no-key"))
        .env("MEMSTORE_TOKEN_FILE", dir.join("no-token"))
        .output()
        .unwrap();
    refused(&out, "provider_not_loaded");
    assert!(!db.exists(), "the file was made before the check");
}

#[test]
fn make_is_refused_the_same_way_and_makes_no_file() {
    let dir = scratch("make");
    let db = dir.join("memory.db");
    // `make` reads the key and writes the file. The key file does not exist:
    // were the key read first, the answer would be `key_file`
    let out = store()
        .arg("make")
        .env("OPENSSL_CONF", "/dev/null")
        .env("MEMSTORE_DB", &db)
        .env("MEMSTORE_KEY_FILE", dir.join("no-key"))
        .output()
        .unwrap();
    refused(&out, "provider_not_loaded");
    assert!(!db.exists(), "the file was made before the check");
}

#[test]
fn the_refusal_comes_before_the_arguments_are_read() {
    // arguments the store does not know: were they read first, the answer
    // would be the usage line
    let out = store()
        .args(["no", "such", "words"])
        .env("OPENSSL_CONF", "/dev/null")
        .output()
        .unwrap();
    refused(&out, "provider_not_loaded");
}

/// The file that puts the real provider in force, or a failure that says the
/// case was not run.
fn provider_env() -> PathBuf {
    let path = PathBuf::from(std::env::var_os("MEMSTORE_FIPS_ENV").unwrap_or_default());
    assert!(
        path.is_file(),
        "NOT RUN: {:?} is not a file. This case needs the FIPS validated OpenSSL provider: name \
         the file that sets OPENSSL_CONF, OPENSSL_MODULES and the library path in \
         MEMSTORE_FIPS_ENV.",
        path
    );
    path
}

#[test]
fn with_the_provider_in_force_it_says_so_in_one_line_and_goes_on() {
    let env = provider_env();
    let mut command = Command::new("sh");
    command.args(["-c", ". \"$1\" && exec \"$2\"", "sh"]).arg(&env).arg(BIN);
    for name in OURS {
        command.env_remove(name);
    }
    let out = command.output().unwrap();
    let lines = lines(&out);
    // The env file's own install step writes to the same stream, and one of its
    // lines names the provider too. So only the store's lines are counted: the
    // check passed and said so once, and the next stop is the first missing
    // setting.
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.starts_with("plasma-memory-store: "))
            .collect::<Vec<_>>(),
        [LINE, "plasma-memory-store: MEMSTORE_DB must be set"],
        "{lines:?}"
    );
    assert_eq!(
        lines.last().map(String::as_str),
        Some("plasma-memory-store: MEMSTORE_DB must be set"),
        "{lines:?}"
    );
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn the_provider_loaded_but_not_required_is_refused() {
    let env = provider_env();
    let dir = scratch("not-required");
    // the same configuration, without the line that makes the provider the only one
    let conf = dir.join("openssl.cnf");
    let mut command = Command::new("sh");
    command
        .args([
            "-c",
            ". \"$1\" && grep default_properties \"$OPENSSL_CONF\" >/dev/null \
             && grep -v default_properties \"$OPENSSL_CONF\" > \"$3\" \
             && OPENSSL_CONF=\"$3\" exec \"$2\"",
            "sh",
        ])
        .arg(&env)
        .arg(BIN)
        .arg(&conf);
    for name in OURS {
        command.env_remove(name);
    }
    let out = command.output().unwrap();
    let lines = lines(&out);
    assert_eq!(
        lines.last().map(String::as_str),
        Some("plasma-memory-store: provider_not_required"),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l == LINE), "{lines:?}");
    assert_eq!(out.status.code(), Some(2));
}
