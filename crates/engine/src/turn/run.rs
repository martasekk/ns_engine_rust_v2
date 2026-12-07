//! The turn loop.
//!
//! One pass of this loop is one model decision: project the log, build the
//! emitter context, ask for a proposal, and either settle the turn or run
//! the action and go round again. The steps are lettered in the order they
//! happen, and the phases they call into live in this module's siblings.

use super::accounting::last_proposal_ran;
use super::builtins::{Bookkeeping, Ctx, Step};
use super::diagnostics::explain_error;
use super::elements;
use super::gate::classify;
use super::legal::Offer;
use super::prompt::{Compose, Prompt};
use super::reply::{render_template, Draft, FALLBACK_REPLY};
use super::specs::*;
use super::{Engine, EngineError};
use crate::state::{fold, SessionState};
use nscore::{EventKind, EventLog, Incoming, RejectReason, ReplyPolicy};

impl Engine {
    /// One turn, answered in text: [`Engine::run_turn_full`]'s reply without its elements.
    pub async fn run_turn(&self, incoming: Incoming) -> Result<String, EngineError> {
        Ok(self.run_turn_full(incoming).await?.text)
    }

    /// The engine's labels on elements, for whoever sends the reply (chat-elements plan).
    pub(crate) fn labels(&self) -> &nscore::chat::Labels {
        &self.cfg.labels
    }

