//! The company's flows as a graph: edges on actions, their conditions, and the rest node
//! (handoffs plan, FH-1).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::flow::{EdgeOn, FlowDecision, FlowDef, FlowError, FlowSet, FlowWhy, GENERAL, REST};
use nscore::{Classification, Permille};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// A flow `id` with roles `email` and `resolution`, `email` required, and one action `act` on
/// `tool`, gated on `email`, whose edges are `then`.
fn flow(id: &str, tool: &str, then: Value) -> FlowDef {
    serde_json::from_value(json!({
        "id": id, "version": 1,
        "description": format!("The {id} flow."),
        "roles": {"email": "customer.email", "resolution": "return.resolution"},
        "required_roles": ["email"],
        "actions": [{
            "name": "act", "component": tool, "reads": [], "writes": [],
            "write_scope": "conversation", "args": {},
            "when": {"when": "roles_filled", "value": ["email"]},
            "then": then
        }],
        "fast_path": [], "reply_template": null
    }))
    .unwrap()
}

fn details(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn p(v: u16) -> Permille {
    Permille::new(v).unwrap()
}

fn answer(pairs: &[(&str, u16)]) -> Classification {
    Classification::new(pairs.iter().map(|(k, v)| (k.to_string(), p(*v))).collect()).unwrap()
}

fn decided(on: Option<&str>, why: FlowWhy) -> FlowDecision {
    FlowDecision {
        on: on.map(str::to_string),
        why,
    }
}

#[test]
fn the_sample_flows_read_and_write_back_unchanged() {
    for src in [
        include_str!("../../../app/src/admin/sample_flows/order_status.json"),
        include_str!("../../../app/src/admin/sample_flows/returns.json"),
        include_str!("../../../app/src/admin/sample_flows/arrange_pickup.json"),
        include_str!("../../../app/src/admin/sample_flows/triage.json"),
    ] {
        let original: Value = serde_json::from_str(src).unwrap();
        let flow: FlowDef = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(serde_json::to_value(&flow).unwrap(), original);
    }
}

#[test]
fn edges_round_trip_and_leave_their_defaults_out() {
    let edges = json!([
        {"on": "refused", "to": "rest"},
        {"when": {"when": "role_is", "value": {"role": "resolution", "any_of": ["exchange"]}},
         "to": "exchange", "forget": ["email"]},
        {"to": "pickup"}
    ]);
    let f = flow("returns", "request_return", edges.clone());
    let back = serde_json::to_value(&f).unwrap();
    assert_eq!(back["actions"][0]["then"], edges);
    let plain = &f.actions[0].then[2];
    assert_eq!(plain.on, EdgeOn::Done);
    assert_eq!(plain.when, None);
    assert!(plain.forget.is_empty());
    // An action with no edges writes no `then`.
    let none = flow("returns", "request_return", json!([]));
    let back = serde_json::to_value(&none).unwrap();
    assert!(back["actions"][0].get("then").is_none(), "{back}");
}

#[test]
fn validate_refuses_edges_that_cannot_work() {
    let cases: Vec<(&str, Value, FlowError)> = vec![
        (
            "an edge to its own flow",
            json!([{"to": "returns"}]),
            FlowError::HandoffToItself {
                action: "act".into(),
            },
        ),
        (
            "forgetting on the way to rest",
            json!([{"to": "rest", "forget": ["email"]}]),
            FlowError::ForgetOnRest {
                action: "act".into(),
            },
        ),
        (
            "role_is with no values",
            json!([{"when": {"when": "role_is", "value": {"role": "resolution", "any_of": []}}, "to": "x"}]),
            FlowError::EmptyAnyOf {
                action: "act".into(),
            },
        ),
        (
            "an edge guard naming an unknown role",
            json!([{"when": {"when": "role_missing", "value": "nope"}, "to": "x"}]),
            FlowError::UnknownRole("nope".into()),
        ),
        (
            "role_is naming an unknown role",
            json!([{"when": {"when": "role_is", "value": {"role": "nope", "any_of": ["a"]}}, "to": "x"}]),
            FlowError::UnknownRole("nope".into()),
        ),
    ];
    for (name, then, want) in cases {
        let errors = flow("returns", "request_return", then).validate();
        assert!(errors.contains(&want), "{name}: {errors:?}");
    }
    let mut gated = flow("returns", "request_return", json!([]));
    gated.actions[0].when = serde_json::from_value(
        json!({"when": "role_is", "value": {"role": "resolution", "any_of": ["refund"]}}),
    )
    .unwrap();
    assert!(gated.validate().contains(&FlowError::RoleIsOnAction {
        action: "act".into()
    }));
    // role_is never holds as a gate, which sees no values.
    assert!(gated
        .offer(&["customer.email".to_string()].into())
        .tools
        .is_empty());
}

#[test]
fn a_cycle_is_a_valid_graph_and_rest_is_a_reserved_id() {
    let a = flow("returns", "request_return", json!([{"to": "pickup"}]));
    let b = flow(
        "pickup",
        "book_pickup",
        json!([{"to": "returns", "forget": ["email"]}]),
    );
    assert!(a.validate().is_empty(), "{:?}", a.validate());
    assert!(b.validate().is_empty(), "{:?}", b.validate());
    let set = FlowSet::new(vec![a, b]).unwrap();
    assert!(set.warnings().is_empty(), "{:?}", set.warnings());
    assert_eq!(
        FlowSet::new(vec![flow(REST, "t", json!([]))]),
        Err(FlowError::ReservedFlowId(REST.into()))
    );
}

#[test]
fn the_first_edge_whose_conditions_hold_fires() {
    let f = flow(
        "returns",
        "request_return",
        json!([
            {"on": "refused", "to": "rest"},
            {"when": {"when": "role_is", "value": {"role": "resolution", "any_of": ["Exchange", "swap"]}}, "to": "exchange"},
            {"when": {"when": "role_missing", "value": "resolution"}, "to": "ask"},
            {"to": "pickup"}
        ]),
    );
    let to = |outcome, d: &BTreeMap<String, Value>| {
        f.edge_after("request_return", outcome, d)
            .map(|e| e.to.as_str())
    };
    let email = ("customer.email", json!("a@b.cz"));
    let with = |v: Value| details(&[email.clone(), ("return.resolution", v)]);
    assert_eq!(to(EdgeOn::Refused, &with(json!("refund"))), Some("rest"));
    assert_eq!(
        to(EdgeOn::Done, &with(json!("  EXCHANGE "))),
        Some("exchange")
    );
    assert_eq!(to(EdgeOn::Done, &with(json!("refund"))), Some("pickup"));
    assert_eq!(
        to(EdgeOn::Done, &details(std::slice::from_ref(&email))),
        Some("ask")
    );
    // Other value types: none of them is "exchange" or "swap".
    for v in [
        json!(null),
        json!(["exchange"]),
        json!({"x": "exchange"}),
        json!(1),
        json!(true),
    ] {
        assert_eq!(to(EdgeOn::Done, &with(v.clone())), Some("pickup"), "{v}");
    }
    // The action's own gate must hold: without the email, no edge of it fires.
    assert_eq!(to(EdgeOn::Done, &details(&[])), None);
    // Another tool fires nothing.
    assert_eq!(
        f.edge_after("order_status", EdgeOn::Done, &with(json!("refund"))),
        None
    );
}

#[test]
fn role_is_compares_unicode_text_numbers_and_booleans() {
    let f = flow(
        "returns",
        "t",
        json!([
            {"when": {"when": "role_is", "value": {"role": "resolution", "any_of": ["VÝMĚNA"]}}, "to": "a"},
            {"when": {"when": "role_is", "value": {"role": "resolution", "any_of": ["42"]}}, "to": "b"},
            {"when": {"when": "role_is", "value": {"role": "resolution", "any_of": ["True"]}}, "to": "c"}
        ]),
    );
    let to = |v: Value| {
        let d = details(&[("customer.email", json!("x")), ("return.resolution", v)]);
        f.edge_after("t", EdgeOn::Done, &d).map(|e| e.to.clone())
    };
    assert_eq!(to(json!("výměna")), Some("a".into()));
    assert_eq!(to(json!(42)), Some("b".into()));
    assert_eq!(to(json!(true)), Some("c".into()));
    assert_eq!(to(json!("výmena")), None);
}

#[test]
fn edges_of_two_actions_on_one_tool_are_tried_in_file_order() {
    let mut f = flow("returns", "t", json!([{"to": "first"}]));
    let mut second = f.actions[0].clone();
    second.name = "again".into();
    second.then = serde_json::from_value(json!([{"to": "second"}])).unwrap();
    f.actions.push(second);
    let d = details(&[("customer.email", json!("x"))]);
    assert_eq!(f.edge_after("t", EdgeOn::Done, &d).unwrap().to, "first");
    // With the first action's gate shut, the second action's edge fires.
    f.actions[0].when = serde_json::from_value(json!({"when": "never"})).unwrap();
    assert_eq!(f.edge_after("t", EdgeOn::Done, &d).unwrap().to, "second");
}

/// order_status and returns, with `triage` as the rest flow.
fn resting_shop() -> FlowSet {
    FlowSet::new(vec![
        flow("order_status", "order_status", json!([])),
        flow("returns", "request_return", json!([])),
        flow("triage", "find_customer", json!([])),
    ])
    .unwrap()
    .with_rest(Some("triage".into()))
}

/// One row of decide's table: what it is, the flow on, Jev's answer, waiting, and the decision wanted.
type Case = (
    &'static str,
    Option<&'static str>,
    Option<Classification>,
    bool,
    FlowDecision,
);

#[test]
fn decide_puts_the_rest_flow_on_where_no_flow_would_be() {
    let set = resting_shop();
    assert_eq!(set.rest().map(|f| f.id.as_str()), Some("triage"));
    let min = p(700);
    let cases: Vec<Case> = vec![
        (
            "the first turn, with no answer, rests",
            None,
            None,
            false,
            decided(Some("triage"), FlowWhy::KeptOnError),
        ),
        (
            "the first turn, general, rests",
            None,
            Some(answer(&[(GENERAL, 1000)])),
            false,
            decided(Some("triage"), FlowWhy::Unchanged),
        ),
        (
            "general at rest, even waiting, stays at rest",
            Some("triage"),
            Some(answer(&[(GENERAL, 1000)])),
            true,
            decided(Some("triage"), FlowWhy::Unchanged),
        ),
        (
            "general ends a flow that waits for nothing: back to rest",
            Some("returns"),
            Some(answer(&[(GENERAL, 900), ("returns", 100)])),
            false,
            decided(Some("triage"), FlowWhy::Ended),
        ),
        (
            "general interrupts a flow that waits: to rest (flow-closing plan)",
            Some("returns"),
            Some(answer(&[(GENERAL, 900), ("returns", 100)])),
            true,
            decided(Some("triage"), FlowWhy::Interrupted),
        ),
        (
            "a confident flow switches away from rest",
            Some("triage"),
            Some(answer(&[(GENERAL, 50), ("order_status", 950)])),
            true,
            decided(Some("order_status"), FlowWhy::Switched),
        ),
        (
            "an answer naming the rest flow counts as general",
            Some("returns"),
            Some(answer(&[("triage", 1000)])),
            false,
            decided(Some("triage"), FlowWhy::Ended),
        ),
        (
            "a split answer keeps what was on",
            Some("returns"),
            Some(answer(&[(GENERAL, 500), ("order_status", 500)])),
            false,
            decided(Some("returns"), FlowWhy::KeptLowConfidence),
        ),
        (
            "a flow taken out of the set falls back to rest",
            Some("gone"),
            None,
            false,
            decided(Some("triage"), FlowWhy::KeptOnError),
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
fn the_rest_flow_is_left_out_of_its_own_capabilities_line() {
    let set = resting_shop();
    let line = set.capabilities().unwrap();
    assert!(
        line.contains("- returns") && line.contains("- order_status"),
        "{line}"
    );
    assert!(!line.contains("triage"), "{line}");
    let alone = FlowSet::new(vec![flow("triage", "t", json!([]))])
        .unwrap()
        .with_rest(Some("triage".into()));
    assert_eq!(alone.capabilities(), None);
    // The general bot's tools stay the registered tools no flow names, the rest flow's included.
    let registered = ["find_customer", "get_time"].map(String::from);
    assert_eq!(
        set.general_offer(&registered).tools,
        ["get_time".to_string()].into()
    );
}

#[test]
fn warnings_name_inert_edges_and_a_missing_rest_flow() {
    let set = FlowSet::new(vec![
        flow(
            "returns",
            "request_return",
            json!([{"to": "pickup", "forget": ["nope"]}, {"to": "gone"}]),
        ),
        flow("pickup", "book_pickup", json!([])),
        {
            let mut off = flow("off", "t", json!([]));
            off.disabled = true;
            off
        },
        flow(
            "triage",
            "find_customer",
            json!([{"to": "rest"}, {"to": "off"}]),
        ),
    ])
    .unwrap()
    .with_rest(Some("triage".into()));
    let w = set.warnings();
    for want in [
        FlowError::HandoffForgetsUnknownRole {
            from: "returns".into(),
            action: "act".into(),
            to: "pickup".into(),
            role: "nope".into(),
        },
        FlowError::HandoffToUnknownFlow {
            from: "returns".into(),
            action: "act".into(),
            to: "gone".into(),
        },
        FlowError::HandoffToUnknownFlow {
            from: "triage".into(),
            action: "act".into(),
            to: "off".into(),
        },
        FlowError::RestToRest {
            action: "act".into(),
        },
    ] {
        assert!(w.contains(&want), "{want:?} not in {w:?}");
    }
    assert_eq!(w.len(), 4, "{w:?}");
    let missing = FlowSet::new(vec![flow("returns", "t", json!([]))])
        .unwrap()
        .with_rest(Some("triage".into()));
    assert_eq!(
        missing.warnings(),
        vec![FlowError::UnknownRestFlow {
            id: "triage".into()
        }]
    );
    assert!(missing.rest().is_none());
}
