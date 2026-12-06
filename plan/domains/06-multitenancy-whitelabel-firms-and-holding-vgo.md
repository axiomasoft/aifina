# Домен 06: Мультиарендность, B2B2C Бухфирмы (White-Label), PII Vault, Лицензирование и Холдинг ВГО

> **Статус:** `AiFina 2.0 Domain Specification` (синхронизировано с [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [Spec v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [Spec v2/02](../specs/v2/02-universal-tax-engine-and-packs.md))
> **Решения ADR:** [DECISIONS.md](../DECISIONS.md), [ADR-005..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-009..ADR-016](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03](../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 10](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Связанные спецификации:** [S01 Паритет схем и RLS](../specs/S01-database-schema-parity-and-rls-matrix.md) ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [DDL-01](../specs/ddl/01-control-plane-and-sdk-baseline-tables.md), [DDL-02](../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)), [S03 Контракты](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) ([REST/OpenAPI v1](../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md), [ATCP/МЧД/ЭДО](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)), [S04 Доступ и лицензирование](../specs/S04-access-personas-sod-and-3plane-licensing.md) ([Матрица персон](../specs/access/01-abilities-roles-and-active-persona-matrix.md), [SoD и конвейер партнёра](../specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md), [Конверт .axlic и Tariffler](../specs/access/03-3plane-licensing-tariffler-slots-and-quotas.md)), [S05 Инварианты и Upstream PRs](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) ([Формальные инварианты](../specs/safety/01-formal-accounting-and-tax-invariants.md), [Upstream PR Blueprint](../specs/safety/03-upstream-packages-pr-blueprint.md)).

---

## 1. Владение модулей и границы ответственности

Весь серверный, мультитенантный, авторизационный, лицензионный, партнёрский и холдинговый стек исполняется в едином толстом **Rust Core** (`crates/aifina-rs/crates/aifina-*`, Edition 2024, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в доменных крейтах, `0%` серверного Dart и `0` runtime-зависимости от архивного `../packages/erp-sdk`; [Spec v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)).

| Модуль / Контур | Путь в репозитории | Ключевые крейты, таблицы и компоненты | Зона исключительной ответственности |
| :--- | :--- | :--- | :--- |
| **Control Plane (`aifina_cp`)** | `crates/aifina-rs/crates/{aifina-api, aifina-server}` (`Axum 0.8` + `utoipa 6` + `sqlx 0.9`) | БД `aifina_cp` (PG 19.0): `cp_pod_catalog`, `cp_org_placement_registry`, `cp_partner_firm`, `cp_client_account`, `cp_partner_engagement`, `cp_partner_staff`, `cp_partner_pool_assignment`, `cp_partner_client_radar`, `cp_runtime_authority_ledger`; `PlacementRouter`, `PerOrgTokenBucket`, `PartnerStaffEpochCache` | Маршрутизация организаций (`placement_epoch`), оркестрация онлайн-миграций, анкер `writer_epoch`, приём сигналов радара 200–500 клиентов и push-инвалидация эпох доступа. `0` кросс-базовых запросов в БД `FlexCRM`. |
| **`aifina-authz`** | `crates/aifina-rs/crates/aifina-authz/` (Уровень 1 DAG, `#![forbid(unsafe_code)]`) | `Pdp` (`Authz`, `QueryAuthz`), `Snapshot`, `RoleRepository`, `ApprovalRepository`, `AuthzAudit`, `CanonicalDecisionTrace`, генератор политик в `aifina-store-pg`, таблицы `authz_role`, `authz_ability`, `authz_role_ability`, `authz_user_role`, `authz_policy`, `authz_delegation`, `authz_sod_rule`, `authz_read_audit`, `authz_approval`, `authz_rules_version` | Решения `PDP.can()` (`p99 <= 2 мкс` native Rust), единственная активная персона сессии (`ActivePersona`), адаптивный `SoD` и `dualControl`, защита `is_sensitive` (`Boundary-Free Payload Law`, `ai_forbidden`) и парный PG 19 `FORCE RLS` (`axg_tenant` + `axg_scope_<cmd>`). |
| **`aifina-licensing`** | `crates/aifina-rs/crates/aifina-licensing/` (Уровень 7 DAG) + `crates/aifina-ports` (`EntitlementPort`) + `Tariffler` (`SignedSnapshotExporter`) | `AxlicIssuerService` (единственный компилятор/подписант `.axlic`), `LicenseVerifier`, `Ed25519LicenseVerifier`, `OfflineLease`, `EntitlementState`, `EntitlementStateMachine`, `lic_state`, `regc_channel_subscription`, порт `EntitlementPort` (`0` `axum`/`sqlx`/`rusqlite`/`tokio`) | Выпуск и проверка 3-плоскостного конверта `AxiomaEntitlementEnvelope v1` (`PureEdDSA Ed25519` + RFC 8785 JCS 440 векторов, `0` `serde_jcs 0.1`, монотонный `envelopeSeq`, `planeAInstance.instanceId`, `tarifflerPolicyEpoch`), кворум железа `K = 3 из N = 5` и переходы `VALID -> GRACE -> READ_ONLY*` (`INV-BILL-2`). |
| **`aifina-store-pg` + `aifina-store-sqlite` + `aifina-launcher`** | `crates/aifina-rs/crates/{aifina-store-pg, aifina-store-sqlite, aifina-launcher, aifina-client-bridge}` | `TenantTx` (`sqlx >= 0.9.1`, 1-RTT 8-GUC + shared org lock), `SqliteStore` (`rusqlite` + `sqlite3mc 2.7.1` на SQLite `>= 3.54`, резерв `sqlcipher-src v421`), `ModeMigration`, `mode_migration_run`, `MigrationSnapshot`, `MigrationReceipt`, `RuntimeAuthority` (`sync_authority`), `OutboxPort`, `sync_outbox`, `sync_inbox`, `sync_conflict_log`, `StorageSafetyGate`, `LocalAuthorityAnchor` (`seal.jcs`) | Доступ к `PG 19.0` (`sqlx 0.9`) и `SQLite >= 3.54` (`sqlite3mc 2.7.1`), 8-GUC пролог, онлайн-переезд `SQLite <-> Shared Pod <-> Dedicated PG`, барьер локальности `.aifina`, fencing исходящих очередей и TUF-обновления `Slot A / Slot B`. |
| **`aifina-partners`** | `crates/aifina-rs/crates/aifina-partners/` (Уровень 7 DAG) + тонкие UI-рендереры `apps/aifina-client` (Flutter Native) и `apps/aifina-web` (React 19) | Инжестер `org.radar.signal.v1`, `PartnerConveyorRouter`, `PartnerSublicenseAllocator`, `ClientHandoverService`, `BrandTokenResolver` (OKLCH DTCG-токены для Flutter и React 19), `CustomDomainSmtpVerifier` | B2B2C кабинет бухфирмы на 200+ клиентов, 4 ролевых конвейера, сублицензирование, разрыв в 1 клик, кастомный домен/SMTP и генератор `oklch` DTCG-палитры без бизнес-логики в UI. |
| **`PII Vault 152-ФЗ` (`aifina-org`)** | `crates/aifina-rs/crates/aifina-org/src/pii_vault/` (Уровень 2 DAG, `#![forbid(unsafe_code)]`) | **6 таблиц:** `pii_vault_subject`, `pii_vault_retention_hold`, `pii_vault_key`, `pii_vault_cipher`, `pii_vault_blind_index`, `pii_vault_destruction_act` (VIEW `pii_destruction_act`); `PiiLedgerSanitizerMiddleware`, `CryptoShreddingScheduler` | Шифрование ПДн `XChaCha20-Poly1305` (`CORE_STATUTORY_DEK` / `OPT_OPERATIONAL_DEK`), blind-индексы `HMAC-SHA256`, бессрочные холды ст. 283/ОС/ст. 89-93 НК РФ и WORM Акт РКН № 179. |
| **`configs/holding`** | `configs/holding/` (канон `conf-holding-vgo` из `ADR-016`, Уровень 8 DAG, поверх `crates/aifina-tax` и `crates/aifina-ledger`) | `grp_perimeter`, `grp_ownership_share`, `grp_sku_crosswalk`, `grp_ic_mirror_link`, `grp_ic_match_group`, `grp_inventory_ic_lot`, `grp_fa_ic_transfer`, `grp_consolidation_run`; иерархические деревья `tax_filing_unit` (`parent_filing_unit_id`); `IntercompanyMirrorService`, `IcmrMatcher`, `HoldingEliminationEngine` | Мультиюрисдикционные деревья `tax_filing_unit` (`RU + KZ + AE` через `packs/*`), зеркализация первички (`ЮЛ-1 -> черновик ЮЛ-2`), матрица сверки `ICMR`, элиминация ВГО-оборотов, ДЗ/КЗ, асимметричного НДС РФ 2026 и `URP` в запасах/ОС в книге `MGMT_ELIM`. |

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
- **`L2` Organization (`core_organization`):** базовая единица строгой изоляции данных (`org_id` — **Префиксный ULID** `org_01J...`, формат `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`, `TEXT COLLATE "C" NOT NULL` в PG 19 и `length(id) BETWEEN 30 AND 31` в SQLite `STRICT`; `1 core_organization == 1 ИНН` в РФ, а в мультиюрисдикционных холдингах `1 org_id` поддерживает дерево единиц налоговой отчётности `tax_filing_unit` с `parent_filing_unit_id` в `crates/aifina-tax`). Для холдинга в `L1` создаётся системная `Elimination_Entity`.
- **`L3` Branch / CFD (`ref_direction` + обособленные КПП):** аналитический разрез P&L, 6-НДФЛ по ОКТМО/КПП и строковый фильтр `core_membership.direction_scope`.

### 2.2. Tiered PG 19.0 Data Plane, Yandex Odyssey 1.3+ и контур Standalone SQLite

Архитектура совмещает плотные Shared-поды для МСБ, физически изолированные БД для холдингов ([ADR-009](../decisions/02-tenancy-access-licensing-and-whitelabel.md)) и зашифрованный локальный контур ([ADR-005](../decisions/01-platform-stack-rust-and-3-contours.md)):

| Контур хранения | Ёмкость и правило размещения | Стек СУБД, пулинг и операционные барьеры |
| :--- | :--- | :--- |
| **Ярус 1: Shared PG 19 Pods (`aifina_pod_0001..N`)** | **`2 500–4 000` активных организаций** или потолок **`150 000 000` строк `fin_journal_line`** на HA-пару (16 vCPU / 64 GB RAM). **Partner Affinity:** клиенты одной бухфирмы `L0` колоцируются в 1–2 пода по `affinity_bucket`. | `PGDATA=/var/lib/postgresql/19/docker`, `default_toast_compression = lz4`, `jit = off`; сжатие таблиц после выселения — **`REPACK (CONCURRENTLY)`**; стабильность планов — `pg_plan_advice`; чтение с реплик — `WAIT FOR LSN '<lsn>' WITH (MODE 'standby_replay', TIMEOUT '500ms', NO_THROW)`. |
| **Ярус 2: Dedicated PG 19 DBs (`aifina_acc_<hex>`)** | 1 аккаунт/холдинг `L1` на выделенную БД. **Holding Affinity:** все `core_organization` группы и `Elimination_Entity` лежат на одном узле. Автоэвакуация вверх при `>= 5M` строк `fin_journal_line`, `>= 15 ГБ`, `> 30 TPS` (15 мин) или тарифе `Pro/Holding`. | Индивидуальный per-tenant PITR, локальная консолидация ВГО внутри одного процесса PG 19 за миллисекунды. |
| **Пулинг `Yandex Odyssey 1.3+`** | Стоит перед всеми подами и выделенными БД (`PgBouncer 1.26+` допускается в малом On-Prem). | Режим `pool "transaction"`, **`pool_reserve_prepared_statement yes`**, `pool_size = 48` (`axioma_app`) + `8` (`axioma_app_batch`). Драйвер **`crates/aifina-store-pg`** (`sqlx >= 0.9.1`, `tls-rustls`, `#![forbid(unsafe_code)]`, `TenantTx`), `enable_migrations = false` на воркерах. |
| **Standalone Desktop (`aifina-store-sqlite`)** | 1 локальный файл `<name>.aifina` под управлением `crates/aifina-store-sqlite` (`rusqlite` + upstream амальгамация **`sqlite3mc 2.7.1`** поверх **SQLite `>= 3.54`** через `cc` в `build.rs`, резерв `sqlcipher-src v421`; уязвимый `sqlite3mc-src` 3.53.4 / RUSTSEC-2026-0459 запрещён). Тонкий нативный `apps/aifina-client` обращается к ядру через `aifina-client-bridge` (`flutter_rust_bridge >= 2.13.0` Native C-ABI, `0` прямого SQLite в UI и `0` Flutter Web). | Шифр **`ChaCha20-Poly1305`** (проверка `pragma_cipher == 'chacha20'`), 3-слотовый `.keystore` (оборачивающий `DEK` БД и `DMK` `PII Vault`: `DPAPI/Keychain/libsecret`, `Argon2id` 64 MiB, 24-словный Recovery Key), запрет `Litestream v0.5` поверх шифра, самодостаточный комплект восстановления **`.aifina-backup`** (`db.aifina` `VACUUM INTO` + `db.aifina.keystore` + `cas/sha256/*` & `cas-manifest.jcs.json` + `regcontent/*.atcp` + `external-receipts-ledger.jcs.json`), 4-шаговый `StorageSafetyGate` и нативный Rust-бинарник `crates/aifina-launcher` для TUF-обновлений `Slot A / Slot B` (`ADR-006`, включая Turnkey Windows `InnoSetup` + portable `PG 19.0` на порту `55432` для `server/win-x64`). |

**Защита от шумного соседа (`Noisy Neighbor Shield`):** для роли `axioma_app` установлены `transaction_timeout = '15s'`, `statement_timeout = '5s'`, `idle_in_transaction_session_timeout = '10s'`, `lock_timeout = '2s'`, `temp_file_limit = '256MB'`; `PerOrgTokenBucket` ограничивает организацию на Shared Pod `<= 4` параллельными OLTP-транзакциями; CI-линтер `crates/aifina-ci` (`pooler_tx_lint` в `tools/bin/aifina-gate.sh`) блокирует сессионный `SET`, `PREPARE`, `TEMP TABLE` без `ON COMMIT DROP` и `LISTEN/NOTIFY`.

### 2.3. Парный PG 19 FORCE RLS, 8-GUC пролог транзакции и гигиена ст. 86 НК РФ

Рукописный `CREATE POLICY` запрещён ([ADR-010](../decisions/02-tenancy-access-licensing-and-whitelabel.md)). Процедура `axioma.install_paired_force_rls(..., p_allow_in_sandbox)` (`0001_pg19_roles_gucs_and_paired_rls_helpers.sql`) атомарно ставит политики для двух бесправных ролей (`NOBYPASSRLS`) на каждой таблице `tenant: true` ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md)):

