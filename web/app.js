"use strict";
// ZecKassa: интерфейс кассы. Весь текст на страницу — только через textContent.

const $ = (s) => document.querySelector(s);
const $$ = (s) => Array.from(document.querySelectorAll(s));
const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
const isMac = /Mac|iPhone|iPad/.test(navigator.platform);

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
const round4 = (s) => String(Number(Number(s).toFixed(4)));
const fmtKzt = (n) => Math.round(n).toLocaleString("ru-RU") + " ₸";
const STATUS = { open: "Ждёт оплаты", partial: "Оплачен частично", paid: "Оплачен", cancelled: "Отменён" };

// ================================================================ статус кошелька
let wallet = { wallet: "demo" };
async function loadStatus() {
  const live = $("#live");
  try {
    wallet = await api("/api/status");
    live.className = "live ok";
    $("#liveText").textContent = "Тестовая сеть";
    $("#demoChip").hidden = wallet.wallet !== "demo";
    $("#balance").textContent = wallet.balance;
    $("#addrShort").textContent = wallet.address_short;
  } catch (_) {
    live.className = "live bad";
    $("#liveText").textContent = "Кошелёк недоступен";
  }
}
$("#copyAddr").addEventListener("click", () => copy(wallet.address, "Адрес кассы скопирован"));

async function copy(text, done) {
  try {
    await navigator.clipboard.writeText(text);
    toast("check", done);
  } catch (_) {
    toast("x", "Не удалось скопировать");
  }
}

// ================================================================ уведомления
function toast(ico, text, strong) {
  const t = h("div", "toast");
  t.append(icon(ico));
  const p = h("span", "", text);
  if (strong) p.append(" ", h("b", "", strong));
  t.append(p);
  $("#toasts").append(t);
  setTimeout(() => { t.classList.add("out"); setTimeout(() => t.remove(), 300); }, 3800);
}

