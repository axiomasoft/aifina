# Домен 06: Мультиарендность, B2B2C Бухфирмы (White-Label), PII Vault, Лицензирование и Холдинг ВГО

> **Статус:** `Wave 2 Finalized Domain Specification`
> **Решения ADR:** [DECISIONS.md](../DECISIONS.md), [ADR-005..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-009..ADR-016](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03](../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 10](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Связанные спецификации:** [S01 Паритет схем и RLS](../specs/S01-database-schema-parity-and-rls-matrix.md) ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [DDL-01](../specs/ddl/01-control-plane-and-sdk-baseline-tables.md), [DDL-02](../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)), [S03 Контракты](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) ([REST/Relic](../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md), [ATCP/МЧД/ЭДО](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)), [S04 Доступ и лицензирование](../specs/S04-access-personas-sod-and-3plane-licensing.md) ([Матрица персон](../specs/access/01-abilities-roles-and-active-persona-matrix.md), [SoD и конвейер партнёра](../specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md), [Конверт .axlic и Tariffler](../specs/access/03-3plane-licensing-tariffler-slots-and-quotas.md)), [S05 Инварианты и Upstream PRs](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) ([Формальные инварианты](../specs/safety/01-formal-accounting-and-tax-invariants.md), [Upstream PR Blueprint](../specs/safety/03-upstream-packages-pr-blueprint.md)).

---

## 1. Владение модулей и границы ответственности

По закону `Zero-Workaround` ([ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md)) пакеты `erp-sdk` не содержат строковых упоминаний `'aifina'`; базовые доработки поставляются через `UP-01..UP-07` ([Upstream PR Blueprint](../specs/safety/03-upstream-packages-pr-blueprint.md)).

| Модуль / Контур | Путь в репозитории | Ключевые классы, таблицы и артефакты (аудит `erp-sdk`) | Зона исключительной ответственности |
| :--- | :--- | :--- | :--- |
| **Control Plane (`aifina_cp`)** | `apps/control-plane` + `apps/aifina-server` (`Relic ^2.0.1`) | БД `aifina_cp` (PG 19.0): `cp_pod_catalog`, `cp_org_placement_registry`, `cp_partner_firm`, `cp_client_account`, `cp_partner_engagement`, `cp_partner_staff`, `cp_partner_pool_assignment`, `cp_partner_client_radar`, `cp_runtime_authority_ledger`; `PlacementRouter`, `PerOrgTokenBucket`, `PartnerStaffEpochCache` | Маршрутизация организаций (`placement_epoch`), оркестрация онлайн-миграций, анкер `writer_epoch`, приём сигналов радара 200–500 клиентов и push-инвалидация эпох доступа. `0` кросс-базовых запросов в БД `FlexCRM`. |
| **`axioma_authz`** | `erp-sdk/packages/axioma_authz` | `Pdp` (`Authz, QueryAuthz`), `Snapshot`, `RoleRepository`, `ApprovalRepository`, `AuthzAudit`, `CanonicalDecisionTrace`, `TableSpec` (`rls_compiler.dart`), `AuthzSchemaModule` (`authz_role`, `authz_ability`, `authz_role_ability`, `authz_user_role`, `authz_policy`, `authz_delegation`, `authz_sod_rule`, `authz_read_audit`, `authz_approval`, `authz_rules_version`) | Решения `PDP.can()` (`p99 = 2 мкс` AOT), единственная активная персона сессии, адаптивный `SoD` и `dualControl`, защита `is_sensitive` и кодогенерация парного PG 19 `FORCE RLS` (`axg_tenant` + `axg_scope_<cmd>`). |
| **`axioma_licensing` (`axioma_core`)** | `apps/control-plane` (`AxlicIssuerService`) + `erp-sdk/packages/axioma_core/lib/src/licensing/*` + `packages/aifina_ports` + `Tariffler` (`SignedSnapshotExporter`) | `AxlicIssuerService` (единственный компилятор/подписант `.axlic`), `LicenseVerifier`, `Ed25519LicenseVerifier`, `OfflineLease`, `EntitlementState`, `EntitlementStateMachine`, `lic_state`, `regc_channel_subscription`, порт `EntitlementPort` | Выпуск и проверка 3-плоскостного конверта `AxiomaEntitlementEnvelope v1` (`Ed25519` + `Rfc8785Jcs`, монотонный `envelopeSeq`, `planeAInstance.instanceId`, `tarifflerPolicyEpoch`), кворум железа `K = 3 из N = 5` и переходы `VALID -> GRACE -> READ_ONLY*` (`INV-BILL-2`). |
| **`axioma_sync` + `axioma_data`** | `erp-sdk/packages/axioma_sync` + `packages/axioma_data` + `crates/aifina-ffi` | `AxiomaDatabase`, `OrgDataAccess`, `AuthorizedDataAccess`, `renderRls`, `catalog_diff.dart`, `ModeMigration`, `mode_migration_run`, `MigrationSnapshot`, `MigrationReceipt`, `RuntimeAuthority` (`sync_authority`), `DurableJobStorage`, `SyncSchemaModule` (`sync_outbox`, `sync_inbox`, `sync_conflict_log`), `StorageSafetyGate` | Доступ к `PG 19.0` (`postgres: ^3.5.19+`) и `sqlite3mc 2.7.1`, 8-GUC пролог, онлайн-переезд `SQLite <-> Shared Pod <-> Dedicated PG`, барьер локальности `.aifina` и fencing исходящих очередей. |
| **`packages/aifina_partner`** | `packages/aifina_partner` (`modules/partner-whitelabel`) + `packages/axioma_ui` | Инжестер `org.radar.signal.v1`, `PartnerConveyorRouter`, `PartnerSublicenseAllocator`, `ClientHandoverService`, `BrandTokenResolver` (поверх `ax_tokens.dart`), `CustomDomainSmtpVerifier` | B2B2C кабинет бухфирмы на 200+ клиентов, 4 ролевых конвейера, сублицензирование, разрыв в 1 клик, кастомный домен/SMTP и генератор `oklch` DTCG-палитры. |
| **PII Vault 152-ФЗ** | `modules/core-org-parties` (`src/pii_vault/*`) | `pii_vault_org_kek`, `pii_vault_subject`, `pii_vault_blind_index`, `pii_vault_retention_hold`, `pii_destruction_act`; `PiiLedgerSanitizerMiddleware`, `CryptoShreddingScheduler` | Шифрование ПДн `XChaCha20-Poly1305` per-subject DEK, blind-индексы `HMAC-SHA256`, контроль Legal Hold 402-ФЗ/НК РФ/125-ФЗ и Акт уничтожения по Приказу РКН № 179. |
| **`conf-holding-vgo`** | `configurations/conf-holding-vgo` (канон `conf-holding-vgo` из `ADR-016`) | `grp_perimeter`, `grp_ownership_share`, `grp_sku_crosswalk`, `grp_ic_mirror_link`, `grp_ic_match_group`, `grp_inventory_ic_lot`, `grp_fa_ic_transfer`, `grp_consolidation_run`; `IntercompanyMirrorService`, `IcmrMatcher`, `HoldingEliminationEngine` | Зеркализация первички (`ЮЛ-1 -> черновик ЮЛ-2`), матрица сверки `ICMR`, элиминация ВГО-оборотов, ДЗ/КЗ, асимметричного НДС РФ 2026 и `URP` в запасах/ОС в книге `MGMT_ELIM`. |

