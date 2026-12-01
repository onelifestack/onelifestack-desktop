// Builds the window check's lab exe: a debug build (it reads OLS_API_BASE and the other OLS_* lab variables) with the
// SPA embedded, under an identifier of its own (com.onelifestack.desktop.lab). One running copy is per identifier, so a
// lab copy never hands over to a OneLifeStack already running on this computer (the owner's, or a lab run left over
// elsewhere), and vice versa. `npm run build:lab` -> target/debug/onelifestack-desktop.exe.
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const r = spawnSync("cargo", ["build", "-p", "onelifestack-desktop", "--features", "custom-protocol"], {
  cwd: root,
  stdio: "inherit",
  env: { ...process.env, TAURI_CONFIG: JSON.stringify({ identifier: "com.onelifestack.desktop.lab" }) },
});
process.exit(r.status ?? 1);
