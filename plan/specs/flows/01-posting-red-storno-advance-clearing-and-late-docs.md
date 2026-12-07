# Поток 01: Синхронное проведение в 3 книги, Красное сторно, Клиринг авансов, Опоздавшая первичка и `MonthCloseDAG` (`E2E-01 .. E2E-06`)

> **Статус:** `Wave 3 Normative E2E Specification (Axis S02 / Flow 01)`
> **Корневой хаб оси:** [S02-e2e-accounting-tax-and-ecosystem-flows.md](../S02-e2e-accounting-tax-and-ecosystem-flows.md)
> **Архитектура AiFina 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../../00-ARCHITECTURE-OVERRIDE.md), [v2/01 Rust ERP SDK & Pins](../v2/01-rust-erp-sdk-structure-naming-and-pins.md), [v2/02 Universal Tax Engine](../v2/02-universal-tax-engine-and-packs.md), [v2/03 Studio & 3-Level SDK](../v2/03-studio-managed-forms-and-3level-sdk.md).
> **Нормативная база ADR:** [DECISIONS.md](../../DECISIONS.md), [01-platform-stack-rust-and-3-contours.md](../../decisions/01-platform-stack-rust-and-3-contours.md) (`ADR-001..004`), [03-metadata-ledger-and-zero-reposting.md](../../decisions/03-metadata-ledger-and-zero-reposting.md) (`ADR-017..024`), [04-tax-fsbu-regcloud-and-ens.md](../../decisions/04-tax-fsbu-regcloud-and-ens.md) (`ADR-025`, `ADR-027`, `ADR-028`), [06-trade-inventory-and-marketplace-sellers.md](../../decisions/06-trade-inventory-and-marketplace-sellers.md) (`ADR-041`, `ADR-042`).
> **Инварианты:** `I1a`, `I1b`, `I3`, `INV-FIN-03`, `ZQC-01`, `CLOSE-11`, `aifina-ci L01 (NoFloatMoney)`, `L02 (ExplicitRoundingMode)`, `L04 (NoTemporalUpdate)`.

Все денежные суммы в спецификации выражены в знаковых целых копейках `i64` (`amount_minor`, `base_amount_minor`, `nu_amount_minor`; на внешних JSON/JCS/FRB швах строго `{"currency":"RUB","minor":"1250050"}`), количества — в микро-единицах `qty_micro` (`i64`, `10^6`) для склада и `QtyScaled11` (`i128`, `10^11`) для первички, налоговые ставки — в рациональных `(rate_num, rate_den)` (`RationalRate` в `crates/aifina-rs/crates/aifina-core/src/money.rs`) с явным `RoundingMode` (без `Default`), валютные курсы — в `rate_nano` (`i64`, `10^9`). Идентификаторы всех сущностей — **Prefixed ULID** (`org_`, `pty_`, `acc_`, `jrn_`, `doc_`, `tax_`, `stk_`). Логика реализована в Unified Rust Core (`crates/aifina-rs/crates/aifina-ledger`, `crates/aifina-rs/crates/aifina-docs`, `crates/aifina-rs/crates/aifina-tax` + `packs/ru`, `crates/aifina-rs/crates/aifina-stock`, `#![forbid(unsafe_code)]`), и каждая транзакция исполняется идентично в PostgreSQL 19 (`crates/aifina-rs/crates/aifina-store-pg`: `sqlx 0.9` + `TenantTx` + `FORCE ROW LEVEL SECURITY`) и SQLite `>= 3.54` (`crates/aifina-rs/crates/aifina-store-sqlite`: `rusqlite` + `sqlite3mc 2.7.1`, `STRICT` + `WAL`).

---

## 1. `E2E-01` — Синхронное проведение первичного документа в Субкниги + 3 книги (`RSBU`, `MGMT`, `MGMT_ELIM`; НУ — оценка строки RSBU), мост `recon_bridge_code` (`INV-FIN-03`) и забалансовый контур `000.OB` (`I1a + I1b`)

### 1.1. Детерминированный конвейер транзакции `PostingPipeline` (`crates/aifina-rs/crates/aifina-docs` + `crates/aifina-rs/crates/aifina-ledger`)

1. **Патчинг черновика (`DRAFT`):** команда `PatchDocumentLinesDiffCommand` под защитой `expected_draft_revision` (OCC) выполняет точечные `INSERT`/`UPDATE`/`DELETE` строк `doc_line` при `doc_header.number IS NULL`.
2. **Вход в `Single Command Write Path` (`CommandBus` в `crates/aifina-rs/crates/aifina-ports`):** проверка `IdempotencyMiddleware` (`cmd_receipt`) и `AuthzMiddleware` (`crates/aifina-rs/crates/aifina-authz::Pdp::can()`), открытие транзакции БД через `TenantTx` с 1-RTT 8-GUC прологом `set_config('axioma.org_id', ..., true)`.
3. **Проверка многомерного замка периода и расчёт налогов:** `PeriodCloseService` (`crates/aifina-rs/crates/aifina-ledger`) и триггер БД `trg_fin_entry_period_lock_guard` (под `SELECT ... FOR SHARE` роли `axioma_ledger_guard`, `NOBYPASSRLS`) проверяют 5-мерный вектор дат шапки `fin_journal_entry` (`economic_date`, `doc_signed_on`/`edo_received_on`, `occurred_on`, `posting_period = substring(occurred_on, 1, 7)`, `tax_period_nu`, `vat_period`, `vat_sheet_kind`) одновременно по бухгалтерскому замку `fin_period_lock` (`OPEN | SOFT_CLOSED | HARD_CLOSED | BFO_APPROVED_SEALED`) и проекции `fin_tax_period_lock` (`OPEN | DECLARATION_FILED | CAMERAL_CLOSED_SEALED`, поданный `tax_period_lock.FILED_LOCKED` в v2/02: при закрытом квартале НДС запись с `vat_sheet_kind = 'main'` блокируется кодом `ERR_TAX_PERIOD_MAIN_SHEET_LOCKED`); универсальный `crates/aifina-rs/crates/aifina-tax` (`TaxEngine::quote/commit`, `0%` страновых токенов) разрешает правила из подписанного `.atcp` v2 пакета `packs/ru` и сохраняет `tax_event` / `tax_ledger_entry` с крипто-привязкой `pack_sha256` и `rule_snapshot_hash`.
4. **Чистая генерация движений, пар корреспонденций и проверка `INV-FIN-03`:** детерминированные Rust-контрибьюторы проведения (`crates/aifina-rs/crates/aifina-docs` / `crates/aifina-rs/crates/aifina-ledger`) и опциональные WASM-хуки `aifina:docs@1.0` (`crates/aifina-rs/crates/aifina-wasm-host`, `Wasmtime =51.0.1`, `0` I/O в транзакции) формируют движения субкниг, явные пары корреспонденций `fin_journal_corr_pair` (устраняющие неоднозначность `N-ко-M` проводок для шахматки `rpt_rollup_corr_month`, `OPUS-Z8-17`) и пакет проводок под общим `posting_group_id` в книги `RSBU` (с налоговой оценкой `nu_amount_minor`) и `MGMT` (по `economic_date`). Верификатор построчно проверяет в `i128` (`crates/aifina-rs/crates/aifina-core`) равенство `PnlImpact(MGMT) == PnlImpact(RSBU)` для кодов `IDENTICAL`, `VAT_EXTRACTION_BRIDGE` и `TAX_NON_DEDUCTIBLE_PERM` (а ретроспективные исправления прошлых лет по ПБУ 22/2010 через капитал `84` маркируются кодом `PRIOR_PERIOD_RESTATEMENT_84`).
5. **Бездедлоковый контроль остатков (`StripedBalanceGuard` в `crates/aifina-rs/crates/aifina-ledger/src/metadata`):** сортировка ключей `(scope_kind ASC, warehouse_id ASC, item_variant_id ASC)` и резервирование полосы `s = xxh3_64(idempotency_key:scope_kind:warehouse_id:item_variant_id) & 15` в `inv_availability_slot` (`Fast Path`, двухфазный фоллбэк `Slow Path` строго по возрастанию полос `0..15` исключает ложный дефицит, `OPUS-Z4-03`).
6. **Поздняя нумерация и запись (`LateBoundNumerator` -> `Ledger::post`):** непосредственно перед `COMMIT` атомарно выделяется номер из `doc_number_sequence`, фиксируются строки `fin_journal_entry` / `fin_journal_line` / `fin_journal_corr_pair` + `fin_entry_seal` с проверкой `I1a + I1b` (отложенный триггер `SECURITY DEFINER` под ролью `axioma_ledger_guard`, видящей все направления и чувствительные ноги внутри `org_id`, в PG 19 / `fin_entry_seal` + `DEFERRABLE` FK в SQLite) и обновляется снимок видимости кубов `rpt_rollup_watermark` (`pg_snapshot_xmin` / `commit_lsn`, `OPUS-Z8-16`).