```sql
ALTER TABLE "public"."fin_journal_line" ENABLE ROW LEVEL SECURITY;
ALTER TABLE "public"."fin_journal_line" FORCE ROW LEVEL SECURITY;

-- 1. Роль видимости приложения axioma_app (симметрия v_sens_predicate на SELECT/INSERT/UPDATE + InitPlan ::TEXT[])
CREATE POLICY axg_tenant ON "public"."fin_journal_line"
  AS RESTRICTIVE FOR ALL TO "axioma_app"
  USING (org_id = (SELECT axioma.current_org_id()))
  WITH CHECK (org_id = (SELECT axioma.current_org_id()));

CREATE POLICY axg_scope_select ON "public"."fin_journal_line"
  AS PERMISSIVE FOR SELECT TO "axioma_app"
  USING ((SELECT axioma.current_actor_id()) IS NOT NULL
     AND (direction_id IS NULL OR (SELECT axioma.scope_all_directions()) OR direction_id = ANY ((SELECT axioma.visible_direction_ids())::TEXT[]))
     AND (NOT is_sensitive_entry OR (SELECT axioma.can_read_sensitive())));
-- Аналогично: axg_scope_insert (включая NOT axioma.is_sandbox() при p_allow_in_sandbox=FALSE), axg_scope_update, axg_scope_delete

-- 2. Роль-гарант инвариантов axioma_ledger_guard (SECURITY DEFINER триггеры I1/I3/period_lock/open_item/pii_vault)
CREATE POLICY axg_guard_tenant ON "public"."fin_journal_line"
  AS RESTRICTIVE FOR ALL TO "axioma_ledger_guard"
  USING (org_id = (SELECT axioma.current_org_id()))
  WITH CHECK (org_id = (SELECT axioma.current_org_id()));

CREATE POLICY axg_guard_scope ON "public"."fin_journal_line"
  AS PERMISSIVE FOR ALL TO "axioma_ledger_guard"
  USING ((SELECT axioma.current_org_id()) IS NOT NULL)
  WITH CHECK (org_id = (SELECT axioma.current_org_id()));
```

