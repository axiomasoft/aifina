---
title: "R6 — Расширяемость Dart/Flutter + standalone desktop"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [axioma, research, flutter, dart, plugins, sqlite, serverpod, deployment]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/R6_flutter_extensibility.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/R6_flutter_extensibility.md"
archive_git_blob: 6b661944f985cd4fa4a976cbe1ac47891dfd20a4
---

# R6. Расширяемость Dart/Flutter-приложений + standalone-режим desktop

> Исследование для дизайн-программы Axioma (AxiomaErpSdk / AiFina / AiResto).
> State of art на середину 2026. Все внешние факты — с источниками (раздел «Источники» в конце).
> Контекст: Dart everywhere; Drift поверх SQLite и PostgreSQL; плагины только через AxiomaContext; AI через MCP tools.

## TL;DR — ключевые выводы

1. **Динамической загрузки Dart-кода в AOT нет и не будет** в обозримом горизонте: `dart:mirrors` отключён в AOT, «dynamic modules» в SDK — внутренний эксперимент без публичного API. Плагинная модель Axioma должна быть **compile-time first**: статическая регистрация через генерируемый registry + manifest, расширяемость данными (DSL/схемы/правила), и только потом — интерпретаторы/IPC для особых случаев.
2. **Единственный продакшн-путь «кода после релиза» внутри процесса** — интерпретация: `dart_eval` (жив, 0.8.x, но ~10–20x медленнее обычного Dart по бенчмаркам автора — *уточнено при верификации V2, ранее «10–50x»* — и не полный Dart) или WASM-рантаймы (`wasm_run` на Wasmtime — работает, но third-party). Для десктопа/сервера дополнительный зрелый путь — **out-of-process плагины через subprocess + gRPC** (паттерн HashiCorp go-plugin), он же даёт crash-изоляцию и мультиязычность.
3. **`Isolate.spawnUri` + AOT-снапшоты** реально грузит модули на Dart VM/desktop/server (отдельная isolate group), но: запрещено на iOS, **не поддерживается во Flutter**, сообщения только примитивы/Map — годится для серверных плагинов, не для UI-расширений.
4. **rfw (remote flutter widgets) жив** (линия 1.1.x, 1.1.3 в марте 2026; *версия уточнена при верификации V2*), но нишевый: рендер-движок декларативных виджетов, а не платформа SDUI; публичного продакшн-использования мало. Годится для ограниченных поверхностей (формы, отчёты, дашборды), не для core-UI.
5. **Standalone desktop = аналог файлового режима 1С, но честный**: Flutter + Drift/SQLite в одном процессе, один пользователь на файл. Расшаривание SQLite-файла по сети (NFS/SMB) **запрещено архитектурно** — ломается файловая блокировка, WAL вообще не работает на сетевых ФС (нужна shared memory одной машины) → тихая порча БД. Multi-user = только подъём local server.
6. **Миграция standalone → клиент-сервер**: благодаря Drift (единый schema API SQLite/PG) канонический путь — **не pgloader, а собственный ETL на Dart**: схему в PG создаёт наш же migration-код, данные переливаются потабельно через Drift с валидацией. pgloader жив, но заморожен (последний релиз 2022) — годится как разовый инструмент, не как встроенный в продукт механизм.
7. **Backup SQLite**: `VACUUM INTO` (компактный снапшот, транзакционный) — базовая стратегия для standalone; **Litestream v0.5** (LTX-формат, активно развивается, сентябрь-октябрь 2025) — непрерывная репликация в S3-совместимое хранилище для local-server-режима.
8. **Serverpod 3.0 «Industrial» вышел в декабре 2025** (Relic web server, переписанный auth, ~80 фич; актуальная линия на середину 2026 — **3.4**, 3.4.10; *уточнено V2*): ядро зрелое, но экосистема молодая — миграции привязаны к старту сервера, документация отставала от релиза. Для AiFina cloud — приемлемо при готовности владеть инфрой. **Shelf — зрелый и «тихий»** (1.4.2, редкие релизы, огромное использование), идеален как лёгкий локальный сервер AiResto.
9. **Прецедент «один клиент — три бэкенда» подтверждён**: RustDesk (клиент один, self-hosted = смена endpoint + ключ сервера) и AppFlowy (Flutter+Rust: local-режим на локальном хранилище, cloud-режим = тот же клиент + AppFlowy Cloud/Postgres) — ровно та модель, что нужна Axioma.
10. **Следствие для «идеальной БД»**: одна Drift-схема на оба диалекта возможна, но только в «lowest common denominator»-подмножестве; PG-специфика (JSONB-операторы, partial indexes, exclusion constraints для темпоральных диапазонов) потребует dialect-specific слоя. Темпоральную модель налоговых правил проектировать так, чтобы она выражалась в обоих диалектах (валидность как два столбца `valid_from`/`valid_to` + прикладная проверка пересечений, а не PG-only `EXCLUDE USING gist`) — либо честно принять асимметрию и держать PG-only constraints как «дополнительную страховку» поверх прикладного инварианта.

