# Status (2026-12-01)
## Resume here
Phase 1 (shell and the SPA) done on `feat/shell`. Next: phase 2, sign in and device (plan 5).
## Checked (on the Predator, 2026-12-01)
- `scripts/fetch-spa.sh` end to end: fetched 5fe69832 (SPA_COMMIT), `npm ci`, `build:device`, `dist/` filled.
- `cargo test --workspace`: 19 passed, 0 failed, 0 skipped.
- `npm run tauri build -- --bundles nsis`: `OneLifeStack_0.1.0_x64-setup.exe` (9.4 MiB, unsigned), local build.
- `lab/wincheck.mjs` on the local release exe, scratch webview profile: 10/10. Welcome at `/welcome`;
  `GET /api/auth/me` through the bridge answers 401 from the homelab snapshot; a second launch exits and the first
  copy keeps running; Welcome again after a restart. Pictures looked at (lab/shots, not committed). No console errors.
## Not checked
- clippy: not installed on the Predator's toolchain; CI runs it.
- `scripts/fetch-spa.ps1`: written for 5.1 and 7, not run here (blocked by local permissions); CI's installer job runs it.
- CI itself: never run (not pushed). The installer job needs the `OLS_SPA_TOKEN` secret.
- `desk gate --no-build`: not run (blocked by local permissions). The gate rules that apply are cargo tests instead
  (CSP without eval, drag and drop off, per-user NSIS, `core:default`, one copy).
- Tray menu by hand (Open, Quit), close-to-tray, installing the setup, dark mode, scaling. The canvas page could not be
  opened from here, so the look comes from the plan, the SPA and the brief.
## Known limits (phase 1)
- The bridge sends text bodies only (no file uploads yet) and keeps the cookie session in memory: signing in lasts
  until Quit. Phase 2 moves to a bearer token in Credential Manager.
- CSP leaves out `'wasm-unsafe-eval'` (the pipeline gate refuses any "unsafe-eval" text). The vault's wasm may need
  it in phase 2: settle that with the pipeline first.
- The pinned SPA does not read `VITE_OLS_SHELL` yet; the scripts set it anyway.
## Waiting on the owner
- CI secret `OLS_SPA_TOKEN` (fine-grained, Contents: read on onelifestack-app only).
- Code signing (builds are unsigned previews).
