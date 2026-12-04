// Window check on Windows (desktop-pipeline docs/WINDOWS-CHECK.md, run on the Predator itself): starts the built app with
// a scratch webview profile (never the owner's), drives it over the DevTools protocol and checks the phase 1 journey:
//   1. the window shows the SPA's Welcome screen, reached through the /api bridge (GET /api/auth/me answers 401 from the server)
//   2. a second launch exits and leaves one copy running
//   3. after a restart, Welcome again
// and on each start: WebAssembly compiles under the CSP (sql.js), a non-UTF-8 body goes through the bridge, an absolute
// server URL goes through the bridge, and any other origin is refused.
// The account journey against a real server (sign up, vault set-up, recovery code) is lab/accountcheck.mjs.
// --lab (phase 4 and 5) also: the recovery file saved by "Download recovery file" and read back through the file
// picker; the toast in Action Center (generic words, gone once answered); Ruling 2026-12-01 (an ended session locks and
// asks to sign in, nothing erased, the device re-binds; an unlink wipes only once confirmed after signing in); the
// tray's Quit (a second launch with --lab-quit): the app ends within ~4 s, the page's last take first, no sync after.
// Pictures are the page's own (Page.captureScreenshot): never the screen. They land in lab/shots/.
//
// --lab <exe>: also the token's restart check against a local fake server (this script starts it on 127.0.0.1). It
// needs a build that reads OLS_API_BASE, which only debug builds do (a release build always talks to its own server):
// `cargo build -p onelifestack-desktop --features custom-protocol` (debug, with the SPA embedded) gives target/debug/onelifestack-desktop.exe.
// Signs in (POST /api/auth/token), checks the token is in Credential Manager (cmdkey) and an echo of it comes back
// redacted, quits, starts again, and GET /api/auth/me with the page's stand-in answers 200 (the fake server only
// accepts the real token). Then stop syncing deletes the credential, the page pulls the tracker's batch (tracker_take),
// and the pinned SPA's QR-pairing calls are replayed (poll, trade, account calls, register) with a restart: the paired
// desktop is still signed in, and the trade never reached the fake server (which spends tokens as API.md says). The
// fake server's credential
// (com.onelifestack.desktop.lab/http://127.0.0.1:<port>: every launch sets OLS_CRED_PREFIX, issue #19) and everything
// else under the lab's prefix is deleted at the end whatever happens; the owner's own targets
// (com.onelifestack.desktop/...) are never used by a debug build, and settings a release build creates in a run go.
// Usage: node lab/wincheck.mjs [path\to\OneLifeStack.exe] [--lab path\to\debug.exe]
//        (default target/release/onelifestack-desktop.exe)
import { spawn, execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { createServer } from "node:http";
import { mkdirSync, rmSync, writeFileSync, existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { LAB_ENV, LAB_PREFIX, credentialThere, deleteCredential, deleteUnder, guardOwnSettings } from "./creds.mjs";

const root = resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);
const labAt = args.indexOf("--lab");
const labExe = labAt >= 0 ? resolve(args[labAt + 1] ?? "") : null;
const positional = args.filter((a, i) => !a.startsWith("--") && (labAt < 0 || i !== labAt + 1));
// --phase4: only the phase 4 lab part (needs --lab); for working on it, never for a result
const only4 = args.includes("--phase4");
const portAt = args.indexOf("--port");
// (the port's value is not the exe; without --port, nothing is dropped)
const exe = resolve(positional.filter((a) => portAt < 0 || a !== args[portAt + 1])[0] ?? join(root, "target/release/onelifestack-desktop.exe"));
// the webview's debugging port (--port: another one, when a copy elsewhere holds 9333)
const port = portAt >= 0 ? Number(args[portAt + 1]) : 9333;
const scratch = join(root, ".desk/wincheck");
const shots = join(root, "lab/shots");
const WELCOME = "Your time, across your devices.";
const results = [];
const consoleLines = [];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// ok: true PASS, false FAIL, null NOT CHECKED (said plainly, never counted as a pass)
function record(name, ok, detail = "") {
  results.push({ name, ok, detail });
  const d = detail.length > 240 ? `${detail.slice(0, 240)}...` : detail;
  console.log(`${ok === null ? "NOT CHECKED" : ok ? "PASS" : "FAIL"} ${name}${d ? ` - ${d}` : ""}`);
}

// `lines`: an array that gets the app's stderr lines (the lab reads its "toast:" and "revoked:" lines; they name no
// reminder words)
function launch(path = exe, extra = {}, lines = null, argv = []) {
  const env = {
    ...process.env,
    ...extra,
    // a debug build keeps its Credential Manager targets under the lab's prefix, never the owner's (issue #19)
    ...LAB_ENV,
    WEBVIEW2_USER_DATA_FOLDER: join(scratch, "webview"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  };
  const child = spawn(path, argv, { env, stdio: ["ignore", "ignore", lines ? "pipe" : "ignore"] });
  if (lines) {
    let rest = "";
    child.stderr.on("data", (d) => {
      const parts = (rest + d.toString()).split(/\r?\n/);
      rest = parts.pop();
      for (const l of parts) lines.push({ at: Date.now(), line: l });
    });
  }
  return child;
}

// closes the window the way its X button does (WM_CLOSE; taskkill without /F): the app hides in the tray
function closeWindow(child) {
  try {
    execFileSync("taskkill", ["/PID", String(child.pid)], { stdio: "ignore" });
  } catch {}
}

async function pageTarget(timeoutMs = 60000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      const t = list.find((x) => x.type === "page" && /^https?:\/\/tauri\.localhost/.test(x.url));
      if (t) return t;
    } catch {}
    await sleep(500);
  }
  throw new Error("no page on the debugging port");
}

async function connect(wsUrl) {
  const ws = new WebSocket(wsUrl);
  await new Promise((ok, bad) => { ws.onopen = ok; ws.onerror = bad; });
  let id = 0;
  const waiting = new Map();
  const events = []; // other protocol events, for `on` (Page.fileChooserOpened)
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    if (msg.id && waiting.has(msg.id)) { waiting.get(msg.id)(msg); waiting.delete(msg.id); }
    else if (msg.method === "Runtime.consoleAPICalled") consoleLines.push(`${msg.params.type}: ${msg.params.args.map((a) => a.value ?? a.description).join(" ")}`);
    else if (msg.method === "Log.entryAdded") consoleLines.push(`${msg.params.entry.level}: ${msg.params.entry.text}`);
    else if (msg.method) events.push({ at: Date.now(), ...msg });
  };
  const send = (method, params = {}) => new Promise((ok) => { const i = ++id; waiting.set(i, ok); ws.send(JSON.stringify({ id: i, method, params })); });
  // the first event `method` after `since`, waited for up to `timeoutMs` (null when none came)
  const on = async (method, since, timeoutMs = 10000) => {
    const end = Date.now() + timeoutMs;
    while (Date.now() < end) {
      const e = events.find((x) => x.method === method && x.at >= since);
      if (e) return e;
      await sleep(100);
    }
    return null;
  };
  await send("Runtime.enable");
  await send("Log.enable");
  return { send, on, close: () => ws.close() };
}

async function evaluate(cdp, expression) {
  const r = await cdp.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  return r.result?.result?.value;
}

async function waitWelcome(cdp, timeoutMs = 60000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    const s = await evaluate(cdp, "JSON.stringify({ path: location.pathname, text: document.body ? document.body.innerText : '' })");
    const v = s ? JSON.parse(s) : null;
    if (v && v.path === "/welcome" && v.text.includes(WELCOME)) return v;
    await sleep(500);
  }
  const s = await evaluate(cdp, "JSON.stringify({ path: location.pathname, text: document.body ? document.body.innerText.slice(0, 300) : '' })");
  throw new Error(`no Welcome screen; page: ${s}`);
}

async function shot(cdp, name) {
  const r = await cdp.send("Page.captureScreenshot", { format: "png" });
  const f = join(shots, name);
  writeFileSync(f, Buffer.from(r.result.data, "base64"));
  return f;
}

function stop(child) {
  return new Promise((ok) => {
    if (child.exitCode !== null) return ok();
    child.once("exit", ok);
    spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
  });
}

