// Install, update and uninstall check on Windows (plan 5 phase 5; desktop-pipeline docs/WINDOWS-CHECK.md, update
// proof). Run on the Predator itself, never in CI:
//   npm run installcheck -- --old <previous>-setup.exe --new <this>-setup.exe [--lab-exe <debug exe at the previous version>]
// 1. installs the previous build (per-user NSIS, silent) and opens it: Welcome (its own server; nothing is signed in);
// 2. updates it. With --lab-exe, the app's own way: a debug build at the previous version (`npm run build:lab`, which
//    reads OLS_UPDATE_FEED) checks a local feed that lists the new installer as a release with its SHA-256, as GitHub
//    does; it downloads it, checks it, quits and runs it (/P /R /UPDATE), which installs over the previous one and
//    starts the app again. Without --lab-exe: the new installer over the old one, as that path runs it;
// 3. opens the updated app: Welcome again, the version is the new one;
// 4. uninstalls it (silent): the app and its uninstall entry are gone.
// With --signin-exe <debug exe at the new version> (plan p1c): the sign-in through accounts outlives a restart. A
// made-up refresh token is put under the lab prefix for a local fake accounts server; the debug build (lab prefix, fake
// accounts and app servers through OLS_ACCOUNTS_BASE / OLS_API_BASE) is opened twice, and each time the page's
// /api/auth/me must reach the app server with an access token from a refresh, the second with the rotated refresh token
// the first run stored. Never the snapshot, never the app's own targets; nothing signs up anywhere.
// It refuses to start when OneLifeStack is installed for this Windows user already (the owner's own install is never
// touched). The apps it opens use a scratch webview profile, except the copy the installer starts again (/R), which is
// stopped (by its process id) as soon as it is seen running. Nothing signs in to a real server.
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { LAB_ENV, LAB_PREFIX, cleanupResults, deleteUnder, guardOwnSettings, writeLabCredential } from "./creds.mjs";

const root = resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);
const opt = (name) => { const i = args.indexOf(name); return i >= 0 ? resolve(args[i + 1]) : null; };
const oldSetup = opt("--old");
const newSetup = opt("--new");
const labExe = opt("--lab-exe");
const signinExe = opt("--signin-exe");
const port = Number(opt("--port") ? args[args.indexOf("--port") + 1] : 9353);
const KEY = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\OneLifeStack";
const WELCOME = "Your time, across your devices.";
const scratch = join(root, ".desk/installcheck");
const results = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// ok: true PASS, false FAIL, null NOT CHECKED (said plainly, never counted as a pass)
function record(name, ok, detail = "") {
  results.push({ name, ok, detail });
  console.log(`${ok === null ? "NOT CHECKED" : ok ? "PASS" : "FAIL"} ${name}${detail ? ` - ${detail}` : ""}`);
}

// the uninstall entry's values (null when not installed)
function installed() {
  try {
    const out = execFileSync("reg", ["query", KEY], { encoding: "utf8" });
    const v = {};
    for (const m of out.matchAll(/^\s+(\S+)\s+REG_\w+\s+(.*)$/gm)) v[m[1]] = m[2].trim();
    return v;
  } catch {
    return null;
  }
}
const installDir = (v) => (v?.InstallLocation ? v.InstallLocation.replace(/^"|"$/g, "") : join(process.env.LOCALAPPDATA ?? "", "OneLifeStack"));
function appExe(v) {
  const dir = installDir(v);
  if (!existsSync(dir)) return null;
  const exe = readdirSync(dir).find((f) => f.toLowerCase().endsWith(".exe") && !/^uninstall/i.test(f));
  return exe ? join(dir, exe) : null;
}
const versionOf = (setup) => (basename(setup).match(/_(\d+\.\d+\.\d+[^_]*)_/) ?? [])[1];

function pidsOf(image) {
  try {
    return execFileSync("tasklist", ["/FI", `IMAGENAME eq ${image}`, "/FO", "CSV", "/NH"], { encoding: "utf8" })
      .split(/\r?\n/).map((l) => l.split('","')[1]).filter((p) => /^\d+$/.test(p ?? ""));
  } catch {
    return [];
  }
}
const kill = (pid) => { try { execFileSync("taskkill", ["/PID", String(pid), "/T", "/F"], { stdio: "ignore" }); } catch {} };

