# S05. Архитектура доказательной надёжности: Формальные инварианты, Эталонные налоговые векторы, `Upstream PRs` и Anti-Decay CI

> **Статус:** `Wave 3 — Canonical Specification Locked (Axis S05, Synchronized with 0001..0004.sql, schemas/*.json & OPUS-Z1..Z8)`
> **Мастер-реестр решений:** [DECISIONS.md](../DECISIONS.md) · Профильные кластеры: [01 Стек, Rust и `ADR-008`](../decisions/01-platform-stack-rust-and-3-contours.md), [02 Тенантность, ПДн и `RuntimeAuthority`](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [03 Главная книга и ПБУ 18/02](../decisions/03-metadata-ledger-and-zero-reposting.md), [04 Налоги РФ 2026+ и `.atcp` v2](../decisions/04-tax-fsbu-regcloud-and-ens.md), [05 ЮЗЭДО, 402-ФЗ и Банки](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [06 Склад `FIFO` и Селлеры](../decisions/06-trade-inventory-and-marketplace-sellers.md), [07 ЗУП, НДФЛ и Взносы](../decisions/07-payroll-hr-zup-and-ndfl.md), [08 СКД 2.0, `AxDataGrid` и Миграция 1С](../decisions/08-skd2-ux-and-1c-migration.md), [09 `Studio`, SDK 2.0 и `AgenTools` L3](../decisions/09-studio-sdk-agentools-and-ai.md), [10 Швы, `RegHub` и Верификация `ADR-071..075`](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Смежные сквозные оси:** [S01 Схема БД, Паритет и RLS](./S01-database-schema-parity-and-rls-matrix.md) · [S02 Сквозные учётные и экосистемные потоки](./S02-e2e-accounting-tax-and-ecosystem-flows.md) · [S03 Контракты REST, Wire, MCP, `.atcp` и `FinBridge`](./S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) · [S04 Права, Персоны, `SoD` и 3 плоскости `.axlic`](./S04-access-personas-sod-and-3plane-licensing.md).

---

## 1. Навигационная карта оси `S05` (`safety/01 .. 04`)

Ось `S05` переводит все бухгалтерские, налоговые, криптографические и архитектурные решения `AiFina 2.0` в механически проверяемые предикаты и блокирующие гейты CI, исключающие деградацию кодовой базы при параллельной разработке роем ИИ-агентов:

| Модуль спецификации | Ведущие ADR | Инженерная зона ответственности (краткое оглавление) |
|---|---|---|
| **[01-formal-accounting-and-tax-invariants.md](./safety/01-formal-accounting-and-tax-invariants.md)** | `ADR-071`, `ADR-072`, `ADR-018..026`, `ADR-041..066` | Формальная аксиоматика и SQL/Dart предикаты: евклидов `MoneyAllocation` (`halfAwayFromZero`) + закон кумулятивной цели **`CumulativeTargetPoster<K>`**; видимостно-независимый баланс `I1a + I1b` под **`axioma_ledger_guard`** + пары `fin_journal_corr_pair`; `WORM + BEFORE TRUNCATE` и замки `fin_period_lock`/`tax_period_lock` под `FOR SHARE` (`I2`); `O(1)` потолок сторно **`fin_storno_ceiling`** (`storno_scope = 'full' \| 'partial'`, `I3`); мост `INV-FIN-03` (10 кодов вкл. `PRIOR_PERIOD_RESTATEMENT_84`); 3-канальный ПБУ 18/02 № 121н (**`balance_nature`** на `96.01`/`76.07`, агрегированный LR, допуск **`<= ceil(k / 2)`**) + 5% барьер НДС `tax_vat_170_proportion_snap`; 4-компонентный N-арный клиринг `INV-SETTLE-ZERO`; склад `ZQC-01` + `inv_short_position_cover` (`41.01` vs `45.01`); событийная решётка КУДиР `USN-MON-04` (`vat_cap_minor`); ПБУ 2/2008 п. 22 убыток + ВГО NRV cap + MoR; `rpt_rollup_watermark` (`pg_snapshot_xmin`), `SCP (k >= 3 & share <= 50%)`, 6-табличный `pii_vault_*`, `INV-ASSIST-1..7` (`pivot_step_idx`, `lease_token`), `INV-BILL-1..7` (`paid_through_period` / `LEGACY_STATUTORY_COMPLETION`), `kiri_check` + `VOPR` и **14 ловушек `SQLite 3 === PG 19` (`T01..T14`)**. |
| **[02-statutory-golden-vectors-and-xsd-ks-harness.md](./safety/02-statutory-golden-vectors-and-xsd-ks-harness.md)** | `ADR-073`, `ADR-025..030`, `ADR-045..051`, `ADR-068` | Неизменяемый `read-only` корпус `tools/statutory_harness/vectors/` (`324` вектора карточки `P4.5` из `13 + 10` seed-векторов), барьер `act.date <= pack.publishedAt`, **12 семейств** (вкл. обязательство `PROVISION_96` -> ОНА `09`, 300 ОС LR ПБУ 18/02, ретро-скидки/возвраты/`LOT_VAT_REGIME_CUT` УСН, буфер ЕНС `68.90.P` + транши пеней ст. 75 НК, п. 21 ФСБУ 25, транши взносов МСП по месяцам начисления, п. 22 ПБУ 2/2008 и 10k заказов MoR), многофайловая топология **`files[]`** НДС `5.12` (с резолюцией книг из `base_snapshot_id` при `ПризнСвед = '1'`) в `crates/aifina-xml-xsd` (`0x0201`) + расширенный тотальный **`KsRuleAst`** (`for_each_row`, `for_each_group`, `peer_cell`, `period_shift`, `period_map` и закон единого копеечного масштаба). |
| **[03-upstream-packages-pr-blueprint.md](./safety/03-upstream-packages-pr-blueprint.md)** | `ADR-008`, `ADR-003..004`, `ADR-054`, `ADR-058..063`, `ADR-070` | Закон `Zero-Workaround` (**`0` строк `'aifina'`** в `erp-sdk` и `packages/*`!) и чертёж `Phase 00` (`P0.1..P0.7`): евклидов `MoneyAllocation` + `.axlic` (`paidThroughPeriod`); роль **`axioma_ledger_guard`** (`FOR ALL`) + 8-параметровый парный RLS + Single-Source кодогенерация `_TemporalDialect` (`superseded_at` + сентинел-свободный GiST) + `tools/schema_export` + 1-RTT пролог с общим замком тенанта и 3 барьерами `sqlite3mc` (`pragma_foreign_keys`); **`CumulativeTargetPoster`**, `fin_journal_corr_pair`, `fin_storno_ceiling`, N-арный `fin_settlement_batch/leg`, `.atcp v2` `files[]`/`KsRuleAst`; 17-й пакет `axioma_agentools` (`lease_token`, `pivot_step_idx`, токен-граничный `ForbiddenContextArgumentGuard`, `x-provenance`), `plg_module_epoch`; нормализованный `economicContentSha256` в `Billium`; `paid_through_period` в `Tariffler` и `423 Locked` на `commitNewVersion`/`RestoreFileRevision` + проверка владельца `Claim-Check` в `Vaulter`. |
| **[04-anti-decay-ci-17-lints-canary-and-chaos-suite.md](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md)** | `ADR-074`, `ADR-075`, `ADR-010`, `ADR-015`, `ADR-070` | Реестр **17 AST-правил `tools/axioma_lints`** (вкл. бан `divRounded` в цикле без `MoneyAllocation` в `L02` и токен-граничный гард MCP в `L13`), негативный **`Canary Gate < 10 с`** (`Premortem К1`), гейт паритета и идемпотентности `schema_export`, валидация JSON Schema 2020-12, мутационный **`rls_ci_diff` (`M01..M14`**, вкл. **`M13` `FOR SHARE` fail-open** на `axioma_ledger_guard` и **`M14` `is_sensitive` write-probe / оракул сторно ULID**), 15 хаос-сценариев `F01..F15`, AST-слайсер `tools/ctx/` (`L0–L3`), `:ro` `bwrap` ревью и единый гейт `tools/bin/aifina-gate.sh` с 3-веточной `assert_no_matches`. |

---

## 2. Семиуровневая пирамида доказательной верификации `AiFina 2.0`

```mermaid
flowchart TB
    L0["Уровень 0 (Phase 00): Zero-Workaround Upstream Gate (3-branch assert_no_matches 'aifina' + 17 core pkg + dart_apitool ABI)"]
    L1["Уровень 1 (< 10 с): Canary Lint Gate на 17 негативных фикстурах tools/axioma_lints + тройной бан dart2js"]
    L2["Уровень 2 (< 20 с): Замок Write Set + Single-Source DDL Parity/Idempotency (schema_export) + JSON Schemas 2020-12"]
    L3["Уровень 3 (< 90 с): Блокирующий Dual-DB Паритет SQLite 3 STRICT (3 PRAGMA) === PG 19 (T01..T14) + rls_ci_diff (M01..M14)"]
    L4["Уровень 4 (< 60 с): Stateful Property (kiri_check) + Statutory Golden Harness + XSD files[] (0x0201) + KsRuleAst (Dart)"]
    L5["Уровень 5 (Phase GREEN): Симуляция VOPR (10 000 трасс rebuild === online) + Chaos F01..F15 + Mutation >= 90%"]
    L6["Уровень 6 (Swarm Governance): executor != reviewer в OS :ro bwrap без .git + Adversarial Verifier + Double Review"]

    L0 --> L1 --> L2 --> L3 --> L4 --> L5 --> L6
```

---

## 3. Сводная матрица закрытия катастрофических рисков `Premortem К1..К6`

| Код риска | Сценарий деградации без защиты | Блокирующий контур в оси `S05` | Детальная спецификация |
|---|---|---|---|
| **`К1`** | Молчаливое отключение плагина `analysis_server_plugin` при патч-апгрейде Dart SDK (`0` проверенных правил при зелёном CI) | `Canary Gate` (`< 10 с`): компилирует 17 дефектных фикстур и требует биективного срабатывания всех `17/17` правил `L01..L17` | [safety/04 §1–§2](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |
| **`К2`** | Потеря копеек из-за `double`, JS `Number` (`2^53-1`), поштучного округления в цикле или расхождения диалектов `SQLite ↔ PG 19` | Линты `AxiomaNoDoubleMoney`, `AxiomaExplicitRoundingMode` (`MoneyAllocation` + `CumulativeTargetPoster`) и `AxiomaNoDart2JsTarget`, барьер `Rfc8785Jcs`, гейт `schema_export` и прогон всех 14 ловушек `T01..T14` | [safety/01 §1, §6](./safety/01-formal-accounting-and-tax-invariants.md), [safety/04 §1–§2](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |
| **`К3`** | Галлюцинации устаревших ставок из весов LLM, инверсия знака ОНА/ОНО на обязательствах `96.01`, ошибка масштаба `руб. vs коп.` в КС и тавтологические тесты | Линт `AxiomaNoTaxLiterals` + барьер провенанса `act.date <= pack.publishedAt` + закрытый корпус `324` эталонов `P4.5` (`vectors.lock.json`) + многофайловый XSD `files[]` в `aifina-xml-xsd` + копеечно-нормализованный `KsRuleAst` в Dart | [safety/01 §2](./safety/01-formal-accounting-and-tax-invariants.md), [safety/02 §1–§3](./safety/02-statutory-golden-vectors-and-xsd-ks-harness.md) |
| **`К4`** | Ловушки PostgreSQL 19 RLS: `0` строк на голой `RESTRICTIVE`, **fail-open `SELECT ... FOR SHARE` при `FOR SELECT` на `axioma_ledger_guard`** или слепая запись `is_sensitive` | Линт `AxiomaPairedRlsRequired`, 8-параметровый `install_paired_force_rls` + парный `axg_guard_scope FOR ALL` в `P0.2` и убийство всех **14 мутантов `rls_ci_diff M01..M14`** | [safety/03 §2.2](./safety/03-upstream-packages-pr-blueprint.md), [safety/04 §3](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |
| **`К5`** | Тест-театральность ИИ (`skip`, моки вместо PG 19, слабые ассерты), подглядывание ревьюера в `.git` или сговор одной модели | `Zero-Skip`, `TestResourceGuard`, Mutation `>= 90%`, кросс-провайдерный `executor != reviewer` в `:ro` `bwrap` над `git archive`, `Adversarial Verifier`, `Phase GREEN Auditor` и `Mandatory Double Review` на `P8.7` / `P12.6` | [safety/04 §2.2, §5](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |
| **`К6`** | Порча зашифрованного SQLite на сетевой/облачной ФС, отключённые FK в SQLite или повторная отправка платёжек/номеров УПД после PITR-отката | Нативный `StorageSafetyGate` до `sqlite3_open_v2` (`F07`), 3-й барьер `pragma_foreign_keys == 1` (`T01`), внешний анкер `RuntimeAuthority` с `effect_lease_epoch` и `high_water_doc_number_jcs` (`F06`) и `SAVEPOINT` при установке `.atcp` (`F05`) | [safety/01 §4.3, §6](./safety/01-formal-accounting-and-tax-invariants.md), [safety/04 §4](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |

---

## 4. Канонический контракт механической карточки `PX.Y` и 5 стоп-триггеров роя (`ADR-075`)

Каждая карточка кодовой волны (`Phase 00 .. Phase 12`) обязана содержать ровно **6 унифицированных секций**:
1. **`§1 Minimal Starting Reads`:** срез `tools/ctx/` (`L0–L2`, `5–12 КБ` от `context-scout`) + точные ссылки на целевые секции `S01..S05` и профильный кластер `decisions/0X-*.md` (без загрузки посторонних документов).
2. **`§2 Exact Locked Write Set`:** три непересекающихся списка путей `[Create]`, `[Modify]` и `[DO NOT TOUCH]` (включая безусловный запрет модификации `tools/statutory_harness/vectors/**`, `tools/axioma_lints/**` и чужих модулей).
3. **`§3 Step-by-Step Mechanical Instructions`:** однозначные сигнатуры классов, таблиц, SQL-триггеров и граничных условий без открытых архитектурных развилок.
4. **`§4 Mandatory Property, Parity, Statutory & Negative Tests`:** перечень обязательных property-генераторов `kiri_check`, dual-DB тестов (`@Tags(['sqlite', 'pg'])`), векторов `Statutory Golden Harness` и негативных кейсов отказа.
5. **`§5 Child-Process Acceptance Gate`:** вызов `tools/bin/aifina-gate.sh fast <card_manifest>` (`< 4 мин`), исполняемый оркестратором в отдельном процессе на неизменяемом `CANDIDATE_SHA`.
6. **`§6 Binary P0/P1 Independent Reviewer Checklist`:** проверяемый список инвариантов для кросс-провайдерного ревьюера в `:ro` `bwrap` (плюс `Phase GREEN Auditor` в конце каждой фазы и параллельный **`Mandatory Double Review`** `Neon-XHigh + Astra-XHigh` на рубежных гейтах **`P8.7` (`M1 Core`)**, **`P12.6` (`Full Platform GA`)** и любых внеплановых `statutory_corpus_update` после `P4.5`).

**Пять безусловных `Hard Stop` триггеров мгновенной остановки роя с эскалацией владельцу:**
1. Отказ негативного `Canary Gate` (`< 17` сработавших правил `tools/axioma_lints`) или попытка добавить `// ignore:` / ослабить правило анализатора в продуктовой карточке.
2. Попытка модифицировать заблокированный корпус `tools/statutory_harness/vectors/**` или `vectors.lock.json` вне специализированной методологической карточки.
3. Появление строки `'aifina'` внутри `packages/erp-sdk` или разделяемых пакетов `packages/*` (`ADR-008`).
4. Расхождение баланса (`I1a`/`I1b`), дрейф `schema_export`, невязка `rebuild_from_genesis != online_projection` в `VOPR` или выживший мутант изоляции тенантов в `rls_ci_diff M01..M14`.
5. Неуспех карточки после эскалации на `Senior Executor` со сменой ревьюера (`MAX_REVIEW_ROUNDS = 1` исчерпан дважды подряд).
