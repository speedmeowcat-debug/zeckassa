# ZecKassa

Касса для кафе, которая принимает оплату в Zcash. Цены в тенге, счёт в ZEC, переводы скрытые (shielded).
Категория: **Payments, Finance & Commerce**. Zcash Build Weekend, Казахстан, 19–20 декабря 2026.
Лицензия: **MIT** (файл [`LICENSE`](LICENSE)). Сеть: **Zcash testnet** (TAZ, без реальной стоимости).

## English summary

**ZecKassa** is a private point-of-sale for small cafés that accepts Zcash. Entry option: **I. Payments, Finance & Commerce**. Network: **Zcash testnet**.

- The cashier picks menu items priced in KZT (or types a phrase such as "invoice 1500 tenge for a latte" in Russian, English or Kazakh). The app converts KZT → ZEC at the live CoinGecko rate, refreshed automatically every 2 minutes; every ZEC amount in the UI also shows its approximate value in tenge.
- It shows a **ZIP-321** payment link and QR code with an encrypted memo `INV:<id>`, plus a customer-facing screen at `/c/<id>`.
- Two-step checkout: the server checks the live ZEC/KZT rate, the cashier confirms the exact ZEC amount, and only then a QR is issued, fixed for 5 minutes. An expired QR is hidden and the invoice is re-quoted as a new version; late payments to an old QR are still matched, never double-counted.
- A background job reads the shop wallet's incoming shielded transfers via **`zingo-cli`** (zingolib v9, lightwalletd `testnet.zec.rocks`, Nym mixnet), matches the memo tag, compares amounts and marks the invoice *partial* / *paid*, with a separate "waiting for block" flag until the transfer is mined.
- Outgoing payments ("send 0.1 to Aidar") become a draft with five visible safety checks (testnet address, shielded only, per-transfer limit, sufficient balance incl. fee, amount and recipient literally present in the phrase — an optional local LLM cannot inject an address or amount). Nothing is sent without an explicit click.
- Verified on real testnet on 18 Dec 2026: two invoices paid from a separate wallet and detected automatically (txids in section 6).
- Privacy: amounts, addresses and memos travel in shielded transactions; menu, rates and sales history are stored only locally in `zeckassa-data/`. Transparent addresses are refused by default.
- Run: `cargo test` (34 tests), `cargo run -- serve` (demo wallet, no coins needed), or `ZINGO_CLI=/path/to/zingolib-cli cargo run -- --wallet zingo serve` for real testnet.
- Browser demo (no real money, simulated wallet): https://zecagent-kassa-demo.vercel.app — the real testnet version runs locally.
- AI assistants (Claude and Codex) helped write the code; see section 7.

## 1. Team

- Name: Кадылбеков Сабыржан — Role: разработка и демо
- Name: Тлеген Саян — Role: разработка и демо
- Name: Темирбек Аян — Role: разработка и демо

## 2. Project Description

**Какую проблему решает.** Маленькому кафе или студенческой кофейне сложно принимать криптовалюту. Цены у них в тенге, а платёж в крипте обычно публичный: любой видит, кто, сколько и кому заплатил.

**Для кого.** Для кассира кафе (кампусная кофейня, фудкорт, ярмарка) и его покупателей с кошельком Zcash.

**Как работает.**
1. Кассир выбирает позиции из меню с ценами в тенге или пишет фразой: «выстави счёт на 1500 тг за латте».
2. Кассир нажимает «Перейти к оплате». Касса проверяет курс CoinGecko и показывает подтверждение: стоимость в тенге, актуальный курс, сумму к оплате в ZEC, когда обновлён курс и срок счёта (5 минут).
3. Кассир нажимает «Подтвердить и получить QR-код». Сумма зафиксирована, касса показывает QR со ссылкой на оплату по стандарту ZIP-321.
4. Покупатель сканирует QR своим кошельком (на отдельном экране покупателя `/c/<номер>`) и платит.
5. Касса сама видит оплату и показывает «Оплачено». Продажа попадает в историю и в итоги дня.

