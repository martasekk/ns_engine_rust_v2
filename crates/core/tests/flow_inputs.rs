#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Chat-elements plan, CE-1: a flow's `inputs` (what kind of value each detail takes), their
//! errors and warnings, and that every flow file without them reads and writes as before.

use nscore::chat::{Choice, Input};
use nscore::flow::{DetailInput, FlowDef, FlowError};
use serde_json::{json, Value};

fn flow(v: Value) -> FlowDef {
    serde_json::from_value(v).expect("test flow is a FlowDef")
}

/// `returns`, cut down: three roles, an edge on `resolution`, and the given inputs.
fn returns_with(inputs: Value) -> FlowDef {
    flow(json!({
        "id": "returns",
        "version": 1,
        "roles": {
            "email": "customer.email",
            "order_number": "order.number",
            "reason": "return.reason",
            "resolution": "return.resolution"
        },
        "required_roles": ["email", "order_number", "reason"],
        "actions": [{
            "name": "open_return",
            "component": "request_return",
            "reads": [],
            "writes": [],
            "write_scope": "conversation",
            "args": {},
            "when": {"when": "roles_filled", "value": ["email", "order_number", "reason"]},
            "then": [
                {"when": {"when": "role_is", "value": {"role": "resolution", "any_of": ["exchange"]}}, "to": "rest"}
            ]
        }],
        "fast_path": [],
        "reply_template": null,
        "inputs": inputs
    }))
}

fn options(pairs: &[(&str, &str)]) -> Value {
    Value::Array(
        pairs
            .iter()
            .map(|(id, label)| json!({"id": id, "label": label}))
            .collect(),
    )
}

#[test]
fn every_sample_flow_round_trips_and_has_no_inputs() {
    for (name, src) in [
        (
            "order_status",
            include_str!("../../../app/src/admin/sample_flows/order_status.json"),
        ),
        (
            "returns",
            include_str!("../../../app/src/admin/sample_flows/returns.json"),
        ),
        (
            "arrange_pickup",
            include_str!("../../../app/src/admin/sample_flows/arrange_pickup.json"),
        ),
        (
            "triage",
            include_str!("../../../app/src/admin/sample_flows/triage.json"),
        ),
        ("hello", include_str!("fixtures/flows/hello.json")),
        ("trip_test", include_str!("fixtures/flows/trip_test.json")),
    ] {
        let original: Value = serde_json::from_str(src).expect("sample is JSON");
        let flow: FlowDef = serde_json::from_value(original.clone()).expect("sample is a FlowDef");
        assert!(flow.inputs.is_empty(), "{name}");
        let back = serde_json::to_value(&flow).expect("serializes");
        assert_eq!(original, back, "{name}");
        assert!(
            back.get("inputs").is_none(),
            "{name}: no inputs key is written"
        );
    }
}

#[test]
fn inputs_round_trip_in_their_documented_shape() {
    let inputs = json!({
        "order_number": {"label": "Order number", "input": {"type": "text"}},
        "email": {"label": "Email", "input": {"type": "email"}},
        "reason": {"label": "Reason", "input": {"type": "choice", "options": options(&[
            ("damaged", "Damaged"), ("wrong_item", "Wrong item"), ("other", "Something else")
        ])}}
    });
    let flow = returns_with(inputs.clone());
    assert_eq!(
        flow.inputs.get("email"),
        Some(&DetailInput {
            label: "Email".into(),
            input: Input::Email
        })
    );
    assert_eq!(
        flow.inputs.get("reason").map(|d| &d.input),
        Some(&Input::Choice {
            options: vec![
                Choice {
                    id: "damaged".into(),
                    label: "Damaged".into()
                },
                Choice {
                    id: "wrong_item".into(),
                    label: "Wrong item".into()
                },
                Choice {
                    id: "other".into(),
                    label: "Something else".into()
                },
            ]
        })
    );
    assert_eq!(flow.validate(), vec![]);
    assert_eq!(flow.warnings(), vec![]);
    let back = serde_json::to_value(&flow).unwrap();
    assert_eq!(back["inputs"], inputs);
    assert_eq!(serde_json::from_value::<FlowDef>(back).unwrap(), flow);
}

