// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! Embedding behind a trait so Branch A (Spin AI host) and Branch B
//! (external Ollama, current) are swappable without touching the pipeline.

use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use http_body_util::BodyExt;
use spin_sdk::http::{FullBody, send};

pub trait Embedder {
    async fn embed(&self, text: &str) -> Result<Vec<f32>>;
}

/// Branch B: EmbeddingGemma served by Ollama, reached via Spin outbound HTTP.
/// Reachability is gated by `allowed_outbound_hosts` in spin.toml.
pub struct OllamaEmbedder {
    pub base_url: String,
    pub model: String,
    pub expected_dim: usize,
}

impl Embedder for OllamaEmbedder {
    async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let payload = serde_json::json!({ "model": self.model, "input": text });
        let req = http::Request::builder()
            .method("POST")
            .uri(format!("{}/api/embed", self.base_url))
            .header("content-type", "application/json")
            .body(FullBody::new(Bytes::from(serde_json::to_vec(&payload)?)))
            .context("build embed request")?;

        let resp = send(req).await.context("outbound embed call failed")?;
        let status = resp.status();
        if status != http::StatusCode::OK {
            bail!("embedder returned HTTP {}", status.as_u16());
        }
        let body = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| anyhow!("read embed body: {e:?}"))?
            .to_bytes();
        let v: serde_json::Value = serde_json::from_slice(body.as_ref()).context("embed response not JSON")?;
        vector_of(&v, &self.model, self.expected_dim)
    }
}

/// The vector in the server's answer. An answer that names a model must name
/// `model`, the one asked for: a vector of another model, stored among the
/// others, would be found for the wrong questions and nothing would show it.
fn vector_of(answer: &serde_json::Value, model: &str, dim: usize) -> Result<Vec<f32>> {
    if answer.get("model").is_some_and(|named| named.as_str() != Some(model)) {
        bail!("embed response is from another model than the one asked");
    }
    let arr = answer
        .get("embeddings")
        .and_then(|e| e.get(0))
        .and_then(|e| e.as_array())
        .context("embed response missing embeddings[0]")?;
    parse_vector(arr, dim)
}

/// The embedding as `f32`s. Every entry must be a number that is finite as an
/// `f32` (a larger `f64` turns into infinity), and there must be `dim` of them:
/// one bad entry would be stored and poison every distance to that record.
fn parse_vector(arr: &[serde_json::Value], dim: usize) -> Result<Vec<f32>> {
    if arr.len() != dim {
        bail!("embedding dim {} != expected {dim}", arr.len());
    }
    arr.iter()
        .enumerate()
        .map(|(i, n)| {
            let f = n
                .as_f64()
                .with_context(|| format!("embedding entry {i} is not a number"))? as f32;
            if !f.is_finite() {
                bail!("embedding entry {i} is not finite as f32");
            }
            Ok(f)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(v: serde_json::Value, dim: usize) -> Result<Vec<f32>> {
        parse_vector(v.as_array().unwrap(), dim)
    }

    /// A value past the f32 range became infinity and was stored,
    /// and a non-number was skipped, which could hide a wrong dimension.
    #[test]
    fn a_vector_with_a_bad_entry_or_dimension_is_refused() {
        assert_eq!(parse(json!([0.5, -1, 0]), 3).unwrap(), vec![0.5, -1.0, 0.0]);
        for bad in [json!([0.5, 1e39]), json!([-1e39, 0.5]), json!([0.5, 1e300])] {
            let e = parse(bad, 2).unwrap_err().to_string();
            assert!(e.contains("not finite"), "{e}");
        }
        for bad in [json!([0.5, null]), json!([0.5, "1"]), json!([[0.5], 1])] {
            let e = parse(bad, 2).unwrap_err().to_string();
            assert!(e.contains("not a number"), "{e}");
        }
        // Skipping the null used to make this a valid 2-vector.
        assert!(parse(json!([0.5, null, 1]), 2).is_err());
        assert!(parse(json!([0.5]), 2).is_err());
    }

    #[test]
    fn a_vector_of_another_model_is_refused() {
        let of = |answer: serde_json::Value| vector_of(&answer, "sha256:aa", 1);
        let ours = [
            json!({"model": "sha256:aa", "embeddings": [[1]]}),
            json!({"embeddings": [[1]]}),
        ];
        for answer in ours {
            assert_eq!(of(answer).unwrap(), vec![1.0]);
        }
        for named in [json!("sha256:ab"), json!(""), json!(7), json!(null)] {
            let e = of(json!({"model": named, "embeddings": [[1]]}))
                .unwrap_err()
                .to_string();
            assert!(e.contains("another model"), "{e}");
        }
        assert!(of(json!({"model": "sha256:aa"})).is_err());
    }
}
