#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Chat-elements plan, CE-1: the reply and answer types, input checks, labels, the text fallback
//! and the port's default `send_reply`.

use async_trait::async_trait;
use nscore::chat::{
    valid_choice_id, Answer, BadValue, Choice, Element, ElementId, Field, Given, Input, Labels,
    Offer, Purpose, Reply, Shape,
};
use nscore::{Channel, ChannelError, Event, EventId, EventKind, Incoming, SessionId, Timestamp};
use serde::{de::DeserializeOwned, Serialize};
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::Mutex;

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T) {
    let json = serde_json::to_string(value).expect("serializes");
    let back: T = serde_json::from_str(&json).expect("deserializes");
    assert_eq!(&back, value, "{json}");
}

fn choice(id: &str, label: &str) -> Choice {
    Choice {
        id: id.into(),
        label: label.into(),
    }
}

fn choices(id: &str, options: &[(&str, &str)]) -> Element {
    Element {
        id: ElementId(id.into()),
        shape: Shape::Choices {
            options: options.iter().map(|(i, l)| choice(i, l)).collect(),
        },
    }
}

fn reason() -> Input {
    Input::Choice {
        options: vec![
            choice("damaged", "Damaged"),
            choice("wrong_item", "Wrong item"),
            choice("other", "Something else"),
        ],
    }
}

fn form(id: &str) -> Element {
    Element {
        id: ElementId(id.into()),
        shape: Shape::Form {
            fields: vec![
                Field {
                    role: "order".into(),
                    label: "Order number".into(),
                    input: Input::Text,
                },
                Field {
                    role: "email".into(),
                    label: "Email".into(),
                    input: Input::Email,
                },
            ],
        },
    }
}

fn czech() -> Labels {
    Labels {
        resume: "Pokračovat".into(),
        not_now: "Teď ne".into(),
        confirm: "Potvrdit".into(),
        cancel: "Zrušit".into(),
        choose: "Vybrat".into(),
        please_send: "Pošlete prosím".into(),
    }
}

// ------------------------------------------------------------------ serde

#[test]
fn every_new_type_round_trips() {
    round_trip(&Reply::text("hi".into()));
    round_trip(&Reply {
        text: "Shall I go on?".into(),
        elements: vec![choices(
            "3-1",
            &[("continue", "Continue"), ("not_now", "Not now")],
        )],
    });
    round_trip(&form("4-1"));
    for input in [
        Input::Text,
        Input::Email,
        Input::Date,
        Input::Number,
        reason(),
    ] {
        round_trip(&input);
    }
    for purpose in [
        Purpose::Confirm {
            pending: EventId(7),
        },
        Purpose::Resume {
            flow: "travel".into(),
        },
        Purpose::Details {
            flow: "returns".into(),
        },
    ] {
        round_trip(&Offer {
            element: choices("2-1", &[("a", "A")]),
            purpose,
        });
    }
    round_trip(&Answer {
        element: ElementId("2-1".into()),
        given: Given::Choice("a".into()),
    });
    round_trip(&Answer {
        element: ElementId("4-1".into()),
        given: Given::Form(BTreeMap::from([
            ("order".into(), "ZR-1001".into()),
            ("email".into(), "jana@example.com".into()),
        ])),
    });
    round_trip(&Labels::default());
    round_trip(&czech());
}

#[test]
fn the_json_shapes_are_as_documented() {
    assert_eq!(
        serde_json::to_value(reason()).unwrap(),
        serde_json::json!({"type": "choice", "options": [
            {"id": "damaged", "label": "Damaged"},
            {"id": "wrong_item", "label": "Wrong item"},
            {"id": "other", "label": "Something else"},
        ]})
    );
    assert_eq!(
        serde_json::to_value(Input::Email).unwrap(),
        serde_json::json!({"type": "email"})
    );
    assert_eq!(
        serde_json::to_value(Purpose::Confirm {
            pending: EventId(7)
        })
        .unwrap(),
        serde_json::json!({"kind": "confirm", "pending": 7})
    );
    assert_eq!(
        serde_json::to_value(Given::Choice("a".into())).unwrap(),
        serde_json::json!({"choice": "a"})
    );
    // A reply with no elements carries no `elements` key.
    assert_eq!(
        serde_json::to_value(Reply::text("hi".into())).unwrap(),
        serde_json::json!({"text": "hi"})
    );
    // The config key is `continue`, a Rust keyword.
    let labels: Labels = serde_json::from_value(serde_json::json!({"continue": "Dál"})).unwrap();
    assert_eq!(labels.resume, "Dál");
    assert_eq!(
        labels.not_now, "Not now",
        "an unset label keeps its default"
    );
}

