//! Веб-сервер (axum): отдаёт страницу кассы и JSON API.
//!
//! GET  /                         страница
//! GET  /api/status               кошелёк, сеть, баланс, лимит
//! POST /api/understand {text}    что понято из фразы (без последствий) — для подсказки при вводе
//! POST /api/ask {text}           фраза → счёт или черновик перевода
//! POST /api/invoices {amount, description}  счёт в ZEC (без курса и срока)
//! GET  /api/invoices             последние счета
//! GET  /api/invoices/{id}        один счёт (касса опрашивает его каждые 2 секунды)
//! GET  /api/invoices/{id}/qr.svg?v=N  QR действующей версии (истёк — 410, версия старая — 409)
//! POST /api/invoices/{id}/quote   истёкший счёт → котировка по текущему курсу
//! POST /api/invoices/{id}/renew {quote_id}  подтвердить котировку → новая версия и новый QR
//! POST /api/invoices/{id}/cancel  отменить неоплаченный счёт
//! GET  /api/activity             лента событий и цифры за сегодня
//! GET  /c/{id}                   экран покупателя для второго монитора
//! POST /api/invoices/{id}/simulate  демо: «клиент оплатил»
//! POST /api/drafts/{id}/send     подтвердить и отправить перевод
//! GET  /api/sent                 отправленные переводы
//! GET/POST /api/contacts         контакты
//! GET/POST /api/menu             меню в тенге; POST /api/menu/{id}/delete
//! POST /api/rate/refresh         курс с CoinGecko (и так раз в 2 минуты)
//! POST /api/quote {items}        заказ из меню → котировка: сумма в ZEC по актуальному курсу
//! POST /api/checkout {quote_id}  подтвердить котировку → счёт на 5 минут (или новая котировка, если курс устарел)

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::agent::Agent;
use crate::amount::parse_zec;

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        let msg = e.to_string();
        let code = if msg.starts_with("нет счёта") {
            StatusCode::NOT_FOUND
        } else if msg.starts_with("срок счёта истёк") || msg.starts_with("по этому счёту QR") {
            StatusCode::GONE
        } else if msg.starts_with("версия QR устарела") || msg.starts_with("котировка") {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError(code, msg)
    }
}

type Ap = State<Arc<Agent>>;

/// Работа с кошельком блокирующая (zingo-cli — отдельная программа): уводим её с async-потоков.
async fn blocking<T, F>(agent: &Arc<Agent>, f: F) -> Result<Json<Value>, ApiError>
where
    T: serde::Serialize + Send + 'static,
    F: FnOnce(&Agent) -> anyhow::Result<T> + Send + 'static,
{
    let a = agent.clone();
    let v = tokio::task::spawn_blocking(move || f(&a))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(serde_json::to_value(v).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?))
}

#[derive(Deserialize)]
struct TextReq {
    text: String,
}
#[derive(Deserialize)]
struct NewInvoice {
    amount: String,
    #[serde(default)]
    description: String,
}
#[derive(Deserialize)]
struct NewProduct {
    name: String,
    kzt: u64,
}
#[derive(Deserialize)]
struct ConfirmReq {
    quote_id: String,
}
#[derive(Deserialize)]
struct QrQuery {
    v: Option<u32>,
}
#[derive(Deserialize)]
struct OrderItem {
    id: String,
    qty: u32,
}
#[derive(Deserialize)]
struct Order {
    items: Vec<OrderItem>,
}
#[derive(Deserialize)]
struct NewContact {
    name: String,
    address: String,
}

const INDEX: &str = include_str!("../web/index.html");
const CSS: &str = include_str!("../web/app.css");
const JS: &str = include_str!("../web/app.js");
/// Экран покупателя: второй монитор или планшет, повёрнутый к клиенту.
const CUSTOMER: &str = include_str!("../web/customer.html");

