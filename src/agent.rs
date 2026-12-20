//! Мозг кассы: заказ или фраза → сумма по курсу → подтверждение → счёт с QR → сверка оплаты.
//! Касса только принимает деньги: переводов людям в ней нет.
//! Используется и веб-сервером, и командной строкой.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use zcash_protocol::consensus::NetworkType;

use crate::address::{self, short};
use crate::amount::fmt_zec;
use crate::intent::{self, Intent};
use crate::llm::Llm;
use crate::shop::{self, Line, Product, Rate};
use crate::store::{now, reconcile, Invoice, Quote, Status, Store};
use crate::wallet::Wallet;

pub struct Agent {
    pub store: Store,
    pub wallet: Mutex<Box<dyn Wallet>>,
    pub llm: Option<Llm>,
    pub network: NetworkType,
    /// Чтение-изменение-запись invoices.json по очереди (сервер и фоновая сверка).
    files: Mutex<()>,
    /// Котировки, которые ждут подтверждения кассиром.
    quotes: Mutex<HashMap<String, Pending>>,
    /// Источник рыночного курса ₸ за 1 ZEC (CoinGecko; в тестах — подставной).
    pub rate_source: Box<dyn Fn() -> Result<u64> + Send + Sync>,
    /// Сдвиг часов для тестов сроков. В работе 0.
    pub skew: AtomicI64,
    /// Когда рынок последний раз не ответил: не дёргаем его на каждую букву фразы.
    rate_failed: AtomicI64,
}

/// Пауза перед новым запросом курса после отказа, секунд.
const RATE_RETRY: i64 = 10;

/// Курс с рынка, который ещё можно использовать для новой суммы.
pub const RATE_FRESH: u64 = 60;
/// Если рынок не отвечает, последний рыночный курс годится ещё столько секунд.
pub const RATE_MAX_AGE: u64 = 300;
/// Сколько секунд кассир может думать над подтверждением.
pub const QUOTE_TTL: u64 = 90;
/// Сколько секунд действует сумма счёта в тенге после подтверждения.
pub const INVOICE_TTL: u64 = 300;

/// Котировка до подтверждения: что покупают, сколько ₸ и по какому курсу.
#[derive(Debug, Clone)]
struct Pending {
    id: String,
    kzt: u64,
    description: String,
    items: Vec<Line>,
    /// Для обновления истёкшего счёта — его номер.
    invoice: Option<String>,
    rate: Rate,
    zats: u64,
    confirm_by: u64,
}

/// Подтверждение оплаты: всё посчитано на кассе (на сервере), экран только показывает.
#[derive(Debug, Clone, Serialize)]
pub struct QuoteView {
    pub id: String,
    pub kzt: u64,
    pub description: String,
    pub kzt_per_zec: u64,
    pub rate_source: String,
    /// Когда получен курс и сколько секунд ему сейчас.
    pub rate_at: u64,
    pub rate_age: u64,
    /// Курс не рыночный (только в демо).
    pub demo_rate: bool,
    pub zats: u64,
    pub amount: String,
    /// Сколько секунд на подтверждение.
    pub confirm_in: u64,
    /// Сколько секунд будет действовать счёт.
    pub invoice_ttl: u64,
    /// Обновление истёкшего счёта: его номер и прежняя сумма.
    pub invoice: Option<String>,
    pub previous_amount: Option<String>,
}

/// Ответ на подтверждение: счёт, или курс устарел — новая котировка на повторное подтверждение.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Confirmed {
    Invoice { invoice: InvoiceView },
    Stale { quote: QuoteView },
}

#[derive(Debug, Clone, Serialize)]
pub struct InvoiceView {
    pub id: String,
    pub amount: String,
    pub zats: u64,
    pub description: String,
    pub status: Status,
    pub paid_amount: String,
    pub confirmed: bool,
    pub txid: Option<String>,
    pub uri: String,
    pub created: u64,
    pub paid_at: Option<u64>,
    pub kzt: Option<u64>,
    pub rate: Option<u64>,
    pub items: Vec<Line>,
    /// Версия суммы и QR. Новая версия появляется только после подтверждения нового курса.
    pub version: u32,
    pub rate_at: Option<u64>,
    /// Срок суммы (unix) и сколько секунд осталось. У счёта в ZEC срока нет.
    pub expires: Option<u64>,
    pub expires_in: Option<u64>,
    /// Картинка QR действующей версии; None — QR сейчас показывать нельзя.
    pub qr: Option<String>,
    pub paid_version: Option<u32>,
    pub late: bool,
    pub extra_amount: Option<String>,
    pub cancelled: bool,
    /// Сколько ещё доплатить (после частичной оплаты QR просит именно столько).
    pub due_amount: String,
}

/// Меню и курс для экрана кассы.
#[derive(Debug, Clone, Serialize)]
pub struct MenuView {
    pub products: Vec<Product>,
    pub rate: Rate,
}

/// Событие для ленты: счёт выставлен, оплачен, отменён, перевод отправлен.
#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub kind: &'static str,
    pub at: u64,
    pub title: String,
    pub amount: String,
    pub invoice: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Activity {
    /// Получено за сегодня (по UTC+5, время Астаны).
    pub today_in: String,
    /// Из них в тенге (по счетам, выставленным в ₸).
    pub today_in_kzt: u64,
    pub today_paid: usize,
    pub open: usize,
    pub events: Vec<Event>,
}

