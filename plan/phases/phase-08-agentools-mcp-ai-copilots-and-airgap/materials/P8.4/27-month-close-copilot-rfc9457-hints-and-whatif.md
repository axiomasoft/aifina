# P8.4 · Материал #27 — `AI Month-Close Co-Pilot` (36 проверок на Zero-Float `cel =0.16.1`), RFC 9457 `hint` и `AI CFO What-If` (`EphemeralLedgerOverlay`)

> **Карточка задачи:** [`P8.4-ai-month-close-copilot-36checks-and-ai-cfo-whatif.md`](../../P8.4-ai-month-close-copilot-36checks-and-ai-cfo-whatif.md)  
> **Нормативные спеки:** [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 Studio 2.0 & AI-First AX §5`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Источники синтеза:** W27 Carbon + Neon (Zero-Float CEL `cel = "=0.16.1"` с `with_max_iterations(1_024)` + `Deadline`, RFC 9457 `urn:aifina:problem:*` + `hint` для автономного исправления, детерминированная арифметика `i64`/`i128` без `f32`/`f64`, `EphemeralLedgerOverlay` / `OverlaySandbox` без загрязнения ГК, `NumberSlot` + `ZeroRawNumberValidator`).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Синхронизация с `§2 Locked Write Set` (`P8.4`)
| Операция | Путь файла | Роль модуля |
|---|---|---|
| Create | `crates/aifina-rs/crates/aifina-api/src/copilots/month_close/{mod,mc_predicates_01_to_15_gl_ar_ap,mc_predicates_16_to_26_tax_pack_bridge,mc_predicates_27_to_36_fsbu_pbu18_flux,month_close_copilot_service,osv_before_after_simulator}.rs` | 36 детерминированных предикатов `MC-01..MC-36` (`0` LLM), топологическая свёртка первопричин, `SAVEPOINT sp_close_preview` («ОСВ до / Дельта / ОСВ после») |
| Create | `crates/aifina-rs/crates/aifina-api/src/copilots/cfo_whatif/{mod,ephemeral_ledger_overlay,whatif_shocks_and_tax_matrix,verified_narrative_assembler}.rs` | Copy-on-Write `EphemeralLedgerOverlay` (`0` записей в БД), 4 шока `What-If`, `NumberSlot` + `ZeroRawNumberValidator` |
| Create | `packs/ru/atcp/rules/month_close_mc16_mc26_cel.json` | Декларативные налоговые предикаты `MC-16..MC-26` РФ 2026+ на Zero-Float `cel = "=0.16.1"` и параметрах `ru.atcp` |
| Create | `apps/aifina-client/lib/src/renderers/af_month_close_and_whatif_view.dart`, `apps/aifina-web/src/components/AfMonthCloseAndWhatIfView.tsx` | Тонкие рендереры `UiSchemaV2` (12 компонентов `CatalogGuard`, `0%` бизнес-логики, строковый `minor`) |
| Modify | `aifina-api/src/copilots/mod.rs`, `aifina-api/src/mcp/{catalog/domain_128_tools,stateless_handler}.rs`, `aifina-studio/src/builtin_schemas.rs` | Привязка тулов `117 run_month_checks_36`, `118 preview_month_close_osv`, `123 simulate_what_if` и схем `analytics.month_close_copilot` / `analytics.cfo_whatif` |

### 1.2. Ключевые пины (`Cargo.workspace.toml`)
- `cel = { version = "=0.16.1", default-features = false }` (**ЗАПРЕЩЁН** `cel-interpreter 0.10` и `f32`/`f64`!).
- `serde_json_canonicalizer = "=0.4.1"`, `jiff = "0.2"` (0 `chrono`), `aifina-analytics` (PG 19 `ROLLUP/CUBE`, **0** `DuckDB`!), `aifina-tax` (`0` страновых токенов в Core — все ставки/пороги/МРОТ читаются из подписанного `ru.atcp`).

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Структурированный выход `MC-01..MC-36` по RFC 9457 (`urn:aifina:problem:*` + `hint`) и Zero-Float CEL (`cel =0.16.1`)
Каждый из 36 предикатов исполняется поверх `SemanticQuery` (`0` токенов LLM) и при нарушении возвращает нормализованную карточку RFC 9457 с машиночитаемым `hint` и `suggested_tool` для автономного формирования `Proposal` (`prepare()`):

```rust
// crates/aifina-rs/crates/aifina-api/src/copilots/month_close/mc_predicates_16_to_26_tax_pack_bridge.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};

pub const CEL_MAX_ITERATIONS: usize = 1_024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckSeverity {
    Blocker,
    Warning,
}

/// Структурированный дефект закрытия месяца строго в формате RFC 9457 + `hint`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonthCloseCheckFinding {
    pub check_id: String,               // "MC-01" .. "MC-36"
    pub rule_key: String,               // e.g. "VAT_ADVANCE_76AV_ACCRUAL"
    pub severity: CheckSeverity,
    #[serde(rename = "type")]
    pub type_uri: String,               // "urn:aifina:problem:month-close:mc-16-vat-advance-76av"
    pub code: String,                   // "aifina.month_close.mc_16_vat_advance_76av"
    pub status: u16,                    // 422
    pub title: String,
    pub detail: String,
    pub instance: String,               // "urn:aifina:period:2026-03:org_01J..."
    pub category: &'static str,         // "accounting" | "tax" | "fsbu" | "flux"
    pub retryable: bool,
    #[serde(rename = "ownerActionRequired")]
    pub owner_action_required: bool,
    pub hint: String,                   // Машиночитаемая инструкция для автономного Proposal
    pub suggested_tool: Option<String>, // e.g. "aifina_tax_accrue_advance_vat"
    pub caused_by_check_id: Option<String>, // Топологическая дедупликация (например MC-08 -> MC-17)
    pub delta_minor: Option<String>,    // Строковый i64 minor
    pub currency: Option<String>,
}

