//! Facts in a customer's conversations (conversations plan 3b, Q14 b): what
//! the bot knows about the customer is shared by every conversation, the
//! details a flow collects stay in the conversation they were given in.
//!
//! [`ConversationFacts`] wraps the store `Engine::new` is given. Whether a
//! scope is a conversation's is decided from the **session id**, never from
//! the scope string: the engine's `scope_for` is wrapped too, and only a
//! 4-part web session (`{bot}/web/{sub}/{c}`, `SessionId::web_owner` naming
//! another session) teaches the store a route from its scope to its owner's.
//! A scope string alone is ambiguous: a shared-login session named
//! `web/x/c1` under a bot called `local` has the scope `shared/web/x/c1`,
//! which is also the shape of conversation `c1` of customer `x` on a bot
//! called `shared`. Every scope no conversation session taught, the default
//! conversation's included, passes through unchanged.

use async_trait::async_trait;
use nscore::{
    ArtifactId, Event, Fact, MemoryStore, SessionDigest, SessionId, StoreError, Timestamp, TurnHit,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

/// The engine's `scope_for`, as `EngineConfig` holds it.
pub(crate) type ScopeFor = Arc<dyn Fn(&SessionId) -> String + Send + Sync>;

/// What the store was taught about one scope.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    /// A conversation's scope: keys that are not the conversation's go to
    /// the customer's scope, this one.
    Customer(String),
    /// Some session that is not a conversation has this scope too, or two
    /// conversations of different customers do: never split, for as long as
    /// the engine lives.
    Plain,
}

/// The routes learnt from the sessions the engine has seen, by scope.
// shortcut: one entry per conversation scope seen, kept as long as the engine
// (a few bytes each); upgrade to an evicting map if conversations served by one
// process ever number in millions.
#[derive(Default)]
pub(crate) struct Routes(Mutex<HashMap<String, Route>>);

impl Routes {
    /// `inner`, learning from every session it maps: a conversation's scope
    /// routes to its owner's, a scope any other session also has never does.
    pub(crate) fn scope_for(self: Arc<Self>, inner: ScopeFor) -> ScopeFor {
        Arc::new(move |sid: &SessionId| {
            let scope = inner(sid);
            let customer = sid
                .web_owner()
                .filter(|owner| owner != sid)
                .map(|owner| inner(&owner));
            self.learn(&scope, customer);
            scope
        })
    }

    fn learn(&self, scope: &str, customer: Option<String>) {
        let mut routes = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match customer {
            // A conversation sharing its owner's scope has nothing to split.
            Some(customer) if customer == scope => {}
            Some(customer) => match routes.get(scope) {
                None => {
                    routes.insert(scope.to_owned(), Route::Customer(customer));
                }
                Some(Route::Customer(known)) if *known == customer => {}
                Some(_) => {
                    routes.insert(scope.to_owned(), Route::Plain);
                }
            },
            // Remembered only when the scope has the three segments every
            // conversation scope has (`web/u1/c1`, `sales/web/u1/c1`), so
            // the map does not grow with every WhatsApp number; a scope
            // already known is marked whatever its shape.
            None if routes.contains_key(scope) || scope.split('/').count() >= 3 => {
                routes.insert(scope.to_owned(), Route::Plain);
            }
            None => {}
        }
    }

    /// The customer's scope a conversation scope routes to, else `None`.
    fn customer_of(&self, scope: &str) -> Option<String> {
        match self.0.lock().unwrap_or_else(|e| e.into_inner()).get(scope) {
            Some(Route::Customer(customer)) => Some(customer.clone()),
            _ => None,
        }
    }
}

/// The fact keys that belong to a conversation: every flow role's key, unless
/// it is about the customer (`nscore::CUSTOMER_KEY_PREFIXES`).
pub(crate) fn conversation_keys(
    flow: Option<&nscore::flow::FlowDef>,
    flows: Option<&nscore::flow::FlowSet>,
) -> BTreeSet<String> {
    let in_set = flows
        .into_iter()
        .flat_map(|set| set.ids().filter_map(|id| set.get(id)));
    flow.into_iter()
        .chain(in_set)
        .flat_map(|f| f.roles.values())
        .filter(|key| {
            !nscore::CUSTOMER_KEY_PREFIXES
                .iter()
                .any(|prefix| key.starts_with(prefix))
        })
        .cloned()
        .collect()
}

/// The store a conversation's turn sees: its own facts, and its customer's
/// that are not conversation keys (conversations plan 3b).
pub(crate) struct ConversationFacts {
    inner: Arc<dyn MemoryStore>,
    conversation_keys: BTreeSet<String>,
    routes: Arc<Routes>,
}

impl ConversationFacts {
    pub(crate) fn new(
        inner: Arc<dyn MemoryStore>,
        conversation_keys: BTreeSet<String>,
        routes: Arc<Routes>,
    ) -> Self {
        Self {
            inner,
            conversation_keys,
            routes,
        }
    }

    fn is_conversations(&self, key: &str) -> bool {
        self.conversation_keys.contains(key)
    }

    /// The scope a write, forget or history of `key` in `scope` goes to: a
    /// conversation key, or a key whose live version the conversation already
    /// holds (written before a flow edit made it the customer's), stays; any
    /// other goes to the customer's.
    async fn home_of(&self, scope: &str, key: &str) -> Result<String, StoreError> {
        let Some(customer) = self.routes.customer_of(scope) else {
            return Ok(scope.to_owned());
        };
        if self.is_conversations(key) {
            return Ok(scope.to_owned());
        }
        let held = self.inner.facts(scope, key).await?;
        Ok(if held.iter().any(|f| f.key == key) {
            scope.to_owned()
        } else {
            customer
        })
    }

