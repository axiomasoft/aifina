# Кластер решений 02: Мультиарендность, Доступ, PII Vault, Лицензирование, RuntimeAuthority и Консолидация Холдинга (ADR-009 .. ADR-016)

> **Статус документа:** `Finalized Architecture Decisions (Session 2)`
> **Охват развилок и коллизий:** `DF-05`, `DF-14`, `DF-18`, `C-05`, `C-16`, `C-21`, `Premortem К4`.
> **Связанные спецификации:** `plan/03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md`, `plan/DECISIONS.md`, `plan/specs/S01..S05`.

---

## ADR-009: Двухъярусная облачная топология Tiered PG 19 Pods + Dedicated DBs, Odyssey пулинг и 4-секундный Online ModeMigration

### Status
Accepted (2026-12-03) — закрывает `DF-05`, `C-05`.

### Context
В соседнем продукте `FlexCRM` используется чистая топология `DB-per-Account` (`tenant-postgres`, физическая БД `acc_<hex>` на каждый аккаунт). Для `AiFina 2.0` стопроцентный `DB-per-Account` создаёт неприемлемые издержки на массовом рынке РФ: `20 000` микро-ИП или бухгалтерская фирма с `300–500` нулевыми и малыми базами порождают десятки тысяч целей для DDL-миграций и распыляют буферный кэш СУБД. В обратную сторону, размещение всех клиентов в одной монолитной Shared-БД с `org_id` создаёт огромный радиус поражения при авариях, шум соседей при загрузке отчётов селлеров и лишает крупные холдинги индивидуального PITR. Кроме того, выросшая организация должна переезжать между ярусами и между контурами (`Cloud <-> On-Prem <-> Standalone SQLite`) без потери идентификаторов ULID, истории `TemporalRepository` и цепочек аудита.

### Decision
1. **Двухъярусная архитектура `Tiered PostgreSQL 19.0` с изолированным Control Plane (`aifina_cp`):**
   - **Control Plane (`aifina_cp` на PG 19.0):** нешардированный кластер управления маршрутизацией (`cp_pod_catalog`, `cp_org_placement_registry`), партнёрскими кабинетами (`cp_partner_*`) и анкерами записи (`cp_runtime_authority_ledger`). Соблюдается строгая граница `first_party_sibling`: `0` кросс-базовых SQL-запросов в кластер `FlexCRM`.
   - **Ярус 1 — Shared PG 19 Pods (`aifina_pod_0001..N`):** плотные мультиарендные поды под управлением `ENABLE + FORCE ROW LEVEL SECURITY` для тарифов `Start`, `Standard` и базовых пулов бухфирм. Проектная ёмкость HA-пары (16 vCPU / 64 GB RAM): **`2 500–4 000` активных `org_id`** или потолок **`150 000 000` строк `fin_journal_line`**. Действует правило **Partner Affinity**: все Shared-клиенты одной бухфирмы (`L0`) колоцируются в `1–2` целевых пода по `affinity_bucket` для 100% прогрева справочников и планов запросов.
   - **Ярус 2 — Dedicated PG 19 DBs (`aifina_acc_<hex>`):** физически изолированные базы данных для тарифов `Pro`, `Holding` и `Enterprise` (индивидуальный per-tenant PITR). Действует правило **Holding Affinity**: все организации `core_organization` одного периметра холдинга (`L1`) и их виртуальная `Elimination_Entity` размещаются в единой БД `aifina_acc_<holding_hex>` под `FORCE RLS` для локальной консолидации за миллисекунды.
   - **Триггеры автоэвакуации вверх (`Shared Pod -> Dedicated DB`):** достижение `>= 5 000 000` строк `fin_journal_line`, объёма `>= 15 ГБ` на одну `org_id`, устойчивого потока записи `> 30 TPS` на интервале 15 минут либо коммерческий апгрейд тарифа.
2. **Эксплуатация нативных механизмов PostgreSQL 19.0 и транзакционный пулинг `Yandex Odyssey 1.3+`:**
   - во всех Docker/Kubernetes манифестах том монтируется строго в `/var/lib/postgresql` (`PGDATA=/var/lib/postgresql/19/docker`), аутентификация `scram-sha-256`, `default_toast_compression = lz4`, `jit = off`, `autovacuum_max_parallel_workers = 4`;
   - после выселения крупного тенанта с Shared Pod физическое освобождение страниц без блокировки чтения и записи соседей выполняется новой командой ядра PG 19 **`REPACK (CONCURRENTLY)`**; стабильность индексных планов между микро-ИП и крупным селлером страхуется через `pg_plan_advice` / `pg_stash_advice`, а чтение отчётов с реплик сразу после проводки — через `WAIT FOR LSN '<lsn>' WITH (MODE 'standby_replay', TIMEOUT '500ms', NO_THROW)`;
   - перед подами и кластерами выделенных БД работает многопоточный пулер **`Yandex Odyssey 1.3+`** в режиме `pool "transaction"` с параметром **`pool_reserve_prepared_statement yes`** (в малых On-Prem инсталляциях допускается `PgBouncer 1.26+` с `pool_mode = transaction` и `max_prepared_statements = 500`), прозрачно мультиплексирующий протокольные `Parse / Bind / Execute` драйвера `drift_postgres` поверх компактного пула серверных соединений (`pool_size = 48` для OLTP-роли `axioma_app` и `pool_size = 8` для пакетной роли `axioma_app_batch`).
3. **Бесшовная онлайн-эвакуация `OnlineOrgMover` (`Online ModeMigration`) с нулевыми гонками, окном заморозки записи `1.5–4.0 с` и `0` простоя чтения (`OPUS-Z7-01..07`):**
   - поверх `ModeMigration` (`axioma_data`, `'mode-migration/1'`, `mode_migration_run`) вводится единый замок размещения: `cp_org_placement_registry.placement_epoch` (с частичным уникальным индексом активной задачи миграции на `org_id`) + колонки `placement_epoch` и `write_fence_state IN ('ACTIVE', 'DRAINING_FREEZE', 'MOVED_READ_ONLY', 'ARCHIVED_READ_ONLY')` в `core_organization`, проверяемые единой функцией допуска `axioma.assert_write_admission(p_org_id)` (`0001_pg19_roles_gucs_and_paired_rls_helpers.sql`);
   - каждая пишущая транзакция в своём 1-RTT GUC-прологе захватывает разделяемый транзакционный замок `pg_advisory_xact_lock_shared(hashtextextended('org:' || org_id, 0))`, а `OnlineOrgMover` перед чтением отметки отсечения LSN (`pg_current_wal_insert_lsn()` / слота `pgoutput`) берёт эксклюзивный `pg_advisory_xact_lock` и выставляет `write_fence_state = 'DRAINING_FREEZE'` (исключая «опоздавшие коммиты» за точкой отсечения — `OPUS-Z7-01`); внешние эффекты `DurableJobStorage` переводятся в `DISPATCHING` отдельным коммитом до сетевого вызова и дренируются до cutover (`OPUS-Z7-04`), а входящие вебхуки Банка/ЭДО буферизуются в `cp_inbound_spool` (`<= 200 мс` ACK) с дедупликацией в `sync_inbox` (`OPUS-Z7-07`);
   - потабличная целостность отслеживается инкрементальным XOR-коммутативным хешем `H = XOR sha256(pk || row_jcs)` в ходе CDC-догона (`O(1)` проверка 32-байтового дайджеста и сдвиг `SEQUENCE` через `setval(max+1)` внутри окна заморозки вместо seq-scan 5M+ строк — `OPUS-Z7-02`, с полной пост-верификацией `SUM(Dr) == SUM(Cr)` на фоне);
   - единственной точкой линеаризации является CAS `UPDATE cp_org_placement_registry SET pod_id = :dst, placement_epoch = N + 1 WHERE org_id = :org AND placement_epoch = N` (изменяется строго через `SECURITY DEFINER` с триггером монотонности эпох — `OPUS-Z7-09`): откат по локальному таймеру запрещён без повторного чтения `aifina_cp` с подтверждением `placement_epoch == N`, а после успешного CAS источник навсегда запечатывается в `MOVED_READ_ONLY` (`OPUS-Z7-03`).

