# Архитектура мультиарендности, B2B2C Мультибухгалтерии, Консолидации ВГО, PII Vault, шифрования SQLite и единого лицензирования AiFina 2.0

Настоящая спецификация закрывает архитектурные развилки DF-05 (C-05), C-03, C-16 (DF-14), OQ-3 (C-17 / DF-15), C-21 и DF-18, формируя готовый к имплементации контракт для документа 03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md, спецификаций S01, S04, S05 и исполнимых карточек Phase 00, Phase 01, Phase 02 и Phase 12. В контуре Cloud SaaS РФ (152-ФЗ) платформа AiFina 2.0 отказывается от чистого DB-per-Account (FlexCRM tenant-postgres) в пользу двухъярусной **Tiered Pod Architecture на PostgreSQL 19**1: плотные **Shared PG 19 Pods** (проектная ёмкость 2 500–4 000 микро-организаций или потолок 150 млн строк fin_journal_line на под) под управлением [EXISTING SDK] axioma_authz (ENABLE + FORCE ROW LEVEL SECURITY, axg_tenant AS RESTRICTIVE) и транзакционного пулера Yandex Odyssey (pool_reserve_prepared_statement yes)3 сосуществуют с **Dedicated PG 19 DB** (aifina_acc_<hex>) для тарифов Pro / Holding / Enterprise. Маршрутизация управляется реестром [NEW/PROPOSED] cp_org_placement_registry (placement_epoch), а бесшовный онлайн-переезд Shared Pod ↔ Dedicated DB ↔ On-Prem ↔ Standalone SQLite выполняется поверх [EXISTING SDK] ModeMigration (axioma_data) с фоновым догоном CDC-дельты и целевым бюджетом source write-fence 1.5–4.0 с без потери ULID, темпоральных версий TemporalRepository и цепочек sys_audit_record.

Для канала бухгалтерского аутсорсинга (partner-whitelabel, 50–500 клиентских баз) вводится 4-уровневая иерархия L0 Partner → L1 Client Account / Holding → L2 Legal Entity (core_organization = 1 ИНН) → L3 KPP / ЦФО с федеративной проверкой эпох сотрудников в памяти шлюза (каскадный отзыв прав уволенного сотрудника бухфирмы и всех выданных им authz_delegation в 500 базах за < 1 с без fan-out запросов), Outbox-проекцией [NEW/PROPOSED] cp_partner_client_radar (целевой SLA p95 < 80 мс по 500 организациям), оптово-гибридным спонсорством в Tariffler (trf_assignment_revisions, funding_mode: direct | self_pay) и бесконфликтным односторонним протоколом Client Handover / Unlink (INV-PARTNER-HANDOVER), исключающим удержание базы клиента партнёром5. Бренд-пакеты строятся на спецификации **DTCG 2025.10** в пространстве oklch7 поверх [EXISTING SDK] axioma_ui с принудительной защитой семантических цветов ошибок/сторно9 и компиляцией PDF-отчётов в Typst через sys.inputs10. Контур управленческой консолидации холдинга (Phase 12) изолирует элиминационные записи в виртуальной компании Elimination_Entity книги MGMT12 при абсолютной неприкосновенности раздельных книг RSBU, автоматически закрывая транзитные разрывы (Cash / Goods in Transit), нереализованную прибыль в запасах (НПЗ) и проблему **асимметричного НДС РФ 2026 года (22% ОСНО против УСН 5%/7% и освобождённых режимов до 20 млн ₽)**14.

Правовая коллизия ст. 21 152-ФЗ с неизменяемым append-only леджером и архивными сроками НК РФ (5 лет) / 125-ФЗ (50/75 лет)16 разрешается через [NEW/PROPOSED] PII Vault: хранение в проводках, аудите и ИИ-логах только суррогатных ключей party_id / person_id (subject_ulid), конвертное шифрование XChaCha20-Poly1305 (DEK per subject под KEK per org), HMAC-SHA256 blind-индексы и крипто-шреддинг с выпуском Акта по Приказу Роскомнадзора № 17918. Развилка OQ-3 закрывается выбором **SQLite3 Multiple Ciphers (sqlite3mc, MIT, шифр chacha20 + Argon2id)**19 вместо SQLCipher, четырёхступенчатой системной блокировкой сетевых и облачно-синхронизируемых ФС (NFS, SMB2/CIFS, WebDAV/FUSE, CFAPI OneDrive)22 и разведением контуров бэкапа (VACUUM INTO для зашифрованного Standalone SQLite25 против Litestream v0.5 поверх шифрования тома ОС ввиду закрытия поддержки SQLCipher в Litestream как wontfix27). В Phase 00 устраняется дефект C-03 переводом [UPSTREAM PR] axioma_utils на строгий **RFC 8785 JCS** (сортировка ключей по 16-битным UTF-16 code units)29, объединяющий 3 плоскости лицензий в конверт [NEW/PROPOSED] AxiomaEntitlementEnvelope v1 и внешний криптографический анкер **[NEW/PROPOSED] RuntimeAuthority**, блокирующий повторную отправку платежей, чеков 54-ФЗ и УПД после PITR-восстановления или клонирования базы.

## 1. Инженерная матрица 8 платформ (1С:Фреш/БО, Мультибух, Pennylane, 1С:УХ, SAP Group Reporting, Pods)

Инженерная деконструкция референсных систем сфокусирована на физической изоляции тенантов, планах выполнения SQL-запросов, конвейеризации бухаутсорсинга, элиминации ВГО, шифровании SQLite и защите от split-brain. По сервису МоёДело БухАутсорсинг открытая первичная документация о внутренней топологии СУБД и механизмах пулинга в исследованных источниках отсутствует, поэтому конвейер российского бухаутсорсинга верифицирован по техническим материалам 1С:БО (1С:УФА), Контур.Экстерн, СБИС УПБ (Saby Buhta) и Кнопки31. Аналогично для 1С:Управление холдингом публичные архитектурные обзоры описывают общий контур сверки и элиминации 1С:УХ / 1С:ERP.УХ без выделения низкоуровневых отличий релиза 3.2 в настройке порогов допусков12.

