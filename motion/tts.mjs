// Озвучка ролика через Gemini TTS и субтитры по настоящей длине каждой фразы.
//
//   GEMINI_API_KEY=… node motion/tts.mjs
//
// Ключи можно положить в файл motion/.gemini-key, по одному на строку (он в .gitignore);
// при лимите запросов скрипт переходит к следующему ключу.
// Пишет:
//   motion/voiceover.wav   — дорожка на все 180 секунд, 48 кГц стерео, фразы стоят на своих местах
//   motion/subs.json       — тайминги фраз по факту озвучки (их берёт render.mjs --subs)
//   motion/zeckassa.en.srt — субтитры отдельным файлом (для YouTube и т. п.)
// Готовые фразы кешируются в motion/.tts/, повторный запуск не тратит запросы.
// Без ключа: node motion/tts.mjs --srt-only — субтитры по плановым таймингам.
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { buildCues, toSrt } from "./cues.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const vo = JSON.parse(readFileSync(join(here, "voiceover.json"), "utf8"));
const DURATION = 180, RATE = 48000;
const model = process.env.GEMINI_TTS_MODEL || vo.model || "gemini-3.8-flash-tts";

if (process.argv.includes("--srt-only")) {
  writeFileSync(join(here, "subs.json"), JSON.stringify(vo.segments, null, 2));
  writeFileSync(join(here, "zeckassa.en.srt"), toSrt(buildCues(vo.segments)));
  console.log("субтитры по плановым таймингам: motion/subs.json, motion/zeckassa.en.srt");
  process.exit(0);
}

const keyFile = join(here, ".gemini-key");
const keys = (process.env.GEMINI_API_KEY || (existsSync(keyFile) ? readFileSync(keyFile, "utf8") : "")).split(/\s+/).filter(Boolean);
let ki = 0;
if (!keys.length) { console.error("нет ключа: задай GEMINI_API_KEY или положи его в motion/.gemini-key"); process.exit(1); }

const cache = join(here, ".tts");
mkdirSync(cache, { recursive: true });

// Gemini отдаёт PCM 16 бит моно: сырой (audio/L16;rate=24000) или в WAV. Переводим в 48 кГц float.
function decode(b64, mime) {
  let buf = Buffer.from(b64, "base64");
  let rate = Number(/rate=(\d+)/.exec(mime || "")?.[1] || 24000);
  if (buf.toString("ascii", 0, 4) === "RIFF") {
    rate = buf.readUInt32LE(24);
    let o = 12;
    while (o < buf.length - 8 && buf.toString("ascii", o, o + 4) !== "data") o += 8 + buf.readUInt32LE(o + 4);
    buf = buf.subarray(o + 8, o + 8 + buf.readUInt32LE(o + 4));
  }
  const n = buf.length >> 1, src = new Float32Array(n);
  for (let i = 0; i < n; i++) src[i] = buf.readInt16LE(i * 2) / 32768;
  const k = RATE / rate, out = new Float32Array(Math.floor(n * k));
  for (let i = 0; i < out.length; i++) {
    const x = i / k, a = Math.floor(x), f = x - a;
    out[i] = (src[a] ?? 0) * (1 - f) + (src[a + 1] ?? src[a] ?? 0) * f;
  }
  return out;
}

