//! Понимание фраз: «выстави счёт на 0.05 за латте», «скинь 0.1 Айдару за обед».
//!
//! Правила работают всегда и без интернета. Если подключена локальная модель
//! (см. llm.rs), её ответ проходит через `ground`: сумма и получатель обязаны
//! буквально встречаться в твоей фразе — модель не может «придумать» перевод.

use anyhow::{bail, Result};
use serde::Serialize;

use crate::address::looks_like_address;
use crate::amount::parse_zec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Выставить счёт: деньги придут нам.
    Invoice,
    /// Перевести: деньги уйдут от нас.
    Pay,
}

#[derive(Debug, Clone, Serialize)]
pub struct Intent {
    pub action: Action,
    /// Сумма так, как она написана во фразе ("0.05").
    pub amount: String,
    pub zats: u64,
    /// Имя или адрес получателя (только для перевода).
    pub recipient: Option<String>,
    /// «за что» — уйдёт в зашифрованную заметку.
    pub note: String,
    /// "правила" или "модель".
    pub source: &'static str,
    /// Сумма во фразе была в тенге («счёт на 1500 тг»): тогда zats считает касса по курсу.
    pub kzt: Option<u64>,
}

const PAY_WORDS: &[&str] = &[
    "оплат", "заплат", "плати", "скин", "кинь", "переве", "перевод", "отправ", "send", "pay", "transfer", "төле", "жібер",
    "аудар",
];
const INVOICE_WORDS: &[&str] = &["выстав", "счет", "счёт", "invoice", "request", "запрос"];
const NOTE_MARKERS: &[&str] = &["за", "for", "на"];
const STOP_WORDS: &[&str] = &[
    "мне", "пожалуйста", "плиз", "please", "по", "на", "to", "the", "my", "мой", "моей", "моему", "срочно", "сейчас", "ему",
    "ей", "им", "a", "an", "и", "чтобы", "zcash",
];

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

/// Какое ключевое слово стоит первым: «оплати счёт» — перевод, «выстави счёт» — счёт.
pub fn classify(text: &str) -> Option<Action> {
    for w in text.split_whitespace() {
        let w = clean(w).to_lowercase();
        if starts_any(&w, PAY_WORDS) {
            return Some(Action::Pay);
        }
        if starts_any(&w, INVOICE_WORDS) {
            return Some(Action::Invoice);
        }
    }
    None
}

/// Грубая основа слова без падежного окончания: Айдару → айдар, кофейне → кофейн, Айдарға → айдар.
pub fn stem(word: &str) -> String {
    let w = word.to_lowercase();
    const ENDINGS: &[&str] = &[
        "ому", "ему", "ова", "ой", "ей", "ам", "ям", "ға", "ге", "қа", "ке", "у", "ю", "е", "а", "я", "ы", "и", "ь", "й",
    ];
    for e in ENDINGS {
        if let Some(base) = w.strip_suffix(e) {
            if base.chars().count() >= 3 {
                return base.to_string();
            }
        }
    }
    w
}

fn same_word(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    if a == b {
        return true;
    }
    let (sa, sb) = (stem(&a), stem(&b));
    sa.chars().count() >= 3 && sb.chars().count() >= 3 && (sa == sb || sa.starts_with(&sb) || sb.starts_with(&sa))
}

/// Каждое слово имени есть в тексте (с учётом падежа): «Кофейня Достык» ↔ «кофейне Достык».
pub fn name_in_text(name: &str, text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().map(clean).collect();
    let parts: Vec<&str> = name.split_whitespace().collect();
    !parts.is_empty() && parts.iter().all(|p| words.iter().any(|w| same_word(p, w)))
}

/// Разбор фразы правилами. `contacts` — известные имена, чтобы узнать «Кофейня Достык» целиком.
pub fn rules(text: &str, contacts: &[String]) -> Result<Intent> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        bail!("напиши, что сделать: например «выстави счёт на 0.05 за латте»");
    }
    let Some(action) = classify(text) else {
        bail!("не понял, это счёт или перевод. Начни с «выстави счёт…» или «скинь…»");
    };
    let Some((amount, zats, amount_idx)) =
        words.iter().enumerate().find_map(|(i, w)| amount_in(w).map(|(a, z)| (a, z, i)))
    else {
        bail!("не вижу сумму: напиши её цифрами, например 0.05");
    };
    let kzt = tenge_amount(&words, amount_idx, &amount)?;
    let zats = if kzt.is_some() { 0 } else { zats };

    // «за что»: всё после «за»/«for» (или «на», если это не «на 0.05»).
    let note_start = words.iter().enumerate().position(|(i, w)| {
        let lw = clean(w).to_lowercase();
        NOTE_MARKERS.contains(&lw.as_str()) && i != amount_idx && !(lw == "на" && i + 1 == amount_idx)
    });
    let note_start = note_start.filter(|&i| i > amount_idx || clean(words[i]).to_lowercase() != "на");
    let note: String = match note_start {
        Some(i) => words[i + 1..]
            .iter()
            .map(|w| clean(w))
            .filter(|w| !w.is_empty() && amount_in(w).is_none() && !is_currency(&w.to_lowercase()))
            .collect::<Vec<_>>()
            .join(" "),
        None => String::new(),
    };

    let recipient = if action == Action::Pay {
        let head = &words[..note_start.unwrap_or(words.len())];
        if let Some(a) = words.iter().map(|w| clean(w)).find(|w| looks_like_address(w)) {
            Some(a.to_string())
        } else if let Some(c) = contacts
            .iter()
            .filter(|c| name_in_text(c, &head.join(" ")))
            .max_by_key(|c| c.split_whitespace().count())
        {
            Some(c.clone())
        } else {
            head.iter().map(|w| clean(w)).find(|w| {
                let lw = w.to_lowercase();
                !lw.is_empty()
                    && amount_in(w).is_none()
                    && !is_currency(&lw)
                    && !starts_any(&lw, PAY_WORDS)
                    && !starts_any(&lw, INVOICE_WORDS)
                    && !STOP_WORDS.contains(&lw.as_str())
                    && !lw.starts_with("inv:")
                    && w.chars().all(|c| c.is_alphabetic())
            })
            .map(str::to_string)
        }
    } else {
        None
    };
    if action == Action::Pay && recipient.is_none() {
        bail!("кому перевести? Напиши имя из контактов или адрес");
    }

    Ok(Intent { action, amount, zats, recipient, note, source: "правила", kzt })
}

