use crate::action::{
    ActionSpec, ClassifiedProposal, Fact, Incoming, LegalActionSet, Proposal, StagedEffect,
    ToolOutput, Verdict,
};
use crate::conversation::{
    ConversationCaps, ConversationId, ConversationRecord, ConversationState, Opened,
};
use crate::event::{Event, EventId, SessionId, Timestamp};
use crate::value::ArtifactId;
use async_trait::async_trait;

pub struct ToolCtx {
    pub session: SessionId,
    /// Artifact store for oversized tool content; None in unit tests.
    pub artifacts: Option<std::sync::Arc<dyn MemoryStore>>,
}

/// The [`ToolError::Failed`] kind for a tool that changes something and did not change it (it
/// refused: the order cannot be returned, no pickup slot is free). Its detail is the text the model
/// tells the customer. A flow's edge with `on: refused` fires on it (handoffs plan, H-D1).
pub const REFUSED: &str = "refused";

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("{kind}: {detail}")]
    Failed { kind: String, detail: String },
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> &ActionSpec;
    async fn call(&self, args: &serde_json::Value, ctx: &ToolCtx) -> Result<ToolOutput, ToolError>;
    async fn stage(&self, _args: &serde_json::Value, _ctx: &ToolCtx) -> Option<StagedEffect> {
        None
    }
}

/// Typed view of session state for guards — replaces M1's serde_json::Value.
pub struct GuardCtx<'a> {
    /// Spec of the proposed action (synthetic actions get synthetic specs).
    pub spec: &'a ActionSpec,
    pub turn: u32,
    /// A Confirmed event was appended this turn (unlocks SideEffectGate).
    pub confirmed_this_turn: bool,
    /// Action names that have ToolCalled at least once this session.
    pub fired_actions: &'a std::collections::HashSet<String>,
    /// Active (non-expired) pending confirmation, if any.
    pub pending_confirmation: Option<crate::event::EventId>,
}

pub trait Guard: Send + Sync {
    fn name(&self) -> &str;
    fn check(&self, p: &ClassifiedProposal, ctx: &GuardCtx) -> Verdict;
}

/// What the action-selection model sees (M6 spec §4.2): the same projection
/// of the log the replier sees, rendered for choosing an action.
pub struct EmitterContext {
    /// Standing facts in scope, already ranked and budgeted (M6 §6.5).
    pub facts: Vec<crate::memory::FactView>,
    /// Rolling summary of the turns outside the window (M6 §5.1).
    pub summary: Option<crate::memory::SessionSummary>,
    /// The last few completed turns, verbatim, oldest first (M6 §4.1).
    pub window: Vec<crate::memory::TurnRecord>,
    pub caps: crate::memory::Caps,
    /// The current user message.
    pub user_text: String,
    /// What this turn owes the user, from
    /// [`crate::memory::obligations_for`] (M9 T2.1). A pure function of
    /// `user_text`, so it needs no event and no store column.
    pub obligations: Vec<String>,
    /// This turn's actions so far, one line each with outcomes and refusals.
    pub trace_so_far: Vec<String>,
    /// A staged action awaits the user's yes/no.
    pub pending_confirmation: bool,
    pub rejections_this_turn: Vec<String>,
    /// Learned guidance notes (spec M5 §3.3): global + scoped to legal actions.
    pub guidance: Vec<String>,
    /// The emitter's own size against its own ceiling, and the results it
    /// could still page through (M7 T2.3). `None` unless
    /// `show_budget_line` is on — it is an experiment: VISTA reports a large
    /// gain from showing a model its budget, and whether a 3B emitter acts
    /// on the line or merely reads it is what the task set is for.
    pub budget_line: Option<String>,
    /// Where the provider client leaves what this call cost (M7 T0.1). The
    /// engine hands every call the sink of the turn it belongs to and drains
    /// it right after the call, so two turns in flight at once cannot mix
    /// their records. `None` — every scripted double, every caller outside a
    /// turn — leaves the client to the sink it was built with, or to none.
    pub usage: Option<std::sync::Arc<crate::usage::UsageSink>>,
    /// M12 T4.2: what this call would need to answer the user directly. The
    /// engine offers it on every turn (`engine/src/turn/prompt.rs`); the
    /// `[llm] chat_act_or_answer` knob that once gated it is retired. `None`,
    /// as the scripted doubles send, is the request without that offer.
    pub answer: Option<AnswerBlocks>,
}

/// The reply-side blocks an act-or-answer emitter call carries in addition
/// to its own context (M12 T4.2): what the replier would have been given,
/// minus what the emitter context already holds.
///
/// In memory only. Nothing here is serialized and nothing here reaches the
/// event log — the log records what the emitter proposed, which is the same
/// shape whether it acted or answered.
pub struct AnswerBlocks {
    pub persona: String,
    /// Reply-scoped guidance notes, the ones `guidance_for_reply` yields.
    pub reply_guidance: Vec<String>,
    /// Whether every reference block is empty, decided the way the replier
    /// decides its silence line.
    pub memory_silent: bool,
    /// M13 T3.1: this call may do both — call an action and write the line
    /// that tells the user what it is doing. `false` keeps M12's rule, where
    /// a tool call wins and any text beside it becomes rationale.
    pub with_action: bool,
}

