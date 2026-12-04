//! A flow is the old flow engine's script format, loaded unchanged. In v2 it narrows which
//! registered tools the emitter is offered and names the details still to collect. Fields v2
//! does not act on yet (fast path, templates, follow-up, action writes) are kept, so a round
//! trip through this module loses nothing.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "when", content = "value", rename_all = "snake_case")]
pub enum Guard {
    Always,
    Never,
    RolesFilled(Vec<String>),
    RoleMissing(String),
    IntentIs(String),
    /// A detail's stored value is one of `any_of` (see [`FlowDef::edge_after`]). Allowed only on an
    /// edge ([`Handoff::when`]): `validate` refuses it in `actions[].when`, and
    /// [`FlowDef::guard_holds`], which sees no values, never holds it.
    RoleIs {
        role: String,
        any_of: Vec<String>,
    },
}

/// Where an action's writes are kept. Stored as written; v2 does not act on it yet.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteScope {
    Turn,
    Flow,
    Conversation,
    User,
}

/// One action as written in configuration. `reads` and `args` values are raw
/// ref strings: either "$out:<action>.<field>" or a ROLE name.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ActionDecl {
    pub name: String,
    pub component: String,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub write_scope: WriteScope,
    pub args: BTreeMap<String, String>,
    pub when: Guard,
    /// Where the conversation goes after this action's tool returns: the first edge whose
    /// conditions hold (handoffs plan). Left out of the JSON when empty, so v1 files round-trip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub then: Vec<Handoff>,
}

/// What a tool did, as an edge tests it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeOn {
    /// The tool returned without an error.
    #[default]
    Done,
    /// The tool returned the error kind [`crate::REFUSED`]: it did not act.
    Refused,
}

impl EdgeOn {
    fn is_done(&self) -> bool {
        *self == EdgeOn::Done
    }
}

/// One edge of the company's flow graph: after an action's tool returns with `on`, and while
/// `when` holds over the stored details, the flow named `to` (or the rest node, [`REST`]) is on,
/// once the target's roles in `forget` are forgotten.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Handoff {
    #[serde(default, skip_serializing_if = "EdgeOn::is_done")]
    pub on: EdgeOn,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Guard>,
    pub to: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forget: Vec<String>,
}

/// A rule that answers a structured event without the LLM. `match_on` is
/// compared against `UniversalTurnInput::event_id`; `pattern` (when present)
/// is a plain substring test on the text, kept deliberately dumber than a
/// regex so the fast path cannot become a second rule engine.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct FastPathRule {
    pub match_on: Option<String>,
    pub pattern: Option<String>,
    pub sets: BTreeMap<String, serde_json::Value>,
    pub reply_template: String,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct FlowDef {
    pub id: String,
    pub version: u32,
    /// The only place slot names exist.
    pub roles: BTreeMap<String, String>,
    pub required_roles: Vec<String>,
    pub actions: Vec<ActionDecl>,
    pub fast_path: Vec<FastPathRule>,
    pub reply_template: Option<String>,
    /// Reply templates by id. A template reply is rendered here with no model
    /// call, which is what makes the fast path free.
    #[serde(default)]
    pub templates: BTreeMap<String, String>,
    /// Wake this conversation this many milliseconds after a turn settles.
    /// None means no follow-up.
    #[serde(default)]
    pub follow_up_ms: Option<i64>,
    /// What this flow handles, in a sentence: shown to the general bot as something it can help
    /// with, and to the classifier as this flow's option. Not in v1 files, and left out of the JSON
    /// when empty, so a v1 file round-trips unchanged.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// A flow kept on disk but not run: [`FlowSet::new`] leaves it out. Left out of the JSON when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// What kind of value a role takes, by role (chat-elements plan): a role listed here can be
    /// asked for in a form field or as a choice. Not in v1 files, and left out of the JSON when
    /// empty, so a v1 file round-trips unchanged.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, DetailInput>,
}

