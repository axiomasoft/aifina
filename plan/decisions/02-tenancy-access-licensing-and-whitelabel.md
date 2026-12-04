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
3. **Онлайн-эвакуация `Online ModeMigration` с окном заморозки записи `1.5–4.0 с` и `0` простоя чтения:**
   - поверх существующего `ModeMigration` (`axioma_data`, формат `'mode-migration/1'`, таблица `mode_migration_run`) вводится двусторонний замок эпохи: `cp_org_placement_registry.placement_epoch` в Control Plane + локальная таблица `sys_org_local_epoch` (`active_epoch`, `write_fenced`, `cdc_capture_on`, триггер `fn_assert_org_write_admissible`) и лог догона `sys_migration_cdc_log`;
   - оркестратор заливает базовый снимок `REPEATABLE READ` в целевую БД (`epoch = N+1, write_fenced = TRUE`) и итеративно догоняет дельту по `cdc_seq` без остановки клиента;
   - когда лаг опускается ниже `500` строк, оркестратор берёт `pg_advisory_xact_lock(org_id)` (таймаут `2 с`) и поднимает `write_fenced = TRUE` на источнике: параллельные читающие запросы ОСВ продолжают работать по MVCC без перерыва, а пишущие запросы получают `SQLSTATE '55000'` (`AXIOMA_PLACEMENT_FENCED`), удерживаются шлюзом `aifina-server` на автоповторе (`1.5–4.0 с`) и после проверки потабличных `SHA-256` и тождества `SUM(Dr) == SUM(Cr)` прозрачно коммитятся уже в новую БД с `placement_epoch = N+1` (если уложиться в `5 с` не удалось — `write_fenced` мгновенно снимается на источнике с нулевым простоем).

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
1. **Исключительно кодогенерируемая пара политик `RESTRICTIVE + PERMISSIVE` с `FORCE RLS`:**
   - рукописный `CREATE POLICY` в прикладных модулях запрещён статическим гейтом; все политики генерируются исключительно компилятором `packages/axioma_authz/lib/src/rls/rls_compiler.dart` (`TableSpec`) и рендерером `renderRls` (`packages/axioma_data/lib/src/rls/policy_sql.dart`) для бесправной роли приложения `axioma_app` (`NOSUPERUSER`, `NOBYPASSRLS`, не владелец таблиц);
   - на каждой тенантной таблице (`tenant: true` в `SchemaTable`, включая все новые таблицы `grp_*`, `pii_vault_*`, `sys_doc_sequence`) включается `ALTER TABLE ... ENABLE ROW LEVEL SECURITY;` и **`ALTER TABLE ... FORCE ROW LEVEL SECURITY;`**;
   - компилятор обязан генерировать **неразрывную пару политик** (поскольку в PostgreSQL наличие одной лишь `RESTRICTIVE`-политики без хотя бы одной `PERMISSIVE`-политики блокирует 100% строк, а наличие нескольких `PERMISSIVE`-политик без `RESTRICTIVE`-барьера тенанта объединяет их через `OR` и открывает кросс-тенантную дыру!):
     - базовая непробиваемая рамка тенанта: `CREATE POLICY axg_tenant ON "public"."<table_name>" AS RESTRICTIVE FOR ALL TO "axioma_app" USING (org_id = current_setting('axioma.org_id', true)) WITH CHECK (org_id = current_setting('axioma.org_id', true));` (при пустом GUC вне транзакции возвращает `false` — fail-closed);
     - командные скоуп-политики: `CREATE POLICY axg_scope_select | axg_scope_insert | axg_scope_update | axg_scope_delete ON "public"."<table_name>" AS PERMISSIVE FOR <CMD> TO "axioma_app" ...` по скомпилированным источникам (`created_by`, `direction_id`, `status`).
   - соблюдается строгий инвариант **`RLS-allow >= PDP-allow`** в связке с обязательной компиляцией предикатов доступа внутрь `SemanticQuery` (`Premortem К4`) и блокирующим CI-гейтом `rls_tools.dart` (`catalog_diff.dart` + мутационная матрица `M1..M12`: `0` политик без префикса `axg_%`).
