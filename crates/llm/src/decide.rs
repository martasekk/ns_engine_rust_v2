//! A turn classifier on OpenRouter's Decisions API: Jev, TypeSafe's decision model (flow-switching
//! plan FS-4, classifier-router JR-6). One `choice` question per call; the answer is a probability per
//! option and nothing is generated. One attempt with a time limit and no retry, because the call sits
//! in front of every reply: a slow classifier must cost at most its limit, and the engine keeps
//! whatever flow was on when it fails.
//!
//! The request is the shape FS-2 measured on 2 Dec 2026: the two turns before as `conversation`, the
//! customer's message as `latest_message`, and the options as the question's `criteria`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nscore::{
    Classification, ClassifyError, ClassifyRequest, Permille, TurnClassifier, Usage, UsageSink,
};

use crate::transport::HttpTransport;

/// Calls a decision model with one `choice` question.
pub struct JevClient {
    transport: Arc<dyn HttpTransport>,
    api_key: String,
    url: String,
    model: String,
    timeout: Duration,
}

impl JevClient {
    /// The Decisions endpoint on OpenRouter. Configuration rather than a constant in the call, since
    /// the API is marked alpha and its path may move.
    pub const DEFAULT_URL: &'static str = "https://openrouter.ai/api/alpha/decisions";
    /// The model FS-2 measured.
    pub const DEFAULT_MODEL: &'static str = "typesafe/jev-1.14";
    /// Classifier-router D5: one attempt, at most this long.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(1500);

    pub fn new(transport: Arc<dyn HttpTransport>, api_key: String) -> Self {
        Self {
            transport,
            api_key,
            url: Self::DEFAULT_URL.to_string(),
            model: Self::DEFAULT_MODEL.to_string(),
            timeout: Self::DEFAULT_TIMEOUT,
        }
    }

    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn body(&self, req: &ClassifyRequest<'_>) -> serde_json::Value {
        let conversation: Vec<serde_json::Value> = req
            .conversation
            .iter()
            .map(|(from, text)| serde_json::json!({ "from": from, "text": text }))
            .collect();
        serde_json::json!({
            "model": self.model,
            "state": {
                "conversation": conversation,
                "latest_message": { "from": "customer", "text": req.latest },
            },
            "questions": {
                "choice": {
                    "type": "choice",
                    "instructions": req.instructions,
                    "criteria": req.options,
                },
            },
        })
    }

    fn record(&self, sink: Option<&UsageSink>, body: &serde_json::Value, took: Duration) {
        let Some(sink) = sink else {
            return;
        };
        let count =
            |v: &serde_json::Value| v.as_u64().map(|n| u32::try_from(n).unwrap_or(u32::MAX));
        let usage = &body["usage"];
        let (prompt_tokens, completion_tokens, estimated) = match (
            count(&usage["input_tokens"]),
            count(&usage["output_tokens"]),
        ) {
            (Some(input), Some(output)) => (input, output, false),
            _ => (0, 0, true),
        };
        sink.record(Usage {
            role: "classifier".to_string(),
            model: self.model.clone(),
            prompt_tokens,
            completion_tokens,
            estimated,
            attempts: 1,
            latency_ms: u32::try_from(took.as_millis()).unwrap_or(u32::MAX),
            tools_tokens: 0,
            cached_tokens: 0,
        });
    }
}

