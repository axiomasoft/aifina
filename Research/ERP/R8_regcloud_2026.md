---
title: "R8 — Regulatory Cloud 2026: TUF for data, schema-constrained LLM extraction, HITL review-UI"
project: Axioma
type: research
created: 2026-07-08
method: Perplexity Sonar Deep Research LIVE (3 точечных запроса) + adversarial-пасс
supersedes: —
inputs: [R5_law_monitoring]
tags: [axioma, regulatory-cloud, tuf, llm-extraction, human-in-the-loop, research]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/R8_regcloud_2026.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/R8_regcloud_2026.md"
archive_git_blob: 82819013e8a710837557a93b9ab5f891d3873190
---

# R8 — Точечный research-грунт Фазы 10 (Regulatory Cloud detailed)

> **Метод.** 3 запроса Perplexity Sonar Deep Research (LIVE 2026-07-08, `reasoning_effort=medium/low`),
> дистилляция субагентами, adversarial-пасс (что источник НЕ утверждает / помечает неуверенным).
> Дополняет `R5_law_monitoring.md` (источники НПА, пайплайн, ToS, рынок — верифицирован V1 2026-07-07),
> НЕ заменяет. Несущие для дизайна факты помечены **[LOAD-BEARING]**.

---

## 1. TUF для DATA-пакетов (2026)

**Production-реализации (издательская сторона).**
- **python-tuf** — reference-имплементация, полный набор ролей (root/timestamp/snapshot/targets) +
  делегирование; `pip install tuf` (pure-Python, verify=ed25519; для signing нужен
  `securesystemslib[crypto]`). Сильный выбор для **repository + signing workflow**.
- **go-tuf v2** — CNCF, «production use by various tech companies»; ключи ED25519/RSA/ECDSA.
- **tough (Rust, AWS)** — client-lib, TUF v1.0.0 с исключениями (нет delegated roles/TAP 3);
  **security-история: CVE-2025-2885/2886/2887/2888** (missing root-version validation, wrong sig
  selection, кэш отклонённого timestamp, incomplete rollback detection) — все исправлены в **tough 0.20.0**.
- **RSTUF (OpenSSF)** — сервис, artifact-agnostic, но **явно beta** (не полагаться для регуляторики сейчас).
- **Sigstore root-signing** — прод-TUF-репо, раздаёт `trusted_root.json` (**чистый JSON-данные, не код**).

Рекомендация источника: **python-tuf или go-tuf** для core signing-движка; RSTUF — миграция позже.
Спека CNCF-управляема, стабильная линия **1.0.x** — годна для аудита/регулятора.

**[LOAD-BEARING] Dart/Flutter TUF — НЕ СУЩЕСТВУЕТ нативно.** Многократно подтверждено: production-ready
нативного Dart/Flutter TUF-клиента нет (сообщество сфокусировано на server/systems-языках). Два пути:
(1) **реализовать минимальную клиентскую верификацию вручную в Dart** (спека «straightforward to
implement in any language»; метаданные = JSON → Dart-объекты, крипта через Dart или FFI); (2) **FFI/
platform-channel к нативной либе** (tough / C-subset). Путь (1) достаточен, т.к. нам НЕ нужны delegated
roles на клиенте.

**[LOAD-BEARING] Минимум, что клиент ОБЯЗАН проверять:**
- **Root:** ship `root.json` out-of-band при инсталляции; verify ≥ *m*-of-*n* threshold root-подписей;
  трек version+expiry; ротацию root принимать только если новый root подписан **и старым, и новым** ключом.
- **Timestamp:** fetch online, verify; reject если version < виденной (rollback) или expired (freeze).
- **Snapshot:** verify threshold; reject version < принятой; даёт version+hash targets-метаданных.
- **Targets:** verify threshold; при загрузке считать hash+length против записи targets; reject mismatch.
  Custom-поля (jurisdiction, effective dates) живут здесь.
