//! Device in use = key or mouse input in the last 2 minutes, anywhere on this computer (plan 5 phase 4). The SPA's
//! presence pings and reminders decide "in use" from input they hear in the page, so the tracker's loop reuses its idle
//! reading (Windows' last input, every 5 s) and tells the page when there was input since the last reading
//! (`desktop.js` `window.__olsInput`). With no input for 2 minutes the page hears nothing and goes idle by itself.
//! It is the same reading the tracker uses, not usage tracking: nothing is recorded. It follows the tracking consent
//! ([`passes_on`]): while tracking is "Not now", input outside the window is not passed on.

/// What the SPA counts as in use (platform/activity.ts IN_USE_MS).
pub const IN_USE_MS: i64 = 120_000;
/// Readings this close are the same input (the clock and Windows' tick count drift a little between them).
const SAME_INPUT_MS: i64 = 1_000;
/// The page hears input (`desktop.js`).
pub const INPUT_JS: &str = "window.__olsInput && window.__olsInput()";

/// Whether the page hears this computer's input: only while tracking is allowed (PR #10 follow-up 7, NOTICE). With
/// tracking "Not now" this computer sends no "in use" pings from input outside the window; the page still hears its own
/// window's input, as in a browser.
pub fn passes_on(tracking_allowed: bool, fresh_input: bool) -> bool {
    tracking_allowed && fresh_input
}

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
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: i64 = 1_000;

    #[test]
    fn the_page_hears_input_while_there_is_some_and_nothing_after() {
        // input until t0 + 60 s, then none; readings every 5 s like the tracker's. The page is told at most 5 s after
        // each input and never after it stopped, so its own 2-minute rule makes it idle 2 min after the last input
        // (the whole chain, desktop.js into the SPA's activity.ts, is lab/js/desktop.test.mjs's)
        let mut f = InputFeed::default();
        let t0 = 1_796_083_200_000;
        let last_input = t0 + 60 * SEC;
        let mut told = Vec::new();
        let mut at = t0;
        while at <= t0 + 300 * SEC {
            let idle = if at <= last_input { 300 } else { (at - last_input) as u64 };
            told.push((at - t0, f.reading(at, idle)));
            at += 5 * SEC;
        }
        assert!(told.iter().filter(|(t, _)| *t > 0 && *t <= 60 * SEC).all(|(_, x)| *x));
        assert!(told.iter().filter(|(t, _)| *t > 60 * SEC).all(|(_, x)| !*x));
        assert_eq!(IN_USE_MS, 120_000, "the SPA's own (platform/activity.ts)");
    }

    #[test]
    fn presence_follows_the_tracking_consent() {
        // PR #10 follow-up 7: no input from outside the window reaches the page while tracking is "Not now"
        assert!(passes_on(true, true));
        assert!(!passes_on(false, true), "input passed on without consent");
        assert!(!passes_on(true, false));
        let src = include_str!("tracking.rs");
        let lp = src.split("pub fn run_loop(").nth(1).unwrap();
        assert!(lp.contains("if crate::presence::passes_on(state.consent() == Consent::Allowed, input.reading(now, sample.idle_ms))"));
        assert_eq!(lp.matches("presence::INPUT_JS").count(), 1);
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
    }
}
