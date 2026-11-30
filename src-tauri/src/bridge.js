// Runs before the SPA's own scripts (src/bridge.rs). The pinned SPA calls its server as fetch("/api/..."), same origin;
// in this window that origin is the app, so such calls go to the native side (api_fetch), which sends them to the
// configured server. Everything else is the browser's own fetch. A failure rejects like a network error does.
(() => {
  const realFetch = window.fetch.bind(window);
  const NO_BODY = new Set([101, 103, 204, 205, 304]);

  function apiPath(input) {
    let url;
    try {
      url = new URL(input instanceof Request ? input.url : String(input), location.href);
    } catch {
      return null;
    }
    if (url.origin !== location.origin) return null;
    return url.pathname === "/api" || url.pathname.startsWith("/api/") ? url.pathname + url.search : null;
  }

  window.fetch = async function fetch(input, init) {
    const path = apiPath(input);
    if (path === null) return realFetch(input, init);
    const req = new Request(input, init);
    const aborted = () => new DOMException("The operation was aborted.", "AbortError");
    if (req.signal.aborted) throw aborted();
    const headers = [];
    req.headers.forEach((v, k) => headers.push([k, v]));
    const body = req.method === "GET" || req.method === "HEAD" ? null : await req.text();
    const invoke = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
    if (!invoke) throw new TypeError("Failed to fetch");
    let res;
    try {
      res = await invoke("api_fetch", { request: { method: req.method, path, headers, body } });
    } catch {
      throw new TypeError("Failed to fetch");
    }
    if (req.signal.aborted) throw aborted();
    return new Response(NO_BODY.has(res.status) || req.method === "HEAD" ? null : res.body, { status: res.status, headers: res.headers });
  };
})();
