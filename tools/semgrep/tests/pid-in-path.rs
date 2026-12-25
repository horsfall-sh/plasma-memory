// Fixture for the rule of the same name. It is parsed, never compiled.

fn before(work: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    // ruleid: pid-in-path
    work.join(format!("v{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)))
}

fn after(work: &Path) -> std::io::Result<PathBuf> {
    // ok: pid-in-path
    Ok(work.join(format!("v{}", nonce()?)))
}

fn log_line() -> String {
    // ok: pid-in-path
    format!("started, pid {}", std::process::id())
}

mod tests {
    fn in_a_test() -> PathBuf {
        // ok: pid-in-path
        std::env::temp_dir().join(format!("t-{}", std::process::id()))
    }
}