/// How one detail of a flow is asked for: the label the customer sees and what it accepts.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DetailInput {
    pub label: String,
    pub input: crate::chat::Input,
}

/// The option that is no flow: the company's general bot. No flow may take this id.
pub const GENERAL: &str = "general";

/// An edge's target meaning "the rest node": the company's rest flow, or the general bot when it
/// has none. No flow may take this id.
pub const REST: &str = "rest";

/// The classifier's option for a customer ending the conversation or dropping what they were doing
/// (flow-closing plan, the amendment after FC-1). It leads to the rest node like [`GENERAL`], but
/// pauses nothing. No flow may take this id.
pub const CLOSING: &str = "closing";

/// How many turns a pause lasts: a flow interrupted on turn T is paused on T, T+1 and T+2.
pub const PAUSE_TURNS: u32 = 3;

/// A flow left by a side question while it still waited for a detail (flow-closing plan): the
/// conversation may come back to it for a few turns. One at a time.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Pause {
    pub flow: String,
    /// The turn of the interruption.
    pub since: u32,
}

impl Pause {
    /// Whether the pause still holds on `turn`: from the interruption's own turn for [`PAUSE_TURNS`]
    /// turns.
    pub fn live_at(&self, turn: u32) -> bool {
        turn >= self.since && turn - self.since < PAUSE_TURNS
    }
}

/// What a flow allows on one turn: the registered tools it offers, and the required roles still unfilled.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct FlowOffer {
    pub tools: BTreeSet<String>,
    pub missing: Vec<String>,
}

