//! The PrestaShop source's own cursor, and the two small pieces it is built
//! on: the shop's time as the shop writes it, and a digest of a second's ids.
//!
//! The cursor is JSON with a version and a kind, written and read only here.
//! Anything else, or anything this code would not have written, is
//! [`DatastoreError::BadCursor`]. Every list in it is bounded, so that it
//! always fits a [`SourceCursor`].

use crate::contract::UnixSeconds;
use crate::error::DatastoreError;
use crate::shop::SourceCursor;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

const VERSION: u32 = 1;
const KIND: &str = "prestashop";
/// One entry per second of the minute up to the mark.
pub(crate) const WINDOW_MAX: usize = 60;
/// Products whose order lines are read once more on the next call. A run
/// with more drops the list and asks for a complete view instead.
pub(crate) const RECHECK_MAX: usize = 100;

/// A moment as the shop writes `date_upd`: `YYYY-MM-DD HH:MM:SS`, in the
/// shop's own time, with no zone. Compared and moved as the shop's text, so
/// neither the importer's clock nor its zone enters a mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ShopTime {
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

fn leap(year: u16) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in(year: u16, month: u8) -> u8 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl ShopTime {
    /// `None` for anything but a real moment, `0000-00-00 00:00:00` included.
    pub(crate) fn parse(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() != 19
            || b[4] != b'-'
            || b[7] != b'-'
            || b[10] != b' '
            || b[13] != b':'
            || b[16] != b':'
        {
            return None;
        }
        let num = |from: usize, len: usize| -> Option<u16> {
            let part = s.get(from..from + len)?;
            if !part.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let year = num(0, 4)?;
        let small = |from| num(from, 2).and_then(|n| u8::try_from(n).ok());
        let (month, day, hour, minute, second) =
            (small(5)?, small(8)?, small(11)?, small(14)?, small(17)?);
        let valid = year >= 1
            && (1..=12).contains(&month)
            && day >= 1
            && day <= days_in(year, month)
            && hour < 24
            && minute < 60
            && second < 60;
        valid.then_some(Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }

    /// The same moment a minute earlier, across hours, days, months and
    /// years. The first minute of year 1 stays where it is.
    pub(crate) fn minus_minute(self) -> Self {
        let mut t = self;
        if t.minute > 0 {
            t.minute -= 1;
            return t;
        }
        t.minute = 59;
        if t.hour > 0 {
            t.hour -= 1;
            return t;
        }
        t.hour = 23;
        if t.day > 1 {
            t.day -= 1;
            return t;
        }
        if t.month > 1 {
            t.month -= 1;
        } else if t.year > 1 {
            t.year -= 1;
            t.month = 12;
        } else {
            return self;
        }
        t.day = days_in(t.year, t.month);
        t
    }

    /// The UTC calendar moment of `at`. Used only to bound a search for the
    /// shop's own newest time, never as a mark.
    pub(crate) fn utc(at: UnixSeconds) -> Self {
        let secs = at.get();
        let days = secs / 86_400;
        let rest = secs % 86_400;
        // Days to a civil date (Howard Hinnant's algorithm), for days >= 0.
        let z = days + 719_468;
        let era = z / 146_097;
        let doe = z % 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + u64::from(month <= 2);
        // Every value is in range by construction; a year past 9999 is clamped.
        Self {
            year: u16::try_from(year.min(9_999)).unwrap_or(9_999),
            month: u8::try_from(month).unwrap_or(1),
            day: u8::try_from(day).unwrap_or(1),
            hour: u8::try_from(rest / 3_600).unwrap_or(0),
            minute: u8::try_from(rest % 3_600 / 60).unwrap_or(0),
            second: u8::try_from(rest % 60).unwrap_or(0),
        }
    }

    /// `days` days earlier, by whole minutes.
    pub(crate) fn minus_days(self, days: u32) -> Self {
        (0..days * 24 * 60).fold(self, |t, _| t.minus_minute())
    }
}

impl fmt::Display for ShopTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

impl Serialize for ShopTime {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ShopTime {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).ok_or_else(|| serde::de::Error::custom("not a shop time"))
    }
}

/// FNV-1a, 64 bits, written out so that a stored digest means the same under
/// every compiler. Not a protection against anyone: it only tells whether a
/// second's ids changed.
fn fnv1a(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// What a second of the light listing held: how many rows and which ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) n: u32,
    /// FNV-1a of the ids, sorted, each written in decimal and followed by a comma.
    pub(crate) d: u64,
}

impl Tally {
    /// `ids` sorted ascending.
    pub(crate) fn of(ids: &[u64]) -> Self {
        let text: String = ids.iter().map(|id| format!("{id},")).collect();
        Self {
            n: u32::try_from(ids.len()).unwrap_or(u32::MAX),
            d: fnv1a(text.bytes()),
        }
    }
}

/// Whether the window of the minute up to the mark is still being compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Window {
    /// The last run found nothing new and nothing different: ask from the mark.
    Settled,
    /// Ask from a minute before the mark and compare its seconds.
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Second {
    pub(crate) at: ShopTime,
    pub(crate) n: u32,
    pub(crate) d: u64,
}

impl Second {
    pub(crate) fn new(at: ShopTime, tally: Tally) -> Self {
        Self {
            at,
            n: tally.n,
            d: tally.d,
        }
    }

    pub(crate) fn tally(&self) -> Tally {
        Tally {
            n: self.n,
            d: self.d,
        }
    }
}

/// A second that held more rows than one call reads: the ids up to `after`
/// are done. `tally` is what the second held when its reading began; if it
/// changes, the second is read again from the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Partial {
    pub(crate) at: ShopTime,
    pub(crate) after: u64,
    pub(crate) n: u32,
    pub(crate) d: u64,
}

