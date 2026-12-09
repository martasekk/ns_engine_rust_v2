//! The local model service, as far as startup is concerned (M8 T0.3).
//!
//! `~/models` (nsmodels) serves embeddings, a cross-encoder reranker, OCR and
//! image-text ranking on loopback. This module does one thing: say at startup
//! whether it is answering, so a lane configured to use it does not discover
//! that fact one signal at a time, hours later, in a ledger full of
//! `Unavailable`.
//!
//! What it deliberately is not: a client. The scorer that Phase 2 builds
//! lives in `ns-evolution`, beside the evaluator it feeds, because that is
//! where the rule about what its output may mean lives — a signal, never a
//! decision, and a gate only on a measured true-positive rate.
//!
//! Written against `TcpStream` rather than the `reqwest` already in the tree
//! because a probe should fail the way a probe fails. A pooled, redirect-
//! following, TLS-capable client aimed at loopback answers a slightly
//! different question than "is there something on that port speaking HTTP
//! right now", and the answer this prints has to be the plain one.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// `host:port` and the path prefix from a base URL, or `None` if it is not
/// one this probe can dial.
///
/// Only `http://`: the service binds loopback and nsmodels serves no TLS, so
/// an `https://` base URL here is a config mistake worth being told about
/// rather than a scheme to support.
fn dial_target(base_url: &str) -> Option<String> {
    let rest = base_url.strip_prefix("http://")?;
    let authority = rest.split('/').next()?.trim();
    if authority.is_empty() {
        return None;
    }
    // A bare host means the HTTP default, the same as any other client.
    if authority.contains(':') {
        Some(authority.to_string())
    } else {
        Some(format!("{authority}:80"))
    }
}

