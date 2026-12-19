//! Меню кафе и цены в тенге. Покупатель видит цену в ₸, касса пересчитывает её в ZEC
//! по рыночному курсу CoinGecko и выставляет счёт в ZEC.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Курс только для демо-режима без интернета: ₸ за 1 ZEC. В реальном режиме не используется,
/// на экране подписан как демо-курс.
pub const DEMO_RATE: u64 = 300_000;
pub const DEMO_SOURCE: &str = "демо-курс";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Product {
    pub id: String,
    pub name: String,
    /// Цена в тенге.
    pub kzt: u64,
}

/// Строка заказа: что купили, сколько, по какой цене.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Line {
    pub name: String,
    pub qty: u32,
    pub kzt: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rate {
    /// Сколько тенге стоит 1 ZEC.
    pub kzt_per_zec: u64,
    pub updated: u64,
    /// "CoinGecko"; пусто — курса ещё нет.
    pub source: String,
}

impl Default for Rate {
    fn default() -> Self {
        Rate { kzt_per_zec: 0, updated: 0, source: String::new() }
    }
}

/// ₸ → затоши (1 ZEC = 100 000 000 зат), с округлением до целого зата.
pub fn kzt_to_zats(kzt: u64, rate: u64) -> Result<u64> {
    if rate == 0 {
        bail!("курс не задан");
    }
    let z = (kzt as u128 * 100_000_000 + rate as u128 / 2) / rate as u128;
    if z == 0 {
        bail!("сумма слишком маленькая");
    }
    u64::try_from(z).map_err(|_| anyhow!("сумма слишком большая"))
}

/// Описание счёта по заказу: «Латте ×2, Самса».
pub fn describe(lines: &[Line]) -> String {
    let mut s = lines
        .iter()
        .map(|l| if l.qty > 1 { format!("{} ×{}", l.name, l.qty) } else { l.name.clone() })
        .collect::<Vec<_>>()
        .join(", ");
    if s.chars().count() > 80 {
        s = s.chars().take(78).collect::<String>() + "…";
    }
    s
}

pub fn seed_menu() -> Vec<Product> {
    [("Латте", 1500), ("Капучино", 1400), ("Американо", 1100), ("Чай с молоком", 700), ("Самса", 800), ("Круассан", 1200), ("Бешбармак", 3500), ("Баурсаки", 600)]
        .iter()
        .map(|(n, p)| Product { id: crate::store::new_id(), name: n.to_string(), kzt: *p })
        .collect()
}

/// Курс ZEC в тенге с CoinGecko. Запрос идёт без данных о кассе и счетах.
pub fn fetch_rate() -> Result<u64> {
    let v: serde_json::Value = ureq::get("https://api.coingecko.com/api/v3/simple/price?ids=zcash&vs_currencies=kzt")
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .context("CoinGecko не отвечает")?
        .into_json()?;
    let r = v["zcash"]["kzt"].as_f64().ok_or_else(|| anyhow!("CoinGecko вернул непонятный ответ"))?;
    if !(1000.0..1e9).contains(&r) {
        bail!("странный курс от CoinGecko: {r}");
    }
    Ok(r.round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion() {
        // 1500 ₸ при 300 000 ₸/ZEC = 0.005 ZEC
        assert_eq!(kzt_to_zats(1500, 300_000).unwrap(), 500_000);
        assert_eq!(kzt_to_zats(300_000, 300_000).unwrap(), 100_000_000);
        assert!(kzt_to_zats(100, 0).is_err());
    }

    #[test]
    fn description() {
        let l = |n: &str, q| Line { name: n.into(), qty: q, kzt: 100 };
        assert_eq!(describe(&[l("Латте", 2), l("Самса", 1)]), "Латте ×2, Самса");
    }
}
