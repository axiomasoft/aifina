---
type: research
plan: ERP-IMPL
layer: 2
created: 2026-07-28
author: opus/high (task:plan-design ERP-IMPL P1.1)
sources:
  - /home/vostrikov/projects/packages/swissknifeman/packages/task/lib/task/plan_lint.py
  - /home/vostrikov/projects/packages/swissknifeman/packages/task/lib/task/task_contract.py
  - /home/vostrikov/projects/packages/swissknifeman/packages/task/commands/plan-close.md
  - /home/vostrikov/projects/packages/swissknifeman/plans/2026.07.24-AGENT-RELIABILITY/root/contracts/plan-portability-v1.md
tags: [aifina, research-archive]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/archive/ERP-IMPL/research/32-P1-writesite-conflict.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Archive/ERP-IMPL/research/32-P1-writesite-conflict.md"
archive_git_blob: 7da14d1438e1ac3791684c7fd512d04019e103d0
---

# 32 — Разбор write-site-конфликта P1.1: диагноз, замер, выбор пути

Слой 2 (авторский синтез). Основание — эскалация P1.1 от 2026-07-28 (`handoff.md` предыдущей
редакции, blockquote `> 🔴 ESCALATION P1.1`). Все утверждения ниже — repo-grounded: прогоны
выполнены на рабочем дереве 2026-07-28, команды воспроизводимы.

## 1. Что именно сломалось (механика, не пересказ)

`task_contract.pre_final` (`task_contract.py:772-789`) возвращает `ACCEPTANCE_NOT_PUBLIC`, если
**ни один** пункт `done.public_acceptance` не имеет `scope == "public"`. Скоуп пункта считается
при сборке контракта (`task_contract.py:424`):

```python
path_tokens = plan_lint.PORTABILITY_PATH_RE.findall(clause)
scope = "internal" if any(is_external_path(tok) for tok in path_tokens) else "public"
```

`is_external_path` (`task_contract.py:657-660`) — строковый тест по префиксам
`("/", "~", "../", "tmp/")` и подстрокам `("/../", "/tmp/", "://")`.

Единственный пункт Validation P1.1 нёс токен `~/projects/packages/erp-sdk` → `internal` →
пунктов со `scope=public` нет → `pre_final: block:ACCEPTANCE_NOT_PUBLIC`.

Проверено предикатом напрямую (`RAG:— (repo-grounded: task_contract.py:424,657)`):

| Формулировка пункта Validation | Токены | scope |
|:--|:--|:--|
| `` `cd ~/projects/packages/erp-sdk && git status` — нет незакоммиченного диффа `` | `['~/projects/packages/erp-sdk']` | `internal` |
| `` `git status` в корне репо — нет незакоммиченного диффа `` | `[]` | `public` |

## 2. Конфликт двух канонических носителей — подтверждён

- `commands/plan-close.md:103` (таблица код→действие): `allow` / `block:ACCEPTANCE_NOT_PUBLIC` →
  «реальный — заводит material-триггер … `🟠 Done with deviations` с Known Deviations, НЕ тихий
  `🟢`». **Закрытие РАЗРЕШЕНО.**
- `lib/task/plan_lint.py:402-435` (`_lint_write_site_codes_44`, D91/D76): item со статусом
  `🟢`/`🟠` и `Updated` ≥ `WRITE_SITE_CODES_CANON_DATE = 2026-07-27` обязан нести оба кода
  `allow`; иначе `diag.error`. **Закрытие ЗАПРЕЩЕНО.**

Расхождение живёт и **внутри** `plan-close.md`: абзацем выше таблицы стоит «Гейт бинарен.
Зелёное — РОВНО `pre_mutation == "allow"` И `pre_final == "allow"` … любой `block:*` — красное»,
что строке 103 прямо противоречит. `plan-protocol` §13 повторяет бинарную формулировку.

Гейт `_lint_write_site_codes_44` — **НЕ opt-in**: в отличие от `Consequences`-гейта D-лога и
отчётов `closure/`, он не проверяет Meta-поле `Closure Protocol` (единственные условия —
статус и `Updated`; вызов — `plan_lint.py:1831`). ERP-IMPL поля не несёт, но под правило
попадает.

