//! `watch`: the importer as a long-running process (DS-5c). It runs the
//! quick sync, the comparison and the nightly full sync on their intervals,
//! one at a time, and never stops on a failed run.
//!
//! What runs next is a pure function, [`Schedule::next`], of the last run
//! times and `now`, so it is tested without a clock or a sleep:
//! - each layer has a due time: the quick sync and the comparison their last
//!   start plus their interval, the full sync the first `full_sync_at` (a
//!   time of day in UTC) after its last start; a layer that never ran is due
//!   at once;
//! - of the layers that are due, the one due **earliest** runs; ties go full
//!   sync, comparison, quick sync. A layer that comes due while another runs
//!   waits for that run and goes next, and however many of its intervals
//!   passed meanwhile it runs once: missed quick syncs are not made up.
//!
//! The times the schedule sees are the starts of the last **attempts**, held
//! in memory and seeded from the state document at start. The stored times
//! move only on success; fed those, a failing quick sync would be due again
//! the moment it failed and the loop would ask the shop without pause.
//!
//! A last start later than `now` (the clock was stepped back, or the state
//! document was written by a clock that ran fast) is taken as `now` and kept
//! so, [`LastRuns::not_after`]: the layer is due one interval (the full sync,
//! one slot) after the step was noticed, and not when the clock catches up.

use super::decide::{Force, ViewOutcome};
use super::run::{Importer, Outcome, RefusalText, SyncState};
use crate::config::{DatastoreConfig, TimeOfDay};
use crate::contract::UnixSeconds;
use crate::error::DatastoreError;
use crate::shop::ShopSource;
use std::convert::Infallible;
use std::fmt;
use std::time::{Duration, Instant};

const DAY: u64 = 86_400;

/// One of the three layers `watch` runs. The order of the variants breaks a
/// tie between layers due at the same second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Full,
    Compare,
    Quick,
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Layer::Full => "full sync",
            Layer::Compare => "comparison",
            Layer::Quick => "quick sync",
        })
    }
}

/// When each layer was last started; `None` for one that never ran.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LastRuns {
    pub quick: Option<UnixSeconds>,
    pub compare: Option<UnixSeconds>,
    pub full: Option<UnixSeconds>,
}

impl LastRuns {
    /// The run times the state document holds: those of the last runs that
    /// succeeded.
    pub fn from_state(state: &SyncState) -> Self {
        Self {
            quick: state.last_quick,
            compare: state.last_compare,
            full: state.last_full,
        }
    }

    /// A run of `layer` started at `started`, whatever became of it.
    pub fn record(&mut self, layer: Layer, started: UnixSeconds) {
        *self.slot(layer) = Some(started);
    }

    /// Moves every last start later than `now` back to `now`. Called with
    /// each `now` before the schedule is asked, so that the corrected time is
    /// kept: corrected afresh on every call instead, the due time would slide
    /// forward with `now` and the layer would not run until the clock caught up.
    pub fn not_after(&mut self, now: UnixSeconds) {
        for layer in [Layer::Full, Layer::Compare, Layer::Quick] {
            let slot = self.slot(layer);
            if slot.is_some_and(|at| at > now) {
                *slot = Some(now);
            }
        }
    }

    fn get(&self, layer: Layer) -> Option<UnixSeconds> {
        match layer {
            Layer::Full => self.full,
            Layer::Compare => self.compare,
            Layer::Quick => self.quick,
        }
    }

    fn slot(&mut self, layer: Layer) -> &mut Option<UnixSeconds> {
        match layer {
            Layer::Full => &mut self.full,
            Layer::Compare => &mut self.compare,
            Layer::Quick => &mut self.quick,
        }
    }
}

/// What `watch` does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Run(Layer),
    /// Nothing is due; `layer` is the first to come due, at `until`.
    Wait {
        layer: Layer,
        until: UnixSeconds,
    },
}

/// The intervals of the three layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    quick_every: u64,
    compare_every: u64,
    full_sync_at: TimeOfDay,
}

impl Schedule {
    /// Intervals are counted in whole seconds, at least one.
    pub fn new(quick_every: Duration, compare_every: Duration, full_sync_at: TimeOfDay) -> Self {
        Self {
            quick_every: quick_every.as_secs().max(1),
            compare_every: compare_every.as_secs().max(1),
            full_sync_at,
        }
    }

