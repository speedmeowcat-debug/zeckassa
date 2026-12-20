"use strict";
// ZecKassa: интерфейс кассы. Весь текст на страницу — только через textContent.

const $ = (s) => document.querySelector(s);
const $$ = (s) => Array.from(document.querySelectorAll(s));

async function api(path, body) {
  const opts = body === undefined ? {} : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) };
  const r = await fetch(path, opts);
  const j = await r.json().catch(() => ({ error: "Сервер ответил непонятно. Перезапусти кассу." }));
  if (!r.ok) throw new Error(j.error || "Ошибка " + r.status);
  return j;
}

function h(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}
function icon(name) {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("class", "ico");
  const u = document.createElementNS("http://www.w3.org/2000/svg", "use");
  u.setAttribute("href", "#i-" + name);
  s.append(u);
  return s;
}
const short = (t) => (!t ? "" : t.length > 18 ? t.slice(0, 8) + "…" + t.slice(-6) : t);
const clock = (ts) => new Date(ts * 1000).toLocaleTimeString("ru-RU", { hour: "2-digit", minute: "2-digit" });
function ago(ts) {
  const s = Math.max(0, Date.now() / 1000 - ts);
  if (s < 45) return "только что";
  if (s < 3600) return Math.round(s / 60) + " мин назад";
  if (new Date(ts * 1000).toDateString() === new Date().toDateString()) return "сегодня в " + clock(ts);
  return new Date(ts * 1000).toLocaleDateString("ru-RU", { day: "numeric", month: "short" }) + ", " + clock(ts);
}
const cap = (s) => s.charAt(0).toUpperCase() + s.slice(1);
const fmtKzt = (n) => Math.round(n).toLocaleString("ru-RU") + " ₸";
const STATUS = { open: "Ждёт оплаты", partial: "Оплачен частично", paid: "Оплачен", cancelled: "Отменён", expired: "Срок истёк" };
const BADGE = { open: "wait", partial: "wait", paid: "paid", cancelled: "", expired: "late" };
const mmss = (s) => String(Math.floor(s / 60)).padStart(2, "0") + ":" + String(Math.floor(s % 60)).padStart(2, "0");

// ================================================================ движение
// Анимируем только transform и opacity, высоту — коротко и только у небольших блоков.
// При «уменьшить движение» в системе всё меняется сразу.
const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
const EASE = "cubic-bezier(.22, .8, .2, 1)";

/** Плавно ведёт число в элементе от прежнего значения к новому. */
function tween(el, to, fmt, ms = 480) {
  const prev = el.dataset.v;
  const from = prev === undefined || prev === "" ? NaN : Number(prev);
  el.dataset.v = to;
  cancelAnimationFrame(el._raf);
  if (reduced || !isFinite(from) || !isFinite(to) || from === to) { el.textContent = fmt(to); return; }
  const t0 = performance.now();
  const step = (t) => {
    const k = Math.min(1, (t - t0) / ms);
    el.textContent = fmt(from + (to - from) * (1 - Math.pow(1 - k, 3)));
    if (k < 1) el._raf = requestAnimationFrame(step);
  };
  el._raf = requestAnimationFrame(step);
}
const BOX = ["height", "paddingTop", "paddingBottom", "marginTop", "marginBottom"];
function boxFrames(el) {
  const cs = getComputedStyle(el);
  const open = { opacity: 1 }, shut = { opacity: 0 };
  for (const k of BOX) { open[k] = k === "height" ? el.offsetHeight + "px" : cs[k]; shut[k] = "0px"; }
  return [open, shut];
}
/** Блок раскрывается из нулевой высоты. */
function grow(el, ms = 300) {
  if (reduced || !el.isConnected) return;
  const [open, shut] = boxFrames(el);
  el.style.overflow = "hidden";
  el.animate([shut, open], { duration: ms, easing: EASE }).finished.finally(() => (el.style.overflow = ""));
}
/** Блок схлопывается в ноль, затем done(). */
function shrink(el, done, ms = 240) {
  if (reduced || !el.isConnected) return done();
  const [open, shut] = boxFrames(el);
  el.style.overflow = "hidden";
  const a = el.animate([open, shut], { duration: ms, easing: EASE, fill: "forwards" });
  a.finished.then(() => { done(); a.cancel(); el.style.overflow = ""; }, () => {});
}
/** Появление сверху вниз с небольшой задержкой между элементами. */
function stagger(nodes, step = 28, max = 12) {
  if (reduced) return;
  nodes.slice(0, max).forEach((n, i) =>
    n.animate([{ opacity: 0, transform: "translateY(6px)" }, { opacity: 1, transform: "none" }],
      { duration: 360, delay: i * step, easing: EASE, fill: "backwards" }));
}
function pop(el) {
  if (reduced) return;
  el.animate([{ transform: "scale(.7)" }, { transform: "scale(1.12)", offset: .6 }, { transform: "scale(1)" }], { duration: 360, easing: EASE });
}
/** Подложка под выбранной вкладкой: переезжает к новой вкладке. */
function pill(box) {
  if (!box) return;
  let p = box.querySelector(":scope > .pill");
  if (!p) { p = h("span", "pill"); p.setAttribute("aria-hidden", "true"); box.prepend(p); }
  const a = box.querySelector('[aria-current="page"], [aria-selected="true"]');
  if (!a || !a.offsetWidth) { p.style.opacity = "0"; return; }
  const first = !p.style.width;
  if (first || reduced) p.style.transition = "none";
  p.style.width = a.offsetWidth + "px";
  p.style.height = a.offsetHeight + "px";
  p.style.transform = "translate(" + a.offsetLeft + "px, " + a.offsetTop + "px)";
  p.style.opacity = "1";
  if (first) { void p.offsetWidth; p.style.transition = ""; }
}
const pills = () => { pill($(".nav")); pill($("#invTabs")); };
addEventListener("resize", pills);
document.fonts?.ready.then(pills);

