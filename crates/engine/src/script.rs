use async_trait::async_trait;
use nscore::{
    ActionSpec, ClassifiedProposal, Emission, EmitError, Emitter, EmitterContext, Guard, GuardCtx,
    LegalActionSet, Proposal, SideEffect, Tool, ToolCtx, ToolError, ToolOutput, Trust, Verdict,
};
use std::collections::VecDeque;
use std::sync::Mutex;

/// Pops proposals front-to-back; when exhausted, always proposes "respond_directly".
/// If a popped proposal's action is not legal, it is returned anyway —
/// the ENGINE must reject it (that's what we're testing).
pub struct ScriptedEmitter {
    queue: Mutex<VecDeque<Emission>>,
}

impl ScriptedEmitter {
    pub fn new(proposals: Vec<Proposal>) -> Self {
        Self::answering(
            proposals
                .into_iter()
                .map(|proposal| Emission {
                    proposal,
                    answer: None,
                    say: None,
                })
                .collect(),
        )
    }

    /// M12 T4.4a: a script whose entries may answer instead of acting, for
    /// the chat-tier act-or-answer path. `new` is this with every `answer`
    /// set to `None`, which is what every test written before M12 gets.
    pub fn answering(emissions: Vec<Emission>) -> Self {
        Self {
            queue: Mutex::new(emissions.into()),
        }
    }

    fn pop(&self) -> Emission {
        let popped = self
            .queue
            .lock()
            .expect("scripted emitter lock")
            .pop_front();
        popped.unwrap_or_else(|| Emission {
            proposal: Proposal {
                rationale: "nothing left to do".into(),
                action: "respond_directly".into(),
                args: serde_json::json!({}),
            },
            answer: None,
            say: None,
        })
    }
}

#[async_trait]
impl Emitter for ScriptedEmitter {
    async fn propose(
        &self,
        _ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        Ok(self.pop().proposal)
    }

    async fn propose_or_answer(
        &self,
        ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Emission, EmitError> {
        let mut emission = self.pop();
        // A script that ends the turn without saying what to say answers
        // with the trace, which is what `ScriptedReplier` did before the
        // second model went (2026-09-14). It is the same double in the same
        // place: the trace is what the reply was always narrated from, and
        // the emitter is now the thing holding it.
        if emission.answer.is_none() && emission.proposal.action == "respond_directly" {
            emission.answer = Some(format!("TRACE:\n{}", ctx.trace_so_far.join("\n")));
        }
        Ok(emission)
    }
}

/// Router double pinned to one tier: every input routes there, whatever its
/// words, a pending confirmation or the previous turn say.
///
/// `tools` is always `None`, which at `Task` and `Deep` means every registered
/// tool rides the turn. At `Chat` the same `None` means no registered tools,
/// because that is what `None` means on a chat route (see [`Route::tools`]).
///
/// For an eval arm that asks what a tier would have shown, without arranging
/// cues that happen to land there (retrieval split eval, `ns-app eval-recall`).
pub struct FixedTier(pub nscore::Tier);

impl crate::router::Router for FixedTier {
    fn route(&self, _input: &crate::router::RouteInput<'_>) -> crate::router::Route {
        crate::router::Route {
            tier: self.0,
            cues: vec![format!("fixed {}", self.0.as_str())],
            tools: None,
        }
    }
}

/// Summarizer double: returns a fixed topic naming the range it was given
/// and records every input it saw (previous present?, first and last turn).
#[derive(Default)]
pub struct ScriptedSummarizer {
    /// Shared with the test that owns the engine.
    pub calls: std::sync::Arc<Mutex<Vec<(bool, u32, u32)>>>,
    /// When set, every call fails with this transport detail.
    pub fail_with: Option<String>,
}

#[async_trait]
impl nscore::Summarizer for ScriptedSummarizer {
    async fn summarize(
        &self,
        input: nscore::SummaryInput<'_>,
    ) -> Result<Option<nscore::SummaryDraft>, nscore::SummarizeError> {
        if let Some(detail) = &self.fail_with {
            return Err(nscore::SummarizeError::Transport(detail.clone()));
        }
        let first = input.records.first().map(|r| r.turn).unwrap_or(0);
        let last = input.records.last().map(|r| r.turn).unwrap_or(0);
        self.calls.lock().expect("scripted summarizer lock").push((
            input.previous.is_some(),
            first,
            last,
        ));
        Ok(Some(nscore::SummaryDraft {
            topic: format!("scripted summary of turns {first}-{last}"),
            established: input.records.iter().map(|r| r.user.clone()).collect(),
            open: vec![],
        }))
    }
}

/// Pure tool "echo": args {"text": string} -> summary = "echo: <text>".
pub struct EchoTool {
    spec: ActionSpec,
}

impl EchoTool {
    pub fn new() -> Self {
        Self {
            spec: ActionSpec {
                name: "echo".into(),
                description: "echo text back".into(),
                args_schema: serde_json::json!({
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"]
                }),
                side_effect: SideEffect::Pure,
                residual_policy: Default::default(),
                dedupe_tag: None,
            },
        }
    }
}

impl Default for EchoTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for EchoTool {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }

