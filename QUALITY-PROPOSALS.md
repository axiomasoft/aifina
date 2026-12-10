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

**Реализовано** в `a4fff48`. Документ объявляет схемы `bearerAuth`, `siblingToken`, `wireSignature` и `proxymaSignature`, а каждая операция получает требование, которое действительно применяет middleware (публичные маршруты без требований, flexcrm-шлюзы по токену, остальные шлюзы по подписи, вебхук банка с подписью и обычными данными, прочее по Bearer или токену). Для 14 операций в этом коммите задали явные `operation_id`. Тест `every_operation_id_is_present_and_unique` проверяет весь текущий контракт. Файл `contracts/openapi/aifina-v1.openapi.json` перегенерирован командой `aifina-server --dump-openapi`, проверка расхождения (`api_pipeline_and_ws_test`) проходит, добавлены тесты на уникальность и на наличие требований. Клиентов, сгенерированных из документа, в репозитории нет. Ниже оставлено исходное описание.

`contracts/openapi/aifina-v1.openapi.json`, генератор `aifina-api/src/openapi.rs`. В документе нет `securitySchemes` и `security`, хотя все маршруты, кроме публичных, требуют Bearer, подпись шлюза или `X-Flex-Sibling-Token`. Шесть значений `operationId` повторяются (`query`, `sync`, `create`, `submit`, `reconciliation`, `screen`), что нарушает спецификацию OpenAPI и ломает генерацию клиентов. Исправление меняет опубликованный контракт и имена в клиентах, поэтому оно не внесено.

Предложение: задать `operation_id` явно в аннотациях `utoipa::path`, добавить схему `bearerAuth` с глобальным `security` и `security: []` для `/healthz`, `/readyz` и `/api/v1/openapi.json`, затем перегенерировать файл и хэш одним коммитом.

## 9. Подпись проводных шлюзов не защищена от повторов и не привязана к маршруту

**Реализовано** в `cbc7be6`. Подписывается строка `WireSignatureInput`: тег домена, метод, путь с запросом, время, nonce и JCS-тело. Заголовок: `ed25519;kid=..;ts=..;nonce=..;sig=..`. Допустимое расхождение часов ±30 с, пара `(kid, nonce)` хранится в существующем `JtiReplayStore` в окне 2×допуск+1 с, чтобы nonce не освобождался раньше, чем подпись перестанет проходить. Старый формат без `ts` и `nonce` больше не принимается. Тесты: повтор, другой маршрут, метод и запрос, границы допуска, граница окна, подмена времени, сквозной повтор через HTTP. Хранилище nonce действует в пределах процесса, как и для токенов FlexCRM; для нескольких экземпляров нужно общее хранилище. Ниже оставлено исходное описание.

`aifina-api/src/wire/signatures.rs`, `verify_axioma_wire_signature`. Подпись покрывает только JCS тела. В ней нет времени, nonce, метода и пути, поэтому перехваченный запрос можно повторить позже или отправить на другой маршрут `/api/v1/seams/*` с тем же телом. Дополняет пункт 3. Идемпотентность через `Idempotency-Key` частично гасит повторы мутаций, но не чтения и не новые ключи.

Предложение: подписывать `method || path || timestamp || nonce || JCS(body)`, хранить nonce в окне допустимого времени так же, как `jti` в `JtiReplayStore`. Это меняет протокол со смежными системами, поэтому решение за владельцем.

## 10. Платформенные крейты зависят от бухгалтерских

**Реализовано.** Шаг 1 — в `dc9b845`: `aifina-treasury` считает `OwnerLiquidity` (`forecast/owner_liquidity.rs`), `aifina-studio` строит кокпит из нейтральной `CashOutlook`, а связывание делает `packs/ru/connector/bank`. Treasury остался у studio только dev-зависимостью теста. Шаг 2 — в `7ea8543`: IPC несёт непрозрачный `Extension { kind, params }` для зарегистрированных `WorkerExtension`, `decode_archive` возвращает нейтральный `DecodedPack`. Обработчик миграции и боевой бинарник `aifina-parser-worker` перенесены в новый компоновочный крейт `aifina-parser-worker`, у песочницы остался общий `aifina-parser-sandbox-probe` для тестов изоляции. Шаг 3 — в `1004a00`: реализации `CountryTaxPackRunner` и `PackHost` перенесены в новый крейт `aifina-tax-host` (обёртка `TaxPackRunner` над `TaxPackHost`), а в `aifina-wasm-host` остались только общие методы над строками. У `wasm-host` больше нет зависимостей от `aifina-tax` и `aifina-parser-sandbox`. Все три ребра платформа → бухгалтерия убраны. Ниже оставлено исходное описание.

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

