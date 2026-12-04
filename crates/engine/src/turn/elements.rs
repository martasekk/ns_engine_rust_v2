//! The elements a reply carries, and the answers to them (chat-elements plan).
//!
//! The engine decides every element in code, from the log; the model never attaches one. An
//! answer is never trusted: it counts only when it names an offer the log says is still live, and
//! one of that offer's own options. Anything else is read as the plain text the channel sent with
//! it.
//!
//! CE-2a: the confirm / cancel pair on a staged action. Continue / not now (CE-2b) and a flow's
//! details (CE-2c) come next.

use crate::state::SessionState;
use nscore::chat::{Answer, Choice, Element, ElementId, Given, Labels, Offer, Purpose, Shape};
use nscore::{Event, EventId, EventKind, Proposal};

/// The option id of the confirm button.
pub(super) const CONFIRM: &str = "confirm";
/// The option id of the cancel button.
pub(super) const CANCEL: &str = "cancel";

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
        // CE-2b and CE-2c.
        Purpose::Resume { .. } | Purpose::Details { .. } => return None,
    };
    Some(Accepted {
        answer: answer.clone(),
        said: choice.label.clone(),
        meaning,
    })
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
