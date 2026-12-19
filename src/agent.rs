//! Мозг кассы: фраза → счёт или черновик перевода → проверки → отправка.
//! Используется и веб-сервером, и командной строкой.

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use zcash_protocol::consensus::NetworkType;

use crate::address::{self, short};
use crate::amount::fmt_zec;
use crate::intent::{self, Action, Intent};
use crate::llm::Llm;
use crate::shop::{self, Line, Product, Rate};
use crate::store::{now, reconcile, Invoice, Sent, Status, Store};
use crate::wallet::{Wallet, FEE};

pub struct Policy {
    /// Максимум за один перевод.
    pub max_zats: u64,
    /// Разрешить открытые (transparent) адреса. По умолчанию — нет.
    pub allow_transparent: bool,
}

pub struct Agent {
    pub store: Store,
    pub wallet: Mutex<Box<dyn Wallet>>,
    pub policy: Policy,
    pub llm: Option<Llm>,
    pub network: NetworkType,
    /// Чтение-изменение-запись invoices.json по очереди (сервер и фоновая сверка).
    files: Mutex<()>,
    drafts: Mutex<HashMap<String, Draft>>,
}

/// Одна проверка безопасности — видна на экране галочкой или крестиком.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub label: String,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Draft {
    pub id: String,
    pub to_label: String,
    pub to: String,
    pub to_short: String,
    pub zats: u64,
    pub amount: String,
    pub fee: String,
    pub memo: String,
    pub checks: Vec<Check>,
    /// Хотя бы одна проверка не прошла — отправить нельзя.
    pub blocked: bool,
    pub expires: u64,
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
    pub sent_today: String,
    pub events: Vec<Event>,
}