// ================================================================ курс ZEC → ₸
// Касса сама обновляет курс (CoinGecko), здесь его только показываем и пересчитываем.
let rate = { kzt_per_zec: 0, updated: 0, source: "" };
const STALE = 15 * 60;

/** Примерная цена суммы в ZEC в тенге: «≈ 76 ₸». */
function approx(zec) {
  const z = Number(zec);
  if (!rate.kzt_per_zec || !isFinite(z)) return "";
  const k = z * rate.kzt_per_zec;
  if (k > 0 && k < 1) return "≈ меньше 1 ₸";
  return "≈ " + fmtKzt(k);
}
/** ₸ → ZEC по текущему курсу, коротко: «0.0049». */
function zecFor(kzt) {
  if (!rate.kzt_per_zec) return "";
  const z = kzt / rate.kzt_per_zec;
  return String(Number(z.toFixed(z < 0.01 ? 6 : 4)));
}
function renderRate() {
  const el = $("#rate");
  const old = !rate.updated || Date.now() / 1000 - rate.updated > STALE;
  if (rate.kzt_per_zec) tween(el, rate.kzt_per_zec, (v) => "1 ZEC ≈ " + fmtKzt(v), 700);
  else el.textContent = "1 ZEC ≈ —";
  el.classList.toggle("stale", old);
  el.title = old
    ? "Курс давно не обновлялся: нет связи с " + (rate.source || "источником курса")
    : "Источник: " + rate.source + ", обновлён в " + clock(rate.updated);
}

// ================================================================ кошелёк
let wallet = { wallet: "demo" };
async function loadStatus() {
  const dot = $("#live");
  try {
    wallet = await api("/api/status");
    dot.className = "dot ok";
    const bal = Number(wallet.balance);
    tween($("#balance"), bal, (v) => (v === bal ? wallet.balance : String(Number(v.toFixed(8)))), 600);
    if (rate.kzt_per_zec) tween($("#balanceKzt"), bal * rate.kzt_per_zec, (v) => "≈ " + fmtKzt(v), 600);
    $("#copyAddr").title = (wallet.wallet === "demo" ? "Демо-кошелёк testnet. " : "Кошелёк testnet. ") + "Нажми, чтобы скопировать адрес кассы";
  } catch (_) {
    dot.className = "dot bad";
    $("#copyAddr").title = "Кошелёк недоступен";
  }
}
$("#copyAddr").addEventListener("click", () => wallet.address && copy(wallet.address, "Адрес кассы скопирован"));

async function copy(text, done) {
  try { await navigator.clipboard.writeText(text); toast("check", done); }
  catch (_) { toast("x", "Не удалось скопировать"); }
}

function toast(ico, text, strong) {
  const t = h("div", "toast");
  t.append(icon(ico));
  const p = h("span", "", text);
  if (strong) p.append(" ", h("b", "", strong));
  t.append(p);
  $("#toasts").append(t);
  setTimeout(() => {
    if (reduced) return t.remove();
    t.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "translateX(24px)" }], { duration: 220, easing: "ease-in", fill: "forwards" })
      .finished.then(() => shrink(t, () => t.remove(), 200));
  }, 3500);
}

