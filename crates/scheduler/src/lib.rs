//! Time slots: which "turn" of the wallpaper schedule it is.
//!
//! A slot is a pure function of the clock, so every machine computes the same
//! slot at the same moment (and the same image for it). Daily follows the
//! user's *local calendar date* (changes at local midnight; DST-safe because it
//! uses date arithmetic, never 24-hour durations). Hourly and Every 3h follow
//! UTC so everyone changes at the same instant.

use chrono::{DateTime, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Frequency {
    /// Manual only; the scheduler never changes the wallpaper.
    Off,
    Hourly,
    Every3h,
    #[default]
    Daily,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Slot {
    pub frequency: Frequency,
    /// Monotonic ordinal: days since 1970-01-01 (Daily) or whole UTC hours /
    /// 3-hour blocks since the Unix epoch.
    pub ordinal: i64,
}

impl Slot {
    /// The slot for `now`, given the user's local calendar date at `now`.
    /// Returns `None` for [`Frequency::Off`].
    pub fn compute(
        frequency: Frequency,
        now: DateTime<Utc>,
        local_date: NaiveDate,
    ) -> Option<Slot> {
        let ordinal = match frequency {
            Frequency::Off => return None,
            Frequency::Hourly => now.timestamp().div_euclid(3600),
            Frequency::Every3h => now.timestamp().div_euclid(10_800),
            Frequency::Daily => (local_date - epoch_date()).num_days(),
        };
        Some(Slot { frequency, ordinal })
    }

    /// The slot for the current moment on this machine.
    pub fn now(frequency: Frequency) -> Option<Slot> {
        let local = Local::now();
        Self::compute(frequency, local.with_timezone(&Utc), local.date_naive())
    }

    /// Stable string id, e.g. `d:2026-11-28`, `h:494712`, `3h:164904`.
    pub fn id(&self) -> String {
        match self.frequency {
            Frequency::Daily => format!(
                "d:{}",
                epoch_date() + chrono::Days::new(self.ordinal as u64)
            ),
            Frequency::Hourly => format!("h:{}", self.ordinal),
            Frequency::Every3h => format!("3h:{}", self.ordinal),
            Frequency::Off => "off".into(),
        }
    }

    /// For Daily slots, the calendar date this slot represents.
    pub fn date(&self) -> Option<NaiveDate> {
        (self.frequency == Frequency::Daily)
            .then(|| epoch_date() + chrono::Days::new(self.ordinal as u64))
    }
}

fn epoch_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(1970, 1, 1).expect("valid date")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Timelike};
    use chrono_tz::{America::New_York, Asia::Kolkata, Europe::London};

    fn daily_at<Tz: TimeZone>(t: DateTime<Tz>) -> Slot {
        Slot::compute(Frequency::Daily, t.with_timezone(&Utc), t.date_naive()).unwrap()
    }

    #[test]
    fn daily_id_is_the_local_date() {
        let t = New_York.with_ymd_and_hms(2026, 11, 28, 9, 0, 0).unwrap();
        assert_eq!(daily_at(t).id(), "d:2026-11-28");
        assert_eq!(daily_at(t).date(), NaiveDate::from_ymd_opt(2026, 11, 28));
    }

    #[test]
    fn daily_changes_exactly_at_local_midnight() {
        let before = New_York.with_ymd_and_hms(2026, 11, 28, 23, 59, 59).unwrap();
        let after = New_York.with_ymd_and_hms(2026, 11, 29, 0, 0, 0).unwrap();
        assert_eq!(daily_at(after).ordinal - daily_at(before).ordinal, 1);
    }

    #[test]
    fn dst_days_still_give_one_slot_per_date() {
        // Spring forward (23-hour day) and fall back (25-hour day).
        for (tz_day, next) in [
            (
                New_York.with_ymd_and_hms(2026, 3, 8, 0, 30, 0).unwrap(),
                New_York.with_ymd_and_hms(2026, 3, 9, 0, 30, 0).unwrap(),
            ),
            (
                New_York.with_ymd_and_hms(2026, 11, 1, 0, 30, 0).unwrap(),
                New_York.with_ymd_and_hms(2026, 11, 2, 0, 30, 0).unwrap(),
            ),
        ] {
            let late = tz_day.with_hour(23).unwrap();
            assert_eq!(daily_at(tz_day), daily_at(late), "same date, same slot");
            assert_eq!(daily_at(next).ordinal, daily_at(tz_day).ordinal + 1);
        }
        let london = London.with_ymd_and_hms(2026, 3, 29, 12, 0, 0).unwrap();
        assert_eq!(daily_at(london).id(), "d:2026-03-29");
    }

    #[test]
    fn same_date_label_means_same_slot_everywhere() {
        let ny = New_York.with_ymd_and_hms(2026, 11, 28, 8, 0, 0).unwrap();
        let ist = Kolkata.with_ymd_and_hms(2026, 11, 28, 20, 0, 0).unwrap();
        assert_eq!(daily_at(ny), daily_at(ist));
    }

    #[test]
    fn hourly_follows_utc_even_at_half_hour_offsets() {
        // 10:29 and 10:31 IST straddle a UTC hour boundary (04:59 / 05:01 UTC).
        let a = Kolkata.with_ymd_and_hms(2026, 11, 28, 10, 29, 0).unwrap();
        let b = Kolkata.with_ymd_and_hms(2026, 11, 28, 10, 31, 0).unwrap();
        let s = |t: DateTime<chrono_tz::Tz>| {
            Slot::compute(Frequency::Hourly, t.with_timezone(&Utc), t.date_naive()).unwrap()
        };
        assert_eq!(s(b).ordinal - s(a).ordinal, 1);
        assert!(s(a).id().starts_with("h:"));
    }

    #[test]
    fn every_3h_blocks() {
        let base = Utc.with_ymd_and_hms(2026, 11, 28, 0, 0, 0).unwrap();
        let s = |h: u32| {
            Slot::compute(
                Frequency::Every3h,
                base.with_hour(h).unwrap(),
                base.date_naive(),
            )
            .unwrap()
            .ordinal
        };
        assert_eq!(s(0), s(2));
        assert_eq!(s(3), s(0) + 1);
    }

    #[test]
    fn off_has_no_slot() {
        assert_eq!(
            Slot::compute(Frequency::Off, Utc::now(), Utc::now().date_naive()),
            None
        );
    }
}