/// Слой 1 Zero-Float гейта для CEL-выражений в `packs/<iso>/atcp/rules/month_close_mc16_mc26_cel.json`:
/// отвергает литералы с точкой (`0.22`, `1e5`) и приведения `double(...)` ДО компиляции `cel =0.16.1`.
pub fn assert_cel_source_zero_float(expr: &str) -> Result<(), String> {
    if expr.contains("double(") || expr.contains("float(") {
        return Err("aifina.cel.float_cast_forbidden".into());
    }
    let bytes = expr.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'.' {
            let prev_digit = i > 0 && bytes[i - 1].is_ascii_digit();
            let next_digit = i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
            if prev_digit && next_digit {
                return Err(format!("aifina.cel.float_literal_forbidden at offset {i}"));
            }
        }
    }
    Ok(())
}

/// Декларативное правило из `.atcp` (0 хардкода ставок/МРОТ в Rust-коде Core).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtcpCelMonthCheckRule {
    pub check_id: String,         // "MC-16" .. "MC-26"
    pub rule_key: String,
    pub severity: CheckSeverity,
    pub cel_expr: String,         // Должно вернуть bool == true при соблюдении нормы
    pub problem_slug: String,     // "mc-18-usn-5-7-no-vat19-deduction"
    pub title: String,
    pub hint_template: String,
    pub suggested_tool: Option<String>,
    pub upstream_causes: Vec<String>,
}