| **№ и Платформа / Стек** | **Топология БД и изоляция тенантов** | **Пулинг, обновления и онлайн-миграция** | **Механика аутсорсера / ВГО / криптографии** | **Вскрытые архитектурные узкие места и дефекты** | **Инженерный вывод для AiFina 2.0** |
| --- | --- | --- | --- | --- | --- |
| **1. 1С:Фреш + 1С:БО (1С:УФА)** | Общая СУБД с общим реквизитом-разделителем ОбластьДанныхОсновныеДанные (физическое поле _Fld628), автоинъекция WHERE T1._Fld628 = @P1; крупные КОРП-клиенты выносятся в отдельные неразделённые БД37. | Менеджер сервиса и Агент сервиса выполняют централизованное обновление областей данных; выгрузка одной области при переезде идёт через обмен распределённых ИБ38. | 1С:УФА: нередактируемый бухгалтером Централизованный аудит баз, Журнал учёта оказанных услуг (УХО на 1 ИНН + 1 КПП) и маршрутизация задач операторам33. | По данным профилирования 1С:Фреш, вставка _Fld628 первым полем во все индексы ломает Merge Join с временными таблицами #tt (создаваемыми без разделителя), вызывая Nested Loops, рост tempdb и 5-минутные таймауты37. | Единый DDL для Shared и Dedicated БД; передача org_id во все TEMP-таблицы и CTE + фиксация планов через pg_stash_advice в PG 1942; автосчётчик mtd_uho_count в Outbox. |
| **2. Контур.Экстерн «Мультибух» / СБИС УПБ (Saby Buhta) / Кнопка** | Мультиарендные облачные витрины операторов ЭДО/ТКС и учётных сервисов с единым входом уполномоченной бухгалтерии в сотни клиентских кабинетов по МЧД31. | Групповые операции в веб-консоли: массовая расшифровка требований, отправка квитанций о приёме и передача подготовленных ответов на подпись31. | Экстерн: Таблица отчётности (матрица ИНН × формы с подсветкой худшего статуса) и Таблица требований (правило 6 раб. дней по п. 3 ст. 80 НК РФ, ответственные, метки)31; СБИС: 3 схемы коворкинга с клиентом и оптовая скидка от 50%44; Кнопка: конвейер робот → первичник → зарплатник → налоговик34. | У чисто отчётных ТКС-шлюзов витрина оторвана от первичной Главной книги (суммы и статусы уплаты налогов нередко синхронизируются вручную или после импорта XML)43. | Прямая трансляция сигналов cp_partner_client_radar из erp-sdk (банк, ЕНС, ЗП, ТКС, лимит УСН 20 млн ₽) без промежуточных файлов; встроенные 3 режима workspace_mode. |
| **3. Pennylane (Partner Studio) + Xero PM / Dext** | Единое облачное пространство (Shared Workspace) для директора компании и обслуживающей бухгалтерской практики с ролевым разделением операционного и бухгалтерского экранов46. | Только Cloud SaaS (в Pennylane встроен национальный провайдер эл. счетов-фактур PDP/PA)48; Dext опрашивает live-сальдо книги для автозакрытия этапов workflow49. | Оптовое управление портфелем клиентских подписок с перевыставлением или дисконтом за автоплатёж50; запросы недостающей первички в контексте транзакций47. | **Критический дефект Xero:** плательщик подписки (subscriber = партнёр) монопольно инициирует Request transfer (14 дней на акцепт) и при конфликте способен удерживать базу клиента5; у Pennylane нет офлайн-режима и глубокого склада48. | Инвариант INV-PARTNER-HANDOVER: безусловный суверенитет владельца ИНН (L1/L2) над базой; односторонний разрыв с партнёром за 1 клик и переход в 14d grace → self_pay. |
| **4. 1С:Управление холдингом 3.2 / 1С:ERP.УХ** | Единая ИБ холдинга (либо загрузка пакетов внешних ИБ) с записью консолидационных поправок на виртуальную «консолидирующую организацию» без изменения учёта юрлиц12. | Пакетное проведение документа «Консолидация» по настроенным сценариям и парам организаций для элиминации12. | Портал сверки ВГО, автомаркировка внутригрупповых документов, сверка временных разрывов и расчёт НПЗ методами *сообщённой себестоимости* и *нормативной маржинальности*12. | Высокая трудоёмкость настройки конструкторов правил и медленное пакетное закрытие периода при большом числе ручных корректировок12. | Виртуальный контур Elimination_Entity в книге MGMT с готовыми детерминированными проводками для всех 5 классов ВГО РФ (вкл. НДС 22% против УСН 5%/7%14). |
| **5. SAP S/4HANA Group Reporting (ICMR) + NetSuite OneWorld** | SAP: чтение первичных проводок напрямую из ACDOCA / ICADOCM54; NetSuite: иерархия дочерних обществ с дочерним узлом Elimination Subsidiary под каждым родителем13. | Непрерывный онлайн-матчинг ICMR в течение месяца до закрытия56; автогенерация Elimination Journal Entries при закрытии периода55. | SAP ICMR делит разницы по Reason Code и применяет Posting Rules (DERIVE_FROM_TARGET_ATTR)56; NetSuite запрещает выбирать Elimination Subsidiary в банковских счетах и номенклатуре13. | В SAP без заполненного Trading Partner в строках P&L автоматический ICMR не срабатывает58; базовый NetSuite не ловит перекосы до запуска элиминации и не начисляет проценты по займам ВГО без скриптов59. | Обязательная простановка ic_partner_org_id в fin_journal_line при проведении, непрерывный ICMR с автосчетами 57.VGO_CIT / 45.VGO_GIT и CHECK-запрет операций на Elimination_Entity. |
| **6. Shopify Pods (Shop Mover / Ghostferry)** | Share-nothing поды (каждый под содержит изолированный шард БД, все таблицы несут ключ тенанта); таблица маршрутизации живёт в отдельной нешардированной БД Control Plane60. | 3-фазный онлайн-переезд Ghostferry: батч-копирование по ключу тенанта + догон лога репликации → захват writer lock (отмена переезда при таймауте) → переключение маршрута в Control Plane и отложенная зачистка старого пода60. | Онлайн-расселение крупных тенантов с совпадающими пиками нагрузки на разные поды без простоя витрины60. | Без синхронной проверки эпохи маршрута внутри самого пода «зависший» воркер со старым кэшем маршрутизатора теоретически рискует записать транзакцию в старый под. | Двусторонний замок эпохи: placement_epoch в Control Plane + локальная таблица sys_org_local_epoch (write_fenced) внутри каждого пода PG 19. |
| **7. Citus / Neon / Nile + пулеры Odyssey / PgBouncer** | Citus: колокация по (tenant_id, id) и isolate_tenant_to_new_shard61; Neon: serverless Project-per-tenant63; Nile: модифицированный Postgres с виртуализацией страниц (SET nile.tenant_id)64. | Многопоточный Yandex Odyssey 1.3+ (pool "transaction", pool_reserve_prepared_statement yes)3 и PgBouncer 1.21+/1.26 (max_prepared_statements, so_reuseport, 2 КБ на коннект)66 прозрачно переписывают протокольные Parse/Bind пакеты. | Изоляция контекста через транзакционный SET LOCAL без утечки GUC между клиентами68; мгновенный per-tenant PITR для выделенных инстансов63. | Чистый DB-per-tenant на 20 000 микро-ИП создаёт 20 000 целей DDL-миграций; Nile требует кастомно модифицированного ядра Postgres и S3-хранилища65 (непереносимо в On-Prem). | Чистый upstream **PostgreSQL 19** (FORCE RLS) в двух ярусах (Shared Pod + Dedicated DB) за многопоточным Odyssey в режиме transaction с протокольными prepared statements. |
| **8. sqlite3mc vs SQLCipher + Litestream v0.5 + TUF** | Постраничное шифрование файла БД, журналов и WAL через VFS/кодек в package:sqlite3 ^3.5 (Native Assets + SLSA Level 3 + CycloneDX SBOM)19. | VACUUM INTO создаёт зашифрованный снимок без расшифровки на диск25; 4-ролевой TUF (root, targets, snapshot, timestamp) защищает доставку бинарников от компрометации зеркал, rollback и freeze-атак69. | sqlite3mc (MIT): ChaCha20-Poly1305, AES-256-GCM, AEGIS, встроенный Argon2id без OpenSSL20. SQLCipher (BSD): AES-256-CBC + внешняя зависимость от OpenSSL на Win/Linux19. | **Litestream v0.5** перешёл на pure-Go modernc.org/sqlite, отключил age, ещё не реализовал шифрование в LTX и падает с sync error: file is not a database на SQLCipher (issue #177 закрыт как wontfix), так как заголовки WAL зашифрованы27; Windows официально не поддерживается71. | Стандартизация **sqlite3mc (chacha20)** для Standalone с бэкапом через VACUUM INTO; в On-Prem Linux при использовании Litestream v0.5 — шифрование тома ОС (LUKS2) + PII Vault либо локальный PG 19. |

## 2. Tiered Pod Architecture на PostgreSQL 19 и протокол онлайн-миграции без даунтайма (DF-05)

### 2.1. Физическая топология Cloud Data Plane и эксплуатация механизмов PostgreSQL 19

Облачный контур AiFina Cloud SaaS РФ разделён на нешардированный кластер **Control Plane** (aifina_cp на PostgreSQL 19, полностью изолированный от кластера FlexCRM по границе first_party_sibling с нулём кросс-базовых SQL-запросов) и двухъярусный **Data Plane**, совмещающий плотные мультиарендные поды и выделенные базы крупных клиентов:

Фрагмент кода

flowchart TB
    subgraph Edge["Edge and API Tier (aifina-server)"]
        GW["API Gateway + PartnerStaffEpochCache"]
        RTR["Placement Router (L1 Cache placement_epoch)"]
        ADM["Per-Org Token Bucket Admission Control"]
    end

    subgraph CP["Control Plane PG 19 (aifina_cp)"]
        REG["cp_org_placement_registry (placement_epoch)"]
        RAD["cp_partner_client_radar (SLA 80 ms)"]
        AUT["cp_runtime_authority_ledger (writer_epoch)"]
    end

    subgraph Tier1["Tier 1: Shared PG 19 Pods (ENABLE + FORCE RLS)"]
        ODY1["Yandex Odyssey (pool=transaction, reserve_prep_stmt=yes)"]
        POD1["aifina_pod_0001 (Partner Affinity Bucket A)"]
        POD2["aifina_pod_0002 (Partner Affinity Bucket B)"]
    end

    subgraph Tier2["Tier 2: Dedicated PG 19 DBs (Pro / Holding / Enterprise)"]
        ODY2["Yandex Odyssey (Dedicated Pool per DB)"]
        DED1["aifina_acc_01j9a8 (Holding Orgs + MGMT ELIM)"]
        DED2["aifina_acc_01j9f2 (Enterprise Seller)"]
    end

    GW --> RTR
    RTR -->|"Lookup or Invalidate on SQLSTATE 55000"| REG
    RTR --> ADM
    ADM --> ODY1
    ADM --> ODY2
    ODY1 -->|"SET LOCAL axioma.org_id, placement_epoch"| POD1
    ODY1 -->|"SET LOCAL axioma.org_id, placement_epoch"| POD2
    ODY2 --> DED1
    ODY2 --> DED2
    POD1 -.->|"Outbox org.radar.signal.v1"| RAD
    DED1 -.->|"Outbox org.radar.signal.v1"| RAD
    ADM -->|"Verify and Ratchet effect_seq"| AUT

Оба яруса Data Plane задействуют ключевые возможности релиза **PostgreSQL 19.0**1. Расширенная подсистема асинхронного I/O с автоматическим масштабированием числа I/O-воркеров и потоковым чтением при очистке GIN/Hash-индексов ускоряет выборки оборотно-сальдовых ведомостей и полнотекстовый поиск документов2. Параллельный автовакуум индексов (autovacuum_max_parallel_workers = 4), новая скоринговая приоритизация таблиц (pg_stat_autovacuum_scores) и автоматическая пометка страниц как all-visible в карте видимости прямо во время штатных SELECT-запросов предотвращают деградацию горячих таблиц (fin_balance_projection, sys_outbox) при высокой плотности тенантов2. Встроенная команда REPACK (CONCURRENTLY) заменяет блокирующие VACUUM FULL и CLUSTER, позволяя после выселения выросшего клиента физически освобождать дисковое пространство и переупорядочивать страницы по индексу (org_id, ...) без блокировки чтения и записи соседних компаний2. Входящие в ядро модули pg_plan_advice и pg_stash_advice фиксируют индексные планы по query_id в разделяемой памяти (pg_stash_advice.stash_name), устраняя риск срыва планировщика на Seq Scan из-за перекоса статистики между микро-ИП и крупным селлером без изменения кода приложения2. Наконец, команда WAIT FOR LSN '<lsn>' WITH (MODE 'standby_replay', TIMEOUT '500ms', NO_THROW) обеспечивает строгую консистентность Read-Your-Writes при выносе отчётных выборок (ОСВ, сверки ICMR) на реплики чтения сразу после записи проводки с безопасным возвратом на primary при задержке репликации свыше 500 мс2. Базовый профиль узла PG 19 задаёт jit = off (дефолт PG 191), default_toast_compression = lz41, аутентификацию SCRAM-SHA-256 без MD5 и удалённого RADIUS2, standard_conforming_strings = on2 и max_locks_per_transaction = 256 (с учётом изменения расчёта таблицы блокировок в PG 19, где дефолт удвоен с 64 до 1282).

| **Параметр проектной политики размещения** | **Ярус 1: Shared Pod DB (aifina_pod_<0001..N>)** | **Ярус 2: Dedicated PG 19 DB (aifina_acc_<hex>)** |
| --- | --- | --- |
| **Целевой сегмент и тариф** | Микро-ИП, малые ООО на УСН/ПСН/ОСНО и базовые клиенты бухфирм (Start, Standard, Partner Pool). | Крупные компании, селлеры маркетплейсов и группы компаний (Pro, Holding, Enterprise). |
| **Проектная ёмкость узла (sizing policy)** | 2 500–4 000 активных org_id или потолок 150 000 000 строк fin_journal_line на HA-пару (16 vCPU / 64 GB RAM). | Отдельная БД на мультибазовом кластере (40–50 БД на 32 vCPU / 128 GB RAM) либо выделенный инстанс ВМ для Enterprise (индивидуальный per-tenant PITR63). |
| **Триггер автоэвакуации вверх** | Достижение >= 5 000 000 строк fin_journal_line, >= 15 ГБ данных одной org_id, устойчивый поток записи > 30 TPS за 15 мин или апгрейд тарифа. | Горизонтальный вынос БД из мультибазового кластера на индивидуальную пару ВМ при нагрузке > 250 TPS или по требованию СБ заказчика. |
| **Правило колокации (Affinity)** | **Partner Affinity:** все Shared-клиенты одной бухфирмы (L0) направляются в один affinity_bucket (1–2 целевых пода) для 100% прогрева общих справочников и prepared-планов в shared_buffers при сохранении FORCE RLS. | **Holding Affinity:** все org_id одного периметра холдинга (L1) и их виртуальная Elimination_Entity размещаются в единой БД aifina_acc_<holding_hex> под FORCE RLS для локальной консолидации за миллисекунды. |

### 2.2. Транзакционный пулинг (Odyssey / PgBouncer), изоляция GUC и защита от Noisy Neighbor

Перед каждым подом и кластером выделенных БД устанавливается многопоточный пулер **Yandex Odyssey 1.3+**3 (в компактных инсталляциях допускается PgBouncer 1.26+ с so_reuseport и потреблением ~2 КБ памяти на соединение67). Выбор Odyssey для облачного контура определяется его асинхронной многопоточной архитектурой, масштабирующей тысячи параллельных TLS-сессий поверх компактного числа серверных коннектов к PostgreSQL (pool_size = 48 для интерактивного пула axioma_app и pool_size = 8 для пакетного пула axioma_app_batch) и автоматически отменяющей запрос при обрыве клиентского сокета76.

В конфигурации Odyssey включаются pool "transaction" и pool_reserve_prepared_statement yes3 (аналог max_prepared_statements = 500 в PgBouncer 1.21+66). Драйвер [EXISTING SDK] drift_postgres использует исключительно протокольные сообщения Parse / Bind / Execute, которые пулер прозрачно кэширует и переиспользует между backend-соединениями с канонизированным хэш-именем66. Чтобы полностью исключить утечку контекста между транзакциями разных клиентов68, статический гейт [NEW/PROPOSED] bin/pooler_tx_lint.dart блокирует в кодовой базе SQL-команды PREPARE / EXECUTE, не-локальный SET, временные таблицы без ON COMMIT DROP, сессионные блокировки pg_advisory_lock() (разрешён только транзакционный pg_advisory_xact_lock()) и подписки LISTEN через транзакционный пул68.

Каждая транзакция в [EXISTING SDK] erp-sdk стартует внутри обёртки runTx атомарным прологом:

SQL

BEGIN;
SELECT set_config('axioma.org_id', $1, true),
       set_config('axioma.user_id', $2, true),
       set_config('axioma.persona', $3, true),
       set_config('axioma.placement_epoch', $4::text, true);

Третий аргумент true в set_config семантически идентичен SET LOCAL: все четыре переменные гарантированно очищаются ядром PostgreSQL в момент COMMIT или ROLLBACK до возврата серверного соединения в пул Odyssey68. При попытке чтения таблицы вне runTx ограничительная политика axg_tenant AS RESTRICTIVE получает NULL из current_setting('axioma.org_id', true) и возвращает 0 строк (fail-closed). Во избежание описанной в 1С:Фреш деградации Merge Join на временных таблицах без разделителя37, все временные выборки (CREATE TEMP TABLE ... ON COMMIT DROP) обязаны включать org_id первым столбцом индекса и условия JOIN.

Подавление «шумного соседа» (Noisy Neighbor Shield) на Shared Pod обеспечивается на двух уровнях. На уровне СУБД для интерактивной роли axioma_app задаются жёсткие лимиты ALTER ROLE axioma_app SET transaction_timeout = '15s' (транзакционный ограничитель PG 17+82), statement_timeout = '5s', idle_in_transaction_session_timeout = '10s'84, lock_timeout = '2s', temp_buffers = '16MB'85 и **temp_file_limit = '256MB'**86 (мгновенно прерывающий любой запрос, сбрасывающий временные файлы хэш-джойнов или сортировок свыше 256 МБ на диск), тогда как пакетный импорт выписок и отчётов маркетплейсов направляется в отдельный пул роли axioma_app_batch (pool_size = 8, statement_timeout = '60s', temp_file_limit = '1GB'). На уровне приложения aifina-server распределённый ограничитель PerOrgTokenBucket выделяет одной организации на общем поде не более 4 одновременных транзакций в OLTP-пуле и разбивает длинные импорты на идемпотентные пачки по 500 документов с fair-queuing планированием.

### 2.3. Протокол бесшовного онлайн-переезда организации (ModeMigration Online)

Для устранения малейшего окна двойной записи при переезде выросшей организации Shared Pod → Dedicated DB (по паттерну Shopify Shop Mover60 и Citus61) поверх детерминированного ядра [EXISTING SDK] ModeMigration (it7-bootstrap/1) вводится двухфазная эпохальная сцепка: глобальный маршрут и каноническая эпоха хранятся в таблице Control Plane [NEW/PROPOSED] cp_org_placement_registry, а каждый под и выделенная БД содержат локальную таблицу [NEW/PROPOSED] sys_org_local_epoch, проверяемую триггером fn_assert_org_write_admissible на каждой пишущей транзакции.

Фрагмент кода

sequenceDiagram
    autonumber
    participant App as "aifina-server (Router)"
    participant CP as "Control Plane (cp_org_placement_registry)"
    participant Src as "Source Shared Pod (epoch N)"
    participant Mig as "ModeMigration Orchestrator"
    participant Dst as "Target Dedicated DB (epoch N+1)"

    Mig->>Dst: "1. Provision schema and INSERT sys_org_local_epoch(epoch=N+1, write_fenced=TRUE)"
    Mig->>CP: "2. Set migration_state=BACKFILLING (active epoch stays N)"
    Mig->>Src: "3. Enable cdc_capture_on=TRUE into sys_migration_cdc_log + Open REPEATABLE READ tx"
    Mig->>Dst: "4. Stream base snapshot batches (preserve ULID, TemporalRepository, sys_audit_record)"
    loop Iterative Delta Catch-up with Zero Downtime
        App->>Src: "Live Read and Write traffic (axioma.placement_epoch=N)"
        Mig->>Src: "Read sys_migration_cdc_log where cdc_seq exceeds last_seq"
        Mig->>Dst: "Apply delta batch (DEFERRABLE FK) + Warm up projections"
    end
    Note over Mig,Dst: "CDC lag below 500 rows - Enter Short Cutover Fence (target 1.5 to 4.0 sec)"
    Mig->>Src: "5. BEGIN + pg_advisory_xact_lock(org_id) + Set write_fenced=TRUE (max wait 2s)"
    App--xSrc: "Concurrent Write gets SQLSTATE 55000 (AXIOMA_PLACEMENT_FENCED) and holds for retry"
    App->>Src: "Concurrent Read (OSV report) continues uninterrupted on MVCC snapshot"
    Mig->>Src: "6. Drain final CDC tail + Compute per-table SHA-256"
    Mig->>Dst: "7. Apply final tail + Rebuild touched projections + Verify SHA-256 and Sum(Dr)=Sum(Cr)"
    Mig->>Dst: "8. Set sys_org_local_epoch write_fenced=FALSE, active_epoch=N+1"
    Mig->>CP: "9. Atomic Cutover: target_dsn=Dst, placement_epoch=N+1, state=LIVE + NOTIFY"
    CP-->>App: "Invalidate L1 cache (epoch=N+1 routes to Dst)"
    App->>Dst: "10. Transparent retry of held Write commits on Dst (epoch=N+1)"
    Mig->>Src: "11. After 72h safety quarantine: batch DELETE stale rows + REPACK (CONCURRENTLY)"

Если на шаге 5 оркестратор не может получить транзакционный замок за 2 с или верификация контрольных сумм SHA-256 / баланса Σд = Σк на шаге 7 не укладывается в целевой бюджет окна заморозки (5 с), мигратор немедленно сбрасывает write_fenced = FALSE на исходном поде без переключения Control Plane (нулевой риск недоступности, аналогично откату cutover в Ghostferry60) и повторяет попытку на спокойном окне. При двусторонней миграции между разными контурами развёртывания **Cloud SaaS ↔ Local Server (On-Prem) ↔ Standalone Desktop SQLite** пакет .axmig (ModeMigration) дополняется тремя секциями [NEW/PROPOSED]: pii_vault_bundle (ключи KEK_org и строки pii_vault_*, перешифрованные под ключ целевого контура), vaulter_manifest_bundle (манифест и архивы первичных вложений из Vaulter с проверкой SHA-256) и authority_handoff_certificate (передача эстафеты RuntimeAuthority с инкрементом writer_epoch + 1 и необратимым переводом старого контура в ARCHIVED_MIGRATED).

### 2.4. Налоговая гигиена РФ: архитектурная защита легальных групп от признаков дробления бизнеса (ст. 86 НК РФ)

При проведении проверок налоговые органы истребуют у банков и операторов ЭДО/ТКС по ст. 86 НК РФ журналы подключений, сопоставляя IP-адреса, MAC-адреса/отпечатки устройств, телефоны и учётные записи подписантов в числе 17 характерных признаков взаимозависимости и искусственного дробления бизнеса88. Хотя само по себе совпадение IP-адреса или единой обслуживающей бухгалтерии не доказывает схему уклонения без совокупности иных факторов93, платформа AiFina 2.0 обязана исключить генерацию искусственных технических совпадений для легальных самостоятельных компаний.

Во-первых, для прямых интеграций с клиент-банками и отправки отчётности самостоятельных организаций запрещается маршрутизация запросов через единый общий облачный NAT-IP без правового титула представителя: подписание УКЭП и TLS-сессия в банк/ТКС выполняются либо напрямую с клиентского устройства директора/казначея соответствующего ИНН (Client-Direct Egress), либо через выделенный per-org egress-адрес/туннель клиента. Отправка с единого шлюза бухгалтерской фирмы (L0 Partner) разрешается только при наличии привязанной в cp_partner_engagement.mchd_registry_guid машиночитаемой доверенности (МЧД) и договора бухобслуживания, реквизиты которых штатно включаются в пакет ТКС уполномоченной бухгалтерии32. Во-вторых, пользовательская нумерация счетов, УПД, актов, ПКО/РКО и платёжных поручений полностью изолирована от общих последовательностей пода: каждая org_id ведёт независимую таблицу sys_doc_sequence (org_id, doc_type, fiscal_year, next_val, prefix). В-третьих, правило разделения полномочий [NEW/PROPOSED] sod.tax_hygiene.no_batch_cross_inn_sign в axioma_authz запрещает пакетное подписание платёжных поручений сразу по нескольким юрлицам одним кликом. В-четвёртых, модуль [NEW/PROPOSED] AI Tax Hygiene Advisor сигнализирует собственнику группы, если внутренний штатный сотрудник (не внешний аутсорсер по договору) управляет платежами нескольких компаний на спецрежимах с одного IP/устройства или если по blind-индексам HMAC(СНИЛС) выявляется массовое пересечение линейного персонала без оформления совместительства89.

## 3. Архитектура B2B2C Мультибухгалтерии и White-Label (Радар 500 клиентов, Tariffler, Handover)

### 3.1. Четырёхуровневая модель владения, конвейер участков и отзыв прав за 1 секунду

Взаимодействие аутсорсера и клиентов строится поверх единого идентификатора человека identity_id (FlexCRM Global Identity) без копирования сотен учётных записей бухгалтеров внутрь таблиц authz_user_role каждой из 500 клиентских БД:

Фрагмент кода

flowchart LR
    subgraph L0["L0: Partner Firm (cp_partner_firm)"]
        ST["Staff (identity_id) + staff_epoch"]
        PL["Client Pools (Retail, Ecom, Zero-Report)"]
        LN["Conveyor Lanes: lead | primary | payroll | tax"]
    end

    subgraph L1["L1: Client Account / Holding (cp_client_account)"]
        ENG["cp_partner_engagement (workspace_mode, engagement_epoch)"]
        OWN["Business Owner / Director (identity_id)"]
    end

    subgraph L2["L2: Legal Entities (core_organization = 1 INN)"]
        ORG1["LLC Romashka (OSNO 22%) - RSBU + MGMT"]
        ORG2["Sole Prop Petrov (USN + PSN) - RSBU + MGMT"]
    end

    subgraph L3["L3: Subdivisions / KPP / CFO"]
        KPP1["Branch KPP 770145001"]
        CFO1["Cost Center Marketplaces WB and Ozon"]
    end

    ST -->|"Assigned to"| PL
    ST -->|"Bound to"| LN
    PL -->|"Covers"| ENG
    ENG --> L1
    OWN -->|"Irrevocable Data Owner"| L1
    L1 --> ORG1
    L1 --> ORG2
    ORG1 --> KPP1
    ORG1 --> CFO1

Операционный конвейер внутри бухфирмы (обобщающий практику Кнопки, СБИС Saby Buhta и 1С:БО33) опирается на 4 стандартные роли конвейерных участков (conveyor_lane), компилируемые в AST-политики [EXISTING SDK] axioma_authz:

| **Участок (conveyor_lane)** | **Разрешённая зона ответственности в пуле клиентов** | **Жёсткие запреты (axioma_authz PDP + RLS + PII Vault)** |
| --- | --- | --- |
| **primary_operator** (Первичник) | Импорт и разнесение банковских выписок, разбор входящих ЭДО/OCR, контекстные запросы недостающих первичных документов у директора клиента47. | Запрет доступа к кадровым и зарплатным регистрам, чтению PII Vault сотрудников, закрытию периода, подписанию платежей и отправке отчётности. |
| **payroll_specialist** (Расчётчик ЗП и кадров) | Кадровые приказы, табели, расчёт ЗП, отпускных и больничных, формирование НДФЛ, РСВ и ЕФС-1, аудируемое чтение PII Vault (EMPLOYEE / GPH_CONTRACTOR с записью в authz_read_audit). | Запрет просмотра коммерческих договоров, торговой наценки, управленческого P&L и не-зарплатных банковских операций. |
| **tax_reviewer** (Налоговый ревьюер) | Верификация проверок AI Pre-Close Auditor, сборка уведомлений ЕНС к 25 числу, налоговых деклараций, подготовка квитанций и ответов на Требования ФНС/СФР31. | Запрет единоличного создания/редактирования первичных банковских реквизитов контрагентов и платёжных поручений (SoD). |
| **lead_accountant** (Ведущий бухгалтер пула) | Сквозной контроль качества учёта пула, установка замка периода (fin_period_lock), балансировка загрузки операторов и выпуск управленческой отчётности собственнику33. | Запрет отчуждения прав владельца L1 (owner_identity_id) и изменения тарифа self_pay без акцепта клиента. |

Режим совместной работы с командой самого клиента настраивается в cp_partner_engagement.workspace_mode по трём профилям44: COLLABORATIVE (директор и менеджеры клиента выставляют счета, загружают чеки/накладные и видят живые управленческие дашборды без права править проведённые бухгалтером регистры счетов RSBU), DIRECTOR_READONLY (клиент просматривает отчёты, сальдо ЕНС, задачи и акцептует платёжки в банк) и OUTSOURCER_ONLY (учёт полностью закрыт на стороне бухфирмы, клиент получает готовые отчёты и запросы первички).

Каскадный отзыв полномочий уволенного сотрудника бухфирмы во всех 500 клиентских базах за < 1 с (INV-PARTNER-REVOKE-1S) работает за счёт отказа от локальной материализации прав партнёра в клиентских БД и выполняется в три шага:

- При увольнении сотрудника в кабинете L0 транзакция Control Plane атомарно выставляет cp_partner_staff.status = 'TERMINATED' и увеличивает счётчик cp_partner_firm.staff_epoch = staff_epoch + 1, публикуя событие partner.staff.revoked в NATS / PG 19 LISTEN-NOTIFY1.

- Все узлы aifina-server инвалидируют локальный in-memory PartnerStaffEpochCache (проектный бюджет доставки сигнала 15–50 мс при жёстком локальном потолке свежести кэша 500 мс) и принудительно закрывают активные WebSocket/SSE-сессии уволенного identity_id.

- Любые временные делегирования authz_delegation, ранее выданные уволенным старшим бухгалтером младшим коллегам внутри 400–500 клиентских баз, мгновенно блокируются без единого SQL-запроса по базам: при вызове [EXISTING SDK] axioma_authz (can(), 2 мкс AOT) делегирование проверяет живые права делеганта (delegator_identity_id), которые на уровне in-memory PartnerStaffEpochCache немедленно возвращают DENY, а фоновый сборщик мусора лениво архивирует утратившие силу записи authz_delegation.

### 3.2. Межбазовая read-проекция Радар 500 клиентов (cp_partner_client_radar)

Чтобы таблица диспетчеризации по 500 клиентам открывалась без 500x межбазовых SQL-запросов, каждый под и выделенная БД при фиксации изменений в банке, ЭДО, зарплате, налогах или пре-клоуз аудиторе записывает в транзакционный sys_outbox компактный дельта-сигнал org.radar.signal.v1 (~900 байт, с коалесценцией до 1 пакета в 5 секунд на org_id при массовой загрузке документов). Инжестер Control Plane идемпотентно обновляет строку cp_partner_client_radar при условии монотонности гибридных логических часов source_hlc.

| **Блок Радара** | **Поля проекции cp_partner_client_radar** | **Источник сигнала и бизнес-правила расчёта срочности (urgency_score)** |
| --- | --- | --- |
| **Банк и сальдо ЕНС** | last_bank_sync_at, unreconciled_bank_cnt, draft_payments_cnt, ens_balance_kopecks | Дата последней выписки; число неразнесённых строк банка (жёлтый сигнал при отставании > 3 раб. дней); живое сальдо ЕНС (отрицательное сальдо поднимает приоритет строки в топ). |
| **Поток ЭДО / OCR / Клиент** | inbox_edo_unprocessed_cnt, ocr_review_cnt, awaiting_client_docs_cnt | Число непроведённых входящих УПД в ЭДО, сканов с уверенностью распознавания ниже порога автопроведения и открытых запросов недостающих документов у директора47. |
| **Зарплата и НДФЛ** | payroll_status, ndfl_1_22_status, ndfl_23_end_status | Конвейер ЗП (NONE / DRAFT / APPROVED / PAID) и статусы двух ежемесячных уведомлений ЕНС по НДФЛ (к 25 числу за период 1–22 и к 3 числу следующего месяца за период 23–конец месяца). |
| **Матрица дедлайнов 25 / 28** | next_25_deadline, reports_due_cnt, reports_accepted_cnt, worst_report_state, tax_to_pay_28_kopecks | Агрегат плана отчётности ФНС/СФР/Росстат по модели Контур.Экстерн43: ячейка подсвечивает наиболее проблемный статус из всех форм периода (REJECTED > NOT_STARTED > DRAFT > SENT > ACCEPTED) и сумму пополнения ЕНС к 28 числу. |
| **Требования ФНС и СФР** | open_reqs_cnt, unacked_receipt_reqs_cnt, min_receipt_days_left, min_reply_days_left | Два независимых счётчика рабочих дней по календарю .atcp согласно п. 3 ст. 80 НК РФ31: остаток дней из 6-дневного окна на приём/квитанцию по ТКС и остаток дней на отправку истребуемых документов/пояснений. |
| **Порог УСН 20 млн ₽ и ПСН** | tax_regime_code, ytd_usn_income_kopecks, usn_20m_threshold_bp, patent_min_days_to_expiry | Доля накопленного с начала года кассового дохода УСН к порогу освобождения от НДС **20 000 000 ₽** в базисных пунктах (7500 bp = 75% жёлтый радар, 9000 bp = 90% красный радар для выбора ставки НДС 5% / 7% / 22%14). |
| **AI Pre-Close и объём УХО** | preclose_light, preclose_blockers_cnt, mtd_uho_count | Светофор непрерывного централизованного аудита (GREEN / AMBER / RED: краснота счетов 41/10, незакрытые авансы 60.02/62.02, разрывы НДС) и счётчик хозяйственных операций УХО за месяц для биллинга услуг аутсорсера33. |

По расчётной оценке ёмкости 500 строк по ~420 байт занимают около 210 КБ и полностью помещаются в 27 страниц буферного кэша PostgreSQL 19 под покрывающим индексом (partner_id, is_archived, urgency_score DESC, org_id), обеспечивая выполнение выборки и сериализации полного экрана матрицы с кратным запасом внутри целевого SLA **p95 < 80 мс** без единого обращения к клиентским базам.

### 3.3. Партнёрский биллинг в Tariffler и бесконфликтный протокол Client Handover / Unlink

Схема монетизации канала бухфирм ложится напрямую на битемпоральные ревизии trf_assignment_revisions и ортогональные слоты [EXISTING SDK] Tariffler. Аккаунт бухфирмы L0 приобретает оптовый спонсорский пул (partner_wholesale_pool, включающий базовое число активных юрлиц со скидкой и помесячный биллинг сверхлимитных активных баз / пакетов OCR по модели СБИС и 1С:БО41). При взятии клиента на обслуживание слоты slot = 'plan' и slot = 'app:accounting' назначаются клиентскому аккаунту L1 с параметрами funding_mode = 'direct' и sponsor_account_id = L0_billing_account_id, потребляя единицу из FiniteGrants пула партнёра. Благодаря ортогональности слотов директор обслуживаемой фирмы L1 может параллельно привязать собственную карту и докупить отраслевые расширения (slot = 'conf:warehouse', slot = 'conf:consolidation', slot = 'addon:ai') с funding_mode = 'self_pay', разделяя счета за базовую бухгалтерию и внутреннюю автоматизацию бизнеса50.

Для устранения известной уязвимости партнёрской модели Xero, где плательщик-бухфирма способен годами не отдавать подписку уходящему клиенту5, в AiFina 2.0 действует закон INV-PARTNER-HANDOVER — односторонний протокол открепления (Client Handover / Unlink):

- Владелец бизнеса L1 (owner_identity_id либо подтверждённый УКЭП руководитель ИНН из ЕГРЮЛ) нажимает «Отозвать доступ бухгалтерской фирмы» (симметричная кнопка «Завершить обслуживание» доступна и директору бухфирмы L0).

- Транзакция Control Plane переводит cp_partner_engagement.status в 'TERMINATED', инкрементирует engagement_epoch (мгновенно гася все сессии сотрудников L0 за < 1 с) и закрывает спонсорские ревизии trf_assignment_revisions (funding_mode = 'direct', effective_to = now()), возвращая освободившийся слот в оптовый пул бухфирмы.

- В той же транзакции для всех затронутых org_id клиента открывается переходная ревизия funding_mode = 'self_pay' в режиме GRACE_RW сроком на **14 календарных дней** (grace_until = now() + 14 days), дающая бизнесу бесперебойную работу на чтение и запись для самостоятельной оплаты тарифа либо ввода инвайт-кода новой бухфирмы L0_new. По истечении 14 дней без оплаты база переходит в этичный режим READ_ONLY_EXPIRED (INV-BILL-2: чтение, печать и полный экспорт ModeMigration доступны бессрочно).

- Кастомный бренд бухфирмы снимается с интерфейса клиента в пользу стандартной темы AiFina, тогда как все исторические проводки, комментарии к задачам и записи в sys_audit_record, созданные сотрудниками прежней бухфирмы, остаются в базе клиента неизменными.

### 3.4. Движок White-Label: кастомный домен, валидируемый DTCG 2025.10 и Typst PDF

Брендирование партнёра реализуется на базе дизайн-системы [EXISTING SDK] axioma_ui, расширяемой компилятором тем [NEW/PROPOSED] BrandTokenResolver. Партнёр привязывает собственный поддомен (например, buh.partner.ru по CNAME), для которого граничный прокси выпускает TLS-сертификат, разрешает partner_id по заголовку Host до рендеринга экрана входа и активирует корпоративный OIDC/SAML SSO для сотрудников бухфирмы с привязкой к identity_id.

Цветовые и типографические переопределения принимаются строго в формате стабильной спецификации **Design Tokens Community Group 2025.10** (Format, Color и Resolver модули)8. В файле .resolver.json массив resolutionOrder9 жёстко выстроен в четыре последовательных шага: (1) axioma_foundation → (2) modifier: theme (light / dark) → (3) modifier: partner_brand → **(4) axioma_protected_invariants**. Поскольку в спецификации DTCG Resolver 2025.10 более поздние элементы resolutionOrder гарантированно перекрывают более ранние9, партнёрский пакет не способен перезаписать семантические токены критических ошибок (color.semantic.danger), красного сторно (color.accounting.storno), просроченных требований ФНС и статусов светофора. Дополнительно при загрузке бренд-пакета валидатор переводит все цвета в перцептивное пространство oklch ([Lightness, Chroma, Hue])8, отклоняет акцентные цвета бренда, попадающие в сектор красного сторно (Chroma > 0.12 при Hue в диапазоне 15..42 градусов), и проверяет контрастность по **WCAG AA** (>= 4.5:1 для текста и >= 3.0:1 для UI-элементов) во всех комбинациях тем light / dark97.

Генерация брендированных управленческих PDF-пакетов для собственников (P&L, Cash Flow, Акт/Журнал оказанных бухуслуг) выполняется встроенным компилятором **Typst**, подключённым как нативная Rust FFI библиотека (что устраняет 5–100 мс накладных расходов запуска CLI и сканирования системных шрифтов и обеспечивает миллисекундную генерацию доступных документов стандарта PDF/UA-111). Проверенный JSON бренд-токенов и данные отчёта передаются в неизменяемый шаблон .typ строго через системный словарь sys.inputs (#let brand = json(bytes(sys.inputs.brand)))10, исключая инъекцию разметки, при этом официальные машиночитаемые бланки КНД ФНС/СФР и УПД всегда рендерятся без партнёрского брендирования.

## 4. Управленческая консолидация Холдинга и математика элиминации 5 типов ВГО (вкл. асимметричный НДС и НПЗ)

### 4.1. Периметр группы, неприкосновенность RSBU и виртуальный контур Elimination_Entity

Фундаментальный закон модуля консолидации (Phase 12) — **INV-CONSOL-RSBU-IMMUTABLE**: сборка отчётности группы никогда не создаёт и не изменяет проводки в книгах юридического и налогового учёта book = 'RSBU' отдельных ООО и ИП. Периметр консолидации [NEW/PROPOSED] grp_perimeter объединяет произвольный набор юрлиц и ИП (как классических дочерних обществ по долям владения в grp_ownership_share, так и сестринских компаний/ИП под общим контролем одного бенефициара L1), задавая функциональную валюту группы (по умолчанию RUB) и создавая выделенную системную организацию **Elimination_Entity** (org_kind = 'VIRTUAL_ELIMINATION'), аналогичную Elimination Subsidiary в NetSuite OneWorld и консолидирующей организации в 1С:УХ12. На уровне БД для Elimination_Entity запрещены ИНН, банковские счета, складские остатки и первичные документы: в неё записываются только сбалансированные консолидационные проводки (book = 'MGMT_ELIM', Σд = Σк). Любой консолидированный отчёт (Баланс, P&L, Cash Flow) вычисляется линейной суммой трансформированных книг MGMT реальных участников периметра и книги MGMT_ELIM виртуального контура.

### 4.2. Алгоритм сверки Intercompany Matching (ICMR) и закрытие транзитных разрывов

В развитие архитектуры SAP S/4HANA ICMR54 сверка внутригрупповых операций работает непрерывно в четыре последовательных шага:

- **Автомаркировка при проведении:** если ИНН контрагента документа входит в активный grp_perimeter, ядро проведения автоматически заполняет в строках fin_journal_line ссылку ic_partner_org_id, нормализованный ключ договора ic_contract_norm и класс потока ic_flow_class12.

- **Проход 1 (Точная и НДС-асимметричная склейка документов):** сопоставляет зеркальные проводки пары (Seller A, Buyer B) внутри периода по ключу (ic_contract_norm, doc_number_norm, doc_date ± 5 дней) и валовой сумме договора с НДС (допуск округления копеек <= 0.05 ₽). Если валовые суммы равны, но у A выделен НДС 22%, а у B на спецрежиме вся сумма отнесена на актив/расход без счёта 19, паре присваивается статус MATCHED_ASYMMETRIC_VAT.

- **Проход 2 (Автоматическое закрытие денег в пути Cash in Transit, счёт 57.VGO_CIT):** если плательщик A списал средства с р/с в адрес участника группы B в окне [T_close - 5 дней, T_close], а в выписке B зачисление датировано [T_close + 1 день, T_close + 5 дней] (межбанковский вечерний/выходной переход через конец квартала), паре присваивается TIMING_CASH_TRANSIT. Движок формирует в Elimination_Entity на дату T_close (с автоматическим сторно на T_close + 1 день) проводку конструктивного получения денег в пути Дт 57.VGO_CIT / Кт <Счёт расчётов ВГО у B>, после чего взаимные расчёты A и B схлопываются в ноль без провала денежной позиции группы.

- **Проход 3 (Автоматическое закрытие товаров в пути Goods in Transit, счёт 45.VGO_GIT):** если продавец A отгрузил партию в конце месяца (признав выручку и списав внешнюю себестоимость ![](images/Архитектура Мультиарендности и Консолидации AiFina/image26.png)), а склад покупателя B принял её в следующем месяце, Elimination_Entity на T_close восстанавливает на балансе группы запасы в пути по чистой внешней себестоимости (Дт 45.VGO_GIT = C_ext), сторнирует внутригрупповую выручку и дебиторку A, а предъявленный невозмещаемый НДС (если применимо) переносит на налоговый расход ВГО.

### 4.3. Математическая модель и проводки элиминации 5 классов ВГО

#### Класс 1. Внутригрупповая выручка и услуги при асимметричном НДС РФ (ОСНО 22% против УСН 5%/7%/6% и ПСН)

С 2026 года плательщики на общем режиме применяют ставку НДС 22%, тогда как компании и ИП группы на УСН (освобождённые от НДС до порога 20 млн ₽ либо выбравшие специальные ставки 5% или 7% без права вычета входного НДС) и ПСН не принимают входящий НДС к вычету, капитализируя его в стоимость услуг или запасов в своём учёте RSBU14. Когда ООО A (ОСНО) выставляет акт внутригрупповых услуг участнику B (УСН без вычета НДС) на валовую сумму 122 ₽ (в том числе НДС 22 ₽), в RSBU продавца A признана чистая выручка 100 ₽ и внешний долг перед ФНС Кт 68.02 = 22 ₽, тогда как в RSBU покупателя B признан расход 26/44 = 122 ₽.

Для группы как единого экономического субъекта эти 22 ₽ являются реальным безвозвратным оттоком в федеральный бюджет (налоговыми потерями структуры владения), который в консолидированной отчётности по принципам МСФО не может капитализироваться в активы и должен прозрачно отражаться расходом периода15. В Elimination_Entity выполняются две проводки: схлопывание задолженности Дт 60.VGO = 122 ₽ / Кт 62.VGO = 122 ₽ и элиминация оборота с выделением налогового трения в отдельную строку управленческого P&L **91.02.VGO_VAT («Потери на невозмещаемом НДС по ВГО»)**: Дт 90.01 = 100 ₽ + Дт 91.02.VGO_VAT = 22 ₽ / Кт 26/44 = 122 ₽. Консолидированный Баланс сходится до копейки: внешнее обязательство перед бюджетом (Кт 68.02 = 22 ₽) уравновешено уменьшением прибыли группы на -22 ₽ по статье 91.02.VGO_VAT100. В зеркальной ситуации (исполнитель на УСН 5% выставляет 105 ₽ заказчику на ОСНО 22%, принимающему 5 ₽ к вычету на счёт 19) налоговых потерь у группы не возникает вовсе: в бюджете группы +5 ₽ начисления и -5 ₽ вычета дают 0 ₽, а оборот элиминируется в сумме 100 ₽.

#### Класс 2. Нереализованная прибыль в остатках запасов (НПЗ) на собственных складах и FBO маркетплейсов

Когда Торговый дом группы A продаёт партию товара Селлеру группы B с внутренней наценкой ![](images/Архитектура Мультиарендности и Консолидации AiFina/image11.png) (так что цена передачи без НДС равна ![](images/Архитектура Мультиарендности и Консолидации AiFina/image29.png)) плюс невозмещаемый у покупателя НДС ![](images/Архитектура Мультиарендности и Консолидации AiFina/image22.png), и на конец периода доля партии ![](images/Архитектура Мультиарендности и Консолидации AiFina/image34.png) остаётся нереализованной внешним покупателям на складе 41 либо складе комиссионера FBO Wildberries/Ozon (45.FBO), оценка остатка запасов в консолидированном Балансе обязана равняться чистой внешней себестоимости ![](images/Архитектура Мультиарендности и Консолидации AiFina/image7.png)12. Движок AiFina рассчитывает нереализованную прибыль в запасах основным партионным FIFO-методом по таблице grp_inventory_ic_lot (метод сообщённой себестоимости) либо резервным методом фактической рентабельности пары ![](images/Архитектура Мультиарендности и Консолидации AiFina/image19.png) при обезличенном учёте по средней36:

![](images/Архитектура Мультиарендности и Консолидации AiFina/image32.png)

В числовом примере из задания (Торговый дом продал Селлеру партию с наценкой 40%, на конец месяца 35% партии лежит на FBO WB): пусть внешняя закупочная стоимость партии составила 1 000 000 ₽, тогда внутренняя цена передачи без НДС равна 1 400 000 ₽ (доля маржи в цене ![](images/Архитектура Мультиарендности и Консолидации AiFina/image30.png)), учётный остаток 35% партии у Селлера равен 490 000 ₽, а нереализованная прибыль составляет 0.35 × 400 000 ₽ = 140 000 ₽. В Elimination_Entity проводятся: элиминация оборота Дт 90.01 = 1 400 000 ₽ / Кт 90.02 = 1 400 000 ₽ и исключение НПЗ Дт 90.02 = 140 000 ₽ / Кт 45.VGO_URP = 140 000 ₽ (при наличии невозмещаемого НДС ![](images/Архитектура Мультиарендности и Консолидации AiFina/image21.png) предварительно выполняется проводка расщепления НДС Дт 91.02.VGO_VAT = V_ic / Кт 90.02 = (1 - θ)V_ic + Кт 45.VGO_ADJ = θV_ic100). В результате остаток запасов на FBO WB в Балансе группы снижается с 490 000 ₽ ровно до внешней себестоимости 350 000 ₽ (35% от 1 000 000 ₽).

#### Класс 3. Внутригрупповые займы, кэш-пулинг и начисленные проценты

Взаимное тело займов и овердрафтов кэш-пулинга элиминируется проводкой Дт 66.03 / 67.03 / Кт 58.03, начисленные к уплате проценты — Дт 66.04 / 67.04 / Кт 76.03.VGO, а процентные доходы и расходы — Дт 91.01.VGO_INT / Кт 91.02.VGO_INT13 (при капитализации процентов заёмщиком в стоимость инвестиционного актива на счёте 08 по ФСБУ 26/2020102 кредит идёт на контрсчёт 08.VGO_INT с исключением внутренней процентной составляющей из последующей амортизации). Все внутригрупповые движения тела займов и процентов исключаются из консолидированного отчёта Cash Flow.

#### Класс 4. Внутригрупповая аренда и развязка асимметрии ППА / ОА по ФСБУ 25/2018

Когда балансодержатель здания A классифицирует внутригрупповую аренду как операционную (оставляя объект на счетах 01 / 02, начисляя амортизацию ![](images/Архитектура Мультиарендности и Консолидации AiFina/image20.png) и равномерный арендный доход ![](images/Архитектура Мультиарендности и Консолидации AiFina/image18.png)), а арендатор группы B обязан по ФСБУ 25/2018 отразить Право пользования активом (01.ППА, 02.ППА) и дисконтированное Обязательство по аренде (76.ОА) с начислением амортизации ППА ![](images/Архитектура Мультиарендности и Консолидации AiFina/image23.png) и процентов ![](images/Архитектура Мультиарендности и Консолидации AiFina/image25.png)103, в консолидированном Балансе искусственные ППА и ОА должны быть полностью обнулены с сохранением только реального объекта ОС и его амортизации ![](images/Архитектура Мультиарендности и Консолидации AiFina/image20.png). На каждую отчётную дату Elimination_Entity дебетует 76.ОА (остаток обязательства ![](images/Архитектура Мультиарендности и Консолидации AiFina/image24.png)), 02.ППА (накопленный износ ППА ![](images/Архитектура Мультиарендности и Консолидации AiFina/image27.png)) и 90.01 / 91.01 (арендную выручку ![](images/Архитектура Мультиарендности и Консолидации AiFina/image18.png)), кредитует 01.ППА (первоначальную оценку ППА ![](images/Архитектура Мультиарендности и Консолидации AiFina/image28.png)), 20/26/44 (![](images/Архитектура Мультиарендности и Консолидации AiFina/image23.png)) и 91.02 (![](images/Архитектура Мультиарендности и Консолидации AiFina/image25.png)), а накопленную за прошлые годы временную разницу ![](images/Архитектура Мультиарендности и Консолидации AiFina/image35.png) относит на входящую нераспределённую прибыль 84.VGO_LEASE100.

#### Класс 5. Внутригрупповые дивиденды, неконтролирующая доля (NCI) и трансляция валют (IAS 21 CTA)

Для зарубежных компаний периметра с отличной функциональной валютой перед элиминацией выполняется пересчёт регистров MGMT в валюту группы по МСФО (IAS) 21: монетарные и немонетарные активы и обязательства переводятся по курсу закрытия ![](images/Архитектура Мультиарендности и Консолидации AiFina/image9.png), исторический капитал — по курсу даты приобретения/учреждения ![](images/Архитектура Мультиарендности и Консолидации AiFina/image12.png), статьи доходов и расходов — по курсу даты операции ![](images/Архитектура Мультиарендности и Консолидации AiFina/image8.png) (или среднему курсу периода ![](images/Архитектура Мультиарендности и Консолидации AiFina/image16.png)), объявленные дивиденды — по спот-курсу даты объявления ![](images/Архитектура Мультиарендности и Консолидации AiFina/image14.png)100. Возникающая трансляционная разница автоматически начисляется на счёт капитала **83.CTA (Резерв пересчёта иностранной деятельности)**:

![](images/Архитектура Мультиарендности и Консолидации AiFina/image17.png)

Из матрицы прямого участия ![](images/Архитектура Мультиарендности и Консолидации AiFina/image15.png) вычисляется вектор эффективного владения группы ![](images/Архитектура Мультиарендности и Консолидации AiFina/image31.png) и доля неконтролирующих участников ![](images/Архитектура Мультиарендности и Консолидации AiFina/image5.png). Объявленные внутри группы дивиденды ![](images/Архитектура Мультиарендности и Консолидации AiFina/image10.png) элиминируются проводкой Дт 91.01.VGO_DIV (![](images/Архитектура Мультиарендности и Консолидации AiFina/image6.png)) + Дт 84.NCI (![](images/Архитектура Мультиарендности и Консолидации AiFina/image3.png)) / Кт 84.DIV_DECLARED (![](images/Архитектура Мультиарендности и Консолидации AiFina/image10.png)) (невыплаченный остаток внутри группы схлопывается Дт 75.02.VGO / Кт 76.03.VGO, а удержанный в бюджет налог на дивиденды остаётся внешним налоговым расходом группы 99.WHT)12. На завершающем шаге доля меньшинства ![](images/Архитектура Мультиарендности и Консолидации AiFina/image4.png) выделяется из очищенной от upstream-НПЗ чистой прибыли дочернего общества (Дт 99.NCI / Кт 84.NCI) и из прироста резерва валютной трансляции (Дт 83.CTA / Кт 84.NCI на величину ![](images/Архитектура Мультиарендности и Консолидации AiFina/image2.png))100.

| **Класс ВГО** | **Ключевые счета Дебета в MGMT_ELIM** | **Ключевые счета Кредита в MGMT_ELIM** | **Особый инвариант РФ / МСФО** |
| --- | --- | --- | --- |
| **1. Услуги / Выручка + НДС** | 60.VGO; 90.01 + 91.02.VGO_VAT | 62.VGO; 20/26/44 | Невозмещаемый НДС 22% при продаже на УСН 5%/7%/6% выделяется в явный налоговый расход группы 91.02.VGO_VAT14. |
| **2. Запасы и НПЗ (URP)** | 90.01; 91.02.VGO_VAT; 90.02 (URP) | 90.02; 41/45.VGO_ADJ (НДС); 41/45.VGO_URP | Остаток на складе и FBO WB доводится строго до внешней себестоимости группы ![](images/Архитектура Мультиарендности и Консолидации AiFina/image7.png)12. |
| **3. Займы и проценты** | 66.03 / 67.03; 66.04; 91.01.VGO_INT | 58.03; 76.03.VGO; 91.02.VGO_INT (08.VGO_INT) | Исключение потоков тела займа и кэш-пулинга из консолидированного Cash Flow. |
| **4. Аренда ФСБУ 25/2018** | 76.ОА; 02.ППА; 90.01 / 91.01; 84.VGO_LEASE | 01.ППА; 20/26/44 (аморт. ППА); 91.02 (% ОА) | Обнуление ППА и ОА арендатора с сохранением только физической амортизации ОС арендодателя100. |
| **5. Дивиденды, NCI, CTA** | 91.01.VGO_DIV; 84.NCI; 99.NCI; 83.CTA | 84.DIV_DECLARED; 84.NCI | Пересчёт баланса по курсу закрытия, P&L по транзакционному/среднему курсу и аллокация доли ![](images/Архитектура Мультиарендности и Консолидации AiFina/image4.png) в NCI100. |

## 5. PII Vault (152-ФЗ vs Append-Only Ledger), закрытие OQ-3 (sqlite3mc vs SQLCipher) и Auto-Update

### 5.1. Архитектура PII Vault (C-16 / DF-14): 152-ФЗ против неизменяемой Главной книги

Ч. 4 ст. 21 Закона № 152-ФЗ предписывает уничтожить персональные данные в течение 30 дней по достижении цели обработки или отзыве согласия (а по соискателям при отказе в приёме — за 30 дней), если обязанность дальнейшего хранения не возложена федеральным законом16. Вместе с тем ст. 23 НК РФ и ст. 29 Закона № 402-ФЗ обязывают хранить первичные учётные документы и регистры не менее 5 лет после отчётного года (по основным средствам — 5 лет после списания, по переносимым убыткам ст. 283 НК РФ — весь срок переноса, по карточкам учёта страховых взносов — 6 лет по Приказу Росархива № 236), а ст. 22.1 Закона № 125-ФЗ устанавливает срок хранения кадровых документов и лицевых счетов работников **50 лет** (созданных с 2003 г.) и **75 лет** (созданных до 2003 г.)17. При этом в append-only ядре erp-sdk любая операция UPDATE или DELETE над fin_journal_line и sys_audit_record разрушила бы криптографическую целостность Главной книги.

Конфликт устраняется инвариантом **INV-PII-ZERO-LEDGER**: во всех таблицах проводок (fin_journal_line), налоговых расчётов, аудита (sys_audit_record) и диалогов ИИ (ai_turn) ссылки party_id и person_id на физических лиц (сотрудников, исполнителей ГПХ/НПД, клиентов B2C, контактных лиц и личные паспортные/домашние реквизиты ИП) хранят исключительно непрозрачный суррогатный ключ **subject_ulid** (prs_01J9...), а синхронный фильтр отклоняет запись сырых ФИО/СНИЛС/паспортов в поле memo. Сами персональные данные изолированы в таблицах [NEW/PROPOSED] pii_vault_*: карточка каждого субъекта шифруется индивидуальным случайным 256-битным ключом DEK_subject по схеме **XChaCha20-Poly1305** (192-bit nonce, `AAD = org_id |

| ':' |

| subject_ulid |

| ':' |

| kek_version), а DEK_subjectоборачивается ключом организацииKEK_org. Для точного B-Tree поиска по ИНН физлица, СНИЛС, телефону и email без расшифровки всей таблицы от KEK_orgчерезHKDF-SHA256выводится отдельный ключBIK_org, формирующий детерминированные дайджесты HMAC-SHA256(BIK_org, canonical_value)в таблицеpii_vault_blind_index`.

Фрагмент кода

stateDiagram-v2
    [*] --> ACTIVE: "Create subject_ulid and generate random DEK_subject"
    ACTIVE --> RETENTION_LOCKED: "Consent withdrawn or employee dismissed while statutory hold is active"
    ACTIVE --> CRYPTO_SHREDDED: "Candidate rejected (30d) or consent withdrawn with zero statutory holds"
    RETENTION_LOCKED --> RETENTION_LOCKED: "Litigation or Tax Audit Hold added (extends retention_until)"
    RETENTION_LOCKED --> CRYPTO_SHREDDED: "Daily daemon finds current date past max(retention_until)"
    CRYPTO_SHREDDED --> [*]: "DEK_subject and Blind Indexes wiped, RKNo.179 Act kept min 3 years"

Горизонт удержания ключа субъекта ![](images/Архитектура Мультиарендности и Консолидации AiFina/image1.png) рассчитывается по всем активным основаниям в pii_vault_retention_hold:

![](images/Архитектура Мультиарендности и Консолидации AiFina/image33.png)

При отзыве согласия бывшим сотрудником до истечения 50-летнего кадрового срока субъект переводится в RETENTION_LOCKED: доступ операционных модулей, рассылок и ИИ-агентов к его ПДн прекращается немедленно, сохраняя расшифровку исключительно для регламентных архивных справок СФР/ФНС под аудируемым разрешением pii.statutory_archive.read (authz_read_audit). При наступлении даты retention_until(s) (или в 30-дневный срок при отсутствии законных удержаний16) демон выполняет процедуру **крипто-шреддинга** в три шага:

- В строке pii_vault_subject поля wrapped_dek, nonce_24b и encrypted_payload затираются (NULL), а статус меняется на 'CRYPTO_SHREDDED' (восстановление шифротекста даже на старых архивных лентах становится математически невозможным).

- Из таблицы pii_vault_blind_index физически удаляются все HMAC-индексы данного subject_ulid, исключая словарный перебор конечного пространства 11-значных номеров СНИЛС при компрометации BIK_org.

- В таблицу pii_destruction_act записывается неизменяемый подписанный **Акт об уничтожении ПДн** с хэшем уничтоженного ключа и выгрузкой события ИСПДн (без самих ПДн внутри акта), хранимый **не менее 3 лет** согласно п. 8 Требований, утв. Приказом Роскомнадзора от 28.10.2022 № 17918. В Главной книге и sys_audit_record не выполняется ни одного UPDATE / DELETE.

### 5.2. Закрытие OQ-3 (C-17 / DF-15): инженерный аудит sqlite3mc против SQLCipher

Сравнительный анализ двух открытых движков шифрования SQLite для стека Dart ^3.13.0 + Flutter 3.47.3 + package:sqlite3 ^3.5 (dart:ffi Native Assets)19:

| **Критерий** | **SQLite3 Multiple Ciphers (sqlite3mc)** | **Zetetic SQLCipher (Community Edition)** | **Архитектурное следствие для AiFina 2.0** |
| --- | --- | --- | --- |
| **Лицензия и нативные зависимости** | **MIT License**, 0 внешних криптобиблиотек (самодостаточный C-код)20. | BSD-3-Clause, но **требует сборки и поставки OpenSSL** на Windows и Linux (CommonCrypto на Apple)19. | Выбор sqlite3mc избавляет десктопный клиент от динамической линковки libcrypto и экстренных пересборок при CVE в OpenSSL. |
| **Поддержка в package:sqlite3 ^3.5** | Штатный флаг source: sqlite3mc в pubspec.yaml, бинарники со **SLSA Level 3** аттестацией и CycloneDX SBOM, плюс поддержка WebAssembly19. | Штатный флаг source: sqlcipher, но отсутствует Web-сборка и требовалась ручная обвязка фреймворков при миграции v2→v3109. | sqlite3mc даёт единый воспроизводимый пайплайн поставки для Windows, macOS, Linux и Web. |
| **Алгоритмы страниц и KDF** | Современные AEAD-шифры: **sqleet ChaCha20-Poly1305 (chacha20)**, AES-256-GCM, AEGIS-256 + нативный **Argon2id (PRAGMA kdf = 1)** + случайные nonces на страницу21. | Только AES-256-CBC + HMAC-SHA512 и PBKDF221. | ChaCha20-Poly1305 обеспечивает высокую скорость на любых архитектурах (даже без аппаратного AES-NI)21; при необходимости sqlite3mc читает и базы SQLCipher v4 (cipher='sqlcipher'; legacy=4)109. |
| **Работа с WAL, Temp и VACUUM INTO** | Шифрует основную БД, -wal и временные таблицы (SQLITE_TEMP_STORE=2/3, с v2.6.0), меняет ключ в WAL (с v2.4.0) и пишет зашифрованные копии через штатный VACUUM INTO 'file:...?key=...'21. | Шифрует БД и -wal, для перешифровки/копирования требует проприетарный sqlcipher_export()28. | В sqlite3mc стандартная команда VACUUM INTO формирует целостный однофайловый зашифрованный бэкап без появления открытого текста на диске26. |
| **Совместимость с Litestream v0.5** | Несовместим напрямую (зашифрованы кадры и контрольные суммы WAL). | Хотя миграционный FAQ v0.5 вскользь упоминает SQLCipher27, Litestream v0.5 собран на pure-Go modernc.org/sqlite без криптокодеков, а issue #177 закрыт автором как **wontfix** (sync error: file is not a database)27. | Прямая натравка Litestream v0.5 на постранично зашифрованный SQLite невозможна; стратегии бэкапа Standalone и On-Prem разводятся явно. |

**Утверждённая спецификация шифрования и резервного копирования (OQ-3):** в Standalone Desktop утверждается **sqlite3mc** (hooks: user_defines: sqlite3: source: sqlite3mc) со схемой PRAGMA cipher = 'chacha20'; PRAGMA temp_store = MEMORY; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; и обязательным вызовом sqlite3_shutdown() при завершении процесса19. Сама база шифруется случайным 256-битным сырым мастер-ключом DMK (PRAGMA hexkey = '<64_hex>')21, а рядом с файлом БД сохраняется манифест <db>.aifina.keystore, содержащий резервную копию 16-байтной cipher_salt (защита от повреждения заголовка страницы 1 по рекомендации документации sqlite3mc25) и два криптослота обёртки DMK. Первый слот запечатывает DMK в нативном системном хранилище ОС — **Windows DPAPI (CryptProtectData / CryptUnprotectData)**116, **macOS Keychain (SecItemAdd)**116 или **Linux Secret Service (libsecret-1)**116 — для мгновенного старта на доверенном рабочем месте. Второй слот оборачивает тот же DMK ключом, выведенным через **Argon2id (m = 65536 KiB, t = 3, p = 4)** из 24-словного аварийного Recovery-ключа владельца, распечатываемого при создании базы для гарантированного восстановления данных при гибели материнской платы или профиля ОС (INV-BILL-2).

Резервное копирование в Standalone Desktop (включая Windows, которая официально не поддерживается в Litestream v0.571) выполняется планировщиком ядра через неблокирующий снимок **VACUUM INTO 'file:<staging>/backup_<ulid>.aifina?cipher=chacha20&hexkey=...'**25 с выгрузкой зашифрованного снимка в Vaulter / S3 (файловое копирование .aifina и -wal средствами ОС запрещено114). В контуре Local Server (On-Prem) основным решением для рабочих групп свыше 3 пользователей является локальный **PostgreSQL 19**; если же малый сервер на Linux/macOS использует SQLite со стримингом LTX-реплик через **Litestream v0.5**27, сервер при старте проверяет наличие полнодискового шифрования раздела ОС (LUKS2 / dm-crypt или FileVault) и держит включённым внутрибазовый PII Vault (XChaCha20-Poly1305), отдавая Litestream валидные заголовки WAL-кадров с TLS-доставкой в S3/SSE-KMS и ежесуточным архивом VACUUM INTO под sqlite3mc. При отсутствии шифрования диска ОС сервер принудительно включает sqlite3mc на файле БД и переключает бэкап с Litestream на расписание VACUUM INTO.

### 5.3. Системная блокировка NFS / SMB / Cloud-Sync папок до открытия SQLite

Работа с SQLite WAL на сетевых файловых системах (NFS, SMB/CIFS, WebDAV) или в каталогах облачных синхронизаторов (OneDrive, Dropbox, Яндекс.Диск, iCloud Drive) неизбежно приводит к разрушению БД из-за ненадёжности сетевых файловых блокировок, отсутствия когерентной разделяемой памяти для -shm и асинхронной перезаписи пар файлов .db / -wal121. Модуль [NEW/PROPOSED] StorageSafetyGate выполняет проверку на уровне системных вызовов ОС через dart:ffi **строго до** вызова sqlite3_open_v2:

| **Операционная система** | **Системный вызов / ядерный API** | **Отклоняемые константы, флаги и признаки облачной синхронизации** |
| --- | --- | --- |
| **Windows 10/11+** | GetFinalPathNameByHandleW, GetFileInformationByHandleEx(..., FileRemoteProtocolInfo) (kernel32.dll)23, CfGetPlaceholderStateFromAttributeTag (CldApi.dll)24 | Любой UNC-путь \\server\share, наличие структуры удалённого протокола SMB/WebDAV в FileRemoteProtocolInfo23, состояние Cloud Files API отличное от CF_PLACEHOLDER_STATE_NO_STATES или reparse-теги IO_REPARSE_TAG_CLOUD (0x9000001A .. 0x9000601A в winnt.h) на файле или любом родительском каталоге (покрывает OneDrive, iCloud, Dropbox и все CFAPI-клиенты)24. |
| **Linux** | realpath(3), statfs(2) (libc, константы <linux/magic.h>)22 | Совпадение statfs.f_type с NFS_SUPER_MAGIC (0x6969), SMB2_MAGIC_NUMBER (0xFE534D42), CIFS_MAGIC_NUMBER (0xFF534D42), CODA_SUPER_MAGIC (0x73757245), AFS_SUPER_MAGIC (0x5346414F) или FUSE_SUPER_MAGIC (отсекает монтирования davfs2 Яндекс.Диска127, rclone mount, sshfs)22. |
| **macOS** | realpath(3), statfs64(2), NSURL resourceValuesForKeys130 | Отсутствие локального флага (f_flags & MNT_LOCAL) == 0130, сетевые типы smbfs / nfs / webdav / afpfs, ключ NSURLIsUbiquitousItemKey == true (iCloud Drive)130 либо размещение внутри системного дерева провайдеров ~/Library/CloudStorage/. |

Поскольку классические синхронизаторы без драйвера CFAPI (например, старые десктопные сборки Яндекс.Диска или Dropbox при настройке через обычные папки и симлинки131) синхронизируют обычные локальные каталоги NTFS/ext4, а единый публичный стандарт их скрытых маркерных файлов вендорами не гарантируется, StorageSafetyGate реализует последовательный 4-шаговый барьер:

- Канонизация полного пути (realpath / GetFinalPathNameByHandleW) для пресечения обхода через символические ссылки и NTFS-junction на облачную папку131.

- Ядровая проверка локальности тома и CFAPI reparse-тегов по таблице выше22.

- Рекурсивное сканирование родительских директорий вверх до корня раздела на эвристический список служебных директорий/маркеров классических клиентов синхронизации (.dropbox, .stfolder, ._sync_*.db и сигнатуры клиента Яндекс.Диска, подлежащие верификации по актуальным сборкам Windows/macOS/Linux в карточке Phase 01) и канонических путей облачных папок профиля пользователя (Yandex.Disk*, OneDrive*, Dropbox*).

- Неблокирующий эксклюзивный системный захват файла-сторожа <db>.aifina.lock (LockFileEx с LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY на Windows; flock(LOCK_EX | LOCK_NB) на POSIX) плюс установка PRAGMA locking_mode = EXCLUSIVE; на соединении SQLite, исключающие открытие базы вторым процессом.

### 5.4. Подписанный Auto-Update десктопного клиента поверх 4-ролевого Ed25519 TUF

Обновление бинарного дистрибутива Standalone Desktop строится поверх уже реализованного в ядре 4-ролевого Ed25519 клиента [EXISTING SDK] axioma_regcontent, строго реализующего спецификацию **The Update Framework (TUF)**69. Доверенный корень root.json (офлайн-ключи с порогом подписи 2 из 3 и поддержкой безопасного обхода цепочки ротаций N+1.root.json70) зашит в клиент; офлайн-роль targets.json делегирует подписание сборок платформенным релизным ролям (desktop/win-x64, desktop/macos-universal, desktop/linux-x64) со связкой со SLSA build provenance70; онлайн-роль snapshot.json фиксирует согласованные версии метаданных против mix-and-match атак69, а короткоживущий timestamp.json (срок истечения 24 часа) защищает от freeze-атак70.

Фоновый воркер скачивает и верифицирует длину и SHA-256 нового релиза в изолированный каталог staging/, никогда не прерывая открытую транзакцию SQLite70. Переключение версии выполняется только при перезапуске или закрытии окна: приложение выполняет PRAGMA wal_checkpoint(TRUNCATE);, вызывает sqlite3_shutdown(), освобождает <db>.aifina.lock и передаёт управление легковесному загрузчику aifina-launcher, переключающему атомарный указатель активной версии на неизменяемый каталог app-<new_semver>/. Если новый бинарник при первом старте не выставляет сигнал успешной инициализации БД в течение 15 секунд, загрузчик автоматически возвращает указатель на предыдущий рабочий каталог app-<prev_semver>/70.

## 6. Унификация 3 плоскостей лицензий (Ed25519 + RFC 8785 JCS) и протокол RuntimeAuthority против Split-Brain

### 6.1. Закрытие C-03 (Phase 00) и единый конверт AxiomaEntitlementEnvelope v1 (C-21)

Причина дефекта канонизации C-03 состоит в том, что реализация CanonicalJson в axioma_utils сортирует имена свойств объектов по байтам UTF-8, тогда как стандарт **RFC 8785 Section 3.2.3 (JCS)** требует лексикографической сортировки неэкранированных имён ключей как массивов беззнаковых **16-битных кодовых единиц UTF-16**29. Для символов за пределами BMP (>= U+10000, кодируемых в UTF-16 суррогатными парами 0xD800..0xDFFF) и верхнего сегмента BMP U+E000..U+FFFF эти порядки расходятся: ключ "\u{1F600}" (UTF-16: [0xD83D, 0xDE00]) по RFC 8785 JCS предшествует ключу "\uE000" (UTF-16: [0xE000]), тогда как по байтам UTF-8 последовательность EE 80 80 (U+E000) ошибочно оказывается раньше F0 9F 98 80 (U+1F600)30.

В карточке Phase 00 формируется [UPSTREAM PR] axioma_utils (Rfc8785Jcs), сортирующий ключи напрямую по нативному представлению String.codeUnits в Dart (которое по спецификации языка уже является массивом 16-битных кодовых единиц UTF-16), форматирующий числа строго по правилам ECMAScript Number::toString и выбрасывающий жёсткую ошибку сериализации при обнаружении NaN, Infinity или непарных суррогатов 0xD800..0xDFFF в строках (обязательное требование RFC 8785 §3.2.2.2)30.

Все три плоскости прав объединяются в единый криптографический конверт **[NEW/PROPOSED] AxiomaEntitlementEnvelope v1**, подписываемый алгоритмом **PureEdDSA Ed25519** по канонизированному через Rfc8785Jcs объекту payload:

- **Плоскость A (plane_a_instance — Лицензия экземпляра и привязка железа):** определяет контур (cloud_saas | on_prem_server | standalone_desktop), срок аренды, 14-дневный grace_days, монотонный анкер времени monotonic_clock_anchor и толерантный к апгрейду комплектующих вектор **K-of-N (threshold_k = 3, total_n = 5)** для On-Prem и Standalone: пять солёных отпечатков HMAC-SHA256(install_salt, trait) от OS Machine ID, SMBIOS UUID, CPU Topology, Boot Volume UUID и Primary PCIe/NIC Layout. При совпадении не менее 3 из 5 признаков лицензия валидна; при замене материнской платы с процессором и диском (< 3 из 5) система переходит в DRIFT_READ_ONLY без потери доступа к чтению и печати (INV-BILL-2).

- **Плоскость B (plane_b_regcontent — Подписка на нормативные пакеты .atcp):** перечисляет разрешённые каналы TUF-обновлений (rf_tax_2026, fsbu_pack, edo_fns_5_03, cbr_classifiers) и дату updates_until при строгом соблюдении INV-REGC-9 (после окончания подписки блокируется скачивание новых будущих релизов .atcp, но все ранее загруженные ставки и формы работают бессрочно).

- **Плоскость C (plane_c_tariffler — Тарифный план, квоты A–D и модули):** содержит скомпилированный снимок ревизии trf_assignment_revisions (funding_mode, sponsor_partner_id, квоты A: max_active_orgs, B: max_concurrent_seats, C: max_storage_bytes, D: monthly_ai_credits, включённые функциональные модули conf:* и публичный ключ airgap_local_ai_ed25519_pub для верификации локального ИИ-шлюза в закрытом контуре).

Фрагмент кода

stateDiagram-v2
    [*] --> VALID: "Ed25519 JCS sig valid, unexpired, HW match at least 3 of 5"
    VALID --> GRACE: "Lease expired within 14-day grace window"
    GRACE --> VALID: "Online renewal or offline .axlic envelope imported"
    GRACE --> READ_ONLY: "Grace window elapsed (INV-BILL-2 preserves 100% Read, Print, Export)"
    VALID --> DRIFT_READ_ONLY: "HW match below 3 of 5 on On-Prem or Standalone"
    DRIFT_READ_ONLY --> VALID: "Signed Offline Rebind Token (.axlic) applied"
    READ_ONLY --> VALID: "Subscription renewed or Self-Pay activated"
    VALID --> TAMPER_FAIL_CLOSED: "Invalid Ed25519 signature or binary integrity violation"

### 6.2. Протокол внешнего маркера RuntimeAuthority (DF-18) против Split-Brain после PITR и клонирования

Восстановление базы данных из PITR-бэкапа, откат снапшота виртуальной машины или копирование файла .aifina на флешке возвращают внутренние таблицы СУБД (включая sys_outbox) в состояние двухчасовой или вчерашней давности, когда уже исполненные банком платёжки, пробитые чеки 54-ФЗ и отправленные в ЭДО УПД ещё числились в статусе 'QUEUED'. Развивая архитектуру Billium (FinancialAdmissionToken во внешнем хранилище вне СУБД), протокол **[NEW/PROPOSED] RuntimeAuthority** выносит монотонный счётчик эпохи записи и внешних побочных эффектов за пределы самой базы данных (INV-AUTH-FENCE-BEFORE-EFFECT):

Фрагмент кода

sequenceDiagram
    autonumber
    participant Boot as "aifina-server / Desktop Kernel"
    participant DB as "Restored DB (sys_runtime_lineage: epoch 5, seq 110)"
    participant ExtAuth as "External Authority Anchor (CP Ledger / OS Keystore: epoch 6, seq 165)"
    participant Outbox as "Side-Effect Workers (Bank, 54-FZ, EDO)"
    participant BankEDO as "External APIs (SberBusiness, Diadoc, OFD)"

    Note over Boot,ExtAuth: "All Outbox workers are hard-stopped at startup until Authority Gate passes"
    Boot->>DB: "1. Read sys_runtime_lineage (lineage_id, db_writer_epoch=5, last_effect_seq=110)"
    Boot->>ExtAuth: "2. Request RuntimeAuthorityToken(lineage_id, db_epoch=5, db_seq=110)"
    ExtAuth-->>Boot: "3. DENY_PITR_ROLLBACK_DETECTED (expected_epoch=6, high_water_seq=165 exceeds 110)"
    Boot->>DB: "4. Enter FENCED_RECONCILIATION_MODE: set fenced_read_only=TRUE + quarantine sys_outbox"
    Boot->>BankEDO: "5. Read-only Reconciliation Poll using deterministic idempotency_key (seq 111..165)"
    BankEDO-->>Boot: "6. Return actual external state: 15 payments EXECUTED, 40 UPDs DELIVERED"
    Boot->>DB: "7. Mark matched outbox items SENT_EXTERNAL_RECONCILED + generate gap audit report"
    Boot->>ExtAuth: "8. Operator confirms reconciliation -> Mint new writer_epoch=7 at seq=165"
    ExtAuth-->>Boot: "9. Issue Ed25519 RuntimeAuthorityToken (epoch=7, TTL=180s)"
    Boot->>DB: "10. Update db_writer_epoch=7, fenced_read_only=FALSE"
    Boot->>Outbox: "11. Start Side-Effect Workers (every external HTTP call checks RuntimeAuthorityToken)"

В **Cloud SaaS** внешний анкер хранится в отдельном кластере Control Plane в таблице cp_runtime_authority_ledger: перед отправкой любой команды во внешний API воркер синхронно продвигает high_water_effect_seq и прикладывает краткоживущий токен RuntimeAuthorityToken (TTL = 180 с, подпись Ed25519 + RFC 8785 JCS), а любая процедура восстановления пода из PITR-бэкапа первым шагом увеличивает expected_writer_epoch + 1 в Control Plane. В **Local Server (On-Prem)** и **Standalone Desktop** анкер дублируется вне каталога СУБД в системном сейфе ОС (DPAPI / Keychain / libsecret) и подписанном файле состояния /var/lib/aifina-authority/seal.jcs. Если на том же компьютере подложен старый файл бэкапа (db.last_external_effect_seq < seal.high_water_effect_seq), ядро мгновенно переводит базу в FENCED_RECONCILIATION_MODE и сверяет карантин sys_outbox с внешними шлюзами по детерминированному `idempotency_key = sha256(lineage_id |

| ':' |

| org_id |

| ':' |

| cmd_ulid). Если же файл .aifinaскопирован на флешке на чужой компьютер, где в сейфе ОС нет записи о данномlineage_id, база открывается строго в режиме CLONED_INSTANCE_READ_ONLYбез запуска интеграционных воркеров до явной процедуры перевыпуска новогоlineage_id` со сбросом очереди неотправленных команд и перепривязкой токенов банков/ЭДО.

## 7. Полный SQL DDL (Control Plane + Pod/Dedicated PG 19 + SQLite) и JSON-контракты

### 7.1. SQL DDL: Control Plane PostgreSQL 19 (кластер aifina_cp)

Все представленные ниже таблицы Control Plane маркируются как [NEW/PROPOSED] для спецификаций S01 и S04.

SQL

-- ============================================================================
-- AIFINA 2.0 CONTROL PLANE DDL (PostgreSQL 19, cluster: aifina_cp)
-- Isolated first_party_sibling boundary: 0 cross-DB SQL queries to FlexCRM
-- ============================================================================

CREATE TABLE cp_pod_catalog (
    dsn_id              TEXT PRIMARY KEY,              -- 'pod_0001' | 'acc_01j9a8...'
    tier_type           TEXT NOT NULL CHECK (tier_type IN ('SHARED_POD', 'DEDICATED_DB')),
    pg_host_rw          TEXT NOT NULL,
    pg_host_ro          TEXT NOT NULL,
    odyssey_port        INTEGER NOT NULL DEFAULT 6432,
    db_name             TEXT NOT NULL,
    affinity_bucket     SMALLINT,                      -- 0..63 for Partner Firm colocation
    active_orgs_cnt     INTEGER NOT NULL DEFAULT 0,
    journal_lines_est   BIGINT NOT NULL DEFAULT 0,
    accepting_new_orgs  BOOLEAN NOT NULL DEFAULT TRUE,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE cp_org_placement_registry (
    org_id              TEXT PRIMARY KEY,              -- ULID of L2 core_organization
    client_account_id   TEXT NOT NULL,                 -- ULID of L1 cp_client_account
    contour_mode        TEXT NOT NULL CHECK (contour_mode IN ('CLOUD_SAAS', 'ON_PREM', 'STANDALONE')),
    target_dsn_id       TEXT REFERENCES cp_pod_catalog(dsn_id),
    placement_epoch     BIGINT NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    migration_state     TEXT NOT NULL DEFAULT 'LIVE' CHECK (
        migration_state IN ('LIVE', 'BACKFILLING', 'CUTOVER_FENCED', 'ARCHIVED_MIGRATED')
    ),
    pending_target_dsn  TEXT REFERENCES cp_pod_catalog(dsn_id),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_cp_placement_account ON cp_org_placement_registry (client_account_id);

CREATE TABLE cp_runtime_authority_ledger (
    lineage_id              UUID PRIMARY KEY,
    org_scope_key           TEXT NOT NULL UNIQUE,      -- 'pod:pod_0001' or 'org:01J...'
    expected_writer_epoch   BIGINT NOT NULL DEFAULT 1,
    high_water_effect_seq   BIGINT NOT NULL DEFAULT 0,
    high_water_hlc          TEXT NOT NULL,
    authority_state         TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (
        authority_state IN ('ACTIVE', 'FENCED_RECONCILIATION', 'DECOMMISSIONED_MIGRATED')
    ),
    fenced_reason           TEXT,
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- B2B2C Accounting Firm (L0) & Client Account (L1) Hierarchy
CREATE TABLE cp_partner_firm (
    partner_id              TEXT PRIMARY KEY,          -- ULID (L0)
    billing_account_id      TEXT NOT NULL UNIQUE,      -- Tariffler sponsor account ID
    display_name            TEXT NOT NULL,
    affinity_bucket         SMALLINT NOT NULL,
    custom_domain           TEXT UNIQUE,               -- e.g. 'cabinet.buhprofi.ru'
    oidc_issuer_url         TEXT,
    brand_manifest_sha256   TEXT,
    brand_resolved_json     JSONB,                     -- Validated DTCG 2025.10 tokens
    staff_epoch             BIGINT NOT NULL DEFAULT 1, -- Incremented on staff dismissal
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE cp_partner_staff (
    partner_id          TEXT NOT NULL REFERENCES cp_partner_firm(partner_id) ON DELETE CASCADE,
    identity_id         TEXT NOT NULL,                 -- FlexCRM global human key
    firm_role           TEXT NOT NULL CHECK (
        firm_role IN ('PARTNER_DIRECTOR', 'TEAM_LEAD', 'ACCOUNTANT', 'AUDITOR')
    ),
    status              TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (status IN ('ACTIVE', 'SUSPENDED', 'TERMINATED')),
    terminated_at       TIMESTAMPTZ,
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (partner_id, identity_id)
);

CREATE INDEX idx_cp_partner_staff_identity ON cp_partner_staff (identity_id) WHERE status = 'ACTIVE';

CREATE TABLE cp_client_account (
    client_account_id   TEXT PRIMARY KEY,              -- ULID (L1)
    owner_identity_id   TEXT NOT NULL,                 -- Irrevocable legal/business owner
    account_title       TEXT NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE cp_partner_engagement (
    engagement_id       TEXT PRIMARY KEY,              -- ULID
    partner_id          TEXT NOT NULL REFERENCES cp_partner_firm(partner_id),
    client_account_id   TEXT NOT NULL REFERENCES cp_client_account(client_account_id),
    client_pool_code    TEXT NOT NULL DEFAULT 'DEFAULT',
    workspace_mode      TEXT NOT NULL DEFAULT 'COLLABORATIVE' CHECK (
        workspace_mode IN ('COLLABORATIVE', 'DIRECTOR_READONLY', 'OUTSOURCER_ONLY')
    ),
    mchd_registry_guid  UUID,                          -- Registered FNS MChD identifier
    status              TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (
        status IN ('ACTIVE', 'SUSPENDED', 'TERMINATED')
    ),
    engagement_epoch    BIGINT NOT NULL DEFAULT 1,
    effective_from      TIMESTAMPTZ NOT NULL DEFAULT now(),
    effective_to        TIMESTAMPTZ,
    terminated_by       TEXT                           -- 'CLIENT_OWNER' | 'PARTNER_DIRECTOR'
);

CREATE UNIQUE INDEX uq_cp_active_engagement
    ON cp_partner_engagement (client_account_id) WHERE status = 'ACTIVE';

CREATE TABLE cp_partner_pool_assignment (
    partner_id          TEXT NOT NULL,
    client_pool_code    TEXT NOT NULL,
    conveyor_lane       TEXT NOT NULL CHECK (
        conveyor_lane IN ('LEAD_ACCOUNTANT', 'PRIMARY_OPERATOR', 'PAYROLL_SPECIALIST', 'TAX_REVIEWER')
    ),
    identity_id         TEXT NOT NULL,
    PRIMARY KEY (partner_id, client_pool_code, conveyor_lane, identity_id),
    FOREIGN KEY (partner_id, identity_id) REFERENCES cp_partner_staff(partner_id, identity_id) ON DELETE CASCADE
);

-- Cross-Database Read Projection: Radar of 500 Clients (target SLA p95 < 80 ms)
CREATE TABLE cp_partner_client_radar (
    partner_id                  TEXT NOT NULL REFERENCES cp_partner_firm(partner_id) ON DELETE CASCADE,
    org_id                      TEXT NOT NULL,
    client_account_id           TEXT NOT NULL,
    client_pool_code            TEXT NOT NULL,
    org_short_name              TEXT NOT NULL,
    inn                         TEXT NOT NULL,
    tax_regime_code             TEXT NOT NULL,         -- 'OSNO_22' | 'USN_6_EXEMPT' | 'USN_15_VAT5' ...
    is_archived                 BOOLEAN NOT NULL DEFAULT FALSE,
    urgency_score               INTEGER NOT NULL DEFAULT 0,
    last_bank_sync_at           TIMESTAMPTZ,
    unreconciled_bank_cnt       INTEGER NOT NULL DEFAULT 0,
    draft_payments_cnt          INTEGER NOT NULL DEFAULT 0,
    ens_balance_kopecks         BIGINT NOT NULL DEFAULT 0,
    inbox_edo_unprocessed_cnt   INTEGER NOT NULL DEFAULT 0,
    ocr_review_cnt              INTEGER NOT NULL DEFAULT 0,
    awaiting_client_docs_cnt    INTEGER NOT NULL DEFAULT 0,
    payroll_status              TEXT NOT NULL DEFAULT 'NONE',
    ndfl_1_22_status            TEXT NOT NULL DEFAULT 'NONE',
    ndfl_23_end_status          TEXT NOT NULL DEFAULT 'NONE',
    next_25_deadline            DATE,
    reports_due_cnt             SMALLINT NOT NULL DEFAULT 0,
    reports_accepted_cnt        SMALLINT NOT NULL DEFAULT 0,
    worst_report_state          TEXT NOT NULL DEFAULT 'NONE',
    tax_to_pay_28_kopecks       BIGINT NOT NULL DEFAULT 0,
    open_reqs_cnt               SMALLINT NOT NULL DEFAULT 0,
    unacked_receipt_reqs_cnt    SMALLINT NOT NULL DEFAULT 0,
    min_receipt_days_left       SMALLINT,
    min_reply_days_left         SMALLINT,
    ytd_usn_income_kopecks      BIGINT NOT NULL DEFAULT 0,
    usn_20m_threshold_bp        INTEGER NOT NULL DEFAULT 0, -- 10000 = 100.00% of 20M RUB
    patent_min_days_to_expiry   SMALLINT,
    preclose_light              TEXT NOT NULL DEFAULT 'GREEN' CHECK (preclose_light IN ('GREEN', 'AMBER', 'RED')),
    preclose_blockers_cnt       SMALLINT NOT NULL DEFAULT 0,
    mtd_uho_count               INTEGER NOT NULL DEFAULT 0,
    source_hlc                  TEXT NOT NULL,
    updated_at                  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (partner_id, org_id)
);

CREATE INDEX idx_cp_radar_fast_grid
    ON cp_partner_client_radar (partner_id, is_archived, urgency_score DESC, org_id);

### 7.2. SQL DDL: Data Plane (Shared Pod / Dedicated PG 19 и SQLite-совместимые модули grp_* и pii_vault_*)

Все таблицы Data Plane маркируются как [NEW/PROPOSED] и компилируются совместно с [EXISTING SDK] axioma_authz (ENABLE + FORCE ROW LEVEL SECURITY под ролью axioma_app). В Standalone SQLite (Drift 2.34.x) те же структуры grp_* и pii_vault_* отображаются типами BLOB вместо BYTEA, TEXT (ISO-8601 UTC) вместо TIMESTAMPTZ и масштабированным INTEGER (10^4) вместо NUMERIC(18,4), сохраняя единое целочисленное представление денежных сумм в копейках (BIGINT / INTEGER).

SQL

-- ============================================================================
-- AIFINA 2.0 DATA PLANE DDL (Shared Pod PG 19 & Dedicated PG 19)
-- Role axioma_app: NOSUPERUSER, NOBYPASSRLS, NOT TABLE OWNER
-- ============================================================================

-- 1. Local Epoch Fencing, RuntimeAuthority Lineage & Online Migration CDC Log
CREATE TABLE sys_org_local_epoch (
    org_id          TEXT PRIMARY KEY,
    active_epoch    BIGINT NOT NULL,
    quota_mode      TEXT NOT NULL DEFAULT 'FULL_RW' CHECK (
        quota_mode IN ('FULL_RW', 'GRACE_RW', 'READ_ONLY_EXPIRED', 'READ_ONLY_OVER_QUOTA', 'ARCHIVED_MIGRATED')
    ),
    write_fenced    BOOLEAN NOT NULL DEFAULT FALSE,
    cdc_capture_on  BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE sys_runtime_lineage (
    scope_id                 TEXT PRIMARY KEY,         -- 'INSTANCE' or org_id
    lineage_id               UUID NOT NULL,
    db_writer_epoch          BIGINT NOT NULL DEFAULT 1,
    last_external_effect_seq BIGINT NOT NULL DEFAULT 0,
    high_water_hlc           TEXT NOT NULL,
    fenced_read_only         BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE TABLE sys_migration_cdc_log (
    cdc_seq         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id          TEXT NOT NULL,
    table_name      TEXT NOT NULL,
    op_kind         CHAR(1) NOT NULL CHECK (op_kind IN ('I', 'U', 'D')),
    pk_ulid         TEXT NOT NULL,
    row_json        JSONB,
    recorded_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_sys_mig_cdc_org_seq ON sys_migration_cdc_log (org_id, cdc_seq);

CREATE TABLE sys_doc_sequence (
    org_id          TEXT NOT NULL,
    doc_type        TEXT NOT NULL,
    fiscal_year     SMALLINT NOT NULL,
    prefix          TEXT NOT NULL DEFAULT '',
    next_val        BIGINT NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, doc_type, fiscal_year)
);

CREATE OR REPLACE FUNCTION fn_assert_org_write_admissible()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    v_req_org   TEXT := current_setting('axioma.org_id', true);
    v_req_epoch BIGINT := NULLIF(current_setting('axioma.placement_epoch', true), '')::BIGINT;
    v_rec       sys_org_local_epoch%ROWTYPE;
BEGIN
    IF v_req_org IS NULL OR NEW.org_id <> v_req_org THEN
        RAISE EXCEPTION 'AXIOMA_RLS_VIOLATION: org_id mismatch' USING ERRCODE = '42501';
    END IF;
    SELECT * INTO v_rec FROM sys_org_local_epoch WHERE org_id = v_req_org;
    IF NOT FOUND OR v_rec.write_fenced OR v_rec.active_epoch <> v_req_epoch THEN
        RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: stale epoch or active write-fence for org %', v_req_org
            USING ERRCODE = '55000';
    END IF;
    IF v_rec.quota_mode NOT IN ('FULL_RW', 'GRACE_RW') THEN
        RAISE EXCEPTION 'AXIOMA_READ_ONLY_MODE: org % is in %', v_req_org, v_rec.quota_mode
            USING ERRCODE = '25006';
    END IF;
    RETURN NEW;
END;
$$;

-- 2. Holding Consolidation & VGO Elimination (Phase 12)
CREATE TABLE grp_perimeter (
    org_id                  TEXT NOT NULL,             -- Owning consolidation org_id
    perimeter_id            TEXT NOT NULL,             -- ULID
    title                   TEXT NOT NULL,
    functional_currency     CHAR(3) NOT NULL DEFAULT 'RUB',
    elim_virtual_org_id     TEXT NOT NULL UNIQUE,      -- Dedicated VIRTUAL_ELIMINATION org_id
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, perimeter_id)
);

CREATE TABLE grp_ownership_share (
    org_id                  TEXT NOT NULL,
    perimeter_id            TEXT NOT NULL,
    member_org_id           TEXT NOT NULL,
    member_inn              TEXT NOT NULL,
    parent_member_org_id    TEXT,                      -- NULL for root / common-owner sister entity
    direct_share_bp         INTEGER NOT NULL CHECK (direct_share_bp BETWEEN 0 AND 10000),
    effective_share_bp      INTEGER NOT NULL CHECK (effective_share_bp BETWEEN 0 AND 10000),
    consolidation_method    TEXT NOT NULL CHECK (consolidation_method IN ('FULL', 'EQUITY')),
    valid_from              DATE NOT NULL,
    valid_to                DATE,
    PRIMARY KEY (org_id, perimeter_id, member_org_id, valid_from),
    FOREIGN KEY (org_id, perimeter_id) REFERENCES grp_perimeter(org_id, perimeter_id) ON DELETE CASCADE
);

CREATE TABLE grp_ic_match_group (
    org_id                   TEXT NOT NULL,
    match_group_id           TEXT NOT NULL,            -- ULID
    perimeter_id             TEXT NOT NULL,
    period_code              TEXT NOT NULL,            -- '2026-Q1' | '2026-03'
    seller_org_id            TEXT NOT NULL,
    buyer_org_id             TEXT NOT NULL,
    ic_flow_class            TEXT NOT NULL CHECK (
        ic_flow_class IN ('GOODS', 'SERVICES', 'LOAN_PRINCIPAL', 'LOAN_INTEREST', 'LEASE', 'DIVIDEND', 'EQUITY')
    ),
    match_status             TEXT NOT NULL CHECK (
        match_status IN ('MATCHED_EXACT', 'MATCHED_ASYMMETRIC_VAT', 'TIMING_CASH_TRANSIT', 'TIMING_GOODS_TRANSIT', 'UNRESOLVED_DIFF')
    ),
    seller_net_kopecks       BIGINT NOT NULL DEFAULT 0,
    seller_vat_kopecks       BIGINT NOT NULL DEFAULT 0,
    buyer_recognized_kopecks BIGINT NOT NULL DEFAULT 0,
    non_recov_vat_kopecks    BIGINT NOT NULL DEFAULT 0,
    variance_kopecks         BIGINT NOT NULL DEFAULT 0,
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, match_group_id)
);

CREATE TABLE grp_inventory_ic_lot (
    org_id                      TEXT NOT NULL,
    ic_lot_id                   TEXT NOT NULL,         -- ULID
    perimeter_id                TEXT NOT NULL,
    seller_org_id               TEXT NOT NULL,
    buyer_org_id                TEXT NOT NULL,
    item_sku_id                 TEXT NOT NULL,
    qty_shipped                 NUMERIC(18,4) NOT NULL,
    qty_unsold_at_close         NUMERIC(18,4) NOT NULL,
    group_ext_cost_kopecks      BIGINT NOT NULL,       -- C_ext for 100% batch
    ic_net_price_kopecks        BIGINT NOT NULL,       -- P_net for 100% batch
    non_recov_ic_vat_kopecks    BIGINT NOT NULL DEFAULT 0,
    eliminated_urp_kopecks      BIGINT NOT NULL DEFAULT 0,
    eliminated_vat_inv_kopecks  BIGINT NOT NULL DEFAULT 0,
    period_code                 TEXT NOT NULL,
    PRIMARY KEY (org_id, ic_lot_id, period_code)
);

CREATE TABLE grp_consolidation_run (
    org_id                  TEXT NOT NULL,
    run_id                  TEXT NOT NULL,             -- ULID
    perimeter_id            TEXT NOT NULL,
    period_code             TEXT NOT NULL,
    status                  TEXT NOT NULL CHECK (status IN ('RUNNING', 'COMPLETED', 'SUPERSEDED')),
    input_snapshot_sha256   TEXT NOT NULL,
    elim_entries_cnt        INTEGER NOT NULL DEFAULT 0,
    cta_total_kopecks       BIGINT NOT NULL DEFAULT 0,
    nci_net_income_kopecks  BIGINT NOT NULL DEFAULT 0,
    executed_by_identity_id TEXT NOT NULL,
    completed_at            TIMESTAMPTZ,
    PRIMARY KEY (org_id, run_id)
);

-- 3. PII Vault (152-FZ vs Append-Only Ledger, C-16 / DF-14)
CREATE TABLE pii_vault_org_kek (
    org_id              TEXT NOT NULL,
    kek_version         INTEGER NOT NULL,
    wrapped_kek         BYTEA NOT NULL,                -- Wrapped under Cloud KMS MKEK or Local DMK
    bik_salt            BYTEA NOT NULL,                -- Salt for HKDF Blind Index Key
    is_active           BOOLEAN NOT NULL DEFAULT TRUE,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, kek_version)
);

CREATE TABLE pii_vault_subject (
    org_id              TEXT NOT NULL,
    subject_ulid        TEXT NOT NULL,                 -- Opaque prs_01J... referenced as party_id / person_id
    subject_category    TEXT NOT NULL CHECK (
        subject_category IN ('EMPLOYEE', 'GPH_CONTRACTOR', 'SOLE_PROP_PRIVATE', 'CLIENT_B2C', 'CANDIDATE', 'CONTACT')
    ),
    kek_version         INTEGER,
    wrapped_dek         BYTEA,                         -- NULL after crypto-shredding
    nonce_24b           BYTEA,                         -- 192-bit XChaCha20-Poly1305 nonce
    encrypted_payload   BYTEA,                         -- NULL after crypto-shredding
    vault_status        TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (
        vault_status IN ('ACTIVE', 'RETENTION_LOCKED', 'CRYPTO_SHREDDED')
    ),
    shredded_at         TIMESTAMPTZ,
    destruction_act_id  TEXT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, subject_ulid)
);

CREATE TABLE pii_vault_blind_index (
    org_id              TEXT NOT NULL,
    field_kind          TEXT NOT NULL CHECK (field_kind IN ('INN_FL', 'SNILS', 'PHONE_E164', 'EMAIL')),
    blind_hmac_32b      BYTEA NOT NULL,                -- HMAC-SHA256(BIK_org, canonical_value)
    subject_ulid        TEXT NOT NULL,
    PRIMARY KEY (org_id, field_kind, blind_hmac_32b),
    FOREIGN KEY (org_id, subject_ulid) REFERENCES pii_vault_subject(org_id, subject_ulid) ON DELETE CASCADE
);

CREATE TABLE pii_vault_retention_hold (
    org_id              TEXT NOT NULL,
    hold_id             TEXT NOT NULL,                 -- ULID
    subject_ulid        TEXT NOT NULL,
    legal_basis_code    TEXT NOT NULL CHECK (
        legal_basis_code IN (
            'CONSENT_152FZ', 'PRI236_CONSENT_3Y', 'NK_RF_5Y', 'FZ402_PRIMARY_5Y',
            'PRI236_INS_CARD_6Y', 'FZ125_HR_50Y', 'FZ125_HR_75Y', 'LITIGATION_HOLD'
        )
    ),
    source_doc_ulid     TEXT,
    retain_until        DATE NOT NULL,                 -- '9999-12-31' while litigation_hold is open
    is_released         BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (org_id, hold_id),
    FOREIGN KEY (org_id, subject_ulid) REFERENCES pii_vault_subject(org_id, subject_ulid) ON DELETE CASCADE
);

CREATE INDEX idx_pii_hold_lookup ON pii_vault_retention_hold (org_id, subject_ulid) WHERE NOT is_released;

-- Roskomnadzor Order No. 179 Destruction Act (Retained >= 3 years, zero raw PII stored)
CREATE TABLE pii_destruction_act (
    org_id                  TEXT NOT NULL,
    act_id                  TEXT NOT NULL,             -- ULID
    act_number              TEXT NOT NULL,
    subject_ulid            TEXT NOT NULL,
    destruction_reason      TEXT NOT NULL,             -- 'RETENTION_EXPIRED' | 'CONSENT_WITHDRAWN' | 'CANDIDATE_30D'
    destroyed_dek_sha256    TEXT NOT NULL,             -- Cryptographic proof of destroyed wrapped_dek
    destruction_method      TEXT NOT NULL DEFAULT 'CRYPTO_SHREDDING_DEK_WIPE_XCHACHA20',
    commission_actor_id     TEXT NOT NULL,             -- identity_id or 'SYSTEM_RETENTION_DAEMON'
    destroyed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    keep_act_until          DATE NOT NULL,             -- destroyed_at + 3 years (Order No. 179 p.8)
    act_jcs_signature       TEXT NOT NULL,
    PRIMARY KEY (org_id, act_id)
);

-- Enforce strict tenant isolation on all Data Plane tables in PG 19
DO $$
DECLARE
    t TEXT;
BEGIN
    FOREACH t IN ARRAY ARRAY[
        'sys_doc_sequence',
        'grp_perimeter', 'grp_ownership_share', 'grp_ic_match_group',
        'grp_inventory_ic_lot', 'grp_consolidation_run',
        'pii_vault_org_kek', 'pii_vault_subject', 'pii_vault_blind_index',
        'pii_vault_retention_hold', 'pii_destruction_act'
    ] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY;', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY;', t);
        EXECUTE format(
            'CREATE POLICY axg_tenant ON %I AS RESTRICTIVE FOR ALL TO axioma_app '
            'USING (org_id = current_setting(''axioma.org_id'', true)) '
            'WITH CHECK (org_id = current_setting(''axioma.org_id'', true));', t
        );
    END LOOP;
END $$;

### 7.3. JSON-контракты: AxiomaEntitlementEnvelope v1, RuntimeAuthorityToken v1 и DTCG 2025.10

Контракт 1 — единый 3-плоскостной конверт лицензии [NEW/PROPOSED] AxiomaEntitlementEnvelope v1 (ключи внутри payload отсортированы строго по UTF-16 code units согласно RFC 8785 JCS29):

JSON

{
  "envelope_version": 1,
  "key_id": "axioma-lic-root-2026-ed25519-01",
  "payload": {
    "envelope_id": "01J9Z8K4M2P5Q7R9S1T3V5W7X9",
    "issued_at": "2026-12-03T10:00:00Z",
    "monotonic_clock_anchor": "2026-12-03T10:00:00Z",
    "plane_a_instance": {
      "contour": "on_prem_server",
      "expires_at": "2027-12-03T23:59:59Z",
      "grace_days": 14,
      "hw_binding": {
        "install_salt_hex": "9f86d081884c7d659a2feaa0c55ad015",
        "threshold_k": 3,
        "total_n": 5,
        "trait_hmacs": [
          "boot_vol:4a1b8c9d0e2f3a4b5c6d7e8f9a0b1c2d",
          "cpu_topo:7f6e5d4c3b2a1908f7e6d5c4b3a29180",
          "mach_id:11223344556677889900aabbccddeeff",
          "nic_pcie:fedcba0987654321fedcba0987654321",
          "smbios:0123456789abcdef0123456789abcdef"
        ]
      },
      "instance_ulid": "01J9A2B3C4D5E6F7G8H9J0K1L2"
    },
    "plane_b_regcontent": {
      "channels": ["cbr_classifiers", "edo_fns_5_03", "fsbu_pack", "rf_tax_2026"],
      "historical_packs_perpetual": true,
      "tuf_root_min_version": 4,
      "updates_until": "2027-12-03T23:59:59Z"
    },
    "plane_c_tariffler": {
      "airgap_local_ai_ed25519_pub": "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
      "enabled_modules": ["app:accounting", "conf:consolidation", "conf:payroll", "conf:warehouse"],
      "funding_mode": "direct",
      "plan_code": "holding_pro_2026",
      "quotas": {
        "max_active_orgs": 6,
        "max_concurrent_seats": 25,
        "max_storage_bytes": 107374182400,
        "monthly_ai_credits": 50000
      },
      "revision_ulid": "01J9Z8J000TRFLRREV00000001",
      "sponsor_partner_id": null
    }
  },
  "signature_ed25519_b64u": "4W8r_9xL2mN5pQ8sT1vX4zB7dF0gH3jK6lM9nP2qR5tW8yA1cE4gJ7kM0pS3uV6xZ9bC2eG5hJ8kL1nQ4rT7Dg"
}

Контракт 2 — внешний криптографический допуск побочных эффектов [NEW/PROPOSED] RuntimeAuthorityToken v1 (TTL = 180 с, обобщение паттерна Billium FinancialAdmissionToken):

JSON

{
  "key_id": "axioma-cp-authority-ed25519-02",
  "payload": {
    "attachment_generation": 12,
    "deployment_generation": 48,
    "expires_at": "2026-12-03T10:03:00Z",
    "issued_at": "2026-12-03T10:00:00Z",
    "lineage_id": "b7e2f8a0-831c-4d9a-9f12-61a804d5c911",
    "min_admissible_effect_seq": 165,
    "org_scope_key": "pod:pod_0001",
    "writer_epoch": 7
  },
  "signature_ed25519_b64u": "9K2m_4pR7tV0xZ3bD6fH9jL2nQ5sU8wY1aC4eG7iK0mO3qT6vX9zA2cF5hJ8lN1pR4uW7yB0dE3gJ6kM9nP2AA"
}

Контракт 3 — резолвер партнёрского бренда partner-brand.resolver.json по спецификации **DTCG Color & Resolver Module 2025.10**8:

JSON

{
  "name": "AiFina Partner White-Label Resolver",
  "version": "2025.10",
  "sets": {
    "axioma_foundation": {
      "sources": [
        { "$ref": "./tokens/axioma.primitives.tokens.json" },
        { "$ref": "./tokens/axioma.semantic.tokens.json" }
      ]
    },
    "axioma_protected_invariants": {
      "description": "Applied LAST so partner brand can NEVER override storno, error, or tax-warning semantics",
      "sources": [
        {
          "color": {
            "accounting": {
              "storno": {
                "$type": "color",
                "$value": { "colorSpace": "oklch", "components": [0.55, 0.22, 27.5], "alpha": 1, "hex": "#cc1f1a" },
                "$description": "Mandatory red storno entry highlight"
              }
            },
            "semantic": {
              "danger": {
                "$type": "color",
                "$value": { "colorSpace": "oklch", "components": [0.58, 0.21, 28.0], "alpha": 1, "hex": "#dc2626" },
                "$description": "Overdue FNS requirements and balance sheet errors"
              }
            }
          }
        }
      ]
    }
  },
  "modifiers": {
    "theme": {
      "default": "light",
      "contexts": {
        "light": [{ "$ref": "./tokens/axioma.light.tokens.json" }],
        "dark": [{ "$ref": "./tokens/axioma.dark.tokens.json" }]
      }
    },
    "partner_brand": {
      "default": "aifina_default",
      "contexts": {
        "aifina_default": [{}],
        "partner_custom": [
          {
            "color": {
              "brand": {
                "primary": {
                  "$type": "color",
                  "$value": { "colorSpace": "oklch", "components": [0.52, 0.16, 245.0], "alpha": 1, "hex": "#0f62fe" }
                }
              }
            }
          }
        ]
      }
    }
  },
  "resolutionOrder": [
    { "$ref": "#/sets/axioma_foundation" },
    { "$ref": "#/modifiers/theme" },
    { "$ref": "#/modifiers/partner_brand" },
    { "$ref": "#/sets/axioma_protected_invariants" }
  ]
}

## 8. Решения 10 коварных граничных сценариев, инварианты безопасности и CI-гейты

### 8.1. Детерминированные решения 10 граничных сценариев

#### Сценарий 1. Онлайн-эвакуация бурно растущего селлера (3 млн проводок) из Shared Pod в Dedicated DB посреди рабочего дня

Организация селлера обслуживается на pod_0004 (placement_epoch = 12), пока фоновый воркер загружает банковскую выписку чанками по 200 строк, а главбух формирует ОСВ. Оркестратор поднимает целевую БД aifina_acc_01j9x (active_epoch = 13, write_fenced = TRUE), включает cdc_capture_on = TRUE на pod_0004 и переливает базовый снимок 3 млн строк в транзакции REPEATABLE READ, параллельно догоняя новые чанки выписки по sys_migration_cdc_log. Как только отставание дельты опускается ниже 200 строк (между соседними чанками выписки), оркестратор берёт pg_advisory_xact_lock и выставляет write_fenced = TRUE на pod_0004. Очередной пишущий чанк получает SQLSTATE '55000' и встаёт на паузу автоповтора в aifina-server (на расчётные 1.5–4.0 с), тогда как читающий запрос ОСВ главбуха на pod_0004 штатно завершается по MVCC-снимку без единой ошибки. Оркестратор докатывает остаток дельты на aifina_acc_01j9x, сверяет SHA-256 и Σд = Σк, снимает write_fenced на новой БД и атомарно переключает cp_org_placement_registry.placement_epoch = 13. Удержанный чанк выписки прозрачно фиксируется уже в aifina_acc_01j9x без дублей по idempotency_key, а старые строки на pod_0004 через 72 часа карантина удаляются с неблокирующим уплотнением через REPACK (CONCURRENTLY)2.

#### Сценарий 2. Конфликтное расставание клиента с бухгалтерской фирмой-аутсорсером (спонсорский direct тариф и кастомный бренд)

Директор клиента L1 нажимает «Отозвать доступ бухфирмы». Транзакция Control Plane переводит cp_partner_engagement.status = 'TERMINATED' и увеличивает engagement_epoch, мгновенно обрывая сессии и WebSocket-соединения всех бухгалтеров фирмы за < 1 с. В Tariffler спонсорские ревизии trf_assignment_revisions (funding_mode = 'direct') закрываются текущим моментом (возвращая квоту партнёру L0), а для клиента автоматически открывается ревизия funding_mode = 'self_pay' в 14-дневном режиме GRACE_RW без блокировки чтения и записи (INV-PARTNER-HANDOVER). Интерфейс немедленно сбрасывает бренд-модификатор на aifina_default и переводит пользователя с партнёрского поддомена на основной домен платформы, при этом все прошлые проводки и подписи сотрудников бухфирмы в sys_audit_record остаются неизменными.

#### Сценарий 3. Продажа партии за 1 220 000 ₽ (в т.ч. НДС 22% = 220 000 ₽) от ООО-Импортёра (ОСНО) на ООО-Ритейлера (УСН 15% + НДС 5%) при остатке 40% на складе

Импортёр A (ОСНО, НДС 22%14) закупил партию товара у внешнего поставщика за чистую себестоимость ![](images/Архитектура Мультиарендности и Консолидации AiFina/image26.png) (для наглядной числовой верификации примем ![](images/Архитектура Мультиарендности и Консолидации AiFina/image13.png) плюс вычитаемый входной НДС 132 000 ₽; в общем виде формулы ниже работают для любого ![](images/Архитектура Мультиарендности и Консолидации AiFina/image26.png)) и реализовал всю партию Ритейлеру B того же холдинга (УСН 15% + НДС 5% без права вычета входного НДС) за 1 220 000 ₽, включая НДС 22% (220 000 ₽) и выручку без НДС 1 000 000 ₽. Ритейлер B капитализировал все 1 220 000 ₽ на счёте 4115, продал до конца квартала 60% партии внешним покупателям (например, за 1 260 000 ₽, включая НДС 5% = 60 000 ₽ и чистую внешнюю выручку 1 200 000 ₽), списав в себестоимость 90.02 сумму 0.60 × 1 220 000 = 732 000 ₽, а 40% партии (488 000 ₽) остались на складе B при непогашенном внутригрупповом долге 1 220 000 ₽100. В раздельном учёте RSBU прибыль A равна 1 000 000 - 600 000 = 400 000 ₽, прибыль B равна 1 200 000 - 732 000 = 468 000 ₽ (арифметическая сумма до элиминации 868 000 ₽). Движок консолидации формирует в Elimination_Entity четыре проводки100:

| **Код шага** | **Дебет (MGMT_ELIM)** | **Кредит (MGMT_ELIM)** | **Сумма (₽)** | **Назначение консолидационной поправки** |
| --- | --- | --- | --- | --- |
| **E1** | 60.VGO (Кредиторка B) | 62.VGO (Дебиторка A) | 1 220 000.00 | Исключение взаимной задолженности по валовой цене с НДС. |
| **E2a** | 91.02.VGO_VAT (Потери группы на НДС ВГО) | 90.02 (132 000.00) + 41.VGO_ADJ (88 000.00) | 220 000.00 | Извлечение невозмещаемого НДС из себестоимости проданных 60% и остатка 40% на складе в явный налоговый расход группы. |
| **E2b** | 90.01 (Внутренняя выручка A) | 90.02 (Себестоимость продаж) | 1 000 000.00 | Элиминация 100% внутригруппового оборота без НДС. |
| **E3** | 90.02 (Элиминация НПЗ) | 41.VGO_URP (Резерв НПЗ в запасах) | 160 000.00 | Исключение нереализованной наценки в 40% складского остатка: 0.40 × (1 000 000 - 600 000) = 160 000 ₽ (в общем виде 0.40 × (1 000 000 - C_ext)). |

Итоговый оборот элиминации по доходам, расходам и запасам (E2a + E2b + E3) безупречно сбалансирован: Дебет 1 000 000 + 220 000 = 1 220 000.00 ₽ равен Кредиту (132 000 + 1 000 000 - 160 000) + (88 000 + 160 000) = 972 000 + 248 000 = 1 220 000.00 ₽. В консолидированном отчёте группы: внешняя выручка составляет 1 200 000 ₽, себестоимость проданных 60% товара равна (600 000 + 732 000) - 972 000 = 360 000 ₽ (точно 60% от внешней закупки 600 000 ₽), складской остаток 41 равен 488 000 - 248 000 = 240 000 ₽ (точно 40% от внешней закупки 600 000 ₽), налоговые потери на НДС ВГО показаны отдельной строкой -220 000 ₽, а **консолидированная прибыль группы до налога на прибыль/УСН равна 1 200 000 - 360 000 - 220 000 = 620 000 ₽** (в общей формуле R_ext - 0.60 × C_ext - 220 000 ₽). При денежных расчётах с внешними контрагентами Актив Баланса группы (Деньги 1 260 000 - 732 000 = 528 000 ₽ + Запасы 240 000 ₽ = 768 000 ₽) копейка в копейку сходится с Пассивом (НДС к уплате в ФНС 88 000 + 60 000 = 148 000 ₽ + Прибыль группы 620 000 ₽ = 768 000 ₽)100.

#### Сценарий 4. Внутригрупповой заём 5 000 000 ₽ (списан у ООО «А» 31 марта в 19:40, зачислен ООО «Б» 1 апреля)

На конец дня 31 марта в учёте ООО «А» отражено списание Дт 58.03 Кт 51 = 5 000 000 ₽, а в выписке ООО «Б» зачисление появляется только 1 апреля (Дт 51 Кт 66.03 = 5 000 000 ₽). Проход 2 движка ICMR распознаёт пограничный межбанковский транзит по ИНН участника группы (TIMING_CASH_TRANSIT) и проводит в Elimination_Entity на 31 марта (с автореверсом 1 апреля) конструктивное получение денег в пути Дт 57.VGO_CIT = 5 000 000 ₽ / Кт 66.03 = 5 000 000 ₽ одновременно со штатной элиминацией займа Дт 66.03 = 5 000 000 ₽ / Кт 58.03 = 5 000 000 ₽. В консолидированном Балансе на 31 марта взаимный долг равен 0 ₽, а совокупный денежный остаток группы (51 + 57.VGO_CIT) полностью сохраняет отправленные 5 000 000 ₽100.

#### Сценарий 5. Попытка бухгалтера разместить файл accounting.aifina на сетевой шаре SMB или в папке Яндекс.Диска для работы вдвоём

При выборе пути \\NAS\Buh\accounting.aifina или локальной синхронизируемой папки Яндекс.Диска модуль StorageSafetyGate блокирует вызов до открытия SQLite, обнаруживая сетевой протокол через GetFileInformationByHandleEx(FileRemoteProtocolInfo) / statfs SMB2_MAGIC_NUMBER (0xFE534D42)22, облачный reparse-тег IO_REPARSE_TAG_CLOUD (0x9000001A)24, FUSE/WebDAV точку монтирования22 либо сигнатуру папки синхронизации. Файл БД остаётся нетронутым, а интерфейс вместо технической ошибки показывает пошаговый мастер перевода базы за 2 минуты в бесплатный многопользовательский режим Local Server (On-Prem) в локальной сети офиса либо в Cloud SaaS.

#### Сценарий 6. Аварийное PITR-восстановление облачного пода PG 19 на 2 часа назад после отправки 15 платёжек в СберБизнес и 40 УПД в Диадок

Перед запуском PITR-отката оркестратор инкрементирует expected_writer_epoch с 5 до 6 в таблице cp_runtime_authority_ledger Control Plane (хранящей зафиксированный до сбоя high_water_effect_seq = 165). При старте восстановленного пода ядро обнаруживает отставание sys_runtime_lineage (db_writer_epoch = 5, last_external_effect_seq = 110 < 165), жёстко удерживает интеграционные воркеры остановленными и включает FENCED_RECONCILIATION_MODE. Сервис сверки опрашивает API СберБизнеса и Диадока в режиме чтения по детерминированным ключам идемпотентности записей карантина sys_outbox, подтверждает исполнение 15 платёжек и доставку 40 УПД, помечает их SENT_EXTERNAL_RECONCILED и формирует ведомость сверки для главбуха, полностью исключая повторное списание средств и дубли ЭДО.

#### Сценарий 7. Обратный переезд организации Cloud SaaS в Standalone Desktop SQLite с выгрузкой PII Vault и Vaulter

По запросу владельца оркестратор выставляет write_fenced = TRUE на облачной org_id, выгружает авторитетный снимок ModeMigration (it7-bootstrap/1), переупаковывает KEK_org и зашифрованные карточки pii_vault_subject под транспортный ключ десктопного клиента, скачивает архив первички из Vaulter с проверкой SHA-256 и валидирует равенство Σд = Σк. В cp_org_placement_registry и cp_runtime_authority_ledger облачный экземпляр необратимо переводится в ARCHIVED_MIGRATED (quota_mode = 'ARCHIVED_MIGRATED' с отключением банковских и ЭДО-вебхуков), а десктопная база принимает сертификат эстафеты RuntimeAuthority (writer_epoch + 1) в локальный сейф DPAPI/Keychain.

#### Сценарий 8. Увольнение старшего бухгалтера бухфирмы на 400 клиентов с 12 выданными временными делегированиями authz_delegation

При увольнении старшего бухгалтера в кабинете L0 транзакция Control Plane выставляет status = 'TERMINATED', поднимает staff_epoch + 1 и рассылает событие инвалидации в PartnerStaffEpochCache всех узлов aifina-server. Поскольку движок [EXISTING SDK] axioma_authz не допускает транзитивности делегирований и при каждом вызове can() проверяет актуальное право самого делеганта (delegator_identity_id), все 12 выданных младшим бухгалтерам записей authz_delegation утрачивают силу синхронно во всех 400 базах за < 1 с при нулевом числе запросов к подам PostgreSQL 19.

#### Сценарий 9. Замена материнской платы на закрытом Air-Gap сервере завода (совпало менее K из N параметров fingerprint)

После замены материнской платы, процессора и сетевого контроллера совпадают только 2 из 5 HMAC-признаков hw_binding (ниже порога threshold_k = 3). Сервер переходит строго в режим DRIFT_READ_ONLY (INV-BILL-2): все отчёты, ОСВ, печать первички и экспорт остаются полностью доступными персоналу завода. Администратор экспортирует подписанный инстансом запрос rebind_request.jcs с новыми отпечатками оборудования на внешний носитель, загружает его через интернет-терминал в портал лицензирования Axioma и импортирует обратно подписанный Ed25519 + JCS конверт .axlic, штатно снимающий ограничение записи без подключения завода к интернету.

#### Сценарий 10. Даунгрейд тарифа холдинга с 6 до 2 юрлиц при сборке консолидированного P&L и Баланса за прошлый закрытый год

После даунгрейда тарифа 2 выбранных собственником юрлица остаются в quota_mode = 'FULL_RW', а 4 остальных переводятся ревизией Tariffler в READ_ONLY_OVER_QUOTA, где триггер fn_assert_org_write_admissible блокирует проведение любых новых операций (SQLSTATE '25006'). При этом чтение их исторических данных полностью открыто (INV-BILL-2), а движок консолидации проверяет допустимость прогона по периоду отчёта: для прошлого закрытого финансового года (в котором записи этих 4 компаний были законно проведены в рамках действовавшей квоты) виртуальный контур Elimination_Entity беспрепятственно собирает и элиминирует консолидированный P&L и Баланс всех 6 участников без возможности обойти текущую квоту на ввод новых документов.

### 8.2. Инварианты безопасности и блокирующие CI-гейты Сессии 2

| **Код инварианта** | **Архитектурный закон платформы AiFina 2.0** | **Блокирующий автоматический гейт в CI (packages/erp-sdk и aifina-server)** |
| --- | --- | --- |
| **INV-TENANT-RLS-FORCE** | Все тенантные таблицы Data Plane работают с ENABLE + FORCE ROW LEVEL SECURITY и политикой axg_tenant AS RESTRICTIVE под NOSUPERUSER NOBYPASSRLS ролью строго внутри runTx (set_config(..., true)). | [EXISTING SDK] bin/rls_ci_diff.dart + [NEW/PROPOSED] bin/pooler_tx_lint.dart (запрет PREPARE, сессионного SET и pg_advisory_lock вне транзакции68). |
| **INV-PLACEMENT-EPOCH** | Пишущая транзакция отклоняется с SQLSTATE '55000', если axioma.placement_epoch не совпадает с sys_org_local_epoch.active_epoch или поднят флаг write_fenced = TRUE. | Chaos-тест [NEW/PROPOSED] test/migration/online_pod_evacuation_chaos_test.dart (параллельная запись 50 потоков в момент переключения эпохи: 0 потерь и 0 дублей ULID). |
| **INV-PARTNER-HANDOVER** | Владелец ИНН (L1/L2) разрывает связь с бухфирмой L0 односторонне в 1 клик с переходом в 14d GRACE_RW → self_pay и гашением сессий и делегирований партнёра за < 1 с. | Интеграционный гейт [NEW/PROPOSED] test/partner/hostile_unlink_and_cascade_revoke_test.dart (проверка мгновенного отказа по 12 authz_delegation без SQL-запросов в клиентские БД). |
| **INV-CONSOL-RSBU-IMMUTABLE** | Модуль консолидации физически лишён прав записи в строки с book = 'RSBU'; каждый прогон в MGMT_ELIM обязан сохранять тождество Σд = Σк до копейки. | Property-based тест [NEW/PROPOSED] test/consolidation/vgo_5classes_kopeck_invariant_test.dart на графах сделок с НДС 22% / 5% / УСН, НПЗ, ФСБУ 25/2018 и IAS 21 CTA. |
| **INV-PII-ZERO-LEDGER** | В таблицах fin_*, tax_*, sys_audit_record, ai_turn хранятся только суррогатные subject_ulid; крипто-шреддинг стирает DEK_subject и pii_vault_blind_index без мутации леджера. | Гейт [NEW/PROPOSED] bin/pii_ledger_leak_gate.dart (проверка отсутствия ПДн в дампах леджера и неизменности хэш-цепочки sys_audit_record после крипто-шреддинга и выпуска Акта РКН № 179). |
| **INV-SQLITE-LOCAL-ONLY** | Standalone SQLite шифруется sqlite3mc (chacha20) и блокирует открытие файлов на NFS / SMB / CIFS / FUSE / CFAPI / Cloud-Sync путях до вызова sqlite3_open_v2. | Матричный FFI-гейт [NEW/PROPOSED] test/storage/storage_safety_gate_os_test.dart на раннерах Windows, Linux и macOS (проверка 0x9000001A, FileRemoteProtocolInfo и statfs). |
| **INV-JCS-AUTH-FENCE** | Все конверты лицензий и RuntimeAuthorityToken канонизируются строго по RFC 8785 JCS (UTF-16 code units); при откате эпохи БД внешние воркеры блокируются до сверки Reconciliation Mode. | Векторный тест [UPSTREAM PR] test/jcs/rfc8785_surrogate_vectors_test.dart (пара U+E000 против U+1F600 и отказ на U+DEAD30) + [NEW/PROPOSED] test/authority/pitr_outbox_quarantine_test.dart. |

#### Источники

- PostgreSQL 19 Released!, [https://www.postgresql.org/about/news/postgresql-19-released-3449/](https://www.postgresql.org/about/news/postgresql-19-released-3449/)

- PostgreSQL 19.0 Release Notes, [https://www.postgresql.org/docs/release/19.0/](https://www.postgresql.org/docs/release/19.0/)

- odyssey/docs/features/pooling.md at master - GitHub, [https://github.com/yandex/odyssey/blob/master/docs/features/pooling.md?ref=revisit.tech](https://github.com/yandex/odyssey/blob/master/docs/features/pooling.md?ref=revisit.tech)

- Odyssey 1.3 released - PostgreSQL, [https://www.postgresql.org/about/news/odyssey-13-released-2476/](https://www.postgresql.org/about/news/odyssey-13-released-2476/)

- Held hostage over subscription by Xero Partner - Reddit, [https://www.reddit.com/r/xero/comments/1jt545f/held_hostage_over_subscription_by_xero_partner/](https://www.reddit.com/r/xero/comments/1jt545f/held_hostage_over_subscription_by_xero_partner/)

- How to Transfer Your Xero Subscription: A Small Business Guide, [https://www.xportmydata.com/blog/post/111958/how-to-transfer-your-xero-subscription/](https://www.xportmydata.com/blog/post/111958/how-to-transfer-your-xero-subscription/)

- What Are Design Tokens? And Why Should You Use Them, [https://www.supernova.io/blog/what-are-design-tokens](https://www.supernova.io/blog/what-are-design-tokens)

- [https://www.designtokens.org/tr/2025.10/color/](https://www.designtokens.org/tr/2025.10/color/)

- Design Tokens Technical Reports 2025.10, [https://www.designtokens.org/tr/2025.10/](https://www.designtokens.org/tr/2025.10/)

- System - Typst Documentation, [https://typst.app/docs/reference/foundations/sys/](https://typst.app/docs/reference/foundations/sys/)

- Automated PDF Generation with Typst, [https://typst.app/blog/2025/automated-generation/](https://typst.app/blog/2025/automated-generation/)

- [https://upravlenie-kholdingom.ru/blog/sverka-i-jeliminacija-vnutrigruppovyh-oborotov-v-1s-upravlenie-holdingom/](https://upravlenie-kholdingom.ru/blog/sverka-i-jeliminacija-vnutrigruppovyh-oborotov-v-1s-upravlenie-holdingom/)

- NetSuite Applications Suite - Elimination Subsidiaries, [https://docs.oracle.com/en/cloud/saas/netsuite/ns-online-help/section_N268759.html](https://docs.oracle.com/en/cloud/saas/netsuite/ns-online-help/section_N268759.html)

- Опубликованы методические рекомендации по НДС для, [https://www.nalog.gov.ru/rn77/news/activities_fts/16594137/](https://www.nalog.gov.ru/rn77/news/activities_fts/16594137/)

- Основные корректировки при трансформации отчетности в МСФО, [http://www.msfofm.ru/transformation/100-transformation-adjustments](http://www.msfofm.ru/transformation/100-transformation-adjustments)

- Сроки хранения документов кадрового, бухгалтерского и, [https://uchetipravo.biz/post1111/](https://uchetipravo.biz/post1111/)

- Сроки хранения бухгалтерских и налоговых документов: полная, [https://altera-audit.ru/news/sroki-hraneniya-dokumentov](https://altera-audit.ru/news/sroki-hraneniya-dokumentov)

- Какие сроки хранения акта об уничтожении персональных, [https://elcode.ru/service/news/populyarnie-voprosy-otvety/kakie-sroki-hraneniya-akta-ob-unichtozhenii-person](https://elcode.ru/service/news/populyarnie-voprosy-otvety/kakie-sroki-hraneniya-akta-ob-unichtozhenii-person)

- hook.md - sqlite3.dart - GitHub, [https://github.com/simolus3/sqlite3.dart/blob/main/sqlite3/doc/hook.md](https://github.com/simolus3/sqlite3.dart/blob/main/sqlite3/doc/hook.md)

- SQLite3 Multiple Ciphers - SignPath Foundation, [https://signpath.org/projects/sqlite3-multiple-ciphers/](https://signpath.org/projects/sqlite3-multiple-ciphers/)

- SQL Pragmas | SQLite3 Multiple Ciphers - Ulrich Telle, [https://utelle.github.io/SQLite3MultipleCiphers/docs/configuration/config_sql_pragmas/](https://utelle.github.io/SQLite3MultipleCiphers/docs/configuration/config_sql_pragmas/)

- statfs(2) - Linux manual page - man7.org, [https://man7.org/linux/man-pages/man2/statfs.2.html](https://man7.org/linux/man-pages/man2/statfs.2.html)

- OS： windows系统编程（win32） - lnlidawei - 博客园, [https://www.cnblogs.com/lnlidawei/p/15678035.html](https://www.cnblogs.com/lnlidawei/p/15678035.html)

- CfGetPlaceholderStateFromAttrib, [https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfgetplaceholderstatefromattributetag](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfgetplaceholderstatefromattributetag)

- Frequently asked questions | SQLite3 Multiple Ciphers - Ulrich Telle, [https://utelle.github.io/SQLite3MultipleCiphers/docs/faq/faq_overview/](https://utelle.github.io/SQLite3MultipleCiphers/docs/faq/faq_overview/)

- backup is not creating a encrypted db · Issue #46 - GitHub, [https://github.com/m4heshd/better-sqlite3-multiple-ciphers/issues/46](https://github.com/m4heshd/better-sqlite3-multiple-ciphers/issues/46)

- Migration Guide - Litestream, [https://litestream.io/docs/migration/](https://litestream.io/docs/migration/)

- [https://github.com/benbjohnson/litestream/issues/177](https://github.com/benbjohnson/litestream/issues/177)

- RFC 8785: JSON Canonicalization Scheme (JCS), [https://www.rfc-editor.org/info/rfc8785/](https://www.rfc-editor.org/info/rfc8785/)

- Idea: canonical / deterministic serialization (RFC 8785 JCS) #5297, [https://github.com/nlohmann/json/issues/5297](https://github.com/nlohmann/json/issues/5297)

- О таблице требований — Экстерн - Контур.Помощь, [https://support.kontur.ru/extern/51603-vozmozhnosti_tablicy_trebovanij](https://support.kontur.ru/extern/51603-vozmozhnosti_tablicy_trebovanij)

- Обслуживающая и уполномоченная бухгалтерия - Saby, [https://saby.ru/help/sbis24/upb](https://saby.ru/help/sbis24/upb)

- Централизованный аудит качества учета в базах 1С клиентов, [https://1cbo.ru/partneram/box/technology/centralizovannyy_audit_kachestva_ucheta_v_bazah_1s_klientov/](https://1cbo.ru/partneram/box/technology/centralizovannyy_audit_kachestva_ucheta_v_bazah_1s_klientov/)

- Роботы в бухгалтерии: итоги года и рост эффективности - Кнопка, [https://knopka.com/blog/category/sobytiya-knopki/tpost/99a9hx0le1-cherez-god-posle-vnedreniya-robotov-chto](https://knopka.com/blog/category/sobytiya-knopki/tpost/99a9hx0le1-cherez-god-posle-vnedreniya-robotov-chto)

- 1С:ERP. Управление холдингом Редакция 3.2, [https://v8.1c.ru/upload/iblock/fa5/xnobi5nyggc47smoh8158afshjw0bhio.pdf](https://v8.1c.ru/upload/iblock/fa5/xnobi5nyggc47smoh8158afshjw0bhio.pdf)

- [https://www.1cbit.ru/blog/sverka-i-eliminatsiya-vnutrigruppovykh-oborotov-v-1s/](https://www.1cbit.ru/blog/sverka-i-eliminatsiya-vnutrigruppovykh-oborotov-v-1s/)

- Миссия невыполнима. Общие реквизиты разделители против, [https://infostart.ru/1c/articles/1706475/](https://infostart.ru/1c/articles/1706475/)

- Service_manager — информация о менеджере сервиса Фреш, [https://its.1c.ru/db/content/freshsm/src/141875381.html](https://its.1c.ru/db/content/freshsm/src/141875381.html)

- Глава 17. Обновление версии информационной базы, [https://its.1c.ru/db/content/freshex1/src/%D0%B3%D0%BB%D0%B0%D0%B2%D0%B0%2017.%20%D0%BE%D0%B1%D0%BD%D0%BE%D0%B2%D0%BB%D0%B5%D0%BD%D0%B8%D0%B5%20%D0%B2%D0%B5%D1%80%D1%81%D0%B8%D0%B8%20%D0%B8%D0%BD%D1%84%D0%BE%D1%80%D0%BC%D0%B0%D1%86%D0%B8%D0%BE%D0%BD%D0%BD%D0%BE%D0%B9%20%D0%B1%D0%B0%D0%B7%D1%8B.htm](https://its.1c.ru/db/content/freshex1/src/%D0%B3%D0%BB%D0%B0%D0%B2%D0%B0%2017.%20%D0%BE%D0%B1%D0%BD%D0%BE%D0%B2%D0%BB%D0%B5%D0%BD%D0%B8%D0%B5%20%D0%B2%D0%B5%D1%80%D1%81%D0%B8%D0%B8%20%D0%B8%D0%BD%D1%84%D0%BE%D1%80%D0%BC%D0%B0%D1%86%D0%B8%D0%BE%D0%BD%D0%BD%D0%BE%D0%B9%20%D0%B1%D0%B0%D0%B7%D1%8B.htm)

- Разделение баз данных в 1С:Фреш по организациям и удаление, [https://www.youtube.com/watch?v=FnGXd9RLDS4](https://www.youtube.com/watch?v=FnGXd9RLDS4)

- [https://1cbo.ru/klientam/chavo/buhservice/stoimost_bukhgalterskogo_obsluzhivaniya/](https://1cbo.ru/klientam/chavo/buhservice/stoimost_bukhgalterskogo_obsluzhivaniya/)

- PostgreSQL 19 features I'm excited about - Bytebase, [https://www.bytebase.com/blog/postgres-19-features-im-excited-about/](https://www.bytebase.com/blog/postgres-19-features-im-excited-about/)

- [https://support.kontur.ru/extern/39047-o_tablice_otchetnosti](https://support.kontur.ru/extern/39047-o_tablice_otchetnosti)

- Saby Buhta: все для обслуживающих бухгалтерий, [https://link.sbis.ru/news/e58b8ee6-8232-4b18-92e8-508c92418558](https://link.sbis.ru/news/e58b8ee6-8232-4b18-92e8-508c92418558)

- Добавить разового клиента для потоковой сдачи, [https://saby.ru/help/sbis24/upb/set/sender_client/onetime_client](https://saby.ru/help/sbis24/upb/set/sender_client/onetime_client)

- I'm an accountant - Pennylane, [https://www.pennylane.com/us](https://www.pennylane.com/us)

- Choosing a Pennylane Accounting Firm in France | Hayot Expertise, [https://hayot-expertise.fr/en/blog/pennylane-accountant-2026-what-you-really-need-to-look-at](https://hayot-expertise.fr/en/blog/pennylane-accountant-2026-what-you-really-need-to-look-at)

- Pennylane E-Invoicing Review 2026: Factur-X, Chorus Pro & PDP, [https://www.eu-einvoicing.com/france/software/pennylane-e-invoicing-review-2026](https://www.eu-einvoicing.com/france/software/pennylane-e-invoicing-review-2026)

- Accounting Workflow Software for Practices - Dext, [https://dext.com/en/partner/product/improve-workflows](https://dext.com/en/partner/product/improve-workflows)

- How To Move Clients Onto Direct Debit Using Your Xero Partner, [https://rechargly.com/blog/how-to-move-clients-onto-direct-debit-using-your-xero-partner-discount](https://rechargly.com/blog/how-to-move-clients-onto-direct-debit-using-your-xero-partner-discount)

- Change the subscriber for an organisation in your practice, [https://central.xero.com/0/article/Change-the-subscriber-for-an-organisation-in-your-practice](https://central.xero.com/0/article/Change-the-subscriber-for-an-organisation-in-your-practice)

- Инструменты сверки и элиминации ВГО в 1С Управление, [https://1cpt.ru/functions/instrumenty-vgo/](https://1cpt.ru/functions/instrumenty-vgo/)

- ЭЛИМОСИПЕД. Элиминация внутригрупповых оборотов товаров, [https://infostart.ru/1c/articles/77494/](https://infostart.ru/1c/articles/77494/)

- SAP ICMR - Intercompany Matching and Reconciliation - concellens, [https://concellens.de/en/solutions/icmr/](https://concellens.de/en/solutions/icmr/)

- NetSuite Intercompany Transactions and Eliminations - Tim Dietrich, [https://timdietrich.me/blog/netsuite-intercompany-transactions-eliminations/](https://timdietrich.me/blog/netsuite-intercompany-transactions-eliminations/)

- Matching, Reconciliation & Elimination - SAP Community, [https://community.sap.com/t5/enterprise-resource-planning-blog-posts-by-sap/matching-reconciliation-amp-elimination/ba-p/13461828](https://community.sap.com/t5/enterprise-resource-planning-blog-posts-by-sap/matching-reconciliation-amp-elimination/ba-p/13461828)

- Navigating Financial Consolidation Challenges with SAP Group, [https://deloitte-engineering.github.io/2025/navigating-financial-consolidation-SAP-Group-Reporting/](https://deloitte-engineering.github.io/2025/navigating-financial-consolidation-SAP-Group-Reporting/)

- Eliminations in Group Reporting with the use of ICMR, [https://community.sap.com/t5/enterprise-resource-planning-q-a/eliminations-in-group-reporting-with-the-use-of-icmr/qaq-p/12643024](https://community.sap.com/t5/enterprise-resource-planning-q-a/eliminations-in-group-reporting-with-the-use-of-icmr/qaq-p/12643024)

- NetSuite Intercompany Elimination: Native vs. Custom - SuitePacific, [https://suitepacific.com/netsuite-intercompany-elimination-native-vs-custom](https://suitepacific.com/netsuite-intercompany-elimination-native-vs-custom)

- Shard Balancing: Moving Shops Confidently with Zero-Downtime at, [https://shopify.engineering/mysql-database-shard-balancing-terabyte-scale](https://shopify.engineering/mysql-database-shard-balancing-terabyte-scale)

- A Look at Isolating Tenants To Improve Database Performance, [https://www.citusdata.com/blog/2017/03/15/a-look-at-isolating-tenants/](https://www.citusdata.com/blog/2017/03/15/a-look-at-isolating-tenants/)

- Multitenant Applications - Citus for PostgreSQL - Microsoft Learn, [https://learn.microsoft.com/en-us/postgresql/citus/tutorial-multi-tenant?view=citus-14](https://learn.microsoft.com/en-us/postgresql/citus/tutorial-multi-tenant?view=citus-14)

- Multitenancy with Neon - Neon Docs, [https://neon.com/docs/guides/multitenancy](https://neon.com/docs/guides/multitenancy)

- Tenant Management - Nile Documentation, [https://www.thenile.dev/docs/tenant-virtualization/tenant-management](https://www.thenile.dev/docs/tenant-virtualization/tenant-management)

- Architecture of Nile Postgres - Nile Documentation, [https://www.thenile.dev/docs/getting-started/architecture](https://www.thenile.dev/docs/getting-started/architecture)

- Prepared Statements in Transaction Mode for PgBouncer, [https://www.crunchydata.com/blog/prepared-statements-in-transaction-mode-for-pgbouncer](https://www.crunchydata.com/blog/prepared-statements-in-transaction-mode-for-pgbouncer)

- PgBouncer explained: pooling modes, settings and pitfalls - Upclass.ai, [https://upclass.ai/blog/pgbouncer-connection-pooling/](https://upclass.ai/blog/pgbouncer-connection-pooling/)

- pgBouncer: Transaction vs Session Pooling - UpSystems.net, [https://upsystems.net/blog/pgbouncer-transaction-vs-session-pooling](https://upsystems.net/blog/pgbouncer-transaction-vs-session-pooling)

- Secure Software Updates via TUF — Part 1 - Medium, [https://medium.com/@mulgundmath/secure-software-updates-via-tuf-part-1-f9bbb34bcbbc](https://medium.com/@mulgundmath/secure-software-updates-via-tuf-part-1-f9bbb34bcbbc)

- The Update Framework (TUF) Guide: Secure Software Updates, [https://nhimg.org/the-update-framework-tuf-guide](https://nhimg.org/the-update-framework-tuf-guide)

- [https://github.com/benbjohnson/litestream/releases](https://github.com/benbjohnson/litestream/releases)

- Postgresql Release Notes - November 2026 Latest Updates, [https://releasebot.io/updates/postgresql](https://releasebot.io/updates/postgresql)

- PostgreSQL 19: New Features, Performance & Upgrade Guide, [https://kritimyantra.com/blogs/postgresql-19-new-features-performance-upgrade-guide](https://kritimyantra.com/blogs/postgresql-19-new-features-performance-upgrade-guide)

- PostgreSQL 19: New Features, Performance & Upgrade Guide, [https://www.geopits.com/blog/postgresql-19-new-features-performance-upgrade-guide](https://www.geopits.com/blog/postgresql-19-new-features-performance-upgrade-guide)

- PostgreSQL 19: Security Changes and Preparing with Atlas, [https://atlasgo.io/blog/2026/11/12/postgres-19](https://atlasgo.io/blog/2026/11/12/postgres-19)

- PostgreSQL Connection Pooling Guide: PgBouncer vs Odyssey, [https://www.mafiree.com/blog/postgresql-connection-pooling-pgbouncer-vs-odyssey](https://www.mafiree.com/blog/postgresql-connection-pooling-pgbouncer-vs-odyssey)

- PgBouncer features, [https://www.pgbouncer.org/features.html](https://www.pgbouncer.org/features.html)

- Managing PostgreSQL connections | Yandex Cloud - Documentation, [https://yandex.cloud/en/docs/managed-postgresql/concepts/pooling](https://yandex.cloud/en/docs/managed-postgresql/concepts/pooling)

- are prepared statements supported in transaction pooling mode? #16, [https://github.com/yandex/odyssey/issues/16](https://github.com/yandex/odyssey/issues/16)

- Why is max_prepared_statements = 1 allowing multiple prepared, [https://stackoverflow.com/questions/79415310/why-is-max-prepared-statements-1-allowing-multiple-prepared-statements-in-pgbo](https://stackoverflow.com/questions/79415310/why-is-max-prepared-statements-1-allowing-multiple-prepared-statements-in-pgbo)

- PgBouncer, Prepared Statements, and Picking the Right Pool Mode, [https://mikepultz.com/2026/09/pgbouncer-prepared-statements-and-picking-the-right-pool-mode/](https://mikepultz.com/2026/09/pgbouncer-prepared-statements-and-picking-the-right-pool-mode/)

- PostgreSQL 17: transaction_timeout - dbi services Blog, [https://www.dbi-services.com/blog/postgresql-17-transaction_timeout/](https://www.dbi-services.com/blog/postgresql-17-transaction_timeout/)

- Parameters in Azure Database for PostgreSQL Flexible Server, [https://learn.microsoft.com/en-us/azure/postgresql/parameters/concepts-parameters](https://learn.microsoft.com/en-us/azure/postgresql/parameters/concepts-parameters)

- Documentation: 19: 19.11. Client Connection Defaults - PostgreSQL, [https://www.postgresql.org/docs/current/runtime-config-client.html](https://www.postgresql.org/docs/current/runtime-config-client.html)

- Documentation: 9.2: Resource Consumption - PostgreSQL, [https://www.postgresql.org/docs/9.2/runtime-config-resource.html](https://www.postgresql.org/docs/9.2/runtime-config-resource.html)

- temp_file_limit parameter - PostgreSQL Documentation, [https://postgresqlco.nf/doc/en/param/temp_file_limit/](https://postgresqlco.nf/doc/en/param/temp_file_limit/)

- Managing temporary files with PostgreSQL - AWS Documentation, [https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/PostgreSQL.ManagingTempFiles.html](https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/PostgreSQL.ManagingTempFiles.html)

- Налоговая в поисках схем дробления стала проверять IP- и MAC, [https://www.dp.ru/a/2025/10/30/nalogovaja-v-poiskah-shem-droblenija](https://www.dp.ru/a/2025/10/30/nalogovaja-v-poiskah-shem-droblenija)

- Наиболее распространенные признаки дробления бизнеса по, [https://www.1cbit.ru/blog/naibolee-rasprostranennye-priznaki-drobleniya-biznesa-po-mneniyu-fns/](https://www.1cbit.ru/blog/naibolee-rasprostranennye-priznaki-drobleniya-biznesa-po-mneniyu-fns/)

- Как налоговики используют IP-адреса для обвинения компаний в, [https://legalbis.ru/tpost/t8dpd2sz71-kak-nalogoviki-ispolzuyut-ip-adresa-dlya](https://legalbis.ru/tpost/t8dpd2sz71-kak-nalogoviki-ispolzuyut-ip-adresa-dlya)

- РАЗОБЛАЧЕНИЕ: Как ФНС использует цифровые следы для, [https://vc.ru/legal/2723657-kak-fns-vyyavlyaet-droblenie-biznesa-7-priznakov](https://vc.ru/legal/2723657-kak-fns-vyyavlyaet-droblenie-biznesa-7-priznakov)

- Использование налоговыми органами сведений об IP- и MAC, [https://e.nalogoved.ru/693429](https://e.nalogoved.ru/693429)

- Дробление бизнеса: признаки и защита при проверке ФНС, [https://tarasenko.online/nalogovyye-spory/drobleniye-biznesa](https://tarasenko.online/nalogovyye-spory/drobleniye-biznesa)

- Дробление бизнеса: что считается схемой ухода от налогов, [https://e-kontur.ru/enquiry/2052/droblenie-biznesa-chto-schitaetsya-shemoy-uhoda-ot-nalogov](https://e-kontur.ru/enquiry/2052/droblenie-biznesa-chto-schitaetsya-shemoy-uhoda-ot-nalogov)

- Сервис Saby Buhta (СБИС). Решение для обслуживающей, [https://sbis-infosystem.ru/saby-buhta/](https://sbis-infosystem.ru/saby-buhta/)

- Design Tokens Format Module 2025.10, [https://www.designtokens.org/tr/2025.10/format/](https://www.designtokens.org/tr/2025.10/format/)

- Design tokens and the DTCG 2025.10 format, in plain words, [https://opendesigner.dev/docs/design-tokens/](https://opendesigner.dev/docs/design-tokens/)

- Design Tokens Community Group颜色模块深度指南 - CSDN博客, [https://blog.csdn.net/gitblog_00494/article/details/157016336](https://blog.csdn.net/gitblog_00494/article/details/157016336)

- Clarify use of quotes with `sys.inputs` in docs · Issue #8177 - GitHub, [https://github.com/typst/typst/issues/8177](https://github.com/typst/typst/issues/8177)

- [unknown_url](http://docs.google.com/unknown_url)

- Вопрос-ответ: "Консолидация: Внутригрупповые продажи", [https://dipifr-academy.ru/vopros-otvet-konsolidatsiya-vnutrigruppovyye-prodazhi](https://dipifr-academy.ru/vopros-otvet-konsolidatsiya-vnutrigruppovyye-prodazhi)

- Справочник хозяйственных операций. 1С:Бухгалтерия 8 - 1С:ИТС, [https://its.1c.ru/db/hoosn](https://its.1c.ru/db/hoosn)

- ФСБУ 25/2018 в 2027 году: учет аренды, ППА, обязательства и, [https://www.klerk.ru/blogs/klerk/718163/](https://www.klerk.ru/blogs/klerk/718163/)

- ФСБУ 25/2018 "Бухгалтерский учет аренды": ответы на часто, [https://1c-prime.ru/articles/aktualnye-prakticheskie-razyasneniya-za-2025-god/fsbu-25-2018-bukhgalterskiy-uchet-arendy-otvety-na-chasto-zadavaemye-voprosy/](https://1c-prime.ru/articles/aktualnye-prakticheskie-razyasneniya-za-2025-god/fsbu-25-2018-bukhgalterskiy-uchet-arendy-otvety-na-chasto-zadavaemye-voprosy/)

- ФСБУ 25/2018: пример применения нового стандарта учёта, [https://www.moedelo.org/club/upravlencheskiy-uchet/fsbu-25-2018-novye-s-2022-goda](https://www.moedelo.org/club/upravlencheskiy-uchet/fsbu-25-2018-novye-s-2022-goda)

- NetSuite intercompany elimination - Oakridge Global Consulting, [https://www.oakridgeglobalconsulting.com/blog/netsuite-intercompany-elimination-explained.html](https://www.oakridgeglobalconsulting.com/blog/netsuite-intercompany-elimination-explained.html)

- Сроки хранения персональных данных - Бухэксперт, [https://buhexpert8.ru/zkn-bu/deloproizvodstvo/sroki-hraneniya-personalnyh-dannyh.html](https://buhexpert8.ru/zkn-bu/deloproizvodstvo/sroki-hraneniya-personalnyh-dannyh.html)

- Срок хранения согласия на обработку персональных данных, [https://www.kontur-extern.ru/info/56049-srok_xraneniya_personalnyx_dannyx_rabotnikov](https://www.kontur-extern.ru/info/56049-srok_xraneniya_personalnyx_dannyx_rabotnikov)

- UPGRADING_TO_V3.md - sqlite3.dart - GitHub, [https://github.com/simolus3/sqlite3.dart/blob/main/UPGRADING_TO_V3.md](https://github.com/simolus3/sqlite3.dart/blob/main/UPGRADING_TO_V3.md)

- SQLite3MultipleCiphers 安装和配置指南 - CSDN博客, [https://blog.csdn.net/gitblog_09308/article/details/142225285](https://blog.csdn.net/gitblog_09308/article/details/142225285)

- sqlite3.dart/tool/build_sqlite.dart at main · simolus3/sqlite3 ... - GitHub, [https://github.com/simolus3/sqlite3.dart/blob/main/tool/build_sqlite.dart](https://github.com/simolus3/sqlite3.dart/blob/main/tool/build_sqlite.dart)

- Issues opening a database using SQLCipher - sqlite3.dart - GitHub, [https://github.com/simolus3/sqlite3.dart/issues/302](https://github.com/simolus3/sqlite3.dart/issues/302)

- Encrypting a Plaintext SQLite Database to Use SQLCipher - Zetetic, [https://www.zetetic.net/sqlcipher/encrypting-plaintext-databases/](https://www.zetetic.net/sqlcipher/encrypting-plaintext-databases/)

- SQLite 船端运维实战：WAL / 备份/ 加密与损坏恢复原创 - CSDN博客, [https://blog.csdn.net/a15242316443/article/details/165473656](https://blog.csdn.net/a15242316443/article/details/165473656)

- C Interface | SQLite3 Multiple Ciphers - Ulrich Telle, [https://utelle.github.io/SQLite3MultipleCiphers/docs/configuration/config_capi/](https://utelle.github.io/SQLite3MultipleCiphers/docs/configuration/config_capi/)

- Sensitive data storage – 도움말 센터, [https://support.brave.app/hc/ko/articles/29808985123085-Sensitive-data-storage](https://support.brave.app/hc/ko/articles/29808985123085-Sensitive-data-storage)

- CryptProtectData function (dpapi.h) - Win32 apps | Microsoft Learn, [https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata)

- CryptUnprotectData function (dpapi.h) - Win32 apps - Microsoft Learn, [https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptunprotectdata](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptunprotectdata)

- Mac equivalent for CryptProtectData and CryptUnProtectData, [https://stackoverflow.com/questions/2966732/mac-equivalent-for-cryptprotectdata-and-cryptunprotectdata](https://stackoverflow.com/questions/2966732/mac-equivalent-for-cryptprotectdata-and-cryptunprotectdata)

- GitHub - davidnussio/envsec, [https://github.com/davidnussio/envsec](https://github.com/davidnussio/envsec)

- SQLite & corruption? : r/sqlite - Reddit, [https://www.reddit.com/r/sqlite/comments/1es9xih/sqlite_corruption/](https://www.reddit.com/r/sqlite/comments/1es9xih/sqlite_corruption/)

- SQLite on a Network Drive or Cloud Folder: Why It Corrupts, [https://sqlite.repair/articles/sqlite-on-network-drive-corruption](https://sqlite.repair/articles/sqlite-on-network-drive-corruption)

- [CFAPI] How can I know if a folder is loaded with placeholders under, [https://learn.microsoft.com/en-us/answers/questions/5607174/cfapi-how-can-i-know-if-a-folder-is-loaded-with-pl](https://learn.microsoft.com/en-us/answers/questions/5607174/cfapi-how-can-i-know-if-a-folder-is-loaded-with-pl)

- mingw-w64/mingw-w64-tools/widl/include/winnt.h at master - GitHub, [https://github.com/mirror/mingw-w64/blob/master/mingw-w64-tools/widl/include/winnt.h](https://github.com/mirror/mingw-w64/blob/master/mingw-w64-tools/widl/include/winnt.h)

- Reparse points / cloud files creating a lot of errors in logs · Issue #4155, [https://github.com/restic/restic/issues/4155](https://github.com/restic/restic/issues/4155)

- statfs(2) - Arch Linux manual pages, [https://man.archlinux.org/man/statfs.2.en](https://man.archlinux.org/man/statfs.2.en)

- GitHub - kappa/yadisk-sync: Linux syncronizer for Yandex.Disk, [https://github.com/kappa/yadisk-sync](https://github.com/kappa/yadisk-sync)

- xlat/fsmagic.h - platform/external/strace - Git at Google, [https://android.googlesource.com/platform/external/strace/+/refs/tags/android-9.0.0_r42/xlat/fsmagic.h](https://android.googlesource.com/platform/external/strace/+/refs/tags/android-9.0.0_r42/xlat/fsmagic.h)

- statfs(2) — Arch manual pages, [https://man.archlinux.org/man/statfs.2.ar](https://man.archlinux.org/man/statfs.2.ar)

- Mac OS X Manual Page For statfs(2) - Apple Developer, [https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/statfs.2.html](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/statfs.2.html)

- Яндекс Диск 4.0: нюансы установки и синхронизации, [https://www.outsidethebox.ms/22664/](https://www.outsidethebox.ms/22664/)

- Синхронизация файлов и папок | Справка - Яндекс, [https://yandex.ru/support/yandex-360/customers/disk/desktop/windows/ru/synchronize](https://yandex.ru/support/yandex-360/customers/disk/desktop/windows/ru/synchronize)

- Updater - TUF documentation - Read the Docs, [https://theupdateframework.readthedocs.io/en/stable/api/tuf.ngclient.updater.html](https://theupdateframework.readthedocs.io/en/stable/api/tuf.ngclient.updater.html)
