# Status (2026-12-07)
## Issue #29: erase only on 401 `device_unlinked` (your rule, 2026-12-05; server signal onelifestack-app #791)
- **Erases:** any call or refresh carrying this computer's sign-in answered 401 `device_unlinked` (the device was
  unlinked from another device or a browser; a lost computer gets it at its first call back online, no sign-in needed),
  unless a Sign out here marked the device (`signed-out-here/<server>`, kept before the page's own unlink or sign-out
  goes out) or a sign-out is on its way. Then: WebView2's `ClearBrowsingDataAll` (page off on `about:blank` first),
  every token (the account sign-in too), device id, `screen-time.bin` and `.bin.unreadable`, tracking settings, open-file
  copies. The answer never reaches the page. With the mark set, `device_unlinked` only signs out.
- **Erases nothing:** a plain 401 (sign-out, password change, sign out everywhere: sign in again), a refresh's 400
  `invalid_grant` (sign in again), any 404 (`not_found` is also a missing route), a device missing from the list.
- **Crash-safe:** kept as `erase-pending` until WebView2's clear says done; a clear silent for 30 s ends the erase (the
  bridge opens, the start page loads, the mark stays) and the next start clears again. Lab builds: own profile only.
- **Your call (review):** after that timeout the page may load into a half-cleared profile and the next start's clear
  takes what a sign-in since put there; the other way (blank until WebView2 answers) may stay blank. Kept as is.
- **Limit (review, not fixed):** quit or crash between the refresh's `device_unlinked` (refresh token deleted) and the
  `erase-pending` write: nothing held will hear `device_unlinked` again, so that computer is not erased.
- **Checked against the server's code** at the pin (`npm run contractcheck`: exact body, 401 problem+json, the refresh
  swap, the server's own tests' expectations). The real server itself was not run (WSL needs approval here).
## Issue #30: the one-time import of the old screen time
- SPA → onelifestack-app develop 28d130ad (import card #790, `device_unlinked` #791). The card reads the old vault
  IndexedDB (same origin), unlocks it in the page, first pulls through `/api/devices` + `/api/everyday/` (bridged
  already). Read, not run: the web diff between the pins adds no new API path, worker or native call.
- **Not run, by hand on a clean Windows user** (installcheck has no vault journey): 0.1.2 with screen time → this
  build → sign in → card → recovery code → history, no card after restart. WebAuthn PRF in WebView2: **not checked**.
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
  the refresh (`invalid_grant`, or 401 `device_unlinked`: #29); a fresh token refused again reaches the page.
- **M2:** a new device from the list takes the signed-in account. **M3/M4:** result pages in Classic; new name.
- **M5:** `lab/signinlab.mjs` is the sign-in journey of installcheck `--signin-exe`, wincheck `--lab`, accountcheck.
- **Refresh reuse:** racing refreshes share one call; a lost reply is sent again after 0.5 s. **Limit:** accounts
  unreachable for over ~30 s right after a rotation it applied ends the sign-in. **410 `claimer_gone`** reaches the page.
## Phase 2c (0.3.0): the desktop app becomes My Digital Well Being
- **Not run, and it gates every 0.3.0 installer:** the update proof (0.1.2 → 0.3.0, `installcheck`). It needs a
  Windows user that has never had the app, signed in interactively (the app opens a window), with the 0.1.2 setup, the
  0.3.0 setup, a 0.1.2 lab exe (`npm run build:lab` at e408e48) and a 0.3.0 lab exe: `npm run installcheck -- --old
  OneLifeStack_0.1.2_x64-setup.exe --new "My Digital Well Being_0.3.0_x64-setup.exe" --lab-exe <0.1.2 lab exe>
  --signin-exe <0.3.0 lab exe>`. This worker runs as ompra, whose install is yours, and may not create a user.
  **Give nobody a 0.3.0 installer, and don't update your own copy, until that run passes.**
- SPA pinned at onelifestack-app 28d130ad (#30; was 96ef6c23), wellbeing role (`VITE_OLS_WELLBEING_HOST=tauri.localhost`); plain everyday
  store (`onelifestack-wellbeing-<userId>`), no vault, no recovery code, sync off until the page turns it on.
- Name "My Digital Well Being", 0.3.0, Classic look. Identifier stays `com.onelifestack.desktop` (same WebView data,
  Credential Manager targets, tracking answer, toast id).
- **Renamed install:** `hooks.nsh` removes the old copy after install (exe, uninstaller file never run, shortcuts,
  uninstall entry, autostart value), never a folder tree or app data. A taskbar pin of the old app breaks.
- The old vault's screen time is kept, never moved natively; the page's one-time import (#30) brings it over.
- API base stays the homelab snapshot (`:8445`). Offline: `olsnetwork` → "Offline · showing what's on this computer".
- **Known limits:** accounts down: not re-checked in a window. Toast press with the new name: not checked (Windows
  notifications are off for the app on this computer).
## Phase 1c (0.2.0): sign in once through accounts in the browser
- PKCE S256 + loopback (`signin.rs`), refresh token in Credential Manager, access token in memory, one refresh at a
  time (`account.rs`). Only `invalid_grant` (and 401 `device_unlinked`) signs out. Password sign-ins are refused (404 `sign_in_in_browser`).
- **Open:** a 401 retry resends a POST body; a 401 on a fresh token's retry still reaches the page; absolute-URL calls
  with no page bearer get no account token; the dead stand-in path is not checked against the SPA's real sync calls.
- **Not checked:** real accounts' `/oauth2/authorize` for `ols-desktop`; a browser sign-in.
- #19 (earlier): lab scripts use `com.onelifestack.desktop.lab/`, delete (and FAIL on) any owner `settings/*` a run made.
## Checks
- 2026-12-07, #29 + #791 (SPA 28d130ad), at 2a939a1: clippy clean; `npm run test:js` 43/43; `contractcheck` 14/14.
  **Not run:** cargo test, the lab build, accountcheck, `wincheck --lab`, the real server: rustc 1.100.1 panics (ICE,
  std's MIR for `BufReader::read_exact`; a one-file crate outside the repo too: the installed std is broken), debug and release, also after `cargo clean`
  (reinstall the toolchain); rustup and WSL need approval here. Review: lab-prefix guard added; the rest above.
- 2026-12-06: #29 before #791 tests 241 + 1 (no cargo result since); #28 225 + 1, 0.3.0 installer (handed to nobody).
- Last update proof that ran: 0.1.0 → 0.1.1 (2026-12-02), 7/10, 0 failed, 3 not checked (toasts).
- Not run: update proof (above); installcheck `--signin-exe`; `desk gate` (needs approval); CI: not seen from here.
## Known limits
- Notifications: Windows' settings decide (Settings > System > Notifications > My Digital Well Being; PR #14).
- A native toast answered in the window stays in Action Center. Two reminders due at once with the same words: a
  toast's press goes to the first pop-up.
- Bridge: `fetch` only, 30 s timeout, abort doesn't cancel, no body cap; its fake-server tests run one at a time.
## Waiting on the owner
- The update proof and #30's import journey (a clean Windows user); code signing; Windows notifications on for the app
  (toast proof); a snapshot account.