async function run(label, child) {
  const t = await pageTarget();
  const cdp = await connect(t.webSocketDebuggerUrl);
  try {
    const v = await waitWelcome(cdp);
    record(`${label}: Welcome screen`, true, v.path);
    const me = await evaluate(cdp, "fetch('/api/auth/me').then(r => r.status, e => 'rejected: ' + e)");
    record(`${label}: /api reaches the server (GET /api/auth/me)`, me === 401, String(me));
    // a state-changing call the way the SPA makes one (csrf first, then POST): the bridge adds the XSRF header from its
    // cookie jar, so the server must not refuse it with 403. An empty sign-in changes nothing (400/401). Not a logout:
    // with no cookie session the bridge sends this computer's token as the account session, so a bare logout here
    // would sign a stored desktop out (follow-up 2).
    const post = await evaluate(cdp, "fetch('/api/auth/csrf').then(() => fetch('/api/auth/login', { method: 'POST', headers: { Accept: 'application/json', 'Content-Type': 'application/json' }, body: '{}' })).then(r => r.status, e => 'rejected: ' + e)");
    record(`${label}: POST through the bridge passes CSRF (POST /api/auth/login, empty)`, typeof post === "number" && post !== 403 && post < 500, String(post));
    // the device vault is sql.js (WebAssembly): the CSP must let the page compile wasm ('wasm-unsafe-eval')
    const wasm = await evaluate(cdp, "WebAssembly.compile(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])).then(() => 'compiled', e => 'refused: ' + e.message)");
    record(`${label}: WebAssembly compiles (the sql.js vault)`, wasm === "compiled", String(wasm));
    // binary bodies through the bridge: a non-UTF-8 body goes out and the answer comes back as bytes (a 4xx is fine)
    const bin = await evaluate(cdp, "fetch('/api/auth/me', { method: 'POST', headers: { 'Content-Type': 'application/octet-stream' }, body: new Uint8Array([255, 0, 128]) }).then(r => r.arrayBuffer().then(b => r.status + ' ' + b.byteLength + 'B'), e => 'rejected: ' + e)");
    record(`${label}: binary body through the bridge`, typeof bin === "string" && !bin.startsWith("rejected"), String(bin));
    // a sync-style call: absolute server URL with the page's own bearer; the bridge strips it (no token stored yet: 401)
    const server = await evaluate(cdp, "fetch('https://homelab.tail38d2ad.ts.net:8445/api/auth/me', { headers: { Authorization: 'Bearer page-supplied' } }).then(r => r.status, e => 'rejected: ' + e)");
    record(`${label}: absolute server URL goes through the bridge`, server === 401, String(server));
    const other = await evaluate(cdp, "fetch('https://example.com/api/x').then(r => 'answered ' + r.status, e => 'refused')");
    record(`${label}: any other origin is refused (CSP)`, other === "refused", String(other));
    // the navigation guard, with addresses it blocks (so nothing opens on the desktop): the window stays on the app and
    // window.open makes no window
    await evaluate(cdp, "location.href = 'http://127.0.0.1:9/away'; 'sent'");
    await sleep(2000);
    const stayed = await evaluate(cdp, "location.origin + location.pathname");
    record(`${label}: navigation away is refused (stays on the app)`, /^https?:\/\/tauri\.localhost\/welcome$/.test(String(stayed)), String(stayed));
    const popup = await evaluate(cdp, "String(window.open('http://127.0.0.1:9/popup'))");
    await sleep(1000);
    const pages = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()).filter((x) => x.type === "page").length;
    record(`${label}: window.open makes no window`, popup === "null" && pages === 1, `open() -> ${popup}, ${pages} page(s)`);
    // a blob: page in a frame (the SPA's file previews) still loads: the guard is for the window, not its frames
    const frame = await evaluate(cdp, `new Promise((ok) => {
      const f = document.createElement("iframe");
      f.src = URL.createObjectURL(new Blob(["<p>frame ok</p>"], { type: "text/html" }));
      f.onload = () => { const t = f.contentDocument && f.contentDocument.body ? f.contentDocument.body.innerText : "(no access)"; f.remove(); ok(t); };
      setTimeout(() => ok("timeout"), 5000);
      document.body.appendChild(f);
    })`);
    record(`${label}: a blob: frame loads`, frame === "frame ok", String(frame));
    // window.open of a blob: (a vault file, "Open in a new tab") shows in the app's own viewer, not nowhere. An HTML
    // file gets a sandboxed frame: it loads, but it can't reach this page (no contentDocument from here either).
    const viewer = await evaluate(cdp, `new Promise((ok) => {
      const u = URL.createObjectURL(new Blob(["<p>viewer ok</p><script>parent.document.title='escaped'<\\/script>"], { type: "text/html" }));
      const back = window.open(u, "_blank", "noopener");
      const v = document.getElementById("ols-file-viewer");
      const f = v && v.querySelector("iframe");
      if (!f) return ok("no viewer (open returned " + back + ")");
      const done = () => {
        const sealed = f.getAttribute("sandbox") === "" && f.contentDocument === null && document.title !== "escaped";
        v.querySelector("button").click();
        ok((sealed ? "sandboxed" : "not sandboxed") + (document.getElementById("ols-file-viewer") ? " (still open)" : ""));
      };
      f.onload = done;
      setTimeout(() => ok("timeout"), 5000);
    })`);
    record(`${label}: window.open(blob:) shows the in-app viewer (sandboxed), Close closes it`, viewer === "sandboxed", String(viewer));
    // a PDF gets the viewer, unsandboxed (the PDF viewer won't run sandboxed)
    const pdf = await evaluate(cdp, `new Promise((ok) => {
      window.open(URL.createObjectURL(new Blob(["%PDF-1.4\\n%%EOF"], { type: "application/pdf" })), "_blank");
      const v = document.getElementById("ols-file-viewer");
      const f = v && v.querySelector("iframe");
      const r = !f ? "no viewer" : f.hasAttribute("sandbox") ? "sandboxed" : "unsandboxed";
      if (v) v.querySelector("button").click();
      ok(r);
    })`);
    record(`${label}: window.open(PDF blob) shows the viewer, unsandboxed`, pdf === "unsandboxed", String(pdf));
    // a plain link to a blob (no target) goes to the viewer too (the window never navigates to a blob:)
    const link = await evaluate(cdp, `new Promise((ok) => {
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob(["link ok"], { type: "text/plain" }));
      document.body.appendChild(a);
      a.click();
      a.remove();
      const v = document.getElementById("ols-file-viewer");
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
      ok((v ? "viewer" : "no viewer") + (document.getElementById("ols-file-viewer") ? ", Esc left it open" : ""));
    })`);
    record(`${label}: a plain blob: link shows the viewer, Esc closes it`, link === "viewer", String(link));
    // HEAD on the pairing poll would mint a token with no body to take it from: the bridge answers 405 itself
    const head = await evaluate(cdp, "fetch('/api/pair/wincheck', { method: 'HEAD' }).then(r => r.status, e => 'rejected: ' + e)");
    record(`${label}: HEAD on the pairing poll is refused (405)`, head === 405, String(head));
    const title = await evaluate(cdp, "document.title");
    record(`${label}: page title`, typeof title === "string" && title.length > 0, title);
    record(`${label}: picture`, true, await shot(cdp, `${label}-welcome.png`));
    // last (it leaves a native "Open ... in <app>?" showing, which nothing here answers): a Word file is not shown in
    // the viewer (WebView2 would show an empty frame); it goes to open_file, which asks first and writes nothing yet
    const docx = await evaluate(cdp, `new Promise((ok) => {
      const t = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
      window.open(URL.createObjectURL(new Blob(["PK"], { type: t })), "_blank");
      setTimeout(() => ok(document.getElementById("ols-file-viewer") ? "viewer (blank frame)" : "handed to the app"), 1500);
    })`);
    record(`${label}: window.open(docx blob) goes to its app, not the viewer`, docx === "handed to the app", String(docx));
  } finally {
    cdp.close();
  }
  return child;
}

if (!only4 && !existsSync(exe)) { console.error(`no app at ${exe}: build it first`); process.exit(2); }
// another copy already answering on the debugging port (a lab run left over, or the app started by hand with the port
// open) would be driven instead of the one started here: refuse, and say which
{
  const busy = await fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json(), () => null);
  if (busy) {
    let who = "";
    try {
      who = execFileSync("netstat", ["-ano", "-p", "TCP"], { encoding: "utf8" }).split(/\r?\n/).filter((l) => l.includes(`:${port} `) && /LISTENING/.test(l)).join("; ");
      const pid = (who.match(/LISTENING\s+(\d+)/) ?? [])[1];
      if (pid) {
        // the webview's owner: the app that started it (its path says which build, its start time how old it is)
        who += ` | ${execFileSync("powershell", ["-NoProfile", "-Command", `$p = Get-CimInstance Win32_Process -Filter 'ProcessId=${Number(pid)}'; $q = Get-CimInstance Win32_Process -Filter ('ProcessId=' + $p.ParentProcessId); '{0} {1} started {2}' -f $q.ProcessId, $q.ExecutablePath, $q.CreationDate`], { encoding: "utf8" }).trim()}`;
      }
    } catch {}
    console.error(`the debugging port ${port} is taken already (${busy.map((p) => p.url).join(", ")}); ${who}. Quit that copy first.`);
    process.exit(2);
  }
}
rmSync(scratch, { recursive: true, force: true });
mkdirSync(scratch, { recursive: true });
mkdirSync(shots, { recursive: true });
// issue #19: an earlier run's lab targets go; the owner's own settings are noted, so any a release build creates in
// this run (it reads no OLS_CRED_PREFIX) are deleted at the end
deleteUnder(LAB_PREFIX);
const ownSettingsCreated = guardOwnSettings();

