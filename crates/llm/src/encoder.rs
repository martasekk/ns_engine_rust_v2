//! A hosted embedder and reranker, as the store's [`nscore::TextEncoder`].
//!
//! The hybrid recall path makes two model calls per search: it embeds the
//! question and it reranks the fused candidates. `nsevolution::LocalEvaluator`
//! serves both from nsmodels on loopback, which needs about 5 GB of memory on
//! the machine the app runs on. This client serves the same two calls from a
//! provider instead, over the two request shapes OpenRouter offers:
//!
//! - `POST {base_url}/v1/embeddings` with `{model, input, input_type}`,
//!   answered with `data[i].embedding` (the OpenAI shape);
//! - `POST {base_url}/v1/rerank` with `{model, query, documents, top_n}`,
//!   answered with `results[i].index` and `.relevance_score` (the Cohere
//!   shape).
//!
//! It lives in this crate because the transport, the header conventions and
//! the provider presets are already here. The store sees only the trait.
//!
//! **What differs from the local client, and why.**
//!
//! - *No retry.* A search has a budget (`[recall] rerank_budget_ms`) and the
//!   store answers with its lexical list when the encoder fails. A second
//!   attempt would spend the time the fallback exists to save.
//! - *Out for a while, not for good.* The local client takes itself out for
//!   the rest of the process after two unreachable calls, because a service
//!   on loopback that is down stays down until someone starts it. A provider
//!   that fails twice has usually hit a rate limit or a network blip, so this
//!   client stops dialling for [`COOL_OFF`] and then tries again.
//! - *Every vector is scaled to unit length.* `nscore::cosine` is a dot
//!   product and relies on it. nsmodels normalises at encode time; a provider
//!   is not asked to promise that.
//! - *The key never appears in an error.* Errors carry the status and the
//!   provider's own message.

use crate::transport::HttpTransport;
use nscore::StoreError;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Failed calls in a row after which the encoder stops dialling.
const TRIP_AFTER: u32 = 2;

/// How long the encoder stays out once it has stopped dialling.
///
/// Long enough that a provider outage costs a search at most one failed call
/// in this window, short enough that recall comes back by itself once the
/// provider does.
const COOL_OFF: Duration = Duration::from_secs(30);

/// Where the two calls go and which models answer them.
///
/// Not `Debug` on purpose: it holds the key.
#[derive(Clone)]
pub struct RemoteEncoderConfig {
    /// The provider's address without `/v1`, e.g. `https://openrouter.ai/api`.
    pub base_url: String,
    pub api_key: String,
    /// The provider's id of the embedder, e.g. `baai/bge-m3`. It is also the
    /// name stored beside every vector, so two embedders never share an index.
    pub embed_model: String,
    /// The provider's id of the reranker, e.g. `mongodb/rerank-2.5-lite`.
    pub rerank_model: String,
    /// How long one request may take.
    pub timeout_ms: u64,
}

/// What the encoder has asked for and what the provider says it cost, since
/// the encoder was built.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EncoderSpend {
    /// Embedding requests that were answered.
    pub embed_calls: u32,
    /// Rerank requests that were answered.
    pub rerank_calls: u32,
    /// Requests that failed, timed out or were refused.
    pub failed_calls: u32,
    /// Tokens the provider counted, where it reports them.
    pub tokens: u64,
    /// Dollars, summed from each answer's `usage.cost`. Zero for a provider
    /// that does not report a cost.
    pub cost_usd: f64,
}

/// Which of the two calls a request is, for the spend counters.
#[derive(Clone, Copy)]
enum Call {
    Embed,
    Rerank,
}

