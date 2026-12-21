# CLAUDE.md — onelifestack-desktop

My Digital Wellbeing for desktop (was OneLifeStack; Tauri 2, Windows first; identifier still `com.onelifestack.desktop`).
Plans: onelifestack-app `docs/superpowers/plans/2026-11-30-p5-desktop.md`, `2026-12-04-p2c-desktop-wellbeing.md`. Look:
Classic (white, blue `#1a73e8`, light by default; the OneLifeStack bar and sprout in the platform blue `#0b57d0`; dark only when the SPA's chosen theme is dark, never the OS). `desktop-pipeline` skill, but **not** on the OG Crafts kit.

## Layout
- `SPA_COMMIT`: the one pin of onelifestack-app (full commit id). `scripts/fetch-spa.ps1` / `.sh` fetch that commit into
  `.cache/onelifestack-app`, run `npm ci && npm run build:device` in `apps/web` (`VITE_OLS_SHELL=desktop`, wellbeing role:
  `VITE_OLS_WELLBEING_HOST=tauri.localhost`, accounts/SSO hosts empty) and copy
  `dist-device` to `dist/`, which Tauri embeds at compile time. `--placeholder` / `-Placeholder` puts `placeholder/` there
  instead (enough for `cargo test`). Never copy a build in by hand; change the pin.
- `src-tauri/src/bridge.rs` + `bridge.js`: the pinned SPA calls `fetch("/api/...")` on its own origin (accounts) and
  `fetch(server + "/api/...")` with a bearer (sync). The script (injected before the SPA) hands both to the `api_fetch`
  command, which sends them to the server base (default production `https://wellbeing.onelifestack.com` since 14 Dec 2026; snapshot `https://wellbeing.dev.onelifestack.com`;
  `OLS_API_BASE` in debug builds only). Only `/api/` paths, only that origin; never widen `connect-src`. Cookies stay in
  the native jar, the XSRF header and the bearer token are added natively; a page-supplied `Authorization` is always
  dropped (the page holds stand-ins). `credentials: "omit"` sends no jar cookies. Every answer is searched for every
  token held this run and redacted. Bodies are base64 both ways. `bridge.js` also shows `blob:` opens in an in-app viewer.
- `src-tauri/src/tokens.rs`: two slots. The device token (sync) is a generic credential in Windows Credential Manager,
  target `com.onelifestack.desktop/<server origin>`; the pairing token is in memory and becomes the device's when the
  SPA trades it for a cookie session (the bridge answers that trade itself, `POST /api/auth/token/session`) or this
  computer registers with it. Same-origin account calls with no page bearer and no `ols_session` in the jar carry the
  device token. Only exact stand-ins of held tokens get one. Sign-out, logout with a bearer, and a 401 forget the slot.
  Tests never write under the app's own target name. Every target comes from `tokens::prefix()`: debug builds take
  `OLS_CRED_PREFIX` (the lab sets `com.onelifestack.desktop.lab/`, `lab/creds.mjs`, and deletes it after); at start,
  loopback leftovers (`127.0.0.1:*`/`localhost:*` token, device-id, device-account, refresh, signed-out-here) under the
  app's own prefix go.
- `src-tauri/src/signin.rs` + `account.rs` (plan p1c): sign-in through accounts (`https://accounts.onelifestack.com`; snapshot `https://accounts.dev.onelifestack.com`,
  `OLS_ACCOUNTS_BASE` in debug builds only), public client `ols-desktop`, PKCE S256 + loopback `127.0.0.1:0/callback`,
  5 min wait; the page calls `account_sign_in` (desktop.js draws "Sign in with your browser" over `/login`, `/register`;
  the bridge refuses password sign-ins with 404 `sign_in_in_browser`). Refresh token in Credential Manager
  `<prefix>refresh/<accounts origin>`, access token in memory; one refresh at a time (rotation: a reused one ends the
  sign-in); only `invalid_grant` (or Credential Manager refusing a rotation) signs out. Same-origin account calls, and
  calls with a stand-in that matches no slot, carry the access token, cookie session or not (one retry after a 401); no
  token now fails the call as "network", never bare. Logout: `DELETE /api/auth/session`, then tokens. `olsaccount`.
- `src-tauri/src/files.rs`: vault files the webview can't show open in their default app after a native confirm; the
  copy lives in `<local app data>/open-files/<pid>/`, deleted at Quit and at start.
- `src-tauri/src/tracker.rs` (pure, tested with recorded samples), `tracker_win.rs` (Win32), `tracking.rs` (5 s loop,
  `tracker_take` pull + `tracker_settings`): see STATUS.md for the rules and the page's contract. Apps to ignore live
  in Credential Manager (`com.onelifestack.desktop/settings/ignored-apps`).
- `src-tauri/src/nav.rs`: the window loads only the app's origin; public http(s) pages and new windows open in the
  system browser after a native confirm ("Open <host> in your browser?", dialog plugin from Rust, one at a time, at
  most one every 2 s); this computer, the local network and other schemes go nowhere.
- Tracking is off until the person allows it (`settings/tracking` in Credential Manager; a native confirm with exactly
  `tracker::NOTICE` at start, the tray's "Turn on tracking…", the page's `tracker_ask_consent`; only the confirm's answer
  counts). A pause is kept there too (`settings/paused-until`). `tracker_status` gives the page `{consent, pausedUntil}`;
  after an answer or a pause starting/ending the window gets `olstracking`.
  Quit and a Windows shutdown (`endsession.rs`) close the open session and wait ≤ 3 s for the page's last take.
- `src-tauri/src/desktop.js` (after bridge.js, before the SPA): `Notification` becomes a Windows toast (`toast.rs`)
  with the page pop-up's buttons, and a press presses that button; Windows input reaches the SPA's activity as a
  window `mousemove` (`presence.rs`); `olsnetwork` from bridge.js shows the "Offline" note. Tested by `npm run test:js`.
- Installs for all users (`perMachine`, admin prompt) in `C:\Program Files\OneLifeStack\MyDigitalWellBeing` (owner,
  14 Dec 2026; `hooks.nsh` swaps Tauri's default folder; a picked, `/D=` or remembered one stays) and removes the per-user
  copy of 0.3.x and before the same way as the old "OneLifeStack" one.
- Setup: `src-tauri/installer/installer.nsi` = Tauri CLI 2.13.0's NSIS template + five `MDW:` blocks (one click, as
  Dispatch's; `/WIZARD` for the full one); re-copy it on a CLI bump (`lab/js/installer.test.mjs`). Versions only go up
  from 0.2.1 (owner reset 21 Dec; v0.3.0/v0.4.0 are hidden drafts: never publish them).
- `src-tauri/windows/hooks.nsh`: before install, waits for (then closes) a running old copy; after install, removes the old "OneLifeStack" copy (exe, uninstaller file (never run),
  shortcuts, uninstall entry, Run value; never app data) once the new shortcut exists. installcheck: not run yet (STATUS).
- `src-tauri/src/revoke.rs`: a plain sync 401 on this computer's sign-in forgets it and reloads, erasing nothing. Issue
  #29: a 401 `device_unlinked` (onelifestack-app #791) on any call or refresh with this computer's sign-in erases
  (WebView2 clear, tokens, device id, outbox file and its `.unreadable`, settings); never a 404 or a list. A Sign out
  **here** keeps all: the bridge marks the device id (`<prefix>signed-out-here/<origin>`) before its own unlink or
  sign-out, and a mark (or a sign-out on its way) turns `device_unlinked` into a plain sign-out (the page gets a plain
  401). The erase is kept as `<prefix>erase-pending` before any token goes (#36), until WebView2's clear is done, and
  resumes at start; the bridge sends nothing meanwhile (the erase runs on its own thread, #37). Not cleared in 30 s,
  or its mark stuck on "all": locked ("Finishing…", shown again on reload, no sign-in), retried. Lab builds keep open-file copies in `lab/open-files`.
- Capabilities (app manifest in `build.rs`): the window gets only `allow-` `api-fetch`, `open-file`, `tracker-take`,
  `tracker-settings`, `tracker-status`, `tracker-ask-consent`, `reminder-toast`, `account-sign-in`, `tracker-pause` (Home's Pause for 1 hour,
  only while allowed), `startup-status`, `startup-set` (Open when Windows starts, `startup.rs`); no `core:default` or plugin permissions.
- `src-tauri/src/tray.rs`: today's total, Pause tracking for 1 hour / Resume (or Turn on tracking…), Apps to ignore…,
  Open, Quit, then the line "Part of OneLifeStack". Closing the window hides it to the tray; tracking, sync, presence and reminders go on until Quit.
- `tauri-plugin-autostart`: registered with `--minimized`; turned on or off only by the person's switch (onboarding's last
  step, Settings → This computer) through `startup_set`; the window has no plugin permission. One
  running copy (single-instance). The window is `"create": false`, built in `setup()` so the bridge script is attached.

## Checks
- `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` (needs `dist/`: fetch-spa first).
- Window check on Windows: `npm run wincheck` (`lab/wincheck.mjs`) against a built exe, with one restart; `--lab <debug
  exe>` adds the token's restart check and the phase 4 journey against local fake servers
  (`cargo build -p onelifestack-desktop --features custom-protocol`); `npm run installcheck -- ... --signin-exe <debug
  exe>` checks the sign-in outlives a restart (lab prefix, fake accounts); `npm run test:js` tests `desktop.js`.
  `--lab`, accountcheck and installcheck `--signin-exe` share `lab/signinlab.mjs` (fake accounts with #791's answers); wincheck
  `--vault-era` is the old, unported password journey (STATUS.md); `npm run contractcheck`: #791's answer vs the pin.
- `desk gate --no-build` from desktop-pipeline: the kit, app.json/tokens, commit-email and typecheck/vitest checks don't
  apply (no kit, no own React code, OneLifeStack identity, per-user NSIS: this app is per-machine by the owner's choice); the rest do (drag and drop, one copy, pinned
  actions, read-only token, STATUS/CLAUDE length, no tracked secrets). Its "unsafe-eval" and `core:default` rules do
  not fit this app: the CSP needs `'wasm-unsafe-eval'` (sql.js) and the window has no `core:default` (issue #3); the
  cargo tests check both instead (no plain `'unsafe-eval'`, only `allow-api-fetch`).

- **Clean machine** (`.github/workflows/clean-windows.yml`, by hand or on PRs touching setup, updates, the erase or the lab):
  `lab/cleancheck.mjs` installs, opens, updates and uninstalls the all-users build on a throwaway GitHub Windows, then
  accountcheck runs. Never run cleancheck on a person's computer. installcheck still looks for per-user installs.
- `update.rs` starts the setup through `ShellExecuteExW`: it asks for administrator rights, which CreateProcess can't (740).

## Rules
- PRs into `develop`; never `main`. Unsigned preview builds until the owner sets up signing; never sign or upload.
- The tracker records exe and product names only: never window titles, screen contents or keystrokes (a test checks
  the sources). Nothing about usage goes to a plain file: it waits in memory until the page takes it, and its only copy
  on disk is `screen-time.bin` in app local data, DPAPI-encrypted for the Windows user (issue #28; lab builds: own name).
- Secrets (data key, app token) go to Windows Credential Manager, never plain files.
