//! Хранилище на диске (простые JSON-файлы) и сверка счетов с входящими переводами.
//!
//! Как узнаём, что счёт оплачен: в ссылку на оплату (ZIP-321) кладём заметку
//! `INV:<номер> <описание>`. Кошелёк клиента отправляет её зашифрованной вместе с деньгами.
//! Мы видим её у себя, находим номер и сравниваем сумму.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::amount::fmt_zec;
use crate::shop::{Line, Product, Rate};
use crate::wallet::Incoming;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Open,
    Partial,
    Paid,
    /// Отменён кассиром. Если деньги всё же придут, сверка покажет их.
    Cancelled,
    /// Срок счёта в тенге истёк, денег по нему нет: QR скрыт, нужен новый курс.
    Expired,
}

/// Через сколько секунд после срока оплата считается «пришедшей после срока»:
/// перевод могли отправить в последнюю секунду, а касса увидеть его позже.
pub const GRACE: u64 = 120;

/// Одна версия счёта: сумма в ZEC и (для счёта в ₸) курс, по которому она посчитана.
/// Версия после выставления не меняется. Новый курс — новая версия с новой меткой и новым QR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub v: u32,
    pub zats: u64,
    #[serde(default)]
    pub kzt: Option<u64>,
    #[serde(default)]
    pub rate: Option<u64>,
    /// Когда источник отдал курс.
    #[serde(default)]
    pub rate_at: Option<u64>,
    pub issued: u64,
    /// До какого момента действует сумма. У счёта в ZEC срока нет.
    #[serde(default)]
    pub expires: Option<u64>,
}

/// Входящий перевод, засчитанный счёту. Один txid учитывается один раз.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payment {
    pub txid: String,
    pub zats: u64,
    /// Версия счёта из метки в заметке.
    pub v: u32,
    /// Когда касса впервые увидела перевод.
    pub seen: u64,
    pub confirmed: bool,
    /// Сколько сверок подряд кошелёк не показал этот неподтверждённый перевод.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub missed: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// Неподтверждённый перевод, которого кошелёк не видит столько сверок подряд, больше не засчитан:
/// он мог не попасть в блок. Одна пустая сверка платёж не снимает.
pub const MISSED_LIMIT: u32 = 5;

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invoice {
    pub id: String,
    /// Сумма действующей версии, в затошах.
    pub zats: u64,
    pub description: String,
    pub address: String,
    pub created: u64,
    pub status: Status,
    /// Всего пришло по счёту (по всем версиям).
    pub paid_zats: u64,
    pub txids: Vec<String>,
    /// Все оплачивающие переводы уже в блоке.
    pub confirmed: bool,
    pub paid_at: Option<u64>,
    /// Цена в тенге, если счёт выставлен в ₸ (тогда zats посчитан по курсу rate).
    #[serde(default)]
    pub kzt: Option<u64>,
    #[serde(default)]
    pub rate: Option<u64>,
    /// Позиции заказа из меню.
    #[serde(default)]
    pub items: Vec<Line>,
    /// Номер действующей версии.
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub quotes: Vec<Quote>,
    #[serde(default)]
    pub payments: Vec<Payment>,
    #[serde(default)]
    pub cancelled: bool,
    /// Какой версией счёт оплачен.
    #[serde(default)]
    pub paid_version: Option<u32>,
    /// Оплата пришла позже срока (с запасом GRACE): сумма по старому курсу.
    #[serde(default)]
    pub late: bool,
    /// Пришло больше, чем нужно (например, оплатили и старый, и новый QR): вернуть покупателю.
    #[serde(default)]
    pub extra_zats: u64,
}

