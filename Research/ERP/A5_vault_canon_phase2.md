---
title: "A5 — Канон vault: что уже решено vs дыры (Фаза 2: архитектура кодовой базы + developer-платформа)"
project: Axioma
type: research-report
status: done
created: 2026-07-07
inputs: [00_MASTER_PLAN_V3, 01_Data_Model_and_Tax_Engine, Architecture_AxiomaErpSdk, Release_and_Distribution, "API_Standards (AxiomaErpSdk)", axioma_plugins, axioma_router, axioma_ui, axioma_mcp, Architecture_AiFina, RegHub]
tags: [axioma, phase2, codebase-architecture, developer-platform, plugins, reghub]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/A5_vault_canon_phase2.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/A5_vault_canon_phase2.md"
archive_git_blob: 504528d73671be27884b763a9b190d0c7b99a77c
---

# A5. Канон vault: решено vs дыры — под Фазу 2 (кодовая база + developer-платформа)

> Источники: `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/00_MASTER_PLAN_V3.md`, `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/01_Data_Model_and_Tax_Engine.md`,
> `05-Projects/03-Packages/AxiomaErpSdk/docs/03_Dev/` (Architecture, Release_and_Distribution,
> API_Standards, modules/axioma_{plugins,router,ui,mcp}.md),
> `05-Projects/01-Products/AiFina/docs/03_Dev/Architecture_AiFina.md`,
> `05-Projects/03-Packages/RegHub/` (RegHub.md + docs/03_Dev/* + Открытые вопросы).
> Веб не использовался. Все цитаты — дословные.

---

## (a) Структура пакетов/папок, экспорты, слои — что специфицировано

### a.1 Слои

**Architecture_AxiomaErpSdk §1** — пять слоёв (канон 2026-06):

> | Слой | Модули |
> |:---|:---|
> | **Core** | `axioma_core`, `axioma_utils`, `axioma_events`, `axioma_plugins`, `axioma_router` |
> | **Data** | `axioma_data`, `axioma_sync` |
> | **Finance** | `axioma_finance` |
> | **UI** | `axioma_ui` |
> | **AI** | `axioma_mcp`, `axioma_assistant` |
>
> «Аппаратный под-слой (`axioma_receipt`, `axioma_fiscal`) формально относится к Data/Core-инфраструктуре, но выделен отдельно из-за FFI-специфики».

**MASTER_PLAN_V3 D30 / ADR-022** — актуализированная иерархия (15 модулей, +tax/regcontent):

> «(a) **Base AxiomaErpSdk** — 15 модулей, слои: core (`core/utils/events/plugins/router`) → data (`data/sync`) → **tax** (`tax/regcontent`) → finance → domain (`docs/parties` — по мере появления) → hardware (`fiscal/receipt`) → UI/AI (`ui/mcp/assistant`)».

Критический путь: «`utils → events → core → data → tax → finance`» (v3 §4.2). Правило направления зависимостей (Architecture §4): «стрелки только вверх по слоям (UI/AI → Core), горизонтальные связи — через события, не прямые импорты».

### a.2 Структура репозиториев и пакетов

**Architecture §3** описывает ядро как **один пакет с barrel-экспортами**:

> ```text
> axioma_erp_sdk/
> ├── lib/
> │   ├── sdk.dart            # barrel: core + data + finance
> │   ├── ui.dart             # barrel: UI-kit
> │   ├── mcp.dart            # barrel: AI-слой
> │   └── src/ (core/ events/ plugins/ router/ data/ sync/ finance/ receipt/ fiscal/ ui/ mcp/)
> ```

**MASTER_PLAN_V3 Фаза 0** говорит иное — **melos-workspace из 15 пакетов**:

> «0.2 pub workspaces + melos 7.8 в корневом `pubspec.yaml`»; «0.3 Scaffold `packages/axioma_*` — **15 пакетов** (+`axioma_tax`, +`axioma_regcontent`)».

⚠️ **Противоречие C-1** (см. §e): single-package-barrels vs multi-package monorepo. v3 нормативен; Architecture §3 не обновлён.

**Иерархия репо (v3 §4.3, D30):**

> ```text
> axioma_erp_sdk/                ← base: 15 packages/axioma_*
> aifina_sdk/  (пакет в репо aifina_app)   ← конфигурация: модули + плагины + DI + тема + deploy-профили
> airesto_sdk/ (пакет в репо airesto_app)  ← конфигурация: модули + fiscal/receipt + POS-профили
> <vertical>_sdk/  ← новая конфигурация, ядро не форкается
> ```

и норматив продуктового слоя: «**Продуктовый слой = тонкий пакет-конфигурация** … содержащие ТОЛЬКО: список модулей ядра (compile-time registry), продуктовые плагины, DI-бандл/feature flags, тему, MCP-tool-набор, deploy-профили. Продуктовый код НЕ переопределяет ядро — только конфигурирует и добавляет плагины»; «Правило продвижения: логика, понадобившаяся 2+ продуктовым слоям, поднимается в base (domain-слой) через ADR-заявку — не копируется».

**Architecture_AiFina §2** даёт третий вариант раскладки (`aifina/packages/axioma_*` + `aifina_server` + `aifina_client` + `aifina_plugins`) — до-v3, без `aifina_sdk`-пакета; расходится и с D2 (Multi-Repo), и с v3 §4.3.

### a.3 Экспорты / граница публичного API

Единственная формулировка — **axioma_plugins §A**: «Прямой импорт internals ядра невозможен — приватный SDK экспортирует только контрактный слой». Что именно входит в «контрактный слой» (список экспортируемых типов, семвер-поверхность) — **нигде не специфицировано**. `AxiomaContext` (Architecture §2) — фактический корень публичного API:

> ```dart
> abstract class AxiomaContext {
>   RouterRegistry get router; UiRegistry get ui; DataLayer get data;
>   EventBus get events; McpRegistry get ai; ServiceLocator get services; Session get session;
> }
> ```

### a.4 Прочее решённое про кодовую базу

- Схемой БД владеют только Drift-миграции (D31/ADR-020); ULID PK везде (D29/ADR-023); custom-lint гейты: `double`-деньги, raw SQL, autoincrement, UPDATE на темпоральных (Фаза 0 0.6).
- CI-контракт (Фаза 0 0.5): «`lint → test (SQLite+PG) → golden → compat` + golden-tax lane (детерминизм SQLite↔PG бит-в-бит — блокирующий гейт); + compat-матрица „SDK × продуктовый слой“ (D30)».
- Стек запиннен (v3 §6): Dart 3.12+/Flutter 3.44, melos 7.8, drift 2.34, riverpod 3.2.1, mcp_dart 2.2.0 и т.д.
- Расширяемость схемы под плагины (D33/ADR-017, `01_…` §5): `ext` JSON + `ext_field_def` + генерируемые индексы; тяжёлые домены — `plg_*`-таблицы с независимой forward-only цепочкой миграций (`ext_plugin_schema_version`); «EAV запрещён; runtime-DDL на ядре запрещён; деактивация плагина не удаляет данные».

---

## (b) Plugin API: контракт есть — developer-платформы нет

### b.1 Что решено (контракт для «своих»)

**Интерфейс плагина** (axioma_plugins §A):

> ```dart
> abstract class AxiomaPlugin {
>   String get id; String get name;
>   String get sdkConstraint;            // ">=1.2.0 <2.0.0"
>   List<String> get subscribedEvents;
>   Future<void> register(AxiomaContext context);
>   Future<Map<String, dynamic>> handle(String eventType, Map<String, dynamic> ctx);
> }
> ```

**module.json** — «источник истины для реестра: права, сущности и tools заявляются декларативно, ядро отклоняет на рантайме всё незаявленное» (§B). Стандартная структура модуля: `module.json` + `config.dart` + `mcp_tools.dart` + `src/{models,controllers,views}` (дублируется в API_Standards §1).

**PluginRegistry** (§C): `load()` с проверкой `sdkConstraint` («Несовместимая версия SDK → отказ загрузки с понятной диагностикой, не runtime-падение»), `unload()` снимает подписки/маршруты/tools, «Конфликт id сущности/маршрута между модулями → ошибка на этапе `registerModules` lifecycle». Рантайм-реестр в БД: `ext_plugin` / `ext_plugin_schema_version` / `ext_plugin_org` (`01_…` §5.2): «несовместимость = плагин disabled, не падение системы»; изоляция данных: «плагин видит… чужие данные только по явному контракту manifest'а (`reads: [doc_document]`)».

**Extension points** (axioma_router §B–C): Pages / Dashboard widgets / Sidebar-topbar actions / Entity cards / Entity tabs / Context actions / Lifecycle hooks (отменяемые `before*`); тонкая адресация — `MenuAnchor.after('orders')`, `contextMenu.register(forEntity: 'order', …)`, `hooks.before<OrderClosing>(…)`. Контракт версионируется: «Якоря … — часть публичного контракта SDK и версионируются вместе с ним; переименование якоря = breaking change». Правила: права-зависимость всех точек, детерминированный порядок «по `id` модуля — нет „гонки меню“», «удаление/подмена чужих пунктов запрещены».

**UI-слоты** (axioma_ui §D): `ExtensionSlot(id: 'order_card.footer')`; модуль верстает только на `CoreResponsiveGrid` + бизнес-виджетах (API_Standards §6); UI Factory по JSON-схеме — roadmap после MVP.

**MCP** (axioma_mcp): типизированный tool (name, tier, requiredPermission, argsSchema, execute), «Tool без схемы аргументов или без tier не регистрируется (ошибка загрузки модуля)»; «незаявленный в `module.json` tool отклоняется на регистрации»; аудит каждого вызова.

**Тестируемость**: одна строка — «Каждый модуль тестируем изолированно: `FakeAxiomaContext` входит в SDK (ТЗ §9.2)».

**v3-дополнения**: PL1 — «permission-манифест (entities/tools/events, `reads:[…]`)» (Этап 1, эпик PL); lane `pluginManifestVersion` (D34); D20 — «Плагины Flutter: AOT/store-ограничения ⇒ server-driven/config-driven, не remote code»; ADR-013 draft — «v1 battery-included + manifest-активация; v2 server-driven UI (rfw/Stac) для форм/отчётов; исполняемые расширения — только desktop/server (subprocess+gRPC / spawnUri); dart_eval — формулы вне налогового контура».

### b.2 Чего не хватает для СТОРОННЕГО разработчика (дыры)

1. **Доступ к SDK для компиляции.** Инвариант Architecture §7.5: «Ядро приватное; кастомные модули не видят закрытых алгоритмов». Но Dart-плагин обязан компилироваться против типов `AxiomaPlugin`/`AxiomaContext`, а стабильного бинарного ABI у Dart нет. Ни в одном документе нет решения: публичный contract-пакет (`axioma_plugin_api`), source-лицензия verified-вендорам или cloud-build RegHub. **Это блокер №1 фазы 2.**
2. **Нормативная схема манифеста.** Три расходящихся формата в каноне: `module.json` axioma_plugins §B (`permissions: ["orders.write","menu.read"]`, поля entities/mcp_tools) vs API_Standards §1 (`permissions: ["data:loyalty.*","events:PaymentProcessed","mcp:tier1"]`, поле entry) vs `plugin_manifest.json` AiFina §6 (routes/menuItems/serverEndpoints) vs `module.yaml` RegHub. Lane `pluginManifestVersion` объявлен, но что он версионирует — не определено.
3. **Scaffold/CLI.** Есть только намёк: «Пригоден к автогенерации AI-агентом (стандартная структура — основа шаблонов)». Генератора модуля, dev-runner'а, hot-reload-петли для плагина — нет.
4. **Testing kit.** `FakeAxiomaContext` упомянут одной строкой; нет: contract-test suite «плагин не нарушает инварианты», golden-харнесса, эмуляторов fiscal/данных, CI-матрицы «SDK × plugin» (есть только «SDK × продуктовый слой»).
5. **Песочница.** Isolate-sandbox — Этап 4; JS/Lua-скрипты — «статус — после MVP» (axioma_plugins §E); subprocess+gRPC — только упоминание в ADR-013. Ни одна модель исполнения стороннего кода не доведена до спеки (квоты, capability-модель, kill-switch).
6. **Документация/DX.** Требование «Каждая публичная точка расширения задокументирована dartdoc + пример» (API_Standards §7) есть, но нет developer-портала, публичного reference, versioned changelog плагин-API, deprecation-политики точек расширения.
7. **Публикация.** Полный путь «разработал → протестировал → задекларировал права → сабмит в RegHub → попал в клиентскую сборку battery-included» не описан ни с одной стороны (см. §c/§e).

---

## (c) RegHub: концепт, стадии, стыковка с battery-included v1

### c.1 Концепт

RegHub.md: «приватное marketplace-core ядро — единый канал приёма, AI-модерации, сборки и лицензированной дистрибуции модулей (PHP/Laravel + Dart/Flutter) для всей экосистемы продуктов Flex/Axioma. Разработчик загружает архив → платформа валидирует и модерирует → коммитит канонический источник во внутренний Git → собирает подписанный release-артефакт → раздаёт через приватные Composer/Dart-совместимые реестры с entitlement-гейтингом». Стадия: **concept**; ADR-001..006 приняты; потребители — FlexCRM/FlexCMS/FlexStore/**AiFina/AiResto**. Репо не заведено, pilot-продукт не выбран.

### c.2 Стадии конвейера (решено на уровне спек)

1. **Приём**: ZIP/TAR → Intake → Quarantine (изолированное хранилище без сетевого доступа к продуктам); структурная валидация по `module.yaml` (Package_Manifest_Spec — обязательный манифест: type, target_products, target_versions, entrypoints, permissions_requested, category, ai_review_profile…). Для Dart: «`entrypoints` указывает на класс, реализующий контракт плагина ядра AxiomaErpSdk» (прямая ссылка на `module.json`/PluginRegistry axioma_plugins).
2. **Модерация** (ADR-003): Stage A детерминированные проверки (secret scanning, banned patterns, dependency policy/CVE, license compat, framework compat) → Stage B LLM-ревью по композитным профилям (`base-security-policy + language-policy-{php,dart} + product-policy-{…} + category-policy-{…}`) → вердикты `approved/needs-fix/manual-review/reject`; tiered escalation по модели Chrome Web Store: `payment`/`filesystem`/`webhooks` — всегда человек. «Единственный путь… попасть во внутренний Git — пройти оба этапа».
3. **Сборка** (ADR-002): approved → commit в internal Git (`git.internal/<product>/<vendor>/<package>`, ADR-001) → Canonical Release Build: SLSA L2+ provenance, Sigstore/cosign keyless-подпись, SBOM. «Клиент **никогда** устанавливает то, что разработчик загрузил напрямую — только канонический release-артефакт».
4. **Дистрибуция** (ADR-004/005): Catalog (Vendor → Listing → Version → Compatibility → Channel; каналы `aifina-marketplace`, `iresto-marketplace`…) → Package Distribution Service: единый Entitlement Resolution (5-факторный, Domain_Model §6), адаптеры — Composer-registry (PHP) и **собственный Dart/pub-proxy** («Официального private+licensed pub-реестра не существует — необходим собственный proxy-слой»; фильтрация индекса по entitlement, re-check на tarball, short-lived signed URLs, `dart pub token add`). Entitlement API: activate/deactivate/check_license, get_version. Commerce-домен строго отделён от модерации; тарифный биллинг продукта (`corex/billing`) — вне RegHub (ADR-006).

### c.3 Стыковка с battery-included v1 — НЕ прошита

- Master Plan: D15 «Маркетплейс плагинов AiFina: v1 battery-included»; RegHub появляется только в Этапе 4: «RegHub — дистрибуция Dart/Flutter-плагинов ☐».
- Battery-included (AiFina Architecture §6): «официальные плагины из маркетплейса уже скомпонованы в сборке клиента; `plugin_manifest.json` только активирует/деактивирует их. Новый плагин появляется в клиенте при обновлении версии приложения». Т.е. для Flutter-клиента «установка из маркетплейса» = **build-time композиция + рантайм-активация флагом**.
- Следствие, нигде не записанное: в v1 Dart-канал RegHub кормит **CI самой Axioma** (официальная клиентская сборка), а не инсталляцию клиента; RegHub-Entitlement должен маппиться на активацию `ext_plugin_org.enabled` (флаг в БД продукта) — этот контракт (Entitlement ↔ manifest-активация battery-included плагина) не специфицирован ни в RegHub, ни в SDK-каноне.
- Offline/boxed: у RegHub открытый вопрос «Revocation… vs offline boxed-инсталляции — как отзыв entitlement долетает без синхронной связи» — прямо касается AiResto и standalone-AiFina (D28).

---

## (d) Release_and_Distribution + API_Standards: версии/каналы/публичное API

### d.1 Решено

**Каналы** (Release_and_Distribution §1): SDK — «Приватный git-tag / приватный pub-registry. Только core-команда и сборки продуктов»; AiFina web — CD-деплой; mobile — RuStore/GP/AppStore + APK-fallback; AiResto POS — образ/пакет + staged OTA; «Модули `axioma_module_*` — Маркетплейс (этап 4) / прямые поставки. AI-модерация».

**Каденция** (§2): «SDK minor/patch — по готовности, ~2–4 недели, backward compatible; продукты подтягивают пином. SDK major — редко, планово: синхронный релиз с обоими продуктами в один день (ADR-009)». AiResto — ежемесячные stable + hotfix; «Регуляторные изменения (ФФД!) — внеочередной hotfix-канал».

**OTA** (§3): staged rollout stable/early (5–10% точек → волны), применение вне операционного времени, локальный rollback предыдущей версии, «точка может отставать на одну мажорную версию схемы синхронизации — облако обязано принимать N−1», регуляторный fast-track.

**Version lanes** (v3 D34): «`sdkVersion`, `schemaVersion`, `syncProtocolVersion`, `pluginManifestVersion`, `aiToolSchemaVersion`, `hardwareDriverVersion`, `installerVersion` + **`contentPackVersion`**. Каждый lane — отдельный compatibility gate». Контент-пакеты: свой канал stable/urgent, CalVer `YYYY.MM.seq`, «SDK принимает пакеты своей мажорной версии схемы контента и на 1 младше (N-1)» (`01_…` §4.4).

**API_Standards** (сетевое/публичное API): REST-конверт `{ data, meta, errors[] }`, ошибки RFC 7807-стиль; «Идентификаторы — строковые (ULID)»; деньги `{ amountMinorUnits: int, currency: "RUB" }`; даты ISO 8601 UTC; sync-контракт N-1; UI/данные/события/MCP-правила модуля (см. §b); качество: «публичный API — только типизированный (никаких `dynamic` в сигнатурах)», dartdoc + пример на каждую точку расширения, conventional commits.

### d.2 Дыры

- «Публичное API SDK» как **семвер-поверхность не определено**: barrel-список Architecture §3 устарел (13 модулей, один пакет), реестра экспортируемых типов нет. Что именно ломает major — неформализовано (кроме якорей меню).
- Выбор «git-tag vs приватный pub-registry» не сделан; после появления RegHub (Dart pub-proxy) возможна конвергенция — не рассмотрена.
- Release_and_Distribution до-v3: нет канала `.atcp`-контента, нет standalone-инсталляторов AiFina (M3.9 deb/rpm/msi), нет N-1-политики для `pluginManifestVersion`/`aiToolSchemaVersion`.
- Deprecation-политика плагин-API (сколько живёт устаревшая точка расширения, как объявляется) отсутствует; для стороннего разработчика это часть контракта.

---

## (e) Противоречия и открытые развилки для Фазы 2

### e.1 Противоречия канона (чинить до генерации кода)

| # | Противоречие | Документы | Что делать |
|:--|:---|:---|:---|
| C-1 | Один пакет с barrel'ами `sdk.dart/ui.dart/mcp.dart` vs 15 пакетов `packages/axioma_*` (melos) | Architecture_AxiomaErpSdk §3 vs v3 Фаза 0 0.2–0.3, D30 | v3 нормативен; переписать Architecture §3; заодно решить экспорт-политику per-package |
| C-2 | Граф модулей: 13 модулей/старые рёбра vs 15 модулей + tax/regcontent | Architecture §1/§4 vs v3 §4.1–4.2 (ADR-022) | пересборка графа — уже заявлена ADR-022; выполнить |
| C-3 | AiFina: «Server ≠ Client всегда», 2 режима деплоя vs 3 режима + standalone one-process | Architecture_AiFina §0–1 vs D28/ADR-015 | зафиксировано как риск R-13: «правка vault-канона — ДО любой генерации кода Этапа 3» |
| C-4 | AiFina §6: «hot-load через isolate», «загрузка dart:mirror / FFI», сервер «скачивает .dart_bundle» vs D20 «AOT… ⇒ server-driven/config-driven, не remote code» и ADR-013 «исполняемые расширения — только desktop/server (subprocess+gRPC / spawnUri)» | Architecture_AiFina §5–6 vs v3 D20, ADR-013 draft | dart:mirrors в AOT не работает; механику серверного plugin-load переписать под ADR-013 при его принятии |
| C-5 | Раскладка репо AiFina (`aifina/packages/axioma_*`, `aifina_plugins/`) vs Multi-Repo D2 + `aifina_sdk`-конфигурация v3 §4.3 | Architecture_AiFina §2 vs v3 D30 | привести к v3 (aifina_sdk как тонкий пакет) |
| C-6 | Три формата манифеста плагина + два синтаксиса permissions (см. §b.2 п.2) + RegHub `module.yaml` поверх | axioma_plugins §B, API_Standards §1, Architecture_AiFina §6, Package_Manifest_Spec | одна нормативная schema + `pluginManifestVersion`; RegHub-манифест = надмножество (marketplace-метаданные) |
| C-7 | Нумерация ADR: AiFina §11 «ADR-011 Plugin Isolation, ADR-012 On-Premise License, ADR-013 Client Plugin Strategy» коллидирует с каноном (ADR-011 Hardware via FFI, ADR-012 AI Provider) | Architecture_AiFina §11 vs реестр v3 §3.3 | уже помечено в v3: «поправить при первом ADR-раунде» |
| C-8 | Marketplace AiFina описан как собственный сервис (`aifina.ru/marketplace`, Plugin Repository) vs RegHub как канонический канал Dart-модулей AiFina | Architecture_AiFina §5–6 vs RegHub.md (used_by: AiFina) | нужна supersession-запись (по образцу поглощения CoreX ADR-015) либо явное «marketplace-фасад AiFina = витрина Channel RegHub» |

### e.2 Открытые развилки (решений нет ни в одном документе)

1. **Публичный SDK vs приватное ядро — как стороннему компилироваться.** Варианты: (а) открытый contract-пакет `axioma_plugin_api` (интерфейсы AxiomaPlugin/AxiomaContext/типы; ядро остаётся приватным — реализация недоступна); (б) source-доступ verified-вендорам под NDA-лицензией; (в) сборка только в облаке RegHub (разработчик не компилирует локально — плохой DX, но максимальная защита). Затрагивает ADR-002 (Multi-Repo), инвариант «ядро приватное», RegHub ADR-002. **Ключевой ADR фазы 2.**
2. **Где компилируются модули и кто владеет сборкой клиента.** Для Flutter-клиента (AOT, store-политики) сторонний код = build-time композиция ⇒ владелец финального бинаря — CI Axioma. Не решено: release-train «approved в RegHub → включён в клиентскую сборку N+1»; сборка per-клиент (кастомный набор плагинов в standalone/on-prem инсталляторе?) vs один универсальный бинарь + активация флагами; серверные плагины (subprocess+gRPC) — кто собирает исполняемый артефакт (RegHub Release Build — логичный кандидат, но контракт «артефакт ↔ формат, который умеет PluginRegistry» не описан).
3. **Entitlement ↔ активация battery-included.** Маппинг RegHub Entitlement → `ext_plugin_org.enabled` / `plugin_manifest.json`-активация; offline/boxed-отзыв (grace, read-only — по аналогии с лицензией ADR-018?) — открытый вопрос обоих канонов.
4. **Две инфраструктуры подписи**: TUF + offline root для `.atcp` (ADR-016) и Sigstore/cosign keyless для RegHub-артефактов. Объединять key ceremony или держать раздельно (контент ≠ код — аргумент за раздельность; bus factor 1 — за унификацию ops)?
5. **Песочница стороннего кода**: isolate-sandbox vs subprocess+gRPC vs SDUI-only для v2 — ADR-013 в статусе draft, capability-модель и квоты не специфицированы.
6. **Developer-платформа как скоуп**: scaffold CLI, testing kit (FakeAxiomaContext + contract-suite), docs-портал, compat-матрица «SDK × plugin», процесс сертификации — **ни в одном статус-борде эпиков нет** (Этап 4 содержит только «Маркетплейс» и «Plugin isolation»). Фаза 2 должна завести их явными эпиками.
7. **RegHub pilot**: какой из 5 продуктов первый канал; хостинг internal Git; build-vs-buy Dart pub-proxy; LLM Stage B (бюджет, рос. LLM для compliance); 152-ФЗ резиденция quarantine/артефактов — всё в «Открытые вопросы (RegHub)».
8. **`axioma_docs`/`axioma_parties`** — когда выделять domain-слой из ядра (v3 §12.2: «при v1.1-доменах») — влияет на нарезку пакетов при scaffold'е Фазы 0.

### e.3 Что уже «бесплатно» согласовано (опора фазы 2)

- Манифест-декларативность и deny-by-default сквозные: module.json (SDK) → permissions/category (RegHub) → tiered-модерация → рантайм-отклонение незаявленного (PluginRegistry/MCP). Одна философия на всех уровнях — осталось унифицировать схемы (C-6).
- RegHub `module.yaml` для Dart уже ссылается на контракт `axioma_plugins` («прецедент — `PluginRegistry`/`module.json`») — стыковка задумана, не дописана.
- Version lanes D34 покрывают и плагины (`pluginManifestVersion`), и контент (`contentPackVersion`) — каркас совместимости для developer-платформы уже узаконен.
- Данные плагинов (D33: `ext`/`ext_field_def`/`plg_*`, деактивация без удаления) спроектированы независимо от канала дистрибуции — решение о публичном SDK их не ломает.
