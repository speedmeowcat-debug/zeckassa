//! Понимание фраз кассира: «счёт на 1500 тг за латте», «выстави счёт на 0.05 за кофе».
//!
//! Касса только принимает оплату: переводов людям в ней нет. Фраза «скинь…» или
//! «переведи…» не выполняется — переводы делаются в своём кошельке.
//!
//! Правила работают всегда и без интернета. Если подключена локальная модель
//! (см. llm.rs), её ответ проходит через `ground`: сумма обязана буквально
//! встречаться в фразе кассира — модель не может «придумать» сумму.

use anyhow::{bail, Result};
use serde::Serialize;

use crate::amount::parse_zec;

#[derive(Debug, Clone, Serialize)]
pub struct Intent {
    /// Сумма так, как она написана во фразе ("0.05").
    pub amount: String,
    pub zats: u64,
    /// «за что» — уйдёт в описание счёта и в заметку платежа.
    pub note: String,
    /// "правила" или "модель".
    pub source: &'static str,
    /// Сумма во фразе была в тенге («счёт на 1500 тг»): тогда zats считает касса по курсу.
    pub kzt: Option<u64>,
}

/// Слова перевода: касса их понимает, но не выполняет.
const TRANSFER_WORDS: &[&str] = &[
    "оплат", "заплат", "плати", "скин", "кинь", "переве", "перевод", "отправ", "send", "pay", "transfer", "төле", "жібер",
    "аудар",
];
const INVOICE_WORDS: &[&str] = &["выстав", "счет", "счёт", "invoice", "request", "запрос", "шот"];
const NOTE_MARKERS: &[&str] = &["за", "for", "на"];

pub const TRANSFER_REFUSED: &str =
    "касса только принимает оплату: переводы людям в ней не делаются. Чтобы выставить счёт, напиши например «счёт на 1500 тг за латте»";

fn starts_any(w: &str, list: &[&str]) -> bool {
    list.iter().any(|p| w.starts_with(p))
}

fn is_currency(w: &str) -> bool {
    ["zec", "taz", "зек", "зэк", "таз"].iter().any(|p| w.starts_with(p)) || is_tenge(w)
}

const TENGE: &[&str] = &["тг", "тенге", "теңге", "kzt", "tenge", "₸"];

fn is_tenge(w: &str) -> bool {
    let w = w.to_lowercase();
    TENGE.iter().any(|t| w == *t || w.starts_with(t) && *t != "тг" || w == "тг.")
}

/// Сумма в тенге: «1500₸», «1500тг», «1500 тенге», «1500 ₸».
fn tenge_amount(words: &[&str], idx: usize, amount: &str) -> Result<Option<u64>> {
    let raw = words[idx].to_lowercase();
    let suffix = raw.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ',');
    let next = words.get(idx + 1).map(|w| w.trim_end_matches([',', '.', '!']).to_lowercase());
    let marked = raw.contains('₸') || (!suffix.is_empty() && is_tenge(suffix)) || next.is_some_and(|n| is_tenge(&n));
    if !marked {
        return Ok(None);
    }
    match amount.parse::<u64>() {
        Ok(k) if k > 0 => Ok(Some(k)),
        _ => bail!("сумму в тенге напиши целым числом, например 1500 тг"),
    }
}

/// Слово без знаков препинания по краям (точки и запятые внутри числа остаются).
fn clean(w: &str) -> &str {
    w.trim_matches(|c: char| !c.is_alphanumeric() && c != ':')
}

/// Сумма в слове: "0.05", "0,05", "0.05zec".
fn amount_in(word: &str) -> Option<(String, u64)> {
    let t = clean(word).trim_end_matches(|c: char| c.is_alphabetic());
    if !t.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    parse_zec(t).ok().map(|z| (t.to_string(), z))
}

/// Какое ключевое слово стоит первым: «выстави счёт» — счёт, «скинь…», «оплати счёт» — перевод.
fn first_keyword(text: &str) -> Option<bool> {
    for w in text.split_whitespace() {
        let w = clean(w).to_lowercase();
        if starts_any(&w, TRANSFER_WORDS) {
            return Some(false);
        }
        if starts_any(&w, INVOICE_WORDS) {
            return Some(true);
        }
    }
    None
}

/// Фраза про перевод («скинь 0.1 Айдару», «оплати счёт»): касса её не выполняет.
pub fn is_transfer(text: &str) -> bool {
    first_keyword(text) == Some(false)
}

