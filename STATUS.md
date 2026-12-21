# Resume here (2026-12-21)
- **0.2.1 is the public Windows preview** (pre-release, 21 Dec; SHA-256 `b4190a23…f9c6`), linked from
  wellbeing.onelifestack.com/about. The owner set the number back from 0.4.x to match the Chrome extension (nobody had
  0.3.0/0.4.0 installed): **v0.3.0 and v0.4.0 are drafts now (hidden, not deleted); never publish them again**, or the
  update check offers them to 0.2.1. A computer with either must uninstall it first (the setup stops on a downgrade).
- **One-click setup (#54):** `src-tauri/installer/installer.nsi` is Tauri CLI 2.13.0's template with five `MDW:` blocks
  (as OGCrafts' Dispatch): a plain double-click shows a 400×240 white card, installs, opens the app; `/WIZARD` gives the
  full setup; `/S`, `/P` and updates are untouched. **Bumping `@tauri-apps/cli` means re-copying the template** and
  re-applying the blocks (`lab/js/installer.test.mjs` fails until then). Pictures: `scripts/make-installer-art.mjs`.
  Checked on clean Windows (`lab/oneclickcheck.mjs`, 6/6, screen pictures as an artifact); the 0.3.0 rename check left
  the workflow with #55 (`lab/renamecheck.mjs` kept).
- **Not checked:** a person answering Windows' administrator question; a real browser sign-in on a clean machine;
  issue #33's erase lab (needs a Windows test user). **Signing / Microsoft Store:** researched 21 Dec, owner: not now.

# Before (2026-12-15)
- 0.3.0 published 15 Dec after PR #50 (updates need administrator rights: ShellExecuteExW, not CreateProcess).

# Before (2026-12-08)
- **MVP code is merged into `develop`** (2b5e105: #35 erase on 401 `device_unlinked`; #38 its review fixes). Nothing is released.
- **Left for the MVP: #33's Windows erase lab.** Run `wincheck --lab` and accountcheck, the "Finishing…" screen, and WebView2 going to `about:blank` on page load. It needs **a Windows test user or machine from the owner**: never install, update or uninstall anything under the `ompra` user.
- **Follow-up:** #37 (minor).
- Build and Rust tests run on the homelab with `CARGO_TARGET_DIR=~/.cache/desktop-target` (/tmp is a small tmpfs). Windows checks run on the Predator over SSH; keep runs short.
- The Android side of the MVP is done (onelifestack-android STATUS.md "Resume here").

# Status (2026-12-07)
## Issue #37: erase follow-ups (minor, from the PR #35 re-review)
- (1) the bridge's pending mark tries 3 times with no wait on the call's thread; `revoke` shuts the bridge, then erases
  on a thread of its own (an erase resumed at start stays in setup(), before the consent ask); (2) a reload while
  "Finishing…" is shown puts the text back (`on_page_load` → `revoke::page_loaded`); (3) a failed switch to "page only"
  whose mark can't be deleted keeps the app locked until either works (`settle_mark`, on the mark as read back).
  **"Page only"** keeps the native sign-in (tokens) at the next start, but that start clears the WebView profile
  again: page data of a sign-in made since that hasn't synced is lost.
- Review of PR #38: the "Finishing…" flag is decided under one lock (only the erase's thread sets it); while the bridge
  is shut the window refuses the app's pages and a load of one goes back to `about:blank`; an answer arriving during
  an erase stores no token, pairing or device id. **Not seen on Windows.**
- SPA → onelifestack-app develop 3b364f21 (#792/#793: the web app erases on `device_unlinked`; the page never gets
  one from the bridge, test `the_page_never_gets_device_unlinked`).
## Issue #29: erase only on 401 `device_unlinked` (your rule, 2026-12-05; server signal onelifestack-app #791)
- **Erases:** any call or refresh carrying this computer's sign-in (and the app's own `/api/auth/me`) answered 401
  `device_unlinked`, unless a Sign out here marked the device (`signed-out-here/<server>`) or a sign-out is on its way.
  Then: WebView2's `ClearBrowsingDataAll` (page off on `about:blank` first), every token, device id, `screen-time.bin`
  and `.bin.unreadable`, tracking settings, open-file copies. That answer never reaches the page.
- **Erases nothing:** a plain 401 (sign in again), a refresh's 400 `invalid_grant`, any 404, a device missing from the
  list. **By contract (#36 ruling 6):** a plain 401 now and an unlink later erases only if a call or refresh carrying
  this computer's sign-in then gets `device_unlinked`; signed out with nothing held, the computer never hears of it.
- **#36 (review of PR #35):** (1) judged → `erase-pending` kept → tokens deleted → erase, on every path (the refresh no
  longer deletes its token itself); (2) the mark is tried 3 times; not kept, the erase goes on and a dialog says it may
  need repeating; (3) the clear asks the controller's CoreWebView2 and retries (0.5→8 s) within 30 s, on its own
  thread; (4) not cleared in 30 s: locked, never the start page: the bridge stays shut, no sign-in, the window says
  "Finishing removing this computer's data, try again shortly", retried every 60 s and at the next start; (5) a
  `device_unlinked` that erases nothing (Sign out here) reaches the page as a plain 401 problem (also a token replaced
  meanwhile, a little wider than the ruling). **Accepted (ruling 7):** the race the review named #7, kept as is (its
  text wasn't readable from this worker). The "Finishing…" screen and the dialog: **not seen in a window**.
- **Checked against the server's code** at the pin (`npm run contractcheck`). The real server itself was not run.
## Issue #30: the one-time import of the old screen time
- SPA → onelifestack-app develop 28d130ad (import card #790, `device_unlinked` #791); no new API path or native call.
- **Not run, by hand on a clean Windows user:** 0.1.2 with screen time → this build → sign in → card → recovery code →
  history, no card after restart. WebAuthn PRF in WebView2: **not checked**.
## Issue #28 (review fixes for PR #27; with it, closes #26)
- **I1:** signed-out usage waits in `screen-time.bin` (DPAPI, this Windows user), read back at start. **Limit:** it goes
  to whichever account signs in next here. **I2:** the hook waits ≤ 10 s for 0.1.2's exe, then closes it (Restart
  Manager) or stops the setup; source test only. **M1:** `/api/everyday/` is sync. **M2:** a new device from the list
  takes the signed-in account. **M5:** `lab/signinlab.mjs` is the shared sign-in journey.
- **Refresh reuse:** racing refreshes share one call; a lost reply is sent again after 0.5 s. **Limit:** accounts
  unreachable for over ~30 s right after a rotation it applied ends the sign-in. **410 `claimer_gone`** reaches the page.
## Phase 2c (0.3.0): the desktop app becomes My Digital Wellbeing
- **Not run, and it gates every 0.3.0 installer:** the update proof (0.1.2 → 0.3.0, `installcheck`). It needs a
  Windows user that has never had the app, signed in interactively (the app opens a window), with the 0.1.2 setup, the
  0.3.0 setup, a 0.1.2 lab exe (`npm run build:lab` at e408e48) and a 0.3.0 lab exe: `npm run installcheck -- --old
  OneLifeStack_0.1.2_x64-setup.exe --new "My Digital Wellbeing_0.3.0_x64-setup.exe" --lab-exe <0.1.2 lab exe>
  --signin-exe <0.3.0 lab exe>`. This worker runs as ompra, whose install is yours, and may not create a user.
  **Give nobody a 0.3.0 installer, and don't update your own copy, until that run passes.**
- SPA pinned at onelifestack-app 3b364f21 (#37; was 28d130ad), wellbeing role (`VITE_OLS_WELLBEING_HOST=tauri.localhost`); plain everyday
  store (`onelifestack-wellbeing-<userId>`), no vault, no recovery code, sync off until the page turns it on.
- Name "My Digital Wellbeing", 0.3.0, Classic look. Identifier stays `com.onelifestack.desktop` (same WebView data,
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
- 2026-12-07, #37 + PR #38 review fixes on the homelab (Linux, rustc 1.99.1; SPA 3b364f21): `cargo test --lib` 249 passed,
  0 failed; clippy `--all-targets -D warnings` clean (Linux cfg only); `npm run test:js` 43: 41 pass, 2 skipped
  (Windows only), 0 fail; contractcheck passed. **Not run:** Windows build/clippy, lab, wincheck, accountcheck.
- 2026-12-07, #36 at 99b3585 (SPA 28d130ad, fetched fresh; as at e87c6fb): clippy `--all-targets -D warnings`
  clean; `npm run test:js` 43/43; `contractcheck` all passed. **Not run:** cargo test (the new and changed tests
  compile under clippy but never ran), the lab build, accountcheck and `wincheck --lab` (no exe), the real server.
  `rustc 1.100.1 (20ddd0171 2026-11-25)`, the only toolchain here, panics building `rustls-native-certs` (cargo test
  and the `custom-protocol` lab build, retried): `panicked at compiler/rustc_serialize/src/serialize.rs:136:9:
  assertion failed: bytes[len] == STR_SENTINEL`, query `optimized_mir` for `BufReader<R>::read_exact::{closure#0}`.
  The installed std is broken; reinstalling it, `rustup update` or a pinned `rust-toolchain.toml` all install under
  ompra (not allowed): yours to do. Reruns at d8a4476, fa4b697 and 4917bfd (SPA 28d130ad fetched fresh): clippy
  clean, test:js 43/43, contractcheck passed; cargo test and the `custom-protocol` lab build, same panic, same crate.
  At 2e872c3 and 5f103f1: `cargo build -p rustls-native-certs` alone, same panic (code unchanged since 99b3585).
- 2026-12-06: #29 before #791 tests 241 + 1 (no cargo result since); #28 225 + 1, 0.3.0 installer (handed to nobody).
- Last update proof that ran: 0.1.0 → 0.1.1 (2026-12-02), 7/10, 0 failed, 3 not checked (toasts).
- Not run: update proof (above); installcheck `--signin-exe`; `desk gate` (needs approval); CI: not seen from here.
## Known limits
- Notifications: Windows' settings decide (Settings > System > Notifications > My Digital Wellbeing; PR #14).
- A native toast answered in the window stays in Action Center. Two reminders due at once with the same words: a
  toast's press goes to the first pop-up.
- Bridge: `fetch` only, 30 s timeout, abort doesn't cancel, no body cap; its fake-server tests run one at a time.
## Waiting on the owner
- The update proof and #30's import journey (a clean Windows user); code signing; Windows notifications on for the app
  (toast proof); a snapshot account.