impl From<&Invoice> for InvoiceView {
    fn from(i: &Invoice) -> Self {
        InvoiceView {
            id: i.id.clone(),
            amount: fmt_zec(i.zats),
            zats: i.zats,
            description: i.description.clone(),
            status: i.status,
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
    pub action: Action,
    pub amount: String,
    pub recipient: Option<String>,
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
    Pay { draft: Draft, understood: Understood },
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusView {
    pub wallet: &'static str,
    pub network: &'static str,
    pub address: String,
    pub address_short: String,
    pub balance: String,
    pub max: String,
    pub llm: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SentView {
    pub txid: String,
    pub to_label: String,
    pub amount: String,
    pub memo: String,
    pub at: u64,
    pub explorer: Option<String>,
}

const DRAFT_TTL: u64 = 180;

impl Agent {
    pub fn new(store: Store, wallet: Box<dyn Wallet>, policy: Policy, llm: Option<Llm>) -> Result<Self> {
        let agent = Agent {
            store,
            wallet: Mutex::new(wallet),
            policy,
            llm,
            network: NetworkType::Test,
            files: Mutex::new(()),
            drafts: Mutex::new(HashMap::new()),
        };
        if agent.wallet_kind() == "demo" && agent.store.contacts()?.is_empty() {
            let demo = [("Айдар", 2u8), ("Кофейня Достык", 3), ("Маша", 4)];
            agent.store.save_contacts(&demo.iter().map(|(n, s)| (n.to_string(), address::demo_address(*s))).collect())?;
        }
        Ok(agent)
    }

    fn w(&self) -> std::sync::MutexGuard<'_, Box<dyn Wallet>> {
        self.wallet.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn lock_files(&self) -> std::sync::MutexGuard<'_, ()> {
        self.files.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn wallet_kind(&self) -> &'static str {
        self.w().kind()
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
            max: fmt_zec(self.policy.max_zats),
            llm: self.llm.is_some(),
        })
    }

    /// Понять фразу: сначала модель (если есть), при любой её ошибке — правила.
    pub fn understand(&self, text: &str, use_llm: bool) -> Result<(Intent, Option<String>)> {
        let names: Vec<String> = self.store.contacts()?.into_keys().collect();
        // Сумму в тенге всегда пересчитывает касса по курсу, модель тут не нужна.
        if let Ok(i) = intent::rules(text, &names) {
            if i.kzt.is_some() {
                return Ok((self.priced(i)?, None));
            }
        }
        let mut llm_note = None;
        if let (true, Some(llm)) = (use_llm, &self.llm) {
            match llm.extract(text) {
                Ok(i) => return Ok((i, None)),
                Err(e) => llm_note = Some(e.to_string()),
            }
        }
        Ok((intent::rules(text, &names)?, llm_note))
    }

    pub fn ask(&self, text: &str) -> Result<Outcome> {
        let (i, llm_note) = self.understand(text, true)?;
        let understood = Understood {
            action: i.action,
            amount: i.amount.clone(),
            recipient: i.recipient.clone(),
            note: i.note.clone(),
            source: i.source,
            kzt: i.kzt,
            llm_note,
        };
        match i.action {
            Action::Invoice => {
                let invoice = match i.kzt {
                    Some(k) => self.create_invoice_kzt(k, &i.note, vec![])?,
                    None => self.create_invoice(i.zats, &i.note)?,
                };
                Ok(Outcome::Invoice { invoice, understood })
            }
            Action::Pay => Ok(Outcome::Pay { draft: self.draft(&i)?, understood }),
        }
    }

    pub fn create_invoice(&self, zats: u64, description: &str) -> Result<InvoiceView> {
        let address = self.w().address()?;
        let _g = self.lock_files();
        Ok((&self.store.new_invoice(&address, zats, description)?).into())
    }

    /// Тенге → ZEC по текущему курсу.
    fn priced(&self, mut i: Intent) -> Result<Intent> {
        if let Some(k) = i.kzt {
            i.zats = shop::kzt_to_zats(k, self.store.rate()?.kzt_per_zec)?;
            i.amount = fmt_zec(i.zats);
        }
        Ok(i)
    }

    /// Счёт в тенге: ZEC считается по курсу, курс запоминается в счёте.
    pub fn create_invoice_kzt(&self, kzt: u64, description: &str, items: Vec<Line>) -> Result<InvoiceView> {
        let rate = self.store.rate()?.kzt_per_zec;
        let zats = shop::kzt_to_zats(kzt, rate)?;
        let address = self.w().address()?;
        let _g = self.lock_files();
        Ok((&self.store.new_invoice_with(&address, zats, description, Some((kzt, rate)), items)?).into())
    }

    pub fn menu(&self) -> Result<MenuView> {
        let _g = self.lock_files();
        let products = match self.store.menu()? {
            Some(p) => p,
            None => {
                let p = shop::seed_menu();
                self.store.save_menu(&p)?;
                p
            }
        };
        Ok(MenuView { products, rate: self.store.rate()? })
    }

    pub fn add_product(&self, name: &str, kzt: u64) -> Result<MenuView> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            bail!("название: от 1 до 40 символов");
        }
        if kzt == 0 || kzt > 10_000_000 {
            bail!("цена в тенге: от 1 до 10 000 000");
        }
        let mut m = self.menu()?.products;
        let _g = self.lock_files();
        m.push(Product { id: crate::store::new_id(), name: name.to_string(), kzt });
        self.store.save_menu(&m)?;
        drop(_g);
        self.menu()
    }

    pub fn remove_product(&self, id: &str) -> Result<MenuView> {
        let mut m = self.menu()?.products;
        let _g = self.lock_files();
        m.retain(|p| p.id != id);
        self.store.save_menu(&m)?;
        drop(_g);
        self.menu()
    }

    pub fn set_rate(&self, kzt_per_zec: u64, source: &str) -> Result<Rate> {
        if !(1_000..1_000_000_000).contains(&kzt_per_zec) {
            bail!("курс должен быть от 1 000 до 1 000 000 000 ₸ за 1 ZEC");
        }
        let r = Rate { kzt_per_zec, updated: now(), source: source.to_string() };
        self.store.save_rate(&r)?;
        Ok(r)
    }

    pub fn refresh_rate(&self) -> Result<Rate> {
        self.set_rate(shop::fetch_rate()?, "CoinGecko")
    }

    /// Заказ из меню → один счёт в тенге.
    pub fn checkout(&self, order: &[(String, u32)]) -> Result<InvoiceView> {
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
        let total: u64 = lines.iter().map(|l| l.kzt * l.qty as u64).sum();
        self.create_invoice_kzt(total, &shop::describe(&lines), lines)
    }

    /// Имя → адрес из контактов (с учётом падежей), или сам адрес.
    pub fn resolve(&self, recipient: &str) -> Result<(String, String)> {
        if address::looks_like_address(recipient) {
            return Ok((short(recipient), recipient.to_string()));
        }
        let contacts = self.store.contacts()?;
        contacts
            .iter()
            .find(|(name, _)| intent::name_in_text(name, recipient) || intent::name_in_text(recipient, name))
            .map(|(n, a)| (n.clone(), a.clone()))
            .ok_or_else(|| anyhow!("«{recipient}» нет в контактах. Добавь адрес в контакты или напиши адрес прямо во фразе"))
    }

    /// Черновик перевода со всеми проверками. Деньги ещё не уходят.
    pub fn draft(&self, i: &Intent) -> Result<Draft> {
        let recipient = i.recipient.as_deref().ok_or_else(|| anyhow!("не указан получатель"))?;
        let (to_label, to) = self.resolve(recipient)?;
        let checked = address::check(&to, self.network)?;
        let balance = self.w().balance()?;
        let mut checks = vec![
            Check { label: "Адрес из тестовой сети".into(), ok: true },
            Check {
                label: if checked.shielded { "Перевод скрытый: сумму и заметку никто не увидит" } else { "Адрес открытый: перевод будет виден всем" }.into(),
                ok: checked.shielded || self.policy.allow_transparent,
            },
            Check { label: format!("Не больше лимита {} ZEC за раз", fmt_zec(self.policy.max_zats)), ok: i.zats <= self.policy.max_zats },
            Check { label: format!("Хватает денег (с комиссией {} ZEC)", fmt_zec(FEE)), ok: balance >= i.zats + FEE },
        ];
        checks.push(Check { label: "Сумма и получатель взяты из твоей фразы".into(), ok: true });
        let blocked = checks.iter().any(|c| !c.ok);
        let d = Draft {
            id: crate::store::new_id(),
            to_label,
            to_short: short(&to),
            to,
            zats: i.zats,
            amount: fmt_zec(i.zats),
            fee: fmt_zec(FEE),
            memo: i.note.chars().take(200).collect(),
            checks,
            blocked,
            expires: now() + DRAFT_TTL,
        };
        let mut drafts = self.drafts.lock().unwrap_or_else(|e| e.into_inner());
        drafts.retain(|_, d| d.expires > now());
        drafts.insert(d.id.clone(), d.clone());
        Ok(d)
    }

    /// Отправить подтверждённый черновик. Проверки повторяются прямо перед отправкой.
    pub fn send_draft(&self, id: &str) -> Result<SentView> {
        let d = {
            let mut drafts = self.drafts.lock().unwrap_or_else(|e| e.into_inner());
            drafts.remove(id).ok_or_else(|| anyhow!("черновик устарел или уже отправлен — повтори фразу"))?
        };
        if d.expires < now() {
            bail!("черновик устарел — повтори фразу");
        }
        if d.blocked {
            bail!("этот перевод заблокирован проверками");
        }
        let checked = address::check(&d.to, self.network)?;
        if !checked.shielded && !self.policy.allow_transparent {
            bail!("открытые адреса запрещены");
        }
        if d.zats > self.policy.max_zats {
            bail!("сумма больше лимита");
        }
        let txid = self.w().send(&d.to, d.zats, &d.memo)?;
        let sent = Sent { txid, to_label: d.to_label, to: d.to, zats: d.zats, memo: d.memo, at: now() };
        self.store.push_sent(sent.clone())?;
        Ok(self.sent_view(&sent))
    }

    fn sent_view(&self, s: &Sent) -> SentView {
        SentView {
            txid: s.txid.clone(),
            to_label: s.to_label.clone(),
            amount: fmt_zec(s.zats),
            memo: s.memo.clone(),
            at: s.at,
            explorer: (self.wallet_kind() == "zingo").then(|| format!("https://testnet.zcashexplorer.app/transactions/{}", s.txid)),
        }
    }

    pub fn sent(&self) -> Result<Vec<SentView>> {
        let mut v: Vec<SentView> = self.store.sent()?.iter().map(|s| self.sent_view(s)).collect();
        v.reverse();
        Ok(v)
    }

    pub fn invoices(&self) -> Result<Vec<InvoiceView>> {
        let mut v: Vec<InvoiceView> = self.store.invoices()?.iter().map(InvoiceView::from).collect();
        v.reverse();
        Ok(v)
    }

    pub fn invoice(&self, id: &str) -> Result<InvoiceView> {
        self.store
            .invoices()?
            .iter()
            .find(|i| i.id == id)
            .map(InvoiceView::from)
            .ok_or_else(|| anyhow!("нет счёта {id}"))
    }

    /// Отменить неоплаченный счёт.
    pub fn cancel_invoice(&self, id: &str) -> Result<InvoiceView> {
        let _g = self.lock_files();
        let mut all = self.store.invoices()?;
        let inv = all.iter_mut().find(|i| i.id == id).ok_or_else(|| anyhow!("нет счёта {id}"))?;
        match inv.status {
            Status::Paid => bail!("счёт уже оплачен — отменить нельзя"),
            Status::Partial => bail!("по счёту уже пришла часть денег — отменить нельзя"),
            _ => inv.status = Status::Cancelled,
        }
        let view = InvoiceView::from(&*inv);
        self.store.save_invoices(&all)?;
        Ok(view)
    }

    /// Лента событий и цифры за сегодня.
    pub fn activity(&self) -> Result<Activity> {
        const ASTANA: u64 = 5 * 3600;
        let day = |t: u64| (t + ASTANA) / 86_400;
        let today = day(now());
        let invoices = self.store.invoices()?;
        let sent = self.store.sent()?;
        let mut events = vec![];
        for i in &invoices {
            let amount = fmt_zec(i.zats);
            events.push(Event { kind: "created", at: i.created, title: i.description.clone(), amount: amount.clone(), invoice: Some(i.id.clone()) });
            if let (Status::Paid, Some(t)) = (i.status, i.paid_at) {
                events.push(Event { kind: "paid", at: t, title: i.description.clone(), amount, invoice: Some(i.id.clone()) });
            }
        }
        for s in &sent {
            events.push(Event { kind: "sent", at: s.at, title: s.to_label.clone(), amount: fmt_zec(s.zats), invoice: None });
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
            open: invoices.iter().filter(|i| matches!(i.status, Status::Open | Status::Partial)).count(),
            sent_today: fmt_zec(sent.iter().filter(|s| day(s.at) == today).map(|s| s.zats).sum()),
            events,
        })
    }

    /// Демо: оплатить счёт «как клиент».
    pub fn simulate_pay(&self, id: &str) -> Result<InvoiceView> {
        let inv = self.store.invoices()?.into_iter().find(|i| i.id == id).ok_or_else(|| anyhow!("нет счёта {id}"))?;
        let left = inv.zats.saturating_sub(inv.paid_zats);
        if left == 0 {
            return Ok((&inv).into());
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
        let before: Vec<_> = all.iter().map(|i| (i.status, i.paid_zats, i.confirmed)).collect();
        let newly = reconcile(&mut all, &incoming);
        let after: Vec<_> = all.iter().map(|i| (i.status, i.paid_zats, i.confirmed)).collect();
        if before != after {
            self.store.save_invoices(&all)?;
        }
        Ok(newly)
    }

    pub fn contacts(&self) -> Result<Vec<(String, String)>> {
        Ok(self.store.contacts()?.into_iter().collect())
    }

    pub fn add_contact(&self, name: &str, addr: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            bail!("имя от 1 до 40 символов");
        }
        address::check(addr, self.network)?;
        let mut c = self.store.contacts()?;
        c.insert(name.to_string(), addr.trim().to_string());
        self.store.save_contacts(&c)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::wallet::DemoWallet;

    pub fn agent(max: &str) -> (Agent, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("zeckassa-a-{}", crate::store::new_id()));
        let store = Store::open(&dir).unwrap();
        let wallet = Box::new(DemoWallet::open(&dir).unwrap());
        let policy = Policy { max_zats: crate::amount::parse_zec(max).unwrap(), allow_transparent: false };
        (Agent::new(store, wallet, policy, None).unwrap(), dir)
    }

    #[test]
    fn tenge_menu_and_phrases() {
        let (a, _dir) = agent("0.5");
        a.set_rate(300_000, "вручную").unwrap();
        // фраза в тенге
        let Outcome::Invoice { invoice, understood } = a.ask("выстави счёт на 1500 тг за латте").unwrap() else { panic!() };
        assert_eq!((invoice.amount.as_str(), invoice.kzt, understood.kzt), ("0.005", Some(1500), Some(1500)));
        // заказ из меню
        let m = a.menu().unwrap().products;
        let latte = m.iter().find(|p| p.name == "Латте").unwrap();
        let samsa = m.iter().find(|p| p.name == "Самса").unwrap();
        let inv = a.checkout(&[(latte.id.clone(), 2), (samsa.id.clone(), 1)]).unwrap();
        assert_eq!(inv.kzt, Some(1500 * 2 + 800));
        assert_eq!(inv.description, "Латте ×2, Самса");
        assert_eq!(inv.zats, 1_266_667);
        assert!(a.checkout(&[]).is_err());
        assert!(a.set_rate(5, "вручную").is_err());
        let paid = a.simulate_pay(&inv.id).unwrap();
        assert_eq!(paid.status, Status::Paid);
        assert_eq!(a.activity().unwrap().today_in_kzt, 3800);
    }

    #[test]
    fn invoice_flow_end_to_end() {
        let (a, dir) = agent("0.5");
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
    fn pay_flow_needs_confirmation_and_passes_checks() {
        let (a, dir) = agent("0.5");
        let Outcome::Pay { draft, .. } = a.ask("скинь 0.1 Айдару за обед").unwrap() else { panic!() };
        assert_eq!(draft.to_label, "Айдар");
        assert!(!draft.blocked);
        assert_eq!(a.status().unwrap().balance, "2", "до подтверждения деньги не уходят");
        let sent = a.send_draft(&draft.id).unwrap();
        assert_eq!(sent.amount, "0.1");
        assert_eq!(a.status().unwrap().balance, "1.8999");
        assert!(a.send_draft(&draft.id).is_err(), "второй раз тот же черновик не отправить");
        assert_eq!(a.sent().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn safety_rails_block() {
        let (a, dir) = agent("0.5");
        let Outcome::Pay { draft, .. } = a.ask("скинь 1 Айдару").unwrap() else { panic!() };
        assert!(draft.blocked);
        assert!(a.send_draft(&draft.id).is_err());

        a.add_contact("Открытый", &crate::address::demo_transparent(8)).unwrap();
        let Outcome::Pay { draft, .. } = a.ask("скинь 0.1 Открытому").unwrap() else { panic!() };
        assert!(draft.blocked);

        assert!(a.ask("переведи 0.2 Константинопольскому").is_err(), "нет в контактах");
        assert!(a.add_contact("Майннет", &crate::address::demo_mainnet(2)).is_err());
        assert!(a.ask(&format!("скинь 0.1 {}", crate::address::demo_mainnet(2))).is_err());
        assert_eq!(a.status().unwrap().balance, "2");
        let _ = std::fs::remove_dir_all(dir);
    }
}
