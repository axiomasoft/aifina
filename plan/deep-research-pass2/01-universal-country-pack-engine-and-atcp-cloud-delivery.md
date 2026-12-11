# Deep Research Prompt 01 (AiFina Core — Pre-PASS-2):
# Universal Country-Pack Engine & Cloud-Delivered `.atcp` Architecture (Shrinking `packs/<iso>/connector` by 80%)

> **Назначение:** Запустить в Gemini Deep Research **до начала PASS-2**, чтобы перепроектировать границу между ядром AiFina 2.0 и страновыми пакетами (`packs/ru`, `packs/ae`, будущие `packs/by`, `packs/kz`, `packs/uz`).

---

## Промпт для Gemini Deep Research

Ты — главный архитектор ERP / бухгалтерских платформ и компиляторов правил (уровня SAP Localization Framework, Odoo l10n, Avalara/Vertex Tax Engine, Stripe Tax, 1C:ERP).

### Контекст нашей системы (AiFina 2.0)
Мы строим кроссплатформенную бухгалтерскую и ERP-систему на Rust (`crates/aifina-rs`) с двумя тонкими UI-рендерерами (Native Desktop/Mobile Flutter + Web React 19) и Dual-DB хранилищем (локальный SQLite3MC 3.54+ STRICT и облачный PostgreSQL 19 с Paired FORCE RLS).
У нас уже реализован PASS-1 верхнего слоя:
- **9 Core-крейтов** (100% jurisdiction-agnostic, 0 упоминаний стран): `org`, `parties`, `ledger`, `tax`, `stock`, `assets`, `treasury`, `docs`, `analytics`.
- **5 Platform-крейтов**: `studio` (Managed Forms 2.0 YAML + Zero-DDL + Promote to Code), `licensing` (Ed25519 signed keys, Plane C verdicts, слоты `conf:*`), `partners`, `bridges` (универсальные контракты), `migration`.
- **5 отраслевых конфигураций (`configs/`)**: `trade`, `marketplaces`, `payroll`, `construction`, `holding` (100% country-neutral).
- **WASM-песочница и маркетплейс**: `aifina-wasm-host` (Wasmtime 51.0.1, WASI p2), `aifina-reghub` (4-role TUF `tough 0.24.0` + 4-barrier kill-switch), `aifina-parser-sandbox` (`bwrap` + `libxml2`).
- **Страновые пакеты (`packs/<iso>`)**:
  - `packs/ru/atcp/` + `packs/ru/release/` — декларативные JSON-политики, XSD-схемы, Typst-шаблоны, планы счетов, справочники КВО, AST контрольных соотношений (KS), golden-тесты.
  - `packs/ru/wasm/` — чистый `no_std` Rust → `.wasm` компонент (расчёт НДС, ОСНО, УСН, АУСН, ПСН, зарплата/НДФЛ/РСВ/ЕФС-1, seller_tax, БФО).
  - `packs/ru/connector/` — **главная проблема**: сейчас это ~50 Rust-модулей, вкомпилированных статически в бинарник `aifina-server` / `aifina-client-bridge`! В нём смешаны: (а) склейка проводок и маппинг счетов (~65% кода), (б) адаптеры внешних госсервисов и ЭДО (Диадок, СБИС, ФНС ТКС, СЭДО, КриптоПро УКЭП, банки — ~20%), (в) универсальная оркестрация (`law_watch`, `archive`, `submission_orchestrator`, `release_candidate` — ~15%).

### Бизнес-задача
Мы хотим масштабироваться на другие страны (Беларусь `BY`, Казахстан `KZ`, ОАЭ `AE`, Узбекистан `UZ` и др.) и **ежедневно доставлять обновления законодательства из облака (RegCloud)** всем клиентам с активной лицензией (включая офлайн-десктоп, когда он выходит в сеть).
Если под каждую страну писать по 50 Rust-модулей и пересобирать/переустанавливать бинарник клиента — это архитектурный тупик.

### Что нужно глубоко исследовать и спроектировать
1. **Трёхслойная декомпозиция страновой локализации (Data → WASM → Transport Plugin):**
   - Какие из ~65% «проводкового» кода в `packs/ru/connector` можно заменить **единым универсальным декларативным движком** в ядре (например: декларативные `PostingRule` / `AccountMapping` / `DocumentWorkflow` таблицы + CEL/KS-выражения + Typst-шаблоны + XSD), чтобы 80–90% страновой логики (план счетов, ставки, пороги, проводки, печатные формы, контрольные соотношения, XML-декларации) приходило в виде **подписанного `.atcp` пакета данных из облака** без единой строчки Rust-кода?
   - Где проходит **точная инженерная граница**, за которой декларативный DSL начинает усложняться сильнее, чем код, и где действительно нужен `no_std` WASM-модуль внутри `.atcp`?
   - Как вынести внешние транспортные адаптеры (ЭДО, ФНС, банки, электронные подписи/СКЗИ) из статического `packs/<iso>/connector` в **динамически загружаемые подписанные плагины** (WASI-HTTP / out-of-process `bwrap` workers через наш `aifina-reghub`), не нарушая безопасность (криптопровайдеры типа КриптоПро на ОС клиента, GOST TLS)?

2. **Версионирование и историческая воспроизводимость (Time-Travel Pack Pinning):**
   - Если 1 января 2027 года из облака прилетел новый `.atcp` пакет с новыми ставками/формами, как гарантировать, что перепроведение документа за 2026 год или сдача уточнённой декларации за Q3 2026 **детерминированно** исполнится на правилах и WASM-версии 2026 года (immutable `pack_sha256` pinning per fiscal period / document)?
   - Как организовать хранение и кеширование нескольких версий `.atcp` на диске клиента (дедупликация, размер, offline-fallback)?

3. **Конкретный план рефакторинга `packs/ru` перед PASS-2:**
   - Разбери категории модулей (`catering`, `construction`, `holding`, `marketplaces`, `procurement`, `payroll_*`, `vat`, `bfo`, `eaeu`, `edo_*`, `tks`, `law_watch`) и предложи конкретную матрицу: что уходит в **Core Universal Engine**, что становится **Declarative `.atcp` JSON/YAML/Typst/XSD**, что остаётся в **`.atcp` WASM**, а что — **Transport Plugin**.
   - Как сделать так, чтобы добавление новой страны (например, **Беларусь `BY`** или **Казахстан `KZ`**) требовало **0 изменений в `crates/aifina-rs`** и собиралось как чисто внешний `.atcp` артефакт?

4. **Мировые практики и антипаттерны:**
   - Сравни подходы SAP, Odoo, 1C, Avalara, OpenFisca, Catala (DSL для налогового права). Какие ошибки допускают при попытке «вынести всё в конфиги» и как их избежать (тестируемость golden-векторами, строгая типизация денег `i64` без float, явный `RoundingMode`, производительность)?

Выдай структурированный архитектурный документ с диаграммами (Mermaid), конкретными контрактами `.atcp` v2, матрицей миграции модулей и оценкой снижения объёма Rust-кода на страну.
