# Дамп контекста архитектора (Этап 1): полевые заметки по 12 репозиториям, 9 скрытых ловушек и решения владельца

> **Дата фиксации:** 2026-12-14  
> **Зачем нужен этот файл:** В ходе Этапа 1 был проведён глубокий сквозной аудит сразу 12+ локальных репозиториев экосистемы Axioma и выявлены критичные инженерные нюансы, скрытые конфликты и практические требования запуска продукта, которые **нельзя потерять при закрытии этой сессии**. Агент Этапа 2 обязан прочитать этот документ целиком и учесть каждый из 9 пунктов при выпуске `ADR-PL-01..08` и карточек Волны 1.

---

## 1. Полевые заметки по живым репозиториям экосистемы (состояние на 2026-12-14)

Чтобы агент Этапа 2 не тратил время на повторную разведку и не опирался на устаревшие README:

| Репозиторий (путь) | Живой коммит / состояние | Ключевые факты, подтверждённые чтением кода |
|---|---|---|
| **`aifina`** (`~/projects/aifina`) | `5ad81255` (`main`), 56 Rust-крейтов (~550k LOC), 147 HTTP-роутов | `aifina_cp` уже имеет **17 таблиц PG19** с `SECURITY DEFINER` CAS-функциями; `aifina-reghub` имеет **10 таблиц + MoR-домен + 4-барьерный Kill-Switch + `af_cap_`** (но 0 HTTP/SQL адаптеров для выплат и модерации); `aifina mcp dev` (12 тулов) живёт в `crates/aifina-cli`; `apps/control-plane`, `apps/regcloud-publisher`, `apps/aifina-dev-mcp`, root `modules/*`, `packages/*` — **пустые legacy-каталоги с остатками `.dart_tool/`** (нужно зачистить, чтобы не сбивали агентов!). |
| **`erp-sdk`** (`~/projects/packages/erp-sdk`) | Локально `7eefb9e` (8 дек, Dart); `aifina` ждёт `>= 0443973` (Rust v2) | 39 нейтральных Rust-крейтов `axioma-*` вынесены из `aifina` 11 дек (`E1.1..E3.2`), но локальный checkout `erp-sdk` не подтянут → сейчас `cargo metadata` в `aifina` падает. **README `erp-sdk` устарел** (описывает старый Dart-стек). |
| **`billium-rust`** (`~/projects/packages/billium-rust`) | `015c5eb` (`feat/local-hardening`), 19 крейтов, 46/46 срезов | Готовый standalone Rust-биллинг на PG19 + ~43 чистых `.sql` миграций + готовый типизированный PHP-мост **`bridges/billium-laravel`** (PHP `>=8.4 <8.7`, Laravel `^13.0`, `EnvelopeV2Signer`, `MoneyWire`, `LedgerClient`, `CommercialClient`, `UsageClient`, `DocumentsClient`, `EventFeedClient`) + готовый документ стыка `plan/materials/03-aifina-licensing-tariffler-contracts.md`. |
| **`tariffler`** (`~/projects/packages/tariffler`) | `6cedbc6` (`main`), PHP 8.4–8.6 / Laravel 13, E7.3 RC | 4 пакета (`core`, `quotas`, `sponsorship`, `testkit`), ~37 PG-таблиц `trf_*` на `btree_gist`, `EXCLUDE USING gist`, `tstzrange`/`int8range`, `numeric(38,0)`, `trf_seat_allocations`, `trf_grants`. Миграции сейчас в Laravel `Blueprint` + сырой SQL. |
| **`tenant`** (`~/projects/packages/tenant`) | `565af8b` (`main`), PHP 8.4–8.6 / Laravel 12–13 | 4 пакета (`core` чистый PHP, `laravel`, `postgres`, `panels`). `tenant-postgres` уже умеет DB-per-tenant provisioning, pooling, verification, export, delete, recovery. Уже интегрирован с `Packman` (`3086513` — активный фрейм изоляции через Packman). |
| **`azguard`** (`~/projects/packages/azguard`) | `60160d06` (`main`), PHP 8.4–8.6 / Laravel 13 + Filament 5 | Code-first RBAC (`BackedEnum` + Role-классы + DB grants), `azguard:explain`, SQLite + PG миграции, уже интегрирован с `Packman` scope и Octane. |
| **`controllm`** (`~/projects/packages/controllm`) | `14099b3` (`codex/todo-completion`), PHP 8.4–8.6 / Laravel 13 | 3 пакета (`core`, `filament`, `proxyma-bridge`). Уже реализованы `subscription_quota` денежные инварианты, нормализация валют, failover/async webhook durability. |
| **`packman`** (`~/projects/packages/packman`) | `8c6c7a8` (`main`), PHP 8.4+ / Laravel 12–13 | 8 пакетов в строгом 4-слойном DAG; **`packages/core` = чистый PHP без Laravel** (`allow_laravel_required: false`); `packman-schema` имеет `SchemaCompiler`, `SchemaOwnershipRegistry`, `SchemaMigrator`, `SchemaFingerprint`, `StorageCollisionDetector`. |
| **`agentools`** (`~/projects/packages/agentools`) | `fbaeda27` (`main`) | **Эталон кросс-языкового пакета в вашей экосистеме:** `spec/v1` + `fixtures/v1` + `php/` + `dart/` + общий `conformance/` runner. Прямой референс для `paritone`. |
| **`agenthub`** (`~/projects/packages/agenthub`) | Rust Edition 2024 (`rustc 1.99.1`), 9 крейтов, PG17 | Готовый сервис агентных раннеров + `bwrap` песочница + headless OAuth + `/mcp` + **`agenthub-ingest` / `agenthub-pack-document-analysis` / `agenthub-doc-kit`** (разбор Excel/XML/PDF + `docling-ocr` hook). Не дублировать OCR/парсинг документов при подключении ИИ-чата! |
| **`themeon` (`Themeply`)** (`~/projects/packages/themeon`) | `dbb1817` (`main`), TypeScript (9 пакетов) | `@themeply/core`, `colors` (OKLCH 12-step, WCAG 2.2 + APCA, `solveOnColor`, CVD), `css`, `vue`, `nuxt`, `vite`, `naive`, `tailwind`, `cli` (+ MCP). Осталось добавить экспортёр `@themeply/flutter` (Dart). |
| **`pubhub`** (`~/projects/packages/pubhub`) | Проектный план от 10.12.2026 (`plan/` + 9 DR), кода нет | Уже спроектирован единый магазин и кабинет разработчика для **FlexCRM, AiFina и FlexCMS** (добавляем AiResto). Реестры `principals`, `vendors`, `listings`, `releases`, `release_targets`, `deliveries`, `install_receipts`. |
| **`flexcrm`** (`~/projects/flexcrm`) | **READ-ONLY (не трогать!)** PHP ~8.6.0, `conflict: { laravel/framework: * }` | Живой `apps/central` (Identity, Billing, Provisioning, Entitlements, AiMetering), готовый `plan-root/` (10.12.2026), готовый каталог дизайн-промптов `design/` (14 шагов) и **2 свежих отчёта DR по фронтенду (13.12.2026)** с вердиктом **Vue 3.5 + Nuxt UI v4**. |
| **`airesto`** (`~/projects/airesto`) | Документация + `ADR-001..008`, кода почти нет | Offline-first Linux POS (Flutter + локальная БД) + Cloud Management Plane; монетизация per-venue (`Lite/Standard/Network/Enterprise`) + кросс-бандл с AiFina. |

