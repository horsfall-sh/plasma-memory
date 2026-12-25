// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The settings of the service (`spin.toml`, `[variables]`), and the model that
//! makes the vectors, which is reached with them. What is allowed to whom is not
//! here but in three files ([`crate::config`]).

use crate::embedder::{Embedder, OllamaEmbedder};
use crate::writes;
use spin_sdk::variables::{self, Error};
use std::task::Poll;
use std::time::Duration;

/// A setting that may be absent. One that cannot be read is an error, so that
/// a fault is not taken for "not set".
pub async fn optional(name: &str) -> Result<String, String> {
    match variables::get(name).await {
        Ok(v) => Ok(v),
        Err(Error::Undefined(_)) => Ok(String::new()),
        Err(_) => Err(format!("the {name} setting could not be read")),
    }
}

/// Where a search by meaning looks, as the setting `near_from` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NearFrom {
    /// The vector of each whole record ([`crate::sqlstore::near_facts`]).
    Store,
    /// The same, and beside it the records nearest by one of their pieces
    /// ([`crate::pieces`]).
    Pieces,
}

/// `""` is `pieces`, the default. Any other word is an error, so that a typo is
/// not read as one of the two.
fn near_of(setting: &str) -> Result<NearFrom, String> {
    match setting {
        "" | "pieces" => Ok(NearFrom::Pieces),
        "store" => Ok(NearFrom::Store),
        _ => Err("near_from must be 'store' or 'pieces'".into()),
    }
}

pub async fn near_from() -> Result<NearFrom, String> {
    near_of(&optional("near_from").await?)
}

/// A time limit in milliseconds: the setting it comes from, the values that
/// count, and what holds without one.
pub struct Limit {
    setting: &'static str,
    from: u64,
    to: u64,
    unset: u64,
}

/// How long the model has for a question, for the text of a save, and how long
/// a whole call may take. A question without its vector is answered by words,
/// and a save without one keeps the text and says so.
pub const NEAR_WAIT: Limit = Limit::new("near_wait_ms", 50, 5_000, 300);
pub const SAVE_WAIT: Limit = Limit::new("save_wait_ms", 100, 10_000, 2_000);
pub const CALL_WAIT: Limit = Limit::new("call_wait_ms", 1_000, 60_000, 10_000);

impl Limit {
    const fn new(setting: &'static str, from: u64, to: u64, unset: u64) -> Limit {
        Limit {
            setting,
            from,
            to,
            unset,
        }
    }

    /// The limit for the setting's value `set`. One that is no number of
    /// milliseconds in the range counts as not set: no call is refused over it.
    fn of(&self, set: &str) -> Duration {
        let ms = set
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|ms| (self.from..=self.to).contains(ms));
        Duration::from_millis(ms.unwrap_or(self.unset))
    }

    pub async fn now(&self) -> Duration {
        self.of(&optional(self.setting).await.unwrap_or_default())
    }
}

/// What a tool needs from outside the store: the settings and the model. A test
/// hands a call its own.
#[allow(async_fn_in_trait)]
pub trait Outside {
    async fn near_from(&self) -> Result<NearFrom, String>;
    /// How long the model has for a question.
    async fn near_wait(&self) -> Duration;
    /// How long the model has for the text of a save.
    async fn save_wait(&self) -> Duration;
    /// The name vectors are kept under, and their length.
    async fn model(&self) -> Result<(String, usize), String>;
    /// The vector of a record's text or of a piece of it, within `wait`.
    async fn of_record(&self, wait: Duration, text: &str) -> Result<Vec<f32>, String>;
    /// The vector of a question, within `wait`.
    async fn of_question(&self, wait: Duration, text: &str) -> Result<Vec<f32>, String>;
}

/// The settings and the model of the running service.
pub struct Live;

impl Outside for Live {
    async fn near_from(&self) -> Result<NearFrom, String> {
        near_from().await
    }
    async fn near_wait(&self) -> Duration {
        NEAR_WAIT.now().await
    }
    async fn save_wait(&self) -> Duration {
        SAVE_WAIT.now().await
    }
    async fn model(&self) -> Result<(String, usize), String> {
        Ok((vector_model().await?, dims().await?))
    }
    async fn of_record(&self, wait: Duration, text: &str) -> Result<Vec<f32>, String> {
        vector_in(wait, &doc_text(text).await?).await
    }
    async fn of_question(&self, wait: Duration, text: &str) -> Result<Vec<f32>, String> {
        vector_in(wait, &question_text(text).await?).await
    }
}

