# Status (2026-12-01)
## Resume here
Phase 1 (shell and the SPA) plus the review fixes (issue #3) on `feat/issue-3`, which carries `feat/shell` and replaces
PR #2. Next: phase 2, sign in and device (plan 5).
## Fix 1 proof: the vault works in the window (Predator, 2026-12-01)
- `lab/accountcheck.mjs` on the local release exe (CSP with `'wasm-unsafe-eval'`), scratch webview profile, against
  https://homelab.tail38d2ad.ts.net:8445: Welcome, Create account, the register form (name, a throwaway
  `desktop-check+1796096677454@example.com`, random password never kept), then the vault set-up "Step 1 of 6 · What it
  does", Continue, "Your recovery words" with 12 real words (picture looked at), "I've written them down", words 3, 7
  and 11 typed, Continue, and the next screen is "Unlock with this computer" (the passkey offer). 6/6, no console
  errors or warnings.
- Control: the same exe built with the old `script-src 'self'` refuses `WebAssembly.compile` in the page ("violates
  the following Content Security policy directive ... 'unsafe-eval' is not an allowed source"). The fixed build
  compiles it. Both are now in `lab/wincheck.mjs`.
- A second sign-up was not possible afterwards: the homelab server's `/register` then answered "invite-only", so
  `accountcheck` needs an invite (or an open server) to run again.
## Checked (on the Predator, 2026-12-01, this branch)
- `cargo test --workspace`: 32 passed, 0 failed, 0 skipped.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean (clippy is installed now).
- `lab/wincheck.mjs` on the release exe: 20/20. Per start: Welcome; `/api/auth/me` 401 through the bridge; csrf +
  POST 204; WebAssembly compiles; a non-UTF-8 POST body goes through the bridge; an absolute
  `https://homelab...:8445/api/auth/me` with a page bearer goes through the bridge (401: the page's bearer is dropped,
  no token stored); `https://example.com` refused by the CSP. One copy; Welcome after a restart. The window gets only
  `allow-api-fetch` (no `core:default`) and the bridge works with that.
- `scripts/fetch-spa.sh` from an empty cache (Git Bash): `dist/` with the SPA at 5fe69832.
## How the bridge works now
- Takes `/api/...` on the app origin and absolute URLs that begin with exactly the server's origin plus `/`; any other
  origin, user info, port or scheme is refused in Rust. `connect-src` is unchanged (no server in it).
- The page's `Authorization` is always dropped. When the page sent a bearer, the native side sends its own token from
  `TokenStore` (in memory). It is captured from a 2xx answer to `POST /api/auth/token` or `/api/auth/token/refresh`
  and cleared by `DELETE /api/auth/session`. The answer body still reaches the page unchanged (the pinned SPA keeps
  the token in its config and checks its `sid` claim; hiding it is phase 2 work, with the SPA).
- Bodies are base64 both ways. `Location` and `Content-Disposition` pass through; `Set-Cookie` never does.
## Not checked
- Sync end to end (connect, push, pull) in the window: the SPA's sync was not run against the server. Unit tests cover
  the token swap against a local fake server.
- The navigation guard and new-window handling in the real window (they would open the system browser on the
  owner's desktop); unit tests cover the decision. Start with `--minimized` (hidden in the tray) by hand.
- `desk gate --no-build`: not run. Its `unsafe-eval` and `core:default` rules were written for the old setup: the
  CSP now has `'wasm-unsafe-eval'` and the window has no `core:default`, both by the owner's instruction (issue #3).
- Tray menu by hand, close-to-tray, installing the setup, dark mode, scaling. CI: cannot start (org billing).
## Known limits
- The token store is in memory: after Quit the stored token is gone, the SPA's copy is dropped by the bridge, so sync
  answers 401 ("signed out") until a sign-in again. Phase 2: Credential Manager.
- The bridge patches `fetch` only (not XHR, EventSource, beacons or `/api` links); 30 s timeout.
- The pinned SPA does not read `VITE_OLS_SHELL` yet; the scripts set it anyway.
## Waiting on the owner
- CI secret `OLS_SPA_TOKEN` (fine-grained, Contents: read on onelifestack-app only); org billing for hosted CI.
- Code signing (builds are unsigned previews).
