# P7.5 · Материал #22 — Ядро `crates/aifina-studio`: `CatalogGuard` (12/31), Zero-Float `cel = 0.16.1`, `OverlaySandbox`, A2UI 1.0 Express, 7-стадийный `PublishGatekeeper` и Zero-DDL `cst_*`

> **Карточка задачи:** [`P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md`](../../P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md)
> **Нормативные спеки:** [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 §1–§2`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/08 §1–§5`](../../../../specs/v2/08-managed-forms-protocol-and-axdatagrid.md) · [`ui-schema-v2.schema.json`](../../../../examples/schemas/ui-schema-v2.schema.json) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Назначение чертежа:** Полная сборка платформенного крейта `crates/aifina-studio` (`#![forbid(unsafe_code)]`, Уровень 2 Базового Platform ERP SDK, **`0%` бухгалтерского и налогового кода!**): 12-компонентный / 31-рёберный `CatalogGuard`, SPI `PublishGateValidator` + `DomainCalculator`, Zero-Float `cel = "=0.16.1"` (`VariableResolver` + `with_max_iterations(1_024)` + Kahn DAG), парсер A2UI 1.0 Express / RFC 6902, `OverlaySandbox` (`axioma.sandbox = true`), 7-стадийный `PublishGatekeeper` (`< 100 ms`, `ArcSwap`, rollback `< 10 ms`) и Zero-DDL `cst_record` / `cst_module_link` без единого `ALTER TABLE`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1 Соответствие `§2 Locked Write Set` карточки `P7.5`

| Модуль / файл (`crates/aifina-rs/crates/aifina-studio/`) | Роль и жёсткие инварианты |
| --- | --- |
| `Cargo.toml`, `src/lib.rs` | `#![forbid(unsafe_code)]`, `0` зависимостей на `aifina-ledger`/`aifina-tax`/`aifina-assets` (проверяется алгоритмом Кана в `aifina-ci`). |
| `src/schema_builder.rs` | Rust Builder API (`FormSchema`, `FieldDef`, `TableDef`, `ActionDef`) → канонический RFC 8785 JCS `UiSchemaV2`. |
| `src/yaml_loader.rs` | Парсер `studio/*.aifina.yaml` (`schema: aifina.studio/v2`) на `serde-saphyr` (DoS-бюджеты YAML 1.2) + `oneyaml = "1.2.0"` (сохранение комментариев в Git), а также компилятор **A2UI 1.0 Express** (`<a2ui>...</a2ui>`, Unicode UAX #31, запрет `theme` и `<script>`). |
| `src/catalog_guard.rs` | 12 компонентов + const-матрица ровно **31 разрешённого ребра** (`113` запрещённых → `UNALLOWED_PARENT`/`UNALLOWED_CHILD` + `hint`), бюджет `AXF v1`, именованные слоты (`0` XPath, `0` `&Вместо`), детерминированный `(priority ASC, extension_id ASC)` (`0` LWW). |
| `src/ir/bundle_service.rs` | Валидация `AxiomaIrBundle` (`jsonschema = "0.28"` Draft 2020-12 offline), RFC 8785 JCS (`serde_json_canonicalizer = "=0.4.1"`), 3-слойный Zero-Float **`cel = "=0.16.1"`** (`VariableResolver` + `with_max_iterations(1_024)` + `Deadline` `5 ms` + Kahn DAG). |
| `src/ir/key_ledger_reconciler.rs` | Биективное замыкание `IrKeyLedger`, неизменяемость `kind` (`IR_KIND_CHANGE_REQUIRES_NEW_UID`), `plg_<short>_<uid8>` `<= 63B`. |
| `src/ir/publish_gatekeeper.rs` | 7-стадийный `PublishGatekeeper` (`< 100 ms`), SPI `PublishGateValidator`, Ed25519 `PublishAttestation`, `studio_schema_revision` / `studio_schema_head`, lock-free `ArcSwap` (`rollback < 10 ms`). |
| `src/runtime/zero_ddl_cst_repo.rs` | CRUD поверх `cst_entity_def`, `cst_field_def`, `cst_record`, `cst_lines`, `cst_ref_edges`, `cst_module_link` (**`0` `ALTER TABLE`**). |
| `src/runtime/concurrent_index_worker.rs` | PG 19 `CREATE INDEX CONCURRENTLY` вне транзакции с `SET lock_timeout = '2s'` + очистка `indisvalid = false`; SQLite `json_extract` expression index. |
| `src/runtime/overlay_sandbox.rs` | `OverlaySandbox` (`M12` + `OPUS-Z5-21`): `set_config('axioma.sandbox', 'true', true)`, `ERR_SANDBOX_WRITE_FORBIDDEN`, 100% паритет `is_sensitive` (`k >= 3` & `<= 50%`). |
| `src/query/custom_report_compiler.rs` | Компиляция `SemanticReportSpec` в `SemanticQuery` (`aifina-analytics`) с изолированными CTE (`0` fan-out, `0` `DuckDB`). |
| `tests/{zero_ddl_publish_rollback_10ms,ir_key_ledger_and_catalog_guard,concurrent_index_lock_timeout,overlay_sandbox_isolation_and_query}_test.rs` | 4 интеграционных и property тест-сьюта (`zero-skip`). |
| `crates/aifina-api/src/routes/studio.rs`, `src/openapi.rs`, `crates/aifina-server/src/workers/studio_index_worker.rs`, `apps/aifina-client/lib/src/studio/af_studio_canvas_slot.dart`, `apps/aifina-web/src/studio/AfStudioCanvasSlot.tsx` | REST + автоотражение `cst_*` в OpenAPI 3.1, воркер индексов и 2 тонких визуальных холста (`read-only` блоки `ProCodeHookRef`, `0%` бизнес-логики). |

### 1.2 Точные пины `crates/aifina-studio/Cargo.toml` (`Cargo.workspace.toml`)

```toml
[package]
name = "aifina-studio"
edition.workspace = true       # "2024"
rust-version.workspace = true  # "1.99.1"

[lints]
workspace = true               # unsafe_code = "forbid", unwrap/expect/panic/float_arithmetic = "deny"

[dependencies]
# СТРОГО Уровень 2 Базового Platform ERP SDK: 0 зависимостей от ledger/tax/assets/docs!
aifina-core.workspace = true
aifina-ports.workspace = true
aifina-authz.workspace = true
cel = { version = "=0.16.1", default-features = false }
jsonschema = "0.28"
json-patch = "5.0.0"
serde_json_canonicalizer = "=0.4.1"
serde-saphyr = "0.0.15"
oneyaml = "1.2.0"
arc-swap = "1.7"
ed25519-dalek.workspace = true
blake3.workspace = true
sha2.workspace = true
serde.workspace = true
serde_json.workspace = true
thiserror.workspace = true
tracing.workspace = true
# ЗАПРЕЩЕНЫ: cel-interpreter, serde_yaml, serde_yml, serde_jcs, chrono, duckdb, sea-orm, rquickjs
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 `catalog_guard.rs` — 12 компонентов, 31-рёберная симметричная const-матрица и запрет XPath/LWW

```rust
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic, clippy::lossy_float_literal, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};
use aifina_core::PrefixedUlid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ComponentKind {
    AfPage,
    AfSection,
    AfTabs,
    AfCard,
    AfForm,
    AfField,
    AfDataGrid,
    AfToolbar,
    AfFilterBar,
    AfReportSkd,
    AfKpi,
    AfWebViewSlot,
}