/// A problem in a flow definition, found by `FlowDef::validate`.
#[derive(Clone, PartialEq, Eq, Debug, thiserror::Error)]
pub enum FlowError {
    /// A name used by a guard, read, write or required role is not a role of the flow.
    #[error("flow does not define role {0}")]
    UnknownRole(String),
    /// A role maps to a slot whose name starts with '$', which is reserved.
    #[error("role {role} maps to slot {slot}, but slot names may not begin with '$'")]
    ReservedSlotPrefix { role: String, slot: String },
    /// A slot remember_fact could never write, so the role could never be filled.
    #[error("role {role} maps to slot {slot:?}, which is not a fact key: use letters, digits, '.', '-' and '_', starting and ending with a letter, digit or '_'")]
    UnwritableSlot { role: String, slot: String },
    /// A `$out:` reference is not of the shape `$out:action.field`.
    #[error("action {decl} has a malformed reference {raw}: the shape is $out:action.field")]
    BadRef { decl: String, raw: String },
    /// An action passes an arg whose value is not one of its reads.
    #[error("action {decl} has arg {arg} that is not declared in reads")]
    ArgNotDeclaredAsRead { decl: String, arg: String },
    /// Two actions that can both be enabled write the same role.
    #[error("actions {first} and {second} can both be enabled and both write role {role}")]
    ConflictingWriters {
        role: String,
        first: String,
        second: String,
    },
    /// A flow named `general`, `closing` or `rest`: the classifier's options for "no flow" and for
    /// a customer who is done, and an edge's name for the rest node.
    #[error("a flow may not be named {0}: that name is reserved")]
    ReservedFlowId(String),
    /// An edge of an action leads to the flow it belongs to.
    #[error("action {action} hands off to its own flow")]
    HandoffToItself { action: String },
    /// An edge to the rest node forgets roles; which flow rests can change, so there are none to name.
    #[error("action {action} hands off to rest and forgets roles: rest has no roles to forget")]
    ForgetOnRest { action: String },
    /// `role_is` in an action's own gate, which sees no values.
    #[error("action {action} uses role_is in its gate: role_is is only for edges")]
    RoleIsOnAction { action: String },
    /// A `role_is` with no values, which could never hold.
    #[error("action {action} has an edge whose role_is lists no values")]
    EmptyAnyOf { action: String },
    /// Warning: an edge leads to a flow the set does not hold (missing or switched off). When it is
    /// the first edge to match it still wins: nothing switches and later edges are not tried.
    #[error(
        "flow {from}, action {action}: hands off to {to}, which is missing or switched off; when this \
         edge matches, nothing switches and the edges after it are not tried"
    )]
    HandoffToUnknownFlow {
        from: String,
        action: String,
        to: String,
    },
    /// Warning: an edge forgets a role its target does not have, so that forget does nothing.
    #[error("flow {from}, action {action}: forgets {role}, which is not a role of {to}")]
    HandoffForgetsUnknownRole {
        from: String,
        action: String,
        to: String,
        role: String,
    },
    /// Warning: the company names a rest flow the set does not hold, so the general bot rests.
    #[error("the rest flow {id} is missing or switched off; the general bot rests instead")]
    UnknownRestFlow { id: String },
    /// Warning: the rest flow hands off to rest, which is itself: when the edge matches nothing
    /// switches, and the edges after it are not tried.
    #[error(
        "action {action} of the rest flow hands off to rest, which is itself; when this edge matches, \
         nothing switches and the edges after it are not tried"
    )]
    RestToRest { action: String },
    /// Two flows of one set with the same id.
    #[error("two flows are named {0}")]
    DuplicateFlowId(String),
    /// `inputs` names a role the flow does not define.
    #[error("inputs names {0}, which is not a role of the flow")]
    InputForUnknownRole(String),
    /// A choice with nothing to choose.
    #[error("the choice for {role} has no options")]
    NoChoices { role: String },
    /// A choice with more options than a WhatsApp list holds.
    #[error("the choice for {role} has {count} options; at most 10")]
    TooManyChoices { role: String, count: usize },
    /// Two options of one choice with the same id.
    #[error("the choice for {role} has two options with the id {id}")]
    DuplicateChoice { role: String, id: String },
    /// An option id that is not 1 to 64 of `A-Z a-z 0-9 _ . -`.
    #[error(
        "the choice for {role} has the option id {id:?}: use 1 to 64 letters, digits, '_', '.' or '-'"
    )]
    BadChoiceId { role: String, id: String },
    /// Warning: a choice of 3 options or fewer with a label too long for a WhatsApp button.
    #[error(
        "on WhatsApp the choice for {role} is sent as a list, not buttons: the label of option {id} is \
         over 20 characters"
    )]
    ChoiceNotButtons { role: String, id: String },
    /// Warning: a choice with a label too long for a WhatsApp list row.
    #[error(
        "on WhatsApp the choice for {role} is sent as numbered text: the label of option {id} is over \
         24 characters"
    )]
    ChoiceAsText { role: String, id: String },
    /// Warning: an edge tests a choice role for a value that is none of its option ids, so a
    /// pressed option never matches it.
    #[error(
        "action {action} has an edge on {role} being {value}, which is not one of its options"
    )]
    RoleIsNotAnOption {
        action: String,
        role: String,
        value: String,
    },
}

/// A company's flows, by id. At most one is on at a time; with none on, the bot is the company's
/// general assistant (flow-switching plan, "How it would behave").
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct FlowSet {
    flows: BTreeMap<String, FlowDef>,
    /// The flow the company names as its rest node, as given; [`FlowSet::rest`] says whether the
    /// set holds it.
    rest: Option<String>,
}

/// Which flow is on after a turn's decision, and why.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FlowDecision {
    pub on: Option<String>,
    pub why: FlowWhy,
}