pub struct RemoteEncoder {
    cfg: RemoteEncoderConfig,
    transport: Arc<dyn HttpTransport>,
    cool_off: Duration,
    /// The clock the cool-off is measured on.
    started: Instant,
    /// Failed calls in a row.
    failures: AtomicU32,
    /// Milliseconds after `started` until which no request is sent. Zero
    /// means the encoder is not out.
    out_until_ms: AtomicU64,
    embed_calls: AtomicU32,
    rerank_calls: AtomicU32,
    failed_calls: AtomicU32,
    tokens: AtomicU64,
    /// `usage.cost` summed in billionths of a dollar: one embedded question
    /// costs about 180 of them, which a float sum would also hold but an
    /// atomic cannot.
    cost_nano_usd: AtomicU64,
}

impl RemoteEncoder {
    pub fn new(cfg: RemoteEncoderConfig, transport: Arc<dyn HttpTransport>) -> Self {
        Self {
            cfg,
            transport,
            cool_off: COOL_OFF,
            started: Instant::now(),
            failures: AtomicU32::new(0),
            out_until_ms: AtomicU64::new(0),
            embed_calls: AtomicU32::new(0),
            rerank_calls: AtomicU32::new(0),
            failed_calls: AtomicU32::new(0),
            tokens: AtomicU64::new(0),
            cost_nano_usd: AtomicU64::new(0),
        }
    }

    /// The reranker's id. The embedder's is [`nscore::TextEncoder::model`].
    pub fn rerank_model(&self) -> &str {
        &self.cfg.rerank_model
    }

    /// What has been asked for and what it cost so far.
    pub fn spend(&self) -> EncoderSpend {
        EncoderSpend {
            embed_calls: self.embed_calls.load(Ordering::Relaxed),
            rerank_calls: self.rerank_calls.load(Ordering::Relaxed),
            failed_calls: self.failed_calls.load(Ordering::Relaxed),
            tokens: self.tokens.load(Ordering::Relaxed),
            cost_usd: self.cost_nano_usd.load(Ordering::Relaxed) as f64 / 1e9,
        }
    }

