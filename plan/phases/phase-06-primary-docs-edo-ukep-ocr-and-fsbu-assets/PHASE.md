# Phase 06 — Первичка, ЮЗЭДО (УПД `5.03`), ГОСТ УКЭП, OCR, Архив 402-ФЗ и ФСБУ Активы

> **Фаза программы AiFina 2.0:** `Phase 06` (`8` механических карточек `P6.1 .. P6.8`, профиль `--profile=m1-core` и `--profile=full`)
> **Целевой репозиторий:** `/home/vostrikov/projects/aifina` (`parallel = 1`, последовательные кандидат-ветки с `git merge --ff-only`)
> **Нормативные источники истины:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`domains/04-primary-docs-edo-ukep-mchd-and-archive.md`](../../domains/04-primary-docs-edo-ukep-mchd-and-archive.md) · [`domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md`](../../domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md) (§4 ФСБУ) · [`decisions/05-edo-ukep-archive-and-bank-treasury.md`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md) (`ADR-033..ADR-037`) · [`decisions/04-tax-fsbu-regcloud-and-ens.md`](../../decisions/04-tax-fsbu-regcloud-and-ens.md) (`ADR-028`, `ADR-029`) · [`specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md`](../../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md) (§2, §4) · [`specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md`](../../specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md) (`E2E-07`, `E2E-10`) · [`specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md`](../../specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md) (`E2E-15`, `E2E-16`) · [`specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](../../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) · [`specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](../../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)

---

## 1. Цель фазы и архитектурные инварианты

`Phase 06` замыкает юридически значимый контур первичного документооборота РФ 2026+, мультиоператорного ЮЗЭДО, двухступенчатой криптографии ГОСТ УКЭП и МЧД `003`, защищённого от XPIA AI-OCR инбокса, архива 402-ФЗ и полного учёта внеоборотных активов, аренды и бухгалтерской отчётности ФСБУ (`modules/sales-purchases-edo`, `modules/fixed-assets-lease`, `modules/tax-statutory-ru` + системные крейты `crates/aifina-rs/{aifina-render,aifina-xml-xsd,aifina-crypto-gost}`).

### Незыблемые инварианты `Phase 06`
1. **`INV-DOC-01 .. INV-DOC-04` — Точность `N(26.11)`, строка `5б`, стык кварталов и печать `Typst 0.15.1` (`P6.1`):** количества и цены в `doc_primary_line` хранятся строго в целочисленном масштабе `10^11` (`NUMERIC(28,0)` / `BigInt`), суммы — в `BIGINT` копеек (`net + vat == gross`). Отгрузочный УПД `5.03` со статусом `1` при зачёте аванса выгружает строку `5б` (`СопрДокФХЖ/РеквДокТип[@РеквНаимДок="АСЧФ"]` по ПП РФ № 26) в `windows-1251` и синхронно заполняет графу `11а` Книги продаж. На стыке кварталов покупателю физически заблокирован перенос вычета НДС в квартал `Q`, если фактическая дата приёмки `economic_date` (`ДатаПрин`) лежит в `Q + 1`. Компилятор `aifina-render` (`Typst 0.15.1` в RAM, `< 30 мс p99`) генерирует `PDF/A-2u` и гибридный `PDF/A-3u` со вложенным XML, а `RenderSignaturePolicyGuard` блокирует факсимиле на всей налоговой и первичной документации.
2. **`INV-EDO-02` — Безпотерьные курсоры Диадок `v8` / СБИС `4-tuple`, роуминг и отсечка УС `2027-01-11` (`P6.2`):** в Диадоке `HTTP 410 Gone` переводит конверт в `QUARANTINED_BY_OPERATOR` без остановки ленты; в СБИС 4-компонентный курсор скачивает артефакты в `Vaulter` CAS **до** коммита сдвига курсора (защита от 30-дневного протухания ссылок); при `is_roaming = true` соблюдается закон `1 УПД/УКД = 1 конверт`; параметр `DualReceiptUntilCutoff = '2027-01-11'` управляет переходом с пары `ИоП/УоУ + УС` на чистые безподписные XML Универсальные сообщения (`1999..4003`).
3. **`INV-EDO-01` — Split ГОСТ УКЭП (`CAdES-BES -> CAdES-X Long Type 1`) и 7-шаговая МЧД `003` с `TTL = 0` (`P6.3`):** закрытый ключ никогда не покидает токен/смартфон клиента (`ai_forbidden = true` + `HumanActorProof`), серверный Rust `aifina-crypto-gost` монтирует штамп RFC 3161 TSP и ответы OCSP/CRL без тихой деградации до `CAdES-T`, а `MchdValidatorService` проверяет `EMCHD_1` в ЦПРР ФНС строго по 3-кортежу `(mchd_guid, issuer_inn, representative_inn)` с **`TTL = 0` на статус `ACTIVE`** (`cache_reusable_forever` допустим только для `REVOKED`).
4. **`INV-ASSIST-3` — Эшелонированная XPIA-защита AI-OCR, блок `LEGACY_VAT_20_IN_2026`, анти-BEC и дедуп `Скан <-> ЭДО` (`P6.4`):** `FrozenPlanBounds(write_scope = {doc_draft_entry:create}, tools = [])` фиксируется до чтения первого байта файла; препроцессор `KnowKit` удаляет скрытые PDF-спаны и синие печати в HSV (`H ∈ [195°, 265°]`); пост-валидаторы проверяют вертикаль `BigInt 10^11` (`0` коп.), блокируют старую ставку `20%` в документах 2026+ г., выставляют карантин `BEC_BANK_ACCOUNT_MISMATCH` на незнакомые р/с и склеивают скан со склада с оригиналом ЭДО по `deal_fingerprint_sha256` без двойных проводок.
5. **`INV-ARC-01` — WORM Архив 402-ФЗ (`HTTP 423 Locked`), перештамповка `CAdES-A` и ответ ст. 93 НК РФ (`P6.5`):** горизонты `5 / 6 / 15 / 50 / 75 лет` защищены от удаления кодом `423 Locked` и совместимы с `PII Vault` (152-ФЗ Crypto-Shredding без мутации `fin_journal_entry`), за 90 суток до истечения сертификата TSP контейнер автоматически перештамповывается в `CAdES-A` (`ATSHashIndexV3`), а `TaxDemandResponder` собирает опись `ON_DOCNPNO 5.03` в ТКС-контейнер `КНД 1184076` с нарезкой 8-bit grayscale сканов на тома `<= 60 МБ` и отсечкой п. 5 ст. 93 НК РФ.
6. **Полный контур ФСБУ 6/26/14, ФСБУ 25/2018 и ФСБУ 4/2023 строго без `float` (`P6.6 .. P6.8`, `ADR-028`):** темпоральные ревизии `fa_asset_revision` (`supersede()`, запрет дробления вычета НДС `19.01/19.02`), дисконтирование аренды `01.03` и `76.07.1 / 76.07.5 / 76.07.9` в `Decimal` (`decimal ^3.2.4`, `0` копеек остатка на шаге `N`, модификация п. 21 без перепроведения закрытых месяцев) и генератор БФО `КНД 0710099` (XSD `5.11` ред. № 159н) с балансировщиком тысяч рублей `LARGEST_REMAINDER_WITH_PLUG` (`1600 == 1700`, `1250 == 4500 ОДДС`, `1300 == 3300 ОИК`).

