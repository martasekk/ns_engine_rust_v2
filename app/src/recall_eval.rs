//! `ns-app eval-recall`: the retrieval split eval (plan
//! `2026-11-26-retrieval-split-eval.md`).
//!
//! The question fixture (its types, the loader and the checks the loader
//! refuses a bad file with, RQ-1) and the free coverage run (RQ-2): for each
//! question a throwaway `SqliteStore` seeded with the pool and the question's
//! facts, an `Engine` whose emitter is a scripted double that answers at once,
//! and the `ModelCall` manifests of the question's turn read back from the
//! session's event log. The pure outcome table is `nstestkit::split`.
//!
//! **What "shown" means here.** A gold key is shown when it is in
//! `ContextManifest::fact_keys` of a `ModelCall` the question's turn recorded.
//! The facts block of a turn is `select_facts` (`crates/engine/src/turn/memory.rs`):
//! the pinned core (`user.` keys, never gold) plus `search_facts` over the
//! message, at every tier. A `recall` result (`ToolReturned`) is evidence too,
//! but RQ-2 does not read it: the scripted double never proposes `recall`, and
//! the `Deep` tier's pre-emptive recall (`crates/engine/src/turn/run.rs`) runs
//! the same `search_facts` on the same message with `recall_top_k` (5) hits,
//! no more than the facts block's relevant slice (`relevant_max`, 5) already
//! holds. RQ-4 reads both places.
//!
//! **What the kinds mean on this engine.** Facts are not searched through
//! FTS5. `SqliteStore::search_facts` (`crates/memory-sqlite/src/lib.rs`) loads
//! every current fact of the scope and ranks it with `nscore::lexical_rank`
//! (`crates/core/src/memory.rs`): each query token (`query_tokens`, lower-case
//! alphanumeric runs of three or more characters) scores one hit when it is a
//! *substring* of the fact's key (dots, underscores and hyphens read as
//! spaces) or value, lower-cased, with no diacritic folding. The `fts_query`
//! builder in the same file serves the turn and digest searches, not facts.
//! The tests at the bottom pin each kind against that function itself.
//!
//! **The hybrid arm (RQ-3, `--local`).** The Task tier with `[recall] hybrid`
//! on, its store built the way `models::store` builds the app's (the encoder
//! of `models::encoder`, `models::recall_tuning`), and its facts written
//! through that store so each gets its vector the way the app's does.
//! `search_facts_hybrid` turns every failure into the lexical list without a
//! word (`crates/memory-sqlite/src/lib.rs`, the `_ => Ok(lexical)` arm), so
//! the run watches from outside: every encoder call is logged by [`Observed`],
//! each question's database is counted for facts without a vector by
//! [`facts_without_vector`], and [`classify`] names every way the question's
//! turn may have ended on the lexical list. An encoder failure stops the run;
//! the other fallbacks are counted, printed beside the arm's numbers and kept
//! in its ledger row.

use crate::config::{MemorySection, ModelsSection, RecallSection};
use nscore::{
    Channel, ChannelError, ContextManifest, Emission, EmitError, Emitter, EmitterContext,
    EventKind, Fact, HarnessBuilder, Incoming, LegalActionSet, MemoryStore, Proposal, SessionId,
    TextEncoder, Tier, Timestamp, Usage,
};
use nsengine::router::{KeywordRouter, Router};
use nsengine::script::{FixedTier, ScriptedEmitter};
use nsengine::store::NoopConsolidator;
use nsengine::turn::{Engine, EngineConfig};
use nsmemory_sqlite::SqliteStore;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The one fixture format this loader reads.
pub const FIXTURE_VERSION: u32 = 1;

/// The shipped question set.
pub const SHIPPED_FIXTURE: &str = include_str!("../fixtures/recall_questions.toml");

/// Pinned facts are always shown, so a gold key under this prefix would make
/// coverage trivially true.
const PINNED_PREFIX: &str = "user.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Cs,
    En,
}

/// What the wording of a question has to do with the wording of its gold
/// facts, measured with the lexical path's own tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Shares at least one token with a gold fact.
    Direct,
    /// A synonym or paraphrase: no shared token, no shared stem.
    OtherWording,
    /// Linked only by another grammatical form of a word in the fact.
    WordForm,
    /// Written without diacritics; linked by words differing only by them.
    NoDiacritics,
    /// The answer needs both gold facts (`need = "all"`).
    TwoFacts,
    /// Nothing seeded answers it; no gold, no answers.
    Unanswerable,
}

impl Kind {
    /// The kinds that have gold, in the order the table prints them.
    pub const ANSWERABLE: [Kind; 5] = [
        Kind::Direct,
        Kind::OtherWording,
        Kind::WordForm,
        Kind::NoDiacritics,
        Kind::TwoFacts,
    ];

    /// The fixture's own spelling of the kind.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Direct => "direct",
            Kind::OtherWording => "other-wording",
            Kind::WordForm => "word-form",
            Kind::NoDiacritics => "no-diacritics",
            Kind::TwoFacts => "two-facts",
            Kind::Unanswerable => "unanswerable",
        }
    }
}

/// Whether one gold fact shown is enough, or all of them must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Need {
    #[default]
    Any,
    All,
}

/// The id of a question: the key of the fixture and of the ledger's
/// `shown_ids`, written as the bare string in both.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QuestionId(String);

impl QuestionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for QuestionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for QuestionId {
    fn from(id: &str) -> Self {
        QuestionId(id.to_string())
    }
}

impl PartialEq<str> for QuestionId {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for QuestionId {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// A fact put into the store before the question is asked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedFact {
    pub key: String,
    pub value: String,
}

/// One labelled question.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub id: QuestionId,
    pub lang: Lang,
    pub kind: Kind,
    /// Seeded on top of the shared pool, for this question only.
    #[serde(default)]
    pub facts: Vec<SeedFact>,
    /// Earlier user turns of the same session.
    #[serde(default)]
    pub prior: Vec<String>,
    pub text: String,
    /// Keys of the facts that hold the answer.
    #[serde(default)]
    pub gold: Vec<String>,
    #[serde(default)]
    pub need: Need,
    /// Accepted answers: every group needs one of its variants in the reply
    /// (`nstestkit::split::auto_right`).
    #[serde(default)]
    pub answers: Vec<Vec<String>>,
}

impl Question {
    pub fn answerable(&self) -> bool {
        self.kind != Kind::Unanswerable
    }
}

/// The whole question set.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixture {
    pub version: u32,
    /// Facts shared by every question.
    #[serde(rename = "distractor", default)]
    pub distractors: Vec<SeedFact>,
    #[serde(rename = "question", default)]
    pub questions: Vec<Question>,
}

impl Fixture {
    /// The facts seeded for `question`: the pool, then its own facts.
    pub fn seed_for<'a>(&'a self, question: &'a Question) -> impl Iterator<Item = &'a SeedFact> {
        self.distractors.iter().chain(question.facts.iter())
    }
}

/// Why a fixture was refused.
#[derive(Debug, thiserror::Error)]
pub enum FixtureError {
    #[error("recall fixture does not parse: {0}")]
    Parse(#[from] toml::de::Error),
    #[error(
        "recall fixture version {found} is not supported (this build reads {})",
        FIXTURE_VERSION
    )]
    UnknownVersion { found: u32 },
    #[error("question id `{0}` appears more than once")]
    DuplicateId(QuestionId),
    #[error("question `{0}` has an empty text")]
    EmptyText(QuestionId),
    #[error("question `{0}` is unanswerable but lists gold keys")]
    UnanswerableWithGold(QuestionId),
    #[error("question `{0}` is unanswerable but lists answers")]
    UnanswerableWithAnswers(QuestionId),
    #[error("question `{0}` is answerable but lists no gold key")]
    AnswerableWithoutGold(QuestionId),
    #[error("question `{0}` is answerable but lists no answers")]
    AnswerableWithoutAnswers(QuestionId),
    #[error("question `{0}` has an empty answer group or a blank answer variant")]
    EmptyAnswer(QuestionId),
    #[error(
        "question `{id}`: gold key `{key}` is not a seeded fact (pool or the question's facts)"
    )]
    UnknownGoldKey { id: QuestionId, key: String },
    #[error("question `{id}`: gold key `{key}` is pinned (`user.`) and so always shown")]
    PinnedGoldKey { id: QuestionId, key: String },
}

/// Only the version, read first so that a file of another version is refused
/// as such rather than as a schema error.
#[derive(Deserialize)]
struct Head {
    version: u32,
}

/// Parses and checks a fixture.
pub fn parse_fixture(text: &str) -> Result<Fixture, FixtureError> {
    let head: Head = toml::from_str(text)?;
    if head.version != FIXTURE_VERSION {
        return Err(FixtureError::UnknownVersion {
            found: head.version,
        });
    }
    let fixture: Fixture = toml::from_str(text)?;
    check(&fixture)?;
    Ok(fixture)
}

fn check(fixture: &Fixture) -> Result<(), FixtureError> {
    let mut ids: HashSet<&str> = HashSet::new();
    for q in &fixture.questions {
        if !ids.insert(q.id.as_str()) {
            return Err(FixtureError::DuplicateId(q.id.clone()));
        }
        if q.text.trim().is_empty() {
            return Err(FixtureError::EmptyText(q.id.clone()));
        }
        if q.answerable() {
            if q.gold.is_empty() {
                return Err(FixtureError::AnswerableWithoutGold(q.id.clone()));
            }
            if q.answers.is_empty() {
                return Err(FixtureError::AnswerableWithoutAnswers(q.id.clone()));
            }
        } else {
            if !q.gold.is_empty() {
                return Err(FixtureError::UnanswerableWithGold(q.id.clone()));
            }
            if !q.answers.is_empty() {
                return Err(FixtureError::UnanswerableWithAnswers(q.id.clone()));
            }
        }
        // An empty group can never match and a blank variant matches every
        // reply; either makes the automatic check meaningless.
        if q.answers
            .iter()
            .any(|g| g.is_empty() || g.iter().any(|v| v.trim().is_empty()))
        {
            return Err(FixtureError::EmptyAnswer(q.id.clone()));
        }
        let seeded: HashSet<&str> = fixture.seed_for(q).map(|f| f.key.as_str()).collect();
        for key in &q.gold {
            if key.starts_with(PINNED_PREFIX) {
                return Err(FixtureError::PinnedGoldKey {
                    id: q.id.clone(),
                    key: key.clone(),
                });
            }
            if !seeded.contains(key.as_str()) {
                return Err(FixtureError::UnknownGoldKey {
                    id: q.id.clone(),
                    key: key.clone(),
                });
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The coverage run (RQ-2): no model, no network
// ---------------------------------------------------------------------------

/// Beside `eval-ledger.json` in the working directory. A file of its own: the
/// row format of `eval-ledger.json` does not change (plan D5).
pub const DEFAULT_LEDGER: &str = "recall-ledger.json";

const USAGE: &str = "usage: ns-app eval-recall [--local | --remote[=voyage]] [<ledger-path>]";

/// The one session every question runs in, each in its own database.
const SESSION: &str = "recall-eval";

/// What the scripted double says. Plain text with no number in it, so the
/// grounding check has nothing to flag and no second draft is asked for.
const PLAIN_ANSWER: &str = "Rozumím.";

/// Whether the run adds the hybrid arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridArm {
    /// The two lexical arms only; nothing is dialled.
    Off,
    /// `--local`: and the Task tier with `[recall] hybrid` on, through the
    /// local model service.
    Local,
    /// `--remote`: the same arm through the `[llm]` provider's embedder and
    /// reranker, with no model service on this machine. It spends money,
    /// well under a cent a run with the pairs below.
    Remote(RemotePair),
}

/// The two provider models a `--remote` run asks for.
///
/// A closed list and not two free strings: a row of the ledger is comparable
/// with an earlier one only when both ran the same models, and the row
/// records the embedder alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemotePair {
    /// `--remote`: `baai/bge-m3`, the embedder nsmodels serves for `--local`,
    /// so the two hybrid arms differ in where the model runs and not in
    /// which model it is.
    BgeM3,
    /// `--remote=voyage`: `mongodb/voyage-4-lite`, the fastest embedder with
    /// steady timings when the provider was probed on 2026-11-26.
    Voyage4Lite,
}

impl RemotePair {
    fn from_flag(flag: &str) -> Option<RemotePair> {
        match flag {
            "--remote" | "--remote=bge-m3" => Some(RemotePair::BgeM3),
            "--remote=voyage" => Some(RemotePair::Voyage4Lite),
            _ => None,
        }
    }

    pub fn embed_model(self) -> &'static str {
        match self {
            RemotePair::BgeM3 => "baai/bge-m3",
            RemotePair::Voyage4Lite => "mongodb/voyage-4-lite",
        }
    }

    /// One reranker for both pairs: priced by the token, which made a search
    /// about 350 times cheaper than the rerankers priced by the request.
    pub fn rerank_model(self) -> &'static str {
        "mongodb/rerank-2.5-lite"
    }
}

/// `ns-app eval-recall [--local | --remote[=voyage]] [<ledger-path>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub ledger: PathBuf,
    pub hybrid: HybridArm,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut ledger = None;
    let mut hybrid = HybridArm::Off;
    for arg in args {
        if arg == "--local" && hybrid == HybridArm::Off {
            hybrid = HybridArm::Local;
            continue;
        }
        if let (Some(pair), HybridArm::Off) = (RemotePair::from_flag(arg), hybrid) {
            hybrid = HybridArm::Remote(pair);
            continue;
        }
        // `--live` is RQ-4; until it exists it, any other flag and a second
        // `--local` or `--remote` are refused rather than read as a ledger
        // path.
        if arg.starts_with('-') || ledger.is_some() {
            return Err(format!("{USAGE} (got {args:?})"));
        }
        ledger = Some(PathBuf::from(arg));
    }
    Ok(Args {
        ledger: ledger.unwrap_or_else(|| PathBuf::from(DEFAULT_LEDGER)),
        hybrid,
    })
}

/// Which router decides the question's tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arm {
    /// `KeywordRouter::default()`, the router the shipped config builds.
    Routed,
    /// `FixedTier(Tier::Task)`: the full context whatever the words.
    Task,
    /// `FixedTier(Tier::Task)` with `[recall] hybrid = true` and the app's
    /// encoder. Only with `--local`, so not in [`Arm::ALL`].
    Hybrid,
}

impl Arm {
    /// The arms every run has: the two lexical ones. `--local` adds
    /// [`Arm::Hybrid`] after them.
    pub const ALL: [Arm; 2] = [Arm::Routed, Arm::Task];

    pub fn label(self) -> &'static str {
        match self {
            Arm::Routed => "routed",
            Arm::Task => "task",
            Arm::Hybrid => "hybrid",
        }
    }

    fn router(self) -> Arc<dyn Router> {
        match self {
            Arm::Routed => Arc::new(KeywordRouter::default()),
            Arm::Task | Arm::Hybrid => Arc::new(FixedTier(Tier::Task)),
        }
    }
}

/// Why the run stopped before it had a table.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("the fixture was refused: {0}")]
    Fixture(#[from] FixtureError),
    #[error("a throwaway database could not be made: {0}")]
    Io(#[from] std::io::Error),
    #[error("store: {0}")]
    Store(#[from] nscore::StoreError),
    #[error("harness: {0}")]
    Build(#[from] nscore::BuildError),
    #[error("question `{id}`: the turn failed: {source}")]
    Turn {
        id: QuestionId,
        source: nsengine::turn::EngineError,
    },
    #[error("question `{0}`: its turn recorded no model call, so there is no manifest to read")]
    NoModelCall(QuestionId),
    #[error(
        "hybrid arm, {during}: the encoder failed ({message}). The run stops here rather \
         than measure the lexical list under the hybrid label"
    )]
    Encoder { during: String, message: String },
    #[error("the census of facts without a vector went wrong: {0}")]
    Census(String),
}

/// What one question's turn put in front of the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Probe {
    /// Every fact key any `ModelCall` of the turn was shown, in the order of
    /// first appearance.
    pub fact_keys: Vec<String>,
    /// The tier the first `ModelCall` manifest records.
    pub tier: Option<Tier>,
    pub model_calls: usize,
}

