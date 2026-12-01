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
// - Notifications. `Notification` is replaced: its permission is the person's answer to the SPA's own question
//   (onboarding, Settings: requestPermission), kept in this page's storage; a notification becomes a Windows toast
//   (toast.rs). For a reminder, the toast has the buttons of the page's own pop-up, and a press on the toast presses that
//   same button (window.__olsToastAction), so the SPA records it and syncs it as it would a click in the window.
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
  const PERMISSION = "ols.desktop.notifications";
  const LABELS = ["Done", "Snooze 10 min", "Skip"];
  const readPermission = () => {
    try {
      return localStorage.getItem(PERMISSION) === "granted" ? "granted" : "default";
    } catch {
      return "default";
    }
  };
  const text = (el) => String(el.textContent || "").replace(/\s+/g, " ").trim();

  // The page's pop-up for a reminder (ReminderToast): the element around a <b> holding the title that also holds the
  // message and the reminder buttons. Its buttons' labels, in order.
  function popupFor(title, body) {
    for (const b of document.querySelectorAll("b")) {
      if (text(b) !== title) continue;
      let el = b.parentElement;
      for (let up = 0; el && up < 5; up++, el = el.parentElement) {
        const buttons = [...el.querySelectorAll("button")].filter((x) => LABELS.includes(text(x)));
        if (buttons.length && (!body || text(el).includes(body))) return { el, buttons };
      }
    }
    return null;
  }

  const shown = new Map(); // toast id -> the notification
  // ids go on from a random number on each page load: a toast still on screen from an earlier page (a reload, a
  // revoke) can never stand for a reminder of this one
  let next = (crypto.getRandomValues(new Uint32Array(1))[0] >>> 2) + 1;

  // notify() runs just before the page shows its pop-up: look for it a little while
  function waitPopup(n) {
    return new Promise((resolve) => {
      const until = Date.now() + 2000;
      const look = () => {
        const p = popupFor(n.title, n.body);
        if (p || Date.now() >= until) return resolve(p ? p.buttons.map(text) : []);
        setTimeout(look, 50);
      };
      look();
    });
  }

  class DesktopNotification extends EventTarget {
    static get permission() {
      return readPermission();
    }
    // the SPA asks only when the person pressed its own "Allow notifications": that answer is the person's
    static requestPermission(callback) {
      try {
        localStorage.setItem(PERMISSION, "granted");
      } catch {
        // not kept: asked again next time
      }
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
      if (readPermission() !== "granted") return;
      shown.set(this.id, this);
      waitPopup(this)
        // no words: the toast says "Reminder from OneLifeStack" (toast.rs); the window shows which one
        .then((buttons) => invoke("reminder_toast", { toast: { id: this.id, buttons } }))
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
  window.__olsToastAction = (id, label) => {
    const n = shown.get(id);
    if (!n) return false;
    if (label === "open") {
      if (typeof n.onclick === "function") n.onclick(new Event("click"));
      return true;
    }
    const p = popupFor(n.title, n.body);
    const button = p && p.buttons.find((b) => text(b) === label);
    if (!button) return false; // answered in the window already, or gone
    shown.delete(id);
    button.click();
    return true;
  };
})();