```mermaid
sequenceDiagram
    autonumber
    participant Bus as "CommandBus (cmd_receipt + crates/aifina-rs/crates/aifina-authz)"
    participant Guard as "PeriodCloseService + StripedBalanceGuard (16 slots)"
    participant Pipe as "PostingPipeline + Contributors / WASM Hooks (0 I/O)"
    participant Num as "LateBoundNumerator (doc_number_sequence)"
    participant Ldg as "crates/aifina-rs/crates/aifina-ledger (RSBU + MGMT + MGMT_ELIM)"

    Bus->>Guard: "PostDocumentCommand (doc_id, expected_draft_revision)"
    Guard->>Guard: "Проверка периода OPEN"
    Guard->>Pipe: "Pinned aifina-tax (.atcp packs/ru 22%) + партионный срез FIFO"
    Pipe->>Pipe: "Сборка субкниг + групп RSBU/MGMT + проверка INV-FIN-03"
    Pipe->>Guard: "Списание запасов по упорядоченным ключам"
    Guard->>Num: "Выделение номера строго перед записью буферов (< 0.2 мс)"
    Num->>Ldg: "INSERT fin_journal_entry / fin_journal_line + проверка I1a & I1b"
    Ldg-->>Bus: "Ok(PostedReceipt {posting_group_id, sequence})"
```

### 1.2. Эталонный числовой прогон (`int64` копеек)

**Исходные операции (`2026-03-04`, ОСНО `25%`, НДС `22%`):**
- **Операция 1А (Поступление ТМЦ + приём арендованного стеллажа на забаланс):** принята партия `100 шт.` (`100000000` `qty_micro`) товара `SKU-01` по `1 000,00 ₽` без НДС (`10000000` коп.) + НДС `22%` (`2200000` коп.) = `122 000,00 ₽` (`12200000` коп.), одновременно по акту принят арендованный складской стеллаж без права выкупа оценкой в договоре `500 000,00 ₽` (`50000000` коп.) на счёт `001`.
- **Операция 1Б (Отгрузка покупателю):** реализовано `40 шт.` (`40000000` `qty_micro`) по `1 830,00 ₽` с НДС `22%` = `73 200,00 ₽` (`7320000` коп., в т.ч. НДС `22%` = `1320000` коп., выручка без НДС = `6000000` коп., себестоимость FIFO = `4000000` коп.).
- **Операция 1В (Непринимаемый расход ст. 270 НК РФ):** проведён акт бизнес-сувениров без символики на `15 000,00 ₽` без НДС (`1500000` коп.).

#### Движения субкниг

| Субкнига / Таблица | Операция | Ключевые поля и дельта (`int64`) |
| :--- | :--- | :--- |
| `inv_availability_slot` | 1А -> 1Б | Приход `+100000000` раскладывается в 16 полос (по `6250000` в каждый слот); расход `-40000000` списывается через `Slow Path` с полос `0..6`. |
| `inv_stock_movement` + `inv_cost_lot` | 1А -> 1Б | Открыт `LOT-01`: `initial_qty_micro = 100000000`, `remaining_cost_minor = 10000000`; при отгрузке списано `40000000` `qty_micro` и `divRounded(10000000 * 40000000, 100000000, halfUp) = 4000000` коп.; остаток `LOT-01` = `60000000` / `6000000` коп. |
| `fin_open_item` | 1А, 1Б, 1В | `AP_BILL` (1А): `open_amount_minor = 12200000`, `open_bu_base_minor = 12200000`, `open_nu_base_minor = 12200000`; `AR_INVOICE` (1Б): `7320000`; `AP_BILL` (1В): `1500000`. |
| `tax_vat_purchase_book_line` / `sales_book_line` | 1А, 1Б | Книга покупок (КВО `01`): вычет `2200000` коп.; Книга продаж (КВО `01`): начисление `1320000` коп. |

#### Мультикнижные проводки Главной книги (`fin_journal_entry` + `fin_journal_line`)

| Группа / Мост `recon_bridge_code` | `book_code` | Счёт и `account_class` | `side` | `base_amount_minor` (БУ / УУ, коп.) | `nu_amount_minor` (НУ, коп.) | Горячие слоты, `dimension_set_id` и `tax_diff_code` |
| :--- | :--- | :--- | :--- | ---: | ---: | :--- |
| `PG-01A` (`IDENTICAL`) | `RSBU` | `41.01` (`balance`) | `debit` | `10000000` | `10000000` | `dimension_set_id = BLAKE3(SKU-01, WH-MAIN, LOT-01)` |
| `PG-01A` (`IDENTICAL`) | `RSBU` | `19.03` (`balance`) | `debit` | `2200000` | `0` | `party_id = SUP-1, contract_id = C-SUP-1` |
| `PG-01A` (`IDENTICAL`) | `RSBU` | `60.01` (`balance`) | `credit` | `12200000` | `0` | `party_id = SUP-1, contract_id = C-SUP-1` |
| `PG-01A` (`IDENTICAL`) | `RSBU` | `68.02` (`balance`) | `debit` | `2200000` | `0` | `article_id = VAT_DED_01` |
| `PG-01A` (`IDENTICAL`) | `RSBU` | `19.03` (`balance`) | `credit` | `2200000` | `0` | `party_id = SUP-1, contract_id = C-SUP-1` |
| `PG-01A` (`IDENTICAL`) | `RSBU` | `001` (`off_balance`) | `debit` | `50000000` | `0` | `party_id = LESSOR-1, contract_id = C-RACK` |
| `PG-01A` (`IDENTICAL`) | `RSBU` | `000.OB` (`off_balance`) | `credit` | `50000000` | `0` | Технический мост `off_balance_bridge` |
| `PG-01A` (`IDENTICAL`) | `MGMT` | `M.INV` (`balance`) | `debit` | `10000000` | `0` | `direction_id = DIR-TRADE` |
| `PG-01A` (`IDENTICAL`) | `MGMT` | `M.VAT_REC` (`balance`) | `debit` | `2200000` | `0` | `direction_id = DIR-TRADE` |
| `PG-01A` (`IDENTICAL`) | `MGMT` | `M.AP` (`balance`) | `credit` | `12200000` | `0` | `party_id = SUP-1, contract_id = C-SUP-1` |
| `PG-01B-REV` (`VAT_EXTRACTION_BRIDGE`) | `RSBU` | `62.01` (`balance`) | `debit` | `7320000` | `0` | `party_id = BUY-1, contract_id = C-BUY-1` |
| `PG-01B-REV` (`VAT_EXTRACTION_BRIDGE`) | `RSBU` | `90.01.1` (`balance`) | `credit` | `7320000` | `6000000` | `direction_id = DIR-TRADE, tax_diff_code = 'STRUCT_VAT_EXTRACTION'` |
| `PG-01B-REV` (`VAT_EXTRACTION_BRIDGE`) | `RSBU` | `90.03` (`balance`) | `debit` | `1320000` | `0` | `direction_id = DIR-TRADE` |
| `PG-01B-REV` (`VAT_EXTRACTION_BRIDGE`) | `RSBU` | `68.02` (`balance`) | `credit` | `1320000` | `0` | `article_id = VAT_OUT_01` |
| `PG-01B-REV` (`VAT_EXTRACTION_BRIDGE`) | `MGMT` | `M.AR` (`balance`) | `debit` | `7320000` | `0` | `party_id = BUY-1, contract_id = C-BUY-1` |
| `PG-01B-REV` (`VAT_EXTRACTION_BRIDGE`) | `MGMT` | `M.REV` (`balance`) | `credit` | `6000000` | `0` | `direction_id = DIR-TRADE` |
| `PG-01B-REV` (`VAT_EXTRACTION_BRIDGE`) | `MGMT` | `M.VAT_PAY` (`balance`) | `credit` | `1320000` | `0` | `direction_id = DIR-TRADE` |
| `PG-01B-COGS` (`IDENTICAL`) | `RSBU` | `90.02.1` (`balance`) | `debit` | `4000000` | `4000000` | `direction_id = DIR-TRADE` |
| `PG-01B-COGS` (`IDENTICAL`) | `RSBU` | `41.01` (`balance`) | `credit` | `4000000` | `4000000` | `dimension_set_id = BLAKE3(SKU-01, WH-MAIN, LOT-01)` |
| `PG-01B-COGS` (`IDENTICAL`) | `MGMT` | `M.COGS` (`balance`) | `debit` | `4000000` | `0` | `direction_id = DIR-TRADE` |
| `PG-01B-COGS` (`IDENTICAL`) | `MGMT` | `M.INV` (`balance`) | `credit` | `4000000` | `0` | `direction_id = DIR-TRADE` |
| `PG-01C` (`TAX_NON_DEDUCTIBLE_PERM`) | `RSBU` | `26` (`balance`) | `debit` | `1500000` | `0` | `article_id = REP_GIFT_NONDED, tax_diff_code = 'PERM_ART270_NONDED'` |
| `PG-01C` (`TAX_NON_DEDUCTIBLE_PERM`) | `RSBU` | `60.01` (`balance`) | `credit` | `1500000` | `0` | `party_id = SUP-2, contract_id = C-SUP-2` |
| `PG-01C` (`TAX_NON_DEDUCTIBLE_PERM`) | `MGMT` | `M.OPEX` (`balance`) | `debit` | `1500000` | `0` | `article_id = REP_GIFT_NONDED` |
| `PG-01C` (`TAX_NON_DEDUCTIBLE_PERM`) | `MGMT` | `M.AP` (`balance`) | `credit` | `1500000` | `0` | `party_id = SUP-2, contract_id = C-SUP-2` |

