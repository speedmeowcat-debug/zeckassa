// Озвучка ролика через Gemini TTS и субтитры по настоящей длине каждой фразы.
//
//   GEMINI_API_KEY=… node motion/tts.mjs
//
// Ключ можно положить и в файл motion/.gemini-key (он в .gitignore).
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
const model = process.env.GEMINI_TTS_MODEL || "gemini-2.5-flash-preview-tts";

if (process.argv.includes("--srt-only")) {
  writeFileSync(join(here, "subs.json"), JSON.stringify(vo.segments, null, 2));
  writeFileSync(join(here, "zeckassa.en.srt"), toSrt(buildCues(vo.segments)));
  console.log("субтитры по плановым таймингам: motion/subs.json, motion/zeckassa.en.srt");
  process.exit(0);
}

const keyFile = join(here, ".gemini-key");
const key = process.env.GEMINI_API_KEY || (existsSync(keyFile) ? readFileSync(keyFile, "utf8").trim() : "");
if (!key) { console.error("нет ключа: задай GEMINI_API_KEY или положи его в motion/.gemini-key"); process.exit(1); }

const cache = join(here, ".tts");
mkdirSync(cache, { recursive: true });

// Gemini отдаёт сырой PCM 16 бит моно (обычно 24 кГц). Переводим в 48 кГц float.
function decode(b64, mime) {
  const rate = Number(/rate=(\d+)/.exec(mime || "")?.[1] || 24000);
  const buf = Buffer.from(b64, "base64");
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
  const id = createHash("sha256").update(model + vo.voice + vo.style + text).digest("hex").slice(0, 16);
  const file = join(cache, id + ".json");
  if (existsSync(file)) return JSON.parse(readFileSync(file, "utf8"));
  const body = {
    contents: [{ parts: [{ text: `${vo.style}\n\n${text}` }] }],
    generationConfig: { responseModalities: ["AUDIO"], speechConfig: { voiceConfig: { prebuiltVoiceConfig: { voiceName: vo.voice } } } },
  };
  for (let attempt = 1; ; attempt++) {
    const res = await fetch(`https://generativelanguage.googleapis.com/v1beta/models/${model}:generateContent`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-goog-api-key": key },
      body: JSON.stringify(body),
    });
    if (res.ok) {
      const part = (await res.json()).candidates?.[0]?.content?.parts?.find((p) => p.inlineData);
      if (!part) throw new Error("Gemini не вернул звук");
      const clip = { mime: part.inlineData.mimeType, data: part.inlineData.data };
      writeFileSync(file, JSON.stringify(clip));
      return clip;
    }
    if ((res.status === 429 || res.status >= 500) && attempt < 6) {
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
for (let i = 0; i < segs.length; i++) {
  const s = segs[i];
  const clip = await speak(s.text);
  const pcm = decode(clip.data, clip.mime);
  const len = pcm.length / RATE;
  const room = (segs[i + 1]?.start ?? DURATION) - s.start;
  const flag = len > room ? `  ← длиннее слота на ${(len - room).toFixed(1)} с, сократи текст` : "";
  console.log(`${String(i + 1).padStart(2)} · ${s.start.toFixed(1)} с · ${len.toFixed(1)} с из ${room.toFixed(1)}${flag}`);
  const at = Math.round(s.start * RATE);
  for (let j = 0; j < pcm.length && at + j < track.length; j++) track[at + j] += pcm[j];
  timed.push({ start: s.start, end: s.start + len, text: s.text });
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
