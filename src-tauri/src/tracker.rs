//! Screen time on this computer (plan 5, phase 3). Every 5 s the OS side ([`Os`], `tracker_win.rs` on Windows) reads
//! which program is in front (its exe file name and the product name from its version info) and how long since the last
//! key or mouse input. Never window titles, never what is on screen, never keystrokes: the OS trait has no way to ask.
//!
//! [`Tracker`] turns those samples into sessions and per-hour seconds, and is pure (tested with recorded samples):
//! - a sample shows the app in front; the time from one sample to the next counts for the app of the first;
//! - another app (or an ignored one) ends the session at that sample; no app at all (the lock screen, nothing in
//!   front) ends it at the last input;
//! - idle for [`IDLE_MS`] or more ends the session at the last input (sample time minus idle time);
//! - a gap between samples over [`GAP_MS`] (the PC slept) or a clock that went back ends it at the last input, no later
//!   than the last sample;
//! - its time splits at every UTC hour (`usage_hour` is per UTC hour) and at local midnight (today's total); the
//!   session itself stays one record, written when it ends;
//! - pausing ends the session at once and records nothing until the pause ends;
//! - a session seen by fewer than [`MIN_SAMPLES`] samples, or shorter than [`MIN_SESSION_MS`] in all, is dropped
//!   (alt-tab noise).
//!
//! A take hands out the open session's seconds so far too ([`Tracker::settle`]), so an empty take means everything up
//! to the last input is in the page's store.
//!
//! What it records waits in the [`Outbox`] until the page takes it ([`Tracker::take`]). This module writes nothing: the
//! outbox can be copied out ([`Outbox::saved`]) and back ([`Outbox::restore`]), and `tracking.rs` keeps that copy
//! encrypted for this Windows user (DPAPI), so what was recorded while signed out survives Quit and an update (issue
//! #28). Hour seconds are handed over as amounts to add to what the page's store already holds for that hour
//! (`usage_hour` is whole-record last-writer-wins, so a count that started again at 0 after a restart would otherwise
//! shrink the stored hour).
use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

pub const POLL_MS: u64 = 5_000;
pub const IDLE_MS: u64 = 120_000;
pub const GAP_MS: i64 = 30_000;
pub const MIN_SESSION_MS: i64 = 5_000;
pub const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 86_400_000;
/// At most this many sessions wait for the page; older ones go first (their hours stay counted).
pub const MAX_PENDING_SESSIONS: usize = 5_000;
/// What the person is told the tracker records (the permission screen says exactly this).
pub const NOTICE: &str = "My Digital Well Being notes which app is in front and for how long: the program's file name and its \
product name. It never records window titles, what is on your screen or what you type. \
What it notes stays on this computer unless you turn on sync. With sync on, it goes to your OneLifeStack account and is kept for 13 months; you can delete it all at any time.";

/// The app in front: `id` is the exe file name in lower case (`chrome.exe`), `name` its product name (`Google Chrome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub name: String,
}

impl App {
    pub fn new(id: &str, name: &str) -> Self {
        Self { id: id.to_ascii_lowercase(), name: name.to_string() }
    }
    /// A program whose name can't be read (an elevated one, say).
    pub fn unknown() -> Self {
        Self { id: "unknown".into(), name: "Unknown app".into() }
    }
}

/// One reading: when (epoch ms), the app in front (none: no window, or the lock screen), idle time in ms.
#[derive(Debug, Clone)]
pub struct Sample {
    pub at: i64,
    pub app: Option<App>,
    pub idle_ms: u64,
}

/// What the OS side gives. Windows: `tracker_win::Windows`.
pub trait Os: Send {
    fn now_ms(&self) -> i64;
    fn foreground(&mut self) -> Option<App>;
    fn idle_ms(&self) -> u64;
    /// local time minus UTC at `at`, in ms (+05:30 is 19 800 000)
    fn local_offset_ms(&self, at: i64) -> i64;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub app_id: String,
    pub start: i64,
    pub end: i64,
}

/// Seconds to add to `usage_hour` (`deviceId` is the page's: it knows this device's id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HourSeconds {
    pub app_id: String,
    pub hour_start: i64,
    pub seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppName {
    pub app_id: String,
    pub name: String,
}

/// What the page takes: hand it back with `ack` once it is in the store, or it comes again in the next batch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Batch {
    pub id: u64,
    pub hours: Vec<HourSeconds>,
    pub sessions: Vec<Session>,
    pub apps: Vec<AppName>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.hours.is_empty() && self.sessions.is_empty() && self.apps.is_empty()
    }
}

/// A copy of an [`Outbox`] to keep across a restart ([`Outbox::saved`], [`Outbox::restore`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub version: u32,
    /// (app, UTC hour, ms)
    pub hours: Vec<(String, i64, i64)>,
    pub sessions: Vec<Session>,
    pub apps: Vec<AppName>,
    pub in_flight: Option<Batch>,
    pub next_id: u64,
}

impl Saved {
    pub const VERSION: u32 = 1;
}

/// Recorded, not yet in the page's store.
#[derive(Debug, Default)]
pub struct Outbox {
    /// (app, UTC hour) -> ms
    hours: BTreeMap<(String, i64), i64>,
    sessions: Vec<Session>,
    apps: BTreeMap<String, String>,
    /// handed out, waiting for the page's ack
    in_flight: Option<Batch>,
    next_id: u64,
    /// how many takes the page made (the nudge stops after a few with none, tracking::Nudger)
    takes: u64,
}

impl Outbox {
    /// Time in front, [start, end) within one UTC hour: added to that hour.
    fn add_time(&mut self, app_id: &str, start: i64, end: i64) {
        *self.hours.entry((app_id.to_string(), utc_hour(start))).or_default() += end - start;
    }

    /// Tests: a whole session inside one hour, its time and its record.
    #[cfg(test)]
    fn add(&mut self, s: Session) {
        self.add_time(&s.app_id, s.start, s.end);
        self.add_session(s);
    }

