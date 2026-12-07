//! The elements a reply carries, and the answers to them (chat-elements plan).
//!
//! The engine decides every element in code, from the log; the model never attaches one. An
//! answer is never trusted: it counts only when it names an offer the log says is still live, and
//! one of that offer's own options. Anything else is read as the plain text the channel sent with
//! it.
//!
//! CE-2a: the confirm / cancel pair on a staged action. CE-2b: continue / not now on the turn
//! that offers a paused flow back, and a typed option number. CE-2c: a form or a choice for the
//! details a flow still misses, written by the engine when answered.

use crate::state::SessionState;
use nscore::chat::{
    Answer, Choice, Element, ElementId, Field, Given, Input, Labels, Offer, Purpose, Shape, CANCEL,
    CONFIRM, MAX_VALUE_CHARS,
};
use nscore::flow::{DetailInput, FlowDecision, FlowDef, FlowSet, FlowWhy};
use nscore::{Event, EventId, EventKind, Proposal};
use std::collections::BTreeSet;

/// The option id of the button that puts a paused flow back on.
const CONTINUE: &str = "continue";
/// The option id of the button that leaves a paused flow paused.
const NOT_NOW: &str = "not_now";

/// The confirm / cancel pair for the staged action `pending`, offered on the turn that staged it.
/// Its labels are the company's, and the log keeps them with the offer, so an answer is read back
/// in the words the customer was shown.
pub(super) fn confirm_offer(turn: u32, pending: EventId, labels: &Labels) -> Offer {
    Offer {
        element: Element {
            id: element_id(turn, 1),
            shape: Shape::Choices {
                options: vec![
                    Choice {
                        id: CONFIRM.into(),
                        label: labels.confirm.clone(),
                    },
                    Choice {
                        id: CANCEL.into(),
                        label: labels.cancel.clone(),
                    },
                ],
            },
        },
        purpose: Purpose::Confirm { pending },
    }
}

/// The continue / not now pair for the paused `flow`, offered on the turn whose note asks whether to
/// go back to it (the nudge), so the reply's yes-or-no question and its buttons agree.
pub(super) fn resume_offer(turn: u32, flow: &str, labels: &Labels) -> Offer {
    Offer {
        element: Element {
            id: element_id(turn, 1),
            shape: Shape::Choices {
                options: vec![
                    Choice {
                        id: CONTINUE.into(),
                        label: labels.resume.clone(),
                    },
                    Choice {
                        id: NOT_NOW.into(),
                        label: labels.not_now.clone(),
                    },
                ],
            },
        },
        purpose: Purpose::Resume { flow: flow.into() },
    }
}

/// `<turn>-<n>`: unique in the session, since a turn's elements are numbered from 1.
fn element_id(turn: u32, n: u32) -> ElementId {
    ElementId(format!("{turn}-{n}"))
}

/// An answer the engine accepted, and what it means.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Accepted {
    /// The answer as given; recorded as `Answered`.
    pub answer: Answer,
    /// The readable form the engine composed from its own offer: the label of the option chosen,
    /// or "Order number: ZR-1001, Email: jana@example.com" for a form, as the customer was shown
    /// the labels. Recorded as the turn's `UserSaid`; every value filled is a substring of it.
    pub said: String,
    pub meaning: Meaning,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Meaning {
    /// Run the staged action: `pending` is the `PendingConfirmation`, `proposal_of` and
    /// `proposal` the staged `Proposed`.
    Confirm {
        pending: EventId,
        proposal_of: EventId,
        proposal: Proposal,
    },
    /// The customer declined. `confirm_pending` is not legal for the rest of the turn.
    Cancel,
    /// Put the paused `flow` back on, without asking the classifier.
    Resume { flow: String },
    /// Leave the paused flow paused, without asking the classifier.
    NotNow,
    /// Details for `flow`, given in a form or by a choice. The engine writes `fills` itself;
    /// `invalid` are the lines the flow note gains for values it refused. `resumes`: the flow
    /// was paused, and the answer puts it back on, as Continue does.
    Details {
        flow: String,
        fills: Vec<Fill>,
        invalid: Vec<String>,
        resumes: bool,
    },
}

impl Meaning {
    /// Whether the answer settles which flow is on, so the classifier is not asked and the turn is
    /// routed `Task` in the engine.
    pub(super) fn decides_the_flow(&self) -> bool {
        matches!(
            self,
            Meaning::Resume { .. } | Meaning::NotNow | Meaning::Details { .. }
        )
    }

