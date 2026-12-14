# AiFina — Продуктовый запуск, Облачный портал, «Предприятие» и Экосистема Axioma (Готово к Слою 1)

> **Дата фиксации Этапа 2:** 2026-12-14  
> **Статус:** **Этап 2 проектирования + Независимый Pre-Launch Аудит 2 (`GPT-6.3 Astra xHigh`) ЗАВЕРШЕНЫ на 100%** (синтез всех **17 отчётов Deep Research `DR-01..17`** включая `DR-07` Flutter UI & `Themeply` + разбор Flutter 3.50 `A2UI 1.0` / `Stable Native Interop` / `Genkit Dart 1.0` + 3-модельный консилиум **Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5 High** + закрыты все 19 блокеров `A01–A19`, 8 majors `B01–B08` и 8 проверок синтеза `C01–C08` + боевой конвейер `WAVE1-ORCHESTRATOR-AND-ROSTER.md`).  
> **Защита от пинг-понга:** Все 8 вех Слоя 1 приведены к боевому стандарту `P6.2` (**24 логических слайса / 32 физические одно-репозиторные операции** с `## Slice Manifest`, `## Reuse Manifest`, `§3 Verbatim Contracts`, единым источником команд `§5 Scoped Gates`, единым **`§6 Shared Verification Checklist` + `Reviewer Anti-Blocker Shield`**) и интегрированы с мультирепо/мультиязычным `plan/supervisor-kit/`.  
> **Правило границ:** `~/projects/flexcrm` строго **READ-ONLY** (0 правок до зелёного `W1-M8`, охраняется SHA-256 content-fingerprint `flexcrm-fingerprint.sh`).

---

## 1. Навигация по комплекту (с чего начать чтение)

| Приоритет | Файл | Что внутри |
|---|---|---|
| **1 (Визуальный атлас)** | [`07-CONSILIUM-SYNTHESIS-AND-ECOSYSTEM-MAP.md`](07-CONSILIUM-SYNTHESIS-AND-ECOSYSTEM-MAP.md) | **6 Mermaid-диаграмм всей архитектуры**, полный справочник всех новых и существующих пакетов (`paritone`, двуязычный `Tariffler`, `portal-kit`, `PubHub`, `configs/enterprise`, `aifina-app-mcp`, `Host Deployer`), `identifier-registry.v1`, Матрица 11 ревизий полномочий и **100% выжимка Консилиума 3 моделей** |
| **2 (Стратегия 2 слоёв)** | [`01-MASTER-PLAN-TWO-WAVES.md`](01-MASTER-PLAN-TWO-WAVES.md) | Главная сводка: Слой 1 (лёгкий рабочий MVP для проверки контрактов `J1..J5`) vs Слой 2 (подробный backlog, детализируемый после Слоя 1) и сводка всех 8 ADR |
| **3 (Оркестратор и Запуск)** | [`WAVE1-ORCHESTRATOR-AND-ROSTER.md`](WAVE1-ORCHESTRATOR-AND-ROSTER.md) · [`WAVE1-EXECUTION-PROMPT.md`](WAVE1-EXECUTION-PROMPT.md) | Полный боевой конвейер `Neon Low` (5 ретро PASS-2, ростер **24 слайсов / 32 физических операций** `Astra`/`Neon`/`Hydrogen Low`, `MAX_ROUNDS=2`, OOM/disk/PG19, мультирепо `supervisor-kit`) и промпт старта |
| **4 (Слой 1 — MVP)** | [`wave1/INDEX.md`](wave1/INDEX.md) · [`W1-M1`](wave1/W1-M1.md) .. [`W1-M8`](wave1/W1-M8.md) | 3-трековый параллельный граф, ранние чекпоинты A/B/C, 5 тестов потери ответа, 12 швов и **8 детализированных карточек уровня `P6.2` (24 слайса / 32 операции с `Shared §6`)** |
| **5 (Слой 2 — Backlog)** | [`wave2/WAVE2-BACKLOG.md`](wave2/WAVE2-BACKLOG.md) | Полное ТЗ на 9 блоков (`W2-01..W2-09`) со всеми отложенными фичами, краевыми кейсами и слепыми зонами — детализируется строго после зелёного `W1-M8` |
| **6 (Нормативные ADR)** | [`adr/ADR-PL-01..08`](adr/) | 8 плотных ADR: `01` Лицензии/LAN, `02` Предприятие/Vibe SDK, `03` **`Paritone`** / двуязычный `Tariffler`, `04` Flutter 3.50.3/Vue 3.5/UI-плагины, `05` Анти-1С/10 персон/Онбординг, `06` Dual-MCP ИИ/152-ФЗ/`ControLLM`, `07` `portal-kit`/Cloud/SSO/`PubHub`, `08` Wave-0/Desktop/LAN Hub/CI |
| **7 (Машинные реестры и приёмка)** | [`seams.v1.json`](seams.v1.json) · [`owner-decisions.v1.json`](owner-decisions.v1.json) · [`04-DECISION-LEDGER-AND-OPEN-FORKS.md`](04-DECISION-LEDGER-AND-OPEN-FORKS.md) · [`06-GOLDEN-E2E-JOURNEYS-AND-ACCEPTANCE.md`](06-GOLDEN-E2E-JOURNEYS-AND-ACCEPTANCE.md) · [`02-FLEXCRM-ADOPTION-SUMMARY.md`](02-FLEXCRM-ADOPTION-SUMMARY.md) | Машиночитаемые реестры 12 швов и 7 решений владельца `B1..B7`, реестр 35 развилок (**`35 / 35 RESOLVED`**), 5 эталонных маршрутов `J1..J5` и передаточный лист для `FlexCRM` |
| **8 (Архив Этапа 1 + DR)** | [`03-FOUNDATION-CONTRACTS-AND-TOPOLOGY.md`](03-FOUNDATION-CONTRACTS-AND-TOPOLOGY.md) · [`05-ARCHITECT-BRAIN-DUMP-AND-HIDDEN-TRAPS.md`](05-ARCHITECT-BRAIN-DUMP-AND-HIDDEN-TRAPS.md) · [`deep-research/INDEX.md`](deep-research/INDEX.md) | Полевые заметки по 14 репо, 9 скрытых ловушек, 7 бизнес-решений владельца `B1..B7` и все 17 промптов/отчётов Deep Research (`outputs/` `01..17`) |

---

## 2. Следующие 3 шага владельца перед стартом кода

1. **Зафиксировать комплект плана и `plan/supervisor-kit/` в Git HEAD (`PLAN_SHA`):** сделать коммит в `~/projects/aifina` (Preflight §4.1 требует чистого `HEAD`).
2. **Подготовить внешние репозитории:** синхронизировать Rust v2 в `~/projects/packages/erp-sdk` и переключить/слить `billium-rust` (`feat/local-hardening`) и `controllm` (`codex/todo-completion`) в `main`/`master`; при необходимости скорректировать дефолты в [`owner-decisions.v1.json`](owner-decisions.v1.json) (`B1..B7` не блокируют `W1-M1`).
3. **Запустить новую сессию `Gemini 4 Neon (Low)`** по готовому промпту [`WAVE1-EXECUTION-PROMPT.md`](WAVE1-EXECUTION-PROMPT.md).
