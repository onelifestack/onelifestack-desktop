# Status (2026-12-01)
## Resume here
Phase 1 (shell and the SPA) done on `feat/shell`. Next: phase 2, sign in and device (plan 5).
## Checked (on the Predator, 2026-12-01)
- `scripts/fetch-spa.ps1` (Windows PowerShell 5.1) from an empty cache: `git init`, shallow fetch of 5fe69832
  (SPA_COMMIT), `npm ci`, `build:device`, `dist/` filled. `scripts/fetch-spa.sh` (Git Bash) too. No token locally, so the
  token path (CI only) is not exercised.
- `cargo test --workspace`: 19 passed, 0 failed, 0 skipped.
- `npm run tauri build -- --bundles nsis`: `OneLifeStack_0.1.0_x64-setup.exe` (9.4 MiB, unsigned), local build.
- `lab/wincheck.mjs` on the local release exe, scratch webview profile: 12/12. Welcome at `/welcome`;
  `GET /api/auth/me` through the bridge answers 401 from the homelab snapshot; csrf + `POST /api/auth/logout` answers
  204 (not 403; not shown that the server would refuse it without the header); a second launch exits and the first
  copy keeps running; Welcome again after a restart. Pictures looked at (lab/shots, not committed). No console errors.
- Independent review of the diff: nothing serious in the bridge or Rust. Taken: the token leaves the environment before
  the SPA's npm runs, goes to git through its environment config (no command line), masked in CI logs; installer job
  skipped for Dependabot and fork PRs; checkout keeps no credentials.
## Not checked
- clippy: not installed on the Predator's toolchain; CI runs it (own job).
- CI itself: never run (not pushed). The installer job needs the `OLS_SPA_TOKEN` secret.
- `desk gate --no-build`: not run (blocked by local permissions). The gate rules that apply are cargo tests instead
  (CSP without eval, drag and drop off, per-user NSIS, `core:default`, one copy).
- Tray menu by hand (Open, Quit), close-to-tray, installing the setup, dark mode, scaling.
- The canvas "Screen time · Desktop": not opened (the Docs connector was not permitted in this session). The look
  comes from the plan, the SPA's mark and the brief.
- Second pass (2026-12-01, later): `desk gate --no-build`, `rustup component add clippy` and the Docs connector (for the
  canvas) all needed approval this session and were not run. `cargo test` then failed before compiling: `rustc` "not
  applicable to the stable-x86_64-pc-windows-msvc toolchain" (the local toolchain is broken or mid-update; not
  repaired). The 19/19 and 12/12 above are from the first pass on this same code.
## Known limits (phase 1)
- The bridge patches `fetch` only (not XHR, EventSource, beacons or `/api` links), carries text bodies only (no file
  uploads or downloads) and has a 30 s timeout. The cookie session is in memory: signing in lasts until Quit.
  Phase 2 moves to a bearer token in Credential Manager.
- CSP leaves out `'wasm-unsafe-eval'` (the pipeline gate refuses any "unsafe-eval" text). The vault's wasm (sql.js)
  may need it in phase 2: settle that with the pipeline first.
- The pinned SPA does not read `VITE_OLS_SHELL` yet; the scripts set it anyway.
## Waiting on the owner
- CI secret `OLS_SPA_TOKEN` (fine-grained, Contents: read on onelifestack-app only).
- Code signing (builds are unsigned previews).
