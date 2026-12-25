// Fixture for the rule of the same name. It is parsed, never compiled.

fn before(dir: &Path, name: &str, body: &[u8]) -> std::io::Result<()> {
    // ruleid: fixed-temp-name
    let tmp = dir.join(format!(".{name}.tmp"));
    let mut f = fs::File::create(&tmp)?;
    f.write_all(body)?;
    f.sync_all()?;
    fs::rename(&tmp, dir.join(name))
}

fn after(dir: &Path, name: &str, body: &[u8]) -> std::io::Result<()> {
    // ok: fixed-temp-name
    let tmp = dir.join(format!(".{name}.{}.tmp", nonce()?));
    let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    f.write_all(body)?;
    f.sync_all()?;
    fs::rename(&tmp, dir.join(name))
}

mod tests {
    fn in_a_test(d: &Path) {
        // ok: fixed-temp-name
        let t = d.join(format!(".{FILE}.tmp"));
    }
}
