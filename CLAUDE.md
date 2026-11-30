# CLAUDE.md — onelifestack-desktop

OneLifeStack for desktop (Tauri 2, Windows first). Plan: onelifestack-app `docs/superpowers/plans/2026-11-30-p5-desktop.md`;
look: canvas "Screen time · Desktop" (Figtree + Newsreader, green `#2f6b4a` on `#f2f7f1`, the sprout mark).
Worked with the `desktop-pipeline` skill, but in the OneLifeStack look: this app is **not** on the OG Crafts kit.

## Layout
- `SPA_COMMIT`: the one pin of onelifestack-app (full commit id). `scripts/fetch-spa.ps1` / `.sh` fetch that commit into
  `.cache/onelifestack-app`, run `npm ci && npm run build:device` in `apps/web` (`VITE_OLS_SHELL=desktop`) and copy
  `dist-device` to `dist/`, which Tauri embeds at compile time. `--placeholder` / `-Placeholder` puts `placeholder/` there
  instead (enough for `cargo test`). Never copy a build in by hand; change the pin.
- `src-tauri/src/bridge.rs` + `bridge.js`: the pinned SPA calls `fetch("/api/...")` on its own origin. The script
  (injected before the SPA) hands those to the `api_fetch` command, which sends them to the server base
  (`OLS_API_BASE`, default the homelab snapshot `https://homelab.tail38d2ad.ts.net:8445`). Only `/api/` paths, only
  that origin; cookies stay in the native jar (the page never sees Set-Cookie), the XSRF header is added natively. Text
  bodies only (no file uploads yet). Phase 2 replaces the cookie session with a bearer token in Credential Manager.
- `src-tauri/src/tray.rs`: Open, Quit. Closing the window hides it to the tray.
- `tauri-plugin-autostart` is registered and never enabled; the window has no permission for it (onboarding, phase 2).
- One running copy (`tauri-plugin-single-instance`). The window is declared with `"create": false` and built in
  `setup()` so the bridge script is attached.

## Checks
- `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` (needs `dist/`: fetch-spa first).
- Window check on Windows: `lab/wincheck.mjs` (see the file) against a built exe, with one restart.
- `desk gate --no-build` from desktop-pipeline: the kit, app.json/tokens, commit-email and typecheck/vitest checks don't
  apply (no kit, no own React code, OneLifeStack identity); the rest do (CSP, drag and drop, per-user NSIS,
  `core:default`, one copy, pinned actions, read-only token, STATUS/CLAUDE length, no tracked secrets).

## Rules
- PRs into `develop`; never `main`. Unsigned preview builds until the owner sets up signing; never sign or upload.
- The tracker (phase 3) records exe and product names only: never window titles, screen contents or keystrokes.
- Secrets (data key, app token) go to Windows Credential Manager, never plain files.
