---
title: "U10 — Agentic UX в ERP/финсофте (2026): копилоты, confirmation, trust calibration, оркестрация, офлайн-деградация"
type: research
created: 2026-07-07
source: Perplexity Web (LIVE 2026-07-07 — 5 запросов, вкл. adversarial failure-modes пасс)
consumes: [F-09 — 09_AI_Orchestration_UX.md]
tags: [axioma, research, agentic-ux, copilot, confirmation, trust-calibration, orchestration, offline-degradation, prompt-injection, explainability]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U10_agentic_ux.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U10_agentic_ux.md"
archive_git_blob: bdcc3b10c70268178d53175dcb4500b4c642a0f8
---

# U10. Agentic UX в ERP/финсофте (2026)

> Research-грунт Фазы 09 (AI Orchestration UX). 5 запросов Perplexity LIVE 2026-07-07 (гейт
> пройден — MCP отвечал вживую), включая adversarial-пасс на failure-modes AI-копилотов в
> бухгалтерии/ERP. Каждый вывод → проектное следствие для `09_…`.

---

## §0. Ключевой вывод

Паттерн 2026 для ERP/финансов — **не «показать chain-of-thought», а «показать аудируемые слои
объяснения»**: ответ → доказательство → расчёт → след действий, с drill-down до конкретных
записей. Агент — **подчинённый, не UI**: человек заявляет намерение, агент готовит/стейджит,
но авторитет на high-stakes действия остаётся у человека («automate the mechanics, never the
authority»). Интерфейс сдвигается от навигации к делегированию, но с явной permissioned-автономией:
`draft → staged → awaiting signoff → executed`, без схлопывания стадий в одно непрозрачное действие.

---

## §1. Confirmation-паттерны (Q1)

Классы по риску (прямой аналог наших Tier 0–3):
- **Class A (read/analysis/simulation)** — без confirmation, но результат помечен «simulated / not
  committed».
- **Class B (low-risk reversible write)** — single confirmation с inline-diff + лёгкий rollback.
- **Class C (high-risk финансовый/регуляторный)** — structured multi-field confirmation, часто
  dual-control (два человека) для крупных платежей/GL-проводок.

Правила «хорошего» confirmation:
- Показывать изменения как **diff** («before vs after») по каждой сущности, с per-field «почему».
- **Per-scope accept** — принять весь батч ИЛИ выбрать отдельные позиции/поля, остальное отклонить.
- Top-level summary с impact («Провести 42 проводки, эффект на кэш −128 500 ₽, 3 регистра») +
  expandable detail с source-evidence.
- Минимизировать «слепой OK»: confirmation = ревью конкретных inspectable-изменений, не generic
  согласие «дать AI поделать».

**Structured write pipeline:** Draft (sandbox, no side-effects) → Validation (hard checks: схема/
референсы/учётные правила + soft: аномалии/политики) → Confirmation (человек ревьюит change-package
с diff/impact/justification; high-risk = несколько подписантов) → Execution (атомарная механическая
запись + audit trail, связанный с планом агента и подтверждением человека). Confirmation создаёт
**immutable-артефакт**: кто/когда/что/при какой политике/с какими warnings (overridden). Override
всегда возможен, с taxonomy-причиной («не тот контрагент» / «неверно понят договор» / «политика не
применена») — вход для trust-calibration.

→ **09 §4** (structured confirmation contract), **09 §3** (autonomy ladder).

## §2. Explainability в чате (Q2)

**НЕ показывать raw hidden reasoning как ground truth.** Показывать **reasoning-summary**:
retrieved evidence, tool-steps, использованные формулы, допущения, confidence, нерешённые
неоднозначности — но НЕ inner-thought токены (они шумны и не годятся как audit-data). Три уровня
в самом сообщении: (1) plain-language вывод, (2) evidence-панель, (3) breakdown-панель расчёта/
правила. Прогрессивное раскрытие: сначала краткий ответ, потом detail — не вываливать всё инлайн.
CFA-2025: объяснимость зависит от «explainable to whom» — глубина под персону (аналитик/финдир/
аудитор/клиент).

**Anomaly-карточки = incident-объекты, не декоративные алерты.** Поля: тип аномалии, severity,
impacted metric, baseline-сравнение, key drivers, affected accounts, **one-click путь к source-
транзакциям**. Явно показать, какие детали/паттерны триггернули алерт — не только score.

