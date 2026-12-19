//! Суммы. Внутри программы деньги — только целые затоши (1 ZEC = 100 000 000 зат),
//! никаких float: 0.1 + 0.2 в float не равно 0.3, а в деньгах так нельзя.

use anyhow::{anyhow, bail, Result};

pub const ZAT_PER_ZEC: u64 = 100_000_000;
const MAX_ZEC: u64 = 21_000_000;

/// "0.05", "0,05", ".5", "1" → затоши. Не больше 8 знаков после точки.
pub fn parse_zec(input: &str) -> Result<u64> {
    let s = input.trim().replace(',', ".");
    let (int, frac) = s.split_once('.').unwrap_or((s.as_str(), ""));
    let digits = |p: &str| p.chars().all(|c| c.is_ascii_digit());
    if (int.is_empty() && frac.is_empty()) || !digits(int) || !digits(frac) {
        bail!("непонятная сумма: «{input}»");
    }
    if frac.len() > 8 {
        bail!("в ZEC не больше 8 знаков после точки: «{input}»");
    }
    let too_big = || anyhow!("слишком большая сумма: «{input}»");
    let int_v: u64 = if int.is_empty() { 0 } else { int.parse().map_err(|_| too_big())? };
    let frac_v: u64 = if frac.is_empty() { 0 } else { format!("{frac:0<8}").parse()? };
    let zats = int_v
        .checked_mul(ZAT_PER_ZEC)
        .and_then(|v| v.checked_add(frac_v))
        .ok_or_else(too_big)?;
    if zats == 0 {
        bail!("сумма должна быть больше нуля");
    }
    if zats > MAX_ZEC * ZAT_PER_ZEC {
        return Err(too_big());
    }
    Ok(zats)
}

/// Затоши → "0.05" (без лишних нулей).
pub fn fmt_zec(zats: u64) -> String {
    let (int, frac) = (zats / ZAT_PER_ZEC, zats % ZAT_PER_ZEC);
    if frac == 0 {
        return int.to_string();
    }
    let f = format!("{frac:08}");
    format!("{int}.{}", f.trim_end_matches('0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats() {
        assert_eq!(parse_zec("0.05").unwrap(), 5_000_000);
        assert_eq!(parse_zec("0,05").unwrap(), 5_000_000);
        assert_eq!(parse_zec(".5").unwrap(), 50_000_000);
        assert_eq!(parse_zec("1").unwrap(), ZAT_PER_ZEC);
        assert_eq!(parse_zec("0.00000001").unwrap(), 1);
        assert_eq!(fmt_zec(5_000_000), "0.05");
        assert_eq!(fmt_zec(ZAT_PER_ZEC), "1");
        assert_eq!(fmt_zec(123_000_000), "1.23");
        assert_eq!(fmt_zec(1), "0.00000001");
    }

    #[test]
    fn rejects_bad_amounts() {
        for bad in ["", "0", "abc", "1.2.3", "0.000000001", "-1", "99999999999", "1e5"] {
            assert!(parse_zec(bad).is_err(), "{bad} should fail");
        }
    }
}
