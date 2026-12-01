# Status (2026-12-01)
## Owner, read first
- **Nothing on this branch's phase 2 commits was compiled, tested or run.** The session that wrote them could not run
  `cargo`, `npm` or the fetch script (each needed approval it could not get). `cargo test`, clippy, the release build
  and `lab/wincheck.mjs` are all **not run**. Run them on the Predator before merging (commands under "Checks to run").
- The homelab snapshot's owner mix-up (2026-12-01) is the owner's to undo; `lab/accountcheck.mjs` stops at an ownerless
  server unless `--may-own`. No sign-up was made on the snapshot for phase 2; live pairing is **not proven live**.
## Resume here
Phase 2 (sign in and device, issue #5) on `feat/issue-5`, on top of `feat/issue-3` (PR #4, merged in here; this branch
supersedes it). Next: run the checks below, then the onboarding screens (waiting on the SPA and canvas wording).
## What phase 2 changed
- **Token in Credential Manager** (`src-tauri/src/tokens.rs`): the device (sync) token is a generic credential,
  target `com.onelifestack.desktop/<server origin>` (DPAPI, this Windows user), via `windows-sys` CredWriteW/CredReadW/
  CredDeleteW. Loaded at start, written through on change; a failing vault keeps the token for the run. Unit tests
  cover store, load after a "restart", delete, one credential per server, a failing vault; one test uses the real
  Credential Manager under a test-only target (`com.onelifestack.desktop.test/...`, never the app's name).
- **Two slots.** The pairing token (`GET /api/pair/{id}`) lives in memory with its own stand-in
  (`held-by-the-app-for-pairing` for an opaque token; a JWT keeps its claims, so the two differ anyway). It becomes the
  device token only when this computer registers with it (`POST /api/devices` sent with the pairing stand-in, 2xx).
  A trade for a cookie (`POST /api/auth/token/session`) spends it. A pairing never overwrites the sync token.
- **Forgetting:** `DELETE /api/auth/session` (stop syncing), `POST /api/auth/logout` with a bearer, and a 401 to a
  token that was sent forget that slot; for the device slot the credential is deleted (unlinked = 401). The account's
  Sign out (the pinned SPA's cookie logout, no bearer) deletes it too and ends sync's session, but only when the jar
  holds `ols_session`, so the window check's bare logout never deletes a stored credential.
- **Review follow-ups (PR #4):** 1. every answer (any status, body bytes and headers) is searched for every token this
  run has held and for a JWT signature alone, replaced by the stand-in; a leftover empties the body / drops the header.
  Tested with a fake `/api/other` that echoes the token. 2. Opening the system browser asks first: "Open <host> in your
  browser?" Open / Cancel, shown from Rust with the dialog plugin, so the window gets **no** dialog permission (narrower
  than any plugin permission); one prompt at a time, at most one every 2 s (`nav::OpenGate`, tested). 3. Sign-out race:
  the sign-out count is read before the token; a token call that comes back after a sign-out started doesn't store its
  token and ends that session (best-effort `DELETE /api/auth/session`, no cookies; tested). 4. `credentials: "omit"`
  goes to the native side and uses a client with no cookie jar (no XSRF from the jar either; tested). 5. `blob:` opens
  (`window.open`, `target=_blank` links): **the app's own viewer**, a frame over the page with Close (and Esc). Chosen
  over a temp file because a temp file would put decrypted vault files on disk in plain form. The frame is sandboxed
  (an HTML/SVG file can't reach the page or the bridge); only a Blob typed `application/pdf` gets an unsandboxed frame
  (the PDF viewer won't run sandboxed). 6. HEAD on
  `/api/pair/{id}` is answered 405 by the bridge without reaching the server (the old test that HEAD carries a token
  changed with the requirement).
- **Device kind `desktop`:** the pinned SPA sends `kind: "web"` everywhere; the bridge rewrites exactly `"web"` to
  `"desktop"` in `POST /api/devices` and `POST /api/pair` bodies (kind is not part of the 6-digit check). The SPA's own
  local copy (`runtime.ts`) still says web.
- `Date` now passes to the page (the SPA's re-bind reads the server's clock from it).
- **Independent review** (diff 3c132e4..4e4595a, by reading; it could not compile either). It found no compile error,
  but one (`*method` on an owned value) was found afterwards and fixed, so more may show on the first build. The
  fixes after it (1e5d96d and later) were not reviewed again. Taken: a stale pairing stand-in no longer falls back to the sync token (the pairing page's clean-up could have
  signed sync out); a pairing never replaces a sync token already present; the viewer frame is sandboxed; a 401 is not
  a sign-out (it no longer throws away a refresh on its way); a pairing refresh racing its sign-out isn't kept; a
  confirm that never answers stops blocking after 60 s. Left: redaction matches exact bytes (a JSON- or
  percent-escaped opaque token would pass; JWTs have nothing to escape); a 401 forgets the token without ending its
  session; the dialog has no parent window; `OkCancelCustom` needs a recent tauri-plugin-dialog 2.x.
## Not done (and why)
- **Onboarding for a device added by QR** (name, then start at login + notifications): needs screens in the SPA and the
  canvas's wording, neither of which is in this repo or onelifestack-app's docs. Start at login stays off.
- **Paired desktop after a restart:** the pinned SPA trades the pairing token for a cookie session; the jar is in memory,
  so the account session ends at Quit (sync's own token survives). Needs an SPA change (the desktop keeps the app
  token) and a new pin. Cookies are deliberately not written to a file.
- Live pairing with a browser on the snapshot: needs credentials or an invite from the owner (issue comment).
## Checks to run (not run)
1. `scripts/fetch-spa.sh --placeholder`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`.
   New crates (`tauri-plugin-dialog`, `windows-sys` features) update Cargo.lock on first build; commit it.
   `credential_manager_stores_loads_and_deletes` writes the real Credential Manager (test target): on a runner that
   runs as a service account without a loaded profile, CredWriteW can fail (Windows error 1312); read a red `rust` job
   with that in mind.
2. Release build (`npm run tauri build`), then `node lab/wincheck.mjs` (adds: blob viewer, HEAD 405).
3. `cargo build -p onelifestack-desktop --features custom-protocol` (debug, reads `OLS_API_BASE`), then `node lab/wincheck.mjs --lab
   target/debug/onelifestack-desktop.exe`: sign in against a local fake server, token in Credential Manager (cmdkey),
   echo redacted, Quit, start, `/api/auth/me` through the bridge 200 with the real token, stop syncing deletes it.
   The release build can't do this part: it always talks to its built-in server, by design.
## Known limits
- The bridge patches `fetch` only (not XHR, EventSource, beacons or `/api` links); 30 s timeout; abort does not cancel
  the native request; no body size cap. The local-host check in nav.rs goes by name, not DNS.
- Unknown page bearers get the device token (as in phase 1); only the exact pairing stand-in gets the pairing token.
- A wincheck on a machine where the owner has a stored homelab token sees 200 instead of 401 on the bearer checks.
## Waiting on the owner
- CI secret `OLS_SPA_TOKEN` (the installer job fails until it is set; expected); code signing (builds are unsigned).
- Credentials or an invite for a live pairing check on the snapshot; the canvas wording for onboarding.