    /// A session that ended (its time went in with [`Outbox::add_time`]).
    fn add_session(&mut self, s: Session) {
        self.sessions.push(s);
        if self.sessions.len() > MAX_PENDING_SESSIONS {
            let over = self.sessions.len() - MAX_PENDING_SESSIONS;
            self.sessions.drain(..over);
        }
    }

    /// Batch ids from `start` on (the clock at start, so no id of an earlier run comes again).
    pub fn starting_at(start: i64) -> Self {
        Self { next_id: start.max(0) as u64, ..Self::default() }
    }

    /// Acks the batch `ack` (if it is the one out) and hands out the next. A batch out and not acked is handed out
    /// again unchanged, same id (the page applies an id at most once: hours are amounts to add). Whole seconds only:
    /// the rest of an hour's ms waits for more.
    pub fn take(&mut self, ack: Option<u64>) -> Batch {
        self.takes += 1;
        if let Some(b) = &self.in_flight {
            if ack != Some(b.id) {
                return b.clone();
            }
            self.in_flight = None;
        }
        self.next_id += 1;
        let mut hours = Vec::new();
        for ((app, hour), ms) in self.hours.iter_mut() {
            let whole = *ms / 1000;
            if whole > 0 {
                hours.push(HourSeconds { app_id: app.clone(), hour_start: *hour, seconds: whole as u64 });
                *ms -= whole * 1000;
            }
        }
        self.hours.retain(|_, ms| *ms > 0);
        let b = Batch {
            id: self.next_id,
            hours,
            sessions: std::mem::take(&mut self.sessions),
            apps: std::mem::take(&mut self.apps).into_iter().map(|(app_id, name)| AppName { app_id, name }).collect(),
        };
        if !b.is_empty() {
            self.in_flight = Some(b.clone());
        }
        b
    }

    pub fn takes(&self) -> u64 {
        self.takes
    }

    /// Everything that waits, for keeping across a restart: the hours' ms (the parts under a second too), the sessions,
    /// the app names, and the batch out with its id (a batch the page stored but hadn't acked comes again under the same
    /// id, so it is not added twice).
    pub fn saved(&self) -> Saved {
        Saved {
            version: Saved::VERSION,
            hours: self.hours.iter().map(|((app, hour), ms)| (app.clone(), *hour, *ms)).collect(),
            sessions: self.sessions.clone(),
            apps: self.apps.iter().map(|(app_id, name)| AppName { app_id: app_id.clone(), name: name.clone() }).collect(),
            in_flight: self.in_flight.clone(),
            next_id: self.next_id,
        }
    }

    /// An outbox from a kept copy, its next batch ids from `start` on (the clock now) or after the copy's last one,
    /// whichever is later. A copy of another version starts empty.
    pub fn restore(s: Saved, start: i64) -> Self {
        let mut o = Self::starting_at(start);
        if s.version != Saved::VERSION {
            return o;
        }
        o.next_id = o.next_id.max(s.next_id).max(s.in_flight.as_ref().map_or(0, |b| b.id));
        for (app, hour, ms) in s.hours {
            if ms > 0 {
                *o.hours.entry((app, hour)).or_default() += ms;
            }
        }
        for session in s.sessions {
            o.add_session(session);
        }
        o.apps = s.apps.into_iter().map(|a| (a.app_id, a.name)).collect();
        o.in_flight = s.in_flight.filter(|b| !b.is_empty());
        o
    }

    /// Nothing at all waits (not even part of a second): there is nothing to keep.
    pub fn is_empty(&self) -> bool {
        self.in_flight.is_none() && self.sessions.is_empty() && self.hours.is_empty() && self.apps.is_empty()
    }

    pub fn waiting(&self) -> bool {
        self.in_flight.is_some() || !self.sessions.is_empty() || self.hours.values().any(|ms| *ms >= 1000) || !self.apps.is_empty()
    }
}

pub fn utc_hour(t: i64) -> i64 {
    t.div_euclid(HOUR_MS) * HOUR_MS
}

/// The local day `t` falls in (days since the epoch, local time).
pub fn local_day(t: i64, offset: i64) -> i64 {
    (t + offset).div_euclid(DAY_MS)
}

/// The next instant after `t` where a session splits: the next UTC hour or the next local midnight, whichever is first.
pub fn next_boundary(t: i64, offset: i64) -> i64 {
    let hour = utc_hour(t) + HOUR_MS;
    let midnight = (local_day(t, offset) + 1) * DAY_MS - offset;
    hour.min(midnight)
}

/// Local time minus UTC (ms) at an instant: a fixed offset (`19_800_000`), or this computer's time zone as a function
/// (`&|t| ...`), so each piece of time counts with the offset in force at that piece, not at the sample that records it
/// (a DST change while the PC slept, PR #8 follow-up 7).
pub trait Offset: Copy {
    fn at(&self, t: i64) -> i64;
}
impl Offset for i64 {
    fn at(&self, _: i64) -> i64 {
        *self
    }
}
impl<F: Fn(i64) -> i64> Offset for &F {
    fn at(&self, t: i64) -> i64 {
        (*self)(t)
    }
}

#[derive(Debug, Clone)]
struct Open {
    app: App,
    start: i64,
    /// pieces before this are recorded already
    recorded_to: i64,
    /// the last sample that saw it in front
    last: i64,
    /// how many samples saw it in front
    samples: u32,
    /// the last key or mouse input while it was in front (sample time minus idle time)
    last_input: i64,
}

/// Once a minute: when the loop settles the open session (so a crash loses at most a minute of it).
#[derive(Debug, Default)]
pub struct MinuteFlush {
    last: Option<i64>,
}