В `tools/ci/workspace-boundaries.allow` к этому пункту относятся 11 исключений R1. Оба хранилища, API и клиентский мост напрямую подключают `aifina-pack-ru-bank` и `aifina-pack-ru-connector`. API и мост также зависят от `aifina-config-payroll`. У `aifina-testkit` обычная зависимость от `aifina-pack-ru-connector` для `vat_scenario/fixtures.rs`, поэтому её получают все потребители testkit. Подключение второго странового пакета по этой схеме потребует правок в хранилищах и API.

Цель: хранилища и API не знают о странах. Пакет регистрирует свои таблицы, адаптеры и маршруты через SPI, а композицию делают `aifina-server` и `aifina-client-bridge` (уровень 8).

Шаги:
1. Ввести в `aifina-ports` реестр расширений пакета: адаптеры хранилища по `TenantTx`, обработчики команд, маршруты API.
2. Перенести `aifina-store-*/src/adapters/ru_*` в `packs/ru/connector` (модули `store_sqlite` и `store_pg` за feature-флагами) и регистрировать их через реестр.
3. Маршруты RU в `aifina-api` вынести в пакет, `aifina-api` монтирует зарегистрированные роутеры.
4. В `aifina-testkit` закрыть RU-фикстуры feature-флагом `ru` или вынести в `packs/ru/connector` (dev).
5. Делать по одному адаптеру за раз. Отметки `[PASS-2]` по `ru_regimes` и `ru_tks` в `TECH_DEBT.md` переносятся вместе с кодом.

## 12. `aifina-store-pg` зависит от `aifina-store-sqlite`

Ещё одно исключение R1 разрешает зависимость `aifina-store-pg → aifina-store-sqlite`. Облачный PG-сервер собирает SQLite3MC и крейт локального хранилища для маршрутизации на SQLite-поды, миграции и повторного использования части правил метаданных.

Цель: общая логика хранилищ лежит в нейтральном месте, а `store-pg` зависит от SQLite только для миграции.

Шаги:
1. Вынести не зависящие от СУБД функции `adapters::metadata` в `aifina-studio` (если это правила метаданных) или в новый `aifina-store-core` без `rusqlite` и `sqlx`.
2. Чтение SQLite при переносе в облако (`migration_cdc`) оставить в `aifina-store-pg` за feature `sqlite-migration`, включённым только в инструменте миграции.

Проверка шага 2 (не внесён): изолированно его не сделать. Модуль `aifina_store_pg::migration` используют обычные серверные пути, а не только инструмент миграции. `cqrs_adapters/query.rs` открывает SQLite-мигратор для чтения, `adapters/journal/analytics.rs` и `adapters/metadata/studio_index.rs` пишут через `open_sqlite_migrator`, `sync` реэкспортирует `migration_cdc::OfflineSyncOperation`. Флаг пришлось бы включать в самом сервере, и ребро `store-pg → store-sqlite` всё равно осталось бы из-за `adapters::metadata`, `agent_events`, `journal::analytics`, `tax` и `reports`. Сначала нужен шаг 1, после него флаг имеет смысл.

