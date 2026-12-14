# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Multi-Product SaaS Platform & Modular PHP Architecture Specialist, проектировавший переиспользуемые портальные конвейеры уровня **Atlassian Admin / JetBrains Account / Zoho One / Bitrix24** на базе чистой гексагональной PHP-архитектуры (framework-agnostic core + Laravel adapter + Vue 3.5 UI library), где один общий Control Plane без дублирования запускает порталы для 3–10 разнородных продуктов.

Провести предельно глубокое инженерно-архитектурное исследование по теме **«Переиспользуемый портальный пакет экосистемы Axioma (`axiomasoft/portal-kit`: pure-PHP `core` без Laravel + `laravel` адаптер + Vue 3.5 UI), продуктовые профили `AiFina / FlexCRM / AiResto` и чёткое разделение двух Control Plane (`portal-kit` vs `aifina_cp`)»**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-07`, вехи `W1-M2` Мастер-плана и передаточного резюме `02-FLEXCRM-ADOPTION-SUMMARY.md`, закрыв следующие развилки и коллизии:
1. **`DF-22` — Граница переиспользуемого `axiomasoft/portal-kit` vs тонких продуктовых профилей (`AiFina`, `FlexCRM`, `AiResto`, будущие продукты):** какие именно подсистемы (единый профиль человека, корзина нескольких установок в одном заказе, котировка и приём оплат `billium-rust`, реестр инстансов/поддоменов/лицензий, ИИ-кошелёк `ControLLM`, виджет витрины и кабинета `PubHub`, реферальная партнёрка, админка оператора) выносятся в общий пакет `portal-kit`, а какой минимальный контракт `ProductPortalProfile` реализует каждый новый продукт (чтобы запуск 4-го продукта-портала занимал `1–2` недели!).
2. **`C-05` — Устранение двух критичных архитектурных конфликтов в живой экосистеме:**
   - **Конфликт А (Laravel 13 vs non-Laravel PHP 8.6 в `FlexCRM`):** `AiFina Portal` (и пакеты `AzGuard`, `Tariffler`, `ControLLM`, `Tenant`) строятся на **PHP 8.4–8.6 + Laravel 13**, тогда как **`FlexCRM`** в корневом `composer.json` заявляет `"php": "~8.6.0"` и жёсткий `"conflict": { "laravel/framework": "*" }` (опираясь на чистый PHP + `Packman`-принципы и правило `S21: Load zero vendor migrations`). Как спроектировать `portal-kit` (`portal-kit-core` = 0% Laravel + `portal-kit-laravel` + `portal-kit-ui` Vue 3.5), чтобы оба хоста использовали одно ядро без конфликта Composer!
   - **Конфликт Б (Split-Brain двух Control Plane: `portal-kit` PHP vs существующие 17 таблиц `aifina_cp` в Rust):** в `crates/aifina-store-pg/sql/` УЖЕ существуют 17 таблиц `aifina_cp` (`cp_tenant_account`, `cp_pod_catalog`, `cp_tenant_placement`, `cp_account_entitlement`, `cp_partner_firm`, `cp_partner_client_radar`, `cp_runtime_authority_ledger` с `SECURITY DEFINER` CAS-функциями). Нужна кристально чёткая граница владения между **Commercial & Identity Plane (`portal-kit`)** и **Product Runtime Plane (`aifina_cp`)**, исключающая двойную запись и рассинхрон!

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина экосистемы Axioma на **2026-12-14**.

## 1. Три целевых продукта на одном портальном конвейере
1. **AiFina (`aifina`, Rust-ядро + Flutter + Vue 3.5):**
   - Режимы: **Cloud SaaS** (`*.aifina.ru`, 2-ярусная топология: Shared PG19 Pod + `FORCE RLS` для базовых тарифов И Dedicated PG19 DB + Docker для Предприятия/Холдингов) + **Коробка Standalone / LAN** (скачал установщик, ввёл ключ на N мест → `.axlic`) + **B2B2C Бухфирмы** (50–500 клиентских баз) + **ИИ-кошелёк** (подписка / токены) + **Решения `PubHub`** (`Studio bundle` + WASM).
   - `apps/control-plane` сейчас пуст; 17 таблиц `aifina_cp` живут в `aifina-store-pg`.
2. **FlexCRM (`~/projects/flexcrm`, PHP ~8.6.0 без Laravel — НЕ изменяется сейчас, готовим передаточный мост!):**
   - Уже имеет рабочий `apps/central` (`Identity`, `Billing`, `Provisioning`, `Entitlements`, `AiMetering`, `WireKernel`, `IntentWorker`, `FencedConsumer`) и детальный `plan-root/` (`flex1.ru`, корзина нескольких CRM в одном заказе, выделенная БД `acc_<hex>` + Docker-ячейки `crm/files/messenger/feed/ai`, `*.flexcrm.ru`, смена поддомена, интеграция с `billium-rust` и `PubHub` `native_vertical`).
   - Продукт чисто облачный (с заделом на коробку в будущем).
3. **AiResto (`~/projects/airesto`, офлайн Linux POS на Flutter + Cloud Management Plane):**
   - Режимы: 1 аккаунт сети ресторанов → 1..30 офлайн-точек (лицензия per-venue `Lite / Standard / Network / Enterprise` + аппаратный бандл) + облачный кабинет управления сетью + кросс-бандл с AiFina + маркетплейс модулей (`PubHub`).

## 2. Готовые PHP- и Rust-пакеты фундамента (`[EXISTING]`)
- **`packman` (`packages/packman`):** `packages/core` = **чистый PHP 8.4+ (`0` `illuminate/*` в `require`)** + аддоны `packman-schema`, `packman-plugins`, `packman-modules`, `packman-panels`, `packman-filament`. Жёсткое правило `PackageGraphGate` (4-слойный DAG) и `ProviderSizeGate` (`<= 80 LOC` на ServiceProvider).
- **`tenant` (`packages/tenant`):** `axiomasoft/tenant` (чистый PHP) + `tenant-laravel` + `tenant-postgres` (DB per tenant provisioning/pooling/verify/export/delete/recovery).
- **`azguard` (`packages/azguard`):** Laravel 13 + Filament 5, code-first RBAC (`BackedEnum`), tenant-aware через `Packman`.
- **`tariffler` (`packages/tariffler`):** Laravel 13, 37 PG-таблиц планов/квот/мест/спонсорства.
- **`controllm` (`packages/controllm`):** Laravel 13, каталог LLM, `subscription_quota`, бюджетный журнал.
- **`billium-rust` (`packages/billium-rust`):** Rust-сервис + готовый `bridges/billium-laravel` (PHP `>=8.4 <8.7`, подписанный HTTP).
- **`themeon` (`Themeply`):** единая система дизайн-токенов + Vue 3.5 + Nuxt UI v4 + Tailwind v4.
- **`polyglot-kit` (из `DR-05` / `DR-06`):** единые SQL-миграции (`ax_schema_migrations`, совместимо с `FlexCRM S21`) и примитивы JCS/ULID/Money/RFC 9457.

## 3. Незыблемые законы (L0)
1. **0 зависимости ядра `portal-kit-core` от `laravel/framework`:** все доменные модели, порты, саги заказов, интерфейсы `ProductPortalProfile` и HTTP-клиенты обязаны работать в чистом PHP 8.4–8.6 (как `packman/packages/core` и `tenant/packages/core`).
2. **0 хардкода имён продуктов (`aifina`, `flexcrm`, `airesto`) внутри `portal-kit`:** вся продуктовая специфика подключается строго через SPI `ProductPortalProfile`.
3. **Односторонний поток правды (`Commercial Plane → Product Runtime Plane`):** деньги, заказы, подписки и выдача прав рождаются в `portal-kit` + `Tariffler` + `billium-rust` и проецируются в продукты через подписанные конверты/события (`.axlic`, Signed Wire, Transactional Outbox).

## 4. Границы с соседними промптами серии (НЕ дублировать!)
- Инфраструктурный Provisioning БД/Docker, reverse proxy (`Caddy/Traefik/Nginx`), бэкапы PG19 и расчёт плотности 1 сервера — в **`DR-15`**.
- Production OIDC/Ed25519 JWT+JWKS SSO, профиль «Покупатель + Разработчик», стык `PubHub` vs `aifina-reghub` и партнёрские выплаты — в **`DR-16`**.
- Кросс-языковые миграции и `polyglot-kit` — в **`DR-05` / `DR-06`**.

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий архитектурный разбор:
1. **Паттерн «Portal-as-a-Framework / Multi-Product Control Plane» (Atlassian, JetBrains, Zoho, AWS Control Plane Cell Architecture):** как разделять **Commercial Control Plane** (биллинг/заказы/identity — единый для всех продуктов) и **Product Operational Control Plane** (placement/routing/radar внутри конкретного продукта), чтобы избежать распределённых транзакций и split-brain.
2. **Framework-Agnostic Modular PHP 8.4–8.6 (`Packman`, Symfony/PSR-7/15/18, Hexagonal Ports & Adapters):** как упаковать переиспользуемый PHP-комплект из 3 слоёв (`portal-kit-core` pure PHP + `portal-kit-laravel` + `portal-kit-ui` Vue 3.5 пакет) с нулевыми конфликтами зависимостей между Laravel 13 и non-Laravel PHP 8.6 хостами (`FlexCRM`).
3. **Сопоставление с готовым `flexcrm/plan-root/` (10.12.2026):** как сохранить совместимость со всеми ключевыми инвариантами `FlexCRM` (корзина из нескольких установок, резервирование `account_id` до оплаты, 1-к-1 связь оплаченной строки заказа с установкой, смена поддомена без смены `account_id`, правило `S21` по миграциям).

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Модульная структура `axiomasoft/portal-kit` и решение коллизии Laravel vs FlexCRM (`DF-22`, `C-05`)
- Спроектировать **точную 3-пакетную архитектуру монорепо `packages/portal-kit`**:
  1. **`axiomasoft/portal-kit-core` (чистый PHP 8.4–8.6, 0 `illuminate/*`, зависит только от `packman`, `polyglot-php`, `psr/*`):**
     - Домены: `IdentityPortfolio` (один человек → много инстансов разных продуктов + членства), `CheckoutAndCart` (корзина из N строк: «новая установка / докупка мест / продление / смена тарифа / коробка / модуль PubHub»), `EntitlementBridge` (порт к `Tariffler` / `Entitlements`), `BillingBridge` (порт к `billium-rust`), `ProvisioningOrchestrator` (порт к `HostDeployer` / `LicenseIssuer`), `DomainRegistry`, `AiWalletPort` (порт к `ControLLM`), `PubHubPortalPort`, `AffiliatePort`.
     - Главный SPI: **`ProductPortalProfile`** (определяет поддерживаемые типы поставки `cloud | box_standalone | box_lan | venue_fleet`, адаптер provisioning, адаптер лицензий, маппинг слотов, калькулятор цены, health-check готовности).
  2. **`axiomasoft/portal-kit-laravel` (тонкий адаптер для AiFina Portal, AiResto Portal и новых Laravel 13 порталов):**
     - Готовое склеивание с `AzGuard`, `Tenant`, `Tariffler`, `ControLLM`, `billium-laravel`, Filament 5 админкой оператора (заказы, зависшие саги, возвраты, ручной перенос HW-ключей), HTTP/OpenAPI контроллерами.
  3. **`@axiomasoft/portal-kit-ui` (переиспользуемый Vue 3.5 + Nuxt UI v4 + `Themeply` пакет страниц ЛК):**
     - Готовые экраны, настраиваемые через конфиг продукта: Витрина/Калькулятор тарифа, Корзина и Чекаут, «Мои установки и ключи», «Тариф, места и ИИ-баланс», «Счета и закрывающие документы», «Каталог модулей PubHub», «Кабинет разработчика», «Партнёрка».
- Доказать **математически и архитектурно**, как `FlexCRM` (PHP 8.6 без Laravel, со своим `apps/central`) подключает `portal-kit-core` + `@axiomasoft/portal-kit-ui` без конфликта `laravel/framework` и с соблюдением `S21`!
- **Обязательный артефакт:** Mermaid `flowchart` 3-пакетного DAG `portal-kit` + PHP-сигнатуры SPI `ProductPortalProfile` + таблица сравнения 3 тонких профилей (`Аспект × AiFinaProfile × FlexCrmProfile × AiRestoProfile`).

## Блок 2. Разделение двух Control Plane: `portal-kit` (PHP) vs `aifina_cp` (Rust) (`C-05`)
- Провести **потабличный аудит всех 17 существующих таблиц `aifina_cp`** (`cp_tenant_account`, `cp_pod_catalog`, `cp_tenant_placement`, `cp_mode_migration_job`, `cp_partner_firm`, `cp_partner_staff`, `cp_partner_pool_assignment`, `cp_partner_client_grant`, `cp_partner_client_radar`, `cp_runtime_authority_ledger`, `cp_account_entitlement`, `cp_entitlement_instance_seq`, `cp_entitlement_outbox`, `cp_account_ai_credit_budget`, `cp_account_ai_credit_reservation`, `cp_partner_handover`, `cp_org_eio_verification` и др.):
  - Для КАЖДОЙ таблицы чётко определить: остаётся **владельцем `aifina_cp` (Product Runtime Plane)**, становится **read-only проекцией из `portal-kit`**, или **переезжает в `portal-kit` (`prt_*`)**!
- Спроектировать **контракт синхронизации `portal-kit → aifina_cp`** (подписанный Wire + Transactional Outbox с монотонным `envelopeSeq`/`policy_epoch` + cursor reconciliation при пропуске события), исключающий любую гонку и split-brain!
- **Обязательный артефакт:** Полная таблица распределения всех 17 таблиц `aifina_cp` и таблиц `prt_*` (`Таблица × Владелец записи × Потребитель × Механизм синхронизации × Поведение при недоступности портала`) + Mermaid `erDiagram` границы двух плоскостей.

## Блок 3. Портальный конвейер: один общий портал `axioma.ru` vs отдельные брендовые порталы (`portal.aifina.ru`, `flex1.ru`, `portal.airesto.ru`) (`DF-22`)
- Сравнить **2 модели развёртывания порталов**: (1) отдельные брендовые порталы на одном коде `portal-kit` с федеративным/единым Axioma ID (SSO) vs (2) единый мега-портал «всё в одном». Вынести вердикт с учётом независимых доменов, маркетинга, 152-ФЗ, изоляции отказов и удобства пользователя с несколькими продуктами (напр., купил FlexCRM + AiFina).
- Определить **минимальный состав `portal-kit` для Волны 1 (`W1-M2`)** vs **Волна 2 (`W2-08`: подключение FlexCRM и AiResto, white-label порталы бухфирм)**.
- **Обязательный артефакт:** Сравнительная таблица двух моделей + матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **Корзина с разнородными строками в одном заказе:** покупатель в одном заказе на `portal.aifina.ru` оплачивает `1 Облачный инстанс Предприятие` + `1 Коробочный LAN-ключ на 20 мест` + `Пакет ИИ-кредитов` — 1 чек/платёж в `billium-rust`, 3 независимых конвейера исполнения (`Cloud Provisioning`, `Axlic Key Generation`, `ControLLM Grant`), причём 1 из 3 строк временно зависла на provisioning!
2. **Временная недоступность `portal.aifina.ru` (плановые работы или DDoS на 2 часа):** как работающие облачные инстансы `*.aifina.ru` и локальные LAN-коробки продолжают 100% штатную работу без деградации (опора на локальную проекцию `aifina_cp` / `.axlic`).
3. **Клиент инициировал 1-клик Handover от бухфирмы (`aifina_cp.cp_initiate_client_handover`) внутри AiFina:** как событие из Product Runtime Plane корректно уведомляет Commercial Plane (`portal-kit` + `Tariffler`), чтобы остановить списание слота с оптового пула `L0` и предложить клиенту `L1` самостоятельную оплату в течение 14 дней грейса!
4. **Повторная доставка outbox-сообщения `portal-kit → aifina_cp` в обратном порядке (`seq 9`, затем `seq 8`):** как `cp_apply_entitlement_envelope` отбрасывает `seq 8` (`409 STALE_ENVELOPE_SEQ`), не откатывая права.
5. **Обновление `portal-kit-core` с `v1.0` на `v1.1` при одновременном использовании в `AiFina` (Laravel 13) и `FlexCRM` (PHP 8.6 без Laravel):** как N-1 политика контрактов и `polyglot-migrations.v1` предотвращают поломку любого из хостов.
6. **Один плательщик (ООО «Холдинг») оплачивает 3 разных облачных инстанса AiFina и 2 CRM во FlexCRM, а финансовый директор хочет скачивать закрывающие акты без доступа к самим базам:** разделение ролей `BillingRepresentative` vs `InstanceAdmin` в `portal-kit` + `AzGuard`.
7. **Запуск 4-го нового продукта экосистемы (например, `AiSklad` или `AiHR`) поверх `portal-kit`:** чёткий список артефактов, которые команда нового продукта обязана написать (доказательство, что это `<= 5` классов + 1 JSON-каталог, а не переписывание портала!).

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** при проектировании мультипродуктового `portal-kit` и стыка двух Control Plane, с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** документация PHP 8.4–8.6, Composer 2, PSR-7/15/18, Laravel 13, Filament 5, Vue 3.5 / Nuxt UI v4, паттерны AWS Cell/Control-Data Plane Separation, актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить>]`.
3. **Точность идентификаторов:** сохранять `portal-kit`, `portal-kit-core`, `portal-kit-laravel`, `ProductPortalProfile`, `packman`, `azguard`, `tenant`, `tariffler`, `controllm`, `billium-rust`, `billium-laravel`, `PubHub`, `Themeply`, `aifina_cp`, `FlexCRM`, `AiResto` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, реализующий `packages/portal-kit` и `ADR-PL-07`.
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк Multi-Product Control Planes и Framework-Agnostic PHP (2026)`
   - `## 2. Вердикты по развилке DF-22 и коллизии C-05`
   - `## 3. Архитектура `axiomasoft/portal-kit` (`core`/`laravel`/`ui`) и профили `AiFina / FlexCRM / AiResto``
   - `## 4. Потабличное разделение `portal-kit` vs `aifina_cp` и протокол синхронизации`
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`
