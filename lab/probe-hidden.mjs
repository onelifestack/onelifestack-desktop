// Probe (not a check): what a hidden window's page sees. Starts <exe> with --minimized (hidden in the tray) on a scratch
// webview profile, then every 30 s reads document.visibilityState and how many times a 1 s setInterval fired.
// Usage: node lab/probe-hidden.mjs <exe> [minutes] [--close]
//   --close: start it shown, then close the window as the X button does (WM_CLOSE: taskkill without /F); it hides
import { spawn, execFileSync } from "node:child_process";
import { join, resolve } from "node:path";
import { LAB_ENV, LAB_PREFIX, deleteUnder, guardOwnSettings } from "./creds.mjs";

const root = resolve(import.meta.dirname, "..");
const exe = resolve(process.argv[2]);
const minutes = Number(process.argv[3] ?? 7);
const closeIt = process.argv.includes("--close");
const port = 9334;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// issue #19: WM_CLOSE (--close) closes every window of the process, a "may OneLifeStack track?" confirm too, which then
// answers "Not now": a debug build keeps it under the lab's prefix, and one a release build stores is deleted at the end
const ownSettingsCreated = guardOwnSettings();
const env = {
  ...process.env,
  ...LAB_ENV,
  WEBVIEW2_USER_DATA_FOLDER: join(root, ".desk/probe/webview"),
  WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
};
const child = spawn(exe, closeIt ? [] : ["--minimized"], { env, stdio: "ignore" });
let target;
for (let i = 0; i < 120 && !target; i++) {
  try {
    const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
    target = list.find((x) => x.type === "page" && /tauri\.localhost/.test(x.url));
  } catch {}
  if (!target) await sleep(500);
}
if (!target) throw new Error("no page");
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((ok, bad) => { ws.onopen = ok; ws.onerror = bad; });
let id = 0;
const waiting = new Map();
ws.onmessage = (m) => { const x = JSON.parse(m.data); if (waiting.has(x.id)) { waiting.get(x.id)(x); waiting.delete(x.id); } };
const ev = (expression) => new Promise((ok) => { const i = ++id; waiting.set(i, (r) => ok(r.result?.result?.value)); ws.send(JSON.stringify({ id: i, method: "Runtime.evaluate", params: { expression, returnByValue: true } })); });
if (closeIt) {
  await sleep(5000);
  console.log("before close", await ev("document.visibilityState"));
  try {
    console.log(execFileSync("taskkill", ["/PID", String(child.pid)], { encoding: "utf8" }).trim());
  } catch (e) {
    console.log("taskkill:", String(e.stdout || e.message).trim());
  }
  await sleep(2000);
  console.log("still running:", child.exitCode === null);
}
await ev("window.__probe = { n: 0, t0: Date.now() }; setInterval(() => window.__probe.n++, 1000); 1");
const t0 = Date.now();
while (Date.now() - t0 < minutes * 60_000) {
  await sleep(30_000);
  const s = await ev("JSON.stringify({ vis: document.visibilityState, hidden: document.hidden, ticks: window.__probe.n, secs: Math.round((Date.now() - window.__probe.t0) / 1000) })");
  console.log(new Date().toISOString(), s);
}
ws.close();
spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
await sleep(2000);
deleteUnder(LAB_PREFIX);
const created = ownSettingsCreated();
if (created === null) console.log("the owner's settings were not checked (cmdkey couldn't list)");
else if (created.length) console.log(`deleted what this run's build stored in the owner's settings: ${created.join(", ")}`);
