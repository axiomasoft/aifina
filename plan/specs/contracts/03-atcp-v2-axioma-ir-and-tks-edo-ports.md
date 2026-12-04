# S03.03 — Спецификация `.atcp` v2 (`KsRuleAst`), `AxiomaIR v2.0` (`WASI 0.2`) и 4 Внешних Доменных Портов `packages/aifina_ports`

> **Родительский хаб:** [`S03 — Межсистемные контракты, REST/Wire, MCP, .atcp v2 и FinBridge`](../S03-contracts-rest-wire-mcp-atcp-and-finbridge.md)
> **Источники истины:** [`DECISIONS.md`](../../DECISIONS.md), [`Кластер 01 (ADR-001..008)`](../../decisions/01-platform-stack-rust-and-3-contours.md), [`Кластер 04 (ADR-025..032)`](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [`Кластер 05 (ADR-033..040)`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [`Кластер 09 (ADR-058..061)`](../../decisions/09-studio-sdk-agentools-and-ai.md).

---

## 1. Спецификация контейнера регуляторного контента `.atcp` v2 (`ADR-029`, `ADR-030`)

Подписанный контейнер **Axioma Tax & Compliance Pack v2 (`.atcp`)** расширяет живой пакет `packages/axioma_regcontent` (`BoundedZipReader`, `ParserLimits`, `ContentManifest`, `TufVerifier`, таблицы `regc_package`, `regc_apply_log`, `regc_tuf_state`, `regc_channel_subscription`), полностью заменяя монолитные обновления кода в стиле «1С:БРО» поставкой чистых данных (`Rules-as-Data`, `AxiomaNoTaxLiterals`).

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

| Статус `TerritoryTaxCoverageState` | Юридический смысл провенанса | Поведение налогового вычислителя `axioma_tax` |
|---|---|---|
| `VERIFIED_NOT_INTRODUCED` | Проверено по официальному перечню НПА: налог (например, туристический гл. 33.1 НК РФ или торговый сбор) в данном муниципалитете/регионе **не введён** | Детерминированный расчёт `0` коп. без формирования декларации и без предупреждений |
| `VERIFIED_RATE_ACTIVE` | Подтверждена действующая ставка и шкала (включая федеральный справочник северных районов РК/СН в `ru-federal-2026.atcp` и муниципальные ставки туристического налога) | Штатный расчёт; для туристического налога по **п. 1 ст. 418.7 НК РФ** даже при установленной ставке `0%` или малой базе императивно применяется минимальный налог **`0% -> 100 ₽/сутки`** (`max(round(base * rate), 10000 * суток)`) |
| `CONDITIONAL_EXEMPTION` | Пониженная региональная ставка УСН (ст. 346.20 НК РФ / № 4176-р) или льгота действует при выполнении условий доли ОКВЭД2, численности, ЗП и 3-летнего карантина переезда п. 2 ст. 346.21 НК РФ | Автопроверка всех предикатов в `tax_calc_step`; при невыполнении условий — прозрачный переход на базовую ставку с объяснением в трассе |
| `UNVERIFIED_NO_PACK_COVERAGE` | Для региона/ОКТМО плательщика не установлен соответствующий `regional_overlay` `.atcp` или срез муниципалитета ещё не верифицирован | **Fail-closed отказ `422 aifina.tax.unverified_territory_coverage`** с запросом установки `ru-reg-{code}-{year}.atcp` (тихий fallback запрещён!) |

### 1.4 Схемы таблиц ставок, вычетов, КБК и декларативного XSD-маппинга

1. **Таблицы шкал ставок (`tax_rules/schedules/*.json`):** все пороги хранятся в целых копейках `int64` строками, все доли ставок — в `rateNano` (`10^9`, где `22% = "220000000"`) либо точных рациональных дробях (`numerator: 22, denominator: 122` для расчётной ставки НДС с авансов):
   - `MarginalSchedule` (НДФЛ 2026+): массив ступеней `[{"upToMinor": "240000000", "rateNano": "130000000", "kbk": "18210102010011000110"}, {"upToMinor": "500000000", "rateNano": "150000000", "kbk": "18210102080011000110"}, ...]` до `22%` (`> 50 млн ₽`), отдельно 2-ступенчатая шкала РК/СН (`13%` до `5 млн ₽` / `15%` свыше, выделение доли среднего заработка код `2006`).
   - `SplitBaseSchedule` (РСВ МСП по перечню № 4125-р): `monthlySliceThresholdMinor = "4063950"` (`1.5 × МРОТ 27 093 ₽`), `annualCapMinor = "297900000"` (`2 979 000 ₽`), тарифы `300000000` (`30%` в пределах `1.5 МРОТ`) и `150000000` (`15%` свыше в пределах ЕПБ).
2. **Декларативный XSD-маппинг строк деклараций (`forms/{agency}/{knd}_{vers}/mapping.json`):** связывает сертифицированные меры `SemanticQuery {statutory_safe: true}` с XML-узлами и правилами округления ФНС (полные рубли `HALF_UP` для разделов 1–7 НДС и точные рубли с копейками `N(19.2)` для Разделов 8–9 и Уведомления ЕНП `1110355`):

```json
{
  "formKnd": "1151001",
  "formatVersion": "5.12",
  "encoding": "windows-1251",
  "xsdPath": "schemas/fns/NO_NDS_1_512_00_05_12_01.xsd",
  "fileIdTemplate": "NO_NDS_{ifnsCode}_{ifnsCode}_{inn}{kpp}_{yyyymmdd}_{uuidv4}",
  "sections": [
    {
      "sectionId": "R3",
      "xmlPath": "/Файл/Документ/НДС/СумНалПред/Раздел3",
      "cells": [
        {
          "lineCode": "010_gr3",
          "xmlAttr": "@НалБаза22",
          "sourceMetric": "tax.vat.sales_base_22",
          "unitScale": "FULL_RUB_HALF_UP"
        },
        {
          "lineCode": "010_gr5",
          "xmlAttr": "@СумНал22",
          "sourceMetric": "tax.vat.sales_tax_22",
          "unitScale": "FULL_RUB_HALF_UP"
        }
      ]
    },
    {
      "sectionId": "R9_LINE",
      "xmlPath": "/Файл/Документ/НДС/КнигаПрод/КнПродСтр",
      "repeatOver": "tax.vat.sales_book_rows",
      "cells": [
        { "lineCode": "gr2_kvo", "xmlPath": "КодВидОпер", "field": "kvoCode" },
        { "lineCode": "gr11a_adv_sf", "xmlPath": "СвПродПер/НомСчФПродАв", "field": "line5bAdvanceSfNo" },
        { "lineCode": "gr14_base22", "xmlAttr": "@СтоимПродСФБезНДС22", "field": "netMinor", "unitScale": "KOPECKS_DEC2" }
      ]
    }
  ]
}
```

### 1.5 Грамматика тотального AST контрольных соотношений `KsRuleAst` (0 Тьюринг-полноты)

Движок `KsRuleEvaluator` расширяет `AxfExpr` (`packages/axioma_utils`) строго конечной грамматикой без циклов `while/for`, без рекурсии и без пользовательских функций. Время вычисления каждого правила ограничено `O(N)` от числа строк декларации, глубина дерева — `<= 24`:

```ebnf
KsRuleSet      ::= "{" '"formKnd":' String "," '"rules":' "[" KsRule ("," KsRule)* "]" "}" ;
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
                 | DocflowExists ;

ConstBool      ::= '{"op":"const_bool","value":' ('true'|'false') '}' ;
CompareExpr    ::= '{"op":' ('"eq"'|'"ne"'|'"lt"'|'"le"'|'"gt"'|'"ge"') ',"left":' ValueExpr ',"right":' ValueExpr '}' ;
InSetExpr      ::= '{"op":"in_set","expr":' ValueExpr ',"values":[' String ("," String)* ']}' ;

ValueExpr      ::= '{"op":"const_minor","value":' IntString '}'
                 | '{"op":"const_str","value":' String '}'
                 | '{"op":' ('"add"'|'"sub"') ',"left":' ValueExpr ',"right":' ValueExpr '}'
                 | '{"op":"mul_ratio","arg":' ValueExpr ',"num":' Int ',"den":' PositiveInt '}'
                 | '{"op":"abs","arg":' ValueExpr '}'
                 | CellLookup
                 | SumRows
                 | PrevPeriodCell
                 | CatalogLookup ;

(* 5 специализированных конечных доменных операторов ADR-029 — идентичны atcp-v2-xsd-mapping.schema.json *)
CellLookup     ::= '{"op":"cell","section":' String ',"line":' String '}' ;
SumRows        ::= '{"op":"sum_rows","collection":' String ',"field":' String (',"whereKvoIn":[' String ("," String)* ']')? '}' ;
PrevPeriodCell ::= '{"op":"prev_period","offsetQuarters":' ('1'|'2'|'3'|'4') ',"section":' String ',"line":' String '}' ;
CatalogLookup  ::= '{"op":"catalog_lookup","catalog":' ('"kbk"'|'"oktmo"'|'"kvo"'|'"okved_msp"') ',"keyExpr":' ValueExpr ',"attr":' String '}' ;
DocflowExists  ::= '{"op":"docflow_exists","knd":' String ',"periodKeyExpr":' ValueExpr ',"states":[' String ("," String)* ']}' ;
```

- **`severity = "critical_refusal"`** (Приказы ФНС № ЕД-7-3/164@ и № ЕД-7-15/19@, например подача `КНД 1110355` после сдачи декларации по `docflow_exists` или за 3-й месяц квартала РСВ `21/03`): физически блокирует вызов `TaxSubmissionPort` кодом `422 aifina.tax.ks_critical_refusal`.
- **`severity = "audit_risk_warning"`** (Письмо ФНС № СД-36-3/1314@, например доля вычетов НДС свыше безопасного регионального порога при базовой ставке `22%`): требует от главбуха заполнения `overrideReason` с привязкой к проводкам drill-down.

---

## 2. Спецификация `AxiomaIR v2.0` и WASI 0.2 песочницы `module_hooks.wasm` (`ADR-058..061`)

### 2.1 Девять канонических примитивов `AxiomaIR v2.0` (`contracts/axioma_ir`)

Иерархия `sealed class AxiomaIrNode` обеспечивает 100% обратимый (lossless) обмен между визуальным холстом `AiFina Studio`, ИИ-генератором `StudioVibeAgent` и типизированным кодом `axioma_dev_sdk 2.0`:

| № | Примитив `AxiomaIrNode` | Назначение и ключевые свойства JCS-схемы | Физическая проекция (`cst_*` vs `plg_*`) |
|---|---|---|---|
| 1 | `CatalogSpec` | Справочник (`irUid`, `key`, `temporalMode: none \| effectiveDated`, `codePolicy`, `hierarchyMode`, `fields`, `crudPerms`) | Строки в `cst_records` или таблица `plg_<pkg>_cat_<key>` |
| 2 | `DocumentSpec` | Первичный документ (`irUid`, `key`, `numeratorPolicy`, `threeDatesMode`, `headerFields`, `lineCollections`, `postingRules`, `hooks`, `typstTemplates`) | Строки в `cst_records` + `doc_document` или `plg_<pkg>_doc_<key>` |
| 3 | `LineCollectionSpec` | Табличная часть документа (`irUid`, `key`, `maxRows`, `fields`, `totalsCheckedMinor`) — изолируется в `.withChildAggregates()` против fan-out | Строки в `cst_lines` или `plg_<pkg>_line_<key>` |
| 4 | `FieldSpec` | Типизированный реквизит (`irUid`, `key`, `kind: text \| int64 \| money \| qty11 \| rateNano \| date \| bool \| ref`, `refTarget`, `indexed`, `isSensitive`, `defaultExpr: AxfUiExpression`) | Нативные слоты / `data_json` с `CREATE INDEX CONCURRENTLY` |
| 5 | `RegisterSpec` | Регистр накопления (`irUid`, `key`, `registerKind: balances \| turnovers`, `dimensions`, `resources`, `checkpointGrain: month`) | `cst_reg_movements` или пара `plg_<pkg>_reg_<key>_{movements,checkpoints}` |
| 6 | `AxfPageSpec` | Экран интерфейса (`irUid`, `route`, `layout: detailSplit \| list \| dashboard`, `slots`, `visibleWhen: AxfUiExpression`) с проверкой 2D-бюджета `AxfCompiler` | Скомпилированный `CompiledAxf` без модального стекинга |
| 7 | `SemanticReportSpec` | Аналитический отчёт СКД 2.0 (`irUid`, `key`, `queryAst: AxiomaQueryDsl`, `pivotLayout`, `drilldownTarget`) под защитой `MandatorySecurityRewriter` | Регистрация в `MetricRegistry` и `SemanticQuery` |
| 8 | `ScenarioSpec` | Многошаговая сага `ScenarioRunner` (`irUid`, `key`, `steps[<=64]`, `compensateTool`, `predicates`) | Исполнение в `axioma_agentools` (`agt_scenario_runs`) |
| 9 | `DeclarativePostingRule` | Декларативный шаблон проводки (`irUid`, `whenExpr`, `bookCode`, `debitAccount`, `creditAccount`, `amountExpr`, `subkontoMap`, `registerMovements`) | Проверка `GL Balance Gate` (`ΣДт == ΣКт`) до публикации |

Узлы продвинутой кодовой логики отражаются внутри `DocumentSpec.hooks` неизменяемой ссылкой `ProCodeHookRef {hookUid, dartSymbol, wasmExport, sha256Wasm, maxFuel: 10000000}` и отображаются в `AiFina Studio` как защищённые от перезаписи блоки.

### 2.2 Реестр идентичности `ir_keys.json` (`IrKeyLedger`)

Файл `ir_keys.json` хранит каноническое отображение стабильных `UUIDv7` идентификаторов узлов на текущие программные имена в коде Dart, устраняя потерю колонок при рефакторинге:

```json
{
  "schema": "axioma.ir.keys.v2",
  "moduleKey": "conf_logistics_fleet",
  "entries": {
    "01963a90-1100-7000-8000-000000000001": { "kind": "catalog", "symbol": "waybillVehicle", "state": "active" },
    "01963a90-1100-7000-8000-000000000002": { "kind": "field", "parentUid": "01963a90-1100-7000-8000-000000000001", "symbol": "fuelNormScaled11", "state": "active" },
    "01963a90-1100-7000-8000-000000000003": { "kind": "field", "parentUid": "01963a90-1100-7000-8000-000000000001", "symbol": "legacyDispatcherNote", "state": "deprecated_readonly" }
  }
}
```

- Смена `symbol` при неизменном `UUIDv7` -> миграция переименования метаданных без потери данных.
- Удаление узла в коде при наличии `UUIDv7` в `ir_keys.json` и `is_posted_lock = 1` в `cst_ref_edges` -> перевод в `deprecated_readonly` (запрет разрушительного `DROP COLUMN`).

### 2.3 WIT ABI песочницы `module_hooks.wasm` (WASI 0.2 Component Model, Rust `wasm32-wasip2`)

Пользовательские и маркетплейсные вычислительные хуки `module_hooks.wasm` компилируются инструментарием **`axioma plugin build` из исходного кода Rust под таргет `wasm32-wasip2`** (`wit-bindgen`, `#![forbid(unsafe_code)]`, `0` плавающей точки — поскольку `dart compile wasm` генерирует браузерный WebAssembly GC, а не серверные компоненты WASI 0.2) под интерфейс WIT `axioma:hooks@2.0.0` и исполняются в `crates/aifina-wasm-host` (`wasmtime`) **строго внутри `SAVEPOINT sp_module_hook`** транзакции `CommandBus`:

```wit
package axioma:hooks@2.0.0;

interface types {
  /// Все суммы в знаковых i64 копейках, количества в строках BigInt 10^11 (0 float!).
  record hook-context {
    org-ulid: string,
    doc-ulid: string,
    economic-date: string,
    book-code: string,
    doc-jcs: list<u8>,
    prefetched-slices-jcs: list<u8>,
  }

  record ledger-leg-proposal {
    debit-account: string,
    credit-account: string,
    amount-minor: s64,
    currency: string,
    dimensions-jcs: string,
  }

  record hook-verdict {
    legs: list<ledger-leg-proposal>,
    register-deltas-jcs: list<u8>,
    warnings: list<string>,
  }

  record hook-rejection {
    code: string,
    field: option<string>,
    message: string,
  }
}

world posting-contributor-sandbox {
  use types.{hook-context, hook-verdict, hook-rejection};
  /// Импорты WASI filesystem, sockets, clocks и random ФИЗИЧЕСКИ ОТСУТСТВУЮТ (100% чистая функция).
  export contribute-posting: func(ctx: hook-context) -> result<hook-verdict, hook-rejection>;
}
```

**Жёсткие квоты `aifina-wasm-host`:** (1) `consume_fuel <= 10 000 000` инструкций; (2) линейная память `<= 16 MiB` (`256` страниц WASM по `64 KiB`); (3) сторожевой таймер `epoch_interruption <= 15 мс`; (4) при любом `Trap`, превышении топлива или невязке `Σ debit != Σ credit` ядро выполняет `ROLLBACK TO SAVEPOINT sp_module_hook`.

---

## 3. Спецификация 4 внешних доменных портов `packages/aifina_ports`

Пакет `packages/aifina_ports` не имеет зависимостей от `flutter`, `drift`, `http` или `dart:ffi` и объединяет 6 базовых инфраструктурных портов (`FileCustodyPort`, `OcrPort`, `TabularParserPort`, `EntitlementPort`, `EgressPort`, `DocumentRenderPort` / `RustComputePort` — см. `S03.01`) и **4 специализированных внешних регуляторно-финансовых порта РФ**.

```mermaid
flowchart TB
    subgraph Domain["Доменные модули AiFina 2.0 (0 прямого сетевого IO в TX)"]
        D_EDO["aifina_edo (УПД 5.03, УКД 5.02, ЭТрН, УС 1999..3999)"]
        D_TAX["aifina_tax_ru (Декларации, ЕНС 68.90, Требования ст. 88/93)"]
        D_BANK["aifina_bank + aifina_treasury (51/57.03, Приказ 58н, Money Execution Ban)"]
    end

    subgraph Ports["4 внешних доменных порта packages/aifina_ports"]
        P1["EdoProviderPort"]
        P2["TaxSubmissionPort"]
        P3["GostSignerPort"]
        P4["BankConnectorPort"]
    end

    subgraph Adapters["Адаптеры 3 контуров (поверх Proxyma, Vaulter и aifina-crypto-gost)"]
        A1["DiadocAdapter (V8) / SabyAdapter (4-tuple) / EpdAdapter / OfflineZipEdo"]
        A2["AstralPlatformAdapter / KonturExternAdapter / StandaloneXmlPdf417Adapter"]
        A3["WebMv3Cades + CryptoBridge / DesktopPkcs11Ffi / MobileNfcGosklyuch"]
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

```dart
abstract interface class EdoProviderPort {
  /// Префлайт маршрутизации и роуминга по party_identifier (2BM-..., 2BE-...).
  /// При isRoaming == true активирует закон: 1 юридический УПД/УКД = 1 транспортный конверт.
  Future<Result<CounterpartyRoutingInfo>> checkCounterpartyRouting({
    required OrgId orgId,
    required EdoBoxId senderBoxId,
    required String counterpartyParticipantId,
  });

  /// Безпотерьное чтение ленты событий (Диадок GetNewEvents V8 afterIndexKey;
  /// СБИС 4-компонентный курсор с перекрытием 60с и синхронной репликацией в Vaulter до сдвига курсора).
  Future<Result<EdoEventBatch>> pullNewEvents({
    required OrgId orgId,
    required EdoBoxId boxId,
    required EdoSyncCursor cursor,
    int limit = 100,
  });

  /// Отправка исходящего титула продавца/покупателя с идемпотентным operationId (UUIDv7).
  Future<Result<EdoDispatchReceipt>> sendFormalizedEnvelope({
    required OrgId orgId,
    required Ulid idempotencyUuid,
    required OutboundEdoPackage package,
  });

  /// Отправка технологического ответа по политике DualReceiptUntilCutoff (отсечка 2027-01-11):
  /// до 2027-01-11 — пара ИоП/УоУ + УС; с 2027-01-11 — только безподписной XML УС (1999, 2007, 2999, 3999).
  Future<Result<EdoDispatchReceipt>> sendUniversalMessage({
    required OrgId orgId,
    required Ulid idempotencyUuid,
    required EdoEnvelopeRef targetEnvelope,
    required UniversalMessageCode code, // us1999, us2007MchdHold, us2999Clarify, us3999Reject
    required String? reasonText,
  });
}
```

### 3.2 Порт 2: `TaxSubmissionPort` (Сдача отчётности ТКС и сверка ЕНС, `ADR-031`, `ADR-032`)

Соблюдает лицензионный периметр ПП РФ № 313: в Cloud SaaS метод `prepareTransportContainer` передаёт спецоператору открытый проверенный XML `windows-1251` и получает дайджест под клиентскую УКЭП (закрытые ключи плательщиков никогда не попадают на серверы `AiFina`).

```dart
abstract interface class TaxSubmissionPort {
  /// Сборка транспортного контейнера ТКС v7.3 (Приказ ФНС № ЕД-1-26/236@) и дайджеста на подпись.
  Future<Result<PreparedTksSubmission>> prepareTransportContainer({
    required OrgId orgId,
    required TaxAgency agency, // fns, sfr, rosstat
    required String formKnd,
    required Uint8List validatedXmlWin1251,
    required MchdAttachment? mchd, // МЧД ФНС 5.03 / EMCHD_1 003 / СФР 2.0
  });

  /// Отправка подписанного клиентом контейнера через Primary (Astral.Platform) или Failover (Контур.Экстерн).
  /// Помечен в PDP способностью tax.return.submit с ai_forbidden = true.
  Future<Result<TksPdoReceipt>> submitSignedContainer({
    required OrgId orgId,
    required Ulid submissionId,
    required HumanActorProof humanProof,
    required Uint8List clientDetachedCadesBes,
  });

  /// Опрос квитанций ТКС (ПДО -> Квитанция о приёме -> Извещение о вводе) и входящих Требований КНД 1165050
  /// с автозапуском сторожевых таймеров 6 р.д. (п. 5.1 ст. 23 НК) и 5/10 р.д. (ст. 88 / ст. 93 НК).
  Future<Result<TksDocflowDelta>> pollDocflowAndDemands({
    required OrgId orgId,
    required String cursorToken,
  });

  /// Запрос ИОН КНД 1166101 v5.07 для получения XML Справки о сальдо ЕНС (1160082) и принадлежности ЕНП (1120502).
  Future<Result<EnsIonResponseXml>> requestEnsIonReconciliation({
    required OrgId orgId,
    required BusinessDate asOfDate,
    required Uint8List signedIonRequestXml,
  });
}
```

### 3.3 Порт 3: `GostSignerPort` (Клиентский ГОСТ Р 34.10-2012 `CAdES-BES`, `ADR-035`)

```dart
abstract interface class GostSignerPort {
  /// Перечисление доступных квалифицированных сертификатов ГОСТ Р 34.10-2012 (256/512)
  /// на аппаратных токенах Рутокен ЭЦП 3.0 (PKCS#11 / NFC), КриптоПро CSP (MV3 / локальный мост) или Госключе.
  Future<Result<List<GostCertificateSummary>>> listAvailableCertificates();

  /// Вычисление базовой откреплённой подписи CAdES-BES строго внутри аппаратного неизвлекаемого ключа
  /// (0 сетевых запросов к TSP/OCSP с клиента; дообогащение до CAdES-X Long Type 1 выполняет RustComputePort).
  Future<Result<DetachedCadesBesSignature>> signDetachedCadesBes({
    required String certThumbprintStribog,
    required Uint8List exactPayloadBytes,
    required SigningSurface surface, // webMv3OrBridge, desktopPkcs11Ffi, mobileNfc, gosklyuchPush
    required OneTimeSignChallenge challengeJws60s,
  });
}
```

### 3.4 Порт 4: `BankConnectorPort` (OpenAPI Топ-6 банков РФ + ЦБ ФАПИ, `ADR-038`, `ADR-040`)

```dart
abstract interface class BankConnectorPort {
  /// Выгрузка банковской выписки (интрадей PENDING_HOLD и закрытый опердень POSTED_SETTLED)
  /// для подачи в 3-уровневый дедупликатор StatementDedup.
  Future<Result<RawBankStatementBatch>> fetchStatement({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required String account20,
    required DateRange period,
  });

  /// Выгрузка послипового реестра карточного эквайринга (НДС 22% по 425-ФЗ) и СБП НСПК (без НДС ст. 149)
  /// для двухступенчатой сверки счёта 57.03.
  Future<Result<AcquiringSlipRegistry>> fetchAcquiringRegistry({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required BusinessDate settlementDate,
  });

  /// Передача черновика платёжного поручения в ДБО банка строго в статусе НА ПОДПИСЬ (for-sign / CREATED).
  /// Тройной барьер Money Execution Ban:
  /// 1) PDP ability 'bank.draft.push_unsigned' имеет ai_forbidden = true и требует HumanActorProof;
  /// 2) Proxyma DraftOnlyPayloadGuard физически вырезает любые поля подписей и блокирует /sign;
  /// 3) Финальный акцепт списания выполняется человеком с MFA внутри ДБО банка.
  Future<Result<BankDraftUploadReceipt>> pushPaymentOrderDraft({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required HumanActorProof humanProof,
    required ValidatedPaymentOrder58n order,
  });

  /// Регистрация динамического B2B / B2C кассового или счётного QR-кода в НСПК СБП.
  Future<Result<SbpDynamicQrTicket>> createSbpDynamicQr({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required Money exactAmountRub,
    required String paymentPurpose,
    required Duration ttl,
  });
}
```
