// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall
// Adapted from plasma-core 99946d81, store/plasma-core-store-server/src/protocol.rs, changed 2026-12.

//! The hrana v3 subset Spin's database client sends, as types that refuse
//! anything else. Every request type is `deny_unknown_fields`: a field never
//! seen is a refusal, not something ignored.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use serde::{Deserialize, Serialize};

/// `POST /v3/pipeline` body.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineReq {
    #[serde(default)]
    pub baton: Option<String>,
    pub requests: Vec<StreamReq>,
}

/// `POST /v3/cursor` body.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CursorReq {
    #[serde(default)]
    pub baton: Option<String>,
    pub batch: Batch,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum StreamReq {
    Batch { batch: Batch },
    GetAutocommit {},
    Close {},
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub steps: Vec<BatchStep>,
    /// Null in every recorded request; a value would mean replication.
    #[serde(default)]
    pub replication_index: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchStep {
    #[serde(default)]
    pub condition: Option<Cond>,
    pub stmt: Stmt,
}

/// The only condition the client makes: "step *n* succeeded".
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Cond {
    Ok { step: u32 },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stmt {
    pub sql: String,
    #[serde(default)]
    pub sql_id: Option<i32>,
    #[serde(default)]
    pub args: Vec<Value>,
    #[serde(default)]
    pub named_args: Vec<serde_json::Value>,
    #[serde(default)]
    pub want_rows: Option<bool>,
    #[serde(default)]
    pub replication_index: Option<u64>,
}

/// A SQLite value on the wire. Integers travel as decimal strings and blobs as
/// base64 (sent unpadded; padding is accepted).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Value, D::Error> {
        use serde::de::Error as _;
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
        enum Wire {
            Null,
            Integer { value: String },
            Float { value: f64 },
            Text { value: String },
            Blob { base64: String },
        }
        Ok(match Wire::deserialize(de)? {
            Wire::Null => Value::Null,
            Wire::Integer { value } => Value::Integer(
                value
                    .parse()
                    .map_err(|_| D::Error::custom("integer must be a decimal string"))?,
            ),
            Wire::Float { value } => Value::Float(value),
            Wire::Text { value } => Value::Text(value),
            Wire::Blob { base64 } => Value::Blob(
                STANDARD_NO_PAD
                    .decode(base64.trim_end_matches('='))
                    .map_err(|_| D::Error::custom("blob must be base64"))?,
            ),
        })
    }
}

impl Serialize for Value {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut m = ser.serialize_map(None)?;
        match self {
            Value::Null => m.serialize_entry("type", "null")?,
            Value::Integer(i) => {
                m.serialize_entry("type", "integer")?;
                m.serialize_entry("value", &i.to_string())?;
            }
            Value::Float(f) => {
                m.serialize_entry("type", "float")?;
                m.serialize_entry("value", f)?;
            }
            Value::Text(s) => {
                m.serialize_entry("type", "text")?;
                m.serialize_entry("value", s)?;
            }
            Value::Blob(b) => {
                m.serialize_entry("type", "blob")?;
                m.serialize_entry("base64", &STANDARD_NO_PAD.encode(b))?;
            }
        }
        m.end()
    }
}

#[derive(Debug, Serialize)]
pub struct PipelineResp {
    pub baton: Option<String>,
    pub base_url: Option<String>,
    pub results: Vec<StreamResult>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamResult {
    Ok { response: StreamResp },
    Error { error: Error },
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamResp {
    Batch { result: BatchResult },
    GetAutocommit { is_autocommit: bool },
    Close {},
}

#[derive(Debug, Serialize)]
pub struct BatchResult {
    pub step_results: Vec<Option<StmtResult>>,
    pub step_errors: Vec<Option<Error>>,
}

/// Every field the client's reader needs, the ones it then ignores included.
#[derive(Debug, Serialize)]
pub struct StmtResult {
    pub cols: Vec<Col>,
    pub rows: Vec<Vec<Value>>,
    pub affected_row_count: u64,
    pub last_insert_rowid: Option<String>,
    pub rows_read: u64,
    pub rows_written: u64,
    pub query_duration_ms: f64,
}

#[derive(Debug, Serialize)]
pub struct Col {
    pub name: Option<String>,
    pub decltype: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Error {
    pub message: String,
    /// A SQLite code (`SQLITE_CONSTRAINT`, …) or `MEMSTORE_REFUSED`.
    pub code: String,
}

impl Error {
    pub fn new(code: &str, message: impl Into<String>) -> Error {
        Error {
            message: message.into(),
            code: code.to_string(),
        }
    }
}

/// The lines of a cursor answer after its first.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CursorEntry {
    StepBegin {
        step: u32,
        cols: Vec<Col>,
    },
    Row {
        row: Vec<Value>,
    },
    StepEnd {
        affected_row_count: u64,
        last_inserted_rowid: Option<String>,
    },
    StepError {
        step: u32,
        error: Error,
    },
    Error {
        error: String,
    },
}

/// The first line of a cursor answer.
#[derive(Debug, Serialize)]
pub struct CursorHead {
    pub baton: Option<String>,
    pub base_url: Option<String>,
}