---

## 2. Мультиарендность (`L0..L3`), Tiered PG 19 Data Plane, парный FORCE RLS, онлайн-миграция и RuntimeAuthority

### 2.1. Иерархия тенантности (`L0 Partner Firm -> L1 Tenant Account -> L2 Organization -> L3 Branch/CFD`)

```mermaid
flowchart TB
    L0["L0: Partner Firm (cp_partner_firm — штат cp_partner_staff, staff_epoch, пул Tariffler, White-Label)"]
    L1["L1: Tenant Account / Holding (cp_client_account — неотчуждаемый owner_identity_id бизнеса, grp_perimeter)"]
    L2A["L2: Organization ЮЛ-1 (core_organization: 1 ИНН = 1 РСБУ + НУ + Книги НДС + ЕНС + УКЭП)"]
    L2B["L2: Organization ЮЛ-2 (core_organization: УСН 5%/7% или до 20 млн руб., КУДиР + ЕНС)"]
    L2E["L2 Virtual: Elimination_Entity (org_kind = VIRTUAL_ELIMINATION, только книга MGMT_ELIM)"]
    L3["L3: Branch / KPP / CFD (ref_direction + обособленные КПП НДФЛ + direction_scope)"]

    L0 -->|"cp_partner_engagement (engagement_epoch + МЧД 003)"| L1
    L1 --> L2A & L2B & L2E
    L2A --> L3
```

- **`L0` Partner Firm (`cp_partner_firm`):** опциональный тенант бухфирмы-аутсорсера ([ADR-011](../decisions/02-tenancy-access-licensing-and-whitelabel.md)); никогда не владеет клиентской базой.
- **`L1` Tenant Account (`cp_client_account`):** граница коммерческого владения (`owner_identity_id` собственника бизнеса) и периметр группы `grp_perimeter`. Договор с `L0` фиксируется в `cp_partner_engagement` (`workspace_mode: COLLABORATIVE | DIRECTOR_READONLY | OUTSOURCER_ONLY`).
- **`L2` Organization (`core_organization`):** базовая единица строгой изоляции данных (`org_id` — 26-символьный `Ulid`, в PG 19 — `TEXT COLLATE "C" NOT NULL`; `1 core_organization == 1 ИНН`). Для холдинга в `L1` создаётся системная `Elimination_Entity`.
- **`L3` Branch / CFD (`ref_direction` + обособленные КПП):** аналитический разрез P&L, 6-НДФЛ по ОКТМО/КПП и строковый фильтр `core_membership.direction_scope`.

### 2.2. Tiered PG 19.0 Data Plane, Yandex Odyssey 1.3+ и контур Standalone SQLite

Архитектура совмещает плотные Shared-поды для МСБ, физически изолированные БД для холдингов ([ADR-009](../decisions/02-tenancy-access-licensing-and-whitelabel.md)) и зашифрованный локальный контур ([ADR-005](../decisions/01-platform-stack-rust-and-3-contours.md)):

