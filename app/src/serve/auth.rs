//! One-process plan B3 (S2): the resolver both listeners hold for the life of
//! the process, whose web-bot set and keys can be replaced while it runs.
//!
//! The listeners ask `loopback_only()` once, at bind. So the answer is fixed
//! when [`ServeAuth`] is made, from `[serve] auth`, and never read from the
//! resolver inside: under shared-token auth it is loopback only even while no
//! bot has `web = true` (Q18), and no later swap can put a shared token on a
//! socket other machines can reach.

use crate::bots::BotConfig;
use crate::config::AuthMode;
use crate::factory::{self, StartupError};
use arc_swap::ArcSwap;
use nscore::Conversations;
use nsidentity::{Denied, Hello, Identity, IdentityResolver};
use std::sync::Arc;

/// The resolver `serve` hands both listeners: today's resolver over the web
/// bots, swappable, with the loopback rule of the mode it was made for.
pub(crate) struct ServeAuth {
    /// The current resolver. Loaded, never locked: a resolve clones the `Arc`
    /// and awaits on its own copy, so nothing is held across the `.await`.
    current: ArcSwap<Arc<dyn IdentityResolver<Hello>>>,
    /// `[serve] auth` at construction. Every swap must be for the same mode.
    mode: AuthMode,
}