```mermaid
flowchart TB
    subgraph Edge["Шлюз aifina-server (Relic ^2.0.1)"]
        Rtr["PlacementRouter (L1 кэш placement_epoch) + PerOrgTokenBucket"]
    end

    subgraph CP["Control Plane PG 19 (aifina_cp)"]
        Reg["cp_org_placement_registry (placement_epoch)"]
        Radar["cp_partner_client_radar (SLA p95 до 80 мс)"]
        AuthLedger["cp_runtime_authority_ledger (writer_epoch)"]
    end

    subgraph Shared["Ярус 1: Shared PG 19 Pods (2500-4000 орг. / 150M строк)"]
        OdyS["Yandex Odyssey 1.3+ (transaction + reserve_prepared_statement)"]
        Pod1["aifina_pod_0001 (Partner Affinity + FORCE RLS + REPACK CONCURRENTLY)"]
    end

    subgraph Ded["Ярус 2: Dedicated PG 19 DBs (Pro / Holding / Enterprise)"]
        OdyD["Yandex Odyssey 1.3+ (Dedicated Pool)"]
        Acc1["aifina_acc_{hex} (Holding Affinity + MGMT_ELIM + FORCE RLS)"]
    end

    Rtr -->|"Маршрутизация и инвалидация по SQLSTATE 55000"| Reg
    Rtr --> OdyS --> Pod1
    Rtr --> OdyD --> Acc1
    Pod1 -.->|"Outbox org.radar.signal.v1"| Radar
    Acc1 -.->|"Outbox org.radar.signal.v1"| Radar
    Rtr --> AuthLedger
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6): в `packages/axioma_data/lib/src/etl/mode_migration.dart` уже реализованы `ModeMigration`, `ModeMigrationSchemaModule` (`mode_migration_run`), `MigrationSnapshot` (проверка `count` и `sha256` каждой таблицы) и `MigrationReceipt`.
- Рабочие инстансы `aifina-server` открывают пул строго с `enableMigrations: false`; DDL-миграции исполняются отдельным координатором в прямой порт PG `5432` в обход транзакционного пулера.

### Rejected Alternatives
- **100% DB-per-Account для всех микро-ИП:** отвергнуто из-за операционного взрыва миграций и соединений на десятках тысяч малых баз.
- **Проприетарные/кастомные форки Postgres (`Nile`, serverless `Neon` без On-Prem паритета):** отвергнуты — нарушают требование работы на чистом стандартном `PostgreSQL 19.0` в закрытых контурах российских заказчиков.

### Affected Modules & Phases
- `erp-sdk/packages/axioma_data` (`UP-03`), `apps/aifina-server` (`PlacementRouter`, оркестратор онлайн-эвакуации), инфраструктурные манифесты `PostgreSQL 19.0` + `Yandex Odyssey 1.3+`.
- Фазы: `Phase 00` (`UP-03`), `Phase 01` (Docker/Cloud шасси PG 19 + Odyssey), `Phase 02` (`aifina_cp` и онлайн-эвакуация).

---

## ADR-010: Парная генерация политик RESTRICTIVE + PERMISSIVE PostgreSQL 19 FORCE RLS, 8-GUC пролог и налоговая гигиена ст. 86 НК РФ

### Status
Accepted (2026-12-03) — закрывает `Premortem К4`, защиту от кросс-тенантных утечек и риски ст. 86 НК РФ.

### Context
На Shared PG 19 Pods и мультиорганизационных базах холдингов малейшая ошибка в настройке PostgreSQL Row-Level Security или утечка сессионной переменной через транзакционный пул ведёт к катастрофическому смешению финансовых данных разных компаний. В `Premortem К4` (`plan/artifacts/03-erp-impl-and-finance-boundary-audit.md`) также вскрыт риск обхода прав через аналитические запросы `SemanticQuery`, если RLS или компилятор предикатов расходятся с PDP. Дополнительно в РФ при налоговых проверках по **ст. 86 НК РФ** инспекции запрашивают у банков и операторов ЭДО технические логи подключений (IP-адреса, отпечатки устройств, пакетные подписи), из-за чего неправильная облачная архитектура способна сгенерировать ложные технические признаки искусственного дробления бизнеса для легальных самостоятельных компаний.

### Decision
1. **Двухролевая модель `FORCE RLS` (`axioma_app` + роль-гарант инвариантов `axioma_ledger_guard`) и процедура `axioma.install_paired_force_rls` (`OPUS-Z1-02/03, Z1-14/15`):**
   - рукописный `CREATE POLICY` в прикладных модулях запрещён статическим гейтом; политики компилируются `rls_compiler.dart` / `renderRls` и устанавливаются атомарной процедурой `axioma.install_paired_force_rls(..., p_allow_in_sandbox)` (`0001_pg19_roles_gucs_and_paired_rls_helpers.sql`) с обязательным `ENABLE + FORCE ROW LEVEL SECURITY` на всех тенантных таблицах (`core_organization`, `fin_*`, `tax_*`, `grp_*`, `pii_vault_*`, `sys_doc_sequence`);
   - **роль видимости `axioma_app` (`NOLOGIN NOSUPERUSER NOBYPASSRLS`, наследуется `aifina_runtime` и `aifina_worker`):** получает неразрывную пару `axg_tenant AS RESTRICTIVE FOR ALL` (`org_id = (SELECT axioma.current_org_id())`) и `axg_scope_{select,insert,update,delete} AS PERMISSIVE`, где предикат подразделений компилируется строго через однократный `InitPlan`-массив `(direction_id IS NULL OR (SELECT axioma.scope_all_directions()) OR direction_id = ANY ((SELECT axioma.visible_direction_ids())::TEXT[]))` (`OPUS-Z1-15`), предикат чувствительности `v_sens_predicate = (NOT is_sensitive OR (SELECT axioma.can_read_sensitive()))` накладывается **симметрично на `SELECT`, `INSERT` и `UPDATE`** (запрещая вставку скрытых ног в проводку — `OPUS-Z1-02`), а параметр `p_allow_in_sandbox` (`NOT (SELECT axioma.is_sandbox())`) блокирует запись песочных сессий в боевые таблицы (`OPUS-Z1-14`);
   - **роль-гарант учётных инвариантов `axioma_ledger_guard` (`NOLOGIN NOSUPERUSER NOBYPASSRLS`):** владеет всеми `SECURITY DEFINER` инвариантными триггерами (`I1a/I1b` баланс проводки, `I3` потолок сторно `fin_storno_ceiling`, `fin_period_lock` / `tax_period_lock`, дельты `fin_open_item` и защита `pii_vault_*`) под собственной парой политик **`axg_guard_tenant AS RESTRICTIVE FOR ALL`** + **`axg_guard_scope AS PERMISSIVE FOR ALL`** (`org_id = (SELECT axioma.current_org_id())`). Это гарантирует, что инварианты видят 100% строк и блокировок `FOR SHARE` внутри активной `org_id` независимо от `direction_id` и `is_sensitive`, сохраняя физическую невозможность межтенантного чтения (`NOBYPASSRLS`, Системная идея #1);
   - соблюдается строгий инвариант **`RLS-allow >= PDP-allow`** в связке с обязательной компиляцией предикатов доступа внутрь `SemanticQuery` (`Premortem К4`) и блокирующим CI-гейтом `rls_tools.dart` (`catalog_diff.dart` + мутационная матрица `M01..M14`: `0` политик без префикса `axg_%`).
2. **Апгрейд драйвера `postgres: ^3.5.19+` и атомарный 1-RTT пролог из 8 локальных GUC + разделяемый замок `org:`:**
   - в `erp-sdk/packages/axioma_data`, `axioma_authz` и `tools/perf` версия пакета `postgres` поднимается с `^3.5.12` до **`^3.5.19` (или `^3.6.0`)**;
   - любая работа с БД исполняется строго внутри `Pool.runTx`, где первым прологом выставляются `SET LOCAL statement_timeout = '15000ms'`, **8 транзакционно-локальных переменных `axioma.*`** (`is_local = true`, читаемых `STABLE PARALLEL SAFE` функциями через скалярный подзапрос `(SELECT axioma.current_*())` для оценки в `InitPlan`) и — для пишущих транзакций — разделяемый замок онлайн-миграции:
     `SELECT set_config('axioma.tenant_id', $1, true), set_config('axioma.org_id', $2, true), set_config('axioma.actor_id', $3, true), set_config('axioma.active_persona', $4, true), set_config('axioma.visible_direction_ids', $5, true), set_config('axioma.read_sensitive', $6, true), set_config('axioma.sandbox', $7, true), set_config('axioma.placement_epoch', $8, true), CASE WHEN $9::boolean THEN pg_advisory_xact_lock_shared(hashtextextended('org:' || $2, 0)) END;`
   - статический анализатор `bin/pooler_tx_lint.dart` блокирует в коде сессионный `SET`, `PREPARE / EXECUTE`, временные таблицы без `ON COMMIT DROP` (все `TEMP`-таблицы обязаны нести `org_id` первым полем индекса против деградации `Merge Join`), `LISTEN/NOTIFY` на транзакционном пуле и не-транзакционный `pg_advisory_lock()`.
3. **Защита от «шумного соседа» (`Noisy Neighbor Shield`):** для роли `axioma_app` фиксируются `transaction_timeout = '15s'`, `statement_timeout = '5s'`, `idle_in_transaction_session_timeout = '10s'`, `lock_timeout = '2s'` и `temp_file_limit = '256MB'`, а в `aifina-server` лимитер `PerOrgTokenBucket` ограничивает одну организацию на Shared Pod максимум `4` параллельными OLTP-транзакциями (тяжёлые импорты идут батчами по `500` строк через отдельный пул `axioma_app_batch`).
4. **Архитектурная налоговая гигиена РФ (ст. 86 НК РФ):**
   - прямые сессии с клиент-банками и отправка отчётности самостоятельных юрлиц никогда не маршрутизируются через единый обезличенный облачный NAT-IP без правового титула: подписание УКЭП и выход во внешний шлюз идут либо напрямую с устройства клиента (`Client-Direct Egress`), либо через выделенный per-org туннель, а отправка с единого шлюза бухфирмы (`L0`) технически разрешена только при наличии зарегистрированной в `cp_partner_engagement.mchd_registry_guid` машиночитаемой доверенности (**МЧД 003**) уполномоченной бухгалтерии;
   - нумерация документов изолирована по организациям в `sys_doc_sequence(org_id, doc_type, fiscal_year)`;
   - встроенное правило `sod.tax_hygiene.no_batch_cross_inn_sign` физически запрещает пакетное подписание платёжных поручений сразу по нескольким разным ИНН одной кнопкой, а `AI Tax Hygiene Advisor` предупреждает владельца при обнаружении пересечений IP/устройств штатных казначеев или неоформленного совместительства персонала по blind-индексам СНИЛС.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, строки 294, 484, 2705–2733):
  - в живом снапшоте `erp-sdk` политика компилируется буквально как `CREATE POLICY axg_tenant ON "public"."doc_document" AS RESTRICTIVE FOR ALL TO "axioma_app"` в паре с 4 политиками `axg_scope_select`, `axg_scope_insert`, `axg_scope_update`, `axg_scope_delete AS PERMISSIVE`;
  - в `axioma_authz/pubspec.yaml` и `axioma_data/pubspec.yaml` сейчас зафиксирован `postgres: ^3.5.12` (подлежит обязательному обновлению в `UP-03`).

### Rejected Alternatives
- **Использование только `PERMISSIVE` политик с условием `org_id = ... AND (...)`:** отвергнуто — любая новая `PERMISSIVE` политика, добавленная расширением без предиката `org_id`, открывает доступ к чужим тенантам по правилу `OR`.
- **Фильтрация только в Dart-коде без `FORCE RLS` на уровне PostgreSQL:** отвергнута как нарушение закона Defense-in-Depth.

### Affected Modules & Phases
- `erp-sdk/packages/axioma_authz`, `erp-sdk/packages/axioma_data` (`UP-03`), `apps/aifina-server`, `modules/bank-treasury`, `modules/sales-purchases-edo`.
- Фазы: `Phase 00` (`P0.2`), `Phase 01` (`pooler_tx_lint.dart`), `Phase 02` (8-GUC пролог, `rls_mutation_suite.dart` и `PerOrgTokenBucket`), `Phase 05` / `Phase 06` (налоговая гигиена ст. 86 НК РФ).

---

## ADR-011: 4-уровневая тенантность (L0..L3), конвейер B2B2C Мультибухгалтерии на 500 клиентов, <1с отзыв и DTCG oklch White-Label

### Status
Accepted (2026-12-03) — закрывает архитектуру канала B2B2C бухаутсорсинга (`partner-whitelabel`), кросс-базового радара и суверенитета клиента над базой.

### Context
Более `30 000` российских бухгалтерских фирм и банковских сервисов бухобслуживания ведут по `50–500` клиентских юрлиц и ИП одновременно. В классической 1С аутсорсер вынужден вручную переключаться между сотнями баз, а при увольнении бухгалтера — обходить сотни баз для отзыва доступа. В западных аналогах (например, Xero Partner) вскрыт обратный критический порок: бухфирма-плательщик (`subscriber`) способна удерживать базу клиента в заложниках при конфликтном расставании. Одновременно партнёрам необходим White-Label (свой домен и фирменные цвета), который не должен сломать читаемость бухгалтерских экранов и семантику красного сторно.

### Decision
1. **4-уровневая иерархия владения и тенантности (`L0 .. L3`) поверх единого `identity_id` (`H1`):**
   - **`L0` Partner Firm (`cp_partner_firm`):** опциональный тенант обслуживающей бухфирмы (пул штатных сотрудников `cp_partner_staff`, оптовый пул лицензий `Tariffler`, White-Label домен и радар клиентов);
   - **`L1` Client Account / Holding (`cp_client_account`):** граница коммерческого владения и консолидированного управленческого учёта с неотчуждаемым `owner_identity_id` собственника бизнеса; связывается с `L0` контрактом `cp_partner_engagement` (`workspace_mode`: `COLLABORATIVE`, `DIRECTOR_READONLY`, `OUTSOURCER_ONLY`);
   - **`L2` Legal Entity (`core_organization`):** строгая единица РСБУ, налогового учёта, Книг НДС, КУДиР, ЕНС и УКЭП (`1 core_organization == 1 ИНН / юрисдикция`);
   - **`L3` Subdivision / KPP / ЦФО (`ref_direction` + обособленные КПП):** аналитика P&L, обособленные подразделения для НДФЛ и ограничение строковой видимости линейных руководителей.
2. **Конвейер из 4 участков бухфирмы (`cp_partner_pool_assignment`) и каскадный отзыв за `< 1 с` (`INV-PARTNER-REVOKE-1S`):**
   - учётные записи сотрудников аутсорсера не копируются в `authz_user_role` каждой из 500 баз, а назначаются на пулы клиентов по 4 конвейерным ролям: `PRIMARY_OPERATOR` (банк/ЭДО без доступа к ЗП и закрытию), `PAYROLL_SPECIALIST` (ЗУП и аудируемое чтение `pii_vault_*` без коммерческого P&L), `TAX_REVIEWER` (проверка AI Pre-Close, ЕНС 25/28 и требования ФНС без создания платёжек) и `LEAD_ACCOUNTANT` (сквозной контроль пула и замок периода);
   - при увольнении сотрудника в `L0` транзакция Control Plane ставит `status = 'TERMINATED'`, инкрементирует `cp_partner_firm.staff_epoch` и рассылает сигнал инвалидации `PartnerStaffEpochCache` на все узлы `aifina-server` (потолок свежести `500 мс`), принудительно закрывая его WebSocket/SSE-сессии;
   - все временные делегирования `authz_delegation` (`max_depth = 1`, запрет ре-делегирования — `OPUS-Z5-20`), ранее выданные этим сотрудником младшим бухгалтерам внутри 500 клиентских баз, мгновенно гаснут за `< 1 с` с **нулём SQL-запросов к клиентским БД**, так как `axioma_authz` при каждом `can()` проверяет актуальный `(status, pool_epoch)` делеганта в `PartnerStaffEpochCache`; транзакции в полёте и двухключевые `authz_approval` повторно верифицируют `first_approver_staff_epoch` на финальном шаге (`REVOKED_BY_STAFF_EPOCH`, `OPUS-Z7-08`), а все таблицы эпох в `aifina_cp` закрыты от прямого `UPDATE` ролью рантайма (`SECURITY DEFINER` + триггер монотонности — `OPUS-Z7-09`).
3. **Межбазовая read-проекция «Радар 500 клиентов» (`cp_partner_client_radar`, целевой SLA `p95 < 80 мс`):**
   - клиентские поды и выделенные БД при фиксации изменений публикуют в транзакционный outbox компактный коалесцированный сигнал `org.radar.signal.v1` (`~900 байт`, не чаще 1 раза в 5 с на `org_id` с проверкой монотонности `source_hlc`);
   - таблица `cp_partner_client_radar` в `aifina_cp` (`500` строк занимают `~210 КБ` в буферном кэше PG 19 под покрывающим индексом `(partner_id, is_archived, urgency_score DESC, org_id)`) мгновенно отдаёт сводную матрицу: отставание выписок и сальдо ЕНС, непроведённые ЭДО/OCR, конвейер ЗП и уведомления НДФЛ (к 25 и 3/5 числу), матрицу отчётности 25/28, счётчики рабочих дней по Требованиям ФНС/СФР (6 раб. дней по п. 3 ст. 80 НК РФ), приближение к порогу освобождения от НДС на УСН **20 млн руб.** (`usn_20m_threshold_bp`: 75% жёлтый / 90% красный), светофор `preclose_light` и счётчик хозяйственных операций `mtd_uho_count` для биллинга услуг бухфирмы.
4. **Оптово-гибридный биллинг и односторонний протокол `Client Handover / Unlink` (`INV-PARTNER-HANDOVER`):**
   - бухфирма спонсирует базовые слоты `slot = 'plan'` и `slot = 'app:accounting'` из своего оптового пула (`funding_mode = 'direct'`), тогда как клиент `L1` может параллельно оплачивать со своей карты модули `conf:trade_warehouse` или `addon:ai` (`funding_mode = 'self_pay'`);
   - владелец бизнеса `L1` (`owner_identity_id` или действующий ЕИО с проверкой по ЕГРЮЛ) имеет безусловное право разорвать связь с бухфирмой **в 1 клик в одностороннем порядке** (`OPUS-Z5-22`): `cp_partner_engagement` переходит в `TERMINATED` (`engagement_epoch + 1`), доступ аутсорсера, выданные им гранты автопилота **`agt_autonomy_grants`** (`issuer_engagement_id`) и незавершённые токены подтверждения с прежней `engagement_epoch` мгновенно отзываются, создаётся блокирующая задача отзыва доверенности в ЦПРР **`MCHD_REVOKE_PENDING`**, спонсорский слот возвращается в пул партнёра, а для организации клиента автоматически открывается переходный период **`14 календарных дней GRACE_RW`** (`self_pay`) со 100% сохранением истории проводок и `sys_audit_record`.
5. **Безопасный движок White-Label на спецификации `DTCG 2025.10` в пространстве `oklch`:**
   - переопределения бренда партнёра валидируются компилятором `BrandTokenResolver` в перцептивном пространстве `oklch([L, C, H])` с проверкой контрастности **WCAG AA** (`>= 4.5:1` текст, `>= 3.0:1` UI) для светлой и тёмной тем и запретом брендовых акцентов в секторе красного сторно (`Chroma > 0.12` при `Hue 15..42 град.`);
   - в файле `.resolver.json` порядок `resolutionOrder` жёстко зафиксирован как `[axioma_foundation, theme, partner_brand, axioma_protected_invariants]` — защищённый слой применяется **последним**, гарантируя невозможность перекрасить `color.accounting.storno` и `color.semantic.danger`;
   - в управленческие PDF-отчёты `Typst` бренд-токены передаются через `sys.inputs.brand`, тогда как государственные бланки КНД ФНС/СФР и УПД всегда рендерятся строго без брендирования.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6.1): таблица `core_organization` (`core_schema.dart`), таблица `ref_direction` (`ref_schema.dart`), таблица `authz_delegation` (`authz_schema.dart`, колонки `from_user_id`, `to_user_id`, `expires_at`, `revoked_at`), генерация токенов `axioma_ui/lib/theme/generated/ax_tokens.dart` и слоты `Tariffler` (`trf_*`).

### Rejected Alternatives
- **Федеративный fan-out опрос 500 клиентских БД при открытии экрана мультибухгалтерии:** отвергнут из-за задержек в секунды и каскадного отказа при недоступности одного пода.
- **Двусторонний акцепт передачи подписки по модели Xero (14 дней ожидания согласия бухфирмы):** отвергнут как создающий риск захвата базы бизнеса недобросовестным подрядчиком.

### Affected Modules & Phases
- `modules/partner-whitelabel`, `erp-sdk/packages/axioma_ui`, `apps/aifina-server` (`PartnerStaffEpochCache`, инжестер `cp_partner_client_radar`).
- Фазы: `Phase 02` (`L0..L3`, `cp_partner_*`, Handover, DTCG White-Label), `Phase 07` (экран Радара 500 клиентов).

---

## ADR-012: Переключение Активной Персоны сессии (|active_persona| = 1), динамическое SoD и защита чувствительных полей

### Status
Accepted (2026-12-03) — закрывает модель ролевой композиции интерфейса, разделения полномочий (`SoD`) и скрытия ФОТ/чувствительных статей.

### Context
В реальном российском МСБ и среднем бизнесе один и тот же человек нередко совмещает несколько ролей (например, собственник с полными правами заглядывает в первичку, или финдиректор имеет права главбуха), однако сваливание всех пунктов меню, счетов дебета/кредита и кадровых ведомостей на один экран разрушает правило «понятности за 10 секунд» для владельца и перегружает интерфейс. Одновременно в компаниях от 10–20 человек критична защита тайны заработной платы руководства (`счёт 70` и чувствительные статьи расходов) от линейных бухгалтеров на банке/первичке и защита платежей принципом «четырёх глаз» (`SoD`), который, напротив, не должен блокировать работу одиночного ИП, где директор и бухгалтер — одно лицо.

### Decision
1. **Закон единственной Активной Персоны сессии (`|active_persona| = 1`):**
   - в каждый момент времени пользовательская сессия (`SessionImpl` в `axioma_core` и GUC `axioma.active_persona` в транзакции БД) имеет ровно одну активную персону из подмножества персон, разрешённых назначенными пользователю ролями;
   - мгновенный переключатель в зоне `TOP-BAR` перестраивает навигацию и экраны без перезагрузки по формуле `visibility = eligibility & PDP-allow & active_persona & AXF-budget`, одновременно переключая плотность дизайн-токенов DTCG 2025.10 (`density: comfortable` с высотой строки `44px` и 5 разделами `NAV-RAIL` для владельца <-> `density: compact` `28px`, 7 разделов `NAV-RAIL` и 100% клавиатурная навигация `AxShortcutRouter` для главбуха).
2. **Восемь канонических персон платформы (поверх `builtin_roles.dart`):**
   1. `owner` (`builtin.owner` — Собственник / СЕО): 10-секундный кокпит свободных денег, резерва ЕНП, прибыли `MGMT`, прогноза кассовых разрывов 30/90 дн. и акцепта реестра платежей; бухгалтерские проводки Дт/Кт скрыты из интерфейса.
   2. `cfo` (Финдиректор / Казначей): бюджеты ЦФО, платёжный календарь, консолидация группы компаний (`MGMT` + `MGMT_ELIM`), право `Soft Close` override с обязательным `Obligation(reasonRequired)`.
   3. `chief_accountant` (`builtin.chief_accountant` — Главный бухгалтер): полный доступ к `RSBU` и налоговым регистрам, закрытие периода `Hard Close`, подписание отчётности ФНС УКЭП, контроль конвейера бухгалтеров.
   4. `primary_accountant` (`builtin.accountant` — Бухгалтер на первичке / Банке / Кассе): разбор выписок, входящего ЭДО/OCR, выставление счетов/УПД и проведение в пределах ABAC-лимита суммы (незаданный лимит = `deny`, явный сентинел `unlimited` для снятия потолка) **со строгим скрытием чувствительных статей и персонального ФОТ**.
   5. `hr_payroll` (Расчётчик зарплаты / Кадровик): доступ к модулю `conf-payroll-hr` и расшифровке карточек сотрудников `pii_vault_*` с принудительной записью каждого чтения в `authz_read_audit` (`Obligation(auditRead)`), но без доступа к коммерческой выручке и управленческому P&L.
   6. `department_manager` (`builtin.employee` + скоуп `direction_scope` — Руководитель ЦФО / точки): чтение исполнения бюджета строго своего `direction_id`, создание собственных заявок на оплату и авансовых отчётов (`created_by == subject.id`).
   7. `external_auditor` (`builtin.auditor` — Внешний аудитор / Налоговый консультант): временный делегированный read-only доступ (`expires_at NOT NULL`, максимум 90 дней по дефолту), чтение ОСВ, первички и `sys_audit_record` под `auditRead`, физический запрет любых мутаций.
   8. `org_admin` (`builtin.org_admin`, а в On-Prem/Standalone дополнительно `builtin.instance_admin` — Администратор прав и интеграций): управление ролями `authz_role`, плагинами `ext_plugin_org` и настройками организации **строго без права `fin.entry.post`** (базовый принцип SoD: администратор доступа не проводит деньги).
3. **Статическое SoD по объединению ролей и динамическое SoD по реальному человеку `principal_id` (`OPUS-Z5-19..20`):**
   - статический `SoD` проверяется при выдаче роли (`authz.role.grant`) над **объединением способностей всех назначенных пользователю ролей** `U abilities(user)` (блокируя обход через разнесение конфликтующих прав `org.party.bank_account.upsert` и `treasury.payment_request.approve` в две разные роли с переключением персоны);
   - динамический `SoD` и двухключевое согласование `authz_approval` (`dualControl`) вычисляются строго по реальному физическому инициатору **`principal_id = coalesce(on_behalf_of, initiator_user_id, actor_id)`** (исключая «отмывание» подписи через ИИ-агента или фоновое задание `run_as`, которое перепроверяет актуальные права инициатора на каждом шаге), а анти-BEC правило **`SOD-01`** требует второго аппрувера на **первый успешный платёж на новый расчётный счёт IBAN** независимо от прошедших часов;
   - настройка `sod_enforcement` имеет два честных режима: `strict` (дефолт для многопользовательских компаний и холдингов в Cloud — жёсткий `block`, кроме `builtin.owner` -> `warn`) и `advisory` (дефолт для Standalone и микро-бизнеса с 1 человеком — предупреждающий баннер с записью в `sys_audit_record`).
4. **Неотключаемая статистическая и строковая защита чувствительных статей (`is_sensitive`, `k >= 3` + `<= 50%`, `OPUS-Z5-21`):**
   - все ноги одной проводки обязаны иметь единый признак `is_sensitive_entry` (`ERR_SENSITIVE_ASYMMETRY` в `0002.sql`), строки банковской выписки `imp_row` при сопоставлении с чувствительной зарплатной ведомостью наследуют `is_sensitive`, а компилятор `MandatorySecurityRewriter` принудительно применяется в том числе внутри What-If песочницы `OverlaySandbox`;
   - агрегированная сводная строка ФОТ отдаётся ролям без `can_read_sensitive` только при одновременном выполнении **порога `k >= 3` сотрудников** и **правила отсутствия доминирования (`<= 50%` вклада любого одного лица)** с «липкой» маршрутизацией счёта затрат до конца финансового года (исключая разностные атаки вычитания).

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6.1): в `axioma_authz` уже существуют таблицы `authz_role` (`cloned_from_role_id`), `authz_ability` (`sensitivity`, `risk_class`, `ai_forbidden`), `authz_sod_rule` (`severity`, `scope`), `authz_read_audit`, `authz_approval` (`first_approver_id`, `required_count`) и `authz_rules_version` (транзакционная инвалидация снапшотов без TTL); в `ref_schema.dart` таблица `ref_article` уже содержит колонку `is_sensitive: boolean`, а `core_membership` — колонку `direction_scope: text`.

### Rejected Alternatives
- **Иерархическое наследование ролей с отрицательными правами (`deny-overrides`):** отвергнуто в каноне `axioma_authz` (`ADR-048`), так как делает невозможным прозрачное объяснение `DecisionTrace` и предсказуемую компиляцию в PostgreSQL RLS.
- **Скрытие зарплатных статей только на уровне фронтенд-виджетов:** отвергнуто из-за утечки данных через экспорт отчётов, MCP-инструменты и запросы плагинов.

### Affected Modules & Phases
- `erp-sdk/packages/axioma_authz`, `erp-sdk/packages/axioma_ui`, `modules/core-org-parties`, `modules/analytics-budgeting`.
- Фазы: `Phase 02` (активная персона, SoD, `is_sensitive`), `Phase 07` (двуликий UX в `AXF v1`), `Phase 11` (`hr_payroll` контур ЗУП).

---

## ADR-013: Крипто-шреддинг персональных данных 152-ФЗ (PII Vault) без нарушения неизменяемости Главной книги

### Status
Accepted (2026-12-03) — закрывает `DF-14`, `C-16`.

### Context
Платформа работает в условиях прямого столкновения трёх групп норм законодательства РФ и архитектуры ядра:
1. ч. 4–5 ст. 21 **152-ФЗ «О персональных данных»** обязывает уничтожить персональные данные физического лица в течение 30 дней по достижении цели обработки или отзыве согласия (например, по отклонённым кандидатам или клиентам B2C), если их хранение более не требуется федеральным законом;
2. ст. 23, 283 **НК РФ** и ст. 29 **402-ФЗ** требуют хранить первичные учётные документы не менее **5 лет** (карточки страховых взносов — **6 лет** по Приказу Росархива № 236), а ст. 22.1 **125-ФЗ «Об архивном деле»** устанавливает срок хранения кадровых документов и лицевых счетов работников **50 лет** (75 лет до 2003 г.);
3. финансовое ядро `axioma_finance` и журнал `sys_audit_record` строго неизменяемы (`append-only` с запретом `UPDATE`/`DELETE` триггерами СУБД и хеш-цепочками): удаление строки проводки разрушит баланс `SUM(Dr) == SUM(Cr)` Главной книги.

### Decision
1. **Инвариант `INV-PII-ZERO-LEDGER` (ноль сырых ПДн в леджере, аудите и ИИ-логах):**
   - во всех таблицах проводок (`fin_journal_entry`, `fin_journal_line`), налоговых расчётов (`tax_calculation`, `tax_payer_state`), неизменяемого аудита (`sys_audit_record`) и диалогов ИИ ссылки на физических лиц (сотрудников, исполнителей ГПХ/самозанятых, клиентов B2C, контактных лиц и личные паспортные/адресные данные ИП) хранят исключительно непрозрачный суррогатный идентификатор **`subject_ulid`** (связанный с `party_party.id` для `kind = 'person'`);
   - синхронный санитайзер на входе `CommandBus` блокирует запись сырых паспортных серий, СНИЛС и ФИО физлиц в текстовые комментарии проводок (`description`).
2. **Шеститабличный контур `PII Vault` с конвертным по-субъектным шифрованием и защитой бэкапов (`0003_bitemporal_gist_open_items_and_pii_vault.sql`, `OPUS-Z7-07..13`):**
   - вводятся **6 защищённых `FORCE RLS` таблиц** Data Plane: `pii_vault_subject`, `pii_vault_retention_hold`, `pii_vault_key` (`CORE_STATUTORY_DEK` и `OPT_OPERATIONAL_DEK`), `pii_vault_cipher`, `pii_vault_blind_index` и WORM-таблица `pii_vault_destruction_act` (с совместимым представлением `pii_destruction_act`);
   - полезная нагрузка в `pii_vault_cipher` шифруется индивидуальным случайным 256-битным ключом **`DEK_subject`** алгоритмом **`XChaCha20-Poly1305`** (`nonce_24b`, `aad_context = org_id || ':' || subject_id || ':' || key_id || ':' || schema_v` без `kek_version`, чтобы ротация `KEK` сводилась к быстрому переобёртыванию `wrapped_dek_blob` без O(N) перешифровки шифротекстов — `OPUS-Z7-13`), а ключи корзин сроков хранения `KEK_org_ret_<YYYYQn>` хранятся в изолированном KMS / `retention-keyring` вне PITR-бэкапов БД и `.aifina-backup` (`OPUS-Z7-10`);
   - для точного B-Tree поиска по `INN_FL_12`, `SNILS_11`, `PHONE_E164`, `EMAIL_NORM` и `PASSPORT_HASH` используется `HMAC-SHA256(BIK_org, canonical_value)` в `pii_vault_blind_index`.
3. **Событийные бессрочные удержания (ст. 283 / ОС / ст. 89-93 НК РФ), монотонность и проверка полноты крипто-шреддинга (`OPUS-Z1-16, Z7-11/12`):**
   - наряду со срочными основаниями (`CANDIDATE_30D`, `PDN_CONSENT_3Y`, `FZ402_NK_5Y`, `PRI236_INS_6Y`, `FZ125_HR_50Y`, `FZ125_HR_75Y` от 1 января года после отчётного) таблица **`pii_vault_retention_hold`** поддерживает **открытые событийные удержания** (`effective_retain_until IS NULL` до закрытия события + `retain_years_after_release` лет после него): **`NK283_LOSS_CARRYFORWARD`** (перенос налогового убытка по п. 4 ст. 283 НК РФ + 5 лет после полного погашения), **`FIXED_ASSET_5Y_POST_EXIT`** (5 лет после выбытия ОС / НМА) и **`TAX_AUDIT_ART89_93_HOLD`** (выездная проверка / требование ФНС по ст. 89, 93 НК РФ);
   - триггер `fn_guard_pii_shredding_under_legal_hold` (`axioma_ledger_guard`) гарантирует **монотонный пол срока хранения** (`ERR_RETENTION_ROLLBACK_FORBIDDEN` при попытке уменьшить `effective_retain_until`), блокирует снятие флагов при открытом `pii_vault_retention_hold` под `SELECT ... FOR UPDATE` на субъекте и делает состояние ключа **`DESTROYED` терминальным** (`ERR_PII_DEK_TERMINAL_DESTROYED` с автозанулением `ciphertext_blob`/`nonce_24b`);
   - при досрочном отзыве согласия уничтожается только `OPT_OPERATIONAL_DEK`, а субъект переходит в **`RESTRICTED_LEGAL_HOLD`** (`CORE_STATUTORY_DEK` защищён до истечения всех законных оснований); переход субъекта в терминальный **`CRYPTO_SHREDDED`** проверяет полноту уничтожения (`ERR_SHREDDING_INCOMPLETE`): все ключи в `DESTROYED`, все шифротексты `NULL`, `0` строк в `pii_vault_blind_index` и записанный в WORM `pii_vault_destruction_act` **Акт по Приказу РКН № 179** (`ALL_SUBJECT_KEYS`, хранение `>= 3 лет`) при `0` изменений в Главной книге.

```mermaid
stateDiagram-v2
    [*] --> ACTIVE: "Создание subject + CORE_STATUTORY_DEK / OPT_OPERATIONAL_DEK (XChaCha20-Poly1305)"
    ACTIVE --> RESTRICTED_LEGAL_HOLD: "Отзыв согласия при открытом pii_vault_retention_hold (ст. 283 / ОС / 402-ФЗ / 125-ФЗ)"
    ACTIVE --> CRYPTO_SHREDDED: "Истечение 30 дн. кандидата или отзыв согласия при 0 законных удержаний"
    RESTRICTED_LEGAL_HOLD --> CRYPTO_SHREDDED: "Закрытие всех открытых холдов + истечение монотонного effective_retain_until"
    CRYPTO_SHREDDED --> [*]: "Все DEK DESTROYED + 0 blind_index + WORM Акт РКН № 179 (>= 3 лет)"
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§6.1): в `fin_journal_line` ссылка на контрагента хранится как `party_id: text` -> `party_party(id)`, в `sys_audit_record` — `actor_id: text`, `object_id: text`. В `party_party` для физических лиц (`kind = 'person'`) поле `name` заполняется обезличенным отображаемым кодом (например, `Физлицо #01J9...`), а реальные ФИО разрешаются на лету из `pii_vault_subject` только при наличии прав чтения.
- При переезде между контурами через `ModeMigration` ключи `KEK_org` и зашифрованные строки `pii_vault_*` переупаковываются в секцию `pii_vault_bundle` под мастер-ключ целевого контура.