/// The answer to the `choice` question, checked against the options asked: every option once and
/// nothing else, every value in 0..=1, and a sum near 1. Servers round, so a sum within half a
/// hundredth per option is renormalised; anything further is malformed.
fn parse(
    options: &std::collections::BTreeMap<String, String>,
    body: &serde_json::Value,
) -> Result<Classification, ClassifyError> {
    let malformed = ClassifyError::Malformed;
    let answer = body["answers"]["choice"]["probabilities"]
        .as_object()
        .ok_or_else(|| malformed("no probabilities for the choice question".into()))?;
    if answer.len() != options.len() || options.keys().any(|k| !answer.contains_key(k)) {
        let got: Vec<&String> = answer.keys().collect();
        let asked: Vec<&String> = options.keys().collect();
        return Err(malformed(format!("answered {got:?}, asked {asked:?}")));
    }
    let mut values = Vec::with_capacity(answer.len());
    for (key, value) in answer {
        match value.as_f64() {
            Some(v) if v.is_finite() && (0.0..=1.0).contains(&v) => values.push((key, v)),
            _ => return Err(malformed(format!("{key}: {value} is not a probability"))),
        }
    }
    let sum: f64 = values.iter().map(|(_, v)| v).sum();
    // usize to f64 is exact for any count of options a request can carry.
    let slack = values.len() as f64 * 0.005;
    if (sum - 1.0).abs() > slack {
        return Err(malformed(format!("the probabilities sum to {sum}")));
    }
    let mut probabilities = std::collections::BTreeMap::new();
    for (key, v) in values {
        let p = Permille::from_probability(v / sum)
            .ok_or_else(|| malformed(format!("{key}: {v} does not scale")))?;
        probabilities.insert(key.clone(), p);
    }
    Classification::new(probabilities)
        .ok_or_else(|| malformed("the probabilities do not make a distribution".into()))
}

#[async_trait]
impl TurnClassifier for JevClient {
    async fn classify(&self, req: &ClassifyRequest<'_>) -> Result<Classification, ClassifyError> {
        let body = self.body(req);
        let headers = [
            (
                "authorization".to_string(),
                format!("Bearer {}", self.api_key),
            ),
            ("content-type".to_string(), "application/json".to_string()),
            ("x-title".to_string(), "ns-harness".to_string()),
        ];
        let started = Instant::now();
        let response = tokio::time::timeout(
            self.timeout,
            self.transport.post(&self.url, &headers, &body),
        )
        .await
        .map_err(|_| ClassifyError::Timeout)?
        .map_err(|e| ClassifyError::Unavailable(e.to_string()))?;
        // Counted like any model call (classifier-router D6), once, whatever the answer says.
        self.record(req.usage, &response.body, started.elapsed());
        match response.status {
            200..=299 => parse(req.options, &response.body),
            status @ 400..=499 if status != 429 => Err(ClassifyError::Refused {
                status,
                detail: response.body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            }),
            status => Err(ClassifyError::Unavailable(format!("HTTP {status}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{HttpResponse, MockTransport, TransportError};
    use std::collections::BTreeMap;

    fn options() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("general".to_string(), "Anything else.".to_string()),
            ("order_status".to_string(), "Where an order is.".to_string()),
            ("returns".to_string(), "Sending something back.".to_string()),
        ])
    }

    fn answer(probabilities: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "answers": { "choice": { "type": "choice", "choice": "returns", "probabilities": probabilities } },
            "usage": { "input_tokens": 519, "output_tokens": 40, "cost": 0.0000218 },
        })
    }

    async fn classify_with(
        transport: Arc<dyn HttpTransport>,
        sink: Option<&UsageSink>,
    ) -> Result<Classification, ClassifyError> {
        let options = options();
        let conversation = [
            ("customer".to_string(), "Kde je ZR-1002?".to_string()),
            ("assistant".to_string(), "Je na cestě.".to_string()),
        ];
        let req = ClassifyRequest {
            conversation: &conversation,
            latest: "Chci ji vrátit.",
            instructions: "Which is the customer's latest message about?",
            options: &options,
            usage: sink,
        };
        JevClient::new(transport, "k".into()).classify(&req).await
    }

    #[tokio::test]
    async fn the_request_is_the_shape_fs_2_measured() {
        let mock = MockTransport::ok(vec![answer(
            serde_json::json!({"general": 0, "order_status": 0.05, "returns": 0.95}),
        )]);
        let got = classify_with(mock.clone(), None).await.unwrap();
        assert_eq!(
            got.top().map(|(k, p)| (k.to_string(), p.get())),
            Some(("returns".to_string(), 950))
        );
        let sent = mock.requests.lock().unwrap()[0].clone();
        assert_eq!(
            sent,
            serde_json::json!({
                "model": "typesafe/jev-1.14",
                "state": {
                    "conversation": [
                        {"from": "customer", "text": "Kde je ZR-1002?"},
                        {"from": "assistant", "text": "Je na cestě."}
                    ],
                    "latest_message": {"from": "customer", "text": "Chci ji vrátit."}
                },
                "questions": {"choice": {
                    "type": "choice",
                    "instructions": "Which is the customer's latest message about?",
                    "criteria": {
                        "general": "Anything else.",
                        "order_status": "Where an order is.",
                        "returns": "Sending something back."
                    }
                }}
            })
        );
    }