/// Ask `/health` and return what it said, or why it could not be asked.
///
/// The response body is returned rather than a bool: nsmodels answers with
/// the list of models it actually loaded, and "reachable but loaded nothing
/// the lane needs" is a different problem from "not running", worth telling
/// them apart on the line that reports it.
async fn health(base_url: &str, timeout_ms: u64) -> Result<String, String> {
    let addr = dial_target(base_url)
        .ok_or_else(|| format!("{base_url:?} is not an http:// URL this probe can dial"))?;
    let deadline = std::time::Duration::from_millis(timeout_ms);

    let work = async {
        let mut stream = tokio::net::TcpStream::connect(&addr)
            .await
            .map_err(|e| e.to_string())?;
        let host = addr.clone();
        let req = format!(
            "GET /health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let mut body = Vec::new();
        stream
            .read_to_end(&mut body)
            .await
            .map_err(|e| e.to_string())?;
        Ok::<String, String>(String::from_utf8_lossy(&body).into_owned())
    };

    let response = tokio::time::timeout(deadline, work)
        .await
        .map_err(|_| format!("no answer within {timeout_ms} ms"))??;

    let mut parts = response.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or_default();
    let body = parts.next().unwrap_or_default().trim().to_string();
    let status = head.lines().next().unwrap_or_default();
    if !status.contains(" 200") {
        return Err(format!("answered {:?}", status.trim()));
    }
    Ok(body)
}

/// One line at startup when `[models] enabled = true`, and silence otherwise.
///
/// Unreachable is a warning and never an exit, for the reason the pointer's
/// dial gives: the lane this feeds degrades to the signals it can compute
/// without a model, and a service that is not running must not take the
/// conversation down with it. It must, however, be said — the alternative is
/// a pass that quietly grades nothing and reports that it graded nothing in a
/// column no one reads.
pub async fn announce(cfg: &crate::config::ModelsSection) {
    if !cfg.enabled {
        return;
    }
    match health(&cfg.base_url, cfg.timeout_ms).await {
        Ok(body) => println!("models: {} answering — {body}", cfg.base_url),
        Err(e) => {
            eprintln!("models: no service on {} ({e});", cfg.base_url);
            eprintln!(
                "models: the evaluation lane will fall back to its no-model signals. \
                 Start it with `.venv/Scripts/python.exe -m nsmodels serve`."
            );
        }
    }
}

/// Whether the service is answering right now.
///
/// For the one caller that has to *decide* rather than degrade: the
/// paraphrase arm adds its hybrid arm only when there is a service behind it,
/// because an arm measured against a dead service is the bm25 arm wearing a
/// different label, and printing that number as "hybrid" would be the worst
/// outcome this whole phase could produce.
pub async fn reachable(cfg: &crate::config::ModelsSection) -> bool {
    health(&cfg.base_url, cfg.timeout_ms.max(2000))
        .await
        .is_ok()
}

/// The encoder the store runs its hybrid recall through (M8 T3.1/T3.2), or
/// `None` when `[models]` is off.
///
/// `LocalEvaluator` and not a new client: it already carries the retry table,
/// the refusal classification that survives a Czech Windows, and the rule
/// that two unreachable calls take the lane out. A second client beside it
/// would be a second copy of all three, and the one that drifted would be
/// the one on the hot path.
///
/// It is a *different instance* from the one the evolution pass grades with,
/// and deliberately: "disabled after two unreachable calls" is per instance,
/// and a grading pass that gave up on a dead service must not also silence
/// the recall path for the rest of the process — nor the other way round.
pub fn encoder(
    models: &crate::config::ModelsSection,
    recall: &crate::config::RecallSection,
) -> Option<std::sync::Arc<dyn nscore::TextEncoder>> {
    if !models.enabled {
        return None;
    }
    Some(std::sync::Arc::new(
        nsevolution::local::LocalEvaluator::new(
            nsevolution::local::LocalConfig {
                base_url: models.base_url.clone(),
                timeout_ms: models.timeout_ms,
                reask_cosine: models.reask_cosine,
                relevance_cut: models.relevance_cut,
                embed_model: recall.embed_model.clone(),
            },
            nsevolution::evaluate::SymbolicEvaluator::default(),
        ),
    ))
}

/// The hosted encoder of `[recall] encoder = "remote"`, or why it cannot be
/// built.
///
/// It dials the emitter's endpoint with the emitter's key, as the paid judge
/// does and for the same reason: it is the same provider account, so naming
/// an embedder needs no second provider block. Each request gets
/// `[models] timeout_ms`, the limit the local client gives the same two
/// calls.
///
/// The concrete type comes back rather than the trait object because one
/// caller has to print what a run cost (`RemoteEncoder::spend`); the store
/// takes it as a `TextEncoder` like any other.
pub fn remote_encoder(
    cfg: &crate::config::AppConfig,
) -> Result<std::sync::Arc<nsllm::encoder::RemoteEncoder>, String> {
    let crate::config::RecallEncoder::Remote {
        embed_model,
        rerank_model,
    } = cfg.recall.encoder()?
    else {
        return Err("[recall] encoder is \"local\"".to_string());
    };
    // S5b: config.toml's account, not a bot's own `model`: the store is shared, so one bot on
    // another provider must not send every bot's embeddings there.
    let target = cfg.shared_llm().role(crate::config::Role::Emitter)?;
    let api_key = target
        .key(&crate::env_value)
        .ok_or_else(|| format!("{} is not set", target.api_key_env))?;
    Ok(std::sync::Arc::new(nsllm::encoder::RemoteEncoder::new(
        nsllm::encoder::RemoteEncoderConfig {
            base_url: target.base_url_or_default().to_string(),
            api_key,
            embed_model,
            rerank_model,
            timeout_ms: cfg.models.timeout_ms,
        },
        std::sync::Arc::new(nsllm::transport::ReqwestTransport::new()),
    )))
}

/// The encoder the store's hybrid recall runs through, as `[recall] encoder`
/// chooses it, or `None` when there is none to run it through.
///
/// A hosted encoder that cannot be built, or a value of `encoder` that does
/// not resolve, is said on stderr and is not an exit, for the reason
/// [`announce`] gives for a local service that is down: recall without an
/// encoder is the lexical list, and a missing key must not take the
/// conversation down with it. The admin editor refuses a value that does not
/// resolve when a config is saved (`AppConfig::resolves`); a file edited by
/// hand gets the line on stderr each time the store is opened.
///
/// **The hosted encoder is built only with `[recall] hybrid = true`.** A
/// store that has an encoder uses it whether or not a search ever does: it
/// embeds every fact as it is written, and the idle pass embeds every user
/// message, every reply and every session digest. With nsmodels that work
/// stays on this machine. With a provider it would send every conversation
/// out of it and be billed for vectors nothing reads, so with `hybrid` off
/// there is no encoder and nothing is sent.
pub fn recall_encoder(
    cfg: &crate::config::AppConfig,
) -> Option<std::sync::Arc<dyn nscore::TextEncoder>> {
    match cfg.recall.encoder() {
        Ok(crate::config::RecallEncoder::Local) => encoder(&cfg.models, &cfg.recall),
        Ok(crate::config::RecallEncoder::Remote { .. }) if !cfg.recall.hybrid => None,
        Ok(crate::config::RecallEncoder::Remote { .. }) => match remote_encoder(cfg) {
            Ok(enc) => Some(enc),
            Err(e) => {
                eprintln!("recall: no hosted encoder ({e}); recall stays lexical.");
                None
            }
        },
        Err(e) => {
            eprintln!("recall: {e}; recall stays lexical.");
            None
        }
    }
}

/// `[recall]` as the store reads it.
pub fn recall_tuning(recall: &crate::config::RecallSection) -> nsmemory_sqlite::Recall {
    nsmemory_sqlite::Recall {
        coarse_k: recall.coarse_k,
        rerank_budget_ms: recall.rerank_budget_ms,
    }
}

/// The store with everything `[memory]` and `[recall]` have to say about it.
///
/// One function because five call sites open this database and four of them
/// were one `.with_activation` chain that a fifth knob would have made a
/// fifth place to forget.
pub(crate) fn store(
    cfg: &crate::config::AppConfig,
) -> Result<nsmemory_sqlite::SqliteStore, crate::factory::StartupError> {
    let mut store = nsmemory_sqlite::SqliteStore::open(std::path::Path::new(&cfg.store.path))
        .map_err(|e| crate::factory::StartupError::Store {
            path: cfg.store.path.clone(),
            detail: e.to_string(),
        })?
        // M9 T3.1/T3.2. The composition root is where the `[memory]` knobs
        // meet the store, the only place they are applied.
        .with_activation(
            cfg.memory.activation_weight,
            cfg.memory.activation_half_life_days,
        )
        .with_recall(recall_tuning(&cfg.recall));
    if let Some(enc) = recall_encoder(cfg) {
        store = store.with_encoder(enc);
    }
    Ok(store)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Off by default, and off means no encoder at all — which is what makes
    /// `[recall] hybrid = true` inert on a box with no service configured.
    #[test]
    fn no_encoder_without_the_models_section() {
        let models = crate::config::ModelsSection::default();
        let recall = crate::config::RecallSection::default();
        assert!(encoder(&models, &recall).is_none());
        let on = crate::config::ModelsSection {
            enabled: true,
            ..Default::default()
        };
        let enc = encoder(&on, &recall).expect("an encoder when [models] is on");
        assert_eq!(enc.model(), "bge-m3", "`--model quality` is bge-m3");
    }

    /// `[recall] encoder` is "local" unless the file says otherwise, and
    /// local is exactly what `encoder` builds: nothing with `[models]` off,
    /// the nsmodels client with it on.
    #[test]
    fn the_stores_encoder_is_the_local_one_by_default() {
        let bare = crate::config::AppConfig::parse("").unwrap();
        assert!(recall_encoder(&bare).is_none());
        assert!(remote_encoder(&bare).is_err());

        let on = crate::config::AppConfig::parse("[models]\nenabled = true\n").unwrap();
        let enc = recall_encoder(&on).expect("an encoder when [models] is on");
        assert_eq!(enc.model(), "bge-m3");
    }

    /// `encoder = "remote"` builds the hosted client from the `[llm]`
    /// provider's key and the two ids under `[recall]`, with `[models]` off:
    /// no service on this machine is part of it.
    #[test]
    fn a_remote_encoder_is_built_from_the_llm_key_and_the_recall_models() {
        std::env::set_var("NS_TEST_REMOTE_ENCODER_KEY_2026_11_26", "sk-test");
        let cfg = crate::config::AppConfig::parse(
            "[llm]\n\
             api_key_env = \"NS_TEST_REMOTE_ENCODER_KEY_2026_11_26\"\n\
             [recall]\n\
             hybrid = true\n\
             encoder = \"remote\"\n\
             embed_model = \"baai/bge-m3\"\n\
             rerank_model = \"mongodb/rerank-2.5-lite\"\n",
        )
        .unwrap();
        assert!(!cfg.models.enabled);

        let remote = remote_encoder(&cfg).expect("a hosted encoder");
        assert_eq!(nscore::TextEncoder::model(remote.as_ref()), "baai/bge-m3");
        assert_eq!(remote.rerank_model(), "mongodb/rerank-2.5-lite");

        let enc = recall_encoder(&cfg).expect("the store gets the hosted encoder");
        assert_eq!(enc.model(), "baai/bge-m3");
        std::env::remove_var("NS_TEST_REMOTE_ENCODER_KEY_2026_11_26");
    }

    /// A store with an encoder embeds every fact, user message, reply and
    /// digest whether or not a search uses the vectors. So with `hybrid` off
    /// the store gets no hosted encoder, though one could be built: nothing
    /// leaves the machine for a search path that is switched off. With
    /// `hybrid` on and no key it gets none either, for the other reason.
    #[test]
    fn the_store_gets_the_hosted_encoder_only_with_hybrid_on() {
        std::env::set_var("NS_TEST_REMOTE_ENCODER_GATE_2026_11_27", "sk-test");
        let remote = |hybrid: bool, key_env: &str| {
            crate::config::AppConfig::parse(&format!(
                "[llm]\n\
                 api_key_env = \"{key_env}\"\n\
                 [recall]\n\
                 hybrid = {hybrid}\n\
                 encoder = \"remote\"\n\
                 embed_model = \"baai/bge-m3\"\n\
                 rerank_model = \"mongodb/rerank-2.5-lite\"\n"
            ))
            .unwrap()
        };

        let off = remote(false, "NS_TEST_REMOTE_ENCODER_GATE_2026_11_27");
        assert!(remote_encoder(&off).is_ok(), "the key is there");
        assert!(recall_encoder(&off).is_none());

        let on = remote(true, "NS_TEST_REMOTE_ENCODER_GATE_2026_11_27");
        assert!(recall_encoder(&on).is_some());

        std::env::remove_var("NS_TEST_REMOTE_ENCODER_GATE_UNSET_2026_11_27");
        let no_key = remote(true, "NS_TEST_REMOTE_ENCODER_GATE_UNSET_2026_11_27");
        assert!(recall_encoder(&no_key).is_none());
        std::env::remove_var("NS_TEST_REMOTE_ENCODER_GATE_2026_11_27");
    }

    /// Without the key there is no hosted encoder, the reason names the
    /// variable, and the store is left with its lexical search.
    #[test]
    fn a_remote_encoder_without_its_key_is_refused_and_recall_stays_lexical() {
        std::env::remove_var("NS_TEST_REMOTE_ENCODER_UNSET_2026_11_26");
        let cfg = crate::config::AppConfig::parse(
            "[llm]\n\
             api_key_env = \"NS_TEST_REMOTE_ENCODER_UNSET_2026_11_26\"\n\
             [recall]\n\
             encoder = \"remote\"\n\
             embed_model = \"baai/bge-m3\"\n\
             rerank_model = \"mongodb/rerank-2.5-lite\"\n",
        )
        .unwrap();
        let err = remote_encoder(&cfg).err().expect("no key, no encoder");
        assert!(
            err.contains("NS_TEST_REMOTE_ENCODER_UNSET_2026_11_26"),
            "{err}"
        );
        assert!(recall_encoder(&cfg).is_none());
    }

    /// Against the real provider, with made-up sentences. Ignored by default:
    /// it needs `OPENROUTER_API_KEY` and spends a fraction of a cent. Run it
    /// with `cargo test -p ns-app -- --ignored the_real_provider`.
    #[tokio::test]
    #[ignore = "needs OPENROUTER_API_KEY and spends a fraction of a cent"]
    async fn the_real_provider_embeds_and_reranks() {
        let cfg = crate::config::AppConfig::parse(
            "[recall]\n\
             encoder = \"remote\"\n\
             embed_model = \"baai/bge-m3\"\n\
             rerank_model = \"mongodb/rerank-2.5-lite\"\n",
        )
        .unwrap();
        let enc = remote_encoder(&cfg).expect("OPENROUTER_API_KEY");
        let question = "Kdy mi má dorazit ten kávovar?".to_string();
        let facts = vec![
            "dodání: objednávka 4471 s kávovarem dorazí ve čtvrtek".to_string(),
            "oblíbená barva: zelená".to_string(),
            "velikost bot: 43".to_string(),
        ];

        let stored = nscore::TextEncoder::embed(enc.as_ref(), &facts, "passage")
            .await
            .expect("the passages embed");
        let asked =
            nscore::TextEncoder::embed(enc.as_ref(), std::slice::from_ref(&question), "query")
                .await
                .expect("the question embeds");
        assert_eq!(stored.len(), 3);
        let nearest = (0..stored.len())
            .max_by(|a, b| {
                let score = |i: &usize| nscore::cosine(&asked[0], &stored[*i]).unwrap_or(-1.0);
                score(a).total_cmp(&score(b))
            })
            .unwrap();
        assert_eq!(nearest, 0, "the delivery fact is the nearest vector");

        let ranked = nscore::TextEncoder::rerank(enc.as_ref(), &question, &facts, 2)
            .await
            .expect("the rerank answers");
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].0, 0, "the delivery fact ranks first: {ranked:?}");

        let spend = enc.spend();
        assert_eq!(
            (spend.embed_calls, spend.rerank_calls, spend.failed_calls),
            (2, 1, 0)
        );
        assert!(spend.cost_usd > 0.0, "the provider reported no cost");
        println!(
            "remote encoder: {} + {}, {} tokens, ${:.8}",
            nscore::TextEncoder::model(enc.as_ref()),
            enc.rerank_model(),
            spend.tokens,
            spend.cost_usd
        );
    }

    /// The shapes a person actually writes, and the one they should be told
    /// about rather than silently dialled on the wrong port.
    #[test]
    fn a_base_url_becomes_a_dial_target() {
        assert_eq!(
            dial_target("http://127.0.0.1:7374").as_deref(),
            Some("127.0.0.1:7374")
        );
        // A trailing path is legal in a base URL and is not part of the address.
        assert_eq!(
            dial_target("http://127.0.0.1:7374/").as_deref(),
            Some("127.0.0.1:7374")
        );
        assert_eq!(
            dial_target("http://localhost").as_deref(),
            Some("localhost:80")
        );
        assert_eq!(dial_target("https://127.0.0.1:7374"), None);
        assert_eq!(dial_target("127.0.0.1:7374"), None);
        assert_eq!(dial_target("http://"), None);
    }

    /// The case that decides whether this is safe to leave on: a port with
    /// nothing behind it must come back as an error, promptly, rather than
    /// hold startup open for a service that is not there.
    #[tokio::test]
    async fn a_dead_port_is_an_error_and_not_a_wait() {
        // Port 1 on loopback: privileged, and nothing this box runs binds it.
        let started = std::time::Instant::now();
        let out = health("http://127.0.0.1:1", 500).await;
        assert!(out.is_err(), "expected a refusal, got {out:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(2000),
            "the probe outlived its own timeout"
        );
    }

    /// Against the real service, when there is one. Ignored by default: the
    /// suite must not depend on a Python process being up on this machine,
    /// and a test that passes only where someone remembered to start
    /// something is worse than no test. Run it with
    /// `cargo test -p ns-app -- --ignored the_real_service` after
    /// `.venv/Scripts/python.exe -m nsmodels serve`.
    #[tokio::test]
    #[ignore = "needs nsmodels serve on 127.0.0.1:7374"]
    async fn the_real_service_answers_health() {
        let body = health("http://127.0.0.1:7374", 2000)
            .await
            .expect("nsmodels /health");
        assert!(body.contains("\"ok\""), "unexpected body: {body}");
        assert!(body.contains("embed"), "no embedder loaded: {body}");
    }
}
