# Предложения по качеству ядра (ветка `improve/ci-quality`)

Здесь собраны находки, которые требуют решения владельца или широкой правки. Точечные исправления уже лежат в ветке отдельными коммитами. Пункты, закрытые записями `[PASS-2]` в `TECH_DEBT.md` или в `plan/AUDIT-CLOSURE-LEDGER.md`, сюда не повторяются.

## 1. Срок ЕФС-1 считается в UTC, а не по местному времени организации

**Реализовано** в `159c683`. Часовой пояс хранится в `org_setting` под ключом `org.time_zone` (тип `OrgTimeZone`, проверка по базе IANA). Если настройка не задана, берётся `Europe/Moscow`. Невалидное значение даёт ошибку, а не молчаливую подмену. Тест покрывает Калининград, Москву, Екатеринбург, Владивосток и Камчатку. Ниже оставлено исходное описание.

`configs/payroll/src/domain/mod.rs`, `compute_efs1_deadline_ms`. Срок ставится на 23:59:59 UTC. Для Москвы это 02:59:59 следующего дня, поэтому отправка в 01:00 МСК после срока считается своевременной. Во всех часовых поясах России запас ложный: от 2 часов в Калининграде до 12 часов на Камчатке.

Предложение: передавать часовой пояс организации (из карточки организации или обособленного подразделения) и считать границу как `23:59:59` местного времени. Нужна правка порта HR и тестов, поэтому изменение не внесено.

## 2. `PgCommandUnitOfWork` дублирует пролог `TenantTx`

`crates/aifina-rs/crates/aifina-store-pg/src/outbox/unit_of_work.rs`, `begin_write`. Пролог выполняется за четыре обращения к БД вместо одного. Кроме того, не выставляется `axioma.authz_valid_until`, поэтому отложенный триггер `fn_guard_authz_valid_until` для записей через этот путь (`sys_outbox`, `cmd_receipt`) ничего не проверяет.

Предложение: вызывать общий `apply_1rtt_8guc_prologue` из `tenant_tx.rs`. Это меняет поведение: единица работы дольше 15 с начнёт падать при `COMMIT`, как и обычный `TenantTx`. Поэтому решение за владельцем.

**Реализовано** в `4fd8473`. `begin_write` теперь использует общий `apply_1rtt_8guc_prologue` (BEGIN, один запрос пролога, проверка допуска вместо BEGIN, SET LOCAL, GUC, проверка допуска). Пролог выставляет `axioma.authz_valid_until` и берёт общую блокировку `org:`, которую раньше не брал вопреки документации, так что единица работы больше не может гоняться с переключением. Тесты: чистая функция вычисления срока (юнит) и PG-тест на истёкший срок (`unit_of_work_outbox_write_is_rejected_after_its_authz_deadline`, требует PG, локально не запускался).

Долгие пакетные вызывающие: вне тестов `PgCommandUnitOfWork` не вызывает никто, поэтому повторная авторизация или нарезка не понадобились. Если появится пакетный вызывающий дольше 15 с, нарезать его на короткие единицы работы, а не снимать проверку. Долгие пути миграции (`snapshot_and_cdc`, переключение) используют `TenantTx` с теми же 15 с и в этой работе не менялись.

## 3. Проводные шлюзы привязаны к `default_org_id`

`crates/aifina-rs/crates/aifina-api/src/middleware/authentication.rs`, путь A. Любой запрос с верной `X-Axioma-Wire-Signature` получает контекст организации по умолчанию, а `kid` ключа не связан с организацией. Для облачного многоарендного контура это нужно заменить реестром `kid → (tenant_id, org_id)` до включения шлюзов.

## 4. `RoundingMode::WholeUnitHalfUp` в ядре знает только экспоненту 2

`crates/aifina-rs/crates/aifina-core/src/money/rate.rs`, `div_rounded`. Режим делит на `den * 100`. Для валют с экспонентой 0 или 3 (JPY, KWD) результат неверен. Сейчас вызывающие стороны обходят это сами: `aifina-tax/src/domain/calculator.rs` считает масштаб отдельно, `aifina-docs/src/scaled_qty_price.rs` отклоняет экспоненту не 2.

