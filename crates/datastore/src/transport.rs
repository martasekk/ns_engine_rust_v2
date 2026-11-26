//! How the crate reaches a service over HTTP, the index and a shop's API
//! alike: one request in, a status and a JSON body out.
//!
//! The trait exists so that every test of a client runs against a scripted
//! double, with no network and no service. The real implementation is a thin
//! layer over `reqwest` and decides nothing: what a status means is the
//! business of whoever sent the request (`meili.rs`, a shop source).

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

/// How a request carries its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthScheme {
    /// `Authorization: Bearer <key>`: the index service.
    Bearer,
    /// HTTP Basic with the key as the user name and an empty password: what a
    /// PrestaShop Webservice takes.
    Basic,
}

/// One request to the service. `path` starts with `/`; the transport knows
/// the host.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub method: Method,
    pub path: &'a str,
    pub key: &'a ApiKey,
    pub scheme: AuthScheme,
    pub body: Option<&'a Value>,
    pub timeout: Duration,
}

/// A completed exchange, whatever its status. An empty body is `Value::Null`,
/// and so is a body that is not JSON under a status outside 2xx: a service's
/// error page is not something a caller can use, and the status is.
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
    /// A body arrived under a 2xx status and is not JSON.
    BadBody(String),
}

#[async_trait]
pub trait SearchTransport: Send + Sync {
    async fn send(&self, request: Request<'_>) -> Result<Response, TransportFailure>;
}

/// What a transport built by `without_redirects` calls itself.
const USER_AGENT: &str = concat!("ns-datastore/", env!("CARGO_PKG_VERSION"));

/// The real transport.
pub struct ReqwestTransport {
    client: reqwest::Client,
    base: String,
}

impl ReqwestTransport {
    /// `base_url` is the service's address, such as `http://127.0.0.1:7700`.
    pub fn new(base_url: &str) -> Result<Self, DatastoreError> {
        Self::build(base_url, reqwest::Client::builder())
    }

    /// For a service on the public internet. It follows no redirect: a
    /// redirect to another host drops the key, and the request then fails in
    /// a way that hides why. A 3xx comes back as its status instead. It also
    /// names itself, so that a shop's log shows who is asking.
    pub fn without_redirects(base_url: &str) -> Result<Self, DatastoreError> {
        Self::build(
            base_url,
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(USER_AGENT),
        )
    }

    fn build(base_url: &str, builder: reqwest::ClientBuilder) -> Result<Self, DatastoreError> {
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
        let client = builder.build().map_err(|e| DatastoreError::Unavailable {
            reason: format!("the HTTP client could not be built: {e}"),
        })?;
        Ok(Self {
            client,
            base: base.to_string(),
        })
    }
}

/// The body of an answer as JSON. Under a 2xx status a body that is not JSON
/// is a failure; under any other it is dropped, because the status already
/// says what happened and an error page must not turn a 401 into "bad body".
fn read_body(status: u16, bytes: &[u8]) -> Result<Value, TransportFailure> {
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    match serde_json::from_slice(bytes) {
        Ok(body) => Ok(body),
        Err(_) if !(200..300).contains(&status) => Ok(Value::Null),
        Err(e) => Err(TransportFailure::BadBody(e.to_string())),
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
        let builder = self
            .client
            .request(method, format!("{}{}", self.base, request.path))
            .timeout(request.timeout);
        let mut builder = match request.scheme {
            AuthScheme::Bearer => builder.bearer_auth(request.key.expose()),
            AuthScheme::Basic => builder.basic_auth(request.key.expose(), None::<&str>),
        };
        if let Some(body) = request.body {
            builder = builder.json(body);
        }
        let response = builder.send().await.map_err(failure)?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await.map_err(failure)?;
        let body = read_body(status, &bytes)?;
        Ok(Response { status, body })
    }
}

/// What a [`ScriptedTransport`] was asked to send.
#[derive(Debug, Clone, PartialEq)]
pub struct SentRequest {
    pub method: Method,
    pub path: String,
    pub key: String,
    pub scheme: AuthScheme,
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
                scheme: request.scheme,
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
            scheme: AuthScheme::Bearer,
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
        assert_eq!(sent[0].scheme, AuthScheme::Bearer);
    }

