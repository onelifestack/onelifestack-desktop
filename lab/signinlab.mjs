// The sign-in through accounts against local fake servers, for a debug build (plan p1c, phase 2c, issue #28 M5). Shared
// by installcheck (--signin-exe), wincheck (--lab) and accountcheck: a made-up refresh token is planted under the lab's
// prefix, the build is opened with OLS_ACCOUNTS_BASE / OLS_API_BASE pointing here and a scratch webview profile, and the
// page's own calls are watched. Nothing signs in anywhere real; nothing is written under the app's own targets.
//
// signInJourney checks, in order:
// 1. the planted refresh token signs the app in at start (the page's /api/auth/me carries a refreshed access token);
// 2. after a restart, still signed in with the rotated refresh token the first run stored;
// 3. the page opens its own store and registers this computer once as a desktop; then signs out as the page does
//    (DELETE /api/devices/<id>, which ends this computer's sign-in as on the real server, then POST /api/auth/logout);
// 4. a fresh refresh token: signed in again, a second registration, and nothing on this computer was erased (a Sign out
//    here keeps the data, issue #29);
// 5. unlinked from another device (the server revokes this computer's sign-in: its access tokens get 401, its refresh
//    token invalid_grant, onelifestack-app DeviceService.remove): the app asks to sign in again; that 401 alone erases
//    nothing (a password change answers the same);
// 6. a fresh refresh token: signed in again, the device list no longer has this computer's device, so the unlink came
//    from elsewhere (owner decision 2026-12-05): the page's data, the lab's refresh token and its kept screen time are
//    erased, no third registration, and the page asks to sign in.
import { execFileSync, spawn } from "node:child_process";
import { createServer } from "node:http";
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { LAB_ENV, LAB_OUTBOX, LAB_PREFIX, credentialThere, writeLabCredential } from "./creds.mjs";

export const STORE = "onelifestack-wellbeing-lab-user"; // the page's IndexedDB database for the fake account
export const PAGE_TEXT = "document.body ? document.body.innerText : ''";
// IndexedDB database names of the page, as a JSON array string
export const DB_NAMES = "indexedDB.databases().then((l) => JSON.stringify(l.map((d) => d.name)), () => '[]')";
export const namesOf = (s) => { try { return JSON.parse(s ?? "[]"); } catch { return []; } };
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const kill = (pid) => { try { execFileSync("taskkill", ["/PID", String(pid), "/T", "/F"], { stdio: "ignore" }); } catch {} };
export async function until(test, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const v = await test();
    if (v) return v;
    await sleep(500);
  }
  return null;
}

