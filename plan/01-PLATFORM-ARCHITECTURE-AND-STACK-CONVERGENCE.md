# 01. Гипотезы системной архитектуры, три контура развёртывания и конвергенция стеков

> **Статус:** `Pre-Research Synthesis` — фиксирует архитектурный каркас, реальные активы репозиториев Axioma и ключевые развилки, разблокируемые промптами [`research/01`](research/01-platform-benchmark-1c-vs-global-erp-and-metadata-kernel.txt), [`research/02`](research/02-stack-convergence-dart-erp-sdk-vs-php-cloud-and-3-deploy-modes.txt), [`research/10`](research/10-multitenancy-whitelabel-accounting-firms-and-holding-consolidation.txt) и [`research/13`](research/13-ecosystem-seams-flexcrm-billium-airesto-and-vertical-configurations.txt).

---

## 1. Макро-формула платформы AiFina («1С:Предприятие нового поколения»)

В отличие от узких SaaS-сервисов («только управленка» или «онлайн-бухгалтерия только для ИП на УСН 6% без сотрудников»), AiFina проектируется по **платформенной формуле 1С**, очищенной от её 25-летнего технического долга:

$$\text{AiFina Ecosystem} = \underbrace{\text{Core Engine (Метаданные + Регистры + Налоги + UI/MCP)}}_{\text{Платформа (аналог 1С:Предприятие 8)}} + \underbrace{\text{Configurations (БП/УНФ + ЗУП + Торговля + Отрасли)}}_{\text{Прикладные решения без снятия с поддержки}} + \underbrace{\text{Regulatory Cloud (.atcp)}}_{\text{Замена 1С:ИТС данными}} + \underbrace{\text{Axioma Cloud Bridges}}_{\text{FlexCRM · Billium · AiResto · Vaulter}}$$

```mermaid
flowchart TB
    subgraph Clients["Единая кроссплатформенная клиентская поверхность"]
        WEB["Web App / BFF\n(Кокпит Владельца + Рабочее место Главбуха)"]
        DESK["Desktop App (Linux / Windows / macOS)\nStandalone SQLite | On-Prem Client"]
        MOB["Mobile App (iOS / Android)\nOwner Cockpit · Push · Скан первички · AI-голос"]
        FCRM_UI["Федеративные слоты внутри FlexCRM\n(aifina.nav.accounting · aifina.deal.invoices)"]
        EXT_MCP["Внешние и внутренние AI-агенты\n(Stateless MCP 2026-07-28)"]
    end

    subgraph Core["Ядро платформы AiFina (16+5 пакетов erp-sdk + прикладные модули)"]
        SHELL["UI Composition Host & AXF v1\n(2D-бюджет · DTCG токены · trina_grid 100k)"]
        BUS["CommandBus + Idempotency + Correlation\n(Единый write-path)"]
        PDP["Unified PDP (axioma_authz)\nRBAC + ABAC + Active Persona + RLS Compiler"]
        META["Движок прикладных метаданных\n(Справочники · Документы · Субконто · Проведение)"]
        BOOKS["Трёхконтурное ядро регистров\n1. Операционные субкниги (ДЗ/КЗ, FIFO, ЗП)\n2. Управленческая книга (CF, P&L, Бюджеты)\n3. РСБУ (94н) + НУ (ПБУ 18/02, Книги НДС, КУДиР)"]
        TAX["Битемпоральный налоговый движок (axioma_tax)\n+ Установщик TUF-пакетов (axioma_regcontent)"]
        SKD["СКД 2.0 (SemanticQuery + Fluent Query DSL)\nЕдиный движок отчётов и выборок без SQL"]
        STUDIO["AiFina Studio + AxiomaIR\nВизуальный/AI конструктор ↔ axioma_dev_sdk 2.0"]
        ORCH["AgenTools Runtime (spec/v1 L3)\nConfirmationProtocol (edit) · ScenarioRunner · MCP 2026-07-28"]
    end

    subgraph Sidecars["Инфраструктурные сервисы и экосистема Axioma"]
        REGC["Regulatory Cloud (axioma_regcloud)\nLaw Watch Agent + HITL + .atcp TUF Publisher"]
        CP["Control Plane экосистемы\nGlobal Identity H1–H4 · Tariffler · Billium · ControLLM"]
        VAULT["Vaulter* + Типографика\nCAS 402-ФЗ Hold · Univer Sheets · PDF/XLSX/УПД 5.03"]
        AI_INFRA["AgentHub (Rust bwrap calamine) +\nKnowKit (Docling OCR + pgvector RAG) + Loqum (STT)"]
        EGRESS["Proxyma (ГОСТ mTLS / SSRF)\nБанки API · Операторы ЭДО/ФНС · Маркетплейсы WB/Ozon"]
    end

    WEB & DESK & MOB & FCRM_UI --> SHELL
    EXT_MCP --> ORCH
    SHELL --> BUS & SKD & ORCH
    ORCH --> BUS & SKD
    BUS --> PDP --> META --> BOOKS
    META --> TAX
    REGC -. "Подписанные .atcp пакеты (HTTPS / Air-Gap файл)" .-> TAX
    CP -. "Ed25519 EntitlementSnapshot + FinBridge факты" .-> Core
    Core <--> VAULT & AI_INFRA & EGRESS
```

