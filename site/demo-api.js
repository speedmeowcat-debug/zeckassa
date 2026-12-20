"use strict";
// ZecKassa — браузерное демо для статического хостинга (Vercel).
//
// Скрипт подменяет fetch для адресов /api/... и отвечает так же, как Rust-сервер (src/server.rs),
// но всё живёт в браузере: демо-кошелёк, счета, меню и курс хранятся в localStorage.
// Деньги не переводятся, транзакции ненастоящие. Настоящий testnet — только в Rust-версии
// (`cargo run -- --wallet zingo serve`). Логика повторяет src/intent.rs, src/store.rs,
// src/agent.rs. Касса только принимает оплату: переводов людям нет ни здесь, ни в Rust.

(() => {
const ZAT = 100000000;
// Как в src/agent.rs: курс для новой суммы не старше минуты; без рынка годится курс до 5 минут;
// подтвердить сумму можно 90 секунд; сумма счёта в тенге действует 5 минут; оплата
// в пределах 2 минут после срока не считается поздней.
const DEMO_RATE = 300000;
const DEMO_SOURCE = "демо-курс";
const RATE_FRESH = 60, RATE_MAX_AGE = 300, QUOTE_TTL = 90, INVOICE_TTL = 300, GRACE = 120;
const STATE_KEY = "zeckassa-demo-state";

const DEMO_ADDRESS =
  "utest1ha80dvttmyy87nfdl4jgjqlpmwd3e66tq53tpxz75my06w985p3dl3k0xmsgh0ye9cvr86z3met06kqt0zqqlrkj43hwr7w5mspm2a78";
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

function short(s) {
  const c = Array.from(s);
  if (c.length <= 22) return s;
  return c.slice(0, 12).join("") + "…" + c.slice(-6).join("");
}

// ------------------------------------------------------------------ фразы (intent.rs)

const TRANSFER_WORDS = ["оплат", "заплат", "плати", "скин", "кинь", "переве", "перевод", "отправ", "send", "pay", "transfer", "төле", "жібер", "аудар"];
const INVOICE_WORDS = ["выстав", "счет", "счёт", "invoice", "request", "запрос", "шот"];
const NOTE_MARKERS = ["за", "for", "на"];
const TRANSFER_REFUSED = "касса только принимает оплату: переводы людям в ней не делаются. Чтобы выставить счёт, напиши например «счёт на 1500 тг за латте»";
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

// Какое ключевое слово первое: «выстави счёт» — счёт, «скинь…», «оплати счёт» — перевод.
function firstKeyword(text) {
  for (const w0 of words(text)) {
    const w = clean(w0).toLowerCase();
    if (startsAny(w, TRANSFER_WORDS)) return "transfer";
    if (startsAny(w, INVOICE_WORDS)) return "invoice";
  }
  return null;
}

const NEGATIONS = ["не", "нельзя", "ненадо", "not", "don't", "dont", "never", "емес"];
const negated = (ws) => ws.some((w) => NEGATIONS.includes(clean(w).toLowerCase().replace("’", "'")));

// «1 500 тг», «30 000 ₸» → «1500», «30000»
function joinDigitGroups(text) {
  const out = [];
  let open = false; // «1 500» ещё может продолжиться: «000»
  for (const w of words(text)) {
    const d = (w.match(/^[0-9]*/) || [""])[0].length;
    const group = d === 3 && !/[0-9.,]/.test(w.slice(3));
    const prev = out[out.length - 1];
    if (prev !== undefined && group && (open || /^[0-9]{1,3}$/.test(prev))) { out[out.length - 1] = prev + w; open = d === w.length; continue; }
    out.push(w);
    open = false;
  }
  return out;
}

function hasCurrency(ws, i) {
  const raw = clean(ws[i]).toLowerCase();
  const suffix = raw.replace(/^[0-9.,]+/, "");
  return ws[i].includes("₸") || (suffix !== "" && isCurrency(suffix)) || (ws[i + 1] !== undefined && isCurrency(clean(ws[i + 1]).toLowerCase()));
}

// Какое число — сумма: с валютой, потом после «на», иначе единственное до «за». Иначе переспросить.
function pickAmount(ws) {
  const noteAt = ws.findIndex((w) => ["за", "for"].includes(clean(w).toLowerCase()));
  const all = [];
  ws.forEach((w, i) => { const a = amountIn(w); if (a) all.push({ ...a, i }); });
  const cur = all.filter((n) => hasCurrency(ws, n.i));
  if (cur.length === 1) return cur[0];
  if (cur.length > 1) bail("во фразе несколько сумм: оставь одну");
  const nums = all.filter((n) => noteAt < 0 || n.i < noteAt);
  if (!nums.length) bail("не вижу сумму: напиши её цифрами, например 0.05 или 1500 тг");
  // в счёте число без валюты прямо перед словом («на 2 латте») — количество, а не сумма
  if (nums.length === 1) {
    const next = ws[nums[0].i + 1] !== undefined ? clean(ws[nums[0].i + 1]).toLowerCase() : "";
    if (/^\p{L}/u.test(next) && !["за", "for"].includes(next)) bail("не понял, «" + ws[nums[0].i] + "» — это сумма или количество? Добавь валюту: например 0.01 ZEC или 3000 тг");
  }
  const na = nums.filter((n) => n.i > 0 && ["на", "on"].includes(clean(ws[n.i - 1]).toLowerCase()));
  if (na.length === 1) return na[0];
  if (nums.length === 1) return nums[0];
  bail("не понял, какое число — сумма. Добавь валюту: например 0.01 ZEC или 3000 тг");
}
function rules(text) {
  const ws = joinDigitGroups(text);
  if (!ws.length) bail("напиши, на какую сумму счёт: например «счёт на 1500 тг за латте»");
  const kw = firstKeyword(text);
  if (kw === "transfer") bail(TRANSFER_REFUSED);
  if (negated(ws)) bail("во фразе есть «не»: ничего не делаю. Напиши, что сделать, без отрицания");
  if (startsAny(clean(ws[0]).toLowerCase(), ["отмен", "cancel", "стоп", "stop"])) bail("фразой ничего не отменяю. Счёт отменяется крестиком на его карточке");
  if (ws.some((w) => /^[^\p{L}\p{N}\-−–]*[-−–][0-9]/u.test(w))) bail("сумма не может быть отрицательной");
  const found = pickAmount(ws);
  const amountIdx = found.i;
  // без слова «счёт» сумма должна быть с валютой: «латте 1500 тг» — да, «привет 5» — нет
  if (kw === null && !hasCurrency(ws, amountIdx)) bail("не понял фразу. Начни со «счёт на…»: например «счёт на 1500 тг за латте»");
  const kzt = tengeAmount(ws, amountIdx, found.text);
  const zats = kzt !== null ? 0 : found.zats;

  let noteStart = ws.findIndex((w, i) => {
    const lw = clean(w).toLowerCase();
    return NOTE_MARKERS.includes(lw) && i !== amountIdx && !(lw === "на" && i + 1 === amountIdx);
  });
  if (noteStart >= 0 && !(noteStart > amountIdx || clean(ws[noteStart]).toLowerCase() !== "на")) noteStart = -1;
  // сумму и валюту из заметки убираем, количество («2 латте») оставляем
  const noteWords = noteStart < 0 ? [] : ws.map((w, j) => [w, j]).slice(noteStart + 1)
    .filter(([w, j]) => j !== amountIdx && !isCurrency(clean(w).toLowerCase())).map(([w]) => clean(w)).filter((w) => w !== "");
  while (noteWords.length && ["на", "on"].includes(noteWords[noteWords.length - 1].toLowerCase())) noteWords.pop();
  // по-казахски «за что» стоит перед «үшін»: «латте үшін 1500 тг шот»
  const ushin = ws.findIndex((w) => clean(w).toLowerCase() === "үшін");
  if (noteStart < 0 && ushin >= 0) {
    ws.slice(0, ushin).forEach((w, j) => {
      const lw = clean(w).toLowerCase();
      if (j !== amountIdx && lw && !isCurrency(lw) && !startsAny(lw, INVOICE_WORDS)) noteWords.push(clean(w));
    });
  }
  return { amount: found.text, zats, note: noteWords.join(" "), source: "правила", kzt };
}

// ------------------------------------------------------------------ счета (store.rs)

// Сдвиг часов демо, чтобы показать истечение срока без ожидания: zeckassaDemo.later(300).
let skew = Number(sessionStorage.getItem("zeckassa-demo-skew")) || 0;
const now = () => Math.floor(Date.now() / 1000) + skew;
function newId() {
  const ABC = "23456789abcdefghjkmnpqrstuvwxyz";
  const r = crypto.getRandomValues(new Uint8Array(6));
  return Array.from(r, (b) => ABC[b % ABC.length]).join("");
}
function fakeTxid() {
  return Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) => b.toString(16).padStart(2, "0")).join("");
}
const utf8 = (s) => new TextEncoder().encode(s);

