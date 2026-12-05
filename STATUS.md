# Status (2026-12-05)
## Phase 2c (0.3.0, `feat/issue-26`): the desktop app becomes My Digital Well Being
- **Not run, and it gates every 0.3.0 installer:** the update proof (0.1.2 → 0.3.0, `installcheck`). It refused, as it
  should: your own OneLifeStack 0.1.2 is installed for this Windows user (`%LOCALAPPDATA%\OneLifeStack`), and nothing
  touched it. Run it as a Windows user that has never had the app (no install, no `com.onelifestack.desktop/` tokens),
  with a lab exe of each version (`npm run build:lab` in a 0.1.2 checkout, e408e48, and here): `npm run installcheck --
  --old OneLifeStack_0.1.2_x64-setup.exe --new "My Digital Well Being_0.3.0_x64-setup.exe" --lab-exe <0.1.2 lab exe>
  --signin-exe <0.3.0 lab exe>`. `--lab-exe` makes the update the app's own way (the old app starts the installer, then
  quits; the lab exe runs from the old install folder), the path the hook's 15 s wait is for. The hook has only passed
  its source test and compiled, and installcheck's new steps have never executed: a first-run FAIL may be the lab's.
  **Give nobody a 0.3.0 installer, and don't update your own copy, until that run passes.** Then update from inside
  the app, or Quit from the tray before running the setup: a setup run by hand while 0.1.2 sits in the tray finds its
  exe busy for 15 s and leaves both copies (the old one still has the unlink wipe).
- SPA pinned at onelifestack-app 96ef6c23, built for the wellbeing role (`VITE_OLS_WELLBEING_HOST=tauri.localhost`,
  the window's own host; accounts/SSO hosts left empty so sign-in stays the native browser sign-in). Plain everyday
  store (`onelifestack-wellbeing-<userId>`), no vault, no recovery code, sync off until the page turns it on.
- Name "My Digital Well Being" (installer, Start menu, title, tray, toasts), 0.3.0, Classic look (white, blue; dark
  follows Windows). The identifier stays `com.onelifestack.desktop`: same WebView data, Credential Manager targets,
  tracking answer and toast id.
- **Renamed install:** NSIS names the folder, uninstall entry and shortcuts after the product, so an update would leave a
  second copy. `src-tauri/windows/hooks.nsh` (after install): finds the old "OneLifeStack" entry's folder; if it's
  another folder, gives the new copy its Start menu shortcut (and a desktop one if the old had one), deletes the old
  exe (tried for 15 s; if the old app still runs, the old copy stays whole), its uninstaller's file (never run), the
  empty folder, the old shortcuts, uninstall entry and autostart value. Never a folder tree, never app data. A
  taskbar pin of the old app breaks (pin the new one again).
- **Your call: the screen time in the old vault is kept, not moved.** The vault (`onelifestack-vault`, IndexedDB in the
  same WebView data) stays untouched, but the new page doesn't show it: reading it needs the vault opened once with
  your passkey or recovery code, by import code the app repo doesn't have. Until that ships, pre-update history is
  invisible (not lost). New usage starts in the new store.
- **Your call: no native wipe any more.** An unlinked device or a sign-out/sign-in as someone else erased WebView data,
  tracker records and settings. Under wellbeing the page's own Sign out unlinks this device, and the local store may
  be the only copy, so nothing native erases now (`revoke.rs` keeps only "sign in again"). Cost: a lost computer is
  not wiped when you unlink it.
- API base stays the homelab snapshot (`:8445`, the wellbeing host there); production would be another user id.
- Offline: `bridge.js` tells the page `olsnetwork`; `desktop.js` shows "Offline · showing what's on this computer".
  A 403 `pkce_claimer` reaches the page untouched (test).
- Checks 2026-12-05 (real SPA 96ef6c23 in `dist/`): see "Checks" below. `installcheck`: refused (above). Window
  check (`wincheck`): not run (a release exe beside your live install, same single-instance id). `desk gate`: not
  run (needs approval in worker sessions). CI: not seen from here.
- **Your call: usage before the first sign-in is lost at Quit.** After the update the app can open at Sign in with
  tracking on; signed out, nothing takes the records from memory. Plan Review Focus 3 (signed-out usage shows after
  sign-in) has no test here. **Known limits:** accounts down: the page
  shows local data with the offline note (PR #25), not re-checked in a window here. Toast press with the new name: not
  checked (Windows notifications are off for the app on this computer).
- **Stale lab journeys:** wincheck `--lab` still expects the unlink wipe (and was already broken by the password
  refusal since p1c); `lab/accountcheck.mjs` likewise. To move to a planted refresh token.
## Phase 1c (0.2.0): sign in once through accounts in the browser
- PKCE S256 + loopback (`signin.rs`), refresh token in Credential Manager, access token in memory, one refresh at a
  time (`account.rs`). Only `invalid_grant` signs out. Password sign-ins are refused (404 `sign_in_in_browser`).
- **Open:** a 401 retry resends a POST body; a 401 on a fresh token's retry still reaches the page; absolute-URL calls
  with no page bearer get no account token; the dead stand-in path is not checked against the SPA's real sync calls.
- **Not checked:** real accounts' `/oauth2/authorize` for `ols-desktop`; a browser sign-in.
## Issue #19 (0.1.2): the lab wrote the owner's tracking answer
- Debug builds take `OLS_CRED_PREFIX`; lab scripts use `com.onelifestack.desktop.lab/` and delete it after, and delete
  (and FAIL on) any `com.onelifestack.desktop/settings/*` a run created. **Your call:** that deletes under your prefix.
- `wincheck/desk.ps1` (desktop-pipeline) still needs `OLS_CRED_PREFIX`.
## Earlier (phase 5, PR #14)
- **Notifications: Windows' settings decide** (`Notification.permission` is always "granted" to the page). Turn them
  off in Windows (Settings > System > Notifications > My Digital Well Being).
- The 2026-12-01 "wipe on a confirmed unlink of the same account" ruling is retired by phase 2c (above).
## Checks
- 2026-12-05, phase 2c (real SPA 96ef6c23 in `dist/`): `cargo test --workspace` 208 + 1 passed; clippy clean;
  `npm run test:js` 36/36. 0.3.0 release installer and lab exe built here (unsigned, not handed to anyone).
- Last update proof that ran: 0.1.0 → 0.1.1 (2026-12-02), 7/10, 0 failed, 3 not checked (toasts).
## Known limits
- A native toast answered in the window stays in Action Center. Two reminders due at once with the same words: a
  toast's press goes to the first pop-up.
- Bridge: `fetch` only, 30 s timeout, abort doesn't cancel, no body cap; its fake-server tests run one at a time.
## Waiting on the owner
- The update proof above (a clean Windows user); code signing; the calls above; Windows notifications on for the app
  (toast proof); an import of the old vault's screen time (app repo); a snapshot account.
