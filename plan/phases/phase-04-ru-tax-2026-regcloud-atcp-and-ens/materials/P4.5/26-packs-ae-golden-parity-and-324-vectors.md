# P4.5 · Материал #26 — Эталонный второй страновой пакет `packs/ae` (ОАЭ), Golden Parity Gate холдинга `RU + AE` и запечатывание корпуса `324` векторов (`D6-2`)

> **Карточка задачи:** [`P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md`](../../P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md)
> **Нормативные спеки:** [`v2/02 Universal Tax Engine & Packs`](../../../../specs/v2/02-universal-tax-engine-and-packs.md) · [`aifina-tax.wit`](../../../../examples/wit/aifina-tax.wit) · [`atcp-v2-manifest.schema.json`](../../../../examples/schemas/atcp-v2-manifest.schema.json) · [`v2/01 Rust ERP SDK`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)

---

## 1. Карта файлов, крейтов и точных пинов

**Абсолютный запрет (`D6-2`):** в `P4.5` не изменяется ни одного байта в `crates/aifina-rs/crates/aifina-tax/**`, `packs/ru/wasm/src/**` и `packs/ru/connector/src/{vat,usn,regimes}/**`. Добавление полноценного второго государства **`packs/ae`** и прогон **`324` эталонных векторов** доказывают нулевую подгонку движка и 100% юрисдикционную универсальность `aifina-tax`.

| Путь файла | Ответственность |
|---|---|
| `packs/ae/atcp/manifest.jcs.json` + `rules/ae_vat_ct_2026.json` | Подписанный `.atcp` v2 ОАЭ: 7 эмиратов (`AE-AZ..AE-FU`), `FREE_ZONE` (`QFZP`), 9 кодов продаж + 6 кодов покупок, VAT 5% + RCM Box 3/10, CT 0%/9% + SBR `3M AED` (до `2029-12-31`, MD 131/2026), пороги `187.5k / 375k / 3M / 5M / 50M / 150M AED`, Zero-Float CEL КС |
| `packs/ae/atcp/coa_profile.json` + `onboarding_presets.json` + `golden_tests/*.json` | План счетов IFRS/UAE, пресеты онбординга, встроенные golden-тесты `SAVEPOINT sp_atcp_golden` |
| `packs/ae/wasm/Cargo.toml` + `packs/ae/wasm/src/lib.rs` | `packs/ae.wasm` (`wasm32-wasip2`, `#![forbid(unsafe_code)]`, `0` float-опкодов `wasmparser`): `AE_CT_SBR_COMPUTE`, `AE_VAT201_COMPILE` по `aifina:tax@1.0.0` |
| `packs/ae/tests/holding_ru_ae_golden_parity.rs` (и `aifina-ci/tests/holding_ru_ae_golden_parity.rs`) | Сквозной **Golden Parity Gate** холдинга `RU + AE` на одном инстансе `UniversalTaxEngine` (SQLite `STRICT` + PG 19 `FORCE RLS`) + 15 property/metamorphic тестов |
| `packs/ru/atcp/**` + `packs/ru/connector/src/bin/build_atcp_pack.rs` | Полный 5-слойный `ru-federal-2026.atcp` + 15 региональных оверлеев (`77,78,50,47,23,66,16,54,52,61,74,02,24,59,63`) + дельта `2026.8.0` (`228-ФЗ`) + побайтово воспроизводимый сборщик |
| `tools/statutory_harness/schema/statutory_vector.v1.schema.json` | JSON Schema Draft 2020-12 для `aifina.statutory.vector.v1` (строгие decimal string суммы, `legal_provenance`, RFC 8785 JCS) |
| `tools/statutory_harness/vectors/01..12/*.json` + `vectors.lock.json` | Запечатанный корпус ровно **324** провенансных векторов + Merkle-корень (`EXIT 42` при любой модификации в `P4.6..P12.6`) |
| `tools/statutory_harness/xsd_mirror/**` + `xsd_manifest.lock.json` | Офлайн-зеркало XSD РФ (`0` `http://`/`https://`, `0` `<!DOCTYPE`/`<!ENTITY`) |
| `crates/aifina-rs/crates/aifina-ci/src/{corpus_and_writeset.rs,statutory_gate.rs}` | `verify-corpus-lock` (`EXIT 42`, `act.date <= pack.published_at`) + `statutory-gate` (`--up-to-phase P04 --dbs sqlite,pg --offline-xsd`) |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Эталонный conformance-пакет `packs/ae/atcp/rules/ae_vat_ct_2026.json`
Все денежные константы — в **филсах** (`1 AED = 100 fils`, `i64` minor units, на проводе десятичные строки). Используются **строго 5 канонических `RoundingMode`** (`HALF_UP` и `FLOOR` для неотрицательных усечений, **без `TRUNC`** — согласовано с `v2/02 §5`).