---

## 2. Девять скрытых архитектурных ловушек, которые ОБЯЗАТЕЛЬНО закрыть на Этапе 2

### Ловушка 1. Конфликт двух Control Plane: `aifina_cp` (Rust) vs `portal-kit` (PHP)
В `crates/aifina-store-pg/sql/` уже существуют 17 таблиц `aifina_cp` (включая `cp_tenant_account`, `cp_account_entitlement`, `cp_partner_firm`, `cp_partner_client_radar`, `cp_runtime_authority_ledger`, `cp_tenant_placement`). Когда мы добавляем общий PHP-портал `portal-kit` (`prt_*`, `trf_*`, `ten_*`), **без жёсткого разграничения возникнет Split-Brain двух управляющих плоскостей**.

**Проектное решение (закрепить в `ADR-PL-07`):**
- **Commercial & Identity Plane (`portal-kit`, PHP/PG):** владеет глобальным человеком (`identity_id`), ролями «Покупатель / Разработчик», заказами, корзиной, подписками (`Tariffler`), счетами/оплатами (`billium-rust`), поддоменами (`*.aifina.ru`), реестром инстансов, выпуском `.axlic` и запуском Docker/DB provisioning.
- **Product Runtime Plane (`aifina_cp`, Rust/PG внутри кластера AiFina):** владеет **только** внутренними операционными механизмами самой AiFina — `cp_runtime_authority_ledger` (защита PITR/клонов), `cp_tenant_placement` (`placement_epoch` / `OnlineOrgMover`), `cp_partner_client_radar` (радар 500 клиентов) и кэшем-проекцией принятого `.axlic` (`cp_account_entitlement`).
- **Направление истины одностороннее:** `portal-kit` → (подписанный `.axlic` / Wire-команда) → `aifina_cp`. Никогда наоборот для денег и подписок!