// ================================================================ разделы
const VIEWS = ["kassa", "invoices", "sent", "settings"];
function route() {
  const v = (location.hash.match(/^#\/(\w+)/) || [])[1];
  const view = VIEWS.includes(v) ? v : "kassa";
  $$(".view").forEach((s) => (s.hidden = s.dataset.view !== view));
  $$(".nav a").forEach((a) => (a.dataset.view === view ? a.setAttribute("aria-current", "page") : a.removeAttribute("aria-current")));
  requestAnimationFrame(pills);
  if (view === "invoices") renderInvoices();
  if (view === "sent") renderSent();
  if (view === "settings") renderSettings();
  if (view === "kassa") loadMenu();
}
addEventListener("hashchange", route);
const go = (view) => { if (location.hash !== "#/" + view) location.hash = "#/" + view; else route(); };

// ================================================================ карточка счёта
const ticket = $("#ticket");
let current = null; // { pane, id }
let invPoll = null;

function setPane(pane) {
  const h0 = ticket.offsetHeight;
  ticket.dataset.pane = pane;
  if (!reduced) {
    // новая сторона карточки проявляется и чуть всплывает, карточка плавно меняет высоту
    ticket.querySelector('.pane[data-pane="' + pane + '"]').animate(
      [{ opacity: 0, transform: "translateY(10px) scale(.985)" }, { opacity: 1, transform: "none" }],
      { duration: 420, easing: EASE });
    const h1 = ticket.offsetHeight;
    if (h0 && h1 && Math.abs(h1 - h0) > 2) ticket.animate([{ height: h0 + "px" }, { height: h1 + "px" }], { duration: 380, easing: EASE });
  }
  // На телефоне счёт стоит под меню: прокручиваем к нему.
  if (pane !== "empty" && innerWidth <= 1000) requestAnimationFrame(() => ticket.scrollIntoView({ behavior: "smooth", block: "start" }));
}
function resetTicket() { clearInterval(invPoll); clearInterval(tick); current = null; ticket.classList.remove("is-cancelled"); setPane("empty"); }
// Секундомер карточки: возраст курса в подтверждении и остаток срока счёта.
let tick = null;
$$("[data-reset]").forEach((b) => b.addEventListener("click", () => { resetTicket(); $("#q").focus(); }));

/** Главная сумма: в тенге, если счёт выставлен в тенге, иначе в ZEC с примерными тенге ниже. */
function sumLines(zec, kzt) {
  if (kzt) return [fmtKzt(kzt), zec + " ZEC"];
  return [zec, approx(zec)];
}
function setMain(el, text, unit) {
  el.replaceChildren(text);
  if (unit) el.append(" ", h("small", "", unit));
}

function showDone({ title, zec, kzt, sub, tx, link, next }) {
  $("#dnTitle").textContent = title;
  if (kzt) { setMain($("#dnMain"), fmtKzt(kzt)); $("#dnSub").textContent = zec + " ZEC" + (sub ? ", " + sub : ""); }
  else { setMain($("#dnMain"), zec, "ZEC"); $("#dnSub").textContent = [approx(zec), sub].filter(Boolean).join(", "); }
  $("#dnTx").textContent = tx || "";
  const a = $("#dnLink");
  a.hidden = !link;
  if (link) a.href = link;
  $("#dnNext").textContent = next;
  setPane("done");
}

// Сумма, QR, срок — всё приходит с сервера. Экран только показывает и отсчитывает секунды до срока.
let deadline = 0;
function renderInvoice(inv) {
  $("#invNo").textContent = "Счёт " + inv.id + (inv.version > 1 ? " · версия " + inv.version : "");
  $("#invDesc").textContent = inv.description;
  const [main, sub] = sumLines(inv.amount, inv.kzt);
  setMain($("#invMain"), main, inv.kzt ? "" : "ZEC");
  const zecLine = $("#invZec");
  zecLine.hidden = !inv.kzt;
  if (inv.kzt) { setMain(zecLine, inv.amount, "ZEC"); $("#invSub").textContent = inv.rate ? "по курсу 1 ZEC ≈ " + fmtKzt(inv.rate) : ""; }
  else $("#invSub").textContent = sub;
  const b = $("#invBadge");
  b.textContent = STATUS[inv.status];
  b.className = "badge " + BADGE[inv.status];
  $("#invCap").textContent =
    inv.status === "partial" ? "Пришло " + inv.paid_amount + " из " + inv.amount + " ZEC. QR — на остаток " + inv.due_amount + " ZEC"
    : inv.status === "cancelled" ? "Счёт отменён, оплатить его больше нельзя"
    : inv.status === "expired" ? ""
    : "Отсканируй кошельком Zcash";

  // QR только действующей версии; сменилась версия — новая картинка, явно для кассира
  const img = $("#invQr");
  const box = $("#invQrBox");
  if (inv.qr) {
    if (img.dataset.src !== inv.qr) {
      const swapped = img.dataset.for === inv.id && img.dataset.src;
      img.dataset.for = inv.id;
      img.dataset.src = inv.qr;
      img.classList.remove("ready");
      img.src = inv.qr;
      if (swapped) toast("check", "Счёт обновлён: новая сумма и новый QR,", "версия " + inv.version);
    }
    if (box.hidden) { box.hidden = false; grow(box, 320); }
  } else if (!box.hidden) {
    shrink(box, () => { box.hidden = true; });
  }
  const expired = inv.status === "expired";
  const ex = $("#invExpired");
  if (expired && ex.hidden) { ex.hidden = false; grow(ex, 320); }
  if (!expired) ex.hidden = true;

  deadline = inv.status === "open" && inv.expires_in != null ? Date.now() + inv.expires_in * 1000 : 0;
  renderTimer();
  $("#simulate").hidden = wallet.wallet !== "demo" || (inv.status !== "open" && inv.status !== "partial");
  $("#cancelInv").hidden = !["open", "expired"].includes(inv.status);
  $("#copyLink").hidden = !inv.qr;
  $("#customer").hidden = inv.status === "cancelled";
  $("#copyLink").dataset.uri = inv.uri;
  ticket.classList.toggle("is-cancelled", inv.status === "cancelled");
}
function renderTimer() {
  const t = $("#invTimer");
  if (!deadline) { t.textContent = ""; t.classList.remove("soon"); return; }
  const left = Math.max(0, Math.round((deadline - Date.now()) / 1000));
  t.textContent = left > 0 ? "Сумма действует ещё " + mmss(left) : "Срок вышел, проверяю…";
  t.classList.toggle("soon", left <= 60);
  if (left === 0) { deadline = 0; refreshInvoice(); }
}

async function refreshInvoice() {
  if (!current || current.pane !== "invoice") return;
  const id = current.id;
  try {
    const fresh = await api("/api/invoices/" + encodeURIComponent(id));
    if (!current || current.id !== id) return;
    if (fresh.status === "paid") { clearInterval(invPoll); clearInterval(tick); showPaid(fresh); loadStatus(); loadActivity(); }
    else renderInvoice(fresh);
  } catch (_) { /* сеть моргнула — следующий тик */ }
}

function showInvoice(inv) {
  go("kassa");
  clearInterval(invPoll);
  clearInterval(tick);
  current = { pane: "invoice", id: inv.id };
  if (inv.status === "paid") return showPaid(inv);
  const fresh = $("#invQr").dataset.for !== inv.id;
  if (fresh) { $("#invQr").dataset.src = ""; $("#invQrBox").hidden = !inv.qr; $("#invExpired").hidden = true; }
  renderInvoice(inv);
  setPane("invoice");
  if (inv.status === "cancelled") return;
  // опрос идёт и у истёкшего счёта: оплата по старому QR может прийти позже
  invPoll = setInterval(refreshInvoice, 2000);
  tick = setInterval(renderTimer, 1000);
}
function showPaid(inv) {
  const notes = [];
  if (inv.late) notes.push("Оплата пришла после срока счёта: покупатель заплатил сумму версии " + inv.paid_version + " по курсу на момент её выставления");
  if (inv.extra_amount) notes.push("Пришло больше нужного на " + inv.extra_amount + " ZEC " + approx(inv.extra_amount) + ": верни разницу покупателю");
  if (inv.cancelled) notes.push("Деньги пришли по отменённому счёту");
  const n = $("#dnNote");
  n.textContent = notes.join(". ");
  n.hidden = !notes.length;
  showDone({
    title: "Оплачено",
    zec: inv.paid_version && inv.paid_version !== inv.version ? inv.paid_amount : inv.amount,
    kzt: inv.kzt,
    sub: cap(inv.description),
    tx: inv.txid ? "Перевод " + short(inv.txid) + (inv.paid_at ? ", " + clock(inv.paid_at) : "") + (inv.confirmed ? "" : ", ждём блок") : "",
    link: wallet.wallet === "zingo" && inv.txid ? "https://testnet.zcashexplorer.app/transactions/" + inv.txid : null,
    next: "Новый счёт",
  });
}

// ================================================================ подтверждение суммы
// Сервер проверил курс и посчитал сумму; здесь только показываем и ждём решения кассира.
let quote = null;
function ageText(sec) {
  if (sec < 10) return "только что";
  if (sec < 60) return sec + " с назад";
  return Math.floor(sec / 60) + " мин назад";
}
function showQuote(q, stale) {
  go("kassa");
  clearInterval(invPoll);
  clearInterval(tick);
  quote = { ...q, got: Date.now() };
  current = { pane: "confirm", id: q.id };
  $("#cfTitle").textContent = q.invoice ? "Обновление счёта " + q.invoice : "Подтверждение оплаты";
  $("#cfDesc").textContent = q.description;
  $("#cfKzt").textContent = fmtKzt(q.kzt);
  $("#cfRate").textContent = "1 ZEC ≈ " + fmtKzt(q.kzt_per_zec);
  $("#cfTtl").textContent = mmss(q.invoice_ttl);
  setMain($("#cfAmount"), fmtKzt(q.kzt));
  setMain($("#cfZec"), q.amount, "ZEC");
  $("#cfPrev").textContent = q.previous_amount ? "Было " + q.previous_amount + " ZEC по прежнему курсу" : "";
  const b = $("#cfBadge");
  b.textContent = q.demo_rate ? "Демо-курс" : "Курс " + q.rate_source;
  b.className = "badge " + (q.demo_rate ? "late" : "paid");
  const n = $("#cfNotice");
  n.textContent = stale ? "Пока ждали подтверждения, курс обновился. Проверь новую сумму и подтверди ещё раз" : "";
  n.hidden = !stale;
  $("#cfGo").disabled = false;
  renderAge();
  if (ticket.dataset.pane === "confirm") { if (stale) pop($("#cfAmount")); }
  else setPane("confirm");
  tick = setInterval(renderAge, 1000);
}
function renderAge() {
  if (!quote) return;
  $("#cfAge").textContent = ageText(quote.rate_age + Math.round((Date.now() - quote.got) / 1000));
}
$("#cfGo").addEventListener("click", async () => {
  if (!quote || (!quote.invoice && quote.cart !== cartKey())) return;
  const btn = $("#cfGo"), q = quote;
  btn.disabled = true;
  btn.setAttribute("aria-busy", "true");
  try {
    const out = q.invoice
      ? await api("/api/invoices/" + encodeURIComponent(q.invoice) + "/renew", { quote_id: q.id })
      : await api("/api/checkout", { quote_id: q.id });
    if (out.type === "stale") return showQuote({ ...out.quote, cart: q.cart }, true);
    if (!q.invoice) { order.clear(); renderMenuGrid(); renderOrder(); }
    quote = null;
    showInvoice(out.invoice);
    loadActivity();
  } catch (e) {
    showError(e.message);
    btn.disabled = false;
  } finally { btn.removeAttribute("aria-busy"); }
});
$("#cfCancel").addEventListener("click", async () => {
  const q = quote;
  quote = null;
  clearInterval(tick);
  if (q && q.invoice) { try { return showInvoice(await api("/api/invoices/" + encodeURIComponent(q.invoice))); } catch (_) {} }
  resetTicket();
});
$("#renewBtn").addEventListener("click", async () => {
  if (!current) return;
  const btn = $("#renewBtn");
  btn.setAttribute("aria-busy", "true");
  try { showQuote(await api("/api/invoices/" + encodeURIComponent(current.id) + "/quote", {})); }
  catch (e) { showError(e.message); }
  finally { btn.removeAttribute("aria-busy"); }
});

function showDraft(d) {
  go("kassa");
  clearInterval(invPoll);
  current = { pane: "draft", id: d.id };
  $("#drTo").textContent = d.to_label;
  $("#drAddr").textContent = d.to_short;
  $("#drAmount").textContent = d.amount;
  $("#drSub").textContent = [approx(d.amount), d.memo ? "за «" + d.memo + "»" : "", "комиссия сети " + d.fee + " ZEC"].filter(Boolean).join(", ");
  $("#drChecks").replaceChildren(...d.checks.map((c) => h("li", c.ok ? "" : "no", c.label)));
  $("#drBlocked").hidden = !d.blocked;
  const btn = $("#sendBtn");
  btn.disabled = d.blocked;
  btn.textContent = "Отправить " + d.amount + " ZEC";
  btn.dataset.id = d.id;
  setPane("draft");
}

$("#sendBtn").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  btn.setAttribute("aria-busy", "true");
  btn.textContent = "Отправляю…";
  try {
    const s = await api("/api/drafts/" + encodeURIComponent(btn.dataset.id) + "/send", {});
    showDone({ title: "Отправлено", zec: s.amount, sub: s.to_label, tx: "Перевод " + short(s.txid) + ", " + clock(s.at), link: s.explorer, next: "Готово" });
    toast("check", "Отправлено " + s.amount + " ZEC:", s.to_label);
    refresh();
  } catch (err) {
    showError(err.message);
    btn.textContent = "Не отправлено";
  } finally {
    btn.removeAttribute("aria-busy");
  }
});