**Курс и сумма счёта.** Всё считает сервер кассы, экран только показывает.
- Суммы — целые zatoshi (1 ZEC = 10⁸), без дробных чисел: `zats = (₸ × 10⁸ + курс/2) / курс`. Пример: 30 000 ₸ при курсе 300 000 ₸ — 0.1 ZEC, при 299 000 ₸ — 0.10033445 ZEC.
- Для новой суммы берётся курс CoinGecko не старше минуты. Если CoinGecko не отвечает, годится последний курс не старше 5 минут, дальше счёт в тенге не выставляется (счёт в ZEC — можно). Выдуманного курса в реальном режиме нет; в демо без интернета используется курс, подписанный «Демо-курс».
- Подтвердить сумму можно 90 секунд. Если кассир не успел, сумма молча не меняется: касса показывает новую сумму по новому курсу и просит подтвердить ещё раз.
- После подтверждения сумма и QR не меняются 5 минут. Истёк срок без оплаты — QR пропадает с обоих экранов (картинка QR отвечает 410), кассир обновляет счёт: новый курс → подтверждение → версия 2 с новым QR и меткой `INV:<номер>-2`.
- Перевод по старому QR, даже пришедший позже, всё равно засчитывается: каждая версия — отдельное предложение на свою полную сумму. Счёт оплачен той версией, что первой набрала свою сумму; поздняя оплата помечается, лишнее показывается как «верни разницу». Один txid засчитывается один раз и только одному счёту.
- Счёт в ZEC («счёт на 0.005 за латте») от курса не зависит: сумма не меняется, срока нет, пересчитывается только подсказка «≈ ₸».
- Комиссию сети платит покупатель сверху: в QR стоит сумма, которую получит касса. «Оплачено» ставится, когда перевод виден в мемпуле; «ждём блок» — пока он не в блоке.

Касса умеет и платить: «скинь 0.1 Айдару за обед» → черновик с пятью проверками → отправка только после нажатия кнопки.

## 3. Zcash Integration

**Как используется Zcash.**
- Счёт — это ссылка ZIP-321 `zcash:<адрес>?amount=…&memo=…&message=…`, её понимает любой кошелёк Zcash.
- В зашифрованную заметку (memo) кладётся метка `INV:<номер>` (у обновлённого счёта `INV:<номер>-<версия>`). Касса читает входящие переводы своего кошелька, находит метку и сравнивает сумму: «ждёт оплаты», «оплачено частично», «оплачено». Пока перевод не в блоке, касса пишет «ждём блок».
- Переводы отправляются с кошелька кассы через `zingo-cli` (`quicksend`).
- Адреса проверяются библиотекой `zcash_address`: сеть (только testnet), тип (скрытый или открытый).

**Инструменты и библиотеки.** `zcash_address`, `zcash_protocol` (Rust), `zingo-cli` из zingolib v9 (лёгкий кошелёк, ходит в сеть через mixnet Nym), lightwalletd-сервер `testnet.zec.rocks`, ZIP-321.

**Что остаётся приватным.** Сумма, адрес получателя и заметка («Латте ×2, Самса») идут скрытым переводом, в блокчейне их не видно. Меню, курс и история продаж хранятся только на компьютере кассы, в JSON-файлах в папке `zeckassa-data`. Разбор фраз работает локально (правила или локальная модель Ollama), фразы никуда не отправляются.

**Кто видит эти данные.** Только кассир (его кошелёк и папка с данными) и покупатель (свой платёж). Открытые (transparent) адреса касса по умолчанию отклоняет, чтобы платёж не стал публичным.

**Кто что гарантирует.**
- *Zcash:* скрытый перевод прячет сумму, адреса и заметку; заметку с номером счёта читает только касса своим ключом просмотра; перевод нельзя отменить после попадания в блок.
- *Касса (этот код):* пересчёт ₸ → ZEC по проверенному курсу, срок суммы и версии QR, сверка оплат по метке, защита от двойного учёта, проверки перед отправкой. Это правила приложения, сеть Zcash их не проверяет: например, оплату просроченного QR сеть примет, а касса покажет её как позднюю.
- *Третьи стороны:* курс даёт CoinGecko; переводы и блоки касса видит через lightwalletd-сервер `testnet.zec.rocks` (через mixnet Nym). Цена в тенге — только пересчёт: расчёт в тенге не происходит, деньги приходят в ZEC.
- *Имитация:* демо-кошелёк и кнопка «Оплатить (демо)», включая сайт на Vercel, — подписанная имитация без транзакций.

