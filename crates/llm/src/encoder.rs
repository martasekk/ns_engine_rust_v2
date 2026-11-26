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
//! - *Out for a while, not for good, and per endpoint.* The local client
//!   takes itself out for the rest of the process after two unreachable
//!   calls, because a service on loopback that is down stays down until
//!   someone starts it. A provider that fails twice has usually hit a rate
//!   limit or a network blip, so each endpoint here stops being dialled for
//!   [`COOL_OFF`] and is then tried once ([`Breaker`]). The two endpoints are
//!   counted apart: a provider that embeds and cannot rerank would otherwise
//!   answer every other call and never be seen to fail.
//! - *Only an answer that could be used counts as answered.* A provider or a
//!   gateway can answer HTTP 200 with an error in the body, or with rows that
//!   do not fit the texts. Both are failed calls.
//! - *Every vector is scaled to unit length.* `nscore::cosine` is a dot
//!   product and relies on it. nsmodels normalises at encode time; a provider
//!   is not asked to promise that.
//! - *A text with nothing in it cannot fail a batch.* The provider refuses a
//!   whole request for one empty text (checked 2026-11-27), and the store's
//!   backfill would then pick the same rows on every pass and never get past
//!   them. So an empty passage is embedded as [`BLANK`], an empty question is
//!   not sent at all, empty documents are left out of a rerank, and a text
//!   longer than [`MAX_TEXT_CHARS`] is cut.
//! - *A batch gets more time.* The backfill embeds up to 64 texts in one
//!   request, which took up to 2 s when it was timed; one question took
//!   0.2 to 0.4 s. See [`RemoteEncoder::limit_for`].
//! - *The key never appears in an error.* Errors carry the status and the
//!   provider's own message, with the key cut out of it should the provider
//!   echo it.

use crate::transport::HttpTransport;
use nscore::StoreError;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Failed calls in a row after which an endpoint stops being dialled.
const TRIP_AFTER: u32 = 2;

/// How long an endpoint stays out once it has stopped being dialled.
///
/// Long enough that a provider outage costs a search at most one failed call
/// in this window, short enough that recall comes back by itself once the
/// provider does.
const COOL_OFF: Duration = Duration::from_secs(30);

/// How long past its own limit a trial call is waited for before the next
/// caller may try. A trial call that was dropped never reports back, and
/// without this the endpoint would stay out for good.
const PROBE_GRACE: Duration = Duration::from_secs(1);

/// The longest text sent, in characters. About 2,000 to 6,000 tokens, under
/// the 8,194-token input of the smallest embedder this was probed with.
const MAX_TEXT_CHARS: usize = 6000;

/// Texts in a batch for each further `timeout_ms` it is given.
const TEXTS_PER_LIMIT: usize = 8;

/// What is embedded in place of a passage with nothing in it. The provider
/// accepts one space where it refuses the empty string.
const BLANK: &str = " ";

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
    /// How long a request for one text may take. A batch gets more, see
    /// [`RemoteEncoder::limit_for`].
    pub timeout_ms: u64,
}

/// What the encoder has asked for and what the provider says it cost, since
/// the encoder was built.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EncoderSpend {
    /// Embedding requests that were answered with vectors that could be used.
    pub embed_calls: u32,
    /// Rerank requests that were answered with a ranking that could be used.
    pub rerank_calls: u32,
    /// Requests that were sent and failed: refused, timed out, or answered
    /// with something that could not be used. A call that was not sent
    /// because its endpoint was out is not counted.
    pub failed_calls: u32,
    /// Tokens the provider counted, where it reports them.
    pub tokens: u64,
    /// Dollars, summed from each answer's `usage.cost`. Zero for a provider
    /// that does not report a cost.
    pub cost_usd: f64,
}

/// Which of the provider's two endpoints a request goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Embed,
    Rerank,
}

impl Endpoint {
    fn path(self) -> &'static str {
        match self {
            Endpoint::Embed => "/v1/embeddings",
            Endpoint::Rerank => "/v1/rerank",
        }
    }
}

/// One endpoint's standing with the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Breaker {
    /// Calls go out. This many in a row have failed.
    Closed { failures: u32 },
    /// Nothing goes out until `until`.
    Open { until: Instant },
    /// The pause is over and one trial call is out. Nothing else goes out
    /// until it reports back, or until `deadline` if it never does.
    Probing { deadline: Instant },
}