/// Why a [`FlowDecision`] came out as it did.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowWhy {
    /// A confident answer named a flow other than the one on.
    Switched,
    /// A confident answer named what was already the case: the flow on, or general with none on.
    Unchanged,
    /// The customer is answering a confirmation the flow on asked for, so nothing was asked and the
    /// flow stays (classifier-router D3). Serialized `kept_waiting`, its name from before the
    /// flow-closing plan, when a confident `general` also kept a flow that waited for a detail.
    KeptWaiting,
    /// No option reached the threshold: whatever was on stays.
    KeptLowConfidence,
    /// No answer (an error, a timeout), one naming no flow of the set, or a store that could not
    /// say whether the flow on waits when that changed the outcome: whatever was on stays.
    KeptOnError,
    /// A confident `general` while the flow on waits for nothing, or a confident `closing`: the
    /// rest node is on now, and nothing is paused.
    Ended,
    /// A confident `general` or another flow while the flow on (not the rest flow) still waits for a
    /// detail: the conversation moves, and the flow left is paused (flow-closing plan).
    Interrupted,
    /// No classifier is configured, so nothing was asked.
    NoClassifier,
    /// An edge of the flow on fired after its action's tool returned (handoffs plan). Nothing was
    /// asked.
    HandedOff,
    /// The customer answered an element the engine offered (chat-elements plan: continue or not
    /// now on a paused flow); nothing was asked.
    Answered,
}

impl FlowSet {
    /// The flows a company runs. Disabled flows are left out; a flow named [`GENERAL`], [`CLOSING`]
    /// or [`REST`] and two flows with one id are refused.
    pub fn new(flows: Vec<FlowDef>) -> Result<Self, FlowError> {
        let mut by_id = BTreeMap::new();
        for flow in flows {
            if [GENERAL, CLOSING, REST].contains(&flow.id.as_str()) {
                return Err(FlowError::ReservedFlowId(flow.id));
            }
            if by_id.contains_key(&flow.id) {
                return Err(FlowError::DuplicateFlowId(flow.id));
            }
            if !flow.disabled {
                by_id.insert(flow.id.clone(), flow);
            }
        }
        Ok(Self {
            flows: by_id,
            rest: None,
        })
    }

    /// The same set, with the flow the company names as its rest node (`None`: the general bot).
    /// A name the set does not hold is kept and reported by [`FlowSet::warnings`], and the general
    /// bot rests.
    pub fn with_rest(mut self, rest: Option<String>) -> Self {
        self.rest = rest;
        self
    }

    /// The rest flow: the one the company names, when the set holds it.
    pub fn rest(&self) -> Option<&FlowDef> {
        self.rest.as_deref().and_then(|id| self.flows.get(id))
    }

    fn rest_id(&self) -> Option<&str> {
        self.rest().map(|f| f.id.as_str())
    }

    /// What is worth telling the owner about the set, none of which stops it running: an edge to a
    /// flow the set does not hold, a forget of a role the target lacks, a rest flow the set does not
    /// hold, and the rest flow handing off to rest.
    pub fn warnings(&self) -> Vec<FlowError> {
        let mut found = Vec::new();
        if let Some(id) = &self.rest {
            if !self.flows.contains_key(id) {
                found.push(FlowError::UnknownRestFlow { id: id.clone() });
            }
        }
        for flow in self.flows.values() {
            for action in &flow.actions {
                for edge in &action.then {
                    if edge.to == REST {
                        if self.rest_id() == Some(flow.id.as_str()) {
                            found.push(FlowError::RestToRest {
                                action: action.name.clone(),
                            });
                        }
                        continue;
                    }
                    let Some(target) = self.flows.get(&edge.to) else {
                        found.push(FlowError::HandoffToUnknownFlow {
                            from: flow.id.clone(),
                            action: action.name.clone(),
                            to: edge.to.clone(),
                        });
                        continue;
                    };
                    for role in &edge.forget {
                        if !target.roles.contains_key(role) {
                            found.push(FlowError::HandoffForgetsUnknownRole {
                                from: flow.id.clone(),
                                action: action.name.clone(),
                                to: edge.to.clone(),
                                role: role.clone(),
                            });
                        }
                    }
                }
            }
        }
        found
    }

    pub fn get(&self, id: &str) -> Option<&FlowDef> {
        self.flows.get(id)
    }

