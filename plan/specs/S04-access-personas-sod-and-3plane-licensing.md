# S04. Безопасность, Роли, Активные Персоны, Адаптивный SoD и 3-Плоскостное Лицензирование

> **Статус:** `Wave 3 Normative Specification (Axis S04 — Locked, Synchronized with AiFina 2.0 Rust Core)`
> **Нормативная архитектура 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md) · [Rust ERP SDK & Pins `v2/01`](./v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [Studio 2.0 & 3-Level SDK `v2/03`](./v2/03-studio-managed-forms-and-3level-sdk.md).
> **Базовые решения:** [DECISIONS.md](../DECISIONS.md), [ADR-001..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-009..ADR-016](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-035..ADR-040](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [ADR-051](../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-058..ADR-065](../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066..ADR-075](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Смежные спецификации:** [S01 Паритет схем и RLS](./S01-database-schema-parity-and-rls-matrix.md), [S02 Сквозные потоки учёта и налогов](./S02-e2e-accounting-tax-and-ecosystem-flows.md), [S03 Контракты REST, Wire, MCP и ATCP](./S03-contracts-rest-wire-mcp-atcp-and-finbridge.md), [S05 Формальные инварианты и Anti-Decay CI](./S05-formal-invariants-golden-tax-and-upstream-prs.md).

---

## 1. Назначение и архитектурный периметр оси `S04`

Спецификация `S04` фиксирует сквозную модель управления доступом, ролевой композиции интерфейса (Управляемые формы 2.0), разделения полномочий (`SoD`), полевой защиты коммерческой и зарплатной тайны (`FLS`), конвейера B2B2C-бухфирмы (`L0..L3`) и криптографического лицензирования `AiFina 2.0` одинаково для всех трёх контуров поставки (`Cloud SaaS`, `Local Server On-Prem`, `Standalone Desktop & Mobile`).

Модель реализована целиком внутри **единого толстого Rust-ядра** (`crates/aifina-authz`, `crates/aifina-core`, `crates/aifina-ports`, `crates/aifina-api`, `crates/aifina-store-pg`, `crates/aifina-store-sqlite`, `crates/aifina-licensing`, `crates/aifina-partners`, `crates/aifina-studio`, `crates/aifina-wasm-host` — `0%` серверного Dart и `0` runtime-зависимости от legacy Dart `erp-sdk`) и стыкуется с экосистемными сервисами `Tariffler` (`trf_*`), `ControLLM`, `Billium` и `Proxyma` ([ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [`v2/01`](./v2/01-rust-erp-sdk-structure-naming-and-pins.md)).

### Навигационная карта спецификации `S04`

| Документ | Зона нормативной ответственности | Ключевые артефакты, таблицы и Rust-компоненты |
| :--- | :--- | :--- |
| **[01. Привилегии, роли и матрица Активной Персоны](./access/01-abilities-roles-and-active-persona-matrix.md)** | Полный каталог `authz_ability` по 17 предметным и 3 системным доменам (`write_tier 0..3`, `ai_forbidden`, `requires_mfa`), реестр запрещённых для ИИ операций (`HumanActorProof`), 8 канонических персон, закон `\|active_persona\| = 1` (`< 50 мс`) и статический `SoD` по объединению всех ролей пользователя. | `crates/aifina-authz` (`Pdp`, `PolicySnapshot`, `RoleRepository`, `builtin_roles.rs`, `ActivePersona`), `authz_ability`, `authz_role`, `authz_role_ability`, `authz_user_role`, `authz_rules_version`, `aifina-studio` (Управляемые формы 2.0). |
| **[02. Правила SoD, защита `is_sensitive` и конвейер партнёра](./access/02-sod-rules-is-sensitive-and-partner-conveyor.md)** | Матрица `authz_sod_rule` (динамический `SoD` по `principal_id`, защёлка первого платежа на новый IBAN `SOD-01`, `max_delegation_depth = 1`, `run_as` re-check), защита счёта `70` (`k >= 3` и топ-1 `<= 50%`, годовая липкость), наследование `is_sensitive_entry` и паритет `OverlaySandbox`, синхронный `AuditReadObligation`, конвейер `L0` (`< 1 с` отзыв `staff_epoch`, 1-клик `Handover` с очисткой ИИ-грантов и `MCHD_REVOKE_PENDING`). | `crates/aifina-authz` (`ApprovalRepository`, `AuthzAudit`, `AuditReadObligation`, `DualControlObligation`), `crates/aifina-partners` (`PartnerStaffEpochCache`), `authz_sod_rule`, `authz_approval`, `authz_read_audit`, `MandatorySecurityRewriter`, `PiiScrubber`, `cp_partner_*`. |
| **[03. 3-плоскостное лицензирование `.axlic`, слоты Tariffler и квоты](./access/03-3plane-licensing-tariffler-slots-and-quotas.md)** | Стандарт `AxiomaEntitlementEnvelope v1` (`.axlic`, подпись `AxlicIssuerService`, счётчик `cp_account_entitlement` `409 STALE_ENVELOPE_SEQ` vs `403 INVALID_SIGNATURE`, замок `maxActiveOrgs`), `Plane A` (`paidThroughPeriod`, `3/5` HW re-bind), `Plane B` (`.atcp` v2), `Plane C` (`slotPaidThrough`, `tarifflerPolicyEpoch`, двухфазный журнал `ControLLM` `RESERVE -> SETTLE \| EXPIRE_RELEASE`) и 5 фаз `EntitlementStateMachine` (`ACTIVE`, `WARN_EXPIRING`, `GRACE_FULL_ACCESS`, `LEGACY_STATUTORY_COMPLETION`, `EXPIRED_READ_EXPORT_ONLY`). | `crates/aifina-licensing` (`Ed25519LicenseVerifier`, `OfflineLease`, `EntitlementStateMachine`, `EntitlementGate`, `MonotonicClockGuard`), `crates/aifina-ports` (`EntitlementPort`), `lic_state`, `cp_account_entitlement`, `regc_channel_subscription`, `RuntimeAuthority`. |

---

## 2. Шестислойный конвейер авторизации, защиты данных и лицензирования (Defense-in-Depth)

Ни одна команда `CommandBus`, аналитический запрос `SemanticQuery`, вызов инструмента `MCP 2026-07-28` (`rmcp >= 3.12.1`) или фоновая задача не обращаются к данным напрямую: каждый запрос проходит детерминированный **6-слойный конвейер fail-closed барьеров** внутри `crates/aifina-api` + `crates/aifina-authz` + `crates/aifina-store-*` с суммарными накладными расходами `p99 <= 2.5 мс` на OLTP-запрос.

```mermaid
flowchart TB
    REQ["Входящий запрос: Thin Flutter / Thin React 19 / REST aifina-api (Axum 0.8) / Stateless MCP (rmcp) / Flex-Wire"]

    subgraph L1["Слой 1: Идентификация, федерация L0..L3 и Активная Персона (PEP)"]
        AUTHN["Проверка OAuth 2.1 / Passkey / X-Flex-Sibling-Token (Ed25519 + JCS, TTL 45 с)"]
        EPOCH["Сверка PartnerStaffEpochCache (<= 500 мс) + engagement_epoch + policy_epoch"]
        PERS["TenantCtx: |active_persona| == 1 + ActorKind + HumanActorProof (MFA / УКЭП)"]
    end

    subgraph L2["Слой 2: Трёхплоскостной гейт лицензий и квот (aifina-licensing + Tariffler)"]
        LIC["EntitlementStateMachine (Plane A/B/C) + RuntimeAuthority (writer_epoch)"]
        QUOTA["Проверка слотов app:accounting, conf:*, addon:* и резерва ControLLM reserve_v2"]
    end

    subgraph L3["Слой 3: Потолок ИИ-агентов и защита от Prompt Injection (aifina-authz + aifina-api)"]
        AICEIL["Блок ai_forbidden == true + Boundary-Free Payload Law (0 org_id в args)"]
        TAINT["FrozenPlanBounds + SpotlightingEncoder + барьер session.is_tainted + write_tier 0..3"]
    end

    subgraph L4["Слой 4: Вычисление решения в памяти PDP (crates/aifina-authz, p99 = 2 мкс)"]
        SNAP["PolicySnapshot по authz_rules_version (0 TTL) + позитивные гранты ролей и делегирований"]
        ABAC["Вычисление предикатов Google CEL / AxfExpr (лимиты сумм, ЦФО, статусы)"]
    end

    subgraph L5["Слой 5: Синхронные обязательства, SoD и 4-глаза (Obligation Executor)"]
        SOD["authz_sod_rule: SOLO_FASTTRACK (advisory + аудит) vs CONTROLLED_MATRIX (403)"]
        OBL["DualControl (authz_approval) + ReasonRequired + AuditRead (authz_read_audit в TX)"]
    end

    subgraph L6["Слой 6: Принудительная изоляция хранения и FLS (aifina-store-pg / aifina-store-sqlite)"]
        GUC["1-RTT 8-GUC пролог TenantTx (sqlx 0.9) + парный PG 19 FORCE RLS (axg_tenant + axg_scope)"]
        FLS["MandatorySecurityRewriter (обе ноги ГК, k >= 3 на сч. 70) + PiiScrubber / PII Vault"]
    end

    REQ --> AUTHN --> EPOCH --> PERS --> LIC --> QUOTA --> AICEIL --> TAINT --> SNAP --> ABAC --> SOD --> OBL --> GUC --> FLS
```

### Детальная спецификация 6 слоёв конвейера

| Слой | Владелец в коде (`crates/aifina-rs`) | Проверяемый инвариант | Код отказа при нарушении | Бюджет задержки |
| :--- | :--- | :--- | :--- | :--- |
| **1. Edge Identity & Persona** | `crates/aifina-api` (`FlexWireAuthGuard`), `crates/aifina-core` (`TenantCtx`), `crates/aifina-partners` (`PartnerStaffEpochCache`) | Подлинность `identity_id`, актуальность `staff_epoch` и `engagement_epoch` (отзыв `< 1 с`), принадлежность `active_persona` множеству разрешённых ролей субъекта (`\|active_persona\| = 1`). | `401 aifina.auth.unauthenticated`, `403 aifina.auth.partner_staff_revoked`, `409 aifina.auth.policy_epoch_stale` | `<= 0.3 мс` (in-memory кэш) |
| **2. 3-Plane Licensing & Fence** | `crates/aifina-licensing` (`EntitlementStateMachine`, `Ed25519LicenseVerifier`), `crates/aifina-wasm-host` (`EntitlementGate`), `crates/aifina-store-*` (`RuntimeAuthority`) | Соответствие операции 5 фазам `.axlic` после `IdempotencyReplayProbe` (`INV-BILL-2`: чтение и экспорт открыты всегда; закрытие и отчётность оплаченных периодов `<= paidThroughPeriod` работают в `LEGACY_STATUTORY_COMPLETION`; новые периоды требуют `ACTIVE` / `WARN_EXPIRING` / `GRACE_FULL_ACCESS`; пиннинг допуска на старт `close_run_id`) и валидность `RuntimeAuthorityToken`. | `402 aifina.license.read_only_grace_expired`, `402 aifina.license.slot_not_entitled`, `423 aifina.sys.fenced_reconciliation` | `<= 0.1 мс` (срез в памяти) |
| **3. AI / MCP Safety Ceiling** | `crates/aifina-authz` (`SpotlightingEncoder`, `FrozenPlanBounds`), `crates/aifina-api` (`rmcp` + `ForbiddenContextArgumentGuard`), `Proxyma` (`DraftOnlyPayloadGuard`) | Полное исключение `ai_forbidden = true` для `ActorKind::Ai` и делегированных сессий (`INV-ASSIST-1`, обязательный `HumanActorProof`), токенный фильтр контекстных аргументов, воздушный шлюз `Two-Session Taint Airlock` и перепроверка `Proposal v2` в `TX2` (`INV-ASSIST-3`). | `403 aifina.auth.ai_execution_forbidden`, `400 aifina.validation.boundary_arg_forbidden`, `403 aifina.auth.permission_denied` | `<= 0.2 мс` |
| **4. In-Memory PDP Decision** | `crates/aifina-authz` (`Pdp::can()`, `QueryAuthz`, `PolicySnapshot`, `CanonicalDecisionTrace`) | Deny-by-default проверка позитивных привилегий `authz_role_ability`, живых делегирований `authz_delegation` (`max_depth = 1`, сверка делеганта `from_user_id`), живая перепроверка фоновых задач `run_as`, `authz_resource_grant` и `condition_cel` / `condition_axf`. | `403 aifina.auth.permission_denied` (с полным `DecisionRef` и `hint` в RFC 9457) | `p99 = 0.002 мс` (`2 мкс` native Rust) |
| **5. Adaptive SoD & Obligations** | `crates/aifina-ports` / `crates/aifina-authz` (`AuthzMiddleware`, `ObligationExecutor`, `ApprovalRepository`, `AuthzAudit`) | Статический `SoD` по объединению всех ролей в `org_id` и динамический `SoD` по человеку `principal_id = coalesce(on_behalf_of, initiator_user_id, actor_id)` (вкл. защёлку первого платежа на новый IBAN `SOD-01`), `first_approver_id != principal_id` и синхронный `authz_read_audit` в TX (`Δ1`). | `403 aifina.auth.sod_conflict`, `428 aifina.auth.dual_control_required`, `403 aifina.auth.tax_hygiene_cross_inn_ban` | `<= 0.8 мс` (внутри TX) |
| **6. Storage RLS, FLS & PII** | `crates/aifina-store-pg` (`TenantTx` + `FORCE RLS`), `crates/aifina-store-sqlite` (`AuthorizedDataAccess`), `crates/aifina-analytics` (`MandatorySecurityRewriter`), `crates/aifina-org` (`PiiScrubber`) | Атомарный 1-RTT 8-GUC пролог транзакции, парный PostgreSQL 19 `ENABLE + FORCE RLS`, наследование `is_sensitive_entry` на затратные ноги и зеркальный `MandatorySecurityRewriter` в `OverlaySandbox`, `k >= 3` + топ-1 `<= 50%` на счёте `70` и `0` байт ПДн в леджере (`INV-PII-ZERO-LEDGER`, AAD без `kek_version` для ротации KEK за `O(subjects)`). | `0` строк на выходе `SELECT` / `403 aifina.auth.permission_denied` / `SemanticReject` (`INV-SEM-2`) | `<= 1.0 мс` (1-RTT пролог + `InitPlan`) |

---

## 3. Привязка к крейтам `crates/aifina-rs` и экосистеме Axioma

Все спецификации `access/01..03` реализуются строго в соответствующих крейтах Rust ERP SDK ([`v2/01` §1 и §3](./v2/01-rust-erp-sdk-structure-naming-and-pins.md)) и экосистемных сервисах без дублирующих движков:

1. **Ядро авторизации `crates/aifina-authz` (`#![forbid(unsafe_code)]`, Layer 0):**
   - Публичные трейты и модели: `Authz`, `QueryAuthz`, `Subject`, `ResourceRef`, `AuthzContext`, `Decision`, `Effect`, `Obligation` (`ConfirmObligation`, `AuditReadObligation`, `ReasonRequiredObligation`, `DualControlObligation`), `DecisionTrace`, `CanonicalDecisionTrace`, `QueryAuthorization` (`QueryPermit`, `QueryScope`, `QueryDenied`), `SpotlightingEncoder`, `FrozenPlanBounds`.
   - 12 таблиц `authz_*`: `authz_role`, `authz_ability`, `authz_role_ability`, `authz_user_role`, `authz_policy`, `authz_delegation`, `authz_resource_grant`, `authz_sod_rule`, `authz_role_review`, `authz_read_audit`, `authz_approval`, `authz_rules_version` (детальный DDL зафиксирован в [S01 Паритет схем и RLS](./S01-database-schema-parity-and-rls-matrix.md)).
2. **Жизненный цикл команд, лицензий и расширений (`crates/aifina-core`, `crates/aifina-ports`, `crates/aifina-licensing`, `crates/aifina-wasm-host`):**
   - Конвейер `CommandBus`: `AuthzMiddleware`, `CommandObligationExecutor`, `AuditMiddleware` (`sys_audit_record`), `IdempotencyMiddleware` (`cmd_receipt`), `TenantCtx`, `HumanActorProof`.
   - Контур лицензий и плагинов: `EntitlementPort`, `Ed25519LicenseVerifier`, `OfflineLease`, `EntitlementStateMachine`, `EntitlementGate`, `CompatGate`, `Wasmtime >= 49.0.3 / 51.x` (`Fuel + Mem + Epoch`), таблицы `lic_state`, `ext_plugin_org`, `tax_pack_install` и `regc_channel_subscription`.
3. **Хранилище, аналитика и синхронизация (`crates/aifina-store-pg`, `crates/aifina-store-sqlite`, `crates/aifina-analytics`):**
   - `TenantTx` (`sqlx 0.9`, 1-RTT 8-GUC + shared org lock), генератор и дифф-верификатор `FORCE RLS` (`rls_ci_diff M01..M14` в `crates/aifina-ci`), аналитический компилятор `SemanticQuery` + `MandatorySecurityRewriter` ([ADR-060](../decisions/09-studio-sdk-agentools-and-ai.md)), внешний анкер `RuntimeAuthority` (`sync_authority` / `seal.jcs`) и онлайн-переезд `ModeMigration` (`mode_migration_run`).
4. **Экосистемные сервисы коммерциализации и сетевого периметра:**
   - **`Tariffler` + Control Plane (`AxlicIssuerService`):** `Tariffler` ведёт битемпоральное управление тарифами и ортогональными слотами (`slot = 'plan'`, `slot = 'app:accounting'`, `conf:*`, `addon:*`), ревизии `trf_assignment_revisions`, счётчики `SeatOccupancy` / `StorageGauge`, гранты `FiniteGrants` и экспортирует продуктово-нейтральный `SignedSnapshot` (`policy_epoch`), а `AxlicIssuerService` выступает единственным компилятором и подписантом конверта `.axlic` с защитой от отката `envelopeSeq` ([ADR-014](../decisions/02-tenancy-access-licensing-and-whitelabel.md)).
   - **`ControLLM` + `Billium` (`aifina-bridges`):** Ed25519 тарифные карты LLM, целочисленный `i64` / `i128` учёт токенов без `float`, crash-safe двухфазный журнал `RESERVE -> SETTLE | EXPIRE_RELEASE` под `SELECT ... FOR UPDATE` и проверка `check_token_overage` (`per_unit@2`, [ADR-065](../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066](../decisions/10-ecosystem-reghub-verification-and-swarm.md)).
   - **`Proxyma` (`EgressPort`):** управляемый ГОСТ mTLS / JWS egress с фильтром `DraftOnlyPayloadGuard` (вырезание подписей платежей на транспортном уровне, [ADR-038](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [ADR-040](../decisions/05-edo-ukep-archive-and-bank-treasury.md)) и изоляцией маршрутов по ст. 86 НК РФ ([ADR-010](../decisions/02-tenancy-access-licensing-and-whitelabel.md)).

---

## 4. Сводная матрица сквозных инвариантов безопасности и лицензирования

Полные математические формулировки, property-генераторы `proptest` и CI-гейты `crates/aifina-ci` верифицируются в [S05 Формальные инварианты и Anti-Decay CI](./S05-formal-invariants-golden-tax-and-upstream-prs.md); проводные коды ошибок REST/MCP и заголовки контекста зафиксированы в [S03 Контракты REST, Wire, MCP и ATCP](./S03-contracts-rest-wire-mcp-atcp-and-finbridge.md); сквозные пользовательские сценарии закрытия периода, платежей и сдачи отчётности — в [S02 Сквозные потоки учёта и налогов](./S02-e2e-accounting-tax-and-ecosystem-flows.md).

| Код инварианта | Нормативное требование | Детальная спека оси `S04` | Блокирующий гейт CI / Runtime (`cargo test`) |
| :--- | :--- | :--- | :--- |
| **`INV-PERSONA-SINGLE`** | Сессия в каждый момент времени удерживает ровно одну активную персону (`\|active_persona\| = 1`); переключение укладывается в `< 50 мс` с синхронным пересчётом меню Управляемых форм 2.0, среза `MCP` и GUC `axioma.active_persona`. | [access/01 §4–§5](./access/01-abilities-roles-and-active-persona-matrix.md) | `aifina-authz::persona_switch_latency_and_isolation` |
| **`INV-AI-FORBIDDEN-BAN`** | Ни один инструмент или команда с `ai_forbidden = true` (подпись и отправка платежей, сдача деклараций, подпись УКЭП, `Hard Seal`, шреддинг ПДн, выдача ролей, оверрайд лицензий) физически не может быть вызван или делегирован `ActorKind::Ai` (требуется `HumanActorProof`). | [access/01 §3](./access/01-abilities-roles-and-active-persona-matrix.md) | `aifina-authz::ai_forbidden_3barrier_exhaustive` + `DraftOnlyPayloadGuard` |
| **`INV-SOD-ADAPTIVE`** | В режиме `CONTROLLED_MATRIX` статический `SoD` проверяет объединение всех ролей в `org_id`, динамический `SoD` сверяет человека `principal_id` (вкл. защёлку первого платежа на новый IBAN `SOD-01`), `max_delegation_depth = 1`; правило ст. 86 НК РФ неотключаемо везде. | [access/02 §1](./access/02-sod-rules-is-sensitive-and-partner-conveyor.md) | `aifina-authz::sod_adaptive_modes_and_dual_control` |
| **`INV-FLS-K3-AUDIT`** | Обороты счёта `70` публикуются сводно только при `k >= 3` **и** доле топ-1 `<= 50%` (годовая липкость на `26`), `is_sensitive_entry` наследуется на затратные ноги и фильтруется в т.ч. в `OverlaySandbox`, а чтение ФОТ/ПДн пишет в `authz_read_audit` внутри TX (`Δ1`). | [access/02 §2](./access/02-sod-rules-is-sensitive-and-partner-conveyor.md) | `aifina-authz::fls_subtraction_attack_and_audit_tx` |
| **`INV-PARTNER-REVOKE-1S` & `HANDOVER`** | Инкремент `staff_epoch` гасит доступ сотрудника `L0`, его `authz_delegation` и висящие `agt_confirmation_tokens` на 500 базах за `< 1 с` (перепроверка в `TX2`); 1-клик `Handover` гасит `agt_autonomy_grants`, ставит `MCHD_REVOKE_PENDING` и открывает `14d GRACE_FULL_ACCESS`. | [access/02 §3](./access/02-sod-rules-is-sensitive-and-partner-conveyor.md) | `aifina-partners::partner_500_orgs_revoke_latency` |
| **`INV-BILL-2` & `INV-REGC-9`** | Пятифазный цикл `.axlic` (`ACTIVE`, `WARN_EXPIRING`, `GRACE_FULL_ACCESS`, `LEGACY_STATUTORY_COMPLETION`, `EXPIRED_READ_EXPORT_ONLY`): закрытие и декларации оплаченных периодов `<= paidThroughPeriod` открыты, а 100% чтения, ОСВ/БФО, установленных `.atcp` и выгрузки архива доступны навсегда. | [access/03 §1–§5](./access/03-3plane-licensing-tariffler-slots-and-quotas.md) | `aifina-licensing::axlic_3plane_degradation_ethic` |
