//! What a reply carries besides its text, and what a customer can answer with (chat-elements
//! plan, CE-1).
//!
//! A reply is text plus elements: a choice the channel draws as buttons, a list or numbered lines,
//! or a form of typed fields. The text always reads on its own, so a channel that draws nothing
//! else still says everything that matters. The engine decides the elements in code; the model
//! never does. What an element is *for* ([`Purpose`]) is kept beside it in an [`Offer`], never in
//! it, so it cannot reach a wire by mistake.

use crate::event::EventId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A reply: its text, whole on its own, and what a channel may draw under it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elements: Vec<Element>,
}

impl Reply {
    /// A reply with no elements.
    pub fn text(text: String) -> Self {
        Self {
            text,
            elements: Vec::new(),
        }
    }

    /// The reply for a channel that draws nothing but text: the text, then each element as
    /// numbered lines ("1. Continue"), the confirm pair as one unnumbered line ("Confirm / Cancel",
    /// see [`Shape::numbered`]), or one line naming the details asked for ("Please send: Order
    /// number, Email"). The one place that wording lives. With no elements it is the text,
    /// unchanged.
    pub fn fallback_text(&self, labels: &Labels) -> String {
        let mut out = self.text.clone();
        for element in &self.elements {
            match &element.shape {
                Shape::Choices { options } if element.shape.numbered() => {
                    for (n, choice) in options.iter().enumerate() {
                        out.push('\n');
                        out.push_str(&format!("{}. {}", n + 1, choice.label));
                    }
                }
                Shape::Choices { options } => {
                    let words = options
                        .iter()
                        .map(|c| c.label.as_str())
                        .collect::<Vec<_>>()
                        .join(" / ");
                    out.push('\n');
                    out.push_str(&words);
                }
                Shape::Form { fields } => {
                    if fields.is_empty() {
                        continue;
                    }
                    let names = fields
                        .iter()
                        .map(|f| f.label.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push('\n');
                    out.push_str(&format!("{}: {names}", labels.please_send));
                }
            }
        }
        out
    }
}

/// An element's id, `"<turn>-<n>"`: unique in its session, and what an answer names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ElementId(pub String);

/// What a channel may see and draw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Element {
    pub id: ElementId,
    pub shape: Shape,
}

/// What kind of element it is. The channel decides how to draw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    /// One pick: buttons up to 3, a list up to 10, numbered text beyond, as the channel can.
    Choices { options: Vec<Choice> },
    /// Typed fields, one per detail of a flow.
    Form { fields: Vec<Field> },
}

/// The option id of the engine's confirm button on a staged action.
pub const CONFIRM: &str = "confirm";
/// The option id of the engine's cancel button on a staged action.
pub const CANCEL: &str = "cancel";

impl Shape {
    /// Whether a channel that draws only text shows this as numbered lines, and so whether a
    /// typed number may answer it. Every choice is, except the engine's confirm pair (options
    /// exactly [`CONFIRM`], [`CANCEL`], in that order): a bare number never confirms an
    /// irreversible action, so the pair is shown unnumbered, and a typed "confirm" or "yes" goes to
    /// the model as it did before elements (owner, 4 Dec 2026). A form is never numbered.
    pub fn numbered(&self) -> bool {
        match self {
            Shape::Choices { options } => {
                let ids: Vec<&str> = options.iter().map(|c| c.id.as_str()).collect();
                ids != [CONFIRM, CANCEL]
            }
            Shape::Form { .. } => false,
        }
    }
}

/// One option of a choice. The id matches `[A-Za-z0-9_.-]{1,64}` ([`valid_choice_id`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
}

/// One field of a form: the flow role it fills, what the customer sees, and what it accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub role: String,
    pub label: String,
    pub input: Input,
}

/// Whether `id` may be a choice's id: 1 to 64 of `A-Z a-z 0-9 _ . -`. Short and plain, so it fits
/// a WhatsApp button id with the element id beside it.
pub fn valid_choice_id(id: &str) -> bool {
    (1..=MAX_CHOICE_ID).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// The longest choice id.
pub const MAX_CHOICE_ID: usize = 64;
/// The most options a choice may have (a WhatsApp list holds 10 rows).
pub const MAX_CHOICES: usize = 10;
/// The longest value a text, date, number or choice field keeps.
pub const MAX_VALUE_CHARS: usize = 500;
/// The longest email address.
pub const MAX_EMAIL_CHARS: usize = 254;
/// The longest engine label (a WhatsApp button title is at most 20 characters).
pub const MAX_LABEL_CHARS: usize = 20;

/// What a flow's detail accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Input {
    Text,
    Email,
    /// `YYYY-MM-DD`, what a browser's date field sends.
    Date,
    /// Digits with an optional decimal part.
    Number,
    /// One of the options, stored as its id.
    Choice {
        options: Vec<Choice>,
    },
}

