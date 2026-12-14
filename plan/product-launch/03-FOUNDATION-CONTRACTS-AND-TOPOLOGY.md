# Основы архитектуры, живые контракты и топология экосистемы (Этап 1 проектирования)

> **Дата фиксации:** 2026-12-14  
> **Назначение:** Максимально полная инженерная основа («выжимка всего, что известно на 100% ДО получения 17 отчётов Deep Research `DR-01..DR-17`»). На Этапе 2 проектирования (следующая сессия после загрузки `deep-research/outputs/01..17`) поверх этих контрактов накладываются вердикты исследований и выпускаются финальные `ADR-PL-01..08` + карточки Волны 1.

---

## 1. Pre-Flight лист живых исправлений (День 1 старта Волны 1)

По результатам аудита живого кода (`HEAD 5ad81255` в `aifina`), следующие 7 технических разрывов подтверждены в файлах и должны быть закрыты в самом начале Волны 1:

| # | Место в живом коде | Фактическая проблема на 2026-12-14 | Точное исправление в Волне 1 | Веха |
|---|---|---|---|---|
| **F1** | `/home/vostrikov/projects/packages/erp-sdk` + `aifina/Cargo.toml:92-164` | `aifina` ссылается на `39` крейтов `../packages/erp-sdk/crates/axioma-*`, но локальный `erp-sdk` на коммите `7eefb9e` (8 дек, старая Dart-структура) — `cargo metadata` падает | Синхронизировать `erp-sdk` до ветки Rust v2 (коммит `>= 0443973`), зафиксировать SHA/тег в `plan/product-launch/`, подтвердить `cargo check` | `W1-M1` |
| **F2** | `deploy/oci/Containerfile.aifina-server` + `crates/aifina-server/src/main.rs:52` | Контейнер задаёт `ENV AIFINA_LISTEN_ADDR="0.0.0.0:8080"`, но `main.rs` читает `AIFINA_BIND_ADDR` (дефолт `127.0.0.1:8080` — недоступен снаружи контейнера!), плюс `Containerfile` не копирует `../packages/erp-sdk` | Исправить `ENV AIFINA_BIND_ADDR="0.0.0.0:8080"` и собрать корректный multi-repo build context (или vendor/workspace bundle с `erp-sdk`) | `W1-M2` |
| **F3** | `crates/aifina-api/src/middleware/authentication.rs:55` | `Bearer` токены проверяются только по тестовому in-memory `Mutex<HashMap<String, BearerSession>>` — нет production OIDC/JWKS и `/auth/login` | Заменить за интерфейсом `AuthVerifierPort` на production **EdDSA/Ed25519 JWT + JWKS** верификатор от `portal-kit` (с сохранением in-memory адаптера строго под `#[cfg(test)]`) | `W1-M2` |
| **F4** | `crates/aifina-store-pg/src/licensing/credits_types.rs:89` | `PgEntitlementStore::check_quota_for_org` для `max_concurrent_seats` падает в ветку `allowed: true, limit: i64::MAX` | Реализовать `SeatLeasePort` + контроль конкурентных мест (Облако и LAN) по итогам `DR-02` | `W1-M3` |
| **F5** | `crates/aifina-studio/src/adapters/persona.rs:20` + `apps/aifina-client/lib/src/ui_schema/af_form_renderer.dart` | `persona.rs` мапит только `2/8` персон (`owner`, `chief_accountant`); `AfFormRenderer` рисует интерактивно только `3/12` компонентов `UiSchemaV2` | Расширить маршруты на все `8` персон (`DR-10`), реализовать полноценный рендерер всех `12` компонентов `UiSchemaV2` в Flutter (`aifina_ui` Claude×Apple, `DR-07`/`DR-08`) и Vue 3.5 (`apps/aifina-web`, `DR-08`) | `W1-M4`, `W1-M5` |
| **F6** | `deploy/oci/Containerfile.aifina-web` + `apps/aifina-web/src/App.tsx:14` | `App.tsx` импортирует `../../../crates/aifina-studio/src/adapters/account_card.json` вне Docker-контекста; React-скелет (~2.4k LOC) не имеет CSS | При переходе на Vue 3.5 получать схемы строго с `aifina-api` / экспортированных JSON-артефактов в `apps/aifina-web/`, обновить `Containerfile.aifina-web` | `W1-M5` |
| **F7** | `crates/aifina-api/src/mcp/mod.rs:300-405` + `configs/catering/posting.rs` | Только `8/128` business MCP-тулов имеют обработчики (остальные отдают `-32601`); `configs/catering/posting.rs` осиротел вне workspace | Внедрить компактный слой универсальных/UI MCP-тулов (`DR-12`) поверх `CommandBus` + `SemanticQuery` + `UiManifestIndex`; осиротевший `configs/catering/posting.rs` либо перенести в `configs/enterprise`, либо удалить | `W1-M6`, `W1-M7` |