Проверка шага 1 (не внесён, нужен редизайн). Ребро `store-pg → store-sqlite` — это не только общая логика, лежащая не в том крейте. `PlacementRouter` в `store-pg` в обычной работе сервера направляет организации на SQLite-поды (`sqlite_pod_for`, используется в `cqrs_adapters/query.rs`, `placement_router/{fenced_write,atomic_write,idempotency,route_cache}.rs`, `adapters/journal/analytics.rs`, `adapters/metadata/studio_index.rs`). Для таких организаций PG-сервер открывает файл SQLite и вызывает SQLite-адаптеры напрямую: `metadata::query_metadata(&rusqlite::Transaction)`, `journal::analytics::{verify_placement, compact_placed}` и `LedgerRead::execute` над `rusqlite::Connection`, `metadata::studio_index::build`. По адаптерам:
- `metadata`: `authorize_write`, `pre_enrich`, `studio_revision::{view, namespaces}` и `posting_hooks::post` не зависят от СУБД (работают через `TaxStorePort` и `PrimaryTransaction`), но лежат в одних файлах с SQLite-кодом, а `query_metadata` и `studio_index::build` выполняются на SQLite-подах. Перенос нейтральной части ребро не убирает.
- `agent_events`: PG-адаптер берёт из SQLite-крейта не только `Evidence` и константы, но и сами SQL-тексты (`ORG`, `READ`), то есть запросы общие для двух диалектов.
- `journal::analytics` и `reports`: `LedgerRead` и `Report` компилируются и исполняются на SQLite-соединении для SQLite-подов.
- `tax`: `command_ability`, `query_ability` и `query_in_tx` нейтральны (через `StatementStore`), но `tax/mod.rs` собирает их из SQLite-подмодулей (`ocr`, `bfo`, `assets_repo`).

Чтобы убрать ребро, маршрутизацию на SQLite-поды нужно вынести из `store-pg` в слой композиции над обоими хранилищами (например, крейт-диспетчер, который выбирает PG- или SQLite-адаптер по `route.pod_id`), а нейтральные правила и общие SQL-тексты — в отдельный крейт без `rusqlite` и `sqlx`. Это изменение архитектуры размещения, а не перенос файлов, поэтому решение за владельцем. Флаг `sqlite-migration` после этого тоже станет осмысленным.

## 13. Модули `adapters` доменных крейтов фактически являются SPI

`aifina_tax::adapters::{dispatch, storage, events}` и `aifina_ledger::adapters::{periods, month_close, settlement, journal, coa}` содержат трейты, которые реализуют `aifina-store-*`, `aifina-wasm-host` и `packs/ru/connector` (от 4 до 24 импортов на модуль). В гексагональной схеме это порты, а «адаптерами» называются реализации в хранилищах. Из-за имени непонятно, что является публичным контрактом домена, а что внутренностью.

Предложение: переименовать эти модули в `spi` (или `ports`), оставив `pub use` по старым путям на одну фазу. Код не меняется. Делать одной механической правкой на крейт, когда в нём нет активной карточки.

## 14. Тестовые файлы подключаются из чужих крейтов через `#[path]`, а пакет AE через `#[path]` берёт код RU

**Реализовано** в `159c017` и `2337d67`. Помощники `posting_guest`, `extractor_archive` и `metadata_database` перенесены в `aifina-testkit` за флагами `wasm-guest`, `migration-archive` и `pg`, `tax_guards` подключён без флага. Получатели указывают флаги в `Cargo.toml`, скопированные dev-зависимости (`wit-*`, `wasm-encoder`, `rust_xlsxwriter`, `zip`, `sha2`) удалены. Исходники `aifina-testkit` линтер теперь проверяет как тестовый код (`c01954c`), иначе L04 и L08 срабатывали на SQL фикстур. `json.rs` и `math.rs` перенесены без изменений в `no_std`-крейт `packs/common/wasm` (`aifina-pack-common-wasm`), оба пакета реэкспортируют их как `json` и `math`. Исключения R8 из `tools/ci/workspace-boundaries.allow` удалены. Ниже оставлено исходное описание.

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

**Реализовано** в `bfe013e` по решению владельца. Удалены 15 перечисленных ниже заготовок (в исходном тексте ошибочно указано 14), у `configs/payroll` — только `pubspec.yaml` и `lib/`. Живых ссылок из pubspec, CI, скриптов и документации не было. Такая же заготовка `packs/ru/pubspec.yaml` с `lib/` в список не входила и удалена отдельным коммитом после подтверждения владельца. Ниже оставлено исходное описание.