$("#invQr").addEventListener("load", (e) => e.currentTarget.classList.add("ready"));
$("#copyLink").addEventListener("click", (e) => copy(e.currentTarget.dataset.uri, "Ссылка на оплату скопирована"));
$("#customer").addEventListener("click", () => {
  if (current && current.pane === "invoice") window.open("/c/" + encodeURIComponent(current.id), "zeckassa-customer", "width=720,height=900");
});
$("#simulate").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  if (!current) return;
  btn.disabled = true;
  try { await api("/api/invoices/" + encodeURIComponent(current.id) + "/simulate", {}); }
  catch (err) { showError(err.message); }
  finally { btn.disabled = false; }
});
$("#cancelInv").addEventListener("click", async () => {
  if (!current) return;
  try {
    const inv = await api("/api/invoices/" + encodeURIComponent(current.id) + "/cancel", {});
    clearInterval(invPoll);
    renderInvoice(inv);
    toast("x", "Счёт " + inv.id + " отменён");
    refresh();
  } catch (err) { showError(err.message); }
});

// ================================================================ строка ввода
const q = $("#q");
function showError(msg) {
  const e = $("#error");
  const was = !e.hidden;
  e.textContent = msg || "";
  e.hidden = !msg;
  if (msg && !was) grow(e, 240);
}

