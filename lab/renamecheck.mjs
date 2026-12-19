// The rename to My Digital Wellbeing (19 Dec 2026), on a throwaway Windows machine: the public 0.3.0 registered itself as
// "My Digital Well Being", so this version's setup has to find it under that name and take its place.
// .github/workflows/clean-windows.yml runs it before cleancheck.mjs; it leaves nothing installed. Same rules as there: it
// needs administrator rights, CLEAN_MACHINE=yes, and a machine without any copy of the app.
//   node lab/renamecheck.mjs --old <the public 0.3.0 setup> --setup <this>-setup.exe
// 1. 0.3.0 for all users, running, with start at sign-in switched off in Task Manager, updated as the app does it
//    (/P /R /UPDATE); 2. 0.3.0 in a folder the person picked; 3. an older copy installed for one user (made up here: no
// such setup is public), with start at sign-in on. Each time: one copy, under the new name, and the choices kept.
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { kill, sleep, until } from "./signinlab.mjs";

const args = process.argv.slice(2);
const opt = (name) => { const i = args.indexOf(name); return i >= 0 && args[i + 1] ? resolve(args[i + 1]) : null; };
const [old, setup] = [opt("--old"), opt("--setup")];
const OLD = ["My Digital", "Well", "Being"].join(" "); // in pieces: a search and replace of the name must not touch it
const NEW = "My Digital Wellbeing";
const EXE = "onelifestack-desktop.exe";
const CV = "Software\\Microsoft\\Windows\\CurrentVersion";
const RUN = `HKCU\\${CV}\\Run`;
const APPROVED = `HKCU\\${CV}\\Explorer\\StartupApproved\\Run`;
const e = process.env;
const DIR = join(e.ProgramFiles ?? "", "OneLifeStack", "MyDigitalWellbeing");
const menu = (root, name) => join(root, "Microsoft", "Windows", "Start Menu", "Programs", `${name}.lnk`);
const allMenu = (name) => menu(e.ProgramData ?? "", name);
const myMenu = (name) => menu(e.APPDATA ?? "", name);
const allDesk = (name) => join(e.PUBLIC ?? "", "Desktop", `${name}.lnk`);
const results = [];
function record(name, ok, detail = "") {
  results.push(!!ok);
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` - ${detail}` : ""}`);
}
const reg = (...a) => execFileSync("reg", [...a, "/reg:64"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
function value(key, name) {
  try { return (reg("query", key, "/v", name).match(/REG_\w+\s+(.*)$/m) ?? [])[1]?.trim() ?? null; } catch { return null; }
}
const entry = (hive, name) => value(`${hive}\\${CV}\\Uninstall\\${name}`, "InstallLocation")?.replace(/^"|"$/g, "") ?? null;
const version = (name) => value(`HKLM\\${CV}\\Uninstall\\${name}`, "DisplayVersion");
const pids = () => {
  try {
    return execFileSync("tasklist", ["/FI", `IMAGENAME eq ${EXE}`, "/FO", "CSV", "/NH"], { encoding: "utf8" })
      .split(/\r?\n/).map((l) => l.split('","')[1]).filter((p) => /^\d+$/.test(p ?? ""));
  } catch { return []; }
};
const run = (exe, flags) => new Promise((ok) => { const c = spawn(exe, flags, { stdio: "ignore", windowsVerbatimArguments: true }); c.once("exit", ok); c.once("error", (x) => ok(x.message)); });
const same = (a, b) => (a ?? "").toLowerCase() === (b ?? "").toLowerCase();
const nothingThere = () => !entry("HKLM", OLD) && !entry("HKLM", NEW) && !entry("HKCU", OLD) && !entry("HKCU", NEW) && !existsSync(join(DIR, EXE)) && !pids().length;

async function uninstall(dir, what) {
  pids().forEach(kill);
  await sleep(2000);
  const un = join(dir, "uninstall.exe");
  const code = existsSync(un) ? await run(un, ["/S"]) : "no uninstall.exe";
  const gone = await until(() => !entry("HKLM", NEW) && !existsSync(join(dir, EXE)), 60000);
  record(`${what}: uninstalls, with nothing left under either name`, gone && nothingThere() && ![OLD, NEW].some((n) => existsSync(allMenu(n)) || existsSync(allDesk(n)) || value(RUN, n)), `exit ${code}`);
  // setup remembers its folder even after an uninstall; the next case is a computer that never had the new name
  try { reg("delete", `HKLM\\Software\\OneLifeStack\\${NEW}`, "/f"); } catch {}
}
function oneCopy(what, dir, code) {
  const links = { start: [existsSync(allMenu(NEW)), existsSync(allMenu(OLD)), existsSync(myMenu(OLD))], desktop: [existsSync(allDesk(NEW)), existsSync(allDesk(OLD))] };
  record(`${what}: one entry in Windows' app list, under the new name`, entry("HKLM", NEW) && !entry("HKLM", OLD) && !entry("HKCU", OLD) && !entry("HKCU", NEW), `exit ${code}; new ${version(NEW)}; old ${entry("HKLM", OLD) ?? entry("HKCU", OLD) ?? "gone"}`);
  record(`${what}: in ${dir}`, same(entry("HKLM", NEW), dir) && existsSync(join(dir, EXE)), String(entry("HKLM", NEW)));
  record(`${what}: one Start menu shortcut, the new one`, links.start[0] && !links.start[1] && !links.start[2], JSON.stringify(links));
  return links;
}

