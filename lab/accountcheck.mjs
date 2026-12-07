// Account check on Windows against local fake servers (issue #28 M5: the current sign-in and unlink behaviour). A debug
// build (`cargo build -p onelifestack-desktop --features custom-protocol`) is opened with the lab's Credential Manager
// prefix and a scratch webview profile:
// 1. WebAssembly runs under the window's CSP (review fix 1: 'wasm-unsafe-eval', which sql.js needs);
// 2. the sign-in journey of lab/signinlab.mjs: a planted (made-up) refresh token signs it in and outlives a restart; the
//    page registers this computer; its Sign out erases nothing; signed out everywhere (a plain 401) it asks to sign in
//    and erases nothing; offline nothing is erased; unlinked from another device while away, its refresh answers 401
//    device_unlinked (onelifestack-app #791) and this computer's data is erased with no sign-in (WebView2's real clear);
//    an erase cut short before the clear resumes at start (issue #29, owner decision 2026-12-05).
// Usage: npm run accountcheck -- <debug exe>   (default target/debug/onelifestack-desktop.exe)
// Nothing signs in, signs up or calls anywhere real: the servers are on 127.0.0.1, and every target is under the lab's
// prefix, deleted at the end. The vault-era journey this script once ran (password sign-up, recovery code) is gone
// with the vault: see STATUS.md.
import { mkdirSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { LAB_ENV, LAB_PREFIX, cleanupResults, deleteUnder, guardOwnSettings } from "./creds.mjs";
import { evaluateIn, signInJourney } from "./signinlab.mjs";

const root = resolve(import.meta.dirname, "..");
const exe = resolve(process.argv.slice(2).find((a) => !a.startsWith("--")) ?? join(root, "target/debug/onelifestack-desktop.exe"));
const port = 9334;
const scratch = join(root, ".desk/accountcheck");
const results = [];
// ok: true PASS, false FAIL, null NOT CHECKED (said plainly, never counted as a pass)
function record(name, ok, detail = "") {
  results.push({ name, ok, detail });
  console.log(`${ok === null ? "NOT CHECKED" : ok ? "PASS" : "FAIL"} ${name}${detail ? ` - ${detail}` : ""}`);
}

rmSync(scratch, { recursive: true, force: true });
mkdirSync(scratch, { recursive: true });
deleteUnder(LAB_PREFIX); // a leftover from an earlier run would sign this one in
const ownSettingsCreated = guardOwnSettings();
try {
  // a dead loopback port for both servers: the page's calls fail here, never reach the snapshot
  const nowhere = { ...LAB_ENV, OLS_ACCOUNTS_BASE: "http://127.0.0.1:9/", OLS_API_BASE: "http://127.0.0.1:9/", WEBVIEW2_USER_DATA_FOLDER: join(scratch, "wasm-webview") };
  // the smallest valid module (magic + version)
  const wasm = await evaluateIn(exe, nowhere, "WebAssembly.instantiate(new Uint8Array([0,97,115,109,1,0,0,0])).then(() => 'ran', (e) => 'refused: ' + e.message)", { port });
  record("WebAssembly runs under the window's CSP ('wasm-unsafe-eval', for sql.js)", wasm.value === "ran", wasm.error ?? String(wasm.value));

  await signInJourney({ exe, record, port, scratch, extraEnv: { ...LAB_ENV } });
} finally {
  for (const [name, ok, detail] of cleanupResults(deleteUnder(LAB_PREFIX), ownSettingsCreated())) record(name, ok, detail);
}
const failed = results.filter((r) => r.ok === false).length;
const unchecked = results.filter((r) => r.ok === null).length;
console.log(`\n${results.length - failed - unchecked} passed, ${failed} failed, ${unchecked} not checked`);
process.exit(failed ? 1 : 0);