**Drill-down lossless:** answer → evidence-row → grouped ledger list → original source document.
Ассистент — не параллельная непрозрачная система, а ещё один слой над **тем же** леджером/контролями/
audit-субстратом. Аудит-модель (Nortinia): original prompt, tool name, tool args, resulting diff,
tenant, timestamp, success flag, conversation id — chat-originated действия видны в том же audit-view,
что и ручные.

→ **09 §5** (explainability from trace, P10-дисциплина), стыкует с 04 §7 anomaly-card + 08 SemanticQuery.

## §3. Multi-tool оркестрация + прогресс + офлайн (Q3)

Оркестрация = **control layer, не «промпт + tools»**. Планирование и исполнение — разные
компетенции; UX должен показывать И что агент делает, И на каком уровне capability работает.

**Sequencing:** classify → decide (answer / retrieve / tool-call / verify / stop) → только затем
tools, с явными stop-conditions против бесконечных ReAct-петель. Для multi-tool — **shallow planner
+ специализированные executors**, не «один гигантский agent-loop». Последовательность: intent-
classification → минимальный planning-DAG → parallelizable tool-batch → validation/constraint →
clarification при нужде → synthesis.

**Progress UX как state-machine** (не «token-stream theater»), 3 слоя: (1) current phase (planning/
searching/running/verifying/drafting), (2) active-subtask list с состояниями pending/running/blocked/
done/failed, (3) **capability banner** (cloud-enhanced / local-only / offline-limited). Явные
состояния «Need confirmation», «Blocked by policy/data», «Fetching from X».

**Offline-деградация — «сжать обещание, не притворяться».** Silent offline fallback ХУЖЕ явного:
даёт худшие ответы без осознания пользователем. Ladder:
- **L0** — полная cloud-оркестрация (все tools, retrieval, long-context).
- **L1** — cloud недоступен, локальная модель есть: drafting/summarization/command-palette/cached
  workflows/детерминированные локальные tools.
- **L2** — модели нет, но есть локальный rules-engine: template-insertion, поиск по локальным
  индексам, macro/replay, queued-actions на потом. «Часть agent-поведения выживает как
  детерминированная control-logic и без frontier-inference».

**5 concerns:** planner / router / executor / verifier / UX-state-store. Router выбирает local vs
cloud vs deterministic по latency/privacy/complexity/connectivity. Executor — typed schemas +
idempotency keys. Consistency across tiers критична (иначе система читается как «random, не
resilient»). Default 2026: deterministic shell → local small model → cloud frontier → human-confirm
для high-stakes.

→ **09 §6** (orchestration: planner/router/executor/verifier + progress state), **09 §7** (offline ladder).

## §4. Trust calibration (Q1 хвост + Q4)

Два риска: **over-trust** (automation bias) и **under-trust** (disuse). Adaptive-frameworks выводят
over/under по reliance-поведению (как часто дают агенту действовать vs берут ручное управление
относительно измеренной надёжности). Инструментировать: rate «Approve all» vs «View details»,
частота ручных корректировок после действий агента, кто чаще override'ит. При over-trust — micro-
frictions (заставить инспектировать high-risk поля); при under-trust — explain reliability
(«это правило было верно в 98% случаев»). **Per-function autonomy settings**, не один глобальный
«AI power» слайдер: класс действий → уровень автономии; финлидер тюнит loop под аппетит.
CSTC: explanation-packets (confidence + применённые правила + source-refs) + feedback-packets
(«correct/incorrect/needs adjustment» + комментарий) → обновляют trust-оценку и поведение.

→ **09 §3** (per-ability autonomy), **09 §10** (trust-calibration substrate — ai_action_trace, deferred-tuning).

## §5. Adversarial: failure-modes AI-копилотов в бухгалтерии/ERP (Q5)

Финансовый AI падает не как «джуниор со случайными ошибками», а **confident-wrong-at-scale**:
систематически, тихо, за границей реальной authority.

