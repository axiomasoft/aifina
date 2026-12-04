# S05. Архитектура доказательной надёжности: Формальные инварианты, Эталонные налоговые векторы, `Upstream PRs` и Anti-Decay CI

> **Статус:** `Frozen Specification (Session 2 — Wave 3, Axis S05)`
> **Мастер-реестр решений:** [DECISIONS.md](../DECISIONS.md) · Профильные кластеры: [01 Стек, Rust и `ADR-008`](../decisions/01-platform-stack-rust-and-3-contours.md), [02 Тенантность, ПДн и `RuntimeAuthority`](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [03 Главная книга и ПБУ 18/02](../decisions/03-metadata-ledger-and-zero-reposting.md), [04 Налоги РФ 2026+ и `.atcp` v2](../decisions/04-tax-fsbu-regcloud-and-ens.md), [05 ЮЗЭДО, 402-ФЗ и Банки](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [06 Склад `FIFO` и Селлеры](../decisions/06-trade-inventory-and-marketplace-sellers.md), [07 ЗУП, НДФЛ и Взносы](../decisions/07-payroll-hr-zup-and-ndfl.md), [08 СКД 2.0, `AxDataGrid` и Миграция 1С](../decisions/08-skd2-ux-and-1c-migration.md), [09 `Studio`, SDK 2.0 и `AgenTools` L3](../decisions/09-studio-sdk-agentools-and-ai.md), [10 Швы, `RegHub` и Верификация `ADR-071..075`](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Смежные сквозные оси:** [S01 Схема БД, Паритет и RLS](./S01-database-schema-parity-and-rls-matrix.md) · [S02 Сквозные учётные и экосистемные потоки](./S02-e2e-accounting-tax-and-ecosystem-flows.md) · [S03 Контракты REST, Wire, MCP, `.atcp` и `FinBridge`](./S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) · [S04 Права, Персоны, `SoD` и 3 плоскости `.axlic`](./S04-access-personas-sod-and-3plane-licensing.md).

---

## 1. Навигационная карта оси `S05` (`safety/01 .. 04`)

Ось `S05` переводит все бухгалтерские, налоговые, криптографические и архитектурные решения `AiFina 2.0` в механически проверяемые предикаты и блокирующие гейты CI, исключающие деградацию кодовой базы при параллельной разработке роем ИИ-агентов:

| Модуль спецификации | Ведущие ADR | Инженерная зона ответственности (краткое оглавление) |
|---|---|---|
| **[01-formal-accounting-and-tax-invariants.md](./safety/01-formal-accounting-and-tax-invariants.md)** | `ADR-071`, `ADR-072`, `ADR-018..026`, `ADR-041..066` | Формальная аксиоматика и SQL/Dart предикаты: баланс `I1a + I1b` (`000.OB`), WORM `I2`, 4-колонный потолок сторно `I3` `(amount_minor, base_amount_minor, nu_amount_minor, qty_micro)`, мост `INV-FIN-03` (9 кодов), `INV-CLOSE-IDEMP`, нетавтологический 3-канальный ПБУ 18/02 № 121н (`tax_diff_code` + `tax_deferred_item_snap`), клиринг `INV-SETTLE-ZERO`, склад `ZQC-01` + `DAG-02`, решётка КУДиР `USN-MON-04`, селлеры `MKT-TAX-03`/`IDEMP-08`, миграция `INV-MIG-3`, аналитика `INV-SEM-1..2` (`SCP k >= 3`), `INV-PII-ZERO-LEDGER`, `INV-ASSIST-1..7`, `INV-BILL-1..7`, `INV-AUTH-FENCE-BEFORE-EFFECT`; `kiri_check` + `VOPR` (`10 000` трасс) и **14 ловушек `SQLite 3 === PG 19` (`T01..T14`)**. |
| **[02-statutory-golden-vectors-and-xsd-ks-harness.md](./safety/02-statutory-golden-vectors-and-xsd-ks-harness.md)** | `ADR-073`, `ADR-025..030`, `ADR-045..051`, `ADR-068` | Неизменяемый `read-only` корпус `tools/statutory_harness/vectors/` (`324` вектора карточки `P4.5`, вырастающий из `13` налогово-бухгалтерских + `10` протокольных seed-векторов в `plan/examples/golden-vectors/`), битемпоральный барьер провенанса `act.date <= pack.publishedAt`, **12 семейств** (НДС `22%` + стр. `5б`, УСН `20M` по `425-ФЗ`/`176-ФЗ` в 2026 г. и `228-ФЗ` на 2027–2029 гг., ОСНО `25%` + ПБУ 18/02, валюта 363-ФЗ, ФСБУ 25 `36 мес.`, НДФЛ 5 ступеней + федеральный каталог РК/СН Мурманск `51` в `ru-federal-2026.atcp`, МСП взносы, ПП № 540 + ФССП, эквайринг `57.03`, селлеры, ПБУ 2/2008 + ВГО, `RFC 8785 JCS` + `Billium`), XSD в `crates/aifina-xml-xsd` (`0x0201`) + `KsRuleAst` в Dart. |
| **[03-upstream-packages-pr-blueprint.md](./safety/03-upstream-packages-pr-blueprint.md)** | `ADR-008`, `ADR-003..004`, `ADR-054`, `ADR-058..063`, `ADR-070` | Закон `Zero-Workaround` (**`0` строк `'aifina'`** в `erp-sdk` и `packages/*`!) и пофайловый чертёж `Phase 00` (`P0.1..P0.7`): `Rfc8785Jcs` + `CanonicalJsonUtf8V1` + `TufVerifierPort` + `.axlic` (`envelopeSeq`); `postgres: ^3.5.19+` в 3 `pubspec.yaml`, парный RLS, `WorkPersistence.lockOrderedKeys()`, `CstSchemaModule`, `RuntimeAuthority`; `fin_journal_line` (`0 pr/vr`, `dimension_set_id`, `qty_micro`, `tax_diff_code`), `SettlementAllocationEngine`, `FxRevaluation`, ацикличный `.atcp` v2 (`KsRuleAst`); 17-й пакет `axioma_agentools`, `AxDataGrid`, `KillSwitchSnapshot`, `Billium` (`economicContentSha256`, `'2027-01'`) и `Tariffler` (`SignedSnapshotExporter` с `policy_epoch`). |
| **[04-anti-decay-ci-17-lints-canary-and-chaos-suite.md](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md)** | `ADR-074`, `ADR-075`, `ADR-010`, `ADR-015`, `ADR-070` | Реестр **17 AST-правил `tools/axioma_lints`** (`10` платформенных + `7` продуктовых), негативный **`Canary Gate < 10 с`** на 17 фикстурах (`Premortem К1`), анти-театральность (`0 skipped`, Mutation `>= 90%`, `H10 >= 90%`), мутационный `rls_ci_diff` (`M01..M12`), 15 хаос-сценариев `F01..F15`, AST-слайсер контекста `tools/ctx/` (`L0–L3`), `:ro` `bwrap` ревью и единый гейт `tools/bin/aifina-gate.sh`. |

---

## 2. Шестиуровневая пирамида доказательной верификации `AiFina 2.0`

```mermaid
flowchart TB
    L0["Уровень 0 (Phase 00): Zero-Workaround Upstream Gate (0 строк 'aifina' в SDK + 17 core packages + dart_apitool ABI)"]
    L1["Уровень 1 (< 10 с): Canary Lint Gate на 17 негативных фикстурах tools/axioma_lints + тройной бан dart2js"]
    L2["Уровень 2 (< 15 с): Замок Write Set карточки PX.Y + неизменность SHA-256 корпуса 324 векторов НК РФ/ФСБУ"]
    L3["Уровень 3 (< 90 с): Блокирующий Dual-DB Паритет SQLite 3 STRICT === PG 19 (T01..T14) + rls_ci_diff (M01..M12)"]
    L4["Уровень 4 (< 60 с): Stateful Property (kiri_check) + Statutory Golden Harness + XSD (aifina-xml-xsd 0x0201) + KsRuleAst (Dart)"]
    L5["Уровень 5 (Phase GREEN): Симуляция VOPR (10 000 трасс rebuild === online) + Chaos F01..F15 + Mutation >= 90%"]
    L6["Уровень 6 (Swarm Governance): executor != reviewer в OS :ro bwrap без .git + Adversarial Verifier + Double Review"]

    L0 --> L1 --> L2 --> L3 --> L4 --> L5 --> L6
```

---

## 3. Сводная матрица закрытия катастрофических рисков `Premortem К1..К6`

| Код риска | Сценарий деградации без защиты | Блокирующий контур в оси `S05` | Детальная спецификация |
|---|---|---|---|
| **`К1`** | Молчаливое отключение плагина `analysis_server_plugin` при патч-апгрейде Dart SDK (`0` проверенных правил при зелёном CI) | `Canary Gate` (`< 10 с`): компилирует 17 дефектных фикстур и требует биективного срабатывания всех `17/17` правил `L01..L17` | [safety/04 §1–§2](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |
| **`К2`** | Потеря копеек из-за `double`, JS `Number` (`2^53-1`) или расхождения диалектов `SQLite ↔ PG 19` | Линты `AxiomaNoDoubleMoney` + `AxiomaNoDart2JsTarget`, барьер `Rfc8785Jcs`, блокирующий dual-DB прогон всех 14 ловушек `T01..T14` без нормализации дампов | [safety/01 §1, §6](./safety/01-formal-accounting-and-tax-invariants.md), [safety/04 §1](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |
| **`К3`** | Галлюцинации устаревших ставок из весов LLM (`20%` НДС вместо `22%` 425-ФЗ, `60M` УСН вместо `20M` по `425-ФЗ`/`176-ФЗ` в 2026 г. и `228-ФЗ` на 2027–2029 гг.), ссылки на будущие законы и тавтологические тесты | Линт `AxiomaNoTaxLiterals` + барьер провенанса `act.date <= pack.publishedAt` + закрытый от записи корпус `324` эталонов `P4.5` (`vectors.lock.json`, seed `13 + 10`) + офлайн XSD в `aifina-xml-xsd` + `KsRuleAst` в Dart | [safety/02 §1–§3](./safety/02-statutory-golden-vectors-and-xsd-ks-harness.md) |
| **`К4`** | Ловушка PostgreSQL 19 RLS (`0` строк на голой `RESTRICTIVE` политике) или кросс-тенантная / `is_sensitive` утечка в CTE | Линт `AxiomaPairedRlsRequired`, генерация пары `axg_tenant AS RESTRICTIVE` + `axg_scope_* AS PERMISSIVE` в `P0.2` и убийство 12 мутантов `rls_ci_diff M01..M12` | [safety/03 §2.2](./safety/03-upstream-packages-pr-blueprint.md), [safety/04 §3](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |
| **`К5`** | Тест-театральность ИИ (`skip`, моки вместо PG 19, слабые ассерты), подглядывание ревьюера в `.git` или сговор одной модели | `Zero-Skip`, `TestResourceGuard`, Mutation `>= 90%`, кросс-провайдерный `executor != reviewer` в `:ro` `bwrap` над `git archive`, `Adversarial Verifier`, `Phase GREEN Auditor` и `Mandatory Double Review` на `P8.7` / `P12.6` | [safety/04 §2.2, §5](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |
| **`К6`** | Порча зашифрованного SQLite при размещении в облачной папке или под Litestream, а также повторная отправка платёжек после PITR-отката | Запрет Litestream поверх зашифрованного WAL (`VACUUM INTO`), нативный `StorageSafetyGate` в `aifina-ffi` до `sqlite3_open_v2` (`F07`), внешний анкер `RuntimeAuthority` (`F06`) и `SAVEPOINT` при установке `.atcp` (`F05`) | [safety/01 §4.3](./safety/01-formal-accounting-and-tax-invariants.md), [safety/02 §3](./safety/02-statutory-golden-vectors-and-xsd-ks-harness.md), [safety/04 §4](./safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) |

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
4. Расхождение баланса (`I1a`/`I1b`), невязка `rebuild_from_genesis != online_projection` в `VOPR` или выживший мутант изоляции тенантов в `rls_ci_diff M01..M12`.
5. Неуспех карточки после эскалации на `Senior Executor` со сменой ревьюера (`MAX_REVIEW_ROUNDS = 1` исчерпан дважды подряд).
