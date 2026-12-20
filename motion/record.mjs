// Запись живого сайта для ролика: настоящая касса (браузерное демо на Vercel) на английском.
// Сцена «кассир» (34–62 с ролика) и сцена «покупатель» (62–92 с) снимаются в реальном времени
// через screencast браузера; каждый кадр сохраняется с моментом, когда он появился на экране.
//
//   PW_CORE=/путь/к/playwright-core node motion/record.mjs [адрес сайта]
//
// Пишет motion/live/a/*.jpg, motion/live/b/*.jpg и motion/live/live.json (кадры и данные счёта).
import { existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const site = (process.argv[2] || "https://zecagent-kassa-demo.vercel.app").replace(/\/$/, "");
const pw = await import(process.env.PW_CORE ? pathToFileURL(join(process.env.PW_CORE, "index.mjs")).href : "playwright-core");
const exe = [process.env.BROWSER, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"].find((b) => b && existsSync(b));
const out = join(here, "live");
rmSync(out, { recursive: true, force: true });
mkdirSync(join(out, "a"), { recursive: true });
mkdirSync(join(out, "b"), { recursive: true });

const browser = await pw.chromium.launch({ executablePath: exe, args: ["--hide-scrollbars", "--force-color-profile=srgb"] });
const ctx = await browser.newContext({ viewport: { width: 1680, height: 945 }, deviceScaleFactor: 1 });
// новый контекст — чистое демо; язык — английский (вторая вкладка видит то же хранилище)
await ctx.addInitScript(() => { if (!localStorage.getItem("zeckassa-lang")) localStorage.setItem("zeckassa-lang", "en"); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Курсор, которого в записи экрана не видно: рисуем свой и двигаем его к кнопке перед нажатием.
async function cursor(page) {
  await page.evaluate(() => {
    const c = document.createElement("div");
    c.id = "rec-cursor";
    Object.assign(c.style, { position: "fixed", left: "840px", top: "1000px", width: "26px", height: "26px", margin: "-13px 0 0 -13px", borderRadius: "50%",
      background: "#f4b728", border: "2.5px solid #1c1b18", boxShadow: "0 4px 14px rgba(0,0,0,.25)", zIndex: 99999, pointerEvents: "none",
      transition: "left .7s cubic-bezier(.65,0,.35,1), top .7s cubic-bezier(.65,0,.35,1), transform .12s" });
    document.body.append(c);
  });
}
async function tap(page, locator) {
  const box = await locator.boundingBox();
  const x = box.x + box.width / 2, y = box.y + box.height / 2;
  await page.evaluate(([x, y]) => { const c = document.getElementById("rec-cursor"); c.style.left = x + "px"; c.style.top = y + "px"; }, [x, y]);
  await sleep(750);
  await page.evaluate(() => { document.getElementById("rec-cursor").style.transform = "scale(.75)"; });
  await page.mouse.click(x, y);
  await sleep(130);
  await page.evaluate(() => { document.getElementById("rec-cursor").style.transform = ""; });
}

// screencast: кадр приходит, когда экран меняется; храним его со временем от начала сцены
async function record(page, dir) {
  const cdp = await page.context().newCDPSession(page);
  const frames = [];
  let t0 = 0, n = 0;
  cdp.on("Page.screencastFrame", async (f) => {
    const t = Date.now() - t0;
    const name = `${dir}/${String(n++).padStart(5, "0")}.jpg`;
    writeFileSync(join(out, name), Buffer.from(f.data, "base64"));
    frames.push([t / 1000, name]);
    cdp.send("Page.screencastFrameAck", { sessionId: f.sessionId }).catch(() => {});
  });
  return {
    start: async () => { t0 = Date.now(); await cdp.send("Page.startScreencast", { format: "jpeg", quality: 92, maxWidth: 1920, maxHeight: 1080, everyNthFrame: 1 }); },
    at: (s) => sleep(Math.max(0, t0 + s * 1000 - Date.now())),
    stop: async () => { await cdp.send("Page.stopScreencast"); return frames; },
  };
}

// ---------------------------------------------------------------- сцена «кассир», 28 с
const a = await ctx.newPage();
await a.goto(site + "/");
await a.getByRole("button", { name: /^Latte,/ }).waitFor();
await cursor(a);
const recA = await record(a, "a");
await recA.start();
await recA.at(3.2); await tap(a, a.getByRole("button", { name: /^Latte,/ }));
await recA.at(4.3); await tap(a, a.getByRole("button", { name: /^Latte,/ }));
await recA.at(5.6); await tap(a, a.getByRole("button", { name: /^Samsa,/ }));
await recA.at(10.2); await tap(a, a.getByRole("button", { name: "Go to payment" }));
await recA.at(19.2); await tap(a, a.getByRole("button", { name: "Confirm and get QR code" }));
await sleep(900);
await a.evaluate(() => { const c = document.getElementById("rec-cursor"); c.style.left = "1500px"; c.style.top = "1000px"; }); // курсор уходит с QR
await recA.at(28);
const framesA = await recA.stop();
const text = await a.evaluate(() => document.body.innerText);
const id = /Invoice (\w{6})/.exec(text)?.[1];
const zec = /(\d\.\d{6,8})\s*ZEC/.exec(text.slice(text.indexOf("Invoice " + id)))?.[1];
console.log("счёт", id, zec, "ZEC, кадров", framesA.length);

// ---------------------------------------------------------------- сцена «покупатель», 30 с
const b = await ctx.newPage();
await b.setViewportSize({ width: 640, height: 800 });
await b.goto(site + "/c/" + id);
await b.getByText("Scan with a Zcash wallet").waitFor();
await sleep(1500);
const recB = await record(b, "b");
await recB.start();
await recB.at(15.6); // покупатель нажал «Send» в кошельке → в демо это кнопка «Pay (demo)» на кассе
await a.getByRole("button", { name: "Pay (demo)" }).click();
await recB.at(30);
const framesB = await recB.stop();
console.log("кадров покупателя", framesB.length);

writeFileSync(join(out, "live.json"), JSON.stringify({ site, id, zec, a: { start: 34, frames: framesA }, b: { start: 62, frames: framesB } }, null, 1));
await browser.close();
console.log("готово: motion/live/live.json");