impl Probe {
    fn add(&mut self, manifest: &ContextManifest) {
        if self.model_calls == 0 {
            self.tier = manifest.tier;
        }
        self.model_calls += 1;
        for key in &manifest.fact_keys {
            if !self.fact_keys.contains(key) {
                self.fact_keys.push(key.clone());
            }
        }
    }

    /// Whether the question's gold was shown: one gold key for `need = "any"`,
    /// every one for `need = "all"`. A question with no gold was never shown.
    pub fn shows(&self, question: &Question) -> bool {
        let has = |key: &String| self.fact_keys.contains(key);
        match question.need {
            Need::Any => question.gold.iter().any(has),
            Need::All => !question.gold.is_empty() && question.gold.iter().all(has),
        }
    }
}

/// One question measured on both arms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Measured {
    pub id: QuestionId,
    pub kind: Kind,
    pub routed: Probe,
    pub task: Probe,
    /// `Probe::shows` per arm, worked out once while the question is at hand.
    pub shown_routed: bool,
    pub shown_task: bool,
}

impl Measured {
    pub fn shown(&self, arm: Arm) -> bool {
        match arm {
            Arm::Routed => self.shown_routed,
            Arm::Task => self.shown_task,
            // The hybrid arm's results are `HybridMeasured`, not this.
            Arm::Hybrid => false,
        }
    }
}

/// The scripted double plus the one thing a provider client does that the
/// double does not: it books a `Usage` into the turn's sink. The engine
/// appends a `ModelCall` event, and the manifest with it, only for a call
/// that booked one (`record_model_calls`, `crates/engine/src/turn/accounting.rs`),
/// so without this the log would hold no manifest to read. The same wrapper
/// `nstestkit::eval` keeps crate-private as `MeteredEmitter`.
struct Booked(ScriptedEmitter);

fn scripted_usage() -> Usage {
    Usage {
        role: "emitter".into(),
        model: "scripted".into(),
        prompt_tokens: 0,
        completion_tokens: 0,
        estimated: true,
        attempts: 1,
        latency_ms: 0,
        tools_tokens: 0,
        cached_tokens: 0,
    }
}

#[async_trait::async_trait]
impl Emitter for Booked {
    async fn propose(
        &self,
        ctx: EmitterContext,
        legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        let sink = ctx.usage.clone();
        let proposed = self.0.propose(ctx, legal).await;
        if let Some(sink) = sink {
            sink.record(scripted_usage());
        }
        proposed
    }

    async fn propose_or_answer(
        &self,
        ctx: EmitterContext,
        legal: &LegalActionSet,
    ) -> Result<Emission, EmitError> {
        let sink = ctx.usage.clone();
        let emitted = self.0.propose_or_answer(ctx, legal).await;
        if let Some(sink) = sink {
            sink.record(scripted_usage());
        }
        emitted
    }
}

/// A channel that never delivers and swallows what is sent. `run_turn` is
/// called directly, so nothing reads from it, and nothing here opens a socket.
struct NullChannel;

#[async_trait::async_trait]
impl Channel for NullChannel {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        Err(ChannelError::Closed)
    }
    async fn send(&self, _session: &SessionId, _text: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

/// The engine's defaults, which are the shipped `[memory]` defaults
/// (`facts_in_context` 10, `relevant_max` 5, `pinned_prefixes` `user.`), with
/// the arm's router. Hybrid recall is off on the lexical arms and is
/// `[recall] hybrid` of [`LocalConfig::shipped`] on the hybrid one, as
/// `factory.rs` sets `recall_hybrid: cfg.recall.hybrid`. `reply_regenerate`
/// is off as `factory.rs` sets it for every deployment.
fn engine_config(arm: Arm) -> EngineConfig {
    EngineConfig {
        router: Some(arm.router()),
        recall_hybrid: match arm {
            Arm::Routed | Arm::Task => false,
            Arm::Hybrid => LocalConfig::shipped().recall.hybrid,
        },
        reply_regenerate: false,
        ..EngineConfig::default()
    }
}

/// `[models]` and `[recall]` as the hybrid arm runs them: the config
/// defaults with `[models] enabled` and `[recall] hybrid` switched on, which
/// is what a `config.toml` that turns hybrid recall on and says nothing else
/// gets. The command reads no `config.toml` (the lexical arms do not either),
/// so the service is dialled at the default loopback address only.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalConfig {
    pub models: ModelsSection,
    pub recall: RecallSection,
}

impl LocalConfig {
    pub fn shipped() -> Self {
        LocalConfig {
            models: ModelsSection {
                enabled: true,
                ..ModelsSection::default()
            },
            recall: RecallSection {
                hybrid: true,
                ..RecallSection::default()
            },
        }
    }

    /// Where the arm's encoder is dialled, for the table's first line and
    /// the ledger row. The local arm dials `[models] base_url`. The remote
    /// arm dials the `[llm]` provider, which is always the default one here:
    /// the command reads no `config.toml` and [`remote_config`] writes no
    /// `[llm]` section. A test holds the two together.
    fn address(&self) -> String {
        match self.recall.encoder() {
            Ok(crate::config::RecallEncoder::Remote { .. }) => {
                crate::config::DEFAULT_BASE_URL.to_string()
            }
            _ => self.models.base_url.clone(),
        }
    }
}

/// The encoder the hybrid arm runs on, checked to answer both calls the
/// hybrid path makes.
pub struct HybridSetup {
    pub encoder: Arc<dyn TextEncoder>,
    pub config: LocalConfig,
    /// The length of the vector `/embed` gave the check (1024 for bge-m3).
    pub dim: usize,
}

impl HybridSetup {
    /// One `/embed` and one `/rerank` before the first question: `/health`
    /// can answer while the reranker was never loaded (`--rerank` left off),
    /// and every question would then fall back. It also takes the first
    /// call's cold start out of question one.
    pub async fn checked(
        encoder: Arc<dyn TextEncoder>,
        config: LocalConfig,
    ) -> Result<Self, String> {
        let probe = "kontrola".to_string();
        let vectors = encoder
            .embed(std::slice::from_ref(&probe), "query")
            .await
            .map_err(|e| format!("/embed failed: {e}"))?;
        let dim = vectors.first().map_or(0, Vec::len);
        if dim == 0 {
            return Err("/embed answered with no vector".into());
        }
        let ranked = encoder
            .rerank(&probe, std::slice::from_ref(&probe), 1)
            .await
            .map_err(|e| format!("/rerank failed: {e} (was the service started with --rerank?)"))?;
        if ranked.is_empty() {
            return Err("/rerank answered with nothing".into());
        }
        Ok(HybridSetup {
            encoder,
            config,
            dim,
        })
    }
}

/// `--local`: the service answers `/health`, the app builds its encoder, and
/// the encoder answers both calls. Any failure is the refusal the plan asks
/// for: no question runs.
async fn local_setup(local: &LocalConfig) -> Result<HybridSetup, String> {
    let url = &local.models.base_url;
    if !crate::models::reachable(&local.models).await {
        return Err(format!(
            "--local needs nsmodels answering on {url}, and nothing answered its /health. \
             Start it from the models folder with \
             `.venv/Scripts/python.exe -m nsmodels serve --model quality --rerank`."
        ));
    }
    let encoder = crate::models::encoder(&local.models, &local.recall)
        .ok_or_else(|| "[models] is off, so the app builds no encoder".to_string())?;
    HybridSetup::checked(encoder, local.clone())
        .await
        .map_err(|e| format!("nsmodels on {url} answers /health but not the hybrid path: {e}"))
}

/// The app's config as a `config.toml` gives it that turns hybrid recall on,
/// names the hosted encoder with the pair's two models, and says nothing
/// else. No `[llm]` section, so the provider and the key are the defaults.
fn remote_config(pair: RemotePair) -> Result<crate::config::AppConfig, String> {
    crate::config::AppConfig::parse(&format!(
        "[recall]\nhybrid = true\nencoder = \"remote\"\nembed_model = \"{}\"\nrerank_model = \"{}\"\n",
        pair.embed_model(),
        pair.rerank_model()
    ))
}

/// `--remote`: the app builds its hosted encoder from `cfg`, and the encoder
/// answers both calls. Any failure is the refusal `--local` gives for a
/// service that is not there: no question runs.
///
/// The encoder comes back a second time as its own type, for the line that
/// says what the run cost.
async fn remote_setup(
    cfg: &crate::config::AppConfig,
) -> Result<(HybridSetup, Arc<nsllm::encoder::RemoteEncoder>), String> {
    let remote = crate::models::remote_encoder(cfg).map_err(|e| {
        format!("--remote needs the hosted encoder, and the app cannot build it: {e}")
    })?;
    let config = LocalConfig {
        models: cfg.models.clone(),
        recall: cfg.recall.clone(),
    };
    let address = config.address();
    let encoder: Arc<dyn TextEncoder> = remote.clone();
    let setup = HybridSetup::checked(encoder, config)
        .await
        .map_err(|e| format!("the provider at {address} does not answer the hybrid path: {e}"))?;
    Ok((setup, remote))
}

/// What a `--remote` run asked the provider for and what the provider says
/// it cost, the check before the first question included.
fn spend_line(remote: &nsllm::encoder::RemoteEncoder) -> String {
    let spend = remote.spend();
    format!(
        "hosted encoder: {} + {}; {} embed and {} rerank requests answered, {} failed, \
         {} tokens, ${:.8}\n",
        TextEncoder::model(remote),
        remote.rerank_model(),
        spend.embed_calls,
        spend.rerank_calls,
        spend.failed_calls,
        spend.tokens,
        spend.cost_usd
    )
}

/// Which encoder call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    EmbedQuery,
    EmbedPassage,
    Rerank,
}

/// What the call came back with, as far as the store's fallbacks care.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    /// `/embed` answered; this many of the texts got an empty vector or none.
    Vectors {
        empty: usize,
    },
    /// `/rerank` answered with `len` entries, every one an index into the
    /// docs or not.
    Ranked {
        len: usize,
        in_range: bool,
    },
    Failed(String),
}

#[derive(Debug, Clone)]
struct Call {
    op: Op,
    start: Instant,
    end: Instant,
    answer: Answer,
}

/// The app's encoder with a log of every call. One instance for the whole
/// arm, as the app holds one per process, so "out of service after two
/// unreachable calls" (`nsevolution::local`) carries across questions as it
/// does in the app. `model()` passes through: the store keys vectors by it.
struct Observed {
    inner: Arc<dyn TextEncoder>,
    calls: std::sync::Mutex<Vec<Call>>,
}

impl Observed {
    fn new(inner: Arc<dyn TextEncoder>) -> Self {
        Observed {
            inner,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn log(&self) -> std::sync::MutexGuard<'_, Vec<Call>> {
        // A poisoned log still holds every call recorded before the panic.
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn mark(&self) -> usize {
        self.log().len()
    }

    fn since(&self, mark: usize) -> Vec<Call> {
        self.log()
            .get(mark..)
            .map(<[Call]>::to_vec)
            .unwrap_or_default()
    }

    /// The first failed call since `mark`, as the run stops on it.
    fn failure_since(&self, mark: usize, during: String) -> Result<(), RunError> {
        let failed = self.since(mark).into_iter().find_map(|c| match c.answer {
            Answer::Failed(message) => Some(message),
            _ => None,
        });
        match failed {
            Some(message) => Err(RunError::Encoder { during, message }),
            None => Ok(()),
        }
    }
}

#[async_trait::async_trait]
impl TextEncoder for Observed {
    fn model(&self) -> &str {
        self.inner.model()
    }

    async fn embed(
        &self,
        texts: &[String],
        kind: &str,
    ) -> Result<Vec<Vec<f32>>, nscore::StoreError> {
        let start = Instant::now();
        let out = self.inner.embed(texts, kind).await;
        let answer = match &out {
            Ok(v) => Answer::Vectors {
                empty: v.iter().filter(|x| x.is_empty()).count()
                    + texts.len().saturating_sub(v.len()),
            },
            Err(e) => Answer::Failed(e.to_string()),
        };
        let op = if kind == "query" {
            Op::EmbedQuery
        } else {
            Op::EmbedPassage
        };
        self.log().push(Call {
            op,
            start,
            end: Instant::now(),
            answer,
        });
        out
    }

    async fn rerank(
        &self,
        query: &str,
        docs: &[String],
        k: usize,
    ) -> Result<Vec<(usize, f32)>, nscore::StoreError> {
        let start = Instant::now();
        let out = self.inner.rerank(query, docs, k).await;
        let answer = match &out {
            Ok(r) => Answer::Ranked {
                len: r.len(),
                in_range: r.iter().all(|(i, _)| *i < docs.len()),
            },
            Err(e) => Answer::Failed(e.to_string()),
        };
        self.log().push(Call {
            op: Op::Rerank,
            start,
            end: Instant::now(),
            answer,
        });
        out
    }
}

/// What the census encoder answers, so its own refusal is told apart from a
/// store error.
const CENSUS_REFUSAL: &str = "census: counting the rows without a vector, not embedding them";
const CENSUS_LIMIT: usize = 1_000_000;

/// An encoder that counts what it is asked to embed and embeds nothing.
struct Census {
    model: String,
    asked: AtomicUsize,
}

#[async_trait::async_trait]
impl TextEncoder for Census {
    fn model(&self) -> &str {
        &self.model
    }

    async fn embed(
        &self,
        texts: &[String],
        _kind: &str,
    ) -> Result<Vec<Vec<f32>>, nscore::StoreError> {
        self.asked.fetch_add(texts.len(), Ordering::Relaxed);
        Err(nscore::StoreError::Io(CENSUS_REFUSAL.into()))
    }

    async fn rerank(
        &self,
        _query: &str,
        _docs: &[String],
        _k: usize,
    ) -> Result<Vec<(usize, f32)>, nscore::StoreError> {
        Err(nscore::StoreError::Io(CENSUS_REFUSAL.into()))
    }
}

/// How many live facts in `db` have no vector for `model`, through the
/// store's own question: `backfill_embeddings` selects every row with no
/// vector for the encoder's model in one `/embed` batch, and the census
/// encoder counts that batch and refuses it, so nothing is written. Run
/// before any turn, when the file holds no turn or digest rows, so every row
/// it counts is a fact. These are the facts `hybrid_fact_hits` cannot
/// return: its candidates are looked up among the stored vectors only.
async fn facts_without_vector(db: &Path, model: &str) -> Result<u32, RunError> {
    let census = Arc::new(Census {
        model: model.to_string(),
        asked: AtomicUsize::new(0),
    });
    let store = SqliteStore::open(db)?.with_encoder(census.clone());
    match store.backfill_embeddings(CENSUS_LIMIT).await {
        Ok(0) => Ok(0),
        Err(nscore::StoreError::Io(m)) if m == CENSUS_REFUSAL => {
            Ok(count(census.asked.load(Ordering::Relaxed)))
        }
        Ok(n) => Err(RunError::Census(format!(
            "{n} rows were embedded by an encoder that refuses"
        ))),
        Err(e) => Err(e.into()),
    }
}

/// Why a question's hybrid search may have ended on the lexical list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fallback {
    /// Facts in the question's database have no vector (the census): the
    /// vector arm cannot return them.
    FactsWithoutVector,
    /// The turn sent no query to `/embed`: the store found no fact vector
    /// and returned the lexical list before dialling (`stored.is_empty()`),
    /// or no hybrid search ran.
    NoSearch,
    /// The turn sent fewer queries to `/embed` than it makes hybrid fact
    /// searches ([`SEARCHES_PER_TURN`]): at least one search returned the
    /// lexical list before dialling, as `hybrid_fact_hits` does when its read
    /// of the vectors or facts fails, and the one that was seen may not be
    /// the one the prompt was built from.
    MissedSearch,
    /// An `/embed` or `/rerank` call failed (a refusal, the 2 s request
    /// timeout, or the client out of service). The run stops on it, so a
    /// ledger row never holds this; it keeps [`classify`] total.
    EncoderFailed,
    /// The query was embedded and no `/rerank` followed: the budget ran out
    /// after the embed, the query vector had no stored vector of its length,
    /// or no candidate was left.
    StoppedAfterEmbed,
    /// `/rerank` answered with nothing, or with an index past the docs.
    RerankUnusable,
    /// The search may have run past `[recall] rerank_budget_ms`: the time
    /// between the call before its embed (or the turn's start) and the call
    /// after its rerank (or the turn's end) is over the budget. That time
    /// holds the store's own clock, so this can count a search that was in
    /// time; it never misses one that was not.
    OverBudget,
    /// Encoder calls in an order the store does not make, or overlapping.
    Unexpected,
}

impl Fallback {
    pub fn label(self) -> &'static str {
        match self {
            Fallback::FactsWithoutVector => "facts-without-vector",
            Fallback::NoSearch => "no-search",
            Fallback::MissedSearch => "missed-search",
            Fallback::EncoderFailed => "encoder-failed",
            Fallback::StoppedAfterEmbed => "stopped-after-embed",
            Fallback::RerankUnusable => "rerank-unusable",
            Fallback::OverBudget => "over-budget",
            Fallback::Unexpected => "unexpected",
        }
    }
}

