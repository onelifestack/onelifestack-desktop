# Status (2026-12-01)
## Owner, read first
- Phase 3 (tracker, issue #7) on `feat/issue-7`, on top of `feat/issue-5` (PR #6, merged in here; this branch
  supersedes it). PR #6's review follow-ups 1–11 are fixed first, each in its own commit with a test.
- **Tracked time is not proven on Home.** The pinned SPA (`5fe6983`, and `develop` today) has no way to take usage from a
  native side: nothing listens for it, and its store writes `usage_hour`/`session` only from sync. The tracker records
  and offers the data (pull, below); Home shows it once the SPA takes it (SPA change + new pin). Delivery is proven by
  the window check's lab part instead. "Two apps for a few minutes on the Predator" was not done: this session runs
  headless with nobody at the keyboard, so the idle rule records nothing (the lab batch came back empty, as it should).
- Checks, all run here on 2026-12-01 (Predator, worker session), real SPA `5fe6983` in `dist/`:
  `cargo test` 108 passed; `cargo clippy --workspace --all-targets -- -D warnings` clean; release build
  (`npm run tauri build`, unsigned NSIS) then `node lab/wincheck.mjs` **36/36**; debug build with `--lab`
  (local fake server) **52/52**. Pictures: `lab/shots/start-welcome.png`, `restart-welcome.png` (looked at).
- Independent review of this branch (by reading): its three Important findings are fixed (batch re-delivery could
  double-count hours; a refused logout deleted sync's credential; the token path forgot before logging out), and
  minors 4, 6, 7. Open, see "Known limits".
## Delivery to the page (and why)
A **pull**, the narrowest thing that works with no listener in the SPA: while records wait, the window gets a DOM event
`olsscreentime` (≤ once a minute); the page calls `tracker_take { ack }` (ack = the id of the batch it stored last) and
gets `{id, hours: [{appId, hourStart, seconds}], sessions: [{appId, start, end}], apps: [{appId, name}]}`. `seconds`
are **to add** to the `usage_hour` row (`usage_hour` is whole-record LWW, so a count that restarts at 0 would shrink
an hour); the page adds its own `deviceId`, the session id (`<deviceId>|<appId>|<start>`) and `app_meta.category`. An
unacked batch comes again. Records wait in memory only (≤ 5000 sessions); what isn't taken by Quit is lost.
No Tauri event permission is granted: the nudge is `eval` from Rust; the window gains `allow-tracker-take` and
`allow-tracker-settings` (plus `allow-open-file`, follow-up 1) and nothing else.
## Tracker (src/tracker.rs pure + tests; src/tracker_win.rs; src/tracking.rs loop)
- Every 5 s: `GetForegroundWindow` → pid → `QueryFullProcessImageNameW` → exe file name (lower case) + ProductName from
  the version info (FileDescription when that is "Microsoft® Windows® Operating System"); unreadable (elevated) →
  "Unknown app"; lock screen / no window → no app. Idle from `GetLastInputInfo` (wrapping tick math). A test fails if
  the tracker sources name a window-title, screen-capture or keyboard API.
- Switch ends a session at that sample; idle ≥ 2 min ends it at the last input; a sample gap > 30 s (sleep) or a clock
  going back ends it at the last sample; splits at every UTC hour and local midnight (tested at +05:30); < 5 s dropped.
- Tray: "Today: 2 h 14 min" (this run's tracking only: the page doesn't hand its total back yet), "Pause tracking for
  1 hour" / "Resume tracking", "Apps to ignore…", Open, Quit.
- Apps to ignore: Credential Manager `com.onelifestack.desktop/settings/ignored-apps` (DPAPI, ≤ 2560 bytes), applied
  before recording. The SPA's Settings has no place for it yet, so the tray opens a panel drawn by `bridge.js`, with
  the tracker's notice (`tracker::NOTICE`); the SPA's permission screen should use exactly that wording.
## PR #6 follow-ups (what changed)
1. Files the webview can't show open in their default app after "Open OneLifeStack file.docx in Word?"; the copy is
   written only after Open, to `<local app data>/open-files/<pid>/`, deleted at Quit and next start. Text, PDF and
   common images stay in the viewer. 2. **QR-paired desktop:** with no sync token here the bridge answers the SPA's
   `POST /api/auth/token/session` itself (never sent: on the server it would spend the token) and the token becomes
   this computer's (Credential Manager). Same-origin account calls without a page bearer, while the jar has no
   `ols_session`, carry it (never the public sign-in / new-device pairing calls, never `credentials: "omit"`). So a bare
   logout now signs this computer out; wincheck's CSRF probe is an empty sign-in instead. With a sync token already
   here the trade goes to the server as before. 3. Numbered pairing stand-ins; unknown stand-ins get no token.
   4. Promotion ends the pairing slot; a racing pairing refresh lands in the device slot. 5. Refresh with no slot →
   none (its session is ended). 6. Re-check catches base64/base64url (all alignments) and percent-encoded tokens.
   7. Confirm gate: 2 s from close, Cancel quiets that host 10 s, never two dialogs (a dialog that never reports back
   keeps the gate shut for the run). 8. Race test gated, XSRF half real. 9. Logout first, credential after, late DELETE
   in the background (2 s cap). 10. Failed vault write/delete leaves the slot empty. 11. Viewer listener, Esc, plain links.
## Not done (and why)
- Home showing the time: SPA change (take the batches, permission screen wording, Settings → Apps to ignore) + pin.
- The SPA's pairing *screens* aren't driven in wincheck: approving needs a claiming device's crypto, which the fake
  server doesn't have; the lab part replays PairPage.join's calls in order instead, with a restart.
- Onboarding for a device added by QR (needs SPA screens and the canvas wording); start at login stays off.
- Live pairing on the snapshot: needs credentials or an invite from the owner. No sign-up was made there.
## Known limits
- The bridge patches `fetch` only; 30 s timeout; abort doesn't cancel the native request; no body size cap.
- Credential Manager is per Windows user: wincheck's scratch webview profile doesn't isolate it, so a machine with a
  stored homelab token sees 200 where the check expects 401, and its account calls carry that token.
- Hours hand over whole seconds (the rest waits). An unacked batch comes again with the same id: the page must apply
  each id once. Store apps in a shared host process (UWP) count as that host ("Application Frame Host"). A pause ends
  at a restart. A clock set back can make two sessions overlap. The tray total can drop by up to 2 min at an idle stop.
- No-cookie account calls carry this computer's token: a 401 there, a password change or "sign out everywhere" signs
  this computer out (by design; review asked to confirm). File prompts say "OneLifeStack file.docx" (a blob has no
  name). A confirm dialog that never reports back keeps the browser/file gate shut until Quit.
- Bridge tests with a fake server run one at a time (a lock): in parallel, a few failed now and then after the 10 s
  connect timeout; never single-threaded. Cause not found.
## Waiting on the owner
- CI secret `OLS_SPA_TOKEN` (the installer job fails until it is set; expected); code signing (builds are unsigned).
- Credentials or an invite for a live pairing check on the snapshot; the canvas wording for onboarding.
