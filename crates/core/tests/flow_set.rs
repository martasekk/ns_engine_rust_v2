//! A company's flows as a set, and the rule that decides which one is on (flow-switching plan, FS-3).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::flow::{FlowDecision, FlowDef, FlowError, FlowSet, FlowWhy, GENERAL};
use nscore::{Classification, Permille};
use serde_json::json;
use std::collections::BTreeMap;

/// A flow named `id` whose one action offers `tool` once `email` is filled.
fn flow(id: &str, tool: &str, description: &str) -> FlowDef {
    serde_json::from_value(json!({
        "id": id, "version": 1,
        "description": description,
        "roles": {"email": "customer.email"},
        "required_roles": ["email"],
        "actions": [{
            "name": format!("use_{tool}"), "component": tool, "reads": [], "writes": [],
            "write_scope": "conversation", "args": {},
            "when": {"when": "roles_filled", "value": ["email"]}
        }],
        "fast_path": [], "reply_template": null
    }))
    .unwrap()
}

fn shop() -> FlowSet {
    FlowSet::new(vec![
        flow("order_status", "order_status", "Where an order is."),
        flow("returns", "request_return", "Sending something back."),
    ])
    .unwrap()
}

fn p(v: u16) -> Permille {
    Permille::new(v).unwrap()
}

/// Jev's answer, in per mille: general, order_status, returns.
fn answer(general: u16, order: u16, returns: u16) -> Classification {
    Classification::new(BTreeMap::from([
        (GENERAL.to_string(), p(general)),
        ("order_status".to_string(), p(order)),
        ("returns".to_string(), p(returns)),
    ]))
    .unwrap()
}

/// One row of decide's table: what it is, the flow on, Jev's answer, waiting, and the decision wanted.
type Case = (
    &'static str,
    Option<&'static str>,
    Option<Classification>,
    bool,
    FlowDecision,
);

fn decided(on: Option<&str>, why: FlowWhy) -> FlowDecision {
    FlowDecision {
        on: on.map(str::to_string),
        why,
    }
}

#[test]
fn description_and_disabled_load_and_leave_v1_files_as_they_were() {
    let v1 = json!({"id": "f", "version": 1, "roles": {}, "required_roles": [], "actions": [],
                    "fast_path": [], "reply_template": null});
    let f: FlowDef = serde_json::from_value(v1.clone()).unwrap();
    assert_eq!(f.description, "");
    assert!(!f.disabled);
    let back = serde_json::to_value(&f).unwrap();
    assert!(
        back.get("description").is_none() && back.get("disabled").is_none(),
        "{back}"
    );

    let mut with = v1;
    with["description"] = json!("Where an order is.");
    with["disabled"] = json!(true);
    let f: FlowDef = serde_json::from_value(with.clone()).unwrap();
    assert_eq!(f.description, "Where an order is.");
    assert!(f.disabled);
    let back = serde_json::to_value(&f).unwrap();
    assert_eq!(
        (&back["description"], &back["disabled"]),
        (&with["description"], &with["disabled"]),
        "a round trip keeps both"
    );
}

#[test]
fn a_set_drops_disabled_flows_and_refuses_general_and_twins() {
    let mut off = flow("returns", "request_return", "");
    off.disabled = true;
    let set = FlowSet::new(vec![flow("order_status", "order_status", ""), off]).unwrap();
    assert_eq!(set.ids().collect::<Vec<_>>(), ["order_status"]);
    assert_eq!(set.sole().map(|f| f.id.as_str()), Some("order_status"));

    assert_eq!(
        FlowSet::new(vec![flow(GENERAL, "x", "")]).err(),
        Some(FlowError::ReservedFlowId(GENERAL.to_string()))
    );
    assert_eq!(
        FlowSet::new(vec![flow("a", "x", ""), flow("a", "y", "")]).err(),
        Some(FlowError::DuplicateFlowId("a".to_string()))
    );
    assert!(shop().sole().is_none(), "two flows: none is on by itself");
}

#[test]
fn the_general_bot_is_offered_every_tool_no_flow_names() {
    let registered = ["order_status", "request_return", "get_time"].map(String::from);
    let offer = shop().general_offer(&registered);
    assert_eq!(offer.tools.into_iter().collect::<Vec<_>>(), ["get_time"]);
    assert!(offer.missing.is_empty());
}