    pub fn from_config(cfg: &DatastoreConfig) -> Self {
        Self::new(cfg.quick_every, cfg.compare_every, cfg.full_sync_at)
    }

    /// When `layer` is due, given when it last started. A layer that never
    /// ran is due since the start of time.
    pub fn due_at(&self, layer: Layer, last: &LastRuns) -> UnixSeconds {
        let Some(at) = last.get(layer) else {
            return UnixSeconds::new(0);
        };
        let at = at.get();
        UnixSeconds::new(match layer {
            Layer::Quick => at.saturating_add(self.quick_every),
            Layer::Compare => at.saturating_add(self.compare_every),
            Layer::Full => {
                // The first `full_sync_at` strictly after the last start.
                let slot = at - at % DAY + u64::from(self.full_sync_at.minutes()) * 60;
                if slot > at {
                    slot
                } else {
                    slot.saturating_add(DAY)
                }
            }
        })
    }

    /// The layer to run at `now`, or the one to wait for and until when.
    pub fn next(&self, last: &LastRuns, now: UnixSeconds) -> Next {
        let (until, layer) = [Layer::Full, Layer::Compare, Layer::Quick]
            .into_iter()
            .map(|layer| (self.due_at(layer, last), layer))
            .min()
            .unwrap_or((UnixSeconds::new(0), Layer::Quick));
        if until <= now {
            Next::Run(layer)
        } else {
            Next::Wait { layer, until }
        }
    }
}

/// `HH:MM:SSZ` of a moment, for the log.
fn clock_text(t: UnixSeconds) -> String {
    let s = t.get() % DAY;
    format!("{:02}:{:02}:{:02}Z", s / 3_600, s / 60 % 60, s % 60)
}

fn view_text(view: ViewOutcome) -> &'static str {
    match view {
        ViewOutcome::Partial => "partial",
        ViewOutcome::Complete => "complete",
        ViewOutcome::Refused(_) => "complete, refused",
    }
}

/// What one run ended in, as one log line's tail.
fn ended<T: fmt::Display>(outcome: Result<Outcome<T>, DatastoreError>) -> String {
    match outcome {
        Ok(Outcome::Done(report)) => format!("done: {report}"),
        Ok(Outcome::Refused(refusal)) => format!("refused: {}", RefusalText(refusal)),
        Ok(Outcome::NotSupported { what }) => {
            format!("the source does not support {what}; the comparison keeps this shop fresh")
        }
        Err(e) => format!("failed: {e}"),
    }
}

/// The loop of `watch` over one company's importer and source.
pub struct Watch<'a> {
    importer: &'a Importer<'a>,
    source: &'a dyn ShopSource,
    schedule: Schedule,
}

impl<'a> Watch<'a> {
    pub fn new(importer: &'a Importer<'a>, source: &'a dyn ShopSource, schedule: Schedule) -> Self {
        Self {
            importer,
            source,
            schedule,
        }
    }

    /// Runs until the process is stopped, writing one line to standard
    /// output per run and per wait. It returns only when it cannot start
    /// (the state document does not read: without it the schedule would run
    /// a full sync at once) or when `clock` fails.
    ///
    /// Stopping it by ending the process is safe at any moment: every run
    /// stores its state last, a leftover `_products_next` is deleted by the
    /// next full sync, and the system releases the writer lock.
    pub async fn run(
        &self,
        clock: &dyn Fn() -> Result<UnixSeconds, DatastoreError>,
    ) -> Result<Infallible, DatastoreError> {
        let mut last = LastRuns::from_state(&self.importer.state().await?);
        let mut waiting_for = None;
        loop {
            let now = clock()?;
            match self.turn(now, &mut last, &mut waiting_for).await {
                Turn::Ran(line) => println!("{line}"),
                Turn::Wait(pause) => tokio::time::sleep(pause).await,
            }
        }
    }