---

## 2. Главная архитектурная развилка стека (Конвергенция `Dart erp-sdk` ↔ `PHP 8.6 / PG 19 / Rust`)

На 2 декабря 2026 года в нашем распоряжении находятся **два мощных, но написанных на разных языках актива**:
1. **`~/projects/packages/erp-sdk` (Dart `^3.13`, Flutter `3.47`, Drift SQLite/PG):** 49 191 строк готового и отлаженного кода (809 зелёных тестов, >91–95% coverage), включая `axioma_finance`, `axioma_tax`, `axioma_regcontent`, `axioma_authz`, `axioma_sync`, `axioma_ui`, `axioma_mcp`, `axioma_assistant` + готовый пакет `billium/packages/contracts-dart`.
2. **Облачная экосистема `~/projects/packages/*` + `flexcrm` + `edufy` (PHP `8.6`, Laravel `13.44`, PG `19`, Node `26`, Rust `agenthub`, Python `knowkit`):** готовый Control Plane (`Tariffler`, `Billium`, `ControLLM`, Global Identity), готовый юридический архив и таблицы (`Vaulter*`), готовый OCR и RAG (`KnowKit`), готовый изолированный парсер тяжёлых файлов (`AgentHub`), готовый управляемый внешний шлюз (`Proxyma`).

### Три архитектурные опции для глубокого аудита в `research/02`:

| Опция | Описание | Сильные стороны | Слабые места и риски |
|---|---|---|---|
| **Вариант A: Pure Dart Full-Stack (`erp-sdk` везде + Serverpod 3 / Relic в облаке)** | Облачный сервер AiFina целиком на Dart (`Serverpod 3` / `Relic`), свой HTTP/Outbox мост к PHP Control Plane (`Tariffler`/`Billium`) и сайдкарам (`AgentHub`, `KnowKit`, `Vaulter`) | • 100% переиспользование `erp-sdk` без портирования логики.<br>• Гарантированный побайтовый паритет `Standalone (SQLite) == On-Prem == Cloud (PG)`.<br>• Нативный AOT бинарник для On-Prem коробок (защита IP без открытого PHP-исходника!). | • В Serverpod 3 слабее готовая инфраструктура multi-DB tenancy, очередей, OTel и интеграций с РФ ЭДО/банками.<br>• Требуется выровнять `drift_postgres` с PG 19, JCS RFC 8785, Stateless MCP `2026-07-28` и встраивание в веб-шелл `FlexCRM`. |
| **Вариант B: Федеративный Гибрид («Dart Accounting/Client Core + Axioma Sidecars & Control Plane»)** ⭐ *Базовая гипотеза* | Ядро учёта, налогов, регистров, TUF-контента, Standalone/On-Prem сервера (на лёгком предсказуемом Dart `Relic`/`Shelf` без магии Serverpod ORM!) и кроссплатформенный клиент остаются на **Dart (`erp-sdk`)**, а облачный Control Plane (Identity, `Tariffler`, `Billium`, `ControLLM`), хранение файлов 402-ФЗ (`Vaulter`), OCR/RAG (`KnowKit`), парсинг Excel/XML (`AgentHub`) и внешний egress (`Proxyma`) подключаются как **готовые сервисы экосистемы по контрактам** | • Сохраняет 100% инвестиций в `erp-sdk` и уникальный козырь **Standalone («файловая 1С») + компилируемый AOT On-Prem без раскрытия кода**!<br>• Избавляет Dart-команду/агентов от переписывания `Vaulter`, `Tariffler`, `Billium`, `KnowKit`, `AgentHub`, `Proxyma`.<br>• Убирает лишнюю прослойку Serverpod ORM (всё равно отключённую флагом `enableMigrations: false`), опираясь на чистый `Drift` + OpenAPI 3.1 + Stateless MCP. | • Требует идеально чёткого контракта деградации для `Standalone / Air-Gap On-Prem` (где облачных `Vaulter`/`KnowKit` нет и работают локальные адаптеры ФС + локальный OCR/Ollama). |
| **Вариант C: Cloud Backend на PHP 8.6 / Laravel 13, а Dart только для POS/Standalone** | Переписать облачный сервер AiFina на PHP 8.6 в одном стеке с `FlexCRM`, оставив `erp-sdk` только для `AiResto` POS | • Максимальное единообразие с `FlexCRM` и пакетами PHP. | • **Огромная потеря:** выбрасывает/дублирует 49k LOC уже отлаженного и покрытого на 95% `axioma_tax`/`axioma_finance`/`axioma_regcontent`; убивает единый бинарник для On-Prem (PHP отдаёт исходники клиенту!) и ломает паритет `Standalone ↔ Cloud`. |

> **Предварительный вектор владельца и архитектора (проверить стресс-тестом в `research/02`):** **Вариант B** выглядит стратегически сильнейшим — особенно для On-Premise и Standalone рынка РФ, где компилируемый в нативный машинный код AOT-сервер/десктоп Dart защищает интеллектуальную собственность платформы не хуже бинарника 1С, при этом в облаке не изобретает заново `Tariffler`, `Billium`, `Vaulter`, `KnowKit` и `AgentHub`. При этом в `research/02` нужно жёстко проверить вопрос: **оставлять ли `Serverpod 3` в `aifina_server` или заменить его на тонкий модульный HTTP/WS-хост на `Relic` / `Shelf` поверх уже готового `CommandBus` из `erp-sdk`?**

---

## 3. Три контура развёртывания и их архитектурный паритет

Прямое наследие успеха 1С — возможность начать на ноутбуке одного бухгалтера и вырасти до облачного кластера или защищённого корпоративного контура без смены программы:

| Характеристика | Контур 1: **Standalone («Файловая 1С 2.0»)** | Контур 2: **Local Server (On-Premise / Enterprise Box)** | Контур 3: **Cloud SaaS (`finup.ru` / `aifina`)** |
|---|---|---|---|
| **Целевой сегмент** | Микро-ИП, фриланс-бухгалтеры с локальными базами, полная автономность без интернета | Компании 2–200 чел., заводы, оборонка/госсектор, закрытые контуры ИБ (вкл. Air-Gap) | Основной МСБ, сети `AiResto`, клиенты `FlexCRM`, облачные бухфирмы-аутсорсеры |
| **Процессная топология** | 1 процесс: Flutter Desktop + embedded Dart kernel | Нативный AOT-бинарник `aifina-server` (или `docker compose`) + Desktop / Web клиенты по LAN | Горизонтально масштабируемые stateless-воркеры + Control Plane экосистемы |
| **СУБД** | Локальный **SQLite 3 (WAL)** + шифрование (`SQLCipher` / `sqlite3mc`) + жёсткий запрет NFS/SMB + PID-lock | Локальный **PostgreSQL 19** (или SQLite до 3 юзеров) | **PostgreSQL 19** в РФ ЦОД (152-ФЗ), гибридная/выделенная изоляция + `FORCE RLS` |
| **Файлы и архив первички** | Локальный зашифрованный CAS-каталог рядом с базой | Локальный SeaweedFS / S3 или встроенный `Vaulter` | Облачный `Vaulter` + Zero-AGPL S3 (`If-None-Match: "*"`, Legal Hold 402-ФЗ) |
| **AI и OCR** | Опционально: облачный API по ключу ИЛИ локальный `Ollama` (`Qwen3`) + детерминированный L2 режим без сети | Облачный шлюз РФ LLM ИЛИ **Air-Gapped AI Pack** (`Ollama`/`vLLM` + `Whisper`/`Loqum` + локальный Docling OCR + зашифрованный RAG) | Полный контур `AgentHub` + `KnowKit` + `ControLLM` + РФ LLM / BYO ключи |
| **Доставка законов (`.atcp`)** | Автозагрузка по HTTPS при наличии сети ИЛИ ручной импорт `.atcp`-файла с флешки (Air-Gap) | HTTPS TUF-пул ИЛИ ручной импорт `.atcp` с проверкой 4-ролевой Ed25519 TUF-цепочки | Централизованная дистрибуция из `Regulatory Cloud` |
| **Лицензирование** | Подписанный Ed25519 офлайн-токен (perpetual бинарь + подписка на обновления `.atcp`) | Ed25519 офлайн-лицензия с привязкой к fingerprint (`K из N`) + `Grace → Read-Only` | Централизованный `Tariffler` (`EntitlementSnapshot` Ed25519) + `Billium` |
| **Переезд между контурами** | `ModeMigration` ETL → Local Server / Cloud (сохранение ID, версий, хэшей и проверка `Σд = Σк`) | Двусторонний переезд `On-Prem ↔ Cloud` (fenced tenant snapshot + сверка контрольных сумм) | Полный offboarding-экспорт в Standalone-контейнер / `EnterpriseData` (0 lock-in!) |

---

## 4. Декомпозиция монорепозитория AiFina (Целевой эскиз до Deep Research)

Чтобы избежать превращения самого продукта `aifina` в новый монолитный комбайн (главный порок типовых конфигураций 1С БП/ERP), кодовая база продукта должна строиться как набор изолированных доменных модулей поверх `erp-sdk`:

```text
aifina/
├── apps/
│   ├── aifina-server/            # Серверный composition root (Cloud + On-Prem AOT binary)
│   ├── aifina-client/            # Единый Flutter клиент (Web WASM + Desktop Linux/Win/macOS + Mobile iOS/Android)
│   ├── aifina-web-embed/         # Лёгкий федеративный адаптер слотов для встраивания в FlexCRM shell
│   └── regcloud-publisher/       # (Или отдельный репо Этапа X) Конвейер Law Watch Agent + HITL + .atcp signer
├── modules/                      # Базовые прикладные домены («Ядро БП 3.0 + УНФ + Управленка»)
│   ├── core-org-parties/         # Организации, Юрлица/ИП, Холдинги, Контрагенты (ЕГРЮЛ/ИНН/КПП), Договоры
│   ├── ledger-accounting/        # План счетов РСБУ (94н) + Управленческий план, Субконто, Проведение, Сторно, Закрытие месяца
│   ├── bank-treasury/            # Расчётные счета, Выписки CSV/1С/OpenAPI банков, Платёжки, Касса, Платёжный календарь, Прогноз разрывов
│   ├── sales-purchases-edo/      # Счета, Реализации, Поступления, УПД 5.03/УКД, Счета-фактуры, Акты сверки, ЮЗЭДО + УКЭП/МЧД, OCR-инбокс
│   ├── tax-statutory-ru/         # Страновой пакет RU: НДС 22% (Книги покупок/продаж), УСН 5/7/20М (КУДиР), ОСНО, АУСН, ПСН, ЕНС, XML-отчётность ФНС
│   ├── fixed-assets-lease/       # ОС, НМА, Капвложения и Аренда (ФСБУ 6/2020, 26/2020, 25/2018 ППА/ОА)
│   ├── analytics-budgeting/      # СКД 2.0 отчёты (ОСВ, CF, P&L, Баланс ФСБУ 4/2023), Бюджетирование ЦФО, Кокпит Владельца
│   ├── migration-1c/             # Конвейер миграции из 1С (EnterpriseData, ОСВ, генератор/приёмник .epf, 3-гейтовая сверка)
│   ├── studio-customization/     # AiFina Studio: визуальный и AI конструктор страниц/справочников/документов (AxiomaIR, cst_*)
│   ├── partner-whitelabel/       # B2B2C кабинет бухфирмы-аутсорсера (мультибаза на 50–500 клиентов, светофор дедлайнов, White-Label)
│   └── ecosystem-bridges/        # Швы: Billium FinBridge (ADR-065), FlexCRM Wire/Commerce/Attendance, AiResto Sync, AgenTools PHP↔Dart
├── configurations/               # Подключаемые функциональные и отраслевые пакеты (на axioma_dev_sdk 2.0 / RegHub)
│   ├── conf-trade-warehouse/     # Складской и партионный учёт (FIFO/Средняя, резервы, комплектация, инвентаризация ФСБУ 28/2023)
│   ├── conf-marketplace-sellers/ # Селлер-учёт Wildberries, Ozon, Яндекс.Маркет (отчёты комиссионера, логистика, УСН/НДС селлера)
│   ├── conf-payroll-hr/          # Кадры и Зарплата (ЗУП-модуль: штатка, табель, оклады/отпуска/больничные, НДФЛ 5 ступеней, взносы, 6-НДФЛ/РСВ/ЕФС-1)
│   ├── conf-construction/        # Бухучёт строительства (ПБУ 2/2008, КС-2/КС-3 из FlexCRM vert_construction, давальческое сырьё М-15)
│   └── conf-holding-ifrs/        # Элиминация ВГО группы компаний, консолидированная отчётность и трансформация МСФО
├── content-packs/
│   └── ru-baseline-2026/         # Исходники и golden-корпус базового регуляторного пакета РФ (.atcp)
├── contracts/                    # OpenAPI 3.1, AsyncAPI 3.0, FinBridge JSON Schema, Stateless MCP 2026-07-28 манифесты
└── tools/                        # AST-линты, RLS-diff гейт, statutory XSD валидаторы ФНС, генератор 1С .epf, swarm-gates
```

---

## 5. Швы роста (Trigger-Gated — закладываются интерфейсно, не раздувают старт)

По проверенному принципу из `Edufy` и `FlexCRM`, тяжёлая инфраструктура не тащится в первый день, но получает чистый контрактный шов:

| Технология / Контур | Интерфейсный шов с Дня 1 | Чёткий триггер активации |
|---|---|---|
| **OLAP-движок (`ClickHouse` / `DuckDB`)** | Вся аналитика изолирована за `SemanticQuery` + материализованными `rpt_rollup` в PG/SQLite | Объём журнала одного холдинга `> 10–50 млн` строк проводок или P95 сложных многомерных ОСВ `> 1.5 сек` |
| **Брокер событий (`NATS JetStream` / `Kafka`)** | Transactional Outbox / `SyncQueue` + идемпотентные курсоры (`cp_aifina_export_cursors`) | Входящий поток `> 500 финансовых фактов/сек` от внешних биллингов/касс |
| **Изоляция сторонних серверных плагинов (`WASM` / `bwrap` subprocess gRPC)** | Первые официальные конфигурации компилируются статически (battery-included) под контролем `Tariffler`/`ShellCapabilities` | Открытие `RegHub` для загрузки серверного кода независимых внешних вендоров |
| **Прямой шлюз оператора ЭДО/Отчётности ФНС** | Единый порт `EdoProviderPort` / `TaxSubmissionPort` через API спецоператоров (Диадок / СБИС / Контур / Астрал) | Набор критической массы клиентов для получения собственного статуса оператора ЭДО/отчётности (при экономической целесообразности) |
| **Мультистрановые пакеты СНГ (`KZ`, `BY`, `UZ`)** | Ядро на 100% страно-нейтрально (`country-pack-as-content`, ISO 6523 `party_identifier`, IAS 21 валюты, `.atcp` по `jurisdiction`) | Подтверждённый коммерческий спрос после захвата целевого сегмента в РФ |
