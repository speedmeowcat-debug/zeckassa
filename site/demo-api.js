"use strict";
// ZecKassa — браузерное демо для статического хостинга (Vercel).
//
// Скрипт подменяет fetch для адресов /api/... и отвечает так же, как Rust-сервер (src/server.rs),
// но всё живёт в браузере: демо-кошелёк, счета, меню и курс хранятся в localStorage.
// Деньги не переводятся, транзакции ненастоящие. Настоящий testnet — только в Rust-версии
// (`cargo run -- --wallet zingo serve`). Логика повторяет src/intent.rs, src/store.rs,
// src/agent.rs; адреса проверяются упрощённо (по префиксу), без библиотеки zcash_address.

(() => {
const ZAT = 100000000;
const FEE = 10000;
const MAX_ZATS = 50000000; // лимит 0.5 ZEC, как --max по умолчанию
const DRAFT_TTL = 180;
const DEFAULT_RATE = 300000;
const STATE_KEY = "zeckassa-demo-state";

const DEMO_ADDRESS =
  "utest1ha80dvttmyy87nfdl4jgjqlpmwd3e66tq53tpxz75my06w985p3dl3k0xmsgh0ye9cvr86z3met06kqt0zqqlrkj43hwr7w5mspm2a78";
const DEMO_CONTACTS = {
  "Айдар": "utest1dgxp9ecyjckf62qra442g6dhhsgn6eer85eje7d279zjnyawqmh8dp70lrx82advlw5es3d5c3meyh39rc50c55xyeh6clmugg5hgwga",
  "Кофейня Достык": "utest1hyrg6enrj07vzm93hj8r469gfgp29rvkwqpsk3q5x6e4s60ur266sdwtaweyqqzs8dt79lsewekfecgzpe59zr2p97e3nqllkq9syluc",
  "Маша": "utest1523kueaeafz828u99ufhjg9jszcnstze8mp7m55jmrst4l8p3xasaysnepgpas2gw738zllugq4gp46recw5emw2vtdh0qh0jyqw7fpa",
};

class ApiError extends Error {
  constructor(msg, status = 400) { super(msg); this.status = status; }
}
const bail = (m, s) => { throw new ApiError(m, s); };

// ------------------------------------------------------------------ суммы (amount.rs)

function parseZec(input) {
  const s = String(input).trim().replace(/,/g, ".");
  const dot = s.indexOf(".");
  const int = dot < 0 ? s : s.slice(0, dot);
  const frac = dot < 0 ? "" : s.slice(dot + 1);
  const digits = (p) => /^[0-9]*$/.test(p);
  if ((int === "" && frac === "") || !digits(int) || !digits(frac)) bail("непонятная сумма: «" + input + "»");
  if (frac.length > 8) bail("в ZEC не больше 8 знаков после точки: «" + input + "»");
  if (int.length > 9) bail("слишком большая сумма: «" + input + "»");
  const zats = (int ? Number(int) : 0) * ZAT + (frac ? Number(frac.padEnd(8, "0")) : 0);
  if (zats === 0) bail("сумма должна быть больше нуля");
  if (zats > 21000000 * ZAT) bail("слишком большая сумма: «" + input + "»");
  return zats;
}

function fmtZec(zats) {
  const int = Math.floor(zats / ZAT), frac = zats % ZAT;
  if (frac === 0) return String(int);
  return int + "." + String(frac).padStart(8, "0").replace(/0+$/, "");
}

function kztToZats(kzt, rate) {
  if (!rate) bail("курс не задан");
  const z = (BigInt(kzt) * 100000000n + BigInt(rate) / 2n) / BigInt(rate);
  if (z === 0n) bail("сумма слишком маленькая");
  return Number(z);
}

// ------------------------------------------------------------------ адреса (address.rs, упрощённо)

const ADDR_PREFIXES = ["u1", "utest1", "zs1", "ztestsapling1", "t1", "t3", "tm", "t2", "tex1", "textest1"];

function looksLikeAddress(s) {
  s = s.trim();
  return s.length > 30 && /^[A-Za-z0-9]+$/.test(s) && ADDR_PREFIXES.some((p) => s.startsWith(p));
}

/** Сеть и тип по префиксу. В Rust-версии адрес полностью разбирает zcash_address. */
function checkAddress(s) {
  s = s.trim();
  if (!looksLikeAddress(s)) bail("это не адрес Zcash");
  if (/^(u1|zs1|t1|t3|tex1)/.test(s)) bail("адрес из основной сети (mainnet), а касса работает в тестовой сети (testnet)");
  if (/^(utest1|ztestsapling1)/.test(s)) return { shielded: true };
  return { shielded: false };
}

function short(s) {
  const c = Array.from(s);
  if (c.length <= 22) return s;
  return c.slice(0, 12).join("") + "…" + c.slice(-6).join("");
}

// ------------------------------------------------------------------ фразы (intent.rs)

const PAY_WORDS = ["оплат", "заплат", "плати", "скин", "кинь", "переве", "перевод", "отправ", "send", "pay", "transfer", "төле", "жібер", "аудар"];
const INVOICE_WORDS = ["выстав", "счет", "счёт", "invoice", "request", "запрос"];
const NOTE_MARKERS = ["за", "for", "на"];
const STOP_WORDS = ["мне", "пожалуйста", "плиз", "please", "по", "на", "to", "the", "my", "мой", "моей", "моему", "срочно", "сейчас", "ему", "ей", "им", "a", "an", "и", "чтобы", "zcash"];
const TENGE = ["тг", "тенге", "теңге", "kzt", "tenge", "₸"];

const isAlnum = (c) => /[\p{L}\p{N}]/u.test(c);
const isAlpha = (c) => /\p{L}/u.test(c);
const startsAny = (w, list) => list.some((p) => w.startsWith(p));
const words = (t) => t.split(/\s+/).filter(Boolean);

function clean(w) {
  const c = Array.from(w);
  const keep = (ch) => isAlnum(ch) || ch === ":";
  let a = 0, b = c.length;
  while (a < b && !keep(c[a])) a++;
  while (b > a && !keep(c[b - 1])) b--;
  return c.slice(a, b).join("");
}

function isTenge(w) {
  w = w.toLowerCase();
  return TENGE.some((t) => w === t || (w.startsWith(t) && t !== "тг") || w === "тг.");
}
const isCurrency = (w) => ["zec", "taz", "зек", "зэк", "таз"].some((p) => w.startsWith(p)) || isTenge(w);

function amountIn(word) {
  const c = Array.from(clean(word));
  while (c.length && isAlpha(c[c.length - 1])) c.pop();
  const t = c.join("");
  if (!/^[0-9.]/.test(t)) return null;
  try { return { text: t, zats: parseZec(t) }; } catch (_) { return null; }
}

function tengeAmount(ws, idx, amount) {
  const raw = ws[idx].toLowerCase();
  const suffix = raw.replace(/^[0-9.,]+/, "");
  const nxt = ws[idx + 1] !== undefined ? ws[idx + 1].replace(/[,.!]+$/, "").toLowerCase() : null;
  const marked = raw.includes("₸") || (suffix !== "" && isTenge(suffix)) || (nxt !== null && isTenge(nxt));
  if (!marked) return null;
  if (/^[0-9]+$/.test(amount) && Number(amount) > 0) return Number(amount);
  bail("сумму в тенге напиши целым числом, например 1500 тг");
}

function classify(text) {
  for (const w0 of words(text)) {
    const w = clean(w0).toLowerCase();
    if (startsAny(w, PAY_WORDS)) return "pay";
    if (startsAny(w, INVOICE_WORDS)) return "invoice";
  }
  return null;
}

const ENDINGS = ["ому", "ему", "ова", "ой", "ей", "ам", "ям", "ға", "ге", "қа", "ке", "у", "ю", "е", "а", "я", "ы", "и", "ь", "й"];
function stem(word) {
  const w = word.toLowerCase();
  for (const e of ENDINGS) {
    if (w.endsWith(e)) {
      const base = w.slice(0, w.length - e.length);
      if (Array.from(base).length >= 3) return base;
    }
  }
  return w;
}
function sameWord(a, b) {
  a = a.toLowerCase(); b = b.toLowerCase();
  if (a === b) return true;
  const sa = stem(a), sb = stem(b);
  return Array.from(sa).length >= 3 && Array.from(sb).length >= 3 && (sa === sb || sa.startsWith(sb) || sb.startsWith(sa));
}
function nameInText(name, text) {
  const ws = words(text).map(clean);
  const parts = words(name);
  return parts.length > 0 && parts.every((p) => ws.some((w) => sameWord(p, w)));
}

function rules(text, contacts) {
  const ws = words(text);
  if (!ws.length) bail("напиши, что сделать: например «выстави счёт на 0.05 за латте»");
  const action = classify(text);
  if (!action) bail("не понял, это счёт или перевод. Начни с «выстави счёт…» или «скинь…»");
  let amountIdx = -1, found = null;
  for (let i = 0; i < ws.length; i++) {
    const a = amountIn(ws[i]);
    if (a) { amountIdx = i; found = a; break; }
  }
  if (!found) bail("не вижу сумму: напиши её цифрами, например 0.05");
  const kzt = tengeAmount(ws, amountIdx, found.text);
  const zats = kzt !== null ? 0 : found.zats;

  let noteStart = ws.findIndex((w, i) => {
    const lw = clean(w).toLowerCase();
    return NOTE_MARKERS.includes(lw) && i !== amountIdx && !(lw === "на" && i + 1 === amountIdx);
  });
  if (noteStart >= 0 && !(noteStart > amountIdx || clean(ws[noteStart]).toLowerCase() !== "на")) noteStart = -1;
  const note = noteStart < 0 ? "" : ws.slice(noteStart + 1).map(clean)
    .filter((w) => w !== "" && !amountIn(w) && !isCurrency(w.toLowerCase())).join(" ");

  let recipient = null;
  if (action === "pay") {
    const head = ws.slice(0, noteStart < 0 ? ws.length : noteStart);
    const addr = ws.map(clean).find((w) => looksLikeAddress(w));
    if (addr) recipient = addr;
    else {
      let best = null;
      for (const c of contacts) {
        if (nameInText(c, head.join(" ")) && (best === null || words(c).length >= words(best).length)) best = c;
      }
      if (best) recipient = best;
      else {
        const w = head.map(clean).find((w) => {
          const lw = w.toLowerCase();
          return lw !== "" && !amountIn(w) && !isCurrency(lw) && !startsAny(lw, PAY_WORDS) && !startsAny(lw, INVOICE_WORDS)
            && !STOP_WORDS.includes(lw) && !lw.startsWith("inv:") && Array.from(w).every(isAlpha);
        });
        if (w) recipient = w;
      }
    }
    if (!recipient) bail("кому перевести? Напиши имя из контактов или адрес");
  }
  return { action, amount: found.text, zats, recipient, note, source: "правила", kzt };
}

// ------------------------------------------------------------------ счета (store.rs)

const now = () => Math.floor(Date.now() / 1000);
function newId() {
  const ABC = "23456789abcdefghjkmnpqrstuvwxyz";
  const r = crypto.getRandomValues(new Uint8Array(6));
  return Array.from(r, (b) => ABC[b % ABC.length]).join("");
}
function fakeTxid() {
  return Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) => b.toString(16).padStart(2, "0")).join("");
}
const utf8 = (s) => new TextEncoder().encode(s);

