// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The key of the file: SQLCipher's raw key in its three-part form.

use crate::Fault;
use std::path::Path;
use zeroize::Zeroizing;

/// 64 hex digits of cipher key, 64 of HMAC key, 32 of salt, all drawn at
/// random where the Secret is made. With all three given SQLCipher derives no
/// key. It reads a string of any other shape as a passphrase, or derives the
/// HMAC key, without a word, so anything else is refused here.
pub const KEY_HEX: usize = 160;

pub struct Key(Zeroizing<String>);

impl Key {
    /// The text of a key file: the digits and at most one newline after them.
    pub fn parse(text: &str) -> Result<Self, Fault> {
        let hex = text.strip_suffix('\n').unwrap_or(text);
        if hex.len() != KEY_HEX || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Fault::KeyShape);
        }
        Ok(Self(Zeroizing::new(hex.to_string())))
    }

    pub fn read(path: &Path) -> Result<Self, Fault> {
        let text = Zeroizing::new(std::fs::read_to_string(path).map_err(|_| Fault::KeyFile)?);
        Self::parse(&text)
    }

    /// The statement that gives the key to the engine, in SQLCipher's documented
    /// form. The engine keeps its own copies, which we do not wipe.
    pub(crate) fn statement(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", self.0.as_str()))
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(not shown)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made up: not a key of anything.
    fn made_up() -> String {
        "0123456789abcdef".repeat(10)
    }

    #[test]
    fn the_raw_key_has_one_shape() {
        let good = made_up();
        assert_eq!(good.len(), KEY_HEX);
        assert!(Key::parse(&good).is_ok());
        assert!(Key::parse(&format!("{good}\n")).is_ok());
        assert!(Key::parse(&good.to_uppercase()).is_ok());
        let bad = [
            String::new(),
            good[..KEY_HEX - 1].to_string(),
            format!("{good}0"),
            // The one-part and two-part raw keys, which derive the HMAC key.
            good[..64].to_string(),
            good[..96].to_string(),
            format!("{}g", &good[..KEY_HEX - 1]),
            format!("x'{good}'"),
            format!(" {good}"),
            format!("{good}\n\n"),
            format!("{good}\r\n"),
            "a passphrase someone typed".to_string(),
        ];
        for text in bad {
            assert_eq!(Key::parse(&text).err(), Some(Fault::KeyShape), "{} long", text.len());
        }
    }

    #[test]
    fn a_key_is_not_shown() {
        let key = Key::parse(&made_up()).expect("a made-up key");
        assert_eq!(format!("{key:?}"), "Key(not shown)");
        let statement = key.statement();
        assert!(statement.starts_with("PRAGMA key = \"x'") && statement.ends_with("'\";"));
        assert!(statement.contains(&made_up()));
        assert_eq!(Key::read(Path::new("/nonexistent/no-key")).err(), Some(Fault::KeyFile));
    }
}
