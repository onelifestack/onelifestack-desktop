// Issue #19: the lab never writes the owner's Credential Manager targets. Run with `npm run test:js`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { LAB_ENV, LAB_OUTBOX, LAB_PREFIX, OWN_PREFIX, outboxFileName, cleanupResults, credentialThere, credentialsUnder, deleteCredential, deleteUnder, guardOwnSettings, namesIn, writeLabCredential } from "../creds.mjs";

const lab = resolve(import.meta.dirname, "..");
const src = (f) => readFileSync(join(lab, f), "utf8");

test("the lab's prefix is its own, never under the app's", () => {
  assert.equal(OWN_PREFIX, "com.onelifestack.desktop/");
  assert.equal(LAB_PREFIX, "com.onelifestack.desktop.lab/");
  assert.ok(!LAB_PREFIX.startsWith(OWN_PREFIX));
  assert.deepEqual(LAB_ENV, { OLS_CRED_PREFIX: LAB_PREFIX });
});

test("the lab writes a credential under its own prefix only (plan p1c's planted refresh token)", { skip: process.platform !== "win32" }, () => {
  for (const t of [`${OWN_PREFIX}refresh/http://127.0.0.1:1`, "elsewhere/x", ""]) {
    assert.throws(() => writeLabCredential(t, "made-up"), /only under/, t);
  }
  const target = `${LAB_PREFIX}test-p1c/refresh/http://127.0.0.1:1`;
  try {
    writeLabCredential(target, "lab-refresh-made-up");
    assert.ok(credentialThere(target));
  } finally {
    deleteCredential(target);
  }
  assert.ok(!credentialThere(target));
});

test("the lab build's kept screen time is its own file, and goes with the lab's credentials (issue #28)", () => {
  // the same names tracking.rs gives (its test pins the Rust side to these two)
  assert.equal(outboxFileName(OWN_PREFIX), "screen-time.bin");
  assert.equal(outboxFileName(LAB_PREFIX), "screen-time-com-onelifestack-desktop-lab.bin");
  const rust = readFileSync(join(lab, "..", "src-tauri", "src", "tracking.rs"), "utf8");
  assert.ok(rust.includes(`assert_eq!(outbox_file_name("com.onelifestack.desktop.lab/"), "screen-time-com-onelifestack-desktop-lab.bin");`));
  assert.ok(LAB_OUTBOX.endsWith(join("com.onelifestack.desktop", "screen-time-com-onelifestack-desktop-lab.bin")));
  assert.notEqual(basename(LAB_OUTBOX), "screen-time.bin", "the owner's");
  const c = src("creds.mjs");
  assert.ok(c.split("export function deleteUnder(")[1].includes("if (prefix === LAB_PREFIX) rmSync(LAB_OUTBOX, { force: true });"));
});

test("deleting under a prefix refuses the app's own", () => {
  for (const p of ["", OWN_PREFIX, `${OWN_PREFIX}settings/`, "COM.OneLifeStack.Desktop/"]) {
    assert.throws(() => deleteUnder(p), /the owner's/, p);
  }
});

test("cmdkey's listing gives the target names", () => {
  const listing = [
    "",
    "Currently stored credentials:",
    "",
    "    Target: LegacyGeneric:target=com.onelifestack.desktop.lab/http://127.0.0.1:49676",
    "    Type: Generic ",
    "    User: OneLifeStack",
    "    Local machine persistence",
    "    ",
    "    Target: LegacyGeneric:target=com.onelifestack.desktop/settings/tracking",
    "    Type: Generic ",
    "    Target: WindowsLive:target=virtualapp/didlogical",
    "    Target: Domain:interactive=SERVER\\user",
    // another display language: the label is translated, the target= part is not
    "    Ziel: LegacyGeneric:target=com.onelifestack.desktop/settings/paused-until",
  ].join("\r\n");
  assert.deepEqual(namesIn(listing), [
    "com.onelifestack.desktop.lab/http://127.0.0.1:49676",
    "com.onelifestack.desktop/settings/tracking",
    "virtualapp/didlogical",
    "com.onelifestack.desktop/settings/paused-until",
  ]);
});

test("when cmdkey can't list, the guard deletes nothing and says not checked", () => {
  // review (important): a failed first listing must never make the owner's settings look new
  const path = process.env.PATH;
  const noCmdkey = () => { process.env.PATH = ""; };
  try {
    noCmdkey();
    assert.throws(() => credentialsUnder(OWN_PREFIX));
    const check = guardOwnSettings();
    process.env.PATH = path;
    assert.equal(check(), null, "a guard whose first listing failed answered");
    // the first listing worked, the last didn't
    const check2 = guardOwnSettings();
    noCmdkey();
    assert.equal(check2(), null);
    assert.equal(deleteUnder(LAB_PREFIX), null);
  } finally {
    process.env.PATH = path;
  }
  assert.deepEqual(cleanupResults(null, null).map(([, ok]) => ok), [null, null]);
  assert.deepEqual(cleanupResults([], []).map(([, ok]) => ok), [true, true]);
  assert.deepEqual(cleanupResults(["x"], [`${OWN_PREFIX}settings/tracking`]).map(([, ok]) => ok), [false, false]);
});

test("the lab scripts parse", () => {
  for (const f of ["creds.mjs", "signinlab.mjs", "wincheck.mjs", "installcheck.mjs", "accountcheck.mjs", "probe-hidden.mjs"]) {
    execFileSync(process.execPath, ["--check", join(lab, f)], { stdio: "pipe" });
  }
});

test("listing and deleting under a prefix work on this computer's Credential Manager", { skip: process.platform !== "win32" }, () => {
  // a test-only prefix, never the app's own or the lab's
  const p = `com.onelifestack.desktop.test-js-${process.pid}/`;
  const a = `${p}device-id/http://127.0.0.1:1`;
  const b = `${p}settings/tracking`;
  for (const t of [a, b]) execFileSync("cmdkey", [`/generic:${t}`, "/user:OneLifeStack", "/pass:x"], { stdio: "ignore" });
  try {
    assert.deepEqual(credentialsUnder(p).sort(), [a, b]);
    assert.ok(credentialThere(a) && !credentialThere(`${p}device-id`), "only the exact name counts");
    assert.deepEqual(deleteUnder(p), []);
    assert.deepEqual(credentialsUnder(p), []);
  } finally {
    for (const t of [a, b]) deleteCredential(t);
  }
});

test("every lab script that starts the app gives it the lab's prefix and cleans up after", () => {
  for (const f of ["wincheck.mjs", "installcheck.mjs", "accountcheck.mjs", "probe-hidden.mjs"]) {
    const s = src(f);
    assert.ok(s.includes("...LAB_ENV"), `${f} starts the app without OLS_CRED_PREFIX`);
    assert.ok(s.includes("deleteUnder(LAB_PREFIX)") && s.includes("guardOwnSettings()"), `${f} doesn't clean up`);
    // targets are made from the lab's prefix, never the app's own
    assert.ok(!/`com\.onelifestack\.desktop\/\$\{/.test(s), `${f} names one of the app's own targets`);
  }
  // every launch in the window check goes through launch(), which adds it
  const w = src("wincheck.mjs");
  assert.equal((w.match(/spawn\(path, argv, \{ env/g) ?? []).length, 1);
  assert.ok(w.split("function launch(")[1].split("const child")[0].includes("...LAB_ENV"));
});
