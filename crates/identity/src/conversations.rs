//! Attaching a hello to one of a verified web customer's conversations
//! (conversations plan, 3d).
//!
//! The token says who the customer is; the hello may name one of their
//! conversations. [`ConversationResolver`] wraps the resolver that checks the
//! token and, only when a conversation is named, checks it against the
//! registry: an open conversation of that very customer with that very bot,
//! or [`Denied::UnknownConversation`].

use std::sync::Arc;

use nscore::{ConversationId, ConversationState, Conversations};

use crate::vocabulary::{Denied, Hello, Identity, IdentityResolver, Trust};

/// A resolver that lets a verified web customer's hello name one of their
/// open conversations, checked against the registry.
///
/// A hello that names no conversation (absent or `""`) is answered by the
/// inner resolver alone, exactly as without this wrapper. `loopback_only()`
/// and `describe()` are the inner resolver's, so wrapping never loosens the
/// loopback rule a listener checks at bind.
pub struct ConversationResolver {
    inner: Arc<dyn IdentityResolver<Hello>>,
    conversations: Arc<dyn Conversations>,
}

impl ConversationResolver {
    /// Wraps `inner`, reading conversation states from `conversations`.
    pub fn new(
        inner: Arc<dyn IdentityResolver<Hello>>,
        conversations: Arc<dyn Conversations>,
    ) -> Self {
        Self {
            inner,
            conversations,
        }
    }
}

#[async_trait::async_trait]
impl IdentityResolver<Hello> for ConversationResolver {
    async fn resolve(&self, mut arrival: Hello) -> Result<Identity, Denied> {
        // Empty is absent (Q17). Either way the inner resolver sees no
        // conversation: it checks the token, this checks the conversation.
        let Some(named) = arrival.conversation.take().filter(|c| !c.is_empty()) else {
            return self.inner.resolve(arrival).await;
        };
        let identity = self.inner.resolve(arrival).await?;
        // Only a verified customer's default web session owns conversations:
        // a shared login's session is client-named and proves nothing.
        let owner = match identity.session.web_owner() {
            Some(owner) if identity.trust == Trust::Verified && owner == identity.session => owner,
            _ => {
                return Err(Denied::NoConversations {
                    why: "only a verified web customer has conversations".into(),
                })
            }
        };
        // From here on the token is genuine, so the refusal may be told.
        let unknown = |conversation: String| Denied::UnknownConversation {
            owner: owner.clone(),
            conversation,
        };
        let Some(id) = ConversationId::parse(&named) else {
            return Err(unknown(named));
        };
        match self.conversations.state(&owner, &id).await {
            Ok(Some(ConversationState::Open)) => {}
            Ok(Some(ConversationState::Closed) | None) => return Err(unknown(named)),
            Err(e) => {
                return Err(Denied::NoConversations {
                    why: format!("the conversation registry could not be read: {e}"),
                })
            }
        }
        // `owner` is a default web session, so it always goes into one.
        let Some(session) = owner.in_conversation(&id) else {
            return Err(unknown(named));
        };
        Ok(Identity {
            session,
            ..identity
        })
    }

    fn loopback_only(&self) -> bool {
        self.inner.loopback_only()
    }