    /// One turn: its reply text and the elements the engine offers under it (chat-elements plan):
    /// at most one, chosen near the end of the turn, and none unless `chat_elements` is on.
    pub async fn run_turn_full(
        &self,
        incoming: Incoming,
    ) -> Result<nscore::chat::Reply, EngineError> {
        // Before anything is loaded or called: a capped run stops between
        // turns, with the message it could not afford left unanswered
        // rather than half answered.
        self.cap_reached()?;
        let sid = incoming.session.clone();
        let scope = (self.cfg.scope_for)(&sid);
        let stored = self.parts.memory.load(&sid).await?;
        let n_loaded = stored.len();
        let mut log = EventLog::from_events(sid.clone(), stored);
        // This turn's own sink for what its model calls cost (M7 T0.1). It
        // travels in every context the turn builds and is drained right
        // after each call, so a turn on another session running at the same
        // time cannot land its records on this one's `ModelCall`s
        // (multi-conversation plan Phase 1, findings §2.6).
        let usage = std::sync::Arc::new(nscore::UsageSink::new());

        let before = fold(log.events());
        let turn = before.turn + 1;
        let now = &self.clock;
        // One rules snapshot per turn: a driver may swap the set mid-session.
        let rules = self.cfg.learned.load_full();
        // Chat-elements plan: an answer to an element counts only against what the log says was
        // offered and is still live; anything else is the text the channel sent with it. Off, every
        // answer is text, so nothing here writes an event an older binary cannot read (C-D10).
        // A message that is only an option's number answers the one numbered choice live, and
        // keeps the raw text as `typed`, so a replay feeds that text and takes this path again.
        // A details answer (CE-2c) is read against the flow on as the turn begins, the live paused
        // flow, and the facts the scope holds; with the store silent, no details answer counts.
        let filled_at_start = self.filled_at_start(&scope).await;
        let details_at = elements::DetailsAt {
            on: self.flow_on_at_start(&before),
            paused: self
                .cfg
                .flows
                .as_deref()
                .filter(|set| set.len() > 1)
                .and_then(|set| set.get(&before.live_pause(set, turn)?.flow)),
            filled: filled_at_start.as_ref(),
        };
        let (accepted, typed) = match (&incoming.answer, self.cfg.chat_elements) {
            (_, false) => (None, None),
            (Some(a), true) => (
                elements::accept(&before, log.events(), turn, a, &details_at),
                None,
            ),
            (None, true) => {
                match elements::typed_choice(&before, log.events(), &incoming.text, &details_at)
                    .and_then(|a| elements::accept(&before, log.events(), turn, &a, &details_at))
                {
                    Some(a) => (Some(a), Some(incoming.text.clone())),
                    None => (None, None),
                }
            }
        };
        // What the turn reads as the message: an accepted answer's own label, composed from the
        // engine's offer rather than taken from the client.
        let user_text = accepted
            .as_ref()
            .map_or_else(|| incoming.text.clone(), |a| a.said.clone());
        log.append(
            turn,
            now(),
            EventKind::UserSaid {
                text: user_text.clone(),
            },
        );
        if let Some(a) = &accepted {
            log.append(
                turn,
                now(),
                EventKind::Answered {
                    answer: a.answer.clone(),
                    typed,
                },
            );
        }
        // A details answer's values are written now, by the engine, before the turn is routed or its
        // flow decided, so the flow's view already holds them and no model extracts them (CE-2c).
        if let Some(elements::Accepted {
            meaning: elements::Meaning::Details { fills, .. },
            ..
        }) = &accepted
        {
            let here = Here {
                sid: &sid,
                scope: &scope,
                turn,
                n_loaded,
            };
            self.remember_answer(&mut log, &here, now(), fills).await;
        }
        // A Confirm press runs the staged action on the first iteration, without asking the
        // emitter; a Cancel press leaves nothing to confirm this turn, so a model that proposes
        // `confirm_pending` anyway is refused as illegal.
        let meaning = accepted.map(|a| a.meaning);
        let (mut pressed_confirm, cancelled) = match &meaning {
            Some(elements::Meaning::Confirm {
                pending,
                proposal_of,
                proposal,
            }) => (Some((*pending, *proposal_of, proposal.clone())), false),
            Some(elements::Meaning::Cancel) => (None, true),
            Some(
                elements::Meaning::Resume { .. }
                | elements::Meaning::NotNow
                | elements::Meaning::Details { .. },
            )
            | None => (None, false),
        };
        // The lines a details answer adds to the flow note: the values it refused.
        let answer_lines: Vec<String> = match &meaning {
            Some(elements::Meaning::Details { invalid, .. }) => invalid.clone(),
            _ => Vec::new(),
        };
        // An answer that put a paused flow back on: nothing offers a flow back this turn.
        let resumed = meaning
            .as_ref()
            .is_some_and(elements::Meaning::resumes_a_paused_flow);

        // M7 Phase 3: what kind of turn this is, decided once and before any
        // model call, from the message and this turn's own history only.
        // Chat-elements plan: an accepted answer is a turn about doing something, whatever its
        // label says. A confirm or cancel needs nothing here: its confirmation is still pending,
        // which every router already reads.
        let routed = self.route_turn(
            &user_text,
            log.events(),
            turn,
            meaning
                .as_ref()
                .is_some_and(elements::Meaning::decides_the_flow),
        );
        let mut tier = routed.tier;
        // M10 T2.1: which registered tools ride this turn, chosen once here
        // and held across every iteration. `None` is the full set.
        //
        // Once per turn rather than once per iteration is the whole rule: a
        // set recomputed each pass would change the `tools` array under a
        // provider prefix cache and buy nothing, since nothing between two
        // iterations of one turn changes what the *message* asked for
        // (decision 2, 2026-09-11). Escalation below is the one thing
        // allowed to move it, and it only ever widens.
        let mut selected_tools = routed.tools.clone();
        // `Deep` runs the recall itself rather than waiting to be asked for
        // it. That is the saving: on a fifty-request day an emitter iteration
        // spent proposing `recall` is a request that bought no progress, and
        // the query the emitter would have passed is the user's own message.
        // Recorded as a real call rather than injected as prompt text, so it
        // enters the provenance index, carries its own trust, and replays.
        if tier == nscore::Tier::Deep {
            let args = serde_json::json!({ "query": user_text });
            let spec = recall_spec(self.cfg.schema_profile);
            let classified = classify(log.events(), &args, &spec, turn);
            let call_id = log
                .append(
                    turn,
                    now(),
                    EventKind::ToolCalled {
                        action: RECALL.into(),
                        args: classified,
                    },
                )
                .id;
            let outcome = self
                .recall_outcome(&sid, &scope, &user_text, turn, tier)
                .await;
            log.append(
                turn,
                now(),
                EventKind::ToolReturned {
                    call: call_id,
                    outcome,
                },
            );

            // M10 T3.6: exemplars — the nearest earlier *conversations*,
            // by cosine over their digests' stored vectors.
            //
            // A second call rather than more lines inside the recall return,
            // because it answers a different question: recall finds the line
            // that says the thing, an exemplar is a whole conversation shaped
            // like this one. Keeping them apart is also what lets `--ablate`
            // decide the default later — a knob folded into another step's
            // output cannot be turned off and measured.
            //
            // Off at `exemplars_max = 0`, which is every deployment today,
            // and the store returns nothing without an encoder, so this is
            // two comparisons on the ordinary path.
            if self.cfg.exemplars_max > 0 {
                let args = serde_json::json!({ "query": user_text });
                let spec = exemplars_spec();
                let classified = classify(log.events(), &args, &spec, turn);
                let call_id = log
                    .append(
                        turn,
                        now(),
                        EventKind::ToolCalled {
                            action: EXEMPLARS.into(),
                            args: classified,
                        },
                    )
                    .id;
                let outcome = self.exemplars_outcome(&sid, &scope, &user_text).await;
                log.append(
                    turn,
                    now(),
                    EventKind::ToolReturned {
                        call: call_id,
                        outcome,
                    },
                );
            }
        }

        // M10 T1.4: applicability, asked once per turn rather than per
        // iteration. A tool in the schema that cannot do anything is tokens
        // spent on a choice that can only fail — `forget_fact` and
        // `forget_all` were sent on all 21 recorded turns while the store
        // held zero facts (~216 tokens a turn), and `recall` was sent on
        // turn 1 (findings §8.1).
        //
        // This is store state deciding legality, which the narrowing below
        // deliberately avoids for *this turn's own* events. The difference
        // is that these two questions are answered before the loop and held
        // fixed across it, so an iteration cannot see the set change under
        // it; and both fail **open** — a store that errors keeps the tool.
        let scope_holds_facts = !self.cfg.prune_inapplicable
            || self
                .parts
                .memory
                .facts(&scope, "")
                .await
                .map(|f| !f.is_empty())
                .unwrap_or(true);
        // Recall is worth its schema when there is something out of sight:
        // turns older than the verbatim window, or an earlier conversation
        // in the same scope.
        let recall_applies =
            !self.cfg.prune_inapplicable || turn > self.cfg.window_turns as u32 || {
                self.cfg.recall_sessions > 0
                    && match self
                        .parts
                        .memory
                        .session_digests(&scope, self.cfg.recall_sessions + 1)
                        .await
                    {
                        Ok(digests) => digests.into_iter().any(|d| d.session != sid),
                        Err(_) => true,
                    }
            };

        // The flow's view of this turn (docs/flows-spec.md): the registered tools it offers and the details
        // it still needs. Asked here, before the loop, and again after every fact write inside it (step h),
        // so the detail that fills the last role unlocks its action on the very next iteration. A store error
        // here fails open like the two store questions above: the turn is not narrowed.
        //
        // With several flows, which one is on is decided first (FS-5): asked once per turn, before any
        // emitter call, and recorded, so the tool array stays fixed for the turn apart from step h.
        //
        // Owned and mutable, because an edge of the flow on can hand the turn to another flow right after
        // a tool returns (handoffs plan, FH-2).
        let mut decided = self
            .decide_flow(
                &mut log,
                &scope,
                &user_text,
                turn,
                &usage,
                meaning.as_ref().filter(|m| m.decides_the_flow()),
            )
            .await;
        let mut flow_offer = self.flow_view(&scope, decided.as_deref()).await;
        // What a paused flow needed as the turn began, so the nudge can tell the turn that completes it.
        let paused_at_start = self
            .paused_needs(log.events(), &scope, turn, decided.as_deref())
            .await;
        let nudge = self
            .pause_nudge(
                log.events(),
                &scope,
                turn,
                decided.as_deref(),
                paused_at_start.as_ref(),
                resumed,
            )
            .await;
        // The paused flow the latest note offers back, if it does: the continue / not now pair goes
        // under the reply on exactly the turns the note asks the question.
        let mut nudged = nudge.as_ref().map(|(flow, _)| flow.clone());
        let form = self.form_due(
            log.events(),
            turn,
            decided.as_deref(),
            flow_offer.as_ref(),
            nudged.is_some(),
        );
        let mut flow_note = self.flow_note(
            flow_offer.as_ref(),
            decided.as_deref(),
            nudge.map(|(_, line)| line),
            form,
            &answer_lines,
        );

        // What this turn accumulates as it goes: the refusals the emitter is
        // shown, the actions it may no longer propose, the calls that really
        // ran (see `builtins::Bookkeeping`).
        let mut book = Bookkeeping::default();
        let mut emit_failures: u32 = 0;
        let mut last_emit_error: Option<String> = None;
        // Whether the emitter ever produced a proposal this turn; decides
        // which fallback reason the user is given.
        let mut proposed_this_turn = false;
        let mut settled: Option<ReplyPolicy> = None;
        // M12 T4.3: the reply text the emitter call already produced, when
        // the turn settled on an answer rather than an action.
        let mut pre_draft: Option<String> = None;
        // M13 T3.1: an answer that arrived *beside* an action, held until the
        // action has actually run. It cannot be settled on at proposal time:
        // a guard may still refuse the call, and a reply saying "opening it
        // now" on a turn that opened nothing is worse than a second request.
        let mut answer_with_action: Option<String> = None;

        for _ in 0..self.cfg.max_iterations {
            // M13 T3.1: the held answer, collected one iteration later so the
            // log can say whether the action it was written beside happened.
            // A refused proposal leaves a `Rejected` last, not a
            // `ToolReturned`, and the answer is dropped with it.
            if let Some(text) = answer_with_action.take() {
                if last_proposal_ran(log.events(), turn) {
                    pre_draft = Some(text);
                    let e = log.append(
                        turn,
                        now(),
                        EventKind::Settled {
                            policy: ReplyPolicy::Generate,
                        },
                    );
                    settled = Some(match &e.kind {
                        EventKind::Settled { policy } => policy.clone(),
                        _ => unreachable!(),
                    });
                    break;
                }
            }
            // a. project
            let state = fold(log.events());
            // A pending confirmation is active only on the turn immediately
            // following its creation (expiry rule, spec §9).
            let active_pending = state
                .pending_confirmation
                .filter(|_| {
                    state.pending_turn == Some(turn)
                        || state.pending_turn.map(|pt| pt + 1 == turn).unwrap_or(false)
                })
                .filter(|_| !cancelled);
            // Chat-elements plan: a Confirm press is the typed path's f3 with no emitter call and no
            // `Proposed`. `Confirmed` is appended here rather than before the loop, so the router
            // and the flow decision saw the confirmation still pending, as they do for a typed
            // "yes"; the staged proposal then runs through f2-i under its own id.
            let (proposal, pid, confirmed_now, active_pending) =
                if let Some((pending, proposal_of, staged)) = pressed_confirm.take() {
                    log.append(turn, now(), EventKind::Confirmed { pending });
                    (staged, proposal_of, true, Some(pending))
                } else {
                    // Which actions the emitter is offered, and why each is or is not
                    // in the array (`legal.rs`).
                    let legal = self.legal_actions(&Offer {
                        book: &book,
                        events: log.events(),
                        turn,
                        tier,
                        selected_tools: selected_tools.as_ref(),
                        recall_applies,
                        scope_holds_facts,
                        active_pending: active_pending.is_some(),
                        flow_tools: flow_offer.as_ref().map(|o| &o.tools),
                    });

                    // b. emitter context: what the model is shown, and the manifest
                    // that says what it cost (`prompt.rs`).
                    let Prompt { ctx, manifest } = self
                        .compose_prompt(&Compose {
                            events: log.events(),
                            state: &state,
                            legal: &legal,
                            rules: &rules,
                            usage: &usage,
                            rejections: &book.rejections,
                            route_cues: &routed.cues,
                            user_text: &user_text,
                            scope: &scope,
                            turn,
                            tier,
                            active_pending: active_pending.is_some(),
                            flow_note: flow_note.as_deref(),
                        })
                        .await;

                    // c. propose
                    let mut confirmed_now = false;
                    let proposed = self.parts.emitter.propose_or_answer(ctx, &legal).await;
                    self.record_model_calls(&usage, &mut log, turn, &manifest);
                    // Carried as far as the `respond_directly` branch below, or to
                    // the top of the next iteration when it rode beside an action.
                    let mut emitted_answer: Option<String>;
                    // M13 T4.1: the line to say now, before the action runs.
                    let mut emitted_say: Option<String>;
                    let mut proposal = match proposed {
                        Ok(e) => {
                            // Every call is offered the answer (since 2026-09-14).
                            emitted_answer = e.answer;
                            emitted_say = e.say;
                            e.proposal
                        }
                        Err(e) => {
                            // Four failure classes, three recoveries. A refused or
                            // failed endpoint is not a malformed proposal, and a
                            // terminal one (a model name that does not exist, an
                            // empty balance) will not become one by asking again.
                            let retryable = e.is_retryable();
                            let reason = match &e {
                                nscore::EmitError::Provider { status, detail } => {
                                    RejectReason::ProviderUnavailable {
                                        status: *status,
                                        detail: detail.clone(),
                                    }
                                }
                                other => RejectReason::Malformed {
                                    detail: other.to_string(),
                                },
                            };
                            log.append(
                                turn,
                                now(),
                                EventKind::Rejected {
                                    proposal_of: nscore::EventId(0),
                                    reason,
                                },
                            );
                            book.rejections.push(match &e {
                                nscore::EmitError::Provider { status, .. } => {
                                    format!("provider unavailable: HTTP {status}")
                                }
                                other => format!("emitter failure: {other}"),
                            });
                            last_emit_error = Some(e.to_string());
                            emit_failures += 1;
                            if !retryable || emit_failures >= self.cfg.max_emit_retries {
                                break;
                            }
                            continue;
                        }
                    };

                    // d. record proposal
                    proposed_this_turn = true;
                    let pid = log
                        .append(
                            turn,
                            now(),
                            EventKind::Proposed {
                                proposal: proposal.clone(),
                            },
                        )
                        .id;

                    // f0. learned input repairs (spec M5 §3.2). The Proposed event above
                    // keeps the raw model output; ToolCalled records what actually ran.
                    // Repairs only rewrite the proposal — legality, validation and
                    // guards below judge the rewritten proposal exactly as raw output.
                    if let Some(to) = rules.alias(&proposal.action) {
                        proposal.action = to.to_string();
                    }
                    rules.normalize(&proposal.action, &mut proposal.args);

                    // e. direct reply
                    if proposal.action == "respond_directly" {
                        // M12 T4.3. `Settled { Generate }` either way: what changes
                        // is who drafts, not what the log says happened, so a replay
                        // of this turn is the shape it always was.
                        pre_draft = emitted_answer.take();
                        let e = log.append(
                            turn,
                            now(),
                            EventKind::Settled {
                                policy: ReplyPolicy::Generate,
                            },
                        );
                        settled = Some(match &e.kind {
                            EventKind::Settled { policy } => policy.clone(),
                            _ => unreachable!(),
                        });
                        break;
                    }

                    // e2. M13 T3.1: an answer beside a real action. The model said
                    // both what it is doing and that it is doing it, which is the one
                    // turn shape act-or-answer could not express: "act" and "answer"
                    // were alternatives, so a turn that did something always bought a
                    // second call to say so.
                    //
                    // Held rather than settled, because the action has not run yet
                    // (the check at the top of the next iteration collects it), and
                    // the text is written *before* the outcome is known. That is the
                    // real limit of this knob: the reply can say what is being done
                    // and never what came back. An answer that needs the result is
                    // one the model must write on a later iteration.
                    if self.cfg.act_and_answer {
                        answer_with_action = emitted_answer.take();
                    }

                    // e3. M13 T4.1: and the other half of that pair — a line said
                    // now, with the turn carrying on. "Let me check the database for
                    // that product" is not an answer and silence is not a reply, and
                    // this is the only branch that can be either.
                    //
                    // Sent *before* the action, because being told you are about to
                    // wait is the whole value of it. Nothing can hold it back, so a
                    // guard refusing the action afterwards leaves the user told about
                    // a check that did not happen — the loop still goes round and
                    // still owes them an answer, which is the honest trade for not
                    // narrating after the fact.
                    if let Some(text) = emitted_say.take() {
                        // The channel, not the return value: the turn's one reply is
                        // still to come, and `send` is documented for exactly this.
                        if let Err(e) = self.parts.channel.send(&sid, &text).await {
                            eprintln!("said: {e}");
                        }
                        log.append(turn, now(), EventKind::Said { text });
                        // Flushed like a side effect, because it is one: it has left
                        // the machine, and a crash before the next flush must not
                        // lose the record of what the user was told.
                        self.flush(&sid, &log, n_loaded).await;
                    }

                    // f. legality
                    if !legal.contains(&proposal.action) {
                        // A misroute is not the model's mistake. If the action exists
                        // and only the tier was hiding it, widen the tier and ask
                        // again rather than recording a refusal: a refusal here would
                        // teach the emitter that a real action is illegal, and the
                        // narrowed schema would then keep it illegal for the rest of
                        // the turn. One iteration is the honest price of a wrong
                        // guess about the message (MemFlow's validator-retries, with
                        // no second model). The tier only ever rises, so this cannot
                        // loop.
                        let registered = self
                            .parts
                            .tools
                            .iter()
                            .any(|t| t.spec().name == proposal.action);
                        let tiered_out = tier < nscore::Tier::Task && registered;
                        // M10 T2.2: escalation is adaptive depth's discovery path,
                        // and the same argument as the tier's. The cue table is a
                        // guess about the message; a proposal naming a real tool is
                        // the model telling us the guess was wrong, and one widening
                        // is cheaper than a turn that cannot reach the action at
                        // all. It widens to the *full* set for the rest of the turn
                        // rather than adding one name, because a task that needed
                        // `pointer_scroll` needs whatever comes after it too — and
                        // it is the one legitimate mid-turn change to the route's
                        // selection, so it happens once and never again. (The other
                        // mid-turn change to the registered tools is the flow's
                        // offer, after a fact write: step h.)
                        //
                        // A tool already refused this turn is excluded: widening
                        // would not make it legal, and the loop would spin.
                        let withheld = registered
                            && !book.denied.contains(&proposal.action)
                            && selected_tools
                                .as_ref()
                                .is_some_and(|sel| !sel.contains(&proposal.action));
                        if tiered_out || withheld {
                            if tiered_out {
                                tier = nscore::Tier::Task;
                            }
                            if withheld {
                                selected_tools = None;
                                // Recorded, because an escalation is a request
                                // already spent and T0.2's `rejections by reason` is
                                // where that is read — the rate this depth is gated
                                // on (under 5 per 100 proposals) has to come from
                                // the log rather than from a counter nothing
                                // persists.
                                //
                                // Recorded but *not* denied: the denied set
                                // would keep the tool illegal for the rest of the
                                // turn, which is exactly what the widening just
                                // undid. It differs from the tier's escalation
                                // (which records nothing) for one reason — the tier
                                // is bounded and self-announcing, while the cue
                                // table is a guess whose error rate is the number
                                // `depth = adaptive` ships on, and a guess nobody
                                // counts is a guess nobody can retire. The line
                                // reaches the emitter through the trace, and it is
                                // true: that proposal was refused on that
                                // iteration. It is left out of
                                // the rejection lines so it is said once.
                                log.append(
                                    turn,
                                    now(),
                                    EventKind::Rejected {
                                        proposal_of: pid,
                                        reason: RejectReason::IllegalAction {
                                            action: proposal.action.clone(),
                                        },
                                    },
                                );
                            }
                            continue;
                        }
                        let reason = RejectReason::IllegalAction {
                            action: proposal.action.clone(),
                        };
                        log.append(
                            turn,
                            now(),
                            EventKind::Rejected {
                                proposal_of: pid,
                                reason,
                            },
                        );
                        book.rejections
                            .push(format!("illegal action: {}", proposal.action));
                        // A registered tool the flow hides is refused but not denied. It is already missing from
                        // the array, so denying it changes nothing now and would keep it hidden after a fact write
                        // unlocks it later in this turn (step h).
                        let flow_hidden = registered
                            && flow_offer
                                .as_ref()
                                .is_some_and(|o| !o.tools.contains(&proposal.action));
                        if !flow_hidden {
                            book.denied.insert(proposal.action.clone());
                        }
                        continue;
                    }

                    // f1. repeat gate (engine-owned): an identical (action, args) call
                    // already executed this turn yields no new information. Seen live
                    // with small models that ignore "never repeat a completed action"
                    // in the prompt. Recorded as a guard denial so the narrowed schema
                    // drops the action for the rest of the turn.
                    // `inspect_result` is the exception, and not a weakening of the
                    // gate: the gate's premise is that an identical call yields no
                    // new information, and for a paging action that premise is
                    // simply false — the same call is how the next page is asked
                    // for. It cannot run away either: the pages end, and an
                    // exhausted result leaves the schema.
                    if proposal.action != INSPECT_RESULT
                        && book.calls.contains(&Self::call_key(&proposal))
                    {
                        let reason = format!(
                            "identical call to '{}' already executed this turn",
                            proposal.action
                        );
                        log.append(
                            turn,
                            now(),
                            EventKind::Rejected {
                                proposal_of: pid,
                                reason: RejectReason::GuardDenied {
                                    guard: "repeat_gate".into(),
                                    reason: reason.clone(),
                                },
                            },
                        );
                        book.rejections.push(format!("guard repeat_gate: {reason}"));
                        // The call is refused either way. Whether the *action* also
                        // leaves the schema depends on whether repeating it could ever
                        // have told the model anything: for an engine-owned call it
                        // could not, and withdrawing it ends the loop for good.
                        //
                        // For a registered tool it could. The desktop moves — pages
                        // load, dialogs open — so the same click is a different act a
                        // second later, and withdrawing the action takes away the only
                        // way to perform it. Measured on a browsing run: one repeat
                        // each of `pointer_click`, `pointer_type`, `pointer_ui_find`
                        // and `pointer_clipboard_write` left the model, by iteration
                        // 35, with no way to click or type at all. It reported to the
                        // user that no such tools were available, which by then was
                        // exactly true.
                        if is_engine_owned(&proposal.action) {
                            book.denied.insert(proposal.action.clone());
                        }
                        continue;
                    }

                    // f3. confirmation: legality already guaranteed an ACTIVE pending
                    // exists (confirm_pending is legal only then). Append the Confirmed
                    // event and swap in the original staged proposal — it re-enters the
                    // normal classify→guards→perform pipeline with the gate unlocked.
                    if proposal.action == CONFIRM_PENDING {
                        let pending_id =
                            active_pending.expect("legality guaranteed an active pending");
                        log.append(
                            turn,
                            now(),
                            EventKind::Confirmed {
                                pending: pending_id,
                            },
                        );
                        let original = log
                            .events()
                            .iter()
                            .find(|e| e.id == pending_id)
                            .and_then(|e| match &e.kind {
                                EventKind::PendingConfirmation { proposal_of, .. } => {
                                    Some(*proposal_of)
                                }
                                _ => None,
                            })
                            .and_then(|orig_id| log.events().iter().find(|e| e.id == orig_id))
                            .and_then(|e| match &e.kind {
                                EventKind::Proposed { proposal } => Some(proposal.clone()),
                                _ => None,
                            });
                        match original {
                            Some(mut orig) => {
                                // The `Proposed` event keeps the raw model output, so
                                // the repairs of f0 are applied again here: the call
                                // that was staged ran under the rewritten name and
                                // args, and "yes" must run that same call. Replay
                                // re-feeds the raw proposal through the same rules, so
                                // it reaches the same name. This turn's rules are the
                                // ones used; if a driver dropped the alias since the
                                // call was staged, `run_tool` refuses the raw name.
                                if let Some(to) = rules.alias(&orig.action) {
                                    orig.action = to.to_string();
                                }
                                rules.normalize(&orig.action, &mut orig.args);
                                proposal = orig;
                                confirmed_now = true;
                                // fall through to g with the staged proposal
                            }
                            None => {
                                log.append(
                                    turn,
                                    now(),
                                    EventKind::Rejected {
                                        proposal_of: pid,
                                        reason: RejectReason::Malformed {
                                            detail: "pending confirmation chain is broken".into(),
                                        },
                                    },
                                );
                                book.rejections.push("broken confirmation chain".into());
                                continue;
                            }
                        }
                    }
                    (proposal, pid, confirmed_now, active_pending)
                };

            // f2-i. run it.
            //
            // Two kinds of action and one shape: the engine's own
            // (`builtins.rs`) and the deployment's (`tools.rs`). Either
            // settles the turn or leaves the emitter another iteration to
            // decide what follows, which is the only thing the loop needs to
            // know about what just happened.
            let mut cx = Ctx {
                log: &mut log,
                book: &mut book,
                state: &state,
                proposal: &proposal,
                pid,
                turn,
                sid: &sid,
                scope: &scope,
                tier,
                n_loaded,
                confirmed_now,
                active_pending,
                at: now(),
                flow: self.active_flow(decided.as_deref()),
            };
            let before_run = cx.log.events().len();
            let (step, registered) = match self.run_builtin(&mut cx).await {
                Some(step) => (step, false),
                None => (self.run_tool(&mut cx).await, true),
            };
            match step {
                Step::Again => {
                    // h0. An edge of the flow on fires after its action's tool returned (handoffs plan).
                    // The outcome is read from the log: `run_tool` ends in a `ToolReturned` only when the
                    // tool really ran.
                    let outcome = registered
                        .then(|| {
                            log.events()[before_run..]
                                .iter()
                                .rev()
                                .find_map(|e| match &e.kind {
                                    EventKind::ToolReturned { outcome, .. } => {
                                        edge_outcome(outcome)
                                    }
                                    _ => None,
                                })
                        })
                        .flatten();
                    if let Some(outcome) = outcome {
                        let handed = self
                            .hand_off(
                                &mut log,
                                Here {
                                    sid: &sid,
                                    scope: &scope,
                                    turn,
                                    n_loaded,
                                },
                                decided.as_deref(),
                                &proposal.action,
                                outcome,
                            )
                            .await;
                        if let Some(to) = handed {
                            decided = to;
                            if let Some(fresh) = self.flow_view(&scope, decided.as_deref()).await {
                                let nudge = self
                                    .pause_nudge(
                                        log.events(),
                                        &scope,
                                        turn,
                                        decided.as_deref(),
                                        paused_at_start.as_ref(),
                                        resumed,
                                    )
                                    .await;
                                nudged = nudge.as_ref().map(|(flow, _)| flow.clone());
                                let form = self.form_due(
                                    log.events(),
                                    turn,
                                    decided.as_deref(),
                                    Some(&fresh),
                                    nudged.is_some(),
                                );
                                flow_note = self.flow_note(
                                    Some(&fresh),
                                    decided.as_deref(),
                                    nudge.map(|(_, line)| line),
                                    form,
                                    &answer_lines,
                                );
                                flow_offer = Some(fresh);
                            }
                            continue;
                        }
                    }
                    // h. A fact write may fill or empty a role, so the flow is asked again. The offer is
                    // replaced only when it changed: a write that unlocks nothing (or failed) leaves the
                    // `tools` array byte for byte the same. A turn that started un-narrowed (no flow, or
                    // a store error) stays so, and a store error here keeps the offer already shown
                    // rather than widening the array halfway through the turn. The note is also rebuilt
                    // when only the nudge changed: a write that completes a paused flow need not change
                    // the offer of the flow on.
                    if flow_offer.is_some()
                        && matches!(
                            proposal.action.as_str(),
                            REMEMBER_FACT | FORGET_FACT | FORGET_ALL
                        )
                    {
                        if let Some(fresh) = self.flow_view(&scope, decided.as_deref()).await {
                            let nudge = self
                                .pause_nudge(
                                    log.events(),
                                    &scope,
                                    turn,
                                    decided.as_deref(),
                                    paused_at_start.as_ref(),
                                    resumed,
                                )
                                .await;
                            nudged = nudge.as_ref().map(|(flow, _)| flow.clone());
                            let form = self.form_due(
                                log.events(),
                                turn,
                                decided.as_deref(),
                                Some(&fresh),
                                nudged.is_some(),
                            );
                            let note = self.flow_note(
                                Some(&fresh),
                                decided.as_deref(),
                                nudge.map(|(_, line)| line),
                                form,
                                &answer_lines,
                            );
                            if flow_offer.as_ref() != Some(&fresh) || note != flow_note {
                                flow_note = note;
                                flow_offer = Some(fresh);
                            }
                        }
                    }
                    continue;
                }
                Step::Settled(policy) => {
                    settled = Some(policy);
                    break;
                }
            }
        }

        // M13 T3.1: the iteration budget ran out holding an answer written
        // beside the last action, and that action ran. It is a reply to a
        // turn that did what it said; the fallback below would throw it away
        // and tell the user the loop ran out of steps.
        if settled.is_none() {
            if let Some(text) = answer_with_action.take() {
                if last_proposal_ran(log.events(), turn) {
                    pre_draft = Some(text);
                    let e = log.append(
                        turn,
                        now(),
                        EventKind::Settled {
                            policy: ReplyPolicy::Generate,
                        },
                    );
                    settled = Some(match &e.kind {
                        EventKind::Settled { policy } => policy.clone(),
                        _ => unreachable!(),
                    });
                }
            }
        }

        // 3. fallback settle (a registered cant_help template wins). The
        // reply names the cause — the user shouldn't need the event log to
        // learn it was a rate limit rather than a refusal.
        let policy = settled.unwrap_or_else(|| {
            // The test is "did the emitter ever answer", not "was the retry
            // budget spent". A terminal provider status breaks out after one
            // attempt (phase 5), and calling that "ran out of steps after 5
            // actions" would blame the loop for an endpoint that was down.
            let reason = if emit_failures > 0 && !proposed_this_turn {
                last_emit_error
                    .as_deref()
                    .map(explain_error)
                    .unwrap_or_else(|| "the model was unavailable".into())
            } else {
                let mut r = format!(
                    "ran out of steps after {} actions without reaching an answer",
                    self.cfg.max_iterations
                );
                if let Some(last) = book.rejections.last() {
                    r.push_str(&format!("; last problem: {last}"));
                }
                r
            };
            let p = if self.cfg.templates.contains_key("cant_help") {
                ReplyPolicy::Template {
                    id: "cant_help".into(),
                    vars: serde_json::json!({ "reason": reason }),
                }
            } else {
                ReplyPolicy::Verbatim {
                    text: format!("{FALLBACK_REPLY} Reason: {reason}."),
                }
            };
            log.append(turn, now(), EventKind::Settled { policy: p.clone() });
            p
        });

        // 4. reply
        let text = match policy {
            ReplyPolicy::Verbatim { text } => text,
            ReplyPolicy::Template { id, vars } => match self.cfg.templates.get(&id) {
                Some(template) => render_template(template, &vars),
                None => format!("[{id}] {vars}"),
            },
            ReplyPolicy::Generate => {
                self.generate_reply(
                    Draft {
                        scope: &scope,
                        user_text: &user_text,
                        rules: &rules,
                        turn,
                        hybrid_facts: self.cfg.recall_hybrid && tier != nscore::Tier::Chat,
                        pre_draft,
                    },
                    &mut log,
                )
                .await
            }
        };

        // 4b. the element under the reply (chat-elements plan), one at most, by priority:
        // confirm / cancel when the turn settled on staging an action, else continue / not now
        // when the note offered a paused flow back, else the form or choice for the details the flow
        // on still misses. Recorded just before `Replied`, so a replay compares it.
        let mut elements = Vec::new();
        if self.cfg.chat_elements {
            let after = fold(log.events());
            let last_shown = last_shown(log.events());
            let offer = match after
                .pending_confirmation
                .filter(|_| after.pending_turn == Some(turn))
            {
                Some(pending) => Some(elements::confirm_offer(turn, pending, &self.cfg.labels)),
                None => match nudged.as_deref() {
                    Some(flow) => Some(elements::resume_offer(turn, flow, &self.cfg.labels)),
                    None => self.details_due(
                        &after,
                        &last_shown,
                        turn,
                        decided.as_deref(),
                        flow_offer.as_ref(),
                    ),
                },
            };
            if let Some(offer) = offer {
                elements.push(offer.element.clone());
                log.append(
                    turn,
                    now(),
                    EventKind::Offered {
                        offers: vec![offer],
                    },
                );
            }
        }

        // 5. record + persist new events only
        log.append(turn, now(), EventKind::Replied { text: text.clone() });
        self.parts
            .memory
            .append(&sid, &log.events()[n_loaded..])
            .await?;
        Ok(nscore::chat::Reply { text, elements })
    }