async function runInstaller(setup, flags) {
  const child = spawn(setup, flags, { stdio: "ignore" });
  return new Promise((ok) => child.once("exit", (code) => ok(code)));
}
async function until(test, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) { const v = await test(); if (v) return v; await sleep(500); }
  return null;
}

// The app's toasts in Action Center under `aumid`: Windows' setting for it, and the group-"ols" toasts' tags and words.
function actionCenter(aumid) {
  const ps = `[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null
$h = @([Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory('${aumid}'))
$s = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('${aumid}').Setting
ConvertTo-Json -Compress -Depth 3 @{ setting = "$s"; items = @($h | Where-Object { $_.Group -eq 'ols' } | ForEach-Object { @{ tag = $_.Tag; xml = $_.Content.GetXml() } }) }`;
  try {
    const out = JSON.parse(execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" }).trim());
    return { setting: out.setting, items: [].concat(out.items ?? []) };
  } catch (e) {
    return { setting: `unknown (${String(e.message).slice(0, 120)})`, items: [] };
  }
}

// A real press (PR #10 follow-up 4): UI Automation finds the button `label` inside Windows' notification window only
// (its top-level window is named "... notification ..."), never anywhere else on the desktop, and invokes it, as a click
// does: Windows then raises the toast's Activated event in the app.
function pressOnToast(label, seconds = 20) {
  const ps = `Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$A = [System.Windows.Automation.AutomationElement]
$end = (Get-Date).AddSeconds(${seconds})
while ((Get-Date) -lt $end) {
  foreach ($w in $A::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition)) {
    if ($w.Current.Name -notmatch 'notification') { continue }
    $c = New-Object System.Windows.Automation.AndCondition((New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, '${label}')), (New-Object System.Windows.Automation.PropertyCondition($A::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)))
    $b = $w.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $c)
    if ($b) { $b.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke(); "pressed in: " + $w.Current.Name; exit 0 }
  }
  Start-Sleep -Milliseconds 400
}
"no '${label}' button in a notification window"`;
  try {
    return execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" }).trim();
  } catch (e) {
    return `UI Automation failed: ${String(e.message).slice(0, 160)}`;
  }
}

// opens the installed app with a scratch profile and the debugging port; true when its page shows Welcome. `during`
// runs with the page's evaluate while it is open.
async function opensAtWelcome(exe, label, during = null) {
  rmSync(join(scratch, "webview"), { recursive: true, force: true });
  const child = spawn(exe, [], { stdio: "ignore", env: { ...process.env, ...LAB_ENV, WEBVIEW2_USER_DATA_FOLDER: join(scratch, "webview"), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` } });
  try {
    const page = await until(async () => {
      try {
        const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
        return list.find((x) => x.type === "page" && /tauri\.localhost/.test(x.url));
      } catch { return null; }
    }, 60000);
    if (!page) return `${label}: no page`;
    const ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((ok, bad) => { ws.onopen = ok; ws.onerror = bad; });
    let id = 0;
    const ask = (expression) => new Promise((ok) => {
      const i = ++id;
      ws.addEventListener("message", function h(m) { const msg = JSON.parse(m.data); if (msg.id === i) { ws.removeEventListener("message", h); ok(msg.result?.result?.value); } });
      ws.send(JSON.stringify({ id: i, method: "Runtime.evaluate", params: { expression, returnByValue: true } }));
    });
    const seen = await until(async () => ((await ask("document.body ? document.body.innerText : ''")) ?? "").includes(WELCOME), 60000);
    if (seen && during) await during(ask);
    ws.close();
    return seen ? true : `${label}: no Welcome`;
  } finally {
    kill(child.pid);
    await sleep(2000);
  }
}

// a local feed that lists `setup` as release v<version> with its SHA-256 (GitHub's release list, as update.rs reads it)
function feedServer(setup, version) {
  const bytes = readFileSync(setup);
  const digest = `sha256:${createHash("sha256").update(bytes).digest("hex")}`;
  const name = basename(setup);
  const served = [];
  const server = createServer((req, res) => {
    served.push(req.url);
    const origin = `http://127.0.0.1:${server.address().port}`;
    if (req.url === "/releases") {
      res.writeHead(200, { "Content-Type": "application/json" });
      return res.end(JSON.stringify([{ tag_name: `v${version}`, draft: false, prerelease: true, assets: [{ name, browser_download_url: `${origin}/download/v${version}/${name}`, digest }] }]));
    }
    if (req.url === `/download/v${version}/${name}`) {
      res.writeHead(200, { "Content-Type": "application/octet-stream", "Content-Length": bytes.length });
      return res.end(bytes);
    }
    res.writeHead(404);
    res.end();
  });
  return new Promise((ok) => server.listen(0, "127.0.0.1", () => ok({ server, url: `http://127.0.0.1:${server.address().port}/releases`, served })));
}

// plan p1c: fake accounts (a refresh token that rotates on each use; any other refresh token is invalid_grant) and a fake
// app server whose /api/auth/me answers only an access token accounts handed out. Made-up values only.
function signInServers() {
  const seen = { refreshes: [], bearers: [] };
  let n = 1;
  const accounts = createServer((req, res) => {
    let body = "";
    req.on("data", (d) => { body += d; });
    req.on("end", () => {
      const form = new URLSearchParams(body);
      if (req.method !== "POST" || req.url !== "/oauth2/token" || form.get("grant_type") !== "refresh_token") { res.writeHead(404); return res.end(); }
      const sent = form.get("refresh_token");
      seen.refreshes.push(sent);
      res.writeHead(sent === `lab-refresh-${n}` ? 200 : 400, { "Content-Type": "application/json" });
      if (sent !== `lab-refresh-${n}`) return res.end(JSON.stringify({ error: "invalid_grant" }));
      n += 1;
      res.end(JSON.stringify({ access_token: `lab-access-${n - 1}`, refresh_token: `lab-refresh-${n}`, token_type: "Bearer", expires_in: 900 }));
    });
  });
  const app = createServer((req, res) => {
    const auth = req.headers.authorization ?? "";
    if (req.url === "/api/auth/me") seen.bearers.push(auth);
    const ok = req.url === "/api/auth/me" && /^Bearer lab-access-\d+$/.test(auth);
    res.writeHead(ok ? 200 : req.url === "/api/auth/me" ? 401 : 404, { "Content-Type": "application/json" });
    res.end(ok ? JSON.stringify({ id: "lab-user", email: "lab@example.invalid", displayName: "Lab" }) : "{}");
  });
  const listen = (s) => new Promise((ok) => s.listen(0, "127.0.0.1", () => ok(`http://127.0.0.1:${s.address().port}`)));
  return Promise.all([listen(accounts), listen(app)]).then(([acc, api]) => ({ accounts: acc, api, seen, close: () => { accounts.close(); app.close(); } }));
}

// opens `exe` with `env` and the debugging port; runs `expression` (awaited) in its page; the value, or a string saying
// why there was none
async function evaluateIn(exe, env, expression) {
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
    const value = await Promise.race([
      new Promise((ok) => {
        ws.addEventListener("message", (m) => { const msg = JSON.parse(m.data); if (msg.id === 1) ok(msg.result?.result?.value); });
        ws.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
      }),
      sleep(60000).then(() => "no answer in 60 s"),
    ]);
    ws.close();
    return { value };
  } finally {
    kill(child.pid);
    await sleep(2000);
  }
}

if (!oldSetup || !newSetup || !existsSync(oldSetup) || !existsSync(newSetup) || (signinExe && !existsSync(signinExe)) || (labExe && !existsSync(labExe))) {
  console.error("usage: npm run installcheck -- --old <previous>-setup.exe --new <this>-setup.exe [--lab-exe <debug exe at the previous version>] [--signin-exe <debug exe at this version>]");
  process.exit(2);
}
if (installed()) {
  console.error(`OneLifeStack is installed for this Windows user already (${KEY}): not touching it. Nothing was run.`);
  process.exit(2);
}
const oldV = versionOf(oldSetup);
const newV = versionOf(newSetup);
mkdirSync(scratch, { recursive: true });
// issue #19: Credential Manager is this Windows user's, the owner's: the lab build keeps its targets under the lab's
// prefix (deleted at the end), and settings the installed release builds create in this run go too
deleteUnder(LAB_PREFIX);
const ownSettingsCreated = guardOwnSettings();
let relaunched = [];
try {
  // ---- 1. install the previous build ----
  const code1 = await runInstaller(oldSetup, ["/S"]);
  const v1 = await until(async () => installed(), 60000);
  record(`install ${oldV} (silent, per user)`, code1 === 0 && v1?.DisplayVersion === oldV && !!appExe(v1), `exit ${code1}; ${v1?.DisplayVersion ?? "no uninstall entry"} at ${installDir(v1)}`);
  const w1 = v1 && appExe(v1) ? await opensAtWelcome(appExe(v1), oldV) : "not installed";
  record(`the installed ${oldV} opens at Welcome`, w1 === true, w1 === true ? "" : String(w1));

  // ---- 2. update ----
  if (labExe) {
    const feed = await feedServer(newSetup, newV);
    const env = { ...process.env, ...LAB_ENV, OLS_UPDATE_FEED: feed.url, OLS_UPDATE_ANSWER: "install", WEBVIEW2_USER_DATA_FOLDER: join(scratch, "lab-webview") };
    const app = spawn(labExe, [], { env, stdio: ["ignore", "ignore", "pipe"] });
    const lines = [];
    app.stderr.on("data", (d) => lines.push(...d.toString().split(/\r?\n/).filter(Boolean)));
    await sleep(8000);
    const asked = spawn(labExe, ["--lab-update"], { env, stdio: "ignore" });
    const quitIn = await Promise.race([new Promise((ok) => app.once("exit", () => ok(true))), sleep(120000).then(() => false)]);
    kill(asked.pid);
    const v2 = await until(async () => { const v = installed(); return v?.DisplayVersion === newV ? v : null; }, 180000);
    feed.server.close();
    const story = lines.filter((l) => /^(update|quit): /.test(l)).join(" | ");
    record(`in the app: Check for updates finds ${newV}, downloads and checks it (SHA-256), quits and installs it`, quitIn && !!v2, `${story}; feed served ${feed.served.length} call(s)`);
    // /R starts the updated app again: seen, then stopped (it would run on the real profile)
    const exe2 = v2 && appExe(v2);
    relaunched = exe2 ? (await until(async () => { const p = pidsOf(basename(exe2)); return p.length ? p : null; }, 30000)) ?? [] : [];
    record("the installer starts the updated app again (/R)", relaunched.length > 0, relaunched.length ? `pid ${relaunched.join(",")}` : "not seen in 30 s");
    relaunched.forEach(kill);
    await sleep(3000);
  } else {
    const code2 = await runInstaller(newSetup, ["/P", "/UPDATE"]);
    const v2 = await until(async () => { const v = installed(); return v?.DisplayVersion === newV ? v : null; }, 120000);
    record(`update ${oldV} -> ${newV} (the new installer over the old one, as the app runs it)`, code2 === 0 && !!v2, `exit ${code2}`);
  }

  // ---- 3. the updated app ----
  const v3 = installed();
  record(`installed version is ${newV}`, v3?.DisplayVersion === newV, v3?.DisplayVersion ?? "none");
  // and a real toast press on the installed build (PR #10 follow-up 4): a pop-up like the SPA's reminder pop-up is put
  // on the Welcome page (no account here, so no real reminder), with a Notification as ReminderHost makes one; the
  // toast shows under the installed app's own ID; UI Automation presses its Done; the page's own Done must be clicked
  const AUMID = "com.onelifestack.desktop";
  const press = {};
  const w3 = v3 && appExe(v3)
    ? await opensAtWelcome(appExe(v3), newV, async (ask) => {
      await ask(`(() => {
        window.__probe = [];
        const box = document.createElement("div");
        box.innerHTML = '<div><p><b>Install check</b><span>A probe reminder.</span></p></div><div><button>Done</button><button>Skip</button></div>';
        box.querySelectorAll("button").forEach((b) => b.addEventListener("click", () => { window.__probe.push(b.textContent); box.remove(); }));
        document.body.appendChild(box);
        new Notification("Install check", { body: "A probe reminder." });
        return true;
      })()`);
      await sleep(4000);
      press.before = actionCenter(AUMID);
      press.how = press.before.setting === "Enabled" ? pressOnToast("Done") : `not pressed: Windows' setting for ${AUMID} is ${press.before.setting}`;
      await sleep(3000);
      press.clicked = await ask("JSON.stringify(window.__probe)");
      press.after = actionCenter(AUMID);
    })
    : "not installed";
  record(`the updated ${newV} opens at Welcome`, w3 === true, w3 === true ? "" : String(w3));
  const ours = (press.before?.items ?? [])[0];
  record(
    "installed build: the toast is in Action Center under the app's own ID, with generic words only",
    press.before ? (press.before.setting === "Enabled" ? !!ours && ours.xml.includes("Reminder from OneLifeStack") && !/Install check|probe/.test(ours.xml) : null) : false,
    ours ? ours.xml.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim() : `none; setting ${press.before?.setting}`,
  );
  record(
    "installed build: a real press on the toast's Done (UI Automation, Windows' Activated event) presses the page's Done",
    press.before?.setting === "Enabled" ? press.clicked === '["Done"]' : null,
    `${press.how}; page pressed ${press.clicked}`,
  );
  record(
    "installed build: the answered toast left Action Center",
    press.before?.setting === "Enabled" ? !!ours && !(press.after?.items ?? []).some((t) => t.tag === ours.tag) : null,
    `${(press.after?.items ?? []).length} left`,
  );

  // ---- 3b. signed in through accounts, across a restart (plan p1c; a debug build at the new version, lab prefix) ----
  if (signinExe) {
    const s = await signInServers();
    // its own try: a failure here is recorded and the uninstall below still runs
    try {
      const target = `${LAB_PREFIX}refresh/${s.accounts}`;
      writeLabCredential(target, "lab-refresh-1");
      const env = { ...LAB_ENV, OLS_ACCOUNTS_BASE: `${s.accounts}/`, OLS_API_BASE: `${s.api}/`, WEBVIEW2_USER_DATA_FOLDER: join(scratch, "signin-webview") };
      const me = "fetch('/api/auth/me').then((r) => r.status, (e) => 'failed: ' + e.message)";
      const first = await evaluateIn(signinExe, env, me);
      record(
        "lab build: a refresh token in Credential Manager (lab prefix) signs the app in at start; the page's /api/auth/me carries the refreshed access token",
        first.value === 200 && s.seen.refreshes[0] === "lab-refresh-1" && s.seen.bearers.includes("Bearer lab-access-1"),
        `${first.error ?? `answer ${first.value}`}; accounts saw ${s.seen.refreshes.length} refresh(es)`,
      );
      const second = await evaluateIn(signinExe, env, me);
      record(
        "lab build: after a restart it is still signed in, with the rotated refresh token the first run stored",
        second.value === 200 && s.seen.refreshes.at(-1) === "lab-refresh-2" && s.seen.bearers.includes("Bearer lab-access-2"),
        `${second.error ?? `answer ${second.value}`}; refreshes in order: ${s.seen.refreshes.map((r) => (r ?? "none").replace(/^lab-refresh-/, "#")).join(", ")}`,
      );
    } catch (e) {
      record("lab build: signed in through accounts across a restart", false, String(e.message).slice(0, 200));
    } finally {
      s.close();
    }
  } else {
    record("lab build: signed in through accounts across a restart", null, "no --signin-exe given");
  }

  // ---- 4. uninstall ----
  const dir = installDir(v3);
  const uninstaller = join(dir, "uninstall.exe");
  const code4 = existsSync(uninstaller) ? await runInstaller(uninstaller, ["/S"]) : "no uninstall.exe";
  const gone = await until(async () => !installed() && !appExe({ InstallLocation: dir }), 90000);
  record("uninstall (silent): the app and its uninstall entry are gone", !!gone, `exit ${code4}; ${installed() ? "entry still there" : "no entry"}; ${appExe({ InstallLocation: dir }) ?? "no exe"} left`);
} catch (e) {
  record("install check", false, e.message);
} finally {
  relaunched.forEach(kill);
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 1000 });
  for (const [name, ok, detail] of cleanupResults(deleteUnder(LAB_PREFIX), ownSettingsCreated())) record(name, ok, detail);
}
const failed = results.filter((r) => r.ok === false).length;
const unchecked = results.filter((r) => r.ok === null).length;
console.log(`${failed ? "FAIL" : "PASS"} install check: ${results.length - failed - unchecked}/${results.length}${unchecked ? ` (${unchecked} not checked)` : ""}`);
process.exit(failed ? 1 : 0);
