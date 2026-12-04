# 05. Прямая ревизия всех 33 репозиториев GitHub `axiomasoft/*`, живых сигнатур `erp-sdk`, `agentools`, `billium` и Rust-стека (`agenthub`)

> **Дата ревизии:** `2026-12-03` (прямое клонирование через `gh repo list axiomasoft` и инспекция исходников в `/home/vostrikov/projects/packages/*`, `/home/vostrikov/projects/flexcrm`, `/home/vostrikov/projects/airesto`).
> **Назначение:** Канонический справочник реальных имён пакетов, публичных классов, таблиц БД и Rust-крейтов на диске, исключающий любые выдуманные сигнатуры в `DECISIONS.md`, `specs/S01..S05` и карточках `PX.Y`.

---

## 1. Полный реестр 33 репозиториев организации `axiomasoft` в GitHub

- **Учёт, коммерция и ядро Dart:** `erp-sdk` (Dart `^3.13.0`, Flutter `3.47.3`, Drift `2.34`), `aifina`, `airesto`, `billium` (PHP `^8.6` + PG 19 + `packages/contracts-dart`), `tariffler` (37 `trf_*` таблиц), `commerz` (113 `cmz_*` таблиц), `controllm` (AI-биллинг).
- **ИИ, MCP и Rust-инфраструктура:** `agenthub` (**Rust Edition 2024, `rustc 1.99.1`, Axum `0.8`, SQLx `0.8`, `bwrap`, `calamine =0.26.1`, `quick-xml 0.37`, `rust_decimal 1.36`**), `agentools` (PHP + Dart `spec/v1`, `MCP 2026-07-28`, `213/213` векторов L1–L3), `knowkit` (Docling OCR + `pgvector` + `knowkit/mcp-bridge`), `loqum` (STT), `ScroLLM`.
- **Безопасность, тенантность, файлы и офис:** `azguard`, `tenant`, `packman`, `proxyma` (ГОСТ mTLS + GCRA + SSRF IP-pinning), `vaulter`, `vaulter-sheets` (Univer OSS), `vaulter-editor-pro` (OOXML DOCX), `vaulter-collaboration` (Hocuspocus v4), `vaulter-ai`.
- **Продукты-соседи и коммуникации:** `flexcrm` (с эталонным завершённым `plan/` на 76 карточек и живым кодом шва `SaasBilling`/`FederatedModuleContract`/`Attendance`/`vert_construction`), `edufy`, `agelto` (**госзакупки 44-ФЗ / 223-ФЗ**, PHP 8.6 + PG 19 `pg_partman` + Silo S3 + `bwrap` OCR/сметы), `chatom`, `sockit`, `botkit`, `botkit-dev`, `themeon`, `corex` (заморожен по Strategy C), `flex`, `memster`, `diabox` (3D Blender — вне контура AiFina).

---

## 2. Живые публичные пакеты, классы и таблицы `packages/erp-sdk`

## Package pubspec.yaml & Public Barrel Exports
### `contracts/axioma_cli`
```yaml
name: axioma_cli
description: "CLI-контракт (`axioma` бинарь) для dev-инструментов"
version: 0.1.0
publish_to: none
resolution: workspace

executables:
  axioma: axioma

environment:
  sdk: ^3.12.0

dependencies:
  analyzer: 13.3.0
  archive: 4.3.0
  args: any
  axioma_contracts: ^0.1.0
  axioma_module_api: ^0.1.0
  crypto: 3.0.7
  meta: any
  pub_semver: 2.2.1
  yaml: 3.1.4

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D39/D78: native axioma_lints подключается через analysis_options.yaml.
# custom_lint здесь не используется; CLI и автономный native plugin
# сохраняют совместимые собственные analyzer/lockfile graphs.

```
Barrel `contracts/axioma_cli/lib/axioma_cli.dart`:
```dart
/// Offline module developer tools; submission creates a review artifact.
library;

export 'src/module_tools.dart';
export 'src/runner.dart';

```
### `contracts/axioma_contracts`
```yaml
name: axioma_contracts
description: "базовые типы, значения и контракты ядра (Result, Money, DTO, события)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  decimal: ^3.2.4
  meta: any

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# Native axioma_lints is inherited from root analysis_options.yaml (ADR-097).

```
Barrel `contracts/axioma_contracts/lib/axioma_contracts.dart`:
```dart
/// Value types and adapter contracts shared by the Axioma SDK and modules.
library;

export 'src/commands/command_envelope.dart' show CommandEnvelope;
export 'src/context/authz.dart';
export 'src/context/axioma_context.dart' show AxiomaContext;
export 'src/context/command_bus.dart' show CommandBus;
export 'src/context/event_bus.dart'
    show DeliveryMode, EventBus, EventHandler, Subscription;
export 'src/context/facets.dart'
    show DataAccess, McpRegistry, RouterRegistry, UiRegistry;
export 'src/context/locale_context.dart' show LocaleContext;
export 'src/context/scheduler.dart' show ScheduledTask, Scheduler, TaskContext;
export 'src/context/semantic_services.dart' show HostSemanticServices;
export 'src/context/session.dart' show Session;
export 'src/context/shell.dart' show ShellCapabilities, ShellRuntimeState;
export 'src/data/pagination.dart' show Pagination;
export 'src/events/correlation.dart' show CorrelationId;
export 'src/events/event_envelope.dart' show EventEnvelope, EventType;
export 'src/events/initiator.dart' show ActorKind, Initiator;
export 'src/obs/observability_sink.dart'
    show ObservabilitySink, TelemetryEvent, TelemetryLevel, TelemetrySignal;
export 'src/obs/telemetry_context.dart' show TelemetryContext;
export 'src/result/failure.dart'
    show
        ConflictFailure,
        ContentPackRejected,
        Failure,
        FieldViolation,
        InfraFailure,
        NotFoundFailure,
        PeriodClosedFailure,
        PermissionFailure,
        PluginIncompatible,
        ValidationFailure;
export 'src/result/failure_codes.dart' show FailureCodes;
export 'src/result/result.dart' show Err, FutureResultX, Ok, Result;
export 'src/sync/sync.dart';
export 'src/values/business_date.dart' show BusinessDate;
export 'src/values/date_range.dart' show DateRange;
export 'src/values/money.dart'
    show CurrencyMismatchError, Money, MoneyOverflowError, checkedToInt;
export 'src/values/org_id.dart' show OrgId;
export 'src/values/quantity.dart' show Quantity, UnitMismatchError;
export 'src/values/rounding_mode.dart' show RoundingMode;
export 'src/values/ulid.dart' show Ulid;

```
### `contracts/axioma_dev_runtime`
```yaml
name: axioma_dev_runtime
description: "рантайм-обвязка для dev-инструментов поверх контрактов ядра"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_module_api: ^0.1.0
  collection: 1.19.1
  crypto: 3.0.7
  meta: any

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `contracts/axioma_dev_runtime/lib/axioma_dev_runtime.dart`:
```dart
/// Headless, deterministic module host and contract verification.
library;

export 'src/contract_tests.dart';
export 'src/fake_context.dart';

```
### `contracts/axioma_dev_sdk`
```yaml
name: axioma_dev_sdk
description: "meta-пакет: реэкспорт четырёх contracts-пакетов одной точкой (ADR-032)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_cli: 0.1.0
  axioma_contracts: 0.1.0
  axioma_dev_runtime: 0.1.0
  axioma_module_api: 0.1.0

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `contracts/axioma_dev_sdk/lib/axioma_dev_sdk.dart`:
```dart
/// The pinned, public developer kit. No private core imports.
library;

export 'package:axioma_cli/axioma_cli.dart';
export 'package:axioma_contracts/axioma_contracts.dart';
export 'package:axioma_dev_runtime/axioma_dev_runtime.dart';
export 'package:axioma_module_api/axioma_module_api.dart';

```
### `contracts/axioma_module_api`
```yaml
name: axioma_module_api
description: "контракт плагинной системы: манифест, вклад (contributions), интерфейс модуля"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  meta: any
  pub_semver: ^2.2.0
  yaml: ^3.1.3

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `contracts/axioma_module_api/lib/axioma_module_api.dart`:
```dart
/// Normative module manifest contract and parser.
library;

export 'src/module_manifest.dart';
export 'src/plugin/axioma_plugin.dart';

```
### `packages/axioma_assistant`
```yaml
name: axioma_assistant
description: "AI-ассистент (text/voice, провайдер-агностично)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_core: ^0.1.0
  axioma_data: ^0.1.0
  axioma_mcp: ^0.1.0
  axioma_utils: ^0.1.0

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_assistant/lib/axioma_assistant.dart`:
```dart
/// axioma_assistant — AI-ассистент (text/voice, провайдер-агностично).
library;

export 'src/llm_provider.dart';
export 'src/orchestration/explanation.dart';
export 'src/orchestration/orchestration.dart';
export 'src/providers/async_provider.dart';
export 'src/queue/pending_actions.dart';

```
### `packages/axioma_authz`
```yaml
name: axioma_authz
description: "права доступа (PDP/RLS)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_data: ^0.1.0
  axioma_utils: ^0.1.0

  postgres: ^3.5.12
dev_dependencies:
  crypto: any
  sqlite3: ^3.5.0
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_authz/lib/axioma_authz.dart`:
```dart
/// Policy decision engine, typed storage and generated tenant RLS.
library;

export 'package:axioma_contracts/axioma_contracts.dart'
    show
        Authz,
        AuthzContext,
        AuthzExplanation,
        Decision,
        DecisionTrace,
        Effect,
        ExplanationNotFound,
        Obligation,
        ResourceRef,
        Subject,
        TraceLine;

export 'src/audit/audit.dart';
export 'src/audit/obligations.dart';
export 'src/pdp/decision.dart' show CanonicalDecisionTrace, TraceStore;
export 'src/pdp/pdp.dart';
export 'src/policy/attr_dictionary.dart';
export 'src/rls/rls_compiler.dart';
export 'src/roles/builtin_roles.dart';
export 'src/roles/role_repository.dart';
export 'src/schema/authz_schema.dart';

```
### `packages/axioma_core`
```yaml
name: axioma_core
description: "ядро: DI-контейнер, контекст модулей, жизненный цикл"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_events: ^0.1.0
  axioma_module_api: ^0.1.0
  axioma_utils: ^0.1.0
  cryptography_plus: ^3.0.0
  riverpod: ^3.4.0

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_core/lib/axioma_core.dart`:
```dart
/// Kernel lifecycle, dependency injection and the single command write path.
library;

export 'package:axioma_contracts/axioma_contracts.dart'
    show
        Authz,
        AxiomaContext,
        CommandBus,
        CommandEnvelope,
        DataAccess,
        Decision,
        LocaleContext,
        McpRegistry,
        RouterRegistry,
        ScheduledTask,
        Scheduler,
        Session,
        TaskContext,
        UiRegistry;
export 'src/commands/command_bus_impl.dart' show CommandBusImpl;
export 'src/commands/command_envelope_factory.dart' show CommandEnvelopeFactory;
export 'src/commands/command_registry.dart'
    show
        AxfActionBinding,
        CommandCompletion,
        CommandHandler,
        CommandRegistry,
        CommandResultCodec,
        CommandSpec,
        McpToolBinding;
export 'src/commands/middleware/audit_middleware.dart'
    show AuditMiddleware, AuditRecord, AuditSink;
export 'src/commands/middleware/authz_middleware.dart'
    show
        AuthzDenySink,
        AuthzMiddleware,
        CommandAuthorization,
        CommandAuthzResolver,
        CommandDecisionRecorder,
        CommandObligationExecutor;
export 'src/commands/middleware/command_middleware.dart'
    show CommandContext, CommandMiddleware, CommandNext;
export 'src/commands/middleware/correlation_middleware.dart'
    show CorrelationMiddleware;
export 'src/commands/middleware/idempotency_middleware.dart'
    show IdempotencyMiddleware, IdempotencyStore, StoredResult;
export 'src/context/axioma_context_impl.dart' show AxiomaContextImpl;
export 'src/context/context_scope.dart' show ContextScope;
export 'src/di/bootstrap_container.dart'
    show createBootstrapContainer, orgScope;
export 'src/di/providers.dart'
    show
        auditSinkProvider,
        authzDenySinkProvider,
        authzProvider,
        axiomaContextProvider,
        clockProvider,
        commandAuthzResolverProvider,
        commandBusProvider,
        commandDecisionRecorderProvider,
        commandEnvelopeFactoryProvider,
        commandObligationExecutorProvider,
        commandRegistryProvider,
        contextScopeProvider,
        dataAccessProvider,
        deployProfileProvider,
        envelopeFactoryProvider,
        eventBusProvider,
        eventTypeRegistryProvider,
        idempotencyStoreProvider,
        kernelReadinessProvider,
        loggerProvider,
        mcpRegistryProvider,
        observabilityProvider,
        routerRegistryProvider,
        schedulerProvider,
        sessionProvider,
        uiRegistryProvider,
        ulidProvider;
export 'src/errors/infra_failure_mapper.dart' show guardInfra, mapInfraFailure;
export 'src/licensing/entitlement_state_machine.dart'
    show EntitlementState, EntitlementStateMachine;
export 'src/licensing/license_verifier.dart'
    show Ed25519LicenseVerifier, LicenseVerifier;
export 'src/licensing/offline_lease.dart' show OfflineLease;
export 'src/lifecycle/kernel_bootstrap.dart'
    show
        AxiomaKernel,
        KernelBootstrap,
        KernelLifecycleStep,
        KernelStage,
        KernelStageEvent,
        KernelStageFailure;
export 'src/lifecycle/kernel_readiness.dart' show KernelReadiness;
export 'src/lifecycle/shutdown.dart' show CompletedKernelStage, KernelShutdown;
export 'src/profiles/deploy_profile.dart'
    show DbDialect, DeployKind, DeployProfile, SchedulerKind;
export 'src/profiles/scheduler/in_process_scheduler.dart'
    show InProcessScheduler;
export 'src/security/manifest_permissions.dart' show ManifestPermissions;
export 'src/security/session_impl.dart' show SessionImpl;

```
### `packages/axioma_data`
```yaml
name: axioma_data
description: "единственная точка SQL/Drift-доступа платформы"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_core: ^0.1.0
  axioma_utils: ^0.1.0
  drift: 2.34.4
  drift_postgres: 1.3.1
  postgres: ^3.5.12
  sqlite3: ^3.5.0

dev_dependencies:
  axioma_authz: ^0.1.0
  kiri_check: ^1.3.1
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_data/lib/axioma_data.dart`:
```dart
/// Composed storage, typed tenant repositories and forward-only migrations.
library;

export 'package:axioma_contracts/axioma_contracts.dart' show Pagination;

export 'src/commands/command_store.dart' show CommandStore;
export 'src/db/axioma_database.dart'
    show
        AuthorizedDataAccess,
        AuthzStorage,
        AuthzStorageAccess,
        AxiomaDatabase,
        DocumentRecord,
        DocumentRepository,
        ExtFieldDefinition,
        ExtFieldRegistry,
        FinanceStorage,
        OrgDataAccess,
        PartyRecord,
        PartyRepository,
        ProjectionBuilder,
        ProjectionSnapshot,
        RegcontentStorage,
        RepositoryReadAuthorization,
        SettingDefinition,
        SettingType,
        SettingsRepository,
        StoredFinanceEntry,
        StoredSyncInbox,
        StoredSyncItem,
        StoredTaxCalculation,
        SyncStorage,
        TaxCalculationStorage,
        TaxContentReader,
        TaxPayerStateStorage;
export 'src/db/connection/options.dart';
export 'src/etl/mode_migration.dart'
    show
        MigrationReceipt,
        MigrationSnapshot,
        ModeMigration,
        ModeMigrationSchemaModule;
export 'src/ext/index_generator.dart';
export 'src/jobs/durable_jobs.dart'
    show
        DurableJob,
        DurableJobStorage,
        DurableQueueKind,
        RuntimeAuthority,
        RuntimeAuthoritySchemaModule,
        durableQueueTables;
export 'src/migrations/migration_plan.dart';
export 'src/migrations/plugin_migrator.dart'
    show PluginMigrator, PluginSchemaMigration;
export 'src/projections/projection_source.dart'
    show ProjectionEvent, ProjectionSource;
export 'src/reporting/reporting.dart'
    show
        ActorContext,
        MetricRegistry,
        ReportingLimits,
        ReportingObligations,
        RollupBuilder,
        RollupSnapshot,
        SemanticOutcome,
        SemanticQuery,
        SemanticReject,
        SemanticRequest,
        SemanticResult,
        SemanticValidation;
export 'src/rls/policy_sql.dart' show renderRls;
export 'src/schema/ddl_policy.dart';
export 'src/schema/modules/command_schema.dart' show CommandSchemaModule;
export 'src/schema/modules/core_schema.dart';
export 'src/schema/modules/doc_schema.dart';
export 'src/schema/modules/ext_schema.dart';
export 'src/schema/modules/imp_schema.dart';
export 'src/schema/modules/ref_schema.dart';
export 'src/schema/modules/rpt_schema.dart';
export 'src/schema/modules/sys_schema.dart';
export 'src/schema/schema_module.dart';
export 'src/telemetry/ring_buffer.dart';
export 'src/temporal/temporal_columns.dart' show Temporal, temporalColumns;
export 'src/temporal/temporal_errors.dart';
export 'src/temporal/temporal_repository.dart';
export 'src/temporal/temporal_row.dart';

```
Barrel `packages/axioma_data/lib/rls_tools.dart`:
```dart
/// Trusted deployment tooling, separate from domain repository APIs.
library;

export 'src/rls/catalog_diff.dart';

```
### `packages/axioma_events`
```yaml
name: axioma_events
description: "шина событий ядра"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_utils: ^0.1.0

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0
  yaml: ^3.1.3

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_events/lib/axioma_events.dart`:
```dart
/// Correlated envelopes, ordered delivery and the single event catalog.
library;

export 'package:axioma_contracts/axioma_contracts.dart'
    show
        ActorKind,
        CorrelationId,
        DeliveryMode,
        EventBus,
        EventEnvelope,
        EventHandler,
        EventType,
        Initiator,
        OrgId,
        Subscription;
export 'src/bus/event_bus_impl.dart' show EventBusImpl;
export 'src/envelope/envelope_factory.dart' show EnvelopeFactory;
export 'src/journal/event_journal.dart' show EventJournal, NoopEventJournal;
export 'src/registry/event_type_registry.dart'
    show EventTypeRegistry, EventTypeSpec;
export 'src/testing/recording_event_bus.dart' show RecordingEventBus;

```
### `packages/axioma_finance`
```yaml
name: axioma_finance
description: "финансовое ядро (append-only Ledger)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_data: ^0.1.0
  axioma_tax: ^0.1.0
  axioma_utils: ^0.1.0
  decimal: ^3.2.4

dev_dependencies:
  axioma_core: ^0.1.0
  kiri_check: ^1.3.1
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_finance/lib/axioma_finance.dart`:
```dart
/// Immutable double-entry Ledger and host-owned financial services.
library;

export 'src/application/context.dart' show FinanceContext;
export 'src/application/fx.dart';
export 'src/application/ledger.dart';
export 'src/application/period_close.dart'
    show CloseRequest, PeriodCloseRecord, PeriodCloseService, ReopenRequest;
export 'src/application/vat_facade.dart'
    show BaseClassification, TaxSelection, TaxSelector, VatCalculator;
export 'src/domain/account.dart';
export 'src/domain/journal.dart' hide freezeMap;
export 'src/infrastructure/projections/balance_projection.dart';
export 'src/infrastructure/schema/fin_schema.dart';
export 'src/sync_adapters/journal_adapter.dart';

```
### `packages/axioma_fiscal`
```yaml
name: axioma_fiscal
description: "фискализация (54-ФЗ, ККТ)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_core: ^0.1.0
  axioma_data: ^0.1.0
  axioma_tax: ^0.1.0
  axioma_utils: ^0.1.0
  ffi: ^2.2.0

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_fiscal/lib/axioma_fiscal.dart`:
```dart
/// axioma_fiscal — фискализация (54-ФЗ, ККТ).
///
/// Единственная точка экспорта пакета: баррел = контракт (канон §3.3).
/// Поддерживаемая публичная поверхность пакета.
library;

export 'src/adapters/ru_ffd/drivers/atol/driver.dart';
export 'src/adapters/ru_ffd/drivers/emulator/emulator.dart';
export 'src/adapters/ru_ffd/tax_bridge/preparer.dart';
export 'src/application/service.dart';
export 'src/domain/device.dart';
export 'src/domain/fiscal.dart';
export 'src/infrastructure/schema.dart';

```
### `packages/axioma_mcp`
```yaml
name: axioma_mcp
description: "MCP tool-calling слой"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_core: ^0.1.0

  axioma_utils: ^0.1.0
dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D39/D78: native axioma_lints подключается через analysis_options.yaml.
# custom_lint здесь не используется; MCP остаётся в совместимом workspace
# без отдельного legacy custom_lint graph.

```
Barrel `packages/axioma_mcp/lib/axioma_mcp.dart`:
```dart
/// axioma_mcp — MCP tool-calling слой.
library;

export 'src/axioma_mcp_server.dart';
export 'src/axioma_tool.dart';
export 'src/host_registry.dart';
export 'src/human_initiator.dart';
export 'src/semantic_tools.dart' show registerSemanticTools;
export 'src/tool_tier.dart';

```
### `packages/axioma_plugins`
```yaml
name: axioma_plugins
description: "загрузка и изоляция плагинов"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_core: ^0.1.0
  axioma_module_api: ^0.1.0
  pub_semver: ^2.2.0
  yaml: ^3.1.3

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_plugins/lib/axioma_plugins.dart`:
```dart
/// Org-scoped plugin activation, manifest validation and contribution
/// ownership.
library;

export 'src/activation/activation_store.dart';
export 'src/activation/entitlement_gate.dart';
export 'src/contributions/dispatcher.dart';
export 'src/manifest/compat_gate.dart';
export 'src/manifest/manifest_loader.dart';
export 'src/permissions/enforcement.dart';
export 'src/registry/compiled_registry.dart';
export 'src/registry/plugin_registry.dart';

```
### `packages/axioma_receipt`
```yaml
name: axioma_receipt
description: "печать чеков (ESC/POS)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_core: ^0.1.0
  axioma_data: ^0.1.0
  axioma_utils: ^0.1.0

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_receipt/lib/axioma_receipt.dart`:
```dart
/// axioma_receipt — печать чеков (ESC/POS).
///
/// Единственная точка экспорта пакета: баррел = контракт (канон §3.3).
/// Поддерживаемая публичная поверхность пакета.
library;

export 'src/dispatcher.dart';
export 'src/receipt.dart';

```
### `packages/axioma_regcontent`
```yaml
name: axioma_regcontent
description: "регуляторный контент (справочники/шкалы)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  archive: 4.3.0
  axioma_contracts: ^0.1.0
  axioma_data: ^0.1.0
  axioma_tax: ^0.1.0
  axioma_utils: ^0.1.0
  cryptography_plus: 3.0.0
  pub_semver: ^2.2.1

dev_dependencies:
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_regcontent/lib/axioma_regcontent.dart`:
```dart
/// Strict untrusted content format/parser and future verification/apply ports.
library;

export 'src/application/content_pack_service.dart';
export 'src/application/regulatory_client.dart';
export 'src/application/subscriptions.dart';
export 'src/format/bounded_zip.dart';
export 'src/format/content_pack.dart';
export 'src/format/manifest.dart';
export 'src/format/rule_change.dart';
export 'src/registry/regc_schema.dart';
export 'src/validate/payload_validator.dart';
export 'src/verify/tuf.dart';

```
### `packages/axioma_router`
```yaml
name: axioma_router
description: "навигация поверх go_router"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_core: ^0.1.0

  flutter:
    sdk: flutter
dev_dependencies:
  flutter_test:
    sdk: flutter
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_router/lib/axioma_router.dart`:
```dart
/// axioma_router — навигация поверх go_router.
///
/// Единственная точка экспорта пакета: баррел = контракт (канон §3.3).
/// Поддерживаемая публичная поверхность пакета.
library;

export 'src/intent_router.dart';

```
### `packages/axioma_sync`
```yaml
name: axioma_sync
description: "offline-first синхронизация (идемпотентная очередь)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_data: ^0.1.0
  axioma_utils: ^0.1.0

dev_dependencies:
  axioma_assistant: ^0.1.0
  axioma_fiscal: ^0.1.0
  axioma_receipt: ^0.1.0
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_sync/lib/axioma_sync.dart`:
```dart
/// axioma_sync — offline-first синхронизация (идемпотентная очередь).
///
/// Единственная точка экспорта пакета: баррел = контракт (канон §3.3).
/// Поддерживаемая публичная поверхность пакета.
library;

export 'package:axioma_contracts/axioma_contracts.dart'
    show ConflictPolicy, SyncInboundItem, SyncableEntity;

export 'src/engine.dart';
export 'src/http_transport.dart';
export 'src/protocol.dart';
export 'src/schema.dart';

```
### `packages/axioma_tax`
```yaml
name: axioma_tax
description: "налоговый движок (T1..T8)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_data: ^0.1.0
  axioma_utils: ^0.1.0
  decimal: ^3.2.4
  meta: any

dev_dependencies:
  kiri_check: ^1.3.1
  test: any
  very_good_analysis: ^10.3.0

# Native axioma_lints is inherited from the workspace analysis_options.yaml.

```
Barrel `packages/axioma_tax/lib/axioma_tax.dart`:
```dart
/// Content-driven tax models, temporal rule resolution and schema modules.
library;

export 'package:axioma_utils/axioma_utils.dart' show BusinessDate;

export 'src/application/payer_state.dart';
export 'src/application/ruleset_cache.dart';
export 'src/application/tax_rule_resolver.dart';
export 'src/domain/calculate.dart';
export 'src/domain/facts.dart';
export 'src/domain/model/activity_set.dart';
export 'src/domain/model/applicability.dart';
export 'src/domain/model/formula.dart';
export 'src/domain/model/jurisdiction.dart';
export 'src/domain/model/rate_schedule.dart';
export 'src/domain/model/ruleset.dart';
export 'src/domain/model/tax_rule.dart';
export 'src/domain/rounding.dart';
export 'src/domain/schedule_eval.dart' show ScheduleDomainError, evalSchedule;
export 'src/domain/tax_emission.dart';
export 'src/domain/trace.dart';
export 'src/infrastructure/repositories/content_decoder.dart';
export 'src/infrastructure/repositories/payer_state_repository.dart';
export 'src/infrastructure/repositories/tax_calculation_repository.dart';
export 'src/infrastructure/repositories/tax_rule_read_repository.dart';
export 'src/infrastructure/repositories/temporal_records.dart';
export 'src/infrastructure/schema/ref_tax_schema.dart';
export 'src/infrastructure/schema/tax_schema.dart';

```
### `packages/axioma_ui`
```yaml
name: axioma_ui
description: "UI-компоненты (Material3 + OSS data adapters)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  axioma_core: ^0.1.0
  axioma_router: ^0.1.0

  axioma_utils: ^0.1.0
  collection: ^1.19.1
  fl_chart: 1.2.0
  flutter:
    sdk: flutter
  reactive_forms: ^18.2.2
  trina_grid: 2.2.2
  yaml: ^3.1.3
dev_dependencies:
  dart_style: ^3.1.8
  flutter_test:
    sdk: flutter
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_ui/lib/axioma_ui.dart`:
```dart
/// Host-owned Material shell, AXF compiler, semantic catalog and token themes.
library;

export 'axf/action_dispatcher.dart';
export 'axf/blocks.dart';
export 'axf/compiler.dart' show AxfCompiler, AxfFooter, CompiledAxf;
export 'axf/view.dart';
export 'catalog/adapters/chart_fl.dart' show FlChartAdapter;
export 'catalog/adapters/export_csv.dart' show CsvPrintAdapter;
export 'catalog/adapters/grid_trina.dart' show TrinaGridAdapter;
export 'catalog/data_catalog.dart';
export 'shell/shell_view.dart';
export 'slots/composition.dart';
export 'theme/generated/ax_tokens.dart';
export 'theme/generated/color_scheme.dart';

```
### `packages/axioma_utils`
```yaml
name: axioma_utils
description: "общие утилиты ядра (без бизнес-логики)"
version: 0.1.0
publish_to: none
resolution: workspace

environment:
  sdk: ^3.12.0

dependencies:
  axioma_contracts: ^0.1.0
  crypto: ^3.0.7
  decimal: ^3.2.4
  expressions: 0.2.5+3
  uuid: ^4.5.3

dev_dependencies:
  coverage: ^1.15.1
  test: any
  very_good_analysis: ^10.3.0

# D78: native axioma_lints подключён через analysis_options.yaml.
# Отдельный tool graph/lockfile: tools/axioma_lints.

```
Barrel `packages/axioma_utils/lib/axioma_utils.dart`:
```dart
/// Foundational arithmetic, identifiers, clocks, canonical JSON and telemetry.
library;

export 'package:axioma_contracts/axioma_contracts.dart'
    show
        BusinessDate,
        CurrencyMismatchError,
        DateRange,
        Money,
        MoneyOverflowError,
        ObservabilitySink,
        Quantity,
        RoundingMode,
        TelemetryContext,
        TelemetryEvent,
        TelemetryLevel,
        TelemetrySignal,
        Ulid,
        UnitMismatchError,
        checkedToInt;

export 'src/crypto/hashing.dart'
    show constantTimeEquals, sha256Bytes, sha256Hex;
export 'src/expr/axf.dart';
export 'src/expr/ui_expression.dart' show AxfUiExpression;
export 'src/ids/testing.dart' show FixedUlidGenerator;
export 'src/ids/ulid_generator.dart' show UlidGenerator, UuidV7UlidGenerator;
export 'src/json/canonical_json.dart' show CanonicalJson, CanonicalJsonError;
export 'src/logging/axioma_logger.dart' show AxiomaLogger;
export 'src/money/allocation.dart' show MoneyAllocation;
export 'src/money/money_decimal.dart' show MoneyDecimal, divRounded;
export 'src/money/rate_nano.dart'
    show applyRateNano, nanoScale, rateFromNano, rateNanoFromDecimal;
export 'src/obs/observability.dart'
    show NoopObservabilitySink, Observability, ObservabilitySpan;
export 'src/time/clock.dart' show Clock, SystemClock;
export 'src/time/testing.dart' show FixedClock;

```
### `tools/axioma_fixture_dep`
```yaml
name: axioma_fixture_dep
publish_to: none
environment:
  sdk: ^3.12.0

```
Barrel `tools/axioma_fixture_dep/lib/axioma_fixture_dep.dart`:
```dart
export 'src/annotations.dart';

void publicHelper() {}

```
### `tools/axioma_lints`
```yaml
name: axioma_lints
description: Internal Axioma ERP invariant diagnostics.
version: 0.1.0
publish_to: none
environment:
  sdk: ^3.12.0
dependencies:
  analysis_server_plugin: 0.3.23
  analyzer: 14.4.0
  path: ^1.9.1
  yaml: ^3.1.0
dev_dependencies:
  test: ^1.31.0
  very_good_analysis: ^10.3.0

```
Barrel `tools/axioma_lints/lib/main.dart`:
```dart
import 'package:analysis_server_plugin/plugin.dart';
import 'package:analysis_server_plugin/registry.dart';
import 'package:axioma_lints/src/contracts_isolated.dart';
import 'package:axioma_lints/src/dep_matrix.dart';
import 'package:axioma_lints/src/no_autoincrement.dart';
import 'package:axioma_lints/src/no_double_money.dart';
import 'package:axioma_lints/src/no_dynamic_public.dart';
import 'package:axioma_lints/src/no_flutter_in_domain.dart';
import 'package:axioma_lints/src/no_raw_sql.dart';
import 'package:axioma_lints/src/no_src_import.dart';
import 'package:axioma_lints/src/no_tax_literals.dart';
import 'package:axioma_lints/src/no_temporal_update.dart';

/// Entry point loaded by the native analysis server.
final plugin = _AxiomaPlugin();

class _AxiomaPlugin extends Plugin {
  @override
  String get name => 'axioma_lints';

  @override
  void register(PluginRegistry registry) {
    registry
      ..registerWarningRule(AxiomaNoDoubleMoney())
      ..registerWarningRule(AxiomaNoRawSql())
      ..registerWarningRule(AxiomaNoAutoincrement())
      ..registerWarningRule(AxiomaNoTemporalUpdate())
      ..registerWarningRule(AxiomaNoSrcImport())
      ..registerWarningRule(AxiomaNoTaxLiterals())
      ..registerWarningRule(AxiomaNoDynamicPublic())
      ..registerWarningRule(AxiomaContractsIsolated())
      ..registerWarningRule(AxiomaNoFlutterInDomain())
      ..registerWarningRule(AxiomaDepMatrix());
  }
}

```
### `tools/axioma_lints_fixtures`
```yaml
name: axioma_lints_fixtures
publish_to: none
environment:
  sdk: ^3.12.0
dependencies:
  axioma_fixture_dep:
    path: ../axioma_fixture_dep
  drift: ^2.34.2

```
### `tools/dep_graph_check`
```yaml
name: dep_graph_check
description: Checks the ERP package count and dependency matrix.
version: 0.1.0
publish_to: none
resolution: workspace
environment:
  sdk: ^3.12.0
dependencies:
  analyzer: 13.3.0
  yaml: ^3.1.0
dev_dependencies:
  test: any

```
Barrel `tools/dep_graph_check/lib/ci_contracts.dart`:
```dart
import 'dart:io';

import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/visitor.dart';
import 'package:dep_graph_check/ci_selection.dart';
import 'package:dep_graph_check/dep_graph_check.dart';
import 'package:yaml/yaml.dart';

/// Checks the independent analyzer plugin's copy without merging SDK graphs.
List<Violation> checkLintMatrix(Directory root, {String? source}) {
  final text =
      source ??
      File(
        '${root.path}/tools/axioma_lints/lib/src/dep_matrix.dart',
      ).readAsStringSync();
  final block = RegExp(
    r'const _direct = <String, Set<String>>\{([\s\S]*?)\n\};',
  ).firstMatch(text)?.group(1);
  if (block == null) return [Violation('lint', 'Missing dependency matrix')];
  final entry = RegExp(r"'(axioma_[a-z_]+)'\s*:\s*\{([^{}]*)\},");
  final residue = block.replaceAll(entry, '').trim();
  if (residue.isNotEmpty) {
    return [
      Violation('lint', 'Unsupported matrix syntax; update parity check'),
    ];
  }
  final parsed = <String, Set<String>>{};
  for (final match in entry.allMatches(block)) {
    final value = match.group(2)!;
    final names = RegExp("'(axioma_[a-z_]+)'");
    if (value.replaceAll(names, '').replaceAll(',', '').trim().isNotEmpty ||
        parsed.containsKey(match.group(1))) {
      return [Violation('lint', 'Invalid or duplicate matrix entry')];
    }
    parsed[match.group(1)!] = names
        .allMatches(value)
        .map((m) => m.group(1)!)
        .toSet();
  }
  return [
    for (final name in {...parsed.keys, ...kAllowedDirect.keys})
      if (parsed[name] == null ||
          kAllowedDirect[name] == null ||
          parsed[name]!.difference(kAllowedDirect[name]!).isNotEmpty ||
          kAllowedDirect[name]!.difference(parsed[name]!).isNotEmpty)
        Violation(name, 'IDE and CLI dependency matrices differ'),
  ];
}

/// Every literal suite tag in a test/support file must have a lane selecting
/// its package. This also covers conditional tags supplied by shared harnesses.
List<Violation> checkTaggedLanes(Directory root, {String? manifest}) {
  final yaml =
      loadYaml(manifest ?? File('${root.path}/pubspec.yaml').readAsStringSync())
          as YamlMap;
  final scripts = (yaml['melos'] as YamlMap)['scripts'] as YamlMap;
  final violations = <Violation>[];
  for (final tag in ['sqlite', 'pg', 'property', 'golden']) {
    final lane = tag == 'golden' ? 'golden:tax' : 'test:$tag';
    final script = scripts[lane] as YamlMap;
    final run = script['run'] as String;
    final scopes = RegExp('''--scope=["']?([a-z_*]+)''')
        .allMatches(run)
        .map((m) => RegExp('^${m.group(1)!.replaceAll('*', '.*')}\$'))
        .toList();
    for (final package in workspacePackages(root).entries) {
      final tests = Directory('${root.path}/${package.value.path}/test');
      if (!tests.existsSync()) continue;
      final usesTag = tests
          .listSync(recursive: true, followLinks: false)
          .whereType<File>()
          .where((f) => f.path.endsWith('.dart'))
          .any(
            (f) => declaredSuiteTags(f.readAsStringSync()).contains(tag),
          );
      if (usesTag &&
          scopes.isNotEmpty &&
          !scopes.any((s) => s.hasMatch(package.key))) {
        violations.add(
          Violation(package.key, 'Tagged tests missing from $lane'),
        );
      }
    }
  }
  return violations;
}

/// Literal metadata, including multiline/conditional tags; comments and test
/// data strings cannot masquerade as executable suite metadata.
Set<String> declaredSuiteTags(String source) {
  final visitor = _SuiteTags();
  parseString(content: source).unit.accept(visitor);
  return visitor.tags;
}

final class _SuiteTags extends RecursiveAstVisitor<void> {
  final tags = <String>{};
  void _collect(AstNode node) => node.accept(_TagLiterals(tags));

  @override
  void visitAnnotation(Annotation node) {
    if (node.name.name.split('.').last == 'Tags') {
      f
...[TRUNCATED at 4000 chars, total size=4519]...

```
Barrel `tools/dep_graph_check/lib/ci_selection.dart`:
```dart
import 'dart:io';

import 'package:yaml/yaml.dart';

/// Workspace package inputs used to select behavioral consumers.
typedef CiPackage = ({String path, Set<String> dependencies});

/// Reads exactly the declared workspace, including examples and test tools.
Map<String, CiPackage> workspacePackages(Directory root) {
  final manifest =
      loadYaml(File('${root.path}/pubspec.yaml').readAsStringSync()) as YamlMap;
  final packages = <String, CiPackage>{};
  for (final entry in (manifest['workspace'] as YamlList).cast<String>()) {
    final paths = _expand(root, entry);
    for (final path in paths) {
      final file = File('${root.path}/$path/pubspec.yaml');
      if (!file.existsSync()) continue;
      final yaml = loadYaml(file.readAsStringSync()) as YamlMap;
      final name = yaml['name'] as String;
      if (!RegExp(r'^[a-z][a-z0-9_]*$').hasMatch(name)) {
        throw FormatException('Invalid workspace package name: $name');
      }
      packages[name] = (
        path: path,
        dependencies: {
          for (final section in ['dependencies', 'dev_dependencies'])
            ...?((yaml[section] as YamlMap?)?.keys.cast<String>()),
        },
      );
    }
  }
  return packages;
}

Iterable<String> _expand(Directory root, String entry) sync* {
  if (!entry.contains('*')) {
    yield entry;
    return;
  }
  final slash = entry.lastIndexOf('/');
  final parent = slash < 0 ? '' : entry.substring(0, slash + 1);
  if (parent.contains('*')) {
    throw FormatException('Unsupported workspace parent glob: $entry');
  }
  final pattern = RegExp(
    '^${RegExp.escape(entry.substring(slash + 1)).replaceAll(r'\*', '.*')}\$',
  );
  for (final dir in Directory(
    '${root.path}/$parent',
  ).listSync(followLinks: false).whereType<Directory>()) {
    final name = dir.uri.pathSegments.where((s) => s.isNotEmpty).last;
    if (pattern.hasMatch(name)) yield '$parent$name';
  }
}

/// Null means full workspace. Shared or unknown inputs deliberately select all.
/// A package change includes the complete reverse dependency closure, including
/// dev dependencies and examples; an empty diff also uses the full run.
Set<String>? affectedPackages(
  Map<String, CiPackage> packages,
  Iterable<String> changedPaths,
) {
  final selected = <String>{};
  for (final path in changedPaths) {
    if (path.startsWith('tools/dep_graph_check/') ||
        path.startsWith('tools/axioma_lints')) {
      return null;
    }
    final owners = packages.entries.where(
      (entry) => path.startsWith('${entry.value.path}/'),
    );
    if (owners.isEmpty) return null;
    selected.addAll(owners.map((entry) => entry.key));
  }
  if (selected.isEmpty) return null;
  var grew = true;
  while (grew) {
    grew = false;
    for (final entry in packages.entries) {
      if (!selected.contains(entry.key) &&
          entry.value.dependencies.any(selected.contains)) {
        selected.add(entry.key);
        grew = true;
      }
    }
  }
  return selected;
}

/// Produces only validated Melos scope flags, or no flags for a full run.
String melosSelection(Set<String>? packages) {
  if (packages == null) return '';
  final names = packages.toList()..sort();
  if (names.any((name) => !RegExp(r'^[a-z][a-z0-9_]*$').hasMatch(name))) {
    throw const FormatException('Invalid package selection');
  }
  return names.map((name) => '--scope=$name').join(' ');
}

```
Barrel `tools/dep_graph_check/lib/dep_graph_check.dart`:
```dart
import 'dart:io';

import 'package:yaml/yaml.dart';

/// Canonical core count; P1.10 owns any 16/17 change.
const expectedCorePackages = 16;

/// Direct edges in plans/erp/02_Codebase_Architecture.md §3.1.
const Map<String, Set<String>> kAllowedDirect = {
  'axioma_contracts': {},
  'axioma_module_api': {'axioma_contracts'},
  'axioma_dev_runtime': {'axioma_contracts', 'axioma_module_api'},
  'axioma_cli': {'axioma_contracts', 'axioma_module_api'},
  'axioma_dev_sdk': {
    'axioma_contracts',
    'axioma_module_api',
    'axioma_dev_runtime',
    'axioma_cli',
  },
  'axioma_utils': {'axioma_contracts'},
  'axioma_events': {'axioma_utils'},
  'axioma_core': {'axioma_events', 'axioma_utils', 'axioma_module_api'},
  'axioma_plugins': {'axioma_core', 'axioma_module_api'},
  'axioma_router': {'axioma_core'},
  'axioma_data': {'axioma_core'},
  'axioma_sync': {'axioma_data'},
  'axioma_authz': {'axioma_data'},
  'axioma_tax': {'axioma_data'},
  'axioma_regcontent': {'axioma_tax', 'axioma_data'},
  'axioma_finance': {'axioma_tax', 'axioma_data'},
  'axioma_fiscal': {'axioma_tax', 'axioma_core'},
  'axioma_receipt': {'axioma_core', 'axioma_data'},
  'axioma_ui': {'axioma_router', 'axioma_core'},
  'axioma_mcp': {'axioma_core'},
  'axioma_assistant': {'axioma_mcp', 'axioma_core', 'axioma_data'},
};

/// Freezed runtime annotations implement the approved Freezed dependency.
const contractsThirdParty = {
  'meta',
  'freezed',
  'freezed_annotation',
  'decimal',
};

/// Computes the dependencies automatically allowed by §3.1.
Map<String, Set<String>> transitiveClosure(Map<String, Set<String>> direct) {
  final memo = <String, Set<String>>{};
  Set<String> visit(String pkg, Set<String> path) {
    if (memo.containsKey(pkg)) return memo[pkg]!;
    if (path.contains(pkg)) {
      throw StateError('Цикл в матрице §3.1: ${[...path, pkg].join(' -> ')}');
    }
    final out = <String>{...?direct[pkg]};
    for (final d in {...out}) {
      out.addAll(visit(d, {...path, pkg}));
    }
    return memo[pkg] = out;
  }

  for (final pkg in direct.keys) {
    visit(pkg, {});
  }
  return memo;
}

/// A dependency or topology violation.
class Violation {
  /// Creates a violation with its owning package.
  Violation(this.package, this.message);

  /// Package or workspace owning the violation.
  final String package;

  /// Human-readable reason.
  final String message;

  @override
  String toString() => '$package: $message';
}

/// Checks only core packages and public contracts, excluding integrations.
List<Violation> checkWorkspace(Directory root) {
  final allowed = transitiveClosure(kAllowedDirect);
  final violations = <Violation>[];
  final seen = <String>{};
  var coreCount = 0;
  for (final group in ['packages', 'contracts']) {
    final directory = Directory('${root.path}/$group');
    if (!directory.existsSync()) {
      violations.add(Violation('workspace', 'Missing $group directory'));
      continue;
    }
    final packages =
        directory
            .listSync(followLinks: false)
            .whereType<Directory>()
            .where(
              (dir) => dir.uri.pathSegments
                  .where((s) => s.isNotEmpty)
                  .last
                  .startsWith('axioma_'),
            )
            .toList()
          ..sort((a, b) => a.path.compareTo(b.path));
    if (group == 'packages') coreCount = packages.length;
    for (final package in packages) {
      final file = File('${package.path}/pubspec.yaml');
      if (!file.existsSync()) {
        violations.add(Violation(package.path, 'Missing pubspec.yaml'));
        continue;
      }
      final yaml = loadYaml(file.readAsStringSync());
      if (yaml is! YamlMap || yaml['name'] is! String) {
        violations.add(Violation(package.path, 'Missing package name'));
        continue;
      }
      final name = yaml['name'] as String;
      if (!seen.add(name)) violations.add(Violation(name, 'Duplicate package'));
      if (!allowed.containsKey(name)) {
      
...[TRUNCATED at 4000 chars, total size=5275]...

```
### `tools/perf`
```yaml
name: semantic_perf
description: Repeatable SP-17 journal and semantic-query performance harness.
publish_to: none
environment:
  sdk: ^3.12.0
dependencies:
  args: ^2.7.0
  crypto: ^3.0.6
  drift: 2.34.4
  drift_postgres: 1.3.1
  postgres: ^3.5.12
  sqlite3: ^3.3.0
dev_dependencies:
  test: ^1.25.0

```
Barrel `tools/perf/lib/fixture.dart`:
```dart
import 'dart:io';
import 'package:postgres/postgres.dart' as pg;
import 'perf.dart';

/// Creates/drops only the database it owns on a disposable test PG service.
class PerfFixture {
  PerfFixture(this.db, this.dispose);
  final PerfDb db;
  final Future<void> Function() dispose;
  static Future<PerfFixture> pgFixture() async {
    final url = Platform.environment['PERF_PG_URL'];
    if (url == null)
      throw StateError('PERF_PG_URL required; PostgreSQL is not skipped');
    final uri = Uri.parse(url), auth = uri.userInfo.split(':');
    final admin = await pg.Connection.open(
      pg.Endpoint(
        host: uri.host,
        port: uri.hasPort ? uri.port : 5432,
        database: uri.path.substring(1),
        username: Uri.decodeComponent(auth[0]),
        password: auth.length > 1 ? Uri.decodeComponent(auth[1]) : null,
      ),
      settings: const pg.ConnectionSettings(sslMode: pg.SslMode.disable),
    );
    final name = 'perf_${pid}_${DateTime.now().microsecondsSinceEpoch}';
    try {
      await admin.execute('CREATE DATABASE "$name"');
    } catch (_) {
      await admin.close();
      rethrow;
    }
    return PerfFixture(
      PerfDb.postgres(uri.replace(path: '/$name').toString()),
      () async {
        try {
          await admin.execute('DROP DATABASE "$name"');
        } finally {
          await admin.close();
        }
      },
    );
  }

  Future<void> close() async {
    try {
      await db.close();
    } finally {
      await dispose();
    }
  }
}

```
Barrel `tools/perf/lib/perf.dart`:
```dart
export 'src/database.dart';
export 'src/generator.dart';
export 'src/benchmark.dart';

```
### `tools/schema_export`
```yaml
name: schema_export
description: Compose the full SDK storage profile for the CI schema diff.
publish_to: none
resolution: workspace

environment:
  sdk: ^3.13.0

dependencies:
  axioma_assistant: ^0.1.0
  axioma_authz: ^0.1.0
  axioma_data: ^0.1.0
  axioma_finance: ^0.1.0
  axioma_fiscal: ^0.1.0
  axioma_receipt: ^0.1.0
  axioma_regcontent: ^0.1.0
  axioma_sync: ^0.1.0
  axioma_tax: ^0.1.0

```

## Public Classes, Enums, Mixins, Typedefs & Tables across ERP-SDK
- `contracts/axioma_cli/lib/src/module_tools.dart`:
  - `final class ModuleArtifact {`
- `contracts/axioma_cli/lib/src/runner.dart`:
  - `final class AxiomaCli {`
- `contracts/axioma_contracts/lib/src/commands/command_envelope.dart`:
  - `final class CommandEnvelope<P> {`
- `contracts/axioma_contracts/lib/src/context/authz.dart`:
  - `typedef AbilityKey = String;`
  - `typedef DecisionRef = String;`
  - `final class Subject {`
  - `final class ResourceRef {`
  - `final class AuthzContext {`
  - `enum Effect {`
  - `sealed class Obligation {`
  - `final class ConfirmObligation extends Obligation {`
  - `final class AuditReadObligation extends Obligation {`
  - `final class ReasonRequiredObligation extends Obligation {`
  - `final class DualControlObligation extends Obligation {`
  - `final class TraceLine {`
  - `abstract base class DecisionTrace {`
  - `final class Decision {`
  - `sealed class AuthzExplanation {`
  - `final class RecordedExplanation extends AuthzExplanation {`
  - `final class ExplanationNotFound extends AuthzExplanation {`
  - `abstract interface class Authz {`
  - `abstract interface class QueryAuthz {`
  - `sealed class QueryAuthorization {`
  - `final class QueryDenied extends QueryAuthorization {`
  - `final class QueryScope {`
  - `final class QueryPermit extends QueryAuthorization {`
- `contracts/axioma_contracts/lib/src/context/axioma_context.dart`:
  - `abstract base class AxiomaContext {`
- `contracts/axioma_contracts/lib/src/context/command_bus.dart`:
  - `abstract base class CommandBus {`
- `contracts/axioma_contracts/lib/src/context/event_bus.dart`:
  - `typedef EventHandler = Future<void> Function(EventEnvelope envelope);`
  - `enum DeliveryMode {`
  - `abstract interface class Subscription {`
  - `abstract base class EventBus {`
- `contracts/axioma_contracts/lib/src/context/facets.dart`:
  - `abstract base class DataAccess {`
  - `abstract base class RouterRegistry {`
  - `abstract base class UiRegistry {`
  - `abstract base class McpRegistry {`
- `contracts/axioma_contracts/lib/src/context/locale_context.dart`:
  - `final class LocaleContext {`
- `contracts/axioma_contracts/lib/src/context/scheduler.dart`:
  - `final class TaskContext {`
  - `final class ScheduledTask {`
  - `abstract base class Scheduler {`
- `contracts/axioma_contracts/lib/src/context/semantic_services.dart`:
  - `final class HostSemanticServices {`
- `contracts/axioma_contracts/lib/src/context/session.dart`:
  - `abstract base class Session {`
- `contracts/axioma_contracts/lib/src/context/shell.dart`:
  - `final class ShellCapabilities {`
  - `final class ShellRuntimeState {`
- `contracts/axioma_contracts/lib/src/data/pagination.dart`:
  - `final class Pagination {`
- `contracts/axioma_contracts/lib/src/events/correlation.dart`:
  - `final class CorrelationId {`
- `contracts/axioma_contracts/lib/src/events/event_envelope.dart`:
  - `extension type const EventType(String value) {`
  - `final class EventEnvelope {`
- `contracts/axioma_contracts/lib/src/events/initiator.dart`:
  - `enum ActorKind {`
  - `final class Initiator {`
- `contracts/axioma_contracts/lib/src/obs/observability_sink.dart`:
  - `enum TelemetrySignal {`
  - `enum TelemetryLevel {`
  - `final class TelemetryEvent {`
  - `abstract class ObservabilitySink {`
- `contracts/axioma_contracts/lib/src/obs/telemetry_context.dart`:
  - `final class TelemetryContext {`
- `contracts/axioma_contracts/lib/src/result/failure.dart`:
  - `sealed class Failure {`
  - `base class ValidationFailure extends Failure {`
  - `final class FieldViolation {`
  - `base class NotFoundFailure extends Failure {`
  - `base class PermissionFailure extends Failure {`
  - `base class PeriodClosedFailure extends Failure {`
  - `base class ConflictFailure extends Failure {`
  - `base class ContentPackRejected extends Failure {`
  - `base class PluginIncompatible extends Failure {`
  - `base class InfraFailure extends Failure {`
- `contracts/axioma_contracts/lib/src/result/failure_codes.dart`:
  - `abstract final class FailureCodes {`
- `contracts/axioma_contracts/lib/src/result/result.dart`:
  - `sealed class Result<T> {`
  - `final class Ok<T> extends Result<T> {`
  - `final class Err<T> extends Result<T> {`
- `contracts/axioma_contracts/lib/src/sync/sync.dart`:
  - `enum ConflictPolicy {`
  - `final class SyncInboundItem {`
  - `abstract class SyncableEntity {`
- `contracts/axioma_contracts/lib/src/values/business_date.dart`:
  - `final class BusinessDate implements Comparable<BusinessDate> {`
- `contracts/axioma_contracts/lib/src/values/date_range.dart`:
  - `final class DateRange {`
- `contracts/axioma_contracts/lib/src/values/money.dart`:
  - `final class Money implements Comparable<Money> {`
  - `final class CurrencyMismatchError extends Error {`
  - `final class MoneyOverflowError extends Error {`
- `contracts/axioma_contracts/lib/src/values/org_id.dart`:
  - `extension type const OrgId(Ulid value) {}`
- `contracts/axioma_contracts/lib/src/values/quantity.dart`:
  - `final class Quantity implements Comparable<Quantity> {`
  - `final class UnitMismatchError extends Error {`
- `contracts/axioma_contracts/lib/src/values/rounding_mode.dart`:
  - `enum RoundingMode {`
- `contracts/axioma_contracts/lib/src/values/ulid.dart`:
  - `final class Ulid implements Comparable<Ulid> {`
- `contracts/axioma_dev_runtime/lib/src/contract_tests.dart`:
  - `final class PluginContractHooks {`
  - `final class PluginContractReport {`
  - `final class PluginContractTests {`
  - `final class _DeniedRepository {}`
- `contracts/axioma_dev_runtime/lib/src/fake_context.dart`:
  - `typedef FakeCommandHandler = Future<Result<Object?>> Function(Object? payload);`
  - `final class FakeAxiomaContext extends AxiomaContext`
  - `final class FakeSession extends Session {`
  - `final class FakeDataAccess extends DataAccess {`
  - `final class FakeRepository {`
  - `final class FakeEventBus extends EventBus {`
  - `final class _FakeSubscription implements Subscription {`
  - `final class FakeRouterRegistry extends RouterRegistry {`
  - `final class FakeUiRegistry extends UiRegistry {`
  - `final class FakeMcpRegistry extends McpRegistry {`
  - `final class FakeCommandBus extends CommandBus {`
  - `final class FakeAuthz implements Authz {`
  - `final class _FakeTrace extends DecisionTrace {`
  - `final class FakeScheduler extends Scheduler {`
  - `final class _FakeTask {`
- `contracts/axioma_module_api/lib/src/module_manifest.dart`:
  - `final class PluginManifest {`
  - `final class ModuleManifestParser {`
  - `enum ModuleContributionKind {`
  - `final class ModuleContribution {`
- `contracts/axioma_module_api/lib/src/plugin/axioma_plugin.dart`:
  - `abstract base class AxiomaPlugin {`
  - `final class ModuleBinding {`
  - `abstract interface class ModuleRegistration {`
- `examples/example_plugin/lib/example_plugin.dart`:
  - `final class ExamplePlugin extends AxiomaPlugin {`
- `packages/axioma_assistant/lib/src/llm_provider.dart`:
  - `abstract class LLMProvider {`
  - `final class LlmMessage {`
  - `final class LlmToolDefinition {`
  - `final class LlmCompletionRequest {`
  - `final class LlmCompletion {`
  - `final class LlmQuotaExceeded implements Exception {`
- `packages/axioma_assistant/lib/src/orchestration/explanation.dart`:
  - `enum Origin { semanticQuery, calculation, authorization }`
  - `enum Field { totalMinor, baseMinor, rateNano, taxMinor }`
  - `enum Phrase {`
  - `enum AccessReason { allowed, missingAbility, scopeDenied, confirmationRequired }`
  - `class SourceEntry {`
  - `class Fact {`
  - `class SemanticTrace {`
  - `class CalculationTrace {`
  - `class AuthorizationTrace {`
  - `class Evidence {`
  - `class TraceBundle {`
  - `sealed class Segment {}`
  - `class TextSegment extends Segment {`
  - `class NumberSlot extends Segment {`
  - `class AnswerTemplate {`
  - `class Span {`
  - `class Dialogue {`
  - `class ExplanationAssembler {`
  - `enum Surface { memo, document, toolOutput }`
  - `class UntrustedData {`
  - `class PlannerInput {`
- `packages/axioma_assistant/lib/src/orchestration/orchestration.dart`:
  - `enum AssistantRoute { cloud, local, deterministic }`
  - `enum AssistantPhase {`
  - `final class AssistantAvailability {`
  - `final class AssistantCancellation {`
  - `final class AssistantPlan {`
  - `final class AssistantData {`
  - `final class AssistantStep {`
  - `typedef AssistantPlanner =`
  - `final class AssistantProgress {`
  - `final class AssistantTurn {`
  - `final class AssistantOrchestrator {`
  - `final class _Cancelled implements Exception {`
- `packages/axioma_assistant/lib/src/providers/async_provider.dart`:
  - `abstract class AsyncLlmProvider {`
  - `final class SynchronousLlmAdapter extends AsyncLlmProvider {`
  - `enum InferenceFailureKind {`
  - `final class InferenceFailure implements Exception {`
  - `abstract class LlmWireCodec {`
  - `final class ChatCompletionCodec extends LlmWireCodec {`
  - `final class HttpLlmProvider extends AsyncLlmProvider {`
  - `abstract class AsrProvider {`
  - `final class AsrAudio {`
  - `final class AsrTranscript {`
- `packages/axioma_assistant/lib/src/queue/pending_actions.dart`:
  - `final class AssistantQueueSchemaModule extends SchemaModule {`
  - `final class PendingActionInspection {`
  - `final class AssistantPendingActions {`
- `packages/axioma_authz/benchmark/gen.dart`:
  - `class Workload {`
  - `class Call {`
- `packages/axioma_authz/lib/src/audit/audit.dart`:
  - `final class AuthzAudit implements TraceStore {`
  - `final class AuthorizedRead {`
- `packages/axioma_authz/lib/src/audit/obligations.dart`:
  - `final class ApprovalRepository {`
- `packages/axioma_authz/lib/src/pdp/decision.dart`:
  - `final class CanonicalDecisionTrace extends DecisionTrace {`
  - `abstract interface class TraceStore {`
- `packages/axioma_authz/lib/src/pdp/pdp.dart`:
  - `typedef SubjectKey = (String, String);`
  - `class Role {`
  - `class Assignment {`
  - `class Delegation {`
  - `class ResourceGrant {`
  - `class Snapshot {`
  - `class Pdp implements Authz, QueryAuthz {`
- `packages/axioma_authz/lib/src/policy/model.dart`:
  - `class Ability {`
  - `class SourceEntry {`
  - `class Policy {`
  - `class CompiledSource {`
- `packages/axioma_authz/lib/src/rls/rls_compiler.dart`:
  - `class TableSpec {`
- `packages/axioma_authz/lib/src/roles/role_repository.dart`:
  - `final class RoleRepository {`
- `packages/axioma_authz/lib/src/schema/authz_schema.dart`:
  - `final class AuthzSchemaModule extends SchemaModule {`
- `packages/axioma_core/lib/src/commands/command_bus_impl.dart`:
  - `final class CommandBusImpl extends CommandBus {`
- `packages/axioma_core/lib/src/commands/command_envelope_factory.dart`:
  - `final class CommandEnvelopeFactory {`
- `packages/axioma_core/lib/src/commands/command_registry.dart`:
  - `typedef CommandHandler<P, R> =`
  - `enum CommandCompletion {`
  - `final class CommandResultCodec<R> {`
  - `final class McpToolBinding {`
  - `final class AxfActionBinding {`
  - `final class CommandSpec<P, R> {`
  - `final class CommandRegistry {`
  - `final class _OwnedCommand {`
- `packages/axioma_core/lib/src/commands/middleware/audit_middleware.dart`:
  - `final class AuditRecord {`
  - `abstract interface class AuditSink {`
  - `final class AuditMiddleware extends CommandMiddleware {`
- `packages/axioma_core/lib/src/commands/middleware/authz_middleware.dart`:
  - `abstract interface class AuthzDenySink {`
  - `final class CommandAuthorization {`
  - `typedef CommandAuthzResolver =`
  - `typedef CommandObligationExecutor =`
  - `typedef CommandDecisionRecorder =`
  - `final class AuthzMiddleware extends CommandMiddleware {`
- `packages/axioma_core/lib/src/commands/middleware/command_middleware.dart`:
  - `final class CommandContext {`
  - `typedef CommandNext<R> = Future<Result<R>> Function();`
  - `abstract base class CommandMiddleware {`
- `packages/axioma_core/lib/src/commands/middleware/correlation_middleware.dart`:
  - `final class CorrelationMiddleware extends CommandMiddleware {`
- `packages/axioma_core/lib/src/commands/middleware/idempotency_middleware.dart`:
  - `final class StoredResult {`
  - `abstract interface class IdempotencyStore {`
  - `final class IdempotencyMiddleware extends CommandMiddleware {`
- `packages/axioma_core/lib/src/context/axioma_context_impl.dart`:
  - `final class AxiomaContextImpl extends AxiomaContext {`
- `packages/axioma_core/lib/src/context/context_scope.dart`:
  - `final class ContextScope {`
- `packages/axioma_core/lib/src/licensing/entitlement_state_machine.dart`:
  - `enum EntitlementState {`
  - `final class EntitlementStateMachine {`
- `packages/axioma_core/lib/src/licensing/license_verifier.dart`:
  - `abstract interface class LicenseVerifier {`
  - `final class Ed25519LicenseVerifier implements LicenseVerifier {`
- `packages/axioma_core/lib/src/licensing/offline_lease.dart`:
  - `final class OfflineLease {`
- `packages/axioma_core/lib/src/lifecycle/kernel_bootstrap.dart`:
  - `enum KernelStage {`
  - `final class KernelStageEvent {`
  - `final class KernelLifecycleStep {`
  - `final class KernelStageFailure extends InfraFailure {`
  - `final class AxiomaKernel {`
  - `final class KernelBootstrap {`
- `packages/axioma_core/lib/src/lifecycle/kernel_readiness.dart`:
  - `final class KernelReadiness {`
- `packages/axioma_core/lib/src/lifecycle/shutdown.dart`:
  - `final class CompletedKernelStage {`
  - `final class KernelShutdown {`
- `packages/axioma_core/lib/src/profiles/deploy_profile.dart`:
  - `enum DeployKind {`
  - `enum DbDialect {`
  - `enum SchedulerKind {`
  - `final class DeployProfile {`
- `packages/axioma_core/lib/src/profiles/scheduler/in_process_scheduler.dart`:
  - `final class InProcessScheduler extends Scheduler {`
- `packages/axioma_core/lib/src/security/manifest_permissions.dart`:
  - `final class ManifestPermissions {`
- `packages/axioma_core/lib/src/security/session_impl.dart`:
  - `final class SessionImpl extends Session {`
- `packages/axioma_data/lib/src/commands/command_persistence.dart`:
  - `abstract interface class CommandPersistence {`
- `packages/axioma_data/lib/src/commands/command_store.dart`:
  - `final class CommandStore implements IdempotencyStore, AuditSink {`
  - `final class _Attempt {`
  - `final class _Rejected implements Exception {`
- `packages/axioma_data/lib/src/commands/drift_command_persistence.dart`:
  - `final class _DriftCommandPersistence implements CommandPersistence {`
- `packages/axioma_data/lib/src/db/axioma_database.dart`:
  - `final class AxiomaDatabase {`
  - `final class StorageDatabase extends GeneratedDatabase {`
- `packages/axioma_data/lib/src/db/connection/connect.dart`:
  - `final class _ExecutorLease {`
- `packages/axioma_data/lib/src/db/connection/options.dart`:
  - `sealed class DataConnection {`
  - `final class MemoryConnection extends DataConnection {`
  - `final class SqliteFileConnection extends DataConnection {`
  - `final class PostgresConnection extends DataConnection {`
- `packages/axioma_data/lib/src/db/dialect/data_dialect.dart`:
  - `final class _DataDialect {`
- `packages/axioma_data/lib/src/db/dialect/ext_dialect.dart`:
  - `final class _ExtDialect {`
- `packages/axioma_data/lib/src/db/dialect/finance_dialect.dart`:
  - `final class _FinanceDialect {`
- `packages/axioma_data/lib/src/db/dialect/reporting_dialect.dart`:
  - `final class _ReportingDdl {`
- `packages/axioma_data/lib/src/db/dialect/tax_content_dialect.dart`:
  - `final class _TaxContentDialect {`
- `packages/axioma_data/lib/src/db/dialect/temporal_dialect.dart`:
  - `abstract interface class TemporalDialectHooks {`
  - `final class _TemporalDialect implements TemporalDialectHooks {`
- `packages/axioma_data/lib/src/etl/mode_fence.dart`:
  - `final class _ModeFence {`
- `packages/axioma_data/lib/src/etl/mode_migration.dart`:
  - `final class ModeMigrationSchemaModule extends SchemaModule {`
  - `final class MigrationSnapshot {`
  - `final class MigrationReceipt {`
  - `final class ModeMigration {`
- `packages/axioma_data/lib/src/ext/ext_field_registry.dart`:
  - `final class ExtFieldDefinition implements TemporalRow {`
  - `final class _FieldCodec implements TemporalCodec<ExtFieldDefinition> {`
  - `final class ExtFieldRegistry {`
- `packages/axioma_data/lib/src/ext/index_generator.dart`:
  - `enum ExtValueType {`
  - `final class ExtIndex {`
  - `final class ExtIndexGenerator {`
  - `final class _IndexedModule extends SchemaModule {`
- `packages/axioma_data/lib/src/ext/settings_repository.dart`:
  - `enum SettingType {`
  - `final class SettingDefinition {`
  - `final class SettingsRepository {`
- `packages/axioma_data/lib/src/jobs/drift_work_persistence.dart`:
  - `final class _DriftWorkPersistence implements WorkPersistence {`
- `packages/axioma_data/lib/src/jobs/durable_jobs.dart`:
  - `enum DurableQueueKind {`
  - `final class DurableJob {`
  - `final class DurableJobStorage {`
  - `final class RuntimeAuthoritySchemaModule extends SchemaModule {`
  - `final class RuntimeAuthority {`
- `packages/axioma_data/lib/src/jobs/work_persistence.dart`:
  - `abstract interface class WorkPersistence {`
- `packages/axioma_data/lib/src/migrations/deployment_persistence.dart`:
  - `abstract interface class DeploymentPersistence {`
- `packages/axioma_data/lib/src/migrations/drift_deployment_persistence.dart`:
  - `final class _DriftDeploymentPersistence implements DeploymentPersistence {`
- `packages/axioma_data/lib/src/migrations/migration_plan.dart`:
  - `final class MigrationPlan {`
- `packages/axioma_data/lib/src/migrations/plugin_migrator.dart`:
  - `final class PluginSchemaMigration {`
  - `final class PluginMigrator {`
- `packages/axioma_data/lib/src/projections/projection_builder.dart`:
  - `final class ProjectionSnapshot {`
  - `final class ProjectionBuilder {`
- `packages/axioma_data/lib/src/projections/projection_source.dart`:
  - `final class ProjectionEvent {`
  - `abstract interface class ProjectionSource {`
- `packages/axioma_data/lib/src/reporting/drift_reporting_persistence.dart`:
  - `final class _DriftReportingPersistence implements ReportingPersistence {`
- `packages/axioma_data/lib/src/reporting/metric_registry.dart`:
  - `final class MetricRegistry {`
  - `final class _Catalog {`
- `packages/axioma_data/lib/src/reporting/query_compiler.dart`:
  - `final class _QueryPlan {`
  - `final class _Fraction {`
- `packages/axioma_data/lib/src/reporting/reporting_persistence.dart`:
  - `abstract interface class ReportingPersistence {`
- `packages/axioma_data/lib/src/reporting/rollup_builder.dart`:
  - `final class RollupSnapshot {`
  - `final class RollupBuilder {`
- `packages/axioma_data/lib/src/reporting/semantic_query.dart`:
  - `final class ActorContext {`
  - `final class SemanticRequest {`
  - `abstract interface class SemanticQuery {`
  - `final class SemanticValidation {`
  - `sealed class SemanticOutcome {`
  - `final class SemanticReject extends SemanticOutcome {`
  - `final class SemanticResult extends SemanticOutcome {`
  - `typedef ReportingObligations =`
  - `final class ReportingLimits {`
  - `final class _SemanticQuery implements SemanticQuery {`
  - `final class _ReportDenied implements Exception {`
- `packages/axioma_data/lib/src/reporting/sql_compiler.dart`:
  - `final class _ReportingSql {`
  - `final class _ReportingCompiler {`
- `packages/axioma_data/lib/src/repositories/finance.dart`:
  - `final class StoredFinanceEntry {`
  - `final class FinanceStorage implements ProjectionSource {`
- `packages/axioma_data/lib/src/repositories/regcontent.dart`:
  - `final class RegcontentStorage {`
- `packages/axioma_data/lib/src/repositories/repositories.dart`:
  - `final class PartyRecord {`
  - `final class DocumentRecord {`
  - `abstract base class _TenantRepository<T> {`
  - `final class PartyRepository extends _TenantRepository<PartyRecord> {`
  - `final class DocumentRepository extends _TenantRepository<DocumentRecord> {`
  - `final class AuthzStorage {`
- `packages/axioma_data/lib/src/repositories/sync.dart`:
  - `final class SyncStorage {`
  - `final class StoredSyncItem {`
  - `final class StoredSyncInbox {`
- `packages/axioma_data/lib/src/repositories/tax_calculations.dart`:
  - `final class StoredTaxCalculation {`
  - `final class TaxCalculationStorage {`
- `packages/axioma_data/lib/src/repositories/tax_content.dart`:
  - `final class TaxContentReader {`
- `packages/axioma_data/lib/src/repositories/tax_payer_state.dart`:
  - `final class TaxPayerStateStorage {`
- `packages/axioma_data/lib/src/rls/bootstrap_rls.dart`:
  - `final class _BootstrapRls {`
- `packages/axioma_data/lib/src/schema/ddl_policy.dart`:
  - `final class DdlPolicy {`
- `packages/axioma_data/lib/src/schema/drift_table.dart`:
  - `final class _SchemaTable extends Table`
- `packages/axioma_data/lib/src/schema/modules/command_schema.dart`:
  - `final class CommandSchemaModule extends SchemaModule {`
- `packages/axioma_data/lib/src/schema/modules/core_schema.dart`:
  - `final class CoreSchemaModule extends SchemaModule {`
- `packages/axioma_data/lib/src/schema/modules/doc_schema.dart`:
  - `final class DocSchemaModule extends SchemaModule {`
- `packages/axioma_data/lib/src/schema/modules/ext_schema.dart`:
  - `final class ExtSchemaModule extends SchemaModule {`
- `packages/axioma_data/lib/src/schema/modules/imp_schema.dart`:
  - `final class ImpSchemaModule extends SchemaModule {`
- `packages/axioma_data/lib/src/schema/modules/ref_schema.dart`:
  - `final class RefSchemaModule extends SchemaModule {`
- `packages/axioma_data/lib/src/schema/modules/rpt_schema.dart`:
  - `final class RptSchemaModule extends SchemaModule {`
- `packages/axioma_data/lib/src/schema/modules/sys_schema.dart`:
  - `final class SysSchemaModule extends SchemaModule {`
- `packages/axioma_data/lib/src/schema/schema_module.dart`:
  - `enum StorageType {`
  - `final class SchemaColumn {`
  - `final class SchemaReference {`
  - `final class SchemaIndex {`
  - `final class SchemaTable {`
  - `sealed class SchemaChange {`
  - `final class CreateTable extends SchemaChange {`
  - `final class AddColumn extends SchemaChange {`
  - `final class CreateIndex extends SchemaChange {`
  - `final class SchemaMigration {`
  - `final class SchemaSeed {`
  - `abstract base class SchemaModule {`
  - `final class CreateExtIndex extends SchemaChange {`
  - `final class UpgradeExtRegistry extends SchemaChange {`
  - `final class UpgradeTaxReferences extends SchemaChange {`
  - `enum FinanceTablePolicy {`
- `packages/axioma_data/lib/src/telemetry/ring_buffer.dart`:
  - `enum TelemetryFieldKind {`
  - `final class TelemetryField {`
  - `final class TelemetryPolicy {`
  - `abstract class TelemetryConsent {`
  - `final class SettingsTelemetryConsent extends TelemetryConsent {`
  - `enum TelemetryContour {`
  - `final class TelemetryCipherUnavailable implements Exception {`
  - `final class TelemetryRingBuffer extends ObservabilitySink {`
  - SQL Tables: ['obs_event', 'obs_owner']
- `packages/axioma_data/lib/src/temporal/drift_temporal_repository.dart`:
  - `final class DriftTemporalRepository<T extends TemporalRow>`
- `packages/axioma_data/lib/src/temporal/temporal_columns.dart`:
  - `final class Temporal {`
  - `mixin TemporalColumns on Table {`
- `packages/axioma_data/lib/src/temporal/temporal_errors.dart`:
  - `sealed class TemporalWriteError implements Exception {`
  - `final class SupersedeTargetNotActive extends TemporalWriteError {`
  - `final class InvalidInterval extends TemporalWriteError {`
  - `final class OverlapViolation extends TemporalWriteError {`
  - `final class ConcurrentSupersede extends TemporalWriteError {`
- `packages/axioma_data/lib/src/temporal/temporal_repository.dart`:
  - `abstract interface class TemporalRepository<T extends TemporalRow> {`
- `packages/axioma_data/lib/src/temporal/temporal_row.dart`:
  - `abstract interface class TemporalRow {`
  - `abstract interface class TemporalCodec<T extends TemporalRow> {`
- `packages/axioma_data/lib/src/tenancy/org_data_access.dart`:
  - `final class OrgDataAccess extends _TenantDataAccess {`
  - `final class AuthorizedDataAccess extends _TenantDataAccess {`
  - `abstract base class _TenantDataAccess extends DataAccess {`
  - `final class RepositoryReadAuthorization {`
  - `final class _RepositoryDenied implements Exception {`
- `packages/axioma_events/lib/src/bus/event_bus_impl.dart`:
  - `final class EventBusImpl extends EventBus {`
  - `final class _Subscriber {`
- `packages/axioma_events/lib/src/bus/subscription.dart`:
  - `final class EventSubscription implements Subscription {`
- `packages/axioma_events/lib/src/envelope/envelope_factory.dart`:
  - `final class EnvelopeFactory {`
- `packages/axioma_events/lib/src/journal/event_journal.dart`:
  - `abstract base class EventJournal {`
  - `final class NoopEventJournal extends EventJournal {`
- `packages/axioma_events/lib/src/registry/event_type_registry.dart`:
  - `final class EventTypeSpec {`
  - `final class EventTypeRegistry {`
- `packages/axioma_events/lib/src/testing/recording_event_bus.dart`:
  - `final class RecordingEventBus extends EventBus {`
- `packages/axioma_finance/lib/src/application/context.dart`:
  - `final class FinanceRefusal implements Exception {`
  - `final class FinanceContext {`
- `packages/axioma_finance/lib/src/application/fx.dart`:
  - `final class FxPolicy {`
  - `final class FxConversion {`
  - `final class FxConverter {`
  - `final class FxRevaluation {`
- `packages/axioma_finance/lib/src/application/ledger.dart`:
  - `final class Ledger {`
- `packages/axioma_finance/lib/src/application/period_close.dart`:
  - `final class PeriodCloseRecord {`
  - `final class CloseRequest {`
  - `final class ReopenRequest {`
  - `final class PeriodCloseService {`
- `packages/axioma_finance/lib/src/application/vat_facade.dart`:
  - `final class BaseClassification {`
  - `final class TaxSelection {`
  - `typedef TaxSelector =`
  - `final class PreparedTax {`
  - `final class FinanceTaxCalculation {`
  - `final class VatCalculator {`
  - `final class _PinnedPort implements TaxRuleReadPort {`
- `packages/axioma_finance/lib/src/domain/account.dart`:
  - `final class AccountVersion implements TemporalRow {`
  - `final class AccountVersionCodec implements TemporalCodec<AccountVersion> {`
  - `final class AccountRepository {`
- `packages/axioma_finance/lib/src/domain/journal.dart`:
  - `typedef EntryId = Ulid;`
  - `typedef AccountVersionId = Ulid;`
  - `enum PostingSide {`
  - `final class PostLeg {`
  - `final class PostRequest {`
  - `final class SimplePostRequest {`
  - `final class ReverseRequest {`
  - `final class JournalLine {`
  - `final class JournalEntry {`
  - `typedef PostedEntry = JournalEntry;`
- `packages/axioma_finance/lib/src/infrastructure/projections/balance_projection.dart`:
  - `final class BalanceProjection {`
- `packages/axioma_finance/lib/src/infrastructure/schema/fin_schema.dart`:
  - `final class FinSchemaModule extends SchemaModule {`
- `packages/axioma_finance/lib/src/sync_adapters/journal_adapter.dart`:
  - `final class FinanceJournalSyncAdapter extends SyncableEntity {`
- `packages/axioma_fiscal/lib/src/adapters/ru_ffd/drivers/atol/bindings.g.dart`:
  - `class AtolBindings {`
  - `typedef uchar = ffi.UnsignedChar;`
  - `typedef Dartuchar = int;`
  - `typedef uint = ffi.UnsignedInt;`
  - `typedef Dartuint = int;`
  - `typedef libfptr_handle = ffi.Pointer<ffi.Void>;`
  - `enum libfptr_error {`
  - `enum libfptr_param {`
  - `enum libfptr_model {`
  - `enum libfptr_port {`
  - `enum libfptr_baudrate {`
  - `enum libfptr_bits {`
  - `enum libfptr_parity {`
  - `enum libfptr_stopbits {`
  - `enum libfptr_barcode_type {`
  - `enum libfptr_barcode_correction {`
  - `enum libfptr_tax_mode {`
  - `enum libfptr_step_counter_type {`
  - `enum libfptr_counter_type {`
  - `enum libfptr_shift_state {`
  - `enum libfptr_cut_type {`
  - `enum libfptr_alignment {`
  - `enum libfptr_text_wrap {`
  - `enum libfptr_fn_type {`
  - `enum libfptr_fn_state {`
- `packages/axioma_fiscal/lib/src/adapters/ru_ffd/drivers/atol/driver.dart`:
  - `final class AtolDriverConfig {`
  - `final class AtolFiscalDriver extends FiscalDriver {`
- `packages/axioma_fiscal/lib/src/adapters/ru_ffd/drivers/atol/native_session.dart`:
  - `final class AtolNativeFailure implements Exception {`
  - `final class AtolNativeSession {`
- `packages/axioma_fiscal/lib/src/adapters/ru_ffd/drivers/atol/process_session.dart`:
  - `final class AtolProcessSession {`
- `packages/axioma_fiscal/lib/src/adapters/ru_ffd/drivers/emulator/emulator.dart`:
  - `enum EmulatedRegister {`
  - `final class EmulatedFiscalDriver extends FiscalDriver {`
- `packages/axioma_fiscal/lib/src/adapters/ru_ffd/tax_bridge/preparer.dart`:
  - `final class RuFfdMapping {`
  - `final class RuFfdPreparer extends FiscalPreparer {`
- `packages/axioma_fiscal/lib/src/application/service.dart`:
  - `enum FiscalJobState {`
  - `abstract final class FiscalTransitions {`
  - `final class PdpFiscalAuthorizer {`
  - `final class FiscalService {`
- `packages/axioma_fiscal/lib/src/domain/device.dart`:
  - `final class FiscalDeviceStatus {`
  - `enum FiscalShiftKind {`
  - `final class FiscalShiftCommand {`
  - `sealed class FiscalShiftOutcome {`
  - `final class FiscalShiftConfirmed extends FiscalShiftOutcome {`
  - `final class FiscalShiftNoEffect extends FiscalShiftOutcome {`
  - `final class FiscalShiftUncertain extends FiscalShiftOutcome {`
  - `sealed class FiscalShiftQuery {`
  - `final class FiscalShiftFound extends FiscalShiftQuery {`
  - `final class FiscalShiftAbsent extends FiscalShiftQuery {`
  - `final class FiscalShiftUnknown extends FiscalShiftQuery {`
  - `enum FiscalMarkingDecision {`
  - `final class FiscalMonitoringPolicy {`
- `packages/axioma_fiscal/lib/src/domain/fiscal.dart`:
  - `enum ReceiptKind {`
  - `enum PayKind {`
  - `final class ChargeItem {`
  - `final class PayItem {`
  - `final class NormalizedReceipt {`
  - `final class PreparedFiscalPart {`
  - `final class FiscalReceiptIdentity {`
  - `final class DriverReceipt {`
  - `sealed class FiscalOutcome {`
  - `final class FiscalConfirmed extends FiscalOutcome {`
  - `final class FiscalRejected extends FiscalOutcome {`
  - `final class FiscalUncertain extends FiscalOutcome {`
  - `sealed class FiscalQueryResult {`
  - `final class FiscalReceiptFound extends FiscalQueryResult {`
  - `final class FiscalReceiptAbsent extends FiscalQueryResult {`
  - `final class FiscalReceiptUnknown extends FiscalQueryResult {`
  - `abstract class FiscalDriver {`
  - `abstract class FiscalPreparer {`
- `packages/axioma_fiscal/lib/src/infrastructure/schema.dart`:
  - `final class FiscalSchemaModule extends SchemaModule {`
- `packages/axioma_mcp/lib/src/axioma_mcp_server.dart`:
  - `final class ToolCatalogEntry {`
  - `final class AxiomaMcpServer {`
- `packages/axioma_mcp/lib/src/axioma_tool.dart`:
  - `final class AxiomaToolResult {`
  - `abstract class AxiomaTool {`
- `packages/axioma_mcp/lib/src/host_registry.dart`:
  - `final class ToolActor {`
  - `final class ToolTarget {`
  - `final class ConfirmationPackage {`
  - `final class ToolConfirmation {`
  - `final class StandingAuthorization {`
  - `final class ToolPostHocReview {`
  - `final class HostTool {`
  - `final class ToolAudit {`
  - `final class AuthorizedToolCommand {`
  - `final class HostToolResult {`
  - `final class HostMcpRegistry extends McpRegistry {`
- `packages/axioma_mcp/lib/src/human_initiator.dart`:
  - `final class HumanInitiator {`
- `packages/axioma_mcp/lib/src/tool_tier.dart`:
  - `enum ToolTier {`
- `packages/axioma_plugins/lib/src/activation/activation_store.dart`:
  - `abstract base class ActivationStore {`
  - `final class PluginActivation {`
- `packages/axioma_plugins/lib/src/activation/entitlement_gate.dart`:
  - `final class EntitlementGate {`
- `packages/axioma_plugins/lib/src/contributions/dispatcher.dart`:
  - `final class PluginContribution {`
  - `abstract base class ContributionTarget {`
  - `final class CommandContributionTarget extends ContributionTarget {`
  - `final class SubscriptionContributionTarget extends ContributionTarget {`
  - `final class ContributionDispatcher {`
- `packages/axioma_plugins/lib/src/manifest/compat_gate.dart`:
  - `final class CompatGate {`
- `packages/axioma_plugins/lib/src/manifest/manifest_loader.dart`:
  - `final class ManifestLoader {`
- `packages/axioma_plugins/lib/src/permissions/enforcement.dart`:
  - `enum PluginCapability {`
  - `final class PermissionEnforcement {`
- `packages/axioma_plugins/lib/src/registry/compiled_registry.dart`:
  - `final class CompiledPlugin {`
  - `final class CompiledRegistry {`
- `packages/axioma_plugins/lib/src/registry/plugin_registry.dart`:
  - `enum PluginStatus {`
  - `final class RegisteredPlugin {`
  - `final class PluginRegistry {`
- `packages/axioma_receipt/lib/src/dispatcher.dart`:
  - `sealed class PrintOutcome {`
  - `final class PrintAccepted extends PrintOutcome {`
  - `final class PrintConfirmed extends PrintOutcome {`
  - `final class PrintNoEffect extends PrintOutcome {`
  - `final class PrintUncertain extends PrintOutcome {`
  - `abstract class ReceiptPrinterDriver {`
  - `final class ReceiptSchemaModule extends SchemaModule {`
  - `final class PrintDispatcher {`
- `packages/axioma_receipt/lib/src/receipt.dart`:
  - `enum ReceiptCharset {`
  - `final class ReceiptPrinterProfile {`
  - `final class ReceiptRow {`
  - `final class PrintableReceipt {`
  - `final class EscPosRenderer {`
- `packages/axioma_regcontent/lib/src/application/content_pack_service.dart`:
  - `final class ContentPackParser {`
  - `abstract interface class VerifiedPack {`
  - `abstract interface class ContentPackService {`
- `packages/axioma_regcontent/lib/src/application/regulatory_client.dart`:
  - `final class RegulatoryClient implements ContentPackService {`
  - `final class ContentManifestScope {`
  - `final class ContentStaleness {`
  - `final class _Verified implements VerifiedPack {`
  - `final class _PackId implements UlidGenerator {`
  - `final class _DryRollback implements Exception {`
- `packages/axioma_regcontent/lib/src/application/subscriptions.dart`:
  - `final class RegulatorySubscriptions {`
- `packages/axioma_regcontent/lib/src/format/bounded_zip.dart`:
  - `final class BoundedZipReader implements ArchiveReader {`
  - `final class _LimitedOutput extends zip.OutputMemoryStream {`
- `packages/axioma_regcontent/lib/src/format/content_pack.dart`:
  - `final class ArchiveEntry {`
  - `abstract interface class ArchiveReader {`
  - `final class ParserLimits {`
  - `final class ParsedPack {`
- `packages/axioma_regcontent/lib/src/format/manifest.dart`:
  - `final class ContentManifest {`
- `packages/axioma_regcontent/lib/src/format/rule_change.dart`:
  - `final class RuleChange {`
- `packages/axioma_regcontent/lib/src/registry/regc_schema.dart`:
  - `final class RegcSchemaModule extends SchemaModule {`
- `packages/axioma_regcontent/lib/src/validate/payload_validator.dart`:
  - `final class PayloadValidator {`
- `packages/axioma_regcontent/lib/src/verify/tuf.dart`:
  - `final class TufCandidate {`
  - `final class TufVerifier {`
  - `final class _Metadata {`
- `packages/axioma_router/lib/src/intent_router.dart`:
  - `final class NavigationIntent {`
  - `final class IntentRoute {`
  - `sealed class NavigationResolution {`
  - `final class NavigationAllowed extends NavigationResolution {`
  - `final class NavigationDenied extends NavigationResolution {`
  - `final class IntentRouterRegistry extends RouterRegistry {`
- `packages/axioma_sync/lib/src/engine.dart`:
  - `final class SyncPeer {`
  - `abstract class SyncStrategy {`
  - `abstract class ConflictResolver {`
  - `final class SyncDrainReport {`
  - `final class SyncHealth {`
  - `final class SyncEngine {`
  - `final class _PeerDenied implements Exception {`
- `packages/axioma_sync/lib/src/http_transport.dart`:
  - `final class HttpSyncTransport extends SyncTransport {`
- `packages/axioma_sync/lib/src/protocol.dart`:
  - `final class SyncEnvelope {`
  - `final class SyncProtocolRejected implements Exception {`
  - `sealed class SyncItemAck {`
  - `final class Accepted extends SyncItemAck {`
  - `final class AcceptedParked extends SyncItemAck {`
  - `final class Rejected extends SyncItemAck {`
  - `final class SyncAck {`
  - `abstract class SyncTransport {`
- `packages/axioma_sync/lib/src/schema.dart`:
  - `final class SyncSchemaModule extends SchemaModule {`
- `packages/axioma_tax/bin/bench_resolver.dart`:
  - `final class _Clock implements Clock {`
  - `final class _Corpus implements TaxRuleReadPort {`
- `packages/axioma_tax/lib/src/application/payer_state.dart`:
  - `final class PayerMetricDelta {`
  - `final class PayerPosting {`
  - `final class PayerMetricState {`
  - `final class PayerState {`
  - `abstract interface class PayerStateProjector {`
- `packages/axioma_tax/lib/src/application/ruleset_cache.dart`:
  - `final class CacheKey {`
  - `final class TaxParameter {`
  - `final class CandidateSet {`
  - `abstract interface class RulesetCache {`
  - `final class LruRulesetCache implements RulesetCache {`
- `packages/axioma_tax/lib/src/application/tax_rule_resolver.dart`:
  - `abstract interface class TaxRuleReadPort {`
  - `final class RulesetBuildError implements Exception {`
  - `final class TaxResolveTieError implements Exception {`
  - `final class TaxRuleResolver {`
- `packages/axioma_tax/lib/src/dev_seed/loader.dart`:
  - `enum IllustrativeProfile {`
- `packages/axioma_tax/lib/src/domain/calculate.dart`:
  - `sealed class TaxCalculationException implements Exception {`
  - `final class StaleAccumulatorError extends TaxCalculationException {`
  - `final class MissingAccumulatorError extends TaxCalculationException {`
  - `final class TaxWarning {`
  - `final class TaxResult {`
- `packages/axioma_tax/lib/src/domain/facts.dart`:
  - `final class FactDates {`
  - `final class IncomeShare {`
  - `final class AccumulatorFact {`
  - `final class LineFacts {`
  - `final class TaxFacts {`
  - `typedef ResolveContext = TaxFacts;`
- `packages/axioma_tax/lib/src/domain/model/activity_set.dart`:
  - `final class IndustryCode {`
  - `final class ActivitySetItem {`
  - `final class ActivitySet {`
- `packages/axioma_tax/lib/src/domain/model/applicability.dart`:
  - `final class MissingTaxFact implements Exception {`
  - `final class ApplicabilityMatch {`
  - `final class ShareOfIncomeCond {`
  - `final class FirstRegisteredCond {`
  - `final class RegisteredInCond {`
  - `final class ThresholdCond {`
  - `final class Applicability {`
- `packages/axioma_tax/lib/src/domain/model/formula.dart`:
  - `sealed class FormulaStep {`
  - `typedef Formula = List<FormulaStep>;`
  - `final class PercentOfBase extends FormulaStep {`
  - `final class FixedPerUnit extends FormulaStep {`
  - `final class BracketApply extends FormulaStep {`
  - `final class SubtractDeduction extends FormulaStep {`
  - `final class MinCap extends FormulaStep {`
  - `final class MaxCap extends FormulaStep {`
  - `final class MultiplyParam extends FormulaStep {`
  - `final class CompoundOnPrevious extends FormulaStep {`
- `packages/axioma_tax/lib/src/domain/model/jurisdiction.dart`:
  - `final class Jurisdiction {`
  - `final class JurisdictionIndex {`
- `packages/axioma_tax/lib/src/domain/model/rate_schedule.dart`:
  - `final class Bracket {`
  - `sealed class RateSchedule {`
  - `final class MarginalSchedule extends RateSchedule {`
  - `final class SwitchSchedule extends RateSchedule {`
  - `final class SplitBaseSchedule extends RateSchedule {`
- `packages/axioma_tax/lib/src/domain/model/ruleset.dart`:
  - `final class TaxRuleset {`
- `packages/axioma_tax/lib/src/domain/model/tax_rule.dart`:
  - `enum RuleKind {`
  - `enum DateBasis {`
  - `final class TaxRule {`
- `packages/axioma_tax/lib/src/domain/rounding.dart`:
  - `enum RoundingUnit {`
  - `enum TaxRoundingMode {`
  - `enum RoundingScope {`
  - `final class Rounding {`
- `packages/axioma_tax/lib/src/domain/schedule_eval.dart`:
  - `final class ScheduleDomainError extends Error {`
- `packages/axioma_tax/lib/src/domain/tax_emission.dart`:
  - `final class TaxEmission {`
- `packages/axioma_tax/lib/src/domain/trace.dart`:
  - `final class TraceStep {`
  - `final class EvaluationTrace {`
- `packages/axioma_tax/lib/src/infrastructure/repositories/content_decoder.dart`:
  - `final class TaxContentError extends FormatException {`
- `packages/axioma_tax/lib/src/infrastructure/repositories/payer_state_repository.dart`:
  - `final class PayerStateRepository implements PayerStateProjector {`
  - `final class _PositionedSource implements ProjectionSource {`
- `packages/axioma_tax/lib/src/infrastructure/repositories/tax_calculation_repository.dart`:
  - `final class PersistedTaxCalculation {`
  - `final class TaxCalculationRepository {`
- `packages/axioma_tax/lib/src/infrastructure/repositories/tax_rule_read_repository.dart`:
  - `final class TaxRuleReadRepository implements TaxRuleReadPort {`
- `packages/axioma_tax/lib/src/infrastructure/repositories/temporal_records.dart`:
  - `final class TaxTemporalRecord implements TemporalRow {`
  - `final class TaxTemporalCodec implements TemporalCodec<TaxTemporalRecord> {`
  - `final class TaxTemporalRepositories {`
- `packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`:
  - `final class RefTaxSchemaModule extends SchemaModule {`
- `packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`:
  - `final class TaxSchemaModule extends SchemaModule {`
- `packages/axioma_ui/lib/axf/action_dispatcher.dart`:
  - `final class UiActionDispatcher {`
- `packages/axioma_ui/lib/axf/blocks.dart`:
  - `enum AxfBlockKind {`
  - `final class AxfBlock {`
  - `sealed class AxfBlockData {`
  - `final class AxfSignalData extends AxfBlockData {`
  - `final class AxfGuidanceData extends AxfBlockData {`
  - `final class AxfAsyncData extends AxfBlockData {`
  - `final class AxfNarrativeData extends AxfBlockData {`
  - `final class AxfSeriesData extends AxfBlockData {`
- `packages/axioma_ui/lib/axf/compiler.dart`:
  - `class AxfCompiler {`
  - `class _Rule {`
  - `final class AxfFooter {`
  - `class CompiledAxf {`
- `packages/axioma_ui/lib/axf/view.dart`:
  - `typedef AxfLabelResolver = String Function(Object? label, String nodeId);`
  - `final class AxfFormView extends StatelessWidget {`
  - `final class _NumberAccessor extends ControlValueAccessor<dynamic, String> {`
- `packages/axioma_ui/lib/catalog/adapters/chart_fl.dart`:
  - `final class FlChartAdapter implements AxChartAdapter {`
- `packages/axioma_ui/lib/catalog/adapters/export_csv.dart`:
  - `final class CsvPrintAdapter implements AxExportAdapter {`
- `packages/axioma_ui/lib/catalog/adapters/grid_trina.dart`:
  - `final class TrinaGridAdapter implements AxGridAdapter {`
  - `final class _Table extends StatelessWidget {`
- `packages/axioma_ui/lib/catalog/data_catalog.dart`:
  - `final class CatalogColumn {`
  - `final class CatalogTable {`
  - `final class CatalogPoint {`
  - `abstract interface class AxGridAdapter {`
  - `abstract interface class AxChartAdapter {`
  - `abstract interface class AxExportAdapter {`
  - `final class SemanticCatalogClient {`
- `packages/axioma_ui/lib/shell/shell_view.dart`:
  - `final class ShellLabels {`
  - `final class AxiomaShell extends StatelessWidget {`
- `packages/axioma_ui/lib/slots/composition.dart`:
  - `enum SlotRegistryKind {`
  - `enum ContributionTarget {`
  - `enum ShellPersona {`
  - `final class SlotDefinition {`
  - `final class SlotContribution {`
  - `final class ComposedLayout {`
  - `final class HostUiRegistry extends UiRegistry {`
- `packages/axioma_ui/lib/theme/generated/ax_tokens.dart`:
  - `enum AxMode { light, dark, highContrast }`
  - `enum AxDensity { comfortable, compact, dense, touch }`
  - `class AxTokens extends ThemeExtension<AxTokens> {`
- `packages/axioma_ui/tool/token_compiler.dart`:
  - `class TokenCompiler {`
  - `enum AxMode { light, dark, highContrast }`
  - `enum AxDensity { comfortable, compact, dense, touch }`
  - `class AxTokens extends ThemeExtension<AxTokens> {`
- `packages/axioma_utils/lib/src/expr/axf.dart`:
  - `final class AttrBag {`
  - `final class PredicateOutcome {`
  - `typedef CompiledPredicate = PredicateOutcome Function(AttrBag bag);`
  - `sealed class AxfExpr {`
  - `final class Attr extends AxfExpr {`
  - `final class Lit extends AxfExpr {`
  - `final class Binary extends AxfExpr {`
  - `final class Not extends AxfExpr {`
  - `final class Ternary extends AxfExpr {`
- `packages/axioma_utils/lib/src/expr/ui_expression.dart`:
  - `final class AxfUiExpression {`
  - `final class _UiEvaluator extends ExpressionEvaluator {`
- `packages/axioma_utils/lib/src/ids/testing.dart`:
  - `final class FixedUlidGenerator implements UlidGenerator {`
- `packages/axioma_utils/lib/src/ids/ulid_generator.dart`:
  - `abstract interface class UlidGenerator {`
  - `final class UuidV7UlidGenerator implements UlidGenerator {`
- `packages/axioma_utils/lib/src/json/canonical_json.dart`:
  - `abstract final class CanonicalJson {`
  - `final class CanonicalJsonError extends Error {`
- `packages/axioma_utils/lib/src/logging/axioma_logger.dart`:
  - `final class AxiomaLogger {`
- `packages/axioma_utils/lib/src/obs/observability.dart`:
  - `final class NoopObservabilitySink extends ObservabilitySink {`
  - `final class Observability {`
  - `final class ObservabilitySpan {`
- `packages/axioma_utils/lib/src/time/clock.dart`:
  - `abstract interface class Clock {`
  - `final class SystemClock implements Clock {`
- `packages/axioma_utils/lib/src/time/testing.dart`:
  - `final class FixedClock implements Clock {`
- `tool/productionization/check.dart`:
  - `final class EvidenceFiles {`
- `tools/axioma_fixture_dep/lib/src/annotations.dart`:
  - `class Temporal {`
- `tools/axioma_lints/lib/main.dart`:
  - `class _AxiomaPlugin extends Plugin {`
- `tools/axioma_lints/lib/src/api_inventory.dart`:
  - `final class ApiInventory {`
- `tools/axioma_lints/lib/src/contracts_isolated.dart`:
  - `class AxiomaContractsIsolated extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/dep_matrix.dart`:
  - `class AxiomaDepMatrix extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/no_autoincrement.dart`:
  - `class AxiomaNoAutoincrement extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/no_double_money.dart`:
  - `class AxiomaNoDoubleMoney extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/no_dynamic_public.dart`:
  - `class AxiomaNoDynamicPublic extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/no_flutter_in_domain.dart`:
  - `class AxiomaNoFlutterInDomain extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/no_raw_sql.dart`:
  - `class AxiomaNoRawSql extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/no_src_import.dart`:
  - `class AxiomaNoSrcImport extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/no_tax_literals.dart`:
  - `class AxiomaNoTaxLiterals extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/axioma_lints/lib/src/no_temporal_update.dart`:
  - `class AxiomaNoTemporalUpdate extends AnalysisRule {`
  - `class _Visitor extends SimpleAstVisitor<void> {`
- `tools/dep_graph_check/lib/ci_contracts.dart`:
  - `final class _SuiteTags extends RecursiveAstVisitor<void> {`
  - `final class _TagLiterals extends RecursiveAstVisitor<void> {`
- `tools/dep_graph_check/lib/ci_selection.dart`:
  - `typedef CiPackage = ({String path, Set<String> dependencies});`
- `tools/dep_graph_check/lib/dep_graph_check.dart`:
  - `class Violation {`
- `tools/perf/lib/fixture.dart`:
  - `class PerfFixture {`
- `tools/perf/lib/src/database.dart`:
  - `class PerfDb extends GeneratedDatabase {`
  - SQL Tables: ['fin_journal_entry', 'fin_journal_line', 'perf_meta', 'ref_account', 'ref_account_group', 'ref_branch', 'ref_org', 'rpt_rollup_state', 'rpt_turnover_daily']
- `tools/perf/lib/src/generator.dart`:
  - `class GenConfig {`

## SQL / Schema Snapshot Files in ERP-SDK
### `packages/axioma_authz/policies/generated.sql`
```sql
DROP POLICY IF EXISTS bootstrap_scope_all ON "public"."doc_document";
DROP POLICY IF EXISTS tenant_scope ON "public"."doc_document";
ALTER TABLE "public"."doc_document" ENABLE ROW LEVEL SECURITY;
ALTER TABLE "public"."doc_document" FORCE ROW LEVEL SECURITY;
CREATE POLICY axg_tenant ON "public"."doc_document" AS RESTRICTIVE FOR ALL TO "axioma_app" USING (org_id = current_setting('axioma.org_id', true)) WITH CHECK (org_id = current_setting('axioma.org_id', true));
CREATE POLICY axg_scope_select ON "public"."doc_document" AS PERMISSIVE FOR SELECT TO "axioma_app" USING (FALSE);
CREATE POLICY axg_scope_insert ON "public"."doc_document" AS PERMISSIVE FOR INSERT TO "axioma_app" WITH CHECK (FALSE);
CREATE POLICY axg_scope_update ON "public"."doc_document" AS PERMISSIVE FOR UPDATE TO "axioma_app" USING (FALSE) WITH CHECK (FALSE);
CREATE POLICY axg_scope_delete ON "public"."doc_document" AS PERMISSIVE FOR DELETE TO "axioma_app" USING (FALSE);
DROP POLICY IF EXISTS bootstrap_scope_all ON "public"."fin_entry";
DROP POLICY IF EXISTS tenant_scope ON "public"."fin_entry";
ALTER TABLE "public"."fin_entry" ENABLE ROW LEVEL SECURITY;
ALTER TABLE "public"."fin_entry" FORCE ROW LEVEL SECURITY;
CREATE POLICY axg_tenant ON "public"."fin_entry" AS RESTRICTIVE FOR ALL TO "axioma_app" USING (org_id = current_setting('axioma.org_id', true)) WITH CHECK (org_id = current_setting('axioma.org_id', true));
CREATE POLICY axg_scope_select ON "public"."fin_entry" AS PERMISSIVE FOR SELECT TO "axioma_app" USING (FALSE);
CREATE POLICY axg_scope_insert ON "public"."fin_entry" AS PERMISSIVE FOR INSERT TO "axioma_app" WITH CHECK (FALSE);
CREATE POLICY axg_scope_update ON "public"."fin_entry" AS PERMISSIVE FOR UPDATE TO "axioma_app" USING (FALSE) WITH CHECK (FALSE);
CREATE POLICY axg_scope_delete ON "public"."fin_entry" AS PERMISSIVE FOR DELETE TO "axioma_app" USING (FALSE);
DROP POLICY IF EXISTS bootstrap_scope_all ON "public"."party_party";
DROP POLICY IF EXISTS tenant_scope ON "public"."party_party";
ALTER TABLE "public"."party_party" ENABLE ROW LEVEL SECURITY;
ALTER TABLE "public"."party_party" FORCE ROW LEVEL SECURITY;
CREATE POLICY axg_tenant ON "public"."party_party" AS RESTRICTIVE FOR ALL TO "axioma_app" USING (org_id = current_setting('axioma.org_id', true)) WITH CHECK (org_id = current_setting('axioma.org_id', true));
CREATE POLICY axg_scope_select ON "public"."party_party" AS PERMISSIVE FOR SELECT TO "axioma_app" USING (FALSE);
CREATE POLICY axg_scope_insert ON "public"."party_party" AS PERMISSIVE FOR INSERT TO "axioma_app" WITH CHECK (FALSE);
CREATE POLICY axg_scope_update ON "public"."party_party" AS PERMISSIVE FOR UPDATE TO "axioma_app" USING (FALSE) WITH CHECK (FALSE);
CREATE POLICY axg_scope_delete ON "public"."party_party" AS PERMISSIVE FOR DELETE TO "axioma_app" USING (FALSE);

```


---

## 3. Живая Rust-архитектура `packages/agenthub` (базис для Rust-контура в AiFina)

# AgentHub Live Rust Architecture

## Directory Tree
```text
agenthub/
  .gitignore
  ARCHITECTURE.md
  Cargo.lock
  Cargo.toml
  README.md
  docker-compose.yml
  rust-toolchain.toml
  .github/
    workflows/
      ci.yml
  assets/
    admin/
      app.js
      index.html
  config/
    agenthub.docker.toml
    agenthub.example.toml
    schemas/
      manifest.v1.schema.json
      request_manifest.v1.schema.json
      smeta_audit_result.v1.schema.json
    seed_presets/
      code-architect.toml
      ks2-contract-matcher.toml
      smeta-auditor-421pr.toml
    skills/
      minstroy-421pr-rules/
        SKILL.md
  crates/
    agenthub-auth/
      Cargo.toml
      src/
        codex_device.rs
        codex_loopback.rs
        lib.rs
        manager.rs
        osc_filter.rs
        pty_flow.rs
        secrets.rs
      tests/
        auth_security_tests.rs
    agenthub-core/
      Cargo.toml
      src/
        config.rs
        eligibility.rs
        errors.rs
        ids.rs
        lib.rs
        models.rs
        pamws.rs
        preset_compiler.rs
        test_support.rs
        validation.rs
        eligibility/
        pamws/
        preset_compiler/
      tests/
        config_smoke.rs
    agenthub-db/
      Cargo.toml
      src/
        accounts.rs
        auth_sessions.rs
        clients.rs
        error.rs
        jobs.rs
        lease.rs
        lib.rs
        outbox.rs
        presets.rs
        quotas.rs
        retention.rs
        uploaded_files.rs
        ws_tickets.rs
      tests/
        postgres_integration.rs
    agenthub-ingest/
      Cargo.toml
      src/
        gge_xml.rs
        lib.rs
        limits.rs
        magic.rs
        pdf_sidecar.rs
        smeta_guardrail.rs
        smeta_validator.rs
        worker.rs
        xlsx_normalizer.rs
        xlsx_normalizer/
      tests/
        calamine_api_smoke.rs
        ingest/
    agenthub-runners/
      Cargo.toml
      src/
        agy.rs
        claude.rs
        codex.rs
        gemini.rs
        grok.rs
        http_context.rs
        journal.rs
        lib.rs
        orchestrator.rs
        pool_tier.rs
        prober.rs
        process.rs
        repair.rs
        rpc.rs
        types.rs
        warm_registry.rs
      tests/
        cli_contracts.rs
        embacle_api_smoke.rs
        routing_scenarios.rs
        support/
    agenthub-sandbox/
      Cargo.toml
      src/
        bwrap_cmd.rs
        cgroup.rs
        lib.rs
        preflight.rs
        process_group.rs
        workspace.rs
        bin/
      tests/
        sandbox_linux_tests.rs
    agenthub-server/
      Cargo.toml
      src/
        auth_mw.rs
        cli_admin.rs
        error.rs
        execution.rs
        lib.rs
        lifecycle.rs
        main.rs
        storage.rs
        webhook_worker.rs
        routes/
      tests/
        ingest_worker.rs
        phase6.rs
        support/
  deploy/
    .env.example
    Dockerfile
    agenthub.service
    apparmor-bwrap-setup.sh
    docker-compose.yml
    nginx.compose.conf
    nginx.conf
    docling-ocr/
      Dockerfile
      app.py
  migrations/
    0001_init_accounts_and_leases.sql
    0002_presets_jobs_clients_outbox.sql
    0003_webhook_signing_secrets.sql
    0004_execution_queue_observability.sql
    0005_add_grok_provider.sql
  plan/
    00-MASTER-PLAN.md
    09-EXECUTION-ROSTER-AND-GOAL-PROMPT.md
    README.md
    examples/
      Cargo.workspace.toml
      config/
        agenthub.example.toml
        seed_presets/
      deploy/
        Dockerfile
        agenthub.service
        apparmor-bwrap-setup.sh
        docker-compose.yml
        nginx.compose.conf
        nginx.conf
        docling-ocr/
      fixtures/
        agy_print_timeout.json
        agy_rate_limit_stderr.txt
        agy_stream_json.ndjson
        agy_success.json
        claude_print_permission_denial.json
        codex_app_server_rpc.jsonl
        codex_exec_success.jsonl
        codex_exec_turn_failed.jsonl
      migrations/
        0001_init_accounts_and_leases.sql
        0002_presets_jobs_clients_outbox.sql
      mock_cli/
        mock_cli_harness.sh
      rust/
        bwrap_profiles.rs
        embacle_integration.rs
        pamws_scheduler.rs
        smeta_validator.rs
      schemas/
        manifest.v1.schema.json
        request_manifest.v1.schema.json
        smeta_audit_result.v1.schema.json
    phases/
      phase-00-workspace-scaffold.md
      phase-01-core-domain.md
      phase-02-postgres-leases.md
      phase-03-sandbox-and-auth.md
      phase-04-runners-and-embacle.md
      phase-05-ingest-and-smeta.md
      phase-06-server-api-deploy.md
    specs/
      01-workspace-and-core.md
      02-database-and-leases.md
      03-sandbox-and-preflight.md
      04-auth-oauth-and-pty.md
      05-runners-and-embacle.md
      06-ingest-and-smeta-guardrail.md
      07-api-webhooks-and-deploy.md
      08-testing-and-verification.md
  scripts/
    prepare-cli-bundles.sh
```

## `Cargo.toml`
```
[workspace]
resolver = "2"
members = [
    "crates/agenthub-core",
    "crates/agenthub-db",
    "crates/agenthub-sandbox",
    "crates/agenthub-runners",
    "crates/agenthub-auth",
    "crates/agenthub-ingest",
    "crates/agenthub-server",
]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.99.1"
license = "Apache-2.0"

[workspace.lints.rust]
unsafe_code = "warn"

[workspace.lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
dbg_macro = "deny"
todo = "warn"

# Каждый крейт в crates/agenthub-*/Cargo.toml ОБЯЗАН наследовать:
#   version.workspace = true
#   edition.workspace = true
#   rust-version.workspace = true
#   license.workspace = true
#   [lints]
#   workspace = true

[workspace.dependencies]
# Внутренние крейты workspace
agenthub-core    = { path = "crates/agenthub-core" }
agenthub-db      = { path = "crates/agenthub-db" }
agenthub-sandbox = { path = "crates/agenthub-sandbox" }
agenthub-runners = { path = "crates/agenthub-runners" }
agenthub-auth    = { path = "crates/agenthub-auth" }
agenthub-ingest  = { path = "crates/agenthub-ingest" }

# Верифицированное ядро LLM-абстракций, декораторов и HTTP-фолбэков (точная версия =0.48.1!)
embacle = { version = "=0.48.1", default-features = false, features = ["http-api"] }

# Асинхронный рантайм, веб-сервер, стриминг и работа с процессами / PTY
tokio        = { version = "1.43", features = ["full"] }
tokio-stream = "0.1"
tokio-util   = { version = "0.7", features = ["rt"] }
axum         = { version = "0.8", features = ["multipart", "ws", "macros"] }
tower        = "0.5"
tower-http   = { version = "0.6", features = ["cors", "trace", "limit", "request-id"] }
portable-pty = "0.9"
nix          = { version = "0.29", features = ["process", "signal", "fs"] }
async-trait  = "0.1"
futures      = "0.3"
dashmap      = "6.1"

# Хранилище PostgreSQL 17, сериализация, десятичная арифметика и криптография
sqlx         = { version = "0.8", features = ["runtime-tokio-rustls", "postgres", "uuid", "chrono", "json", "migrate", "rust_decimal"] }
serde        = { version = "1.0", features = ["derive"] }
serde_json   = "1.0"
toml         = "0.8"
jsonschema   = { version = "0.29", default-features = false }
rust_decimal = { version = "1.36", features = ["serde-with-str", "maths"] }
uuid         = { version = "1.12", features = ["v4", "serde"] }
chrono       = { version = "0.4", features = ["serde"] }
sha2         = "0.10"
hmac         = "0.12"
hex          = "0.4"
subtle       = "2.6"
rand         = "0.8"
url          = "2.5"

# Нативный парсинг таблиц Excel (.xlsx/.xls/.xlsb), ZIP pre-scan и XML-схем Минстроя (.xml/.gge)
# calamine =0.26.1 зафиксирован под верифицированный API (worksheet_merge_cells / load_merged_regions / merged_regions_by_sheet)
calamine  = "=0.26.1"
zip       = { version = "2.2", default-features = false, features = ["deflate"] }
quick-xml = { version = "0.37", features = ["serialize"] }

# HTTP-клиент (для docling-ocr, loopback relay и webhook outbox), логи и ошибки
reqwest            = { version = "0.12", default-features = false, features = ["json", "rustls-tls", "multipart"] }
tracing            = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
thiserror          = "2.0"
clap               = { version = "4.5", features = ["derive"] }

```

## `README.md`
```
# AgentHub

**AgentHub** — высокоизолированный мультипровайдерный шлюз и оркестратор агентных CLI-задач на Rust + PostgreSQL 17.
Сервер запускает официальные CLI-агенты (**Grok**, **Codex**, **Antigravity / agy**, **Claude**, **Gemini**) и HTTP fallback-модели внутри изолированных `bubblewrap`-песочниц (`bwrap`), маршрутизирует запросы по квотным окнам (5h/7d PAMWS) с fencing-арендами профилей и предоставляет OpenAI-совместимый API, анализ документов (`xlsx`/`xls`/`xlsb`/`gge`/`xml`/`pdf`), MCP-сервер, вебхуки и автоматическую очистку артефактов.

---

## Возможности

- **Мультипровайдерный CLI-пул и HTTP-резерв**:
  - `grok` (Grok Build CLI, `-p ... --output-format json`, Device Code OAuth)
  - `codex` (Codex CLI `exec` и warm `app-server`, Device Code + Loopback Relay OAuth)
  - `agy` (Antigravity CLI `-p ... --output-format json` и warm `stream-json`, PTY Code-Paste OAuth)
  - `claude` (Claude Code CLI)
  - `gemini` (Gemini CLI, PTY Code-Paste OAuth)
  - `openai_compatible` (платные HTTP fallback-маршруты с явной таблицей цен `[http_pricing]`)
- **Декларативная конфигурация через TOML**:
  - Клиенты API (`[[api_clients]]`) и аккаунты провайдеров (`[[accounts]]`) описываются прямо в конфиге и идемпотентно синхронизируются при старте сервера (`status`, `profile_dir` и `auth_generation` существующих аккаунтов сохраняются).
- **Прозрачная headless-авторизация через CLI (`agenthub-server auth login`)**:
  - Работает без веб-интерфейса (локально или через `docker compose exec -it ...`), учитывая особенности каждого провайдера (`device_code`, `loopback_relay`, `pty_code_paste`), выдаёт ссылку и при необходимости принимает код или callback URL из терминала.
- **Изоляция и безопасность**:
  - Отдельный `IngestWorker` без сети (`--unshare-net`) для разбора загружаемых файлов, Excel/XML-ограничений и создания immutable snapshot.
  - Профили `DocRead` (строго RO `/workspace`, без `/scratch`) и `WorkspaceCompute` (квотированный `/scratch` tmpfs, `/workspace` RO).
  - Наличие песочницы проверяется при старте (`StartupPreflight`) и отражается в `/readyz`.
- **Автоматическая очистка мусора (Post-Job GC & Retention)**:
  - По умолчанию (`cleanup_after_job_completion = true`) сразу после завершения задачи удаляются `uploads/<job_id>` и `snapshots/<job_id>`, при этом результат остаётся доступным через `GET /v1/jobs/{id}/result` до истечения `results_ttl_hours`.
  - Фоновый воркер и ручной endpoint `POST /admin/api/maintenance/cleanup` очищают просроченные `/v1/files`, осиротевшие каталоги `runtime/`, старые результаты, доставленные вебхуки и метаданные задач.

---

## Архитектура workspace

| Крейт / Каталог | Назначение |
| --- | --- |
| `crates/agenthub-core` | Доменные модели, `PresetCompiler`, `EligibilityMatrix`, планировщик квот `pamws`, конфиги |
| `crates/agenthub-db` | PostgreSQL 17 миграции (`migrations/`), `account_leases` с fencing generation, `jobs`, `outbox`, `retention` |
| `crates/agenthub-sandbox` | Сборщик argv `bwrap`, `StartupPreflight`, cgroup v2 / process-group управление |
| `crates/agenthub-runners` | Адаптеры провайдеров (`agy`, `codex`, `grok`, `claude`, `gemini`), `WarmWorkerRegistry`, repair-цикл и `Orchestrator` |
| `crates/agenthub-auth` | Headless OAuth-менеджер (`device_code`, `loopback_relay`, `pty_code_paste`), OSC-фильтр, `secret_ref` |
| `crates/agenthub-ingest` | Детерминированный парсер `.xlsx`/`.xls`/`.xlsb`/`.gge`/`.xml`/PDF + `SmetaValidator` |
| `crates/agenthub-server` | Axum HTTP-сервер, маршруты `/v1/*`, `/mcp`, `/admin/*`, `cli_admin` и `lifecycle` |
| `deploy/` | `Dockerfile`, production `docker-compose.yml` (Nginx + mTLS), `nginx.compose.conf`, `agenthub.service`, `docling-ocr` |

Подробное описание архитектуры находится в [ARCHITECTURE.md](ARCHITECTURE.md).

---

## Быстрый старт в Docker

### 1. Подготовка секретов и CLI-комплектов

```bash
cp deploy/.env.example .env
# При необходимости отредактируйте пароли и токены в .env
```

Соберите RO-комплекты локально установленных CLI (`agy`, `codex`, `grok`, `claude`, `gemini`) в `./cli-bundles`:

```bash
./scripts/prepare-cli-bundles.sh
```

> Если какие-то CLI ещё не установлены, можно временно отключить их (`enabled = false`) в `config/agenthub.docker.toml` или создать пустой каталог `./cli-bundles` — сервер всё равно запустится (готовые маршруты отобразятся в `/readyz`).

### 2. Настройка клиентов и аккаунтов в конфиге

Отредактируйте `config/agenthub.docker.toml` (или укажите свой файл через `AGENTHUB_CONFIG_FILE`):

```toml
[[api_clients]]
key_id = "local-dev"
secret_ref = "env:AGENTHUB_DEFAULT_CLIENT_SECRET"
label = "Local Developer Client"
max_concurrent_jobs = 8
max_cost_usd_per_job = "5.00"
allow_external_egress = true

[[accounts]]
email_label = "grok-main@example.com"
provider = "grok"
contract_tier = "personal_subscription"
owner_client_key_id = "local-dev"
quota_scope_id = "grok-main"

[[accounts]]
email_label = "codex-main@example.com"
provider = "codex"
contract_tier = "personal_subscription"
owner_client_key_id = "local-dev"
quota_scope_id = "codex-main"

[[accounts]]
email_label = "agy-main@example.com"
provider = "agy"
contract_tier = "personal_subscription"
owner_client_key_id = "local-dev"
quota_scope_id = "agy-main"
```

### 3. Запуск контейнеров

```bash
docker compose up -d --build
```

Проверка готовности:

```bash
curl -s http://127.0.0.1:8080/healthz
curl -s http://127.0.0.1:8080/readyz | jq
```

Для production-контура с Nginx + mTLS и изолированным `docling-ocr` используйте `deploy/docker-compose.yml` (см. комментарии внутри файла).

---

## Headless-авторизация провайдеров (без веб-интерфейса)

После запуска контейнера все объявленные в `[[accounts]]` аккаунты создаются в БД в изолированных каталогах `/var/lib/agenthub/profiles/<account_id>`.

Посмотреть список аккаунтов и рекомендованный flow для каждого провайдера:

```bash
docker compose exec -T agenthub-server \
  agenthub-server accounts list --config /etc/agenthub/agenthub.toml
```

Запустить вход под нужным аккаунтом:

```bash
docker compose exec -it agenthub-server \
  agenthub-server auth login --config /etc/agenthub/agenthub.toml --account grok-main@example.com
```

Как работает `auth login` для каждого провайдера:

| Провайдер | Flow по умолчанию | Механика |
| --- | --- | --- |
| `grok` | `device_code` | Запускает `grok login --device-auth` в `bwrap`, печатает URL (`https://accounts.x.ai/oauth2/device?...`) и user code, ждёт подтверждения в браузере, проверяет статус через `grok models` и переводит аккаунт в `ACTIVE`. |
| `codex` | `device_code` (опц. `--flow loopback_relay`) | При `device_code` печатает URL и код; при `loopback_relay` печатает OAuth URL и принимает от вас redirect URL (`http://localhost:1455/auth/callback?...`), безопасно проксируя его в песочницу. Проверяется через `codex login status`. |
| `agy`, `gemini` | `pty_code_paste` | Открывает PTY-сессию внутри `bwrap`, печатает OAuth URL, читает код авторизации из вашего терминала и отправляет в CLI. Проверяется через `/usage` / `/stats`. |

Проверить квоты аккаунта вручную:

```bash
docker compose exec -T agenthub-server \
  agenthub-server accounts probe --config /etc/agenthub/agenthub.toml --account codex-main@example.com
```

---

## Примеры работы с API

Заголовок клиентской аутентификации (для клиента `local-dev` из `config/agenthub.docker.toml`):

```bash
export API_TOKEN="sk-agenthub-local-dev.change-me-local-dev-secret"
export BASE_URL="http://127.0.0.1:8080"
```

### Проверка доступных моделей

```bash
curl -s "$BASE_URL/v1/models" \
  -H "Authorization: Bearer $API_TOKEN" | jq
```

### OpenAI-совместимый Chat Completions

```bash
curl -s "$BASE_URL/v1/chat/completions" \
  -H "Authorization: Bearer $API_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "model": "pool/auto",
    "messages": [
      {"role": "user", "content": "Кратко опиши статус задачи."}
    ],
    "agenthub": {
      "routing_hint": "grok",
      "reasoning_effort": "medium"
    }
  }' | jq
```

### OpenAI Responses API

```bash
curl -s "$BASE_URL/v1/responses" \
  -H "Authorization: Bearer $API_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "model": "pool/auto",
    "input": "Верни JSON {\"ok\": true}"
  }' | jq
```

### Загрузка и управление файлами (`/v1/files`)

```bash
# Загрузить файл
FILE_ID=$(curl -s "$BASE_URL/v1/files" \
  -H "Authorization: Bearer $API_TOKEN" \
  -F "purpose=user_data" \
  -F "file=@./README.md" | jq -r '.id')

# Список файлов
curl -s "$BASE_URL/v1/files" -H "Authorization: Bearer $API_TOKEN" | jq

# Удалить файл
curl -s -X DELETE "$BASE_URL/v1/files/$FILE_ID" -H "Authorization: Bearer $API_TOKEN" | jq
```

### Анализ документов (`/v1/documents/analyze`)

Поддерживает `execution_mode`: `sync`, `async`, `sse`.

```bash
# Асинхронный запуск с пресетом
JOB_ID=$(curl -s "$BASE_URL/v1/documents/analyze" \
  -H "Authorization: Bearer $API_TOKEN" \
  -F "execution_mode=async" \
  -F "preset=code-architect" \
  -F "instructions=Проверь файл и кратко перечисли ключевые разделы." \
  -F "files[]=@./README.md" | jq -r '.job_id')

# Статус и результат задачи
curl -s "$BASE_URL/v1/jobs/$JOB_ID" -H "Authorization: Bearer $API_TOKEN" | jq
curl -s "$BASE_URL/v1/jobs/$JOB_ID/result" -H "Authorization: Bearer $API_TOKEN" | jq

# Отмена задачи (если ещё выполняется)
curl -s -X POST "$BASE_URL/v1/jobs/$JOB_ID/cancel" -H "Authorization: Bearer $API_TOKEN" | jq
```

### Вебхуки (`/v1/webhooks`) и MCP (`/mcp`)

- `POST /v1/webhooks` (`{"url": "https://hooks.yourdomain.internal/agenthub"}`), `GET /v1/webhooks`, `DELETE /v1/webhooks/{id}` (внешние хосты по умолчанию запрещены и разрешаются через `webhooks.allowed_host_suffixes`).
- `POST /mcp` — JSON-RPC 2.0 (`initialize`, `ping`, `tools/list`, `tools/call` с инструментами `list_models`, `get_job`, `get_job_result`, `chat_completions`).

---

## Очистка мусора и Retention

В секции `[retention]` файла конфигурации управляются политики очистки:

```toml
[retention]
orphan_runtime_max_age_secs = 3600
uploads_ttl_hours = 24

...[TRUNCATED at 10000 chars, total size=15154]...

```

### `crates/agenthub-auth/Cargo.toml`
```toml
[package]
name = "agenthub-auth"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lints]
workspace = true

[dependencies]
agenthub-core.workspace = true
agenthub-db.workspace = true
agenthub-sandbox.workspace = true
tokio.workspace = true
portable-pty.workspace = true
dashmap.workspace = true
reqwest.workspace = true
url.workspace = true
nix.workspace = true
serde.workspace = true
serde_json.workspace = true
sha2.workspace = true
hmac.workspace = true
hex.workspace = true
subtle.workspace = true
uuid.workspace = true
chrono.workspace = true
thiserror.workspace = true
tracing.workspace = true
zeroize = "1"
sqlx.workspace = true
tempfile = "3"
toml.workspace = true
tokio-util.workspace = true
rustix = { version = "1", features = ["process"] }

[dev-dependencies]
tracing-subscriber.workspace = true

```
### `crates/agenthub-core/Cargo.toml`
```toml
[package]
name = "agenthub-core"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lints]
workspace = true

[dependencies]
serde.workspace = true
serde_json.workspace = true
toml.workspace = true
chrono.workspace = true
uuid.workspace = true
rust_decimal.workspace = true
sha2.workspace = true
hex.workspace = true
thiserror.workspace = true
jsonschema.workspace = true

```
### `crates/agenthub-db/Cargo.toml`
```toml
[package]
name = "agenthub-db"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lints]
workspace = true

[dependencies]
agenthub-core.workspace = true
sqlx.workspace = true
tokio.workspace = true
serde.workspace = true
serde_json.workspace = true
chrono.workspace = true
uuid.workspace = true
rust_decimal.workspace = true
sha2.workspace = true
hmac.workspace = true
hex.workspace = true
subtle.workspace = true
rand.workspace = true
thiserror.workspace = true
tracing.workspace = true

```
### `crates/agenthub-ingest/Cargo.toml`
```toml
[package]
name = "agenthub-ingest"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lints]
workspace = true

[dependencies]
agenthub-core.workspace = true
agenthub-sandbox.workspace = true
embacle.workspace = true
calamine.workspace = true
zip.workspace = true
quick-xml.workspace = true
jsonschema.workspace = true
rust_decimal.workspace = true
reqwest.workspace = true
serde.workspace = true
serde_json.workspace = true
sha2.workspace = true
hex.workspace = true
uuid.workspace = true
chrono.workspace = true
thiserror.workspace = true
tokio.workspace = true
tokio-util.workspace = true
encoding_rs = "0.8"
tempfile = "3"

```
### `crates/agenthub-runners/Cargo.toml`
```toml
[package]
name = "agenthub-runners"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lints]
workspace = true

[dependencies]
agenthub-core.workspace = true
agenthub-db.workspace = true
agenthub-sandbox.workspace = true
embacle.workspace = true
tokio.workspace = true
tokio-stream.workspace = true
tokio-util.workspace = true
async-trait.workspace = true
futures.workspace = true
dashmap.workspace = true
serde.workspace = true
serde_json.workspace = true
uuid.workspace = true
chrono.workspace = true
rust_decimal.workspace = true
thiserror.workspace = true
tracing.workspace = true
sqlx.workspace = true

[dev-dependencies]
agenthub-ingest.workspace = true
jsonschema.workspace = true
tempfile = "3"

```
### `crates/agenthub-sandbox/Cargo.toml`
```toml
[package]
name = "agenthub-sandbox"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lints]
workspace = true

[dependencies]
agenthub-core.workspace = true
tokio.workspace = true
nix.workspace = true
serde.workspace = true
serde_json.workspace = true
sha2.workspace = true
hex.workspace = true
uuid.workspace = true
chrono.workspace = true
thiserror.workspace = true
tracing.workspace = true
rustix = { version = "1", features = ["fs", "process"] }
tempfile = "3"
jsonschema.workspace = true
toml.workspace = true
async-trait.workspace = true

```
### `crates/agenthub-server/Cargo.toml`
```toml
[package]
name = "agenthub-server"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lints]
workspace = true

[dependencies]
agenthub-core.workspace = true
agenthub-db.workspace = true
agenthub-sandbox.workspace = true
agenthub-runners.workspace = true
agenthub-auth.workspace = true
agenthub-ingest.workspace = true
embacle.workspace = true
axum.workspace = true
tower.workspace = true
tower-http.workspace = true
tokio.workspace = true
tokio-stream.workspace = true
tokio-util.workspace = true
futures.workspace = true
reqwest.workspace = true
url.workspace = true
clap.workspace = true
serde.workspace = true
serde_json.workspace = true
toml.workspace = true
sha2.workspace = true
hmac.workspace = true
hex.workspace = true
subtle.workspace = true
uuid.workspace = true
chrono.workspace = true
rust_decimal.workspace = true
tracing.workspace = true
tracing-subscriber.workspace = true
thiserror.workspace = true

sqlx.workspace = true
async-trait.workspace = true
dashmap.workspace = true
rand.workspace = true
jsonschema.workspace = true
nix = { workspace = true, features = ["user"] }

tempfile = "3"

[dev-dependencies]
tokio-tungstenite = "0.29"
zip.workspace = true

```

## Public Rust Items
- `crates/agenthub-auth/src/codex_device.rs`:
  - `pub fn configure_file_store(dir: &Path) -> Result<(), AuthError> {`
  - `pub struct CredentialStamp(u64, u64, i64, i64);`
  - `pub fn before_login(path: &Path) -> Result<Option<CredentialStamp>, AuthError> {`
  - `pub fn verify_fresh_credentials(`
  - `pub fn authorization_url(text: &str) -> Option<Url> {`
  - `pub fn device_challenge(text: &str) -> Option<(Url, RedactedString)> {`
  - `pub fn authenticated_identity(output: &str, expected: &str) -> Result<bool, AuthError> {`
- `crates/agenthub-auth/src/codex_loopback.rs`:
  - `pub struct LoopbackLock {`
  - `pub struct ValidatedLoopbackParams {`
  - `pub fn validate_loopback_callback(`
  - `pub struct LoopbackChallenge {`
- `crates/agenthub-auth/src/lib.rs`:
  - `pub mod codex_device;`
  - `pub mod codex_loopback;`
  - `pub mod manager;`
  - `pub mod osc_filter;`
  - `pub mod pty_flow;`
  - `pub mod secrets;`
- `crates/agenthub-auth/src/manager.rs`:
  - `pub enum AuthFlowType {`
  - `pub struct AuthSessionView {`
  - `pub struct AuthManager {`
- `crates/agenthub-auth/src/osc_filter.rs`:
  - `pub struct OscSanitizer {`
- `crates/agenthub-auth/src/pty_flow.rs`:
  - `pub struct PtyFlow {`
  - `pub struct PtyWsBridgeHandle {`
- `crates/agenthub-auth/src/secrets.rs`:
  - `pub struct RedactedString(String);`
  - `pub fn resolve_secret_ref(secret_ref: &str) -> Result<RedactedString, AuthError> {`
  - `pub fn parse_bearer_token(header: &str) -> Result<(&str, &str), AuthError> {`
  - `pub fn verify_client_secret(`
- `crates/agenthub-core/src/config.rs`:
  - `pub struct AgentHubConfig {`
  - `pub struct ServerConfig {`
  - `pub struct DatabaseConfig {`
  - `pub struct StorageConfig {`
  - `pub struct SandboxConfig {`
  - `pub enum CgroupMode {`
  - `pub struct CliBundleConfig {`
  - `pub struct LeaseConfig {`
  - `pub struct TimeoutConfig {`
  - `pub struct IngestLimits {`
  - `pub struct DoclingOcrConfig {`
  - `pub struct WebhookConfig {`
  - `pub struct RetentionConfig {`
  - `pub struct DeclarativeClientConfig {`
  - `pub struct DeclarativeAccountConfig {`
  - `pub struct HttpPricing {`
  - `pub struct HttpFallbackConfig {`
- `crates/agenthub-core/src/eligibility.rs`:
  - `pub enum PolicyDenyReason {`
  - `pub struct FailoverContext {`
  - `pub struct EligibilityMatrix;`
  - `pub fn evaluate_candidate(`
- `crates/agenthub-core/src/errors.rs`:
  - `pub enum TimeoutStage {`
  - `pub struct ValidationDiagnostic {`
  - `pub enum DomainError {`
- `crates/agenthub-core/src/lib.rs`:
  - `pub mod config;`
  - `pub mod eligibility;`
  - `pub mod errors;`
  - `pub mod ids;`
  - `pub mod models;`
  - `pub mod pamws;`
  - `pub mod preset_compiler;`
  - `pub mod validation;`
- `crates/agenthub-core/src/models.rs`:
  - `pub enum ProviderKind {`
  - `pub enum ContractTier {`
  - `pub enum ReasoningEffort {`
  - `pub enum SandboxPolicy {`
  - `pub enum AccountStatus {`
  - `pub enum JobStatus {`
  - `pub enum ExecutionMode {`
  - `pub struct AccountPolicy {`
  - `pub struct RoutingPolicy {`
  - `pub struct JobContext {`
  - `pub enum QuotaWindowState {`
  - `pub struct QuotaSnapshot {`
  - `pub struct AgentPreset {`
  - `pub struct MethodologyConfig {`
- `crates/agenthub-core/src/pamws.rs`:
  - `pub struct SchedulerConfig {`
  - `pub struct AccountCandidate {`
  - `pub struct QueuedJobMeta {`
  - `pub fn score_account(`
  - `pub fn rank_candidates(`
  - `pub fn fair_tenant_order(`
- `crates/agenthub-core/src/preset_compiler.rs`:
  - `pub struct TenantContext {`
  - `pub struct PerRequestOverrides {`
  - `pub struct CompiledPreset {`
  - `pub struct PresetCompiler;`
  - `pub fn is_slug(value: &str) -> bool {`
- `crates/agenthub-core/src/test_support.rs`:
  - `pub fn timestamp() -> DateTime<Utc> {`
  - `pub fn account(provider: ProviderKind) -> AccountPolicy {`
  - `pub fn routing_policy() -> RoutingPolicy {`
  - `pub fn job() -> JobContext {`
- `crates/agenthub-core/src/validation.rs`:
  - `pub trait ResponseValidator: Send + Sync {`
  - `pub fn validate_json_schema(schema: &Value) -> Result<(), DomainError> {`
- `crates/agenthub-db/src/auth_sessions.rs`:
  - `pub struct Challenge<'a> {`
- `crates/agenthub-db/src/clients.rs`:
  - `pub struct Client {`
- `crates/agenthub-db/src/error.rs`:
  - `pub enum DbError {`
- `crates/agenthub-db/src/jobs.rs`:
  - `pub enum CreateOutcome {`
  - `pub struct QueueEntry {`
  - `pub struct Attempt {`
  - `pub enum CancelOutcome {`
  - `pub struct JobRecord {`
- `crates/agenthub-db/src/lease.rs`:
  - `pub struct ProfileOwner {`
  - `pub struct LeaseFence {`
  - `pub struct ProfileLease {`
  - `pub struct AcquiredLease {`
  - `pub struct AcquireLeaseParams<'a> {`
  - `pub enum Maintenance {`
  - `pub enum FinalizeOutcome {`
  - `pub enum AttemptResult {`
  - `pub struct FinalizeParams<'a> {`
  - `pub enum WithoutCliLease<'a> {`
  - `pub enum TerminalNoAttempt<'a> {`
  - `pub struct ReclaimingLease {`
- `crates/agenthub-db/src/lib.rs`:
  - `pub mod accounts;`
  - `pub mod auth_sessions;`
  - `pub mod clients;`
  - `pub mod error;`
  - `pub mod jobs;`
  - `pub mod lease;`
  - `pub mod outbox;`
  - `pub mod presets;`
  - `pub mod quotas;`
  - `pub mod retention;`
  - `pub mod uploaded_files;`
  - `pub mod ws_tickets;`
- `crates/agenthub-db/src/outbox.rs`:
  - `pub struct Delivery {`
  - `pub enum DeliveryResult<'a> {`
- `crates/agenthub-db/src/quotas.rs`:
  - `pub struct Usage {`
  - `pub struct ProbeSnapshot<'a> {`
- `crates/agenthub-db/src/retention.rs`:
  - `pub struct ArtifactCleanup {`
- `crates/agenthub-db/src/uploaded_files.rs`:
  - `pub struct UploadedFile {`
- `crates/agenthub-ingest/src/gge_xml.rs`:
  - `pub struct GgeNode {`
  - `pub struct GgeDocument {`
  - `pub fn normalize_gge(bytes: &[u8], limits: &IngestLimits) -> Result<GgeDocument> {`
- `crates/agenthub-ingest/src/lib.rs`:
  - `pub mod gge_xml;`
  - `pub mod limits;`
  - `pub mod magic;`
  - `pub mod pdf_sidecar;`
  - `pub mod smeta_guardrail;`
  - `pub mod smeta_validator;`
  - `pub mod worker;`
  - `pub mod xlsx_normalizer;`
  - `pub enum IngestError {`
  - `pub type Result<T> = std::result::Result<T, IngestError>;`
- `crates/agenthub-ingest/src/limits.rs`:
  - `pub fn parse_json_schema(bytes: &[u8], limits: &IngestLimits) -> Result<Value> {`
- `crates/agenthub-ingest/src/magic.rs`:
  - `pub enum DetectedFormat {`
  - `pub fn detect_format(bytes: &[u8], limits: &IngestLimits) -> Result<DetectedFormat> {`
  - `pub fn verify_zip_bounds(bytes: &[u8], limits: &IngestLimits) -> Result<DetectedFormat> {`
- `crates/agenthub-ingest/src/pdf_sidecar.rs`:
  - `pub struct PdfSidecar {`
- `crates/agenthub-ingest/src/smeta_guardrail.rs`:
  - `pub struct SmetaGuardrail {`
- `crates/agenthub-ingest/src/smeta_validator.rs`:
  - `pub struct EstimateSourceIndex {`
  - `pub struct SourceSectionExpectation {`
  - `pub struct SourceLineExpectation {`
  - `pub struct SmetaAuditOutput {`
  - `pub struct SmetaFinding {`
  - `pub struct SmetaSection {`
  - `pub struct SmetaLine {`
  - `pub struct SmetaSummary {`
  - `pub fn validate_smeta_against_source(`
  - `pub struct SmetaValidator {`
- `crates/agenthub-ingest/src/worker.rs`:
  - `pub struct IngestSpec {`
  - `pub struct IngestFile {`
  - `pub struct Manifest {`
  - `pub struct ManifestFile {`
  - `pub struct Artifact {`
  - `pub enum ArtifactKind {`
  - `pub fn validate_manifest(bytes: &[u8]) -> Result<Manifest> {`
  - `pub struct IngestSupervisor<'a> {`
  - `pub struct IngestJob<'a> {`
  - `pub fn validator_from_snapshot(`
- `crates/agenthub-ingest/src/xlsx_normalizer.rs`:
  - `pub struct WorkbookSummary {`
  - `pub struct SheetSummary {`
  - `pub struct CellValue {`
  - `pub struct EstimateSection {`
  - `pub struct FormulaAudit {`
  - `pub struct WorkbookArtifacts {`
  - `pub fn normalize_workbook(bytes: &[u8], limits: &IngestLimits) -> Result<WorkbookArtifacts> {`
- `crates/agenthub-ingest/tests/ingest/support/mod.rs`:
  - `pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;`
  - `pub fn archive(files: &[(&str, &[u8])], compression: CompressionMethod) -> TestResult<Vec<u8>> {`
  - `pub fn xlsx(sheet: &str) -> TestResult<Vec<u8>> {`
  - `pub fn xlsx_with_parts(sheet: &str, parts: &[(&str, &[u8])]) -> TestResult<Vec<u8>> {`
  - `pub fn methodology() -> MethodologyConfig {`
  - `pub fn output() -> Value {`
  - `pub fn validator(source: EstimateSourceIndex) -> TestResult<Arc<SmetaValidator>> {`
- `crates/agenthub-ingest/tests/ingest/workspace.rs`:
  - `pub fn setup(`
- `crates/agenthub-runners/src/agy.rs`:
  - `pub fn parse(req: &CliInvokeRequest, value: &Value) -> WireResult<CliInvokeOutput> {`
- `crates/agenthub-runners/src/claude.rs`:
  - `pub fn parse(req: &CliInvokeRequest, v: &Value) -> WireResult<CliInvokeOutput> {`
- `crates/agenthub-runners/src/codex.rs`:
  - `pub fn parse(`
- `crates/agenthub-runners/src/gemini.rs`:
  - `pub fn parse(req: &CliInvokeRequest, v: &Value) -> WireResult<CliInvokeOutput> {`
- `crates/agenthub-runners/src/grok.rs`:
  - `pub fn parse(req: &CliInvokeRequest, v: &Value) -> WireResult<CliInvokeOutput> {`
- `crates/agenthub-runners/src/http_context.rs`:
  - `pub struct HttpFallbackContextBuilder {`
- `crates/agenthub-runners/src/journal.rs`:
  - `pub struct JobDatabase {`
- `crates/agenthub-runners/src/lib.rs`:
  - `pub mod agy;`
  - `pub mod claude;`
  - `pub mod codex;`
  - `pub mod gemini;`
  - `pub mod grok;`
  - `pub mod http_context;`
  - `pub mod orchestrator;`
  - `pub mod pool_tier;`
  - `pub mod prober;`
  - `pub mod repair;`
  - `pub mod types;`
  - `pub mod warm_registry;`
  - `pub mod journal;`
- `crates/agenthub-runners/src/orchestrator.rs`:
  - `pub struct HttpRoute {`
  - `pub struct HttpFallbackTier {`
  - `pub struct Orchestrator {`
- `crates/agenthub-runners/src/pool_tier.rs`:
  - `pub struct CliRoute {`
  - `pub struct PoolTierProvider {`
- `crates/agenthub-runners/src/prober.rs`:
  - `pub struct Window {`
  - `pub struct ProbeResult {`
  - `pub fn parse_codex(value: Value) -> WireResult<ProbeResult> {`
  - `pub fn parse_agy(value: &Value) -> WireResult<ProbeResult> {`
  - `pub enum ProbeTrigger {`
- `crates/agenthub-runners/src/process.rs`:
  - `pub struct CliSandbox {`
- `crates/agenthub-runners/src/repair.rs`:
  - `pub struct JobAbortLatch(Mutex<Option<DomainError>>);`
  - `pub struct PhysicalCallRecord {`
  - `pub struct JobLedger(Mutex<Vec<PhysicalCallRecord>>);`
  - `pub struct SmetaRepairExecutor {`
- `crates/agenthub-runners/src/types.rs`:
  - `pub struct CliInvokeRequest {`
  - `pub struct CliInvokeOutput {`
  - `pub enum CliInvokeError {`
- `crates/agenthub-runners/src/warm_registry.rs`:
  - `pub struct WarmWorkerKey {`
  - `pub struct WarmWorkerRegistry {`
- `crates/agenthub-runners/tests/support/mod.rs`:
  - `pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;`
  - `pub struct Harness {`
  - `pub struct StubResponseValidator;`
- `crates/agenthub-sandbox/src/bwrap_cmd.rs`:
  - `pub struct CliBundleMount {`
  - `pub struct CredentialsMount {`
  - `pub enum BwrapProfile {`
  - `pub fn build_bwrap_args(profile: &BwrapProfile) -> std::io::Result<Vec<OsString>> {`
  - `pub fn resolve_cli_mounts(cli_bin: &Path) -> std::io::Result<CliBundleMount> {`
- `crates/agenthub-sandbox/src/cgroup.rs`:
  - `pub struct CgroupLimits {`
  - `pub struct CgroupHandle {`
  - `pub struct CgroupManager {`
- `crates/agenthub-sandbox/src/lib.rs`:
  - `pub mod bwrap_cmd;`
  - `pub mod cgroup;`
  - `pub mod preflight;`
  - `pub mod process_group;`
  - `pub mod workspace;`
  - `pub type SandboxError = std::io::Error;`
- `crates/agenthub-sandbox/src/preflight.rs`:
  - `pub struct RoutePreflightStatus {`
  - `pub struct PreflightReport {`
  - `pub struct StartupPreflight {`
  - `pub struct ProbeRoute {`
  - `pub enum ToolProbe {`
  - `pub enum ToolResult {`
  - `pub trait InnerExecutor: Sync {`
  - `pub fn worker(args: &[String]) -> io::Result<()> {`
  - `pub struct CliProbeExecutor;`
- `crates/agenthub-sandbox/src/process_group.rs`:
  - `pub enum StdinMode {`
  - `pub struct SpawnOptions {`
  - `pub struct ProcessIdentity {`
  - `pub struct ManagedChild {`
- `crates/agenthub-sandbox/src/workspace.rs`:
  - `pub struct AttemptDirs {`
  - `pub struct UploadRecord {`
  - `pub type UploadRegistry = BTreeMap<Uuid, UploadRecord>;`
  - `pub struct PublishedSnapshot {`
  - `pub struct SnapshotPublisher;`
  - `pub fn read_artifact(root: &Path, relative_path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {`
- `crates/agenthub-server/src/auth_mw.rs`:
  - `pub struct TenantPrincipal(pub Client);`
  - `pub struct Admin(pub String);`
  - `pub fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {`
  - `pub fn unauthorized() -> ApiError {`
  - `pub fn verified(headers: &HeaderMap) -> Result<()> {`
  - `pub fn identity(headers: &HeaderMap) -> Result<Admin> {`
- `crates/agenthub-server/src/cli_admin.rs`:
  - `pub fn resolve_healthcheck_url(explicit: Option<&str>) -> String {`
  - `pub fn resolve_base_url(cfg: &AgentHubConfig, explicit: Option<&str>) -> String {`
  - `pub fn default_flow_for_provider(provider: &str) -> ServerResult<&'static str> {`
- `crates/agenthub-server/src/error.rs`:
  - `pub type Result<T> = std::result::Result<T, ApiError>;`
  - `pub struct ApiError {`
- `crates/agenthub-server/src/execution.rs`:
  - `pub struct RequestManifest {`
  - `pub struct Submission {`
  - `pub enum StreamUpdate {`
  - `pub fn default_preset() -> AgentPreset {`
  - `pub struct SandboxResources {`
  - `pub fn deadline(seconds: u64) -> crate::error::Result<DateTime<Utc>> {`
  - `pub fn schema_format(request: &ChatRequest) -> Option<Value> {`
- `crates/agenthub-server/src/lib.rs`:
  - `pub mod cli_admin;`
  - `pub mod webhook_worker;`
  - `pub type ServerResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;`
  - `pub fn init_tracing() -> ServerResult<()> {`
  - `pub fn load_config(path: &Path) -> ServerResult<AgentHubConfig> {`
- `crates/agenthub-server/src/lifecycle.rs`:
  - `pub fn deterministic_tenant_id(key_id: &str) -> Uuid {`
  - `pub fn host_ready(cfg: &AgentHubConfig, report: &PreflightReport) -> bool {`
  - `pub fn provider_name(provider: ProviderKind) -> &'static str {`
  - `pub fn bundle(cfg: &AgentHubConfig, provider: ProviderKind) -> Option<CliBundleMount> {`
  - `pub fn credential_target(provider: ProviderKind) -> &'static str {`
  - `pub struct CleanupReport {`
- `crates/agenthub-server/src/routes/admin.rs`:
  - `pub struct AccountBody {`
  - `pub struct EligibilityBody {`
  - `pub struct Activation {`
  - `pub struct Callback {`
  - `pub struct OAuthCode {`
  - `pub struct Ticket {`
- `crates/agenthub-server/src/routes/documents.rs`:
  - `pub struct Task {`
  - `pub fn parse_overrides(value: &Value) -> Result<PerRequestOverrides> {`
  - `pub fn idempotency(headers: &HeaderMap) -> Result<Option<String>> {`
  - `pub fn hash(value: Value) -> String {`
  - `pub fn upload_permit(`
  - `pub fn event(name: &str, data: Value) -> Event {`
  - `pub fn sse(`
- `crates/agenthub-server/src/routes/jobs.rs`:
  - `pub struct Job {`
- `crates/agenthub-server/src/routes/mod.rs`:
  - `pub fn router(app: App) -> Router {`
- `crates/agenthub-server/src/routes/openai.rs`:
  - `pub fn model_list(app: &App, client: &TenantPrincipal) -> Value {`
  - `pub struct WireOptions {`
- `crates/agenthub-server/src/routes/webhooks.rs`:
  - `pub struct Endpoint {`
- `crates/agenthub-server/src/storage.rs`:
  - `pub fn path_str(path: &Path) -> io::Result<&str> {`
  - `pub fn too_large() -> ApiError {`
  - `pub struct InputFile {`
  - `pub fn digest(bytes: &[u8]) -> String {`
- `crates/agenthub-server/src/webhook_worker.rs`:
  - `pub enum DeliveryError {`
  - `pub trait WebhookTransport: Send + Sync {`
  - `pub struct HttpsTransport {`
  - `pub fn validate_url(value: &str, suffixes: &[String]) -> Result<Url, DeliveryError> {`
  - `pub fn public_ip(ip: IpAddr) -> bool {`
  - `pub struct WebhookOutboxWorker {`
- `crates/agenthub-server/tests/support/mod.rs`:
  - `pub type TestResult<T = ()> = std::result::Result<T, Box<dyn Error + Send + Sync>>;`
  - `pub struct Database {`
  - `pub struct Harness {`
  - `pub fn form(mode: &str, filename: &str, body: Vec<u8>, fields: &[(&str, &str)]) -> Form {`
  - `pub fn response_body(model: &str, content: &str) -> Value {`
  - `pub struct Upstream {`
  - `pub fn success(model: &str, content: &str) -> axum::response::Response {`
- `plan/examples/rust/bwrap_profiles.rs`:
  - `pub struct CliBundleMount {`
  - `pub struct CredentialsMount {`
  - `pub enum BwrapProfile {`
  - `pub fn build_bwrap_args(profile: &BwrapProfile) -> std::io::Result<Vec<OsString>> {`
- `plan/examples/rust/embacle_integration.rs`:
  - `pub enum NonFallbackAbort {`
  - `pub struct JobAbortLatch {`
  - `pub struct ValidationDiagnostic {`
  - `pub trait ResponseValidator: Send + Sync {`
  - `pub trait HttpContextBuilder: Send + Sync {`
  - `pub struct ModelPricePerMillion {`
  - `pub struct PhysicalCallRecord {`
  - `pub struct JobSpendTracker {`
  - `pub struct JobContextRef {`
  - `pub trait PinnedExecutor: Send + Sync {`
  - `pub fn compute_explicit_cost(usage: &TokenUsage, price: &ModelPricePerMillion) -> Decimal {`
  - `pub fn enforce_and_estimate_paid_upper_bound(`
  - `pub struct HttpFallbackTier {`
  - `pub fn build_job_fallback_chain(`
- `plan/examples/rust/pamws_scheduler.rs`:
  - `pub struct SchedulerConfig {`
  - `pub enum QuotaWindowState {`
  - `pub struct AccountCandidate {`
  - `pub fn score_candidate(`
  - `pub fn rank_candidates(`
- `plan/examples/rust/smeta_validator.rs`:
  - `pub struct MethodologyConfig {`
  - `pub struct ValidationDiagnostic {`
  - `pub struct EstimateSourceIndex {`
  - `pub struct SourceSectionExpectation {`
  - `pub struct SourceLineExpectation {`
  - `pub struct SmetaAuditOutput {`
  - `pub struct SmetaSection {`
  - `pub struct SmetaLine {`
  - `pub struct SmetaSummary {`
  - `pub fn validate_smeta_against_source(`


---

## 4. Живые сигнатуры `packages/agentools` (`dart/agentools` + `dart/agentools_mcp_dart`)

### `dart/agentools/pubspec.yaml`
```yaml
name: agentools
description: Dart contracts and validators for the AgenTools protocol.
version: 0.0.1
publish_to: none

environment:
  sdk: ^3.11.0

dependencies:
  crypto: ^3.0.6
  json_schema: ^5.2.2
  # Older transitive releases use BidirectionalIterator removed from Dart 3.
  quiver: ^3.2.1
  ulid: ^2.0.1

dev_dependencies:
  # v3 targets the removed JIT frontend snapshot; lowest graphs need the AOT client.
  frontend_server_client: ^4.0.0
  benchmark_harness: 2.4.0
  test: ^1.31.0
  lints: ^6.1.0
  postgres: ^3.5.8

agentools:
  spec_rev: v1
  declared_level: L3

```
- `dart/agentools/lib/agentools.dart`:
```dart
library;

export 'src/confirmation/confirmation.dart';
export 'src/contracts/contracts.dart';
export 'src/errors/errors.dart';
export 'src/effects/effects.dart';
export 'src/idempotency/idempotency.dart';
export 'src/identity/identity.dart';
export 'src/journal/journal.dart';
export 'src/ops/ops.dart';
export 'src/persistence/persistence.dart';
export 'src/schema/schema.dart' hide ToolDescriptor;
export 'src/scenario/scenario.dart';
export 'src/tool/tool.dart';
export 'src/smoke.dart';

```
- `dart/agentools/lib/agentools_testkit.dart`:
```dart
library;

export 'src/confirmation/in_memory_confirmation_token_store.dart';
export 'src/confirmation/static_token_key_provider.dart';
export 'src/idempotency/in_memory_deduplication_store.dart';
export 'src/persistence/fixed_clock.dart';
export 'src/persistence/in_memory_event_log.dart';
export 'src/persistence/in_memory_event_store.dart';
export 'src/persistence/in_memory_session_store.dart';

```
- `dart/agentools/lib/platform_models.dart`:
```dart
/// Additive platform values and ports; legacy agentools.dart stays independent.
library;

export 'src/platform/models.dart';

```
- `dart/agentools/lib/platform_usage.dart`:
```dart
/// Additive technical usage/admission contracts. Financial owners remain external.
library;

export 'src/platform/usage.dart';

```
- `dart/agentools/lib/src/confirmation/approval_evidence.dart`:
  - `final class ApprovalEvidence {`
- `dart/agentools/lib/src/confirmation/approval_requirement.dart`:
  - `final class ApprovalRequirement {`
- `dart/agentools/lib/src/confirmation/authenticated_actor.dart`:
  - `final class AuthenticatedActor {`
- `dart/agentools/lib/src/confirmation/authorization_context.dart`:
  - `final class AuthorizationContext {`
- `dart/agentools/lib/src/confirmation/authorization_decision.dart`:
  - `final class AuthorizationDecision {`
- `dart/agentools/lib/src/confirmation/authorization_request.dart`:
  - `final class AuthorizationRequest {`
- `dart/agentools/lib/src/confirmation/confirmation_error_codes.dart`:
  - `abstract final class ConfirmationErrorCodes {`
- `dart/agentools/lib/src/confirmation/confirmation_failure.dart`:
  - `final class ConfirmationFailure extends ToolExecutionException {`
- `dart/agentools/lib/src/confirmation/confirmation_journal_support.dart`:
  - `final class ConfirmationJournalSupport {`
- `dart/agentools/lib/src/confirmation/confirmation_protocol.dart`:
  - `final class ConfirmationProtocol {`
- `dart/agentools/lib/src/confirmation/confirmation_record.dart`:
  - `final class ConfirmationRecord {`
- `dart/agentools/lib/src/confirmation/confirmation_service.dart`:
  - `final class ConfirmationService {`
- `dart/agentools/lib/src/confirmation/confirmation_token.dart`:
  - `final class ConfirmationToken {`
- `dart/agentools/lib/src/confirmation/decision_audit.dart`:
  - `final class DecisionAudit {`
- `dart/agentools/lib/src/confirmation/gate_policy.dart`:
  - `final class GatePolicy {`
- `dart/agentools/lib/src/confirmation/hmac_token_signer.dart`:
  - `final class HmacTokenSigner implements TokenSigner {`
- `dart/agentools/lib/src/confirmation/in_memory_confirmation_token_store.dart`:
  - `final class InMemoryConfirmationTokenStore implements ConfirmationTokenStore {`
  - `final class _Row {`
- `dart/agentools/lib/src/confirmation/key_id.dart`:
  - `final class KeyId {`
- `dart/agentools/lib/src/confirmation/key_state.dart`:
  - `enum KeyState {`
- `dart/agentools/lib/src/confirmation/policy_verdict.dart`:
  - `enum PolicyVerdict {`
- `dart/agentools/lib/src/confirmation/proposal.dart`:
  - `final class Proposal {`
- `dart/agentools/lib/src/confirmation/proposal_state.dart`:
  - `enum ProposalState {`
- `dart/agentools/lib/src/confirmation/resolved_policy.dart`:
  - `final class ResolvedPolicy {`
- `dart/agentools/lib/src/confirmation/signing_key.dart`:
  - `final class SigningKey {`
- `dart/agentools/lib/src/confirmation/sql_confirmation_token_store.dart`:
  - `abstract interface class SqlExecutor {`
  - `final class SqlQueryResult {`
  - `final class SqlConfirmationTokenStore implements ConfirmationTokenStore {`
- `dart/agentools/lib/src/confirmation/static_token_key_provider.dart`:
  - `final class StaticTokenKeyProvider implements TokenKeyProvider {`
- `dart/agentools/lib/src/confirmation/token_consume_admission.dart`:
  - `enum TokenConsumeAdmission { accepted }`
- `dart/agentools/lib/src/confirmation/token_envelope.dart`:
  - `final class TokenEnvelope {`
- `dart/agentools/lib/src/confirmation/token_key_provider.dart`:
  - `abstract interface class TokenKeyProvider {`
- `dart/agentools/lib/src/confirmation/token_purpose.dart`:
  - `enum TokenPurpose {`
- `dart/agentools/lib/src/confirmation/verification_key.dart`:
  - `final class VerificationKey {`
- `dart/agentools/lib/src/contracts/approval_evidence_reader.dart`:
  - `abstract interface class ApprovalEvidenceReader {`
- `dart/agentools/lib/src/contracts/audit_sink.dart`:
  - `abstract interface class AuditSink {`
- `dart/agentools/lib/src/contracts/authenticated_actor_provider.dart`:
  - `abstract interface class AuthenticatedActorProvider {`
- `dart/agentools/lib/src/contracts/authorization_context_resolver.dart`:
  - `abstract interface class AuthorizationContextResolver {`
- `dart/agentools/lib/src/contracts/clock.dart`:
  - `abstract interface class Clock {`
- `dart/agentools/lib/src/contracts/commit_authorizer.dart`:
  - `abstract interface class CommitAuthorizer {`
- `dart/agentools/lib/src/contracts/confirmation_authorizer.dart`:
  - `abstract interface class ConfirmationAuthorizer {`
- `dart/agentools/lib/src/contracts/confirmation_policy_resolver.dart`:
  - `abstract interface class ConfirmationPolicyResolver {`
- `dart/agentools/lib/src/contracts/confirmation_record_store.dart`:
  - `abstract interface class ConfirmationRecordStore {`
- `dart/agentools/lib/src/contracts/confirmation_token_store.dart`:
  - `abstract interface class ConfirmationTokenStore {`
- `dart/agentools/lib/src/contracts/event_log.dart`:
  - `abstract interface class EventLog {`
- `dart/agentools/lib/src/contracts/event_store.dart`:
  - `abstract interface class EventStore {`
- `dart/agentools/lib/src/contracts/external_effect_probe.dart`:
  - `abstract interface class ExternalEffectProbe {`
- `dart/agentools/lib/src/contracts/idempotency_store.dart`:
  - `abstract interface class IdempotencyStore {`
- `dart/agentools/lib/src/contracts/llm_port.dart`:
  - `abstract class LlmPort {`
- `dart/agentools/lib/src/contracts/mcp_transport.dart`:
  - `abstract interface class McpTransport {`
- `dart/agentools/lib/src/contracts/mcp_transport_types.dart`:
  - `final class McpDiscoverSnapshot {`
  - `final class McpToolDescriptor {`
  - `final class McpToolInvocation {`
  - `final class McpClarificationRetry {`
  - `enum McpToolOutcomeKind { complete, inputRequired, task }`
  - `final class McpToolCallResult {`
  - `final class McpTaskSnapshot {`
- `dart/agentools/lib/src/contracts/session_store.dart`:
  - `abstract interface class SessionStore {`
- `dart/agentools/lib/src/contracts/task_port.dart`:
  - `abstract interface class TaskPort {`
- `dart/agentools/lib/src/contracts/token_signer.dart`:
  - `abstract interface class TokenSigner {`
- `dart/agentools/lib/src/contracts/tool_descriptor_registry.dart`:
  - `abstract interface class ToolDescriptorRegistry {`
- `dart/agentools/lib/src/contracts/tool_port.dart`:
  - `abstract class ToolPort {`
- `dart/agentools/lib/src/effects/effect_applier.dart`:
  - `abstract interface class EffectApplier {`
- `dart/agentools/lib/src/effects/effect_committer.dart`:
  - `final class EffectCommitter {`
- `dart/agentools/lib/src/effects/effect_reconciliation_required.dart`:
  - `final class EffectReconciliationRequired implements Exception {`
- `dart/agentools/lib/src/errors/error_category.dart`:
  - `abstract final class ErrorCategory {`
- `dart/agentools/lib/src/errors/error_category_open_enum.dart`:
  - `abstract final class ErrorCategoryOpenEnum {`
- `dart/agentools/lib/src/errors/must_ignore_envelope.dart`:
  - `final class MustIgnoreEnvelope {`
- `dart/agentools/lib/src/errors/open_enum.dart`:
  - `sealed class OpenEnum {`
  - `final class KnownOpenEnum extends OpenEnum {`
  - `final class UnknownOpenEnum extends OpenEnum {`
- `dart/agentools/lib/src/errors/protocol_exception.dart`:
  - `final class ProtocolException implements Exception {`
- `dart/agentools/lib/src/errors/tool_execution_error.dart`:
  - `final class ToolExecutionError {`
- `dart/agentools/lib/src/errors/tool_execution_exception.dart`:
  - `class ToolExecutionException implements Exception {`
- `dart/agentools/lib/src/errors/tool_execution_result.dart`:
  - `final class ToolExecutionResult {`
- `dart/agentools/lib/src/errors/value_lifecycle.dart`:
  - `enum ValueLifecycle { active, deprecated, removed }`
- `dart/agentools/lib/src/idempotency/arguments_fingerprint.dart`:
  - `final class ArgumentsFingerprint {`
- `dart/agentools/lib/src/idempotency/deduplication_policy.dart`:
  - `final class DeduplicationPolicy {`
- `dart/agentools/lib/src/idempotency/deduplication_resolution.dart`:
  - `final class DeduplicationResolution {`
- `dart/agentools/lib/src/idempotency/deduplication_state.dart`:
  - `enum DeduplicationState {`
- `dart/agentools/lib/src/idempotency/idempotency_acquisition.dart`:
  - `final class IdempotencyAcquisition {`
- `dart/agentools/lib/src/idempotency/idempotency_coordinator.dart`:
  - `final class IdempotencyCoordinator implements ToolPort {`
- `dart/agentools/lib/src/idempotency/idempotency_error_codes.dart`:
  - `abstract final class IdempotencyErrorCodes {`
- `dart/agentools/lib/src/idempotency/idempotency_failure.dart`:
  - `final class IdempotencyFailure extends ToolExecutionException {`
- `dart/agentools/lib/src/idempotency/idempotency_key.dart`:
  - `final class IdempotencyKey {`
- `dart/agentools/lib/src/idempotency/idempotency_lease.dart`:
  - `final class IdempotencyLease {`
- `dart/agentools/lib/src/idempotency/idempotency_request.dart`:
  - `final class IdempotencyRequest {`
- `dart/agentools/lib/src/idempotency/idempotency_scope.dart`:
  - `final class IdempotencyScope {`
- `dart/agentools/lib/src/idempotency/in_memory_deduplication_store.dart`:
  - `final class InMemoryDeduplicationStore implements IdempotencyStore {`
  - `final class _Record {`
- `dart/agentools/lib/src/idempotency/lease_duration.dart`:
  - `abstract final class LeaseDuration {`
- `dart/agentools/lib/src/idempotency/sql_idempotency_store.dart`:
  - `final class SqlIdempotencyStore implements IdempotencyStore {`
- `dart/agentools/lib/src/idempotency/stored_result_digest.dart`:
  - `final class StoredResultDigest {`
- `dart/agentools/lib/src/idempotency/stored_tool_result.dart`:
  - `final class StoredToolResult {`
- `dart/agentools/lib/src/idempotency/tool_idempotency_capability.dart`:
  - `enum ToolIdempotencyCapability {`
- `dart/agentools/lib/src/idempotency/tool_idempotency_catalog.dart`:
  - `final class ToolIdempotencyCatalog {`
- `dart/agentools/lib/src/identity/extension_announcement.dart`:
  - `final class ExtensionAnnouncement {`
- `dart/agentools/lib/src/identity/extension_identity.dart`:
  - `final class ExtensionIdentity {`
- `dart/agentools/lib/src/identity/extension_key.dart`:
  - `final class ExtensionKey {`
- `dart/agentools/lib/src/identity/extension_key_parse.dart`:
  - `sealed class ExtensionKeyParse {`
  - `final class ExtensionKeyParsed extends ExtensionKeyParse {`
  - `sealed class ExtensionKeyReject extends ExtensionKeyParse {`
  - `final class ForeignVendorKeyReject extends ExtensionKeyReject {`
  - `final class VersionedDataKeyReject extends ExtensionKeyReject {`
  - `final class InvalidVendorKeyReject extends ExtensionKeyReject {`
- `dart/agentools/lib/src/identity/extension_meta.dart`:
  - `final class ExtensionMeta {`
- `dart/agentools/lib/src/identity/extension_negotiator.dart`:
  - `final class ExtensionNegotiator {`
- `dart/agentools/lib/src/identity/negotiation_mode.dart`:
  - `enum NegotiationMode {`
- `dart/agentools/lib/src/identity/negotiation_result.dart`:
  - `final class NegotiationResult {`
- `dart/agentools/lib/src/identity/tool_error.dart`:
  - `final class NegotiationToolError {`
  - `abstract final class ToolErrorCodes {`
- `dart/agentools/lib/src/identity/vendor_meta_key.dart`:
  - `sealed class VendorMetaKeyParse {`
  - `final class VendorMetaKeyAccepted extends VendorMetaKeyParse {`
  - `final class VendorMetaKeyRejected extends VendorMetaKeyParse {`
  - `final class VendorMetaKey {`
- `dart/agentools/lib/src/journal/action_event.dart`:
  - `final class ActionEvent {`
- `dart/agentools/lib/src/journal/action_journal.dart`:
  - `final class ActionJournal {`
- `dart/agentools/lib/src/journal/action_reducer.dart`:
  - `final class ActionReducer {`
- `dart/agentools/lib/src/journal/action_snapshot.dart`:
  - `final class ActionSnapshot {`
- `dart/agentools/lib/src/journal/action_status.dart`:
  - `enum ActionStatus {`
- `dart/agentools/lib/src/journal/actor.dart`:
  - `final class Actor {`
- `dart/agentools/lib/src/journal/effect_record.dart`:
  - `final class EffectRecord {`
- `dart/agentools/lib/src/journal/effect_status.dart`:
  - `enum EffectStatus {`
- `dart/agentools/lib/src/journal/event_id_collision.dart`:
  - `final class EventIdCollision extends LifecycleException {`
- `dart/agentools/lib/src/journal/event_upcaster.dart`:
  - `abstract interface class EventUpcaster {`
- `dart/agentools/lib/src/journal/event_upcaster_chain.dart`:
  - `final class EventUpcasterChain {`
- `dart/agentools/lib/src/journal/folded_action.dart`:
  - `final class FoldedAction {`
- `dart/agentools/lib/src/journal/journal_error_codes.dart`:
  - `abstract final class JournalErrorCodes {`
- `dart/agentools/lib/src/journal/journal_hash_chain.dart`:
  - `final class JournalHashChain {`
- `dart/agentools/lib/src/journal/journal_integrity_exception.dart`:
  - `final class JournalIntegrityException extends LifecycleException {`
- `dart/agentools/lib/src/journal/lifecycle_exception.dart`:
  - `class LifecycleException implements Exception {`
- `dart/agentools/lib/src/journal/session_state_projection.dart`:
  - `final class SessionStateProjection {`
- `dart/agentools/lib/src/journal/stale_executor_epoch.dart`:
  - `final class StaleExecutorEpoch extends LifecycleException {`
- `dart/agentools/lib/src/journal/version_conflict.dart`:
  - `final class VersionConflict extends LifecycleException {`
- `dart/agentools/lib/src/ops/audit_event_factory.dart`:
  - `final class AuditEventFactory {`
- `dart/agentools/lib/src/ops/audit_redaction.dart`:
  - `final class AuditRedaction {`
- `dart/agentools/lib/src/ops/baggage_refs.dart`:
  - `final class BaggageRefs {`
  - `final class BaggageLimitException implements Exception {`
- `dart/agentools/lib/src/ops/cooperative_cancellation.dart`:
  - `final class CooperativeCancellation {`
- `dart/agentools/lib/src/ops/cost_recorder.dart`:
  - `final class CostRecorder {`
- `dart/agentools/lib/src/ops/credential_guard.dart`:
  - `final class CredentialGuard {`
- `dart/agentools/lib/src/ops/journal_appender.dart`:
  - `final class JournalAppender {`
- `dart/agentools/lib/src/ops/long_operation_coordinator.dart`:
  - `final class LongOperationCoordinator {`
- `dart/agentools/lib/src/ops/long_operation_path.dart`:
  - `enum LongOperationPath {`
- `dart/agentools/lib/src/ops/metric_cardinality.dart`:
  - `final class MetricCardinality {`
- `dart/agentools/lib/src/ops/ops_error_codes.dart`:
  - `abstract final class OpsErrorCodes {`
- `dart/agentools/lib/src/ops/principal_triple.dart`:
  - `typedef InvocationRecord = ({Actor actor, Map<String, String> payload});`
  - `final class PrincipalTriple {`
- `dart/agentools/lib/src/ops/task_binding.dart`:
  - `final class TaskBinding {`
- `dart/agentools/lib/src/ops/task_status_mapper.dart`:
  - `final class TaskStatusMapper {`
  - `final class TaskStatusMappingException implements Exception {`
- `dart/agentools/lib/src/ops/trace_correlation.dart`:
  - `final class TraceCorrelation {`
- `dart/agentools/lib/src/persistence/append_result.dart`:
  - `final class AppendResult {`
- `dart/agentools/lib/src/persistence/event_store_failure.dart`:
  - `final class EventStoreFailure extends ToolExecutionException {`
- `dart/agentools/lib/src/persistence/event_store_support.dart`:
  - `final class EventStoreSupport {`
- `dart/agentools/lib/src/persistence/event_stream_page.dart`:
  - `final class EventStreamPage {`
- `dart/agentools/lib/src/persistence/fixed_clock.dart`:
  - `final class FixedClock implements Clock {`
- `dart/agentools/lib/src/persistence/in_memory_event_log.dart`:
  - `final class InMemoryEventLog implements EventLog {`
- `dart/agentools/lib/src/persistence/in_memory_event_store.dart`:
  - `final class InMemoryEventStore implements EventStore {`
  - `final class _IndexedEvent {`
- `dart/agentools/lib/src/persistence/in_memory_session_store.dart`:
  - `final class InMemorySessionStore implements SessionStore {`
- `dart/agentools/lib/src/persistence/metric_cardinality.dart`:
  - `final class MetricCardinality {`
- `dart/agentools/lib/src/persistence/sql_event_store.dart`:
  - `final class SqlEventStore implements EventStore {`
- `dart/agentools/lib/src/persistence/uncommitted_event.dart`:
  - `final class UncommittedEvent {`
- `dart/agentools/lib/src/platform/models.dart`:
  - `enum ModelCapability {`
  - `enum CapabilitySupport { supported, unsupported, unknown }`
  - `enum CapabilityEvidenceTier { unverified, documented, probeVerified }`
  - `enum ModelContentKind { text, ref, image, audio }`
  - `enum ModelRole { user, assistant, tool }`
  - `enum ModelFinishReason {`
  - `enum ModelEventKind { started, textDelta, proposalDelta, usage, terminal }`
  - `enum ModelCacheMode { bypass, prefer, require }`
  - `enum ModelCertainty { known, unknown }`
  - `enum ModelRetryClass {`
  - `enum VisionDetail { auto, low, high }`
  - `final class ModelContractException implements Exception {`
  - `final class ModelRef {`
  - `sealed class ModelStructuredResult {}`
  - `final class ModelJsonObject extends ModelStructuredResult {`
  - `final class ModelStructuredValue extends ModelStructuredResult {`
  - `final class ModelCapabilityEvidence {`
  - `final class ModelDeployment {`
  - `final class ModelContentPart {`
  - `final class ModelMessage {`
- `dart/agentools/lib/src/platform/usage.dart`:
  - `enum UsageProducer { transport, sdkHook }`
  - `final class UsageMapping {`
  - `final class UsageEvent {`
  - `final class UsageNormalizer {`
  - `final class UsageConflict implements Exception {`
  - `final class UsageProjection {`
  - `final class UsageFold {`
  - `final class UsageAdmissionResult {`
- `dart/agentools/lib/src/scenario/clarification_session.dart`:
  - `final class ClarificationSession {`
- `dart/agentools/lib/src/scenario/expression_ast.dart`:
  - `sealed class ExpressionNode {}`
  - `final class LiteralNode extends ExpressionNode {`
  - `final class ReferenceNode extends ExpressionNode {`
  - `final class MissingNode extends ExpressionNode {`
  - `final class NotNode extends ExpressionNode {`
  - `final class BinaryNode extends ExpressionNode {`
- `dart/agentools/lib/src/scenario/expression_evaluator.dart`:
  - `final class ExpressionEvaluator {`
- `dart/agentools/lib/src/scenario/expression_exception.dart`:
  - `final class ExpressionException implements Exception {`
- `dart/agentools/lib/src/scenario/expression_limits.dart`:
  - `final class ExpressionLimits {`
- `dart/agentools/lib/src/scenario/expression_parser.dart`:
  - `final class ExpressionParser {`
  - `enum _TokenType { operator, reference, string, number, word, eof }`
  - `final class _Token {`
- `dart/agentools/lib/src/scenario/scenario_outcome.dart`:
  - `enum ScenarioOutcome {`
- `dart/agentools/lib/src/scenario/scenario_result.dart`:
  - `final class ScenarioResult {`
- `dart/agentools/lib/src/scenario/scenario_runner.dart`:
  - `final class ScenarioRunner {`
  - `final class _CompensationEntry {`
- `dart/agentools/lib/src/schema/canonicalization_exception.dart`:
  - `final class CanonicalizationException implements Exception {`
- `dart/agentools/lib/src/schema/canonicalizer.dart`:
  - `final class Canonicalizer {`
  - `final class _JsonObjectNameValidator {`
- `dart/agentools/lib/src/schema/payload_limit.dart`:
  - `enum PayloadLimit {`
- `dart/agentools/lib/src/schema/published_schema_validator.dart`:
  - `final class PublishedSchemaValidator {`
- `dart/agentools/lib/src/schema/raw_document.dart`:
  - `final class RawDocument {`
- `dart/agentools/lib/src/schema/schema_validation_exception.dart`:
  - `final class SchemaValidationException implements Exception {`
- `dart/agentools/lib/src/schema/tool_descriptor.dart`:
  - `final class ToolDescriptor {`
- `dart/agentools/lib/src/schema/tool_error.dart`:
  - `final class ToolError {`
- `dart/agentools/lib/src/smoke.dart`:
  - `final class PackageSmokeMarker {`
- `dart/agentools/lib/src/tool/action_profile.dart`:
  - `final class ActionProfile {`
- `dart/agentools/lib/src/tool/descriptor_digest.dart`:
  - `final class DescriptorDigest {`
- `dart/agentools/lib/src/tool/descriptor_drift.dart`:
  - `final class DescriptorDrift extends ToolExecutionException {`
- `dart/agentools/lib/src/tool/tool_annotations.dart`:
  - `final class ToolAnnotations {`
- `dart/agentools/lib/src/tool/tool_descriptor.dart`:
  - `final class ToolDescriptor {`
- `dart/agentools/lib/src/tool/tool_error_codes.dart`:
  - `abstract final class ToolProfileErrorCodes {`
### `dart/agentools_mcp_dart/pubspec.yaml`
```yaml
name: agentools_mcp_dart
description: McpTransport implementation for agentools on top of mcp_dart.
version: 0.0.1
publish_to: none

environment:
  sdk: ^3.11.0

dependencies:
  agentools:
    path: ../agentools
  mcp_dart: ^2.4.0

dev_dependencies:
  # v3 targets the removed JIT frontend snapshot; lowest graphs need the AOT client.
  frontend_server_client: ^4.0.0
  lints: ^6.1.0
  shelf: ^1.4.2
  test: ^1.31.0

```
- `dart/agentools_mcp_dart/lib/agentools_mcp_dart.dart`:
```dart
library;

export 'src/mcp_dart_transport.dart';

```
- `dart/agentools_mcp_dart/lib/src/mcp_dart_transport.dart`:
  - `final class McpDartTransport implements McpTransport {`
  - `final class _DefaultCompleteTransport`


---

## 5. Живые контракты `billium/packages/contracts-dart` и `flexcrm` швов

# Ecosystem Seams Ground Truth

## 1. Billium (`contracts-dart` & Accounting Facts)
### `billium/packages/contracts-dart/analysis_options.yaml`
```
include: package:lints/recommended.yaml

analyzer:
  language:
    strict-casts: true
    strict-inference: true
    strict-raw-types: true

```
### `billium/packages/contracts-dart/lib/billium_contracts.dart`
```
/// Billium contracts v1: client-side types and codecs.
///
/// Dart is a contracts client; it never writes money state.
library;

export 'src/capabilities_negotiator.dart'
    show CapabilitiesNegotiator, CapabilityCompatibility;
export 'src/codec.dart' show Codec;
export 'src/envelope.dart' show Envelope;
export 'src/generated/envelopes.g.dart' hide envelopeBuilders;
export 'src/generated/problem_codes.g.dart' show ProblemCode;
export 'src/generated/spec_data.g.dart'
    show specRevision, specRevisionHashes, supportedSpecRevisions;
export 'src/money.dart' show Currency, Money;
export 'src/money_math.dart' show MoneyMath;
export 'src/problem.dart' show Problem;
export 'src/problem_exception.dart' show ProblemException;
export 'src/rounding_mode.dart' show RoundingMode;

```
### `billium/packages/contracts-dart/lib/src/capabilities_negotiator.dart`
```
import 'generated/problem_codes.g.dart';
import 'problem_exception.dart';

/// Outcome of preflight capability check before proposing a paid metered overage offer.
final class CapabilityCompatibility {
  const CapabilityCompatibility({
    required this.compatible,
    required this.reasons,
  });

  final bool compatible;
  final List<String> reasons;
}

/// Pure negotiator inspecting `billium.capabilities.v2` (or downgraded `v1`) prior to sending commands.
final class CapabilitiesNegotiator {
  const CapabilitiesNegotiator();

  static final RegExp _integerTokenPattern = RegExp(
    r'^(0|[1-9][0-9]{0,23})(\.0{1,9})?$',
  );

  /// Verifies remote server capabilities before offering paid `token` overage (BC-ENV-47).
  /// Requires ALL 4 booking/posting modules: usage, rating, schedule, ledger.
  CapabilityCompatibility checkTokenOverage({
    required Map<String, Object?> capabilitiesPayload,
    String requiredRevision = '2026-12',
    String? expectedSpecHash,
  }) {
    final reasons = <String>[];
    final schema = capabilitiesPayload['schema'];

    if (schema != 'billium.capabilities.v2') {
      reasons.add('server_capabilities_v2_unavailable:$schema');
      return CapabilityCompatibility(compatible: false, reasons: reasons);
    }

    final revisions = capabilitiesPayload['supportedSpecRevisions'];
    var revisionMatched = false;
    if (revisions is List) {
      for (final entry in revisions) {
        if (entry is Map && entry['revision'] == requiredRevision) {
          if (expectedSpecHash == null ||
              entry['specHash'] == expectedSpecHash) {
            revisionMatched = true;
            break;
          }
        }
      }
    }
    if (!revisionMatched) {
      reasons.add('spec_revision_unsupported:$requiredRevision');
    }

    final units = capabilitiesPayload['supportedUnits'];
    if (units is! List || !units.contains('token')) {
      reasons.add('unit_unsupported:token');
    }

    final ingress = capabilitiesPayload['usageIngressSchemas'];
    if (ingress is! List || !ingress.contains('usage.fact.v2')) {
      reasons.add('usage_ingress_unsupported:usage.fact.v2');
    }

    final strategies = capabilitiesPayload['ratingStrategyVersions'];
    if (strategies is! List || !strategies.contains('per_unit@2')) {
      reasons.add('rating_strategy_unsupported:per_unit@2');
    }

    final enabledModules = capabilitiesPayload['enabledModules'];
    final moduleNames = <String>{};
    if (enabledModules is List) {
      for (final m in enabledModules) {
        if (m is Map && m['module'] is String) {
          moduleNames.add(m['module'] as String);
        }
      }
    }
    // schedule is mandatory for booking; ledger is mandatory for obligation posting.
    for (final requiredModule in const [
      'usage',
      'rating',
      'schedule',
      'ledger',
    ]) {
      if (!moduleNames.contains(requiredModule)) {
        reasons.add('module_disabled:$requiredModule');
      }
    }

    return CapabilityCompatibility(
      compatible: reasons.isEmpty,
      reasons: List.unmodifiable(reasons),
    );
  }

  /// Validates BC-ENV-45: when unit is `token`, quantity must be a non-negative integer.
  void validateTokenQuantity(String unit, String quantity) {
    if (unit == 'token' && !_integerTokenPattern.hasMatch(quantity)) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'BC-ENV-45: token quantity must be a non-negative integer',
      );
    }
  }

  /// Validates BC-ENV-46: `per_unit@2` conversion `(numerator * 10^quantityScale) % denominator == 0`.
  void validatePerUnitV2Conversion({
    required String numerator,
    required String denominator,
    required int quantityScale,
  }) {
    final num = BigInt.tryParse(numerator);
    final den = BigInt.tryParse(denominator);
    if (num == null ||
        den == null ||
        num <= BigInt.zero ||
        den <= BigInt.zero ||
        quantityScale < 0 ||
        quantityScale > 12) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'BC-ENV-46: invalid quantityConversion parameters',
      );
    }
    final scaledUnit = num * BigInt.from(10).pow(quantityScale);
    if (scaledUnit % den != BigInt.zero) {
      throw ProblemException(
        ProblemCode.validationInvalid,
        'BC-ENV-46: quantityConversion is not exact at quantityScale=$quantityScale',
      );
    }
  }
}

```
### `billium/packages/contracts-dart/lib/src/codec.dart`
```
import 'dart:convert';

import 'package:crypto/crypto.dart';

import 'envelope.dart';
import 'generated/envelopes.g.dart';
import 'generated/problem_codes.g.dart';
import 'generated/spec_data.g.dart' as spec_data;
import 'jcs.dart';
import 'money.dart';
import 'p4_wire.dart';
import 'problem.dart';
import 'problem_exception.dart';
import 'schema_validator.dart';
import 'spec.dart';

/// Strict decode and canonical encode of the envelopes of the spec revision, plus the digest of.
final class Codec {
  /// Creates a codec, optionally pinned to explicitly negotiated client capabilities and spec revision.
  const Codec({this.supportedSchemas, String? specRevision})
    : specRevision = specRevision ?? spec_data.specRevision;

  /// Creates a codec pinned to a specific spec revision.
  factory Codec.forRevision(
    String revision, {
    List<String>? supportedSchemas,
  }) => Codec(supportedSchemas: supportedSchemas, specRevision: revision);

  final List<String>? supportedSchemas;
  final String specRevision;

  /// Returns the P4 usage/rating units supported by [specRevision].
  List<String> supportedUnits() {
    final defs =
        schemasForRevision(
              specRevision,
            )['urn:billium:spec:$specRevision:common/defs.json']!
            as Map<String, Object?>;
    final p4Unit =
        (defs[r'$defs']! as Map<String, Object?>)['p4Unit']!
            as Map<String, Object?>;
    return List<String>.unmodifiable(
      (p4Unit['enum']! as List<Object?>).cast<String>(),
    );
  }

  /// Decodes a JSON text. Checks run in order: JSON syntax, `schema`, fields, amounts (BC-ENV-03).
  ///
  /// Throws [ProblemException] `billium.validation.invalid`, `billium.schema.unsupported` or
  /// `billium.money.scale_invalid`.
  Envelope decode(String json) {
    final value = parseJson(json);
    if (value is! Map || value['schema'] is! String) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'an envelope is an object with a string schema',
      );
    }
    final raw = value.cast<String, Object?>();
    final schema = raw['schema']! as String;
    if (supportedSchemas != null && !supportedSchemas!.contains(schema)) {
      throw const ProblemException(
        ProblemCode.schemaUnsupported,
        'Schema is outside the pinned client capabilities',
      );
    }
    final entry = envelopeRegistryForRevision(specRevision)[schema];
    if (entry == null) {
      throw ProblemException(
        ProblemCode.schemaUnsupported,
        "schema '$schema' is not in the revision",
      );
    }

    if (schema == 'billium.event.v2' &&
        raw['eventContractRevision'] != 'events-2026-10-v2') {
      throw const ProblemException(
        ProblemCode.schemaUnsupported,
        'unknown pinned event catalog',
      );
    }
    final problem = SchemaValidator(schemasForRevision(specRevision))
        .check(entry.schemaId, raw);
    if (problem != null) {
      throw ProblemException(problem, 'the object does not match $schema');
    }
    if (p4Schemas.contains(schema)) {
      validateP4Wire(raw, specRevision: specRevision);
      for (final child in raw.values) {
        if (child is Map && child.containsKey('schema')) {
          decode(canonicalizeValue(child));
        }
      }
    }

    final effect = schema == 'payment.effect.outcome.v1'
        ? raw
        : (schema == 'billium.event.v2' ? raw['payload'] : null);
    if (effect is Map &&
        effect['operationRef'] == effect['originalOperationRef']) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'effect operationRef must differ from its root',
      );
    }
    if (schema == 'billium.event.v2' &&
        effect is Map &&
        (raw['sellerRef'] != effect['sellerRef'] ||
            raw['aggregateRef'] != effect['operationRef'] ||
            raw['revision'] != effect['revision'])) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'effect envelope identity differs from its payload',
      );
    }
    final repair = schema == 'billium.event.v3' ? raw['payload'] : null;
    if (repair is Map && raw['aggregateRef'] != repair['repairRef']) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'repair envelope aggregateRef differs from its payload',
      );
    }
    final noEffect = schema == 'billium.event.v4' ? raw['payload'] : null;
    if (noEffect is Map &&
        (raw['aggregateRef'] != noEffect['operationRef'] ||
            raw['revision'] != noEffect['revision'])) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'certified no-effect envelope identity differs from its payload',
      );
    }
    final variant = entry.variants.firstWhere(
      (candidate) =>
          candidate.requires == null || raw.containsKey(candidate.requires),
      orElse: () => entry.variants.first,
    );
    final member = variant.digestMember;
    if (variant.verifyDigest &&
 
...[TRUNCATED at 5000 chars, total size=8401]...

```
### `billium/packages/contracts-dart/lib/src/envelope.dart`
```
/// A validated envelope of the spec revision.
///
/// [raw] is the received JSON object (unknown optional members of open envelopes included); treat it as
/// read-only. The typed members come from the generated subclasses.
abstract base class Envelope {
  /// Creates an envelope over [raw] with its [schema] name.
  Envelope({required this.raw, required this.schema});

  /// The received object.
  final Map<String, Object?> raw;

  /// The schema name, for example `payment.execute.v1`.
  final String schema;
}

```
### `billium/packages/contracts-dart/lib/src/fields.dart`
```
import 'generated/problem_codes.g.dart';
import 'money.dart';
import 'problem_exception.dart';

/// Typed member access for the generated envelope classes; the object already passed the schema.
String requireString(Map<String, Object?> raw, String key) =>
    optionalString(raw, key) ?? (throw _missing(key));

String? optionalString(Map<String, Object?> raw, String key) {
  final value = raw[key];
  if (value == null) return null;
  return value is String ? value : throw _wrongType(key, 'string');
}

int requireInt(Map<String, Object?> raw, String key) =>
    optionalInt(raw, key) ?? (throw _missing(key));

int? optionalInt(Map<String, Object?> raw, String key) {
  final value = raw[key];
  if (value == null) return null;
  return value is int ? value : throw _wrongType(key, 'integer');
}

Money requireMoney(Map<String, Object?> raw, String key) =>
    optionalMoney(raw, key) ?? (throw _missing(key));

Money? optionalMoney(Map<String, Object?> raw, String key) {
  final value = raw[key];
  return value == null ? null : Money.fromWire(value);
}

Map<String, Object?> requireObject(Map<String, Object?> raw, String key) =>
    optionalObject(raw, key) ?? (throw _missing(key));

Map<String, Object?>? optionalObject(Map<String, Object?> raw, String key) {
  final value = raw[key];
  if (value == null) return null;
  return value is Map ? value.cast() : throw _wrongType(key, 'object');
}

List<Object?> requireList(Map<String, Object?> raw, String key) =>
    optionalList(raw, key) ?? (throw _missing(key));

List<Object?>? optionalList(Map<String, Object?> raw, String key) {
  final value = raw[key];
  if (value == null) return null;
  return value is List ? value.cast<Object?>() : throw _wrongType(key, 'array');
}

bool requireBool(Map<String, Object?> raw, String key) =>
    optionalBool(raw, key) ?? (throw _missing(key));

bool? optionalBool(Map<String, Object?> raw, String key) {
  final value = raw[key];
  if (value == null) return null;
  return value is bool ? value : throw _wrongType(key, 'boolean');
}

ProblemException _missing(String key) => ProblemException(
  ProblemCode.validationInvalid,
  "member '$key' is required",
);

ProblemException _wrongType(String key, String type) => ProblemException(
  ProblemCode.validationInvalid,
  "member '$key' must be $type",
);

```
### `billium/packages/contracts-dart/lib/src/generated/currencies.g.dart`
```
// dart format off
// Generated by scripts/spec/export-dart.py from specs/versions/0.2.0/currencies.json. Do not edit.

/// Fraction digits of the minor unit by ISO 4217 code.
const Map<String, int> currencyScales = {
  'AED': 2,
  'AFN': 2,
  'ALL': 2,
  'AMD': 2,
  'AOA': 2,
  'ARS': 2,
  'AUD': 2,
  'AWG': 2,
  'AZN': 2,
  'BAM': 2,
  'BBD': 2,
  'BDT': 2,
  'BHD': 3,
  'BIF': 0,
  'BMD': 2,
  'BND': 2,
  'BOB': 2,
  'BOV': 2,
  'BRL': 2,
  'BSD': 2,
  'BTN': 2,
  'BWP': 2,
  'BYN': 2,
  'BZD': 2,
  'CAD': 2,
  'CDF': 2,
  'CHE': 2,
  'CHF': 2,
  'CHW': 2,
  'CLF': 4,
  'CLP': 0,
  'CNY': 2,
  'COP': 2,
  'COU': 2,
  'CRC': 2,
  'CUP': 2,
  'CVE': 2,
  'CZK': 2,
  'DJF': 0,
  'DKK': 2,
  'DOP': 2,
  'DZD': 2,
  'EGP': 2,
  'ERN': 2,
  'ETB': 2,
  'EUR': 2,
  'FJD': 2,
  'FKP': 2,
  'GBP': 2,
  'GEL': 2,
  'GHS': 2,
  'GIP': 2,
  'GMD': 2,
  'GNF': 0,
  'GTQ': 2,
  'GYD': 2,
  'HKD': 2,
  'HNL': 2,
  'HTG': 2,
  'HUF': 2,
  'IDR': 2,
  'ILS': 2,
  'INR': 2,
  'IQD': 3,
  'IRR': 2,
  'ISK': 0,
  'JMD': 2,
  'JOD': 3,
  'JPY': 0,
  'KES': 2,
  'KGS': 2,
  'KHR': 2,
  'KMF': 0,
  'KPW': 2,
  'KRW': 0,
  'KWD': 3,
  'KYD': 2,
  'KZT': 2,
  'LAK': 2,
  'LBP': 2,
  'LKR': 2,
  'LRD': 2,
  'LSL': 2,
  'LYD': 3,
  'MAD': 2,
  'MDL': 2,
  'MGA': 2,
  'MKD': 2,
  'MMK': 2,
  'MNT': 2,
  'MOP': 2,
  'MRU': 2,
  'MUR': 2,
  'MVR': 2,
  'MWK': 2,
  'MXN': 2,
  'MXV': 2,
  'MYR': 2,
  'MZN': 2,
  'NAD': 2,
  'NGN': 2,
  'NIO': 2,
  'NOK': 2,
  'NPR': 2,
  'NZD': 2,
  'OMR': 3,
  'PAB': 2,
  'PEN': 2,
  'PGK': 2,
  'PHP': 2,
  'PKR': 2,
  'PLN': 2,
  'PYG': 0,
  'QAR': 2,
  'RON': 2,
  'RSD': 2,
  'RUB': 2,
  'RWF': 0,
  'SAR': 2,
  'SBD': 2,
  'SCR': 2,
  'SDG': 2,
  'SEK': 2,
  'SGD': 2,
  'SHP': 2,
  'SLE': 2,
  'SOS': 2,
  'SRD': 2,
  'SSP': 2,
  'STN': 2,
  'SVC': 2,
  'SYP': 2,
  'SZL': 2,
  'THB': 2,
  'TJS': 2,
  'TMT': 2,
  'TND': 3,
  'TOP': 2,
  'TRY': 2,
  'TTD': 2,
  'TWD': 2,
  'TZS': 2,
  'UAH': 2,
  'UGX': 0,
  'USD': 2,
  'USN': 2,
  'UYI': 0,
  'UYU': 2,
  'UYW': 4,
  'UZS': 2,
  'VED': 2,
  'VES': 2,
  'VND': 0,
  'VUV': 0,
  'WST': 2,
  'XAD': 2,
  'XAF': 0,
  'XCD': 2,
  'XCG': 2,
  'XOF': 0,
  'XPF': 0,
  'YER': 2,
  'ZAR': 2,
  'ZMW': 2,
  'ZWG': 2,
};

```
### `billium/packages/contracts-dart/lib/src/generated/envelopes.g.dart`
```
// dart format off
// Generated by scripts/spec/export-dart.py from specs/versions/0.2.0/schema/**. Do not edit.

import '../envelope.dart';
import '../fields.dart';
import '../money.dart';

/// Builders of the envelope classes by class name, for the registry.
const Map<String, Envelope Function(Map<String, Object?>)> envelopeBuilders = {
  'ExecutePayment': ExecutePayment.fromRaw,
  'AuthorizePayment': AuthorizePayment.fromRaw,
  'CapturePayment': CapturePayment.fromRaw,
  'VoidAuthorization': VoidAuthorization.fromRaw,
  'ExecutionStatus': ExecutionStatus.fromRaw,
  'RequestRefund': RequestRefund.fromRaw,
  'CancelOperation': CancelOperation.fromRaw,
  'FindOperation': FindOperation.fromRaw,
  'FindResult': FindResult.fromRaw,
  'PaymentAdmission': PaymentAdmission.fromRaw,
  'PaymentOutcome': PaymentOutcome.fromRaw,
  'PaymentObservation': PaymentObservation.fromRaw,
  'ReallocatePayment': ReallocatePayment.fromRaw,
  'UsageFact': UsageFact.fromRaw,
  'UsageReceipt': UsageReceipt.fromRaw,
  'PrepareObligation': PrepareObligation.fromRaw,
  'EnsureBillingOccurrence': EnsureBillingOccurrence.fromRaw,
  'AuthorizeCollection': AuthorizeCollection.fromRaw,
  'BilliumQuery': BilliumQuery.fromRaw,
  'PaymentStatus': PaymentStatus.fromRaw,
  'DueObligations': DueObligations.fromRaw,
  'EventEnvelope': EventEnvelope.fromRaw,
  'PaymentEffectOutcome': PaymentEffectOutcome.fromRaw,
  'EventCatalog': EventCatalog.fromRaw,
  'EventEnvelopeV2': EventEnvelopeV2.fromRaw,
  'ExecutionRepairEvent': ExecutionRepairEvent.fromRaw,
  'ExecutionCertifiedNoEffectEvent': ExecutionCertifiedNoEffectEvent.fromRaw,
  'FeedSelection': FeedSelection.fromRaw,
  'FeedPage': FeedPage.fromRaw,
  'FeedBootstrap': FeedBootstrap.fromRaw,
  'MetricVersion': MetricVersion.fromRaw,
  'UsageFactV2': UsageFactV2.fromRaw,
  'UsageReceiptV2': UsageReceiptV2.fromRaw,
  'AggregateSnapshot': AggregateSnapshot.fromRaw,
  'QuantitySnapshot': QuantitySnapshot.fromRaw,
  'PriceVersion': PriceVersion.fromRaw,
  'CommercialPeriod': CommercialPeriod.fromRaw,
  'RatedBasis': RatedBasis.fromRaw,
  'EnsureBillingOccurrenceV2': EnsureBillingOccurrenceV2.fromRaw,
  'PrepareObligationV2': PrepareObligationV2.fromRaw,
  'NoChargeReceipt': NoChargeReceipt.fromRaw,
  'FindReceipt': FindReceipt.fromRaw,
  'ReceiptResult': ReceiptResult.fromRaw,
  'Capabilities': Capabilities.fromRaw,
  'CapabilitiesV2': CapabilitiesV2.fromRaw,
  'AllocationReceiptResult': AllocationReceiptResult.fromRaw,
  'ObservationCustody': ObservationCustody.fromRaw,
  'CommandReceipt': CommandReceipt.fromRaw,
  'FeedOpen': FeedOpen.fromRaw,
  'FeedRead': FeedRead.fromRaw,
  'FeedBootstrapRequest': FeedBootstrapRequest.fromRaw,
  'FeedBootstrapAck': FeedBootstrapAck.fromRaw,
  'ObligationView': ObligationView.fromRaw,
  'InvoiceView': InvoiceView.fromRaw,
  'AllocationQuery': AllocationQuery.fromRaw,
  'RefundAuthorization': RefundAuthorization.fromRaw,
  'ExternalImport': ExternalImport.fromRaw,
  'ExternalImportManifest': ExternalImportManifest.fromRaw,
  'ExternalImportPreview': ExternalImportPreview.fromRaw,
};

/// `payment.execute.v1`.
final class ExecutePayment extends Envelope {
  static const String schemaName = 'payment.execute.v1';

  ExecutePayment({
    required super.raw,
    required this.commandKey,
    required this.installationRef,
    required this.environment,
    required this.sellerRef,
    required this.operationRef,
    required this.operationKind,
    required this.source,
    required this.executionProfile,
    required this.routingEpoch,
    required this.merchantAccountRef,
    required this.money,
    required this.bindingRevision,
    required this.requestedAt,
    this.digest,
    this.returnContextRef,
  }) : super(schema: schemaName);

  /// Builds the typed envelope from an object that passed the schema of the revision.
  factory ExecutePayment.fromRaw(Map<String, Object?> raw) => ExecutePayment(
        raw: raw,
        commandKey: requireString(raw, 'commandKey'),
        installationRef: requireString(raw, 'installationRef'),
        environment: requireString(raw, 'environment'),
        sellerRef: requireString(raw, 'sellerRef'),
        operationRef: requireString(raw, 'operationRef'),
        operationKind: requireString(raw, 'operationKind'),
        source: requireObject(raw, 'source'),
        executionProfile: requireString(raw, 'executionProfile'),
        routingEpoch: requireInt(raw, 'routingEpoch'),
        merchantAccountRef: requireString(raw, 'merchantAccountRef'),
        money: requireMoney(raw, 'money'),
        bindingRevision: requireString(raw, 'bindingRevision'),
        requestedAt: requireString(raw, 'requestedAt'),
        digest: optionalString(raw, 'digest'),
        returnContextRef: optionalString(raw, 'returnContextRef'),
      );

  final String commandKey;
  final String installationRef;
  final String environment;
  final String sellerRef;
  final String operationRef;
  final String operationKind;
  final Map<String, Object?> 
...[TRUNCATED at 5000 chars, total size=103231]...

```
### `billium/packages/contracts-dart/lib/src/generated/problem_codes.g.dart`
```
// dart format off
// Generated by scripts/spec/export-dart.py from specs/versions/0.2.0/problem-codes.json. Do not edit.

/// Problem codes of the revision with their registry entry: category, retryable, sameKey and receipt policy.
enum ProblemCode {
  validationInvalid('billium.validation.invalid', 'validation', false, true, 'none'),
  schemaUnsupported('billium.schema.unsupported', 'schema', false, true, 'none'),
  moneyScaleInvalid('billium.money.scale_invalid', 'money', false, true, 'none'),
  moneyCurrencyMismatch('billium.money.currency_mismatch', 'money', false, true, 'none'),
  authDenied('billium.auth.denied', 'auth', false, true, 'none'),
  idempotencyConflict('billium.idempotency.conflict', 'idempotency', false, false, 'none'),
  idempotencyInFlight('billium.idempotency.in_flight', 'idempotency', true, true, 'none'),
  keyExpired('billium.key.expired', 'key', false, false, 'none'),
  recoveryRequired('billium.recovery.required', 'recovery', false, true, 'none'),
  lookupUnavailable('billium.lookup.unavailable', 'lookup', true, true, 'none'),
  refundCapacityExceeded('billium.refund.capacity_exceeded', 'refund', false, false, 'stored'),
  operationNotCancellable('billium.operation.not_cancellable', 'operation', false, false, 'stored'),
  observationParked('billium.observation.parked', 'observation', true, true, 'none'),
  observationConflict('billium.observation.conflict', 'observation', false, false, 'stored'),
  usageConflict('billium.usage.conflict', 'usage', false, false, 'none'),
  policyUnknown('billium.policy.unknown', 'policy', false, false, 'stored'),
  invoiceFrozen('billium.invoice.frozen', 'invoice', false, false, 'stored'),
  allocationReallocationRequired('billium.allocation.reallocation_required', 'allocation', false, false, 'stored'),
  installationQuarantined('billium.installation.quarantined', 'installation', false, true, 'none'),
  transportUnavailable('billium.transport.unavailable', 'transport', true, true, 'none'),
  allocationExceedsOpen('billium.allocation.exceeds_open', 'allocation', false, false, 'stored'),
  allocationExceedsAvailable('billium.allocation.exceeds_available', 'allocation', false, false, 'stored'),
  invoiceTransitionInvalid('billium.invoice.transition_invalid', 'invoice', false, false, 'stored'),
  referenceUnknown('billium.reference.unknown', 'reference', true, true, 'none'),
  capabilityUnsupported('billium.capability.unsupported', 'capability', false, true, 'none'),
  captureCapacityExceeded('billium.capture.capacity_exceeded', 'capture', false, false, 'stored'),
  authorizationCapacityExceeded('billium.authorization.capacity_exceeded', 'authorization', false, false, 'stored'),
  operationFinancialHold('billium.operation.financial_hold', 'operation', false, false, 'stored'),
  lookupAmbiguous('billium.lookup.ambiguous', 'lookup', false, true, 'none'),
  moduleUnavailable('billium.module.unavailable', 'module', false, true, 'none'),
  authUnauthenticated('billium.auth.unauthenticated', 'auth', false, true, 'none');

  const ProblemCode(
    this.value,
    this.category,
    this.retryable,
    this.sameKey,
    this.receipt,
  );

  /// The wire code, for example `billium.validation.invalid`.
  final String value;
  final String category;
  final bool retryable;
  final bool sameKey;
  /// `stored` or `none`.
  final String receipt;

  /// The code for a wire value, or null when the registry has none.
  static ProblemCode? tryParse(String value) {
    for (final code in values) {
      if (code.value == value) return code;
    }
    return null;
  }
}

```
### `billium/packages/contracts-dart/lib/src/generated/spec_data.g.dart`
```
// dart format off
// Generated by scripts/spec/export-dart.py from specs/versions/0.2.0/revision.lock.json. Do not edit.

/// The revision the package implements.
const String specRevision = '2026-12';

/// Supported spec revisions.
const List<String> supportedSpecRevisions = ['2026-10', '2026-12'];

/// Lock hashes by spec revision.
const Map<String, String> specRevisionHashes = {
  '2026-10': 'sha256:224975f07c97b8793498f4aec142bdd4aa2be29c3bded382853d0b7fa845a0ad',
  '2026-12': 'sha256:852f019a75f61652efc119060941dd71e1c67bfea3509aca47778bd5a48400a2',
};

/// Every schema of the revision by `$id` (JSON).
const String schemasJson = r'''{"urn:billium:spec:2026-12:allocation/reallocate.v1.json":{"$id":"urn:billium:spec:2026-12:allocation/reallocate.v1.json","additionalProperties":false,"properties":{"commandKey":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/commandKey"},"digest":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/digest"},"environment":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/ref"},"installationRef":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/ref"},"mode":{"enum":["credit_note","reversal"]},"paymentRef":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/ref"},"policyVersion":{"type":"string","pattern":"^[a-z_]+/[0-9]+$"},"schema":{"const":"allocation.reallocate.v1"},"sellerRef":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/ref"}},"required":["schema","commandKey","installationRef","environment","sellerRef","paymentRef","policyVersion","mode"],"type":"object"},"urn:billium:spec:2026-12:capabilities/capabilities.v1.json":{"$id":"urn:billium:spec:2026-12:capabilities/capabilities.v1.json","type":"object","required":["schema","installationRef","environment","specRevision","specHash","serverApiVersion","acceptedCommandSchemas","producedResponseSchemas","eventSchemas","enabledModules","moduleApiVersions","features","effects","limits","lookupCompletenessPolicyRef","catalogs","selectionMode","digest"],"properties":{"schema":{"const":"billium.capabilities.v1"},"installationRef":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/ref"},"environment":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/ref"},"specRevision":{"type":"string","pattern":"^[0-9]{4}-[0-9]{2}$"},"specHash":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/digest"},"serverApiVersion":{"const":"1"},"acceptedCommandSchemas":{"type":"array","items":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/envelopeName"}},"producedResponseSchemas":{"type":"array","items":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/envelopeName"}},"eventSchemas":{"type":"array","items":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/envelopeName"}},"enabledModules":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["module","apiVersion"],"properties":{"module":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/ref"},"apiVersion":{"type":"string","minLength":1}}}},"moduleApiVersions":{"type":"object","additionalProperties":{"type":"string","minLength":1}},"features":{"type":"object","additionalProperties":false,"required":["charge","refund","find","receipt","document","execution"],"properties":{"charge":{"type":"boolean"},"refund":{"type":"boolean"},"find":{"type":"boolean"},"receipt":{"type":"boolean"},"document":{"type":"boolean"},"execution":{"type":"boolean"}}},"effects":{"type":"object","additionalProperties":false,"required":["sale","authorize","capture","voidAuthorization","cancel"],"properties":{"sale":{"type":"boolean"},"authorize":{"type":"boolean"},"capture":{"type":"boolean"},"voidAuthorization":{"type":"boolean"},"cancel":{"type":"boolean"}}},"limits":{"type":"object","additionalProperties":false,"required":["maxBodyBytes","maxDepth"],"properties":{"maxBodyBytes":{"type":"integer","minimum":1,"maximum":9007199254740991},"maxDepth":{"type":"integer","minimum":1,"maximum":9007199254740991}}},"lookupCompletenessPolicyRef":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/ref"},"catalogs":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["eventContractRevision","envelopeSchema","eventTypes"],"properties":{"eventContractRevision":{"type":"string","minLength":1},"envelopeSchema":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/envelopeName"},"eventTypes":{"type":"array","minItems":1,"items":{"type":"string","minLength":1}}}}},"selectionMode":{"const":"explicit"},"digest":{"$ref":"urn:billium:spec:2026-12:common/defs.json#/$defs/digest"}}},"urn:billium:spec:2026-12:capabilities/capabilities.v2.json":{"$id":"urn:billium:spec:2026-12:capabilities/capabilities.v2.json","type":"object","additionalProperties":false,"required":["schema","installationRef","environment","specRevision","specHash","supportedSpecRevisions","supportedUnits","usageIngressSchemas","ratingStrategyVersions","serverApiVersion","acceptedCommandSchemas","producedResponseSchemas","ev
...[TRUNCATED at 5000 chars, total size=415020]...

```
### `billium/packages/contracts-dart/lib/src/jcs.dart`
```
import 'dart:convert';

import 'generated/problem_codes.g.dart';
import 'problem_exception.dart';

const _maxSafe = 9007199254740991;

/// RFC 8785 canonical JSON for strings, integers, booleans, null, lists and maps.
///
/// Doubles and integers outside the exact IEEE 754 range are refused (BC-ID-16): `jsonEncode` escapes
/// strings differently from RFC 8785, so the serializer is written here.
String canonicalizeValue(Object? value) {
  final buffer = StringBuffer();
  _write(buffer, value);
  return buffer.toString();
}

void _write(StringBuffer out, Object? value) {
  switch (value) {
    case null:
      out.write('null');
    case bool():
      out.write(value ? 'true' : 'false');
    case int():
      if (value.abs() > _maxSafe) {
        throw ProblemException(
          ProblemCode.validationInvalid,
          'integer $value is outside the exact IEEE 754 range',
        );
      }
      out.write(value);
    case String():
      _string(out, value);
    case List<Object?>():
      out.write('[');
      for (var i = 0; i < value.length; i++) {
        if (i > 0) out.write(',');
        _write(out, value[i]);
      }
      out.write(']');
    case Map<Object?, Object?>():
      // String.compareTo compares UTF-16 code units, which is the order RFC 8785 asks for.
      final keys = [for (final key in value.keys) key as String]..sort();
      out.write('{');
      for (var i = 0; i < keys.length; i++) {
        if (i > 0) out.write(',');
        _string(out, keys[i]);
        out.write(':');
        _write(out, value[keys[i]]);
      }
      out.write('}');
    default:
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'a JSON number that is not an integer cannot be canonicalized',
      );
  }
}

void _string(StringBuffer out, String value) {
  out.write('"');
  final units = value.codeUnits;
  for (var i = 0; i < units.length; i++) {
    final unit = units[i];
    if (unit >= 0xD800 && unit <= 0xDBFF) {
      final paired =
          i + 1 < units.length &&
          units[i + 1] >= 0xDC00 &&
          units[i + 1] <= 0xDFFF;
      if (!paired) throw _notUtf8();
      out.writeCharCode(unit);
      out.writeCharCode(units[++i]);
      continue;
    }
    if (unit >= 0xDC00 && unit <= 0xDFFF) throw _notUtf8();
    switch (unit) {
      case 0x22:
        out.write(r'\"');
      case 0x5C:
        out.write(r'\\');
      case 0x08:
        out.write(r'\b');
      case 0x0C:
        out.write(r'\f');
      case 0x0A:
        out.write(r'\n');
      case 0x0D:
        out.write(r'\r');
      case 0x09:
        out.write(r'\t');
      case < 0x20:
        out.write('\\u${unit.toRadixString(16).padLeft(4, '0')}');
      default:
        out.writeCharCode(unit);
    }
  }
  out.write('"');
}

ProblemException _notUtf8() => const ProblemException(
  ProblemCode.validationInvalid,
  'a string is not valid Unicode',
);

/// Parses JSON text; a syntax error is `billium.validation.invalid`.
Object? parseJson(String text) {
  try {
    return jsonDecode(text);
  } on FormatException catch (error) {
    throw ProblemException(
      ProblemCode.validationInvalid,
      'invalid JSON: ${error.message}',
    );
  }
}

```
### `billium/packages/contracts-dart/lib/src/money.dart`
```
import 'generated/currencies.g.dart';
import 'generated/problem_codes.g.dart';
import 'problem_exception.dart';

final _int64Max = BigInt.parse('9223372036854775807');
final _int64Min = BigInt.parse('-9223372036854775808');

/// An ISO 4217 currency and the number of fraction digits of its minor unit.
final class Currency {
  const Currency._(this.code, this.scale);

  /// The currency [code] of the spec revision.
  ///
  /// Throws [ProblemException] `billium.money.scale_invalid` for a code outside the revision's table.
  factory Currency.of(String code) {
    final scale = currencyScales[code];
    if (scale == null) {
      throw ProblemException(
        ProblemCode.moneyScaleInvalid,
        "unknown currency '$code'",
      );
    }
    return Currency._(code, scale);
  }

  /// The three-letter code.
  final String code;

  /// The number of fraction digits of the minor unit.
  final int scale;

  @override
  bool operator ==(Object other) =>
      other is Currency && other.code == code && other.scale == scale;

  @override
  int get hashCode => Object.hash(code, scale);

  @override
  String toString() => code;
}

/// A sum of money in minor units of one currency; the wire form is a string amount in major units.
///
/// The minor amount is a [BigInt] inside the int64 range: no `int` or `double` carries money.
final class Money {
  /// Creates a sum; throws [ProblemException] `billium.validation.invalid` outside int64.
  Money(this.minor, this.currency) {
    if (minor > _int64Max || minor < _int64Min) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'the amount is outside the int64 range of minor units',
      );
    }
  }

  /// Parses a MoneyWire object.
  ///
  /// Throws [ProblemException] `billium.money.scale_invalid` for a form violation and
  /// `billium.validation.invalid` beyond int64.
  factory Money.fromWire(Object? wire) {
    if (wire is! Map) {
      throw const ProblemException(
        ProblemCode.moneyScaleInvalid,
        'MoneyWire must be an object',
      );
    }
    if (wire.length != 2 ||
        !wire.containsKey('amount') ||
        !wire.containsKey('currency')) {
      throw const ProblemException(
        ProblemCode.moneyScaleInvalid,
        'MoneyWire has exactly amount and currency',
      );
    }
    final amount = wire['amount'];
    final currency = wire['currency'];
    if (amount is! String) {
      throw const ProblemException(
        ProblemCode.moneyScaleInvalid,
        'amount must be a JSON string',
      );
    }
    if (currency is! String) {
      throw const ProblemException(
        ProblemCode.moneyScaleInvalid,
        'currency must be a string',
      );
    }
    return Money.parse(amount, currency);
  }

  /// Parses an [amount] string in the scale of [currency].
  factory Money.parse(String amount, String currency) {
    final unit = Currency.of(currency);
    final pattern = unit.scale == 0
        ? RegExp(r'^-?(0|[1-9][0-9]*)$')
        : RegExp('^-?(0|[1-9][0-9]*)\\.[0-9]{${unit.scale}}\$');
    if (!pattern.hasMatch(amount)) {
      throw ProblemException(
        ProblemCode.moneyScaleInvalid,
        "amount '$amount' does not match the scale of ${unit.code}",
      );
    }
    final negative = amount.startsWith('-');
    final digits = amount.replaceAll('-', '').replaceAll('.', '');
    final minor = BigInt.parse(digits);
    if (negative && minor == BigInt.zero) {
      throw const ProblemException(
        ProblemCode.moneyScaleInvalid,
        'negative zero is not allowed',
      );
    }
    return Money(negative ? -minor : minor, unit);
  }

  /// The amount in minor units.
  final BigInt minor;

  /// The currency.
  final Currency currency;

  /// The amount in major units as the wire string.
  String get amount {
    var digits = minor.abs().toString();
    final scale = currency.scale;
    if (scale > 0) {
      digits = digits.padLeft(scale + 1, '0');
      digits =
          '${digits.substring(0, digits.length - scale)}.${digits.substring(digits.length - scale)}';
    }
    return minor.isNegative ? '-$digits' : digits;
  }

  /// The MoneyWire object.
  Map<String, String> toWire() => {'amount': amount, 'currency': currency.code};

  @override
  bool operator ==(Object other) =>
      other is Money && other.minor == minor && other.currency == currency;

  @override
  int get hashCode => Object.hash(minor, currency);

  @override
  String toString() => '$amount ${currency.code}';
}

```
### `billium/packages/contracts-dart/lib/src/money_math.dart`
```
import 'generated/problem_codes.g.dart';
import 'money.dart';
import 'problem_exception.dart';
import 'rounding_mode.dart';

/// Money arithmetic without floats: [BigInt] intermediates and int64 results (BC-MW-09, BC-MW-10).
abstract interface class MoneyMath {
  /// The package implementation.
  const factory MoneyMath() = _BigIntMoneyMath;

  /// Adds two sums of one currency.
  ///
  /// Throws `billium.money.currency_mismatch`, or `billium.validation.invalid` beyond int64.
  Money add(Money a, Money b);

  /// Largest-remainder allocation: the parts sum to the total, in the order of [ratios] (BC-MW-15, BC-MW-16).
  ///
  /// [ratios] are non-negative integer strings with at least one positive; anything else throws
  /// `billium.validation.invalid`.
  List<Money> allocate(Money total, List<Object?> ratios);

  /// Rounds a decimal string with any number of fraction digits to the scale of [currency] (BC-MW-17).
  Money round(String value, Currency currency, RoundingMode mode);
}

final class _BigIntMoneyMath implements MoneyMath {
  const _BigIntMoneyMath();

  @override
  Money add(Money a, Money b) {
    if (a.currency != b.currency) {
      throw ProblemException(
        ProblemCode.moneyCurrencyMismatch,
        '${a.currency.code} and ${b.currency.code} cannot be added',
      );
    }
    return Money(a.minor + b.minor, a.currency);
  }

  @override
  List<Money> allocate(Money total, List<Object?> ratios) {
    final weights = _parseRatios(ratios);
    final sum = weights.fold(BigInt.zero, (a, b) => a + b);
    final amount = total.minor.abs();
    final bases = <BigInt>[];
    final remainders = <BigInt>[];
    for (final weight in weights) {
      final scaled = amount * weight;
      bases.add(scaled ~/ sum);
      remainders.add(scaled % sum);
    }
    var left = amount - bases.fold(BigInt.zero, (a, b) => a + b);
    final order = List<int>.generate(weights.length, (i) => i)
      ..sort((a, b) {
        final byRemainder = remainders[b].compareTo(remainders[a]);
        return byRemainder != 0 ? byRemainder : a.compareTo(b);
      });
    for (final index in order) {
      if (left == BigInt.zero) break;
      if (weights[index] == BigInt.zero) continue;
      bases[index] += BigInt.one;
      left -= BigInt.one;
    }
    return [
      for (final part in bases)
        Money(total.minor.isNegative ? -part : part, total.currency),
    ];
  }

  @override
  Money round(String value, Currency currency, RoundingMode mode) {
    final match = RegExp(r'^(-?)(0|[1-9][0-9]*)(?:\.([0-9]+))?$')
        .firstMatch(value);
    if (match == null) {
      throw ProblemException(
        ProblemCode.validationInvalid,
        "'$value' is not a decimal string",
      );
    }
    final fraction = match.group(3) ?? '';
    final unscaled = BigInt.parse('${match.group(2)}$fraction');
    final shift = fraction.length - currency.scale;
    var rounded = unscaled;
    if (shift < 0) {
      rounded = unscaled * BigInt.from(10).pow(-shift);
    } else if (shift > 0) {
      final divisor = BigInt.from(10).pow(shift);
      rounded = unscaled ~/ divisor;
      final twice = (unscaled % divisor) * BigInt.two;
      final half = twice.compareTo(divisor);
      final up =
          half > 0 ||
          half == 0 && (mode == RoundingMode.halfUp || rounded.isOdd);
      if (up) rounded += BigInt.one;
    }
    return Money(match.group(1) == '-' ? -rounded : rounded, currency);
  }

  List<BigInt> _parseRatios(List<Object?> ratios) {
    if (ratios.isEmpty) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'ratios must be a non-empty list',
      );
    }
    final pattern = RegExp(r'^(0|[1-9][0-9]*)$');
    final weights = <BigInt>[];
    for (final ratio in ratios) {
      if (ratio is! String || !pattern.hasMatch(ratio)) {
        throw const ProblemException(
          ProblemCode.validationInvalid,
          'a ratio must be a non-negative integer string',
        );
      }
      weights.add(BigInt.parse(ratio));
    }
    if (weights.every((weight) => weight == BigInt.zero)) {
      throw const ProblemException(
        ProblemCode.validationInvalid,
        'at least one ratio must be positive',
      );
    }
    return weights;
  }
}

```
### `billium/packages/contracts-dart/lib/src/p4_wire.dart`
```
import 'capabilities_negotiator.dart';
import 'generated/problem_codes.g.dart';
import 'generated/spec_data.g.dart' as spec_data;
import 'money.dart';
import 'problem_exception.dart';

// BC-ENV-33..46: cross-field wire validation, without financial/calendar calculation.
const p4Schemas = {
  'usage.metric.v1',
  'usage.fact.v2',
  'usage.receipt.v2',
  'usage.aggregate.v1',
  'usage.quantity.v1',
  'rating.price.v1',
  'period.commercial.v1',
  'rating.basis.v1',
  'occurrence.ensure.v2',
  'obligation.prepare.v2',
  'occurrence.no_charge.v1',
};

const _tokenQuantitySchemas = {
  'usage.quantity.v1',
  'usage.aggregate.v1',
  'rating.basis.v1',
};

void validateP4Wire(
  Map<String, Object?> value, {
  String specRevision = spec_data.specRevision,
}) {
  _walk(value);
  final schema = value['schema'];
  if (specRevision == '2026-10') {
    _require(value['unit'] != 'token', 'token unit is unsupported in 2026-10');
    final strategy = value['strategy'];
    if (strategy is Map &&
        strategy['id'] == 'per_unit' &&
        strategy['version'] == 2) {
      _require(false, 'per_unit@2 is unsupported in 2026-10');
    }
  } else {
    const negotiator = CapabilitiesNegotiator();
    if (value['unit'] == 'token') {
      if (schema == 'usage.fact.v2') {
        final factValue = value['value'];
        if (factValue is Map && factValue['kind'] == 'decimal') {
          final quantity = factValue['quantity'];
          _require(
            quantity is String,
            'BC-ENV-45: token quantity must be string',
          );
          negotiator.validateTokenQuantity('token', quantity! as String);
        }
      } else if (_tokenQuantitySchemas.contains(schema)) {
        final quantity = value['quantity'];
        _require(
          quantity is String,
          'BC-ENV-45: token quantity must be string',
        );
        negotiator.validateTokenQuantity('token', quantity! as String);
      }
    }
    if (schema == 'rating.price.v1' && value['strategy'] is Map) {
      final strategy = value['strategy']! as Map;
      if (strategy['id'] == 'per_unit' && strategy['version'] == 2) {
        final conversion = strategy['quantityConversion'];
        _require(
          conversion is Map,
          'BC-ENV-46: per_unit@2 requires quantityConversion',
        );
        final convMap = conversion! as Map;
        final numerator = convMap['numerator'];
        final denominator = convMap['denominator'];
        final quantityScale = convMap['quantityScale'];
        _require(
          numerator is String && denominator is String && quantityScale is int,
          'BC-ENV-46: invalid quantityConversion parameters',
        );
        negotiator.validatePerUnitV2Conversion(
          numerator: numerator! as String,
          denominator: denominator! as String,
          quantityScale: quantityScale! as int,
        );
      }
    }
  }
  if (value['schema'] == 'period.commercial.v1') {
    _instant('${value['localStart']}Z');
    _instant('${value['localEnd']}Z');
  }
  if (value['schema'] == 'usage.aggregate.v1') {
    final completeness = value['completeness']! as Map;
    if (completeness['status'] == 'final') {
      _require(
        _instant(
              completeness['watermark'] as String,
            ).compareTo(_instant((value['window']! as Map)['end'] as String)) >=
            0,
        'final watermark precedes window end',
      );
    }
  }
  if (value['schema'] == 'usage.fact.v2' && value['correction'] is Map) {
    _require(
      ((value['correction']! as Map)['supersedesRevision'] as int) <
          (value['revision']! as int),
      'correction must supersede an earlier revision',
    );
  }
  final period = value['period'];
  if (period is Map) {
    _require(
      value['sellerRef'] == period['sellerRef'],
      'period seller mismatch',
    );
    if (value.containsKey('componentRef')) {
      _require(
        value['componentRef'] == period['componentRef'],
        'period component mismatch',
      );
      final interval = value['interval']! as Map;
      final other = period['interval']! as Map;
      _require(
        interval['start'] == other['start'] && interval['end'] == other['end'],
        'period interval mismatch',
      );
    }
    final attribution = value['attribution'];
    if (attribution is Map) {
      _require(
        attribution['componentRef'] == period['componentRef'] &&
            attribution['agreementRef'] == period['agreementRef'] &&
            attribution['agreementRevision'] == period['agreementRevision'],
        'period attribution mismatch',
      );
    }
  }
  final basis = value['ratedBasis'];
  if (basis is Map) {
    _require(value['sellerRef'] == basis['sellerRef'], 'basis seller mismatch');
  }
  if (value['schema'] == 'rating.basis.v1' &&
      (value['quantityEvidence']! as Map)['kind'] == 'fixed') {
    _require(value['quantity'] == '1', 'fixed quantity must be one');
  }
  if (value['schema'] == 'rating.basis.v1' && value['c
...[TRUNCATED at 5000 chars, total size=8575]...

```
### `billium/packages/contracts-dart/lib/src/problem.dart`
```
import 'generated/problem_codes.g.dart';

/// A decoded problem object (RFC 9457) whose registry members match the code's entry.
final class Problem {
  /// Creates a problem.
  const Problem({
    required this.code,
    required this.title,
    this.detail,
    this.type,
    this.status,
    this.instance,
  });

  /// The registered code.
  final ProblemCode code;

  /// The short summary.
  final String title;

  /// The occurrence-specific explanation.
  final String? detail;

  /// The problem type URI.
  final String? type;

  /// The HTTP status.
  final int? status;

  /// The occurrence URI.
  final String? instance;
}

```
### `billium/packages/contracts-dart/lib/src/problem_exception.dart`
```
import 'generated/problem_codes.g.dart';

/// Every refusal of decode and money operations: a registered problem code and a diagnostic detail.
final class ProblemException implements Exception {
  /// Creates the exception for [problem]; [detail] is diagnostic and never compared.
  const ProblemException(this.problem, [this.detail = '']);

  /// The registered code.
  final ProblemCode problem;

  /// What was wrong, for logs.
  final String detail;

  @override
  String toString() =>
      detail.isEmpty ? problem.value : '${problem.value}: $detail';
}

```
### `billium/packages/contracts-dart/lib/src/rounding_mode.dart`
```
/// Rounding modes of `money.round` by name (BC-MW-18).
enum RoundingMode {
  /// Half goes to the even neighbour.
  halfEven('HALF_EVEN'),

  /// Half goes away from zero.
  halfUp('HALF_UP');

  const RoundingMode(this.value);

  /// The wire name.
  final String value;

  /// The mode for a wire name, or null for an unknown name.
  static RoundingMode? tryParse(String value) {
    for (final mode in values) {
      if (mode.value == value) return mode;
    }
    return null;
  }
}

```
### `billium/packages/contracts-dart/lib/src/schema_validator.dart`
```
import 'generated/problem_codes.g.dart';
import 'generated/currencies.g.dart';
import 'money.dart';
import 'problem_exception.dart';

const _moneyDocument = 'common/money-wire.json';
const _totalDefinition = 'common/defs.json#/\$defs/operationTotal';
const _ignored = {r'$id', r'$defs', 'then', 'else'};

/// Validates decoded JSON against the schemas of the revision, using the keyword subset they use; any
/// other keyword throws [UnsupportedError], never a silent pass.
///
/// Money nodes and operation totals do not fail the field stage: their violation is deferred so that decode
/// reports it after the other fields (BC-ENV-03, BC-MW-07).
final class SchemaValidator {
  /// Creates a validator over [documents], the schemas by `$id`.
  SchemaValidator(this._documents);

  final Map<String, Object?> _documents;
  ProblemCode? _deferred;

  /// The code decode must raise for [instance], or null when it is valid.
  ProblemCode? check(String documentId, Object? instance) {
    _deferred = null;
    final document = _documents[documentId];
    if (document == null) throw ArgumentError('unknown schema $documentId');
    if (!_valid(instance, _schema(document), documentId, null)) {
      return ProblemCode.validationInvalid;
    }
    return _deferred;
  }

  bool _valid(
    Object? instance,
    Map<String, Object?> schema,
    String document,
    Map<String, Object?>? parent,
  ) {
    for (final MapEntry(key: keyword, value: argument) in schema.entries) {
      if (_ignored.contains(keyword)) continue;
      final ok = switch (keyword) {
        r'$ref' => _reference(instance, argument as String, document, parent),
        'type' => _type(instance, argument),
        'const' => instance == argument,
        'enum' => _list(argument).contains(instance),
        'pattern' =>
          instance is! String || RegExp(argument as String).hasMatch(instance),
        'minLength' =>
          instance is! String || instance.runes.length >= (argument as int),
        'minimum' => instance is! num || instance >= (argument as num),
        'maximum' => instance is! num || instance <= (argument as num),
        'minItems' => instance is! List || instance.length >= (argument as int),
        'items' =>
          instance is! List ||
              instance.every(
                (item) => _valid(item, _schema(argument), document, null),
              ),
        'required' =>
          !_isObject(instance) ||
              _list(argument)
                  .every((name) => (instance as Map).containsKey(name)),
        'properties' =>
          !_isObject(instance) ||
              _properties(
                instance as Map<String, Object?>,
                _schema(argument),
                document,
              ),
        'additionalProperties' =>
          !_isObject(instance) ||
              _additional(
                instance as Map<String, Object?>,
                argument,
                schema,
                document,
              ),
        'minProperties' =>
          !_isObject(instance) || (instance as Map).length >= (argument as int),
        'allOf' => _list(
          argument,
        ).every((item) => _valid(instance, _schema(item), document, parent)),
        'anyOf' => _list(
          argument,
        ).any((item) => _branch(instance, _schema(item), document, parent)),
        'oneOf' => _one(instance, _list(argument), document, parent),
        'not' => !_isolated(instance, _schema(argument), document, parent),
        'if' => _conditional(instance, schema, document, parent),
        _ => throw UnsupportedError('unsupported schema keyword $keyword'),
      };
      if (!ok) return false;
    }
    return true;
  }

  bool _reference(
    Object? instance,
    String reference,
    String document,
    Map<String, Object?>? parent,
  ) {
    final hash = reference.indexOf('#');
    final target = hash < 0 ? reference : reference.substring(0, hash);
    final pointer = hash < 0 ? '' : reference.substring(hash + 1);
    final targetDocument = target.isEmpty ? document : target;
    Object? node = _documents[targetDocument];
    if (node == null) throw ArgumentError('unknown schema $targetDocument');
    for (final part in pointer.split('/').where((part) => part.isNotEmpty)) {
      node = node is Map && node.containsKey(part)
          ? node[part]
          : throw ArgumentError('bad pointer $reference');
    }
    final schema = _schema(node);

    final entersMoney =
        targetDocument.endsWith(_moneyDocument) &&
        !document.endsWith(_moneyDocument);
    if (entersMoney) return _money(instance, schema, targetDocument, parent);
    if ('$targetDocument#$pointer'.endsWith(_totalDefinition)) {
      return _total(instance, parent);
    }
    return _valid(instance, schema, targetDocument, parent);
  }

  bool _money(
    Object? instance,
    Map<String, Object?> schema,
    String document,
    Map<String, Object?>? parent,
  ) {
    try {
      Money.fromWire(instance);
    } on Prob
...[TRUNCATED at 5000 chars, total size=9074]...

```
### `billium/packages/contracts-dart/lib/src/spec.dart`
```
import 'dart:convert';

import 'generated/problem_codes.g.dart';
import 'generated/spec_data.g.dart';
import 'problem_exception.dart';

/// Every schema of the default revision by `$id`.
final Map<String, Object?> schemas = schemasByRevision[specRevision]!;

/// Envelope registry of the default revision by schema name.
final Map<String, EnvelopeEntry> envelopeRegistry =
    envelopeRegistryByRevision[specRevision]!;

/// Every schema by spec revision and `$id`.
final Map<String, Map<String, Object?>> schemasByRevision = {
  for (final entry in schemasJsonByRevision.entries)
    entry.key: _object(jsonDecode(entry.value)),
};

/// Envelope registry by spec revision and schema name.
final Map<String, Map<String, EnvelopeEntry>> envelopeRegistryByRevision = {
  for (final entry in envelopeRegistryJsonByRevision.entries)
    entry.key: {
      for (final regEntry in _object(jsonDecode(entry.value)).entries)
        regEntry.key: EnvelopeEntry._(_object(regEntry.value)),
    },
};

/// Returns the schema map for [revision] or throws `billium.schema.unsupported`.
Map<String, Object?> schemasForRevision(String revision) {
  final found = schemasByRevision[revision];
  if (found == null) {
    throw ProblemException(
      ProblemCode.schemaUnsupported,
      "spec revision '$revision' is not supported",
    );
  }
  return found;
}

/// Returns the envelope registry for [revision] or throws `billium.schema.unsupported`.
Map<String, EnvelopeEntry> envelopeRegistryForRevision(String revision) {
  final found = envelopeRegistryByRevision[revision];
  if (found == null) {
    throw ProblemException(
      ProblemCode.schemaUnsupported,
      "spec revision '$revision' is not supported",
    );
  }
  return found;
}

/// One schema of the envelope registry.
final class EnvelopeEntry {
  EnvelopeEntry._(Map<String, Object?> data)
    : schemaId = data['schemaId']! as String,
      variants = [
        for (final variant in data['variants']! as List<Object?>)
          EnvelopeVariant._(_object(variant)),
      ];

  /// The `$id` of the schema document.
  final String schemaId;

  /// Candidates in order: the first whose `requires` member is present (or has none) wins.
  final List<EnvelopeVariant> variants;
}

/// An envelope class a schema can decode into.
final class EnvelopeVariant {
  EnvelopeVariant._(Map<String, Object?> data)
    : className = data['class']! as String,
      digestMember = data['digestMember']! as String,
      verifyDigest = data['verifyDigest']! as bool,
      requires = data['requires'] as String?;

  /// The generated class name.
  final String className;

  /// The member left out of the digest: `digest`, or `contentDigest` of the observation.
  final String digestMember;

  /// Whether a carried digest must equal the computed one (closed command envelopes).
  final bool verifyDigest;

  /// A member whose presence selects this variant.
  final String? requires;
}

Map<String, Object?> _object(Object? value) => (value! as Map).cast();

```
### `billium/packages/contracts-dart/pubspec.yaml`
```
name: billium_contracts
description: Billium contracts v1 client (types and codecs; never a money writer).
version: 0.1.0
publish_to: none

environment:
  sdk: ^3.13.0

billium:
  spec_rev: "2026-12"

dependencies:
  crypto: ^3.0.0

dev_dependencies:
  lints: ^6.0.0
  test: ^1.25.0

```
### `billium/packages/contracts-dart/test/codec_test.dart`
```
import 'dart:convert';

import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

const _execute =
    '{"schema":"payment.execute.v1","commandKey":"0b6f2c1e-6d1a-4a44-9a51-3f0c6f2f7a10","operationRef":"op-1","operationKind":"charge","source":{"context":"commerz","orderRef":"ord-1","intentRef":"int-1"},"installationRef":"inst-1","environment":"test","executionProfile":"remote-billium","routingEpoch":1,"sellerRef":"seller-1","merchantAccountRef":"ma-1","money":{"amount":"1490.00","currency":"RUB"},"bindingRevision":"sha256:00","requestedAt":"2026-10-17T12:00:00Z"}';

/// [base] with [changes] applied; a null value removes the member.
String envelope(String base, Map<String, Object?> changes) {
  final data = (jsonDecode(base) as Map).cast<String, Object?>();
  changes.forEach((key, value) {
    if (value == null) {
      data.remove(key);
    } else {
      data[key] = value;
    }
  });
  return jsonEncode(data);
}

ProblemCode decodeRefusal(String json) {
  try {
    const Codec().decode(json);
  } on ProblemException catch (error) {
    return error.problem;
  }
  fail('expected a ProblemException');
}

void main() {
  const codec = Codec();

  test('decodes a command into its typed envelope', () {
    final execute = codec.decode(_execute);
    expect(execute, isA<ExecutePayment>());
    execute as ExecutePayment;
    expect(execute.schema, 'payment.execute.v1');
    expect(execute.commandKey, '0b6f2c1e-6d1a-4a44-9a51-3f0c6f2f7a10');
    expect(execute.routingEpoch, 1);
    expect(execute.money.minor, BigInt.from(149000));
    expect(execute.digest, isNull);
    expect(execute.returnContextRef, isNull);
  });

  test('accepts the digest of the canonical form and refuses another', () {
    final digest = codec.digestJson(_execute);
    expect(
      (codec.decode(
        envelope(_execute, {'digest': digest}),
      ) as ExecutePayment).digest,
      digest,
    );
    expect(
      decodeRefusal(envelope(_execute, {'digest': 'sha256:${'0' * 64}'})),
      ProblemCode.validationInvalid,
    );
  });

  test('picks the find request or response by the status member', () {
    const request =
        '{"schema":"payment.find.v1","installationRef":"i","environment":"test","sellerRef":"s","operationRef":"op-1"}';
    const absent =
        '{"schema":"payment.find.v1","operationRef":"op-1","status":"absent","absenceCertificate":{"scope":"retention"}}';
    expect(codec.decode(request), isA<FindOperation>());
    expect(codec.decode(absent), isA<FindResult>());
  });

  test('keeps unknown optional members of an open envelope and refuses them on a command', () {
    final outcome =
        '{"schema":"payment.outcome.v1","operationRef":"op-1","revision":3,"status":"succeeded","money":{"amount":"1490.00","currency":"RUB"},"capturedTotal":"1490.00","refundedTotal":"0.00","bindingRevision":"sha256:00","sellerRef":"s","merchantAccountRef":"ma-1","providerEvidenceRef":"ev-1","occurredAt":"2026-10-17T12:03:41Z","digest":"sha256:${'a' * 64}","future":{"x":1}}';
    final decoded = codec.decode(outcome);
    expect(decoded, isA<PaymentOutcome>());
    expect(codec.encode(decoded), contains('"future":{"x":1}'));
    expect(
      decodeRefusal(envelope(_execute, {'future': 1})),
      ProblemCode.validationInvalid,
    );
  });

  test('reports the first failed stage: syntax, schema, fields, amounts', () {
    expect(decodeRefusal('{'), ProblemCode.validationInvalid);
    expect(decodeRefusal('[]'), ProblemCode.validationInvalid);
    expect(decodeRefusal('{"schema":7}'), ProblemCode.validationInvalid);
    expect(
      decodeRefusal(
        envelope(_execute, {'schema': 'payment.execute.v2', 'money': null}),
      ),
      ProblemCode.schemaUnsupported,
    );
    expect(
      decodeRefusal(
        envelope(_execute, {
          'money': {'amount': '1490.0', 'currency': 'RUB'},
          'sellerRef': null,
        }),
      ),
      ProblemCode.validationInvalid,
    );
    expect(
      decodeRefusal(
        envelope(_execute, {
          'money': {'amount': '1490.0', 'currency': 'RUB'},
        }),
      ),
      ProblemCode.moneyScaleInvalid,
    );
    expect(
      decodeRefusal(
        envelope(_execute, {
          'money': {'amount': '0.00', 'currency': 'RUB'},
        }),
      ),
      ProblemCode.validationInvalid,
    );
  });

  test('refuses an integer member outside the exact IEEE 754 range', () {
    expect(
      decodeRefusal(
        _execute.replaceFirst(
          '"routingEpoch":1',
          '"routingEpoch":9007199254740992',
        ),
      ),
      ProblemCode.validationInvalid,
    );
    expect(
      codec.decode(
        _execute.replaceFirst(
          '"routingEpoch":1',
          '"routingEpoch":9007199254740991',
        ),
      ),
      isA<ExecutePayment>(),
    );
  });

  test('checks outcome totals against the scale of the money currency', () {
    final outcome =
        '{"schema":"payment.outcome.v1","operationRef":"op-1","revision":3,
...[TRUNCATED at 5000 chars, total size=7002]...

```
### `billium/packages/contracts-dart/test/contract_shape_test.dart`
```
import 'dart:convert';
import 'dart:io';

import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

void main() {
  test('has no double in lib', () {
    final offenders = [
      for (final file in Directory(
        'lib',
      ).listSync(recursive: true).whereType<File>())
        if (file.path.endsWith('.dart') &&
            RegExp(
              r'\bdouble\b',
            ).hasMatch(file.readAsStringSync().replaceAll(RegExp(r'//.*'), '')))
          file.path,
    ];
    expect(offenders, isEmpty);
  });

  test('declares the revision the pubspec declares', () {
    final pubspec = File('pubspec.yaml').readAsStringSync();
    expect(pubspec, contains('spec_rev: "$specRevision"'));
  });

  test('lists the problem codes in the order and with the metadata of the registry', () {
    final index = jsonDecode(
      File('../../specs/versions/index.json').readAsStringSync(),
    ) as Map<String, Object?>;
    final versions = (index['versions']! as Map<String, Object?>)
        .cast<String, String>();
    expect(versions.values, unorderedEquals(supportedSpecRevisions));
    for (final version in versions.keys) {
      final registry = (jsonDecode(
        File('../../specs/versions/$version/problem-codes.json')
            .readAsStringSync(),
      ) as List<Object?>).cast<Map<String, Object?>>();
      final cases = [
        for (final code in ProblemCode.values)
          {
            'code': code.value,
            'category': code.category,
            'retryable': code.retryable,
            'sameKey': code.sameKey,
            'receipt': code.receipt,
          },
      ];
      final expected = [
        for (final entry in registry)
          {for (final key in cases.first.keys) key: entry[key]},
      ];
      expect(cases, expected);
    }
  });

  test('imports nothing from the package internals in the public library', () {
    final library = File('lib/billium_contracts.dart').readAsStringSync();
    expect(RegExp(r"export 'src/").allMatches(library), isNotEmpty);
    expect(library, isNot(contains('import ')));
  });
}

```
### `billium/packages/contracts-dart/test/event_feed_codec_test.dart`
```
import 'dart:convert';
import 'dart:io';

import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

void main() {
  final root = Directory('../../fixtures/vectors');
  final files = [
    for (final directory in [
      'event/v2',
      'event/repair',
      'event/certified-no-effect',
      'payment/effects',
      'feed',
    ])
      ...Directory('${root.path}/$directory').listSync().whereType<File>(),
    File('${root.path}/event/envelope/event-type-unknown.json'),
  ];
  const codec = Codec();
  final legacyRevisionCodec = Codec.forRevision('2026-10');
  for (final file in files) {
    final vector = jsonDecode(file.readAsStringSync()) as Map;
    final vectorId = vector['id'] as String;
    test('EVT-07 $vectorId', () {
      final json = vector['script'][0]['args']['json_text'] as String;
      final expected = vector['expect'][0] as Map;
      if (expected.containsKey('error')) {
        for (final targetCodec in [codec, legacyRevisionCodec]) {
          expect(
            () => targetCodec.decode(json),
            throwsA(
              isA<ProblemException>().having(
                (e) => e.problem.value,
                'code',
                expected['error']['code'],
              ),
            ),
          );
        }
      } else {
        for (final targetCodec in [codec, legacyRevisionCodec]) {
          final value = targetCodec.decode(json);
          expect(value.schema, expected['ok']['schema']);
          expect(targetCodec.digestOf(value), expected['ok']['digest']);
          expect(targetCodec.encode(value), targetCodec.canonicalizeJson(json));
        }
      }
    });
  }
  test('pinned old consumer rejects v2 and preserves v1 bytes', () {
    const old = Codec(supportedSchemas: ['billium.event.v1']);
    final current = jsonDecode(
      File('${root.path}/event/v2/valid.json').readAsStringSync(),
    ) as Map;
    expect(
      () => old.decode(current['script'][0]['args']['json_text'] as String),
      throwsA(
        isA<ProblemException>().having(
          (e) => e.problem,
          'code',
          ProblemCode.schemaUnsupported,
        ),
      ),
    );
    final vector = jsonDecode(
      File('${root.path}/event/envelope/valid.json').readAsStringSync(),
    ) as Map;
    final json = vector['script'][0]['args']['json_text'] as String;
    expect(old.digestOf(old.decode(json)), vector['expect'][0]['ok']['digest']);
    expect(old.encode(old.decode(json)), codec.encode(codec.decode(json)));
  });
  test('exposes typed repair envelopes only to capable clients', () {
    const repairCodec = Codec(supportedSchemas: ['billium.event.v3']);
    const old = Codec(
      supportedSchemas: ['billium.event.v1', 'billium.event.v2'],
    );
    final vector = jsonDecode(
      File('${root.path}/event/repair/valid.json').readAsStringSync(),
    ) as Map;
    final json = vector['script'][0]['args']['json_text'] as String;
    final event = repairCodec.decode(json) as ExecutionRepairEvent;
    expect(event.eventType, 'execution.repair_recorded.v1');
    expect(event.eventContractRevision, 'events-2026-11-v3');
    expect(event.aggregateRef, event.payload['repairRef']);
    expect(event.digest, vector['expect'][0]['ok']['digest']);
    expect(repairCodec.encode(event), json);
    expect(
      () => old.decode(json),
      throwsA(
        isA<ProblemException>().having(
          (e) => e.problem,
          'code',
          ProblemCode.schemaUnsupported,
        ),
      ),
    );
  });
  test(
    'exposes typed certified no-effect events to capable direct clients',
    () {
      const direct = Codec(supportedSchemas: ['billium.event.v4']);
      const legacy = Codec(
        supportedSchemas: [
          'billium.event.v1',
          'billium.event.v2',
          'billium.event.v3',
        ],
      );
      final vector = jsonDecode(
        File('${root.path}/event/certified-no-effect/valid.json')
            .readAsStringSync(),
      ) as Map;
      final json = vector['script'][0]['args']['json_text'] as String;
      final event = direct.decode(json) as ExecutionCertifiedNoEffectEvent;
      expect(event.eventType, 'payment.certified_no_effect.v1');
      expect(event.eventContractRevision, 'events-2026-11-v4');
      expect(event.installationRef, 'installation-a');
      expect(event.environment, 'test');
      expect(event.aggregateRef, event.payload['operationRef']);
      expect(event.revision, event.payload['revision']);
      expect(event.digest, vector['expect'][0]['ok']['digest']);
      expect(direct.encode(event), json);
      expect(
        () => legacy.decode(json),
        throwsA(
          isA<ProblemException>().having(
            (e) => e.problem,
            'code',
            ProblemCode.schemaUnsupported,
          ),
        ),
      );

      final pageVector = jsonDecode(
        File('${root.path}/feed/v1-page-valid.json').readAsStringSync(),
      ) as Map;
      final page = jsonDecode(
        pageVec
...[TRUNCATED at 5000 chars, total size=6519]...

```
### `billium/packages/contracts-dart/test/identities_test.dart`
```
import 'dart:convert';
import 'dart:io';

import 'package:billium_contracts/billium_contracts.dart';
import 'package:billium_contracts/src/generated/envelopes.g.dart'
    show envelopeBuilders;
import 'package:test/test.dart';

List<String> snapshot(String kind) => (jsonDecode(
  File('../../specs/identities/snapshots/$kind.json').readAsStringSync(),
) as List<Object?>).cast<String>();

void main() {
  test('matches the problem-code snapshot', () {
    final codes = [for (final code in ProblemCode.values) code.value]..sort();
    expect(codes, snapshot('problem-code'));
  });

  test('matches the type-map for envelope classes', () {
    final map = (jsonDecode(
      File('../../specs/type-map.json').readAsStringSync(),
    ) as List<Object?>).cast<Map<String, Object?>>();
    final classes = [
      for (final entry in map)
        if (entry['schema'] != null) entry['dart']! as String,
    ]..sort();
    expect(envelopeBuilders.keys.toList()..sort(), classes);
  });

  test('matches the spec-revision snapshot', () {
    expect(snapshot('spec-revision'), supportedSpecRevisions);
    expect(supportedSpecRevisions, containsAll(['2026-10', '2026-12']));
    expect(specRevision, '2026-12');
  });
}

```
### `billium/packages/contracts-dart/test/jcs_test.dart`
```
import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

void main() {
  const codec = Codec();

  test('sorts keys by UTF-16 code units, numeric-looking keys as text', () {
    expect(
      codec.canonicalizeJson(
        r'{"￠":1,"😀":2,"é":3,"a":4,"B":5,"10":6,"9":7,"":8}',
      ),
      '{"":8,"10":6,"9":7,"B":5,"a":4,"é":3,"😀":2,"￠":1}',
    );
  });

  test('keeps empty objects and empty lists apart', () {
    expect(codec.canonicalizeJson('{"o":{},"a":[]}'), '{"a":[],"o":{}}');
  });

  test(
    'escapes control characters in lowercase hex and leaves the solidus alone',
    () {
      expect(
        codec.canonicalizeJson(r'["\u000f\u001F\u007f\/ \"\\"]'),
        '["\\u000f\\u001f\u007f/ \\"\\\\"]',
      );
    },
  );

  test('canonicalizes a decoded value like the same JSON text', () {
    expect(
      codec.canonicalize({
        'b': [1, 2],
        'a': null,
      }),
      codec.canonicalizeJson('{"b":[1,2],"a":null}'),
    );
  });

  for (final text in [
    '{"a":1.5}',
    '{"a":1.0}',
    '[1e2]',
    '[9007199254740993]',
    '[-9007199254740992]',
    '[18446744073709551616]',
    '{"a":',
  ]) {
    test('refuses $text', () {
      expect(
        () => codec.canonicalizeJson(text),
        throwsA(
          isA<ProblemException>().having(
            (e) => e.problem,
            'problem',
            ProblemCode.validationInvalid,
          ),
        ),
      );
    });
  }

  test('refuses an unpaired surrogate', () {
    expect(
      () => codec.canonicalize('\ud800'),
      throwsA(isA<ProblemException>()),
    );
  });

  test('keeps the digest of the worked example of', () {
    const json =
        '{"schema":"payment.execute.v1","commandKey":"0b6f2c1e-6d1a-4a44-9a51-3f0c6f2f7a10","operationRef":"op-1","operationKind":"charge","source":{"context":"commerz","orderRef":"ord-1","intentRef":"int-1"},"installationRef":"inst-1","environment":"test","executionProfile":"remote-billium","routingEpoch":1,"sellerRef":"seller-1","merchantAccountRef":"ma-1","money":{"amount":"1490.00","currency":"RUB"},"bindingRevision":"sha256:00","requestedAt":"2026-10-17T12:00:00Z"}';
    expect(
      codec.digestJson(json),
      'sha256:4e51ca0273f40946bfc6ada7f414e9fd8d6228786142c0391070fa51132f4b52',
    );
  });

  test('leaves a nested digest member in place', () {
    expect(
      codec.digestJson('{"outer":{"digest":"x"},"digest":"y"}'),
      codec.digestJson('{"outer":{"digest":"x"}}'),
    );
  });
}

```
### `billium/packages/contracts-dart/test/ledger_additions_test.dart`
```
import 'dart:convert';
import 'dart:io';

import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

Map<String, Object?> readVector(String path) =>
    (jsonDecode(File(path).readAsStringSync()) as Map).cast();

void main() {
  const codec = Codec();
  const root = '../../fixtures/vectors/';
  final paths = [
    for (final file in Directory('${root}allocation/reallocate').listSync())
      if (file is File && file.path.endsWith('.json')) file.path,
    for (final name in [
      'allocation-exceeds_open',
      'allocation-exceeds_available',
      'invoice-transition_invalid',
      'reference-unknown',
    ])
      '${root}errors/codes/decode-$name.json',
  ]..sort();
  final refusal = isA<ProblemException>().having(
    (error) => error.problem,
    'problem',
    ProblemCode.validationInvalid,
  );

  for (final path in paths) {
    final vector = readVector(path);
    test('ledger addition ${vector['id']}', () {
      final step = ((vector['script'] as List).single as Map);
      final json = (step['args'] as Map)['json_text'] as String;
      final expected = ((vector['expect'] as List).single as Map);
      if (expected.containsKey('error')) {
        expect(() => codec.decode(json), throwsA(refusal));
        return;
      }
      final ok = expected['ok'] as Map;
      if (step['op'] == 'envelope.decode') {
        final decoded = codec.decode(json);
        expect(decoded, isA<ReallocatePayment>());
        final command = decoded as ReallocatePayment;
        final input = jsonDecode(json) as Map;
        expect(command.schema, ok['schema']);
        expect(codec.digestOf(command), ok['digest']);
        expect(command.paymentRef, input['paymentRef']);
        expect(command.policyVersion, input['policyVersion']);
        expect(command.mode, input['mode']);
        expect(command.digest, input['digest']);
        return;
      }
      final code = codec.decodeProblem(json).code;
      expect({
        'code': code.value,
        'category': code.category,
        'retryable': code.retryable,
        'sameKey': code.sameKey,
        'receipt': code.receipt,
      }, ok);
      final wrong = (jsonDecode(json) as Map).cast<String, Object?>();
      wrong['receipt'] = code.receipt == 'stored' ? 'none' : 'stored';
      expect(() => codec.decodeProblem(jsonEncode(wrong)), throwsA(refusal));
    });
  }

  test(
    'requires every reallocation member and validates key and policy syntax',
    () {
      final vector = readVector(
        '${root}allocation/reallocate/valid-reversal.json',
      );
      final step = ((vector['script'] as List).single as Map);
      final base = (jsonDecode(
        (step['args'] as Map)['json_text'] as String,
      ) as Map).cast<String, Object?>();
      final invalid = [
        for (final member in base.keys)
          Map<String, Object?>.of(base)..remove(member),
        for (final policy in [
          'refund',
          'Refund/1',
          'refund/v1',
          'refund/1/2',
          '',
        ])
          {...base, 'policyVersion': policy},
        {...base, 'commandKey': 'not-a-uuid'},
      ];
      for (final input in invalid) {
        expect(() => codec.decode(jsonEncode(input)), throwsA(refusal));
      }
    },
  );
}

```
### `billium/packages/contracts-dart/test/ledger_read_shapes_test.dart`
```
import 'dart:convert';
import 'dart:io';

import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

void main() {
  const codec = Codec();
  const root = '../../fixtures/vectors/query/read';
  final files = Directory(root).listSync().whereType<File>().where((file) {
    final name = file.uri.pathSegments.last;
    return name.startsWith('payment-status-') ||
        name.startsWith('due-obligations-') ||
        name == 'due-parameters-on-existing-query.json';
  }).toList()..sort((a, b) => a.path.compareTo(b.path));

  for (final file in files) {
    final vector = jsonDecode(file.readAsStringSync()) as Map;
    test('ledger read shape ${vector['id']}', () {
      final step = ((vector['script'] as List).single as Map);
      final json = (step['args'] as Map)['json_text'] as String;
      final expected = ((vector['expect'] as List).single as Map);
      if (expected.containsKey('error')) {
        expect(
          () => codec.decode(json),
          throwsA(
            isA<ProblemException>().having(
              (error) => error.problem.value,
              'code',
              (expected['error'] as Map)['code'],
            ),
          ),
        );
        return;
      }
      final decoded = codec.decode(json);
      expect(decoded.schema, (expected['ok'] as Map)['schema']);
      switch (decoded.schema) {
        case 'ledger.payment_status.v1':
          expect(decoded, isA<PaymentStatus>());
        case 'ledger.due_obligations.v1':
          expect(decoded, isA<DueObligations>());
        default:
          expect(decoded, isA<BilliumQuery>());
      }
      expect(codec.encode(decoded), codec.canonicalizeJson(json));
    });
  }

  for (final name in ['payment-status-current', 'payment-status-unapplied']) {
    test('refuses unsafe projection $name', () {
      final vector =
          jsonDecode(File('$root/$name.json').readAsStringSync()) as Map;
      final step = ((vector['script'] as List).single as Map);
      final input =
          jsonDecode((step['args'] as Map)['json_text'] as String) as Map;
      final result = input['result'] as Map;
      if (name == 'payment-status-current') {
        result.remove('billingAccountRef');
      } else {
        (result['spendable'] as Map)['amount'] = '1.00';
      }
      expect(
        () => codec.decode(jsonEncode(input)),
        throwsA(
          isA<ProblemException>().having(
            (error) => error.problem,
            'problem',
            ProblemCode.validationInvalid,
          ),
        ),
      );
    });
  }

  test('keeps exceptional actual facts separate from last applied totals', () {
    final vector = jsonDecode(
      File('$root/payment-status-held.json').readAsStringSync(),
    ) as Map;
    final step = ((vector['script'] as List).single as Map);
    final decoded = codec.decode(
      (step['args'] as Map)['json_text'] as String,
    ) as PaymentStatus;
    final result = decoded.result;
    expect(
      ((result['observed'] as Map)['refundedTotal'] as Map)['amount'],
      '140.00',
    );
    final applied = result['applied'] as Map;
    expect((applied['capturedTotal'] as Map)['amount'], '100.00');
    expect((applied['refundedTotal'] as Map)['amount'], '70.00');
    expect(
      ((result['exposure'] as Map)['overRefunded'] as Map)['amount'],
      '40.00',
    );
    expect((result['financialHold'] as Map)['active'], isTrue);
    expect((result['spendable'] as Map)['amount'], '0.00');
  });
}

```
### `billium/packages/contracts-dart/test/money_test.dart`
```
import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

ProblemCode refusal(void Function() call) {
  try {
    call();
  } on ProblemException catch (error) {
    return error.problem;
  }
  fail('expected a ProblemException');
}

void main() {
  group('Money', () {
    for (final (amount, currency, minor) in [
      ('92233720368547758.07', 'RUB', '9223372036854775807'),
      ('-92233720368547758.08', 'RUB', '-9223372036854775808'),
      ('0', 'JPY', '0'),
      ('-0.001', 'KWD', '-1'),
      ('90071992547409.93', 'RUB', '9007199254740993'),
    ]) {
      test('parses and formats $amount $currency without wrapping', () {
        final money = Money.parse(amount, currency);
        expect(money.minor, BigInt.parse(minor));
        expect(money.amount, amount);
        expect(money.toWire(), {'amount': amount, 'currency': currency});
      });
    }

    for (final (amount, code) in [
      ('+1.00', ProblemCode.moneyScaleInvalid),
      ('01.00', ProblemCode.moneyScaleInvalid),
      ('1.0', ProblemCode.moneyScaleInvalid),
      ('-0.00', ProblemCode.moneyScaleInvalid),
      ('1e2', ProblemCode.moneyScaleInvalid),
      ('1.00\n', ProblemCode.moneyScaleInvalid),
      ('92233720368547758.08', ProblemCode.validationInvalid),
    ]) {
      test('refuses the amount ${amount.trim()}', () {
        expect(refusal(() => Money.parse(amount, 'RUB')), code);
      });
    }

    for (final wire in <Object?>[
      {'amount': 1.5, 'currency': 'RUB'},
      {'amount': 1, 'currency': 'JPY'},
      {'amount': '1.00', 'currency': 'RUB', 'x': 1},
      {'amount': '1.00'},
      {'amount': '1.00', 'currency': 'rub'},
      {'amount': '1.00', 'currency': 'ZZZ'},
      ['1.00', 'RUB'],
      '1.00 RUB',
      null,
    ]) {
      test('refuses the wire value $wire', () {
        expect(
          refusal(() => Money.fromWire(wire)),
          ProblemCode.moneyScaleInvalid,
        );
      });
    }

    test('decodes a MoneyWire text and refuses a number on the amount', () {
      const codec = Codec();
      expect(
        codec.decodeMoney('{"amount":"1490.00","currency":"RUB"}').minor,
        BigInt.from(149000),
      );
      expect(
        refusal(() => codec.decodeMoney('{"amount":1490.00,"currency":"RUB"}')),
        ProblemCode.moneyScaleInvalid,
      );
      expect(
        refusal(() => codec.decodeMoney('{"amount":')),
        ProblemCode.validationInvalid,
      );
    });

    test('refuses a minor amount beyond int64', () {
      expect(
        refusal(
          () => Money(BigInt.parse('9223372036854775808'), Currency.of('RUB')),
        ),
        ProblemCode.validationInvalid,
      );
    });
  });

  group('MoneyMath', () {
    const math = MoneyMath();

    test('allocates by largest remainder and always sums to the total', () {
      final total = Money.parse('-100.01', 'USD');
      for (final ratios in [
        ['1', '1', '1'],
        ['7', '0', '13', '5'],
        ['1', '1000000007'],
        ['0', '3'],
        ['340282366920938463463374607431768211456', '1'],
      ]) {
        final parts = math.allocate(total, ratios);
        expect(
          parts.fold(BigInt.zero, (sum, part) => sum + part.minor),
          total.minor,
        );
        expect(parts, hasLength(ratios.length));
      }
    });

    test('gives a zero ratio nothing, however the remainder falls', () {
      final parts = math.allocate(Money.parse('0.05', 'USD'), [
        '1',
        '0',
        '1',
        '1',
      ]);
      expect(
        [for (final part in parts) part.amount],
        ['0.02', '0.00', '0.02', '0.01'],
      );
    });

    for (final ratios in <List<Object?>>[
      [],
      ['0', '0'],
      [1, 2],
      ['1.5'],
      ['-1', '2'],
      ['01'],
      [''],
    ]) {
      test('refuses the ratios $ratios', () {
        expect(
          refusal(() => math.allocate(Money.parse('1.00', 'USD'), ratios)),
          ProblemCode.validationInvalid,
        );
      });
    }

    test('adds in one currency and refuses a mismatch or an overflow', () {
      expect(
        math.add(Money.parse('0.10', 'EUR'), Money.parse('0.20', 'EUR')).amount,
        '0.30',
      );
      expect(
        refusal(
          () =>
              math.add(Money.parse('1.00', 'EUR'), Money.parse('1.00', 'USD')),
        ),
        ProblemCode.moneyCurrencyMismatch,
      );
      expect(
        refusal(
          () => math.add(
            Money.parse('92233720368547758.07', 'EUR'),
            Money.parse('0.01', 'EUR'),
          ),
        ),
        ProblemCode.validationInvalid,
      );
    });

    for (final (value, currency, mode, expected) in [
      ('0.025', 'USD', RoundingMode.halfEven, '0.02'),
      ('0.035', 'USD', RoundingMode.halfEven, '0.04'),
      ('-0.025', 'USD', RoundingMode.halfUp, '-0.03'),
      ('1.00499999999999999999', 'USD', RoundingMode.halfUp, '1.00'),
      ('-0.001', 'USD', RoundingMode.halfUp, '0.00'),
      ('2.5', 'JPY', RoundingMod
...[TRUNCATED at 5000 chars, total size=5860]...

```
### `billium/packages/contracts-dart/test/p4_contracts_test.dart`
```
import 'dart:convert';
import 'dart:io';

import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

void main() {
  const codec = Codec();
  const root = '../../fixtures/vectors';
  for (final area in ['usage', 'rating']) {
    final files =
        Directory('$root/$area/contracts').listSync().whereType<File>().toList()
          ..sort((a, b) => a.path.compareTo(b.path));
    for (final file in files) {
      final vector = jsonDecode(file.readAsStringSync()) as Map;
      test('P4 ${vector['id']}', () {
        expect(vector['profiles'], contains('dart'));
        final step = (vector['script'] as List).single as Map;
        final json = (step['args'] as Map)['json_text'] as String;
        final expected = (vector['expect'] as List).single as Map;
        if (expected.containsKey('error')) {
          expect(
            () => codec.decode(json),
            throwsA(
              isA<ProblemException>().having(
                (e) => e.problem.value,
                'code',
                (expected['error'] as Map)['code'],
              ),
            ),
          );
          return;
        }
        final decoded = codec.decode(json);
        final ok = expected['ok'] as Map;
        expect(decoded.schema, ok['schema']);
        expect(codec.encode(decoded), codec.canonicalizeJson(json));
        final digestExpectation = ok['digest'];
        final expectedDigest = digestExpectation is Map
            ? File('../../fixtures/golden/${digestExpectation['golden']}')
                  .readAsStringSync()
                  .trimRight()
            : digestExpectation;
        expect(expectedDigest, isA<String>());
        expect(
          codec.digestOf(decoded),
          vector.containsKey('control')
              ? isNot(expectedDigest)
              : expectedDigest,
        );
        if (decoded.schema == 'usage.metric.v1') {
          expect(decoded, isA<MetricVersion>());
        }
        if (decoded.schema == 'rating.price.v1') {
          expect(decoded, isA<PriceVersion>());
        }
      });
    }
  }

  for (final set in ['obligation/prepare', 'occurrence/ensure', 'usage/fact']) {
    test('refuses unregistered v3 in $set', () {
      final vector = jsonDecode(
        File('$root/$set/schema-v3.json').readAsStringSync(),
      ) as Map;
      final step = (vector['script'] as List).single as Map;
      final expected = (vector['expect'] as List).single as Map;
      expect(
        (expected['error'] as Map)['code'],
        ProblemCode.schemaUnsupported.value,
      );
      expect(
        () => codec.decode((step['args'] as Map)['json_text'] as String),
        throwsA(
          isA<ProblemException>().having(
            (error) => error.problem,
            'code',
            ProblemCode.schemaUnsupported,
          ),
        ),
      );
    });
  }

  test('retains historical v1 usage digest', () {
    final v = jsonDecode(
      File('$root/usage/fact/valid-additive.json').readAsStringSync(),
    ) as Map;
    final step = (v['script'] as List).single as Map;
    final fact = codec.decode((step['args'] as Map)['json_text'] as String);
    expect(fact, isA<UsageFact>());
    expect(
      codec.digestOf(fact),
      ((v['expect'] as List).single as Map)['ok']['digest'],
    );
  });
}

```
### `billium/packages/contracts-dart/test/published_examples_test.dart`
```
import 'dart:io';

import 'package:billium_contracts/billium_contracts.dart';
import 'package:test/test.dart';

void main() {
  final examples = Directory('../../docs/contracts/examples')
      .listSync(recursive: true)
      .whereType<File>()
      .where((file) => file.path.endsWith('.json'))
      .toList();
  test('publishes JSON examples', () => expect(examples, isNotEmpty));

  for (final file in examples) {
    test('published envelope and its digest: ${file.path}', () {
      const codec = Codec();
      final json = file.readA

---

## 6. Точные имена физических таблиц в 18 `SchemaModule` живого `packages/erp-sdk`

### `packages/axioma_authz/lib/src/schema/authz_schema.dart`
- Extracted Table Names: `['core_organization']`
```dart
import 'package:axioma_data/axioma_data.dart';

/// Authz-owned portable tables; migrations remain on the host schema lane.
final class AuthzSchemaModule extends SchemaModule {
  /// Registers authz schema and trusted global bootstrap rows.
  AuthzSchemaModule({Iterable<SchemaSeed> seeds = const []})
    : _seeds = List.unmodifiable(seeds);
  final List<SchemaSeed> _seeds;
  @override
  String get key => 'authz';
  @override
  List<String> get dependencies => const ['core'];
  @override
  Set<String> get prefixes => const {'authz_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    SchemaTable(
      name: 'authz_role',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn(
          'version',
          StorageType.int64,
          defaultValue: 1,
        ),
        const SchemaColumn('org_id', StorageType.text, nullable: true),
        const SchemaColumn('key', StorageType.text),
        const SchemaColumn('kind', StorageType.text),
        const SchemaColumn('title', StorageType.text),
        const SchemaColumn(
          'cloned_from_role_id',
          StorageType.text,
          nullable: true,
        ),
        const SchemaColumn('status', StorageType.text),
      ],
      references: [],
      indexes: [],
    ),
    SchemaTable(
      name: 'authz_ability',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn(
          'version',
          StorageType.int64,
          defaultValue: 1,
        ),
        const SchemaColumn('key', StorageType.text),
        const SchemaColumn('source', StorageType.text),
        const SchemaColumn('resource_type', StorageType.text),
        const SchemaColumn('action', StorageType.text),
        const SchemaColumn('sensitivity', StorageType.text),
        const SchemaColumn('risk_class', StorageType.text),
        const SchemaColumn(
          'ai_forbidden',
          StorageType.boolean,
        ),
        const SchemaColumn('title', StorageType.text),
        const SchemaColumn('status', StorageType.text),
      ],
      references: [],
      indexes: [
        SchemaIndex('authz_ability_key_idx', ['key'], unique: true),
      ],
    ),
    SchemaTable(
      name: 'authz_role_ability',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn(
          'version',
          StorageType.int64,
          defaultValue: 1,
        ),
        const SchemaColumn('org_id', StorageType.text),
        const SchemaColumn('role_id', StorageType.text),
        const SchemaColumn('ability_id', StorageType.text),
        const SchemaColumn('condition_axf', StorageType.text, nullable: true),
      ],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [
        SchemaIndex('authz_role_ability_org_idx', ['org_id', 'id']),
      ],
    ),
    SchemaTable(
      name: 'authz_user_role',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn(
          'version',
          StorageType.int64,
          defaultValue: 1,
        ),
        const SchemaColumn('org_id', StorageType.text),
        const SchemaColumn('user_id', StorageType.text),
        const SchemaColumn('role_id', StorageType.text),
        const SchemaColumn('valid_from', StorageType.int64),
        const SchemaColumn('valid_to', StorageType.int64, nullable: true),
        const SchemaColumn('granted_by', StorageType.text),
        const SchemaColumn('grant_reason', StorageType.text),
      ],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [
        SchemaIndex('authz_user_role_org_idx', ['org_id', 'id']),
      ],
    ),
    SchemaTable(
      name: 'authz_policy',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn(
          'version',
     
// ...[truncated]...
```
### `packages/axioma_data/lib/src/etl/mode_migration.dart`
```dart
import 'dart:convert';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:axioma_data/src/db/axioma_database.dart' show AxiomaDatabase;
import 'package:axioma_data/src/migrations/deployment_persistence.dart';
import 'package:axioma_data/src/schema/schema_module.dart';
import 'package:axioma_utils/axioma_utils.dart';

/// Internal factory for the host's dedicated deployment capability.
ModeMigration createModeMigration(
  DeploymentPersistence store,
  AxiomaDatabase database,
) => ModeMigration._(store, database);

/// Host-installed durable migration control. Business tables keep their owners.
final class ModeMigrationSchemaModule extends SchemaModule {
  /// Declares the host-managed durable ETL control table.
  const ModeMigrationSchemaModule({this.installAt});

  /// Host forward-install position for a pre-migration-control database.
  final int? installAt;
  @override
  List<SchemaMigration> get migrations => installAt == null
      ? const []
      : [
          SchemaMigration(
            schemaVersion: installAt!,
            moduleVersion: 1,
            changes: tables.map(CreateTable.new),
          ),
        ];
  @override
  String get key => 'mode';
  @override
  List<String> get dependencies => ['core'];
  @override
  Set<String> get prefixes => {'mode_'};
  @override
  List<SchemaTable> get tables => [
    SchemaTable(
      name: 'mode_migration_run',
      columns: const [
        SchemaColumn('id', StorageType.text),
        SchemaColumn('created_at', StorageType.int64),
        SchemaColumn('org_id', StorageType.text),
        SchemaColumn('source_installation', StorageType.text),
        SchemaColumn('snapshot_digest', StorageType.text),
        SchemaColumn('snapshot', StorageType.text),
        SchemaColumn('state', StorageType.text),
        SchemaColumn('checkpoint', StorageType.text),
      ],
      primaryKey: ['id'],
    ),
  ];
}

/// Detached portable snapshot. Serialized data must pass identity/schema/hash
/// admission before target writes; the host provisions keys/attachments
/// separately.
final class MigrationSnapshot {
  MigrationSnapshot._(this._json);

  /// Validates detached transport identity and count/hash coverage.
  factory MigrationSnapshot.fromJson(Map<String, Object?> json) {
    final copy = CanonicalJson.canonicalize(json);
    final parsed = (jsonDecode(copy) as Map).cast<String, Object?>();
    if (parsed['format'] != 'mode-migration/1' ||
        parsed['tables'] is! Map ||
        parsed['manifest'] is! Map ||
        parsed['migration_id'] is! String ||
        parsed['org_id'] is! String ||
        parsed['schema'] is! String ||
        parsed['sdk'] is! String ||
        parsed['source_installation'] is! String ||
        parsed['cutoff'] is! int) {
      throw const FormatException('Invalid migration snapshot');
    }
    final tables = (parsed['tables']! as Map).cast<String, Object?>();
    final manifests = (parsed['manifest']! as Map).cast<String, Object?>();
    if (tables.length != manifests.length ||
        !tables.keys.toSet().containsAll(manifests.keys)) {
      throw const FormatException('Migration manifest coverage');
    }
    for (final e in tables.entries) {
      final rows = e.value! as List;
      final m = manifests[e.key]! as Map;
      if (m['count'] != rows.length ||
          m['sha256'] !=
              sha256Hex(utf8.encode(CanonicalJson.canonicalize(rows)))) {
        throw const FormatException('Migration count/hash mismatch');
      }
    }
    return MigrationSnapshot._(copy);
  }
  final String _json;
  late final Map<String, Object?> _data = (jsonDecode(_json) as Map)
      .cast<String, Object?>();
  late final String _digest = sha256Hex(utf8.encode(_json));

  /// Detached portable values; caller mutation cannot alter the snapshot.
  Map<String, Object?> toJson() =>
      (jsonDecode(_json) as Map).cast<String, Object?>();

  /// SHA-256 of the complete canonical snapshot envelope.
  String get digest => _digest;

  /// Durable idempotency identity of this migration.
  String get migrationId => _data['migration_id']! as String;

  /// Only tenant admitted to target staging.
  String get orgId => _data['org_id']! as String;
}

/// Durable target outcome bound to one verified snapshot.
final class MigrationReceipt {
  /// Reports the durable target state bound to the snapshot digest.
  MigrationReceipt(this.migrationId, this.digest, this.state);

  /// Durable migration identity.
  final String migrationId
// ...[truncated]...
```
### `packages/axioma_data/lib/src/jobs/durable_jobs.dart`
- Extracted Table Names: `['core_organization']`
```dart
import 'dart:async';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:axioma_data/src/jobs/work_persistence.dart';
import 'package:axioma_data/src/schema/schema_module.dart';
import 'package:axioma_utils/axioma_utils.dart';

/// Internal composition factory, deliberately excluded from the public barrel.
DurableJobStorage createDurableJobStorage(
  WorkPersistence storage,
  DurableQueueKind kind,
  UlidGenerator ids,
) => DurableJobStorage._(storage, kind, ids);

/// Finite persistence owners sharing scheduling/CAS mechanics, not domain FSMs.
enum DurableQueueKind {
  /// Serialized fiscal intent and append-only driver evidence.
  fiscal,

  /// Independent non-fiscal printer jobs.
  receipt,

  /// Deferred assistant proposals requiring fresh confirmation.
  assistant,
}

String _jobTable(DurableQueueKind kind) => switch (kind) {
  DurableQueueKind.fiscal => 'fiscal_job',
  DurableQueueKind.receipt => 'receipt_print_job',
  DurableQueueKind.assistant => 'ai_pending_action',
};
String _journalTable(DurableQueueKind kind) => switch (kind) {
  DurableQueueKind.fiscal => 'fiscal_journal',
  DurableQueueKind.receipt => 'receipt_print_journal',
  DurableQueueKind.assistant => 'ai_pending_action_journal',
};

/// Portable queue schema reused by the three concrete owning modules.
List<SchemaTable> durableQueueTables(DurableQueueKind kind) {
  SchemaColumn text(String name) => SchemaColumn(name, StorageType.text);
  SchemaColumn integer(String name) => SchemaColumn(name, StorageType.int64);
  final job = _jobTable(kind);
  final journal = _journalTable(kind);
  final orgReference = SchemaReference(
    table: 'core_organization',
    columns: ['org_id'],
    targetColumns: ['id'],
  );
  return [
    SchemaTable(
      name: job,
      tenant: true,
      columns: [
        text('id'),
        text('org_id'),
        text('device_id'),
        text('idempotency_key'),
        text('correlation_id'),
        text('actor_id'),
        text('intent'),
        text('state'),
        text('result'),
        integer('revision'),
        integer('created_at'),
        integer('updated_at'),
        integer('next_attempt_at'),
      ],
      references: [orgReference],
      indexes: [
        SchemaIndex('${job}_key', [
          'org_id',
          'device_id',
          'idempotency_key',
        ], unique: true),
        SchemaIndex('${job}_state', ['org_id', 'state', 'next_attempt_at']),
        SchemaIndex('${job}_org_id', ['org_id', 'id'], unique: true),
      ],
    ),
    SchemaTable(
      name: journal,
      tenant: true,
      columns: [
        text('id'),
        text('org_id'),
        text('job_id'),
        integer('sequence'),
        text('state'),
        text('payload'),
        text('correlation_id'),
        integer('recorded_at'),
      ],
      references: [
        orgReference,
        SchemaReference(
          table: job,
          columns: ['org_id', 'job_id'],
          targetColumns: ['org_id', 'id'],
        ),
      ],
      indexes: [
        SchemaIndex('${journal}_sequence', [
          'org_id',
          'job_id',
          'sequence',
        ], unique: true),
      ],
    ),
  ];
}

/// Immutable intent plus independently evolving state/result.
final class DurableJob {
  DurableJob._(Map<String, Object?> row)
    : id = row['id']! as String,
      orgId = row['org_id']! as String,
      deviceId = row['device_id']! as String,
      idempotencyKey = row['idempotency_key']! as String,
      actorId = row['actor_id']! as String,
      correlationId = row['correlation_id']! as String,
      state = row['state']! as String,
      revision = row['revision']! as int,
      intent = row['intent']! as String,
      result = row['result']! as String,
      nextAttemptAt = row['next_attempt_at']! as int;

  /// Persisted job identity.
  final String id;

  /// Fixed tenant.
  final String orgId;

  /// Fixed driver/endpoint binding.
  final String deviceId;

  /// Business dedup key, independent of attempts.
  final String idempotencyKey;

  /// Authenticated human initiator.
  final String actorId;

  /// Original command trace.
  final String correlationId;

  /// Domain-owned FSM state.
  final String state;

  /// Compare-and-set revision.
  final int revision;

  /// Canonical immutable input snapshot, detached when decoded by the owner.
  final String intent;

  /// Canonical state evidence, independent of intent.
  final String result;

  /// UTC retry schedule in millis
// ...[truncated]...
```
### `packages/axioma_data/lib/src/schema/ddl_policy.dart`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';
import 'package:axioma_data/src/temporal/temporal_columns.dart'
    show temporalColumns;

/// Fail-closed schema and namespace policy applied before opening any database.
final class DdlPolicy {
  /// Creates the fail-closed declarative DDL policy.
  const DdlPolicy();

  /// Rejects unsafe SQL identifiers before any interpolation.
  void identifier(String value) {
    if (value.length > 63 || !RegExp(r'^[a-z][a-z0-9_]*$').hasMatch(value)) {
      throw ArgumentError.value(value, 'identifier', 'Unsafe SQL identifier');
    }
  }

  /// Checks namespace ownership, primitives, keys and reference shape.
  void validateTable(SchemaTable table, Set<String> prefixes) {
    identifier(table.name);
    if (table.financePolicy != null &&
        (!table.tenant ||
            table.name !=
                switch (table.financePolicy!) {
                  FinanceTablePolicy.entry => 'fin_journal_entry',
                  FinanceTablePolicy.line => 'fin_journal_line',
                  FinanceTablePolicy.group => 'fin_posting_group',
                  FinanceTablePolicy.period => 'fin_period_close',
                })) {
      throw StateError('Invalid finance enforcement target');
    }
    final financePolicy = const {
      'fin_journal_entry': FinanceTablePolicy.entry,
      'fin_journal_line': FinanceTablePolicy.line,
      'fin_posting_group': FinanceTablePolicy.group,
      'fin_period_close': FinanceTablePolicy.period,
    }[table.name];
    if (financePolicy != null && financePolicy != table.financePolicy) {
      throw StateError('Financial append policy is required');
    }
    if (financePolicy != null) {
      final required = switch (financePolicy) {
        FinanceTablePolicy.entry => {
          'sequence': StorageType.int64,
          'group_count': StorageType.int64,
          'classification_version': StorageType.int64,
          'functional_currency': StorageType.text,
        },
        FinanceTablePolicy.line => {
          'side': StorageType.text,
          'amount_minor': StorageType.int64,
          'base_amount_minor': StorageType.int64,
          'entry_id': StorageType.text,
        },
        FinanceTablePolicy.group => {
          'entry_id': StorageType.text,
          'sequence': StorageType.int64,
          'effective_date': StorageType.text,
          'payload': StorageType.text,
        },
        FinanceTablePolicy.period => {
          'kind': StorageType.text,
          'period_end': StorageType.text,
        },
      };
      for (final field in required.entries) {
        if (!table.columns.any(
          (c) => c.name == field.key && c.type == field.value && !c.nullable,
        )) {
          throw StateError('Invalid financial enforcement field ${field.key}');
        }
      }
    }
    if (!prefixes.any(table.name.startsWith)) {
      throw StateError('Foreign table ${table.name}');
    }
    final names = <String>{};
    for (final column in table.columns) {
      identifier(column.name);
      if (!names.add(column.name)) throw StateError('Duplicate column');
      final value = column.defaultValue;
      if (value != null &&
          !switch (column.type) {
            StorageType.text => value is String,
            StorageType.int64 => value is int,
            StorageType.boolean => value is bool,
            StorageType.blob => false,
          }) {
        throw StateError('Invalid column default');
      }
    }
    if (table.primaryKey.isEmpty || !names.containsAll(table.primaryKey)) {
      throw StateError('Missing primary key');
    }
    if (table.tenant &&
        !table.columns.any(
          (c) =>
              c.name == 'org_id' && c.type == StorageType.text && !c.nullable,
        )) {
      throw StateError('Tenant table requires non-null org_id');
    }
    if (table.tenant &&
        !table.references.any(
          (r) =>
              r.table == 'core_organization' &&
              r.columns.length == 1 &&
              r.columns.single == 'org_id' &&
              r.targetColumns.length == 1 &&
              r.targetColumns.single == 'id',
        )) {
      throw StateError('Tenant table requires organization foreign key');
    }
    if (table.temporalKey.isNotEmpty) {
      if (table.temporalKey.toSet().length != table.temporalKey.length ||
          !names.containsAll(table.temporalKey) ||
          (table.tenant && table.temporalKey.first != 'org_id') ||
          table.primaryKey.length != 1 
// ...[truncated]...
```
### `packages/axioma_data/lib/src/schema/drift_table.dart`
```dart
part of '../db/axioma_database.dart';

/// Internal dynamic TableInfo adapter for domain-owned typed declarations.
final class _SchemaTable extends Table
    with TableInfo<_SchemaTable, Map<String, Object?>> {
  _SchemaTable(this.attachedDatabase, this.definition, [this._alias]);
  @override
  final StorageDatabase attachedDatabase;
  final SchemaTable definition;
  final String? _alias;
  @override
  String get actualTableName => definition.name;
  @override
  String get aliasedName => _alias ?? actualTableName;
  @override
  late final List<GeneratedColumn<Object>> $columns = [
    for (final c in definition.columns)
      switch (c.type) {
        StorageType.text => GeneratedColumn<String>(
          c.name,
          aliasedName,
          c.nullable,
          type: DriftSqlType.string,
          requiredDuringInsert: !c.nullable && c.defaultValue == null,
          defaultValue: c.defaultValue == null
              ? null
              : Constant<String>(c.defaultValue! as String),
        ),
        StorageType.int64 => GeneratedColumn<int>(
          c.name,
          aliasedName,
          c.nullable,
          type: DriftSqlType.int,
          requiredDuringInsert: !c.nullable && c.defaultValue == null,
          defaultValue: c.defaultValue == null
              ? null
              : Constant<int>(c.defaultValue! as int),
        ),
        StorageType.boolean => GeneratedColumn<bool>(
          c.name,
          aliasedName,
          c.nullable,
          type: DriftSqlType.bool,
          requiredDuringInsert: !c.nullable && c.defaultValue == null,
          defaultValue: c.defaultValue == null
              ? null
              : Constant<bool>(c.defaultValue! as bool),
        ),
        StorageType.blob => GeneratedColumn<Uint8List>(
          c.name,
          aliasedName,
          c.nullable,
          type: DriftSqlType.blob,
          requiredDuringInsert: !c.nullable,
        ),
      },
    ..._ExtDialect(attachedDatabase).columns(this),
  ];
  @override
  Set<GeneratedColumn<Object>> get $primaryKey => {
    for (final key in definition.primaryKey) columnsByName[key]!,
  };
  @override
  List<String> get customConstraints =>
      attachedDatabase._dialectAdapter.constraints(definition);
  @override
  bool get dontWriteConstraints => false;
  @override
  Map<String, Object?> map(Map<String, Object?> data, {String? tablePrefix}) =>
      {
        for (final c in $columns)
          c.$name: attachedDatabase.typeMapping.read(
            c.type,
            data['${tablePrefix == null ? '' : '$tablePrefix.'}${c.$name}'],
          ),
      };
  @override
  _SchemaTable createAlias(String alias) =>
      _SchemaTable(attachedDatabase, definition, alias);
}

```
### `packages/axioma_data/lib/src/schema/modules/command_schema.dart`
- Extracted Table Names: `['core_organization']`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';

/// Durable completion protocol, explicitly composed and migrated by the host.
final class CommandSchemaModule extends SchemaModule {
  /// Existing installations pass a host schema version at which to create it.
  CommandSchemaModule({int? installAtSchemaVersion})
    : _installAt = installAtSchemaVersion;
  final int? _installAt;
  @override
  String get key => 'command';
  @override
  List<String> get dependencies => ['core', 'sys'];
  @override
  Set<String> get prefixes => {'cmd_'};
  @override
  List<SchemaTable> get tables => [_receipt];
  @override
  List<SchemaMigration> get migrations => [
    if (_installAt case final version?)
      SchemaMigration(
        schemaVersion: version,
        moduleVersion: 1,
        changes: [CreateTable(_receipt)],
      ),
  ];

  static final _receipt = SchemaTable(
    name: 'cmd_receipt',
    tenant: true,
    columns: [
      const SchemaColumn('id', StorageType.text),
      const SchemaColumn('org_id', StorageType.text),
      const SchemaColumn('created_at', StorageType.int64),
      const SchemaColumn('command_key', StorageType.text),
      const SchemaColumn('idempotency_key', StorageType.text),
      const SchemaColumn('fingerprint', StorageType.text),
      const SchemaColumn('receipt_version', StorageType.int64),
      const SchemaColumn('state', StorageType.text),
      const SchemaColumn('result', StorageType.text, nullable: true),
    ],
    references: [
      SchemaReference(
        table: 'core_organization',
        columns: ['org_id'],
        targetColumns: ['id'],
      ),
    ],
    indexes: [
      SchemaIndex('cmd_receipt_identity', [
        'org_id',
        'command_key',
        'idempotency_key',
      ], unique: true),
    ],
  );
}

```
### `packages/axioma_data/lib/src/schema/modules/core_schema.dart`
- Extracted Table Names: `['core_organization', 'core_user', 'party_identifier_scheme', 'party_party', 'ref_currency', 'ref_industry_scheme', 'ref_jurisdiction', 'ref_party_status_kind']`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';

/// core tables owned by data (canon 01 §8); behavior stays with its domain.
final class CoreSchemaModule extends SchemaModule {
  /// Declares current tables and optional host-provided bootstrap content.
  CoreSchemaModule({Iterable<SchemaSeed> seeds = const []})
    : _seeds = List.unmodifiable(seeds);
  final List<SchemaSeed> _seeds;
  @override
  String get key => 'core';
  @override
  List<String> get dependencies => ['ref'];
  @override
  Set<String> get prefixes => {'core_', 'party_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    SchemaTable(
      name: 'core_organization',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('name', StorageType.text),

        const SchemaColumn('country_jurisdiction_id', StorageType.text),

        const SchemaColumn('functional_currency', StorageType.text),

        const SchemaColumn('self_party_id', StorageType.text, nullable: true),

        const SchemaColumn('settings', StorageType.text),

        const SchemaColumn(
          'period_locked_until',
          StorageType.int64,
          nullable: true,
        ),

        const SchemaColumn('deleted_at', StorageType.int64, nullable: true),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'ref_jurisdiction',
          columns: ['country_jurisdiction_id'],
          targetColumns: ['id'],
        ),

        SchemaReference(
          table: 'ref_currency',
          columns: ['functional_currency'],
          targetColumns: ['code'],
        ),

        SchemaReference(
          table: 'party_party',
          columns: ['id', 'self_party_id'],
          targetColumns: ['org_id', 'id'],
        ),
      ],
      indexes: [],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'core_user',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('email', StorageType.text),

        const SchemaColumn('password_hash', StorageType.text, nullable: true),

        const SchemaColumn('name', StorageType.text),

        const SchemaColumn('status', StorageType.text),
      ],
      primaryKey: ['id'],
      references: [],
      indexes: [
        SchemaIndex('core_user_email_idx', ['email'], unique: true),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'core_membership',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('user_id', StorageType.text),

        const SchemaColumn('role', StorageType.text),

        const SchemaColumn('direction_scope', StorageType.text, nullable: true),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),

        SchemaReference(
          table: 'core_user',
          columns: ['user_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [
        SchemaIndex('core_membership_org_id_user_id_idx', [
          'org_id',
          'user_id',
        ], unique: true),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'party_party',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('kind', StorageType.text),

        const SchemaColumn('name', StorageType.text),

        const SchemaColumn('name_sort_key', StorageType.text),

        const SchemaColumn('ext', StorageType.text),

        const SchemaColumn('is_active', StorageType.boolean),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [
        SchemaIndex('party_party_org_id_name_sort_key_id_idx', [
          'org_id',
          'name_sort_key',
          'id',
        ]),
      ],
      exclu
// ...[truncated]...
```
### `packages/axioma_data/lib/src/schema/modules/doc_schema.dart`
- Extracted Table Names: `['core_organization', 'core_user', 'doc_document', 'doc_draft_entry', 'party_party', 'ref_currency']`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';

/// doc tables owned by data (canon 01 §8); behavior stays with its domain.
final class DocSchemaModule extends SchemaModule {
  /// Declares current tables and optional host-provided bootstrap content.
  DocSchemaModule({Iterable<SchemaSeed> seeds = const []})
    : _seeds = List.unmodifiable(seeds);
  final List<SchemaSeed> _seeds;
  @override
  String get key => 'doc';
  @override
  List<String> get dependencies => ['core'];
  @override
  Set<String> get prefixes => {'doc_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    SchemaTable(
      name: 'doc_document',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('doc_type', StorageType.text),

        const SchemaColumn('number', StorageType.text),

        const SchemaColumn('doc_date', StorageType.int64),

        const SchemaColumn('party_id', StorageType.text, nullable: true),

        const SchemaColumn('status', StorageType.text),

        const SchemaColumn('currency', StorageType.text),

        const SchemaColumn('total_minor', StorageType.int64),

        const SchemaColumn('total_tax_minor', StorageType.int64),

        const SchemaColumn(
          'tax_calculation_id',
          StorageType.text,
          nullable: true,
        ),

        const SchemaColumn('origin', StorageType.text),

        const SchemaColumn('ext', StorageType.text),

        const SchemaColumn('posted_at', StorageType.int64, nullable: true),

        const SchemaColumn('posted_by', StorageType.text, nullable: true),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),

        SchemaReference(
          table: 'party_party',
          columns: ['org_id', 'party_id'],
          targetColumns: ['org_id', 'id'],
        ),

        SchemaReference(
          table: 'ref_currency',
          columns: ['currency'],
          targetColumns: ['code'],
        ),

        SchemaReference(
          table: 'core_user',
          columns: ['posted_by'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [
        SchemaIndex('doc_document_org_id_doc_date_id_idx', [
          'org_id',
          'doc_date',
          'id',
        ]),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'doc_line',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('document_id', StorageType.text),

        const SchemaColumn('line_no', StorageType.int64),

        const SchemaColumn('product_ref', StorageType.text, nullable: true),

        const SchemaColumn('qty_nano', StorageType.int64),

        const SchemaColumn('price_minor', StorageType.int64),

        const SchemaColumn('amount_minor', StorageType.int64),

        const SchemaColumn(
          'tax_rule_version_id',
          StorageType.text,
          nullable: true,
        ),

        const SchemaColumn('tax_amount_minor', StorageType.int64),

        const SchemaColumn('ext', StorageType.text),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),

        SchemaReference(
          table: 'doc_document',
          columns: ['org_id', 'document_id'],
          targetColumns: ['org_id', 'id'],
        ),
      ],
      indexes: [
        SchemaIndex('doc_line_org_id_document_id_line_no_idx', [
          'org_id',
          'document_id',
          'line_no',
        ], unique: true),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'doc_draft_entry',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('status', StorageType.text),

        const SchemaColumn('source', StorageType.text),

        const SchemaColumn('
// ...[truncated]...
```
### `packages/axioma_data/lib/src/schema/modules/ext_schema.dart`
- Extracted Table Names: `['core_organization', 'ext_plugin']`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';
import 'package:axioma_data/src/temporal/temporal_columns.dart';

/// ext tables owned by data (canon 01 §8); behavior stays with its domain.
final class ExtSchemaModule extends SchemaModule {
  /// Declares current tables and optional host-provided bootstrap content.
  ExtSchemaModule({
    Iterable<SchemaSeed> seeds = const [],
    Iterable<SchemaMigration> migrations = const [],
  }) : _seeds = List.unmodifiable(seeds),
       _migrations = List.unmodifiable(migrations);
  final List<SchemaSeed> _seeds;
  final List<SchemaMigration> _migrations;
  @override
  List<SchemaMigration> get migrations => _migrations;
  @override
  String get key => 'ext';
  @override
  List<String> get dependencies => ['core'];
  @override
  Set<String> get prefixes => {'ext_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    SchemaTable(
      name: 'ext_field_def',
      columns: [
        ...temporalColumns,
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('org_id', StorageType.text, nullable: true),
        const SchemaColumn('scope_key', StorageType.text),
        const SchemaColumn('entity', StorageType.text),
        const SchemaColumn('owner', StorageType.text),
        const SchemaColumn('field_key', StorageType.text),
        const SchemaColumn('value_type', StorageType.text),
        const SchemaColumn('enum_values', StorageType.text),
        const SchemaColumn('indexed', StorageType.boolean),
        const SchemaColumn('required', StorageType.boolean),
        const SchemaColumn('label_i18n', StorageType.text),
      ],
      temporalKey: ['scope_key', 'entity', 'owner', 'field_key'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),
      ],
    ),

    SchemaTable(
      name: 'ext_plugin',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('plugin_key', StorageType.text),

        const SchemaColumn('version', StorageType.text),

        const SchemaColumn('min_sdk_version', StorageType.text),

        const SchemaColumn('manifest', StorageType.text),

        const SchemaColumn('status', StorageType.text),
      ],
      primaryKey: ['id'],
      references: [],
      indexes: [
        SchemaIndex('ext_plugin_plugin_key_idx', ['plugin_key'], unique: true),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'ext_plugin_schema_version',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('plugin_key', StorageType.text),

        const SchemaColumn('schema_version', StorageType.int64),

        const SchemaColumn('applied_at', StorageType.int64),

        const SchemaColumn('migration_hash', StorageType.text),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'ext_plugin',
          columns: ['plugin_key'],
          targetColumns: ['plugin_key'],
        ),
      ],
      indexes: [
        SchemaIndex('ext_plugin_schema_version_plugin_key_schema_version_idx', [
          'plugin_key',
          'schema_version',
        ], unique: true),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'ext_plugin_org',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('plugin_key', StorageType.text),

        const SchemaColumn('enabled', StorageType.boolean),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),

        SchemaReference(
          table: 'ext_plugin',
          columns: ['plugin_key'],
          targetColumns: ['plugin_key'],
        ),
      ],
      indexes: [
        SchemaIndex('ext_plugin_org_org_id_plugin_key_idx', [
          'org_id',
          'plugin_key',
        ], unique: true),
      ],
      exclusiveReferences: [],
    ),
  ]);
}

```
### `packages/axioma_data/lib/src/schema/modules/imp_schema.dart`
- Extracted Table Names: `['core_organization', 'imp_batch']`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';

/// imp tables owned by data (canon 01 §8); behavior stays with its domain.
final class ImpSchemaModule extends SchemaModule {
  /// Declares current tables and optional host-provided bootstrap content.
  ImpSchemaModule({Iterable<SchemaSeed> seeds = const []})
    : _seeds = List.unmodifiable(seeds);
  final List<SchemaSeed> _seeds;
  @override
  String get key => 'imp';
  @override
  List<String> get dependencies => ['core'];
  @override
  Set<String> get prefixes => {'imp_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    SchemaTable(
      name: 'imp_batch',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('source', StorageType.text),

        const SchemaColumn('status', StorageType.text),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'imp_row',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('batch_id', StorageType.text),

        const SchemaColumn('raw', StorageType.text),

        const SchemaColumn('dedup_hash', StorageType.text),

        const SchemaColumn(
          'bank_transaction_id',
          StorageType.text,
          nullable: true,
        ),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),

        SchemaReference(
          table: 'imp_batch',
          columns: ['org_id', 'batch_id'],
          targetColumns: ['org_id', 'id'],
        ),
      ],
      indexes: [
        SchemaIndex('imp_row_org_id_dedup_hash_idx', [
          'org_id',
          'dedup_hash',
        ], unique: true),
      ],
      exclusiveReferences: [],
    ),
  ]);
}

```
### `packages/axioma_data/lib/src/schema/modules/ref_schema.dart`
- Extracted Table Names: `['core_organization', 'ref_activity_set', 'ref_currency', 'ref_industry_scheme', 'ref_jurisdiction', 'ref_legal_source']`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';

/// ref tables owned by data (canon 01 §8); behavior stays with its domain.
final class RefSchemaModule extends SchemaModule {
  /// Declares current tables and optional host-provided bootstrap content.
  RefSchemaModule({Iterable<SchemaSeed> seeds = const []})
    : _seeds = List.unmodifiable(seeds);
  final List<SchemaSeed> _seeds;
  @override
  String get key => 'ref';
  @override
  List<String> get dependencies => [];
  @override
  Set<String> get prefixes => {'ref_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    SchemaTable(
      name: 'ref_jurisdiction',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('parent_id', StorageType.text, nullable: true),

        const SchemaColumn('kind', StorageType.text),

        const SchemaColumn('code', StorageType.text),

        const SchemaColumn('path', StorageType.text),

        const SchemaColumn('name_i18n', StorageType.text),

        const SchemaColumn('valid_from', StorageType.int64),

        const SchemaColumn('valid_to', StorageType.int64, nullable: true),

        const SchemaColumn('recorded_at', StorageType.int64),

        const SchemaColumn(
          'superseded_by_id',
          StorageType.text,
          nullable: true,
        ),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'ref_jurisdiction',
          columns: ['parent_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'ref_currency',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('code', StorageType.text),

        const SchemaColumn('numeric_code', StorageType.text),

        const SchemaColumn('minor_exponent', StorageType.int64),

        const SchemaColumn('rounding_mode_amount', StorageType.text),

        const SchemaColumn('rounding_mode_price', StorageType.text),

        const SchemaColumn('override_source', StorageType.text, nullable: true),
      ],
      primaryKey: ['id'],
      references: [],
      indexes: [
        SchemaIndex('ref_currency_code_idx', ['code'], unique: true),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'ref_legal_source',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('kind', StorageType.text),

        const SchemaColumn('number', StorageType.text),

        const SchemaColumn('title_i18n', StorageType.text),

        const SchemaColumn('published_at', StorageType.int64),

        const SchemaColumn('effective_at', StorageType.int64, nullable: true),

        const SchemaColumn('eo_number', StorageType.text, nullable: true),

        const SchemaColumn('url', StorageType.text, nullable: true),
      ],
      primaryKey: ['id'],
      references: [],
      indexes: [],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'ref_exchange_rate',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('currency_from', StorageType.text),

        const SchemaColumn('currency_to', StorageType.text),

        const SchemaColumn('rate_type', StorageType.text),

        const SchemaColumn('rate_date', StorageType.int64),

        const SchemaColumn('source', StorageType.text),

        const SchemaColumn('rate_nano', StorageType.int64),

        const SchemaColumn('method', StorageType.text),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'ref_currency',
          columns: ['currency_from'],
          targetColumns: ['code'],
        ),

        SchemaReference(
          table: 'ref_currency',
          columns: ['currency_to'],
          targetColumns: ['code'],
        ),
      ],
      indexes: [
        SchemaIndex(
          'ref_exchange_rate_key_idx',
          ['currency_from', 'currency_to', 'rate_type', 'rate_date', 'source'],
          unique: true,
        ),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'ref_party_status
// ...[truncated]...
```
### `packages/axioma_data/lib/src/schema/modules/rpt_schema.dart`
- Extracted Table Names: `['core_organization']`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';

/// Versioned reporting content, append-only runs and disposable tenant caches.
final class RptSchemaModule extends SchemaModule {
  /// Optional reviewed bootstrap definitions; runtime registration validates
  /// DSL.
  RptSchemaModule();
  @override
  String get key => 'rpt';
  @override
  List<String> get dependencies => ['core', 'sys'];
  @override
  Set<String> get prefixes => {'rpt_'};
  @override
  late final List<SchemaTable> tables = [
    _content('rpt_semantic_model', [
      _text('model_key'),
      _text('base_relation'),
      _text('primary_time_dim'),
      _text('default_grouping'),
    ]),
    _content(
      'rpt_metric',
      [
        _text('metric_key'),
        _text('model_id'),
        _text('type'),
        _text('expression'),
        _text('filter_expr', nullable: true),
        _text('grain'),
        _text('currency_role'),
        const SchemaColumn('statutory_safe', StorageType.boolean),
        _text('scope_semantics'),
        const SchemaColumn('row_scoped_allowed', StorageType.boolean),
        _text('numerator_metric_id', nullable: true),
        _text('denominator_metric_id', nullable: true),
        _text('window_spec', nullable: true),
        _text('format_role'),
      ],
      references: [_ref('rpt_semantic_model', 'model_id')],
    ),
    _content(
      'rpt_dimension',
      [
        _text('dim_key'),
        _text('model_id'),
        _text('expr'),
        _text('kind'),
        _text('data_type'),
      ],
      references: [_ref('rpt_semantic_model', 'model_id')],
    ),
    SchemaTable(
      name: 'rpt_metric_dependency',
      columns: [
        _text('id'),
        _text('metric_id'),
        _text('depends_on_metric_id'),
      ],
      references: [
        _ref('rpt_metric', 'metric_id'),
        _ref('rpt_metric', 'depends_on_metric_id'),
      ],
      indexes: [
        SchemaIndex('rpt_dependency_pair', [
          'metric_id',
          'depends_on_metric_id',
        ], unique: true),
      ],
    ),
    _content('rpt_definition', [_text('report_key')]),
    SchemaTable(
      name: 'rpt_definition_line',
      columns: [
        _text('id'),
        _text('definition_id'),
        _int('line_no'),
        _text('parent_line_id', nullable: true),
        _text('label_i18n'),
        _text('sign'),
        _text('metric_key', nullable: true),
        _text('aggregation'),
      ],
      references: [_ref('rpt_definition', 'definition_id')],
    ),
    SchemaTable(
      name: 'rpt_definition_mapping',
      columns: [
        _text('id'),
        _text('definition_id'),
        _text('line_id'),
        _text('selector'),
        _int('valid_from'),
        const SchemaColumn('valid_to', StorageType.int64, nullable: true),
      ],
      references: [
        _ref('rpt_definition', 'definition_id'),
        _ref('rpt_definition_line', 'line_id'),
      ],
    ),
    _tenant('rpt_saved_view', [
      _text('owner_user_id', nullable: true),
      _text('title'),
      _text('layout'),
      _int('created_at'),
      _int('updated_at'),
    ]),
    _tenant('rpt_run', [
      _text('report_key'),
      _text('definition_version_id', nullable: true),
      _text('metric_versions'),
      _text('period'),
      _text('params'),
      _int('generated_at'),
      _int('knowledge_at'),
      _text('currency_role'),
      _text('presentation_currency', nullable: true),
      _text('fx_policy'),
      _text('result_hash'),
      _text('payload_ref'),
      _text('compiled_sql'),
    ]),
    _tenant(
      'rpt_rollup',
      [
        _text('metric_key'),
        _text('dims_hash'),
        _text('grain'),
        _text('period'),
        const SchemaColumn('value_minor', StorageType.int64, nullable: true),
        _text('currency', nullable: true),
        _int('watermark'),
        _int('built_at'),
        _text('payload'),
        _text('versions'),
      ],
      indexes: [
        SchemaIndex('rpt_rollup_key', ['org_id', 'dims_hash'], unique: true),
      ],
    ),
  ];
}

SchemaColumn _text(String name, {bool nullable = false}) =>
    SchemaColumn(name, StorageType.text, nullable: nullable);
SchemaColumn _int(String name) => SchemaColumn(name, StorageType.int64);
SchemaReference _ref(String table, String column) =>
    SchemaReference(table: table, columns: [column], targetColumns: ['id']);
SchemaTable _content(
  String name,
  List<SchemaColumn> fields, {
  List<SchemaReference> references = c
// ...[truncated]...
```
### `packages/axioma_data/lib/src/schema/modules/sys_schema.dart`
- Extracted Table Names: `['core_organization', 'core_user']`
```dart
import 'package:axioma_data/src/schema/schema_module.dart';

/// sys tables owned by data (canon 01 §8); behavior stays with its domain.
final class SysSchemaModule extends SchemaModule {
  /// Declares current tables and optional host-provided bootstrap content.
  SysSchemaModule({
    Iterable<SchemaSeed> seeds = const [],
    Iterable<SchemaMigration> migrations = const [],
  }) : _seeds = List.unmodifiable(seeds),
       _migrations = List.unmodifiable(migrations);
  final List<SchemaSeed> _seeds;
  final List<SchemaMigration> _migrations;
  @override
  List<SchemaMigration> get migrations => _migrations;
  @override
  String get key => 'sys';
  @override
  List<String> get dependencies => ['core'];
  @override
  Set<String> get prefixes => {'sys_', 'lic_', 'org_setting'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    ...settingTables,
    projectionStateTable,
    SchemaTable(
      name: 'sys_audit_record',
      tenant: true,
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('org_id', StorageType.text),

        const SchemaColumn('actor_kind', StorageType.text),

        const SchemaColumn('actor_id', StorageType.text),

        const SchemaColumn(
          'initiator_user_id',
          StorageType.text,
          nullable: true,
        ),

        const SchemaColumn('action', StorageType.text),

        const SchemaColumn('object_type', StorageType.text),

        const SchemaColumn('object_id', StorageType.text),

        const SchemaColumn('old_json', StorageType.text, nullable: true),

        const SchemaColumn('new_json', StorageType.text, nullable: true),

        const SchemaColumn('reason', StorageType.text, nullable: true),

        const SchemaColumn('correlation_id', StorageType.text),
      ],
      primaryKey: ['id'],
      references: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),

        SchemaReference(
          table: 'core_user',
          columns: ['initiator_user_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [
        SchemaIndex('sys_audit_record_org_id_created_at_id_idx', [
          'org_id',
          'created_at',
          'id',
        ]),
      ],
      exclusiveReferences: [],
    ),

    SchemaTable(
      name: 'lic_state',
      columns: [
        const SchemaColumn('id', StorageType.text),

        const SchemaColumn('created_at', StorageType.int64),

        const SchemaColumn('lease', StorageType.text, nullable: true),

        const SchemaColumn('verification_state', StorageType.text),

        const SchemaColumn('updated_at', StorageType.int64),
      ],
      primaryKey: ['id'],
      references: [],
      indexes: [],
      exclusiveReferences: [],
    ),
  ]);
}

/// Settings metadata makes incompatible declarations fail closed on
/// reads/writes.
List<SchemaTable> get settingTables => [
  for (final tenant in [false, true])
    SchemaTable(
      name: tenant ? 'org_setting' : 'sys_setting',
      tenant: tenant,
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        if (tenant) const SchemaColumn('org_id', StorageType.text),
        const SchemaColumn('key', StorageType.text),
        const SchemaColumn('value', StorageType.text),
        const SchemaColumn('value_type', StorageType.text),
        const SchemaColumn('declaration_version', StorageType.int64),
        const SchemaColumn('updated_at', StorageType.int64),
      ],
      references: [
        if (tenant)
          SchemaReference(
            table: 'core_organization',
            columns: ['org_id'],
            targetColumns: ['id'],
          ),
      ],
      indexes: [
        SchemaIndex(tenant ? 'org_setting_key_idx' : 'sys_setting_key_idx', [
          if (tenant) 'org_id',
          'key',
        ], unique: true),
      ],
    ),
];

/// Disposable cache: payload, validity and watermark commit in one row.
SchemaTable get projectionStateTable => SchemaTable(
  name: 'sys_projection_state',
  tenant: true,
  columns: [
    const SchemaColumn('id', StorageType.text),
    const SchemaColumn('created_at', StorageType.int64),
    const SchemaColumn('org_id', StorageType.text),
    const SchemaColumn('projec
// ...[truncated]...
```
### `packages/axioma_data/lib/src/schema/schema_module.dart`
```dart
import 'package:axioma_data/src/ext/index_generator.dart';

/// Storage primitives with the same representation on SQLite and PostgreSQL.
enum StorageType {
  /// UTF-8 text, including JSON and i18n payloads.
  text,

  /// Signed 64-bit integers for money, fixed-point values and UTC epoch dates.
  int64,

  /// Logical booleans mapped by Drift on each engine.
  boolean,

  /// Binary payloads.
  blob,
}

/// Typed column declaration; domain packages never import Drift.
final class SchemaColumn {
  /// Declares a column with a portable primitive and optional constant default.
  const SchemaColumn(
    this.name,
    this.type, {
    this.nullable = false,
    this.defaultValue,
  });

  /// SQL identifier, or the user-facing display name on a record.
  final String name;

  /// Portable on-disk representation.
  final StorageType type;

  /// Whether SQL NULL is permitted.
  final bool nullable;

  /// Typed constant used for newly inserted rows.
  final Object? defaultValue;
}

/// Composite reference; tenant references must include org_id on both sides.
final class SchemaReference {
  /// Declares an ordered composite foreign key.
  SchemaReference({
    required this.table,
    required Iterable<String> columns,
    required Iterable<String> targetColumns,
  }) : columns = List.unmodifiable(columns),
       targetColumns = List.unmodifiable(targetColumns);

  /// Target table identifier or declaration.
  final String table;

  /// Ordered columns participating in this declaration.
  final List<String> columns;

  /// Ordered referenced key columns.
  final List<String> targetColumns;
}

/// Declarative index; all identifiers are validated before SQL lowering.
final class SchemaIndex {
  /// Declares an index with immutable column ordering.
  SchemaIndex(this.name, Iterable<String> columns, {this.unique = false})
    : columns = List.unmodifiable(columns);

  /// SQL identifier, or the user-facing display name on a record.
  final String name;

  /// Ordered columns participating in this declaration.
  final List<String> columns;

  /// Whether the database enforces uniqueness.
  final bool unique;
}

/// Typed table description lowered to private Drift TableInfo objects.
final class SchemaTable {
  /// Declares a complete table without exposing SQL or Drift types.
  SchemaTable({
    required this.name,
    required Iterable<SchemaColumn> columns,
    Iterable<String> primaryKey = const ['id'],
    this.tenant = false,
    this.financePolicy,
    Iterable<String> temporalKey = const [],
    Iterable<SchemaReference> references = const [],
    Iterable<SchemaIndex> indexes = const [],
    Iterable<String> exclusiveReferences = const [],
    Iterable<ExtIndex> extIndexes = const [],
  }) : extIndexes = List.unmodifiable(extIndexes),
       temporalKey = List.unmodifiable(temporalKey),
       columns = List.unmodifiable(columns),
       primaryKey = List.unmodifiable(primaryKey),
       references = List.unmodifiable(references),
       indexes = List.unmodifiable(indexes),
       exclusiveReferences = List.unmodifiable(exclusiveReferences);

  /// SQL identifier, or the user-facing display name on a record.
  final String name;

  /// Ordered columns participating in this declaration.
  final List<SchemaColumn> columns;

  /// Ordered primary-key column identifiers.
  final List<String> primaryKey;

  /// Fixed financial enforcement policy, lowered exclusively by data.
  final FinanceTablePolicy? financePolicy;

  /// Whether rows require org_id and database tenant protection.
  final bool tenant;

  /// Non-null text/integer business key. Empty means non-temporal.
  /// Tenant temporal keys must begin with org_id.
  final List<String> temporalKey;

  /// Foreign keys validated for organization alignment before DDL.
  final List<SchemaReference> references;

  /// Indexes created together with this table.
  final List<SchemaIndex> indexes;

  /// Deployment-time typed JSON indexes.
  final List<ExtIndex> extIndexes;

  /// Exactly one of these nullable references must be non-null.
  final List<String> exclusiveReferences;
}

/// Forward-only migration operation without a raw SQL escape hatch.
sealed class SchemaChange {
  /// Base constructor for declarative migration operations.
  const SchemaChange();
}

/// Forward-only creation of a typed table.
final class CreateTable extends SchemaChange {
  /// Creates a new table in the owning namespace.
  const CreateTable(this.table);

  /// Target table identifier or decl
// ...[truncated]...
```
### `packages/axioma_finance/lib/src/infrastructure/schema/fin_schema.dart`
- Extracted Table Names: `['core_organization']`
```dart
import 'package:axioma_data/axioma_data.dart';

/// Financial catalog; incomplete host composition fails before opening storage.
final class FinSchemaModule extends SchemaModule {
  /// Assigns an optional forward-install position on the host's schema lane.
  FinSchemaModule({this.installAt});

  /// Host-assigned version; absent for fresh databases.
  final int? installAt;
  @override
  String get key => 'fin';
  @override
  List<String> get dependencies => ['core', 'ref', 'doc', 'regc', 'tax', 'sys'];
  @override
  Set<String> get prefixes => {'fin_'};
  @override
  List<SchemaMigration> get migrations => installAt == null
      ? []
      : [
          SchemaMigration(
            schemaVersion: installAt!,
            moduleVersion: 1,
            changes: tables.map(CreateTable.new),
          ),
        ];
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    _table(
      'fin_account',
      {
        'code': 't',
        'kind': 't',
        'currency': 't',
        'opened_on': 't',
        'closed_on': 't?',
      },
      refs: [_global('ref_currency', 'currency', 'code')],
      indexes: [
        SchemaIndex('fin_account_code', ['org_id', 'code'], unique: true),
      ],
    ),
    SchemaTable(
      name: 'fin_account_version',
      tenant: true,
      temporalKey: ['org_id', 'account_id'],
      columns: [
        ...temporalColumns,
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('org_id', StorageType.text),
        const SchemaColumn('account_id', StorageType.text),
        const SchemaColumn('name_i18n', StorageType.text),
        const SchemaColumn('parent_path', StorageType.text),
      ],
      references: [_org, _tenant('fin_account', 'account_id')],
    ),
    _table(
      'fin_journal_entry',
      {
        'document_id': 't?',
        'occurred_on': 't',
        'posted_at': 'i',
        'description': 't',
        'reversal_of_id': 't?',
        'origin': 't',
        'posted_by': 't',
        'idempotency_key': 't?',
        'sequence': 'i',
        'group_count': 'i',
        'request_hash': 't',
        'functional_currency': 't',
        'classification_version': 'i',
        'exact_emissions': 't',
      },
      policy: FinanceTablePolicy.entry,
      refs: [
        _tenant('doc_document', 'document_id'),
        _tenant('fin_journal_entry', 'reversal_of_id'),
      ],
      indexes: [
        SchemaIndex('fin_entry_sequence', ['org_id', 'sequence'], unique: true),
        SchemaIndex('fin_entry_idempotency', [
          'org_id',
          'idempotency_key',
        ], unique: true),
        SchemaIndex('fin_entry_reversal', [
          'org_id',
          'reversal_of_id',
        ], unique: true),
      ],
    ),
    _table(
      'fin_journal_line',
      {
        'entry_id': 't',
        'line_no': 'i',
        'side': 't',
        'account_version_id': 't',
        'amount_minor': 'i',
        'currency': 't',
        'base_amount_minor': 'i',
        'exchange_rate_id': 't?',
        'article_id': 't?',
        'direction_id': 't?',
        'party_id': 't?',
        'tax_calculation_id': 't?',
        'ext': 't',
      },
      policy: FinanceTablePolicy.line,
      refs: [
        _tenant('fin_journal_entry', 'entry_id'),
        _tenant('fin_account_version', 'account_version_id'),
        _global('ref_currency', 'currency', 'code'),
        _global('ref_exchange_rate', 'exchange_rate_id', 'id'),
        _tenant('ref_article', 'article_id'),
        _tenant('ref_direction', 'direction_id'),
        _tenant('party_party', 'party_id'),
        _tenant('tax_calculation', 'tax_calculation_id'),
      ],
      indexes: [
        SchemaIndex('fin_line_order', [
          'org_id',
          'entry_id',
          'line_no',
        ], unique: true),
      ],
    ),
    _table(
      'fin_posting_group',
      {'entry_id': 't', 'sequence': 'i', 'effective_date': 't', 'payload': 't'},
      policy: FinanceTablePolicy.group,
      refs: [_tenant('fin_journal_entry', 'entry_id')],
      indexes: [
        SchemaIndex('fin_group_sequence', ['org_id', 'sequence'], unique: true),
        SchemaIndex('fin_group_entry', ['org_id', 'entry_id', 'sequence']),
      ],
    ),
    _table(
      'fin_period_close',
      {
        'period_end': 't',
        'kind': 't',
        'closed_by': 't',
        'closed_at': 'i',
        'reopened_by_id': 't?',
      },
      policy: FinanceTablePolicy.period,
      refs: [_tenant('fin_peri
// ...[truncated]...
```
### `packages/axioma_fiscal/lib/src/infrastructure/schema.dart`
```dart
import 'package:axioma_data/axioma_data.dart';

/// Fiscal queue/journal declarations; all SQL lowering/storage lives in data.
final class FiscalSchemaModule extends SchemaModule {
  @override
  String get key => 'fiscal';
  @override
  List<String> get dependencies => ['core'];
  @override
  Set<String> get prefixes => {'fiscal_'};
  @override
  List<SchemaTable> get tables => durableQueueTables(DurableQueueKind.fiscal);
}

```
### `packages/axioma_regcontent/lib/src/registry/regc_schema.dart`
- Extracted Table Names: `['core_organization']`
```dart
import 'package:axioma_data/axioma_data.dart';

/// Registry and per-role trust metadata. Fresh deployment module; existing
/// populated P7.1 scaffolds require a host migration before adopting this
/// layout.
final class RegcSchemaModule extends SchemaModule {
  /// Optional forward deployment position and host bootstrap package
  /// references.
  RegcSchemaModule({this.installAt, Iterable<SchemaSeed> seeds = const []})
    : _seeds = List.unmodifiable(seeds);

  /// Host-assigned schema lane position.
  final int? installAt;
  final List<SchemaSeed> _seeds;
  @override
  String get key => 'regc';
  @override
  List<String> get dependencies => ['core'];
  @override
  Set<String> get prefixes => {'regc_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  List<SchemaMigration> get migrations => installAt == null
      ? []
      : [
          SchemaMigration(
            schemaVersion: installAt!,
            moduleVersion: 1,
            changes: tables.map(CreateTable.new),
          ),
        ];
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    _table('regc_package', {
      'version': 't',
      'channel': 't',
      'scope': 't',
      'content_schema_version': 'i',
      'signature_meta': 't',
      'manifest_hash': 't',
    }),
    _table(
      'regc_coa_template',
      {'package_id': 't', 'code': 't', 'payload': 't'},
      refs: [_ref('regc_package', 'package_id')],
    ),
    _table(
      'regc_apply_log',
      {
        'package_id': 't',
        'applied_at': 'i',
        'sdk_version': 't',
        'items_applied': 'i',
        'golden_passed': 'b',
        'status': 't',
        'accepted_metadata': 't',
        'error': 't?',
        'supersedes_log_id': 't?',
      },
      refs: [
        _ref('regc_package', 'package_id'),
        _ref('regc_apply_log', 'supersedes_log_id'),
      ],
    ),
    _table(
      'regc_tuf_state',
      {
        'jurisdiction': 't',
        'channel': 't',
        'role': 't',
        'version': 'i',
        'raw_meta': 't',
        'expires_at': 'i',
        'verified_at': 'i',
      },
      indexes: [
        SchemaIndex('regc_tuf_identity', [
          'role',
          'jurisdiction',
          'channel',
        ], unique: true),
      ],
    ),
    _table(
      'regc_channel_subscription',
      {
        'org_id': 't',
        'jurisdiction': 't',
        'channel': 't',
        'region_scope': 't?',
        'scope_key': 't',
        'entitlement_until': 'i?',
        'last_package_id': 't?',
      },
      tenant: true,
      refs: [
        SchemaReference(
          table: 'core_organization',
          columns: ['org_id'],
          targetColumns: ['id'],
        ),
        _ref('regc_package', 'last_package_id'),
      ],
      indexes: [
        SchemaIndex('regc_subscription_identity', [
          'org_id',
          'jurisdiction',
          'channel',
          'scope_key',
        ], unique: true),
      ],
    ),
  ]);
}

SchemaReference _ref(String table, String column) =>
    SchemaReference(table: table, columns: [column], targetColumns: ['id']);
SchemaTable _table(
  String name,
  Map<String, String> fields, {
  bool tenant = false,
  List<SchemaReference> refs = const [],
  List<SchemaIndex> indexes = const [],
}) => SchemaTable(
  name: name,
  tenant: tenant,
  columns: [
    const SchemaColumn('id', StorageType.text),
    const SchemaColumn('created_at', StorageType.int64),
    for (final e in fields.entries)
      SchemaColumn(
        e.key,
        switch (e.value[0]) {
          'i' => StorageType.int64,
          'b' => StorageType.boolean,
          _ => StorageType.text,
        },
        nullable: e.value.endsWith('?'),
        // Legacy failed attempts carry no accepted trust state.
        defaultValue: e.key == 'accepted_metadata' ? '{}' : null,
      ),
  ],
  references: refs,
  indexes: indexes,
);

```
### `packages/axioma_sync/lib/src/schema.dart`
- Extracted Table Names: `['core_organization']`
```dart
import 'package:axioma_data/axioma_data.dart';

/// H9 queue schema, composed by the host on the single Drift schema lane.
final class SyncSchemaModule extends SchemaModule {
  @override
  String get key => 'sync';
  @override
  List<String> get dependencies => ['core'];
  @override
  Set<String> get prefixes => {'sync_'};
  @override
  List<SchemaTable> get tables => [
    _table(
      'sync_outbox',
      [
        _text('idempotency_key'),
        _text('item_type'),
        _text('aggregate_id'),
        _integer('logical_version'),
        _text('payload'),
        _text('policy'),
        _text('status'),
        _integer('attempt_count'),
        _integer('next_attempt_at', nullable: true),
        _text('last_error', nullable: true),
        _integer('created_at'),
      ],
      indexes: [
        SchemaIndex('sync_outbox_key', [
          'org_id',
          'idempotency_key',
        ], unique: true),
        SchemaIndex('sync_outbox_due', ['org_id', 'status', 'next_attempt_at']),
        SchemaIndex('sync_outbox_aggregate', [
          'org_id',
          'item_type',
          'aggregate_id',
          'logical_version',
        ]),
      ],
    ),
    _table(
      'sync_inbox',
      [
        _text('idempotency_key'),
        _text('item_type'),
        _text('payload'),
        _integer('received_at'),
        _text('status'),
        _text('reason', nullable: true),
      ],
      indexes: [
        SchemaIndex('sync_inbox_key', [
          'org_id',
          'idempotency_key',
        ], unique: true),
      ],
    ),
    _table('sync_conflict_log', [
      _text('item_type'),
      _text('aggregate_id'),
      _text('local_payload'),
      _text('remote_payload'),
      _text('resolution'),
      _text('resolver'),
      _text('correlation_id'),
      _integer('created_at'),
    ]),
    _table(
      'sync_conflict_delivery',
      [_text('conflict_id')],
      indexes: [
        SchemaIndex('sync_conflict_delivery_key', [
          'org_id',
          'conflict_id',
        ], unique: true),
      ],
    ),
  ];
}

SchemaColumn _text(String name, {bool nullable = false}) =>
    SchemaColumn(name, StorageType.text, nullable: nullable);
SchemaColumn _integer(String name, {bool nullable = false}) =>
    SchemaColumn(name, StorageType.int64, nullable: nullable);
SchemaTable _table(
  String name,
  List<SchemaColumn> columns, {
  List<SchemaIndex> indexes = const [],
}) => SchemaTable(
  name: name,
  tenant: true,
  columns: [_text('id'), _text('org_id'), ...columns],
  references: [
    SchemaReference(
      table: 'core_organization',
      columns: ['org_id'],
      targetColumns: ['id'],
    ),
  ],
  indexes: indexes,
);

```
### `packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`
- Extracted Table Names: `['ref_activity_set', 'ref_industry_scheme', 'ref_jurisdiction', 'ref_legal_source']`
```dart
import 'package:axioma_data/axioma_data.dart';

/// Replacement ref composition: tax owns its references, other tables are
/// reused.
final class RefTaxSchemaModule extends SchemaModule {
  /// Use instead of RefSchemaModule. Seeds may contain only non-temporal rows.
  RefTaxSchemaModule({Iterable<SchemaSeed> seeds = const [], this.upgradeAt})
    : _seeds = List.unmodifiable(seeds);
  final List<SchemaSeed> _seeds;

  /// Optional host schema revision upgrading empty prior ref scaffolds.
  final int? upgradeAt;
  @override
  String get key => 'ref';
  @override
  Set<String> get prefixes => {'ref_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  List<SchemaMigration> get migrations => [
    if (upgradeAt != null)
      SchemaMigration(
        schemaVersion: upgradeAt!,
        moduleVersion: 1,
        changes: [const UpgradeTaxReferences()],
      ),
  ];
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    ...RefSchemaModule().tables.where(
      (t) => !UpgradeTaxReferences.tables.contains(t.name),
    ),
    SchemaTable(
      name: 'ref_jurisdiction',
      columns: [
        ...temporalColumns,
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('parent_id', StorageType.text, nullable: true),
        const SchemaColumn('kind', StorageType.text),
        const SchemaColumn('code', StorageType.text),
        const SchemaColumn('path', StorageType.text),
        const SchemaColumn('name_i18n', StorageType.text),
      ],
      primaryKey: ['id'],
      temporalKey: ['path'],
      references: [
        SchemaReference(
          table: 'ref_jurisdiction',
          columns: ['parent_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [],
    ),
    SchemaTable(
      name: 'ref_legal_source',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('kind', StorageType.text),
        const SchemaColumn('number', StorageType.text),
        const SchemaColumn('title_i18n', StorageType.text),
        const SchemaColumn('published_at', StorageType.text),
        const SchemaColumn('effective_at', StorageType.text),
        const SchemaColumn('eo_number', StorageType.text),
        const SchemaColumn('url', StorageType.text),
      ],
      primaryKey: ['id'],
      temporalKey: [],
      references: [],
      indexes: [],
    ),
    SchemaTable(
      name: 'ref_activity_set',
      columns: [
        ...temporalColumns,
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('set_key', StorageType.text),
      ],
      primaryKey: ['id'],
      temporalKey: ['set_key'],
      references: [],
      indexes: [],
    ),
    SchemaTable(
      name: 'ref_activity_set_item',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('set_id', StorageType.text),
        const SchemaColumn('scheme', StorageType.text),
        const SchemaColumn('code_prefix', StorageType.text),
      ],
      primaryKey: ['id'],
      temporalKey: [],
      references: [
        SchemaReference(
          table: 'ref_activity_set',
          columns: ['set_id'],
          targetColumns: ['id'],
        ),
        SchemaReference(
          table: 'ref_industry_scheme',
          columns: ['scheme'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [
        SchemaIndex('ref_activity_set_item_key_idx', [
          'set_id',
          'scheme',
          'code_prefix',
        ], unique: true),
      ],
    ),
    SchemaTable(
      name: 'ref_index_coefficient',
      columns: [
        ...temporalColumns,
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('param_key', StorageType.text),
        const SchemaColumn('year', StorageType.int64),
        const SchemaColumn('value_nano', StorageType.int64, nullable: true),
        const SchemaColumn('value_minor', StorageType.int64, nullable: true),
        const SchemaColumn('legal_source_id', StorageType.text),
      ],
      primaryKey: ['id'],
      temporalKey: ['param_key', 'year'],
      references: [
        SchemaReference(
          table: 'ref_legal_source',
          columns: ['legal_source_id'],
          targetColumns: ['id'],
        ),
      ],
      indexes: [],
    ),
    SchemaTable(
      name: '
// ...[truncated]...
```
### `packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`
- Extracted Table Names: `['core_organization', 'doc_document', 'party_party', 'ref_jurisdiction', 'ref_legal_source', 'regc_package', 'tax_bracket', 'tax_calculation', 'tax_deadline_rule', 'tax_rate_schedule', 'tax_regime', 'tax_rule', 'tax_tax']`
```dart
import 'package:axioma_data/axioma_data.dart';

/// Tax-owned schemas; the host supplies core/doc/ref and regc_package modules.
final class TaxSchemaModule extends SchemaModule {
  /// Optional host upgrade revision and non-temporal bootstrap content.
  TaxSchemaModule({
    Iterable<SchemaSeed> seeds = const [],
    this.installAt,
    this.rawStateUpgradeAt,
  }) : _seeds = List.unmodifiable(seeds) {
    if (rawStateUpgradeAt != null &&
        (rawStateUpgradeAt! < 1 ||
            (installAt != null && rawStateUpgradeAt! <= installAt!))) {
      throw ArgumentError('Raw state upgrade must follow tax installation');
    }
  }
  final List<SchemaSeed> _seeds;

  /// Revision at which these new tables are installed in an existing database.
  final int? installAt;

  /// Host schema revision adding D54's exact raw carrier to an existing tax
  /// installation. Legacy raw rows must be rebuilt, never converted from int.
  final int? rawStateUpgradeAt;

  static const _rawColumn = SchemaColumn(
    'raw_decimal',
    StorageType.text,
    nullable: true,
  );
  @override
  String get key => 'tax';
  @override
  List<String> get dependencies => ['core', 'doc', 'ref'];
  @override
  Set<String> get prefixes => {'tax_'};
  @override
  List<SchemaSeed> get seeds => _seeds;
  @override
  List<SchemaMigration> get migrations => [
    if (installAt != null)
      SchemaMigration(
        schemaVersion: installAt!,
        moduleVersion: 1,
        changes: tables.map(
          (table) => CreateTable(
            rawStateUpgradeAt != null && table.name == 'tax_payer_state'
                ? SchemaTable(
                    name: table.name,
                    columns: table.columns.where(
                      (c) => c.name != 'raw_decimal',
                    ),
                    primaryKey: table.primaryKey,
                    tenant: table.tenant,
                    references: table.references,
                    indexes: table.indexes,
                  )
                : table,
          ),
        ),
      ),
    if (rawStateUpgradeAt != null)
      SchemaMigration(
        schemaVersion: rawStateUpgradeAt!,
        moduleVersion: 2,
        changes: [const AddColumn('tax_payer_state', _rawColumn)],
      ),
  ];
  @override
  late final List<SchemaTable> tables = List.unmodifiable([
    SchemaTable(
      name: 'tax_tax',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('code', StorageType.text),
        const SchemaColumn('name_i18n', StorageType.text),
        const SchemaColumn('level', StorageType.text),
        const SchemaColumn('administrator', StorageType.text),
        const SchemaColumn('attrs', StorageType.text),
      ],
      primaryKey: ['code'],
      temporalKey: [],
      references: [],
      indexes: [
        SchemaIndex('tax_tax_id_idx', ['id'], unique: true),
      ],
    ),
    SchemaTable(
      name: 'tax_regime',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('code', StorageType.text),
        const SchemaColumn('name_i18n', StorageType.text),
        const SchemaColumn('payer_kinds', StorageType.text),
        const SchemaColumn(
          'experiment_until',
          StorageType.text,
          nullable: true,
        ),
        const SchemaColumn('freeze_until', StorageType.text, nullable: true),
        const SchemaColumn('compatible_with', StorageType.text),
      ],
      primaryKey: ['code'],
      temporalKey: [],
      references: [],
      indexes: [
        SchemaIndex('tax_regime_id_idx', ['id'], unique: true),
      ],
    ),
    SchemaTable(
      name: 'tax_rate_schedule',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('application', StorageType.text),
        const SchemaColumn('base_ref', StorageType.text),
      ],
      primaryKey: ['id'],
      temporalKey: [],
      references: [],
      indexes: [],
    ),
    SchemaTable(
      name: 'tax_bracket',
      columns: [
        const SchemaColumn('id', StorageType.text),
        const SchemaColumn('created_at', StorageType.int64),
        const SchemaColumn('schedule_id', StorageType.text),
        const SchemaColumn('seq', StorageType.int64),
        const SchemaColumn('lower_minor', StorageTyp
// ...[truncated]...
```


### 6.1 Полный реестр всех `SchemaTable` в `packages/erp-sdk` (100% без усечения)

- **`authz_role`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=False`): `id:text, created_at:int64, version:int64, org_id:text, key:text, kind:text, title:text, cloned_from_role_id:text, status:text`
- **`authz_ability`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=False`): `id:text, created_at:int64, version:int64, key:text, source:text, resource_type:text, action:text, sensitivity:text, risk_class:text, ai_forbidden:boolean, title:text, status:text`
- **`authz_role_ability`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=True`): `id:text, created_at:int64, version:int64, org_id:text, role_id:text, ability_id:text, condition_axf:text`
- **`authz_user_role`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=True`): `id:text, created_at:int64, version:int64, org_id:text, user_id:text, role_id:text, valid_from:int64, valid_to:int64, granted_by:text, grant_reason:text`
- **`authz_policy`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=False`): `id:text, created_at:int64, version:int64, org_id:text, target_kind:text, target_key:text, condition_axf:text, effect:text, obligations:text, priority:int64, source:text`
- **`authz_delegation`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=True`): `id:text, created_at:int64, version:int64, org_id:text, from_user_id:text, to_user_id:text, scope_kind:text, role_id:text, ability_id:text, resource_ref:text, expires_at:int64, granted_at:int64, reason:text, revoked_at:int64, revoked_by:text`
- **`authz_resource_grant`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=True`): `id:text, created_at:int64, version:int64, org_id:text, subject_user_id:text, edge_kind:text, resource_type:text, resource_id:text, ability_id:text, granted_by:text, valid_to:int64`
- **`authz_sod_rule`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=False`): `id:text, created_at:int64, version:int64, org_id:text, ability_a_id:text, ability_b_id:text, severity:text, scope:text, rationale:text, source:text`
- **`authz_role_review`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=True`): `id:text, created_at:int64, version:int64, org_id:text, role_id:text, user_role_id:text, reviewed_by:text, reviewed_at:int64, verdict:text, next_due:int64`
- **`authz_read_audit`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=True`): `id:text, created_at:int64, version:int64, org_id:text, user_id:text, actor_kind:text, initiator_user_id:text, resource_type:text, resource_id:text, sensitivity:text, occurred_at:int64, channel:text, count:int64`
- **`authz_approval`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=True`): `id:text, created_at:int64, version:int64, org_id:text, resource_type:text, resource_id:text, ability_id:text, first_approver_id:text, first_approved_at:int64, required_count:int64, status:text, reason:text`
- **`authz_rules_version`** (`packages/axioma_authz/lib/src/schema/authz_schema.dart`, `tenant=True`): `id:text, created_at:int64, version:int64, org_id:text, subject_user_id:text, bumped_at:int64, cause:text`
- **`mode_migration_run`** (`packages/axioma_data/lib/src/etl/mode_migration.dart`, `tenant=False`): `id:text, created_at:int64, org_id:text, source_installation:text, snapshot_digest:text, snapshot:text, state:text, checkpoint:text`
- **`sync_authority`** (`packages/axioma_data/lib/src/jobs/durable_jobs.dart`, `tenant=True`): `id:text, org_id:text, resource:text, node_id:text, token:text`
- **`cmd_receipt`** (`packages/axioma_data/lib/src/schema/modules/command_schema.dart`, `tenant=True`): `id:text, org_id:text, created_at:int64, command_key:text, idempotency_key:text, fingerprint:text, receipt_version:int64, state:text, result:text`
- **`core_organization`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=False`): `id:text, created_at:int64, name:text, country_jurisdiction_id:text, functional_currency:text, self_party_id:text, settings:text, period_locked_until:int64, deleted_at:int64`
- **`core_user`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=False`): `id:text, created_at:int64, email:text, password_hash:text, name:text, status:text`
- **`core_membership`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, user_id:text, role:text, direction_scope:text`
- **`party_party`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, kind:text, name:text, name_sort_key:text, ext:text, is_active:boolean`
- **`party_identifier_scheme`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=False`): `id:text, created_at:int64, scheme_key:text, validation:text`
- **`party_identifier`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, party_id:text, scheme_id:text, value:text, source:text, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`party_industry_code`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, party_id:text, scheme_id:text, code:text`
- **`party_status`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, party_id:text, status_kind_id:text, source:text, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`party_registration`** (`packages/axioma_data/lib/src/schema/modules/core_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, party_id:text, jurisdiction_id:text, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`doc_document`** (`packages/axioma_data/lib/src/schema/modules/doc_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, doc_type:text, number:text, doc_date:int64, party_id:text, status:text, currency:text, total_minor:int64, total_tax_minor:int64, tax_calculation_id:text, origin:text, ext:text, posted_at:int64, posted_by:text`
- **`doc_line`** (`packages/axioma_data/lib/src/schema/modules/doc_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, document_id:text, line_no:int64, product_ref:text, qty_nano:int64, price_minor:int64, amount_minor:int64, tax_rule_version_id:text, tax_amount_minor:int64, ext:text`
- **`doc_draft_entry`** (`packages/axioma_data/lib/src/schema/modules/doc_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, status:text, source:text, proposed_fields:text, revision:int64, journal_entry_id:text`
- **`doc_attachment`** (`packages/axioma_data/lib/src/schema/modules/doc_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, document_id:text, draft_id:text, s3_key:text, sha256:text, ocr_result:text, retention_until:int64`
- **`ext_field_def`** (`packages/axioma_data/lib/src/schema/modules/ext_schema.dart`, `tenant=False`): `created_at:int64, org_id:text, scope_key:text, entity:text, owner:text, field_key:text, value_type:text, enum_values:text, indexed:boolean, required:boolean, label_i18n:text`
- **`ext_plugin`** (`packages/axioma_data/lib/src/schema/modules/ext_schema.dart`, `tenant=False`): `id:text, created_at:int64, plugin_key:text, version:text, min_sdk_version:text, manifest:text, status:text`
- **`ext_plugin_schema_version`** (`packages/axioma_data/lib/src/schema/modules/ext_schema.dart`, `tenant=False`): `id:text, created_at:int64, plugin_key:text, schema_version:int64, applied_at:int64, migration_hash:text`
- **`ext_plugin_org`** (`packages/axioma_data/lib/src/schema/modules/ext_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, plugin_key:text, enabled:boolean`
- **`imp_batch`** (`packages/axioma_data/lib/src/schema/modules/imp_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, source:text, status:text`
- **`imp_row`** (`packages/axioma_data/lib/src/schema/modules/imp_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, batch_id:text, raw:text, dedup_hash:text, bank_transaction_id:text`
- **`ref_jurisdiction`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, parent_id:text, kind:text, code:text, path:text, name_i18n:text, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`ref_currency`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, code:text, numeric_code:text, minor_exponent:int64, rounding_mode_amount:text, rounding_mode_price:text, override_source:text`
- **`ref_legal_source`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, kind:text, number:text, title_i18n:text, published_at:int64, effective_at:int64, eo_number:text, url:text`
- **`ref_exchange_rate`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, currency_from:text, currency_to:text, rate_type:text, rate_date:int64, source:text, rate_nano:int64, method:text`
- **`ref_party_status_kind`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, status_key:text, name_i18n:text`
- **`ref_article`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, name:text, name_sort_key:text, is_active:boolean, parent_path:text, is_sensitive:boolean`
- **`ref_direction`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, name:text, name_sort_key:text, is_active:boolean`
- **`ref_industry_scheme`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, scheme_key:text, name_i18n:text`
- **`ref_rate_source`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, source_key:text, name_i18n:text`
- **`ref_activity_set`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, set_key:text, jurisdiction_id:text, legal_source_id:text, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`ref_activity_set_item`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, set_id:text, scheme_id:text, code_prefix:text, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`ref_index_coefficient`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, param_key:text, year:int64, value_nano:int64, jurisdiction_id:text, legal_source_id:text, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`ref_production_calendar`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, jurisdiction_id:text, cal_date:int64, day_kind:text, year:int64, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`ref_working_week`** (`packages/axioma_data/lib/src/schema/modules/ref_schema.dart`, `tenant=False`): `id:text, created_at:int64, jurisdiction_id:text, weekday_mask:int64, valid_from:int64, valid_to:int64, recorded_at:int64, superseded_by_id:text`
- **`rpt_metric_dependency`** (`packages/axioma_data/lib/src/schema/modules/rpt_schema.dart`, `tenant=False`): ``
- **`rpt_definition_line`** (`packages/axioma_data/lib/src/schema/modules/rpt_schema.dart`, `tenant=False`): ``
- **`rpt_definition_mapping`** (`packages/axioma_data/lib/src/schema/modules/rpt_schema.dart`, `tenant=False`): `valid_to:int64, value_minor:int64`
- **`sys_audit_record`** (`packages/axioma_data/lib/src/schema/modules/sys_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, actor_kind:text, actor_id:text, initiator_user_id:text, action:text, object_type:text, object_id:text, old_json:text, new_json:text, reason:text, correlation_id:text`
- **`lic_state`** (`packages/axioma_data/lib/src/schema/modules/sys_schema.dart`, `tenant=False`): `id:text, created_at:int64, lease:text, verification_state:text, updated_at:int64`
- **`sys_projection_state`** (`packages/axioma_data/lib/src/schema/modules/sys_schema.dart`, `tenant=True`): `id:text, created_at:int64, org_id:text, projection_key:text, version:int64, state:text, watermark:int64, valid:boolean, updated_at:int64`
- **`fin_account_version`** (`packages/axioma_finance/lib/src/infrastructure/schema/fin_schema.dart`, `tenant=True`): `created_at:int64, org_id:text, account_id:text, name_i18n:text, parent_path:text`
- **`ref_jurisdiction`** (`packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`, `tenant=False`): `created_at:int64, parent_id:text, kind:text, code:text, path:text, name_i18n:text`
- **`ref_legal_source`** (`packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`, `tenant=False`): `id:text, created_at:int64, kind:text, number:text, title_i18n:text, published_at:text, effective_at:text, eo_number:text, url:text`
- **`ref_activity_set`** (`packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`, `tenant=False`): `created_at:int64, set_key:text`
- **`ref_activity_set_item`** (`packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`, `tenant=False`): `id:text, created_at:int64, set_id:text, scheme:text, code_prefix:text`
- **`ref_index_coefficient`** (`packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`, `tenant=False`): `created_at:int64, param_key:text, year:int64, value_nano:int64, value_minor:int64, legal_source_id:text`
- **`ref_production_calendar`** (`packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`, `tenant=False`): `created_at:int64, jurisdiction_id:text, cal_date:text, day_kind:text, year:int64, legal_source_id:text`
- **`ref_working_week`** (`packages/axioma_tax/lib/src/infrastructure/schema/ref_tax_schema.dart`, `tenant=False`): `created_at:int64, jurisdiction_id:text, weekday_mask:int64`
- **`tax_tax`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=False`): `id:text, created_at:int64, code:text, name_i18n:text, level:text, administrator:text, attrs:text`
- **`tax_regime`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=False`): `id:text, created_at:int64, code:text, name_i18n:text, payer_kinds:text, experiment_until:text, freeze_until:text, compatible_with:text`
- **`tax_rate_schedule`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=False`): `id:text, created_at:int64, application:text, base_ref:text`
- **`tax_bracket`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=False`): `id:text, created_at:int64, schedule_id:text, seq:int64, lower_minor:int64, lower_param_ref:text, rate_nano:int64, fixed_minor:int64, min_minor:int64, max_minor:int64`
- **`tax_rule`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=False`): `created_at:int64, rule_key:text, tax_code:text, regime_code:text, rule_kind:text, jurisdiction_id:text, applicability:text, date_basis:text, value_nano:int64, schedule_id:text, formula:text, rounding:text, priority:int64, legal_source_id:text, freeze_until:text, content_package_id:text`
- **`tax_deadline_rule`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=False`): `created_at:int64, rule_key:text, tax_code:text, kind:text, formula:text, shift_policy:text`
- **`tax_obligation`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=True`): `id:text, org_id:text, created_at:int64, tax_code:text, period_key:text, due_on:text, amount_minor:int64, status:text, deadline_rule_version_id:text`
- **`tax_payer_state`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=True`): `id:text, org_id:text, created_at:int64, party_id:text, metric_key:text, period_year:int64, as_of:text, value_minor:int64, value_nano:int64, source_watermark:int64, rebuilt_at:int64`
- **`tax_calculation`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=True`): `id:text, org_id:text, created_at:int64, calculated_at:int64, engine_version:text, ruleset_knowledge_at:int64, facts_hash:text, facts_snapshot:text, document_id:text, total_tax_minor:int64, status:text`
- **`tax_calc_step`** (`packages/axioma_tax/lib/src/infrastructure/schema/tax_schema.dart`, `tenant=True`): `id:text, org_id:text, created_at:int64, calculation_id:text, seq:int64, tax_code:text, rule_version_id:text, step_kind:text, base_minor:int64, rate_nano:int64, result_minor:int64, bracket_id:text, note:text, legal_source_id:text`
