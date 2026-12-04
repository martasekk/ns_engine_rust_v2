//! The elements a reply carries, and the answers to them (chat-elements plan).
//!
//! The engine decides every element in code, from the log; the model never attaches one. An
//! answer is never trusted: it counts only when it names an offer the log says is still live, and
//! one of that offer's own options. Anything else is read as the plain text the channel sent with
//! it.
//!
//! CE-2a: the confirm / cancel pair on a staged action. CE-2b: continue / not now on the turn
//! that offers a paused flow back, and a typed option number. A flow's details (CE-2c) come next.

use crate::state::SessionState;
use nscore::chat::{
    Answer, Choice, Element, ElementId, Given, Labels, Offer, Purpose, Shape, CANCEL, CONFIRM,
};
use nscore::flow::{FlowDecision, FlowSet, FlowWhy};
use nscore::{Event, EventId, EventKind, Proposal};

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
    /// as the customer was shown it. Recorded as the turn's `UserSaid`.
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
}

impl Meaning {
    /// Whether the answer settles which flow is on, so the classifier is not asked.
    pub(super) fn decides_the_flow(&self) -> bool {
        matches!(self, Meaning::Resume { .. } | Meaning::NotNow)
    }
}

/// Whether `answer` counts, read against the log as it stood before this turn began (`state` is
/// that log's fold, `events` the log itself, `turn` the turn now starting). `None` reads the
/// message as text.
pub(super) fn accept(
    state: &SessionState,
    events: &[Event],
    turn: u32,
    answer: &Answer,
) -> Option<Accepted> {
    let offer = state
        .offers
        .iter()
        .find(|o| o.element.id == answer.element)?;
    let Given::Choice(picked) = &answer.given else {
        return None;
    };
    let Shape::Choices { options } = &offer.element.shape else {
        return None;
    };
    let choice = options.iter().find(|c| &c.id == picked)?;
    let meaning = match &offer.purpose {
        Purpose::Confirm { pending } => {
            // The same rule the typed "yes" meets: the staged action is still the one pending,
            // and this is the turn right after it was staged.
            let live = state.pending_confirmation == Some(*pending)
                && state.pending_turn.is_some_and(|pt| pt + 1 == turn);
            if !live {
                return None;
            }
            match choice.id.as_str() {
                CONFIRM => {
                    let (proposal_of, proposal) = staged(events, *pending)?;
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
            match choice.id.as_str() {
                CONTINUE => Meaning::Resume { flow: flow.clone() },
                NOT_NOW => Meaning::NotNow,
                _ => return None,
            }
        }
        // CE-2c.
        Purpose::Details { .. } => return None,
    };
    Some(Accepted {
        answer: answer.clone(),
        said: choice.label.clone(),
        meaning,
    })
}

/// A message that is only an option's number ("2", "2.") while exactly one numbered choice is live
/// ([`Shape::numbered`]: never the confirm pair), as the answer it stands for. This is how a channel
/// that draws only text, or a WhatsApp list too long to draw, is answered. Anything else is text.
pub(super) fn typed_choice(state: &SessionState, text: &str) -> Option<Answer> {
    let digits = text.trim();
    let digits = digits.strip_suffix('.').unwrap_or(digits);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: usize = digits.parse().ok()?;
    let mut numbered = state.offers.iter().filter(|o| o.element.shape.numbered());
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
