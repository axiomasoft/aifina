# Резюме передачи в FlexCRM (FlexCRM Adoption Handoff — Актуализировано по итогам Этапа 2)

> **Статус:** Замороженный контрактный документ Этапа 2 (заполняется точными тегами релизов `v0.1.x` на финише `W1-M8`).  
> **Жёсткое правило:** Репозиторий `~/projects/flexcrm` в течение всего Слоя 1 **НЕ редактируется (0 коммитов)**. Все общие пакеты гарантированно проходят транзитивный CI **`ZeroLaravelGate`** (`composer why illuminate/*` = 0 под `conflict: { "laravel/framework": "*" }`) и правило **`S21: Load zero vendor migrations`**, чтобы FlexCRM подключил их в `W2-08` без единого конфликта.

---

## 1. Финальная карта переиспользования для FlexCRM (`ADR-PL-01..08`)

| Компонент из `flexcrm/plan-root/` | Что готово после Слоя 1 AiFina (`W1-M1..W1-M8`) | Что останется сделать в FlexCRM (`W2-08`) |
|---|---|---|
| **Кросс-языковой фундамент и миграции (`S21`)** | **`axiomasoft/paritone` (`paritone-php` + `paritone-migrate-php`)**: `paritone-migrations.v1`, `ax_schema_migrations` (`schema_namespace` в PK), единая SQL `ax_schema_fingerprint()`, `identifier-registry.v1`, `Wire + Schema + Behavior` conformance. **0 `laravel/framework` / `illuminate/*`**, **0 `loadMigrationsFrom()`**! | Добавить в хостовый CLI `flexcrm migrations:import-vendor --verify` → `database/host-migrations.lock.json` и исполнение под прямой ролью `ax_migrator` |
| **Портал `flex1.ru` + OIDC SSO (без Laravel!)** | **`axiomasoft/portal-kit-core` (Layer 1) + `axiomasoft/portal-kit-oidc` (Layer 1.5, 0 Laravel!) + `@axiomasoft/portal-kit-ui` (Vue 3.5 + Nuxt UI v4 + `Themeply`)**: 9 коммерческих доменов, все 5 инвариантов FlexCRM (мультистрочная корзина, pre-reserved `instance_id`, `UNIQUE (origin_order_line_id)`, смена поддомена `prt_domains`, `S21`), 152-ФЗ JIT Consent Gate, EdDSA JWKS SSO + BFF (`__Host-*`, `Sec-Fetch-Site: same-origin`) | Написать тонкий **`FlexCrmPortalProfile`** (`<= 5` PHP-классов, формат `acc_<16hex>` строго внутри профиля) + `flexcrm/central-bridge` (`WireKernel`/`IntentWorker`) + CSS-бренд `Themeply` |
| **Двуязычный `Tariffler` и биллинг `Billium`** | `packages/tariffler` переведён на `paritone-migrations.v1` (37 таблиц `trf_*` без Laravel Blueprint и без `loadMigrationsFrom()`) + поведенческие векторы `spec/v1/behavior/`; `billium-rust` в режиме `legacy_adopt` (43 SQL не сломаны) + контракт `Draft→Accepted→Booked` `QuoteSnapshot` | В `W2-03`/`W2-08`: подключить pure-PHP **`axiomasoft/billium-client-php`** (0 Laravel, UDS `curl_share_init_persistent`) и декуплинг PHP-ядра `tariffler` от Illuminate |
| **Выделенная БД + Docker + Поддомены (`*.flexcrm.ru`)** | Подписанный Rust **`Host Deployer Agent`** (продукт-агностичные лейблы `axioma.*`!), Caddy `2.11.9+` wildcard DNS-01, `pgBackRest 2.60.1+` + PITR E2E, строгий порядок Саги `PLACEMENT → ENTITLEMENT → ADMITTED → READY` | Подключить существующий `TenantDatabaseCloner` / `compose.prod.yaml` ячеек FlexCRM (`crm`, `files`, `messenger`, `feed`, `ai`) |
| **Веб-стек и дизайн-система** | Единый стек **Vue 3.5 + TS 5.9 + Vite + Nuxt UI v4 + Tailwind v4 + `Themeply`** + выверенный `AxDataGrid` (`@tanstack/vue-table v9`, `CAP_PX=10M`, ESLint-бан `UTable`) | Переиспользовать токены `Themeply` и компоненты оболочки, сохраняя CRM-экраны `flexcrm/design/` |
| **Магазин расширений и кабинет разработчика** | Работающий единый **`PubHub`** (загрузка, модерация SoD, Ed25519/TUF, `deliveries`, `install_receipts`, отзыв) + клиент в `portal-kit` | Подключить канал `flexcrm` (`native_vertical`, `VerticalHost`, `InstallAppAction`) |
| **Интеграция «Бухгалтерия AiFina в сделке FlexCRM»** | В `apps/aifina-web` собран отдельный **Vanilla TS + Shadow DOM + `adoptedStyleSheets`** Web Component **`<aifina-deal-invoices>` (`<= 25 KiB gzipped`, 0 Vue runtime!)** + `X-Sibling-Token` + `aifina.federation.*` | Включить вкладку счетов/актов/светофора 54.1 в карточке сделки FlexCRM по согласию компании |

---

## 2. Чеклист версий при передаче в FlexCRM (заполняется в `W1-M8`)

- [ ] `axiomasoft/paritone-php` + `axioma/paritone-migrate-php` — `v0.1.x` (транзитивный `ZeroLaravelGate` GREEN на PHP 8.6)
- [ ] `axiomasoft/portal-kit-core` + `axiomasoft/portal-kit-oidc` — `v0.1.x` (транзитивный `ZeroLaravelGate` GREEN на PHP 8.6)
- [ ] `@axiomasoft/portal-kit-ui` + `@themeply/vue` — `v0.1.x` (Vue 3.5 + Nuxt UI v4)
- [ ] `axiomasoft/tariffler` — `v0.1.x` (`paritone-migrations.v1`, 0 `loadMigrationsFrom()`)
- [ ] `axiomasoft/pubhub` + `pubhub-client` — `v0.1.x`
- [ ] `axiomasoft/billium-rust` — подтверждённый релиз с `QuoteSnapshot` (в `W2-03`: pure-PHP `billium-client-php`)
- [ ] `<aifina-deal-invoices>` (Vanilla TS Shadow DOM, `<= 25 KiB gzipped`) + `aifina.federation.*`
