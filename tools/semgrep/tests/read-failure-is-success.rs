// Fixture for the rule of the same name. It is parsed, never compiled.

fn before(r: std::io::Result<usize>) -> Result<Outcome, String> {
    match r {
        // ruleid: read-failure-is-success
        Ok(0) | Err(_) => return Ok(Outcome::HandedOver),
        Ok(_) => {}
    }
    Err("answered".into())
}

fn before_other_order(r: std::io::Result<usize>) -> Result<Outcome, String> {
    match r {
        // ruleid: read-failure-is-success
        Err(_) | Ok(0) => Ok(Outcome::HandedOver),
        Ok(_) => Err("answered".into()),
    }
}

fn after(r: std::io::Result<usize>) -> Result<Outcome, String> {
    match r {
        // ok: read-failure-is-success
        Ok(0) | Err(_) => return confirm_handover(),
        Ok(_) => {}
    }
    Err("answered".into())
}

fn read_loop(mut s: impl std::io::Read, buf: &mut [u8]) {
    loop {
        match s.read(buf) {
            // ok: read-failure-is-success
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}