async function speak(text) {
  const id = createHash("sha256").update(model + vo.voice + text).digest("hex").slice(0, 16);
  const file = join(cache, id + ".json");
  if (existsSync(file)) return JSON.parse(readFileSync(file, "utf8"));
  const body = {
    // только сам текст: инструкции о манере TTS-модель читает вслух
    contents: [{ parts: [{ text }] }],
    generationConfig: { responseModalities: ["AUDIO"], speechConfig: { voiceConfig: { prebuiltVoiceConfig: { voiceName: vo.voice } } } },
  };
  for (let attempt = 1; ; attempt++) {
    const res = await fetch(`https://generativelanguage.googleapis.com/v1beta/models/${model}:generateContent`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-goog-api-key": keys[ki % keys.length] },
      body: JSON.stringify(body),
    });
    if (res.ok) {
      const part = (await res.json()).candidates?.[0]?.content?.parts?.find((p) => p.inlineData);
      if (!part) throw new Error("Gemini не вернул звук");
      const clip = { mime: part.inlineData.mimeType, data: part.inlineData.data };
      writeFileSync(file, JSON.stringify(clip));
      return clip;
    }
    if ([400, 401, 403, 429].includes(res.status) && attempt < keys.length * 4 && (res.status === 429 || keys.length > 1)) {
      ki++;
      const wait = ki % keys.length === 0 ? 20 : 1;
      console.log(`  ключ ${((ki - 1) % keys.length) + 1}: Gemini ${res.status}, пробую ключ ${(ki % keys.length) + 1}${wait > 1 ? `, жду ${wait} с` : ""}`);
      await new Promise((r) => setTimeout(r, wait * 1000));
      continue;
    }
    if (res.status >= 500 && attempt < 6) {
      const wait = 5 * attempt;
      console.log(`  Gemini ответил ${res.status}, жду ${wait} с`);
      await new Promise((r) => setTimeout(r, wait * 1000));
      continue;
    }
    throw new Error(`Gemini ${res.status}: ${(await res.text()).slice(0, 300)}`);
  }
}

const track = new Float32Array(DURATION * RATE);
const timed = [];
const segs = vo.segments;
let free = 0; // когда закончилась предыдущая фраза
for (let i = 0; i < segs.length; i++) {
  const s = segs[i];
  const clip = await speak(s.text);
  const pcm = decode(clip.data, clip.mime);
  const len = pcm.length / RATE;
  // фраза не наезжает на предыдущую: если та затянулась, эта сдвигается (пауза 0.25 с)
  const start = Math.max(s.start, free + 0.25);
  const next = segs[i + 1]?.start ?? DURATION;
  const late = start + len - next;
  const flag = start > s.start + 0.01 ? `  сдвиг +${(start - s.start).toFixed(1)} с` : "";
  console.log(`${String(i + 1).padStart(2)} · ${start.toFixed(1)} с · ${len.toFixed(1)} с${late > 0 ? `  ← залезает на следующую на ${late.toFixed(1)} с` : ""}${flag}`);
  free = start + len;
  const at = Math.round(start * RATE);
  for (let j = 0; j < pcm.length && at + j < track.length; j++) track[at + j] += pcm[j];
  timed.push({ start, end: start + len, text: s.text });
}

// WAV: 16 бит, стерео, 48 кГц
const data = Buffer.alloc(track.length * 4);
for (let i = 0; i < track.length; i++) {
  const v = Math.max(-1, Math.min(1, track[i])) * 32767 | 0;
  data.writeInt16LE(v, i * 4); data.writeInt16LE(v, i * 4 + 2);
}
const head = Buffer.alloc(44);
head.write("RIFF", 0); head.writeUInt32LE(36 + data.length, 4); head.write("WAVE", 8);
head.write("fmt ", 12); head.writeUInt32LE(16, 16); head.writeUInt16LE(1, 20); head.writeUInt16LE(2, 22);
head.writeUInt32LE(RATE, 24); head.writeUInt32LE(RATE * 4, 28); head.writeUInt16LE(4, 32); head.writeUInt16LE(16, 34);
head.write("data", 36); head.writeUInt32LE(data.length, 40);
writeFileSync(join(here, "voiceover.wav"), Buffer.concat([head, data]));
writeFileSync(join(here, "subs.json"), JSON.stringify(timed, null, 2));
writeFileSync(join(here, "zeckassa.en.srt"), toSrt(buildCues(timed)));
console.log("готово: motion/voiceover.wav, motion/subs.json, motion/zeckassa.en.srt");
