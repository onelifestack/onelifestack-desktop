// Runs before the SPA's own scripts, after bridge.js (lib.rs). What the desktop app adds to the page for sync, presence
// and reminders (plan 5 phase 4); the SPA itself is unchanged.
//
// - Input from this computer. The SPA counts this device "in use" while there was input in the last 2 minutes, and it
//   hears input only in its own window. The tracker reads Windows' last input every 5 s and, when there was some since
//   the last reading, calls window.__olsInput(): a `mousemove` on the window, the one input the SPA's activity counts
//   (screentime/runtime.ts) that its vault's idle lock doesn't (vault/session.ts listens for pointermove). So presence
//   follows the whole computer, window shown or hidden in the tray.
// - The vault's idle lock. On a computer it defaults to "never" here (only when no choice was made: Settings keeps
//   working), because a locked vault stops sync, presence and reminders until someone unlocks it, and the window lives
//   on in the tray for hours. Windows' own lock screen still guards the computer.
// - Notifications. `Notification` is replaced: its permission is the shell's own (always "granted" to the page; Windows'
//   notification settings for OneLifeStack decide); a notification becomes a Windows toast (toast.rs): a reminder's with
//   its title and message, anything else with generic words. For a reminder, the toast has the buttons of the page's own
//   pop-up, and a press on the toast presses that same button on that very pop-up (window.__olsToastAction), so the SPA
//   records it and syncs it as it would a click in the window; a press it couldn't record shows the toast again, and a
//   pop-up answered in the window takes its toast away.
// - Signing in (plan p1c). This computer signs in once, through the system browser (signin.rs): over the page's own
//   sign-in and sign-up routes (/login, /register) a step of its own says so, with "Sign in with your browser"
//   (account_sign_in). Done: the page starts again at "/", signed in (the bridge puts the access token on its calls).
//   Not done (the tab closed, 5 minutes, cancelled): "Sign-in didn't finish" with Try again. The page never sees a token.
// - Offline. bridge.js sends `olsnetwork` ({ online }) after each bridged call. When the server can't be reached the page
//   opens from its local store (its own offline path); a small pill at the bottom left says "Offline · showing what's on
//   this computer" (id ols-offline, role status, clicks go through it) until a call is answered again. window.__olsOffline().
// What this script and bridge.js draw uses the web app's Classic look (light or dark by the system, Google Sans).
(() => {
  const invoke = (cmd, args) => {
    const i = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
    return i ? i(cmd, args) : Promise.reject(new Error("no shell"));
  };

  // ---- the vault's idle lock: "never" unless chosen ----
  const LOCK_AFTER = "ols.vault.lockAfter";
  try {
    if (localStorage.getItem(LOCK_AFTER) === null) localStorage.setItem(LOCK_AFTER, "never");
  } catch {
    // no storage: the SPA's default
  }

  // ---- input from this computer ----
  window.__olsInput = () => {
    window.dispatchEvent(new MouseEvent("mousemove"));
  };

  // ---- notifications ----
  const LABELS = ["Done", "Snooze 10 min", "Skip"];
  // the shell has its own permission (PR #10 follow-up 7): Windows' notification settings for OneLifeStack decide, not
  // the page's question, so a reminder still reaches the person with the window hidden even if notifications were
  // never allowed in the SPA (its ReminderHost notifies only when this says "granted")
  const readPermission = () => "granted";
  const text = (el) => String(el.textContent || "").replace(/\s+/g, " ").trim();

  const reminderButtons = (el) => [...el.querySelectorAll("button")].filter((x) => LABELS.includes(text(x)));

  // The page's pop-up for a reminder (ReminderToast): the element around a <b> holding the title that also holds the
  // message and the reminder buttons; one that no other toast stands for already (two reminders may share words).
  function popupFor(title, body) {
    const taken = new Set([...shown.values()].map((s) => s.el).filter(Boolean));
    for (const b of document.querySelectorAll("b")) {
      if (text(b) !== title) continue;
      let el = b.parentElement;
      for (let up = 0; el && up < 5; up++, el = el.parentElement) {
        if (reminderButtons(el).length && (!body || text(el).includes(body))) {
          if (!taken.has(el)) return el;
          break;
        }
      }
    }
    return null;
  }

  // toast id -> { n: the notification, el: the page's pop-up it stands for (null: a plain toast) }
  const shown = new Map();
  // ids go on from a random number on each page load: a toast still on screen from an earlier page (a reload, a
  // revoke) can never stand for a reminder of this one
  let next = (crypto.getRandomValues(new Uint32Array(1))[0] >>> 2) + 1;
  // plain toasts (no pop-up) kept for their click: the last few
  const MAX_PLAIN = 20;

  // notify() runs just before the page shows its pop-up: look for it a little while
  function waitPopup(n) {
    return new Promise((resolve) => {
      const until = Date.now() + 2000;
      const look = () => {
        const el = popupFor(n.title, n.body);
        if (el || Date.now() >= until) return resolve(el);
        setTimeout(look, 50);
      };
      look();
    });
  }

  // a pop-up that went away (answered in the window, or the page moved on): its toast goes too, from the screen and
  // Action Center (PR #10 follow-up 1), and the entry is dropped
  const gone = (id) => {
    shown.delete(id);
    invoke("reminder_toast", { toast: { id, gone: true } }).catch(() => {});
  };
  const watch = setInterval(() => {
    for (const [id, s] of shown) if (s.el && !s.pressed && !document.contains(s.el)) gone(id);
  }, 1000);
  // after a press: how often to look whether the page's act() has settled
  const SETTLED_MS = 250;
  // the SPA's pop-up says its act() failed: "Couldn't save, try again" (role="alert", ReminderToast)
  const failedShown = (el) => [...(el.children || [])].some((c) => (c.getAttribute && c.getAttribute("role") === "alert") || failedShown(c));
  // the page closes (the tests' end): its timers stop, the looks after a press too
  let stopped = false;
  window.__olsStop = () => {
    stopped = true;
    clearInterval(watch);
  };

  class DesktopNotification extends EventTarget {
    static get permission() {
      return readPermission();
    }
    // the SPA's own "Allow notifications": already allowed here (Windows' settings turn them off)
    static requestPermission(callback) {
      if (typeof callback === "function") callback("granted");
      return Promise.resolve("granted");
    }
    constructor(title, options) {
      super();
      this.title = String(title);
      this.body = String((options && options.body) || "");
      this.tag = String((options && options.tag) || "");
      this.onclick = null;
      this.onclose = null;
      this.id = ++next;
      const entry = { n: this, el: null };
      shown.set(this.id, entry);
      waitPopup(this)
        .then((el) => {
          entry.el = el;
          if (!el) {
            const plain = [...shown].filter(([, s]) => !s.el && s !== entry);
            for (const [id] of plain.slice(0, Math.max(0, plain.length - MAX_PLAIN + 1))) shown.delete(id);
          }
          // a reminder's toast shows its title and message (toast.rs; a notification that isn't one: generic words)
          const buttons = el ? reminderButtons(el).map(text) : [];
          return invoke("reminder_toast", { toast: { id: this.id, buttons, title: this.title, body: this.body } });
        })
        .catch(() => shown.delete(this.id));
    }
    close() {
      shown.delete(this.id);
    }
  }
  try {
    window.Notification = DesktopNotification;
  } catch {
    // not replaceable: no toasts
  }

  // a toast was answered: press the same button on the page's pop-up ("open": the toast itself was clicked)
  // Only ever the pop-up the toast was shown for, and only while it is on the page (PR #10 follow-up 1): a toast left
  // over from a reminder answered in the window never presses a new one with the same words.
  window.__olsToastAction = (id, label) => {
    const s = shown.get(id);
    if (!s) return false;
    if (label === "open") {
      if (typeof s.n.onclick === "function") s.n.onclick(new Event("click"));
      return true;
    }
    if (!s.el || !document.contains(s.el)) {
      if (s.el) gone(id);
      return false; // answered in the window already, or gone
    }
    const button = reminderButtons(s.el).find((b) => text(b) === label);
    if (!button || s.pressed) return false;
    // the press took the toast away (toast.rs). The SPA records the answer, then drops its pop-up; when it couldn't
    // (offline: act() failed), the pop-up stays with "Couldn't save, try again" and the press would be lost: the toast
    // is shown again (PR #10 follow-up 2). Only once act() has settled (PR #14 review 6): while it runs (a slow
    // network) the toast stays away and another press is ignored, so an answer is never recorded twice.
    s.pressed = true;
    button.click();
    const settled = () => {
      if (stopped || shown.get(id) !== s) return;
      if (!document.contains(s.el)) return shown.delete(id); // recorded: the pop-up went
      if (!failedShown(s.el)) return setTimeout(settled, SETTLED_MS); // still on its way
      s.pressed = false;
      invoke("reminder_toast", { toast: { id, buttons: reminderButtons(s.el).map(text), title: s.n.title, body: s.n.body } }).catch(() => shown.delete(id));
    };
    setTimeout(settled, SETTLED_MS);
    return true;
  };

  // ---- the Classic look for what this script draws (bridge.js has the same palette for its viewer) ----
  const FONT = 'Roboto, "Google Sans", "Segoe UI", system-ui, sans-serif';
  function palette() {
    // light unless the page's own chosen theme is dark (<html data-theme>, else the remembered ols.theme); never the OS
    let dark = false;
    try {
      const t = document.documentElement ? document.documentElement.getAttribute("data-theme") : null;
      dark = t ? t === "dark" : localStorage.getItem("ols.theme") === "dark";
    } catch (e) {}
    // the Material 3 tokens of the web app (onelifestack-app apps/web/src/styles/wellbeing-m3.css), brand blue
    return dark
      ? { bg: "#121318", text: "#e3e2e9", sub: "#c4c6d0", line: "#44474f", accent: "#adc6ff", onAccent: "#002e69",
          hero: "#2a3344", heroText: "#dae2f9", card: "#1e1f25", chip: "#121318", outline: "#8e9099", link: "#adc6ff",
          bar: "#1b1b21", platform: "#adc6ff", phone: "#ffb870", inner: "rgba(0,0,0,0.22)" }
      : { bg: "#f9f9ff", text: "#1a1b20", sub: "#44474f", line: "#c4c6d0", accent: "#1a73e8", onAccent: "#ffffff",
          hero: "#d8e2ff", heroText: "#001a41", card: "#ededf4", chip: "#f9f9ff", outline: "#74777f", link: "#0b57d0",
          bar: "#ffffff", platform: "#0b57d0", phone: "#8a4f00", inner: "rgba(255,255,255,0.65)" };
  }

  // ---- the offline note: a quiet pill while the server can't be reached ----
  const OFFLINE = "ols-offline";
  let pill = null;
  const offlineShown = () => !!(pill && document.contains(pill));
  function setOffline(offline) {
    if (!document.body) return;
    if (!offline) {
      if (pill) pill.remove();
      pill = null;
      return;
    }
    if (offlineShown()) return;
    const c = palette();
    pill = document.createElement("div");
    pill.id = OFFLINE;
    pill.setAttribute("role", "status");
    pill.setAttribute("aria-live", "polite");
    pill.textContent = "Offline · showing what's on this computer";
    // small, and never in the way: clicks go through it
    Object.assign(pill.style, {
      position: "fixed", left: "12px", bottom: "12px", zIndex: "2147483644", pointerEvents: "none", padding: "5px 12px",
      borderRadius: "999px", background: c.bg, color: c.sub, border: "1px solid " + c.line, font: "13px/1.4 " + FONT,
    });
    document.body.appendChild(pill);
  }
  // bridge.js tells after each bridged call; the page may have re-rendered body's children, so each event re-attaches
  window.addEventListener("olsnetwork", (e) => {
    if (e && e.detail && typeof e.detail.online === "boolean") setOffline(!e.detail.online);
  });
  window.__olsOffline = () => offlineShown();

  // ---- signing in once, through the browser (plan p1c) ----
  const SIGN_IN_PATHS = ["/login", "/register"];
  const PANEL = "ols-sign-in";
  const WORDS = {
    ready: {
      title: "Sign in with your OneLifeStack account",
      body: "Use the same account as on your phone and the web. You sign in once, in your browser, and this computer stays signed in, also after updates. No account yet? You can create one there.",
      button: "Sign in with your browser",
    },
    waiting: {
      title: "Finish signing in in your browser",
      body: "Your browser opened the sign-in page. Come back here once you're done.",
      button: "Open the browser again",
    },
    steps: ["Sign in once, in your browser", "Turn on sync in Settings, here and on your phone", "Your phone and this computer show up together"],
    about: "My Digital Well Being shows where your time goes on this computer. Your phone's screen time shows up here only once sync is on, on both devices. Until then each device keeps its own, and this computer shows only its own. You can turn sync on in Settings after you sign in.",
    foot: "Sync is off until you turn it on. With it on, we keep your screen time and reminders for 13 months.",
    timed_out: "Your browser didn't come back within 5 minutes.",
    denied: "Sign-in was cancelled in the browser.",
    refused: "Something went wrong on the way back from the browser.",
  };
  const onSignInPage = () => SIGN_IN_PATHS.includes(String(location.pathname || "/").replace(/\/+$/, "") || "/");
  let state = { step: "ready" }; // or { step: "waiting" }, { step: "failed", why }
  let panel = null;
  // the answer of the latest press only: a press that was superseded ("Open the browser again") changes nothing
  let presses = 0;

  function el(tag, words, style) {
    const e = document.createElement(tag);
    if (words !== undefined) e.textContent = words;
    if (style) Object.assign(e.style, style);
    return e;
  }
  function button(label, primary, onClick) {
    const c = palette();
    // M3 buttons: filled (the step's own) and outlined (Back), 40px high, label large
    const b = el("button", label, {
      border: primary ? "0" : "1px solid " + c.outline, background: primary ? c.accent : "transparent", color: primary ? c.onAccent : c.accent,
      borderRadius: "999px", height: "40px", padding: "0 24px", font: "500 14px/20px " + FONT, letterSpacing: "0.1px", cursor: "pointer",
    });
    b.type = "button";
    b.addEventListener("click", onClick);
    return b;
  }
  // an example day on the panel's right (owner, 14 Dec 2026): [this computer, phone] per hour from 8 am, in % of the
  // chart's height; drawn, never real data, and labelled "Example"
  const EXAMPLE_DAY = [[0, 10], [22, 14], [62, 6], [74, 8], [12, 30], [70, 6], [48, 10], [8, 36], [0, 52], [0, 20]];
  function insight(c) {
    const box = el("div", undefined, { background: c.hero, color: c.heroText, borderRadius: "28px", padding: "28px", display: "flex", flexDirection: "column", gap: "18px", minWidth: "0" });
    const head = el("div", undefined, { display: "flex", justifyContent: "space-between", alignItems: "center", gap: "12px" });
    head.append(el("span", "Your day, across screens", { font: "500 16px/24px " + FONT }), el("span", "Example", { font: "500 12px/16px " + FONT, background: c.inner, borderRadius: "12px", padding: "4px 10px" }));
    const total = el("div", undefined, { display: "flex", alignItems: "baseline", gap: "12px", flexWrap: "wrap" });
    total.append(el("span", "5h 20m", { font: "400 36px/44px " + FONT }), el("span", "today, phone and computer", { font: "14px/20px " + FONT }));
    const chart = el("div", undefined, { background: c.inner, borderRadius: "20px", padding: "18px 18px 10px" });
    chart.setAttribute("aria-hidden", "true");
    const cols = el("div", undefined, { display: "flex", alignItems: "flex-end", gap: "6px", height: "130px" });
    for (const [pc, phone] of EXAMPLE_DAY) {
      const col = el("div", undefined, { flex: "1", height: "100%", display: "flex", flexDirection: "column", justifyContent: "flex-end", gap: "2px" });
      if (phone) col.append(el("i", undefined, { display: "block", height: phone + "%", background: c.phone, borderRadius: "4px" }));
      if (pc) col.append(el("i", undefined, { display: "block", height: pc + "%", background: c.accent, borderRadius: "4px" }));
      cols.append(col);
    }
    const hours = el("div", undefined, { display: "flex", justifyContent: "space-between", marginTop: "8px", font: "500 12px/16px " + FONT });
    for (const h of ["8 am", "12 pm", "4 pm", "8 pm"]) hours.append(el("span", h));
    chart.append(cols, hours);
    const key = el("div", undefined, { display: "flex", gap: "20px", font: "14px/20px " + FONT });
    for (const [label, colour] of [["This computer", c.accent], ["Phone", c.phone]]) {
      const k = el("span", undefined, { display: "flex", alignItems: "center", gap: "8px" });
      k.append(el("span", undefined, { width: "10px", height: "10px", borderRadius: "50%", background: colour, flex: "none" }), el("span", label));
      key.append(k);
    }
    box.append(head, total, chart, key);
    // how it works: three numbered steps
    const how = el("div", undefined, { background: c.inner, borderRadius: "20px", padding: "16px 18px", display: "flex", flexDirection: "column", gap: "10px" });
    how.append(el("div", "How it works", { font: "500 14px/20px " + FONT, letterSpacing: "0.1px" }));
    WORDS.steps.forEach((step, i) => {
      const row = el("div", undefined, { display: "flex", alignItems: "center", gap: "12px", font: "14px/20px " + FONT });
      row.append(el("span", String(i + 1), {
        width: "28px", height: "28px", flex: "none", borderRadius: "50%", display: "flex", alignItems: "center", justifyContent: "center",
        background: c.accent, color: c.onAccent, font: "500 14px/20px " + FONT,
      }), el("span", step));
      how.append(row);
    });
    box.append(how);
    return box;
  }
  function render() {
    if (panel) panel.remove();
    const c = palette();
    const wrap = el("div", undefined, {
      position: "fixed", inset: "0", zIndex: "2147483645", overflowY: "auto", display: "flex", flexDirection: "column",
      background: c.bg, color: c.text, font: "16px/24px " + FONT, boxSizing: "border-box",
    });
    wrap.id = PANEL;
    wrap.setAttribute("role", "dialog");
    wrap.setAttribute("aria-modal", "true");
    wrap.setAttribute("aria-labelledby", PANEL + "-title");
    // the platform's top bar (owner, 14 Dec 2026): the OneLifeStack sprout and name, in the platform blue
    const top = el("div", undefined, { height: "56px", flex: "none", display: "flex", alignItems: "center", gap: "12px", padding: "0 24px", background: c.bar, borderBottom: "1px solid " + c.line });
    const sprout = el("img", undefined, { width: "32px", height: "32px", flex: "none" });
    sprout.src = "/favicon.svg";
    sprout.alt = "";
    top.append(sprout, el("span", "OneLifeStack", { font: "500 18px/24px " + FONT, color: c.platform, letterSpacing: "0.2px" }));
    const grid = el("div", undefined, {
      flex: "1", display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(min(360px, 100%), 1fr))", gap: "32px", alignItems: "center",
      padding: "32px 40px 32px 48px", boxSizing: "border-box", width: "100%", maxWidth: "1240px", margin: "0 auto",
    });
    const column = el("div", undefined, { display: "flex", flexDirection: "column", gap: "18px", maxWidth: "34rem", minWidth: "0" });
    // the app: its clock and name, above the step
    const brand = el("div", undefined, { display: "flex", alignItems: "center", gap: "12px" });
    const mark = el("img", undefined, { width: "40px", height: "40px", flex: "none" });
    mark.src = "/wellbeing-icon.svg";
    mark.alt = "";
    const names = el("div", undefined, { display: "flex", flexDirection: "column" });
    names.append(el("span", "My Digital Well Being", { font: "400 22px/28px " + FONT }), el("span", "for Windows · beta", { font: "14px/20px " + FONT, color: c.sub }));
    brand.append(mark, names);
    const failed = state.step === "failed";
    const words = failed ? null : WORDS[state.step];
    const over = el("div", failed ? "Signing in" : state.step === "waiting" ? "One more step" : "Get started", { font: "500 14px/20px " + FONT, letterSpacing: "0.1px", color: c.link, marginTop: "8px" });
    const title = el("h1", failed ? "Sign-in didn't finish" : words.title, { margin: "0", font: "400 32px/40px " + FONT, color: c.text });
    title.id = PANEL + "-title";
    const body = el("p", failed ? WORDS[["timed_out", "denied"].includes(state.why) ? state.why : "refused"] : words.body, { margin: "0", color: c.sub });
    if (failed) body.setAttribute("role", "alert");
    const main = button(failed ? "Try again" : words.button, true, signIn);
    const back = button("Back", false, () => history.back());
    const bar = el("div", undefined, { display: "flex", gap: "12px", flexWrap: "wrap", marginTop: "4px" });
    bar.append(main, back);
    column.append(brand, over, title, body, bar);
    if (!failed) {
      const small = { margin: "0", color: c.sub, font: "14px/20px " + FONT };
      column.append(el("p", WORDS.about, small));
      const links = el("p", undefined, small);
      const link = (label, href) => {
        const a = el("a", label, { color: c.link });
        a.href = href;
        a.target = "_blank";
        a.rel = "noopener noreferrer";
        return a;
      };
      links.append(el("span", "Also on the web: "), link("wellbeing.onelifestack.com", "https://wellbeing.onelifestack.com"), el("span", ". More about OneLifeStack: "), link("onelifestack.com", "https://onelifestack.com"), el("span", "."));
      column.append(links, el("p", WORDS.foot, small));
    }
    grid.append(column, insight(c));
    wrap.append(top, grid);
    document.body.appendChild(wrap);
    panel = wrap;
    main.focus();
  }
  function show(next) {
    state = next;
    if (onSignInPage()) render();
  }
  function signIn() {
    const mine = ++presses;
    show({ step: "waiting" });
    invoke("account_sign_in", {}).then(
      () => {
        if (mine !== presses) return;
        state = { step: "ready" };
        // signed in: the page starts again at its front, and its first call carries the sign-in
        location.replace("/");
      },
      (e) => {
        if (mine !== presses) return;
        show({ step: "failed", why: String(e) });
      },
    );
  }
  // shown on the sign-in routes, gone elsewhere; the SPA moves with history.pushState / replaceState
  function check() {
    if (!document.body) return;
    if (onSignInPage()) {
      if (!panel || !document.contains(panel)) render();
    } else if (panel) {
      panel.remove();
      panel = null;
      if (state.step === "failed") state = { step: "ready" };
    }
  }
  for (const k of ["pushState", "replaceState"]) {
    const real = history[k] && history[k].bind(history);
    if (!real) continue;
    history[k] = function (...args) {
      const r = real(...args);
      Promise.resolve().then(check);
      return r;
    };
  }
  window.addEventListener("popstate", check);
  // signed in elsewhere in this run (the tray, a second press that won): the page starts again signed in
  window.addEventListener("olsaccount", (e) => {
    if (e && e.detail && e.detail.signedIn === true && onSignInPage()) location.replace("/");
  });
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", check);
  else check();
  window.__olsSignInPanel = () => (panel && document.contains(panel) ? state : null);
})();
