// Tests of src-tauri/src/desktop.js (what the desktop adds to the page): the real script, run in a vm context with a
// small fake DOM. `npm run test:js`.
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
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
    this.style = {};
    this.attrs = {};
    this.listeners = [];
  }
  add(...kids) {
    for (const k of kids) {
      k.parentElement = this;
      this.children.push(k);
    }
    return this;
  }
  append(...kids) {
    return this.add(...kids);
  }
  appendChild(k) {
    this.add(k);
    return k;
  }
  setAttribute(name, value) {
    this.attrs[name] = String(value);
    if (name === "role") this.role = String(value);
  }
  addEventListener(type, fn) {
    if (type === "click") this.listeners.push(fn);
  }
  focus() {
    El.focused = this;
  }
  get textContent() {
    return this.own + this.children.map((c) => c.textContent).join(" ");
  }
  set textContent(v) {
    this.own = String(v);
    this.children = [];
  }
  querySelectorAll(tag) {
    const out = [];
    const walk = (e) => e.children.forEach((c) => (c.tag === tag && out.push(c), walk(c)));
    walk(this);
    return out;
  }
  click() {
    this.onclick?.();
    for (const fn of this.listeners) fn();
  }
  getAttribute(name) {
    return name === "role" ? (this.role ?? null) : null;
  }
  remove() {
    if (!this.parentElement) return;
    this.parentElement.children = this.parentElement.children.filter((c) => c !== this);
    this.parentElement = null;
  }
  contains(el) {
    for (let e = el; e; e = e.parentElement) if (e === this) return true;
    return false;
  }
}

// the SPA's ReminderToast: <div><div><span/><p><b>title</b>message</p></div><div>buttons</div></div>
function popup(title, message, labels, pressed) {
  const buttons = new El("div").add(...labels.map((l) => new El("button", l, () => pressed.push(l))));
  return new El("div").add(new El("div").add(new El("span", "☕"), new El("p").add(new El("b", title), new El("span", message))), buttons);
}

// `answer(cmd, args)`: what a command answers (a value, or a thrown error rejects); by default every call resolves
function page({ stored = {}, path = "/", answer = async () => undefined, dark = false } = {}) {
  const body = new El("body");
  const storage = new Map(Object.entries(stored));
  const invoked = [];
  const events = new EventTarget();
  const moves = []; // location.replace and history.back
  const location = { pathname: path, replace: (u) => moves.push(["replace", u]) };
  const history = {
    pushState: (_s, _t, u) => (location.pathname = String(u)),
    replaceState: (_s, _t, u) => (location.pathname = String(u)),
    back: () => moves.push(["back"]),
  };
  const ctx = {
    console, setTimeout, clearTimeout, setInterval, clearInterval, Promise, Date, Map, Event, EventTarget, Uint32Array, String,
    crypto: globalThis.crypto,
    MouseEvent: class MouseEvent extends Event {},
    CustomEvent: class CustomEvent extends Event {
      constructor(type, init) {
        super(type);
        this.detail = init?.detail;
      }
    },
    document: {
      querySelectorAll: (t) => body.querySelectorAll(t),
      contains: (el) => body.contains(el),
      createElement: (t) => new El(t),
      body,
      readyState: "complete",
      addEventListener: () => {},
    },
    location,
    history,
    localStorage: { getItem: (k) => (storage.has(k) ? storage.get(k) : null), setItem: (k, v) => storage.set(k, String(v)) },
    // (copied out of the vm's realm, so deepEqual compares plain values)
    __TAURI_INTERNALS__: {
      invoke: async (cmd, args) => {
        invoked.push(JSON.parse(JSON.stringify({ cmd, args })));
        return answer(cmd, args);
      },
    },
    matchMedia: () => ({ matches: dark }),
    addEventListener: events.addEventListener.bind(events),
    dispatchEvent: events.dispatchEvent.bind(events),
  };
  ctx.window = ctx;
  vm.createContext(ctx);
  vm.runInContext(SCRIPT, ctx);
  const page = { ctx, body, storage, invoked, moves, location };
  // the page closes: its timers stop (a test's leftover interval would keep node running)
  page.close = () => ctx.__olsStop && ctx.__olsStop();
  pages.push(page);
  return page;
}
const pages = [];
after(() => pages.forEach((p) => p.close()));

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