impl Invoice {
    /// Счета из старых файлов: одна версия из полей zats/kzt/rate, без срока.
    pub fn ensure_quotes(&mut self) {
        if self.quotes.is_empty() {
            self.quotes.push(Quote { v: 1, zats: self.zats, kzt: self.kzt, rate: self.rate, rate_at: None, issued: self.created, expires: None });
            self.version = 1;
        }
    }
    pub fn active(&self) -> Option<&Quote> {
        self.quotes.iter().find(|q| q.v == self.version)
    }
    pub fn expires(&self) -> Option<u64> {
        self.active().and_then(|q| q.expires)
    }
    fn quote(&self, v: u32) -> Option<&Quote> {
        self.quotes.iter().find(|q| q.v == v)
    }

    /// Метка в заметке: `INV:<номер>` у первой версии, `INV:<номер>-<версия>` у следующих.
    pub fn tag(&self) -> String {
        if self.version <= 1 {
            format!("INV:{}", self.id)
        } else {
            format!("INV:{}-{}", self.id, self.version)
        }
    }

    pub fn memo(&self) -> String {
        let mut m = format!("{} {}", self.tag(), self.description);
        while m.len() > 512 {
            m.pop();
        }
        m.trim_end().to_string()
    }

    /// Сколько ещё нужно по действующей версии: после частичной оплаты — остаток.
    pub fn due(&self) -> u64 {
        let got: u64 = self.payments.iter().filter(|p| p.v == self.version || self.quote(p.v).is_none()).map(|p| p.zats).sum();
        self.zats.saturating_sub(got)
    }

    /// Ссылка ZIP-321 действующей версии: её содержит QR-код, любой кошелёк Zcash её понимает.
    /// Сумма — остаток к оплате (без частичных оплат — вся сумма), её и получит касса;
    /// комиссию сети платит покупатель сверху.
    pub fn uri(&self) -> String {
        let due = match self.due() {
            0 => self.zats,
            d => d,
        };
        format!(
            "zcash:{}?amount={}&memo={}&message={}",
            self.address,
            fmt_zec(due),
            b64url(self.memo().as_bytes()),
            pct(&self.description)
        )
    }

    /// Статус на момент `now`: открытый счёт с истёкшим сроком — «истёк».
    pub fn status_at(&self, now: u64) -> Status {
        match self.status {
            Status::Open if self.expires().is_some_and(|e| now > e) => Status::Expired,
            s => s,
        }
    }

    /// Новая версия по новой котировке. Только для истёкшего счёта без денег.
    pub fn renew(&mut self, mut q: Quote, now: u64) -> Result<()> {
        self.ensure_quotes();
        if self.status_at(now) != Status::Expired {
            bail!("обновить можно только истёкший счёт, по которому ещё не пришли деньги");
        }
        q.v = self.quotes.iter().map(|q| q.v).max().unwrap_or(0) + 1;
        self.version = q.v;
        self.zats = q.zats;
        self.kzt = q.kzt;
        self.rate = q.rate;
        self.status = Status::Open;
        self.quotes.push(q);
        Ok(())
    }

