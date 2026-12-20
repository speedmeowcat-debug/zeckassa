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
const ENDINGS: &[&str] = &[
    "ому", "ему", "ый", "ий", "ая", "ым", "им", "ой", "ей", "ом", "ем", "ам", "ям", "ға", "ге", "қа", "ке", "у", "ю", "е", "а", "я", "ы", "и", "ь", "й",
];

/// Короткое слово, у которого окончание не отрезать: «Али», «Аня». Его падежи
/// касса не угадывает — только точное совпадение, иначе «Али» станет «Алия».
fn too_short_to_stem(word: &str) -> bool {
    let w = word.to_lowercase();
    ENDINGS.iter().any(|e| w.strip_suffix(e).is_some_and(|b| b.chars().count() < 3)) && stem(&w) == w
}

pub fn stem(word: &str) -> String {
    let w = word.to_lowercase();
    for e in ENDINGS {
        if let Some(base) = w.strip_suffix(e) {
            if base.chars().count() >= 3 {
                return base.to_string();
            }
        }
    }
    w
}

/// Одно и то же слово в разных падежах: основы совпадают целиком.
/// Начало слова не считается: «Машхуру» — не «Маша», «Айдарбеку» — не «Айдар».
fn same_word(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    if a == b {
        return true;
    }
    if too_short_to_stem(&a) || too_short_to_stem(&b) {
        return short_name_case(&a, &b) || short_name_case(&b, &a);
    }
    let (sa, sb) = (stem(&a), stem(&b));
    sa.chars().count() >= 3 && sa == sb
}

/// Короткие имена на -а/-я: «Аня» → «Ане», «Аню», «Оля» → «Оле». «Али» сюда не попадает.
fn short_name_case(name: &str, form: &str) -> bool {
    let (n, f): (Vec<char>, Vec<char>) = (name.chars().collect(), form.chars().collect());
    n.len() == 3 && f.len() == 3 && n[..2] == f[..2] && "ая".contains(n[2]) && "еую".contains(f[2])
}