impl Partial {
    pub(crate) fn new(at: ShopTime, after: u64, tally: Tally) -> Self {
        Self {
            at,
            after,
            n: tally.n,
            d: tally.d,
        }
    }

    pub(crate) fn tally(&self) -> Tally {
        Tally {
            n: self.n,
            d: self.d,
        }
    }
}

/// Where the quick sync continues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cursor {
    pub(crate) v: u32,
    pub(crate) kind: String,
    /// The highest `date_upd` read completely.
    pub(crate) mark: ShopTime,
    pub(crate) window: Window,
    /// The seconds after `mark` minus a minute, up to `mark`, ascending.
    pub(crate) seconds: Vec<Second>,
    pub(crate) partial: Option<Partial>,
    /// The newest order line seen; `None` while lines are not read.
    pub(crate) line: Option<u64>,
    /// The products of the last run's lines, read once more on this one.
    pub(crate) recheck: Vec<u64>,
    /// When the last complete stock view was taken; 0 for never.
    pub(crate) complete_at: u64,
}

impl Cursor {
    pub(crate) fn new(mark: ShopTime) -> Self {
        Self {
            v: VERSION,
            kind: KIND.to_string(),
            mark,
            window: Window::Open,
            seconds: Vec::new(),
            partial: None,
            line: None,
            recheck: Vec::new(),
            complete_at: 0,
        }
    }

    pub(crate) fn read(cursor: &SourceCursor) -> Result<Self, DatastoreError> {
        let c: Self =
            serde_json::from_str(cursor.as_str()).map_err(|_| DatastoreError::BadCursor)?;
        let ordered = c
            .seconds
            .windows(2)
            .all(|w| w[0].at.cmp(&w[1].at) == Ordering::Less);
        let in_window = c.seconds.iter().all(|s| s.at <= c.mark);
        if c.v != VERSION
            || c.kind != KIND
            || c.seconds.len() > WINDOW_MAX
            || c.recheck.len() > RECHECK_MAX
            || !ordered
            || !in_window
        {
            return Err(DatastoreError::BadCursor);
        }
        Ok(c)
    }