    /// One turn of the loop at `now`: runs the layer that is due and records
    /// its start whatever became of it, or says how long to wait. A run that
    /// failed or was refused is a line of the log, never an error. `waiting_for`
    /// is the wait last written to the log, so that it is written once.
    async fn turn(
        &self,
        now: UnixSeconds,
        last: &mut LastRuns,
        waiting_for: &mut Option<(Layer, UnixSeconds)>,
    ) -> Turn {
        last.not_after(now);
        let layer = match self.schedule.next(last, now) {
            Next::Run(layer) => layer,
            Next::Wait { layer, until } => {
                if *waiting_for != Some((layer, until)) {
                    println!(
                        "[{}] next: {layer} at {}",
                        clock_text(now),
                        clock_text(until)
                    );
                    *waiting_for = Some((layer, until));
                }
                // A wait of a minute at most, so that a clock set forward is
                // noticed within one. One set back is noticed at the next
                // turn too: a last start after `now` is moved back to `now`,
                // and the layer is due one interval after that.
                let pause = until.get().saturating_sub(now.get()).clamp(1, 60);
                return Turn::Wait(Duration::from_secs(pause));
            }
        };
        *waiting_for = None;
        last.record(layer, now);
        let started = Instant::now();
        let tail = match layer {
            Layer::Quick => match self.importer.quick(self.source, now).await {
                Ok(Outcome::Done(report)) => {
                    format!("done ({} view): {report}", view_text(report.view))
                }
                other => ended(other),
            },
            Layer::Compare => ended(self.importer.compare(self.source, now, Force::No).await),
            Layer::Full => ended(self.importer.full_sync(self.source, now, Force::No).await),
        };
        Turn::Ran(format!(
            "[{}] {layer} in {} ms, {tail}",
            clock_text(now),
            started.elapsed().as_millis()
        ))
    }
}

/// What one turn of `watch`'s loop did.
#[derive(Debug)]
enum Turn {
    /// Ran a layer; the line for the log, which `run` writes.
    Ran(String),
    /// Nothing was due: the loop sleeps this long before its next turn.
    Wait(Duration),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::decide::KeepSold;
    use crate::sync::run::tests::{
        call, calls, names, shop, sold, stock, Script, PRODUCTS_READ, STORE, SYNC_READ,
    };
    use crate::transport::{Method, ScriptedTransport};
    use serde_json::{json, Value};
    use std::cell::Cell;

    /// 2026-11-26 00:00:00 UTC.
    const MIDNIGHT: u64 = 1_795_651_200;
    const MINUTE: u64 = 60;
    const HOUR: u64 = 3_600;

    fn at(seconds: u64) -> UnixSeconds {
        UnixSeconds::new(seconds)
    }

    fn time(s: &str) -> TimeOfDay {
        TimeOfDay::parse("full_sync_at", s).unwrap()
    }

    /// The defaults: quick every minute, comparison every 30, full at 01:00.
    fn schedule() -> Schedule {
        Schedule::new(
            Duration::from_secs(MINUTE),
            Duration::from_secs(30 * MINUTE),
            time("01:00"),
        )
    }

    /// Every layer last started at the given moments.
    fn last(quick: u64, compare: u64, full: u64) -> LastRuns {
        LastRuns {
            quick: Some(at(quick)),
            compare: Some(at(compare)),
            full: Some(at(full)),
        }
    }

    const NOON: u64 = MIDNIGHT + 12 * HOUR;
    /// The full sync of this night, at 01:00.
    const TONIGHT: u64 = MIDNIGHT + HOUR;

    #[test]
    fn midnight_is_midnight() {
        assert_eq!(clock_text(at(MIDNIGHT)), "00:00:00Z");
        assert_eq!(clock_text(at(NOON + 61)), "12:01:01Z");
    }

    #[test]
    fn the_quick_sync_is_due_one_interval_after_its_last_start() {
        let s = schedule();
        let runs = last(NOON, NOON, TONIGHT);
        assert_eq!(
            s.next(&runs, at(NOON + 59)),
            Next::Wait {
                layer: Layer::Quick,
                until: at(NOON + MINUTE)
            }
        );
        assert_eq!(s.next(&runs, at(NOON + MINUTE)), Next::Run(Layer::Quick));
    }

    #[test]
    fn the_comparison_is_due_one_interval_after_its_last_start() {
        let s = schedule();
        // The quick sync ran a moment ago, so only the comparison can be due.
        let quick = NOON + 30 * MINUTE;
        let not_yet = last(quick, NOON + 1, TONIGHT);
        assert_eq!(
            s.next(&not_yet, at(quick)),
            Next::Wait {
                layer: Layer::Compare,
                until: at(NOON + 30 * MINUTE + 1)
            }
        );
        let due = last(quick, NOON, TONIGHT);
        assert_eq!(s.next(&due, at(quick)), Next::Run(Layer::Compare));
    }

