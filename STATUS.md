# Status (2026-12-06)
## Issue #29: unlink erase only when the unlink came from elsewhere (your decision, 2026-12-05)
- **Sign out here keeps; unlink from elsewhere erases.** Before the page's own `DELETE /api/devices/{this computer's id}`
  or any sign-out call goes out, the bridge keeps that id as "signed out here" (Credential Manager
  `signed-out-here/<server>`, so a crash between the unlink and the logout still counts). Signed in as the account the
  device was registered with, the device gone (missing from `GET /api/devices`, a re-bind's 404, an everyday push's 404
  naming it) erases unless the mark names it: WebView2's `ClearBrowsingDataAll`, every token (the account sign-in too,
  so you sign in once more after), device id, the kept `screen-time.bin`, the tracking settings. The answer that showed
  it never reaches the page, so no new device is registered meanwhile. Another account signed in: nothing erased.
- **How I read "401 with the session ended": not an erase on its own.** The server gives no unlink code; a password
  change, "sign out everywhere" or a lost rotation reply answer the same 401. The 401 asks to sign in and keeps the
  device id; the list after that sign-in decides. **Limit:** a lost computer nobody signs into again is not erased.
- **Review fixes:** a list (asked after the mark) still showing the device clears a stale mark; only a 404 with the
  server's `not_found` counts; a new account sign-in judges nothing until its `/me`; a mark Credential Manager refuses
  stops the unlink; the erase leaves the page first, refuses calls meanwhile, and is kept as `erase-pending` until
  WebView2's clear is done (an erase cut short runs again at start). Tests: self sign-out, remote unlink (list, re-bind,
  push), crash between unlink and logout, unlink seen offline then online, each fix; lab step 6 expects the erase.
## Issue #28 (review fixes for PR #27; with it, closes #26)
- **I1, signed-out usage kept:** the outbox waits in `screen-time.bin` (app local data, DPAPI for this Windows user),
  written each minute it changed, at a take, Quit and Windows shutdown; deleted when empty; read back at start (lab
  builds: own file). A failed write removes the old copy; an unreadable one is set aside (`.bin.unreadable`). **Limit:**
  what waited goes to whichever account signs in next on this computer.
- **I2, old copy still running:** the hook now also runs before install: it waits up to 10 s for 0.1.2's exe, then
  (silent or `/P` update: at once; by hand: after an OK) closes it through Restart Manager, or stops the setup. If the
  old exe still can't go after install, its shortcuts and autostart value go anyway. Both builds' exe is
  `onelifestack-desktop.exe` (test). **The hook has passed its source test only; see Checks for the build.**
- **M1:** `/api/everyday/` counts as sync. With the account's token, a 401 ends the sign-in only when accounts refuses
  the refresh (`invalid_grant`); a fresh token refused again reaches the page and the sign-in stays (p1c's open item).
- **M2:** a new device taken from the list takes the signed-in account too. **M3:** the browser result pages use the
  Classic palette, light and dark. **M4:** the capability description says My Digital Well Being.
- **M5:** `lab/signinlab.mjs` is the sign-in journey run by installcheck `--signin-exe`, wincheck `--lab` and
  accountcheck. **Not ported:** the old `--lab` journey's recovery file, toasts, another account, Quit's last take.
- **Refresh reuse:** racing refreshes share one call; a lost reply is sent again after 0.5 s. **Limit:** accounts
  unreachable for over ~30 s right after a rotation it applied ends the sign-in. **410 `claimer_gone`** reaches the page.
## Phase 2c (0.3.0): the desktop app becomes My Digital Well Being
- **Not run, and it gates every 0.3.0 installer:** the update proof (0.1.2 → 0.3.0, `installcheck`). It needs a
  Windows user that has never had the app, signed in interactively (the app opens a window), with the 0.1.2 setup, the
  0.3.0 setup, a 0.1.2 lab exe (`npm run build:lab` at e408e48) and a 0.3.0 lab exe: `npm run installcheck -- --old
  OneLifeStack_0.1.2_x64-setup.exe --new "My Digital Well Being_0.3.0_x64-setup.exe" --lab-exe <0.1.2 lab exe>
  --signin-exe <0.3.0 lab exe>`. This worker runs as ompra, whose install is yours, and may not create a user.
  **Give nobody a 0.3.0 installer, and don't update your own copy, until that run passes.**
- SPA pinned at onelifestack-app 96ef6c23, wellbeing role (`VITE_OLS_WELLBEING_HOST=tauri.localhost`); plain everyday
  store (`onelifestack-wellbeing-<userId>`), no vault, no recovery code, sync off until the page turns it on.
- Name "My Digital Well Being", 0.3.0, Classic look. Identifier stays `com.onelifestack.desktop` (same WebView data,
  Credential Manager targets, tracking answer, toast id).
- **Renamed install:** `src-tauri/windows/hooks.nsh` removes the old "OneLifeStack" copy after install (exe, the
  uninstaller's file, never run; shortcuts, uninstall entry, autostart value), never a folder tree or app data. A
  taskbar pin of the old app breaks.
- **Your call: the old vault's screen time is kept, not moved** (invisible until an import ships in the app repo).
- API base stays the homelab snapshot (`:8445`). Offline: `olsnetwork` → "Offline · showing what's on this computer".
- **Known limits:** accounts down: not re-checked in a window. Toast press with the new name: not checked (Windows
  notifications are off for the app on this computer).
## Phase 1c (0.2.0): sign in once through accounts in the browser
- PKCE S256 + loopback (`signin.rs`), refresh token in Credential Manager, access token in memory, one refresh at a
  time (`account.rs`). Only `invalid_grant` signs out. Password sign-ins are refused (404 `sign_in_in_browser`).
- **Open:** a 401 retry resends a POST body; a 401 on a fresh token's retry still reaches the page; absolute-URL calls
  with no page bearer get no account token; the dead stand-in path is not checked against the SPA's real sync calls.
- **Not checked:** real accounts' `/oauth2/authorize` for `ols-desktop`; a browser sign-in.
## Earlier
- #19: lab scripts use `com.onelifestack.desktop.lab/` and delete (and FAIL on) any `com.onelifestack.desktop/settings/*`
  a run created (**your call**). `wincheck/desk.ps1` (desktop-pipeline) still needs `OLS_CRED_PREFIX`. Notifications:
  Windows' settings decide.
## Checks
- 2026-12-06, issue #29 (real SPA 96ef6c23 in `dist/`): `cargo test --workspace` 241 + 1 passed; clippy clean;
  `npm run test:js` 42/42; independent review's findings fixed (above). Not run: wincheck `--lab`, accountcheck, installcheck (windows beside your install).
- 2026-12-06, issue #28 (real SPA 96ef6c23 in `dist/`): `cargo test --workspace` 225 + 1 passed; clippy clean;
  `npm run test:js` 41/41; `npm run tauri build --bundles nsis` built the 0.3.0 installer with the new hook (makensis
  accepted it; unsigned, kept here, handed to nobody). Independent review of the diff: no blocking finding; its
  failed-write, unreadable-copy and 504 points are fixed above.
- Not run: update proof (above); `wincheck`, `--lab`, accountcheck, installcheck `--signin-exe` (each opens windows
  beside your live install); `desk gate` (needs approval in worker sessions); CI: not seen from here.
- Last update proof that ran: 0.1.0 → 0.1.1 (2026-12-02), 7/10, 0 failed, 3 not checked (toasts).
## Known limits
- A native toast answered in the window stays in Action Center. Two reminders due at once with the same words: a
  toast's press goes to the first pop-up.
- Bridge: `fetch` only, 30 s timeout, abort doesn't cancel, no body cap; its fake-server tests run one at a time.
## Waiting on the owner
- The update proof (a clean Windows user); code signing; Windows notifications on for the app (toast proof); an import
  of the old vault's screen time (app repo); a snapshot account.
