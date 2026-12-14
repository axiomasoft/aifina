# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Cloud Infrastructure, PostgreSQL 19 Multi-Tenancy & Container Orchestration Architect, проектировавший плотные, отказоустойчивые облачные SaaS-платформы с изоляцией клиентов (от старта на **1 физическом сервере** до кластера из десятков узлов без преждевременной тяжести Kubernetes) — с глубокой экспертизой в **PostgreSQL 19 + Yandex Odyssey / PgBouncer**, **Docker Engine Security / Compose / Host Deployer Agents**, **Caddy / Traefik / Nginx dynamic subdomain routing + DNS-01 wildcard TLS**, **pgBackRest / WAL-G per-tenant PITR** и защите от «шумных соседей».

Провести предельно глубокое инженерно-инфраструктурное исследование по теме **«Облачный Multi-Tenant Provisioning для AiFina (и переносимо на FlexCRM): Dedicated PG19 DB vs Shared PG19 Pod + `FORCE RLS`, изолированный `Host Deployer Agent`, динамические поддомены `*.aifina.ru`, per-tenant бэкапы/PITR и реальная экономика плотности на 1 сервере»**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-07` (инфраструктурная часть) и вехи `W1-M2` Мастер-плана, закрыв развилку:
1. **`DF-23` — Унифицированный конвейер облачного развёртывания (`Provisioning Saga`) и топология размещения:**
   - выбрать оптимальную стратегию размещения для AiFina на стартовом сервере 32–64 ГБ ОЗУ среди **Опции A (Выделенная PG19 БД + выделенный Docker-контейнер `aifina-server` на каждого облачного клиента — 1-в-1 как в `flexcrm/plan-root`)**, **Опции B (Двухъярусная модель AiFina: Shared PG19 Pod + `Paired FORCE RLS` + общий пул `aifina-server` для Базовой/малых тарифов И Dedicated PG19 DB + отдельный контейнер для Предприятия/Холдингов)** и **Опции C (Dedicated PG19 DB на каждого клиента через `tenant-postgres`, но общий пул stateless `aifina-server` маршрутизирующий соединения через `Yandex Odyssey` — до выделения отдельных контейнеров в Enterprise!)**;
   - спроектировать безопасный **`Host Deployer Agent`** (без выдачи `/var/run/docker.sock` PHP-порталу!), выбор динамического Edge Proxy (**Caddy vs Traefik vs Nginx**) для мгновенного выпуска и переименования поддоменов `*.aifina.ru`, стратегию зашифрованных бэкапов/PITR и честный порог масштабирования с 1 сервера на N серверов!

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина нашей системы на **2026-12-14**.

## 1. Живая серверная база `aifina` и экосистемы (`[EXISTING]`)
- **Сервер `aifina-server` (Rust `Axum 0.8` + `sqlx 0.9`, `[EXISTING]`):**
  - Ультралёгкий нативный бинарник (в отличие от PHP-FPM стека FlexCRM, где 3 контейнера CRM берут до ~4.3 GiB upper bound; типичный RSS одного Rust `aifina-server` с кэшем WASM/студии существенно ниже — нужно оценить реально с `Wasmtime =51.0.1` `PoolingAllocationConfig`!).
  - В `crates/aifina-store-pg` **уже реализованы**: 1-RTT 8-GUC пролог `TenantTx`, `Paired FORCE RLS` (`axioma_app` + `axioma_ledger_guard`, `NOBYPASSRLS`), `Yandex Odyssey 1.3+` конфиг (`infra/odyssey/odyssey.conf`), `infra/pg19/docker-compose.tiered-pg19.yml`, 4-секундный `OnlineOrgMover` (переезд организации между Shared Pod и Dedicated DB по `placement_epoch`), `PerOrgTokenBucket` (`<= 4` параллельных OLTP-транзакций на `org_id`, `temp_file_limit = '256MB'`).
  - **Известные живые баги в `deploy/oci/` (починим в `W1-M2`):** `Containerfile.aifina-server` ставит `AIFINA_LISTEN_ADDR`, а `main.rs` читает `AIFINA_BIND_ADDR` (дефолт `127.0.0.1:8080`); также рядом нужен изолированный `aifina-parser-sandbox` (`bwrap` + `libxml2` XSD).
- **Готовый PHP-пакет `tenant-postgres` (`packages/tenant/packages/postgres/`, `[EXISTING]`):**
  - Умеет создавать/клонировать/проверять/экспортировать/удалять/восстанавливать выделенные БД PG19 на клиента.
- **Сравнительный контекст `FlexCRM` (`flexcrm/plan-root/03-provisioning-and-operations.md`):**
  - В `FlexCRM` на 1 сервере используется модель: общий кластер PG19 + выделенная БД `acc_<hex>` из версионированного шаблона + выделенный набор контейнеров на CRM + общий reverse proxy с wildcard TLS DNS-01 `*.flexcrm.ru` + переименование поддомена без смены `account_id` и БД + `IntentWorker` для идемпотентных внешних Docker/DB эффектов.
- **Требование к универсальности (`portal-kit`):** оркестратор `ProvisioningSaga` и `Host Deployer Agent` должны работать **одинаково чисто** и для `AiFina`, и для `FlexCRM`, и для облачной части `AiResto` (меняется только декларативный `DeploymentProfile` продукта!).

## 2. Незыблемые законы безопасности и эксплуатации (L0)
1. **Нулевой доступ публичного портала к Docker Engine:** веб-процесс PHP-портала (`portal.aifina.ru`) **никогда** не монтирует `/var/run/docker.sock` и не имеет права запускать произвольные образы/команды; только подписанные типизированные задания из `Transactional Outbox` с `operation_id`, проверенным SHA-256 `image_digest`, read-only rootfs, непривилегированным UID (`65532:65532`) и жёсткими лимитами cgroups v2 (`MemoryMax`, `CPUQuota`, `PidsMax`).
2. **Жёсткая изоляция клиентов в PG19 и сети:** даже при Shared Pod или общем PG19-кластере клиент A не может прочитать/подключиться к данным клиента B ни на уровне сети/пулера (`Odyssey` per-db routes), ни на уровне ролей (`NOBYPASSRLS` + `Paired FORCE RLS`), ни на уровне объектного хранилища S3/MinIO/SeaweedFS (изолированные префиксы/ключи).
3. **Идемпотентность и доказуемая готовность:** оплаченная строка заказа резервирует `account_id` ДО оплаты; повтор доставки задания не создаёт 2-ю БД или 2-й контейнер; кнопка «Открыть» в кабинете загорается **только** после подтверждённого health-check БД, контейнера, маршрута и HTTPS TLS.
4. **152-ФЗ РФ:** хостинг, бэкапы и ключи шифрования бэкапов для клиентов РФ локализованы на серверах РФ, бэкапы шифруются at-rest до отправки на внешнее хранилище.

## 3. Границы с соседними промптами серии (НЕ дублировать!)
- Доменная архитектура PHP-пакета `portal-kit` и разделение `portal-kit` vs `aifina_cp` — в **`DR-14`**.
- Протокол входа OIDC/Ed25519 JWT+JWKS и XSS-изоляция кук между поддоменами — в **`DR-16`**.
- Упаковка локальных Desktop/LAN-инсталляторов и Docker-сборка мульти-репо `erp-sdk` — в **`DR-17`**.

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерный разбор (актуальность на **конец 2026**!):
1. **Динамический Reverse Proxy + Wildcard TLS (`*.aifina.ru` / `*.flexcrm.ru` + кастомные домены бухфирм White-Label):**
   - **Caddy 2.x (Admin API JSON / Storage / DNS-01 wildcard + On-Demand TLS для кастомных доменов партнёров)** vs **Traefik v3 (Redis/HTTP dynamic provider)** vs **Nginx (OpenResty/njs/reload)**: сравнить latency переключения маршрута, zero-downtime при 500 поддоменах, безопасность `Host/SNI` валидации (защита от domain fronting и host header injection!), расход RAM и простоту эксплуатации на 1–5 серверах.
2. **Контейнерная оркестрация без боли Kubernetes (1 → 5 серверов, 2026):**
   - **Узкий подписанный Rust/Go `Host Deployer Agent` поверх Docker Engine API (per-tenant Compose projects + cgroups v2)** vs **HashiCorp Nomad** vs **Docker Swarm** vs **k3s**: на каком числе клиентов/серверов оправдан переход с single-node Host Deployer на мульти-ноду, как мигрировать без смены `account_id` и поддоменов.
3. **PostgreSQL 19 Multi-Tenancy & Connection Pooling (2026):**
   - Реальный расход RAM/дескрипторов на **100, 500 и 2 000 баз** в одном кластере PG19 (`shared_buffers`, `max_connections`, catalog bloat при >500 БД в одном PG-кластере!) vs Shared Pod с `FORCE RLS` + `Yandex Odyssey 1.3+` (`pool "transaction"`, `pool_reserve_prepared_statement yes`, пер-БД эндпоинты).
   - **Клонирование БД PG19:** `CREATE DATABASE ... TEMPLATE` (`STRATEGY = FILE_COPY` vs `WAL_LOG` в PG 15–19 — подводные камни блокировок шаблонной БД и генерации WAL!) vs применение миграций на свежую БД.
4. **Бэкапы и Per-Tenant PITR (2026):**
   - **pgBackRest** vs **WAL-G** на S3 (Selectel/Yandex Object Storage/MinIO): как восстановить **одну единственную базу/организацию** после ошибки бухгалтера или сбоя без отката соседних 200 клиентов на том же сервере!

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Сравнение 3 топологий размещения AiFina и экономика 1 сервера (`DF-23`)
- Сравнить **Опцию A** (Dedicated PG19 DB + Dedicated `aifina-server` контейнер на каждого клиента), **Опцию B** (2-ярусная: Shared PG19 Pod + общий пул `aifina-server` для Базовой/малых + Dedicated DB/Container для Предприятия/Холдингов) и **Опцию C** (Dedicated PG19 DB на каждого клиента + общий пул `aifina-server` через `Odyssey`, с опцией выделенного контейнера в Enterprise) строго по **8 осям**:
  1. Расчётная **ёмкость одного сервера `64 ГБ ОЗУ / 16 vCPU / 1 ТБ NVMe`** (сколько клиентов поместится с учётом `Wasmtime` пулов, `aifina-parser-sandbox`, PG19, `Odyssey`, `portal-kit`, `billium-rust`, `Redis`, `PubHub`!);
  2. Сила изоляции данных и защита от «шумного соседа» (OOM, CPU, тяжёлый отчёт СКД 2.0, `temp_file_limit`);
  3. Простота и скорость per-tenant восстановления (PITR) и экспорта базы (`Облако → Коробка`);
  4. Скорость provisioning нового клиента после оплаты (`p95` секунд до кнопки «Открыть»);
  5. Проблема PG catalog bloat при росте до 500–2000 выделенных БД;
  6. Совместимость с уже реализованными в `aifina` `Paired FORCE RLS`, `TenantTx` и `OnlineOrgMover`;
  7. Стоимость эксплуатации на 1 клиента (себестоимость в ₽/мес);
  8. Единообразие с моделью `FlexCRM` и переиспользуемость в `portal-kit`.
- **Обязательный артефакт:** Сравнительная таблица `3 опции × 8 осей` + таблица расчёта RAM/CPU бюджета сервера 64 ГБ + формальный вердикт (что берём на Волну 1 и какой наблюдаемый порог запускает следующий ярус в Волне 2!).

## Блок 2. Протокол `ProvisioningSaga`, `Host Deployer Agent` и выбор Edge Proxy (`DF-23`)
- Сравнить **Caddy vs Traefik v3 vs Nginx** для `*.aifina.ru` + `*.flexcrm.ru` + кастомные домены White-Label (DNS-01 wildcard + On-Demand TLS с защитой от DoS-атаки на выпуск сертификатов `ask` endpoint!).
- Спроектировать **полный цикл `ProvisioningSaga` + `Host Deployer Agent`**:
  - Команды агента: `DeployInstance`, `UpdateInstanceImage`, `SuspendInstance`, `ResumeInstance`, `DecommissionInstance`, `InspectInstanceHealth`.
  - Криптография канала `portal-kit → Host Deployer`: Ed25519 подпись + allowlist `image_digest` + `expected_revision` + локальный журнал квитанций (`operation_id`) + cgroups v2 профиль безопасности (`cap_drop: ALL`, `read_only: true`, `no-new-privileges`, `seccomp`, изолированная Docker-сеть).
  - Схема реестра доменов и маршрутов (`prt_domains`: `reserved | active | alias | quarantined`, `route_revision`, атомарное переименование `a7k3m.aifina.ru → romashka.aifina.ru`, отказ на неизвестный `Host` или несогласованный `SNI`).
- **Обязательный артефакт:** Сравнительная таблица `Caddy vs Traefik vs Nginx` + JSON-контракт `HostDeployCommandV1 / HostDeployReceiptV1` + Mermaid `sequenceDiagram` (от оплаты в `billium-rust` до подтверждённого HTTPS-входа на `<slug>.aifina.ru`).

## Блок 3. Бэкапы, Per-Tenant PITR, Наблюдаемость и Масштабирование 1 → N серверов (`DF-23`)
- Спроектировать **production-ready схему бэкапов и восстановления для Волны 1**:
  - Автоматический шифрованный `pgBackRest` / `WAL-G` на внешнее S3 (RPO `<= 5 мин`, RTO `<= 30 мин`), еженедельный автоматический smoke-restore тест!
  - Пошаговый runbook: как восстановить **1 клиента** на момент `T - 2 часа` (и как при этом `RuntimeAuthority` `expected_writer_epoch + 1` гарантирует `0` повторных отправок банковских платёжек и ЭДО!).
- Зафиксировать **минимальный стек наблюдаемости** на 1 сервере без оверинжиниринга (Prometheus/VictoriaMetrics + Alertmanager + GlitchTip + алерты по `disk > 75%`, `RAM PSI`, `PG connections`, `failed provisioning sagas`, `backup age`).
- Показать **бесшовный переход с 1 сервера на 2-й и N-й сервер** (реестр `prt_hosts` с учётом свободной RAM/CPU/диска при размещении новых продаж — zero downtime, zero смены `account_id`/доменов).
- **Обязательный артефакт:** Таблица RPO/RTO и runbook per-tenant restore + таблица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **Зависание или потеря ответа после `CREATE DATABASE` / запуска контейнера:** `Host Deployer` создал БД и контейнер, но упал до возврата ответа порталу — как `IntentWorker` сверяет фактическое состояние по `operation_id`/меткам без создания дубля и без утечки «сиротских» БД/контейнеров.
2. **Нехватка ресурсов на сервере в момент оплаты:** клиент оплатил новый облачный инстанс, но на сервере занято 92% RAM — как предварительная бронь ёмкости (`capacity_reservation` до оплаты) + fallback-очередь/перенос на 2-й хост предотвращают аварию.
3. **«Шумный сосед» запустил тяжёлый отчёт СКД 2.0 на 500k проводок и залил 500 МБ временных файлов:** как `statement_timeout`, `temp_file_limit`, `PerOrgTokenBucket`, `Odyssey` и cgroups v2 защищают остальных 100 клиентов на том же сервере.
4. **Одновременное создание 10 новых клиентов из одной шаблонной БД PG19:** как избежать ошибки `ERROR: source database "template_aifina" is being accessed by other users` при `CREATE DATABASE ... TEMPLATE` (`STRATEGY` / сериализация клона / пул пре-прогретых БД!).
5. **Переименование поддомена `a7k3m.aifina.ru → romashka.aifina.ru` при активных сессиях и вебхуках банков/ЭДО:** жизненный цикл старого адреса (`alias` с 308/предупреждением → `quarantined` против захвата другим клиентом!), синхронизация Edge Proxy и проверка `route_revision`.
6. **Компрометация одного клиентского контейнера (RCE в стороннем плагине или парсере):** как read-only rootfs, отсутствие `/var/run/docker.sock`, сетевая изоляция контейнера, `Odyssey` per-db credentials и `FORCE RLS` сдерживают blast radius строго внутри 1 клиента.
7. **Автоматический массовый выпуск TLS-сертификатов (DoS на On-Demand TLS):** злоумышленник шлёт 10 000 HTTPS-запросов на случайные несуществующие домены `rnd1..10000.evil.com`, указывающие на IP нашего Edge Proxy — как `ask` endpoint и wildcard `*.aifina.ru` полностью блокируют атаку.

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** в облачном multi-tenant provisioning PG19 + Docker + динамических поддоменов, с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** документация PostgreSQL 19 (`CREATE DATABASE STRATEGY`, `FORCE RLS`, `REPACK CONCURRENTLY`), Yandex Odyssey 1.3+, PgBouncer, Docker Engine Security & cgroups v2, Caddy 2 / Traefik v3 / Nginx, pgBackRest / WAL-G, Let's Encrypt DNS-01, актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить на стенде 64 ГБ>]`.
3. **Точность идентификаторов:** сохранять `aifina-server`, `aifina-parser-sandbox`, `aifina-store-pg`, `TenantTx`, `OnlineOrgMover`, `RuntimeAuthority`, `tenant-postgres`, `portal-kit`, `Host Deployer Agent`, `ProvisioningSaga`, `Yandex Odyssey`, `FlexCRM` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, реализующий облачный provisioning в `W1-M2` и чинящий `deploy/oci/`.
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк Multi-Tenant PG19, Reverse Proxy и Container Provisioning (2026)`
   - `## 2. Вердикт по развилке DF-23 (топология размещения и расчёт ёмкости сервера 64 ГБ)`
   - `## 3. Архитектура `ProvisioningSaga`, `Host Deployer Agent` и Edge Proxy (`*.aifina.ru`)`
   - `## 4. Бэкапы, Per-Tenant PITR, наблюдаемость и масштабирование 1 → N серверов`
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`