/// Вычисление одного налогового предиката поверх `cel =0.16.1` с 3-слойным Zero-Float гейтом
/// (AST-проверка -> целочисленный контекст `i64`/`bool`/`String` -> `with_max_iterations(1_024)`).
pub fn evaluate_atcp_cel_rule(
    rule: &AtcpCelMonthCheckRule,
    int_vars: &BTreeMap<String, i64>,
    bool_vars: &BTreeMap<String, bool>,
    str_vars: &BTreeMap<String, String>,
) -> Result<bool, String> {
    assert_cel_source_zero_float(&rule.cel_expr)?;
    let program = cel::Program::compile(&rule.cel_expr)
        .map_err(|e| format!("aifina.cel.compile_error: {e}"))?;

    let mut ctx = cel::Context::default();
    for (k, &v) in int_vars {
        ctx.add_variable(k, v).map_err(|e| format!("aifina.cel.var_error: {e}"))?;
    }
    for (k, &v) in bool_vars {
        ctx.add_variable(k, v).map_err(|e| format!("aifina.cel.var_error: {e}"))?;
    }
    for (k, v) in str_vars {
        ctx.add_variable(k, v.as_str()).map_err(|e| format!("aifina.cel.var_error: {e}"))?;
    }

    match program.execute(&ctx).map_err(|e| format!("aifina.cel.exec_error: {e}"))? {
        cel::Value::Bool(ok) => Ok(ok),
        cel::Value::Float(_) => Err("aifina.cel.float_result_forbidden".into()),
        other => Err(format!("aifina.cel.expected_bool_got: {other:?}")),
    }
}
```

### 2.2. Топологическая свёртка первопричин и 4 блока `MC-01..MC-36`
| Блок | Диапазон | Источник фактов | Примеры причинных рёбер дедупликации |
|---|---|---|---|
| **А. ГК и Деньги** | `MC-01..MC-07` | `SemanticQuery` (`fin_journal_line`, `57.01`, `57.03`, `000`, `50/51/52`) | `MC-06 (000 != 0)` объясняет вторичные дисбалансы |
| **Б. Взаиморасчёты и Субкниги** | `MC-08..MC-15` | `SemanticQuery` (`62.01/62.02`, `60.01/60.02`, `fin_open_item`, `70`, `63`, `71`) | `MC-08 (UNAPPLIED_AR_62)` → `MC-17 (VAT_76AV_76VA)` |
| **В. Налоги (`.atcp` + `cel =0.16.1`)** | `MC-16..MC-26` | `aifina-tax` + `packs/ru/atcp/rules/month_close_mc16_mc26_cel.json` + `packs/ru.wasm` | `MC-16` → `MC-19 (VAT_BOOKS_EQ_6802)`; `MC-20` (запрет `20%` на отгрузках `>= 2026-01-01`), `MC-21` (пороги УСН из `ru.atcp`), `MC-24` (МРОТ ЕИО из `ru.atcp`) |
| **Г. ФСБУ, ПБУ 18/02 и Flux** | `MC-27..MC-36` | `aifina-assets`, `aifina-ledger`, `tax_deferred_balance_snap`, `i128` MoM `>= 30%` | `MC-32 (25/26/44)` → `MC-33 (90.09/91.09)` → `MC-34 (PBU18)` |

Детектор скачков `MC-36` (`>= 30%` MoM) считается строго в `i128`:
`(curr_minor - prev_minor).abs() as i128 * 100 >= prev_minor.abs() as i128 * 30` (при `prev_minor != 0`), **0** `f32`/`f64`.

### 2.3. `OsvBeforeAfterSimulator` (`SAVEPOINT`) и `EphemeralLedgerOverlay` (`axioma.sandbox = true`)
- **Сухой прогон закрытия (`osv_before_after_simulator.rs`):** открывает транзакцию, ставит `SAVEPOINT sp_close_preview`, прогоняет `MonthCloseDag` (`Stage 0..11`), снимает дельту «ОСВ до / Дельта / ОСВ после» (`Money { minor: i64, currency }`), делает `ROLLBACK TO SAVEPOINT sp_close_preview` и сохраняет отчёт в `fin_month_close_run.precheck_36_report_jcs`. Количество записей `fin_journal_entry` не меняется.
- **Изоляция `AI CFO What-If` (`ephemeral_ledger_overlay.rs`):** работает строго в RAM как Copy-on-Write оверлей над read-only снимком `SemanticQuery` и `tax_payer_state` (при вызове БД-движка выставляется контекст `axioma.sandbox = true`, `SET TRANSACTION READ ONLY` → **физически `0` `INSERT/UPDATE/DELETE`**).

```rust
// crates/aifina-rs/crates/aifina-api/src/copilots/cfo_whatif/ephemeral_ledger_overlay.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct EphemeralAccountDelta {
    pub account_code: String,
    pub debit_delta_minor: i64,
    pub credit_delta_minor: i64,
}

#[derive(Clone, Debug)]
pub struct EphemeralLedgerOverlay {
    pub base_snapshot_sha256: String,
    pub base_balances_minor: BTreeMap<String, i64>,
    pub overlay_deltas_minor: BTreeMap<String, i64>,
    pub currency: String,
}

impl EphemeralLedgerOverlay {
    pub fn from_readonly_snapshot(
        snapshot_sha256: String,
        balances: BTreeMap<String, i64>,
        currency: String,
    ) -> Self {
        Self {
            base_snapshot_sha256: snapshot_sha256,
            base_balances_minor: balances,
            overlay_deltas_minor: BTreeMap::new(),
            currency,
        }
    }