/// What one emitter call produced: the proposal the loop acts on, and — on
/// an act-or-answer call that chose to answer — the reply text itself.
pub struct Emission {
    pub proposal: Proposal,
    /// `Some` means this text is the user-facing reply and the replier call
    /// is skipped; the proposal is `respond_directly` and exists so the log
    /// and the replay path are unchanged.
    pub answer: Option<String>,
    /// M13 T4.1: a line to tell the user *now*, with the turn continuing.
    /// Sent before the proposal's action runs and logged as `Said`; the
    /// answer still comes later, from a call that has seen the result.
    ///
    /// Independent of `answer`. A model may narrate and then keep looping,
    /// which is the case neither `answer` nor a plain action could express:
    /// "let me check that" is not an answer, and silence is not a reply.
    pub say: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum EmitError {
    /// The model answered, and the answer was unusable.
    #[error("malformed: {0}")]
    Malformed(String),
    /// The endpoint answered with an HTTP status. Structured, because the
    /// recovery differs by class and a parsed-out-of-a-string status is a
    /// recovery decision made on a formatting accident.
    #[error("status {status}: {detail}")]
    Provider { status: u16, detail: String },
    /// The endpoint could not be reached at all.
    #[error("transport: {0}")]
    Transport(String),
}

impl EmitError {
    /// Whether retrying the identical request could plausibly succeed.
    /// 429 and 5xx are transient; 408 is a timeout. Every other 4xx is a
    /// statement about the request or the account — a wrong model name, a
    /// missing key, an empty balance — and repeating it only spends the
    /// budget. Seen live: turns 154 and 155 of session `cli` each burned all
    /// three emit retries against a 404 for a model that did not exist.
    pub fn is_retryable(&self) -> bool {
        match self {
            EmitError::Provider { status, .. } => {
                *status == 429 || *status == 408 || *status >= 500
            }
            // A malformed answer is worth re-asking: the model may do better.
            EmitError::Malformed(_) | EmitError::Transport(_) => true,
        }
    }
}

#[async_trait]
pub trait Emitter: Send + Sync {
    async fn propose(
        &self,
        ctx: EmitterContext,
        legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError>;

    /// The same call, with the option of answering instead of acting (M12
    /// T4.2). This is the one the engine calls.
    ///
    /// **An implementor that ends a turn must answer.** Since 2026-09-14
    /// there is no second model to write the reply, so a `respond_directly`
    /// carrying `answer: None` ends the turn on the fallback sentence and
    /// logs a `ReplyFailed`. The default below is kept for the doubles that
    /// only ever act, and it is exactly the trap to watch for in a new one:
    /// it cannot invent a reply, so an emitter that settles through it will
    /// settle on nothing.
    async fn propose_or_answer(
        &self,
        ctx: EmitterContext,
        legal: &LegalActionSet,
    ) -> Result<Emission, EmitError> {
        Ok(Emission {
            proposal: self.propose(ctx, legal).await?,
            answer: None,
            say: None,
        })
    }
}

/// The material a reply is measured against (M6 spec §4.2–4.3). Block order
/// is stable-first for prefix caching: persona → facts → summary → window →
/// current turn.
///
/// It was the reply *model's* prompt until 2026-09-14, when the second model
/// went and the emitter's own answer became the reply. What it is now is the
/// material the grounding, echo and citation checks read: the same blocks,
/// assembled the same way, and still the definition of what a reply was
/// allowed to know.
pub struct ReplyContext {
    pub persona: String,
    pub facts: Vec<crate::memory::FactView>,
    pub summary: Option<crate::memory::SessionSummary>,
    pub window: Vec<crate::memory::TurnRecord>,
    pub caps: crate::memory::Caps,
    /// The current user message — the one thing the reply must answer.
    pub user_text: String,
    /// What this turn owes the user (M9 T2.1); see
    /// [`EmitterContext::obligations`].
    pub obligations: Vec<String>,
    /// Outcomes AND refusal reasons, human-readable lines.
    pub turn_trace: String,
    /// Reply-scoped learned notes (M6 §8.5).
    pub guidance: Vec<String>,
}

/// What the summarizer folds in (M6 §5.1): the previous summary for
/// continuity (None on a full rebuild), the verbatim records of the new
/// range, and the standing facts so they are not restated.
pub struct SummaryInput<'a> {
    pub previous: Option<&'a crate::memory::SessionSummary>,
    pub records: &'a [crate::memory::TurnRecord],
    pub caps: &'a crate::memory::Caps,
    pub facts: &'a [crate::memory::FactView],
    /// The sink this call records into; see [`EmitterContext::usage`].
    pub usage: Option<std::sync::Arc<crate::usage::UsageSink>>,
}

/// The model's part of a summary; the engine adds range, trust and turn.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct SummaryDraft {
    pub topic: String,
    #[serde(default)]
    pub established: Vec<String>,
    #[serde(default)]
    pub open: Vec<String>,
}

/// One question for a [`TurnClassifier`]: which of `options` the customer's latest message is about.
pub struct ClassifyRequest<'a> {
    /// The turns just before, oldest first, as (speaker, text): "customer" or "assistant".
    pub conversation: &'a [(String, String)],
    /// The customer's message being classified.
    pub latest: &'a str,
    pub instructions: &'a str,
    /// Option key to the text that describes it. The answer has a probability for each key.
    pub options: &'a std::collections::BTreeMap<String, String>,
    /// Where the call is counted, as one more model call of the turn.
    pub usage: Option<&'a crate::usage::UsageSink>,
}

#[derive(Debug, thiserror::Error)]
pub enum ClassifyError {
    /// No answer within the classifier's time limit.
    #[error("the classifier did not answer in time")]
    Timeout,
    /// The endpoint could not be reached, or answered with a status that may pass (429, 5xx).
    #[error("the classifier is unavailable: {0}")]
    Unavailable(String),
    /// The endpoint refused the request (a 4xx other than 429): a key, model or request problem.
    #[error("the classifier refused the request with status {status}: {detail}")]
    Refused { status: u16, detail: String },
    /// An answer came back that does not fit the question asked.
    #[error("the classifier's answer does not fit the question: {0}")]
    Malformed(String),
}