2. **Апгрейд драйвера `postgres: ^3.5.19+` и атомарный 1-RTT пролог из 8 локальных GUC:**
   - в `erp-sdk/packages/axioma_data`, `axioma_authz` и `tools/perf` версия пакета `postgres` поднимается с `^3.5.12` до **`^3.5.19` (или `^3.6.0`)** (устраняет баги ложной отмены следующего запроса на переиспользованном коннекте пула после таймаута и квадратичного декодирования `numeric`);
   - любая работа с БД исполняется строго внутри `Pool.runTx`, где первым прологом выставляются `SET LOCAL statement_timeout = '15000ms'` и **8 транзакционно-локальных переменных `axioma.*`** (`is_local = true`, гарантированно сбрасываемых ядром PG при `COMMIT`/`ROLLBACK`):
     `SELECT set_config('axioma.tenant_id', $1, true), set_config('axioma.org_id', $2, true), set_config('axioma.actor_id', $3, true), set_config('axioma.active_persona', $4, true), set_config('axioma.visible_direction_ids', $5, true), set_config('axioma.read_sensitive', $6, true), set_config('axioma.sandbox', $7, true), set_config('axioma.placement_epoch', $8, true);`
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
   - все временные делегирования `authz_delegation`, ранее выданные этим сотрудником младшим бухгалтерам внутри 500 клиентских баз, мгновенно гаснут за `< 1 с` с **нулём SQL-запросов к клиентским БД**, так как живой движок `axioma_authz` при каждом `can()` проверяет актуальное право делеганта (`from_user_id`), которое из `PartnerStaffEpochCache` синхронно возвращает `deny`.
3. **Межбазовая read-проекция «Радар 500 клиентов» (`cp_partner_client_radar`, целевой SLA `p95 < 80 мс`):**
   - клиентские поды и выделенные БД при фиксации изменений публикуют в транзакционный outbox компактный коалесцированный сигнал `org.radar.signal.v1` (`~900 байт`, не чаще 1 раза в 5 с на `org_id` с проверкой монотонности `source_hlc`);
   - таблица `cp_partner_client_radar` в `aifina_cp` (`500` строк занимают `~210 КБ` в буферном кэше PG 19 под покрывающим индексом `(partner_id, is_archived, urgency_score DESC, org_id)`) мгновенно отдаёт сводную матрицу: отставание выписок и сальдо ЕНС, непроведённые ЭДО/OCR, конвейер ЗП и уведомления НДФЛ (к 25 и 3/5 числу), матрицу отчётности 25/28, счётчики рабочих дней по Требованиям ФНС/СФР (6 раб. дней по п. 3 ст. 80 НК РФ), приближение к порогу освобождения от НДС на УСН **20 млн руб.** (`usn_20m_threshold_bp`: 75% жёлтый / 90% красный), светофор `preclose_light` и счётчик хозяйственных операций `mtd_uho_count` для биллинга услуг бухфирмы.
4. **Оптово-гибридный биллинг и односторонний протокол `Client Handover / Unlink` (`INV-PARTNER-HANDOVER`):**
   - бухфирма спонсирует базовые слоты `slot = 'plan'` и `slot = 'app:accounting'` из своего оптового пула (`funding_mode = 'direct'`), тогда как клиент `L1` может параллельно оплачивать со своей карты модули `conf:trade_warehouse` или `addon:ai` (`funding_mode = 'self_pay'`);
   - владелец бизнеса `L1` (`owner_identity_id` или директор по УКЭП ЕГРЮЛ) имеет безусловное право разорвать связь с бухфирмой **в 1 клик в одностороннем порядке**: `cp_partner_engagement` переходит в `TERMINATED` (`engagement_epoch + 1`, доступ аутсорсера гаснет за `< 1 с`), спонсорский слот возвращается в пул партнёра, а для организации клиента автоматически открывается переходный период **`14 календарных дней GRACE_RW`** (`self_pay`) без малейшей остановки работы и со 100% сохранением истории проводок и `sys_audit_record`.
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
3. **Адаптивное разделение полномочий (`SoD`: `strict` vs `advisory`):**
   - правила несовместимости пар полномочий хранятся в `authz_sod_rule` (например, `fin.payment.create` несовместимо с `fin.payment.approve`; `fin.entry.post` с `authz.role.manage`), а двухключевое согласование исполняется через `authz_approval` (`dualControl`, проверка «автор != аппрувер»);
   - настройка организации `sod_enforcement` имеет два честных режима: `strict` (дефолт для многопользовательских компаний и холдингов в Cloud — жёсткий `block` на сохранении ролей и в рантайме, за исключением встроенной роли `builtin.owner`, для которой пары понижены до `warn`) и `advisory` (дефолт для Standalone и микро-бизнеса с 1 человеком — явный предупреждающий баннер с фиксацией в `sys_audit_record` без блокировки работы).