/// Why a call gave nothing that could be used.
#[derive(Debug)]
enum Failure {
    /// Not sent: the endpoint is out.
    Paused,
    TimedOut(Duration),
    Transport(String),
    Refused {
        status: u16,
        message: String,
    },
    /// Answered, with something that does not fit what was asked.
    Malformed(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Paused => write!(f, "not dialled, {TRIP_AFTER} calls in a row failed"),
            Failure::TimedOut(limit) => {
                write!(f, "did not answer within {} ms", limit.as_millis())
            }
            Failure::Transport(why) => write!(f, "{why}"),
            Failure::Refused { status, message } => write!(f, "answered HTTP {status}: {message}"),
            Failure::Malformed(why) => write!(f, "{why}"),
        }
    }
}

pub struct RemoteEncoder {
    cfg: RemoteEncoderConfig,
    transport: Arc<dyn HttpTransport>,
    cool_off: Duration,
    embed: Mutex<Breaker>,
    rerank: Mutex<Breaker>,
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
            embed: Mutex::new(Breaker::Closed { failures: 0 }),
            rerank: Mutex::new(Breaker::Closed { failures: 0 }),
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

    /// How long a request carrying `texts` texts may take: `timeout_ms` for
    /// up to seven, and as much again for every [`TEXTS_PER_LIMIT`] more.
    ///
    /// One question or one fact keeps the plain limit, because a turn is
    /// waiting on it. A batch of 64 is the idle pass's backfill, where
    /// nothing waits and a request cut short is paid for and thrown away.
    fn limit_for(&self, texts: usize) -> Duration {
        let shares = 1 + (texts / TEXTS_PER_LIMIT) as u64;
        Duration::from_millis(self.cfg.timeout_ms.saturating_mul(shares))
    }

    /// The endpoint's state. The lock is never held across an await, and a
    /// poisoned one still holds a whole `Breaker` (it is `Copy` and replaced
    /// in one assignment), so its value is used as it stands.
    fn breaker(&self, endpoint: Endpoint) -> MutexGuard<'_, Breaker> {
        let lock = match endpoint {
            Endpoint::Embed => &self.embed,
            Endpoint::Rerank => &self.rerank,
        };
        lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a call to `endpoint` may go out now. The first caller after a
    /// pause becomes the trial call; the others stay refused until it
    /// reports back.
    fn admit(&self, endpoint: Endpoint, limit: Duration) -> Result<(), Failure> {
        let now = Instant::now();
        let mut state = self.breaker(endpoint);
        match *state {
            Breaker::Closed { .. } => Ok(()),
            Breaker::Open { until } if now < until => Err(Failure::Paused),
            Breaker::Probing { deadline } if now < deadline => Err(Failure::Paused),
            Breaker::Open { .. } | Breaker::Probing { .. } => {
                *state = Breaker::Probing {
                    deadline: now + limit + PROBE_GRACE,
                };
                Ok(())
            }
        }
    }

    /// A call that was sent and gave nothing usable. The second in a row
    /// starts the pause, a failed trial call starts it again, and a call
    /// that was already out when the pause began leaves it as it is.
    fn settle_failed(&self, endpoint: Endpoint, failure: &Failure) {
        self.failed_calls.fetch_add(1, Ordering::Relaxed);
        let open = Breaker::Open {
            until: Instant::now() + self.cool_off,
        };
        let tripped = {
            let mut state = self.breaker(endpoint);
            match *state {
                Breaker::Closed { failures } if failures.saturating_add(1) < TRIP_AFTER => {
                    *state = Breaker::Closed {
                        failures: failures.saturating_add(1),
                    };
                    false
                }
                Breaker::Closed { .. } => {
                    *state = open;
                    true
                }
                Breaker::Probing { .. } => {
                    *state = open;
                    false
                }
                Breaker::Open { .. } => false,
            }
        };
        // Said once, when calls stop going out, and not again for each trial
        // call that fails after it: the store answers a failed search with
        // its lexical list without a word, so this line is the only place a
        // provider that is down, or cannot rerank at all, shows up.
        if tripped {
            eprintln!(
                "recall: the hosted encoder's {} failed {TRIP_AFTER} calls in a row ({failure}); \
                 it is tried again every {} s.",
                endpoint.path(),
                self.cool_off.as_secs()
            );
        }
    }