    /// FS-5: which of several flows is on for this turn. Asks the classifier about the message (or,
    /// with none configured, keeps the bot general), applies `FlowSet::decide`, and records the
    /// decision as `FlowDecided`. `None` without a set of two or more, which leaves the turn exactly
    /// as before: a set of one is simply on.
    async fn decide_flow(
        &self,
        log: &mut EventLog,
        scope: &str,
        text: &str,
        turn: u32,
        usage: &std::sync::Arc<nscore::UsageSink>,
        answered: Option<&elements::Meaning>,
    ) -> Option<String> {
        use nscore::flow::{FlowDecision, FlowWhy};
        let set = self.cfg.flows.as_ref().filter(|s| s.len() > 1)?;
        let state = fold(log.events());
        // With no flow on (or one taken out of the set), the rest flow is on (handoffs plan, the rest
        // node), so whether it waits is asked of it and the first turn's reason is right.
        let on = state
            .active_flow
            .clone()
            .filter(|id| set.get(id).is_some())
            .or_else(|| set.rest().map(|f| f.id.clone()));
        // A confirmation asked for last turn is live now (the expiry rule `route_turn` applies). The
        // customer's "yes" carries no topic, so the flow that staged the action stays on and nothing
        // is asked (classifier-router D3).
        let pending = state
            .pending_confirmation
            .filter(|_| state.pending_turn.map(|pt| pt + 1 == turn).unwrap_or(false))
            .is_some();
        let (decision, probabilities) = match (&self.cfg.flow_classifier, answered) {
            // Chat-elements plan (C-D2): a continue or not now press settles it in code, and the
            // classifier is not asked.
            (_, Some(elements::Meaning::Resume { flow })) => {
                let waiting = self.waiting_on(on.as_deref(), scope).await;
                (
                    elements::resume(set, on.as_deref(), flow, waiting),
                    std::collections::BTreeMap::new(),
                )
            }
            // A details answer for the paused flow puts it back on, as Continue does; for the flow on,
            // it stays on. Neither asks the classifier.
            (
                _,
                Some(elements::Meaning::Details {
                    flow,
                    resumes: true,
                    ..
                }),
            ) => {
                let waiting = self.waiting_on(on.as_deref(), scope).await;
                (
                    elements::resume(set, on.as_deref(), flow, waiting),
                    std::collections::BTreeMap::new(),
                )
            }
            (_, Some(elements::Meaning::Details { .. })) => (
                FlowDecision {
                    on: on.clone(),
                    why: FlowWhy::Answered,
                },
                std::collections::BTreeMap::new(),
            ),
            (_, Some(elements::Meaning::NotNow)) => (
                elements::not_now(set, on.as_deref()),
                std::collections::BTreeMap::new(),
            ),
            (None, _) => (
                FlowDecision {
                    on: on.clone(),
                    why: FlowWhy::NoClassifier,
                },
                std::collections::BTreeMap::new(),
            ),
            (Some(_), _) if pending => (
                FlowDecision {
                    on: on.clone(),
                    why: FlowWhy::KeptWaiting,
                },
                std::collections::BTreeMap::new(),
            ),
            (Some(classifier), _) => {
                let waiting = self.waiting_on(on.as_deref(), scope).await;
                let options = flow_options(set);
                let conversation = turns_before(&state.history);
                let latest: String = text.chars().take(1000).collect();
                let req = nscore::ClassifyRequest {
                    conversation: &conversation,
                    latest: &latest,
                    instructions: FLOW_QUESTION,
                    options: &options,
                    usage: Some(usage.as_ref()),
                };
                let min = self.cfg.flow_min_confidence;
                // An error keeps whatever was on (plan, "How it would behave"): `decide` with no answer.
                let answer = classifier.classify(&req).await.ok();
                // Booked now, as its own ModelCall with no manifest: the call is not the emitter's,
                // and no later step of the turn is needed for it to count (classifier-router D6).
                self.record_model_calls(usage, log, turn, &nscore::ContextManifest::default());
                let decide = |waiting| set.decide(on.as_deref(), answer.as_ref(), waiting, min);
                let decision = match waiting {
                    Some(waiting) => decide(waiting),
                    // The store could not say whether the flow on waits. Where that changes the
                    // outcome, nothing moves on a guess (flow-closing plan); the answer is still
                    // recorded, so a replay reads it back.
                    None => {
                        let (yes, no) = (decide(true), decide(false));
                        if yes == no {
                            yes
                        } else {
                            FlowDecision {
                                on: on.clone(),
                                why: FlowWhy::KeptOnError,
                            }
                        }
                    }
                };
                let probabilities = answer
                    .map(|a| a.probabilities().clone())
                    .unwrap_or_default();
                (decision, probabilities)
            }
        };
        log.append(
            turn,
            (self.clock)(),
            EventKind::FlowDecided {
                on: decision.on.clone(),
                why: decision.why,
                probabilities,
            },
        );
        decision.on
    }