---

## 2. Реестр владения данными и префиксов таблиц (Zero-Collision Map)

Чтобы при кросс-пакетной разработке (`PHP` + `Rust`, общие и продуктовые БД) ни один пакет никогда не столкнулся по именам таблиц, префиксов ID или зон ответственности, фиксируется жёсткая карта владения:

| Репозиторий / Пакет | Язык(и) | Зона ответственности (Single Source of Truth) | Префиксы таблиц БД | Префиксы ULID | Контур БД |
|---|---|---|---|---|---|
| **`paritone` *(новый)*** | Spec + PHP + Rust | Стандарт миграций, JCS, Money wire, RFC 9457, Conformance Runner | `ax_schema_migrations` | — | Любая PG19 / SQLite |
| **`packman`** | PHP 8.4–8.6 (`core` без Laravel) | Модульность, плагины, конфиг, Doctor, `Packman\Schema` | `pkm_*` | — | Хостовая БД |
| **`azguard`** | PHP 8.4–8.6 / Laravel 13 | Права доступа и роли внутри PHP-порталов и админки | `azg_*` | `rol_`, `grt_` | БД Портала |
| **`tenant`** | PHP 8.4–8.6 (`core` + `postgres`) | Изоляция контекста PHP, физическое создание/клонирование/бэкап PG19 БД | `ten_*` | `ten_` | БД Портала / PG Cluster |
| **`tariffler`** | PHP 8.4–8.6 (+ Rust вердикт `DR-06`) | Битемпоральные планы, слоты, квоты, seat pools, sponsorship, снимки прав | `trf_*` | `trf_` | БД Портала (Central) |
| **`controllm`** | PHP 8.4–8.6 (+ Rust `CreditLease`) | Каталог LLM, роутинг, `subscription_quota`, бюджетный журнал токенов | `cllm_*` | `llm_` | БД Портала / Шлюза ИИ |
| **`billium-rust`** | Rust + `bridges/billium-laravel` | Деньги, AR-дебиторка, оплаты, счета, прорация, overage, MoR-выплаты | `bil_*` | `bil_`, `inv_`, `pay_` | Отдельная схема/БД Billium |
| **`portal-kit` *(новый)*** | PHP 8.4–8.6 (`core` + `laravel` + Vue UI) | Единый профиль (Покупатель + Разработчик), OIDC IdP, Заказы, Provisioning Saga, Реестр инстансов и поддоменов, Лицензии, Партнёрка | `prt_*` | `usr_`, `acc_`, `inst_`, `ord_`, `dom_` | БД Портала |
| **`pubhub`** | Rust/PHP (вердикт `pubhub/plan`) | Единый каталог решений, студии-издатели, сборка, модерация, выдача, квитанции, отзывы | `ph_*` (+ проекции `pubhub_*` в портале) | `vnd_`, `lst_`, `rel_`, `dlv_` | Отдельная БД PubHub |
| **`erp-sdk` (`axioma-*`)** | Rust (39 крейтов, `#![forbid(unsafe_code)]`) | Нейтральное ядро: `TenantTx` (PG19 FORCE RLS), `SQLite3MC`, `axioma-authz` (PDP/8 персон), `axioma-studio` (`UiSchemaV2`, `cst_*`), `axioma-licensing` (`.axlic`), `axioma-wasm-host`, `axioma-cli` | `sys_*`, `authz_*`, `lic_*`, `cst_*`, `plg_*`, `sync_*` | `org_`, `cst_`, `ext_`, `cmd_` | БД Продукта (Cloud PG19 / Box SQLite) |
| **`aifina`** | Rust (`crates/aifina-*`, `packs/*`, `configs/*`) + Flutter + Vue 3.5 | Бухгалтерия, налоги, банк, ЭДО, склад, ОС, ЗУП, СКД 2.0, `configs/enterprise`, клиентские оболочки и `aifina_cp` | `core_*`, `fin_*`, `doc_*`, `tax_*`, `ru_*`, `trs_*`, `stk_*`, `ast_*`, `pay_*`, `ent_*`, `cp_*` | `pty_`, `acc_`, `jrn_`, `doc_`, `tax_`, `stk_`, `ast_` | БД Клиента AiFina + `aifina_cp` |
| **`themeon` (`Themeply`)** | TypeScript + генераторы CSS/Dart | DTCG 2025.10 OKLCH дизайн-токены (`AiFina Atelier`) для Vue 3.5 и Flutter | — | — | Build-time / Runtime CSS & Dart |