    #[cfg(test)]
    fn with_cool_off(mut self, cool_off: Duration) -> Self {
        self.cool_off = cool_off;
        self
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// One failed call. The second in a row starts the cool-off.
    fn fail(&self, why: String) -> StoreError {
        self.failed_calls.fetch_add(1, Ordering::Relaxed);
        let n = self.failures.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= TRIP_AFTER {
            // `max(1)`: zero means "not out", and the first millisecond of a
            // process must not read as that.
            let until = (self.now_ms() + self.cool_off.as_millis() as u64).max(1);
            self.out_until_ms.store(until, Ordering::Relaxed);
        }
        StoreError::Io(format!("remote encoder: {why}"))
    }

    async fn call(
        &self,
        call: Call,
        path: &str,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, StoreError> {
        let out_until = self.out_until_ms.load(Ordering::Relaxed);
        if out_until != 0 {
            if self.now_ms() < out_until {
                return Err(StoreError::Io(format!(
                    "remote encoder: not dialled, {TRIP_AFTER} calls in a row failed"
                )));
            }
            // The cool-off is over. One more failure starts it again, so a
            // provider that is still down costs one call per window.
            self.out_until_ms.store(0, Ordering::Relaxed);
            self.failures.store(TRIP_AFTER - 1, Ordering::Relaxed);
        }

        let url = format!("{}{path}", self.cfg.base_url.trim_end_matches('/'));
        let headers = [
            (
                "authorization".to_string(),
                format!("Bearer {}", self.cfg.api_key),
            ),
            ("content-type".to_string(), "application/json".to_string()),
            ("x-title".to_string(), "ns-harness".to_string()),
        ];
        let limit = Duration::from_millis(self.cfg.timeout_ms);
        let sent = tokio::time::timeout(limit, self.transport.post(&url, &headers, &body)).await;
        let resp = match sent {
            Err(_) => {
                return Err(self.fail(format!(
                    "{path} did not answer within {} ms",
                    self.cfg.timeout_ms
                )))
            }
            Ok(Err(e)) => return Err(self.fail(format!("{path}: {e}"))),
            Ok(Ok(resp)) => resp,
        };
        if !(200..300).contains(&resp.status) {
            return Err(self.fail(format!(
                "{path} answered HTTP {}: {}",
                resp.status,
                provider_message(&resp.body)
            )));
        }

        self.failures.store(0, Ordering::Relaxed);
        match call {
            Call::Embed => self.embed_calls.fetch_add(1, Ordering::Relaxed),
            Call::Rerank => self.rerank_calls.fetch_add(1, Ordering::Relaxed),
        };
        if let Some(usage) = resp.body.get("usage") {
            let tokens = usage
                .get("total_tokens")
                .or_else(|| usage.get("prompt_tokens"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            self.tokens.fetch_add(tokens, Ordering::Relaxed);
            let cost = usage
                .get("cost")
                .and_then(serde_json::Value::as_f64)
                .filter(|c| c.is_finite() && *c > 0.0)
                .unwrap_or(0.0);
            self.cost_nano_usd
                .fetch_add((cost * 1e9).round() as u64, Ordering::Relaxed);
        }
        Ok(resp.body)
    }
}

/// The provider's own words for a refusal, shortened. Providers answer an
/// error as `{"error": {"message": …}}` or `{"error": "…"}`.
fn provider_message(body: &serde_json::Value) -> String {
    let text = match body.get("error") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(e) => e
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| e.to_string()),
        None => body.to_string(),
    };
    text.chars().take(200).collect()
}

/// `kind` as the embeddings request spells it.
///
/// The trait's two kinds are "query" and "passage". Embedders trained with
/// separate prompts for the two sides (Voyage) read `input_type`; OpenRouter
/// passes it to them and the others ignore it (checked 2026-11-26 against
/// `mongodb/voyage-4-lite`, `baai/bge-m3`, `perplexity/pplx-embed-v1-0.6b`
/// and `openai/text-embedding-3-small`).
fn input_type(kind: &str) -> &'static str {
    if kind == "query" {
        "query"
    } else {
        "document"
    }
}

/// The vectors of an embeddings answer, one per text and in the texts' order,
/// each scaled to unit length.
fn vectors(body: &serde_json::Value, wanted: usize) -> Result<Vec<Vec<f32>>, StoreError> {
    let bad = |why: String| StoreError::Io(format!("remote encoder: /v1/embeddings {why}"));
    let rows = body
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| bad("answered without a data list".into()))?;
    if rows.len() != wanted {
        return Err(bad(format!(
            "answered {} vectors for {wanted} texts",
            rows.len()
        )));
    }
    let mut out: Vec<Vec<f32>> = vec![Vec::new(); wanted];
    for (position, row) in rows.iter().enumerate() {
        let index = row
            .get("index")
            .and_then(serde_json::Value::as_u64)
            .map_or(position, |i| i as usize);
        let slot = out
            .get_mut(index)
            .ok_or_else(|| bad(format!("answered index {index} for {wanted} texts")))?;
        if !slot.is_empty() {
            return Err(bad(format!("answered index {index} twice")));
        }
        let raw = row
            .get("embedding")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| bad(format!("row {index} has no embedding list")))?;
        let vector: Vec<f32> = raw
            .iter()
            .filter_map(serde_json::Value::as_f64)
            .map(|x| x as f32)
            .collect();
        if vector.len() != raw.len() {
            return Err(bad(format!(
                "row {index} holds something that is not a number"
            )));
        }
        let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
        if !norm.is_finite() || norm <= 0.0 {
            return Err(bad(format!("row {index} is empty or all zero")));
        }
        *slot = vector.into_iter().map(|x| x / norm).collect();
    }
    let width = out.first().map_or(0, Vec::len);
    if out.iter().any(|v| v.len() != width) {
        return Err(bad("answered vectors of different lengths".into()));
    }
    Ok(out)
}