/// Фразы, по которым касса ничего не делает, даже если модель поняла бы их иначе:
/// «не…», «отмени…», и любые переводы.
pub fn refuse_phrase(text: &str) -> Result<()> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if is_transfer(text) {
        bail!("{TRANSFER_REFUSED}");
    }
    if negated(&words) {
        bail!("во фразе есть «не»: ничего не делаю. Напиши, что сделать, без отрицания");
    }
    let first = words.first().map(|w| clean(w).to_lowercase()).unwrap_or_default();
    if starts_any(&first, &["отмен", "cancel", "стоп", "stop"]) {
        bail!("фразой ничего не отменяю. Счёт отменяется крестиком на его карточке");
    }
    Ok(())
}

fn refuse_negative(words: &[&str]) -> Result<()> {
    if words.iter().any(|w| {
        let mut c = w.trim_start_matches(|c: char| !c.is_alphanumeric() && !"-−–".contains(c)).chars();
        matches!(c.next(), Some('-' | '−' | '–')) && c.next().is_some_and(|d| d.is_ascii_digit())
    }) {
        bail!("сумма не может быть отрицательной");
    }
    Ok(())
}

fn negated(words: &[&str]) -> bool {
    words.iter().any(|w| {
        let w = clean(w).to_lowercase().replace('’', "'");
        ["не", "нельзя", "ненадо", "not", "don't", "dont", "never", "емес"].contains(&w.as_str())
    })
}

/// Число, записанное с пробелами между разрядами: «1 500 тг», «30 000 ₸» → «1500», «30000».
fn join_digit_groups(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    // склеенное число ещё может продолжиться: «1 500» + «000»
    let mut open = false;
    for w in text.split_whitespace() {
        let digits = w.chars().take_while(|c| c.is_ascii_digit()).count();
        let only_digits = digits == w.chars().count();
        let group = digits == 3 && w[digits..].chars().all(|c| !c.is_ascii_digit() && c != '.' && c != ',');
        if let Some(prev) = out.last_mut() {
            let pd = prev.chars().take_while(|c| c.is_ascii_digit()).count();
            let starts_number = pd > 0 && pd == prev.chars().count() && pd <= 3;
            if group && (open || starts_number) {
                prev.push_str(w);
                open = only_digits;
                continue;
            }
        }
        out.push(w.to_string());
        open = false;
    }
    out
}

/// Разбор фразы правилами. Результат всегда — счёт.
pub fn rules(text: &str) -> Result<Intent> {
    let joined = join_digit_groups(text);
    let words: Vec<&str> = joined.iter().map(String::as_str).collect();
    if words.is_empty() {
        bail!("напиши, на какую сумму счёт: например «счёт на 1500 тг за латте»");
    }
    refuse_phrase(text)?;
    refuse_negative(&words)?;
    let (amount, zats, amount_idx) = pick_amount(&words)?;
    // Без слова «счёт» сумма должна быть с валютой: «латте 1500 тг» — да, «привет 5» — нет.
    if first_keyword(text).is_none() && !has_currency(&words, amount_idx) {
        bail!("не понял фразу. Начни со «счёт на…»: например «счёт на 1500 тг за латте»");
    }
    let kzt = tenge_amount(&words, amount_idx, &amount)?;
    let zats = if kzt.is_some() { 0 } else { zats };

    // «за что»: всё после «за»/«for» (или «на», если это не «на 0.05»).
    let note_start = words.iter().enumerate().position(|(i, w)| {
        let lw = clean(w).to_lowercase();
        NOTE_MARKERS.contains(&lw.as_str()) && i != amount_idx && !(lw == "на" && i + 1 == amount_idx)
    });
    let note_start = note_start.filter(|&i| i > amount_idx || clean(words[i]).to_lowercase() != "на");
    let note: String = match note_start {
        Some(i) => {
            // сумму и валюту из заметки убираем, количество («2 латте») оставляем
            let mut note: Vec<&str> = words
                .iter()
                .enumerate()
                .skip(i + 1)
                .filter(|(j, w)| *j != amount_idx && !is_currency(&clean(w).to_lowercase()))
                .map(|(_, w)| clean(w))
                .filter(|w| !w.is_empty())
                .collect();
            while note.last().is_some_and(|w| ["на", "on"].contains(&w.to_lowercase().as_str())) {
                note.pop();
            }
            note.join(" ")
        }
        // по-казахски «за что» стоит перед «үшін»: «латте үшін 1500 тг шот»
        None => match words.iter().position(|w| clean(w).to_lowercase() == "үшін") {
            Some(k) => words[..k]
                .iter()
                .enumerate()
                .filter(|(j, w)| {
                    let lw = clean(w).to_lowercase();
                    *j != amount_idx && !is_currency(&lw) && !starts_any(&lw, INVOICE_WORDS) && !lw.is_empty()
                })
                .map(|(_, w)| clean(w))
                .collect::<Vec<_>>()
                .join(" "),
            None => String::new(),
        },
    };

    Ok(Intent { amount, zats, note, source: "правила", kzt })
}

