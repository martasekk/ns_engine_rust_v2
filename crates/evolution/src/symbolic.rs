//! Symbolic lane (spec M5 §3.2): deterministic patches proposed from mined
//! signatures and gated by replay — the patch must flip its own evidence and
//! must not change any other baseline-clean recording.
use crate::ledger::Evidence;
use crate::mine::{Signature, SignatureKind};
use crate::pass::PassConfig;
use nscore::{ActionSpec, AliasAction, Event, EventKind, LearnedRules, NormalizeArg, SessionId};
use nsengine::replay::{diff, normalize, replay_with, ReplayOptions};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Patch {
    NormalizeArg(NormalizeArg),
    AliasAction(AliasAction),
}

impl Patch {
    /// "sha256:" + hex(sha256(canonical json)) — the ledger key.
    pub fn hash(&self) -> String {
        let json = serde_json::to_string(self).expect("patch serializes");
        format!("sha256:{:x}", Sha256::digest(json.as_bytes()))
    }
    /// Push unless an equal rule already exists.
    pub fn apply_to(&self, rules: &mut LearnedRules) {
        match self {
            Patch::NormalizeArg(n) => {
                if !rules.normalize_arg.contains(n) {
                    rules.normalize_arg.push(n.clone());
                }
            }
            Patch::AliasAction(a) => {
                if !rules.alias_action.contains(a) {
                    rules.alias_action.push(a.clone());
                }
            }
        }
    }
    /// The action a flipped evidence line must show as `ToolCalled`.
    pub fn expected_call(&self) -> &str {
        match self {
            Patch::NormalizeArg(n) => &n.action,
            Patch::AliasAction(a) => &a.to,
        }
    }
    pub fn summary(&self) -> String {
        match self {
            Patch::NormalizeArg(n) => format!(
                "normalize_arg {}.{} [{}]",
                n.action,
                n.arg,
                n.ops
                    .iter()
                    .map(|o| o.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Patch::AliasAction(a) => format!("alias_action {} -> {}", a.from, a.to),
        }
    }
}

/// Symbolic-lane signatures → patches, deduped by equality with evidence
/// merged; input order kept.
pub fn propose_patches(sigs: &[Signature]) -> Vec<(Patch, Vec<Evidence>)> {
    let mut out: Vec<(Patch, Vec<Evidence>)> = Vec::new();
    for s in sigs {
        let patch = match &s.kind {
            SignatureKind::MalformedArg { action, arg, ops } => Patch::NormalizeArg(NormalizeArg {
                action: action.clone(),
                arg: arg.clone(),
                ops: ops.clone(),
            }),
            SignatureKind::IllegalNearTool {
                proposed,
                candidate,
            } => Patch::AliasAction(AliasAction {
                from: proposed.clone(),
                to: candidate.clone(),
            }),
            _ => continue,
        };
        let ev = Evidence {
            session: s.session.0.clone(),
            turn: s.turn,
            event_id: s.event_id.0,
        };
        match out.iter_mut().find(|(p, _)| *p == patch) {
            Some((_, evs)) => evs.push(ev),
            None => out.push((patch, vec![ev])),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct SymbolicVerdict {
    pub accepted: bool,
    pub flipped: usize,
    pub not_flipped: usize,
    pub regressions: usize,
    /// Sessions that already diverge from their recording under `base`;
    /// they cannot witness a regression and are not counted.
    pub skipped_baseline: usize,
    pub detail: String,
}

pub type Recorded = (SessionId, Vec<Event>);

pub async fn verify_patch(
    patch: &Patch,
    evidence: &[Evidence],
    sessions: &[Recorded],
    base: &LearnedRules,
    known_specs: &[ActionSpec],
    regression_cap: usize,
) -> SymbolicVerdict {
    let cfg = PassConfig {
        regression_replay_cap: regression_cap,
        ..PassConfig::default()
    };
    verify_patch_with(patch, evidence, sessions, base, known_specs, &cfg).await
}

/// `verify_patch` for one company: the regression cap, and the flow and labels a recording with
/// chat elements is replayed under, come from `cfg`.
pub(crate) async fn verify_patch_with(
    patch: &Patch,
    evidence: &[Evidence],
    sessions: &[Recorded],
    base: &LearnedRules,
    known_specs: &[ActionSpec],
    cfg: &PassConfig,
) -> SymbolicVerdict {
    let regression_cap = cfg.regression_replay_cap;
    let mut candidate = base.clone();
    patch.apply_to(&mut candidate);
    let mut v = SymbolicVerdict {
        accepted: false,
        flipped: 0,
        not_flipped: 0,
        regressions: 0,
        skipped_baseline: 0,
        detail: String::new(),
    };
    let want = format!("ToolCalled {}", patch.expected_call());

    // 1. Flip check on every evidence pointer: under the candidate rules the
    //    rejected line must become the expected tool call.
    for ev in evidence {
        let Some((sid, recorded)) = sessions.iter().find(|(s, _)| s.0 == ev.session) else {
            v.not_flipped += 1;
            v.detail
                .push_str(&format!("evidence session {} not loaded; ", ev.session));
            continue;
        };
        let Some(idx) = recorded.iter().position(|e| e.id.0 == ev.event_id) else {
            v.not_flipped += 1;
            continue;
        };
        let opts = |rules| opts(rules, known_specs, true, recorded, cfg);
        match replay_with(sid.clone(), recorded, opts(&candidate)).await {
            Ok(r) => {
                let lines = normalize(&r.events);
                if lines.get(idx).map(|l| l == &want).unwrap_or(false) {
                    v.flipped += 1;
                } else {
                    v.not_flipped += 1;
                    v.detail.push_str(&format!(
                        "{}@{}: {} (wanted {want}); ",
                        ev.session,
                        idx,
                        lines.get(idx).cloned().unwrap_or_default()
                    ));
                }
            }
            Err(e) => {
                v.not_flipped += 1;
                v.detail
                    .push_str(&format!("{}: replay error {e}; ", ev.session));
            }
        }
    }

    // 2. Regression check on every other session, baseline-clean ones only.
    let evidence_sessions: std::collections::HashSet<&str> =
        evidence.iter().map(|e| e.session.as_str()).collect();
    for (sid, recorded) in sessions
        .iter()
        .filter(|(s, _)| !evidence_sessions.contains(s.0.as_str()))
        .take(regression_cap)
    {
        let opts = |rules| opts(rules, known_specs, false, recorded, cfg);
        let baseline = match replay_with(sid.clone(), recorded, opts(base)).await {
            Ok(r) => diff(recorded, &r.events).is_ok(),
            Err(_) => false,
        };
        if !baseline {
            v.skipped_baseline += 1;
            continue;
        }
        let same = match replay_with(sid.clone(), recorded, opts(&candidate)).await {
            Ok(r) => diff(recorded, &r.events).is_ok(),
            Err(_) => false,
        };
        if !same {
            v.regressions += 1;
            v.detail.push_str(&format!("regression in {}; ", sid.0));
        }
    }

    v.accepted = v.flipped >= 1 && v.regressions == 0;
    v
}

fn opts(
    rules: &LearnedRules,
    specs: &[ActionSpec],
    synthetic_ok: bool,
    recorded: &[Event],
    cfg: &PassConfig,
) -> ReplayOptions {
    // A recording that offered or answered an element ran with chat elements on, under the
    // company's flow and labels (chat-elements plan, CE-2c). One with none replays as it always
    // has, with no flow: production recordings made before the switch stay baseline-clean.
    let elements = recorded.iter().any(|e| {
        matches!(
            e.kind,
            EventKind::Offered { .. } | EventKind::Answered { .. }
        )
    });
    ReplayOptions {
        learned: Arc::new(rules.clone()),
        extra_guards: vec![],
        known_specs: specs.to_vec(),
        synthetic_ok_for_new_calls: synthetic_ok,
        // The evolution pass replays production sessions, which run at most one flow and no
        // classifier (flow-switching plan, D4 and D5), so there is no decision to read back.
        flows: None,
        flow: cfg.flow.clone().filter(|_| elements),
        labels: cfg.labels.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mine::{mine, Signature, SignatureKind};
    use nscore::*;
    use nsengine::script::{EchoTool, ScriptedEmitter};
    use nsengine::store::{InMemoryStore, NoopConsolidator};
    use nsengine::turn::{Engine, EngineConfig};
    use std::sync::Arc;

    struct Closed;
    #[async_trait::async_trait]
    impl Channel for Closed {
        async fn recv(&self) -> Result<Incoming, ChannelError> {
            Err(ChannelError::Closed)
        }
        async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), ChannelError> {
            Ok(())
        }
    }

    /// Record one session: each proposal list entry is one turn's first proposal.
    async fn record(name: &str, turns: Vec<Proposal>, guards: Vec<Box<dyn Guard>>) -> Recorded {
        let store = Arc::new(InMemoryStore::new());
        let sid = SessionId(name.into());
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(ScriptedEmitter::new(turns.clone())));
        b.set_memory(store.clone());
        b.set_channel(Box::new(Closed));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        for g in guards {
            b.add_guard(g);
        }
        let e = Engine::with_clock(
            b.build().unwrap(),
            EngineConfig::default(),
            Box::new(|| Timestamp(1)),
        );
        for i in 0..turns.len() {
            e.run_turn(Incoming::text(sid.clone(), format!("turn {i}")))
                .await
                .unwrap();
        }
        (sid, store.load(&SessionId(name.into())).await.unwrap())
    }

    fn typo() -> Proposal {
        Proposal {
            rationale: "".into(),
            action: "eko".into(),
            args: serde_json::json!({"text": "hi"}),
        }
    }
    fn good() -> Proposal {
        Proposal {
            rationale: "".into(),
            action: "echo".into(),
            args: serde_json::json!({"text": "hi"}),
        }
    }
    fn specs() -> Vec<ActionSpec> {
        vec![EchoTool::new().spec().clone()]
    }

    #[test]
    fn propose_dedupes_by_hash_and_merges_evidence() {
        let sig = |id: u64| Signature {
            session: SessionId("s".into()),
            turn: 1,
            event_id: EventId(id),
            kind: SignatureKind::IllegalNearTool {
                proposed: "eko".into(),
                candidate: "echo".into(),
            },
        };
        let note = Signature {
            session: SessionId("s".into()),
            turn: 1,
            event_id: EventId(9),
            kind: SignatureKind::FallbackReply,
        };
        let out = propose_patches(&[sig(3), note, sig(7)]);
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0].0, Patch::AliasAction(a) if a.from == "eko" && a.to == "echo"));
        assert_eq!(
            out[0].1.iter().map(|e| e.event_id).collect::<Vec<_>>(),
            vec![3, 7]
        );
        assert!(out[0].0.hash().starts_with("sha256:"));
        assert_eq!(out[0].0.summary(), "alias_action eko -> echo");
    }

    #[tokio::test]
    async fn alias_patch_flips_its_evidence_and_passes_a_clean_regression_set() {
        let bad = record("bad", vec![typo()], vec![]).await;
        let clean = record("clean", vec![good()], vec![]).await;
        let sigs = mine(&bad.0, &bad.1, &specs());
        let (patch, evidence) = propose_patches(&sigs).remove(0);
        let v = verify_patch(
            &patch,
            &evidence,
            &[bad.clone(), clean.clone()],
            &LearnedRules::default(),
            &specs(),
            200,
        )
        .await;
        assert!(v.accepted, "{}", v.detail);
        assert_eq!((v.flipped, v.regressions, v.skipped_baseline), (1, 0, 0));
    }

    #[tokio::test]
    async fn a_patch_that_changes_another_recording_is_rejected() {
        // "eko" was recorded as illegal in BOTH sessions, but the second one
        // is not evidence (we pass only the first as evidence): aliasing it
        // changes that recording → regression.
        let bad = record("bad", vec![typo()], vec![]).await;
        let other = record("other", vec![typo()], vec![]).await;
        let sigs = mine(&bad.0, &bad.1, &specs());
        let (patch, evidence) = propose_patches(&sigs).remove(0);
        let v = verify_patch(
            &patch,
            &evidence,
            &[bad.clone(), other.clone()],
            &LearnedRules::default(),
            &specs(),
            200,
        )
        .await;
        assert!(!v.accepted);
        assert_eq!(v.regressions, 1);
    }

    #[tokio::test]
    async fn a_patch_that_does_not_flip_its_evidence_is_rejected() {
        // With no known specs the alias target "echo" has no double in replay,
        // so the rewritten proposal is still illegal: the line does not flip.
        let bad = record("bad", vec![typo()], vec![]).await;
        let sigs = mine(&bad.0, &bad.1, &specs());
        let (patch, evidence) = propose_patches(&sigs).remove(0);
        let v = verify_patch(
            &patch,
            &evidence,
            std::slice::from_ref(&bad),
            &LearnedRules::default(),
            &[],
            200,
        )
        .await;
        assert!(!v.accepted);
        assert_eq!((v.flipped, v.not_flipped), (0, 1));
    }

    #[tokio::test]
    async fn composition_verifies_against_base_plus_patch() {
        // Base already aliases eko→echo; a second, identical patch flips
        // nothing new but must not regress.
        let bad = record("bad", vec![typo()], vec![]).await;
        let base = LearnedRules {
            alias_action: vec![AliasAction {
                from: "eko".into(),
                to: "echo".into(),
            }],
            ..Default::default()
        };
        let sigs = mine(&bad.0, &bad.1, &specs());
        let (patch, evidence) = propose_patches(&sigs).remove(0);
        let v = verify_patch(
            &patch,
            &evidence,
            std::slice::from_ref(&bad),
            &base,
            &specs(),
            200,
        )
        .await;
        assert_eq!(v.flipped, 1);
        assert_eq!(v.regressions, 0);
    }

    /// An irreversible tool, so its proposal is staged behind Confirm and Cancel.
    struct Wipe(ActionSpec);

    #[async_trait::async_trait]
    impl Tool for Wipe {
        fn spec(&self) -> &ActionSpec {
            &self.0
        }
        async fn call(
            &self,
            _a: &serde_json::Value,
            _c: &ToolCtx,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput {
                summary: "wiped".into(),
                artifact: None,
                trust: Trust::System,
            })
        }
    }