**Верификация инвариантов на коммите:**
- **`I1a` (Баланс `PG-01A`):** `SUM(Dr balance) = 10000000 + 2200000 + 2200000 = 14400000 == SUM(Cr balance) = 12200000 + 2200000 = 14400000`.
- **`I1b` (Забаланс `PG-01A`):** `SUM(Dr off_balance) = 50000000 (счёт 001) == SUM(Cr off_balance) = 50000000 (счёт 000.OB)`. Корреспонденция баланса с забалансом невозможна математически.
- **`INV-FIN-03` (Мост P&L):** в `PG-01B-REV` `PnlImpact(RSBU) = +7320000 - 1320000 = +6000000 == PnlImpact(MGMT) = +6000000`; в `PG-01B-COGS` `-4000000 == -4000000`; в `PG-01C` `-1500000 == -1500000` (при этом в НУ `nu_amount_minor = 0`, формируя постоянную разницу `+1500000` коп. для сверки ПБУ 18/02).

---

## 2. `E2E-02` — Нативное Красное сторно (`is_red_storno = true`) и потолок частичного сторно `I3` без раздувания ОСВ

### 2.1. Механика `Ledger.reverse(stornoMode: 'red_negative', stornoScope: 'full' | 'partial')`, аналитическое равенство и O(1) потолок `fin_storno_ceiling`

Обратная («чёрная») проводка на произвольные счета запрещена как способ исправления ошибки: она искусственно завышает обороты ОСВ и размывает аналитику. В `fin_journal_entry` сторнирующая запись маркируется `entry_kind = 'storno'`, `reversal_of_id = <orig_entry_id>` и обязательным масштабом **`storno_scope IN ('full', 'partial')`**:
1. **Полное vs частичное сторно (`OPUS-Z1-04`):** частичный уникальный индекс `fin_entry_full_storno_once_uq` на `(org_id, book_code, reversal_of_id) WHERE entry_kind = 'storno' AND storno_scope = 'full'` гарантирует не более одного полного сторно (с проверкой точной инверсии каждой исходной строки по amount, base, nu и qty при запечатывании `fin_entry_seal`), тогда как серия частичных сторно (`storno_scope = 'partial'`) ограничена по каждой строке кумулятивным потолком `I3`.
2. **Строгое аналитическое и полярное тождество `I3` (`OPUS-Z1-05, Z1-06, Z1-18`):** триггер `fn_enforce_red_storno_ceiling_i3` (исполняется от имени роли-гаранта `axioma_ledger_guard`, поэтому потолок считается по всем строкам организации независимо от RLS-среза подразделений и `is_sensitive` текущего актора, `OPUS-Z1-03`) проверяет:
   - при `storno_mode = 'red_negative'` (`is_red_storno = true`): сохранение исходного `side` (`'debit'`/`'credit'`) и `account_version_id` (разрешено сторнировать даже уже архивированную темпоральную версию счёта) со строго неположительными компонентами `(amount_minor <= 0, base_amount_minor <= 0, nu_amount_minor <= 0, qty_micro <= 0)`;
   - при `storno_mode = 'counter_entry'` (`is_red_storno = false`): строго противоположный `side` на **том же самом** `account_version_id` (`I3_COUNTER_ENTRY_SIDE_VIOLATION`);
   - неизменность `book_code`, `currency`, `is_sensitive_entry` и всех измерений субконто `party_id`, `contract_id`, `direction_id`, `article_id`, `dimension_set_id`, `open_item_id`, `pbu18_origin`, `tax_diff_code` (`IS NOT DISTINCT FROM` -> отказ `I3_STORNO_ANALYTIC_MUTATION` при попытке подменить ЦФО, контрагента или чувствительность).
3. **Рядный O(1) счётчик `fin_storno_ceiling` (`OPUS-Z1-07/17`):** вместо O(K) пересканирования истории и коллизий хеш-замков на уровне изоляции `REPEATABLE READ` триггер выполняет атомарный `INSERT INTO fin_storno_ceiling ... ON CONFLICT (org_id, orig_line_id) DO UPDATE RETURNING`, проверяя по всем 4 координатам `(cum_amount_minor, cum_base_minor, cum_nu_minor, cum_qty_micro) <= ABS(orig.*)` за `O(1)`.

### 2.2. Числовой прогон: полное сторно (`storno_scope = 'full'`) и серия частичных сторно (`storno_scope = 'partial'`) с барьером `I3`

1. **Исходный акт консультационных услуг (`DOC-ERR-01` от `2026-03-06`):** `36 600,00 ₽` (`3660000` коп.), в т.ч. без НДС `3000000` коп., НДС `22%` = `660000` коп.
2. **Сценарий А — Полное сторно ошибочного дубля (`reversal_of_id = ENTRY-ERR-01`, `storno_scope = 'full'`):**
   - Индекс `fin_entry_full_storno_once_uq` блокирует повторное полное сторно, а `fin_storno_ceiling` насыщается на `100%` по строкам `L-01..L-03`.
3. **Сценарий Б — Две волны УКД на уменьшение стоимости (`storno_scope = 'partial'`) к отдельному акту `DOC-ACT-02` на ту же сумму `3660000` коп.:**
   - **УКД № 1 (`-12 200,00 ₽` = `-1220000` коп., база `-1000000`, НДС `-220000`):** проходит проверку `I3` (`cum_base_minor = 1000000 <= 3000000`).
   - **УКД № 2 (`-24 400,00 ₽` = `-2440000` коп., база `-2000000`, НДС `-440000`):** проходит проверку `I3` (`cum_base_minor = 1000000 + 2000000 = 3000000 <= 3000000`).
   - **Попытка провести УКД № 3 на `-0,01 ₽` (`-1` коп.):** триггер `fn_enforce_red_storno_ceiling_i3` в `fin_storno_ceiling` получает `cum_base_minor = 3000001 > 3000000` и немедленно откатывает транзакцию с кодом `I3_STORNO_OVERFLOW`.