### Rejected Alternatives
- **Анонимизация in-place через `UPDATE party_party / fin_journal_entry` без по-субъектного шифрования:** отвергнута — оставляет открытые ПДн во всех ранее снятых PITR-бэкапах и WAL-архивах, делая невозможным математически доказуемое уничтожение.
- **Шифрование всех физлиц одним общим ключом организации без `DEK_subject`:** отвергнуто — не позволяет уничтожить данные одного конкретного человека без потери остальных.

### Affected Modules & Phases
- `modules/core-org-parties` (`pii_vault_*`), `modules/conf-payroll-hr`, `erp-sdk/packages/axioma_data` (секция `pii_vault_bundle` в `ModeMigration`), CI-гейт `bin/pii_ledger_leak_gate.dart`.
- Фазы: `Phase 02` (ядро `PII Vault` и крипто-шреддинг), `Phase 06` (первичка с ИП/ГПХ), `Phase 11` (кадры 50/75 лет).

---

## ADR-014: Единый криптографический стандарт 3 плоскостей лицензирования AxiomaEntitlementEnvelope v1 (.axlic)

### Status
Accepted (2026-12-03) — закрывает `C-21`.

### Context
Ревизия ранней документации вскрыла три несовместимых формата лицензирования (`C-21`): `RS256 JWT` в черновике локального ИИ (`offline-llm-mcp.md`), локальный `OfflineLease` в `erp-sdk` и `EntitlementSnapshot` в облачном `Tariffler`. Одновременно бизнес-модель AiFina требует независимого управления тремя разными продуктовыми сущностями (сам экземпляр программы, подписка на обновления законодательства `.atcp` по аналогии с 1С:ИТС и тарифные квоты/конфигурации) при безусловном соблюдении этического закона владения данными `INV-BILL-2` (данные клиента никогда не берутся в заложники при окончании подписки или апгрейде железа сервера).