/// Why a value was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BadValue {
    #[error("it is empty")]
    Empty,
    #[error("it is longer than {max} characters")]
    TooLong { max: usize },
    #[error("it is not an email address")]
    NotEmail,
    #[error("it is not a date of the form YYYY-MM-DD")]
    NotDate,
    #[error("it is not a number")]
    NotNumber,
    #[error("it is not one of the options")]
    NotAnOption,
}

impl Input {
    /// The value as it is stored, or why it cannot be. Trimmed first. A choice takes an option's
    /// id, or its label in any case, and gives the id.
    pub fn check(&self, raw: &str) -> Result<String, BadValue> {
        let value = raw.trim();
        if value.is_empty() {
            return Err(BadValue::Empty);
        }
        let max = match self {
            Input::Email => MAX_EMAIL_CHARS,
            _ => MAX_VALUE_CHARS,
        };
        if value.chars().count() > max {
            return Err(BadValue::TooLong { max });
        }
        match self {
            Input::Text => Ok(value.to_string()),
            Input::Email => is_email(value)
                .then(|| value.to_string())
                .ok_or(BadValue::NotEmail),
            Input::Date => is_date(value)
                .then(|| value.to_string())
                .ok_or(BadValue::NotDate),
            Input::Number => is_number(value)
                .then(|| value.to_string())
                .ok_or(BadValue::NotNumber),
            Input::Choice { options } => options
                .iter()
                .find(|c| c.id == value)
                .or_else(|| {
                    let lower = value.to_lowercase();
                    options
                        .iter()
                        .find(|c| c.label.trim().to_lowercase() == lower)
                })
                .map(|c| c.id.clone())
                .ok_or(BadValue::NotAnOption),
        }
    }
}

/// One `@`, something before it, and a domain with a dot that neither starts nor ends it. No
/// spaces. Deliberately loose: the address is checked by mail, not here.
fn is_email(value: &str) -> bool {
    if value.chars().any(char::is_whitespace) {
        return false;
    }
    let mut parts = value.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
}

/// `YYYY-MM-DD`, a real day of a real month (leap years counted).
fn is_date(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| -> Option<u32> {
        let s = value.get(r)?;
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return false;
    };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

/// Digits with an optional decimal part: `12`, `12.5`. No sign, no exponent, no grouping.
fn is_number(value: &str) -> bool {
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    match value.split_once('.') {
        None => all_digits(value),
        Some((whole, part)) => all_digits(whole) && all_digits(part),
    }
}

/// An element as the engine offered it, with what it is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub element: Element,
    pub purpose: Purpose,
}

/// What answering an offer does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Purpose {
    /// Confirm or cancel the staged action of this `PendingConfirmation`.
    Confirm { pending: EventId },
    /// Continue the paused flow, or not now.
    Resume { flow: String },
    /// Give this flow's missing details.
    Details { flow: String },
}

/// What a customer answered: which element, and what they gave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub element: ElementId,
    pub given: Given,
}

/// A choice's option id, or a form's values by role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Given {
    Choice(String),
    Form(BTreeMap<String, String>),
}

/// The engine's own words on elements, from the company's config (`[chat.labels]`), English by
/// default. Each is at most [`MAX_LABEL_CHARS`] characters, checked at load ([`Labels::check`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Labels {
    #[serde(rename = "continue")]
    pub resume: String,
    pub not_now: String,
    pub confirm: String,
    pub cancel: String,
    /// The button that opens a WhatsApp list.
    pub choose: String,
    /// Starts the line naming a form's details on a channel that cannot draw it.
    pub please_send: String,
}

impl Default for Labels {
    fn default() -> Self {
        Self {
            resume: "Continue".into(),
            not_now: "Not now".into(),
            confirm: "Confirm".into(),
            cancel: "Cancel".into(),
            choose: "Choose".into(),
            please_send: "Please send".into(),
        }
    }
}

impl Labels {
    /// The first label that is empty or over [`MAX_LABEL_CHARS`] characters, by its config name.
    pub fn check(&self) -> Result<(), (&'static str, BadValue)> {
        for (name, label) in [
            ("continue", &self.resume),
            ("not_now", &self.not_now),
            ("confirm", &self.confirm),
            ("cancel", &self.cancel),
            ("choose", &self.choose),
            ("please_send", &self.please_send),
        ] {
            if label.trim().is_empty() {
                return Err((name, BadValue::Empty));
            }
            if label.chars().count() > MAX_LABEL_CHARS {
                return Err((
                    name,
                    BadValue::TooLong {
                        max: MAX_LABEL_CHARS,
                    },
                ));
            }
        }
        Ok(())
    }
}