14 `pubspec.yaml` из начального каркаса P1.1 (`apps/aifina-cli`, `aifina-server`, `aifina-launcher`, `aifina-dev-mcp`, `aifina-web-embed`, `control-plane`, `regcloud-publisher`, `configs/{construction,holding,marketplaces,payroll,trade}`, `packages/{aifina_copilots,aifina_mcp_catalog,aifina_seams}`) содержат по одному пустому `library;`. Они зависят от Dart-пакета `aifina_ports` (его больше нет) и от `../../../packages/erp-sdk` и `billium` за пределами репозитория. `00-ARCHITECTURE-OVERRIDE.md` прямо запрещает серверный Dart, `packages/aifina_ports` на Dart и `erp-sdk` как runtime-зависимость. Корневого Dart workspace нет, поэтому `resolution: workspace` в них не работает, а пути на `erp-sdk` и `billium` в этом репозитории не разрешаются.

Предложение: удалить эти 14 заготовок. В `configs/payroll` удалить только `pubspec.yaml` и `lib/`, Rust-крейт оставить. Удаление каталогов — решение владельца, поэтому в ветке их нет.

## 16. Дубли проводных DTO между `aifina-api` и `aifina-client-bridge`

**Реализовано** в `bb7fc62` в той части, где дубль настоящий. `MoneyDto` с преобразованиями в `Money` и обратно теперь один, в `aifina_ports::wire`. `utoipa::ToSchema` подключается флагом `openapi`, его включает только `aifina-api`, документ OpenAPI не изменился. В мосте объявление с `#[frb]` осталось, потому что кодогенерация FRB создаёт Dart только для типов своего крейта, но преобразование и проверка идут через общий DTO. Тесты закрепляют одинаковый JCS у `MoneyDto`, его копии в мосте и `aifina_core::WireMoney`. `ProblemDetailsDto` и `IntentEvent` оказались не дублями: HTTP-конверт RFC 9457 (`category`, `retryable`) и ошибка моста (`hint`, `instance`), событие WS и событие FRB содержат разные поля по замыслу, поэтому они оставлены на месте. Ниже оставлено исходное описание.

`MoneyDto`, `ProblemDetailsDto` и `IntentEvent` объявлены в обоих крейтах отдельно (`aifina-api/src/openapi.rs` и `aifina-api/src/ws/mod.rs`, `aifina-client-bridge/src/api.rs`). Формат `{ "minor": "...", "currency": "..." }` закреплён в `AGENTS.md` как единый для JSON, JCS и FRB. Две копии могут разойтись (в API `rename_all = "camelCase"`, в мосте атрибута нет, сейчас это совпадает только потому, что поля из одного слова).

Предложение: держать проводные DTO в одном месте (`aifina-ports::wire` или `aifina-core::wire`), а `utoipa::ToSchema` и `#[frb]` навешивать в крейтах-потребителях через newtype или `cfg_attr` за feature-флагами `openapi` и `frb`. Добавить тест на одинаковый JCS обеих сериализаций.

## 17. Видимость по направлениям в оборотах SQLite разбирает JSON всех проводок

**Реализовано** в `1b702df`. Семантика в двух СУБД на деле уже совпадала: в PostgreSQL кроме построчного фильтра `direction_id` действует RLS-политика `journal_group_directions`, которая скрывает всю группу, если хотя бы одна её строка вне доступа. SQLite теперь проверяет то же правило по хранимому столбцу `fin_journal_line.direction_id` (триггер печати гарантирует его равенство `hotSlots.directionId`) через индексы `fin_entry_group_book_uq` и `fin_line_number_uq`, без `json_each` по всем группам. Общий контракт `aifina-testkit::journal_visibility` даёт одинаковые эталонные итоги для пяти наборов направлений на SQLite и на PG 19. Отчёт о прибыли этим контрактом с ограниченным доступом пока не покрыт. Ниже оставлено исходное описание.