/// Answers one choice question about a turn with a probability per option (flow-switching plan FS-4,
/// classifier-router JR-3). Its answers are recorded, so a replay reads them back instead of asking.
#[async_trait]
pub trait TurnClassifier: Send + Sync {
    async fn classify(
        &self,
        req: &ClassifyRequest<'_>,
    ) -> Result<crate::router::Classification, ClassifyError>;
}

#[derive(Debug, thiserror::Error)]
pub enum SummarizeError {
    #[error("malformed: {0}")]
    Malformed(String),
    #[error("transport: {0}")]
    Transport(String),
}

#[async_trait]
pub trait Summarizer: Send + Sync {
    /// Ok(None) = no summary (the no-op implementation); Err = try again at
    /// the next boundary with the larger range.
    async fn summarize(
        &self,
        input: SummaryInput<'_>,
    ) -> Result<Option<SummaryDraft>, SummarizeError>;
}

#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("closed")]
    Closed,
    #[error("io: {0}")]
    Io(String),
}

/// Both methods take `&self`: one `recv` is pending for the whole run while
/// the session tasks `send` through the same handle, so an implementor keeps
/// whatever it mutates behind its own lock or atomic (multi-conversation plan
/// Phase 2, D2.1).
#[async_trait]
pub trait Channel: Send + Sync {
    async fn recv(&self) -> Result<Incoming, ChannelError>;
    /// Callable WITHOUT a pending incoming turn (future proactive messages).
    async fn send(&self, session: &SessionId, text: &str) -> Result<(), ChannelError>;
    /// A turn's reply, with its elements (chat-elements plan). A channel that draws elements
    /// overrides this, and so does one that wraps another channel, to pass the elements on. The
    /// default sends [`Reply::fallback_text`](crate::chat::Reply::fallback_text) through `send`.
    async fn send_reply(
        &self,
        session: &SessionId,
        reply: &crate::chat::Reply,
        labels: &crate::chat::Labels,
    ) -> Result<(), ChannelError> {
        self.send(session, &reply.fallback_text(labels)).await
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("not found")]
    NotFound,
    #[error("io: {0}")]
    Io(String),
}

/// One verbatim line of a recorded turn matched by `recall` (M6 §7).
#[derive(Debug, Clone, PartialEq)]
pub struct TurnHit {
    /// Which conversation the line was said in. Recall reaches across
    /// sessions (M7 §8), and a turn number alone does not identify a line
    /// once more than one session can answer the query.
    pub session: SessionId,
    pub turn: u32,
    /// "user" or "bot".
    pub speaker: &'static str,
    pub text: String,
    /// Higher is better; comparable only within one query.
    pub score: f64,
}

/// The last `SessionSummary` of a closed session, filed under its scope
/// (M7 §8) — one level of coarsening above the session, and the only
/// episodic memory that crosses sessions besides facts. No model call: the
/// rolling summarizer already paid for the summary, and the digest is that
/// summary made searchable after the session ends.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionDigest {
    pub session: SessionId,
    pub scope: String,
    pub summary: crate::memory::SessionSummary,
    /// Last turn of the session the digest covers.
    pub last_turn: u32,
    /// When the digest was written (unix ms).
    pub at: crate::event::Timestamp,
}

/// What a store needs from a model to run the hybrid path (M8 §6).
///
/// It lives here, in the crate with no dependencies, for one reason: the
/// client that implements it is `nsevolution::LocalEvaluator`, which carries
/// `reqwest`, the retry table and the "disable after two unreachable calls"
/// rule, and `ns-memory-sqlite` must not grow an HTTP stack to use it. A
/// trait in `ns-core` lets `app/` hand the one existing client to the store
/// rather than a second one being written beside it.
///
/// `model` is not decoration. A stored vector records which model produced
/// it, so switching the embedder **invalidates** rather than silently mixes
/// two geometries in one index — the failure that looks like a retriever
/// quietly getting worse.
#[async_trait]
pub trait TextEncoder: Send + Sync {
    /// The embedder's name, stored beside every vector it produces.
    fn model(&self) -> &str;
    /// Embed each text. `kind` is "query" or "passage" — E5-family models
    /// want the matching prefix, and nsmodels applies it per model, so the
    /// only thing a caller must get right is not to mix the two.
    async fn embed(&self, texts: &[String], kind: &str) -> Result<Vec<Vec<f32>>, StoreError>;
    /// Cross-encoder scores for `docs` against `query`, best first, as
    /// `(index into docs, score)`.
    async fn rerank(
        &self,
        query: &str,
        docs: &[String],
        k: usize,
    ) -> Result<Vec<(usize, f32)>, StoreError>;
}

