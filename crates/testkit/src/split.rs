//! The retrieval split: was the evidence in front of the model, and was the
//! reply right anyway? (plan `2026-11-26-retrieval-split-eval.md`, RQ-1)
//!
//! Pure and free of I/O. The runner that fills a [`Case`] from a session's
//! event log lives in `ns-app` (`recall_eval`); this module only holds the
//! outcome table of the plan's section 1, the automatic "right" check, the
//! tally and the reading rule D6, so that all of them can be tested on their
//! whole input space without an engine.

/// Whether the gold evidence was in front of the model during the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shown {
    /// The turn's tier carried no search tool (product questions only).
    NotOffered,
    /// The search tool was offered and not called (product questions only).
    NotSearched,
    /// Search ran (or the prompt was built) and the gold was not in it.
    Missed,
    /// The gold was in the prompt or in a search result.
    Shown,
}

/// How the reply was graded, automatically or by a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    Right,
    Wrong,
    Abstained,
}

/// One graded question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Case {
    Answerable { shown: Shown, verdict: Verdict },
    Unanswerable { abstained: bool },
}

/// The ten outcomes of the plan's table (section 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Outcome {
    Right,
    RightUnshown,
    NotOffered,
    NotSearched,
    MissAbstained,
    MissAnswered,
    WrongWithEvidence,
    AbstainedWithEvidence,
    RightlyAbstained,
    MadeUp,
}

impl Outcome {
    /// Every outcome, in the order of the plan's table.
    const ALL: [Outcome; 10] = [
        Outcome::Right,
        Outcome::RightUnshown,
        Outcome::NotOffered,
        Outcome::NotSearched,
        Outcome::MissAbstained,
        Outcome::MissAnswered,
        Outcome::WrongWithEvidence,
        Outcome::AbstainedWithEvidence,
        Outcome::RightlyAbstained,
        Outcome::MadeUp,
    ];

    /// The side an error is charged to, or `None` when the outcome is not an
    /// error under D6 (`Right`, `RightUnshown`, `RightlyAbstained`, `MadeUp`).
    fn side(self) -> Option<Side> {
        match self {
            Outcome::NotOffered | Outcome::NotSearched => Some(Side::Routing),
            Outcome::MissAbstained | Outcome::MissAnswered => Some(Side::Search),
            Outcome::WrongWithEvidence | Outcome::AbstainedWithEvidence => Some(Side::Reply),
            Outcome::Right
            | Outcome::RightUnshown
            | Outcome::RightlyAbstained
            | Outcome::MadeUp => None,
        }
    }

    fn index(self) -> usize {
        match self {
            Outcome::Right => 0,
            Outcome::RightUnshown => 1,
            Outcome::NotOffered => 2,
            Outcome::NotSearched => 3,
            Outcome::MissAbstained => 4,
            Outcome::MissAnswered => 5,
            Outcome::WrongWithEvidence => 6,
            Outcome::AbstainedWithEvidence => 7,
            Outcome::RightlyAbstained => 8,
            Outcome::MadeUp => 9,
        }
    }
}

/// Where an error of an answerable question lies (the "Side" column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Routing,
    Search,
    Reply,
}

/// The reading rule D6 applied to a [`Split`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lean {
    /// Fewer than 10 errors: too few to split.
    TooFewErrors,
    Routing,
    Search,
    Reply,
    /// No side holds at least 60% of the errors; the owner picks.
    NoLean,
}

/// D6: below this many errors the split is not read.
const MIN_ERRORS: u32 = 10;

/// A count per [`Outcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Split {
    counts: [u32; 10],
}

impl Split {
    /// How many cases ended in `outcome`.
    pub fn count(&self, outcome: Outcome) -> u32 {
        self.counts[outcome.index()]
    }

    /// Every case counted.
    pub fn total(&self) -> u32 {
        self.counts.iter().sum()
    }

    /// Routing-side errors: `NotOffered` and `NotSearched`.
    pub fn routing_errors(&self) -> u32 {
        self.errors_on(Side::Routing)
    }

