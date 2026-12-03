//! A side question leaves a waiting flow, which is paused; a closing leaves it with nothing paused
//! (flow-closing plan, FC-2).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::flow::{
    FlowDecision, FlowDef, FlowError, FlowSet, FlowWhy, Pause, CLOSING, GENERAL, PAUSE_TURNS,
};
use nscore::{Classification, Permille};
use serde_json::json;

fn flow(id: &str) -> FlowDef {
    serde_json::from_value(json!({
        "id": id, "version": 1,
        "description": format!("The {id} flow."),
        "roles": {"email": "customer.email"},
        "required_roles": ["email"],
        "actions": [],
        "fast_path": [], "reply_template": null
    }))
    .unwrap()
}

/// order_status and returns, with `triage` as the rest flow when `resting`.
fn shop(resting: bool) -> FlowSet {
    let set = FlowSet::new(vec![flow("order_status"), flow("returns"), flow("triage")]).unwrap();
    if resting {
        set.with_rest(Some("triage".into()))
    } else {
        set
    }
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

/// What it is, whether `triage` rests, the flow on, Jev's answer, waiting, and the decision wanted.
type Case = (
    &'static str,
    bool,
    Option<&'static str>,
    Classification,
    bool,
    FlowDecision,
);

#[test]
fn leaving_a_waiting_flow_interrupts_it_and_a_closing_ends_it() {
    let min = p(700);
    let cases: Vec<Case> = vec![
        (
            "general from a waiting flow: to the general bot, interrupted",
            false,
            Some("returns"),
            answer(&[(GENERAL, 950), ("returns", 50)]),
            true,
            decided(None, FlowWhy::Interrupted),
        ),
        (
            "another flow from a waiting flow: switched to, interrupted",
            true,
            Some("returns"),
            answer(&[("order_status", 900), ("returns", 100)]),
            true,
            decided(Some("order_status"), FlowWhy::Interrupted),
        ),
        (
            "another flow from a flow that waits for nothing: a plain switch",
            true,
            Some("returns"),
            answer(&[("order_status", 900), ("returns", 100)]),
            false,
            decided(Some("order_status"), FlowWhy::Switched),
        ),
        (
            "general from a flow that waits for nothing: ended",
            true,
            Some("returns"),
            answer(&[(GENERAL, 900), ("returns", 100)]),
            false,
            decided(Some("triage"), FlowWhy::Ended),
        ),
        (
            "leaving the rest flow while it waits: a plain switch",
            true,
            Some("triage"),
            answer(&[("returns", 900), (GENERAL, 100)]),
            true,
            decided(Some("returns"), FlowWhy::Switched),
        ),
        (
            "a closing from a waiting flow: ended, nothing paused",
            true,
            Some("returns"),
            answer(&[(CLOSING, 900), (GENERAL, 50), ("returns", 50)]),
            true,
            decided(Some("triage"), FlowWhy::Ended),
        ),
        (
            "a closing with no rest flow: the general bot",
            false,
            Some("returns"),
            answer(&[(CLOSING, 900), ("returns", 100)]),
            true,
            decided(None, FlowWhy::Ended),
        ),
        (
            "a closing at rest changes nothing",
            true,
            Some("triage"),
            answer(&[(CLOSING, 1000)]),
            true,
            decided(Some("triage"), FlowWhy::Unchanged),
        ),
        (
            "a closing with nothing on changes nothing",
            false,
            None,
            answer(&[(CLOSING, 1000)]),
            false,
            decided(None, FlowWhy::Unchanged),
        ),
        (
            "low confidence still keeps a waiting flow",
            true,
            Some("returns"),
            answer(&[(GENERAL, 600), ("returns", 400)]),
            true,
            decided(Some("returns"), FlowWhy::KeptLowConfidence),
        ),
        (
            "a confident answer for the flow on keeps it",
            true,
            Some("returns"),
            answer(&[("returns", 900), (GENERAL, 100)]),
            true,
            decided(Some("returns"), FlowWhy::Unchanged),
        ),
    ];
    for (name, resting, on, answer, waiting, want) in cases {
        assert_eq!(
            shop(resting).decide(on, Some(&answer), waiting, min),
            want,
            "{name}"
        );
    }
}

#[test]
fn a_pause_holds_for_three_turns_from_the_interruption() {
    assert_eq!(PAUSE_TURNS, 3);
    let pause = Pause {
        flow: "returns".into(),
        since: 4,
    };
    let live: Vec<bool> = (3..=7).map(|t| pause.live_at(t)).collect();
    assert_eq!(live, [false, true, true, true, false], "turns 3 to 7");
}

#[test]
fn no_flow_may_be_named_closing() {
    assert_eq!(
        FlowSet::new(vec![flow(CLOSING)]).err(),
        Some(FlowError::ReservedFlowId(CLOSING.to_string()))
    );
}