#[async_trait]
pub trait MemoryStore: Send + Sync {
    async fn append(&self, session: &SessionId, events: &[Event]) -> Result<(), StoreError>;
    async fn load(&self, session: &SessionId) -> Result<Vec<Event>, StoreError>;
    /// Full-text search over what was said in `session` (UserSaid and
    /// Replied text), best first, at most `k` (M6 §7: verbatim first).
    async fn search_turns(
        &self,
        session: &SessionId,
        query: &str,
        k: usize,
    ) -> Result<Vec<TurnHit>, StoreError>;
    /// `search_turns` over several sessions at once, merged into one ranking
    /// — what cross-session recall reads (M7 §8).
    ///
    /// The default is correct but spends one query per session; a store with
    /// a real index overrides it with a single query, because recall runs on
    /// the hot path and `recall_sessions` is 3 today only because nothing
    /// cheaper existed.
    /// The hybrid path (M8 T3.2): lexical candidates ∪ vector candidates,
    /// fused by rank, reranked by a cross-encoder, top `k`.
    ///
    /// A default that *is* the lexical path, so the four implementors need no
    /// change and so the contract is stated once: **with no encoder, no
    /// stored vectors, or a service that does not answer, this returns
    /// exactly what `search_turns_in` returns — same order, same count.** The
    /// hybrid arm can only ever be an addition on top of a list that already
    /// exists, which is what makes it safe to reach for on the hot path.
    ///
    /// Only the `Task`/`Deep` tier calls it (T3.3). `Chat` recall stays
    /// lexical, so a conversational turn never dials a model.
    async fn search_turns_hybrid(
        &self,
        sessions: &[SessionId],
        query: &str,
        k: usize,
    ) -> Result<Vec<TurnHit>, StoreError> {
        self.search_turns_in(sessions, query, k).await
    }

    /// Embed up to `limit` rows that have no vector for the current model
    /// (M8 T3.1), returning how many were embedded.
    ///
    /// Called from the **idle pass and never from a turn**: an embedding is a
    /// network round trip per batch, and a turn that waited for one would be
    /// paying a recall cost at exactly the moment it has none to spare. `0`
    /// back means there is nothing left to do, which is what makes the
    /// backfill resumable — a second run over the same log embeds nothing.
    ///
    /// The default embeds nothing, for every store without an index.
    async fn backfill_embeddings(&self, limit: usize) -> Result<usize, StoreError> {
        let _ = limit;
        Ok(0)
    }

