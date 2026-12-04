# 03. Пофайловый чертёж `Upstream PRs` (`Phase 00`: `P0.1 .. P0.7`) и Закон `Zero-Workaround`

> **Родительский хаб:** [S05-formal-invariants-golden-tax-and-upstream-prs.md](../S05-formal-invariants-golden-tax-and-upstream-prs.md)
> **Нормативная база ADR:** [DECISIONS.md](../../DECISIONS.md), [ADR-008, ADR-003 и ADR-004](../../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-010, ADR-014 и ADR-015](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-018..024](../../decisions/03-metadata-ledger-and-zero-reposting.md), [ADR-025 и ADR-029](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [ADR-036..040](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [ADR-050 и ADR-051](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-054](../../decisions/08-skd2-ux-and-1c-migration.md), [ADR-058..063](../../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066 и ADR-070](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Назначение:** Исчерпывающая пофайловая спецификация всех продуктово-нейтральных апстрим-коммитов `Phase 00` в живые репозитории `packages/erp-sdk`, `packages/agentools`, `packages/billium`, `packages/tariffler`, `packages/vaulter`, `packages/knowkit` и `packages/proxyma` до написания первой строчки доменного кода `aifina`.

---

## 1. Архитектурный закон `Zero-Workaround Upstream PRs` (`ADR-008`)

1. **Абсолютная продуктовая нейтральность (`0` упоминаний `'aifina'`):** во всех разделяемых репозиториях экосистемы (`packages/erp-sdk`, `packages/agentools`, `packages/billium/packages/contracts-dart`, `packages/tariffler`, `packages/vaulter`, `packages/knowkit`, `packages/proxyma`) запрещены любые строковые идентификаторы, константы или условные ветки со словом `'aifina'` / `'AiFina'` (регулярное выражение CI-гейта: `(?i)\baifina\b` на `lib/`, `contracts/`, `src/` возвращает строго **`0` совпадений**).
2. **Запрет обходных костылей в хост-репозитории:** категорически запрещены monkey-patching, рефлексия, дублирование приватных классов SDK, локальные `dependency_overrides` на форки или вторые базы данных (наподобие удаляемой `BridgeDatabase`). Любое расширение точки стыковки оформляется чистым универсальным контрактом в `Phase 00`.
3. **Защита семантического ABI (`dart_apitool 0.23.2`):** все расширяемые публичные классы в `contracts/*` маркируются модификатором `abstract base class` (разрешён только `extends`, запрещён `implements`), а CI блокирует любые несовместимые по `N-1` изменения сигнатур публичных баррелей.

```mermaid
flowchart LR
    subgraph Phase00["Phase 00: Чистые продуктово-нейтральные Upstream PRs (0 строк 'aifina')"]
        P01["P0.1 erp-sdk: axioma_utils + axioma_core (Rfc8785Jcs, TufVerifierPort, .axlic)"]
        P02["P0.2 erp-sdk: axioma_data + axioma_authz + perf (PG 3.5.19+, парный RLS, CstSchema, RuntimeAuthority)"]
        P03["P0.3 erp-sdk: axioma_finance/ledger + axioma_tax + regcontent (Multi-book, 000.OB, Settlement, Fx, .atcp v2)"]
        P04["P0.4 erp-sdk: 17-й пакет axioma_agentools + IR/QueryDSL/SDK 2.0 + AxDataGrid + KillSwitch"]
        P05["P0.5 agentools: ambientTx L3 + Stateless MCP 2026-07-28"]
        P06["P0.6 billium: contracts-dart JCS + 10 фактов billium.accounting.fact.v1 (economicContentSha256, 2027-01)"]
        P07["P0.7 tariffler (SignedSnapshotExporter) + vaulter + knowkit + proxyma (402-ФЗ, HSV, ГОСТ JWS / DraftGuard)"]
    end

    P01 --> P02 --> P03 --> P04
    P05 --> P04
    P04 & P06 & P07 --> GATE["Grep 'aifina' == 0 + checkLintMatrix(17) + dart_apitool PASS"]
```

---

## 2. Пакеты `packages/erp-sdk` (`P0.1 .. P0.4`)

### 2.1 `[UPSTREAM PR P0.1]` — `axioma_utils` + `axioma_core`: Двухкодековый JCS, `TufVerifierPort` и `.axlic`

| Файл в `packages/erp-sdk` | Действие | Точное инженерное изменение (реальные классы и сигнатуры) |
|---|---|---|
| `packages/axioma_utils/lib/src/json/rfc8785_jcs.dart` | **Create** | Класс `abstract final class Rfc8785Jcs` (`0` внешних зависимостей): сортировка ключей UTF-16BE (`String.compareTo`), отказ на одиночных суррогатах `0xD800..0xDFFF` (`JcsLoneSurrogateException extends CanonicalJsonError`), барьер I-JSON `±9_007_199_254_740_991` (`±(2^53 - 1)`, `JcsUnsafeIntegerException`), нормализация `-0.0 -> "0"` |
| `packages/axioma_utils/lib/src/json/canonical_json.dart` | **Modify** | Переименование существующего UTF-8 кодека в `CanonicalJsonUtf8V1` (с `@Deprecated('Use Rfc8785Jcs on external seams or CanonicalJsonUtf8V1 for local hashes')` алиасом `CanonicalJson`) для сохранения неизменности исторических `tax_calculation.facts_hash` и `CanonicalDecisionTrace` |
| `packages/axioma_utils/lib/src/money/allocation.dart` | **Modify** | Расширение `MoneyAllocation` детерминированным tie-break ключом Хамильтона `(-remainder, -weight, key ASC)` и строгой антисимметрией знака `(-m).allocate(w) == -(m.allocate(w))` |
| `packages/axioma_utils/lib/axioma_utils.dart` | **Modify** | Экспорт `Rfc8785Jcs`, `CanonicalJsonUtf8V1`, `JcsLoneSurrogateException`, `JcsUnsafeIntegerException` |
| `packages/axioma_core/lib/src/security/tuf_verifier_port.dart` | **Create** | Порт `abstract interface class TufVerifierPort` (`verifyMetadataChain`, `checkTargetRevocation`, `TufVerificationOutcome`) в `axioma_core`, **исключающий запрещённый импорт `axioma_regcontent` из `axioma_plugins`!** |
| `packages/axioma_core/lib/src/licensing/entitlement_envelope.dart` | **Create** | Универсальная модель 3-плоскостного конверта `AxiomaEntitlementEnvelope` (`.axlic`, `Ed25519` поверх `Rfc8785Jcs`, монотонный `envelopeSeq >= 1` с проверкой `7 -> 8 -> 7`, привязка `planeAInstance.instanceId`, `tarifflerPolicyEpoch`, пороговый верификатор железа `K=3 из N=5` и `MonotonicClockGuard`) рядом с `OfflineLease` и `Ed25519LicenseVerifier` |
| `packages/axioma_core/lib/axioma_core.dart` | **Modify** | Публичный экспорт `TufVerifierPort`, `AxiomaEntitlementEnvelope` и `MonotonicClockGuard` |
| `packages/axioma_data/lib/src/schema/modules/ext_schema.dart` | **Modify** | Добавление тенантной таблицы `ext_identity_link` (`id`, `org_id`, `external_system`, `entity_kind`, `external_id`, `internal_ulid`, `external_bigint_id`, `created_at`; `UNIQUE (org_id, external_system, entity_kind, external_id)`) строго в `ExtSchemaModule` (владеющий префиксом `'ext_'` в `DdlPolicy.validateTable()`) |

### 2.2 `[UPSTREAM PR P0.2]` — `axioma_data` + `axioma_authz` + `tools/perf`: Синхронный PG 19 драйвер, парный RLS, `CstSchemaModule` и `RuntimeAuthority`

> **Критическое правило синхронности lockfile:** пакет `postgres` обновляется с `^3.5.12` до **`^3.5.19`** (совместимость с протоколом и типами PostgreSQL 19.0 + `Odyssey` transaction mode), а `sqlite3` — до **`^3.9.0`** (Native Assets Build Hooks для `sqlite3mc 2.7.1`) **одновременно во всех трёх манифестах**:
> 1. `packages/axioma_data/pubspec.yaml`
> 2. `packages/axioma_authz/pubspec.yaml`
> 3. `tools/perf/pubspec.yaml`

| Файл в `packages/erp-sdk` | Действие | Точное инженерное изменение |
|---|---|---|
| `packages/axioma_data/pubspec.yaml`, `packages/axioma_authz/pubspec.yaml`, `tools/perf/pubspec.yaml` | **Modify** | Подъём `postgres: ^3.5.19` во всех 3 файлах и `sqlite3: ^3.9.0` |
| `packages/axioma_authz/lib/src/rls/rls_compiler.dart` и `packages/axioma_data/lib/src/rls/policy_sql.dart` | **Modify** | Генерация в `renderRls` обязательной пары политик на каждую тенантную таблицу под `ENABLE + FORCE ROW LEVEL SECURITY`: (1) `axg_tenant AS RESTRICTIVE FOR ALL TO axioma_app USING (org_id = (SELECT current_setting('axioma.org_id', true))) WITH CHECK (...)`; (2) `axg_scope_select / insert / update / delete AS PERMISSIVE` с предикатами активной персоны и `is_sensitive` (исключает возврат `0` строк на голой `RESTRICTIVE` — закрытие `Premortem К4`) |
| `packages/axioma_authz/policies/generated.sql` | **Modify** | Перегенерация эталонного SQL-снапшота политик для CI-диффа `catalog_diff.dart` |
| `packages/axioma_data/lib/src/db/connection/connect.dart` | **Modify** | 1-RTT транзакционный пролог из 8 GUC (`axioma.tenant_id`, `axioma.org_id`, `axioma.actor_id`, `axioma.active_persona`, `axioma.visible_direction_ids`, `axioma.read_sensitive`, `axioma.sandbox`, `axioma.placement_epoch`) строго через `set_config(..., true)` + `SET LOCAL statement_timeout` + крипто-пролог `sqlite3mc` (`PRAGMA cipher = 'chacha20'` с fail-closed проверкой `pragma_cipher`) |
| `packages/axioma_data/lib/src/jobs/work_persistence.dart` и `drift_work_persistence.dart` | **Modify** | Добавление метода `Future<void> lockOrderedKeys(Iterable<String> keys)`: лексикографическая сортировка дедуплицированных ключей перед захватом `pg_advisory_xact_lock(fnv1a32(key))` в PG 19 / `BEGIN IMMEDIATE` в SQLite (`0` встречных дедлоков `T08`) |
| `packages/axioma_data/lib/src/jobs/durable_jobs.dart` | **Modify** | Расширение `RuntimeAuthority` и `RuntimeAuthoritySchemaModule` таблицей `sys_runtime_lineage` (`lineage_id`, `db_writer_epoch`, `last_external_effect_seq`, `fenced_read_only`), контрактом внешнего якоря `ExternalAuthorityAnchorPort` и статусом `PARKED_BY_KILL_SWITCH` в `DurableJobStorage` (без инкремента `attempt_count`) |
| `packages/axioma_data/lib/src/schema/modules/cst_schema.dart` | **Create** | Модуль `final class CstSchemaModule extends SchemaModule` (`cst_entity_defs`, `cst_records`, `cst_lines`, `cst_reg_movements`, `cst_ref_edges`, `studio_packages`, `studio_revisions`, `studio_index_jobs`) + фоновый строитель индексов `StudioIndexManager` (`CREATE INDEX CONCURRENTLY` с `SET lock_timeout = '2s'`), экспорт в `packages/axioma_data/lib/axioma_data.dart` |
| `packages/axioma_authz/lib/src/audit/obligations.dart` и `packages/axioma_data/lib/src/tenancy/org_data_access.dart` | **Modify** | Синхронный fail-closed барьер `AuditReadObligation` в `AuthorizedDataAccess`: физическая вставка записи в `authz_read_audit` выполняется **строго до** возврата результата вызывающему коду |
| `packages/axioma_data/lib/src/reporting/query_compiler.dart` | **Modify** | Встраивание `MandatorySecurityRewriter` (фильтр `is_sensitive` на обе ноги проводки ГК до `GROUP BY`) и статического гейта индексов `QueryCostGuard` (`ERR_QUERY_MISSING_INDEX`) |

### 2.3 `[UPSTREAM PR P0.3]` — `axioma_finance` (`axioma_ledger` домен), `axioma_tax` и `axioma_regcontent`: Мультикнижная ГК, клиринг, валюта и `.atcp` v2

*(Физический пакет Главной книги на диске — `packages/axioma_finance` со схемой `FinSchemaModule` и фасадом `Ledger`; в `lib/` добавляется чистый баррель `axioma_ledger.dart` для модулей, которым нужны только примитивы проводки без прикладных сервисов.)*

| Файл в `packages/erp-sdk` | Действие | Точное инженерное изменение |
|---|---|---|
| `packages/axioma_finance/lib/src/infrastructure/schema/fin_schema.dart` и `packages/axioma_data/lib/src/schema/ddl_policy.dart` | **Modify** | На `fin_journal_entry`: `book_code`, `posting_group_id`, `recon_bridge_code`, `storno_mode`, 5-мерные даты (`economic_date`, `doc_signed_on`, `posting_period`, `tax_period_nu`, `vat_period`); на физической `fin_journal_line` (+ совместимый `VIEW fin_posting_line`, **`0` колонок `pr_amount_minor`/`vr_amount_minor`**): `book_code`, `is_red_storno`, `storno_of_line_id`, `nu_amount_minor`, `qty_micro`, `recon_bridge_code`, `pbu18_origin`, `tax_diff_code`, `contract_id`, `dimension_set_id`, `is_sensitive_entry` + таблицы `fin_dimension_set` (`BLAKE3`), `fin_dimension_set_entry`, `fin_open_item`, `fin_settlement_allocation`, `fin_fx_revaluation`; на `fin_account_version`: `account_class`, `account_kind`, `is_postable`, `disallow_negative_balance`, `fx_reval_mode`, `pbu18_category`, `subkonto_schema` |
| `packages/axioma_finance/lib/src/domain/journal.dart` и `lib/src/application/ledger.dart` | **Modify** | Поддержка `is_red_storno` в `PostLeg` / `ReverseRequest` (`storno_mode = 'red_negative'`), метод одностороннего забалансового постинга `Ledger.postSingleOffBalance()` через мост `000.OB` (`I1a` + `I1b`), 4-колонный потолок `I3` `(amount_minor, base_amount_minor, nu_amount_minor, qty_micro)` и `INV-FIN-03` |
| `packages/axioma_finance/lib/src/application/period_close.dart` | **Modify** | Добавление 4-го неотменяемого статуса периода `bfo_approved_sealed` и детерминированного маршрутизатора опоздавших документов ПБУ 22/2010 `PeriodCloseService.resolveAdjustmentTarget` |
| `packages/axioma_finance/lib/src/application/settlement.dart` | **Create** | Универсальный клиринговый движок открытых позиций `SettlementAllocationEngine`: 3 append-only режима (`direct_on_pay`, `clearing_entry`, 4-ногий `retro_reclass`), узкий замок договора и телескопическая формула остаточной пропорции налога на авансах (`0` зависших копеек), экспорт в `axioma_finance.dart` |
| `packages/axioma_finance/lib/src/application/fx.dart` | **Modify** | Реализация `FxRevaluation` в `BigInt` + `rate_nano` (`10^9`) для 4 режимов `fx_reval_mode`: `monetary_spot`, `monetary_deferred_nu`, `net_foreign_investment`, `non_monetary_historical` |
| `packages/axioma_tax/lib/src/domain/model/rate_schedule.dart` и `lib/src/domain/schedule_eval.dart` | **Modify** | Добавление `final class WindowedSliceSchedule extends RateSchedule` (композиция младшего окна `MONTH` и старшего кумулятивного окна `YEAR` с параметром пола `minMonthlyFloorParamRef`) |
| `packages/axioma_tax/lib/src/domain/facts.dart` и `lib/src/application/payer_state.dart` | **Modify** | Поле `BusinessDate? taxPointDateOverride` в `FactDates` (для архивных ставок по УКД/возвратам), монотонный распределитель потолков `applyMonotonicCapDelta` и модель `CashBasisSplitEvent` (пропорциональное расщепление начисленных налоговых корзин по доле фактической кассовой выплаты `P_actual / P_planned`) |
| `packages/axioma_regcontent/lib/src/format/manifest.dart`, `lib/src/validate/payload_validator.dart`, `lib/src/application/regulatory_client.dart`, `lib/src/verify/tuf.dart` | **Modify** | Реализация `implements TufVerifierPort` на `TufVerifier`; ацикличный `.atcp` `contentPackVersion: 2` (`0 tuf/` и `0 tufRoleDigests` внутри `.atcp`, внешний `.atcp-bundle`, `parentBaseVersionRange`, `coverage_registry.json`, `revocationAdvisory`, `TrustedImportClock` `90d`, канонический `KsRuleAst` с `const_bool`/`in_set`/`catalog_lookup.attr` и 4-случайная матрица версий в SQL `SAVEPOINT`) |
| `packages/axioma_fiscal/lib/src/adapters/ru_ffd/tax_bridge/preparer.dart` | **Modify** | Поддержка новых значений тега ФФД 1.2 `1199`: коды `7` (`5%`), `8` (`7%`), `9` (`5/105`), `10` (`7/107`), `11` (`22%`), `12` (`22/122`) в `RuFfdPreparer` |

### 2.4 `[UPSTREAM PR P0.4]` — 17-й ядровый пакет `axioma_agentools`, `IR / QueryDSL / SDK 2.0`, `AxDataGrid` и `KillSwitchSnapshot`

> **Атомарный закон синхронности матриц графа (`checkLintMatrix`):** добавление 17-го пакета `packages/axioma_agentools` взамен удаляемого неотслеживаемого прототипа `packages/agentools_bridge` **обязано в одном коммите** обновить обе независимые копии графа:
> 1. `tools/dep_graph_check/lib/dep_graph_check.dart`: `const expectedCorePackages = 17;` и `kAllowedDirect`;
> 2. `tools/axioma_lints/lib/src/dep_matrix.dart`: зеркальная константа `const _direct = <String, Set<String>>{...};`;
> 3. корневой `pubspec.yaml` и `tools/schema_export/pubspec.yaml`: маски `--scope` в `melos` (`checkTaggedLanes`).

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
| `packages/agentools_bridge/` | **Delete** | Полное удаление неотслеживаемого L1-прототипа (`BridgeDatabase`, `sqlite3: ^2.9.0`, `_pendingToken`, ресторанные фикстуры) |
| `packages/axioma_agentools/` | **Create** | 17-й ядровый пакет (`declared_level: L3`, `spec_rev: v1`): `AgtSchemaModule` (6 таблиц: `agt_events`, `agt_idempotency_records`, `agt_confirmation_tokens`, `agt_scenario_runs`, `agt_autonomy_grants`, `agt_taint_envelope`), `AxiomaSqlEventStore`, `AxiomaSqlIdempotencyStore`, `AxiomaSqlConfirmationTokenStore`, `AxiomaToolCoordinator` (2-TX Co-Commit с `cmd_receipt` + `editAndCommit()` за `< 10 мс` без LLM), `AxiomaPdpCommitAuthorizer`, `AxiomaDescriptorSynthesizer` |
| `packages/axioma_assistant/`, `packages/axioma_mcp/` и `packages/axioma_sync/` | **Modify** | Удаление дублирующих `AssistantPendingActions` (`AssistantQueueSchemaModule`) и legacy `ConfirmationPackage` (включая `host_registry.dart` и реэкспорты в `axioma_sync` в пользу `BoundConfirmationToken`); добавление `SpotlightingEncoder`, `FrozenPlanBounds`, `PiiScrubber`, `ZeroRawNumberValidator` в `axioma_assistant` и делегирование `POST /mcp/v1` в `McpDartTransport` |
| `tools/dep_graph_check/lib/dep_graph_check.dart` и `tools/axioma_lints/lib/src/dep_matrix.dart` | **Modify** | `expectedCorePackages = 17` + синхронные рёбра `axioma_agentools` и новых `contracts/*` (проверка `checkLintMatrix` == `0` нарушений) |
| `contracts/axioma_ir/` и `contracts/axioma_query_dsl/` | **Create** | Пакет `axioma_ir` (`AxiomaIrNode`, `AxiomaIrBundle`, `IrKeyLedger`, `ProCodeHookRef`) и пакет `axioma_query_dsl` (`SourceQuery<TCols, TRootGrain>`, `.balances()`, `.turnovers()`, `.asOf()`, `.asOfEach()`, `.withChildAggregates()` без fan-out) |
| `contracts/axioma_module_api/`, `contracts/axioma_cli/`, `contracts/axioma_dev_sdk/`, `contracts/axioma_dev_mcp/` | **Modify / Create** | Билдеры `axioma_dev_sdk 2.0` (`AxiomaModuleBuilder`, `CatalogDef`, `DocumentDef`, `PostingContributor` с батчевым `prefetch`), хирургический `StudioAstPatcher` и `dart_apitool` гейт в `axioma_cli`, сервер `axioma_dev_mcp` (4 ресурса, 10 тулов) |
| `packages/axioma_ui/lib/catalog/ax_data_grid.dart` и `lib/catalog/adapters/grid_trina.dart` | **Create / Modify** | Двурежимный антикоррупционный фасад `AxDataGrid` (`editableSheet` поверх очищенного вендоринга `trina_grid_lean` без `pdf` и `shadcn_ui` + `analyticalPivot` на `two_dimensional_scrollables` и буферах `Int64List` для `100k+` строк); сокрытие прямых классов `Trina*` за пределами адаптера |
| `packages/axioma_plugins/lib/src/security/kill_switch.dart` и `lib/src/registry/plugin_registry.dart` | **Create / Modify** | Атомарный 4-барьерный `KillSwitchSnapshot` (`< 5 мс` в RAM: HTTP, `/mcp` `Mcp-Name`, `CommandBus`/`PDP` + прерывание WASM/`bwrap`, перевод джобов в `PARKED_BY_KILL_SWITCH`) через `TufVerifierPort` из `axioma_core` |

---

## 3. Пакеты `packages/agentools` и `packages/billium` (`P0.5 .. P0.6`)

### 3.1 `[UPSTREAM PR P0.5]` — `packages/agentools`: Внешний `TransactionExecutor` L3 и Stateless MCP `2026-07-28`

| Файл в `packages/agentools` | Действие | Точное инженерное изменение |
|---|---|---|
| `dart/agentools/pubspec.yaml` и `dart/agentools_mcp_dart/pubspec.yaml` | **Modify** | Выравнивание `sdk: ^3.13.0`, `mcp_dart: ^2.4.4`, `postgres: ^3.5.19` |
| `dart/agentools/lib/src/confirmation/sql_confirmation_token_store.dart` | **Modify** | Расширение интерфейса `SqlExecutor` поддержкой переданного внешнего транзакционного контекста `SqlExecutor? ambientTx` в методах `consume()` и `supersede()`, чтобы погашение токена и запись `cmd_receipt` в `AxiomaDatabase` исполнялись в **одной** физической транзакции БД |
| `dart/agentools/lib/src/idempotency/sql_idempotency_store.dart` и `lib/src/persistence/sql_event_store.dart` | **Modify** | Поддержка `ambientTx` в `complete()` и `append()`, плюс диалектная стратегия PG 19 `INSERT ... ON CONFLICT DO SELECT FOR UPDATE RETURNING` (`T14`) при сохранении `213/213` зелёных векторов `spec/v1` и `51/51` мутантов |
| `dart/agentools_mcp_dart/lib/src/mcp_dart_transport.dart` | **Modify** | Полная реализация безсессионного профиля **Stateless Streamable HTTP MCP `2026-07-28`**: метод `server/discover`, строгая сверка HTTP-заголовков `MCP-Protocol-Version`, `Mcp-Method` и `Mcp-Name` с телом JSON-RPC (отказ `-32020 HeaderMismatch` / `-32022`), `ForbiddenContextArgumentGuard` на `inputSchema` и AEAD-шифрование `requestState` для MRTR `input_required` |

### 3.2 `[UPSTREAM PR P0.6]` — `packages/billium`: Контракты `billium_contracts` (`Rfc8785Jcs`, `economicContentSha256` и ревизии `'2026-12'` / `'2027-01'`)

| Файл в `packages/billium` | Действие | Точное инженерное изменение |
|---|---|---|
| `specs/versions/0.2.0/schema/accounting/fact.v1.json`, `reconciliation/account_balance.v1.json` и `specs/type-map.json` | **Create / Modify** | Продуктово-нейтральная JSON Schema ревизий `['2026-10', '2026-12', '2027-01']` для однонаправленного потока 10 фактов субкниги AR (`billiumLegalDocId`, `sourceFactRef`, курсоронезависимый `economicContentSha256 = sha256(Rfc8785Jcs(envelope \ {cursorSeq, digest}))`, массив `settledAdvanceRefs {docNo, docDate, vatRateCode, settledGrossMinor}` для строки `5б` СФ/УПД по ПП № 26, политика `UPFRONT_ACT_DEFERRED_98_01`, `taxContext.vatRateCode`, `0` номеров счетов ГК) + синхронное обновление `specs/type-map.json` |
| `packages/contracts-dart/lib/src/generated/spec_data.g.dart`, `lib/src/generated/envelopes.g.dart`, `lib/src/problem/problem_code.dart` | **Modify** | Перегенерация через `scripts/spec/export-dart.py`: типизированные классы `AccountingFactV1 extends Envelope` (с хелпером `computeEconomicContentSha256()` для 3-way сверки `noopAlreadyApplied` vs `PAYLOAD_CONFLICT_SAME_FACT_REF`) и `SubledgerReconciliationSnapshotV1 extends Envelope` с обновлением `specRevisionHashes['2026-12']` и `specRevisionHashes['2027-01']` |
| `packages/contracts-dart/test/jcs_conformance_shared_test.dart` | **Create** | Подключение общего межъязыкового корпуса векторов `Rfc8785Jcs` (`UTF-16` суррогатные пары, границы `±9007199254740991`, `MoneyMath.allocate`) для 100% побайтового совпадения `billium_contracts/src/jcs.dart` и `axioma_utils/src/json/rfc8785_jcs.dart` |

---

## 4. Разделяемые сервисы экосистемы (`P0.7`: `tariffler`, `vaulter`, `knowkit`, `proxyma`)

| Репозиторий | Целевые файлы / модули | Продуктово-нейтральное расширение (`0` строк `'aifina'`) |
|---|---|---|
| **`packages/tariffler`** | `packages/core/src/Catalog/SlotRegistry.php`, `packages/protocol/src/Licensing/SignedSnapshotExporter.php`, `database/seeders/AccountingSlotsSeeder.php` | Регистрация стандартных платформенных слотов `app:accounting` и модульных конфигураций `conf:trade_warehouse`, `conf:marketplace_sellers`, `conf:payroll_zup`, `conf:construction`, `conf:holding_vgo`, `conf:resto`, а также экспорт продуктово-нейтрального подписанного среза Плоскости C `SignedSnapshot` (`entitlement.snapshot.v1` с монотонным `policy_epoch`, `activeSlots` и `quotas`), потребляемого единственным компилятором/подписантом `.axlic` в `apps/control-plane` (`AxlicIssuerService`) |
| **`packages/vaulter`** | `src/Custody/RetentionProfileRegistry.php`, `src/Custody/NodeDeletionGuard.php`, `workers/typst-render-pool/` | Добавление нормативных профилей архивного удержания (`STD_5Y`, `INSURANCE_6Y`, `FIXED_ASSET_5Y_POST_EXIT`, `TAX_LOSS_CARRY_15Y`, `HR_50Y`, `HR_75Y`, `PDN_CONSENT_3Y`, `LITIGATION_HOLD`) с гарантированным ответом `HTTP 423 Locked` на `DELETE`/перезапись до истечения `retention_until`, плюс тёплый воркер `Typst 0.15.1` для генерации облачных превью `PDF/A-2u` и `PDF/A-3u` |
| **`packages/knowkit`** | `workers/docling_ocr/preprocess/pdf_hidden_text_sanitizer.py`, `workers/docling_ocr/preprocess/hsv_stamp_remover.py`, `src/Rag/R0SubstringGuard.php` | (1) Санитайзер скрытых слоёв PDF до OCR: удаление спанов с `TextRenderMode == 3`, `opacity < 0.05`, кеглем `< 3.0 pt` и координатами вне `CropBox` (маркер `PROMPT_INJECTION_ATTEMPT`); (2) Цветовой препроцессор снятия синих и фиолетовых печатей в пространстве HSV (`H ∈ [195°, 265°], S > 0.28, V > 0.25` -> белый фон при сохранении чёрного текста `V <= 0.25`) перед `Docling TableFormer`; (3) Пост-фильтр `R0SubstringGuard` (проверка дословного вхождения цитат НПА в первичный текст `R0` с битемпоральным фильтром `[valid_from, valid_to)`) |
| **`packages/proxyma`** | `src/Webhooks/PxmWebhookVerifier.php`, `src/Egress/Guards/DraftOnlyPayloadGuard.php`, `src/Tls/GostMtlsProfileRegistry.php` | (1) Верификатор входящих банковских вебхуков `pxm_webhook_verifier`: компактные подписи RFC 7515 JWS `alg: "gost34.10-2012"` (СберБизнес) и кэшируемые наборы JWK `RS256` (Точка); (2) Выходной фильтр безопасности `DraftOnlyPayloadGuard` для банковских OpenAPI профилей: физическое вырезание полей клиентской/серверной подписи (`digestSignatures`, `cmsSignature`) из JSON-тела и жёсткая блокировка URL-маршрутов подписания/списания (`/sign`, `/confirm`, `/execute-payment`) с кодом `403 PXM_SIGNING_FORBIDDEN` |

---

## 5. Чеклист приёмки `Phase 00` перед открытием `Phase 01`

Ни одна продуктовая фаза (`Phase 01..12`) не стартует, пока на всех 7 PR `P0.1..P0.7` не пройдены 6 бинарных гейтов:
1. `rg -i '\baifina\b' packages/erp-sdk/{packages,contracts,tools} packages/agentools/{dart,conformance} packages/billium/{specs/versions/0.2.0,packages/contracts-dart} packages/{tariffler,vaulter,knowkit,proxyma}` завершается строго с кодом `1` (**`0` совпадений и `0` ошибок отсутствующих путей**).
2. В `packages/erp-sdk`: `dart run tools/dep_graph_check/bin/check.dart` подтверждает `expectedCorePackages == 17`, `0` циклов и 100% совпадение `kAllowedDirect` с `_direct` в `tools/axioma_lints/lib/src/dep_matrix.dart`.
3. Все 3 манифеста (`axioma_data`, `axioma_authz`, `tools/perf`) разрешают единую версию `postgres >= 3.5.19` без расщепления lockfile.
4. Пакет `axioma_plugins` не имеет ни прямой, ни транзитивной зависимости на `axioma_regcontent` (проверка TUF идёт строго через `TufVerifierPort` в `axioma_core`).
5. В `packages/axioma_agentools` и `packages/agentools`: пройдены `213/213` векторов `spec/v1` L1–L3, отбиты `51/51` мутантов `p6.2-admission` и пройдены `24/24` dual-DB интеграционных теста (`SQLite 3 WAL STRICT === PostgreSQL 19 FORCE RLS`).
6. Семантический дифф `dart_apitool 0.23.2` на `axioma_contracts`, `axioma_module_api`, `axioma_dev_runtime`, `axioma_cli`, `axioma_dev_sdk` фиксирует `0` ломающих изменений обратной совместимости.