```json
{
  "schema": "axioma.regcontent.atcp.rules.v2",
  "packId": "ae-federal-2026",
  "version": "2026.1.0",
  "jurisdiction": {
    "iso_code": "AE",
    "authority_code": "FTA",
    "currency_code": "AED",
    "reporting_exponent": 2,
    "sub_jurisdictions": [
      { "iso_code": "AE-AZ", "name": "Abu Dhabi",      "level": "STATE_REGION", "vat201_box": "BOX_1A" },
      { "iso_code": "AE-DU", "name": "Dubai",          "level": "STATE_REGION", "vat201_box": "BOX_1B" },
      { "iso_code": "AE-SH", "name": "Sharjah",        "level": "STATE_REGION", "vat201_box": "BOX_1C" },
      { "iso_code": "AE-AJ", "name": "Ajman",          "level": "STATE_REGION", "vat201_box": "BOX_1D" },
      { "iso_code": "AE-UQ", "name": "Umm Al Quwain",  "level": "STATE_REGION", "vat201_box": "BOX_1E" },
      { "iso_code": "AE-RK", "name": "Ras Al Khaimah", "level": "STATE_REGION", "vat201_box": "BOX_1F" },
      { "iso_code": "AE-FU", "name": "Fujairah",       "level": "STATE_REGION", "vat201_box": "BOX_1G" },
      { "iso_code": "AE-FZ", "name": "Qualifying Free Zone", "level": "FREE_ZONE", "vat201_box": "QFZP" }
    ]
  },
  "thresholds": [
    { "rule_code": "AE_VAT_VOLUNTARY_187K5",   "window": "ROLLING_12M_OR_NEXT_30D", "threshold_minor": "18750000",    "legal_source_ref": "UAE_VAT_DL_8_2017_ART_17" },
    { "rule_code": "AE_VAT_MANDATORY_375K",    "window": "ROLLING_12M_OR_NEXT_30D", "threshold_minor": "37500000",    "legal_source_ref": "UAE_VAT_DL_8_2017_ART_13" },
    { "rule_code": "AE_CT_ZERO_BAND_375K",     "window": "TAX_PERIOD_ANNUAL",       "threshold_minor": "37500000",    "legal_source_ref": "UAE_CT_CD_116_2022" },
    { "rule_code": "AE_CT_SBR_3M",             "window": "CURRENT_AND_ALL_PRIOR_PERIODS_RATCHET", "threshold_minor": "300000000", "valid_from": "2023-06-01", "valid_to": "2029-12-31", "legal_source_ref": "UAE_MOF_MD_131_2026" },
    { "rule_code": "AE_CT_QFZP_DEMINIMIS_5M",  "window": "TAX_PERIOD_ANNUAL",       "threshold_minor": "500000000",   "ratio_bps_cap": 500, "disqualification_periods": 5, "legal_source_ref": "UAE_CT_CD_55_2023" },
    { "rule_code": "AE_AUDIT_EINVOICE_50M",    "window": "TAX_PERIOD_ANNUAL",       "threshold_minor": "5000000000",  "legal_source_ref": "UAE_MOF_MD_84_2025" },
    { "rule_code": "AE_VAT_MONTHLY_150M",      "window": "ANNUAL_TAXABLE_TURNOVER", "threshold_minor": "15000000000", "legal_source_ref": "UAE_FTA_VAT_EXEC_REG_ART_62" }
  ],
  "tax_codes_catalog": {
    "sales_output_9": [
      { "code": "AE_OUT_SR_5",           "faf": "SR", "rate_num": 5,  "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_1A_TO_1G" },
      { "code": "AE_OUT_TOURIST_REFUND", "faf": "TR", "rate_num": -5, "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_2" },
      { "code": "AE_OUT_RCM_5",          "faf": "RC", "rate_num": 5,  "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_3" },
      { "code": "AE_OUT_ZR_0",           "faf": "ZR", "rate_num": 0,  "rate_den": 100, "rounding_mode": "FLOOR",   "box": "BOX_4" },
      { "code": "AE_OUT_EXEMPT",         "faf": "EX", "rate_num": 0,  "rate_den": 100, "rounding_mode": "FLOOR",   "box": "BOX_5" },
      { "code": "AE_OUT_IMPORT_GOODS_5", "faf": "IG", "rate_num": 5,  "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_6" },
      { "code": "AE_OUT_IMPORT_ADJ_5",   "faf": "AJ", "rate_num": 5,  "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_7" },
      { "code": "AE_OUT_PRIOR_AMEND_OA", "faf": "OA", "rate_num": 5,  "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_1A_TO_1G", "max_self_amend_minor": "1000000" },
      { "code": "AE_OUT_OOS",            "faf": "OP", "rate_num": 0,  "rate_den": 100, "rounding_mode": "FLOOR",   "box": "NONE" }
    ],
    "purchases_input_6": [
      { "code": "AE_IN_SR_5",            "faf": "SR", "rate_num": 5,  "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_9" },
      { "code": "AE_IN_RCM_5",           "faf": "RC", "rate_num": 5,  "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_10" },
      { "code": "AE_IN_BLOCKED_ART53",   "faf": "BL", "rate_num": 0,  "rate_den": 100, "rounding_mode": "FLOOR",   "box": "NONE" },
      { "code": "AE_IN_ZR_EXEMPT",       "faf": "ZE", "rate_num": 0,  "rate_den": 100, "rounding_mode": "FLOOR",   "box": "NONE" },
      { "code": "AE_IN_PRIOR_AMEND_IA",  "faf": "IA", "rate_num": 5,  "rate_den": 100, "rounding_mode": "HALF_UP", "box": "BOX_9", "max_self_amend_minor": "1000000" },
      { "code": "AE_IN_OOS",             "faf": "OS", "rate_num": 0,  "rate_den": 100, "rounding_mode": "FLOOR",   "box": "NONE" }
    ]
  },
  "rules": [
    {
      "rule_code": "AE_VAT_STD_OUTPUT_EMIRATE",
      "rule_kind": "RATE",
      "priority": 100,
      "tax_behavior": "EXCLUSIVE",
      "rate_num": 5,
      "rate_den": 100,
      "rounding_mode": "HALF_UP",
      "valid_from": "2018-01-01",
      "valid_to": null,
      "condition_cel": "event.direction == 'SALE' && event.tax_code == 'AE_OUT_SR_5' && event.supply_jurisdiction in ['AE-AZ','AE-DU','AE-SH','AE-AJ','AE-UQ','AE-RK','AE-FU']",
      "repartition_json": [
        { "entry_kind": "TAX_OUTPUT", "tag": "AE:VAT201:BOX1:${event.supply_jurisdiction}:TAX", "sign": 1 }
      ],
      "legal_source_ref": "UAE_VAT_DL_8_2017_ART_3"
    },
    {
      "rule_code": "AE_VAT_RCM_LEG1_BOX3",
      "rule_kind": "RATE",
      "priority": 110,
      "tax_behavior": "REVERSE_CHARGE",
      "rate_num": 5,
      "rate_den": 100,
      "rounding_mode": "HALF_UP",
      "valid_from": "2026-01-01",
      "valid_to": null,
      "condition_cel": "event.direction == 'PURCHASE' && event.tax_code == 'AE_IN_RCM_5' && event.has_supplier_invoice_and_payment_proof",
      "repartition_json": [
        { "entry_kind": "TAX_REVERSE_CHARGE", "tag": "AE:VAT201:BOX3:TAX", "sign": 1 },
        { "entry_kind": "TAX_REVERSE_CHARGE", "tag": "AE:VAT201:BOX12:TOTAL_OUT", "sign": 1 }
      ],
      "legal_source_ref": "UAE_VAT_DL_8_2017_ART_48_NO_SELFINV_2026"
    },
    {
      "rule_code": "AE_VAT_RCM_LEG2_BOX10",
      "rule_kind": "RATE",
      "priority": 111,
      "tax_behavior": "REVERSE_CHARGE",
      "rate_num": 5,
      "rate_den": 100,
      "rounding_mode": "HALF_UP",
      "valid_from": "2026-01-01",
      "valid_to": null,
      "condition_cel": "event.direction == 'PURCHASE' && event.tax_code == 'AE_IN_RCM_5' && event.has_supplier_invoice_and_payment_proof && event.recoverable_bps > 0 && (!date_between(event.tax_point_date, '2026-10-01', '9999-12-31') || event.supplier_verified_fta13)",
      "tax_expr_cel": "mul_rational(mul_rational(money_minor(event.net_minor), 5, 100, 'HALF_UP'), event.recoverable_bps, 10000, 'HALF_UP')",
      "repartition_json": [
        { "entry_kind": "TAX_INPUT", "tag": "AE:VAT201:BOX10:TAX", "sign": 1 },
        { "entry_kind": "TAX_INPUT", "tag": "AE:VAT201:BOX13:TOTAL_IN", "sign": 1 }
      ],
      "legal_source_ref": "UAE_FTA_DECISION_13_2026"
    },
    {
      "rule_code": "AE_CT_SBR_0PCT_2029",
      "rule_kind": "EXEMPTION",
      "priority": 200,
      "tax_behavior": "EXEMPT",
      "rate_num": 0,
      "rate_den": 100,
      "rounding_mode": "FLOOR",
      "valid_from": "2023-06-01",
      "valid_to": "2029-12-31",
      "condition_cel": "entity.is_uae_resident && !entity.is_qfzp && !entity.is_mne_group && entity.elected_sbr && !entity.prior_period_sbr_breached && date_between(period.end_date, '2023-06-01', '2029-12-31') && threshold_ratio_bps('AE_CT_SBR_3M') <= 10000",
      "repartition_json": [
        { "entry_kind": "TAX_OUTPUT", "tag": "AE:CT:TAX_PAYABLE", "sign": 1 }
      ],
      "legal_source_ref": "UAE_MOF_MD_131_2026"
    },
    {
      "rule_code": "AE_CT_MAINLAND_9PCT_ABOVE_375K",
      "rule_kind": "RATE",
      "priority": 210,
      "tax_behavior": "EXCLUSIVE",
      "rate_num": 9,
      "rate_den": 100,
      "rounding_mode": "HALF_UP",
      "valid_from": "2023-06-01",
      "valid_to": null,
      "condition_cel": "!entity.sbr_active && !entity.is_qfzp && tag_sum('AE:CT:ADJ_TAXABLE_INCOME') > 37500000",
      "tax_expr_cel": "mul_rational(max_minor(tag_sum('AE:CT:ADJ_TAXABLE_INCOME') - 37500000, 0), 9, 100, 'HALF_UP')",
      "repartition_json": [
        { "entry_kind": "TAX_OUTPUT", "tag": "AE:CT:TAX_PAYABLE", "sign": 1 }
      ],
      "legal_source_ref": "UAE_CT_DL_47_2022_ART_3"
    },
    {
      "rule_code": "AE_CT_QFZP_0_9_DEMINIMIS",
      "rule_kind": "RATE",
      "priority": 220,
      "tax_behavior": "EXCLUSIVE",
      "rate_num": 9,
      "rate_den": 100,
      "rounding_mode": "HALF_UP",
      "valid_from": "2023-06-01",
      "valid_to": null,
      "condition_cel": "entity.is_qfzp && entity.has_adequate_substance && entity.has_audited_fs",
      "tax_expr_cel": "(tag_sum('AE:CT:QFZP_NONQUAL_REV') <= 500000000 && tag_sum('AE:CT:QFZP_NONQUAL_REV') <= mul_rational(tag_sum('AE:CT:QFZP_TOTAL_REV'), 5, 100, 'FLOOR')) ? mul_rational(max_minor(tag_sum('AE:CT:QFZP_NONQUAL_INC'), 0), 9, 100, 'HALF_UP') : mul_rational(max_minor(tag_sum('AE:CT:ADJ_TAXABLE_INCOME'), 0), 9, 100, 'HALF_UP')",
      "repartition_json": [
        { "entry_kind": "TAX_OUTPUT", "tag": "AE:CT:TAX_PAYABLE", "sign": 1 }
      ],
      "legal_source_ref": "UAE_CT_CD_55_2023_MD_229_2025"
    }
  ],
  "control_ratios": [
    { "rule_code": "AE_CR_RCM_MIRROR_CAP", "severity": "CRITICAL_REFUSAL", "condition_cel": "tag_sum('AE:VAT201:BOX10:TAX') <= (tag_sum('AE:VAT201:BOX3:TAX') + tag_sum('AE:VAT201:BOX6:TAX') + tag_sum('AE:VAT201:BOX7:TAX'))" },
    { "rule_code": "AE_CR_VAT201_NET",     "severity": "CRITICAL_REFUSAL", "condition_cel": "tag_sum('AE:VAT201:BOX14:NET') == (tag_sum('AE:VAT201:BOX12:TOTAL_OUT') - tag_sum('AE:VAT201:BOX13:TOTAL_IN'))" },
    { "rule_code": "AE_CR_AUDIT_50M",      "severity": "CRITICAL_REFUSAL", "condition_cel": "(tag_sum('AE:CT:GROSS_REVENUE') <= 5000000000 && !entity.is_qfzp) || entity.has_audited_fs" }
  ]
}
```