- **Инвариант пары и роли-гаранта (`OPUS-Z1-02/03, Z1-14/15`):** `axg_tenant AS RESTRICTIVE` отсекает чужие `org_id` (`fail-closed`, `InitPlan`), `v_sens_predicate` защищает `SELECT/INSERT/UPDATE`, `p_allow_in_sandbox` блокирует запись песочницы в боевые таблицы, а `axioma_ledger_guard` (`FOR ALL`) видит все строки и `FOR SHARE` внутри активной `org_id` без риска межтенантной утечки.
- **Атомарный 1-RTT пролог из 8 локальных GUC + разделяемый замок `org:`:** внутри `TenantTx::begin` (`crates/aifina-store-pg`, `sqlx 0.9`) первым выражением выполняется:
  `SELECT set_config('axioma.tenant_id', $1, true), set_config('axioma.org_id', $2, true), set_config('axioma.actor_id', $3, true), set_config('axioma.active_persona', $4, true), set_config('axioma.visible_direction_ids', $5, true), set_config('axioma.read_sensitive', $6, true), set_config('axioma.sandbox', $7, true), set_config('axioma.placement_epoch', $8, true), CASE WHEN $9::boolean THEN pg_advisory_xact_lock_shared(hashtextextended('org:' || $2, 0)) END;`
  Все 8 переменных имеют `is_local = true` и сбрасываются при завершении транзакции. Сессия удерживает ровно одну активную персону (`|active_persona| = 1`, 8 персон `ADR-012`, матрица в [S04 Активные персоны](../specs/access/01-abilities-roles-and-active-persona-matrix.md)).