- **Replay/cache-правило:** кэшировать только **полностью верифицированные текущие** метаданные; никогда
  не считать отклонённые/expired авторитетными (урок CVE-2025-2888). Строгая монотонность версий +
  проверка expiry **даже офлайн**.

**Key management.** Root offline (HSM, air-gap, разделение обязанностей); m-of-n threshold per-role
(root высокий m=2–3 of n≥4; targets — «два senior-подписанта на пакет», напр. 2-of-5; timestamp
одиночный/частая ротация). Ротация: timestamp/snapshot часто, root редко-через-церемонию (подпись
новым root старым+новым ключом до миграции клиентов). Компрометация targets-ключа → revocation
оставшимися targets-ключами, root-доверие цело; компрометация root → церемония с backup root-ключами;
потеря всех root → out-of-band редистрибуция нового root. RSA 2048→3072 для high-security.

**TUF на DATA (не софт).** TUF **artifact-agnostic**: targets = generic blob (имя+hash+size+custom JSON).
Прецедент — Sigstore раздаёт `trusted_root.json` (JSON). Snapshot version-bump предотвращает применение
прошлогодних правил (rollback); timestamp-expiry заставляет офлайн-клиента переподключиться, а не считать
по устаревшему закону. TUF-метаданные (версии/ключи/hash/expiry) = **криптографически проверяемый
audit-trail** (какая версия пакета действовала в момент времени).

**Adversarial / чего источник НЕ даёт:** Dart-native отсутствие = главный вывод (подтверждён многократно);
actual signature-verification code не приведён (псевдокод-заглушки); версий go-tuf/tough/RSTUF-релизов, кроме
tough 0.20.0, нет; RSTUF beta; OCI+Notary v2 — концепт/roadmap.

---

## 2. Schema-constrained LLM-экстракция из legal/tax (2025–2026)

**Constrained decoding — синтаксис «в основном решён на уровне инфраструктуры.»** **JSONSchemaBench**
(10 000 схем) сравнивает **Guidance / Outlines / LlamaCPP / XGrammar** + OpenAI/Gemini. Grammar-constrained
(transformers-CFG, GBNF, XGrammar) держит order-sensitive/recursive. **Anthropic structured outputs**
(`strict:true` — гарантия валидной tool-схемы) и **OpenAI strict mode** (enforced, не best-effort) —
зрелы 2026. Ключевая оговорка: **синтаксическая валидность ≠ семантическая корректность** — constrained
decoding это предусловие, не достаточность.

**[LOAD-BEARING] F1 legal-IE — за 0.7 только на узких задачах.** COLIEE 2025: rationale-extraction
**F1 0.712**; statute-entailment top **acc 0.9041**; case-retrieval top **F1 всего 0.3604**. Legal NER/RE
(InLegalNER/LEVEN) — **F1 ~0.7–0.8**. Fiscal-doc extraction (Karnataka budgets) — numeric **84%**,
structural **73–96%**. Tax-code-to-software (Synedrion): baseline zero-shot/CoT **9–15%**, multi-agent до
**45% worst-case**. **Вердикт источника:** вне узких задач средний **F1 ~0.6–0.7**; **0.7–0.8 «plausible»
для ставок/порогов в явно изменённых нормах**, сложные multi-step/temporal — открыты. **Tax-statute-
специфичного бенчмарка НЕ существует** — цифры экстраполированы (нужен собственный замер → SP-22).

**Eval-методология.** Gold-set: multi-annotator эксперты + adjudication + inter-annotator agreement
(LegalBench-RAG — 6 858 экспертных пар). Per-field P/R/F1 (числа легче условий применимости);
rule-level accuracy (правило верно только если ВСЕ критичные поля совпали); risk-weighted (ошибка
effective-date весит тяжелее). Human-LLM agreement — rubric-guided (LP-Eval). Drift: периодический
sampling, versioned model/prompt logs, correction logging. High-risk → independent multi-model + agreement
flagging, primary+verifier re-read, chain-of-verification + алгоритмические чеки (сумма ставок, дата ≥ дата
принятия).