---

## 1. Плагинные системы в Dart: что реально работает

### 1.1 Жёсткие ограничения AOT

- `dart:mirrors` недоступен во Flutter и в `dart compile exe`/`aot-snapshot` — reflection-discovery невозможен [1][2].
- AOT — whole-program компиляция: нельзя докомпилировать и «влить» новый Dart-код в работающий образ. Модульный AOT (независимая компиляция хоста и плагина с общими типами) официально отвергнут командой Dart из-за потерь в size/perf [7].
- «Dynamic modules» в SDK (`pkg/dynamic_modules`) — активный, но **внутренний эксперимент** (VM + dart2wasm), без публичного API и документации; полагаться нельзя [12].
- Shorebird code push — патчинг Dart-кода через модифицированный Flutter engine; обновляет только Dart, не даёт механизма загрузки произвольных плагинов [13].

### 1.2 Оценка вариантов (a)–(f)

| Вариант | Как работает | Зрелость | Где применимо в Axioma | Ограничения |
|:---|:---|:---|:---|:---|
| **(a) Compile-time регистрация + feature flags** | Генерируемый registry импортирует все плагин-пакеты; manifest per package; включение по флагам/лицензии | **Продакшн-зрелый, отраслевой стандарт** | **Основная модель** для всех платформ (mobile/desktop/server) | Новый плагин = новая сборка; «marketplace» = пересборка дистрибутива (решается CI: сборка per-клиент) |
| **(b) Server-driven UI (rfw)** | Декларативные виджет-деревья из бинарного blob, рендер поверх локальных примитивов | Жив (1.1.3, март 2026; publisher flutter.dev), но нишевый; сеть out of scope — обязателен локальный кэш; мало публичного продакшн-использования [3]. Альтернатива: Stac (агрессивнее продуктизирован) | Кастомные формы/отчёты/дашборды, тюнинг UI per-tenant без пересборки | Не для интерактивных stateful-экранов; нужен свой пайплайн версий/валидации/отката |
| **(c) Out-of-process плагины (subprocess + gRPC)** | Хост запускает плагин-процесс, handshake через stdout, API — gRPC по loopback/unix-socket (паттерн go-plugin: Terraform, Vault) [10] | **Продакшн-зрелый паттерн** (не в Dart-экосистеме как готовый пакет, но `Process.start` + `grpc` Dart покрывают всё) | Desktop/local server: тяжёлые/недоверенные интеграции (драйверы ККТ/фискальники, 1С-коннекторы, сторонние обработки). MCP-серверы Axioma — это уже этот паттерн | Накладные расходы на процесс/сериализацию; не для mobile (iOS запрещает subprocess-исполнение); нужен lifecycle-supervisor |
| **(d) Isolates + isolate groups (`spawnUri` + AOT snapshot)** | `Isolate.spawnUri(plugin.aot)` создаёт отдельную isolate group с плагином | Работает на Dart VM/server/Android; **официально подтверждено командой Dart** [7] | Серверные плагины AiFina/AiResto local server: изоляция heap, независимая выгрузка | **Нет на iOS** (запрет Apple), **spawnUri не поддержан во Flutter**; сообщения только примитивы/List/Map (разные isolate groups не делят типы); нет `Isolate.exit` между группами [6][7] |
| **(e) WASM-модули в Dart-хосте** | `wasm_run` (Wasmtime JIT на desktop/arm64-Android, Wasmi-интерпретатор на iOS) или `wasd` (pure-Dart runtime, WASI Preview 1) | **Экспериментально/early-adopter**. Официальный `package:wasm` — заархивирован; фокус Dart-команды — компиляция *в* WASM, не хостинг [4][5] | Кандидат на «песочницу недоверенных расчётных модулей» (формулы, правила) в перспективе; сейчас — R&D-трек, не в основной план | Third-party рантаймы; низкоуровневый ABI (ручной маршалинг линейной памяти); CVE-надзор за Wasmtime на нас |
| **(f) Hot-reload расширений в JIT на сервере** | `dart run --enable-vm-service` + `hotreloader`/`shelf_hotreload`; VM-сервис перезагружает изменённые библиотеки | Зрелый **как dev-инструмент**; для продакшна не рекомендован (JIT-режим: медленный старт, непредсказуемость) [9] | Dev-режим «обработок» (аналог внешних обработок 1С у разработчика); демо/отладка плагинов | В прод — AOT; hot reload остаётся inner-loop-фичей |
| **(f+) dart_eval (интерпретатор)** | Байткод-компилятор+интерпретатор Dart внутри AOT-приложения; bindings, permission model | Жив и активен (0.8.5, релизы 2026), но: ~10–20x медленнее обычного Dart (бенчмарк автора; *уточнено V2*), нет части языка (generators, extension methods, часть mixins/isolates) [1] | «Скрипты-обработки» уровня формул/валидаторов/трансформаций документов, доставляемые после релиза | Не полный Dart; нельзя строить на нём тяжёлую логику и рендер |