function ensureQuotes(inv) {
  if (!inv.quotes || !inv.quotes.length) {
    inv.quotes = [{ v: 1, zats: inv.zats, kzt: inv.kzt, rate: inv.rate, rate_at: null, issued: inv.created, expires: null }];
    inv.version = 1;
    inv.payments = inv.payments || [];
  }
}
const quoteOf = (inv, v) => inv.quotes.find((q) => q.v === v);
const active = (inv) => quoteOf(inv, inv.version);
const tag = (inv) => (inv.version <= 1 ? "INV:" + inv.id : "INV:" + inv.id + "-" + inv.version);
function memo(inv) {
  let m = Array.from(tag(inv) + " " + inv.description);
  while (utf8(m.join("")).length > 512) m.pop();
  return m.join("").trimEnd();
}
function statusAt(inv, t) {
  const e = active(inv) && active(inv).expires;
  return inv.status === "open" && e && t > e ? "expired" : inv.status;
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
// Остаток по действующей версии: после частичной оплаты QR просит только его.
function due(inv) {
  const got = (inv.payments || []).filter((p) => p.v === inv.version || !inv.quotes.some((q) => q.v === p.v)).reduce((a, p) => a + p.zats, 0);
  return Math.max(0, inv.zats - got);
}
const uri = (inv) => "zcash:" + inv.address + "?amount=" + fmtZec(due(inv) || inv.zats) + "&memo=" + b64url(utf8(memo(inv))) + "&message=" + pct(inv.description);

// Метка INV:<номер> или INV:<номер>-<версия>; первая метка в заметке — единственная.
function parseTag(memoText) {
  const m = memoText.toLowerCase();
  let i = m.indexOf("inv:");
  for (; i >= 0; i = m.indexOf("inv:", i + 1)) {
    if (i > 0 && isAlnum(m[i - 1])) continue;
    const rest = m.slice(i + 4);
    const id = (rest.match(/^[a-z0-9]+/) || [""])[0];
    if (!id) continue;
    let tail = rest.slice(id.length), v = 1;
    if (tail[0] === "-") {
      const d = (tail.slice(1).match(/^[0-9]+/) || [""])[0];
      if (!d || Number(d) < 1) continue;
      v = Number(d);
      tail = tail.slice(1 + d.length);
    }
    if (tail && isAlnum(tail[0])) continue;
    return [id, v];
  }
  return null;
}

// Каждая версия — отдельное предложение на полную сумму. Оплачен счёт той версией, что первой
// набрала свою сумму; остальное — переплата к возврату. Повтор txid не засчитывается.
function settle(inv, t) {
  const wasPaid = inv.status === "paid";
  const ps = inv.payments;
  inv.paid_zats = ps.reduce((s, p) => s + p.zats, 0);
  inv.txids = ps.map((p) => p.txid);
  inv.confirmed = ps.length > 0 && ps.every((p) => p.confirmed);
  const sums = {};
  let done = null;
  for (const p of [...ps].sort((a, b) => a.seen - b.seen)) {
    const v = p.v; // метка несуществующей версии к оплате не засчитывается
    if (!quoteOf(inv, v)) continue;
    sums[v] = (sums[v] || 0) + p.zats;
    if (!done && sums[v] >= quoteOf(inv, v).zats) done = [v, p.seen];
  }
  if (done) {
    const q = quoteOf(inv, done[0]);
    inv.status = "paid";
    inv.paid_version = done[0];
    inv.extra_zats = inv.paid_zats - q.zats;
    inv.late = !!(q.expires && done[1] > q.expires + GRACE);
    if (!wasPaid) inv.paid_at = t;
  } else {
    inv.paid_version = null; inv.extra_zats = 0; inv.late = false; inv.paid_at = null;
    inv.status = ps.length ? "partial" : inv.cancelled ? "cancelled" : "open";
  }
  if (inv.status === "open" && active(inv).expires && t > active(inv).expires) inv.status = "expired";
  return inv.status === "paid" && !wasPaid;
}

function reconcile(invoices, incoming) {
  const t = now(), used = new Set(), byId = {}, newly = [];
  for (const x of incoming) {
    const tg = parseTag(x.memo);
    if (!tg || used.has(x.txid)) continue;
    used.add(x.txid);
    (byId[tg[0]] = byId[tg[0]] || []).push([x, tg[1]]);
  }
  // txid, уже засчитанный одному счёту, другому не засчитывается
  const owner = {};
  for (const inv of invoices) for (const p of inv.payments || []) owner[p.txid] = inv.id;
  for (const inv of invoices) {
    ensureQuotes(inv);
    for (const [x, v] of byId[inv.id.toLowerCase()] || []) {
      if (owner[x.txid] && owner[x.txid] !== inv.id) continue;
      const p = inv.payments.find((p) => p.txid === x.txid);
      if (p) p.confirmed = x.confirmed;
      else inv.payments.push({ txid: x.txid, zats: x.zats, v, seen: t, confirmed: x.confirmed });
    }
    if (settle(inv, t)) newly.push(inv.id);
  }
  return newly;
}

function invoiceView(i) {
  ensureQuotes(i);
  const t = now(), status = statusAt(i, t), q = active(i);
  return {
    id: i.id, amount: fmtZec(i.zats), zats: i.zats, description: i.description, status,
    paid_amount: fmtZec(i.paid_zats), confirmed: i.confirmed, txid: i.txids.length ? i.txids[i.txids.length - 1] : null,
    uri: uri(i), created: i.created, paid_at: i.paid_at, kzt: i.kzt, rate: i.rate, items: i.items,
    version: i.version, rate_at: q.rate_at, expires: q.expires, expires_in: q.expires ? Math.max(0, q.expires - t) : null,
    qr: status === "open" || status === "partial" ? "/api/invoices/" + i.id + "/qr.svg?v=" + i.version + "&due=" + due(i) : null,
    due_amount: fmtZec(due(i)),
    paid_version: i.paid_version || null, late: !!i.late, extra_amount: i.extra_zats > 0 ? fmtZec(i.extra_zats) : null,
    cancelled: !!i.cancelled,
  };
}

// ------------------------------------------------------------------ состояние

function seedMenu() {
  return [["Латте", 1500], ["Капучино", 1400], ["Американо", 1100], ["Чай с молоком", 700], ["Самса", 800], ["Круассан", 1200], ["Бешбармак", 3500], ["Баурсаки", 600]]
    .map(([name, kzt]) => ({ id: newId(), name, kzt }));
}
function freshState() {
  return {
    wallet: { address: DEMO_ADDRESS, balance: 2 * ZAT, incoming: [] },
    invoices: [],
    menu: seedMenu(),
    rate: { kzt_per_zec: 0, updated: 0, source: "" },
    quotes: {},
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

function priced(st, i) {
  if (i.kzt !== null) { i.zats = kztToZats(i.kzt, marketRate(st).kzt_per_zec); i.amount = fmtZec(i.zats); }
  return i;
}

function understand(st, text) {
  const i = rules(text);
  return i.kzt !== null ? priced(st, i) : i;
}

// Курс для новой суммы: рыночный не старше минуты (его заранее подтягивает rateIfStale),
// иначе рыночный до 5 минут; без рынка — подписанный демо-курс (в реальной кассе — отказ).
function marketRate(st) {
  const r = st.rate, t = now();
  if (r.source === "CoinGecko" && r.kzt_per_zec && t - r.updated <= RATE_MAX_AGE) return r;
  return { kzt_per_zec: DEMO_RATE, updated: t, source: DEMO_SOURCE };
}

function newInvoice(st, description, q, items) {
  description = description.trim() || "оплата";
  if (Array.from(description).length > 80) bail("описание слишком длинное (до 80 символов)");
  const t = now();
  q = { ...q, v: 1, issued: t };
  const inv = {
    id: newId(), zats: q.zats, description, address: st.wallet.address, created: t, status: "open", paid_zats: 0,
    txids: [], confirmed: false, paid_at: null, kzt: q.kzt, rate: q.rate, items: items || [],
    version: 1, quotes: [q], payments: [], cancelled: false, paid_version: null, late: false, extra_zats: 0,
  };
  st.invoices.push(inv);
  return inv;
}
// Счёт в ZEC: без курса и без срока.
function invoiceZec(st, zats, description) {
  if (!zats) bail("сумма должна быть больше нуля");
  return invoiceView(newInvoice(st, description, { zats, kzt: null, rate: null, rate_at: null, expires: null }, []));
}

function newQuote(st, kzt, description, items, invoice) {
  const rate = marketRate(st), t = now();
  const p = { id: newId(), kzt, description, items, invoice, rate, zats: kztToZats(kzt, rate.kzt_per_zec), confirm_by: t + QUOTE_TTL };
  st.quotes = st.quotes || {};
  for (const [k, v] of Object.entries(st.quotes)) if (v.confirm_by + QUOTE_TTL <= t) delete st.quotes[k];
  st.quotes[p.id] = p;
  const prev = invoice ? findInvoice(st, invoice).zats : null;
  return {
    id: p.id, kzt, description, kzt_per_zec: rate.kzt_per_zec, rate_source: rate.source, rate_at: rate.updated,
    rate_age: Math.max(0, t - rate.updated), demo_rate: rate.source !== "CoinGecko", zats: p.zats, amount: fmtZec(p.zats),
    confirm_in: QUOTE_TTL, invoice_ttl: INVOICE_TTL, invoice: invoice || null, previous_amount: prev === null ? null : fmtZec(prev),
  };
}

// Кассир подтвердил. Котировка устарела — сумма не подменяется, а приходит новая на подтверждение.
function confirm(st, quoteId, invoice) {
  const p = (st.quotes || {})[quoteId] || bail("котировка устарела, нажми «Перейти к оплате» ещё раз", 409);
  delete st.quotes[quoteId];
  if ((p.invoice || null) !== (invoice || null)) bail("котировка относится к другому счёту", 409);
  const t = now();
  if (t > p.confirm_by) return { type: "stale", quote: newQuote(st, p.kzt, p.description, p.items, p.invoice) };
  const q = { zats: p.zats, kzt: p.kzt, rate: p.rate.kzt_per_zec, rate_at: p.rate.updated, issued: t, expires: t + INVOICE_TTL };
  if (!p.invoice) return { type: "invoice", invoice: invoiceView(newInvoice(st, p.description, q, p.items)) };
  poll(st); // вдруг по старому QR уже пришли деньги
  const inv = findInvoice(st, p.invoice);
  ensureQuotes(inv);
  if (statusAt(inv, t) !== "expired") bail("обновить можно только истёкший счёт, по которому ещё не пришли деньги");
  q.v = Math.max(...inv.quotes.map((x) => x.v)) + 1;
  inv.quotes.push(q);
  Object.assign(inv, { version: q.v, zats: q.zats, kzt: q.kzt, rate: q.rate, status: "open" });
  return { type: "invoice", invoice: invoiceView(inv) };
}

function orderLines(st, items) {
  const lines = [];
  for (const it of items || []) {
    const qty = Number(it.qty);
    if (!Number.isInteger(qty) || qty === 0 || qty > 99) bail("количество от 1 до 99");
    const p = st.menu.find((p) => p.id === it.id) || bail("этого товара уже нет в меню");
    lines.push({ name: p.name, qty, kzt: p.kzt });
  }
  if (!lines.length) bail("заказ пустой: выбери что-нибудь из меню");
  return lines;
}
function describe(lines) {
  const d = lines.map((l) => (l.qty > 1 ? l.name + " ×" + l.qty : l.name)).join(", ");
  return Array.from(d).length > 80 ? Array.from(d).slice(0, 78).join("") + "…" : d;
}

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
    if (i.status === "paid" && i.paid_at) events.push({ kind: "paid", at: i.paid_at, title: i.description, amount: fmtZec(i.paid_zats), invoice: i.id });
  }
  const rank = (e) => (e.kind === "created" ? 1 : 0);
  events.sort((a, b) => b.at - a.at || rank(a) - rank(b));
  const paidToday = st.invoices.filter((i) => i.status === "paid" && i.paid_at && day(i.paid_at) === today);
  return {
    today_in: fmtZec(paidToday.reduce((s, i) => s + i.paid_zats, 0)),
    today_in_kzt: paidToday.reduce((s, i) => s + (i.kzt || 0), 0),
    today_paid: paidToday.length,
    open: st.invoices.filter((i) => ["open", "partial", "expired"].includes(statusAt(i, now()))).length,
    events: events.slice(0, 40),
  };
}

function menuView(st) {
  return { products: st.menu, rate: st.rate.kzt_per_zec ? st.rate : { kzt_per_zec: DEMO_RATE, updated: 0, source: DEMO_SOURCE } };
}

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

async function route(method, path, body, query) {
  // Новая сумма в тенге считается по курсу не старше минуты.
  if (["/api/quote", "/api/ask", "/api/understand"].includes(path) || /\/quote$/.test(path)) await rateIfStale(RATE_FRESH);
  if (path === "/api/menu") await rateIfStale(RATE_EVERY);
  let m;
  const get = method === "GET", post = method === "POST";
  if (get && path === "/api/mode") return { demo: true };
  if (get && path === "/api/status") return withState((st) => ({
    wallet: "demo", network: "testnet", address: st.wallet.address, address_short: short(st.wallet.address),
    balance: fmtZec(st.wallet.balance), llm: false,
  }));
  if (post && path === "/api/understand") return withState((st) => understand(st, String(body.text || "")));
  if (post && path === "/api/ask") return withState((st) => {
    const i = understand(st, String(body.text || ""));
    const understood = { amount: i.amount, note: i.note, source: i.source, kzt: i.kzt, llm_note: null };
    if (i.kzt !== null) return { type: "quote", quote: newQuote(st, i.kzt, i.note.trim() || "оплата", [], null), understood };
    return { type: "invoice", invoice: invoiceZec(st, i.zats, i.note), understood };
  });
  if (path === "/api/invoices") {
    if (get) return withState((st) => st.invoices.map(invoiceView).reverse());
    if (post) return withState((st) => invoiceZec(st, parseZec(String(body.amount || "")), String(body.description || "")));
  }
  // QR только действующей версии неистёкшего счёта
  if (get && (m = path.match(/^\/api\/invoices\/([^/]+)\/qr\.svg$/))) {
    const inv = await withState((st) => invoiceView(findInvoice(st, decodeURIComponent(m[1]))));
    if (inv.status === "expired") bail("срок счёта истёк: QR недействителен", 410);
    if (!inv.qr) bail("по этому счёту QR больше не показываем", 410);
    const v = query.get("v");
    if (v && Number(v) !== inv.version) bail("версия QR устарела: у счёта уже версия " + inv.version, 409);
    return new Response(qrSvg(inv.uri), { headers: { "content-type": "image/svg+xml", "cache-control": "no-store" } });
  }
  if (post && (m = path.match(/^\/api\/invoices\/([^/]+)\/quote$/))) return withState((st) => {
    const inv = findInvoice(st, decodeURIComponent(m[1]));
    if (!inv.kzt) bail("счёт в ZEC не зависит от курса, его сумма не меняется");
    ensureQuotes(inv);
    if (statusAt(inv, now()) !== "expired") bail("обновить можно только истёкший счёт, по которому ещё не пришли деньги");
    return newQuote(st, inv.kzt, inv.description, inv.items, inv.id);
  });
  if (post && (m = path.match(/^\/api\/invoices\/([^/]+)\/renew$/))) return withState((st) => confirm(st, String(body.quote_id || ""), decodeURIComponent(m[1])));
  if (get && (m = path.match(/^\/api\/invoices\/([^/]+)$/))) return withState((st) => invoiceView(findInvoice(st, decodeURIComponent(m[1]))));
  if (post && (m = path.match(/^\/api\/invoices\/([^/]+)\/cancel$/))) return withState((st) => {
    const inv = findInvoice(st, decodeURIComponent(m[1]));
    if (inv.status === "paid") bail("счёт уже оплачен — отменить нельзя");
    if (inv.status === "partial") bail("по счёту уже пришла часть денег — отменить нельзя");
    inv.status = "cancelled";
    inv.cancelled = true;
    return invoiceView(inv);
  });
  if (post && (m = path.match(/^\/api\/invoices\/([^/]+)\/simulate$/))) return withState((st) => {
    const inv = findInvoice(st, decodeURIComponent(m[1]));
    ensureQuotes(inv);
    const s = statusAt(inv, now());
    if (s === "expired") bail("срок счёта истёк: обнови его по текущему курсу");
    if (s !== "open" && s !== "partial") return invoiceView(inv);
    const left = due(inv);
    if (left > 0) {
      st.wallet.balance += left;
      st.wallet.incoming.push({ txid: fakeTxid(), zats: left, memo: memo(inv), confirmed: true });
      poll(st);
    }
    return invoiceView(inv);
  });
  if (get && path === "/api/activity") return withState((st) => { poll(st); return activity(st); });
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
  if (post && path === "/api/rate/refresh") {
    const v = await fetchRate();
    return withState((st) => setRate(st, v, "CoinGecko"));
  }
  if (post && path === "/api/quote") return withState((st) => {
    const lines = orderLines(st, body.items);
    return newQuote(st, lines.reduce((s, l) => s + l.kzt * l.qty, 0), describe(lines), lines, null);
  });
  if (post && path === "/api/checkout") return withState((st) => confirm(st, String(body.quote_id || ""), null));
  bail("нет такого адреса API: " + method + " " + path, 404);
}

async function handle(method, url, rawBody) {
  let body = {};
  if (method === "POST" && rawBody) { try { body = JSON.parse(rawBody); } catch (_) { body = {}; } }
  try {
    const out = await route(method, url.pathname, body, url.searchParams);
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
async function rateIfStale(maxAge) {
  let st;
  try { st = JSON.parse(localStorage.getItem(STATE_KEY) || "null"); } catch (_) { st = null; }
  const updated = st && st.rate && st.rate.source === "CoinGecko" ? st.rate.updated : 0;
  if (now() - updated > maxAge) await autoRate();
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
    sessionStorage.removeItem("zeckassa-demo-skew");
    location.hash = "";
    location.reload();
  });
  bar.append(text, reset);
  const slot = document.getElementById("demoSlot");
  if (slot) slot.replaceWith(bar);
  else document.body.prepend(bar);
}
// Для показа сценариев из консоли браузера:
//   zeckassaDemo.later(301)        — перевести часы демо на 301 с вперёд (счёт истечёт)
//   zeckassaDemo.payVersion(id, 1) — покупатель оплатил QR версии 1 (например, старый)
window.zeckassaDemo = {
  later(sec) { skew += Number(sec) || 0; sessionStorage.setItem("zeckassa-demo-skew", String(skew)); return skew; },
  payVersion: (id, v) => withState((st) => {
    const inv = findInvoice(st, id);
    ensureQuotes(inv);
    const q = quoteOf(inv, v) || bail("нет версии " + v);
    const m = (v <= 1 ? "INV:" + inv.id : "INV:" + inv.id + "-" + v) + " " + inv.description;
    st.wallet.balance += q.zats;
    st.wallet.incoming.push({ txid: fakeTxid(), zats: q.zats, memo: m, confirmed: true });
    poll(st);
    return invoiceView(inv);
  }),
};
setInterval(autoRate, RATE_EVERY * 1000);
if (document.body) banner();
else document.addEventListener("DOMContentLoaded", banner);
})();
