#!/usr/bin/env bash
# Builds the My Digital Well Being web app (onelifestack-app apps/web, device mode, wellbeing role) at the commit in SPA_COMMIT and puts it in dist/,
# which the Tauri build embeds. Never copy a build in by hand: the pin is the only source.
#   scripts/fetch-spa.sh                the real SPA
#   scripts/fetch-spa.sh --placeholder  the small page from placeholder/ (enough to compile and run cargo test)
# Env: OLS_SPA_CACHE (clone folder, default .cache/onelifestack-app), OLS_SPA_REPO (clone URL),
#      OLS_SPA_TOKEN (a token that can read onelifestack-app; CI only, the repo is private).
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
out="$root/dist"

if [ "${1:-}" = "--placeholder" ]; then
  rm -rf "$out"; mkdir -p "$out"; cp -R "$root/placeholder/." "$out/"
  echo "dist/: placeholder page"; exit 0
fi

commit=$(tr -d '[:space:]' < "$root/SPA_COMMIT")
if ! [[ $commit =~ ^[0-9a-f]{40}$ ]]; then echo "SPA_COMMIT must hold one full 40-character commit id" >&2; exit 1; fi
cache=${OLS_SPA_CACHE:-$root/.cache/onelifestack-app}
repo=${OLS_SPA_REPO:-https://github.com/onelifestack/onelifestack-app.git}

header=""
if [ -n "${OLS_SPA_TOKEN:-}" ]; then
  basic=$(printf 'x-access-token:%s' "$OLS_SPA_TOKEN" | base64 | tr -d '\n')
  if [ -n "${GITHUB_ACTIONS:-}" ]; then echo "::add-mask::$basic"; fi  # CI masks the raw secret, not this encoding of it
  header="AUTHORIZATION: basic $basic"
fi
# the SPA's npm install and build run third-party code: the token is gone before they start
unset OLS_SPA_TOKEN basic

[ -d "$cache/.git" ] || git init -q "$cache"
if git -C "$cache" remote get-url origin >/dev/null 2>&1; then git -C "$cache" remote set-url origin "$repo"
else git -C "$cache" remote add origin "$repo"; fi
# the clone is someone else's code: never run its hooks. The header goes in through git's environment config for this
# one command, so it is in no command line.
if [ -n "$header" ]; then
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.https://github.com/.extraheader GIT_CONFIG_VALUE_0="$header" \
    git -C "$cache" -c core.hooksPath=/dev/null fetch -q --depth 1 origin "$commit"
else
  git -C "$cache" -c core.hooksPath=/dev/null fetch -q --depth 1 origin "$commit"
fi
header=""
git -C "$cache" -c core.hooksPath=/dev/null checkout -q --force "$commit"
head=$(git -C "$cache" rev-parse HEAD)
if [ "$head" != "$commit" ]; then echo "checked out $head, wanted $commit" >&2; exit 1; fi

cd "$cache/apps/web"
npm ci --no-audit --no-fund
# wellbeing role: this window's origin is http://tauri.localhost. The accounts and SSO hosts are empty on purpose (set,
# the signed-out page moves to /api/auth/sso/start, which the fetch-only bridge can't serve); empty even if the
# builder's environment has them.
VITE_OLS_SHELL=desktop VITE_OLS_WELLBEING_HOST=tauri.localhost VITE_OLS_ACCOUNTS_HOST= VITE_OLS_SSO_HOSTS= \
  OLS_COMMIT="$commit" npm run build:device

rm -rf "$out"; cp -R "$cache/apps/web/dist-device" "$out"
printf '%s\n' "$commit" > "$out/spa-commit.txt"
echo "dist/: SPA at $commit"