    /// The flow ids, in order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.flows.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.flows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.flows.is_empty()
    }

    /// The flow that is on without being asked: the only one, when there is exactly one.
    pub fn sole(&self) -> Option<&FlowDef> {
        match self.flows.values().collect::<Vec<_>>().as_slice() {
            [only] => Some(only),
            _ => None,
        }
    }

    /// Every tool some flow of the set offers. The general bot is offered none of them.
    pub fn flow_tools(&self) -> BTreeSet<String> {
        self.flows
            .values()
            .flat_map(|f| f.actions.iter().map(|a| a.component.clone()))
            .collect()
    }

    /// What the general bot is offered: the registered tools no flow names, and nothing missing.
    pub fn general_offer(&self, registered: &[String]) -> FlowOffer {
        let only_flows = self.flow_tools();
        FlowOffer {
            tools: registered
                .iter()
                .filter(|t| !only_flows.contains(*t))
                .cloned()
                .collect(),
            missing: Vec::new(),
        }
    }

    /// The general bot's guidance line: one entry per flow, with its description when it has one.
    /// The rest flow is left out, since the conversation is already there when the line is shown.
    /// `None` when no flow is left to list.
    pub fn capabilities(&self) -> Option<String> {
        let listed: Vec<&FlowDef> = self
            .flows
            .values()
            .filter(|f| Some(f.id.as_str()) != self.rest_id())
            .collect();
        if listed.is_empty() {
            return None;
        }
        let list = listed
            .iter()
            .map(|f| {
                if f.description.trim().is_empty() {
                    format!("- {}", f.id)
                } else {
                    format!("- {}: {}", f.id, f.description.trim())
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!(
            "Besides general questions, this assistant handles:\n{list}\nAnswer anything else as the \
             company's general assistant."
        ))
    }

    /// The live rule of the flow-switching plan, as the flow-closing plan changed it. `on` is the
    /// flow on before this turn, `answer` the classifier's (None after an error or a timeout),
    /// `waiting` whether the flow on still needs a detail, and `min` the confidence an answer must
    /// reach to change anything.
    ///
    /// A confident `general` or another flow moves the conversation even while the flow on waits;
    /// leaving a waiting flow is then `Interrupted`, and the engine pauses it. The rest flow is never
    /// interrupted (resting is no task to come back to). A confident `closing` ends the flow on with
    /// nothing paused.
    pub fn decide(
        &self,
        on: Option<&str>,
        answer: Option<&crate::Classification>,
        waiting: bool,
        min: crate::Permille,
    ) -> FlowDecision {
        // A flow taken out of the set since it was switched on is off, and with none on the rest
        // flow is on (handoffs plan: the rest node).
        let rest = self.rest_id();
        let on = on
            .filter(|id| self.flows.contains_key(*id))
            .or(rest)
            .map(str::to_string);
        let keep = |why| FlowDecision {
            on: on.clone(),
            why,
        };
        let Some((top, p)) = answer.and_then(crate::Classification::top) else {
            return keep(FlowWhy::KeptOnError);
        };
        if p < min {
            return keep(FlowWhy::KeptLowConfidence);
        }
        // Leaving a flow that still waits for a detail pauses it, unless it is the rest flow.
        let interrupts = waiting && on.is_some() && on.as_deref() != rest;
        // The rest flow is reached through `general`, not as an option of its own; an answer that
        // names it (an older log) means the same.
        if top == GENERAL || top == CLOSING || Some(top) == rest {
            return match on.as_deref() {
                None => keep(FlowWhy::Unchanged),
                Some(id) if Some(id) == rest => keep(FlowWhy::Unchanged),
                Some(_) => FlowDecision {
                    on: rest.map(str::to_string),
                    why: if interrupts && top != CLOSING {
                        FlowWhy::Interrupted
                    } else {
                        FlowWhy::Ended
                    },
                },
            };
        }
        if on.as_deref() == Some(top) {
            return keep(FlowWhy::Unchanged);
        }
        if !self.flows.contains_key(top) {
            return keep(FlowWhy::KeptOnError);
        }
        FlowDecision {
            on: Some(top.to_string()),
            why: if interrupts {
                FlowWhy::Interrupted
            } else {
                FlowWhy::Switched
            },
        }
    }
}

/// The `role_is` rule: text is trimmed and lowercased (Unicode) on both sides; a number or a boolean
/// compares by its JSON text (`42`, `true`); null, an array or an object never matches.
fn value_is_one_of(value: &serde_json::Value, any_of: &[String]) -> bool {
    let norm = |s: &str| s.trim().to_lowercase();
    let stored = match value {
        serde_json::Value::String(s) => norm(s),
        serde_json::Value::Number(_) | serde_json::Value::Bool(_) => value.to_string(),
        serde_json::Value::Null | serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            return false
        }
    };
    any_of.iter().any(|want| norm(want) == stored)
}