    #[test]
    fn the_full_sync_is_due_at_its_time_of_day_and_not_before() {
        let s = schedule();
        // Last full sync yesterday at 01:00; everything else just ran.
        let yesterday = TONIGHT - DAY;
        let before = at(TONIGHT - 1);
        assert_eq!(s.due_at(Layer::Full, &last(0, 0, yesterday)), at(TONIGHT));
        let runs = last(TONIGHT - 1, TONIGHT - 1, yesterday);
        assert_eq!(
            s.next(&runs, before),
            Next::Wait {
                layer: Layer::Full,
                until: at(TONIGHT)
            }
        );
        assert_eq!(s.next(&runs, at(TONIGHT)), Next::Run(Layer::Full));
        // Run by hand at noon: the next is tomorrow's 01:00, not tonight's
        // past one again.
        assert_eq!(s.due_at(Layer::Full, &last(0, 0, NOON)), at(TONIGHT + DAY));
        // Run by hand just before its time: tonight's still comes.
        assert_eq!(
            s.due_at(Layer::Full, &last(0, 0, TONIGHT - 60)),
            at(TONIGHT)
        );
    }

    #[test]
    fn the_full_sync_time_of_day_holds_across_midnight() {
        let late = Schedule::new(
            Duration::from_secs(MINUTE),
            Duration::from_secs(30 * MINUTE),
            time("23:30"),
        );
        let yesterday_2330 = MIDNIGHT - 30 * MINUTE;
        // At 00:10 the 23:30 of yesterday is the one that ran: not due.
        let ran = last(
            MIDNIGHT + 10 * MINUTE,
            MIDNIGHT + 10 * MINUTE,
            yesterday_2330,
        );
        assert_eq!(
            late.due_at(Layer::Full, &ran),
            at(MIDNIGHT + DAY - 30 * MINUTE)
        );
        assert!(matches!(
            late.next(&ran, at(MIDNIGHT + 10 * MINUTE)),
            Next::Wait {
                layer: Layer::Quick,
                ..
            }
        ));
        // Last run yesterday at 23:29, a minute early: 23:30 came after it,
        // so at 00:10 it is due.
        let early = last(
            MIDNIGHT + 10 * MINUTE,
            MIDNIGHT + 10 * MINUTE,
            yesterday_2330 - MINUTE,
        );
        assert_eq!(
            late.next(&early, at(MIDNIGHT + 10 * MINUTE)),
            Next::Run(Layer::Full)
        );
        // At midnight itself: a full sync of 00:00 is due at 00:00, not a day late.
        let at_midnight = Schedule::new(
            Duration::from_secs(MINUTE),
            Duration::from_secs(30 * MINUTE),
            time("00:00"),
        );
        let runs = last(MIDNIGHT, MIDNIGHT, MIDNIGHT - DAY);
        assert_eq!(
            at_midnight.next(&runs, at(MIDNIGHT)),
            Next::Run(Layer::Full)
        );
        let runs = last(MIDNIGHT - 1, MIDNIGHT - 1, MIDNIGHT);
        assert_eq!(at_midnight.due_at(Layer::Full, &runs), at(MIDNIGHT + DAY));
    }

    #[test]
    fn a_comparison_due_during_a_quick_sync_runs_right_after_it() {
        let s = schedule();
        // A quick sync starts at noon and takes 50 s; the comparison came due
        // 20 s into it.
        let mut runs = last(NOON - MINUTE, NOON + 20 - 30 * MINUTE, TONIGHT);
        assert_eq!(s.next(&runs, at(NOON)), Next::Run(Layer::Quick));
        runs.record(Layer::Quick, at(NOON));
        assert_eq!(s.next(&runs, at(NOON + 50)), Next::Run(Layer::Compare));
        // The comparison takes 40 s; the quick sync that came due during it
        // goes next, and the comparison is not due again for 30 minutes.
        runs.record(Layer::Compare, at(NOON + 50));
        assert_eq!(s.next(&runs, at(NOON + 90)), Next::Run(Layer::Quick));
        runs.record(Layer::Quick, at(NOON + 90));
        assert_eq!(
            s.next(&runs, at(NOON + 91)),
            Next::Wait {
                layer: Layer::Quick,
                until: at(NOON + 90 + MINUTE)
            }
        );
        assert_eq!(s.due_at(Layer::Compare, &runs), at(NOON + 50 + 30 * MINUTE));
    }