| Событие (`book_code = 'RSBU'`) | `is_red_storno` | Счёт | `side` | `base_amount_minor` | `nu_amount_minor` | `storno_of_line_id` |
| :--- | :---: | :--- | :--- | ---: | ---: | :--- |
| Исходный акт `ENTRY-ERR-01` | `false` | `26` | `debit` | `+3000000` | `+3000000` | `NULL` (`L-01`) |
| Исходный акт `ENTRY-ERR-01` | `false` | `19.04` | `debit` | `+660000` | `0` | `NULL` (`L-02`) |
| Исходный акт `ENTRY-ERR-01` | `false` | `60.01` | `credit` | `+3660000` | `0` | `NULL` (`L-03`) |
| Полное сторно `ENTRY-REV-01` | `true` | `26` | `debit` | `-3000000` | `-3000000` | `L-01` |
| Полное сторно `ENTRY-REV-01` | `true` | `19.04` | `debit` | `-660000` | `0` | `L-02` |
| Полное сторно `ENTRY-REV-01` | `true` | `60.01` | `credit` | `-3660000` | `0` | `L-03` |

**Сверка оборотов ОСВ по счёту `26` и счёту `60.01` после `ENTRY-REV-01`:**
- `Turnover_Dr(26) = +3000000 + (-3000000) = 0` коп., `Turnover_Cr(26) = 0` коп.
- `Turnover_Dr(60.01) = 0` коп., `Turnover_Cr(60.01) = +3660000 + (-3660000) = 0` коп. (`0` фиктивного оборота).
- В `accum_{domain}_movement` синхронно пишется запись с `is_red_storno = true` и отрицательной дельтой ресурса.

---

## 3. `E2E-03` — Клиринг авансов `SettlementAllocationEngine` (`60.01/60.02` и `62.01/62.02`) в 3 режимах и телескопическая пропорция `76.АВ`/`76.ВА`

### 3.1. Упорядоченный мультизамок договоров, N-арная схема `fin_settlement_batch` + `fin_settlement_leg` и барьер `UNALLOCATION`

1. **Бездедлоковый мультизамок (`OPUS-Z2-16`):** перед чтением `fin_open_item` ключи `(org_id, party_id, contract_id)` всех участвующих в расчёте или взаимозачёте (ст. 410 ГК РФ) договоров сортируются лексикографически в `COLLATE "C"` и блокируются в цикле `pg_advisory_xact_lock(hashtextextended(org_id || ':' || party_id || ':' || contract_id, 0))` (параллельные операции по непересекающимся договорам не ждут друг друга).
2. **N-арное клиринговое ядро (`fin_settlement_batch` + `fin_settlement_leg`, `OPUS-Z1-09, Z2-04, Z2-07`):**
   - Вместо парной таблицы все зачёты (`1-к-N`, `N-к-1`, `N-к-M`, трёхсторонний зачёт ст. 410 ГК РФ `TRIPARTITE_NETTING`, корректировки `UKD_ADJUSTMENT`, списание `WRITE_OFF` и разаллокация `UNALLOCATION`) записываются неизменяемыми WORM-пакетами `fin_settlement_batch` (`allocation_mode IN ('direct_on_pay', 'clearing_entry', 'retro_reclass', 'tripartite_410gk', 'unallocation_storno')`) и строками `fin_settlement_leg` (`leg_role IN ('DEBIT_OBLIGATION', 'CREDIT_SETTLEMENT')`; для обратной совместимости отчётов публикуется `VIEW fin_settlement_allocation`).
   - Прямой `UPDATE` остатков `fin_open_item` у приложения отозван: триггер `fn_apply_settlement_leg_delta` атомарно применяет относительные знаковые дельты по всем **4 компонентам телескопического вектора** `(delta_amount_minor, delta_bu_base_minor, delta_nu_base_minor, delta_vat_minor)`, гарантируя `CHECK`: при `status <> 'OPEN'` все четыре остатка одновременно равны `0` коп., а триггер `fn_verify_settlement_batch_conservation` блокирует смешение агентских позиций (`agency_principal_party_id IS NOT NULL`) с собственными `60/62` (`ERR_AGENCY_OWN_NETTING_FORBIDDEN`).
   - **Обязательная разаллокация `UNALLOCATION` перед сторно (`trg_fin_line_02_storno_unalloc_guard`):** попытка сторнировать выписку аванса или накладную, чья позиция `fin_open_item` уже частично или полностью зачтена (`open_amount_minor < orig_amount_minor`), блокируется кодом `ERR_STORNO_REQUIRES_UNALLOCATION`. В рамках транзакции сначала проводится пакет `batch_kind = 'UNALLOCATION'` (`allocation_mode = 'unallocation_storno'`, положительные `delta_*` возвращают позицию в `OPEN` и восстанавливают НДС `76.АВ / 76.ВА` по КВО `21`/сторно), и только затем выполняется сторно исходной проводки.
3. **Договоры в валюте и У.Е. (`contract_driven` / `UE_CONTRACT_RATE`, `OPUS-Z2-05, Z2-06`):** на счетах `60.01/62.01/76.*` установлен `fx_reval_mode = 'contract_driven'`, делегирующий правила в `fin_open_item.fx_settlement_mode` (`NONE | MONETARY_SPOT | ADVANCE_HISTORICAL_LOCKED | UE_CONTRACT_RATE`). Авансы замораживают рублёвую оценку строго при хронологии `adv.economic_date <= inv.economic_date`; неоплаченная часть отгрузки в У.Е. определяет базу НДС по курсу на дату отгрузки, а курсовые разницы при последующей постоплате относятся на `91.01 / 91.02` (`fx_realized_entry_id`) **без пересчёта начисленного НДС продавца (`68.02 / 90.03`) согласно п. 4 ст. 153 НК РФ**.

```mermaid
flowchart TD
    InDoc["Документ оплаты или отгрузки/приёмки по договору C"] --> Lock["Мультизамок pg_advisory_xact_lock(org:party:contract) в порядке COLLATE C"]
    Lock --> Mode{"Хронология и статус периода d_adv?"}
    Mode -->|"1. Оплата d_pay >= d_inv (есть долг 62.01 / 60.01)"| M1["direct_on_pay: прямое гашение 62.01 / 60.01, остаток -> аванс 62.02 / 60.02 + 76.АВ / 76.ВА"]
    Mode -->|"2. Отгрузка d_inv > d_adv (висит аванс 62.02 / 60.02)"| M2["clearing_entry: fin_settlement_batch CLEARING + телескопический вычет Дт 68.02 Кт 76.АВ"]
    Mode -->|"3а. Поздняя накладная d_inv <= d_adv и период d_adv OPEN"| M3["retro_reclass на d_adv: 4 ноги (header.is_red_storno=false, строки 1-2 storno_of_line_id) + сторно 76.АВ"]
    Mode -->|"3б. Поздняя накладная d_inv <= d_adv, но d_adv закрыт (HARD/FILED)"| M4["ReclassDateRouter на first_open_date: 2 ноги Дт 62.02 Кт 62.01 + additional_sheet НДС"]
```

### 3.2. Режим 1 (`direct_on_pay`): постоплата с переходом остатка в аванс

- `2026-03-05`: проведена реализация покупателю `100 000,00 ₽` (`10000000` коп.) -> открыт `AR_INVOICE` на `62.01` (`open_amount_minor = 10000000`).
- `2026-03-12`: поступила оплата `150 000,00 ₽` (`15000000` коп.):
  - `10000000` коп. закрывают `AR_INVOICE` напрямую: `Дт 51 Кт 62.01 = 10000000` (`0` оборота на `62.02` и `76.АВ`).
  - Переплата `5000000` коп. (`50 000,00 ₽`) открывает `AR_ADVANCE` на `62.02`: `Дт 51 Кт 62.02 = 5000000` и начисляет авансовый НДС `22/122` = `divRounded(5000000 * 22, 122, halfUp) = 901639` коп. (`9 016,39 ₽`): `Дт 76.АВ Кт 68.02 = 901639` (КВО `02`, `open_vat_minor = 901639`).