    /// The provider's own words for a refusal, shortened, and without the
    /// key should the provider have echoed it. Providers answer an error as
    /// `{"error": {"message": …}}` or `{"error": "…"}`.
    fn provider_message(&self, body: &serde_json::Value) -> String {
        let text = match body.get("error") {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(e) => e
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| e.to_string()),
            None => body.to_string(),
        };
        self.without_key(&text).chars().take(200).collect()
    }

    fn without_key(&self, text: &str) -> String {
        if self.cfg.api_key.is_empty() {
            text.to_string()
        } else {
            text.replace(&self.cfg.api_key, "[key]")
        }
    }

    /// One request, and `read` over its answer. Everything that can go wrong
    /// between "may it be sent" and "could the answer be used" is a
    /// [`Failure`], so that the caller settles the endpoint's state in one
    /// place.
    async fn attempt<T>(
        &self,
        endpoint: Endpoint,
        body: serde_json::Value,
        limit: Duration,
        read: impl FnOnce(&serde_json::Value) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        self.admit(endpoint, limit)?;
        let url = format!(
            "{}{}",
            self.cfg.base_url.trim_end_matches('/'),
            endpoint.path()
        );
        let headers = [
            (
                "authorization".to_string(),
                format!("Bearer {}", self.cfg.api_key),
            ),
            ("content-type".to_string(), "application/json".to_string()),
            ("x-title".to_string(), "ns-harness".to_string()),
        ];
        let sent = tokio::time::timeout(limit, self.transport.post(&url, &headers, &body)).await;
        let resp = match sent {
            Err(_) => return Err(Failure::TimedOut(limit)),
            Ok(Err(e)) => return Err(Failure::Transport(self.without_key(&e.to_string()))),
            Ok(Ok(resp)) => resp,
        };
        // A gateway can answer 200 with an error in the body, so the body is
        // asked as well as the status.
        let error_in_body = resp.body.get("error").is_some_and(|e| !e.is_null());
        if !(200..300).contains(&resp.status) || error_in_body {
            return Err(Failure::Refused {
                status: resp.status,
                message: self.provider_message(&resp.body),
            });
        }
        let value = read(&resp.body)?;

        *self.breaker(endpoint) = Breaker::Closed { failures: 0 };
        match endpoint {
            Endpoint::Embed => self.embed_calls.fetch_add(1, Ordering::Relaxed),
            Endpoint::Rerank => self.rerank_calls.fetch_add(1, Ordering::Relaxed),
        };
        if let Some(usage) = resp.body.get("usage") {
            let tokens = usage
                .get("total_tokens")
                .or_else(|| usage.get("prompt_tokens"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            add(&self.tokens, tokens);
            let cost = usage
                .get("cost")
                .and_then(serde_json::Value::as_f64)
                .filter(|c| c.is_finite() && *c > 0.0)
                .unwrap_or(0.0);
            // A float cast to an integer saturates, so a nonsense cost cannot
            // wrap the sum.
            add(&self.cost_nano_usd, (cost * 1e9).round() as u64);
        }
        Ok(value)
    }

    /// [`Self::attempt`], with the endpoint's state settled and the failure
    /// told as the store's error.
    async fn exchange<T>(
        &self,
        endpoint: Endpoint,
        body: serde_json::Value,
        limit: Duration,
        read: impl FnOnce(&serde_json::Value) -> Result<T, Failure>,
    ) -> Result<T, StoreError> {
        match self.attempt(endpoint, body, limit, read).await {
            Ok(value) => Ok(value),
            Err(failure) => {
                if !matches!(failure, Failure::Paused) {
                    self.settle_failed(endpoint, &failure);
                }
                Err(StoreError::Io(format!(
                    "remote encoder: {}: {failure}",
                    endpoint.path()
                )))
            }
        }
    }

    /// Ends a pause or a trial call's wait now, as the clock would.
    #[cfg(test)]
    fn end_pause(&self) {
        let now = Instant::now();
        for endpoint in [Endpoint::Embed, Endpoint::Rerank] {
            let mut state = self.breaker(endpoint);
            *state = match *state {
                Breaker::Open { .. } => Breaker::Open { until: now },
                Breaker::Probing { .. } => Breaker::Probing { deadline: now },
                closed => closed,
            };
        }
    }
}

/// Adds without wrapping. The sums are for a report, and a report that
/// starts again from zero would be worse than one that stops counting.
fn add(sum: &AtomicU64, n: u64) {
    let _ = sum.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
        Some(v.saturating_add(n))
    });
}

