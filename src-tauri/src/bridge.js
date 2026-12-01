// Runs before the SPA's own scripts (src/bridge.rs). The pinned SPA calls its server as fetch("/api/...") on its own
// origin (accounts) and as fetch(server + "/api/...") with a bearer (sync). In this window the page's origin is the app
// and its CSP keeps it there, so both go to the native side (api_fetch), which sends them to the configured server and
// supplies the cookies, the XSRF header and the bearer token itself. Everything else is the browser's own fetch.
// Bodies travel as base64 both ways (files, form data). A failure rejects like a network error does.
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
      throw new TypeError("Failed to fetch");
    }
    if (req.signal.aborted) throw aborted();
    // a Response can't carry an informational status (and fetch never shows one)
    if (res.status < 200) throw new TypeError("Failed to fetch");
    const empty = NO_BODY.has(res.status) || req.method === "HEAD";
    return new Response(empty ? null : fromBase64(res.body), { status: res.status, headers: res.headers });
  };

  // Files from the vault open as blob: URLs (window.open(url, "_blank") or a target=_blank link). The window makes no
  // new windows and the system browser can't read this page's blobs, so they show in the app's own viewer: a frame
  // over the page with a Close button. Nothing is written to disk. The frame is sandboxed (no scripts, an origin of its
  // own), so an HTML or SVG file can't reach this page or the bridge. Only a PDF gets an unsandboxed frame, because the
  // PDF viewer won't run in a sandbox and a PDF can't script the page that holds it; the type is the Blob's own,
  // remembered when the page made the URL.
  const VIEWER = "ols-file-viewer";
  const blobTypes = new Map();
  const realCreate = URL.createObjectURL.bind(URL);
  const realRevoke = URL.revokeObjectURL.bind(URL);
  URL.createObjectURL = function createObjectURL(obj) {
    const u = realCreate(obj);
    if (obj instanceof Blob) blobTypes.set(u, obj.type);
    return u;
  };
  URL.revokeObjectURL = function revokeObjectURL(u) {
    blobTypes.delete(String(u));
    return realRevoke(u);
  };
  function isBlob(u) {
    try {
      return new URL(String(u), location.href).protocol === "blob:";
    } catch {
      return false;
    }
  }
  function view(href) {
    document.getElementById(VIEWER)?.remove();
    const wrap = document.createElement("div");
    wrap.id = VIEWER;
    wrap.setAttribute("role", "dialog");
    wrap.setAttribute("aria-modal", "true");
    wrap.setAttribute("aria-label", "File");
    Object.assign(wrap.style, {
      position: "fixed", inset: "0", zIndex: "2147483647", display: "flex", flexDirection: "column",
      background: "#f2f7f1", color: "#1b2b21", font: "15px/1.4 Figtree, system-ui, sans-serif",
    });
    const bar = document.createElement("div");
    Object.assign(bar.style, { display: "flex", justifyContent: "flex-end", padding: "8px 12px", borderBottom: "1px solid #d5e3d6" });
    const close = document.createElement("button");
    close.type = "button";
    close.textContent = "Close";
    Object.assign(close.style, {
      background: "#2f6b4a", color: "#fff", border: "0", borderRadius: "999px", padding: "6px 16px", font: "inherit", cursor: "pointer",
    });
    const frame = document.createElement("iframe");
    if (blobTypes.get(href) !== "application/pdf") frame.setAttribute("sandbox", "");
    frame.src = href;
    frame.title = "File";
    Object.assign(frame.style, { flex: "1", border: "0", width: "100%", background: "#fff" });
    const shut = () => {
      wrap.remove();
      document.removeEventListener("keydown", onKey, true);
    };
    const onKey = (e) => {
      if (e.key === "Escape") shut();
    };
    close.addEventListener("click", shut);
    document.addEventListener("keydown", onKey, true);
    bar.appendChild(close);
    wrap.append(bar, frame);
    document.body.appendChild(wrap);
    close.focus();
  }
  const realOpen = window.open.bind(window);
  window.open = function open(url, target, features) {
    if (url !== undefined && isBlob(url)) {
      view(new URL(String(url), location.href).href);
      return null;
    }
    return realOpen(url, target, features);
  };
  document.addEventListener(
    "click",
    (e) => {
      const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
      if (!a || a.hasAttribute("download") || !isBlob(a.href)) return;
      if (a.target === "_blank" || e.ctrlKey || e.shiftKey || e.metaKey) {
        e.preventDefault();
        view(a.href);
      }
    },
    true,
  );
})();
