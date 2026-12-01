// Tests of src-tauri/src/desktop.js (what the desktop adds to the page): the real script, run in a vm context with a
// small fake DOM. `npm run test:js`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import vm from "node:vm";

const SCRIPT = readFileSync(resolve(import.meta.dirname, "../../src-tauri/src/desktop.js"), "utf8");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---- a fake DOM: elements with children, text, buttons that click ----
class El {
  constructor(tag, text = "", onclick = null) {
    this.tag = tag;
    this.own = text;
    this.children = [];
    this.parentElement = null;
    this.onclick = onclick;
  }
  add(...kids) {
    for (const k of kids) {
      k.parentElement = this;
      this.children.push(k);
    }
    return this;
  }
  get textContent() {
    return this.own + this.children.map((c) => c.textContent).join(" ");
  }
  querySelectorAll(tag) {
    const out = [];
    const walk = (e) => e.children.forEach((c) => (c.tag === tag && out.push(c), walk(c)));
    walk(this);
    return out;
  }
  click() {
    this.onclick?.();
  }
}

// the SPA's ReminderToast: <div><div><span/><p><b>title</b>message</p></div><div>buttons</div></div>
function popup(title, message, labels, pressed) {
  const buttons = new El("div").add(...labels.map((l) => new El("button", l, () => pressed.push(l))));
  return new El("div").add(new El("div").add(new El("span", "☕"), new El("p").add(new El("b", title), new El("span", message))), buttons);
}

function page({ stored = {} } = {}) {
  const body = new El("body");
  const storage = new Map(Object.entries(stored));
  const invoked = [];
  const events = new EventTarget();
  const ctx = {
    console, setTimeout, clearTimeout, Promise, Date, Map, Event, EventTarget,
    MouseEvent: class MouseEvent extends Event {},
    document: { querySelectorAll: (t) => body.querySelectorAll(t) },
    localStorage: { getItem: (k) => (storage.has(k) ? storage.get(k) : null), setItem: (k, v) => storage.set(k, String(v)) },
    // (copied out of the vm's realm, so deepEqual compares plain values)
    __TAURI_INTERNALS__: { invoke: async (cmd, args) => invoked.push(JSON.parse(JSON.stringify({ cmd, args }))) },
    addEventListener: events.addEventListener.bind(events),
    dispatchEvent: events.dispatchEvent.bind(events),
  };
  ctx.window = ctx;
  vm.createContext(ctx);
  vm.runInContext(SCRIPT, ctx);
  return { ctx, body, storage, invoked };
}

test("the vault's idle lock is 'never' on a computer, unless a choice was made", () => {
  assert.equal(page().storage.get("ols.vault.lockAfter"), "never");
  assert.equal(page({ stored: { "ols.vault.lockAfter": "10" } }).storage.get("ols.vault.lockAfter"), "10");
});

test("input from this computer is a mousemove on the window (what the SPA's activity hears), nothing else", () => {
  const { ctx } = page();
  const heard = [];
  for (const t of ["mousemove", "pointermove", "pointerdown", "keydown", "wheel"]) ctx.addEventListener(t, (e) => heard.push(e.type));
  ctx.__olsInput();
  assert.deepEqual(heard, ["mousemove"]);
});

test("notifications are allowed only once the person allowed them in the SPA, and that is kept", async () => {
  const p = page();
  assert.equal(p.ctx.Notification.permission, "default");
  new p.ctx.Notification("Before", { body: "asked" });
  await sleep(50);
  assert.equal(p.invoked.length, 0, "a toast before the person allowed notifications");
  assert.equal(await p.ctx.Notification.requestPermission(), "granted");
  assert.equal(p.ctx.Notification.permission, "granted");
  assert.equal(page({ stored: Object.fromEntries(p.storage) }).ctx.Notification.permission, "granted", "kept for the next start");
});

test("a reminder's toast has the page pop-up's buttons, and its presses press them", async () => {
  const p = page({ stored: { "ols.desktop.notifications": "granted" } });
  const pressed = [];
  // ReminderHost: notify first, the pop-up renders just after
  const n = new p.ctx.Notification("Time for a break", { body: "You've been on screens for 50 min.", tag: "2026-12-01@screen:1" });
  setTimeout(() => p.body.add(popup("Time for a break", "You've been on screens for 50 min.", ["Done", "Snooze 10 min", "Skip"], pressed)), 120);
  await sleep(400);
  assert.equal(p.invoked.length, 1);
  assert.deepEqual(p.invoked[0], {
    cmd: "reminder_toast",
    args: { toast: { id: n.id, title: "Time for a break", body: "You've been on screens for 50 min.", buttons: ["Done", "Snooze 10 min", "Skip"] } },
  });
  // the toast's Done presses the pop-up's Done: the SPA's own act("done") runs, as for a click in the window
  assert.equal(p.ctx.__olsToastAction(n.id, "Done"), true);
  assert.deepEqual(pressed, ["Done"]);
  // answered: a second press reaches nothing
  assert.equal(p.ctx.__olsToastAction(n.id, "Skip"), false);
  assert.deepEqual(pressed, ["Done"]);
});

test("Snooze 10 min and Skip reach the pop-up too, and a reminder with no Done has none on its toast", async () => {
  for (const label of ["Snooze 10 min", "Skip"]) {
    const p = page({ stored: { "ols.desktop.notifications": "granted" } });
    const pressed = [];
    p.body.add(popup("Stretch", "Stand up for a minute.", ["Snooze 10 min", "Skip"], pressed));
    const n = new p.ctx.Notification("Stretch", { body: "Stand up for a minute." });
    await sleep(100);
    assert.deepEqual(p.invoked[0].args.toast.buttons, ["Snooze 10 min", "Skip"]);
    assert.equal(p.ctx.__olsToastAction(n.id, label), true);
    assert.deepEqual(pressed, [label]);
  }
});

test("a click on the toast itself is the notification's click; an unknown toast is nothing", async () => {
  const p = page({ stored: { "ols.desktop.notifications": "granted" } });
  p.body.add(popup("Stretch", "Stand up.", ["Skip"], []));
  const n = new p.ctx.Notification("Stretch", { body: "Stand up." });
  let clicked = 0;
  n.onclick = () => clicked++;
  await sleep(100);
  assert.equal(p.ctx.__olsToastAction(n.id, "open"), true);
  assert.equal(clicked, 1);
  assert.equal(p.ctx.__olsToastAction(999, "Done"), false);
});

test("a notification with no reminder pop-up (Focus's timer) is a plain toast", async () => {
  const p = page({ stored: { "ols.desktop.notifications": "granted" } });
  new p.ctx.Notification("Focus is over", { body: "Take five.", tag: "ols-focus" });
  await sleep(2300);
  assert.deepEqual(p.invoked[0].args.toast.buttons, []);
});