### 2.2 `packs/ae.wasm` (`AE_CT_SBR_COMPUTE` + `AE_VAT201_COMPILE`) и Golden Parity Gate холдинга `RU + AE`
```rust
// packs/ae/wasm/src/lib.rs (#![forbid(unsafe_code)], wasm32-wasip2, 0 float opcodes)
/// AE_CT_SBR_COMPUTE: вычисляет Corporate Tax с односторонним храповиком SBR (3M AED до 2029-12-31)
/// и проверкой QFZP de minimis min(5%, 5M AED):
///   - Если prior_period_sbr_breached || gross_revenue_minor > 300_000_000 -> sbr_eligible = false (навсегда!)
///   - Иначе если elected_sbr && period_end <= sbr_valid_to -> ct_payable_minor = 0
///   - Для Mainland без SBR: taxable_above_375k = max(0, adj_taxable_income - 37_500_000),
///     ct_payable_minor = div_rounded_i128(taxable_above_375k * 9, 100, HalfUp).
```

```rust
// packs/ae/tests/holding_ru_ae_golden_parity.rs
// Сквозной Golden Parity Gate на ОДНОМ инстансе UniversalTaxEngine (SQLite STRICT + PG 19 FORCE RLS):
// 1. Зафиксировать SHA-256 выводов всех RU-векторов ДО установки packs/ae (`baseline_ru_digests`).
// 2. В том же tenant/org (холдинг `org_01J...`) установить `ae-federal-2026.atcp` + `packs/ae.wasm`.
// 3. Создать второй `tax_filing_unit` (`AE-DU`, `AED`, exponent=2, `adapter_ref = "wasm://packs/ae@2026.1.0"`).
// 4. Прогнать параллельно операции ОАЭ:
//    - Sale Dubai `100_000.00 AED` (`10_000_000` fils) -> Box 1b VAT = `500_000` fils (`5_000.00 AED`).
//    - Sale Abu Dhabi `40_000.00 AED` -> Box 1a VAT = `200_000` fils.
//    - RCM import service `50_000.00 AED` (100% recoverable, supplier_verified_fta13=true) ->
//      Box 3 Output = `250_000` fils, Box 10 Input = `250_000` fils, Net Box 14 impact = `0` fils!
//    - CT SBR ratchet: Period T revenue `300_000_001` fils (3 000 000.01 AED) -> SBR breached forever;
//      Period T+1 revenue `100_000_000` fils (1M AED), profit `50_000_000` fils (500k AED) ->
//      SBR заблокирован, CT = `(500k - 375k) * 9% = 11_250.00 AED` (`1_125_000` fils).
//    - QFZP de minimis breach (`nonqual > min(5%, 5M AED)`) -> 9% на 100% дохода без полосы 375k AED.
// 5. Повторно прогнать все RU-векторы и доказать:
//    assert_eq!(after_ae_ru_digests, baseline_ru_digests); // 0 бит и 0 копеек расхождения!
```

