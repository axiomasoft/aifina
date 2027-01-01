# Архитектурный аудит и backlog: AiFina Platform, AiFina SDK, ERP SDK

> **Статус документа: в работе.** Этап 1 (`axiomasoft/aifina`) завершён, далее: этап 2 (`axiomasoft/aifina-sdk`), этап 3 (`axiomasoft/erp-sdk`), этап 4 (синтез).
> Точка продолжения: этап 2, публичная поверхность `aifina-sdk` и доступ обработчиков к доменным портам.

## Ревизии

| Репозиторий | HEAD аудита | Ревизия, потребляемая `aifina` |
| --- | --- | --- |
| `axiomasoft/aifina` | `076a4812e437ad20373cdca906612abea71187c6` | - |
| `axiomasoft/aifina-sdk` | `70b1bf3cdc1b5daf63ed6b47b749296d792cb4ea` | `a897445d32dbe5f5c730aa91738de70853ac1640` |
| `axiomasoft/erp-sdk` | `511958736b763bfd4de1c0f1e07f78c2e8297cb6` | `566fd3b2f120630af99c66054b5a91832f04d136` |

## Находки этапа 1 (предварительный перечень, CONFIRMED по статическому анализу)

1. Production-сервер PostgreSQL хранит доменные данные SDK во временной SQLite: `crates/api/src/sdk_domain_adapters.rs:34-40`, `crates/api/src/sdk_host.rs:515`, `crates/api/src/router/bootstrap.rs:237-250`.
2. `/api/v1/sdk/documents/{doc}/{id}/post` обходит `DocumentLifecycleEngine`, posting hooks и согласование, движения регистров берутся из тела запроса: `crates/api/src/routes/sdk_extensions.rs:1089-1175`.
3. PATCH/DELETE универсальных объектов не проверяют статус документа; содержимое не проверяется по метаданным: `crates/store-pg/src/sdk_adapters/metadata_ddl.rs:330-887`.
4. WASM-плагин одной организации загружается в общий процессный host: `crates/api/src/routes/sdk_extensions.rs` (`load_wasm_plugin_http`).
5. Доставка событий и запуск scheduled jobs для модулей SDK не завершены: `crates/server/src/workers/{outbox_relay_worker,scheduled_jobs_worker}.rs`.
6. Способности (abilities) и entitlements модулей нельзя выдать вне тестов: `crates/api/src/sdk_host.rs:62-101`.
7. Сосуществуют несколько несвязанных моделей расширения: нативный SDK, Studio IR/`.afpkg`, `ext_plugin`, динамический WASM.
8. Подписанная установка пакетов (`CapabilityTokenStore::install`) не имеет production-вызова.
9. Web-рендерер расширений SDK не подключён к оболочке `apps/aifina-web`.