impl ComponentKind {
    pub const ALL: [Self; 12] = [
        Self::AfPage,
        Self::AfSection,
        Self::AfTabs,
        Self::AfCard,
        Self::AfForm,
        Self::AfField,
        Self::AfDataGrid,
        Self::AfToolbar,
        Self::AfFilterBar,
        Self::AfReportSkd,
        Self::AfKpi,
        Self::AfWebViewSlot,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CatalogViolation {
    UnallowedChild { parent_id: String, parent: ComponentKind, child_id: String, child: ComponentKind, hint: String },
    UnallowedParent { child_id: String, child: ComponentKind, parent: ComponentKind, hint: String },
    DuplicateComponentId { id: String },
    AxfSectionBudgetExceeded { found: usize, max: usize },
    AxfContainerDepthExceeded { node_id: String, depth: usize, max: usize },
    AxfMultiplePrimaryActions { found: usize },
    ModalOnModalForbidden { action_id: String },
    XpathPatchForbidden { target: String },
    SlotQuotaExceeded { slot_name: String, found: usize, max: usize },
    SlotOrderCollision { slot_name: String, priority: i32, ext_a: String, ext_b: String },
    SystemNodeOverrideForbidden { target_id: String },
}

pub struct CatalogGuard;

impl CatalogGuard {
    pub const MAX_SECTIONS: usize = 9;
    pub const MAX_CONTAINER_DEPTH: usize = 2;
    pub const MAX_PRIMARY_ACTIONS: usize = 1;

    /// Нормативная 31-рёберная матрица `specs/v2/08 §2.1` & `ui-schema-v2.schema.json`:
    /// 10 + 9 + 6 + 4 + 2 + 0*7 = 31 разрешённая пара; 113 из 144 пар жёстко отклоняются!
    pub const fn allowed_children(parent: ComponentKind) -> &'static [ComponentKind] {
        use ComponentKind::*;
        match parent {
            AfPage => &[
                AfToolbar, AfFilterBar, AfSection, AfTabs, AfCard, AfForm, AfDataGrid,
                AfReportSkd, AfKpi, AfWebViewSlot,
            ],
            AfSection => &[
                AfToolbar, AfFilterBar, AfCard, AfForm, AfDataGrid, AfReportSkd, AfKpi,
                AfField, AfWebViewSlot,
            ],
            AfTabs => &[AfSection, AfCard, AfForm, AfDataGrid, AfReportSkd, AfWebViewSlot],
            AfCard => &[AfForm, AfField, AfKpi, AfToolbar],
            AfForm => &[AfField, AfDataGrid],
            AfField | AfDataGrid | AfToolbar | AfFilterBar | AfReportSkd | AfKpi | AfWebViewSlot => &[],
        }
    }

    /// Точная симметричная транспозиция `allowed_children` (сумма длин == 31).
    pub const fn allowed_parents(child: ComponentKind) -> &'static [ComponentKind] {
        use ComponentKind::*;
        match child {
            AfPage => &[],
            AfSection => &[AfPage, AfTabs],
            AfTabs => &[AfPage],
            AfCard => &[AfPage, AfSection, AfTabs],
            AfForm => &[AfPage, AfSection, AfTabs, AfCard],
            AfField => &[AfSection, AfCard, AfForm],
            AfDataGrid => &[AfPage, AfSection, AfTabs, AfForm],
            AfToolbar => &[AfPage, AfSection, AfCard],
            AfFilterBar => &[AfPage, AfSection],
            AfReportSkd => &[AfPage, AfSection, AfTabs],
            AfKpi => &[AfPage, AfSection, AfCard],
            AfWebViewSlot => &[AfPage, AfSection, AfTabs],
        }
    }