### Decision
1. **Единственный владелец выпуска `.axlic` (`AxlicIssuerService`) и монотонная ревизия `envelopeSeq`:**
   - **Разделение ролей коммерческого каталога и подписанта конверта:** сервис `Tariffler` (`packages/tariffler`) владеет коммерческим каталогом тарифов, ревизиями назначений `trf_assignment_revisions` и экспортером Плоскости C `SignedSnapshotExporter` (`entitlement.snapshot.v1` с монотонным `policy_epoch`), но **не подписывает `.axlic` напрямую**. **Единственным компилятором и криптографическим подписантом** полного 3-плоскостного конверта `AxiomaEntitlementEnvelope v1` (`.axlic`) является `apps/control-plane` (**`AxlicIssuerService`**, алгоритм **`PureEdDSA Ed25519`** над точным UTF-8 потоком **`Rfc8785Jcs(payload)`** по `ADR-003`, ротируемый `keyId` вида `axioma-lic-ed25519-YYYY-qN`, эталонный тестовый публичный ключ `F9Hg7VbhXvAxW3kvhHR79vCTn16ZQqgtNS7CN2biCnE=`; `RS256 JWT` полностью упраздняется).
   - **Детерминированная защита от переупорядочивания (`envelopeSeq >= 1`):** внутри подписанного `payload` фиксируется строго монотонный счётчик ревизии конверта **`envelopeSeq`** в разрезе `(accountId, planeAInstance.instanceId)`, проверяемый клиентом (`Cloud`, `On-Prem`, `Standalone`) независимо от системных часов `issuedAt` (включая сценарий доставки не по порядку `7 -> 8 -> 7`):
     - при `incoming.envelopeSeq < stored.envelopeSeq` (хранится на уровне аккаунта в `cp_account_entitlement`, исключая рассинхрон между организациями — `OPUS-Z7-16`) — детерминированный отказ применения устаревшего конверта (`StaleEnvelopeSeqRejected`);
     - при `incoming.envelopeSeq == stored.envelopeSeq` — идемпотентный `NOOP`, если `SHA-256(Rfc8785Jcs(payload))` совпадает с применённым, иначе безопасный карантин `ENVELOPE_CONFLICT_QUARANTINE` с сохранением последнего валидного состояния без ложного `TAMPER_FAIL_CLOSED`;
     - при `incoming.envelopeSeq > stored.envelopeSeq` — атомарное применение конверта и сдвиг `envelope_seq`.