/// True when remember_fact can store a fact under `s`. The rule mirrors the key check in
/// `crates/engine/src/turn/builtins.rs` (remember_fact), which trims edge characters first.
fn writable_key(s: &str) -> bool {
    let edge_ok = |c: char| c.is_ascii_alphanumeric() || c == '_';
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
        && s.chars().next().is_some_and(edge_ok)
        && s.chars().last().is_some_and(edge_ok)
}

impl FlowDef {
    /// True when `role` maps to a slot and that slot is in `filled`.
    pub fn role_filled(&self, role: &str, filled: &BTreeSet<String>) -> bool {
        self.roles
            .get(role)
            .is_some_and(|slot| filled.contains(slot))
    }

    /// Whether a guard holds, given the filled fact keys and the intent (None when unknown).
    pub fn guard_holds(
        &self,
        guard: &Guard,
        filled: &BTreeSet<String>,
        intent: Option<&str>,
    ) -> bool {
        match guard {
            Guard::Always => true,
            Guard::Never => false,
            Guard::RolesFilled(roles) => roles.iter().all(|r| self.role_filled(r, filled)),
            Guard::RoleMissing(role) => !self.role_filled(role, filled),
            Guard::IntentIs(want) => intent == Some(want.as_str()),
            // Needs the details' values, which only an edge sees (`edge_after`).
            Guard::RoleIs { .. } => false,
        }
    }

    /// The edge that fires after a tool named `component` returned with `outcome`, given the stored
    /// details (fact key to value): among this flow's actions on that component whose own gate
    /// holds, in file order, the first edge, in its action's order, whose `on` is `outcome` and whose
    /// `when` holds.
    pub fn edge_after(
        &self,
        component: &str,
        outcome: EdgeOn,
        details: &BTreeMap<String, serde_json::Value>,
    ) -> Option<&Handoff> {
        let filled: BTreeSet<String> = details.keys().cloned().collect();
        self.actions
            .iter()
            .filter(|a| a.component == component && self.guard_holds(&a.when, &filled, None))
            .flat_map(|a| a.then.iter())
            .find(|edge| {
                edge.on == outcome
                    && match &edge.when {
                        None => true,
                        Some(Guard::RoleIs { role, any_of }) => self
                            .roles
                            .get(role)
                            .and_then(|slot| details.get(slot))
                            .is_some_and(|value| value_is_one_of(value, any_of)),
                        Some(guard) => self.guard_holds(guard, &filled, None),
                    }
            })
    }