    /// Whether the answer put a paused flow back on, so the turn offers nothing to resume.
    pub(super) fn resumes_a_paused_flow(&self) -> bool {
        matches!(
            self,
            Meaning::Resume { .. } | Meaning::Details { resumes: true, .. }
        )
    }
}

/// One detail the engine writes from an answer: the flow's slot, the checked value, and where in
/// the composed `said` its words are (the value itself, or a choice's label).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Fill {
    pub key: String,
    pub value: String,
    pub span: (usize, usize),
    /// A choice: `value` is the option's id, and `span` its label.
    pub choice: bool,
}

/// What a details answer is read against, as the turn begins: the flow on, the live paused flow,
/// and the fact keys the scope holds. `filled` is `None` when the store could not say, and then no
/// details answer counts.
pub(super) struct DetailsAt<'a> {
    pub on: Option<&'a FlowDef>,
    pub paused: Option<&'a FlowDef>,
    pub filled: Option<&'a BTreeSet<String>>,
}

impl DetailsAt<'_> {
    /// The flow a details offer for `flow` may still be answered for, whether it is paused, and the
    /// roles it still misses.
    fn flow(&self, flow: &str) -> Option<(&FlowDef, bool, Vec<String>)> {
        let filled = self.filled?;
        let (def, paused) = match (self.on, self.paused) {
            (Some(on), _) if on.id == flow => (on, false),
            (_, Some(p)) if p.id == flow => (p, true),
            _ => return None,
        };
        Some((def, paused, def.offer(filled).missing))
    }
}

/// The roles a details offer asks for: a form's fields; for a single choice, the roles whose
/// input offers exactly its options (normally one).
pub(super) fn offer_roles(offer: &Offer, flow: &FlowDef) -> Vec<String> {
    match &offer.element.shape {
        Shape::Form { fields } => fields.iter().map(|f| f.role.clone()).collect(),
        Shape::Choices { options } => flow
            .inputs
            .iter()
            .filter(|(_, d)| matches!(&d.input, Input::Choice { options: o } if o == options))
            .map(|(role, _)| role.clone())
            .collect(),
    }
}

/// A flow's details offer for the roles it misses (`missing`, in its order), or `None` when none of
/// them has an input (C-D5: those are asked for in conversation). One choice detail is a choice;
/// otherwise every missing role with an input is one form.
pub(super) fn details_offer(turn: u32, flow: &FlowDef, missing: &[String]) -> Option<Offer> {
    let asked: Vec<(&String, &DetailInput)> = missing
        .iter()
        .filter_map(|role| flow.inputs.get(role).map(|d| (role, d)))
        .collect();
    let shape = match asked.as_slice() {
        [] => return None,
        [(
            _,
            DetailInput {
                input: Input::Choice { options },
                ..
            },
        )] => Shape::Choices {
            options: options.clone(),
        },
        _ => Shape::Form {
            fields: asked
                .iter()
                .map(|(role, d)| Field {
                    role: (*role).clone(),
                    label: d.label.clone(),
                    input: d.input.clone(),
                })
                .collect(),
        },
    };
    Some(Offer {
        element: Element {
            id: element_id(turn, 1),
            shape,
        },
        purpose: Purpose::Details {
            flow: flow.id.clone(),
        },
    })
}

/// The note line for a form under this reply (CE-4b, finding 4): the fields' labels in the form's
/// order, so the model asks for them together. Channel-neutral: it says the details are asked for
/// together, not that a form is drawn. `None` unless the offer is a form with fields (one choice
/// detail needs no line: the model asks for that one anyway).
pub(super) fn form_line(offer: &Offer) -> Option<String> {
    let Shape::Form { fields } = &offer.element.shape else {
        return None;
    };
    if fields.is_empty() {
        return None;
    }
    let labels: Vec<&str> = fields.iter().map(|f| f.label.as_str()).collect();
    Some(format!(
        "Under this reply the customer is asked for these together: {}. In this reply ask for them together in one short sentence, not one at a time.",
        labels.join(", ")
    ))
}

/// Whether a details offer is still answerable: it is its flow's latest (the fold keeps no other),
/// its flow is on or the live pause, and that flow still waits for one of the roles it asks for.
fn details_live(offer: &Offer, at: &DetailsAt<'_>) -> bool {
    let Purpose::Details { flow } = &offer.purpose else {
        return true;
    };
    at.flow(flow).is_some_and(|(def, _, missing)| {
        offer_roles(offer, def).iter().any(|r| missing.contains(r))
    })
}

