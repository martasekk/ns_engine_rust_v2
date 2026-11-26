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

use nscore::{
    Channel, ChannelError, ContextManifest, Emission, EmitError, Emitter, EmitterContext,
    EventKind, Fact, HarnessBuilder, Incoming, LegalActionSet, MemoryStore, Proposal, SessionId,
    Tier, Timestamp, Usage,
};
use nsengine::router::{KeywordRouter, Router};
use nsengine::script::{FixedTier, ScriptedEmitter};
use nsengine::store::NoopConsolidator;
use nsengine::turn::{Engine, EngineConfig};
use nsmemory_sqlite::SqliteStore;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

const USAGE: &str = "usage: ns-app eval-recall [<ledger-path>]";

/// The one session every question runs in, each in its own database.
const SESSION: &str = "recall-eval";

/// What the scripted double says. Plain text with no number in it, so the
/// grounding check has nothing to flag and no second draft is asked for.
const PLAIN_ANSWER: &str = "Rozumím.";

/// `ns-app eval-recall [<ledger-path>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub ledger: PathBuf,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut ledger = None;
    for arg in args {
        // `--local` and `--live` are RQ-3 and RQ-4; until they exist a flag is
        // refused rather than read as a ledger path.
        if arg.starts_with('-') || ledger.is_some() {
            return Err(format!("{USAGE} (got {args:?})"));
        }
        ledger = Some(PathBuf::from(arg));
    }
    Ok(Args {
        ledger: ledger.unwrap_or_else(|| PathBuf::from(DEFAULT_LEDGER)),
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
}

impl Arm {
    pub const ALL: [Arm; 2] = [Arm::Routed, Arm::Task];

    pub fn label(self) -> &'static str {
        match self {
            Arm::Routed => "routed",
            Arm::Task => "task",
        }
    }

    fn router(self) -> Arc<dyn Router> {
        match self {
            Arm::Routed => Arc::new(KeywordRouter::default()),
            Arm::Task => Arc::new(FixedTier(Tier::Task)),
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
/// the arm's router. Hybrid recall stays off. `reply_regenerate` is off as
/// `factory.rs` sets it for every deployment.
fn engine_config(arm: Arm) -> EngineConfig {
    EngineConfig {
        router: Some(arm.router()),
        recall_hybrid: false,
        reply_regenerate: false,
        ..EngineConfig::default()
    }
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
    let db = dir.join(format!("{}-{}.sqlite", question.id, arm.label()));
    std::fs::copy(pool, &db)?;
    // A WAL the close did not fold back holds pool rows; it goes along.
    let wal = with_suffix(pool, "-wal");
    if wal.exists() {
        std::fs::copy(&wal, with_suffix(&db, "-wal"))?;
    }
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
    let events = store.load(&session).await?;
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

/// Every question of `fixture` on both arms, each in a fresh database.
pub async fn measure(fixture: &Fixture) -> Result<Vec<Measured>, RunError> {
    let dir = tempfile::tempdir()?;
    let scope = (EngineConfig::default().scope_for)(&SessionId(SESSION.into()));
    let at = Timestamp(nscore::now_ms());
    let pool = dir.path().join("pool.sqlite");
    seed_pool(fixture, &pool, &scope, at).await?;
    let mut out = Vec::with_capacity(fixture.questions.len());
    for q in &fixture.questions {
        let routed = probe(q, Arm::Routed, &pool, dir.path(), &scope, at).await?;
        let task = probe(q, Arm::Task, &pool, dir.path(), &scope, at).await?;
        out.push(Measured {
            id: q.id.clone(),
            kind: q.kind,
            shown_routed: q.answerable() && routed.shows(q),
            shown_task: q.answerable() && task.shows(q),
            routed,
            task,
        });
    }
    Ok(out)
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

fn build_row(fixture_text: &str, results: &[Measured], at_ms: u64) -> Row {
    let arms = Arm::ALL
        .iter()
        .map(|&arm| ArmRow {
            arm,
            kinds: Kind::ANSWERABLE
                .iter()
                .map(|&kind| {
                    let of_kind = results.iter().filter(|m| m.kind == kind);
                    KindCell {
                        kind,
                        shown: count(of_kind.clone().filter(|m| m.shown(arm)).count()),
                        answerable: count(of_kind.count()),
                    }
                })
                .collect(),
            shown_ids: results
                .iter()
                .filter(|m| m.shown(arm))
                .map(|m| m.id.clone())
                .collect(),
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

/// The table: kind by arm, the unanswerable count, the routed tiers and the
/// questions whose gold was not shown.
fn render(row: &Row, results: &[Measured]) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "recall coverage: gold fact keys in the ModelCall manifest (sqlite, lexical, \
         hybrid off, scripted emitter, no requests)"
    );
    let _ = write!(s, "{:<15}{:>4}", "kind", "n");
    for arm in &row.arms {
        let _ = write!(s, "{:>10}", arm.arm.label());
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
    for arm in Arm::ALL {
        let missed: Vec<&str> = results
            .iter()
            .filter(|m| m.kind != Kind::Unanswerable && !m.shown(arm))
            .map(|m| m.id.as_str())
            .collect();
        let _ = writeln!(
            s,
            "not shown, {}: {}",
            arm.label(),
            if missed.is_empty() {
                "none".to_string()
            } else {
                missed.join(" ")
            }
        );
    }
    s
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
    }
    for old in &prev.arms {
        if !current.arms.iter().any(|a| a.arm == old.arm) {
            let (shown, n) = old.totals();
            let _ = writeln!(
                s,
                "  arm {}: no longer in the row (was {shown}/{n}).",
                old.arm.label()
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

/// `ns-app eval-recall [<ledger-path>]`: runs the shipped fixture, prints the
/// table and the comparison with the previous row, and appends a row.
///
/// Exits 0 whatever the coverage is: a measurement, not a gate. 2 when the
/// run could not be made at all. A ledger that cannot be read or written is
/// reported and does not change the exit code, as with `eval-ledger.json`.
pub async fn run_cmd(ledger_path: &Path) -> i32 {
    let fixture = match parse_fixture(SHIPPED_FIXTURE) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("eval-recall: {e}");
            return 2;
        }
    };
    let results = match measure(&fixture).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("eval-recall: {e}");
            return 2;
        }
    };
    let current = build_row(SHIPPED_FIXTURE, &results, nscore::now_ms());
    print!("{}", render(&current, &results));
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
}
