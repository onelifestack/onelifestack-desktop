// Account check on Windows (review fix 1, the wasm CSP): starts the built app with a scratch webview profile, creates a
// throwaway account on the configured server in the real window and goes through the device vault's set-up (sql.js,
// WebAssembly) past the recovery code check. Pictures of each step land in lab/shots/ (the page's own, never the screen).
// Usage: node lab/accountcheck.mjs [path\to\OneLifeStack.exe] [--may-own]   (default target/release/onelifestack-desktop.exe)
// It stops at a server that has no owner yet, unless --may-own says the throwaway account may become the owner.
// The account is desktop-check+<time>@example.com with a fresh random password that is never printed or kept.
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdirSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { join, resolve } from "node:path";
import { LAB_ENV, LAB_PREFIX, deleteUnder, guardOwnSettings } from "./creds.mjs";

const root = resolve(import.meta.dirname, "..");
const exe = resolve(process.argv.slice(2).find((a) => !a.startsWith("--")) ?? join(root, "target/release/onelifestack-desktop.exe"));
const port = 9334;
const scratch = join(root, ".desk/accountcheck");
const shots = join(root, "lab/shots");
const email = `desktop-check+${Date.now()}@example.com`;
const password = `Dc-${randomBytes(18).toString("base64url")}!9`;
const results = [];
const consoleLines = [];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function record(name, ok, detail = "") {
  results.push({ name, ok, detail });
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` - ${detail}` : ""}`);
}

function launch() {
  const env = {
    ...process.env,
    // a debug build keeps its Credential Manager targets under the lab's prefix (issue #19)
    ...LAB_ENV,
    WEBVIEW2_USER_DATA_FOLDER: join(scratch, "webview"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  };
  return spawn(exe, [], { env, stdio: "ignore" });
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
    else if (msg.method === "Runtime.exceptionThrown") consoleLines.push(`error: ${msg.params.exceptionDetails.exception?.description ?? msg.params.exceptionDetails.text}`);
    else if (msg.method === "Log.entryAdded") consoleLines.push(`${msg.params.entry.level}: ${msg.params.entry.text}`);
  };
  const send = (method, params = {}) => new Promise((ok) => { const i = ++id; waiting.set(i, ok); ws.send(JSON.stringify({ id: i, method, params })); });
  await send("Runtime.enable");
  await send("Log.enable");
  return { send, close: () => ws.close() };
}

async function evaluate(cdp, expression) {
  const r = await cdp.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.result?.exceptionDetails) throw new Error(r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails.text);
  return r.result?.result?.value;
}

const page = (cdp) => evaluate(cdp, "JSON.stringify({ path: location.pathname, text: document.body ? document.body.innerText : '' })").then((s) => JSON.parse(s));

async function waitText(cdp, text, timeoutMs = 60000) {
  const end = Date.now() + timeoutMs;
  let v;
  while (Date.now() < end) {
    v = await page(cdp);
    if (v.text.includes(text)) return v;
    await sleep(400);
  }
  throw new Error(`waited for "${text}"; page ${v?.path}: ${v?.text.slice(0, 400).replace(/\s+/g, " ")}`);
}

// a click on the button or link whose own text is exactly `label`
async function click(cdp, label) {
  const ok = await evaluate(cdp, `(() => {
    const el = [...document.querySelectorAll("button, a")].find((b) => b.innerText.trim() === ${JSON.stringify(label)} && !b.disabled);
    if (!el) return false;
    el.click();
    return true;
  })()`);
  if (!ok) throw new Error(`no "${label}" to click`);
}

// types into the input labelled `label` the way React notices (the native setter, then an input event)
async function fill(cdp, label, value) {
  const ok = await evaluate(cdp, `(() => {
    const l = [...document.querySelectorAll("label")].find((x) => x.innerText.trim().startsWith(${JSON.stringify(label)}));
    const input = l && (l.htmlFor ? document.getElementById(l.htmlFor) : l.querySelector("input"));
    if (!input) return false;
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    set.call(input, ${JSON.stringify(value)});
    input.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  })()`);
  if (!ok) throw new Error(`no field "${label}"`);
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

if (!existsSync(exe)) { console.error(`no app at ${exe}: build it first`); process.exit(2); }
rmSync(scratch, { recursive: true, force: true });
mkdirSync(scratch, { recursive: true });
mkdirSync(shots, { recursive: true });
deleteUnder(LAB_PREFIX);
const ownSettingsCreated = guardOwnSettings();

let app;
let cdp;
try {
  app = launch();
  cdp = await connect((await pageTarget()).webSocketDebuggerUrl);
  await waitText(cdp, "Your time, across your devices.");
  record("Welcome", true, (await page(cdp)).path);
  await click(cdp, "Create account");
  await waitText(cdp, "Password");
  // a server with no owner yet would make this throwaway account its owner (it happened to the homelab snapshot on
  // 2026-12-01): stop unless the person running this says so
  if ((await page(cdp)).text.includes("You'll be the owner of this server") && !process.argv.includes("--may-own")) {
    throw new Error("this server has no owner yet: the throwaway account would become its owner (pass --may-own to allow)");
  }
  record("register form", true, `${(await page(cdp)).path} ${await shot(cdp, "account-1-register.png")}`);
  await fill(cdp, "Your name", "Desktop Check");
  await fill(cdp, "Email address", email);
  await fill(cdp, "Password", password);
  await click(cdp, "Create account");
  record("account created", true, email);

  // the device vault's set-up: sql.js is WebAssembly, so this is where a CSP without 'wasm-unsafe-eval' stops
  const intro = await waitText(cdp, "Continue", 90000);
  record("vault set-up intro", true, `${intro.path} ${intro.text.split("\n").find((l) => /Step|what/i.test(l)) ?? ""} ${await shot(cdp, "account-2-intro.png")}`);
  for (const l of ["Continue", "Show my recovery code", "Make my recovery code"]) if (await evaluate(cdp, `[...document.querySelectorAll("button")].some((b) => b.innerText.trim() === ${JSON.stringify(l)})`)) { await click(cdp, l); break; }
  await waitText(cdp, "I've kept it safe", 60000);
  // the recovery code (onelifestack-app #769): 7 groups of 4 letters and numbers
  const code = await evaluate(cdp, `[...document.querySelectorAll('[aria-label="Recovery code"] span')].map((s) => s.innerText.trim()).join("-")`);
  record("a recovery code shown (7 groups of 4)", /^([0-9A-Z]{4}-){6}[0-9A-Z]{4}$/.test(code), `${await shot(cdp, "account-3-code.png")}`);
  await click(cdp, "I've kept it safe");
  await waitText(cdp, "The last group of your code");
  await fill(cdp, "The last group of your code", code.slice(-4));
  await shot(cdp, "account-4-check.png");
  await click(cdp, "Continue");
  // past the check: the next screen is the passkey offer (where WebView2 offers one) or the next onboarding step
  const end = Date.now() + 60000;
  let after;
  while (Date.now() < end) {
    after = await page(cdp);
    if (!after.text.includes("The last group of your code")) break;
    await sleep(400);
  }
  const past = !!after && !after.text.includes("The last group of your code");
  record("past the recovery code check", past, `${after?.path} "${after?.text.split("\n").filter(Boolean).slice(0, 3).join(" | ")}" ${await shot(cdp, "account-5-after.png")}`);
} catch (e) {
  record("journey", false, e.message);
  if (cdp) await shot(cdp, "account-fail.png").catch(() => {});
} finally {
  cdp?.close();
  if (app) await stop(app);
  await sleep(2000);
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 1000 });
  deleteUnder(LAB_PREFIX);
  const created = ownSettingsCreated();
  if (created === null) console.log("the owner's settings were not checked (cmdkey couldn't list)");
  else if (created.length) console.log(`deleted what this run's build stored in the owner's settings: ${created.join(", ")}`);
}

const problems = consoleLines.filter((l) => /^(error|warning)/i.test(l) || /Content Security Policy|WebAssembly/i.test(l));
console.log(problems.length ? `console (${problems.length}):\n  ${problems.slice(0, 30).join("\n  ")}` : "console: no errors or warnings");
const failed = results.filter((r) => !r.ok).length;
console.log(`${failed ? "FAIL" : "PASS"} account check: ${results.length - failed}/${results.length}`);
process.exit(failed ? 1 : 0);
