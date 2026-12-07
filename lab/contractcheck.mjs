// The desktop's reading of the server's "this device was unlinked" answer (onelifestack-app #791, issue #29) checked
// against the real server's code at the pin (SPA_COMMIT), not only against the lab's fake (lab/signinlab.mjs):
// - the exact 401 problem body the server writes (DeviceUnlinked.BODY) is the one the Rust tests and the lab fake use;
// - it is 401 application/problem+json, on API calls and on the token endpoint's refresh (AppRefreshTokens.UnlinkedErrors
//   swaps only a refresh's invalid_grant for it); every other ending stays a plain 401 / 400 invalid_grant;
// - the desktop decides on status 401 and the `code` field, as the server's own tests read it.
// Needs the server source fetch-spa leaves in .cache/onelifestack-app at the pinned commit; without it this FAILS (no skip).
// Usage: npm run contractcheck
import { readFileSync, existsSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { DEVICE_UNLINKED } from "./signinlab.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const app = join(root, ".cache", "onelifestack-app");
const api = join(app, "apps", "api", "src");
let failed = 0;
const check = (name, ok, detail = "") => {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? `: ${detail}` : ""}`);
  if (!ok) failed += 1;
};
const read = (...p) => readFileSync(join(...p), "utf8");

const pin = read(root, "SPA_COMMIT").trim();
if (!existsSync(join(app, ".git"))) {
  console.log(`FAIL no server source at ${app}: run npm run fetch-spa:ps (or fetch-spa) first`);
  process.exit(1);
}
const head = execFileSync("git", ["-C", app, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
check("the server source is the pinned commit", head === pin, `${head} vs SPA_COMMIT ${pin}`);

// the server's answer, from its source
const du = read(api, "main", "java", "com", "onelifestack", "api", "auth", "DeviceUnlinked.java");
const bodyJava = du.match(/static final String BODY = ([\s\S]*?);\n/)?.[1] ?? "";
const code = read(api, "main", "java", "com", "onelifestack", "api", "auth", "SessionStore.java").match(/DEVICE_UNLINKED = "([^"]+)"/)?.[1];
// BODY is two string literals joined around CODE
const serverBody = bodyJava
  .split("+")
  .map((p) => p.trim())
  .map((p) => (p === "CODE" ? code : JSON.parse(p)))
  .join("");
check("the server's code is device_unlinked", code === "device_unlinked", String(code));
check("the server's body parses", (() => { try { JSON.parse(serverBody); return true; } catch { return false; } })(), serverBody);
check("the server answers it 401 application/problem+json", du.includes("SC_UNAUTHORIZED") && du.includes("APPLICATION_PROBLEM_JSON_VALUE"));

// the desktop and the lab use those exact bytes
const rust = (f) => read(root, "src-tauri", "src", f);
const rustUnlinked = (src) => src.match(/const UNLINKED: &(?:\[u8\]|str) = b?r#"(.*?)"#;/)?.[1];
check("bridge.rs tests use the server's body", rustUnlinked(rust("bridge.rs")) === serverBody);
check("account.rs tests use the server's body", rustUnlinked(rust("account.rs")) === serverBody);
check("the lab fake answers the server's body", JSON.stringify(DEVICE_UNLINKED) === serverBody);
const lab = read(root, "lab", "signinlab.mjs");
check("the lab fake answers it 401 application/problem+json", (lab.match(/writeHead\(401, \{ "Content-Type": "application\/problem\+json" \}\)/g) ?? []).length >= 2);
const signin = rust("signin.rs");
check("signin.rs reads the same code", signin.includes(`pub const DEVICE_UNLINKED: &str = "${code}";`));
check("signin.rs decides on 401 and the code field", /status == 401 && serde_json::from_slice::<ErrorAnswer>\(body\)\.ok\(\)\.and_then\(\|e\| e\.code\)/.test(signin));

// the token endpoint: only a refresh's invalid_grant becomes device_unlinked; other endings stay the OAuth error
const refresh = read(api, "main", "java", "com", "onelifestack", "api", "accounts", "AppRefreshTokens.java");
check("the refresh answers it in place of invalid_grant", refresh.includes("if (unlinked(request, e)) DeviceUnlinked.write(response);") && refresh.includes("OAuth2ErrorCodes.INVALID_GRANT.equals"));
const pkce = read(api, "test", "java", "com", "onelifestack", "api", "it", "PkceClientTest.java");
check("the server's own test: unlinked from another device, the refresh is 401 device_unlinked", /desktopUnlinkedFromAnotherDeviceGetsDeviceUnlinkedOnCallsAndRefresh[\s\S]*?isEqualTo\(401\);[\s\S]*?path\("code"\)\.asString\(\)\)\.isEqualTo\("device_unlinked"\)/.test(pkce));
check("the server's own test: signing itself out, the refresh stays 400", /appSigningItselfOutEndsRefresh[\s\S]*?refresh\("ols-desktop", t\.refresh\(\)\)\.status\(\)\)\.isEqualTo\(400\)/.test(pkce));
check("the server's own test: removing its own device is a plain sign-out", pkce.includes("desktopRemovingItsOwnDeviceIsAPlainSignOut"));

console.log(failed ? `${failed} FAILED` : "contract: all passed");
process.exit(failed ? 1 : 0);