    fn describe(&self) -> &str {
        self.inner.describe()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use nscore::{ConversationCaps, ConversationRecord, Opened, SessionId, StoreError, Timestamp};

    use super::*;
    use crate::minting::*;
    use crate::SharedTokenResolver;

    /// The registry as the resolver reads it: states by owner and id, and a
    /// count of reads, so a test can say the registry was never asked.
    #[derive(Default)]
    struct Registry {
        rows: HashMap<(SessionId, ConversationId), ConversationState>,
        reads: AtomicUsize,
        broken: bool,
    }

    impl Registry {
        fn with(rows: &[(&str, &str, ConversationState)]) -> Self {
            Self {
                rows: rows
                    .iter()
                    .map(|(owner, c, state)| {
                        let id = ConversationId::parse(c).expect("a conversation id");
                        ((SessionId((*owner).into()), id), *state)
                    })
                    .collect(),
                ..Self::default()
            }
        }
    }

    #[async_trait::async_trait]
    impl Conversations for Registry {
        async fn open(
            &self,
            _owner: &SessionId,
            _title: Option<&str>,
            _now: Timestamp,
            _caps: ConversationCaps,
        ) -> Result<Opened, StoreError> {
            Err(StoreError::Io("the resolver never opens".into()))
        }

        async fn list(&self, _owner: &SessionId) -> Result<Vec<ConversationRecord>, StoreError> {
            Err(StoreError::Io("the resolver never lists".into()))
        }

        async fn state(
            &self,
            owner: &SessionId,
            conversation: &ConversationId,
        ) -> Result<Option<ConversationState>, StoreError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.broken {
                return Err(StoreError::Io("disk gone".into()));
            }
            Ok(self
                .rows
                .get(&(owner.clone(), conversation.clone()))
                .copied())
        }

        async fn close(
            &self,
            _owner: &SessionId,
            _conversation: &ConversationId,
            _now: Timestamp,
        ) -> Result<bool, StoreError> {
            Err(StoreError::Io("the resolver never closes".into()))
        }
    }

    use ConversationState::{Closed, Open};

    /// The JWT verifier serving `acme`, wrapped over `registry`.
    fn wrapped(registry: &Arc<Registry>) -> ConversationResolver {
        ConversationResolver::new(Arc::new(verifier(acme(None, 0))), registry.clone())
    }

    /// `acme`'s customer `u1`, naming `conversation`.
    fn naming(conversation: &str) -> Hello {
        Hello {
            token: good_token(KEY),
            session: None,
            conversation: Some(conversation.into()),
        }
    }

    fn unknown(result: Result<Identity, Denied>) -> bool {
        matches!(result, Err(Denied::UnknownConversation { .. }))
    }

    #[test]
    fn an_open_conversation_resolves_to_its_own_session() {
        let registry = Arc::new(Registry::with(&[("acme/web/u1", "c3", Open)]));
        let id = block_on(wrapped(&registry).resolve(naming("c3"))).expect("open");
        assert_eq!(
            id,
            Identity {
                bot: "acme".into(),
                session: SessionId("acme/web/u1/c3".into()),
                trust: Trust::Verified,
            }
        );
    }

    #[test]
    fn a_closed_conversation_is_unknown() {
        let registry = Arc::new(Registry::with(&[("acme/web/u1", "c3", Closed)]));
        assert!(unknown(block_on(wrapped(&registry).resolve(naming("c3")))));
    }

    #[test]
    fn a_conversation_the_registry_does_not_have_is_unknown() {
        let registry = Arc::new(Registry::with(&[("acme/web/u1", "c3", Open)]));
        assert!(unknown(block_on(wrapped(&registry).resolve(naming("c4")))));
    }

    #[test]
    fn another_bots_conversation_is_unknown() {
        // `billing`'s customer u1 has c1 open; `acme`'s has none. An `acme`
        // token naming c1 is asked about `acme/web/u1` only.
        let registry = Arc::new(Registry::with(&[("billing/web/u1", "c1", Open)]));
        assert!(unknown(block_on(wrapped(&registry).resolve(naming("c1")))));
    }

    #[test]
    fn another_customers_conversation_is_unknown() {
        // u2 has c4 open; u1, the token's customer, has c1-c3 and no c4, so
        // only the owner check can refuse it.
        let registry = Arc::new(Registry::with(&[
            ("acme/web/u1", "c1", Open),
            ("acme/web/u1", "c2", Open),
            ("acme/web/u1", "c3", Open),
            ("acme/web/u2", "c4", Open),
        ]));
        assert!(unknown(block_on(wrapped(&registry).resolve(naming("c4")))));
    }