2. **Три ортогональные плоскости внутри `payload` конверта и краш-безопасный биллинг `ControLLM`:**
   - **Плоскость A (`planeAInstance` — Лицензия экземпляра, `paidThroughPeriod` и привязка железа `K-of-N`):** задаёт контур, `instanceId` (`inst_<ULID>`), режим аренды (`expiresAt` или `perpetual`), горизонт завершения оплаченных периодов **`paidThroughPeriod` (`YYYY-MM`)**, `graceDays = 14`, `monotonicClockAnchorEpochSec` и вектор **`thresholdK = 3` из `totalN = 5`** солёных отпечатков `SHA-256` (`os_machine_id`, `smbios_uuid`, `cpu_topology`, `boot_volume_uuid`, `primary_nic_pcie`).
   - **Плоскость B (`planeBRegcontent` — Подписка на обновления законодательства `.atcp` и ТКС):** определяет TUF-каналы, `updatesUntil` и `tksSubmissionOrgsQuota`. Инвариант **`INV-REGC-9`** (`stalePackReadWriteAllowed: true`): установленные правила и формы работают бессрочно.
   - **Плоскость C (`planeCTariffler` — Тарифный план, `slotPaidThrough` и двухфазная квота `ControLLM`):** несёт `assignmentRevisionId`, `tarifflerPolicyEpoch >= 0`, `fundingMode`, `activeSlots`, карту горизонтов отключённых слотов **`slotPaidThrough` (`YYYY-MM`)**, квоты `quotas` (`maxActiveOrgs` под `SELECT ... FOR UPDATE` и приоритетом `quota_rank` — `OPUS-Z7-17`, `maxConcurrentSeats`, `maxStorageBytes`, `monthlyAiCreditsMinor`) и `airgapLocalAiEd25519Pub`. Списание AI-кредитов в `ControLLM` выполняется строго по краш-безопасному двухфазному протоколу **`RESERVE -> SETTLE | EXPIRE_RELEASE`** (предохраняя от потери кредитов при обрыве генерации и от перерасхода при параллельных запросах).