**Защита переводов** (каждая проверка видна на экране галочкой или крестиком):
1. Адрес из тестовой сети, адрес основной сети отклоняется.
2. Перевод скрытый.
3. Сумма не больше лимита (по умолчанию 0.5 ZEC, флаг `--max`).
4. Хватает денег вместе с комиссией.
5. Сумма и получатель буквально есть в фразе кассира. Если подключена модель, она не может подменить адрес или сумму (защита от prompt injection).

Черновик живёт 3 минуты и отправляется один раз, проверки повторяются прямо перед отправкой.

## 4. Installation

- **Prerequisites:** Rust 1.85+ (`rustup`). На Windows нужны Visual Studio Build Tools (C++). Для настоящих платежей нужен `zingo-cli`.
- **Dependencies:** ставятся сами через `cargo` (axum, tokio, zcash_address, qrcode, ureq и др., см. `Cargo.toml`).
- **Installation steps:**
  ```bash
  git clone https://github.com/speedmeowcat-debug/zeckassa
  cd zeckassa
  cargo build
  ```
  Кошелёк `zingo-cli` из zingolib **v9** (v8 не понимает транзакции после обновления сети NU8 в testnet) и `nym-proxy` рядом с ним:
  ```bash
  git clone --depth 1 --branch zingolib_v9.0.0-rc.0 https://github.com/zingolabs/zingolib
  cd zingolib
  cargo build --release --locked -p zingolib-cli
  cargo build --release --locked -p zl-netutils --features nym --bin nym-proxy
  # оба файла окажутся в target/release/: zingolib-cli и nym-proxy
  # путь к zingolib-cli передай кассе в ZINGO_CLI
  ```
  zingo-cli v9 выходит в сеть только через mixnet Nym. При медленном интернете список узлов Nym (≈2.5 МБ) может не успеть скачаться за 15 секунд: тогда увеличь `DISCOVERY_TIMEOUT` в `crates/netutils/src/time.rs`.

## 5. Running the Project

**Браузерное демо (Vercel).** Папка `site/` собирает статическую версию: тот же интерфейс из `web/`, а вместо Rust-сервера запросы `/api/...` обрабатывает `site/demo-api.js` прямо в браузере (та же логика, что в `src/intent.rs`, `src/store.rs`, `src/agent.rs`; данные в localStorage; QR рисует библиотека qrcode-generator, MIT). Деньги не переводятся, адреса проверяются упрощённо по префиксу. Сборка: `sh site/build.sh` → папка `dist/`; на Vercel это делает `vercel.json`.


- **Configuration requirements:**
  - без настроек работает демо-кошелёк (2 ZEC на старте, кнопка «Оплатить (демо)» имитирует покупателя). Демо и настоящий кошелёк хранят данные в разных папках (`zeckassa-demo` и `zeckassa-data`); касса не запустится в чужой папке;
  - для testnet: `ZINGO_CLI` — путь к `zingo-cli`, `ZINGO_DATA_DIR` — папка кошелька (по умолчанию `zeckassa-data/zingo`), `ZINGO_SERVER` — сервер (по умолчанию `https://testnet.zec.rocks:443`). Тестовые монеты TAZ: https://faucet.testnet.valargroup.dev/
  - флаги: `--max 0.5` (лимит перевода), `--allow-transparent`, `--llm-url http://localhost:11434 --llm-model qwen2.5:3b` (локальная модель, необязательно).
- **Commands to run the project:**
  ```bash
  cargo run -- serve                     # демо, http://127.0.0.1:8080
  ZINGO_CLI=/path/to/zingolib-cli cargo run -- --wallet zingo serve   # testnet
  ```
  Командная строка:
  ```bash
  cargo run -- ask "выстави счёт на 1500 тг за латте"
  cargo run -- ask "скинь 0.1 Айдару за обед" --yes
  cargo run -- invoices
  ```

## 6. Testing

- **Steps to test the project:**
  1. `cargo test` — 34 теста: разбор фраз (RU/EN/KZ, падежи, тенге), пересчёт ₸→ZEC, ссылки ZIP-321, сверка оплат (полная, частичная, повторные переводы), защита переводов, заказ из меню; смена курса между заказом и оплатой (30 000 ₸: 0.1 → 0.10033445 ZEC), устаревшее подтверждение, истечение и обновление счёта, поздняя оплата старого QR без двойного учёта, отказ без рыночного курса в реальном режиме, разделение папок демо и реального режима.
  2. `cargo run -- serve`, открыть http://127.0.0.1:8080.
  3. В «Меню» нажать «Латте» два раза и «Самса», затем «Перейти к оплате» и «Подтвердить и получить QR-код».
  4. Нажать кнопку экрана покупателя (иконка монитора), потом «Оплатить (демо)».
  5. Написать «скинь 3 Маше» и нажать Enter.