/// Whether `answer` counts, read against the log as it stood before this turn began (`state` is
/// that log's fold, `events` the log itself, `turn` the turn now starting, `details` what a
/// details answer is read against). `None` reads the message as text.
pub(super) fn accept(
    state: &SessionState,
    events: &[Event],
    turn: u32,
    answer: &Answer,
    details: &DetailsAt<'_>,
) -> Option<Accepted> {
    let offer = state
        .offers
        .iter()
        .find(|o| o.element.id == answer.element)?;
    if let Purpose::Details { flow } = &offer.purpose {
        return accept_details(offer, flow, answer, details);
    }
    let Given::Choice(picked) = &answer.given else {
        return None;
    };
    let Shape::Choices { options } = &offer.element.shape else {
        return None;
    };
    let choice = options.iter().find(|c| &c.id == picked)?;
    // What the press answers, for the recorded text: the flow, or the staged action.
    let mut what = String::new();
    let meaning = match &offer.purpose {
        Purpose::Confirm { pending } => {
            // The same rule the typed "yes" meets: the staged action is still the one pending,
            // and this is the turn right after it was staged.
            let live = state.pending_confirmation == Some(*pending)
                && state.pending_turn.is_some_and(|pt| pt + 1 == turn);
            if !live {
                return None;
            }
            let proposed = staged(events, *pending);
            if let Some((_, proposal)) = &proposed {
                what.clone_from(&proposal.action);
            }
            match choice.id.as_str() {
                CONFIRM => {
                    let (proposal_of, proposal) = proposed?;
                    Meaning::Confirm {
                        pending: *pending,
                        proposal_of,
                        proposal,
                    }
                }
                CANCEL => Meaning::Cancel,
                _ => return None,
            }
        }
        Purpose::Resume { flow } => {
            // The pause the offer was made for is still the one held.
            if state.paused.as_ref().is_none_or(|p| &p.flow != flow) {
                return None;
            }
            what.clone_from(flow);
            match choice.id.as_str() {
                CONTINUE => Meaning::Resume { flow: flow.clone() },
                NOT_NOW => Meaning::NotNow,
                _ => return None,
            }
        }
        Purpose::Details { .. } => return None,
    };
    Some(Accepted {
        answer: answer.clone(),
        said: named(&choice.label, &what),
        meaning,
    })
}

/// A press as the log keeps it: "Not now (order status)", the label and the id of what it answers
/// with `_` as a space; the bare label when there is no id.
fn named(label: &str, id: &str) -> String {
    let what = id.replace('_', " ");
    let what = what.trim();
    if what.is_empty() {
        label.to_string()
    } else {
        format!("{label} ({what})")
    }
}

/// A details answer: a choice or a form, for the roles its offer asks for that the flow still
/// misses. A form naming any other key is refused whole, as is a choice whose role cannot be told
/// exactly; a value that fails its input's check is not written, and the note says so.
fn accept_details(
    offer: &Offer,
    flow: &str,
    answer: &Answer,
    at: &DetailsAt<'_>,
) -> Option<Accepted> {
    let (def, paused, missing) = at.flow(flow)?;
    let wanted: Vec<String> = offer_roles(offer, def)
        .into_iter()
        .filter(|r| missing.contains(r))
        .collect();
    let slot = |role: &str| def.roles.get(role).cloned();
    let (said, fills, invalid) = match (&offer.element.shape, &answer.given) {
        (Shape::Choices { options }, Given::Choice(picked)) => {
            // The role must be told exactly, never guessed (a flow edited since the offer).
            let [role] = wanted.as_slice() else {
                return None;
            };
            let choice = options.iter().find(|c| &c.id == picked)?;
            let fill = Fill {
                key: slot(role)?,
                value: choice.id.clone(),
                span: (0, choice.label.len()),
                choice: true,
            };
            (choice.label.clone(), vec![fill], vec![])
        }
        (Shape::Form { fields }, Given::Form(values)) => {
            if wanted.is_empty() || values.keys().any(|k| !wanted.contains(k)) {
                return None;
            }
            let mut said = String::new();
            let mut fills = Vec::new();
            let mut invalid = Vec::new();
            for field in fields {
                let Some(raw) = values.get(&field.role).filter(|v| !v.trim().is_empty()) else {
                    continue;
                };
                if !said.is_empty() {
                    said.push_str(", ");
                }
                said.push_str(&field.label);
                said.push_str(": ");
                match field.input.check(raw) {
                    Ok(value) => {
                        // A choice shows its label, the words its id is derived from.
                        let label = match &field.input {
                            Input::Choice { options } => {
                                options.iter().find(|c| c.id == value).map(|c| &c.label)
                            }
                            _ => None,
                        };
                        let start = said.len();
                        said.push_str(label.unwrap_or(&value));
                        fills.push(Fill {
                            key: slot(&field.role)?,
                            span: (start, said.len()),
                            choice: label.is_some(),
                            value,
                        });
                    }
                    Err(bad) => {
                        // Shown as typed, cut to the longest value a field takes, so the model can
                        // say what was wrong with it.
                        said.extend(raw.trim().chars().take(MAX_VALUE_CHARS));
                        invalid.push(format!(
                            "{} was not valid ({bad}); ask for it again.",
                            field.label
                        ));
                    }
                }
            }
            if said.is_empty() {
                return None;
            }
            (said, fills, invalid)
        }
        _ => return None,
    };
    Some(Accepted {
        answer: answer.clone(),
        said,
        meaning: Meaning::Details {
            flow: flow.to_string(),
            fills,
            invalid,
            resumes: paused,
        },
    })
}

