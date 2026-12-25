// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The store as the service reaches it: Spin's SQLite interface, which the
//! runtime configuration points at the store process.

use crate::sqlstore::{Db, Fault, Val};
use spin_sdk::sqlite::{Connection, Value};

/// The database label asked for. The manifest grants it; the runtime
/// configuration must name it too, or Spin does not start the application.
/// Not `default`: Spin would give that one a plain local file.
pub const DATABASE: &str = "memory";

/// One connection is one stream at the store, so a transaction lives and dies
/// with it: the calls of one act go through one of these.
pub struct SpinDb(Connection);

impl SpinDb {
    pub async fn open() -> Result<SpinDb, Fault> {
        Connection::open(DATABASE).await.map(SpinDb).map_err(down)
    }

    async fn run(&self, sql: &'static str, params: Vec<Val>) -> Result<Vec<Vec<Val>>, Fault> {
        once_more(async || self.send(sql, params.clone()).await).await
    }

    async fn send(&self, sql: &'static str, params: Vec<Val>) -> Result<Vec<Vec<Val>>, Fault> {
        let result = self
            .0
            .execute(sql, params.into_iter().map(outward))
            .await
            .map_err(down)?;
        // `collect` reads every row and then the statement's own verdict: an
        // error that comes after the first answer is only seen there.
        let rows = result.collect().await.map_err(down)?;
        Ok(rows
            .into_iter()
            .map(|row| row.values.into_iter().map(inward).collect())
            .collect())
    }
}

impl Db for SpinDb {
    async fn exec(&self, sql: &'static str, params: Vec<Val>) -> Result<(), Fault> {
        self.run(sql, params).await.map(|_| ())
    }

    async fn rows(&self, sql: &'static str, params: Vec<Val>) -> Result<Vec<Vec<Val>>, Fault> {
        self.run(sql, params).await
    }
}

/// The words of a request that ended while the store's name was looked up.
const NAME_NOT_FOUND: &str = "error trying to connect: dns error";

/// Send, and once more if the store's name could not be looked up: that comes
/// before the connection, so the store has seen nothing of the request, and
/// even the end of a transaction may be sent again on the same stream. After
/// any other fault it may have arrived, and it is not repeated.
async fn once_more<T>(send: impl AsyncFn() -> Result<T, Fault>) -> Result<T, Fault> {
    match send().await {
        Err(Fault::Down(why)) if why.contains(NAME_NOT_FOUND) => {
            eprintln!("memory store: one more try after: {why}");
            send().await
        }
        done => done,
    }
}

fn down(e: spin_sdk::sqlite::Error) -> Fault {
    Fault::Down(e.to_string())
}

fn outward(value: Val) -> Value {
    match value {
        Val::Null => Value::Null,
        Val::Int(i) => Value::Integer(i),
        Val::Real(x) => Value::Real(x),
        Val::Text(s) => Value::Text(s),
        Val::Blob(b) => Value::Blob(b),
    }
}

fn inward(value: Value) -> Val {
    match value {
        Value::Null => Val::Null,
        Value::Integer(i) => Val::Int(i),
        Value::Real(x) => Val::Real(x),
        Value::Text(s) => Val::Text(s),
        Value::Blob(b) => Val::Blob(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlstore::tests::run;
    use std::cell::Cell;

    /// What the runtime says when a name lookup fails.
    const NOT_FOUND: &str = concat!(
        r#"Error::Io("Hrana: `http error: `error trying to connect: dns error: "#,
        r#"failed to lookup address information: Try again``")"#
    );

    /// The answer a statement gets when its tries end as `ends` says, and how
    /// many tries there were.
    fn tried(ends: &[Result<i64, &str>]) -> (Result<i64, Fault>, usize) {
        let tries = Cell::new(0);
        let answer = run(once_more(async || {
            let end = ends[tries.get()];
            tries.set(tries.get() + 1);
            end.map_err(|why| Fault::Down(why.to_string()))
        }));
        (answer, tries.get())
    }

    #[test]
    fn a_statement_whose_name_lookup_failed_is_sent_once_more() {
        assert_eq!(tried(&[Err(NOT_FOUND), Ok(7)]), (Ok(7), 2));
        let lost = Err(Fault::Down(NOT_FOUND.to_string()));
        assert_eq!(tried(&[Err(NOT_FOUND), Err(NOT_FOUND)]), (lost, 2));
    }

    #[test]
    fn a_statement_that_may_have_arrived_is_not_sent_again() {
        assert_eq!(tried(&[Ok(7)]), (Ok(7), 1));
        for why in [
            "error trying to connect: tcp connect error: Connection refused (os error 111)",
            "connection closed before message completed",
            "operation timed out",
            "database is locked",
        ] {
            let lost = Err(Fault::Down(why.to_string()));
            assert_eq!(tried(&[Err(why)]), (lost, 1), "{why}");
        }
    }

    #[test]
    fn each_kind_of_value_crosses_both_ways() {
        for value in [
            Val::Null,
            Val::Int(-7),
            Val::Real(0.5),
            Val::Text("made up".into()),
            Val::Blob(vec![0, 255]),
        ] {
            assert_eq!(inward(outward(value.clone())), value);
        }
    }
}