### Ловушка 2. Двойной маркетплейс: `aifina-reghub` (Rust) vs общий `PubHub`
В `aifina` уже лежит крейт `aifina-reghub` (`axioma-marketplace`) с 10 таблицами (включая MoR-биллинг, удержания, модерацию), но без HTTP-роутов, а в `packages/pubhub/plan/` уже спроектирован единый кросс-продуктовый **`PubHub`**.

**Проектное решение (закрепить в `ADR-PL-02` и `ADR-PL-07`):**
- **Единый магазин, кабинет разработчика, сборка, модерация и MoR-расчёты (через `billium-rust`) живут ТОЛЬКО в `PubHub`.**
- Внутри `aifina` (`aifina-reghub` / `axioma-marketplace`) остаётся **только Host-Side Enforcer**: проверка подписи артефакта TUF/Ed25519, локальный реестр установленных модулей (`reghub_org_installation`), 4-барьерный Kill-Switch (`plg_module_epoch`, `work_step_log`), и минтинг короткоживущих `af_cap_*` (перевести с in-memory на БД/Redis).
- Старые алиасы `reghub:plg_*` в `.axlic` поддерживаются на чтение рядом с `pubhub:plg_*`.

### Ловушка 3. Реальная доставка «любой может скачать программу»: инсталляторы, подписи ОС и 1-клик LAN Hub
Фраза *«любой может скачать нашу базовую программу и ввести ключ на 50 пользователей в LAN»* на практике разбивается о дистрибуцию, если про неё забыть:
1. **Сборка и подпись нативных дистрибутивов:**
   - **Windows:** единый установщик `.exe` / `.msi` (содержит Flutter-бинарник + `aifina_client_bridge.dll` + `aifina-parser-worker.exe` + базовый `packs/ru` + `aifina-launcher` TUF `Slot A/B`), обязательная подпись EV/OV Code Signing (иначе Windows SmartScreen пугает бухгалтеров красным экраном).
   - **macOS:** Universal `.dmg` (Apple Silicon + Intel) с Apple Developer ID + Notarization.
   - **Linux:** `.AppImage` + `.deb` (+ профиль Astra Linux ZPS для гос/корп сегмента).