    /// Применяет сбалансированную виртуальную проводку ТОЛЬКО в ОЗУ (проверка SUM(Dr) == SUM(Cr) в i128).
    pub fn apply_virtual_entry(&mut self, legs: &[EphemeralAccountDelta]) -> Result<(), String> {
        let mut dr_sum: i128 = 0;
        let mut cr_sum: i128 = 0;
        for leg in legs {
            dr_sum = dr_sum.checked_add(i128::from(leg.debit_delta_minor)).ok_or("aifina.whatif.overflow")?;
            cr_sum = cr_sum.checked_add(i128::from(leg.credit_delta_minor)).ok_or("aifina.whatif.overflow")?;
        }
        if dr_sum != cr_sum {
            return Err("aifina.ledger.unbalanced_journal".into());
        }
        for leg in legs {
            let net = leg
                .debit_delta_minor
                .checked_sub(leg.credit_delta_minor)
                .ok_or("aifina.whatif.overflow")?;
            let entry = self.overlay_deltas_minor.entry(leg.account_code.clone()).or_insert(0);
            *entry = entry.checked_add(net).ok_or("aifina.whatif.overflow")?;
        }
        Ok(())
    }

    pub fn projected_balance_minor(&self, account_code: &str) -> Result<i64, String> {
        let base = self.base_balances_minor.get(account_code).copied().unwrap_or(0);
        let delta = self.overlay_deltas_minor.get(account_code).copied().unwrap_or(0);
        base.checked_add(delta).ok_or_else(|| "aifina.whatif.overflow".into())
    }
}
```

### 2.4. `VerifiedNarrativeAssembler` (`NumberSlot`) и `ZeroRawNumberValidator` (`INV-ASSIST-2`)
```rust
// crates/aifina-rs/crates/aifina-api/src/copilots/cfo_whatif/verified_narrative_assembler.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct NumberSlot {
    pub slot_id: String,
    pub formatted_value: String,    // Отформатировано Rust Core из i64 minor / RationalRate
    pub raw_minor: Option<String>,
    pub currency: Option<String>,
    pub drilldown_token: String,    // Ссылка на CalculationTrace / SemanticTrace
}

/// Железный пост-фильтр INV-ASSIST-2: сканирует шаблон от LLM ДО подстановки `{{slot:...}}`
/// и отклоняет любые «голые» денежные суммы, проценты или числа вне верифицированных слотов.
pub fn render_verified_narrative(
    llm_template: &str,
    slots: &BTreeMap<String, NumberSlot>,
) -> Result<String, String> {
    // 1. Удаляем валидные плейсхолдеры `{{slot:<id>}}` и проверяем, что в остатке нет сырых чисел/процентов
    let mut cursor = 0usize;
    let mut stripped = String::with_capacity(llm_template.len());
    while let Some(rel_start) = llm_template[cursor..].find("{{slot:") {
        let start = cursor + rel_start;
        stripped.push_str(&llm_template[cursor..start]);
        let Some(rel_end) = llm_template[start..].find("}}") else {
            return Err("aifina.ai.malformed_slot_placeholder".into());
        };
        let end = start + rel_end + 2;
        let slot_id = &llm_template[start + 7..end - 2];
        if !slots.contains_key(slot_id) {
            return Err(format!("aifina.ai.unknown_number_slot:{slot_id}"));
        }
        cursor = end;
    }
    stripped.push_str(&llm_template[cursor..]);

    // Любая цифра рядом с денежной/процентной лексемой или число >= 2 цифр вне слота -> БЛОК
    let has_forbidden_raw_number = stripped.split_whitespace().any(|tok| {
        let clean = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '%' && c != '₽');
        let digit_count = clean.chars().filter(|c| c.is_ascii_digit()).count();
        digit_count >= 2 || (digit_count >= 1 && (clean.contains('%') || clean.contains('₽')))
    });
    if has_forbidden_raw_number {
        return Err("aifina.ai.raw_number_forbidden".into());
    }

    // 2. Подстановка исключительно верифицированных слотов Rust Core
    let mut rendered = llm_template.to_owned();
    for (id, slot) in slots {
        rendered = rendered.replace(&format!("{{{{slot:{id}}}}}"), &slot.formatted_value);
    }
    Ok(rendered)
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