/// Every way the question's turn may have ended on the lexical list, from
/// the encoder calls of that turn (`calls`), its start and end, the budget
/// and the census. Empty: every fact search of the turn was a complete
/// hybrid success. A hybrid search is `/embed` of the query, then `/rerank`
/// (`hybrid_fact_hits`); the turn may hold more than one, and each must pass.
fn classify(
    calls: &[Call],
    turn: (Instant, Instant),
    budget: Duration,
    missing_vectors: u32,
) -> Vec<Fallback> {
    let mut out = Vec::new();
    if missing_vectors > 0 {
        out.push(Fallback::FactsWithoutVector);
    }
    let overlapping = calls.windows(2).any(|w| w[1].start < w[0].end);
    if overlapping {
        out.push(Fallback::Unexpected);
    }
    let mut searches = 0usize;
    let mut i = 0usize;
    while let Some(call) = calls.get(i) {
        match call.op {
            Op::EmbedPassage => {}
            Op::Rerank => out.push(Fallback::Unexpected),
            Op::EmbedQuery => {
                searches += 1;
                // The store's clock starts after the call before this one
                // (or the turn's start) and its last check runs before the
                // call after the rerank (or the turn's end).
                let opened = i
                    .checked_sub(1)
                    .and_then(|p| calls.get(p))
                    .map_or(turn.0, |p| p.end);
                let reason = match (&call.answer, calls.get(i + 1)) {
                    (Answer::Failed(_), _) => Some(Fallback::EncoderFailed),
                    (_, Some(next)) if next.op == Op::Rerank => {
                        i += 1;
                        let closed = calls.get(i + 1).map_or(turn.1, |c| c.start);
                        match &next.answer {
                            Answer::Failed(_) => Some(Fallback::EncoderFailed),
                            Answer::Ranked { len, in_range } if *len == 0 || !*in_range => {
                                Some(Fallback::RerankUnusable)
                            }
                            Answer::Vectors { .. } => Some(Fallback::Unexpected),
                            Answer::Ranked { .. }
                                if closed.saturating_duration_since(opened) > budget =>
                            {
                                Some(Fallback::OverBudget)
                            }
                            Answer::Ranked { .. } => None,
                        }
                    }
                    _ => Some(Fallback::StoppedAfterEmbed),
                };
                out.extend(reason);
            }
        }
        i += 1;
    }
    if searches == 0 {
        out.push(Fallback::NoSearch);
    }
    out.sort();
    out.dedup();
    out
}

/// The hybrid fact searches one question's turn makes on this arm (a Task
/// turn whose scripted emitter answers with `respond_directly`): one for the
/// emitter's prompt (`select_facts` in `crates/engine/src/turn/prompt.rs`)
/// and one for the reply (`crates/engine/src/turn/reply.rs`). Pinned by
/// `a_hybrid_turn_makes_the_expected_searches`.
const SEARCHES_PER_TURN: usize = 2;

/// [`Fallback::MissedSearch`] when the turn's calls hold some query embeds
/// but fewer than [`SEARCHES_PER_TURN`]. None at all is [`classify`]'s
/// [`Fallback::NoSearch`].
fn missed_search(calls: &[Call]) -> Option<Fallback> {
    let queries = calls.iter().filter(|c| c.op == Op::EmbedQuery).count();
    (queries > 0 && queries < SEARCHES_PER_TURN).then_some(Fallback::MissedSearch)
}

fn seed_fact(seed: &SeedFact, scope: &str, at: Timestamp) -> Fact {
    Fact {
        key: seed.key.clone(),
        value: serde_json::Value::String(seed.value.clone()),
        scope: scope.to_string(),
        last_validated: at,
        valid_from: at,
        ..Fact::default()
    }
}

/// One turn on a fresh engine over the shared store. A fresh engine per turn
/// is `nstestkit::eval`'s idiom: `run_turn` reloads the log from the store,
/// so nothing a turn learned lives in the engine, and each turn gets a script
/// of its own.
async fn turn(
    store: &Arc<SqliteStore>,
    arm: Arm,
    session: &SessionId,
    question_id: &QuestionId,
    text: &str,
) -> Result<(), RunError> {
    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(Booked(ScriptedEmitter::answering(vec![
        Emission {
            proposal: Proposal {
                rationale: "scripted".into(),
                action: "respond_directly".into(),
                args: serde_json::json!({}),
            },
            answer: Some(PLAIN_ANSWER.into()),
            say: None,
        },
    ]))));
    // A second handle on the same store: the engine holds one, and the
    // caller reads the event log back through the other.
    b.set_memory(store.clone());
    b.set_channel(Box::new(NullChannel));
    b.set_consolidator(Box::new(NoopConsolidator));
    let engine = Engine::new(b.build()?, engine_config(arm));
    engine
        .run_turn(Incoming {
            session: session.clone(),
            text: text.to_string(),
        })
        .await
        .map(|_reply| ())
        .map_err(|source| RunError::Turn {
            id: question_id.clone(),
            source,
        })
}

/// The pool, written once and closed, so every question starts from a copy
/// of the same file rather than three hundred writes of its own. The content
/// is what `put_fact` of the pool into each fresh file would leave.
async fn seed_pool(
    fixture: &Fixture,
    path: &Path,
    scope: &str,
    at: Timestamp,
) -> Result<(), RunError> {
    let store = SqliteStore::open(path)?;
    for seed in &fixture.distractors {
        store.put_fact(seed_fact(seed, scope, at)).await?;
    }
    // Dropped here: the last connection closes and checkpoints the WAL.
    Ok(())
}

/// A sibling of `path` with `suffix` after the file name (`x.sqlite-wal`).
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Runs `question` on `arm` in its own database under `dir`.
async fn probe(
    question: &Question,
    arm: Arm,
    pool: &Path,
    dir: &Path,
    scope: &str,
    at: Timestamp,
) -> Result<Probe, RunError> {
    let db = copy_pool(pool, dir, question, arm)?;
    let cfg = EngineConfig::default();
    // No encoder: `put_fact` writes no vector and makes no call, and
    // `search_facts` is the lexical ranking the shipped default runs.
    let store = Arc::new(
        SqliteStore::open(&db)?
            .with_activation(cfg.activation_weight, cfg.activation_half_life_days),
    );
    for seed in &question.facts {
        store.put_fact(seed_fact(seed, scope, at)).await?;
    }
    let session = SessionId(SESSION.into());
    for prior in &question.prior {
        turn(&store, arm, &session, &question.id, prior).await?;
    }
    let before = store.load(&session).await?.len();
    turn(&store, arm, &session, &question.id, &question.text).await?;
    read_probe(&store, &session, before, question).await
}

/// A copy of the pool (and its WAL) for one question on one arm.
fn copy_pool(pool: &Path, dir: &Path, question: &Question, arm: Arm) -> Result<PathBuf, RunError> {
    let db = dir.join(format!("{}-{}.sqlite", question.id, arm.label()));
    std::fs::copy(pool, &db)?;
    // A WAL the close did not fold back holds pool rows; it goes along.
    let wal = with_suffix(pool, "-wal");
    if wal.exists() {
        std::fs::copy(&wal, with_suffix(&db, "-wal"))?;
    }
    Ok(db)
}

/// The manifests of the `ModelCall` events after the first `before` ones:
/// the question's own turn.
async fn read_probe(
    store: &SqliteStore,
    session: &SessionId,
    before: usize,
    question: &Question,
) -> Result<Probe, RunError> {
    let events = store.load(session).await?;
    let mut probe = Probe::default();
    for event in events.iter().skip(before) {
        if let EventKind::ModelCall { manifest, .. } = &event.kind {
            probe.add(manifest);
        }
    }
    if probe.model_calls == 0 {
        return Err(RunError::NoModelCall(question.id.clone()));
    }
    Ok(probe)
}

/// One question on the hybrid arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HybridMeasured {
    pub id: QuestionId,
    pub kind: Kind,
    pub probe: Probe,
    pub shown: bool,
    /// Empty: every fact search of the question's turn provably took the
    /// hybrid path. See [`classify`].
    pub fallbacks: Vec<Fallback>,
    /// Live facts in the question's database without a vector, before its
    /// first turn.
    pub facts_without_vector: u32,
    /// Copying the pool, writing the question's facts, the census and every
    /// turn of the question.
    pub elapsed: Duration,
}

/// The hybrid arm over the whole fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HybridRun {
    pub measured: Vec<HybridMeasured>,
    pub encoder: String,
    pub base_url: String,
    pub dim: usize,
    pub rerank_budget_ms: u64,
    pub pool_facts: u32,
    pub pool_facts_without_vector: u32,
    /// Writing the pool through the encoder-equipped store.
    pub pool_seed: Duration,
    pub total: Duration,
}

/// Every arm of one run, with the time each question took on each arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub results: Vec<Measured>,
    pub routed_times: Vec<Duration>,
    pub task_times: Vec<Duration>,
    pub hybrid: Option<HybridRun>,
}

/// The store the hybrid arm runs on, built as `models::store` builds the
/// app's: `[memory]` activation, `models::recall_tuning`, the encoder.
/// `models::store` itself is not called: it opens `[store] path`, builds a
/// fresh encoder per call (so "out of service after two unreachable calls"
/// would reset per question) and cannot take the logging wrapper.
fn hybrid_store(
    db: &Path,
    encoder: Arc<dyn TextEncoder>,
    cfg: &LocalConfig,
) -> Result<SqliteStore, RunError> {
    let mem = MemorySection::default();
    Ok(SqliteStore::open(db)?
        .with_activation(mem.activation_weight, mem.activation_half_life_days)
        .with_recall(crate::models::recall_tuning(&cfg.recall))
        .with_encoder(encoder))
}

/// One question on the hybrid arm in its own copy of the hybrid pool.
async fn probe_hybrid(
    question: &Question,
    observed: &Arc<Observed>,
    setup: &HybridSetup,
    pool: &Path,
    dir: &Path,
    scope: &str,
    at: Timestamp,
) -> Result<HybridMeasured, RunError> {
    let started = Instant::now();
    let during = format!("question `{}`", question.id);
    let from = observed.mark();
    let db = copy_pool(pool, dir, question, Arm::Hybrid)?;
    let encoder: Arc<dyn TextEncoder> = observed.clone();
    let store = Arc::new(hybrid_store(&db, encoder, &setup.config)?);
    // Through the store, so each fact gets its vector as the app's does
    // (`put_fact`, then `embed_fact`).
    for seed in &question.facts {
        store.put_fact(seed_fact(seed, scope, at)).await?;
    }
    observed.failure_since(from, during.clone())?;
    let missing = facts_without_vector(&db, observed.model()).await?;
    let session = SessionId(SESSION.into());
    for prior in &question.prior {
        turn(&store, Arm::Hybrid, &session, &question.id, prior).await?;
    }
    let before = store.load(&session).await?.len();
    let mark = observed.mark();
    let opened = Instant::now();
    turn(&store, Arm::Hybrid, &session, &question.id, &question.text).await?;
    let closed = Instant::now();
    observed.failure_since(from, during)?;
    let budget = Duration::from_millis(setup.config.recall.rerank_budget_ms);
    let calls = observed.since(mark);
    let mut fallbacks = classify(&calls, (opened, closed), budget, missing);
    fallbacks.extend(missed_search(&calls));
    fallbacks.sort();
    let probe = read_probe(&store, &session, before, question).await?;
    Ok(HybridMeasured {
        id: question.id.clone(),
        kind: question.kind,
        shown: question.answerable() && probe.shows(question),
        probe,
        fallbacks,
        facts_without_vector: missing,
        elapsed: started.elapsed(),
    })
}

/// The hybrid arm: a pool of its own written through the encoder-equipped
/// store, then every question in a copy of it.
async fn measure_hybrid(
    fixture: &Fixture,
    setup: &HybridSetup,
    dir: &Path,
    scope: &str,
    at: Timestamp,
) -> Result<HybridRun, RunError> {
    let started = Instant::now();
    let observed = Arc::new(Observed::new(setup.encoder.clone()));
    let pool = dir.join("pool-hybrid.sqlite");
    {
        let encoder: Arc<dyn TextEncoder> = observed.clone();
        let store = hybrid_store(&pool, encoder, &setup.config)?;
        for seed in &fixture.distractors {
            store.put_fact(seed_fact(seed, scope, at)).await?;
        }
        // Dropped here: the last connection closes and checkpoints the WAL.
    }
    observed.failure_since(0, "writing the pool".into())?;
    let pool_seed = started.elapsed();
    let pool_facts_without_vector = facts_without_vector(&pool, observed.model()).await?;
    let mut measured = Vec::with_capacity(fixture.questions.len());
    for q in &fixture.questions {
        measured.push(probe_hybrid(q, &observed, setup, &pool, dir, scope, at).await?);
    }
    Ok(HybridRun {
        measured,
        encoder: observed.model().to_string(),
        base_url: setup.config.address(),
        dim: setup.dim,
        rerank_budget_ms: setup.config.recall.rerank_budget_ms,
        pool_facts: count(fixture.distractors.len()),
        pool_facts_without_vector,
        pool_seed,
        total: started.elapsed(),
    })
}

/// Every question of `fixture` on both lexical arms, each in a fresh
/// database. The command runs [`measure_run`]; the tests read this.
#[cfg(test)]
pub async fn measure(fixture: &Fixture) -> Result<Vec<Measured>, RunError> {
    measure_run(fixture, None).await.map(|run| run.results)
}

/// [`measure`], timed, and the hybrid arm after the lexical ones when
/// `hybrid` is given.
pub async fn measure_run(fixture: &Fixture, hybrid: Option<&HybridSetup>) -> Result<Run, RunError> {
    let dir = tempfile::tempdir()?;
    let scope = (EngineConfig::default().scope_for)(&SessionId(SESSION.into()));
    let at = Timestamp(nscore::now_ms());
    let pool = dir.path().join("pool.sqlite");
    seed_pool(fixture, &pool, &scope, at).await?;
    let mut out = Vec::with_capacity(fixture.questions.len());
    let mut routed_times = Vec::with_capacity(fixture.questions.len());
    let mut task_times = Vec::with_capacity(fixture.questions.len());
    for q in &fixture.questions {
        let started = Instant::now();
        let routed = probe(q, Arm::Routed, &pool, dir.path(), &scope, at).await?;
        routed_times.push(started.elapsed());
        let started = Instant::now();
        let task = probe(q, Arm::Task, &pool, dir.path(), &scope, at).await?;
        task_times.push(started.elapsed());
        out.push(Measured {
            id: q.id.clone(),
            kind: q.kind,
            shown_routed: q.answerable() && routed.shows(q),
            shown_task: q.answerable() && task.shows(q),
            routed,
            task,
        });
    }
    let hybrid = match hybrid {
        Some(setup) => Some(measure_hybrid(fixture, setup, dir.path(), &scope, at).await?),
        None => None,
    };
    Ok(Run {
        results: out,
        routed_times,
        task_times,
        hybrid,
    })
}