function memo(inv) {
  let m = Array.from("INV:" + inv.id + " " + inv.description);
  while (utf8(m.join("")).length > 512) m.pop();
  return m.join("").trimEnd();
}
function b64url(bytes) {
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
function pct(s) {
  return Array.from(utf8(s), (b) => {
    const c = String.fromCharCode(b);
    return /[A-Za-z0-9\-._~]/.test(c) ? c : "%" + b.toString(16).toUpperCase().padStart(2, "0");
  }).join("");
}
const uri = (inv) => "zcash:" + inv.address + "?amount=" + fmtZec(inv.zats) + "&memo=" + b64url(utf8(memo(inv))) + "&message=" + pct(inv.description);

function hasTag(m, id) {
  m = m.toLowerCase();
  const needle = "inv:" + id.toLowerCase();
  let i = m.indexOf(needle);
  while (i >= 0) {
    const before = i === 0 ? "" : m[i - 1];
    const after = m[i + needle.length] || "";
    if ((!before || !isAlnum(before)) && (!after || !isAlnum(after))) return true;
    i = m.indexOf(needle, i + 1);
  }
  return false;
}

function reconcile(invoices, incoming) {
  const newly = [];
  for (const inv of invoices) {
    const seen = new Set();
    const hits = incoming.filter((t) => hasTag(t.memo, inv.id) && !seen.has(t.txid) && seen.add(t.txid));
    if (!hits.length) continue;
    const wasPaid = inv.status === "paid";
    inv.paid_zats = hits.reduce((s, t) => s + t.zats, 0);
    inv.txids = hits.map((t) => t.txid);
    inv.confirmed = hits.every((t) => t.confirmed);
    inv.status = inv.paid_zats >= inv.zats ? "paid" : "partial";
    if (inv.status === "paid" && !wasPaid) { inv.paid_at = now(); newly.push(inv.id); }
  }
  return newly;
}

const invoiceView = (i) => ({
  id: i.id, amount: fmtZec(i.zats), zats: i.zats, description: i.description, status: i.status,
  paid_amount: fmtZec(i.paid_zats), confirmed: i.confirmed, txid: i.txids.length ? i.txids[i.txids.length - 1] : null,
  uri: uri(i), created: i.created, paid_at: i.paid_at, kzt: i.kzt, rate: i.rate, items: i.items,
});

// ------------------------------------------------------------------ состояние

function seedMenu() {
  return [["Латте", 1500], ["Капучино", 1400], ["Американо", 1100], ["Чай с молоком", 700], ["Самса", 800], ["Круассан", 1200], ["Бешбармак", 3500], ["Баурсаки", 600]]
    .map(([name, kzt]) => ({ id: newId(), name, kzt }));
}
function freshState() {
  return {
    wallet: { address: DEMO_ADDRESS, balance: 2 * ZAT, incoming: [] },
    contacts: { ...DEMO_CONTACTS },
    invoices: [], sent: [], drafts: {},
    menu: seedMenu(),
    rate: { kzt_per_zec: DEFAULT_RATE, updated: 0, source: "по умолчанию" },
  };
}

async function load() {
  try {
    const raw = localStorage.getItem(STATE_KEY);
    if (raw) return JSON.parse(raw);
  } catch (_) { /* испорченное состояние — начнём заново */ }
  return freshState();
}
async function save(st) {
  localStorage.setItem(STATE_KEY, JSON.stringify(st));
}

// Запросы выполняются по одному: чтение → изменение → запись.
let queue = Promise.resolve();
function withState(fn) {
  const run = queue.then(async () => {
    const st = await load();
    const out = await fn(st);
    await save(st);
    return out;
  });
  queue = run.catch(() => {});
  return run;
}

// ------------------------------------------------------------------ касса (agent.rs)

const contactNames = (st) => Object.keys(st.contacts).sort();

function priced(st, i) {
  if (i.kzt !== null) { i.zats = kztToZats(i.kzt, st.rate.kzt_per_zec); i.amount = fmtZec(i.zats); }
  return i;
}

function understand(st, text) {
  try {
    const i = rules(text, contactNames(st));
    if (i.kzt !== null) return priced(st, i);
  } catch (_) { /* ниже повторим и вернём ошибку */ }
  return rules(text, contactNames(st));
}

function newInvoice(st, zats, description, kzt, items) {
  description = description.trim() || "оплата";
  if (Array.from(description).length > 80) bail("описание слишком длинное (до 80 символов)");
  const inv = {
    id: newId(), zats, description, address: st.wallet.address, created: now(), status: "open", paid_zats: 0,
    txids: [], confirmed: false, paid_at: null, kzt: kzt ? kzt[0] : null, rate: kzt ? kzt[1] : null, items: items || [],
  };
  st.invoices.push(inv);
  return invoiceView(inv);
}
function invoiceKzt(st, kzt, description, items) {
  const rate = st.rate.kzt_per_zec;
  return newInvoice(st, kztToZats(kzt, rate), description, [kzt, rate], items);
}

function resolve(st, recipient) {
  if (looksLikeAddress(recipient)) return [short(recipient), recipient];
  for (const name of contactNames(st)) {
    if (nameInText(name, recipient) || nameInText(recipient, name)) return [name, st.contacts[name]];
  }
  bail("«" + recipient + "» нет в контактах. Добавь адрес в контакты или напиши адрес прямо во фразе");
}

function draft(st, i) {
  if (!i.recipient) bail("не указан получатель");
  const [toLabel, to] = resolve(st, i.recipient);
  const checked = checkAddress(to);
  const checks = [
    { label: "Адрес из тестовой сети", ok: true },
    { label: checked.shielded ? "Перевод скрытый: сумму и заметку никто не увидит" : "Адрес открытый: перевод будет виден всем", ok: checked.shielded },
    { label: "Не больше лимита " + fmtZec(MAX_ZATS) + " ZEC за раз", ok: i.zats <= MAX_ZATS },
    { label: "Хватает денег (с комиссией " + fmtZec(FEE) + " ZEC)", ok: st.wallet.balance >= i.zats + FEE },
    { label: "Сумма и получатель взяты из твоей фразы", ok: true },
  ];
  const d = {
    id: newId(), to_label: toLabel, to, to_short: short(to), zats: i.zats, amount: fmtZec(i.zats), fee: fmtZec(FEE),
    memo: Array.from(i.note).slice(0, 200).join(""), checks, blocked: checks.some((c) => !c.ok), expires: now() + DRAFT_TTL,
  };
  for (const [k, v] of Object.entries(st.drafts)) if (v.expires <= now()) delete st.drafts[k];
  st.drafts[d.id] = d;
  return d;
}

const sentView = (s) => ({ txid: s.txid, to_label: s.to_label, amount: fmtZec(s.zats), memo: s.memo, at: s.at, explorer: null });

function findInvoice(st, id) {
  return st.invoices.find((i) => i.id === id) || bail("нет счёта " + id, 404);
}

function poll(st) { return reconcile(st.invoices, st.wallet.incoming); }

function activity(st) {
  const ASTANA = 5 * 3600;
  const day = (t) => Math.floor((t + ASTANA) / 86400);
  const today = day(now());
  const events = [];
  for (const i of st.invoices) {
    const amount = fmtZec(i.zats);
    events.push({ kind: "created", at: i.created, title: i.description, amount, invoice: i.id });
    if (i.status === "paid" && i.paid_at) events.push({ kind: "paid", at: i.paid_at, title: i.description, amount, invoice: i.id });
  }
  for (const s of st.sent) events.push({ kind: "sent", at: s.at, title: s.to_label, amount: fmtZec(s.zats), invoice: null });
  const rank = (e) => (e.kind === "created" ? 1 : 0);
  events.sort((a, b) => b.at - a.at || rank(a) - rank(b));
  const paidToday = st.invoices.filter((i) => i.status === "paid" && i.paid_at && day(i.paid_at) === today);
  return {
    today_in: fmtZec(paidToday.reduce((s, i) => s + i.paid_zats, 0)),
    today_in_kzt: paidToday.reduce((s, i) => s + (i.kzt || 0), 0),
    today_paid: paidToday.length,
    open: st.invoices.filter((i) => i.status === "open" || i.status === "partial").length,
    sent_today: fmtZec(st.sent.filter((s) => day(s.at) === today).reduce((s, x) => s + x.zats, 0)),
    events: events.slice(0, 40),
  };
}

function menuView(st) { return { products: st.menu, rate: st.rate }; }

function setRate(st, v, source) {
  if (!(Number.isInteger(v) && v >= 1000 && v < 1000000000)) bail("курс должен быть от 1 000 до 1 000 000 000 ₸ за 1 ZEC");
  st.rate = { kzt_per_zec: v, updated: now(), source };
  return st.rate;
}

async function fetchRate() {
  let v;
  try {
    const r = await fetch("https://api.coingecko.com/api/v3/simple/price?ids=zcash&vs_currencies=kzt");
    v = await r.json();
  } catch (_) { bail("CoinGecko не отвечает"); }
  const x = v && v.zcash && v.zcash.kzt;
  if (typeof x !== "number") bail("CoinGecko вернул непонятный ответ");
  if (!(x >= 1000 && x < 1e9)) bail("странный курс от CoinGecko: " + x);
  return Math.round(x);
}

function qrSvg(text) {
  const q = qrcode(0, "M");
  q.addData(text, "Byte");
  q.make();
  const n = q.getModuleCount(), m = 4, size = n + m * 2;
  let d = "";
  for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (q.isDark(r, c)) d += "M" + (c + m) + " " + (r + m) + "h1v1h-1z";
  return '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ' + size + " " + size + '" width="320" height="320" shape-rendering="crispEdges">'
    + '<rect width="100%" height="100%" fill="#ffffff"/><path fill="#08090a" d="' + d + '"/></svg>';
}

// ------------------------------------------------------------------ маршруты (server.rs)

async function route(method, path, body) {
  // Перед показом меню и выставлением счёта в тенге курс должен быть свежим.
  if (path === "/api/menu" || path === "/api/checkout" || path === "/api/ask" || path === "/api/understand") await rateIfStale();
  let m;
  const get = method === "GET", post = method === "POST";
  if (get && path === "/api/status") return withState((st) => ({
    wallet: "demo", network: "testnet", address: st.wallet.address, address_short: short(st.wallet.address),
    balance: fmtZec(st.wallet.balance), max: fmtZec(MAX_ZATS), llm: false,
  }));
  if (post && path === "/api/understand") return withState((st) => understand(st, String(body.text || "")));
  if (post && path === "/api/ask") return withState((st) => {
    const i = understand(st, String(body.text || ""));
    const understood = { action: i.action, amount: i.amount, recipient: i.recipient, note: i.note, source: i.source, kzt: i.kzt, llm_note: null };
    if (i.action === "invoice") {
      const invoice = i.kzt !== null ? invoiceKzt(st, i.kzt, i.note, []) : newInvoice(st, i.zats, i.note, null, []);
      return { type: "invoice", invoice, understood };
    }
    return { type: "pay", draft: draft(st, i), understood };
  });
  if (path === "/api/invoices") {
    if (get) return withState((st) => st.invoices.map(invoiceView).reverse());
    if (post) return withState((st) => newInvoice(st, parseZec(String(body.amount || "")), String(body.description || ""), null, []));
  }
  if (get && (m = path.match(/^\/api\/invoices\/([^/]+)\/qr\.svg$/))) {
    const inv = await withState((st) => invoiceView(findInvoice(st, decodeURIComponent(m[1]))));
    return new Response(qrSvg(inv.uri), { headers: { "content-type": "image/svg+xml" } });
  }
  if (get && (m = path.match(/^\/api\/invoices\/([^/]+)$/))) return withState((st) => invoiceView(findInvoice(st, decodeURIComponent(m[1]))));
  if (post && (m = path.match(/^\/api\/invoices\/([^/]+)\/cancel$/))) return withState((st) => {
    const inv = findInvoice(st, decodeURIComponent(m[1]));
    if (inv.status === "paid") bail("счёт уже оплачен — отменить нельзя");
    if (inv.status === "partial") bail("по счёту уже пришла часть денег — отменить нельзя");
    inv.status = "cancelled";
    return invoiceView(inv);
  });
  if (post && (m = path.match(/^\/api\/invoices\/([^/]+)\/simulate$/))) return withState((st) => {
    const inv = findInvoice(st, decodeURIComponent(m[1]));
    const left = Math.max(0, inv.zats - inv.paid_zats);
    if (left > 0) {
      st.wallet.balance += left;
      st.wallet.incoming.push({ txid: fakeTxid(), zats: left, memo: memo(inv), confirmed: true });
      poll(st);
    }
    return invoiceView(inv);
  });
  if (get && path === "/api/activity") return withState((st) => { poll(st); return activity(st); });
  if (post && (m = path.match(/^\/api\/drafts\/([^/]+)\/send$/))) return withState((st) => {
    const id = decodeURIComponent(m[1]);
    const d = st.drafts[id];
    if (!d) bail("черновик устарел или уже отправлен — повтори фразу");
    delete st.drafts[id];
    if (d.expires < now()) bail("черновик устарел — повтори фразу");
    if (d.blocked) bail("этот перевод заблокирован проверками");
    if (!checkAddress(d.to).shielded) bail("открытые адреса запрещены");
    if (d.zats > MAX_ZATS) bail("сумма больше лимита");
    const need = d.zats + FEE;
    if (st.wallet.balance < need) bail("не хватает денег: на счету " + fmtZec(st.wallet.balance) + ", нужно " + fmtZec(need));
    st.wallet.balance -= need;
    const s = { txid: fakeTxid(), to_label: d.to_label, to: d.to, zats: d.zats, memo: d.memo, at: now() };
    st.sent.push(s);
    return sentView(s);
  });
  if (get && path === "/api/sent") return withState((st) => st.sent.map(sentView).reverse());
  if (path === "/api/contacts") {
    if (get) return withState((st) => contactNames(st).map((name) => ({ name, short: short(st.contacts[name]), address: st.contacts[name] })));
    if (post) return withState((st) => {
      const name = String(body.name || "").trim();
      if (!name || Array.from(name).length > 40) bail("имя от 1 до 40 символов");
      checkAddress(String(body.address || ""));
      st.contacts[name] = String(body.address).trim();
      return { ok: true };
    });
  }
  if (path === "/api/menu") {
    if (get) return withState((st) => menuView(st));
    if (post) return withState((st) => {
      const name = String(body.name || "").trim();
      const kzt = Number(body.kzt);
      if (!name || Array.from(name).length > 40) bail("название: от 1 до 40 символов");
      if (!Number.isInteger(kzt) || kzt <= 0 || kzt > 10000000) bail("цена в тенге: от 1 до 10 000 000");
      st.menu.push({ id: newId(), name, kzt });
      return menuView(st);
    });
  }
  if (post && (m = path.match(/^\/api\/menu\/([^/]+)\/delete$/))) return withState((st) => {
    const id = decodeURIComponent(m[1]);
    st.menu = st.menu.filter((p) => p.id !== id);
    return menuView(st);
  });
  if (post && path === "/api/rate") return withState((st) => setRate(st, Number(body.kzt_per_zec), "вручную"));
  if (post && path === "/api/rate/refresh") {
    const v = await fetchRate();
    return withState((st) => setRate(st, v, "CoinGecko"));
  }
  if (post && path === "/api/checkout") return withState((st) => {
    const lines = [];
    for (const it of body.items || []) {
      const qty = Number(it.qty);
      if (!Number.isInteger(qty) || qty === 0 || qty > 99) bail("количество от 1 до 99");
      const p = st.menu.find((p) => p.id === it.id) || bail("этого товара уже нет в меню");
      lines.push({ name: p.name, qty, kzt: p.kzt });
    }
    if (!lines.length) bail("заказ пустой: выбери что-нибудь из меню");
    let desc = lines.map((l) => (l.qty > 1 ? l.name + " ×" + l.qty : l.name)).join(", ");
    if (Array.from(desc).length > 80) desc = Array.from(desc).slice(0, 78).join("") + "…";
    const total = lines.reduce((s, l) => s + l.kzt * l.qty, 0);
    return invoiceKzt(st, total, desc, lines);
  });
  bail("нет такого адреса API: " + method + " " + path, 404);
}

async function handle(method, url, rawBody) {
  let body = {};
  if (method === "POST" && rawBody) { try { body = JSON.parse(rawBody); } catch (_) { body = {}; } }
  try {
    const out = await route(method, url.pathname, body);
    if (out instanceof Response) return out;
    return new Response(JSON.stringify(out), { headers: { "content-type": "application/json; charset=utf-8" } });
  } catch (e) {
    const status = e instanceof ApiError ? e.status : 500;
    return new Response(JSON.stringify({ error: e.message }), { status, headers: { "content-type": "application/json; charset=utf-8" } });
  }
}

// Курс обновляется сам: при открытии кассы и затем не реже раза в 2 минуты.
// Если CoinGecko недоступен, остаётся последний сохранённый курс.
const RATE_EVERY = 120;
let rateJob = null;
function autoRate() {
  if (rateJob) return rateJob;
  rateJob = fetchRate()
    .then((v) => withState((st) => setRate(st, v, "CoinGecko")))
    .catch(() => null)
    .finally(() => { rateJob = null; });
  return rateJob;
}
async function rateIfStale() {
  let st;
  try { st = JSON.parse(localStorage.getItem(STATE_KEY) || "null"); } catch (_) { st = null; }
  const updated = st && st.rate && st.rate.source === "CoinGecko" ? st.rate.updated : 0;
  if (now() - updated > RATE_EVERY) await autoRate();
}

// fetch("/api/...") → ответ демо-кассы; остальные запросы (CoinGecko) идут в сеть как обычно.
const realFetch = window.fetch.bind(window);
window.fetch = (input, opts = {}) => {
  const url = new URL(typeof input === "string" ? input : input.url, location.href);
  if (url.origin === location.origin && url.pathname.startsWith("/api/")) {
    return handle((opts.method || "GET").toUpperCase(), url, opts.body);
  }
  return realFetch(input, opts);
};

// QR-код касса берёт картинкой <img src="/api/invoices/<id>/qr.svg">: рисуем его здесь же.
const srcProp = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, "src");
Object.defineProperty(HTMLImageElement.prototype, "src", {
  configurable: true,
  enumerable: srcProp.enumerable,
  get() { return srcProp.get.call(this); },
  set(v) {
    const url = typeof v === "string" ? new URL(v, location.href) : null;
    if (url && url.origin === location.origin && /^\/api\/invoices\/[^/]+\/qr\.svg$/.test(url.pathname)) {
      handle("GET", url).then((r) => (r.ok ? r.text() : null)).then((svg) => {
        if (svg) srcProp.set.call(this, "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg));
      });
      return;
    }
    srcProp.set.call(this, v);
  },
});

// Плашка «это демо»: тонкая строка под шапкой кассы.
function banner() {
  if (location.pathname !== "/" && location.pathname !== "/index.html") return;
  const css = document.createElement("style");
  css.textContent =
    ".demo-note{display:flex;align-items:center;justify-content:center;gap:12px;flex-wrap:wrap;padding:8px 16px;" +
    "background:#fdf3dc;border-bottom:1px solid rgba(28,27,24,.09);color:#8a5d00;font:400 14px/1.4 Inter,system-ui,sans-serif;text-align:center}" +
    ".demo-note button{background:none;border:0;padding:0;color:inherit;font:inherit;font-weight:500;text-decoration:underline;cursor:pointer;white-space:nowrap}";
  document.head.append(css);
  const bar = document.createElement("div");
  bar.className = "demo-note";
  bar.setAttribute("role", "note");
  const text = document.createElement("span");
  text.textContent = "Демо в браузере: деньги не переводятся";
  const reset = document.createElement("button");
  reset.type = "button";
  reset.textContent = "Сбросить демо";
  reset.addEventListener("click", () => {
    localStorage.removeItem(STATE_KEY);
    location.hash = "";
    location.reload();
  });
  bar.append(text, reset);
  const slot = document.getElementById("demoSlot");
  if (slot) slot.replaceWith(bar);
  else document.body.prepend(bar);
}
setInterval(autoRate, RATE_EVERY * 1000);
if (document.body) banner();
else document.addEventListener("DOMContentLoaded", banner);
})();
