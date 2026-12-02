//! The recorded flow decision (flow-switching plan, FS-4). Its JSON is hashed into the session's chain,
//! so its shape is fixed here byte for byte.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::flow::FlowWhy;
use nscore::{EventKind, Permille};
use std::collections::BTreeMap;

fn p(v: u16) -> Permille {
    Permille::new(v).unwrap()
}

#[test]
fn a_flow_decision_has_a_fixed_shape_in_the_log() {
    let kind = EventKind::FlowDecided {
        on: Some("returns".into()),
        why: FlowWhy::Switched,
        probabilities: BTreeMap::from([
            ("general".to_string(), p(0)),
            ("order_status".to_string(), p(50)),
            ("returns".to_string(), p(950)),
        ]),
    };
    let text = serde_json::to_string(&kind).unwrap();
    assert_eq!(
        text,
        r#"{"type":"FlowDecided","on":"returns","why":"switched","probabilities":{"general":0,"order_status":50,"returns":950}}"#
    );
    assert_eq!(serde_json::from_str::<EventKind>(&text).unwrap(), kind);
}

#[test]
fn no_flow_and_no_answer_are_recorded_too() {
    let kind = EventKind::FlowDecided {
        on: None,
        why: FlowWhy::KeptOnError,
        probabilities: BTreeMap::new(),
    };
    let text = serde_json::to_string(&kind).unwrap();
    assert_eq!(
        text,
        r#"{"type":"FlowDecided","on":null,"why":"kept_on_error","probabilities":{}}"#
    );
    assert_eq!(serde_json::from_str::<EventKind>(&text).unwrap(), kind);
}

#[test]
fn a_probability_is_checked_when_it_is_read_back() {
    assert_eq!(serde_json::from_str::<Permille>("640").unwrap(), p(640));
    assert_eq!(serde_json::to_string(&p(640)).unwrap(), "640");
    assert!(serde_json::from_str::<Permille>("1001").is_err());
    assert!(serde_json::from_str::<Permille>("-1").is_err());
}
