// Clean-machine check of the all-users installer (14 Dec 2026: perMachine, C:\Program Files\OneLifeStack\
// MyDigitalWellBeing). Made for a Windows machine that has never had the app: .github/workflows/clean-windows.yml runs
// it on a throwaway GitHub one. It installs for the whole computer, so it needs administrator rights and never runs on
// the owner's: it refuses without CLEAN_MACHINE=yes, and when any copy of the app is there.
//   node lab/cleancheck.mjs --setup <this>-setup.exe --next <a higher version>-setup.exe --lab-exe <debug exe, this version>
// 1. a silent install: folder, one uninstall entry, the all-users shortcut, the version;
// 2. the installed app opens at the sign-in panel, reaches the real server signed out (401), and a second launch exits;
// 3. the same setup again over it: still one copy, the page's data kept;
// 4. an update that can't start (a feed whose "installer" is no program): the app comes back instead of staying closed;
// 5. the app's own update to --next (debug build in the install folder, local feed, SHA-256), started again by the setup,
//    the page's data kept;
// 6. a silent uninstall: program, entry, shortcuts and folder gone.
// Nothing signs in. The UAC question itself can't be answered here: what this machine has is printed, not judged.
import { execFileSync, spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { basename, join, resolve } from "node:path";
import { LAB_ENV, LAB_PREFIX, deleteUnder } from "./creds.mjs";
import { PAGE_TEXT, evaluateIn, kill, plantExpression, readMarkerExpression, sleep, until } from "./signinlab.mjs";

const args = process.argv.slice(2);
const opt = (name) => { const i = args.indexOf(name); return i >= 0 && args[i + 1] ? resolve(args[i + 1]) : null; };
const [setup, next, labExe] = [opt("--setup"), opt("--next"), opt("--lab-exe")];
const NAME = "My Digital Well Being";
const EXE = "onelifestack-desktop.exe";
const UNINSTALL = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
const DIR = join(process.env.ProgramFiles ?? "C:\\Program Files", "OneLifeStack", "MyDigitalWellBeing");
const MENU = join(process.env.ProgramData ?? "C:\\ProgramData", "Microsoft", "Windows", "Start Menu", "Programs", `${NAME}.lnk`);
const scratch = resolve(import.meta.dirname, "../.desk/cleancheck");
const profile = join(scratch, "profile");
const port = 9334; // accountcheck's too: the workflow's policy names one port
const results = [];
function record(name, ok, detail = "") {
  results.push({ name, ok });
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` - ${detail}` : ""}`);
}
const versionOf = (p) => (basename(p).match(/_(\d+\.\d+\.\d+[^_]*)_/) ?? [])[1];
function entryAt(root) {
  try {
    const v = {};
    for (const m of execFileSync("reg", ["query", `${root}\\${UNINSTALL}\\${NAME}`, "/reg:64"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).matchAll(/^\s+(\S+)\s+REG_\w+\s+(.*)$/gm)) v[m[1]] = m[2].trim();
    return v;
  } catch { return null; }
}
const entry = () => entryAt("HKLM");
const pids = () => {
  try {
    return execFileSync("tasklist", ["/FI", `IMAGENAME eq ${EXE}`, "/FO", "CSV", "/NH"], { encoding: "utf8" })
      .split(/\r?\n/).map((l) => l.split('","')[1]).filter((p) => /^\d+$/.test(p ?? ""));
  } catch { return []; }
};
const run = (exe, flags) => new Promise((ok) => { const c = spawn(exe, flags, { stdio: "ignore" }); c.once("exit", ok); c.once("error", (e) => ok(e.message)); });
const exited = (child, ms) => Promise.race([new Promise((ok) => { if (child.exitCode !== null) ok(true); child.once("exit", () => ok(true)); }), sleep(ms).then(() => false)]);
const env = { ...LAB_ENV, WEBVIEW2_USER_DATA_FOLDER: profile };
const PANEL = "typeof window.__olsSignInPanel === 'function' && !!window.__olsSignInPanel()";
const ME = "fetch('/api/auth/me').then((r) => r.status, (e) => 'failed: ' + e.message)";

// GitHub's release list as update.rs reads it, with one release
async function feedFor(name, bytes, version) {
  const digest = `sha256:${createHash("sha256").update(bytes).digest("hex")}`;
  const server = createServer((req, res) => {
    const origin = `http://127.0.0.1:${server.address().port}`;
    if (req.url === "/releases") return res.end(JSON.stringify([{ tag_name: `v${version}`, draft: false, prerelease: true, assets: [{ name, browser_download_url: `${origin}/d/${name}`, digest }] }]));
    if (req.url === `/d/${name}`) return res.end(bytes);
    res.writeHead(404).end();
  });
  await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
  return { url: `http://127.0.0.1:${server.address().port}/releases`, close: () => server.close() };
}
// the debug build, in the install folder under the app's own name, is asked to update from `feed`
async function updateFrom(feed) {
  copyFileSync(labExe, join(DIR, EXE));
  const e = { ...process.env, ...LAB_ENV, OLS_UPDATE_FEED: feed.url, OLS_UPDATE_ANSWER: "install", WEBVIEW2_USER_DATA_FOLDER: join(scratch, "lab-webview") };
  const app = spawn(join(DIR, EXE), [], { env: e, stdio: ["ignore", "ignore", "pipe"] });
  const lines = [];
  app.stderr.on("data", (d) => lines.push(...d.toString().split(/\r?\n/).filter(Boolean)));
  await sleep(8000);
  const ask = spawn(join(DIR, EXE), ["--lab-update"], { env: e, stdio: "ignore" });
  const quit = await exited(app, 120000);
  kill(ask.pid);
  return { quit, old: String(app.pid), story: () => lines.filter((l) => /^(update|quit): /.test(l)).join(" | ") };
}