let first;
if (!only4) try {
  first = launch();
  await run("start", first);

  // a second launch hands over to the running copy and exits
  const second = launch();
  const exited = await Promise.race([new Promise((ok) => second.once("exit", () => ok(true))), sleep(15000).then(() => false)]);
  record("second launch exits (one copy)", exited);
  if (!exited) await stop(second);
  record("first copy still running", first.exitCode === null);

  await stop(first);
  await sleep(2000); // let msedgewebview2 let go of the profile
  first = launch();
  await run("restart", first);
} catch (e) {
  record("journey", false, e.message);
} finally {
  if (first) await stop(first);
  await sleep(2000);
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 1000 });
}

// ---- the token across a restart, against a local fake server (--lab) ----
const b64u = (o) => Buffer.from(JSON.stringify(o)).toString("base64url");
function fakeServer() {
  const sig = randomBytes(24).toString("base64url");
  const jwt = `${b64u({ alg: "HS256" })}.${b64u({ sid: "wincheck" })}.${sig}`;
  const seen = [];
  // app tokens as API.md has them: live, and whether a device is registered on it. The pairing poll mints one; the
  // trade (POST /api/auth/token/session) spends a token with no device (its session ends, a cookie session starts),
  // answers 409 has_device for one with a device and 401 for a spent one.
  const paired = `${b64u({ alg: "HS256" })}.${b64u({ sid: "wincheck-paired" })}.${randomBytes(24).toString("base64url")}`;
  const tokens = new Map([[jwt, { live: true, device: false }]]);
  const state = { trades: 0, browser: 0, registered: false };
  const server = createServer((req, res) => {
    const auth = req.headers.authorization ?? "";
    const bearer = auth.startsWith("Bearer ") ? auth.slice(7) : null;
    const name = bearer === jwt ? "real-token" : bearer === paired ? "paired-token" : auth ? "other-bearer" : "no-bearer";
    seen.push(`${req.method} ${req.url} ${name}`);
    req.resume();
    req.on("end", () => {
      const json = (status, o, extra = {}) => { res.writeHead(status, { "Content-Type": "application/json", ...extra }); res.end(o === undefined ? undefined : JSON.stringify(o)); };
      const path = req.url.split("?")[0];
      const live = bearer !== null && tokens.get(bearer)?.live === true;
      const browser = /(?:^|; )ols_session=browser-/.test(req.headers.cookie ?? "");
      if (req.method === "POST" && path === "/api/auth/token") return json(200, { token: jwt, expiresAt: "2099-01-01T00:00:00Z", user: { id: "u" } });
      if (req.method === "GET" && path === "/api/pair/wincheck-pair") {
        tokens.set(paired, { live: true, device: false });
        return json(200, { status: "done", sealedRoot: "cm9vdA", token: paired, expiresAt: "2099-01-01T00:00:00Z" });
      }
      if (req.method === "POST" && path === "/api/auth/token/session") {
        state.trades++;
        if (live && tokens.get(bearer).device) return json(409, { code: "has_device" });
        if (!live) return json(401, { code: "unauthorized" });
        tokens.get(bearer).live = false;
        state.browser++;
        return json(204, undefined, { "Set-Cookie": `ols_session=browser-${state.browser}; Path=/; HttpOnly` });
      }
      if (req.method === "POST" && path === "/api/devices") {
        if (!live && !browser) return json(401, { code: "unauthorized" });
        if (live) tokens.get(bearer).device = true;
        state.registered = true;
        return json(201, { id: "wincheck-device", kind: "desktop" });
      }
      // the SPA's vault gate lists the account's devices once signed in; a device registered here stays listed (a list
      // without it is a confirmed unlink, and the app wipes: Ruling 2026-12-01)
      const listed = state.registered ? [{ id: "wincheck-device", kind: "desktop", current: live && tokens.get(bearer)?.device === true }] : [];
      if (req.method === "GET" && path === "/api/devices") return live || browser ? json(200, listed) : json(401, { code: "unauthorized" });
      if (req.method === "GET" && path === "/api/auth/me") return live || browser ? json(200, { id: "u", email: "wincheck@example.invalid" }) : json(401, { code: "unauthorized" });
      // echoes what it was sent: the bridge must not let the token through
      if (path === "/api/other") return json(200, { youSent: auth, signatureAlone: auth.split(".")[2] ?? "" });
      if (req.method === "DELETE" && path === "/api/auth/session") return json(204);
      return json(404, { code: "not_found" });
    });
  });
  return new Promise((ok) => server.listen(0, "127.0.0.1", () => ok({ server, origin: `http://127.0.0.1:${server.address().port}`, jwt, sig, seen, paired, tokens, state })));
}

// Credential Manager through cmdkey (lab/creds.mjs): the whole list, names only (`/list:<filter>` didn't match a
// generic credential's name here); a debug build's targets are under LAB_PREFIX

async function labPage() {
  const cdp = await connect((await pageTarget()).webSocketDebuggerUrl);
  // the SPA starts up on its own; give it a moment so its own calls don't race the checks
  await sleep(3000);
  return cdp;
}

