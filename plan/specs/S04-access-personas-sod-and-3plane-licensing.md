# S04. Безопасность, Роли, Активные Персоны, Адаптивный SoD и 3-Плоскостное Лицензирование

> **Статус:** `Wave 3 Normative Specification (Axis S04 — Locked)`
> **Базовые решения:** [DECISIONS.md](../DECISIONS.md), [ADR-001..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-009..ADR-016](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-035..ADR-040](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [ADR-051](../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-058..ADR-065](../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066..ADR-075](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Смежные спецификации:** [S01 Паритет схем и RLS](./S01-database-schema-parity-and-rls-matrix.md), [S02 Сквозные потоки учёта и налогов](./S02-e2e-accounting-tax-and-ecosystem-flows.md), [S03 Контракты REST, Wire, MCP и ATCP](./S03-contracts-rest-wire-mcp-atcp-and-finbridge.md), [S05 Формальные инварианты и Upstream PRs](./S05-formal-invariants-golden-tax-and-upstream-prs.md).

---

## 1. Назначение и архитектурный периметр оси `S04`

Спецификация `S04` фиксирует сквозную модель управления доступом, ролевой композиции интерфейса, разделения полномочий (`SoD`), полевой защиты коммерческой и зарплатной тайны (`FLS`), конвейера B2B2C-бухфирмы (`L0..L3`) и криптографического лицензирования `AiFina 2.0` одинаково для всех трёх контуров поставки (`Cloud SaaS`, `Local Server On-Prem`, `Standalone Desktop`).

Модель опирается на живые верифицированные пакеты ядра `packages/erp-sdk` (`axioma_authz`, `axioma_core`, `axioma_data`, `axioma_mcp`, `axioma_plugins`, `axioma_ui`) и экосистемные сервисы `Tariffler` (`trf_*`), `ControLLM`, `Billium` и `Proxyma` без дублирования движков авторизации и без продуктовых хардкодов внутри `erp-sdk` ([ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md)).

### Навигационная карта спецификации `S04`

| Документ | Зона нормативной ответственности | Ключевые артефакты, таблицы и классы |
| :--- | :--- | :--- |
| **[01. Привилегии, роли и матрица Активной Персоны](./access/01-abilities-roles-and-active-persona-matrix.md)** | Полный каталог `authz_ability` по 17 предметным и 3 системным доменам (`write_tier 0..3`, `ai_forbidden`, `requires_mfa`), реестр запрещённых для ИИ операций, 8 канонических персон, закон `\|active_persona\| = 1` (`< 50 мс`) и статический `SoD` по объединению всех ролей пользователя. | `Pdp`, `Snapshot`, `RoleRepository`, `builtin_roles.dart`, `authz_ability`, `authz_role`, `authz_role_ability`, `authz_user_role`, `authz_rules_version`, `SessionImpl`, `ShellPersona`, `ProgressiveDisclosureRouter`. |
| **[02. Правила SoD, защита `is_sensitive` и конвейер партнёра](./access/02-sod-rules-is-sensitive-and-partner-conveyor.md)** | Матрица `authz_sod_rule` (динамический `SoD` по `principal_id`, защёлка первого платежа на новый IBAN `SOD-01`, `max_delegation_depth = 1`, `run_as` re-check), защита счёта `70` (`k >= 3` и топ-1 `<= 50%`, годовая липкость), наследование `is_sensitive_entry` и паритет `OverlaySandbox`, синхронный `AuditReadObligation`, конвейер `L0` (`< 1 с` отзыв `staff_epoch`, 1-клик `Handover` с очисткой ИИ-грантов и `MCHD_REVOKE_PENDING`). | `ApprovalRepository`, `AuthzAudit`, `AuditReadObligation`, `DualControlObligation`, `authz_sod_rule`, `authz_approval`, `authz_read_audit`, `MandatorySecurityRewriter`, `PiiScrubber`, `PartnerStaffEpochCache`, `cp_partner_*`. |
| **[03. 3-плоскостное лицензирование `.axlic`, слоты Tariffler и квоты](./access/03-3plane-licensing-tariffler-slots-and-quotas.md)** | Стандарт `AxiomaEntitlementEnvelope v1` (`.axlic`, подпись `AxlicIssuerService`, счётчик `cp_account_entitlement` `409 STALE_ENVELOPE_SEQ` vs `403 INVALID_SIGNATURE`, замок `maxActiveOrgs`), `Plane A` (`paidThroughPeriod`, `3/5` HW re-bind), `Plane B` (`.atcp` v2), `Plane C` (`slotPaidThrough`, `tarifflerPolicyEpoch`, двухфазный журнал `ControLLM` `RESERVE -> SETTLE \| EXPIRE_RELEASE`) и 5 фаз `EntitlementStateMachine` (`ACTIVE`, `WARN_EXPIRING`, `GRACE_FULL_ACCESS`, `LEGACY_STATUTORY_COMPLETION`, `EXPIRED_READ_EXPORT_ONLY`). | `AxlicIssuerService`, `Ed25519LicenseVerifier`, `OfflineLease`, `EntitlementStateMachine`, `EntitlementGate`, `lic_state`, `cp_account_entitlement`, `regc_channel_subscription`, `SignedSnapshotExporter`, `ControLlmBillingModelTransport`, `MonotonicClockGuard`, `RuntimeAuthority`. |

---

## 2. Шестислойный конвейер авторизации, защиты данных и лицензирования (Defense-in-Depth)

Ни одна команда `CommandBus`, аналитический запрос `SemanticQuery`, вызов инструмента `MCP 2026-07-28` или фоновая задача `DurableJobStorage` не обращаются к данным напрямую: каждый запрос проходит детерминированный **6-слойный конвейер fail-closed барьеров** с суммарными накладными расходами `p99 <= 2.5 мс` на OLTP-запрос.

```mermaid
flowchart TB
    REQ["Входящий запрос: UI AXF / REST Relic / Stateless MCP 2026-07-28 / Flex-Wire"]

    subgraph L1["Слой 1: Идентификация, федерация L0..L3 и Активная Персона (PEP)"]
        AUTHN["Проверка OAuth 2.1 / Passkey / X-Flex-Sibling-Token (Ed25519 + JCS, TTL 45 с)"]
        EPOCH["Сверка PartnerStaffEpochCache (<= 500 мс) + engagement_epoch + policy_epoch"]
        PERS["SessionImpl: |active_persona| == 1 + ActorKind + HumanActorProof (MFA / УКЭП)"]
    end

    subgraph L2["Слой 2: Трёхплоскостной гейт лицензий и квот (.axlic + Tariffler)"]
        LIC["EntitlementStateMachine (Plane A/B/C) + RuntimeAuthority (writer_epoch)"]
        QUOTA["Проверка слотов app:accounting, conf:*, addon:* и резерва ControLLM reserve_v2"]
    end

    subgraph L3["Слой 3: Потолок ИИ-агентов и защита от Prompt Injection (axioma_agentools L3)"]
        AICEIL["Блок ai_forbidden == true + ForbiddenContextArgumentGuard (0 org_id в args)"]
        TAINT["FrozenPlanBounds + барьер session.isTainted + маршрутизация write_tier 0..3"]
    end

    subgraph L4["Слой 4: Вычисление решения в памяти PDP (axioma_authz, p99 = 2 мкс)"]
        SNAP["Snapshot по authz_rules_version (0 TTL) + позитивные гранты ролей и делегирований"]
        ABAC["Вычисление предикатов AxfExpr (condition_axf: лимиты сумм, ЦФО, статусы)"]
    end

    subgraph L5["Слой 5: Синхронные обязательства, SoD и 4-глаза (Obligation Executor)"]
        SOD["authz_sod_rule: SOLO_FASTTRACK (advisory + аудит) vs CONTROLLED_MATRIX (403)"]
        OBL["DualControl (authz_approval) + ReasonRequired + AuditRead (authz_read_audit в TX)"]
    end

    subgraph L6["Слой 6: Принудительная изоляция хранения и FLS (axioma_data)"]
        GUC["1-RTT 8-GUC пролог Pool.runTx + парный PG 19 FORCE RLS (axg_tenant + axg_scope)"]
        FLS["MandatorySecurityRewriter (обе ноги ГК, k >= 3 на сч. 70) + PiiScrubber / PII Vault"]
    end

    REQ --> AUTHN --> EPOCH --> PERS --> LIC --> QUOTA --> AICEIL --> TAINT --> SNAP --> ABAC --> SOD --> OBL --> GUC --> FLS
```

### Детальная спецификация 6 слоёв конвейера

| Слой | Владелец в коде | Проверяемый инвариант | Код отказа при нарушении | Бюджет задержки |
| :--- | :--- | :--- | :--- | :--- |
| **1. Edge Identity & Persona** | `apps/aifina-server` (`FlexWireAuthGuard`), `axioma_core` (`SessionImpl`), `PartnerStaffEpochCache` | Подлинность `identity_id`, актуальность `staff_epoch` и `engagement_epoch` (отзыв `< 1 с`), принадлежность `active_persona` множеству разрешённых ролей субъекта (`\|active_persona\| = 1`). | `401 aifina.auth.unauthenticated`, `403 aifina.auth.partner_staff_revoked`, `409 aifina.auth.policy_epoch_stale` | `<= 0.3 мс` (in-memory кэш) |
| **2. 3-Plane Licensing & Fence** | `axioma_core` (`EntitlementStateMachine`, `Ed25519LicenseVerifier`), `axioma_plugins` (`EntitlementGate`), `axioma_data` (`RuntimeAuthority`) | Соответствие операции 5 фазам `.axlic` после `IdempotencyReplayProbe` (`INV-BILL-2`: чтение и экспорт открыты всегда; закрытие и отчётность оплаченных периодов `<= paidThroughPeriod` работают в `LEGACY_STATUTORY_COMPLETION`; новые периоды требуют `ACTIVE` / `WARN_EXPIRING` / `GRACE_FULL_ACCESS`; пиннинг допуска на старт `close_run_id`) и валидность `RuntimeAuthorityToken`. | `402 aifina.license.read_only_grace_expired`, `402 aifina.license.slot_not_entitled`, `423 aifina.sys.fenced_reconciliation` | `<= 0.1 мс` (срез в памяти) |
| **3. AI / MCP Safety Ceiling** | `axioma_agentools` (`AxiomaToolCoordinator`), `axioma_mcp` (`ForbiddenContextArgumentGuard`), `Proxyma` (`DraftOnlyPayloadGuard`) | Полное исключение `ai_forbidden = true` для `ActorKind.ai` и делегированных сессий (`INV-ASSIST-1`), токенный фильтр контекстных аргументов, воздушный шлюз `Two-Session Taint Airlock` и перепроверка `Proposal v2` в `TX2` (`INV-ASSIST-3`). | `403 aifina.auth.ai_execution_forbidden`, `400 aifina.validation.boundary_arg_forbidden`, `403 aifina.auth.permission_denied` | `<= 0.2 мс` |
| **4. In-Memory PDP Decision** | `axioma_authz` (`Pdp.can()`, `QueryAuthz`, `Snapshot`, `CanonicalDecisionTrace`) | Deny-by-default проверка позитивных привилегий `authz_role_ability`, живых делегирований `authz_delegation` (`max_depth = 1`, сверка делеганта `from_user_id`), живая перепроверка фоновых задач `run_as`, `authz_resource_grant` и `AxfExpr`. | `403 aifina.auth.permission_denied` (с полным `DecisionRef` для `explain()`) | `p99 = 0.002 мс` (`2 мкс` AOT) |
| **5. Adaptive SoD & Obligations** | `axioma_core` (`AuthzMiddleware`, `CommandObligationExecutor`), `axioma_authz` (`ApprovalRepository`, `AuthzAudit`) | Статический `SoD` по объединению всех ролей в `org_id` и динамический `SoD` по человеку `principal_id = coalesce(on_behalf_of, initiator_user_id, actor_id)` (вкл. защёлку первого платежа на новый IBAN `SOD-01`), `first_approver_id != principal_id` и синхронный `authz_read_audit` в TX (`Δ1`). | `403 aifina.auth.sod_conflict`, `428 aifina.auth.dual_control_required`, `403 aifina.auth.tax_hygiene_cross_inn_ban` | `<= 0.8 мс` (внутри TX) |
| **6. Storage RLS, FLS & PII** | `axioma_data` (`AuthorizedDataAccess`, `renderRls`, `MandatorySecurityRewriter`), `axioma_authz` (`TableSpec`), `PiiScrubber` | Атомарный 1-RTT 8-GUC пролог транзакции, парный PostgreSQL 19 `ENABLE + FORCE RLS`, наследование `is_sensitive_entry` на затратные ноги и зеркальный `MandatorySecurityRewriter` в `OverlaySandbox`, `k >= 3` + топ-1 `<= 50%` на счёте `70` и `0` байт ПДн в леджере (`INV-PII-ZERO-LEDGER`, AAD без `kek_version` для ротации KEK за `O(subjects)`). | `0` строк на выходе `SELECT` / `403 aifina.auth.permission_denied` / `SemanticReject` (`INV-SEM-2`) | `<= 1.0 мс` (1-RTT пролог + `InitPlan`) |

---

## 3. Привязка к живым пакетам и схемам `packages/erp-sdk` и экосистемы Axioma

Все спецификации `access/01..03` используют исключительно подтверждённые аудитом публичные типы и физические таблицы без создания параллельных схем:

1. **Ядро авторизации `packages/axioma_authz` + контракты `contracts/axioma_contracts`:**
   - Публичные интерфейсы и модели: `Authz`, `QueryAuthz`, `Subject`, `ResourceRef`, `AuthzContext`, `Decision`, `Effect`, `Obligation` (`ConfirmObligation`, `AuditReadObligation`, `ReasonRequiredObligation`, `DualControlObligation`), `DecisionTrace`, `CanonicalDecisionTrace`, `TraceStore`, `QueryAuthorization` (`QueryPermit`, `QueryScope`, `QueryDenied`).
   - Реализации движка: `Pdp`, `Snapshot`, `Role`, `Assignment`, `Delegation`, `ResourceGrant`, `Ability`, `Policy`, `CompiledSource`, `TableSpec` (`rls_compiler.dart`), `RoleRepository`, `ApprovalRepository`, `AuthzAudit`, `AuthorizedRead`, `builtin_roles.dart`.
   - 12 таблиц `AuthzSchemaModule` (`authz_schema.dart`): `authz_role`, `authz_ability`, `authz_role_ability`, `authz_user_role`, `authz_policy`, `authz_delegation`, `authz_resource_grant`, `authz_sod_rule`, `authz_role_review`, `authz_read_audit`, `authz_approval`, `authz_rules_version` (детальный DDL зафиксирован в [S01 Паритет схем и RLS](./S01-database-schema-parity-and-rls-matrix.md)).
2. **Жизненный цикл команд и лицензий `packages/axioma_core` + `packages/axioma_plugins`:**
   - Конвейер `CommandBusImpl`: `AuthzMiddleware`, `CommandAuthorization`, `CommandAuthzResolver`, `CommandObligationExecutor`, `CommandDecisionRecorder`, `AuthzDenySink`, `AuditMiddleware` (`sys_audit_record`), `IdempotencyMiddleware` (`cmd_receipt`), `SessionImpl`, `ManifestPermissions`.
   - Контур лицензий и плагинов: `LicenseVerifier`, `Ed25519LicenseVerifier`, `OfflineLease`, `EntitlementState`, `EntitlementStateMachine`, `EntitlementGate`, `PermissionEnforcement` (`PluginCapability`), `CompatGate`, таблицы `lic_state` (`sys_schema.dart`), `ext_plugin_org` (`ext_schema.dart`) и `regc_channel_subscription` (`regc_schema.dart`).
3. **Хранилище, аналитика и синхронизация `packages/axioma_data`:**
   - Репозиторный барьер `AuthorizedDataAccess` и `RepositoryReadAuthorization` (закрытый от capability-escape по аудиту `AUD-01..17`), кодогенератор `renderRls` и дифф-верификатор `rls_tools.dart` (`catalog_diff.dart`), аналитический компилятор `SemanticQuery` + `MandatorySecurityRewriter` ([ADR-060](../decisions/09-studio-sdk-agentools-and-ai.md)), внешний анкер `RuntimeAuthority` (`sync_authority`) и онлайн-переезд `ModeMigration` (`mode_migration_run`).
4. **Экосистемные сервисы коммерциализации и сетевого периметра:**
   - **`packages/tariffler` + `apps/control-plane` (`AxlicIssuerService`):** `Tariffler` ведёт битемпоральное управление тарифами и ортогональными слотами (`slot = 'plan'`, `slot = 'app:accounting'`, `conf:*`, `addon:*`), ревизии `trf_assignment_revisions`, счётчики `SeatOccupancy` / `StorageGauge`, гранты `FiniteGrants` и экспортирует продуктово-нейтральный `SignedSnapshot` (`policy_epoch`), а `AxlicIssuerService` в `apps/control-plane` выступает единственным компилятором и подписантом конверта `.axlic` с защитой от отката `envelopeSeq` ([ADR-014](../decisions/02-tenancy-access-licensing-and-whitelabel.md)).
   - **`controllm` + `billium/packages/contracts-dart`:** Ed25519 тарифные карты LLM, целочисленный `BCMath` / `BigInt` учёт токенов без `float`, crash-safe двухфазный журнал `RESERVE -> SETTLE | EXPIRE_RELEASE` под `SELECT ... FOR UPDATE` и проверка `CapabilitiesNegotiator.checkTokenOverage` (`per_unit@2`, [ADR-065](../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066](../decisions/10-ecosystem-reghub-verification-and-swarm.md)).
   - **`proxyma`:** управляемый ГОСТ mTLS / JWS egress с фильтром `DraftOnlyPayloadGuard` (вырезание подписей платежей на транспортном уровне, [ADR-038](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [ADR-040](../decisions/05-edo-ukep-archive-and-bank-treasury.md)) и изоляцией маршрутов по ст. 86 НК РФ ([ADR-010](../decisions/02-tenancy-access-licensing-and-whitelabel.md)).

---

## 4. Сводная матрица сквозных инвариантов безопасности и лицензирования

Полные математические формулировки, property-генераторы `kiri_check` и CI-гейты верифицируются в [S05 Формальные инварианты и Upstream PRs](./S05-formal-invariants-golden-tax-and-upstream-prs.md); проводные коды ошибок REST/MCP и заголовки контекста зафиксированы в [S03 Контракты REST, Wire, MCP и ATCP](./S03-contracts-rest-wire-mcp-atcp-and-finbridge.md); сквозные пользовательские сценарии закрытия периода, платежей и сдачи отчётности — в [S02 Сквозные потоки учёта и налогов](./S02-e2e-accounting-tax-and-ecosystem-flows.md).

| Код инварианта | Нормативное требование | Детальная спека оси `S04` | Блокирующий гейт CI / Runtime |
| :--- | :--- | :--- | :--- |
| **`INV-PERSONA-SINGLE`** | Сессия в каждый момент времени удерживает ровно одну активную персону (`\|active_persona\| = 1`); переключение укладывается в `< 50 мс` с синхронным пересчётом меню `AXF`, среза `MCP` и GUC `axioma.active_persona`. | [access/01 §4–§5](./access/01-abilities-roles-and-active-persona-matrix.md) | `persona_switch_latency_and_isolation_test.dart` |
| **`INV-AI-FORBIDDEN-BAN`** | Ни один инструмент или команда с `ai_forbidden = true` (подпись и отправка платежей, сдача деклараций, подпись УКЭП, `Hard Seal`, шреддинг ПДн, выдача ролей, оверрайд лицензий) физически не может быть вызван или делегирован `ActorKind.ai`. | [access/01 §3](./access/01-abilities-roles-and-active-persona-matrix.md) | `ai_forbidden_3barrier_exhaustive_test.dart` + `DraftOnlyPayloadGuard` |
| **`INV-SOD-ADAPTIVE`** | В режиме `CONTROLLED_MATRIX` статический `SoD` проверяет объединение всех ролей в `org_id`, динамический `SoD` сверяет человека `principal_id` (вкл. защёлку первого платежа на новый IBAN `SOD-01`), `max_delegation_depth = 1`; правило ст. 86 НК РФ неотключаемо везде. | [access/02 §1](./access/02-sod-rules-is-sensitive-and-partner-conveyor.md) | `sod_adaptive_modes_and_dual_control_test.dart` |
| **`INV-FLS-K3-AUDIT`** | Обороты счёта `70` публикуются сводно только при `k >= 3` **и** доле топ-1 `<= 50%` (годовая липкость на `26`), `is_sensitive_entry` наследуется на затратные ноги и фильтруется в т.ч. в `OverlaySandbox`, а чтение ФОТ/ПДн пишет в `authz_read_audit` внутри TX (`Δ1`). | [access/02 §2](./access/02-sod-rules-is-sensitive-and-partner-conveyor.md) | `fls_subtraction_attack_and_audit_tx_test.dart` |
| **`INV-PARTNER-REVOKE-1S` & `HANDOVER`** | Инкремент `staff_epoch` гасит доступ сотрудника `L0`, его `authz_delegation` и висящие `agt_confirmation_tokens` на 500 базах за `< 1 с` (перепроверка в `TX2`); 1-клик `Handover` гасит `agt_autonomy_grants`, ставит `MCHD_REVOKE_PENDING` и открывает `14d GRACE_FULL_ACCESS`. | [access/02 §3](./access/02-sod-rules-is-sensitive-and-partner-conveyor.md) | `partner_500_orgs_revoke_latency_test.dart` |
| **`INV-BILL-2` & `INV-REGC-9`** | Пятифазный цикл `.axlic` (`ACTIVE`, `WARN_EXPIRING`, `GRACE_FULL_ACCESS`, `LEGACY_STATUTORY_COMPLETION`, `EXPIRED_READ_EXPORT_ONLY`): закрытие и декларации оплаченных периодов `<= paidThroughPeriod` открыты, а 100% чтения, ОСВ/БФО, установленных `.atcp` и выгрузки архива доступны навсегда. | [access/03 §1–§5](./access/03-3plane-licensing-tariffler-slots-and-quotas.md) | `axlic_3plane_degradation_ethic_test.dart` |