impl InvoiceView {
    pub fn at(i: &Invoice, now: u64) -> Self {
        let mut i = i.clone();
        i.ensure_quotes();
        let status = i.status_at(now);
        let active = i.active().cloned();
        let expires = active.as_ref().and_then(|q| q.expires);
        InvoiceView {
            version: i.version,
            rate_at: active.as_ref().and_then(|q| q.rate_at),
            expires,
            expires_in: expires.map(|e| e.saturating_sub(now)),
            due_amount: fmt_zec(i.due()),
            // `due` в адресе — чтобы после частичной оплаты экран перерисовал QR на остаток
            qr: matches!(status, Status::Open | Status::Partial)
                .then(|| format!("/api/invoices/{}/qr.svg?v={}&due={}", i.id, i.version, i.due())),
            paid_version: i.paid_version,
            late: i.late,
            extra_amount: (i.extra_zats > 0).then(|| fmt_zec(i.extra_zats)),
            cancelled: i.cancelled,
            id: i.id.clone(),
            amount: fmt_zec(i.zats),
            zats: i.zats,
            description: i.description.clone(),
            status,
            paid_amount: fmt_zec(i.paid_zats),
            confirmed: i.confirmed,
            txid: i.txids.last().cloned(),
            uri: i.uri(),
            created: i.created,
            paid_at: i.paid_at,
            kzt: i.kzt,
            rate: i.rate,
            items: i.items.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Understood {
    pub amount: String,
    pub note: String,
    pub source: &'static str,
    pub kzt: Option<u64>,
    /// Почему модель не использована (если была подключена).
    pub llm_note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Outcome {
    Invoice { invoice: InvoiceView, understood: Understood },
    /// Счёт в тенге: сначала подтверждение суммы по актуальному курсу.
    Quote { quote: QuoteView, understood: Understood },
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusView {
    pub wallet: &'static str,
    pub network: &'static str,
    pub address: String,
    pub address_short: String,
    pub balance: String,
    /// true — у кассы только ключ просмотра: она видит оплаты, но потратить их не может.
    pub view_only: Option<bool>,
    pub llm: bool,
}

impl Agent {
    pub fn new(store: Store, wallet: Box<dyn Wallet>, llm: Option<Llm>) -> Result<Self> {
        Ok(Agent {
            store,
            wallet: Mutex::new(wallet),
            llm,
            network: NetworkType::Test,
            files: Mutex::new(()),
            quotes: Mutex::new(HashMap::new()),
            rate_source: Box::new(shop::fetch_rate),
            skew: AtomicI64::new(0),
            rate_failed: AtomicI64::new(0),
        })
    }

    fn w(&self) -> std::sync::MutexGuard<'_, Box<dyn Wallet>> {
        self.wallet.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn lock_files(&self) -> std::sync::MutexGuard<'_, ()> {
        self.files.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Адрес, на который касса просит платить. Проверяем, что он из testnet и скрытый:
    /// на открытый адрес сумма и заметка платежа были бы видны всем.
    fn pay_address(&self) -> Result<String> {
        let address = self.w().address()?;
        if !address::check(&address, self.network)?.shielded {
            bail!("адрес кассы открытый (transparent): оплата была бы видна всем. Нужен скрытый адрес");
        }
        Ok(address)
    }

    pub fn wallet_kind(&self) -> &'static str {
        self.w().kind()
    }
    fn demo(&self) -> bool {
        self.wallet_kind() == "demo"
    }

    /// Часы кассы (в тестах можно сдвинуть).
    pub fn now(&self) -> u64 {
        (now() as i64 + self.skew.load(Ordering::Relaxed)).max(0) as u64
    }

    /// Курс для новой суммы. Свежий рыночный курс (не старше RATE_FRESH) — сразу;
    /// иначе спрашиваем рынок. Рынок молчит — годится рыночный курс не старше RATE_MAX_AGE.
    /// Выдуманных курсов в реальном режиме нет: без рынка счёт в тенге не выставляется.
    pub fn market_rate(&self) -> Result<Rate> {
        let now = self.now();
        let stored = self.store.rate()?;
        let live = stored.source == "CoinGecko" && stored.kzt_per_zec > 0;
        if live && now.saturating_sub(stored.updated) <= RATE_FRESH {
            return Ok(stored);
        }
        match (self.rate_source)() {
            Ok(v) => self.set_rate(v, "CoinGecko"),
            Err(_) if live && now.saturating_sub(stored.updated) <= RATE_MAX_AGE => Ok(stored),
            Err(_) if self.demo() => Ok(Rate { kzt_per_zec: shop::DEMO_RATE, updated: now, source: shop::DEMO_SOURCE.into() }),
            Err(e) => bail!("нет актуального курса ZEC ({e}). Счёт в тенге сейчас выставить нельзя, можно выставить счёт в ZEC"),
        }
    }

    /// Курс для показа «≈ ₸» на экране. Ничего не решает, сумм по нему не считаем.
    fn display_rate(&self) -> Result<Rate> {
        let r = self.store.rate()?;
        if r.kzt_per_zec == 0 && self.demo() {
            return Ok(Rate { kzt_per_zec: shop::DEMO_RATE, updated: 0, source: shop::DEMO_SOURCE.into() });
        }
        Ok(r)
    }

    fn quote_view(&self, p: &Pending, previous: Option<u64>) -> QuoteView {
        let now = self.now();
        QuoteView {
            id: p.id.clone(),
            kzt: p.kzt,
            description: p.description.clone(),
            kzt_per_zec: p.rate.kzt_per_zec,
            rate_source: p.rate.source.clone(),
            rate_at: p.rate.updated,
            rate_age: now.saturating_sub(p.rate.updated),
            demo_rate: p.rate.source != "CoinGecko",
            zats: p.zats,
            amount: fmt_zec(p.zats),
            confirm_in: p.confirm_by.saturating_sub(now),
            invoice_ttl: INVOICE_TTL,
            invoice: p.invoice.clone(),
            previous_amount: previous.map(fmt_zec),
        }
    }

    /// Котировка суммы в тенге по актуальному курсу. Счёт ещё не создаётся.
    fn new_quote(&self, kzt: u64, description: &str, items: Vec<Line>, invoice: Option<String>) -> Result<QuoteView> {
        let rate = self.market_rate()?;
        let zats = shop::kzt_to_zats(kzt, rate.kzt_per_zec)?;
        let p = Pending {
            id: crate::store::new_id(),
            kzt,
            description: description.to_string(),
            items,
            invoice: invoice.clone(),
            rate,
            zats,
            confirm_by: self.now() + QUOTE_TTL,
        };
        let previous = match &invoice {
            Some(id) => Some(self.find(id)?.zats),
            None => None,
        };
        let view = self.quote_view(&p, previous);
        let mut q = self.quotes.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.now();
        q.retain(|_, p| p.confirm_by + QUOTE_TTL > now);
        q.insert(p.id.clone(), p);
        Ok(view)
    }

    fn find(&self, id: &str) -> Result<Invoice> {
        self.store.invoices()?.into_iter().find(|i| i.id == id).ok_or_else(|| anyhow!("нет счёта {id}"))
    }

    /// Заказ из меню → котировка на подтверждение.
    pub fn quote_order(&self, order: &[(String, u32)]) -> Result<QuoteView> {
        let lines = self.order_lines(order)?;
        let total: u64 = lines.iter().map(|l| l.kzt * l.qty as u64).sum();
        self.new_quote(total, &shop::describe(&lines), lines, None)
    }

    /// Истёкший счёт → котировка по текущему курсу на ту же сумму в тенге.
    pub fn requote(&self, id: &str) -> Result<QuoteView> {
        let inv = self.find(id)?;
        let kzt = inv.kzt.ok_or_else(|| anyhow!("счёт в ZEC не зависит от курса, его сумма не меняется"))?;
        if inv.status_at(self.now()) != Status::Expired {
            bail!("обновить можно только истёкший счёт, по которому ещё не пришли деньги");
        }
        self.new_quote(kzt, &inv.description, inv.items.clone(), Some(inv.id))
    }

    /// Кассир подтвердил сумму. Если котировка устарела, сумма не подменяется:
    /// возвращаем новую котировку на повторное подтверждение.
    pub fn confirm(&self, quote_id: &str, invoice: Option<&str>) -> Result<Confirmed> {
        let p = {
            let mut q = self.quotes.lock().unwrap_or_else(|e| e.into_inner());
            q.remove(quote_id).ok_or_else(|| anyhow!("котировка устарела, нажми «Перейти к оплате» ещё раз"))?
        };
        if p.invoice.as_deref() != invoice {
            bail!("котировка относится к другому счёту");
        }
        let now = self.now();
        if now > p.confirm_by {
            let quote = self.new_quote(p.kzt, &p.description, p.items, p.invoice)?;
            return Ok(Confirmed::Stale { quote });
        }
        let q = Quote {
            v: 1,
            zats: p.zats,
            kzt: Some(p.kzt),
            rate: Some(p.rate.kzt_per_zec),
            rate_at: Some(p.rate.updated),
            issued: now,
            expires: Some(now + INVOICE_TTL),
        };
        let inv = match p.invoice {
            None => {
                let address = self.pay_address()?;
                let _g = self.lock_files();
                self.store.new_invoice(&address, &p.description, q, p.items, now)?
            }
            Some(id) => {
                self.poll()?; // вдруг по старому QR уже пришли деньги
                let _g = self.lock_files();
                let mut all = self.store.invoices()?;
                let inv = all.iter_mut().find(|i| i.id == id).ok_or_else(|| anyhow!("нет счёта {id}"))?;
                inv.renew(q, now)?;
                let out = inv.clone();
                self.store.save_invoices(&all)?;
                out
            }
        };
        Ok(Confirmed::Invoice { invoice: InvoiceView::at(&inv, now) })
    }

    /// Данные для QR: только действующая версия неистёкшего счёта.
    pub fn qr_uri(&self, id: &str, v: Option<u32>) -> Result<String> {
        let inv = self.find(id)?;
        let mut i = inv.clone();
        i.ensure_quotes();
        match i.status_at(self.now()) {
            Status::Open | Status::Partial => {}
            Status::Expired => bail!("срок счёта истёк: QR недействителен"),
            _ => bail!("по этому счёту QR больше не показываем"),
        }
        if v.is_some_and(|v| v != i.version) {
            bail!("версия QR устарела: у счёта уже версия {}", i.version);
        }
        Ok(i.uri())
    }

    pub fn is_demo(&self) -> bool {
        self.w().kind() == "demo"
    }

    pub fn status(&self) -> Result<StatusView> {
        let mut w = self.w();
        let address = w.address()?;
        Ok(StatusView {
            wallet: w.kind(),
            network: "testnet",
            address_short: short(&address),
            address,
            balance: fmt_zec(w.balance()?),
            view_only: w.can_spend()?.map(|s| !s),
            llm: self.llm.is_some(),
        })
    }

    /// Понять фразу кассира. Сумму всегда выбирают правила; модель (если есть) нужна
    /// только для фраз, которые правила не разобрали, и проверяется ими же (`ground`).
    pub fn understand(&self, text: &str, use_llm: bool) -> Result<(Intent, Option<String>)> {
        // «скинь…», «не…», «отмени…» — ничего не делаем, даже если модель поняла бы фразу иначе.
        intent::refuse_phrase(text)?;
        let ruled = intent::rules(text);
        match &ruled {
            // Сумму в тенге всегда пересчитывает касса по курсу, модель тут не нужна.
            Ok(i) if i.kzt.is_some() => return Ok((self.priced(i.clone(), !use_llm)?, None)),
            Ok(i) => return Ok((i.clone(), None)),
            Err(_) => {}
        }
        let mut llm_note = None;
        if let (true, Some(llm)) = (use_llm, &self.llm) {
            match llm.extract(text) {
                Ok(m) => return Ok((m, None)),
                Err(e) => llm_note = Some(e.to_string()),
            }
        }
        match ruled {
            Ok(i) => Ok((i, llm_note)),
            Err(e) => Err(e),
        }
    }

    pub fn ask(&self, text: &str) -> Result<Outcome> {
        let (i, llm_note) = self.understand(text, true)?;
        let understood = Understood { amount: i.amount.clone(), note: i.note.clone(), source: i.source, kzt: i.kzt, llm_note };
        match i.kzt {
            // Счёт в тенге — через подтверждение суммы по актуальному курсу.
            Some(kzt) => {
                let quote = self.new_quote(kzt, &i.note, vec![], None)?;
                Ok(Outcome::Quote { quote, understood })
            }
            // Счёт в ZEC — сумма фиксирована, от курса не зависит.
            None => Ok(Outcome::Invoice { invoice: self.create_invoice(i.zats, &i.note)?, understood }),
        }
    }

    /// Счёт в ZEC: без курса и без срока.
    pub fn create_invoice(&self, zats: u64, description: &str) -> Result<InvoiceView> {
        if zats == 0 {
            bail!("сумма должна быть больше нуля");
        }
        let address = self.pay_address()?;
        let now = self.now();
        let q = Quote { v: 1, zats, kzt: None, rate: None, rate_at: None, issued: now, expires: None };
        let _g = self.lock_files();
        Ok(InvoiceView::at(&self.store.new_invoice(&address, description, q, vec![], now)?, now))
    }

    /// Тенге → ZEC по актуальному курсу. Для подсказки при вводе хватает последнего
    /// рыночного курса: иначе касса спрашивала бы CoinGecko на каждую букву.
    fn priced(&self, mut i: Intent, hint: bool) -> Result<Intent> {
        if let Some(k) = i.kzt {
            let stored = self.store.rate()?;
            let recent = stored.source == "CoinGecko" && self.now().saturating_sub(stored.updated) <= RATE_MAX_AGE;
            let rate = if hint && recent {
                stored
            } else {
                let now = self.now() as i64;
                if hint && now - self.rate_failed.load(Ordering::Relaxed) < RATE_RETRY {
                    bail!("нет актуального курса ZEC. Счёт в тенге сейчас выставить нельзя, можно выставить счёт в ZEC");
                }
                self.market_rate().inspect_err(|_| self.rate_failed.store(now, Ordering::Relaxed))?
            };
            i.zats = shop::kzt_to_zats(k, rate.kzt_per_zec)?;
            i.amount = fmt_zec(i.zats);
        }
        Ok(i)
    }

    pub fn menu(&self) -> Result<MenuView> {
        let _g = self.lock_files();
        let products = self.products()?;
        Ok(MenuView { products, rate: self.display_rate()? })
    }

    /// Меню из файла. Вызывать под lock_files: чтение и запись — одна операция.
    fn products(&self) -> Result<Vec<Product>> {
        Ok(match self.store.menu()? {
            Some(p) => p,
            None => {
                let p = shop::seed_menu();
                self.store.save_menu(&p)?;
                p
            }
        })
    }

    pub fn add_product(&self, name: &str, kzt: u64) -> Result<MenuView> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            bail!("название: от 1 до 40 символов");
        }
        if kzt == 0 || kzt > 10_000_000 {
            bail!("цена в тенге: от 1 до 10 000 000");
        }
        let _g = self.lock_files();
        let mut m = self.products()?;
        m.push(Product { id: crate::store::new_id(), name: name.to_string(), kzt });
        self.store.save_menu(&m)?;
        drop(_g);
        self.menu()
    }

    pub fn remove_product(&self, id: &str) -> Result<MenuView> {
        let _g = self.lock_files();
        let mut m = self.products()?;
        m.retain(|p| p.id != id);
        self.store.save_menu(&m)?;
        drop(_g);
        self.menu()
    }

    pub fn set_rate(&self, kzt_per_zec: u64, source: &str) -> Result<Rate> {
        if !(1_000..1_000_000_000).contains(&kzt_per_zec) {
            bail!("курс должен быть от 1 000 до 1 000 000 000 ₸ за 1 ZEC");
        }
        let r = Rate { kzt_per_zec, updated: self.now(), source: source.to_string() };
        let _g = self.lock_files();
        self.store.save_rate(&r)?;
        Ok(r)
    }

    pub fn refresh_rate(&self) -> Result<Rate> {
        self.set_rate((self.rate_source)()?, "CoinGecko")
    }

    /// Позиции заказа по текущему меню (цены берутся с сервера, не с экрана).
    fn order_lines(&self, order: &[(String, u32)]) -> Result<Vec<Line>> {
        let menu = self.menu()?.products;
        let mut lines = vec![];
        for (id, qty) in order {
            if *qty == 0 || *qty > 99 {
                bail!("количество от 1 до 99");
            }
            let p = menu.iter().find(|p| &p.id == id).ok_or_else(|| anyhow!("этого товара уже нет в меню"))?;
            lines.push(Line { name: p.name.clone(), qty: *qty, kzt: p.kzt });
        }
        if lines.is_empty() {
            bail!("заказ пустой: выбери что-нибудь из меню");
        }
        Ok(lines)
    }

    pub fn invoices(&self) -> Result<Vec<InvoiceView>> {
        let now = self.now();
        let mut v: Vec<InvoiceView> = self.store.invoices()?.iter().map(|i| InvoiceView::at(i, now)).collect();
        v.reverse();
        Ok(v)
    }

    pub fn invoice(&self, id: &str) -> Result<InvoiceView> {
        Ok(InvoiceView::at(&self.find(id)?, self.now()))
    }

    /// Отменить неоплаченный счёт.
    pub fn cancel_invoice(&self, id: &str) -> Result<InvoiceView> {
        let _g = self.lock_files();
        let mut all = self.store.invoices()?;
        let inv = all.iter_mut().find(|i| i.id == id).ok_or_else(|| anyhow!("нет счёта {id}"))?;
        match inv.status {
            Status::Paid => bail!("счёт уже оплачен — отменить нельзя"),
            Status::Partial => bail!("по счёту уже пришла часть денег — отменить нельзя"),
            _ => {
                inv.status = Status::Cancelled;
                inv.cancelled = true;
            }
        }
        let view = InvoiceView::at(inv, self.now());
        self.store.save_invoices(&all)?;
        Ok(view)
    }

    /// Лента событий и цифры за сегодня.
    pub fn activity(&self) -> Result<Activity> {
        const ASTANA: u64 = 5 * 3600;
        let day = |t: u64| (t + ASTANA) / 86_400;
        let now = self.now();
        let today = day(now);
        let invoices = self.store.invoices()?;
        let mut events = vec![];
        for i in &invoices {
            let amount = fmt_zec(i.zats);
            events.push(Event { kind: "created", at: i.created, title: i.description.clone(), amount: amount.clone(), invoice: Some(i.id.clone()) });
            if let (Status::Paid, Some(t)) = (i.status, i.paid_at) {
                events.push(Event { kind: "paid", at: t, title: i.description.clone(), amount, invoice: Some(i.id.clone()) });
            }
        }
        // новые сверху; в одну и ту же секунду оплата идёт выше выставления
        let rank = |e: &Event| u8::from(e.kind == "created");
        events.sort_by(|a, b| b.at.cmp(&a.at).then(rank(a).cmp(&rank(b))));
        events.truncate(40);
        let paid_today: Vec<&Invoice> =
            invoices.iter().filter(|i| i.status == Status::Paid && i.paid_at.is_some_and(|t| day(t) == today)).collect();
        Ok(Activity {
            today_in: fmt_zec(paid_today.iter().map(|i| i.paid_zats).sum()),
            today_in_kzt: paid_today.iter().filter_map(|i| i.kzt).sum(),
            today_paid: paid_today.len(),
            open: invoices.iter().filter(|i| matches!(i.status_at(now), Status::Open | Status::Partial | Status::Expired)).count(),
            events,
        })
    }

    /// Демо: оплатить счёт «как клиент».
    /// Платит действующую версию, как кошелёк покупателя по QR.
    pub fn simulate_pay(&self, id: &str) -> Result<InvoiceView> {
        let mut inv = self.find(id)?;
        inv.ensure_quotes();
        match inv.status_at(self.now()) {
            Status::Open | Status::Partial => {}
            Status::Expired => bail!("срок счёта истёк: обнови его по текущему курсу"),
            _ => return self.invoice(id),
        }
        let left = inv.due();
        if left == 0 {
            return self.invoice(id);
        }
        self.w().simulate_incoming(left, &inv.memo())?;
        self.poll()?;
        self.invoice(id)
    }

    /// Сверка счетов с кошельком. Возвращает только что оплаченные счета.
    pub fn poll(&self) -> Result<Vec<String>> {
        let incoming = self.w().incoming()?;
        let _g = self.lock_files();
        let mut all = self.store.invoices()?;
        let snap = |all: &[Invoice]| serde_json::to_string(all).unwrap_or_default();
        let before = snap(&all);
        let newly = reconcile(&mut all, &incoming, self.now());
        if before != snap(&all) {
            self.store.save_invoices(&all)?;
        }
        Ok(newly)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::wallet::DemoWallet;
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;

    pub fn agent() -> (Agent, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("zeckassa-a-{}", crate::store::new_id()));
        let store = Store::open(&dir, "demo").unwrap();
        let wallet = Box::new(DemoWallet::open(&dir).unwrap());
        let mut a = Agent::new(store, wallet, None).unwrap();
        a.rate_source = Box::new(|| bail!("в тестах нет сети"));
        (a, dir)
    }

    /// Касса с «рынком», курс которого задаёт тест (0 — рынок недоступен).
    fn market(a: &mut Agent, start: u64) -> Arc<AtomicU64> {
        let r = Arc::new(AtomicU64::new(start));
        let r2 = r.clone();
        a.rate_source = Box::new(move || match r2.load(Ordering::Relaxed) {
            0 => bail!("CoinGecko не отвечает"),
            v => Ok(v),
        });
        r
    }
    fn later(a: &Agent, secs: i64) {
        a.skew.fetch_add(secs, Ordering::Relaxed);
    }
    fn invoice_of(c: Confirmed) -> InvoiceView {
        match c {
            Confirmed::Invoice { invoice } => invoice,
            Confirmed::Stale { .. } => panic!("ожидали счёт"),
        }
    }
    fn order(a: &Agent, names: &[(&str, u32)]) -> Vec<(String, u32)> {
        let m = a.menu().unwrap().products;
        names.iter().map(|(n, q)| (m.iter().find(|p| p.name == *n).unwrap().id.clone(), *q)).collect()
    }

    #[test]
    fn tenge_menu_and_phrases() {
        let (mut a, _dir) = agent();
        market(&mut a, 300_000);
        // фраза в тенге → подтверждение, а не сразу счёт
        let Outcome::Quote { quote, understood } = a.ask("выстави счёт на 1500 тг за латте").unwrap() else { panic!() };
        assert_eq!((quote.amount.as_str(), quote.kzt, understood.kzt), ("0.005", 1500, Some(1500)));
        assert_eq!((quote.rate_source.as_str(), quote.demo_rate, quote.invoice_ttl), ("CoinGecko", false, INVOICE_TTL));
        let inv = invoice_of(a.confirm(&quote.id, None).unwrap());
        assert_eq!((inv.amount.as_str(), inv.kzt, inv.expires_in), ("0.005", Some(1500), Some(INVOICE_TTL)));
        assert!(a.confirm(&quote.id, None).is_err(), "одну котировку дважды не подтвердить");
        // заказ из меню
        let q = a.quote_order(&order(&a, &[("Латте", 2), ("Самса", 1)])).unwrap();
        assert_eq!((q.kzt, q.zats, q.description.as_str()), (3800, 1_266_667, "Латте ×2, Самса"));
        let inv = invoice_of(a.confirm(&q.id, None).unwrap());
        assert!(a.quote_order(&[]).is_err());
        assert!(a.set_rate(5, "CoinGecko").is_err());
        let paid = a.simulate_pay(&inv.id).unwrap();
        assert_eq!(paid.status, Status::Paid);
        assert_eq!(a.activity().unwrap().today_in_kzt, 3800 + 0);
    }

    #[test]
    fn rate_change_between_order_and_payment() {
        // 30 000 ₸; при заказе 1 ZEC = 300 000 ₸ → 0.1 ZEC
        let (mut a, _dir) = agent();
        a.add_product("Торт", 30_000).unwrap();
        let rate = market(&mut a, 300_000);
        let items = order(&a, &[("Торт", 1)]);
        let q1 = a.quote_order(&items).unwrap();
        assert_eq!(q1.amount, "0.1");

        // кассир медлит, курс стал 299 000 ₸: подтверждение не подменяет сумму молча
        rate.store(299_000, Ordering::Relaxed);
        later(&a, QUOTE_TTL as i64 + 1);
        let Confirmed::Stale { quote: q2 } = a.confirm(&q1.id, None).unwrap() else { panic!("устаревшая котировка") };
        assert_eq!((q2.amount.as_str(), q2.kzt_per_zec, q2.rate_age), ("0.10033445", 299_000, 0));

        // подтвердил новую сумму — счёт ровно на неё, QR из той же версии
        let inv = invoice_of(a.confirm(&q2.id, None).unwrap());
        assert_eq!((inv.zats, inv.version, inv.status), (10_033_445, 1, Status::Open));
        assert!(inv.uri.contains("amount=0.10033445&"));
        assert!(inv.qr.as_deref().unwrap().starts_with(&format!("/api/invoices/{}/qr.svg?v=1&", inv.id)));
        assert_eq!(a.qr_uri(&inv.id, Some(1)).unwrap(), inv.uri);

        // курс меняется дальше, но у выставленного счёта сумма та же
        rate.store(250_000, Ordering::Relaxed);
        later(&a, 200);
        assert_eq!(a.invoice(&inv.id).unwrap().amount, "0.10033445");
    }

    #[test]
    fn expired_invoice_hides_qr_and_renews_with_new_version() {
        let (mut a, _dir) = agent();
        a.add_product("Торт", 30_000).unwrap();
        let rate = market(&mut a, 300_000);
        let q = a.quote_order(&order(&a, &[("Торт", 1)])).unwrap();
        let inv = invoice_of(a.confirm(&q.id, None).unwrap());
        assert!(a.requote(&inv.id).is_err(), "действующий счёт не обновить");

        later(&a, INVOICE_TTL as i64 + 1);
        let v = a.invoice(&inv.id).unwrap();
        assert_eq!((v.status, v.qr.clone(), v.expires_in), (Status::Expired, None, Some(0)));
        assert!(a.qr_uri(&inv.id, Some(1)).unwrap_err().to_string().starts_with("срок счёта истёк"));
        assert!(a.simulate_pay(&inv.id).is_err(), "по истёкшему QR платить нельзя");

        // обновление: новый курс → подтверждение → версия 2
        rate.store(299_000, Ordering::Relaxed);
        let rq = a.requote(&inv.id).unwrap();
        assert_eq!((rq.amount.as_str(), rq.previous_amount.as_deref(), rq.invoice.as_deref()), ("0.10033445", Some("0.1"), Some(inv.id.as_str())));
        assert!(a.confirm(&rq.id, None).is_err(), "котировку обновления нельзя выдать за новый заказ");
        let rq = a.requote(&inv.id).unwrap();
        let v2 = invoice_of(a.confirm(&rq.id, Some(&inv.id)).unwrap());
        assert_eq!((v2.id.as_str(), v2.version, v2.zats, v2.status), (inv.id.as_str(), 2, 10_033_445, Status::Open));
        assert!(v2.uri.contains("amount=0.10033445&"));
        assert!(v2.qr.as_deref().unwrap().starts_with(&format!("/api/invoices/{}/qr.svg?v=2&", inv.id)));
        assert!(a.qr_uri(&inv.id, Some(1)).unwrap_err().to_string().starts_with("версия QR устарела"));
        assert_eq!(a.qr_uri(&inv.id, Some(2)).unwrap(), v2.uri);

        // оплата новой версии закрывает счёт
        let paid = a.simulate_pay(&inv.id).unwrap();
        assert_eq!((paid.status, paid.paid_version, paid.late, paid.extra_amount), (Status::Paid, Some(2), false, None));
    }

    #[test]
    fn late_payment_by_old_qr_is_counted_once() {
        let (mut a, _dir) = agent();
        a.add_product("Торт", 30_000).unwrap();
        let rate = market(&mut a, 300_000);
        let q = a.quote_order(&order(&a, &[("Торт", 1)])).unwrap();
        let v1 = invoice_of(a.confirm(&q.id, None).unwrap());
        let memo_v1 = format!("INV:{} Торт", v1.id);
        later(&a, (INVOICE_TTL + crate::store::GRACE) as i64 + 10);
        rate.store(299_000, Ordering::Relaxed);
        let rq = a.requote(&v1.id).unwrap();
        invoice_of(a.confirm(&rq.id, Some(&v1.id)).unwrap());

        // покупатель оплатил старый QR, кошелёк показал перевод дважды
        a.w().simulate_incoming(10_000_000, &memo_v1).unwrap();
        assert_eq!(a.poll().unwrap(), vec![v1.id.clone()]);
        assert!(a.poll().unwrap().is_empty(), "повторная сверка не создаёт вторую оплату");
        let i = a.invoice(&v1.id).unwrap();
        assert_eq!((i.status, i.paid_version, i.late, i.paid_amount.as_str()), (Status::Paid, Some(1), true, "0.1"));
        assert_eq!(a.activity().unwrap().today_paid, 1);
        // новый QR после этого уже не платится
        assert_eq!(a.simulate_pay(&v1.id).unwrap().paid_amount, "0.1");
    }

    #[test]
    fn no_market_rate_means_no_tenge_invoice_in_real_mode_rules() {
        let (mut a, _dir) = agent();
        let rate = market(&mut a, 0);
        // демо без сети: подписанный демо-курс
        let q = a.quote_order(&order(&a, &[("Латте", 1)])).unwrap();
        assert!(q.demo_rate && q.rate_source == crate::shop::DEMO_SOURCE);

        // рыночный курс есть, потом рынок пропал: курс до RATE_MAX_AGE годится, старше — нет
        rate.store(300_000, Ordering::Relaxed);
        a.market_rate().unwrap();
        rate.store(0, Ordering::Relaxed);
        later(&a, RATE_FRESH as i64 + 5);
        assert_eq!(a.market_rate().unwrap().source, "CoinGecko");
        later(&a, RATE_MAX_AGE as i64);
        assert_eq!(a.market_rate().unwrap().source, crate::shop::DEMO_SOURCE, "в демо — только подписанный демо-курс");
        // счёт в ZEC от курса не зависит
        assert_eq!(a.create_invoice(500_000, "латте").unwrap().expires, None);
    }

    /// Демо-кошелёк, который представляется настоящим: проверяем правила реального режима.
    struct RealLike(DemoWallet);
    impl Wallet for RealLike {
        fn kind(&self) -> &'static str {
            "zingo"
        }
        fn address(&mut self) -> Result<String> {
            self.0.address()
        }
        fn balance(&mut self) -> Result<u64> {
            self.0.balance()
        }
        fn incoming(&mut self) -> Result<Vec<crate::wallet::Incoming>> {
            self.0.incoming()
        }
    }

    /// Модель на локальном порту, которая на любую фразу отвечает «счёт на 0.1».
    fn yes_man_llm() -> crate::llm::Llm {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                // Дочитываем запрос целиком (заголовки и тело), иначе клиент может получить
                // обрыв соединения, ещё не отправив тело, и тест иногда падает.
                let mut req = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let Ok(n) = c.read(&mut buf) else { break };
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text[..end]
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                            .unwrap_or(0);
                        if req.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let content = r#"{"amount":"0.1","note":"кофе"}"#;
                let body = serde_json::json!({ "message": { "content": content } }).to_string();
                let _ = write!(c, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            }
        });
        crate::llm::Llm { url, model: "test".into() }
    }

    #[test]
    fn model_cannot_make_a_transfer_or_skip_rules() {
        let dir = std::env::temp_dir().join(format!("zeckassa-l-{}", crate::store::new_id()));
        let store = Store::open(&dir, "demo").unwrap();
        let w = DemoWallet::open(&dir).unwrap();
        let a = Agent::new(store, Box::new(w), Some(yes_man_llm())).unwrap();
        // фразу, которую правила не разобрали, модель дополняет — сумма всё равно из фразы
        let Outcome::Invoice { understood, invoice } = a.ask("кофе с собой 0.1").unwrap() else { panic!() };
        assert_eq!((understood.source, invoice.amount.as_str()), ("модель", "0.1"));
        // перевод, «не» и «отмени» не проходят, даже если модель отвечает уверенно
        for p in ["скинь 0.1 Маше", "не выставляй 0.1", "отмени 0.1"] {
            assert!(a.ask(p).is_err(), "{p}");
        }
        assert!(a.ask("скинь 0.1 Маше").unwrap_err().to_string().contains("только принимает оплату"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn partial_payment_qr_asks_for_the_rest() {
        let (a, _dir) = agent();
        let inv = a.create_invoice(1_000_000, "латте").unwrap();
        a.w().simulate_incoming(400_000, &format!("INV:{} латте", inv.id)).unwrap();
        a.poll().unwrap();
        let v = a.invoice(&inv.id).unwrap();
        assert_eq!((v.status, v.due_amount.as_str(), v.amount.as_str()), (Status::Partial, "0.006", "0.01"));
        assert!(v.uri.contains("amount=0.006&"), "{}", v.uri);
        assert_eq!(a.qr_uri(&inv.id, Some(1)).unwrap(), v.uri);
        assert!(v.qr.unwrap().ends_with("&due=600000"));
        let paid = a.simulate_pay(&inv.id).unwrap();
        assert_eq!((paid.status, paid.paid_amount.as_str(), paid.extra_amount), (Status::Paid, "0.01", None));
    }

    #[test]
    fn real_mode_never_uses_made_up_rate() {
        let dir = std::env::temp_dir().join(format!("zeckassa-r-{}", crate::store::new_id()));
        let store = Store::open(&dir, "zingo").unwrap();
        let mut a = Agent::new(store, Box::new(RealLike(DemoWallet::open(&dir).unwrap())), None).unwrap();
        let rate = market(&mut a, 0);
        assert_eq!(a.menu().unwrap().rate.kzt_per_zec, 0, "курса нет — на экране прочерк, а не выдуманное число");
        let e = a.quote_order(&order(&a, &[("Латте", 1)])).unwrap_err().to_string();
        assert!(e.starts_with("нет актуального курса"), "{e}");
        assert!(a.ask("выстави счёт на 1500 тг за латте").is_err());
        // счёт в ZEC можно и без курса
        let Outcome::Invoice { invoice, .. } = a.ask("выстави счёт на 0.005 за латте").unwrap() else { panic!() };
        assert_eq!(invoice.amount, "0.005");
        // имитация оплаты в реальном режиме невозможна
        assert!(a.simulate_pay(&invoice.id).is_err());

        // рынок ответил — счёт в тенге по рыночному курсу; устарел и молчит — снова отказ
        rate.store(310_000, Ordering::Relaxed);
        let q = a.quote_order(&order(&a, &[("Латте", 1)])).unwrap();
        assert_eq!((q.kzt_per_zec, q.demo_rate), (310_000, false));
        rate.store(0, Ordering::Relaxed);
        later(&a, RATE_MAX_AGE as i64 + 1);
        assert!(a.quote_order(&order(&a, &[("Латте", 1)])).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invoice_flow_end_to_end() {
        let (a, dir) = agent();
        let Outcome::Invoice { invoice, .. } = a.ask("выстави счёт на 0.05 за латте").unwrap() else { panic!() };
        assert_eq!((invoice.amount.as_str(), invoice.status), ("0.05", Status::Open));
        assert!(a.poll().unwrap().is_empty());
        let paid = a.simulate_pay(&invoice.id).unwrap();
        assert_eq!(paid.status, Status::Paid);
        assert!(paid.txid.is_some());
        assert_eq!(a.status().unwrap().balance, "2.05");

        // лента и цифры за сегодня
        let act = a.activity().unwrap();
        assert_eq!((act.today_in.as_str(), act.today_paid, act.open), ("0.05", 1, 0));
        assert_eq!(act.events[0].kind, "paid");

        // отмена: оплаченный нельзя, открытый можно
        assert!(a.cancel_invoice(&invoice.id).is_err());
        let open = a.create_invoice(2_000_000, "самса").unwrap();
        assert_eq!(a.activity().unwrap().open, 1);
        assert_eq!(a.cancel_invoice(&open.id).unwrap().status, Status::Cancelled);
        assert_eq!(a.activity().unwrap().open, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cashier_only_receives() {
        let (a, dir) = agent();
        for p in ["скинь 0.1 Айдару за обед", "переведи 1500 тг Маше", "оплати счёт 0.05", "send 0.01 to Aidar"] {
            let e = a.ask(p).unwrap_err().to_string();
            assert!(e.contains("только принимает оплату"), "{p}: {e}");
        }
        assert_eq!(a.status().unwrap().balance, "2", "деньги из кассы не уходят");
        let _ = std::fs::remove_dir_all(dir);
    }
}