fn tier_label(tier: Option<Tier>) -> &'static str {
    tier.map(Tier::as_str).unwrap_or("none")
}

/// FNV-1a over the fixture with carriage returns dropped, so a checkout with
/// CRLF line ends names the same set as one with LF.
fn fingerprint(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes().filter(|b| *b != b'\r') {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// One kind on one arm: shown out of answerable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KindCell {
    kind: Kind,
    shown: u32,
    answerable: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ArmRow {
    arm: Arm,
    kinds: Vec<KindCell>,
    /// The answerable questions whose gold was shown, so the next row can
    /// name the ones that moved rather than only the count.
    shown_ids: Vec<QuestionId>,
    /// The hybrid arm's account of its own path. Absent on the lexical arms
    /// and in every row written before RQ-3, which therefore still parse,
    /// and left out of the JSON when absent, so a lexical arm's row is
    /// written as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hybrid: Option<HybridAccount>,
}

/// What the hybrid arm's numbers stand on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HybridAccount {
    encoder: String,
    base_url: String,
    rerank_budget_ms: u64,
    pool_facts_without_vector: u32,
    /// Every question whose turn did not provably take the hybrid path, with
    /// why. Empty: every question did.
    fell_back: Vec<FellBack>,
    run_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FellBack {
    id: QuestionId,
    why: Vec<Fallback>,
}

impl ArmRow {
    fn totals(&self) -> (u32, u32) {
        self.kinds
            .iter()
            .fold((0, 0), |(s, n), c| (s + c.shown, n + c.answerable))
    }
}

/// One run of the coverage set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    at_ms: u64,
    /// `fingerprint` of the fixture text: rows over different sets are not
    /// like for like (plan D7).
    fixture: String,
    questions: u32,
    unanswerable: u32,
    arms: Vec<ArmRow>,
    /// Questions per tier as `KeywordRouter::default()` routed them, all
    /// questions counted.
    routed_tiers: BTreeMap<String, u32>,
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Shown out of answerable per kind, from each question's kind and whether
/// it was shown.
fn kind_cells(shown: &[(Kind, bool)]) -> Vec<KindCell> {
    Kind::ANSWERABLE
        .iter()
        .map(|&kind| {
            let of_kind = shown.iter().filter(|(k, _)| *k == kind);
            KindCell {
                kind,
                shown: count(of_kind.clone().filter(|(_, s)| *s).count()),
                answerable: count(of_kind.count()),
            }
        })
        .collect()
}

fn build_row(fixture_text: &str, results: &[Measured], at_ms: u64) -> Row {
    let arms = Arm::ALL
        .iter()
        .map(|&arm| ArmRow {
            arm,
            kinds: kind_cells(
                &results
                    .iter()
                    .map(|m| (m.kind, m.shown(arm)))
                    .collect::<Vec<_>>(),
            ),
            shown_ids: results
                .iter()
                .filter(|m| m.shown(arm))
                .map(|m| m.id.clone())
                .collect(),
            hybrid: None,
        })
        .collect();
    let mut routed_tiers = BTreeMap::new();
    for m in results {
        *routed_tiers
            .entry(tier_label(m.routed.tier).to_string())
            .or_insert(0) += 1;
    }
    Row {
        at_ms,
        fixture: fingerprint(fixture_text),
        questions: count(results.len()),
        unanswerable: count(
            results
                .iter()
                .filter(|m| m.kind == Kind::Unanswerable)
                .count(),
        ),
        arms,
        routed_tiers,
    }
}

/// [`build_row`], and the hybrid arm's row after the lexical ones.
fn build_row_with(
    fixture_text: &str,
    results: &[Measured],
    hybrid: Option<&HybridRun>,
    at_ms: u64,
) -> Row {
    let mut row = build_row(fixture_text, results, at_ms);
    if let Some(h) = hybrid {
        row.arms.push(ArmRow {
            arm: Arm::Hybrid,
            kinds: kind_cells(
                &h.measured
                    .iter()
                    .map(|m| (m.kind, m.shown))
                    .collect::<Vec<_>>(),
            ),
            shown_ids: h
                .measured
                .iter()
                .filter(|m| m.shown)
                .map(|m| m.id.clone())
                .collect(),
            hybrid: Some(HybridAccount {
                encoder: h.encoder.clone(),
                base_url: h.base_url.clone(),
                rerank_budget_ms: h.rerank_budget_ms,
                pool_facts_without_vector: h.pool_facts_without_vector,
                fell_back: h
                    .measured
                    .iter()
                    .filter(|m| !m.fallbacks.is_empty())
                    .map(|m| FellBack {
                        id: m.id.clone(),
                        why: m.fallbacks.clone(),
                    })
                    .collect(),
                run_ms: u64::try_from(h.total.as_millis()).unwrap_or(u64::MAX),
            }),
        });
    }
    row
}

/// An arm's column head; a hybrid arm with any fallback is marked `*`.
fn column_head(arm: &ArmRow) -> String {
    match &arm.hybrid {
        Some(h) if !h.fell_back.is_empty() => format!("{}*", arm.arm.label()),
        _ => arm.arm.label().to_string(),
    }
}

/// The table: kind by arm, the unanswerable count, the routed tiers and the
/// questions whose gold was not shown, and with a hybrid arm its fallbacks.
fn render(row: &Row, results: &[Measured]) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    match row.arms.iter().find_map(|a| a.hybrid.as_ref()) {
        None => {
            let _ = writeln!(
                s,
                "recall coverage: gold fact keys in the ModelCall manifest (sqlite, lexical, \
                 hybrid off, scripted emitter, no requests)"
            );
        }
        Some(h) => {
            let _ = writeln!(
                s,
                "recall coverage: gold fact keys in the ModelCall manifest (sqlite; routed and \
                 task lexical; hybrid = task tier, [recall] hybrid on, {} at {}, rerank budget \
                 {} ms; scripted emitter; requests to that address only)",
                h.encoder, h.base_url, h.rerank_budget_ms
            );
        }
    }
    let _ = write!(s, "{:<15}{:>4}", "kind", "n");
    for arm in &row.arms {
        let _ = write!(s, "{:>10}", column_head(arm));
    }
    s.push('\n');
    for (i, kind) in Kind::ANSWERABLE.iter().enumerate() {
        let n = row
            .arms
            .first()
            .and_then(|a| a.kinds.get(i))
            .map(|c| c.answerable)
            .unwrap_or(0);
        let _ = write!(s, "{:<15}{:>4}", kind.label(), n);
        for arm in &row.arms {
            let cell = arm
                .kinds
                .get(i)
                .map(|c| format!("{}/{}", c.shown, c.answerable))
                .unwrap_or_default();
            let _ = write!(s, "{cell:>10}");
        }
        s.push('\n');
    }
    let total = row.arms.first().map(|a| a.totals().1).unwrap_or(0);
    let _ = write!(s, "{:<15}{:>4}", "all answerable", total);
    for arm in &row.arms {
        let (shown, n) = arm.totals();
        let _ = write!(s, "{:>10}", format!("{shown}/{n}"));
    }
    s.push('\n');
    let _ = writeln!(
        s,
        "unanswerable: {} questions, no gold, left out of the counts",
        row.unanswerable
    );
    let tiers: Vec<String> = row
        .routed_tiers
        .iter()
        .map(|(t, n)| format!("{t} {n}"))
        .collect();
    let _ = writeln!(
        s,
        "routed tier (KeywordRouter::default, all {} questions): {}",
        row.questions,
        tiers.join(", ")
    );
    for arm in &row.arms {
        let missed: Vec<&str> = results
            .iter()
            .filter(|m| m.kind != Kind::Unanswerable && !arm.shown_ids.contains(&m.id))
            .map(|m| m.id.as_str())
            .collect();
        let _ = writeln!(
            s,
            "not shown, {}: {}",
            arm.arm.label(),
            if missed.is_empty() {
                "none".to_string()
            } else {
                missed.join(" ")
            }
        );
    }
    for arm in &row.arms {
        if let Some(h) = &arm.hybrid {
            s.push_str(&hybrid_lines(arm.arm, h, row.questions));
        }
    }
    s
}

/// The hybrid arm's fallbacks, beside its numbers.
fn hybrid_lines(arm: Arm, h: &HybridAccount, questions: u32) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let name = arm.label();
    if h.fell_back.is_empty() {
        let _ = writeln!(
            s,
            "{name}: no fallback; every question's facts came through the hybrid path \
             ({questions} of {questions}, no fact without a vector)"
        );
        return s;
    }
    let listed: Vec<String> = h
        .fell_back
        .iter()
        .map(|f| {
            let why: Vec<&str> = f.why.iter().map(|w| w.label()).collect();
            format!("{} {}", f.id, why.join("+"))
        })
        .collect();
    let _ = writeln!(
        s,
        "* {name}: {} of {questions} questions fell back to the lexical list or could not be \
         shown not to, so the {name} column mixes hybrid and lexical: {}",
        h.fell_back.len(),
        listed.join(", ")
    );
    let _ = writeln!(
        s,
        "  {name}: pool facts without a vector: {}",
        h.pool_facts_without_vector
    );
    s
}

/// `12 ms` under a second, `1.25 s` from there.
fn duration_label(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        format!("{} ms", d.as_millis())
    } else {
        format!("{:.2} s", d.as_secs_f64())
    }
}

fn mean_and_max(times: &[Duration]) -> String {
    let max = times.iter().max().copied().unwrap_or_default();
    let n = u32::try_from(times.len()).unwrap_or(u32::MAX).max(1);
    let mean = times.iter().sum::<Duration>() / n;
    format!("mean {}, max {}", duration_label(mean), duration_label(max))
}

/// The time per question on each arm and the hybrid arm's whole run.
fn timing_lines(run: &Run, h: &HybridRun) -> String {
    let hybrid: Vec<Duration> = h.measured.iter().map(|m| m.elapsed).collect();
    format!(
        "time per question: routed {} · task {} · hybrid {}\n\
         hybrid run: {} in all, {} of it writing the pool's {} facts through the encoder \
         ({}-dim vectors)\n",
        mean_and_max(&run.routed_times),
        mean_and_max(&run.task_times),
        mean_and_max(&hybrid),
        duration_label(h.total),
        duration_label(h.pool_seed),
        h.pool_facts,
        h.dim
    )
}

/// Append-only, in run order, as `eval-ledger.json` is.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallLedger {
    #[serde(default)]
    rows: Vec<Row>,
}

impl RecallLedger {
    /// Missing file: an empty ledger. Unparsable file: an error the caller
    /// must not paper over, since overwriting it would lose every row.
    fn load(path: &Path) -> Result<RecallLedger, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RecallLedger::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let mut text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        text.push('\n');
        nsevolution::files::write_atomic(path, text.as_bytes()).map_err(|e| e.to_string())
    }
}

