//! Локальная ИИ-модель через Ollama (http://localhost:11434). Необязательна.
//!
//! Модель работает на твоём компьютере: фраза кассира никуда не уходит.
//! Модели доверяем только извлечение полей; всё остальное проверяет Rust.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;

use crate::amount::parse_zec;
use crate::intent::{ground, Intent};

pub struct Llm {
    pub url: String,
    pub model: String,
}

const PROMPT: &str = r#"Ты разбираешь короткие команды кассира для кассы Zcash: кассир выставляет покупателю счёт. Верни ТОЛЬКО JSON:
{"amount":"<сумма в ZEC, число как в тексте>","note":"<за что>"}
Ничего не придумывай: сумма должна быть в тексте дословно."#;

#[derive(Deserialize)]
struct Raw {
    amount: serde_json::Value,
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
        let amount = match raw.amount {
            serde_json::Value::String(s) => s,
            serde_json::Value::Number(n) => n.to_string(),
            _ => bail!("модель не нашла сумму"),
        };
        let zats = parse_zec(&amount)?;
        let intent = Intent { amount, zats, note: raw.note.trim().to_string(), source: "модель", kzt: None };
        ground(&intent, text)?;
        Ok(intent)
    }
}