    #[test]
    fn three_missed_quick_syncs_run_as_one() {
        let s = schedule();
        // A full sync started at 01:00 and took three and a half minutes.
        let mut runs = last(TONIGHT - 1, TONIGHT - 1, TONIGHT - DAY);
        assert_eq!(s.next(&runs, at(TONIGHT)), Next::Run(Layer::Full));
        runs.record(Layer::Full, at(TONIGHT));
        let after = TONIGHT + 3 * MINUTE + 30;
        assert_eq!(s.next(&runs, at(after)), Next::Run(Layer::Quick));
        runs.record(Layer::Quick, at(after));
        // One quick sync, then a wait of a full interval: none made up.
        assert_eq!(
            s.next(&runs, at(after + 5)),
            Next::Wait {
                layer: Layer::Quick,
                until: at(after + MINUTE)
            }
        );
    }

    #[test]
    fn the_layer_due_earliest_goes_first_and_a_tie_goes_full_compare_quick() {
        let s = schedule();
        // The quick sync has been due longer than the comparison: it goes
        // first, and the comparison does not starve it.
        let runs = last(NOON - 2 * MINUTE, NOON - 30 * MINUTE - 30, TONIGHT);
        assert_eq!(s.next(&runs, at(NOON)), Next::Run(Layer::Quick));
        // Nothing ever ran: all three are due at once, and the full sync,
        // which fills the index, goes first.
        let never = LastRuns::default();
        assert_eq!(s.next(&never, at(NOON)), Next::Run(Layer::Full));
        let mut runs = never;
        runs.record(Layer::Full, at(NOON));
        assert_eq!(s.next(&runs, at(NOON + 1)), Next::Run(Layer::Compare));
        runs.record(Layer::Compare, at(NOON + 1));
        assert_eq!(s.next(&runs, at(NOON + 2)), Next::Run(Layer::Quick));
    }

    #[test]
    fn a_failed_run_counts_as_a_run_and_the_stored_times_seed_the_schedule() {
        let s = schedule();
        // The stored times are those of the last successful runs.
        let state = SyncState {
            last_quick: Some(at(NOON - 30)),
            last_compare: Some(at(NOON - 10 * MINUTE)),
            last_full: Some(at(TONIGHT)),
            ..SyncState::default()
        };
        let mut runs = LastRuns::from_state(&state);
        assert_eq!(runs, last(NOON - 30, NOON - 10 * MINUTE, TONIGHT));
        // Started with these, watch neither syncs in full nor compares at once.
        assert_eq!(
            s.next(&runs, at(NOON)),
            Next::Wait {
                layer: Layer::Quick,
                until: at(NOON + 30)
            }
        );
        // A quick sync that fails at NOON + 30 is recorded all the same, so
        // the next one waits its interval instead of following at once.
        runs.record(Layer::Quick, at(NOON + 30));
        assert_eq!(
            s.next(&runs, at(NOON + 31)),
            Next::Wait {
                layer: Layer::Quick,
                until: at(NOON + 30 + MINUTE)
            }
        );
    }

    #[test]
    fn intervals_are_whole_seconds_and_at_least_one() {
        let s = Schedule::new(
            Duration::from_millis(500),
            Duration::from_secs(90),
            time("01:00"),
        );
        assert_eq!(s.due_at(Layer::Quick, &last(NOON, 0, 0)), at(NOON + 1));
        assert_eq!(s.due_at(Layer::Compare, &last(0, NOON, 0)), at(NOON + 90));
    }

    /// The due times of the three layers.
    fn dues(s: &Schedule, runs: &LastRuns) -> [UnixSeconds; 3] {
        [Layer::Quick, Layer::Compare, Layer::Full].map(|layer| s.due_at(layer, runs))
    }

