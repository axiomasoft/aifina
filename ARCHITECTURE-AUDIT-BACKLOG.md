# Архитектурный аудит и backlog: AiFina Platform, AiFina SDK, ERP SDK

> **Статус: в работе.** Этапы 1-3 завершены. Точка продолжения: этап 4, синтез, целевая архитектура и backlog.

| Репозиторий | HEAD аудита | Ревизия, потребляемая `aifina` |
| --- | --- | --- |
| `axiomasoft/aifina` | `076a4812e437ad20373cdca906612abea71187c6` | - |
| `axiomasoft/aifina-sdk` | `70b1bf3cdc1b5daf63ed6b47b749296d792cb4ea` | `a897445d32dbe5f5c730aa91738de70853ac1640` |
| `axiomasoft/erp-sdk` | `511958736b763bfd4de1c0f1e07f78c2e8297cb6` | `566fd3b2f120630af99c66054b5a91832f04d136` |

## 5. AiFina Product Audit

Ревизия: `aifina@076a481`. Пути даны от корня `axiomasoft/aifina`. Все находки CONFIRMED статически, если не указано иное.

### 5.1. Что уже работает в production-композиции

- Команды и запросы нативных модулей SDK доходят до шин host через общий маршрут метаданных: `crates/api/src/adapters/metadata.rs:329`, `:481`.
- MCP-инструменты модулей видны и вызываются: `crates/api/src/mcp/mod.rs:221-357`.
- Навигация и провайдеры поиска модулей участвуют в UI-схеме: `crates/api/src/routes/ui_schema.rs:132-138`, `:321`.
- Studio (`.afpkg`, IR `axioma.ir.bundle.v2`) публикует ревизии схем по организациям в основную базу: `crates/docs/src/adapters/studio_revision.rs:51-55`.
- Композиция модулей останавливает запуск при ошибке: `crates/server/src/main.rs:164` вызывает `apply_checked`.

### 5.2. Находки

**A1. Данные SDK живут во временной SQLite даже на сервере PostgreSQL (P0).** `assemble_pg_state` строит `ApiSdkRuntime` (`crates/api/src/router/bootstrap.rs:237-250`), тот вызывает `register_default_domain_ports` → `SqliteSdkAdapterBundle::open_temp()` (`crates/api/src/sdk_domain_adapters.rs:34-40`, `crates/store-sqlite/src/sdk_adapters/mod.rs`). Это база во временном каталоге со случайным ключом, который нигде не сохраняется. `attach_pg_domain_bundle` (`crates/api/src/sdk_host.rs:515`) и `attach_sqlite_domain_bundle` (`:528`) вне тестов не вызываются. Следствие: записи через `/api/v1/sdk/*` подтверждаются кодом 201 и исчезают при перезапуске, реплики расходятся, резервное копирование и RLS их не охватывают.

**A2. Проведение документа обходит доменную логику (P0).** `post_document` (`crates/api/src/routes/sdk_extensions.rs:1089-1175`) сам собирает `PostingTransaction`, берёт `accumulationDeltas` и `economicDate` из тела запроса и подставляет дату `2026-01-01`. `DocumentLifecycleEngine`, posting hooks и согласование не вызываются; `commit_atomic` (`crates/store-pg/src/sdk_adapters/mod.rs:1611`) закрытый период не проверяет. `unpost_document` не сторнирует журнал. Пользователь с правом `Post` может записать произвольные движения регистра.

**A3. Хранилище не защищает статус документа (P0).** `doc_transition_status` (`crates/store-pg/src/sdk_adapters/ops.rs:389-421`) обновляет статус без предиката по версии и без проверки допустимости перехода. `doc_save_draft` перезаписывает содержимое проведённого документа. `sdk_object_patch` и `sdk_object_delete` (`crates/store-pg/src/sdk_adapters/metadata_ddl.rs:672`, `:825-887`) статус не проверяют: проведённый документ можно изменить или физически удалить, оставив движения без источника.

**A4. WASM-плагин одной организации попадает в общий процесс (P0).** `load_wasm_plugin_http` (`crates/api/src/routes/sdk_extensions.rs`, вызов на `:1590`) требует только прав организации `plugin.org.enable` или `studio.package.publish_prod`. Байты не подписаны, список разрешений и `fuelBudget` задаёт вызывающий, модуль регистрируется в общем `AifinaHost` с org `"global"` (`crates/api/src/wasm_bridge.rs:424`) и уровнем доверия `Verified` (`:443`). Песочница Wasmtime ограничивает ресурсы, но не область видимости: команды, метаданные и навигация плагина появляются у всех арендаторов процесса.