---

## 2. Граф зависимостей карточек `Phase 06` (DAG)

```mermaid
flowchart LR
    P48["P4.8 ЕНС 68.90 и сверка 1160082 (Phase 04)"]
    P56["P5.6 Квантильный прогноз ДДС 30/90 дн. (Phase 05)"]

    P61["P6.1 Первичка N(26.11), УПД 5.03 стр. 5б, УКД 5.02, ЭТрН и Typst PDF/A"]
    P62["P6.2 EdoProviderPort: Диадок v8, СБИС 4-tuple, роуминг и отсечка УС 2027-01-11"]
    P63["P6.3 Split ГОСТ УКЭП CAdES-X Long Type 1 и 7-шаговый валидатор МЧД 003"]
    P64["P6.4 XPIA-safe AI-OCR: FrozenPlanBounds, Docling HSV и антифрод BEC"]
    P65["P6.5 Архив 402-ФЗ в Vaulter (HTTP 423), CAdES-A и ст. 93 НК ON_DOCNPNO 5.03"]
    P66["P6.6 ФСБУ 6/14/26: темпоральные ревизии ОС/НМА и амортизация без перепроведения"]
    P67["P6.7 ФСБУ 25/2018: дисконтирование ППА 01.03 и ОА 76.07 строго в Decimal"]
    P68["P6.8 ФСБУ 4/2023 (ред. 159н): БФО КНД 0710099 XSD 5.11 и балансировщик тыс. руб."]
    AUD["Phase 06 GREEN Auditor (Свежий :ro контекст Astra, effort=xhigh)"]

    P48 --> P61
    P56 --> P61
    P61 --> P62
    P62 --> P63
    P61 --> P64
    P63 --> P65
    P64 --> P65
    P61 --> P66
    P66 --> P67
    P65 --> P68
    P67 --> P68
    P68 --> AUD
```

---

## 3. Сводная матрица карточек `Phase 06` (`ADR-075`)

