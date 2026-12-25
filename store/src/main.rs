// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall
// Signal handling adapted from plasma-core 99946d81,
// store/plasma-core-store-server/src/main.rs, changed 2026-12.

//! `plasma-memory-store`: serve the encrypted file to the memory service.
//! `plasma-memory-store make`: make that file, once, and end. The first refuses
//! a missing or empty file and the second one that is there, so a lost disk is
//! never taken for a store with no records in it.
//! `plasma-memory-store check COPY WRITTEN`: open a kept copy with the key and
//! compare it with the counts and hashes written down when it was made.
//!
//! Configuration is the environment. The file, the key and the token have no
//! default, and the key and the token are read from files, never from a
//! variable:
//!
//! ```text
//! MEMSTORE_DB=/data/memory.db
//! MEMSTORE_KEY_FILE=/run/secrets/store-key
//! MEMSTORE_TOKEN_FILE=/run/secrets/store-token
//! MEMSTORE_LISTEN=0.0.0.0:8080            (default 127.0.0.1:8080)
//! MEMSTORE_BACKUP_TOKEN_FILE=/run/secrets/backup-token   (none: no copies)
//! ```
//!
//! `make` reads the first two only, `check` the key file only.
//!
//! Before any of these is read, on every way in, the start check
//! (`provider.rs`) must pass: the process uses the FIPS validated OpenSSL
//! provider, or it stops with a `provider_*` error.
//!
//! `unsafe` is in two places: here, to install a handler for SIGTERM and SIGINT
//! that sets one flag, and in `provider.rs`, to ask libcrypto. The library
//! forbids `unsafe`.

#[cfg(not(target_family = "wasm"))]
mod provider;

#[cfg(not(target_family = "wasm"))]
mod native {
    use plasma_memory_store::server::Server;
    use plasma_memory_store::{Key, backup, http};
    use std::net::TcpListener;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use zeroize::Zeroizing;

    static STOP: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_signal(_: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }

    fn install_handlers() -> Result<(), String> {
        // SAFETY: `action` is zeroed and then filled in, and its handler only
        // stores to a static atomic, which a signal handler may do. This runs
        // before any thread is started.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            for signal in [libc::SIGTERM, libc::SIGINT] {
                if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                    return Err(format!("no handler for signal {signal}"));
                }
            }
        }
        Ok(())
    }

    fn var(name: &str) -> Result<String, String> {
        std::env::var(name).map_err(|_| format!("{name} must be set"))
    }

    enum Asked<'a> {
        Serve,
        Make,
        Check { copy: &'a str, written: &'a str },
    }

    fn asked(args: &[String]) -> Result<Asked<'_>, String> {
        match args {
            [] => Ok(Asked::Serve),
            [one] if one == "make" => Ok(Asked::Make),
            [one, copy, written] if one == "check" => Ok(Asked::Check { copy, written }),
            _ => Err("usage: plasma-memory-store [make | check COPY WRITTEN]".into()),
        }
    }

    /// Prints names of tables and counts, never a record. The last line is the
    /// result.
    fn check(copy: &str, written: &str, key: &Key) -> Result<(), String> {
        let made = std::fs::read(written)
            .ok()
            .and_then(|text| serde_json::from_slice::<backup::Made>(&text).ok());
        let Some(made) = made else {
            println!("RESTORE pass=no records=0 why=written");
            return Err("restore_check".into());
        };
        let found = backup::check(Path::new(copy), key, &made);
        for line in &found.lines {
            println!("{line}");
        }
        if found.why.is_empty() {
            println!("RESTORE pass=yes records={}", found.records);
            return Ok(());
        }
        let why = found.why.join(",");
        println!("RESTORE pass=no records={} why={why}", found.records);
        Err("restore_check".into())
    }

    pub fn run() -> Result<(), String> {
        // First of all, for `make` too: nothing is read, and SQLite is not used,
        // without it.
        crate::provider::require().map_err(|r| r.code().to_string())?;
        eprintln!("plasma-memory-store: uses the FIPS validated OpenSSL provider");
        let args: Vec<String> = std::env::args().skip(1).collect();
        let asked = asked(&args)?;
        if let Asked::Check { copy, written } = asked {
            let key_file = var("MEMSTORE_KEY_FILE")?;
            let key = Key::read(Path::new(&key_file)).map_err(|f| f.code().to_string())?;
            return check(copy, written, &key);
        }
        let db = var("MEMSTORE_DB")?;
        let key_file = var("MEMSTORE_KEY_FILE")?;
        if let Asked::Make = asked {
            let key = Key::read(Path::new(&key_file)).map_err(|f| f.code().to_string())?;
            plasma_memory_store::make(Path::new(&db), &key).map_err(|f| f.code().to_string())?;
            eprintln!("plasma-memory-store: made the file");
            return Ok(());
        }
        let token_file = var("MEMSTORE_TOKEN_FILE")?;
        let listen = var("MEMSTORE_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".into());
        // Before the file is opened, so that a stop during its check is kept.
        install_handlers()?;
        let key = Key::read(Path::new(&key_file)).map_err(|f| f.code().to_string())?;
        let token = Zeroizing::new(std::fs::read_to_string(&token_file).map_err(|_| "token_file".to_string())?);
        let mut server = Server::open(Path::new(&db), key, &token).map_err(|f| f.code().to_string())?;
        if let Ok(file) = std::env::var("MEMSTORE_BACKUP_TOKEN_FILE") {
            let token = Zeroizing::new(std::fs::read_to_string(&file).map_err(|_| "backup_token_file".to_string())?);
            server = server
                .with_backup(&token)
                .map_err(|f| format!("backup door: {}", f.code()))?;
            eprintln!("plasma-memory-store: gives copies to the backup job");
        }
        let listener = TcpListener::bind(&listen).map_err(|e| format!("{listen}: {e}"))?;
        eprintln!("plasma-memory-store: listening on {listen}");
        http::serve(Arc::new(server), listener, &STOP);
        Ok(())
    }
}

#[cfg(not(target_family = "wasm"))]
fn main() {
    if let Err(why) = native::run() {
        eprintln!("plasma-memory-store: {why}");
        std::process::exit(2);
    }
}

// The service's Wasm build builds every default member.
#[cfg(target_family = "wasm")]
fn main() {}