**[LOAD-BEARING] Failure modes.** Галлюцинации (Journal of Legal Analysis): **58% (GPT-4) … 88% (Llama 2)**
на верифицируемых вопросах; ≥49% даже reference-free. Типы: factual (выдуманные ставки/пороги), citation
(неверная статья), span-boundary (одна ступень вместо всей шкалы, transitional↔permanent). Митигация:
**retrieval-centric + structural diff** (в LLM только изменённые фрагменты → citation cross-check: цитируемая
статья обязана совпасть с retrieved-снапшотом) + иерархические поля (section/subsection/clause) + явные
temporal-поля + scenario/metamorphic-тесты.

**Adversarial:** LawLLM без конкретного F1; Synedrion-детали не раскрыты; CoT/chain-of-verification
«mixed and domain-dependent»; tax-специфичные цифры — экстраполяция, не измерение.

---

## 3. Human-in-the-loop review-UI (2025–2026)

**[LOAD-BEARING] Дизайн-паттерн = side-by-side.** Исходный документ в одной панели, извлечённые
структурные поля в другой, синхронно (выбор поля подсвечивает сегмент-источник по координатам/bbox —
LandingAI Agentic Document Extraction). Экземпляры: Affinda Validation UI, UiPath Validation Station /
Action Center, Algodocs, Rossum, Sensible Human Review, AWS A2I, Google Document AI Workbench. Статус поля
иконографией (Affinda: green lightning=auto, checkmark=manual, orange dot=unvalidated, red flag=failed).
Словарь действий — **accept / correct(edit) / reject** на уровне поля И записи, с notes/reason-code.
**Inline before/after diff** (extracted vs corrected vs предыдущий human-approved); плотные diff'ы
перегружают — акцент на локальные изменения (числа/даты). **Keyboard-first triage** (Prodigy, Label
Studio: accept/reject/ignore горячими). **Single vs batch:** batch-table для стандартных форм, single-item
deep-review для сложных/high-impact.

**[LOAD-BEARING] Confidence-threshold routing.** Пороги = governance-решение по business-cost, не только ROC.
Пример очередей (MyMobileLyfe): Queue A auto-approve (low-consequence + conf >95%); Queue B quick-review
(70–95%); Queue C human-decision (<70% или policy). Routing = confidence × business-impact. **Sampling
audit:** random **1–5%** auto-approved + **stratified** (oversample edge/high-value). Escalation: пауза
автоматизации при rejection-rate >5% за 48ч.

**Feedback-loop.** Правки = training-сигнал, не терминальный фикс. Closed-loop (Bansal 2026): unified event
store + uncertainty/disagreement sampling + prompt-evolution с regression-protection [один источник,
неподтверждён]. Gold-set якорит P/R/F1 и **human–model agreement** во времени (per field-type: ставки vs
пороги vs даты); мониторить override-rate, accuracy-after-review.

**Productivity/QC.** Inter-annotator agreement (Cohen/Fleiss Kappa, ICC) — headline-сигнал; гейт **Kappa
>0.8 для критичных полей**. **Double-review** независимыми ревьюерами на high-risk + adjudicator.
Quality-gate привязан к метрикам (напр. «rate-extraction accuracy >97% до deploy»). Метрики: annotations/hour,
time-per-doc, error-rate; следить за speed–accuracy correlation.

**Adversarial:** отчёт — синтез вендор/practitioner-материала, не контролируемое исследование; сравнительных
бенчмарков самих UI нет; количественные цифры Bansal — один источник 2026; конкретные tax-пороги (0.95 для
НДС) — иллюстрация автора, не измерение; open-source review-UI-фреймворка для базы не названо.

---

## Провенанс
3 запроса Perplexity Sonar Deep Research LIVE 2026-07-08 (TUF-for-data-2026 / schema-constrained-legal-
extraction-2026 / HITL-review-UI-2026), дистилляция + adversarial-пасс. Дополняет R5 (V1-верифицирован
2026-07-07). Держатели неверифицированного — 00 §12.3 (UV-6: real F1 tax-экстракции — SP-22).
