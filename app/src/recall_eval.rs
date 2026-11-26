//! `ns-app eval-recall`: the retrieval split eval (plan
//! `2026-11-26-retrieval-split-eval.md`).
//!
//! RQ-1 holds only the question fixture: its types, the loader and the checks
//! the loader refuses a bad file with. The runner, the scorer and the ledger
//! are RQ-2 to RQ-4; the pure outcome table is `nstestkit::split`.
//!
//! **What the kinds mean on this engine.** Facts are not searched through
//! FTS5. `SqliteStore::search_facts` (`crates/memory-sqlite/src/lib.rs`) loads
//! every current fact of the scope and ranks it with `nscore::lexical_rank`
//! (`crates/core/src/memory.rs`): each query token (`query_tokens`, lower-case
//! alphanumeric runs of three or more characters) scores one hit when it is a
//! *substring* of the fact's key (dots, underscores and hyphens read as
//! spaces) or value, lower-cased, with no diacritic folding. The `fts_query`
//! builder in the same file serves the turn and digest searches, not facts.
//! The tests at the bottom pin each kind against that function itself.

use serde::Deserialize;
use std::collections::HashSet;

/// The one fixture format this loader reads.
pub const FIXTURE_VERSION: u32 = 1;

/// The shipped question set.
pub const SHIPPED_FIXTURE: &str = include_str!("../fixtures/recall_questions.toml");

/// Pinned facts are always shown, so a gold key under this prefix would make
/// coverage trivially true.
const PINNED_PREFIX: &str = "user.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Cs,
    En,
}

/// What the wording of a question has to do with the wording of its gold
/// facts, measured with the lexical path's own tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Shares at least one token with a gold fact.
    Direct,
    /// A synonym or paraphrase: no shared token, no shared stem.
    OtherWording,
    /// Linked only by another grammatical form of a word in the fact.
    WordForm,
    /// Written without diacritics; linked by words differing only by them.
    NoDiacritics,
    /// The answer needs both gold facts (`need = "all"`).
    TwoFacts,
    /// Nothing seeded answers it; no gold, no answers.
    Unanswerable,
}

/// Whether one gold fact shown is enough, or all of them must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Need {
    #[default]
    Any,
    All,
}

/// A fact put into the store before the question is asked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedFact {
    pub key: String,
    pub value: String,
}

/// One labelled question.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub id: String,
    pub lang: Lang,
    pub kind: Kind,
    /// Seeded on top of the shared pool, for this question only.
    #[serde(default)]
    pub facts: Vec<SeedFact>,
    /// Earlier user turns of the same session.
    #[serde(default)]
    pub prior: Vec<String>,
    pub text: String,
    /// Keys of the facts that hold the answer.
    #[serde(default)]
    pub gold: Vec<String>,
    #[serde(default)]
    pub need: Need,
    /// Accepted answers: every group needs one of its variants in the reply
    /// (`nstestkit::split::auto_right`).
    #[serde(default)]
    pub answers: Vec<Vec<String>>,
}

impl Question {
    pub fn answerable(&self) -> bool {
        self.kind != Kind::Unanswerable
    }
}

/// The whole question set.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixture {
    pub version: u32,
    /// Facts shared by every question.
    #[serde(rename = "distractor", default)]
    pub distractors: Vec<SeedFact>,
    #[serde(rename = "question", default)]
    pub questions: Vec<Question>,
}

impl Fixture {
    /// The facts seeded for `question`: the pool, then its own facts.
    pub fn seed_for<'a>(&'a self, question: &'a Question) -> impl Iterator<Item = &'a SeedFact> {
        self.distractors.iter().chain(question.facts.iter())
    }
}

/// Why a fixture was refused.
#[derive(Debug, thiserror::Error)]
pub enum FixtureError {
    #[error("recall fixture does not parse: {0}")]
    Parse(#[from] toml::de::Error),
    #[error(
        "recall fixture version {found} is not supported (this build reads {})",
        FIXTURE_VERSION
    )]
    UnknownVersion { found: u32 },
    #[error("question id `{0}` appears more than once")]
    DuplicateId(String),
    #[error("question `{0}` has an empty text")]
    EmptyText(String),
    #[error("question `{0}` is unanswerable but lists gold keys")]
    UnanswerableWithGold(String),
    #[error("question `{0}` is unanswerable but lists answers")]
    UnanswerableWithAnswers(String),
    #[error("question `{0}` is answerable but lists no gold key")]
    AnswerableWithoutGold(String),
    #[error("question `{0}` is answerable but lists no answers")]
    AnswerableWithoutAnswers(String),
    #[error("question `{0}` has an empty answer group or a blank answer variant")]
    EmptyAnswer(String),
    #[error(
        "question `{id}`: gold key `{key}` is not a seeded fact (pool or the question's facts)"
    )]
    UnknownGoldKey { id: String, key: String },
    #[error("question `{id}`: gold key `{key}` is pinned (`user.`) and so always shown")]
    PinnedGoldKey { id: String, key: String },
}

