---
title: "MASTER PLAN v3 — Экосистема Axioma (AxiomaErpSdk + AiFina + AiResto + Regulatory Cloud)"
project: Axioma
type: master-plan
version: 3
status: living-document
created: 2026-07-07
supersedes: [05-Projects/03-Packages/AxiomaErpSdk/plans/erp/legacy/axioma-master-plan.md, 05-Projects/03-Packages/AxiomaErpSdk/plans/erp/legacy/axioma-plan-v2.md]
inputs: [01_Data_Model_and_Tax_Engine, R1_tax_model_rf, R2_temporal_db_patterns, R3_erp_data_models, R4_1c_analysis, R5_law_monitoring, R6_flutter_extensibility, R7_vault_canon_gaps, V1_tax_verification, V2_tech_verification, V3_completeness_gaps]
tags: [axioma, master-plan, erp, tax-engine, regulatory-cloud]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/00_MASTER_PLAN_V3.md"
archive_git_blob: 42c19446ea6b0ead552673d51a97723d83f6490d
---

# MASTER PLAN v3 — Разработка экосистемы Axioma

> **Живой документ. Любая модель, подхватывающая работу, начинает ЧТЕНИЕ ОТСЮДА.**
> Версия 3, создана 2026-07-07. Преемник v1 (`05-Projects/03-Packages/AxiomaErpSdk/plans/erp/legacy/axioma-master-plan.md` — канон ТЗ,
> статус-борд, стек) и v2 (`05-Projects/03-Packages/AxiomaErpSdk/plans/erp/legacy/axioma-plan-v2.md` — инженерная глубина). v1/v2
> **не редактируются** — исторические слои; всё действующее перенесено сюда.
>
> **Канон модели данных и налогового движка — `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/01_Data_Model_and_Tax_Engine.md`.**
> Всё про схему БД, темпоральность, контент-пакеты, расширяемость, инварианты I1–I12,
> property-тесты и NFR читается ТАМ, здесь — только план работ и решения уровня программы.

---

## 1. Resume-протокол (если подхватываешь работу)

1. Прочитай этот файл целиком; особенно §3 «Решения», §8 «Статус-борды», §9 «Итерационный протокол».
2. Найди в §9 первую итерацию со статусом `⏳ in progress` или `☐ todo` — это твоя работа.
3. Читай ТОЛЬКО входные документы, указанные в строке итерации (экономия токенов). Для любой работы с БД/налогами — обязательно соответствующий § из `01_Data_Model_and_Tax_Engine.md`.
4. Закончил задачу → обнови статус-борд здесь же (☑ + дата), заполни handoff-заметку итерации.
5. **Не пересматриваемые инварианты** (изменение = только явный ADR):
   - финансовые: append-only + сторно (ADR-005), Money int minor units (ADR-008);
   - модульные: только через AxiomaContext, raw SQL запрещён (ADR-006);
   - AI: только MCP + tier-политика (ADR-004/010);
   - схемные: инварианты I1–I12 из `01_…` §9.1, ULID PK (D29), Drift — единственный владелец схемы (D31);
   - налоговые: ни один налоговый параметр не существует как enum/константа в Dart (P1, D25);
   - права: единый PDP `axioma_authz`, deny-by-default, проверка прав вне PDP запрещена, RLS только генерируется из политик (INV-AZ-1..10 из `06_…` §9).
6. Платформа SDK-first: новая функциональность сначала оценивается как модуль/слой SDK, потом как код продукта (правило продвижения — D30).
7. Спорная развилка без решения → НЕ выбирай молча: смотри §11 «Обсуждение»; если развилки там нет — останови работу и подними вопрос.

---

## 2. Миссия и карта документов

**Миссия:** AI-native Dart/Flutter ERP-экосистема для МСБ. Финансовый мозг (**AiFina**) +
offline-first ресторанная автоматизация (**AiResto**) на едином приватном ядре
**AxiomaErpSdk**. v3 добавляет четвёртый компонент: **Regulatory Cloud** — облачный
конвейер регуляторного контента (налоговые правила как подписанные данные), киллер-ответ
на регуляторный lock-in 1С.

### 2.1 Карта чтения (порядок для любой задачи)

| Документ | Что содержит | Когда читать |
|:---|:---|:---|
| **Этот файл** | Решения, статус-борды, итерационный протокол, риски | всегда первым |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/01_Data_Model_and_Tax_Engine.md` | **Канон БД**: сущности, темпоральный движок, .atcp-формат, расширяемость, инварианты, тест-стратегия, новые ADR (черновики) | любая работа со схемой, налогами, контентом |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/02_Codebase_Architecture.md` | **Канон кода**: топология репо, contracts/, формат пакета плагина, серверные контуры, сборочные конвейеры, ADR-024..031 | архитектура кода, границы модулей, `axioma_ui`/`axioma_router` |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/03_Developer_SDK_and_Module_Platform.md` | **Канон developer-платформы**: SDK-слои, анатомия модуля/манифест, каталог extension points (§3), AXF (§4), RegHub-конвейер, монетизация, ADR-032..038 | сторонние модули, расширяемость, AXF, маркетплейс |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/04_UI_Shell_and_Interface.md` | **Канон оболочки/UI**: IA и навигация, startup/lifecycle + ShellCapabilities, инвентарь экранов, UI extension surface (runtime-host §3 03), composition engine, контракт-ограничитель, owner-first инварианты, анти-1С, ADR-039..047 | продуктовый интерфейс, экраны, слоты, «нельзя сделать кашу», контуры деплоя UI |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/05_Design_System.md` | **Канон визуального языка**: ADR-053 с амендментом D43 — Material 3 + OSS `trina_grid`/`fl_chart` за адаптерами; токен-архитектура DTCG (3 слоя, resolver mode×density, codegen), палитра/типографика (Inter, tabular)/density/motion со значениями, пиксельный слой каталога, темизация light/dark + white-label, contrast/golden-гейты, ADR-053..057 | любая работа с темой, токенами, значениями, каталогом виджетов, выбором grid/charts |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/06_Roles_and_Access.md` | **Канон прав**: гибрид RBAC+ABAC+узкий ReBAC (D42-финал), модуль `axioma_authz` (№16), схема `authz_*`, единый PDP + obligations, мосты UI/command-bus/MCP/RLS/read-audit, builtin/custom-роли, делегирование, SoD, INV-AZ-1..10, ADR-048..052 | любая работа с правами, ролями, RLS, tier-гейтом AI, custom-ролями |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/07_Internationalization.md` | **Канон i18n/мульти-страны/мультивалюты**: country-pack-as-content (страна = данные, org scoped на страну), IAS 21 (functional currency per org, `base_amount_minor`, `ref_currency`, курсы (from,to,type,date,source)), три оси locale (uiLanguage/formatLocale/jurisdiction), JSONB locale-map, реестры `party_identifier`/`party_industry_code` (ISO 6523/ISIC), фискальный адаптер per-страна, **нормативные ретро-дельты Δ01..Δ06 (§10)**, ADR-058..062 | любая работа с валютами, странами, языками, идентификаторами сторон, календарём, фискализацией; сверка схемы 01 с дельтами |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/research/U1..U8` | Research-база: U1–U5 Фаза 04 (оболочки, dogfood 1С, owner-first, кросс-деплой, контракт-ограничитель); U6 Flutter UI-kit (→Фаза 05); U7 Roles & Access (→Фаза 06); U8 multi-country/i18n/валюты (→Фаза 07) | точечно, по провенансу 04 §12 / D41 / D42 / 07 §13 |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/legacy/axioma-master-plan.md` (v1) | Детали ТЗ продуктов (§6), архитектурные диаграммы (§4–5), регуляторные вердикты (§9) | справочно, по ссылкам из D1–D15 |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/legacy/axioma-plan-v2.md` | Инженерная глубина: failure domains, kitchen routing, installer, observability, security (§4–12) | работа над эпиками H/P/R/F |
| `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/research/R1..R7, V1..V3` | Исследовательская база | точечно, по провенансу §13 |
| Vault: `05-Projects/…/AxiomaErpSdk/docs/03_Dev/…` | Канон ТЗ модулей, ADR-001..012, Implementation Plan | реализация конкретного модуля |

### 2.2 Что нового в v3 (относительно v1+v2)

1. **Темпоральный налоговый движок** — новый модуль `axioma_tax` + эпик TAX в Этапе 1 (D24–D25).
2. **Регуляторный контент-пакет** (.atcp) + клиентский модуль `axioma_regcontent` (D26).
3. **Regulatory Cloud** — новый Этап X: контент-сервис, Law Watch Agent, подписание, биллинг (D27).
4. **Три режима деплоя AiFina** — standalone / local server / cloud; D13 пересмотрен (D28–D29).
5. **Иерархия SDK**: base → продуктовые слои (aifina_sdk / airesto_sdk) → вертикали (D30).
6. **Полнота функционала AiFina** — таблица доменов с приоритизацией (§7); закрыто противоречие F-FCST-1.
7. Канонизированы решения БД-спеки `01_…`: ULID, multi-leg, extensibility, schema ownership (D29, D31–D33).
8. Итерационный протокол для модели-исполнителя (§9), обновлённые риски (§12).

### 2.3 Программа проектирования: карта фаз и остаток (не потерять)

Дизайн-программа = нумерованные фазы в `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/`. Контроль полноты: что закрыто, что
запланировано, что в backlog'е проектирования (чтобы **ничего не забыть спроектировать**).

