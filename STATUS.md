# Status (2026-12-01)
## Owner, read first
- Phase 4 (sync, presence, reminders; issue #9) on `feat/issue-9`, on top of `feat/issue-7` (PR #8, merged in here;
  this branch supersedes it). PR #8's review follow-ups 1–12, the web side's take follow-up and the nudge ruling come
  first, each in its own commit with a test. SPA pin moved to onelifestack-app `develop` `28e651b3` (#767: the page
  pulls `tracker_take`, registers as `desktop`, sets `usageUntil` on an empty take).
- **Your call: the vault's idle lock is "never" on this computer by default** (`desktop.js`, only when no choice was
  made; Settings still changes it). A locked vault stops sync, presence and reminders until someone unlocks it, so with
  the SPA's 5-minute default the tray would go quiet 5 minutes after the window closed. Windows' own lock screen still
  guards the computer. Say if you'd rather keep 5 minutes.
- **Tracked time on Home: proven against the fake server, not against the homelab snapshot (unowned).** The lab signs
  up on a local fake server, the SPA pulls the tracker's batches and Home lists the tracked apps (`lab/shots/lab-home.png`).
  "The browser on the snapshot sees the Predator's minutes / the reminder's Done": not proven against the snapshot
  (unowned: no sign-up there); the fake server sees the sealed batches arrive instead.
- Checks: see "Checks" below (all run here on 2026-12-01, Predator, worker session, real SPA `28e651b3` in `dist/`).
## Phase 4: what runs where
- **Hidden in the tray.** Closing the window hides it (as before); the page goes on running. Measured with
  `lab/probe-hidden.mjs` (WM_CLOSE, like the X button): the hidden page stays `visibilityState: visible` with full-rate
  timers past 7 minutes, so the SPA's own loop (sync every 30 s, presence every 60 s, reminders every 15 s) runs on with
  no visibility override and no WebView2 flags. Quit ends the process (after the tracker's last take), so all of it stops.
- **Presence.** In use = input in the last 2 min, anywhere on the computer: the tracker's 5 s idle reading
  (`presence.rs`) tells the page when there was input (`window.__olsInput` → a window `mousemove`, which the SPA's
  activity counts and its vault lock doesn't). Runs whether tracking is allowed or not; nothing is recorded.
- **Reminders as toasts.** The SPA's engine decides (unchanged). `desktop.js` stands in for `Notification`: permission
  is the answer to the SPA's own "Allow notifications" (onboarding, Settings), kept in the page's storage; a reminder
  becomes a Windows toast (`toast.rs`, scenario "reminder": it stays until answered) with the page pop-up's buttons
  (Done only when it counts). A press presses the same button on the page's pop-up, so the SPA records it and syncs it
  like a click. A click on the toast opens the window. A notification with no pop-up (Focus) is a plain toast.
- **Revoked.** A 401 on a sync call (`/api/relay/…`, `/api/devices…`) carrying this computer's token or session cookie
  (`revoke.rs`): the token, the cookie jar, the tracker's records and the settings in Credential Manager go, the page
  goes to `about:blank`, WebView2 clears its data (vault, storage, cookies), then the start page: Welcome. The same 401
  comes after "sign out everywhere" or a password change: those wipe this computer too (unsynced changes included).
  The lab's fake server never deletes the settings (this Windows user shares them with the real app).
- **New capability:** `allow-reminder-toast` only (the page asks for a toast). `tauri-winrt-notification` (the Windows
  half of tauri-plugin-notification, which has no action buttons on desktop) is used from Rust; no plugin permission.
## PR #8 follow-ups (what changed)
1 Sign-out keeps the token only on a 4xx. 2 Tracking off until allowed (Credential Manager `settings/tracking`; native
confirm with exactly `NOTICE`, also on the `--minimized` start; tray "Turn on tracking…"). 3 Quit and Windows
end-session close the open session, nudge and wait ≤ 3 s for the last take; the open session is flushed every minute.
4 One-sample sessions dropped (the test fails without the filter). 5 An hour or midnight split is one session record.
6 Sleep and the lock screen end a session at the last input. 7 Per-piece UTC offset (DST). 8 A refresh with no slot gets
a stand-in that maps to no slot. 9 A failed Credential Manager delete leaves a tombstone, deleted at the next start.
10 Copies get `Zone.Identifier` ZoneId=3; a type with no app here stays in the viewer. 11 The titles test covers
`tracking.rs` and titles asked for by message. 12 A pause survives a restart. Web: a take hands out the open session's
seconds up to the last input (option 1, not `recordedUntil`). Ruling: the nudge stops after 3 with no pull.
## Checks
- `cargo test --workspace` 135 passed; `cargo clippy --workspace --all-targets -- -D warnings` clean; `npm run test:js`
  7/7 (desktop.js: the toast's buttons and presses, input, permission, lock default).
- Release build (`npm run tauri build`, unsigned NSIS) + debug build with `--lab`: `npm run wincheck -- --lab
  target/debug/onelifestack-desktop.exe` **71/71**, including phase 4 on the fake server: signed up, vault set up,
  registered as `desktop`; tracked apps on Home; closed to the tray, 8 relay rounds and a presence ping in 75 s; a
  "break after 1 min" reminder (the lab adds 1 to the form's 30/50/60/90) fires a toast with the window hidden, its Done
  answers the page's pop-up and a sealed batch reaches the server; an unlink wipes (no credential, storage cleared, no
  sync after) and Welcome, still Welcome after a restart. Console: the old lab part's fake has no vault check (2 errors);
  the revoke's navigation drops an in-flight call (2 Tauri warnings). Pictures looked at: `lab/shots/lab-*.png`.
## Not done (and why)
- Snapshot proof (unowned, see above). Clicking a real toast: nobody at the keyboard; the lab answers through the same
  path a press takes (`OLS_TOAST_ANSWER`, debug builds only) and the Rust/JS tests cover the mapping.
- Toasts from the installed app use the identifier as AppUserModelID (Tauri's installer sets it on the shortcut, as
  tauri-plugin-notification relies on); not shown on an installed build here (installing is phase 5's proof).
- `desk gate --no-build`: the worker session may not run it (needs approval); not run.
## Known limits
- Every start still needs the vault unlocked (words or passkey: the SPA's rule; the data key is not stored by the shell,
  that needs an SPA hook). Until then a `--minimized` start runs no sync, presence or reminders.
- A native toast answered in the window stays in Action Center; its buttons then do nothing. A press after the popup
  timed out (Action Center) reaches the app only while it runs.
- The bridge patches `fetch` only; 30 s timeout; abort doesn't cancel the native request; no body size cap.
- Credential Manager is per Windows user: wincheck's scratch profile doesn't isolate it.
- Hours hand over whole seconds. An unacked batch comes again with the same id. UWP apps count as their host.
- Bridge tests with a fake server run one at a time (a lock); cause of the old parallel flakes not found.
## Waiting on the owner
- CI secret `OLS_SPA_TOKEN` (the installer job fails until it is set; expected); code signing (builds are unsigned).
- The vault lock default above; credentials or an invite for a snapshot check.