### 1.3 Вердикт по плагинной модели

**Трёхуровневая расширяемость (kernel statically compiled, extensions layered):**

1. **Уровень 1 — данные/DSL (по умолчанию):** manifest, схемы форм, правила, workflow-графы, шаблоны отчётов, темпоральные налоговые правила = **записи в БД, не код**. Это главный уровень расширяемости ERP и главный аргумент за «идеальную БД»: чем больше поведения выражено данными, тем меньше нужна загрузка кода.
2. **Уровень 2 — compile-time плагины:** Dart-пакеты, реализующие контракты AxiomaContext (`FinancePlugin`, `ReceiptPlugin`, `ReportPlugin`…), собираемые генерируемым registry. Дистрибуция через RegHub = дистрибуция исходников/пакетов + сборка, не runtime-загрузка.
3. **Уровень 3 — изолированные исполняемые расширения (точечно):**
   - desktop/local server: subprocess + gRPC (драйверы оборудования, интеграции) и/или `spawnUri`+AOT-снапшоты (server-side);
   - формулы/скрипты после релиза: `dart_eval` в песочнице с permission model;
   - WASM — отложенный R&D-трек.

Антипаттерны, которых избегать: runtime-discovery, «загрузим .dill», один гигантский core-пакет, service locator из виджетов [8].

---

## 2. Модульность крупных Flutter-продуктов

### 2.1 Monorepo: Melos 8 + pub workspaces

- Melos 8 построен вокруг **нативных pub workspaces** (Dart 3.6+): `workspace:` в корневом `pubspec.yaml`, `resolution: workspace` в пакетах; старый melos.yaml-центричный флоу устарел [8].
- Используется экосистемами FlutterFire, Flame, plus_plugins, Stream Chat, Dio, **Drift**, RxDart — модель проверена на масштабе [8].
- Фильтры (`--diff`, dependency-графы) дают selective CI — критично для 13 модулей AxiomaErpSdk.