/// A message that is only an option's number ("2", "2.") as the answer it stands for, when the
/// reply it answers (the last turn's) carried one numbered choice ([`Shape::numbered`]: never the
/// confirm pair) that is still answerable. A text channel numbers only the element under the reply
/// it shows, so a number means nothing else. This is how a channel that draws only text, or a
/// WhatsApp list too long to draw, is answered. Anything else is text.
pub(super) fn typed_choice(
    state: &SessionState,
    events: &[Event],
    text: &str,
    details: &DetailsAt<'_>,
) -> Option<Answer> {
    let digits = text.trim();
    let digits = digits.strip_suffix('.').unwrap_or(digits);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: usize = digits.parse().ok()?;
    let last = events.iter().rev().find_map(|e| match &e.kind {
        EventKind::Offered { offers } if e.turn == state.turn => Some(offers),
        _ => None,
    })?;
    let mut numbered = last.iter().filter(|o| {
        o.element.shape.numbered() && state.offers.contains(o) && details_live(o, details)
    });
    let offer = numbered.next()?;
    if numbered.next().is_some() {
        return None;
    }
    let Shape::Choices { options } = &offer.element.shape else {
        return None;
    };
    let choice = options.get(n.checked_sub(1)?)?;
    Some(Answer {
        element: offer.element.id.clone(),
        given: Given::Choice(choice.id.clone()),
    })
}

/// Continue: the paused flow goes back on, decided in code (C-D2). The flow on is left as the
/// classifier's return would leave it: if it waits for a detail and is not the rest flow, it is
/// recorded `Interrupted` and becomes the new pause; otherwise `Answered`. A store that could not say
/// whether it waits (`None`) pauses nothing: nothing moves on a guess.
pub(super) fn resume(
    set: &FlowSet,
    on: Option<&str>,
    paused: &str,
    waiting: Option<bool>,
) -> FlowDecision {
    let rest = set.rest().map(|f| f.id.as_str());
    let on = on.filter(|id| set.get(id).is_some()).or(rest);
    let interrupts = waiting == Some(true) && on.is_some() && on != rest && on != Some(paused);
    FlowDecision {
        on: Some(paused.to_string()),
        why: if interrupts {
            FlowWhy::Interrupted
        } else {
            FlowWhy::Answered
        },
    }
}

/// Not now: whatever is on stays, and nothing is asked. The pause runs out as it would have.
pub(super) fn not_now(set: &FlowSet, on: Option<&str>) -> FlowDecision {
    let rest = set.rest().map(|f| f.id.as_str());
    FlowDecision {
        on: on
            .filter(|id| set.get(id).is_some())
            .or(rest)
            .map(str::to_string),
        why: FlowWhy::Answered,
    }
}

/// The `Proposed` a `PendingConfirmation` staged, with its id.
fn staged(events: &[Event], pending: EventId) -> Option<(EventId, Proposal)> {
    let proposal_of = events
        .iter()
        .find(|e| e.id == pending)
        .and_then(|e| match &e.kind {
            EventKind::PendingConfirmation { proposal_of, .. } => Some(*proposal_of),
            _ => None,
        })?;
    events
        .iter()
        .find(|e| e.id == proposal_of)
        .and_then(|e| match &e.kind {
            EventKind::Proposed { proposal } => Some((proposal_of, proposal.clone())),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::named;

    #[test]
    fn a_press_without_an_id_is_the_bare_label() {
        assert_eq!(named("Cancel", ""), "Cancel");
        assert_eq!(named("Cancel", "_"), "Cancel");
        assert_eq!(named("Not now", "order_status"), "Not now (order status)");
    }
}