### 3.3. Режим 2 (`clearing_entry`) и телескопическая пропорция НДС `76.АВ` / `76.ВА` до последней копейки

**Задача:** `2026-03-02` получен аванс `10 000,00 ₽` (`1000000` коп.). Исчислен НДС `22/122`:
`open_vat_minor = divRounded(1000000 * 22, 122, halfUp) = 180328` коп. (`1 803,28 ₽`, КВО `02`).
Аванс закрывается тремя частичными отгрузками: `3 333,33 ₽` (`333333` коп.), `3 333,33 ₽` (`333333` коп.) и `3 333,34 ₽` (`333334` коп.).
*(При наивном расчёте `divRounded(M_i * 22, 122)` вычеты составили бы `60109 + 60109 + 60109 = 180327` коп., оставив на `76.АВ` зависшую `1` копейку при нулевом сальдо `62.02`!)*

**Телескопический расчёт `SettlementAllocationEngine` от текущего остатка `(open_amount_minor, open_vat_minor)`:**

| Шаг отгрузки | Зачёт `M_i` (`Дт 62.02 Кт 62.01`) | Входящие остатки `(open_amt, open_vat)` | Формула вычета `V_i` (`Дт 68.02 Кт 76.АВ`, КВО `22`) | Вычет `V_i` (коп.) | Исходящие остатки `(open_amt, open_vat)` |
| :--- | ---: | :--- | :--- | ---: | :--- |
| Отгрузка 1 (`05.03`) | `333333` | `(1000000, 180328)` | `divRounded(180328 * 333333, 1000000, halfUp)` | `60109` | `(666667, 120219)` |
| Отгрузка 2 (`11.03`) | `333333` | `(666667, 120219)` | `divRounded(120219 * 333333, 666667, halfUp)` | `60109` | `(333334, 60110)` |
| Отгрузка 3 (`19.03`) | `333334` | `(333334, 60110)` | Терминальное правило `M_3 == open_amt => open_vat` | **`60110`** | **`(0, 0)`** |

Сумма вычетов `60109 + 60109 + 60110 == 180328` коп. Зеркально у покупателя по выданному поставщику авансу (`Дт 60.02 Кт 51 = 1000000`, принятый к вычету НДС `Дт 68.02 Кт 76.ВА = 180328`) три прихода закрывают `60.01 <-> 60.02` и восстанавливают НДС `Дт 76.ВА Кт 68.02` (КВО `21`) суммами `60109`, `60109`, `60110` коп. строго в `0`.

### 3.4. Режим 3 (`retro_reclass`): накладная от `10.03` проведена после оплаты от `15.03` (4 ноги + сторно мнимого аванса)

**Хронология ввода в открытом марте `2026-03`:**
1. Сначала `2026-03-15` разнесена банковская выписка на `122 000,00 ₽` (`12200000` коп.). Так как накладной в БД ещё не было, система открыла аванс:
   - У продавца: `Дт 51 Кт 62.02 = +12200000` и мнимый авансовый СФ `Дт 76.АВ Кт 68.02 = +2200000` коп.
   - *(Зеркально у покупателя при оплате поставщику: `Дт 60.02 Кт 51 = +12200000` и вычет по авансовому СФ `Дт 68.02 Кт 76.ВА = +2200000` коп.)*
2. Затем `2026-03-20` бухгалтер проводит опоздавший документ реализации/поступления с экономической датой **`2026-03-10`** на `122 000,00 ₽` (`12200000` коп.). Экономически на дату платежа `15.03` долг уже существовал, поэтому аванса `15.03` никогда не возникало!

**Проводки без мутации банковской выписки от `15.03` (`entry_kind = 'settlement_reclass'` на дату `2026-03-15`, где шапка имеет `header.is_red_storno = false`, `reversal_of_id = NULL`, `storno_scope = NULL`, а отрицательные строки 1–2 несут `line.is_red_storno = true` и ссылку `storno_of_line_id` на ноги исходной выписки `0002.sql`):**

> **Маршрутизация закрытого периода (`ReclassDateRouter` и `DRMD`, `OPUS-Z2-01, Z2-03`):** 4-ногий `retro_reclass` на `d_adv` выполняется, только когда период `d_adv` открыт в обоих замках (`fin_period_lock = 'OPEN'` и `fin_tax_period_lock = 'OPEN'`). Если `d_adv` уже в `HARD_CLOSED` или декларация НДС сдана (`DECLARATION_FILED`), `ReclassDateRouter` проводит двуногий зачёт `Дт 62.02 Кт 62.01` на `first_open_date` (`0` записей в закрытом месяце), аннулируя мнимый авансовый СФ через `additional_sheet` исходного квартала; при частично израсходованном авансе применяется политика `OPEN_REMAINDER_ONLY` (при сданном квартале) либо `REWIND_FULL` (в открытом периоде).

| Контур стороны | Дата проводки | `is_red_storno` | Счёт | `side` | `base_amount_minor` (коп.) | Экономический смысл |
| :--- | :--- | :---: | :--- | :--- | ---: | :--- |
| **Продавец** (накладная на `10.03`) | `2026-03-10` | `false` | `62.01` / `90.01.1` | `Dr` / `Cr` | `+12200000` | Реализация задним числом на `10.03` (НДС `90.03/68.02 = +2200000`) |
| **Продавец** (`retro_reclass` нога 1) | `2026-03-15` | `true` | `51` | `debit` | `-12200000` | Снятие авансовой классификации платежа |
| **Продавец** (`retro_reclass` нога 2) | `2026-03-15` | `true` | `62.02` | `credit` | `-12200000` | Очистка ложного кредитового оборота `62.02` в `0` |
| **Продавец** (`retro_reclass` нога 3) | `2026-03-15` | `false` | `51` | `debit` | `+12200000` | Восстановление платежа как постоплаты |
| **Продавец** (`retro_reclass` нога 4) | `2026-03-15` | `false` | `62.01` | `credit` | `+12200000` | Погашение долга накладной от `10.03` на дату оплаты `15.03` |
| **Продавец** (сторно мнимого СФ) | `2026-03-15` | `true` | `76.АВ` / `68.02` | `Dr` / `Cr` | `-2200000` | Аннулирование мнимого авансового НДС (`0` строк в Книге продаж) |
| **Покупатель** (`retro_reclass` 1–2) | `2026-03-15` | `true` | `60.02` / `51` | `Dr` / `Cr` | `-12200000` | Очистка ложного дебетового оборота `60.02` в `0` |
| **Покупатель** (`retro_reclass` 3–4) | `2026-03-15` | `false` | `60.01` / `51` | `Dr` / `Cr` | `+12200000` | Прямое погашение долга поставщику от `10.03` |
| **Покупатель** (сторно вычета `76.ВА`) | `2026-03-15` | `true` | `68.02` / `76.ВА` | `Dr` / `Cr` | `-2200000` | Аннулирование мнимого вычета с аванса поставщику |

**Результат в ОСВ за март:** `Turnover_Dr(51) = +12200000 - 12200000 + 12200000 = 12200000` коп.; `Turnover_Cr(62.02) = 0`; `Turnover_Dr(76.АВ) = 0`; `Saldo(62.01) = 0`; `min(Saldo_Dr(62.01), Saldo_Cr(62.02)) == 0`.

---

## 4. `E2E-04` — Приход опоздавшей первички, УКД (`main`) и ИСФ (`additional_sheet`) в 4 статусах периода (ПБУ 22/2010 + барьер п. 1 ст. 54 НК РФ `20% -> 25%` и `20% -> 22%`)

### 4.1. Матрица маршрутизации `LateDocumentRouter` по 4 статусам `PeriodCloseService`

