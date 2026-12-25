// Fixture for the rule of the same name. It is parsed, never compiled.

// ruleid: child-wait-no-limit
fn before(data: &[u8]) -> Result<(), Refuse> {
    let mut child = Command::new(SSH_KEYGEN)
        .args(["-Y", "verify"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|_| Refuse::Tool)?;
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(data);
    }
    match child.wait() {
        Ok(st) if st.success() => Ok(()),
        _ => Err(Refuse::BadSig),
    }
}

// ok: child-wait-no-limit
fn after() -> Result<(), Refuse> {
    let mut child = Command::new(SSH_KEYGEN).spawn().map_err(|_| Refuse::Tool)?;
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if let Ok(Some(st)) = child.try_wait() {
            return if st.success() { Ok(()) } else { Err(Refuse::BadSig) };
        }
        std::thread::sleep(STEP);
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(Refuse::Tool)
}

// ok: child-wait-no-limit
fn curl_has_its_own_limit() -> Option<Output> {
    let child = Command::new("curl").args(["-sS", "--max-time", "20"]).spawn().ok()?;
    child.wait_with_output().ok()
}
