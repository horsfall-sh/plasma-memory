// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The forms of an answer, over HTTP and over MCP.

use crate::sqlstore::Fault;
use http::header;
use serde_json::{Value, json};
use spin_sdk::http::{HeaderMap, HeaderValue, StatusCode};

pub type Reply = (StatusCode, HeaderMap, String);

pub fn resp(status: StatusCode, kind: &'static str, body: String) -> Reply {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    (status, headers, body)
}

pub fn json_resp(v: &Value) -> Reply {
    resp(StatusCode::OK, "application/json", v.to_string())
}

/// A refusal of a door that is no tool: one word of why.
pub fn said(status: StatusCode, why: &str) -> Reply {
    resp(status, "application/json", json!({ "error": why }).to_string())
}

/// A setting or a file is wrong. What is wrong is for the log and not for the
/// caller.
pub fn settings_error(detail: &str) -> Reply {
    eprintln!("settings: {detail}");
    let body = "server settings error".into();
    resp(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", body)
}

/// What a tool says.
pub fn tool_text(s: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": s }], "isError": false })
}

/// What a tool says that changed the record `key`. The key travels as a value
/// beside the text, so that no program has to read it out of a sentence.
pub fn tool_record(s: &str, key: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": s }],
        "isError": false,
        "structuredContent": { "key": key },
    })
}

pub fn rpc_error(id: &Value, code: i32, msg: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })
}

/// The store's fault as a caller is told it: a code. What the store or the
/// network said goes to the log.
pub fn fault(done: &str, f: &Fault) -> String {
    if let Fault::Down(why) = f {
        eprintln!("store: {why}");
    }
    format!("{done}, the store: {}", f.code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_is_told_as_a_code() {
        let told = fault("not saved", &Fault::Down("a name server at an address".into()));
        assert!(told.starts_with("not saved, the store: "), "{told}");
        assert!(!told.contains("address"), "{told}");
        assert_eq!(
            fault("not saved", &Fault::Refused("id_taken")),
            "not saved, the store: id_taken"
        );
    }

    #[test]
    fn a_wrong_setting_is_not_told_to_the_caller() {
        let (status, _, body) = settings_error("line 3 of the callers");
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!body.contains("callers"));
    }

    #[test]
    fn a_changed_record_is_named_beside_the_text() {
        let v = tool_record("stored", "mem:garden:00ab");
        assert_eq!(v["structuredContent"]["key"], "mem:garden:00ab");
        assert_eq!(v["content"][0]["text"], "stored");
    }
}
