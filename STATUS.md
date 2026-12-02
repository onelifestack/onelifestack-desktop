# Status (2026-12-02)
## Owner, read first
- Phase 5 (About, update check, draft release, install/update proof; issue #11, PR #14) plus PR #14's review
  follow-ups (issue #15), on `feat/issue-15`, on top of PR #14's head (`feat/issue-11` f42833f). One commit per item.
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
## PR #14 review follow-ups (what changed)
1 Account switch never wipes (above). Tests: same account + device missing: wiped; other account (list or 404
re-bind): nothing erased; erase and continue (the new account registers): old leftovers cleared, sign-in kept.
2 `draft-release`: only a hand-run on `develop` or a `v*` tag, never Dependabot or a fork; finds an existing release
with `gh release list --json tagName,isDraft`; a draft gets files, notes and target updated, a published one is refused.
8 It takes the `installer` job's artifact (`gh run download`), no second build. **Not run** (the job skips on PRs;
CI green on the PR says nothing about it). Kept: no draft on every push to `develop`.
6 Toast: shown again only once the page's `act()` has settled and failed (its "Couldn't save" alert); a press while
one is in flight is ignored. 7 Updater: the installer is opened write-locked, its SHA-256 checked again through that
handle, and started while the handle is held; a mismatch never runs. 4 Version 0.1.1 + `changelog.json` (update proof).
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
- **Real toast press: not proven. Missing: Windows notifications for OneLifeStack are off for this Windows user
  (`DisabledForUser`), so no toast is shown to press; installcheck's UI Automation press on the installed build (the
  real WinRT `Activated` handler) skipped itself.** The lab's `OLS_TOAST_ANSWER` calls `toast::activated()` directly and
  the `include_str!` checks read source text: neither is a press. Turning notifications on for the app and running
  installcheck again would prove it.
## Phase 4 (what runs where, unchanged)
- Hidden in the tray: the page keeps running (sync 30 s, presence 60 s, reminders 15 s); Quit ends it after the
  tracker's last take. Presence: input anywhere on the computer in the last 2 min. Reminders become Windows toasts with
  the pop-up's buttons; a press presses the page's own button. A notification with no pop-up is a plain toast.
## Not done (and why)
- Snapshot proof (no account there; never sign up on it). Draft-release job not run (above). `desk gate --no-build`:
  needs approval in worker sessions; not run. CI on the PR: not seen from here.
## Known limits
- Every start needs the vault unlocked (the SPA's rule); a `--minimized` start runs no sync until then.
- A native toast answered in the window stays in Action Center. Two reminders due at once with the same words: a
  toast's press goes to the first pop-up. If the SPA ever stops showing its "Couldn't save" alert, a failed toast
  press is not shown again (the pop-up in the window still is).
- Bridge: `fetch` only, 30 s timeout, abort doesn't cancel, no body cap; its fake-server tests run one at a time.
## Waiting on the owner
- Code signing; the calls at the top; Windows notifications on for the app (toast proof); a snapshot account.