### 2.3 Квоты 324 эталонных векторов и `verify-corpus-lock` (`EXIT 42`)
| # | Семейство (`tools/statutory_harness/vectors/`) | Квота | Фаза | Ключевые проверки |
|---|---|---|---|---|
| 01 | `01_vat_2026_transition` | `40` | `P04` | 22%, 22/122, строка 5б, 4 перехода 2025↔2026, графы 7а/11а/14а/17а, 5% ст. 170 (`50_000` vs `50_001 ppm`), агент 161 |
| 02 | `02_usn_20m_5_7_kudir_lattice` | `36` | `P04` | 20M (`425-ФЗ` на `2026.4.1`, `228-ФЗ` на `2026.8.0+`), 272.5M/490.5M, онбординг `<20M`, решётка КУДиР, ПСН 20M→15M→10M, АУСН, турналог |
| 03 | `03_osno_25_pbu18_121n` | `28` | `P04` | ОСНО 25% (8%+17%, ИТ 5%), убытки `<=50%`, Прил. 5, 3-канальный ПБУ 18/02 № 121н |
| 04 | `04_fx_pbu3_vs_363fz` | `24` | `P04` | ПБУ 3/2006 vs кассовые КР 363-ФЗ до `2029-12-31`, валютный спред УСН |
| 05–11 | `05_fsbu25..11_construction` | `180` | `P05–P12` | ФСБУ 25/6/28/4 (`30`), НДФЛ 5-ст (`32`), Взносы 4125-р (`28`), ПП 540/ФССП (`24`), Эквайринг (`18`), Маркетплейсы (`28`), ПБУ 2/ВГО (`20`) |
| 12 | `12_cross_lang_jcs_billium_seams` | `16` | `P04/P09` | RFC 8785 UTF-16, отказ I-JSON `±(2^53-1)` и суррогатов, FinBridge `98.01` |
| **Итого** | **12 семейств** | **`324`** | `P04..P12` | **Активные на `P04`: `136` (`01..04` + JCS `12`); все `324` запечатаны Merkle-корнем `vectors.lock.json`** |