    /// The `k` digests of `scope` nearest `query` by cosine over their stored
    /// embeddings (M10 T3.6, the exemplars step).
    ///
    /// Distinct from `search_digests`, which is lexical: an exemplar is "a
    /// conversation like this one", and likeness is the one question a
    /// bm25 index cannot answer. Empty without an encoder or without stored
    /// digest vectors, and an empty list is a step that did not happen.
    async fn nearest_digests(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<SessionDigest>, StoreError> {
        let _ = (scope, query, k);
        Ok(vec![])
    }

    async fn search_turns_in(
        &self,
        sessions: &[SessionId],
        query: &str,
        k: usize,
    ) -> Result<Vec<TurnHit>, StoreError> {
        let mut out: Vec<TurnHit> = Vec::new();
        for session in sessions {
            // `k` from each session is enough: a hit in the merged top-k is
            // necessarily in the top-k of its own session.
            out.extend(self.search_turns(session, query, k).await?);
        }
        // Stable sort, so equal scores keep the caller's session order —
        // callers pass the current session first, and M6 §7 ranks what was
        // said in this conversation above what was said in an older one.
        out.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        out.truncate(k);
        Ok(out)
    }
    /// Set the derived fitness counters on the *current* version of a fact
    /// (M9 T4.3), without superseding it.
    ///
    /// Deliberately not `put_fact`: `put_fact` is the write path for a
    /// *value*, and a value write ends one version and starts another. Fitness
    /// is not a value — it is a number about the version already there, and a
    /// pass that recomputes it every run would otherwise grow one version per
    /// pass and lose the history the versioning exists for.
    ///
    /// The default body is correct for any store and spends one read and one
    /// write; a store with an index overrides it with one UPDATE on the
    /// primary key, the way `search_turns_in` is overridden. A store with no
    /// current version for `(scope, key)` does nothing: a fact forgotten
    /// between the calls that exposed it and the pass that scores them has no
    /// version to score.
    async fn set_fact_fitness(
        &self,
        scope: &str,
        key: &str,
        exposures: u32,
        credits: u32,
    ) -> Result<(), StoreError> {
        let history = self.fact_history(scope, key).await?;
        let Some(mut current) = history.into_iter().find(|f| {
            matches!(
                f.state,
                crate::action::FactState::Current | crate::action::FactState::Cold
            )
        }) else {
            return Ok(());
        };
        current.exposures = exposures;
        current.credits = credits;
        // `valid_from` is unchanged, so `put_fact` takes its in-place branch.
        self.put_fact(current).await
    }
    /// Write the digest of a closed session (M7 §8), **replacing** any
    /// digest that session already has. Idempotent by session id because a
    /// session is closed and re-digested on every consolidator run, and two
    /// rows for one session would double-count it in `session_digests`.
    async fn put_session_digest(&self, digest: &SessionDigest) -> Result<(), StoreError>;
    /// The `limit` most recently written digests of `scope`, newest first.
    async fn session_digests(
        &self,
        scope: &str,
        limit: usize,
    ) -> Result<Vec<SessionDigest>, StoreError>;
    /// Digests of `scope` relevant to `query`, best first, at most `k`.
    /// A digest is an index into older sessions, not a replacement for them:
    /// callers rank these below the verbatim hits of `search_turns_in`
    /// (M6 §7, verbatim first).
    async fn search_digests(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<SessionDigest>, StoreError>;
    /// Live facts (`current` or `cold`) in `scope` whose key starts with
    /// `key_prefix`, key order. Superseded and forgotten versions are
    /// reachable through `fact_history` only.
    async fn facts(&self, scope: &str, key_prefix: &str) -> Result<Vec<Fact>, StoreError>;
    /// Every version of one fact, newest `valid_from` first (M6 §6.1).
    async fn fact_history(&self, scope: &str, key: &str) -> Result<Vec<Fact>, StoreError>;
    /// Make `fact` the current version of `(scope, key)`: an existing row
    /// with the same `valid_from` is updated in place; otherwise every
    /// current row of that key is marked superseded (`valid_to =
    /// fact.valid_from`) and the new row inserted. Never deletes.
    async fn put_fact(&self, fact: Fact) -> Result<(), StoreError>;
    /// Soft-delete the current version (`state = forgotten`, `valid_to = at`).
    /// Ok(false) when there is no current version.
    async fn forget_fact(
        &self,
        scope: &str,
        key: &str,
        at: crate::event::Timestamp,
    ) -> Result<bool, StoreError>;
    /// Hard-delete every version of every fact in `scope`; rows removed.
    async fn purge_facts(&self, scope: &str) -> Result<usize, StoreError>;
    /// Current facts in `scope` relevant to `query`, best first, at most `k`
    /// (M6 §6.5; lexical until FTS5 lands).
    async fn search_facts(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<Fact>, StoreError>;
    /// The hybrid facts path (M11 T1.1): `lexical_rank` candidates ∪ cosine
    /// candidates, fused by rank, reranked by a cross-encoder, top `k`.
    ///
    /// A default that *is* `search_facts`, for [`Self::search_turns_hybrid`]'s
    /// reasons exactly: the four implementors need no change, and the
    /// contract is stated once — **with no encoder, no stored fact vectors,
    /// or a service that does not answer, this returns exactly what
    /// `search_facts` returns, same order, same count.** The hybrid arm is
    /// only ever an addition on top of a list that already exists.
    ///
    /// Its own method rather than a knob inside `search_facts` because
    /// `search_facts` is on every turn's context path and the hybrid arm is
    /// not: the caller decides, from what it knows about the tier and the
    /// config, and a store cannot be made to dial a model by a caller that
    /// did not ask for it.
    async fn search_facts_hybrid(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<Fact>, StoreError> {
        self.search_facts(scope, query, k).await
    }
    /// Every scope holding at least one fact row.
    async fn scopes(&self) -> Result<Vec<String>, StoreError>;
    async fn artifact(&self, id: &ArtifactId) -> Result<Vec<u8>, StoreError>;
    async fn put_artifact(&self, content: Vec<u8>) -> Result<ArtifactId, StoreError>;
    /// All sessions with at least one event, most recently active first.
    async fn sessions(&self) -> Result<Vec<SessionId>, StoreError>;
}

#[async_trait]
pub trait Consolidator: Send + Sync {
    async fn run(&self, store: &dyn MemoryStore) -> Result<(), StoreError>;
}

/// A row of the inbox: the store's own number for one platform message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InboxRowId(pub i64);

/// The way in of a message whose session was resolved at its hello (one-process plan, 3f).
/// The same verified token gives the same session whichever way it came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Via {
    /// A chat window over the WebSocket.
    Web,
    /// `POST /v1/messages`.
    Http,
    /// The TCP listener.
    Tcp,
}

/// The `platform` word under which the inbox keeps a session's messages
/// (one-process plan 3f, M5). The session id is their `customer`, so the
/// rows of one session are one conversation whichever way they came in: pass
/// this word and the session id to `waiting`, `replied`, `outcome` and
/// `undelivered`.
pub const SESSION_PLATFORM: &str = "session";

/// Where an inbox message came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxFrom {
    /// A platform customer: the session is worked out when the row is taken,
    /// so a customer moved meanwhile runs under their new id. Never a secret:
    /// the adapter adds its token at each send.
    Platform {
        /// The platform's name, as in its route: `whatsapp`.
        platform: String,
        /// The customer, in the platform's terms. WhatsApp: their
        /// business-scoped user id, or their number when Meta sent no such id.
        customer: String,
        /// The customer's phone number, when the platform sent it. WhatsApp
        /// leaves it out for a user with a username it may not share.
        phone: Option<String>,
        /// The business side it was addressed to: WhatsApp's `phone_number_id`.
        business: String,
    },
    /// A way in that already resolved the session at its hello.
    Session {
        /// Which way in it came by.
        via: Via,
        /// The session its hello resolved.
        session: SessionId,
    },
}

/// One message as the inbox keeps it until it is handled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxMessage {
    pub bot: String,
    /// The message's id. For a platform, the platform's own id, unique per
    /// platform: a retry carries the same one and is stored once.
    pub message_id: String,
    /// Where it came from.
    pub from: InboxFrom,
    pub text: String,
    /// An answer to an offered element (a press or a form), when the message
    /// is one. Platforms send none yet.
    pub answer: Option<crate::chat::Answer>,
    /// The sender's timestamp, unix seconds.
    pub at: u64,
}

/// A waiting message and when the inbox took it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRow {
    pub id: InboxRowId,
    pub message: InboxMessage,
    pub received: Timestamp,
}

/// What to do with a waiting row, read from the conversation log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// No turn holds the message yet: run it. The try is counted.
    Run,
    /// Its turn replied, and the reply was never confirmed sent: send this
    /// saved text again, and run nothing.
    Resend { text: String },
    /// Not run, and not run again. The row is kept.
    GaveUp(GaveUp),
}

/// Why a message was given up. Stored with the row, so it reads back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GaveUp {
    /// Run as often as the inbox allows, and no turn came of it.
    TooManyTries,
    /// Older than the inbox runs a message: the customer has moved on.
    TooOld,
    /// Its turn has no reply: a tool had already acted when serve stopped,
    /// and running it again would act twice.
    AlreadyActed,
    /// It has no turn while a later message of the same conversation was
    /// answered: running it now would answer out of order.
    Overtaken,
    /// Its reply was abandoned after the send attempts.
    ReplyNotDelivered,
}

impl GaveUp {
    pub const ALL: [GaveUp; 5] = [
        GaveUp::TooManyTries,
        GaveUp::TooOld,
        GaveUp::AlreadyActed,
        GaveUp::Overtaken,
        GaveUp::ReplyNotDelivered,
    ];

