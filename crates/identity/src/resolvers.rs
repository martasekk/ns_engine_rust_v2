//! What identity a credential stands for, once it is genuine.
//!
//! Both resolvers here take the TCP channel's [`Hello`]; a resolver over a
//! different arrival would sit beside them and reuse the same token check.

use nscore::SessionId;

use crate::hmac::ct_eq;
use crate::jwt::Hs256Verifier;
use crate::vocabulary::{
    session_id, Denied, Hello, Identity, IdentityResolver, TokenVerifier, Trust,
};

#[async_trait::async_trait]
impl IdentityResolver<Hello> for Hs256Verifier {
    async fn resolve(&self, arrival: Hello) -> Result<Identity, Denied> {
        let claims = self.verify(&arrival.token)?;
        // No registry behind this resolver: a named conversation is refused,
        // never quietly answered in the default one (conversations plan,
        // hazard 2). `ConversationResolver` clears the field before it asks.
        if arrival.named_conversation().is_some() {
            return Err(Denied::NoConversations {
                why: "this resolver keeps no conversation registry".into(),
            });
        }
        Ok(Identity {
            session: session_id(&claims.bot, &claims.sub),
            bot: claims.bot,
            trust: Trust::Verified,
        })
    }

    fn describe(&self) -> &str {
        "JWT HS256"
    }
}

/// One token for everybody, for loopback development and the existing tests.
/// It proves nothing, so it is the only resolver that lets a client name its
/// own session: the client's id becomes the last segment of
/// `{bot}/shared/{client id}`.
pub struct SharedTokenResolver {
    token: String,
    bot: String,
}

impl SharedTokenResolver {
    pub fn new(token: impl Into<String>, bot: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            bot: bot.into(),
        }
    }
}

#[async_trait::async_trait]
impl IdentityResolver<Hello> for SharedTokenResolver {
    async fn resolve(&self, arrival: Hello) -> Result<Identity, Denied> {
        if !ct_eq(self.token.as_bytes(), arrival.token.as_bytes()) {
            return Err(Denied::WrongSharedToken {
                bot: self.bot.clone(),
            });
        }
        // The shared login has no conversations (conversations plan, Q12).
        if arrival.named_conversation().is_some() {
            return Err(Denied::NoConversations {
                why: "the shared token has no conversations".into(),
            });
        }
        // The client is the only thing that can name a session under this
        // resolver, so a hello that names none is refused rather than given a
        // made-up id: substituting one would silently join every anonymous
        // client to a single conversation.
        let session = arrival
            .session
            .filter(|s| !s.is_empty())
            .ok_or(Denied::Malformed(
                "the shared token needs a session id in the hello",
            ))?;
        // The server names the bot segment, and the `shared` channel segment
        // keeps an anonymous client's session (and so its fact scope) apart
        // from every verified `web/...` and `whatsapp/...` one. No charset
        // check: the client id is everything after `{bot}/shared/`, and nothing
        // reads past the first `/` to route or scope it.
        Ok(Identity {
            session: SessionId(format!("{}/shared/{session}", self.bot)),
            bot: self.bot.clone(),
            trust: Trust::Anonymous,
        })
    }

    fn loopback_only(&self) -> bool {
        true
    }

    fn describe(&self) -> &str {
        "shared token (loopback only)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minting::*;

    #[test]
    fn a_valid_token_resolves_to_a_verified_identity() {
        let v = verifier(acme(None, 0));
        let id = block_on(v.resolve(Hello {
            token: good_token(KEY),
            session: None,
            conversation: None,
        }))
        .expect("valid token");
        assert_eq!(
            id,
            Identity {
                bot: "acme".into(),
                session: SessionId("acme/web/u1".into()),
                trust: Trust::Verified,
            }
        );
        assert!(!v.loopback_only());
    }

    #[test]
    fn the_jwt_resolver_ignores_a_client_chosen_session() {
        let v = verifier(acme(None, 0));
        let id = block_on(v.resolve(Hello {
            token: good_token(KEY),
            session: Some("acme/web/somebody-else".into()),
            conversation: None,
        }))
        .expect("valid token");
        assert_eq!(id.session, SessionId("acme/web/u1".into()));
    }

    #[test]
    fn the_shared_token_resolver_is_loopback_only_and_keeps_the_clients_session() {
        let r = SharedTokenResolver::new("dev-token", "local");
        assert!(r.loopback_only());
        let id = block_on(r.resolve(Hello {
            token: "dev-token".into(),
            session: Some("a".into()),
            conversation: None,
        }))
        .expect("the shared token");
        assert_eq!(
            id,
            Identity {
                bot: "local".into(),
                session: SessionId("local/shared/a".into()),
                trust: Trust::Anonymous,
            }
        );

        let err = block_on(r.resolve(Hello {
            token: "wrong".into(),
            session: Some("a".into()),
            conversation: None,
        }))
        .unwrap_err();
        assert!(matches!(err, Denied::WrongSharedToken { .. }), "{err:?}");
    }

    #[test]
    fn the_shared_resolver_refuses_a_missing_session() {
        // Nothing but the client can name a session here, so there is no id to
        // substitute: a hello without one is refused, exactly as the TCP
        // channel has always refused an empty one.
        let r = SharedTokenResolver::new("dev-token", "local");
        for session in [None, Some(String::new())] {
            let err = block_on(r.resolve(Hello {
                token: "dev-token".into(),
                session,
                conversation: None,
            }))
            .unwrap_err();
            assert!(matches!(err, Denied::Malformed(_)), "{err:?}");
        }
    }

    #[test]
    fn the_jwt_resolver_refuses_a_named_conversation() {
        let v = verifier(acme(None, 0));
        let err = block_on(v.resolve(Hello {
            token: good_token(KEY),
            session: None,
            conversation: Some("c1".into()),
        }))
        .unwrap_err();
        assert!(matches!(err, Denied::NoConversations { .. }), "{err:?}");
    }

    #[test]
    fn the_shared_resolver_refuses_a_named_conversation() {
        let r = SharedTokenResolver::new("dev-token", "local");
        let err = block_on(r.resolve(Hello {
            token: "dev-token".into(),
            session: Some("a".into()),
            conversation: Some("c1".into()),
        }))
        .unwrap_err();
        assert!(matches!(err, Denied::NoConversations { .. }), "{err:?}");
    }
}
