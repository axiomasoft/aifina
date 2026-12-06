# S03.02 — Межсистемные швы экосистемы (`crates/aifina-bridges`): `FinBridge` (`Billium`), `FlexCRM`, `configs/construction`, `AiResto` и `Agelto`

> **Родительский хаб:** [`S03 — Межсистемные контракты, REST/Wire, MCP, .atcp v2 и FinBridge`](../S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust ERP SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Studio 2.0 `v2/03`**](../v2/03-studio-managed-forms-and-3level-sdk.md)
> **Источники истины:** [`DECISIONS.md`](../../DECISIONS.md), [`Кластер 01 (ADR-001..008)`](../../decisions/01-platform-stack-rust-and-3-contours.md), [`Кластер 08 (ADR-052..057)`](../../decisions/08-skd2-ux-and-1c-migration.md), [`Кластер 10 (ADR-066..070)`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Общие инварианты межсистемной шины `flex-wire` (`crates/aifina-bridges`)

Все межпродуктовые швы между `AiFina 2.0` (`crates/aifina-bridges`, Rust Edition 2024, `rustc >= 1.99.1`) и продуктами экосистемы Axioma (`Billium`, `FlexCRM`, `AiResto`, `Agelto`) подчиняются четырём архитектурным законам:
1. **Нулевой межбазовый SQL (`Zero Cross-DB SQL`):** прямое чтение чужих таблиц PostgreSQL категорически запрещено. Обмен выполняется исключительно через иммутабельные подписанные конверты поверх курсорного Outbox/Pull или идемпотентного HTTP Push (`/api/v1/seams/*` в `crates/aifina-api`).
2. **Единый канонизатор `Rfc8785Jcs` (`ADR-003`, 440 векторов RFC 8785; `serde_jcs 0.1` запрещён):** все межсистемные пакеты канонизируются по RFC 8785 (сортировка ключей по 16-битным UTF-16 code units, отказ на одиночных суррогатах и на `int` вне `±(2^53 - 1)`) и скрепляются заголовком `X-Axioma-Wire-Signature: ed25519;kid=<key_id>;sig=<base64url>`.
3. **Изоляция идентификаторов и редирект при слиянии карточек (`ADR-004`, `ext_identity_alias`):** внешние `UUIDv7` (`FlexCRM`, `Vaulter`, `Agelto`) и знаковые `BIGINT` (`billium_document_legal.id`, передаваемые строго строками) никогда не записываются во внутренние первичные ключи таблиц `AiFina`, а транслируются в **Префиксный ULID** (`30–31` симв., `org_`, `pty_`, `doc_`, `ext_`, `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`) через реестр `ext_identity_link` (`UNIQUE (org_id, external_system, entity_kind, external_id)`). При дедупликации/слиянии контрагентов в `FlexCRM` или `Billium` (`party.merged.v1`) старая внешняя ссылка не удаляется, а атомарно записывается в таблицу редиректов **`ext_identity_alias`** (`old_external_id -> canonical_external_id, merged_into_party_id`), благодаря чему исторические ретраи, УКД и сверки по прежнему `external_id` разрешаются без сирот и дублей.
4. **План счетов и налоги принадлежат исключительно `AiFina`:** ни `Billium`, ни `FlexCRM`, ни `AiResto`, ни `Agelto` никогда не передают номера счетов РСБУ (`62.01`, `90.01.1`, `76.АВ`) или захардкоженные налоговые ставки — маппинг выполняется внутри `aifina-ledger` / `aifina-tax` по учётной политике тенанта и активному пакету `packs/ru` (`.atcp` v2).

---

## 2. Шов `Billium <-> AiFina` (`FinBridge` в `crates/aifina-bridges`, `ADR-066`)

Интеграция связывает **`Billium`** (`PHP ^8.6`, 152 таблицы AR-субкниги, `specRevision` `['2026-10', '2026-12', '2027-01']`) с **`crates/aifina-bridges`** (Rust `1.99.1+`, побайтово совместимый с `Billium` `MoneyWire`, `MoneyAllocation` и `ProblemCode`). `Billium` выступает единственным владельцем операционной дебиторки биллинга, а `AiFina` (`aifina-ledger` + `aifina-tax`) — единственным владельцем Главной книги и регистров НДС/КУДиР.

### 2.1 JSON Schema 2020-12 конверта `billium.accounting.fact.v1`

Схема полностью согласована с типом `MoneyWire` (объект строго из двух строковых полей `amount` и `currency` без знака `+` и без `-0.00`) и общим определением `digest`:

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "urn:billium:spec:2026-12:aifina/accounting.fact.v1.json",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "schema",
    "specRevision",
    "cursorSeq",
    "sourceFactRef",
    "installationRef",
    "environment",
    "sellerRef",
    "buyerPartyRef",
    "factType",
    "aggregateRef",
    "revision",
    "economicDate",
    "occurredAt",
    "money",
    "taxContext",
    "digest"
  ],
  "properties": {
    "schema": { "const": "billium.accounting.fact.v1" },
    "specRevision": { "enum": ["2026-10", "2026-12", "2027-01"] },
    "cursorSeq": { "type": "string", "pattern": "^[1-9][0-9]{0,18}$" },
    "sourceFactRef": { "type": "string", "pattern": "^sha256:[0-9a-f]{64}$" },
    "installationRef": { "type": "string", "minLength": 1, "maxLength": 128 },
    "environment": { "enum": ["prod", "stage", "test"] },
    "sellerRef": { "type": "string", "minLength": 1, "maxLength": 128 },
    "buyerPartyRef": { "type": "string", "minLength": 1, "maxLength": 128 },
    "billiumLegalDocId": { "type": ["string", "null"], "pattern": "^[1-9][0-9]{0,18}$" },
    "contractRef": { "type": ["string", "null"], "maxLength": 128 },
    "factType": {
      "enum": [
        "payment.captured",
        "refund.succeeded",
        "invoice.issued",
        "credit_note.issued",
        "write_off.recorded",
        "allocation.applied",
        "allocation.reversed",
        "exposure.over_refund",
        "exposure.over_capture",
        "exposure.discrepancy"
      ]
    },
    "aggregateRef": { "type": "string", "minLength": 1, "maxLength": 128 },
    "originalFactRef": { "type": ["string", "null"], "pattern": "^sha256:[0-9a-f]{64}$" },
    "advancePaymentRefs": {
      "type": "array",
      "items": { "type": "string", "pattern": "^sha256:[0-9a-f]{64}$" }
    },
    "settledAdvanceRefs": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["docNo", "docDate", "vatRateCode", "settledGrossMinor"],
        "properties": {
          "docNo": { "type": "string", "minLength": 1, "maxLength": 64 },
          "docDate": { "type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$" },
          "vatRateCode": { "enum": ["VAT_22_122", "VAT_20_120_ARCHIVE_2025", "VAT_10_110", "VAT_7_107", "VAT_5_105"] },
          "settledGrossMinor": { "type": "string", "pattern": "^[1-9][0-9]{0,18}$" },
          "sourceFactRef": { "type": "string", "pattern": "^sha256:[0-9a-f]{64}$" }
        }
      }
    },
    "revision": { "type": "integer", "minimum": 1, "maximum": 9007199254740991 },
    "economicDate": { "type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$" },
    "occurredAt": {
      "type": "string",
      "format": "date-time",
      "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,6})?Z$"
    },
    "money": {
      "type": "object",
      "additionalProperties": false,
      "required": ["amount", "currency"],
      "properties": {
        "amount": {
          "type": "string",
          "pattern": "^-?(0|[1-9][0-9]*)(\\.[0-9]{1,4})?$",
          "not": { "pattern": "^-0(\\.0+)?$" }
        },
        "currency": { "type": "string", "pattern": "^[A-Z]{3}$" }
      }
    },
    "settlementChannel": { "enum": ["bank_wire", "card_acquiring", "sbp", "none"] },
    "revenueRecognitionPolicy": {
      "enum": ["IMMEDIATE_ON_ISSUE", "UPFRONT_ACT_DEFERRED_98_01", "NOT_APPLICABLE"]
    },
    "servicePeriod": {
      "type": ["object", "null"],
      "additionalProperties": false,
      "required": ["startDate", "endDate"],
      "properties": {
        "startDate": { "type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$" },
        "endDate": { "type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$" }
      }
    },
    "taxContext": {
      "type": "object",
      "additionalProperties": false,
      "required": ["taxabilityClass", "priceIncludesVat"],
      "properties": {
        "taxabilityClass": { "enum": ["STANDARD_TAXABLE", "IT_REGISTRY_EXEMPT_149", "EXPORT_ZERO"] },
        "priceIncludesVat": { "type": "boolean" },
        "vatRateCode": {
          "type": ["string", "null"],
          "enum": [
            "VAT_22",
            "VAT_22_122",
            "VAT_20_ARCHIVE_2025",
            "VAT_20_120_ARCHIVE_2025",
            "VAT_10",
            "VAT_10_110",
            "VAT_7",
            "VAT_7_107",
            "VAT_5",
            "VAT_5_105",
            "VAT_0",
            "VAT_EXEMPT",
            null
          ]
        }
      }
    },
    "digest": { "type": "string", "pattern": "^sha256:[0-9a-f]{64}$" }
  }
}
```

### 2.2 Детерминированное вычисление `sourceFactRef`, `digest`, `economicContentSha256` и 3-путевая сверка реплеев

1. **Идентификатор идемпотентности факта `sourceFactRef`:** вычисляется одинаково в `Billium` (`PHP 8.6`) и `AiFina` (`crates/aifina-bridges`, Rust `1.99.1+`) над каноническим 6-полевым ключевым кортежем, не зависящим от транспортного номера курсора `cursorSeq`:
   `sourceFactRef = "sha256:" + sha256Hex(utf8.encode(Rfc8785Jcs({"aggregateRef": aggregateRef, "environment": environment, "factType": factType, "installationRef": installationRef, "revision": revision, "sellerRef": sellerRef})))`.
2. **Контрольная сумма целостности конверта `digest`:** из корневого JSON-объекта удаляется верхнеуровневое поле `digest` (вложенные поля `digest` в дочерних структурах сохраняются), после чего вычисляется `"sha256:" + sha256Hex(utf8.encode(Rfc8785Jcs(envelopeWithoutRootDigest)))`.
3. **Экономический дайджест** вычисляется после проверки схемы, подписи, транспортного `digest` и `sourceFactRef`. Сохранить `economicContentSha256 = "sha256:" + sha256Hex(utf8.encode(Rfc8785Jcs(projection)))` и принятую `spec_revision` в разных колонках `finbridge_inbox_fact`. Проекция для всех трёх поддерживаемых `specRevision` формируется по одному списку.
   - Взять шесть полей кортежа из п. 1, а также `buyerPartyRef`, `billiumLegalDocId`, `contractRef`, `originalFactRef`, `economicDate`, `settlementChannel`, `revenueRecognitionPolicy` и `servicePeriod`. Использовать внешние идентификаторы до разрешения алиасов. Для необязательного скаляра или `servicePeriod` отсутствие даёт JSON `null`. Даты `economicDate`, `servicePeriod.{startDate,endDate}` и `docDate` передаются как валидные календарные `YYYY-MM-DD`.
   - В `money` записать только `{currency, minorUnits}`. Перевести десятичную строку точно в целое по экспоненте валюты ISO 4217 и сериализовать целое строкой. Дробь меньше минимальной единицы с ненулевым остатком отклоняется. Для RUB строки `146400.0` и `146400.00` дают одинаковое `"14640000"`.
   - В `taxContext` включить `taxabilityClass` и `priceIncludesVat`. Включить массивы `advancePaymentRefs` и `settledAdvanceRefs`, по умолчанию пустые. Для каждого погашения взять `docNo`, `docDate`, `settledGrossMinor` и `sourceFactRef` (по умолчанию `null`). Для обоих массивов упорядочить элементы по UTF-16 представлению их JCS, сохраняя кратность. Каждую переданную подсказку `vatRateCode` сверить до подтверждения доставки по правилам ADR-066, при расхождении действует `VAT_HINT_MISMATCH`.
   - `schema`, `specRevision`, `cursorSeq`, `occurredAt`, корневые `sourceFactRef` и `digest` принадлежат транспортной валидации. Идентификатор хозяйственного факта отдельно проверен по кортежу п. 1. Вектор 009 фиксирует три действительных транспортных дайджеста для первой доставки, повтора с новым форматом и конфликта на копейку. [Эталонные значения](../../examples/golden-vectors/rfc8785-jcs-and-source-fact-ref-vectors.json)
4. **Трёхпутевая машина обработки повторной доставки (`3-Way Replay Check`):**
   - **Ветка 1 (`sourceFactRef` отсутствует в `finbridge_inbox_fact`):** атомарная запись в `finbridge_inbox_fact` (`UNIQUE (org_id, source_fact_ref)`) + проведение в ГК;
   - **Ветка 2 (`sourceFactRef` уже есть И `incoming.economicContentSha256 == stored.economic_content_sha256`):** легитимный повтор курсора завершается за `O(1)` со статусом **`noopAlreadyApplied`** без дублирования проводок;
   - **Ветка 3 (`sourceFactRef` уже есть, НО `incoming.economicContentSha256 != stored.economic_content_sha256`):** обнаружена мутация суммы/дат под тем же `sourceFactRef`! Конверт изолируется со статусом **`quarantinedConflict`** в `finbridge_quarantine` (`quarantine_reason_code = 'PAYLOAD_CONFLICT_SAME_FACT_REF'`, `UNIQUE (org_id, source_fact_ref, economic_content_sha256)`), курсор не блокируется, но `PeriodCloseService.hardClose()` жёстко запрещён до разрешения конфликта.

### 2.3 Бухгалтерско-налоговая матрица всех 10 типов фактов `billium.accounting.fact.v1`

| № | `factType` | Класс субкниги | Проводки РСБУ (`fin_journal_entry`) | НДС 2026+ (КВО, строка `5б`, `76.АВ`) и КУДиР УСН |
|---|---|---|---|---|
| 1 | `payment.captured` | `cash_in` | `Дт 51 (или 57.03 для карт/СБП) Кт 62.02 = minor`; `Дт 76.АВ Кт 68.02 = vat_adv` | Расчётная ставка из `.atcp` (`22/122`, `5/105`, `7/107`), Книга продаж **КВО `02`**, открытие партии в `VatLotTracker`. КУДиР: доход `+(minor - vat_adv)` на дату зачисления на `51`. |
| 2 | `refund.succeeded` | `cash_out` | `Дт 62.02 Кт 51 (57.03) = minor`; `Дт 68.02 Кт 76.АВ = vat_ref` | Книга покупок **КВО `22`** (вычет НДС при возврате аванса по п. 5 ст. 171 НК РФ). КУДиР: запись с минусом `-(minor - vat_ref)` в графе Доходы датой возврата. |
| 3 | `invoice.issued` | `receivable` | Разовый: `Дт 62.01 Кт 90.01.1`, `Дт 90.03 Кт 68.02`. Подписка РБП (`UPFRONT_ACT_DEFERRED_98_01`): `Дт 62.01 Кт 98.01`, `Дт 98.01 Кт 68.02` + ежемесячно `Дт 98.01 Кт 90.01.1` | Ставка `22%` (`5%/7%`), Книга продаж **КВО `01`** (или `26` для ФЛ). По `advancePaymentRefs` в УПД `5.03` заполняется **строка `5б`** (`АСЧФ` -> гр. `11а` Книги продаж). |
| 4 | `credit_note.issued` | `receivable` | Открытый период: красное сторно `62.01 / 90.01.1` и `90.03 / 68.02`. Закрытый `Hard Close` (ПБУ 22/2010): `Дт 91.02 Кт 62.01` и `Дт 68.02 Кт 91.01` в открытом периоде | Ставка строго от исходной отгрузки `originalFactRef` (`20%` для 2025 г., `22%` для 2026+). Выпуск УКД `5.02`, Книга покупок **КВО `18`** без подачи уточнённой декларации НДС. |
| 5 | `write_off.recorded` | `receivable` | `Дт 63 (или 91.02) Кт 62.01 = minor` + забалансовая проводка `Дт 007 Кт 000.OB = minor` | Горизонт наблюдения на `007` — `5 лет` (п. 77 Положения № 34н). Вычет ранее начисленного НДС с отгрузки не производится (`0` записей в Книге покупок). |
| 6 | `allocation.applied` | `noncash_allocation` | `Дт 62.02 Кт 62.01 = minor`; зачёт НДС с аванса `Дт 68.02 Кт 76.АВ = lot_vat` | `VatLotTracker` списывает `round_half_up(rem_vat * alloc / rem_gross)` (при последнем зачёте `rem_gross == alloc` списывает весь остаток `rem_vat`, `0` зависших копеек). Книга покупок **КВО `22`**, гр. `7а`. |
| 7 | `allocation.reversed` | `noncash_allocation` | Красное сторно `Дт 62.02 Кт 62.01 = -minor` и восстановление `Дт 76.АВ Кт 68.02 = lot_vat` | Возврат суммы и НДС в партию `tax_vat_advance_lots`, запись в Книгу продаж **КВО `21`**. |
| 8 | `exposure.over_refund` | `exception` | `Дт 76.02 Кт 62.02 = minor` | Вынос технического перевозврата платёжного шлюза на расчёты по претензиям (`0` влияния на выручку `90.01`). |
| 9 | `exposure.over_capture` | `exception` | `Дт 62.02 Кт 76.09 = minor` + красное сторно излишне начисленного `76.АВ` | Ошибочное списание шлюза обособляется как кредиторка к немедленному возврату плательщику (не признаётся доходом УСН). |
| 10 | `exposure.discrepancy` | `exception` | `Дт 76.19 Кт 62.01` (недоплата шлюза) или `Дт 62.02 Кт 76.19` (излишек) | Изоляция нераспределённой разницы на карантинном субсчёте `76.19` с сигналом в чек-лист закрытия месяца. |

### 2.4 Неблокирующий карантин `finbridge_quarantine` и ежедневная сверка счёта `62` (`Δ === 0`)

```mermaid
sequenceDiagram
    autonumber
    participant B as "Billium (cp_aifina_facts)"
    participant W as "AiFina SubledgerIngressWorker"
    participant Q as "finbridge_quarantine"
    participant G as "FinBridgePostingEngine + GL 62"
    participant R as "Account62ReconciliationJob"

    B->>W: "POST /api/v1/seams/finbridge/wakeup (cursorSeq = 10450)"
    W->>B: "GET /api/v1/aifina/facts?afterCursor=10400&limit=100"
    B-->>W: "Батч фактов 10401..10450 (Rfc8785Jcs)"
    alt "Факт 10412: неизвестная схема, сирота originalFactRef или PAYLOAD_CONFLICT_SAME_FACT_REF"
        W->>Q: "INSERT finbridge_quarantine (status='OPEN', economic_content_sha256)"
        Note over W,Q: "Поток НЕ блокируется: факты 10413..10450 проводятся штатно"
    else "Повтор sourceFactRef с тем же economicContentSha256"
        Note over W,G: "O(1) noopAlreadyApplied (0 дублей проводок)"
    else "Новые валидные факты"
        W->>G: "Проводки 62.01 / 62.02 / 76.АВ / 98.01 в одной TX с finbridge_inbox_fact"
    end
    W->>B: "POST /api/v1/aifina/cursors/ack (ackedCursorSeq = 10450)"
    R->>B: "GET /api/v1/aifina/reconciliation/account-62?atCursorSeq=10450"
    R->>G: "Проверка Delta_62_01 === 0 и Delta_62_02 === 0 (при OPEN в Q -> блок Hard Close)"
