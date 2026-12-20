//! Кошелёк кассы: адрес, баланс и входящие оплаты. Касса только принимает деньги,
//! отправки в ней нет. Два варианта с одинаковым интерфейсом:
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

/// Кошелёк сам ответил ошибкой на команду: он её не выполнил.
#[derive(Debug)]
pub struct WalletRefused(pub String);
impl std::fmt::Display for WalletRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for WalletRefused {}

pub trait Wallet: Send {
    /// "demo" или "zingo".
    fn kind(&self) -> &'static str;
    /// Адрес, на который принимаем деньги.
    fn address(&mut self) -> Result<String>;
    /// Подтверждённый скрытый баланс в затошах.
    fn balance(&mut self) -> Result<u64>;
    /// Входящие переводы с заметками.
    fn incoming(&mut self) -> Result<Vec<Incoming>>;
    /// Есть ли у кошелька ключ трат. Касса работает и без него: для приёма оплаты
    /// достаточно ключа просмотра (UFVK). None — не знаем (демо-кошелёк без ключей).
    fn can_spend(&mut self) -> Result<Option<bool>> {
        Ok(None)
    }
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
    spend: Option<bool>,
    sess: Option<Session>,
    last_sync: Option<Instant>,
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    /// Строки zingo-cli: true — из stdout (ответы команд), false — из stderr
    /// (отчёты синхронизации, ошибки команд, служебные сообщения).
    rx: Receiver<(bool, String)>,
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
const CMD_TIMEOUT: Duration = if cfg!(test) { Duration::from_secs(5) } else { Duration::from_secs(180) };
/// Пауза перед новым запуском zingo-cli, если сеть не ответила.
const RETRY_PAUSE: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(5) };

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
            spend: None,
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
        for (is_out, r) in [(true, Box::new(out) as Box<dyn Read + Send>), (false, Box::new(err))] {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(r).lines().map_while(|l| l.ok()) {
                    if tx.send((is_out, line)).is_err() {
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
        // Подключение через Nym иногда срывается на старте. Тогда закрываем этот zingo-cli
        // и запускаем заново: все команды кассы только читают кошелёк, повтор безопасен.
        let mut tries = 0;
        loop {
            let fresh = self.sess.is_none();
            match self.cmd_once(line) {
                Err(e) if fresh && tries < 3 => {
                    tries += 1;
                    self.sess = None;
                    eprintln!("  zingo-cli не подключился ({e}), попытка {} из 4", tries + 1);
                    std::thread::sleep(RETRY_PAUSE * tries);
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
        while let Ok((_, l)) = s.rx.try_recv() {
            log_stderr(&l);
        }
        writeln!(s.stdin, "{line}").and_then(|_| s.stdin.flush()).context("zingo-cli закрылся")?;
        self.read_reply(line, if first { FIRST_TIMEOUT } else { CMD_TIMEOUT })
    }

    /// Ждёт ответ на уже отправленную команду.
    fn read_reply(&mut self, line: &str, timeout: Duration) -> Result<String> {
        let s = self.sess.as_mut().ok_or_else(|| anyhow!("zingo-cli закрылся"))?;
        let deadline = Instant::now() + timeout;
        let mut reply = Reply::default();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match s.rx.recv_timeout(left) {
                // stderr: отчёт синхронизации и прочее — мимо ответа; ошибка команды — ответ
                Ok((false, l)) => {
                    if reply.buf.is_empty() && is_command_error(&l) {
                        return Err(anyhow::Error::new(WalletRefused(format!("zingo-cli {}: {}", line.split_whitespace().next().unwrap_or(""), l.trim()))));
                    }
                    log_stderr(&l);
                    reply.noise.push(l);
                }
                Ok((true, l)) => match reply.feed(&l) {
                    Feed::More => {}
                    // ответ на JSON-команду обязан разбираться как JSON; чужие блоки пропускаем
                    Feed::Done(text) if line != "balance" && first_json(&text).is_err() => {
                        reply = Reply::default();
                    }
                    Feed::Done(text) => return Ok(text),
                    Feed::Error(e) => return Err(anyhow::Error::new(WalletRefused(format!("zingo-cli {line}: {e}")))),
                },
                Err(RecvTimeoutError::Timeout) => {
                    // Ответ потерян: этот zingo-cli больше не в такт с кассой, запускаем новый.
                    self.sess = None;
                    bail!("zingo-cli не ответил на «{}» вовремя", line.split_whitespace().next().unwrap_or(""))
                }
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

/// Ошибка выполнения команды (zingo-cli пишет её в stderr), а не фоновое сообщение.
fn is_command_error(l: &str) -> bool {
    let t = l.trim().to_lowercase();
    t.starts_with("error") && !t.starts_with("error: save failed") && !t.starts_with("error awaiting sync")
}

/// Ошибки синхронизации и сети показываем в журнале кассы, остальное молча.
fn log_stderr(l: &str) {
    let t = l.trim().to_lowercase();
    if t.starts_with("sync error") || t.starts_with("error") {
        eprintln!("  zingo-cli: {}", l.trim());
    }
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
/// Ответ `wallet_kind`: кошелёк из ключа просмотра (UFVK) тратить не может.
pub fn parse_can_spend(v: &serde_json::Value) -> bool {
    !v["kind"].as_str().unwrap_or_default().to_lowercase().contains("viewing key")
}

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
    fn can_spend(&mut self) -> Result<Option<bool>> {
        if self.spend.is_none() {
            self.spend = Some(parse_can_spend(&first_json(&self.cmd("wallet_kind")?)?));
        }
        Ok(self.spend)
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
    fn demo_wallet_receives() {
        let dir = std::env::temp_dir().join(format!("zeckassa-w-{}", fake_txid()));
        let mut w = DemoWallet::open(&dir).unwrap();
        assert_eq!(w.balance().unwrap(), 2 * ZAT_PER_ZEC);
        w.simulate_incoming(5_000_000, "INV:abc латте").unwrap();
        assert_eq!(w.balance().unwrap(), 2 * ZAT_PER_ZEC + 5_000_000);
        assert_eq!(w.incoming().unwrap()[0].memo, "INV:abc латте");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tells_view_only_wallet() {
        let kind = |k: &str| serde_json::json!({ "kind": k });
        assert!(!parse_can_spend(&kind("Loaded from unified full viewing key")));
        assert!(parse_can_spend(&kind("Loaded from mnemonic (seed or phrase)")));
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
    }

    /// Поддельный zingo-cli на sh. Ведёт себя как настоящий в плохой день:
    /// первый запуск — сеть не отвечает; отчёт синхронизации (в stderr) печатается
    /// посреди ответа.
    fn fake_zingo(dir: &Path) -> Zingo {
        std::fs::create_dir_all(dir).unwrap();
        let script = dir.join("fake-zingo.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
D="$(dirname "$0")"
n=$(cat "$D/starts" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "$D/starts"
if [ "$n" = 1 ]; then
  echo "Error: mixnet bootstrap failed: connection timed out" >&2
  while read -r line; do :; done
  exit 0
fi
echo "Launching sync task..."
while read -r line; do
  case "$line" in
    addresses*)
      echo '['
      echo '  {'
      printf '{
  "scan_ranges": [
    {
      "priority": "Scanned"
    }
  ],
  "sync_start_height": 1
}
' >&2
      sleep 0.1
      echo '    "encoded_address": "utest1fake"'
      echo '  }'
      echo ']' ;;
    wallet_kind*) printf '{\n  "kind": "Loaded from unified full viewing key",\n  "sapling": true\n}\n' ;;
    messages*) printf '{
  "value_transfers": [
    {"txid": "t1", "kind": "received", "value": 5, "memos": ["INV:abc"], "status": "Confirmed"}
  ]
}
' ;;
    quit*) exit 0 ;;
  esac
done
"#,
        )
        .unwrap();
        Command::new("chmod").arg("+x").arg(&script).status().unwrap();
        let mut z = Zingo::from_env(dir);
        z.bin = script.to_string_lossy().into_owned();
        z
    }

    #[test]
    fn zingo_survives_bad_network_and_sync_noise() {
        let dir = std::env::temp_dir().join(format!("zeckassa-z-{}", crate::store::new_id()));
        let mut z = fake_zingo(&dir);
        // первый запуск сорвался — касса сама перезапустила zingo-cli
        assert_eq!(z.address().unwrap(), "utest1fake");
        assert_eq!(std::fs::read_to_string(dir.join("starts")).unwrap().trim(), "2");
        // отчёт синхронизации посреди ответа больше не ломает разбор
        z.addr = None;
        assert_eq!(z.address().unwrap(), "utest1fake");
        let inc = z.incoming().unwrap();
        assert_eq!((inc[0].txid.as_str(), inc[0].memo.as_str()), ("t1", "INV:abc"));
        // кошелёк из ключа просмотра: касса видит оплаты, но тратить не может
        assert_eq!(z.can_spend().unwrap(), Some(false));
        let _ = std::fs::remove_dir_all(dir);
    }
}