    /// After a registered tool named `component` returned with `outcome`: the edge of the flow `on` that
    /// fires, if any, taken (handoffs plan, FH-2). Only a set of two or more flows hands off, the same
    /// sets `decide_flow` decides for. The edge's `forget` roles are forgotten first, each recorded as
    /// a `forget_fact` call and its return whether or not something was stored, so the events depend on
    /// the edge and not on the store; then `FlowDecided { HandedOff }` is appended and flushed, so a
    /// crash in the next emitter call cannot lose the switch after the tool's side effect.
    ///
    /// `Some(the flow on now)` when the turn switched (`Some(None)`: the general bot rests). `None`
    /// when nothing fired: no edge holds, the target is not in the set or is the flow already on, or
    /// the store failed (reading the details, or a forget: the forgets before it stay done and
    /// recorded, and the flow stays on, as step h keeps what was shown).
    async fn hand_off(
        &self,
        log: &mut EventLog,
        here: Here<'_>,
        on: Option<&str>,
        component: &str,
        outcome: nscore::flow::EdgeOn,
    ) -> Option<Option<String>> {
        let set = self.cfg.flows.as_deref().filter(|s| s.len() > 1)?;
        let flow = set.get(on?)?;
        let facts = self.parts.memory.facts(here.scope, "").await.ok()?;
        let details: std::collections::BTreeMap<String, serde_json::Value> =
            facts.into_iter().map(|f| (f.key, f.value)).collect();
        let edge = flow.edge_after(component, outcome, &details)?;
        let target = if edge.to == nscore::flow::REST {
            set.rest()
        } else {
            Some(set.get(&edge.to)?)
        };
        if target.is_some_and(|t| t.id == flow.id) {
            return None;
        }
        for role in &edge.forget {
            // An unknown role is a warning of the set (`FlowSet::warnings`): nothing to forget.
            let Some(key) = target.and_then(|t| t.roles.get(role)) else {
                continue;
            };
            let args = serde_json::json!({ "key": key });
            let spec = forget_fact_spec(self.cfg.schema_profile);
            let classified = classify(log.events(), &args, &spec, here.turn);
            let call = log
                .append(
                    here.turn,
                    (self.clock)(),
                    EventKind::ToolCalled {
                        action: FORGET_FACT.into(),
                        args: classified,
                    },
                )
                .id;
            let outcome = match self
                .parts
                .memory
                .forget_fact(here.scope, key, (self.clock)())
                .await
            {
                Ok(forgot) => nscore::ToolOutcome::Ok {
                    output: nscore::ToolOutput {
                        summary: if forgot {
                            format!("forgot {key}")
                        } else {
                            format!("nothing stored under {key}")
                        },
                        artifact: None,
                        trust: nscore::Trust::System,
                    },
                },
                Err(e) => nscore::ToolOutcome::Err {
                    kind: "store".into(),
                    detail: e.to_string(),
                },
            };
            let failed = matches!(outcome, nscore::ToolOutcome::Err { .. });
            log.append(
                here.turn,
                (self.clock)(),
                EventKind::ToolReturned { call, outcome },
            );
            if failed {
                self.flush(here.sid, log, here.n_loaded).await;
                return None;
            }
        }
        let now_on = target.map(|t| t.id.clone());
        log.append(
            here.turn,
            (self.clock)(),
            EventKind::FlowDecided {
                on: now_on.clone(),
                why: nscore::flow::FlowWhy::HandedOff,
                probabilities: std::collections::BTreeMap::new(),
            },
        );
        self.flush(here.sid, log, here.n_loaded).await;
        Some(now_on)
    }