Предложение: добавить `div_rounded` параметр экспоненты валюты или убрать этот режим из общего API, чтобы новый вызов не получил тихую ошибку округления.

## 5. Заглушка из нулей в типизированных `generate()`

**Реализовано** в `cc43999`. Префиксы типизированных ID проверяются на этапе компиляции, заглушки удалены, `PdpDecision::to_canonical_trace` использует `DecisionRefId`, а создание делегирования возвращает ошибку. Ниже оставлено исходное описание.

`crates/aifina-rs/crates/aifina-core/src/ulid.rs`, макрос `define_typed_id`. При ошибке возвращается `<prefix>_00000000000000000000000000`. Это одинаковый ID для всех вызовов, то есть гарантированная коллизия PK. Ошибка недостижима только потому, что префиксы задаются литералами. Так же устроен `PdpDecision::to_canonical_trace` в `aifina-authz/src/pdp.rs`.

Предложение: проверять префикс на этапе компиляции (`const fn`) и сделать генерацию безошибочной без заглушки.

## 6. Публичные поля `RationalRate` и `DateRange`

**Реализовано** в `e100e1a`. Поля закрыты, добавлены `num()/den()` и `start()/end()`, три места с литералами переведены на `new`. Формат сериализации не изменился. Ниже оставлено исходное описание.

После исправления десериализации инварианты `den > 0` и `start <= end` всё ещё можно обойти литералом структуры. Сейчас так сделано в `aifina-tax/src/domain/quote.rs`, `aifina-tax/src/domain/cel/functions.rs` и `aifina-migration/src/normalize/party_inn_kpp_dedup.rs`.

Предложение: закрыть поля и оставить геттеры. Правка затрагивает много крейтов, поэтому её стоит делать отдельной карточкой.

## 7. Хранилище Bearer-сессий

`crates/aifina-rs/crates/aifina-api/src/router/sessions.rs`. Токены хранятся в памяти открытым текстом и без срока жизни. Сейчас сессии регистрируются только в smoke-сценариях, поэтому это не уязвимость. При реализации выдачи сессий нужно хранить хэш токена со сроком действия и сравнивать без утечки по времени.

## 8. OpenAPI-контракт без схем безопасности и с повторяющимися `operationId`

**Реализовано** в `a4fff48`. Документ объявляет схемы `bearerAuth`, `siblingToken`, `wireSignature` и `proxymaSignature`, а каждая операция получает требование, которое действительно применяет middleware (публичные маршруты без требований, flexcrm-шлюзы по токену, остальные шлюзы по подписи, вебхук банка с подписью и обычными данными, прочее по Bearer или токену). Для 14 операций заданы явные `operation_id`, все 86 идентификаторов уникальны. Файл `contracts/openapi/aifina-v1.openapi.json` перегенерирован командой `aifina-server --dump-openapi`, проверка расхождения (`api_pipeline_and_ws_test`) проходит, добавлены тесты на уникальность и на наличие требований. Клиентов, сгенерированных из документа, в репозитории нет. Ниже оставлено исходное описание.

`contracts/openapi/aifina-v1.openapi.json`, генератор `aifina-api/src/openapi.rs`. В документе нет `securitySchemes` и `security`, хотя все маршруты, кроме публичных, требуют Bearer, подпись шлюза или `X-Flex-Sibling-Token`. Шесть значений `operationId` повторяются (`query`, `sync`, `create`, `submit`, `reconciliation`, `screen`), что нарушает спецификацию OpenAPI и ломает генерацию клиентов. Исправление меняет опубликованный контракт и имена в клиентах, поэтому оно не внесено.

Предложение: задать `operation_id` явно в аннотациях `utoipa::path`, добавить схему `bearerAuth` с глобальным `security` и `security: []` для `/healthz`, `/readyz` и `/api/v1/openapi.json`, затем перегенерировать файл и хэш одним коммитом.