    /// `own`, then the customer's hits that are not conversation keys and
    /// not already there, cut at `k`.
    // shortcut: the two lists are appended, not ranked together; upgrade if a
    // recall eval shows customer facts crowded out.
    fn appended(&self, mut own: Vec<Fact>, customers: Vec<Fact>, k: usize) -> Vec<Fact> {
        for fact in customers {
            if !self.is_conversations(&fact.key) && !own.iter().any(|o| o.key == fact.key) {
                own.push(fact);
            }
        }
        own.truncate(k);
        own
    }
}

#[async_trait]
impl MemoryStore for ConversationFacts {
    async fn append(&self, session: &SessionId, events: &[Event]) -> Result<(), StoreError> {
        self.inner.append(session, events).await
    }

    async fn load(&self, session: &SessionId) -> Result<Vec<Event>, StoreError> {
        self.inner.load(session).await
    }

    async fn search_turns(
        &self,
        session: &SessionId,
        query: &str,
        k: usize,
    ) -> Result<Vec<TurnHit>, StoreError> {
        self.inner.search_turns(session, query, k).await
    }

    async fn search_turns_hybrid(
        &self,
        sessions: &[SessionId],
        query: &str,
        k: usize,
    ) -> Result<Vec<TurnHit>, StoreError> {
        self.inner.search_turns_hybrid(sessions, query, k).await
    }

    async fn backfill_embeddings(&self, limit: usize) -> Result<usize, StoreError> {
        self.inner.backfill_embeddings(limit).await
    }

    async fn nearest_digests(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<SessionDigest>, StoreError> {
        self.inner.nearest_digests(scope, query, k).await
    }

    async fn search_turns_in(
        &self,
        sessions: &[SessionId],
        query: &str,
        k: usize,
    ) -> Result<Vec<TurnHit>, StoreError> {
        self.inner.search_turns_in(sessions, query, k).await
    }

    async fn set_fact_fitness(
        &self,
        scope: &str,
        key: &str,
        exposures: u32,
        credits: u32,
    ) -> Result<(), StoreError> {
        self.inner
            .set_fact_fitness(scope, key, exposures, credits)
            .await
    }

    async fn put_session_digest(&self, digest: &SessionDigest) -> Result<(), StoreError> {
        self.inner.put_session_digest(digest).await
    }

    async fn session_digests(
        &self,
        scope: &str,
        limit: usize,
    ) -> Result<Vec<SessionDigest>, StoreError> {
        self.inner.session_digests(scope, limit).await
    }

    async fn search_digests(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<SessionDigest>, StoreError> {
        self.inner.search_digests(scope, query, k).await
    }

    /// The conversation's facts, then its customer's that are not
    /// conversation keys and not held here too, in key order.
    async fn facts(&self, scope: &str, key_prefix: &str) -> Result<Vec<Fact>, StoreError> {
        let own = self.inner.facts(scope, key_prefix).await?;
        let Some(customer) = self.routes.customer_of(scope) else {
            return Ok(own);
        };
        let customers = self.inner.facts(&customer, key_prefix).await?;
        let mut all = self.appended(own, customers, usize::MAX);
        all.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(all)
    }

    async fn fact_history(&self, scope: &str, key: &str) -> Result<Vec<Fact>, StoreError> {
        let home = self.home_of(scope, key).await?;
        self.inner.fact_history(&home, key).await
    }

    async fn put_fact(&self, mut fact: Fact) -> Result<(), StoreError> {
        fact.scope = self.home_of(&fact.scope, &fact.key).await?;
        self.inner.put_fact(fact).await
    }

    async fn forget_fact(&self, scope: &str, key: &str, at: Timestamp) -> Result<bool, StoreError> {
        let home = self.home_of(scope, key).await?;
        self.inner.forget_fact(&home, key, at).await
    }

    /// "Forget everything about me" in a conversation forgets the customer
    /// too, as it does in the default conversation.
    async fn purge_facts(&self, scope: &str) -> Result<usize, StoreError> {
        let own = self.inner.purge_facts(scope).await?;
        match self.routes.customer_of(scope) {
            Some(customer) => Ok(own + self.inner.purge_facts(&customer).await?),
            None => Ok(own),
        }
    }

    async fn search_facts(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<Fact>, StoreError> {
        let own = self.inner.search_facts(scope, query, k).await?;
        let Some(customer) = self.routes.customer_of(scope) else {
            return Ok(own);
        };
        let customers = self.inner.search_facts(&customer, query, k).await?;
        Ok(self.appended(own, customers, k))
    }

    async fn search_facts_hybrid(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<Fact>, StoreError> {
        let own = self.inner.search_facts_hybrid(scope, query, k).await?;
        let Some(customer) = self.routes.customer_of(scope) else {
            return Ok(own);
        };
        let customers = self.inner.search_facts_hybrid(&customer, query, k).await?;
        Ok(self.appended(own, customers, k))
    }

    async fn scopes(&self) -> Result<Vec<String>, StoreError> {
        self.inner.scopes().await
    }

    async fn artifact(&self, id: &ArtifactId) -> Result<Vec<u8>, StoreError> {
        self.inner.artifact(id).await
    }

    async fn put_artifact(&self, content: Vec<u8>) -> Result<ArtifactId, StoreError> {
        self.inner.put_artifact(content).await
    }

    async fn sessions(&self) -> Result<Vec<SessionId>, StoreError> {
        self.inner.sessions().await
    }
}
