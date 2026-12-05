// Tests of src-tauri/src/bridge.js (the fetch bridge): the real script, run in a vm context with a fake native side.
// Here: the "olsnetwork" event after each bridged call. `npm run test:js`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import vm from "node:vm";

const SERVER = "https://server.example";
const SCRIPT = readFileSync(resolve(import.meta.dirname, "../../src-tauri/src/bridge.js"), "utf8").replace(
  "__OLS_SERVER_ORIGIN__",
  JSON.stringify(SERVER),
);

// `invoke(cmd, args)`: the native side (a rejection is a failed call)
function page(invoke) {
  const events = new EventTarget();
  const seen = [];
  const calls = [];
  const realFetchCalls = [];
  const ctx = {
    console, Promise, Map, Uint8Array, String, Request, Response, URL, Blob, DOMException, TypeError, Event, atob, btoa,
    CustomEvent: class CustomEvent extends Event {
      constructor(type, init) {
        super(type);
        this.detail = init?.detail;
      }
    },
    location: { href: "http://tauri.localhost/", origin: "http://tauri.localhost" },
    document: { addEventListener: () => {} },
    fetch: async (input) => {
      realFetchCalls.push(String(input));
      return new Response("plain");
    },
    open: () => null,
    __TAURI_INTERNALS__: {
      invoke: async (cmd, args) => {
        calls.push(cmd);
        return invoke(cmd, args);
      },
    },
    addEventListener: events.addEventListener.bind(events),
    dispatchEvent: events.dispatchEvent.bind(events),
  };
  ctx.window = ctx;
  vm.createContext(ctx);
  vm.runInContext(SCRIPT, ctx);
  ctx.addEventListener("olsnetwork", (e) => seen.push(JSON.parse(JSON.stringify(e.detail))));
  return { ctx, seen, calls, realFetchCalls };
}

const ok = (status = 200) => ({ status, headers: [["content-type", "text/plain"]], body: btoa("hi") });

test("a bridged call the native side rejects: olsnetwork online:false, and fetch rejects with a TypeError", async () => {
  const p = page(() => Promise.reject("network"));
  await assert.rejects(
    () => p.ctx.fetch("http://tauri.localhost/api/auth/session"),
    (e) => e instanceof TypeError && e.message === "Failed to fetch",
  );
  assert.deepEqual(p.seen, [{ online: false }]);
});

test("a bridged call that got any HTTP answer: olsnetwork online:true (a 401 and a 500 too)", async () => {
  for (const status of [200, 401, 500]) {
    const p = page(() => ok(status));
    const res = await p.ctx.fetch("http://tauri.localhost/api/auth/session");
    assert.equal(res.status, status);
    assert.deepEqual(p.seen, [{ online: true }], String(status));
  }
});

test("a call to the server's own origin is bridged and reports too", async () => {
  const p = page(() => ok());
  await p.ctx.fetch(SERVER + "/api/relay/pull");
  assert.deepEqual(p.seen, [{ online: true }]);
});

test("a call that isn't bridged sends no event and no invoke", async () => {
  const p = page(() => ok());
  await p.ctx.fetch("http://tauri.localhost/assets/app.js");
  await p.ctx.fetch("https://other.example/api/x");
  assert.deepEqual(p.seen, []);
  assert.deepEqual(p.calls, []);
  assert.equal(p.realFetchCalls.length, 2);
});

test("the event carries no token and no URL", async () => {
  const p = page(() => ok());
  await p.ctx.fetch("http://tauri.localhost/api/auth/session?x=secret", { headers: { authorization: "Bearer t" } });
  assert.deepEqual(Object.keys(p.seen[0]), ["online"]);
});