## 9. Подпись проводных шлюзов не защищена от повторов и не привязана к маршруту

**Реализовано** в `cbc7be6`. Подписывается строка `WireSignatureInput`: тег домена, метод, путь с запросом, время, nonce и JCS-тело. Заголовок: `ed25519;kid=..;ts=..;nonce=..;sig=..`. Допустимое расхождение часов ±30 с, пара `(kid, nonce)` хранится в существующем `JtiReplayStore` в окне 2×допуск+1 с, чтобы nonce не освобождался раньше, чем подпись перестанет проходить. Старый формат без `ts` и `nonce` больше не принимается. Тесты: повтор, другой маршрут, метод и запрос, границы допуска, граница окна, подмена времени, сквозной повтор через HTTP. Хранилище nonce действует в пределах процесса, как и для токенов FlexCRM; для нескольких экземпляров нужно общее хранилище. Ниже оставлено исходное описание.

`aifina-api/src/wire/signatures.rs`, `verify_axioma_wire_signature`. Подпись покрывает только JCS тела. В ней нет времени, nonce, метода и пути, поэтому перехваченный запрос можно повторить позже или отправить на другой маршрут `/api/v1/seams/*` с тем же телом. Дополняет пункт 3. Идемпотентность через `Idempotency-Key` частично гасит повторы мутаций, но не чтения и не новые ключи.

Предложение: подписывать `method || path || timestamp || nonce || JCS(body)`, хранить nonce в окне допустимого времени так же, как `jti` в `JtiReplayStore`. Это меняет протокол со смежными системами, поэтому решение за владельцем.

## 10. Платформенные крейты зависят от бухгалтерских

**Частично реализовано.** Шаг 1 — в `dc9b845`: `aifina-treasury` считает `OwnerLiquidity` (`forecast/owner_liquidity.rs`), `aifina-studio` строит кокпит из нейтральной `CashOutlook`, а связывание делает `packs/ru/connector/bank`. Treasury остался у studio только dev-зависимостью теста. Шаг 2 — в `7ea8543`: IPC несёт непрозрачный `Extension { kind, params }` для зарегистрированных `WorkerExtension`, `decode_archive` возвращает нейтральный `DecodedPack`. Обработчик миграции и боевой бинарник `aifina-parser-worker` перенесены в новый компоновочный крейт `aifina-parser-worker`, у песочницы остался общий `aifina-parser-sandbox-probe` для тестов изоляции. Шаг 3 (`wasm-host → tax`) пока не сделан. Ниже оставлено исходное описание.

По `specs/v2/01` (8-уровневый DAG) и разделу Future Extraction Boundary в `00-ARCHITECTURE-OVERRIDE.md` платформенный слой (`studio`, `parser-sandbox`, `wasm-host`) не должен зависеть от `ledger`, `tax`, `treasury`, `migration`. Сейчас есть три таких ребра:

- `aifina-studio → aifina-treasury`: только `src/personas/owner_cockpit_schema.rs` (прогноз кассового разрыва `CashGapForecastEngine`) и один тест.
- `aifina-parser-sandbox → aifina-migration, aifina-tax`: IPC-запрос `ipc.rs` содержит `aifina_migration::ingest::staging::Document`, воркер вызывает `staging::project`, а `atcp_archive.rs` собирает `aifina_tax::domain::pack::Archive`.
- `aifina-wasm-host → aifina-tax`: `tax_pack_host.rs` реализует `aifina_tax::ports::CountryTaxPackRunner` и `aifina_tax::adapters::dispatch::PackHost`.

Цель: платформенные крейты знают только `core`, `ports`, `authz` и друг друга. Доменные типы приходят через обобщённые SPI, а связывание делает крейт уровнем выше.

