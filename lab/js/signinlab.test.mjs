// Issue #28 M5: the lab's fake accounts and app server behave as the real ones do for the sign-in and the unlink
// (onelifestack-app: refresh rotation; DeviceService.remove ends the unlinked device's sign-in). Run with `npm run test:js`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { signInServers } from "../signinlab.mjs";

const lab = resolve(import.meta.dirname, "..");

async function refresh(s, token) {
  const r = await fetch(`${s.accounts}/oauth2/token`, { method: "POST", headers: { "Content-Type": "application/x-www-form-urlencoded" }, body: new URLSearchParams({ grant_type: "refresh_token", refresh_token: token }) });
  return { status: r.status, body: await r.json() };
}
const call = (s, method, path, access, body) =>
  fetch(`${s.api}${path}`, { method, headers: { Authorization: `Bearer ${access}`, "Content-Type": "application/json" }, body: body ? JSON.stringify(body) : undefined });

test("the fake accounts rotates the refresh token and refuses an old one", async () => {
  const s = await signInServers();
  try {
    const a = await refresh(s, "lab-refresh-1");
    assert.equal(a.status, 200);
    assert.deepEqual([a.body.access_token, a.body.refresh_token], ["lab-access-1", "lab-refresh-2"]);
    const again = await refresh(s, "lab-refresh-1");
    assert.deepEqual([again.status, again.body.error], [400, "invalid_grant"]);
    assert.equal((await call(s, "GET", "/api/auth/me", "lab-access-1")).status, 200);
  } finally {
    s.close();
  }
});

test("an unlink from another device ends this computer's sign-in: its tokens get 401, its refresh invalid_grant", async () => {
  const s = await signInServers();
  try {
    const { body } = await refresh(s, "lab-refresh-1");
    const reg = await (await call(s, "POST", "/api/devices", body.access_token, { kind: "desktop", name: "Lab" })).json();
    assert.equal(reg.current, true);
    s.unlink(reg.id);
    assert.deepEqual(s.devices, []);
    assert.equal((await call(s, "GET", "/api/auth/me", body.access_token)).status, 401);
    assert.equal((await call(s, "GET", "/api/devices", body.access_token)).status, 401);
    assert.equal((await refresh(s, body.refresh_token)).body.error, "invalid_grant");
    assert.equal(s.seen.invalidGrants, 1);
    // signed in again (a fresh refresh token): its access token works and it registers anew
    const fresh = await refresh(s, s.expectedRefresh());
    assert.equal(fresh.status, 200);
    assert.equal((await call(s, "GET", "/api/auth/me", fresh.body.access_token)).status, 200);
    const again = await (await call(s, "POST", "/api/devices", fresh.body.access_token, { kind: "desktop" })).json();
    assert.notEqual(again.id, reg.id);
    assert.deepEqual(s.registered, [reg.id, again.id]);
  } finally {
    s.close();
  }
});

test("this computer's own unlink ends its sign-in as the real server does; only the sender differs from a remote unlink", async () => {
  // issue #29: DELETE /api/devices/{id} (API.md) ends the device's sign-in, so the app's Sign out and an unlink from
  // another device look the same on the server; only the desktop's self sign-out mark tells them apart
  const s = await signInServers();
  try {
    const { body } = await refresh(s, "lab-refresh-1");
    const reg = await (await call(s, "POST", "/api/devices", body.access_token, { kind: "desktop" })).json();
    assert.equal((await call(s, "DELETE", `/api/devices/${reg.id}`, body.access_token)).status, 204);
    assert.deepEqual([s.devices, s.seen.unlinks], [[], 1]);
    assert.equal((await call(s, "GET", "/api/auth/me", body.access_token)).status, 401);
    assert.equal((await refresh(s, body.refresh_token)).body.error, "invalid_grant");
    // the app's session end afterwards is counted as tried (its token is refused)
    assert.equal((await call(s, "DELETE", "/api/auth/session", body.access_token)).status, 401);
    assert.equal(s.seen.endTries, 1);
    // an unknown id unlinks nothing and ends nothing
    const fresh = await refresh(s, s.expectedRefresh());
    assert.equal((await call(s, "DELETE", "/api/devices/lab-dev-none", fresh.body.access_token)).status, 204);
    assert.equal((await call(s, "GET", "/api/auth/me", fresh.body.access_token)).status, 200);
    assert.equal(s.seen.unlinks, 1);
  } finally {
    s.close();
  }
});

test("the page's session end makes accounts refuse the refresh token it had, and nothing else", async () => {
  const s = await signInServers();
  try {
    const { body } = await refresh(s, "lab-refresh-1");
    assert.equal((await call(s, "DELETE", "/api/auth/session", body.access_token)).status, 204);
    assert.equal((await refresh(s, body.refresh_token)).body.error, "invalid_grant");
    assert.equal(s.seen.ended, 1);
  } finally {
    s.close();
  }
});

test("the three lab scripts run the shared journey, and wincheck no longer expects the unlink wipe", () => {
  for (const f of ["installcheck.mjs", "wincheck.mjs", "accountcheck.mjs"]) {
    assert.ok(readFileSync(join(lab, f), "utf8").includes("await signInJourney({"), f);
  }
  const w = readFileSync(join(lab, "wincheck.mjs"), "utf8");
  assert.ok(!w.includes("an unlinked device is wiped and back at Welcome"));
  assert.ok(!w.includes("sync.unlink("));
  // the old journey runs only when asked by name
  assert.ok(w.includes("if (labExe && vaultEra && !only4)") && w.includes("if (labExe && vaultEra && existsSync(labExe))"));
  // issue #29: a Sign out here keeps the data; the unlink from another device erases it at the next sign-in
  const j = readFileSync(join(lab, "signinlab.mjs"), "utf8");
  assert.ok(j.includes("Sign out then sign in again erases nothing on this computer"));
  assert.ok(j.includes("its 401 asks to sign in again and erases nothing yet"));
  assert.ok(j.includes("this computer's data is erased (page, sign-in, kept screen time), no new device"));
  assert.ok(!j.includes("its data all there"), "the journey still expects the unlinked computer's data to stay");
});
