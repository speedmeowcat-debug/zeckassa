// Делит текст озвучки на короткие строки субтитров и раздаёт им время пропорционально длине.
// Один код для вшитых субтитров (index.html) и для файла .srt (tts.mjs).
export function buildCues(segments) {
  const cues = [];
  for (const s of segments) {
    const parts = chunk(s.text);
    const total = parts.reduce((a, p) => a + p.length, 0);
    let t = s.start;
    for (const p of parts) {
      const d = ((s.end - s.start) * p.length) / total;
      cues.push({ start: t, end: t + d, text: p });
      t += d;
    }
  }
  return cues;
}

function chunk(text) {
  const out = [];
  let cur = "";
  for (const w of text.split(/\s+/)) {
    const next = cur ? cur + " " + w : w;
    if (next.length > 62 && cur) { out.push(cur); cur = w; } else cur = next;
    // конец предложения — всегда новая строка, запятая — если строка уже длинная
    if ((/[.?!]$/.test(w) && cur.length >= 12) || (/[,:;—]$/.test(w) && cur.length >= 30)) { out.push(cur); cur = ""; }
  }
  if (cur) out.push(cur);
  return out;
}

const stamp = (t) => {
  const ms = Math.round(t * 1000);
  const p = (n, l = 2) => String(n).padStart(l, "0");
  return `${p(Math.floor(ms / 3600000))}:${p(Math.floor(ms / 60000) % 60)}:${p(Math.floor(ms / 1000) % 60)},${p(ms % 1000, 3)}`;
};
export const toSrt = (cues) => cues.map((c, i) => `${i + 1}\n${stamp(c.start)} --> ${stamp(c.end)}\n${c.text}\n`).join("\n");
