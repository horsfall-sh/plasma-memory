// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! `alike(vector, question)`: the one function of our own that a statement can
//! call. The search by meaning needs every coarse vector of a scope and the fine
//! ones of the best; compared here, none leaves the store.
//!
//! It is the cosine of the angle between the two, from -1 to 1. `question` has four
//! bytes a number, little end first. `vector` has as many numbers, one byte each
//! (coarse) or four (fine): its length says which. One that cannot be compared (of
//! another length, without a direction) gives NULL. A question that cannot be is an
//! error, and so is a call from a view or a trigger.
//!
//! The service's tests compile this file too: their SQLite needs the function.

use rusqlite::functions::{Context, FunctionFlags};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Result};

/// So many sums run side by side, which the compiler turns into wide steps.
const LANES: usize = 16;
/// More numbers than this could overflow a sum of squares.
const MOST: usize = 1 << 16;

const NO_QUESTION: &str = "a question is numbers of four bytes each that have a direction";

struct Question {
    numbers: Vec<f32>,
    length: f64,
}

fn question(value: ValueRef<'_>) -> std::result::Result<Question, &'static str> {
    let ValueRef::Blob(bytes) = value else {
        return Err(NO_QUESTION);
    };
    let (fours, rest) = bytes.as_chunks::<4>();
    let numbers: Vec<f32> = fours.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let squares = numbers.iter().map(|x| f64::from(*x) * f64::from(*x));
    let length = squares.sum::<f64>().sqrt();
    // `is_normal` is false for nothing, for what is no number and for no end.
    if !rest.is_empty() || numbers.len() > MOST || !length.is_normal() {
        return Err(NO_QUESTION);
    }
    Ok(Question { numbers, length })
}

/// `stored` has as many numbers as the question, of `B` bytes each.
fn cosine<const B: usize>(question: &Question, stored: &[u8], number: impl Fn([u8; B]) -> f32) -> Option<f64> {
    let (mut both, mut own) = ([0.0_f32; LANES], [0.0_f32; LANES]);
    let mut add = |question: &[f32], stored: &[[u8; B]]| {
        let sums = both.iter_mut().zip(&mut own);
        for ((both, own), (q, s)) in sums.zip(question.iter().zip(stored)) {
            let s = number(*s);
            *both += q * s;
            *own += s * s;
        }
    };
    let (stored, _) = stored.as_chunks::<B>();
    let (many_stored, last_stored) = stored.as_chunks::<LANES>();
    let (many, last) = question.numbers.as_chunks::<LANES>();
    for (q, s) in many.iter().zip(many_stored) {
        add(q, s);
    }
    add(last, last_stored);
    let sum = |lanes: [f32; LANES]| -> f64 { lanes.iter().map(|x| f64::from(*x)).sum() };
    let length = sum(own).sqrt();
    let cosine = sum(both) / (question.length * length);
    (length.is_normal() && cosine.is_finite()).then_some(cosine)
}

fn alike(question: &Question, stored: &[u8]) -> Option<f64> {
    let many = question.numbers.len();
    if stored.len() == many {
        cosine(question, stored, |[byte]| f32::from(byte as i8))
    } else if stored.len() == many * 4 {
        cosine(question, stored, f32::from_le_bytes)
    } else {
        None
    }
}

fn called(ctx: &mut Context<'_>) -> Result<Option<f64>> {
    // Read once for the whole statement: it is the same value in every row.
    let question = ctx.get_or_create_aux(1, question)?;
    let ValueRef::Blob(stored) = ctx.get_raw(0) else {
        return Ok(None);
    };
    Ok(alike(&question, stored))
}

/// Give a connection the function.
pub fn teach(conn: &Connection) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_DIRECTONLY;
    conn.create_scalar_function("alike", 2, flags, called)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(numbers: &[f32]) -> Vec<u8> {
        numbers.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn taught() -> Connection {
        let conn = Connection::open_in_memory().expect("an in-memory SQLite");
        teach(&conn).expect("the function");
        conn
    }

    fn asked(stored: &[u8], question: &[u8]) -> Result<Option<f64>> {
        let sql = "SELECT alike(?1, ?2)";
        taught().query_row(sql, (stored, question), |row| row.get(0))
    }

    /// The same by the book, one number after the other.
    fn plain(question: &[f32], stored: &[f32]) -> f64 {
        let (mut both, mut q2, mut s2) = (0.0, 0.0, 0.0);
        for (q, s) in question.iter().zip(stored) {
            let (q, s) = (f64::from(*q), f64::from(*s));
            both += q * s;
            q2 += q * q;
            s2 += s * s;
        }
        both / (f64::sqrt(q2) * f64::sqrt(s2))
    }

    #[test]
    fn it_is_the_cosine_at_any_length() {
        for many in [1_i16, 15, 16, 17, 768, 771] {
            let q: Vec<f32> = (0..many).map(|i| (f32::from(i) * 0.37).sin() * 0.05 + 0.01).collect();
            let coarse: Vec<i8> = (0..many).map(|i| (i * 31 % 255 - 127) as i8).collect();
            let fine: Vec<f32> = coarse.iter().map(|x| f32::from(*x) * 0.0007).collect();
            let coarse: Vec<u8> = coarse.iter().map(|x| *x as u8).collect();
            let want = plain(&q, &fine);
            for stored in [coarse, bytes(&fine)] {
                let got = asked(&stored, &bytes(&q)).expect("an answer");
                let got = got.expect("they can be compared");
                assert!((got - want).abs() < 1e-6, "{many}: {got} {want}");
            }
        }
        assert_eq!(asked(&[127, 0], &bytes(&[2.0, 0.0])), Ok(Some(1.0)));
        assert_eq!(asked(&[129, 0], &bytes(&[2.0, 0.0])), Ok(Some(-1.0)));
    }

    #[test]
    fn a_vector_that_cannot_be_compared_gives_null() {
        let question = bytes(&[1.0, 2.0]);
        let none = [
            vec![],
            vec![1],
            vec![1, 2, 3],
            vec![0, 0],
            bytes(&[0.0, 0.0]),
            bytes(&[f32::NAN, 1.0]),
            bytes(&[f32::INFINITY, 1.0]),
            bytes(&[1.0, 2.0, 3.0]),
            vec![1; 7],
        ];
        for stored in none {
            assert_eq!(asked(&stored, &question), Ok(None), "{stored:?}");
        }
        let sql = "SELECT alike(NULL, ?1) IS NULL AND alike('ab', ?1) IS NULL";
        let both = taught().query_row(sql, [&question], |row| row.get::<_, bool>(0));
        assert_eq!(both, Ok(true));
    }

    #[test]
    fn a_question_that_cannot_be_compared_is_an_error() {
        let none = [
            bytes(&[0.0, 0.0]),
            bytes(&[1.0, f32::NAN]),
            bytes(&[1.0, f32::INFINITY]),
            vec![0, 0, 128, 63, 0],
            vec![],
        ];
        for question in none {
            assert!(asked(&[1, 2], &question).is_err(), "{question:?}");
        }
    }

    /// Each row has its own vector and all have the one question.
    #[test]
    fn it_orders_the_rows_of_a_table() {
        let conn = taught();
        conn.execute_batch(
            "CREATE TABLE v (n INTEGER, b BLOB);
             INSERT INTO v VALUES (1, x'007F'), (2, x'7F7F'), (3, x'7F00'), (4, x'00'), (5, x'8100');",
        )
        .expect("a table");
        let sql = "SELECT n FROM v WHERE alike(b, ?1) IS NOT NULL ORDER BY alike(b, ?1) DESC";
        let mut rows = conn.prepare(sql).expect("a statement");
        let order: Vec<i64> = rows
            .query_map([bytes(&[1.0, 0.0])], |row| row.get(0))
            .expect("rows")
            .map(|n| n.expect("a number"))
            .collect();
        assert_eq!(order, [3, 2, 1, 5]);
    }

    #[test]
    fn nothing_kept_in_the_file_can_call_it() {
        let conn = taught();
        conn.execute_batch("CREATE VIEW w AS SELECT alike(x'01', x'0000803F') AS a")
            .expect("a view");
        let read = conn.query_row("SELECT a FROM w", [], |row| row.get::<_, Option<f64>>(0));
        assert!(read.is_err(), "{read:?}");
    }
}