    /// The stored word. Never renamed: rows given up are kept for ever.
    pub fn as_str(self) -> &'static str {
        match self {
            GaveUp::TooManyTries => "too_many_tries",
            GaveUp::TooOld => "too_old",
            GaveUp::AlreadyActed => "already_acted",
            GaveUp::Overtaken => "overtaken",
            GaveUp::ReplyNotDelivered => "reply_not_delivered",
        }
    }

    /// The reason a stored word names; `None` for a word no version wrote.
    pub fn parse(word: &str) -> Option<GaveUp> {
        GaveUp::ALL.into_iter().find(|why| why.as_str() == word)
    }
}

/// What became of a stored message, for a retry of it (one-process plan Q19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Stored, not yet handed to its bot.
    Waiting,
    /// Handed to its bot, or its saved reply is being sent again.
    Running,
    /// Its turn ended with this reply, sent or not. The text only: the log's
    /// `Replied` holds no elements. Empty when the log does not name the
    /// reply: a platform row (its session is not stored with it) or a row
    /// seeded as done.
    Answered { text: String },
    /// Not run, and not run again, with no reply on record.
    GaveUp(GaveUp),
}

/// How a reply ended at the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sent {
    /// The platform accepted it.
    Delivered,
    /// Given up after the send attempts.
    Abandoned,
}

/// The bounds [`Inbox::receive_capped`] checks in the same transaction as
/// its insert (conversations plan 3f, Q18). Unfinished is as
/// [`Inbox::unfinished`] counts it: waiting, or handed over and not answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCaps {
    /// At most this many unfinished messages in the message's own
    /// conversation.
    pub session: usize,
    /// At most this many unfinished messages over every session of one web
    /// customer with the bot: the default conversation
    /// ([`SessionId::web_owner`]) and each of its other conversations.
    /// Counted only for a session message whose session has a web owner.
    pub owner: usize,
}

/// What [`Inbox::receive_capped`] did with a message. Only `Stored` stored
/// anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    /// Stored, waiting for its bot.
    Stored,
    /// A message with its `(platform, message_id)` was already stored: a
    /// retry, whatever the caps say now.
    Duplicate,
    /// Its conversation already has `SessionCaps::session` unfinished
    /// messages.
    SessionFull,
    /// Its web customer already has `SessionCaps::owner` unfinished messages
    /// over all their sessions with the bot.
    OwnerFull,
}