- **Налоговая гигиена ст. 86 НК РФ:** прямой обмен с банками и сдача отчётности самостоятельных ЮЛ идут через `Client-Direct Egress` или изолированный `per-org` маршрут `Proxyma`; отправка через шлюз бухфирмы `L0` технически разрешена только при наличии валидной **МЧД 003** в `cp_partner_engagement.mchd_registry_guid`; правило `sod.tax_hygiene.no_batch_cross_inn_sign` запрещает пакетную подпись платёжек разных ИНН одной кнопкой; нумерация изолирована в `sys_doc_sequence(org_id, doc_type, fiscal_year)`.

### 2.4. Онлайн-миграция между контурами (`SQLite <-> Shared Pod <-> Dedicated PG`, cutover `<= 4 с`) и `RuntimeAuthority`

```mermaid
sequenceDiagram
    autonumber
    participant Rtr as "PlacementRouter (aifina-api / aifina-server)"
    participant CP as "aifina_cp (cp_org_placement_registry)"
    participant Src as "Источник (epoch=N)"
    participant Dst as "Приёмник (epoch=N+1)"

    CP->>Src: "Включить cdc_capture_on = TRUE в sys_org_local_epoch"
    Src->>Dst: "Базовый снимок ModeMigration REPEATABLE READ + догон sys_migration_cdc_log до < 500 строк"
    CP->>Src: "pg_advisory_xact_lock(org_id, 2s) + write_fenced = TRUE (чтение ОСВ идёт без паузы по MVCC)"
    Rtr->>Src: "Запись -> fn_assert_org_write_admissible возвращает SQLSTATE 55000 (удержание ретрая <= 4 с)"
    Src->>Dst: "Финальный хвост CDC + сверка потабличных SHA-256 (MigrationSnapshot) и SUM(Dr) == SUM(Cr)"
    CP->>Dst: "active_epoch = N+1, write_fenced = FALSE + CAS обновление placement_epoch = N+1 в aifina_cp"
    Rtr->>Dst: "Удержанная транзакция прозрачно коммитится в новую БД с сохранением всех PrefixedUlid и истории"
```

