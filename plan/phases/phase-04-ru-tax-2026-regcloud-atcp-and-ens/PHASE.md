# Phase 04 — Налоги РФ 2026+, `Regulatory Cloud` (`.atcp` v2), ТКС и ЕНС `68.90`

> **Фаза дорожной карты:** `Phase 04` (`M1 Core`, карточки `P4.1 .. P4.8`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (`parallel = 1`, `Immutable CANDIDATE_SHA · git merge --ff-only`)
> **Входной рубеж:** `P3.7` (`Phase 03 GREEN`: 6 примитивов метаданных, Мультикнижный Универсальный Журнал `RSBU + MGMT + MGMT_ELIM`, `SettlementAllocationEngine`, `MonthCloseDAG`, 3-канальный ПБУ 18/02 № 121н, `M1 HR Lite`)
> **Выходной рубеж:** `P4.8` + вердикт `Phase GREEN Auditor` (`effort=xhigh` в изолированной `:ro` песочнице `bwrap`) — открывает `P5.4` (эквайринг НДС 22%), `P5.6` (прогноз ДДС с резервом ЕНС) и `P6.1` (УПД `5.03` со строкой `5б` и УКД `5.02`)
> **Нормативные источники:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`02-ru-taxes-2026-fsbu-and-regcloud-atcp.md`](../../domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md) · [`04-tax-fsbu-regcloud-and-ens.md`](../../decisions/04-tax-fsbu-regcloud-and-ens.md) (`ADR-025..ADR-032`) · [`03-tax-fsbu-ens-bank-and-edo-tables.md`](../../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md) · [`02-vat-22pct-usn-kudir-declarations-and-ens-flows.md`](../../specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md) · [`03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](../../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) · [`02-statutory-golden-vectors-and-xsd-ks-harness.md`](../../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md)

---

## 1. Цель фазы и незыблемые архитектурные инварианты

Цель **Phase 04** — реализовать закон `Rules-as-Data` (`Regulatory Cloud` `.atcp` v2 взамен монолитных обновлений кода 1С), полное налоговое ядро РФ `2026–2029` гг. (`modules/tax-statutory-ru`), подписанный базовый пакет `ru-baseline-2026.atcp` с неизменяемым провенансным корпусом из **`324` эталонных векторов** (`tools/statutory_harness/vectors/`), Clean-Room конвейер `Law Watch Agent` (`apps/regcloud-publisher`), мультиоператорную сдачу отчётности ТКС (`TaxSubmissionPort`) и двухсубсчётный контур Единого налогового счёта (`68.90` + `68.90.R`) с 4-проходной автосверкой по Справкам ФНС `КНД 1160082` и `КНД 1120502`.

### Железные инварианты фазы (`D6-2` и `D6-5 Hard Stop` при любом нарушении)

1. **`AxiomaNoTaxLiterals` и пиннинг `D58` (`0` ставок в коде):** в коде Dart и Rust физически запрещены числовые и строковые налоговые константы (`22%`, `22/122`, `20 млн ₽`, `272.5 млн ₽`, `490.5 млн ₽`, `25%`, `27 093 ₽`, `2 979 000 ₽`, 20-значные КБК, КВО `01..61`, `'2029-12-31'`). 100% ставок, шкал, календарей, XSD и КС загружаются из `.atcp` v2 и пиннингуются ссылкой `rule_version_id` в `tax_calculation_id` каждой проводки.
2. **Инвариант `P9` (`Zero Executable Code in .atcp`) и `INV-REGC-9` (Этика суверенитета):** потоковый `BoundedZipReader` отвергает любой исполняемый байткод/скрипт/WASM/внешний `xs:import`/XXE; вычислитель `KsRuleAst` (`AxfExpr` + 5 конечных операторов, глубина `<= 24`) гарантированно завершается за `O(N)`. При установке пакета встроенные `golden_tests` прогоняются внутри `SAVEPOINT sp_atcp_golden` (`F05`). Истечение подписки Плоскости B никогда не отключает уже установленные пакеты (`exported_stale_pack`).
3. **Исключительное право записи в корпус `324` векторов (`D6-2 Lock`):** **ТОЛЬКО карточка `P4.5`** имеет право создавать и запечатывать `tools/statutory_harness/vectors/**` и `tools/statutory_harness/vectors.lock.json`. Во всех остальных карточках фазы (`P4.1..P4.4`, `P4.6..P4.8`) запись в `tools/statutory_harness/vectors/**` категорически запрещена (`EXIT 42 ERR_STATUTORY_CORPUS_TAMPERED`).
4. **НДС 22% (425-ФЗ) и строка `5б` ПП РФ № 26:** безукоризненное формирование строки `5б` УПД `5.03` (`СопрДокФХЖ` `АСЧФ`), граф `7а`, `11а`, `14а`, `17а` Книг № 1137, всех 4 переходных сценариев `2025 (20%) <-> 2026 (22%)`, запрета частичного дробления вычета ОС/НМА (`19.01/19.02`), правила 5% ст. 170 НК РФ в `ppm` (`50_000 ppm`) и обязанностей налогового агента ст. 161 / 174.2 НК РФ.
5. **Инвариант `USN-MON-04` (Коммутативная решётка КУДиР УСН 15% и асимметрия 228-ФЗ vs ПСН):** порог освобождения от НДС ст. 145 НК на УСН заморожен 228-ФЗ на `20 млн ₽` (`2026–2029`), тогда как кросс-лимит ПСН по п. 6 ст. 346.45 НК РФ снижается `20М -> 15М -> 10М`! Партионная решётка КУДиР УСН 15% коммутативна в `BigInt` (`P_k * Q_rec <= G_tot * S_k`), не требует перепроведений при вводе задним числом и выводит стоимость товара (`пп. 23`) и невозмещаемый входной НДС (`пп. 8`) двумя раздельными строками Графы 5.
6. **Лицензионный периметр ПП РФ № 313 и `INV-ASSIST-1`:** в `Cloud SaaS` сервер формирует открытый XML (`windows-1251`, валидированный офлайн в `crates/aifina-rs/crates/aifina-xml-xsd`) и дайджест ГОСТ Р 34.11-2012, никогда не касаясь закрытых ключей клиентов; способность `tax.return.submit` помечена `ai_forbidden = true`; требования ФНС `КНД 1165050` ставятся на сторожевые таймеры `6 + 5` рабочих дней.
7. **Двухсубсчётная сходимость ЕНС (`68.90` + `68.90.R`):** перенос налогов на `68.90` идёт строго на дату срока уплаты НК РФ (НДС — по `1/3`, травматизм СФР `69.11` изолирован от `68.90`), резервы предстоящих платежей обособлены на `68.90.R`, а 4-проходная автосверка `EnsReconciliationEngine` формирует проекты исправлений без автомутации Главной книги.

---

## 2. Ациклический граф зависимостей карточек Phase 04

```mermaid
flowchart LR
    P3_7["P3.7 (Phase 03 Exit: MonthCloseDAG & PBU 18/02)"]
    P4_1["P4.1: Загрузчик .atcp v2 (P9), KsRuleAst и SAVEPOINT dry-run"]
    P4_2["P4.2: НДС 22% (425-ФЗ), строка 5б ПП № 26, переход 25/26 и 5% ppm"]
    P4_3["P4.3: УСН 20М (228-ФЗ), 5%/7% и коммутативная решётка КУДиР USN-MON-04"]
    P4_4["P4.4: ОСНО 25% (8%+17%, убытки <=50%), АУСН 8%/20%, ПСН и Турналог"]
    P4_5["P4.5: Сборка ru-baseline-2026.atcp и корпуса 324 эталонных векторов"]
    P4_6["P4.6: Law Watch Agent (6 госканалов) + Adversarial Verifier + 500-Polygon"]
    P4_7["P4.7: TaxSubmissionPort (Astral/Kontur/PDF417), XSD 5.12 и таймеры 6+5 р.д."]
    P4_8["P4.8: ЕНС (68.90 + 68.90.R), уведомления 1110355 и 4-проходная сверка 1160082"]
    AUD["Phase 04 GREEN Auditor (xhigh :ro)"]

    P3_7 --> P4_1
    P4_1 --> P4_2
    P4_1 --> P4_3
    P4_2 --> P4_4
    P4_3 --> P4_4
    P4_4 --> P4_5
    P4_5 --> P4_6
    P4_5 --> P4_7
    P4_6 --> P4_8
    P4_7 --> P4_8
    P4_8 --> AUD
```

> [!IMPORTANT]
> Исполнение всех 8 карточек `P4.1 .. P4.8` в `/home/vostrikov/projects/aifina` идёт строго в режиме **`parallel = 1`**. После `git merge --ff-only` карточки `P4.5` файл `tools/statutory_harness/vectors.lock.json` становится неизменяемым криптографическим замком для `P4.6`, `P4.7`, `P4.8` и всех последующих фаз `Phase 05..12`.

---

## 3. Сводная матрица карточек Phase 04 (`ADR-075`)

В P4.1 передайте схему и минимальный подписанный пакет в loader. Для расчётных карточек входом служат датированные версии правил и эталонные суммы. В P4.5 Hydrogen комплектует корпус из 324 векторов по 12 семействам, фиксирует происхождение каждого ожидаемого результата и показывает отрицательный контроль. P4.6 получает квалифицированный digest.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P4.1` | [`P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md`](./P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.7` | `parallel = 1` | `M1` |
| `P4.2` | [`P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md`](./P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P4.1` | `parallel = 1` | `M1` |
| `P4.3` | [`P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md`](./P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P4.1` | `parallel = 1` | `M1` |
| `P4.4` | [`P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md`](./P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P4.2, P4.3` | `parallel = 1` | `M1` |
| `P4.5` | [`P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md`](./P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.4` | `parallel = 1` | `M1` |
| `P4.6` | [`P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md`](./P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P4.5` | `parallel = 1` | `M1` |
| `P4.7` | [`P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md`](./P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.5` | `parallel = 1` | `M1` |
| `P4.8` | [`P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md`](./P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.6, P4.7` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (после слияния `P4.8`)

После `git merge --ff-only` карточки `P4.8` Супервизор запускает свежего не-авторского **`Phase GREEN Auditor` (`effort=xhigh`)** в ядерной `:ro` песочнице `bwrap`. Фаза `Phase 04` признаётся **`GREEN`** при одновременном выполнении всех 8 критериев:

1. **Квитанции кросс-провайдерного ревью (`ADR-075`):** все 8 задач `P4.1..P4.8` имеют подтверждённые квитанции от кросс-провайдерных ревьюеров (`executor != reviewer`), `round3 == 0`.
2. **Негативный `Canary Gate (17/17)` и чистота `AxiomaNoTaxLiterals`:** срабатывают все 17 фикстур `axioma_lints`, а в `modules/tax-statutory-ru/lib/` и `apps/regcloud-publisher/lib/` `0` захардкоженных налоговых ставок, лимитов, КБК и переходных дат.
3. **Замок провенансного корпуса `324` векторов (`D6-2`):** `verify_corpus_lock.dart` подтверждает Merkle-корень и пофайловые SHA-256 всех `324` векторов в `12` семействах `tools/statutory_harness/vectors/` и заполненность `legal_provenance` в каждом файле; коммиты `P4.6..P4.8` имеют `0` диффов в `tools/statutory_harness/vectors/**`.
4. **Офлайн-валидация XSD и КС (`crates/aifina-rs/crates/aifina-xml-xsd` + `KsRuleAst`):** генератор деклараций проходит `100%` офлайн-проверок XSD (`windows-1251`, `0` внешних сетевых импортов) и `KsRuleAst` по форматам НДС `1151001` v5.12 (вкл. `NO_NDS.81`/`91`), УСН `1152017` v5.08/5.09, Прибыль `1151006` v5.13/5.14, Турналог `1153008` и Уведомление ЕНП `1110355` v5.03.
5. **Сквозные потоки `E2E-07 .. E2E-12` на двух СУБД (`T01..T14`, `skipped == 0`):** все потоки НДС 22% со строкой `5б`, решётки КУДиР УСН 15% (`3! = 6` и `24` перестановки), ОСНО/АУСН/ПСН, сдачи ТКС и 4-проходной сверки ЕНС проходят идентично на `SQLite 3 STRICT WAL` и `PostgreSQL 19.0`.
6. **Парный `FORCE RLS` (`14/14`) и хаос-откат `F05`:** `rls_mutation_suite.dart` убивает все 14 мутантов на всех таблицах `tax_*`, `ens_*`, `regcloud_*`; инжекция сбоя в `RegulatoryClient.apply()` откатывает `SAVEPOINT sp_atcp_golden` без повреждения действующих правил.
7. **Мутационная стойкость налоговой математики (`>= 90.0%`):** `mutation_runner.dart` на `modules/tax-statutory-ru` подтверждает `Mutation Kill Score >= 90.0%` и линейное покрытие `H10 >= 90.0%`.
8. **Свежесть индекса `tools/ctx/`:** `dart run tools/ctx/bin/ctx.dart verify-freshness` завершается с `EXIT 0`.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
set -euo pipefail
test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"
dart run tools/gates/canary_lint_gate.dart --expect=17
dart run tools/ctx/bin/ctx.dart verify-freshness
dart run tools/gates/verify_corpus_lock.dart --manifest=tools/statutory_harness/vectors.lock.json --expect-total=324
dart run tools/statutory_harness/bin/run_statutory_gate.dart --up-to-phase=P04 --dbs=sqlite,pg
dart run tools/gates/run_tests_zero_skip.dart --packages=modules/tax-statutory-ru,apps/regcloud-publisher --tags=sqlite,pg,property
dart run tools/gates/mutation_runner.dart --package=modules/tax-statutory-ru --min-kill-score=90.0
dart run tools/gates/rls_mutation_suite.dart --expect-killed=14
```
