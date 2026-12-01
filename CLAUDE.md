# CLAUDE.md — onelifestack-desktop

OneLifeStack for desktop (Tauri 2, Windows first). Plan: onelifestack-app `docs/superpowers/plans/2026-11-30-p5-desktop.md`;
look: canvas "Screen time · Desktop" (Figtree + Newsreader, green `#2f6b4a` on `#f2f7f1`, the sprout mark).
Worked with the `desktop-pipeline` skill, but in the OneLifeStack look: this app is **not** on the OG Crafts kit.

## Layout
- `SPA_COMMIT`: the one pin of onelifestack-app (full commit id). `scripts/fetch-spa.ps1` / `.sh` fetch that commit into
  `.cache/onelifestack-app`, run `npm ci && npm run build:device` in `apps/web` (`VITE_OLS_SHELL=desktop`) and copy
  `dist-device` to `dist/`, which Tauri embeds at compile time. `--placeholder` / `-Placeholder` puts `placeholder/` there
  instead (enough for `cargo test`). Never copy a build in by hand; change the pin.
- `src-tauri/src/bridge.rs` + `bridge.js`: the pinned SPA calls `fetch("/api/...")` on its own origin (accounts) and
  `fetch(server + "/api/...")` with a bearer (sync). The script (injected before the SPA) hands both to the `api_fetch`
  command, which sends them to the server base (default the homelab snapshot `https://homelab.tail38d2ad.ts.net:8445`;
  `OLS_API_BASE` in debug builds only). Only `/api/` paths, only that origin; never widen `connect-src`. Cookies stay in
  the native jar, the XSRF header and the bearer token are added natively; a page-supplied `Authorization` is always
  dropped (the page holds stand-ins). `credentials: "omit"` sends no jar cookies. Every answer is searched for every
  token held this run and redacted. Bodies are base64 both ways. `bridge.js` also shows `blob:` opens in an in-app viewer.
- `src-tauri/src/tokens.rs`: two slots. The device token (sync) is a generic credential in Windows Credential Manager,
  target `com.onelifestack.desktop/<server origin>`; the pairing token is in memory and becomes the device's only when
  this computer registers with it (`POST /api/devices`). Sign-out, logout with a bearer, and a 401 forget the slot.
  Tests never write under the app's own target name.
- `src-tauri/src/nav.rs`: the window loads only the app's origin; public http(s) pages and new windows open in the
  system browser after a native confirm ("Open <host> in your browser?", dialog plugin from Rust, one at a time, at
  most one every 2 s); this computer, the local network and other schemes go nowhere.
- Capabilities: the window gets `allow-api-fetch` only (app manifest in `build.rs`); no `core:default`.
- `src-tauri/src/tray.rs`: Open, Quit. Closing the window hides it to the tray.
- `tauri-plugin-autostart` is registered with `--minimized` (start hidden in the tray) and never enabled; the window
  has no permission for it (onboarding, phase 2).
- One running copy (`tauri-plugin-single-instance`). The window is declared with `"create": false` and built in
  `setup()` so the bridge script is attached.

## Checks
- `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` (needs `dist/`: fetch-spa first).
- Window check on Windows: `lab/wincheck.mjs` (see the file) against a built exe, with one restart; `--lab <debug exe>`
  adds the token's restart check against a local fake server (`cargo build -p onelifestack-desktop --features custom-protocol`);
  `lab/accountcheck.mjs` signs up a throwaway account and goes past the recovery words (needs a server open to sign-ups;
  it refuses a server with no owner yet unless `--may-own`).
- `desk gate --no-build` from desktop-pipeline: the kit, app.json/tokens, commit-email and typecheck/vitest checks don't
  apply (no kit, no own React code, OneLifeStack identity); the rest do (drag and drop, per-user NSIS, one copy, pinned
  actions, read-only token, STATUS/CLAUDE length, no tracked secrets). Its "unsafe-eval" and `core:default` rules do
  not fit this app: the CSP needs `'wasm-unsafe-eval'` (sql.js) and the window has no `core:default` (issue #3); the
  cargo tests check both instead (no plain `'unsafe-eval'`, only `allow-api-fetch`).

## Rules
- PRs into `develop`; never `main`. Unsigned preview builds until the owner sets up signing; never sign or upload.
- The tracker (phase 3) records exe and product names only: never window titles, screen contents or keystrokes.
- Secrets (data key, app token) go to Windows Credential Manager, never plain files.