`crates/aifina-rs/crates/aifina-store-sqlite/sql/universal_journal/queries/turnovers.sql`, `profit.sql`, `turnover_contour.sql`. Для пользователя с ограниченным набором направлений каждый запрос оборотов проходит `json_each` по `payload` всех групп проводок организации. Стоимость растёт как «все проводки × все строки» и не зависит от запрошенного периода. PostgreSQL-версия `turnovers.sql` фильтрует строки свёрток по столбцу `direction_id` и JSON не читает. Поэтому правила видимости в двух СУБД сейчас разные: SQLite скрывает всю проводку, если хотя бы одна строка группы вне доступа, а PostgreSQL отбрасывает только строки свёртки чужого направления.

Предложение: выбрать одну семантику. Если нужна групповая, хранить направления группы в отдельной таблице `(org_id, posting_group_id, direction_id)`, заполнять её в `seal_group` и проверять через индекс. Если достаточно построчной, перевести SQLite на столбец `direction_id`, как в PostgreSQL. Это меняет правило доступа, поэтому решение за владельцем.

## 18. Списки взаиморасчётов без пагинации и с необязательными фильтрами

**Реализовано** в `4c08b22` и `2a53cb0`. Фильтры принимают необязательные `pageSize` (1..=1000) и `cursor`, курсор типизирован (`OpenItemCursor`, `CreatedCursor`, `AccountCursor`), `QueryPage.next_cursor` заполняется в обеих СУБД. Фильтр выбирает типизированный путь доступа (`OpenItemsAccess` и др.), а он один из статических запросов, где ведущий фильтр записан простым равенством. Добавлены индексы `fin_open_item_party_date_idx`, `fin_open_item_org_date_idx`, `fin_settlement_batch_org_created_idx`. На PG 19 (300 тыс. открытых позиций, 100 тыс. пакетов): весь список позиций 956 мс против 0,16 мс на страницу из 50, пакеты по позиции 11,2 мс против 0,15 мс. Без `pageSize` поведение прежнее. Балансы тоже переведены на типизированные запросы (`BalancesAccess`: по контрагенту, по периоду, вся книга) и частичный индекс `fin_journal_line_party_contract_idx` по `(org_id, party_id, contract_id, entry_id)` для строк с контрагентом. Баланс одного контрагента на 1,2 млн строк в PG 19: 51 мс против 0,14 мс, в SQLite на 600 тыс. строк: 362 мс против 0,3 мс (запрос по одному договору без контрагента индекса не использует и читает книгу целиком). Локальный FFI `read_metadata` отдаёт курсор любого списка через суффикс ключа `#page` (`{"data": …, "nextCursor": …}`), ключ без суффикса отвечает как раньше. Осталось только обновить Dart-клиент: сгенерированный мост здесь пересобрать нельзя. Ниже оставлено исходное описание.

`crates/aifina-rs/crates/aifina-store-pg/sql/settlement/queries/select_open_items_query.sql`, `select_batches_query.sql`, `select_allocations_view.sql` (и такие же в SQLite). Запросы возвращают все строки организации без `LIMIT`, а фильтры записаны как `($n::TEXT IS NULL OR col = $n)`. sqlx готовит запросы на сервере, и после пяти вызовов PostgreSQL может перейти на общий план, который для таких условий не использует индексы, то есть читает всю таблицу. `select_settlement_balances.sql` (теперь `balances_*.sql`) был устроен так же и при фильтре по контрагенту проходил все проводки книги.

Предложение: добавить keyset-пагинацию через уже существующий `QueryPage.next_cursor` (ключ `economic_date, id` или `created_at, id`) и собирать текст запроса только из заданных фильтров, либо держать отдельные запросы для частых сочетаний. Меняется контракт `SettlementQuery`, поэтому это отдельная карточка.

## 19. Лишнее обращение к БД при каждой выдаче соединения из пула

**Реализовано** в `9932595`. Проверка `SELECT now() = statement_timestamp()` перенесена в `after_release` и выполняется в фоновой задаче возврата, а не на пути запроса. Собственный ping sqlx при возврате незакрытую транзакцию после отменённого `begin_with` не обнаруживает, поэтому проверка оставлена. Тест `connection_cancellation` на PG 19 проходит. Нагрузочный тест с отменами не проводился. Ниже оставлено исходное описание.