| Контур хранения | Ёмкость и правило размещения | Стек СУБД, пулинг и операционные барьеры |
| :--- | :--- | :--- |
| **Ярус 1: Shared PG 19 Pods (`aifina_pod_0001..N`)** | **`2 500–4 000` активных организаций** или потолок **`150 000 000` строк `fin_journal_line`** на HA-пару (16 vCPU / 64 GB RAM). **Partner Affinity:** клиенты одной бухфирмы `L0` колоцируются в 1–2 пода по `affinity_bucket`. | `PGDATA=/var/lib/postgresql/19/docker`, `default_toast_compression = lz4`, `jit = off`; сжатие таблиц после выселения — **`REPACK (CONCURRENTLY)`**; стабильность планов — `pg_plan_advice`; чтение с реплик — `WAIT FOR LSN '<lsn>' WITH (MODE 'standby_replay', TIMEOUT '500ms', NO_THROW)`. |
| **Ярус 2: Dedicated PG 19 DBs (`aifina_acc_<hex>`)** | 1 аккаунт/холдинг `L1` на выделенную БД. **Holding Affinity:** все `core_organization` группы и `Elimination_Entity` лежат на одном узле. Автоэвакуация вверх при `>= 5M` строк `fin_journal_line`, `>= 15 ГБ`, `> 30 TPS` (15 мин) или тарифе `Pro/Holding`. | Индивидуальный per-tenant PITR, локальная консолидация ВГО внутри одного процесса PG 19 за миллисекунды. |
| **Пулинг `Yandex Odyssey 1.3+`** | Стоит перед всеми подами и выделенными БД (`PgBouncer 1.26+` допускается в малом On-Prem). | Режим `pool "transaction"`, **`pool_reserve_prepared_statement yes`**, `pool_size = 48` (`axioma_app`) + `8` (`axioma_app_batch`). Драйвер **`postgres: ^3.5.19+`**, `enableMigrations: false` на воркерах. |
| **Standalone Desktop (`sqlite3mc 2.7.1`)** | 1 локальный файл `<name>.aifina` (корневой `pubspec.yaml` обязан содержать `hooks: user_defines: sqlite3: source: sqlite3mc`). | Шифр **`ChaCha20-Poly1305`** (проверка `pragma_cipher == 'chacha20'`), 3-слотовый `.keystore` (оборачивающий `DEK` БД и `DMK` `PII Vault`: `DPAPI/Keychain/libsecret`, `Argon2id` 64 MiB, 24-словный Recovery Key), запрет `Litestream v0.5` поверх шифра, самодостаточный комплект восстановления **`.aifina-backup`** (`db.aifina` `VACUUM INTO` + `db.aifina.keystore` + `cas/sha256/*` & `cas-manifest.jcs.json` + `regcontent/*.atcp` + `external-receipts-ledger.jcs.json`), 4-шаговый `StorageSafetyGate` и TUF-обновление `Slot A / Slot B` (`ADR-006`, включая Turnkey Windows `InnoSetup` + portable `PG 19.0` на порту `55432` для `server/win-x64`). |

**Защита от шумного соседа (`Noisy Neighbor Shield`):** для роли `axioma_app` установлены `transaction_timeout = '15s'`, `statement_timeout = '5s'`, `idle_in_transaction_session_timeout = '10s'`, `lock_timeout = '2s'`, `temp_file_limit = '256MB'`; `PerOrgTokenBucket` ограничивает организацию на Shared Pod `<= 4` параллельными OLTP-транзакциями; CI-линтер `bin/pooler_tx_lint.dart` блокирует сессионный `SET`, `PREPARE`, `TEMP TABLE` без `ON COMMIT DROP` и `LISTEN/NOTIFY`.

### 2.3. Парный PG 19 FORCE RLS, 8-GUC пролог транзакции и гигиена ст. 86 НК РФ

Рукописный `CREATE POLICY` запрещён ([ADR-010](../decisions/02-tenancy-access-licensing-and-whitelabel.md)). Компилятор `TableSpec` (`rls_compiler.dart`) и `renderRls` (`policy_sql.dart`) генерируют для роли `axioma_app` (`NOSUPERUSER NOBYPASSRLS`) неразрывную пару политик на каждой таблице `tenant: true` ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md)):

```sql
ALTER TABLE "public"."doc_document" ENABLE ROW LEVEL SECURITY;
ALTER TABLE "public"."doc_document" FORCE ROW LEVEL SECURITY;

CREATE POLICY axg_tenant ON "public"."doc_document"
  AS RESTRICTIVE FOR ALL TO "axioma_app"
  USING (org_id = (SELECT current_setting('axioma.org_id', true)))
  WITH CHECK (org_id = (SELECT current_setting('axioma.org_id', true)));

CREATE POLICY axg_scope_select ON "public"."doc_document"
  AS PERMISSIVE FOR SELECT TO "axioma_app" USING (...);
-- Аналогично: axg_scope_insert, axg_scope_update, axg_scope_delete AS PERMISSIVE
```