### 2.4 Архитектурная готовность будущих пакетов `packs/kz` и `packs/eu` (0 правок в `aifina-tax`)
- **`packs/kz` (НК РК с 2026):** НДС `16%`, лекарства `5%` (2026) → `10%` (2027), порог `10 000 МРП` (`4_325_000_000` тиын, 5 р.д., обнуление счётчика по эпохе режима при переходе `СНР → ОУР`), Форма `300.00` через тот же WIT `stream-compiler`.
- **`packs/eu` (ViDA 2028/2030):** `deemed supplier` + OSS + RCM (2028) и EN 16931 UBL/CII + DRR (2030); валидация **Schematron XSLT 2.0** делегируется асинхронно через `Outbox` во внешний sidecar `packs/eu/connector/schematron-saxon-he` (**0 JVM в Rust Core**).

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

| Код ошибки / Exit | Условие | `hint` |
|---|---|---|
| `EXIT 42 ERR_STATUTORY_CORPUS_TAMPERED` | Изменение 1 байта в `vectors/**`, отсутствие `legal_provenance`, нарушение JCS, нарушение квот 12 семейств, либо **анахронизм `act.date > pack.published_at`** (напр. `228-ФЗ` `2026-07-04` в мартовском пакете `2026.4.1`) | Корпус `324` векторов запечатан (`D6-2`); привяжите пост-июльские нормы к релизу `2026.8.0+` |
| `aifina.tax.overlay_slot_unauthorized` | Попытка `ru-reg-77` переопределить федеральный НДС 22% вне `extensionSlots` | Региональные оверлеи могут заполнять только слоты из `federal_base.extensionSlots` |
| `aifina.tax.ae_sbr_ratchet_breached` | Попытка повторно активировать SBR после периода с выручкой `> 3 000 000.00 AED` | Односторонний храповик SBR (MD 73/2023 + MD 131/2026) необратимо блокирует льготу |