if (labExe && !only4) {
  if (!existsSync(labExe)) {
    record("lab build", false, `no app at ${labExe}: cargo build -p onelifestack-desktop --features custom-protocol`);
  } else {
    const fake = await fakeServer();
    const target = `${LAB_PREFIX}${fake.origin}`;
    // the debug build plays these two apps in front (two 5 s samples each, with input), so the tracker records real
    // sessions in a headless run (OLS_TRACKER_SCRIPT, debug builds only)
    // tracking is off until allowed (PR #8 follow-up 2): the debug answer for this run, never stored
    const env = { OLS_API_BASE: fake.origin, OLS_TRACKER_SCRIPT: "lab-one.exe,lab-two.exe", OLS_TRACKING_CONSENT: "allow" };
    deleteCredential(target);
    let app;
    try {
      rmSync(scratch, { recursive: true, force: true });
      mkdirSync(scratch, { recursive: true });
      app = launch(labExe, env);
      let cdp = await labPage();
      const signIn = await evaluate(cdp, "fetch('/api/auth/token', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' }).then(r => r.text())");
      const standIn = (() => { try { return JSON.parse(signIn).token; } catch { return null; } })();
      record("lab: sign in gives the page a stand-in, not the token", typeof standIn === "string" && !signIn.includes(fake.sig), standIn ?? String(signIn));
      record("lab: the token is in Credential Manager", credentialThere(target), target);
      const bearer = JSON.stringify(`Bearer ${standIn}`);
      const me = await evaluate(cdp, `fetch('/api/auth/me', { headers: { Authorization: ${bearer} } }).then(r => r.status)`);
      record("lab: /api/auth/me with the stand-in (200)", me === 200, String(me));
      const echo = await evaluate(cdp, `fetch('/api/other', { headers: { Authorization: ${bearer} } }).then(r => r.text())`);
      record("lab: an answer that echoes the token is redacted", typeof echo === "string" && !echo.includes(fake.sig) && echo.includes("held-by-the-app"), String(echo));
      cdp.close();

      // Quit and start again: the token comes back from Credential Manager
      await stop(app);
      await sleep(2000);
      app = launch(labExe, env);
      cdp = await labPage();
      const after = await evaluate(cdp, `fetch('/api/auth/me', { headers: { Authorization: ${bearer} } }).then(r => r.status)`);
      record("lab: after a restart, /api/auth/me through the bridge (200)", after === 200, String(after));
      record("lab: after a restart, the server saw the real token", fake.seen.filter((l) => l.startsWith("GET /api/auth/me ")).at(-1)?.endsWith("real-token") === true, fake.seen.slice(-3).join(" | "));

      // stop syncing: the credential is deleted
      const out = await evaluate(cdp, `fetch('/api/auth/session', { method: 'DELETE', headers: { Authorization: ${bearer} } }).then(r => r.status)`);
      record("lab: stop syncing deletes the credential", out === 204 && !credentialThere(target), `${out}, credential ${credentialThere(target) ? "still there" : "gone"}`);

      // the tracker's delivery (phase 3): the page pulls what was recorded (tracker_take). Scripted apps: lab-one for
      // two samples, lab-two for two, ...; after 25 s both have a closed session (a session is recorded when it ends
      // or its hour turns)
      await sleep(25000);
      const took = await evaluate(cdp, `window.__TAURI_INTERNALS__.invoke('tracker_take', {}).then((b) => JSON.stringify(b), (e) => 'refused: ' + e)`);
      let batch = null;
      try { batch = JSON.parse(took); } catch {}
      const ids = batch ? batch.apps.map((a) => a.appId).sort().join(",") : "";
      const shaped = batch && Number.isInteger(batch.id) && batch.hours.length >= 1 && batch.sessions.length >= 2 && ids === "lab-one.exe,lab-two.exe"
        && batch.hours.every((h) => ["lab-one.exe", "lab-two.exe"].includes(h.appId) && Number.isInteger(h.hourStart) && h.hourStart % 3600000 === 0 && Number.isInteger(h.seconds) && h.seconds > 0)
        && batch.sessions.every((s) => s.end - s.start >= 5000 && Object.keys(s).sort().join() === "appId,end,start");
      record("lab: tracker_take delivers recorded hours, sessions and apps in the contract's shape", !!shaped,
        batch ? `${batch.hours.map((h) => `${h.appId} ${h.seconds}s`).join(", ")}; ${batch.sessions.length} session(s); apps ${ids}` : String(took));
      const again = await evaluate(cdp, `window.__TAURI_INTERNALS__.invoke('tracker_take', {}).then((b) => b.id, (e) => 'refused: ' + e)`);
      record("lab: an unacked batch comes again with the same id", batch && again === batch.id, `${again} vs ${batch && batch.id}`);
      const next = await evaluate(cdp, `window.__TAURI_INTERNALS__.invoke('tracker_take', { ack: ${batch ? batch.id : 0} }).then((b) => JSON.stringify({ id: b.id, s: b.sessions.map((x) => x.start) }), (e) => 'refused: ' + e)`);
      const nextB = (() => { try { return JSON.parse(next); } catch { return null; } })();
      record("lab: once acked, the next batch is new", !!nextB && nextB.id !== batch?.id && !nextB.s.some((s) => batch?.sessions.some((x) => x.start === s)), String(next));
      const settings = await evaluate(cdp, "window.__TAURI_INTERNALS__.invoke('tracker_settings', {}).then((v) => JSON.stringify(v), (e) => 'refused: ' + e)");
      record("lab: tracker_settings answers with the notice and the apps seen", typeof settings === "string" && settings.includes("never records window titles") && settings.includes("lab-two.exe"), String(settings).slice(0, 200));
      // issue #19: the page reads whether tracking is on; asking while it is allowed shows no confirm and changes nothing
      const status = await evaluate(cdp, "window.__TAURI_INTERNALS__.invoke('tracker_status').then((v) => JSON.stringify(v), (e) => 'refused: ' + e)");
      record("lab: tracker_status says tracking is allowed and not paused", status === JSON.stringify({ consent: "allowed", pausedUntil: null }), String(status));
      const asked = await evaluate(cdp, "window.__TAURI_INTERNALS__.invoke('tracker_ask_consent').then((v) => JSON.stringify(v), (e) => 'refused: ' + e)");
      record("lab: tracker_ask_consent while allowed answers the status (no confirm)", asked === status, String(asked));
      // (OLS_TRACKING_CONSENT answers for the run only; the sign-in above is under the lab's prefix, so the app read it)
      record("lab: the run's answer is not stored", !credentialThere(`${LAB_PREFIX}settings/tracking`), `${LAB_PREFIX}settings/tracking`);
      // the "Apps to ignore" panel the tray opens (drawn by bridge.js): looked at, then closed without saving (Save would
      // write the ignore list, which is one per Windows user, not per server)
      await evaluate(cdp, "window.dispatchEvent(new Event('ols-ignore-apps')); 'ok'");
      await sleep(1500);
      const panel = await evaluate(cdp, "(document.getElementById('ols-ignore-apps') || {}).innerText || 'no panel'");
      record("lab: the Apps to ignore panel shows the notice and the apps seen", typeof panel === "string" && panel.includes("never records window titles") && panel.includes("lab-one.exe"), String(panel).slice(0, 160));
      record("lab: picture of the Apps to ignore panel", true, await shot(cdp, "lab-ignore-apps.png"));
      await evaluate(cdp, "[...document.querySelectorAll('#ols-ignore-apps button')].find((b) => b.textContent === 'Close')?.click(); 'ok'");

      // QR pairing the way the pinned SPA's PairPage.join makes its calls (follow-up 2): the poll hands over a token,
      // tradeTokenForSession sends its stand-in, then account calls go without a bearer (the "cookie session"). The
      // fake server spends a traded token as API.md says, so a trade that reached it would fail the restart check.
      // (The pairing screens themselves aren't driven: approving needs a claiming device's crypto, which the fake
      // server doesn't have.)
      const poll = await evaluate(cdp, "fetch('/api/pair/wincheck-pair', { headers: { 'X-Pair-Secret': 'wincheck' } }).then(r => r.text())");
      const pairStandIn = (() => { try { return JSON.parse(poll).token; } catch { return null; } })();
      record("lab: pairing poll gives the page a stand-in", typeof pairStandIn === "string" && !poll.includes(fake.paired.split(".")[2]), String(pairStandIn));
      const trade = await evaluate(cdp, `fetch('/api/auth/token/session', { method: 'POST', headers: { Authorization: ${JSON.stringify(`Bearer ${pairStandIn}`)}, Accept: 'application/json' }, credentials: 'same-origin' }).then(r => r.status)`);
      record("lab: the trade is answered by the app, not spent on the server", trade === 204 && fake.state.trades === 0, `${trade}, ${fake.state.trades} trade(s) reached the server`);
      record("lab: the paired token is in Credential Manager", credentialThere(target), target);
      const meNow = await evaluate(cdp, "fetch('/api/auth/me').then(r => r.status)");
      record("lab: account call after pairing (200)", meNow === 200, String(meNow));
      const reg = await evaluate(cdp, "fetch('/api/devices', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ name: 'Wincheck', kind: 'web', boxPub: 'a', signPub: 'b' }) }).then(r => r.status)");
      record("lab: this computer registers on the paired token", reg === 201 && fake.tokens.get(fake.paired)?.device === true, String(reg));
      cdp.close();
      await stop(app);
      await sleep(2000);
      app = launch(labExe, env);
      cdp = await labPage();
      const meAfter = await evaluate(cdp, "fetch('/api/auth/me').then(r => r.status)");
      const lastMe = fake.seen.filter((l) => l.startsWith("GET /api/auth/me ")).at(-1) ?? "";
      record("lab: after a restart, a QR-paired desktop is still signed in (GET /api/auth/me 200)", meAfter === 200 && lastMe.endsWith("paired-token"), `${meAfter}, ${lastMe}`);
      cdp.close();
    } catch (e) {
      record("lab journey", false, e.message);
    } finally {
      if (app) await stop(app);
      deleteCredential(target);
      fake.server.close();
      await sleep(2000);
      rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 1000 });
    }
  }
}