/// Where a platform's messages wait from the moment they arrive until their
/// reply is sent, so a crash or a restart loses none of them. The webhook
/// stores, one pump per bot takes rows to the bot's queue, and whether a
/// message was handled is read from the conversation log, never marked by
/// the engine.
///
/// Times are passed in: the store reads no clock.
#[async_trait]
pub trait Inbox: Send + Sync {
    /// Stores a delivery's messages in one transaction, skipping the ones
    /// already stored. Returns how many were new.
    async fn receive(&self, batch: &[InboxMessage], now: Timestamp) -> Result<usize, StoreError>;
    /// A bot's waiting rows in the order they were stored, after `after`,
    /// at most `limit`.
    async fn waiting(
        &self,
        platform: &str,
        bot: &str,
        after: Option<InboxRowId>,
        limit: usize,
    ) -> Result<Vec<InboxRow>, StoreError>;
    /// Decides what to do with a waiting row from the log of `session`.
    async fn claim(
        &self,
        row: InboxRowId,
        session: &SessionId,
        now: Timestamp,
    ) -> Result<Claim, StoreError>;
    /// A reply on this conversation was sent or abandoned. The row it
    /// answers is the oldest queued one whose turn holds `text`.
    async fn replied(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
        session: &SessionId,
        text: &str,
        sent: Sent,
    ) -> Result<(), StoreError>;
    /// The saved reply of a `Claim::Resend` row was sent or abandoned; or
    /// the reply of a row `undelivered` listed was sent (`Delivered` makes it
    /// done, `Abandoned` leaves it as it was).
    async fn settle(&self, row: InboxRowId, sent: Sent) -> Result<(), StoreError>;
    /// Deletes done rows received before `done_before`, and session rows
    /// given up with their turn on record received before it (the log holds
    /// what the person wrote). Other rows given up are kept: they can be the
    /// only copy of what the customer wrote. Returns how many went.
    async fn trim(&self, done_before: Timestamp) -> Result<usize, StoreError>;
    /// What became of the message stored as `(platform, message_id)`, or
    /// `None` when no such message is stored.
    async fn outcome(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<Outcome>, StoreError>;
    /// The row of the message stored as `(platform, message_id)` when its
    /// reply is one nobody saw (a row `undelivered` would list), so a retry
    /// answered with that reply can `settle` it; `None` for any other row or
    /// none.
    async fn unseen_row(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<InboxRowId>, StoreError>;
    /// The replies of a conversation that nobody saw (its rows given up as
    /// `ReplyNotDelivered`), oldest first, each with its row, so the caller
    /// can `settle` it once sent. Text only. Only a session's rows name the
    /// log their reply is in, so a platform's conversation gives none.
    async fn undelivered(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
    ) -> Result<Vec<(InboxRowId, String)>, StoreError>;
    /// How many rows of a conversation are unfinished: waiting, or handed to
    /// their bot and not yet answered. The hub no longer calls it: it caps a
    /// session's (and a web customer's) unfinished messages with
    /// [`Inbox::receive_capped`], which counts as this does in the same
    /// transaction as its insert (conversations plan 3f). Nothing outside
    /// the store's own tests calls it now; it stays a port method for a
    /// reader that only needs the count.
    async fn unfinished(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
    ) -> Result<usize, StoreError>;
    /// Stores one message unless it is already stored or a cap of `caps`
    /// refuses it: the duplicate first (a retry is answered whatever the caps
    /// say), then its conversation's count, then, for a session message
    /// whose session has a web owner, the owner's count. The counts and the
    /// insert are one transaction under one lock, so callers storing at the
    /// same moment cannot pass either cap.
    async fn receive_capped(
        &self,
        message: &InboxMessage,
        now: Timestamp,
        caps: SessionCaps,
    ) -> Result<Received, StoreError>;
}

/// The registry of a verified web customer's conversations with one bot
/// (conversations plan, 3c). `owner` is always the customer's default
/// session, [`SessionId::web_owner`]: it holds the bot, so every lookup is per
/// bot. Only the `/v1/conversations` routes write it; the resolver reads
/// `state`.
///
/// Times are passed in: the store reads no clock.
#[async_trait]
pub trait Conversations: Send + Sync {
    /// Starts a conversation for `owner` with the next id never used by it,
    /// closed ones counted, unless `caps` refuses; both checked and stored
    /// under one lock. `title` is already checked by the caller.
    async fn open(
        &self,
        owner: &SessionId,
        title: Option<&str>,
        now: Timestamp,
        caps: ConversationCaps,
    ) -> Result<Opened, StoreError>;
    /// The default conversation first, then the open ones, newest activity
    /// first.
    async fn list(&self, owner: &SessionId) -> Result<Vec<ConversationRecord>, StoreError>;
    /// The state of one of `owner`'s conversations, `None` when it has none
    /// by that id.
    async fn state(
        &self,
        owner: &SessionId,
        conversation: &ConversationId,
    ) -> Result<Option<ConversationState>, StoreError>;
    /// Closes an open conversation of `owner`. `false` when it has no open
    /// one by that id.
    async fn close(
        &self,
        owner: &SessionId,
        conversation: &ConversationId,
        now: Timestamp,
    ) -> Result<bool, StoreError>;
}

/// One session as the page lists it (page plan 3i): when it began and last
/// moved, and what was said last. Its bot, channel and subject are
/// [`SessionId::parts`] of `session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionActivity {
    pub session: SessionId,
    /// The time of its first logged event.
    pub first_at: Timestamp,
    /// The time of its last logged event.
    pub last_at: Timestamp,
    /// How many turns its log holds.
    pub turns: u32,
    /// The last thing the customer or the bot said, at most 200 characters.
    pub last_text: String,
    /// The title a web conversation was started with; `None` without one,
    /// and for every session the conversations registry has no row for.
    pub title: Option<String>,
    /// The registry's state of a web conversation; `None` for every session
    /// the registry has no row for (a customer's default conversation
    /// included).
    pub state: Option<ConversationState>,
}

/// Which sessions [`SessionIndex::recent`] lists. Every field left `None`
/// matches every session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionFilter {
    /// Only this bot's sessions ([`crate::SessionParts::bot`]).
    pub bot: Option<String>,
    /// Only sessions on this channel ([`crate::SessionParts::channel`]).
    pub channel: Option<String>,
    /// Only this customer's sessions, as [`SessionId::contact`] gives it:
    /// `(channel, subject)`.
    pub contact: Option<(String, String)>,
    /// Only sessions whose last event is at or after this time: "active".
    pub since: Option<Timestamp>,
}

/// One customer as the page lists it (page plan 3k): a contact
/// `(channel, subject)`, [`SessionId::contact`] of their sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactActivity {
    pub channel: String,
    pub subject: String,
    /// The time of the first event of any of their sessions.
    pub first_at: Timestamp,
    /// The time of the last event of any of their sessions.
    pub last_at: Timestamp,
    /// The bots they wrote to, sorted, each once.
    pub bots: Vec<String>,
    /// How many sessions they have, over every bot and conversation.
    pub sessions: usize,
}

/// Which customers [`SessionIndex::contacts`] lists. Every field left `None`
/// matches every customer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContactFilter {
    /// Only customers on this channel.
    pub channel: Option<String>,
    /// Only customers whose subject starts with this text.
    pub subject_prefix: Option<String>,
    /// Only customers whose last event is at or after this time.
    pub since: Option<Timestamp>,
}

/// A session's messages the inbox still holds unanswered (page plan 3k's
/// badges), counted as [`Outcome`] names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenMessages {
    pub session: SessionId,
    /// Stored, not yet handed to its bot ([`Outcome::Waiting`]).
    pub waiting: usize,
    /// Handed to its bot and not answered yet ([`Outcome::Running`]).
    pub answering: usize,
    /// Given up with no reply on record ([`Outcome::GaveUp`]).
    pub not_answered: usize,
}

/// One bot's line on the page's home (page plan 1, 3k).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotOverview {
    pub bot: String,
    /// Its sessions whose last event is at or after the `since` asked.
    pub active: usize,
    /// Its messages stored and not yet handed to it.
    pub waiting: usize,
}