    #[test]
    fn a_last_start_after_now_is_taken_as_now_and_kept() {
        let s = schedule();
        // The clock was stepped back an hour after every layer last started.
        let mut runs = last(NOON + HOUR, NOON + HOUR, NOON + HOUR);
        runs.not_after(at(NOON));
        assert_eq!(runs, last(NOON, NOON, NOON));
        let due = [at(NOON + MINUTE), at(NOON + 30 * MINUTE), at(TONIGHT + DAY)];
        assert_eq!(dues(&s, &runs), due);
        // Asked again a few seconds later the due times stay: the corrected
        // start was kept, so they do not slide forward with `now`.
        runs.not_after(at(NOON + 5));
        assert_eq!(dues(&s, &runs), due);
        assert_eq!(
            s.next(&runs, at(NOON + 5)),
            Next::Wait {
                layer: Layer::Quick,
                until: at(NOON + MINUTE)
            }
        );
        // A start in the past, and one that never was, are left as they are.
        let mut runs = LastRuns {
            quick: Some(at(NOON - 1)),
            compare: None,
            full: Some(at(NOON)),
        };
        let before = runs;
        runs.not_after(at(NOON));
        assert_eq!(runs, before);
    }

    // `Watch`'s loop, over the scripted transport and the in-memory shop of
    // the runs' tests.

    /// A state document holding these last runs.
    fn seeded(quick: u64, compare: u64, full: u64) -> Value {
        json!({
            "id": "state", "cursor": "seq:0", "skipped_ids": [], "skips": {},
            "last_quick": quick, "last_compare": compare, "last_full": full,
        })
    }

    fn stopped() -> DatastoreError {
        DatastoreError::Unavailable {
            reason: "the test clock stopped".into(),
        }
    }

    /// `run` with a clock that reads `times` one after the other and then
    /// fails; what `run` returned and how often the clock was read.
    async fn run_until_stopped(
        importer: &Importer<'_>,
        times: &[u64],
    ) -> (Result<Infallible, DatastoreError>, usize) {
        let source = shop(&[("A", 1)]);
        let watch = Watch::new(importer, &source, schedule());
        let asked = Cell::new(0);
        let clock = || {
            let i = asked.get();
            asked.set(i + 1);
            times.get(i).map(|&t| at(t)).ok_or_else(stopped)
        };
        let result = watch.run(&clock).await;
        (result, asked.get())
    }

    async fn turn(
        watch: &Watch<'_>,
        now: u64,
        runs: &mut LastRuns,
        waiting_for: &mut Option<(Layer, UnixSeconds)>,
    ) -> Turn {
        watch.turn(at(now), runs, waiting_for).await
    }

    fn sent(transport: &ScriptedTransport) -> usize {
        transport.sent().len()
    }

    #[tokio::test]
    async fn a_failed_quick_sync_is_recorded_and_the_next_turn_waits_without_a_request() {
        // The quick sync last ran ten minutes ago; the others are not due.
        // Its state read gets no answer: the run fails.
        let (client, transport) = Script::new()
            .docs(vec![seeded(NOON - 10 * MINUTE, NOON - MINUTE, TONIGHT)])
            .client();
        let names = names();
        let importer = Importer::new(&client, &names, KeepSold::days(7));
        let source = shop(&[("A", 1)]);
        let watch = Watch::new(&importer, &source, schedule());
        let mut runs = LastRuns::from_state(&importer.state().await.unwrap());
        let mut waiting_for = None;

        let ran = turn(&watch, NOON, &mut runs, &mut waiting_for).await;
        assert!(
            matches!(&ran, Turn::Ran(line) if line.contains("quick sync") && line.contains("failed:")),
            "{ran:?}"
        );
        assert_eq!(
            runs.quick,
            Some(at(NOON)),
            "the start is recorded, not the due time"
        );
        assert_eq!(
            calls(&transport),
            [call(Method::Post, SYNC_READ), call(Method::Post, SYNC_READ)]
        );
        // A second later: a wait for the rest of the interval, and no request.
        let next = turn(&watch, NOON + 1, &mut runs, &mut waiting_for).await;
        assert!(
            matches!(next, Turn::Wait(pause) if pause == Duration::from_secs(MINUTE - 1)),
            "{next:?}"
        );
        assert_eq!(sent(&transport), 2);
    }

    #[tokio::test]
    async fn a_failed_run_does_not_end_the_loop() {
        let (client, transport) = Script::new()
            .docs(vec![seeded(NOON - 10 * MINUTE, NOON - MINUTE, TONIGHT)])
            .client();
        let names = names();
        let importer = Importer::new(&client, &names, KeepSold::days(7));
        // The quick sync at NOON fails; the loop reads the clock again, and
        // only the clock's failure ends `run`.
        let (result, asked) = run_until_stopped(&importer, &[NOON]).await;
        assert_eq!(result.err(), Some(stopped()));
        assert_eq!(asked, 2);
        assert_eq!(
            calls(&transport),
            [call(Method::Post, SYNC_READ), call(Method::Post, SYNC_READ)]
        );
    }