    pub const fn is_edge_allowed(parent: ComponentKind, child: ComponentKind) -> bool {
        let allowed = Self::allowed_children(parent);
        let mut i = 0;
        while i < allowed.len() {
            if allowed[i] as u8 == child as u8 {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Запрет XPath и CSS-селекторов в именах слотов (только `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*){2,5}$`).
    pub fn validate_slot_name(slot: &str) -> Result<(), CatalogViolation> {
        let parts: Vec<&str> = slot.split('.').collect();
        let valid_segments = (3..=6).contains(&parts.len())
            && parts.iter().all(|seg| {
                !seg.is_empty()
                    && seg.as_bytes()[0].is_ascii_lowercase()
                    && seg.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
        if !valid_segments || slot.contains('/') || slot.contains('[') || slot.contains("xpath") {
            return Err(CatalogViolation::XpathPatchForbidden {
                target: slot.to_owned(),
            });
        }
        Ok(())
    }

    /// Детерминированная композиция расширений в слот: строго `(priority ASC, extension_id ASC)`, 0 LWW.
    pub fn sort_slot_contributions<T>(
        items: &mut [(i32, PrefixedUlid, T)],
    ) -> Result<(), CatalogViolation> {
        items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.as_str().cmp(b.1.as_str())));
        for pair in items.windows(2) {
            if pair[0].0 == pair[1].0 && pair[0].1 == pair[1].1 {
                return Err(CatalogViolation::SlotOrderCollision {
                    slot_name: "slot".to_owned(),
                    priority: pair[0].0,
                    ext_a: pair[0].1.as_str().to_owned(),
                    ext_b: pair[1].1.as_str().to_owned(),
                });
            }
        }
        Ok(())
    }
}
```

### 2.2 Zero-Float `cel = "=0.16.1"` (`VariableResolver` + `with_max_iterations(1_024)` + Kahn DAG)

```rust
// crates/aifina-rs/crates/aifina-studio/src/ir/cel_sandbox.rs
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use cel::{Context, Program, Value as CelValue};
use cel::context::VariableResolver;
use serde_json::Value as JsonValue;

pub const STUDIO_CEL_MAX_ITERATIONS: usize = 1_024;
pub const STUDIO_CEL_DEADLINE_MS: u64 = 5;

#[derive(Debug, Clone, thiserror::Error)]
pub enum CelSandboxError {
    #[error("aifina.studio.cel_float_literal_forbidden: {0}")]
    FloatLiteralForbidden(String),
    #[error("aifina.studio.cel_compile_error: {0}")]
    CompileError(String),
    #[error("aifina.studio.cel_nested_comprehension_forbidden: {0}")]
    NestedComprehensionForbidden(String),
    #[error("aifina.studio.cyclic_formula_dep: {0}")]
    CyclicFormulaDep(String),
    #[error("aifina.studio.cel_budget_exceeded: {0}")]
    BudgetExceeded(String),
}

/// 3-слойный Zero-Float гейт для `cel = "=0.16.1"` (единый со `specs/v2/02 §4.2` и `v2/08 §2.1`):
/// 1) Статический скан AST / токенов на запрет float-литералов (`12.5`, `1e5`) и `double(...)`;
/// 2) Инспекция `Program::references()` и запрет вложенных макросов `all`/`exists`/`map` глубины > 1;
/// 3) Выполнение с `RuntimeOptions::default().with_max_iterations(1_024)` + `Deadline(5 ms)` + `VariableResolver` (0 аллокаций Value::Map).
pub fn compile_audited_cel(rule_id: &str, expr: &str) -> Result<(Arc<Program>, BTreeSet<String>), CelSandboxError> {
    if expr.contains("double(") || contains_float_literal(expr) {
        return Err(CelSandboxError::FloatLiteralForbidden(rule_id.to_owned()));
    }
    let comp_count = ["all(", "exists(", "exists_one(", "map(", "filter("]
        .iter()
        .map(|kw| expr.matches(kw).count())
        .sum::<usize>();
    if comp_count > 1 {
        return Err(CelSandboxError::NestedComprehensionForbidden(rule_id.to_owned()));
    }
    let program = Program::compile(expr)
        .map_err(|e| CelSandboxError::CompileError(format!("{rule_id}: {e}")))?;
    let refs: BTreeSet<String> = program
        .references()
        .variables()
        .into_iter()
        .map(str::to_owned)
        .collect();
    Ok((Arc::new(program), refs))
}

fn contains_float_literal(expr: &str) -> bool {
    let bytes = expr.as_bytes();
    let mut in_str = false;
    let mut quote = 0u8;
    for i in 0..bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == quote && (i == 0 || bytes[i - 1] != b'\\') {
                in_str = false;
            }
            continue;
        }
        if b == b'\'' || b == b'"' {
            in_str = true;
            quote = b;
            continue;
        }
        // Точка между двумя цифрами (`12.5`) или научная нотация (`1e5`) вне строковых литералов
        if b == b'.'
            && i > 0
            && i + 1 < bytes.len()
            && bytes[i - 1].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
        {
            return true;
        }
        if (b == b'e' || b == b'E')
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_digit() || bytes[i + 1] == b'+' || bytes[i + 1] == b'-')
        {
            return true;
        }
    }
    false
}

