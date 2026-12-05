# Releasing My Digital Well Being for desktop (was OneLifeStack)
Preview builds only, unsigned (no code signing, no update signing), until the owner sets up signing (plan 5).
1. Move `SPA_COMMIT` to the onelifestack-app commit to ship; bump the version in `package.json`, `src-tauri/Cargo.toml`,
   `src-tauri/tauri.conf.json`; add a `changelog.json` entry (its title and changes become the release notes).
2. `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `npm run test:js`; the window check
   (`npm run wincheck`, and `npm run build:lab` + `npm run wincheck -- --lab target/debug/onelifestack-desktop.exe`).
3. The update proof on the Predator (desktop pipeline, phase 9): the previous version's installer and this one's
   (`npm run tauri build -- --bundles nsis`), and a lab exe at the previous version (`npm run build:lab` before the bump):
   `npm run installcheck -- --old <previous>-setup.exe --new <this>-setup.exe --lab-exe <lab exe>`. It installs the old
   one, updates it the app's own way (Check for updates against a local feed that lists the new installer with its
   SHA-256), opens it, uninstalls it. It refuses to run where OneLifeStack or My Digital Well Being is installed, or
   the app's own tokens are in Credential Manager: use a Windows user that has never had the app. Results in STATUS.md.
   **0.3.0 (the rename) ships only after** `--old OneLifeStack_0.1.2_x64-setup.exe --new "My Digital Well
   Being_0.3.0_x64-setup.exe" --lab-exe <0.1.2 lab exe> --signin-exe <0.3.0 lab exe>` passes: the in-app update path
   is what `windows/hooks.nsh` has to survive (the old app quits just after starting the installer). Tell people to
   update from inside the app, or Quit from the tray first: a hand-run setup with 0.1.2 in the tray leaves both copies.
4. **Draft pre-release (CI):** Actions → Build → Run workflow (or a `v<version>` tag, the owner's) builds the installer
   and puts it in a **draft** pre-release `v<version>`, never marked Latest. A draft is seen by nobody but the repo's
   people, so installed apps find it only once the owner publishes it (as a pre-release) in GitHub's Releases page.
   Publishing, tagging and signing are the owner's.

**How the app updates:** at start (quietly) and from the tray's About → Check for updates, it reads
`api.github.com/repos/onelifestack/onelifestack-desktop/releases` (no sign-in; drafts never count). A newer release with
an NSIS installer (`*-setup.exe`) and GitHub's SHA-256 digest is offered ("Update to <version>…" on the tray). Install
downloads it from that release only, checks the SHA-256, quits (the page's last take first) and runs it (`/P /R /UPDATE`):
it installs over the old one, keeps the data and starts the app again. A private repo answers 404 without a sign-in: the
check then says it couldn't check.

**CI secret (owner, once):** `OLS_SPA_TOKEN`, a fine-grained token with Contents: read on onelifestack-app only. Without
it the installer jobs stop with a message; the Rust job still runs.