**Владелец дефекта — swissknifeman `packages/task`, не ERP-IMPL.** ERP-IMPL — потребитель
канона; править чужой SSOT из плана-потребителя запрещено (`plan-protocol` §12 «Skills — same
principle», §11 cross-plan gate). Отсюда — эскалация наружу (OQ-8), а не локальная правка.

## 3. Замер масштаба — заявленный в эскалации ≠ фактический

Эскалация утверждала: «так классифицируется ЛЮБОЙ item волны, чья Validation трогает
`erp-sdk` (P1.1–P4.1 включительно)». Проверено прогоном по **всем 62 items** плана
(`task_contract.build` + `evaluate`, `actual_route` подставлен выше предписанного, чтобы
изолировать `pre_final` от `ROUTE_UNDERSHOOT`):

| Результат | items |
|:--|:--|
| `allow` / `allow` | 52 |
| `allow` / `block:ACCEPTANCE_NOT_PUBLIC` | **2 — P1.1, P4.1** |
| `TaskContractBuildError` (пустые поля скелета) | 8 — P7.1–P7.8 |

P7.1–P7.8 — легальный скелет фазы (`phases/P7.md:5` несёт скелет-маркер), к конфликту
отношения не имеет. Validation остальных items волны репо-относительна по форме
(`melos run analyze`, `dart pub get` в корне, `ls docs/adr/`) и `~`-токенов не содержит —
`grep` подтверждает: `~/projects/packages/erp-sdk` встречается в `phases/` ровно 15 раз,
из них в строках `**Validation:**` — только у P1.1 и P4.1.

**Вывод:** блокировка точечная (2 items из 62), а не волновая. Это снимает основание под
тяжёлыми вариантами (сужение скоупа D76-гейта, исключение плана из гейта): цена правки канона
несопоставима с фактическим ущербом.

## 4. Почему «просто переписать Validation» — подгонка, а не решение

Снятие `~`-префикса делает пункт `public` механически (§1, таблица). Но пока `Meta Home = brain`,
дом плана — Brain-vault, а проверяемое дерево — **другой репозиторий**. Формулировка
«`git status` в корне репо» из плана, живущего в Brain, не резолвится из его собственного
bundle'а: исполнителю всё равно нужен абсолютный путь, просто он уехал из Validation в прозу.
Это ровно тот класс, который `plan-protocol` §6 называет запрещённым «мягким пунктом
Validation» — гейт зеленеет, а проверяемость не появляется.

`ACCEPTANCE_NOT_PUBLIC` на P1.1 — **истинный сигнал**, а не ложное срабатывание.

## 5. Корневая причина — рассинхрон домов, а не дефект формулировки

`plan-protocol` §12: «Home defaults to the project repo (D31)» и «**at exec start** — the repo
copy becomes SSOT». D28 (2026-07-28) авторизовал exec-старт. D22(а) при этом отложил переезд
SSOT до шага 0 item'а P4.1 (первый код **модулей**, IT-2), выбрав триггером IT-2 вместо
канонического exec-старта.

Следствие: план пишет код в репо `erp-sdk`, а источник истины держит в Brain. Пока это так, ни
одна проверка дерева `erp-sdk` не может быть честно «публичной» — потому что публичность
определена относительно дома плана. **Write-site-конфликт — счёт за отложенный переезд, а не
за формулировку P1.1.**

## 6. Стоимость переезда — замерена, не оценена «на глаз»

| Что | Факт (2026-07-28) |
|:--|:--|
| Принимающий дом `~/projects/packages/erp-sdk/plans/ERP-IMPL/` | **существует**, `diff` с vault-копией `plan.md` — идентичны (`brain sync` работает) |
| Дизайн-канон `~/projects/packages/erp-sdk/plans/erp/` | **существует**, `diff -rq` с vault — расхождений нет |
| `plans/` в `.gitignore` репо | **нет** — просто ни разу не закоммичен (`git ls-files plans/` → 0) |
| `docs/` в репо | отслеживается (37 файлов) — прецедент есть |
| `plansDirectory` в `erp-sdk/.claude/settings.json` | **отсутствует** (`plan-protocol` §15 предписывает `"plans"`) |
| `plans/ACTIVE.md` в репо | **отсутствует** |
| Ссылок `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/` | 203 всего · **169 в `phases/`** |
| Ссылок `05-Projects/03-Packages/AxiomaErpSdk/plans/ERP-IMPL/` | 90 всего · **79 в `phases/`** |
| Ссылок `~/projects/packages/erp-sdk` в `phases/` | 15 (P1 — 6, P4 — 4, остальные — проза Context) |