impl ServeAuth {
    /// The resolver over `set`'s web bots, made as `serve` has always made
    /// it ([`factory::serve_resolver_with`]), with keys read through `lookup`.
    /// Its mode, and so `loopback_only()` and `describe()`, is the set's
    /// `[serve] auth`, which every bot shares.
    pub(crate) fn new(
        set: &[BotConfig],
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, StartupError> {
        let resolver = factory::serve_resolver_with(set, lookup)?;
        // `serve_resolver_with` refuses an empty set, so there is a first bot.
        let mode = set
            .first()
            .map(|bot| bot.app.serve.auth)
            .unwrap_or_default();
        Ok(Self {
            current: ArcSwap::from_pointee(resolver),
            mode,
        })
    }

    /// Replaces the resolver with one over `set`'s web bots, when one can be
    /// made: under shared auth one web bot at most, the serve token set, and
    /// `[serve] auth` still the mode this was made for. Otherwise nothing is
    /// swapped, the resolver in place keeps answering, and the refusal comes
    /// back for the caller to show.
    pub(crate) fn swap(
        &self,
        set: &[BotConfig],
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<(), StartupError> {
        if let Some(wanted) = set.first().map(|bot| bot.app.serve.auth) {
            if wanted != self.mode {
                return Err(StartupError::AuthModeChanged {
                    running: self.mode,
                    wanted,
                });
            }
        }
        let resolver = factory::serve_resolver_with(set, lookup)?;
        self.current.store(Arc::new(resolver));
        Ok(())
    }

    /// Replaces the resolver with one that refuses every token: no bot runs,
    /// so none may be reached (one-process plan B4a). `loopback_only()` and
    /// `describe()` stay the mode's.
    pub(crate) fn refuse_all(&self) {
        let none: Arc<dyn IdentityResolver<Hello>> =
            Arc::new(nsidentity::Hs256Verifier::refusing_all());
        self.current.store(Arc::new(none));
    }
}

#[async_trait::async_trait]
impl IdentityResolver<Hello> for ServeAuth {
    async fn resolve(&self, arrival: Hello) -> Result<Identity, Denied> {
        let current = self.current.load_full();
        current.resolve(arrival).await
    }

    fn loopback_only(&self) -> bool {
        self.mode == AuthMode::Shared
    }

    fn describe(&self) -> &str {
        // The words each resolver gives for itself, for the mode and not for
        // whichever resolver is in place now.
        match self.mode {
            AuthMode::Shared => "shared token (loopback only)",
            AuthMode::Jwt => "JWT HS256",
        }
    }
}

/// What `serve` says when the `[http]` bind fails: shared auth off loopback
/// names the config keys (Q18), and any other failure is the listener's own
/// words, as before.
pub(crate) fn http_bind_refusal(e: nschannel_http::BindError, listen: &str) -> StartupError {
    match e {
        nschannel_http::BindError::SharedAuthOffLoopback { .. } => {
            StartupError::SharedAuthOffLoopbackHttp {
                listen: listen.to_string(),
            }
        }
        other => StartupError::Serve(other.to_string()),
    }
}

/// The resolver both listeners hold (conversations plan 3d, K6b): `auth` wrapped so that a
/// verified web customer's hello may name one of their open conversations in `conversations`.
/// A hello that names none is `auth`'s alone; `loopback_only()` and `describe()` stay `auth`'s,
/// and a swap of the [`ServeAuth`] inside still applies underneath.
pub(crate) fn with_conversations(
    auth: Arc<dyn IdentityResolver<Hello>>,
    conversations: Arc<dyn Conversations>,
) -> Arc<dyn IdentityResolver<Hello>> {
    Arc::new(nsidentity::ConversationResolver::new(auth, conversations))
}

/// Binds `[http]` as serve does: `resolver` (the one [`with_conversations`] made) at the door,
/// and `conversations` behind the `/v1/conversations` routes. A refusal is said as
/// [`http_bind_refusal`] says it.
pub(crate) async fn bind_http(
    hub: Arc<nschannel_hub::Hub>,
    cfg: nschannel_http::HttpConfig,
    resolver: Arc<dyn IdentityResolver<Hello>>,
    platforms: Vec<Arc<nschannel_http::PlatformEndpoint>>,
    conversations: Arc<dyn Conversations>,
) -> Result<Arc<nschannel_http::HttpChannel>, StartupError> {
    let listen = cfg.listen.clone();
    nschannel_http::HttpChannel::bind_with(hub, cfg, resolver, platforms, Some(conversations))
        .await
        .map_err(|e| http_bind_refusal(e, &listen))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "NS_TEST_B3_KEY";
    const TOKEN: &str = "NS_TEST_B3_TOKEN";

    /// Keys from this table only: no test here reads or writes the process
    /// environment.
    fn keys(name: &str) -> Option<String> {
        match name {
            KEY => Some("the b3 signing key".into()),
            TOKEN => Some("b3-shared".into()),
            _ => None,
        }
    }

    fn no_keys(_: &str) -> Option<String> {
        None
    }

    /// `ids` as configured bots, every one a web bot, under `auth`, with the
    /// serve token and the signing key named.
    fn bots(root: &std::path::Path, auth: AuthMode, ids: &[&str]) -> Vec<BotConfig> {
        let mut base = format!(
            "[llm]\nprovider = \"ollama\"\n\
             [serve]\nlisten = \"127.0.0.1:7390\"\n\
             [store]\npath = {:?}\n\
             [evolution]\nlearned_path = {:?}\nledger_path = {:?}\n",
            root.join("ns.sqlite").display().to_string(),
            root.join("learned.toml").display().to_string(),
            root.join("ledger.json").display().to_string()
        );
        for id in ids {
            base.push_str(&format!("[[bots]]\nid = {id:?}\n"));
        }
        let mut set = crate::bots::load_bots(&base, root).expect("the fixture bots");
        for bot in &mut set {
            bot.app.serve.auth = auth;
            bot.app.serve.token_env = TOKEN.into();
            bot.app.auth.signing_key_envs = vec![KEY.into()];
        }
        set
    }

    fn jwt(bot: &str) -> Hello {
        Hello {
            token: nsidentity::mint_hs256(
                b"the b3 signing key",
                bot,
                "u1",
                nsidentity::now_secs(),
                600,
            )
            .expect("a token"),
            session: None,
            conversation: None,
        }
    }

    fn shared(token: &str) -> Hello {
        Hello {
            token: token.into(),
            session: Some("c1".into()),
            conversation: None,
        }
    }

    #[tokio::test]
    async fn a_token_for_a_bot_added_after_start_is_accepted_after_the_swap() {
        let root = tempfile::tempdir().expect("tempdir");
        let auth = ServeAuth::new(&bots(root.path(), AuthMode::Jwt, &["sales"]), &keys)
            .expect("the start");
        assert!(auth.resolve(jwt("returns")).await.is_err(), "not added yet");

        auth.swap(
            &bots(root.path(), AuthMode::Jwt, &["sales", "returns"]),
            &keys,
        )
        .expect("the swap");
        let id = auth
            .resolve(jwt("returns"))
            .await
            .expect("the added bot's token is accepted");
        assert_eq!(id.bot, "returns");
    }

    #[tokio::test]
    async fn a_removed_bots_token_is_refused_after_the_swap() {
        let root = tempfile::tempdir().expect("tempdir");
        let auth = ServeAuth::new(
            &bots(root.path(), AuthMode::Jwt, &["sales", "returns"]),
            &keys,
        )
        .expect("the start");
        auth.resolve(jwt("returns"))
            .await
            .expect("accepted while it runs");

        auth.swap(&bots(root.path(), AuthMode::Jwt, &["sales"]), &keys)
            .expect("the swap");
        assert!(
            matches!(
                auth.resolve(jwt("returns")).await,
                Err(Denied::UnknownBot { .. })
            ),
            "a removed bot's token is refused"
        );
    }

    #[tokio::test]
    async fn shared_auth_on_a_public_http_address_is_refused_at_bind_with_no_web_bot() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut set = bots(root.path(), AuthMode::Shared, &["acme"]);
        set[0].web = false;
        set[0].app.http.listen = "0.0.0.0:0".into();
        set[0].app.http.allow_remote = true;
        let auth: Arc<dyn IdentityResolver<Hello>> =
            Arc::new(ServeAuth::new(&set, &keys).expect("the start"));

        let cfg = super::super::http_config(&set[0].app.http);
        let refused = match nschannel_http::HttpChannel::bind_on(
            nschannel_hub::Hub::new(),
            cfg,
            auth,
            Vec::new(),
        )
        .await
        {
            Err(e) => http_bind_refusal(e, &set[0].app.http.listen),
            Ok(_) => panic!("shared auth must not bind a public [http] address"),
        };
        assert!(
            matches!(refused, StartupError::SharedAuthOffLoopbackHttp { .. }),
            "{refused}"
        );
        let text = refused.to_string();
        assert!(
            text.contains("[http] listen") && text.contains("[serve] auth"),
            "{text}"
        );
    }

    /// Conversations plan M3, K6b: the same refusal with the resolver serve hands both listeners,
    /// [`ServeAuth`] wrapped by [`with_conversations`] over the store, bound by [`bind_http`]. A
    /// wrapper that did not keep `loopback_only()` would bind here.
    #[tokio::test]
    async fn shared_auth_on_a_public_http_address_is_refused_at_bind_with_no_web_bot_through_the_conversation_wrapper(
    ) {
        let root = tempfile::tempdir().expect("tempdir");
        let mut set = bots(root.path(), AuthMode::Shared, &["acme"]);
        set[0].web = false;
        set[0].app.http.listen = "0.0.0.0:0".into();
        set[0].app.http.allow_remote = true;
        let auth: Arc<dyn IdentityResolver<Hello>> =
            Arc::new(ServeAuth::new(&set, &keys).expect("the start"));
        let store: Arc<dyn Conversations> = Arc::new(
            nsmemory_sqlite::SqliteStore::open(&root.path().join("ns.sqlite")).expect("the store"),
        );
        let resolver = with_conversations(auth, store.clone());

        let cfg = super::super::http_config(&set[0].app.http);
        let refused =
            match bind_http(nschannel_hub::Hub::new(), cfg, resolver, Vec::new(), store).await {
                Err(e) => e,
                Ok(_) => panic!("shared auth must not bind a public [http] address"),
            };
        assert!(
            matches!(refused, StartupError::SharedAuthOffLoopbackHttp { .. }),
            "{refused}"
        );
        let text = refused.to_string();
        assert!(
            text.contains("[http] listen") && text.contains("[serve] auth"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn under_shared_auth_a_second_web_bot_is_refused_at_a_swap_and_the_first_keeps_working() {
        let root = tempfile::tempdir().expect("tempdir");
        let auth = ServeAuth::new(&bots(root.path(), AuthMode::Shared, &["acme"]), &keys)
            .expect("the start");

        let refused = auth
            .swap(
                &bots(root.path(), AuthMode::Shared, &["acme", "globex"]),
                &keys,
            )
            .expect_err("one shared token cannot stand for two web bots");
        assert!(
            matches!(refused, StartupError::SharedAuthManyBots { .. }),
            "{refused}"
        );
        let id = auth
            .resolve(shared("b3-shared"))
            .await
            .expect("the first bot still answers");
        assert_eq!(id.bot, "acme");
    }

    #[tokio::test]
    async fn a_web_bot_with_the_serve_token_unset_is_refused_at_a_swap_and_the_old_resolver_is_kept(
    ) {
        let root = tempfile::tempdir().expect("tempdir");
        let set = bots(root.path(), AuthMode::Shared, &["acme"]);
        let auth = ServeAuth::new(&set, &keys).expect("the start");

        let refused = auth
            .swap(&set, &no_keys)
            .expect_err("no serve token, no resolver");
        assert!(
            matches!(refused, StartupError::MissingServeToken { .. }),
            "{refused}"
        );
        auth.resolve(shared("b3-shared"))
            .await
            .expect("the resolver in place keeps its token");
    }

    #[tokio::test]
    async fn loopback_only_and_describe_do_not_change_across_a_swap() {
        let root = tempfile::tempdir().expect("tempdir");
        // Shared with no web bot: today's resolver is the refusing verifier,
        // and still the wrapper is loopback only.
        let mut none = bots(root.path(), AuthMode::Shared, &["acme"]);
        none[0].web = false;
        let auth = ServeAuth::new(&none, &keys).expect("the start");
        let before = (auth.loopback_only(), auth.describe().to_string());
        assert!(before.0, "shared auth is loopback only with no web bot");

        auth.swap(&bots(root.path(), AuthMode::Shared, &["acme"]), &keys)
            .expect("the swap");
        assert_eq!((auth.loopback_only(), auth.describe().to_string()), before);
        auth.swap(&none, &keys).expect("the swap back");
        assert_eq!((auth.loopback_only(), auth.describe().to_string()), before);
    }

    #[tokio::test]
    async fn a_change_of_serve_auth_is_refused_at_a_swap() {
        let root = tempfile::tempdir().expect("tempdir");
        let auth = ServeAuth::new(&bots(root.path(), AuthMode::Jwt, &["sales"]), &keys)
            .expect("the start");

        let refused = auth
            .swap(&bots(root.path(), AuthMode::Shared, &["sales"]), &keys)
            .expect_err("a shared token on a socket bound for jwt");
        assert!(
            matches!(refused, StartupError::AuthModeChanged { .. }),
            "{refused}"
        );
        assert!(!auth.loopback_only());
        auth.resolve(jwt("sales"))
            .await
            .expect("the jwt resolver is kept");
    }
}