test("presence: the SPA's own activity goes idle 2 minutes after this computer's last input", async () => {
  // the pinned SPA's platform/activity.ts itself (fetch-spa puts it in .cache; Node strips its types), fed the way
  // runtime.ts feeds it (a window mousemove is input), with the input desktop.js passes on from the tracker's readings
  const spa = resolve(import.meta.dirname, "../../.cache/onelifestack-app/apps/web/src/platform/activity.ts");
  assert.ok(existsSync(spa), "the SPA's source isn't there: npm run fetch-spa:ps first");
  const { createActivity, IN_USE_MS } = await import(pathToFileURL(spa).href);
  assert.equal(IN_USE_MS, 120_000);
  let now = 1_796_083_200_000;
  const { ctx } = page();
  // the window is hidden in the tray: the page still reads "visible" there (lab/probe-hidden.mjs)
  const activity = createActivity(() => now, true);
  ctx.addEventListener("mousemove", () => activity.input());
  const t0 = now;
  // input for a minute: the tracker reads it every 5 s and the page hears it (presence.rs, desktop.js)
  for (; now <= t0 + 60_000; now += 5_000) ctx.__olsInput();
  const last = now - 5_000;
  // then nothing: nothing more is passed on
  now = last + 119_000;
  assert.equal(activity.state().inUse, true, "in use within 2 minutes of the last input");
  now = last + 121_000;
  assert.equal(activity.state().inUse, false, "idle 2 minutes after the last input");
  assert.equal(activity.state().lastInputAt, last);
});

test("the shell has its own permission: a reminder's toast fires though notifications were never allowed in the SPA", async () => {
  // PR #10 follow-up 7: the SPA's ReminderHost only notifies when Notification.permission is "granted"; on a computer
  // Windows' own notification settings (Settings > System > Notifications) decide, so the page is told "granted"
  const p = page();
  assert.equal(p.ctx.Notification.permission, "granted");
  assert.equal(await p.ctx.Notification.requestPermission(), "granted");
  p.body.add(popup("Stretch", "Stand up.", ["Done", "Skip"], []));
  new p.ctx.Notification("Stretch", { body: "Stand up." });
  await sleep(100);
  assert.equal(p.invoked.length, 1, "no toast with notifications never allowed in the SPA");
});