// ---- phase 4 (--lab): sync, presence and reminders against a fake server, the window hidden in the tray ----
// The fake server answers the calls the pinned SPA makes as onelifestack-app docs/API.md says (an accounts-only server:
// accounts, the vault check, devices, the relay and presence); everything else is 404 not_here. It can't open what the
// relay carries (sealed with the account's data key), so it records who sent what and when.
function syncServer() {
  const log = []; // { at, method, path, session }
  const sessions = new Map(); // cookie value -> { live, device }
  const devices = new Map(); // id -> DeviceView (+ unlinked)
  const rebinds = []; // { at, id }
  let n = 0;
  // accounts by email (PR #14 review 1: a second account can sign in on the same computer); each has its own id,
  // devices and account check
  const user = (u) => ({
    id: u.id, email: u.email, displayName: u.displayName, emailVerified: true, onboardingCompleted: true, profile: {},
    settings: {}, createdAt: new Date().toISOString(), role: u.id === "u-lab" ? "owner" : "member", selfPersonId: null,
  });
  const accounts = new Map();
  const accountFor = (email, displayName) => {
    const e = String(email ?? "lab@example.invalid").toLowerCase();
    if (!accounts.has(e)) accounts.set(e, { id: accounts.size ? `u-lab-${accounts.size + 1}` : "u-lab", email: e, displayName: String(displayName ?? "Lab"), check: null });
    return accounts.get(e);
  };
  let account = accountFor("lab@example.invalid", "Lab");
  const server = createServer((req, res) => {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      const path = req.url.split("?")[0];
      const cookie = (/(?:^|; )ols_session=([^;]+)/.exec(req.headers.cookie ?? "") ?? [])[1] ?? null;
      const s = cookie ? sessions.get(cookie) : null;
      const live = !!s?.live;
      log.push({ at: Date.now(), method: req.method, path, session: cookie, live });
      let body = {};
      try { body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : {}; } catch {}
      const json = (status, o, extra = {}) => { res.writeHead(status, { "Content-Type": "application/json", ...extra }); res.end(o === undefined ? undefined : JSON.stringify(o)); };
      const signedIn = (status, who) => {
        const id = `s-${++n}-${randomBytes(6).toString("hex")}`;
        sessions.set(id, { live: true, device: null, account: who });
        return json(status, user(who), { "Set-Cookie": `ols_session=${id}; Path=/; HttpOnly` });
      };
      const me = s?.account ?? account;
      const view = (d) => ({ id: d.id, name: d.name, kind: d.kind, boxPub: d.boxPub, signPub: d.signPub, sync: true, lastSeenAt: new Date().toISOString(), current: d.id === s?.device, live: !d.unlinked });
      if (req.method === "GET" && path === "/api/auth/csrf") return json(200, { headerName: "X-XSRF-TOKEN", token: "lab-xsrf" }, { "Set-Cookie": "XSRF-TOKEN=lab-xsrf; Path=/" });
      if (req.method === "GET" && path === "/api/auth/registration") return json(200, { mode: "open", ownerSetup: false });
      if (req.method === "POST" && path === "/api/auth/register") {
        account = accountFor(body.email, body.displayName);
        account.displayName = String(body.displayName ?? account.displayName);
        return signedIn(201, account);
      }
      if (req.method === "POST" && path === "/api/auth/login") return signedIn(200, accountFor(body.email));
      if (req.method === "POST" && path === "/api/auth/logout") { if (s) s.live = false; return json(204); }
      if (req.method === "GET" && path === "/api/version") return json(200, { version: "lab" });
      if (!live) return json(401, { code: "unauthorized" });
      if (req.method === "GET" && (path === "/api/auth/me" || path === "/api/me")) return json(200, user(me));
      if (req.method === "PATCH" && path.startsWith("/api/me/")) return json(200, user(me));
      if (req.method === "POST" && path === "/api/me/onboarding") return json(200, user(me));
      if (path === "/api/account/vault-check") {
        if (req.method === "GET") return json(200, me.check ? { check: me.check } : {});
        if (req.method === "PUT") { if (me.check) return json(409, { code: "exists" }); me.check = body.check; return json(204); }
      }
      if (path === "/api/devices" && (req.method === "GET" || req.method === "HEAD")) return json(200, [...devices.values()].filter((d) => !d.unlinked && d.account === me).map(view));
      if (path === "/api/devices" && req.method === "POST") {
        if (s.device) return json(409, { code: "already_registered" });
        // a re-bind (API.md R-P1-8): the device moves to this sign-in, same id; unknown or unlinked: 404. (The fake
        // can't check the proof; the real server does.)
        if (body.rebind) {
          const d = devices.get(String(body.rebind.deviceId ?? ""));
          if (!d || d.unlinked || d.account !== me) return json(404, { code: "not_found" });
          for (const o of sessions.values()) if (o !== s && o.device === d.id) { o.device = null; o.live = false; }
          s.device = d.id;
          rebinds.push({ at: Date.now(), id: d.id });
          return json(200, view(d));
        }
        const d = { id: `dev-${++n}`, name: String(body.name ?? ""), kind: String(body.kind ?? ""), boxPub: body.boxPub, signPub: body.signPub, unlinked: false, account: me };
        devices.set(d.id, d);
        s.device = d.id;
        return json(201, view(d));
      }
      if (req.method === "PATCH" && path.startsWith("/api/devices/")) {
        const d = devices.get(path.slice("/api/devices/".length));
        if (!d || d.unlinked) return json(404, { code: "not_found" });
        if (typeof body.name === "string") d.name = body.name;
        return json(200, view(d));
      }
      if (path.startsWith("/api/relay/")) {
        if (!s.device) return json(409, { code: "no_device" });
        if (req.method === "POST" && path === "/api/relay/batches") return json(202, { delivered: [] });
        if (req.method === "GET" && path === "/api/relay/batches") return json(200, { items: [], more: false });
        if (req.method === "POST" && path === "/api/relay/ack") return json(204);
        if (req.method === "PUT" && path === "/api/relay/presence") return json(204);
        if (req.method === "GET" && path === "/api/relay/presence") return json(200, []);
      }
      return json(404, { code: "not_here", detail: "This server only keeps accounts. Your records live on your devices." });
    });
  });
  // the device is unlinked from another device: it is marked unlinked and its session ends (its calls get 401)
  const unlink = (id) => {
    const d = devices.get(id);
    if (d) d.unlinked = true;
    for (const s of sessions.values()) if (s.device === id) s.live = false;
  };
  // a password change or "sign out everywhere": the device's session ends, the device stays linked (and listed)
  const endSession = (id) => {
    for (const s of sessions.values()) if (s.device === id) s.live = false;
  };
  return new Promise((ok) => server.listen(0, "127.0.0.1", () => ok({ server, origin: `http://127.0.0.1:${server.address().port}`, log, devices, unlink, endSession, rebinds })));
}