// Fake accounts (a refresh token that rotates on each use; any other refresh token is invalid_grant) and a fake app
// server whose calls answer only an access token accounts handed out and nobody revoked. It holds the account's devices
// (the wellbeing page lists them, registers this computer, patches and deletes it). The session end
// (`DELETE /api/auth/session`) makes accounts refuse the refresh token it had; an unlink, by this computer's own
// `DELETE /api/devices/{id}` or `unlink(id)` (another device unlinks this one), revokes the whole sign-in as the real
// server does (API.md): every access token handed out so far gets 401, and the refresh token invalid_grant. Made-up
// values only.
export function signInServers() {
  const seen = { refreshes: [], bearers: [], posts: [], postAuth: [], ended: 0, endTries: 0, unlinks: 0, refused: 0, invalidGrants: 0 };
  const devices = []; // oldest first; the last one is "current" (the most recently registered still held)
  const registered = []; // every id handed out
  let n = 1;
  let validFrom = 1; // access tokens lab-access-<k> with k < validFrom were revoked by an unlink
  const accounts = createServer((req, res) => {
    let body = "";
    req.on("data", (d) => { body += d; });
    req.on("end", () => {
      const form = new URLSearchParams(body);
      if (req.method !== "POST" || req.url !== "/oauth2/token" || form.get("grant_type") !== "refresh_token") { res.writeHead(404); return res.end(); }
      const sent = form.get("refresh_token");
      seen.refreshes.push(sent);
      res.writeHead(sent === `lab-refresh-${n}` ? 200 : 400, { "Content-Type": "application/json" });
      if (sent !== `lab-refresh-${n}`) { seen.invalidGrants += 1; return res.end(JSON.stringify({ error: "invalid_grant" })); }
      n += 1;
      res.end(JSON.stringify({ access_token: `lab-access-${n - 1}`, refresh_token: `lab-refresh-${n}`, token_type: "Bearer", expires_in: 900 }));
    });
  });
  const listed = () => devices.map((d, i) => ({ ...d, current: i === devices.length - 1 }));
  const live = (auth) => {
    const k = Number((auth.match(/^Bearer lab-access-(\d+)$/) ?? [])[1]);
    return Number.isInteger(k) && k >= validFrom;
  };
  // the device leaves the list and this computer's whole sign-in ends (DeviceService.remove)
  const revoke = (id) => {
    const i = devices.findIndex((x) => x.id === id);
    if (i < 0) return false;
    devices.splice(i, 1);
    validFrom = n;
    n += 1;
    return true;
  };
  const app = createServer((req, res) => {
    let body = "";
    req.on("data", (d) => { body += d; });
    req.on("end", () => {
      const auth = req.headers.authorization ?? "";
      const url = (req.url ?? "").split("?")[0];
      const send = (status, value) => {
        res.writeHead(status, { "Content-Type": "application/json" });
        res.end(status === 204 ? "" : JSON.stringify(value ?? {}));
      };
      let json = {};
      try { json = body ? JSON.parse(body) : {}; } catch {}
      if (url === "/api/auth/session" && req.method === "DELETE") seen.endTries += 1;
      if (url === "/api/auth/me") {
        seen.bearers.push(auth);
        if (!live(auth)) seen.refused += 1;
        return live(auth) ? send(200, { id: "lab-user", email: "lab@example.invalid", displayName: "Lab" }) : send(401, {});
      }
      // a revoked sign-in's token is refused everywhere (an unlinked device's session ended)
      if (/^Bearer lab-access-\d+$/.test(auth) && !live(auth)) { seen.refused += 1; return send(401, {}); }
      const one = url.match(/^\/api\/devices\/([^/]+)$/);
      if (url === "/api/devices" && req.method === "GET") return send(200, listed());
      if (url === "/api/devices" && req.method === "POST") {
        seen.posts.push(json);
        seen.postAuth.push(auth);
        const id = `lab-dev-${registered.length + 1}`;
        registered.push(id);
        devices.push({ id, name: json.name ?? "", kind: json.kind, sync: true, everyday: true });
        return send(200, listed().at(-1));
      }
      if (one && req.method === "PATCH") {
        const d = devices.find((x) => x.id === one[1]);
        if (!d) return send(404, {});
        Object.assign(d, json, { id: d.id });
        return send(200, listed().find((x) => x.id === d.id));
      }
      if (one && req.method === "DELETE") {
        if (revoke(one[1])) seen.unlinks += 1;
        return send(204);
      }
      if (url === "/api/auth/session" && req.method === "DELETE") {
        seen.ended += 1;
        n += 1; // accounts now refuses the refresh token it had
        return send(204);
      }
      if (url === "/api/auth/logout" && req.method === "POST") return send(204);
      return send(404, {});
    });
  });
  const listen = (s) => new Promise((ok) => s.listen(0, "127.0.0.1", () => ok(`http://127.0.0.1:${s.address().port}`)));
  return Promise.all([listen(accounts), listen(app)]).then(([acc, api]) => ({
    accounts: acc, api, seen, devices, registered,
    // the refresh token accounts accepts now (a fresh one to plant after the session ended)
    expectedRefresh: () => `lab-refresh-${n}`,
    // another device unlinks `id`: it leaves the list, and this computer's whole sign-in is revoked
    unlink: (id) => { revoke(id); },
    close: () => { accounts.close(); app.close(); },
  }));
}

