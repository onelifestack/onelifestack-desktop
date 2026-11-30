# Contributing
Private repository. Node.js 22 and stable Rust.

    scripts/fetch-spa.ps1          # or scripts/fetch-spa.sh; --placeholder for the native tests only
    cargo test --workspace
    npm ci && npm run tauri build -- --bundles nsis

One change per pull request into `develop`, with a test. The SPA changes in onelifestack-app, then `SPA_COMMIT` moves.