Соответствует уже принятому решению Axioma (melos 7 запиннен в Implementation Plan) — при старте кода проверить актуальность: **melos 8 + workspaces уже канон 2026** [8].

### 2.2 Паттерн registry + manifest (compile-time)

Каноническая форма для Axioma (соответствует «плагины только через AxiomaContext»):

```dart
abstract interface class AxiomaPlugin {
  String get id;                      // 'finance.vat_ru'
  PluginManifest get manifest;        // версия, capabilities, permissions, min host version
  void register(AxiomaContext ctx);   // DI, маршруты, MCP tools, миграции схемы
}

// generated: сканирование manifests пакетов workspace-скриптом
final axiomaPlugins = <AxiomaPlugin>[FinanceCorePlugin(), RuVatPlugin(), ...];
```

Ключевые дисциплины [8]:
- **One-way dependencies**: app → feature → core; feature-пакеты не импортируют друг друга напрямую — общий контракт выносится в contract-пакет.
- **Manifest как данные**: id, версия, capabilities, permissions, миграционный уровень схемы — manifest плагина обязан декларировать **свои таблицы и миграции**, что напрямую влияет на дизайн БД (реестр `plugin_schema_versions` в ядре).
- DI: Riverpod как app-facing слой (overrides для тестов/сред), get_it — только низкоуровневая инфраструктура за providers [8]. Для Axioma уже запиннен Riverpod 3 — совместимо.

### 2.3 Следствие для БД

Плагинная модель с manifest требует от «идеальной БД»:
- пространство имён таблиц per-plugin (префикс = bounded context);
- реестр версий схем плагинов + ordered migrations per plugin;
- extension-таблицы/JSON-поля для расширения ядерных сущностей плагинами **без ALTER ядра** (паттерн: `entity_attributes` EAV-lite или JSONB/JSON1-колонка `ext` на ядерных таблицах).

---

## 3. Standalone desktop: «файловый режим без стыда»

### 3.1 Архитектура одного процесса

Flutter desktop (Linux/Windows/macOS) + Drift/SQLite в том же процессе. Внутри процесса конкуренция решена: Drift поддерживает работу через background isolate; WAL-режим даёт «много читателей + один писатель» на локальном диске. Это полный функциональный аналог файлового режима 1С, но:

| Свойство | Файловый 1С | Axioma standalone |
|:---|:---|:---|
| Пользователей одновременно | несколько (через сетевую шару, с известными последствиями) | **строго один процесс** — принудительно |
| Целостность | периодические `chdbfl.exe` | ACID SQLite + append-only журнал |
| Backup | копия каталога | `VACUUM INTO` + опц. Litestream |
| Переход в клиент-сервер | конвертация конфигуратором | встроенный ETL SQLite→PG (см. 3.3) |

### 3.2 Почему нельзя расшарить SQLite-файл по сети (обосновать в доках продукта)

Официальная позиция SQLite и разбор [14]:
- Конкурентность SQLite целиком построена на **файловых блокировках ОС** (`fcntl` POSIX / Win32 locks). Никакого lock-сервера нет.
- Реализации блокировок в NFS/SMB **исторически содержат баги**: блокировки локальны для клиента, теряются unlock-сообщения, oplocks/кэширование клиента откладывают видимость записей → два клиента одновременно пишут в один участок файла → **тихая порча БД, которую SQLite предотвратить не может** («there is nothing SQLite can do to prevent it» — официальные доки) [14].
- **WAL-режим на сетевой ФС не работает в принципе**: WAL-индекс живёт в shared memory (`-shm`), «all readers must be on the same machine» [14].
- Официальный «When to use SQLite»: много клиентов по сети → клиент-серверная СУБД, точка [14].

