//! Кошелёк. Два варианта с одинаковым интерфейсом:
//! * `Zingo` — настоящий лёгкий кошелёк testnet через программу zingo-cli;
//! * `DemoWallet` — ненастоящий, хранит баланс в файле. Для показа без интернета и монет.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::address::demo_address;
use crate::amount::ZAT_PER_ZEC;

/// Входящий перевод с заметкой (memo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incoming {
    pub txid: String,
    pub zats: u64,
    pub memo: String,
    /// Уже в блоке (а не только в mempool).
    pub confirmed: bool,
}

/// Стандартная комиссия ZIP-317 для простого перевода: 0.0001 ZEC.
pub const FEE: u64 = 10_000;

pub trait Wallet: Send {
    /// "demo" или "zingo".
    fn kind(&self) -> &'static str;
    /// Адрес, на который принимаем деньги.
    fn address(&mut self) -> Result<String>;
    /// Подтверждённый скрытый баланс в затошах.
    fn balance(&mut self) -> Result<u64>;
    /// Отправляет один скрытый перевод. Возвращает txid.
    fn send(&mut self, to: &str, zats: u64, memo: &str) -> Result<String>;
    /// Входящие переводы с заметками.
    fn incoming(&mut self) -> Result<Vec<Incoming>>;
    /// Только демо: «клиент оплатил» — кладёт входящий перевод в кошелёк.
    fn simulate_incoming(&mut self, _zats: u64, _memo: &str) -> Result<String> {
        bail!("имитация оплаты есть только в демо-кошельке")
    }
}

// ------------------------------------------------------------------ demo

#[derive(Serialize, Deserialize)]
struct Ledger {
    address: String,
    balance: u64,
    incoming: Vec<Incoming>,
}

pub struct DemoWallet {
    path: PathBuf,
}

impl DemoWallet {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let w = DemoWallet { path: dir.join("demo-wallet.json") };
        if !w.path.exists() {
            w.save(&Ledger { address: demo_address(1), balance: 2 * ZAT_PER_ZEC, incoming: vec![] })?;
        }
        Ok(w)
    }
    fn load(&self) -> Result<Ledger> {
        let s = std::fs::read_to_string(&self.path).with_context(|| format!("не читается {}", self.path.display()))?;
        Ok(serde_json::from_str(&s)?)
    }
    fn save(&self, l: &Ledger) -> Result<()> {
        crate::store::write_atomic(&self.path, &serde_json::to_vec_pretty(l)?)
    }
}

fn fake_txid() -> String {
    use rand::Rng;
    let mut r = rand::thread_rng();
    (0..32).map(|_| format!("{:02x}", r.gen::<u8>())).collect()
}

impl Wallet for DemoWallet {
    fn kind(&self) -> &'static str {
        "demo"
    }
    fn address(&mut self) -> Result<String> {
        Ok(self.load()?.address)
    }
    fn balance(&mut self) -> Result<u64> {
        Ok(self.load()?.balance)
    }
    fn send(&mut self, _to: &str, zats: u64, _memo: &str) -> Result<String> {
        let mut l = self.load()?;
        let need = zats + FEE;
        if l.balance < need {
            bail!("не хватает денег: на счету {}, нужно {}", crate::amount::fmt_zec(l.balance), crate::amount::fmt_zec(need));
        }
        l.balance -= need;
        self.save(&l)?;
        Ok(fake_txid())
    }
    fn incoming(&mut self) -> Result<Vec<Incoming>> {
        Ok(self.load()?.incoming)
    }
    fn simulate_incoming(&mut self, zats: u64, memo: &str) -> Result<String> {
        let mut l = self.load()?;
        let txid = fake_txid();
        l.balance += zats;
        l.incoming.push(Incoming { txid: txid.clone(), zats, memo: memo.to_string(), confirmed: true });
        self.save(&l)?;
        Ok(txid)
    }
}

// ------------------------------------------------------------------ zingo-cli

/// Настоящий кошелёк testnet. Держит один запущенный `zingo-cli` в интерактивном режиме
/// и шлёт ему команды в stdin. Так подключение к сети (через mixnet Nym) и синхронизация
/// происходят один раз при старте, а каждая команда отвечает за секунды.
pub struct Zingo {
    pub bin: String,
    pub data_dir: PathBuf,
    pub server: String,
    /// Адрес кассы не меняется: спрашиваем zingo-cli один раз.
    pub addr: Option<String>,
    /// Баланс на 30 секунд.
    pub bal: Option<(Instant, u64)>,
    sess: Option<Session>,
    last_sync: Option<Instant>,
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let _ = self.stdin.flush();
        for _ in 0..50 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
    }
}

