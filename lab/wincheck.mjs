// Window check on Windows (desktop-pipeline docs/WINDOWS-CHECK.md, run on the Predator itself): starts the built app with
// a scratch webview profile (never the owner's), drives it over the DevTools protocol and checks the phase 1 journey:
//   1. the window shows the SPA's Welcome screen, reached through the /api bridge (GET /api/auth/me answers 401 from the server)
//   2. a second launch exits and leaves one copy running
//   3. after a restart, Welcome again
// and on each start: WebAssembly compiles under the CSP (sql.js), a non-UTF-8 body goes through the bridge, an absolute
// server URL goes through the bridge, and any other origin is refused.
// The account journey (sign up, vault set-up, recovery words) is lab/accountcheck.mjs.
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
// (com.onelifestack.desktop/http://127.0.0.1:<port>) is deleted at the end whatever happens; the owner's real one
// (the homelab origin) is never touched: nothing here signs out against it.
// Usage: node lab/wincheck.mjs [path\to\OneLifeStack.exe] [--lab path\to\debug.exe]
//        (default target/release/onelifestack-desktop.exe)
import { spawn, execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { createServer } from "node:http";
import { mkdirSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);
const labAt = args.indexOf("--lab");
const labExe = labAt >= 0 ? resolve(args[labAt + 1] ?? "") : null;
const positional = args.filter((a, i) => !a.startsWith("--") && (labAt < 0 || i !== labAt + 1));
// --phase4: only the phase 4 lab part (needs --lab); for working on it, never for a result
const only4 = args.includes("--phase4");
const exe = resolve(positional[0] ?? join(root, "target/release/onelifestack-desktop.exe"));
const port = 9333;
const scratch = join(root, ".desk/wincheck");
const shots = join(root, "lab/shots");
const WELCOME = "Your time, across your devices.";
const results = [];
const consoleLines = [];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function record(name, ok, detail = "") {
  results.push({ name, ok, detail });
  const d = detail.length > 240 ? `${detail.slice(0, 240)}...` : detail;
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${d ? ` - ${d}` : ""}`);
}

// `lines`: an array that gets the app's stderr lines (the lab reads its "toast:" and "revoked:" lines; they name no
// reminder words)
function launch(path = exe, extra = {}, lines = null) {
  const env = {
    ...process.env,
    ...extra,
    WEBVIEW2_USER_DATA_FOLDER: join(scratch, "webview"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  };
  const child = spawn(path, [], { env, stdio: ["ignore", "ignore", lines ? "pipe" : "ignore"] });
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
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    if (msg.id && waiting.has(msg.id)) { waiting.get(msg.id)(msg); waiting.delete(msg.id); }
    else if (msg.method === "Runtime.consoleAPICalled") consoleLines.push(`${msg.params.type}: ${msg.params.args.map((a) => a.value ?? a.description).join(" ")}`);
    else if (msg.method === "Log.entryAdded") consoleLines.push(`${msg.params.entry.level}: ${msg.params.entry.text}`);
  };
  const send = (method, params = {}) => new Promise((ok) => { const i = ++id; waiting.set(i, ok); ws.send(JSON.stringify({ id: i, method, params })); });
  await send("Runtime.enable");
  await send("Log.enable");
  return { send, close: () => ws.close() };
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
rmSync(scratch, { recursive: true, force: true });
mkdirSync(scratch, { recursive: true });
mkdirSync(shots, { recursive: true });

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
  const state = { trades: 0, browser: 0 };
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
        return json(201, { id: "wincheck-device", kind: "desktop" });
      }
      // the SPA's vault gate lists the account's devices once signed in
      if (req.method === "GET" && path === "/api/devices") return live || browser ? json(200, []) : json(401, { code: "unauthorized" });
      if (req.method === "GET" && path === "/api/auth/me") return live || browser ? json(200, { id: "u", email: "wincheck@example.invalid" }) : json(401, { code: "unauthorized" });
      // echoes what it was sent: the bridge must not let the token through
      if (path === "/api/other") return json(200, { youSent: auth, signatureAlone: auth.split(".")[2] ?? "" });
      if (req.method === "DELETE" && path === "/api/auth/session") return json(204);
      return json(404, { code: "not_found" });
    });
  });
  return new Promise((ok) => server.listen(0, "127.0.0.1", () => ok({ server, origin: `http://127.0.0.1:${server.address().port}`, jwt, sig, seen, paired, tokens, state })));
}

// Credential Manager through cmdkey: whether a generic credential with this target exists (never its secret)
function credentialThere(target) {
  try {
    // the whole list (names only, never secrets; it stays in this process): `/list:<filter>` didn't match a generic
    // credential's name here (it showed as missing while the restart check proved it was stored). An entry reads
    // "Target: LegacyGeneric:target=<name>"; the line must end with the name, so a longer one doesn't count.
    const out = execFileSync("cmdkey", ["/list"], { encoding: "utf8" });
    return out.split(/\r?\n/).some((l) => l.trim().endsWith(`target=${target}`));
  } catch {
    return false;
  }
}
function deleteCredential(target) {
  try {
    execFileSync("cmdkey", [`/delete:${target}`], { stdio: "ignore" });
  } catch {}
}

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
    const target = `com.onelifestack.desktop/${fake.origin}`;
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
  let check = null;
  let n = 0;
  const user = (u) => ({
    id: "u-lab", email: u.email, displayName: u.displayName, emailVerified: true, onboardingCompleted: true, profile: {},
    settings: {}, createdAt: new Date().toISOString(), role: "owner", selfPersonId: null,
  });
  let account = { email: "lab@example.invalid", displayName: "Lab" };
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
      const signedIn = (status = 201) => {
        const id = `s-${++n}-${randomBytes(6).toString("hex")}`;
        sessions.set(id, { live: true, device: null });
        return json(status, user(account), { "Set-Cookie": `ols_session=${id}; Path=/; HttpOnly` });
      };
      const view = (d) => ({ id: d.id, name: d.name, kind: d.kind, boxPub: d.boxPub, signPub: d.signPub, sync: true, lastSeenAt: new Date().toISOString(), current: d.id === s?.device, live: !d.unlinked });
      if (req.method === "GET" && path === "/api/auth/csrf") return json(200, { headerName: "X-XSRF-TOKEN", token: "lab-xsrf" }, { "Set-Cookie": "XSRF-TOKEN=lab-xsrf; Path=/" });
      if (req.method === "GET" && path === "/api/auth/registration") return json(200, { mode: "open", ownerSetup: false });
      if (req.method === "POST" && path === "/api/auth/register") {
        account = { email: String(body.email ?? account.email), displayName: String(body.displayName ?? account.displayName) };
        return signedIn(201);
      }
      if (req.method === "POST" && path === "/api/auth/login") return signedIn(200);
      if (req.method === "POST" && path === "/api/auth/logout") { if (s) s.live = false; return json(204); }
      if (req.method === "GET" && path === "/api/version") return json(200, { version: "lab" });
      if (!live) return json(401, { code: "unauthorized" });
      if (req.method === "GET" && (path === "/api/auth/me" || path === "/api/me")) return json(200, user(account));
      if (req.method === "PATCH" && path.startsWith("/api/me/")) return json(200, user(account));
      if (req.method === "POST" && path === "/api/me/onboarding") return json(200, user(account));
      if (path === "/api/account/vault-check") {
        if (req.method === "GET") return json(200, check ? { check } : {});
        if (req.method === "PUT") { if (check) return json(409, { code: "exists" }); check = body.check; return json(204); }
      }
      if (path === "/api/devices" && (req.method === "GET" || req.method === "HEAD")) return json(200, [...devices.values()].filter((d) => !d.unlinked).map(view));
      if (path === "/api/devices" && req.method === "POST") {
        if (s.device) return json(409, { code: "already_registered" });
        const d = { id: `dev-${++n}`, name: String(body.name ?? ""), kind: String(body.kind ?? ""), boxPub: body.boxPub, signPub: body.signPub, unlinked: false };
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
  return new Promise((ok) => server.listen(0, "127.0.0.1", () => ok({ server, origin: `http://127.0.0.1:${server.address().port}`, log, devices, unlink })));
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
// the SPA's own router, without a reload (a reload locks the vault)
const go = (cdp, path) => evaluate(cdp, `history.pushState({}, "", ${JSON.stringify(path)}); dispatchEvent(new PopStateEvent("popstate")); "ok"`);

if (labExe && existsSync(labExe)) {
  const sync = await syncServer();
  const target = `com.onelifestack.desktop/${sync.origin}`;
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

    // ---- in: a new account, the vault's set-up (recovery words), screen time's onboarding ----
    await waitFor(cdp, (v) => v.text.includes(WELCOME), "Welcome");
    await click(cdp, "Create account");
    await waitFor(cdp, (v) => v.text.includes("Password"), "the sign-up form");
    await fill(cdp, "Your name", "Lab Check");
    await fill(cdp, "Email address", "lab@example.invalid");
    await fill(cdp, "Password", `Lab-${randomBytes(12).toString("base64url")}!9`);
    await click(cdp, "Create account");
    await waitFor(cdp, (v) => /Continue/.test(v.text), "the vault set-up", 90000);
    await click(cdp, "Continue");
    await waitFor(cdp, (v) => v.text.includes("I've written them down"), "the recovery words");
    const words = JSON.parse(await evaluate(cdp, `JSON.stringify([...document.querySelectorAll('ol[aria-label="Recovery words"] li')].map((li) => li.innerText.trim().split(/\\s+/).pop()))`));
    await click(cdp, "I've written them down");
    await waitFor(cdp, (v) => v.text.includes("Word "), "the words check");
    const asked = JSON.parse(await evaluate(cdp, `JSON.stringify([...document.querySelectorAll("label")].map((l) => l.innerText.trim()).filter((t) => /^Word \\d+/.test(t)).map((t) => +t.match(/\\d+/)[0]))`));
    for (const k of asked) await fill(cdp, `Word ${k}`, words[k - 1]);
    await click(cdp, "Continue");
    // the screens after it (a passkey offer, screen time's onboarding), each answered the way a person in a hurry
    // would; "Allow notifications" is the SPA's own question, answered yes
    const passed = [];
    const end = Date.now() + 180000;
    for (;;) {
      if (Date.now() > end) throw new Error(`stuck after the words: ${passed.join(" > ")}`);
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
    record("phase 4: notifications allowed through the SPA's own question", allowed === "granted", String(allowed));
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
    const popup = await evaluate(cdp, "(document.querySelector('[aria-live=\"polite\"]') || {}).innerText || ''");
    record("phase 4: picture of the page's own pop-up", true, `${popup.replace(/\s+/g, " ").slice(0, 80)} ${await shot(cdp, "lab-reminder.png")}`);
    const answered = shown ? await (async () => {
      const until = Date.now() + 30000;
      while (Date.now() < until) { const l = after(shown.at, /^toast: answered /); if (l) return l; await sleep(300); }
      return null;
    })() : null;
    await sleep(12000);
    const posted = answered ? sync.log.filter((l) => l.at >= answered.at && l.method === "POST" && l.path === "/api/relay/batches") : [];
    const gone = !/Lab break/.test(await evaluate(cdp, "(document.querySelector('[aria-live=\"polite\"]') || {}).innerText || ''"));
    record("phase 4: the toast's Done is the page's Done (its pop-up is answered)", !!answered && gone, `${answered?.line ?? "not answered"}; pop-up ${gone ? "gone" : "still there"}`);
    record("phase 4: Done reaches the fake server (a sealed batch from this device after it)", posted.length >= 1, `${posted.length} batch(es) in 12 s after Done`);

    // ---- unlinked from another device: sync's 401 wipes this computer and brings back Welcome ----
    const unlinkedAt = Date.now();
    sync.unlink(dev.id);
    const wiped = await waitFor(cdp, (v) => v.text.includes(WELCOME), "Welcome after the unlink", 90000).catch((e) => ({ path: "", text: e.message }));
    const revokedLine = after(unlinkedAt, /^revoked: /);
    record("phase 4: an unlinked device is wiped and back at Welcome", wiped.text.includes(WELCOME) && !!revokedLine, `${wiped.path}; ${revokedLine?.line ?? "no revoke"} ${await shot(cdp, "lab-revoked.png")}`);
    // what the page kept is gone: the notifications answer is back to "default"; what is there now is only what a
    // fresh start writes (desktop.js's lock default, the SPA's look defaults)
    const fresh = ["ols.vault.lockAfter", "ols.look", "ols.accent", "ols.textSize", "ols.theme"];
    const lsLeft = JSON.parse(await evaluate(cdp, "JSON.stringify(Object.keys(localStorage))")).filter((k) => !fresh.includes(k));
    const perm = await evaluate(cdp, "Notification.permission");
    record("phase 4: the page's storage was cleared (the notifications answer is gone)", lsLeft.length === 0 && perm === "default", `${perm}; left: ${lsLeft.join(",") || "only a fresh start's"}`);
    record("phase 4: no Credential Manager entry for this server", !credentialThere(target), target);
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
  } finally {
    cdp?.close();
    if (app) await stop(app);
    deleteCredential(target);
    sync.server.close();
    await sleep(2000);
    rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 1000 });
  }
}

// the refusal of https://example.com is the check above doing its job, not a problem
const problems = consoleLines.filter((l) => (/^(error|warning)/i.test(l) || /Content Security Policy/i.test(l)) && !l.includes("https://example.com/api/x"));
if (problems.length) console.log(`console (${problems.length}):\n  ${problems.slice(0, 20).join("\n  ")}`);
const failed = results.filter((r) => !r.ok).length;
console.log(`${failed ? "FAIL" : "PASS"} window check: ${results.length - failed}/${results.length}`);
process.exit(failed ? 1 : 0);