/// Есть ли у числа валюта: «0.1 zec», «1500тг», «3000 ₸».
fn has_currency(words: &[&str], i: usize) -> bool {
    let raw = clean(words[i]).to_lowercase();
    let suffix = raw.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ',');
    words[i].contains('₸')
        || (!suffix.is_empty() && is_currency(suffix))
        || words.get(i + 1).is_some_and(|n| is_currency(&clean(n).to_lowercase()))
}

/// Какое число во фразе — сумма. Сначала число с валютой, потом число после «на»,
/// иначе единственное число до «за». Иначе спрашиваем, а не угадываем:
/// в «2 латте на 3000 тг» сумма — 3000 тг, а не 2 ZEC.
fn pick_amount(words: &[&str]) -> Result<(String, u64, usize)> {
    let note_at = words.iter().position(|w| ["за", "for"].contains(&clean(w).to_lowercase().as_str()));
    let all: Vec<(String, u64, usize)> = words.iter().enumerate().filter_map(|(i, w)| amount_in(w).map(|(a, z)| (a, z, i))).collect();
    let with_currency: Vec<_> = all.iter().filter(|(_, _, i)| has_currency(words, *i)).collect();
    if with_currency.len() == 1 {
        return Ok(with_currency[0].clone());
    }
    if with_currency.len() > 1 {
        bail!("во фразе несколько сумм: оставь одну");
    }
    let nums: Vec<(String, u64, usize)> = all.into_iter().filter(|(_, _, i)| note_at.is_none_or(|n| *i < n)).collect();
    if nums.is_empty() {
        bail!("не вижу сумму: напиши её цифрами, например 0.05 или 1500 тг");
    }
    // Число без валюты прямо перед словом («на 2 латте») — количество, а не сумма.
    if let [(_, _, i)] = nums.as_slice() {
        let next = words.get(i + 1).map(|w| clean(w).to_lowercase()).unwrap_or_default();
        if next.chars().next().is_some_and(|c| c.is_alphabetic()) && !["за", "for"].contains(&next.as_str()) {
            bail!("не понял, «{}» — это сумма или количество? Добавь валюту: например 0.01 ZEC или 3000 тг", words[*i]);
        }
    }
    let after_na: Vec<_> = nums
        .iter()
        .filter(|(_, _, i)| *i > 0 && ["на", "on"].contains(&clean(words[i - 1]).to_lowercase().as_str()))
        .collect();
    if after_na.len() == 1 {
        return Ok(after_na[0].clone());
    }
    if nums.len() == 1 {
        return Ok(nums[0].clone());
    }
    bail!("не понял, какое число — сумма. Добавь валюту: например 0.01 ZEC или 3000 тг")
}

