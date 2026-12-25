// Fixture for the rule of the same name. It is parsed, never compiled.

// ruleid: clock-read-twice
fn before(&mut self, job: &Job) -> Outcome {
    if job.kind == Kind::Save {
        if let Some(g) = self.check.as_ref() {
            let Ok(now) = self.source.clock() else {
                return Outcome::Denied(ReasonCode::NoClock);
            };
            g.check(now);
        }
    }
    match self.source.run(job) {
        Ok(view) => Outcome::Done(view),
        Err(_) => {
            let day = self.source.clock().map(|n| n.day).unwrap_or(0);
            Outcome::Unknown(day)
        }
    }
}

// ruleid: clock-read-twice
fn before_system_time() -> bool {
    let a = SystemTime::now();
    let b = SystemTime::now();
    a == b
}

// ok: clock-read-twice
fn after(&mut self, job: &Job) -> Outcome {
    let Ok(now) = self.source.clock() else {
        return Outcome::Denied(ReasonCode::NoClock);
    };
    match self.source.run(job) {
        Ok(view) => Outcome::Done(view),
        Err(_) => Outcome::Unknown(now.day),
    }
}

// ok: clock-read-twice
fn one_read_each(&self) -> u64 {
    self.source.clock()
}

mod tests {
    // ok: clock-read-twice
    fn in_a_test() {
        assert_eq!(b.clock(), b.clock());
    }
}