#[test]
fn the_general_bot_is_told_what_it_can_help_with() {
    let note = shop().capabilities().expect("a note");
    assert!(note.contains("order_status: Where an order is."), "{note}");
    assert!(note.contains("returns: Sending something back."), "{note}");
    let bare = FlowSet::new(vec![flow("a", "x", ""), flow("b", "y", "")]).unwrap();
    let note = bare.capabilities().expect("a note");
    assert!(note.contains("- a") && note.contains("- b"), "{note}");
    assert_eq!(FlowSet::new(vec![]).unwrap().capabilities(), None);
}

#[test]
fn decide_switches_keeps_and_ends_by_the_plan_s_rule() {
    let set = shop();
    let min = p(700);
    let cases: Vec<Case> = vec![
        (
            "a confident flow switches on",
            None,
            Some(answer(0, 1000, 0)),
            false,
            decided(Some("order_status"), FlowWhy::Switched),
        ),
        (
            "a confident other flow switches over",
            Some("order_status"),
            Some(answer(0, 50, 950)),
            false,
            decided(Some("returns"), FlowWhy::Switched),
        ),
        (
            "the same flow again changes nothing",
            Some("returns"),
            Some(answer(0, 0, 1000)),
            true,
            decided(Some("returns"), FlowWhy::Unchanged),
        ),
        (
            "general while none is on changes nothing",
            None,
            Some(answer(1000, 0, 0)),
            false,
            decided(None, FlowWhy::Unchanged),
        ),
        (
            "general ends a flow that waits for nothing",
            Some("order_status"),
            Some(answer(990, 10, 0)),
            false,
            decided(None, FlowWhy::Ended),
        ),
        (
            "general interrupts a flow that waits for a detail (flow-closing plan)",
            Some("order_status"),
            Some(answer(990, 10, 0)),
            true,
            decided(None, FlowWhy::Interrupted),
        ),
        (
            "below the threshold keeps what was on",
            Some("order_status"),
            Some(answer(0, 360, 640)),
            true,
            decided(Some("order_status"), FlowWhy::KeptLowConfidence),
        ),
        (
            "exactly at the threshold counts",
            None,
            Some(answer(300, 0, 700)),
            false,
            decided(Some("returns"), FlowWhy::Switched),
        ),
        (
            "no answer keeps what was on",
            Some("returns"),
            None,
            false,
            decided(Some("returns"), FlowWhy::KeptOnError),
        ),
        (
            "a flow no longer in the set is off",
            Some("gone"),
            None,
            false,
            decided(None, FlowWhy::KeptOnError),
        ),
    ];
    for (name, on, answer, waiting, want) in cases {
        assert_eq!(
            set.decide(on, answer.as_ref(), waiting, min),
            want,
            "{name}"
        );
    }
}

#[test]
fn an_answer_naming_a_flow_outside_the_set_changes_nothing() {
    let odd = Classification::new(BTreeMap::from([
        (GENERAL.to_string(), p(0)),
        ("billing".to_string(), p(1000)),
    ]))
    .unwrap();
    assert_eq!(
        shop().decide(Some("returns"), Some(&odd), false, p(700)),
        decided(Some("returns"), FlowWhy::KeptOnError)
    );
}

#[test]
fn permille_and_classification_check_what_they_are_given() {
    assert!(Permille::new(1000).is_some());
    assert!(Permille::new(1001).is_none());
    assert_eq!(
        Permille::from_probability(0.64).map(Permille::get),
        Some(640)
    );
    assert!(Permille::from_probability(1.2).is_none());
    assert!(Permille::from_probability(f64::NAN).is_none());
    // Servers round: a sum within 5 of 1000 is accepted, anything further is not.
    let sum = |a: u16, b: u16| {
        Classification::new(BTreeMap::from([
            ("a".to_string(), p(a)),
            ("b".to_string(), p(b)),
        ]))
    };
    assert!(sum(497, 498).is_some());
    assert!(sum(400, 500).is_none());
    assert!(Classification::new(BTreeMap::new()).is_none());
    let top = sum(360, 640)
        .unwrap()
        .top()
        .map(|(k, v)| (k.to_string(), v.get()));
    assert_eq!(top, Some(("b".to_string(), 640)));
}