1. **Бесшовный `OnlineOrgMover` (`cutover 1.5–4.0 с`, `0` простоя чтения, `0` потерянных коммитов, `OPUS-Z7-01..07`):** использует разделяемый `pg_advisory_xact_lock_shared('org:' || org_id)` на пишущих транзакциях и эксклюзивный замок + `core_organization.write_fence_state = 'DRAINING_FREEZE'` (`axioma.assert_write_admission`), инкрементальный XOR-хеш `H = XOR sha256(pk || row_jcs)`, буфер входящих вебхуков `cp_inbound_spool`, дренаж `DISPATCHING` задач и единственную точку линеаризации CAS `cp_org_placement_registry.placement_epoch = N + 1` (без отката по таймеру после CAS и с вечным `MOVED_READ_ONLY` на источнике).
2. **Внешний крипто-анкер `RuntimeAuthority`, неизменяемый `origin_lineage_id` и синхронизация нумераторов на DR (`INV-AUTH-FENCE-BEFORE-EFFECT`, [ADR-015](../decisions/02-tenancy-access-licensing-and-whitelabel.md)):**
   - Внутренняя таблица `sys_runtime_lineage` и `sync_authority` сверяются при старте с внешним анкером вне бэкапа СУБД (`cp_runtime_authority_ledger` + `cp_org_placement_history` в Cloud при PITR пода; сейф ОС + `seal.jcs` в On-Prem/Desktop). Каждая исходящая команда фиксирует намерение `DISPATCHING` до вызова сети и сохраняет неизменяемый **`origin_lineage_id`** (`ExternalEffectIdempotencyKey = sha256('$originLineageId:$orgId:$cmdUlid')`).
   - При обнаружении отката включается **`FENCED_RECONCILIATION_MODE`**, а на новом ПК архив `.aifina-backup` открывается в **`CLONED_INSTANCE_READ_ONLY`** и переводится в `ACTIVE_WRITER` двухшаговой `ClaimDisasterRecoveryWriterCommand`: отзыв egress-лизы зомби-машины (`409 WRITER_SUPERSEDED_BY_RECOVERY`), сверка внешних квитанций `external-receipts-ledger.jcs.json` и подъём сквозных нумераторов **`sys_doc_sequence := GREATEST(local_seq, max_external_number_seen, high_water_doc_number)`** (`OPUS-Z7-06`).

---

## 3. B2B2C кабинет бухфирмы-аутсорсера (`crates/aifina-partners` / White-Label)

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
| **3. Расчётчик ЗП** | `PAYROLL_SPECIALIST` (`hr_payroll`) | ЗУП (`configs/payroll`), НДФЛ/РСВ, расшифровка `pii_vault_*` под обязательным `AuditReadObligation` (`authz_read_audit`). | Скрыты коммерческая выручка, маржа, остатки по счетам `51/52` и управленческий P&L. |
| **4. Главбух-куратор** | `LEAD_ACCOUNTANT` / `TAX_REVIEWER` (`chief_accountant`) | Контроль пула, проверка `AI Month-Close`, ЕНС 25/28, ответы ФНС по **МЧД 003**, замок `Hard Close`. | Запрет единоличной отправки платежей без акцепта клиента при `strict SoD` и запрет отчуждения `owner_identity_id`. |