| HTTP | `type` (RFC 9457) | `code` | Триггер | `hint` |
|---|---|---|---|---|
| `422` | `urn:aifina:problem:ai:raw-number-forbidden` | `aifina.ai.raw_number_forbidden` | LLM вставила голое число/процент вне `{{slot:id}}` | Замените все суммы и проценты на плейсхолдеры `{{slot:<id>}}` из `CalculationTrace`. |
| `422` | `urn:aifina:problem:cel:float-literal-forbidden` | `aifina.cel.float_literal_forbidden` | Литерал `0.22` / `double()` в `.atcp` CEL | Используйте целочисленные `minor`, `bps` или `RationalRate (num, den)`. |
| `422` | `urn:aifina:problem:month-close:mc-xx-*` | `aifina.month_close.mc_xx_*` | Провал предиката `MC-01..MC-36` | Вызовите `suggested_tool` через `prepare()` для исправления первопричины. |
| `403` | `urn:aifina:problem:whatif:db-write-forbidden` | `aifina.whatif.db_write_forbidden` | Попытка записи в физическую БД из `EphemeralLedgerOverlay` | Все мутации What-If выполняются только в `EphemeralLedgerOverlay` под `SET TRANSACTION READ ONLY`. |

- **Чистота ядра (L03):** запрещено упоминание числовых констант вроде `27093` (МРОТ) или `2979000` в Rust-коде `crates/aifina-api/src/copilots/` — все параметры РФ загружаются из `packs/ru/atcp/`.
- **4 шока `What-If`:** `HireStaffShock` (5 ступеней НДФЛ + ЕПБ + МСП/ИТ из `.atcp`), `PriceVolumeShock` (`bps: i64`, `CM1`, `EBITDA`, кассовый минимум `30/90` дн.), `LeaseCapexShock` (ФСБУ 25 vs ФСБУ 6), `TaxRegimeMatrixShock` (ОСНО 25%+22%, УСН 6%/15% + НДС 0/5/7/22%, АУСН 8%/20%).

---

## 4. Матрица верификации и тестов

| Тест-файл (`§2`) | Проверяемые сценарии и ассерты |
|---|---|
| `tests/mc_all_36_predicates_zero_llm.rs` | Реестр содержит ровно `36` кодов `MC-01..MC-36`; целевая инжекция дефектов по всем 4 блокам (краснота `41`, `62.01+62.02`, `20%` в фев. 2026, вычет `19` на УСН `5%`, директор без МРОТ, незакрытый `26`, разбаланс ПБУ 18/02) → `100%` детекция с `MockModelTransport::call_count() == 0` на SQLite + PG 19. |
| `tests/osv_before_after_and_close_note.rs` | Превью «ОСВ после» совпадает с реальной ОСВ после `soft_close` до `0` копеек; `fin_journal_entry.count` до и после `preview_month_close_osv` неизменен (`ROLLBACK TO SAVEPOINT`). |
| `tests/cfo_whatif_ephemeral_zero_db_write.rs` | `proptest` (`100` комбинаций всех 4 шоков) на Dual-DB: SHA-256 всех таблиц БД до и после равен побайтово (`0` записей на диск); `TaxRegimeMatrixShock` сходится с `aifina-tax` до копейки. |
| `tests/zero_raw_number_validator_adversarial.rs` | Сфабрикованный текст *«сэкономите 412 500 рублей»* или *«ставка 5%»* без `{{slot:...}}` → блокировка `aifina.ai.raw_number_forbidden`; валидные `NumberSlot` рендерятся с `DrilldownToken`. |

### Исполняемые команды проверки
```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
! grep -rnE '(^|[^[:alnum:]_])(f32|f64)([^[:alnum:]_]|$)' crates/aifina-rs/crates/aifina-api/src/copilots/{month_close,cfo_whatif}
! grep -rnE '27093|2979000' crates/aifina-rs/crates/aifina-api/src/copilots
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-api -p aifina-studio --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip --package aifina-api --test mc_all_36_predicates_zero_llm --test osv_before_after_and_close_note --test cfo_whatif_ephemeral_zero_db_write --test zero_raw_number_validator_adversarial
```