/// Касса слушает только этот компьютер, но в том же браузере могут быть открыты чужие
/// сайты. Пускаем запросы только к адресу кассы (защита от подмены DNS) и только
/// со страниц самой кассы: чужая страница не может выставить счёт или отправить перевод.
async fn same_site_only(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let h = req.headers();
    let get = |k: header::HeaderName| h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let host = get(header::HOST);
    let host_name = host.rsplit_once(':').map_or(host.as_str(), |(n, _)| n);
    if !matches!(host_name, "127.0.0.1" | "localhost" | "[::1]" | "") {
        return (StatusCode::FORBIDDEN, "касса открывается только по адресу 127.0.0.1").into_response();
    }
    if req.method() != axum::http::Method::GET && req.method() != axum::http::Method::HEAD {
        let origin = get(header::ORIGIN);
        let fetch_site = get(header::HeaderName::from_static("sec-fetch-site"));
        let own = origin.is_empty() || origin == format!("http://{host}");
        if !own || fetch_site == "cross-site" || fetch_site == "same-site" {
            return (StatusCode::FORBIDDEN, Json(json!({ "error": "запрос не со страницы кассы" }))).into_response();
        }
    }
    next.run(req).await
}

pub fn router(agent: Arc<Agent>) -> Router {
    Router::new()
        .route("/", get(|| async { Html(INDEX) }))
        .route("/app.css", get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], CSS) }))
        .route("/app.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], JS) }))
        .route("/api/status", get(|State(a): Ap| async move { blocking(&a, |a| a.status()).await }))
        .route(
            "/api/understand",
            post(|State(a): Ap, Json(r): Json<TextReq>| async move {
                blocking(&a, move |a| {
                    let (i, _) = a.understand(&r.text, false)?;
                    Ok(i)
                })
                .await
            }),
        )
        .route("/api/ask", post(|State(a): Ap, Json(r): Json<TextReq>| async move { blocking(&a, move |a| a.ask(&r.text)).await }))
        .route(
            "/api/invoices",
            get(|State(a): Ap| async move { blocking(&a, |a| a.invoices()).await }).post(
                |State(a): Ap, Json(r): Json<NewInvoice>| async move {
                    blocking(&a, move |a| a.create_invoice(parse_zec(&r.amount)?, &r.description)).await
                },
            ),
        )
        .route("/api/invoices/{id}", get(|State(a): Ap, Path(id): Path<String>| async move { blocking(&a, move |a| a.invoice(&id)).await }))
        .route("/api/invoices/{id}/qr.svg", get(qr))
        .route("/api/invoices/{id}/cancel", post(|State(a): Ap, Path(id): Path<String>| async move { blocking(&a, move |a| a.cancel_invoice(&id)).await }))
        .route("/api/activity", get(|State(a): Ap| async move { blocking(&a, |a| a.activity()).await }))
        .route("/c/{id}", get(|| async { Html(CUSTOMER) }))
        .route(
            "/api/invoices/{id}/simulate",
            post(|State(a): Ap, Path(id): Path<String>| async move {
                if a.wallet_kind() != "demo" {
                    return Err(ApiError(StatusCode::FORBIDDEN, "имитация оплаты есть только в демо-режиме".into()));
                }
                blocking(&a, move |a| a.simulate_pay(&id)).await
            }),
        )
        .route("/api/drafts/{id}/send", post(|State(a): Ap, Path(id): Path<String>| async move { blocking(&a, move |a| a.send_draft(&id)).await }))
        .route("/api/sent", get(|State(a): Ap| async move { blocking(&a, |a| a.sent()).await }))
        .route(
            "/api/sent/{key}/forget",
            post(|State(a): Ap, Path(key): Path<usize>| async move { blocking(&a, move |a| a.forget_unknown(key)).await }),
        )
        .route(
            "/api/contacts",
            get(|State(a): Ap| async move {
                blocking(&a, |a| {
                    Ok(a.contacts()?
                        .into_iter()
                        .map(|(name, addr)| json!({ "name": name, "short": crate::address::short(&addr), "address": addr }))
                        .collect::<Vec<_>>())
                })
                .await
            })
            .post(|State(a): Ap, Json(r): Json<NewContact>| async move {
                blocking(&a, move |a| {
                    a.add_contact(&r.name, &r.address)?;
                    Ok(json!({ "ok": true }))
                })
                .await
            }),
        )
        .route(
            "/api/menu",
            get(|State(a): Ap| async move { blocking(&a, |a| a.menu()).await })
                .post(|State(a): Ap, Json(r): Json<NewProduct>| async move { blocking(&a, move |a| a.add_product(&r.name, r.kzt)).await }),
        )
        .route("/api/menu/{id}/delete", post(|State(a): Ap, Path(id): Path<String>| async move { blocking(&a, move |a| a.remove_product(&id)).await }))
        .route("/api/rate/refresh", post(|State(a): Ap| async move { blocking(&a, |a| a.refresh_rate()).await }))
        .route(
            "/api/quote",
            post(|State(a): Ap, Json(r): Json<Order>| async move {
                blocking(&a, move |a| a.quote_order(&r.items.into_iter().map(|i| (i.id, i.qty)).collect::<Vec<_>>())).await
            }),
        )
        .route("/api/checkout", post(|State(a): Ap, Json(r): Json<ConfirmReq>| async move { blocking(&a, move |a| a.confirm(&r.quote_id, None)).await }))
        .route("/api/invoices/{id}/quote", post(|State(a): Ap, Path(id): Path<String>| async move { blocking(&a, move |a| a.requote(&id)).await }))
        .route(
            "/api/invoices/{id}/renew",
            post(|State(a): Ap, Path(id): Path<String>, Json(r): Json<ConfirmReq>| async move {
                blocking(&a, move |a| a.confirm(&r.quote_id, Some(&id))).await
            }),
        )
        .layer(axum::middleware::from_fn(same_site_only))
        .with_state(agent)
}