`crates/aifina-rs/crates/aifina-store-pg/src/pool_factory.rs`, `before_acquire`. Перед каждой выдачей соединения выполняется `SELECT now() = statement_timestamp()`, чтобы отбросить соединение с незакрытой транзакцией (гонка отмены sqlx #4423). Это ещё одно обращение к серверу на каждый запрос HTTP.

Предложение: перенести ту же проверку в `after_release`. Тогда соединение проверяется при возврате в пул, вне пути запроса. Простаивающее соединение не может открыть транзакцию само, так что защита сохраняется. Это настройка защиты от известной гонки, поэтому её стоит проверить нагрузочным тестом с отменой запросов и согласовать.

## 20. Кэш подготовленных выражений SQLite выключен

**Реализовано** в `31a8092`. Включена функция `cache`, горячие статические запросы проводки, взаиморасчётов, периодов, наборов измерений, чтения метаданных и FX-базы переведены на `prepare_cached`. Динамический SQL и разовые запросы миграций оставлены на `prepare`. Добавилась транзитивная зависимость `hashlink 0.12.2`, у `sqlx-core` уже есть `hashlink 0.11.1`, поэтому в lock-файле теперь две версии. Ниже оставлено исходное описание.

`crates/aifina-rs/Cargo.toml`, `rusqlite` подключён с `default-features = false` без функции `cache`, поэтому `prepare_cached` недоступен. Каждый вызов `execute`, `query_row` и `prepare` заново разбирает SQL, в том числе длинные запросы проводки (`insert_group.sql`, `insert_lines.sql`) и проверки периодов на каждой операции.

Предложение: включить функцию `cache` (добавит зависимость `hashlink`, нужна проверка `cargo deny`) и перевести горячие пути записи и чтения на `prepare_cached`. До этого в циклах выражение готовится один раз вне цикла, как сделано в `adapters/metadata/balances.rs`.

## 21. Воспроизводимость RU WASM и подпись издателя

Эталонный компонент из артефакта `ru-wasm-component` имеет SHA-256 `bcaacaef4df0c1cea2a32cbb03d64ea447090e66be13b712e6d40ae115b4c6b3`. Байты совпали в запусках GitHub Actions `48297931003` и `48301720236` и при независимой сборке Rust 1.99.1 под Linux. Для воспроизведения смонтируйте checkout по пути `/home/runner/work/aifina/aifina`, задайте `CARGO_HOME=/home/runner/.cargo` и из checkout выполните:

```bash
cargo +1.99.1 build --manifest-path crates/aifina-rs/Cargo.toml --locked \
  --release --target wasm32-wasip2 -p aifina-pack-ru-wasm
```

Пути исходников входят в компонент. У членов за пределами корня Cargo от пути также зависит идентификатор крейта. Обычная сборка из произвольного worktree и одна лишь замена путей через `--remap-path-prefix` давали другие байты.

В канале development три федеральных рецепта в `packs/ru/atcp/baseline/releases.json` используют эталонный компонент. Команда `build_atcp_pack --pack ru` пересобирает архивы и их тестовые подписи, а `--pack ae` обновляет общие TUF-метаданные второго репозитория. Обе поставки проверяются с `--verify-reproducible`.

В канале stable подпись покрывает все канонические байты `packs/ru/atcp/manifest.jcs.json`. Для согласованной переподписи `pack.ru.vat.2026` версии `2026.9.0` меняется только поле `wasm_module_sha256`. SHA-256 подготовленных 1455 байт манифеста равен `042af6776093a9bfbaef36fedf67c07ef52e0eb303741562fd1296edb06b45d3`. Издатель передаёт отсоединённую подпись Ed25519 (64 байта) для `manifest.jcs.sig`; открытый ключ задан в `RU_PACK_PUBLISHER_PUBKEY_HEX`. Манифест и подпись устанавливаются вместе, после чего нужен полный CI на новом коммите.

## 22. Плавающая точка в публичном контракте `OklchColor`

`crates/aifina-rs/crates/aifina-partners/src/oklch_brand_compiler.rs`. Расчёт OKLab/OKLCH требует кубических корней и степеней гаммы sRGB, точного целочисленного аналога у них нет. Поэтому для этого файла в `aifina-ci` (L01) сделано узкое исключение по одному пути, закреплённое тестом. Но `OklchColor { l, c, h: f64 }` и константы `f64` публичны и уходят в сериализацию. По `P7.4` в контракте должно быть 0 float.

Предложение: держать `f64` только внутри модуля. Наружу отдавать десятичные строки фиксированной точности (как в DTCG `oklch(0.550 0.220 27.0)`) или целые доли (`l` и `c` в 1/10000, `h` в 1/100 градуса). После этого исключение L01 можно сузить до приватных функций или убрать.

## 23. Две версии `quick-xml` в собственных крейтах

Наши крейты используют `quick-xml 0.41`, а `calamine 0.39` и `plist` тянут `0.42`. Переход на `0.42` ломает API: имена тегов и атрибутов стали `&str`, `xml10_content()` возвращает `Cow<str>` без `Result`. Затронуты `aifina-xml-xsd` (`afmig_unpacker/enterprise_data.rs`, `enterprise_data_stream.rs`) и, вероятно, `aifina-crypto-gost`, `aifina-parser-sandbox`, пакет RU и `configs/payroll`. Отдельно `typst 0.15.1` тянет `quick-xml 0.38` с RUSTSEC-2026-0194/0195. Это закрыто адресным `ignore` в `deny.toml`, потому что версия `typst` закреплена спецификацией.

Предложение: отдельная карточка на переход на `0.42` с тестами парсеров на корпусе, затем убрать запись `quick-xml` из `skip` в `deny.toml`.

## 24. Два поколения RustCrypto и `ed25519-dalek 2`

`ed25519-dalek 2.2` держит `curve25519-dalek 4.1.3` (RUSTSEC-2026-0620, ошибка только в бэкенде AVX-512, который в 4.x включается лишь на nightly; закрыто адресным `ignore`). Он же держит `digest`, `sha2`, `hmac` и `rand_core` поколения 0.10/0.6. Наши крейты пользуются `sha2 0.10` и `hmac 0.12`, а `sqlx`, `lopdf`, `rmcp` уже на `0.11/0.13`. Из-за этого в графе около двадцати пар дублей (`skip` в `deny.toml`).

Предложение: перейти на `ed25519-dalek 3` (`curve25519-dalek >= 5.1`) и RustCrypto 0.11 одной карточкой во всех крейтах подписи (около 15 крейтов), затем удалить `ignore` для RUSTSEC-2026-0620 и сократить `skip`.

## 25. `comemo::evict(0)` из спецификации не вызывается

`plan/specs/v2/01` требует `comemo::evict(0)` после каждого тома PDF, чтобы расход памяти был стабильным. В коде вызова нет. Зависимость `comemo 0.4` у `aifina-render` была неиспользуемой и удалена. `typst 0.15.1` работает на `comemo 0.5`, так что вызов через `0.4` не очищал бы кэш Typst.

Предложение: если сегментация томов нужна, вызывать `comemo::evict` версии, которую использует `typst` (`0.5`), и добавить тест на рост памяти при многотомном рендере.

## 26. Клиент на Flutter не отформатирован

`dart format --output=none --set-exit-if-changed` находит 23 файла в `apps/aifina-client`. Шаг формата пока не включён в CI, а `flutter analyze --fatal-infos --fatal-warnings` уже обязателен.

Предложение: одним коммитом прогнать `dart format`, когда параллельных правок клиента нет, и включить проверку в задачу `lint (flutter)`.

## 27. Набор инструментов Rust

В репозитории закреплён `1.99.1`, последняя стабильная версия `1.100.1`. CI берёт версию из `crates/aifina-rs/rust-toolchain.toml`, поэтому переход сводится к правке одного файла и `rust-version` в `[workspace.package]` и `aifina-libsqlite3-sys`, после чего нужен полный прогон clippy.

## 28. `aifina-client-bridge` зависит от HTTP-сервера `aifina-api`

Встроенный MCP-транспорт нативного клиента (`mcp_loopback.rs`) использует из `aifina-api` типы `McpServices`, `AuthzSemanticQuery` и `AuthzRuntime`. Он также создаёт `assistant_provider::AssistantHost` и вызывает `assistant_provider::recover`. Обработчик команд моста обращается к `copilots::legal_registry`. Через обычную зависимость от API в сборку моста попадают axum и tower. Правило R1 пропускает эту связь, поскольку у обоих крейтов нет ранга.

Предлагается выделить общее ядро MCP в `aifina-mcp`. HTTP-обработчики, которые используют `ApiState` и `wire::jcs_*_response`, останутся в API. Для общих проверок доступа потребуется отделить код авторизации от `partner_runtime` и `adapters::metadata`. Чтобы убрать обычную зависимость моста от API, нужно также решить, где оба хоста будут получать провайдер ассистента и обработчик юридического реестра. Тест `legal_evidence_smoke` сможет подключать `ApiState`, `BearerSession` и `build_router` через dev-зависимость. После согласования границ владельцем и переноса кода R1 сможет запрещать обычную зависимость моста от API.

## 29. Цикл dev-зависимостей `aifina-testkit` ↔ `aifina-store-pg`

Для интеграционных тестов `aifina-store-pg` подключает `aifina-testkit` с флагом `pg`. Этот флаг включает обратную зависимость от `aifina-store-pg`, откуда `metadata_database` берёт DDL и функцию миграции (коммит `159c017`). Cargo допускает цикл через dev-зависимость. При запуске `cargo test --lib` тестируемый крейт и библиотека, доступная через testkit, собираются отдельно. Юнит-тесты store-pg используют из testkit сценарии без типов store-pg.

Предлагается перенести `apply_dp_ddl` и `seed_pg_org_and_accounts` в модуль `aifina-store-pg` за флагом `test-support`. Интеграционным тестам API и store-pg нужен доступ к этому модулю. После переноса можно удалить флаг `pg` и его зависимости `aifina-store-pg` и `sqlx` из testkit.

## 30. Чтения периодов: N+1, фильтры и пагинация реестра НДС

**Реализовано** в ветке `perf/db`. `fin.vat_register` работал по схеме `($n IS NULL OR col = $n)`, как до #18: в общем плане PostgreSQL читал весь реестр. Теперь `VatRegisterFilter.access()` выбирает один из трёх статических запросов (по документу, по кварталу, весь реестр), добавлен индекс `fin_vat_register_period_idx (org_id, vat_period, created_at_ms, id)`, а необязательные `pageSize` и `cursor` дают постраничное чтение (локальный FFI: ключ `fin.vat_register#page`). Чтение `fin.tax_amended_delta` делало по запросу связей на каждую дельту, теперь один запрос на документ. Измерения на PG 19 (1 млн записей реестра, 20 кварталов): по документу 74–95 мс против 1,3 мс, квартал целиком 82–86 мс против 0,49 мс на страницу из 500 строк, 200 дельт одного документа: 201 запрос против 2 (на локальном сокете 14–27 мс против 2 мс, по сети разница на порядок больше). Без `pageSize` ответ прежний.

Как искали: на свежей PG 19 прогнали `EXPLAIN (GENERIC_PLAN)` по всем статическим запросам `aifina-store-pg` с отключёнными seq scan. Запросов без подходящего индекса не нашлось, остальные находки ниже.

Осталось, нужен редизайн:
- `sync_account_org_quotas_cp_and_pod_for_scope` (`licensing/state_cp.rs`) открывает транзакцию с собственным контекстом RLS на каждую организацию аккаунта ради одного `EXISTS`. Одним запросом это не свернуть: `lic_close_run_admission` защищена RLS по организации в базе пода, поэтому нужен отдельный признак `has_open_close_run` в контрольной плоскости (`cp_tenant_placement`) или запрос под ролью с обходом RLS.
- Запись PII-хранилища (`pii_vault_*/mutations.rs`) вставляет ключи, шифртексты и слепые индексы по одной строке. Число строк на субъекта мало и ограничено, поэтому пакетная вставка выигрыша не даёт; вернуться, если появится массовый импорт.
- Остальные чтения реестров и журналов без `pageSize` возвращают всё. Ключевые курсоры стоит добавлять по мере роста объёмов вместе с изменением FFI-контракта и Dart-клиента.
