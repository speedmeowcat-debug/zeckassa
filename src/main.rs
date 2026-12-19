//! ZecKassa — приватная касса и платёжный агент на Zcash testnet.
//!
//!   zeckassa serve                         касса в браузере (демо-кошелёк)
//!   zeckassa --wallet zingo serve          с настоящим кошельком testnet
//!   zeckassa ask "выстави счёт на 0.05 за латте"
//!   zeckassa ask "скинь 0.1 Айдару за обед" --yes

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

use agent::{Agent, Confirmed, Outcome, Policy};

#[derive(Parser)]
#[command(name = "zeckassa", version, about = "Приватная касса и платёжный агент на Zcash testnet")]
struct Cli {
    /// demo — ненастоящий кошелёк для показа; zingo — настоящий testnet через zingo-cli
    #[arg(long, global = true, default_value = "demo", value_parser = ["demo", "zingo"])]
    wallet: String,
    /// Папка с данными (счета, контакты, кошелёк). По умолчанию у демо и настоящего
    /// кошелька разные папки: zeckassa-demo и zeckassa-data
    #[arg(long, global = true)]
    data: Option<PathBuf>,
    /// Лимит на один перевод, ZEC
    #[arg(long, global = true, default_value = "0.5")]
    max: String,
    /// Разрешить переводы на открытые (transparent) адреса
    #[arg(long, global = true)]
    allow_transparent: bool,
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
    /// Фраза обычными словами: счёт или перевод
    Ask {
        text: Vec<String>,
        /// Сразу отправить перевод, если все проверки прошли
        #[arg(long)]
        yes: bool,
    },
    /// Кошелёк и баланс
    Status,
    /// Сверить и показать счета
    Invoices,
    /// Контакты: список или добавление
    Contacts {
        #[command(subcommand)]
        cmd: Option<ContactCmd>,
    },
}

#[derive(Subcommand)]
enum ContactCmd {
    Add { name: String, address: String },
}

fn build(cli: &Cli) -> Result<Agent> {
    let data = cli.data.clone().unwrap_or_else(|| PathBuf::from(if cli.wallet == "zingo" { "zeckassa-data" } else { "zeckassa-demo" }));
    let store = store::Store::open(&data, &cli.wallet)?;
    let wallet: Box<dyn wallet::Wallet> = match cli.wallet.as_str() {
        "zingo" => Box::new(wallet::Zingo::from_env(&data)),
        _ => Box::new(wallet::DemoWallet::open(&data)?),
    };
    let policy = Policy { max_zats: amount::parse_zec(&cli.max)?, allow_transparent: cli.allow_transparent };
    let llm = cli.llm_url.clone().map(|url| llm::Llm { url, model: cli.llm_model.clone() });
    Agent::new(store, wallet, policy, llm)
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
        Cmd::Ask { text, yes } => {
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
                Outcome::Pay { draft, understood } => {
                    println!("Понял ({}): перевод {} ZEC → {} ({})", understood.source, draft.amount, draft.to_label, draft.to_short);
                    if !draft.memo.is_empty() {
                        println!("Заметка: {}", draft.memo);
                    }
                    for c in &draft.checks {
                        println!("  {} {}", if c.ok { "✓" } else { "✗" }, c.label);
                    }
                    if draft.blocked {
                        println!("Не отправлено: проверки не прошли.");
                    } else if *yes {
                        let s = agent.send_draft(&draft.id)?;
                        println!("Отправлено. txid {}", s.txid);
                        if let Some(link) = s.explorer {
                            println!("{link}");
                        }
                    } else {
                        println!("Это черновик. Чтобы отправить, повтори с --yes");
                    }
                }
            }
        }
        Cmd::Status => {
            let s = agent.status()?;
            println!("Кошелёк: {} ({})\nАдрес: {}\nБаланс: {} ZEC\nЛимит: {} ZEC", s.wallet, s.network, s.address, s.balance, s.max);
        }
        Cmd::Invoices => {
            agent.poll()?;
            for i in agent.invoices()? {
                println!("{}  {:>8} ZEC  {:?}  {}", i.id, i.amount, i.status, i.description);
            }
        }
        Cmd::Contacts { cmd } => {
            if let Some(ContactCmd::Add { name, address }) = cmd {
                agent.add_contact(name, address)?;
                println!("Добавлен: {name}");
            }
            for (n, a) in agent.contacts()? {
                println!("{n}: {}", address::short(&a));
            }
        }
    }
    Ok(())
}
