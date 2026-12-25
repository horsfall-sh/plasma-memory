// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall
// The provider check and its libcrypto declarations are adapted from
// plasma-core 93d2c060, crypto/plasma-core-ossl-fips/src/lib.rs
// (`require_fips`) and src/ffi.rs, changed 2026-12.

//! The start check: this process uses the FIPS validated OpenSSL provider, or
//! it does not start.
//!
//! SQLCipher asks libcrypto for its cipher, its HMAC and its random bytes
//! through the default library context with no property query. The
//! configuration file therefore decides which provider answers, and a missing
//! or broken one falls back to the default provider without a word. SQLCipher
//! cannot say which provider served it. So libcrypto is asked, before SQLite is
//! first used and before the key is read:
//!
//! | Asked | Refusal |
//! |---|---|
//! | a provider named `fips` answers a fetch that names it | `provider_not_loaded` |
//! | it gives its version as exactly 3.5.9 | `provider_version` |
//! | it says it is running, and its self-test passes when run now | `provider_self_test` |
//! | the default properties hold `fips=yes` | `provider_not_required` |
//! | what SQLCipher fetches, fetched the way SQLCipher fetches it, comes from that provider | `provider_other` |
//!
//! The check loads nothing: only the configuration puts a provider in force.
//! The declarations are written out by hand from the OpenSSL 3 headers, and
//! every function exists since OpenSSL 3.0, so no crate is added for them.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::ptr::null_mut;

/// The one version of the provider that is accepted.
const VERSION: &str = "3.5.9";
const NAME: &CStr = c"fips";
/// A fetch that only the provider named `fips` can answer.
const BY_NAME: &CStr = c"provider=fips";
// What SQLCipher takes from libcrypto: the page cipher, the page HMAC and its
// digest, and the generator behind `RAND_bytes`.
const CIPHER: &CStr = c"AES-256-CBC";
const DIGEST: &CStr = c"SHA2-512";
const MAC: &CStr = c"HMAC";
const RANDOM: &CStr = c"CTR-DRBG";

/// Why the store does not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No provider named `fips` answers: no configuration, a broken one, or no
    /// module.
    NotLoaded,
    /// The provider is not version 3.5.9, or does not give a version.
    Version,
    /// The provider is not running, or its self-test failed.
    SelfTest,
    /// The default properties do not require the provider, so another one can
    /// answer.
    NotRequired,
    /// Something SQLCipher fetches is not served by the provider.
    Other,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::NotLoaded => "provider_not_loaded",
            Refusal::Version => "provider_version",
            Refusal::SelfTest => "provider_self_test",
            Refusal::NotRequired => "provider_not_required",
            Refusal::Other => "provider_other",
        }
    }
}

/// What libcrypto said. Everything starts at "no".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Facts {
    /// A provider named `fips` answered a fetch that names it.
    pub loaded: bool,
    /// The version that provider gave.
    pub version: Option<String>,
    /// It said it is running, and its self-test passed when run now.
    pub self_test: bool,
    /// The default properties hold `fips=yes`.
    pub required: bool,
    /// What SQLCipher fetches that some other provider, or none, served.
    pub strays: Vec<&'static str>,
}

/// The decision, apart from the asking, so that each refusal has a test.
pub fn verdict(facts: &Facts) -> Result<(), Refusal> {
    if !facts.loaded {
        return Err(Refusal::NotLoaded);
    }
    if facts.version.as_deref() != Some(VERSION) {
        return Err(Refusal::Version);
    }
    if !facts.self_test {
        return Err(Refusal::SelfTest);
    }
    if !facts.required {
        return Err(Refusal::NotRequired);
    }
    if !facts.strays.is_empty() {
        return Err(Refusal::Other);
    }
    Ok(())
}

/// Ok only when the FIPS validated OpenSSL provider is the one this process
/// uses. Call it once, first, before any thread is started.
pub fn require() -> Result<(), Refusal> {
    verdict(&ask())
}

macro_rules! opaque {
    ($($name:ident),*) => {$(
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)] // the C names
        #[repr(C)]
        struct $name {
            _private: [u8; 0],
        }
    )*};
}
opaque!(EVP_CIPHER, EVP_MD, EVP_MAC, EVP_RAND, OSSL_LIB_CTX, OSSL_PROVIDER);

/// `ossl_param_st`. Built only by the `OSSL_PARAM_construct_*` functions.
#[allow(non_camel_case_types, clippy::upper_case_acronyms)] // the C name
#[repr(C)]
struct OSSL_PARAM {
    key: *const c_char,
    data_type: c_uint,
    data: *mut c_void,
    data_size: usize,
    return_size: usize,
}