impl MinuteFlush {
    pub fn due(&mut self, now: i64) -> bool {
        if self.last.is_some_and(|l| now >= l && now - l < 60_000) {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// A session seen by fewer samples than this is alt-tab noise and is dropped, whatever its length by the clock (one
/// sample, then another app at the next, is 5 s "long").
pub const MIN_SAMPLES: u32 = 2;

pub struct Tracker {
    open: Option<Open>,
    last_at: Option<i64>,
    paused_until: Option<i64>,
    ignored: HashSet<String>,
    /// apps seen this run (for the "Apps to ignore" list): id -> name
    seen: BTreeMap<String, String>,
    pub outbox: Outbox,
    /// (local day, ms recorded that day)
    today: (i64, i64),
    /// the app is quitting: nothing more is recorded
    quit: bool,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            open: None,
            last_at: None,
            paused_until: None,
            ignored: HashSet::new(),
            seen: BTreeMap::new(),
            outbox: Outbox::default(),
            today: (i64::MIN, 0),
            quit: false,
        }
    }

    /// Quit or Windows shutting down: the open session ends now (into the outbox, for the page's last take), and
    /// nothing is recorded after this.
    pub fn quit(&mut self, now: i64, offset: impl Offset) {
        self.close(now, offset);
        self.quit = true;
    }

    /// Counts [start, end) for `app`: its hours (split at every UTC hour) and today's total (split at local midnight).
    /// No session record: that is written once, when the session ends ([`Tracker::close`]).
    fn record(&mut self, app: &App, start: i64, end: i64, offset: impl Offset) {
        let mut s = start;
        while s < end {
            let off = offset.at(s);
            let e = next_boundary(s, off).min(end);
            self.outbox.add_time(&app.id, s, e);
            let day = local_day(s, off);
            if day > self.today.0 {
                self.today = (day, 0);
            }
            if day == self.today.0 {
                self.today.1 += e - s;
            }
            s = e;
        }
        self.outbox.apps.entry(app.id.clone()).or_insert_with(|| app.name.clone());
    }

    /// Ends the open session at `end` (never before its start, never after its last sample).
    fn close(&mut self, end: i64, offset: impl Offset) {
        let Some(o) = self.open.take() else { return };
        let end = end.clamp(o.start, o.last);
        // nothing recorded yet and seen by one sample only, or too short in all: alt-tab noise
        if o.recorded_to == o.start && (o.samples < MIN_SAMPLES || end - o.start < MIN_SESSION_MS) {
            return;
        }
        if end > o.recorded_to {
            self.record(&o.app, o.recorded_to, end, offset);
        }
        // one record for the whole session: an hour or a midnight inside it is a continuation (PR #8 follow-up 5)
        let end = end.max(o.recorded_to);
        if end > o.start {
            self.outbox.add_session(Session { app_id: o.app.id.clone(), start: o.start, end });
        }
    }

    pub fn is_paused(&self, now: i64) -> bool {
        self.paused_until.is_some_and(|u| now < u)
    }

    pub fn paused_until(&self) -> Option<i64> {
        self.paused_until
    }

    /// Pause until `until`: the session in front ends now.
    pub fn pause(&mut self, now: i64, until: i64, offset: impl Offset) {
        self.close(now, offset);
        self.paused_until = Some(until);
    }

    pub fn resume(&mut self) {
        self.paused_until = None;
    }

    pub fn ignored(&self) -> Vec<String> {
        let mut v: Vec<String> = self.ignored.iter().cloned().collect();
        v.sort();
        v
    }

    /// The apps to ignore (exe file names); one in front now stops counting now.
    pub fn set_ignored(&mut self, ids: &[String], now: i64, offset: impl Offset) {
        self.ignored = ids.iter().map(|i| i.trim().to_ascii_lowercase()).filter(|i| !i.is_empty()).collect();
        if self.open.as_ref().is_some_and(|o| self.ignored.contains(&o.app.id)) {
            self.close(now, offset);
        }
    }

    /// Apps seen in front this run, by name.
    pub fn seen(&self) -> Vec<AppName> {
        let mut v: Vec<AppName> = self.seen.iter().map(|(app_id, name)| AppName { app_id: app_id.clone(), name: name.clone() }).collect();
        v.sort_by_key(|a| a.name.to_lowercase());
        v
    }

    /// One reading. `offset`: local time minus UTC (ms), fixed or as this computer's time zone.
    pub fn sample(&mut self, s: &Sample, offset: impl Offset) {
        if self.quit {
            return;
        }
        // the PC slept (or the clock jumped): what was open ends at its last input (no later than its last sample), and
        // this one starts afresh
        if let Some(prev) = self.last_at {
            if s.at - prev > GAP_MS || s.at < prev {
                let end = self.open.as_ref().map(|o| o.last.min(o.last_input)).unwrap_or(prev);
                self.close(end, offset);
            }
        }
        self.last_at = Some(s.at);
        if let Some(u) = self.paused_until {
            if s.at >= u {
                self.paused_until = None;
            }
        }
        if let Some(a) = &s.app {
            self.seen.entry(a.id.clone()).or_insert_with(|| a.name.clone());
        }
        let front = s.app.as_ref().filter(|a| !self.ignored.contains(&a.id) && !self.is_paused(s.at));
        let idle = s.idle_ms >= IDLE_MS;
        if idle {
            // the last input was idle_ms ago: the session ended there
            self.close(s.at - s.idle_ms as i64, offset);
            return;
        }
        match (&mut self.open, front) {
            (Some(o), Some(a)) if o.app.id == a.id => {
                o.last = s.at;
                o.samples += 1;
                // what lies before the last input is settled: record whole pieces up to it, so a long session shows
                // up hour by hour (an idle stop can only cut it back to the last input)
                let last_input = s.at - s.idle_ms as i64;
                o.last_input = o.last_input.max(last_input);
                let (app, from) = (o.app.clone(), o.recorded_to);
                let mut upto = from;
                while next_boundary(upto, offset.at(upto)) <= last_input {
                    upto = next_boundary(upto, offset.at(upto));
                }
                if upto > from {
                    o.recorded_to = upto;
                    self.record(&app, from, upto, offset);
                }
            }
            _ => {
                // another app: what was open was in front until this sample, and ends now. No app at all (the lock
                // screen, nothing in front): it ends at the last input instead (review focus 1)
                let nothing_in_front = s.app.is_none();
                let mut end = s.at;
                if let Some(o) = &mut self.open {
                    o.last = o.last.max(s.at);
                    if nothing_in_front {
                        o.last_input = o.last_input.max(s.at - s.idle_ms as i64);
                        end = o.last_input;
                    }
                }
                self.close(end, offset);
                if let Some(a) = front {
                    self.open = Some(Open { app: a.clone(), start: s.at, recorded_to: s.at, last: s.at, samples: 1, last_input: s.at - s.idle_ms as i64 });
                }
            }
        }
    }

    /// Recorded today (local day of `now`) plus the open session's part since its last record.
    pub fn today_ms(&self, now: i64, offset: impl Offset) -> i64 {
        let off = offset.at(now);
        let day = local_day(now, off);
        let mut ms = if self.today.0 == day { self.today.1 } else { 0 };
        if let Some(o) = &self.open {
            let from = o.recorded_to.max(day * DAY_MS - off);
            if o.last > from {
                ms += o.last - from;
            }
        }
        ms
    }

    /// Counts the open session's time so far, up to its last input, as hour seconds (they add up), and leaves its
    /// session record for its end. Not for a session seen by one sample yet (it may be alt-tab noise). What lies after
    /// the last input isn't settled: an idle stop could still cut it off.
    pub fn settle(&mut self, offset: impl Offset) {
        let Some(o) = &mut self.open else { return };
        if o.samples < MIN_SAMPLES {
            return;
        }
        let upto = o.last.min(o.last_input);
        if upto > o.recorded_to {
            let (app, from) = (o.app.clone(), o.recorded_to);
            o.recorded_to = upto;
            self.record(&app, from, upto, offset);
        }
    }

    /// What the page takes: everything recorded up to now, the open session's seconds so far included (the page marks
    /// its usage as complete up to an empty take: onelifestack-app `desktopIntake.ts`).
    pub fn take(&mut self, ack: Option<u64>, offset: impl Offset) -> Batch {
        self.settle(offset);
        self.outbox.take(ack)
    }
}

/// "Today: 2 h 14 min", "Today: 45 min".
pub fn today_label(ms: i64) -> String {
    let min = ms.max(0) / 60_000;
    if min >= 60 {
        format!("Today: {} h {} min", min / 60, min % 60)
    } else {
        format!("Today: {min} min")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// +05:30 (India): local midnight falls at 18:30 UTC, half way through a UTC hour
    const IST: i64 = 19_800_000;
    /// 2026-12-01T00:00:00Z
    const DAY0: i64 = 1_796_083_200_000;
    const MIN: i64 = 60_000;
    const SEC: i64 = 1_000;

    fn app(id: &str) -> Option<App> {
        Some(App::new(id, &format!("{id} product")))
    }

    /// Samples every 5 s from `from` (inclusive) to `to` (exclusive), each with `what` in front and `idle` ms idle.
    fn run(t: &mut Tracker, from: i64, to: i64, what: Option<App>, idle: impl Fn(i64) -> u64) {
        let mut at = from;
        while at < to {
            t.sample(&Sample { at, app: what.clone(), idle_ms: idle(at) }, IST);
            at += 5 * SEC;
        }
    }
    fn busy(_: i64) -> u64 {
        1_000
    }
    fn sessions(b: &Batch) -> Vec<(String, i64, i64)> {
        b.sessions.iter().map(|s| (s.app_id.clone(), s.start - DAY0, s.end - DAY0)).collect()
    }
    fn hours(b: &Batch) -> Vec<(String, i64, u64)> {
        b.hours.iter().map(|h| (h.app_id.clone(), h.hour_start - DAY0, h.seconds)).collect()
    }

    #[test]
    fn switching_apps_ends_one_session_and_starts_the_next() {
        let mut t = Tracker::new();
        let s = DAY0 + 9 * 60 * MIN; // 09:00Z
        run(&mut t, s, s + 2 * MIN, app("code.exe"), busy);
        run(&mut t, s + 2 * MIN, s + 5 * MIN, app("chrome.exe"), busy);
        t.sample(&Sample { at: s + 5 * MIN, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert_eq!(
            sessions(&b),
            vec![("code.exe".into(), 9 * 60 * MIN, 9 * 60 * MIN + 2 * MIN), ("chrome.exe".into(), 9 * 60 * MIN + 2 * MIN, 9 * 60 * MIN + 5 * MIN)]
        );
        assert_eq!(hours(&b), vec![("chrome.exe".into(), 9 * 60 * MIN, 180), ("code.exe".into(), 9 * 60 * MIN, 120)]);
        assert_eq!(b.apps, vec![AppName { app_id: "chrome.exe".into(), name: "chrome.exe product".into() }, AppName { app_id: "code.exe".into(), name: "code.exe product".into() }]);
    }

    #[test]
    fn two_minutes_idle_ends_the_session_at_the_last_input() {
        let mut t = Tracker::new();
        let s = DAY0 + 10 * 60 * MIN;
        // input until 10:03, then nothing: idle grows from the last input
        let last_input = s + 3 * MIN;
        run(&mut t, s, s + 6 * MIN, app("word.exe"), |at| if at <= last_input { 1_000 } else { (at - last_input) as u64 });
        // back at 10:06 with input
        run(&mut t, s + 6 * MIN, s + 7 * MIN, app("word.exe"), busy);
        t.sample(&Sample { at: s + 7 * MIN, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert_eq!(sessions(&b), vec![("word.exe".into(), 10 * 60 * MIN, 10 * 60 * MIN + 3 * MIN), ("word.exe".into(), 10 * 60 * MIN + 6 * MIN, 10 * 60 * MIN + 7 * MIN)]);
        assert_eq!(hours(&b), vec![("word.exe".into(), 10 * 60 * MIN, 240)]);
    }

    #[test]
    fn idle_under_two_minutes_keeps_counting() {
        let mut t = Tracker::new();
        let s = DAY0 + 10 * 60 * MIN;
        run(&mut t, s, s + 4 * MIN, app("vlc.exe"), |at| ((at - s) % (110 * SEC)) as u64);
        t.sample(&Sample { at: s + 4 * MIN, app: None, idle_ms: 0 }, IST);
        assert_eq!(sessions(&t.take(None, IST)), vec![("vlc.exe".into(), 10 * 60 * MIN, 10 * 60 * MIN + 4 * MIN)]);
    }

    #[test]
    fn a_session_over_a_utc_hour_splits_its_hours_there_and_stays_one_session() {
        // PR #8 follow-up 5: the hour split is a continuation, not a second session record
        let mut t = Tracker::new();
        let s = DAY0 + 11 * 60 * MIN + 50 * MIN; // 11:50Z
        run(&mut t, s, s + 20 * MIN, app("excel.exe"), busy);
        t.sample(&Sample { at: s + 20 * MIN, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert_eq!(sessions(&b), vec![("excel.exe".into(), s - DAY0, s - DAY0 + 20 * MIN)]);
        assert_eq!(hours(&b), vec![("excel.exe".into(), 11 * 60 * MIN, 600), ("excel.exe".into(), 12 * 60 * MIN, 600)]);
    }

    #[test]
    fn local_midnight_splits_a_session_inside_a_utc_hour() {
        // 18:20Z to 18:40Z is 23:50 to 00:10 in +05:30: split at 18:30Z (midnight there), and both halves are in the
        // 18:00Z hour
        let mut t = Tracker::new();
        let s = DAY0 + 18 * 60 * MIN + 20 * MIN;
        run(&mut t, s, s + 20 * MIN, app("game.exe"), busy);
        // today's total just after midnight counts only the new day
        assert_eq!(t.today_ms(s + 20 * MIN - 5 * SEC, IST), 10 * MIN - 5 * SEC);
        t.sample(&Sample { at: s + 20 * MIN, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        let midnight = 18 * 60 * MIN + 30 * MIN;
        // one session record (follow-up 5); the day split shows in today's total above
        assert_eq!(sessions(&b), vec![("game.exe".into(), s - DAY0, s - DAY0 + 20 * MIN)]);
        assert_eq!(hours(&b), vec![("game.exe".into(), 18 * 60 * MIN, 1200)]);
        assert_eq!(local_day(DAY0 + midnight - 1, IST) + 1, local_day(DAY0 + midnight, IST));
    }

    #[test]
    fn sleep_ends_the_session_before_the_wake() {
        let mut t = Tracker::new();
        let s = DAY0 + 13 * 60 * MIN;
        // last sample 13:02:55, which read 1 s idle: the last input was at 13:02:54
        run(&mut t, s, s + 3 * MIN, app("teams.exe"), busy);
        // the PC slept; it wakes at 14:10 with the same app in front and input at once
        let wake = s + 70 * MIN;
        run(&mut t, wake, wake + MIN, app("teams.exe"), |_| 0);
        t.sample(&Sample { at: wake + MIN, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert_eq!(sessions(&b), vec![("teams.exe".into(), 13 * 60 * MIN, 13 * 60 * MIN + 3 * MIN - 6 * SEC), ("teams.exe".into(), wake - DAY0, wake - DAY0 + MIN)]);
        // nothing counted for the sleep
        assert_eq!(hours(&b), vec![("teams.exe".into(), 13 * 60 * MIN, 174), ("teams.exe".into(), 14 * 60 * MIN, 60)]);
    }

    #[test]
    fn sleep_and_lock_end_the_session_at_the_last_input() {
        // PR #8 follow-up 6 (review focus 1): input stops at 13:02:00; samples go on with idle growing until 13:02:55;
        // the PC sleeps. The session ends at 13:02:00, not at the last sample
        let mut t = Tracker::new();
        let s = DAY0 + 13 * 60 * MIN;
        let last_input = s + 2 * MIN;
        let idle = move |at: i64| if at <= last_input { 1_000 } else { (at - last_input) as u64 };
        run(&mut t, s, s + 3 * MIN, app("teams.exe"), idle);
        t.sample(&Sample { at: s + 70 * MIN, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert_eq!(sessions(&b), vec![("teams.exe".into(), 13 * 60 * MIN, 13 * 60 * MIN + 2 * MIN)]);
        assert_eq!(hours(&b), vec![("teams.exe".into(), 13 * 60 * MIN, 120)]);
        // the lock screen (no app in front) at 14:01:05, input last at 14:00:30
        let s = DAY0 + 14 * 60 * MIN;
        let last_input = s + 30 * SEC;
        run(&mut t, s, s + MIN + 5 * SEC, app("word.exe"), move |at| if at <= last_input { 0 } else { (at - last_input) as u64 });
        t.sample(&Sample { at: s + MIN + 5 * SEC, app: None, idle_ms: 35_000 }, IST);
        assert_eq!(sessions(&t.take(Some(b.id), IST)), vec![("word.exe".into(), 14 * 60 * MIN, 14 * 60 * MIN + 30 * SEC)]);
    }

    #[test]
    fn each_piece_counts_for_the_day_of_its_own_utc_offset() {
        // PR #8 follow-up 7 (DST): +05:30 until 19:00Z, +04:30 after. A session 18:20Z-18:40Z (23:50-00:10 local, so
        // its last 10 min are the new day) ends when the PC wakes at 20:00Z, in the +04:30 time. Its last piece is
        // counted then: under the wake's offset it would be 23:00-23:10 of the old day
        let change = DAY0 + 19 * 60 * MIN;
        let zone = |t: i64| if t < change { IST } else { IST - 60 * MIN };
        let mut t = Tracker::new();
        let s = DAY0 + 18 * 60 * MIN + 20 * MIN;
        let mut at = s;
        while at < s + 20 * MIN {
            t.sample(&Sample { at, app: app("game.exe"), idle_ms: 0 }, &zone);
            at += 5 * SEC;
        }
        let wake = DAY0 + 20 * 60 * MIN;
        t.sample(&Sample { at: wake, app: None, idle_ms: 0 }, &zone);
        // 20:00Z is 00:30 of the new day in +04:30: today holds the 10 min after midnight (18:30Z-18:39:55Z)
        assert_eq!(t.today_ms(wake, &zone), 10 * MIN - 5 * SEC);
    }

    #[test]
    fn a_clock_that_goes_back_ends_the_session_and_never_counts_negative_time() {
        let mut t = Tracker::new();
        let s = DAY0 + 15 * 60 * MIN;
        run(&mut t, s, s + MIN, app("a.exe"), busy);
        run(&mut t, s - 10 * MIN, s - 9 * MIN, app("a.exe"), busy);
        t.sample(&Sample { at: s - 9 * MIN, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert!(b.sessions.iter().all(|x| x.end > x.start));
        assert_eq!(b.sessions.len(), 2);
    }

    #[test]
    fn an_ignored_app_is_not_recorded_and_stops_one_in_front() {
        let mut t = Tracker::new();
        let s = DAY0 + 16 * 60 * MIN;
        t.set_ignored(&["Steam.exe".into()], s, IST);
        run(&mut t, s, s + 2 * MIN, app("steam.exe"), busy);
        run(&mut t, s + 2 * MIN, s + 4 * MIN, app("notepad.exe"), busy);
        // ignoring the app in front ends its session now
        t.set_ignored(&["steam.exe".into(), "notepad.exe".into()], s + 4 * MIN, IST);
        run(&mut t, s + 4 * MIN, s + 5 * MIN, app("notepad.exe"), busy);
        let b = t.take(None, IST);
        assert_eq!(sessions(&b), vec![("notepad.exe".into(), 16 * 60 * MIN + 2 * MIN, 16 * 60 * MIN + 4 * MIN - 5 * SEC)]);
        assert!(!b.apps.iter().any(|a| a.app_id == "steam.exe"), "an ignored app's name went to the store");
        assert!(t.seen().iter().any(|a| a.app_id == "steam.exe"), "it is still listed to un-ignore");
    }

    #[test]
    fn a_paused_hour_records_nothing_and_ends_by_itself() {
        let mut t = Tracker::new();
        let s = DAY0 + 6 * 60 * MIN;
        run(&mut t, s, s + 10 * MIN, app("chrome.exe"), busy);
        t.pause(s + 10 * MIN, s + 70 * MIN, IST);
        assert!(t.is_paused(s + 69 * MIN));
        run(&mut t, s + 10 * MIN, s + 80 * MIN, app("chrome.exe"), busy);
        assert!(!t.is_paused(s + 80 * MIN), "the hour is over");
        t.sample(&Sample { at: s + 80 * MIN, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert_eq!(sessions(&b), vec![("chrome.exe".into(), 6 * 60 * MIN, 6 * 60 * MIN + 10 * MIN - 5 * SEC), ("chrome.exe".into(), 7 * 60 * MIN + 10 * MIN, 7 * 60 * MIN + 20 * MIN)]);
        // resume early
        t.pause(s + 90 * MIN, s + 150 * MIN, IST);
        t.resume();
        assert!(!t.is_paused(s + 91 * MIN));
    }

    #[test]
    fn fast_switching_makes_no_noise_sessions() {
        // PR #8 follow-up 4 (review focus 2): alt-tab every second, so each 5 s sample sees another app. Every one of
        // those sessions is seen by a single sample (5 s long by the clock, so a length rule alone keeps them all):
        // none is kept, and no time is counted for them
        let mut t = Tracker::new();
        let s = DAY0 + 8 * 60 * MIN;
        for i in 0..60 {
            let a = if i % 2 == 0 { "a.exe" } else { "b.exe" };
            t.sample(&Sample { at: s + i * 5 * SEC, app: app(a), idle_ms: 0 }, IST);
        }
        t.sample(&Sample { at: s + 300 * SEC, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert_eq!(sessions(&b), vec![], "single-sample sessions were kept");
        assert_eq!(hours(&b), vec![]);
        // an app seen by two samples in a row is a session (10 s here: in front at both, gone at the third)
        let mut t = Tracker::new();
        t.sample(&Sample { at: s, app: app("a.exe"), idle_ms: 0 }, IST);
        t.sample(&Sample { at: s + 5 * SEC, app: app("a.exe"), idle_ms: 0 }, IST);
        t.sample(&Sample { at: s + 10 * SEC, app: app("b.exe"), idle_ms: 0 }, IST);
        t.sample(&Sample { at: s + 15 * SEC, app: None, idle_ms: 0 }, IST);
        let b = t.take(None, IST);
        assert_eq!(sessions(&b), vec![("a.exe".into(), 8 * 60 * MIN, 8 * 60 * MIN + 10 * SEC)]);
        assert_eq!(hours(&b), vec![("a.exe".into(), 8 * 60 * MIN, 10)]);
        // a blip shorter than 5 s (switched away within one sample, then idle) is dropped
        let mut t = Tracker::new();
        t.sample(&Sample { at: s, app: app("blip.exe"), idle_ms: 0 }, IST);
        t.sample(&Sample { at: s + 5 * SEC, app: app("blip.exe"), idle_ms: 125_000 }, IST);
        assert!(t.take(None, IST).is_empty());
    }

    #[test]
    fn a_long_session_shows_up_hour_by_hour() {
        let mut t = Tracker::new();
        let s = DAY0 + 9 * 60 * MIN;
        run(&mut t, s, s + 61 * MIN, app("code.exe"), busy);
        // still open: its seconds up to the last input (10:00:54) are out, the session record waits for its end
        let b = t.take(None, IST);
        assert_eq!(hours(&b), vec![("code.exe".into(), 9 * 60 * MIN, 3600), ("code.exe".into(), 10 * 60 * MIN, 54)]);
        assert_eq!(sessions(&b), vec![]);
        // it ends: one record, start to end, and only the seconds not handed out before
        t.sample(&Sample { at: s + 61 * MIN, app: None, idle_ms: 0 }, IST);
        let b2 = t.take(Some(b.id), IST);
        assert_eq!(sessions(&b2), vec![("code.exe".into(), 9 * 60 * MIN, 10 * 60 * MIN + MIN)]);
        assert_eq!(hours(&b2), vec![("code.exe".into(), 10 * 60 * MIN, 6)]);
    }

    #[test]
    fn a_take_hands_out_the_open_sessions_seconds_so_far_and_the_close_only_the_rest() {
        // onelifestack-app #767 follow-up: the page sets usageUntil at an empty take, so a take must hold everything up
        // to now: the open session's seconds up to its last input go out as hour seconds (they add up); its session
        // record waits for the close, which then adds only what came after
        let mut t = Tracker::new();
        let s = DAY0 + 9 * 60 * MIN + 10 * MIN; // 09:10Z
        run(&mut t, s, s + 20 * MIN + 5 * SEC, app("code.exe"), |_| 0);
        let first = t.take(None, IST);
        assert_eq!(hours(&first), vec![("code.exe".into(), 9 * 60 * MIN, 1200)]);
        assert_eq!(sessions(&first), vec![], "the session record waits for its end");
        // nothing new since: the next take is empty
        assert!(t.take(Some(first.id), IST).is_empty());
        run(&mut t, s + 20 * MIN + 5 * SEC, s + 25 * MIN, app("code.exe"), |_| 0);
        t.sample(&Sample { at: s + 25 * MIN, app: None, idle_ms: 0 }, IST);
        let second = t.take(None, IST);
        assert_eq!(hours(&second), vec![("code.exe".into(), 9 * 60 * MIN, 300)]);
        assert_eq!(sessions(&second), vec![("code.exe".into(), 9 * 60 * MIN + 10 * MIN, 9 * 60 * MIN + 35 * MIN)]);
        // a session seen by one sample so far (maybe alt-tab noise) is not handed out yet
        let mut t = Tracker::new();
        t.sample(&Sample { at: s, app: app("blip.exe"), idle_ms: 0 }, IST);
        assert!(t.take(None, IST).is_empty());
    }

    #[test]
    fn quitting_ends_the_open_session_into_the_outbox() {
        // PR #8 follow-up 3: Quit or Windows shutting down with a session open: its seconds and its record are in the
        // outbox for the page's last take
        let mut t = Tracker::new();
        let s = DAY0 + 9 * 60 * MIN;
        run(&mut t, s, s + 3 * MIN, app("code.exe"), |_| 0);
        t.quit(s + 3 * MIN, IST);
        assert!(t.outbox.waiting());
        let b = t.outbox.take(None);
        assert_eq!(hours(&b), vec![("code.exe".into(), 9 * 60 * MIN, 175)]);
        assert_eq!(sessions(&b), vec![("code.exe".into(), 9 * 60 * MIN, 9 * 60 * MIN + 3 * MIN - 5 * SEC)]);
        // and nothing is recorded after it
        run(&mut t, s + 3 * MIN, s + 4 * MIN, app("code.exe"), |_| 0);
        assert!(t.take(Some(b.id), IST).is_empty());
    }

    #[test]
    fn a_shutdown_that_is_cancelled_keeps_tracking() {
        // review: Windows asks (WM_QUERYENDSESSION) before it ends the session, and the person can still cancel. The ask
        // only flushes (settle); tracking stops at the real end (quit, WM_ENDSESSION with a yes)
        let mut t = Tracker::new();
        let s = DAY0 + 9 * 60 * MIN;
        run(&mut t, s, s + 2 * MIN, app("code.exe"), |_| 0);
        t.settle(IST);
        let b = t.outbox.take(None);
        assert_eq!(hours(&b), vec![("code.exe".into(), 9 * 60 * MIN, 115)]);
        // cancelled: the app stays, and tracking goes on
        run(&mut t, s + 2 * MIN, s + 3 * MIN, app("code.exe"), |_| 0);
        t.sample(&Sample { at: s + 3 * MIN, app: None, idle_ms: 0 }, IST);
        let b2 = t.take(Some(b.id), IST);
        assert_eq!(hours(&b2), vec![("code.exe".into(), 9 * 60 * MIN, 65)]);
        assert_eq!(sessions(&b2), vec![("code.exe".into(), 9 * 60 * MIN, 9 * 60 * MIN + 3 * MIN)]);
    }

    #[test]
    fn the_open_session_is_flushed_every_minute() {
        // PR #8 follow-up 3: a crash loses at most a minute. The loop settles the open session once a minute: the
        // outbox holds its seconds up to then, even with no take
        let mut t = Tracker::new();
        let s = DAY0 + 9 * 60 * MIN;
        let mut flush = MinuteFlush::default();
        let mut at = s;
        while at < s + 10 * MIN + 30 * SEC {
            t.sample(&Sample { at, app: app("code.exe"), idle_ms: 0 }, IST);
            if flush.due(at) {
                t.settle(IST);
            }
            at += 5 * SEC;
        }
        // the last flush was at 09:10:00 (input then): 600 s are in the outbox; the 25 s since are not, yet
        let b = t.outbox.take(None);
        assert_eq!(hours(&b), vec![("code.exe".into(), 9 * 60 * MIN, 600)]);
    }

    #[test]
    fn a_batch_the_page_did_not_ack_comes_again_unchanged_and_an_acked_one_does_not() {
        // review: hours are amounts to add, so a batch must be recognisable when it comes again: same id, same
        // contents (the page applies an id at most once); what was recorded since waits for the next one
        let mut t = Tracker::new();
        let s = DAY0 + 9 * 60 * MIN;
        run(&mut t, s, s + MIN, app("x.exe"), busy);
        t.sample(&Sample { at: s + MIN, app: None, idle_ms: 0 }, IST);
        let first = t.take(None, IST);
        assert_eq!(hours(&first), vec![("x.exe".into(), 9 * 60 * MIN, 60)]);
        run(&mut t, s + 2 * MIN, s + 3 * MIN, app("x.exe"), busy);
        t.sample(&Sample { at: s + 3 * MIN, app: None, idle_ms: 0 }, IST);
        // not acked (an older ack, or none): the same batch again
        assert_eq!(t.take(Some(first.id - 1), IST), first);
        assert_eq!(t.take(None, IST), first);
        // acked: the next one holds only what came since
        let second = t.take(Some(first.id), IST);
        assert_ne!(second.id, first.id);
        assert_eq!(hours(&second), vec![("x.exe".into(), 9 * 60 * MIN, 60)]);
        assert_eq!(second.sessions.len(), 1);
        assert!(t.take(Some(second.id), IST).is_empty());
        assert!(!t.outbox.waiting());
    }

    #[test]
    fn batch_ids_never_repeat_across_runs() {
        // review: ids that start at 1 every run could match an ack the page kept from the run before
        // a run hands out a few batches; a later run (started later on the clock) never hands out one of their ids
        let mut earlier = Outbox::starting_at(DAY0);
        let mut ids = Vec::new();
        for i in 0..3 {
            earlier.add(Session { app_id: "x".into(), start: DAY0 + i * 10_000, end: DAY0 + i * 10_000 + 5_000 });
            let b = earlier.take(ids.last().copied());
            ids.push(b.id);
        }
        let mut later = Outbox::starting_at(DAY0 + 60_000);
        later.add(Session { app_id: "x".into(), start: DAY0 + 60_000, end: DAY0 + 65_000 });
        let first = later.take(None);
        assert!(!ids.contains(&first.id), "{} repeats {ids:?}", first.id);
        // and with the old ids (1, 2, 3 each run) it would have
        let mut old = Outbox::default();
        old.add(Session { app_id: "x".into(), start: DAY0, end: DAY0 + 5_000 });
        assert_eq!(old.take(None).id, 1);
    }

    #[test]
    fn hours_hand_over_whole_seconds_and_keep_the_rest() {
        let mut o = Outbox::default();
        o.add(Session { app_id: "a".into(), start: DAY0, end: DAY0 + 2_500 });
        let b = o.take(None);
        assert_eq!(b.hours[0].seconds, 2);
        o.add(Session { app_id: "a".into(), start: DAY0 + 10_000, end: DAY0 + 10_600 });
        let b2 = o.take(Some(b.id));
        assert_eq!(b2.hours[0].seconds, 1, "500 ms left over + 600 ms");
    }

    #[test]
    fn todays_total_for_the_tray() {
        assert_eq!(today_label(0), "Today: 0 min");
        assert_eq!(today_label(45 * MIN + 59 * SEC), "Today: 45 min");
        assert_eq!(today_label(134 * MIN), "Today: 2 h 14 min");
        let mut t = Tracker::new();
        let s = DAY0 + 9 * 60 * MIN;
        run(&mut t, s, s + 30 * MIN, app("a.exe"), busy);
        t.sample(&Sample { at: s + 30 * MIN, app: app("b.exe"), idle_ms: 0 }, IST);
        run(&mut t, s + 30 * MIN + 5 * SEC, s + 45 * MIN, app("b.exe"), busy);
        // 30 min recorded + b's open part (last sample at 09:44:55)
        assert_eq!(t.today_ms(s + 45 * MIN, IST), 30 * MIN + 15 * MIN - 5 * SEC);
        // the next local day starts from 0
        assert_eq!(t.today_ms(s + 2 * DAY_MS, IST), 0);
    }

    #[test]
    fn records_match_the_contract_field_names() {
        let b = Batch {
            id: 1,
            hours: vec![HourSeconds { app_id: "a.exe".into(), hour_start: DAY0, seconds: 60 }],
            sessions: vec![Session { app_id: "a.exe".into(), start: DAY0, end: DAY0 + 60_000 }],
            apps: vec![AppName { app_id: "a.exe".into(), name: "A".into() }],
        };
        let v = serde_json::to_value(&b).unwrap();
        // contract/RECORDS.md: usage_hour {deviceId, appId, hourStart, seconds}, session {id, deviceId, appId, start,
        // end}, app_meta {appId, name, category}; deviceId, the session id and category are the page's to add
        assert_eq!(v["hours"][0], serde_json::json!({"appId": "a.exe", "hourStart": DAY0, "seconds": 60}));
        assert_eq!(v["sessions"][0], serde_json::json!({"appId": "a.exe", "start": DAY0, "end": DAY0 + 60_000}));
        assert_eq!(v["apps"][0], serde_json::json!({"appId": "a.exe", "name": "A"}));
    }

    #[test]
    fn the_tracker_never_reads_window_titles_screens_or_keys() {
        // the needles are built with concat! so they never match this test's own text
        // (PR #8 follow-up 11: the run-time loop too, and a title asked for by message through SendMessage; PR #10
        // follow-up 7: every file in src/, so a new one is covered the day it is added)
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let files: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_file())
            .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&p).unwrap()))
            .collect();
        let names: Vec<&str> = files.iter().map(|(f, _)| f.as_str()).collect();
        for f in ["tracker.rs", "tracker_win.rs", "tracking.rs", "lib.rs", "endsession.rs", "presence.rs", "bridge.js", "desktop.js"] {
            assert!(names.contains(&f), "{f} not scanned");
        }
        for (file, src) in &files {
            for needle in [
                concat!("GetWindow", "Text"),
                concat!("GetWindow", "TextLength"),
                concat!("WM_GET", "TEXT"),
                concat!("WM_GET", "TEXTLENGTH"),
                concat!("InternalGet", "WindowText"),
                concat!("Bit", "Blt"),
                concat!("SetWindows", "HookEx"),
                concat!("GetAsync", "KeyState"),
                concat!("GetKeyboard", "State"),
                concat!("Print", "Window"),
                concat!("Get", "DC("),
            ] {
                assert!(!src.contains(needle), "{file} names {needle}");
            }
        }
    }
}