- **Expected results:**
  1. `test result: ok. 34 passed`.
  3. Подтверждение: 3 800 ₸, актуальный курс, сумма в ZEC, срок 05:00. После подтверждения — счёт с QR-кодом и обратным отсчётом.
  4. Экран покупателя показывает сумму и QR, после оплаты оба экрана показывают «Оплачено», продажа появляется в итогах дня и в разделе «Счета».
  5. Черновик с красными крестиками «лимит» и «хватает денег», кнопка отправки неактивна.

### Проверено в настоящем testnet: подтверждение, срок и версии QR (19 декабря 2026)

Касса `--wallet zingo` и отдельный кошелёк покупателя (zingolib v9.0.0-rc.0, 0.125 TAZ из крана). Покупатель платил по ссылке ZIP-321 из QR: адрес, сумма и заметка взяты из ссылки. Все переводы касса нашла сама и отметила «Оплачено», затем «подтверждено в блоке».

| Сценарий | Что проверили | Транзакция testnet |
|---|---|---|
| Оплата в срок | «Латте ×2, Американо», 4 100 ₸ → подтверждение по курсу 315 344 ₸ → 0.01300167 ZEC → оплачено, версия 1 | `ef4cc4ff2cd6252cad8e884981b26d405a1393b3e0da2ffd2ea7cbec385af81f` |
| Обновление истёкшего счёта | «Латте ×2», 3 000 ₸: версия 1 (0.00952142 ZEC) истекла, QR отвечает 410 → новый курс 315 487 ₸ → версия 2 (0.00950911 ZEC, метка `INV:24u35c-2`), старый QR отвечает 409 → оплачено по версии 2 | `46b5ddfecf6632aee5b4b9b90f9b04da5a7d8af26ef601c62cb4e4d66ac182bb` |
| Поздняя оплата старого QR | «Капучино», 1 400 ₸: счёт обновлён до версии 2, а покупатель заплатил по QR версии 1 (0.00444333 ZEC) → касса засчитала оплату версии 1 и пометила её как позднюю, один раз | `716f3a051c023ff0ad611f06c8add4d45d6600f64490ec17a344b338531a7273` |

Итог дня в кассе: 3 оплаченных счёта, 0.02695411 ZEC, открытых счетов нет.
- https://testnet.zcashexplorer.app/transactions/ef4cc4ff2cd6252cad8e884981b26d405a1393b3e0da2ffd2ea7cbec385af81f
- https://testnet.zcashexplorer.app/transactions/46b5ddfecf6632aee5b4b9b90f9b04da5a7d8af26ef601c62cb4e4d66ac182bb
- https://testnet.zcashexplorer.app/transactions/716f3a051c023ff0ad611f06c8add4d45d6600f64490ec17a344b338531a7273

### Проверено в настоящем testnet: первая версия кассы (18 декабря 2026)

Касса с `--wallet zingo` (zingolib v9.0.0-rc.0, mixnet Nym) и отдельный кошелёк покупателя с монетами из крана. Оба платежа касса нашла сама по метке `INV:` в зашифрованной заметке и отметила «Оплачено» после подтверждения в блоке:

| Счёт | Сумма | Транзакция testnet |
|---|---|---|
| латте, фразой «выстави счёт на 1500 тг за латте» | 1 500 ₸ = 0.00501411 ZEC | `08969dd70ce25b309ece4b013b39893df7c101cd5a8cb7d0c0c8dd28fac2608a` |
| «Латте ×2, Самса» из меню | 3 800 ₸ = 0.0127024 ZEC | `29249815b501256d704dfc5ea895435979231948c8180ac2b5283d5f3e6ffec5` |