**A5. Параллельная плоскость данных (P1).** Даже PG-адаптеры SDK пишут в собственные `sdk_documents`, `sdk_journal_entries`, `sdk_parties`, `sdk_accounts` и другие таблицы (`crates/store-pg/src/sdk_adapters/schema.rs`). Связи с основными таблицами главной книги, документов и контрагентов поиском не найдено. Проводки расширений не попадут в баланс, закрытие периода и отчётность продукта, а встроенные справочники не видны модулям.

**A6. Идемпотентность SDK-мутаций не переживает перезапуск (P1).** `run_cas_mutation` (`crates/api/src/routes/sdk_extensions.rs:298`) использует координатор в памяти процесса (`crates/api/src/idempotency/mod.rs`). Обычные команды идут через `dispatch_idempotent_command` (`crates/api/src/router/command_dispatch.rs:82`) с фиксацией квитанции в PostgreSQL.

**A7. Содержимое объектов не сверяется с метаданными (P1).** `sdk_object_create` (`metadata_ddl.rs:330`) принимает любые поля; маршрут проверяет только право записи поля (`validate_write_fields`, `sdk_extensions.rs:218-236`). Отсутствующие значения заменяются на `2026-01-01` (`:387`) и `RUB` (`:392`).

**A8. Списки теряют строки (P1).** `sdk_object_list` сначала применяет `LIMIT` (не более 200), затем фильтрует в памяти. Курсора, сортировки и фильтров по полям нет. Строка за пределами первой выборки не находится.

**A9. Схемы модулей не продвигаются (P1).** `promote_metadata` и `promote_metadata_pg_admin` (`crates/api/src/sdk_host.rs:587`, `:616`) не имеют production-вызова. Если они выполнятся, `sdk_object_*` всё равно читает и пишет JSON в `sdk_documents`/`sdk_custom_catalogs`, а не физические таблицы. Дополнительно DDL выдаёт права на все таблицы схемы `public` (`metadata_ddl.rs:278`).

**A10. События не доходят до подписчиков (P1).** Рабочий процесс relay получает `NoopWsDispatcher` с пустым списком подписчиков (`crates/server/src/workers/outbox_relay_worker.rs`), помечает событие доставленным и рассылает его только в WebSocket. `event_bus().publish` вызывается из одного места (`crates/api/src/sdk_ecosystem_adapters.rs:613`), поэтому события основного ядра модулям тоже не приходят.

**A11. Задания по расписанию не запускаются (P1).** `crates/server/src/workers/scheduled_jobs_worker.rs`: `spawn` регистрирует задания, затем цикл только спит. `run_slot` не вызывается. `Cron` и `ManualOnly` превращаются в интервал 300 с, идентификатор модуля угадывается по префиксу ключа, ошибка регистрации отбрасывается.

**A12. Права модулей нельзя выдать (P1).** `grant_module_ability` и выдача entitlement (`crates/api/src/sdk_host.rs:62-101`) вызываются только тестами и хранятся в памяти. Production-набор строится из статического `ABILITY_CATALOG` (`:113`). Даже первичные модули объявляют отсутствующие в каталоге способности: `construction.act.post`, `holding.consolidation.run`, `payroll.pii.read`.

**A13. Объявления без потребителя (P1).** Вне тестов не вызываются `lifecycle_engine`, `posting_hooks_for`, `period_close_hooks`, `assistant_context_providers`, `data_import_sources`, `run_sdk_consolidation_hooks`. `get_form` (`sdk_extensions.rs:1370`) строит форму заново и игнорирует объявленную. `ApprovalGraph` модуля enterprise (`configs/enterprise/src/sdk_module.rs:134`, `:183`) не исполняется.

**A14. Подписанная установка недоступна (P1).** `install`, `install_and_notify`, `revoke` (`crates/api/src/routes/reghub/store.rs:187`, `:212`, `:254`) не имеют production-вызова и HTTP-маршрута, а production-конструктор задаёт `key: None` (`:118`). Сама схема проверки в `crates/reghub/src/delivery.rs` сильная: две подписи, хеш, совместимость, права по организациям, поколения отзыва.

**A15. Отзыв модуля не останавливает его (P1).** `ApiSdkRuntime::apply_module_epoch` (`crates/api/src/sdk_host.rs:719`) не вызывается в production и обновляет только карту в памяти, а не одноимённый метод `ModuleHost`, который блокирует шины.