test("a reminder's toast has the page pop-up's buttons, and its presses press them", async () => {
  const p = page();
  const pressed = [];
  // ReminderHost: notify first, the pop-up renders just after
  const n = new p.ctx.Notification("Time for a break", { body: "You've been on screens for 50 min.", tag: "2026-12-01@screen:1" });
  setTimeout(() => p.body.add(popup("Time for a break", "You've been on screens for 50 min.", ["Done", "Snooze 10 min", "Skip"], pressed)), 120);
  await sleep(400);
  assert.equal(p.invoked.length, 1);
  // a reminder's toast shows its title and message (PR #18, which replaced PR #10 follow-up 3's generic words)
  assert.deepEqual(p.invoked[0], {
    cmd: "reminder_toast",
    args: { toast: { id: n.id, buttons: ["Done", "Snooze 10 min", "Skip"], title: "Time for a break", body: "You've been on screens for 50 min." } },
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
    const p = page();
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
  const p = page();
  p.body.add(popup("Stretch", "Stand up.", ["Skip"], []));
  const n = new p.ctx.Notification("Stretch", { body: "Stand up." });
  let clicked = 0;
  n.onclick = () => clicked++;
  await sleep(100);
  assert.equal(p.ctx.__olsToastAction(n.id, "open"), true);
  assert.equal(clicked, 1);
  assert.equal(p.ctx.__olsToastAction(999, "Done"), false);
});

test("toast ids don't repeat across page loads, so an old toast can't press a new reminder", async () => {
  const pressed = [];
  const first = page();
  first.body.add(popup("Stretch", "Stand up.", ["Done", "Skip"], []));
  const old = new first.ctx.Notification("Stretch", { body: "Stand up." });
  // the page loads again (a reload): a new reminder, its pop-up
  const second = page();
  second.body.add(popup("Water", "Have a glass.", ["Done", "Skip"], pressed));
  const now = new second.ctx.Notification("Water", { body: "Have a glass." });
  assert.notEqual(old.id, now.id);
  await sleep(100);
  // the old toast's Done (its id) reaches nothing on the new page
  assert.equal(second.ctx.__olsToastAction(old.id, "Done"), false);
  assert.deepEqual(pressed, []);
});

test("a stale toast never answers a new reminder, and a pop-up answered in the window takes its toast away", async () => {
  // PR #10 follow-up 1: the toast presses only the very pop-up it was shown for
  const p = page();
  const first = [];
  const second = [];
  const old = popup("Stretch", "Stand up.", ["Done", "Skip"], first);
  p.body.add(old);
  const n1 = new p.ctx.Notification("Stretch", { body: "Stand up." });
  await sleep(100);
  // answered in the window: the pop-up goes; its toast is taken away (screen and Action Center)
  old.remove();
  await sleep(1300);
  assert.deepEqual(p.invoked.at(-1), { cmd: "reminder_toast", args: { toast: { id: n1.id, gone: true } } });
  // the same reminder comes again (the same words), with a new pop-up and its own toast
  p.body.add(popup("Stretch", "Stand up.", ["Done", "Skip"], second));
  const n2 = new p.ctx.Notification("Stretch", { body: "Stand up." });
  await sleep(100);
  // the old toast's Done (still on screen somewhere) reaches nothing
  assert.equal(p.ctx.__olsToastAction(n1.id, "Done"), false);
  assert.deepEqual(second, []);
  assert.equal(p.ctx.__olsToastAction(n2.id, "Skip"), true);
  assert.deepEqual(second, ["Skip"]);
  assert.deepEqual(first, []);
});

// the SPA's act() failing: ReminderToast shows "Couldn't save, try again" (role="alert") and the pop-up stays
function failed(el) {
  const alert = new El("p", "Couldn't save, try again");
  alert.role = "alert";
  el.add(alert);
}

test("a press the page couldn't record shows the toast again; one it recorded doesn't", async () => {
  // PR #10 follow-up 2: the SPA's act() failed (offline): its pop-up stays with its alert, so the toast is back
  const p = page();
  const pressed = [];
  p.body.add(popup("Stretch", "Stand up.", ["Done", "Skip"], pressed));
  const n = new p.ctx.Notification("Stretch", { body: "Stand up." });
  await sleep(100);
  assert.equal(p.invoked.length, 1);
  p.body.children[0].querySelectorAll("button")[0].onclick = () => (pressed.push("Done"), failed(p.body.children[0]));
  assert.equal(p.ctx.__olsToastAction(n.id, "Done"), true);
  await sleep(600);
  assert.deepEqual(p.invoked.at(-1), { cmd: "reminder_toast", args: { toast: { id: n.id, buttons: ["Done", "Skip"], title: "Stretch", body: "Stand up." } } });
  // pressed again on the shown-again toast: recorded this time (the pop-up goes with the click)
  const el = p.body.children[0];
  el.querySelectorAll("button")[1].onclick = () => (pressed.push("Skip"), el.remove());
  const before = p.invoked.length;
  assert.equal(p.ctx.__olsToastAction(n.id, "Skip"), true);
  await sleep(1300);
  assert.deepEqual(pressed, ["Done", "Skip"]);
  assert.equal(p.invoked.length, before, "a recorded press: no toast again (the press already took it away)");
  assert.equal(p.ctx.__olsToastAction(n.id, "Done"), false, "answered: nothing more");
});

test("a slow act(): the toast stays away and a second press is ignored until it settles", async () => {
  // PR #14 review 6: act() taking over 1 s used to bring the toast back while it ran, and a second press recorded the
  // answer twice. Now: shown again only once act() has settled and failed; nothing while it runs
  const p = page();
  const pressed = [];
  p.body.add(popup("Stretch", "Stand up.", ["Done", "Skip"], pressed));
  const n = new p.ctx.Notification("Stretch", { body: "Stand up." });
  await sleep(100);
  const el = p.body.children[0];
  let finish;
  // act() in flight: the pop-up stays, no alert yet
  el.querySelectorAll("button")[0].onclick = () => {
    pressed.push("Done");
    finish = (ok) => (ok ? el.remove() : failed(el));
  };
  const before = p.invoked.length;
  assert.equal(p.ctx.__olsToastAction(n.id, "Done"), true);
  await sleep(2500);
  assert.equal(p.invoked.length, before, "the toast came back while act() was still running");
  assert.equal(p.ctx.__olsToastAction(n.id, "Done"), false, "a second press while the first is in flight");
  assert.deepEqual(pressed, ["Done"]);
  // it settles and failed: the toast is back, and a press now goes through once
  finish(false);
  await sleep(600);
  assert.deepEqual(p.invoked.at(-1), { cmd: "reminder_toast", args: { toast: { id: n.id, buttons: ["Done", "Skip"], title: "Stretch", body: "Stand up." } } });
  el.querySelectorAll("button")[0].onclick = () => (pressed.push("Done"), el.remove());
  assert.equal(p.ctx.__olsToastAction(n.id, "Done"), true);
  await sleep(600);
  assert.deepEqual(pressed, ["Done", "Done"], "one press per act()");
  // a slow act() that succeeds: never shown again
  const q = page();
  const qp = [];
  q.body.add(popup("Water", "Have a glass.", ["Done"], qp));
  const m = new q.ctx.Notification("Water", { body: "Have a glass." });
  await sleep(100);
  const qel = q.body.children[0];
  qel.querySelectorAll("button")[0].onclick = () => (qp.push("Done"), setTimeout(() => qel.remove(), 1800));
  const qBefore = q.invoked.length;
  assert.equal(q.ctx.__olsToastAction(m.id, "Done"), true);
  await sleep(2500);
  assert.equal(q.invoked.length, qBefore);
  assert.equal(q.ctx.__olsToastAction(m.id, "Done"), false);
});

test("two reminders with the same words: each toast presses its own pop-up", async () => {
  const p = page();
  const a = [];
  const b = [];
  p.body.add(popup("Water", "Have a glass.", ["Done"], a));
  const na = new p.ctx.Notification("Water", { body: "Have a glass." });
  await sleep(100);
  p.body.add(popup("Water", "Have a glass.", ["Done"], b));
  const nb = new p.ctx.Notification("Water", { body: "Have a glass." });
  await sleep(100);
  assert.equal(p.ctx.__olsToastAction(nb.id, "Done"), true);
  assert.deepEqual([a, b], [[], ["Done"]]);
  assert.equal(p.ctx.__olsToastAction(na.id, "Done"), true);
  assert.deepEqual([a, b], [["Done"], ["Done"]]);
});

test("a notification with no reminder pop-up (Focus's timer) is a plain toast", async () => {
  const p = page();
  new p.ctx.Notification("Focus is over", { body: "Take five.", tag: "ols-focus" });
  await sleep(2300);
  assert.deepEqual(p.invoked[0].args.toast.buttons, []);
});

// ---- signing in once through the browser (plan p1c) ----

const panelOf = (p) => p.body.children.find((c) => c.id === "ols-sign-in");
const buttonsOf = (el) => el.querySelectorAll("button");
const labelOf = (b) => b.textContent;

test("the page's sign-in and sign-up routes show 'Sign in with your browser'; other pages don't", async () => {
  for (const path of ["/login", "/register", "/login/"]) {
    const p = page({ path });
    const panel = panelOf(p);
    assert.ok(panel, path);
    assert.match(panel.textContent, /Sign in with your OneLifeStack account/);
    assert.ok(
      panel.textContent.includes(
        "Use the same account as on your phone and the web. You sign in once, in your browser, and this computer stays signed in, also after updates. No account yet? You can create one there.",
      ),
    );
    assert.deepEqual(buttonsOf(panel).map(labelOf), ["Sign in with your browser", "Back"]);
    assert.ok(panel.textContent.includes("we keep your screen time and reminders for 13 months"), path);
    assert.ok(panel.textContent.includes("only once sync is on, on both devices"), path);
    assert.equal(p.ctx.__olsSignInPanel().step, "ready");
  }
  for (const path of ["/", "/welcome", "/pair", "/settings"]) assert.equal(panelOf(page({ path })), undefined, path);
});

test("Sign in with your browser asks Rust, and a sign-in that finished starts the page again signed in", async () => {
  let finish;
  const p = page({ path: "/login", answer: (cmd) => (cmd === "account_sign_in" ? new Promise((r) => (finish = r)) : undefined) });
  buttonsOf(panelOf(p))[0].click();
  assert.deepEqual(p.invoked, [{ cmd: "account_sign_in", args: {} }]);
  assert.match(panelOf(p).textContent, /Finish signing in in your browser/);
  assert.ok(panelOf(p).textContent.includes("Your browser opened the sign-in page. Come back here once you're done."));
  assert.equal(p.moves.length, 0);
  finish({ signedIn: true, email: "a@b.c" });
  await sleep(10);
  assert.deepEqual(p.moves, [["replace", "/"]]);
});

test("a sign-in that didn't finish says so, with Try again (the tab closed, 5 minutes, cancelled)", async () => {
  for (const [why, words] of [
    ["timed_out", /didn't come back within 5 minutes/],
    ["denied", /cancelled in the browser/],
    ["refused", /went wrong/],
    ["anything else", /went wrong/],
  ]) {
    let n = 0;
    const p = page({ path: "/login", answer: () => (n++ === 0 ? Promise.reject(why) : Promise.resolve({ signedIn: true })) });
    buttonsOf(panelOf(p))[0].click();
    await sleep(10);
    const panel = panelOf(p);
    assert.match(panel.textContent, /Sign-in didn't finish/, why);
    assert.match(panel.textContent, words, why);
    assert.deepEqual(buttonsOf(panel).map(labelOf), ["Try again", "Back"]);
    assert.equal(p.moves.length, 0, "a failed sign-in moved the page");
    // Try again: a new sign-in, and this one finishes
    buttonsOf(panel)[0].click();
    await sleep(10);
    assert.equal(p.invoked.filter((c) => c.cmd === "account_sign_in").length, 2);
    assert.deepEqual(p.moves, [["replace", "/"]]);
  }
});

test("pressing again while waiting: only the latest press's answer counts", async () => {
  const answers = [];
  const p = page({ path: "/login", answer: () => new Promise((res, rej) => answers.push({ res, rej })) });
  buttonsOf(panelOf(p))[0].click();
  // "Open the browser again" (Rust closes the first one's port: a newer sign-in)
  buttonsOf(panelOf(p))[0].click();
  answers[0].rej("refused");
  await sleep(10);
  assert.match(panelOf(p).textContent, /Finish signing in/, "the superseded press's failure showed");
  answers[1].res({ signedIn: true });
  await sleep(10);
  assert.deepEqual(p.moves, [["replace", "/"]]);
});

test("the step follows the SPA's moves, and Back goes back", async () => {
  const p = page({ path: "/" });
  assert.equal(panelOf(p), undefined);
  p.ctx.history.pushState(null, "", "/login");
  await sleep(0);
  assert.ok(panelOf(p));
  buttonsOf(panelOf(p))[1].click();
  assert.deepEqual(p.moves, [["back"]]);
  p.ctx.history.replaceState(null, "", "/welcome");
  await sleep(0);
  assert.equal(panelOf(p), undefined);
});

test("signed in from elsewhere this run (olsaccount): the sign-in page starts again signed in", () => {
  const p = page({ path: "/login" });
  p.ctx.dispatchEvent(new p.ctx.CustomEvent("olsaccount", { detail: { signedIn: false } }));
  assert.equal(p.moves.length, 0);
  p.ctx.dispatchEvent(new p.ctx.CustomEvent("olsaccount", { detail: { signedIn: true } }));
  assert.deepEqual(p.moves, [["replace", "/"]]);
  // the events Rust sends are fixed text (lib.rs account_event_js)
  const lib = readFileSync(resolve(import.meta.dirname, "../../src-tauri/src/lib.rs"), "utf8");
  assert.ok(lib.includes("new CustomEvent('olsaccount', { detail: { signedIn: true } })"));
});

// ---- the offline note ----

const pillOf = (p) => p.body.children.find((c) => c.id === "ols-offline");
const network = (p, online) => p.ctx.dispatchEvent(new p.ctx.CustomEvent("olsnetwork", { detail: { online } }));

test("the offline note: not shown before any event; online:false shows it, online:true removes it", () => {
  const p = page();
  assert.equal(pillOf(p), undefined);
  assert.equal(p.ctx.__olsOffline(), false);
  network(p, false);
  const pill = pillOf(p);
  assert.ok(pill);
  assert.equal(pill.textContent, "Offline · showing what's on this computer");
  assert.equal(pill.role, "status");
  assert.equal(pill.attrs["aria-live"], "polite");
  assert.equal(pill.style.pointerEvents, "none");
  assert.equal(p.ctx.__olsOffline(), true);
  network(p, false);
  assert.equal(p.body.children.filter((c) => c.id === "ols-offline").length, 1, "a second event added a second note");
  network(p, true);
  assert.equal(pillOf(p), undefined);
  assert.equal(p.ctx.__olsOffline(), false);
});

test("the offline note comes back when the page's re-render took it away", () => {
  const p = page();
  network(p, false);
  pillOf(p).remove(); // the SPA re-rendered document.body's children
  assert.equal(p.ctx.__olsOffline(), false);
  network(p, false);
  assert.ok(pillOf(p));
  assert.equal(p.ctx.__olsOffline(), true);
});

test("the Material 3 look: light and dark palettes (the web app's tokens), Roboto, no Newsreader or Figtree", () => {
  const light = page({ path: "/login" });
  const lp = panelOf(light);
  assert.equal(lp.style.background, "#f9f9ff");
  assert.equal(lp.style.color, "#1a1b20");
  assert.match(lp.style.font, /Roboto/);
  const title = lp.querySelectorAll("h1")[0];
  assert.equal(title.style.color, "#1a1b20");
  assert.match(title.style.font, /^400 32px/);
  assert.equal(buttonsOf(lp)[0].style.background, "#1a73e8");
  assert.equal(buttonsOf(lp)[0].style.color, "#ffffff");
  // the platform's sprout on top (owner, 14 Dec 2026), then the app's clock; the example day and the three steps
  assert.equal(lp.querySelectorAll("img")[0].src, "/favicon.svg");
  assert.equal(lp.querySelectorAll("img")[1].src, "/wellbeing-icon.svg");
  assert.ok(lp.textContent.includes("OneLifeStack"));
  assert.ok(lp.textContent.includes("Your day, across screens") && lp.textContent.includes("Example"));
  assert.ok(lp.textContent.includes("How it works"));
  assert.ok(lp.textContent.includes("Turn on sync in Settings, here and on your phone"));
  // Windows in dark mode alone keeps it light (light by default); the app's own chosen theme makes it dark
  assert.equal(panelOf(page({ path: "/login", dark: true })).style.background, "#f9f9ff");
  const dark = page({ path: "/login", stored: { "ols.theme": "dark" } });
  const dp = panelOf(dark);
  assert.equal(dp.style.background, "#121318");
  assert.equal(dp.style.color, "#e3e2e9");
  assert.equal(dp.querySelectorAll("h1")[0].style.color, "#e3e2e9");
  assert.equal(buttonsOf(dp)[0].style.color, "#002e69");
  network(dark, false);
  assert.equal(pillOf(dark).style.background, "#121318");
  for (const file of ["desktop.js", "bridge.js"]) {
    const src = readFileSync(resolve(import.meta.dirname, "../../src-tauri/src", file), "utf8");
    assert.ok(!/Newsreader|Figtree|#2f6b4a|#f2f7f1/.test(src), file);
  }
});

test("the sign-in step shows words only, never what the page or Rust hands it", () => {
  // every word is set with textContent (no innerHTML anywhere in desktop.js), and the error is mapped to fixed words
  assert.ok(!SCRIPT.includes("innerHTML"));
  assert.ok(!SCRIPT.includes("insertAdjacentHTML"));
  const part = SCRIPT.split("// ---- signing in once")[1];
  // only known codes pick words (review nit: never a state's words, never the code itself)
  assert.ok(part.includes(`WORDS[["timed_out", "denied"].includes(state.why) ? state.why : "refused"]`));
  assert.ok(!part.includes("WORDS[state.why]"));
});