В обозревателе видны только сами транзакции: суммы, адреса и заметки скрыты. Открытых входов и выходов нет, скрытая часть обеих транзакций — в пуле ironwood (так их показывает testnet.zcashexplorer.app; кошелёк кассы учитывает баланс Orchard, Sapling и ironwood). Ссылки:
- https://testnet.zcashexplorer.app/transactions/08969dd70ce25b309ece4b013b39893df7c101cd5a8cb7d0c0c8dd28fac2608a
- https://testnet.zcashexplorer.app/transactions/29249815b501256d704dfc5ea895435979231948c8180ac2b5283d5f3e6ffec5

## 7. Project Limitations

- **Incomplete features:** курс ZEC/KZT берётся только с CoinGecko; если он недоступен дольше 5 минут, счёт в тенге не выставляется. Переплату касса показывает, но возвращает кассир вручную. Нет возвратов и отчёта для бухгалтерии. Нет входа для нескольких кассиров.
- **Known issues:** блок в Zcash ≈ 75 секунд, поэтому статус «Оплачено» появляется после того, как перевод увидит lightwalletd. Касса держит один `zingo-cli` запущенным в интерактивном режиме: первый запуск (подключение через Nym и синхронизация) занимает 1–3 минуты, дальше команды отвечают за секунды. Рассчитано на zingolib v9: в других версиях формат ответов может отличаться. Локальная модель Ollama необязательна и проверялась меньше, чем правила. Счёт получает статус «Оплачено», как только кошелёк увидел перевод (в том числе из mempool); подтверждение в блоке показывается отдельной пометкой «ждём блок» — для крупных сумм кассиру лучше дождаться, пока она исчезнет.
- **Security and privacy assumptions:** веб-касса слушает только `127.0.0.1` и не имеет входа по паролю — рассчитана на компьютер кассира. Ключи кошелька хранит `zingo-cli` в своей папке, касса их не видит. Раз в 2 минуты касса запрашивает курс у CoinGecko (запрос без данных о кассе, но CoinGecko видит IP). Курс ₸→ZEC — только пересчёт цены, а не расчёт в тенге. Демо-режим (`--wallet demo`) — имитация: баланс в файле, кнопка «Оплатить (демо)» не создаёт транзакций; настоящие платежи — только с `--wallet zingo`.

**Что сделано до хакатона и с ИИ.** Стартовый код трека (`zecagent`) дал идею и формат вызовов `zingo-cli`. ZecKassa написана заново. При разработке помогали ИИ-ассистенты Claude и Codex: архитектура, Rust-модули, веб-касса, тесты, браузерное демо. Команда проверила работу, разбирается в коде и может объяснить любую часть.

## 8. Demo

- Link to your video presentation: _ссылка на пост в теме Submission_
- Link to your application (if available): браузерное демо https://zecagent-kassa-demo.vercel.app (имитация кошелька, деньги не переводятся). Настоящий testnet — локально, см. раздел 5.
- Repository: https://github.com/speedmeowcat-debug/zeckassa
- Submitted version: коммит, указанный в форме buildz.cash/submit (полный хеш из `git rev-parse HEAD`).
- License: MIT, см. [`LICENSE`](LICENSE). У зависимостей свои лицензии (в основном MIT/Apache-2.0).

## Как устроен код

| Файл | Что делает |
|---|---|
| `src/intent.rs` | Понимает фразы: счёт или перевод, сумма (ZEC или тенге), кому, за что. Падежи: Айдару → Айдар, Айдарға → Айдар. |
| `src/shop.rs` | Меню, пересчёт ₸ → ZEC, курс с CoinGecko (обновляется фоном в `server.rs`). |
| `src/llm.rs` | Необязательная локальная модель, её ответ сверяется с фразой. |
| `src/address.rs` | Проверка адреса: сеть, скрытый или открытый. |
| `src/amount.rs` | Суммы в целых затошах, без чисел с плавающей точкой. |
| `src/store.rs` | Счета, меню, курс, контакты в JSON. Ссылка ZIP-321, сверка оплат по метке `INV:`. |
| `src/wallet.rs` | Кошелёк: демо или `zingo-cli` (`addresses`, `balance`, `quicksend`, `messages`). |
| `src/agent.rs` | Логика кассы: счёт, заказ, черновик, проверки, отправка, итоги дня. |
| `src/server.rs` | Веб-сервер axum и JSON API, фоновая сверка каждые 5 секунд. |
| `web/` | Касса и экран покупателя: HTML, CSS и обычный JS без библиотек. |