/// Проверка ответа модели против исходной фразы.
pub fn ground(intent: &Intent, text: &str) -> Result<()> {
    if intent.kzt.is_some() {
        bail!("суммы в тенге модель не считает: их пересчитывает касса");
    }
    let amount_ok = text.split_whitespace().any(|w| amount_in(w).is_some_and(|(_, z)| z == intent.zats));
    if !amount_ok {
        bail!("модель назвала сумму {}, но в твоей фразе её нет — отказываюсь", intent.amount);
    }
    if let Some(r) = &intent.recipient {
        if looks_like_address(r) {
            if !text.contains(r.as_str()) {
                bail!("модель подставила адрес, которого нет в твоей фразе — отказываюсь");
            }
        } else if !name_in_text(r, text) {
            bail!("модель выбрала получателя «{r}», но его нет в твоей фразе — отказываюсь");
        }
    }
    if let Some(a) = classify(text) {
        if a != intent.action {
            bail!("модель перепутала счёт и перевод — отказываюсь");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenge_phrases() {
        for p in ["выстави счёт на 1500 тг за латте", "счёт на 1500₸ за латте", "выстави счёт 1500 тенге за латте", "invoice 1500 kzt for latte"] {
            let i = rules(p, &contacts()).unwrap();
            assert_eq!(i.kzt, Some(1500), "{p}");
            assert!(!i.note.contains("тг") && !i.note.contains("тенге"), "{p}: {}", i.note);
        }
        assert_eq!(rules("выстави счёт на 0.05 за латте", &contacts()).unwrap().kzt, None);
        assert!(rules("счёт на 0.5 тг", &contacts()).is_err());
    }

    fn contacts() -> Vec<String> {
        vec!["Айдар".into(), "Кофейня Достык".into(), "Маша".into()]
    }

    #[test]
    fn invoice_phrases() {
        let i = rules("Выстави счёт на 0.05 за латте", &contacts()).unwrap();
        assert_eq!(i.action, Action::Invoice);
        assert_eq!(i.zats, 5_000_000);
        assert_eq!(i.note, "латте");
        assert!(i.recipient.is_none());

        let i = rules("invoice 0,2 zec for coffee beans", &[]).unwrap();
        assert_eq!((i.action, i.zats, i.note.as_str()), (Action::Invoice, 20_000_000, "coffee beans"));
    }

    #[test]
    fn pay_phrases() {
        let i = rules("скинь 0.1 Айдару за обед", &contacts()).unwrap();
        assert_eq!(i.action, Action::Pay);
        assert_eq!(i.recipient.as_deref(), Some("Айдар"));
        assert_eq!(i.note, "обед");

        let i = rules("оплати счёт кофейне Достык 0.05 за латте", &contacts()).unwrap();
        assert_eq!(i.action, Action::Pay);
        assert_eq!(i.recipient.as_deref(), Some("Кофейня Достык"));

        let i = rules("Айдарға 0.3 жібер", &contacts()).unwrap();
        assert_eq!((i.action, i.recipient.as_deref()), (Action::Pay, Some("Айдар")));

        let a = crate::address::demo_address(5);
        let i = rules(&format!("send 0.01 to {a}"), &[]).unwrap();
        assert_eq!(i.recipient.as_deref(), Some(a.as_str()));

        // незнакомое имя всё равно извлекается — дальше его не найдут в контактах
        let i = rules("переведи 0.2 Константинопольскому", &contacts()).unwrap();
        assert_eq!(i.recipient.as_deref(), Some("Константинопольскому"));
    }

    #[test]
    fn unclear_phrases_are_refused() {
        assert!(rules("", &[]).is_err());
        assert!(rules("привет как дела", &[]).is_err());
        assert!(rules("выстави счёт за кофе", &[]).is_err());
        assert!(rules("скинь 0.1", &[]).is_err());
        assert_eq!(classify("сделай расчёт 0.1"), None);
    }

    #[test]
    fn grounding_blocks_invented_values() {
        let text = "скинь 0.1 Айдару";
        let ok = Intent { action: Action::Pay, amount: "0.1".into(), zats: 10_000_000, recipient: Some("Айдар".into()), note: String::new(), source: "модель", kzt: None };
        assert!(ground(&ok, text).is_ok());
        let more = Intent { zats: 100_000_000, amount: "1".into(), ..ok.clone() };
        assert!(ground(&more, text).is_err());
        let other = Intent { recipient: Some("Маша".into()), ..ok.clone() };
        assert!(ground(&other, text).is_err());
        let addr = Intent { recipient: Some(crate::address::demo_address(9)), ..ok.clone() };
        assert!(ground(&addr, text).is_err());
        let flipped = Intent { action: Action::Invoice, ..ok };
        assert!(ground(&flipped, text).is_err());
    }

    #[test]
    fn stems() {
        assert!(same_word("Айдар", "Айдару"));
        assert!(same_word("Маша", "Маше"));
        assert!(same_word("Кофейня", "кофейне"));
        assert!(!same_word("Айдар", "Маша"));
    }
}