Переезд как таковой — почти бесплатен (копия уже на месте и в синке). Платная часть — **правка
путей в живых носителях**: ~250 вхождений в `phases/` + единичные в `roadmap.md`/`index.md`.
Правка механическая и детерминированно проверяемая счётчиком `grep`.

## 7. Граница правки: живые носители vs исторические

Переписывать пути **во всех** файлах плана нельзя: `## 5. Decision Log`, `## 6. Update Log`,
audit-блоки, `brief/`, `research/`, `findings/` — исторические записи (append-only по духу
`plan-protocol` §4/§16). Правка путей в них фальсифицирует провенанс «как было на тот момент».

Разделение:

- **Живые носители (переписываются):** поля items в `phases/*.md` (Inputs, Files, Required
  Reads, Implementation Rules, Code Guidance, Validation, Deliverables, Scope\*), `## Phase
  Context`, `roadmap.md`, `index.md`, `handoff.md`.
- **Исторические (НЕ трогаются):** `plan.md` §5/§6 и audit-блоки, `brief/**`, `research/**`,
  `findings/**`.

Читаемость исторических сохраняется механическим правилом отображения (вносится в §2 Execution
Rules): `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/X` ≡ `plans/erp/X` в репо,
`05-Projects/03-Packages/AxiomaErpSdk/plans/ERP-IMPL/X` ≡ `plans/ERP-IMPL/X`. Правило истинно,
потому что обе пары зеркалятся `brain sync` побайтово (замер §6).

Ссылки на **чужой** план-делегат `05-Projects/01-Products/AiFina/plans/2026.07.27-AIFINA` в
репо не зеркалятся вовсе. Они живут только в прозе (D16, §7 Contracts, скелет-Intent P7.1) —
ни в одном `Inputs`/`Required Reads`/`Validation` их нет, на гейты не влияют. Переписывать их
нельзя (файла в репо не будет) — помечаются как vault-пути явной формой `vault:`.

## 8. Что это даёт на гейте

После переезда и правки путей Validation P1.1 и P4.1 становится репо-относительной и
**честно** публичной: `plans/ERP-IMPL/plan.md`, `contracts/`, `packages/` резолвятся из
собственного bundle'а плана. `pre_final` → `allow`, write-site-строка печатается
`allow`/`allow`, гейт `_lint_write_site_codes_44` закрывается штатно — без правки чужого
канона и без «мягких пунктов».

Конфликт §2 при этом **не исчезает** — он просто перестаёт задевать ERP-IMPL. Любой следующий
кросс-репо план флота упрётся в него снова, поэтому он вынесен наружу (OQ-8 + строка
`## 7. Contracts`), а не закрыт молчанием.

## 9. Отвергнутые варианты (с причиной)

| Вариант | Отвергнут потому что |
|:--|:--|
| Сузить скоуп D76-гейта под кросс-репо items | Правка чужого SSOT из плана-потребителя (§12); создаёт постоянную дыру «мой item кросс-репо ⇒ гейт выключен» для всего флота |
| Явное исключение ERP-IMPL из write-site-гейта | Механизма per-plan opt-out у `_lint_write_site_codes_44` не существует; пришлось бы его вводить — та же дыра, но с именем |
| Переписать Validation без переезда | Подгонка под линтер (§4): гейт зеленеет, проверяемость не появляется |
| Закрыть P1.1 на `🟠` с красным линтером | `plan-close.md`:103 это разрешает, но оставляет постоянную ERROR-строку и прецедент «закрываем поверх красного гейта»; конфликт фиксируется, но не решается |