if (e.CLEAN_MACHINE !== "yes") { console.error("Only for a throwaway Windows machine (CLEAN_MACHINE=yes). Nothing was run."); process.exit(2); }
if (![old, setup].every((p) => p && existsSync(p))) { console.error("usage: node lab/renamecheck.mjs --old <0.3.0 setup> --setup <setup.exe>"); process.exit(2); }
if (!nothingThere()) { console.error("the app is on this computer already: not touching it. Nothing was run."); process.exit(2); }

const keep = join(e.LOCALAPPDATA ?? "", "com.onelifestack.desktop", "renamecheck.txt"); // the app's own data folder
try {
  // 1
  const c0 = await run(old, ["/S"]);
  await until(() => entry("HKLM", OLD), 30000);
  record("(set-up) the public 0.3.0 is installed for all users under the old name", version(OLD) === "0.3.0" && existsSync(allMenu(OLD)), `exit ${c0}; ${entry("HKLM", OLD)}`);
  const hadDesktop = existsSync(allDesk(OLD));
  mkdirSync(join(keep, ".."), { recursive: true });
  writeFileSync(keep, "kept");
  const off = "030000001122334455667788";
  reg("add", RUN, "/v", OLD, "/t", "REG_SZ", "/d", `${join(DIR, EXE)} --minimized`, "/f");
  reg("add", APPROVED, "/v", OLD, "/t", "REG_BINARY", "/d", off, "/f");
  spawn(join(DIR, EXE), [], { stdio: "ignore" });
  const before = (await until(() => (pids().length ? pids() : null), 20000)) ?? [];
  await sleep(5000);
  record("(set-up) 0.3.0 is running", pids().length > 0);
  const c1 = await run(setup, ["/P", "/R", "/UPDATE"]);
  await until(() => entry("HKLM", NEW) && !entry("HKLM", OLD), 30000);
  const links = oneCopy("update from 0.3.0", DIR, c1);
  record("update from 0.3.0: the desktop shortcut follows", links.desktop[0] === hadDesktop && !links.desktop[1], `had one: ${hadDesktop}`);
  record("update from 0.3.0: start at sign-in moves to the new name", value(RUN, NEW) === `"${entry("HKLM", NEW)}\\${EXE}" --minimized` && !value(RUN, OLD), String(value(RUN, NEW)));
  record("update from 0.3.0: switched off in Task Manager stays off", value(APPROVED, NEW) === off && !value(APPROVED, OLD), String(value(APPROVED, NEW)));
  const back = await until(() => { const p = pids().filter((x) => !before.includes(x)); return p.length ? p : null; }, 45000);
  record("update from 0.3.0: the new version starts again by itself", !!back);
  record("update from 0.3.0: the app's data is still there", existsSync(keep));
  await uninstall(DIR, "update from 0.3.0");
  try { reg("delete", APPROVED, "/v", NEW, "/f"); } catch {}

  // 2
  const picked = "C:\\LabTools\\MDWB";
  await run(old, ["/S", `/D=${picked}`]);
  record("(set-up) 0.3.0 is in a folder the person picked", same(entry("HKLM", OLD), picked));
  const c2 = await run(setup, ["/S"]);
  oneCopy("picked folder", picked, c2);
  record("picked folder: no second copy in the usual one", !existsSync(join(DIR, EXE)));
  await uninstall(picked, "picked folder");

  // 3
  const mine = join(e.LOCALAPPDATA ?? "", OLD);
  mkdirSync(mine, { recursive: true });
  for (const f of [EXE, "uninstall.exe"]) writeFileSync(join(mine, f), "stand-in");
  writeFileSync(myMenu(OLD), "stand-in");
  reg("add", `HKCU\\${CV}\\Uninstall\\${OLD}`, "/v", "InstallLocation", "/t", "REG_SZ", "/d", `"${mine}"`, "/f");
  reg("add", RUN, "/v", OLD, "/t", "REG_SZ", "/d", `${join(mine, EXE)} --minimized`, "/f");
  const c3 = await run(setup, ["/S"]);
  oneCopy("one user's copy", DIR, c3);
  record("one user's copy: its files are gone", !existsSync(mine));
  record("one user's copy: start at sign-in points at the new program", value(RUN, NEW) === `"${entry("HKLM", NEW)}\\${EXE}" --minimized` && !value(RUN, OLD), String(value(RUN, NEW)));
  await uninstall(DIR, "one user's copy");
} catch (x) {
  record("rename check", false, x.stack);
} finally {
  pids().forEach(kill);
  rmSync(keep, { force: true });
}
const failed = results.filter((ok) => !ok).length;
console.log(`${failed ? "FAIL" : "PASS"} rename check: ${results.length - failed}/${results.length}`);
process.exit(failed ? 1 : 0);