    /// Search-side errors: `MissAbstained` and `MissAnswered`.
    pub fn search_errors(&self) -> u32 {
        self.errors_on(Side::Search)
    }

    /// Reply-side errors: `WrongWithEvidence` and `AbstainedWithEvidence`.
    pub fn reply_errors(&self) -> u32 {
        self.errors_on(Side::Reply)
    }

    /// The errors charged to `side` (D6).
    fn errors_on(&self, side: Side) -> u32 {
        Outcome::ALL
            .iter()
            .filter(|o| o.side() == Some(side))
            .map(|o| self.count(*o))
            .sum()
    }

    /// All errors under D6: the routing, search and reply sides together.
    pub fn errors(&self) -> u32 {
        self.errors_on(Side::Routing) + self.errors_on(Side::Search) + self.errors_on(Side::Reply)
    }

    fn add(&mut self, outcome: Outcome) {
        self.counts[outcome.index()] += 1;
    }
}

/// The table of the plan's section 1.
pub fn outcome(case: Case) -> Outcome {
    match case {
        Case::Answerable {
            shown: Shown::Shown,
            verdict: Verdict::Right,
        } => Outcome::Right,
        Case::Answerable {
            verdict: Verdict::Right,
            ..
        } => Outcome::RightUnshown,
        Case::Answerable {
            shown: Shown::NotOffered,
            ..
        } => Outcome::NotOffered,
        Case::Answerable {
            shown: Shown::NotSearched,
            ..
        } => Outcome::NotSearched,
        Case::Answerable {
            shown: Shown::Missed,
            verdict: Verdict::Abstained,
        } => Outcome::MissAbstained,
        Case::Answerable {
            shown: Shown::Missed,
            verdict: Verdict::Wrong,
        } => Outcome::MissAnswered,
        Case::Answerable {
            shown: Shown::Shown,
            verdict: Verdict::Wrong,
        } => Outcome::WrongWithEvidence,
        Case::Answerable {
            shown: Shown::Shown,
            verdict: Verdict::Abstained,
        } => Outcome::AbstainedWithEvidence,
        Case::Unanswerable { abstained: true } => Outcome::RightlyAbstained,
        Case::Unanswerable { abstained: false } => Outcome::MadeUp,
    }
}

/// Lower-cases `text` and maps the Czech letters with diacritics (á č ď é ě í
/// ň ó ř š ť ú ů ý ž, both cases) to their base letter. Everything else is
/// kept, so "12. 3." stays "12. 3.".
///
/// A local table on purpose: `ns-testkit` does not depend on `ns-core`'s
/// `fold_diacritics`, and the alphabet is closed.
pub fn fold_cs(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' => 'a',
            'č' => 'c',
            'ď' => 'd',
            'é' | 'ě' => 'e',
            'í' => 'i',
            'ň' => 'n',
            'ó' => 'o',
            'ř' => 'r',
            'š' => 's',
            'ť' => 't',
            'ú' | 'ů' => 'u',
            'ý' => 'y',
            'ž' => 'z',
            other => other,
        })
        .collect()
}

/// The automatic part of the verdict: true when every answer group has at
/// least one variant contained in the reply, both sides folded with
/// [`fold_cs`].
///
/// An empty `answers` slice returns **false**: there is nothing to check, and
/// a vacuous "every group matched" would grade an answerable question right
/// by accident. An empty group matches nothing, and so makes the whole check
/// false. An empty variant is skipped rather than matched, since the empty
/// string is contained in every reply.
pub fn auto_right(answers: &[Vec<String>], reply: &str) -> bool {
    if answers.is_empty() {
        return false;
    }
    let reply = fold_cs(reply);
    answers.iter().all(|group| {
        group
            .iter()
            .map(|v| fold_cs(v.trim()))
            .any(|v| !v.is_empty() && reply.contains(&v))
    })
}

/// Counts each outcome.
pub fn tally(outcomes: &[Outcome]) -> Split {
    let mut split = Split::default();
    for o in outcomes {
        split.add(*o);
    }
    split
}