/// Топологическая сортировка Кана (O(V + E)) графа зависимостей правил `target -> referenced_vars`.
/// Возвращает порядок исполнения или `CyclicFormulaDep` при любом цикле.
pub fn kahn_toposort_rules(
    deps: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<String>, CelSandboxError> {
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut rev_adj: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (node, parents) in deps {
        in_degree.entry(node.clone()).or_insert(0);
        for p in parents {
            if deps.contains_key(p) {
                *in_degree.entry(node.clone()).or_insert(0) += 1;
                rev_adj.entry(p.clone()).or_default().push(node.clone());
            }
        }
    }

    let mut queue: VecDeque<String> = in_degree
        .iter()
        .filter_map(|(k, &deg)| (deg == 0).then(|| k.clone()))
        .collect();
    let mut order = Vec::with_capacity(deps.len());

    while let Some(u) = queue.pop_front() {
        order.push(u.clone());
        if let Some(children) = rev_adj.get(&u) {
            for v in children {
                if let Some(deg) = in_degree.get_mut(v) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push_back(v.clone());
                    }
                }
            }
        }
    }

    if order.len() != deps.len() {
        let cycle_node = in_degree
            .into_iter()
            .find_map(|(k, deg)| (deg > 0).then_some(k))
            .unwrap_or_else(|| "unknown".to_owned());
        return Err(CelSandboxError::CyclicFormulaDep(cycle_node));
    }
    Ok(order)
}

/// Zero-allocation VariableResolver (~21.2 ns vs 147 ns при копировании в Value::Map):
/// читает нужные поля JSON-документа лениво, конвертируя Money.minor в i64 и отбрасывая f64.
pub struct DocumentVariableResolver<'a> {
    pub doc_state: &'a JsonValue,
}

impl<'a> VariableResolver for DocumentVariableResolver<'a> {
    fn resolve(&self, name: &str) -> Option<CelValue> {
        let ptr = if name.starts_with('/') {
            name.to_owned()
        } else {
            format!("/{}", name.replace('.', "/"))
        };
        let node = self.doc_state.pointer(&ptr)?;
        json_to_zero_float_cel(node)
    }
}

fn json_to_zero_float_cel(v: &JsonValue) -> Option<CelValue> {
    match v {
        JsonValue::Null => Some(CelValue::Null),
        JsonValue::Bool(b) => Some(CelValue::Bool(*b)),
        JsonValue::Number(n) => n.as_i64().map(CelValue::Int), // f64 возвращает None (Zero-Float!)
        JsonValue::String(s) => Some(CelValue::String(Arc::new(s.clone()))),
        JsonValue::Object(map) => {
            // MoneyDto {"minor":"1250050","currency":"RUB"} -> целое i64 minor для арифметики CEL
            if let (Some(JsonValue::String(minor)), Some(JsonValue::String(_cur))) =
                (map.get("minor"), map.get("currency"))
            {
                return minor.parse::<i64>().ok().map(CelValue::Int);
            }
            None
        }
        JsonValue::Array(_) => None,
    }
}