/// `text` as it is sent: cut to [`MAX_TEXT_CHARS`].
fn clip(text: &str) -> String {
    text.chars().take(MAX_TEXT_CHARS).collect()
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
fn vectors(body: &serde_json::Value, wanted: usize) -> Result<Vec<Vec<f32>>, Failure> {
    let bad = Failure::Malformed;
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
        // A row without an index is taken by position. One whose index is
        // there and is not a whole number is refused: guessing its place
        // would pair a vector with another text.
        let index = match row.get("index") {
            None | Some(serde_json::Value::Null) => position,
            Some(i) => i
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .ok_or_else(|| {
                    bad(format!(
                        "row {position} has an index that is not a whole number"
                    ))
                })?,
        };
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
        let values: Vec<f64> = raw.iter().filter_map(serde_json::Value::as_f64).collect();
        if values.len() != raw.len() {
            return Err(bad(format!(
                "row {index} holds something that is not a number"
            )));
        }
        // The length is taken in f64: squares of large f32 values overflow.
        let norm = values.iter().map(|x| x * x).sum::<f64>().sqrt();
        if !norm.is_finite() || norm <= 0.0 {
            return Err(bad(format!(
                "row {index} is empty, all zero or out of range"
            )));
        }
        *slot = values.into_iter().map(|x| (x / norm) as f32).collect();
    }
    let width = out.first().map_or(0, Vec::len);
    if out.iter().any(|v| v.len() != width) {
        return Err(bad("answered vectors of different lengths".into()));
    }
    Ok(out)
}

/// The ranking of a rerank answer as `(index into the documents sent,
/// score)`, best first, each document at most once.
fn ranking(body: &serde_json::Value, docs: usize, k: usize) -> Result<Vec<(usize, f32)>, Failure> {
    let rows = body
        .get("results")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| Failure::Malformed("answered without a results list".into()))?;
    let mut ranked: Vec<(usize, f32)> = rows
        .iter()
        .filter_map(|r| {
            let index = usize::try_from(r.get("index")?.as_u64()?).ok()?;
            let score = r.get("relevance_score")?.as_f64()? as f32;
            (index < docs && score.is_finite()).then_some((index, score))
        })
        .collect();
    // Providers answer best first already. The order is the whole result, so
    // it is not taken on trust.
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    // A document named twice keeps its best place. Left in, it would come
    // back as two hits and push another document out of the first `k`.
    let mut seen = HashSet::new();
    ranked.retain(|(index, _)| seen.insert(*index));
    ranked.truncate(k);
    Ok(ranked)
}

#[async_trait::async_trait]
impl nscore::TextEncoder for RemoteEncoder {
    fn model(&self) -> &str {
        &self.cfg.embed_model
    }

    /// One vector per text. A text with nothing in it gets a vector too when
    /// it is a passage (see [`BLANK`]) and an empty one when it is a
    /// question, which the store reads as "no vector" and answers lexically.
    async fn embed(&self, texts: &[String], kind: &str) -> Result<Vec<Vec<f32>>, StoreError> {
        let passage = kind != "query";
        let sent: Vec<(usize, String)> = texts
            .iter()
            .enumerate()
            .filter_map(|(i, text)| {
                if !text.trim().is_empty() {
                    Some((i, clip(text)))
                } else if passage {
                    Some((i, BLANK.to_string()))
                } else {
                    None
                }
            })
            .collect();
        let mut out: Vec<Vec<f32>> = vec![Vec::new(); texts.len()];
        if sent.is_empty() {
            return Ok(out);
        }
        let input: Vec<&str> = sent.iter().map(|(_, text)| text.as_str()).collect();
        let body = serde_json::json!({
            "model": self.cfg.embed_model,
            "input": input,
            "input_type": input_type(kind),
        });
        let wanted = sent.len();
        let rows = self
            .exchange(Endpoint::Embed, body, self.limit_for(wanted), |answer| {
                vectors(answer, wanted)
            })
            .await?;
        for ((i, _), row) in sent.iter().zip(rows) {
            if let Some(slot) = out.get_mut(*i) {
                *slot = row;
            }
        }
        Ok(out)
    }

