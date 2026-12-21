// Draws the Windows installer's pictures (src-tauri/installer/*.bmp) from the app icon, in the family's light look.
// Dev tool, not part of the build: run it after changing the look, then commit the images. Based on OGCrafts'
// Dispatch (og-crafts/dispatch, scripts/make-installer-art.mjs).
//   PLAYWRIGHT=<dir of the playwright (or playwright-core) package> [CHROMIUM=<chromium binary>] node scripts/make-installer-art.mjs [name-prefix]
// With a name prefix (e.g. splash) only those images are drawn. The text uses Inter, fetched from Google Fonts while
// drawing (OFL); nothing is fetched at build or install time.
import { readFileSync, writeFileSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import { createRequire } from 'node:module'
import { fileURLToPath, pathToFileURL } from 'node:url'
import path from 'node:path'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const out = path.join(root, 'src-tauri/installer')
let chromium
try { ({ chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT ?? 'playwright-core')) } catch {
  console.error('playwright was not found. Set PLAYWRIGHT to the folder of the playwright or playwright-core package.')
  process.exit(1)
}
mkdirSync(out, { recursive: true })

const icon = 'data:image/png;base64,' + readFileSync(path.join(root, 'src-tauri/icons/icon.png')).toString('base64')
// The family's light Classic look: white, brand blue #1A73E8, ink #202124, grey #5F6368.
const css = `
@import url('https://fonts.googleapis.com/css2?family=Inter:wght@500;600;700&display=block');
*{box-sizing:border-box;margin:0}
body{font-family:Inter,sans-serif;overflow:hidden}
.panel{position:absolute;inset:0;color:#fff;background:linear-gradient(180deg,#1A73E8 0%,#1557B0 100%)}
.panel img{position:absolute;left:22px;top:30px;width:64px;height:64px;border-radius:16px;background:#fff;box-shadow:0 6px 18px #0003}
.panel h1{position:absolute;left:22px;top:110px;width:130px;font-weight:700;font-size:21px;line-height:1.15;letter-spacing:-.3px}
.panel p{position:absolute;left:22px;top:170px;width:124px;font-weight:500;font-size:12px;line-height:1.45;color:#E8F0FE}
.panel small{position:absolute;left:22px;bottom:22px;font-weight:600;font-size:10px;letter-spacing:.6px;color:#D2E3FC;text-transform:uppercase}
`
const html = (w, h, body, bg) => `<!doctype html><meta charset=utf-8><style>${css}body{width:${w}px;height:${h}px;background:${bg}}</style><body>${body}`
const panel = `<div class=panel><img src="${icon}"><h1>My Digital Wellbeing</h1><p>See where your time goes, on this computer and your others.</p><small>OneLifeStack</small></div>`

const jobs = [
  // The full setup (/WIZARD): side picture of the first and last pages, and the banner of the others.
  { name: 'nsis-sidebar', w: 164, h: 314, html: html(164, 314, panel, '#fff') },
  { name: 'nsis-header', w: 150, h: 57,
    html: html(150, 57, `<img src="${icon}" style="position:absolute;right:10px;top:9px;width:39px;height:39px">`, '#fff') },
  // The one-click setup's logo (installer.nsi, OneClickSplash), on its white card, for 100/125/150/200 % scaling.
  ...[[100, 64], [125, 80], [150, 96], [200, 128]].map(([pct, px]) => ({ name: `splash-logo-${pct}`, w: px, h: px,
    html: html(px, px, `<img src="${icon}" style="position:absolute;inset:0;width:${px}px;height:${px}px">`, '#fff') })),
].filter((j) => !process.argv[2] || j.name.startsWith(process.argv[2]))

/** 24-bit BMP (bottom-up), from RGBA at 2x averaged down to 1x: smooth edges. NSIS needs no alpha, so transparent
 *  pixels are laid over white first. */
function bmp(rgba, w2, h2) {
  const w = w2 / 2, h = h2 / 2, row = Math.ceil((w * 3) / 4) * 4, buf = Buffer.alloc(54 + row * h)
  buf.write('BM'); buf.writeUInt32LE(buf.length, 2); buf.writeUInt32LE(54, 10); buf.writeUInt32LE(40, 14)
  buf.writeInt32LE(w, 18); buf.writeInt32LE(h, 22); buf.writeUInt16LE(1, 26); buf.writeUInt16LE(24, 28); buf.writeUInt32LE(row * h, 34)
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const c = [0, 0, 0]
    for (const [dx, dy] of [[0, 0], [1, 0], [0, 1], [1, 1]]) {
      const i = ((y * 2 + dy) * w2 + x * 2 + dx) * 4, a = rgba[i + 3] / 255
      for (let k = 0; k < 3; k++) c[k] += rgba[i + k] * a + 255 * (1 - a)
    }
    const o = 54 + (h - 1 - y) * row + x * 3
    buf[o] = Math.round(c[2] / 4); buf[o + 1] = Math.round(c[1] / 4); buf[o + 2] = Math.round(c[0] / 4)
  }
  return buf
}

const tmp = mkdtempSync(path.join(os.tmpdir(), 'installer-art-'))
const browser = await chromium.launch(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {})
try {
  for (const j of jobs) {
    const page = await browser.newPage({ viewport: { width: j.w, height: j.h }, deviceScaleFactor: 2 })
    const file = path.join(tmp, `${j.name}.html`); writeFileSync(file, j.html)
    await page.goto(pathToFileURL(file).href, { waitUntil: 'networkidle' })
    await page.evaluate(() => document.fonts.ready)
    const png = await page.screenshot()
    const b64 = await page.evaluate(async (u) => {
      const im = new Image(); im.src = u; await im.decode()
      const c = document.createElement('canvas'); c.width = im.width; c.height = im.height
      const g = c.getContext('2d'); g.drawImage(im, 0, 0)
      const d = g.getImageData(0, 0, c.width, c.height).data
      let bin = ''; for (let i = 0; i < d.length; i += 0x8000) bin += String.fromCharCode(...d.subarray(i, i + 0x8000))
      return btoa(bin)
    }, 'data:image/png;base64,' + png.toString('base64'))
    writeFileSync(path.join(out, `${j.name}.bmp`), bmp(Buffer.from(b64, 'base64'), j.w * 2, j.h * 2))
    if (process.env.PREVIEW) writeFileSync(path.join(process.env.PREVIEW, `${j.name}.png`), png)
    await page.close()
  }
} finally {
  await browser.close()
  rmSync(tmp, { recursive: true, force: true })
}
console.log('wrote', jobs.map((j) => j.name).join(', '))