**A16. Четыре несвязанные модели расширения (P1).**

| Модель | Авторская форма | Где исполняется | Что не замкнуто |
| --- | --- | --- | --- |
| A. Нативный модуль SDK | Rust, `AifinaModuleBuilder` | общий `AifinaHost` | требует пересборки host, данные в `sdk_*` |
| B. Studio IR `.afpkg` | `addon.json` | `studio_schema_*`, `cst_*`, по организациям | нет выявленных команд изменения и удаления записи; `postingRules` проверяются при публикации, исполнитель для них не найден (PARTIAL) |
| C. `ext_plugin` / `ext_plugin_org` | WASM `aifina:docs/doc-posting-hook@1.0.0` | транзакция проведения основного ядра | вне тестов таблицы никто не заполняет |
| D. Динамический WASM | WASM `aifina:sdk/plugin@1.0.0` | общий `AifinaHost` | не сохраняется, нет подписи и изоляции |

**A17. Входящие webhooks всегда отвергаются (P1).** Секрет задаёт только тестовый `set_webhook_secret` (`sdk_host.rs:653`); маршрут без секрета отвечает отказом (`sdk_extensions.rs:762`). Inbox находится в памяти.

**A18. Web-рендерер модулей не подключён (P1).** `apps/aifina-web/src/extensions/SdkExtensionHost.vue`, `SdkDynamicForm.vue`, `SdkDynamicList.vue`, `SdkDynamicReport.vue` импортируются только тестами и друг другом. `Shell.vue:16` принимает необязательный `sdkExtensions`, который production-вход не передаёт. Во Flutter-клиенте и `client-bridge` поддержки модулей SDK нет.

**A19. Композиция требует пересборки (P1).** Базовые модули перечислены в коде дважды (`crates/server/src/composition.rs`), `main.rs` не передаёт дополнительных. Модули включаются на весь процесс, а не на организацию.

**A20. Зависимости направлены наружу (P2).** `store-sqlite` зависит от `aifina-config-*` и `aifina-pack-ru-wasm` (`crates/store-sqlite/Cargo.toml:20-25`), `store-pg` от `aifina-config-*` и `store-sqlite` (`crates/store-pg/Cargo.toml:17-19`, `:49`). Схемы `ru.inn` и подобные зашиты в общий адаптер (`crates/store-pg/src/adapters/metadata/mod.rs:22-34`). Это расходится с законом 5 из `AGENTS.md`.

**A21. Доверие UI-каталога самоподтверждаемое (P2).** Сервер подписывает каталог ключом, созданным при запуске, отдаёт открытый ключ в том же ответе и всегда указывает `trustTier: "first_party"` (`sdk_extensions.rs:699`).

**A22. Наблюдаемость ограничена журналами (P2).** В `crates/server` и `crates/api` не найдено экспортёра метрик или трассировки; диагностики по модулю нет.

### 5.3. Расхождения документации с кодом

- `crates/server/src/production.rs` заявляет отсутствие адаптеров `InMemory*`, но SDK host получает `InMemoryOutboxPort`, `InMemoryInboxPort` и `InMemoryIdempotencyStore` (`crates/api/src/sdk_host.rs:381-389`).
- `AGENTS.md` требует строковый `minor`, а CRUD читает `totalMinor` как JSON-число.
- `AGENTS.md` требует проводить все записи через `CommandBus`, а CRUD и проведение SDK вызывают адаптеры напрямую.

## 6. AiFina SDK Audit

Ревизии: HEAD `70b1bf3`, потребляется `a897445`. Строки даны по HEAD.

### 6.1. Реальная роль

SDK не содержит драйверов баз данных и HTTP. Он даёт построитель модулей (`crates/sdk/src/builder.rs`), host (`crates/sdk/src/host.rs`), метаданные, доменные порты, движок документов и чистые расчётные движки. Граница с платформой проведена верно: хранилище и транспорт реализует `aifina`.

### 6.2. Сильные стороны

- Один типизированный `AifinaModuleBuilder` покрывает каталоги, документы, регистры, формы, отчёты, права, команды, события, задания и MCP.
- `PostingTransaction` (`crates/domain/src/extended.rs:199`) описывает атомарный набор эффектов: документ, журнал, регистры, связи, события.
- `register_aifina_module` проверяет слияние метаданных до изменения шин (`crates/sdk/src/host.rs:435-446`).
- `TestHost` и примеры `credit_limit_module.rs`, `procurement_solution.rs` показывают сквозной авторский сценарий.

