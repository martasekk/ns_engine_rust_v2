//! How the crate reaches the index service: one request in, a status and a
//! JSON body out.
//!
//! The trait exists so that every test of the client runs against a scripted
//! double, with no network and no service. The real implementation is a thin
//! layer over `reqwest` and decides nothing: what a status means is the
//! client's business (`meili.rs`).

use crate::error::DatastoreError;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// A key for the index service. It does not print itself: a key that reaches
/// a log through a `{:?}` of some larger struct is a key that has leaked.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(key: impl Into<String>) -> Result<Self, DatastoreError> {
        let key = key.into();
        if key.is_empty() {
            return Err(DatastoreError::Invalid {
                field: "key",
                reason: "is empty".into(),
            });
        }
        if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(DatastoreError::Invalid {
                field: "key",
                reason: "holds a space or a control character".into(),
            });
        }
        Ok(Self(key))
    }

    /// The key itself, for the one place that sends it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

/// One request to the service. `path` starts with `/`; the transport knows
/// the host.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub method: Method,
    pub path: &'a str,
    pub key: &'a ApiKey,
    pub body: Option<&'a Value>,
    pub timeout: Duration,
}

/// A completed exchange, whatever its status. An empty body is `Value::Null`.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: Value,
}

/// An exchange that did not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportFailure {
    Timeout,
    Network(String),
    /// A body arrived and is not JSON.
    BadBody(String),
}

#[async_trait]
pub trait SearchTransport: Send + Sync {
    async fn send(&self, request: Request<'_>) -> Result<Response, TransportFailure>;
}

/// The real transport.
pub struct ReqwestTransport {
    client: reqwest::Client,
    base: String,
}

impl ReqwestTransport {
    /// `base_url` is the service's address, such as `http://127.0.0.1:7700`.
    pub fn new(base_url: &str) -> Result<Self, DatastoreError> {
        let base = base_url.trim_end_matches('/');
        let rest = base
            .strip_prefix("https://")
            .or_else(|| base.strip_prefix("http://"));
        match rest {
            Some(host) if !host.is_empty() => {}
            _ => {
                return Err(DatastoreError::Invalid {
                    field: "url",
                    reason: "is not an http:// or https:// address".into(),
                })
            }
        }
        let client =
            reqwest::Client::builder()
                .build()
                .map_err(|e| DatastoreError::Unavailable {
                    reason: format!("the HTTP client could not be built: {e}"),
                })?;
        Ok(Self {
            client,
            base: base.to_string(),
        })
    }
}

fn failure(e: reqwest::Error) -> TransportFailure {
    if e.is_timeout() {
        TransportFailure::Timeout
    } else {
        TransportFailure::Network(e.without_url().to_string())
    }
}

#[async_trait]
impl SearchTransport for ReqwestTransport {
    async fn send(&self, request: Request<'_>) -> Result<Response, TransportFailure> {
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Patch => reqwest::Method::PATCH,
            Method::Delete => reqwest::Method::DELETE,
        };
        let mut builder = self
            .client
            .request(method, format!("{}{}", self.base, request.path))
            .bearer_auth(request.key.expose())
            .timeout(request.timeout);
        if let Some(body) = request.body {
            builder = builder.json(body);
        }
        let response = builder.send().await.map_err(failure)?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await.map_err(failure)?;
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).map_err(|e| TransportFailure::BadBody(e.to_string()))?
        };
        Ok(Response { status, body })
    }
}

/// What a [`ScriptedTransport`] was asked to send.
#[derive(Debug, Clone, PartialEq)]
pub struct SentRequest {
    pub method: Method,
    pub path: String,
    pub key: String,
    pub body: Option<Value>,
    pub timeout: Duration,
}

/// A test double: hands back the queued replies in order and records every
/// request. Public so that the crates using the datastore can test against it
/// too.
pub struct ScriptedTransport {
    replies: Mutex<VecDeque<Result<Response, TransportFailure>>>,
    sent: Mutex<Vec<SentRequest>>,
}

impl ScriptedTransport {
    pub fn new(replies: Vec<Result<Response, TransportFailure>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            sent: Mutex::new(Vec::new()),
        }
    }

    /// A completed exchange, for building the queue.
    pub fn reply(status: u16, body: Value) -> Result<Response, TransportFailure> {
        Ok(Response { status, body })
    }

    pub fn sent(&self) -> Vec<SentRequest> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl SearchTransport for ScriptedTransport {
    async fn send(&self, request: Request<'_>) -> Result<Response, TransportFailure> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(SentRequest {
                method: request.method,
                path: request.path.to_string(),
                key: request.key.expose().to_string(),
                body: request.body.cloned(),
                timeout: request.timeout,
            });
        self.replies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| {
                Err(TransportFailure::Network(
                    "the scripted transport has no reply left".into(),
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_never_prints_itself() {
        let key = ApiKey::new("s3cret-value").unwrap();
        assert_eq!(format!("{key:?}"), "ApiKey(..)");
        assert_eq!(key.expose(), "s3cret-value");
    }

    #[test]
    fn a_key_is_one_token() {
        for bad in ["", "two words", "line\nbreak", " padded"] {
            assert!(ApiKey::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_real_transport_needs_an_http_address() {
        assert!(ReqwestTransport::new("http://127.0.0.1:7700/").is_ok());
        assert!(ReqwestTransport::new("https://search.example").is_ok());
        for bad in ["", "127.0.0.1:7700", "ftp://search.example", "http://"] {
            assert!(ReqwestTransport::new(bad).is_err(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn the_scripted_transport_replays_in_order_and_records_what_was_sent() {
        let transport = ScriptedTransport::new(vec![
            ScriptedTransport::reply(200, serde_json::json!({"n": 1})),
            Err(TransportFailure::Timeout),
        ]);
        let key = ApiKey::new("k").unwrap();
        let body = serde_json::json!({"q": "x"});
        let request = Request {
            method: Method::Post,
            path: "/a",
            key: &key,
            body: Some(&body),
            timeout: Duration::from_secs(3),
        };
        assert_eq!(
            transport.send(request).await.unwrap().body,
            serde_json::json!({"n": 1})
        );
        assert_eq!(
            transport.send(request).await,
            Err(TransportFailure::Timeout)
        );
        assert!(matches!(
            transport.send(request).await,
            Err(TransportFailure::Network(_))
        ));
        let sent = transport.sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0].path, "/a");
        assert_eq!(sent[0].key, "k");
        assert_eq!(sent[0].body, Some(body));
    }
}