    #[test]
    fn a_body_that_is_not_json_fails_only_under_a_2xx_status() {
        assert_eq!(read_body(200, b""), Ok(Value::Null));
        assert_eq!(
            read_body(200, br#"{"a":1}"#),
            Ok(serde_json::json!({"a": 1}))
        );
        assert!(matches!(
            read_body(200, b"<html>"),
            Err(TransportFailure::BadBody(_))
        ));
        for status in [301, 401, 404, 500] {
            assert_eq!(read_body(status, b"<html>"), Ok(Value::Null), "{status}");
        }
        // A JSON error body is still handed over: the index's errors are JSON.
        assert_eq!(
            read_body(401, br#"{"code":"invalid_api_key"}"#),
            Ok(serde_json::json!({"code": "invalid_api_key"}))
        );
    }

    /// A server for one exchange on this machine: it answers the first
    /// request with `reply` and hands back the request's head as it arrived,
    /// in lower case.
    async fn one_exchange(reply: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut chunk = [0u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                head.extend_from_slice(&chunk[..n]);
            }
            socket.write_all(reply.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
            String::from_utf8_lossy(&head).to_lowercase()
        });
        (address, served)
    }

    fn get(key: &ApiKey, scheme: AuthScheme) -> Request<'_> {
        Request {
            method: Method::Get,
            path: "/api/products?display=%5Bid%5D",
            key,
            scheme,
            body: None,
            timeout: Duration::from_secs(5),
        }
    }

    #[tokio::test]
    async fn the_basic_scheme_sends_the_key_as_the_user_name_with_no_password() {
        let (address, served) =
            one_exchange("HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n[]")
                .await;
        let key = ApiKey::new("KEY123").unwrap();
        let transport = ReqwestTransport::without_redirects(&address).unwrap();
        let response = transport.send(get(&key, AuthScheme::Basic)).await.unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, serde_json::json!([]));
        let head = served.await.unwrap();
        // The base64 of "KEY123:", lower-cased with the rest of the head.
        assert!(head.contains("authorization: basic s0vzmtizog=="), "{head}");
        assert!(
            head.starts_with("get /api/products?display=%5bid%5d "),
            "{head}"
        );
        assert!(head.contains("user-agent: ns-datastore/"), "{head}");
    }

    #[tokio::test]
    async fn the_bearer_scheme_is_what_it_was() {
        let (address, served) =
            one_exchange("HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
        let key = ApiKey::new("KEY123").unwrap();
        let transport = ReqwestTransport::new(&address).unwrap();
        let response = transport.send(get(&key, AuthScheme::Bearer)).await.unwrap();
        assert_eq!(response.body, Value::Null);
        let head = served.await.unwrap();
        assert!(head.contains("authorization: bearer key123"), "{head}");
    }

    #[tokio::test]
    async fn an_error_page_under_a_401_is_a_401_and_not_a_bad_body() {
        let (address, _served) = one_exchange(
            "HTTP/1.1 401 Unauthorized\r\ncontent-length: 12\r\nconnection: close\r\n\r\n401 go away.",
        )
        .await;
        let key = ApiKey::new("KEY123").unwrap();
        let transport = ReqwestTransport::without_redirects(&address).unwrap();
        let response = transport.send(get(&key, AuthScheme::Basic)).await.unwrap();
        assert_eq!(
            response,
            Response {
                status: 401,
                body: Value::Null
            }
        );
    }

    #[tokio::test]
    async fn a_redirect_is_handed_back_and_not_followed() {
        // Nothing listens at the location: following it would fail the call.
        let (address, _served) = one_exchange(
            "HTTP/1.1 301 Moved Permanently\r\nlocation: http://127.0.0.1:9/elsewhere\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        )
        .await;
        let key = ApiKey::new("KEY123").unwrap();
        let transport = ReqwestTransport::without_redirects(&address).unwrap();
        let response = transport.send(get(&key, AuthScheme::Basic)).await.unwrap();
        assert_eq!(response.status, 301);
    }
}
