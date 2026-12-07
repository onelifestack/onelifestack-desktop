// Install, update and uninstall check on Windows (plan 5 phase 5; desktop-pipeline docs/WINDOWS-CHECK.md, update
// proof). Run on the Predator itself, never in CI:
//   npm run installcheck -- --old <previous>-setup.exe --new <this>-setup.exe [--lab-exe <debug exe at the previous version>]
// Phase 2c: the previous build is OneLifeStack 0.1.2, the new one My Digital Well Being 0.3.0 (same identifier
// com.onelifestack.desktop, another product name, uninstall key and shortcut).
// 1. installs the previous build (per-user NSIS, silent) and opens it: Welcome (its own server; nothing is signed in).
//    That open uses the run's one scratch webview profile and plants markers in it: a localStorage value and an
//    IndexedDB database `ols-lab-before-update`;
// 2. updates it. With --lab-exe, the app's own way: a debug build at the previous version (`npm run build:lab`, which
//    reads OLS_UPDATE_FEED) checks a local feed that lists the new installer as a release with its SHA-256, as GitHub
//    does; it downloads it, checks it, quits and runs it (/P /R /UPDATE), which installs over the previous one and
//    starts the app again. Without --lab-exe: the new installer over the old one, as that path runs it;
// 3. after the update: one uninstall entry (My Digital Well Being 0.3.0, the old key gone), the old copy's files gone,
//    one Start menu shortcut (the old one gone, also from the desktop), no autostart entry under the old name, and the
//    tracking answer (Credential Manager) kept when there was one; then the updated app opens on the same profile: it
//    shows the sign-in panel (never a recovery code screen), the markers planted by the old app are all still there, and
//    a toast shows under the same app ID with the new words;
// 4. uninstalls it (silent): the app and its uninstall entry are gone.
// With --signin-exe <debug exe at the new version> (plan p1c): the sign-in through accounts outlives a restart. A
// made-up refresh token is put under the lab prefix for a local fake accounts server; the debug build (lab prefix, fake
// accounts and app servers through OLS_ACCOUNTS_BASE / OLS_API_BASE) is opened twice, and each time the page's
// /api/auth/me must reach the app server with an access token from a refresh, the second with the rotated refresh token
// the first run stored. A third open: the page gets through its gate, opens its own store
// (onelifestack-wellbeing-lab-user) and registers this computer once as a desktop; it then signs out as the page does
// (DELETE /api/devices/<id>, POST /api/auth/logout); a fourth open with a fresh refresh token: signed in again, a second
// registration, and the store and a marker in localStorage are still there (Sign out erases nothing on this computer);
// then signed out everywhere (a plain 401: nothing erased), offline (nothing erased), unlinked from another device while
// away (back online, 401 device_unlinked erases this computer's data with no sign-in), and an erase cut short resumes
// at start (issue #29; the journey lives in lab/signinlab.mjs, shared with wincheck --lab and accountcheck).
// All of these use a scratch webview profile. Never the snapshot, never the app's own targets; nothing signs up anywhere.
// It refuses to start when OneLifeStack or My Digital Well Being is installed for this Windows user already (the
// owner's own install is never touched). The apps it opens use a scratch webview profile, except the copy the installer
// starts again (/R), which is stopped (by its process id) as soon as it is seen running. Nothing signs in to a real server.
import { execFileSync, spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { createServer } from "node:http";
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { LAB_ENV, LAB_PREFIX, OWN_PREFIX, cleanupResults, credentialThere, credentialsUnder, deleteUnder, guardOwnSettings } from "./creds.mjs";
import { PAGE_TEXT, plantExpression, readMarkerExpression, signInJourney } from "./signinlab.mjs";

const root = resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);
const opt = (name) => { const i = args.indexOf(name); return i >= 0 ? resolve(args[i + 1]) : null; };
const oldSetup = opt("--old");
const newSetup = opt("--new");
const labExe = opt("--lab-exe");
const signinExe = opt("--signin-exe");
const port = Number(opt("--port") ? args[args.indexOf("--port") + 1] : 9353);
const OLD_NAME = "OneLifeStack";
const NEW_NAME = "My Digital Well Being";
const UNINSTALL = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\";
const OLD_KEY = `${UNINSTALL}${OLD_NAME}`;
const NEW_KEY = `${UNINSTALL}${NEW_NAME}`;
const RUN_KEY = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const WELCOME = "Your time, across your devices."; // the old build's first page
const SIGN_IN_TITLE = `Sign in to ${NEW_NAME}`; // the new build's sign-in panel (desktop.js)
const CANT_REACH = `Can't reach ${NEW_NAME}`; // the page's own answer when the server can't be reached at all
const TRACKING = `${OWN_PREFIX}settings/tracking`;
const scratch = join(root, ".desk/installcheck");
const profile = join(scratch, "profile"); // the old and the new app's webview profile in this run
const results = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// ok: true PASS, false FAIL, null NOT CHECKED (said plainly, never counted as a pass)
function record(name, ok, detail = "") {
  results.push({ name, ok, detail });
  console.log(`${ok === null ? "NOT CHECKED" : ok ? "PASS" : "FAIL"} ${name}${detail ? ` - ${detail}` : ""}`);
}