Шаги:
1. Перенести `personas/owner_cockpit_schema.rs` в `aifina-treasury` (ребро `treasury → studio` разрешено) или в `aifina-api`. В `aifina-studio` остаётся только построитель схем персон.
2. В `aifina-parser-sandbox` заменить конкретные варианты IPC на непрозрачную задачу (`kind` + JCS-байты) и трейт обработчика. Обработчики `migration_ingest` и `atcp_archive` перенести в `aifina-migration` и `aifina-tax` (или в `packs/ru/connector`). Бинарник `aifina-parser-worker` собирать там, где регистрируются обработчики.
3. В `aifina-wasm-host` оставить общий хост компонентов. Реализации `CountryTaxPackRunner` и `PackHost` перенести в `aifina-tax::adapters` поверх обобщённого API хоста.
4. После каждого шага убирать ребро из `Cargo.toml` и из списка исключений правила CI (см. отчёт, правило R1).

## 11. Хранилища, API и testkit зависят от страновых пакетов

`aifina-store-sqlite` и `aifina-store-pg` (слой 1) зависят от `aifina-pack-ru-bank` и `aifina-pack-ru-connector` (слой 8): 17 и 19 файлов `src`, в основном `adapters/ru_*`. `aifina-api` (26 файлов) и `aifina-client-bridge` (13 файлов) тоже напрямую подключают RU-пакеты. `aifina-testkit` держит `aifina-pack-ru-connector` в обычных зависимостях (`vat_scenario/fixtures.rs`), поэтому любой крейт с testkit тянет весь RU-пакет. Второй страновой пакет (`ae`, `kz`) по этой схеме потребует правок в хранилищах и API.

Цель: хранилища и API не знают о странах. Пакет регистрирует свои таблицы, адаптеры и маршруты через SPI, а композицию делают `aifina-server` и `aifina-client-bridge` (уровень 8).

Шаги:
1. Ввести в `aifina-ports` реестр расширений пакета: адаптеры хранилища по `TenantTx`, обработчики команд, маршруты API.
2. Перенести `aifina-store-*/src/adapters/ru_*` в `packs/ru/connector` (модули `store_sqlite` и `store_pg` за feature-флагами) и регистрировать их через реестр.
3. Маршруты RU в `aifina-api` вынести в пакет, `aifina-api` монтирует зарегистрированные роутеры.
4. В `aifina-testkit` закрыть RU-фикстуры feature-флагом `ru` или вынести в `packs/ru/connector` (dev).
5. Делать по одному адаптеру за раз. Отметки `[PASS-2]` по `ru_regimes` и `ru_tks` в `TECH_DEBT.md` переносятся вместе с кодом.

## 12. `aifina-store-pg` зависит от `aifina-store-sqlite`

20 файлов `src` в `aifina-store-pg` используют `aifina_store_sqlite`: `adapters::metadata::{pre_enrich, query_metadata, studio_revision::authorize_write}` и `migration_cdc`. Облачный PG-сервер поэтому собирает SQLite3MC, keyring для пяти ОС и весь крейт локального хранилища. Логика метаданных не зависит от СУБД, но лежит в SQLite-крейте.

Цель: общая логика хранилищ лежит в нейтральном месте, а `store-pg` зависит от SQLite только для миграции.

Шаги:
1. Вынести не зависящие от СУБД функции `adapters::metadata` в `aifina-studio` (если это правила метаданных) или в новый `aifina-store-core` без `rusqlite` и `sqlx`.
2. Чтение SQLite при переносе в облако (`migration_cdc`) оставить в `aifina-store-pg` за feature `sqlite-migration`, включённым только в инструменте миграции.

## 13. Модули `adapters` доменных крейтов фактически являются SPI

`aifina_tax::adapters::{dispatch, storage, events}` и `aifina_ledger::adapters::{periods, month_close, settlement, journal, coa}` содержат трейты, которые реализуют `aifina-store-*`, `aifina-wasm-host` и `packs/ru/connector` (от 4 до 24 импортов на модуль). В гексагональной схеме это порты, а «адаптерами» называются реализации в хранилищах. Из-за имени непонятно, что является публичным контрактом домена, а что внутренностью.