- **Инвариант пары:** `axg_tenant AS RESTRICTIVE` отсекает чужие `org_id` (`fail-closed` при пустом GUC, расчёт в `InitPlan` через `SELECT`), даже если плагин добавит широкую `PERMISSIVE`-политику. Гейт `rls_tools.dart` (`catalog_diff.dart`, мутации `M1..M12`) проверяет `RLS-allow >= PDP-allow` и `0` политик вне `axg_%`.
- **Атомарный 1-RTT пролог из 5 локальных GUC:** внутри `Pool.runTx` первым выражением выполняется:
  `SELECT set_config('axioma.org_id', $1, true), set_config('axioma.user_id', $2, true), set_config('axioma.persona', $3, true), set_config('axioma.placement_epoch', $4, true), set_config('statement_timeout', $5, true);`
  Все 5 переменных имеют `is_local = true` и сбрасываются при завершении транзакции. Сессия удерживает ровно одну активную персону (`|active_persona| = 1`, 8 персон `ADR-012`, матрица в [S04 Активные персоны](../specs/access/01-abilities-roles-and-active-persona-matrix.md)).
- **Налоговая гигиена ст. 86 НК РФ:** прямой обмен с банками и сдача отчётности самостоятельных ЮЛ идут через `Client-Direct Egress` или изолированный `per-org` маршрут `Proxyma`; отправка через шлюз бухфирмы `L0` технически разрешена только при наличии валидной **МЧД 003** в `cp_partner_engagement.mchd_registry_guid`; правило `sod.tax_hygiene.no_batch_cross_inn_sign` запрещает пакетную подпись платёжек разных ИНН одной кнопкой; нумерация изолирована в `sys_doc_sequence(org_id, doc_type, fiscal_year)`.

### 2.4. Онлайн-миграция между контурами (`SQLite <-> Shared Pod <-> Dedicated PG`, cutover `<= 4 с`) и `RuntimeAuthority`

```mermaid
sequenceDiagram
    autonumber
    participant Rtr as "PlacementRouter (aifina-server)"
    participant CP as "aifina_cp (cp_org_placement_registry)"
    participant Src as "Источник (epoch=N)"
    participant Dst as "Приёмник (epoch=N+1)"

    CP->>Src: "Включить cdc_capture_on = TRUE в sys_org_local_epoch"
    Src->>Dst: "Базовый снимок ModeMigration REPEATABLE READ + догон sys_migration_cdc_log до < 500 строк"
    CP->>Src: "pg_advisory_xact_lock(org_id, 2s) + write_fenced = TRUE (чтение ОСВ идёт без паузы по MVCC)"
    Rtr->>Src: "Запись -> fn_assert_org_write_admissible возвращает SQLSTATE 55000 (удержание ретрая <= 4 с)"
    Src->>Dst: "Финальный хвост CDC + сверка потабличных SHA-256 (MigrationSnapshot) и SUM(Dr) == SUM(Cr)"
    CP->>Dst: "active_epoch = N+1, write_fenced = FALSE + CAS обновление placement_epoch = N+1 в aifina_cp"
    Rtr->>Dst: "Удержанная транзакция прозрачно коммитится в новую БД с сохранением всех Ulid и истории"
```

1. **Бесшовный `Online ModeMigration` (`cutover 1.5–4.0 с`, `0` простоя чтения):** расширяет `ModeMigration` (`mode_migration_run`, `MigrationSnapshot`, `MigrationReceipt`) связкой `cp_org_placement_registry.placement_epoch` и локальной `sys_org_local_epoch`. Если финальная сверка не уложилась в `4.0 с` (жёсткий потолок отмены `5.0 с`), `write_fenced` снимается на источнике без потери запросов.
2. **Внешний крипто-анкер `RuntimeAuthority`, неизменяемый `origin_lineage_id` и 2-этапное восстановление писателя DR (`INV-AUTH-FENCE-BEFORE-EFFECT`, [ADR-015](../decisions/02-tenancy-access-licensing-and-whitelabel.md)):**
   - Внутренняя таблица `sys_runtime_lineage(lineage_id, db_writer_epoch, last_external_effect_seq)` и `sync_authority` сверяются при старте с внешним анкером вне бэкапа СУБД: в Cloud — с `cp_runtime_authority_ledger` (`RuntimeAuthorityToken v1`, `Ed25519` + `Rfc8785Jcs`, `TTL = 180 с`; при PITR эпоха в `aifina_cp` инкрементируется до старта пода), в On-Prem/Desktop — с системным сейфом ОС + `/var/lib/aifina-authority/seal.jcs`. Каждая исходящая команда при создании сохраняет неизменяемый **`origin_lineage_id`**, поэтому **`ExternalEffectIdempotencyKey = sha256('$originLineageId:$orgId:$cmdUlid')`** никогда не меняется при смене активного `lineage_id` на новом компьютере.
   - При обнаружении отката (`db_writer_epoch < expected_writer_epoch`) включается **`FENCED_RECONCILIATION_MODE`**: исходящие воркеры Банка/54-ФЗ/ЭДО/ТКС блокируются, сервис сверки в режиме чтения опрашивает внешние шлюзы по `sha256('$originLineageId:$orgId:$cmdUlid')`, помечает исполненные операции `SENT_EXTERNAL_RECONCILED` и выпускает `writer_epoch + 1` только после подтверждения акта расхождений.
   - Развёрнутый на новом ПК после потери старого компьютера архив `.aifina-backup` (или файл `.aifina` без активного `lineage_id` в сейфе ОС) открывается строго в **`CLONED_INSTANCE_READ_ONLY`**, откуда переводится в работу **без слепого сброса очереди** двухэтапной процедурой **`ClaimDisasterRecoveryWriterCommand`**: `CLONED_INSTANCE_READ_ONLY -> FENCED_RECONCILIATION_MODE -> ACTIVE_WRITER` (отзыв egress-лизы старого ПК в `Proxyma` / Control Plane с кодом отказа зомби-машине **`409 WRITER_SUPERSEDED_BY_RECOVERY`**, опрос квитанций Банка/ЭДО/ОФД/ТКС с отсечки бэкапа по `origin_lineage_id` и выпуск нового `lineage_id` + `writer_epoch + 1`).

