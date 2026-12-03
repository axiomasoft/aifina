# План разработки платформы AiFina 2.0 (`plan/`)

> **Статус программы:** **`Session 1 COMPLETE — Синтез видения, аудиты экосистемы и пакет из 17 промптов Gemini Deep Research готовы.`**
>
> Следующий шаг: прогнать промпты из [`plan/research/INDEX.md`](research/INDEX.md) (`01..17-*.txt`) через **Google Gemini Deep Research**, сохранить полученные отчёты в `plan/research/outputs/` (или перезаписать `.txt`-файлы) и запустить **Сессию 2** готовым промптом из [`NEXT_SESSION_PROMPT.md`](NEXT_SESSION_PROMPT.md).

---

## 1. Архитектурная выжимка целевой системы (AiFina 2.0)

- **Продукт и позиционирование:** Полноценный **AI-native аналог платформы и типовых решений 1С** («Платформа прикладных метаданных + Бухгалтерия РСБУ и Налоги + Управленческий кокпит собственника + B2B2C Мультибухгалтерия для аутсорсеров + Подключаемые отраслевые конфигурации»).
- **Снятие исторического противоречия («Финолог ИЛИ 1С»):**
  - **Единый первичный факт → Три синхронных контура учёта (`Zero «Три правды»`):** один документ (`УПД 5.03`, `Выписка банка`, `Смена AiResto`, `Факт Billium`, `Отчёт WB/Ozon`, `Ведомость ЗП`) детерминированно двигает (1) операционные субкниги (деньги, ДЗ/КЗ, партии FIFO, расчёты с персоналом), (2) управленческую книгу (`Cash Flow`, `P&L`, `Упр. Баланс`, `ЦФО/Точки`) и (3) регламентированную книгу **РСБУ (Приказ 94н) + НУ (ПБУ 18/02, Книги НДС 22%, КУДиР УСН 5%/7%/15%, ФСБУ 4/5/6/25/26/27/28)**.
  - **Двуликий интерфейс по активной персоне (`Owner` ↔ `Chief Accountant`):** собственник видит здоровье бизнеса за `≤ 10 сек` без единого бухгалтерского термина; главбух переключается в сверхплотный клавиатурный пульт (`trina_grid` 100k+ строк, СКД 2.0, 0 модального стекинга «форма на форме»).
- **Фундамент на реальном коде экосистемы Axioma (на 02.12.2026):**
  - **Готовое ядро `~/projects/packages/erp-sdk` (~49k LOC Dart `^3.13` / Flutter `3.47` / Drift SQLite+PG, 809 PASS, >91–95% coverage):** `axioma_finance` (multi-leg `BigInt` GL, сторно, `PeriodCloseService`), `axioma_tax` (битемпоральный налоговый движок, 0 налоговых констант в коде), `axioma_regcontent` (4-ролевой Ed25519 TUF клиент пакетов `.atcp`), `axioma_authz` (`can()` p99 = 2 мкс AOT + генератор PG `FORCE RLS`), `axioma_ui` (`AXF v1`, 2D-бюджет композиции, DTCG токены), `SemanticQuery` (СКД 2.0), `ModeMigration` ETL.
  - **Готовые сервисы и мосты `~/projects/packages/*` + `flexcrm` + `airesto`:** `Billium` (152 табл. AR + живой контракт `billium.accounting.fact.v1` + `contracts-dart` + сверка счёта `62`), `Tariffler` (`slot = 'app:accounting'`), `ControLLM`, `Vaulter*` (архив первички 402-ФЗ, Univer Sheets, Typst), `KnowKit` (Docling OCR + `pgvector` RAG + Stateless MCP `2026-07-28`), `AgentHub` (Rust `bwrap` `calamine` парсер `.xlsx/.xml`), `Proxyma` (ГОСТ mTLS), `Loqum` (STT), федеративный слот `first_party_sibling` в `FlexCRM` и sync-контракт смен `AiResto`.
- **Три контура развёртывания из одной кодовой базы:**
  1. **Standalone Desktop + SQLite WAL** («файловая 1С без лимита 4 ГБ и порчи файла»);
  2. **Local Server (On-Premise AOT / Docker)** для закрытых корпоративных и Air-Gap контуров (включая локальную LLM и голос);
  3. **Cloud SaaS (РФ, 152-ФЗ, PostgreSQL 19)** с поддержкой холдингов и B2B2C кабинета бухфирм-аутсорсеров на 50–500 клиентских баз.

---

## 2. Навигация по документам Сессии 1 (`plan/`)