/// The ranking of a rerank answer as `(index into docs, score)`, best first.
fn ranking(
    body: &serde_json::Value,
    docs: usize,
    k: usize,
) -> Result<Vec<(usize, f32)>, StoreError> {
    let rows = body
        .get("results")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            StoreError::Io("remote encoder: /v1/rerank answered without a results list".into())
        })?;
    let mut ranked: Vec<(usize, f32)> = rows
        .iter()
        .filter_map(|r| {
            let index = r.get("index")?.as_u64()? as usize;
            let score = r.get("relevance_score")?.as_f64()? as f32;
            (index < docs && score.is_finite()).then_some((index, score))
        })
        .collect();
    // Providers answer best first already. The order is the whole result, so
    // it is not taken on trust.
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    ranked.truncate(k);
    Ok(ranked)
}

#[async_trait::async_trait]
impl nscore::TextEncoder for RemoteEncoder {
    fn model(&self) -> &str {
        &self.cfg.embed_model
    }

    async fn embed(&self, texts: &[String], kind: &str) -> Result<Vec<Vec<f32>>, StoreError> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let body = serde_json::json!({
            "model": self.cfg.embed_model,
            "input": texts,
            "input_type": input_type(kind),
        });
        let answer = self.call(Call::Embed, "/v1/embeddings", body).await?;
        vectors(&answer, texts.len())
    }

    async fn rerank(
        &self,
        query: &str,
        docs: &[String],
        k: usize,
    ) -> Result<Vec<(usize, f32)>, StoreError> {
        if docs.is_empty() || k == 0 {
            return Ok(vec![]);
        }
        let body = serde_json::json!({
            "model": self.cfg.rerank_model,
            "query": query,
            "documents": docs,
            "top_n": k.min(docs.len()),
        });
        let answer = self.call(Call::Rerank, "/v1/rerank", body).await?;
        ranking(&answer, docs.len(), k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{HttpResponse, TransportError};
    use nscore::TextEncoder;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    const KEY: &str = "sk-test-key-that-must-not-leak";

    /// One recorded request: where it went, with which headers, carrying what.
    struct Sent {
        url: String,
        headers: Vec<(String, String)>,
        body: serde_json::Value,
    }

    /// Answers from a queue and records what it was asked. `MockTransport`
    /// records bodies only, and half of what is checked here is the URL and
    /// the key's header.
    struct Recorder {
        answers: Mutex<VecDeque<Result<HttpResponse, TransportError>>>,
        sent: Mutex<Vec<Sent>>,
        /// How long each answer takes, for the timeout test.
        delay: Duration,
    }

    impl Recorder {
        fn new(answers: Vec<Result<HttpResponse, TransportError>>) -> Arc<Self> {
            Arc::new(Self {
                answers: Mutex::new(answers.into()),
                sent: Mutex::new(Vec::new()),
                delay: Duration::ZERO,
            })
        }

        fn slow(delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                answers: Mutex::new(VecDeque::new()),
                sent: Mutex::new(Vec::new()),
                delay,
            })
        }

        fn count(&self) -> usize {
            self.sent.lock().unwrap().len()
        }
    }

    #[async_trait::async_trait]
    impl HttpTransport for Recorder {
        async fn post(
            &self,
            url: &str,
            headers: &[(String, String)],
            body: &serde_json::Value,
        ) -> Result<HttpResponse, TransportError> {
            self.sent.lock().unwrap().push(Sent {
                url: url.to_string(),
                headers: headers.to_vec(),
                body: body.clone(),
            });
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            self.answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(TransportError::Network("nothing queued".into())))
        }
    }

    fn ok(body: serde_json::Value) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse { status: 200, body })
    }

    fn status(status: u16, body: serde_json::Value) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse { status, body })
    }

    fn encoder(transport: Arc<Recorder>) -> RemoteEncoder {
        RemoteEncoder::new(
            RemoteEncoderConfig {
                base_url: "https://provider.test/api/".into(),
                api_key: KEY.into(),
                embed_model: "baai/bge-m3".into(),
                rerank_model: "mongodb/rerank-2.5-lite".into(),
                timeout_ms: 2000,
            },
            transport,
        )
    }

    fn texts(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn one_vector() -> serde_json::Value {
        serde_json::json!({"data": [{"index": 0, "embedding": [1.0, 0.0]}]})
    }

    #[tokio::test]
    async fn an_embed_call_has_the_openai_shape_and_carries_the_key_in_a_header() {
        let wire = Recorder::new(vec![ok(one_vector())]);
        let enc = encoder(wire.clone());
        let got = enc.embed(&texts(&["kdy dorazí?"]), "query").await.unwrap();
        assert_eq!(got, vec![vec![1.0, 0.0]]);

        let sent = wire.sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        // The base URL's trailing slash is not doubled.
        assert_eq!(sent[0].url, "https://provider.test/api/v1/embeddings");
        assert_eq!(sent[0].body["model"], "baai/bge-m3");
        assert_eq!(sent[0].body["input"], serde_json::json!(["kdy dorazí?"]));
        assert_eq!(sent[0].body["input_type"], "query");
        let auth = sent[0]
            .headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v.as_str());
        assert_eq!(auth, Some(format!("Bearer {KEY}").as_str()));
        assert!(!sent[0].body.to_string().contains(KEY));
        assert_eq!(enc.model(), "baai/bge-m3");
        assert_eq!(enc.rerank_model(), "mongodb/rerank-2.5-lite");
    }

    #[tokio::test]
    async fn a_passage_is_sent_as_a_document() {
        let wire = Recorder::new(vec![ok(one_vector())]);
        encoder(wire.clone())
            .embed(&texts(&["barva: zelená"]), "passage")
            .await
            .unwrap();
        assert_eq!(wire.sent.lock().unwrap()[0].body["input_type"], "document");
    }

    /// The store pairs vector `i` with text `i` and takes a dot product for a
    /// cosine, so both the order and the length are this client's to get
    /// right whatever the provider sends.
    #[tokio::test]
    async fn vectors_come_back_in_the_texts_order_and_at_unit_length() {
        let wire = Recorder::new(vec![ok(serde_json::json!({"data": [
            {"index": 1, "embedding": [0.0, 5.0]},
            {"index": 0, "embedding": [3.0, 4.0]},
        ]}))]);
        let got = encoder(wire)
            .embed(&texts(&["a", "b"]), "passage")
            .await
            .unwrap();
        assert_eq!(got.len(), 2);
        assert!((got[0][0] - 0.6).abs() < 1e-6 && (got[0][1] - 0.8).abs() < 1e-6);
        assert_eq!(got[1], vec![0.0, 1.0]);
    }

    /// A row without an `index` is taken by position, which is what a
    /// provider that omits the field means by it.
    #[tokio::test]
    async fn a_row_without_an_index_is_taken_by_position() {
        let wire = Recorder::new(vec![ok(serde_json::json!({"data": [
            {"embedding": [1.0, 0.0]},
            {"embedding": [0.0, 1.0]},
        ]}))]);
        let got = encoder(wire)
            .embed(&texts(&["a", "b"]), "query")
            .await
            .unwrap();
        assert_eq!(got, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    }

    #[tokio::test]
    async fn an_embeddings_answer_that_does_not_fit_the_texts_is_an_error() {
        let cases = [
            // one vector for two texts
            serde_json::json!({"data": [{"index": 0, "embedding": [1.0]}]}),
            // the same index twice
            serde_json::json!({"data": [
                {"index": 0, "embedding": [1.0]}, {"index": 0, "embedding": [1.0]}]}),
            // an index past the texts
            serde_json::json!({"data": [
                {"index": 0, "embedding": [1.0]}, {"index": 7, "embedding": [1.0]}]}),
            // an empty vector
            serde_json::json!({"data": [
                {"index": 0, "embedding": [1.0]}, {"index": 1, "embedding": []}]}),
            // an all-zero vector, which has no direction
            serde_json::json!({"data": [
                {"index": 0, "embedding": [1.0]}, {"index": 1, "embedding": [0.0]}]}),
            // two dimensions in one answer
            serde_json::json!({"data": [
                {"index": 0, "embedding": [1.0]}, {"index": 1, "embedding": [1.0, 0.0]}]}),
            // something that is not a number
            serde_json::json!({"data": [
                {"index": 0, "embedding": [1.0]}, {"index": 1, "embedding": ["x"]}]}),
            // no data at all
            serde_json::json!({"object": "list"}),
        ];
        for body in cases {
            let wire = Recorder::new(vec![ok(body.clone())]);
            let got = encoder(wire).embed(&texts(&["a", "b"]), "query").await;
            assert!(got.is_err(), "accepted {body}");
        }
    }

    #[tokio::test]
    async fn a_rerank_call_has_the_cohere_shape_and_comes_back_best_first() {
        let wire = Recorder::new(vec![ok(serde_json::json!({"results": [
            {"index": 2, "relevance_score": 0.1},
            {"index": 0, "relevance_score": 0.9},
            {"index": 9, "relevance_score": 0.99},
            {"index": 1, "relevance_score": 0.5},
        ]}))]);
        let enc = encoder(wire.clone());
        let got = enc
            .rerank("kdy dorazí?", &texts(&["a", "b", "c"]), 2)
            .await
            .unwrap();
        // Best first, cut to k, and the index that names no document is gone.
        assert_eq!(got, vec![(0, 0.9), (1, 0.5)]);

        let sent = wire.sent.lock().unwrap();
        assert_eq!(sent[0].url, "https://provider.test/api/v1/rerank");
        assert_eq!(sent[0].body["model"], "mongodb/rerank-2.5-lite");
        assert_eq!(sent[0].body["query"], "kdy dorazí?");
        assert_eq!(
            sent[0].body["documents"],
            serde_json::json!(["a", "b", "c"])
        );
        assert_eq!(sent[0].body["top_n"], 2);
    }

    #[tokio::test]
    async fn top_n_is_never_more_than_the_documents_sent() {
        let wire = Recorder::new(vec![ok(serde_json::json!({"results": []}))]);
        let got = encoder(wire.clone())
            .rerank("q", &texts(&["a", "b"]), 10)
            .await
            .unwrap();
        assert!(got.is_empty());
        assert_eq!(wire.sent.lock().unwrap()[0].body["top_n"], 2);
    }

    #[tokio::test]
    async fn nothing_to_embed_or_rerank_sends_no_request() {
        let wire = Recorder::new(vec![]);
        let enc = encoder(wire.clone());
        assert!(enc.embed(&[], "query").await.unwrap().is_empty());
        assert!(enc.rerank("q", &[], 5).await.unwrap().is_empty());
        assert!(enc.rerank("q", &texts(&["a"]), 0).await.unwrap().is_empty());
        assert_eq!(wire.count(), 0);
        assert_eq!(enc.spend(), EncoderSpend::default());
    }

    #[tokio::test]
    async fn a_refusal_names_the_status_and_the_providers_words_and_not_the_key() {
        let wire = Recorder::new(vec![status(
            401,
            serde_json::json!({"error": {"message": "No auth credentials found", "code": 401}}),
        )]);
        let err = encoder(wire)
            .embed(&texts(&["a"]), "query")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("401"), "{err}");
        assert!(err.contains("No auth credentials found"), "{err}");
        assert!(!err.contains(KEY), "{err}");
    }

    /// Two failures in a row and the third call is not sent; after the
    /// cool-off the next one is. A provider that is down costs a search one
    /// failed call per window, not one per search.
    #[tokio::test]
    async fn two_failed_calls_in_a_row_stop_the_dialling_for_the_cool_off() {
        let wire = Recorder::new(vec![
            status(429, serde_json::json!({"error": {"message": "slow down"}})),
            Err(TransportError::Network("connection reset".into())),
            ok(one_vector()),
        ]);
        let enc = encoder(wire.clone()).with_cool_off(Duration::from_millis(60));
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(wire.count(), 2);

        let refused = enc.embed(&q, "query").await.unwrap_err().to_string();
        assert!(refused.contains("not dialled"), "{refused}");
        assert!(enc.rerank("q", &q, 1).await.is_err());
        assert_eq!(wire.count(), 2, "a call went out during the cool-off");

        tokio::time::sleep(Duration::from_millis(90)).await;
        assert_eq!(enc.embed(&q, "query").await.unwrap(), vec![vec![1.0, 0.0]]);
        assert_eq!(wire.count(), 3);
        assert_eq!(enc.spend().failed_calls, 2);
    }

    /// After a cool-off the encoder is on probation: one more failure and it
    /// is out again, without waiting for a second one.
    #[tokio::test]
    async fn one_failure_after_a_cool_off_starts_the_next_one() {
        let wire = Recorder::new(vec![
            status(500, serde_json::json!({})),
            status(500, serde_json::json!({})),
            status(500, serde_json::json!({})),
        ]);
        let enc = encoder(wire.clone()).with_cool_off(Duration::from_millis(40));
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_err());
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(wire.count(), 3);
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(
            wire.count(),
            3,
            "it dialled again right after failing on probation"
        );
    }

    #[tokio::test]
    async fn an_answered_call_between_two_failures_keeps_it_dialling() {
        let wire = Recorder::new(vec![
            status(503, serde_json::json!({})),
            ok(one_vector()),
            status(503, serde_json::json!({})),
            ok(one_vector()),
        ]);
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_ok());
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_ok());
        assert_eq!(wire.count(), 4);
    }

    #[tokio::test]
    async fn a_request_past_its_limit_is_an_error_and_does_not_hold_the_caller() {
        let wire = Recorder::slow(Duration::from_secs(5));
        let enc = RemoteEncoder::new(
            RemoteEncoderConfig {
                base_url: "https://provider.test/api".into(),
                api_key: KEY.into(),
                embed_model: "e".into(),
                rerank_model: "r".into(),
                timeout_ms: 30,
            },
            wire,
        );
        let started = Instant::now();
        let err = enc
            .embed(&texts(&["a"]), "query")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("30 ms"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn spend_adds_up_what_the_provider_reported() {
        let wire = Recorder::new(vec![
            ok(serde_json::json!({
                "data": [{"index": 0, "embedding": [1.0]}],
                "usage": {"prompt_tokens": 18, "total_tokens": 18, "cost": 1.8e-7},
            })),
            ok(serde_json::json!({
                "results": [{"index": 0, "relevance_score": 0.7}],
                "usage": {"total_tokens": 281, "cost": 0.00000562},
            })),
            // Cohere counts searches and reports no tokens.
            ok(serde_json::json!({
                "results": [{"index": 0, "relevance_score": 0.7}],
                "usage": {"search_units": 1, "cost": 0.002},
            })),
            status(500, serde_json::json!({})),
        ]);
        let enc = encoder(wire);
        let q = texts(&["a"]);
        enc.embed(&q, "query").await.unwrap();
        enc.rerank("q", &q, 1).await.unwrap();
        enc.rerank("q", &q, 1).await.unwrap();
        assert!(enc.rerank("q", &q, 1).await.is_err());

        let spend = enc.spend();
        assert_eq!(spend.embed_calls, 1);
        assert_eq!(spend.rerank_calls, 2);
        assert_eq!(spend.failed_calls, 1);
        assert_eq!(spend.tokens, 299);
        assert!(
            (spend.cost_usd - 0.00200580).abs() < 1e-9,
            "{}",
            spend.cost_usd
        );
    }
}