---

## 3. Архитектурные границы взаимодействий (Контрактные швы v0.1)

```mermaid
flowchart LR
    subgraph ClientSide["Клиентская среда (Flutter Native / Vue 3.5)"]
        UI["Тонкий UI (UiSchemaV2 + AxDataGrid + AI Chat)"]
        LOC["Локальный контур (Опционально: SQLite3MC / LAN Hub)"]
    end

    subgraph PortalPlane["Управляющий контур (portal-kit PHP + Vue 3.5)"]
        IDP["OIDC IdP / SSO (Ed25519 JWKS)"]
        COM["Commerce (Tariffler + ControLLM + AzGuard)"]
        PRV["Provisioning Saga + Host Deployer"]
    end

    subgraph CoreServices["Критические Rust-сервисы и Экосистема"]
        BIL["billium-rust (AR / Платежи / MoR)"]
        PUB["PubHub (Каталог / Сборка / Модерация)"]
        AF["Cloud Инстансы AiFina (aifina-server + PG19 + *.aifina.ru)"]
        K_MCP["Cloud Knowledge MCP (Справка, 0 данных клиента)"]
    end

    UI -->|"1. OIDC PKCE / SSO"| IDP
    UI -->|"2. HTTPS / WS / Local FRB"| AF & LOC
    UI -->|"3. Справка (0 PII)"| K_MCP
    COM -->|"4. Подписанный billium-laravel"| BIL
    COM -->|"5. Выпуск .axlic / Снимок прав"| AF & LOC
    PRV -->|"6. БД PG19 + Docker + Route"| AF
    IDP -->|"7. Короткоживущий sub"| PUB
    PUB -->|"8. Подписанный релиз + Квитанция"| AF & LOC
    AF & LOC -->|"9. LLM-шлюз + Токены"| COM
```

### Пять жёстких правил межсервисных контрактов (действуют во всех ADR)
1. **Закон единственного владельца записи:** портал **никогда** не пишет напрямую в прикладные таблицы `fin_*`/`doc_*`/`tax_*` клиентской БД AiFina; клиентский инстанс **никогда** не пишет напрямую в `bil_*`/`trf_*`/`prt_*`. Связь идёт строго через подписанные контракты (`.axlic`, `OIDC JWT`, `Signed Wire`, `Transactional Outbox`, `PubHub Delivery API`).
2. **Закон `Zero Raw PII` в управляющих и облачных потоках:** в `billium-rust`, `PubHub`, `Cloud Knowledge MCP` и телеметрию лицензий не передаются ПДн сотрудников, ИНН контрагентов и проводки клиента.
3. **Закон единой денежной и временной семантики:** во всех JSON/HTTP/Wire контрактах между PHP, Rust, Flutter и Vue деньги — строго `{ "minor": "1250050", "currency": "RUB" }`, время — строго ISO-8601 UTC (`Z`), подписи — `PureEdDSA Ed25519` поверх `RFC 8785 JCS`, ошибки — `RFC 9457 Problem Details` с машинным `code` и полем `hint`.
4. **Закон `HumanActorProof`:** ни портал, ни ИИ-агент, ни сторонний модуль `PubHub` не могут обойти подтверждение живого человека для отправки платёжки в банк, подписания УПД/декларации УКЭП или отзыва МЧД.
5. **Закон обратимости и автономности (`INV-BILL-2` / `INV-REGC-9`):** падение портала `portal.aifina.ru` или `PubHub` или `Cloud Knowledge MCP` **никогда** не останавливает уже работающую локальную/LAN/облачную бухгалтерию клиента.