#[link(name = "crypto")]
unsafe extern "C" {
    fn ERR_clear_error();

    fn OSSL_PARAM_construct_int(key: *const c_char, buf: *mut c_int) -> OSSL_PARAM;
    fn OSSL_PARAM_construct_utf8_ptr(key: *const c_char, buf: *mut *mut c_char, bsize: usize) -> OSSL_PARAM;
    fn OSSL_PARAM_construct_end() -> OSSL_PARAM;

    fn OSSL_PROVIDER_get0_name(prov: *const OSSL_PROVIDER) -> *const c_char;
    fn OSSL_PROVIDER_get_params(prov: *const OSSL_PROVIDER, params: *mut OSSL_PARAM) -> c_int;
    fn OSSL_PROVIDER_self_test(prov: *const OSSL_PROVIDER) -> c_int;

    fn EVP_default_properties_is_fips_enabled(ctx: *mut OSSL_LIB_CTX) -> c_int;

    fn EVP_CIPHER_fetch(ctx: *mut OSSL_LIB_CTX, name: *const c_char, propq: *const c_char) -> *mut EVP_CIPHER;
    fn EVP_CIPHER_free(cipher: *mut EVP_CIPHER);
    fn EVP_CIPHER_get0_provider(cipher: *const EVP_CIPHER) -> *const OSSL_PROVIDER;

    fn EVP_MD_fetch(ctx: *mut OSSL_LIB_CTX, name: *const c_char, propq: *const c_char) -> *mut EVP_MD;
    fn EVP_MD_free(md: *mut EVP_MD);
    fn EVP_MD_get0_provider(md: *const EVP_MD) -> *const OSSL_PROVIDER;

    fn EVP_MAC_fetch(ctx: *mut OSSL_LIB_CTX, name: *const c_char, propq: *const c_char) -> *mut EVP_MAC;
    fn EVP_MAC_free(mac: *mut EVP_MAC);
    fn EVP_MAC_get0_provider(mac: *const EVP_MAC) -> *const OSSL_PROVIDER;

    fn EVP_RAND_fetch(ctx: *mut OSSL_LIB_CTX, name: *const c_char, propq: *const c_char) -> *mut EVP_RAND;
    fn EVP_RAND_free(rand: *mut EVP_RAND);
    fn EVP_RAND_get0_provider(rand: *const EVP_RAND) -> *const OSSL_PROVIDER;
}

/// Whether `provider` is the one named `fips`.
///
/// # Safety
/// `provider` is null or a provider of a fetched algorithm that is still alive.
unsafe fn is_fips(provider: *const OSSL_PROVIDER) -> bool {
    if provider.is_null() {
        return false;
    }
    // SAFETY: `provider` is live; the name is a NUL-terminated string it owns,
    // read before the caller frees the algorithm.
    unsafe {
        let name = OSSL_PROVIDER_get0_name(provider);
        !name.is_null() && CStr::from_ptr(name) == NAME
    }
}

/// The version `provider` gives, if it gives one.
///
/// # Safety
/// `provider` is a provider of a fetched algorithm that is still alive.
unsafe fn version_of(provider: *const OSSL_PROVIDER) -> Option<String> {
    let mut version: *mut c_char = null_mut();
    // SAFETY: the parameter list ends with the end marker and points at
    // `version`, which outlives the call; the string it is set to belongs to
    // the live provider and is copied before this returns.
    unsafe {
        let mut params = [
            OSSL_PARAM_construct_utf8_ptr(c"version".as_ptr(), &mut version, 0),
            OSSL_PARAM_construct_end(),
        ];
        if OSSL_PROVIDER_get_params(provider, params.as_mut_ptr()) != 1 || version.is_null() {
            return None;
        }
        CStr::from_ptr(version).to_str().ok().map(str::to_string)
    }
}

/// Whether `provider` says it is running and passes its self-test now.
///
/// # Safety
/// `provider` is a provider of a fetched algorithm that is still alive.
unsafe fn passes_self_test(provider: *const OSSL_PROVIDER) -> bool {
    let mut running: c_int = 0;
    // SAFETY: the parameter list ends with the end marker and points at
    // `running`, which outlives the call; the self-test takes the live provider.
    unsafe {
        let mut params = [
            OSSL_PARAM_construct_int(c"status".as_ptr(), &mut running),
            OSSL_PARAM_construct_end(),
        ];
        OSSL_PROVIDER_get_params(provider, params.as_mut_ptr()) == 1
            && running == 1
            && OSSL_PROVIDER_self_test(provider) == 1
    }
}