**Продуктовое решение:** standalone-режим Axioma обязан (а) держать БД на локальном диске (детект сетевой ФС при открытии, отказ/предупреждение), (б) держать эксклюзивную блокировку экземпляра (lock-файл + PID), (в) предлагать «поднять сервер» как первый ответ на потребность второго рабочего места. Это стратегическое преимущество над 1С: мы не позволяем пользователю сесть на грабли файлового режима.

### 3.3 Путь миграции standalone → клиент-сервер (SQLite → PostgreSQL)

Инструменты:
- **pgloader** — жив, пакеты в Debian/PG APT есть, но последний тег-релиз 2022, развитие минимальное [15]. Годен для разовых ручных миграций, **не годен как встраиваемый в продукт механизм**.
- `sqlite3 .dump | psql` — хрупко: типовая рыхлость SQLite (TEXT everywhere), несовпадение bool/дат, невалидные FK, сброс sequences [15].
- **Рекомендация 2025-х гайдов и наша**: схему в PG создаёт **собственная система миграций**, данные переливает **собственный ETL** [15].

Для Axioma путь уникально хорош благодаря Drift: **одна и та же Dart-схема открывается и как SQLite (`NativeDatabase`), и как PostgreSQL (`PgDatabase`)** [11] → ETL это ~сотня строк обвязки:

1. Мастер «Перейти на сервер»: приложение открывает обе БД через один Drift-API.
2. Прогон миграций Axioma на пустом PG (схема каноническая, не конвертированная).
3. Потабельная переливка в топологическом порядке FK, батчами, в транзакциях; append-only JournalEntry переносится как есть (иммутабельность упрощает всё).
4. Сверка: row counts + контрольные суммы по журналу (двойная запись даёт встроенный инвариант: Σдебет = Σкредит по каждой проводке и по базе в целом — бесплатный чек миграции).
5. Sequences → `setval(max(id))`; либо (лучше) UUID/ULID-ключи с самого начала — тогда проблемы sequences нет вовсе и «слияние» нескольких standalone-баз в один сервер становится возможным. **Сильный аргумент за глобально-уникальные PK в «идеальной БД»**.
6. Cutover: standalone-режим переключается в client-режим на тот же UI; старый файл — в архив (read-only).

Окно недоступности допустимо (один пользователь мигрирует сам себя) — dual-write не нужен.

### 3.4 Backup-стратегия SQLite

| Механизм | Свойства | Роль в Axioma |
|:---|:---|:---|
| **`VACUUM INTO 'file'`** | Транзакционный снапшот, минимальный размер (дефрагментация), может блокировать писателей на время; официально «alternative to the backup API» [16] | **Базовый**: авто-бэкап по расписанию/при закрытии; экспорт «переносимой базы» |
| **Online Backup API** | Пошаговое копирование, минимальное влияние на писателей, рестартует при конфликтующих записях | Горячий бэкап на local server под нагрузкой |
| **Litestream v0.5** | Непрерывная репликация страниц в S3-совместимое хранилище; новый LTX-формат с иерархической компакцией → point-in-time restore из ~десятка файлов; sidecar-демон; production через config-файл; автор перефокусировался с LiteFS обратно на Litestream (2025) [16][17] | Local server: DR в облако Axioma / self-hosted MinIO. Также кандидат на «фоновый бэкап standalone в облако» как платная фича |
| LiteFS / rqlite / dqlite | Кластерная HA-репликация SQLite | Не нужно: multi-node = PostgreSQL |

---

## 4. Серверный слой: Serverpod 3 и Shelf

### 4.1 Serverpod 3 (статус на середину 2026)

