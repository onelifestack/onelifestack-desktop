#!/usr/bin/env bash
# Builds the screen-time SPA (onelifestack-app apps/web, device mode) at the commit in SPA_COMMIT and puts it in dist/,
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

auth=()
if [ -n "${OLS_SPA_TOKEN:-}" ]; then
  basic=$(printf 'x-access-token:%s' "$OLS_SPA_TOKEN" | base64 | tr -d '\n')
  [ -n "${GITHUB_ACTIONS:-}" ] && echo "::add-mask::$basic"  # CI masks the raw secret, not this encoding of it
  auth=(-c "http.https://github.com/.extraheader=AUTHORIZATION: basic $basic")
fi

[ -d "$cache/.git" ] || git init -q "$cache"
if git -C "$cache" remote get-url origin >/dev/null 2>&1; then git -C "$cache" remote set-url origin "$repo"
else git -C "$cache" remote add origin "$repo"; fi
# the clone is someone else's code: never run its hooks
git -C "$cache" "${auth[@]}" -c core.hooksPath=/dev/null fetch -q --depth 1 origin "$commit"
git -C "$cache" -c core.hooksPath=/dev/null checkout -q --force "$commit"
head=$(git -C "$cache" rev-parse HEAD)
if [ "$head" != "$commit" ]; then echo "checked out $head, wanted $commit" >&2; exit 1; fi

cd "$cache/apps/web"
npm ci --no-audit --no-fund
VITE_OLS_SHELL=desktop OLS_COMMIT="$commit" npm run build:device

rm -rf "$out"; cp -R "$cache/apps/web/dist-device" "$out"
printf '%s\n' "$commit" > "$out/spa-commit.txt"
echo "dist/: SPA at $commit"