3. **Унифицированная 5-состоянийная машина жизненного цикла лицензии (`INV-BILL-2`, `OPUS-Z7-14..18`):**
   - единый канонический набор из 5 состояний (генерируемый из `axioma-entitlement-envelope.v1.schema.json`): **`VALID` -> `GRACE` (`14` дней полного RW) -> `LEGACY_STATUTORY_COMPLETION` -> `READ_ONLY_DETERMINISTIC`** и изолированный **`TAMPER_FAIL_CLOSED`**;
   - состояние **`LEGACY_STATUTORY_COMPLETION`** (по горизонтам `paidThroughPeriod` / `slotPaidThrough`) разрешает закрытие месяца `MonthCloseDAG` (чей admission-токен фиксируется один раз на старте `close_run` и не обрывается на полпути — `OPUS-Z7-15`), проведение УКД/сторно к документам оплаченных периодов, формирование деклараций и ответы на требования ФНС при блокировке ввода новых операционных первичных документов будущих периодов;
   - в `READ_ONLY_DETERMINISTIC` (включая истечение подписки, `< 3/5` признаков железа и `OVER_QUOTA`) пользователю **навсегда гарантированы 100% чтение, печать первички/ОСВ, ретроспективная консолидация и полный экспорт базы через `ModeMigration`**. `TAMPER_FAIL_CLOSED` наступает только при криптографически доказанной подделке подписи Ed25519.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6.1): `erp-sdk/packages/axioma_core` уже экспортирует `LicenseVerifier`, `Ed25519LicenseVerifier` (`src/licensing/license_verifier.dart`), `OfflineLease` (`src/licensing/offline_lease.dart`), `EntitlementState` и `EntitlementStateMachine` (`src/licensing/entitlement_state_machine.dart`), а `sys_schema.dart` в `axioma_data` содержит таблицу `lic_state` (`lease`, `verification_state`, `updated_at`) и `regc_channel_subscription` (`entitlement_until`). Конверт `AxiomaEntitlementEnvelope v1` ложится напрямую расширением поверх этих классов без ломки контракта ядра.

