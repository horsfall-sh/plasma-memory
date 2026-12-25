# plasma-memory-store

The encrypted file behind the memory service (SQLite + SQLCipher).

## Start check

The program uses the FIPS validated OpenSSL provider, or it does not start. The
check (`src/provider.rs`) runs first, before any setting, the key or the file is
read. SQLCipher cannot say which provider served it, so libcrypto is asked. On
success the program prints one line:

```text
plasma-memory-store: uses the FIPS validated OpenSSL provider
```

The line is short on purpose. In full: the store uses the FIPS 140-3 validated
OpenSSL FIPS Provider 3.5.9 (CMVP #5586), operated outside its tested
environment. Those last words stay until someone has compared the image's
operating system and processor with the operational environments listed on the
certificate; nobody has. The store itself is not validated. It uses a validated
module, and the check proves only that this module is the one in force.

Otherwise it prints one of these and exits with status 2:

| Error | Meaning |
|---|---|
| `provider_not_loaded` | no provider named `fips` answers: no configuration, a broken one, or no module |
| `provider_version` | the provider is not version 3.5.9 |
| `provider_self_test` | the provider is not running, or its self-test failed |
| `provider_not_required` | the default properties do not hold `fips=yes`, so another provider can answer |
| `provider_other` | the cipher, digest, HMAC or random generator SQLCipher takes is not served by the provider |

The check loads nothing itself. The machine supplies libcrypto, the provider
module and an OpenSSL configuration that activates the provider and sets
`default_properties = fips=yes`.

Tests: `tests/start_check.rs` starts the real program once per case. The
refusals for a missing, empty or broken configuration and for a missing module
run anywhere. The success line needs the real provider: the test takes it from
the file named in `MEMSTORE_FIPS_ENV`, and fails,
never skips, when there is none. So does the refusal of a provider that is
loaded but not required. A wrong version, a failed self-test and a fetch served
by another provider are tested on the decision alone (`verdict`), not on a real
module.

### In the image: `start.sh`

The image starts the program through `start.sh`. At every start the script
installs the module on the machine it runs on (`openssl fipsinstall -pedantic`),
writes the OpenSSL configuration into the same directory, points the program at
it and becomes the program. The result of the install is never part of the image
and is never copied between machines.

The directory is `MEMSTORE_FIPS_DIR` (default `/run/plasma-memory-store`). It
must be writable; a deployment with a read-only file system mounts an empty
volume there. The paths of `openssl`, the module and the program are fixed.

The script stops with one line and status 2, before the program starts, in two
cases. In every other case the start check above decides.

| Error | Meaning |
|---|---|
| `provider_dir` | `MEMSTORE_FIPS_DIR` is not a plain absolute path to a directory that can be written |
| `provider_install` | the install failed: the module is missing, was changed, or failed its self-test |

Tests: `tests/start_script.rs`. Four cases run the script on stand-ins for
`openssl` and the program. One runs it on the real module and the real program,
and fails, never skips, when the machine has no module.

## Copies for the backup

With `MEMSTORE_BACKUP_TOKEN_FILE` set the program gives copies of its file to
whoever sends that token. It says so once at the start ("gives copies to the
backup job"). Without the setting the calls answer 401. The service's token does
not open them, and the backup token opens nothing else.

| Call | Answer |
|---|---|
| `/backup/make` | prepares one copy and gives its size, its SHA-256 and, for each table, the rows and a hash of them |
| `/backup/part` with `{"at": N}` | up to 4 MiB of it, from byte N |
| `/backup/drop` | removes it |

The copy is encrypted with the store's key and lies beside the file until it is
dropped. One is held at a time.

`plasma-memory-store check COPY WRITTEN` opens a copy with the key in
`MEMSTORE_KEY_FILE` and compares it with the answer of `/backup/make`, saved as
`WRITTEN`. It prints a line for each table and one result, never a record. It
ends with 0 for `RESTORE pass=yes` and with 2 for `pass=no`. The job that asks for
the copy and keeps it is yours to write.

## Licence

This crate is AGPL-3.0-only (`LICENSE`).
Copyright 2026 James Horsfall.
Code that is not linked with it is not affected.

## Parts that come from plasma-core

From plasma-core `99946d81`, `store/plasma-core-store-server/src/`, unless the
row names another place and commit. All changed 2026-12.

| File here | plasma-core file | What |
|---|---|---|
| `src/http.rs` | `http.rs` | the HTTP server |
| `src/wire.rs` | `protocol.rs` | the request and answer types |
| `src/main.rs` | `main.rs` | the signal handling only |
| `src/server.rs` | `lib.rs` | some lines only |
| `src/provider.rs` | `crypto/plasma-core-ossl-fips/src/lib.rs`, `src/ffi.rs` (at `93d2c060`) | the provider check and the libcrypto declarations |

Security fixes in these parts go both ways: when one of the plasma-core files
above is fixed, check the file here, and report a flaw found here to
plasma-core.