async function run(text) {
  text = (text || "").trim();
  if (!text) { showError("Напиши, что сделать. Например: «счёт на 1500 тг за латте»"); q.focus(); return; }
  showError("");
  const btn = $("#go");
  btn.disabled = true;
  btn.setAttribute("aria-busy", "true");
  try {
    const out = await api("/api/ask", { text });
    if (out.type === "invoice") { showInvoice(out.invoice); refresh(); }
    else if (out.type === "quote") showQuote(out.quote);
    else showDraft(out.draft);
    q.value = "";
    renderUnderstood(null);
  } catch (e) {
    go("kassa");
    showError(e.message);
  } finally {
    btn.disabled = false;
    btn.removeAttribute("aria-busy");
  }
}
$("#composer").addEventListener("submit", (e) => { e.preventDefault(); run(q.value); });

// «что я понял» — прямо во время ввода
let hintTimer = null, hintSeq = 0;
q.addEventListener("input", () => {
  clearTimeout(hintTimer);
  showError("");
  const text = q.value.trim();
  if (!text) return renderUnderstood(null);
  hintTimer = setTimeout(async () => {
    const seq = ++hintSeq;
    try {
      const i = await api("/api/understand", { text });
      if (seq === hintSeq) renderUnderstood(i);
    } catch (e) {
      if (seq === hintSeq) renderUnderstood({ vague: e.message });
    }
  }, 220);
});
function tok(label, value) {
  const t = h("span", "tok", label);
  if (value) t.append(h("b", "", value));
  return t;
}
function renderUnderstood(i) {
  const box = $("#understood");
  if (!i) { box.replaceChildren(); return; }
  if (i.vague) { box.replaceChildren(h("span", "", i.vague)); return; }
  const sum = i.kzt ? fmtKzt(i.kzt) + " = " + i.amount + " ZEC" : i.amount + " ZEC " + approx(i.amount);
  const parts = [tok(i.action === "invoice" ? "Счёт" : "Перевод"), tok("Сумма", sum)];
  if (i.recipient) parts.push(tok("Кому", i.recipient));
  if (i.note) parts.push(tok("За", i.note));
  const before = $$("#understood .tok").map((t) => t.textContent);
  box.replaceChildren(...parts);
  stagger(parts.filter((t, k) => before[k] !== t.textContent), 40);
}

