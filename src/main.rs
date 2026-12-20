//! ZecKassa — приватная касса на Zcash testnet: принимает оплату по QR.
//!
//!   zeckassa serve                         касса в браузере (демо-кошелёк)
//!   zeckassa --wallet zingo serve          с настоящим кошельком testnet
//!   zeckassa ask "счёт на 1500 тг за латте"

mod address;
mod agent;
mod amount;
mod intent;
mod llm;
mod server;
mod shop;
mod store;
mod wallet;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::{Parser, Subcommand};

use agent::{Agent, Confirmed, Outcome};

#[derive(Parser)]
#[command(name = "zeckassa", version, about = "Приватная касса на Zcash testnet: принимает оплату по QR")]
struct Cli {
    /// demo — ненастоящий кошелёк для показа; zingo — настоящий testnet через zingo-cli
    #[arg(long, global = true, default_value = "demo", value_parser = ["demo", "zingo"])]
    wallet: String,
    /// Папка с данными (счета, меню, кошелёк). По умолчанию у демо и настоящего
    /// кошелька разные папки: zeckassa-demo и zeckassa-data
    #[arg(long, global = true)]
    data: Option<PathBuf>,
    /// Адрес Ollama, например http://localhost:11434 (без него — только правила)
    #[arg(long, global = true, env = "ZECKASSA_LLM_URL")]
    llm_url: Option<String>,
    #[arg(long, global = true, env = "ZECKASSA_LLM_MODEL", default_value = "qwen2.5:3b")]
    llm_model: String,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Запустить кассу в браузере
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080")]
        bind: String,
        /// Как часто сверять счета с кошельком, секунд
        #[arg(long, default_value_t = 5)]
        interval: u64,
    },
    /// Счёт фразой обычными словами: «счёт на 1500 тг за латте»
    Ask { text: Vec<String> },
    /// Кошелёк и баланс
    Status,
    /// Сверить и показать счета
    Invoices,
}

fn build(cli: &Cli) -> Result<Agent> {
    let data = cli.data.clone().unwrap_or_else(|| PathBuf::from(if cli.wallet == "zingo" { "zeckassa-data" } else { "zeckassa-demo" }));
    let store = store::Store::open(&data, &cli.wallet)?;
    let wallet: Box<dyn wallet::Wallet> = match cli.wallet.as_str() {
        "zingo" => Box::new(wallet::Zingo::from_env(&data)),
        _ => Box::new(wallet::DemoWallet::open(&data)?),
    };
    let llm = cli.llm_url.clone().map(|url| llm::Llm { url, model: cli.llm_model.clone() });
    Agent::new(store, wallet, llm)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let agent = build(&cli)?;
    match &cli.cmd {
        Cmd::Serve { bind, interval } => {
            // Сеть (mixnet Nym) иногда не отвечает с первого раза: пробуем ещё, а не падаем.
            let mut attempt = 1;
            let s = loop {
                match agent.status() {
                    Ok(s) => break s,
                    Err(e) if attempt < 5 => {
                        eprintln!("Кошелёк пока не отвечает ({e}). Повтор через {} с, попытка {} из 5", 10 * attempt, attempt + 1);
                        std::thread::sleep(std::time::Duration::from_secs(10 * attempt));
                        attempt += 1;
                    }
                    Err(e) => return Err(e.context("кошелёк не отвечает: проверь интернет и запусти кассу ещё раз")),
                }
            };
            println!("Кошелёк: {} ({}), адрес {}, баланс {} ZEC", s.wallet, s.network, s.address_short, s.balance);
            if cli.llm_url.is_some() {
                println!("Модель: {} (если не ответит — работают правила)", cli.llm_model);
            }
            tokio::runtime::Runtime::new()?.block_on(server::run(Arc::new(agent), bind, *interval))?;
        }
        Cmd::Ask { text } => {
            let text = text.join(" ");
            match agent.ask(&text)? {
                Outcome::Invoice { invoice, understood } => {
                    println!("Понял ({}): счёт на {} ZEC за «{}»", understood.source, invoice.amount, invoice.description);
                    println!("Номер: {}\nСсылка на оплату:\n{}", invoice.id, invoice.uri);
                }
                Outcome::Quote { quote, understood } => {
                    println!(
                        "Понял ({}): счёт на {} ₸ = {} ZEC по курсу 1 ZEC = {} ₸ ({})",
                        understood.source, quote.kzt, quote.amount, quote.kzt_per_zec, quote.rate_source
                    );
                    match agent.confirm(&quote.id, None)? {
                        Confirmed::Invoice { invoice } => {
                            println!("Номер: {}, действует {} с\nСсылка на оплату:\n{}", invoice.id, invoice.expires_in.unwrap_or(0), invoice.uri)
                        }
                        Confirmed::Stale { quote } => println!("Курс устарел, новая сумма {} ZEC. Повтори команду", quote.amount),
                    }
                }
            }
        }
        Cmd::Status => {
            let s = agent.status()?;
            println!("Кошелёк: {} ({})\nАдрес: {}\nБаланс: {} ZEC", s.wallet, s.network, s.address, s.balance);
            match s.view_only {
                Some(true) => println!("Ключи: только просмотр (UFVK) — касса видит оплаты, но потратить их не может"),
                Some(false) => println!("Ключи: в кошельке кассы есть ключ трат. Безопаснее кошелёк только для просмотра (README, раздел 4)"),
                None => {}
            }
        }
        Cmd::Invoices => {
            agent.poll()?;
            for i in agent.invoices()? {
                println!("{}  {:>8} ZEC  {:?}  {}", i.id, i.amount, i.status, i.description);
            }
        }
    }
    Ok(())
}
