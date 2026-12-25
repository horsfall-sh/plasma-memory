// Fixture for the rule of the same name. It is parsed, never compiled.

fn before(cache: &Path, index: &[u8], sig: &[u8], sha: &str) -> bool {
    fs::create_dir_all(cache).is_ok()
        // ruleid: several-files-one-step
        && put(cache, "index.json", index).is_ok()
        && put(cache, "index.sum", sig).is_ok()
        && put(cache, "index.sha256", sha.as_bytes()).is_ok()
}

fn after(cache: &Path, index: &[u8], sig: &[u8]) -> bool {
    // ok: several-files-one-step
    fs::create_dir_all(cache).is_ok() && put(cache, "index.bundle", &bundle(index, sig)).is_ok()
}