    /// Every problem in the definition, in a fixed order, with exact duplicates removed.
    pub fn validate(&self) -> Vec<FlowError> {
        let mut found = Vec::new();
        for (role, slot) in &self.roles {
            if slot.starts_with('$') {
                found.push(FlowError::ReservedSlotPrefix {
                    role: role.clone(),
                    slot: slot.clone(),
                });
            } else if !writable_key(slot) {
                found.push(FlowError::UnwritableSlot {
                    role: role.clone(),
                    slot: slot.clone(),
                });
            }
        }
        for action in &self.actions {
            self.check_guard_roles(&action.when, &mut found);
            if let Guard::RoleIs { .. } = &action.when {
                found.push(FlowError::RoleIsOnAction {
                    action: action.name.clone(),
                });
            }
            for edge in &action.then {
                if edge.to == self.id {
                    found.push(FlowError::HandoffToItself {
                        action: action.name.clone(),
                    });
                }
                if edge.to == REST && !edge.forget.is_empty() {
                    found.push(FlowError::ForgetOnRest {
                        action: action.name.clone(),
                    });
                }
                if let Some(guard) = &edge.when {
                    self.check_guard_roles(guard, &mut found);
                    if let Guard::RoleIs { any_of, .. } = guard {
                        if any_of.is_empty() {
                            found.push(FlowError::EmptyAnyOf {
                                action: action.name.clone(),
                            });
                        }
                    }
                }
            }
        }
        for role in &self.required_roles {
            self.check_role(role, &mut found);
        }
        for action in &self.actions {
            for raw in action.reads.iter().chain(action.args.values()) {
                if let Some(rest) = raw.strip_prefix("$out:") {
                    match rest.split_once('.') {
                        Some((act, field)) if !act.is_empty() && !field.is_empty() => {}
                        _ => found.push(FlowError::BadRef {
                            decl: action.name.clone(),
                            raw: raw.clone(),
                        }),
                    }
                } else {
                    self.check_role(raw, &mut found);
                }
            }
            for role in &action.writes {
                self.check_role(role, &mut found);
            }
            for (arg, value) in &action.args {
                if !action.reads.contains(value) {
                    found.push(FlowError::ArgNotDeclaredAsRead {
                        decl: action.name.clone(),
                        arg: arg.clone(),
                    });
                }
            }
        }
        found.extend(self.conflicting_writers());
        found.extend(self.input_errors());
        let mut unique: Vec<FlowError> = Vec::new();
        for error in found {
            if !unique.contains(&error) {
                unique.push(error);
            }
        }
        unique
    }

    /// What is wrong with `inputs`: a role the flow lacks, and a choice with no options, more than
    /// [`crate::chat::MAX_CHOICES`], or duplicate or ill-formed ids.
    fn input_errors(&self) -> Vec<FlowError> {
        use crate::chat::{valid_choice_id, Input, MAX_CHOICES};
        let mut found = Vec::new();
        for (role, detail) in &self.inputs {
            if !self.roles.contains_key(role) {
                found.push(FlowError::InputForUnknownRole(role.clone()));
            }
            let Input::Choice { options } = &detail.input else {
                continue;
            };
            if options.is_empty() {
                found.push(FlowError::NoChoices { role: role.clone() });
            }
            if options.len() > MAX_CHOICES {
                found.push(FlowError::TooManyChoices {
                    role: role.clone(),
                    count: options.len(),
                });
            }
            let mut seen = BTreeSet::new();
            for option in options {
                if !valid_choice_id(&option.id) {
                    found.push(FlowError::BadChoiceId {
                        role: role.clone(),
                        id: option.id.clone(),
                    });
                }
                if !seen.insert(option.id.as_str()) {
                    found.push(FlowError::DuplicateChoice {
                        role: role.clone(),
                        id: option.id.clone(),
                    });
                }
            }
        }
        found
    }

    /// What is worth telling the owner about this flow, none of which stops it running: where
    /// WhatsApp draws a choice as a list instead of buttons, or as numbered text, because a label
    /// is long; and an edge's `role_is` on a choice role naming a value that is none of its option
    /// ids, so a pressed option never matches it.
    pub fn warnings(&self) -> Vec<FlowError> {
        use crate::chat::Input;
        const BUTTON_TITLE: usize = 20;
        const ROW_TITLE: usize = 24;
        const MAX_BUTTONS: usize = 3;
        let mut found = Vec::new();
        for (role, detail) in &self.inputs {
            let Input::Choice { options } = &detail.input else {
                continue;
            };
            for option in options {
                let len = option.label.chars().count();
                if len > ROW_TITLE {
                    found.push(FlowError::ChoiceAsText {
                        role: role.clone(),
                        id: option.id.clone(),
                    });
                } else if len > BUTTON_TITLE && options.len() <= MAX_BUTTONS {
                    found.push(FlowError::ChoiceNotButtons {
                        role: role.clone(),
                        id: option.id.clone(),
                    });
                }
            }
        }
        for action in &self.actions {
            for edge in &action.then {
                let Some(Guard::RoleIs { role, any_of }) = &edge.when else {
                    continue;
                };
                let Some(DetailInput {
                    input: Input::Choice { options },
                    ..
                }) = self.inputs.get(role)
                else {
                    continue;
                };
                for value in any_of {
                    if !options.iter().any(|o| &o.id == value) {
                        found.push(FlowError::RoleIsNotAnOption {
                            action: action.name.clone(),
                            role: role.clone(),
                            value: value.clone(),
                        });
                    }
                }
            }
        }
        found
    }

