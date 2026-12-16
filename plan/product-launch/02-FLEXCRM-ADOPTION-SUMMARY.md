# Резюме передачи в FlexCRM (FlexCRM Adoption Handoff — Актуализировано по итогам Этапа 2)

> **Передача заблокирована.** На 15.12.2026 зафиксированы исходные ревизии из локальных репозиториев. Релизных тегов `v0.1.x` на этих ревизиях нет. Результаты проверок приведены в [отчёте приёмки](wave1/LAYER1-GREEN-REPORT.md).
> **Жёсткое правило:** Репозиторий `~/projects/flexcrm` в течение всего Слоя 1 **НЕ редактируется (0 коммитов)**. Для переносимых PHP-пакетов обязательны транзитивный CI **`ZeroLaravelGate`** (`composer why illuminate/*` = 0 под `conflict: { "laravel/framework": "*" }`) и правило **`S21: Load zero vendor migrations`** до подключения в `W2-08`.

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

## 2. Ревизии для передачи

Проверка по `git rev-parse HEAD`, `git tag --points-at HEAD` и `git describe --tags --always`. Для встроенного компонента указан последний коммит исходника и сборщика. Версии из манифестов приведены отдельно от тегов Git.

| Репозиторий и артефакт | SHA исходника | Версия и доступность |
|---|---|---|
| `paritone` · `axiomasoft/paritone-php`, `axioma/paritone-migrate-php` | `27d3e21acb84d6ad4e8f9cd86d5dfdab54638d93` | Контракт `v1`, Rust migrator `0.1.0`. У PHP-пакетов нет тега. |
| `portal-kit` · `axiomasoft/portal-kit-core`, `axiomasoft/portal-kit-oidc`, `@axiomasoft/portal-kit-ui` | `c856176b94b9e8e917425cabfa2200aa89da95b7` | Composer path задаёт `0.1.0`. UI помечен `private`. Тега нет. |
| `pubhub` · служба публикации и `axiomasoft/pubhub` | `9a34b34e57683eaba1185c95b504387c9ba4e945` | Cargo `0.1.0`, `publish = false`. Отдельного релиза `pubhub-client` нет. HTTP-клиент находится в `portal-kit/packages/laravel/src/Http/PubHub.php`. |
| `tariffler` · `axiomasoft/tariffler` | `371dcbd8b064215dd9c4cff34e74ed26997198d7` | `v0.1.0-11-g371dcbd`. Тег `v0.1.0` указывает на `dd76560b591eda93035de16e3e649688108efcab`, на 11 коммитов раньше. |
| `billium-rust` · `QuoteSnapshot` | `434971e30974d0a38cabc9eff06dc687fc8784d6` | Workspace `0.1.0`, тега нет. |
| `themeon` · `@themeply/vue` | `372e439983ee38db8832487272224a8c33db995c` | `0.1-10-g372e439`, пакет `0.0.0`. AiFina использует локальные архивы из `apps/aifina-web/vendor`. |
| `aifina` · `<aifina-deal-invoices>` | `06e5b3ecf168f90f9c5abc8b3be9c972e516e96a` | Встроенная сборка `pnpm --dir apps/aifina-web run build:embed`, 5 332 байта gzip при лимите 25 КиБ. Отдельного тега нет. |

При подготовке релиза сверить SHA каждого тега с проверенной ревизией. До публикации нельзя считать диапазон `^0.1` воспроизводимой ссылкой на эти изменения. Для PHP проверены установленные инструменты на PHP 8.4.28. Совместимость с PHP 8.6 требует отдельного прогона.
