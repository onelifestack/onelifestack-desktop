# Status (2026-12-01)
## Owner, read first
- The homelab snapshot (https://homelab.tail38d2ad.ts.net:8445) had no owner. The account check's sign-up screen said
  "You'll be the owner of this server", so the throwaway `desktop-check+1796096677454@example.com` is now its owner,
  with a random password nobody kept. Sign-up there is now invite-only. Resetting the snapshot's database (or the
  owner's password) is needed before anyone else can own it. The server can reserve owner setup with
  `OLS_OWNER_EMAIL` (onelifestack-app docs/API.md). `lab/accountcheck.mjs` now stops at an ownerless server unless
  `--may-own` is passed.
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
  `accountcheck` needs an invite (or an open server) to run again. It ran on the build before the review fixes below
  (token stand-in, narrower navigation); it was not re-run on the final build.
## Checked (on the Predator, 2026-12-01, this branch, final build)
- `cargo test --workspace`: 42 passed, 0 failed, 0 skipped.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean (clippy is installed now).
- `lab/wincheck.mjs` on the release exe: 26/26 (also: a `blob:` page in an iframe loads, so file previews survive
  the guard). Per start: Welcome; `/api/auth/me` 401 through the bridge; csrf +
  POST 204; WebAssembly compiles; a non-UTF-8 POST body goes through the bridge; an absolute
  `https://homelab...:8445/api/auth/me` with a page bearer goes through the bridge (401: the page's bearer is dropped,
  no token stored); `https://example.com` refused by the CSP; `location.href = http://127.0.0.1:9/` refused (stays
  on `/welcome`); `window.open` returns null, still one page. One copy; Welcome after a restart. The window gets only
  `allow-api-fetch` (no `core:default`) and the bridge works with that.
- Independent review of the diff. Taken: the token-call answer gave the page the real token (a page script could
  then send it out through a browser navigation): the page now gets a stand-in without the signature; the system
  browser never gets loopback, private-range, `*.localhost`, `*.local` or single-label hosts; the app origin is
  exact per platform; a self-matching test fixed; JS drops fragments and rejects status < 200. After that: token
  calls are recognised however the path is spelled (`%74oken`, `;x`, trailing `/`), pairing's token is captured too,
  sign-out forgets the token even when the server can't be reached. Not opening the browser for loopback, private or
  100.64/10 (Tailscale) hosts goes beyond the issue's "every other http(s) URL". A second review found no way left
  for the page to get the token; its hardening was taken too (token answers fail closed, no `//` paths, HEAD on the
  pairing poll counts, a sign-out during a refresh wins); the second review read through 2442622, the commits after
  it were not reviewed again. The local-host check goes by name, not by DNS: a convenience,
  not a boundary. Left: no user-gesture
  or rate limit on opening public pages in the browser (WebView2 gives no gesture flag here); abort does not cancel
  the native request; no body size cap.
- `scripts/fetch-spa.sh` from an empty cache (Git Bash): `dist/` with the SPA at 5fe69832.
## How the bridge works now
- Takes `/api/...` on the app origin and absolute URLs that begin with exactly the server's origin plus `/`; any other
  origin, user info, port or scheme is refused in Rust. `connect-src` is unchanged (no server in it).
- The page's `Authorization` is always dropped. When the page sent a bearer, the native side sends its own token from
  `TokenStore` (in memory). It is captured from a 2xx answer to `POST /api/auth/token`, `/api/auth/token/refresh` or
  `GET /api/pair/{id}` (pairing), matched on the decoded path, and cleared before `DELETE /api/auth/session` is sent. The page gets the answer with a stand-in token: a JWT keeps its header
  and claims (the pinned SPA reads `sid`) with the signature replaced by `held-by-the-app`; anything else is replaced
  whole. The SPA stores the stand-in and sends it as its bearer; the bridge drops it and sends the real one.
- Bodies are base64 both ways. `Location` and `Content-Disposition` pass through; `Set-Cookie` never does.
## Not checked
- Sync end to end (connect, push, pull) in the window: the SPA's sync was not run against the server. Unit tests cover
  the token swap against a local fake server.
- A public link opening in the system browser (would open a browser on the owner's desktop); unit tests cover the
  decision, the window check covers the refusals. Start with `--minimized` (hidden in the tray) by hand.
- `desk gate --no-build`: not run (needed approval this session, again). Its `unsafe-eval` and `core:default` rules were written for the old setup: the
  CSP now has `'wasm-unsafe-eval'` and the window has no `core:default`, both by the owner's instruction (issue #3).
- Tray menu by hand, close-to-tray, installing the setup, dark mode, scaling. CI: cannot start (org billing).
## Known limits
- The token store is in memory: after Quit the stored token is gone, the SPA's copy is dropped by the bridge, so sync
  answers 401 ("signed out") until a sign-in again. Phase 2: Credential Manager.
- Pairing ("Sign in with another device"): the bridge passes `X-Pair-Secret` and keeps the minted token, but the
  flow was not run end to end.
- The bridge patches `fetch` only (not XHR, EventSource, beacons or `/api` links); 30 s timeout.
- The pinned SPA does not read `VITE_OLS_SHELL` yet; the scripts set it anyway.
## Waiting on the owner
- CI secret `OLS_SPA_TOKEN` (fine-grained, Contents: read on onelifestack-app only); org billing for hosted CI.
- Code signing (builds are unsigned previews).