/// Фразы, по которым касса ничего не делает, даже если модель поняла бы их иначе:
/// «не отправляй…» и «отмени…».
pub fn refuse_phrase(text: &str) -> Result<()> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if negated(&words) {
        bail!("во фразе есть «не»: ничего не делаю. Напиши, что сделать, без отрицания");
    }
    let first = words.first().map(|w| clean(w).to_lowercase()).unwrap_or_default();
    if starts_any(&first, &["отмен", "cancel", "стоп", "stop"]) {
        bail!("фразой ничего не отменяю. Счёт отменяется крестиком на его карточке, а отправленный перевод отменить нельзя");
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

/// Контакт, названный во фразе. «Маше Ивановой» — это «Маша Иванова», а не «Маша».
/// Несколько разных получателей — не угадываем, а просим оставить одного.
pub fn match_contact(contacts: &[String], text: &str) -> Result<Option<String>> {
    let hits: Vec<&String> = contacts.iter().filter(|c| name_in_text(c, text)).collect();
    let len = |c: &str| c.split_whitespace().count();
    let best: Vec<&&String> = hits.iter().filter(|c| !hits.iter().any(|o| len(o) > len(c) && name_in_text(c, o))).collect();
    if best.len() > 1 {
        let names: Vec<String> = best.iter().map(|c| format!("«{c}»")).collect();
        bail!("во фразе несколько получателей: {}. Оставь одного", names.join(", "));
    }
    let Some(found) = best.first() else { return Ok(None) };
    // «Маше Петровой» при контакте «Маша»: фамилия незнакомая — это может быть другой человек.
    let words: Vec<&str> = text.split_whitespace().map(clean).collect();
    for pair in words.windows(2) {
        let known = |w: &str| found.split_whitespace().any(|p| same_word(p, w));
        let stranger = pair[1].chars().next().is_some_and(char::is_uppercase)
            && pair[1].chars().all(char::is_alphabetic)
            && !is_currency(&pair[1].to_lowercase())
            && !known(pair[1]);
        if known(pair[0]) && stranger {
            bail!("«{} {}» нет в контактах, есть только «{found}». Добавь контакт или напиши имя как в контактах", pair[0], pair[1]);
        }
    }
    Ok(Some(found.to_string()))
}

fn negated(words: &[&str]) -> bool {
    words.iter().any(|w| {
        let w = clean(w).to_lowercase().replace('’', "'");
        ["не", "нельзя", "ненадо", "not", "don't", "dont", "never", "do't", "жіберме", "төлеме", "аударма", "емес"].contains(&w.as_str())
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

/// Каждое слово имени есть в тексте (с учётом падежа): «Кофейня Достык» ↔ «кофейне Достык».
pub fn name_in_text(name: &str, text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().map(clean).collect();
    let parts: Vec<&str> = name.split_whitespace().collect();
    !parts.is_empty() && parts.iter().all(|p| words.iter().any(|w| same_word(p, w)))
}

/// Разбор фразы правилами. `contacts` — известные имена, чтобы узнать «Кофейня Достык» целиком.
pub fn rules(text: &str, contacts: &[String]) -> Result<Intent> {
    let joined = join_digit_groups(text);
    let words: Vec<&str> = joined.iter().map(String::as_str).collect();
    if words.is_empty() {
        bail!("напиши, что сделать: например «выстави счёт на 0.05 за латте»");
    }
    let Some(action) = classify(text) else {
        bail!("не понял, это счёт или перевод. Начни с «выстави счёт…» или «скинь…»");
    };
    refuse_phrase(text)?;
    refuse_negative(&words)?;
    let (amount, zats, amount_idx) = pick_amount(&words, action)?;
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
        None => String::new(),
    };

    let recipient = if action == Action::Pay {
        let head = &words[..note_start.unwrap_or(words.len())];
        if let Some(a) = words.iter().map(|w| clean(w)).find(|w| looks_like_address(w)) {
            Some(a.to_string())
        } else if let Some(c) = match_contact(contacts, &head.join(" "))? {
            Some(c)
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
fn pick_amount(words: &[&str], action: Action) -> Result<(String, u64, usize)> {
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
    // В счёте число без валюты прямо перед словом («на 2 латте») — количество, а не сумма.
    if action == Action::Invoice {
        if let [(_, _, i)] = nums.as_slice() {
            let next = words.get(i + 1).map(|w| clean(w).to_lowercase()).unwrap_or_default();
            if next.chars().next().is_some_and(|c| c.is_alphabetic()) && !["за", "for"].contains(&next.as_str()) {
                bail!("не понял, «{}» — это сумма или количество? Добавь валюту: например 0.01 ZEC или 3000 тг", words[*i]);
            }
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

/// Проверка ответа модели против исходной фразы.
pub fn ground(intent: &Intent, text: &str) -> Result<()> {
    if intent.kzt.is_some() {
        bail!("суммы в тенге модель не считает: их пересчитывает касса");
    }
    refuse_phrase(text)?;
    let joined = join_digit_groups(text);
    let words: Vec<&str> = joined.iter().map(String::as_str).collect();
    refuse_negative(&words)?;
    // Число выбирают правила: модель не может принять количество или тенге за сумму в ZEC.
    let (picked, zats, idx) = pick_amount(&words, intent.action)?;
    if tenge_amount(&words, idx, &picked)?.is_some() {
        bail!("сумма в тенге: начни фразу с «счёт на…» или «скинь…», её пересчитает касса");
    }
    if zats != intent.zats {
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

    #[test]
    fn found_by_review() {
        let c = contacts();
        // похожее имя — не тот получатель
        for p in ["скинь 0.1 Машхуру", "скинь 0.1 Айдарбеку", "скинь 0.1 Машеньке"] {
            let i = rules(p, &c).unwrap();
            assert!(!c.contains(i.recipient.as_ref().unwrap()), "{p} → {:?}", i.recipient);
        }
        assert_eq!(rules("скинь 0.1 Маше", &c).unwrap().recipient.as_deref(), Some("Маша"));
        assert_eq!(rules("скинь 0.1 Айдару", &c).unwrap().recipient.as_deref(), Some("Айдар"));
        assert_eq!(rules("жібер 0.1 Айдарға", &c).unwrap().recipient.as_deref(), Some("Айдар"));
        assert_eq!(rules("скинь 0.1 Кофейне Достык", &c).unwrap().recipient.as_deref(), Some("Кофейня Достык"));
        assert!(!name_in_text("Маша", "Машхуру") && !name_in_text("Машхуру", "Маша"));
        // разряды через пробел и количество перед суммой
        assert_eq!(rules("выстави счёт на 1 500 тг за латте", &c).unwrap().kzt, Some(1500));
        assert_eq!(rules("счёт на 30 000 ₸ за торт", &c).unwrap().kzt, Some(30000));
        assert_eq!(rules("счёт на 1\u{a0}500 тенге", &c).unwrap().kzt, Some(1500));
        let i = rules("2 латте на 3000 тг", &c).unwrap_or_else(|_| rules("счёт: 2 латте на 3000 тг", &c).unwrap());
        assert_eq!((i.kzt, i.zats), (Some(3000), 0));
        assert_eq!(rules("выстави счёт 2 латте на 3000 тг", &c).unwrap().kzt, Some(3000));
        assert_eq!(rules("выстави счёт 2 латте на 0.01", &c).unwrap().zats, 1_000_000);
        assert_eq!(rules("скинь 0.1 Айдару за 2 кофе", &c).unwrap().zats, 10_000_000);
        assert!(rules("выстави счёт 2 латте 3", &c).is_err(), "две суммы без валюты — переспросить");
        assert!(rules("скинь 0.1 zec и 0.2 zec Маше", &c).is_err());
        // отрицание
        for p in ["не отправляй 0.1 Маше", "Не надо переводить 0.1 Айдару", "don't send 0.1 to Маша", "Айдарға 0.1 жіберме"] {
            assert!(rules(p, &c).is_err(), "{p}");
        }
    }

    #[test]
    fn found_by_second_review() {
        let c = contacts();
        // миллионы
        assert_eq!(rules("счёт на 1 500 000 тг", &c).unwrap().kzt, Some(1_500_000));
        assert_eq!(rules("счёт на 2 000 000 тенге за машину", &c).unwrap().kzt, Some(2_000_000));
        assert_eq!(join_digit_groups("1 500 000 тг 2 латте"), ["1500000", "тг", "2", "латте"]);
        assert_eq!(join_digit_groups("1500 000"), ["1500", "000"], "1500 — уже не начало числа с разрядами");
        // сумма с валютой после «за»; количество остаётся в заметке
        let i = rules("счёт за 2 латте на 3000 тг", &c).unwrap();
        assert_eq!((i.kzt, i.note.as_str()), (Some(3000), "2 латте"));
        assert_eq!(rules("скинь 0.1 Айдару за 2 кофе", &c).unwrap().note, "2 кофе");
        // количество — не сумма; отрицательная сумма — ошибка
        assert!(rules("счёт на 2 латте", &c).is_err());
        assert_eq!(rules("счёт на 2 за латте", &c).unwrap().zats, 200_000_000);
        for p in ["счёт на -5", "скинь −0.1 Маше", "скинь Маше -1 zec"] {
            assert!(rules(p, &c).unwrap_err().to_string().contains("отрицательной"), "{p}");
        }
        // короткое имя: «Али» — не «Алия»
        let c2 = vec!["Алия".to_string()];
        assert_eq!(rules("скинь 0.1 Али", &c2).unwrap().recipient.as_deref(), Some("Али"));
        assert_eq!(rules("скинь 0.1 Алие", &c2).unwrap().recipient.as_deref(), Some("Алия"));
        assert!(!name_in_text("Али", "Алия") && !name_in_text("Алия", "Али"));
        assert!(refuse_phrase("не отправляй 0.1 Маше").is_err());
    }

    #[test]
    fn found_by_third_review() {
        let c: Vec<String> = ["Айдар", "Аня", "Маша", "Маша Иванова"].iter().map(|s| s.to_string()).collect();
        let to = |p: &str| rules(p, &c).unwrap().recipient.unwrap();
        assert_eq!(to("скинь 0.1 Маше Ивановой"), "Маша Иванова");
        assert_eq!(to("скинь 0.1 Маше"), "Маша");
        assert_eq!(to("скинь 0.1 Ане за кофе"), "Аня");
        assert_eq!(to("скинь Маше 0.1 ZEC"), "Маша");
        assert!(!same_word("Али", "Аля") && !same_word("Али", "Алия"));
        for p in ["скинь 0.1 Маше и Айдару", "скинь 0.1 Маше Петровой", "отмени перевод 0.1 Маше", "cancel invoice 0.1"] {
            assert!(rules(p, &c).is_err(), "{p}");
        }
        assert!(rules("скинь 0.1 Айдару за отмену заказа", &c).is_ok());
        // модель не подменяет количество и тенге суммой в ZEC
        let m = |zats: u64| Intent { action: Action::Invoice, amount: "x".into(), zats, recipient: None, note: String::new(), source: "модель", kzt: None };
        assert!(ground(&m(2 * 100_000_000), "запиши 2 латте на 0.01").is_err());
        assert!(ground(&m(1500 * 100_000_000), "запиши 1500 тг за латте").is_err());
        assert!(ground(&m(5 * 100_000_000), "запиши -5 за чай").is_err());
        assert!(ground(&m(1_000_000), "запиши 2 латте на 0.01").is_ok());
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
