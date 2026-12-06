# Phase 06 — Первичка (`aifina-docs`), ЮЗЭДО (`packs/ru`), ГОСТ УКЭП, XPIA-OCR, Архив 402-ФЗ и ФСБУ Активы (`aifina-assets`)

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Вся бизнес-логика, CQRS (`CommandBus` / `SemanticQuery`), хранение Dual-DB (`aifina-store-pg` + `aifina-store-sqlite`), рендеринг (`Typst 0.15.1` + `lopdf` XMP + `veraPDF`), песочница XML/XSD/таблиц (`aifina-parser-sandbox` + `libxml2` `<= 200 LOC` + shadow `uppsala >= 0.12.1` + `calamine >= 0.39`) и `CryptoProvider` (КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1` + RustCrypto + OpenSSL 3.5 CI + живой cross-test `CryptCP 5.0`) реализованы **нативно на Rust (Edition 2024)**. Первичные документы и архивный инвариант живут в **`crates/aifina-rs/crates/aifina-docs`**, ФСБУ 6/14/25/26 и балансировщик БФО — в **`crates/aifina-rs/crates/aifina-assets`**, а вся страновая специфика РФ (ЮЗЭДО Диадок/СБИС, ГОСТ УКЭП, МЧД 003 `<= 250 LOC`, XSD ФНС и ст. 93 НК РФ) изолирована в **`packs/ru/{atcp,wasm,connector}`**. `0%` серверного Dart, `0%` Flutter Web, `0%` HTTP business sidecar.

> **Фаза программы AiFina 2.0:** `Phase 06` (`8` механических карточек `P6.1 .. P6.8`, профиль `--profile=m1-core` и `--profile=full`)
> **Целевой репозиторий:** `/home/vostrikov/projects/aifina` (`parallel = 1`, последовательные кандидат-ветки с `git merge --ff-only`)
> **Нормативные источники истины:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/02-universal-tax-engine-and-packs.md`](../../specs/v2/02-universal-tax-engine-and-packs.md) · [`specs/v2/04-execution-sequence-and-jit-playbook.md`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`domains/04-primary-docs-edo-ukep-mchd-and-archive.md`](../../domains/04-primary-docs-edo-ukep-mchd-and-archive.md) · [`domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md`](../../domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md) (§4 ФСБУ) · [`decisions/05-edo-ukep-archive-and-bank-treasury.md`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md) (`ADR-033..ADR-037`) · [`decisions/04-tax-fsbu-regcloud-and-ens.md`](../../decisions/04-tax-fsbu-regcloud-and-ens.md) (`ADR-028`, `ADR-029`) · [`specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md`](../../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md) (§2, §4) · [`specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md`](../../specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md) (`E2E-07`, `E2E-10`) · [`specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md`](../../specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md) (`E2E-15`, `E2E-16`) · [`specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](../../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) · [`specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](../../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)

---

## 1. Цель фазы и архитектурные инварианты

`Phase 06` замыкает юридически значимый контур первичного документооборота, мультиоператорного ЮЗЭДО РФ 2026+, двухступенчатой криптографии ГОСТ УКЭП и МЧД `003`, защищённого от XPIA AI-OCR инбокса, WORM-архива 402-ФЗ и полного учёта внеоборотных активов, аренды и бухгалтерской отчётности ФСБУ в рамках чистого ацикличного Rust DAG (`crates/aifina-rs/crates/{aifina-docs,aifina-assets,aifina-render,aifina-xml-xsd,aifina-crypto-gost,aifina-parser-sandbox,aifina-api,aifina-client-bridge}` + `packs/ru/{atcp,wasm,connector}` + тонкие клиентские адаптеры подписания в `apps/aifina-client` и `apps/aifina-web` только в `P6.3`).