- **Воспроизводимость `.atcp` v2:** `build_atcp_pack` фиксирует DOS timestamp ZIP (`1980-01-01 00:00:00`), сортирует пути в UTF-8, канонизирует JSON по RFC 8785 JCS → два запуска дают побайтово идентичные `SHA-256`.

---

## 4. Матрица верификации и тестов

| Тест / Гейт | Проверяемый инвариант | Ожидаемый результат |
|---|---|---|
| `verify-corpus-lock --expect-total 324` | 12 квот, JCS, Schema 2020-12, `act.date <= pack.published_at`, `merkleRootSha256` | Pass; 5 негативных атак тамперинга/анахронизма -> `EXIT 42` |
| `aifina-ci statutory-gate --up-to-phase P04 --dbs sqlite,pg --offline-xsd` | Прогон `136` активных векторов (`01..04` + JCS `12`), `0` skipped, офлайн `libxml2` XSD | `0` копеек дельты на SQLite `STRICT` и PG 19 `FORCE RLS` |
| `holding_ru_ae_golden_parity::t06_t14_ru_ae_simultaneous_holding_parity` | Холдинг `RU + AE` (7 эмиратов, RCM Box 3/10, CT 0%/9%, SBR храповик, QFZP de minimis) + реплей всех RU-векторов | `0` бит дельты по RU-векторам, `0` филсов ошибки по AE, `git diff crates/aifina-tax == 0` |
| `holding_ru_ae_golden_parity::all_15_v2_02_metamorphic_and_property_invariants` | `T01..T15` из `v2/02 §5` (Zero-Float CEL/WASM, 5 RoundingMode, DoS, `FILED_LOCKED`, `RU+AE`, ENS p.10, пени, КУДиР, ст.170, ПБУ 18/02, XML chunk-invariance, x86/ARM+PG/SQLite parity, AE RCM/SBR, ст.81 interlock) | `15/15` зелёные на SQLite и PG 19 |
| `ru_baseline_2026_corpus::build_atcp_reproducible_ru_and_ae` | Два независимых прогона `build_atcp_pack --pack ru` и `--pack ae` + `SAVEPOINT sp_atcp_golden` | Идентичные `SHA-256`, установка `< 5 с`, `golden_passed == true` |

### Команды приёмки
```bash
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- lint --check-country-ban crates/aifina-rs/crates/aifina-tax/src
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- verify-corpus-lock --manifest tools/statutory_harness/vectors.lock.json --expect-total 324
cargo build --manifest-path packs/ru/wasm/Cargo.toml --target wasm32-wasip2 --release
cargo build --manifest-path packs/ae/wasm/Cargo.toml --target wasm32-wasip2 --release
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-pack-ru-connector --bin build_atcp_pack -- --pack ru --verify-reproducible
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-pack-ru-connector --bin build_atcp_pack -- --pack ae --verify-reproducible
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- statutory-gate --up-to-phase P04 --dbs sqlite,pg --offline-xsd
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci --test holding_ru_ae_golden_parity
```