---

## 4. Канонический словарь коммерческих слотов и режимов (Черновик v0.1 для `DR-01` / `DR-03` / `DR-14`)

Чтобы `Tariffler`, `axioma-licensing` (`.axlic`), `configs/enterprise`, `ControLLM` и `portal-kit` говорили на одном языке без хардкода маркетинговых названий тарифов в ядре:

| Категория | Канонический ключ (`Plane C` / `Plane B`) | Назначение |
|---|---|---|
| **Ядро** | `app:accounting` | Базовая бухгалтерия и учёт (`AiFina Базовая`) |
| **Предприятие (мета-слот)** | `conf:enterprise` | Активирует платформенную надстройку «AiFina Предприятие» (расширенные справочники/процессы/SDK-расширяемость + базовые подсистемы) |
| **Отраслевые подсистемы** | `conf:trade_warehouse`, `conf:marketplace_sellers`, `conf:payroll_zup`, `conf:construction`, `conf:holding_vgo`, `conf:catering` | Гранулярные слоты отраслевых модулей (могут входить в пакет «Предприятие» или докупаться отдельно) |
| **Регуляторные обновления (ИТС)** | `regc:ru_federal`, `regc:ru_regional_<NN>`, `regc:tks_gateway` | Плоскость B (`.atcp` пакеты законов и шлюз ТКС) |
| **ИИ-контур (переключаемый)** | `addon:ai_subscription` *(лимит пакетом)* · `addon:ai_metered` *(по токенам / overage)* · `addon:local_ai_airgap` *(автономный On-Prem AI)* | Управляет доступностью панели чата и режимом биллинга в `ControLLM` |
| **Сторонние решения** | `pubhub:plg_<vendor>_<slug>` *(алиас обратной совместимости `reghub:plg_*`)* | Разрешение на запуск конкретного решения из `PubHub` |
| **Квоты** | `max_active_orgs`, `max_concurrent_seats`, `seat_mode` (`solo` / `lan_floating` / `cloud_named_or_concurrent`), `max_storage_bytes`, `monthly_ai_credits_minor`, `ai_overage_cap_minor` | Лимиты в `planeCTariffler.quotas`, единые для Облака и Коробки |

*(Финальная тарифная сетка, правила апгрейда и LAN-механика мест уточняются по итогам `DR-01` и `DR-02` на Этапе 2.)*

---

## 5. Устав исполнения Волны 1 (Анти-паралич / Anti-Overengineering Charter)

Чтобы на этапе разработки Волны 1 (`W1-M1 .. W1-M8`) не повторить 89-карточный марафон с многочасовыми ревью:

1. **Формат карточки вехи Волны 1:** ровно **1 компактный документ (`1.5–3 страницы`) на веху** (`plan/product-launch/wave1/W1-M1.md .. W1-M8.md`), содержащий: (1) цель и живой пользовательский сценарий, (2) точный список затрагиваемых пакетов/файлов, (3) 2–4 фиксированных контракта API/DDL/JSON, (4) **ровно 3–5 сквозных E2E-проверок приёмки**, (5) явный список «Что НЕ делаем в Волне 1 (отнесено в `W2-XX`)».
2. **Один проход прагматичного ревью:** блокирующими (`Blocker`) считаются **только** нарушения L0-законов (деньги/float, RLS/утечка между тенантами, обход `HumanActorProof`/лицензий, падение E2E-приёмки, поломка `flexcrm`). Запрещено заворачивать MVP-веху из-за краевых фич Волны 2.
3. **Scoped-проверки на каждой вехе:** только затронутые крейты/пакеты (`cargo clippy/test -p <touched>`, `phpstan`/`phpunit`, `flutter analyze/test`, `tsc --noEmit`/`vitest`). Полная сквозная приёмка экосистемы — на финише `W1-M8`.
4. **Железное правило границы:** до завершения `W1-M8` в `~/projects/flexcrm` ровно `0` коммитов; все изменения для будущего переноса фиксируются в [`02-FLEXCRM-ADOPTION-SUMMARY.md`](02-FLEXCRM-ADOPTION-SUMMARY.md).
