// The Windows installer is Tauri's NSIS template plus our one-click changes (src-tauri/installer/installer.nsi,
// "MDW:" blocks, as in OGCrafts' Dispatch); these keep the two in step and the updater's runs untouched.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";

const root = new URL("../../", import.meta.url);
const read = (p) => readFileSync(new URL(p, root), "utf8");
const nsi = read("src-tauri/installer/installer.nsi");
const hooks = read("src-tauri/windows/hooks.nsh");
const pkg = JSON.parse(read("package.json"));
const conf = JSON.parse(read("src-tauri/tauri.conf.json"));
const nsis = conf.bundle.windows.nsis;

test("the build uses this template, its pictures, and still installs for all users with our hooks", () => {
  assert.equal(nsis.template, "installer/installer.nsi");
  assert.equal(nsis.headerImage, "installer/nsis-header.bmp");
  assert.equal(nsis.sidebarImage, "installer/nsis-sidebar.bmp");
  assert.equal(nsis.installMode, "perMachine");
  assert.equal(nsis.installerHooks, "windows/hooks.nsh");
  for (const f of [nsis.headerImage, nsis.sidebarImage]) assert.ok(existsSync(new URL(`src-tauri/${f}`, root)), f);
});

test("it was copied from the Tauri CLI version in package.json (re-apply the MDW blocks after a bump)", () => {
  assert.equal(/TAURI-CLI-VERSION: (\S+)/.exec(nsi)?.[1], pkg.devDependencies["@tauri-apps/cli"]);
  assert.equal((nsi.match(/; MDW: end/g) ?? []).length, 5);
});

test("a plain double-click becomes a one-click install, and the app opens afterwards", () => {
  assert.match(nsi, /GetOptions\} \$CMDLINE "\/WIZARD"/);
  assert.match(nsi, /StrCpy \$PassiveMode 1\s+StrCpy \$OneClick 1/);
  assert.match(nsi, /\$\{ElseIf\} \$OneClick = 1[\s\S]{0,900}?nsis_tauri_utils::RunAsUser "\$INSTDIR/);
});

test("silent, passive and update runs (the app's own updates) stay as Tauri made them", () => {
  const start = nsi.indexOf("; MDW: one-click install");
  const block = nsi.slice(start, nsi.indexOf("; MDW: end", start));
  assert.match(block, /\$\{IfNot\} \$\{Silent\}/);
  assert.match(block, /\$PassiveMode <> 1/);
  assert.match(block, /\$UpdateMode <> 1/);
  assert.match(nsi, /GetOptions\} \$CMDLINE "\/R" \$LaunchArgs/);
  // the one-click block comes after /P and /UPDATE are read
  assert.ok(nsi.indexOf('"/UPDATE" $UpdateMode') < start && nsi.indexOf('"/P" $PassiveMode') < start);
});

test("a one-click install still asks before closing an old copy that is running, as a setup run by hand does", () => {
  for (const label of ["ols_pre_shut", "ols_prev_pre_shut_${HIVE}"]) {
    const at = hooks.indexOf(`IfSilent ${label} 0`);
    const next = hooks.slice(at, at + 400);
    assert.match(next, /StrCmp \$OneClick 1 \+2 0[^\n]*\n\s+StrCmp \$PassiveMode 1 [^\n]+\n\s+MessageBox/);
  }
});

test("the splash is borderless, light, only on a one-click run, with a logo for each scaling", () => {
  const start = nsi.indexOf("Function OneClickSplash");
  const fn = nsi.slice(start, nsi.indexOf("FunctionEnd", start));
  assert.ok(nsi.includes("!define MUI_PAGE_CUSTOMFUNCTION_SHOW OneClickSplash"));
  assert.ok(fn.indexOf("${If} $OneClick <> 1") < fn.indexOf("Return"));
  assert.ok(fn.indexOf("Return") < fn.indexOf("SetWindowLongW"));
  assert.ok(fn.includes("IntOp $0 $0 | 0x80000000")); // WS_POPUP
  assert.ok(fn.includes("GetDlgItem $7 $9 1004")); // the progress bar stays
  assert.ok(fn.includes("SetCtlColors $0 202124 FFFFFF")); // white card
  assert.ok(fn.includes("0x00E8731A")); // blue #1A73E8 bar
  assert.ok(!/Dispatch|1C1C1E|FFB020/.test(fn));
  for (const pct of [100, 125, 150, 200]) {
    assert.ok(fn.includes(`splash-logo-${pct}.bmp`));
    assert.ok(existsSync(new URL(`src-tauri/installer/splash-logo-${pct}.bmp`, root)));
  }
  const done = nsi.slice(nsi.indexOf("Function .onInstSuccess"));
  const at = done.indexOf("Opening My Digital Wellbeing");
  assert.ok(at > done.indexOf("${ElseIf} $OneClick = 1"));
  for (const id of [1, 2, 3]) assert.ok(done.slice(0, at).includes(`GetDlgItem $0 $HWNDPARENT ${id}`));
});

test("it is plain ASCII and names nothing of Dispatch's", () => {
  assert.ok(!/[^\x00-\x7F]/.test(nsi));
  assert.ok(!/Installing Dispatch|Opening Dispatch/.test(nsi));
});