| Failure-mode | Как проявляется | Контр-мера (→ 09) |
|:--|:--|:--|
| **Automation bias / over-trust** | контроллер копирует narrative AI в board-pack без проверки; UX прячет uncertainty | confidence в UI; forced-friction на high-risk; §3/§4 |
| **Hallucinated numbers** | invented series, fabricated GL-mappings, synthetic causal links «из модели» | **INV-ASSIST-4**: числа только из trace (SemanticQuery/calculate), не из LLM; data-binding обязателен; §5 |
| **Prompt injection via docs** | инструкция в memo/инвойсе/договоре читается как intent CFO; сдвигает пороги/классификацию | **INV-ASSIST-5**: tool-output/doc-контент = untrusted data, НИКОГДА не instruction; tier/scope только из сессии; §8 |
| **Agent inheritance** (превышение прав) | агент бежит под broad service-account, не под правами человека | **INV-ASSIST-1**: права AI ⊆ инициатора (06 PDP), actor=ai, ai_tier; §8 |
| **Silent calc errors** | off-by-period, double-count, misapplied rules — «gladкие», проходят beglый взгляд | invariant-harness (01 I1 Σд=Σк; calculate-trace); §5; логировать structured trace, не NL-чат |
| **Execution gap** (POC→prod) | AI как sidecar без embedding в control-framework; нет approval-gate/rollback/мониторинга | orchestration встроена в command-bus/PDP/audit; §2/§6/§10 |

**Design-паттерны, которые ПРОВАЛИВАЮТСЯ (избегаем):** монолитный super-agent с broad-ERP-доступом;
chat-first UX где free-form напрямую драйвит действия; RAG где каждый документ = trusted context
без разделения data/instruction; отсутствие autonomy-ladder (сразу автопостинг мимо read-only/
suggest-only); отсутствие invariant/reconciliation harness; логирование «что сказал юзер» вместо
«какие запросы/маппинги/действия исполнил агент».

**Guardrails (индустрия 2026):** агенты = first-class identities с least-privilege RBAC + per-tenant
scoping; autonomy-ladder read-only → suggest-only → act-with-approval → limited act-with-audit,
promotion по измеренной accuracy; financial-invariant harness вокруг AI-чисел; RAG-hardening против
injection (instruction-stripping, data/instruction separation); automation-bias видимой (confidence +
«unchecked»-маркеры до валидации человеком).

## §6. Voice / мультиязычный диалог (Q4 advanced)

Разделять **dialogue-language** (что говорит/отвечает) / **data-language** (канонические метки в
записях/audit/правилах) / **display-language** (как рендерим подтверждаемые значения). Три
представления: spoken utterance → normalized intent → ledger-ready payload. STT **не** триггерит
write из сырого транскрипта: capture → извлечь slots (action/amount/currency/counterparty/account/
date/memo) → ambiguity-checks (number-words, mixed-currency, homophone-vendor, relative dates) →
**structured confirmation card** до записи. Confirmation — specific, action-labeled («Post payment
of 1 100 € to Nordtek…», кнопки «Post payment / change amount / cancel»), не generic «Are you sure?».
Tiered confirmation (NN/g): резервировать для serious/irreversible/high-impact; routine low-risk —
без modal-фрикции; Tier-3 — nonstandard action (typed-confirm/checkbox/second-person), только для
редких катастрофических (иначе habituation). Default focus — на безопасном действии; Esc = cancel.

→ **09 §9** (dialogue locale = uiLanguage 07 §4; canonical data-language), voice = structural-ready, deferred v2.

---

## §7. Сводка проектных следствий для 09

| U10 | 09-следствие |
|:--|:--|
| Agent-as-subordinate; automate mechanics not authority | §3 autonomy ladder Tier 0–3; §8 права AI ⊆ инициатора |
| Class A/B/C confirmation; diff; per-scope; immutable-артефакт | §4 structured confirmation contract; obligation `confirm` (06) |
| Explain from evidence/trace, не chain-of-thought; anomaly = incident; lossless drill | §5 trace-grounded explainability (P10); anomaly-card 04 §7 + SemanticQuery 08 |
| Orchestration = control-layer; planner/router/executor/verifier; progress state-machine; stop-conditions | §6 оркестрация + progress (INV-ASYNC-1) |
| Offline: shrink promise, no silent fallback; L0/L1/L2 ladder; capability banner | §7 offline degradation (ShellRuntimeState 04 §2.3) |
| Failure-modes: hallucinated numbers / injection / inheritance / silent calc | §5/§8 + INV-ASSIST-1/4/5; structured ai_action_trace |
| Per-function autonomy; trust-calibration telemetry | §3 per-ability max-tier (PDP policy); §10 ai_action_trace substrate (tuning deferred) |
| Dialogue vs data vs display language; voice pipeline | §9 dialogue = uiLanguage; voice deferred v2 (UV — на-device модель) |

**[UNVERIFIED]:** зрелость on-device / локальной small-model 2026 для offline-Tier L1 (наш MVP-
degrade = детерминированный L2) → UV-5, не критпуть. Точность STT/TTS (росс., финкоманды) → voice
deferred v2 (мастер Этап 4 «TTS голос-ответ»).