- **3.0 «Industrial» — GA ~8 декабря 2025**; актуальная линия — 3.4 (3.4.10: shared models, generalized caching; *уточнено V2 2026-07-07*) [18].
- Ключевое в 3.0: web-сервер на **Relic** (выведен из experimental), **полностью переписанный модульный auth**, ~80 фич; апгрейд 2.x→3.x — значимые breaking changes в auth и HTTP-слое [18].
- Миграции: генерируются из yaml-моделей, применяются флагом `--apply-migrations` **при старте сервера**; отдельной CLI-команды «только миграции» нет (признано командой); был баг с копированием migrations в Docker-образ [18].
- Зрелость: ядро крепкое (ORM, Redis-кэш, vector DB, UUID), но экосистема молодая: документация отставала от релиза 3.0, нет большого каталога именитых продакшн-кейсов, best practices (zero-downtime, multi-tenant) не кодифицированы [18].

**Следствие для AiFina cloud:** Serverpod 3 приемлем как backbone при «Dart end-to-end» стратегии, но: (а) свои обёртки вокруг миграций в CI/CD, (б) **не отдавать Serverpod ORM владение схемой** — владелец схемы у нас Drift/собственные миграции (единство с AiResto/standalone), Serverpod используется как транспорт/auth/инфраструктура. Это архитектурная развилка, которую надо зафиксировать в ADR: **двух владельцев схемы быть не должно**.

### 4.2 Shelf

Зрелый, «тихий», минимальный: 1.4.2 (релиз ~2023), огромное использование, экосистема (shelf_router, shelf_static) жива [9]. Идеален для local server AiResto: маленький процесс, наш роутинг, наш auth, gRPC/WebSocket рядом. Hot reload (`shelf_hotreload`, `hotreloader` ≥ Dart 3) — dev-only; в прод — AOT-бинарь [9].

---

## 5. Прецеденты self-hosted + cloud из одной кодовой базы

| Проект | Модель | Уроки для Axioma |
|:---|:---|:---|
| **RustDesk** | Один клиент; self-hosted = смена ID-сервера (hbbs) + публичный ключ сервера в настройках; relay (hbbr) — fallback. Экспорт конфига строкой для массового развёртывания [19] | «Cloud vs self-hosted — это не два продукта, а два endpoint'a одного клиента». Конфиг-строка/QR для onboarding рабочих мест AiResto к local server |
| **AppFlowy** | Flutter+Rust, один клиент: local-режим (данные на устройстве) или cloud-режим (AppFlowy Cloud: Postgres + Redis + MinIO + GoTrue) — переключение адресом сервера в настройках; offline-first, фоновая синхронизация [20] | Подтверждение стека «локальное хранилище ↔ PG-облако» и паттерна «клиент не знает, локальный бэкенд или облачный». Их боль: UI отставал от sync-транспорта — закладывать reactive-инвалидацию из sync-слоя сразу |

Оба прецедента подтверждают целевую модель Axioma: **клиент один, режимы отличаются только адресом бэкенда и способом его запуска**.

---

## 6. Итоговая матрица для Axioma: режим деплоя → архитектура → БД → плагины

