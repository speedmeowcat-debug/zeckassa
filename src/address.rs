//! Адреса Zcash: из какой сети, скрытый или открытый.

use anyhow::{anyhow, bail, Result};
use zcash_address::{unified, ConversionError, TryFromAddress, ZcashAddress};
use zcash_protocol::consensus::NetworkType;

#[derive(Debug, Clone)]
pub struct Checked {
    /// true — деньги попадут в скрытый пул (Orchard/Sapling), сумму и заметку никто не увидит.
    pub shielded: bool,
}

/// Узнаём у библиотеки сеть адреса и не Sprout ли он (Sprout больше не принимает деньги).
struct Probe(NetworkType, bool);

impl TryFromAddress for Probe {
    type Error = ();
    fn try_from_sprout(n: NetworkType, _: [u8; 64]) -> Result<Self, ConversionError<()>> {
        Ok(Probe(n, true))
    }
    fn try_from_sapling(n: NetworkType, _: [u8; 43]) -> Result<Self, ConversionError<()>> {
        Ok(Probe(n, false))
    }
    fn try_from_unified(n: NetworkType, _: unified::Address) -> Result<Self, ConversionError<()>> {
        Ok(Probe(n, false))
    }
    fn try_from_transparent_p2pkh(n: NetworkType, _: [u8; 20]) -> Result<Self, ConversionError<()>> {
        Ok(Probe(n, false))
    }
    fn try_from_transparent_p2sh(n: NetworkType, _: [u8; 20]) -> Result<Self, ConversionError<()>> {
        Ok(Probe(n, false))
    }
    fn try_from_tex(n: NetworkType, _: [u8; 20]) -> Result<Self, ConversionError<()>> {
        Ok(Probe(n, false))
    }
}

pub fn network_name(n: NetworkType) -> &'static str {
    match n {
        NetworkType::Main => "основной сети (mainnet)",
        NetworkType::Test => "тестовой сети (testnet)",
        NetworkType::Regtest => "regtest",
    }
}

/// Проверяет адрес: настоящий ли, та ли сеть. Скрытость решает политика выше.
pub fn check(s: &str, want: NetworkType) -> Result<Checked> {
    let s = s.trim();
    let addr = ZcashAddress::try_from_encoded(s).map_err(|e| anyhow!("это не адрес Zcash ({e})"))?;
    let Probe(net, sprout) = addr
        .clone()
        .convert::<Probe>()
        .map_err(|_| anyhow!("такой тип адреса не поддерживается"))?;
    if net != want {
        bail!("адрес из {}, а касса работает в {}", network_name(net), network_name(want));
    }
    if sprout {
        bail!("Sprout-адреса больше не принимают деньги");
    }
    Ok(Checked { shielded: !addr.is_transparent_only() })
}

/// Похоже ли слово на адрес по форме: длинное, латиница и цифры, известный префикс.
/// Кириллическое имя («Константинопольскому») никогда не адрес.
pub fn looks_like_address(s: &str) -> bool {
    let s = s.trim();
    s.len() > 30
        && s.chars().all(|c| c.is_ascii_alphanumeric())
        && ["u1", "utest1", "zs1", "ztestsapling1", "t1", "t3", "tm", "t2", "tex1", "textest1"]
            .iter()
            .any(|p| s.starts_with(p))
}

/// Для экрана: utest1abcd…wxyz.
pub fn short(s: &str) -> String {
    if s.chars().count() <= 22 {
        return s.to_string();
    }
    let head: String = s.chars().take(12).collect();
    let tail: String = s.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{head}…{tail}")
}

/// Синтаксически правильный тестовый unified-адрес из фиксированных байтов.
/// Нужен демо-кошельку и тестам: деньги на него не придут, но проверки он проходит.
pub fn demo_address(seed: u8) -> String {
    use zcash_address::{unified::Encoding, ToAddress};
    let ua = unified::Address::try_from_items(
        unified::Revision::R0,
        vec![unified::Uitem::Data(unified::Receiver::Orchard([seed; 43]))],
    )
    .expect("valid orchard receiver");
    ZcashAddress::from_unified(NetworkType::Test, ua).encode()
}

#[cfg(test)]
pub fn demo_transparent(seed: u8) -> String {
    use zcash_address::ToAddress;
    ZcashAddress::from_transparent_p2pkh(NetworkType::Test, [seed; 20]).encode()
}

#[cfg(test)]
pub fn demo_mainnet(seed: u8) -> String {
    use zcash_address::ToAddress;
    ZcashAddress::from_sapling(NetworkType::Main, [seed; 43]).encode()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_network_and_pool() {
        let u = check(&demo_address(7), NetworkType::Test).unwrap();
        assert!(u.shielded && demo_address(7).starts_with("utest1"));
        assert!(looks_like_address(&demo_address(7)));

        let t = check(&demo_transparent(3), NetworkType::Test).unwrap();
        assert!(!t.shielded);

        assert!(check(&demo_mainnet(1), NetworkType::Test).is_err());
        assert!(check("utest1notarealaddress", NetworkType::Test).is_err());
    }

    #[test]
    fn names_are_not_addresses() {
        assert!(!looks_like_address("Константинопольскому"));
        assert!(!looks_like_address("tttttttttttttttttttttttttttttttttttt!"));
        assert!(!looks_like_address("utest1"));
    }

    #[test]
    fn short_form() {
        let s = short(&demo_address(1));
        assert!(s.starts_with("utest1") && s.contains('…'));
    }
}