/// Only the version, read first so that a file of another version is refused
/// as such rather than as a schema error.
#[derive(Deserialize)]
struct Head {
    version: u32,
}

/// Parses and checks a fixture.
pub fn parse_fixture(text: &str) -> Result<Fixture, FixtureError> {
    let head: Head = toml::from_str(text)?;
    if head.version != FIXTURE_VERSION {
        return Err(FixtureError::UnknownVersion {
            found: head.version,
        });
    }
    let fixture: Fixture = toml::from_str(text)?;
    check(&fixture)?;
    Ok(fixture)
}

fn check(fixture: &Fixture) -> Result<(), FixtureError> {
    let mut ids: HashSet<&str> = HashSet::new();
    for q in &fixture.questions {
        if !ids.insert(q.id.as_str()) {
            return Err(FixtureError::DuplicateId(q.id.clone()));
        }
        if q.text.trim().is_empty() {
            return Err(FixtureError::EmptyText(q.id.clone()));
        }
        if q.answerable() {
            if q.gold.is_empty() {
                return Err(FixtureError::AnswerableWithoutGold(q.id.clone()));
            }
            if q.answers.is_empty() {
                return Err(FixtureError::AnswerableWithoutAnswers(q.id.clone()));
            }
        } else {
            if !q.gold.is_empty() {
                return Err(FixtureError::UnanswerableWithGold(q.id.clone()));
            }
            if !q.answers.is_empty() {
                return Err(FixtureError::UnanswerableWithAnswers(q.id.clone()));
            }
        }
        // An empty group can never match and a blank variant matches every
        // reply; either makes the automatic check meaningless.
        if q.answers
            .iter()
            .any(|g| g.is_empty() || g.iter().any(|v| v.trim().is_empty()))
        {
            return Err(FixtureError::EmptyAnswer(q.id.clone()));
        }
        let seeded: HashSet<&str> = fixture.seed_for(q).map(|f| f.key.as_str()).collect();
        for key in &q.gold {
            if key.starts_with(PINNED_PREFIX) {
                return Err(FixtureError::PinnedGoldKey {
                    id: q.id.clone(),
                    key: key.clone(),
                });
            }
            if !seeded.contains(key.as_str()) {
                return Err(FixtureError::UnknownGoldKey {
                    id: q.id.clone(),
                    key: key.clone(),
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::{fold_diacritics, lexical_rank, query_tokens, stem_match, Activation, Fact};
    use nstestkit::split::fold_cs;

    const SMALL: &str = r#"
version = 1

[[distractor]]
key = "shop.returns.days"
value = "14"

[[question]]
id = "a"
lang = "cs"
kind = "direct"
facts = [{ key = "order.1.status", value = "odesláno 12. 3." }]
text = "Kdy jste odeslali objednávku 1?"
gold = ["order.1.status"]
answers = [["12. 3."]]

[[question]]
id = "b"
lang = "en"
kind = "unanswerable"
text = "What is my password?"
"#;

    fn refused(text: &str) -> FixtureError {
        match parse_fixture(text) {
            Ok(f) => panic!("accepted: {f:?}"),
            Err(e) => e,
        }
    }

    #[test]
    fn a_small_valid_fixture_parses() {
        let f = parse_fixture(SMALL).unwrap();
        assert_eq!(f.distractors.len(), 1);
        assert_eq!(f.questions.len(), 2);
        assert_eq!(f.questions[0].need, Need::Any);
        assert_eq!(f.questions[0].kind, Kind::Direct);
        assert_eq!(f.questions[1].lang, Lang::En);
        assert!(!f.questions[1].answerable());
    }

    #[test]
    fn refuses_a_duplicate_id() {
        let e = refused(&SMALL.replace("id = \"b\"", "id = \"a\""));
        assert!(
            matches!(e, FixtureError::DuplicateId(ref id) if id == "a"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_empty_text() {
        let e = refused(&SMALL.replace("text = \"What is my password?\"", "text = \"  \""));
        assert!(
            matches!(e, FixtureError::EmptyText(ref id) if id == "b"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_unanswerable_question_with_gold() {
        let e = refused(&SMALL.replace(
            "text = \"What is my password?\"",
            "text = \"What is my password?\"\ngold = [\"shop.returns.days\"]",
        ));
        assert!(
            matches!(e, FixtureError::UnanswerableWithGold(ref id) if id == "b"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_unanswerable_question_with_answers() {
        let e = refused(&SMALL.replace(
            "text = \"What is my password?\"",
            "text = \"What is my password?\"\nanswers = [[\"x\"]]",
        ));
        assert!(
            matches!(e, FixtureError::UnanswerableWithAnswers(ref id) if id == "b"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_answerable_question_without_gold() {
        let e = refused(&SMALL.replace("gold = [\"order.1.status\"]", "gold = []"));
        assert!(
            matches!(e, FixtureError::AnswerableWithoutGold(ref id) if id == "a"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_answerable_question_without_answers() {
        let e = refused(&SMALL.replace("answers = [[\"12. 3.\"]]", "answers = []"));
        assert!(
            matches!(e, FixtureError::AnswerableWithoutAnswers(ref id) if id == "a"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_empty_answer_group_or_blank_variant() {
        let e = refused(&SMALL.replace("answers = [[\"12. 3.\"]]", "answers = [[\"12. 3.\"], []]"));
        assert!(
            matches!(e, FixtureError::EmptyAnswer(ref id) if id == "a"),
            "{e}"
        );
        let e = refused(&SMALL.replace(
            "answers = [[\"12. 3.\"]]",
            "answers = [[\"12. 3.\", \" \"]]",
        ));
        assert!(
            matches!(e, FixtureError::EmptyAnswer(ref id) if id == "a"),
            "{e}"
        );
    }

    #[test]
    fn refuses_a_gold_key_no_seeded_fact_has() {
        let e =
            refused(&SMALL.replace("gold = [\"order.1.status\"]", "gold = [\"order.2.status\"]"));
        assert!(
            matches!(e, FixtureError::UnknownGoldKey { ref id, ref key } if id == "a" && key == "order.2.status"),
            "{e}"
        );
        // A gold key from the shared pool is a seeded fact.
        assert!(parse_fixture(&SMALL.replace(
            "gold = [\"order.1.status\"]",
            "gold = [\"shop.returns.days\"]"
        ))
        .is_ok());
    }

    #[test]
    fn refuses_a_pinned_gold_key() {
        let text = SMALL
            .replace("key = \"order.1.status\"", "key = \"user.order\"")
            .replace("gold = [\"order.1.status\"]", "gold = [\"user.order\"]");
        let e = refused(&text);
        assert!(
            matches!(e, FixtureError::PinnedGoldKey { ref key, .. } if key == "user.order"),
            "{e}"
        );
    }

    #[test]
    fn refuses_an_unknown_version() {
        let e = refused(&SMALL.replace("version = 1", "version = 2"));
        assert!(
            matches!(e, FixtureError::UnknownVersion { found: 2 }),
            "{e}"
        );
        // A version-2 file is refused as such even when its shape is new.
        let e = refused("version = 2\n[[probe]]\nx = 1\n");
        assert!(
            matches!(e, FixtureError::UnknownVersion { found: 2 }),
            "{e}"
        );
    }

    #[test]
    fn refuses_a_misspelt_field() {
        let e = refused(&SMALL.replace("answers = [[", "answer = [["));
        assert!(matches!(e, FixtureError::Parse(_)), "{e}");
    }

    fn shipped() -> Fixture {
        parse_fixture(SHIPPED_FIXTURE).unwrap()
    }

    fn count(f: &Fixture, kind: Kind, lang: Option<Lang>) -> usize {
        f.questions
            .iter()
            .filter(|q| q.kind == kind && lang.is_none_or(|l| q.lang == l))
            .count()
    }

    #[test]
    fn the_shipped_fixture_has_the_planned_counts() {
        let f = shipped();
        assert_eq!(f.version, 1);
        assert_eq!(f.questions.len(), 60);
        assert!(
            (280..=320).contains(&f.distractors.len()),
            "{}",
            f.distractors.len()
        );
        assert_eq!(
            f.questions.iter().filter(|q| q.lang == Lang::Cs).count(),
            48
        );
        assert_eq!(
            f.questions.iter().filter(|q| q.lang == Lang::En).count(),
            12
        );
        let planned = [
            (Kind::Direct, 15, 12, 3),
            (Kind::OtherWording, 12, 9, 3),
            (Kind::WordForm, 10, 8, 2),
            (Kind::NoDiacritics, 5, 5, 0),
            (Kind::TwoFacts, 10, 8, 2),
            (Kind::Unanswerable, 8, 6, 2),
        ];
        for (kind, all, cs, en) in planned {
            assert_eq!(count(&f, kind, None), all, "{kind:?}");
            assert_eq!(count(&f, kind, Some(Lang::Cs)), cs, "{kind:?} cs");
            assert_eq!(count(&f, kind, Some(Lang::En)), en, "{kind:?} en");
        }
    }

    #[test]
    fn the_shipped_fixture_keeps_its_shape() {
        let f = shipped();
        let pool: HashSet<&str> = f.distractors.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(pool.len(), f.distractors.len(), "duplicate pool key");
        for q in &f.questions {
            for fact in &q.facts {
                assert!(
                    !pool.contains(fact.key.as_str()),
                    "{}: {} is also in the pool",
                    q.id,
                    fact.key
                );
            }
            match q.kind {
                Kind::TwoFacts => {
                    assert_eq!(q.gold.len(), 2, "{}", q.id);
                    assert_eq!(q.need, Need::All, "{}", q.id);
                }
                Kind::Unanswerable => {}
                _ => {
                    assert_eq!(q.gold.len(), 1, "{}", q.id);
                    assert_eq!(q.need, Need::Any, "{}", q.id);
                }
            }
            assert!(q.prior.is_empty(), "{}", q.id);
        }
    }

    /// A reply that quotes a distractor must not pass the automatic check by
    /// accident, so no answer variant sits in any pool value.
    #[test]
    fn no_answer_variant_sits_in_a_distractor() {
        let f = shipped();
        for q in &f.questions {
            for v in q.answers.iter().flatten() {
                for d in &f.distractors {
                    assert!(
                        !fold_cs(&d.value).contains(&fold_cs(v)),
                        "{}: answer {v:?} is in distractor {}",
                        q.id,
                        d.key
                    );
                }
            }
        }
    }

    fn fact(key: &str, value: &str) -> Fact {
        Fact {
            key: key.to_string(),
            value: serde_json::Value::String(value.to_string()),
            ..Default::default()
        }
    }

    fn gold_facts(f: &Fixture, q: &Question) -> Vec<(String, String)> {
        f.seed_for(q)
            .filter(|s| q.gold.contains(&s.key))
            .map(|s| (s.key.clone(), s.value.clone()))
            .collect()
    }

    /// The engine's own fact ranking finds a gold fact for `text`.
    fn lexical_hit(gold: &[(String, String)], text: &str) -> bool {
        let facts: Vec<Fact> = gold.iter().map(|(k, v)| fact(k, v)).collect();
        !lexical_rank(&facts, text, facts.len(), Activation::off()).is_empty()
    }

    /// The same ranking with diacritics folded on both sides.
    fn folded_hit(gold: &[(String, String)], text: &str) -> bool {
        let folded: Vec<(String, String)> = gold
            .iter()
            .map(|(k, v)| (fold_diacritics(k), fold_diacritics(v)))
            .collect();
        lexical_hit(&folded, &fold_diacritics(text))
    }

    /// Some question token and some gold-fact token are forms of one word
    /// (`nscore::stem_match`, the engine's inflection rule).
    fn stem_link(gold: &[(String, String)], text: &str) -> bool {
        let asked = query_tokens(text);
        gold.iter().any(|(k, v)| {
            let hay = query_tokens(&format!("{} {}", k.replace(['.', '_', '-'], " "), v));
            asked.iter().any(|a| hay.iter().any(|h| stem_match(a, h)))
        })
    }

    /// A question token equal to a gold-fact token (key with `.` `_` `-` as
    /// spaces, plus value), stricter than the substring hit the ranking uses.
    fn shared_token(gold: &[(String, String)], text: &str) -> bool {
        let asked = query_tokens(text);
        gold.iter().any(|(k, v)| {
            let hay = query_tokens(&format!("{} {}", k.replace(['.', '_', '-'], " "), v));
            asked.iter().any(|a| hay.contains(a))
        })
    }

    fn has_diacritics(s: &str) -> bool {
        fold_diacritics(s) != s
    }

    #[test]
    fn each_kind_has_its_lexical_property() {
        let f = shipped();
        for q in &f.questions {
            let gold = gold_facts(&f, q);
            assert_eq!(gold.len(), q.gold.len(), "{}", q.id);
            let raw = lexical_hit(&gold, &q.text);
            let folded = folded_hit(&gold, &q.text);
            let stem = stem_link(&gold, &q.text);
            let why = format!(
                "{} {:?}: raw={raw} folded={folded} stem={stem}",
                q.id, q.kind
            );
            match q.kind {
                Kind::Direct => assert!(raw && shared_token(&gold, &q.text), "{why}"),
                Kind::WordForm => assert!(!raw && !folded && stem, "{why}"),
                Kind::OtherWording => assert!(!raw && !folded && !stem, "{why}"),
                Kind::NoDiacritics => {
                    assert!(!raw && folded, "{why}");
                    assert!(!has_diacritics(&q.text), "{why}");
                    assert!(gold.iter().any(|(_, v)| has_diacritics(v)), "{why}");
                }
                Kind::TwoFacts | Kind::Unanswerable => {}
            }
        }
    }
}