#[test]
fn validate_refuses_bad_inputs() {
    let eleven: Vec<(String, String)> = (0..11)
        .map(|n| (format!("o{n}"), format!("O{n}")))
        .collect();
    let eleven: Vec<(&str, &str)> = eleven
        .iter()
        .map(|(i, l)| (i.as_str(), l.as_str()))
        .collect();
    let flow = returns_with(json!({
        "phone": {"label": "Phone", "input": {"type": "text"}},
        "reason": {"label": "Reason", "input": {"type": "choice", "options": []}},
        "resolution": {"label": "Resolution", "input": {"type": "choice", "options": options(&[
            ("refund", "Refund"), ("refund", "Money back"), ("two words", "Exchange"), ("", "Nothing")
        ])}},
        "email": {"label": "Email", "input": {"type": "choice", "options": options(&eleven)}}
    }));
    let errors = flow.validate();
    for want in [
        FlowError::InputForUnknownRole("phone".into()),
        FlowError::NoChoices {
            role: "reason".into(),
        },
        FlowError::DuplicateChoice {
            role: "resolution".into(),
            id: "refund".into(),
        },
        FlowError::BadChoiceId {
            role: "resolution".into(),
            id: "two words".into(),
        },
        FlowError::BadChoiceId {
            role: "resolution".into(),
            id: "".into(),
        },
        FlowError::TooManyChoices {
            role: "email".into(),
            count: 11,
        },
    ] {
        assert!(errors.contains(&want), "{want:?} missing from {errors:?}");
    }
    assert_eq!(errors.len(), 6, "{errors:?}");
    // A message an owner can act on.
    assert_eq!(
        FlowError::InputForUnknownRole("phone".into()).to_string(),
        "inputs names phone, which is not a role of the flow"
    );
}

#[test]
fn warnings_say_where_whatsapp_draws_less_and_where_an_edge_misses_the_options() {
    let long21 = "a".repeat(21);
    let long25 = "b".repeat(25);
    let flow = returns_with(json!({
        // 3 options, one label of 21: a list instead of buttons.
        "reason": {"label": "Reason", "input": {"type": "choice", "options": options(&[
            ("damaged", "Damaged"), ("wrong_item", &long21), ("other", "Other")
        ])}},
        // An edge tests `resolution` for `exchange`, which is not an option; one label of 25.
        "resolution": {"label": "Resolution", "input": {"type": "choice", "options": options(&[
            ("refund", "Refund"), ("swap", &long25)
        ])}}
    }));
    assert_eq!(flow.validate(), vec![], "warnings are not errors");
    assert_eq!(
        flow.warnings(),
        vec![
            FlowError::ChoiceNotButtons {
                role: "reason".into(),
                id: "wrong_item".into()
            },
            FlowError::ChoiceAsText {
                role: "resolution".into(),
                id: "swap".into()
            },
            FlowError::RoleIsNotAnOption {
                action: "open_return".into(),
                role: "resolution".into(),
                value: "exchange".into()
            },
        ]
    );
}

#[test]
fn a_label_of_21_to_24_with_four_or_more_options_still_fits_a_list() {
    let long21 = "a".repeat(21);
    let flow = returns_with(json!({
        "reason": {"label": "Reason", "input": {"type": "choice", "options": options(&[
            ("a", "A"), ("b", "B"), ("c", "C"), ("d", &long21)
        ])}}
    }));
    assert_eq!(flow.warnings(), vec![]);
}

#[test]
fn a_flow_with_no_inputs_has_no_warnings() {
    assert_eq!(returns_with(json!({})).warnings(), vec![]);
}
