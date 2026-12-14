// Runs before the SPA's own scripts (src/bridge.rs). The pinned SPA calls its server as fetch("/api/...") on its own
// origin (accounts) and as fetch(server + "/api/...") with a bearer (sync). In this window the page's origin is the app
// and its CSP keeps it there, so both go to the native side (api_fetch), which sends them to the configured server and
// supplies the cookies, the XSRF header and the bearer token itself. Everything else is the browser's own fetch.
// Bodies travel as base64 both ways (files, form data). A failure rejects like a network error does. After each bridged
// call the window gets `olsnetwork` ({ online }: false when the native call failed, true on any HTTP answer).
(() => {
  const SERVER = __OLS_SERVER_ORIGIN__;
  const realFetch = window.fetch.bind(window);
  const NO_BODY = new Set([204, 205, 304]);

  function isApi(pathname) {
    return pathname === "/api" || pathname.startsWith("/api/");
  }

  // the URL handed to the native side, or null for the browser's own fetch
  function bridged(input) {
    let url;
    try {
      url = new URL(input instanceof Request ? input.url : String(input), location.href);
    } catch {
      return null;
    }
    if (url.origin === location.origin) return isApi(url.pathname) ? url.pathname + url.search : null;
    // like fetch, never send the fragment; the native side checks the URL again, strictly
    if (url.origin === SERVER) return url.origin + url.pathname + url.search;
    return null;
  }

  function toBase64(buf) {
    const bytes = new Uint8Array(buf);
    let s = "";
    for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    return btoa(s);
  }

  function fromBase64(b64) {
    const s = atob(b64);
    const bytes = new Uint8Array(s.length);
    for (let i = 0; i < s.length; i++) bytes[i] = s.charCodeAt(i);
    return bytes;
  }

  // after each bridged call: did the server answer? (desktop.js shows a quiet "Offline" note; no token or URL goes in)
  function tell(online) {
    try {
      window.dispatchEvent(new CustomEvent("olsnetwork", { detail: { online } }));
    } catch {
      // nobody to tell
    }
  }

  window.fetch = async function fetch(input, init) {
    const url = bridged(input);
    if (url === null) return realFetch(input, init);
    const req = new Request(input, init);
    const aborted = () => new DOMException("The operation was aborted.", "AbortError");
    if (req.signal.aborted) throw aborted();
    const headers = [];
    req.headers.forEach((v, k) => headers.push([k, v]));
    const body = req.method === "GET" || req.method === "HEAD" ? null : toBase64(await req.arrayBuffer());
    const invoke = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
    if (!invoke) throw new TypeError("Failed to fetch");
    let res;
    try {
      // credentials "omit" (endTokenSession) means no cookies from the native jar either
      res = await invoke("api_fetch", { request: { method: req.method, url, headers, body, credentials: req.credentials } });
    } catch {
      tell(false);
      throw new TypeError("Failed to fetch");
    }
    tell(true);
    if (req.signal.aborted) throw aborted();
    // a Response can't carry an informational status (and fetch never shows one)
    if (res.status < 200) throw new TypeError("Failed to fetch");
    const empty = NO_BODY.has(res.status) || req.method === "HEAD";
    return new Response(empty ? null : fromBase64(res.body), { status: res.status, headers: res.headers });
  };

  // Files from the vault open as blob: URLs (window.open(url, "_blank") or a link to one). The window makes no new
  // windows and the system browser can't read this page's blobs. What the webview can show (images, text, PDF) shows in
  // the app's own viewer: a frame over the page with a Close button, nothing written to disk. The frame is sandboxed
  // (no scripts, an origin of its own), so an HTML or SVG file can't reach this page or the bridge; only a PDF gets an
  // unsandboxed frame, because the PDF viewer won't run in a sandbox and a PDF can't script the page that holds it.
  // Anything else (a Word file, a spreadsheet, a zip) goes to the native side (open_file), which asks "Open <file> in
  // <app>?" and opens a temporary copy in that app; a type it has no app for shows in the viewer after all. The type is
  // the Blob's own, remembered (with the Blob) when the page made the URL.
  // the Classic look (same palette as desktop.js), light or dark as the system is at the time of drawing
  const FONT = '"Google Sans", Roboto, "Segoe UI", system-ui, sans-serif';
  function palette() {
    // light unless the page's own chosen theme is dark (<html data-theme>, else the remembered ols.theme); never the OS
    let dark = false;
    try {
      const t = document.documentElement ? document.documentElement.getAttribute("data-theme") : null;
      dark = t ? t === "dark" : localStorage.getItem("ols.theme") === "dark";
    } catch (e) {}
    return dark
      ? { bg: "#202124", text: "#e8eaed", sub: "#9aa0a6", line: "#5f6368", accent: "#8ab4f8", onAccent: "#202124", error: "#f28b82" }
      : { bg: "#ffffff", text: "#202124", sub: "#5f6368", line: "#dadce0", accent: "#1a73e8", onAccent: "#ffffff", error: "#d93025" };
  }
  const VIEWER = "ols-file-viewer";
  const blobs = new Map();
  const realCreate = URL.createObjectURL.bind(URL);
  const realRevoke = URL.revokeObjectURL.bind(URL);
  URL.createObjectURL = function createObjectURL(obj) {
    const u = realCreate(obj);
    if (obj instanceof Blob) blobs.set(u, obj);
    return u;
  };
  URL.revokeObjectURL = function revokeObjectURL(u) {
    blobs.delete(String(u));
    return realRevoke(u);
  };
  function isBlob(u) {
    try {
      return new URL(String(u), location.href).protocol === "blob:";
    } catch {
      return false;
    }
  }
  // what the webview shows itself (files.rs `shows_inline` says the same)
  const INLINE_IMAGES = ["png", "jpeg", "gif", "webp", "bmp", "svg+xml", "avif", "x-icon", "vnd.microsoft.icon"];
  function inline(type) {
    const t = String(type || "").toLowerCase().split(";")[0].trim();
    return t.startsWith("text/") || t === "application/pdf" || INLINE_IMAGES.some((i) => t === "image/" + i);
  }
  // a blob: URL to open: in the viewer, or in its own app
  function show(href) {
    const blob = blobs.get(href);
    if (!blob || inline(blob.type)) return view(href);
    const invoke = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
    if (!invoke) return view(href);
    blob
      .arrayBuffer()
      .then((buf) => invoke("open_file", { file: { type: blob.type, bytes: toBase64(buf) } }))
      .catch(() => view(href)); // no app for this type: the viewer after all
  }
  let current = null; // the viewer showing: { wrap, onKey }
  function closeViewer() {
    if (!current) return;
    current.wrap.remove();
    document.removeEventListener("keydown", current.onKey, true);
    current = null;
  }
  function view(href) {
    closeViewer();
    document.getElementById(VIEWER)?.remove();
    const c = palette();
    const wrap = document.createElement("div");
    wrap.id = VIEWER;
    wrap.setAttribute("role", "dialog");
    wrap.setAttribute("aria-modal", "true");
    wrap.setAttribute("aria-label", "File");
    Object.assign(wrap.style, {
      position: "fixed", inset: "0", zIndex: "2147483647", display: "flex", flexDirection: "column",
      background: c.bg, color: c.text, font: "15px/1.4 " + FONT,
    });
    const bar = document.createElement("div");
    Object.assign(bar.style, { display: "flex", justifyContent: "flex-end", padding: "8px 12px", borderBottom: "1px solid " + c.line });
    const close = document.createElement("button");
    close.type = "button";
    close.textContent = "Close";
    Object.assign(close.style, {
      background: c.accent, color: c.onAccent, border: "0", borderRadius: "999px", padding: "6px 16px", font: "inherit", cursor: "pointer",
    });
    const frame = document.createElement("iframe");
    if ((blobs.get(href) || {}).type !== "application/pdf") frame.setAttribute("sandbox", "");
    frame.src = href;
    frame.title = "File";
    Object.assign(frame.style, { flex: "1", border: "0", width: "100%", background: "#fff" });
    const onKey = (e) => {
      if (e.key === "Escape") closeViewer();
    };
    close.addEventListener("click", closeViewer);
    document.addEventListener("keydown", onKey, true);
    current = { wrap, onKey };
    bar.appendChild(close);
    wrap.append(bar, frame);
    document.body.appendChild(wrap);
    // a key pressed inside the frame never reaches this page, so focus stays on Close (also once the file has loaded,
    // which can take focus) and Esc keeps working
    close.focus();
    frame.addEventListener("load", () => {
      if (current && current.wrap === wrap) close.focus();
    });
  }
  const realOpen = window.open.bind(window);
  window.open = function open(url, target, features) {
    if (url !== undefined && isBlob(url)) {
      show(new URL(String(url), location.href).href);
      return null;
    }
    return realOpen(url, target, features);
  };
  // "Apps to ignore" (the tray opens it until the SPA's Settings has a place for it): what the tracker records, the
  // apps seen in front this run and the ones ignored, each with a box. Names are text only (they come from other
  // programs' files).
  const IGNORE_PANEL = "ols-ignore-apps";
  function ignorePanel() {
    const invoke = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
    if (!invoke) return;
    invoke("tracker_settings", {}).then((view) => {
      document.getElementById(IGNORE_PANEL)?.remove();
      const c = palette();
      const wrap = document.createElement("div");
      wrap.id = IGNORE_PANEL;
      wrap.setAttribute("role", "dialog");
      wrap.setAttribute("aria-modal", "true");
      wrap.setAttribute("aria-label", "Apps to ignore");
      Object.assign(wrap.style, {
        position: "fixed", inset: "0", zIndex: "2147483646", display: "flex", alignItems: "center", justifyContent: "center",
        background: "rgba(32,33,36,0.45)", font: "15px/1.45 " + FONT, color: c.text,
      });
      const card = document.createElement("div");
      Object.assign(card.style, {
        background: c.bg, border: "1px solid " + c.line, borderRadius: "16px", padding: "20px 22px", width: "min(440px, 92vw)", maxHeight: "80vh",
        display: "flex", flexDirection: "column", gap: "12px", boxShadow: "0 12px 40px rgba(0,0,0,0.18)",
      });
      const h = document.createElement("h2");
      h.textContent = "Apps to ignore";
      Object.assign(h.style, { margin: "0", font: "600 20px/1.2 " + FONT, color: c.accent });
      const notice = document.createElement("p");
      notice.textContent = view.notice + " Apps you tick here aren't counted at all.";
      Object.assign(notice.style, { margin: "0", color: c.sub, fontSize: "14px" });
      const list = document.createElement("div");
      Object.assign(list.style, { overflowY: "auto", display: "flex", flexDirection: "column", gap: "4px", minHeight: "40px" });
      const names = new Map(view.seen.map((a) => [a.appId, a.name]));
      const ids = [...new Set([...view.ignored, ...view.seen.map((a) => a.appId)])];
      const boxes = [];
      if (!ids.length) {
        const empty = document.createElement("p");
        empty.textContent = "No apps seen yet. Use your computer for a moment, then come back here.";
        Object.assign(empty.style, { margin: "0", color: c.sub });
        list.appendChild(empty);
      }
      for (const id of ids) {
        const row = document.createElement("label");
        Object.assign(row.style, { display: "flex", gap: "10px", alignItems: "center", padding: "4px 2px", cursor: "pointer" });
        const box = document.createElement("input");
        box.type = "checkbox";
        box.checked = view.ignored.includes(id);
        box.dataset.app = id;
        boxes.push(box);
        const text = document.createElement("span");
        text.textContent = names.has(id) ? `${names.get(id)} (${id})` : id;
        row.append(box, text);
        list.appendChild(row);
      }
      const problem = document.createElement("p");
      Object.assign(problem.style, { margin: "0", color: c.error, fontSize: "14px" });
      const bar = document.createElement("div");
      Object.assign(bar.style, { display: "flex", justifyContent: "flex-end", gap: "8px" });
      const button = (label, primary) => {
        const b = document.createElement("button");
        b.type = "button";
        b.textContent = label;
        Object.assign(b.style, {
          border: primary ? "0" : "1px solid " + c.accent, background: primary ? c.accent : "transparent", color: primary ? c.onAccent : c.accent,
          borderRadius: "999px", padding: "7px 18px", font: "inherit", cursor: "pointer",
        });
        return b;
      };
      const cancel = button("Close", false);
      const save = button("Save", true);
      const shut = () => {
        wrap.remove();
        document.removeEventListener("keydown", onKey, true);
      };
      const onKey = (e) => {
        if (e.key === "Escape") shut();
      };
      cancel.addEventListener("click", shut);
      save.addEventListener("click", () => {
        const ignored = boxes.filter((b) => b.checked).map((b) => b.dataset.app);
        invoke("tracker_settings", { ignored }).then(shut, (e) => (problem.textContent = String(e)));
      });
      document.addEventListener("keydown", onKey, true);
      bar.append(cancel, save);
      card.append(h, notice, list, problem, bar);
      wrap.appendChild(card);
      document.body.appendChild(wrap);
      save.focus();
    }, () => undefined);
  }
  window.addEventListener("ols-ignore-apps", ignorePanel);

  // any link to a blob: (a new tab or this one; the window never navigates to a blob:), except a download
  document.addEventListener(
    "click",
    (e) => {
      const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
      if (!a || a.hasAttribute("download") || !isBlob(a.href)) return;
      e.preventDefault();
      show(a.href);
    },
    true,
  );
})();