    async fn call(
        &self,
        args: &serde_json::Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutput, ToolError> {
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or(ToolError::Failed {
                kind: "bad_args".into(),
                detail: "missing text".into(),
            })?;
        Ok(ToolOutput {
            summary: format!("echo: {text}"),
            artifact: None,
            trust: Trust::System,
        })
    }
}

/// Guard that denies a named action with a fixed reason.
pub struct DenyAction {
    pub action: String,
    pub reason: String,
}

impl Guard for DenyAction {
    fn name(&self) -> &str {
        "deny_action"
    }

    fn check(&self, p: &ClassifiedProposal, _ctx: &GuardCtx) -> Verdict {
        if p.proposal.action == self.action {
            Verdict::Deny {
                reason: self.reason.clone(),
            }
        } else {
            Verdict::Allow
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::*;

    fn legal_echo() -> LegalActionSet {
        LegalActionSet {
            actions: vec![EchoTool::new().spec().clone()],
        }
    }

    fn ctx() -> EmitterContext {
        EmitterContext {
            facts: vec![],
            summary: None,
            window: vec![],
            caps: Default::default(),
            user_text: "".into(),
            obligations: vec![],
            trace_so_far: vec![],
            pending_confirmation: false,
            rejections_this_turn: vec![],
            guidance: vec![],
            budget_line: None,
            usage: None,
            answer: None,
        }
    }

    #[tokio::test]
    async fn scripted_emitter_pops_then_responds_directly() {
        let e = ScriptedEmitter::new(vec![Proposal {
            rationale: "r".into(),
            action: "echo".into(),
            args: serde_json::json!({"text":"hi"}),
        }]);
        let p1 = e.propose(ctx(), &legal_echo()).await.unwrap();
        assert_eq!(p1.action, "echo");
        let p2 = e.propose(ctx(), &legal_echo()).await.unwrap();
        assert_eq!(p2.action, "respond_directly");
    }

    /// `answering` is how a script says what the reply should be. A script
    /// that ends the turn without saying answers with the trace instead —
    /// which is what the scripted *replier* did before the second model went
    /// (2026-09-14), and is why the tests that used to set one did not have
    /// to be told what to answer.
    #[tokio::test]
    async fn a_scripted_emission_can_answer_instead_of_acting() {
        let e = ScriptedEmitter::answering(vec![Emission {
            proposal: Proposal {
                rationale: "answered".into(),
                action: "respond_directly".into(),
                args: serde_json::json!({}),
            },
            answer: Some("it is 10:41".into()),
            say: None,
        }]);
        let first = e.propose_or_answer(ctx(), &legal_echo()).await.unwrap();
        assert_eq!(first.answer.as_deref(), Some("it is 10:41"));
        assert_eq!(first.proposal.action, "respond_directly");
        // Exhausted, it ends the turn and narrates the trace.
        let second = e.propose_or_answer(ctx(), &legal_echo()).await.unwrap();
        assert_eq!(second.proposal.action, "respond_directly");
        assert!(
            second
                .answer
                .as_deref()
                .is_some_and(|a| a.starts_with("TRACE:")),
            "an unscripted ending answers with the trace: {:?}",
            second.answer
        );

        // A script that is still acting answers nothing: the text belongs to
        // the call that ends the turn.
        let plain = ScriptedEmitter::new(vec![Proposal {
            rationale: "r".into(),
            action: "echo".into(),
            args: serde_json::json!({"text":"hi"}),
        }]);
        let emission = plain.propose_or_answer(ctx(), &legal_echo()).await.unwrap();
        assert_eq!(emission.answer, None);
        assert_eq!(emission.proposal.action, "echo");
    }

    #[tokio::test]
    async fn echo_tool_echoes() {
        let t = EchoTool::new();
        let out = t
            .call(
                &serde_json::json!({"text":"ahoj"}),
                &ToolCtx {
                    session: SessionId("s".into()),
                    artifacts: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(out.summary, "echo: ahoj");
        assert_eq!(out.trust, Trust::System);
    }

    /// Whatever the message, the flags or the registered tools, the route is
    /// the pinned tier with no narrowing — even where `KeywordRouter` would
    /// have picked another tier.
    #[test]
    fn fixed_tier_routes_every_input_to_its_tier_with_every_tool() {
        use crate::router::{KeywordRouter, RouteInput, Router};
        let tools = vec!["get_time".to_string(), "echo".to_string()];
        let inputs = [
            ("ahoj", false, false),
            ("co jsem říkal minule?", false, false),
            ("klikni na tlačítko", false, true),
            ("ano", true, false),
            ("", false, false),
        ];
        for tier in [Tier::Chat, Tier::Task, Tier::Deep] {
            for (text, pending, used_tools) in inputs {
                let input = RouteInput {
                    user_text: text,
                    pending_confirmation: pending,
                    previous_turn_used_tools: used_tools,
                    tool_names: &tools,
                };
                let route = FixedTier(tier).route(&input);
                assert_eq!(route.tier, tier, "{text:?}");
                assert_eq!(route.tools, None, "{text:?}");
                assert_eq!(route.cues, vec![format!("fixed {}", tier.as_str())]);
            }
        }
        // The double differs from the real router where it matters: a
        // plain question is Chat to the keywords, Task to the pin.
        let plain = RouteInput {
            user_text: "ahoj",
            pending_confirmation: false,
            previous_turn_used_tools: false,
            tool_names: &tools,
        };
        assert_eq!(KeywordRouter::default().route(&plain).tier, Tier::Chat);
        assert_eq!(FixedTier(Tier::Task).route(&plain).tier, Tier::Task);
    }

    #[test]
    fn deny_guard_denies_only_named_action() {
        let g = DenyAction {
            action: "echo".into(),
            reason: "not today".into(),
        };
        let tool = EchoTool::new();
        let fired = std::collections::HashSet::new();
        let ctx = GuardCtx {
            spec: tool.spec(),
            turn: 1,
            confirmed_this_turn: false,
            fired_actions: &fired,
            pending_confirmation: None,
        };
        let cp = |action: &str| ClassifiedProposal {
            proposal: Proposal {
                rationale: "".into(),
                action: action.into(),
                args: serde_json::json!({}),
            },
            args: vec![],
        };
        assert!(matches!(g.check(&cp("echo"), &ctx), Verdict::Deny { .. }));
        assert!(matches!(g.check(&cp("other"), &ctx), Verdict::Allow));
    }
}