    /// Whether the flow `on` still needs a detail: its "still needed" line would not be empty. `None`
    /// when the store cannot say, which `decide_flow` turns into keeping the flow wherever the answer
    /// would matter (flow-closing plan).
    async fn waiting_on(&self, on: Option<&str>, scope: &str) -> Option<bool> {
        let Some(flow) = on.and_then(|id| self.cfg.flows.as_ref()?.get(id)) else {
            return Some(false);
        };
        let facts = self.parts.memory.facts(scope, "").await.ok()?;
        let filled: std::collections::BTreeSet<String> = facts.into_iter().map(|f| f.key).collect();
        Some(!flow.offer(&filled).missing.is_empty())
    }

    /// The paused flow and what it still needs, from the log as it is now, so an edge or a decision
    /// that put the flow on again drops it. `None` without a live pause, with the paused flow on, or
    /// when the store cannot say what it still needs.
    async fn paused_needs(
        &self,
        events: &[nscore::Event],
        scope: &str,
        turn: u32,
        decided: Option<&str>,
    ) -> Option<PausedNeeds> {
        let set = self.cfg.flows.as_deref().filter(|s| s.len() > 1)?;
        let state = fold(events);
        let pause = state.live_pause(set, turn)?;
        if decided == Some(pause.flow.as_str()) {
            return None;
        }
        let flow = set.get(&pause.flow)?;
        let facts = self.parts.memory.facts(scope, "").await.ok()?;
        let filled: std::collections::BTreeSet<String> = facts.into_iter().map(|f| f.key).collect();
        Some(PausedNeeds {
            flow: flow.id.clone(),
            since: pause.since,
            missing: flow.offer(&filled).missing,
        })
    }