    #[tokio::test]
    async fn a_rounded_answer_is_renormalised() {
        let mock = MockTransport::ok(vec![answer(
            serde_json::json!({"general": 0.33, "order_status": 0.33, "returns": 0.33}),
        )]);
        let got = classify_with(mock, None).await.unwrap();
        let sum: u32 = got
            .probabilities()
            .values()
            .map(|p| u32::from(p.get()))
            .sum();
        assert!(sum.abs_diff(1000) <= 5, "{sum}");
    }

    #[tokio::test]
    async fn an_answer_that_does_not_fit_the_question_is_malformed() {
        for bad in [
            serde_json::json!({"general": 0.5, "order_status": 0.5}),
            serde_json::json!({"general": 0.5, "order_status": 0.5, "returns": 0, "billing": 0}),
            serde_json::json!({"general": 0.3, "order_status": 0.3, "returns": 0.3}),
            serde_json::json!({"general": 1.5, "order_status": 0, "returns": 0}),
            serde_json::json!({"general": "high", "order_status": 0, "returns": 0}),
        ] {
            let mock = MockTransport::ok(vec![answer(bad.clone())]);
            let got = classify_with(mock, None).await;
            assert!(
                matches!(got, Err(ClassifyError::Malformed(_))),
                "{bad}: {got:?}"
            );
        }
        let mock = MockTransport::ok(vec![serde_json::json!({"answers": {}})]);
        assert!(matches!(
            classify_with(mock, None).await,
            Err(ClassifyError::Malformed(_))
        ));
    }

    #[tokio::test]
    async fn refusals_and_outages_are_told_apart() {
        let status = |code: u16| {
            MockTransport::new(vec![Ok(HttpResponse {
                status: code,
                body: serde_json::json!({"error": {"message": "nope"}}),
            })])
        };
        assert!(matches!(
            classify_with(status(400), None).await,
            Err(ClassifyError::Refused { status: 400, .. })
        ));
        assert!(matches!(
            classify_with(status(429), None).await,
            Err(ClassifyError::Unavailable(_))
        ));
        assert!(matches!(
            classify_with(status(503), None).await,
            Err(ClassifyError::Unavailable(_))
        ));
        let down = MockTransport::new(vec![Err(TransportError::Network("refused".into()))]);
        assert!(matches!(
            classify_with(down, None).await,
            Err(ClassifyError::Unavailable(_))
        ));
    }

    /// Answers after `delay`, to prove the limit is kept.
    struct Slow(Duration);
    #[async_trait]
    impl HttpTransport for Slow {
        async fn post(
            &self,
            _url: &str,
            _headers: &[(String, String)],
            _body: &serde_json::Value,
        ) -> Result<HttpResponse, TransportError> {
            tokio::time::sleep(self.0).await;
            Ok(HttpResponse {
                status: 200,
                body: serde_json::json!({}),
            })
        }
    }

    #[tokio::test]
    async fn a_slow_answer_is_a_timeout() {
        let options = options();
        let req = ClassifyRequest {
            conversation: &[],
            latest: "hi",
            instructions: "Which?",
            options: &options,
            usage: None,
        };
        let client = JevClient::new(Arc::new(Slow(Duration::from_millis(500))), "k".into())
            .with_timeout(Duration::from_millis(20));
        assert!(matches!(
            client.classify(&req).await,
            Err(ClassifyError::Timeout)
        ));
    }

    #[tokio::test]
    async fn one_call_is_one_usage_record() {
        let sink = UsageSink::new();
        let mock = MockTransport::ok(vec![answer(
            serde_json::json!({"general": 1, "order_status": 0, "returns": 0}),
        )]);
        classify_with(mock, Some(&sink)).await.unwrap();
        let recorded = sink.drain();
        assert_eq!(recorded.len(), 1);
        assert_eq!(
            (
                recorded[0].role.as_str(),
                recorded[0].prompt_tokens,
                recorded[0].estimated
            ),
            ("classifier", 519, false)
        );
    }
}
