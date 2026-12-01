//! Device in use = key or mouse input in the last 2 minutes, anywhere on this computer (plan 5 phase 4). The SPA's
//! presence pings and reminders decide "in use" from input they hear in the page, so the tracker's loop reuses its idle
//! reading (Windows' last input, every 5 s) and tells the page when there was input since the last reading
//! (`desktop.js` `window.__olsInput`). With no input for 2 minutes the page hears nothing and goes idle by itself.
//! It is the same reading the tracker uses, not usage tracking: nothing is recorded, and it runs whether tracking is
//! allowed or not (presence is part of sync).

/// What the SPA counts as in use (platform/activity.ts IN_USE_MS).
pub const IN_USE_MS: i64 = 120_000;
/// Readings this close are the same input (the clock and Windows' tick count drift a little between them).
const SAME_INPUT_MS: i64 = 1_000;
/// The page hears input (`desktop.js`).
pub const INPUT_JS: &str = "window.__olsInput && window.__olsInput()";

/// Windows' last input as the loop reads it.
#[derive(Debug, Default)]
pub struct InputFeed {
    last_input: Option<i64>,
}

impl InputFeed {
    /// A reading at `now` with `idle_ms` since the last input: true when there was input since the reading before
    /// (the page is told then). The first reading only notes it.
    pub fn reading(&mut self, now: i64, idle_ms: u64) -> bool {
        let at = now - idle_ms as i64;
        let fresh = self.last_input.is_some_and(|l| at > l + SAME_INPUT_MS);
        if self.last_input.is_none_or(|l| at > l) {
            self.last_input = Some(at);
        }
        fresh
    }

    /// In use: input in the last 2 minutes.
    pub fn in_use(&self, now: i64) -> bool {
        self.last_input.is_some_and(|l| now - l <= IN_USE_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: i64 = 1_000;

    #[test]
    fn presence_goes_idle_two_minutes_after_the_last_input() {
        // input every second until t0 + 60 s, then none; readings every 5 s like the tracker's
        let mut f = InputFeed::default();
        let t0 = 1_796_083_200_000;
        let last_input = t0 + 60 * SEC;
        let mut told = Vec::new();
        let mut in_use = Vec::new();
        let mut at = t0;
        while at <= t0 + 300 * SEC {
            let idle = if at <= last_input { 300 } else { (at - last_input) as u64 };
            told.push((at - t0, f.reading(at, idle)));
            in_use.push((at - t0, f.in_use(at)));
            at += 5 * SEC;
        }
        // the page is told while there is input, never after it stopped
        assert!(told.iter().filter(|(t, _)| *t > 0 && *t <= 60 * SEC).all(|(_, x)| *x));
        assert!(told.iter().filter(|(t, _)| *t > 60 * SEC).all(|(_, x)| !*x));
        // in use up to 2 minutes after the last input, idle from then on (the page's own 2 minutes, same rule)
        assert!(in_use.iter().filter(|(t, _)| *t <= 180 * SEC).all(|(_, x)| *x));
        assert!(in_use.iter().filter(|(t, _)| *t > 180 * SEC).all(|(_, x)| !*x), "{in_use:?}");
    }

    #[test]
    fn readings_with_no_new_input_tell_the_page_nothing() {
        let mut f = InputFeed::default();
        let t0 = 1_000_000;
        assert!(!f.reading(t0, 5_000), "the first reading only notes it");
        // the same input read again, the clocks drifting a few ms
        assert!(!f.reading(t0 + 5_000, 10_003));
        assert!(!f.reading(t0 + 10_000, 14_990));
        // new input
        assert!(f.reading(t0 + 15_000, 200));
        assert!(f.in_use(t0 + 15_000));
    }
}
