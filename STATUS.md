# Status (2026-12-06)
## Issue #30: the one-time import of the old screen time
- SPA → onelifestack-app develop 28d130ad (import card #790, `device_unlinked` #791). The card reads the old vault
  IndexedDB (same origin), unlocks it in the page, first pulls through `/api/devices` + `/api/everyday/` (bridged
  already). Read, not run: the web diff between the pins adds no new API path, worker or native call.
- **Not run, by hand on a clean Windows user** (installcheck has no vault journey): 0.1.2 with screen time → this
  build → sign in → card → recovery code → history, no card after restart. WebAuthn PRF in WebView2: **not checked**.
- `device_unlinked` (server only at this pin; the page doesn't act on it): native still signs out only on `invalid_grant`.
## Issue #28 (review fixes for PR #27; with it, closes #26)
- **I1, signed-out usage kept:** the tracker's outbox waits in `screen-time.bin` in the app's local data folder,
  encrypted for this Windows user (DPAPI); written once a minute when it changed, at a take, at Quit and at a Windows
  shutdown, deleted when empty. The next start reads it back; a sign-in nudges the page again. Test: record, restart,
  sign in, delivered. A lab build keeps its own file (`screen-time-com-onelifestack-desktop-lab.bin`), deleted with
  the lab's targets. A write that fails removes the old copy (else hours the page took could come back as new); a copy
  that can't be read is set aside (`.bin.unreadable`), never deleted. A batch the page took but didn't ack comes back
  under its id, which the page skips (it keeps the last id it stored). **Limit:** what waited goes to whichever account
  signs in next on this computer.
- **I2, old copy still running:** the hook now also runs before install: it waits up to 10 s for 0.1.2's exe, then
  (silent or `/P` update: at once; by hand: after an OK) closes it through Restart Manager, or stops the setup. If the
  old exe still can't go after install, its shortcuts and autostart value go anyway. Both builds' exe is
  `onelifestack-desktop.exe` (test). **The hook has passed its source test only; see Checks for the build.**
- **M1:** `/api/everyday/` counts as sync. With the account's token, a 401 ends the sign-in only when accounts refuses
  the refresh (`invalid_grant`); a fresh token refused again reaches the page and the sign-in stays (p1c's open item).
- **M2:** a new device from the list takes the signed-in account. **M3/M4:** result pages in Classic; new name. 410
  `claimer_gone` reaches the page untouched (test).
- **M5:** `lab/signinlab.mjs` holds the sign-in journey (planted refresh token, restart, register, Sign out, then an
  unlink from another device: asked to sign in again, nothing erased, registered again). installcheck
  (`--signin-exe`), wincheck `--lab` and accountcheck all run it; `npm run test:js` tests its fake servers. **Not
  ported** (no screens to check against): the old `--lab` journey's recovery file, toasts in Action Center, ended
  session, another account, Quit's last take and relay checks; `--vault-era` keeps it, failing at the password step.
- **Refresh reuse (accounts' 30 s window):** racing refreshes share one call; a lost reply (no answer, or a 5xx with
  no code such as a proxy's 504) is sent again after 0.5 s, inside the window (10 s timeout). **Limit:** accounts unreachable for longer than ~30 s right after a
  rotation it applied ends the sign-in (the retried old token is refused).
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
- **Your call: no native wipe.** Nothing native erases; a lost computer is not wiped when you unlink it.
- API base stays the homelab snapshot (`:8445`). Offline: `olsnetwork` → "Offline · showing what's on this computer".
- **Known limits:** accounts down: not re-checked in a window. Toast press with the new name: not checked (Windows
  notifications are off for the app on this computer).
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
## Checks
- 2026-12-06, #30 (`fetch-spa:ps` built 28d130ad into `dist/`): `cargo test --workspace` 225 + 1 passed; clippy clean;
  `npm run test:js` 41/41. No installer built; no install, update or window run as ompra.
- Last update proof that ran: 0.1.0 → 0.1.1 (2026-12-02), 7/10, 0 failed, 3 not checked (toasts).
- 2026-12-06, issue #28 (real SPA 96ef6c23 in `dist/`): `cargo test --workspace` 225 + 1 passed; clippy clean;
  `npm run test:js` 41/41; `npm run tauri build --bundles nsis` built the 0.3.0 installer with the new hook (makensis
  accepted it; unsigned, kept here, handed to nobody). Independent review of the diff: no blocking finding; its
  failed-write, unreadable-copy and 504 points are fixed above.
- Not run: update proof (above); `wincheck`, `--lab`, accountcheck, installcheck `--signin-exe` (each opens windows
  beside your live install); `desk gate` (needs approval in worker sessions); CI: not seen from here.
## Known limits
- Notifications: Windows' settings decide (Settings > System > Notifications > My Digital Well Being; PR #14).
- A native toast answered in the window stays in Action Center. Two reminders due at once with the same words: a
  toast's press goes to the first pop-up.
- Bridge: `fetch` only, 30 s timeout, abort doesn't cancel, no body cap; its fake-server tests run one at a time.
## Waiting on the owner
- The update proof and #30's import journey (a clean Windows user); code signing; Windows notifications on for the app
  (toast proof); a snapshot account.