    #[tokio::test]
    async fn a_refused_run_is_logged_and_the_loop_goes_on() {
        // Only the comparison is due, and the index has three on offer of
        // which the shop lists one: refused.
        let state = seeded(NOON - 30, NOON - 31 * MINUTE, TONIGHT);
        let (client, transport) = Script::new()
            .docs(vec![state.clone()])
            .docs(vec![state])
            .docs(vec![
                stock("A", 1),
                stock("B", 1),
                stock("C", 1),
                sold("D", NOON - 8 * DAY),
            ])
            .client();
        let names = names();
        let importer = Importer::new(&client, &names, KeepSold::days(7));
        let source = shop(&[("A", 1)]);
        let watch = Watch::new(&importer, &source, schedule());
        let mut runs = LastRuns::from_state(&importer.state().await.unwrap());
        let mut waiting_for = None;

        let ran = turn(&watch, NOON, &mut runs, &mut waiting_for).await;
        assert!(
            matches!(&ran, Turn::Ran(line) if line.contains("comparison") && line.contains("refused: it would mark 2 of 3")),
            "{ran:?}"
        );
        assert_eq!(runs.compare, Some(at(NOON)));
        // The loop goes on: the quick sync is next, 30 s on, and the refused
        // comparison is not asked again; nothing was stored.
        let next = turn(&watch, NOON + 1, &mut runs, &mut waiting_for).await;
        assert!(
            matches!(next, Turn::Wait(pause) if pause == Duration::from_secs(29)),
            "{next:?}"
        );
        assert_eq!(waiting_for, Some((Layer::Quick, at(NOON + 30))));
        let calls = calls(&transport);
        assert_eq!(
            calls,
            [
                call(Method::Post, SYNC_READ),
                call(Method::Post, SYNC_READ),
                call(Method::Post, PRODUCTS_READ),
            ]
        );
        assert!(!calls.contains(&call(Method::Post, STORE)), "{calls:?}");
    }

    #[tokio::test]
    async fn an_unreadable_state_document_stops_run_before_anything_else() {
        let (client, transport) = Script::new()
            .docs(vec![json!({ "id": "state", "last_quick": "yesterday" })])
            .client();
        let names = names();
        let importer = Importer::new(&client, &names, KeepSold::days(7));
        let (result, asked) = run_until_stopped(&importer, &[NOON]).await;
        let err = result.unwrap_err();
        assert!(
            matches!(
                err,
                DatastoreError::Invalid {
                    field: "index state",
                    ..
                }
            ),
            "{err:?}"
        );
        assert_eq!(asked, 0, "the clock is not read");
        assert_eq!(sent(&transport), 1);
    }

    #[tokio::test]
    async fn a_last_start_after_now_in_the_state_is_due_one_interval_after_the_turn_that_saw_it() {
        // The state document was written by a clock an hour fast.
        let (client, transport) = Script::new()
            .docs(vec![seeded(NOON + HOUR, NOON + HOUR, NOON + HOUR)])
            .client();
        let names = names();
        let importer = Importer::new(&client, &names, KeepSold::days(7));
        let source = shop(&[("A", 1)]);
        let watch = Watch::new(&importer, &source, schedule());
        let mut runs = LastRuns::from_state(&importer.state().await.unwrap());
        let mut waiting_for = None;
        let first = turn(&watch, NOON, &mut runs, &mut waiting_for).await;
        assert!(
            matches!(first, Turn::Wait(pause) if pause == Duration::from_secs(MINUTE)),
            "{first:?}"
        );
        // Five seconds on the wait is shorter by five: the due time held.
        let next = turn(&watch, NOON + 5, &mut runs, &mut waiting_for).await;
        assert!(
            matches!(next, Turn::Wait(pause) if pause == Duration::from_secs(MINUTE - 5)),
            "{next:?}"
        );
        assert_eq!(waiting_for, Some((Layer::Quick, at(NOON + MINUTE))));
        assert_eq!(sent(&transport), 1);
    }
}