/// Whether what was fetched is served by the provider named `fips`. Frees it.
///
/// # Safety
/// `fetched` is null or came from the fetch function that pairs with `provider`
/// and `free`, and is not used after this call.
unsafe fn from_fips<T>(
    fetched: *mut T,
    provider: unsafe extern "C" fn(*const T) -> *const OSSL_PROVIDER,
    free: unsafe extern "C" fn(*mut T),
) -> bool {
    if fetched.is_null() {
        return false;
    }
    // SAFETY: `fetched` is live until `free`, and its provider is read before.
    unsafe {
        let yes = is_fips(provider(fetched));
        free(fetched);
        yes
    }
}

/// Ask libcrypto. Nothing is loaded and nothing is changed, apart from the
/// provider's own self-test run.
fn ask() -> Facts {
    let mut facts = Facts::default();
    // SAFETY: every name and query is a static NUL-terminated string and the
    // library context is the default one (null). Each fetched algorithm is
    // freed once, after the last use of its provider pointer.
    unsafe {
        ERR_clear_error();
        let named = EVP_CIPHER_fetch(null_mut(), CIPHER.as_ptr(), BY_NAME.as_ptr());
        if !named.is_null() {
            let provider = EVP_CIPHER_get0_provider(named);
            if is_fips(provider) {
                facts.loaded = true;
                facts.version = version_of(provider);
                facts.self_test = passes_self_test(provider);
            }
            EVP_CIPHER_free(named);
        }
        facts.required = EVP_default_properties_is_fips_enabled(null_mut()) == 1;
        // no property query, as SQLCipher asks
        let none = std::ptr::null::<c_char>();
        let served = [
            (
                "cipher",
                from_fips(
                    EVP_CIPHER_fetch(null_mut(), CIPHER.as_ptr(), none),
                    EVP_CIPHER_get0_provider,
                    EVP_CIPHER_free,
                ),
            ),
            (
                "digest",
                from_fips(
                    EVP_MD_fetch(null_mut(), DIGEST.as_ptr(), none),
                    EVP_MD_get0_provider,
                    EVP_MD_free,
                ),
            ),
            (
                "mac",
                from_fips(
                    EVP_MAC_fetch(null_mut(), MAC.as_ptr(), none),
                    EVP_MAC_get0_provider,
                    EVP_MAC_free,
                ),
            ),
            (
                "random",
                from_fips(
                    EVP_RAND_fetch(null_mut(), RANDOM.as_ptr(), none),
                    EVP_RAND_get0_provider,
                    EVP_RAND_free,
                ),
            ),
        ];
        facts.strays = served.iter().filter(|(_, yes)| !yes).map(|(what, _)| *what).collect();
        // the failed fetches above leave entries in this thread's error queue
        ERR_clear_error();
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Facts {
        Facts {
            loaded: true,
            version: Some("3.5.9".into()),
            self_test: true,
            required: true,
            strays: Vec::new(),
        }
    }

    #[test]
    fn the_provider_in_force_passes() {
        assert_eq!(verdict(&good()), Ok(()));
    }

    #[test]
    fn nothing_known_is_refused_as_not_loaded() {
        assert_eq!(verdict(&Facts::default()), Err(Refusal::NotLoaded));
    }

    #[test]
    fn any_other_version_is_refused() {
        // 3.1.2 is validated too, and still refused: one version is accepted
        for version in [
            Some("3.5.10"),
            Some("3.5.8"),
            Some("3.1.2"),
            Some("3.5.9 "),
            Some(""),
            None,
        ] {
            let facts = Facts {
                version: version.map(str::to_string),
                ..good()
            };
            assert_eq!(verdict(&facts), Err(Refusal::Version), "{version:?}");
        }
    }

    #[test]
    fn a_failed_self_test_is_refused() {
        let facts = Facts {
            self_test: false,
            ..good()
        };
        assert_eq!(verdict(&facts), Err(Refusal::SelfTest));
    }

    #[test]
    fn a_provider_that_is_loaded_but_not_required_is_refused() {
        // with the default provider beside it, SQLCipher's fetches stray as well
        let facts = Facts {
            required: false,
            strays: vec!["cipher", "digest", "mac", "random"],
            ..good()
        };
        assert_eq!(verdict(&facts), Err(Refusal::NotRequired));
    }

    #[test]
    fn one_fetch_served_elsewhere_is_refused() {
        let facts = Facts {
            strays: vec!["random"],
            ..good()
        };
        assert_eq!(verdict(&facts), Err(Refusal::Other));
    }

    #[test]
    fn each_refusal_has_its_own_name() {
        let all = [
            Refusal::NotLoaded,
            Refusal::Version,
            Refusal::SelfTest,
            Refusal::NotRequired,
            Refusal::Other,
        ];
        let mut codes: Vec<_> = all.iter().map(|r| r.code()).collect();
        assert!(codes.iter().all(|c| c.starts_with("provider_")));
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
    }
}