4. **Неотключаемая защита чувствительных статей (`is_sensitive`):**
   - аналитические статьи в `ref_article` имеют булев флаг `is_sensitive`, а способности в `authz_ability` — поле `sensitivity`;
   - при работе под персоной `primary_accountant` или сторонним плагином через Fluent Query DSL / `SemanticQuery` строки и развороты с `is_sensitive = true` (включая детализацию счёта `70` и вознаграждений топ-менеджмента) автоматически отсекаются/маскируются на уровне компилятора предикатов `axioma_authz` и не могут быть извлечены в обход UI.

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
2. **Пятитабличный контур `PII Vault` с конвертным по-субъектным шифрованием:**
   - вводятся 5 защищённых `FORCE RLS` таблиц Data Plane: `pii_vault_org_kek`, `pii_vault_subject`, `pii_vault_blind_index`, `pii_vault_retention_hold` и `pii_destruction_act`;
   - карточка каждого физлица в `pii_vault_subject` шифруется индивидуальным случайным 256-битным ключом **`DEK_subject`** алгоритмом **`XChaCha20-Poly1305`** (`nonce` 24 байта, `AAD = org_id || ':' || subject_ulid || ':' || kek_version`), а сам `DEK_subject` оборачивается ключом организации `KEK_org` (который в Cloud обёрнут мастер-ключом KMS РФ ЦОД, а в Standalone/On-Prem — локальным `DMK`);
   - для точного B-Tree поиска физлица по ИНН ФЛ, СНИЛС, телефону E.164 и email без расшифровки всей таблицы используется ключ `BIK_org = HKDF-SHA256(KEK_org, bik_salt)`, формирующий детерминированные дайджесты `HMAC-SHA256(BIK_org, canonical_value)` в `pii_vault_blind_index`.
3. **Машина состояний законного удержания и крипто-шреддинга (Приказ РКН № 179):**
   - каждое первичное, налоговое или кадровое событие регистрирует в `pii_vault_retention_hold` основание хранения (`CANDIDATE_30D`, `NK_RF_5Y`, `FZ402_PRIMARY_5Y`, `PRI236_INS_CARD_6Y`, `FZ125_HR_50Y`, `FZ125_HR_75Y`, `LITIGATION_HOLD`);
   - если субъект отзывает согласие на обработку ПДн до истечения законного срока хранения (например, уволенный сотрудник с 50-летним сроком по 125-ФЗ), карточка переводится в статус **`RETENTION_LOCKED`**: операционный и AI-доступ к ней мгновенно блокируется на основании ч. 2 ст. 9 и ч. 5 ст. 21 152-ФЗ, оставляя расшифровку только для регламентной отчётности ФНС/СФР под правом `pii.statutory_archive.read` (`authz_read_audit`);
   - как только текущая дата превышает `max(retain_until)` (либо за 30 дней при отсутствии законных оснований), регламентный воркер выполняет **крипто-шреддинг**: затирает (`NULL`) поля `wrapped_dek`, `nonce_24b` и `encrypted_payload` в `pii_vault_subject` (`vault_status = 'CRYPTO_SHREDDED'`), физически удаляет все строки субъекта из `pii_vault_blind_index` (исключая перебор конечного пространства 11-значных СНИЛС) и формирует в `pii_destruction_act` неизменяемый подписанный **Акт об уничтожении ПДн** (с `SHA-256` уничтоженного ключа и выгрузкой события ИСПДн без самих ПДн внутри акта), который хранится **не менее 3 лет** согласно п. 8 Требований Приказа Роскомнадзора от 28.10.2022 № 179. В `fin_journal_line` и `sys_audit_record` не изменяется ни один байт.

