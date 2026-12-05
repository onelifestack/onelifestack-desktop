# Builds the My Digital Well Being web app (onelifestack-app apps/web, device mode, wellbeing role) at the commit in SPA_COMMIT and puts it in dist\,
# which the Tauri build embeds. Never copy a build in by hand: the pin is the only source.
#   scripts\fetch-spa.ps1                the real SPA
#   scripts\fetch-spa.ps1 -Placeholder   the small page from placeholder\ (enough to compile and run cargo test)
# Env: OLS_SPA_CACHE (clone folder, default .cache\onelifestack-app), OLS_SPA_REPO (clone URL),
#      OLS_SPA_TOKEN (a token that can read onelifestack-app; CI only, the repo is private).
# Works in Windows PowerShell 5.1 and PowerShell 7.
param([switch]$Placeholder)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'dist'

function Invoke-Native {
  param([string]$Exe, [string[]]$Arguments, [string]$Label)
  & $Exe @Arguments
  # the message names the step, never the arguments: the fetch carries the token's header
  if ($LASTEXITCODE -ne 0) { throw "$Label failed with exit code $LASTEXITCODE" }
}
function Reset-Dir([string]$Path) {
  if (Test-Path -LiteralPath $Path) { Remove-Item -LiteralPath $Path -Recurse -Force }
}

if ($Placeholder) {
  Reset-Dir $out
  Copy-Item -LiteralPath (Join-Path $root 'placeholder') -Destination $out -Recurse
  Write-Host 'dist\: placeholder page'
  exit 0
}

$commit = (Get-Content -LiteralPath (Join-Path $root 'SPA_COMMIT') -Raw).Trim()
if ($commit -notmatch '^[0-9a-f]{40}$') { throw 'SPA_COMMIT must hold one full 40-character commit id' }
$cache = if ($env:OLS_SPA_CACHE) { $env:OLS_SPA_CACHE } else { Join-Path $root '.cache\onelifestack-app' }
$repo = if ($env:OLS_SPA_REPO) { $env:OLS_SPA_REPO } else { 'https://github.com/onelifestack/onelifestack-app.git' }

$header = $null
if ($env:OLS_SPA_TOKEN) {
  $basic = [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes("x-access-token:$($env:OLS_SPA_TOKEN)"))
  if ($env:GITHUB_ACTIONS) { Write-Host "::add-mask::$basic" }  # CI masks the raw secret, not this encoding of it
  $header = "AUTHORIZATION: basic $basic"
  Remove-Variable basic
}
# the SPA's npm install and build run third-party code: the token is gone before they start
Remove-Item Env:OLS_SPA_TOKEN -ErrorAction SilentlyContinue

if (-not (Test-Path -LiteralPath (Join-Path $cache '.git'))) { Invoke-Native git @('init', '-q', $cache) 'git init' }
# (5.1 turns redirected stderr of a native command into an error under 'Stop')
$ErrorActionPreference = 'Continue'
& git -C $cache remote get-url origin *> $null
$hasOrigin = $LASTEXITCODE -eq 0
$ErrorActionPreference = 'Stop'
if ($hasOrigin) { Invoke-Native git @('-C', $cache, 'remote', 'set-url', 'origin', $repo) 'git remote set-url' }
else { Invoke-Native git @('-C', $cache, 'remote', 'add', 'origin', $repo) 'git remote add' }
# the clone is someone else's code: never run its hooks
$noHooks = @('-c', 'core.hooksPath=NUL')
# the header goes in through git's environment config for this one command, so it is in no command line
if ($header) {
  $env:GIT_CONFIG_COUNT = '1'; $env:GIT_CONFIG_KEY_0 = 'http.https://github.com/.extraheader'; $env:GIT_CONFIG_VALUE_0 = $header
}
try {
  Invoke-Native git (@('-C', $cache) + $noHooks + @('fetch', '-q', '--depth', '1', 'origin', $commit)) "git fetch of $commit"
} finally {
  Remove-Item Env:GIT_CONFIG_COUNT, Env:GIT_CONFIG_KEY_0, Env:GIT_CONFIG_VALUE_0 -ErrorAction SilentlyContinue
  $header = $null
}
Invoke-Native git (@('-C', $cache) + $noHooks + @('checkout', '-q', '--force', $commit)) "git checkout of $commit"
$head = (& git -C $cache rev-parse HEAD).Trim()
if ($head -ne $commit) { throw "checked out $head, wanted $commit" }

$web = Join-Path $cache 'apps\web'
Push-Location $web
try {
  Invoke-Native npm @('ci', '--no-audit', '--no-fund') 'npm ci'
  $env:VITE_OLS_SHELL = 'desktop'
  # wellbeing role: this window's origin is http://tauri.localhost. The accounts and SSO hosts are empty on purpose (set,
  # the signed-out page moves to /api/auth/sso/start, which the fetch-only bridge can't serve); empty even if the
  # builder's environment has them.
  $env:VITE_OLS_WELLBEING_HOST = 'tauri.localhost'
  $env:VITE_OLS_ACCOUNTS_HOST = ''
  $env:VITE_OLS_SSO_HOSTS = ''
  $env:OLS_COMMIT = $commit
  Invoke-Native npm @('run', 'build:device') 'npm run build:device'
} finally {
  Pop-Location
  Remove-Item Env:VITE_OLS_SHELL, Env:VITE_OLS_WELLBEING_HOST, Env:VITE_OLS_ACCOUNTS_HOST, Env:VITE_OLS_SSO_HOSTS -ErrorAction SilentlyContinue
  Remove-Item Env:OLS_COMMIT -ErrorAction SilentlyContinue
}

Reset-Dir $out
Copy-Item -LiteralPath (Join-Path $web 'dist-device') -Destination $out -Recurse
Set-Content -LiteralPath (Join-Path $out 'spa-commit.txt') -Value $commit -Encoding ascii
Write-Host "dist\: SPA at $commit"