| Статус исходного периода `economic_date` | Первичный документ расхода / ТЗР | УКД `5.02` (изменение цены/объёма по соглашению сторон) | ИСФ (исправление ошибки в первоначальном СФ) |
| :--- | :--- | :--- | :--- |
| **`OPEN`** | Проводится на `economic_date` в `RSBU`, `НУ` и `MGMT`. | Проводится датой подписания УКД; НДС в `main` листе текущего квартала. | При открытом квартале заменяет запись в `main` листе исходного квартала. |
| **`SOFT_CLOSED`** | Роль `primary_accountant` -> перенос в первый `OPEN` период (`TIMING_ACCRUAL_DIFF` если в `MGMT` был `accrual`); роль `chief_accountant` с `ReasonRequiredObligation` -> проведение в `SOFT_CLOSED` с автоперезапуском `MonthCloseDAG`. | Всегда в текущем открытом периоде подписания УКД (`main` лист). | Если декларация НДС ещё не сдана — запись в исходный квартал; после сдачи — `additional_sheet`. |
| **`HARD_CLOSED`** (`HARD_STATUTORY_CLOSED`, внутри текущего фин. года, сдан НДС Q1) | `RSBU`: `occurred_on = first_open_date` (`posting_period = substr(occurred_on, 1, 7)`, апрель) `Дт 20/26/44/90.02.1 Кт 60.01` (п. 5 ПБУ 22/2010). `НУ`: в нарастающий итог 2026 г. (`25%`). **Асимметрия НДС:** у **покупателя** вычет входного НДС — в `main` листе Q2 в пределах **3-летнего окна п. 1.1 ст. 172 НК РФ** (`0` уточнёнок за Q1); у **продавца** забытая реализация Q1 требует **`additional_sheet` Книги продаж Q1 (`NO_NDS.91`) и уточнённой декларации по п. 1 ст. 81 НК РФ**! | `RSBU` и `НУ` (п. 10 ст. 154 НК РФ): в периоде подписания УКД. НДС: строго `main` лист текущего квартала (КВО `18` / `01`), **ставка резолвится по `taxPointDateOverride` исходной отгрузки** (`20%` для 2025 г., `22%` для 2026 г.). | `RSBU`: в открытом месяце. НДС: строго **`additional_sheet` исходного квартала Q1** (`NO_NDS.81`/`91`: аннулирование старого СФ со знаком `-`; у продавца также регистрация ИСФ со знаком `+`, у покупателя новый вычет в открытом периоде по §4.3) -> уточнённая декларация НДС за Q1. |
| **`BFO_APPROVED_SEALED`** (прошлый год закрыт и БФО утверждена — вечная печать!) | `RSBU`: несущественная ошибка / МСП -> `Дт 91.02 Кт 60.01` (п. 14 ПБУ 22, `pbu18_origin = 'pnl_99'`); существенная ошибка -> **`Дт 84.02 Кт 60.01`** + **`recon_bridge_code = 'PRIOR_PERIOD_RESTATEMENT_84'`** + `retro_bfo_restatement_year` (п. 9 ПБУ 22, канал `equity_84`). **`НУ`: барьер п. 1 ст. 54 НК РФ** (запрет включения в текущий год при росте ставки `20% -> 25%` или убытке!). **НДС:** покупатель заявляет вычет в `main` листе в пределах **3 лет (п. 1.1 ст. 172 НК РФ)**; продавец формирует `additional_sheet` прошлого года по **ст. 81 НК РФ**. | `RSBU`: `91.02` / `91.01` (доходы/расходы прошлых лет, выявленные по согласованию). НДС: `main` лист текущего квартала по ставке исходной отгрузки (`20%` если отгрузка была в 2024–2025 гг.). | `RSBU`: `91` или `84` (`PRIOR_PERIOD_RESTATEMENT_84`). `НУ`: при занижении налога или росте ставки `20% -> 25%` -> `fin_tax_amended_delta(err_year)`. НДС: `additional_sheet` квартала исходной отгрузки. |

### 4.2. Копеечный кейс А: Опоздавший акт за ноябрь 2024 г. (`120 000,00 ₽`, в т.ч. НДС `20%`), полученный `2026-05-18` после `BFO_APPROVED_SEALED` (барьер п. 1 ст. 54 НК РФ `20% -> 25%`)

- **Параметры документа:** услуги субподряда за ноябрь 2024 г., нетто `100 000,00 ₽` (`10000000` коп.), НДС `20%` = `20 000,00 ₽` (`2000000` коп.), брутто `120 000,00 ₽` (`12000000` коп.). Период `2024-11` имеет статус `BFO_APPROVED_SEALED`.
- **Срабатывание барьера п. 1 ст. 54 НК РФ (в ред. 425-ФЗ):** в 2024 году ставка налога на прибыль составляла `20%`, а в 2026 году — **`25%`**. Уменьшение налоговой базы 2026 года на расход 2024 года дало бы неправомерную налоговую выгоду `5%` (`500 000` коп. = `5 000,00 ₽`). Поскольку `rate_curr (2500 bps) > rate_err (2000 bps)`, `LateDocumentRouter` принудительно выставляет в проводке 2026 года **`nu_amount_minor = 0`** и записывает дельту в `fin_tax_amended_delta` за `2024` год!
- **Вычет НДС `20%`:** 3-летний срок с ноября 2024 г. не истёк (`2026-05-18 <= 2027-11-30`), поэтому НДС по ставке `20%` (`2000000` коп.) штатно принимается к вычету в **`main` листе Книги покупок за Q2 2026 г.** (КВО `01`).

**Вариант А1 (несущественная сумма / МСП, п. 14 ПБУ 22/2010) на `2026-05-18`:**
- `Дт 91.02 Кт 60.01`: `base_amount_minor = 10000000`, **`nu_amount_minor = 0`** (`pbu18_origin = 'pnl_99'`, `tax_diff_code = 'PERM_ART54_PRIOR_YEAR_RATE'`, постоянная разница ПБУ 18/02, так как вычет по прибыли реализуется через уточнёнку 2024 г.).
- `Дт 19.04 Кт 60.01`: `base_amount_minor = 2000000`, `nu_amount_minor = 0` -> `Дт 68.02 Кт 19.04 = 2000000` (`vat_period = '2026-Q2'`, `vat_sheet_kind = 'main'`).
- Запись в `fin_tax_amended_delta`: `err_fiscal_year = 2024`, `base_delta_minor = -10000000`, `tax_rate_bps = 2000`, `tax_delta_minor = -2000000` коп. (к уменьшению в уточнённой декларации по прибыли за 2024 г.) -> при подаче уточнёнки начисляется `Дт 68.04.1 Кт 99.01.1 (или 84) = 2000000` коп.

**Вариант А2 (существенная ошибка крупного предприятия, п. 9 ПБУ 22/2010) на `2026-05-18` (`occurred_on = '2026-05-18'`, `posting_period = '2026-05'`):**
- `Дт 84.02 Кт 60.01`: `base_amount_minor = 10000000`, `nu_amount_minor = 0` (`pbu18_origin = 'equity_84'`, **`recon_bridge_code = 'PRIOR_PERIOD_RESTATEMENT_84'`** — объясняет мост `INV-FIN-03` между `RSBU` на сч. `84` с нулевым влиянием на текущий ОФР и `MGMT` на историческую `economic_date = '2024-11-30'`, плюс `retro_bfo_restatement_year = 2024` для автоматического пересчёта сравнительной графы «На 31.12.2024» в БФО за 2026 г.).

### 4.3. Копеечный кейс Б: Разведение УКД (`main`) и ИСФ (`additional_sheet`) + `DeltaCostingEngine` опоздавших ТЗР

1. **ИСФ поставщика от `2026-05-12` к ошибочному СФ № 45 от `2026-02-10` (`HARD_STATUTORY_CLOSED` Q1):** в феврале поставщик ошибочно указал ставку `10%` вместо `22%` на сумму без НДС `50 000,00 ₽` (`5000000` коп.: старый НДС `500000` коп., правильный НДС `22%` = `1100000` коп.).
   - В ГК на `2026-05-12`: доначисление кредиторки и входного НДС `Дт 19.04 Кт 60.01 = +600000` коп.
   - В Книге покупок формируется **Доп. лист за `2026-Q1` (`vat_sheet_kind = 'additional_sheet'`, файл `NO_NDS.81`)**: строка 1 аннулирует СФ № 45 целиком (`-5500000` брутто, `-500000` НДС), а вычет по ИСФ № 45/Исп.1 (`1100000` коп.) покупатель по п. 1.1 ст. 172 НК РФ регистрирует в `main` листе Q2 2026 г. (у продавца в Доп. листе Книги продаж `NO_NDS.91` за `2026-Q1` одновременно пишутся `-5500000 / -500000` и `+6100000 / +1100000` с доплатой `600000` коп. и пеней на ЕНС до подачи уточнёнки!).