    pub(crate) fn write(&self) -> Result<SourceCursor, DatastoreError> {
        let text = serde_json::to_string(self).map_err(|e| DatastoreError::Invalid {
            field: "cursor",
            reason: e.to_string(),
        })?;
        SourceCursor::new(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> ShopTime {
        ShopTime::parse(s).unwrap()
    }

    #[test]
    fn a_shop_time_is_exactly_the_shops_format() {
        assert_eq!(t("2026-11-26 11:27:09").to_string(), "2026-11-26 11:27:09");
        for bad in [
            "0000-00-00 00:00:00",
            "2026-11-26",
            "2026-11-26T11:27:09",
            "2026-13-01 00:00:00",
            "2026-02-29 00:00:00",
            "2026-04-31 00:00:00",
            "2026-11-26 24:00:00",
            "2026-11-26 11:60:00",
            "2026-11-26 11:27:60",
            "2026-11-26 11:27:0x",
            "+026-11-26 11:27:09",
            "2026-11-26 11:27:09 ",
        ] {
            assert_eq!(ShopTime::parse(bad), None, "{bad}");
        }
        assert!(ShopTime::parse("2024-02-29 23:59:59").is_some());
        assert!(t("2026-11-26 11:27:09") < t("2026-11-26 11:27:10"));
        assert!(t("2025-12-31 23:59:59") < t("2026-01-01 00:00:00"));
    }

    #[test]
    fn a_minute_before_crosses_hours_days_months_and_years() {
        let back = |s: &str| t(s).minus_minute().to_string();
        assert_eq!(back("2026-11-26 11:27:09"), "2026-11-26 11:26:09");
        assert_eq!(back("2026-11-26 11:00:30"), "2026-11-26 10:59:30");
        assert_eq!(back("2026-11-26 00:00:05"), "2026-11-25 23:59:05");
        assert_eq!(back("2026-12-01 00:00:00"), "2026-11-30 23:59:00");
        assert_eq!(back("2026-08-01 00:00:00"), "2026-07-31 23:59:00");
        assert_eq!(back("2026-01-01 00:00:59"), "2025-12-31 23:59:59");
        assert_eq!(back("2024-03-01 00:00:00"), "2024-02-29 23:59:00");
        assert_eq!(back("2026-03-01 00:00:00"), "2026-02-28 23:59:00");
        assert_eq!(back("2000-03-01 00:00:00"), "2000-02-29 23:59:00");
        assert_eq!(back("1900-03-01 00:00:00"), "1900-02-28 23:59:00");
        assert_eq!(back("2024-02-29 00:00:00"), "2024-02-28 23:59:00");
        assert_eq!(back("0001-01-01 00:00:00"), "0001-01-01 00:00:00");
        assert_eq!(
            t("2026-11-26 11:27:09").minus_days(2).to_string(),
            "2026-11-24 11:27:09"
        );
    }

    #[test]
    fn utc_is_the_calendar_moment_of_unix_seconds() {
        let at = |n: u64| ShopTime::utc(UnixSeconds::new(n)).to_string();
        assert_eq!(at(0), "1970-01-01 00:00:00");
        assert_eq!(at(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(at(1_709_251_199), "2024-02-29 23:59:59");
        assert_eq!(at(1_795_700_000), "2026-11-26 13:33:20");
    }

    #[test]
    fn fnv1a_gives_its_published_values() {
        assert_eq!(fnv1a(*b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(*b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(*b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn a_tally_counts_and_digests_sorted_ids() {
        let a = Tally::of(&[3, 17, 188_525]);
        assert_eq!(a.n, 3);
        assert_eq!(a.d, fnv1a(*b"3,17,188525,"));
        assert_ne!(Tally::of(&[3, 17, 188_526]).d, a.d);
        // "1,23," and "12,3," differ: every id ends with its comma.
        assert_ne!(Tally::of(&[1, 23]).d, Tally::of(&[12, 3]).d);
        assert_eq!(
            Tally::of(&[]),
            Tally {
                n: 0,
                d: fnv1a(*b"")
            }
        );
    }

    #[test]
    fn a_cursor_survives_writing_and_reading() {
        let mut c = Cursor::new(t("2026-11-26 11:27:09"));
        c.seconds
            .push(Second::new(t("2026-11-26 11:27:09"), Tally::of(&[5])));
        c.partial = Some(Partial::new(
            t("2026-11-26 11:27:10"),
            99,
            Tally::of(&[5, 99, 120]),
        ));
        c.line = Some(128_784);
        c.recheck = vec![149_335];
        c.complete_at = 1_795_700_000;
        let written = c.write().unwrap();
        assert!(
            written.as_str().contains(r#""mark":"2026-11-26 11:27:09""#),
            "{}",
            written.as_str()
        );
        assert_eq!(Cursor::read(&written).unwrap(), c);
    }

    #[test]
    fn the_largest_cursor_the_bounds_allow_still_fits() {
        let mark = t("2026-11-26 11:27:59");
        let mut c = Cursor::new(mark);
        let mut at = mark;
        for _ in 0..WINDOW_MAX {
            c.seconds.insert(
                0,
                Second::new(
                    at,
                    Tally {
                        n: u32::MAX,
                        d: u64::MAX,
                    },
                ),
            );
            at = ShopTime {
                second: at.second.saturating_sub(1),
                ..at
            };
        }
        c.partial = Some(Partial::new(
            mark,
            u64::MAX,
            Tally {
                n: u32::MAX,
                d: u64::MAX,
            },
        ));
        c.line = Some(u64::MAX);
        c.recheck = vec![u64::MAX; RECHECK_MAX];
        c.complete_at = u64::MAX;
        let written = c.write().unwrap();
        assert!(written.as_str().chars().count() <= 8_000);
        assert_eq!(Cursor::read(&written).unwrap(), c);
    }

    #[test]
    fn a_cursor_this_source_did_not_write_is_bad() {
        let good = Cursor::new(t("2026-11-26 11:27:09")).write().unwrap();
        let bad = |s: &str| Cursor::read(&SourceCursor::new(s).unwrap());
        assert!(Cursor::read(&good).is_ok());
        let text = good.as_str();
        for foreign in [
            "seq:4".to_string(),
            "{}".to_string(),
            text.replace(r#""v":1"#, r#""v":2"#),
            text.replace("prestashop", "memory"),
            text.replace("2026-11-26 11:27:09", "0000-00-00 00:00:00"),
            text.replace(r#""line":null"#, r#""line":null,"extra":1"#),
        ] {
            assert_eq!(bad(&foreign), Err(DatastoreError::BadCursor), "{foreign}");
        }
        // Seconds out of order, or after the mark.
        let mut c = Cursor::new(t("2026-11-26 11:27:09"));
        c.seconds = vec![
            Second::new(t("2026-11-26 11:27:09"), Tally::of(&[1])),
            Second::new(t("2026-11-26 11:27:08"), Tally::of(&[2])),
        ];
        assert_eq!(
            Cursor::read(&c.write().unwrap()),
            Err(DatastoreError::BadCursor)
        );
        c.seconds = vec![Second::new(t("2026-11-26 11:27:10"), Tally::of(&[1]))];
        assert_eq!(
            Cursor::read(&c.write().unwrap()),
            Err(DatastoreError::BadCursor)
        );
    }
}
