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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invoice {
    pub id: String,
    pub zats: u64,
    pub description: String,
    pub address: String,
    pub created: u64,
    pub status: Status,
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
}

impl Invoice {
    pub fn memo(&self) -> String {
        let mut m = format!("INV:{} {}", self.id, self.description);
        while m.len() > 512 {
            m.pop();
        }
        m.trim_end().to_string()
    }

    /// Ссылка ZIP-321: её содержит QR-код, любой кошелёк Zcash её понимает.
    pub fn uri(&self) -> String {
        format!(
            "zcash:{}?amount={}&memo={}&message={}",
            self.address,
            fmt_zec(self.zats),
            b64url(self.memo().as_bytes()),
            pct(&self.description)
        )
    }
}

/// Отправленный нами перевод — для истории на экране.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sent {
    pub txid: String,
    pub to_label: String,
    pub to: String,
    pub zats: u64,
    pub memo: String,
    pub at: u64,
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

/// Есть ли в заметке метка `INV:<id>` (в любом месте, в любом регистре, отдельным словом).
pub fn has_tag(memo: &str, id: &str) -> bool {
    let m = memo.to_lowercase();
    let needle = format!("inv:{}", id.to_lowercase());
    m.match_indices(&needle).any(|(i, _)| {
        let before_ok = m[..i].chars().next_back().map_or(true, |c| !c.is_alphanumeric());
        let after_ok = m[i + needle.len()..].chars().next().map_or(true, |c| !c.is_alphanumeric());
        before_ok && after_ok
    })
}

/// Сверка: для каждого неоплаченного счёта складываем входящие с его меткой.
/// Возвращает номера счетов, которые только что стали оплаченными.
pub fn reconcile(invoices: &mut [Invoice], incoming: &[Incoming]) -> Vec<String> {
    let mut newly = vec![];
    for inv in invoices.iter_mut() {
        let mut seen = std::collections::HashSet::new();
        let hits: Vec<&Incoming> =
            incoming.iter().filter(|t| has_tag(&t.memo, &inv.id) && seen.insert(t.txid.clone())).collect();
        if hits.is_empty() {
            continue;
        }
        let was_paid = inv.status == Status::Paid;
        inv.paid_zats = hits.iter().map(|t| t.zats).sum();
        inv.txids = hits.iter().map(|t| t.txid.clone()).collect();
        inv.confirmed = hits.iter().all(|t| t.confirmed);
        inv.status = if inv.paid_zats >= inv.zats { Status::Paid } else { Status::Partial };
        if inv.status == Status::Paid && !was_paid {
            inv.paid_at = Some(now());
            newly.push(inv.id.clone());
        }
    }
    newly
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).with_context(|| format!("не записывается {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("не записывается {}", path.display()))
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("не создаётся папка {}", dir.display()))?;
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
    pub fn contacts(&self) -> Result<BTreeMap<String, String>> {
        self.read("contacts.json")
    }
    pub fn save_contacts(&self, v: &BTreeMap<String, String>) -> Result<()> {
        self.write("contacts.json", v)
    }
    pub fn sent(&self) -> Result<Vec<Sent>> {
        self.read("sent.json")
    }
    pub fn push_sent(&self, s: Sent) -> Result<()> {
        let mut all = self.sent()?;
        all.push(s);
        self.write("sent.json", &all)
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

    pub fn new_invoice(&self, address: &str, zats: u64, description: &str) -> Result<Invoice> {
        self.new_invoice_with(address, zats, description, None, vec![])
    }

    /// Счёт; `kzt` = (цена в ₸, курс), если он выставлен в тенге.
    pub fn new_invoice_with(
        &self,
        address: &str,
        zats: u64,
        description: &str,
        kzt: Option<(u64, u64)>,
        items: Vec<Line>,
    ) -> Result<Invoice> {
        let description = description.trim();
        let description = if description.is_empty() { "оплата" } else { description };
        if description.chars().count() > 80 {
            bail!("описание слишком длинное (до 80 символов)");
        }
        let inv = Invoice {
            id: new_id(),
            zats,
            description: description.to_string(),
            address: address.to_string(),
            created: now(),
            status: Status::Open,
            paid_zats: 0,
            txids: vec![],
            confirmed: false,
            paid_at: None,
            kzt: kzt.map(|k| k.0),
            rate: kzt.map(|k| k.1),
            items,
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

    fn inv(id: &str, zats: u64) -> Invoice {
        Invoice {
            id: id.into(),
            zats,
            description: "латте".into(),
            address: crate::address::demo_address(1),
            created: 0,
            status: Status::Open,
            paid_zats: 0,
            txids: vec![],
            confirmed: false,
            paid_at: None,
            kzt: None,
            rate: None,
            items: vec![],
        }
    }
    fn tx(id: &str, zats: u64, memo: &str) -> Incoming {
        Incoming { txid: id.into(), zats, memo: memo.into(), confirmed: true }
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
        let newly = reconcile(&mut all, &incoming);
        assert_eq!(newly, vec!["aaa222".to_string()]);
        assert_eq!((all[0].status, all[0].paid_zats), (Status::Paid, 5_000_000));
        assert_eq!((all[1].status, all[1].paid_zats), (Status::Partial, 1_000_000));
        assert_eq!(all[2].status, Status::Open);
        // доплата закрывает частичный счёт, повторная сверка не дублирует «новые»
        let mut more = incoming.clone();
        more.push(tx("t4", 1_000_000, "доплата INV:bbb333"));
        assert_eq!(reconcile(&mut all, &more), vec!["bbb333".to_string()]);
        assert!(reconcile(&mut all, &more).is_empty());
    }
}