if (process.env.CLEAN_MACHINE !== "yes") { console.error("Only for a throwaway Windows machine (CLEAN_MACHINE=yes). Nothing was run."); process.exit(2); }
if (![setup, next, labExe].every((p) => p && existsSync(p))) { console.error("usage: node lab/cleancheck.mjs --setup <setup.exe> --next <setup.exe> --lab-exe <exe>"); process.exit(2); }
if (entry() || entryAt("HKCU") || existsSync(join(DIR, EXE)) || pids().length) { console.error("the app is on this computer already: not touching it. Nothing was run."); process.exit(2); }

const [v, nv] = [versionOf(setup), versionOf(next)];
rmSync(scratch, { recursive: true, force: true });
mkdirSync(scratch, { recursive: true });
const value = randomBytes(8).toString("hex");
const kept = async (ask) => { const m = JSON.parse((await ask(readMarkerExpression())) ?? "{}"); return !m.error && m.record === value; };
const opened = (what) => evaluateIn(join(DIR, EXE), env, what, { port, limitMs: 90000 });
try {
  // 1
  const c1 = await run(setup, ["/S"]);
  const e1 = await until(() => entry(), 30000);
  record(`installs ${v} silently in ${DIR}`, c1 === 0 && existsSync(join(DIR, EXE)), `exit ${c1}`);
  record("one uninstall entry, for all users, with the version and the publisher", e1?.DisplayVersion === v && e1?.Publisher === "OneLifeStack" && !entryAt("HKCU"), JSON.stringify(e1));
  record("a Start menu shortcut for all users", existsSync(MENU), MENU);

  // 2
  const first = await opened(async (ask) => {
    const o = {};
    o.panel = await until(async () => (await ask(PANEL)) === true, 45000);
    o.text = ((await ask(PAGE_TEXT)) ?? "").replace(/\s+/g, " ").slice(0, 160);
    o.me = await ask(ME);
    const second = spawn(join(DIR, EXE), [], { stdio: "ignore", env: { ...process.env, ...env } });
    o.one = await exited(second, 20000);
    if (!o.one) kill(second.pid);
    await ask(plantExpression(value));
    await sleep(5000);
    o.kept = await kept(ask);
    return o;
  });
  const f = typeof first.value === "object" && first.value ? first.value : {};
  record("the installed app opens at the sign-in panel", f.panel === true, first.error ?? f.text ?? String(first.value));
  record("it reaches the production server, signed out (401)", f.me === 401, String(f.me));
  record("a second launch exits: one copy", f.one === true);
  record("(set-up for the update checks) a marker in the page's data", f.kept === true);

  // 3
  const c3 = await run(setup, ["/S"]);
  const again = await opened(kept);
  record("the same setup over it: still there, the page's data kept", c3 === 0 && entry()?.DisplayVersion === v && again.value === true, `exit ${c3}; ${again.error ?? `marker kept: ${again.value}`}`);

  // 4
  const bad = await feedFor(`${NAME.replace(/ /g, ".")}_${nv}_x64-setup.exe`, Buffer.from("not a program"), nv);
  const b = await updateFrom(bad);
  const back = await until(() => { const p = pids().filter((x) => x !== b.old); return p.length ? p : null; }, 30000);
  record("an update whose installer doesn't start brings the app back", b.quit && !!back && entry()?.DisplayVersion === v, `${b.story()}; ${back ? `pid ${back}` : "NOT started again"}`);
  bad.close();
  pids().forEach(kill);
  await sleep(3000);

  // 5
  const feed = await feedFor(basename(next).replace(/ /g, "."), readFileSync(next), nv);
  const u = await updateFrom(feed);
  const e5 = await until(() => (entry()?.DisplayVersion === nv ? entry() : null), 180000);
  record(`Check for updates downloads, checks and installs ${nv}`, u.quit && !!e5, `${u.story()}; installed ${entry()?.DisplayVersion}`);
  const re = await until(() => { const p = pids().filter((x) => x !== u.old); return p.length ? p : null; }, 45000);
  record("the updated app starts again by itself", !!re, re ? `pid ${re}` : "not seen");
  feed.close();
  pids().forEach(kill);
  await sleep(3000);
  const after = await opened(async (ask) => ({ panel: await until(async () => (await ask(PANEL)) === true, 45000), kept: await kept(ask) }));
  record(`the updated ${nv} opens, the page's data kept`, after.value?.panel === true && after.value?.kept === true, after.error ?? JSON.stringify(after.value));

  // 6
  const un = join(DIR, "uninstall.exe");
  const c6 = existsSync(un) ? await run(un, ["/S"]) : "no uninstall.exe";
  const gone = await until(() => !entry() && !existsSync(DIR), 90000);
  record("uninstalls silently: program, entry and folder gone", !!gone && !existsSync(join(DIR, "..")), `exit ${c6}; entry ${entry() ? "STILL there" : "gone"}; folder ${existsSync(DIR) ? "STILL there" : "gone"}`);
  record("the Start menu shortcut is gone", !existsSync(MENU));
} catch (e) {
  record("clean-machine check", false, e.stack);
} finally {
  pids().forEach(kill);
  deleteUnder(LAB_PREFIX);
}
try {
  const lua = execFileSync("reg", ["query", "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System", "/v", "EnableLUA"], { encoding: "utf8" }).match(/0x\d+/)?.[0];
  console.log(`NOTE UAC on this machine (EnableLUA): ${lua}. The person's Yes/No to Windows' question is not checked here.`);
} catch {}
const failed = results.filter((r) => !r.ok).length;
console.log(`${failed ? "FAIL" : "PASS"} clean-machine check: ${results.length - failed}/${results.length}`);
process.exit(failed ? 1 : 0);