### Rejected Alternatives
- **Сохранение отдельных `RS256 JWT` для AI-пакета и проприетарных онлайн-пингов активации:** отвергнуто — создаёт лишний стек криптоалгоритмов и не работает на Air-Gap заводах.
- **Блокировка открытия базы или экспорта данных при неоплате подписки:** категорически отвергнута как нарушение базовой этики продукта (`INV-BILL-2`).

### Affected Modules & Phases
- `apps/control-plane` (`AxlicIssuerService`), `packages/tariffler` (`SignedSnapshotExporter`), `erp-sdk/packages/axioma_core` (`OfflineLease` / `Ed25519LicenseVerifier`), `packages/aifina_ports` (`EntitlementPort`), `modules/ecosystem-bridges` (`TarifflerCloudAdapter`).
- Фазы: `Phase 02` (конверт `.axlic`, `K-of-N` fingerprint и `EntitlementStateMachine`), `Phase 08` (квоты `ControLLM` и Air-Gap AI ключ).

---

## ADR-015: Внешний анкер RuntimeAuthority против PITR Split-Brain и клонирования файловых баз

### Status
Accepted (2026-12-03) — закрывает `DF-18`.

### Context
Финансовая система обладает необратимыми внешними побочными эффектами: отправка платёжных поручений по OpenAPI в банк, пробитие кассовых чеков 54-ФЗ в ОФД и отправка подписанных УПД в ЮЗЭДО (Диадок/СБИС). Если облачный под PostgreSQL 19 восстанавливается из PITR-бэкапа на 2 часа назад, виртуальная машина откатывается снапшотом гипервизора или бухгалтер копирует файл `.aifina` с флешки, внутренние таблицы СУБД (`sync_outbox`, `fiscal_job`, `cmd_receipt`) возвращаются в прошлое состояние `QUEUED`. Без внешнего по отношению к самой СУБД якоря воркеры при старте повторно отправят уже оплаченные банком платёжки и пробьют дублирующие фискальные чеки.

### Decision
Поверх существующего механизма `RuntimeAuthority` в `axioma_data` вводится обязательный внешний криптографический анкер эпохи записи и водяного знака внешних эффектов (**`INV-AUTH-FENCE-BEFORE-EFFECT`**):
1. **Сцепка внутреннего следа БД, неизменяемого `origin_lineage_id` на командах и внешнего анкера:**
   - внутри каждой БД ведётся таблица `sys_runtime_lineage` (`lineage_id UUID` — текущий активный писатель экземпляра, `db_writer_epoch BIGINT`, `last_external_effect_seq BIGINT`, `high_water_hlc`, `fenced_read_only`) наряду с существующей таблицей `sync_authority` (`RuntimeAuthoritySchemaModule`); при этом каждая внешняя команда в `sync_outbox` / `fiscal_job` / ТКС в момент постановки в очередь сохраняет **неизменяемый идентификатор породившей линии `origin_lineage_id`**, благодаря чему детерминированный ключ идемпотентности внешнего эффекта **`ExternalEffectIdempotencyKey = sha256('$originLineageId:$orgId:$cmdUlid')`** никогда не меняется при ротации активного `lineage_id` на новом компьютере после утраты старого ПК;
   - в **Cloud SaaS** авторитетный счётчик хранится вне подов Data Plane — в таблице `cp_runtime_authority_ledger` кластера `aifina_cp`, выдающей воркерам краткоживущий подписанный токен **`RuntimeAuthorityToken v1`** (`TTL = 180 с`, Ed25519 + `Rfc8785Jcs`). Любой оркестратор PITR-восстановления первым шагом атомарно инкрементирует `expected_writer_epoch + 1` в `aifina_cp`;
   - в **Local Server On-Prem** и **Standalone Desktop** внешний анкер хранится вне каталога СУБД одновременно в системном хранилище ключей ОС (`DPAPI` / `macOS Keychain` / `libsecret`) и в подписанном файле состояния `/var/lib/aifina-authority/seal.jcs` (или профиле ОС десктопа).
2. **Барьер старта и двухэтапное восстановление писателя после утраты ПК (`CLONED_INSTANCE_READ_ONLY -> FENCED_RECONCILIATION_MODE -> ACTIVE_WRITER`):**
   - при запуске ядра все фоновые воркеры внешних эффектов (Банк, 54-ФЗ, ЭДО, ТКС, `SyncStorage`) жёстко остановлены до прохождения проверки `RuntimeAuthority`;
   - если обнаружено отставание базы от внешнего анкера (`db_writer_epoch < expected_writer_epoch` или `last_external_effect_seq < high_water_effect_seq`), база мгновенно переводится в **`FENCED_RECONCILIATION_MODE`** (`fenced_read_only = TRUE`, карантин исходящих очередей): сервис сверки в режиме чтения опрашивает API банков, ОФД, ЭДО и ТКС по неизменяемому `ExternalEffectIdempotencyKey = sha256('$originLineageId:$orgId:$cmdUlid')`, помечает фактически исполненные операции статусом `SENT_EXTERNAL_RECONCILED`, формирует акт расхождений для главбуха/администратора и только после явного подтверждения выпускает новую эпоху `writer_epoch + 1`;
   - если комплект `.aifina-backup` развёрнут на новом компьютере после поломки/утраты старого ПК (или скопирован файл `.aifina`), в сейфе ОС которого отсутствует активный `lineage_id`, база открывается строго в безопасном режиме **`CLONED_INSTANCE_READ_ONLY`** (100% офлайн-чтение, проверка `SHA-256` вложений `cas/sha256/*` и воспроизведение отчётов доступны сразу, все воркеры отправки выключены). Передача роли единственного писателя выполняется **без слепого сброса неотправленной очереди** двухшаговой командой **`ClaimDisasterRecoveryWriterCommand`**:
     1. шаг `CLONED_INSTANCE_READ_ONLY -> FENCED_RECONCILIATION_MODE` отзывает egress-лизу старой («зомби») машины в `aifina_cp` / `Proxyma` (при случайном включении старого ПК любая его попытка внешнего обмена отвергается кодом **`409 WRITER_SUPERSEDED_BY_RECOVERY`**) и сверяет внешние квитанции Банка, ЭДО, ОФД и ТКС начиная с отсечки `external-receipts-ledger.jcs.json` по ключу `sha256('$originLineageId:$orgId:$cmdUlid')`;
     2. шаг `FENCED_RECONCILIATION_MODE -> ACTIVE_WRITER` маркирует подтверждённые провайдерами операции `SENT_EXTERNAL_RECONCILED`, синхронизирует сквозные нумераторы документов **`sys_doc_sequence := GREATEST(local_seq, max_external_number_seen, high_water_doc_number)`** по `(org_id, doc_type, fiscal_year)` на основе внешних квитанций ЭДО/Банка и анкера `external-receipts-ledger.jcs.json` (исключая повторную выдачу номеров УПД/платёжек по ПП № 1137 — `OPUS-Z7-06`; при PITR общего пода дополнительно сверяется история размещения `cp_org_placement_history` против повторной отправки задач эвакуированных организаций — `OPUS-Z7-05`), переводит неподтверждённые черновики в реестр ручного решения главбуха и запечатывает новый активный `lineage_id` с `writer_epoch + 1` в сейфе ОС нового ПК.