    fn wipe_spec() -> ActionSpec {
        ActionSpec {
            name: "wipe".into(),
            description: "wipe the order".into(),
            args_schema: serde_json::json!({"type": "object", "properties": {}}),
            side_effect: SideEffect::Irreversible,
            residual_policy: Default::default(),
            dedupe_tag: None,
        }
    }

    /// One flow whose two details have inputs and unlock `wipe`.
    fn form_flow() -> nscore::flow::FlowDef {
        serde_json::from_value(serde_json::json!({
            "id": "returns", "version": 1, "description": "Returns.",
            "roles": {"order": "order.number", "email": "customer.email"},
            "required_roles": ["order", "email"],
            "actions": [{
                "name": "drop", "component": "wipe", "reads": [], "writes": [],
                "write_scope": "conversation", "args": {},
                "when": {"when": "roles_filled", "value": ["order", "email"]}
            }],
            "fast_path": [], "reply_template": null,
            "inputs": {
                "order": {"label": "Order number", "input": {"type": "text"}},
                "email": {"label": "Email", "input": {"type": "email"}}
            }
        }))
        .unwrap()
    }

    fn czech() -> nscore::chat::Labels {
        nscore::chat::Labels {
            confirm: "Potvrdit".into(),
            cancel: "Zrušit".into(),
            ..Default::default()
        }
    }