// ================================================================ разделы
const VIEWS = ["kassa", "invoices", "sent", "contacts", "menu"];
function route() {
  const v = (location.hash.match(/^#\/(\w+)/) || [])[1];
  const view = VIEWS.includes(v) ? v : "kassa";
  $$(".view").forEach((s) => (s.hidden = s.dataset.view !== view));
  $$(".nav a").forEach((a) => {
    if (a.dataset.view === view) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  });
  if (view === "invoices") renderInvoices();
  if (view === "sent") renderSent();
  if (view === "contacts") renderContacts();
  if (view === "menu") renderMenuView();
  if (view === "kassa") loadMenu();
  return view;
}
addEventListener("hashchange", route);
const go = (view) => { if (location.hash !== "#/" + view) location.hash = "#/" + view; else route(); };

// ================================================================ билет (3D)
const ticket = $("#ticket");
let current = null; // { pane, id }
let invPoll = null;

function setPane(pane, arrive = true) {
  ticket.dataset.pane = pane;
  ticket.classList.remove("is-flipped", "is-cancelled");
  if (arrive && !reduced) {
    ticket.classList.remove("is-arriving");
    void ticket.offsetWidth;
    ticket.classList.add("is-arriving");
  }
}
function flip(on) { ticket.classList.toggle("is-flipped", on); }

function resetTicket() {
  clearInterval(invPoll);
  current = null;
  setPane("empty");
}
$$("[data-reset]").forEach((b) => b.addEventListener("click", () => { resetTicket(); $("#q").focus(); }));

function fillDone({ title, amount, sub, tx, link, next }) {
  $("#dnTitle").textContent = title;
  $("#dnAmount").textContent = amount;
  $("#dnAmount").parentElement.classList.toggle("long", String(amount).length > 6);
  $("#dnSub").textContent = sub;
  $("#dnTx").textContent = tx;
  const a = $("#dnLink");
  a.hidden = !link;
  if (link) a.href = link;
  $("#dnNext").textContent = next;
}

function renderInvoice(inv) {
  $("#invNo").textContent = "Счёт " + inv.id;
  $("#invDesc").textContent = inv.description;
  $("#invKzt").textContent = inv.kzt ? fmtKzt(inv.kzt) : "";
  $("#invAmount").textContent = inv.amount;
  $("#invAmount").parentElement.classList.toggle("long", inv.amount.length > 6);
  const b = $("#invBadge");
  b.textContent = STATUS[inv.status];
  b.className = "badge " + ({ open: "wait", partial: "wait", paid: "paid", cancelled: "cancelled" })[inv.status];
  $("#invCap").textContent =
    inv.status === "partial" ? "Пришло " + inv.paid_amount + " из " + inv.amount + " ZEC"
    : inv.status === "cancelled" ? "Счёт отменён. Оплатить его больше нельзя."
    : "Отсканируй кошельком Zcash";
  $("#simulate").hidden = wallet.wallet !== "demo" || inv.status !== "open" && inv.status !== "partial";
  $("#cancelInv").hidden = inv.status !== "open";
  $("#copyLink").dataset.uri = inv.uri;
  ticket.classList.toggle("is-cancelled", inv.status === "cancelled");
  if (inv.status === "paid") {
    fillDone({
      title: "Оплачено",
      amount: inv.amount,
      sub: inv.description + (inv.kzt ? ", " + fmtKzt(inv.kzt) : ""),
      tx: "Перевод " + short(inv.txid) + (inv.paid_at ? ", " + clock(inv.paid_at) : "") + (inv.confirmed ? "" : ". Ждём блок"),
      link: wallet.wallet === "zingo" && inv.txid ? "https://testnet.zcashexplorer.app/transactions/" + inv.txid : null,
      next: "Новый счёт",
    });
  }
}

function showInvoice(inv) {
  go("kassa");
  clearInterval(invPoll);
  current = { pane: "invoice", id: inv.id };
  $("#invQr").src = "/api/invoices/" + encodeURIComponent(inv.id) + "/qr.svg";
  renderInvoice(inv);
  setPane("invoice");
  if (inv.status === "paid") { setTimeout(() => flip(true), reduced ? 0 : 350); return; }
  if (inv.status === "cancelled") return;
  invPoll = setInterval(async () => {
    if (!current || current.id !== inv.id) return clearInterval(invPoll);
    try {
      const fresh = await api("/api/invoices/" + encodeURIComponent(inv.id));
      renderInvoice(fresh);
      if (fresh.status === "paid") { clearInterval(invPoll); flip(true); loadStatus(); }
    } catch (_) { /* сеть моргнула — следующий тик */ }
  }, 2000);
}

function showDraft(d) {
  go("kassa");
  clearInterval(invPoll);
  current = { pane: "draft", id: d.id };
  $("#drTo").textContent = d.to_label;
  $("#drAddr").textContent = d.to_short;
  $("#drAmount").textContent = d.amount;
  $("#drMemo").textContent = (d.memo ? "За «" + d.memo + "». " : "") + "Комиссия сети " + d.fee + " ZEC";
  $("#drChecks").replaceChildren(...d.checks.map((c) => { const li = h("li", c.ok ? "" : "no", c.label); return li; }));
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
    fillDone({ title: "Отправлено", amount: s.amount, sub: "Получатель: " + s.to_label, tx: "Перевод " + short(s.txid) + ", " + clock(s.at), link: s.explorer, next: "Готово" });
    flip(true);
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

// наклон билета за курсором и блик; плавно, через requestAnimationFrame
const stage = $("#stagebox");
const tiltEl = $("#tilt");
const tilt = { x: 0, y: 0, tx: 0, ty: 0, mx: 50, my: 30 };

// Билет подгоняется под окно: на ноутбуке он целиком виден без прокрутки.
const TICKET_W = 384, TICKET_H = 620;
function fitStage() {
  if (!stage.offsetParent) return; // касса сейчас скрыта
  const stacked = innerWidth <= 1200;
  const top = stage.getBoundingClientRect().top + scrollY;
  const byWidth = (stage.clientWidth - 24) / TICKET_W;
  const h = stacked
    ? Math.round(TICKET_H * Math.min(1, byWidth) + 40)
    : Math.max(460, Math.min(760, innerHeight - top - 22));
  stage.style.height = h + "px";
  const fit = Math.min(1.18, (h - 24) / TICKET_H, byWidth);
  tiltEl.style.scale = fit.toFixed(3);
}
addEventListener("resize", fitStage);
addEventListener("hashchange", () => requestAnimationFrame(fitStage));
requestAnimationFrame(fitStage);
document.fonts?.ready.then(fitStage);
new ResizeObserver(() => fitStage()).observe($("#assist"));
if (!reduced) {
  stage.addEventListener("pointermove", (e) => {
    const r = stage.getBoundingClientRect();
    const px = (e.clientX - r.left) / r.width, py = (e.clientY - r.top) / r.height;
    tilt.tx = (px - 0.5) * 2;
    tilt.ty = (py - 0.5) * 2;
    tilt.mx = px * 100;
    tilt.my = py * 100;
  });
  stage.addEventListener("pointerleave", () => { tilt.tx = 0; tilt.ty = 0; });
  (function frame() {
    tilt.x += (tilt.tx - tilt.x) * 0.08;
    tilt.y += (tilt.ty - tilt.y) * 0.08;
    tiltEl.style.setProperty("--ty", (tilt.x * 12).toFixed(2) + "deg");
    tiltEl.style.setProperty("--tx", (-tilt.y * 9).toFixed(2) + "deg");
    ticket.style.setProperty("--mx", tilt.mx.toFixed(1) + "%");
    ticket.style.setProperty("--my", tilt.my.toFixed(1) + "%");
    requestAnimationFrame(frame);
  })();
}

// ================================================================ строка ввода
const q = $("#q");
function showError(msg) {
  const e = $("#error");
  e.textContent = msg || "";
  e.hidden = !msg;
}

async function run(text) {
  text = (text || "").trim();
  if (!text) { showError("Напиши, что сделать. Например: «Выстави счёт на 0.05 за латте»."); q.focus(); return; }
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
$$(".suggest button").forEach((b) => b.addEventListener("click", () => { q.value = b.dataset.phrase; run(b.dataset.phrase); }));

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
function tok(label, value, cls) {
  const t = h("span", "tok" + (cls ? " " + cls : ""), label);
  if (value) t.append(h("b", "", value));
  return t;
}
function renderUnderstood(i) {
  const box = $("#understood");
  $("#assist").classList.toggle("typing", Boolean(i));
  if (!i) { box.replaceChildren(); return; }
  if (i.vague) { box.replaceChildren(h("span", "", i.vague)); return; }
  const parts = [tok(i.action === "invoice" ? "Счёт" : "Перевод", "", "kind" + (i.action === "pay" ? " pay" : "")), tok("Сумма", i.kzt ? fmtKzt(i.kzt) + " = " + i.amount + " ZEC" : i.amount + " ZEC")];
  if (i.recipient) parts.push(tok("Кому", i.recipient));
  if (i.note) parts.push(tok("За", i.note));
  parts.push(h("span", "", "Enter — выполнить"));
  box.replaceChildren(...parts);
}

// ================================================================ лента и цифры
let known = null; // id оплаченных счетов, чтобы заметить новые
let activity = null;
async function loadActivity() {
  try { activity = await api("/api/activity"); } catch (_) { return; }
  const paidNow = new Set(activity.events.filter((e) => e.kind === "paid").map((e) => e.invoice));
  if (known) {
    for (const ev of activity.events) {
      if (ev.kind === "paid" && !known.has(ev.invoice)) {
        toast("check", "Оплачен счёт «" + ev.title + "»:", ev.amount + " ZEC");
        bump("#stIn"); bump("#stPaid");
        loadStatus();
      }
    }
  }
  known = paidNow;
  $("#stIn").textContent = round4(activity.today_in);
  $("#stInKzt").textContent = activity.today_in_kzt ? "из них по меню " + fmtKzt(activity.today_in_kzt) : "";
  $("#stPaid").textContent = activity.today_paid;
  $("#stOpen").textContent = activity.open;
  $("#stOut").textContent = round4(activity.sent_today);
  $("#navOpen").textContent = activity.open || "";
  renderFeed();
}
function bump(sel) {
  const el = $(sel).closest("dd");
  el.classList.remove("bump"); void el.offsetWidth; el.classList.add("bump");
}

let lastTop = null;
function renderFeed() {
  const list = $("#events");
  const evs = activity.events;
  if (!evs.length) { list.replaceChildren(h("li", "none", "Пока тихо. Выстави первый счёт.")); return; }
  const top = evs[0].kind + evs[0].at + (evs[0].invoice || "");
  const META = { created: "Счёт выставлен", paid: "Счёт оплачен", sent: "Перевод отправлен" };
  const ICON = { created: "list", paid: "check", sent: "out" };
  list.replaceChildren(...evs.slice(0, 14).map((ev, i) => {
    const li = h("li", "ev-" + ev.kind);
    const ic = h("span", "ev-ico"); ic.append(icon(ICON[ev.kind]));
    const tx = h("div", "ev-text");
    const title = ev.title.charAt(0).toUpperCase() + ev.title.slice(1);
    tx.append(h("div", "ev-title", title), h("div", "ev-meta", META[ev.kind] + ", " + ago(ev.at)));
    li.append(ic, tx, h("span", "ev-sum", (ev.kind === "sent" ? "−" : ev.kind === "paid" ? "+" : "") + ev.amount));
    if (ev.invoice) {
      li.classList.add("click");
      li.tabIndex = 0;
      const open = async () => showInvoice(await api("/api/invoices/" + encodeURIComponent(ev.invoice)));
      li.addEventListener("click", open);
      li.addEventListener("keydown", (e) => { if (e.key === "Enter") open(); });
    }
    if (i === 0 && lastTop !== null && top !== lastTop) li.classList.add("ev-new");
    return li;
  }));
  lastTop = top;
  $("#feedTime").textContent = "обновлено " + clock(Date.now() / 1000);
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
  for (const [text, c] of cells) {
    if (text instanceof Node) { text.classList.add(c); r.append(text); }
    else r.append(h("span", c, text));
  }
  return r;
}
function badge(status) {
  return h("span", "badge " + ({ open: "wait", partial: "wait", paid: "paid", cancelled: "cancelled" })[status], STATUS[status]);
}

async function renderInvoices() {
  const box = $("#invTable");
  let list = [];
  try { list = await api("/api/invoices"); } catch (e) { box.replaceChildren(h("div", "none", e.message)); return; }
  const f = { all: () => true, open: (i) => i.status === "open" || i.status === "partial", paid: (i) => i.status === "paid", cancelled: (i) => i.status === "cancelled" }[invFilter];
  list = list.filter(f);
  const head = row([["Номер", "c-id"], ["За что", "c-main"], ["Сумма", "c-sum"], ["Статус", ""], ["Когда", "c-when"]], "th");
  if (!list.length) { box.replaceChildren(head, h("div", "none", "Здесь пусто. Выстави счёт на кассе.")); return; }
  box.replaceChildren(head, ...list.map((i) =>
    row([["№ " + i.id, "c-id"], [cap(i.description), "c-main"], [sumCell(i), "c-sum"], [badge(i.status), "c-st"], [ago(i.created), "c-when"]], "", () => showInvoice(i))));
}
const cap = (s) => s.charAt(0).toUpperCase() + s.slice(1);
function sumCell(i) {
  const c = h("span", "", i.amount + " ZEC");
  if (i.kzt) c.append(h("small", "sum-kzt", fmtKzt(i.kzt)));
  return c;
}

async function renderSent() {
  const box = $("#sentTable");
  let list = [];
  try { list = await api("/api/sent"); } catch (e) { box.replaceChildren(h("div", "none", e.message)); return; }
  const head = row([["Кому", "c-main"], ["За что", "c-main"], ["Сумма", "c-sum"], ["Когда", "c-when"]], "th tr-sent");
  if (!list.length) { box.replaceChildren(head, h("div", "none", "Переводов пока нет. Напиши на кассе: «скинь 0.1 Айдару за обед».")); return; }
  box.replaceChildren(head, ...list.map((s) =>
    row([[s.to_label, "c-main"], [s.memo || "—", "c-main"], ["−" + s.amount + " ZEC", "c-sum"], [ago(s.at), "c-when"]], "tr-sent")));
}

async function renderContacts() {
  const box = $("#conTable");
  let list = [];
  try { list = await api("/api/contacts"); } catch (e) { box.replaceChildren(h("div", "none", e.message)); return; }
  const head = row([["Имя", "c-main"], ["Адрес", "c-id"]], "th tr-con");
  if (!list.length) { box.replaceChildren(head, h("div", "none", "Контактов пока нет.")); return; }
  box.replaceChildren(head, ...list.map((c) => row([[c.name, "c-main"], [c.short, "c-id"]], "tr-con", () => copy(c.address, "Адрес «" + c.name + "» скопирован"))));
}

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

// ================================================================ меню в тенге и заказ
let menu = { products: [], rate: { kzt_per_zec: 0 } };
const order = new Map(); // id товара → количество

function zecFor(kzt) {
  const r = menu.rate.kzt_per_zec;
  if (!r) return "";
  const z = Math.round((kzt * 1e8) / r) / 1e8;
  return String(Number(z.toFixed(z < 0.01 ? 6 : 4)));
}
async function loadMenu() {
  try { menu = await api("/api/menu"); } catch (_) { return; }
  $("#rateLine").textContent = "1 ZEC = " + fmtKzt(menu.rate.kzt_per_zec);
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
  $("#menuGrid").replaceChildren(...menu.products.map((p) => {
    const b = h("button", "dish");
    b.type = "button";
    const qty = order.get(p.id) || 0;
    if (qty) b.classList.add("in");
    b.append(h("span", "dish-name", p.name), h("span", "dish-kzt", fmtKzt(p.kzt)), h("span", "dish-zec", "≈ " + zecFor(p.kzt) + " ZEC"));
    if (qty) b.append(h("span", "dish-qty", "×" + qty));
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
    const minus = h("button", "btn btn-icon qty"); minus.type = "button"; minus.append(icon("minus")); minus.setAttribute("aria-label", "Убрать один: " + p.name);
    const plus = h("button", "btn btn-icon qty"); plus.type = "button"; plus.append(icon("plus")); plus.setAttribute("aria-label", "Добавить ещё: " + p.name);
    minus.addEventListener("click", () => setQty(p.id, qty - 1));
    plus.addEventListener("click", () => setQty(p.id, qty + 1));
    li.append(h("span", "ol-name", p.name), minus, h("span", "ol-qty", String(qty)), plus, h("span", "ol-sum", fmtKzt(p.kzt * qty)));
    return li;
  }));
  const total = lines.reduce((s, l) => s + l.p.kzt * l.qty, 0);
  $("#orderKzt").textContent = fmtKzt(total);
  $("#orderZec").textContent = "≈ " + zecFor(total) + " ZEC";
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
$$("#ptabs button").forEach((b) => b.addEventListener("click", () => {
  const t = b.dataset.ptab;
  $$("#ptabs button").forEach((x) => x.setAttribute("aria-selected", String(x === b)));
  $$(".ppane").forEach((p) => (p.hidden = p.dataset.ppane !== t));
  $("#rateLine").hidden = t !== "menu";
  $("#feedTime").hidden = t !== "events";
}));

// раздел «Меню и курс»
async function renderMenuView() {
  await loadMenu();
  const r = menu.rate;
  $("#rateIn").value = r.kzt_per_zec;
  const when = r.updated ? ", " + new Date(r.updated * 1000).toLocaleString("ru-RU", { day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" }) : "";
  $("#rateNote").textContent = "Сейчас 1 ZEC = " + fmtKzt(r.kzt_per_zec) + ". Источник: " + r.source + when + ".";
  const box = $("#menuTable");
  const head = row([["Название", "c-main"], ["Цена", "c-sum"], ["В ZEC сейчас", "c-sum"], ["", "c-when"]], "th tr-menu");
  if (!menu.products.length) { box.replaceChildren(head, h("div", "none", "Меню пустое. Добавь первую позицию выше.")); return; }
  box.replaceChildren(head, ...menu.products.map((p) => {
    const del = h("button", "btn btn-ghost btn-danger", "Убрать");
    del.type = "button";
    del.addEventListener("click", async () => {
      await api("/api/menu/" + encodeURIComponent(p.id) + "/delete", {});
      toast("check", "Убрано из меню:", p.name);
      renderMenuView();
    });
    return row([[p.name, "c-main"], [fmtKzt(p.kzt), "c-sum"], [zecFor(p.kzt) + " ZEC", "c-sum"], [del, "c-when"]], "tr-menu");
  }));
}
const digits = (s) => Number(String(s).replace(/[^0-9]/g, ""));
$("#rateForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const err = $("#rateError");
  const v = digits($("#rateIn").value);
  try { await api("/api/rate", { kzt_per_zec: v }); err.hidden = true; toast("check", "Курс сохранён:", "1 ZEC = " + fmtKzt(v)); renderMenuView(); }
  catch (x) { err.textContent = x.message; err.hidden = false; }
});
$("#rateLive").addEventListener("click", async () => {
  const err = $("#rateError"), btn = $("#rateLive");
  btn.setAttribute("aria-busy", "true");
  try { const r = await api("/api/rate/refresh", {}); err.hidden = true; toast("check", "Курс с CoinGecko:", "1 ZEC = " + fmtKzt(r.kzt_per_zec)); renderMenuView(); }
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
    renderMenuView();
  } catch (x) { err.textContent = x.message; err.hidden = false; }
});

// ================================================================ палитра команд
const pal = $("#palette"), pq = $("#pq"), plist = $("#plist");
let palItems = [], palSel = 0, palInvoices = [];
const NAV = [
  { label: "Касса", view: "kassa", ico: "kassa" },
  { label: "Счета", view: "invoices", ico: "list" },
  { label: "Переводы", view: "sent", ico: "out" },
  { label: "Контакты", view: "contacts", ico: "users" },
  { label: "Меню и курс", view: "menu", ico: "cup" },
];
async function openPalette() {
  pal.hidden = false;
  pq.value = "";
  palSel = 0;
  renderPalette();
  pq.focus();
  try { palInvoices = (await api("/api/invoices")).filter((i) => i.status === "open" || i.status === "partial").slice(0, 6); renderPalette(); } catch (_) {}
}
function closePalette() { pal.hidden = true; }
function renderPalette() {
  const text = pq.value.trim(), low = text.toLowerCase();
  palItems = [];
  const groups = [];
  if (text) {
    groups.push(["Выполнить", [{ label: "«" + text + "»", hint: "Enter", ico: "bolt", act: () => { run(text); } }]]);
  }
  const nav = NAV.filter((n) => !low || n.label.toLowerCase().includes(low)).map((n) => ({ label: "Перейти: " + n.label, ico: n.ico, act: () => go(n.view) }));
  if (nav.length) groups.push(["Разделы", nav]);
  const inv = palInvoices.filter((i) => !low || i.description.toLowerCase().includes(low) || i.id.includes(low))
    .map((i) => ({ label: cap(i.description) + ", " + i.amount + " ZEC", hint: "№ " + i.id, ico: "list", act: () => showInvoice(i) }));
  if (inv.length) groups.push(["Ждут оплаты", inv]);
  const nodes = [];
  for (const [title, items] of groups) {
    nodes.push(h("li", "grp", title));
    for (const it of items) {
      const idx = palItems.length;
      palItems.push(it);
      const li = h("li", "opt");
      li.setAttribute("role", "option");
      li.setAttribute("aria-selected", String(idx === palSel));
      li.append(icon(it.ico), h("span", "", it.label));
      if (it.hint) li.append(h("small", "", it.hint));
      li.addEventListener("mousemove", () => { if (palSel !== idx) { palSel = idx; mark(); } });
      li.addEventListener("click", () => choose(idx));
      nodes.push(li);
    }
  }
  if (!palItems.length) nodes.push(h("li", "grp", "Ничего не нашлось"));
  plist.replaceChildren(...nodes);
}
function mark() { $$("#plist .opt").forEach((o, i) => o.setAttribute("aria-selected", String(i === palSel))); }
function choose(i) { const it = palItems[i]; if (!it) return; closePalette(); it.act(); }
pq.addEventListener("input", () => { palSel = 0; renderPalette(); });
pq.addEventListener("keydown", (e) => {
  if (e.key === "ArrowDown") { e.preventDefault(); palSel = Math.min(palItems.length - 1, palSel + 1); mark(); }
  else if (e.key === "ArrowUp") { e.preventDefault(); palSel = Math.max(0, palSel - 1); mark(); }
  else if (e.key === "Enter") { e.preventDefault(); choose(palSel); }
});
pal.addEventListener("click", (e) => { if (e.target === pal) closePalette(); });
$("#openPalette").addEventListener("click", openPalette);
$("#kbdMod").textContent = isMac ? "⌘K" : "Ctrl K";

// ================================================================ клавиши
document.addEventListener("keydown", (e) => {
  const typing = /INPUT|TEXTAREA/.test(document.activeElement.tagName);
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") { e.preventDefault(); pal.hidden ? openPalette() : closePalette(); return; }
  if (e.key === "Escape") {
    if (!pal.hidden) closePalette();
    else if (typing) document.activeElement.blur();
    else if (current) resetTicket();
    return;
  }
  if (typing || e.metaKey || e.ctrlKey || e.altKey) return;
  if (e.key === "/" || e.key.toLowerCase() === "n" || e.key.toLowerCase() === "т") { e.preventDefault(); go("kassa"); q.focus(); }
  const n = Number(e.key);
  if (n >= 1 && n <= 5) go(VIEWS[n - 1]);
});

// ================================================================ старт
route();
loadMenu();
loadStatus();
loadActivity();
setInterval(loadActivity, 3000);
setInterval(loadStatus, 15000);