2. **Опоздавшие ТЗР (`DeltaCostingEngine`, `0` перепроведений):** `2026-05-20` поступил акт фрахта за март на `500 000,00 ₽` без НДС (`50000000` коп.) к импортной партии `1 000 шт.`, из которой на `20.05` `500 шт.` лежат на собственном складе (`41.01`), `300 шт.` переданы на FBO маркетплейса (`45.01`), а `200 шт.` уже проданы в марте (`HARD_STATUTORY_CLOSED`). Обход графа `inv_lot_lineage` и распределение `MoneyAllocation` формируют единую проводку от `2026-05-20`:
   - `Дт 41.01 Кт 60.01 = 25000000` коп. (`nu_amount_minor = 25000000`, дооценка живого остатка на складе);
   - `Дт 45.01 Кт 60.01 = 15000000` коп. (`nu_amount_minor = 15000000`, дооценка остатка на FBO);
   - `Дт 90.02.1 Кт 60.01 = 10000000` коп. (`nu_amount_minor = 10000000`, догоняющее списание доли проданных `200 шт.` в открытом мае; если часть проданных единиц относится к прошлому `BFO_APPROVED_SEALED` году, возвращена покупателем или списана через `94`, `DeltaCostingEngine` распределяет ТЗР методом Хамильтона `MoneyAllocation` по всем конечным корзинам `inv_lot_lineage` и маршрутизирует закрытые периоды через `LateDocumentRouter` с поддержкой среднего процента ТЗР в НУ по ст. 320 НК РФ, `OPUS-Z2-14`).

---

## 5. `E2E-05` — Закрытие месяца `MonthCloseDAG` (`Stage 0..10`): ФСБУ 6/14/25, ПБУ 3 vs 363-ФЗ, Хамильтон и 3-канальный балансовый ПБУ 18/02 (Приказ Минфина № 121н)

### 5.1. Исходные обороты месяца `2026-03` (до запуска `MonthCloseDAG`)

- Реализация продукции: выручка без НДС `Кт 90.01.1` (за вычетом `Дт 90.03`) = `200 000,00 ₽` (`20000000` коп. в БУ и НУ), прямая себестоимость готовой продукции `Дт 90.02.1` = `80 000,00 ₽` (`8000000` коп. в БУ и НУ).
- Общепроизводственные расходы на счёте `25` = `10 000,00 ₽` (`1000000` коп. в БУ и НУ) подлежат распределению на 3 производственных заказа (`ORD-1`, `ORD-2`, `ORD-3`) с равной базой прямых затрат `1 : 1 : 1` (все 3 заказа выпущены и реализованы в марте).
- Общехозяйственные расходы на счёте `26` = `20 000,00 ₽` (`2000000` коп. в БУ, в т.ч. `1500000` коп. непринимаемых представительских расходов из `E2E-01` -> в НУ `500000` коп.).
- На балансе числятся: станок `01.01` (в прошлом году применена амортизационная премия 30%, входящая разность `CV_BU - CV_NU = +30000000` коп., входящее ОНО на `77` = `7500000` коп.); остаток на валютном счёте `52` = `10 000,00 USD` (курс на `28.02` = `90,00 ₽`, на `31.03` = `92,50 ₽`); неоплаченная валютная дебиторка покупателя на `62.21` = `16 000,00 USD` (курс отгрузки `90,00 ₽` -> `92,50 ₽`); валютный аванс от покупателя на `62.22` = `5 000,00 USD` (исторический курс `88,00 ₽`); также `31.03` проведена дооценка земельного участка/здания в капитал `Дт 01.01 Кт 83.01 = +10000000` коп. (`nu_amount_minor = 0`, `pbu18_origin = 'oci_83'`) и в марте отражена существенная ретро-ошибка прошлого года `Дт 84.02 Кт 76.02 = +4000000` коп. со спорным резервом, принимаемым в НУ в будущих периодах (`nu_amount_minor = 0`, `pbu18_origin = 'equity_84'`).

### 5.2. Пошаговый прогон `Stage 0..10` в копейках

| Этап `MonthCloseDAG` | Операция и математическое правило | Проводки `RSBU` (`Дт` / `Кт`) | `base_amount_minor` (БУ) | `nu_amount_minor` (НУ) |
| :--- | :--- | :--- | ---: | ---: |
| **`Stage 0`** (`Precheck`) | Проверка `0` карантинов `FinBridge`, `0` `GAP_DETECTED` по счёту `51`, сходимость `I1a/I1b` и полнота курсов ЦБ на `2026-03-31`. | `0` проводок (только аудит) | `0` | `0` |
| **`Stage 1A..1D`** (`ФСБУ 6/14/25, 97/98`) | Начисление месячной амортизации станка: в БУ `50 000,00 ₽` (`5000000` коп.), в НУ (после 30% премии) `35 000,00 ₽` (`3500000` коп.). | `Дт 90.02.1` (через `20.01`) / `Кт 02.01` | `5000000` | `3500000` |
| **`Stage 2`** (`FxRevaluation` — спот `52`) | Счёт `52` (`monetary_spot`, `10 000 USD * (92,50 - 90,00)`): синхронно в БУ и НУ. | `Дт 52 Кт 91.01` | `2500000` | `2500000` |
| **`Stage 2`** (`FxRevaluation` — 363-ФЗ `62.21`) | Счёт `62.21` (`monetary_deferred_nu` до `2029-12-31`, `16 000 USD * 2,50`): только в БУ, **`nu = 0`**; аванс `62.22` (`5 000 USD`) не переоценивается (`0`). | `Дт 62.21 Кт 91.01` | `4000000` | **`0`** |
| **`Stage 3..4`** (`Резервы 63 и нормы НУ`) | Проверка просроченной ДЗ и нормируемых расходов (реклама `1%`, представительские `4%` ФОТ). | В пределах норм (`0`) | `0` | `0` |
| **`Stage 6V`** (после Stage 4, до закрытия затрат) | В конце квартала распределить смешанный входной НДС по ст. 170. При доле освобождённых расходов ровно 5% весь смешанный пул допускается к вычету. В этом примере пул пуст. | Снимок квартала привязан к `close_run_id` | `0` | `0` |
| **`Stage 5..6`** (`Закрытие 25 по Хамильтону`) | Алгоритм **Хамильтона** для счёта `25` (`S = 1000000`, веса `1:1:1`, `W = 3`): `q_i = 333333`, остаток `k = 1` уходит первому `ORD-1` -> **`333334 + 333333 + 333333 == 1000000` коп.** (`Saldo(25) == 0`), выпуск списан в `90.02.1`. | `Дт 20.01[ORD-1..3] Кт 25` -> `Дт 90.02.1 Кт 20.01` | `1000000` (`333334 + 333333 + 333333`) | `1000000` |
| **`Stage 5..6`** (`Закрытие 26` ФСБУ 10/2026) | Счёт `26` закрывается в `90.08.1` (`Period Cost` без капитализации в `20`). | `Дт 90.08.1 Кт 26` | `2000000` | `500000` |
| **`Stage 7`** (`Финрезультат 90 -> 99`) | Прибыль от продаж: БУ `20000000 - 14000000 - 2000000 = +4000000`; НУ `20000000 - 12500000 - 500000 = +7000000`. | `Дт 90.09 Кт 99.01.1` | `4000000` | `7000000` |
| **`Stage 7`** (`Финрезультат 91 -> 99`) | Сальдо прочих доходов: БУ `+6500000`, НУ `+2500000`. Итого до налогов: **`EBT_BU = 10500000` коп., `EBT_NU = 9500000` коп.** | `Дт 91.09 Кт 99.01.1` | `6500000` | `2500000` |
| **`Stage 8`** (`Текущий налог 25%`) | База НУ `9500000` коп.: ФБ `8%` = `760000` коп. + РБ `17%` = `1615000` коп., всего текущий налог = **`2375000` коп.** (`23 750,00 ₽`). | `Дт 99.02.Т Кт 68.04.1[ФБ/РБ]` | `2375000` (`760000 + 1615000`) | `0` |
| **`Stage 9`** (`ПБУ 18/02 № 121н: pnl_99`) | Канал `pnl_99` (`25%`): ОС `FA_01` `Delta_TD = -1500000` -> погашение ОНО `-375000`; КР `62.21` `Delta_TD = +4000000` -> начисление ОНО `+1000000` (сальдо стр. `2412` ОФР = `+625000` коп.). | `Дт 77 Кт 99.02.О` (`375000`); `Дт 99.02.О Кт 77` (`1000000`) | `625000` (нетто) | `0` |
| **`Stage 9`** (`ПБУ 18/02 № 121н: oci_83`) | Канал `oci_83` (Приказ № 121н): дооценка ОС `TD = +10000000` -> ОНО `2500000` коп. в стр. `2530` ОФР (`0` влияния на чистую прибыль стр. `2400`). | `Дт 83.09 Кт 77` | `2500000` | `0` |
| **`Stage 9`** (`ПБУ 18/02 № 121н: equity_84`) | Канал `equity_84`: вычитаемая разница в капитале `TD = -4000000` -> ОНА `1000000` коп. напрямую в ОИК. | `Дт 09 Кт 84.02` | `1000000` | `0` |
| **`Stage 10`** (`SOFT_CLOSED`) | Проверка тождества ПБУ 18/02 и перевод периода `2026-03` в `SOFT_CLOSED` с фиксацией `input_fingerprint`. | Статус в `fin_period_lock` | `0` | `0` |