---

## 3. B2B2C кабинет бухфирмы-аутсорсера (`partner-whitelabel` / `packages/aifina_partner`)

### 3.1. Кросс-базовый радар `cp_partner_client_radar` (200–500+ клиентов без fan-out опроса подов)

Клиентские поды публикуют при мутациях в `sync_outbox` коалесцированный сигнал `org.radar.signal.v1` (`~900 байт` JCS, не чаще 1 раза в `5 с` на `org_id`, защита монотонности `source_hlc`). Таблица `cp_partner_client_radar` в `aifina_cp` (`~210 КБ` на 500 клиентов под покрывающим индексом `(partner_id, is_archived, urgency_score DESC, org_id)`) отдаёт сводный экран за **`p95 < 80 мс`** ([ADR-011](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [DDL-01](../specs/ddl/01-control-plane-and-sdk-baseline-tables.md)):

- **Дедлайны ЕНС и ФНС:** баланс `ens_balance_minor` против предстоящего списания 28-го числа, статусы уведомлений ЕНП к **25-му числу** и НДФЛ к **25 и 3/5 числу**, обратный отсчёт **6 рабочих дней** на квитанцию по Требованиям ФНС (п. 3 ст. 80 НК РФ по `ref_production_calendar`).
- **Ошибки банков, ЭДО и лимит УСН 20 млн руб.:** обрывы токенов банков и отставание выписок, счётчик неразнесённых платежей и входящих УПД 5.03 / OCR `KnowKit`, ошибки касс `fiscal_job`, индикатор приближения к порогу НДС на УСН **20 млн руб.** (`usn_20m_threshold_bp`: `75%` жёлтый / `90%` красный).
- **Статус закрытия и биллинг бухфирмы:** светофор `preclose_light` по 36 проверкам закрытия месяца и точный счётчик хозяйственных операций `mtd_uho_count` для тарификации клиентов аутсорсера.

### 3.2. Четыре ролевых конвейера, отзыв доступа за `< 1 с` (`staff_epoch`), сублицензирование и `oklch` бренд

Сотрудники аутсорсера назначаются на пулы клиентов в `cp_partner_pool_assignment` по 4 конвейерным участкам ([SoD и конвейер партнёра](../specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md)):

| Ролевой конвейер | Код и активная персона | Разрешённый функциональный контур | Жёсткие ограничения (SoD и банковская/зарплатная тайна) |
| :--- | :--- | :--- | :--- |
| **1. Банк-оператор** | `BANK_OPERATOR` (`PRIMARY_OPERATOR:bank` -> `primary_accountant`) | Импорт/разбор выписок, эквайринг `57.03`, черновики платёжек и ЕНП. | Нет права подписи/отправки платежей в банк, скрыты счёт `70`, статьи `is_sensitive` и `pii_vault_*`. |
| **2. Участок первички** | `PRIMARY_DOCS_OPERATOR` (`PRIMARY_OPERATOR:docs` -> `primary_accountant`) | Разбор входящих/исходящих УПД 5.03 в ЭДО и сканов OCR, оприходование ТМЦ/услуг, сверка `60/62`. | Нет доступа к ЗУП, `pii_vault_*`, ФОТ руководства и закрытию периода. |
| **3. Расчётчик ЗП** | `PAYROLL_SPECIALIST` (`hr_payroll`) | ЗУП (`conf-payroll-hr`), НДФЛ/РСВ, расшифровка `pii_vault_*` под обязательным `AuditReadObligation` (`authz_read_audit`). | Скрыты коммерческая выручка, маржа, остатки по счетам `51/52` и управленческий P&L. |
| **4. Главбух-куратор** | `LEAD_ACCOUNTANT` / `TAX_REVIEWER` (`chief_accountant`) | Контроль пула, проверка `AI Month-Close`, ЕНС 25/28, ответы ФНС по **МЧД 003**, замок `Hard Close`. | Запрет единоличной отправки платежей без акцепта клиента при `strict SoD` и запрет отчуждения `owner_identity_id`. |

- **Отзыв доступа за `< 1 с` (`INV-PARTNER-REVOKE-1S`):** увольнение в `L0` ставит `cp_partner_staff.status = 'TERMINATED'`, инкрементирует `cp_partner_firm.staff_epoch + 1`, сбрасывает `PartnerStaffEpochCache` на узлах `aifina-server` (`<= 500 мс`) и закрывает WS/SSE-сессии. Все транзитивные `authz_delegation` внутри 200–500 баз гаснут за `< 1 с` с **`0` SQL-запросов к подам**, так как `PDP.can()` синхронно проверяет право делеганта `from_user_id` в `PartnerStaffEpochCache`.
- **Сублицензирование и `Client Handover` (`INV-PARTNER-HANDOVER`):** партнёр выдаёт слоты `app:accounting` из оптового пула (`funding_mode = 'direct'`), клиент `L1` докупает модули/AI (`funding_mode = 'self_pay'`). Собственник `owner_identity_id` (или ЕИО по УКЭП) разрывает связь **в 1 клик**: доступ `L0` гаснет за `< 1 с` (`engagement_epoch + 1`), слот возвращается в пул `L0`, а клиенту открывается **`14 дней GRACE_RW`** со 100% сохранением базы и аудита.
- **Кастомный домен/SMTP и `oklch` DTCG-бренд:** в `cp_partner_whitelabel_domain` привязываются поддомен (ACME TLS + `Host`) и SMTP (`SPF/DKIM/DMARC`). `BrandTokenResolver` компилирует палитру **DTCG 2025.10** в **`oklch([L, C, H])`** с контрастом **WCAG AA** (`>= 4.5:1` текст, `>= 3.0:1` UI), блокировкой акцентов в секторе красного сторно (`Chroma > 0.12` при `Hue 15..42°`) и финальным слоем `axioma_protected_invariants` в `.resolver.json`. Бланки КНД ФНС/СФР и УПД 5.03 в `Typst` не брендируются.

---

## 4. 152-ФЗ `PII Vault` с крипто-шреддингом и 3-плоскостной конверт лицензий `.axlic`

### 4.1. `PII Vault`, нулевой PII в проводках/аудите и Акт уничтожения по Приказу РКН № 179

```mermaid
stateDiagram-v2
    [*] --> ACTIVE: "Создание subject_ulid + индивидуальный DEK_subject (XChaCha20-Poly1305)"
    ACTIVE --> RETENTION_LOCKED: "Отзыв согласия 152-ФЗ при активном замке 402-ФЗ (5л) / НК РФ (5л) / 125-ФЗ (50л)"
    ACTIVE --> CRYPTO_SHREDDED: "30 дней по соискателю или отзыв согласия при 0 законных удержаний"
    RETENTION_LOCKED --> CRYPTO_SHREDDED: "Истечение max(retain_until) в pii_vault_retention_hold"
    CRYPTO_SHREDDED --> [*]: "Стирание DEK_subject + удаление blind_index + Акт РКН № 179 (>= 3 лет)"
```

1. **`INV-PII-ZERO-LEDGER`:** в таблицах проводок (`fin_journal_entry`, физической `fin_journal_line` + `VIEW fin_posting_line`, `fin_posting_group`), налогов (`tax_calculation`) и аудита (`sys_audit_record`, `agt_events` / логический `sys_audit_event`) — **строго `0` байт ПДн**, только суррогатный `subject_ulid` (`party_party.id` с `kind = 'person'`, `Физлицо #01J9...`). Санитайзер `PiiLedgerSanitizerMiddleware` в `CommandBus` и гейт `bin/pii_ledger_leak_gate.dart` блокируют утечку ФИО/паспортов/СНИЛС в текстовые поля ([ADR-013](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [DDL-02](../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md)).
2. **Шифрование и поиск:** 5 `FORCE RLS` таблиц (`pii_vault_org_kek`, `pii_vault_subject`, `pii_vault_blind_index`, `pii_vault_retention_hold`, `pii_destruction_act`). Карточка шифруется per-subject ключом `DEK_subject` (256 бит, **`XChaCha20-Poly1305`**, nonce 24B, `AAD = org_id || ':' || subject_ulid || ':' || kek_version`) под `KEK_org` (KMS РФ / локальный DMK); поиск по ИНН ФЛ, СНИЛС, тел. E.164 и email идёт по `HMAC-SHA256(BIK_org, canonical_value)`.
3. **Legal Hold и крипто-шреддинг:** документы выставляют замки в `pii_vault_retention_hold` (`FZ402_PRIMARY_5Y`, `NK_RF_5Y`, `PRI236_INS_CARD_6Y`, `FZ125_HR_50Y` / `75Y`, `LITIGATION_HOLD`). До их истечения отзыв согласия **блокирует** шреддинг и переводит запись в `RETENTION_LOCKED` (скрыта из UI/ИИ, архивный доступ по `pii.statutory_archive.read` под `authz_read_audit`). После `max(retain_until)` воркер зануляет `wrapped_dek`, `nonce_24b`, `encrypted_payload`, удаляет строки `pii_vault_blind_index` и пишет неизменяемый **Акт об уничтожении ПДн по Приказу РКН № 179** (`destroyed_dek_sha256` + выгрузка журнала ИСПДн без ПДн, хранение `>= 3 лет`) при `0` изменений в Главной книге.

### 4.2. Конверт лицензий `.axlic` (`AxiomaEntitlementEnvelope v1` + `Tariffler` + этика `Valid -> Grace -> Read-Only`)

Единый JSON-конверт `.axlic` компилируется и подписывается **исключительно в `apps/control-plane` (`AxlicIssuerService`)** алгоритмом **`PureEdDSA Ed25519`** над **`Rfc8785Jcs(payload)`** ([ADR-003](../decisions/01-platform-stack-rust-and-3-contours.md), тестовый публичный ключ `F9Hg7VbhXvAxW3kvhHR79vCTn16ZQqgtNS7CN2biCnE=`), потребляя коммерческий снимок Плоскости C от `Tariffler` (`SignedSnapshotExporter`, `entitlement.snapshot.v1`), и верифицируется `Ed25519LicenseVerifier` + `EntitlementStateMachine` (`axioma_core`) во всех контурах с монотонной защитой от переупорядочивания **`envelopeSeq >= 1`** (`7 -> 8 -> 7`: `<` — отказ устаревшей ревизии, `==` — идемпотентный `NOOP` при совпадении хеша, `>` — применение; [ADR-014](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [S04 Лицензирование](../specs/access/03-3plane-licensing-tariffler-slots-and-quotas.md)):
- **Плоскость A (`planeAInstance`):** контур, `instanceId` (`inst_<ULID>` для `standalone_solo` / `onprem_enterprise`), срок / `perpetual`, `graceDays = 14`, защита часов `monotonicClockAnchorEpochSec` (`MonotonicClockGuard`) и толерантный аппаратный кворум **`thresholdK = 3` из `totalN = 5`** отпечатков железа (плюс схема Шамира `3-из-5` над `GF(2^256 + 297)` для `AxiomaOfflineLeaseToken` Air-Gap AI пакета).
- **Плоскость B (`planeBRegcontent`):** TUF-каналы `.atcp` и дата `updatesUntil`. Инвариант **`INV-REGC-9`** (`stalePackReadWriteAllowed: true`): истечение подписки останавливает загрузку будущих `.atcp`, но все уже установленные налоговые правила и макеты работают вечно.
- **Плоскость C (`planeCTariffler`) и деградация `INV-BILL-2`:** срез ревизии `assignmentRevisionId` и эпохи **`tarifflerPolicyEpoch >= 0`** (`activeSlots` включая `'app:accounting'`, конфигурации `conf:*`, квоты `maxActiveOrgs`, `maxConcurrentSeats`, `maxStorageBytes`, `monthlyAiCreditsMinor` `ControLLM`). Переходы: `VALID -> GRACE (14 дней полного RW) -> READ_ONLY_EXPIRED | DRIFT_READ_ONLY | READ_ONLY_OVER_QUOTA`, где клиенту **навсегда сохранены 100% чтение, печать первички/ОСВ, ретроспективная консолидация и полный экспорт базы через `ModeMigration`** (жёсткий блок `TAMPER_FAIL_CLOSED` — только при подделке подписи `Ed25519`).

---

## 5. Холдинговый учёт и ВГО (`conf-holding-vgo` / `ADR-016`)

Все организации периметра `grp_perimeter` и системная `Elimination_Entity` (`org_kind = 'VIRTUAL_ELIMINATION'`) размещаются в одной выделенной БД `aifina_acc_<holding_hex>` (`Holding Affinity`, §2.2), обеспечивая локальную сверку и элиминацию в памяти одного узла PG 19 ([ADR-016](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)).

### 5.1. Неприкосновенность `RSBU`, межфирменная зеркализация и матрица сверки `ICMR`

```mermaid
flowchart LR
    Org1["ЮЛ-1 Продавец (ОСНО 22%): проведение исходящего УПД 5.03"]
    Mir["IntercompanyMirrorService (grp_sku_crosswalk + grp_ic_mirror_link)"]
    Org2["ЮЛ-2 Покупатель (УСН 5%/7%): предзаполненный черновик поступления doc_draft_entry"]
    ICMR["Матрица сверки ICMR (grp_ic_match_group)"]
    Elim["Elimination_Entity: книга MGMT_ELIM (0 записей в RSBU — INV-CONSOL-RSBU-IMMUTABLE)"]

    Org1 --> Mir --> Org2
    Org1 & Org2 --> ICMR --> Elim
```

1. **Закон `INV-CONSOL-RSBU-IMMUTABLE`:** модуль консолидации лишён прав записи в книги `book_code = 'RSBU'` и регистры `tax_*` участников. Все поправки пишутся сбалансированными проводками (`SUM(Dr) == SUM(Cr)` в `int64` копейках) в книгу **`book_code = 'MGMT_ELIM'`** виртуальной `Elimination_Entity` (`CONSOL = SUM(MGMT_i) + MGMT_ELIM`).
2. **Межфирменная зеркализация (`ЮЛ-1 -> черновик поступления ЮЛ-2`):** проведение исходящего УПД 5.03 / УКД 5.02 / счёта у продавца `ЮЛ-1` контрагенту из `grp_perimeter` через `IntercompanyMirrorService` (`grp_sku_crosswalk` + `ic_contract_norm`) создаёт у покупателя `ЮЛ-2` предзаполненный черновик поступления (`doc_draft_entry`, `MIRROR_PENDING_ACCEPT`, сохраняющий строки, ставки НДС и строку `5б`) со связкой `ic_link_ulid` (строго черновик под акцепт главбуха `ЮЛ-2` ради закрытых периодов и ст. 86 НК РФ).
3. **Матрица сверки ВГО (`ICMR` — `grp_ic_match_group`):** строки с `ic_partner_org_id`, `ic_contract_norm`, `ic_flow_class` непрерывно сводятся в 5 статусов: `MATCHED_EXACT`; `MATCHED_ASYMMETRIC_VAT` (штатная продажа с ОСНО `22%` на УСН `5%/7%/до 20М` без счёта `19`); `TIMING_CASH_TRANSIT` (`Дт 57.VGO_CIT / Кт 62,66.VGO` на `T_close` с автореверсом на `T_close + 1`); `TIMING_GOODS_TRANSIT` (`Дт 45.VGO_GIT / Кт 90.02` по внешней себестоимости `C_ext` с автореверсом); `DISPUTED_AMOUNT` (блокирует `CONSOLIDATED_HARD_CLOSE`).

### 5.2. Автоматическая элиминация ВГО-оборотов, ДЗ/КЗ, асимметричного НДС и `URP` в запасах/ОС

Движок `HoldingEliminationEngine` (`grp_consolidation_run`) детерминированно элиминирует все 5 классов ВГО в `MGMT_ELIM`:
1. **Обороты реализации, взаимная ДЗ/КЗ и невозмещаемый НДС РФ 2026 (`91.02.VGO_VAT`):** схлопывает расчёты `Дт 60.VGO / Кт 62.VGO` (и авансы `60.02 <-> 62.02`) на валовую сумму с НДС; элиминирует чистую выручку `Дт 90.01.VGO`, а при продаже с ОСНО `22%` на спецрежим без права вычета выделяет невозмещаемый в бюджет НДС из активов/расходов покупателя на прозрачную статью управленческого P&L **`91.02.VGO_VAT` («Налоговые потери группы на НДС по ВГО»)**.
2. **Нереализованная внутригрупповая прибыль в запасах и основных средствах (`URP / НПЗ`):**
   - **Запасы (`41`, `43`, `10` и склады комиссионеров FBO WB/Ozon `45`):** по партиям FIFO в `grp_inventory_ic_lot` на непроданную внешнему рынку долю остатка исключается внутренняя наценка (`Дт 90.02.VGO_URP / Кт 41,45.VGO_URP`) и вычищается капитализированный входной НДС спецрежима (`Дт 91.02.VGO_VAT / Кт 41,45.VGO_ADJ`), доводя оценку остатков строго до внешней себестоимости `C_ext` до копейки с автоматическим высвобождением маржи по мере внешних продаж.
   - **Основные средства (`01 / 02 / 08`, `grp_fa_ic_transfer`):** в месяце внутригрупповой купли-продажи ОС снимается внутренняя наценка `Дт 91.01.VGO_FA (или 84.VGO_FA) / Кт 01.VGO_URP`, а в каждом последующем месяце оставшегося СПИ сторнируется избыточная амортизация наценки `Дт 02.VGO_URP / Кт 20,26,44.VGO_DEPR`.
3. **Займы, аренда ФСБУ 25/2018, валютная трансляция IAS 21 и доля меньшинства (`NCI`):** схлопываются взаимные займы (`66.03, 67.03 <-> 58.03`, обороты тела исключаются из ДДС группы) и проценты (`91.01.VGO_INT <-> 91.02.VGO_INT` / `08.VGO_INT`); развязывается асимметрия внутригрупповой аренды ФСБУ 25/2018 (аннулируются ППА `01.ППА/02.ППА` и обязательство `76.ОА` арендатора при сохранении физической амортизации здания у балансодержателя и разницы на `84.VGO_LEASE`); пересчитываются зарубежные компании периметра (`83.CTA`), элиминируются дивиденды и выделяется `NCI` (`Дт 99.NCI / Кт 84.NCI`) после очистки прибыли от восходящей `URP`.

---

## 6. Верификационные гейты домена

| Инвариант ([S05](../specs/safety/01-formal-accounting-and-tax-invariants.md)) | Критерий приёмки | Автоматический гейт |
| :--- | :--- | :--- |
| **`INV-RLS-PAIR-FORCE`** | 100% таблиц `tenant: true` несут `ENABLE + FORCE RLS` и пару `axg_tenant AS RESTRICTIVE` + `axg_scope_* AS PERMISSIVE`; `0` сессионных `SET`. | `rls_tools.dart` (`M1..M12`) + `bin/pooler_tx_lint.dart` |
| **`INV-MIGR-4S` & `INV-AUTH-FENCE`** | Онлайн-переезд контуров удерживает запись `<= 4 с` (`0` простоя чтения, `SHA-256` паритет); PITR-откат переводит очереди в `FENCED_RECONCILIATION_MODE`. | `online_mode_migration_cutover_test.dart` + PITR chaos test |
| **`INV-PARTNER-REVOKE-1S`** | Инкремент `staff_epoch` при увольнении гасит доступ и транзитивные `authz_delegation` на 500 базах за `< 1 с` с `0` SQL к подам; Handover даёт `14` дней `GRACE_RW`. | `partner_500_orgs_revoke_latency_test.dart` |
| **`INV-PII-ZERO` & `INV-BILL-2`** | `0` ПДн в проводках/аудите, Акт РКН № 179 и блокировка при Legal Hold; конверт `.axlic` (`3-of-5`) гарантирует вечное чтение и экспорт при истечении. | `bin/pii_ledger_leak_gate.dart` + `axlic_3plane_test.dart` |
| **`INV-CONSOL-KOPECK`** | `0` мутаций в `RSBU`; точное копеечное схождение баланса `MGMT_ELIM` по всем 5 классам ВГО (`91.02.VGO_VAT` + `URP` в запасах и ОС). | `vgo_5classes_kopeck_invariant_test.dart` (`kiri_check`) |
