//! Touches per day, kept in `face-guard-stats.csv` next to the program: numbers only.
//! Raw sums are stored; rates are worked out when shown.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// A hold counts as a touch from here on. Fixed, so that turning the Delay knob
/// cannot make the numbers look better.
pub const MIN_TOUCH_S: f64 = 0.5;
/// Longest time one look can stand for; more means the computer slept.
const MAX_STEP_S: f64 = 2.0;
/// Days watched for less than this say too little to compare.
pub const MIN_WATCHED_S: f64 = 1800.0;
/// Days needed on each side of a comparison, and the most that are used.
const MIN_DAYS: usize = 3;
const MAX_DAYS: usize = 7;

const HEADER: &str = "date,alerts,zone,watched_s,touches,alarms,touching_s,whole_face";

/// Year, month, day.
pub type Date = (u16, u16, u16);

pub fn today() -> Date {
    let t = unsafe { GetLocalTime() };
    (t.wYear, t.wMonth, t.wDay)
}

pub fn path() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("face-guard-stats.csv"))
}

/// The sums of one day; there is one for each way of alerting and counting used that day.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Day {
    pub date: Date,
    pub alerts: bool,
    pub zone: f32,
    /// Seconds with a face in view.
    pub watched_s: f64,
    pub touches: u32,
    pub alarms: u32,
    pub touching_s: f64,
    /// Counted on the whole face, not just on eyes, nose and mouth.
    pub whole_face: bool,
}

impl Day {
    pub fn usable(&self) -> bool {
        self.watched_s >= MIN_WATCHED_S
    }

    pub fn per_hour(&self) -> f64 {
        self.touches as f64 * 3600.0 / self.watched_s.max(1.0)
    }

    fn parse(line: &str) -> Option<Day> {
        let mut f: Vec<&str> = line.split(',').collect();
        if f.len() == 7 {
            f.push("true"); // before 1.1 it was always the whole face
        }
        let [date, alerts, zone, watched, touches, alarms, touching, whole_face] = f[..] else { return None };
        let d: Vec<u16> = date.split('-').map(|n| n.parse().ok()).collect::<Option<_>>()?;
        let [y, m, d] = d[..] else { return None };
        Some(Day {
            date: (y, m, d),
            alerts: alerts.parse().ok()?,
            zone: zone.parse().ok()?,
            watched_s: watched.parse().ok()?,
            touches: touches.parse().ok()?,
            alarms: alarms.parse().ok()?,
            touching_s: touching.parse().ok()?,
            whole_face: whole_face.parse().ok()?,
        })
    }
}

/// Turns looks into sums.
#[derive(Default)]
pub struct Counter {
    last: Option<f64>,
    /// How much of the current touch has been added; `None` until it is long enough.
    added: Option<f64>,
}

impl Counter {
    /// `lasted` is the length of the touch going on. Returns seconds watched, touches begun
    /// and seconds touching since the last look.
    pub fn step(&mut self, now: f64, face: bool, lasted: Option<f64>) -> (f64, u32, f64) {
        let passed = self.last.map_or(0.0, |l| (now - l).clamp(0.0, MAX_STEP_S));
        self.last = Some(now);
        let watched = if face { passed } else { 0.0 };
        let (begun, touching) = match (lasted, self.added) {
            (None, _) => {
                self.added = None;
                (0, 0.0)
            }
            (Some(l), None) if l < MIN_TOUCH_S => (0, 0.0),
            (Some(l), None) => {
                self.added = Some(l);
                (1, l.min(MAX_STEP_S))
            }
            (Some(l), Some(before)) => {
                self.added = Some(l);
                (0, (l - before).clamp(0.0, MAX_STEP_S))
            }
        };
        (watched, begun, touching)
    }

    /// Nothing is being watched: the time until the next look does not count.
    /// Tells whether something was until now.
    pub fn stop(&mut self) -> bool {
        self.added = None;
        self.last.take().is_some()
    }
}

/// One side of a comparison.
#[derive(Debug, PartialEq)]
pub struct Side {
    pub days: usize,
    pub per_hour: f64,
    /// Seconds with a hand on the face, per hour watched.
    pub touching_per_hour: f64,
}

