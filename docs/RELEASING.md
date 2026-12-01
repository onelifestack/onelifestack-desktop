# Releasing OneLifeStack for desktop
Preview builds only, unsigned, until the owner sets up code signing (plan 5). Phase 5 adds the draft release and the update proof.
1. Move `SPA_COMMIT` to the onelifestack-app commit to ship; bump the version in `package.json`, `src-tauri/Cargo.toml`,
   `src-tauri/tauri.conf.json`; add a `changelog.json` entry.
2. `cargo test --workspace`, then the window check (`lab/wincheck.mjs`) on the CI-built installer.
3. CI on `develop` uploads the NSIS installer as the `onelifestack-desktop-windows` artifact. Tags, releases and
   publishing are the owner's.

**CI secret (owner, once):** `OLS_SPA_TOKEN`, a fine-grained token with Contents: read on onelifestack-app only. Without
it the installer job stops with a message; the Rust job still runs.