### Незыблемые инварианты `Phase 06`
1. **`INV-DOC-01 .. INV-DOC-04` — Точность `QtyScaled11(i128)` (`10^11`), строка `5б`, стык кварталов и печать `Typst 0.15.1` (`P6.1`):** в `crates/aifina-docs` все ID типизированы `PrefixedUlid` (`doc_`, `org_`, `pty_`, `jrn_`, `tax_`), количества и цены в `doc_primary_line` хранятся строго в целочисленном масштабе `10^11` (`QtyScaled11(i128)`, PG `NUMERIC(28,0)` / SQLite `STRICT TEXT`), деньги — `Money { minor: i64, currency }` (`{"currency":"RUB","minor":"1250050"}` на проводе, `net + vat == gross`). Страновой кодек в `packs/ru/connector` выгружает УПД `5.03` со статусом `1` и строкой `5б` (`СопрДокФХЖ/РеквДокТип[@РеквНаимДок="АСЧФ"]`, ПП РФ № 26) в `windows-1251` и синхронно заполняет графу `11а` Книги продаж; валидация XSD выполняется строго через `libxml2` (`<= 200 LOC`, `XML_PARSE_NONET`, без `NOENT`/`DTDLOAD`/`<!DOCTYPE>`, `encoding_rs`) внутри `aifina-parser-sandbox` с обязательным **CI shadow diff-тестом `uppsala >= 0.12.1`**. На стыке кварталов покупателю физически заблокирован перенос вычета НДС в квартал `Q`, если фактическая дата приёмки `economic_date` (`ДатаПрин`) лежит в `Q + 1`. Компилятор `aifina-render` (`Typst 0.15.1` в RAM, `< 30 мс p99`) генерирует `PDF/A-2u` и гибридный `PDF/A-3u` со вложенным XML + `~100 LOC` XMP-патчером на `lopdf >= 0.35` и верификацией `veraPDF`, а `RenderSignaturePolicyGuard` блокирует факсимиле на всей налоговой и первичной документации.
2. **`INV-EDO-02` — Безпотерьные курсоры Диадок `v8` / СБИС `4-tuple`, роуминг и отсечка УС `2027-01-11` (`P6.2`):** изолировано в `packs/ru/connector/` за портом `EdoProviderPort` (`crates/aifina-ports`) и `OutboxPort` (`0` сетевого I/O в транзакции БД). В Диадоке `HTTP 410 Gone` переводит конверт в `QUARANTINED_BY_OPERATOR` без остановки ленты; в СБИС 4-компонентный курсор скачивает артефакты в `FileCustodyPort` (`Vaulter` CAS) **до** коммита сдвига курсора (защита от 30-дневного протухания ссылок); при `is_roaming = true` соблюдается закон `1 УПД/УКД = 1 конверт`; параметр `DualReceiptUntilCutoff = '2027-01-11'` управляет переходом с пары `ИоП/УоУ + УС` на чистые безподписные XML Универсальные сообщения (`1999..4003` + `BLRAPN` для РБ).
3. **`INV-EDO-01` — Split ГОСТ УКЭП (`CAdES-BES -> CAdES-X Long Type 1`) и 7-шаговая МЧД `003` (`<= 250 LOC`, `TTL = 0`) (`P6.3`):** закрытый ключ никогда не покидает токен/смартфон клиента (`ai_forbidden = true` + `HumanActorProof` + `SOD-08`). `CryptoProvider` (`crates/aifina-crypto-gost` + `packs/ru/connector`) следует закону **Reuse First**: в продакшене 63-ФЗ — сертифицированный КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1` (с явным учётом лицензий **КриптоПро TSP/OCSP Client** и цикла продления сертификата **ViPNet CSP 4.4.8**); для структурной инспекции CMS/X.509 — **RustCrypto** (`cms >= 0.2.3`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`, `zeroize`); в CI — **OpenSSL 3.5 LTS + `gost-provider v3.0.5`** + **обязательный живой cross-test `CAdES-X Long Type 1` / `CAdES-A` с `CryptCP 5.0`**. 7-шаговый валидатор МЧД `003` в `packs/ru/connector/src/mchd_003_validator.rs` (`<= 250 LOC` поверх `quick-xml >= 0.41` + `libxml2`) проверяет `EMCHD_1` в ЦПРР ФНС строго по 3-кортежу `(mchd_guid, issuer_inn, representative_inn)` с **`TTL = 0` на статус `ACTIVE`** (`cache_reusable_forever` допустим только для `REVOKED` с `revoked_effective_at IS NOT NULL`) и статусом `IN_PENDING_CPRR_RETRY` при `HTTP 503`.
4. **`INV-ASSIST-3` — Эшелонированная XPIA-защита AI-OCR, блок `LEGACY_VAT_20_IN_2026`, анти-BEC и дедуп `Скан <-> ЭДО` (`P6.4`):** в `crates/aifina-docs` обёртка `UntrustedData` + `SpotlightingEncoder` + `FrozenPlanBounds(write_scope = {doc_draft_entry:create}, tools = [])` фиксируются до чтения первого байта файла; препроцессор удаляет скрытые PDF-спаны (`PROMPT_INJECTION_ATTEMPT`) и синие печати в HSV (`H ∈ [195°, 265°]`) в `aifina-render`; таблицы `.xlsx/.xls/.xlsb` разбираются крейтом **`calamine >= 0.39.0`** строго внутри **`aifina-parser-sandbox`** (`128 MiB` / `500 000` ячеек, хаос `F15`); пост-валидаторы проверяют вертикаль `QtyScaled11(i128)` (`0` коп.), блокируют старую ставку `20%` в документах 2026+ г., выставляют карантин `BEC_BANK_ACCOUNT_MISMATCH` и склеивают скан со склада с оригиналом ЭДО по `deal_fingerprint_sha256` без двойных проводок.
5. **`INV-ARC-01` — WORM Архив 402-ФЗ (`FileCustodyPort` `HTTP 423 Locked`), перештамповка `CAdES-A` и ответ ст. 93 НК РФ (`P6.5`):** горизонты `5 / 6 / 15 / 50 / 75 лет` защищены от удаления, перезаписи и отката ревизии кодом `423 Locked` (`FileCustodyPort` / `Vaulter` CAS + верификация `cas-manifest.jcs.json` в `.aifina-backup` из `aifina-store-sqlite`) и совместимы с `PII Vault` (152-ФЗ `RESTRICTED_LEGAL_HOLD -> SHREDDED` без мутации `fin_journal_entry`), за 90 суток до истечения сертификата TSP контейнер автоматически перештамповывается в `CAdES-A` (`ATSHashIndexV3`, с **живым cross-test `CryptCP 5.0`**!), а `TaxDemand93NkResponder` в `packs/ru/connector` собирает опись `ON_DOCNPNO 5.03` в ТКС-контейнер `КНД 1184076` с нарезкой 8-bit grayscale сканов на тома `<= 60 МБ` и отсечкой п. 5 ст. 93 НК РФ.
6. **Полный контур ФСБУ 6/26/14, ФСБУ 25/2018 и ФСБУ 4/2023 строго без `float` (`P6.6 .. P6.8`, `ADR-028`):** в `crates/aifina-assets` (`#![forbid(unsafe_code)]`, `0` `f32`/`f64`, явный `RoundingMode` без `Default`) реализованы темпоральные ревизии `fa_asset_revision` (`supersede()`, запрет дробления вычета НДС `19.01/19.02`), дисконтирование аренды `01.03` и `76.07.1 / 76.07.5 / 76.07.9` в целочисленной фиксированной арифметике **`i64`/`i128` с явным `RoundingMode`** (`0` копеек остатка на шаге `N`, 36-месячный вектор `FSBU25-36M-DISCOUNT-001` `OA_0 = 276_606_843` коп., модификация п. 21 без перепроведения закрытых месяцев) и балансировщик тысяч рублей БФО ФСБУ 4/2023 `LARGEST_REMAINDER_WITH_PLUG` (`1600 == 1700`, `1250 == 4500 ОДДС`, `1300 == 3300 ОИК`), сопряжённый с генератором ГИР БО `КНД 0710099` (XSD `5.11` ред. № 159н + shadow diff-test `uppsala`) в `packs/ru/{atcp,wasm,connector}`.