    /// A company with elements on, its one flow and its own labels: turn 1 offers the form, turn 2
    /// answers it and stages `wipe` behind the company's Confirm and Cancel; turn 3 confirms.
    async fn record_with_elements(flow: &Arc<nscore::flow::FlowDef>) -> Recorded {
        let store = Arc::new(InMemoryStore::new());
        let sid = SessionId("elements".into());
        let mut b = HarnessBuilder::new();
        let respond = |answer: &str| Emission {
            proposal: Proposal {
                rationale: "".into(),
                action: "respond_directly".into(),
                args: serde_json::json!({}),
            },
            answer: Some(answer.into()),
            say: None,
        };
        b.set_emitter(Box::new(ScriptedEmitter::answering(vec![
            respond("Please fill in the form."),
            Emission {
                proposal: Proposal {
                    rationale: "".into(),
                    action: "wipe".into(),
                    args: serde_json::json!({}),
                },
                answer: None,
                say: None,
            },
        ])));
        b.set_memory(store.clone());
        b.set_channel(Box::new(Closed));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        b.add_tool(Arc::new(Wipe(wipe_spec())));
        let cfg = EngineConfig {
            flow: Some(flow.clone()),
            chat_elements: true,
            labels: czech(),
            ..EngineConfig::default()
        };
        let e = Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(1)));
        e.run_turn(Incoming::text(sid.clone(), "send it back".into()))
            .await
            .unwrap();
        e.run_turn(Incoming {
            answer: Some(nscore::chat::Answer {
                element: nscore::chat::ElementId("1-1".into()),
                given: nscore::chat::Given::Form(
                    [("order", "ZR-1001"), ("email", "jana@example.com")]
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                ),
            }),
            ..Incoming::text(sid.clone(), "(form)".into())
        })
        .await
        .unwrap();
        // The press reads as the company's own label.
        e.run_turn(Incoming {
            answer: Some(nscore::chat::Answer {
                element: nscore::chat::ElementId("2-1".into()),
                given: nscore::chat::Given::Choice("confirm".into()),
            }),
            ..Incoming::text(sid.clone(), "Potvrdit".into())
        })
        .await
        .unwrap();
        let events = store.load(&sid).await.unwrap();
        assert!(events
            .iter()
            .any(|e| matches!(&e.kind, EventKind::ToolCalled { action, .. } if action == "wipe")));
        let offered = events
            .iter()
            .filter(|e| matches!(e.kind, EventKind::Offered { .. }))
            .count();
        assert_eq!(offered, 2, "the form, then Potvrdit / Zrušit");
        (sid, events)
    }

    /// Chat-elements plan, CE-2c: a recording made with elements on replays under the company's
    /// flow and labels, so it is a regression witness rather than skipped as already diverging.
    /// Without them it would be skipped, as each line below shows.
    #[tokio::test]
    async fn a_recording_with_elements_is_checked_under_its_companys_flow_and_labels() {
        let flow = Arc::new(form_flow());
        let recorded = record_with_elements(&flow).await;
        let other = record("plain", vec![good()], vec![]).await;
        let patch = Patch::AliasAction(AliasAction {
            from: "eko".into(),
            to: "echo".into(),
        });
        let mut specs = specs();
        specs.push(wipe_spec());
        let skipped = |cfg: PassConfig| {
            let sessions = [recorded.clone(), other.clone()];
            let specs = specs.clone();
            let patch = patch.clone();
            async move {
                let v = verify_patch_with(
                    &patch,
                    &[],
                    &sessions,
                    &LearnedRules::default(),
                    &specs,
                    &cfg,
                )
                .await;
                assert_eq!(v.regressions, 0, "{}", v.detail);
                v.skipped_baseline
            }
        };
        let company = PassConfig {
            flow: Some(flow.clone()),
            labels: czech(),
            ..PassConfig::default()
        };
        assert_eq!(skipped(company).await, 0, "the company's flow and labels");
        assert_eq!(skipped(PassConfig::default()).await, 1, "no flow");
        let default_labels = PassConfig {
            flow: Some(flow.clone()),
            ..PassConfig::default()
        };
        assert_eq!(skipped(default_labels).await, 1, "the default labels");
    }
}