**Контрольное тождество `Stage 9` (`Pbu18BalanceService`, знак по `balance_nature`, распределение агрегата по Хамильтону и расширенный `tax_diff_code`, `OPUS-Z2-08..10`):**
- В `tax_deferred_item_snap` знак временной разницы определяется природой статьи `balance_nature IN ('ASSET', 'LIABILITY', 'CONTRA_ASSET')`: для активов `TD = carrying_bu_minor - carrying_nu_minor`, а для обязательств (`96.01`, `76.07.1`) и контрактивов (`63`, `14`) — **`TD = carrying_nu_minor - carrying_bu_minor`** (`БУ > НУ` на резерве `96.01` даёт `TD < 0` -> ОНА `09`, а не ОНО `77`). Целевые суммы `09` и `77` округляются сначала на уровне агрегата группы `(pbu18_origin, reduced_rate_num, reduced_rate_den, sign)` и распределяются вниз по объектам методом Хамильтона (`MoneyAllocation`), исключая накопление пообъектной ошибки округления (`|residual| <= ceil(k / 2)`).
- В примере марта условный расход + явный ПНР (`Perm_Diff` собирается со знаком по кодам `PERM_ART270_NONDED`, `PERM_ART264_CAP_EXCESS`, `PERM_ART251_EXEMPT` / `PERM_ART251_INCOME_EXEMPT_NEG`, а переоценка при смене ставки и 50%-й лимит переноса убытков ст. 283 НК РФ отслеживаются кодами `RATE_CHANGE_REMEASURE` и `TEMP_LOSS_283`): `divRounded((EBT_BU + Perm_Diff) * 2500, 10000, halfUp) = divRounded((10500000 + 1500000) * 2500, 10000) = 3000000` коп. (`30 000,00 ₽`).
- Фактический расход по налогу на прибыль в ОФР (`pnl_99`): `Current_Tax_68_04 (2375000) + Delta_77_pnl99 (1000000 - 375000 = +625000) - Delta_09_pnl99 (0) = 3000000` коп.
- Расхождение: **`3000000 - 3000000 == 0` копеек**! Чистая прибыль марта в ОФР (`стр. 2400`) = `10500000 - 3000000 = 7500000` коп. (`75 000,00 ₽`).

---

## 6. `E2E-06` — Идемпотентный перезапуск `SOFT_CLOSED` и Годовая реформация баланса (`Stage 11`: `90/91 -> 99 -> 84`)

### 6.1. Перезапуск `MonthCloseDAG` при правке в `SOFT_CLOSED`

1. Если повторный вызов `MonthCloseDAG` для `2026-03` видит тот же `input_fingerprint = SHA-256(JCS(org, book, month, reformation, regular_watermark, policy, pack_and_rule_hashes, fx_hash, subledger_versions))`, граф завершается за `O(1)` с `0` новых проводок.
2. Если Главбух под обязательством `ReasonRequiredObligation` провёл в `2026-03` забытый акт аренды связи на `10 000,00 ₽` (`1000000` коп., `Дт 26 Кт 60.01`), watermark обычной первички возрастает. Новый прогон `fin_month_close_run` выпускает пакетное **Красное сторно (`is_red_storno = true`)** всех проводок предыдущего `close_run_id` (`0 UPDATE`, `0 DELETE`, `0` раздувания ОСВ) и начисто исполняет `Stage 0..10` с новым `close_run_id`.

### 6.2. Годовая реформация баланса `31 декабря` (`Stage 11`)

После завершения `Stage 10` декабря (накопленные за год сальдо субсчетов условного примера: `Кт 90.01.1 = 240000000`, `Дт 90.03 = 43278689`, `Дт 90.02.1 = 120000000`, `Дт 90.08.1 = 24000000`, `Дт 90.09 = 52721311`; `Кт 91.01 = 18000000`, `Дт 91.02 = 8000000`, `Дт 91.09 = 10000000`; `Кт 99.01.1 = 62721311`, `Дт 99.02.Т = 14500000`, `Дт 99.02.О = 1500000`) запускается `Stage 11`:

| Шаг реформации (`2026-12-31 23:59:59`, `entry_kind = 'year_reformation'`) | Проводка `RSBU` (`Дт` / `Кт`) | `base_amount_minor` (коп.) | Остаток субсчёта после шага |
| :--- | :--- | ---: | ---: |
| 1. Закрытие выручки `90.01.1` на `90.09` | `Дт 90.01.1 Кт 90.09` | `240000000` | `Saldo(90.01.1) == 0` |
| 2. Закрытие НДС с продаж `90.03` на `90.09` | `Дт 90.09 Кт 90.03` | `43278689` | `Saldo(90.03) == 0` |
| 3. Закрытие себестоимости `90.02.1` на `90.09` | `Дт 90.09 Кт 90.02.1` | `120000000` | `Saldo(90.02.1) == 0` |
| 4. Закрытие управленческих расходов `90.08.1` на `90.09` | `Дт 90.09 Кт 90.08.1` | `24000000` | `Saldo(90.08.1) == 0`, **`Saldo(90.09) == 0`** |
| 5a. Закрытие прочих доходов `91.01` на `91.09` | `Дт 91.01 Кт 91.09` | `18000000` | `Saldo(91.01) == 0` |
| 5b. Закрытие прочих расходов `91.02` на `91.09` | `Дт 91.09 Кт 91.02` | `8000000` | `Saldo(91.02) == 0`, **`Saldo(91.09) == 0`** |
| 6a. Перенос годового результата на 99.09 | `Дт 99.01.1 Кт 99.09` | `62721311` | `Saldo(99.01.1) == 0` |
| 6b. Свёртка текущего налога `99.02.Т` в `99.09` | `Дт 99.09 Кт 99.02.Т` | `14500000` | `Saldo(99.02.Т) == 0` |
| 6c. Свёртка отложенного налога `99.02.О` в `99.09` | `Дт 99.09 Кт 99.02.О` | `1500000` | `Saldo(99.02.О) == 0` |
| 7. Перенос чистой прибыли отчётного года в нераспределённую прибыль `84.01` | **`Дт 99.09 Кт 84.01`** | **`46721311`** | **`Saldo(99.*) == 0`**, прирост капитала `+467 213,11 ₽` |

На утро `2027-01-01` входящее сальдо всех счетов `90.*`, `91.*` и `99.*` тождественно равно **`0` копеек**, а после утверждения годовой БФО собственниками период переводится в необратимый статус **`BFO_APPROVED_SEALED`**.