### 6.3. Находки

**S1. Обработчик не получает сервисы и транзакцию (P1, CONFIRMED).** Обработчик создаётся до host, а `ModuleLifecycleCtx` и `ModuleRegistrar` сервисов не дают. Пример `crates/sdk/examples/credit_limit_module.rs` создаёт отдельный `ServiceContainer` и хранит данные в `Mutex<BTreeMap>`. Штатного пути «команда модуля → порт платформы → общая транзакция» нет.

**S2. Жизненный цикл документа не завершён (P1, CONFIRMED).** Движок проводит документ только из `Validated` или `Approved`, но операции перевода в `Validated`, `InApproval`, `Approved` в нём нет. В HEAD маршруты согласования передаются в движок, однако `approval_route_for` (`crates/workflow/src/engine.rs:127`) никто не вызывает.

**S3. Контракт фиксации не несёт ожидаемую версию (P0 вместе с A3, CONFIRMED).** В `PostingTransaction` нет ожидаемых версии и статуса ни в pin, ни в HEAD. Между чтением движком и фиксацией адаптером возможна гонка.

**S4. Нумерация не сохраняется (P1, CONFIRMED).** В HEAD `allocate_doc_number` (`engine.rs:158`) использует счётчик в памяти. Номер ставится только в возвращаемую запись и только если `number` пуст, а адаптеры `aifina` подставляют туда идентификатор документа. Обновление pin само по себе нумерацию не даст.

**S5. Часы движка не настроены (P2, CONFIRMED).** `with_clock` (`engine.rs:262`) host не вызывает, по умолчанию возвращается `0`. События движка получат нулевое время.

**S6. Два словаря событий (P2, CONFIRMED).** Движок выпускает `aifina.document.posted` (`engine.rs:390`), адаптеры `aifina` для той же фиксации выпускают `doc.posted`.

**S7. Ссылки проверяются не полностью (P2, CONFIRMED).** `build()` (`builder.rs:874`) не сверяет команды кнопок, способности, маршруты и целевые регистры. Ошибка проявляется во время работы.

**S8. Удаление модуля неполное (P2, CONFIRMED).** `AifinaHost::uninstall` (`host.rs:472`) вызывает внутренний host, но не чистит `HostExtensionsState`: метаданные, формы и hooks остаются.

**S9. Нет инструментов и шаблонов (P1, CONFIRMED).** `cli/` и `templates/` содержат только README с пометкой «Reserved». Клиент `clients/aifina-sdk-client` покрывает четыре группы endpoint.

**S10. Доверие объявляет сам модуль (P1, CONFIRMED).** `trust_tier()` (`builder.rs:324`) задаётся автором и не связан с проверкой подписи.

**S11. Деньги WASM-гостя не соответствуют wire-контракту (P2, CONFIRMED).** `PluginMoney::to_canonical_json` (`crates/wasm-guest/src/lib.rs`) пишет `minor` числом.

**S12. Дрейф версий (P1, CONFIRMED).** `versions.toml` указывает `erp-sdk@4f8a044b` и `aifina@455fb1e0`, фактически собираются другие ревизии. Требование SDK по умолчанию `>=0.1.0, <1.0.0` (`builder.rs:272`) совместимость не ограничивает.

**S13. Руководство обещает больше, чем работает (P2, CONFIRMED).** `docs/developer-guide.md` описывает HITL, импорт, задания, консолидацию, webhooks и формы как действующие в `aifina`; см. A10-A18.

### 6.4. Есть в HEAD, но не потребляется

`with_settings` с блокировкой периода `accounting.period_locked_through`, `with_numbering`, `derive_document`, `with_approval_routes`, учётные движки открытия, взаиморасчётов и закрытия периода, отчётные движки. Новые методы портов по умолчанию отвечают 501, поэтому повышение pin требует реализации в адаптерах. Это незавершённое принятие, а не отсутствие возможности.

## 7. ERP SDK Audit

Ревизии: HEAD `5119587`, потребляется `566fd3b`. Строки даны по HEAD; `kernel/runtime/src/outbox_relay.rs` в обеих ревизиях совпадает в проверенной части.

### 7.1. Реальная роль