    /// The line that offers a paused flow back (flow-closing plan, the nudge). Once is enforced here,
    /// not left to the model, which the live check showed offering again on every side question: the
    /// offer goes out on the turn that interrupted the flow, and once more on the turn the paused flow
    /// gets the last thing it needs (`at_start` is what it needed when the turn began). It is a
    /// yes-or-no question, so a bare "yes" reads as an answer to it (Jev scored "yes" after a
    /// statement as general).
    async fn pause_nudge(
        &self,
        events: &[nscore::Event],
        scope: &str,
        turn: u32,
        decided: Option<&str>,
        at_start: Option<&PausedNeeds>,
        resumed: bool,
    ) -> Option<(String, String)> {
        // The turn put a paused flow back on: no offer back, whatever else waits.
        if resumed {
            return None;
        }
        let now = self.paused_needs(events, scope, turn, decided).await?;
        let completed_now = now.missing.is_empty()
            && at_start.is_some_and(|s| s.flow == now.flow && !s.missing.is_empty());
        if now.since != turn && !completed_now {
            return None;
        }
        let line = if now.missing.is_empty() {
            format!(
                "The customer was in the middle of {}, which now has what it needs. After answering, \
                 ask whether they want to go ahead with it now, as one short yes-or-no question.",
                now.flow
            )
        } else {
            format!(
                "The customer was in the middle of {}, which still needs: {}. Do not ask for these \
                 here. After answering, unless they said they do not want to go on, ask whether they \
                 want to continue with it, as one short yes-or-no question.",
                now.flow,
                now.missing.join(", ")
            )
        };
        Some((now.flow, line))
    }