    /// Пересчитать оплату по засчитанным переводам. true — счёт только что стал оплаченным.
    fn settle(&mut self, now: u64) -> bool {
        let was_paid = self.status == Status::Paid;
        self.paid_zats = self.payments.iter().map(|p| p.zats).sum();
        self.txids = self.payments.iter().map(|p| p.txid.clone()).collect();
        self.confirmed = !self.payments.is_empty() && self.payments.iter().all(|p| p.confirmed);
        // Каждая версия — отдельное предложение на полную сумму. Оплачен счёт той версией,
        // которая первой набрала свою сумму; всё остальное — переплата к возврату.
        let mut order: Vec<&Payment> = self.payments.iter().collect();
        order.sort_by_key(|p| p.seen);
        let mut sums: BTreeMap<u32, u64> = BTreeMap::new();
        let mut done: Option<(u32, u64)> = None;
        for p in &order {
            // перевод с меткой несуществующей версии к оплате не засчитываем: только в «пришло»
            let v = p.v;
            if self.quote(v).is_none() {
                continue;
            }
            let s = sums.entry(v).or_default();
            *s += p.zats;
            if done.is_none() && *s >= self.quote(v).map_or(u64::MAX, |q| q.zats) {
                done = Some((v, p.seen));
            }
        }
        match done {
            Some((v, at)) => {
                let need = self.quote(v).map_or(0, |q| q.zats);
                self.status = Status::Paid;
                self.paid_version = Some(v);
                self.extra_zats = self.paid_zats - need;
                self.late = self.quote(v).and_then(|q| q.expires).is_some_and(|e| at > e + GRACE);
                if !was_paid {
                    self.paid_at = Some(now);
                }
            }
            None => {
                // и если оплата пропала (перевод не попал в блок): счёт снова ждёт денег
                self.paid_version = None;
                self.extra_zats = 0;
                self.late = false;
                self.paid_at = None;
                self.status = if !self.payments.is_empty() {
                    Status::Partial
                } else if self.cancelled {
                    Status::Cancelled
                } else {
                    Status::Open
                };
            }
        }
        if self.status == Status::Open && self.expires().is_some_and(|e| now > e) {
            self.status = Status::Expired;
        }
        self.status == Status::Paid && !was_paid
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Номер счёта: 6 знаков без похожих символов (нет 0/o, 1/l/i).
pub fn new_id() -> String {
    use rand::Rng;
    const ABC: &[u8] = b"23456789abcdefghjkmnpqrstuvwxyz";
    let mut r = rand::thread_rng();
    (0..6).map(|_| ABC[r.gen_range(0..ABC.len())] as char).collect()
}

/// Метка счёта из заметки: `INV:<номер>` или `INV:<номер>-<версия>`, в любом регистре,
/// отдельным словом. Берётся первая метка: один перевод засчитывается одному счёту.
pub fn parse_tag(memo: &str) -> Option<(String, u32)> {
    let m = memo.to_lowercase();
    for (i, _) in m.match_indices("inv:") {
        if m[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric()) {
            continue;
        }
        let rest = &m[i + 4..];
        let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        if id.is_empty() {
            continue;
        }
        let tail = &rest[id.len()..];
        let (v, after) = match tail.strip_prefix('-') {
            Some(t) => {
                let d: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
                match d.parse::<u32>() {
                    Ok(v) if v >= 1 => (v, &t[d.len()..]),
                    _ => continue,
                }
            }
            None => (1, tail),
        };
        if after.chars().next().is_some_and(|c| c.is_alphanumeric()) {
            continue;
        }
        return Some((id, v));
    }
    None
}

/// Есть ли в заметке метка счёта `id` (любой версии).
#[cfg(test)]
pub fn has_tag(memo: &str, id: &str) -> bool {
    parse_tag(memo).is_some_and(|(i, _)| i == id.to_lowercase())
}

/// Сверка: входящие переводы раскладываются по счетам по метке в заметке.
/// Один txid — один счёт и один раз, сколько бы раз кошелёк его ни показал.
/// Возвращает номера счетов, которые только что стали оплаченными.
pub fn reconcile(invoices: &mut [Invoice], incoming: &[Incoming], now: u64) -> Vec<String> {
    let mut used = std::collections::HashSet::new();
    let mut by_id: BTreeMap<String, Vec<(&Incoming, u32)>> = BTreeMap::new();
    for t in incoming {
        if let Some((id, v)) = parse_tag(&t.memo) {
            if used.insert(t.txid.clone()) {
                by_id.entry(id).or_default().push((t, v));
            }
        }
    }
    // txid, уже засчитанный одному счёту, другому не засчитывается и в следующих сверках
    let owner: std::collections::HashMap<String, String> =
        invoices.iter().flat_map(|i| i.payments.iter().map(|p| (p.txid.clone(), i.id.clone()))).collect();
    let visible: std::collections::HashSet<&str> = incoming.iter().map(|t| t.txid.as_str()).collect();
    let mut newly = vec![];
    for inv in invoices.iter_mut() {
        inv.ensure_quotes();
        for (t, v) in by_id.get(&inv.id).into_iter().flatten() {
            if owner.get(&t.txid).is_some_and(|o| o != &inv.id) {
                continue;
            }
            match inv.payments.iter_mut().find(|p| p.txid == t.txid) {
                Some(p) => {
                    p.confirmed = t.confirmed;
                    p.missed = 0;
                }
                None => inv.payments.push(Payment { txid: t.txid.clone(), zats: t.zats, v: *v, seen: now, confirmed: t.confirmed, missed: 0 }),
            }
        }
        for p in inv.payments.iter_mut().filter(|p| !p.confirmed && !visible.contains(p.txid.as_str())) {
            p.missed += 1;
        }
        inv.payments.retain(|p| p.confirmed || p.missed < MISSED_LIMIT);
        if inv.settle(now) {
            newly.push(inv.id.clone());
        }
    }
    newly
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    // своё временное имя у каждого процесса и записи: CLI и сервер не пишут в один файл
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}-{n}.tmp", std::process::id()));
    std::fs::write(&tmp, data).with_context(|| format!("не записывается {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("не записывается {}", path.display()))
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// Папка данных принадлежит одному режиму: демо или настоящий кошелёк.
    /// Метка режима пишется при первом запуске; чужая метка — отказ, чтобы
    /// демо-счета с ненастоящими переводами не смешались с настоящими.
    pub fn open(dir: &Path, mode: &str) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("не создаётся папка {}", dir.display()))?;
        let marker = dir.join("mode");
        match std::fs::read_to_string(&marker) {
            Ok(m) if m.trim() != mode => bail!(
                "папка {} содержит данные режима «{}», а касса запущена в режиме «{}». Укажи другую папку: --data <папка>",
                dir.display(),
                m.trim(),
                mode
            ),
            Ok(_) => {}
            Err(_) => write_atomic(&marker, mode.as_bytes())?,
        }
        Ok(Store { dir: dir.to_path_buf() })
    }
    fn read<T: DeserializeOwned + Default>(&self, name: &str) -> Result<T> {
        let p = self.dir.join(name);
        if !p.exists() {
            return Ok(T::default());
        }
        let s = std::fs::read_to_string(&p)?;
        serde_json::from_str(&s).with_context(|| format!("испорчен файл {}", p.display()))
    }
    fn write<T: Serialize>(&self, name: &str, v: &T) -> Result<()> {
        write_atomic(&self.dir.join(name), &serde_json::to_vec_pretty(v)?)
    }

    pub fn invoices(&self) -> Result<Vec<Invoice>> {
        self.read("invoices.json")
    }
    pub fn save_invoices(&self, v: &[Invoice]) -> Result<()> {
        self.write("invoices.json", &v)
    }
    pub fn menu(&self) -> Result<Option<Vec<Product>>> {
        if !self.dir.join("menu.json").exists() {
            return Ok(None);
        }
        self.read("menu.json").map(Some)
    }
    pub fn save_menu(&self, v: &[Product]) -> Result<()> {
        self.write("menu.json", &v)
    }
    pub fn rate(&self) -> Result<Rate> {
        self.read("rate.json")
    }
    pub fn save_rate(&self, r: &Rate) -> Result<()> {
        self.write("rate.json", r)
    }

    /// Новый счёт с первой версией `q` (её номер и время выставления ставятся здесь).
    pub fn new_invoice(&self, address: &str, description: &str, mut q: Quote, items: Vec<Line>, now: u64) -> Result<Invoice> {
        let description = description.trim();
        let description = if description.is_empty() { "оплата" } else { description };
        if description.chars().count() > 80 {
            bail!("описание слишком длинное (до 80 символов)");
        }
        q.v = 1;
        q.issued = now;
        let inv = Invoice {
            id: new_id(),
            zats: q.zats,
            description: description.to_string(),
            address: address.to_string(),
            created: now,
            status: Status::Open,
            paid_zats: 0,
            txids: vec![],
            confirmed: false,
            paid_at: None,
            kzt: q.kzt,
            rate: q.rate,
            items,
            version: 1,
            quotes: vec![q],
            payments: vec![],
            cancelled: false,
            paid_version: None,
            late: false,
            extra_zats: 0,
        };
        let mut all = self.invoices()?;
        all.push(inv.clone());
        self.save_invoices(&all)?;
        Ok(inv)
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url без '=' — так ZIP-321 требует кодировать заметку.
pub fn b64url(data: &[u8]) -> String {
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        if c.len() > 1 {
            out.push(B64[(n >> 6) as usize & 63] as char);
        }
        if c.len() > 2 {
            out.push(B64[n as usize & 63] as char);
        }
    }
    out
}

/// Процентное кодирование для параметров ссылки.
pub fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quote(zats: u64, kzt: Option<u64>, expires: Option<u64>) -> Quote {
        Quote { v: 1, zats, kzt, rate: kzt.map(|k| k * 100_000_000 / zats), rate_at: Some(0), issued: 0, expires }
    }
    fn inv(id: &str, zats: u64) -> Invoice {
        inv_q(id, quote(zats, None, None))
    }
    fn inv_q(id: &str, q: Quote) -> Invoice {
        Invoice {
            id: id.into(),
            zats: q.zats,
            description: "латте".into(),
            address: crate::address::demo_address(1),
            created: 0,
            status: Status::Open,
            paid_zats: 0,
            txids: vec![],
            confirmed: false,
            paid_at: None,
            kzt: q.kzt,
            rate: q.rate,
            items: vec![],
            version: 1,
            quotes: vec![q],
            payments: vec![],
            cancelled: false,
            paid_version: None,
            late: false,
            extra_zats: 0,
        }
    }
    fn tx(id: &str, zats: u64, memo: &str) -> Incoming {
        Incoming { txid: id.into(), zats, memo: memo.into(), confirmed: true }
    }

    #[test]
    fn vanished_unconfirmed_payment_is_uncredited() {
        let mut list = vec![inv("abc", 100)];
        let mut t = tx("t1", 100, "INV:abc");
        t.confirmed = false;
        assert_eq!(reconcile(&mut list, &[t], 1), vec!["abc".to_string()]);
        assert_eq!(list[0].status, Status::Paid);
        // одна-две пустые сверки платёж не снимают
        for n in 2..MISSED_LIMIT + 1 {
            reconcile(&mut list, &[], n as u64);
            assert_eq!(list[0].status, Status::Paid, "сверка {n}");
        }
        reconcile(&mut list, &[], 99);
        assert_eq!(list[0].status, Status::Open);
        assert_eq!((list[0].paid_zats, list[0].paid_at), (0, None));
        // подтверждённый перевод не снимается никогда
        let mut list = vec![inv("abc", 100)];
        reconcile(&mut list, &[tx("t1", 100, "INV:abc")], 1);
        for n in 0..10 {
            reconcile(&mut list, &[], n);
        }
        assert_eq!(list[0].status, Status::Paid);
    }

    #[test]
    fn txid_and_version_are_not_credited_twice_or_guessed() {
        // один txid сначала с меткой одного счёта, потом другого: засчитан только первому
        let mut list = vec![inv("abc", 100), inv("xyz", 100)];
        reconcile(&mut list, &[tx("t1", 100, "INV:abc")], 1);
        reconcile(&mut list, &[tx("t1", 100, "INV:xyz")], 2);
        assert_eq!((list[0].status, list[1].status), (Status::Paid, Status::Open));
        // метка версии, которой у счёта нет, не оплачивает его
        let mut list = vec![inv("abc", 100)];
        reconcile(&mut list, &[tx("t2", 100, "INV:abc-3")], 1);
        assert_eq!(list[0].status, Status::Partial);
        assert_eq!(list[0].paid_zats, 100);
    }

    #[test]
    fn encodings() {
        assert_eq!(b64url(b"hello"), "aGVsbG8");
        assert_eq!(b64url(b"INV"), "SU5W");
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(pct("латте 2"), "%D0%BB%D0%B0%D1%82%D1%82%D0%B5%202");
        let u = inv("k3m9qa", 5_000_000).uri();
        assert!(u.starts_with("zcash:utest1") && u.contains("amount=0.05&memo="));
    }

    #[test]
    fn tags() {
        assert!(has_tag("INV:abc латте", "abc"));
        assert!(has_tag("спасибо! inv:ABC", "abc"));
        assert!(!has_tag("INV:abcd", "abc"));
        assert!(!has_tag("xINV:abc", "abc"));
        assert!(!has_tag("латте", "abc"));
        assert_eq!(parse_tag("INV:abc латте"), Some(("abc".into(), 1)));
        assert_eq!(parse_tag("INV:abc-2 латте"), Some(("abc".into(), 2)));
        assert_eq!(parse_tag("inv:ABC-12"), Some(("abc".into(), 12)));
        assert_eq!(parse_tag("INV:abc-0"), None, "версии с нуля нет");
        assert_eq!(parse_tag("INV:abc-2x"), None);
        assert!(has_tag("INV:abc-2", "abc") && !has_tag("INV:abc-2", "abc2"));
        // первая метка решает: один перевод — один счёт
        assert_eq!(parse_tag("INV:aaa INV:bbb"), Some(("aaa".into(), 1)));
    }

    #[test]
    fn reconcile_full_partial_and_duplicates() {
        let mut all = vec![inv("aaa222", 5_000_000), inv("bbb333", 2_000_000), inv("ccc444", 1_000)];
        let incoming = vec![
            tx("t1", 5_000_000, "INV:aaa222 латте"),
            tx("t1", 5_000_000, "INV:aaa222 латте"), // тот же перевод дважды — считаем один раз
            tx("t2", 1_000_000, "INV:bbb333"),
            tx("t3", 999, "без метки"),
        ];
        let newly = reconcile(&mut all, &incoming, 10);
        assert_eq!(newly, vec!["aaa222".to_string()]);
        assert_eq!((all[0].status, all[0].paid_zats, all[0].extra_zats), (Status::Paid, 5_000_000, 0));
        assert_eq!((all[1].status, all[1].paid_zats), (Status::Partial, 1_000_000));
        assert_eq!(all[2].status, Status::Open);
        // доплата закрывает частичный счёт, повторная сверка не дублирует «новые» и суммы
        let mut more = incoming.clone();
        more.push(tx("t4", 1_000_000, "доплата INV:bbb333"));
        assert_eq!(reconcile(&mut all, &more, 20), vec!["bbb333".to_string()]);
        assert!(reconcile(&mut all, &more, 30).is_empty());
        assert_eq!((all[1].paid_zats, all[1].payments.len()), (2_000_000, 2));
        assert_eq!(all[0].paid_at, Some(10), "время оплаты не сдвигается при повторной сверке");
    }

    #[test]
    fn one_tx_is_credited_to_one_invoice_only() {
        let mut all = vec![inv("aaa222", 1_000), inv("bbb333", 1_000)];
        reconcile(&mut all, &[tx("t1", 1_000, "INV:aaa222 и ещё INV:bbb333")], 1);
        assert_eq!((all[0].status, all[1].status), (Status::Paid, Status::Open));
    }

    #[test]
    fn expiry_renewal_and_late_payment_of_old_version() {
        // 30 000 ₸ по 300 000 ₸/ZEC = 0.1 ZEC, срок до t=300
        let mut all = vec![inv_q("ord111", quote(10_000_000, Some(30_000), Some(300)))];
        assert!(reconcile(&mut all, &[], 100).is_empty());
        assert_eq!(all[0].status, Status::Open);
        assert_eq!(all[0].status_at(301), Status::Expired, "срок прошёл — QR не действует");
        assert!(all[0].renew(quote(10_033_445, Some(30_000), Some(700)), 200).is_err(), "действующий счёт не обновить");
        reconcile(&mut all, &[], 301);
        assert_eq!(all[0].status, Status::Expired);

        // новый курс 299 000 ₸/ZEC → версия 2 с новой суммой и новой меткой
        all[0].renew(quote(10_033_445, Some(30_000), Some(700)), 400).unwrap();
        let v2 = &all[0];
        assert_eq!((v2.version, v2.zats, v2.status, v2.tag().as_str()), (2, 10_033_445, Status::Open, "INV:ord111-2"));
        assert!(v2.uri().contains("amount=0.10033445&"), "QR и сумма из одной версии");
        assert!(v2.memo().starts_with("INV:ord111-2 "));

        // покупатель всё-таки оплатил старый QR (версия 1), касса увидела это после срока
        let old = tx("late", 10_000_000, "INV:ord111 латте");
        assert_eq!(reconcile(&mut all, &[old.clone()], 450), vec!["ord111".to_string()]);
        let i = &all[0];
        assert_eq!((i.status, i.paid_version, i.late, i.extra_zats), (Status::Paid, Some(1), true, 0));

        // затем пришла и оплата новой версии — это переплата, а не вторая продажа
        let new = tx("fresh", 10_033_445, "INV:ord111-2 латте");
        assert!(reconcile(&mut all, &[old, new], 460).is_empty());
        let i = &all[0];
        assert_eq!((i.status, i.paid_version, i.paid_zats, i.extra_zats), (Status::Paid, Some(1), 20_033_445, 10_033_445));
    }

    #[test]
    fn payment_within_grace_is_not_late_and_partial_blocks_expiry() {
        let mut all = vec![inv_q("ord222", quote(10_000_000, Some(30_000), Some(300)))];
        reconcile(&mut all, &[tx("t1", 10_000_000, "INV:ord222")], 300 + GRACE);
        assert_eq!((all[0].status, all[0].late), (Status::Paid, false));

        let mut all = vec![inv_q("ord333", quote(10_000_000, Some(30_000), Some(300)))];
        reconcile(&mut all, &[tx("t1", 4_000_000, "INV:ord333")], 200);
        reconcile(&mut all, &[tx("t1", 4_000_000, "INV:ord333")], 900);
        assert_eq!(all[0].status_at(900), Status::Partial, "часть денег пришла — сумма не истекает");
        assert!(all[0].renew(quote(1, Some(1), Some(1000)), 900).is_err());
    }

    #[test]
    fn zec_invoice_never_expires_and_cancelled_shows_money() {
        let mut all = vec![inv("zec111", 500_000)];
        reconcile(&mut all, &[], u64::MAX / 2);
        assert_eq!(all[0].status, Status::Open);
        all[0].cancelled = true;
        all[0].status = Status::Cancelled;
        reconcile(&mut all, &[], 5);
        assert_eq!(all[0].status, Status::Cancelled);
        reconcile(&mut all, &[tx("t", 500_000, "INV:zec111")], 6);
        assert_eq!((all[0].status, all[0].cancelled), (Status::Paid, true), "деньги видны даже по отменённому счёту");
    }

    #[test]
    fn legacy_invoice_file_still_loads() {
        let old = r#"[{"id":"abc234","zats":500000,"description":"латте","address":"utest1x","created":5,
            "status":"paid","paid_zats":500000,"txids":["t9"],"confirmed":true,"paid_at":7,"kzt":1500,"rate":300000}]"#;
        let mut all: Vec<Invoice> = serde_json::from_str(old).unwrap();
        reconcile(&mut all, &[tx("t9", 500_000, "INV:abc234 латте")], 1_000_000);
        let i = &all[0];
        assert_eq!((i.status, i.version, i.paid_at, i.late, i.quotes.len()), (Status::Paid, 1, Some(7), false, 1));
    }

    #[test]
    fn data_folder_belongs_to_one_mode() {
        let dir = std::env::temp_dir().join(format!("zeckassa-m-{}", new_id()));
        Store::open(&dir, "demo").unwrap();
        Store::open(&dir, "demo").unwrap();
        let e = Store::open(&dir, "zingo").err().unwrap().to_string();
        assert!(e.contains("режима «demo»"), "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
