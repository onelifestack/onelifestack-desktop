# Status (2026-12-05)
## Phase 1c (0.2.0, `feat/issue-22`): sign in once through accounts in the browser
- PKCE S256 + loopback (`signin.rs`), refresh token in Credential Manager, access token in memory, one refresh at a
  time (`account.rs`). Only `invalid_grant` signs out; offline or 5xx keeps the sign-in. Sign-out: `DELETE
  /api/auth/session` with the bearer, then the tokens and cookies go.
- **Your call: the pinned SPA is not bumped** (that is phase 2c). It still shows its password form at `/login`;
  `desktop.js` draws "Sign in with your browser" over `/login` and `/register` (OneLifeStack look, words only), and the
  bridge answers any password sign-in (`POST /api/auth/login`, `/register`, the deprecated `/api/auth/token`) with 404
  `sign_in_in_browser`, so no password leaves through the page. Signed in, account calls carry the access token.
- Checks 2026-12-05 (placeholder `dist/`, after the PR #23 review fixes): `cargo test --workspace` 215 + 1 passed;
  clippy clean; `npm run test:js` 27/28 (presence needs the SPA's source, as before). Fixes reviewed independently.
- PR #23 review fixed: no token now (accounts down, 5xx, 429, cool-down) answers the page "network", never a bare call
  whose 401 signs it out; signed in, the account's token goes even with an `ols_session` in the jar, and Sign out
  ends the cookie session too; a dead stand-in takes the account's token (not on session ends or token calls); a refused
  rotated refresh token signs out (its session ended); no browser fails at once; 1 refresh/30 s for refusals; ≤ 64 old
  tokens; ≤ 8 loopback connections, one deadline each. **Open:** a 401 retry resends a POST body; a 401 on a fresh
  token's retry still reaches the page (signs it out; `a_second_401_after_the_refresh_is_the_pages`).
- **Not run:** `installcheck --signin-exe` (new: a planted refresh token under the lab prefix and fake accounts; the
  app must be signed in at start and again after a restart with the rotated token): needs installers and a debug exe.
  **Not checked:** the real accounts server's `/oauth2/authorize` for `ols-desktop` with a loopback redirect (the GET
  needed approval); a browser sign-in by hand; `desk gate`. Tests were written with the code (the review fix: test first).
- **Broken by the password refusal, not moved yet:** wincheck `--lab` (its token restart check signs in with `POST
  /api/auth/token`; the phase 4 journey uses the SPA's sign-up/login form) and `lab/accountcheck.mjs` (sign-up through
  the form; with a release exe it signed in under your homelab target). Wincheck's CSRF probe now posts forgot-password.
## Issue #19 (0.1.2): the lab wrote the owner's tracking answer
- Debug builds take `OLS_CRED_PREFIX`; lab scripts use `com.onelifestack.desktop.lab/` and delete it after, and delete
  (and FAIL on) any `com.onelifestack.desktop/settings/*` a run created. **Your call:** that deletes under your prefix.
- `tracker_status` / `tracker_ask_consent` / `olstracking` for the page; the pinned SPA doesn't call them yet.
- `wincheck/desk.ps1` (desktop-pipeline) still needs `OLS_CRED_PREFIX`.
## Earlier (phase 5, PR #14)
- **Ruling 2026-12-01 (replaces "a 401 on sync wipes at once").** A 401 on sync is "sign in again": the sign-in goes
  (token, cookies), the vault locks, **nothing is erased**. The wipe runs only on a confirmed unlink of **the same
  account**: signed in again as the account this computer's device was registered with, its device list no longer has
  the device (or the device's re-bind answers 404). The paired account is kept beside the device id (Credential Manager
  `com.onelifestack.desktop/device-account/<origin>`; an older install records it from a list that has the device).
- **Your call: another account on this computer uses the SPA's own screen, not a native one.** The ruling asked for a
  plain screen with Sign out and Erase it and continue. The pinned SPA already shows one before any device call
  ("This computer keeps someone else's screen time": Sign out, or Erase this computer with a typed DELETE), so a native
  question would ask twice. Native side: another account's list or 404 never erases; once that account registers this
  computer (possible only after the SPA's Erase and a new vault), the old account's tracker records, settings and file
  copies go and the new sign-in stays. Say if you want a native screen as well.
- **Notifications: the page's own choice is ignored; Windows' settings decide.** `Notification.permission` is always
  "granted" to the page (`desktop.js`), so reminders reach the person with the window hidden even if notifications
  were never allowed in the SPA. Turn them off in Windows (Settings > System > Notifications > OneLifeStack).
- **Your call (unchanged): the vault's idle lock is "never" on this computer by default** (`desktop.js`, only when no
  choice was made). A locked vault stops sync, presence and reminders; Windows' own lock screen still guards it.
## Checks (run here 2026-12-02, Predator, worker session, real SPA b9715567 in `dist/`)
- `cargo test --workspace` 165 passed; `cargo clippy --workspace --all-targets -- -D warnings` clean; `npm run
  test:js` 13/13 (the slow-`act()` test fails on the old `desktop.js`).
- **Install / update / uninstall** (`npm run installcheck -- --old OneLifeStack_0.1.0_x64-setup.exe --new
  OneLifeStack_0.1.1_x64-setup.exe --lab-exe <debug 0.1.0>`, both release installers built here, unsigned NSIS):
  **7/10, 0 failed, 3 not checked**. PASS: install 0.1.0 (silent, per user) and it opens at Welcome; in the app,
  Check for updates finds 0.1.1, downloads it, checks its SHA-256, quits and starts the installer (through the new
  held-handle check); the installer starts the app again; installed version 0.1.1, opens at Welcome; silent uninstall
  leaves no app and no uninstall entry. NOT CHECKED: the three toast checks (below).
- **Window check** (`npm run wincheck -- <release 0.1.1 exe> --lab <debug 0.1.1 exe>`): **86/88, 0 failed, 2 not
  checked**. New and passing: the paired account is kept; a different account signs in (lab fake now has accounts):
  the SPA's other-account screen, nothing erased (`lab/shots/lab-other-account.png`); Sign out, the first account
  signs in and unlocks with its data (`lab-other-back.png`); the unlink still wipes (token, device id, paired account
  gone). Three lab defects fixed on the way (they failed on PR #14's own code too, checked with a lab exe built from
  f42833f): the QR fake never listed the device it registered (so the app rightly wiped after a restart); the file
  picker click lacked a user gesture; the exe argument was dropped without `--port`. Not checked: Action Center
  toasts (Windows' setting for the app is `DisabledForUser`). **Not window-checked:** erase and continue (the SPA's
  Erase, a new vault, the new account's registration clearing the old leftovers): Rust tests only. On PR #14's code
  the window journey erased nothing either (the SPA's screen comes before any device list): the bridge tests are the
  proof of the "same account only" rule.
- **Real toast press: not proven:** Windows notifications for OneLifeStack are off for this user (`DisabledForUser`),
  so installcheck's UI Automation press skipped itself. `OLS_TOAST_ANSWER` and the `include_str!` checks are no press.
## Not done (and why)
- Snapshot proof (no account there; never sign up on it). Draft-release job (PR #14, issue #15) not run. `desk gate --no-build`:
  needs approval in worker sessions; not run. CI on the PR: not seen from here.
## Known limits
- Every start needs the vault unlocked (the SPA's rule); a `--minimized` start runs no sync until then.
- A native toast answered in the window stays in Action Center. Two reminders due at once with the same words: a
  toast's press goes to the first pop-up. If the SPA ever stops showing its "Couldn't save" alert, a failed toast
  press is not shown again (the pop-up in the window still is).
- Bridge: `fetch` only, 30 s timeout, abort doesn't cancel, no body cap; its fake-server tests run one at a time.
## Waiting on the owner
- Code signing; the calls at the top; Windows notifications on for the app (toast proof); a snapshot account.