// the uninstall entry's values at `key` (null when not installed)
function installed(key) {
  try {
    const out = execFileSync("reg", ["query", key], { encoding: "utf8" });
    const v = {};
    for (const m of out.matchAll(/^\s+(\S+)\s+REG_\w+\s+(.*)$/gm)) v[m[1]] = m[2].trim();
    return v;
  } catch {
    return null;
  }
}
// where the product is installed: the entry's InstallLocation, else the installer's default %LOCALAPPDATA%\<product>
const installDir = (v, product) => (v?.InstallLocation ? v.InstallLocation.replace(/^"|"$/g, "") : join(process.env.LOCALAPPDATA ?? "", product));
function appExe(v, product) {
  const dir = installDir(v, product);
  if (!existsSync(dir)) return null;
  const exe = readdirSync(dir).find((f) => f.toLowerCase().endsWith(".exe") && !/^uninstall/i.test(f));
  return exe ? join(dir, exe) : null;
}
const versionOf = (setup) => (basename(setup).match(/_(\d+\.\d+\.\d+[^_]*)_/) ?? [])[1];
// a value under HKCU ...\Run (autostart), by name
function runValue(name) {
  try {
    execFileSync("reg", ["query", RUN_KEY, "/v", name], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}
const startMenuDir = () => join(process.env.APPDATA ?? "", "Microsoft", "Windows", "Start Menu", "Programs");
function desktopDir() {
  try {
    const d = execFileSync("powershell", ["-NoProfile", "-Command", "[Environment]::GetFolderPath('Desktop')"], { encoding: "utf8" }).trim();
    if (d) return d;
  } catch {}
  return join(process.env.USERPROFILE ?? "", "Desktop");
}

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

// opens the installed app and the debugging port; true when its page shows one of `expect` (which one: `out.which`).
// `during` runs with the page's evaluate while it is open. Without `profile` the scratch profile is new each time; with
// one it is kept (and used as it is).
async function opensAtWelcome(exe, label, during = null, { profile: keep = null, expect = [WELCOME], panel = false, out = {} } = {}) {
  const dir = keep ?? join(scratch, "webview");
  if (!keep) rmSync(dir, { recursive: true, force: true });
  const child = spawn(exe, [], { stdio: "ignore", env: { ...process.env, ...LAB_ENV, WEBVIEW2_USER_DATA_FOLDER: dir, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` } });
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
      ws.send(JSON.stringify({ id: i, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
    });
    const seen = await until(async () => {
      const text = (await ask(PAGE_TEXT)) ?? "";
      const hit = expect.find((e) => text.includes(e));
      if (hit) return hit;
      if (panel && (await ask("typeof window.__olsSignInPanel === 'function' && !!window.__olsSignInPanel()")) === true) return SIGN_IN_TITLE;
      return null;
    }, 60000);
    out.which = seen;
    if (seen && during) await during(ask);
    ws.close();
    return seen ? true : `${label}: no ${expect.map((e) => `"${e}"`).join(" or ")}`;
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

if (!oldSetup || !newSetup || !existsSync(oldSetup) || !existsSync(newSetup) || (signinExe && !existsSync(signinExe)) || (labExe && !existsSync(labExe))) {
  console.error("usage: npm run installcheck -- --old <previous>-setup.exe --new <this>-setup.exe [--lab-exe <debug exe at the previous version>] [--signin-exe <debug exe at this version>]");
  process.exit(2);
}
for (const [key, name] of [[OLD_KEY, OLD_NAME], [NEW_KEY, NEW_NAME]]) {
  const there = installed(key);
  if (there) {
    console.error(
      `${name} ${there.DisplayVersion ?? "(no version)"} is installed for this Windows user already (${key}, in ${there.InstallLocation ?? "an unknown folder"}): not touching it. Nothing was run. Run this check as a Windows user that has never had the app.`,
    );
    process.exit(2);
  }
}
// the release builds this run installs and opens read the owner's own Credential Manager targets: a token there (a
// refresh token, a device token, device id/account) would sign them in to the real server. Settings are fine (the
// guard below deletes any new ones); loopback leftovers the app itself deletes at start are not tokens.
let ownTargets;
try {
  ownTargets = credentialsUnder(OWN_PREFIX);
} catch (e) {
  console.error(`could not list Credential Manager (${String(e.message).slice(0, 120)}): not running, so a release build can't sign in to the real server. Nothing was run.`);
  process.exit(2);
}
const signedIn = ownTargets.filter((t) => !t.startsWith(`${OWN_PREFIX}settings/`) && !/(127\.0\.0\.1|localhost):/.test(t));
if (signedIn.length) {
  console.error(`this Windows user has the app's own sign-in targets in Credential Manager: ${signedIn.join(", ")}. The release builds this run installs and opens would use them and sign in to the real server, so: not running. Nothing was run.`);
  process.exit(2);
}
const oldV = versionOf(oldSetup);
const newV = versionOf(newSetup);
mkdirSync(scratch, { recursive: true });
// where the installed apps keep their own data (never written or deleted here): its top-level entries now
const ownData = join(process.env.LOCALAPPDATA ?? "", "com.onelifestack.desktop");
// open-files is the app's own scratch folder (made when a file is opened, emptied at start and Quit): not data
const listOwnData = () => (existsSync(ownData) ? readdirSync(ownData).filter((f) => f !== "open-files").sort() : null);
const ownDataBefore = listOwnData();
// issue #19: Credential Manager is this Windows user's, the owner's: the lab build keeps its targets under the lab's
// prefix (deleted at the end), and settings the installed release builds create in this run go too
deleteUnder(LAB_PREFIX);
const ownSettingsCreated = guardOwnSettings();
// the owner's tracking answer, if there is one: noted now, looked at after the update (never written)
const trackingBefore = credentialThere(TRACKING);
let relaunched = [];
try {
  // ---- 1. install the previous build ----
  const code1 = await runInstaller(oldSetup, ["/S"]);
  const v1 = await until(async () => installed(OLD_KEY), 60000);
  const oldDir = installDir(v1, OLD_NAME);
  record(`install ${oldV} (silent, per user)`, code1 === 0 && v1?.DisplayVersion === oldV && !!appExe(v1, OLD_NAME), `exit ${code1}; ${v1?.DisplayVersion ?? "no uninstall entry"} at ${oldDir}`);
  // the old page's data: markers planted in the run's one profile, which the new app opens again
  const plant = { value: randomBytes(8).toString("hex"), answer: null };
  const w1 = v1 && appExe(v1, OLD_NAME)
    ? await opensAtWelcome(appExe(v1, OLD_NAME), oldV, async (ask) => {
      plant.answer = await ask(plantExpression(plant.value));
      await sleep(6000); // Chromium writes localStorage a little after it is set
    }, { profile })
    : "not installed";
  record(`the installed ${oldV} opens at Welcome`, w1 === true, w1 === true ? "" : String(w1));
  let planted = null;
  try { planted = JSON.parse(plant.answer ?? "null"); } catch {}

  // ---- 2. update ----
  if (labExe) {
    const feed = await feedServer(newSetup, newV);
    const env = { ...process.env, ...LAB_ENV, OLS_UPDATE_FEED: feed.url, OLS_UPDATE_ANSWER: "install", WEBVIEW2_USER_DATA_FOLDER: join(scratch, "lab-webview") };
    // the lab exe runs from the old install's folder, under its exe name, as the installed app does: the new
    // installer's hook then has to delete that file while the app is still quitting (its bounded wait)
    const oldExe = join(oldDir, "onelifestack-desktop.exe");
    copyFileSync(labExe, oldExe);
    const app = spawn(oldExe, [], { env, stdio: ["ignore", "ignore", "pipe"] });
    const lines = [];
    app.stderr.on("data", (d) => lines.push(...d.toString().split(/\r?\n/).filter(Boolean)));
    await sleep(8000);
    const asked = spawn(oldExe, ["--lab-update"], { env, stdio: "ignore" });
    const quitIn = await Promise.race([new Promise((ok) => app.once("exit", () => ok(true))), sleep(120000).then(() => false)]);
    kill(asked.pid);
    const v2 = await until(async () => { const v = installed(NEW_KEY); return v?.DisplayVersion === newV ? v : null; }, 180000);
    feed.server.close();
    const story = lines.filter((l) => /^(update|quit): /.test(l)).join(" | ");
    record(`in the app: Check for updates finds ${newV}, downloads and checks it (SHA-256), quits and installs it`, quitIn && !!v2, `${story}; feed served ${feed.served.length} call(s)`);
    // /R starts the updated app again: seen, then stopped (it would run on the real profile)
    const exe2 = v2 && appExe(v2, NEW_NAME);
    relaunched = exe2 ? (await until(async () => { const p = pidsOf(basename(exe2)); return p.length ? p : null; }, 30000)) ?? [] : [];
    record("the installer starts the updated app again (/R)", relaunched.length > 0, relaunched.length ? `pid ${relaunched.join(",")}` : "not seen in 30 s");
    relaunched.forEach(kill);
    await sleep(3000);
  } else {
    const code2 = await runInstaller(newSetup, ["/P", "/UPDATE"]);
    const v2 = await until(async () => { const v = installed(NEW_KEY); return v?.DisplayVersion === newV ? v : null; }, 120000);
    record(`update ${oldV} -> ${newV} (the new installer over the old one, as the app runs it)`, code2 === 0 && !!v2, `exit ${code2}`);
  }
  // the installer's last step (it removes the old copy) may still run when the new entry is first seen
  await until(async () => !installed(OLD_KEY), 30000);

  // ---- 3. after the update: one product, nothing left of the old name ----
  const v3 = installed(NEW_KEY);
  const oldEntry = installed(OLD_KEY);
  record(`one uninstall entry: ${NEW_NAME}`, v3?.DisplayVersion === newV && !oldEntry, `${NEW_NAME} ${v3?.DisplayVersion ?? "none"}; ${OLD_NAME} entry ${oldEntry ? "still there" : "gone"}`);
  const leftovers = existsSync(oldDir) ? readdirSync(oldDir).filter((f) => /^(onelifestack\.exe|onelifestack-desktop\.exe|uninstall\.exe)$/i.test(f)) : [];
  record("the old copy is gone", leftovers.length === 0, leftovers.length ? `${oldDir} still has ${leftovers.join(", ")}` : `no app or uninstaller in ${oldDir}${existsSync(oldDir) ? " (folder left)" : " (folder gone)"}`);
  const menu = startMenuDir();
  const desk = desktopDir();
  const link = (dir, name) => existsSync(join(dir, `${name}.lnk`));
  record(
    "one Start menu shortcut",
    link(menu, NEW_NAME) && !link(menu, OLD_NAME) && !link(desk, OLD_NAME),
    `Start menu: ${NEW_NAME}.lnk ${link(menu, NEW_NAME) ? "there" : "missing"}, ${OLD_NAME}.lnk ${link(menu, OLD_NAME) ? "still there" : "gone"}; desktop: ${OLD_NAME}.lnk ${link(desk, OLD_NAME) ? "still there" : "gone"}, ${NEW_NAME}.lnk ${link(desk, NEW_NAME) ? "there" : "not there"}`,
  );
  record(
    "no autostart entry for the old name",
    !runValue(OLD_NAME),
    `${OLD_NAME} value ${runValue(OLD_NAME) ? "still there" : "gone"}; ${NEW_NAME} value ${runValue(NEW_NAME) ? "there" : "not there (autostart is never enabled)"}`,
  );
  const trackingAfter = credentialThere(TRACKING);
  record(
    "the tracking answer is kept",
    trackingBefore ? trackingAfter : null,
    trackingBefore ? `${TRACKING} ${trackingAfter ? "still there" : "gone"}` : "no answer on this computer before the run (the lab never writes the owner's settings)",
  );
  const ownDataAfter = listOwnData();
  // nothing that was there is gone; the apps may add their own (issue #28: screen-time*.bin, what waits for the page)
  const lostData = ownDataBefore && ownDataAfter ? ownDataBefore.filter((f) => !ownDataAfter.includes(f)) : [];
  const newData = ownDataBefore && ownDataAfter ? ownDataAfter.filter((f) => !ownDataBefore.includes(f)) : [];
  record(
    "the app's own data folder loses nothing in the update",
    ownDataBefore ? !!ownDataAfter && lostData.length === 0 : null,
    ownDataBefore
      ? `${ownData}: before ${ownDataBefore.join(", ") || "(empty)"}; after ${ownDataAfter ? ownDataAfter.join(", ") || "(empty)" : "GONE"}${lostData.length ? `; GONE: ${lostData.join(", ")}` : ""}${newData.length ? `; new: ${newData.join(", ")}` : ""}`
      : `no ${ownData} on this computer before the run, so nothing to compare (after: ${ownDataAfter ? ownDataAfter.join(", ") || "empty" : "still none"})`,
  );
  record(`installed version is ${newV}`,v3?.DisplayVersion === newV, v3?.DisplayVersion ?? "none");

  // the updated app on the same profile as the old one, and a real toast press on the installed build (PR #10 follow-up
  // 4): a pop-up like the SPA's reminder pop-up is put on the page (no account here, so no real reminder), with a
  // Notification as ReminderHost makes one; the toast shows under the installed app's own ID; UI Automation presses its
  // Done; the page's own Done must be clicked
  const AUMID = "com.onelifestack.desktop";
  const press = {};
  const after = {};
  const opened = {};
  const w3 = v3 && appExe(v3, NEW_NAME)
    ? await opensAtWelcome(appExe(v3, NEW_NAME), newV, async (ask) => {
      // the old page's data
      after.markers = await ask(readMarkerExpression());
      // 15 s of the page's text: never a recovery code screen
      after.screens = new Set();
      const end = Date.now() + 15000;
      while (Date.now() < end) {
        const text = ((await ask(PAGE_TEXT)) ?? "").replace(/\s+/g, " ").trim();
        if (/recovery code/i.test(text)) { after.recovery = text.slice(0, 100); break; }
        after.screens.add(text.slice(0, 40));
        await sleep(500);
      }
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
    }, { profile, expect: [SIGN_IN_TITLE, CANT_REACH], panel: true, out: opened })
    : "not installed";
  record(`the updated ${newV} opens at the sign-in panel`, w3 === true, w3 === true ? `saw "${opened.which}"${opened.which === CANT_REACH ? " (the server could not be reached at all, so the page's own answer)" : ""}` : String(w3));
  // the page's data
  let markers = null;
  try { markers = JSON.parse(after.markers ?? "null"); } catch {}
  if (!planted?.names || !markers) {
    record("the update keeps the page's data (IndexedDB and storage)", null, `${!planted?.names ? `the old app's markers were not planted (${String(plant.answer).slice(0, 120)})` : "the updated app's page did not answer"}`);
  } else {
    const missing = planted.names.filter((nm) => !(markers.names ?? []).includes(nm));
    record(
      "the update keeps the page's data (IndexedDB and storage)",
      !markers.error && markers.record === plant.value && markers.local === plant.value && missing.length === 0,
      markers.error ? markers.error : `both apps were given the same profile folder (same origin tauri.localhost), so this proves the new page and installer delete none of the old page's data, not where the installed app keeps it (see the data folder line); databases before: ${planted.names.join(", ")}; after: ${(markers.names ?? []).join(", ")}; IndexedDB marker ${markers.record === plant.value ? "equal" : "different"}; localStorage marker ${markers.local === plant.value ? "equal" : "different"}${missing.length ? `; missing: ${missing.join(", ")}` : ""}`,
    );
  }
  record(
    "the updated app never shows a recovery code",
    w3 === true && !after.recovery,
    after.recovery ? `showed a recovery code screen: "${after.recovery}"` : w3 === true ? `15 s of the page's text: showed "${opened.which}"${after.screens?.size > 1 ? ` (${after.screens.size} different screens)` : ""}` : String(w3),
  );
  const ours = (press.before?.items ?? [])[0];
  record(
    "installed build: the toast is in Action Center under the app's own ID, with generic words only",
    press.before ? (press.before.setting === "Enabled" ? !!ours && ours.xml.includes(`Reminder from ${NEW_NAME}`) && !/Install check|probe/.test(ours.xml) : null) : false,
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
    // its own servers and try (lab/signinlab.mjs): a failure there is recorded and the uninstall below still runs
    await signInJourney({ exe: signinExe, record, port, scratch });
  } else {
    record("lab build: signed in through accounts across a restart", null, "no --signin-exe given");
  }

  // ---- 4. uninstall ----
  const dir = installDir(v3, NEW_NAME);
  const uninstaller = join(dir, "uninstall.exe");
  const code4 = existsSync(uninstaller) ? await runInstaller(uninstaller, ["/S"]) : "no uninstall.exe";
  const gone = await until(async () => !installed(NEW_KEY) && !appExe({ InstallLocation: dir }, NEW_NAME), 90000);
  record("uninstall (silent): the app and its uninstall entry are gone", !!gone, `exit ${code4}; ${installed(NEW_KEY) ? "entry still there" : "no entry"}; ${appExe({ InstallLocation: dir }, NEW_NAME) ?? "no exe"} left`);
} catch (e) {
  record("install check", false, e.message);
} finally {
  relaunched.forEach(kill);
  // whatever this run installed (the run refused to start with either present) and is still there, goes: a failed run
  // must not leave a product behind that makes the next run refuse
  for (const [key, name] of [[NEW_KEY, NEW_NAME], [OLD_KEY, OLD_NAME]]) {
    try {
      const v = installed(key);
      if (!v) continue;
      const uninstaller = join(installDir(v, name), "uninstall.exe");
      const code = existsSync(uninstaller) ? await runInstaller(uninstaller, ["/S"]) : "no uninstall.exe";
      const gone = await until(async () => !installed(key), 90000);
      record(`cleanup: ${name} was still installed at the end of the run and is uninstalled (silent)`, !!gone, `exit ${code}; ${gone ? "entry gone" : "entry still there"}`);
    } catch (e) {
      record(`cleanup: uninstalling ${name}`, false, String(e.message).slice(0, 200));
    }
  }
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 1000 });
  for (const [name, ok, detail] of cleanupResults(deleteUnder(LAB_PREFIX), ownSettingsCreated())) record(name, ok, detail);
}
const failed = results.filter((r) => r.ok === false).length;
const unchecked = results.filter((r) => r.ok === null).length;
console.log(`${failed ? "FAIL" : "PASS"} install check: ${results.length - failed - unchecked}/${results.length}${unchecked ? ` (${unchecked} not checked)` : ""}`);
process.exit(failed ? 1 : 0);