// ================================================================ итоги дня и новые оплаты
let known = null; // id оплаченных счетов, чтобы заметить новые
async function loadActivity() {
  let a;
  try { a = await api("/api/activity"); } catch (_) { return; }
  const paidNow = new Set(a.events.filter((e) => e.kind === "paid").map((e) => e.invoice));
  if (known) {
    for (const ev of a.events) {
      if (ev.kind === "paid" && !known.has(ev.invoice)) { toast("check", "Оплачен счёт «" + ev.title + "»:", ev.amount + " ZEC"); loadStatus(); }
    }
  }
  known = paidNow;
  const cnt = $("#navOpen"), was = cnt.textContent;
  cnt.textContent = a.open || "";
  if (cnt.textContent && cnt.textContent !== was) pop(cnt);
  const parts = [];
  if (a.today_paid) parts.push("Сегодня оплачено счетов: " + a.today_paid + ", на " + a.today_in + " ZEC " + approx(a.today_in));
  if (a.open) parts.push("Ждут оплаты: " + a.open);
  $("#today").textContent = parts.join(" · ");
}
function refresh() { loadActivity(); loadStatus(); }

// ================================================================ таблицы
let invFilter = "all";
$$("#invTabs button").forEach((b) => b.addEventListener("click", () => {
  invFilter = b.dataset.f;
  $$("#invTabs button").forEach((x) => x.setAttribute("aria-selected", String(x === b)));
  pill($("#invTabs"));
  renderInvoices();
}));

function row(cells, cls, onClick) {
  const r = h(onClick ? "button" : "div", "tr" + (cls ? " " + cls : ""));
  if (onClick) { r.type = "button"; r.addEventListener("click", onClick); }
  for (const [content, c] of cells) {
    if (content instanceof Node) { content.classList.add(c); r.append(content); }
    else r.append(h("span", c, content));
  }
  return r;
}
function sumCell(zec, kzt, sign = "") {
  const c = h("span", "");
  if (kzt) { c.append(sign + fmtKzt(kzt)); c.append(h("small", "sum-sub", zec + " ZEC")); }
  else { c.append(sign + zec + " ZEC"); c.append(h("small", "sum-sub", approx(zec))); }
  return c;
}
const badge = (status) => h("span", "badge " + BADGE[status], STATUS[status]);

async function renderInvoices() {
  const box = $("#invTable");
  let list = [];
  try { list = await api("/api/invoices"); } catch (e) { box.replaceChildren(h("div", "none", e.message)); return; }
  const f = { all: () => true, open: (i) => ["open", "partial", "expired"].includes(i.status), paid: (i) => i.status === "paid", cancelled: (i) => i.status === "cancelled" }[invFilter];
  list = list.filter(f);
  const head = row([["Номер", "c-id"], ["За что", "c-main"], ["Сумма", "c-sum"], ["Статус", "c-st"], ["Когда", "c-when"]], "th tr-inv");
  if (!list.length) { box.replaceChildren(head, h("div", "none", "Здесь пусто. Выстави счёт на кассе")); return; }
  const rows = list.map((i) =>
    row([["№ " + i.id, "c-id"], [cap(i.description), "c-main"], [sumCell(i.amount, i.kzt), "c-sum"], [badge(i.status), "c-st"], [ago(i.created), "c-when"]], "tr-inv", () => showInvoice(i)));
  box.replaceChildren(head, ...rows);
  stagger(rows);
}

async function renderSent() {
  const box = $("#sentTable");
  let list = [];
  try { list = await api("/api/sent"); } catch (e) { box.replaceChildren(h("div", "none", e.message)); return; }
  const head = row([["Кому", "c-main"], ["За что", "c-main"], ["Сумма", "c-sum"], ["Когда", "c-when"]], "th tr-sent");
  if (!list.length) { box.replaceChildren(head, h("div", "none", "Переводов пока нет. Напиши на кассе: «скинь 0.1 Айдару за обед»")); return; }
  const who = (s) => {
    if (!s.unknown) return s.to_label;
    const cell = h("span", "", s.to_label + " ");
    cell.append(h("span", "badge late", "Проверяем"));
    cell.title = "Кошелёк сорвался во время отправки. Касса ищет этот перевод в истории кошелька. Не отправляй его повторно";
    const forget = h("button", "link", "Не ушёл");
    forget.type = "button";
    forget.addEventListener("click", async () => {
      if (!confirm("Касса ещё раз поищет перевод в кошельке. Если его там нет, отметка снимется и этому получателю снова можно платить. Продолжить?")) return;
      try { await api("/api/sent/" + s.key + "/forget", {}); } catch (e) { alert(e.message); }
      renderSent();
    });
    cell.append(" ", forget);
    return cell;
  };
  const what = (s) => [s.memo || "—", s.fee ? "комиссия " + s.fee : ""].filter(Boolean).join(" · ");
  const rows = list.map((s) =>
    row([[who(s), "c-main"], [what(s), "c-main"], [sumCell(s.amount, null, "−"), "c-sum"], [ago(s.at), "c-when"]], "tr-sent"));
  box.replaceChildren(head, ...rows);
  stagger(rows);
}