/// Первая команда ждёт подключения к сети и синхронизации, поэтому дольше.
const FIRST_TIMEOUT: Duration = Duration::from_secs(600);
const CMD_TIMEOUT: Duration = Duration::from_secs(180);

impl Zingo {
    /// Настройки из переменных окружения: ZINGO_CLI, ZINGO_DATA_DIR, ZINGO_SERVER.
    pub fn from_env(default_dir: &Path) -> Self {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Zingo {
            bin: env("ZINGO_CLI").unwrap_or_else(|| "zingo-cli".into()),
            data_dir: env("ZINGO_DATA_DIR").map(PathBuf::from).unwrap_or_else(|| default_dir.join("zingo")),
            server: env("ZINGO_SERVER").unwrap_or_else(|| "https://testnet.zec.rocks:443".into()),
            addr: None,
            bal: None,
            sess: None,
            last_sync: None,
        }
    }

    fn start(&self) -> Result<Session> {
        let mut child = Command::new(&self.bin)
            .args(["--chain", "testnet", "--data-dir"])
            .arg(&self.data_dir)
            .args(["--server", &self.server])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("не запускается {} — установи zingo-cli и укажи путь в ZINGO_CLI", self.bin))?;
        let (tx, rx) = channel();
        let out = child.stdout.take().expect("stdout");
        let err = child.stderr.take().expect("stderr");
        for r in [Box::new(out) as Box<dyn Read + Send>, Box::new(err)] {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(r).lines().map_while(|l| l.ok()) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        let stdin = child.stdin.take().expect("stdin");
        Ok(Session { child, stdin, rx })
    }

    /// Отправляет команду и ждёт её ответ: первый целый блок `[...]` или `{...}`.
    /// Служебные строки и отчёт фоновой синхронизации («Sync result: {...}») пропускаются.
    fn cmd(&mut self, line: &str) -> Result<String> {
        // Подключение через Nym иногда срывается на старте: пробуем ещё раз.
        let mut tries = 0;
        loop {
            let fresh = self.sess.is_none();
            match self.cmd_once(line) {
                Err(e) if fresh && self.sess.is_none() && tries < 3 => {
                    tries += 1;
                    eprintln!("zingo-cli не подключился ({e}), попытка {}", tries + 1);
                    std::thread::sleep(Duration::from_secs(5));
                }
                r => return r,
            }
        }
    }

    fn cmd_once(&mut self, line: &str) -> Result<String> {
        let first = self.sess.is_none();
        if self.sess.as_mut().is_some_and(|s| matches!(s.child.try_wait(), Ok(Some(_)))) {
            self.sess = None;
        }
        if self.sess.is_none() {
            self.sess = Some(self.start()?);
        }
        let s = self.sess.as_mut().expect("session");
        while s.rx.try_recv().is_ok() {}
        writeln!(s.stdin, "{line}").and_then(|_| s.stdin.flush()).context("zingo-cli закрылся")?;
        let deadline = Instant::now() + if first { FIRST_TIMEOUT } else { CMD_TIMEOUT };
        let mut reply = Reply::default();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match s.rx.recv_timeout(left) {
                Ok(l) => match reply.feed(&l) {
                    Feed::More => {}
                    // Отчёт синхронизации может прийти без своей строки «Sync result:», а ответ
                    // на JSON-команду обязан разбираться как JSON. Чужие блоки пропускаем.
                    Feed::Done(text) if text.contains("sync start height") || (line != "balance" && first_json(&text).is_err()) => {
                        reply = Reply::default();
                    }
                    Feed::Done(text) => return Ok(text),
                    Feed::Error(e) => bail!("zingo-cli {line}: {e}"),
                },
                Err(RecvTimeoutError::Timeout) => bail!("zingo-cli не ответил на «{line}» вовремя"),
                Err(RecvTimeoutError::Disconnected) => {
                    self.sess = None;
                    bail!("zingo-cli завершился: {}", reply.noise.join(" | "));
                }
            }
        }
    }

    /// Просит кошелёк догнать новые блоки (не чаще раза в 20 секунд). Ответа не ждём.
    fn nudge_sync(&mut self) {
        if self.last_sync.is_some_and(|t| t.elapsed() < Duration::from_secs(20)) {
            return;
        }
        if let Some(s) = self.sess.as_mut() {
            let _ = writeln!(s.stdin, "sync run").and_then(|_| s.stdin.flush());
            self.last_sync = Some(Instant::now());
        }
    }
}