Предложение: переименовать эти модули в `spi` (или `ports`), оставив `pub use` по старым путям на одну фазу. Код не меняется. Делать одной механической правкой на крейт, когда в нём нет активной карточки.

## 14. Тестовые файлы подключаются из чужих крейтов через `#[path]`, а пакет AE через `#[path]` берёт код RU

Тестовые помощники подключаются через относительные пути в соседние крейты:
- `aifina-wasm-host/tests/support/posting_guest.rs` в `aifina-store-sqlite` и `aifina-client-bridge`;
- `aifina-migration/tests/common/extractor_archive.rs` в `aifina-client-bridge`;
- `aifina-testkit/tests/support/tax_guards.rs` в `aifina-api` и `aifina-client-bridge`;
- `aifina-store-pg/tests/support/metadata_database.rs` в восьми тестах `aifina-api`.

Такие связи не видны в графе Cargo. Крейту-получателю приходится повторять чужие dev-зависимости (`wasm-encoder`, `wit-*`, `rust_xlsxwriter`), а правка помощника ломает чужую сборку. Похожая проблема есть в коде: `packs/ae/wasm/src/lib.rs` подключает `packs/ru/wasm/src/json.rs` и `math.rs`, то есть эталонный второй пакет собирается из исходников RU-пакета.

Цель: общие помощники лежат в одном крейте, и связь видна в `Cargo.toml`.

Шаги:
1. Перенести эти четыре помощника в `aifina-testkit` за feature-флагами (`wasm-guest`, `pg`, `migration-archive`) и подключать как dev-зависимость.
2. Вынести `json.rs` и `math.rs` в `packs/common/wasm` (`no_std`), от которого зависят оба пакета.

## 15. Устаревшие Dart-заготовки противоречат архитектурному оверрайду

**Реализовано** в `bfe013e` по решению владельца. Удалены 15 перечисленных ниже заготовок (в исходном тексте ошибочно указано 14), у `configs/payroll` — только `pubspec.yaml` и `lib/`. Живых ссылок из pubspec, CI, скриптов и документации не было. Такая же заготовка `packs/ru/pubspec.yaml` с `lib/` в список не входила и оставлена до отдельного решения. Ниже оставлено исходное описание.

14 `pubspec.yaml` из начального каркаса P1.1 (`apps/aifina-cli`, `aifina-server`, `aifina-launcher`, `aifina-dev-mcp`, `aifina-web-embed`, `control-plane`, `regcloud-publisher`, `configs/{construction,holding,marketplaces,payroll,trade}`, `packages/{aifina_copilots,aifina_mcp_catalog,aifina_seams}`) содержат по одному пустому `library;`. Они зависят от Dart-пакета `aifina_ports` (его больше нет) и от `../../../packages/erp-sdk` и `billium` за пределами репозитория. `00-ARCHITECTURE-OVERRIDE.md` прямо запрещает серверный Dart, `packages/aifina_ports` на Dart и `erp-sdk` как runtime-зависимость. Корневого Dart workspace нет, поэтому `resolution: workspace` в них не работает, а пути на `erp-sdk` и `billium` в этом репозитории не разрешаются.

Предложение: удалить эти 14 заготовок. В `configs/payroll` удалить только `pubspec.yaml` и `lib/`, Rust-крейт оставить. Удаление каталогов — решение владельца, поэтому в ветке их нет.

## 16. Дубли проводных DTO между `aifina-api` и `aifina-client-bridge`

`MoneyDto`, `ProblemDetailsDto` и `IntentEvent` объявлены в обоих крейтах отдельно (`aifina-api/src/openapi.rs` и `aifina-api/src/ws/mod.rs`, `aifina-client-bridge/src/api.rs`). Формат `{ "minor": "...", "currency": "..." }` закреплён в `AGENTS.md` как единый для JSON, JCS и FRB. Две копии могут разойтись (в API `rename_all = "camelCase"`, в мосте атрибута нет, сейчас это совпадает только потому, что поля из одного слова).