impl Side {
    fn of(days: &[&Day]) -> Side {
        let hours = days.iter().map(|d| d.watched_s).sum::<f64>() / 3600.0;
        Side {
            days: days.len(),
            per_hour: days.iter().map(|d| d.touches as f64).sum::<f64>() / hours,
            touching_per_hour: days.iter().map(|d| d.touching_s).sum::<f64>() / hours,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Trend {
    /// This many more days are needed.
    Collecting(usize),
    Known {
        before: Side,
        now: Side,
        /// `before` are days without alerts, not just the first ones.
        silent: bool,
        /// The face zone was not the same size on all these days.
        zone_changed: bool,
    },
}

#[derive(Default)]
pub struct Stats {
    /// In order of date.
    pub days: Vec<Day>,
    /// The last save failed.
    pub failed: bool,
    /// The file could be neither read nor set aside, so saving would destroy it.
    blocked: bool,
}

impl Stats {
    /// Read the file. One that cannot be understood is set aside, never overwritten.
    pub fn load(path: &Path) -> Stats {
        let days = match std::fs::read_to_string(path) {
            Ok(text) => text.lines().skip(1).map(Day::parse).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(vec![]),
            Err(_) => None,
        };
        match days {
            Some(days) => Stats { days, ..Stats::default() },
            None => {
                // Locked by another program: it may be fine, so leave it and record nothing.
                let blocked = std::fs::rename(path, path.with_extension("unreadable.csv")).is_err();
                Stats { days: vec![], failed: blocked, blocked }
            }
        }
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        anyhow::ensure!(!self.blocked, "{} could not be read", path.display());
        let mut text = format!("{HEADER}\n");
        for d in &self.days {
            let (y, m, day) = d.date;
            text += &format!(
                "{y:04}-{m:02}-{day:02},{},{:.3},{:.1},{},{},{:.1},{}\n",
                d.alerts, d.zone, d.watched_s, d.touches, d.alarms, d.touching_s, d.whole_face,
            );
        }
        // Written beside it and swapped in, so a power cut cannot leave half a file.
        let new = path.with_extension("tmp");
        let saved = std::fs::write(&new, text).and_then(|_| std::fs::rename(&new, path));
        self.failed = saved.is_err();
        saved.with_context(|| format!("cannot write {}", path.display()))
    }

    /// The sums of this day, to add to.
    pub fn day(&mut self, date: Date, alerts: bool, whole_face: bool, zone: f32) -> &mut Day {
        let same = |d: &Day| d.date == date && d.alerts == alerts && d.whole_face == whole_face;
        let i = self.days.iter().position(same).unwrap_or_else(|| {
            self.days.push(Day { date, alerts, whole_face, ..Day::default() });
            self.days.len() - 1
        });
        self.days[i].zone = zone;
        &mut self.days[i]
    }

    /// Touches and seconds watched on this date, with alerts or without.
    pub fn total(&self, date: Date) -> (u32, f64) {
        let of_date = self.days.iter().filter(|d| d.date == date);
        of_date.fold((0, 0.0), |(t, w), d| (t + d.touches, w + d.watched_s))
    }

    /// The days counted in one of the two ways; the other's cannot be compared with them.
    pub fn counted(&self, whole_face: bool) -> impl Iterator<Item = &Day> {
        self.days.iter().filter(move |d| d.whole_face == whole_face)
    }

    /// The latest days with alerts, against days without them, or else against the first days.
    pub fn trend(&self, whole_face: bool) -> Trend {
        let (alerted, silent): (Vec<&Day>, Vec<&Day>) =
            self.counted(whole_face).filter(|d| d.usable()).partition(|d| d.alerts);
        let is_silent = silent.len() >= MIN_DAYS;
        let needed = if is_silent { MIN_DAYS } else { 2 * MIN_DAYS };
        if alerted.len() < needed {
            return Trend::Collecting(needed - alerted.len());
        }
        let n = if is_silent { alerted.len() } else { alerted.len() / 2 }.min(MAX_DAYS);
        let before = if is_silent { &silent[silent.len().saturating_sub(MAX_DAYS)..] } else { &alerted[..n] };
        let now = &alerted[alerted.len() - n..];
        let zone_changed = before.iter().chain(now).any(|d| (d.zone - now[0].zone).abs() > 0.01);
        Trend::Known { before: Side::of(before), now: Side::of(now), silent: is_silent, zone_changed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u16, alerts: bool, touches: u32) -> Day {
        Day { date: (2026, 12, d), alerts, zone: 1.0, watched_s: 7200.0, touches, alarms: touches, touching_s: 90.0, whole_face: false }
    }

    #[test]
    fn a_touch_is_counted_once_and_sleep_is_not_watching() {
        let mut c = Counter::default();
        assert_eq!(c.step(0.0, true, Some(0.0)), (0.0, 0, 0.0));
        assert_eq!(c.step(0.25, true, Some(0.25)), (0.25, 0, 0.0)); // too short so far
        assert_eq!(c.step(0.75, true, Some(0.75)), (0.5, 1, 0.75));
        assert_eq!(c.step(1.0, true, Some(1.0)), (0.25, 0, 0.25));
        assert_eq!(c.step(1.5, false, None), (0.0, 0, 0.0)); // no face: not watched
        assert_eq!(c.step(9999.0, true, None), (MAX_STEP_S, 0, 0.0));
        c.stop();
        assert_eq!(c.step(20000.0, true, None), (0.0, 0, 0.0));
    }

    #[test]
    fn days_and_alert_modes_are_kept_apart() {
        let mut s = Stats::default();
        s.day((2026, 12, 31), true, false, 1.0).touches += 1;
        s.day((2026, 12, 31), false, false, 1.0).touches += 1;
        s.day((2027, 1, 1), true, false, 1.0).touches += 1;
        s.day((2027, 1, 1), true, false, 1.0).touches += 1;
        assert_eq!(s.days.iter().map(|d| d.touches).collect::<Vec<_>>(), [1, 1, 2]);
        assert_eq!(s.total((2026, 12, 31)).0, 2);
        s.day((2027, 1, 1), true, true, 1.0).touches += 1;
        assert_eq!((s.days.len(), s.counted(true).count()), (4, 1));
    }

    #[test]
    fn trend_prefers_silent_days_and_waits_for_enough() {
        let mut s = Stats { days: (1..=5).map(|d| day(d, true, 20)).collect(), ..Stats::default() };
        s.days.push(Day { watched_s: 60.0, ..day(6, true, 9) }); // too short to use
        assert_eq!(s.trend(false), Trend::Collecting(1));
        s.days.push(day(7, true, 5));
        let Trend::Known { before, now, silent, zone_changed } = s.trend(false) else { panic!() };
        assert_eq!((before.days, before.per_hour, now.per_hour, silent), (3, 10.0, 7.5, false));
        assert!(!zone_changed);
        s.days.extend((8..=10).map(|d| Day { zone: 0.8, ..day(d, false, 40) }));
        let Trend::Known { before, silent, zone_changed, .. } = s.trend(false) else { panic!() };
        assert_eq!((before.per_hour, silent, zone_changed), (20.0, true, true));
    }

    #[test]
    fn a_file_from_version_1_0_still_loads() {
        let d = Day::parse("2026-12-23,true,1.000,2503.6,20,10,40.1").unwrap();
        assert_eq!((d.touches, d.whole_face), (20, true));
    }

    #[test]
    fn a_locked_file_is_not_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = std::env::temp_dir().join(format!("face-guard-locked-{}.csv", std::process::id()));
        Stats { days: vec![day(1, true, 3)], ..Stats::default() }.save(&path).unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let mut s = Stats::load(&path);
        drop(lock);
        assert!(s.failed && s.save(&path).is_err());
        assert_eq!(Stats::load(&path).days.len(), 1);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn the_file_survives_a_round_trip_and_a_broken_one_is_kept() {
        let path = std::env::temp_dir().join(format!("face-guard-stats-{}.csv", std::process::id()));
        let aside = path.with_extension("unreadable.csv");
        let mut s = Stats { days: vec![day(1, true, 3), day(2, false, 4)], ..Stats::default() };
        s.save(&path).unwrap();
        assert_eq!(Stats::load(&path).days, s.days);
        std::fs::write(&path, "x\n2026-12-01,true,oops\n").unwrap();
        assert!(Stats::load(&path).days.is_empty());
        assert!(!path.exists() && aside.exists());
        std::fs::remove_file(aside).unwrap();
    }
}