- **Отзыв доступа за `< 1 с` (`INV-PARTNER-REVOKE-1S`) и SoD по реальному человеку (`OPUS-Z5-19..22, Z7-08`):** статический `SoD` проверяется по объединению всех ролей `U abilities(user)`, динамический `SoD` — по физическому человеку `principal_id = coalesce(on_behalf_of, initiator_user_id, actor_id)`, правило `SOD-01` требует второго аппрувера на первый платёж на новый IBAN, а сводка ФОТ `is_sensitive` защищена порогом **`k >= 3` + доминированием `<= 50%`**. Увольнение в `L0` инкрементирует `staff_epoch + 1`, сбрасывая непередаваемые (`max_depth = 1`) `authz_delegation` и перепроверяя `first_approver_staff_epoch` на финальном акцепте.
- **Сублицензирование и `Client Handover` (`INV-PARTNER-HANDOVER`):** партнёр выдаёт слоты `app:accounting` (`direct`), клиент `L1` докупает модули/AI (`self_pay`). Собственник `owner_identity_id` (или ЕИО с проверкой ЕГРЮЛ) разрывает связь **в 1 клик**: инкрементируется `engagement_epoch + 1`, автоматически отзываются выданные куратором **`agt_autonomy_grants`** и токены подтверждения в полёте, создаётся обязательная задача отзыва доверенности **`MCHD_REVOKE_PENDING`**, а клиенту открывается **`14 дней GRACE_RW`** со 100% сохранением базы.
- **Кастомный домен/SMTP и `oklch` DTCG-бренд для Flutter и React 19:** в `cp_partner_whitelabel_domain` привязываются поддомен (ACME TLS + `Host`) и SMTP (`SPF/DKIM/DMARC`). `BrandTokenResolver` в `crates/aifina-partners` компилирует палитру **DTCG 2025.10** в **`oklch([L, C, H])`** и отдаёт единый набор дизайн-токенов обоим тонким UI-рендерерам — `apps/aifina-client` (Flutter Native Desktop/Mobile) и `apps/aifina-web` (React 19 CSS Custom Properties) — с контрастом **WCAG AA** (`>= 4.5:1` текст, `>= 3.0:1` UI), блокировкой акцентов в секторе красного сторно (`Chroma > 0.12` при `Hue 15..42°`) и финальным слоем `axioma_protected_invariants` в `.resolver.json`. Бланки КНД ФНС/СФР и УПД 5.03 в `Typst 0.15.1` (`aifina-render`) не брендируются.

---

## 4. 152-ФЗ `PII Vault` с крипто-шреддингом и 3-плоскостной конверт лицензий `.axlic`

### 4.1. `PII Vault`, нулевой PII в проводках/аудите и Акт уничтожения по Приказу РКН № 179

```mermaid
stateDiagram-v2
    [*] --> ACTIVE: "Создание subject + CORE_STATUTORY_DEK / OPT_OPERATIONAL_DEK"
    ACTIVE --> RESTRICTED_LEGAL_HOLD: "Отзыв согласия при открытом pii_vault_retention_hold (ст. 283 / ОС / 402-ФЗ / 125-ФЗ)"
    ACTIVE --> CRYPTO_SHREDDED: "30 дней по соискателю или отзыв согласия при 0 законных удержаний"
    RESTRICTED_LEGAL_HOLD --> CRYPTO_SHREDDED: "Закрытие открытых холдов + истечение монотонного effective_retain_until"
    CRYPTO_SHREDDED --> [*]: "Все DEK DESTROYED + 0 blind_index + WORM Акт РКН № 179 (>= 3 лет)"
```

