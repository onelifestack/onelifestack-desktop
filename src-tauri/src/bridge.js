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
      res = await invoke("api_fetch", { request: { method: req.method, url, headers, body } });
    } catch {
      throw new TypeError("Failed to fetch");
    }
    if (req.signal.aborted) throw aborted();
    // a Response can't carry an informational status (and fetch never shows one)
    if (res.status < 200) throw new TypeError("Failed to fetch");
    const empty = NO_BODY.has(res.status) || req.method === "HEAD";
    return new Response(empty ? null : fromBase64(res.body), { status: res.status, headers: res.headers });
  };
})();