```mermaid
stateDiagram-v2
    [*] --> ACTIVE: "Создание subject_ulid + генерация случайного DEK_subject (XChaCha20-Poly1305)"
    ACTIVE --> RETENTION_LOCKED: "Отзыв согласия или увольнение при активном удержании НК РФ / 125-ФЗ"
    ACTIVE --> CRYPTO_SHREDDED: "Отказ кандидату (30 дн.) или отзыв согласия при 0 законных удержаний"
    RETENTION_LOCKED --> CRYPTO_SHREDDED: "Истечение max(retain_until) по всем записям pii_vault_retention_hold"
    CRYPTO_SHREDDED --> [*]: "Стирание DEK_subject и blind-индексов + Акт РКН № 179 (хранение >= 3 лет)"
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
     - при `incoming.envelopeSeq < stored.envelopeSeq` — детерминированный отказ применения устаревшего конверта (`StaleEnvelopeSeqRejected`, возврат на ревизию `7` после `8` возможен только через выпуск новой ревизии `envelopeSeq = 9`);
     - при `incoming.envelopeSeq == stored.envelopeSeq` — идемпотентный `NOOP`, если `SHA-256(Rfc8785Jcs(payload))` совпадает с уже применённым, иначе аварийный отказ `TAMPER_FAIL_CLOSED` / конфликт ревизии;
     - при `incoming.envelopeSeq > stored.envelopeSeq` — атомарное применение конверта и сдвиг `lic_state.envelope_seq`.
2. **Три ортогональные плоскости внутри `payload` конверта:**
   - **Плоскость A (`planeAInstance` — Лицензия экземпляра, `instanceId` и толерантная привязка железа `K-of-N`):** задаёт контур (`standalone_solo | smb_team | corp_holding | partner_b2b2c | onprem_enterprise`), идентификатор экземпляра **`instanceId`** (`inst_<ULID>`, обязательный для `standalone_solo` и `onprem_enterprise`, `null` для облачных контуров), режим аренды (`expiresAt` или `perpetual`), `graceDays = 14`, `monotonicClockAnchorEpochSec` против открутки системных часов назад и вектор аппаратной привязки **`thresholdK = 3` из `totalN = 5`** солёных отпечатков `SHA-256` с `installSaltHex` (`os_machine_id`, `smbios_uuid`, `cpu_topology`, `boot_volume_uuid`, `primary_nic_pcie`). Плановый апгрейд диска или сетевой карты сохраняет `>= 3/5` совпадений и не сбивает активацию.
   - **Плоскость B (`planeBRegcontent` — Подписка на обновления законодательства `.atcp` и ТКС):** определяет разрешённые TUF-каналы (`ru-federal-2026+`, `ru-regional-*`, `fsbu-pack-2025-2027`, `edo-fns-5-03`, `cbr-classifiers`), дату `updatesUntil` и квоту `tksSubmissionOrgsQuota`. Действует незыблемый инвариант **`INV-REGC-9`** (`stalePackReadWriteAllowed: true`): истечение подписки останавливает загрузку будущих пакетов `.atcp` и зажигает честный индикатор устаревания норм, но **никогда не удаляет и не отключает уже установленные правила** — учёт и пересчёт прошлых периодов продолжают работать бессрочно.
   - **Плоскость C (`planeCTariffler` — Тарифный план, `tarifflerPolicyEpoch`, конфигурации и квоты):** несёт скомпилированный срез ревизии `assignmentRevisionId` (`trf_rev_<ULID>`) и коммерческую эпоху **`tarifflerPolicyEpoch >= 0`** из `SignedSnapshotExporter`, `fundingMode`, активные слоты `activeSlots` (`app:accounting`, `conf:trade_warehouse`, `conf:marketplace_sellers`, `conf:payroll_zup`, `conf:construction`, `conf:holding_vgo`, `conf:resto`, `addon:ai_autopilot`, `addon:local_ai_airgap`, `reghub:plg_*`), квоты `quotas` (`maxActiveOrgs`, `maxConcurrentSeats`, `maxStorageBytes`, `monthlyAiCreditsMinor` для `ControLLM`) и публичный ключ `airgapLocalAiEd25519Pub` для локального On-Prem AI-пакета.
3. **Машина состояний деградации `INV-BILL-2`:**
   - при истечении срочной лицензии экземпляр переходит `VALID -> GRACE (14 дней полной работы) -> READ_ONLY_EXPIRED`;
   - при замене материнской платы с процессором и диском (`< 3 из 5` признаков железа) — в `DRIFT_READ_ONLY` до офлайн-импорта перепривязанного `.axlic`;
   - при даунгрейде тарифа (например, с 6 до 2 юрлиц) лишние организации переводятся в `READ_ONLY_OVER_QUOTA` (с сохранением права собирать по ним консолидированную отчётность за прошлые закрытые периоды!);
   - во всех режимах `READ_ONLY*` пользователю **навсегда гарантированы 100% чтение, просмотр, печать первички/ОСВ и полный offboarding-экспорт базы через `ModeMigration`**. Жёсткая блокировка `TAMPER_FAIL_CLOSED` допускается исключительно при криптографически доказанной подделке подписи Ed25519 или модификации бинарного кода.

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
     2. шаг `FENCED_RECONCILIATION_MODE -> ACTIVE_WRITER` маркирует подтверждённые провайдерами операции `SENT_EXTERNAL_RECONCILED`, переводит неподтверждённые черновики в явный реестр ручного решения главбуха (`0` дублирующих списаний и `0` тихой потери команд) и запечатывает новый активный `lineage_id` с `writer_epoch + 1` в сейфе ОС нового ПК.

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
2. **Непрерывная сверка `ICMR` (`grp_ic_match_group`) и автозакрытие транзитных разрывов на дату отчёта:**
   - при проведении документов контрагентов внутри `grp_perimeter` строки проводок автоматически маркируются `ic_partner_org_id`, `ic_contract_norm` и `ic_flow_class`;
   - непрерывный матчер `ICMR` до закрытия месяца связывает зеркальные операции (включая статус `MATCHED_ASYMMETRIC_VAT`) и автоматически закрывает пограничные разрывы на конец периода `T_close` (с автореверсом на `T_close + 1 день`): **деньги в пути** (`TIMING_CASH_TRANSIT`, проводка `Дт 57.VGO_CIT / Кт 66/62`) и **товары в пути** (`TIMING_GOODS_TRANSIT`, восстановление на балансе группы `Дт 45.VGO_GIT` по чистой внешней себестоимости `C_ext`).
3. **Детерминированные правила элиминации всех 5 классов ВГО:**
   - **Класс 1 — Выручка/услуги при асимметричном НДС РФ 2026 (`91.02.VGO_VAT`):** когда участник на ОСНО (`22%`) продаёт услуги/товары участнику на УСН (`5%` / `7%` / освобождение до `20 млн руб.`), капитализирующему входной НДС в расход/актив без счёта 19, этот НДС является реальным безвозвратным оттоком группы в бюджет ФНС. Движок схлопывает задолженность `Дт 60.VGO / Кт 62.VGO` на валовую сумму с НДС, элиминирует чистую выручку и выделяет невозмещаемый НДС в явную отдельную статью управленческого P&L **`91.02.VGO_VAT` («Налоговые потери группы на НДС по ВГО»)**, исключая его ложную капитализацию в активы группы.
   - **Класс 2 — Нереализованная прибыль в запасах (`НПЗ / URP`) по FIFO (`grp_inventory_ic_lot`):** при внутригрупповой перепродаже товаров с наценкой, часть которых на конец месяца лежит на собственном складе (`41`) или складе комиссионера FBO WB/Ozon (`45`), движок вычисляет долю непроданного остатка по партиям FIFO (резервный метод — фактическая маржа пары), извлекает из остатка невозмещаемый НДС (`Кт 41/45.VGO_ADJ`) и исключает внутреннюю наценку проводкой `Дт 90.02 / Кт 41/45.VGO_URP`, доводя оценку запасов в консолидированном Балансе строго до чистой внешней себестоимости `C_ext` до копейки.
   - **Класс 3 — Займы, кэш-пулинг и проценты:** тело взаимных займов схлопывается `Дт 66.03, 67.03 / Кт 58.03`, проценты — `Дт 91.01.VGO_INT / Кт 91.02.VGO_INT` (или контрсчёт `08.VGO_INT` при капитализации по ФСБУ 26/2020), а внутригрупповые обороты тела займа полностью исключаются из консолидированного Cash Flow.
   - **Класс 4 — Внутригрупповая аренда (развязка асимметрии ФСБУ 25/2018):** когда арендодатель группы учитывает операционную аренду на `01/02`, а арендатор отразил ППА (`01.ППА`, `02.ППА`) и обязательство по аренде (`76.ОА`), в `MGMT_ELIM` полностью обнуляются искусственные для группы ППА, ОА, амортизация ППА и процентный расход с сохранением только физической амортизации здания арендодателя и отнесением накопленной разницы прошлых лет на `84.VGO_LEASE`.
   - **Класс 5 — Валютная трансляция IAS 21 (`83.CTA`), дивиденды и доля меньшинства (`ДНУ / NCI`):** для зарубежных компаний периметра активы/обязательства пересчитываются в функциональную валюту группы по курсу закрытия, капитал — по историческому курсу, P&L — по курсу операции/периода с отнесением курсовой разницы пересчёта на счёт капитала **`83.CTA`**; внутригрупповые дивиденды элиминируются (`Дт 91.01.VGO_DIV, 84.NCI / Кт 84.DIV_DECLARED`), а эффективная доля неконтролирующих участников выделяется из очищенной от НПЗ чистой прибыли и прироста CTA проводками `Дт 99.NCI / Кт 84.NCI` и `Дт 83.CTA / Кт 84.NCI`.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6.1): ядро `axioma_finance` использует целочисленный `base_amount_minor: int64`, строгий баланс `FinanceTablePolicy.entry/line` и точные курсы `ref_exchange_rate` (`rate_nano: int64`), а колокация всех `org_id` холдинга в одной БД `aifina_acc_<holding_hex>` по `ADR-009` позволяет выполнять прогон `grp_consolidation_run` локально в памяти одного узла PG 19 за миллисекунды.

### Rejected Alternatives
- **Запись консолидационных корректировок прямо в книги участников со специальным субконто:** отвергнута — загрязняет юридические базы и создаёт риск попадания элиминационных проводок в регистры БФО или налоговые декларации.
- **Игнорирование невозмещаемого НДС при продаже с ОСНО на УСН:** отвергнуто — приводит к расхождению консолидированного Баланса ровно на сумму НДС (`Кт 68.02` у продавца против завышенного актива/расхода у покупателя).

### Affected Modules & Phases
- `configurations/conf-holding-vgo` (`grp_perimeter`, `grp_ownership_share`, `grp_ic_match_group`, `grp_inventory_ic_lot`, `grp_consolidation_run`), `modules/ledger-accounting`, `modules/analytics-budgeting`.
- Фазы: `Phase 03` (поддержка измерений `ic_partner_org_id` и книги `MGMT_ELIM`), `Phase 10` (связка партий FIFO `41/45` для НПЗ), `Phase 12` (полная поставка `conf-holding-vgo` и property-гейт `vgo_5classes_kopeck_invariant_test.dart`).
