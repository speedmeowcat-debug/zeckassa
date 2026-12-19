//! Локальная ИИ-модель через Ollama (http://localhost:11434). Необязательна.
//!
//! Модель работает на твоём компьютере: фраза с суммами и именами никуда не уходит.
//! Модели доверяем только извлечение полей; всё остальное проверяет Rust.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;

use crate::amount::parse_zec;
use crate::intent::{ground, Action, Intent};

pub struct Llm {
    pub url: String,
    pub model: String,
}

const PROMPT: &str = r#"Ты разбираешь короткие команды для кассы Zcash. Верни ТОЛЬКО JSON:
{"action":"invoice"|"pay","amount":"<число как в тексте>","recipient":"<имя или адрес, как в тексте, или пустая строка>","note":"<за что>"}
"invoice" — выставить счёт, деньги придут нам ("выстави счёт", "invoice", "запроси").
"pay" — перевести деньги кому-то ("скинь", "переведи", "оплати счёт", "заплати по счёту", "send").
Ничего не придумывай: сумма и получатель должны быть в тексте дословно."#;

#[derive(Deserialize)]
struct Raw {
    action: String,
    amount: serde_json::Value,
    #[serde(default)]
    recipient: String,
    #[serde(default)]
    note: String,
}

impl Llm {
    /// Спрашивает модель и проверяет ответ. Ошибка — значит используем правила.
    pub fn extract(&self, text: &str) -> Result<Intent> {
        let body = serde_json::json!({
            "model": self.model,
            "stream": false,
            "format": "json",
            "options": { "temperature": 0 },
            "messages": [
                { "role": "system", "content": PROMPT },
                { "role": "user", "content": text }
            ]
        });
        let resp: serde_json::Value = ureq::post(&format!("{}/api/chat", self.url.trim_end_matches('/')))
            .timeout(Duration::from_secs(25))
            .send_json(body)
            .map_err(|e| anyhow!("модель недоступна: {e}"))?
            .into_json()?;
        let content = resp["message"]["content"].as_str().ok_or_else(|| anyhow!("пустой ответ модели"))?;
        let raw: Raw = serde_json::from_str(content).map_err(|e| anyhow!("модель ответила не JSON: {e}"))?;
        let action = match raw.action.as_str() {
            "invoice" => Action::Invoice,
            "pay" => Action::Pay,
            other => bail!("модель вернула непонятное действие «{other}»"),
        };
        let amount = match raw.amount {
            serde_json::Value::String(s) => s,
            serde_json::Value::Number(n) => n.to_string(),
            _ => bail!("модель не нашла сумму"),
        };
        let zats = parse_zec(&amount)?;
        let recipient = Some(raw.recipient.trim().to_string()).filter(|r| !r.is_empty() && action == Action::Pay);
        if action == Action::Pay && recipient.is_none() {
            bail!("модель не нашла получателя");
        }
        let intent = Intent { action, amount, zats, recipient, note: raw.note.trim().to_string(), source: "модель", kzt: None };
        ground(&intent, text)?;
        Ok(intent)
    }
}