| | **Standalone** (АРМ, «файловый режим») | **Local server** (офис/ресторан, self-hosted) | **Cloud** (AiFina SaaS) |
|:---|:---|:---|:---|
| **Процессы** | Один процесс: Flutter desktop + встроенный Axioma-kernel | Shelf-сервер (AOT-бинарь) на локальной машине/мини-ПК + N Flutter-клиентов (desktop/mobile) по LAN | Serverpod 3 кластер + Flutter-клиенты (mobile/web/desktop) |
| **БД** | SQLite (Drift, WAL) на **локальном диске**; детект сетевой ФС + запрет; instance-lock | Вариант А: SQLite (WAL) внутри сервера — до ~малых команд; Вариант Б: локальный PostgreSQL — по умолчанию для >1 активного писателя | PostgreSQL (managed), Drift-схема = та же |
| **Пользователи** | 1 | 2–50 (LAN) | неограниченно, multi-tenant |
| **Плагины: уровень 1 (данные/DSL)** | ✅ полностью (правила, формы, налоговые темпоральные правила — записи БД) | ✅ | ✅ |
| **Плагины: уровень 2 (compile-time registry)** | ✅ сборка per-дистрибутив (RegHub → CI) | ✅ и в сервере, и в клиенте | ✅ серверная сборка per-tenant-plan / feature flags |
| **Плагины: уровень 3 (исполняемые)** | subprocess+gRPC (драйверы ККТ, интеграции); dart_eval для формул | subprocess+gRPC; `spawnUri`+AOT-снапшоты в сервере; dart_eval | dart_eval в песочнице; серверные isolate-плагины; WASM — R&D |
| **UI-расширения** | rfw/DSL-формы из локальной БД | rfw-бандлы с local server (кэш на клиенте) | rfw-бандлы с облака (кэш обязателен) |
| **Backup** | `VACUUM INTO` по расписанию (+опц. Litestream в облако как фича) | Litestream v0.5 → S3/MinIO; PG: pg_dump/WAL-G | Управляемые PG-бэкапы + PITR |
| **Миграция «вверх»** | → local server: Drift-ETL SQLite→PG (мастер в продукте, сверка по инварианту двойной записи) | → cloud: PG dump/restore + tenant onboarding | — |
| **Ограничения** | Нельзя шарить файл по сети (принудительно); mobile-клиент не подключить | SQLite-вариант: один процесс-владелец файла — только сервер трогает БД, клиенты ходят по API | Serverpod: свои обёртки миграций; схема — во владении Drift, не Serverpod ORM |

**Ключевой архитектурный принцип из матрицы:** во всех трёх режимах **БД трогает ровно один процесс** (клиент-в-standalone / сервер-в-остальных), схема одна (Drift, common-denominator подмножество), плагины уровня 1–2 идентичны везде, уровень 3 деградирует изящно (mobile: только уровни 1–2 + dart_eval).

---

## 7. Решения/следствия для дизайна «идеальной БД»

1. **PK = UUID/ULID везде** — снимает проблему sequences при миграции и делает возможным слияние standalone-баз в сервер (филиал → центр). (Serverpod 3 сам перешёл на UUID-ключи — совпадение по вектору [18].)
2. **Схемой владеет один механизм** (Drift-совместимые миграции Axioma), Serverpod ORM в cloud — не владелец схемы. Требует ADR.
3. **Common-denominator SQL**: темпоральные налоговые правила («зоны актуальности»: `rule`, `jurisdiction_zone`, `valid_from`, `valid_to`) моделировать переносимо между SQLite и PG; PG-only constraints (`EXCLUDE USING gist` по tstzrange) — как опциональная страховка поверх прикладного инварианта, не как единственный контроль. drift_postgres production-capable, но «SQLite-first»: PG-миграции лучше вести внешне/своим слоем [11].
4. **Реестр плагинов в БД**: `plugins`, `plugin_schema_versions`, extension-точки ядерных сущностей (JSON-колонка `ext` + типизированные extension-таблицы) — чтобы уровень-2-плагины расширяли схему без ALTER ядра.
5. **Инвариант двойной записи = встроенный чек миграций/бэкапов** (Σдебет=Σкредит) — закладывать как SQL-выражаемый инвариант в обеих СУБД.
6. **Правила/формулы = данные, не код**: максимум расширяемости через DSL-таблицы; это снижает давление на (нерешаемую в AOT) динамическую загрузку кода.

---

## Источники