#[test]
fn incoming_with_and_without_an_answer() {
    let plain = Incoming::text(SessionId("s".into()), "hello".into());
    assert_eq!(plain.answer, None);
    // A plain message serializes exactly as before the field existed, and old JSON reads.
    assert_eq!(
        serde_json::to_value(&plain).unwrap(),
        serde_json::json!({"session": "s", "text": "hello"})
    );
    let old: Incoming = serde_json::from_str(r#"{"session":"s","text":"hello"}"#).unwrap();
    assert_eq!(old, plain);
    round_trip(&Incoming {
        answer: Some(Answer {
            element: ElementId("1-1".into()),
            given: Given::Choice("confirm".into()),
        }),
        ..plain
    });
}

#[test]
fn the_two_new_event_kinds_round_trip() {
    let offered = EventKind::Offered {
        offers: vec![Offer {
            element: form("4-1"),
            purpose: Purpose::Details {
                flow: "returns".into(),
            },
        }],
    };
    let answered = EventKind::Answered {
        answer: Answer {
            element: ElementId("3-1".into()),
            given: Given::Choice("continue".into()),
        },
        typed: Some("1".into()),
    };
    for kind in [offered, answered] {
        round_trip(&Event {
            id: EventId(1),
            parent: None,
            prev_hash: [0; 32],
            turn: 1,
            at: Timestamp(1),
            kind,
        });
    }
}

// ------------------------------------------------------------------ Input::check

#[test]
fn text_is_trimmed_and_capped() {
    assert_eq!(Input::Text.check("  ZR-1001 \n"), Ok("ZR-1001".into()));
    assert_eq!(Input::Text.check("   "), Err(BadValue::Empty));
    assert_eq!(Input::Text.check(&"a".repeat(500)), Ok("a".repeat(500)));
    assert_eq!(
        Input::Text.check(&"a".repeat(501)),
        Err(BadValue::TooLong { max: 500 })
    );
    // Characters, not bytes.
    assert!(Input::Text.check(&"č".repeat(500)).is_ok());
}

#[test]
fn an_email_has_one_at_and_a_dotted_domain() {
    for good in ["jana@example.com", " a.b+c@mail.example.cz "] {
        assert_eq!(
            Input::Email.check(good),
            Ok(good.trim().to_string()),
            "{good}"
        );
    }
    for bad in [
        "jana",
        "jana@",
        "@example.com",
        "jana@example",
        "jana@@example.com",
        "jana@ex@ample.com",
        "jana@.example.com",
        "jana@example.com.",
        "jana@example..com",
        "ja na@example.com",
    ] {
        assert_eq!(Input::Email.check(bad), Err(BadValue::NotEmail), "{bad}");
    }
    let long = format!("{}@example.com", "a".repeat(243));
    assert_eq!(long.len(), 255);
    assert_eq!(
        Input::Email.check(&long),
        Err(BadValue::TooLong { max: 254 })
    );
}

#[test]
fn a_date_is_a_real_day_written_yyyy_mm_dd() {
    for good in ["2026-12-03", "2024-02-29", "2000-02-29", "2026-01-31"] {
        assert_eq!(Input::Date.check(good), Ok(good.to_string()), "{good}");
    }
    for bad in [
        "3.12.2026",
        "2026-12-3",
        "2026-13-01",
        "2026-00-10",
        "2026-02-29",
        "1900-02-29",
        "2026-04-31",
        "2026-12-00",
        "2026/12/03",
        "+026-12-03",
    ] {
        assert_eq!(Input::Date.check(bad), Err(BadValue::NotDate), "{bad}");
    }
}

#[test]
fn a_number_is_digits_with_an_optional_decimal_part() {
    for good in ["2", "12", "12.5", "0.25"] {
        assert_eq!(Input::Number.check(good), Ok(good.to_string()), "{good}");
    }
    for bad in ["2 kusy", "-1", "1e3", "12.", ".5", "1,5", "1.2.3"] {
        assert_eq!(Input::Number.check(bad), Err(BadValue::NotNumber), "{bad}");
    }
}

#[test]
fn a_choice_takes_an_id_or_a_label_and_gives_the_id() {
    let input = reason();
    assert_eq!(input.check("wrong_item"), Ok("wrong_item".into()));
    assert_eq!(input.check(" wrong ITEM "), Ok("wrong_item".into()));
    assert_eq!(input.check("something else"), Ok("other".into()));
    assert_eq!(input.check("wrong size"), Err(BadValue::NotAnOption));
    assert_eq!(input.check(""), Err(BadValue::Empty));
}

#[test]
fn choice_ids_are_short_and_plain() {
    for good in ["a", "wrong_item", "v1.2-b", &"x".repeat(64)] {
        assert!(valid_choice_id(good), "{good}");
    }
    for bad in ["", "two words", "č", "a/b", &"x".repeat(65)] {
        assert!(!valid_choice_id(bad), "{bad}");
    }
}

// ------------------------------------------------------------------ labels

#[test]
fn labels_are_at_most_twenty_characters_and_not_empty() {
    assert_eq!(Labels::default().check(), Ok(()));
    assert_eq!(czech().check(), Ok(()));
    let at_cap = Labels {
        confirm: "č".repeat(20),
        ..Labels::default()
    };
    assert_eq!(at_cap.check(), Ok(()));
    let long = Labels {
        not_now: "Not now, maybe later today".into(),
        ..Labels::default()
    };
    assert_eq!(
        long.check(),
        Err(("not_now", BadValue::TooLong { max: 20 }))
    );
    let empty = Labels {
        resume: " ".into(),
        ..Labels::default()
    };
    assert_eq!(empty.check(), Err(("continue", BadValue::Empty)));
}

// ------------------------------------------------------------------ fallback_text

#[test]
fn a_reply_with_no_elements_falls_back_to_its_text_unchanged() {
    for text in ["", "hi", "two\nlines\n", "ends with a space "] {
        assert_eq!(
            Reply::text(text.into()).fallback_text(&Labels::default()),
            text
        );
    }
}

#[test]
fn choices_fall_back_to_numbered_lines_and_forms_to_a_please_send_line() {
    let english = Labels::default();
    let resume = Reply {
        text: "Shall we go back to your trip?".into(),
        elements: vec![choices(
            "3-1",
            &[("continue", "Continue"), ("not_now", "Not now")],
        )],
    };
    assert_eq!(
        resume.fallback_text(&english),
        "Shall we go back to your trip?\n1. Continue\n2. Not now"
    );
    let details = Reply {
        text: "What is your order number?".into(),
        elements: vec![form("4-1")],
    };
    assert_eq!(
        details.fallback_text(&english),
        "What is your order number?\nPlease send: Order number, Email"
    );
    assert_eq!(
        details.fallback_text(&czech()),
        "What is your order number?\nPošlete prosím: Order number, Email"
    );
    let czech_resume = Reply {
        text: "Vrátíme se k cestě?".into(),
        elements: vec![choices(
            "3-1",
            &[("continue", "Pokračovat"), ("not_now", "Teď ne")],
        )],
    };
    assert_eq!(
        czech_resume.fallback_text(&czech()),
        "Vrátíme se k cestě?\n1. Pokračovat\n2. Teď ne"
    );
}

/// The owner's choice (4 Dec 2026): the confirm pair is one unnumbered line, so a text channel
/// never invites the bare "1" that must not confirm; any other choice is numbered.
#[test]
fn the_confirm_pair_falls_back_unnumbered_and_other_choices_numbered() {
    let confirm = Reply {
        text: "'wipe' is irreversible. Confirm to proceed.".into(),
        elements: vec![choices(
            "2-1",
            &[("confirm", "Potvrdit"), ("cancel", "Zrušit")],
        )],
    };
    assert!(!confirm.elements[0].shape.numbered());
    assert_eq!(
        confirm.fallback_text(&czech()),
        "'wipe' is irreversible. Confirm to proceed.\nPotvrdit / Zrušit"
    );
    // Only the exact pair, in the engine's order: anything else is an ordinary choice.
    for options in [
        vec![("cancel", "Cancel"), ("confirm", "Confirm")],
        vec![("confirm", "Confirm")],
        vec![
            ("confirm", "Confirm"),
            ("cancel", "Cancel"),
            ("later", "Later"),
        ],
        vec![("continue", "Continue"), ("not_now", "Not now")],
    ] {
        assert!(choices("3-1", &options).shape.numbered(), "{options:?}");
    }
    assert!(!form("4-1").shape.numbered());
}

// ------------------------------------------------------------------ the port

/// A channel that implements only `send`, as every channel but the hub's does.
#[derive(Default)]
struct TextOnly(Mutex<Vec<(SessionId, String)>>);

#[async_trait]
impl Channel for TextOnly {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        Err(ChannelError::Closed)
    }
    async fn send(&self, session: &SessionId, text: &str) -> Result<(), ChannelError> {
        self.0.lock().unwrap().push((session.clone(), text.into()));
        Ok(())
    }
}