// opens `exe` with `env` and the debugging port; runs `what` in its page: an expression (awaited), or a function that
// gets `ask` (an awaited evaluate) and answers a value; the value, or a string saying why there was none
export async function evaluateIn(exe, env, what, { port, limitMs = 60000 } = {}) {
  const child = spawn(exe, [], { stdio: "ignore", env: { ...process.env, ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` } });
  try {
    const page = await until(async () => {
      try {
        const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
        return list.find((x) => x.type === "page" && /tauri\.localhost/.test(x.url));
      } catch { return null; }
    }, 60000);
    if (!page) return { error: "no page" };
    await sleep(3000);
    const ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((ok, bad) => { ws.onopen = ok; ws.onerror = bad; });
    let id = 0;
    const ask = (expression) => new Promise((ok) => {
      const i = ++id;
      ws.addEventListener("message", function h(m) { const msg = JSON.parse(m.data); if (msg.id === i) { ws.removeEventListener("message", h); ok(msg.result?.result?.value); } });
      ws.send(JSON.stringify({ id: i, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
    });
    const value = await Promise.race([
      typeof what === "function" ? what(ask) : ask(what),
      sleep(limitMs).then(() => `no answer in ${limitMs / 1000} s`),
    ]);
    ws.close();
    return { value };
  } finally {
    kill(child.pid);
    await sleep(2000);
  }
}

// markers in the page: a localStorage value and an IndexedDB database with one record. Answers JSON {names} (every
// IndexedDB database name now) or {error}.
export const plantExpression = (value, db = "ols-lab-before-update", lsKey = "ols.lab.marker") => `(async () => {
  try {
    localStorage.setItem(${JSON.stringify(lsKey)}, ${JSON.stringify(value)});
    await new Promise((ok, bad) => {
      const r = indexedDB.open(${JSON.stringify(db)}, 1);
      r.onupgradeneeded = () => r.result.createObjectStore("m");
      r.onerror = () => bad(r.error);
      r.onsuccess = () => {
        const db = r.result;
        const t = db.transaction("m", "readwrite");
        t.objectStore("m").put(${JSON.stringify(value)}, "marker");
        t.oncomplete = () => { db.close(); ok(); };
        t.onerror = () => bad(t.error);
      };
    });
    return JSON.stringify({ names: (await indexedDB.databases()).map((d) => d.name) });
  } catch (e) { return JSON.stringify({ error: String(e) }); }
})()`;
// what the page still has: the marker record, the localStorage value, every database name
export const readMarkerExpression = (db = "ols-lab-before-update", lsKey = "ols.lab.marker") => `(async () => {
  try {
    const names = (await indexedDB.databases()).map((d) => d.name);
    const record = await new Promise((ok, bad) => {
      const r = indexedDB.open(${JSON.stringify(db)});
      r.onerror = () => bad(r.error);
      r.onsuccess = () => {
        const db = r.result;
        try {
          const q = db.transaction("m", "readonly").objectStore("m").get("marker");
          q.onsuccess = () => { db.close(); ok(q.result ?? null); };
          q.onerror = () => { db.close(); bad(q.error); };
        } catch (e) { db.close(); bad(e); }
      };
    });
    return JSON.stringify({ names, record, local: localStorage.getItem(${JSON.stringify(lsKey)}) });
  } catch (e) { return JSON.stringify({ error: String(e) }); }
})()`;

const ME = "fetch('/api/auth/me').then((r) => r.status, (e) => 'failed: ' + e.message)";
const PANEL = "typeof window.__olsSignInPanel === 'function' ? !!window.__olsSignInPanel() : null";

/** The journey above, against `exe` (a debug build at this version). `record(name, ok, detail)` gets each result;
 * `extraEnv` is added to the launch (wincheck's tracker script, for one). Always closes its servers. */
export async function signInJourney({ exe, record, port, scratch, extraEnv = {} }) {
  mkdirSync(scratch, { recursive: true });
  const s = await signInServers();
  try {
    const target = `${LAB_PREFIX}refresh/${s.accounts}`;
    writeLabCredential(target, "lab-refresh-1");
    const env = { ...LAB_ENV, ...extraEnv, OLS_ACCOUNTS_BASE: `${s.accounts}/`, OLS_API_BASE: `${s.api}/`, WEBVIEW2_USER_DATA_FOLDER: join(scratch, "signin-webview") };
    const open = (what, limitMs) => evaluateIn(exe, env, what, { port, limitMs });
    const first = await open(ME);
    record(
      "lab build: a refresh token in Credential Manager (lab prefix) signs the app in at start; the page's /api/auth/me carries the refreshed access token",
      first.value === 200 && s.seen.refreshes[0] === "lab-refresh-1" && s.seen.bearers.includes("Bearer lab-access-1"),
      `${first.error ?? `answer ${first.value}`}; accounts saw ${s.seen.refreshes.length} refresh(es)`,
    );
    const second = await open(ME);
    record(
      "lab build: after a restart it is still signed in, with the rotated refresh token the first run stored",
      second.value === 200 && s.seen.refreshes.at(-1) === "lab-refresh-2" && s.seen.bearers.includes("Bearer lab-access-2"),
      `${second.error ?? `answer ${second.value}`}; refreshes in order: ${s.seen.refreshes.map((r) => (r ?? "none").replace(/^lab-refresh-/, "#")).join(", ")}`,
    );

    const kept = randomBytes(8).toString("hex");
    // the third open: the page's own gate (its store, this computer's registration), then its Sign out
    const third = await open(async (ask) => {
      const o = { store: false, recovery: null, signOut: null };
      const note = (t) => { if (/recovery code/i.test(t) && !o.recovery) o.recovery = t.replace(/\s+/g, " ").trim().slice(0, 100); };
      const end = Date.now() + 30000;
      while (Date.now() < end) {
        note((await ask(PAGE_TEXT)) ?? "");
        o.store = namesOf(await ask(DB_NAMES)).includes(STORE);
        if (o.store && s.seen.posts.length >= 1) break;
        await sleep(500);
      }
      await sleep(3000); // a second registration, or a recovery code screen, would show by now
      note((await ask(PAGE_TEXT)) ?? "");
      const dev = s.devices.at(-1);
      if (dev) {
        // the page's own sign-out calls, exactly as it makes them; a marker first (erased by a wipe of WebView data)
        o.planted = await ask(plantExpression(kept, "ols-lab-kept", "ols.lab.kept"));
        o.signOut = await ask(`(async () => {
          try {
            const d = await fetch("/api/devices/${dev.id}", { method: "DELETE" });
            const o = await fetch("/api/auth/logout", { method: "POST" });
            return d.status + "," + o.status;
          } catch (e) { return "failed: " + e.message; }
        })()`);
        await sleep(6000); // Chromium writes localStorage a little after it is set; the bridge ends the session
      }
      return o;
    }, 120000);
    const t = third.value;
    const posts = s.seen.posts;
    record(
      "lab build (0.3.0): signed in, the page opens its own store and registers this computer once as a desktop",
      !!t && typeof t === "object" && t.store && posts.length === 1 && posts[0].kind === "desktop" && !t.recovery,
      third.error ?? (typeof t === "object" ? `store ${STORE} ${t.store ? "there" : "missing"}; POST /api/devices seen ${posts.length} time(s) in the run (opens 1-3 together; the first sign-in registers, later ones find it listed)${posts.length ? `, kind ${posts.map((p) => JSON.stringify(p.kind)).join(", ")}` : ""}; ${t.recovery ? `a recovery code screen showed: "${t.recovery}"` : "no recovery code screen"}` : String(t)),
    );

    // what is still there after each step: the marker database and the localStorage value
    const keptNow = async (ask) => JSON.parse((await ask(readMarkerExpression("ols-lab-kept", "ols.lab.kept"))) ?? "{}");
    // the fourth open: a fresh refresh token (the sign-out forgot this computer's), the page signs in again
    const next = s.expectedRefresh();
    writeLabCredential(target, next);
    const fourth = await open(async (ask) => {
      const o = { names: [] };
      await until(async () => s.seen.posts.length >= 2, 30000);
      await sleep(3000); // a late wipe after the device was found gone would have landed by now
      o.me = await ask(ME);
      o.names = namesOf(await ask(DB_NAMES));
      o.kept = await keptNow(ask);
      o.panel = await ask(PANEL);
      return o;
    }, 120000);
    const f = fourth.value;
    const signedOut = typeof t === "object" && t ? t.signOut : null;
    // refresh #K planted -> accounts hands out lab-access-K: the second registration must carry it
    const nextAccess = `Bearer lab-access-${next.replace(/^lab-refresh-/, "")}`;
    const kp = typeof f === "object" && f ? f.kept ?? {} : {};
    const dbKept = !kp.error && kp.record === kept;
    const lsKept = kp.local === kept;
    record(
      "lab build: Sign out then sign in again erases nothing on this computer",
      !!f && typeof f === "object" && f.me === 200 && f.panel !== true && s.registered.length === 2 && s.seen.posts.length === 2 && s.seen.postAuth[1] === nextAccess && s.seen.unlinks >= 1 && s.seen.endTries >= 1 && dbKept,
      fourth.error ?? (typeof f === "object" ? `page's sign-out answers ${signedOut ?? "none"} (its unlink ended the sign-in: ${s.seen.unlinks}; the app's session end sent ${s.seen.endTries} time(s)); planted ${next}; then /api/auth/me ${f.me}, sign-in panel ${f.panel === true ? "shown" : "not shown"}, registrations ${s.registered.join(", ")} (second carried ${s.seen.postAuth[1] === nextAccess ? "the token issued after the re-plant" : `${s.seen.postAuth[1] ?? "none"}, expected ${nextAccess}`}); marker database ols-lab-kept ${dbKept ? "still there, same value" : `GONE or different${kp.error ? ` (${kp.error})` : ""}`}; localStorage ols.lab.kept ${lsKept ? "still there" : "not there (second witness; Chromium writes it lazily)"}; the page's own store ${STORE} ${f.names.includes(STORE) ? "listed (it is re-created on every open, so not evidence)" : "not listed"}` : String(f)),
    );

    // the fifth open: signed in (the fourth's rotated token), then another device unlinks this one. Its 401 alone can't
    // tell an unlink from a password change: the app asks to sign in again and erases nothing yet
    const fifth = await open(async (ask) => {
      const o = {};
      o.before = await ask(ME);
      const dev = s.devices.at(-1);
      o.unlinked = dev?.id ?? null;
      if (dev) s.unlink(dev.id);
      // the page's next account call is refused, its refresh too (invalid_grant): signed out here
      o.after = await ask(ME);
      o.panel = await until(async () => (await ask(PANEL)) === true, 30000);
      await sleep(5000); // a late wipe would have landed by now
      o.kept = await keptNow(ask);
      return o;
    }, 120000);
    const u = typeof fifth.value === "object" && fifth.value ? fifth.value : {};
    const uk = u.kept ?? {};
    record(
      "lab build: unlinked from another device: its 401 asks to sign in again and erases nothing yet",
      u.before === 200 && !!u.unlinked && u.after !== 200 && u.panel === true && s.seen.invalidGrants >= 1 && !uk.error && uk.record === kept,
      fifth.error ?? `before ${u.before}; unlinked ${u.unlinked ?? "nothing (no device)"}; then /api/auth/me ${u.after}, accounts refused ${s.seen.invalidGrants} refresh(es), sign-in panel ${u.panel ? "shown" : "NOT shown"}; marker ${!uk.error && uk.record === kept ? "still there" : `GONE or different${uk.error ? ` (${uk.error})` : ""}`}`,
    );
    // signed in again (a fresh refresh token): the device list has no such device and nobody signed out here, so the
    // unlink came from elsewhere (owner decision 2026-12-05, issue #29): the page's data, the sign-in and the kept screen
    // time are erased, no new device is registered, and the page asks to sign in
    const again = s.expectedRefresh();
    writeLabCredential(target, again);
    const listsBefore = s.seen.bearers.length;
    const sixth = await open(async (ask) => {
      const o = {};
      // the erase: off the page, WebView2's clear, then the start page asking to sign in
      o.panel = await until(async () => (await ask(PANEL)) === true, 45000);
      await sleep(3000);
      o.kept = await keptNow(ask);
      o.local = await ask("localStorage.getItem('ols.lab.kept')");
      return o;
    }, 120000);
    const g = typeof sixth.value === "object" && sixth.value ? sixth.value : {};
    const gone = !!g.kept && (!!g.kept.error || g.kept.record !== kept);
    const refreshKept = credentialThere(target);
    const outboxKept = existsSync(LAB_OUTBOX);
    record(
      "lab build: after the unlink from another device, signed in again: this computer's data is erased (page, sign-in, kept screen time), no new device",
      g.panel === true && gone && g.local !== kept && s.registered.length === 2 && !refreshKept && !outboxKept,
      sixth.error ?? `signed in with ${again} (${s.seen.bearers.length - listsBefore} account call(s)); sign-in panel ${g.panel === true ? "shown" : "NOT shown"}; marker database ${gone ? "erased" : "STILL THERE"}${g.kept?.error ? ` (${g.kept.error})` : ""}; localStorage ${g.local === kept ? "STILL THERE" : "erased"}; registrations ${s.registered.join(", ")}; lab refresh token ${refreshKept ? "STILL in Credential Manager" : "gone"}; kept screen time ${outboxKept ? "STILL on disk" : "gone"}`,
    );
  } catch (e) {
    record("lab build: signed in through accounts (journey)", false, String(e.message).slice(0, 200));
  } finally {
    s.close();
  }
}