/// QR рисуется из той же версии счёта, что и сумма на экране. Кэшировать нельзя:
/// у истёкшего счёта QR пропадает, у новой версии он другой.
async fn qr(State(a): Ap, Path(id): Path<String>, Query(q): Query<QrQuery>) -> Result<Response, ApiError> {
    let a2 = a.clone();
    let uri = tokio::task::spawn_blocking(move || a2.qr_uri(&id, q.v))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    let code = qrcode::QrCode::with_error_correction_level(uri.as_bytes(), qrcode::EcLevel::M)
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let svg = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(320, 320)
        .quiet_zone(true)
        .dark_color(qrcode::render::svg::Color("#08090a"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();
    Ok(([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "no-store")], svg).into_response())
}

/// Как часто касса сама обновляет курс, секунд.
const RATE_EVERY: u64 = 120;

/// Запуск: фоновая сверка счетов каждые `interval` секунд + HTTP-сервер.
pub async fn run(agent: Arc<Agent>, bind: &str, interval: u64) -> anyhow::Result<()> {
    let watcher = agent.clone();
    tokio::spawn(async move {
        loop {
            let a = watcher.clone();
            match tokio::task::spawn_blocking(move || a.poll()).await {
                Ok(Ok(newly)) => {
                    for id in newly {
                        println!("  оплачен счёт {id}");
                    }
                }
                Ok(Err(e)) => eprintln!("  сверка не удалась: {e}"),
                Err(e) => eprintln!("  сверка упала: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(interval.max(1))).await;
        }
    });
    // Курс ZEC → ₸: при запуске и затем каждые 2 минуты. Если CoinGecko
    // недоступен, касса работает по последнему сохранённому курсу.
    let rater = agent.clone();
    tokio::spawn(async move {
        loop {
            let a = rater.clone();
            match tokio::task::spawn_blocking(move || a.refresh_rate()).await {
                Ok(Ok(r)) => println!("  курс: 1 ZEC = {} ₸ ({})", r.kzt_per_zec, r.source),
                Ok(Err(e)) => eprintln!("  курс не обновлён, оставляю прежний: {e}"),
                Err(e) => eprintln!("  обновление курса упало: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(RATE_EVERY)).await;
        }
    });
    let listener = tokio::net::TcpListener::bind(bind).await?;
    println!("Касса открыта: http://{bind}");
    axum::serve(listener, router(agent)).await?;
    Ok(())
}
