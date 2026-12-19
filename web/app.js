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
  if (s < 86400) return "сегодня в " + clock(ts);
  return new Date(ts * 1000).toLocaleDateString("ru-RU", { day: "numeric", month: "short" }) + ", " + clock(ts);
}
const cap = (s) => s.charAt(0).toUpperCase() + s.slice(1);
const fmtKzt = (n) => Math.round(n).toLocaleString("ru-RU") + " ₸";
const STATUS = { open: "Ждёт оплаты", partial: "Оплачен частично", paid: "Оплачен", cancelled: "Отменён" };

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
  el.textContent = rate.kzt_per_zec ? "1 ZEC ≈ " + fmtKzt(rate.kzt_per_zec) : "1 ZEC ≈ —";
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
    $("#balance").textContent = wallet.balance;
    $("#balanceKzt").textContent = approx(wallet.balance);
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
  setTimeout(() => { t.classList.add("out"); setTimeout(() => t.remove(), 300); }, 3500);
}

// ================================================================ разделы
const VIEWS = ["kassa", "invoices", "sent", "settings"];
function route() {
  const v = (location.hash.match(/^#\/(\w+)/) || [])[1];
  const view = VIEWS.includes(v) ? v : "kassa";
  $$(".view").forEach((s) => (s.hidden = s.dataset.view !== view));
  $$(".nav a").forEach((a) => (a.dataset.view === view ? a.setAttribute("aria-current", "page") : a.removeAttribute("aria-current")));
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
  ticket.dataset.pane = pane;
  ticket.classList.remove("is-cancelled");
  // На телефоне счёт стоит под меню: прокручиваем к нему.
  if (pane !== "empty" && innerWidth <= 1000) requestAnimationFrame(() => ticket.scrollIntoView({ behavior: "smooth", block: "start" }));
}
function resetTicket() { clearInterval(invPoll); current = null; setPane("empty"); }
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

function renderInvoice(inv) {
  $("#invNo").textContent = "Счёт " + inv.id;
  $("#invDesc").textContent = inv.description;
  const [main, sub] = sumLines(inv.amount, inv.kzt);
  setMain($("#invMain"), main, inv.kzt ? "" : "ZEC");
  $("#invSub").textContent = sub;
  const b = $("#invBadge");
  b.textContent = STATUS[inv.status];
  b.className = "badge " + ({ open: "wait", partial: "wait", paid: "paid", cancelled: "" })[inv.status];
  $("#invCap").textContent =
    inv.status === "partial" ? "Пришло " + inv.paid_amount + " из " + inv.amount + " ZEC"
    : inv.status === "cancelled" ? "Счёт отменён, оплатить его больше нельзя"
    : "Отсканируй кошельком Zcash";
  $("#simulate").hidden = wallet.wallet !== "demo" || (inv.status !== "open" && inv.status !== "partial");
  $("#cancelInv").hidden = inv.status !== "open";
  $("#copyLink").dataset.uri = inv.uri;
  ticket.classList.toggle("is-cancelled", inv.status === "cancelled");
}

function showInvoice(inv) {
  go("kassa");
  clearInterval(invPoll);
  current = { pane: "invoice", id: inv.id };
  if (inv.status === "paid") return showPaid(inv);
  $("#invQr").src = "/api/invoices/" + encodeURIComponent(inv.id) + "/qr.svg";
  renderInvoice(inv);
  setPane("invoice");
  if (inv.status === "cancelled") return;
  invPoll = setInterval(async () => {
    if (!current || current.id !== inv.id) return clearInterval(invPoll);
    try {
      const fresh = await api("/api/invoices/" + encodeURIComponent(inv.id));
      if (fresh.status === "paid") { clearInterval(invPoll); showPaid(fresh); loadStatus(); }
      else renderInvoice(fresh);
    } catch (_) { /* сеть моргнула — следующий тик */ }
  }, 2000);
}
function showPaid(inv) {
  showDone({
    title: "Оплачено",
    zec: inv.amount,
    kzt: inv.kzt,
    sub: cap(inv.description),
    tx: inv.txid ? "Перевод " + short(inv.txid) + (inv.paid_at ? ", " + clock(inv.paid_at) : "") + (inv.confirmed ? "" : ", ждём блок") : "",
    link: wallet.wallet === "zingo" && inv.txid ? "https://testnet.zcashexplorer.app/transactions/" + inv.txid : null,
    next: "Новый счёт",
  });
}

function showDraft(d) {
  go("kassa");
  clearInterval(invPoll);
  current = { pane: "draft", id: d.id };
  $("#drTo").textContent = d.to_label;
  $("#drAddr").textContent = d.to_short;
  $("#drAmount").textContent = d.amount;
  $("#drSub").textContent = [approx(d.amount), d.memo ? "за «" + d.memo + "»" : "", "комиссия " + d.fee + " ZEC"].filter(Boolean).join(", ");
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
  e.textContent = msg || "";
  e.hidden = !msg;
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
  box.replaceChildren(...parts);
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
  $("#navOpen").textContent = a.open || "";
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
const badge = (status) => h("span", "badge " + ({ open: "wait", partial: "wait", paid: "paid", cancelled: "" })[status], STATUS[status]);

async function renderInvoices() {
  const box = $("#invTable");
  let list = [];
  try { list = await api("/api/invoices"); } catch (e) { box.replaceChildren(h("div", "none", e.message)); return; }
  const f = { all: () => true, open: (i) => i.status === "open" || i.status === "partial", paid: (i) => i.status === "paid", cancelled: (i) => i.status === "cancelled" }[invFilter];
  list = list.filter(f);
  const head = row([["Номер", "c-id"], ["За что", "c-main"], ["Сумма", "c-sum"], ["Статус", ""], ["Когда", "c-when"]], "th");
  if (!list.length) { box.replaceChildren(head, h("div", "none", "Здесь пусто. Выстави счёт на кассе")); return; }
  box.replaceChildren(head, ...list.map((i) =>
    row([["№ " + i.id, "c-id"], [cap(i.description), "c-main"], [sumCell(i.amount, i.kzt), "c-sum"], [badge(i.status), "c-st"], [ago(i.created), "c-when"]], "", () => showInvoice(i))));
}

async function renderSent() {
  const box = $("#sentTable");
  let list = [];
  try { list = await api("/api/sent"); } catch (e) { box.replaceChildren(h("div", "none", e.message)); return; }
  const head = row([["Кому", "c-main"], ["За что", "c-main"], ["Сумма", "c-sum"], ["Когда", "c-when"]], "th tr-sent");
  if (!list.length) { box.replaceChildren(head, h("div", "none", "Переводов пока нет. Напиши на кассе: «скинь 0.1 Айдару за обед»")); return; }
  box.replaceChildren(head, ...list.map((s) =>
    row([[s.to_label, "c-main"], [s.memo || "—", "c-main"], [sumCell(s.amount, null, "−"), "c-sum"], [ago(s.at), "c-when"]], "tr-sent")));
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
function renderMenuGrid() {
  const grid = $("#menuGrid");
  if (!menu.products.length) { grid.replaceChildren(h("p", "muted", "Меню пустое. Добавь позиции в настройках")); return; }
  grid.replaceChildren(...menu.products.map((p) => {
    const b = h("button", "dish");
    b.type = "button";
    const qty = order.get(p.id) || 0;
    if (qty) b.classList.add("in");
    b.append(h("span", "dish-name", p.name), h("span", "dish-kzt", fmtKzt(p.kzt)), h("span", "dish-zec", "≈ " + zecFor(p.kzt) + " ZEC"));
    if (qty) b.append(h("span", "dish-qty", String(qty)));
    b.addEventListener("click", () => setQty(p.id, qty + 1));
    return b;
  }));
}
function renderOrder() {
  const lines = [...order].map(([id, qty]) => ({ p: menu.products.find((x) => x.id === id), qty })).filter((l) => l.p);
  $("#order").hidden = !lines.length;
  if (!lines.length) return;
  $("#orderLines").replaceChildren(...lines.map(({ p, qty }) => {
    const li = h("li", "");
    const minus = h("button", "btn btn-icon"); minus.type = "button"; minus.append(icon("minus")); minus.setAttribute("aria-label", "Убрать один: " + p.name);
    const plus = h("button", "btn btn-icon"); plus.type = "button"; plus.append(icon("plus")); plus.setAttribute("aria-label", "Добавить ещё: " + p.name);
    minus.addEventListener("click", () => setQty(p.id, qty - 1));
    plus.addEventListener("click", () => setQty(p.id, qty + 1));
    li.append(h("span", "ol-name", p.name), minus, h("span", "ol-qty", String(qty)), plus, h("span", "ol-sum", fmtKzt(p.kzt * qty)));
    return li;
  }));
  const total = lines.reduce((s, l) => s + l.p.kzt * l.qty, 0);
  $("#orderKzt").textContent = fmtKzt(total);
  $("#orderZec").textContent = "≈ " + zecFor(total) + " ZEC, точная сумма будет в счёте";
}
$("#orderClear").addEventListener("click", () => { order.clear(); renderMenuGrid(); renderOrder(); });
$("#orderGo").addEventListener("click", async () => {
  const btn = $("#orderGo");
  btn.setAttribute("aria-busy", "true");
  try {
    const inv = await api("/api/checkout", { items: [...order].map(([id, qty]) => ({ id, qty })) });
    order.clear(); renderMenuGrid(); renderOrder();
    showInvoice(inv);
    loadActivity();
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