| Фаза (doc) | Тема | Статус |
|:---|:---|:---|
| **00** MASTER | Решения, борды, итер-протокол, риски | ✅ live |
| **01** Data Model & Tax Engine | Канон БД, темпоральный движок, .atcp | ✅ reviewed (RV-1 2026-07-07, правки внесены) |
| **02** Codebase Architecture | Топология, contracts/, пакеты, конвейеры | ✅ reviewed (RV-3 2026-07-07, правки внесены): интеграция `axioma_authz` №16 (граф §3.1, грань `Authz`, `core`→PEP), Δ02-4/5 в тело (fiscal `core`+`ru_ffd`, `regime_code`), `SyncableEntity`→contracts; open §8.5 (размещение общего AXF-evaluator → ADR-раунд #2, см. §12.2); F6 — закрыт RV-8 (граф §4.2 перерисован); RV-8: contracts/ 4→5 |
| **03** Developer SDK & Module Platform | SDK-слои, манифест, extension points, AXF, RegHub | ✅ reviewed (RV-4 2026-07-07, правки внесены): 15→16 пакетов, contracts/ 4→5 (ADR-032 `axioma_dev_sdk`; донесено до 02/00 в RV-8), metered→v2, plugin_key-uniqueness, serverExtensions-дыра; open (b/c/e) → ADR-раунд #2 (ADR-025/034/036/030); module∩PDP — закрыт RV-8 (06 §6.6) |
| **04** UI Shell & Interface | IA/навигация, lifecycle+ShellCapabilities, инвентарь экранов, composition engine, контракт-ограничитель, owner-first инварианты | ✅ reviewed (RV-5 2026-07-07, правки внесены): S5b, алгебра visibility (§5.4), 6 блоков-носителей §7; RV-8: `ShellRuntimeState` формализован (ADR-045-амендмент), INV-AZ-4 реконсилирован в 06, INV-ID нумерация — опаковая (реестр §3.4) |
| **05** Design System | Визуальный ЯЗЫК: палитра, типографика, значения токенов (DTCG), пиксельная компонентная библиотека, motion, темизация + **выбор Flutter UI-kit** (ADR) | ✅ reviewed (RV-6 2026-07-07, правки внесены): `05_Design_System.md` — **D41 финализирован** (ADR-053), токен-пайплайн D43, ADR-053..057, спайки SP-14/SP-15 (+скоуп RV-6: dark fin.*/data-viz, контраст-контракт); open (c/d) → §12.2; RV-8: §7.5 message/statement по Δ04-1 |
| **06** Roles & Access | Ролевая система: RBAC/ABAC, роли (главбух / бухгалтер / сотрудник) + **custom-роли**, resource-level доступ, делегирование (`expires_at`), пакет `axioma_authz` vs готовое; интеграция с P-1 policy-first + PG RLS + `org_id` + manifest-permissions (03 §7) + composition-gate (04 §5.1) + AI-Tier | ✅ reviewed (RV-2 2026-07-07, правки внесены): `06_Roles_and_Access.md` — **D42 финализирован**, модуль №16 `axioma_authz`, единый PDP, ADR-048..052, спайки SP-12/SP-13; +таблицы `authz_approval`/адресный `authz_rules_version`, break-glass ability, Δ06-1 currency в лимите |
| **07** Internationalization | Мульти-страна/мультивалюта/мультиязычность: country-pack-as-content, IAS 21 functional currency, locale-triple, identifier-registry, фискальный адаптер per-страна; **нормативные ретро-дельты Δ01..Δ06 до IT-0** | ✅ reviewed (RV-7 2026-07-07, правки внесены): `07_Internationalization.md` — D44–D48, ADR-058..062, спайк SP-16; research U8 ✅; RV-7: minor_exponent→0/2/3/4, §10.5 конфликт-правило, дедуп-fallback иностранцев, оговорки индексируемости/COA-имён; open закрыты RV-8 (2026-07-07): PDP-курс = последний spot + staleness-guard (07 §3.4/06 §4.3), `source` в ключе `ref_exchange_rate`, реестр 16 находок материализован (07 §10.0), `ref_working_week`-контент, carve-out DoD §10.4 |
| **08** Reporting & Semantic Layer | report-engine как семантический слой (аналог LookML): централизованные определения метрик, единый контракт `SemanticQuery` для human-drill (04 INV-DRILL-1) + MCP-tool (U3); `rpt_*`-схема; statutory-отчёты контентом (суб-пакет country pack) vs ad-hoc конструктор; мультивалюта на functional currency (07 §3) | ✅ reviewed (RV-9 2026-07-08, правки внесены; F-08 2026-07-07): `08_Reporting_Semantic_Layer.md` — D49–D53, ADR-063..067, спайки SP-17/SP-18, INV-SEM-1..6, Δ01-8/Δ02-6; research U9 ✅ (Perplexity LIVE + adversarial); report-engine = сублой `axioma_data` (НЕ новый модуль, 16=16); presentation-currency — v2+. RV-9: governance двухступенчатый (runtime `can()`+obligations + RLS-компилируемый row-scope — снят «compile-time» over-claim vs 06 §6.4), metric→abilities union, scope_semantics (deny вместо silent-filter), Reject≠пустой результат, transaction-time в as-of, rpt_saved_view отделён, двухуровневый explanation, +lint analytics-read (00 §12.2) |
| **09** AI Orchestration UX | диалоговый контур `axioma_assistant`: лестница автономии Tier 0–3 (per-ability org-max-tier через политики PDP + ADR-010), structured-confirmation-контракт (obligation `confirm`), объяснимость из структурного trace (P10 — не из LLM), anomaly-card → command-bus, multi-tool оркестрация (planner/router/executor/verifier), офлайн-деградация (L0/L1/L2), «права AI ⊆ инициатора» + граница prompt-injection, локаль диалога (uiLanguage) | ✅ reviewed (RV-9 2026-07-08, правки внесены; F-09 2026-07-08): `09_AI_Orchestration_UX.md` — D54–D59, ADR-068..073, спайки SP-19/SP-20, INV-ASSIST-1..7, Δ01-9/Δ02-7; research U10 ✅ (Perplexity LIVE + adversarial); оркестрация = сублой `axioma_assistant` (НЕ новый модуль, 16=16); money-exclusion AI на всех tier; voice/L1 — deferred. RV-9: Tier 3 = standing pre-auth + post-hoc review (реконсилировано с 06 INV-AZ-10), money-exclusion получил носитель (`authz_ability.ai_forbidden` + SDK-guard, 06), tier per-action детерминирован ДО контента + write-набор фризится планом (анти-injection), typed number-slots, facts_hash (TOCTOU), Δ04-4 (AI-регион offline), correlation_id в ai_action_trace |
| **10** Regulatory Cloud (Этап X) | детальный дизайн издательского конвейера: граница издатель↔клиент (`axioma_regcloud` вне 16 SDK-модулей), контент-сервис X1 (TUF на данные, каналы `stable/urgent`×страна), Law Watch Agent X2 (Stages 0–6, schema-constrained LLM = кандидат), review-UI X3, key ceremony X4 (ADR-016), baseline X5 (тайм-гейт), golden/eval X6, entitlements X7, ops/SLA X8, параметризация страной (T2, 07 §2.4) | ✅ reviewed (RV-9 2026-07-08, правки внесены; F-10 2026-07-08): `10_Regulatory_Cloud.md` — D60–D67, ADR-016(формализован+RV-9-амендмент)/ADR-074..078, спайки SP-21(расширен)/SP-22/SP-23, INV-REGC-1..9, Δ01-10/Δ02-8; research R5 + R8 ✅ (Perplexity LIVE + adversarial; «нет Dart-native TUF» повторно подтверждён LIVE RV-9); X5 baseline — тайм-гейтовый item. RV-9: TUF-репозиторий per (jurisdiction, channel) (закрыт мульти-страна rollback-блокер), root-chaining old∧new + snapshot-binding + ed25519-pin + атомарность apply, impact = детерминированная таксономия (не LLM-метка), auto-approve гейтится SP-22 (recall ≥0.99), 2-из-3 = гейт «до первого платящего on-prem», INV-REGC-3 scoped к network-adversary (floor из regc_apply_log) |
| **11** Onboarding & 1C Migration | импорт-адаптеры из 1С (форматы обмена КД3/EnterpriseData/ОСВ), маппинг плана счетов на multi-leg (D32) + COA-as-content (07 §2.1), миграция справочников/остатков/контрагентов (GUID→external id, дедуп через `party_identifier` 07 §5), сверка Σд=Σк (suspense-счёт, аналог 1С-000), onboarding-флоу AiFina (первые 15 минут, empty-states INV-EMPTY-1 04 §7), режимы деплоя (standalone-импорт файлом) | ✅ reviewed (RV-9 2026-07-08, правки внесены; F-11 2026-07-08): `11_Onboarding_1C_Migration.md` — D68–D74, ADR-079..083, спайки SP-24/SP-25/SP-26, INV-MIG-1..7, Δ01-11/Δ02-9; research U11 ✅ (6 запросов Perplexity LIVE + adversarial); скоуп MVP = НСИ+остатки, не история; GUID=external id; source-адаптеры = страно-параметризуемый слой (16=16); import-движок = сублой `axioma_data`. RV-9: гейт переопределён — `suspense_balancing=0 ∧ suspense_unmapped пуст ∧ forward-ОСВ-паритет (target-grain) ∧ source-integrity` (старый `suspense=0` был тавтологичен: unmapped-ноги нетто-нулевые), детерминированный idempotency_key балансовых записей (double-post при resume закрыт), дедуп юрлица по `ru.inn` (КПП = подразделение — live-verified), развёрнутое сальдо 60/62/76 на грануле party, валютные остатки — база импортируется, `migration_run` для мульти-источника, resume-FSM |
| **12** Observability & SLO | наблюдаемость как часть продукта: три класса сигналов (durable-аудит ≠ disposable-телеметрия ≠ health), correlation ID через command-bus (03 §7.1) = `authz_trace_ref`-линковка, телеметрия на трёх контурах (standalone local+bundle без облака / local LAN-агрегация на authority-узел / cloud OTLP+Serverpod-logging), SLO/error-budget критических путей (fiscal/sync/PDP p99<1мс SP-13/tax p99<10мс SP-11/content-apply), алерты+runbook-скелеты, health-as-product (кормит `ShellRuntimeState` 04 §2.1), мониторинг источников RegCloud (X8 publisher-side), приватность 152-ФЗ (opt-in standalone, 2-проходная санитизация без PII, support bundle) | ✅ reviewed (RV-9 2026-07-08, правки внесены; F-12 2026-07-08): `12_Observability_SLO.md` — D75–D81, ADR-084..090, SP-27/28/29, INV-OBS-1..7, Δ01-12/Δ02-10; research R9 ✅ (Perplexity LIVE + adversarial; «нет офиц. OTel Dart» повторно подтверждён LIVE RV-9) → `ObservabilitySink`-абстракция (D77/UV-8); обсервабилити = `obs/`-сублой `axioma_utils`, НЕ модуль №17 — **16=16** (D75). RV-9: bundle-исключение = allow-list (дыра `authz_read_audit` закрыта), correlation_id: envelope-фабрика + root-минт на каждой инициации + read-path минтит PEP (противоречие «bus присваивает vs отклоняет» снято), библиотечные логи вне схемы → drop-by-default, retention per-таблица (read-audit 3 года ≠ бессрочно), «< целевого» → SP-28-держатель, алерт-порог ≠ спайк-цель (sustained-window+headroom), формат id = 128-бит→32-hex OTLP |
| **13** Licensing & Billing | лицензирование/тарификация/расчёты: три денежные плоскости (License ≠ Content-entitlement ≠ Plan-entitlement, калька 1С:ИТС), offline-lease standalone/on-prem (ADR-018 формализован — Ed25519 pure-Dart, fingerprint, anti-tamper=economics-shift), cloud-подписка + РФ-биллинг (CloudPayments/ЮKassa, 54-ФЗ per operation), entitlement-мост в `ShellCapabilities` (04 §2.1), RegHub-комиссия 15%/0%-до-1млн (ADR-035-финал) + выплаты вендорам agent-сплитом (ЮKassa Сплитование/Т-Банк), content-SKU X7 (10 §8), unit-economics baseline | ✅ reviewed (RV-9 2026-07-08, правки внесены; F-13 2026-07-08): `13_Licensing_Billing.md` — D82–D89, ADR-018(формализован)/ADR-035(финал)/ADR-091..096, спайки SP-30/31/32, INV-BILL-1..7, Δ01-13/Δ02-11; research U12 ✅ (Perplexity LIVE + adversarial; Ed25519 pure-Dart и НДС-22% повторно подтверждены LIVE RV-9); RegHub = MoR + agent-payout; billing-backend вне 16 модулей — **16=16** (D82). Закрыты UV-2 + UV-1 бюджетно; комиссия → D87. RV-9: таблица классов verify-fail (tamper→fail-closed ≠ lapse→read-only — конфликт с INV-BILL-2 снят скоупом), операция×плоскость классификация (INV-BILL-1 тестируем; cloud: A вырождена в подписку — оговорено), drift-дефолт ≥K из N + офлайн-реактивация (air-gap lockout закрыт), standalone boxed дефолт = perpetual + emergency-extension, **фактическая правка: эквайринг НДС-exempt ст. 149 НК (live) — «×1,22» снят, юнит-экономика пересчитывается (00 §12.2)**, vendor-tax-status (ОСНО/УСН/НПД) в settlement, фискальный чек-outbox для рекуррента, lic_license/activation → license-authority, cost-to-crack ≥10× (SP-30) |

**Рекомендованный порядок исполнения (порядок ≠ нумерация):** **06 Roles → 05 Design System**.
Роли — несущий cross-cutting инвариант: visibility навигации (04 §1.3), фильтр composition engine
(04 §5.1 deny-by-default), PG RLS/tenancy, AI-Tier gating — все зависят от формальной модели ролей;
без неё корректность UI-композиции недоопределена. Визуальный язык (05) ждёт валидированных
экранов — красить раньше = переделка (D40). UI-kit (U6) — вход в Фазу 05.
**Статус порядка: 06 → 05 → 07 выполнены (2026-07-07). Остаток программы — канонический
реестр запусков с готовыми командами и статус-бордом: `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/RUNBOOK_LAUNCHES.md`**
(RV-1..8 ревью → VS-1 vault-синк → фазы 08–13 → GATE-2 → IT-0; каждый запуск = новая
сессия Fable 5, статус отмечается в RUNBOOK'е). GATE-1 (2026-07-07): NOT-READY; блокер
«мульти-страна не спроектирована» закрыт Фазой 07.

---

## 3. Зафиксированные решения

### 3.1 D1–D23 — перенос из v1/v2 (сжато; детали по ссылке)

| # | Решение (одной строкой) | Источник |
|---|---|---|
| D1 | Dart Everywhere — один язык везде (ADR-001) | v1 §3 |
| D2 | Multi-Repo: приватное ядро + продукты; пакеты `axioma_*` (ADR-002) | v1 §3 |
| D3 | Dual Backend: Serverpod 3 (cloud) + Shelf (local); SDK абстрагирует data-layer (ADR-003) | v1 §3 |
| D4 | AI via MCP only; прод — российские LLM (ADR-004/012) | v1 §3 |
| D5 | Finance Immutability: append-only, сторно-only, бессрочный аудит (ADR-005) | v1 §3 |
| D6 | Plugin Isolation через AxiomaContext; raw SQL запрещён (ADR-006) | v1 §3 |
| D7 | Offline-First Sync: SyncQueue, идемпотентность, LWW+история (ADR-007) | v1 §3 |
| D8 | Money = int minor units; `double` — lint-ошибка (ADR-008) | v1 §3 |
| D9 | Versioning Policy: матрица совместимости SDK↔продукты (ADR-009) | v1 §3 |
| D10 | AI Write Tiers 0/1/2; деньги AI недоступны (ADR-010) | v1 §3 |
| D11 | Hardware via FFI: ККТ/принтеры (ADR-011) | v1 §3 |
| D12 | Stack Lock 2026-06 (см. §6 здесь) | v1 §3 |
| D13 | ~~AiFina: два режима деплоя (cloud / on-premise)~~ → **superseded D28** | v1 §3 |
| D14 | Данные в РФ (152-ФЗ), дефолт Yandex Cloud; финдоки ≥5 лет | v1 §3 |
| D15 | Маркетплейс плагинов AiFina: v1 battery-included | v1 §3 |
| D16 | Offline-модель по типам сбоя (LAN/internet/cloud/device) | v2 §3 |
| D17 | Local hub / authority node обязателен в контуре AiResto | v2 §3 |
| D18 | POS не ждёт печать: printer dispatcher | v2 §3 |
| D19 | Маршрутизация кухни — first-class домен (station/route/KOT/coursing) | v2 §3 |
| D20 | Плагины Flutter: AOT/store-ограничения ⇒ server-driven/config-driven, не remote code | v2 §3 |
| D21 | Degrade policy на каждый offline-критичный device-class | v2 §3 |
| D22 | Station-level hardware profile обязателен | v2 §3 |
| D23 | Explicit install/upgrade contract (version lanes, см. D34) | v2 §3 |

### 3.2 D24+ — новые решения v3 (полные формулировки)

| # | Решение | Обоснование / ADR |
|---|---|---|
| **D24** | **Темпоральный налоговый движок = отдельный модуль SDK `axioma_tax` (№14)**, НЕ расширение `axioma_finance`. Позиция в графе — между `axioma_data` и `axioma_finance`; критический путь Этапа 1 становится `utils → events → core → data → tax → finance`. Причины: (i) правила шипятся данными — движку нужен свой bounded context `tax_*`; (ii) `axioma_finance` остаётся чистой двойной записью, иначе монолит; (iii) AiResto-фискализация использует движок без finance-зависимостей. `axioma_regcontent` — модуль №15. Итого модулей SDK: **15** *(→ 16 c `axioma_authz` — D42-финал, `06_…`)* | `01_…` §3.3, ADR-014, ADR-022; V3 A-1/C-2; развилка закрыта — §11.2 |
| **D25** | **Rules-as-data, enum-ставки упраздняются.** `VatCalculator.of(TaxRule.vat20)`, `VatRate`/`TaxSystem`-enum'ы (axioma_finance §E, axioma_fiscal §B–C) мигрируют на `TaxRuleResolver(date, jurisdiction, СНО, context) → правило из БД`. Расчёт — чистая функция `calculate(ruleset, facts)` с evaluation trace; лёгкая битемпоральность (valid time + knowledge time). **Чек AiResto и проводка AiFina считаются ОДНИМ движком** (иначе чек ≠ проводка = нарушение 54-ФЗ при реформе НДС-2026) | `01_…` §3 целиком; V3 V-6/V-7/V-10; ADR-014 |
| **D26** | **Регуляторный контент-пакет `.atcp`** — подписанный (TUF) ZIP чистых ДАННЫХ (правила/справочники/golden-тесты/провенанс), никогда кода. Клиентский модуль `axioma_regcontent`: verify → schema-валидация → dry-run → транзакционное применение через TemporalRepository → golden-прогон → реестр. Version lane `contentPackVersion` добавляется в ADR-009. Rollback — только supersedes-пакетом. Air-gapped импорт файлом для standalone/on-prem/AiResto | `01_…` §4; ADR-016; V3 G-1..G-5 |
| **D27** | **Law Watch Agent + контент-сервис = отдельный облачный продукт «Regulatory Cloud»** (Этап X), ВНЕ клиентского SDK и вне репо продуктов. Пайплайн: официальные источники (pravo.gov.ru, api.duma.gov.ru, regulation.gov.ru — бесплатны, тексты НПА не охраняются АП) → structural diff → schema-constrained LLM-экстракция → rule-валидаторы → **human-in-the-loop для всех high-impact** → threshold-подпись → публикация. LLM = кандидат-экстрактор (F1~0.7), не финальное решение. СПС (Консультант/Гарант) — только справочный канал валидатора, не источник данных | R5 §1–5; ADR-016; V3 G-2 |
| **D28** | **AiFina: ТРИ режима деплоя** — `standalone` (один процесс: Flutter Desktop + embedded ядро + SQLite, файловый аналог 1С) / `local server` (Shelf или Serverpod локально + PG/SQLite) / `cloud` (Serverpod + PG multi-tenant). Заменяет D13. Логическая модель данных **идентична** во всех трёх (доказательство — `01_…` §7.2); отличие — только глубина defense-in-depth (RLS/EXCLUDE — PG-надстройки). Врезка Architecture_AiFina §0/§1 «Server ≠ Client всегда» пересматривается ADR-015 (у 1С есть файловый режим — аналогия была неполной). Матрица — §5 здесь | `01_…` §7; R6 §3/§6; ADR-015; V3 V-2/D-1 |
| **D29** | **Глобальная PK-политика: ULID для всех PK, autoincrement запрещён** (custom-lint + code-review гейт). Причина: слияние standalone-баз в сервер, офлайн-синк, mode-migration ETL без remap ключей. Путь миграции между режимами: собственный Drift-ETL (не pgloader), сверка по инварианту Σдебет=Σкредит | `01_…` P6, ADR-023; R6 §7 п.1; V3 D-2/D-3 |
| **D30** | **Иерархия SDK: base → продуктовый слой → вертикаль, без форков.** (a) **Base AxiomaErpSdk** — 16 модулей, слои: core (`core/utils/events/plugins/router`) → data (`data/sync/authz`) → **tax** (`tax/regcontent`) → finance → domain (`docs/parties` — по мере появления) → hardware (`fiscal/receipt`) → UI/AI (`ui/mcp/assistant`). (b) **Продуктовый слой = тонкий пакет-конфигурация**: `aifina_sdk` / `airesto_sdk` — Dart-пакеты, содержащие ТОЛЬКО: список модулей ядра (compile-time registry), продуктовые плагины, DI-бандл/feature flags, тему, MCP-tool-набор, deploy-профили. Продуктовый код НЕ переопределяет ядро — только конфигурирует и добавляет плагины. (c) **Будущая вертикаль** (строительство и др.) = новый пакет-конфигурация + вертикальные плагины; ядро не форкается. (d) **Правило продвижения**: логика, понадобившаяся 2+ продуктовым слоям, поднимается в base (domain-слой) через ADR-заявку — не копируется. CI-матрица «SDK × продуктовый слой» — compat-lane Фазы 0 | ADR-022; V3 C-1/C-4 |
| **D31** | **Схемой БД владеют исключительно Drift-миграции Axioma.** Serverpod ORM в cloud — транспорт/auth, `enableMigrations: false`. Два владельца схемы запрещены | `01_…` ADR-020; V3 V-3 |
| **D32** | **Журнал — multi-leg**: `fin_journal_entry` (header) + `fin_journal_line` (≥2 ноги, Σд=Σк). Для простых операций — хелпер `Ledger.postSimple(debit, credit, amount)`; UI AiFina не усложняется. Требует обновления `Database_Schema (AiFina)` — не молча | `01_…` §2.4/§10.4 |
| **D33** | **Расширяемость схемы**: JSON-колонка `ext` + реестр `ext_field_def` + генерируемые индексы (PG expression/GIN, SQLite generated columns); тяжёлые домены плагинов — таблицы `plg_*` с независимыми миграциями. EAV запрещён; runtime-DDL на ядре запрещён; деактивация плагина не удаляет данные. Предусловие — спайки SP-2/SP-3 | `01_…` §5; ADR-017; V3 E-1..E-6 |
| **D34** | **Version lanes (узаконены + дополнены)**: `sdkVersion`, `schemaVersion`, `syncProtocolVersion`, `pluginManifestVersion`, `aiToolSchemaVersion`, `hardwareDriverVersion`, `installerVersion` (v2 §8.1) + **`contentPackVersion`** (новый). Каждый lane — отдельный compatibility gate | v2 §8.1 + `01_…` §4.4; V3 G-1 |
| **D35** | **Скоуп налогов AiFina (MVP): «расчёт-для-прогноза»** — сколько отложить, налоговый календарь, напоминания, объяснимость; НЕ декларации/КУДиР/ЕНС-сверка (те — v1.1+/v2 контентом и отчётами, ядро уже готово). Требует финального утверждения ADR-019 ДО старта эпика TAX | `01_…` §10.5; ADR-019; V3 V-1; §11.5 здесь |
| **D36** | **Payroll — отдельный продукт-плагин с отдельным решением** (считать vs импортировать); наивный расчёт запрещён. Ядро в MVP держит только импорт проводок ЗП | ADR-021; V3 V-4 |
| **D37** | **Оболочка SDK-уровня = host-owned declarative composition** (`axioma_ui` host + `axioma_router` контракт; AiFina/AiResto — эталонные сборки). Два ортогональных реестра слотов (shell vs screen); **бюджет композиции на ДВА измерения** — способ (конечный словарь блоков/архетипов) И объём (лимит разделов ≤7±2, глубина ≤2, запрет оконного стекинга). Прямой ответ на «меню без конца» 1С: eligibility≠visibility, `navigable:false` для вторичных экранов. Запрет императивного plugin-owned (Obsidian) и xpath-вклада (Odoo) | `04_…` §1/§5; ADR-039..042; U1/U2 |
| **D38** | **`ShellCapabilities = deployCaps(DeployProfile) ⊕ entitlementCaps(org)`** — контур деплоя не ветка в коде, а декларативный контракт; **один build-артефакт** на 3 контура (D28); регионы capability-gated (hide, не disable); staged startup S0–S7 + двухфазный bootstrap. Инварианты: два admin-яруса (`instanceAdmin` в standalone/self-hosted, ОТСУТСТВУЕТ в cloud) ≠ `orgAdmin`; **`multiOrg` ≠ cloud**; `hostedBilling` — plan-флаг. Разработчик модуля не пишет startup-код и не ветвится по контуру (`requiresCapability`). **RV-8/ADR-045-амендмент:** динамическое рантайм-состояние (`connected`/`syncBacklog`/`contentStaleness`) — отдельная реактивная грань `ShellRuntimeState`, НЕ caps (04 §2.1) | `04_…` §2; ADR-045/046; U4; правка ADR-015 |
| **D39** | **Контракт-ограничитель («нельзя сделать кашу by construction»)**: конечный двухуровневый словарь блоков (нет `raw/canvas/html/custom-widget` — отсутствие примитива, не запрет); правило «модуль потребляет **intent-роль, не значение**» (нет визуального пропа в AXF); AXF-экран не видит рендер-дерево оболочки. **AI-first DX**: собственный MCP-сервер отдаёт агенту РОВНО санкционированный UI-кит (сильнее линта); MCP-кит и Stage-A lint — из одного реестра словаря. Расширяет запреты ADR-037 (+hardcoded visual value) | `04_…` §6; ADR-043/047; U5 |
| **D40** | **Визуальный ЯЗЫК вынесен в отдельную Фазу 05 (Design System)** — палитра, типографика, значения токенов, пиксельная компонентная библиотека, motion, темизация. Красится ПОСЛЕ фиксации экранов и словаря блоков (Фаза 04) → минимум переделки. Фаза 04 задаёт лишь ФОРМУ контракта (каталог intent-ролей, DTCG-совместимый), не значения | `04_…` §6.2/§12; развилка §11.2 04 |
| **D41** | **[ФИНАЛИЗИРОВАН Фазой 05 → `05_Design_System.md` §2/ADR-053; амендмент ERP-IMPL D43]** Базовый Flutter UI-kit = **Material 3 + DTCG-токен-слой** (тема/формы/навигация; Linux/desktop first-class). Тяжёлые виджеты — **pluggable за адаптером `axioma_ui`**, но дефолт теперь OSS `trina_grid`+`fl_chart`, экспорт CSV+печать; Syncfusion не обязательная зависимость и требует отдельного решения. Forui/shadcn/Moon не включаются, kit-типы не покидают `axioma_ui`. | U6; `05_…` §2; `04_…` §6/§4.3; D40; ERP-IMPL D43 |
| **D42** | **[ФИНАЛИЗИРОВАН Фазой 06 → `06_Roles_and_Access.md`; уточнения: casbin-dart НЕ включён (один язык политик — AXF, условия пересмотра 06 §13.1), `axioma_authz` = модуль №16, +INV-AZ-1..10, ADR-048..052]** Ролевая модель = **гибрид RBAC (должностной пол: главбух/бухгалтер/сотрудник + SoD) + ABAC-оверлей (контекст: статус/сумма/канал/`ai_tier`) + узкий ReBAC (ownership/delegation с `expires_at`)** в собственном пакете **`axioma_authz`** (pure-Dart, **offline-by-design** — внешние OpenFGA/SpiceDB дисквалифицированы standalone-контуром, они сетевые). **Единый PDP** `can(subject,action,resource,context)→Decision` — один источник прав для UI composition-gate (04 §5.1) + command-bus (03 §7.1) + MCP tier-gate (04 INV-ASK-1) + генерации PG RLS + read-audit (запрет дублирования логики прав — боль 1С §3.6). ABAC-условия на существующем AXF-DSL (не второй язык); `ability ≡ manifest-permission` модуля; `casbin-dart` — опц. внутренний matcher; Cedar — референс верифицируемости; AzGuard (Laravel) — концепт-референс, код НЕ портируется. Спайки Фазы 06: SP-authz-1 (RLS из policies), SP-authz-2 (латентность PDP в write-path) | U7; P-1 §3.6 `01_…`; `03_…` §7; `04_…` §1.3/§5.1/§7 |
| **D43** | **Design-tokens-as-data пайплайн** (Фаза 05 → ADR-054): source of truth значений = DTCG-JSON в `axioma_ui/theme/tokens/` (3 слоя primitive→semantic→component; resolver-оси mode light/dark × density comfortable/compact/dense/touch) → codegen ColorScheme+ThemeExtension (`generated/` — только codegen, CI-diff гейт как у RLS-компилятора). MCP-кит (ADR-047) и Stage-A lint читают тот же реестр; contrast-lint (WCAG AA по токен-JSON) + golden-матрица каталога (mode×density) — блокирующие CI-гейты; смена темы/бренда/white-label = токен-пакет без пересборки модулей. Типографика: Inter (бандлится, tabular figures обязательны в числовых контекстах) + JetBrains Mono. Финансовая семантика: расход ≠ красный, красный зарезервирован за алертами/сторно; смысл никогда не только цветом | `05_…` §3–§11; ADR-054..057 |
| **D44** | **Country pack as content (Фаза 07 → ADR-058):** страна = контент-пакет (`.atcp` += обязательное `jurisdiction`, lane/TUF-каналы per-страна): COA, календарь, схемы идентификаторов, реестровые статусы, налоги; statutory-отчёты — отдельный суб-пакет. **Org scoped на одну страну** (`core_organization.country_jurisdiction_id`); мультистрановость инсталляции — через org-изоляцию (модель Odoo, анти-паттерн SAP B1). РФ = первый country pack (T1), СНГ — T2 по customer discovery. DoD: T1→T2 без миграций схемы | `07_…` §2; U8 §C |
| **D45** | **Мультивалютная модель (Фаза 07 → ADR-059, IAS 21):** `functional_currency` — атрибут org; нога журнала хранит обе суммы (`amount_minor`+`currency` transaction / **`base_amount_minor`** functional — переименование `rub_amount_minor`); Σд=Σк в functional. Новая `ref_currency` (ISO 4217 `minor_exponent` + rounding-профиль, сид SIX List One); `ref_exchange_rate` → `(from,to,rate_type,date,source)`+method (RV-8: source в ключе, каталог `ref_rate_source` — контент; PDP-лимиты — последний spot + staleness-guard, 07 §3.4). `Money` = amountMinor+currency (same-currency ops, allocate largest-remainder) — амендмент ADR-008. **MVP функционально остаётся RUB** — меняются формы, не функциональность; активация мультивалюты v1.1 | `07_…` §3; U8 §A |
| **D46** | **Locale-triple + i18n (Фаза 07 → ADR-060):** три ортогональные оси `uiLanguage`/`formatLocale`/`jurisdiction` в Session-грани (`LocaleContext`, стадия S5b); i18n данных = JSONB locale-map `*_i18n` с fallback (SP-16); UI-строки ядра — ARB/gen-l10n, `Failure` = code+params; блоки 04 — locale-разрешаемые поля (`message`, не `message_ru`); RTL — structural-ready (lint `no-non-directional-geometry`), зеркалирование/CJK — deferred | `07_…` §4; U8 §B |
| **D47** | **Identifier/industry registry (Фаза 07 → ADR-061):** `party_identifier (scheme, value)` по ISO 6523 вместо колонок ИНН/КПП/ОГРН (`ru.inn`-схемы — контент); `party_industry_code (scheme, code)` + ISIC-pivot вместо okved-колонок; `party_status.status_kind` → каталог-контент; `tax_tax.in_ens` → `attrs JSON`. Дедуп — по приоритетной схеме юрисдикции | `07_…` §5; U8 §C.3 |
| **D48** | **Фискальный адаптер per-страна (Фаза 07 → ADR-062):** `axioma_fiscal` = `core/` (jurisdiction-agnostic чек: case-поля, очередь, recovery H6) + `adapters/ru_ffd/` (ФФД 1.2 + АТОЛ FFI + ОФД + tax_bridge); «СНО» уходит из generic-контрактов (`TaxFacts.regime_code`); **fiscalization ≠ e-invoicing** (ЭДО — отдельный слой, не адаптер). M2.3-скоуп не меняется — меняется граница модуля | `07_…` §6; U8 §C.5 |
| **D49** | **Report-engine = семантический сублой `axioma_data` (Фаза 08 → ADR-063):** report-engine как семантический слой (аналог LookML) — НЕ новый модуль (16 пакетов = 16); живёт в `axioma_data/lib/src/reporting/` (projection-концерн, рядом с `projection_builder`). Enforcement governed-core — существующий lint `axioma_no_raw_sql` (весь аналитический SQL — только в `axioma_data`). Отклонён `axioma_report` #17 (wide-blast без выгоды, Rule of Three не сработал) | `08_…` §2; U9 §1/§6 |
| **D50** | **Единый контракт `SemanticQuery` (Фаза 08 → ADR-064, реализует INV-DRILL-1):** `{describe·validate·run}` — ОДИН контракт для human-drill (04 §7) и MCP-metric-tool (`list/describe/validate/run_query`, U3); НЕ text-to-SQL — агент выбирает из governed-каталога; PDP-предикат Authz-грани инжектится в metric-SQL на **compile-time** (права AI ⊆ прав инициатора, амендмент ADR-010); `run` возвращает explanation-data (объекты + компилированный SQL) для explain P10/audit | `08_…` §4; U9 §4 |
| **D51** | **Statutory контентом vs ad-hoc конструктор (Фаза 08 → ADR-065, амендмент ADR-058):** statutory-отчёты = отдельный суб-пакет country pack (`l10n_xx_reports`, Odoo-правило) — шаблон-контент, не конструктор; ad-hoc конструктор — metadata-driven над семантическим слоем, читает `statutory_safe`-меры (официальные балансы), НЕ переизобретает учётную логику; мера тегирована `currency_role` + `statutory_safe` | `08_…` §6; 07 §2.1; U9 §3 |
| **D52** | **Мультивалютные отчёты на functional currency (Фаза 08 → ADR-066):** агрегаты в `base_amount_minor` (functional, I1); transaction currency сохраняется (drill-деталь); presentation currency (консолидация) — **deferred v2+** (07 §3.1); closing-курс — только отчётная переоценка `fin_fx_revaluation`, в real-time НЕ используется (07 §3.4); рендер — `money`-примитив (05 Δ05-1) | `08_…` §7; 07 §3 |
| **D53** | **Метрика-как-контент + rollup (Фаза 08 → ADR-067):** определения — `rpt_*`-контент (semantic_model/metric/dimension), версионируемые; типы simple/cumulative/ratio/derived — first-class в реестре, НЕ table-calc в layout (INV-SEM-5); hot-агрегаты — `rpt_rollup` (disposable P5); движок — SQL над Drift/SQLite, DuckDB deferred (UV-4). Все `rpt_*` — не несущие → DoD 07 §10.4 | `08_…` §3/§5; U9 §2/§6 |
| **D54** | **Оркестрация = control-layer, сублой `axioma_assistant` (Фаза 09 → ADR-068):** оркестрация AI-диалога — сублой `orchestration/` в `axioma_assistant` (planner/router/executor/verifier/ux-state), НЕ новый модуль (16=16); LLM — **инжектируемая capability** (DI продуктового SDK, росс. модель D4), НЕ ядро цикла → детерминированная часть переживает офлайн; write AI — только через command-bus. Отклонён `axioma_orchestrator` #17 | `09_…` §2; U10 §3 |
| **D55** | **Лестница автономии Tier 0–3 = per-ability org-max-tier (Фаза 09 → ADR-069, формализует INV-ASK-1+ADR-010):** Tier 0 read/explain/sim · 1 create-draft (заперт `draft`) · 2 write → structured confirmation · 3 auto-act (org-opt-in); автономия конфигурируется per ability-класс через политики PDP (НЕ глобальный слайдер); tier-матрица политиками, не кодом; **движение денег AI недоступно на ЛЮБОМ tier** (ADR-010/D10) — свойство набора abilities, не значения tier | `09_…` §3; U10 §1/§4 |
| **D56** | **Structured-confirmation-контракт (Фаза 09 → ADR-070, реализует obligation `confirm`):** `ConfirmationPackage {summary·scopes·diffs·warnings·tier·obligations·commands}` — ревью inspectable-изменений (diff before/after, per-scope accept, top-level impact, action-labeled кнопки), барьер на PDP (06 §4.3), не UI; signoff = immutable-артефакт (`sys_audit_record`+`ai_action_trace`); financial writes = reversal, не destructive edit (append-only 01) | `09_…` §4; 06 §4.3; U10 §1 |
| **D57** | **Объяснимость из структурного trace (Фаза 09 → ADR-071, P10-дисциплина):** explanation = `SemanticQuery.explanation` (08 §4) ⊕ `calculate()`-trace (01 §3.7) ⊕ `authz.explain()` (06) — НЕ из свободной генерации LLM; всякое число в ответе несёт `source_entries` (drill INV-DRILL-1); LLM формулирует текст вокруг посчитанных чисел, не сами числа → против hallucinated numbers by construction | `09_…` §5; U10 §2/§5 |
| **D58** | **Офлайн-деградация AI (Фаза 09 → ADR-072):** ladder L0 (full cloud) / L1 (on-device small-model — deferred, UV-5) / L2 (детерминированный: command-palette/шаблоны/cached/queued — MVP); capability-banner отражает `ShellRuntimeState.connected` (04 §2.3); **silent cloud-fallback запрещён** — degrade сжимает обещание явно; router не зовёт cloud молча | `09_…` §7; 04 §2.3; U10 §3 |
| **D59** | **Граница AI-authority + prompt-injection (Фаза 09 → ADR-073, амендмент ADR-010):** tier и scope деривируются ТОЛЬКО из аутентифицированной сессии инициатора; вывод tool'а и контент документа (memo/инвойс/договор) — **untrusted data, НИКОГДА не instruction** (data/instruction-каналы разделены; scope зафиксирован до чтения контента); «agent inheritance» исключён — нет отдельной AI-identity, actor-оверлей над правами человека, всегда ⊆ | `09_…` §8; U10 §5 adversarial |
| **D60** | **Граница издатель↔клиент (Фаза 10 → ADR-074):** Regulatory Cloud = приватный облачный сервис-издатель `axioma_regcloud` (Law Watch Agent, review-UI, packager, signer) — **вне репо продуктов и вне 16 SDK-модулей** (16=16; publisher-инфра, НЕ SDK-пакет). Клиент `axioma_regcontent` (№15) получает только подписанные ДАННЫЕ; **код в пакете запрещён (P9)**. Контрактные швы = формат `.atcp` (01 §4) + схема RuleChange + TUF-метаданные | `10_…` §2; R5 §4; R8 §1 |
| **D61** | **TUF на данные + ручная клиентская верификация (Фаза 10 → ADR-016):** пакеты — immutable TUF-targets (root/targets/snapshot/timestamp); **нативного Dart/Flutter TUF нет (R8)** → `axioma_regcontent` реализует **минимальную ручную верификацию** (threshold-подписи, монотонность версий, expiry — только 4 базовые роли, delegated не нужны) и **персистит TUF-state** (`regc_tuf_state`, Δ01-10) для rollback/freeze/replay-защиты через рестарт и офлайн. Signer издателя — python-tuf/go-tuf | `10_…` §3.4; R8 §1 |
| **D62** | **Key ceremony (Фаза 10 → ADR-016 формализован):** root-ключ **offline** (air-gap/HSM, разделение обязанностей); threshold целевая **2-из-3** (контент-редактор + релиз-инженер + резерв); при bus factor = 1 на старте — временно **1-из-2 с датой пересмотра** (честный компромисс, R-15); процедуры ротации (root — церемонией, новый подписан старым+новым ключом) и компрометации (revocation/out-of-band редистрибуция root) | `10_…` §6; R8 §1; R-7/R-15 |
| **D63** | **Law Watch Agent = Stages 0–6 (Фаза 10 → ADR-075):** детерминированный сбор (per-страна, с fallback — api.duma техработы V1) → ingest/normalize (snapshot append-only) → relevance-каскад (~95% отсев + FN-sampling) → structural diff → **schema-constrained LLM-экстракция RuleChange** (constrained decoding гарантирует формат, НЕ семантику — R8; F1 ~0.6–0.8) → rule-валидаторы → routing по impact. **LLM = кандидат, НИКОГДА не финал на high-impact**; retrieval-centric + diff как митигация галлюцинаций (58–88% R8) | `10_…` §4; R5 §3; R8 §2 |
| **D64** | **Human-in-the-loop routing (Фаза 10 → ADR-076):** review-UI side-by-side (оригинал+diff+RuleChange+confidence; accept/correct/reject); очереди A (auto low-impact + **sampling-аудит 1–5%**) / B (quick) / C (**high-impact→человек**, критичное→double-review); escalation при rejection>5%/48ч; правки reviewer'а → eval-set; agreement-rate monitoring | `10_…` §5; R8 §3 |
| **D65** | **Параметризация страной (Фаза 10 → ADR-077):** конвейер per-страна (источники/валидаторы/консультант/golden — свои); формат `.atcp` вендор- и страно-нейтрален (07 §2.4); **T2 = новый инстанс конвейера, НЕ переделка формата и НЕ изменение клиентского контракта**; каналы `stable/urgent` × страна; org — одна страна (07 §2.2) | `10_…` §10; 07 §2.4 |
| **D66** | **Content entitlements + этика (Фаза 10 → ADR-078):** биллинг-**B** (00 §11.4 — контент в SaaS-тарифах + отдельный SKU on-prem/standalone); **entitlement-lapse → последний применённый контент read-only, обновления стоп, staleness-баннер; применённые правила НИКОГДА не стираются** (INV-REGC-9); staleness↔entitlement; детальная тарификация (цена X7 `[UNVERIFIED]`) → Фаза 13 | `10_…` §8; 00 §11.4-B; 04 §2.1 |
| **D67** | **Ops-контур + SLA (Фаза 10, часть ADR-075):** каденция baseline `stable` 2 нед (Sovos) + `urgent` out-of-band (R-11 lag); SLA доставки от публикации закона (жёстче high-impact); мониторинг источников (api.duma техработы!); unit-economics прогонов (источники бесплатны, OPEX = LLM min diff-подходом + человек-валидатор — R-9) | `10_…` §9; R5 §6 |
| **D68** | **Скоуп миграции из 1С MVP = НСИ + входящие остатки, НЕ история документов (Фаза 11 → ADR-079):** дефолт L1 (справочники + остатки на дату перехода); история остаётся в **архивной базе 1С**; документы периода — опция L2 за флагом; L3 (полная история) не поддерживается MVP. Обещание клиенту калибруется по уровню (практика U11 §3: история = лавина расхождений) | `11_…` §2.1; U11 §3 |
| **D69** | **Import-пайплайн staging-first (Фаза 11 → ADR-080):** транспорт → **staging** (`imp_*`, сырьё) → validate (XSD+кодировка+checksum+целостность) → normalize → map → post (`Ledger`) → reconcile; **идемпотентность по `(source,kind,external_id)`**; фоновые import-jobs per-tenant; переиспользует существующий staging `imp_batch`/`imp_row`/`doc_draft_entry` (01 §2.7). Битая кодировка/обрезанный файл/повторный прогон (U11 §7) → staging-first делает ошибки видимыми и переигрываемыми | `11_…` §2; U11 §7 |
| **D70** | **1С GUID = интеграционный external id, НЕ бизнес-ключ (Фаза 11 → ADR-081):** GUID/Ref нестабильны между базами (U11 §4) → `party_identifier` схема `1c.guid` (source-scoped, контент, не дедуп-ключ) + `imp_identity_map` (GUID→internal ULID); **дедуп по приоритетной схеме юрисдикции** `ru.inn`/`ru.kpp` (07 §5.1), merge-UI; нормализация справочника ДО переноса проводок | `11_…` §5; 07 §5; U11 §4 |
| **D71** | **COA-маппинг = контент-правила + suspense-счёт (Фаза 11 → ADR-082):** целевой COA = шаблон country pack (07 §2.1), инстанцируется per org; `imp_account_map` (контент-редактируемые правила source-счёт+субконто → target `fin_account_version`+аналитики, N→1); субконто → расширяемые аналитики (`ext`, не «5 субконто»); unmapped → **suspense-счёт** (`fin_account.kind=suspense`, аналог 1С-000) | `11_…` §4; 07 §2.1; 01 §2.4 |
| **D72** | **Входящие остатки = multi-leg против suspense + reconciliation-гейт (Фаза 11 → ADR-082):** каждое сальдо = нога на рабочий счёт + контр-нога на suspense (D32; append-only I2, Σд=Σк по `base_amount_minor` I1); раздельная загрузка (бухучёт/склад/взаиморасчёты/внебаланс). **Миграция не «done», пока `Σд=Σк ∧ suspense=0 ∧ ОСВ-паритет` не зелены** (INV-MIG-3); остаток suspense = осознанная нога, человек разбирает; несальдовые счета с остатком → флаг ошибки | `11_…` §6; 01 §9.1; U11 §5 |
| **D73** | **Onboarding первые 15 минут = визард + empty-states активации (Фаза 11 → ADR-083):** визард (профиль орг→COA из country pack→выбор источника→**AI-маппинг с confidence**→preview/soft-валидация→**заполненный дашборд+P&L** 08 §4); empty-states = guided decision (INV-EMPTY-1 04 §7, 4 типа/3-полевой копирайт), demo-компания, rollback (reversal не delete). AI-маппинг = tier-gated ability ассистента (09 §3, Tier ≤ draft, **human accept на post финансов**) | `11_…` §7; 04 §7; 09 §3 |
| **D74** | **Режимы деплоя импорта (Фаза 11):** standalone = **импорт файлом** (air-gap, тот же канал, что контент-пакеты D28); local/cloud = файл + guided upload, фоновые import-jobs per-tenant; **логическая модель импорта идентична** во всех трёх контурах; onboarding-визард — один build-артефакт, ветвление только `ShellCapabilities` (04 §2). Source-адаптеры 1С (EnterpriseData/ОСВ) = **страно-параметризуемый слой** (как fiscal `ru_ffd` 07 §6); generic пайплайн + визард = сублой `axioma_data`/продукт — **16=16** | `11_…` §8/§10; 00 §5 |
| **D75** | **Observability = сквозной сублой, НЕ модуль №17 (Фаза 12 → ADR-084):** `obs/`-фасад в `axioma_utils` (структурный лог + correlation-context, zero-dep, на дне графа — сквозная обсервабилити не создаёт обратных рёбер, аналогия `Authz`-грани); грань `ObservabilitySink`/`TelemetryContext` в `contracts/`; local ring-buffer-синк = `axioma_data`, OTLP-экспортёр = продуктовая проводка, SLO-конфиг = ops-артефакт. Отклонён `axioma_observability` #17 (wide-blast без выгоды, Rule of Three не сработал — как D49/D54). **16=16** | `12_…` §2.3; §11 F-12.1 |
| **D76** | **Correlation ID через command-bus envelope (Фаза 12 → ADR-085):** единый write-path (03 §7.1) присваивает `correlation_id` (W3C-traceparent-совм.) + `causation_id`; протаскивается в sync-batch/fiscal-op/print-job/KOT/MCP-tool; границы процессов (LAN/cloud) переносят его заголовками. **`correlation_id` = `authz_trace_ref`-линковка** — один ключ соединяет `sys_audit_record` (write), `authz_read_audit` (read), telemetry-span, НЕ сливая сторы. Команда без него отклоняется (fail-closed для линковки аудита) | `12_…` §3; 03 §7.1; 06 §6.5 |
| **D77** | **Вендор-абстрагированный OTLP, без жёсткой OTel-зависимости (Фаза 12 → ADR-086):** **официального Dart OpenTelemetry SDK НЕТ** (R9 LIVE 2026-07-08 — Dart «последний топ-15 язык без офиц. SDK»; Dartastic на рассмотрении донатом, Workiva traces=Beta/metrics=Alpha/**logs=Unimplemented**) → прямая зависимость = R-11-класс риск. Целевой проводной формат = **OTLP**, SDK за адаптером `ObservabilitySink`; дефолт MVP — собственный структурный лог-пайплайн (correlated by trace_id), OTLP-экспортёр опц. (cloud). Логи OTel в Dart не реализованы → своя лог-линия | `12_…` §2.3; R9; UV-8 |
| **D78** | **Телеметрия на трёх контурах — модель идентична, отличается экспортёр (Фаза 12 → ADR-087):** как D28 для данных. **Standalone** = local SQLite ring-buffer + support bundle, **облака нет**, upload только opt-in/air-gap. **Local server** = LAN-агрегация телеметрии устройств на authority-узел (D17), опц. Litestream/коллектор. **Cloud** = полный OTLP + встроенные Serverpod logging/slow-query (ADR-003). Один build-артефакт, ветвление — `ShellCapabilities` (04 §2) | `12_…` §4; 00 §5; ADR-003 |
| **D79** | **SLO/error-budget для критических путей (Фаза 12 → ADR-088):** каталог SLI — fiscal-op success+uncertain-rate (H6), sync backlog-age+drain, PDP `can()` **p99<1мс** (SP-13), tax `calculate()` **p99<10мс** (SP-11), content-apply success+staleness-age, print/KDS queue-lag, command-bus write success/p95. Каждый SLO несёт error budget + **burn-rate**-алерт, детерминированно из измеренных SLI (не эвристик); алерт без runbook не заводится. Числовые цели доступности по контуру (in-venue vs cloud) — ops-конфиг, калибровка SP-28 | `12_…` §5/§6; 00 §8 (SP-11/13/19) |
| **D80** | **Приватность/телеметрия/support bundle (Фаза 12 → ADR-089, 152-ФЗ):** телеметрия в standalone — **opt-in**, согласие локально, отключение **очищает** telemetry-store. **2-проходная санитизация** (на запись — app-generated; на экспорт — library-generated): ни PII, ни контента документов (untrusted 09 §8), ни сырых финзначений, ни ПДн. Support bundle = временное окно + manifest + редакция, **user-initiated**, at-rest SQLCipher; аудит-класс (`sys_audit_record`/`ai_action_trace`/`regc_apply_log`) в bundle НЕ попадает. Cloud — под tenancy, данные в РФ (D14) | `12_…` §8; R9; D14 |
| **D81** | **Health-as-product + мониторинг RegCloud (Фаза 12 → ADR-090):** обсервабилити-сублой вычисляет health-сигналы (`connected`/`syncBacklog`/`contentStaleness`/disk-free/license-deadline/migration-status) → реактивная грань `ShellRuntimeState` (04 §2.1) → capability-banner (04 §2.3); наблюдаемость = продуктовая поверхность (v2 §4.2), не только ops-дашборд. **Мониторинг источников RegCloud** (X8): `axioma_regcloud` = publisher-инфра вне 16 модулей (D60) → своя ops-телеметрия (source-freshness heartbeat api.duma/pravo.gov.ru — R-11, agreement/rejection-rate escalation >5%/48ч D64, SLA доставки D67) — отдельный домен, НЕ клиентский PII | `12_…` §7/§8; 04 §2.1; 10 X8 |
| **D82** | **Licensing/billing = сублои + publisher-инфра, НЕ модуль №17 (Фаза 13 → ADR-091):** license-verify = офлайн-сублой `licensing/` в `axioma_core` (+Ed25519-примитив `axioma_utils`, грань `LicenseVerifier`/`PaymentGateway` в `contracts/`, мост в `axioma_ui`); billing-backend (эквайринг/settlement/payout/RegHub-биллинг) = **publisher/cloud-инфра вне 16 модулей** (как `axioma_regcloud` D60); content-entitlement клиента — уже `axioma_regcontent` (№15). Отклонён `axioma_billing` #17 (Rule of Three не сработал — как D49/D54/D75). **16=16** | `13_…` §1/§10.2; §11 F-13 |
| **D83** | **Три ортогональные денежные плоскости (Фаза 13 → ADR-091):** **License** (право запускать бинарь) ≠ **Content-entitlement** (право получать регуляторные обновления) ≠ **Plan-entitlement** (платные фичи/модули). Лапс одной **никогда** не блокирует оплаченное в другой (INV-BILL-1/2). Прямая калька 1С:ИТС («право пользоваться версией» ≠ «право обновлений» — U12 §4, рынок приучен); anti-паттерн 1С воспроизведён как ПРАВИЛЬНОЕ поведение | `13_…` §1; U12 §4; 04 §2.1 |
| **D84** | **Entitlement-мост в оболочку (Фаза 13 → ADR-092):** события биллинга двигают FSM `bill_subscription`/`tenant_module_entitlement` → проекция в `ShellCapabilities.entitlementCaps` (04 §2.1, стадия S5) + `regc_channel_subscription` (Δ01-10); гейт = **capability** (`requiresCapability`/`visibleIf`), не `if(оплачено)`; hide структурных / grace→read-only активных (переиспользует ADR-030 kill-switch §7.5). Разработчик модуля не ветвится по подписке | `13_…` §4; 04 §2.1/§5.4; 03 §6.6/§7.5 |
| **D85** | **Cloud-подписка + РФ-биллинг (Фаза 13 → ADR-093):** рекуррент карт (**CloudPayments** дефолт — иностранные карты + рекуррент; ЮKassa/Т-Банк альт РФ-карты) за адаптером `PaymentGateway`; СБП — дешёвый разовый (не основа подписки, регулярные СБП-списания 2026 ограничены); **чек 54-ФЗ по КАЖДОЙ операции** с физлицом (приход + возврат прихода) через fiscal-адаптер `ru_ffd`/облачную кассу (INV-BILL-6); grace+ретраи на неудачный рекуррент | `13_…` §3; U12 §3 |
| **D86** | **RegHub-выплаты вендорам agent-сплитом (Фаза 13 → ADR-094; закрывает UV-2):** платформа = **merchant of record**, приём на её счёт → удержание комиссии + агентский НДС → перечисление вендору; сплит через **ЮKassa «Сплитование»** (дефолт) / **Т-Банк Т-Касса** (опция под оборот, требует РКО); true multi-merchant split — **deferred** (per-vendor KYC под эквайринг, U12 §2); леджер immutable (`usage_event`→`publisher_settlement`→`payout_batch`, append-only I2, доля вендора из НАШЕГО леджера); НДС-22% на комиссию эквайера = COGS ×1,22 (2026) | `13_…` §5.2; 03 §6.6 (A4 §5); U12 §2 |
| **D87** | **Комиссия RegHub = 15%, 0% до 1 млн ₽ lifetime/вендор (Фаза 13 → ADR-035-финал):** опорный D под цифры, что 03 §6.6/ADR-035 несли без решения (закрывает открытый вопрос 00 §12.2, RV-4 g). RegHub = MoR (биллинг только через платформу — урок VS Code). Коридор 15–20% обоснован (A2: Shopify 0%/$1M→15%, Atlassian 17%, Figma 15%); Odoo 30%/Инфостарт 40% — рыночная дыра, которую занимаем | `13_…` §5.1; 03 §6.6; 00 §12.2 |
| **D88** | **Content-SKU X7: тарификация + этика (Фаза 13 → ADR-095; материализует 10 §8 «→ F-13»):** контент включён в SaaS-тарифы (модель 1С:ИТС-Фреш) + отдельный SKU on-prem/standalone; entitlement per `(org, jurisdiction, channel[, regions])`; entitlement-lapse → последний контент **read-only**, обновления стоп, staleness-баннер, применённые правила НЕ стираются (INV-REGC-9); цена — `[UNVERIFIED]`, ориентир доля от 1С:ИТС, финал по customer discovery | `13_…` §6; 10 §8; 00 §11.4-B |
| **D89** | **Unit-economics baseline (Фаза 13 → ADR-096; уточнён ERP-IMPL D43):** 4-тарифная сетка (Standalone Boxed / On-Prem / Cloud Standard / Cloud Pro) × COGS-строки (content-ops OPEX R-9, эквайринг, LLM-inference, хостинг, 54-ФЗ); Syncfusion Commercial — исторический условный сценарий, не базовая строка при OSS-first. Экспорт PDF/XLSX требует отдельной OSS-оценки. | `13_…` §7; 05 §2.3; U12 §2/§5; ERP-IMPL D43 |

### 3.3 Реестр ADR (сводный статус)

| ADR | Название | Статус | Блокирует |
|:---|:---|:---|:---|
| 001–012 | Канон vault | ✅ приняты | — |
| 013 | Client Plugin Strategy (battery-included → SDUI → shell) | ☐ draft в `01_…` §11 | Этап 1.5 (E6) |
| **014** | **Temporal Tax Model** | ☐ draft в `01_…` §3 — формализовать | **эпик TAX** |
| 015 | Standalone Mode + 3 профиля деплоя | ☐ draft в `01_…` §7 | Этап 3; правка Architecture_AiFina — ДО генерации кода |
| **016** | **Regulatory Content Pack (+key ceremony)** | ✅ формализован (Фаза 10 → `10_…` §6/§14): TUF на данные + ручная клиентская верификация (нет Dart-native, R8) + key ceremony (root offline; threshold 2-из-3, старт 1-из-2 с датой пересмотра) | Этап X |
| 017 | Schema Extensibility | ☐ draft в `01_…` §5; после SP-2/SP-3 | plugin_salary/inventory |
| **018** | **License Model (on-prem + standalone)** | ✅ формализован (Фаза 13 → `13_…` §2/§12): Ed25519-signed offline-lease (pure-Dart `package:cryptography`, Keygen-reference), fingerprint-биндинг+дрейф, TTL+grace, fail-closed, zero-network; anti-tamper = economics-shift не абсолют (задокументирован предел); RSA-легаси за интерфейсом; ключевая иерархия отдельна от контента | M3.6/M3.9 |
| **019** | **Tax Scope AiFina** | ☐ **принять ПЕРВЫМ** (D35 — рекомендация) | эпик TAX (объём контента) |
| 020 | Schema Ownership (Drift-only) | ☐ draft (D31) | M3.2, Фаза 0 CI |
| 021 | Payroll Strategy | ☐ deferred (D36) | plugin_salary |
| 022 | SDK Layering & Module Taxonomy | ☐ draft (D24, D30) | пересборка графа модулей |
| 023 | Global PK Policy (ULID) | ☐ draft (D29) | Фаза 0 (lint) |

Amendments существующих: ADR-003 (+standalone контур, +scheduler-абстракция), ADR-005 (+ретро-политика §3.9 `01_…`), ADR-006 (+права на чужие сущности), ADR-007 (+контент-пакеты как payload вниз), ADR-008 (+`*_nano` ставки, rounding per-rule), ADR-009 (+lanes D34), ADR-010 (+вендорский актор Law Watch, +Tier→confirmation-gate INV-ASK-1 из 04), ADR-015 (+привязка standalone к `ShellCapabilities` из 04), ADR-017 (+«поле = оверлей, не ALTER» из 04), ADR-025 (+`requiresCapability`, typed target-класс из 04), ADR-037 (+запрет hardcoded visual value из 04). Коллизию нумерации в Architecture_AiFina §11 (устаревшие «ADR-011/012/013») — поправить при первом ADR-раунде.

> **ADR-024+ живут в per-phase таблицах** (реестр §3.3 держит канон-ядро 001–023): ADR-024..031 — `02_…` §9; ADR-032..038 — `03_…` §10; **ADR-039..047 — `04_…` §10** (Shell Composition, Two Slot Registries, Screen Archetypes, Composition Budget, Constraint-Contract, Owner-first Invariants, Shell Capability, Startup Lifecycle, UI MCP Kit); **ADR-048..052 — `06_…` §12** (Hybrid Authorization Model, Unified PDP `axioma_authz`, RLS Generated from Policies, Serverpod Scopes as Transport, Authz Engine Strategy); **ADR-053..057 — `05_…` §14** (Base UI Kit Selection, Token Architecture & Pipeline, Typography, Density & Layout, Motion & Theming Strategy); **ADR-058..062 — `07_…` §12** (Country Pack as Content, Multi-Currency Model, Locale Triple & Data i18n, Party Identifier & Industry Registry, Fiscal Adapter per Country); **ADR-063..067 — `08_…` §12** (Report-Engine as Semantic Layer, One Semantic Query Contract, Statutory-as-content vs Ad-hoc-constructor, Multi-currency Reporting Baseline, Metric-as-content + Rollup); **ADR-068..073 — `09_…` §13** (Orchestration as Control-Layer, Autonomy Ladder Tier 0–3, Structured Confirmation Contract, Trace-Grounded Explainability, Offline AI Degradation Ladder, AI Authority Boundary); **ADR-074..078 — `10_…` §14** (Publisher/Client Boundary `axioma_regcloud` вне SDK, Law Watch Agent Pipeline Stages 0–6, Human-in-the-Loop Review + Confidence Routing, Country-Parameterized Conveyor, Content Entitlements & Staleness) + **ADR-016 формализован** (`10_…` §6 — TUF-на-данные + ручная клиентская верификация + key ceremony). Амендменты из 03: ADR-025 (+`l10n`/`profiles`/`network.allowedDomains`/`writes_via_commands`/`serverExtensions`/глобальная уникальность `plugin_key`), ADR-027 (+спайк серверной половины сторонних модулей — 03 §9.5), ADR-029 (contracts/ 4→5: +meta `axioma_dev_sdk` — ADR-032; внесено RV-8), ADR-030 (+grace/read-only протокол kill switch — 03 §7.5). Амендменты из 06: ADR-010 (+Tier 3 в ADR-текст, +`ai_tier` как атрибут PDP, +«права AI ⊆ прав инициатора»), ADR-025 (+секция `permissions.abilities`), ADR-006 (+чужие сущности = abilities `*.read` в каталоге `authz_ability`). Амендменты из 05: ADR-037/043 (+contrast-lint и golden-матрица как enforcement значений), ADR-047 (+MCP-кит читает `tokens/`-реестр, значения агенту не отдаются), ADR-018 (+строка затрат «Syncfusion Commercial» `[UNVERIFIED]`). Амендменты из 07: ADR-008 (+currency в Money, +allocation), ADR-016 (+`jurisdiction` first-class в `.atcp`, каналы per-страна), ADR-025 (+`l10n.supported`-fallback), ADR-044 (`message`/`statement` вместо `*_ru` — до принятия), ADR-011 (ККТ-драйверы — внутри адаптера `ru_ffd`). Амендменты RV-8 (кросс-док, 2026-07-07): ADR-045 (+`ShellRuntimeState` — 04 §2.1), ADR-059 (+`source` в ключе курса, PDP-лимит = spot+staleness — 07 §3.2/3.4), ADR-058/016 (+`ref_working_week` — рабочая неделя контентом, 07 §7). Амендменты из 08: ADR-058 (+statutory report sub-package материализован — 08 §6.1), ADR-010 (+права AI-metric-tool ⊆ инициатора через PDP-инжект в metric-SQL — 08 §4), ADR-006 (+аналитический SQL report-engine — только в `axioma_data`, INV-SEM-1 — 08 §2). Амендмент из 09: ADR-010 (+untrusted-boundary: вывод tool'а и контент документа — data, не instruction; +Tier-per-ability org-max-tier через политики PDP; +money-exclusion явно на всех tier; +actor-оверлей, нет отдельной AI-identity — 09 §3/§8). **ADR-079..083 — `11_…` §12** (Migration Scope НСИ+остатки, Import Pipeline staging-first, 1С Identity Mapping GUID=external-id, COA Mapping + Suspense Reconciliation, Onboarding Flow визард+empty-state). Амендменты из 11: ADR-007 (+контент/импорт-пакеты как payload вниз — подтверждается «файл-импортом» standalone, 11 §8), ADR-006 (+импорт постит только через `Ledger`, не raw SQL — INV-MIG-1), ADR-005 (+rollback импорта = reversal, не delete — 11 §7.4). **ADR-084..090 — `12_…` §12** (Observability as Cross-Cutting Sublayer 16=16, Correlation Context via Command-Bus Envelope, Vendor-Abstracted OTLP no-hard-OTel-dep, Per-Contour Telemetry Topology, SLO & Error-Budget Policy, Support Bundle & Telemetry Privacy 152-ФЗ, Health-as-Product Signals + RegCloud Source Monitoring). Амендменты из 12: ADR-003 (+встроенные Serverpod logging/slow-query = cloud-экспортёр телеметрии; standalone/local — свой синк), ADR-005 (+аудит durable/append-only ≠ disposable-телеметрия — разграничение классов INV-OBS-5), ADR-010 (+`ai_action_trace` = audit-class не телеметрия; tier-gate-rejection-rate = SLI), ADR-045 (+`ShellRuntimeState` кормится health-сигналами обсервабилити-сублоя — 12 §7). **ADR-091..096 — `13_…` §12** (Three Money Planes License≠Content≠Plan, Billing/Entitlement Bridge, RF Billing & Acquiring Topology, RegHub Vendor Payout Agent-Split, Content SKU & Entitlement Pricing, Tariff Grid & Unit-Economics Baseline) + **ADR-018 формализован** (`13_…` §2 — offline Ed25519-lease + anti-tamper economics-shift) + **ADR-035 финализирован** (`13_…` §5.1 — комиссия 15%/0%-до-1млн, опорный D87 закрыл 00 §12.2/RV-4 g). Амендменты из 13: ADR-030 (+grace/read-only переиспользован биллинг-лапсом — INV-BILL-2), ADR-010 (+money-exclusion наследуется INV-BILL-7 — биллинг-операции вне AI-ability-каталога), ADR-045 (+`licenseKind` = денежная плоскость A в deployCaps, `entitlementCaps` = плоскость C — 13 §1/§4), ADR-078 (+детальная тарификация X7 материализована — 13 §6), ADR-053 (+стоп-правило Syncfusion = COGS-триггер unit-economics — 13 §7.2).

### 3.4 Реестр инвариантов программы (сводный указатель; RV-8)

| Группа | ID | Канон | Enforcement-якорь |
|:---|:---|:---|:---|
| Схема / финансы | **I1–I12** | `01_…` §9.1 | Ledger/TemporalRepository + custom-lints + PG-страховки (P4) |
| Права | **INV-AZ-1..10** | `06_…` §9 | конструкция PDP §5.2 + property-тесты 06 §10.1 + CI-гейты (RLS-diff) |
| Owner-first UI | **INV-HOME-1 · INV-SIGNAL-2 · INV-ACTION-3 · INV-REPORT-1 · INV-DRILL-1 · INV-ASK-1 · INV-EMPTY-1 · INV-ASYNC-1 · INV-ERROR-1** (9 шт.) | `04_…` §7 | форма словаря блоков/AXF (ADR-044), не рантайм-проверки |
| Анти-контурность | 04 §2.3 (`DeployProfile` невидим модулям) + **INV-AZ-7** (policy-язык) | `04_…`/`06_…` | custom-lint + атрибутный словарь 06 §4.2 |
| Reporting / Semantic | **INV-SEM-1..6** (governed-path · runtime `can()` (effect+obligations) + RLS-компилируемый row-scope в WHERE (06 §6.4; RV-9 — было «PDP-инжект compile-time») · метрика-версия/report-as-of (+transaction-time `posted_at ≤ as_of`) · currency_role+statutory_safe · типы метрик не-в-layout · explanation-data двухуровневый (SQL — только server-side)) | `08_…` §9 | форма контракта `SemanticQuery` + lint `axioma_no_raw_sql` (ADR-006) **+ новый lint «analytics-read только через SemanticQuery» (RV-9, §12.2)** + property/контракт-тесты (не рантайм-проверки). Семейство `INV-SEM-*` — отдельное от owner-first `INV-REPORT-1` (04 §7) |
| AI Orchestration | **INV-ASSIST-1..7** (write через command-bus под PDP инициатора · Tier 2 → pre-confirm, Tier 3 → standing pre-auth + post-hoc review (RV-9, реконсилировано с 06 INV-AZ-10) · money-exclusion execution-класса на всех tier (носитель `authz_ability.ai_forbidden` + авто-guard — RV-9) · числа из trace не из LLM (typed number-slots) · tier per-action детерминирован ДО чтения контента, write-набор фризится планом (RV-9) · офлайн без silent-fallback · structured `ai_action_trace` + `correlation_id`) | `09_…` §10 | конструкция PDP (06 §4.2/§6.3) + контракт `ConfirmationPackage` (+`facts_hash` TOCTOU — RV-9)/executor + append-only audit `ai_*` (Δ01-9) + property/контракт-тесты (не рантайм-проверки). Семейство `INV-ASSIST-*` — отдельное от owner-first `INV-ASK-1` (04 §7) |
| Regulatory Cloud | **INV-REGC-1..9** (данные-не-код P9 (formula-слой = единственное аудируемое исключение — RV-9) · применение только после verify(TUF)→schema→dry-run→golden · TUF-state монотонен/персистентен per (jurisdiction, channel)-репозиторий, floor деривируется из `regc_apply_log`; scope = network/publisher adversary (RV-9) · high-impact без human accept не публикуется (impact — детерминированная таксономия, не LLM-метка — RV-9) · legal-anchor в provenance (кросс-чек с source-unit) · исправление = supersedes не мутация · stable-канал threshold ≥2 = target-state с гейтом «до первого платящего on-prem» (RV-9) · конвейер параметризован страной, формат нейтрален · entitlement-lapse → read-only, правила не стираются) | `10_…` §11 | формат `.atcp`/пайплайн/подпись + `regc_tuf_state` (Δ01-10) + контракт/property-тесты `regcontent` (SP-21) + review-workflow сервиса (не рантайм-проверки). Семейство `INV-REGC-*` опирается на I2 (append-only) |
| Onboarding / Migration | **INV-MIG-1..7** (импорт только через staging→validate→map→post, не raw в `fin_*` · входящие остатки = multi-leg против `suspense_balancing`, на грануле субконто/party для развёрнутого сальдо (RV-9) · финализация только при `suspense_balancing=0 ∧ suspense_unmapped пуст ∧ forward-ОСВ-паритет на target-grain ∧ source-integrity` (RV-9 — гейт переопределён) · GUID=external id не дедуп-ключ, дедуп юрлица по `ru.inn` (КПП = суб-идентификатор, 07 §5.1 — RV-9) · идемпотентность по `(source,kind,external_id)` + детерминированный idempotency_key балансовых записей (RV-9) · валидация per-source (XSD опционален, degraded-with-warning — RV-9) · провенанс источника на каждой сущности) | `11_…` §9.1 | форма пайплайна/схемы `imp_*` + suspense-гейт `imp_reconciliation` + post только через `Ledger` (ADR-005) + property/контракт-тесты (SP-26; не рантайм-проверки). Семейство `INV-MIG-*` опирается на I1/I2 (01 §9.1) и INV-EMPTY-1/ASYNC-1/ERROR-1 (04 §7) |
| Observability / SLO | **INV-OBS-1..7** (каждая команда/операция несёт `correlation_id` из envelope-фабрики (root-минт на каждой инициации: UI/system/sync/AI/import; read-path минтит PEP — RV-9), конверт без id отклоняется · телеметрия не в горячем пути/не роняет бизнес-логику · ни PII/контент-документа/финзначения в телеметрии+bundle, санитизация 2-проходная · standalone opt-in, disable→purge · три класса сигналов не сливаются, линковка только по `correlation_id` · каждый критпуть — SLI+числовой порог, алерт из измеренного burn-rate · сигнал за `ObservabilitySink`, нет жёсткой OTel-зависимости, ring-buffer bounded) | `12_…` §9.1 | форма контракта `ObservabilitySink`/пайплайна/envelope + раздельные сторы (аудит durable ≠ `obs_*` disposable) + redaction-lint + property/контракт-тесты (SP-27..29; не рантайм-проверки). Семейство `INV-OBS-*` опирается на I2 (append-only аудит), INV-AZ-* (read-audit 06), `ShellRuntimeState` (04 §2.1) |
| Licensing / Billing | **INV-BILL-1..7** (три денежные плоскости License/Content/Plan независимы (standalone/on-prem; в cloud A вырождена в подписку — RV-9), лапс одной не гейтит другую (операция×плоскость классификация 13 §1 — RV-9) · оплаченный софт не «kill»: no-hard-block scoped к lapse/expiry-классам, tamper-классы → fail-closed (таблица состояний 13 §2 — RV-9), лапс→grace→read-only офлайн · license-verify offline/fail-closed/zero-network, приватный ключ НЕ в клиенте · anti-tamper=economics-shift не абсолют, предел задокументирован · RegHub=MoR, выплата из нашего immutable-леджера agent-схемой не прямой сплит · чек 54-ФЗ per operation приход+возврат · движение денег недоступно AI на любом tier) | `13_…` §9.1 | раздельные caps (deployCaps@S2 ≠ entitlementCaps@S5, 04 §2.1) + контракт `LicenseVerifier`/`PaymentGateway` + append-only леджеры (I2) + build-гейт «no private key in artifact» + property/контракт-тесты (SP-30..32; не рантайм-проверки). Семейство `INV-BILL-*` опирается на I2, INV-REGC-9 (read-only-этика), ADR-030 (grace), ADR-010/INV-ASSIST-3 (money-exclusion AI), `ShellCapabilities` (04 §2.1) |

Суффиксы INV-UI-идентификаторов — исторические (U3) и **опаковые**: не перенумеровывать
(стабильность внешних ссылок из 05/06 — RV-5-c закрыт). Противоречий между группами RV-8
не выявил; единственная правка — INV-AZ-4 (алгебра visibility, 04 §5.4 ↔ 06 §9) реконсилирована.

---

## 4. Архитектура: 16 модулей SDK и иерархия слоёв

Итог ADR-раунда №2: **16 core + 5 contracts**; общий AXF-evaluator — подмодуль
`axioma_utils/src/expr/`, не пакет №17 (ADR-097, ERP-IMPL D41).

### 4.1 Модули (13 из v1 + 3 новых)

Слои и 13 модулей — v1 §4.2 (действителен). Новые:

| Слой | Модуль | Ответственность |
|:---|:---|:---|
| Tax (№14) | **`axioma_tax`** | Темпоральные сущности `tax_*`/`ref_*` (юрисдикции, правила, шкалы, календарь, накопители), `TaxRuleResolver`, чистая функция `calculate()`, evaluation trace, MCP `explain_tax` (Tier 0). Спека — `01_…` §3 |
| Tax (№15) | **`axioma_regcontent`** | Верификация подписи .atcp (TUF), schema-валидация, dry-run, транзакционное применение, golden-прогон, реестр `regc_*`. Спека — `01_…` §4 |
| Data (№16) | **`axioma_authz`** | Единый PDP `can(subject, action, resource, context) → Decision`; каталог abilities (≡ manifest-permissions), роли builtin/custom, ABAC-политики на AXF, делегирование `expires_at`, SoD, генерация PG RLS из политик, read-audit. Потребители: UI composition-gate, command-bus, MCP tier-gate, RLS. Спека — `06_…` (D42 финал) |

### 4.2 Граф зависимостей (обновлённый; заменяет v1 §4.3)

```
axioma_utils ──→ axioma_events ──→ axioma_core ──→ axioma_plugins
                                       │
                          ┌────────────┼─────────────┐
                          ▼            ▼              ▼
                    axioma_data  axioma_router   axioma_mcp
                          │                          │
             ┌────────────┼────────────┐             ▼
             ▼            ▼            ▼      axioma_assistant
      axioma_authz  axioma_sync  axioma_tax ◀── axioma_regcontent
                                       │
                                       ▼
                                axioma_finance

(перерисован RV-8 — закрывает F6 RV-3; канон графа — 02 §3.1. axioma_fiscal → tax+core —
 резолвер regime_code/ставки чека; axioma_receipt → core; axioma_ui → router+core.
 Пакетных рёбер finance→sync и authz→finance НЕТ: sync зависит только от data — домены
 подключаются SyncableEntity-адаптерами из contracts на продуктовой сборке (02 §8.4);
 axioma_authz потребляется через грань `Authz` из contracts гейтами
 router-guards / ui / mcp / command-bus / finance(I6) — гейты, не данные.)
```

**Критический путь Этапа 1: `utils → events → core → data → tax → finance`**
(authz — параллельная ветка после data, вне критпути; 06 §11).

### 4.3 Иерархия репозиториев (D30; заменяет v1 §12 в части продуктов)

```
axioma_erp_sdk/                ← base: 16 packages/axioma_*
aifina_sdk/  (пакет в репо aifina_app)   ← конфигурация: модули + плагины + DI + тема + deploy-профили
  aifina_app/  → server (Serverpod) + client (web/mobile/desktop) + plugins
airesto_sdk/ (пакет в репо airesto_app)  ← конфигурация: модули + fiscal/receipt + POS-профили
  airesto_app/ → shelf server + Linux POS + Android + KDS
<vertical>_sdk/  (будущее: aistroy и т.п.) ← новая конфигурация, ядро не форкается
```

---

## 5. Три режима деплоя и путь миграции (D28–D29; заменяет v1 §5)

| | **Standalone** (файловый) | **Local server** | **Cloud** |
|:---|:---|:---|:---|
| Процессы | 1: Flutter Desktop + embedded ядро | Shelf/Serverpod-сервер + N клиентов по LAN | Serverpod-кластер + клиенты |
| БД | SQLite (WAL, локальный диск; **instance-lock + детект сетевой ФС** — сетевые ФС ломают WAL) | SQLite (малые команды) / локальный PG (>1 писателя) | PG managed, multi-tenant RLS |
| Пользователи | 1 | 2–50 | не ограничено |
| Логическая модель | **идентична** | **идентична** | **идентична** |
| Изоляция | repository-слой (одна линия) + SQLCipher | + PG RLS/REVOKE (если PG) | + RLS обязательна |
| Плагины | battery-included; данные/DSL — полностью | + subprocess+gRPC на сервере | + серверные isolate; SDUI-бандлы |
| Backup | `VACUUM INTO` по расписанию (+opt Litestream) | Litestream → S3/MinIO / pg_dump | managed PITR |
| Auth | локальный пользователь, без JWT | JWT local | JWT + 2FA |
| Scheduler (прогноз/напоминания) | in-process isolate/timer за абстракцией | Shelf-планировщик | Serverpod future calls |
| Лицензия | offline Ed25519-lease + анти-копирование (ADR-018 формализован — 13 §2; RSA только легаси) | offline Ed25519-lease | подписка |
| Контент-пакеты | импорт файла (air-gap), баннер «старше N дней» | HTTPS-автозагрузка + файл | применяет издатель централизованно |
| Кому | ИП/микро «как 1С файловая», без Docker | офис/ресторан | основной SaaS |

**Путь миграции «вверх» (обещание продукта):** standalone → local server → cloud.
Механика: потабельный Drift-ETL (одна схема, ULID — без remap), сверка Σд=Σк + count/hash
по таблицам; on-prem↔cloud — tenant-бандл (экспорт/импорт). Отдельный эпик M3.10.
AiResto-контур (v1 §5) — без изменений.

---

## 6. Стек-локфайл (перенос из v1 + дополнения v3)

Базовый лок v1 §6.1 действует: Dart 3.12+/Flutter 3.44, melos 7.8.0 (конфиг в корневом
`pubspec.yaml`, НЕ `melos.yaml`), drift 2.34, sqlite3 v3 (без `sqlite3_flutter_libs`),
riverpod 3.2.1, go_router 17.3, freezed 3.2.5, mcp_dart 2.2.0, very_good_analysis 10.2,
uuid 4.5.3 (v7), decimal 3.2.4, serverpod 3 (Этап 3, за адаптером; актуальная линия 3.4.x),
esc_pos_utils_plus, flutter_libserialport; isar — ❌.

**Поправка тулчейна 2026-09-24:** [ADR-097](../../docs/03_Dev/ADR/ADR-097%20Native%20Lints%20and%20Generator%20Compatibility.md) (ERP-IMPL D39) заменяет dev-пины выше: root Dart `^3.13.0`, CI Flutter `3.47.0`, Freezed `^4.0.2`. Это устраняет конфликт Freezed/drift_dev; остальные предметные пины не меняются.

Дополнения v3:

| Пакет/инструмент | Решение | Примечание |
|:---|:---|:---|
| `drift_postgres` | ✅ но **риск R-11**: стабильная линия 1.3.x, «SQLite-first» | PG-миграции — своим слоем (D31); contingency: тонкий свой PG-слой |
| ULID | генерация поверх `uuid v7` (сортируемость) или ulid-пакет | D29; выбор — Фаза 0 |
| SQLCipher | ✅ для standalone at-rest | ADR-015/018 |
| Litestream v0.5 (LTX) | ✅ ops-инструмент local server | не Dart-зависимость |
| `cel`-evaluator | ❌ deferred (dormant ~2 года) | слой-3 предикатов отложен — §11.3 |
| dart_eval / rfw | только вне налогового контура; rfw — формы/отчёты | ADR-013, D20 |
| pgloader | ❌ (заморожен) — свой Drift-ETL | D29 |

---

## 7. Полнота функционала AiFina — домены и приоритеты (закрывает V3 §3)

Легенда: **MVP** = Этап 3 (M3.4); **v1.1** = первый пострелизный цикл; **v2** = Этап 4+;
**вне** = сознательно вне продукта (мост/партнёр).

| Домен | Содержание | Приоритет | Примечание / зависимость |
|:---|:---|:---:|:---|
| Операции, отчёты, прогноз, AI, OCR, AiResto-sync, экспорт | ядро BRD v2 (F-OPS/RPT/FCST/AI/OCR/INT/EXP) | **MVP** | без изменений |
| **Счета (invoice) + регулярные платежи** | минимальные сущности `doc_document(core.invoice)` + recurring-шаблон; входы прогноза | **MVP** | закрывает внутреннее противоречие F-FCST-1 (B-1/B-2 R7); генерация печатной формы счёта — простая, это НЕ «полная первичка» |
| **Дебиторка/кредиторка (базовая)** | отчёт «кто должен» из счетов/платежей | **MVP** | следует из invoices |
| **Налоговый календарь + «сколько отложить»** | `tax_obligation` в прогнозе кассового разрыва, напоминания 25/28-х, оценка сумм | **MVP** | ← `axioma_tax` + baseline-контент (Этап X веха X5); F-FCST-2 |
| Акты/договоры (полный AR/AP) | акты, договор как аналитика, матчинг оплата↔счёт↔договор | v1.1 | модуль `axioma_docs` (domain-слой SDK) |
| Банк-API (Сбер Business API, Т-Банк OpenAPI) + дедуп выписок | замена ручного CSV | v1.1 | контракт `StatementDedup` — заложить в MVP-схему (`imp_*` уже есть) |
| КУДиР / экспорт для бухгалтера | экспорт, который примет бухгалтер клиента | v1.1 | после ADR-019; контентом+`rpt_*`, ядро готово |
| Кредиты/лизинг (графики) | обобщение recurring + проценты в P&L | v1.1 | вход прогноза |
| Валютная переоценка (FX revaluation) | контракт `fin_fx_revaluation`, сторно-механика, cutoff | v1.1 | схема-заглушка в MVP (эпик F6) |
| **Зарплата-лайт** | импорт проводок ЗП + зарплатные статьи (`is_sensitive`) | **MVP (импорт)** / расчёт — v2-плагин | D36/ADR-021; наивный расчёт запрещён |
| Основные средства + амортизация | домен `fixed_asset`, налог на имущество | v2 (плагин) | **схему-заглушку зарезервировать в Этапе 1** (иначе «Баланс на дату» Must неверен — честная оговорка в UI MVP) |
| ЭДО (Диадок/СБИС/Такском) | входящие УПД → draft-операции | v2 (`plugin_edo`) | конкурирует по ценности с OCR — пере-оценить после MVP |
| ФНС/ЕНС | read-only сверка сальдо ЕНС, ЛК ФНС | v2 | спайк доступности API — в Этап X бэклог |
| Декларации / регламентированная отчётность | УСН-декларация и далее | v2+ (контент+`rpt_*`) или вне | развилка ADR-019; MVP — «мост в 1С» |
| Склад (не-ресторанный) | `plugin_inventory` | v2 (плагин) | метод себестоимости — ADR до `axioma_inventory` (V-5) |
| Эквайринг/чужие кассы (не-AiResto выручка) | интеграции с кассовыми платформами | v2 | сейчас — через банковскую выписку (осознанно) |
| CRM, криптовалюты | — | вне | как в BRD |

---

## 8. Статус-борды

### Фаза 0 — Setup Runbook (AxiomaErpSdk) — перенос из v1 + правки v3

| # | Задача | Поправка v3 | Статус |
|:---|:---|:---|:---|
| 0.1 | Приватный репо `axioma_erp_sdk` | — | ☐ |
| 0.2 | pub workspaces + melos 7.8 в корневом `pubspec.yaml` | — | ☐ |
| 0.3 | Scaffold `packages/axioma_*` | **16 пакетов** (+`axioma_tax`, +`axioma_regcontent`, +`axioma_authz` — D42/06) | ☐ |
| 0.4 | `CLAUDE.md`+`AGENTS.md`: границы, запретные зоны, инварианты | + инварианты I1–I12 из `01_…` §9.1; + «налоговые параметры не бывают кодом» | ☐ |
| 0.5 | CI: `lint → test (SQLite+PG) → golden → compat` | + **golden-tax lane** (детерминизм SQLite↔PG бит-в-бит — блокирующий гейт); + compat-матрица «SDK × продуктовый слой» (D30) | ☐ |
| 0.6 | very_good_analysis + custom-lint | + запрет UPDATE/DELETE на темпоральных таблицах; + запрет autoincrement PK (D29) — в пакет к SP-9 | ☐ |
| 0.7 | pre-commit; SemVer + матрица совместимости | + version lanes D34 (реестр в репо) | ☐ |
| 0.8 | PR-template, branch-правила | — | ☐ |
| 0.9 | **ADR-раунд #1**: принять ADR-019 (Tax Scope), ADR-022 (Layering), ADR-023 (ULID), ADR-020 (Schema Ownership); заголовки 014/015/016/017 как drafted | новое v3; черновики — `01_…` §11 | ☐ |
| 0.10 | **ADR-раунд #2** (слот; PF-1): приёмка ADR-024..096 как файлов в репо + обязательные амендменты: **ADR-025** (dual-target `host` в манифесте, versioning inter-module event-payload, cross-module dependency co-solve — RV-4 b), **ADR-036/030** (kill-switch не нейтрализует код в общем образе плана + entitlement-FSM без `security-revoked` — RV-4 c), **ADR-034** (Sigstore keyless → key-based/приватный для air-gapped — RV-4 e), размещение общего AXF-evaluator (`axioma_expr` #17 vs utils — RV-3 F2, влияет на счётчик пакетов → решить ДО финализации 0.3) + мелочь ADR-раунда из §12.2 (tier-3 манифест, rounding major/minor и пр.). Инлайн-маркеры дыр — в теле 03 (§2.1/§3/§6.6/§7.5/§7.3) | GATE-2 fix-pack; держатели — §12.2 | ☐ |

**DoD Фазы 0:** workspace-резолв + `melos run test` зелёный на пустых 16 пакетах; CI зелёный; ADR-раунд #1 закрыт. **DoD ADR-раунда #2 (0.10):** все ADR-024..096 существуют файлами со статусом accepted/amended, четыре амендмента (025/036/030/034) внесены текстом, evaluator-placement решён, счётчик пакетов (16 или 17) зафиксирован во всех доках.

### Этап 0.5 — Architecture hardening (перенос v2 §13 + правки PF-1)

| Эпик | Смысл | Статус |
|---|---|---|
| H1 Failure mode matrix | component × outage × allowed actions × recovery | ☐ |
| H2 Version contract registry | все lanes D34 + алгоритм gate-проверки | ☐ |
| H3 Device trust model | классы устройств и права | ☐ |
| H4 Installer blueprint | Linux **+ Windows** install/upgrade/rollback (PF-1: M3.9-smoke идёт на Ubuntu И Windows — ветка Windows обязана существовать в blueprint) | ☐ |
| H5 Printer/KDS routing spec | станции, KOT, coursing, print jobs | ☐ |
| H6 Fiscal recovery spec | uncertain-result reconciliation | ☐ |
| H7 Observability contract | correlation IDs, heartbeat | ☐ |
| H8 Support bundle spec | без секретов/PII | ☐ |
| **H9 Sync Protocol Contract** (PF-1) | документ-контракт синка (v2 §15 №6): envelope/идемпотентность/LWW+история/плагинные payload'ы (E-5); эпик-строки не было — исполняется в IT-7 | ☐ |
| **H10 Test Strategy Contract** (PF-1) | контракт тест-стратегии: уровни (unit/property/golden/contract/e2e) × модуль, coverage-policy, mock vs real (диалект-паритет); исполняется в IT-7 | ☐ |

> **Детальный дизайн H7/H8 — `12_Observability_SLO.md` (Фаза 12 ✅ reviewed RV-9).** Ключевое: обсервабилити =
> `obs/`-сублой `axioma_utils` + грань `ObservabilitySink` в `contracts/`, НЕ модуль №17 — **16=16** (D75);
> **официального Dart OTel SDK нет** (R9) → OTLP-target за адаптером, дефолт собственный лог-пайплайн (D77/UV-8);
> correlation через command-bus envelope (03 §7.1) = `authz_trace_ref`-линковка (D76); три класса сигналов
> (durable-аудит ≠ disposable-телеметрия `obs_*` ≠ health) не сливаются (INV-OBS-5); телеметрия на трёх контурах
> (standalone local+bundle без облака / local LAN-агрегация на authority-узел / cloud OTLP+Serverpod-logging, D78);
> SLO/error-budget с burn-rate-алертами + runbook-скелеты (D79); health-as-product → `ShellRuntimeState` (D81);
> приватность 152-ФЗ (opt-in standalone, 2-проходная санитизация без PII, support bundle, D80). Спайки риск-первыми:
> **SP-27** (OTel-Dart адаптер Dartastic/Workiva/свой + local ring-buffer perf + propagation `correlation_id` —
> UV-8; Этап 0.5→1, эпик utils) · **SP-28** (SLO-инструментовка + error-budget: свести SP-11/13/19 в SLI + burn-rate;
> + RPO/RTO-мишени restore/DR — RB-RESTORE 12 §6, PF-1; Этап 3.5) · **SP-29** (support-bundle 2-проходная редакция, property-тест «нет PII»; Этап 3.5). RegCloud
> source-мониторинг (X8) — publisher-side, отдельный домен (D81/D60).

### Этап 1 — SDK Core (перенос v1 + эпик TAX + правки)

Критический путь: **utils → events → core → data → tax → finance**.

| Эпик | Размер | Ключевые задачи | Спайки | Статус |
|:---|:---:|:---|:---|:---|
| U `axioma_utils` | S→M | v1 (U1–U5) + **U6 Ulid** (D29) + **U7 `obs/`-сублой** (PF-1: `ObservabilitySink`-адаптер + local ring-buffer + 2-проходная санитизация — D75/D77/D80, `12_…` §3–5) | **SP-27** | ☐ |
| EV `axioma_events` | S | v1 без изменений | SP-6 | ☐ |
| C `axioma_core` | M | v1 + **C-LIC `licensing/`-сублой** (PF-1: verify offline Ed25519-lease, machine-fingerprint+дрейф, TTL+grace, fail-closed — D82, `13_…` §2; полный клиентский цикл — M3.9/SP-30) | SP-7 | ☐ |
| PL `axioma_plugins` | M | v1 + **PL1 расширить**: permission-манифест (entities/tools/events, `reads:[…]`) — V3 E-3 | — | ☐ |
| D `axioma_data` | L→XL | v1 (D1–D6) + **D7 `TemporalRepository`** (`supersede()`/`asOf()`, non-overlap, `01_…` §3.8) + **D8 `ext`/`ext_field_def` инфраструктура** (`01_…` §5.1) + **D9 `reporting/`-сублой** (PF-1: `rpt_*`-схема + `SemanticQuery {describe·validate·run}` + PDP-инжект compile-time — D49/D50/D53, `08_…` §3–6) + **D10 `sys_setting`/`org_setting`** (PF-1 settings-мини-дельта: per-инсталляция KV + org-настройки, `01_…` §8) | SP-2, SP-3, SP-9, **SP-10**, **SP-17, SP-18** | ☐ |
| **AZ `axioma_authz`** ⚠️ НОВЫЙ | M | AZ1 схема `authz_*` (`06_…` §2.2) + каталог abilities (регистрация ядро+манифесты, §3.4); AZ2 PDP `can()`/`canBatch()`/`explain()` + алгоритм §5.2 + снапшот-кэш (`authz_rules_version`); AZ3 AXF-evaluator политик (общий с формами); AZ4 builtin-роли + SoD-linter + делегирование; AZ5 PEP-мосты: command-bus гейт, composition-gate, MCP tier-gate; AZ6 компилятор policy→PG RLS + CI-diff гейт; AZ7 property-тесты `06_…` §10.1 + golden-матрица ролей; **AZ8 (PF-1)** резолв атрибутов `subject.org.*` из `org_setting` (словарь `06_…` §4.2, вкл. `ai_max_tier[ability]`/`ai_tier3_enabled` — Δ06 от 09) | **SP-12, SP-13** | ☐ |
| **T `axioma_tax`** ⚠️ НОВЫЙ | L | T1 сущности `tax_*`/`ref_*` (`01_…` §3.3/§8); T2 `TaxRuleResolver` (юрисдикции-каскад, applicability, специфичность — §3.4); T3 `calculate()` чистая функция + шкалы 3 типов (§3.5–3.6); T4 evaluation trace + снапшот в документе (§3.7); T5 Rounding Contract (rounding per-rule, Decimal→Money); T6 накопители `tax_payer_state` (rebuild-инвариант); T7 property-тесты (весь набор `01_…` §9.2) + golden-lane; T8 dev-seed мини-контента (УСН/НДС/НДФЛ иллюстративно) | **SP-10, SP-11**; предусловие ADR-019 | ☑ T1–T8: P6.1–P6.4; PT-14/PT-15 → Ledger в IT-5 |
| F `axioma_finance` ⚠️ | L | v1 (F1–F7) с правками: **F2 multi-leg** header+lines + `postSimple` (D32); F5 `VatCalculator` → **фасад над `axioma_tax`-резолвером** (не enum!); F6 += `FxRevaluation`-контракт (заглушка); + **F8 `fin_period_close`** (`01_…` §6.3) | SP-4 (→ вошёл в T5), SP-5 | ☐ |
| R `axioma_router` | M | v1 без изменений | — | ☐ |
| UI `axioma_ui` v1 | M→L | v1 + Фаза 05: `theme/tokens` (DTCG) + codegen (D43); каталог по пиксельному слою `05_…` §7; адаптеры table/chart/export (ADR-053); contrast-lint + golden-матрица в CI | **SP-14, SP-15** (предусловие); **SP-UI-1** — AXF-компилятор (A3/ADR-028: parser→FormGroup→rules-граф; из 03, зарегистрирован RV-8) | ☐ |
| MCP `axioma_mcp` | M | v1 (MCP1–MCP6) + **MCP7 `explain_tax`** (Tier 0, рендер trace) + **MCP8 tool-surface оркестрации** (metric-tool 08 §4, `explain_access` 06 §6.3 — Фаза 09) | SP-1 | ☐ |
| AS `axioma_assistant` (контракты) | S | v1 + **сублой `orchestration/`** (Фаза 09/Δ02-7: planner/router/executor/verifier/ux-state; `ConfirmationPackage`; trace-grounded explanation; offline L0/L2 ladder; LLM = инжектируемая capability) — контракты; реализация M2.4/продукт | SP-8, **SP-19, SP-20** | ☐ |
| **RC `axioma_regcontent` (контракты)** НОВЫЙ | S | RC1 интерфейсы verify/validate/apply; RC2 формат .atcp — парсер manifest+jsonl; RC3 реестр `regc_*`. Полная реализация — Этап 3 (M3.7) | — | ☐ |

**Спайки риска (решать первыми):** SP-1..SP-9 из v1 (SP-4 расширен до Rounding Contract) +
**SP-10 temporal-on-Drift** — ✅ P2.10, 2026-09-24: 28 тестов SQLite+PG, non-overlap и байтовый паритет подтверждены; [mini-report](../../spikes/sp10_temporal/README.md), уточнения переноса в D7 — ERP-IMPL D42. Требование: доказать на Drift: `supersede()` в одной транзакции
(BEGIN IMMEDIATE на SQLite / advisory lock на PG), non-overlap property-тест, generated-column
индекс по `ext`, «текущий срез» частичным индексом; бит-в-бит паритет SQLite↔PG +
**SP-11 резолвер-латентность** — ✅ P2.11, 2026-09-24: худший p99 4,127 мкс на 3×10k строках с прогретым кэшем и 24 600 синтетическими правилами; 7 тестов; [mini-report](../../spikes/sp11_resolver_latency/README.md). Реальный volume-model P2.14/P2.17 ещё не готов. Требование: p99 < 10 мс на строку чека (кэш ruleset per (org, date)) +
**SP-12 RLS-из-политик** (SP-authz-1, `06_…` §10.2) — ✅ P2.12, 2026-09-24: 8 тестов PG 16.14, 96k exact + 24k superset-сравнений, CI-diff/FORCE/write checks; [mini-report](../../spikes/sp12_rls/REPORT.md). Требование: компилятор policy→`CREATE POLICY`,
property-тест эквивалентности PDP↔RLS на PG, ручная политика ломает CI-diff +
**SP-13 PDP-латентность** (SP-authz-2) — ✅ P2.13, 2026-09-24: 25 тестов, AOT p99 can 2 мкс / batch200 299 мкс / snapshot 10 384 мкс; адресная инвалидация 5/100; [mini-report](../../spikes/sp13_pdp_latency/REPORT.md). Требование: p99 < 1 мс на `can()` по прогретому снапшоту
(50 ролей × 500 политик), `canBatch` 200 пар < 10 мс +
**SP-14 Grid & density калибровка** (`05_…` §12; ERP-IMPL D43) — `trina_grid` на Linux: 100k строк журнала,
~60fps в базовом compact-профиле, keyboard-nav; калибровка density-значений и бюджетов композиции на прототипах
«журнал/POS-сетка»; результаты прочих режимов фиксируются без подгонки; +скоуп RV-6: dark data-viz палитра,
golden на text-scale (SC 1.4.4) +
**SP-15 Token codegen pipeline** (`05_…` §12) — PoC DTCG-JSON+resolver → `AxTokens`/ColorScheme,
смена mode/density рантаймом без пересборки, contrast-lint падает на подсаженном нарушении;
+скоуп RV-6: явный контраст-реестр пар, фикс muted/sunken; предусловие эпика UI +
**SP-16 i18n-поля на Drift** (`07_…` §9) — JSONB/JSON1 locale-map (`*_i18n`): expression/generated-индексы,
сорт/поиск по активному языку, fallback-цепочка; паритет бит-в-бит SQLite↔PG, план запроса
использует индекс на обоих диалектах; +carve-out DoD 07 §10.4 (RV-8: индекс под второй язык =
append-миграция каталога); критерий PF-1: **план Б (alternate-схема i18n) сформулирован ДО фриза
схемы** — если locale-map не держит индексируемость, менять сейчас, не после T1 +
**SP-UI-1 AXF-компилятор** (эпик UI; из 03/A3, зарегистрирован RV-8) — см. строку эпика UI выше. +
**SP-17 Перф семантического слоя на SQLite** (`08_…` §9.2) — metric-запрос (агрегат + multi-hop
джойн + PDP-предикат) P95 на «журнал 100k» (совмещаемо с SP-14); `rpt_rollup`-материализация +
инвалидация по watermark; план запроса использует индекс на SQLite и PG (паритет диалектов) +
**SP-18 PDP-инжект в metric-SQL** (`08_…` §9.2) — предикат Authz-грани в WHERE даёт идентичный
результат для human-drill и MCP под одним subject; deny-by-default при отсутствии предиката;
паритет SQLite↔PG. +
**SP-19 Оркестрация: латентность + детерминизм tool-call** (`09_…` §10.2) — planner→executor над N
tools, p95 turn-latency; verifier stop-conditions гасят unbounded-ReAct; idempotency key — повтор при
обрыве не двоит write; consistency router-tiers (local/cloud/deterministic); L2-degrade-путь без cloud +
**SP-20 Trace-grounded explanation + injection-corpus** (`09_…` §10.2) — объяснение собирается из
`SemanticQuery.explanation` ⊕ `calculate()`-trace ⊕ `authz.explain()` и рендерится в диалоге;
property-тест «нет числа в ответе без `source_entries`»; corpus prompt-injection (вредоносные memo/
doc/tool-output) НЕ поднимает tier и НЕ расширяет scope (INV-ASSIST-5).

**Сквозной DoD Этапа 1:** v1 + (i) инварианты I1–I12 покрыты тестами; (ii) golden-tax lane зелёный на обоих диалектах; (iii) property-тесты §9.2 `01_…` в CI; (iv) `VatCalculator`-фасад не содержит ни одной налоговой константы.

### Этап 1.5 — Platform internals (перенос v2, +1)

| Эпик | Смысл | Статус |
|---|---|---|
| P1 Command handler framework | единый write-path UI/AI/API | ☐ |
| P2 Event journal lite | append-only журналы критичных доменов | ☐ |
| P3 Projection builder layer | AI/read-model проекции; + rebuild-механика `tax_payer_state`/`fin_balance_projection` | ☐ |
| P4 Station hardware profiles | v2 | ☐ |
| P5 Local discovery service | v2 | ☐ |
| P6 Degraded mode UX | v2 | ☐ |
| **P7 Retroactive Change Playbook** | workflow ретро-поправки: поиск затронутых доков по `rule_version_id` → draft корректировок → human approve (`01_…` §3.9); общий с rollback плохого пакета (G-4) | ☐ |

### Этап 2 — AiResto MVP (перенос v1 + правки)

| Веха | Состав | Правка v3 | Статус |
|:---|:---|:---|:---|
| M2.1 `axioma_sync` | v1 | + плагинные данные в SyncQueue: контракт «payload с неизвестным плагином на приёмнике» (E-5) | ☐ |
| M2.2 `axioma_receipt` | v1 | — | ☐ |
| M2.3 `axioma_fiscal` ⚠️ КРИТПУТЬ | v1 (АТОЛ FFI, ФФД 1.2, CI-эмулятор) | + **зависимость от `axioma_tax`**: СНО/ставка чека — через резолвер (V-10); enum `TaxSystem`/`VatRate` упраздняются | ☐ |
| M2.4 `axioma_assistant` реализации | v1 | — | ☐ |
| M2.5 AiResto app | v1 | + метод себестоимости «склад simple» — мини-ADR до старта (V-5) | ☐ |
| Payment_Queue_Contract | v1 (блокер Этапа 3) | — | ☐ |

### Этап 2.5 — Restaurant productionization (перенос v2, без изменений)

R1 Network contract ☐ · R2 Print spooler ☐ · R3 KDS orchestration ☐ · R4 Long-shift resilience ☐ · R5 Field support toolkit ☐

### Этап 3 — AiFina MVP + Cloud (перенос v1 + новые вехи)

| Веха | Состав | Статус |
|:---|:---|:---|
| M3.1 Multi-tenant data | v1 (RLS per org_id) | ☐ |
| M3.2 Serverpod 3 за адаптером | v1; + `enableMigrations: false` (D31) | ☐ |
| M3.3 Банк-импорт | v1 (CSV/1C) + контракт `StatementDedup` | ☐ |
| M3.4 AiFina app | v1 + **MVP-домены §7**: счета+recurring, дебиторка-базовая, зарплата-импорт, ОС-заглушка; + **печатная форма счёта** (PF-1: через `AxExportAdapter` 05 §2.2 — простая форма, НЕ «полная первичка»; в ТЗ вехи явно) | ☐ |
| M3.5 Хостинг 152-ФЗ | v1 | ☐ |
| M3.6 AiFina On-Premise (local server) | v1 (docker compose, лицензия — offline Ed25519-lease ADR-018 формализован Фазой 13 §2, RSA только легаси) | ☐ |
| **M3.7 `axioma_regcontent` — полная реализация** | verify(TUF) → dry-run → транзакционное применение → golden-прогон → реестр; HTTPS-канал + импорт файла; баннер staleness | ☐ |
| **M3.8 Налоговый календарь в прогнозе** | `tax_obligation` → F-FCST; напоминания; «сколько отложить»; MCP `explain_tax` в продукте | ☐ |
| **M3.9 Standalone-инсталлятор AiFina** | один процесс + SQLite: instance-lock, детект сетевой ФС, SQLCipher, `VACUUM INTO`-backup, локальный auth, in-process scheduler, лицензия ADR-018 (offline Ed25519-lease + fingerprint + anti-tamper, дизайн — 13 §2, спайк SP-30); desktop-инсталляторы (deb/rpm/msi); DoD += **restore-smoke** (PF-1: восстановление из `VACUUM INTO`-бэкапа по RB-RESTORE 12 §6 проходит на чистой машине) | ☐ |
| **M3.10 Mode Migration ETL** | standalone→local→cloud: Drift-ETL, сверка Σд=Σк + hash; tenant-бандл on-prem↔cloud | ☐ |
| **M3.11 ToS/юр. каркас** | дисклеймер «не налоговая консультация», cap ответственности, Accuracy-Guarantee-механика «только при актуальных пакетах» — до первого платящего клиента | ☐ |
| **M3.12 Cloud-биллинг подписки** (PF-1) | D84/D85 (`13_…` §3–4): рекуррент карт (CloudPayments) + СБП разовый, **чек 54-ФЗ per operation** (приход+возврат) через fiscal-адаптер; entitlement-мост biller-FSM → `ShellCapabilities.entitlementCaps` + `regc_channel_subscription` (ADR-092); гейт = capability (hide/grace ADR-030), не if-оплата | ☐ |

> **Детальный дизайн onboarding + миграции из 1С — `11_Onboarding_1C_Migration.md` (Фаза 11 ✅ reviewed RV-9).**
> M3.3 (расширен: 1С-migration-пайплайн EnterpriseData/ОСВ поверх банк-импорта; staging-first, идемпотентность
> по внешнему ключу), M3.4 (onboarding-визард первые 15 минут + empty-states активации INV-EMPTY-1),
> M3.9 (standalone — импорт файлом air-gap). Ключевое: скоуп MVP = НСИ+остатки, не история (D68); GUID 1С =
> external id, дедуп по ИНН/КПП (D70); COA-маппинг контент-правилами → suspense-счёт (D71); **reconciliation-
> гейт `Σд=Σк ∧ suspense=0 ∧ ОСВ-паритет`** (D72); source-адаптеры 1С = страно-параметризуемый слой (как
> fiscal `ru_ffd`), import-движок = сублой `axioma_data`, визард = продукт — **16=16** (D74). **Миграция ИЗ 1С
> ≠ mode-migration** standalone→cloud (M3.10 — свой Drift-ETL, 00 §5). Спайки риск-первыми: **SP-24**
> (парсер EnterpriseData/XDTO + XSD-валидация на Dart, вариативность реквизитов БП/УТ/ERP — UV-7) · **SP-25**
> (AI-маппинг COA/полей tier-gated через ассистента 09 + review-UI) · **SP-26** (reconciliation-движок:
> trial-balance vs ОСВ, suspense-обнуление). Все три — вход IT-эпиков Этапа 3.

### Этап 3.5 — AiFina productionization (перенос v2, уточнён)

F1 On-prem bootstrap ☐ · F2 Plugin shell v1 policy ☐ · F3 Document lifecycle (OCR→review→post→archive) ☐ · F4 Period close model (детализация `01_…` §6.3 + B-8) ☐ · F5 Cloud-to-box portability (слился с M3.10) ☐

### Этап X — Regulatory Cloud (НОВЫЙ; отдельный продукт/репо, параллелен Этапам 2–3)

> Предусловие старта: эпик TAX (Этап 1) закрыт — формат правил стабилен.
> Веха X5 — предусловие M3.8 (календарь без контента пуст).

| Веха | Состав | Статус |
|:---|:---|:---|
| **X1 Контент-сервис** | Хранение/дистрибуция .atcp: immutable targets, TUF-метаданные (root/targets/snapshot/timestamp), каналы stable/urgent, CDN/API + файл для air-gap; CalVer `YYYY.MM.seq` | ☐ |
| **X2 Law Watch Agent — пайплайн** | Stages 0–6 (R5 §3.2): детерминированный сбор (pravo.gov.ru RSS+CSV+API, api.duma.gov.ru с fallback на RSS/веб-СОЗД, regulation.gov.ru, nalog.gov.ru) → ingest/normalize (snapshot append-only) → relevance-каскад (~95% отсев) → structural diff → schema-constrained LLM-экстракция RuleChange + rule-валидаторы → routing по риску | ☐ |
| **X3 Review-UI (human-in-the-loop)** | оригинал+diff+RuleChange+confidence; accept/correct/reject; high-impact — всегда человек; автоапрув только low-impact + sampling-аудит; правки → eval-set | ☐ |
| **X4 Key ceremony + подписание** | offline root-ключ; временная схема 1-из-2 (bus factor 1) с датой пересмотра; процедура ротации/компрометации — раздел ADR-016 | ☐ |
| **X5 Baseline Content Pack RU-2026** ⚠️ ВЕХА | Ручной контент-инжиниринг: федеральный УСН/ПСН/НДС/взносы/НДФЛ/НПД + производственный календарь + дефляторы/МРОТ + юрисдикции (субъекты) + **1–2 пилотных региона**; объём — недели работы, оценить отдельно ДО обещаний клиентам | ☐ |
| **X6 Golden corpus + eval-set** | «закон как тест» кейсы в пакетах; gold-standard 200–300 размеченных изменений для LLM-экстрактора; agreement-rate мониторинг | ☐ |
| **X7 Биллинг подписки** | entitlements: контент-подписка в тарифах AiFina/AiResto + отдельный SKU on-prem/standalone; связь staleness-баннера с истечением. **Детальная тарификация/этика/эквайринг/entitlement-мост — Фаза 13 §6 (D88/ADR-095); операционная валидация сплита — SP-31** | ☐ |
| **X8 Ops-контур** | каденция baseline 2 нед + urgent out-of-band; SLA доставки после публикации закона; мониторинг источников (техработы api.duma!); unit-economics прогонов LLM | ☐ |

> **Детальный дизайн X1–X8 — `10_Regulatory_Cloud.md` (Фаза 10 ✅ reviewed RV-9).** Ключевое:
> граница издатель↔клиент (`axioma_regcloud` вне 16 SDK-модулей — D60/ADR-074); **нет Dart-native TUF →
> ручная клиентская верификация + `regc_tuf_state`** (D61/ADR-016); LLM = кандидат, human-in-the-loop
> high-impact (D63/D64); параметризация страной T2 (D65). **X5 (baseline) — тайм-гейтовый item** (недели
> ручного контент-инжиниринга; предусловие M3.8; на статус-борде — собственная открытая строка, 10 §11.2).
> Спайки риск-первыми: **SP-21** (клиентская TUF-верификация в Dart без нативной либы) · **SP-22** (реальный
> F1 schema-constrained экстракции на РФ-нормах — нет tax-бенчмарка, UV-6) · **SP-23** (source-адаптеры +
> relevance-каскад: api.duma fallback, ~95% отсев без потери релевантного). Все три — вход IT-9.

### Этап 4 — Platform Expansion (перенос v1 + дополнения)

| Веха | Статус |
|:---|:---|
| Маркетплейс плагинов AiFina (battery-included v1) | ☐ |
| Plugin isolation (isolate-sandbox) | ☐ |
| TTS голос-ответ; AI-оркестратор | ☐ |
| White-label / UI factory | ☐ |
| RegHub — дистрибуция Dart/Flutter-плагинов | ☐ |
| **Publisher billing-backend** (PF-1; `13_…` §4–5): biller-FSM, payout-леджер append-only, agent-сплит выплат вендорам (ЮKassa «Сплитование»/Т-Банк — D86/ADR-094), комиссия D87/ADR-035-финал; вне 16 модулей (D82); операционная валидация сплита — SP-31 | ☐ |
| **Эпики developer-платформы** (PF-1; футер 03): `axioma_cli` scaffold/publish, dev-host (JIT hot reload, 03 §9.1), contract kit (03 §2.4), docs-портал, compat-матрица «SDK × plugin» (дыры A5 b.2 — заведены явно) | ☐ |
| `plugin_salary` (после ADR-021) / `plugin_inventory` / `plugin_edo` | ☐ |
| ФНС/ЕНС read-only сверка; декларации контентом (после пересмотра ADR-019) | ☐ |
| Вертикаль №3 (строительство?) — новая `<vertical>_sdk`-конфигурация | ☐ |
| Спайк «серверная половина сторонних модулей» (Serverpod module в RegHub CI — 03 §9.5; результат → амендмент ADR-027; зарегистрирован RV-8) | ☐ |

---

## 9. Итерационный протокол для модели-исполнителя

Правила общие: одна итерация = один PR-цикл; **не трогать** ничего вне колонки «Скоуп»;
входы читать полностью, остальное — не читать; при конфликте входа с этим планом —
план главнее, но конфликт зафиксировать в handoff; статус-борд §8 обновлять в конце итерации.

| IT | Работа | Входные документы (точные пути) | DoD / критерии приёмки | НЕ трогать |
|:---|:---|:---|:---|:---|
| **IT-0** | Фаза 0 целиком (0.1–0.10, вкл. ADR-раунд #2) | этот файл §3/§6/§8; `…/AxiomaErpSdk/docs/03_Dev/Master_Implementation_Plan…` — **только «§1 Stack Lockfile»** (остальное partially-superseded, VS-1); `01_…` §9.1 (инварианты → AGENTS.md), §11 (ADR-черновики) | DoD Фазы 0 + DoD ADR-раунда #2 (§8); ADR-019/020/022/023 приняты как файлы в репо; **базовый lint-набор в объёме 0.6** ловит `double`-деньги, raw SQL, autoincrement, UPDATE на темпоральных; *полная custom-lint батарея принимается ПОСЛЕ SP-9 (IT-1) — рассинхрон последовательности зафиксирован PF-1, не считать IT-0 проваленным по недостающим SP-9-линтам* | код модулей (только scaffold); схемы БД |
| **IT-1** | Спайки **SP-1..SP-20 + SP-UI-1 + SP-27** (порознь, каждый — mini-report) | v1 §7 (описания SP-1..9); этот файл §8 (SP-10..20, SP-27, SP-UI-1); `01_…` §3.8 (SP-10), §9.4 (SP-11); `06_…` §10.2 (SP-12/13); `05_…` §12 (SP-14/15); `07_…` §9 (SP-16); **`08_…` §9.2 (SP-17/18); `09_…` §10.2 (SP-19/20); `03_…` §11/A3 + ADR-028 (SP-UI-1); `12_…` §7 (SP-27)** | каждый спайк: работающий PoC + вывод «подтверждён/скорректирован» в handoff; SP-10: property-тест non-overlap зелёный на SQLite и PG; SP-12: эквивалентность PDP↔RLS зелёная на PG; SP-15: смена темы рантаймом + contrast-lint ловит нарушение; SP-16: locale-map паритет SQLite↔PG **+ план Б до фриза схемы**; SP-17: metric-P95 на «журнал 100k» замерен (UV-10); SP-19: idempotency-повтор не двоит write; SP-27: `ObservabilitySink`-PoC + propagation `correlation_id` | продуктовый код |
| **IT-2** | Эпики U, EV, C (utils/events/core) | v1 §7 Этап 1; спеки модулей `…/docs/03_Dev/modules/axioma_{utils,events,core}.md` | DoD Этапа 1 per-эпик; `Money`/`Ulid` покрыты property-тестами | data/tax/finance |
| **IT-3** | Эпики PL, D, AZ (plugins, data + TemporalRepository + ext + reporting-сублой, authz) + **settings-мини-дельта PF-1** (D10/AZ8: `sys_setting`/`org_setting`) | v1 §7; `01_…` §3.8, §5, §8 (`sys_setting`/`org_setting`); `06_…` ЦЕЛИКОМ (эпик AZ, вкл. словарь §4.2 `subject.org.*`); `08_…` §3–6 (reporting-сублой D9); результат SP-2/SP-3/SP-10/SP-12/SP-13/SP-17/SP-18 | `TemporalRepository.supersede()/asOf()` с инвариантами I3/I4; `ext_field_def` + генерация индексов на обоих диалектах; PDP: property-тесты `06_…` §10.1 в CI, INV-AZ-1..10 покрыты, RLS-компилятор + CI-diff гейт; `subject.org.*` резолвится из `org_setting` (AI-tier-политики валидируемы) | tax/finance; НЕ изобретать свою темпоральность вне §3.8; НЕ проверять права вне PDP (INV-AZ-3) |
| **IT-4** | **Эпик T (`axioma_tax`)** — T1..T8 | `01_…` §3 ЦЕЛИКОМ + §8 (tax_/ref_-таблицы) + §9.2–9.4; ADR-019 (принятый) | все property-тесты §9.2 в CI; golden-lane: dev-seed кейсы бит-в-бит SQLite↔PG; p99 резолвера <10мс; ни одной налоговой константы в Dart-коде | finance; контент реальных ставок (это Этап X) — только dev-seed с пометкой «иллюстративно» |
| **IT-5** | Эпик F (`axioma_finance`, multi-leg) + RC-контракты | v1 §7 эпик F; `01_…` §2.4–2.6, §6, §10.4; D32 | I1/I2/I5/I6/I9/I12 покрыты; `postSimple` работает; `VatCalculator`-фасад зовёт резолвер; период-close FSM | UI; НЕ переделывать `Database_Schema (AiFina)` в vault — только пометить «требует обновления» в handoff |
| **IT-6** | Эпики R, UI, MCP (+explain_tax, +metric-tool MCP8), AS (сублой `orchestration/`) | v1 §7; **`04_…` ЦЕЛИКОМ (runtime-host/composition engine); `05_…` §7 + ADR-053 (пиксельный каталог/адаптеры); `08_…` §4 (`SemanticQuery`→MCP-metric-tool); `09_…` §4–8, §10 (confirmation/explanation/оркестрация/degrade + тест-план); `06_…` §6.3 (`explain_access`)** | v1 DoD; `explain_tax` рендерит trace из IT-4; metric-tool и human-drill ходят через один `SemanticQuery` (INV-DRILL-1) | — |
| **IT-7** | Этап 0.5 (H1–**H10**) + 1.5 (P1–P7) — документы-контракты | v2 §4–13; `01_…` §3.9 (для P7); **`12_…` §2–7 (детальный дизайн H7/H8 — контракты писать ИЗ него, не из v2-эскиза)** | каждый эпик = отдельный md-контракт в репо SDK (список имён — v2 §15 + Temporal Repository Contract, Retroactive Change Playbook, **Mode Migration Contract (PF-1, держатель §12.2)**, RegContent Ops Design, **Sync Protocol Contract H9 (v2 §15 №6) + контракт test-strategy H10**) | код (это документный слой) |
| **IT-8** | Этап 2 (M2.1–M2.5 + Payment_Queue_Contract) | v1 §6.3/§7 Этап 2; v2 §5–6, §9.1–9.2; контракты IT-7; **`12_…` ЦЕЛИКОМ (телеметрия local-контура: LAN-агрегация на authority-узел D78, SLO fiscal/sync/print D79)** | v1 DoD; фискальный чек берёт СНО/ставку из `axioma_tax`; наблюдаемость по DoD `12_…` (v2 §4.2) | облачный контур |
| **IT-9** | Этап X (X1–X8) — Regulatory Cloud + **спайки SP-21..23, SP-31** | `01_…` §4; `research/R5_law_monitoring.md` §1, §3–5; ADR-016; **`10_…` ЦЕЛИКОМ (детальный дизайн X1–X8: D60–D67, INV-REGC-1..9)** | пакет из X-пайплайна проходит M3.7-клиент end-to-end (verify→apply→golden); X5-веха: baseline-пакет применяется на чистую БД, golden зелёные; SP-21..23 закрыты mini-report'ами | клиентский SDK (только контракт формата) |
| **IT-10** | Этап 3 (M3.1–**M3.12**) + **спайки SP-24..26, SP-30** | v1 §6.2/§7 Этап 3; §5/§7 этого файла; v2 §7, §9.3; ADR-015/018/020; **`11_…` ЦЕЛИКОМ (import-пайплайн/onboarding: D68–D74, SP-24..26); `13_…` §2 (offline-lease дизайн, SP-30) + §3–4 (M3.12 cloud-биллинг)** | v1 DoD + M3.7–M3.12; standalone-инсталлятор ставится на чистую Ubuntu/Windows и проходит smoke (+restore-smoke); **миграция 1С/ETL — полный гейт INV-MIG-3: `Σд=Σк ∧ suspense=0 ∧ паритет источника (ОСВ)`** | AiResto-контур |
| **IT-11** | Этапы 2.5/3.5 productionization + **спайки SP-28/SP-29** | v2 §13 (R-серия, F-серия); **`12_…` §7 (SP-28 SLO-инструментовка+RPO/RTO, SP-29 support-bundle-редакция)** | v2 DoD per-эпик; SP-28/29 закрыты mini-report'ами | — |
| **IT-12** | Этап 4 | v1 §7 Этап 4; `03_Developer_SDK_and_Module_Platform.md` ЦЕЛИКОМ (developer-платформа/RegHub/монетизация) + ADR-032..038; ADR-013/021 (входы дополнены RV-8) | по вехам | — |

Порядок жёсткий по критическому пути: IT-0 → IT-1 → IT-2 → IT-3 → IT-4 → IT-5;
IT-6/IT-7 параллельны после IT-5; IT-9 стартует после IT-4 (формат правил стабилен)
и обязан закрыть X5 до IT-10/M3.8.

---

## 10. Регуляторика и интеграции — вердикты

Таблица v1 §9 действует (54-ФЗ/ФЗ-274, ФФД 1.2, АТОЛ, GigaChat/YandexGPT/SpeechKit, СБП,
152-ФЗ, Честный знак, ЕГАИС). Дополнения v3:

| Тема | Вердикт | Следствие |
|:---|:---|:---|
| Реформа НДС-2026 | 22% и УСН-НДС порог 60→20 млн с 01.01.2026; ступени 15/10 млн перенесены на 2030/2031 (№ 228-ФЗ) | правила «уже принятого будущего» — первый боевой тест knowledge time; учтено в контенте X5 |
| Источники НПА | pravo.gov.ru / api.duma.gov.ru / regulation.gov.ru — бесплатны; тексты НПА не охраняются АП | пайплайн X2 строится на официальных источниках |
| СПС (Консультант/Гарант) | лицензии «только внутреннее использование» — нельзя как источник данных SaaS | только справочный канал human-валидатора |
| Ниша «tax content as data» в РФ | свободна (LegalTech продаёт новостные фиды юристам, не структурированные параметры в ERP) | differentiator подтверждён; окно возможности |
| Юр. ответственность | ответственность за налоги несёт налогоплательщик; РФ-оферты исключают косвенные убытки; Avalara-паттерн: Accuracy Guarantee с капом = 12 мес подписки | M3.11: дисклеймер + cap + «не является налоговой консультацией» + гарантия только при актуальных пакетах |

---

## 11. Обсуждение — спорные развилки (плюсы/минусы + рекомендация)

### 11.1 Standalone-режим: в рамках MVP или после?

| Вариант | Плюсы | Минусы |
|:---|:---|:---|
| A. Standalone в MVP (раньше cloud) | «файловая 1С»-аудитория огромна; нет затрат на хостинг; офлайн-демо | откладывает SaaS-выручку; installer/лицензия/анти-копирование — отдельный пласт работ; нет телеметрии раннего продукта |
| B. Только cloud в MVP, standalone позже без подготовки | быстрейший путь к выручке | схема/ключи/scheduler, спроектированные без standalone, потом ломаются (autoincrement, RLS-only изоляция, future calls) |
| C. **Design-in сейчас, ship после cloud-MVP** — рекомендация | вся цена сейчас = уже принятые решения (ULID D29, матрица §5, scheduler-абстракция, одна логическая модель `01_…` §7.2) ≈ бесплатно; M3.9 отдельной вехой после M3.4 | standalone-клиенты ждут один цикл |

**Рекомендация: C.** ADR-015 принять сейчас (правит Architecture_AiFina до генерации кода),
реализация — M3.9 после ядра Этапа 3. Пересмотр: если customer discovery покажет, что
standalone — главный канал (микро-ИП), поднять M3.9 до M3.4.

### 11.2 Отдельный модуль `axioma_tax` vs расширение `axioma_finance`?

| Вариант | Плюсы | Минусы |
|:---|:---|:---|
| A. Внутри `axioma_finance` | меньше пакетов; VatCalculator уже там | монолит; fiscal-чек AiResto тащит весь finance; контент-пакеты пишут в «финансовый» модуль; независимое версионирование движка невозможно |
| B. **Отдельный `axioma_tax` (№14)** — рекомендация, уже решение D24 | чистый bounded context `tax_*`; AiResto-фискализация зависит только от tax; движок эволюционирует со своим semver (lane contentSchema); finance остаётся чистой двойной записью | +1 пакет; finance зависит от tax (порядок критпути) |

**Рекомендация: B — закреплено D24/ADR-022.** Развилка перечислена для истории; не переоткрывать.

### 11.3 Глубина битемпоральности

Полная развилка — `01_…` §10.1. Сжатo: (а) только effective dating — не воспроизводит
«что знали при расчёте» (кейс № 228-ФЗ, споры с ФНС); (в) полный Snodgrass — невыразим на
SQLite, ни один сценарий продукта не требует sequenced-запросов; **(б) лёгкая
битемпоральность (append-версии + `recorded_at`/`superseded_by_id`) — рекомендация,
принято в `01_…` §3.2.** Точка пересмотра: продукт-требование «timeline эволюции знаний» →
миграция б→полный без потери данных. Слой-3 предикатов (CEL) — deferred до «правила двух»
(`01_…` §10.2).

### 11.4 Источник финансирования Regulatory Cloud

| Вариант | Плюсы | Минусы |
|:---|:---|:---|
| A. Контент бесплатен (входит в цену продукта) | простота; adoption | content-ops — постоянные затраты (R-9) без выделенной выручки; нет рычага для air-gap клиентов |
| B. **Подписка: контент включён в SaaS-тарифы, отдельный SKU для on-prem/standalone** — рекомендация | SaaS-клиент не видит сложности (как 1С:ИТС внутри Фреш); коробочный клиент платит за то, что реально потребляет; staleness-баннер = мягкий рычаг продления; повторяет модель 1С:ИТС — рынок к ней приучен | нужен entitlement-механизм (X7); при неуплате — этика «клиент считает по старым ставкам» (решается: read-only контент остаётся, обновления прекращаются + явный баннер) |
| C. Regulatory Cloud как отдельный B2B-продукт (контент другим ERP) | второй рынок | преждевременно; поддержка чужих форматов; конкурентная разведка |

**Рекомендация: B сейчас; C — опция после стабилизации пайплайна (Этап 4+), контент-формат
.atcp уже вендор-нейтрален.**

### 11.5 Скоуп налогов AiFina (ADR-019 — принять в IT-0)

Полная развилка — `01_…` §10.5. **Рекомендация: «расчёт-для-прогноза» в MVP (D35)**;
полноценная бухгалтерия (КУДиР/декларации/ЕНС) добавляется контентом и `rpt_*`-отчётами
без изменения ядра — схема заложена. Явный НЕ-скоуп MVP проговаривается в маркетинге,
чтобы не создать ожидание «замена 1С-бухгалтерии» до готовности.

### 11.6 Кто пишет baseline-контент X5 (недооценённая веха)

Опции: (а) solo-разработчик по НК+СПС — недели, риск ошибок; (б) привлечённый
бухгалтер/налоговый консультант на контракте — деньги, но качество и внешняя валидация;
(в) LLM-прогон исторических законов через пайплайн X2 + human-ревью — тренирует пайплайн
на реальном материале. **Рекомендация: (в)+(б): пайплайн генерирует кандидатов, платный
консультант ревьюит high-impact; golden-кейсы пишутся одновременно с правилами.**

---

## 12. Риски и открытые вопросы

### 12.1 Реестр рисков (v1 R-1..R-8 действуют; новые/повышенные)

| Риск | Вер. | Влияние | Митигация |
|:---|:---:|:---:|:---|
| R-1 АТОЛ FFI (v1) | Ср | Выс | без изменений |
| R-2 Serverpod 3 молод (v1) | Ср | Выс | без изменений; линия 3.4.x зрелее |
| **R-3 Drift+PostgreSQL** | **Ср (повышена с Низкой)** | Ср | drift_postgres «SQLite-first», стабильная 1.3.x; SP-2/3/10 первыми; contingency — тонкий свой PG-слой (V3 R-11) |
| R-7 Bus factor = 1 | Выс | Выс | + вырос скоуп (tax + Regulatory Cloud): см. R-14 |
| R-8 Российские LLM API | Ср | Ср | без изменений |
| **R-9 Content-ops burden** | Выс | Выс | Avalara держит сотни контент-инженеров; solo+LLM может не успевать за ~34 ФЗ/год + региональщина. Митигация: MVP-скоуп контента = федеральный УСН/ПСН/НДС/взносы/НДФЛ + 1–2 региона; каденция 2 нед; расширение регионов — по платящему спросу |
| **R-10 Юридическая ответственность за неверные ставки** | Ср | Выс | ответственность у налогоплательщика по закону, но репутационный+исковый риск реален. Митигация: M3.11 ToS (cap, дисклеймер, «гарантия при актуальных пакетах» + `regc_apply_log` как доказательная база), golden-тесты в каждом пакете, human-in-the-loop для high-impact, provenance до `eo_number` НПА |
| **R-11 Регуляторный lag** | Ср | Выс | закон изменился — пакет не успел: клиент считает по старым ставкам. Митигация: urgent-канал out-of-band; трекинг законопроектов (подготовка пакета ДО вступления в силу — knowledge time позволяет грузить будущие версии заранее); staleness-баннер; SLA X8 |
| **R-12 Ресурс одного разработчика на выросший скоуп** | Выс | Выс | v3 добавил: 2 модуля, эпик TAX, Этап X, 5 вех Этапа 3, домены §7. Митигация: жёсткий критпуть §9 (ничего параллельно до IT-5); AI-генерация по спекам (`01_…` самодостаточен); X5 — с внешним консультантом (§11.6); стоп-правило: если IT-4 занимает >2× оценки — пересмотр скоупа ADR-019 в сторону сужения |
| **R-13 Три документа канона противоречат о режимах деплоя** | факт | Ср | Architecture_AiFina §0/§1 + D13 vs ADR-015: правка vault-канона — ДО любой генерации кода Этапа 3 (входит в IT-0/ADR-раунд, задача помечена в §8) |
| **R-14 Ошибочный пакет ушёл клиентам** | Низ | Выс | подпись не спасает от ошибки контента. Митигация: golden-тесты в пакете (клиент не применит зафейленный), supersedes-rollback + Retroactive Change Playbook (P7), sampling-аудит автоапрувов |
| **R-15 Компрометация ключей подписи** | Низ | Крит | вредоносные «налоговые правила» всем клиентам. Митигация: TUF (root offline), threshold-подпись (временно 1-из-2 честно в ADR-016 с датой пересмотра), timestamp-метаданные против freeze/replay |

### 12.2 Открытые вопросы (не блокируют текущий критпуть)

| Вопрос | Дефолт | Этап |
|:---|:---|:---|
| Перенос из v1 §8: хостинг, лицензирование ядра, second maintainer, банк-эквайер, OTA, домен AiFina, remote widgets | v1 | v1 |
| Цена контент-подписки standalone/on-prem (SKU X7) | ✅ модель закрыта F-13 (D88/ADR-095: контент в SaaS-тарифах + SKU on-prem, entitlement per (org,jurisdiction,channel[,regions]), read-only-этика INV-REGC-9); **цена** остаётся `[UNVERIFIED]` — customer discovery, держатель SP-32/CD (13 §6) | Этап X → CD |
| Стоимость поддержки OSS UI и реализации PDF/XLSX | D43 снял обязательный Syncfusion и запрос его цены с критпути; оценить трудозатраты/риски OSS и не обещать PDF/XLSX до реализации | SP-32 / до релиза экспорта |
| ЭДО vs OCR: что раньше в v2 | пере-оценить по данным MVP | после MVP |
| API ФНС/ЕНС: техническая доступность для сверки | исследовательский спайк | бэклог Этапа X |
| Вертикаль №3: строительство (сметы — синергия с Agelto?) или другая | по customer discovery | Этап 4 |
| Вторая страна (T2): KZ/BY/UZ — какая и когда | по customer discovery после MVP; технический вход — `07_…` §8/§11.5 + параметризация Regulatory Cloud (Фаза 10 backlog) | после MVP |
| Полная иерархия ОКТМО (нас. пункты, ~100k) в контенте: когда нужна | MVP — субъекты + МО регионов присутствия | по спросу |
| `axioma_docs`/`axioma_parties` как отдельные domain-модули: выделять из ядра когда | при v1.1-доменах (акты/договоры) | Этап 3.5+ |
| Опорное решение (D) по комиссии RegHub 15% / 0% до 1 млн ₽ (03 §6.6/ADR-035 несут цифры без D — RV-4 g) | ✅ **закрыто F-13: D87/ADR-035-финал** (15%, 0% до 1 млн ₽ lifetime/вендор, RegHub=MoR; 13 §5.1) | ✅ F-13 |
| RV-2 I2: гранулярность инвалидации PDP-кэша (per-subject vs org) — реальная стоимость на busy-тенанте | адресный `authz_rules_version` (per-subject + org для глобальных policy); подтвердить в SP-authz-2 | IT-1 (SP-13) |
| RV-2 I7: полный workflow `dualControl`/`authz_approval` (истечение pending, N>2 approvers, UX «жду второго») | таблица заложена (06 §2.2); детальный контракт — эпик AZ | IT-3 (эпик AZ) |
| RV-2 I8: within-org sensitive защищён только прикладным PDP (RLS-суперсет) — нужен ли RLS-строгий слой для sensitive | нет (осознанно; FORCE RLS закрывает кросс-org, sensitive — на PDP); пересмотр при аудит-требовании | v1.1 |
| RV-2 I10: landing Tier-3 в манифест 03 §7.1 (`mcpTool.tier: 0\|1\|2\|3`) | делта зафиксирована (06 §11); внести при ADR-раунде IT-0 вместе с прочими инлайн-дельтами | IT-0 |
| RV-3 F2: размещение общего AXF-evaluator | Resolved → ERP-IMPL D41 / ADR-097: utils, 16 core + 5 contracts; единая реализация P5.5, P4.1 исключает evaluator | IT-0 / ADR-раунд #2 |
| RV-6 (c): text-scale WCAG SC 1.4.4 на плотных таблицах (05 §13.6) | гибрид (а)+(б): до ~130% с переходом density на comfortable; полные 200% — вне таблиц; golden при `textScaleFactor` — в SP-14 | IT-1 (SP-14) → эпик UI |
| RV-6 (d) RAID: bus-factor 1 у основного `trina_grid`; третьего grid нет (D43) | постоянный compile/contract-гейт OSS-адаптера в CI (05 §2.1d); мониторинг живости форка; при смерти форка — вендорить или менять за адаптером | Этап 1 (эпик UI) |
| **Слот «ADR-раунд #2»** (GATE-2/PF-1): приёмка ADR-024..096 + амендменты ADR-025 (dual-target host, event-payload versioning, dep co-solve) / ADR-036+030 (kill-switch-нейтрализация, `security-revoked`) / ADR-034 (key-based Sigstore для air-gap) / evaluator-placement (RV-3 F2) | заведён строкой 0.10 в §8 с DoD; инлайн-маркеры дыр — в теле 03 | IT-0 (0.10) |
| **Notifications-контракт** (PF-1): единый канал уведомлений (напоминания M3.8, staleness-баннеры, approval-запросы I7, алерты 12 §5) — доставка/приоритет/mute per контур; нигде не спроектирован | документ-контракт до старта IT-6 (потребители — UI/AS-эпики); черновик — в составе IT-7-пакета | до IT-6 |
| **Auth & user-lifecycle per контур** (PF-1): локальный пользователь standalone / JWT local / JWT+2FA cloud заявлены (§5), но lifecycle (создание/блокировка/сброс, **POS-PIN** для AiResto-станций) не спроектирован | мини-дизайн до IT-6 (UI-логин) и обязательно до Этапа 2 (POS-PIN); держатель — контракт H3 (device trust) + IT-7 | до IT-6 / Этапа 2 |
| **Restore/DR** (PF-1): бэкапы описаны (§5), восстановление — нет | runbook RB-RESTORE в 12 §6; DoD M3.9 += restore-smoke (внесено §8); RPO/RTO-мишени → SP-28 | Этап 3 (M3.9) |
| **Threat-model STRIDE + security-gate** (PF-1): security-дизайн размазан (06/03 §7/12 §5), сводной threat-model per контур нет | STRIDE-проход по трём контурам + security-gate в CI (checklist); до первого продуктового контура | до Этапа 2 |
| **Канал auto-update + подпись v1-сборок** (PF-1): auto-update приложений (не контента!) и подпись desktop-сборок не спроектированы (H4 покрывает install, не update-канал) | вход H4-амендмента; решить до первых внешних инсталляций | до IT-8 (AiResto) / IT-10 (AiFina) |
| **License-authority сервис** (PF-1): издательская сторона лицензий (выпуск/продление/revoke lease, 13 §2 — клиентская половина есть) | мини-сервис у издателя (может жить в биллинг-backend Этапа 4); до продажи standalone | до Этапа 3 (M3.9) |
| **Mode Migration Contract** (PF-1): M3.10 заявлен вехой, контракта-документа нет | пишется в IT-7 (внесено §9) | IT-7 |
| **TZ-семантика дат** (PF-1): `date`-поля журнала/обязательств — какой часовой пояс фиксирует «дату операции» (org-TZ vs UTC vs local); критично для дедлайнов 25/28-х | Resolved → ERP-IMPL D41: 01 §2.2.1, org-TZ для бизнес-дат, UTC для timestamps; сохранённая дата не меняется при смене TZ | IT-0 (0.10) → 01 |
| **152-ФЗ erasure vs append-only аудит + retention/read-access `ai_turn`** (PF-1): право на удаление ПДн против бессрочного аудита (D5/D14) и диалоговой истории ассистента (09) | юр.+тех. решение: анонимизация вместо удаления в append-only; retention-политика `ai_turn`; держатель M3.11 (ToS) + 01/09-амендмент | до M3.5/M3.11 |
| **Volume-model** (PF-1): нормативные объёмы данных (строк журнала/чеков/метрик в год по сегментам) нигде не зафиксированы — перф-спайки меряют на «журнал 100k» без обоснования | вывести volume-model (микро/малый/средний × AiFina/AiResto) как ВХОД SP-14/SP-17; одна страница в mini-report SP-17 | IT-1 (SP-14/SP-17) |
| **Печатная форма счёта** (PF-1): MVP-домен §7 обещает генерацию, но её нет в ТЗ вех | внесено в M3.4 (§8): через `AxExportAdapter` (05 §2.2), простая форма | Этап 3 (M3.4) |
| **SP-21 расширен** (RV-9): ручной TUF-верификатор — полная спецификация: репозиторий per (jurisdiction, channel) + root-дистрибуция при онбординге страны, root-chaining (≥threshold old ∧ new), snapshot→targets binding, ed25519-pin, атомарность apply+state; PoC обязан покрыть rollback/freeze/mix-and-match кейсы | канон — 10 §3 (правки RV-9); спайк вырос из «verify PoC» в «мини-реализация протокола» | IT-9 (SP-21) |
| **Новый lint «analytics-read только через SemanticQuery»** (RV-9): axioma_ui/axioma_mcp не импортируют read-API репозиториев/проекций для аналитики — иначе INV-SEM-1 обходится без raw SQL (08 F6; Δ02-6-оговорка «без нового lint» снята) | canon — 08 §9/INV-SEM-1 (правки RV-9) | IT-3 (эпик tools/D) |
| **Vendor-tax-status × НДС матрица выплат RegHub** (RV-9): эквайринг-комиссия НДС-exempt (ст. 149 НК — live 2026-07-08, «×1,22» на эквайринг снят из 13); НПД-вендор не даёт входного НДС → экономика комиссии per класс вендора; unit-economics 13 §7 пересчитать | канон — 13 §5.2 (правки RV-9); первая проверка сплит-песочницы | SP-31 (IT-9) + 13 §7 |

### 12.3 Реестр [UNVERIFIED] программы (материализован RV-8; держатели)

| # | Утверждение | Где помечено | Держатель / закрытие |
|:--|:---|:---|:---|
| UV-1 | Стоимость поддержки OSS UI и собственного PDF/XLSX (цена Syncfusion больше не в baseline) | D43; 05 §2.3/§13.3; 13 §7.2; ADR-053/096 | 🟡 Лицензионный платёж за текущие MIT grid/chart отсутствует; трудозатраты, качество и срок PDF/XLSX ещё не оценены — SP-32. Условный Syncfusion потребует отдельного решения, не гейт UI-эпика. |
| UV-2 | ~~РФ-провайдер сплит/агентского эквайринга для выплат вендорам~~ | 03 §6.6 / ADR-035; **13 §5.2** | ✅ **закрыт F-13** (U12 §2 LIVE 2026-07-08): agent-схема, платформа=MoR, приём на счёт платформы→payout вендору; **ЮKassa «Сплитование»** (дефолт) / **Т-Банк Т-Касса** (опция под оборот); true multi-merchant split deferred (per-vendor KYC); НДС-22% на комиссию (2026); операционная валидация — SP-31 |
| UV-9 | Цена content-SKU X7 (on-prem/standalone контент-подписка; не выведена) | D88 (§3.2); 13 §6; 10 §8 | модель закрыта (ADR-095), **цена** — customer discovery, ориентир доля от 1С:ИТС; держатель SP-32/CD (13 §7) |
| UV-3 | Числовые бюджеты композиции и density-значения (нормативный дефолт задан 05 §6.3) | 04 §5.3/§11.1; 05 §6.3 | SP-14 (IT-1) — калибровка на прототипах «журнал 100k»/«POS-сетка» |
| UV-4 | Зрелость DuckDB Dart-FFI 2026 как опц. OLAP-ускоритель (cloud, за семантической границей) | 08 §2.3/§11 (F-08.2); U9 §6/§7 | НЕ в критпути (движок MVP — SQL над Drift/SQLite + `rpt_rollup`); точечная верификация при рассмотрении cloud-ускорителя (после IT-6) |
| UV-5 | Зрелость on-device / локальной small-model 2026 для offline-L1 AI-degrade (drafting/summarization без сети); точность росс. STT/TTS для финкоманд (voice) | 09 §7/§9/§12 (F-09.5/F-09.6); U10 §3/§6 | НЕ в критпути (MVP-degrade = детерминированный L2; voice deferred v2 — мастер Этап 4); активируется local-router-веткой без изменения контракта оркестрации; точечная верификация при рассмотрении offline-L1/voice |
| UV-6 | Реальный F1 schema-constrained LLM-экстракции RuleChange на РФ-налоговых нормах (tax-статут-специфичного бенчмарка НЕ существует 2026 — R8 §2; ~0.6–0.8 экстраполировано из COLIEE/fiscal-аналогов) | 10 §4.5/§7 (F-10); R8 §2 | SP-22 (IT-9) — собственный gold-set 200–300 → measured per-field P/R по ставкам/порогам/датам; high-impact всегда human (INV-REGC-4) страхует замер |
| UV-7 | Реальная вариативность/покрытие реквизитов реальных 1С-выгрузок между конфигурациями (БП/УТ/ERP/самописки) — канонической XDTO-схемы нет, зависит от конфигурации (U11 §2); толерантность парсера к обрезанным/битым выгрузкам | 11 §3/§9.2 (F-11); U11 §2/§7 | SP-24 (Этап 3) — контракт `MigrationSourceAdapter` + `onec_enterprise_data` на выборке реальных выгрузок; high-impact сверка страхует замер (reconciliation-гейт INV-MIG-3) |
| UV-8 | Зрелость Dart OpenTelemetry SDK 2026: **официального нет** (Dart — «последний топ-15 язык без офиц. OTel SDK»); `dartastic_opentelemetry` — донат на рассмотрении (traces/metrics ✓, logs coming), Workiva `opentelemetry` 0.18.11 (traces=Beta/metrics=Alpha/**logs=Unimplemented**); нет офиц. Serverpod-OTel интеграции | 12 §0/§2.3 (F-12); R9 (Perplexity LIVE 2026-07-08) | SP-27 (Этап 0.5→1) — `ObservabilitySink`-адаптер (Dartastic/Workiva/свой) + local ring-buffer; **митигация — абстракция без жёсткой зависимости** (INV-OBS-7): созревание/смена SDK не трогает ядро, дефолт MVP = собственный лог-пайплайн |
| UV-10 | Перф SQLite-исполнения metric-запросов семантического слоя (агрегат + multi-hop джойн + PDP-предикат) на реальных объёмах — производительность экстраполирована, не замерена (PF-1) | 08 §9.2; U9 §7 | **SP-17 (IT-1)** — замер P95 на «журнал 100k» + volume-model (§12.2) как вход; fallback — `rpt_rollup`-материализация уже в дизайне (D53) |
| — | Research-остатки, не несущие (полный перечень, PF-1): NORA-реестр / лимиты OnePub / flutter_duit (V4 §пров.); остатки U8 «Верификация» (07 §13); хвосты U9 (semantic-layer рынок, 08 §11) / U10 (trust-calibration бенчмарки, 09 §12) / R8 (TUF-экосистема динамична, 10 §12) / U11 (вариативность 1С-конфигураций сверх выборки, 11 §9) / R9 (созревание Dartastic/Workiva, 12 §8) / U12 (пороги КYC-сплита, тарифы эквайринга — дрейфуют, 13 §9) | 02 §10; 07 §13; провенансы 08–13 | не блокируют IT-*; перепроверить при первом использовании факта |

Правило: новый `[UNVERIFIED]` в любом доке программы обязан получать строку здесь (держатель +
механизм закрытия); GATE-2 сверяет реестр перед вердиктом READY.

---

## 13. Провенанс v3

| Блок v3 | Основа |
|:---|:---|
| D24–D25, эпик TAX, §11.2–11.3 | `01_Data_Model_and_Tax_Engine.md` §3, §9–11; `research/R1_tax_model_rf.md` (инвентаризация НК); `research/R2_temporal_db_patterns.md` (выбор паттерна); `research/V1_tax_verification.md` |
| D26–D27, Этап X, §10 | `01_…` §4; `research/R5_law_monitoring.md` (источники, пайплайн, TUF, ToS, рынок) |
| D28–D29, §5, M3.9–M3.10 | `01_…` §7; `research/R6_flutter_extensibility.md` §3, §6–7; `research/R4_1c_analysis.md` §1 (файловый режим 1С) |
| D30 (иерархия SDK) | `research/V3_completeness_gaps.md` C-1..C-4; ADR-022-черновик `01_…` §11 |
| D31–D33 | `01_…` §5, §10.3–10.4, ADR-017/020/023; `research/R3_erp_data_models.md` (анти-паттерны Odoo/ERPNext) |
| §7 (домены AiFina) | `research/R7_vault_canon_gaps.md` (e); `research/V3_completeness_gaps.md` §3 (B-1..B-10) |
| §8 статус-борды | v1 §7 + v2 §13 (перенос) + V3 §10 (новые эпики) |
| §12 риски | v1 §10 + V3 §9 (R-9..R-13 источника) |
| D41-финал, D43, ADR-053..057, SP-14/15 | `05_Design_System.md` (Фаза 05); `research/U6_flutter_ui_kit.md` (adversarial-верифицирован 2026-07-07) |
| D44–D48, ADR-058..062, SP-16, ретро-дельты Δ01..Δ06 | `07_Internationalization.md` (Фаза 07); `research/U8_multi_country_i18n.md` (3 RAG-прохода Perplexity 2026-07-07); GATE-аудит 2026-07-07 (4 независимых прохода, 16 находок) |
| D49–D53, ADR-063..067, SP-17/18, INV-SEM-1..6, ретро-дельты Δ01-8/Δ02-6 | `08_Reporting_Semantic_Layer.md` (Фаза 08); `research/U9_semantic_layers.md` (5 запросов Perplexity LIVE 2026-07-07 — LookML/Cube/Malloy/dbt-metrics + BI-в-ERP + MCP-metric-store + adversarial failure-modes пасс); anchor-факты 01 §6.2/§2.4, 02 §2.4.5, 04 §7, 05 §2.2/§4.4, 07 §2.1/§3; `research/U3_owner_first_ux.md` |
| D54–D59, ADR-068..073, SP-19/20, INV-ASSIST-1..7, ретро-дельты Δ01-9/Δ02-7 | `09_AI_Orchestration_UX.md` (Фаза 09); `research/U10_agentic_ux.md` (5 запросов Perplexity LIVE 2026-07-08 — confirmation/explainability/orchestration/trust-calibration + adversarial failure-modes пасс: hallucinated numbers / prompt-injection / agent-inheritance / silent-calc); anchor-факты 04 §7/§2.3, 06 §4.2/§6.3, 08 §4, 01 §3.7, 05 §4.1, 07 §4; `research/U3_owner_first_ux.md` |
| D60–D67, ADR-016(формализован)/ADR-074..078, SP-21/22/23, INV-REGC-1..9, Δ01-10/Δ02-8 | `10_Regulatory_Cloud.md` (Фаза 10); `research/R5_law_monitoring.md` (V1-верифицирован 2026-07-07) + `research/R8_regcloud_2026.md` (3 запроса Perplexity LIVE 2026-07-08 — TUF-for-data / schema-constrained-legal-extraction / HITL-review-UI + adversarial-пасс); anchor-факты — 01 §4/§3.8, 02 §пакеты/§3.1, 07 §2.3/§2.4/§8, 08 §6.1, 00 §8/§10/§11.4/§11.6/§12. Несущее: нет Dart-native TUF (R8) → ручная клиентская верификация |
| D68–D74, ADR-079..083, SP-24/25/26, INV-MIG-1..7, ретро-дельты Δ01-11/Δ02-9 | `11_Onboarding_1C_Migration.md` (Фаза 11); `research/R4_1c_analysis.md` (deploy-режимы/метаданные/боли 1С — V-верифицирован 2026-07-07) + `research/U11_1c_migration.md` (6 запросов Perplexity LIVE 2026-07-08 — форматы обмена КД3/EnterpriseData/ОСВ / практика миграции ИЗ 1С / XDTO-структура / onboarding-UX + adversarial failure-modes: кодировка/GUID/дубли/ОСВ/счёт 000); anchor-факты — 01 §2.4/§2.5/§2.7/§9.1, 02 §2.4, 04 §7/§6/§2, 07 §2.1/§5, 08 §4, 09 §3/§4, 00 §5/§7/§8. Несущее: GUID 1С ≠ бизнес-ключ → external id + дедуп по ИНН/КПП; входящие остатки через suspense (аналог 1С-000) |
| D75–D81, ADR-084..090, SP-27/28/29, INV-OBS-1..7, ретро-дельты Δ01-12/Δ02-10 | `12_Observability_SLO.md` (Фаза 12); `research/R9_observability_2026.md` (2 запроса Perplexity LIVE 2026-07-08 — состояние OpenTelemetry Dart 2026 [офиц. SDK нет; Dartastic-донат/Workiva] + offline-first-телеметрия-паттерны [collect/local-store/export, ring-buffer, store-and-forward, support bundle, 2-проходная санитизация, opt-in] + adversarial-пасс: OTel-lock-in / audit∪telemetry-слияние / 1-проходная санитизация / telemetry-on-by-default); anchor-факты — `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/legacy/axioma-plan-v2.md` §4.2 (H7/H8, список сигналов), 03 §7.1 (command-bus single write-path, `sys_audit_record`), 06 §6.5/§3.3 (`authz_read_audit`, obligation `auditRead`), 04 §2.1/§2.3 (`ShellRuntimeState`, capability-banner), 01 §9.1 (I2), 09 §8/§10 (`ai_action_trace`, untrusted-boundary, SP-19), 10 §8/X8 (staleness, source-monitoring), 00 §5 (три контура)/§8 (SP-11/SP-13). Несущее: официального Dart OTel SDK нет → `ObservabilitySink`-абстракция, OTLP-target без жёсткой зависимости |
| D82–D89, ADR-018(формализован)/ADR-035(финал)/ADR-091..096, SP-30/31/32, INV-BILL-1..7, ретро-дельты Δ01-13/Δ02-11 | `13_Licensing_Billing.md` (Фаза 13); `research/U12_licensing_billing.md` (6 запросов Perplexity LIVE 2026-07-08 — offline-licensing/anti-tamper + Dart-crypto-feasibility [`package:cryptography` Ed25519 pure-Dart + Keygen Dart-reference] + ЮKassa Сплитование/Т-Банк split-acquiring + РФ SaaS-биллинг [CloudPayments иностранные карты] + 1С:ИТС-модель + Syncfusion-прайс; adversarial-пасс: anti-tamper-обходы [binary-patch/stubbed-crypto/replay/clock-rollback] / KYC-нагрузка multi-merchant-сплита / лапс-этика); anchor-факты — 00 §5/§11.4-B/§12.2/§12.3, 03 §6.6/§7.2/§7.5, 04 §2.1/§2.3/§5.4, 05 §2.3/§13.3, 10 §8, 01 §4.4/§9.1 (I2), 06, ADR-030/010/045/023. Несущее: три денежные плоскости независимы (калька 1С:ИТС); offline-lease pure-Dart реализуем; RegHub=MoR+agent-payout; 16=16 |
| Регуляторные факты | верифицированы `V1_tax_verification.md` / `V2_tech_verification.md` (2026-07-07); значения ставок в тексте — иллюстративные, канонический источник — контент-пакеты |

---

*v3 создан 2026-07-07. v1/v2 заморожены как исторические слои. Следующее углубление —
документы-контракты IT-7 (список v2 §15 + Temporal Repository Contract, Retroactive Change
Playbook, Mode Migration Contract, RegContent Ops Design).*