/// Проверка ответа модели против исходной фразы: сумму выбирают правила.
pub fn ground(intent: &Intent, text: &str) -> Result<()> {
    if intent.kzt.is_some() {
        bail!("суммы в тенге модель не считает: их пересчитывает касса");
    }
    refuse_phrase(text)?;
    let joined = join_digit_groups(text);
    let words: Vec<&str> = joined.iter().map(String::as_str).collect();
    refuse_negative(&words)?;
    // Число выбирают правила: модель не может принять количество или тенге за сумму в ZEC.
    let (picked, zats, idx) = pick_amount(&words)?;
    if tenge_amount(&words, idx, &picked)?.is_some() {
        bail!("сумма в тенге: начни фразу со «счёт на…», её пересчитает касса");
    }
    if zats != intent.zats {
        bail!("модель назвала сумму {}, но в твоей фразе её нет — отказываюсь", intent.amount);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invoice_phrases() {
        let i = rules("Выстави счёт на 0.05 за латте").unwrap();
        assert_eq!((i.zats, i.note.as_str(), i.kzt), (5_000_000, "латте", None));
        let i = rules("invoice 0,2 zec for coffee beans").unwrap();
        assert_eq!((i.zats, i.note.as_str()), (20_000_000, "coffee beans"));
        // без слова «счёт», но с валютой — тоже счёт
        let i = rules("латте 1500 тг").unwrap();
        assert_eq!(i.kzt, Some(1500));
        assert_eq!(rules("1500 тг за латте").unwrap().note, "латте");
    }

    #[test]
    fn tenge_phrases() {
        for p in ["выстави счёт на 1500 тг за латте", "счёт на 1500₸ за латте", "выстави счёт 1500 тенге за латте", "invoice 1500 kzt for latte"] {
            let i = rules(p).unwrap();
            assert_eq!(i.kzt, Some(1500), "{p}");
            assert!(!i.note.contains("тг") && !i.note.contains("тенге"), "{p}: {}", i.note);
        }
        assert!(rules("счёт на 0.5 тг").is_err());
        // по-казахски
        for p in ["латте үшін 1500 тг шот", "1500 теңгеге латте үшін шот шығар", "шот 1500 тг латте үшін"] {
            let i = rules(p).unwrap();
            assert_eq!((i.kzt, i.note.as_str()), (Some(1500), "латте"), "{p}");
        }
    }

    #[test]
    fn digit_groups_and_counts() {
        assert_eq!(rules("выстави счёт на 1 500 тг за латте").unwrap().kzt, Some(1500));
        assert_eq!(rules("счёт на 30 000 ₸ за торт").unwrap().kzt, Some(30000));
        assert_eq!(rules("счёт на 1\u{a0}500 тенге").unwrap().kzt, Some(1500));
        assert_eq!(rules("счёт на 1 500 000 тг").unwrap().kzt, Some(1_500_000));
        assert_eq!(join_digit_groups("1 500 000 тг 2 латте"), ["1500000", "тг", "2", "латте"]);
        assert_eq!(join_digit_groups("1500 000"), ["1500", "000"], "1500 — уже не начало числа с разрядами");
        let i = rules("выстави счёт 2 латте на 3000 тг").unwrap();
        assert_eq!((i.kzt, i.zats), (Some(3000), 0));
        let i = rules("счёт за 2 латте на 3000 тг").unwrap();
        assert_eq!((i.kzt, i.note.as_str()), (Some(3000), "2 латте"));
        assert_eq!(rules("выстави счёт 2 латте на 0.01").unwrap().zats, 1_000_000);
        assert_eq!(rules("счёт на 2 за латте").unwrap().zats, 200_000_000);
        assert!(rules("счёт на 2 латте").is_err(), "количество — не сумма");
        assert!(rules("выстави счёт 2 латте 3").is_err(), "две суммы без валюты — переспросить");
        assert!(rules("счёт на 0.1 zec и 0.2 zec").is_err());
    }

    #[test]
    fn refused_phrases() {
        // переводов в кассе нет
        for p in ["скинь 0.1 Айдару за обед", "переведи 1500 тг Маше", "оплати счёт 0.05", "send 0.01 to Aidar", "Айдарға 0.3 жібер"] {
            assert!(rules(p).unwrap_err().to_string().contains("только принимает оплату"), "{p}");
        }
        for p in ["", "привет как дела", "выстави счёт за кофе", "привет 5", "не выставляй счёт на 0.1", "отмени счёт на 0.1", "cancel invoice 0.1"] {
            assert!(rules(p).is_err(), "{p}");
        }
        for p in ["счёт на -5", "счёт на −0.1 zec"] {
            assert!(rules(p).unwrap_err().to_string().contains("отрицательной"), "{p}");
        }
        assert!(rules("счёт на 0.1 за отмену заказа").is_ok());
    }

    #[test]
    fn grounding_blocks_invented_values() {
        let m = |zats: u64| Intent { amount: "x".into(), zats, note: String::new(), source: "модель", kzt: None };
        assert!(ground(&m(5_000_000), "запиши 0.05 за латте").is_ok());
        assert!(ground(&m(100_000_000), "запиши 0.05 за латте").is_err());
        // модель не подменяет количество и тенге суммой в ZEC
        assert!(ground(&m(2 * 100_000_000), "запиши 2 латте на 0.01").is_err());
        assert!(ground(&m(1500 * 100_000_000), "запиши 1500 тг за латте").is_err());
        assert!(ground(&m(5 * 100_000_000), "запиши -5 за чай").is_err());
        assert!(ground(&m(1_000_000), "запиши 2 латте на 0.01").is_ok());
        assert!(ground(&m(10_000_000), "скинь 0.1 Айдару").is_err(), "перевод модель не протащит");
    }
}
