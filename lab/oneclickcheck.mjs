// The one-click setup (src-tauri/installer/installer.nsi, "MDW:" blocks), on a throwaway Windows machine: a plain
// double-click, with no switches, shows one small borderless window instead of the wizard, installs, and opens the app.
// .github/workflows/clean-windows.yml runs it before the other checks; it leaves nothing installed. Same rules as
// renamecheck: administrator rights, CLEAN_MACHINE=yes, and a machine without any copy of the app.
//   node lab/oneclickcheck.mjs --setup <this>-setup.exe      (SHOTS=<folder>: screen pictures while it runs)
// The administrator question can't be answered here (GitHub's machine has none); the person sees it first.
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { kill, sleep, until } from "./signinlab.mjs";

const args = process.argv.slice(2);
const i = args.indexOf("--setup");
const setup = i >= 0 && args[i + 1] ? resolve(args[i + 1]) : null;
const NAME = "My Digital Wellbeing";
const EXE = "onelifestack-desktop.exe";
const CV = "Software\\Microsoft\\Windows\\CurrentVersion";
const DIR = join(process.env.ProgramFiles ?? "C:\\Program Files", "OneLifeStack", "MyDigitalWellbeing");
const shots = process.env.SHOTS ? resolve(process.env.SHOTS) : null;
const results = [];
function record(name, ok, detail = "") {
  results.push(!!ok);
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` - ${detail}` : ""}`);
}
const installed = () => {
  try { execFileSync("reg", ["query", `HKLM\\${CV}\\Uninstall\\${NAME}`, "/reg:64"], { stdio: "ignore" }); return true; } catch { return false; }
};
const pids = (image) => {
  try {
    return execFileSync("tasklist", ["/FI", `IMAGENAME eq ${image}`, "/FO", "CSV", "/NH"], { encoding: "utf8" })
      .split(/\r?\n/).map((l) => l.split('","')[1]).filter((p) => /^\d+$/.test(p ?? ""));
  } catch { return []; }
};
const ps = (script) => execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", script], { encoding: "utf8" }).trim();

// The setup's top window: its style (WS_CAPTION = 0x00C00000, WS_POPUP = 0x80000000) and size, read with user32.
const WINDOW = `
Add-Type -Namespace W -Name U -MemberDefinition @'
[DllImport("user32.dll")] public static extern int GetWindowLong(System.IntPtr h, int i);
[DllImport("user32.dll")] public static extern bool GetWindowRect(System.IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern int GetDpiForWindow(System.IntPtr h);
public struct RECT { public int L, T, R, B; }
'@
$p = Get-Process -Id PID -ErrorAction SilentlyContinue
if (-not $p -or $p.MainWindowHandle -eq 0) { '{}' } else {
  $h = $p.MainWindowHandle; $r = New-Object W.U+RECT; [W.U]::GetWindowRect($h, [ref]$r) | Out-Null
  @{ style = [W.U]::GetWindowLong($h, -16); w = $r.R - $r.L; h = $r.B - $r.T; dpi = [W.U]::GetDpiForWindow($h); title = $p.MainWindowTitle } | ConvertTo-Json -Compress
}`;
const SHOT = `
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$i = New-Object System.Drawing.Bitmap $b.Width, $b.Height
$g = [System.Drawing.Graphics]::FromImage($i); $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$i.Save('FILE', [System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $i.Dispose()`;

if (process.env.CLEAN_MACHINE !== "yes") { console.error("refused: set CLEAN_MACHINE=yes, and only on a throwaway machine"); process.exit(2); }
if (!setup || !existsSync(setup)) { console.error("usage: node lab/oneclickcheck.mjs --setup <setup.exe>"); process.exit(2); }
if (installed() || existsSync(join(DIR, EXE)) || pids(EXE).length) { console.error("refused: a copy of the app is already here"); process.exit(2); }
if (shots) mkdirSync(shots, { recursive: true });

// 1. A plain start, as a double-click does: no switches.
const child = spawn(setup, [], { stdio: "ignore" });
let exited = null;
child.once("exit", (c) => { exited = c; });
child.once("error", (e) => { exited = e.message; });
let seen = null;
for (let n = 0; exited === null && n < 120; n++) {
  try {
    const w = JSON.parse(ps(WINDOW.replace("PID", String(child.pid))) || "{}");
    if (w.style !== undefined && !seen) seen = w;
  } catch {}
  if (shots && n % 3 === 0 && n < 30) { try { ps(SHOT.replace("FILE", join(shots, `one-click-${String(n).padStart(2, "0")}.png`))); } catch {} }
  await sleep(250);
}
await until(() => exited !== null, 120000);
record("the setup finishes on its own, with no button pressed", exited === 0, `exit ${exited}`);
if (seen) {
  const scale = (seen.dpi || 96) / 96;
  const caption = (seen.style & 0x00c00000) === 0x00c00000;
  const popup = (seen.style & 0x80000000) !== 0;
  record("its window has no title bar or frame", !caption && popup, `style 0x${(seen.style >>> 0).toString(16)}`);
  record("its window is the small card, about 400 x 240", Math.abs(seen.w - 400 * scale) <= 24 * scale && Math.abs(seen.h - 240 * scale) <= 24 * scale, `${seen.w} x ${seen.h} at ${seen.dpi} dpi`);
} else record("its window was seen", false, "no window found while it ran");

// 2. Installed for everyone, in our folder, and the app opened by itself.
record("installed for all users in Program Files\\OneLifeStack\\MyDigitalWellbeing", installed() && existsSync(join(DIR, EXE)));
const opened = await until(() => pids(EXE).length > 0, 60000);
record("the app opens by itself after the install", opened);
if (shots) { await sleep(3000); try { ps(SHOT.replace("FILE", join(shots, "one-click-after.png"))); } catch {} }

// 3. Leave nothing installed. (/WIZARD, the full setup, waits for a person: lab/js/installer.test.mjs checks it.)
pids(EXE).forEach(kill);
await sleep(2000);
const un = join(DIR, "uninstall.exe");
if (existsSync(un)) await new Promise((ok) => { const c = spawn(un, ["/S"], { stdio: "ignore" }); c.once("exit", ok); c.once("error", ok); });
const gone = await until(() => !installed() && !existsSync(join(DIR, EXE)), 60000);
record("uninstalled again, nothing left for the next checks", gone);
try { execFileSync("reg", ["delete", `HKLM\\Software\\OneLifeStack\\${NAME}`, "/f", "/reg:64"], { stdio: "ignore" }); } catch {}

const failed = results.filter((r) => !r).length;
console.log(`${results.length - failed} of ${results.length} passed`);
process.exit(failed ? 1 : 0);