В P6.1 Hydrogen переносит утверждённые поля УПД в валидируемый документ и печатную форму. Передайте тот же документ в ЭДО, подпись и архив с его контрольной суммой. В P6.3 и P6.5 проверьте просроченную доверенность и удержание архива негативными тестами карточек. На выходе БФО сверьте округлённые итоги с исходными регистрами.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P6.1` | [`P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md`](./P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P4.8, P5.6` | `parallel = 1` | `M1` |
| `P6.2` | [`P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md`](./P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.3` | [`P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md`](./P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-xhigh` | `codex/gpt-6.2-astra (high)` | `P6.2` | `parallel = 1` | `M1` |
| `P6.4` | [`P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md`](./P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.5` | [`P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md`](./P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P6.3, P6.4` | `parallel = 1` | `M1` |
| `P6.6` | [`P6.6-fsbu-6-14-26-temporal-asset-revisions-and-depreciation.md`](./P6.6-fsbu-6-14-26-temporal-asset-revisions-and-depreciation.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.7` | [`P6.7-fsbu-25-lease-discounting-rou-liability-zero-float.md`](./P6.7-fsbu-25-lease-discounting-rou-liability-zero-float.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P6.6` | `parallel = 1` | `M1` |
| `P6.8` | [`P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md`](./P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P6.5, P6.7` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки фазы (`Phase 06 GREEN Auditor`, `effort=xhigh`)

Строго после `git merge --ff-only` закрывающей карточки `P6.8` Супервизор запускает независимого **`Phase GREEN Auditor`** в свежем `:ro` контексте `bwrap --unshare-all --ro-bind` не-автора (`Astra`) с повышенным уровнем верификации **`effort=xhigh`** (обязателен для фаз `02, 03, 04, 06, 08, 12` по `ADR-075`). Вердикт **`GREEN`** выставляется при одновременном выполнении всех 6 условий:

1. **Кросс-провайдерные квитанции `P6.1 .. P6.8`:** для всех 8 карточек в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` зафиксированы валидные квитанции `APPROVED` (`executor_provider != reviewer_provider`, `round3 == 0`).
2. **Неизменность `vectors.lock.json` и `xsd_mirror/` (`D6-2`):** ни один байт в `tools/statutory_harness/vectors/**` (включая семейства `01_vat_2026_transition` и `05_fsbu25_lease_fsbu6_28_4`) и `tools/statutory_harness/xsd_mirror/` не был модифицирован исполнителями.
3. **Негативная канарейка 17/17 и статическая чистота (`D6-3`):** `canary_lint_gate.dart --expect=17` зелёный за `< 10 с` (включая `AxiomaNoDoubleMoney`, `AxiomaNoTemporalUpdate`, `AxiomaAiForbiddenGuard`, `AxiomaTaintedInputIsolation`, `AxiomaPairedRlsRequired`, `AxiomaPiiZeroLedger`), `dart analyze` и `cargo clippy -- -D warnings` чистые во всех крейтах `aifina-render`, `aifina-xml-xsd`, `aifina-crypto-gost`.
4. **Офлайн XSD ФНС и Golden-векторы НДС / ФСБУ (`D6-5`):** 100% валидация сгенерированных XML в кодировке `windows-1251` (`ON_NSCHFDOPPR 5.03` со строкой `5б`, `ON_NKORSCHFDOPPR 5.02`, `ON_CHETOP 5.01`, `EMCHD_1 003`, `ON_DOCNPNO 5.03`, БФО `0710099` XSD `5.11`) крейтом `aifina-xml-xsd`, `0` копеек расхождения на всех 30 эталонных векторах семейства `05_fsbu25_lease_fsbu6_28_4` и сценариях `E2E-10`, `E2E-15`, `E2E-16`.
5. **Криптографическая, XPIA и WORM верификация:** контейнеры `CAdES-X Long Type 1` и `CAdES-A` содержат полные атрибуты `.21–.25` и `ATSHashIndexV3` без деградации до `CAdES-T`, ЦПРР МЧД `003` никогда не кэширует `ACTIVE`, хаос-сценарий `F15` (скрытый PDF Prompt Injection + Zip-bomb `.xlsx`) нейтрализован, а `Vaulter` возвращает `HTTP 423 Locked` на защищённые 402-ФЗ узлы.
6. **Парный `FORCE RLS` и вход в `Phase 07` (`P7.1`):** все таблицы `doc_*` и `fa_*` убивают `14/14` мутантов `M01..M14` на PostgreSQL 19.0 и идентичны на `SQLite 3 WAL STRICT`, открывая построение СКД 2.0, `AxDataGrid` и миграции 7 субкниг из 1С в `Phase 07`.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
set -euo pipefail
test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"
dart run tools/gates/canary_lint_gate.dart --expect=17
dart run tools/ctx/bin/ctx.dart verify-freshness
dart run tools/gates/verify_corpus_lock.dart --manifest=tools/statutory_harness/vectors.lock.json
dart run tools/gates/run_tests_zero_skip.dart --packages=modules/sales-purchases-edo,modules/fixed-assets-lease,modules/tax-statutory-ru --tags=unit,sqlite,pg,property
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-xml-xsd -p aifina-render -p aifina-crypto-gost
dart run tools/statutory_harness/bin/run_statutory_gate.dart --family=05_fsbu25_lease_fsbu6_28_4 --offline-xsd
dart run tools/gates/rls_mutation_suite.dart --module=doc_edo,fa_lease,tax_ru --expect-killed=14
```