#[derive(Default)]
struct Reply {
    buf: Vec<String>,
    depth: i32,
    in_sync_report: bool,
    noise: Vec<String>,
}

enum Feed {
    More,
    Done(String),
    Error(String),
}

impl Reply {
    fn feed(&mut self, line: &str) -> Feed {
        let t = line.trim();
        if self.in_sync_report {
            if t == "}" {
                self.in_sync_report = false;
            }
            return Feed::More;
        }
        if is_sync_report_line(t) {
            return Feed::More;
        }
        if self.buf.is_empty() {
            if t.starts_with("Sync result") {
                self.in_sync_report = true;
                return Feed::More;
            }
            if !(t.starts_with('[') || t.starts_with('{')) {
                if t.to_lowercase().starts_with("error") {
                    return Feed::Error(t.to_string());
                }
                if !t.is_empty() {
                    self.noise.push(t.to_string());
                }
                return Feed::More;
            }
        }
        self.buf.push(line.to_string());
        self.depth += bracket_delta(line);
        if self.depth <= 0 {
            Feed::Done(self.buf.join("\n"))
        } else {
            Feed::More
        }
    }
}

/// Интерактивный zingo-cli делит строку как shell: заворачиваем аргумент в одинарные кавычки.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Строки отчёта синхронизации: «sync start height: 1», «blocks scanned: 5» и т. п.
fn is_sync_report_line(t: &str) -> bool {
    t.split_once(':').is_some_and(|(k, _)| {
        !k.contains('"')
            && ["sync start height", "sync end height", "blocks scanned", "outputs scanned", "percentage total outputs scanned"]
                .iter()
                .any(|w| k.trim().ends_with(w))
    })
}

/// Сколько скобок открыто минус закрыто, не считая скобок внутри строк в кавычках.
fn bracket_delta(line: &str) -> i32 {
    let (mut d, mut in_str, mut esc) = (0, false, false);
    for c in line.chars() {
        if in_str {
            match c {
                _ if esc => esc = false,
                '\\' => esc = true,
                '"' => in_str = false,
                _ => {}
            }
        } else {
            match c {
                '"' => in_str = true,
                '{' | '[' => d += 1,
                '}' | ']' => d -= 1,
                _ => {}
            }
        }
    }
    d
}

/// zingo-cli печатает JSON, иногда после служебных строк: берём первое JSON-значение.
pub fn first_json(s: &str) -> Result<serde_json::Value> {
    let start = s.find(['{', '[']).ok_or_else(|| anyhow!("в ответе zingo-cli нет JSON: {s}"))?;
    serde_json::Deserializer::from_str(&s[start..])
        .into_iter::<serde_json::Value>()
        .next()
        .ok_or_else(|| anyhow!("пустой JSON"))?
        .map_err(|e| anyhow!("кривой JSON от zingo-cli: {e}"))
}

/// Из ответа `messages` берём только полученные переводы.
pub fn parse_incoming(v: &serde_json::Value) -> Vec<Incoming> {
    v["value_transfers"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|t| t["kind"].as_str().is_some_and(|k| k.eq_ignore_ascii_case("received")))
                .map(|t| Incoming {
                    txid: t["txid"].as_str().unwrap_or_default().to_string(),
                    zats: t["value"].as_u64().unwrap_or(0),
                    memo: t["memos"]
                        .as_array()
                        .map(|m| m.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" "))
                        .unwrap_or_default(),
                    confirmed: t["status"].as_str().is_some_and(|s| s.to_lowercase().starts_with("confirmed")),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Складывает confirmed_orchard/sapling строки из текста `balance`.
pub fn parse_balance(text: &str) -> u64 {
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.trim().split_once(':')?;
            ["confirmed_orchard", "confirmed_sapling", "confirmed_ironwood"]
                .iter()
                .any(|p| k.trim().starts_with(p))
                .then(|| v.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse::<u64>().ok())?
        })
        .sum()
}