/// What the page reads about sessions and customers (page plan 3i), kept by
/// the store beside its log. Read-only.
///
/// Lists page by key: `before` is the key of the last row of the previous
/// page, and a list is newest first, at most `limit` rows. Every read is an
/// index range of at most `limit + 1` rows.
#[async_trait]
pub trait SessionIndex: Send + Sync {
    /// Sessions matching `filter`, newest `last_at` first, then by session id
    /// descending; after `before`, the `(last_at, session)` of the last row
    /// already shown.
    async fn recent(
        &self,
        filter: &SessionFilter,
        before: Option<(Timestamp, SessionId)>,
        limit: usize,
    ) -> Result<Vec<SessionActivity>, StoreError>;
    /// One session's line, `None` when it has logged nothing.
    async fn activity(&self, session: &SessionId) -> Result<Option<SessionActivity>, StoreError>;
    /// A session's log as a person reads it, at most `limit` events before
    /// `before` (the newest when `None`), oldest first. Only what the
    /// customer wrote (`UserSaid`), what the bot said (`Said`, `Replied`)
    /// and that a reply failed (`ReplyFailed`): never a tool's arguments, a
    /// model call or a check.
    async fn transcript(
        &self,
        session: &SessionId,
        before: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<Event>, StoreError>;
    /// Customers matching `filter`, newest `last_at` first, then by
    /// `(channel, subject)` descending; after `before`, the `(last_at,
    /// channel, subject)` of the last row already shown.
    async fn contacts(
        &self,
        filter: &ContactFilter,
        before: Option<(Timestamp, String, String)>,
        limit: usize,
    ) -> Result<Vec<ContactActivity>, StoreError>;
    /// The inbox's unanswered messages of each of `sessions` that has any;
    /// a session with none is left out.
    async fn open_messages(&self, sessions: &[SessionId]) -> Result<Vec<OpenMessages>, StoreError>;
    /// One line per bot of `bots`, in that order, counts 0 included;
    /// `active` counts sessions whose last event is at or after `since`.
    async fn overview(
        &self,
        bots: &[String],
        since: Timestamp,
    ) -> Result<Vec<BotOverview>, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::{SideEffect, ToolOutput};
    use crate::value::Trust;

    /// Every reason a row was given up reads back from the word stored for
    /// it, no two share a word, and a word nothing wrote is no reason.
    #[test]
    fn a_reason_given_up_reads_back_from_its_stored_word() {
        let words: std::collections::HashSet<_> =
            GaveUp::ALL.iter().map(|why| why.as_str()).collect();
        assert_eq!(words.len(), GaveUp::ALL.len());
        // A new reason fails to compile here until it has a place in `ALL`,
        // which is what `parse` reads.
        let place = |why: GaveUp| match why {
            GaveUp::TooManyTries => 0,
            GaveUp::TooOld => 1,
            GaveUp::AlreadyActed => 2,
            GaveUp::Overtaken => 3,
            GaveUp::ReplyNotDelivered => 4,
        };
        for (i, why) in GaveUp::ALL.into_iter().enumerate() {
            assert_eq!(place(why), i, "{why:?}");
        }
        for why in GaveUp::ALL {
            assert_eq!(GaveUp::parse(why.as_str()), Some(why));
        }
        assert_eq!(GaveUp::parse("TooOld"), None);
        assert_eq!(GaveUp::parse(""), None);
    }

    /// The port is used as `Arc<dyn Inbox>` across crates.
    #[test]
    fn the_inbox_is_object_safe() {
        fn takes(_: Option<std::sync::Arc<dyn Inbox>>) {}
        takes(None);
        let claim = Claim::GaveUp(GaveUp::Overtaken);
        assert_ne!(claim, Claim::Run);
        assert_ne!(
            Claim::Resend { text: "a".into() },
            Claim::Resend { text: "b".into() }
        );
    }

    /// The page reads the index as `Arc<dyn SessionIndex>` (page plan 3j).
    #[test]
    fn the_session_index_is_object_safe() {
        fn takes(_: Option<std::sync::Arc<dyn SessionIndex>>) {}
        takes(None);
        assert_eq!(SessionFilter::default().bot, None);
        assert_eq!(ContactFilter::default().subject_prefix, None);
    }

    struct Dummy(ActionSpec);

    #[async_trait]
    impl Tool for Dummy {
        fn spec(&self) -> &ActionSpec {
            &self.0
        }
        async fn call(
            &self,
            _a: &serde_json::Value,
            _c: &ToolCtx,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput {
                summary: "ok".into(),
                artifact: None,
                trust: Trust::System,
            })
        }
    }

    #[test]
    fn tool_is_object_safe() {
        let spec = ActionSpec {
            name: "dummy".into(),
            description: "d".into(),
            args_schema: serde_json::json!({}),
            side_effect: SideEffect::Pure,
            residual_policy: Default::default(),
            dedupe_tag: None,
        };
        let t: Box<dyn Tool> = Box::new(Dummy(spec));
        assert_eq!(t.spec().name, "dummy");
    }

    struct AlwaysDeny;
    impl Guard for AlwaysDeny {
        fn name(&self) -> &str {
            "always_deny"
        }
        fn check(&self, _p: &ClassifiedProposal, ctx: &GuardCtx) -> Verdict {
            Verdict::Deny {
                reason: format!("turn {}", ctx.turn),
            }
        }
    }

    #[test]
    fn guard_sees_typed_ctx() {
        let spec = ActionSpec {
            name: "x".into(),
            description: "d".into(),
            args_schema: serde_json::json!({}),
            side_effect: SideEffect::Pure,
            residual_policy: Default::default(),
            dedupe_tag: None,
        };
        let fired = std::collections::HashSet::new();
        let ctx = GuardCtx {
            spec: &spec,
            turn: 3,
            confirmed_this_turn: false,
            fired_actions: &fired,
            pending_confirmation: None,
        };
        let p = ClassifiedProposal {
            proposal: Proposal {
                rationale: "".into(),
                action: "x".into(),
                args: serde_json::json!({}),
            },
            args: vec![],
        };
        let g: Box<dyn Guard> = Box::new(AlwaysDeny);
        assert!(matches!(g.check(&p, &ctx), Verdict::Deny { reason } if reason == "turn 3"));
    }
}