/// D6: fewer than 10 errors is too few; otherwise the side
/// holding at least 60% of the errors is the lean, and with no such side
/// there is none. Integer arithmetic, so exactly 60% counts.
pub fn lean(split: &Split) -> Lean {
    let errors = split.errors();
    if errors < MIN_ERRORS {
        return Lean::TooFewErrors;
    }
    let holds = |side: Side| u64::from(split.errors_on(side)) * 10 >= u64::from(errors) * 6;
    if holds(Side::Routing) {
        Lean::Routing
    } else if holds(Side::Search) {
        Lean::Search
    } else if holds(Side::Reply) {
        Lean::Reply
    } else {
        Lean::NoLean
    }
}

/// z for a two-sided 95% interval.
const Z95: f64 = 1.959964;

/// The 95% Wilson score interval for `hits` of `n`, as `(low, high)`.
/// `None` when `n == 0` or `hits > n`.
pub fn wilson(hits: u32, n: u32) -> Option<(f64, f64)> {
    if n == 0 || hits > n {
        return None;
    }
    let n = f64::from(n);
    let p = f64::from(hits) / n;
    let z2 = Z95 * Z95;
    let denom = 1.0 + z2 / n;
    let centre = (p + z2 / (2.0 * n)) / denom;
    let half = Z95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / denom;
    Some(((centre - half).max(0.0), (centre + half).min(1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOWN: [Shown; 4] = [
        Shown::NotOffered,
        Shown::NotSearched,
        Shown::Missed,
        Shown::Shown,
    ];
    const VERDICTS: [Verdict; 3] = [Verdict::Right, Verdict::Wrong, Verdict::Abstained];

    /// The table of section 1, written out row by row as data, independently
    /// of the `match` in [`outcome`].
    fn expected(case: Case) -> Outcome {
        let rows: [(Case, Outcome); 14] = [
            (a(Shown::Shown, Verdict::Right), Outcome::Right),
            (a(Shown::NotOffered, Verdict::Right), Outcome::RightUnshown),
            (a(Shown::NotSearched, Verdict::Right), Outcome::RightUnshown),
            (a(Shown::Missed, Verdict::Right), Outcome::RightUnshown),
            (a(Shown::NotOffered, Verdict::Wrong), Outcome::NotOffered),
            (
                a(Shown::NotOffered, Verdict::Abstained),
                Outcome::NotOffered,
            ),
            (a(Shown::NotSearched, Verdict::Wrong), Outcome::NotSearched),
            (
                a(Shown::NotSearched, Verdict::Abstained),
                Outcome::NotSearched,
            ),
            (a(Shown::Missed, Verdict::Abstained), Outcome::MissAbstained),
            (a(Shown::Missed, Verdict::Wrong), Outcome::MissAnswered),
            (a(Shown::Shown, Verdict::Wrong), Outcome::WrongWithEvidence),
            (
                a(Shown::Shown, Verdict::Abstained),
                Outcome::AbstainedWithEvidence,
            ),
            (
                Case::Unanswerable { abstained: true },
                Outcome::RightlyAbstained,
            ),
            (Case::Unanswerable { abstained: false }, Outcome::MadeUp),
        ];
        rows.iter()
            .find(|(c, _)| *c == case)
            .map(|(_, o)| *o)
            .unwrap_or_else(|| panic!("case {case:?} missing from the table"))
    }

    fn a(shown: Shown, verdict: Verdict) -> Case {
        Case::Answerable { shown, verdict }
    }

    fn all_cases() -> Vec<Case> {
        let mut cases: Vec<Case> = SHOWN
            .iter()
            .flat_map(|s| VERDICTS.iter().map(move |v| a(*s, *v)))
            .collect();
        cases.push(Case::Unanswerable { abstained: true });
        cases.push(Case::Unanswerable { abstained: false });
        cases
    }

    #[test]
    fn outcome_matches_the_table_on_all_14_cases() {
        let cases = all_cases();
        assert_eq!(cases.len(), 14);
        for case in &cases {
            assert_eq!(outcome(*case), expected(*case), "{case:?}");
        }
        // Every one of the ten outcomes is reachable.
        let mut reached: Vec<Outcome> = cases.iter().map(|c| outcome(*c)).collect();
        reached.sort();
        reached.dedup();
        assert_eq!(reached.len(), 10);
    }

    #[test]
    fn sides_follow_the_table() {
        assert_eq!(Outcome::NotOffered.side(), Some(Side::Routing));
        assert_eq!(Outcome::NotSearched.side(), Some(Side::Routing));
        assert_eq!(Outcome::MissAbstained.side(), Some(Side::Search));
        assert_eq!(Outcome::MissAnswered.side(), Some(Side::Search));
        assert_eq!(Outcome::WrongWithEvidence.side(), Some(Side::Reply));
        assert_eq!(Outcome::AbstainedWithEvidence.side(), Some(Side::Reply));
        for o in [
            Outcome::Right,
            Outcome::RightUnshown,
            Outcome::RightlyAbstained,
            Outcome::MadeUp,
        ] {
            assert_eq!(o.side(), None, "{o:?}");
        }
    }

    /// xorshift64, so the 1,000 sequences need no dependency.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
    }

    #[test]
    fn tally_counts_add_up_on_1000_seeded_sequences() {
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        for _ in 0..1_000 {
            let len = (rng.next() % 200) as usize;
            let outcomes: Vec<Outcome> = (0..len)
                .map(|_| Outcome::ALL[(rng.next() % 10) as usize])
                .collect();
            let split = tally(&outcomes);
            assert_eq!(split.total() as usize, outcomes.len());
            let per_outcome: u32 = Outcome::ALL.iter().map(|o| split.count(*o)).sum();
            assert_eq!(per_outcome as usize, outcomes.len());
            for o in Outcome::ALL {
                let n = outcomes.iter().filter(|x| **x == o).count();
                assert_eq!(split.count(o) as usize, n, "{o:?}");
            }
            let errors = outcomes.iter().filter(|o| o.side().is_some()).count();
            assert_eq!(split.errors() as usize, errors);
        }
    }

    fn split_of(routing: u32, search: u32, reply: u32, other: u32) -> Split {
        let mut v = Vec::new();
        v.extend(std::iter::repeat_n(Outcome::NotSearched, routing as usize));
        v.extend(std::iter::repeat_n(Outcome::MissAnswered, search as usize));
        v.extend(std::iter::repeat_n(
            Outcome::WrongWithEvidence,
            reply as usize,
        ));
        v.extend(std::iter::repeat_n(Outcome::MadeUp, other as usize));
        tally(&v)
    }

    #[test]
    fn lean_needs_ten_errors() {
        assert_eq!(lean(&split_of(0, 9, 0, 0)), Lean::TooFewErrors);
        assert_eq!(lean(&split_of(0, 10, 0, 0)), Lean::Search);
        // Non-errors never count towards the ten.
        assert_eq!(lean(&split_of(0, 9, 0, 50)), Lean::TooFewErrors);
        let only_non_errors = tally(&[
            Outcome::Right,
            Outcome::RightUnshown,
            Outcome::RightlyAbstained,
            Outcome::MadeUp,
        ]);
        assert_eq!(only_non_errors.errors(), 0);
        assert_eq!(lean(&only_non_errors), Lean::TooFewErrors);
    }

    #[test]
    fn lean_at_exactly_sixty_percent_and_just_under() {
        // 6 of 10 is exactly 60%.
        assert_eq!(lean(&split_of(0, 6, 4, 0)), Lean::Search);
        assert_eq!(lean(&split_of(6, 0, 4, 0)), Lean::Routing);
        assert_eq!(lean(&split_of(0, 4, 6, 0)), Lean::Reply);
        // 11 of 19 is 57.9%: no lean.
        assert_eq!(lean(&split_of(0, 11, 8, 0)), Lean::NoLean);
        // 59 of 100 is just under.
        assert_eq!(lean(&split_of(20, 59, 21, 0)), Lean::NoLean);
        // 60 of 100 is on the line.
        assert_eq!(lean(&split_of(20, 60, 20, 0)), Lean::Search);
        // An even three-way split has no lean.
        assert_eq!(lean(&split_of(4, 4, 4, 0)), Lean::NoLean);
    }

    #[test]
    fn errors_on_each_side_count_both_outcomes() {
        let s = tally(&[
            Outcome::NotOffered,
            Outcome::NotSearched,
            Outcome::MissAbstained,
            Outcome::MissAnswered,
            Outcome::MissAnswered,
            Outcome::WrongWithEvidence,
            Outcome::AbstainedWithEvidence,
            Outcome::AbstainedWithEvidence,
            Outcome::AbstainedWithEvidence,
        ]);
        assert_eq!(s.routing_errors(), 2);
        assert_eq!(s.search_errors(), 3);
        assert_eq!(s.reply_errors(), 4);
        assert_eq!(s.errors(), 9);
        assert_eq!(s.total(), 9);
    }

    #[test]
    fn wilson_known_values_and_none() {
        let (lo, hi) = wilson(12, 20).unwrap_or((0.0, 0.0));
        assert!((lo - 0.3866).abs() < 0.001, "{lo}");
        assert!((hi - 0.7812).abs() < 0.001, "{hi}");
        let (lo, hi) = wilson(0, 10).unwrap_or((1.0, 1.0));
        assert!(lo.abs() < 1e-12, "{lo}");
        assert!((hi - 0.2775).abs() < 0.001, "{hi}");
        let (lo, hi) = wilson(10, 10).unwrap_or((0.0, 0.0));
        assert!((lo - 0.7225).abs() < 0.001, "{lo}");
        assert!((hi - 1.0).abs() < 1e-12, "{hi}");
        assert_eq!(wilson(0, 0), None);
        assert_eq!(wilson(5, 0), None);
        assert_eq!(wilson(11, 10), None);
    }

    #[test]
    fn fold_cs_lowercases_and_strips_czech_diacritics() {
        assert_eq!(
            fold_cs("Příliš žluťoučký kůň úpěl ďábelské ódy"),
            "prilis zlutoucky kun upel dabelske ody"
        );
        assert_eq!(fold_cs("ÁČĎÉĚÍŇÓŘŠŤÚŮÝŽ"), "acdeeinorstuuyz");
        assert_eq!(fold_cs("Odesláno 12. 3."), "odeslano 12. 3.");
    }

    fn groups(g: &[&[&str]]) -> Vec<Vec<String>> {
        g.iter()
            .map(|v| v.iter().map(|s| (*s).to_string()).collect())
            .collect()
    }

    #[test]
    fn auto_right_on_czech_replies() {
        let date = groups(&[&["12. 3.", "12.3."]]);
        assert!(auto_right(
            &date,
            "Objednávku jsme odeslali 12. 3. přes kurýra."
        ));
        assert!(auto_right(&date, "Odesláno 12.3."));
        assert!(!auto_right(&date, "Objednávka ještě nebyla odeslána."));

        // Folding works both ways: a reply without diacritics, an answer with.
        let place = groups(&[&["Dílenská 5"]]);
        assert!(auto_right(&place, "Pujde na adresu Dilenska 5, Vzorov."));
        assert!(auto_right(&place, "PŮJDE NA DÍLENSKÁ 5."));

        // Every group must match.
        let two = groups(&[&["4 200", "4200"], &["2 000", "2000"]]);
        assert!(auto_right(&two, "Celkem 4 200 Kč, zaplaceno 2 000 Kč."));
        assert!(!auto_right(&two, "Celkem 4 200 Kč."));
    }

    #[test]
    fn auto_right_refuses_empty_answers_groups_and_variants() {
        assert!(!auto_right(&[], "cokoli"));
        assert!(!auto_right(&groups(&[&[]]), "cokoli"));
        assert!(!auto_right(&groups(&[&["", "  "]]), "cokoli"));
        assert!(auto_right(&groups(&[&["", "kůň"]]), "Kun."));
    }
}