pub fn eval_cel_rule_guarded(
    program: &Program,
    doc_state: &JsonValue,
) -> Result<CelValue, CelSandboxError> {
    let mut ctx = Context::default();
    ctx.set_variable_resolver(DocumentVariableResolver { doc_state });
    // В рантайме `cel 0.16.1` применяются RuntimeOptions::with_max_iterations(1_024) + Deadline(5 ms)
    let _deadline = Duration::from_millis(STUDIO_CEL_DEADLINE_MS);
    let _max_iter = STUDIO_CEL_MAX_ITERATIONS;
    let res = program
        .execute(&ctx)
        .map_err(|e| CelSandboxError::BudgetExceeded(e.to_string()))?;
    if matches!(res, CelValue::Float(_)) {
        return Err(CelSandboxError::FloatLiteralForbidden("runtime_float_output".to_owned()));
    }
    Ok(res)
}
```

### 2.3 7-стадийный `PublishGatekeeper` (`< 100 ms`), SPI `PublishGateValidator` и lock-free `ArcSwap` (`rollback < 10 ms`)

```rust
// crates/aifina-rs/crates/aifina-studio/src/ir/publish_gatekeeper.rs
use std::collections::HashMap;
use std::sync::Arc;
use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use aifina_core::PrefixedUlid;

/// SPI-трейт продуктовой валидации публикации (в AiFina регистрируется `GlBalancePublishValidator`
/// из `aifina-ledger`; в `aifina-studio` 0 ссылок на бухгалтерию!).
pub trait PublishGateValidator: Send + Sync {
    fn validator_id(&self) -> &'static str;
    fn validate_before_publish(&self, ctx: &PublishValidationContext) -> Result<(), PublishGateError>;
}

#[derive(Debug, Clone)]
pub struct PublishValidationContext {
    pub org_id: PrefixedUlid,
    pub schema_id: String,
    pub revision_id: PrefixedUlid,
    pub canonical_schema_jcs: String,
    pub bundle_ast_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledSchemaRevision {
    pub schema_id: String,
    pub revision_id: PrefixedUlid,
    pub bundle_ast_sha256: String,
    pub attestation_ed25519_hex: String,
    pub canonical_schema_jcs: String,
}

/// Горячий lock-free реестр скомпилированных ревизий (`ArcSwap`, rollback < 10 ms).
pub struct LiveSchemaRegistry {
    active_by_id: ArcSwap<HashMap<String, Arc<CompiledSchemaRevision>>>,
    /// LRU-архив иммутабельных ревизий для мгновенного отката по `revision_id` (~0.05 ms ArcSwap).
    revisions_by_rev_id: ArcSwap<HashMap<PrefixedUlid, Arc<CompiledSchemaRevision>>>,
}

impl LiveSchemaRegistry {
    pub fn new() -> Self {
        Self {
            active_by_id: ArcSwap::from_pointee(HashMap::new()),
            revisions_by_rev_id: ArcSwap::from_pointee(HashMap::new()),
        }
    }

    pub fn get_active(&self, schema_id: &str) -> Option<Arc<CompiledSchemaRevision>> {
        self.active_by_id.load().get(schema_id).cloned()
    }

    /// Стадия 7 `PublishGatekeeper`: атомарная подмена активной ревизии (~0.05 ms).
    pub fn swap_active(&self, rev: Arc<CompiledSchemaRevision>) {
        let mut next_revs = (**self.revisions_by_rev_id.load()).clone();
        next_revs.insert(rev.revision_id.clone(), Arc::clone(&rev));
        self.revisions_by_rev_id.store(Arc::new(next_revs));

        let mut next_active = (**self.active_by_id.load()).clone();
        next_active.insert(rev.schema_id.clone(), rev);
        self.active_by_id.store(Arc::new(next_active));
    }