// ================================================================ меню и заказ
let menu = { products: [] };
const order = new Map(); // id товара → количество

async function loadMenu() {
  try { menu = await api("/api/menu"); } catch (_) { return; }
  rate = menu.rate;
  renderRate();
  for (const id of [...order.keys()]) if (!menu.products.some((p) => p.id === id)) order.delete(id);
  renderMenuGrid();
  renderOrder();
}
function setQty(id, qty) {
  if (qty > 0) order.set(id, Math.min(99, qty)); else order.delete(id);
  renderMenuGrid();
  renderOrder();
}
// Карточки меню и строки заказа создаются один раз и потом только обновляются,
// поэтому выбор позиции, счётчики и суммы меняются плавно, без перерисовки.
const dishEls = new Map();
function renderMenuGrid() {
  const grid = $("#menuGrid");
  if (!menu.products.length) { dishEls.clear(); grid.replaceChildren(h("p", "muted", "Меню пустое. Добавь позиции в настройках")); return; }
  const ids = new Set(menu.products.map((p) => p.id));
  for (const [id, el] of dishEls) if (!ids.has(id)) { el.remove(); dishEls.delete(id); }
  const fresh = [];
  const nodes = menu.products.map((p) => {
    let b = dishEls.get(p.id);
    if (!b) {
      b = h("button", "dish");
      b.type = "button";
      b.append(h("span", "dish-name"), h("span", "dish-kzt"), h("span", "dish-zec"), h("span", "dish-qty"));
      b.addEventListener("click", () => setQty(p.id, (order.get(p.id) || 0) + 1));
      dishEls.set(p.id, b);
      fresh.push(b);
    }
    const qty = order.get(p.id) || 0;
    b.querySelector(".dish-name").textContent = p.name;
    b.querySelector(".dish-kzt").textContent = fmtKzt(p.kzt);
    b.querySelector(".dish-zec").textContent = "≈ " + zecFor(p.kzt) + " ZEC";
    const q = b.querySelector(".dish-qty");
    const prev = Number(q.dataset.n || 0);
    q.dataset.n = qty;
    if (qty) q.textContent = String(qty);
    b.classList.toggle("in", qty > 0);
    b.setAttribute("aria-label", p.name + ", " + fmtKzt(p.kzt) + (qty ? ", в заказе: " + qty : ""));
    if (qty && prev && qty !== prev) pop(q);
    return b;
  });
  const same = nodes.length === grid.children.length && nodes.every((n, i) => grid.children[i] === n);
  if (!same) grid.replaceChildren(...nodes);
  stagger(fresh, 30);
}

const lineEls = new Map();
function renderOrder() {
  const lines = [...order].map(([id, qty]) => ({ p: menu.products.find((x) => x.id === id), qty })).filter((l) => l.p);
  const box = $("#order"), list = $("#orderLines");
  const shown = !box.hidden;
  if (!lines.length) {
    if (!shown) return;
    // весь заказ схлопывается одним движением, строки убираем после
    shrink(box, () => {
      if (order.size) return;
      box.hidden = true;
      list.replaceChildren();
      lineEls.clear();
      delete $("#orderKzt").dataset.v;
    });
    syncQuote();
    return;
  }
  for (const [id, li] of lineEls) if (!order.has(id)) { lineEls.delete(id); shrink(li, () => li.remove(), 200); }
  for (const { p, qty } of lines) {
    let li = lineEls.get(p.id);
    if (!li) {
      li = h("li", "");
      const minus = h("button", "btn btn-icon"); minus.type = "button"; minus.append(icon("minus")); minus.setAttribute("aria-label", "Убрать один: " + p.name);
      const plus = h("button", "btn btn-icon"); plus.type = "button"; plus.append(icon("plus")); plus.setAttribute("aria-label", "Добавить ещё: " + p.name);
      minus.addEventListener("click", () => setQty(p.id, (order.get(p.id) || 0) - 1));
      plus.addEventListener("click", () => setQty(p.id, (order.get(p.id) || 0) + 1));
      li.append(h("span", "ol-name"), minus, h("span", "ol-qty"), plus, h("span", "ol-sum"));
      list.append(li);
      lineEls.set(p.id, li);
      if (shown) grow(li, 260);
    }
    li.querySelector(".ol-name").textContent = p.name;
    const q = li.querySelector(".ol-qty");
    if (q.textContent && q.textContent !== String(qty)) pop(q);
    q.textContent = String(qty);
    tween(li.querySelector(".ol-sum"), p.kzt * qty, fmtKzt, 320);
  }
  if (!shown) { box.hidden = false; grow(box, 320); }
  const total = lines.reduce((s, l) => s + l.p.kzt * l.qty, 0);
  tween($("#orderKzt"), total, fmtKzt);
  $("#orderZec").textContent = "≈ " + zecFor(total) + " ZEC, точная сумма — после проверки курса";
  syncQuote();
}