/// What moved since the previous row: per arm and kind the counts that
/// changed, the questions that became shown or stopped being shown, and the
/// routed tiers.
fn diff_lines(previous: Option<&Row>, current: &Row) -> String {
    use std::fmt::Write as _;
    let Some(prev) = previous else {
        return "  first row in this ledger, nothing to compare with.\n".to_string();
    };
    let mut s = String::new();
    if prev.fixture != current.fixture {
        let _ = writeln!(
            s,
            "  the fixture changed ({} -> {}): the counts are not like for like.",
            prev.fixture, current.fixture
        );
    }
    for arm in &current.arms {
        let Some(before) = prev.arms.iter().find(|a| a.arm == arm.arm) else {
            let _ = writeln!(
                s,
                "  arm {}: new, nothing to compare with.",
                arm.arm.label()
            );
            continue;
        };
        let name = arm.arm.label();
        for cell in &arm.kinds {
            let old = before.kinds.iter().find(|c| c.kind == cell.kind);
            if old != Some(cell) {
                let was = old
                    .map(|c| format!("{}/{}", c.shown, c.answerable))
                    .unwrap_or_else(|| "absent".to_string());
                let _ = writeln!(
                    s,
                    "  {name} · {}: {was} -> {}/{}",
                    cell.kind.label(),
                    cell.shown,
                    cell.answerable
                );
            }
        }
        for old in &before.kinds {
            if !arm.kinds.iter().any(|c| c.kind == old.kind) {
                let _ = writeln!(
                    s,
                    "  {name} · {}: {}/{} -> absent",
                    old.kind.label(),
                    old.shown,
                    old.answerable
                );
            }
        }
        let gained: Vec<&str> = arm
            .shown_ids
            .iter()
            .filter(|id| !before.shown_ids.contains(id))
            .map(QuestionId::as_str)
            .collect();
        let lost: Vec<&str> = before
            .shown_ids
            .iter()
            .filter(|id| !arm.shown_ids.contains(id))
            .map(QuestionId::as_str)
            .collect();
        if !gained.is_empty() {
            let _ = writeln!(s, "  {name}: now shown: {}", gained.join(" "));
        }
        if !lost.is_empty() {
            let _ = writeln!(s, "  {name}: no longer shown: {}", lost.join(" "));
        }
        if let (Some(was), Some(now)) = (&before.hybrid, &arm.hybrid) {
            if was.fell_back.len() != now.fell_back.len() {
                let _ = writeln!(
                    s,
                    "  {name}: questions that fell back: {} -> {}",
                    was.fell_back.len(),
                    now.fell_back.len()
                );
            }
            if was.encoder != now.encoder {
                let _ = writeln!(s, "  {name}: encoder {} -> {}", was.encoder, now.encoder);
            }
        }
    }
    for old in &prev.arms {
        if !current.arms.iter().any(|a| a.arm == old.arm) {
            let (shown, n) = old.totals();
            // No column of this output marks the old number, so the line
            // carries the mark and the count itself.
            let fell_back = match &old.hybrid {
                Some(h) if !h.fell_back.is_empty() => format!(
                    ", {} of {} questions fell back",
                    h.fell_back.len(),
                    prev.questions
                ),
                _ => String::new(),
            };
            let _ = writeln!(
                s,
                "  arm {}: no longer in the row (was {shown}/{n}{fell_back}).",
                column_head(old)
            );
        }
    }
    if prev.routed_tiers != current.routed_tiers {
        let fmt = |m: &BTreeMap<String, u32>| {
            m.iter()
                .map(|(t, n)| format!("{t} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = writeln!(
            s,
            "  routed tiers: {} -> {}",
            fmt(&prev.routed_tiers),
            fmt(&current.routed_tiers)
        );
    }
    if s.is_empty() {
        let totals: Vec<String> = current
            .arms
            .iter()
            .map(|a| {
                let (shown, n) = a.totals();
                format!("{} {shown}/{n}", a.arm.label())
            })
            .collect();
        let _ = writeln!(
            s,
            "  unchanged since the previous row: {}.",
            totals.join(", ")
        );
    }
    s
}

/// `ns-app eval-recall [--local | --remote[=voyage]] [<ledger-path>]`: runs
/// the shipped fixture, prints the table and the comparison with the previous
/// row, and appends a row.
///
/// Exits 0 whatever the coverage is: a measurement, not a gate. 2 when the
/// run could not be made at all, which with `--local` or `--remote` includes
/// a service that does not answer and an encoder call that fails mid-run;
/// then no number is printed and no row written. A ledger that cannot be read or
/// written is reported and does not change the exit code, as with
/// `eval-ledger.json`.
pub async fn run_cmd(args: &Args) -> i32 {
    run_cmd_with(args, SHIPPED_FIXTURE, &LocalConfig::shipped()).await
}

/// [`run_cmd`] on any fixture text and service address.
async fn run_cmd_with(args: &Args, fixture_text: &str, local: &LocalConfig) -> i32 {
    let mut hosted = None;
    let setup = match args.hybrid {
        HybridArm::Off => None,
        HybridArm::Remote(pair) => {
            let built = match remote_config(pair) {
                Ok(cfg) => remote_setup(&cfg).await,
                Err(e) => Err(e),
            };
            match built {
                Ok((setup, remote)) => {
                    println!(
                        "models: {} answering /v1/embeddings ({}, {}-dim) and /v1/rerank ({})",
                        setup.config.address(),
                        pair.embed_model(),
                        setup.dim,
                        pair.rerank_model()
                    );
                    hosted = Some(remote);
                    Some(setup)
                }
                Err(e) => {
                    eprintln!("eval-recall: {e}");
                    eprintln!(
                        "eval-recall: nothing was measured and no ledger row was written; \
                         without --remote the two lexical arms run with no request."
                    );
                    return 2;
                }
            }
        }
        HybridArm::Local => match local_setup(local).await {
            Ok(setup) => {
                println!(
                    "models: {} answering /embed ({}-dim) and /rerank",
                    local.models.base_url, setup.dim
                );
                Some(setup)
            }
            Err(e) => {
                eprintln!("eval-recall: {e}");
                eprintln!(
                    "eval-recall: nothing was measured and no ledger row was written; \
                     without --local the two lexical arms run with no service."
                );
                return 2;
            }
        },
    };
    let code = run_with(fixture_text, &args.ledger, setup.as_ref()).await;
    // Printed after a run that stopped half way too: the requests were made.
    if let Some(remote) = &hosted {
        print!("{}", spend_line(remote));
    }
    code
}

async fn run_with(fixture_text: &str, ledger_path: &Path, hybrid: Option<&HybridSetup>) -> i32 {
    let fixture = match parse_fixture(fixture_text) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("eval-recall: {e}");
            return 2;
        }
    };
    let run = match measure_run(&fixture, hybrid).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("eval-recall: {e}");
            if hybrid.is_some() {
                eprintln!("eval-recall: nothing was printed and no ledger row was written.");
            }
            return 2;
        }
    };
    let results = &run.results;
    let current = build_row_with(fixture_text, results, run.hybrid.as_ref(), nscore::now_ms());
    print!("{}", render(&current, results));
    if let Some(h) = &run.hybrid {
        print!("{}", timing_lines(&run, h));
    }
    println!(
        "ledger: {} · fixture {}",
        ledger_path.display(),
        current.fixture
    );
    match RecallLedger::load(ledger_path) {
        Ok(mut ledger) => {
            print!("{}", diff_lines(ledger.rows.last(), &current));
            ledger.rows.push(current);
            if let Err(e) = ledger.save(ledger_path) {
                eprintln!("eval-recall: the ledger was not written: {e}");
            }
        }
        Err(e) => {
            eprintln!(
                "eval-recall: {} did not parse ({e}).",
                ledger_path.display()
            );
            eprintln!(
                "eval-recall: this run was not recorded and the file is left as it is; \
                 move it aside to start a new ledger."
            );
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::{fold_diacritics, lexical_rank, query_tokens, stem_match, Activation, Fact};
    use nstestkit::split::fold_cs;

    const SMALL: &str = r#"
version = 1

[[distractor]]
key = "shop.returns.days"
value = "14"

[[question]]
id = "a"
lang = "cs"
kind = "direct"
facts = [{ key = "order.1.status", value = "odesláno 12. 3." }]
text = "Kdy jste odeslali objednávku 1?"
gold = ["order.1.status"]
answers = [["12. 3."]]

[[question]]
id = "b"
lang = "en"
kind = "unanswerable"
text = "What is my password?"
"#;

    fn refused(text: &str) -> FixtureError {
        match parse_fixture(text) {
            Ok(f) => panic!("accepted: {f:?}"),
            Err(e) => e,
        }
    }

    #[test]
    fn a_small_valid_fixture_parses() {
        let f = parse_fixture(SMALL).unwrap();
        assert_eq!(f.distractors.len(), 1);
        assert_eq!(f.questions.len(), 2);
        assert_eq!(f.questions[0].need, Need::Any);
        assert_eq!(f.questions[0].kind, Kind::Direct);
        assert_eq!(f.questions[1].lang, Lang::En);
        assert!(!f.questions[1].answerable());
    }

    #[test]
    fn refuses_a_duplicate_id() {
        let e = refused(&SMALL.replace("id = \"b\"", "id = \"a\""));
        assert!(
            matches!(e, FixtureError::DuplicateId(ref id) if id == "a"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_empty_text() {
        let e = refused(&SMALL.replace("text = \"What is my password?\"", "text = \"  \""));
        assert!(
            matches!(e, FixtureError::EmptyText(ref id) if id == "b"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_unanswerable_question_with_gold() {
        let e = refused(&SMALL.replace(
            "text = \"What is my password?\"",
            "text = \"What is my password?\"\ngold = [\"shop.returns.days\"]",
        ));
        assert!(
            matches!(e, FixtureError::UnanswerableWithGold(ref id) if id == "b"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_unanswerable_question_with_answers() {
        let e = refused(&SMALL.replace(
            "text = \"What is my password?\"",
            "text = \"What is my password?\"\nanswers = [[\"x\"]]",
        ));
        assert!(
            matches!(e, FixtureError::UnanswerableWithAnswers(ref id) if id == "b"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_answerable_question_without_gold() {
        let e = refused(&SMALL.replace("gold = [\"order.1.status\"]", "gold = []"));
        assert!(
            matches!(e, FixtureError::AnswerableWithoutGold(ref id) if id == "a"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_answerable_question_without_answers() {
        let e = refused(&SMALL.replace("answers = [[\"12. 3.\"]]", "answers = []"));
        assert!(
            matches!(e, FixtureError::AnswerableWithoutAnswers(ref id) if id == "a"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_empty_answer_group_or_blank_variant() {
        let e = refused(&SMALL.replace("answers = [[\"12. 3.\"]]", "answers = [[\"12. 3.\"], []]"));
        assert!(
            matches!(e, FixtureError::EmptyAnswer(ref id) if id == "a"),
            "{e}"
        );
        let e = refused(&SMALL.replace(
            "answers = [[\"12. 3.\"]]",
            "answers = [[\"12. 3.\", \" \"]]",
        ));
        assert!(
            matches!(e, FixtureError::EmptyAnswer(ref id) if id == "a"),
            "{e}"
        );
    }

    #[test]
    fn refuses_a_gold_key_no_seeded_fact_has() {
        let e =
            refused(&SMALL.replace("gold = [\"order.1.status\"]", "gold = [\"order.2.status\"]"));
        assert!(
            matches!(e, FixtureError::UnknownGoldKey { ref id, ref key } if id == "a" && key == "order.2.status"),
            "{e}"
        );
        // A gold key from the shared pool is a seeded fact.
        assert!(parse_fixture(&SMALL.replace(
            "gold = [\"order.1.status\"]",
            "gold = [\"shop.returns.days\"]"
        ))
        .is_ok());
    }

    #[test]
    fn refuses_a_pinned_gold_key() {
        let text = SMALL
            .replace("key = \"order.1.status\"", "key = \"user.order\"")
            .replace("gold = [\"order.1.status\"]", "gold = [\"user.order\"]");
        let e = refused(&text);
        assert!(
            matches!(e, FixtureError::PinnedGoldKey { ref key, .. } if key == "user.order"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_unknown_version() {
        let e = refused(&SMALL.replace("version = 1", "version = 2"));
        assert!(
            matches!(e, FixtureError::UnknownVersion { found: 2 }),
            "{e}"
        );
        // A version-2 file is refused as such even when its shape is new.
        let e = refused("version = 2\n[[probe]]\nx = 1\n");
        assert!(
            matches!(e, FixtureError::UnknownVersion { found: 2 }),
            "{e}"
        );
    }

    #[test]
    fn refuses_a_misspelt_field() {
        let e = refused(&SMALL.replace("answers = [[", "answer = [["));
        assert!(matches!(e, FixtureError::Parse(_)), "{e}");
    }

    fn shipped() -> Fixture {
        parse_fixture(SHIPPED_FIXTURE).unwrap()
    }

    fn count(f: &Fixture, kind: Kind, lang: Option<Lang>) -> usize {
        f.questions
            .iter()
            .filter(|q| q.kind == kind && lang.is_none_or(|l| q.lang == l))
            .count()
    }

    #[test]
    fn the_shipped_fixture_has_the_planned_counts() {
        let f = shipped();
        assert_eq!(f.version, 1);
        assert_eq!(f.questions.len(), 60);
        assert!(
            (280..=320).contains(&f.distractors.len()),
            "{}",
            f.distractors.len()
        );
        assert_eq!(
            f.questions.iter().filter(|q| q.lang == Lang::Cs).count(),
            48
        );
        assert_eq!(
            f.questions.iter().filter(|q| q.lang == Lang::En).count(),
            12
        );
        let planned = [
            (Kind::Direct, 15, 12, 3),
            (Kind::OtherWording, 12, 9, 3),
            (Kind::WordForm, 10, 8, 2),
            (Kind::NoDiacritics, 5, 5, 0),
            (Kind::TwoFacts, 10, 8, 2),
            (Kind::Unanswerable, 8, 6, 2),
        ];
        for (kind, all, cs, en) in planned {
            assert_eq!(count(&f, kind, None), all, "{kind:?}");
            assert_eq!(count(&f, kind, Some(Lang::Cs)), cs, "{kind:?} cs");
            assert_eq!(count(&f, kind, Some(Lang::En)), en, "{kind:?} en");
        }
    }

    #[test]
    fn the_shipped_fixture_keeps_its_shape() {
        let f = shipped();
        let pool: HashSet<&str> = f.distractors.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(pool.len(), f.distractors.len(), "duplicate pool key");
        for q in &f.questions {
            for fact in &q.facts {
                assert!(
                    !pool.contains(fact.key.as_str()),
                    "{}: {} is also in the pool",
                    q.id,
                    fact.key
                );
            }
            match q.kind {
                Kind::TwoFacts => {
                    assert_eq!(q.gold.len(), 2, "{}", q.id);
                    assert_eq!(q.need, Need::All, "{}", q.id);
                }
                Kind::Unanswerable => {}
                _ => {
                    assert_eq!(q.gold.len(), 1, "{}", q.id);
                    assert_eq!(q.need, Need::Any, "{}", q.id);
                }
            }
            assert!(q.prior.is_empty(), "{}", q.id);
        }
    }

    /// A reply that quotes a distractor must not pass the automatic check by
    /// accident, so no answer variant sits in any pool value.
    #[test]
    fn no_answer_variant_sits_in_a_distractor() {
        let f = shipped();
        for q in &f.questions {
            for v in q.answers.iter().flatten() {
                for d in &f.distractors {
                    assert!(
                        !fold_cs(&d.value).contains(&fold_cs(v)),
                        "{}: answer {v:?} is in distractor {}",
                        q.id,
                        d.key
                    );
                }
            }
        }
    }

    fn fact(key: &str, value: &str) -> Fact {
        Fact {
            key: key.to_string(),
            value: serde_json::Value::String(value.to_string()),
            ..Default::default()
        }
    }

    fn gold_facts(f: &Fixture, q: &Question) -> Vec<(String, String)> {
        f.seed_for(q)
            .filter(|s| q.gold.contains(&s.key))
            .map(|s| (s.key.clone(), s.value.clone()))
            .collect()
    }

    /// The engine's own fact ranking finds a gold fact for `text`.
    fn lexical_hit(gold: &[(String, String)], text: &str) -> bool {
        let facts: Vec<Fact> = gold.iter().map(|(k, v)| fact(k, v)).collect();
        !lexical_rank(&facts, text, facts.len(), Activation::off()).is_empty()
    }

    /// The same ranking with diacritics folded on both sides.
    fn folded_hit(gold: &[(String, String)], text: &str) -> bool {
        let folded: Vec<(String, String)> = gold
            .iter()
            .map(|(k, v)| (fold_diacritics(k), fold_diacritics(v)))
            .collect();
        lexical_hit(&folded, &fold_diacritics(text))
    }

    /// Some question token and some gold-fact token are forms of one word
    /// (`nscore::stem_match`, the engine's inflection rule).
    fn stem_link(gold: &[(String, String)], text: &str) -> bool {
        let asked = query_tokens(text);
        gold.iter().any(|(k, v)| {
            let hay = query_tokens(&format!("{} {}", k.replace(['.', '_', '-'], " "), v));
            asked.iter().any(|a| hay.iter().any(|h| stem_match(a, h)))
        })
    }

    /// A question token equal to a gold-fact token (key with `.` `_` `-` as
    /// spaces, plus value), stricter than the substring hit the ranking uses.
    fn shared_token(gold: &[(String, String)], text: &str) -> bool {
        let asked = query_tokens(text);
        gold.iter().any(|(k, v)| {
            let hay = query_tokens(&format!("{} {}", k.replace(['.', '_', '-'], " "), v));
            asked.iter().any(|a| hay.contains(a))
        })
    }

    fn has_diacritics(s: &str) -> bool {
        fold_diacritics(s) != s
    }

    #[test]
    fn each_kind_has_its_lexical_property() {
        let f = shipped();
        for q in &f.questions {
            let gold = gold_facts(&f, q);
            assert_eq!(gold.len(), q.gold.len(), "{}", q.id);
            let raw = lexical_hit(&gold, &q.text);
            let folded = folded_hit(&gold, &q.text);
            let stem = stem_link(&gold, &q.text);
            let why = format!(
                "{} {:?}: raw={raw} folded={folded} stem={stem}",
                q.id, q.kind
            );
            match q.kind {
                Kind::Direct => assert!(raw && shared_token(&gold, &q.text), "{why}"),
                Kind::WordForm => assert!(!raw && !folded && stem, "{why}"),
                Kind::OtherWording => assert!(!raw && !folded && !stem, "{why}"),
                Kind::NoDiacritics => {
                    assert!(!raw && folded, "{why}");
                    assert!(!has_diacritics(&q.text), "{why}");
                    assert!(gold.iter().any(|(_, v)| has_diacritics(v)), "{why}");
                }
                Kind::TwoFacts | Kind::Unanswerable => {}
            }
        }
    }

    // --- RQ-2: the coverage run ---------------------------------------------

    fn seed(key: &str, value: &str) -> SeedFact {
        SeedFact {
            key: key.into(),
            value: value.into(),
        }
    }

    fn question(id: &str, facts: Vec<SeedFact>, text: &str, gold: &[&str]) -> Question {
        Question {
            id: id.into(),
            lang: Lang::Cs,
            kind: Kind::Direct,
            facts,
            prior: vec![],
            text: text.into(),
            gold: gold.iter().map(|g| g.to_string()).collect(),
            need: Need::Any,
            answers: vec![vec!["x".into()]],
        }
    }

    /// The three-question fixture of the plan's acceptance. Built in code,
    /// not parsed: the loader rightly refuses the second question, whose gold
    /// key nothing seeds, and that is the case to prove.
    fn three_questions() -> Fixture {
        Fixture {
            version: FIXTURE_VERSION,
            distractors: vec![
                seed("shop.returns.days", "vrácení zboží do 14 dnů"),
                seed("shop.hours", "otevřeno po až pá 8 až 16"),
                seed("order.3900.status", "zrušeno zákazníkem"),
            ],
            questions: vec![
                // Repeats the fact's own words.
                question(
                    "own-words",
                    vec![seed("order.4100.status", "objednávka 4100 odeslána 2. 4.")],
                    "Kdy byla odeslána objednávka 4100?",
                    &["order.4100.status"],
                ),
                // About a fact that is not in the store.
                question(
                    "absent",
                    vec![],
                    "Kdy byla odeslána objednávka 7777?",
                    &["order.7777.status"],
                ),
                // A plain question: Chat to the keywords, Task when forced,
                // and with prior turns, so the question's own turn is read.
                Question {
                    prior: vec!["Dobrý den.".into(), "Mám dotaz.".into()],
                    ..question(
                        "plain",
                        vec![],
                        "Za kolik dnů můžu vrátit zboží?",
                        &["shop.returns.days"],
                    )
                },
            ],
        }
    }

    #[tokio::test]
    async fn three_questions_prove_the_mechanism() {
        let results = measure(&three_questions()).await.unwrap();
        assert_eq!(results.len(), 3);
        let by_id = |id: &str| results.iter().find(|m| m.id == id).unwrap();

        // The fact's own words: its key is in the manifest on both arms.
        let own = by_id("own-words");
        for probe in [&own.routed, &own.task] {
            assert!(
                probe.fact_keys.contains(&"order.4100.status".to_string()),
                "{probe:?}"
            );
            assert!(probe.model_calls >= 1);
        }
        assert!(own.shown(Arm::Routed) && own.shown(Arm::Task));

        // A fact that is not in the store: never in the manifest, never
        // shown, though other facts that share its words may be.
        let absent = by_id("absent");
        for probe in [&absent.routed, &absent.task] {
            assert!(
                !probe.fact_keys.contains(&"order.7777.status".to_string()),
                "{probe:?}"
            );
        }
        assert!(!absent.shown(Arm::Routed) && !absent.shown(Arm::Task));

        // The forced arm's manifest says Task on every question; the routed
        // arm records the tier the keywords gave the plain question.
        for m in &results {
            assert_eq!(m.task.tier, Some(Tier::Task), "{}", m.id);
        }
        let plain = by_id("plain");
        assert_eq!(plain.routed.tier, Some(Tier::Chat));
        // Two prior turns ran first; the gold is found by the question's own
        // words (`zboží`, `dnů`), and the prior turns' words share none.
        assert!(plain.shown(Arm::Task), "{:?}", plain.task);
        assert!(plain.shown(Arm::Routed), "{:?}", plain.routed);
    }

    #[test]
    fn need_all_wants_every_gold_key_and_no_gold_is_never_shown() {
        let probe = Probe {
            fact_keys: vec!["a".into(), "b".into()],
            tier: Some(Tier::Task),
            model_calls: 1,
        };
        let mut q = question("q", vec![], "t", &["a", "c"]);
        assert!(probe.shows(&q));
        q.need = Need::All;
        assert!(!probe.shows(&q));
        q.gold = vec!["a".into(), "b".into()];
        assert!(probe.shows(&q));
        q.gold.clear();
        assert!(!probe.shows(&q));
    }

    #[test]
    fn eval_recall_args_take_nothing_or_one_path_and_refuse_flags() {
        assert_eq!(
            parse_args(&[]).unwrap().ledger,
            PathBuf::from(DEFAULT_LEDGER)
        );
        assert_eq!(
            parse_args(&["x.json".into()]).unwrap().ledger,
            PathBuf::from("x.json")
        );
        assert!(parse_args(&["--live".into()]).is_err());
        assert!(parse_args(&["a.json".into(), "b.json".into()]).is_err());
    }

    #[test]
    fn the_fingerprint_ignores_line_ends_and_sees_content() {
        assert_eq!(fingerprint("a\r\nb\r\n"), fingerprint("a\nb\n"));
        assert_ne!(fingerprint("a\nb\n"), fingerprint("a\nc\n"));
        assert_eq!(fingerprint("").len(), 16);
    }

    fn measured(id: &str, kind: Kind, routed: bool, task: bool, tier: Tier) -> Measured {
        Measured {
            id: id.into(),
            kind,
            routed: Probe {
                fact_keys: vec![],
                tier: Some(tier),
                model_calls: 1,
            },
            task: Probe {
                fact_keys: vec![],
                tier: Some(Tier::Task),
                model_calls: 1,
            },
            shown_routed: routed,
            shown_task: task,
        }
    }

    #[test]
    fn the_row_counts_kinds_per_arm_and_routed_tiers() {
        let results = vec![
            measured("m1", Kind::Direct, true, true, Tier::Chat),
            measured("m2", Kind::Direct, false, true, Tier::Deep),
            measured("m3", Kind::WordForm, false, false, Tier::Chat),
            measured("m4", Kind::Unanswerable, false, false, Tier::Chat),
        ];
        let row = build_row("fixture", &results, 7);
        assert_eq!(row.questions, 4);
        assert_eq!(row.unanswerable, 1);
        assert_eq!(row.routed_tiers.get("chat"), Some(&3));
        assert_eq!(row.routed_tiers.get("deep"), Some(&1));
        let routed = &row.arms[0];
        assert_eq!(routed.arm, Arm::Routed);
        assert_eq!(
            routed.kinds[0],
            KindCell {
                kind: Kind::Direct,
                shown: 1,
                answerable: 2
            }
        );
        assert_eq!(routed.totals(), (1, 3));
        assert_eq!(row.arms[1].totals(), (2, 3));
        assert_eq!(row.arms[1].shown_ids, vec!["m1", "m2"]);
        let table = render(&row, &results);
        assert!(table.contains("unanswerable: 1 questions"), "{table}");
        assert!(table.contains("not shown, routed: m2 m3"), "{table}");
        assert!(table.contains("not shown, task: m3"), "{table}");
    }

    /// The ledger row round-trips through the file, a second row appends,
    /// and the comparison names what moved.
    #[test]
    fn a_ledger_row_round_trips_and_the_next_run_is_compared_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recall-ledger.json");
        let first = build_row(
            "fixture",
            &[
                measured("m1", Kind::Direct, true, true, Tier::Chat),
                measured("m2", Kind::WordForm, false, true, Tier::Chat),
            ],
            1,
        );
        let mut ledger = RecallLedger::load(&path).expect("a missing ledger is an empty one");
        assert_eq!(
            diff_lines(ledger.rows.last(), &first),
            "  first row in this ledger, nothing to compare with.\n"
        );
        ledger.rows.push(first.clone());
        ledger.save(&path).unwrap();
        let loaded = RecallLedger::load(&path).unwrap();
        assert_eq!(loaded.rows, vec![first.clone()]);

        // The same numbers again: said to be unchanged.
        let same = Row {
            at_ms: 2,
            ..first.clone()
        };
        assert_eq!(
            diff_lines(loaded.rows.last(), &same),
            "  unchanged since the previous row: routed 1/2, task 2/2.\n"
        );

        // m2 gained on the routed arm, and routed to Deep instead.
        let second = build_row(
            "fixture",
            &[
                measured("m1", Kind::Direct, true, true, Tier::Chat),
                measured("m2", Kind::WordForm, true, true, Tier::Deep),
            ],
            3,
        );
        let diff = diff_lines(loaded.rows.last(), &second);
        assert!(diff.contains("routed · word-form: 0/1 -> 1/1"), "{diff}");
        assert!(diff.contains("routed: now shown: m2"), "{diff}");
        assert!(
            diff.contains("routed tiers: chat 2 -> chat 1, deep 1"),
            "{diff}"
        );
        assert!(!diff.contains("task"), "{diff}");

        let mut ledger = loaded;
        ledger.rows.push(second);
        ledger.save(&path).unwrap();
        assert_eq!(RecallLedger::load(&path).unwrap().rows.len(), 2);

        // Another fixture is called out.
        let other = build_row("other fixture", &[], 4);
        assert!(diff_lines(Some(&first), &other).contains("the fixture changed"));
    }

    #[test]
    fn an_unparsable_ledger_is_an_error_not_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recall-ledger.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(RecallLedger::load(&path).is_err());
    }

    /// Another tool's JSON file (`evolution-ledger.json` is `{"entries": ..}`)
    /// must not read as an empty ledger, or the run would overwrite it.
    #[test]
    fn a_foreign_json_file_is_an_error_not_an_empty_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("evolution-ledger.json");
        std::fs::write(&path, r#"{"entries":{}}"#).unwrap();
        assert!(RecallLedger::load(&path).is_err());
    }

    /// A question whose prior turn's words hit the gold fact but whose own
    /// words do not: only the question's own turn is read, so not shown.
    #[tokio::test]
    async fn a_prior_turn_does_not_show_the_gold() {
        let gold = ("warranty.period", "dva roky");
        let prior = "Jaké je warranty period?";
        let text = "Kolik to bude stát?";
        let pair = [(gold.0.to_string(), gold.1.to_string())];
        // The premise: the engine's own ranking hits on the prior, not on the
        // question.
        assert!(lexical_hit(&pair, prior));
        assert!(!lexical_hit(&pair, text));
        let mut fixture = three_questions();
        fixture.questions = vec![Question {
            prior: vec![prior.into()],
            ..question("prior-only", vec![seed(gold.0, gold.1)], text, &[gold.0])
        }];
        let results = measure(&fixture).await.unwrap();
        let m = &results[0];
        assert!(!m.shown(Arm::Routed), "{:?}", m.routed);
        assert!(!m.shown(Arm::Task), "{:?}", m.task);
        assert!(!m.routed.fact_keys.contains(&gold.0.to_string()));
        assert!(!m.task.fact_keys.contains(&gold.0.to_string()));
    }

    /// The eval builds its engine from `EngineConfig::default()` and
    /// `KeywordRouter::default()`; the shipped app builds from the config
    /// section defaults (`factory.rs`, `models.rs`). Equal today; this keeps
    /// the measurement about the product.
    #[test]
    fn the_eval_engine_matches_the_shipped_defaults() {
        use crate::config::{MemorySection, RecallSection, RouterSection};
        let mem = MemorySection::default();
        for eval in [EngineConfig::default(), engine_config(Arm::Routed)] {
            assert_eq!(eval.facts_in_context, mem.facts_in_context);
            assert_eq!(eval.relevant_max, mem.relevant_max);
            assert_eq!(eval.pinned_prefixes, mem.pinned_prefixes);
            assert_eq!(eval.pinned_max, mem.pinned_max);
            assert_eq!(eval.activation_weight, mem.activation_weight);
            assert_eq!(
                eval.activation_half_life_days,
                mem.activation_half_life_days
            );
            assert_eq!(eval.recall_top_k, mem.recall_top_k);
            // The module doc: the Deep tier's pre-emptive recall holds no
            // more than the facts block's relevant slice already does.
            assert!(eval.recall_top_k <= eval.relevant_max);
        }
        assert!(!RecallSection::default().hybrid);
        assert!(!engine_config(Arm::Routed).recall_hybrid);
        assert!(!EngineConfig::default().recall_hybrid);

        let shipped_router = RouterSection::default().router();
        let eval_router = KeywordRouter::default();
        assert_eq!(shipped_router.recall_cues, eval_router.recall_cues);
        assert_eq!(shipped_router.task_cues, eval_router.task_cues);
        assert_eq!(shipped_router.chat_tools, eval_router.chat_tools);
        assert_eq!(
            format!("{:?}", shipped_router.depth),
            format!("{:?}", eval_router.depth)
        );
        let tier = |r: &KeywordRouter, text: &str| {
            r.route(&nsengine::router::RouteInput {
                user_text: text,
                pending_confirmation: false,
                previous_turn_used_tools: false,
                tool_names: &[],
            })
            .tier
        };
        for q in &shipped().questions {
            assert_eq!(
                tier(&shipped_router, &q.text),
                tier(&eval_router, &q.text),
                "{}",
                q.id
            );
        }

        // RQ-3: the hybrid arm is the app with `[models] enabled` and
        // `[recall] hybrid` on and every other value the config default,
        // its store tuned by `models::recall_tuning` and its encoder the one
        // `models::encoder` builds.
        use crate::config::ModelsSection;
        let local = LocalConfig::shipped();
        assert_eq!(
            local.models,
            ModelsSection {
                enabled: true,
                ..ModelsSection::default()
            }
        );
        assert_eq!(
            local.recall,
            RecallSection {
                hybrid: true,
                ..RecallSection::default()
            }
        );
        assert_eq!(local.models.base_url, "http://127.0.0.1:7374");
        assert_eq!(local.models.timeout_ms, 2000);
        let tuning = crate::models::recall_tuning(&local.recall);
        let store_default = nsmemory_sqlite::Recall::default();
        assert_eq!(tuning.coarse_k, store_default.coarse_k);
        assert_eq!(tuning.rerank_budget_ms, store_default.rerank_budget_ms);
        assert_eq!(tuning.rerank_budget_ms, 800);
        let enc = crate::models::encoder(&local.models, &local.recall)
            .expect("an encoder with [models] enabled");
        assert_eq!(enc.model(), local.recall.embed_model);
        let hybrid = engine_config(Arm::Hybrid);
        assert_eq!(hybrid.recall_hybrid, local.recall.hybrid);
        assert!(hybrid.recall_hybrid);
        assert_eq!(hybrid.facts_in_context, mem.facts_in_context);
        assert_eq!(hybrid.relevant_max, mem.relevant_max);
        assert_eq!(hybrid.pinned_prefixes, mem.pinned_prefixes);
        assert_eq!(hybrid.pinned_max, mem.pinned_max);
        assert_eq!(hybrid.activation_weight, mem.activation_weight);
        assert_eq!(
            hybrid.activation_half_life_days,
            mem.activation_half_life_days
        );
        assert_eq!(hybrid.recall_top_k, mem.recall_top_k);
        assert!(!hybrid.reply_regenerate);
        let forced = Arm::Hybrid.router().route(&nsengine::router::RouteInput {
            user_text: "Dobrý den.",
            pending_confirmation: false,
            previous_turn_used_tools: false,
            tool_names: &[],
        });
        assert_eq!(forced.tier, Tier::Task);
    }

    /// The ledger JSON is today's format: the enums serialize to the labels,
    /// and the ids to bare strings.
    #[test]
    fn a_ledger_row_serializes_to_the_known_json() {
        let row = Row {
            at_ms: 5,
            fixture: "f".into(),
            questions: 2,
            unanswerable: 1,
            arms: vec![ArmRow {
                arm: Arm::Routed,
                kinds: vec![
                    KindCell {
                        kind: Kind::OtherWording,
                        shown: 1,
                        answerable: 2,
                    },
                    KindCell {
                        kind: Kind::NoDiacritics,
                        shown: 0,
                        answerable: 1,
                    },
                ],
                shown_ids: vec!["m1".into()],
                hybrid: None,
            }],
            routed_tiers: BTreeMap::from([("chat".to_string(), 2)]),
        };
        let expected = r#"{"at_ms":5,"fixture":"f","questions":2,"unanswerable":1,"arms":[{"arm":"routed","kinds":[{"kind":"other-wording","shown":1,"answerable":2},{"kind":"no-diacritics","shown":0,"answerable":1}],"shown_ids":["m1"]}],"routed_tiers":{"chat":2}}"#;
        assert_eq!(serde_json::to_string(&row).unwrap(), expected);
        assert_eq!(serde_json::from_str::<Row>(expected).unwrap(), row);
        // Every label is the serialized name.
        for kind in Kind::ANSWERABLE {
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                format!("\"{}\"", kind.label())
            );
        }
        for arm in Arm::ALL {
            assert_eq!(
                serde_json::to_string(&arm).unwrap(),
                format!("\"{}\"", arm.label())
            );
        }
    }

    /// An arm, or a kind within an arm, the previous row had and this one
    /// lacks is reported, not silently dropped.
    #[test]
    fn the_diff_names_what_disappeared() {
        let results = [
            measured("m1", Kind::Direct, true, true, Tier::Chat),
            measured("m2", Kind::WordForm, false, true, Tier::Chat),
        ];
        let prev = build_row("f", &results, 1);
        let mut current = prev.clone();
        current.arms.remove(1);
        current.arms[0].kinds.retain(|c| c.kind != Kind::WordForm);
        let diff = diff_lines(Some(&prev), &current);
        assert!(diff.contains("routed · word-form: 0/1 -> absent"), "{diff}");
        assert!(
            diff.contains("arm task: no longer in the row (was 2/2)."),
            "{diff}"
        );
        assert!(!diff.contains("unchanged"), "{diff}");
    }

    // RQ-3: the hybrid arm, with no service.

    fn args(a: &[&str]) -> Result<Args, String> {
        parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn local_is_taken_once_beside_a_path_in_either_order() {
        let local = |ledger: &str| Args {
            ledger: PathBuf::from(ledger),
            hybrid: HybridArm::Local,
        };
        assert_eq!(args(&["--local"]).unwrap(), local(DEFAULT_LEDGER));
        assert_eq!(args(&["--local", "x.json"]).unwrap(), local("x.json"));
        assert_eq!(args(&["x.json", "--local"]).unwrap(), local("x.json"));
        assert_eq!(args(&[]).unwrap().hybrid, HybridArm::Off);
        assert_eq!(args(&["x.json"]).unwrap().hybrid, HybridArm::Off);
        assert!(args(&["--local", "--local"]).is_err());
        assert!(args(&["--local", "--live"]).is_err());
        assert!(args(&["--live", "--local"]).is_err());
        assert!(args(&["--local", "a.json", "b.json"]).is_err());
        assert!(args(&["--local", "-x"]).is_err());
    }

    /// Words of one group embed to one axis, so a paraphrase lands on its
    /// fact where the lexical ranking finds nothing; rerank orders by the
    /// same vectors.
    const GROUPS: [&[&str]; 2] = [&["balík", "doruč", "zásilk"], &["vrác", "vrátit"]];

    fn fake_vector(text: &str) -> Vec<f32> {
        let t = text.to_lowercase();
        let mut v: Vec<f32> = GROUPS
            .iter()
            .map(|g| {
                if g.iter().any(|w| t.contains(w)) {
                    1.0
                } else {
                    0.0
                }
            })
            .collect();
        v.push(0.1);
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter().map(|x| x / norm).collect()
    }

    #[derive(Debug, Clone, Copy)]
    enum FakeMode {
        Working,
        /// `/rerank` answers after this many milliseconds.
        SlowRerank(u64),
        /// Every query embed is refused; passages are embedded.
        FailingQueries,
        /// A passage containing this gets an empty vector.
        NoVectorFor(&'static str),
    }

    struct FakeEncoder(FakeMode);

    #[async_trait::async_trait]
    impl TextEncoder for FakeEncoder {
        fn model(&self) -> &str {
            "fake"
        }

        async fn embed(
            &self,
            texts: &[String],
            kind: &str,
        ) -> Result<Vec<Vec<f32>>, nscore::StoreError> {
            match self.0 {
                FakeMode::FailingQueries if kind == "query" => {
                    Err(nscore::StoreError::Io("fake: refused".into()))
                }
                FakeMode::NoVectorFor(w) if kind == "passage" => Ok(texts
                    .iter()
                    .map(|t| {
                        if t.contains(w) {
                            vec![]
                        } else {
                            fake_vector(t)
                        }
                    })
                    .collect()),
                _ => Ok(texts.iter().map(|t| fake_vector(t)).collect()),
            }
        }

        async fn rerank(
            &self,
            query: &str,
            docs: &[String],
            k: usize,
        ) -> Result<Vec<(usize, f32)>, nscore::StoreError> {
            if let FakeMode::SlowRerank(ms) = self.0 {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            let q = fake_vector(query);
            let mut scored: Vec<(usize, f32)> = docs
                .iter()
                .enumerate()
                .map(|(i, d)| (i, nscore::cosine(&q, &fake_vector(d)).unwrap_or(0.0)))
                .collect();
            scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            scored.truncate(k);
            Ok(scored)
        }
    }

    fn fake_setup(mode: FakeMode, config: LocalConfig) -> HybridSetup {
        HybridSetup {
            encoder: Arc::new(FakeEncoder(mode)),
            config,
            dim: 3,
        }
    }

    /// The three questions and one paraphrase the lexical ranking misses:
    /// none of `kdy`, `dorazí`, `můj`, `balík` is in any fact.
    fn with_paraphrase() -> Fixture {
        let mut f = three_questions();
        f.questions.push(question(
            "paraphrase",
            vec![seed("order.5.delivery", "doručení ve čtvrtek")],
            "Kdy dorazí můj balík?",
            &["order.5.delivery"],
        ));
        f
    }

    fn hybrid_of<'a>(h: &'a HybridRun, id: &str) -> &'a HybridMeasured {
        h.measured.iter().find(|m| m.id == id).unwrap()
    }

    /// A working encoder: no fallback, no fact without a vector, every turn
    /// on Task, and the paraphrase found by the hybrid arm alone, so the
    /// hybrid column is the hybrid path and not the lexical one renamed.
    #[tokio::test]
    async fn a_working_encoder_gives_a_clean_hybrid_arm() {
        let setup = HybridSetup::checked(
            Arc::new(FakeEncoder(FakeMode::Working)),
            LocalConfig::shipped(),
        )
        .await
        .unwrap();
        assert_eq!(setup.dim, 3);
        let run = measure_run(&with_paraphrase(), Some(&setup)).await.unwrap();
        let h = run.hybrid.as_ref().unwrap();
        assert_eq!(h.measured.len(), 4);
        assert_eq!(h.pool_facts, 3);
        assert_eq!(h.pool_facts_without_vector, 0);
        for m in &h.measured {
            assert!(m.fallbacks.is_empty(), "{}: {:?}", m.id, m.fallbacks);
            assert_eq!(m.facts_without_vector, 0, "{}", m.id);
            assert_eq!(m.probe.tier, Some(Tier::Task), "{}", m.id);
        }
        assert!(hybrid_of(h, "paraphrase").shown);
        assert!(hybrid_of(h, "own-words").shown);
        assert!(!hybrid_of(h, "absent").shown);
        let lexical = run.results.iter().find(|m| m.id == "paraphrase").unwrap();
        assert!(!lexical.shown(Arm::Task) && !lexical.shown(Arm::Routed));
        assert_eq!(run.routed_times.len(), 4);
        assert_eq!(run.task_times.len(), 4);

        let row = build_row_with("f", &run.results, Some(h), 1);
        assert_eq!(row.arms.len(), 3);
        assert_eq!(row.arms[2].arm, Arm::Hybrid);
        let account = row.arms[2].hybrid.as_ref().unwrap();
        assert!(account.fell_back.is_empty());
        assert_eq!(account.encoder, "fake");
        assert!(row.arms[..2].iter().all(|a| a.hybrid.is_none()));
        let table = render(&row, &run.results);
        assert!(table.contains("    hybrid\n"), "{table}");
        assert!(table.contains("hybrid: no fallback"), "{table}");
        assert!(table.contains("not shown, hybrid: absent"), "{table}");
        assert!(table.contains("rerank budget 800 ms"), "{table}");
        let times = timing_lines(&run, h);
        assert!(
            times.starts_with("time per question: routed mean "),
            "{times}"
        );
        assert!(times.contains(" · hybrid mean "), "{times}");
        assert!(times.contains("hybrid run: "), "{times}");
    }

    /// A normal question turn on the hybrid arm, through the fake encoder,
    /// sends exactly [`SEARCHES_PER_TURN`] queries to `/embed`, each with its
    /// `/rerank`. An engine change that adds or drops a fact search fails
    /// here instead of flagging every question `missed-search`.
    #[tokio::test]
    async fn a_hybrid_turn_makes_the_expected_searches() {
        let fixture = with_paraphrase();
        let q = fixture
            .questions
            .iter()
            .find(|q| q.id == "paraphrase")
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let observed = Arc::new(Observed::new(Arc::new(FakeEncoder(FakeMode::Working))));
        let encoder: Arc<dyn TextEncoder> = observed.clone();
        let store = Arc::new(
            hybrid_store(
                &dir.path().join("turn.sqlite"),
                encoder,
                &LocalConfig::shipped(),
            )
            .unwrap(),
        );
        let session = SessionId(SESSION.into());
        let scope = (EngineConfig::default().scope_for)(&session);
        let at = Timestamp(nscore::now_ms());
        for seed in fixture.distractors.iter().chain(&q.facts) {
            store.put_fact(seed_fact(seed, &scope, at)).await.unwrap();
        }
        let mark = observed.mark();
        turn(&store, Arm::Hybrid, &session, &q.id, &q.text)
            .await
            .unwrap();
        let calls = observed.since(mark);
        let ops: Vec<Op> = calls.iter().map(|c| c.op).collect();
        let queries = ops.iter().filter(|op| **op == Op::EmbedQuery).count();
        let reranks = ops.iter().filter(|op| **op == Op::Rerank).count();
        assert_eq!(queries, SEARCHES_PER_TURN, "{ops:?}");
        assert_eq!(reranks, SEARCHES_PER_TURN, "{ops:?}");
        assert_eq!(missed_search(&calls), None);
    }

    /// A turn whose calls show one search fewer than the turn makes is
    /// reported, though the search that was seen is clean: the case of a
    /// store read error on the emitter's search and a clean reply search.
    #[test]
    fn a_turn_with_a_search_missing_is_reported() {
        let t0 = Instant::now();
        let embed = |a, b| call(Op::EmbedQuery, a, b, Answer::Vectors { empty: 0 }, t0);
        let ranked = |a, b| {
            call(
                Op::Rerank,
                a,
                b,
                Answer::Ranked {
                    len: 3,
                    in_range: true,
                },
                t0,
            )
        };
        let one = [embed(10, 20), ranked(20, 30)];
        assert_eq!(
            classify(
                &one,
                (t0, t0 + Duration::from_millis(40)),
                Duration::from_millis(800),
                0
            ),
            vec![]
        );
        assert_eq!(SEARCHES_PER_TURN, 2);
        assert_eq!(missed_search(&one), Some(Fallback::MissedSearch));
        let two = [embed(10, 20), ranked(20, 30), embed(40, 50), ranked(50, 60)];
        assert_eq!(missed_search(&two), None);
        // None at all is classify's `no-search`, not a second label.
        assert_eq!(missed_search(&[]), None);
        assert_eq!(Fallback::MissedSearch.label(), "missed-search");
        assert_eq!(
            serde_json::to_string(&Fallback::MissedSearch).unwrap(),
            "\"missed-search\""
        );
    }

    /// A rerank past the budget: the store returns the lexical list, the
    /// run counts every question as fallen back, and the table says so
    /// beside the column. The paraphrase is then not shown, which is the
    /// store's own fallback seen from outside.
    #[tokio::test]
    async fn a_slow_rerank_is_a_counted_fallback() {
        let shipped = LocalConfig::shipped();
        let config = LocalConfig {
            recall: RecallSection {
                rerank_budget_ms: 50,
                ..shipped.recall.clone()
            },
            ..shipped
        };
        let setup = fake_setup(FakeMode::SlowRerank(150), config);
        let run = measure_run(&with_paraphrase(), Some(&setup)).await.unwrap();
        let h = run.hybrid.as_ref().unwrap();
        for m in &h.measured {
            assert!(
                m.fallbacks.contains(&Fallback::OverBudget),
                "{}: {:?}",
                m.id,
                m.fallbacks
            );
        }
        assert!(!hybrid_of(h, "paraphrase").shown);
        let row = build_row_with("f", &run.results, Some(h), 1);
        let account = row.arms[2].hybrid.as_ref().unwrap();
        assert_eq!(account.fell_back.len(), 4);
        let table = render(&row, &run.results);
        assert!(table.contains("   hybrid*\n"), "{table}");
        assert!(
            table.contains("* hybrid: 4 of 4 questions fell back"),
            "{table}"
        );
        assert!(table.contains("paraphrase over-budget"), "{table}");
        assert!(!table.contains("no fallback"), "{table}");
    }

    /// A refused query embed stops the run: no hybrid numbers, and through
    /// the command no ledger file.
    #[tokio::test]
    async fn a_failing_encoder_stops_the_run_and_writes_no_row() {
        let setup = fake_setup(FakeMode::FailingQueries, LocalConfig::shipped());
        let err = measure_run(&with_paraphrase(), Some(&setup))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, RunError::Encoder { message, .. } if message.contains("fake: refused")),
            "{err}"
        );
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("recall-ledger.json");
        assert_eq!(run_with(SMALL, &ledger, Some(&setup)).await, 2);
        assert!(!ledger.exists());
        // The check before the first question refuses it too.
        assert!(HybridSetup::checked(
            Arc::new(FakeEncoder(FakeMode::FailingQueries)),
            LocalConfig::shipped()
        )
        .await
        .is_err());
    }

    /// One fact the encoder gives no vector: counted exactly, in the pool
    /// and on every question. With none at all, the store goes lexical
    /// before dialling, and that is counted too.
    #[tokio::test]
    async fn facts_without_a_vector_are_counted() {
        let setup = fake_setup(FakeMode::NoVectorFor("zrušeno"), LocalConfig::shipped());
        let run = measure_run(&with_paraphrase(), Some(&setup)).await.unwrap();
        let h = run.hybrid.as_ref().unwrap();
        assert_eq!(h.pool_facts_without_vector, 1);
        for m in &h.measured {
            assert_eq!(m.facts_without_vector, 1, "{}", m.id);
            assert_eq!(m.fallbacks, vec![Fallback::FactsWithoutVector], "{}", m.id);
        }

        let setup = fake_setup(FakeMode::NoVectorFor(""), LocalConfig::shipped());
        let run = measure_run(&with_paraphrase(), Some(&setup)).await.unwrap();
        let h = run.hybrid.as_ref().unwrap();
        assert_eq!(h.pool_facts_without_vector, 3);
        assert_eq!(hybrid_of(h, "paraphrase").facts_without_vector, 4);
        for m in &h.measured {
            assert!(
                m.fallbacks.contains(&Fallback::NoSearch),
                "{}: {:?}",
                m.id,
                m.fallbacks
            );
            assert!(m.fallbacks.contains(&Fallback::FactsWithoutVector));
        }
        assert!(!hybrid_of(h, "paraphrase").shown);
    }

    fn call(op: Op, from_ms: u64, to_ms: u64, answer: Answer, t0: Instant) -> Call {
        Call {
            op,
            start: t0 + Duration::from_millis(from_ms),
            end: t0 + Duration::from_millis(to_ms),
            answer,
        }
    }

    #[test]
    fn classify_names_each_fallback() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let budget = Duration::from_millis(800);
        let embed = |a, b| call(Op::EmbedQuery, a, b, Answer::Vectors { empty: 0 }, t0);
        let ranked =
            |a, b, len, in_range| call(Op::Rerank, a, b, Answer::Ranked { len, in_range }, t0);
        let clean = [embed(10, 20), ranked(20, 300, 3, true)];
        assert_eq!(classify(&clean, (t0, at(400)), budget, 0), vec![]);
        // The window runs from the turn's start to its end: over the budget.
        assert_eq!(
            classify(&clean, (t0, at(900)), budget, 0),
            vec![Fallback::OverBudget]
        );
        // Two searches; only the second runs long.
        let two = [
            embed(10, 20),
            ranked(20, 100, 3, true),
            embed(120, 130),
            ranked(130, 1000, 3, true),
        ];
        assert_eq!(
            classify(&two, (t0, at(1010)), budget, 0),
            vec![Fallback::OverBudget]
        );
        assert_eq!(
            classify(&[embed(10, 20)], (t0, at(30)), budget, 0),
            vec![Fallback::StoppedAfterEmbed]
        );
        assert_eq!(
            classify(&[], (t0, at(30)), budget, 0),
            vec![Fallback::NoSearch]
        );
        assert_eq!(
            classify(
                &[embed(10, 20), ranked(20, 30, 0, true)],
                (t0, at(40)),
                budget,
                0
            ),
            vec![Fallback::RerankUnusable]
        );
        assert_eq!(
            classify(
                &[embed(10, 20), ranked(20, 30, 2, false)],
                (t0, at(40)),
                budget,
                0
            ),
            vec![Fallback::RerankUnusable]
        );
        let failed = call(Op::EmbedQuery, 10, 20, Answer::Failed("x".into()), t0);
        assert_eq!(
            classify(&[failed], (t0, at(40)), budget, 0),
            vec![Fallback::EncoderFailed]
        );
        assert_eq!(
            classify(&[ranked(10, 20, 2, true)], (t0, at(40)), budget, 0),
            vec![Fallback::NoSearch, Fallback::Unexpected]
        );
        assert_eq!(
            classify(
                &[embed(10, 30), ranked(20, 40, 2, true)],
                (t0, at(50)),
                budget,
                0
            ),
            vec![Fallback::Unexpected]
        );
        assert_eq!(
            classify(&clean, (t0, at(400)), budget, 2),
            vec![Fallback::FactsWithoutVector]
        );
    }

    /// The window opens at the turn's start (or the end of the call before
    /// the embed), not at the embed's own start: the store's clock runs
    /// through its reads before it dials. 150 ms of store work, a 300 ms
    /// embed and a 400 ms rerank are 850 ms against an 800 ms budget.
    #[test]
    fn the_budget_window_opens_before_the_embed() {
        let t0 = Instant::now();
        let budget = Duration::from_millis(800);
        let calls = [
            call(Op::EmbedQuery, 150, 450, Answer::Vectors { empty: 0 }, t0),
            call(
                Op::Rerank,
                450,
                850,
                Answer::Ranked {
                    len: 3,
                    in_range: true,
                },
                t0,
            ),
        ];
        assert_eq!(
            classify(&calls, (t0, t0 + Duration::from_millis(850)), budget, 0),
            vec![Fallback::OverBudget]
        );
        // After a passage embed the window opens at that call's end.
        let after_passage = [
            call(Op::EmbedPassage, 0, 100, Answer::Vectors { empty: 0 }, t0),
            calls[0].clone(),
            calls[1].clone(),
        ];
        assert_eq!(
            classify(
                &after_passage,
                (t0, t0 + Duration::from_millis(850)),
                budget,
                0
            ),
            vec![]
        );
    }

    /// `--local` with nothing listening: refused before any question, exit
    /// 2, no ledger created and an existing one left byte for byte.
    #[tokio::test]
    async fn local_without_a_service_refuses_and_writes_no_ledger() {
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let mut local = LocalConfig::shipped();
        local.models.base_url = format!("http://127.0.0.1:{port}");
        let refused = local_setup(&local).await.err().unwrap();
        assert!(
            refused.contains("nothing answered its /health"),
            "{refused}"
        );
        assert!(refused.contains(&local.models.base_url), "{refused}");

        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("recall-ledger.json");
        let a = Args {
            ledger: ledger.clone(),
            hybrid: HybridArm::Local,
        };
        assert_eq!(run_cmd_with(&a, SMALL, &local).await, 2);
        assert!(!ledger.exists());
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
        let before = "{\"rows\":[]}\n";
        std::fs::write(&ledger, before).unwrap();
        assert_eq!(run_cmd_with(&a, SMALL, &local).await, 2);
        assert_eq!(std::fs::read_to_string(&ledger).unwrap(), before);
    }

    /// A three-arm row round-trips; a row of the two lexical arms (the
    /// RQ-2 format) still parses; the comparison names an arm that is new
    /// and one that went, and a change in the fallback count.
    #[test]
    fn a_three_arm_row_round_trips_and_compares_with_a_two_arm_one() {
        let results = [
            measured("m1", Kind::Direct, true, true, Tier::Chat),
            measured("m2", Kind::WordForm, false, false, Tier::Chat),
        ];
        let probe = Probe {
            fact_keys: vec![],
            tier: Some(Tier::Task),
            model_calls: 1,
        };
        let hm = |id: &str, kind, shown, fallbacks: Vec<Fallback>| HybridMeasured {
            id: id.into(),
            kind,
            probe: probe.clone(),
            shown,
            fallbacks,
            facts_without_vector: 0,
            elapsed: Duration::from_millis(5),
        };
        let mut h = HybridRun {
            measured: vec![
                hm("m1", Kind::Direct, true, vec![]),
                hm("m2", Kind::WordForm, true, vec![]),
            ],
            encoder: "bge-m3".into(),
            base_url: "http://127.0.0.1:7374".into(),
            dim: 1024,
            rerank_budget_ms: 800,
            pool_facts: 3,
            pool_facts_without_vector: 0,
            pool_seed: Duration::from_millis(1),
            total: Duration::from_millis(12),
        };
        let two = build_row("f", &results, 1);
        let three = build_row_with("f", &results, Some(&h), 2);
        assert_eq!(three.arms[2].totals(), (2, 2));
        assert_eq!(three.arms[2].shown_ids, vec!["m1", "m2"]);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recall-ledger.json");
        let ledger = RecallLedger {
            rows: vec![two.clone(), three.clone()],
        };
        ledger.save(&path).unwrap();
        assert_eq!(RecallLedger::load(&path).unwrap(), ledger);
        // The lexical arms are written as RQ-2 wrote them.
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("\"hybrid\":").count(), 1, "{text}");

        let diff = diff_lines(Some(&two), &three);
        assert!(
            diff.contains("arm hybrid: new, nothing to compare with."),
            "{diff}"
        );
        assert!(!diff.contains("unchanged"), "{diff}");
        let diff = diff_lines(Some(&three), &two);
        assert!(
            diff.contains("arm hybrid: no longer in the row (was 2/2)."),
            "{diff}"
        );
        assert_eq!(
            diff_lines(
                Some(&three),
                &Row {
                    at_ms: 3,
                    ..three.clone()
                }
            ),
            "  unchanged since the previous row: routed 1/2, task 1/2, hybrid 2/2.\n"
        );
        h.measured[1] = hm("m2", Kind::WordForm, false, vec![Fallback::OverBudget]);
        let fell = build_row_with("f", &results, Some(&h), 4);
        let diff = diff_lines(Some(&three), &fell);
        assert!(
            diff.contains("hybrid: questions that fell back: 0 -> 1"),
            "{diff}"
        );
        assert!(diff.contains("hybrid: no longer shown: m2"), "{diff}");
    }

    /// A hybrid arm that fell back and is gone from the next row: its old
    /// count carries the mark and the fallback count, as no column of the
    /// new output marks it. Back to a clean hybrid arm, the fallback line
    /// stands beside the old counts.
    #[test]
    fn a_gone_hybrid_arm_that_fell_back_is_marked() {
        let results = [
            measured("m1", Kind::Direct, true, true, Tier::Chat),
            measured("m2", Kind::WordForm, false, false, Tier::Chat),
        ];
        let hm = |id: &str, kind, shown, fallbacks: Vec<Fallback>| HybridMeasured {
            id: id.into(),
            kind,
            probe: Probe {
                fact_keys: vec![],
                tier: Some(Tier::Task),
                model_calls: 1,
            },
            shown,
            fallbacks,
            facts_without_vector: 0,
            elapsed: Duration::from_millis(5),
        };
        let mut h = HybridRun {
            measured: vec![
                hm("m1", Kind::Direct, true, vec![]),
                hm("m2", Kind::WordForm, false, vec![Fallback::MissedSearch]),
            ],
            encoder: "bge-m3".into(),
            base_url: "http://127.0.0.1:7374".into(),
            dim: 1024,
            rerank_budget_ms: 800,
            pool_facts: 3,
            pool_facts_without_vector: 0,
            pool_seed: Duration::from_millis(1),
            total: Duration::from_millis(12),
        };
        let fell = build_row_with("f", &results, Some(&h), 1);
        let two = build_row("f", &results, 2);
        assert_eq!(
            diff_lines(Some(&fell), &two),
            "  arm hybrid*: no longer in the row (was 1/2, 1 of 2 questions fell back).\n"
        );
        h.measured[1] = hm("m2", Kind::WordForm, true, vec![]);
        let clean = build_row_with("f", &results, Some(&h), 3);
        let diff = diff_lines(Some(&fell), &clean);
        assert!(
            diff.contains("hybrid: questions that fell back: 1 -> 0"),
            "{diff}"
        );
        assert!(diff.contains("hybrid · word-form: 0/1 -> 1/1"), "{diff}");
    }

    /// The three arms against the real service, on the small fixture.
    #[tokio::test]
    #[ignore = "needs nsmodels serve on 127.0.0.1:7374"]
    async fn the_three_arms_run_against_the_real_service() {
        // `recall.embed_model` is only a name: the served model must be
        // bge-m3 (`--model quality`), whose vectors have 1024 dimensions.
        let setup = local_setup(&LocalConfig::shipped()).await.unwrap();
        assert_eq!(setup.dim, 1024, "is nsmodels serving --model quality?");
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("recall-ledger.json");
        let a = Args {
            ledger: ledger.clone(),
            hybrid: HybridArm::Local,
        };
        assert_eq!(run_cmd_with(&a, SMALL, &LocalConfig::shipped()).await, 0);
        let mut rows = RecallLedger::load(&ledger).unwrap().rows;
        let row = rows.pop().unwrap();
        assert_eq!(row.arms.len(), 3);
        let account = row.arms[2].hybrid.as_ref().unwrap();
        assert_eq!(account.encoder, "bge-m3");
        assert_eq!(account.pool_facts_without_vector, 0);
        assert!(account.fell_back.is_empty(), "{account:?}");
        assert!(row.arms[2].shown_ids.contains(&QuestionId::from("a")));
    }

    // The remote arm (`--remote`): the hybrid arm through the provider.

    #[test]
    fn remote_is_taken_once_and_never_beside_local() {
        let remote = |pair| Args {
            ledger: PathBuf::from(DEFAULT_LEDGER),
            hybrid: HybridArm::Remote(pair),
        };
        assert_eq!(args(&["--remote"]).unwrap(), remote(RemotePair::BgeM3));
        assert_eq!(
            args(&["--remote=bge-m3"]).unwrap(),
            remote(RemotePair::BgeM3)
        );
        assert_eq!(
            args(&["--remote=voyage"]).unwrap(),
            remote(RemotePair::Voyage4Lite)
        );
        let beside_a_path = args(&["x.json", "--remote"]).unwrap();
        assert_eq!(beside_a_path.ledger, PathBuf::from("x.json"));
        assert_eq!(beside_a_path.hybrid, HybridArm::Remote(RemotePair::BgeM3));
        assert!(args(&["--remote=nothing"]).is_err());
        assert!(args(&["--remote", "--remote"]).is_err());
        assert!(args(&["--remote", "--remote=voyage"]).is_err());
        assert!(args(&["--remote", "--local"]).is_err());
        assert!(args(&["--local", "--remote"]).is_err());
        assert!(args(&["--remote", "--live"]).is_err());
    }

    /// The remote arm is the app with `[recall] hybrid` on and the hosted
    /// encoder named: every other value is the config default, the 800 ms
    /// budget included, and no `[models]` service is part of it. The address
    /// the table prints is the one the app's encoder dials.
    #[test]
    fn the_remote_arm_is_the_shipped_defaults_with_the_hosted_encoder() {
        for pair in [RemotePair::BgeM3, RemotePair::Voyage4Lite] {
            let cfg = remote_config(pair).unwrap();
            assert_eq!(cfg.models, ModelsSection::default());
            assert_eq!(
                cfg.recall,
                RecallSection {
                    hybrid: true,
                    encoder: "remote".into(),
                    embed_model: pair.embed_model().into(),
                    rerank_model: Some(pair.rerank_model().into()),
                    ..RecallSection::default()
                }
            );
            assert_eq!(
                cfg.recall.encoder(),
                Ok(crate::config::RecallEncoder::Remote {
                    embed_model: pair.embed_model().into(),
                    rerank_model: pair.rerank_model().into(),
                })
            );
            let tuning = crate::models::recall_tuning(&cfg.recall);
            assert_eq!(tuning.rerank_budget_ms, 800);
            assert_eq!(tuning.coarse_k, 10);

            let arm = LocalConfig {
                models: cfg.models.clone(),
                recall: cfg.recall.clone(),
            };
            let target = cfg.llm.role(crate::config::Role::Emitter).unwrap();
            assert_eq!(arm.address(), target.base_url_or_default());
            assert_eq!(target.api_key_env, crate::config::DEFAULT_API_KEY_ENV);
        }
        assert_ne!(
            RemotePair::BgeM3.embed_model(),
            RemotePair::Voyage4Lite.embed_model()
        );
        // The local arm's address is unchanged by the new method.
        assert_eq!(LocalConfig::shipped().address(), "http://127.0.0.1:7374");
    }

    /// `--remote` without the provider's key: refused before any question,
    /// and the refusal names the variable.
    #[tokio::test]
    async fn remote_without_its_key_refuses_and_names_the_variable() {
        std::env::remove_var("NS_TEST_RECALL_EVAL_UNSET_2026_11_26");
        let cfg = crate::config::AppConfig::parse(
            "[llm]\n\
             api_key_env = \"NS_TEST_RECALL_EVAL_UNSET_2026_11_26\"\n\
             [recall]\n\
             hybrid = true\n\
             encoder = \"remote\"\n\
             embed_model = \"baai/bge-m3\"\n\
             rerank_model = \"mongodb/rerank-2.5-lite\"\n",
        )
        .unwrap();
        let refused = remote_setup(&cfg).await.err().unwrap();
        assert!(refused.contains("--remote"), "{refused}");
        assert!(
            refused.contains("NS_TEST_RECALL_EVAL_UNSET_2026_11_26"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn the_spend_line_names_both_models_and_what_the_provider_reported() {
        let wire = nsllm::transport::MockTransport::ok(vec![serde_json::json!({
            "data": [{"index": 0, "embedding": [1.0, 0.0]}],
            "usage": {"total_tokens": 18, "cost": 1.8e-7},
        })]);
        let remote = nsllm::encoder::RemoteEncoder::new(
            nsllm::encoder::RemoteEncoderConfig {
                base_url: "https://provider.test/api".into(),
                api_key: "k".into(),
                embed_model: "baai/bge-m3".into(),
                rerank_model: "mongodb/rerank-2.5-lite".into(),
                timeout_ms: 2000,
            },
            wire,
        );
        let text = "a".to_string();
        remote
            .embed(std::slice::from_ref(&text), "query")
            .await
            .unwrap();
        // Nothing is queued for a second request, so this one fails.
        assert!(remote
            .rerank("a", std::slice::from_ref(&text), 1)
            .await
            .is_err());
        assert_eq!(
            spend_line(&remote),
            "hosted encoder: baai/bge-m3 + mongodb/rerank-2.5-lite; 1 embed and 0 rerank \
             requests answered, 1 failed, 18 tokens, $0.00000018\n"
        );
    }

    /// The three arms against the real provider, on the small fixture. The
    /// fallbacks are not asserted to be none: a request over the network can
    /// run past the budget. What is asserted is that the account is honest
    /// about it: question `a` is shown, or it is listed as fallen back.
    #[tokio::test]
    #[ignore = "needs OPENROUTER_API_KEY and spends a fraction of a cent"]
    async fn the_three_arms_run_against_the_real_provider() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("recall-ledger.json");
        let a = Args {
            ledger: ledger.clone(),
            hybrid: HybridArm::Remote(RemotePair::BgeM3),
        };
        assert_eq!(run_cmd_with(&a, SMALL, &LocalConfig::shipped()).await, 0);
        let mut rows = RecallLedger::load(&ledger).unwrap().rows;
        let row = rows.pop().unwrap();
        assert_eq!(row.arms.len(), 3);
        let account = row.arms[2].hybrid.as_ref().unwrap();
        assert_eq!(account.encoder, "baai/bge-m3");
        assert_eq!(account.base_url, "https://openrouter.ai/api");
        assert_eq!(account.pool_facts_without_vector, 0);
        let a = QuestionId::from("a");
        assert!(
            row.arms[2].shown_ids.contains(&a) || account.fell_back.iter().any(|f| f.id == a),
            "`a` is neither shown nor listed as fallen back: {account:?}"
        );
    }
}