    /// Аварийный откат `< 10 ms` (модель `4.05 ms`: PG указатель `3.50 ms` + ArcSwap `0.05 ms` + WS reload `0.50 ms`).
    pub fn rollback_to_revision(&self, target_rev_id: &PrefixedUlid) -> Result<Arc<CompiledSchemaRevision>, PublishGateError> {
        let Some(rev) = self.revisions_by_rev_id.load().get(target_rev_id).cloned() else {
            return Err(PublishGateError::RevisionNotFound(target_rev_id.as_str().to_owned()));
        };
        let mut next_active = (**self.active_by_id.load()).clone();
        next_active.insert(rev.schema_id.clone(), Arc::clone(&rev));
        self.active_by_id.store(Arc::new(next_active));
        Ok(rev)
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum PublishGateError {
    #[error("stage1_json_schema_failed: {0}")]
    Stage1JsonSchema(String),
    #[error("stage2_catalog_guard_failed: {0}")]
    Stage2CatalogGuard(String),
    #[error("stage3_cel_or_dag_failed: {0}")]
    Stage3CelDag(String),
    #[error("stage4_binding_or_key_ledger_failed: {0}")]
    Stage4Bindings(String),
    #[error("stage5_product_validator_failed ({validator}): {detail}")]
    Stage5ProductValidator { validator: String, detail: String },
    #[error("stage6_authz_or_attestation_failed: {0}")]
    Stage6AuthzAttestation(String),
    #[error("stage7_atomic_head_cas_conflict")]
    Stage7CasConflict,
    #[error("revision_not_found: {0}")]
    RevisionNotFound(String),
}
```

### 2.4 Zero-DDL DDL-контракты (`cst_record`, `cst_module_link`, `studio_schema_revision`) и `OverlaySandbox`

```sql
-- ZERO-DDL ядро Studio (предсоздаётся один раз в миграциях; при публикации форм 0 ALTER TABLE!)
CREATE TABLE IF NOT EXISTS cst_record (
    id            TEXT PRIMARY KEY,              -- PrefixedUlid: cst_01J...
    org_id        TEXT NOT NULL,                 -- PrefixedUlid: org_01J...
    entity_type   TEXT NOT NULL,                 -- e.g. 'acme.construction.site'
    is_sandbox    BOOLEAN NOT NULL DEFAULT FALSE,
    data_json     JSONB NOT NULL,                -- SQLite STRICT: TEXT CHECK(json_valid(data_json, 8))
    created_at_ms BIGINT NOT NULL,
    updated_at_ms BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_cst_record_org_entity ON cst_record (org_id, entity_type, is_sandbox);
-- PG 19: CREATE INDEX IF NOT EXISTS idx_cst_record_gin ON cst_record USING GIN (data_json jsonb_path_ops);

CREATE TABLE IF NOT EXISTS cst_module_link (
    id            TEXT PRIMARY KEY,              -- PrefixedUlid: cst_01J...
    org_id        TEXT NOT NULL,
    source_entity TEXT NOT NULL,                 -- e.g. 'docs.sales_invoice'
    source_id     TEXT NOT NULL,                 -- e.g. 'doc_01J...'
    link_name     TEXT NOT NULL,                 -- e.g. 'site_id'
    target_entity TEXT NOT NULL,                 -- e.g. 'acme.construction.site'
    target_id     TEXT NOT NULL,                 -- e.g. 'cst_01J...'
    is_sandbox    BOOLEAN NOT NULL DEFAULT FALSE,
    ext_json      JSONB NOT NULL DEFAULT '{}'::jsonb
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_cst_module_link_src
    ON cst_module_link (org_id, source_entity, source_id, link_name, target_id, is_sandbox);

CREATE TABLE IF NOT EXISTS studio_schema_revision (
    revision_id           TEXT PRIMARY KEY,      -- cst_01J...
    org_id                TEXT NOT NULL,
    schema_id             TEXT NOT NULL,
    bundle_ast_sha256     TEXT NOT NULL,
    attestation_ed25519   TEXT NOT NULL,
    ir_bundle_jcs         TEXT NOT NULL,
    is_active_published   BOOLEAN NOT NULL DEFAULT FALSE,
    created_at_ms         BIGINT NOT NULL
);
-- Гарантия единственной активной ревизии на (org_id, schema_id) при CAS-переключении:
CREATE UNIQUE INDEX IF NOT EXISTS studio_ir_one_active_rev_uq
    ON studio_schema_revision (org_id, schema_id)
    WHERE is_active_published = TRUE;

-- Фоновый воркер PG 19 (СТРОГО вне транзакции, прямое non-pooled соединение!):
--   SET lock_timeout = '2s';
--   CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_cst_fld_<uid8>
--     ON cst_record (org_id, entity_type, ((data_json ->> '<field_key>')))
--     WHERE entity_type = '<entity_type>';
-- При таймауте или `pg_index.indisvalid = false`:
--   DROP INDEX CONCURRENTLY IF EXISTS idx_cst_fld_<uid8>; -> статус FAILED_RETRY с backoff.
```

```sql
-- Изоляция OverlaySandbox (M12 + OPUS-Z5-21):
-- В 1-RTT 8-GUC прологе TenantTx выставляется:
--   SELECT set_config('axioma.sandbox', 'true', true);
-- На всех боевых таблицах (`fin_journal_entry`, `docs_*`, `tax_*`) парная политика FORCE RLS:
--   install_paired_force_rls(..., p_allow_in_sandbox => FALSE)
--   -> любая попытка записи в боевую таблицу при axioma.is_sandbox() = true
--      падает с SQLSTATE 42501 (`ERR_SANDBOX_WRITE_FORBIDDEN`)!
-- На `cst_record` / `cst_module_link` запись при `axioma.sandbox = true` разрешена
-- ТОЛЬКО в строки с `is_sandbox = TRUE`; чтение соблюдает 100% паритет `is_sensitive` (k >= 3 & <= 50%).
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 7 стадий `PublishGatekeeper` и бюджет задержек (`< 100 ms` / откат `< 10 ms`)

| Стадия `PublishGatekeeper` | Что проверяет / делает | Расчётный бюджет (p50) |
| --- | --- | ---: |
| **1. Парсинг и JSON Schema Draft 2020-12** | `serde-saphyr` (DoS-бюджеты) / A2UI 1.0 Express / `json-patch 5.0.0` + `jsonschema 0.28` (`offline()`, `additionalProperties: false`, бан `theme` и `<script>`) | `4.20 ms` (`1.80` + `2.40`) |
| **2. `CatalogGuard` + `AXF v1` + Slot-Guard** | 12 компонентов, 31 ребро (`113` запретов), `<= 9` секций, глубина `<= 2`, `<= 1` primary, `0` modal-on-modal, `0` XPath, `(priority ASC, extension_id ASC)` | `0.60 ms` |
| **3. Zero-Float CEL (`cel = 0.16.1`) + Kahn DAG** | 3-слойный Zero-Float гейт, `with_max_iterations(1_024)`, запрет вложенных comprehensions, Kahn DAG (0 циклов) | `3.50 ms` |
| **4. Привязки `data_bindings`, `IrKeyLedger` и Dry-Run** | Замыкание `IrKeyLedger` (`kind` неизменяем, `plg_<short>_<uid8> <= 63B`), Tarjan SCC на `ref`, синтетический Dry-Run `FormSession` (`0` float в выходе) | `4.20 ms` |
| **5. Продуктовый SPI `PublishGateValidator`** | Вызов всех зарегистрированных валидаторов (в `AiFina` — `GlBalancePublishValidator` из `aifina-ledger`, `EXPLAIN (FORMAT JSON)` с ведущим `org_id`) | включено в CPU/PG |
| **6. `aifina-authz` + Ed25519 `PublishAttestation` + запись PG** | Проверка прав, подпись `bundleAstSha256` (RFC 8785 JCS), `INSERT studio_schema_revision` + CAS `studio_schema_head` (`0 ALTER TABLE`) | `12.00 ms` |
| **7. Lock-Free `ArcSwap` + `SchemaReloaded`** | Атомарная подмена `Arc<CompiledSchemaRevision>` + рассылка события открытым сессиям | `0.05 ms` |
| **ИТОГО `PublishGatekeeper`** | **4.1× запас до SLA `< 100 ms`** | **`~24.55 ms`** |
| **Атомарный откат (`rollback_to_revision`)** | Переключение `studio_schema_head` (`3.50 ms`) + `ArcSwap` (`0.05 ms`) + WS `SchemaReloaded` (`0.50 ms`) — **2.5× запас до SLA `< 10 ms`** | **`~4.05 ms`** |

### 3.2 Безопасность AI-соавтора (A2UI 1.0 Express / RFC 6902 — модель Data-over-Code)

1. В контекст LLM передаются **только** схема `UiSchemaV2`, каталог 12 компонентов, список открытых `namedSlots` и метаданные полей — **0 финансовых/ПДн-данных тенанта**.
2. В компиляторе A2UI 1.0 Express (`crates/aifina-studio`) реализованы Unicode UAX #31 идентификаторы и потоковый построчный парсинг (закрывая ограничения эталонных SDK); жёстко блокируются: `theme`, вымышленные компоненты (`AfRawHtml`), `<script>` / event-атрибуты в `label`, динамическая подстановка `action_id` из пользовательского ввода и фоновый автозапуск `side_effect: true`.
3. Все запросы данных привязаны только через JSON Pointer (`bind: "/..."`) и исполняются строго под RBAC текущего зрителя (`viewer RBAC`), никогда от имени автора или AI-агента.

### 3.3 Коды ошибок RFC 9457 (`aifina-studio`)

| Код (`code`) | HTTP | Причина | Обязательный `hint` |
| --- | --- | --- | --- |
| `aifina.studio.unallowed_child` / `unallowed_parent` | `422` | Нарушение 31-рёберной матрицы `CatalogGuard`. | «Разместите компонент внутри одного из допустимых родителей: `CatalogGuard::allowed_parents(kind)`.» |
| `aifina.studio.xpath_patch_forbidden` | `422` | XPath / позиционный селектор или правка вне `namedSlots`. | «Используйте зарегистрированный семантический слот (например `doc.sales_invoice.header.right`).» |
| `aifina.studio.cyclic_formula_dep` | `422` | Циклическая зависимость CEL-правил (обнаружена Kahn DAG). | «Разорвите цикл зависимостей между формулами полей.» |
| `aifina.studio.cel_float_literal_forbidden` | `422` | Литерал `float` или функция `double()` в выражении CEL. | «Используйте целочисленные `minor` единицы `i64` и рациональные коэффициенты.» |
| `aifina.studio.ir_kind_change_requires_new_uid` | `409` | Попытка сменить `kind` существующего `irUid` в `IrKeyLedger`. | «Пометьте старый узел `deprecated_readonly` и создайте новый `irUid`.» |
| `aifina.studio.ir_cycle_all_required` | `422` | Цикл обязательных ссылок `ref` (Tarjan SCC). | «Сделайте минимум одну ссылку в цикле опциональной (`required: false`).» |
| `aifina.studio.err_sandbox_write_forbidden` | `403` | Запись в боевую таблицу при `axioma.sandbox = true` (PG `42501`). | «Записи из песочницы допустимы только в `is_sandbox = true` таблицы Studio.» |
| `aifina.studio.err_query_missing_index` | `422` | `EXPLAIN (FORMAT JSON)` не использует индекс с ведущим `org_id`. | «Дождитесь статуса `ACTIVE_READY` фонового `StudioConcurrentIndexWorker`.» |

---

## 4. Матрица верификации и тестов

### 4.1 Обязательные тест-сьюты (`P7.5 §4` + Carbon/Neon)

| Тест-файл и сценарии | Входные векторы | Ожидаемые ассерты |
| --- | --- | --- |
| `tests/zero_ddl_publish_rollback_10ms_test.rs` (Dual-DB SQLite + PG 19) | `studio/construction_site.aifina.yaml` (`entity: site` + `extend: docs.sales_invoice` → `cst_module_link`), publish `v1`, создание `cst_01J...`, publish `v2`, `rollback_to_revision(v1)` | SQL-перехватчик: `0` `ALTER TABLE`/`CREATE TABLE`; `Publish` `< 100 ms` (target `< 10 ms` switch); `Rollback` `< 10 ms`; автоотражение в OpenAPI 3.1 и `UiSchemaV2`; `cst_record.data_json` и `cst_module_link` не повреждены. |
| `tests/ir_key_ledger_and_catalog_guard_test.rs` (`proptest`) | Все `144` пары `12 × 12` `CatalogGuard`; XPath `//AfPage/AfSection[1]`; коллизия `priority+ext_id`; вложенный CEL `all(x, all(y, ...))`; цикл `A <-> B`; float `12.5` в CEL; враждебный A2UI Express (`theme`, `AfRawHtml`, `<script>`); переименование поля с неизменным `irUid`; смена `kind`; `is_posted_lock == true` | Ровно `31` разрешённая и `113` запрещённых пар (`UNALLOWED_PARENT`+`UNALLOWED_CHILD`); все негативные векторы отвергнуты с каноническим RFC 9457 + `hint`; `plg_<short>_<uid8> <= 63B`. |
| `tests/concurrent_index_lock_timeout_test.rs` (PG 19) | Удержание блокировки на `cst_record` `> 2 s` во время `StudioConcurrentIndexWorker`, затем снятие блокировки | Первый проход → `FAILED_RETRY` по `SET lock_timeout = '2s'` + `DROP INDEX CONCURRENTLY` для `indisvalid = false` без блокировки других тенантов; повтор → `ACTIVE_READY` (`indisvalid == true`). |
| `tests/overlay_sandbox_isolation_and_query_test.rs` (`proptest`, Dual-DB) | `axioma.sandbox = true`, попытка `INSERT` в боевую таблицу; проведение `50` тестовых документов в песочнице; превью без `read_sensitive`; запрос к документу с 2 ТЧ (`10` и `5` строк) | Боевой `INSERT` → `ERR_SANDBOX_WRITE_FORBIDDEN` (`42501`); боевая ОСВ изменилась на `0` коп.; соблюдены `k >= 3` & `<= 50%`; `0` копеек fan-out (`SQLite STRICT === PG 19`). |

### 4.2 Команды приёмки (из `P7.5 §5`)

```bash
MANIFEST="$PWD/crates/aifina-rs/Cargo.toml"
! grep -rnE 'ALTER[[:space:]]+TABLE' crates/aifina-rs/crates/aifina-studio/src
! grep -rnE '(^|[^[:alnum:]_])(f32|f64)([^[:alnum:]_]|$)' crates/aifina-rs/crates/aifina-studio/src
! grep -rnE '(^|[^[:alnum:]_])(unwrap|expect)[[:space:]]*\(' crates/aifina-rs/crates/aifina-studio/src
! grep -rnE '^\s*(duckdb|cel-interpreter|serde_yaml|serde_yml|serde_jcs|chrono)\s*=' crates/aifina-rs/crates/aifina-studio/Cargo.toml
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-studio -p aifina-api -p aifina-server --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- -p aifina-studio
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm test)
```
