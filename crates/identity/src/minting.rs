//! Minting tokens for the tests, including ones no well-behaved client would
//! present.
//!
//! Both the verifier's tests and the resolvers' tests need the same forged
//! credentials, so the helpers live once here rather than once per module.

use std::collections::BTreeSet;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use crate::hmac::hmac_sha256;
use crate::jwt::{Hs256Verifier, SigningKeys};

pub(crate) const NOW_SECS: u64 = 1_700_000_000;
pub(crate) const KEY: &[u8] = b"current-signing-key";
pub(crate) const OLD_KEY: &[u8] = b"previous-signing-key";

pub(crate) fn b64u(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A compact JWS over any header and payload, however implausible: the
/// tests need to mint tokens a well-behaved client never would.
pub(crate) fn mint(key: &[u8], header: &str, payload: &str) -> String {
    let signed = format!("{}.{}", b64u(header.as_bytes()), b64u(payload.as_bytes()));
    let sig = hmac_sha256(key, signed.as_bytes());
    format!("{signed}.{}", b64u(&sig))
}

pub(crate) fn claims_json(bot: &str, sub: &str, iat: u64, exp: u64) -> String {
    format!(r#"{{"bot":"{bot}","sub":"{sub}","iat":{iat},"exp":{exp}}}"#)
}

pub(crate) fn good_token(key: &[u8]) -> String {
    mint(
        key,
        r#"{"alg":"HS256","typ":"JWT"}"#,
        &claims_json("acme", "u1", NOW_SECS - 60, NOW_SECS + 600),
    )
}

/// The one key set, serving the one bot `acme`.
pub(crate) fn verifier(keys: SigningKeys) -> Hs256Verifier {
    Hs256Verifier::with_clock(
        keys,
        BTreeSet::from(["acme".to_string()]),
        Box::new(|| NOW_SECS),
    )
}

pub(crate) fn acme(previous: Option<Vec<u8>>, iat_floor: u64) -> SigningKeys {
    SigningKeys {
        current: KEY.to_vec(),
        previous,
        iat_floor,
    }
}

/// This crate has no async runtime of its own and needs none: a resolver's
/// future does no I/O, and the test doubles of the conversation registry
/// answer at once, so a test drives the future to completion by hand.
pub(crate) fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut cx = Context::from_waker(Waker::noop());
    let mut fut = std::pin::pin!(fut);
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
    }
}