    /// The flow that is on: the one this turn's decision names, else the set's only flow, else
    /// `cfg.flow` when there is no set. With a set of several and no decision naming one, none.
    fn active_flow(&self, decided: Option<&str>) -> Option<&nscore::flow::FlowDef> {
        match &self.cfg.flows {
            Some(set) => decided.and_then(|id| set.get(id)).or_else(|| set.sole()),
            None => self.cfg.flow.as_deref(),
        }
    }

    /// The flow's offer for the facts `scope` holds now. With a set and no flow on, the general bot's
    /// offer: every registered tool no flow names. `None` when there is no flow at all, or when the
    /// store could not say which facts it holds.
    async fn flow_view(
        &self,
        scope: &str,
        decided: Option<&str>,
    ) -> Option<nscore::flow::FlowOffer> {
        let Some(flow) = self.active_flow(decided) else {
            let set = self.cfg.flows.as_ref()?;
            return Some(set.general_offer(&self.registered_names()));
        };
        let facts = self.parts.memory.facts(scope, "").await.ok()?;
        let filled: std::collections::BTreeSet<String> = facts.into_iter().map(|f| f.key).collect();
        let mut offer = flow.offer(&filled);
        // Resting on a flow, the turn keeps what the general bot could do: the registered tools no flow
        // names, beside the rest flow's own (handoffs plan, the rest node).
        if let Some(set) = self.resting_on(flow) {
            offer
                .tools
                .extend(set.general_offer(&self.registered_names()).tools);
        }
        Some(offer)
    }

    /// The set, when `flow` is its rest flow and the set has two or more flows (the only sets that
    /// switch, so the only ones where resting means anything).
    fn resting_on(&self, flow: &nscore::flow::FlowDef) -> Option<&nscore::flow::FlowSet> {
        self.cfg
            .flows
            .as_deref()
            .filter(|s| s.len() > 1 && s.rest().is_some_and(|r| r.id == flow.id))
    }

    fn registered_names(&self) -> Vec<String> {
        self.parts
            .tools
            .iter()
            .map(|t| t.spec().name.clone())
            .collect()
    }

    /// The guidance line the flow adds: the flow's "still needed" line for `offer` when something is
    /// still needed, or, with a set and no flow on, what the general bot can help with. Resting on a
    /// flow, both. A flow with `role_is` edges also names the values those edges look for, so the model
    /// stores one of them rather than the customer's own words. Last, `nudge`: the paused flow's line
    /// (`pause_nudge`), whatever is on.
    fn flow_note(
        &self,
        offer: Option<&nscore::flow::FlowOffer>,
        decided: Option<&str>,
        nudge: Option<String>,
        form: Option<String>,
        answer_lines: &[String],
    ) -> Option<String> {
        let offer = offer?;
        let mut lines: Vec<String> = match self.active_flow(decided) {
            None => self
                .cfg
                .flows
                .as_ref()
                .and_then(|s| s.capabilities())
                .into_iter()
                .collect(),
            Some(flow) => {
                let mut lines: Vec<String> = flow.note(offer).into_iter().collect();
                if self.cfg.chat_elements {
                    lines.extend(choice_hints(flow, &offer.missing));
                }
                if self
                    .cfg
                    .flows
                    .as_deref()
                    .is_some_and(|s| s.len() > 1 && s.get(&flow.id).is_some())
                {
                    lines.extend(value_hints(flow));
                }
                if let Some(set) = self.resting_on(flow) {
                    lines.extend(set.capabilities());
                }
                lines
            }
        };
        lines.extend(form);
        lines.extend(nudge);
        lines.extend(answer_lines.iter().cloned());
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The note line for the form this reply will carry (`4b` picks the same offer), so the model
    /// asks for the details together. `None` with elements off, or when the note offers a paused
    /// flow back (that offer goes under the reply instead).
    fn form_due(
        &self,
        events: &[nscore::Event],
        turn: u32,
        decided: Option<&str>,
        offer: Option<&nscore::flow::FlowOffer>,
        nudged: bool,
    ) -> Option<String> {
        if !self.cfg.chat_elements || nudged {
            return None;
        }
        let due = self.details_due(&fold(events), &last_shown(events), turn, decided, offer)?;
        elements::form_line(&due)
    }

    /// The facts `scope` holds as the turn begins, read only with chat elements on and a flow to
    /// read them for. `None` when the store cannot say.
    async fn filled_at_start(&self, scope: &str) -> Option<std::collections::BTreeSet<String>> {
        if !self.cfg.chat_elements || (self.cfg.flow.is_none() && self.cfg.flows.is_none()) {
            return None;
        }
        let facts = self.parts.memory.facts(scope, "").await.ok()?;
        Some(facts.into_iter().map(|f| f.key).collect())
    }

    /// The flow on as the turn begins, before this turn decides anything: with a set of several,
    /// the one the log left on (else the rest flow), as `decide_flow` reads it; otherwise the only
    /// flow.
    fn flow_on_at_start(&self, before: &SessionState) -> Option<&nscore::flow::FlowDef> {
        match self.cfg.flows.as_deref().filter(|s| s.len() > 1) {
            Some(set) => before
                .active_flow
                .as_deref()
                .and_then(|id| set.get(id))
                .or_else(|| set.rest()),
            None => self.active_flow(None),
        }
    }

    /// The details offer due under this reply (CE-2c): the flow on misses details that have an
    /// input, and its latest details offer did not ask for exactly those, or did but is no longer
    /// the element shown last. Shown when the flow starts waiting, whenever what it waits for
    /// changes, and again after any other element was shown since (CE-4's live check: a page greys
    /// a form once a later reply carries buttons, so without this a waiting flow was left with no
    /// form to fill); never twice in a row for the same set.
    ///
    /// shortcut: an offer for the same roles is never repeated, even after those roles were filled
    /// and forgotten again (a handoff's `forget`); upgrade when a live log shows a flow asking twice.
    fn details_due(
        &self,
        after: &SessionState,
        last_shown: &[nscore::chat::Offer],
        turn: u32,
        decided: Option<&str>,
        offer: Option<&nscore::flow::FlowOffer>,
    ) -> Option<nscore::chat::Offer> {
        let flow = self.active_flow(decided)?;
        let fresh = elements::details_offer(turn, flow, &offer?.missing)?;
        let roles = |o: &nscore::chat::Offer| -> std::collections::BTreeSet<String> {
            elements::offer_roles(o, flow).into_iter().collect()
        };
        let asked = roles(&fresh);
        let repeated = after.offers.iter().any(|o| {
            matches!(&o.purpose, nscore::chat::Purpose::Details { flow: f } if f == &flow.id)
                && roles(o) == asked
                && last_shown.iter().any(|l| l.element.id == o.element.id)
        });
        (!repeated).then_some(fresh)
    }

    /// Runs the engine on its channel until the channel closes: every
    /// message goes to its session's mailbox, a session runs one turn at a
    /// time, `worker_slots` sessions run at once, a quiet channel runs the
    /// consolidator (driver B, spec M5 §5), and the rolling summary (M6
    /// §5.1) runs while its session waits for the next message. The loop is
    /// `dispatch::Dispatcher`; this builds it, so the CLI and the tests keep
    /// the one call they had.
    pub async fn run(self) -> Result<(), EngineError> {
        self.run_with_policy(crate::dispatch::TurnFailure::Fatal)
            .await
    }

    /// The same run, answering a failed turn the way `policy` says (plan
    /// 2026-09-13 Phase 2, T2.1). `run` is `Fatal`, the CLI's and today's;
    /// a shard hosting many tenants runs each of its tenants under
    /// `Isolate`.
    pub async fn run_with_policy(
        self,
        policy: crate::dispatch::TurnFailure,
    ) -> Result<(), EngineError> {
        let channel = self.parts.channel.clone();
        let slots = self.cfg.worker_slots;
        crate::dispatch::Dispatcher::with_failure_policy(
            std::sync::Arc::new(self),
            channel,
            slots,
            policy,
        )
        .run()
        .await
    }
}

/// Where a turn is, for a step that appends and flushes on its own.
pub(super) struct Here<'a> {
    pub(super) sid: &'a nscore::SessionId,
    pub(super) scope: &'a str,
    pub(super) turn: u32,
    pub(super) n_loaded: usize,
}

