// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The image's start script, `start.sh`.
//!
//! The script installs the module on the machine it runs on, writes the
//! OpenSSL configuration and then becomes the store. It runs at every start,
//! because the result of the install may not be carried in the image.
//!
//! Four cases use stand-ins for `openssl` and for the store, so they need
//! nothing from the machine. The last one uses the real module and the real
//! store; with no module on the machine it fails and says so, and it never
//! passes unrun.
//!
//! The script's three paths are fixed, with nothing to override. A case runs a
//! copy in which those three lines, and nothing else, name its own files.

#![cfg(not(target_family = "wasm"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/start.sh");
const BIN: &str = env!("CARGO_BIN_EXE_plasma-memory-store");
const LINE: &str = "plasma-memory-store: uses the FIPS validated OpenSSL provider";

/// A fresh directory for one case.
fn scratch(case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("memstore-script-{}-{case}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes).lines().map(str::to_string).collect()
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

/// A copy of the script whose three fixed paths name this case's files.
fn script(dir: &Path, openssl: &Path, module: &Path, store: &Path) -> PathBuf {
    let text = std::fs::read_to_string(SCRIPT).expect("start.sh is beside Cargo.toml");
    let mut seen = [0; 3];
    let mut copy = String::new();
    for line in text.lines() {
        let ours = [("OPENSSL", openssl), ("MODULE", module), ("STORE", store)];
        let hit = ours
            .iter()
            .position(|(name, _)| line.starts_with(&format!("{name}=/usr/local/")));
        match hit {
            Some(i) => {
                seen[i] += 1;
                copy.push_str(&format!("{}='{}'\n", ours[i].0, ours[i].1.display()));
            }
            None => {
                copy.push_str(line);
                copy.push('\n');
            }
        }
    }
    assert_eq!(seen, [1, 1, 1], "each fixed path is set once");
    file(dir, "start.sh", &copy)
}

/// A stand-in for `openssl`: it records how it was called, then does `then`.
fn openssl(dir: &Path, then: &str) -> PathBuf {
    let log = dir.join("openssl.log");
    file(
        dir,
        "openssl",
        &format!(
            "#!/bin/sh\n\
             {{ echo \"args: $*\"; echo \"conf: ${{OPENSSL_CONF-unset}}\"; \
             echo \"modules: ${{OPENSSL_MODULES-unset}}\"; }} >> '{}'\n\
             {then}\n",
            log.display()
        ),
    )
}

/// What a real install does, as far as the script can tell: it writes `-out`.
const INSTALLS: &str = "while [ $# -gt 1 ]; do [ \"$1\" = -out ] && echo '[fips_sect]' > \"$2\"; shift; done";

/// A stand-in for the store: it records that it ran, and with what.
fn store(dir: &Path) -> PathBuf {
    let log = dir.join("store.log");
    file(
        dir,
        "store",
        &format!(
            "#!/bin/sh\n\
             {{ echo \"args: $*\"; echo \"conf: ${{OPENSSL_CONF-unset}}\"; \
             echo \"modules: ${{OPENSSL_MODULES-unset}}\"; }} >> '{}'\n\
             exit 7\n",
            log.display()
        ),
    )
}

/// The stand-ins are run with `sh`, so no file here needs its execute bit.
fn run(script: &Path, fips_dir: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new("sh");
    command.arg(script).args(args);
    command.env("OPENSSL_CONF", "/the/callers/own.cnf");
    command.env("OPENSSL_MODULES", "/the/callers/own/modules");
    match fips_dir {
        Some(dir) => command.env("MEMSTORE_FIPS_DIR", dir),
        None => command.env_remove("MEMSTORE_FIPS_DIR"),
    };
    command.output().expect("sh starts")
}

/// A copy of the script on stand-ins that are themselves run through `sh`.
fn on_stand_ins(dir: &Path, then: &str) -> PathBuf {
    let openssl = wrapper(dir, "openssl-run", &openssl(dir, then));
    let store = wrapper(dir, "store-run", &store(dir));
    script(dir, &openssl, &dir.join("fips.so"), &store)
}

/// An executable that runs `target` with `sh`. The execute bit is set here,
/// once, so the stand-ins themselves stay plain text.
fn wrapper(dir: &Path, name: &str, target: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = file(
        dir,
        name,
        &format!("#!/bin/sh\nexec sh '{}' \"$@\"\n", target.display()),
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The script stopped with exit 2, this is its last line, and the store never ran.
fn refused(dir: &Path, out: &Output, code: &str) {
    let said = lines(&out.stderr);
    assert_eq!(
        said.last().map(String::as_str),
        Some(format!("plasma-memory-store: {code}").as_str()),
        "{said:?}"
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "nothing on stdout");
    assert!(!dir.join("store.log").exists(), "the store was started");
}

#[test]
fn a_directory_that_is_not_there_is_refused_before_anything_runs() {
    let dir = scratch("no-dir");
    let script = on_stand_ins(&dir, INSTALLS);
    let out = run(&script, Some(&dir.join("absent")), &[]);
    refused(&dir, &out, "provider_dir");
    assert_eq!(lines(&out.stderr).len(), 1);
    assert!(!dir.join("openssl.log").exists(), "openssl was run");
}

#[test]
fn a_directory_given_as_a_relative_path_is_refused() {
    let dir = scratch("relative");
    let script = on_stand_ins(&dir, INSTALLS);
    let out = Command::new("sh")
        .arg(&script)
        .current_dir(&dir)
        .env("MEMSTORE_FIPS_DIR", ".")
        .output()
        .expect("sh starts");
    refused(&dir, &out, "provider_dir");
    assert!(!dir.join("openssl.log").exists(), "openssl was run");
}

#[test]
fn a_failed_install_is_refused_and_nothing_of_an_earlier_start_is_left() {
    let dir = scratch("install-fails");
    let fips = dir.join("fips");
    std::fs::create_dir(&fips).unwrap();
    file(&fips, "fipsmodule.cnf", "from an earlier start\n");
    file(&fips, "openssl.cnf", "from an earlier start\n");
    let script = on_stand_ins(&dir, "echo 'self test failed' >&2; exit 1");
    let out = run(&script, Some(&fips), &[]);
    refused(&dir, &out, "provider_install");
    assert_eq!(
        lines(&out.stderr),
        ["self test failed", "plasma-memory-store: provider_install"],
        "the reason openssl gave is kept for the log"
    );
    assert!(!fips.join("fipsmodule.cnf").exists());
    assert!(!fips.join("openssl.cnf").exists());
}

#[test]
fn the_install_runs_on_the_module_with_no_configuration_and_the_store_gets_the_new_one() {
    let dir = scratch("installs");
    let fips = dir.join("fips");
    std::fs::create_dir(&fips).unwrap();
    let script = on_stand_ins(&dir, INSTALLS);
    let out = run(&script, Some(&fips), &["one", "two words"]);

    // The script became the store: the store's exit code, and not a word of its own.
    assert_eq!(out.status.code(), Some(7));
    assert!(out.stderr.is_empty(), "{:?}", lines(&out.stderr));
    assert!(out.stdout.is_empty());

    let module = dir.join("fips.so");
    let installed = std::fs::read(dir.join("openssl.log")).unwrap();
    assert_eq!(
        lines(&installed),
        [
            format!(
                "args: fipsinstall -pedantic -module {} -out {}",
                module.display(),
                fips.join("fipsmodule.cnf").display()
            ),
            "conf: /dev/null".to_string(),
            format!("modules: {}", dir.display()),
        ]
    );

    let conf = fips.join("openssl.cnf");
    let started = std::fs::read(dir.join("store.log")).unwrap();
    assert_eq!(
        lines(&started),
        [
            "args: one two words".to_string(),
            format!("conf: {}", conf.display()),
            format!("modules: {}", dir.display()),
        ]
    );

    let wanted = format!(
        "config_diagnostics = 1\n\
         openssl_conf = openssl_init\n\
         .include {}\n\
         [openssl_init]\n\
         providers = provider_sect\n\
         alg_section = algorithm_sect\n\
         [provider_sect]\n\
         fips = fips_sect\n\
         base = base_sect\n\
         [base_sect]\n\
         activate = 1\n\
         [algorithm_sect]\n\
         default_properties = fips=yes\n",
        fips.join("fipsmodule.cnf").display()
    );
    assert_eq!(std::fs::read_to_string(&conf).unwrap(), wanted);
}

#[test]
fn with_the_real_module_the_store_the_script_starts_says_which_provider_it_uses() {
    // The file `MEMSTORE_FIPS_ENV` names sits beside the `usr/local` it sets the paths for.
    let env = PathBuf::from(std::env::var_os("MEMSTORE_FIPS_ENV").unwrap_or_default());
    let root = env.parent().unwrap_or(Path::new("")).join("usr/local");
    let openssl = root.join("bin/openssl");
    let module = root.join("lib64/ossl-modules/fips.so");
    assert!(
        openssl.is_file() && module.is_file(),
        "NOT RUN: MEMSTORE_FIPS_ENV names no file beside an OpenSSL 3.5.9 with its FIPS module \
         ({root:?})"
    );

    let dir = scratch("real");
    let fips = dir.join("fips");
    std::fs::create_dir(&fips).unwrap();
    let script = script(&dir, &openssl, &module, Path::new(BIN));
    let mut command = Command::new("sh");
    command.arg(&script).env("MEMSTORE_FIPS_DIR", &fips);
    command.env("LD_LIBRARY_PATH", root.join("lib64"));
    for name in [
        "MEMSTORE_DB",
        "MEMSTORE_KEY_FILE",
        "MEMSTORE_TOKEN_FILE",
        "MEMSTORE_LISTEN",
        "MEMSTORE_BACKUP_TOKEN_FILE",
    ] {
        command.env_remove(name);
    }
    let out = command.output().expect("sh starts");

    // Past the start check, the store stops at its first missing setting.
    assert_eq!(
        lines(&out.stderr),
        [LINE, "plasma-memory-store: MEMSTORE_DB must be set"]
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(fips.join("fipsmodule.cnf").is_file());
}