/// Drives a future that never waits (the doubles here do not), without a runtime.
fn ready<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match f.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(out) => out,
        std::task::Poll::Pending => panic!("the double never waits"),
    }
}

#[test]
fn the_default_send_reply_sends_the_fallback_text() {
    let ch = TextOnly::default();
    let session = SessionId("s".into());
    let reply = Reply {
        text: "Shall we go back to your trip?".into(),
        elements: vec![choices(
            "3-1",
            &[("continue", "Pokračovat"), ("not_now", "Teď ne")],
        )],
    };
    ready(ch.send_reply(&session, &reply, &czech())).unwrap();
    ready(ch.send_reply(&session, &Reply::text("plain".into()), &czech())).unwrap();
    assert_eq!(
        *ch.0.lock().unwrap(),
        vec![
            (session.clone(), reply.fallback_text(&czech())),
            (session, "plain".to_string()),
        ]
    );
}

/// CE-2b: the flow decision a continue or not now press records, as the log and the editor read it.
#[test]
fn flow_why_answered_is_serialized_answered() {
    use nscore::flow::FlowWhy;
    assert_eq!(
        serde_json::to_value(FlowWhy::Answered).unwrap(),
        serde_json::json!("answered")
    );
    assert_eq!(
        serde_json::from_value::<FlowWhy>(serde_json::json!("answered")).unwrap(),
        FlowWhy::Answered
    );
}