### A. Архитектурный синтез и дорожная карта (`plan/` root)
| Документ | Содержание |
|---|---|
| [`00-VISION-AND-EVOLUTION-SYNTHESIS.md`](00-VISION-AND-EVOLUTION-SYNTHESIS.md) | **Главный смысловой документ Сессии 1:** как продукт задумывался 5 месяцев назад, что изменилось к декабрю 2026, переход к полноценному аналогу 1С, **реестр 22 вскрытых противоречий (`C-01..C-22`)** и 12 незыблемых законов ядра |
| [`01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md`](01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md) | Макро-формула платформы, конвергенция `Dart erp-sdk` ↔ облака Axioma (`PHP 8.6 / PG 19 / Rust`), матрица 3 контуров развёртывания, структура монорепо и швы роста |
| [`02-ACCOUNTING-TAX-AND-METADATA-ENGINE.md`](02-ACCOUNTING-TAX-AND-METADATA-ENGINE.md) | Переизобретение 6 примитивов 1С, трёхконтурная Главная книга (`Субкниги + MGMT + РСБУ/НУ`), проведение без ночного перепроведения (`Zero-Reposting`), налоги РФ 2026+ и `Regulatory Cloud` (`.atcp` v2) |
| [`03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md`](03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md) | Трёхуровневая тенантность, единый PDP + переключение активной роли/персоны, PII-vault 152-ФЗ, 3 плоскости лицензий Ed25519 + `Tariffler` и B2B2C мультибухгалтерия (White-Label) |
| [`04-AI-MCP-UX-AND-EXTENSIBILITY.md`](04-AI-MCP-UX-AND-EXTENSIBILITY.md) | 5 автономных AI-контуров (`Month-Close Co-Pilot`, авто-матчер, RAG НК/ФСБУ, Air-Gap LLM), СКД 2.0 (`SemanticQuery`), двуликий UX без модального ада, швы экосистемы и конфигурации `RegHub` |
| [`05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md`](05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md) | Граф 13 фаз разработки (`Phase 00..12`, релизы `M1..M4`), **матрица 20 открытых развилок (`DF-01..DF-20`)** и протокол автономного роя ИИ-агентов для Сессии 2 |
| [`NEXT_SESSION_PROMPT.md`](NEXT_SESSION_PROMPT.md) | **Готовый промпт для запуска Сессии 2** после получения отчётов Gemini Deep Research |

### B. Верифицированные первичные аудиты входной базы (`plan/artifacts/`)
| Артефакт | Покрытые источники |
|---|---|
| [`artifacts/01-early-docs-and-legacy-plan-audit.md`](artifacts/01-early-docs-and-legacy-plan-audit.md) | `docs/00..03`, `Research/AiFina/` (`FinBrain`), боли 1С v2.1, архивный план `2026.07.27-AIFINA` (`P0..P9`) |
| [`artifacts/02-master-plan-v3-and-erp-research-audit.md`](artifacts/02-master-plan-v3-and-erp-research-audit.md) | `Research/Решения/` (`00_MASTER_PLAN_V3`, UI Shell, Roles, 1C Migration, `aifina-readiness`) и все 32 файла `Research/ERP/` (`A1..A5`, `R1..R10`, `U1..U12`, `V1..V4`) |
| [`artifacts/03-erp-impl-and-finance-boundary-audit.md`](artifacts/03-erp-impl-and-finance-boundary-audit.md) | `Research/ERP-IMPL/` (`00-user-intent`, `01-premortem`, `Money`, `Temporal`, `AuthZ`, `Tax`, `Lint`, `P7`) и октябрьская итерация `Research/Финансы/` (`2026-10-12`) |
| [`artifacts/04-live-ecosystem-and-erp-sdk-code-audit.md`](artifacts/04-live-ecosystem-and-erp-sdk-code-audit.md) | Живой код `~/projects/packages/erp-sdk`, все 23 пакета `~/projects/packages/*` (`billium`, `billium-reconcile`, `tariffler`, `vaulter*`, `knowkit`, `agenthub` и др.), `flexcrm`, `airesto`, `edufy`, `swissknifeman` |

### C. Пакет промптов для Google Gemini Deep Research (`plan/research/`)
- **Полный реестр и инструкция:** [`research/INDEX.md`](research/INDEX.md) (**17 самодостаточных `.txt` промптов**: `01` Платформенный бенчмарк 1С/SAP/Pennylane · `02` Конвергенция стека и 3 контура · `03` РСБУ + Управленка + Zero-Reposting · `04` Налоги РФ 2026–2027 + ФСБУ + КУДиР/НДС · `05` Regulatory Cloud `.atcp` v2 + ФНС XML/КС + ЕНС · `06` ЮЗЭДО УПД 5.03 + УКЭП/МЧД + Архив 402-ФЗ · `07` OpenAPI Банков + Казначейство + Прогноз · `08` Склад FIFO + Селлеры WB/Ozon · `09` Зарплата и Кадры ЗУП + НДФЛ 5 ступ. · `10` Мультиарендность + White-Label Бухфирмы + Холдинг ВГО · `11` СКД 2.0 + UX Владелец vs Главбух · `12` AI-Агенты учёта + Stateless MCP + Air-Gap LLM · `13` Швы `Billium`/`FlexCRM`/`AiResto` + `RegHub` · `14` Миграция из 1С `.epf` + 3-Gate ОСВ · `15` Формальная верификация + Statutory Golden CI + ИИ-рой · **`16` Убийца Конфигуратора и псевдо-SQL 1С: `AiFina Studio` + `axioma_dev_sdk` 2.0 + Fluent Query DSL** · **`17` Глубокая интеграция `axiomasoft/agentools` (`L3` PHP↔Dart, саги `ScenarioRunner` и ИИ-конструктор)**).