```

1. **Правило карантина без Head-of-Line Blocking:** при ошибке схемы (`ProblemCode.schemaUnsupported`), отсутствии родительского факта `originalFactRef` или конфликте полезной нагрузки по существующему `sourceFactRef` (`PAYLOAD_CONFLICT_SAME_FACT_REF`, `economicContentSha256 != stored`) пакет сохраняется в `finbridge_quarantine` (`id`, `org_id`, `cursor_seq`, `source_fact_ref`, `economic_content_sha256`, `quarantine_reason_code`, `raw_envelope_jcs`, `status = 'OPEN'`, `UNIQUE (org_id, source_fact_ref, economic_content_sha256)`), после чего курсор `ackedCursorSeq` штатно сдвигается вперёд. Пока в `finbridge_quarantine` есть хотя бы одна строка со `status = 'OPEN'`, метод `PeriodCloseService.hardClose()` возвращает `409 aifina.ledger.period_closed` (`reason: "finbridge_quarantine_non_empty"`).
2. **Контракт ежедневной сверки счёта `62` (`finbridge_acc62_recon`, `Δ === 0`):** на согласованном срезе `atCursorSeq` выборка Главной книги фильтруется **строго по источнику `origin = 'finbridge'` и водяному знаку `cursor_seq <= atCursorSeq`** (чтобы прямые ЭДО/маркетплейс/ручные проводки на `62.01/62.02` вне `Billium` не создавали ложного дрейфа), проверяя два равенства в минорных единицах:
   - `Delta_62_01 = Billium_Open_AR_minor - (GL_Saldo_Dt_62_01_minor[origin='finbridge', cursor<=atCursorSeq] - GL_Net_FX_Reval_RUB_62_01_minor[origin='finbridge']) - Quarantine_AR_Delta_minor === 0`;
   - `Delta_62_02 = Billium_Unapplied_Cash_minor - GL_Saldo_Kt_62_02_minor[origin='finbridge', cursor<=atCursorSeq] - Quarantine_Cash_Delta_minor === 0`.
   При `Delta_62_01 != 0` или `Delta_62_02 != 0` создаётся критический инцидент `finbridge_acc62_recon.status = 'DRIFT_DETECTED'` (`cp_aifina_reconciliation_runs`) и блокируется закрытие месяца.

---

## 3. Федеративный шов `FlexCRM <-> AiFina` (`ADR-057`, `ADR-067`)

### 3.1 Заголовок `X-Flex-Sibling-Token` (Ed25519 JWS Assertion, `TTL = 45s`)

При встраивании экранов `AiFina` внутрь оболочки `FlexCRM` (`first_party_sibling`, слот `app:accounting`) и при вызовах федеративных эндпоинтов `/api/v1/seams/flexcrm/*` и `/mcp/v1` используется компактный JWS-токен в заголовке `X-Flex-Sibling-Token`:
- **Заголовок JWS (`Protected Header`):** `{"alg": "EdDSA", "crv": "Ed25519", "kid": "flex_sibling_2026_k1", "typ": "axioma.sibling+jwt"}`.
- **Полезная нагрузка (`Rfc8785Jcs` Claims):**

```json
{
  "iss": "urn:axioma:flexcrm",
  "aud": "urn:axioma:aifina",
  "jti": "cmd_01JEF9A0B1C2D3E4F5G6H7J8K9",
  "iat": 1776244320,
  "exp": 1776244365,
  "account_id": "01963a80-7c10-7000-8000-112233445566",
  "company_id": "01963a80-7c10-7000-8000-aabbccddeeff",
  "subject_id": "01963a80-7c10-7000-8000-998877665544",
  "active_role_id": "sales_manager",
  "crm_policy_epoch": 19,
  "aifina_policy_epoch": 42,
  "actor_kind": "human",
  "traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
}
```

- **Правила верификации в `FlexWireAuthGuard` (`crates/aifina-api`):** (1) `exp - iat <= 45` секунд (допуск рассинхрона часов `±5 с`); (2) защита от реплея `jti` в **общем кластерном/БД хранилище `authz_jti_replay_guard` с `TTL = 60 с`** (`INSERT ... ON CONFLICT DO NOTHING`, исключающем повтор токена на соседней реплике сервера); (3) трансляция `(account_id, company_id)` через `ext_identity_link` / `ext_identity_alias` во внутренний `OrgId` (`PrefixedUlid` `org_01J...`); (4) раздельная проверка `crm_policy_epoch` (актуальность прав на сделку в CRM) и опционального `aifina_policy_epoch` с текущей эпохой `aifina-authz` PDP (при отставании — `409 aifina.auth.policy_epoch_stale`).

### 3.2 Контракт микрофронтенда `<aifina-deal-invoices>` и полноэкранного слота `apps/aifina-web` (React 19 / TS — 0% Flutter Web!)

В рамках `FederatedModuleContract` оба браузерных UI-слота поставляются исключительно из тонкого React 19 / TypeScript клиента **`apps/aifina-web`** (`Vite`, `tsc --strict`, `0 any`, `0 number` для денег, `0%` бизнес-логики в браузере; **Flutter Web / `dart2wasm` / `skwasm` / `main.dart.js` полностью исключены** по [`00-ARCHITECTURE-OVERRIDE.md §2`](../../00-ARCHITECTURE-OVERRIDE.md)):

1. **Микровкладка карточки сделки `aifina.deal.invoices` — React 19 Web Component `<aifina-deal-invoices>` (`apps/aifina-web` `remoteEntry.js`):**
   - Бюджет бандла и отклика: целевой ориентир (`target`) `<= 20 KiB` сжатого Brotli JS+CSS и `warm TTI <= 50 мс`; жёсткий блокирующий CI-гейт (`hard CI gate`) `<= 25 KiB` (`25 600` байт) сжатого Brotli и `cold TTI <= 100 мс`; `0 B` WASM; изоляция стилей через `attachShadow({ mode: 'open' })` с наследованием CSS Custom Properties дизайн-токенов W3C DTCG `--ax-*`.
   - **Защита `i64` через строковый wire + `ES2020 BigInt`:** на проводе HTTP к `crates/aifina-api` деньги передаются строго объектом `MoneyDto { currency: string; minor: string }`; в DOM-атрибутах — десятичными строками копеек, а в JS-свойствах и `CustomEvent.detail` — нативным типом `BigInt` (`typeof detail.totalGrossMinor === 'bigint'`), полностью исключая `number` (`2^53 - 1`):

```ts
export interface AifinaDealInvoicesProps {
  dealUuid: string;                  // атрибут deal-uuid (UUIDv7 сделки FlexCRM)
  dealAmountMinor: bigint;           // атрибут deal-amount-minor="125000000" -> 125000000n
  currencyCode: string;              // атрибут currency-code="RUB" | "USD" | "CNY"
  uePegCurrency: string | null;      // атрибут ue-peg-currency="EUR" (для договоров в У.Е.)
  getSiblingToken: () => Promise<string>; // провайдер свежего 45s X-Flex-Sibling-Token
}

export interface AifinaInvoiceCreatedDetail {
  invoiceId: string;                 // Prefixed ULID "doc_01J..."
  invoiceNumber: string;
  totalGrossMinor: bigint;           // строго BigInt копеек (0 number!)
  vatMinor: bigint;                  // строго BigInt копеек
  sbpQrPayload: string | null;
  vaulterPdfNodeUuid: string;
}
// События наружу (bubbles: true, composed: true — только для оптимистичного обновления UI;
// источником истины при закрытии вкладки или потере вебхука служит подписанный outbox
// aifina.invoice.created.v1 / aifina.invoice.payment_settled.v1):
// - 'aifina:invoice-created'  -> CustomEvent<AifinaInvoiceCreatedDetail>
// - 'aifina:payment-settled'  -> CustomEvent<{ dealUuid: string; paidMinor: bigint; status: 'PARTIAL' | 'PAID' }>
// - 'aifina:open-full-ledger' -> CustomEvent<{ route: string; orgId: string }>
```

2. **Полноэкранный слот `aifina.nav.accounting` — Thin React 19 / TS SPA (`apps/aifina-web`):**
   - Подключается через **Module Federation 2.0** (разрешён строго для 1st-party `apps/aifina-web` и `configs/*`; сторонние 3rd-party виджеты `RegHub` изолируются в `<iframe sandbox>` по MCP Apps SEP-1865, [`v2/03 §3.3`](../v2/03-studio-managed-forms-and-3level-sdk.md)).
   - Отрисовывает единые JSON-схемы Управляемых форм 2.0 (`crates/aifina-studio`), использует TanStack Table v9 / AG Grid с серверной курсорной пагинацией к `crates/aifina-api` и КриптоПро Browser Plug-in для клиентского ГОСТ УКЭП.
   - Межсистемные саги `FlexCRM` (`PHP ^8.6`) ↔ `AiFina` (`Rust 1.99.1+` `crates/aifina-bridges` + `crates/aifina-api`) исполняются через `/api/v1/seams/flexcrm/sagas/{step,compensate}` и `POST /mcp/v1` (`aifina.federation.*`) с 5-ключевым JCS `agt_step_*`.

### 3.3 Контракт снапшотов У.Е. `ADVANCE_LOCK` с `TenantCommerce` (`aifina.invoice.payment_settled.v1`)

Для договоров в условных единицах (оплата в `RUB` по курсу `EUR`/`USD`/`CNY` ЦБ РФ + договорная `%`-надбавка) при зачислении рублёвой предоплаты `AiFina` фиксирует курс аванса согласно ФСБУ 27/2021, ПБУ 3/2006 и п. 4 ст. 153 НК РФ и отправляет в `TenantCommerce` (`tcom_order_fx_snapshots`) иммутабельное событие:

```json
{
  "schema": "aifina.invoice.payment_settled.v1",
  "eventId": "ext_01JEF9G1H2J3K4L5M6N7P8Q9R0",
  "dealUuid": "01963a80-7c10-7000-8000-556677889900",
  "invoiceUlid": "doc_01JEF9C1D2E3F4G5H6J7K8L9M0",
  "snapshotKind": "ADVANCE_LOCK",
  "paymentDate": "2026-05-12",
  "settledRubMinor": "61000000",
  "vatAdvanceRubMinor": "11000000",
  "advanceInvoiceNumber": "АВ-000418",
  "pegCurrency": "EUR",
  "cbrRateNano": "101500000000",
  "contractMarkupBps": 200,
  "effectiveRateNano": "103530000000",
  "coveredUeMinor": "589201"
}
```

Зафиксированная доля `coveredUeMinor` **никогда не переоценивается** на дату отгрузки; в УПД `5.03` рублёвая база складывается из суммы `settledRubMinor` всех `ADVANCE_LOCK` и неоплаченного остатка У.Е. по курсу на дату отгрузки, а в строку `5б` подставляется `advanceInvoiceNumber`.

### 3.4 Батчевый контракт импорта табеля `FlexCRM Attendance` (`attendance.payroll_batch.v1`)

Маршрут `POST /api/v1/seams/flexcrm/attendance/batches` принимает подписанный конверт `attendance.payroll_batch.v1` в двух взаимоисключающих режимах:

| Поле конверта | Тип / Формат | Правила для `mode = "SUMMARY_GL_POSTINGS"` (M1 Core) | Правила для `mode = "RAW_TIMESHEET_T13"` (`configs/payroll`) |
|---|---|---|---|
| `batchId` | `UUIDv7` | Ключ идемпотентности `ext_identity_link` (`att_payroll_export_batches`) | Ключ идемпотентности батча смен |
| `periodMonth` | `YYYY-MM` | Контроль открытости периода в `PeriodCloseService` | Сверяется с расчётным периодом `pay_calc_register` |
| `summaryLines` | `Array` | Сводные суммы в копейках по ЦФО (`grossMinor`, `ndflMinor`, `insUnifiedMinor`, `insTraumaMinor`) -> проводки `20/26/44 <-> 70/69/68` (`k >= 3` сотрудников на строку) | Должен быть пустым `[]` |
| `employeeShifts` | `Array` | Должен быть пустым `[]` | Пофамильные коды времени Т-13 (`Я`, `Н`, `РВ`, `Б`, `ОТ`), `hoursScaled2` (`int`), `employmentExtRef` -> полный расчёт НДФЛ `13..22%`, ПП № 922 и взносов `1.5 МРОТ` с защитой `is_sensitive = true` |

---

## 4. Отраслевые швы (`crates/aifina-bridges`): `configs/construction`, `AiResto` и `Agelto` (`ADR-068`, `ADR-069`)

### 4.1 Строительная вертикаль `FlexCRM` (`vert_construction` <-> `configs/construction`)

1. **Приём подписанных актов `КС-2 / КС-3` (`construction.ks_package.signed.v1` -> `POST /api/v1/seams/construction/ks-packages`):**
   - Содержит `contractUuid`, `role` (`GENERAL_CONTRACTOR` | `SUBCONTRACTOR` | `DEVELOPER`), `stageNumber`, `smeta421Digest` (проверенный в `agenthub-ingest` `SmetaValidator` по Приказу Минстроя № 421/пр), `ks2TotalGrossMinor`, `ks2Vat22Minor`, `retainageGuaranteeMinor` (гарантийное удержание 5–10%), `retainageReleaseDate`, `genContractorFeeBps` и `edoEnvelopeRef`.
   - **Инвариант проведения:** НДС `22%` начисляется со **100% выполненного объёма КС-2** (`ks2Vat22Minor`), закрывается ранее признанная по ПБУ 2/2008 непредъявленная выручка счёта `46.02` и отложенный НДС `76.Н` (с погашением ОНО `77` / ОНА `09` по ставке `25%`), а гарантийное удержание обособляется проводкой `Дт 62.ГУ Кт 62.01` (у заказчика — `Дт 60.01 Кт 60.ГУ`) без уменьшения налоговой базы НДС.
2. **Приём давальческого сырья `М-15` (`construction.materials.m15_reported.v1` -> `POST /api/v1/seams/construction/m15-reports`):**
   - Операция `RECEIPT_M15` у подрядчика движет исключительно забалансовый счёт `Дт 003.01 Кт 000.OB` (`0` НДС, `0` выручки); операция `USAGE_REPORT_APPROVED` списывает `Кт 003.02` у подрядчика и синхронно списывает стоимость собственных материалов `Дт 20.01 (08.03) Кт 10.07` у генподрядчика/застройщика.

### 4.2 Ресторанный шов `AiResto <-> AiFina` (`airesto.shift_close.v1` и монитор `<= 3 млрд ₽`)

При закрытии кассовой смены ККТ ФФД 1.2 узел `AiResto` отправляет на `POST /api/v1/seams/airesto/shifts` конверт `airesto.shift_close.v1` (а производственный контур — `resto.kitchen_consumption.v1` и `resto.inventory_sheet.finalized.v1`):

```json
{
  "schema": "airesto.shift_close.v1",
  "shiftUlid": "ext_01JEF9M0N1P2Q3R4S5T6U7V8W9",
  "kktRegNumber": "0000123456054321",
  "fnNumber": "9960440500123456",
  "zReportNumber": 184,
  "closedAt": "2026-06-14T23:58:12Z",
  "economicDate": "2026-06-14",
  "salesCateringOwnMinor": "48500000",
  "salesRetailResaleMinor": "3200000",
  "refunds": [
    {
      "tender": "CARD",
      "origRrn": "616400112233",
      "saleKind": "CATERING_OWN",
      "grossMinor": "150000"
    }
  ],
  "ffd12Settlements": {
    "prepaymentOffset1215Minor": "500000",
    "creditTransfer1216Minor": "0"
  },
  "tenders": {
    "cashMinor": "8550000",
    "cardAcquiringMinor": "30500000",
    "sbpMinor": "12000000"
  },
  "slips": [
    { "kind": "CARD", "terminalId": "T901122", "rrn": "616518992011", "grossMinor": "450000" },
    { "kind": "SBP", "qrcId": "AD10004B8G9M2N4P6Q8R0S2T4U6V8W0X", "grossMinor": "120000" }
  ],
  "ttkConsumptionRef": "vault://sha256/9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
}
```

- **Проводки, ночной разрез смены и сверка `57.03`:** кассовые смены, пересекающие полночь `00:00`, автоматически разрезаются по штампу времени каждого фискального чека; возвраты учитываются структурно в `refunds[]` по способу оплаты, `origRrn` и виду реализации (`CATERING_OWN` vs `RETAIL_RESALE`), а зачёт банкетных депозитов и постоплата отражаются по тегам ФФД 1.2 `1215` (`62.02 -> 62.01`) и `1216`. Наличная выручка проводится `Дт 50.02 Кт 90.01.1`, карты и СБП — `Дт 57.03 Кт 90.01.1` (**КВО `26`**). `AcquiringReconciliationEngine` сводит слипы со счётом `51`, выделяя входной **НДС `22%` (`19.04`)** на комиссию карточного эквайринга (425-ФЗ) и оставляя без НДС банковскую комиссию СБП (пп. 3 п. 3 ст. 149 НК РФ). Разузлованный по ТТК расход ингредиентов списывается партионным движком `FIFO/AVCO` (`Дт 20.01 Кт 10.01`), а инвентаризация кухни проводится через счёт `94` по ФСБУ 28/2023.
- **Счётчик льготы общепита пп. 38 п. 3 ст. 149 НК РФ (`CateringTaxMonitor`):** критерии освобождения оцениваются строго **по итогам предшествующего календарного года** (`Y - 1`):
  1. Совокупный доход ЮЛ/ИП за год `Y - 1` **`<= 300 000 000 000` копеек (`3 млрд ₽`)**;
  2. Доля `salesCateringOwnMinor / totalIncomeMinor >= 70%` (`700_000_000 nano`);
  3. Среднемесячная зарплата по РСВ за `Y - 1` `>=` региональной отраслевой норме Росстата по классу `ОКВЭД 56` из `.atcp` v2.
  Если условия за год `Y - 1` выполнены, льгота по ст. 149 НК РФ сохраняется **до 31 декабря текущего года `Y` включительно** даже при превышении `3 млрд ₽` внутри года `Y` (Письмо Минфина России № 03-07-07/63241), а `GET /api/v1/seams/airesto/tax-delta` планирует переключение тега `1199` ФФД 1.2 с `00:00:00` 1 января года `Y + 1` (на УСН без льготы ст. 149 при пробое порога `20 млн ₽` — с 1-го числа следующего месяца после закрытия смены в `23:59:55`).

### 4.3 Казначейский контракт госконтрактов `44-ФЗ / 223-ФЗ` с `Agelto` (`agelto.igk_contract.v1`)

Тендерная платформа `Agelto` передаёт на `POST /api/v1/seams/agelto/contracts` события жизненного цикла госконтракта и приёмки в ЕИС:

```json
{
  "schema": "agelto.igk_contract.v1",
  "eventKind": "CONTRACT_AWARDED",
  "contractUuid": "01963a80-7c10-7000-8000-778899aabbcc",
  "lawRegime": "FZ_44",
  "eisRegistryNumber": "1770708389326000045",
  "igkCode": "26277070838937701010010045",
  "treasuryAccountMode": "SPECIAL_55_IGK",
  "specialAccountNumber": "40706810400000012345",
  "bankBic": "044525999",
  "contractTotalMinor": "8500000000",
  "advanceTargetMinor": "2550000000",
  "bidSecurityMinor": "170000000",
  "bidSecurityKind": "INDEPENDENT_GUARANTEE_008",
  "allowedExpenseArticles": [
    "DIRECT_MATERIALS",
    "DIRECT_PAYROLL",
    "APPROVED_SUBCONTRACT",
    "TAXES_ON_CONTRACT",
    "BANK_FEES",
    "POST_EIS_PROFIT_SWEEP"
  ]
}
```

1. **Обособление спецсчетов `55.ИГК`, неуникальный индекс `igkCode` и защита `B_0^free`:** банковский счёт открывается на субсчёте **`55.ИГК`** с атрибутом `is_earmarked_igk = true`, а аналитика `igk_code` индексируется неуникальным индексом `(org_id, igk_code)` (так как единый 20/25-значный ИГК проходит сквозным образом по договорам всей цепочки кооперации генподрядчик–субподрядчики). Остаток `55.ИГК` и целевые авансы заказчика **на 100% исключаются** из показателя свободных денег собственника `B_0^free` в `CashGapForecastEngine`.
2. **Барьер целевого расходования и детектор банковской выписки `55.ИГК`:** `CommandBus` (`crates/aifina-treasury`) отклоняет с кодом `422 aifina.treasury.earmarked_igk_violation` любое платёжное поручение со счёта `55.ИГК`, если статья расхода не входит в `allowedExpenseArticles` (включая налоги, РКО банка и перевод прибыли `POST_EIS_PROFIT_SWEEP` строго после полной приёмки в ЕИС), не заполнено поле `22` (`igkCode`/УИН) или предпринята попытка изменить согласованное назначение платежа (`PAYMENT_PURPOSE_MUTATION`). При импорте банковской выписки со счёта `55.ИГК` детектор `IgkStatementComplianceDetector` проверяет все списания, отправленные напрямую через ДБО мимо `AiFina`: при нарушении режима спецсчёта создаётся блокирующий инцидент `IGK_EXTERNAL_VIOLATION` (автопилот разноски и `Hard Close` останавливаются). Затраты по контракту ведутся на `20.01` строго в разрезе `igkCode`, а при приходе `EIS_ACCEPTANCE_SIGNED` код `igkCode` автоматически записывается в строку `8` электронного УПД `5.03`.
