// Рендер ролика в MP4: 1920×1080, 60 кадров в секунду, кадр за кадром (без пропусков).
// Браузер (Chrome или Brave) рисует motion/index.html на момент t, снимок уходит в motion/encode
// (AVFoundation, macOS) — ffmpeg не нужен.
//
//   swiftc -O motion/encode.swift -o motion/encode
//   PW_CORE=/путь/к/node_modules/playwright-core node motion/render.mjs motion/zeckassa.mp4 [с секунды] [до секунды] [--subs]
// --subs вшивает английские субтитры (из motion/subs.json после tts.mjs, иначе из voiceover.json).
import { spawn } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { buildCues } from "./cues.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const argv = process.argv.slice(2).filter((a) => !a.startsWith("--"));
const subs = process.argv.includes("--subs");
const out = resolve(argv[0] || join(here, "zeckassa.mp4"));
const from = Number(argv[1] || 0);
const pw = await import(process.env.PW_CORE ? pathToFileURL(join(process.env.PW_CORE, "index.mjs")).href : "playwright-core");
const browsers = [process.env.BROWSER, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"];
const executablePath = browsers.find((b) => b && existsSync(b));
if (!executablePath) throw new Error("нужен Chrome или Brave (переменная BROWSER)");

const browser = await pw.chromium.launch({ executablePath, args: ["--hide-scrollbars", "--force-color-profile=srgb", "--allow-file-access-from-files"] });
const page = await browser.newPage({ viewport: { width: 1920, height: 1080 }, deviceScaleFactor: 1 });
await page.goto(pathToFileURL(join(here, "index.html")).href + "?render=1");
await page.evaluate(() => document.fonts.ready);
const { fps, duration } = await page.evaluate(() => ({ fps: window.FPS, duration: window.DURATION }));
const to = Number(argv[2] || duration);
const liveFile = join(here, "live", "live.json");
if (existsSync(liveFile)) {
  await page.evaluate(([l, base]) => window.setLive(l, base), [JSON.parse(readFileSync(liveFile, "utf8")), pathToFileURL(join(here, "live")).href + "/"]);
  console.log("живая запись сайта: motion/live");
}
if (subs) {
  const file = join(here, "subs.json");
  const segs = existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : JSON.parse(readFileSync(join(here, "voiceover.json"), "utf8")).segments;
  await page.evaluate((c) => window.setCues(c), buildCues(segs));
  console.log("субтитры:", existsSync(file) ? "по озвучке (subs.json)" : "по плану (voiceover.json)");
}

const enc = spawn(join(here, "encode"), [out, String(fps)], { stdio: ["pipe", "inherit", "inherit"] });
const cdp = await page.context().newCDPSession(page);
const first = Math.round(from * fps), last = Math.round(to * fps);
const started = Date.now();
for (let f = first; f < last; f++) {
  await page.evaluate((t) => window.render(t), f / fps);
  const { data } = await cdp.send("Page.captureScreenshot", { format: "jpeg", quality: 94, optimizeForSpeed: true });
  const img = Buffer.from(data, "base64");
  const len = Buffer.alloc(4);
  len.writeUInt32BE(img.length);
  if (!enc.stdin.write(Buffer.concat([len, img]))) await new Promise((r) => enc.stdin.once("drain", r));
  if ((f - first) % 600 === 0) {
    const done = f - first, all = last - first, s = (Date.now() - started) / 1000;
    console.log(`кадр ${done}/${all} · ${(f / fps).toFixed(0)} с ролика · осталось ≈ ${done ? Math.round((s / done) * (all - done)) : "?"} с`);
  }
}
enc.stdin.end();
await new Promise((r) => enc.on("close", r));
await browser.close();
console.log("готово:", out);