---

## 2. Граф зависимостей карточек `Phase 06` (DAG)

```mermaid
flowchart LR
    P48["P4.8 ЕНС 68.90 и сверка 1160082 (Phase 04)"]
    P56["P5.6 Квантильный прогноз ДДС 30/90 дн. (Phase 05)"]

    P61["P6.1 aifina-docs: первичка QtyScaled11, УПД 5.03 стр. 5б, УКД 5.02, ЭТрН и Typst PDF/A + lopdf/veraPDF"]
    P62["P6.2 packs/ru/connector: EdoProviderPort Диадок v8, СБИС 4-tuple, роуминг и отсечка УС 2027-01-11"]
    P63["P6.3 Split ГОСТ УКЭП (CryptoProvider + CryptCP 5.0) и 7-шаговый валидатор МЧД 003 <=250 LOC"]
    P64["P6.4 aifina-docs XPIA-safe AI-OCR: UntrustedData, FrozenPlanBounds, HSV, calamine>=0.39 sandbox и анти-BEC"]
    P65["P6.5 Архив 402-ФЗ (FileCustodyPort HTTP 423), CAdES-A (CryptCP 5.0) и ст. 93 НК ON_DOCNPNO 5.03"]
    P66["P6.6 aifina-assets ФСБУ 6/14/26: темпоральные ревизии ОС/НМА и амортизация без перепроведения"]
    P67["P6.7 aifina-assets ФСБУ 25/2018: дисконтирование ППА 01.03 и ОА 76.07 в i64/i128 + RoundingMode"]
    P68["P6.8 aifina-assets + packs/ru ФСБУ 4/2023 (159н): БФО КНД 0710099 XSD 5.11 и балансировщик тыс. руб."]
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

В `P6.1` исполнитель строит `aifina-docs` и переносит утверждённые поля УПД `5.03` в валидируемый XML (`libxml2` в `aifina-parser-sandbox` + shadow `uppsala`) и печатную форму `Typst 0.15.1` (`PDF/A-2u/3u` + `lopdf` XMP + `veraPDF`). Тот же документ с его контрольной суммой передаётся в ЮЗЭДО (`packs/ru/connector`), подпись (`CryptoProvider` + живой `CryptCP 5.0`) и архив (`FileCustodyPort` `423 Locked`). В `P6.3` и `P6.5` просроченная/отозванная доверенность МЧД `003`, `CAdES-A` перештамповка и удержание архива проверяются негативными тестами и живым cross-test `CryptCP 5.0`. На выходе БФО (`P6.8`) округлённые итоги сверяются с исходными регистрами и XSD `5.11` (`libxml2` vs `uppsala`).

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
3. **Негативная канарейка `aifina-ci` (`L01..L17` + Country-Token Ban + Reuse First Guard) и статическая чистота (`D6-3`):** `aifina-ci canary` зелёный за `< 10 с` (`EXIT 0`), `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `aifina-ci lint` и `aifina-ci pooler-tx-lint` чисты во всех крейтах фазы (`aifina-docs`, `aifina-assets`, `aifina-render`, `aifina-xml-xsd`, `aifina-crypto-gost`, `aifina-parser-sandbox`, `aifina-api`, `aifina-pack-ru-connector`, `aifina-pack-ru-wasm`), а тонкие UI-слои (`apps/aifina-client` Flutter Native и `apps/aifina-web` React 19 TS) проходят `flutter analyze --fatal-infos --fatal-warnings && flutter test` и `npx tsc --noEmit`.
4. **Офлайн XSD ФНС (`libxml2` в `aifina-parser-sandbox` + shadow `uppsala >= 0.12.1`), `veraPDF` и Golden-векторы НДС / ФСБУ (`D6-5`):** 100% валидация сгенерированных XML в кодировке `windows-1251` (`ON_NSCHFDOPPR 5.03` со строкой `5б`, `ON_NKORSCHFDOPPR 5.02`, `ON_CHETOP 5.01`, `EMCHD_1 003`, `ON_DOCNPNO 5.03`, БФО `0710099` XSD `5.11`) через `aifina-xml-xsd` + `0` расхождений в shadow diff-тесте с `uppsala >= 0.12.1`, 100% валидация `PDF/A-2u/3u` в `veraPDF`, `0` копеек расхождения на всех 30 эталонных векторах семейства `05_fsbu25_lease_fsbu6_28_4` и сценариях `E2E-07`, `E2E-10`, `E2E-15`, `E2E-16`.
5. **Криптографическая (`CryptCP 5.0`), XPIA и WORM верификация:** контейнеры `CAdES-X Long Type 1` и `CAdES-A` (`ATSHashIndexV3`) проходят **живой cross-test с `CryptCP 5.0`** без деградации до `CAdES-T`, ЦПРР МЧД `003` (`<= 250 LOC`) никогда не кэширует `ACTIVE`, хаос-сценарий `F15` (скрытый PDF Prompt Injection + Zip-bomb `.xlsx` в `calamine >= 0.39` внутри `aifina-parser-sandbox`) нейтрализован, а `FileCustodyPort` (`Vaulter`) возвращает `HTTP 423 Locked` на защищённые 402-ФЗ узлы.
6. **Парный `FORCE RLS` и вход в `Phase 07` (`P7.1`):** все таблицы `doc_*` и `fa_*` убивают `14/14` мутантов `M01..M14` на PostgreSQL 19 и идентичны на `SQLite 3.54+ STRICT` (`aifina-store-sqlite`), открывая построение СКД 2.0 (`aifina-analytics`), Управляемых форм 2.0 (`aifina-studio`) и миграции 7 субкниг из 1С (`aifina-migration`) в `Phase 07`.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL 19. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
set -euo pipefail
MANIFEST="crates/aifina-rs/Cargo.toml"

test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"

cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings

cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary --expect-file tools/ci_canary_fixtures/expected_canary_hits.json
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock --manifest tools/statutory_harness/vectors.lock.json

cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip \
  --packages aifina-docs,aifina-assets,aifina-render,aifina-xml-xsd,aifina-crypto-gost,aifina-parser-sandbox,aifina-api,aifina-pack-ru-connector,aifina-pack-ru-wasm
cargo test --manifest-path "$MANIFEST" -p aifina-xml-xsd xsd_shadow_uppsala
cargo test --manifest-path "$MANIFEST" -p aifina-crypto-gost cryptcp_cades_crosstest
cargo test --manifest-path "$MANIFEST" -p aifina-render verapdf_pdfa

cargo run --manifest-path "$MANIFEST" -p aifina-ci -- statutory-gate --family 05_fsbu25_lease_fsbu6_28_4 --offline-xsd
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- rls-mutation-suite --module doc_edo,fa_lease,tax_ru --expect-killed 14

(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit)

AIFINA_GATE_CARD="P6.8" \
AIFINA_PLAN_DIR="$PWD/plan" \
  ./tools/bin/aifina-gate.sh full
```