Продуктово-нейтральная основа: примитивы, порты, авторизация, host модулей, шины, relay, планировщик, эволюция схем, Studio, лицензирование, marketplace, общая часть хранилищ. Готового сервера здесь нет, и это верная граница.

### 7.2. Сильные стороны

- `ModuleHost` (`kernel/runtime/src/host.rs`): SemVer, топологический порядок, явные состояния, `apply_module_epoch` сразу на всех шинах.
- `ServiceContainer` с порядком `Config > Module > Default` (`kernel/runtime/src/di.rs:73`).
- `EventRelayEngine` и `SchedulerRuntime`: аренда, fencing, повторы, DLQ.
- `schema_evolution.rs` в `platform/metadata`: классификация изменений и отказ для разрушающих.
- `TenantTx` в store-pg: установка контекста арендатора и проверка эпох модулей.
- `ModularAbilityRegistry` (`kernel/authz/src/capability.rs:155`) уже поддерживает динамические способности.

### 7.3. Находки

**E1. Relay теряет событие после неудачной доставки (P1, CONFIRMED).** `relay_once` (`kernel/runtime/src/outbox_relay.rs`) вызывает `try_claim` до `deliver`. Если доставка не удалась, событие уходит на повтор, но inbox уже занят: следующий проход считает его дубликатом и помечает доставленным. В `aifina` это обойдено копией цикла с `release_claim` (`crates/server/src/workers/outbox_relay_worker.rs`), которая закрывает ошибку, но не сбой процесса между захватом и доставкой.

**E2. Пакетная регистрация не атомарна (P2, CONFIRMED).** `register_batch` документирован как атомарный, но вызывает `register` по очереди и при ошибке выходит, оставляя обработчики уже обработанных модулей. Порядок запуска тогда не обновляется.

**E3. Сбой запуска останавливает host (P2, CONFIRMED).** `boot_all` прерывается на первом сбое и переводит модуль в `Failed`; повторно запускаются только `Registered` и `Stopped`. Операции остановки одного модуля и замены версии нет.

**E4. Команда без способности разрешена (P1, CONFIRMED).** `AuthzScopeMiddleware` (`kernel/runtime/src/command_bus.rs:246-268`) проверяет изоляцию и эпохи, но при `required_ability() == None` пропускает команду без предупреждения. `None` является значением по умолчанию для `Command::REQUIRED_ABILITY`.

**E5. Идемпотентность не связана с бизнес-транзакцией (P1, CONFIRMED).** `IdempotencyMiddleware` завершает квитанцию отдельно от эффектов обработчика. Сбой между ними даёт неопределённый результат.

**E6. Согласование есть только как модель (P1, CONFIRMED).** `ApprovalGraph` и `ApprovalInstance` (`platform/workflow/src/approval.rs:95`, `:258`) содержат шаги, отказ и SLA, но нет порта хранения, подбора исполнителей и интеграции с host.

**E7. Манифест не описывает поставку (P1, CONFIRMED).** `ModuleManifest` (`kernel/core/src/module.rs:198`) не содержит издателя, подписи, миграций и политики хранения данных. Эти сведения живут в отдельной модели `.afpkg`.

**E8. Две модели метаданных (P1, CONFIRMED).** `MetadataBundle` из `platform/metadata` и IR из `platform/studio` описывают каталоги, документы, регистры и отчёты независимо. Преобразователя между ними не найдено.

**E9. Эволюция без переименования и переноса данных (P1, CONFIRMED).** План различает добавление, удаление, расширение и несовместимость, но не имеет переименования и обработчика переноса.

**E10. Продуктовая семантика в нейтральном слое (P3, CONFIRMED).** `LegacyEntryPointSemantics::aifina_pinned_v1()` (`platform/licensing/src/state_machine/admission.rs:52`) и перечень владельцев псевдонимов в `kernel/core/src/wire_contract.rs:21` закрепляют потребителя в основе. Большинство остальных совпадений относится к комментариям и тестам.

**E11. HEAD добавляет четвёртый репозиторий (P1, CONFIRMED).** `Cargo.toml:195-197` подключает `axiomasoft/tenant@6f29e3f`. Следующее повышение версии затронет не только три аудируемых репозитория. `tenant` в аудит не входил.

### 7.4. Есть в HEAD, но не потребляется

`action_contract.rs`, `drilldown_codec.rs`, `numbering.rs` (чистый счётчик в памяти), `platform/org/src/onboarding.rs`, дополнения `tenant_tx`. Модуль `platform/workflow` между ревизиями не менялся.
