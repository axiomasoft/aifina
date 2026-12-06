# S03.03 — Спецификация `.atcp` v2 (Google CEL & `KsRuleAst`), Управляемых форм 2.0 / `AxiomaIR v2.0`, WIT `aifina-{tax,docs}.wit` и Портов `crates/aifina-ports` (`CryptoProvider`, `libxml2`, ТКС, ЭДО, Банк)

> **Родительский хаб:** [`S03 — Межсистемные контракты, REST/Wire, MCP, .atcp v2 и FinBridge`](../S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust ERP SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Universal Tax Engine `v2/02`**](../v2/02-universal-tax-engine-and-packs.md) · [**Studio 2.0 `v2/03`**](../v2/03-studio-managed-forms-and-3level-sdk.md)
> **Источники истины:** [`DECISIONS.md`](../../DECISIONS.md), [`Кластер 01 (ADR-001..008)`](../../decisions/01-platform-stack-rust-and-3-contours.md), [`Кластер 04 (ADR-025..032)`](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [`Кластер 05 (ADR-033..040)`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [`Кластер 09 (ADR-058..061)`](../../decisions/09-studio-sdk-agentools-and-ai.md).

---

## 1. Спецификация контейнера регуляторного контента `.atcp` v2 (`crates/aifina-tax` + `packs/<iso>`, `v2/02 §4`, `ADR-029`, `ADR-030`)

Подписанный контейнер **Axioma Tax & Compliance Pack v2 (`.atcp`)** загружается универсальным крейтом **`crates/aifina-tax`** (`AtcpLoader`, `BoundedZipReader`, `ParserLimits`, TUF Ed25519 + SHA-256 верификация, таблицы `tax_pack_install`, `regc_package`, `regc_apply_log`, `regc_tuf_state`, `regc_channel_subscription`, **0% странового кода в `aifina-tax`**), полностью заменяя монолитные обновления кода поставкой чистых данных (`Rules-as-Data`, Google CEL предикаты `condition_cel`, рациональные ставки `(rate_num, rate_den)` с явным `RoundingMode` без `DEFAULT`, XSD для `libxml2` в `aifina-parser-sandbox` и шаблоны `Typst 0.15.1`). Страновые данные и алгоритмы РФ изолированы в **`packs/ru`** (`ru.atcp` + `packs/ru.wasm` + `packs/ru/connector`).

### 1.1 Ацикличная физическая структура `.atcp` и внешнего транспортного `.atcp-bundle`, `ParserLimits` и инвариант `P9`

Архив читается потоковым `BoundedZipReader` со следующими жёсткими барьерами до распаковки в память:
1. **Лимиты архива (`ParserLimits`):** сжатый размер `<= 16 MiB` (`16 777 216` байт), распакованный суммарный объём `<= 64 MiB`, число файлов `<= 2048`, максимальная глубина JSON и выражений `<= 24`.
2. **Инвариант `P9` (`Zero Executable Code`):** разрешены исключительно расширения `.json` (канонизированные по `Rfc8785Jcs`), `.xsd` (с физическим запретом `DOCTYPE`, внешних `xs:import schemaLocation="http..."` и `XSLT`), `.typ` (чистые декларативные макеты `Typst 0.15.1` под `PackagePolicy::deny_all()`) и `.ttf`/`.otf` в каталоге `fonts/`. Вхождение любого `.wasm`, `.js`, `.lua`, `.dll`, `.so`, симлинка или пути с `..` немедленно прерывает чтение с ошибкой `ContentPackRejected`.
3. **Разрыв цикла `SHA-256` между `.atcp` и метаданными TUF:** поскольку роль `targets` (`4.targets.json` / `2.targets.ru-*.json`) подписывает криптографический дайджест `SHA-256` готового архива `.atcp`, внутри самого `.atcp` и его `manifest.json` **физически отсутствуют каталог `tuf/` и поле `tufRoleDigests`** (эталонная схема: [`examples/schemas/atcp-v2-manifest.schema.json`](../../examples/schemas/atcp-v2-manifest.schema.json)). Метаданные TUF поставляются в онлайн-репозитории либо во внешнем транспортном контейнере Air-Gap **`.atcp-bundle`**.
4. **Этический закон `INV-REGC-9`:** истечение коммерческой подписки Плоскости B (`regc_channel_subscription.entitlement_until`) останавливает только скачивание будущих релизов `N+1`, но **никогда** не блокирует расчёт налогов, печать или экспорт XML по уже установленным пакетам в `regc_package` (выпущенные декларации помечаются честным флагом `exported_stale_pack = true`).

```text
# 1. Внешний транспортный контейнер Air-Gap (.atcp-bundle): несёт цепочку TUF и неизменяемые .atcp
ru-regcloud-2026-q2.atcp-bundle (ZIP STORE/DEFLATE)
├── bundle_envelope.json                        # RFC 8785 JCS + Ed25519 (exportedAtUtc, bundleId)
├── tuf/                                        # Внешняя цепочка 4 ролей TUF PureEdDSA Ed25519
│   ├── 1.root.json
│   ├── 4.targets.json                          # Подписывает SHA-256 файлов packs/*.atcp!
│   ├── 2.targets.ru-federal.json
│   ├── 18.snapshot.json
│   └── 95.timestamp.json
└── packs/
    ├── ru-federal-2026.20260401.atcp
    └── ru-reg-77-2026.20260401.atcp

# 2. Внутренний ацикличный регуляторный пакет (.atcp, <= 16 MiB, 0 tuf/ внутри!)
ru-federal-2026.20260401.atcp
├── manifest.json                               # RFC 8785 JCS манифест пакета (contentPackVersion: 2)
├── tax_rules/
│   ├── schedules/ndfl_2026.json                # MarginalSchedule (5 ступеней 13..22% + РК/СН 13..15%)
│   ├── schedules/rsv_2026.json                 # SplitBaseSchedule (ЕПБ 2.979M, 1.5 МРОТ = 40 639,50 ₽)
│   ├── schedules/vat_2026.json                 # Ставки 22%, 22/122, 10%, 5%, 7%, 0% (425-ФЗ)
│   └── deductions/standard_ndfl_2026.json      # Вычеты на детей (лимит дохода 450 000 ₽)
├── catalogs/
│   ├── coverage_registry.json                  # Реестр покрытия регионов/ОКТМО (4 состояния TerritoryTaxCoverageState)
│   ├── coa_rsbu_94n.json                       # План счетов 94н + забаланс 001..011 + 000.OB
│   ├── kbk_2026_70n.json                       # 20-значные КБК (ЕНП, НДФЛ ступени, СФР травматизм)
│   ├── kvo_vat_01_61.json                      # Коды видов операций НДС 01..61
│   ├── okved2_msp_4125r.json                   # 54 льготных класса ОКВЭД2 МСП (15% > 1.5 МРОТ)
│   ├── rksn_federal_districts_2026.json        # Федеральный справочник северных районов РК/СН (вкл. Мурманск 51)
│   └── payment_58n_rules.json                  # Правила полей 101..109 Приказа Минфина № 58н
├── calendars/
│   └── ru_prod_tax_2026_2027.json              # Производственный и налоговый календарь (25/28, 3/5, 30.12)
├── schemas/
│   ├── fns/NO_NDS_1_512_00_05_12_01.xsd        # Декларация НДС v5.12 (КНД 1151001)
│   ├── fns/ON_NSCHFDOPPR_1_997_01_05_03.xsd    # УПД v5.03 со строкой 5б
│   ├── fns/ON_NKORSCHFDOPPR_05_02.xsd          # УКД v5.02
│   ├── fns/UT_UVEDISCHSUM_05_03.xsd            # Уведомление ЕНП КНД 1110355 v5.03
│   └── fns/ON_DOCNPNO_05_03.xsd                # Опись по ст. 93 НК РФ КНД 1165086 v5.03
├── forms/
│   └── fns/1151001_5.12/
│       ├── mapping.json                        # Декларативный маппинг SemanticQuery -> XSD узлы
│       └── print_pdf417.json                   # Спецификация машиночитаемого бланка с PDF417
├── ks_rules/
│   ├── fns_1151001_5.12_ks.json                # Тотальный AST КС (critical_refusal + audit_risk_warning)
│   └── fns_1110355_5.03_ks.json                # Блокирующие КС Приказа ФНС № ЕД-7-15/19@
├── templates/typst/                            # Герметичные шаблоны upd_503.typ, ukd_502.typ, invoice_qr.typ
├── fonts/                                      # PT Sans, PT Serif, Liberation Sans
└── golden_tests/                               # Обязательные провенансные тесты для проверки в SAVEPOINT
```

### 1.2 Четырёхролевая модель TUF Ed25519, `TrustedImportClock` (`90d`), 4-случайная матрица версий и раздельные экраны совместимости

| Роль TUF | Алгоритм | Срок действия (`expires`) | Порог и хранение ключей | Защищаемая угроза и таблицы `regc_tuf_state` |
|---|---|---|---|---|
| `root` | PureEdDSA `Ed25519` | `365` дней | `2-of-3` офлайн на аппаратных `YubiKey 5 FIPS` (CTO, CEO, сейф) | Компрометация корневого доверия; ротация `N -> N+1` без переустановки |
| `targets` + `targets/ru-*` | PureEdDSA `Ed25519` | `90` дней | `1-of-2` (M1, при 2 `APPROVE` в `regcloud_hitl_review`) -> `2-of-3` (M2) на `YubiKey` | Подмена ставок НДС/КБК/XSD при взломе облачного CI-сервера |
| `snapshot` | PureEdDSA `Ed25519` | `14` дней | `1-of-1` онлайн Cloud KMS / HSM | Mix-and-match атака несовместимых версий `federal_base` и `regional_overlay` |
| `timestamp` | PureEdDSA `Ed25519` | `3` дня (`72 ч`) | `1-of-1` онлайн Cloud KMS / HSM | Freeze-атака (удержание клиента на устаревшем релизе при открытой сети) |

1. **Доверенные часы импорта `TrustedImportClock` для закрытых контуров (`Air-Gap`):**
   - `MonotonicClockGuard` хранит персистентный монотонный ориентир `max_observed_utc = max(os_utc_now, regc_tuf_state.verified_at, fin_journal_entry.max_posted_at, lic_state.monotonic_clock_anchor, bundle_envelope.exportedAtUtc)` и отвергает импорт при сдвиге системных часов назад (`403 aifina.license.clock_rollback_detected`);
   - Внутри `.atcp-bundle` короткоживущие роли `timestamp` (`3 дн.`) и `snapshot` (`14 дн.`) проверяются на момент подписанной метки выгрузки `bundle_envelope.exportedAtUtc`, а транспортное окно доставки с флешки/диска ограничено **`90` календарными сутками** (`0 <= max_observed_utc - exportedAtUtc <= 90 days`, согласовано со сроком жизни `targets/ru-*`);
   - В шапке налогового рабочего места и при экспорте деклараций постоянно отображается честный информационный баннер **`«Проверено <дата>»`** (дата последней верификации пакета / `exportedAtUtc` и версия `.atcp`), чтобы главбух на изолированном заводе видел точную актуальность нормативной базы.
2. **Четырёхслучайная матрица установки версий `.atcp` по паре `(packId, channel)`:**
   - `incoming.version < installed.version` -> **жёсткий отказ защиты от отката** (`422 aifina.regcontent.pack_rejected`, `ERR_ATCP_ROLLBACK_FORBIDDEN`);
   - `incoming.version == installed.version` **И** `incoming.manifestSha256 == installed.manifest_hash` -> идемпотентный повтор **`noopAlreadyInstalled`** (`200 OK`, `0` записей в БД);
   - `incoming.version == installed.version` **И** `incoming.manifestSha256 != installed.manifest_hash` -> **блокирующий конфликт целостности `409 ERR_ATCP_VERSION_HASH_CONFLICT`** (запрет перевыпуска изменённого архива под старым номером версии);
   - `incoming.version > installed.version` -> транзакционный прогон внутри **`SAVEPOINT sp_atcp_apply`** (проверка `minSdkVersion`, проверка диапазона `parentBaseVersionRange` для оверлея, распаковка `BoundedZipReader` и исполнение встроенных `golden_tests`; фиксация только при `golden_passed == true`, иначе `ROLLBACK TO SAVEPOINT`).
3. **Раздельные проверки и UI-экраны совместимости для `.atcp`, `.aup` и `.axlic`:**
   - **`.atcp` / `.atcp-bundle` (нормативный контент):** сверяет `manifest.minSdkVersion <= currentSdkVersion`; при `minSdkVersion > currentSdkVersion` возвращает `422 aifina.regcontent.sdk_upgrade_required` и показывает неразрушающий экран «Требуется обновление приложения `.aup` до версии `>= minSdkVersion`», сохраняя 100% работоспособность уже установленных пакетов `.atcp`;
   - **`.aup` (обновление бинарного ядра `Slot A / Slot B`):** проверяет платформенный target triple ОС/CPU, подпись TUF релиза, прямую совместимость миграций БД и 30-секундную пробу `KernelReadiness` с автооткатом на `Slot A` при сбое;
   - **`.axlic` (конверт лицензии `AxiomaEntitlementEnvelope v1`):** проверяет `envelopeVersion == 1`, подпись Ed25519 по `keyId`, привязку `planeAInstance.instanceId` / `3/5` железа и монотонность `payload.envelopeSeq` независимо от версий `.atcp` и `.aup`.

### 1.3 Манифест `federal_base` + `regional_overlay` (`manifest.json`), `parentBaseVersionRange` и `revocationAdvisory`

Региональный пакет `ru-reg-{regionCode}-{year}` обязан явно указывать диапазон совместимых версий базового федерального пакета **`parentBaseVersionRange`** (например `">=2026.4.0 <2027.0.0"`) при `parentBasePackId` и может заполнять **только** открытые слоты `extensionSlots` (попытка переопределить федеральную ставку НДС `22%` или XSD-схему отклоняется `PayloadValidator`). Для отзыва ошибочных прошлых выпусков законодательства без удаления истории поддерживается опциональный блок **`revocationAdvisory`** (`remediationAction`: `RECOMPUTE_OPEN_DRAFTS_ONLY` | `STAGE_AMENDED_RETURN_AND_ALERT` | `INFO_PROVENANCE_ONLY`):

```json
{
  "schema": "axioma.regcontent.atcp.manifest.v2",
  "contentPackVersion": 2,
  "packId": "ru-federal-2026",
  "packKind": "federal_base",
  "jurisdiction": "RU",
  "channel": "stable",
  "version": "2026.4.1",
  "minSdkVersion": "0.2.0",
  "publishedAt": "2026-03-25T12:00:00Z",
  "effectiveRange": { "validFrom": "2026-01-01", "validTo": "2027-01-01" },
  "extensionSlots": [
    "usn.regional_reduced_rates_art346_20",
    "psn.regional_potential_income",
    "property_tax.regional_cadastre_rates",
    "transport_land.municipal_rates_oktmo",
    "tourist_tax.municipal_rates",
    "catering_art149.rosstat_okved56_monthly_wage",
    "fssp_art99.regional_subsistence_minimum",
    "payroll.regional_rk_sn_coefficients"
  ],
  "relocationQuarantineYears": 3,
  "parserLimits": {
    "maxCompressedBytes": 16777216,
    "maxUnpackedBytes": 67108864,
    "maxFiles": 2048,
    "maxAstDepth": 24,
    "executableCodeForbiddenP9": true
  },
  "revocationAdvisory": {
    "revokesVersions": ["2026.4.0"],
    "reasonRu": "Уточнение кода ОКТМО в справочнике муниципальных образований",
    "affectedSlotOrFormIds": ["transport_land.municipal_rates_oktmo"],
    "remediationAction": "RECOMPUTE_OPEN_DRAFTS_ONLY"
  },
  "cleanRoomProvenance": {
    "govSourcesOnlyArt1259Gk": true,
    "shadowPolygonProfilesRun": 500,
    "hitlQueueTier": "QUEUE_A_DUAL_AUDITOR"
  },
  "files": [
    {
      "path": "catalogs/coverage_registry.json",
      "layer": "L2_CATALOGS_CALENDARS",
      "sha256": "84e6f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0",
      "bytes": 12288
    },
    {
      "path": "tax_rules/schedules/vat_2026.json",
      "layer": "L1_TAX_SCHEDULES",
      "sha256": "ced5210e7aca9d71ce05bcd653c1805be8170c775231cabc36515c89dfff6234",
      "bytes": 4120
    }
  ]
}
```

### 1.3a Четырёхстатусная модель территориального покрытия налогов `TerritoryTaxCoverageState` (`catalogs/coverage_registry.json`)

Чтобы исключить тихую подстановку максимальной федеральной ставки при отсутствии регионального/муниципального закона или наоборот — пропуск минимального туристического налога при нулевой ставке муниципалитета, файл `catalogs/coverage_registry.json` задаёт для каждой пары `(taxSlot, regionOrOktmo, period)` ровно одно из **4 детерминированных состояний `TerritoryTaxCoverageState`**:

| Статус `TerritoryTaxCoverageState` | Юридический смысл провенанса | Поведение налогового вычислителя `crates/aifina-tax` |
|---|---|---|
| `VERIFIED_NOT_INTRODUCED` | Проверено по официальному перечню НПА: налог (например, туристический гл. 33.1 НК РФ или торговый сбор) в данном муниципалитете/регионе **не введён** | Детерминированный расчёт `0` коп. без формирования декларации и без предупреждений |
| `VERIFIED_RATE_ACTIVE` | Подтверждена действующая ставка и шкала (включая федеральный справочник северных районов РК/СН в `ru-federal-2026.atcp` и муниципальные ставки туристического налога) | Штатный расчёт; для туристического налога по **п. 1 ст. 418.7 НК РФ** даже при установленной ставке `0%` или малой базе императивно применяется минимальный налог **`0% -> 100 ₽/сутки`** (`max(round(base * rate), 10000 * суток)`) |
| `CONDITIONAL_EXEMPTION` | Пониженная региональная ставка УСН (ст. 346.20 НК РФ / № 4176-р) или льгота действует при выполнении условий доли ОКВЭД2, численности, ЗП и 3-летнего карантина переезда п. 2 ст. 346.21 НК РФ | Автопроверка всех предикатов в `tax_calc_step`; при невыполнении условий — прозрачный переход на базовую ставку с объяснением в трассе |
| `UNVERIFIED_NO_PACK_COVERAGE` | Для региона/ОКТМО плательщика не установлен соответствующий `regional_overlay` `.atcp` или срез муниципалитета ещё не верифицирован | **Fail-closed отказ `422 aifina.tax.unverified_territory_coverage`** с запросом установки `ru-reg-{code}-{year}.atcp` (тихий fallback запрещён!) |

### 1.4 Схемы таблиц ставок, вычетов, КБК и декларативного XSD-маппинга

1. **Таблицы шкал ставок (`tax_rules/schedules/*.json`):** все пороги хранятся в целых копейках `i64` строками, ставки в `aifina-tax` — строго точными рациональными дробями `(rate_num, rate_den)` (`22/100`, `22/122`, `5/105`, `7/107`, `den > 0`) с **явным `rounding_mode` без `DEFAULT`** (`HALF_UP | HALF_EVEN | FLOOR | CEIL | WHOLE_UNIT_HALF_UP`) и предикатом **`condition_cel`** (Google CEL `cel-interpreter`, non-Turing-complete); `rateNano` (`10^9`) допускается для общих долей и коэффициентов:
   - `MarginalSchedule` (НДФЛ 2026+): массив ступеней `[{"upToMinor": "240000000", "rateNano": "130000000", "kbk": "18210102010011000110"}, {"upToMinor": "500000000", "rateNano": "150000000", "kbk": "18210102080011000110"}, ...]` до `22%` (`> 50 млн ₽`), отдельно 2-ступенчатая шкала РК/СН (`13%` до `5 млн ₽` / `15%` свыше, выделение доли среднего заработка код `2006`).
   - `SplitBaseSchedule` (РСВ МСП по перечню № 4125-р): `monthlySliceThresholdMinor = "4063950"` (`1.5 × МРОТ 27 093 ₽`), `annualCapMinor = "297900000"` (`2 979 000 ₽`), тарифы `300000000` (`30%` в пределах `1.5 МРОТ`) и `150000000` (`15%` свыше в пределах ЕПБ).
2. **Декларативный мультифайловый XSD-маппинг строк деклараций (`forms/{agency}/{knd}_{vers}/mapping.json`, эталон: [`examples/schemas/atcp-v2-xsd-mapping.schema.json`](../../examples/schemas/atcp-v2-xsd-mapping.schema.json)):** поддерживает как однофайловые расчёты (`1110355`, `1152017`, `1151111`, `1151100`), так и мультифайловые пакеты `files[]` декларации по НДС `1151001` v5.12 (`MAIN_NO_NDS` + `BOOK_8_PURCHASES` + `BOOK_9_SALES` + опциональные доп. листы `ADD_SHEET_81`/`ADD_SHEET_91` с признаком актуальности `priznSvedSource` по `base_snapshot_id` для уточнённых деклараций):

```json
{
  "schema": "axioma.regcontent.xsd_mapping.v2",
  "formKnd": "1151001",
  "formatVersion": "5.12",
  "encoding": "windows-1251",
  "files": [
    {
      "fileRole": "MAIN_NO_NDS",
      "xsdPath": "schemas/fns/NO_NDS_1_512_00_05_12_01.xsd",
      "xsdSha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
      "fileIdTemplate": "NO_NDS.1_{ifnsCode}_{ifnsCode}_{inn}{kpp}_{yyyymmdd}_{uuidv4}",
      "sections": [
        {
          "sectionId": "R3",
          "xmlPath": "/Файл/Документ/НДС/СумНалПред/Раздел3",
          "cells": [
            {
              "lineCode": "010_gr3",
              "xmlTargetKind": "attribute",
              "xmlTarget": "НалБаза22",
              "sourceKind": "semantic_metric",
              "sourceRef": "tax.vat.sales_base_22",
              "unitScale": "FULL_RUB_HALF_UP",
              "gnivcType": "N(15)"
            },
            {
              "lineCode": "010_gr5",
              "xmlTargetKind": "attribute",
              "xmlTarget": "СумНал22",
              "sourceKind": "semantic_metric",
              "sourceRef": "tax.vat.sales_tax_22",
              "unitScale": "FULL_RUB_HALF_UP",
              "gnivcType": "N(15)"
            }
          ]
        }
      ]
    },
    {
      "fileRole": "BOOK_9_SALES",
      "xsdPath": "schemas/fns/NO_NDS.9_1_519_00_05_12_01.xsd",
      "xsdSha256": "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90",
      "fileIdTemplate": "NO_NDS.9_{ifnsCode}_{ifnsCode}_{inn}{kpp}_{yyyymmdd}_{uuidv4}",
      "priznSvedSource": "tax.vat.book9_prizn_sved",
      "emitWhenRowsNonEmpty": "tax.vat.sales_book_rows",
      "sections": [
        {
          "sectionId": "R9_LINE",
          "xmlPath": "/Файл/Документ/КнигаПрод/КнПродСтр",
          "repeatOver": "tax.vat.sales_book_rows",
          "cells": [
            {
              "lineCode": "gr2_kvo",
              "xmlTargetKind": "element",
              "xmlTarget": "КодВидОпер",
              "sourceKind": "row_field",
              "sourceRef": "kvoCode"
            },
            {
              "lineCode": "gr11a_adv_sf",
              "xmlTargetKind": "element",
              "xmlTarget": "СвПродПер/НомСчФПродАв",
              "sourceKind": "row_field",
              "sourceRef": "line5bAdvanceSfNo"
            },
            {
              "lineCode": "gr14_base22",
              "xmlTargetKind": "attribute",
              "xmlTarget": "СтоимПродСФБезНДС22",
              "sourceKind": "row_field",
              "sourceRef": "netMinor",
              "unitScale": "KOPECKS_DEC2",
              "gnivcType": "N(19.2)"
            }
          ]
        }
      ]
    }
  ]
}
```

### 1.5 Google CEL (`cel-interpreter`) и тотальный AST контрольных соотношений `KsRuleAst` (0 Тьюринг-полноты)

В `crates/aifina-tax` предикаты налоговых правил (`tax_rule.condition_cel`) и декларативные контрольные соотношения (`control_ratios.json`, [`v2/02 §4.1`](../v2/02-universal-tax-engine-and-packs.md)) исполняются детерминированным, свободным от побочных эффектов движком **Google CEL (`cel-interpreter`)** в сочетании с конечным AST `KsRuleAst` (без циклов/рекурсии, на 100% согласованным с [`examples/schemas/atcp-v2-xsd-mapping.schema.json`](../../examples/schemas/atcp-v2-xsd-mapping.schema.json)). XSD-проверка сгенерированных XML-файлов выполняется тонкой обёрткой `<= 200 LOC` над **`libxml2`** (`XML_PARSE_NONET`, запрет `NOENT`/`DTDLOAD`/`<!DOCTYPE>`, `encoding_rs` `windows-1251 -> UTF-8`) строго внутри **`crates/aifina-parser-sandbox`** (+ CI shadow-сверка на `uppsala >= 0.12.1`). Все денежные узлы `ValueExpr` вычисляются в **единой шкале целых копеек `i64`**: ячейка с `unitScale: "FULL_RUB_HALF_UP"` нормализуется как `round_half_up(minor, 100) * 100` (`1 000 ₽ -> 100000` коп.), а `KOPECKS_DEC2` остаётся в точных копейках (`1 000,40 ₽ -> 100040` коп.), что исключает `100`-кратную ошибку размерности при сверке Раздела 3 с Разделами 8/9:

```ebnf
KsRuleSet      ::= "{" '"schema":"axioma.regcontent.ks_rules.v2",' '"formKnd":' String "," '"rules":' "[" KsRule ("," KsRule)* "]" "}" ;
KsRule         ::= "{" '"ksId":' String "," '"normRef":' String ","
                       '"severity":' Severity "," '"when":' BoolExpr ","
                       '"assert":' BoolExpr "," '"toleranceMinor":' IntString ","
                       '"messageRu":' String "}" ;
Severity       ::= '"critical_refusal"' | '"audit_risk_warning"' ;

BoolExpr       ::= ConstBool
                 | CompareExpr
                 | '{"op":"and","args":[' BoolExpr ("," BoolExpr)+ ']}'
                 | '{"op":"or","args":[' BoolExpr ("," BoolExpr)+ ']}'
                 | '{"op":"not","arg":' BoolExpr '}'
                 | InSetExpr
                 | DocflowExists
                 | ForEachRow
                 | ForEachGroup ;

ConstBool      ::= '{"op":"const_bool","value":' ('true'|'false') '}' ;
CompareExpr    ::= '{"op":' ('"eq"'|'"ne"'|'"lt"'|'"le"'|'"gt"'|'"ge"') ',"left":' ValueExpr ',"right":' ValueExpr '}' ;
InSetExpr      ::= '{"op":"in_set","expr":' ValueExpr ',"values":[' String ("," String)* ']}' ;
ForEachRow     ::= '{"op":"for_each_row","collection":' String (',"where":' BoolExpr)? ',"assert":' BoolExpr '}' ;
ForEachGroup   ::= '{"op":"for_each_group","collection":' String ',"groupBy":[' String ("," String)* '],"assert":' BoolExpr '}' ;

ValueExpr      ::= '{"op":"const_minor","value":' IntString '}'
                 | '{"op":"const_str","value":' String '}'
                 | '{"op":' ('"add"'|'"sub"') ',"left":' ValueExpr ',"right":' ValueExpr '}'
                 | '{"op":"mul_ratio","arg":' ValueExpr ',"num":' Int ',"den":' PositiveInt (',"rounding":' ('"HALF_UP"'|'"FLOOR"'|'"TRUNC"'))? '}'
                 | '{"op":"abs","arg":' ValueExpr '}'
                 | CellLookup | PeerCellLookup | SumRows | RowField | GroupSum
                 | PrevPeriodCell | PeriodShiftCell | PeriodMapExpr | CatalogLookup ;

CellLookup      ::= '{"op":"cell","section":' String ',"line":' String '}' ;
PeerCellLookup  ::= '{"op":"peer_cell","knd":' String ',"periodKeyExpr":' ValueExpr ',"section":' String ',"line":' String '}' ;
SumRows         ::= '{"op":"sum_rows","collection":' String ',"field":' String (',"whereKvoIn":[' String* ']')? (',"whereRateCodeIn":[' String* ']')? '}' ;
RowField        ::= '{"op":"row_field","field":' String '}' ;
GroupSum        ::= '{"op":"group_sum","field":' String '}' ;
PrevPeriodCell  ::= '{"op":"prev_period","offsetQuarters":' ('1'..'12') ',"section":' String ',"line":' String '}' ;
PeriodShiftCell ::= '{"op":"period_shift","grain":' ('"M"'|'"Q"'|'"Y"') ',"offset":' ('1'..'12') ',"section":' String ',"line":' String '}' ;
PeriodMapExpr   ::= '{"op":"period_map","mapping":' ('"ens_window_to_rsv_period"'|'"ens_window_to_ndfl_quarter"'|'"month_to_quarter"') ',"arg":' ValueExpr '}' ;
CatalogLookup   ::= '{"op":"catalog_lookup","catalog":' ('"kbk"'|'"oktmo"'|'"kvo"'|'"okved_msp"'|'"rate_code"'|'"mrot"'|'"key_rate_cbr"') ',"keyExpr":' ValueExpr ',"attr":' String '}' ;
DocflowExists   ::= '{"op":"docflow_exists","knd":' String ',"periodKeyExpr":' ValueExpr ',"states":[' String ("," String)* ']}' ;
```

- **`severity = "critical_refusal"`** (Приказы ФНС № ЕД-7-3/164@ и № ЕД-7-15/19@, например подача `КНД 1110355` после сдачи декларации по `docflow_exists` или за 3-й месяц квартала РСВ `21/03`): физически блокирует вызов `TaxSubmissionPort` кодом `422 aifina.tax.ks_critical_refusal`.
- **`severity = "audit_risk_warning"`** (Письмо ФНС № СД-36-3/1314@, например доля вычетов НДС свыше безопасного регионального порога при базовой ставке `22%`): требует от главбуха заполнения `overrideReason` с привязкой к проводкам drill-down.

---

## 2. Управляемые формы 2.0 (`crates/aifina-studio`), `AxiomaIR v2.0` и WIT-контракты `contracts/wit/aifina-{tax,docs}.wit` (`Wasmtime >= 49.0.3 / 51.x`, `v2/03`)

### 2.1 Управляемые формы 2.0 (`UiSchemaV2`) и девять канонических примитивов `AxiomaIR v2.0` (`crates/aifina-studio`)

Толстое Rust-ядро **`crates/aifina-studio`** владеет 100% метаданных, прав, валидаций и **renderer-agnostic JSON-схем Управляемых форм 2.0 (`UiSchemaV2` / `FormSchema` Rust Builder API + `studio/*.aifina.yaml`, [`v2/03 §2`](../v2/03-studio-managed-forms-and-3level-sdk.md))**, которые без единой строчки бизнес-логики отрисовываются обоими тонкими клиентами — **`apps/aifina-client` (Thin Flutter Native Desktop & Mobile)** и **`apps/aifina-web` (Thin React 19 / TS Web)** с двухуровневой защитой каталога (`allowedParents` / `allowedChildren` -> `UNALLOWED_PARENT` / `UNALLOWED_CHILD`).

Три нерушимых запрета расширяемости: `0` monkey-patching ядра (`0 ALTER TABLE` системных таблиц — расширения живут в `cst_record` + **`cst_module_link`**), `0` XPath-патчинга чужих форм (строго именованные семантические слоты `doc.<type>.header.right`, `doc.<type>.tabs`, `doc.<type>.footer.summary`, `nav.sidebar.after`, `dashboard.top`), `0` `last writer wins` (хуки исполняются по `(priority ASC, extension_id ASC)` и возвращают композируемую `PostingDelta`).

Типы `AxiomaIrNode` в Rust (эталон схемы: [`examples/schemas/axioma-ir-v2.schema.json`](../../examples/schemas/axioma-ir-v2.schema.json), `storageTier: zero_ddl_cst | dual_write_promoting | plugin_physical`) обеспечивают 100% обратимый обмен между визуальным холстом `Studio`, `aifina-dev-mcp` и `crates/aifina-cli` (`aifina check --json <= 2 с`). Публикация требует криптографической квитанции **`publishGates.attestation`** (`{verifierId, bundleAstSha256, verifiedAt, signatureEd25519}`), а при промоушене `cst_* -> plg_*` имя физической таблицы выводится из неизменяемого `irUid` по формуле **`^plg_[a-z0-9_]{1,46}_[0-9a-f]{8}$`** (`<= 63` байт `NAMEDATALEN` PG 19):

| № | Примитив `AxiomaIrNode` | Назначение и ключевые свойства JCS-схемы | Физическая проекция (`cst_record` / `cst_module_link` vs `plg_<short>_<uid8>`) |
|---|---|---|---|
| 1 | `CatalogSpec` | Справочник (`irUid`, `key`, `temporalMode: none \| effective_dated_scd2`, `codePolicy`, `hierarchyMode`, `fields`, `crudPerms`) | Строки в `cst_record` или таблица `plg_<short>_<uid8>` |
| 2 | `DocumentSpec` | Первичный документ (`irUid`, `key`, `numeratorPolicy`, `threeDatesMode`, `headerFields`, `lineCollections`, `postingRules`, `hooks`, `typstTemplates`) | Строки в `cst_record` + `cst_module_link` + `doc_document` или `plg_<short>_<uid8>` |
| 3 | `LineCollectionSpec` | Табличная часть документа (`irUid`, `key`, `maxRows`, `fields`, `totalsCheckedMinor`) — изолируется против fan-out | Строки в `cst_record` / `cst_lines` или `plg_<short>_<uid8>` |
| 4 | `FieldSpec` | Типизированный реквизит (`irUid`, `key`, `kind: text \| int64 \| money_minor \| qty_scaled_11 \| rate_nano \| iso_date \| utc_timestamp \| bool \| enum_code \| ref_ulid`, `ref: {targetKind, targetModule, targetKey, onDelete: "restrict"}`, `readOnly`, `indexed`, `isSensitive`, `defaultExpr`) | `cst_record.data_json` / `cst_module_link` с `CREATE INDEX CONCURRENTLY` (`kind == "ref_ulid" <=> ref != null`) |
| 5 | `RegisterSpec` | Регистр накопления (`irUid`, `key`, `registerKind: balances \| turnovers`, `dimensions`, `resources`, `checkpointGrain: month`) | `cst_reg_movements` или таблицы `plg_<short>_<uid8>` |
| 6 | `UiFormPageSpec` (`UiSchemaV2`) | Экран Управляемых форм 2.0 (`AfPage`, `AfForm`, `AfDataGrid`, `AfReportSkd`, `AfWebViewSlot`, `<= 9` разделов, `<= 1` `primary` action, проверка `allowedParents`/`allowedChildren`) | Единый JSON-контракт `UiSchemaV2` для `apps/aifina-client` (Flutter Native) и `apps/aifina-web` (React 19) |
| 7 | `SemanticReportSpec` | Аналитический отчёт СКД 2.0 (`irUid`, `key`, `queryAst`, `pivotLayout`, `drilldownTarget`) под защитой `MandatorySecurityRewriter` | Регистрация в `aifina-analytics` `SemanticQuery` (PG 19 `ROLLUP/CUBE`) |
| 8 | `ScenarioSpec` | Многошаговая сага `ScenarioRunner` (`irUid`, `key`, `compensationPeriodPolicy: same_or_next_open_period`, `steps[<=64]` с `stepSemantics: compensable \| pivot \| retriable`, запрет `ai_forbidden`) | Исполнение в `crates/aifina-api` (`agt_scenario_runs`) |
| 9 | `DeclarativePostingRule` | Декларативный шаблон проводки (`irUid`, `bookCode`, счета `debitAccount`/`creditAccount`, `amountMinorExpr` CEL, `nuPolicy`, явный `roundingMode`, `reconBridgeCode`, `taxDiffCode`, `dimensions`) | Проверка `GL Balance Gate` (`ΣДт == ΣКт`) до публикации |

Узлы продвинутой кодовой логики отражаются внутри `DocumentSpec.hooks` неизменяемой ссылкой `ProCodeHookRef {hookUid, rustSymbol, wasmExport, sha256Wasm, savepointRequired: true, maxFuel: 10000000, maxMemoryMiB: 16, epochTimeoutMs: 15, timeoutOutcome: "INFRA_RETRYABLE"}` и отображаются в `Studio` как защищённые от перезаписи блоки.

### 2.2 Реестр идентичности `ir_keys.json` (`IrKeyLedger`)

Секция `keyLedger` (`ir_keys.json`) хранит биективное отображение **100% `UUIDv7` узлов бандла** (всех 13 видов `kind`, включая `posting_rule`, `hook` и `line_collection`) на текущие программные имена в Rust / Studio YAML, устраняя потерю колонок при рефакторинге:

```json
{
  "schema": "axioma.ir.keys.v2",
  "moduleKey": "acme.fleet",
  "entries": {
    "01963a90-1100-7000-8000-000000000001": { "kind": "catalog", "symbol": "vehicle", "state": "dual_write_promoting", "physicalTableName": "plg_acme_fleet_vehicle_00000001" },
    "01963a90-1100-7000-8000-000000000002": { "kind": "field", "parentUid": "01963a90-1100-7000-8000-000000000001", "symbol": "plate_no", "state": "active" },
    "01963a90-1100-7000-8000-000000000003": { "kind": "field", "parentUid": "01963a90-1100-7000-8000-000000000001", "symbol": "legacy_dispatcher_note", "state": "deprecated_readonly" },
    "01963a90-1100-7000-8000-000000000008": { "kind": "posting_rule", "parentUid": "01963a90-1100-7000-8000-000000000004", "symbol": "post_fuel_writeoff_rsbu", "state": "active" }
  }
}
```

- **Неизменность `kind`:** смена `kind` у ранее зарегистрированного `UUIDv7` (например, превращение `field` в `catalog`) жёстко запрещена валидатором IR.
- Смена `symbol` при неизменном `UUIDv7` и `kind` -> миграция переименования метаданных без потери данных и без переименования физической таблицы `plg_*`.
- Жизненный цикл `state`: `active -> dual_write_promoting -> deprecated_readonly (`readOnly: true` при наличии ссылок `is_posted_lock = 1`) -> retired_tombstone` (запрет разрушительного `DROP COLUMN`).

### 2.3 Версионированные WIT-контракты `contracts/wit/aifina-tax.wit` и `contracts/wit/aifina-docs.wit` (`Wasmtime >= 49.0.3 / 51.x`, WASI 0.2 sync)

В `crates/aifina-wasm-host` (`Wasmtime >= 49.0.3 / 51.x`, AOT `.cwasm`, `component::InstancePre`, `PoolingAllocationConfig`, `memory_init_cow(true)`, `cranelift_nan_canonicalization(true)`, `relaxed_simd(false)`, **запрет WASI Preview 0/1**, **0 I/O в транзакции**) поддерживаются два версионированных WIT-контракта с **batch prefetch** (0 N+1 коллбэков к хосту!):
- Языки разработки WASM-хуков: **Rust (`wasm32-wasip2`, Tier-1)** и **TypeScript/JS через Javy dynamic linking** (общий QuickJS-модуль в ядре, `1–16 КБ`). **`componentize-js` и `componentize-py` запрещены** для микрохуков!
- **Квоты на каждый `Store`:** `max_fuel <= 10_000_000`, `max_memory_bytes <= 16_777_216` (`16 MiB`; до `64 MiB` для пакетных процедур `aifina:tax`), `epoch_interruption <= 15 мс` (`timeoutOutcome = "INFRA_RETRYABLE"`), исполнение строго внутри `SAVEPOINT sp_module_hook` БД.

```wit
// 1. contracts/wit/aifina-tax.wit (v2/02 §4.2 — страновые алгоритмы packs/ru.wasm, packs/ae.wasm)
package aifina:tax@1.0.0;

interface types {
    record money { minor: s64, currency: string }
    record rational-rate { num: s64, den: s64 }
    record tag-aggregate { tag-code: string, total-minor: s64 }
    record ledger-delta {
        entry-kind: string,
        sign: s8,
        base-minor: s64,
        tax-minor: s64,
        gl-account-code: option<string>,
        tags: list<tuple<string, s8>>,
        metadata-json: string,
    }
    record return-output {
        form-code: string,
        payload-format: string,
        payload-bytes: list<u8>,
        boxes: list<tag-aggregate>,
    }
}

world country-tax-pack {
    use types.{ledger-delta, return-output, tag-aggregate};
    /// Чистая периодическая процедура с batch prefetch (РФ: ЕНС 7 очередей/пени, КУДиР, ст.170 5%, ПБУ 18/02 №121н)
    export run-period-procedure: func(procedure-code: string, batch-snapshot-jcs: string) -> result<list<ledger-delta>, string>;
    /// Сборка регуляторного XML/UBL (РФ: КНД 1151001 с разд. 8-9; ОАЭ: PINT AE; РК: Ф300)
    export compile-return: func(form-code: string, period: string, boxes: list<tag-aggregate>, batch-snapshot-jcs: string) -> result<return-output, string>;
}
```

```wit
// 2. contracts/wit/aifina-docs.wit (v2/03 §3.1 — Level 2A хуки проведения документов)
package aifina:docs@1.0.0;

interface posting {
    record money { minor: s64, currency: string }
    record entry-line {
        side: string,              // "DEBIT" | "CREDIT"
        account-code: string,
        amount: money,
        dims: list<tuple<string, string>>,
    }
    record doc-event {
        doc-id: string,            // "doc_01J..."
        doc-type: string,
        org-id: string,            // "org_01J..."
        party-id: option<string>,  // "pty_01J..."
        economic-date: string,     // "YYYY-MM-DD"
        total-amount: money,
        tags: list<tuple<string, string>>,
        ext-json: string,          // Канонический JCS полей Studio / cst_module_link
        org-settings-jcs: string,  // Батч нужных настроек организации (0 N+1!)
    }
    record posting-error {
        code: string,              // "aifina.ext.<reason>"
        detail: string,
        hint: string,              // Точная инструкция исправления для пользователя и ИИ
    }
    record posting-delta {
        entries: list<entry-line>,
        warnings: list<string>,
    }
}

world doc-posting-hook {
    use posting.{doc-event, posting-delta, posting-error};
    export before-post: func(ev: doc-event) -> result<_, posting-error>;
    export on-post: func(ev: doc-event) -> result<posting-delta, posting-error>;
}
```

---

## 3. Спецификация чистых Rust-портов `crates/aifina-ports` (`0` `axum`/`sqlx`/`rusqlite`/`tokio`, `#![forbid(unsafe_code)]`)

Крейт **`crates/aifina-ports`** (Слой 0, [`v2/01 §5`](../v2/01-rust-erp-sdk-structure-naming-and-pins.md)) не имеет зависимостей от `axum`, `sqlx`, `rusqlite` или `tokio` и определяет 10 доменно-инфраструктурных портов (`GostSignerPort` поверх `CryptoProvider`, `TaxSubmissionPort`, `EdoProviderPort`, `BankConnectorPort`, `FileCustodyPort`, `DocumentRenderPort`, `TabularParserPort`, `OcrPort`, `EntitlementPort`, `EgressPort` + `XsdValidator` и `UiSchemaProvider`). Все внешние юридические и банковские отправки исполняются асинхронно через Outbox и **строго требуют `HumanActorProof`**.

```mermaid
flowchart TB
    subgraph Domain["Доменные крейты crates/aifina-rs (0 прямого сетевого IO в TX)"]
        D_EDO["crates/aifina-docs + packs/ru/connector (УПД 5.03, УКД 5.02, ЭТрН, УС 1999..3999)"]
        D_TAX["crates/aifina-tax + packs/ru (Декларации, ЕНС 68.90, Требования ст. 88/93)"]
        D_BANK["crates/aifina-treasury (51/57.03, Приказ 58н, Money Execution Ban, 0 auto-debit)"]
    end

    subgraph Ports["Чистые Rust-порты crates/aifina-ports (HumanActorProof)"]
        P1["EdoProviderPort"]
        P2["TaxSubmissionPort"]
        P3["GostSignerPort / CryptoProvider"]
        P4["BankConnectorPort"]
    end

    subgraph Adapters["Адаптеры 3 контуров (поверх Proxyma, Vaulter, aifina-crypto-gost и aifina-parser-sandbox)"]
        A1["DiadocAdapter (V8) / SabyAdapter (4-tuple) / EpdAdapter / OfflineZipEdo"]
        A2["AstralPlatformAdapter / KonturExternAdapter / StandaloneXmlPdf417Adapter"]
        A3["КриптоПро libcades/DSS + cryptoki >=0.12.1 + RustCrypto (cms/x509-cert/der/streebog) + OpenSSL 3.5 CI"]
        A4["TBank / Sber mTLS ГОСТ / Alfa / Tochka / Vtb / Modulbank / CbrFapi / Offline1cIso20022"]
    end

    D_EDO --> P1 & P3
    D_TAX --> P2 & P3
    D_BANK --> P4
    P1 --> A1
    P2 --> A2
    P3 --> A3
    P4 --> A4
```

### 3.1 Порт 1: `EdoProviderPort` (Мультиоператорный ЮЗЭДО и ГИС ЭПД, `ADR-034`)

```rust
// crates/aifina-ports/src/edo.rs (#![forbid(unsafe_code)])
pub trait EdoProviderPort: Send + Sync {
    /// Префлайт маршрутизации и роуминга по party_identifier (2BM-..., 2BE-...).
    /// При is_roaming == true активирует закон: 1 юридический УПД/УКД = 1 транспортный конверт.
    fn check_counterparty_routing(
        &self,
        org_id: &OrgId,
        sender_box_id: &EdoBoxId,
        counterparty_participant_id: &str,
    ) -> BoxFuture<'_, Result<CounterpartyRoutingInfo, ProblemDetails>>;

    /// Безпотерьное чтение ленты событий (Диадок GetNewEvents V8 afterIndexKey;
    /// СБИС 4-компонентный курсор с перекрытием 60с и синхронной репликацией в Vaulter до сдвига курсора).
    fn pull_new_events(
        &self,
        org_id: &OrgId,
        box_id: &EdoBoxId,
        cursor: &EdoSyncCursor,
        limit: u32,
    ) -> BoxFuture<'_, Result<EdoEventBatch, ProblemDetails>>;

    /// Отправка подписанного титула продавца/покупателя с идемпотентным ключом (ТРЕБУЕТ HumanActorProof!).
    fn send_signed_upd(
        &self,
        org_id: &OrgId,
        idempotency_key: &str,
        proof: &HumanActorProof,
        package: OutboundEdoPackage,
    ) -> BoxFuture<'_, Result<EdoDispatchReceipt, ProblemDetails>>;

    /// Технологический ответ по политике DualReceiptUntilCutoff (отсечка 2027-01-11):
    /// до 2027-01-11 — ИоП/УоУ + УС; с 2027-01-11 — только безподписной XML УС (1999, 2007, 2999, 3999).
    /// УС 2007 отправляется ТОЛЬКО при подтверждённом нарушении
    /// `valid_from <= T_sig <= valid_to AND NOT (revoked_effective_at <= T_sig)`
    /// (при 503/таймауте ЦПРР ФНС -> очередь `IN_PENDING_CPRR_RETRY`, без ложного отказа).
    fn send_universal_message(
        &self,
        org_id: &OrgId,
        idempotency_key: &str,
        target_envelope: &EdoEnvelopeRef,
        code: UniversalMessageCode,
        reason_text: Option<&str>,
    ) -> BoxFuture<'_, Result<EdoDispatchReceipt, ProblemDetails>>;
}
```

### 3.2 Порт 2: `TaxSubmissionPort` (Сдача отчётности ТКС и сверка ЕНС, `ADR-031`, `ADR-032`)

Соблюдает лицензионный периметр ПП РФ № 313: в Cloud SaaS `prepare_transport_container` передаёт спецоператору открытый проверенный `libxml2` XML `windows-1251` и получает дайджест под клиентскую УКЭП (закрытые ключи плательщиков никогда не попадают на серверы `AiFina`).

```rust
// crates/aifina-ports/src/tax_submission.rs (#![forbid(unsafe_code)])
pub trait TaxSubmissionPort: Send + Sync {
    /// Сборка транспортного контейнера ТКС v7.3 (Приказ ФНС № ЕД-1-26/236@) и дайджеста на подпись.
    fn prepare_transport_container(
        &self,
        org_id: &OrgId,
        agency: TaxAgency,
        form_knd: &str,
        validated_xml_win1251: &[u8],
        mchd: Option<&MchdAttachment>, // МЧД ФНС 5.03 / EMCHD_1 003 (<=250 LOC в packs/ru) / СФР 2.0
    ) -> BoxFuture<'_, Result<PreparedTksSubmission, ProblemDetails>>;

    /// Отправка подписанного контейнера (Primary Astral.Platform / Failover Контур.Экстерн).
    /// Способность tax.declaration.sign_submit имеет ai_forbidden = true и ТРЕБУЕТ HumanActorProof!
    fn submit_signed_container(
        &self,
        org_id: &OrgId,
        submission_id: &TaxId,
        proof: &HumanActorProof,
        client_detached_cades_bes: &[u8],
    ) -> BoxFuture<'_, Result<TksPdoReceipt, ProblemDetails>>;

    /// Опрос автомата `tks_docflow` и входящих Требований КНД 1165050 с таймерами:
    /// 6 р.д. на квитанцию (п. 5.1 ст. 23 НК), 10 р.д. (ст. 93 НК) и 5 р.д. (п. 5 ст. 93.1 НК).
    fn poll_docflow_and_demands(
        &self,
        org_id: &OrgId,
        cursor_token: &str,
    ) -> BoxFuture<'_, Result<TksDocflowDelta, ProblemDetails>>;

    /// Запрос ИОН КНД 1166101 v5.07 для получения XML Справки о сальдо ЕНС (1160082) и принадлежности ЕНП (1120502).
    fn request_ens_ion_reconciliation(
        &self,
        org_id: &OrgId,
        as_of_date: BusinessDate,
        signed_ion_request_xml: &[u8],
    ) -> BoxFuture<'_, Result<EnsIonResponseXml, ProblemDetails>>;
}
```

### 3.3 Порт 3: `CryptoProvider` / `GostSignerPort` (63-ФЗ СКЗИ + `cryptoki >= 0.12.1` + RustCrypto, `v2/01 §5`, `ADR-035`)

> **Reuse First (`00-ARCHITECTURE-OVERRIDE.md §5`):** самописные `gost_verify.rs`, `cades_enhancer.rs` и запрещённый `gost3410` удалены; 63-ФЗ прод-подпись и CAdES-дообогащение выполняются строго через сертифицированные СКЗИ (КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1`), парсинг CMS/X.509/Стрибог — через RustCrypto (`cms`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`), а CI-превью — через OpenSSL 3.5 LTS + `gost-provider v3.0.5`.

```rust
// crates/aifina-ports/src/crypto.rs (#![forbid(unsafe_code)])
pub trait CryptoProvider: Send + Sync {
    /// Перечисление доступных сертификатов ГОСТ Р 34.10-2012 (256/512) на токенах PKCS#11 / КриптоПро / Госключе.
    fn list_available_certificates(&self) -> Result<Vec<GostCertificateSummary>, ProblemDetails>;

    /// Откреплённая подпись CAdES-BES (ТРЕБУЕТ HumanActorProof; challenge TTL 60 с локально / 24 ч Госключ).
    fn sign_detached(&self, req: SignRequest, proof: &HumanActorProof) -> Result<CmsSignature, ProblemDetails>;

    /// Криптографическая верификация откреплённой подписи ГОСТ / CAdES.
    fn verify_detached(&self, payload: &[u8], sig: &CmsSignature) -> Result<VerificationReport, ProblemDetails>;

    /// Дообогащение CAdES-BES -> CAdES-X Long Type 1 / перештамповка CAdES-A через СКЗИ (libcades / DSS).
    fn enhance_cades(&self, sig: &CmsSignature, target: CadesLevel) -> Result<CmsSignature, ProblemDetails>;

    /// Инспекция метаданных CMS / сертификатов без крипто-велосипедов (RustCrypto cms + x509-cert + der).
    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails>;
}
```

### 3.4 Порт 4: `BankConnectorPort` (OpenAPI Топ-6 банков РФ + ЦБ ФАПИ, **0 auto-debit методов!**, `ADR-038`, `ADR-040`)

```rust
// crates/aifina-ports/src/bank.rs (#![forbid(unsafe_code)])
pub trait BankConnectorPort: Send + Sync {
    /// Выгрузка выписки (PENDING_HOLD / POSTED_SETTLED) для 5-уровневого StatementDedup (L0..L4).
    fn fetch_statement(
        &self,
        org_id: &OrgId,
        connection_id: &PaymentId,
        account_20: &str,
        period: DateRange,
    ) -> BoxFuture<'_, Result<RawBankStatementBatch, ProblemDetails>>;

    /// Выгрузка послипового реестра карточного эквайринга (НДС 22% по 425-ФЗ) и СБП НСПК (без НДС ст. 149).
    fn fetch_acquiring_registry(
        &self,
        org_id: &OrgId,
        connection_id: &PaymentId,
        settlement_date: BusinessDate,
    ) -> BoxFuture<'_, Result<AcquiringSlipRegistry, ProblemDetails>>;

    /// Передача черновика платёжки в ДБО строго в статусе НА ПОДПИСЬ (for-sign / CREATED).
    /// Тройной барьер Money Execution Ban (0 auto-debit методов в трейте!):
    /// 1) ability 'bank.draft.push_unsigned' имеет ai_forbidden = true и ТРЕБУЕТ HumanActorProof;
    /// 2) Proxyma DraftOnlyPayloadGuard физически вырезает поля подписей и блокирует /sign;
    /// 3) Финальный акцепт списания выполняется человеком с MFA внутри ДБО банка.
    fn push_payment_order_draft(
        &self,
        org_id: &OrgId,
        connection_id: &PaymentId,
        proof: &HumanActorProof,
        order: ValidatedPaymentOrder58n,
    ) -> BoxFuture<'_, Result<BankDraftUploadReceipt, ProblemDetails>>;

    /// Регистрация динамического B2B / B2C QR-кода в НСПК СБП.
    fn create_sbp_dynamic_qr(
        &self,
        org_id: &OrgId,
        connection_id: &PaymentId,
        exact_amount_rub: Money,
        payment_purpose: &str,
        ttl_secs: u64,
    ) -> BoxFuture<'_, Result<SbpDynamicQrTicket, ProblemDetails>>;
}
```