2. **Нулевой барьер первого запуска (Free / Demo / Trial до покупки):** пользователь должен смочь открыть скачанную программу **без обязательной покупки и без ввода карты** — попасть в «Демо-компанию» или «Бесплатный старт / 14 дней триала», увидеть красоту интерфейса и потом в 1 клик ввести купленный ключ.
3. **Упаковка LAN-режима без DevOps:** для офиса на 5–50 человек нужен **установщик/режим «Офисный сервер AiFina (LAN Hub)»** (один бинарник `aifina-server` + встроенный/автонастраиваемый PG19 или служба Windows/systemd + авто-бэкапы + веб-статус `http://localhost:8080/setup`), который ставит обычный сисадмин или продвинутый пользователь за 3 минуты!
- **Что сделать на Этапе 2:** зафиксировать вердикт `DR-17` в **`ADR-PL-08`** и явно включить базовый pipeline сборки/упаковки Desktop + LAN Hub в `W1-M3` / `W1-M4` (подпись EV/Notarization — в pre-production чеклист `W2-09`).

### Ловушка 4. Криптография (УКЭП / КриптоПро / Рутокен / МЧД) в Web Vue 3.5 и стена Chrome 2026 LNA
В ранее синтезированном [`plan/deep-research-pass2/synthesized/03-pre-pass2-blindspots-audit.md`](../deep-research-pass2/synthesized/03-pre-pass2-blindspots-audit.md) уже зафиксирована критичная проблема 2026 года:
- Chrome 2026 **Local Network Access (LNA)** блокирует тихие запросы браузера к `localhost` (а вызов `navigator.permissions.query({ name: 'local-network-access' })` вообще роняет вкладку!).
- В **Flutter Desktop (`apps/aifina-client`)** Rust работает с КриптоПро/PKCS#11 напрямую на ОС — никаких проблем браузера нет (ещё одна причина, почему Flutter — флагман!).
- В **Web Vue 3.5 (`apps/aifina-web`)** подписание УКЭП должно идти через **`aifina-launcher` + Browser Extension Native Messaging** (или `127.0.0.1` fallback с pairing-токеном и нативным WYSIWYS-окном с 4-значным SAS-кодом).
- **Что сделать на Этапе 2:** закрепить вердикт `DR-08` (`OQ-03`) в **`ADR-PL-04`** и оставить чистый абстрактный `SigningBridgePort` в Vue 3.5 (`W1-M5`), чтобы в Волне 1 работал безопасный mock/desktop-handoff, а в Волне 2 подключился боевой Native Messaging мост без переписывания UI.

### Ловушка 5. Риск «программистского минимализма» вместо «Claude × Apple лоснится» — нужен гейт `Design Lock`
Даже имея отличный ADR по Flutter (`DR-07`), если агент-разработчик сразу начнёт верстать 20 экранов бухгалтерии, получится функциональный, но визуально «сухой» интерфейс.
- **Урок из `~/projects/flexcrm/design/`:** сначала утверждается визуальный эталон, и только потом тиражируются экраны!
- **Обязательный подшаг на старте `W1-M4` (`Design Lock Gate`):**
  1. Собрать живую интерактивную **витрину `aifina_ui_gallery`** (Flutter Desktop + Vue 3.5) с реальными токенами `Themeply` и **5 эталонными экранами**: (a) Экран первого запуска, (b) Кокпит собственника, (c) Рабочий стол главбуха + живой `AxDataGrid` на 10k строк, (d) Карточка документа с Progressive Disclosure, (e) Выдвижная панель ИИ-чата в стиле Claude.
  2. Показать владельцу живые скриншоты/запуск и получить явное **«Да, это именно тот лоск — тиражируем!»**.
  3. Только после `Design Lock` собирать остальные экраны `W1-M4`, `W1-M5` и `W1-M6`.