const pageState = (cdp) => evaluate(cdp, "JSON.stringify({ path: location.pathname, text: document.body ? document.body.innerText : '' })").then((s) => (s ? JSON.parse(s) : { path: "", text: "" }));
async function waitFor(cdp, test, what, timeoutMs = 60000) {
  const end = Date.now() + timeoutMs;
  let v;
  while (Date.now() < end) {
    try { v = await pageState(cdp); } catch { v = null; }
    if (v && test(v)) return v;
    await sleep(500);
  }
  throw new Error(`waited for ${what}; page ${v?.path}: ${(v?.text ?? "").slice(0, 300).replace(/\s+/g, " ")}`);
}
// a click on the button or link whose own text is exactly `label` (false when there is none)
const clickIf = (cdp, label) => evaluate(cdp, `(() => {
  const el = [...document.querySelectorAll("button, a")].find((b) => b.innerText.trim() === ${JSON.stringify(label)} && !b.disabled);
  if (!el) return false;
  el.click();
  return true;
})()`);
async function click(cdp, label) {
  if (!(await clickIf(cdp, label))) throw new Error(`no "${label}" to click`);
}
// types into the field labelled `label` the way React notices (the native setter, then input and change events)
async function fill(cdp, label, value) {
  const ok = await evaluate(cdp, `(() => {
    const l = [...document.querySelectorAll("label")].find((x) => x.innerText.trim().startsWith(${JSON.stringify(label)}));
    const el = l && (l.htmlFor ? document.getElementById(l.htmlFor) : l.querySelector("input, textarea, select"));
    if (!el) return false;
    const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value").set.call(el, ${JSON.stringify(value)});
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return true;
  })()`);
  if (!ok) throw new Error(`no field "${label}"`);
}
// the same for a field or button that has only an aria-label (the sign-in form)
async function fillAria(cdp, label, value) {
  const ok = await evaluate(cdp, `(() => {
    const el = document.querySelector(${JSON.stringify(`input[aria-label="${label}"]`)});
    if (!el) return false;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(el, ${JSON.stringify(value)});
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return true;
  })()`);
  if (!ok) throw new Error(`no field "${label}"`);
}
const clickAria = (cdp, label) => evaluate(cdp, `(() => {
  const el = document.querySelector(${JSON.stringify(`button[aria-label="${label}"]`)});
  if (!el || el.disabled) return false;
  el.click();
  return true;
})()`);
// the app's toasts in Action Center (WinRT's history, through Windows PowerShell): [{ tag, group, xml }]. A debug build
// shows its toasts under PowerShell's AppUserModelID (toast.rs), an installed one under its identifier.
const POWERSHELL_AUMID = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe";
function actionCenter(aumid) {
  const id = aumid.replace(/'/g, "''");
  const ps = `[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null
$h = @([Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory('${id}'))
$s = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('${id}').Setting
ConvertTo-Json -Compress -Depth 3 @{ setting = "$s"; count = $h.Count; items = @($h | Where-Object { $_.Group -eq 'ols' } | ForEach-Object { @{ tag = $_.Tag; group = $_.Group; xml = $_.Content.GetXml() } }) }`;
  try {
    const out = JSON.parse(execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" }).trim());
    const items = [].concat(out.items ?? []);
    items.note = `Windows' setting for it: ${out.setting}; ${out.count} toast(s) of that app in Action Center`;
    return items;
  } catch (e) {
    const none = [];
    none.note = String(e.message).slice(0, 200);
    return none;
  }
}
// this Windows user's Downloads folder (where WebView2 saves a download by default)
function downloadsFolder() {
  try {
    return execFileSync("powershell", ["-NoProfile", "-Command", "(New-Object -ComObject Shell.Application).NameSpace('shell:Downloads').Self.Path"], { encoding: "utf8" }).trim();
  } catch {
    return join(process.env.USERPROFILE ?? "", "Downloads");
  }
}
// after a 401 (the vault locked, the sign-in asked for): sign in again and unlock with the recovery code; true once the
// app is back past both (Home or an unlinked screen), with what was passed
async function signInAndUnlock(cdp, email, password, code, timeoutMs = 120000) {
  const passed = [];
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    const v = await pageState(cdp).catch(() => null);
    if (!v) { await sleep(500); continue; }
    if (await evaluate(cdp, `!!document.querySelector('input[aria-label="Password"]')`)) {
      if (await evaluate(cdp, `!!document.querySelector('input[aria-label="Email address"]')`)) await fillAria(cdp, "Email address", email);
      await fillAria(cdp, "Password", password);
      await clickAria(cdp, "Sign in");
      passed.push("signed in");
      await sleep(2500);
      continue;
    }
    if (v.text.includes("Your recovery code") && (await evaluate(cdp, `[...document.querySelectorAll("label")].some((l) => l.innerText.trim().startsWith("Your recovery code"))`))) {
      await fill(cdp, "Your recovery code", code);
      if (await clickIf(cdp, "Unlock")) passed.push("unlocked");
      await sleep(2500);
      continue;
    }
    if (await clickIf(cdp, "Use my recovery code")) { passed.push("use the code"); await sleep(800); continue; }
    if (/(^\/$|^\/home)/.test(v.path) && !/Sign in|locked/i.test(v.text)) return { ok: true, passed, v };
    if (v.text.includes("was unlinked") || v.text.includes(WELCOME)) return { ok: true, passed, v };
    await sleep(700);
  }
  return { ok: false, passed, v: await pageState(cdp).catch(() => ({ path: "", text: "" })) };
}
// the SPA's own router, without a reload (a reload locks the vault)
const go = (cdp, path) => evaluate(cdp, `history.pushState({}, "", ${JSON.stringify(path)}); dispatchEvent(new PopStateEvent("popstate")); "ok"`);

if (labExe && existsSync(labExe)) {
  const sync = await syncServer();
  const target = `${LAB_PREFIX}${sync.origin}`;
  const lines = [];
  const after = (t, re) => lines.find((l) => l.at >= t && re.test(l.line));
  const env = {
    OLS_API_BASE: sync.origin,
    OLS_TRACKER_SCRIPT: "lab-one.exe,lab-two.exe", // two apps in front by turns, with input (debug builds only)
    OLS_TRACKING_CONSENT: "allow", // this run's answer to "may OneLifeStack track?", never stored
    OLS_TOAST_ANSWER: "done", // presses Done on each toast after a few seconds, through the toast's own path
  };
  deleteCredential(target);
  let app;
  let cdp;
  try {
    rmSync(scratch, { recursive: true, force: true });
    mkdirSync(scratch, { recursive: true });
    app = launch(labExe, env, lines);
    cdp = await connect((await pageTarget()).webSocketDebuggerUrl);

    // ---- in: a new account, the vault's set-up (recovery code and file), screen time's onboarding ----
    const email = "lab@example.invalid";
    const password = `Lab-${randomBytes(12).toString("base64url")}!9`;
    await waitFor(cdp, (v) => v.text.includes(WELCOME), "Welcome");
    await click(cdp, "Create account");
    await waitFor(cdp, (v) => v.text.includes("Password"), "the sign-up form");
    await fill(cdp, "Your name", "Lab Check");
    await fill(cdp, "Email address", email);
    await fill(cdp, "Password", password);
    await click(cdp, "Create account");
    await waitFor(cdp, (v) => /Continue|Make my recovery code|Show my recovery code/.test(v.text), "the vault set-up", 90000);
    for (const l of ["Continue", "Show my recovery code", "Make my recovery code"]) if (await clickIf(cdp, l)) break;
    await waitFor(cdp, (v) => v.text.includes("I've kept it safe"), "the recovery code");
    const code = await evaluate(cdp, `[...document.querySelectorAll('[aria-label="Recovery code"] span')].map((s) => s.innerText.trim()).join("-")`);
    // "Download recovery file" is an <a download> to a blob: URL; WebView2 saves it to this user's Downloads (issue #11)
    const downloads = downloadsFolder();
    const fileName = `OneLifeStack recovery code ${code.replace(/-/g, "").slice(-4).toUpperCase()}.txt`;
    const savedFile = join(downloads, fileName);
    rmSync(savedFile, { force: true });
    const downloadAt = Date.now();
    await evaluate(cdp, `(() => { const b = [...document.querySelectorAll("button")].find((x) => x.innerText.trim() === "Download recovery file"); b && b.click(); return !!b; })()`);
    let saved = false;
    while (!saved && Date.now() < downloadAt + 15000) { saved = existsSync(savedFile) && readFileSync(savedFile, "utf8").replace(/[\s-]/g, "").includes(code.replace(/-/g, "")); if (!saved) await sleep(300); }
    record("phase 5: Download recovery file saves the file (the code is in it)", saved, saved ? savedFile : `nothing at ${savedFile} in 15 s`);
    await click(cdp, "I've kept it safe");
    await waitFor(cdp, (v) => v.text.includes("The last group of your code"), "the code check");
    // "Upload the recovery file instead" opens a file picker (intercepted here: the protocol answers it with the file just
    // saved, so nobody has to pick); the vault checks the code in it
    await cdp.send("Page.enable");
    await cdp.send("Page.setInterceptFileChooserDialog", { enabled: true });
    const pickAt = Date.now();
    // a file chooser opens only on a user gesture: this click is sent as one
    await cdp.send("Runtime.evaluate", {
      expression: `(() => { const b = [...document.querySelectorAll("button")].find((x) => x.innerText.trim() === "Upload the recovery file instead"); b && b.click(); return !!b; })()`,
      userGesture: true,
      returnByValue: true,
    });
    const chooser = await cdp.on("Page.fileChooserOpened", pickAt);
    record("phase 5: the recovery file's upload opens a file picker", !!chooser, chooser ? `mode ${chooser.params.mode}` : "no file chooser in 10 s");
    if (chooser && saved) {
      await cdp.send("DOM.enable");
      await cdp.send("DOM.setFileInputFiles", { files: [savedFile], backendNodeId: chooser.params.backendNodeId });
    } else {
      await fill(cdp, "The last group of your code", code.slice(-4));
      await click(cdp, "Continue");
    }
    await cdp.send("Page.setInterceptFileChooserDialog", { enabled: false });
    const checked = await waitFor(cdp, (v) => !v.text.includes("The last group of your code"), "past the code check", 20000).then(() => true, () => false);
    record("phase 5: the saved recovery file passes the code check", checked && !!chooser && saved);
    rmSync(savedFile, { force: true });
    // the screens after it (a passkey offer, screen time's onboarding), each answered the way a person in a hurry
    // would; "Allow notifications" is the SPA's own question, answered yes
    const passed = [];
    const end = Date.now() + 180000;
    for (;;) {
      if (Date.now() > end) throw new Error(`stuck after the code: ${passed.join(" > ")}`);
      const v = await pageState(cdp).catch(() => null);
      if (!v) { await sleep(500); continue; }
      if (sync.devices.size && /(^\/$|^\/home)/.test(v.path) && !/Continue|Skip for now|Go to Home/.test(v.text)) break;
      if (v.text.includes("Allow notifications") && (await clickIf(cdp, "Allow notifications"))) { passed.push("allowed notifications"); await sleep(500); continue; }
      let did = null;
      for (const label of ["Not now", "Skip for now", "Go to Home", "Continue", "Maybe later", "Skip"]) {
        if (await clickIf(cdp, label)) { did = label; break; }
      }
      if (did) passed.push(`${v.path} ${did}`);
      await sleep(did ? 1200 : 500);
    }
    const dev = [...sync.devices.values()].at(-1);
    record("phase 4: signed up, vault set up, this computer registered as a desktop", dev?.kind === "desktop", `${dev?.kind} ${dev?.name}; ${passed.join(" > ")}`);
    const allowed = await evaluate(cdp, "Notification.permission");
    record("phase 4: notifications: the shell's own permission (granted to the page)", allowed === "granted", String(allowed));
    record("phase 4: the vault's idle lock is never on this computer", (await evaluate(cdp, "localStorage.getItem('ols.vault.lockAfter')")) === "never");

    // ---- tracked minutes reach the page's store (the SPA pulls tracker_take: on the nudge, at start, every 5 min) ----
    const home = await waitFor(cdp, (v) => /lab-one|lab-two/.test(v.text), "the scripted apps on Home", 240000).catch((e) => ({ text: e.message }));
    record("phase 4: tracked minutes reach the page's store (Home lists the tracked apps)", /lab-one|lab-two/.test(home.text), `${(home.text.match(/lab-(one|two)[^\n]*/g) ?? []).slice(0, 3).join(" | ")} ${await shot(cdp, "lab-home.png")}`);

    // ---- the window closes to the tray; sync and presence go on ----
    closeWindow(app);
    const hidAt = Date.now();
    await sleep(75000);
    const hidden = sync.log.filter((l) => l.at >= hidAt);
    const rounds = hidden.filter((l) => l.method === "GET" && l.path === "/api/relay/batches").length;
    const pings = hidden.filter((l) => l.method === "PUT" && l.path === "/api/relay/presence").length;
    record("phase 4: closed to the tray, the app runs on", app.exitCode === null);
    record("phase 4: sync goes on with the window hidden (relay rounds in 75 s)", rounds >= 2, `${rounds} round(s), ${pings} presence ping(s), ${hidden.length} call(s)`);
    record("phase 4: presence goes on with the window hidden (this computer's input, pings every 60 s)", pings >= 1, `${pings} ping(s)`);

    // ---- a "break after N min" reminder, made in the SPA's own form while the window is hidden ----
    await go(cdp, "/reminders/new");
    await waitFor(cdp, (v) => v.text.includes("New reminder"), "the reminder form");
    await fill(cdp, "Title", "Lab break");
    await fill(cdp, "Message", "Stand up and stretch.");
    await click(cdp, "After screen use");
    await sleep(300);
    // the form offers 30, 50, 60 or 90 minutes; the lab adds 1 to the same select (same field, same engine rule)
    await evaluate(cdp, `(() => {
      const l = [...document.querySelectorAll("label")].find((x) => x.innerText.trim().startsWith("After this long on screens"));
      const sel = document.getElementById(l.htmlFor);
      const o = document.createElement("option"); o.value = "1"; o.textContent = "1 minutes"; sel.appendChild(o);
      return "ok";
    })()`);
    await fill(cdp, "After this long on screens", "1");
    await fill(cdp, "From", "00:00");
    await fill(cdp, "Until", "00:00");
    const savedAt = Date.now();
    await click(cdp, "Save");
    await waitFor(cdp, (v) => v.path === "/reminders" && v.text.includes("Lab break"), "the reminder saved", 20000);
    const shown = await (async () => {
      const until = Date.now() + 150000;
      while (Date.now() < until) { const l = after(savedAt, /^toast: shown /); if (l) return l; await sleep(500); }
      return null;
    })();
    record("phase 4: the reminder fires as a Windows toast with the window hidden", !!shown && /\[Done, Snooze 10 min, Skip\]/.test(shown.line), shown?.line ?? "no toast within 150 s");
    // PR #10 follow-ups 1 and 3: the toast is in Action Center with its tag, and says only generic words
    const inCenter = shown ? actionCenter(POWERSHELL_AUMID) : [];
    const ours = inCenter.find((t) => t.tag === (shown?.line.match(/shown (\d+)/) ?? [])[1]);
    // Windows keeps nothing for an app whose notifications are off on this computer: then this can't be seen here
    const centerOff = /DisabledFor/.test(inCenter.note ?? "");
    record(
      "phase 5: the toast in Action Center has its tag and only generic words",
      centerOff ? null : !!ours && ours.xml.includes("Reminder from OneLifeStack") && !/Lab break|Stand up/.test(ours.xml),
      ours ? ours.xml.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim().slice(0, 120) : `not there; ${inCenter.note ?? ""}`,
    );
    const popup = await evaluate(cdp, "(document.querySelector('[aria-live=\"polite\"]') || {}).innerText || ''");
    record("phase 4: picture of the page's own pop-up", true, `${popup.replace(/\s+/g, " ").slice(0, 80)} ${await shot(cdp, "lab-reminder.png")}`);
    const answered = shown ? await (async () => {
      const until = Date.now() + 30000;
      while (Date.now() < until) { const l = after(shown.at, /^toast: answered /); if (l) return l; await sleep(300); }
      return null;
    })() : null;
    // the answer is a local write: the SPA's sync sends it on 2 s later, or with its next round (30 s)
    const doneUntil = Date.now() + 40000;
    let posted = [];
    while (answered && Date.now() < doneUntil) {
      posted = sync.log.filter((l) => l.at >= answered.at && l.method === "POST" && l.path === "/api/relay/batches");
      if (posted.length) break;
      await sleep(500);
    }
    const callsAfter = answered ? sync.log.filter((l) => l.at >= answered.at).map((l) => `${l.method} ${l.path}`) : [];
    const gone = !/Lab break/.test(await evaluate(cdp, "(document.querySelector('[aria-live=\"polite\"]') || {}).innerText || ''"));
    record("phase 4: the toast's Done is the page's Done (its pop-up is answered)", !!answered && gone, `${answered?.line ?? "not answered"}; pop-up ${gone ? "gone" : "still there"}`);
    record("phase 4: Done reaches the fake server (a sealed batch from this device after it)", posted.length >= 1, `${posted.length} batch(es) after Done; calls: ${[...new Set(callsAfter)].join(", ")}`);
    const leftInCenter = actionCenter(POWERSHELL_AUMID).filter((t) => ours && t.tag === ours.tag);
    record("phase 5: the answered toast left Action Center", centerOff ? null : !!ours && leftInCenter.length === 0, centerOff ? inCenter.note : `${leftInCenter.length} left`);

    const lineAfter = async (t, re, timeoutMs) => {
      const until = Date.now() + timeoutMs;
      while (Date.now() < until) { const l = after(t, re); if (l) return l; await sleep(300); }
      return null;
    };
    const askedToSignIn = (timeoutMs) => (async () => {
      const until = Date.now() + timeoutMs;
      while (Date.now() < until) {
        if (await evaluate(cdp, `!!document.querySelector('input[aria-label="Password"]') || /locked/i.test(document.body.innerText)`).catch(() => false)) return true;
        await sleep(500);
      }
      return false;
    })();
    const fresh = ["ols.vault.lockAfter", "ols.look", "ols.accent", "ols.textSize", "ols.theme"];
    const pageKeeps = async () => ({
      ls: JSON.parse(await evaluate(cdp, "JSON.stringify(Object.keys(localStorage))")).filter((k) => !fresh.includes(k)),
      idb: JSON.parse(await evaluate(cdp, "indexedDB.databases().then((d) => JSON.stringify(d.map((x) => x.name)))")),
    });
    const idTarget = `${LAB_PREFIX}device-id/${sync.origin}`;
    record("phase 5 (ruling): this computer's device id is kept (Credential Manager)", credentialThere(idTarget), idTarget);
    // PR #14 review 1: and the account it was paired with, so another account's list is never taken for an unlink
    const accountTarget = `${LAB_PREFIX}device-account/${sync.origin}`;
    record("PR #14 review: the account the device was paired with is kept (Credential Manager)", credentialThere(accountTarget), accountTarget);

    // ---- a password change / sign out everywhere: the session ends, the device is still listed. Ruling 2026-12-01:
    // sync's 401 locks the vault and asks to sign in; nothing is erased ----
    const kept = await pageKeeps();
    const endedAt = Date.now();
    sync.endSession(dev.id);
    const outLine = await lineAfter(endedAt, /^signed out: /, 90000);
    const asked = await askedToSignIn(30000);
    const keptAfter = await pageKeeps();
    const erased = after(endedAt, /^revoked: /);
    record("phase 5 (ruling): an ended session (401, device still listed) locks and asks to sign in", !!outLine && asked, `${outLine?.line ?? "no sign-out within 90 s"} ${await shot(cdp, "lab-ended-signin.png")}`);
    record(
      "phase 5 (ruling): nothing erased on that 401 (vault, page storage, device id)",
      !erased && keptAfter.idb.length >= kept.idb.length && keptAfter.idb.length > 0 && kept.ls.every((k) => keptAfter.ls.includes(k)) && credentialThere(idTarget),
      `${erased ? "WIPED " : ""}indexedDB ${keptAfter.idb.join(",")}; storage keys ${keptAfter.ls.length}/${kept.ls.length}`,
    );
    const back = await signInAndUnlock(cdp, email, password, code);
    const rebound = sync.rebinds.some((r) => r.at >= endedAt && r.id === dev.id);
    const homeAgain = back.ok ? await waitFor(cdp, (v) => /lab-one|lab-two/.test(v.text), "the tracked apps again", 60000).then(() => true, () => false) : false;
    record("phase 5 (ruling): signed in again and unlocked with the code: the same device (re-bound), its data still there", back.ok && rebound && homeAgain, `${back.passed.join(" > ")}; re-bound ${rebound}; ${await shot(cdp, "lab-ended-back.png")}`);

    // ---- another account (PR #14 review 1): the session ends, and a DIFFERENT account signs in on this computer. Its
    // device list never has this computer's device; nothing may be erased. The SPA's own screen offers Sign out or
    // Erase; Sign out, and the first account is back with its data ----
    const otherAt = Date.now();
    const keptBefore = await pageKeeps();
    sync.endSession(dev.id);
    const askedOther = await askedToSignIn(90000);
    // the lock screen first (the first account's code, as the person at this computer would), then the sign-in, where
    // "Other account" gives the email field
    const toOther = await (async () => {
      const until = Date.now() + 90000;
      while (Date.now() < until) {
        const v = await pageState(cdp).catch(() => null);
        if (!v) { await sleep(500); continue; }
        if (await evaluate(cdp, `!!document.querySelector('input[aria-label="Password"]')`)) {
          if (!(await evaluate(cdp, `!!document.querySelector('input[aria-label="Email address"]')`))) { await clickIf(cdp, "Other account"); await sleep(800); continue; }
          await fillAria(cdp, "Email address", "other@example.invalid");
          await fillAria(cdp, "Password", `Other-${randomBytes(9).toString("base64url")}!7`);
          await clickAria(cdp, "Sign in");
          return true;
        }
        if (await evaluate(cdp, `[...document.querySelectorAll("label")].some((l) => l.innerText.trim().startsWith("Your recovery code"))`)) {
          await fill(cdp, "Your recovery code", code);
          await clickIf(cdp, "Unlock");
          await sleep(2500);
          continue;
        }
        await sleep(700);
      }
      return false;
    })();
    if (!toOther) throw new Error("no sign-in form for another account");
    const otherScreen = await waitFor(cdp, (v) => /someone else's/i.test(v.text), "the SPA's other-account screen", 60000).catch((e) => ({ path: "", text: e.message }));
    await sleep(8000); // time for any device call the new account's page makes
    const erasedOther = after(otherAt, /^revoked: |^switched: /);
    const keptOther = await pageKeeps();
    record(
      "PR #14 review 1: another account signed in: the SPA's own choice screen (Sign out / Erase), nothing erased",
      askedOther && /someone else's/i.test(otherScreen.text) && !erasedOther && keptOther.idb.length >= keptBefore.idb.length && credentialThere(idTarget) && credentialThere(accountTarget),
      `${erasedOther ? `ERASED: ${erasedOther.line}` : "nothing erased"}; device calls as the other account: ${sync.log.filter((l) => l.at >= otherAt && l.path === "/api/devices").length}; ${otherScreen.text.replace(/\s+/g, " ").slice(0, 90)} ${await shot(cdp, "lab-other-account.png")}`,
    );
    await click(cdp, "Sign out");
    // the sign-in remembers the other account now: "Other account" gives the email field for the first one
    for (let i = 0; i < 30; i++) {
      // "You're signed out": Sign in again
      if (await clickIf(cdp, "Sign in again")) { await sleep(1200); continue; }
      if (await evaluate(cdp, `!!document.querySelector('input[aria-label="Password"]')`)) {
        if (!(await evaluate(cdp, `!!document.querySelector('input[aria-label="Email address"]')`))) await clickIf(cdp, "Other account");
        break;
      }
      await sleep(700);
    }
    await sleep(800);
    const backFirst = await signInAndUnlock(cdp, email, password, code);
    const firstHome = backFirst.ok ? await waitFor(cdp, (v) => /lab-one|lab-two/.test(v.text), "the first account's tracked apps", 60000).then(() => true, () => false) : false;
    record("PR #14 review 1: Sign out, the first account signs in again: its data is all there", backFirst.ok && firstHome && !after(otherAt, /^revoked: |^switched: /), `${backFirst.passed.join(" > ")} ${await shot(cdp, "lab-other-back.png")}`);

    // ---- Quit (PR #10 follow-up 5): the tray's Quit, by a second launch with --lab-quit (debug builds only) ----
    await sleep(8000); // a few tracker samples wait for the page again
    const quitAt = Date.now();
    const quitter = launch(labExe, env, null, ["--lab-quit"]);
    const exitedIn = await Promise.race([new Promise((ok) => app.once("exit", () => ok(Date.now() - quitAt))), sleep(8000).then(() => null)]);
    const quitLine = after(quitAt, /^quit: last take /);
    await stop(quitter);
    await sleep(10000);
    const afterQuit = sync.log.filter((l) => l.at > quitAt + (exitedIn ?? 8000) && l.path.startsWith("/api/relay/")).length;
    record("phase 5: Quit ends the app within ~4 s", exitedIn !== null && exitedIn <= 4500, exitedIn === null ? "still running after 8 s" : `${exitedIn} ms`);
    record("phase 5: Quit gives the page the last batch first", !!quitLine && /taken after/.test(quitLine.line) && !/not taken/.test(quitLine.line), quitLine?.line ?? "no quit line");
    record("phase 5: no relay calls after Quit", afterQuit === 0, `${afterQuit} in 10 s`);
    if (exitedIn === null) await stop(app);
    cdp.close();
    await sleep(2000);
    app = launch(labExe, env, lines);
    cdp = await connect((await pageTarget()).webSocketDebuggerUrl);
    const again1 = await signInAndUnlock(cdp, email, password, code);
    record("phase 5: after Quit and a start, signed in and unlocked again", again1.ok, again1.passed.join(" > "));

    // ---- unlinked from another device: the 401 locks first; after signing in, the device list without this device
    // confirms the unlink: wiped, back at Welcome (Ruling 2026-12-01) ----
    const unlinkedAt = Date.now();
    sync.unlink(dev.id);
    // the first 401 may be sync's (the shell signs out and reloads) or the account query's (the SPA's own sign-in):
    // either way the person is asked to sign in, and nothing is wiped before that
    const askedAgain = await askedToSignIn(90000);
    const out2 = after(unlinkedAt, /^signed out: /);
    const early = after(unlinkedAt, /^revoked: /);
    record(
      "phase 5 (ruling): an unlink's 401 asks to sign in first (nothing wiped before the unlink is confirmed)",
      askedAgain && !early,
      `${out2 ? out2.line : "the SPA's own sign-in (its account query had the 401 first)"}; ${early ? "WIPED before sign-in" : "nothing wiped"}`,
    );
    const signed = await signInAndUnlock(cdp, email, password, code);
    const wiped = await waitFor(cdp, (v) => v.text.includes(WELCOME), "Welcome after the unlink", 90000).catch((e) => ({ path: "", text: e.message }));
    const revokedLine = after(unlinkedAt, /^revoked: /);
    record("phase 4: an unlinked device is wiped and back at Welcome", wiped.text.includes(WELCOME) && !!revokedLine, `${signed.passed.join(" > ")}; ${wiped.path}; ${revokedLine?.line ?? "no revoke"} ${await shot(cdp, "lab-revoked.png")}`);
    // what the page kept is gone; what is there now is only what a fresh start writes (desktop.js's lock default, the
    // SPA's look defaults)
    const left = await pageKeeps();
    record("phase 4: the page's storage was cleared", left.ls.length === 0, `left: ${left.ls.join(",") || "only a fresh start's"}; indexedDB ${left.idb.join(",") || "none"}`);
    record("phase 4: no Credential Manager entry for this server (token, device id, paired account)", !credentialThere(target) && !credentialThere(idTarget) && !credentialThere(accountTarget), target);
    await sleep(35000);
    const late = sync.log.filter((l) => l.at >= Date.now() - 30000 && l.path.startsWith("/api/relay/")).length;
    record("phase 4: nothing syncs after the wipe", late === 0, `${late} relay call(s) in the last 30 s`);
    // after a restart: Welcome again (no vault, no session came back)
    cdp.close();
    await stop(app);
    await sleep(2000);
    app = launch(labExe, env, lines);
    cdp = await connect((await pageTarget()).webSocketDebuggerUrl);
    const again = await waitFor(cdp, (v) => v.text.includes(WELCOME), "Welcome after a restart", 60000).catch((e) => ({ text: e.message }));
    record("phase 4: after a restart, still Welcome (nothing came back)", again.text.includes(WELCOME));
  } catch (e) {
    record("phase 4 journey", false, e.message);
    if (cdp) await shot(cdp, "lab-phase4-fail.png").catch(() => {});
    // the app's own last lines (they name no reminder words, tokens or titles)
    console.log(`app's last lines:\n  ${lines.slice(-15).map((l) => l.line).join("\n  ")}`);
  } finally {
    cdp?.close();
    if (app) await stop(app);
    deleteCredential(target);
    deleteCredential(`${LAB_PREFIX}device-id/${sync.origin}`);
    deleteCredential(`${LAB_PREFIX}device-account/${sync.origin}`);
    sync.server.close();
    await sleep(2000);
    rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 1000 });
  }
}

// issue #19: nothing of the lab's stays in Credential Manager, and the owner's settings are as they were (a release
// build reads no OLS_CRED_PREFIX: a setting it created in this run, such as a confirm closed as "Not now", goes)
{
  const left = deleteUnder(LAB_PREFIX);
  record(`the lab's Credential Manager targets (${LAB_PREFIX}*) are deleted`, left.length === 0, left.join(", "));
  const created = ownSettingsCreated();
  record("no build in this run stored one of the owner's settings", created.length === 0, created.length ? `${created.join(", ")} created in this run: deleted again` : "");
}

// the refusal of https://example.com is the check above doing its job, not a problem
const problems = consoleLines.filter((l) => (/^(error|warning)/i.test(l) || /Content Security Policy/i.test(l)) && !l.includes("https://example.com/api/x"));
if (problems.length) console.log(`console (${problems.length}):\n  ${problems.slice(0, 20).join("\n  ")}`);
const failed = results.filter((r) => r.ok === false).length;
const unchecked = results.filter((r) => r.ok === null).length;
console.log(`${failed ? "FAIL" : "PASS"} window check: ${results.length - failed - unchecked}/${results.length}${unchecked ? ` (${unchecked} not checked)` : ""}`);
process.exit(failed ? 1 : 0);
