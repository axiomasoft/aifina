# P4.1 · Материал #26 — 3-слойный Zero-Float Google CEL (`cel =0.16.1`), загрузчик `.atcp` v2 (`P9`/TUF/`SAVEPOINT`), 10-табличное ядро `aifina-tax` и CI-бан страновых токенов

> **Карточка задачи:** [`P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md`](../../P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md)
> **Нормативные спеки:** [`v2/01 Rust ERP SDK`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/02 Universal Tax Engine & Packs`](../../../../specs/v2/02-universal-tax-engine-and-packs.md) · [`aifina-tax.wit`](../../../../examples/wit/aifina-tax.wit) · [`atcp-v2-manifest.schema.json`](../../../../examples/schemas/atcp-v2-manifest.schema.json) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1 Locked Write Set и границы слоёв DAG
`crates/aifina-tax` расположен на **Уровне 3 DAG** (`#![forbid(unsafe_code)]`, `0` зависимостей от `axum`/`sqlx`/`rusqlite`/`tokio`, `0` страновых токенов, `0` типов `f32`/`f64`).

| Путь файла | Ответственность |
|---|---|
| `contracts/wit/aifina-tax.wit` | Канонический контракт `package aifina:tax@1.0.0;` (`types`, `streaming::stream-compiler`, `world country-tax-pack`), WASI 0.2 sync, 0 host-импортов |
| `crates/aifina-rs/Cargo.toml` | Регистрация `crates/aifina-tax` и workspace-пины `cel = "=0.16.1"`, `wasmtime = "=51.0.1"`, `wasmtime-wasi = "=51.0.1"`, `wasmparser = "0.228"`, `tough = "0.24.0"` |
| `crates/aifina-rs/crates/aifina-tax/Cargo.toml` | Уровень 3 DAG: только `aifina-core`, `aifina-ports`, `aifina-authz`, `aifina-org`, `aifina-parties`, `cel`, `ed25519-dalek`, `sha2`, `serde_json_canonicalizer`, `jsonschema`, `zip` (no-default-features, deflate) |
| `crates/aifina-rs/crates/aifina-tax/src/cel_evaluator.rs` | 3-слойный Zero-Float Google CEL (`scan_forbidden_float_tokens`, `validate_zero_float_ast`, `Env::default()` + non-float overloads + integer-only host/KS functions, `VariableResolver` + `DualDeterministicGuard` + output float trap) |
| `crates/aifina-rs/crates/aifina-tax/src/calculator.rs` | Чистый `i128`-калькулятор `RationalRate` (`den > 0`), `min_amount_minor`/`max_amount_minor`, 5 канонических `RoundingMode` (без `Default`) |
| `crates/aifina-rs/crates/aifina-tax/src/atcp/archive_guard.rs` | Потоковый `BoundedZipReader`, `ParserLimits`, закон `P9`, JCS RFC 8785 верификация манифеста и per-file SHA-256 |
| `crates/aifina-rs/crates/aifina-tax/src/atcp/tuf_verifier.rs` | 4-ролевой TUF PureEdDSA Ed25519 (`root`/`targets`/`snapshot`/`timestamp`), `TrustedImportClock`, 90d Air-Gap окно, `INV-REGC-9` |
| `crates/aifina-rs/crates/aifina-tax/src/atcp/overlay_composer.rs` | Композиция `federal_base` + `regional_overlay`, `parent_base_version_range`, whitelist `extension_slots`, `TerritoryCoverageState` |
| `crates/aifina-rs/crates/aifina-tax/src/atcp/savepoint_installer.rs` | 4-case матрица версий + `SAVEPOINT sp_atcp_golden` (`F05`) + битемпоральный insert-only накат |
| `crates/aifina-rs/crates/aifina-tax/src/engine.rs` | Трейт `TaxEngine` (строго 7 методов) + `UniversalTaxEngine` |
| `crates/aifina-rs/crates/aifina-tax/src/store_port.rs` | Чистый `TaxStorePort` (10 таблиц + `tax_return_snapshot`, `tax_return_file`, `tax_control_finding`, `tax_pack_apply_log`, `tax_amendment_proposal`) |
| `crates/aifina-rs/crates/aifina-tax/src/wasm_pack_bridge.rs` | Чистый порт `CountryTaxPackRunner` (batch prefetch, 0 N+1) |
| `crates/aifina-rs/crates/aifina-tax/migrations/{pg,sqlite}/0012_universal_tax_10_tables_and_locks.sql` | Dual-DB DDL 10 таблиц + WORM-таблицы деклараций + триггеры `FILED_LOCKED`/`WORM`/`no_delete` + PG 19 Paired `FORCE RLS` |
| `crates/aifina-rs/crates/aifina-wasm-host/src/tax_pack_host.rs` | Реализация `CountryTaxPackRunner` на `Wasmtime =51.0.1` (`p2` ONLY), AOT `.cwasm` + `memfd` seals, `wasm_wide_arithmetic(true)`, `wasmparser` 0 float-опкодов |
| `crates/aifina-rs/crates/aifina-store-{pg,sqlite}/src/tax_store.rs` | Адаптеры `TaxStorePort` поверх `TenantTx` (1-RTT 8-GUC) и `sqlite3mc 2.7.1` |

### 1.2 Точные пины `crates/aifina-rs/crates/aifina-tax/Cargo.toml`
```toml
[package]
name = "aifina-tax"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lints]
workspace = true # unsafe_code = "forbid", clippy::float_arithmetic = "deny", lossy_float_literal = "deny"

[dependencies]
aifina-core    = { workspace = true }
aifina-ports   = { workspace = true }
aifina-authz   = { workspace = true }
aifina-org     = { workspace = true }
aifina-parties = { workspace = true }

# Строго cel =0.16.1 с default-features = false (0 chrono/chrono-tz, 0 regex, 0 ext_encoders, 0 json->f64).
# Запрещены: cel-interpreter 0.10, cel-cxx, chrono, serde_jcs 0.1.
cel                       = { workspace = true } # "=0.16.1", default-features = false
serde_json_canonicalizer  = { workspace = true } # "=0.4.1"
jsonschema                = { workspace = true } # "0.28"
ed25519-dalek             = { workspace = true } # "2.1", default-features = false, ["std"]
sha2                      = { workspace = true } # "0.10"
hex                       = { workspace = true } # "0.4"
serde                     = { workspace = true }
serde_json                = { workspace = true }
thiserror                 = { workspace = true }
tracing                   = { workspace = true }
zip                       = { version = "2.4", default-features = false, features = ["deflate"] } # >= 2.3 закрывает CVE-2025-29787; `ZipArchive::extract*` запрещён — только потоковое чтение `by_index`
# `tough` НЕ подключается к aifina-tax (async/tokio-зависим, нарушает Уровень 3 DAG): TUF-проверка .atcp — на `ed25519-dalek` (§2.2);
# `tough >= 0.24.0` используется только онлайн-фетчером Regulatory Cloud вне aifina-tax.

[dev-dependencies]
proptest = "1.6"
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Трёхслойный Zero-Float Google CEL (`crates/aifina-tax/src/cel_evaluator.rs`)
Полностью юрисдикционно-нейтральный модуль (`0` страновых токенов, `#![forbid(unsafe_code)]`). Использует строго 5 канонических `RoundingMode` из `aifina-core` (без `Default`).

```rust
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aifina_core::{RoundingMode, MAX_MONEY_MINOR};
use cel::common::ast::{
    operators, CallExpr, ComprehensionExpr, EntryExpr, Expr, IdedExpr, LiteralValue, SelectExpr,
    SourceInfo,
};
use cel::context::VariableResolver;
use cel::objects::Map;
use cel::{Context, Env, ExecutionError, Interrupt, Program, RuntimeOptions, Value};
use thiserror::Error;

pub const MAX_EXPR_BYTES: usize = 4_096;
pub const MAX_AST_DEPTH: usize = 16;
pub const MAX_AST_NODES: usize = 256;
pub const MAX_COMPREHENSION_DEPTH: usize = 2;
pub const MAX_CEL_ITERATIONS: usize = 1_024;
pub const MAX_POLL_STEPS: u32 = 2_048;
pub const RULE_TIMEOUT_MICROS: u64 = 100;

/// Разрешены строго 5 канонических вариантов из `v2/01 §5` и `v2/02 §2` (без `Default`).
pub fn parse_rounding_mode_strict(code: &str) -> Result<RoundingMode, CelStagingError> {
    match code {
        "HALF_UP" => Ok(RoundingMode::HalfUp),
        "HALF_EVEN" => Ok(RoundingMode::HalfEven),
        "FLOOR" => Ok(RoundingMode::Floor),
        "CEIL" => Ok(RoundingMode::Ceil),
        "WHOLE_UNIT_HALF_UP" => Ok(RoundingMode::WholeUnitHalfUp),
        other => Err(CelStagingError::InvalidRoundingMode(other.to_owned())),
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CelStagingError {
    #[error("expression byte length {0} exceeds MAX_EXPR_BYTES ({MAX_EXPR_BYTES})")]
    ExpressionTooLong(usize),
    #[error("CEL parse failed: {0}")]
    ParseFailed(String),
    #[error("forbidden floating-point literal at expr_id={expr_id}: `{snippet}`")]
    ForbiddenFloatLiteral { expr_id: u64, snippet: String },
    #[error("forbidden function or operator `{name}` at expr_id={expr_id}")]
    ForbiddenCall { expr_id: u64, name: String },
    #[error("raw division/modulo `{op}` is forbidden at expr_id={expr_id}; use mul_rational/mul_div_round with explicit RoundingMode")]
    ForbiddenRawDivision { expr_id: u64, op: String },
    #[error("rational helper `{func}` at expr_id={expr_id} requires literal RoundingMode as last argument")]
    NonLiteralRoundingMode { expr_id: u64, func: String },
    #[error("invalid RoundingMode `{0}` (defaults forbidden)")]
    InvalidRoundingMode(String),
    #[error("AST depth {depth} exceeds MAX_AST_DEPTH ({MAX_AST_DEPTH})")]
    MaxDepthExceeded { depth: usize },
    #[error("AST node count {nodes} exceeds MAX_AST_NODES ({MAX_AST_NODES})")]
    MaxNodesExceeded { nodes: usize },
    #[error("comprehension nesting {depth} exceeds MAX_COMPREHENSION_DEPTH ({MAX_COMPREHENSION_DEPTH})")]
    MaxComprehensionDepthExceeded { depth: usize },
}

#[derive(Debug, Error)]
pub enum CelEvalError {
    #[error("deterministic poll budget exhausted ({MAX_POLL_STEPS})")]
    StepBudgetExhausted,
    #[error("hardware watchdog timeout (> {RULE_TIMEOUT_MICROS} us)")]
    WatchdogTimeout,
    #[error("runtime produced forbidden Value::Float")]
    ForbiddenRuntimeFloat,
    #[error("invalid output type: expected `{expected}`")]
    InvalidOutputType { expected: &'static str },
    #[error("CEL execution error: {0}")]
    Execution(String),
}

const FORBIDDEN_CALLS: &[&str] = &[
    "double",
    "dyn",
    "timestamp",
    "duration",
    "matches",
    "_/_",
    "_%_",
];

pub fn allowed_cel_whitelist() -> BTreeSet<&'static str> {
    BTreeSet::from([
        operators::LOGICAL_AND,
        operators::LOGICAL_OR,
        operators::LOGICAL_NOT,
        operators::CONDITIONAL,
        operators::EQUALS,
        operators::NOT_EQUALS,
        operators::LESS,
        operators::LESS_EQUALS,
        operators::GREATER,
        operators::GREATER_EQUALS,
        operators::ADD,
        operators::SUBSTRACT,
        operators::MULTIPLY,
        operators::NEGATE,
        operators::IN,
        operators::INDEX,
        operators::HAS,
        operators::NOT_STRICTLY_FALSE, // генерируется макросами all() / exists()
        "size",
        "contains",
        "startsWith",
        "endsWith",
        "int",
        "string",
        "bool",
        // 6 канонических host-функций (`v2/02 §4.2`) + integer-only helpers
        "money_minor",
        "mul_rational",
        "mul_div_round",
        "apply_rate",
        "pct_share",
        "max_minor",
        "min_minor",
        "max_i64",
        "min_i64",
        "date_between",
        "tag_sum",
        "threshold_ratio_bps",
        // Read-only привязки контрольных соотношений (`P4.1 §3.3`) поверх BTreeMap снапшота
        "read_cell",
        "sum_rows",
        "group_sum",
        "read_prev_period_cell",
        "read_peer_cell",
        "lookup_catalog_attr",
        "submission_exists",
    ])
}

/// Layer 1A: Лексический pre-scan отсекает float-литералы (`0.22`, `.5`, `1e-5`) вне обычных,
/// raw (`r"..."`) и triple-quoted (`"""..."""`) строковых литералов CEL.
pub fn scan_forbidden_float_tokens(src: &str) -> Result<(), CelStagingError> {
    if src.len() > MAX_EXPR_BYTES {
        return Err(CelStagingError::ExpressionTooLong(src.len()));
    }
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let is_raw = (b[i] == b'r' || b[i] == b'R')
            && i + 1 < b.len()
            && (b[i + 1] == b'"' || b[i + 1] == b'\'');
        if is_raw || b[i] == b'"' || b[i] == b'\'' {
            if is_raw {
                i += 1;
            }
            let q = b[i];
            let triple = i + 2 < b.len() && b[i + 1] == q && b[i + 2] == q;
            i += if triple { 3 } else { 1 };
            while i < b.len() {
                if !is_raw && b[i] == b'\\' {
                    i = (i + 2).min(b.len());
                    continue;
                }
                if triple {
                    if i + 2 < b.len() && b[i] == q && b[i + 1] == q && b[i + 2] == q {
                        i += 3;
                        break;
                    }
                } else if b[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b[i] == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit() {
            return Err(CelStagingError::ForbiddenFloatLiteral {
                expr_id: i as u64,
                snippet: src[i..src.len().min(i + 12)].to_owned(),
            });
        }
        if b[i].is_ascii_digit() {
            let start = i;
            let prev_ident =
                start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_');
            if !prev_ident {
                if b[i] == b'0' && i + 1 < b.len() && (b[i + 1] == b'x' || b[i + 1] == b'X') {
                    i += 2;
                    while i < b.len() && b[i].is_ascii_hexdigit() {
                        i += 1;
                    }
                    continue;
                }
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i < b.len() && (b[i] == b'.' || b[i] == b'e' || b[i] == b'E') {
                    return Err(CelStagingError::ForbiddenFloatLiteral {
                        expr_id: start as u64,
                        snippet: src[start..src.len().min(i + 8)].to_owned(),
                    });
                }
                continue;
            }
        }
        i += 1;
    }
    Ok(())
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AstMetrics {
    pub max_depth: usize,
    pub node_count: usize,
    pub max_comprehension_depth: usize,
}

/// Layer 1B: Статическая ревизия скомпилированного `IdedExpr` AST (fail-closed при staging `.atcp`).
pub fn validate_zero_float_ast(program: &Program) -> Result<AstMetrics, CelStagingError> {
    let whitelist = allowed_cel_whitelist();
    let src_info = program.source_info();
    let mut metrics = AstMetrics::default();
    walk_ast(program.expression(), 1, 0, src_info, &whitelist, &mut metrics)?;
    for f in program.references().functions() {
        if FORBIDDEN_CALLS.contains(&f) || !whitelist.contains(f) {
            return Err(CelStagingError::ForbiddenCall {
                expr_id: 0,
                name: f.to_owned(),
            });
        }
    }
    Ok(metrics)
}

fn walk_ast(
    node: &IdedExpr,
    depth: usize,
    comp_depth: usize,
    src_info: &SourceInfo,
    whitelist: &BTreeSet<&'static str>,
    metrics: &mut AstMetrics,
) -> Result<(), CelStagingError> {
    if depth > MAX_AST_DEPTH {
        return Err(CelStagingError::MaxDepthExceeded { depth });
    }
    metrics.node_count += 1;
    if metrics.node_count > MAX_AST_NODES {
        return Err(CelStagingError::MaxNodesExceeded {
            nodes: metrics.node_count,
        });
    }
    metrics.max_depth = metrics.max_depth.max(depth);
    metrics.max_comprehension_depth = metrics.max_comprehension_depth.max(comp_depth);

    match &node.expr {
        Expr::Literal(LiteralValue::Double(_)) => {
            let snippet = src_info
                .offset_for(node.id)
                .and_then(|(s, e)| src_info.source.get(s as usize..e as usize))
                .unwrap_or("<double>")
                .to_owned();
            return Err(CelStagingError::ForbiddenFloatLiteral {
                expr_id: node.id,
                snippet,
            });
        }
        Expr::Literal(_) | Expr::Ident(_) | Expr::Unspecified => {}
        Expr::Select(SelectExpr { operand, .. }) => {
            walk_ast(operand, depth + 1, comp_depth, src_info, whitelist, metrics)?;
        }
        Expr::Call(CallExpr {
            func_name,
            target,
            args,
        }) => {
            let fname = func_name.as_str();
            if fname == operators::DIVIDE || fname == operators::MODULO {
                return Err(CelStagingError::ForbiddenRawDivision {
                    expr_id: node.id,
                    op: fname.to_owned(),
                });
            }
            if FORBIDDEN_CALLS.contains(&fname) || !whitelist.contains(fname) {
                return Err(CelStagingError::ForbiddenCall {
                    expr_id: node.id,
                    name: fname.to_owned(),
                });
            }
            // Обязательная статическая проверка строкового литерала RoundingMode для рациональных вызовов
            if matches!(fname, "mul_rational" | "mul_div_round" | "apply_rate") {
                if args.len() != 4 {
                    return Err(CelStagingError::NonLiteralRoundingMode {
                        expr_id: node.id,
                        func: fname.to_owned(),
                    });
                }
                match &args[3].expr {
                    Expr::Literal(LiteralValue::String(mode)) => {
                        parse_rounding_mode_strict(mode)?;
                    }
                    _ => {
                        return Err(CelStagingError::NonLiteralRoundingMode {
                            expr_id: node.id,
                            func: fname.to_owned(),
                        });
                    }
                }
            }
            if let Some(t) = target {
                walk_ast(t, depth + 1, comp_depth, src_info, whitelist, metrics)?;
            }
            for arg in args {
                walk_ast(arg, depth + 1, comp_depth, src_info, whitelist, metrics)?;
            }
        }
        Expr::List(list) => {
            for elem in &list.elements {
                walk_ast(elem, depth + 1, comp_depth, src_info, whitelist, metrics)?;
            }
        }
        Expr::Map(map) => {
            for entry in &map.entries {
                if let EntryExpr::MapEntry(kv) = &entry.expr {
                    walk_ast(&kv.key, depth + 1, comp_depth, src_info, whitelist, metrics)?;
                    walk_ast(&kv.value, depth + 1, comp_depth, src_info, whitelist, metrics)?;
                }
            }
        }
        Expr::Struct(st) => {
            for entry in &st.entries {
                if let EntryExpr::StructField(sf) = &entry.expr {
                    walk_ast(&sf.value, depth + 1, comp_depth, src_info, whitelist, metrics)?;
                }
            }
        }
        Expr::Comprehension(ComprehensionExpr {
            iter_range,
            accu_init,
            loop_cond,
            loop_step,
            result,
            ..
        }) => {
            let next_comp = comp_depth + 1;
            if next_comp > MAX_COMPREHENSION_DEPTH {
                return Err(CelStagingError::MaxComprehensionDepthExceeded { depth: next_comp });
            }
            walk_ast(iter_range, depth + 1, next_comp, src_info, whitelist, metrics)?;
            walk_ast(accu_init, depth + 1, next_comp, src_info, whitelist, metrics)?;
            walk_ast(loop_cond, depth + 1, next_comp, src_info, whitelist, metrics)?;
            walk_ast(loop_step, depth + 1, next_comp, src_info, whitelist, metrics)?;
            walk_ast(result, depth + 1, next_comp, src_info, whitelist, metrics)?;
        }
    }
    Ok(())
}

/// Точная i128-рациональная арифметика (0 float, 0 скрытых дефолтов, поддержка WholeUnitHalfUp).
/// `currency_exponent` — ISO 4217 экспонента валюты строки (`0..=6`, как `reporting_exponent` в DDL);
/// `WholeUnitHalfUp` округляет до `10^currency_exponent` minor units (0 захардкоженной сотни — ядро страново-нейтрально).
pub fn mul_rational_i128(
    minor: i64,
    rate_num: i64,
    rate_den: i64,
    mode: RoundingMode,
    currency_exponent: u8,
) -> Result<i64, &'static str> {
    if minor.unsigned_abs() > MAX_MONEY_MINOR as u64 {
        return Err("minor input exceeds MAX_MONEY_MINOR");
    }
    if rate_den <= 0 {
        return Err("rate_den must be strictly positive");
    }
    if currency_exponent > 6 {
        return Err("currency_exponent out of 0..=6");
    }
    let minor_per_unit: u128 = 10_u128.pow(u32::from(currency_exponent));
    let prod = (minor as i128)
        .checked_mul(rate_num as i128)
        .ok_or("i128 multiplication overflow")?;
    if prod == 0 {
        return Ok(0);
    }
    let neg = prod < 0;
    let abs_prod = prod.unsigned_abs();
    let abs_den = rate_den as u128;

    let rounded_abs: u128 = match mode {
        RoundingMode::WholeUnitHalfUp => {
            // Округление до целых основных единиц (10^currency_exponent minor units) по HalfUp
            let unit_den = abs_den.checked_mul(minor_per_unit).ok_or("unit_den overflow")?;
            let whole_q = abs_prod / unit_den;
            let whole_r = abs_prod % unit_den;
            let whole = if whole_r.checked_mul(2).ok_or("r*2 overflow")? >= unit_den {
                whole_q + 1
            } else {
                whole_q
            };
            whole.checked_mul(minor_per_unit).ok_or("whole*unit overflow")?
        }
        other => {
            let q = abs_prod / abs_den;
            let r = abs_prod % abs_den;
            if r == 0 {
                q
            } else {
                let twice_r = r.checked_mul(2).ok_or("r*2 overflow")?;
                let inc = match other {
                    RoundingMode::HalfUp => twice_r >= abs_den,
                    RoundingMode::HalfEven => twice_r > abs_den || (twice_r == abs_den && (q & 1) == 1),
                    RoundingMode::Floor => neg,
                    RoundingMode::Ceil => !neg,
                    RoundingMode::WholeUnitHalfUp => unreachable!(),
                };
                q + u128::from(inc)
            }
        }
    };

    let signed: i128 = if neg { -(rounded_abs as i128) } else { rounded_abs as i128 };
    if signed.abs() > MAX_MONEY_MINOR as i128 {
        return Err("result exceeds MAX_MONEY_MINOR");
    }
    Ok(signed as i64)
}

/// Строгий пролептический парсер YYYY-MM-DD (алгоритм Говарда Хиннанта, без chrono/TZ).
pub fn parse_iso_date_epoch_days(s: &str) -> Result<i64, &'static str> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return Err("date must match strict YYYY-MM-DD");
    }
    let parse_u = |sl: &[u8]| -> Result<i64, &'static str> {
        let mut v = 0_i64;
        for &c in sl {
            if !c.is_ascii_digit() {
                return Err("non-ASCII digit in date");
            }
            v = v * 10 + i64::from(c - b'0');
        }
        Ok(v)
    };
    let y = parse_u(&b[0..4])?;
    let m = parse_u(&b[5..7])?;
    let d = parse_u(&b[8..10])?;
    if !(1..=12).contains(&m) {
        return Err("month out of 01..=12");
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let max_d = match m {
        2 => if leap { 29 } else { 28 },
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=max_d).contains(&d) {
        return Err("day out of calendar range");
    }
    let y_adj = y - i64::from(m <= 2);
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Ok(era * 146_097 + doe - 719_468)
}

/// Layer 3: Двойной прерыватель — детерминированный счётчик шагов + отключаемый в `replay` watchdog.
pub struct DualDeterministicGuard {
    polls: AtomicU32,
    max_polls: u32,
    started_at: Instant,
    timeout: Duration,
    enforce_wall_timeout: bool,
    timed_out_flag: AtomicU32,
}

impl DualDeterministicGuard {
    pub fn new(enforce_wall_timeout: bool) -> Self {
        Self {
            polls: AtomicU32::new(0),
            max_polls: MAX_POLL_STEPS,
            started_at: Instant::now(),
            timeout: Duration::from_micros(RULE_TIMEOUT_MICROS),
            enforce_wall_timeout,
            timed_out_flag: AtomicU32::new(0),
        }
    }
}

impl Interrupt for DualDeterministicGuard {
    fn should_interrupt(&self) -> bool {
        let step = self.polls.fetch_add(1, Ordering::Relaxed) + 1;
        if step > self.max_polls {
            return true;
        }
        if self.enforce_wall_timeout && (step & 15) == 0 && self.started_at.elapsed() > self.timeout {
            self.timed_out_flag.store(1, Ordering::Relaxed);
            return true;
        }
        false
    }
}

/// Без `Default`: `currency_exponent` обязан задаваться явно (иначе `WholeUnitHalfUp` молча округлит до 1 minor unit).
/// Все строковые агрегаты (`sum_rows`/`group_sum`) предвычисляются хостом за O(N) — CEL-правила не итерируют сырые строки.
#[derive(Debug, Clone)]
pub struct PreloadedCelSnapshot {
    pub currency_exponent: u8,
    pub tag_sums: Arc<BTreeMap<Arc<str>, i64>>,
    /// (collection, field, filter_key) -> сумма; `filter_key = ""` — все строки.
    pub row_sums: Arc<BTreeMap<(Arc<str>, Arc<str>, Arc<str>), i64>>,
    /// (collection, field, group_key) -> сумма группы.
    pub group_sums: Arc<BTreeMap<(Arc<str>, Arc<str>, Arc<str>), i64>>,
    /// (form_code, section, line, period_shift) -> значение ячейки смежной формы.
    pub peer_cells: Arc<BTreeMap<(Arc<str>, Arc<str>, Arc<str>, i64), i64>>,
    pub cells: Arc<BTreeMap<(Arc<str>, Arc<str>), i64>>,
    pub prev_cells: Arc<BTreeMap<(Arc<str>, Arc<str>), i64>>,
    pub catalog_attrs: Arc<BTreeMap<(Arc<str>, Arc<str>, Arc<str>), Arc<str>>>,
    pub submissions: Arc<BTreeSet<(Arc<str>, Arc<str>, Arc<str>)>>,
}

/// Layer 2: Построение изолированного `Env::default()` без float-перегрузок + лимит 1_024 итераций.
/// (Комментарии в `src/**` не должны содержать токены `f32`/`f64` — их ловит гейт `rg '\b(f32|f64)\b'`.)
pub fn build_zero_float_env(
    register_non_float_core_ops: fn(&mut Env) -> Result<(), CelStagingError>,
) -> Result<Arc<Env>, CelStagingError> {
    let mut env = Env::default();
    register_non_float_core_ops(&mut env)?;
    env.set_error_on_duplicate_map_keys(true);
    env.set_options(RuntimeOptions::default().with_max_iterations(MAX_CEL_ITERATIONS));
    Ok(Arc::new(env))
}

/// Точная трихотомия до 1 минорной единицы вокруг 10_000 bps (`v2/02 §4.2`):
/// acc < lim => <= 9_999; acc == lim => 10_000; acc > lim => >= 10_001.
pub fn compute_threshold_ratio_bps(accumulated_minor: i64, limit_minor: i64) -> Result<i64, &'static str> {
    if limit_minor <= 0 {
        return Err("limit_minor must be > 0");
    }
    if accumulated_minor <= 0 {
        return Ok(0);
    }
    let acc = accumulated_minor as i128;
    let lim = limit_minor as i128;
    let bps = if acc == lim {
        10_000_i128
    } else if acc < lim {
        ((acc * 10_000) / lim).min(9_999)
    } else {
        ((acc * 10_000 + lim - 1) / lim).max(10_001)
    };
    i64::try_from(bps).map_err(|_| "bps i64 overflow")
}

/// Компиляция и staging-аудит CEL-выражения (Layer 1A + Layer 1B).
pub fn compile_staged_cel(env: &Env, source: &str) -> Result<Program, CelStagingError> {
    scan_forbidden_float_tokens(source)?;
    let program = env
        .compile(source)
        .map_err(|e| CelStagingError::ParseFailed(e.to_string()))?;
    let _metrics = validate_zero_float_ast(&program)?;
    Ok(program)
}

fn value_contains_float(v: &Value) -> bool {
    match v {
        Value::Float(_) => true,
        Value::List(items) => items.iter().any(value_contains_float),
        Value::Map(Map { map }) => map.values().any(value_contains_float),
        _ => false,
    }
}

/// Layer 3 input trap: любой `Value::Float` (в т.ч. вложенный в list/map) из резолвера -> `None` + флаг.
/// Без этого `x > 0` над float-переменной даёт `bool` и проходит output guard (bypass через данные снапшота).
pub struct FloatTrapResolver<'v> {
    inner: &'v dyn VariableResolver,
    tripped: AtomicU32,
}

impl VariableResolver for FloatTrapResolver<'_> {
    fn resolve(&self, variable: &str) -> Option<Value> {
        let v = self.inner.resolve(variable)?;
        if value_contains_float(&v) {
            self.tripped.store(1, Ordering::Relaxed);
            return None; // -> ExecutionError (undeclared reference) -> ForbiddenRuntimeFloat ниже
        }
        Some(v)
    }
}

/// Исполнение скомпилированного CEL-правила с ленивым `VariableResolver`, Layer 2 host-функциями
/// и Layer 3 `DualDeterministicGuard` + input/output `Value::Float` trap.
pub fn eval_cel_zero_float(
    env: Arc<Env>,
    program: &Program,
    resolver: &dyn VariableResolver,
    snap: &PreloadedCelSnapshot,
    enforce_wall_timeout: bool,
) -> Result<Value, CelEvalError> {
    // guard и trap объявляются ДО ctx: заимствования обязаны пережить Context (dropck, обратный порядок drop).
    let guard = DualDeterministicGuard::new(enforce_wall_timeout);
    let trap = FloatTrapResolver { inner: resolver, tripped: AtomicU32::new(0) };
    let mut ctx = Context::with_env(env);
    ctx.set_variable_resolver(&trap);
    register_integer_host_functions(&mut ctx, snap)?;
    ctx.set_interrupt(&guard);

    let val = match program.execute(&ctx) {
        Ok(v) => v,
        Err(ExecutionError::Interrupted) => {
            return if guard.timed_out_flag.load(Ordering::Relaxed) == 1 {
                Err(CelEvalError::WatchdogTimeout)
            } else {
                Err(CelEvalError::StepBudgetExhausted)
            };
        }
        Err(_) if trap.tripped.load(Ordering::Relaxed) == 1 => {
            return Err(CelEvalError::ForbiddenRuntimeFloat);
        }
        Err(e) => return Err(CelEvalError::Execution(e.to_string())),
    };

    if matches!(val, Value::Float(_)) {
        return Err(CelEvalError::ForbiddenRuntimeFloat);
    }
    if enforce_wall_timeout && guard.started_at.elapsed() > guard.timeout {
        return Err(CelEvalError::WatchdogTimeout);
    }
    Ok(val)
}

fn register_integer_host_functions<'p, 'v>(
    ctx: &mut Context<'p, 'v>,
    snap: &PreloadedCelSnapshot,
) -> Result<(), CelEvalError> {
    let map_decl = |e: cel::DeclarationError| CelEvalError::Execution(e.to_string());

    // `v2/02 §4.2`: money_minor(amount_str) — wire-строка minor units (`^-?(0|[1-9][0-9]{0,14})$`, 0 `+`, 0 пробелов, 0 `.`/`e`).
    ctx.add_function("money_minor", |s: Arc<String>| -> Result<i64, ExecutionError> {
        let b = s.as_bytes();
        let digits = b.strip_prefix(b"-").unwrap_or(b);
        let canonical = !digits.is_empty()
            && digits.len() <= 15
            && digits.iter().all(u8::is_ascii_digit)
            && (digits.len() == 1 || digits[0] != b'0')
            && !(b.len() != digits.len() && digits == b"0");
        if !canonical {
            return Err(ExecutionError::function_error("money_minor", "non-canonical decimal minor string"));
        }
        let m: i64 = s.parse().map_err(|_| ExecutionError::function_error("money_minor", "parse"))?;
        if m.unsigned_abs() > MAX_MONEY_MINOR as u64 {
            return Err(ExecutionError::function_error("money_minor", "out of bounds"));
        }
        Ok(m)
    }).map_err(map_decl)?;

    let exp = snap.currency_exponent;
    for alias in ["mul_rational", "mul_div_round", "apply_rate"] {
        ctx.add_function(
            alias,
            move |minor: i64, num: i64, den: i64, mode: Arc<String>| -> Result<i64, ExecutionError> {
                let rm = parse_rounding_mode_strict(&mode)
                    .map_err(|e| ExecutionError::function_error(alias, e.to_string()))?;
                mul_rational_i128(minor, num, den, rm, exp)
                    .map_err(|e| ExecutionError::function_error(alias, e))
            },
        ).map_err(map_decl)?;
    }

    ctx.add_function("pct_share", |part: i64, total: i64| -> Result<i64, ExecutionError> {
        compute_threshold_ratio_bps(part, total)
            .map_err(|e| ExecutionError::function_error("pct_share", e))
    }).map_err(map_decl)?;

    for alias in ["max_minor", "max_i64"] {
        ctx.add_function(alias, move |a: i64, b: i64| -> Result<i64, ExecutionError> {
            if a.unsigned_abs() > MAX_MONEY_MINOR as u64 || b.unsigned_abs() > MAX_MONEY_MINOR as u64 {
                return Err(ExecutionError::function_error(alias, "out of bounds"));
            }
            Ok(a.max(b))
        }).map_err(map_decl)?;
    }

    for alias in ["min_minor", "min_i64"] {
        ctx.add_function(alias, move |a: i64, b: i64| -> Result<i64, ExecutionError> {
            if a.unsigned_abs() > MAX_MONEY_MINOR as u64 || b.unsigned_abs() > MAX_MONEY_MINOR as u64 {
                return Err(ExecutionError::function_error(alias, "out of bounds"));
            }
            Ok(a.min(b))
        }).map_err(map_decl)?;
    }

    ctx.add_function(
        "date_between",
        |d: Arc<String>, from: Arc<String>, to: Arc<String>| -> Result<bool, ExecutionError> {
            let dv = parse_iso_date_epoch_days(&d).map_err(|e| ExecutionError::function_error("date_between", e))?;
            let fv = parse_iso_date_epoch_days(&from).map_err(|e| ExecutionError::function_error("date_between", e))?;
            let tv = parse_iso_date_epoch_days(&to).map_err(|e| ExecutionError::function_error("date_between", e))?;
            if fv > tv {
                return Err(ExecutionError::function_error("date_between", "from > to"));
            }
            Ok(dv >= fv && dv <= tv)
        },
    ).map_err(map_decl)?;

    let tags = Arc::clone(&snap.tag_sums);
    ctx.add_function("tag_sum", move |code: Arc<String>| -> Result<i64, ExecutionError> {
        let v = tags.get(code.as_str()).copied().unwrap_or(0);
        if v.unsigned_abs() > MAX_MONEY_MINOR as u64 {
            return Err(ExecutionError::function_error("tag_sum", "out of bounds"));
        }
        Ok(v)
    }).map_err(map_decl)?;

    // `v2/02 §4.2`: threshold_ratio_bps(numerator_minor, denominator_minor) — строго 2 аргумента i64.
    ctx.add_function("threshold_ratio_bps", |num: i64, den: i64| -> Result<i64, ExecutionError> {
        compute_threshold_ratio_bps(num, den)
            .map_err(|e| ExecutionError::function_error("threshold_ratio_bps", e))
    }).map_err(map_decl)?;

    let rows = Arc::clone(&snap.row_sums);
    ctx.add_function(
        "sum_rows",
        move |coll: Arc<String>, field: Arc<String>, filter: Arc<String>| -> Result<i64, ExecutionError> {
            Ok(rows
                .get(&(Arc::from(coll.as_str()), Arc::from(field.as_str()), Arc::from(filter.as_str())))
                .copied()
                .unwrap_or(0))
        },
    ).map_err(map_decl)?;

    let groups = Arc::clone(&snap.group_sums);
    ctx.add_function(
        "group_sum",
        move |coll: Arc<String>, field: Arc<String>, group: Arc<String>| -> Result<i64, ExecutionError> {
            Ok(groups
                .get(&(Arc::from(coll.as_str()), Arc::from(field.as_str()), Arc::from(group.as_str())))
                .copied()
                .unwrap_or(0))
        },
    ).map_err(map_decl)?;

    let peers = Arc::clone(&snap.peer_cells);
    ctx.add_function(
        "read_peer_cell",
        move |form: Arc<String>, section: Arc<String>, line: Arc<String>, shift: i64| -> Result<i64, ExecutionError> {
            if !(-12..=0).contains(&shift) {
                return Err(ExecutionError::function_error("read_peer_cell", "period_shift out of -12..=0"));
            }
            Ok(peers
                .get(&(Arc::from(form.as_str()), Arc::from(section.as_str()), Arc::from(line.as_str()), shift))
                .copied()
                .unwrap_or(0))
        },
    ).map_err(map_decl)?;

    let cells = Arc::clone(&snap.cells);
    ctx.add_function(
        "read_cell",
        move |section: Arc<String>, line: Arc<String>, scale: i64| -> Result<i64, ExecutionError> {
            if scale <= 0 {
                return Err(ExecutionError::function_error("read_cell", "scale must be > 0"));
            }
            let raw = cells
                .get(&(Arc::from(section.as_str()), Arc::from(line.as_str())))
                .copied()
                .unwrap_or(0);
            raw.checked_mul(scale)
                .ok_or_else(|| ExecutionError::function_error("read_cell", "i64 overflow"))
        },
    ).map_err(map_decl)?;

    let prev = Arc::clone(&snap.prev_cells);
    ctx.add_function(
        "read_prev_period_cell",
        move |section: Arc<String>, line: Arc<String>| -> Result<i64, ExecutionError> {
            Ok(prev
                .get(&(Arc::from(section.as_str()), Arc::from(line.as_str())))
                .copied()
                .unwrap_or(0))
        },
    ).map_err(map_decl)?;

    let cats = Arc::clone(&snap.catalog_attrs);
    ctx.add_function(
        "lookup_catalog_attr",
        move |catalog: Arc<String>, key: Arc<String>, attr: Arc<String>| -> Result<Arc<String>, ExecutionError> {
            let val = cats
                .get(&(Arc::from(catalog.as_str()), Arc::from(key.as_str()), Arc::from(attr.as_str())))
                .map(|s| Arc::new(s.to_string()))
                .unwrap_or_else(|| Arc::new(String::new()));
            Ok(val)
        },
    ).map_err(map_decl)?;

    let subs = Arc::clone(&snap.submissions);
    ctx.add_function(
        "submission_exists",
        move |form: Arc<String>, period: Arc<String>, states: Arc<Vec<Value>>| -> Result<bool, ExecutionError> {
            // `P4.1 §3.3`: submission_exists(form_code, period_key, states: list<string>), любое совпадение -> true.
            for st in states.iter() {
                let Value::String(st) = st else {
                    return Err(ExecutionError::function_error("submission_exists", "states must be list<string>"));
                };
                if subs.contains(&(Arc::from(form.as_str()), Arc::from(period.as_str()), Arc::from(st.as_str()))) {
                    return Ok(true);
                }
            }
            Ok(false)
        },
    ).map_err(map_decl)?;

    Ok(())
}
```

### 2.2 Потоковый `.atcp` v2 `BoundedZipReader` (`P9`), 4-role TUF Ed25519 и `SAVEPOINT sp_atcp_golden`
```rust
// crates/aifina-rs/crates/aifina-tax/src/atcp/archive_guard.rs
pub const MAX_COMPRESSED_BYTES: u64 = 16_777_216; // 16 MiB
pub const MAX_UNPACKED_BYTES: u64   = 67_108_864; // 64 MiB
pub const MAX_FILES: usize          = 2_048;
pub const MAX_JSON_NESTING: usize   = 24;

const ALLOWED_EXTENSIONS: &[&str] = &[".json", ".xsd", ".typ", ".ttf", ".otf"];
/// Единственные допустимые служебные пути в корне (`v2/02 §4.1`): манифест + отсоединённая подпись.
/// `manifest.jcs.sig` НЕ входит в `files[]` (самоссылка); все прочие записи обязаны быть в `files[]` (лишняя запись -> P9).
const ROOT_CONTROL_FILES: &[&str] = &["manifest.jcs.json", "manifest.jcs.sig"];
const FORBIDDEN_PREFIXES: &[&str] = &["/", "\\"];
/// XSD обязан быть UTF-8 без BOM UTF-16/32 (иначе байтовые маркеры обходятся `<\0!\0D\0...`).
/// Любой атрибут `schemaLocation` проверяется по ЗНАЧЕНИЮ (любые кавычки/пробелы вокруг `=`):
/// значение с `:` (любая схема `http:`/`file:`/`C:`), ведущим `/` или `..` -> P9; разрешены только
/// относительные пути, присутствующие в `files[]`. Дополнительно libxml2 в `aifina-parser-sandbox` работает с
/// `XML_PARSE_NONET` и external entity loader, разрешающим ТОЛЬКО ин-архивные пути (defense-in-depth).
const FORBIDDEN_XSD_MARKERS: &[&str] = &["<!DOCTYPE", "<!ENTITY", "xsl:", "<xs:redefine", "<xs:override"];
/// Typst: дополнительно к маркерам рендер идёт с `PackagePolicy::deny_all()` и World, читающим только `files[]`.
const FORBIDDEN_TYPST_MARKERS: &[&str] = &["\"@preview/", "\"@local/"];

pub fn validate_entry_path_p9(path: &str, unix_mode: Option<u32>) -> Result<(), ProblemDetails> {
    if let Some(m) = unix_mode {
        if (m & 0o170000) == 0o120000 { // S_IFLNK symlink
            return Err(problem_p9("symlink forbidden inside .atcp"));
        }
    }
    // Регистронезависимо (macOS/Windows FS): `TUF/root.json`, `HOOK.WASM`, вложенный `x/tuf/root.json`.
    let p = path.to_ascii_lowercase();
    if p.is_empty() || p.contains('\0') || p.contains('\\') || p.contains(':')
        || p.contains("..") || p.starts_with('.') || p.contains("/.") || p.contains("//")
        || p.split('/').any(|seg| seg == "tuf")
        || FORBIDDEN_PREFIXES.iter().any(|x| p.starts_with(x))
    {
        return Err(problem_p9("path traversal or internal tuf/ entry forbidden"));
    }
    if !ROOT_CONTROL_FILES.contains(&p.as_str()) && !ALLOWED_EXTENSIONS.iter().any(|ext| p.ends_with(ext)) {
        return Err(problem_p9("executable or non-whitelisted extension violates P9"));
    }
    Ok(())
}
```

**Контракт `BoundedZipReader` (обязательные инварианты, fail-closed `aifina.tax.atcp_p9_violation`):**
1. `input.len() <= MAX_COMPRESSED_BYTES` проверяется ДО `ZipArchive::new`; `archive.len() <= MAX_FILES`.
2. Распаковка считает **фактические** байты (`entry.take(remaining_budget + 1)`), а не доверяет `size()` из заголовка; превышение суммарных `MAX_UNPACKED_BYTES` или расхождение фактического размера с `size()` и с `files[].size_bytes` -> отказ.
3. Дубликаты имён записей (после `to_ascii_lowercase` + Unicode NFC) -> отказ (иначе хеш считается по одной записи, а используется другая); имя берётся из центрального каталога (`ZipFile::name()` + `enclosed_name().is_some()`); зашифрованные записи и методы кроме `Stored`/`Deflated` -> отказ.
4. Множество записей архива без `ROOT_CONTROL_FILES` строго равно множеству `files[].path` (ни лишних, ни недостающих); SHA-256 считается по тем же байтам в памяти, что передаются дальше (0 повторного чтения архива — TOCTOU).

**4-ролевая проверка TUF (`atcp/tuf_verifier.rs`, только `ed25519-dalek`):**
```rust
/// Подпись считается над RFC 8785 JCS-байтами `signed`; порог считается по УНИКАЛЬНЫМ keyid,
/// авторизованным для роли (дубликат подписи одного ключа не даёт 2-of-3).
pub fn verify_role_threshold(
    signed_jcs: &[u8],
    sigs: &[(String, [u8; 64])],
    authorized: &BTreeMap<String, ed25519_dalek::VerifyingKey>,
    threshold: usize,
) -> Result<(), TufError> {
    let mut ok = BTreeSet::new();
    for (keyid, sig) in sigs {
        let Some(vk) = authorized.get(keyid) else { continue };
        // verify_strict: отвергает неканоничные S и small-order R/A (маллеабельность PureEdDSA).
        if vk.verify_strict(signed_jcs, &ed25519_dalek::Signature::from_bytes(sig)).is_ok() {
            ok.insert(keyid.as_str());
        }
    }
    if threshold == 0 || ok.len() < threshold {
        return Err(TufError::ThresholdNotMet { got: ok.len(), need: threshold });
    }
    Ok(())
}
```
Порядок: `root` (цепочка N->N+1, каждая версия подписана порогами старого И нового root) -> `timestamp` -> `snapshot` -> `targets`; для каждой роли `version >= персистентной` (иначе `aifina.tax.tuf_rollback_detected`) и `expires > TrustedImportClock::now()`; для Air-Gap `exported_at_utc >= max_observed_utc` (иначе `tuf_rollback_detected`). Персистентные версии ролей и `max_observed_utc` продвигаются только в той же внешней транзакции, что и успешная установка.

```rust
// crates/aifina-rs/crates/aifina-tax/src/atcp/savepoint_installer.rs
pub enum VersionMatrixDecision {
    NoopAlreadyInstalled,
    ProceedInstall,
    ErrDigestConflict,
    ErrRollbackDetected,
    ErrMinCoreAbiUnsupported,
}

pub fn classify_version_matrix(
    current: Option<(&SemVer, &str)>,
    incoming_ver: &SemVer,
    incoming_sha256: &str,
    min_core_abi: &SemVer,
    running_core_abi: &SemVer,
) -> VersionMatrixDecision {
    if min_core_abi > running_core_abi {
        return VersionMatrixDecision::ErrMinCoreAbiUnsupported;
    }
    match current {
        None => VersionMatrixDecision::ProceedInstall,
        Some((cur_ver, cur_sha)) if incoming_ver == cur_ver && incoming_sha256 == cur_sha => {
            VersionMatrixDecision::NoopAlreadyInstalled
        }
        Some((cur_ver, _)) if incoming_ver == cur_ver => VersionMatrixDecision::ErrDigestConflict,
        Some((cur_ver, _)) if incoming_ver < cur_ver => VersionMatrixDecision::ErrRollbackDetected,
        Some(_) => VersionMatrixDecision::ProceedInstall,
    }
}
```

**Протокол `SAVEPOINT sp_atcp_golden` (`F05`):**
0. Всё ниже исполняется в ОДНОЙ внешней транзакции под сериализующей блокировкой пары `(org_id, pack_code)`: PG 19 — `SELECT pg_advisory_xact_lock(hashtextextended(org_id || ':' || pack_code, 0))` первым оператором; SQLite — `BEGIN IMMEDIATE`. `classify_version_matrix` читает `current` уже ПОД этой блокировкой (иначе TOCTOU: две параллельные установки проходят матрицу); `UNIQUE (org_id, pack_code, semver)` — лишь backstop.
1. До открытия `SAVEPOINT`: `BoundedZipReader` (`P9`) → JCS RFC 8785 byte-equality check на `manifest.jcs.json` → 4-role TUF PureEdDSA Ed25519 (`root` 365d 2-of-3, `targets` 90d, `snapshot` 14d, `timestamp` 72h, `TrustedImportClock`) → JSON Schema `atcp-v2-manifest.schema.json` → `classify_version_matrix` → `compile_staged_cel` на каждом `condition_cel` и `CONTROL_RATIO` → если есть `wasm_module_sha256`, проверка SHA-256 и `wasmparser` 0 float-опкодов.
2. Открыть `SAVEPOINT sp_atcp_golden;`.
3. Вставить `tax_pack_install (status = 'STAGED')`, закрыть `valid_to` / `superseded_at_ms` заменяемых строк (strictly insert-only, `0 DELETE`), вставить новые `tax_jurisdiction`, `tax_regime`, `tax_rule`.
4. Прогнать все `golden_tests/*.json` внутри транзакции через `UniversalTaxEngine::quote`, `CelEvaluator` и `XsdBridge`.
5. При расхождении `>= 1` minor unit → `ROLLBACK TO SAVEPOINT sp_atcp_golden; RELEASE SAVEPOINT sp_atcp_golden;` → вне откаченного savepoint записать `tax_pack_apply_log (golden_passed = false)` → **`COMMIT` внешней транзакции** (она содержит только строку лога; иначе возврат `Err` приведёт к `ROLLBACK` вызывающим кодом и потере лога) → только после этого вернуть `422 aifina.tax.atcp_golden_dry_run_failed`.
6. При `100%` pass → перевести новый пакет в `ACTIVE`, предыдущий `ACTIVE` — в `SUPERSEDED`, `RELEASE SAVEPOINT sp_atcp_golden;`, записать `tax_pack_apply_log (golden_passed = true)`, продвинуть версии TUF-ролей / `max_observed_utc` и `COMMIT`.

### 2.3 Хост `Wasmtime =51.0.1` + `wasmparser` 0-float Gate (`aifina-wasm-host/src/tax_pack_host.rs`)
```rust
// crates/aifina-rs/crates/aifina-wasm-host/src/tax_pack_host.rs
use wasmtime::{Config, Engine, StoreLimits, StoreLimitsBuilder};
use wasmparser::{CompositeInnerType, Operator, Parser, Payload, ValType};

pub const TAX_WASM_MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024; // 64 MiB hard StoreLimits
pub const TAX_WASM_MAX_STACK_BYTES: usize  = 2 * 1024 * 1024;  // 2 MiB
pub const TAX_WASM_BATCH_FUEL: u64         = 50_000_000;

pub fn build_tax_wasm_engine() -> wasmtime::Result<Engine> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true)
        .wasm_wide_arithmetic(true)            // 2.41x -> 1.46x vs native x86-64 для i128
        .consume_fuel(true)
        .epoch_interruption(true)
        .memory_init_cow(false)                // одинаковый fuel на x86_64/aarch64
        .cranelift_nan_canonicalization(true)
        .max_wasm_stack(TAX_WASM_MAX_STACK_BYTES);
    Engine::new(&cfg)
}

pub fn build_tax_store_limits() -> StoreLimits {
    StoreLimitsBuilder::new()
        .memory_size(TAX_WASM_MAX_MEMORY_BYTES)
        .memories(1)
        .tables(4)
        .instances(4)
        .trap_on_grow_failure(true)
        .build()
}

/// Fail-closed аудит байткода packs/<iso>.wasm до AOT precompile_component (.cwasm): 0 float-опкодов И 0 float-типов.
/// `contains` (не `starts_with`): ловит конверсии `I32TruncF64S`, `I64TruncSatF32U`, `I64ReinterpretF64`, `I32x4TruncSatF32x4S`.
/// `parse_all` рекурсивно обходит вложенные core-модули компонента.
pub fn audit_wasm_zero_float_opcodes(wasm_bytes: &[u8]) -> Result<(), String> {
    let is_float = |t: ValType| matches!(t, ValType::F32 | ValType::F64);
    for payload in Parser::new(0).parse_all(wasm_bytes) {
        match payload.map_err(|e| e.to_string())? {
            Payload::TypeSection(reader) => {
                for rec_group in reader {
                    for sub in rec_group.map_err(|e| e.to_string())?.into_types() {
                        if let CompositeInnerType::Func(f) = &sub.composite_type.inner {
                            if f.params().iter().chain(f.results()).any(|t| is_float(*t)) {
                                return Err("forbidden float in function signature".into());
                            }
                        }
                    }
                }
            }
            Payload::GlobalSection(reader) => {
                for g in reader {
                    if is_float(g.map_err(|e| e.to_string())?.ty.content_type) {
                        return Err("forbidden float global".into());
                    }
                }
            }
            Payload::CodeSectionEntry(body) => {
                for local in body.get_locals_reader().map_err(|e| e.to_string())? {
                    if is_float(local.map_err(|e| e.to_string())?.1) {
                        return Err("forbidden float local".into());
                    }
                }
                let mut reader = body.get_operators_reader().map_err(|e| e.to_string())?;
                while !reader.eof() {
                    let op: Operator<'_> = reader.read().map_err(|e| e.to_string())?;
                    let dbg = format!("{op:?}");
                    if dbg.contains("F32") || dbg.contains("F64") {
                        return Err(format!("forbidden float wasm opcode: {dbg}"));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}
```

### 2.4 Критические SQL-триггеры и Paired FORCE RLS (`0012_universal_tax_10_tables_and_locks.sql`)
Полные 10 таблиц строго соответствуют `v2/02 §2` (`tax_jurisdiction`, `tax_pack_install`, `tax_regime`, `tax_filing_unit`, `tax_rule` с `rounding_mode` **без `DEFAULT`**, `tax_period_lock`, `tax_event` с `context_snapshot_jcs TEXT COLLATE "C"`, `tax_ledger_entry`, `tax_entry_tag`, `tax_threshold_state`) плюс WORM-таблицы `tax_return_snapshot` (`CHECK (status IN ('DRAFT_CHECKED', 'REJECTED') OR cel_critical_refusal_count = 0)`), `tax_return_file`, `tax_control_finding`, `tax_pack_apply_log`, `tax_amendment_proposal`.

```sql
-- PostgreSQL 19 (эквивалентные BEFORE INSERT/UPDATE/DELETE триггеры с RAISE(ABORT, ...) в SQLite STRICT)
CREATE OR REPLACE FUNCTION fn_tax_ledger_block_locked() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM tax_period_lock
        WHERE org_id = NEW.org_id
          AND filing_unit_id = NEW.filing_unit_id
          AND reporting_period = NEW.reporting_period
          AND lock_status = 'FILED_LOCKED'
    ) THEN
        RAISE EXCEPTION 'TAX_PERIOD_LOCKED' USING ERRCODE = 'P0001';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_tax_ledger_block_locked
    BEFORE INSERT ON tax_ledger_entry
    FOR EACH ROW EXECUTE FUNCTION fn_tax_ledger_block_locked();

CREATE OR REPLACE FUNCTION fn_tax_worm_forbid_mutation() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'TAX_WORM_IMMUTABLE' USING ERRCODE = 'P0001';
END;
$$;

CREATE TRIGGER trg_tax_ledger_worm
    BEFORE UPDATE OR DELETE ON tax_ledger_entry
    FOR EACH ROW EXECUTE FUNCTION fn_tax_worm_forbid_mutation();

CREATE TRIGGER trg_tax_pack_install_no_delete
    BEFORE DELETE ON tax_pack_install
    FOR EACH ROW EXECUTE FUNCTION fn_tax_worm_forbid_mutation();
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Реестр кодов ошибок RFC 9457 (`urn:aifina:problem:tax:*`)
| Код ошибки | HTTP | Условие срабатывания | `hint` |
|---|---|---|---|
| `aifina.tax.atcp_p9_violation` | 422 | Запрещённое расширение (`.wasm`/`.js`/`.so`), `tuf/`, symlink, `..`, zip-bomb `>64 MiB`, `<!DOCTYPE`/`<!ENTITY`, сетевой `schemaLocation`, `#import "@preview/"` | Пересоберите `.atcp` v2 без исполняемого кода и внешних ссылок; WASM поставляется отдельно |
| `aifina.tax.cel_float_forbidden` | 422 | Литерал `Double`/`0.22`/`1e-5`, вызов `double()`/`_/_`/`_%_`, нелитеральный `RoundingMode` или runtime `Value::Float` | Замените дробные числа на `mul_rational(minor, num, den, "HALF_UP")` с явным режимом округления |
| `aifina.tax.cel_dos_limit_exceeded` | 422 | `len > 4096`, `depth > 16`, `nodes > 256`, `comp_depth > 2`, `iterations > 1024`, `polls > 2048` или `> 100 us` | Упростите предикат `condition_cel` или перенесите итеративный расчёт в `packs/<iso>.wasm` |
| `aifina.tax.manifest_digest_conflict` | 409 | `semver == current && content_sha256 != current` | Не перезаписывайте существующую версию `.atcp`; увеличьте `semver` |
| `aifina.tax.tuf_rollback_detected` | 409 | `semver < current` или понижение `tuf_version` / откат `TrustedImportClock` | Установите актуальный подписанный релиз; даунгрейд заблокирован TUF |
| `aifina.tax.min_core_abi_unsupported` | 422 | `min_core_abi > running_core_abi` | Обновите сервер/клиент `AiFina` до требуемой версии Core SDK |
| `aifina.tax.overlay_parent_incompatible` | 422 | `parent_base_version_range` оверлея не покрывает активный `federal_base` | Сначала установите совместимый базовый федеральный пакет |
| `aifina.tax.overlay_slot_unauthorized` | 422 | Оверлей пытается заполнить слот вне `federal_base.extensionSlots` | Исправьте `populatedSlots` оверлея в пределах разрешённых слотов расширения |
| `aifina.tax.atcp_golden_dry_run_failed` | 422 | Расхождение `>= 1` minor unit в `golden_tests` внутри `SAVEPOINT sp_atcp_golden` | Установка полностью откачена; проверьте `tax_pack_apply_log` и эталонные векторы |
| `aifina.tax.period_locked` | 409 | Попытка `INSERT` в `tax_ledger_entry` для `FILED_LOCKED` периода | Создайте `AmendmentProposal` поверх закрытого периода вместо прямой записи |
| `aifina.tax.ks_critical_refusal` | 422 | `cel_critical_refusal_count > 0` при переводе декларации в `READY_FOR_SIGN` | Исправьте блокирующие расхождения из `tax_control_finding` перед подписанием |

### 3.2 Инварианты безопасности, CVE и кросс-платформенного детерминизма
- **Zero-Float & Cross-Arch Parity (`x86_64` / `aarch64`):** отказ от `f32`/`f64`, использование `BTreeMap` для `tag_sums`/`thresholds`, запрет comprehension по неупорядоченным `Map`, отключение wall-clock `Deadline` в `aifina replay` (`enforce_wall_timeout = false`), `memory_init_cow(false)` и `cranelift_nan_canonicalization(true)` в Wasmtime.
- **CVE-закрытия:** `cel = "=0.16.1"` без `chrono`/`regex` закрывает `RUSTSEC-2026-0543` (`chrono`) и исключает `aho-corasick` unsafe; `wasmtime = "=51.0.1"` + `wasmtime-wasi = "=51.0.1"` (`p2` ONLY) закрывают `CVE-2026-115893` (CVSS 9.9), `CVE-2026-140420`, `RUSTSEC-2026-0638/0639/0646`; `tough >= 0.24.0` закрывает `CVE-2025-2885..2888` и `CVE-2026-6966..6968`.
- **CI-бан страновых токенов (`L03` в `aifina-ci`):** в `crates/aifina-rs/crates/aifina-tax/src/**` запрещены regex `(?i)\b(fns|knd|oktmo|kbk|usn|osno|ausn|psn|kudir|ens|ndfl|fsbu|pbu|76\.av|68\.90)\b`, регистрозависимый `\bRU\b`, кириллица `ФНС|КНД|УСН|ОСНО|КУДиР|ЕНС|76\.АВ|68\.90`, 20-значные КБК `\b\d{20}\b` (не якорный `^…$` — иначе КБК внутри строки не ловится) и ставки `22/122|5/105|7/107`.
- **`INV-REGC-9`:** истечение подписки Плоскости B блокирует импорт новых `.atcp`, но не нарушает локальные расчёты и экспорт по уже установленным пакетам (`exported_stale_pack = true`).

---

## 4. Матрица верификации и тестов

| Тест-функция / файл | Проверяемый инвариант и входные векторы | Ожидаемый результат |
|---|---|---|
| `tests/atcp_security_and_savepoint.rs::rejects_all_8_p9_malicious_archives` | 8 архивов: `hook.wasm`, `calc.js`, `TUF/root.json` (верхний регистр), `../../etc/passwd`, zip-bomb `1 MiB -> 90 MiB` (с ложным `size()` в заголовке), XSD `<!DOCTYPE`, XSD `schemaLocation='http://...'` (одинарные кавычки), CEL depth `17` | 7/7 -> `aifina.tax.atcp_p9_violation`, CEL depth `17` -> `aifina.tax.cel_dos_limit_exceeded`; 8/8 — 0 строк в БД; валидный архив с `manifest.jcs.sig` -> pass |
| `tests/atcp_security_and_savepoint.rs::enforces_4_case_version_matrix_and_f05_savepoint` | `Noop`, `digest_conflict`, `rollback`, `min_core_abi`, `overlay_parent_incompatible`, `TrustedImportClock` 90d, `F05` с `+1` minor unit ошибкой | Откат `SAVEPOINT sp_atcp_golden`, `v1` не тронут, `tax_pack_apply_log.golden_passed = false` |
| `tests/atcp_security_and_savepoint.rs::inv_regc_9_stale_pack_continues_working` | Истёкшая Плоскость B + расчёт/компиляция по `v1` | Расчёт проходит, `exported_stale_pack = true`, новый `.atcp` блокируется |
| `tests/engine_cel_and_locks.rs::t01_t04_cel_zero_float_and_dos_gates` | `0.05`, `.5`, `1e-2`, `double(1)`, `100 / 3`, `100 % 3`, non-literal `RoundingMode`, valid `'1.0'` & `r"1e-5"`, depth `17`, nodes `257`, comp depth `3`, `1_025` итераций | Float/div/DoS -> fail-closed; строковые литералы -> pass; `1_025` итераций -> прерывание `< 100 us` |
| `tests/engine_cel_and_locks.rs::t02_wasm_zero_float_opcode_and_batch_prefetch` | Компонент с инструкцией `f64.add` vs чистый `i128` компонент (`CountryTaxPackRunner`) | `audit_wasm_zero_float_opcodes` отклоняет float-модуль; чистый модуль укладывается в `<= 64 MiB` и `0` N+1 |
| `tests/engine_cel_and_locks.rs::t05_filed_locked_and_worm_triggers_dual_db` | `INSERT` в `FILED_LOCKED`, `UPDATE`/`DELETE` `tax_ledger_entry`, `DELETE` `tax_pack_install`, `tax_rule` без `rounding_mode` | Отказ триггеров/constraint на PG 19 и SQLite `STRICT` |
| `tests/property_and_rls.rs::prop_p4_1_01_cel_termination_and_determinism` | `proptest`: 500 AST глубины `1..16`, `threshold_ratio_bps` на `(lim-1, lim, lim+1)` | `< 20 ms`, строгая трихотомия `(<=9999, 10000, >=10001)`, 100% паритет SQLite/PG |
| `tests/property_and_rls.rs::prop_p4_1_02_rational_rate_all_5_rounding_modes` | `proptest`: 1 000 `(minor, num, den)` + граничные `±0.5` на 5 режимах `RoundingMode` | `HalfUp(-0.5) == -1`, `HalfEven(0.5) == 0`, `HalfEven(1.5) == 2`, `Floor(-0.5) == -1`, `Ceil(-0.5) == 0` |
| `aifina-store-pg::rls_mutation_suite` | `M01..M14` на всех `tax_*` таблицах | `14/14` мутантов убиты |

### Команды приёмки
```bash
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- lint --check-country-ban crates/aifina-rs/crates/aifina-tax/src
! rg -n '\b(f32|f64)\b' crates/aifina-rs/crates/aifina-tax/src
cargo fmt --manifest-path crates/aifina-rs/Cargo.toml --all -- --check
cargo clippy --manifest-path crates/aifina-rs/Cargo.toml -p aifina-tax -p aifina-store-pg -p aifina-store-sqlite -p aifina-wasm-host --all-targets -- -D warnings
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- zero-skip --packages aifina-tax,aifina-wasm-host
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-store-pg --test rls_mutation_suite -- tax_
```