// Подтверждение всегда про текущую корзину: поменяли корзину — касса заново считает сумму,
// а кнопка подтверждения недоступна, пока новая сумма не пришла.
const cartKey = () => JSON.stringify([...order]);
const cartItems = () => [...order].map(([id, qty]) => ({ id, qty }));
let requoteTimer = null, quoteSeq = 0;
function syncQuote() {
  if (!quote || quote.invoice || !current || current.pane !== "confirm" || quote.cart === cartKey()) return;
  clearTimeout(requoteTimer);
  if (!order.size) { quote = null; resetTicket(); return; }
  $("#cfGo").disabled = true;
  ticket.classList.add("is-requoting");
  const seq = ++quoteSeq;
  requoteTimer = setTimeout(async () => {
    try {
      const cart = cartKey();
      const q = await api("/api/quote", { items: cartItems() });
      if (seq !== quoteSeq || !current || current.pane !== "confirm") return;
      showQuote({ ...q, cart });
      pop($("#cfAmount"));
    } catch (e) { if (seq === quoteSeq) showError(e.message); }
    finally { if (seq === quoteSeq) ticket.classList.remove("is-requoting"); }
  }, 350);
}
$("#orderClear").addEventListener("click", () => { order.clear(); renderMenuGrid(); renderOrder(); });
$("#orderGo").addEventListener("click", async () => {
  const btn = $("#orderGo");
  btn.setAttribute("aria-busy", "true");
  try {
    // сервер проверяет курс и считает сумму; заказ очистим, когда кассир подтвердит
    const cart = cartKey();
    showQuote({ ...(await api("/api/quote", { items: cartItems() })), cart });
  } catch (e) { showError(e.message); }
  finally { btn.removeAttribute("aria-busy"); }
});

// ================================================================ настройки
async function renderSettings() {
  await loadMenu();
  const when = rate.updated ? new Date(rate.updated * 1000).toLocaleString("ru-RU", { day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" }) : "ещё не обновлялся";
  $("#rateNote").textContent = "1 ZEC ≈ " + fmtKzt(rate.kzt_per_zec) + ". Источник: " + rate.source + ", " + when +
    ". Касса обновляет курс сама каждые пару минут и пересчитывает по нему цены меню.";
  const box = $("#menuTable");
  const head = row([["Название", "c-main"], ["Цена", "c-sum"], ["≈ в ZEC сейчас", "c-sum"], ["", "c-when"]], "th tr-menu");
  if (!menu.products.length) box.replaceChildren(head, h("div", "none", "Меню пустое"));
  else box.replaceChildren(head, ...menu.products.map((p) => {
    const del = h("button", "btn btn-ghost", "Убрать");
    del.type = "button";
    del.addEventListener("click", async () => {
      await api("/api/menu/" + encodeURIComponent(p.id) + "/delete", {});
      toast("check", "Убрано из меню:", p.name);
      renderSettings();
    });
    return row([[p.name, "c-main"], [fmtKzt(p.kzt), "c-sum"], [zecFor(p.kzt) + " ZEC", "c-sum"], [del, "c-when"]], "tr-menu");
  }));
  renderContacts();
}
async function renderContacts() {
  const box = $("#conTable");
  let list = [];
  try { list = await api("/api/contacts"); } catch (e) { box.replaceChildren(h("div", "none", e.message)); return; }
  const head = row([["Имя", "c-main"], ["Адрес", "c-id"]], "th tr-con");
  if (!list.length) { box.replaceChildren(head, h("div", "none", "Контактов пока нет")); return; }
  box.replaceChildren(head, ...list.map((c) => row([[c.name, "c-main"], [c.short, "c-id"]], "tr-con", () => copy(c.address, "Адрес «" + c.name + "» скопирован"))));
}
const digits = (s) => Number(String(s).replace(/[^0-9]/g, ""));
$("#rateLive").addEventListener("click", async () => {
  const err = $("#rateError"), btn = $("#rateLive");
  btn.setAttribute("aria-busy", "true");
  try { const r = await api("/api/rate/refresh", {}); err.hidden = true; toast("check", "Курс обновлён:", "1 ZEC ≈ " + fmtKzt(r.kzt_per_zec)); renderSettings(); }
  catch (x) { err.textContent = x.message; err.hidden = false; }
  finally { btn.removeAttribute("aria-busy"); }
});
$("#productForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const err = $("#productError");
  try {
    if (/[.,]\d{1,2}\s*$/.test($("#pKzt").value)) throw new Error("цена целыми тенге, без дробной части");
    await api("/api/menu", { name: $("#pName").value, kzt: digits($("#pKzt").value) });
    toast("check", "Добавлено в меню:", $("#pName").value);
    $("#pName").value = ""; $("#pKzt").value = ""; err.hidden = true;
    renderSettings();
  } catch (x) { err.textContent = x.message; err.hidden = false; }
});
$("#contactForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const err = $("#contactError");
  try {
    await api("/api/contacts", { name: $("#cName").value, address: $("#cAddr").value });
    toast("check", "Контакт добавлен:", $("#cName").value);
    $("#cName").value = ""; $("#cAddr").value = "";
    err.hidden = true;
    renderContacts();
  } catch (x) { err.textContent = x.message; err.hidden = false; }
});

// Esc — убрать счёт с экрана
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  if (/INPUT|TEXTAREA/.test(document.activeElement.tagName)) document.activeElement.blur();
  else if (current) resetTicket();
});

// ================================================================ старт
route();
loadMenu().then(loadStatus);
loadActivity();
setInterval(loadActivity, 3000);
setInterval(loadStatus, 15000);
setInterval(loadMenu, 60000);
