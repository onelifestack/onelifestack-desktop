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
})();
