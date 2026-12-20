# ZecKassa video

A 3-minute motion video, 1920×1080 at 60 fps, rendered frame by frame from `index.html`. The cashier and customer scenes (0:34–1:32) are a live recording of the real app at zecagent-kassa-demo.vercel.app.
On-screen text, subtitles and narration are in English. The app itself ships in Russian and Kazakh for the Kazakhstan market.

| File | Purpose |
|---|---|
| `index.html` | The whole video as one deterministic timeline: `render(t)` draws second `t` |
| `voiceover.json` | Narration lines with their start times, voice and reading style |
| `tts.mjs` | Narration via Gemini TTS → `voiceover.wav`, `subs.json`, `zeckassa.en.srt` |
| `cues.mjs` | Splits narration into subtitle lines (shared by the video and the `.srt`) |
| `record.mjs` | Records the live browser demo (English UI) for the cashier and customer scenes |
| `render.mjs` | Renders frames in Chrome/Brave through Playwright and pipes them to `encode` |
| `encode.swift` | H.264 encoder on AVFoundation (macOS), no ffmpeg needed |
| `mux.swift` | Puts the narration track onto the finished video (AAC) |

## Preview

Serve the repo root locally and open `motion/index.html`. Space pauses, ← → jump 5 s, `?t=95` starts at 95 s, `?subs` shows subtitles.

## Build

```bash
swiftc -O motion/encode.swift -o motion/encode
swiftc -O motion/mux.swift -o motion/mux
GEMINI_API_KEY=... node motion/tts.mjs
PW_CORE=/path/to/node_modules/playwright-core node motion/record.mjs
PW_CORE=/path/to/node_modules/playwright-core node motion/render.mjs motion/zeckassa.mp4 --subs
motion/mux motion/zeckassa.mp4 motion/voiceover.wav motion/zeckassa-final.mp4
```

`tts.mjs` prints each line's length against its slot and flags lines that run long. Generated clips are cached in `motion/.tts/`, so a rerun only pays for changed lines. Without a key, `node motion/tts.mjs --srt-only` writes subtitles on the planned timings.