/// What `work` gives, or `None` if `clock` ends first. The work is dropped then,
/// and the call it waits for with it.
pub async fn within<T>(work: impl Future<Output = T>, clock: impl Future<Output = ()>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    let mut clock = std::pin::pin!(clock);
    std::future::poll_fn(|cx| match work.as_mut().poll(cx) {
        Poll::Ready(done) => Poll::Ready(Some(done)),
        Poll::Pending => clock.as_mut().poll(cx).map(|()| None),
    })
    .await
}

/// The same with a real clock.
pub async fn in_time<T>(wait: Duration, work: impl Future<Output = T>) -> Option<T> {
    within(work, spin_sdk::time::sleep(wait)).await
}

/// How many numbers a vector has with the model that is set.
pub async fn dims() -> Result<usize, String> {
    let set = optional("embed_dim").await?;
    let dims = set.trim().parse().ok().filter(|n| (1..=4_096).contains(n));
    dims.ok_or_else(|| "embed_dim must be the length of the model's vectors, 1 to 4096".into())
}

/// The name the vectors of now are stored under ([`writes::vector_model`]).
pub async fn vector_model() -> Result<String, String> {
    let prefix = optional("doc_prefix").await?;
    Ok(writes::vector_model(&model().await?, &prefix))
}

async fn model() -> Result<String, String> {
    let model = optional("embed_model").await?;
    if model.is_empty() {
        return Err("embed_model names no model".into());
    }
    Ok(model)
}

/// A record's text as the model is asked it, with what the model wants before
/// the text of a document.
pub async fn doc_text(text: &str) -> Result<String, String> {
    Ok(format!("{}{text}", optional("doc_prefix").await?))
}

/// A question as the model is asked it. Many models want another word before a
/// question than before a document, and find less without it.
pub async fn question_text(question: &str) -> Result<String, String> {
    Ok(format!("{}{question}", optional("query_prefix").await?))
}

/// The vector of `text`, or why there is none within `wait`.
pub async fn vector_in(wait: Duration, text: &str) -> Result<Vec<f32>, String> {
    let asked = async {
        let embedder = OllamaEmbedder {
            base_url: optional("embed_url").await?,
            model: model().await?,
            expected_dim: dims().await?,
        };
        embedder.embed(text).await.map_err(|e| e.to_string())
    };
    match in_time(wait, asked).await {
        Some(answer) => answer,
        None => Err(format!("the model gave no vector within {} ms", wait.as_millis())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlstore::tests::run;

    #[test]
    fn a_search_looks_where_the_setting_says_and_a_typo_is_no_guess() {
        assert_eq!(near_of(""), Ok(NearFrom::Pieces));
        assert_eq!(near_of("pieces"), Ok(NearFrom::Pieces));
        assert_eq!(near_of("store"), Ok(NearFrom::Store));
        for typo in ["Store", "piece", "pieces ", "off"] {
            assert!(near_of(typo).is_err(), "{typo}");
        }
    }

    #[test]
    fn a_limit_out_of_its_range_counts_as_not_set() {
        let ms = |set: &str| NEAR_WAIT.of(set).as_millis();
        assert_eq!(ms("450"), 450);
        assert_eq!(ms(" 50 "), 50);
        assert_eq!(ms("5000"), 5_000);
        for not_set in ["", "49", "5001", "-1", "0.3", "300ms"] {
            assert_eq!(ms(not_set), 300, "{not_set:?}");
        }
        assert_eq!(SAVE_WAIT.of("").as_millis(), 2_000);
        assert_eq!(CALL_WAIT.of("").as_millis(), 10_000);
    }

    #[test]
    fn work_that_is_done_wins_over_a_clock_that_ends_too() {
        assert_eq!(run(within(async { 7 }, async {})), Some(7));
        assert_eq!(run(within(async { 7 }, std::future::pending())), Some(7));
        assert_eq!(run(within(std::future::pending::<i32>(), async {})), None);
    }
}