1. dart_eval / AOT plugin limitations — https://medium.com/@AlexanderObregon/dart-compilation-targets-jit-aot-and-webassembly-9fee9be687c1 ; https://www.reddit.com/r/FlutterDev/comments/1dgd136/load_widgets_from_dynamic_library/ ; https://github.com/dart-lang/build/issues/3836
2. Dart compile modes (no dart:mirrors in AOT) — https://rm-dart.web.app/tools/dart-compile
3. rfw статус — https://fluttergems.dev/packages/rfw/ ; https://pub.dev/packages/flet/versions/0.28.2
4. wasm_run (Wasmtime/Wasmi bindings) — https://pub.dev/packages/wasm_run
5. wasd (pure-Dart WASM runtime) — https://pub.dev/packages/wasd
6. Isolate.spawnUri / isolate groups — https://api.dart.dev/dart-isolate/Isolate/spawnUri.html ; https://api.dart.dev/dart-isolate/ ; https://github.com/dart-lang/sdk/blob/main/runtime/docs/README.md
7. Динамическая загрузка AOT-снапшотов, позиция Dart team (нет modular AOT, нет iOS) — https://github.com/dart-lang/sdk/issues/50406 ; https://stackoverflow.com/questions/72985981/dart-how-to-load-file-in-runtime
8. Melos 8 / pub workspaces / registry pattern / DI — https://brigita.co/best-practices-for-modularizing-large-flutter-apps-in-2025/ ; https://riverpod.dev/docs/concepts2/overrides ; https://github.com/fluttercommunity/get_it/ ; https://github.com/Udhay-Adithya/flutter_modular_clean_architecture
9. Shelf / hot reload / JIT vs AOT — https://pub.dev/packages/shelf ; https://pub.dev/packages/shelf_hotreload ; https://deepwiki.com/dart-lang/sdk/4.4-native-compilation-(aotjit)
10. go-plugin (subprocess + gRPC паттерн) — https://github.com/hashicorp/go-plugin ; https://discuss.hashicorp.com/t/go-plugin-concurrency/1669
11. drift_postgres / единая схема SQLite+PG — https://drift.simonbinder.eu/platforms/postgres/ ; https://github.com/simolus3/drift/discussions/3327
12. Dart dynamic modules experiment — https://dart.googlesource.com/sdk/+/refs/tags/3.8.0-192.0.dev/pkg/dynamic_modules/test/data/ ; https://github.com/dart-lang/sdk/issues/63111
13. Shorebird code push — https://medium.com/@syaiful_salam/shorebird-code-push-for-flutter-a-quick-showcase-f0e3032d549e
14. SQLite по сети / WAL / appropriate uses — https://stackoverflow.com/questions/788517/sqlite-over-a-network-share/49948189 ; https://hivebook.wiki/wiki/sqlite-in-production-wal-mode-concurrency-and-limits ; https://stackoverflow.com/questions/2616344/sqlite-over-network-share-for-failover
15. pgloader статус / миграция SQLite→PG — https://apt.postgresql.org/pub/repos/apt/pool/main/p/pgloader/ ; https://tutorialinux.com/today-learned-migrating-sqlite-postgres-easy-sequel/ ; https://stackoverflow.com/questions/45122494/sqlite-to-postgresql-data-only-transfer-to-maintain-alembic-functionality ; https://github.com/epicweb-dev/epic-stack/discussions/712 ; https://medium.com/@filipespacheco/migrating-the-sqlite-from-a-localhost-application-to-a-postgres-in-neon-829ab0909cc4
16. VACUUM INTO vs Backup API / Litestream альтернативы — https://litestream.io/alternatives/ ; https://www.reddit.com/r/sqlite/comments/rx9phv/i_want_to_take_a_backup_of_a_database_at_a/
17. Litestream v0.5 (LTX, компакция) — https://simonwillison.net/2025/Oct/3/litestream/ ; https://litestream.io/reference/replicate/
18. Serverpod 3 — https://docs.serverpod.dev/upgrading/upgrade-to-three ; https://docs.serverpod.dev/3.3.0/concepts/database/migrations ; https://github.com/serverpod/serverpod/discussions/2677 ; https://github.com/serverpod/serverpod/issues/4211 ; https://pub.dev/packages/serverpod/changelog ; https://x.com/ServerpodDev/status/1998430849407074389
19. RustDesk self-host — https://rustdesk.com/docs/en/self-host/ ; https://rustdesk.com/docs/en/self-host/rustdesk-server-oss/docker/
20. AppFlowy архитектура — https://github.com/AppFlowy-IO/appflowy/blob/main/README.md ; https://docs.appflowy.io/docs/documentation/appflowy-cloud/deployment