/// A live pause, read for the nudge: the paused flow, the turn that paused it, and the details it
/// still needs (flow-closing plan).
struct PausedNeeds {
    flow: String,
    since: u32,
    missing: Vec<String>,
}

/// What a tool's return means to an edge: done, refused (the error kind `nscore::REFUSED`), or, for
/// any other error, nothing an edge fires on.
fn edge_outcome(outcome: &nscore::ToolOutcome) -> Option<nscore::flow::EdgeOn> {
    match outcome {
        nscore::ToolOutcome::Ok { .. } => Some(nscore::flow::EdgeOn::Done),
        nscore::ToolOutcome::Err { kind, .. } if kind == nscore::REFUSED => {
            Some(nscore::flow::EdgeOn::Refused)
        }
        nscore::ToolOutcome::Err { .. } => None,
    }
}

/// With chat elements on, a line for each missing role of `flow` whose input is a choice: its
/// options, so the model stores an id (`remember_fact` maps a label it stores to the id anyway).
/// The element the customer saw last: the offers of the latest `Offered` in `events`. A page
/// greys every element once a later one is shown.
fn last_shown(events: &[nscore::Event]) -> Vec<nscore::chat::Offer> {
    events
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            EventKind::Offered { offers } => Some(offers.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn choice_hints(flow: &nscore::flow::FlowDef, missing: &[String]) -> Vec<String> {
    missing
        .iter()
        .filter_map(|role| {
            let nscore::chat::Input::Choice { options } = &flow.inputs.get(role)?.input else {
                return None;
            };
            let slot = flow.roles.get(role).map_or(role.as_str(), String::as_str);
            let list = options
                .iter()
                .map(|c| format!("{} ({})", c.id, c.label))
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!(
                "{role} (key {slot}) is one of: {list}. Store the id."
            ))
        })
        .collect()
}

/// The line naming, for each role a `role_is` edge of `flow` reads, the values it looks for, in the
/// order first met. `None` when the flow has no such edge.
fn value_hints(flow: &nscore::flow::FlowDef) -> Option<String> {
    let mut wanted: Vec<(&str, Vec<&str>)> = Vec::new();
    let guards = flow
        .actions
        .iter()
        .flat_map(|a| a.then.iter())
        .filter_map(|e| e.when.as_ref());
    for guard in guards {
        if let nscore::flow::Guard::RoleIs { role, any_of } = guard {
            let at = match wanted.iter().position(|(r, _)| *r == role.as_str()) {
                Some(at) => at,
                None => {
                    wanted.push((role.as_str(), Vec::new()));
                    wanted.len() - 1
                }
            };
            for value in any_of {
                if !wanted[at].1.contains(&value.as_str()) {
                    wanted[at].1.push(value.as_str());
                }
            }
        }
    }
    if wanted.is_empty() {
        return None;
    }
    let list = wanted
        .iter()
        .map(|(role, values)| {
            let slot = flow.roles.get(*role).map_or(*role, String::as_str);
            format!("{role} (key {slot}): one of {}", values.join(", "))
        })
        .collect::<Vec<_>>()
        .join("; ");
    // Live check of FH-4: "when they give one, store it as one of the values" made a model store the
    // only value listed for a wish that was none of them ("money back" became "exchange").
    Some(format!(
        "Flow {}: these details steer what happens next: {list}. Store one with remember_fact only \
         when what the user wants is one of the values listed, and then as exactly that value, in \
         these words, whatever language they use; if it is none of them, do not store it.",
        flow.id
    ))
}

/// The question a turn's classifier is asked about the customer's message (FS-2 measured this text).
const FLOW_QUESTION: &str =
    "Which of these is the customer's latest message about? Read it together with the conversation before it.";

/// The option that is no flow. FS-2 measured a shop's version of this text; this one names no shop.
const GENERAL_OPTION: &str =
    "Small talk, greetings, thanks, or a general question about the company, \
what it offers or how it works, that is not about one of the other options.";

/// The option for a customer who is done (flow-closing plan, FC-1: measured against the reworded
/// `general` and won on closings not used to write it).
const CLOSING_OPTION: &str = "The customer ends the conversation or drops what they were doing: a \
goodbye, \"that's all\", \"never mind\", \"forget it\", \"I'll sort it out later\".";

/// The classifier's options: `general`, `closing`, then every flow with its description (or its id
/// when it has none, which still tells the classifier something). The rest flow is no option of its
/// own: it is reached through `general`, so a message cannot split between the two and reach neither.
fn flow_options(set: &nscore::flow::FlowSet) -> std::collections::BTreeMap<String, String> {
    let mut options = std::collections::BTreeMap::new();
    options.insert(
        nscore::flow::GENERAL.to_string(),
        GENERAL_OPTION.to_string(),
    );
    options.insert(
        nscore::flow::CLOSING.to_string(),
        CLOSING_OPTION.to_string(),
    );
    let rest = set.rest().map(|f| f.id.as_str());
    for id in set.ids().filter(|id| Some(*id) != rest) {
        let text = match set.get(id).map(|f| f.description.trim()) {
            Some(d) if !d.is_empty() => d.to_string(),
            _ => format!("Anything about {id}."),
        };
        options.insert(id.to_string(), text);
    }
    options
}

/// The two turns before this one (plan D3), oldest first, as (speaker, text) with the customer
/// called so. `history` ends with this turn's own message, which is left out; each line is clipped
/// to its last 300 characters (classifier-router, section 2): a reply's question or offer comes at
/// its end, and FC-1 of the flow-closing plan found a "yes" to an offer cut off from a long reply.
fn turns_before(history: &[(String, String)]) -> Vec<(String, String)> {
    let before = &history[..history.len().saturating_sub(1)];
    let start = before.len().saturating_sub(4);
    before[start..]
        .iter()
        .map(|(role, text)| {
            let speaker = if role == "user" {
                "customer"
            } else {
                "assistant"
            };
            let skip = text.chars().count().saturating_sub(300);
            (speaker.to_string(), text.chars().skip(skip).collect())
        })
        .collect()
}