impl Wallet for Zingo {
    fn kind(&self) -> &'static str {
        "zingo"
    }
    fn address(&mut self) -> Result<String> {
        if let Some(a) = &self.addr {
            return Ok(a.clone());
        }
        let v = first_json(&self.cmd("addresses")?)?;
        let a = v
            .as_array()
            .and_then(|a| a.iter().find_map(|x| x["encoded_address"].as_str()))
            .map(str::to_string)
            .ok_or_else(|| anyhow!("zingo-cli не вернул адрес: {v}"))?;
        self.addr = Some(a.clone());
        Ok(a)
    }
    fn balance(&mut self) -> Result<u64> {
        if let Some((t, b)) = self.bal {
            if t.elapsed().as_secs() < 30 {
                return Ok(b);
            }
        }
        let b = parse_balance(&self.cmd("balance")?);
        self.bal = Some((Instant::now(), b));
        Ok(b)
    }
    fn send(&mut self, to: &str, zats: u64, memo: &str) -> Result<String> {
        let mut p = serde_json::json!({ "address": to, "amount": zats });
        if !memo.is_empty() {
            p["memo"] = memo.into();
        }
        let arg = serde_json::to_string(&[p])?;
        self.bal = None;
        let v = first_json(&self.cmd(&format!("quicksend {}", shell_quote(&arg)))?)?;
        v["txids"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|t| t.as_str())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("quicksend не вернул txid: {v}"))
    }
    fn incoming(&mut self) -> Result<Vec<Incoming>> {
        // Синхронизацию просим после ответа: её отчёт придёт в паузе между сверками,
        // а не посреди ответа на `messages`.
        let v = first_json(&self.cmd("messages")?);
        self.nudge_sync();
        Ok(parse_incoming(&v?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_wallet_pays_and_receives() {
        let dir = std::env::temp_dir().join(format!("zeckassa-w-{}", fake_txid()));
        let mut w = DemoWallet::open(&dir).unwrap();
        assert_eq!(w.balance().unwrap(), 2 * ZAT_PER_ZEC);
        w.send("x", ZAT_PER_ZEC / 2, "").unwrap();
        assert_eq!(w.balance().unwrap(), 2 * ZAT_PER_ZEC - ZAT_PER_ZEC / 2 - FEE);
        assert!(w.send("x", 10 * ZAT_PER_ZEC, "").is_err());
        w.simulate_incoming(5_000_000, "INV:abc латте").unwrap();
        assert_eq!(w.incoming().unwrap()[0].memo, "INV:abc латте");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parses_zingo_output() {
        let out = r#"banner line
{"value_transfers":[
 {"txid":"aa","status":"Confirmed","kind":"received","value":5000000,"memos":["INV:abc латте"]},
 {"txid":"bb","status":"Mempool","kind":"received","value":7,"memos":[]},
 {"txid":"cc","status":"Confirmed","kind":"sent","value":9,"memos":["x"]}]}"#;
        let inc = parse_incoming(&first_json(out).unwrap());
        assert_eq!(inc.len(), 2);
        assert!(inc[0].confirmed && !inc[1].confirmed);
        assert_eq!(inc[0].memo, "INV:abc латте");

        let bal = "[\n confirmed_orchard_balance: 2_500_000\n unconfirmed_orchard_balance: 5\n confirmed_sapling_balance: 1_000\n confirmed_transparent_balance: 99\n]";
        assert_eq!(parse_balance(bal), 2_501_000);
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn reply_skips_noise_and_sync_report() {
        let mut r = Reply::default();
        let lines = [
            "Launching sync task...",
            "Sync result:",
            "{",
            "    sync start height: 1",
            "}",
            "{",
            "  \"value_transfers\": [ {\"memos\": [\"INV:a }]\"]} ]",
            "}",
        ];
        let mut out = None;
        for l in lines {
            if let Feed::Done(t) = r.feed(l) {
                out = Some(t);
                break;
            }
        }
        let v = first_json(&out.unwrap()).unwrap();
        assert_eq!(v["value_transfers"][0]["memos"][0], "INV:a }]");
        assert!(matches!(Reply::default().feed("Error: insufficient funds"), Feed::Error(_)));
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }
}
