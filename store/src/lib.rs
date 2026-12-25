// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The encrypted file behind the memory service.
//!
//! One SQLite file under SQLCipher, opened with a raw key, so that no key is
//! ever derived from a passphrase, and served to the memory service alone: a
//! token, and only the service's own statements. A second token opens one more
//! thing, a copy of the encrypted file for the backup job. Nothing in this library
//! checks which OpenSSL provider does the work: the program does, before it
//! reads the key (`provider.rs`, beside `main.rs`).

#![cfg(not(target_family = "wasm"))]
#![forbid(unsafe_code)]

mod alike;
pub mod allow;
pub mod backup;
pub mod file;
pub mod http;
pub mod key;
pub mod server;
/// The service's own statement list, the same file.
#[path = "../../service/src/statements.rs"]
pub mod statements;
pub mod wire;

pub use allow::allowed;
pub use file::{make, open};
pub use key::Key;

/// Why the file or its key was refused. A fault carries no text from the
/// engine: the engine's errors can quote a statement, and one of ours holds
/// the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The key is not exactly 160 hex digits.
    KeyShape,
    /// The key file could not be read.
    KeyFile,
    /// The engine is not SQLCipher on OpenSSL. Writing through it could leave
    /// readable pages on the disk.
    NoCipher,
    /// The file could not be opened or read with this key: a wrong key, a file
    /// that is not encrypted, or damage at its start.
    Unreadable,
    /// A page fails its check.
    Damaged,
    /// Another connection holds the file. One process owns it.
    InUse,
    /// A setting did not take.
    Setting,
    /// The token is too short or not printable.
    TokenShape,
    /// There is no file, or an empty one, where the records should be.
    Missing,
    /// A file is there already, so no new one is made.
    Exists,
    /// The file is too large for what was asked: to be written anew in memory,
    /// or to lie beside itself as a copy.
    TooLarge,
    /// The file was not written anew, and is as it was.
    NotRewritten,
    /// A copy of the file could not be written, read or removed.
    CopyFile,
    /// A copy that was just made does not hold what the file holds.
    CopyDiffers,
}

impl Fault {
    pub fn code(self) -> &'static str {
        match self {
            Fault::KeyShape => "key_shape",
            Fault::KeyFile => "key_file",
            Fault::NoCipher => "no_cipher",
            Fault::Unreadable => "unreadable",
            Fault::Damaged => "damaged",
            Fault::InUse => "in_use",
            Fault::Setting => "setting",
            Fault::TokenShape => "token_shape",
            Fault::Missing => "missing",
            Fault::Exists => "exists",
            Fault::TooLarge => "too_large",
            Fault::NotRewritten => "not_rewritten",
            Fault::CopyFile => "copy_file",
            Fault::CopyDiffers => "copy_differs",
        }
    }
}