```mermaid
sequenceDiagram
    autonumber
    participant Boot as "Ядро aifina-server / Новый ПК DR"
    participant DB as "Восстановленная БД (origin_lineage_id, epoch=5)"
    participant Anchor as "Внешний анкер / Proxyma Lease (epoch=6)"
    participant Ext as "Шлюзы (Банк / Диадок / ОФД / ТКС)"

    Boot->>DB: "Открытие .aifina-backup без локального seal -> CLONED_INSTANCE_READ_ONLY"
    Boot->>Anchor: "ClaimDisasterRecoveryWriterCommand (отзыв лизы старого ПК -> 409 WRITER_SUPERSEDED_BY_RECOVERY)"
    Boot->>DB: "Переход в FENCED_RECONCILIATION_MODE + карантин очередей Outbox/Fiscal/TKS"
    Boot->>Ext: "Read-only сверка с отсечки бэкапа по sha256(originLineageId:orgId:cmdUlid)"
    Ext-->>Boot: "Фактические квитанции: 15 платёжек ИСПОЛНЕНО, 40 УПД ДОСТАВЛЕНО"
    Boot->>DB: "Маркировка SENT_EXTERNAL_RECONCILED + акт неисполненных команд для главбуха"
    Boot->>Anchor: "Подтверждение акта -> выпуск нового lineage_id и writer_epoch=7"
    Anchor-->>Boot: "Подписанный Ed25519 RuntimeAuthorityToken / локальный seal.jcs (epoch=7)"
    Boot->>DB: "Переход в ACTIVE_WRITER и штатный запуск воркеров"
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6.1): в `packages/axioma_data/lib/src/jobs/durable_jobs.dart` уже экспортируются классы `RuntimeAuthority`, `RuntimeAuthoritySchemaModule` (таблица `sync_authority`: `id, org_id, resource, node_id, token`) и `DurableJobStorage` (`fiscal_job`, `receipt_print_job`, `ai_pending_action`), а паттерн согласован с `FinancialAdmissionToken` из `packages/billium`.

### Rejected Alternatives
- **Хранение счётчика эпохи и статусов отправки исключительно внутри той же БД PostgreSQL/SQLite:** отвергнуто — при откате бэкапа счётчик откатывается вместе с очередью задач и физически не способен обнаружить PITR.

### Affected Modules & Phases
- `erp-sdk/packages/axioma_data` (`RuntimeAuthority`), `apps/aifina-server`, `apps/aifina-client`, `modules/bank-treasury`, `modules/sales-purchases-edo`.
- Фазы: `Phase 01` / `Phase 02` (внешний анкер в `aifina_cp` и OS Keychain), `Phase 05` / `Phase 06` (сверка карантина с банками и ЭДО), `Phase 12` (chaos-квалификация PITR).

---

## ADR-016: Виртуальная консолидация Холдинга и детерминированная элиминация 5 классов ВГО (conf-holding-vgo)

### Status
Accepted (2026-12-03) — закрывает архитектуру консолидации группы компаний, асимметричного НДС РФ 2026 и НПЗ.

### Context
Типичный средний бизнес и e-commerce селлер в РФ состоит из группы 2–20 юридических лиц и ИП под общим контролем (производственное ООО или импортёр на ОСНО с НДС `22%`, торговые ООО/ИП на УСН с НДС `5%` / `7%` или освобождением до `20 млн руб.`, компании-балансодержатели недвижимости). В 1С:БП сборка реальной прибыли и баланса такой группы превращается в ежемесячный ручной кошмар в Excel из-за внутригрупповых перепродаж с наценкой, остатков нереализованного товара на складах Wildberries/Ozon (FBO), межбанковских переводов на стыке кварталов, асимметрии аренды по ФСБУ 25/2018 и главного налогового капкана РФ 2026 года — **невозмещаемого внутригруппового НДС** при продаже с ОСНО 22% на спецрежимы без права вычета.

### Decision
1. **Закон неприкосновенности юридических книг `INV-CONSOL-RSBU-IMMUTABLE` и `Elimination_Entity`:**
   - модуль консолидации (`configurations/conf-holding-vgo`) физически лишён права создавать или изменять записи в книгах `book_code = 'RSBU'` и налоговых регистрах участников группы;
   - периметр консолидации `grp_perimeter` (поддерживающий как владение долями по `grp_ownership_share`, так и сестринские компании/ИП одного бенефициара `L1`) создаёт специальную системную организацию **`Elimination_Entity`** (`org_kind = 'VIRTUAL_ELIMINATION'`, без ИНН, расчётных счетов и первичных документов), куда записываются исключительно сбалансированные консолидационные поправки в книгу **`book_code = 'MGMT_ELIM'`** (`SUM(Dr) == SUM(Cr)`). Консолидированный отчёт группы равен линейной сумме книг `MGMT` реальных участников и книги `MGMT_ELIM`.
2. **Непрерывная сверка `ICMR` (`grp_ic_match_group`) и автозакрытие транзитных и валютных разрывов на дату отчёта (`OPUS-Z4-17, Z4-20`):**
   - при проведении документов контрагентов внутри `grp_perimeter` строки проводок автоматически маркируются `ic_partner_org_id`, `ic_contract_norm`, `ic_link_ulid` и `ic_flow_class` (включая статус `MATCHED_PARTIAL_VAT_170` при раздельном учёте п. 4 ст. 170 НК РФ у покупателя: `seller_gross = buyer_recorded_net + buyer_deducted_vat + buyer_capitalized_vat`);
   - непрерывный матчер `ICMR` связывает зеркальные операции и закрывает пограничные разрывы на `T_close` (с автореверсом на `T_close + 1`): **деньги в пути** (`TIMING_CASH_TRANSIT`, `Дт 57.VGO_CIT / Кт 66/62`), **товары в пути** (`TIMING_GOODS_TRANSIT`, `Дт 45.VGO_GIT` по `C_ext`), а при асимметричном валютном cut-off ВГО — изолирует временный курсовой разрыв в пути на **`000.IC_TRANSIT`** отдельно от реализованных курсовых разниц счёта **`91`** (не смешивая внутригрупповой транзит с валютным финансовым результатом группы).
3. **Детерминированные правила элиминации всех 5 классов ВГО (снимок теневых слоёв без «вечных копеек», `OPUS-Z4-15..22`):**
   - **Класс 1 — Выручка/услуги при асимметричном НДС РФ 2026 (`91.02.VGO_VAT`):** когда участник на ОСНО (`22%`) продаёт услуги/товары участнику на УСН (`5%` / `7%` / освобождение до `20 млн руб.`), движок схлопывает задолженность `Дт 60.VGO / Кт 62.VGO` на валовую сумму, элиминирует чистую выручку и выделяет невозмещаемый НДС в явную статью **`91.02.VGO_VAT` («Налоговые потери группы на НДС по ВГО»)**.
   - **Класс 2 — Теневой партионный слой `grp_lot_group_cost`, частичная реализация `URP` и защита от двойного вычитания с уценкой ФСБУ 5 (`OPUS-Z4-15/16`):** каждая внутригрупповая партия на `41`, `43`, `10` и `45` (FBO) сопровождается теневой тройкой `c_ext_rem_minor + vat_cap_rem_minor + urp_rem_minor == remaining_cost_minor`, списываемой при каждой частичной продаже синхронно через `MoneyAllocation` (`allocate_lr`, последнее списание забирает остаток — `0` «вечных копеек» при многозвенных перепродажах) с элиминацией полным снимком на `T_close`. При наличии резерва под обесценение запасов счёта `14` (ФСБУ 5/2019) балансовая оценка группы фиксируется как `min(c_ext_rem, NRV_rem)` с восстановлением избыточного резерва сущности в `MGMT_ELIM` (исключая двойное вычитание маржи через уценку и `URP`).
   - **Класс 3 — Займы, кэш-пулинг и проценты:** тело взаимных займов схлопывается `Дт 66.03, 67.03 / Кт 58.03`, проценты — `Дт 91.01.VGO_INT / Кт 91.02.VGO_INT` (или `08.VGO_INT`), обороты тела займа исключаются из ДДС группы.
   - **Класс 4 — Внутригрупповая аренда (развязка асимметрии ФСБУ 25/2018):** в `MGMT_ELIM` аннулируются внутригрупповые ППА (`01.ППА`, `02.ППА`) и обязательство `76.ОА` с сохранением физической амортизации здания у балансодержателя и разницы на `84.VGO_LEASE`.
   - **Класс 5 — Валютная трансляция IAS 21 (`83.CTA`), дивиденды и восходящая доля меньшинства (`Upstream NCI`, `OPUS-Z4-22`):** зарубежные компании пересчитываются через `83.CTA`; внутригрупповые дивиденды элиминируются; при **восходящих (`upstream`) продажах** от дочерней компании с долей меньшинства к материнской элиминация нереализованной прибыли `URP` уменьшает базу расчёта `NCI` пропорционально доле неконтролирующих участников (`Дт 99.NCI / Кт 84.NCI`), тогда как при нисходящих (`downstream`) продажах 100% `URP` относится на долю материнской компании.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6.1): ядро `axioma_finance` использует целочисленный `base_amount_minor: int64`, строгий баланс `FinanceTablePolicy.entry/line` и точные курсы `ref_exchange_rate` (`rate_nano: int64`), а колокация всех `org_id` холдинга в одной БД `aifina_acc_<holding_hex>` по `ADR-009` позволяет выполнять прогон `grp_consolidation_run` локально в памяти одного узла PG 19 за миллисекунды.

### Rejected Alternatives
- **Запись консолидационных корректировок прямо в книги участников со специальным субконто:** отвергнута — загрязняет юридические базы и создаёт риск попадания элиминационных проводок в регистры БФО или налоговые декларации.
- **Игнорирование невозмещаемого НДС при продаже с ОСНО на УСН:** отвергнуто — приводит к расхождению консолидированного Баланса ровно на сумму НДС (`Кт 68.02` у продавца против завышенного актива/расхода у покупателя).

### Affected Modules & Phases
- `configurations/conf-holding-vgo` (`grp_perimeter`, `grp_ownership_share`, `grp_ic_match_group`, `grp_inventory_ic_lot`, `grp_consolidation_run`), `modules/ledger-accounting`, `modules/analytics-budgeting`.
- Фазы: `Phase 03` (поддержка измерений `ic_partner_org_id` и книги `MGMT_ELIM`), `Phase 10` (связка партий FIFO `41/45` для НПЗ), `Phase 12` (полная поставка `conf-holding-vgo` и property-гейт `vgo_5classes_kopeck_invariant_test.dart`).