Предложение: держать проводные DTO в одном месте (`aifina-ports::wire` или `aifina-core::wire`), а `utoipa::ToSchema` и `#[frb]` навешивать в крейтах-потребителях через newtype или `cfg_attr` за feature-флагами `openapi` и `frb`. Добавить тест на одинаковый JCS обеих сериализаций.

## 17. Видимость по направлениям в оборотах SQLite разбирает JSON всех проводок

`crates/aifina-rs/crates/aifina-store-sqlite/sql/universal_journal/queries/turnovers.sql`, `profit.sql`, `turnover_contour.sql`. Для пользователя с ограниченным набором направлений каждый запрос оборотов проходит `json_each` по `payload` всех групп проводок организации. Стоимость растёт как «все проводки × все строки» и не зависит от запрошенного периода. PostgreSQL-версия `turnovers.sql` фильтрует строки свёрток по столбцу `direction_id` и JSON не читает. Поэтому правила видимости в двух СУБД сейчас разные: SQLite скрывает всю проводку, если хотя бы одна строка группы вне доступа, а PostgreSQL отбрасывает только строки свёртки чужого направления.

Предложение: выбрать одну семантику. Если нужна групповая, хранить направления группы в отдельной таблице `(org_id, posting_group_id, direction_id)`, заполнять её в `seal_group` и проверять через индекс. Если достаточно построчной, перевести SQLite на столбец `direction_id`, как в PostgreSQL. Это меняет правило доступа, поэтому решение за владельцем.

## 18. Списки взаиморасчётов без пагинации и с необязательными фильтрами

`crates/aifina-rs/crates/aifina-store-pg/sql/settlement/queries/select_open_items_query.sql`, `select_batches_query.sql`, `select_allocations_view.sql` (и такие же в SQLite). Запросы возвращают все строки организации без `LIMIT`, а фильтры записаны как `($n::TEXT IS NULL OR col = $n)`. sqlx готовит запросы на сервере, и после пяти вызовов PostgreSQL может перейти на общий план, который для таких условий не использует индексы, то есть читает всю таблицу. `select_settlement_balances.sql` устроен так же и при фильтре по контрагенту проходит все проводки книги.

Предложение: добавить keyset-пагинацию через уже существующий `QueryPage.next_cursor` (ключ `economic_date, id` или `created_at, id`) и собирать текст запроса только из заданных фильтров, либо держать отдельные запросы для частых сочетаний. Меняется контракт `SettlementQuery`, поэтому это отдельная карточка.

## 19. Лишнее обращение к БД при каждой выдаче соединения из пула

`crates/aifina-rs/crates/aifina-store-pg/src/pool_factory.rs`, `before_acquire`. Перед каждой выдачей соединения выполняется `SELECT now() = statement_timestamp()`, чтобы отбросить соединение с незакрытой транзакцией (гонка отмены sqlx #4423). Это ещё одно обращение к серверу на каждый запрос HTTP.

Предложение: перенести ту же проверку в `after_release`. Тогда соединение проверяется при возврате в пул, вне пути запроса. Простаивающее соединение не может открыть транзакцию само, так что защита сохраняется. Это настройка защиты от известной гонки, поэтому её стоит проверить нагрузочным тестом с отменой запросов и согласовать.

## 20. Кэш подготовленных выражений SQLite выключен

`crates/aifina-rs/Cargo.toml`, `rusqlite` подключён с `default-features = false` без функции `cache`, поэтому `prepare_cached` недоступен. Каждый вызов `execute`, `query_row` и `prepare` заново разбирает SQL, в том числе длинные запросы проводки (`insert_group.sql`, `insert_lines.sql`) и проверки периодов на каждой операции.

Предложение: включить функцию `cache` (добавит зависимость `hashlink`, нужна проверка `cargo deny`) и перевести горячие пути записи и чтения на `prepare_cached`. До этого в циклах выражение готовится один раз вне цикла, как сделано в `adapters/metadata/balances.rs`.