1. **`INV-PII-ZERO-LEDGER`:** в таблицах проводок (`fin_journal_entry`, `fin_journal_line` + `VIEW fin_posting_line`), налогов (`tax_event`, `tax_ledger_entry`) и аудита (`sys_audit_record`, `agt_events`) — **строго `0` байт ПДн**, только суррогатный префиксный ULID `pty_01J...` (`party_party.id` с `kind = 'person'`). Санитайзер `PiiLedgerSanitizerMiddleware` в `crates/aifina-org` и гейт `crates/aifina-ci` (`pii_ledger_leak_gate`) блокируют утечку ФИО/паспортов/СНИЛС ([ADR-013](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [DDL-02](../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md)).
2. **6-табличный `PII Vault` и защита бэкапов (`0003.sql`):** `pii_vault_subject`, `pii_vault_retention_hold`, `pii_vault_key` (`CORE_STATUTORY_DEK` / `OPT_OPERATIONAL_DEK`, терминальный статус `DESTROYED`), `pii_vault_cipher` (`XChaCha20-Poly1305`, `AAD` привязан к `key_id` без `kek_version`), `pii_vault_blind_index` (`HMAC-SHA256`) и WORM `pii_vault_destruction_act` (VIEW `pii_destruction_act`). Ключи корзин сроков хранения `KEK_org_ret_<YYYYQn>` хранятся вне бэкапов БД (`retention-keyring` / KMS).
3. **Событийные холды и полнота шреддинга (`OPUS-Z1-16, Z7-11/12`):** `pii_vault_retention_hold` держит открытые удержания **`NK283_LOSS_CARRYFORWARD`** (убытки ст. 283 НК РФ + 5 лет после погашения), **`FIXED_ASSET_5Y_POST_EXIT`** (5 лет после выбытия ОС) и **`TAX_AUDIT_ART89_93_HOLD`** (проверка ст. 89/93 НК РФ) с монотонным полом `effective_retain_until`. Переход в `CRYPTO_SHREDDED` под `FOR UPDATE` проверяет, что все DEK `DESTROYED`, шифротексты `NULL`, `0` строк в `pii_vault_blind_index` и записан Акт РКН № 179 (`ALL_SUBJECT_KEYS`, `>= 3 лет`).

### 4.2. Конверт лицензий `.axlic` (5-состоянийный жизненный цикл + `LEGACY_STATUTORY_COMPLETION` + `ControLLM`)

Единый JSON-конверт `.axlic` (`axioma-entitlement-envelope.v1.schema.json`) компилируется и подписывается **исключительно в `crates/aifina-licensing` / `aifina-server` (`AxlicIssuerService`)** алгоритмом **`PureEdDSA Ed25519`** над каноническим **RFC 8785 JCS** (проверено на 440 тест-векторах; `serde_jcs 0.1` запрещён), проверяется через порт `EntitlementPort` (`crates/aifina-ports`), хранит монотонный `envelopeSeq` на уровне аккаунта (`cp_account_entitlement`, карантин `ENVELOPE_CONFLICT_QUARANTINE` при `seq== && hash!=` вместо ложного `TAMPER`) и управляет 5 каноническими состояниями ([ADR-014](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [S04 Лицензирование](../specs/access/03-3plane-licensing-tariffler-slots-and-quotas.md)):
- **Плоскость A (`planeAInstance`):** контур, `instanceId`, `expiresAt`, горизонт **`paidThroughPeriod` (`YYYY-MM`)**, `graceDays = 14`, `monotonicClockAnchorEpochSec` и кворум железа **`thresholdK = 3` из `totalN = 5`**.
- **Плоскость B (`planeBRegcontent`):** TUF-каналы `.atcp` и `updatesUntil` (`INV-REGC-9`: установленные пакеты работают вечно).
- **Плоскость C (`planeCTariffler`) и 5 состояний `INV-BILL-2`:** `assignmentRevisionId`, `tarifflerPolicyEpoch`, `activeSlots`, горизонты отключённых слотов **`slotPaidThrough` (`YYYY-MM`)** и квоты (`maxActiveOrgs` под `FOR UPDATE` + `quota_rank`, краш-безопасное списание AI-кредитов `ControLLM` **`RESERVE -> SETTLE | EXPIRE_RELEASE`**). Переходы: **`ACTIVE (VALID) -> GRACE_FULL (14 дн. RW) -> LEGACY_STATUTORY_COMPLETION -> EXPIRED_READ_EXPORT_ONLY -> READ_ONLY_DETERMINISTIC`** (`TAMPER_FAIL_CLOSED` — только при взломе подписи), где `LEGACY_STATUTORY_COMPLETION` разрешает закрытие периодов `<= paidThroughPeriod` / `slotPaidThrough` (с фиксацией admission-токена на весь `close_run`), проведение УКД/сторно и сдачу деклараций.

---

## 5. Холдинговый учёт, мультиюрисдикционные `tax_filing_unit` и ВГО (`configs/holding` / `ADR-016`)

Все организации периметра `grp_perimeter` и системная `Elimination_Entity` (`org_kind = 'VIRTUAL_ELIMINATION'`) размещаются в одной выделенной БД `aifina_acc_<holding_hex>` (`Holding Affinity`, §2.2), обеспечивая локальную сверку и элиминацию в памяти одного узла PG 19 ([ADR-016](../decisions/02-tenancy-access-licensing-and-whitelabel.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)). Для трансграничных холдингов (`RU + KZ + AE` на базе `packs/ru`, `packs/ae` и универсального `crates/aifina-tax`, [Spec v2/02](../specs/v2/02-universal-tax-engine-and-packs.md)) поддерживаются раздельные иерархические деревья **`tax_filing_unit` (`parent_filing_unit_id`)** для VAT-групп и CIT-групп при строгом нулевом присутствии страновых токенов в ядре `crates/aifina-tax`.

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

1. **Закон `INV-CONSOL-RSBU-IMMUTABLE`:** модуль консолидации лишён прав записи в книги `book_code = 'RSBU'` и регистры `tax_*` участников. Все поправки пишутся сбалансированными проводками (`SUM(Dr) == SUM(Cr)` в `i64` минорных единицах, на проводе строго `{"currency":"RUB","minor":"..."}`) в книгу **`book_code = 'MGMT_ELIM'`** виртуальной `Elimination_Entity` (`CONSOL = SUM(MGMT_i) + MGMT_ELIM`).
2. **Межфирменная зеркализация (`ЮЛ-1 -> черновик поступления ЮЛ-2`):** проведение исходящего УПД 5.03 / УКД 5.02 / счёта у продавца `ЮЛ-1` контрагенту из `grp_perimeter` через `IntercompanyMirrorService` (`grp_sku_crosswalk` + `ic_contract_norm`) создаёт у покупателя `ЮЛ-2` предзаполненный черновик поступления (`doc_draft_entry`, `MIRROR_PENDING_ACCEPT`, сохраняющий строки, ставки НДС и строку `5б`) со связкой `ic_link_ulid` (строго черновик под акцепт главбуха `ЮЛ-2` ради закрытых периодов и ст. 86 НК РФ).
3. **Матрица сверки ВГО (`ICMR` — `grp_ic_match_group`):** строки с `ic_partner_org_id`, `ic_contract_norm`, `ic_link_ulid`, `ic_flow_class` сводятся в статусы `MATCHED_EXACT`, `MATCHED_ASYMMETRIC_VAT`, `MATCHED_PARTIAL_VAT_170` (п. 4 ст. 170 НК РФ — `OPUS-Z4-17`), `TIMING_CASH_TRANSIT`, `TIMING_GOODS_TRANSIT` (включая изоляцию курсового разрыва на стыке периода на **`000.IC_TRANSIT`** вместо счёта **`91`** — `OPUS-Z4-20`) и `DISPUTED_AMOUNT`.

### 5.2. Автоматическая элиминация ВГО-оборотов, ДЗ/КЗ, асимметричного НДС и теневого `URP` в запасах/ОС

Движок `HoldingEliminationEngine` (`grp_consolidation_run`) элиминирует все 5 классов ВГО полным снимком в `MGMT_ELIM` (`OPUS-Z4-15..22`):
1. **Обороты реализации, взаимная ДЗ/КЗ и невозмещаемый НДС РФ 2026 (`91.02.VGO_VAT`):** схлопывает расчёты `Дт 60.VGO / Кт 62.VGO` на валовую сумму; элиминирует чистую выручку `Дт 90.01.VGO`, а невозмещаемый НДС спецрежима выделяет на **`91.02.VGO_VAT`**.
2. **Нереализованная внутригрупповая прибыль (`URP / НПЗ`) через теневой слой `grp_lot_group_cost` и защита уценки ФСБУ 5 (`OPUS-Z4-15/16`):**
   - **Запасы (`41`, `43`, `10` и FBO `45`):** каждая партия ведёт теневую тройку `c_ext_rem + vat_cap_rem + urp_rem == remaining_cost`, списываемую при частичной реализации через `MoneyAllocation` (`allocate_lr`, последнее списание забирает остаток — `0` «вечных копеек»). При уценке запасов на счёте `14` (ФСБУ 5) оценка группы равна `min(c_ext_rem, NRV_rem)` со сторнированием избыточного резерва сущности в `MGMT_ELIM` (без двойного вычитания маржи).
   - **Основные средства (`01 / 02 / 08`, `grp_fa_ic_transfer`):** снимается внутренняя наценка `Кт 01.VGO_URP` и ежемесячно сторнируется избыточная амортизация `Дт 02.VGO_URP / Кт 20,26,44.VGO_DEPR`.
3. **Займы, аренда ФСБУ 25/2018, валютная трансляция IAS 21 и восходящая доля меньшинства (`Upstream NCI`):** схлопываются займы и проценты; развязывается асимметрия внутригрупповой аренды ФСБУ 25 (`84.VGO_LEASE`); пересчитываются зарубежные дочки (`83.CTA`), элиминируются дивиденды, а при **восходящих (`upstream`) продажах** дочки материнской компании нереализованная `URP` уменьшает базу расчёта `NCI` пропорционально доле меньшинства (`Дт 99.NCI / Кт 84.NCI`, `OPUS-Z4-22`).

---

## 6. Верификационные гейты домена

| Инвариант ([S05](../specs/safety/01-formal-accounting-and-tax-invariants.md)) | Критерий приёмки | Автоматический гейт (`aifina-ci` / `cargo test`) |
| :--- | :--- | :--- |
| **`INV-RLS-PAIR-FORCE`** | 100% таблиц `tenant: true` несут `ENABLE + FORCE RLS` и пару `axg_tenant AS RESTRICTIVE` + `axg_scope_* AS PERMISSIVE`; `0` сессионных `SET`. | `crates/aifina-ci` (`rls_parity_gate` `M01..M14` + `pooler_tx_lint`) |
| **`INV-MIGR-4S` & `INV-AUTH-FENCE`** | Онлайн-переезд контуров удерживает запись `<= 4 с` (`0` простоя чтения, `SHA-256` паритет); PITR-откат переводит очереди в `FENCED_RECONCILIATION_MODE`. | `crates/aifina-store-pg` (`online_mode_migration_cutover` + PITR chaos test) |
| **`INV-PARTNER-REVOKE-1S`** | Инкремент `staff_epoch` при увольнении гасит доступ и транзитивные `authz_delegation` на 500 базах за `< 1 с` с `0` SQL к подам; Handover даёт `14` дней `GRACE_RW`. | `crates/aifina-partners` (`partner_500_orgs_revoke_latency`) |
| **`INV-PII-ZERO` & `INV-BILL-2`** | `0` ПДн в проводках/аудите, Акт РКН № 179 и блокировка при Legal Hold; конверт `.axlic` (`3-of-5`) гарантирует вечное чтение и экспорт при истечении. | `crates/aifina-ci` (`pii_ledger_leak_gate`) + `crates/aifina-licensing` (`axlic_3plane`) |
| **`INV-CONSOL-KOPECK`** | `0` мутаций в `RSBU`; точное копеечное схождение баланса `MGMT_ELIM` по всем 5 классам ВГО (`91.02.VGO_VAT` + `URP` в запасах и ОС) + паритет `tax_filing_unit` (`RU + AE`). | `configs/holding` (`vgo_5classes_kopeck_invariant`, `proptest`) |