    /// Pushes `UnknownRole` when `role` is not a role of the flow.
    fn check_role(&self, role: &str, found: &mut Vec<FlowError>) {
        if !self.roles.contains_key(role) {
            found.push(FlowError::UnknownRole(role.to_string()));
        }
    }

    /// Pushes `UnknownRole` for each role a guard names that is not a role of the flow.
    fn check_guard_roles(&self, guard: &Guard, found: &mut Vec<FlowError>) {
        match guard {
            Guard::RolesFilled(roles) => {
                for role in roles {
                    self.check_role(role, found);
                }
            }
            Guard::RoleMissing(role) | Guard::RoleIs { role, .. } => self.check_role(role, found),
            Guard::Always | Guard::Never | Guard::IntentIs(_) => {}
        }
    }

    /// Pairs of actions that can both be enabled in one state and write the same role.
    /// States are: nothing filled or everything filled, crossed with each intent.
    fn conflicting_writers(&self) -> Vec<FlowError> {
        // shortcut: only the two extreme fill states are checked, not every subset of slots,
        // so a conflict that appears only in a partial fill is missed; upgrade when guards get richer.
        let all: BTreeSet<String> = self.roles.values().cloned().collect();
        let empty = BTreeSet::new();
        let mut intents: Vec<Option<&str>> = vec![None];
        for action in &self.actions {
            if let Guard::IntentIs(want) = &action.when {
                if !intents.contains(&Some(want.as_str())) {
                    intents.push(Some(want.as_str()));
                }
            }
        }
        let mut found = Vec::new();
        for filled in [&empty, &all] {
            for intent in &intents {
                let enabled: Vec<&ActionDecl> = self
                    .actions
                    .iter()
                    .filter(|a| self.guard_holds(&a.when, filled, *intent))
                    .collect();
                for (i, first) in enabled.iter().enumerate() {
                    for second in &enabled[i + 1..] {
                        for role in &first.writes {
                            if second.writes.contains(role) {
                                found.push(FlowError::ConflictingWriters {
                                    role: role.clone(),
                                    first: first.name.clone(),
                                    second: second.name.clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
        found
    }

    /// The tools the flow offers with no intent, and the required roles still unfilled.
    pub fn offer(&self, filled: &BTreeSet<String>) -> FlowOffer {
        let tools = self
            .actions
            .iter()
            .filter(|a| self.guard_holds(&a.when, filled, None))
            .map(|a| a.component.clone())
            .collect();
        let missing = self
            .required_roles
            .iter()
            .filter(|r| !self.role_filled(r, filled))
            .cloned()
            .collect();
        FlowOffer { tools, missing }
    }

    /// The guidance line naming each missing role and its fact key; None when nothing is missing.
    pub fn note(&self, offer: &FlowOffer) -> Option<String> {
        if offer.missing.is_empty() {
            return None;
        }
        let list = offer
            .missing
            .iter()
            .map(|role| {
                let slot = self.roles.get(role).map_or(role.as_str(), String::as_str);
                format!("{role} (key {slot})")
            })
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "Flow {}: still needed: {list}. Ask the user for one at a time; when they give one, store it with remember_fact under the key shown.",
            self.id
        ))
    }
}