### Ловушка 6. Конфликт нормативных законов репозитория (`AGENTS.md` и `00-ARCHITECTURE-OVERRIDE.md`)
В текущих [`AGENTS.md`](../../AGENTS.md) и [`plan/00-ARCHITECTURE-OVERRIDE.md`](../00-ARCHITECTURE-OVERRIDE.md) жёстко прописан **`React 19`** для `apps/aifina-web`.
- Если не обновить оба файла на старте Волны 1 (через формальный `ADR-PL-04`), любой последующий ИИ-агент или ревьюер, прочитав `AGENTS.md` (который имеет приоритет L0!), **забракует перевод на Vue 3.5**!
- **Действие на Этапе 2:** включить в карточку `W1-M5` (или `W1-M1`) явный первый шаг: выпустить обновление `plan/00-ARCHITECTURE-OVERRIDE.md` и `AGENTS.md` (замена `React 19` → `Vue 3.5 + Nuxt UI v4 + Themeply`, сохранение всех L0-законов денег/логики/безопасности).

### Ловушка 7. Мульти-репозиторная сборка и Docker CI (`path = "../packages/erp-sdk"`)
Как уже показал сломанный `Containerfile.aifina-server`, относительные `path = "../packages/..."` отлично работают на ноутбуке, но **ломают Docker-сборки, изолированные worktree и CI**, когда в работе одновременно `aifina`, `erp-sdk`, `paritone`, `portal-kit`, `pubhub`, `billium-rust`, `tariffler`, `themeon`.
- **Проектное решение (зафиксировать в `W1-M1` и `ADR-PL-08` по итогам `DR-17`):**
  - Для **PHP-пакетов** (`portal-kit`, `packman`, `tariffler`, `tenant`, `azguard`, `controllm`, `billium-laravel`): версионированный Composer-репозиторий (как уже сделано в `packman/resources/distribution/packages.json` / private Satis/GitHub releases) + локальные `path`-оверрайды только для dev.
  - Для **Rust-пакетов** (`erp-sdk`, `paritone`): явная фиксация Git rev/tag (или приватный Cargo sparse registry / vendored build context script для Docker) + единый скрипт `tools/bin/sync-workspace-deps.sh`, проверяющий совместимость ревизий на CI.
  - Для **TS-пакетов** (`Themeply`): `pnpm` / версионированные git-теги или приватный npm registry.

### Ловушка 8. Миграция из 1С и шов `Hybrid Cloud ↔ Desktop Sync`
- **Миграция из 1С — главный канал притока живых клиентов.** В ядре уже готов `aifina-migration` (`.afmig`, `Dual-000`, `mig_3gate_recon`), но в UI сейчас сырое поле JSON (`MigrationWizardSlot.dart`). В `W1-M4` нужно заменить его на понятный 3-шаговый мастер переезда из 1С (выбор файла → автосверка баланса «сошлось до копейки» → готово).
- **Шов Hybrid Sync (`SQLite3MC ↔ PG19`):** полная двусторонняя офлайн-синхронизация 353 таблиц уже спроектирована в [`plan/deep-research-pass2/synthesized/02-cloud-desktop-sync.md`](../deep-research-pass2/synthesized/02-cloud-desktop-sync.md) и разумно отложена в Волну 2 (`W2-05`), чтобы не утопить MVP. Но в Волне 1 важно **не поломать** её предусловия: все новые таблицы «Предприятия» (`ent_*`, `cst_*`) и чата (`ai_chat_*`) должны изначально получать метаданные `SyncClass` в `aifina-schema-gen` и использовать `PrefixedUlid` (никаких `AUTOINCREMENT` integer PK!).

