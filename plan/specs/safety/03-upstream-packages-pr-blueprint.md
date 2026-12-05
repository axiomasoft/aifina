# 03. Пофайловый чертёж `Upstream PRs` (`Phase 00`: `P0.1 .. P0.7`) и Закон `Zero-Workaround`

> **Родительский хаб:** [S05-formal-invariants-golden-tax-and-upstream-prs.md](../S05-formal-invariants-golden-tax-and-upstream-prs.md)
> **Нормативная база ADR:** [DECISIONS.md](../../DECISIONS.md), [ADR-008, ADR-003 и ADR-004](../../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-010, ADR-014 и ADR-015](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-018..024](../../decisions/03-metadata-ledger-and-zero-reposting.md), [ADR-025 и ADR-029](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [ADR-036..040](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [ADR-050 и ADR-051](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-054](../../decisions/08-skd2-ux-and-1c-migration.md), [ADR-058..063](../../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066 и ADR-070](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Синхронизация с эталонным DDL и схемами:** [0001..0004.sql](../../examples/migrations/) · [examples/schemas/](../../examples/schemas/) (`OPUS-Z1..Z8`).
> **Назначение:** Исчерпывающая пофайловая спецификация всех продуктово-нейтральных апстрим-коммитов `Phase 00` в живые репозитории `packages/erp-sdk`, `packages/agentools`, `packages/billium`, `packages/tariffler`, `packages/vaulter`, `packages/knowkit` и `packages/proxyma` до написания первой строчки доменного кода хост-продукта.

---

## 1. Архитектурный закон `Zero-Workaround Upstream PRs` (`ADR-008`)

1. **Продуктовая нейтральность апстрима.** Все новые исходники, константы, тесты, роли и GUC общих пакетов используют нейтральные имена. Для `erp-sdk` супервизор проверяет коммит командой `python3 "$AIFINA_PLAN_DIR/аудит/check-sdk-neutrality.py" "$AIFINA_PACKAGES_DIR/erp-sdk"`. Рабочий checkout должен указывать на проверяемый SHA. Скрипт сравнивает регистронезависимые вхождения подстроки в отслеживаемых текстовых файлах `packages/`, `contracts/`, `tools/` с просмотренной ревизией `2d9604c322e0855604971210f9c59010aecc79f3` (27 строк в 13 файлах). База включает опубликованный v1-контракт host/targets, генератор манифеста, существующие фикстуры и документацию. Добавление и копирование маркированной строки, изменение её текста или перенос в другой файл проваливают gate. Удаление наследованной строки допустимо при сохранении N−1 ABI. Если объект базы отсутствует в shallow checkout, подготовить полную историю SDK перед приёмкой. Для остальных репозиториев проверяются каталоги кода конкретной карточки.
2. **Запрет обходных костылей и дублирующих DSL в хост-репозитории:** категорически запрещены monkey-patching, рефлексия, дублирование приватных классов SDK, параллельный YAML DSL генерации схемы БД поверх `SchemaTable`, локальные `dependency_overrides` на форки или вторые базы данных (наподобие удаляемой `BridgeDatabase`). Любое расширение точки стыковки оформляется чистым универсальным контрактом в `Phase 00`.
3. **Защита семантического ABI (`dart_apitool 0.23.2`):** все расширяемые публичные классы в `contracts/*` маркируются модификатором `abstract base class` (разрешён только `extends`, запрещён `implements`), а CI блокирует любые несовместимые по `N-1` изменения сигнатур публичных баррелей.

```mermaid
flowchart LR
    subgraph Phase00["Phase 00: Чистые продуктово-нейтральные Upstream PRs (0 строк 'aifina')"]
        P01["P0.1 erp-sdk: axioma_utils + axioma_core (Rfc8785Jcs, Euclidean MoneyAllocation, .axlic paidThrough)"]
        P02["P0.2 erp-sdk: axioma_data + axioma_authz + schema_export (PG 3.5.19, axioma_ledger_guard, Temporal split)"]
        P03["P0.3 erp-sdk: axioma_finance + axioma_tax + regcontent (CumulativeTargetPoster, N-ary Settle, .atcp v2)"]
        P04["P0.4 erp-sdk: 17-й пакет axioma_agentools + axioma_ir + plg_module_epoch + AxDataGrid"]
        P05["P0.5 agentools: ambientTx L3 + lease_token + Stateless MCP 2026-07-28 + x-provenance"]
        P06["P0.6 billium: contracts-dart JCS + белый список economicContentSha256 ('2026-12'/'2027-01')"]
        P07["P0.7 tariffler (paid_through_period) + vaulter (423 LegalHold commit/restore) + knowkit + proxyma"]
    end

    P01 --> P02 --> P03 --> P04
    P05 --> P04
    P04 & P06 & P07 --> GATE["нейтральность SDK + schema_export parity + DAG/матрица 17 пакетов + dart_apitool PASS"]
```

---

## 2. Пакеты `packages/erp-sdk` (`P0.1 .. P0.4`)

### 2.1 `[UPSTREAM PR P0.1]` — `axioma_utils` + `axioma_core` + `ExtSchemaModule`: Двухкодековый JCS, евклидов `MoneyAllocation`, `TufVerifierPort` и `.axlic`

| Файл в `packages/erp-sdk` | Действие | Точное инженерное изменение (реальные классы и сигнатуры) |
|---|---|---|
| `packages/axioma_utils/lib/src/json/rfc8785_jcs.dart` | **Create** | Класс `abstract final class Rfc8785Jcs` (`0` внешних зависимостей): сортировка ключей UTF-16BE (`String.compareTo`), отказ на одиночных суррогатах `0xD800..0xDFFF` (`JcsLoneSurrogateException extends CanonicalJsonError`), барьер I-JSON `±9_007_199_254_740_991` (`±(2^53 - 1)`, `JcsUnsafeIntegerException`), нормализация `-0.0 -> "0"` |
| `packages/axioma_utils/lib/src/json/canonical_json.dart` | **Modify** | В этом файле объявить оба новых подтипа `CanonicalJsonError` в той же Dart-библиотеке, сохранив модификатор `final` существующего класса и совместимость перехвата ошибок. Переименование существующего UTF-8 кодека в `CanonicalJsonUtf8V1` (с `@Deprecated('Use Rfc8785Jcs on external seams or CanonicalJsonUtf8V1 for local hashes')` алиасом `CanonicalJson`) для сохранения неизменности исторических `tax_calculation.facts_hash` и `CanonicalDecisionTrace` |
| `packages/axioma_utils/lib/src/money/allocation.dart` | **Modify** | Расширение существующего `MoneyAllocation` на евклидово деление по модулю (`rem = (|m| * w) % W >= 0`, `q = ((|m| * w) - rem) ~/ W`), совместимые имена `divRoundedBigInt` и `RoundingMode.halfAwayFromZero` поверх существующих `divRounded` и `RoundingMode.halfUp` (при точной половине — от нуля), детерминированный tie-break ключ Хамильтона `(-remainder, -weight, key ASC)` и строгую нечётность знака `(-m).allocate(w) == -(m.allocate(w))` (`OPUS-Z2-11..12`) |
| `packages/axioma_utils/lib/axioma_utils.dart` | **Modify** | Экспорт `Rfc8785Jcs`, `CanonicalJsonUtf8V1`, `JcsLoneSurrogateException`, `JcsUnsafeIntegerException` |
| `packages/axioma_core/lib/src/security/tuf_verifier_port.dart` | **Create** | Порт `abstract interface class TufVerifierPort` (`verifyTargetMetadata`, `listSecurityRevokedTargets`, `TufVerificationOutcome`) в `axioma_core`, **исключающий запрещённый импорт `axioma_regcontent` из `axioma_plugins`!** |
| `packages/axioma_core/lib/src/licensing/entitlement_envelope.dart` | **Create** | Модель 3-плоскостного конверта `AxiomaEntitlementEnvelope` (`.axlic`, `Ed25519` поверх `Rfc8785Jcs`, поаккаунтный `envelopeSeq >= 1` с карантином конфликтов `ENVELOPE_CONFLICT_QUARANTINE`, поля **`paidThroughPeriod` (`YYYY-MM`) и `slotPaidThrough`** для режима `LEGACY_STATUTORY_COMPLETION`, `tarifflerPolicyEpoch`, `K=3 из N=5` и `MonotonicClockGuard`, `OPUS-Z7-03..04`) |
| `packages/axioma_core/lib/axioma_core.dart` | **Modify** | Публичный экспорт `TufVerifierPort`, `AxiomaEntitlementEnvelope` и `MonotonicClockGuard` |
| `packages/axioma_data/lib/src/schema/modules/ext_schema.dart` | **Modify** | Таблица `ext_identity_link` в `ExtSchemaModule` с колонкой вытеснения **`superseded_by_link_id`**, отложенным композитным FK `(org_id, superseded_by_link_id)` и частичным индексом активной привязки `WHERE superseded_by_link_id IS NULL` |

### 2.2 `[UPSTREAM PR P0.2]` — `axioma_data` + `axioma_authz` + `tools/schema_export` + `tools/perf`: Страж `axioma_ledger_guard`, 8-параметровый парный RLS, сентинел-свободный `_TemporalDialect` и 3 барьера `sqlite3mc`

> **Критическое правило синхронности lockfile:** пакет `postgres` обновляется до **`^3.5.19`** (совместимость с PostgreSQL 19.0 + `Odyssey` transaction mode), а `sqlite3` — до **`^3.9.0`** (`sqlite3mc 2.7.1`) **одновременно во всех трёх манифестах**: `packages/axioma_data/pubspec.yaml`, `packages/axioma_authz/pubspec.yaml` и `tools/perf/pubspec.yaml`.

| Файл в `packages/erp-sdk` | Действие | Точное инженерное изменение |
|---|---|---|
| `packages/axioma_data/pubspec.yaml`, `packages/axioma_authz/pubspec.yaml`, `tools/perf/pubspec.yaml` | **Modify** | Подъём `postgres: ^3.5.19` во всех 3 файлах и `sqlite3: ^3.9.0` |
| `packages/axioma_authz/lib/src/rls/rls_compiler.dart` и `packages/axioma_data/lib/src/rls/policy_sql.dart` | **Modify** | (1) Роль **`axioma_ledger_guard`** (`NOLOGIN NOSUPERUSER NOBYPASSRLS`) для `SECURITY DEFINER SET search_path = pg_catalog` инвариантных триггеров + генерация парных политик `axg_guard_tenant` (`RESTRICTIVE FOR ALL`) и **`axg_guard_scope` (`PERMISSIVE FOR ALL TO axioma_ledger_guard` — обязательно `FOR ALL`, чтобы `SELECT ... FOR SHARE` никогда не возвращал `0` строк!)**; (2) 8-й параметр `p_allow_in_sandbox BOOLEAN DEFAULT FALSE` в `axioma.install_paired_force_rls`; (3) симметричный `v_sens_predicate` на `SELECT`, `INSERT`, `UPDATE USING` и `UPDATE WITH CHECK`; (4) InitPlan-предикат направлений `(%I IS NULL OR (SELECT axioma.scope_all_directions()) OR %I = ANY ((SELECT axioma.visible_direction_ids())::TEXT[]))` с явным `::TEXT[]` без небезопасного `LEAKPROOF` (`OPUS-Z1-01..06`) |
| `packages/axioma_data/lib/src/db/dialect/temporal_dialect.dart`, `finance_dialect.dart` и `tools/schema_export/` | **Create / Modify** | Single-source кодогенератор DDL из `SchemaTable` (`_TemporalDialect` + `_FinanceDialect`, без YAML DSL): сплит `TemporalColumns` на `superseded_by_id` + **`superseded_at`** (`CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL))`), отложенный FK `(org_id, superseded_by_id) DEFERRABLE INITIALLY DEFERRED`, сентинел-свободный `EXCLUDE USING gist (... daterange(axioma.parse_iso_date(valid_from), ...))` / `int8range` (SQLite `IS NULL OR <`), полноколоночный триггер `IS NOT` `supersede_only`, `WORM + BEFORE TRUNCATE` и CI-гейт паритета `schema_export` (`OPUS-Z1-14..16, Z7-08..11`) |
| `packages/axioma_authz/policies/generated.sql` | **Modify** | Перегенерация эталонного SQL-снапшота политик (вкл. `axioma_ledger_guard` и хелперы `app_is_sandbox()`, `app_placement_epoch()`, `is_valid_iso_date()`, `parse_iso_date()`) для `catalog_diff.dart` |
| `packages/axioma_data/lib/src/db/connection/connect.dart` | **Modify** | (1) 1-RTT пролог PG 19: 8 GUC через `set_config(..., true)` + `axioma.assert_write_admission(org_id)` + разделяемый замок тенанта **`pg_advisory_xact_lock_shared(hashtextextended('org:' || org_id, 0))`** на пишущих транзакциях; (2) 3 fail-closed барьера `sqlite3mc`: `pragma_cipher`, `sqlite_master` и **`SELECT foreign_keys FROM pragma_foreign_keys` (`== 1`)** (`OPUS-Z1-05, Z1-15, Z7-01`) |
| `packages/axioma_data/lib/src/jobs/work_persistence.dart`, `durable_jobs.dart` и `cmd_receipt` | **Modify** | `lockOrderedKeys(Iterable<String> keys)`; монотонное ограждение **`lease_token`** при перехвате протухших `IN_PROGRESS` записей `cmd_receipt`; расширение `RuntimeAuthority` полями `placement_epoch`, `effect_lease_epoch`, `high_water_doc_number_jcs` и статусом `PARKED_BY_KILL_SWITCH`; запрет сырых ПДн в `imp_batch` / `imp_row` (`OPUS-Z5-16, Z7-06, Z7-12`) |
| `packages/axioma_data/lib/src/schema/modules/cst_schema.dart` и `reporting/rollup_watermark.dart` | **Create** | Модуль `CstSchemaModule` + фоновый `StudioIndexManager` (`CREATE INDEX CONCURRENTLY` с `SET lock_timeout = '2s'`); таблица и координатор бездырочной вотермарки роллапов `rpt_rollup_watermark` (`pg_snapshot_xmin`, `OPUS-Z8-17`) |
| `packages/axioma_authz/lib/src/sod/sod_evaluator.dart`, `audit/obligations.dart` и `reporting/query_compiler.dart` | **Modify** | Статическая проверка SoD по объединению всех назначенных пользователю ролей и динамическая проверка SoD по человеческому `principal` (запрет обхода через смену активной персоны или делегирование ИИ, `OPUS-Z7-15..16`); fail-closed `AuditReadObligation`; `MandatorySecurityRewriter` + `QueryCostGuard` |

### 2.3 `[UPSTREAM PR P0.3]` — `axioma_finance`, `axioma_tax`, `axioma_regcontent` и `axioma_fiscal`: `CumulativeTargetPoster`, N-арный клиринг, `fin_storno_ceiling` и `.atcp v2`

| Файл в `packages/erp-sdk` | Действие | Точное инженерное изменение |
|---|---|---|
| `packages/axioma_finance/lib/src/application/cumulative_target_poster.dart` | **Create** | Универсальный постер кумулятивной цели `final class CumulativeTargetPoster<K>` (`delta = target(S_t) - postedBalance(K)`), переиспользуемый в ПБУ 18/02, решётке УСН, ПБУ 2/2008, агентских комиссиях и налоговых траншах (`Idea #3`) |
| `packages/axioma_finance/lib/src/infrastructure/schema/fin_schema.dart` и `ddl_policy.dart` | **Modify** | На `fin_journal_entry`: `storno_scope IN ('full', 'partial')`, `UNIQUE (org_id, id, book_code)`, `fin_entry_full_storno_once_uq` на `'full'`, 10 кодов `recon_bridge_code` (вкл. `'PRIOR_PERIOD_RESTATEMENT_84'`), `posting_period = substr(occurred_on, 1, 7)`; на `fin_journal_line` (+ `VIEW fin_posting_line`): `line_no 1..9000`, `±(10^15-1)`, `open_item_id`, 9 кодов `tax_diff_code`; таблицы **`fin_journal_corr_pair`** (`is_intra_synthetic`) и **`fin_storno_ceiling`** (`O(1)` потолок сторно под `axioma_ledger_guard`); на `fin_account_version`: `'contract_driven'` и `'suspense'` в `fx_reval_mode`, `superseded_at` (`OPUS-Z1-13, Z2-01..04`) |
| `packages/axioma_finance/lib/src/domain/journal.dart` и `lib/src/application/ledger.dart` | **Modify** | Поддержка частичных и полных Красных сторно (`storno_scope`), `Ledger.postSingleOffBalance()` через `000.OB`, генерация явных пар `fin_journal_corr_pair`, проверка симметрии `is_sensitive_entry` и `INV-FIN-03` |
| `packages/axioma_finance/lib/src/application/period_close.dart` | **Modify** | Многомерные таблицы замков `fin_period_lock` и `tax_period_lock` (`OPEN -> SOFT_CLOSED -> HARD_CLOSED -> BFO_APPROVED_SEALED` / `CAMERAL_CLOSED_SEALED`), проверка под `SELECT ... FOR SHARE`, токен `DualControl` для `HARD_CLOSED -> SOFT_CLOSED` и маршрутизатор `PeriodCloseService.resolveAdjustmentTarget` (`OPUS-Z1-07`) |
| `packages/axioma_finance/lib/src/application/settlement.dart` | **Create** | Клиринговый движок открытых позиций `SettlementAllocationEngine` над **`fin_open_item`** (4-компонентная проверка закрытия вкл. `open_nu_base_minor = 0`, `agency_principal_party_id`, `fx_settlement_mode`, `vat_rate_code`, `AR_CREDIT_MEMO`/`AP_DEBIT_MEMO`) и N-арными **`fin_settlement_batch` + `fin_settlement_leg`** (`+ VIEW fin_settlement_allocation`), гард `UNALLOCATION` перед сторно (`OPUS-Z2-05..07`) |
| `packages/axioma_finance/lib/src/application/fx.dart` | **Modify** | `FxRevaluation` в `BigInt` + `rate_nano` (`10^9`) для 5 режимов `fx_reval_mode` (`monetary_spot`, `monetary_deferred_nu`, `contract_driven`, `net_foreign_investment`, `non_monetary_historical`) |
| `packages/axioma_tax/lib/src/domain/model/rate_schedule.dart`, `facts.dart` и `payer_state.dart` | **Modify** | `WindowedSliceSchedule` (`MONTH × YEAR` с `minMonthlyFloorParamRef`), `taxPointDateOverride`, `applyMonotonicCapDelta` и `CashBasisSplitEvent` |
| `packages/axioma_regcontent/lib/src/format/manifest.dart`, `payload_validator.dart`, `regulatory_client.dart`, `verify/tuf.dart` | **Modify** | `TufVerifier implements TufVerifierPort`; ацикличный `.atcp v2` с поддержкой многофайловых деклараций **`files[]`** (`fileUnitMapping`, `priznSvedSource` с резолюцией книг из `base_snapshot_id`) и полного тотального **`KsRuleAst`** (`for_each_row`, `for_each_group`, `row_field`, `group_sum`, `peer_cell`, `period_shift`, `period_map`, нормализация масштаба `FULL_RUB_HALF_UP -> round * 100` копеек, `OPUS-Z3-17..20`) |
| `packages/axioma_fiscal/lib/src/adapters/ru_ffd/tax_bridge/preparer.dart` | **Modify** | Поддержка кодов тега ФФД 1.2 `1199`: `7` (`5%`), `8` (`7%`), `9` (`5/105`), `10` (`7/107`), `11` (`22%`), `12` (`22/122`) |

### 2.4 `[UPSTREAM PR P0.4]` — 17-й ядровый пакет `axioma_agentools`, `axioma_ir`, `plg_module_epoch` и `AxDataGrid`

> **Атомарный закон синхронности матриц графа (`checkLintMatrix`):** добавление 17-го пакета `packages/axioma_agentools` взамен удаляемого прототипа `packages/agentools_bridge` **обязано в одном коммите** обновить `expectedCorePackages = 17` и граф в `tools/dep_graph_check/lib/dep_graph_check.dart`, `tools/axioma_lints/lib/src/dep_matrix.dart`, корневом `pubspec.yaml` и `tools/schema_export/pubspec.yaml`.

```dart
// Синхронное дополнение в ОБА файла:
// 1) tools/dep_graph_check/lib/dep_graph_check.dart (kAllowedDirect, expectedCorePackages = 17)
// 2) tools/axioma_lints/lib/src/dep_matrix.dart (_direct)
  'axioma_agentools': {'axioma_core', 'axioma_data', 'axioma_authz', 'axioma_utils'},
  'axioma_mcp': {'axioma_core', 'axioma_agentools'},
  'axioma_assistant': {'axioma_mcp', 'axioma_agentools', 'axioma_core', 'axioma_data'},
```

| Файл / Каталог в `packages/erp-sdk` | Действие | Точное инженерное изменение |
|---|---|---|
| `packages/agentools_bridge/` | **Delete** | Полное удаление неотслеживаемого L1-прототипа (`BridgeDatabase`, `sqlite3: ^2.9.0`, `_pendingToken`) |
| `packages/axioma_agentools/` | **Create** | 17-й пакет (`declared_level: L3`): `AgtSchemaModule` (`agt_events`, `agt_idempotency_records` с `lease_token`, `agt_confirmation_tokens` с `bound_policy_epoch` и `bound_engagement_epoch`, `agt_scenario_runs` с **`pivot_step_idx`**, `agt_autonomy_grants` с `issuer_engagement_epoch`, `agt_taint_envelope`), канонический порядок замков `TX2` (`fin_period_lock FOR SHARE` $\to$ `policy_epoch` $\to$ `engagement_epoch` $\to$ `autonomy_grant` $\to$ `confirmation_token` $\to$ `cmd_receipt`), `AxiomaDescriptorSynthesizer` (`x-provenance`, `annotations <-> _meta`) |
| `packages/axioma_assistant/`, `packages/axioma_mcp/` и `packages/axioma_sync/` | **Modify** | Удаление дублирующих `AssistantPendingActions` и legacy `ConfirmationPackage`; `SpotlightingEncoder`, `FrozenPlanBounds`, `PiiScrubber`, `ZeroRawNumberValidator` в `axioma_assistant` и `McpDartTransport` в `axioma_mcp` |
| `tools/dep_graph_check/lib/dep_graph_check.dart` и `tools/axioma_lints/lib/src/dep_matrix.dart` | **Modify** | `expectedCorePackages = 17` + синхронные рёбра `axioma_agentools` и `contracts/*` (`checkLintMatrix` == `0` нарушений) |
| `contracts/axioma_ir/` и `contracts/axioma_query_dsl/` | **Create** | `axioma_ir` (`AxiomaIrNode`, `AxiomaIrBundle`, квитанция аттестации промоушена **`PublishAttestation`**, детерминированное именование `<= 63B` **`plg_<short>_<uid8>`** через `BLAKE3`, `ProCodeHookRef`) и `axioma_query_dsl` (`SourceQuery`, `.balances()`, `.turnovers()`, `.asOf()`, `.withChildAggregates()`, `OPUS-Z5-01..06`) |
| `contracts/axioma_module_api/`, `contracts/axioma_cli/`, `contracts/axioma_dev_sdk/`, `contracts/axioma_dev_mcp/` | **Modify / Create** | `axioma_dev_sdk 2.0` (`AxiomaModuleBuilder`, `PostingContributor` с батчевым `prefetch`), `StudioAstPatcher` и `dart_apitool` гейт в `axioma_cli`, сервер `axioma_dev_mcp` |
| `packages/axioma_ui/lib/catalog/ax_data_grid.dart` и `lib/catalog/adapters/grid_trina.dart` | **Create / Modify** | Двурежимный антикоррупционный фасад `AxDataGrid` (`editableSheet` поверх `trina_grid_lean` + `analyticalPivot` на `two_dimensional_scrollables` и `Int64List`); изоляция прямых классов `Trina*` |
| `packages/axioma_plugins/lib/src/security/kill_switch.dart` и `lib/src/registry/plugin_registry.dart` | **Create / Modify** | 4-барьерный `KillSwitchSnapshot` в RAM **+ таблица БД `plg_module_epoch`** (проверяемая в `assert_write_admission` против зависших пишущих транзакций!) + кросс-платформенная матрица песочниц (`third_party_wasm` на Win/macOS/Linux; `third_party_isolated_proc` в `bwrap` только на Linux, `OPUS-Z5-07..10`) |

---

## 3. Пакеты `packages/agentools` и `packages/billium` (`P0.5 .. P0.6`)

### 3.1 `[UPSTREAM PR P0.5]` — `packages/agentools`: `ambientTx` L3, `lease_token`, токен-граничный `ForbiddenContextArgumentGuard` и `x-provenance`

| Файл в `packages/agentools` | Действие | Точное инженерное изменение |
|---|---|---|
| `dart/agentools/pubspec.yaml` и `dart/agentools_mcp_dart/pubspec.yaml` | **Modify** | Выравнивание `sdk: ^3.13.0`, `mcp_dart: ^2.4.4`, `postgres: ^3.5.19` |
| `dart/agentools/lib/src/confirmation/sql_confirmation_token_store.dart` | **Modify** | Поддержка внешнего транзакционного контекста `SqlExecutor? ambientTx` в `consume()`, `refineOutcome()` (и `supersede()`) для атомарного погашения токена и записи `cmd_receipt` в одной физической транзакции БД |
| `dart/agentools/lib/src/idempotency/sql_idempotency_store.dart` и `persistence/sql_event_store.dart` | **Modify** | Поддержка `ambientTx`, стратегия PG 19 `INSERT ... ON CONFLICT DO SELECT FOR UPDATE RETURNING` (`T14`), ограждение **`lease_token`** при перехвате протухших ключей и модель саги с барьером необратимости **`pivotStepIndex`** (`213/213` векторов `spec/v1` и `51/51` мутантов) |
| `dart/agentools_mcp_dart/lib/src/stateless_http_guard.dart`, `mrtr_state_sealer.dart` и `mcp_dart_transport.dart` | **Create / Modify** | Серверный профиль **Stateless Streamable HTTP MCP `2026-07-28`** в `stateless_http_guard.dart` (`405` на `GET`/`DELETE`, `server/discover`, сверка `MCP-Protocol-Version`/`Mcp-Method`/`Mcp-Name`, токен-граничный **`ForbiddenContextArgumentGuard`** `{(^|_)(org|tenant|actor|subject|persona|rls|trusted|impersonat)(_|$), company_id, account_id, role_id, placement_epoch, policy_epoch}`, валидация `x-provenance` и согласованности `annotations <-> _meta` по [mcp-tool-descriptor.v1.schema.json](../../examples/schemas/mcp-tool-descriptor.v1.schema.json)), `MrtrStateSealer` и клиентский `McpDartTransport` (`mcp_dart: ^2.4.4`) |

### 3.2 `[UPSTREAM PR P0.6]` — `packages/billium`: Контракты `billium_contracts` (`Rfc8785Jcs`, белый список `economicContentSha256` и ревизии `'2026-12'` / `'2027-01'`)

| Файл в `packages/billium` | Действие | Точное инженерное изменение |
|---|---|---|
| `specs/versions/{0.2.0,0.3.0}/schema/accounting/fact.v1.json`, `reconciliation/account_balance.v1.json`, `specs/versions/index.json` (`"current": "0.3.0"`) и `specs/type-map.json` | **Create / Modify** | Продуктово-нейтральная JSON Schema ревизий `['2026-10', '2026-12', '2027-01']` для 10 фактов субкниги AR: **нормализованный по белому списку `economicContentSha256`** (`minorUnits` по экспоненте ISO 4217, даты `'YYYY-MM-DD'`, без технических полей `specRevision`, `occurredAt`, `cursorSeq`, `digest`), `settledAdvanceRefs` для строки `5б` СФ/УПД, `UPFRONT_ACT_DEFERRED_98_01`, `0` номеров счетов ГК (`OPUS-Z7-17`) |
| `packages/contracts-dart/lib/src/generated/{currencies,spec_data,envelopes,problem_codes}.g.dart` и `packages/contracts-dart/lib/src/accounting_fact_helpers.dart` | **Modify / Create** | Не менять существующий реестр `problem-codes.json` (`ProblemCode.validationInvalid` и `ProblemCode.schemaUnsupported` уже закреплены в `0.1.0` и `snapshots/problem-code.json`). Обновить lock обеих ревизий `0.2.0`/`0.3.0` (`build-lock.py`) и перегенерировать PHP/Dart выходы для `0.3.0` (`2027-01`) через `export-php.py` и `export-dart.py`; негенерируемые хелперы `SettledAdvanceRef` и `computeSourceFactRef` / `computeEconomicContentSha256` (3-way сверка `noopAlreadyApplied` vs `PAYLOAD_CONFLICT_SAME_FACT_REF`) вынести в `lib/src/accounting_fact_helpers.dart` |
| `packages/contracts-dart/test/jcs_conformance_shared_test.dart` | **Create** | Общий межъязыковой корпус векторов `Rfc8785Jcs` (`UTF-16` суррогаты, границы `±9007199254740991`, отказ на нецелых числах `BC-ID-16` без `double` в `lib/`, евклидов `MoneyAllocation`) |

---

## 4. Разделяемые сервисы экосистемы (`P0.7`: `tariffler`, `vaulter`, `knowkit`, `proxyma`)

| Репозиторий | Целевые файлы / модули | Продуктово-нейтральное расширение (`0` строк `'aifina'`) |
|---|---|---|
| **`packages/tariffler`** | `packages/core/src/Catalog/SlotRegistry.php`, `packages/core/src/Access/SignedSnapshotExporter.php` (сохраняя `#[Spi]`), `packages/core/database/seeders/AccountingSlotsSeeder.php`, `packages/core/composer.json`, `packages/core/tests/Access/SignedSnapshotExporterTest.php` | Регистрация платформенных слотов `app:accounting` и `conf:*`, экспорт подписанного среза Плоскости C `SignedSnapshot` (`entitlement.snapshot.v1` с монотонным `policy_epoch`, `activeSlots`, `quotas` и полями оплаченного горизонта **`paid_through_period` / `slot_paid_through`** для режима `LEGACY_STATUTORY_COMPLETION`, `OPUS-Z7-03`) |
| **`packages/vaulter`** | `packman.json` (`"Custody"` в `vaulter-core.owns`), `packages/core/src/Custody/RetentionProfileRegistry.php`, `packages/core/src/Custody/NodeDeletionGuard.php`, `packages/drive/src/Repositories/FileRevisionStoreRepository.php`, `packages/drive/src/Actions/Files/RestoreFileRevisionAction.php`, `packages/drive/src/Models/FileRevision.php`, `workers/typst-render-pool/`, `packages/core/tests/Custody/RetentionNodeDeletionGuardTest.php` | (1) Профили удержания (`STD_5Y`, `INSURANCE_6Y`, `FIXED_ASSET_5Y_POST_EXIT`, `NK283_LOSS_CARRYFORWARD`, `TAX_AUDIT_ART89_93_HOLD`, `HR_50Y`, `HR_75Y`, `PDN_CONSENT_3Y`, `LITIGATION_HOLD`) с жёстким ответом **`HTTP 423 Locked` не только на `DELETE`, но и на перезапись содержимого новой версией (`create`/`markSuperseded`/`commitNewVersion`) и откат ревизии `RestoreFileRevisionAction`** при активном Legal Hold, плюс разрешение только append-only архивных перештамповок `.sig.vN` CAdES-A; (2) **обязательная проверка принадлежности `tenant_id` / `org_id` при привязке `Claim-Check` `node_id`** (закрытие кросс-тенантной кражи файла по угаданному ID, `OPUS-Z6-08..11`); (3) воркер `Typst 0.15.1` (`PDF/A-2u`, `PDF/A-3u`) |
| **`packages/knowkit`** | `python/knowkit-worker/src/knowkit_worker/parsers/pdf/pdf_hidden_text_sanitizer.py`, `python/knowkit-worker/src/knowkit_worker/parsers/pdf/engine.py`, `python/knowkit-worker/src/knowkit_worker/ocr/hsv_stamp_remover.py`, `python/knowkit-worker/src/knowkit_worker/ocr/engine.py`, `packages/answer/src/Application/R0SubstringGuard.php`, `packages/answer/src/Application/CitationValidator.php`, `python/knowkit-worker/tests/ocr/test_ocr_preprocessors.py`, `tests/answer/grounding/R0SubstringGuardTest.php` | (1) Санитайзер скрытых слоёв PDF до OCR (`TextRenderMode == 3`, `opacity < 0.05`, кегль `< 3.0 pt`, вне `CropBox` -> `PROMPT_INJECTION_ATTEMPT`); (2) Цветовой препроцессор снятия синих/фиолетовых печатей в HSV (`H ∈ [195°, 265°], S > 0.28, V > 0.25`) перед `Docling TableFormer`; (3) Пост-фильтр `R0SubstringGuard` с битемпоральным предикатом `[valid_from, valid_to)` |
| **`packages/proxyma`** | `packman.json` (`"Webhooks"`, `"Egress"`, `"Tls"` в `proxyma-core.owns`), `packages/core/src/Webhooks/PxmWebhookVerifier.php`, `packages/core/src/Egress/Guards/DraftOnlyPayloadGuard.php`, `packages/core/src/Tls/GostMtlsProfileRegistry.php`, `packages/core/tests/Egress/DraftOnlyPayloadAndWebhookTest.php` | (1) Верификатор входящих банковских вебхуков `pxm_webhook_verifier` (RFC 7515 JWS `alg: "gost34.10-2012"` и кэшируемые JWK `RS256`); (2) Выходной фильтр `DraftOnlyPayloadGuard`: вырезание `digestSignatures`/`cmsSignature` и жёсткая блокировка URL подписания/списания (`/sign`, `/confirm`, `/execute-payment`) с `403 PXM_SIGNING_FORBIDDEN` |

---

## 5. Чеклист приёмки `Phase 00` перед открытием `Phase 01`

Ни одна продуктовая фаза (`Phase 01..12`) не стартует, пока не приняты все 7 карточек. На уровне фазы проверяются собранные по их репозиториям доказательства следующих шести условий.
1. Проверка нейтральности `erp-sdk` из §1 проходит на принятом коммите. Для `agentools`, `billium` и четырёх репозиториев `P0.7` взять явно перечисленные в §5 соответствующей карточки каталоги кода и контрактов. Проверить наличие каждого обязательного пути. Поиск `rg -i -F aifina` возвращает `1` при отсутствии совпадений, `0` означает нарушение, остальные коды означают ошибку проверки.
2. В `packages/erp-sdk`: `dart run tools/dep_graph_check/bin/dep_graph_check.dart` подтверждает `expectedCorePackages == 17`, `0` циклов и 100% совпадение `kAllowedDirect` с `_direct`, а `dart run tools/schema_export/bin/verify_parity.dart` подтверждает идемпотентность и отсутствие дрейфа сгенерированного DDL для PG 19 и SQLite 3.
3. Все 3 манифеста (`axioma_data`, `axioma_authz`, `tools/perf`) разрешают единую версию `postgres >= 3.5.19` без расщепления lockfile.
4. Пакет `axioma_plugins` не имеет ни прямой, ни транзитивной зависимости на `axioma_regcontent` (проверка TUF идёт строго через `TufVerifierPort` в `axioma_core`).
5. В `packages/axioma_agentools` и `packages/agentools`: пройдены `213/213` векторов `spec/v1` L1–L3, отбиты `51/51` мутантов `p6.2-admission` (вкл. `lease_token`, `pivotStepIndex` и токен-граничный `ForbiddenContextArgumentGuard`) и пройдены dual-DB интеграционные тесты (`SQLite 3 WAL STRICT === PostgreSQL 19 FORCE RLS` + `axioma_ledger_guard`).
6. Семантический дифф `dart_apitool 0.23.2` на `axioma_contracts`, `axioma_module_api`, `axioma_dev_runtime`, `axioma_cli`, `axioma_dev_sdk` фиксирует `0` ломающих изменений обратной совместимости.