    #[test]
    fn a_malformed_conversation_id_is_unknown_without_asking_the_registry() {
        let registry = Arc::new(Registry::with(&[("acme/web/u1", "c1", Open)]));
        let resolver = wrapped(&registry);
        for named in ["c0", "c01", "C1", "c1/x", "../c1", "c1 ", "x"] {
            assert!(
                unknown(block_on(resolver.resolve(naming(named)))),
                "{named:?}"
            );
        }
        assert_eq!(registry.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_empty_conversation_is_the_default_one() {
        let registry = Arc::new(Registry::with(&[("acme/web/u1", "c1", Open)]));
        let id = block_on(wrapped(&registry).resolve(naming(""))).expect("the default");
        assert_eq!(id.session, SessionId("acme/web/u1".into()));
        assert_eq!(registry.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_bad_token_naming_a_conversation_gets_the_inner_refusal() {
        let registry = Arc::new(Registry::with(&[("acme/web/u1", "c1", Open)]));
        let hello = Hello {
            token: good_token(b"somebody else's key"),
            ..naming("c1")
        };
        let err = block_on(wrapped(&registry).resolve(hello)).unwrap_err();
        assert!(matches!(err, Denied::BadSignature { .. }), "{err:?}");
        assert_eq!(registry.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_shared_login_naming_a_conversation_through_the_wrapper_is_refused() {
        let registry = Arc::new(Registry::default());
        let resolver = ConversationResolver::new(
            Arc::new(SharedTokenResolver::new("dev-token", "local")),
            registry.clone(),
        );
        let err = block_on(resolver.resolve(Hello {
            token: "dev-token".into(),
            session: Some("web/u1".into()),
            conversation: Some("c1".into()),
        }))
        .unwrap_err();
        assert!(matches!(err, Denied::NoConversations { .. }), "{err:?}");
        assert_eq!(registry.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_registry_that_cannot_be_read_is_not_an_unknown_conversation() {
        let registry = Arc::new(Registry {
            broken: true,
            ..Registry::with(&[("acme/web/u1", "c1", Open)])
        });
        let err = block_on(wrapped(&registry).resolve(naming("c1"))).unwrap_err();
        assert!(matches!(err, Denied::NoConversations { .. }), "{err:?}");
    }

    /// An inner resolver that keeps every hello it is given and answers one
    /// fixed identity.
    struct Recording {
        seen: Mutex<Vec<Hello>>,
    }

    #[async_trait::async_trait]
    impl IdentityResolver<Hello> for Recording {
        async fn resolve(&self, arrival: Hello) -> Result<Identity, Denied> {
            self.seen.lock().expect("not poisoned").push(arrival);
            Ok(Identity {
                bot: "acme".into(),
                session: SessionId("acme/web/u1".into()),
                trust: Trust::Verified,
            })
        }

        fn describe(&self) -> &str {
            "recording (test)"
        }
    }

    #[test]
    fn no_conversation_is_the_inner_resolver_exactly() {
        let inner = Arc::new(Recording {
            seen: Mutex::new(Vec::new()),
        });
        let registry = Arc::new(Registry::default());
        let resolver = ConversationResolver::new(inner.clone(), registry.clone());
        let hello = Hello {
            token: "t".into(),
            session: Some("s".into()),
            conversation: None,
        };
        let id = block_on(resolver.resolve(hello.clone())).expect("the inner answer");
        assert_eq!(id.session, SessionId("acme/web/u1".into()));
        assert_eq!(*inner.seen.lock().expect("not poisoned"), vec![hello]);
        assert_eq!(registry.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn over_a_loopback_only_inner_the_wrapper_is_loopback_only_with_its_description() {
        let inner = SharedTokenResolver::new("dev-token", "local");
        let described = inner.describe().to_owned();
        let resolver = ConversationResolver::new(Arc::new(inner), Arc::new(Registry::default()));
        assert!(resolver.loopback_only());
        assert_eq!(resolver.describe(), described);
    }

    #[test]
    fn over_a_verifying_inner_the_wrapper_is_not_loopback_only() {
        let inner = verifier(acme(None, 0));
        let described = inner.describe().to_owned();
        let resolver = ConversationResolver::new(Arc::new(inner), Arc::new(Registry::default()));
        assert!(!resolver.loopback_only());
        assert_eq!(resolver.describe(), described);
    }
}