### Ловушка 9. Эксплуатация 1-го облачного сервера (бэкапы, шумный сосед, OCR/`agenthub`)
Когда первый живой клиент купит облако на `portal.aifina.ru`:
- **Бэкапы и восстановление:** автоматические зашифрованные `pg_basebackup` / `WAL` (или `pgBackRest` / `wal-g`) на внешнее S3-хранилище с проверкой восстановления 1 отдельного тенанта без остановки соседей (требование уже заложено и в `flexcrm/plan-root/03-provisioning-and-operations.md`).
- **Защита от OOM и диска:** жёсткие `mem_limit`, `pids_limit`, `nofile`, read-only rootfs на каждый клиентский контейнер + алертинг по свободному месту/RAM/5xx (GlitchTip + Prometheus/Healthchecks).
- **Повторное использование `agenthub`:** для тяжёлого OCR сканов/PDF/Excel (`Docling`) и изолированных вычислительных задач ИИ-чата не писать новый воркер с нуля — использовать готовые наработки `~/projects/packages/agenthub` (`agenthub-pack-document-analysis`, `agenthub-doc-kit`, `agenthub-ingest`).
- **Зачистка legacy-хвостов `aifina`:** удалить пустые `.dart_tool/` директории (`apps/control-plane`, `apps/aifina-dev-mcp`, `apps/regcloud-publisher`, `modules/*`, `packages/*`) в начале Волны 1, чтобы ни один разработчик и ИИ-агент не путался в структуре репозитория.

---

## 3. Реестр бизнес-решений владельца (нельзя делегировать Deep Research!)

После завершения Этапа 2 (до старта продаж/биллинга в `W1-M2` / `W1-M3`) владельцу понадобится утвердить 7 коротких коммерческих параметров:

| # | Бизнес-вопрос | Варианты по умолчанию (если не менять) | Когда нужно решение |
|---|---|---|---|
| **B1** | **Доменная схема экосистемы** | AiFina: `aifina.ru` (лендинг), `portal.aifina.ru` (ЛК), `*.aifina.ru` (облачные клиенты); PubHub: встроен в порталы + API `pubhub.axiomasoft.ru` (или ваш домен) | До старта `W1-M2` |
| **B2** | **Порог входа в базовую коробку** | Скачать может любой; внутри — **вечная демо-песочница («Горизонт») + 30-дневный триал** (`trial_30d` / `demo_forever`, унифицировано с `ADR-PL-01` и `W1-M3`) → затем ввод ключа | До старта `W1-M3` / `W1-M4` |
| **B3** | **Стартовая тарифная сетка в рублях** | Черновик структуры приходит из `DR-01`, но конкретные цены в ₽ (Базовая, ПРОФ 5/10/20/50 мест, Предприятие, Облако, ИТС `.atcp`, ИИ-пакет) задаёт владелец *(в W1-M2/M3 допустимы dev-цены до коммерческого пилота)* | До коммерческого пилота (не блокирует `W1-M1`) |
| **B4** | **Политика переноса коробочного ключа при смене железа** | Два отдельных сценария: (1) **штатный self-service перенос с `.axtomb`** в ЛК (до **3 раз/год** без поддержки); (2) **аварийный rebind без `.axtomb`** при смерти диска (до **2 раз/год**, квота в `ADR-PL-01` / `W1-M3`) | До старта `W1-M3` |
| **B5** | **Платёжный провайдер (PSP) и фискализация 54-ФЗ** | В **Слое 1 (`W1-M2`)**: тестовый PSP + безналичный счёт PDF; **боевые РФ-провайдеры** (**ЮKassa** / **Т-Банк** + 54-ФЗ) подключаются в **Слое 2 (`W2-08`)** до публичного запуска продаж | До `W2-08` (не блокирует `W1-M1..M8`!) |
| **B6** | **Партнёрская и маркетплейс-экономика (`PubHub`)** | Маркетплейс: `0%` комиссии до `1 млн ₽` выручки разработчика, `15%` свыше (уже зафиксировано в `ADR-070`); рефералка внедренцев: уточнить `%` и период холда (напр. 14–30 дн.) | До платного запуска `W2-07` |
| **B7** | **Приоритет платформ Desktop/Mobile в Волне 1** | Волна 1: **Desktop (Windows + macOS + Linux) на 100% + Vue 3.5 Web**; полноценный мобильный iOS/Android кокпит — Волна 2 (`W2-04`), при сохранении адаптивной верстки с первого дня | Подтвердить на старте `W1-M4` |