    /// Documents with nothing in them are not sent and are never ranked, and
    /// an empty question ranks nothing: the provider refuses the whole
    /// request for either.
    async fn rerank(
        &self,
        query: &str,
        docs: &[String],
        k: usize,
    ) -> Result<Vec<(usize, f32)>, StoreError> {
        let sent: Vec<(usize, String)> = docs
            .iter()
            .enumerate()
            .filter(|(_, doc)| !doc.trim().is_empty())
            .map(|(i, doc)| (i, clip(doc)))
            .collect();
        if sent.is_empty() || k == 0 || query.trim().is_empty() {
            return Ok(vec![]);
        }
        let documents: Vec<&str> = sent.iter().map(|(_, doc)| doc.as_str()).collect();
        let body = serde_json::json!({
            "model": self.cfg.rerank_model,
            "query": clip(query),
            "documents": documents,
            "top_n": k.min(sent.len()),
        });
        let count = sent.len();
        let ranked = self
            .exchange(Endpoint::Rerank, body, self.limit_for(1), |answer| {
                ranking(answer, count, k)
            })
            .await?;
        // Back from places among the documents sent to places among `docs`.
        Ok(ranked
            .into_iter()
            .filter_map(|(place, score)| sent.get(place).map(|(i, _)| (*i, score)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{HttpResponse, TransportError};
    use nscore::TextEncoder;
    use std::collections::VecDeque;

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
        /// How long each answer takes, in the order of the requests. A
        /// request past the end of the list is answered at once.
        delays: Mutex<VecDeque<Duration>>,
    }

    impl Recorder {
        fn new(answers: Vec<Result<HttpResponse, TransportError>>) -> Arc<Self> {
            Self::slow(answers, vec![])
        }

        fn slow(
            answers: Vec<Result<HttpResponse, TransportError>>,
            delays: Vec<Duration>,
        ) -> Arc<Self> {
            Arc::new(Self {
                answers: Mutex::new(answers.into()),
                sent: Mutex::new(Vec::new()),
                delays: Mutex::new(delays.into()),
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
            let delay = self.delays.lock().unwrap().pop_front();
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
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

    fn down() -> Result<HttpResponse, TransportError> {
        status(503, serde_json::json!({}))
    }

    fn config(timeout_ms: u64) -> RemoteEncoderConfig {
        RemoteEncoderConfig {
            base_url: "https://provider.test/api/".into(),
            api_key: KEY.into(),
            embed_model: "baai/bge-m3".into(),
            rerank_model: "mongodb/rerank-2.5-lite".into(),
            timeout_ms,
        }
    }

    fn encoder(transport: Arc<Recorder>) -> RemoteEncoder {
        RemoteEncoder::new(config(2000), transport)
    }

    fn texts(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn one_vector() -> serde_json::Value {
        serde_json::json!({"data": [{"index": 0, "embedding": [1.0, 0.0]}]})
    }

    fn one_ranked() -> serde_json::Value {
        serde_json::json!({"results": [{"index": 0, "relevance_score": 0.7}]})
    }

    fn state(enc: &RemoteEncoder, endpoint: Endpoint) -> Breaker {
        *enc.breaker(endpoint)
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

    /// Components whose squares overflow an `f32` still have a direction.
    #[tokio::test]
    async fn a_vector_of_large_components_is_scaled_and_not_refused() {
        let wire = Recorder::new(vec![ok(serde_json::json!({"data": [
            {"index": 0, "embedding": [3.0e20, 4.0e20]},
        ]}))]);
        let got = encoder(wire).embed(&texts(&["a"]), "query").await.unwrap();
        assert!((got[0][0] - 0.6).abs() < 1e-6 && (got[0][1] - 0.8).abs() < 1e-6);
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
            // an index that is a string: its place cannot be guessed
            serde_json::json!({"data": [
                {"index": "1", "embedding": [1.0]}, {"index": "0", "embedding": [1.0]}]}),
            // an index that is not a whole number
            serde_json::json!({"data": [
                {"index": 0, "embedding": [1.0]}, {"index": 1.5, "embedding": [1.0]}]}),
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
            let enc = encoder(wire);
            let got = enc.embed(&texts(&["a", "b"]), "query").await;
            assert!(got.is_err(), "accepted {body}");
            // Answered with HTTP 200, and still a failed call.
            assert_eq!(enc.spend().embed_calls, 0, "{body}");
            assert_eq!(enc.spend().failed_calls, 1, "{body}");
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

    /// A document the provider names twice comes back once, at its best
    /// place, and does not push another document out of the first `k`.
    #[tokio::test]
    async fn a_document_ranked_twice_comes_back_once() {
        let wire = Recorder::new(vec![ok(serde_json::json!({"results": [
            {"index": 3, "relevance_score": 0.9},
            {"index": 3, "relevance_score": 0.8},
            {"index": 1, "relevance_score": 0.5},
        ]}))]);
        let got = encoder(wire)
            .rerank("q", &texts(&["a", "b", "c", "d"]), 2)
            .await
            .unwrap();
        assert_eq!(got, vec![(3, 0.9), (1, 0.5)]);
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

    /// The provider refuses a whole request for one empty text. A passage
    /// with nothing in it still has to get a vector, or the store's backfill
    /// picks it again on every pass; a question with nothing in it has
    /// nothing to search for.
    #[tokio::test]
    async fn an_empty_passage_is_sent_as_a_space_and_an_empty_question_is_not_sent() {
        let wire = Recorder::new(vec![ok(serde_json::json!({"data": [
            {"index": 0, "embedding": [0.0, 1.0]},
            {"index": 1, "embedding": [1.0, 0.0]},
        ]}))]);
        let enc = encoder(wire.clone());
        let got = enc.embed(&texts(&["", "a"]), "passage").await.unwrap();
        assert_eq!(got, vec![vec![0.0, 1.0], vec![1.0, 0.0]]);
        assert_eq!(
            wire.sent.lock().unwrap()[0].body["input"],
            serde_json::json!([" ", "a"])
        );

        // One vector per text all the same: an empty one, which the store
        // reads as "no vector".
        let got = enc.embed(&texts(&["  \n"]), "query").await.unwrap();
        assert_eq!(got, vec![Vec::<f32>::new()]);
        assert_eq!(wire.count(), 1, "the empty question was sent");
    }

    /// Empty documents are left out of the request, and the places that come
    /// back are places among the documents the caller gave.
    #[tokio::test]
    async fn empty_documents_are_left_out_of_a_rerank_and_the_places_still_fit() {
        let wire = Recorder::new(vec![ok(serde_json::json!({"results": [
            {"index": 1, "relevance_score": 0.9},
            {"index": 0, "relevance_score": 0.5},
        ]}))]);
        let enc = encoder(wire.clone());
        let got = enc
            .rerank("q", &texts(&["", "a", "  ", "b"]), 4)
            .await
            .unwrap();
        assert_eq!(got, vec![(3, 0.9), (1, 0.5)]);
        {
            let sent = wire.sent.lock().unwrap();
            assert_eq!(sent[0].body["documents"], serde_json::json!(["a", "b"]));
            assert_eq!(sent[0].body["top_n"], 2);
        }

        // Nothing left to rank, or nothing to rank it against: no request.
        assert!(enc
            .rerank("q", &texts(&["", " "]), 2)
            .await
            .unwrap()
            .is_empty());
        assert!(enc
            .rerank("  ", &texts(&["a"]), 2)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(wire.count(), 1);
    }

    #[tokio::test]
    async fn a_long_text_is_cut_before_it_is_sent() {
        let wire = Recorder::new(vec![ok(one_vector()), ok(one_ranked())]);
        let enc = encoder(wire.clone());
        let long = "ž".repeat(MAX_TEXT_CHARS + 500);
        enc.embed(std::slice::from_ref(&long), "passage")
            .await
            .unwrap();
        enc.rerank("q", std::slice::from_ref(&long), 1)
            .await
            .unwrap();
        let sent = wire.sent.lock().unwrap();
        let embedded = sent[0].body["input"][0].as_str().unwrap();
        assert_eq!(embedded.chars().count(), MAX_TEXT_CHARS);
        let ranked = sent[1].body["documents"][0].as_str().unwrap();
        assert_eq!(ranked.chars().count(), MAX_TEXT_CHARS);
    }

    /// One question keeps the plain limit; the backfill's 64 texts get nine
    /// times it.
    #[test]
    fn a_batch_is_given_more_time_than_one_text() {
        let enc = encoder(Recorder::new(vec![]));
        assert_eq!(enc.limit_for(1), Duration::from_millis(2000));
        assert_eq!(enc.limit_for(7), Duration::from_millis(2000));
        assert_eq!(enc.limit_for(8), Duration::from_millis(4000));
        assert_eq!(enc.limit_for(64), Duration::from_millis(18_000));
    }

    #[tokio::test]
    async fn a_refusal_names_the_status_and_the_providers_words_and_never_the_key() {
        let wire = Recorder::new(vec![status(
            401,
            serde_json::json!({"error": {
                "message": format!("No auth credentials found for {KEY}"), "code": 401}}),
        )]);
        let err = encoder(wire)
            .embed(&texts(&["a"]), "query")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("401"), "{err}");
        assert!(err.contains("No auth credentials found"), "{err}");
        // The provider echoed the key, and it is cut out.
        assert!(!err.contains(KEY), "{err}");
        assert!(err.contains("[key]"), "{err}");
    }

    /// Two failures in a row and the third call is not sent; when the pause
    /// ends one call goes out, and its answer puts the endpoint back. A
    /// provider that is down costs a search one failed call per window, not
    /// one per search.
    #[tokio::test]
    async fn two_failed_calls_in_a_row_pause_the_endpoint_until_a_trial_call_is_answered() {
        let wire = Recorder::new(vec![
            status(429, serde_json::json!({"error": {"message": "slow down"}})),
            Err(TransportError::Network("connection reset".into())),
            ok(one_vector()),
        ]);
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(wire.count(), 2);
        assert!(matches!(state(&enc, Endpoint::Embed), Breaker::Open { .. }));

        let refused = enc.embed(&q, "query").await.unwrap_err().to_string();
        assert!(refused.contains("not dialled"), "{refused}");
        assert_eq!(wire.count(), 2, "a call went out during the pause");
        // Not sent, so not a failed call.
        assert_eq!(enc.spend().failed_calls, 2);

        enc.end_pause();
        assert_eq!(enc.embed(&q, "query").await.unwrap(), vec![vec![1.0, 0.0]]);
        assert_eq!(wire.count(), 3);
        assert_eq!(
            state(&enc, Endpoint::Embed),
            Breaker::Closed { failures: 0 }
        );
    }

    /// After a pause the endpoint is on trial: one more failure and it is
    /// out again, without waiting for a second one.
    #[tokio::test]
    async fn a_failed_trial_call_starts_the_pause_again() {
        let wire = Recorder::new(vec![down(), down(), down()]);
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_err());
        enc.end_pause();
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(wire.count(), 3);
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(wire.count(), 3, "it dialled again right after the trial");
    }

    #[tokio::test]
    async fn an_answered_call_between_two_failures_keeps_it_dialling() {
        let wire = Recorder::new(vec![down(), ok(one_vector()), down(), ok(one_vector())]);
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_ok());
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_ok());
        assert_eq!(wire.count(), 4);
    }

    /// A provider that embeds and has no rerank endpoint answers every other
    /// call of a search. Counted together, the failures never reach two in a
    /// row; counted per endpoint, the rerank is paused and the embedding
    /// goes on.
    #[tokio::test]
    async fn a_provider_that_cannot_rerank_has_its_rerank_paused_and_still_embeds() {
        let no_rerank = || status(404, serde_json::json!({"error": {"message": "Not Found"}}));
        let wire = Recorder::new(vec![
            ok(one_vector()),
            no_rerank(),
            ok(one_vector()),
            no_rerank(),
            ok(one_vector()),
        ]);
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        for _ in 0..2 {
            assert!(enc.embed(&q, "query").await.is_ok());
            assert!(enc.rerank("a", &q, 1).await.is_err());
        }
        assert_eq!(wire.count(), 4);
        assert!(matches!(
            state(&enc, Endpoint::Rerank),
            Breaker::Open { .. }
        ));

        let refused = enc.rerank("a", &q, 1).await.unwrap_err().to_string();
        assert!(refused.contains("not dialled"), "{refused}");
        assert!(enc.embed(&q, "query").await.is_ok());
        assert_eq!(wire.count(), 5, "only the embedding went out");
    }

    /// A gateway that answers HTTP 200 with an error in the body has not
    /// answered: the call fails with the provider's words, and two of them
    /// pause the endpoint.
    #[tokio::test]
    async fn an_error_inside_a_200_answer_is_a_failed_call() {
        let refused =
            || ok(serde_json::json!({"error": {"message": "No successful provider responses"}}));
        let wire = Recorder::new(vec![refused(), refused()]);
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        let err = enc.embed(&q, "query").await.unwrap_err().to_string();
        assert!(err.contains("No successful provider responses"), "{err}");
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(enc.spend().embed_calls, 0);
        assert_eq!(enc.spend().failed_calls, 2);

        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(wire.count(), 2, "it dialled a third time");
    }

    /// The same for an answer of the wrong shape, on both endpoints.
    #[tokio::test]
    async fn an_answer_of_the_wrong_shape_counts_towards_the_pause() {
        let wrong = || ok(serde_json::json!({"object": "list"}));
        let wire = Recorder::new(vec![wrong(), wrong(), wrong(), wrong()]);
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.rerank("a", &q, 1).await.is_err());
        assert!(enc.rerank("a", &q, 1).await.is_err());
        assert_eq!(wire.count(), 4);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.rerank("a", &q, 1).await.is_err());
        assert_eq!(wire.count(), 4);
        assert_eq!(enc.spend().failed_calls, 4);
    }

    /// Turns overlap. When two of them meet the end of a pause, one call
    /// goes out and the other is refused; it does not matter which.
    #[tokio::test]
    async fn only_one_trial_call_goes_out_when_two_callers_meet_the_end_of_a_pause() {
        let wire = Recorder::slow(
            vec![down(), down(), ok(one_vector())],
            vec![
                Duration::ZERO,
                Duration::ZERO,
                // The trial call is still out when the second caller arrives.
                Duration::from_millis(50),
            ],
        );
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_err());
        enc.end_pause();

        let (first, second) = tokio::join!(enc.embed(&q, "query"), enc.embed(&q, "query"));
        assert_eq!(wire.count(), 3, "both callers dialled");
        assert!(first.is_ok() != second.is_ok(), "{first:?} {second:?}");
        assert_eq!(
            state(&enc, Endpoint::Embed),
            Breaker::Closed { failures: 0 }
        );
    }

    /// A trial call whose caller went away never reports back. The endpoint
    /// waits for it up to a deadline and then lets the next caller try.
    #[tokio::test]
    async fn a_trial_call_that_was_dropped_does_not_keep_the_endpoint_out() {
        let wire = Recorder::slow(
            vec![down(), down(), ok(one_vector()), ok(one_vector())],
            vec![Duration::ZERO, Duration::ZERO, Duration::from_secs(30)],
        );
        let enc = encoder(wire.clone());
        let q = texts(&["a"]);
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_err());
        enc.end_pause();

        // The caller gives up after 20 ms and drops the call.
        let dropped = tokio::time::timeout(Duration::from_millis(20), enc.embed(&q, "query")).await;
        assert!(dropped.is_err());
        assert_eq!(wire.count(), 3);
        assert!(matches!(
            state(&enc, Endpoint::Embed),
            Breaker::Probing { .. }
        ));
        // Still waited for: the next caller is refused.
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(wire.count(), 3);

        enc.end_pause();
        assert!(enc.embed(&q, "query").await.is_ok());
        assert_eq!(wire.count(), 4);
    }

    #[tokio::test]
    async fn a_request_past_its_limit_is_a_failed_call_and_does_not_hold_the_caller() {
        let wire = Recorder::slow(
            vec![],
            vec![Duration::from_secs(30), Duration::from_secs(30)],
        );
        let enc = RemoteEncoder::new(config(30), wire.clone());
        let q = texts(&["a"]);
        let started = Instant::now();
        let err = enc.embed(&q, "query").await.unwrap_err().to_string();
        assert!(err.contains("30 ms"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(enc.spend().failed_calls, 1);

        // A second one, and the endpoint is paused like after any failure.
        assert!(enc.embed(&q, "query").await.is_err());
        assert!(enc.embed(&q, "query").await.is_err());
        assert_eq!(wire.count(), 2);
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

    /// A provider that reports a nonsense count stops the sum at its top and
    /// does not turn it over.
    #[test]
    fn the_sums_stop_at_their_top_and_do_not_wrap() {
        let sum = AtomicU64::new(u64::MAX - 1);
        add(&sum, 5);
        assert_eq!(sum.load(Ordering::Relaxed), u64::MAX);
    }
}
