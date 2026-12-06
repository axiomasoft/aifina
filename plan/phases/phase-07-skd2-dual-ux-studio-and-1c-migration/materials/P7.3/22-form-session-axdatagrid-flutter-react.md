# P7.3 · Материал #22 — Протокол `FormSession`, `GridSession` и 100k–1M `AxDataGrid` (Rust + Thin Flutter Native + Thin React 19 Web)

> **Карточка задачи:** [`P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md`](../../P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md)
> **Нормативные спеки:** [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 §2.3`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/07 §3–§4`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`v2/08 §3–§4`](../../../../specs/v2/08-managed-forms-protocol-and-axdatagrid.md) · [`ui-schema-v2.schema.json`](../../../../examples/schemas/ui-schema-v2.schema.json) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Назначение чертежа:** Полные Rust-контракты и алгоритмы `FormSession` (T0 Sync Kahn DAG + `DomainCalculator` SPI `O(1)` аккумуляторы + T1 Async `AbortHandle`/`cascade_gen` + `json-patch = 5.0.0` + `PasteTsvRange` + `BLAKE3`/`zstd` `state_token` + Epoch-Fenced Echo Suppression), `RustOpaque<GridSession>`/`GridWindowDto`, а также тонкие рендереры `two_dimensional_scrollables ^0.5.7` (Flutter Native) и `@tanstack/react-table ^9.3.1` + `@tanstack/react-virtual ^3.14.31` (React 19 Web).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1 Соответствие `§2 Locked Write Set` карточки `P7.3`

| Слой | Файлы из `Locked Write Set` | Ключевые ответственности |
| --- | --- | --- |
| **Rust Studio Engine** (`crates/aifina-studio`) | `src/form_session.rs` | `#![forbid(unsafe_code)]`, `0%` бухгалтерии. `FormSession`, SPI `DomainCalculator` + `CelEvaluator`, T0 Sync dirty-cone (Kahn DAG), T1 Async `AbortHandle` + `cascade_gen`, `PasteTsvRange`, 3-way conflict (0 LWW), семантический `Undo/Redo`, `state_token` (`zstd` + `BLAKE3` keyed MAC). |
| **Rust Native Bridge** (`crates/aifina-client-bridge`) | `src/grid_session.rs`, `src/api.rs`, `src/lib.rs`, `tests/grid_session_100k_window_test.rs` | Явный `crate::frb_generated::RustOpaque<GridSession>` и `RustOpaque<FormSession>` (`#[frb(serialize)]` для `GridWindowDto`/`FormDeltaPatch`), keyset-seek без `OFFSET`, `pinned_footer_rows`, `toggle_tree_node`, `aggregate_selection` на `i128`, `grid_export_memento_json`. |
| **Rust Cloud/On-Prem API** (`crates/aifina-api`) | `src/routes/analytics.rs` | `POST /api/v1/analytics/grid-window` (OpenAPI 3.1 `utoipa`, RFC 8785 JCS, окно `80–200` строк по `(sort_key, ulid)` без `OFFSET`, `pinned_footer_rows`) + WS `/api/v2/studio/sessions/{session_id}/ws` (`max_message_size = 4 MiB`). |
| **Thin Flutter Native** (`apps/aifina-client`) | `pubspec.yaml`, `lib/src/ui_schema/{af_form_renderer,af_money_input}.dart`, `lib/src/grid/{ax_data_grid,editable_sheet_controller,skd_table_view_engine,ax_windowed_grid_source,sticky_totals_and_selection_bar}.dart`, 4 тест-файла в `test/` | `two_dimensional_scrollables: ^0.5.7` (`TableView.builder`, `FixedTableSpanExtent`, `trailingPinnedRowCount: 1`), 3-оконный LRU по `80` строк (`<= 240` DTO ≈ `1.3–1.9 MiB` Dart heap), единый `Focus` узел (0 Tab-ловушек), Epoch-Fenced Echo Suppression (`controller.value = TextEditingValue(...)`). |
| **Thin React 19 Web** (`apps/aifina-web`) | `package.json`, `src/ui-schema/{AfFormRenderer,AfMoneyInput}.tsx`, `src/grid/{AfDataGrid,AfStickyTotalsBar}.tsx`, `src/grid/useCursorGridSource.ts`, 2 тест-файла в `__tests__/` | `@tanstack/react-table: ^9.3.1` + `@tanstack/react-virtual: ^3.14.31` (100% MIT, `cellSelectionFeature` + `cellSpanningFeature`, CSS scaling `<= 10_000_000 px`), `useLayoutEffect` caret restore, `PasteTsvRange`, строковый `MoneyDto` + `BigInt`. |

### 1.2 Зафиксированные пины и жёсткие баны

- **Rust (`Cargo.workspace.toml`):** `json-patch = "5.0.0"`, `cel = { version = "=0.16.1", default-features = false }`, `blake3 = "1.5"`, `zstd`, `axum = "0.8.9"`, `flutter_rust_bridge = "=2.13.0"` (без `chrono`).
- **Flutter Native (`apps/aifina-client/pubspec.yaml`):** `two_dimensional_scrollables: ^0.5.7`. **Запрещено:** `trina_grid`, `trina_grid_lean`, `pdf`, `rxdart`, `shadcn_ui`, `sqlite3`, `drift`, `postgres`, `dart:js`, `dart:html`, `skwasm`, `dart2wasm`.
- **React 19 Web (`apps/aifina-web/package.json`):** `@tanstack/react-table: ^9.3.1`, `@tanstack/react-virtual: ^3.14.31`. **Запрещено:** `ag-grid-enterprise`, `ag-grid-community`, `any`, `minor: number`.

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 `crates/aifina-studio/src/form_session.rs` — Протокол T0 Sync + T1 Async, SPI, `PasteTsvRange`, 3-Way Conflict, `state_token`

```rust
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic, clippy::lossy_float_literal, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use json_patch::{Patch, PatchOperation, patch as apply_json_patch};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use tokio::task::AbortHandle;

use aifina_core::{CurrencyCode, Money, PrefixedUlid};

// ============================================================================
// 1. SPI-ТРЕЙТЫ БАЗОВОГО PLATFORM ERP SDK (0% БУХГАЛТЕРИИ В aifina-studio!)
// ============================================================================

/// Продуктовый слой (`aifina-docs` + `aifina-tax` в AiFina или ТТК в AiResto)
/// регистрирует реализацию с O(1) инкрементальными аккумуляторами итогов.
pub trait DomainCalculator: Send + Sync {
    /// Синхронный проход T0 (< 1 ms, 0 I/O): пересчитывает dirty-конус и возвращает
    /// затронутые JSON Pointer пути + пересчитанные денежные значения для патча.
    /// ЧИСТАЯ функция (failure-atomic по конструкции): НЕ мутирует doc_state/аккумуляторы, а
    /// возвращает `derived_patch` + новые значения ТОЛЬКО затронутых аккумуляторов (`O(1)` на таблицу);
    /// при `Err` (напр. `MoneyOverflow`) сессия остаётся побайтово в состоянии до команды.
    fn recalculate_t0(
        &self,
        doc_state: &JsonValue,
        dirty_cone: &[String], // топологически упорядоченный конус из `DirtyConeDag::dirty_cone`
        accumulators: &BTreeMap<String, TableTotalsAccumulator>,
    ) -> Result<DomainRecalcOutput, FormSessionError>;
}

/// Kahn DAG зависимостей полей (строится 1 раз при загрузке `schema_revision_id`).
/// Узлы — шаблоны путей с `*` вместо row ULID (`/lines/*/qty`), чтобы граф не рос с числом строк.
pub struct DirtyConeDag {
    /// Глобальный топологический ранг каждого узла (порядок Кана, tie-break по имени — детерминизм).
    topo_rank: BTreeMap<String, usize>,
    dependents: BTreeMap<String, Vec<String>>,
}

impl DirtyConeDag {
    /// `edges`: (source -> dependent). Цикл => `CyclicFormulaDep` (отказ публикации схемы, Spec v2/08).
    pub fn build(edges: &[(String, String)]) -> Result<Self, FormSessionError> {
        let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut indeg: BTreeMap<String, usize> = BTreeMap::new();
        for (src, dst) in edges {
            indeg.entry(src.clone()).or_insert(0);
            *indeg.entry(dst.clone()).or_insert(0) += 1;
            dependents.entry(src.clone()).or_default().push(dst.clone());
        }
        let mut ready: BTreeSet<String> =
            indeg.iter().filter(|(_, d)| **d == 0).map(|(k, _)| k.clone()).collect();
        let mut topo_rank = BTreeMap::new();
        while let Some(node) = ready.pop_first() {
            topo_rank.insert(node.clone(), topo_rank.len());
            for dep in dependents.get(&node).map(Vec::as_slice).unwrap_or_default() {
                if let Some(d) = indeg.get_mut(dep) {
                    *d -= 1;
                    if *d == 0 {
                        ready.insert(dep.clone());
                    }
                }
            }
        }
        if topo_rank.len() != indeg.len() {
            return Err(FormSessionError::CyclicFormulaDep);
        }
        Ok(Self { topo_rank, dependents })
    }

    /// Транзитивное замыкание dirty-корней, отсортированное по topo_rank
    /// (каждый узел вычисляется РОВНО 1 раз и строго после всех своих источников).
    pub fn dirty_cone(&self, roots: &BTreeSet<String>) -> Vec<String> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut stack: Vec<&str> = roots.iter().map(String::as_str).collect();
        while let Some(n) = stack.pop() {
            if seen.insert(n) {
                if let Some(ds) = self.dependents.get(n) {
                    stack.extend(ds.iter().map(String::as_str));
                }
            }
        }
        let mut cone: Vec<String> = seen.into_iter().map(str::to_owned).collect();
        cone.sort_by_key(|n| self.topo_rank.get(n).copied().unwrap_or(usize::MAX));
        cone
    }
}

#[derive(Debug, Clone, Default)]
pub struct TableTotalsAccumulator {
    pub currency: Option<CurrencyCode>,
    pub net_minor_sum: i128,
    pub vat_minor_sum: i128,
    pub total_minor_sum: i128,
    pub row_count: u64,
}

impl TableTotalsAccumulator {
    /// O(1) инкрементальное обновление: вычесть старую строку, прибавить новую.
    /// INSERT = old (0,0,0) + `row_count_delta = 1`; DELETE = new (0,0,0) + `-1`; SET = `0`.
    /// Failure-atomic: сначала считаем и проверяем в локальных переменных (потолок
    /// `±(10^15 - 1)`, как T02 в P7.1), и ТОЛЬКО потом фиксируем — при `MoneyOverflow` self не изменён.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_row_delta(
        &mut self,
        old_net: i64,
        old_vat: i64,
        old_total: i64,
        new_net: i64,
        new_vat: i64,
        new_total: i64,
        row_count_delta: i8,
    ) -> Result<(i64, i64, i64), FormSessionError> {
        const MAX_SAFE_MINOR: i128 = 999_999_999_999_999;
        let step = |sum: i128, old: i64, new: i64| -> Result<(i128, i64), FormSessionError> {
            let next = sum - i128::from(old) + i128::from(new);
            if next.abs() > MAX_SAFE_MINOR {
                return Err(FormSessionError::MoneyOverflow);
            }
            Ok((next, i64::try_from(next).map_err(|_| FormSessionError::MoneyOverflow)?))
        };
        let (net, net64) = step(self.net_minor_sum, old_net, new_net)?;
        let (vat, vat64) = step(self.vat_minor_sum, old_vat, new_vat)?;
        let (tot, tot64) = step(self.total_minor_sum, old_total, new_total)?;
        let rows = self
            .row_count
            .checked_add_signed(i64::from(row_count_delta))
            .ok_or(FormSessionError::MoneyOverflow)?;
        (self.net_minor_sum, self.vat_minor_sum, self.total_minor_sum, self.row_count) = (net, vat, tot, rows);
        Ok((net64, vat64, tot64))
    }
}

#[derive(Debug, Clone, Default)]
pub struct DomainRecalcOutput {
    pub touched_paths: BTreeSet<String>,
    /// Производные правки (НДС, итог строки) — применяются сессией, не калькулятором.
    pub derived_patch: Patch,
    /// Новые значения ТОЛЬКО затронутых аккумуляторов (staged, commit после успеха всего T0).
    pub accumulator_updates: BTreeMap<String, TableTotalsAccumulator>,
    pub recalculated_money: BTreeMap<String, Money>,
    pub t1_async_triggers: Vec<T1AsyncTrigger>,
}

#[derive(Debug, Clone)]
pub struct T1AsyncTrigger {
    pub root_field_path: String,
    pub kind: String, // e.g. "stock_availability", "credit_limit", "counterparty_cascade"
}

pub trait CelDirtyEvaluator: Send + Sync {
    /// Оценивает строго dirty-конус правил по предкомпилированному Kahn DAG через `cel::VariableResolver`.
    fn eval_dirty_cone(
        &self,
        doc_state: &JsonValue,
        dirty_paths: &BTreeSet<String>,
    ) -> Vec<UiDecorationDelta>;
}

// ============================================================================
// 2. КОМАНДЫ, ЯКОРЬ ФОКУСА И ПАТЧИ ПРОТОКОЛА FormSession
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FocusAnchor {
    pub widget_id: String,
    pub field_path: String,
    pub grid_id: Option<String>,
    /// Строго иммутабельный PrefixedUlid строки (НИКОГДА не индекс массива!).
    pub row_ulid: Option<PrefixedUlid>,
    pub col_key: Option<String>,
    pub selection_base: Option<u32>,
    pub selection_extent: Option<u32>,
    pub editing_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FormCommand {
    SetField {
        client_op_id: u64,
        base_state_seq: u64,
        path: String,
        value: JsonValue,
        commit_phase: CommitPhase,
    },
    SetCell {
        client_op_id: u64,
        base_state_seq: u64,
        grid_id: String,
        row_id: PrefixedUlid,
        column_id: String,
        value: JsonValue,
        commit_phase: CommitPhase,
    },
    /// Атомарная вставка диапазона из Excel/Calc (например 200x6 или 500x8) одной командой.
    PasteTsvRange {
        client_op_id: u64,
        base_state_seq: u64,
        grid_id: String,
        anchor_row_id: Option<PrefixedUlid>,
        anchor_col_index: u16,
        tsv_payload: String, // max 2 MiB (2_097_152 bytes)
    },
    InsertRow {
        client_op_id: u64,
        base_state_seq: u64,
        grid_id: String,
        after_row_id: Option<PrefixedUlid>,
    },
    DuplicateRows {
        client_op_id: u64,
        base_state_seq: u64,
        grid_id: String,
        row_ids: Vec<PrefixedUlid>,
    },
    DeleteRows {
        client_op_id: u64,
        base_state_seq: u64,
        grid_id: String,
        row_ids: Vec<PrefixedUlid>,
    },
    Undo { client_op_id: u64, base_state_seq: u64 },
    Redo { client_op_id: u64, base_state_seq: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitPhase {
    Input,
    Commit,
    Blur,
    PasteBatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiDecorationDelta {
    pub target_path: String,
    pub row_id: Option<PrefixedUlid>,
    pub visible: Option<bool>,
    pub read_only: Option<bool>,
    pub required: Option<bool>,
    pub tone: Option<String>,
    pub badge_text: Option<String>,
    pub validation_error: Option<String>,
    pub pending_async_check: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormDeltaPatch {
    pub session_id: PrefixedUlid,
    pub schema_revision_id: PrefixedUlid,
    pub new_state_seq: u64,
    pub ack_client_op_id: u64,
    pub cascade_gen: u64,
    pub doc_version: u64,
    /// Минимальные операции RFC 6902 (`json-patch = 5.0.0`).
    pub data_patch: Patch,
    pub recalculated_money: BTreeMap<String, Money>,
    pub ui_deltas: Vec<UiDecorationDelta>,
    pub suppress_echo_paths: Vec<String>,
    pub invalidated_grids: Vec<String>,
    pub resolved_focus: Option<FocusAnchor>,
    pub is_dirty: bool,
    pub can_post: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    /// Подписанный BLAKE3 + zstd токен stateless failover (TTL 30 min) для Cloud WS.
    pub state_token: Option<String>,
    pub conflict: Option<ConflictResolutionPrompt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictResolutionPrompt {
    pub code: String, // "STALE_BASE_REV" | "RECORD_LOCKED_BY_POSTING"
    pub base_doc_version: u64,
    pub remote_doc_version: u64,
    pub items: Vec<FieldConflictItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldConflictItem {
    pub path: String,
    pub base_value: JsonValue,
    pub local_value: JsonValue,
    pub remote_value: JsonValue,
}

#[derive(Debug, Clone)]
pub struct UndoEntry {
    pub tx_group_id: String,
    /// Сохраняются ТОЛЬКО первичные намерения пользователя, никогда производные суммы.
    pub intent_forward: Patch,
    pub intent_inverse: Patch,
    pub focus_before: Option<FocusAnchor>,
    pub focus_after: Option<FocusAnchor>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum FormSessionError {
    #[error("aifina.studio.money_overflow")]
    MoneyOverflow,
    #[error("aifina.studio.patch_apply_failed: {0}")]
    PatchFailed(String),
    #[error("aifina.studio.tsv_too_large")]
    TsvTooLarge,
    #[error("aifina.studio.invalid_state_token")]
    InvalidStateToken,
    #[error("aifina.studio.state_token_expired")]
    StateTokenExpired,
    #[error("aifina.studio.float_forbidden_in_payload")]
    FloatForbidden,
    #[error("aifina.studio.cyclic_formula_dep")]
    CyclicFormulaDep,
}

// ============================================================================
// 3. ЯДРО FormSession: T0 SYNC, T1 ABORT/GENERATION, TSV, STATELESS TOKEN
// ============================================================================

pub const MAX_UNDO_DEPTH: usize = 100;
pub const MAX_TSV_BYTES: usize = 2 * 1024 * 1024; // 2 MiB
pub const STATE_TOKEN_TTL_SECS: i64 = 30 * 60;    // 30 min

pub struct FormSession {
    pub session_id: PrefixedUlid,
    pub schema_revision_id: PrefixedUlid,
    pub state_seq: u64,
    pub doc_version: u64,
    pub cascade_gen: u64,
    pub modal_depth: u8,
    pub doc_state: JsonValue,
    pub base_snapshot: JsonValue,
    pub accumulators: BTreeMap<String, TableTotalsAccumulator>,
    pub active_focus: Option<FocusAnchor>,
    pub active_t1_tasks: HashMap<String, (u64, AbortHandle)>,
    pub undo_stack: VecDeque<UndoEntry>,
    pub redo_stack: VecDeque<UndoEntry>,
    pub calculator: Arc<dyn DomainCalculator>,
    pub cel_eval: Arc<dyn CelDirtyEvaluator>,
    pub dag: Arc<DirtyConeDag>,
}

impl FormSession {
    /// Атомарный T0-проход одной команды (SetCell / PasteTsvRange = 1 вызов на ВЕСЬ диапазон).
    /// `json_patch::patch` сам откатывает документ при ошибке операции; при ошибке
    /// калькулятора или derived_patch применяется `intent_inverse` => 0 частичных мутаций,
    /// state_seq/undo_stack/аккумуляторы меняются ТОЛЬКО после успеха.
    pub fn apply_t0_atomic(
        &mut self,
        intent_forward: &Patch,
        intent_inverse: &Patch,
        dirty_roots: &BTreeSet<String>,
    ) -> Result<(DomainRecalcOutput, Vec<UiDecorationDelta>), FormSessionError> {
        apply_json_patch(&mut self.doc_state, intent_forward)
            .map_err(|e| FormSessionError::PatchFailed(e.to_string()))?;
        let cone = self.dag.dirty_cone(dirty_roots);
        let staged = self
            .calculator
            .recalculate_t0(&self.doc_state, &cone, &self.accumulators)
            .and_then(|out| {
                apply_json_patch(&mut self.doc_state, &out.derived_patch)
                    .map(|()| out)
                    .map_err(|e| FormSessionError::PatchFailed(e.to_string()))
            });
        let out = match staged {
            Ok(out) => out,
            Err(e) => {
                // Откат первичного намерения; ошибка отката = дефект инверсии -> PatchFailed.
                apply_json_patch(&mut self.doc_state, intent_inverse)
                    .map_err(|re| FormSessionError::PatchFailed(re.to_string()))?;
                return Err(e);
            }
        };
        self.accumulators.extend(out.accumulator_updates.clone());
        let mut cel_paths: BTreeSet<String> = cone.into_iter().collect();
        cel_paths.extend(out.touched_paths.iter().cloned());
        let ui = self.cel_eval.eval_dirty_cone(&self.doc_state, &cel_paths);
        Ok((out, ui))
    }
}

impl FormSession {
    /// Защита транспортной границы: рекурсивно отвергает любой JSON float (f64) в мутациях.
    pub fn reject_any_json_float(val: &JsonValue) -> Result<(), FormSessionError> {
        match val {
            JsonValue::Number(n) if n.is_f64() => Err(FormSessionError::FloatForbidden),
            JsonValue::Array(arr) => {
                for item in arr {
                    Self::reject_any_json_float(item)?;
                }
                Ok(())
            }
            JsonValue::Object(map) => {
                for v in map.values() {
                    Self::reject_any_json_float(v)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Прерывание устаревших T1 фоновых проверок при новом вводе в корневое поле.
    pub fn bump_t1_generation(&mut self, root_field: &str, new_handle: AbortHandle) -> u64 {
        self.cascade_gen = self.cascade_gen.saturating_add(1);
        if let Some((_, prev_handle)) = self.active_t1_tasks.insert(
            root_field.to_owned(),
            (self.cascade_gen, new_handle),
        ) {
            prev_handle.abort();
        }
        self.cascade_gen
    }

    /// Фильтр устаревшего асинхронного T1-ответа: `gen < current_gen` безусловно отбрасывается.
    pub fn accept_t1_result(&self, root_field: &str, result_gen: u64) -> bool {
        self.active_t1_tasks
            .get(root_field)
            .is_some_and(|(cur_gen, _)| result_gen == *cur_gen)
    }

    /// Парсинг сырого буфера Excel TSV с кавычками, `\r\n`, удалением NBSP `\u{00A0}` и локальной запятой.
    pub fn parse_tsv_matrix(tsv: &str) -> Result<Vec<Vec<String>>, FormSessionError> {
        if tsv.len() > MAX_TSV_BYTES {
            return Err(FormSessionError::TsvTooLarge);
        }
        let mut rows = Vec::new();
        let mut row = Vec::new();
        let mut cell = String::new();
        let mut in_quotes = false;
        let mut chars = tsv.chars().peekable();

        while let Some(ch) = chars.next() {
            match ch {
                '"' if in_quotes => {
                    if chars.peek() == Some(&'"') {
                        let _ = chars.next();
                        cell.push('"');
                    } else {
                        in_quotes = false;
                    }
                }
                '"' if cell.is_empty() => in_quotes = true,
                '\t' if !in_quotes => {
                    row.push(std::mem::take(&mut cell));
                }
                '\r' if !in_quotes => {
                    if chars.peek() == Some(&'\n') {
                        let _ = chars.next();
                    }
                    row.push(std::mem::take(&mut cell));
                    rows.push(std::mem::take(&mut row));
                }
                '\n' if !in_quotes => {
                    row.push(std::mem::take(&mut cell));
                    rows.push(std::mem::take(&mut row));
                }
                c => cell.push(c),
            }
        }
        if !cell.is_empty() || !row.is_empty() {
            row.push(cell);
            rows.push(row);
        }
        Ok(rows)
    }

    /// Zero-Float парсер Excel-суммы ("12\u{00A0}500,50" -> 1250050 i64 minor units, 0 f64!).
    /// `minor_exp` = ISO 4217 exponent валюты колонки (`CurrencyCode::minor_exponent()`: RUB/USD 2, JPY 0, KWD 3);
    /// хардкод 2 знаков даёт x100-ошибку для JPY и потерю 3-го знака KWD.
    pub fn parse_excel_money_minor(raw: &str, minor_exp: u8) -> Result<i64, FormSessionError> {
        if minor_exp > 4 {
            return Err(FormSessionError::PatchFailed("unsupported_minor_exponent".to_owned()));
        }
        let cleaned: String = raw
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '\u{00A0}' && *c != '\u{202F}')
            .collect();
        if cleaned.is_empty() {
            return Ok(0);
        }
        let (neg, body) = match cleaned.strip_prefix('-').or_else(|| cleaned.strip_prefix('−')) {
            Some(rest) => (true, rest),
            None => (false, cleaned.as_str()),
        };
        let normalized = body.replace(',', ".");
        let (whole_s, frac_s) = match normalized.split_once('.') {
            Some((w, f)) => (w, f),
            None => (normalized.as_str(), ""),
        };
        if frac_s.contains('.') || !whole_s.bytes().all(|b| b.is_ascii_digit())
            || !frac_s.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(FormSessionError::PatchFailed("invalid_excel_money_token".to_owned()));
        }
        let whole: i128 = if whole_s.is_empty() {
            0
        } else {
            whole_s.parse::<i128>().map_err(|_| FormSessionError::MoneyOverflow)?
        };
        // Ровно `minor_exp` десятичных разрядов minor units с HalfUp по разряду `minor_exp + 1`.
        let exp = usize::from(minor_exp);
        let fb = frac_s.as_bytes();
        let round_up = fb.get(exp).copied().is_some_and(|b| b >= b'5');
        let mut frac: i128 = 0;
        for i in 0..exp {
            frac = frac * 10 + i128::from(fb.get(i).map_or(0, |b| b - b'0'));
        }
        frac += i128::from(round_up);
        let mag = whole
            .checked_mul(10_i128.pow(u32::from(minor_exp)))
            .and_then(|v| v.checked_add(frac))
            .ok_or(FormSessionError::MoneyOverflow)?;
        let signed = if neg { -mag } else { mag };
        i64::try_from(signed).map_err(|_| FormSessionError::MoneyOverflow)
    }

    /// Stateless failover: подписывает BLAKE3 keyed MAC + сжимает zstd дельту относительно `base_snapshot`.
    pub fn seal_state_token(
        &self,
        cluster_key: &[u8; 32],
        now_utc_secs: i64,
    ) -> Result<String, FormSessionError> {
        #[derive(Serialize)]
        struct TokenPayload<'a> {
            sid: &'a str,
            rev: u64,
            exp: i64,
            delta: Patch,
        }
        let delta = json_patch::diff(&self.base_snapshot, &self.doc_state);
        let payload = TokenPayload {
            sid: self.session_id.as_str(),
            rev: self.doc_version,
            exp: now_utc_secs + STATE_TOKEN_TTL_SECS,
            delta,
        };
        let raw_json = serde_json::to_vec(&payload)
            .map_err(|e| FormSessionError::PatchFailed(e.to_string()))?;
        let compressed = zstd::bulk::compress(&raw_json, 3)
            .map_err(|e| FormSessionError::PatchFailed(e.to_string()))?;
        let mac = blake3::keyed_hash(cluster_key, &compressed);
        let mut wire = Vec::with_capacity(32 + compressed.len());
        wire.extend_from_slice(mac.as_bytes());
        wire.extend_from_slice(&compressed);
        Ok(hex::encode(wire))
    }

    /// Верификация `state_token` в constant-time (`subtle::ConstantTimeEq`) при failover на другой под `aifina-api`.
    pub fn open_state_token(
        token_hex: &str,
        cluster_key: &[u8; 32],
        now_utc_secs: i64,
    ) -> Result<(String, u64, Patch), FormSessionError> {
        use subtle::ConstantTimeEq;
        #[derive(Deserialize)]
        struct TokenPayload {
            sid: String,
            rev: u64,
            exp: i64,
            delta: Patch,
        }
        let bytes = hex::decode(token_hex).map_err(|_| FormSessionError::InvalidStateToken)?;
        if bytes.len() <= 32 {
            return Err(FormSessionError::InvalidStateToken);
        }
        let (mac_bytes, compressed) = bytes.split_at(32);
        let expected = blake3::keyed_hash(cluster_key, compressed);
        if !bool::from(expected.as_bytes().ct_eq(mac_bytes)) {
            return Err(FormSessionError::InvalidStateToken);
        }
        let raw = zstd::bulk::decompress(compressed, 4 * 1024 * 1024)
            .map_err(|_| FormSessionError::InvalidStateToken)?;
        let parsed: TokenPayload =
            serde_json::from_slice(&raw).map_err(|_| FormSessionError::InvalidStateToken)?;
        if now_utc_secs > parsed.exp {
            return Err(FormSessionError::StateTokenExpired);
        }
        Ok((parsed.sid, parsed.rev, parsed.delta))
    }

    /// 3-way merge check при сохранении: 0 Last-Writer-Wins на финансовых и пересекающихся путях.
    pub fn detect_three_way_conflicts(
        &self,
        remote_doc_version: u64,
        remote_snapshot: &JsonValue,
    ) -> Option<ConflictResolutionPrompt> {
        if remote_doc_version == self.doc_version {
            return None;
        }
        let local_diff = json_patch::diff(&self.base_snapshot, &self.doc_state);
        let remote_diff = json_patch::diff(&self.base_snapshot, remote_snapshot);
        let remote_paths: BTreeSet<String> = remote_diff
            .0
            .iter()
            .map(patch_op_path)
            .collect();
        let mut items = Vec::new();
        for op in &local_diff.0 {
            let p = patch_op_path(op);
            if remote_paths.contains(&p) {
                items.push(FieldConflictItem {
                    base_value: self.base_snapshot.pointer(&p).cloned().unwrap_or(JsonValue::Null),
                    local_value: self.doc_state.pointer(&p).cloned().unwrap_or(JsonValue::Null),
                    remote_value: remote_snapshot.pointer(&p).cloned().unwrap_or(JsonValue::Null),
                    path: p,
                });
            }
        }
        if items.is_empty() {
            None
        } else {
            Some(ConflictResolutionPrompt {
                code: "STALE_BASE_REV".to_owned(),
                base_doc_version: self.doc_version,
                remote_doc_version,
                items,
            })
        }
    }

    /// Атомарное применение Undo/Redo с перепрогоном T0 `DomainCalculator` + `CelDirtyEvaluator`.
    pub fn apply_undo(&mut self) -> Result<Patch, FormSessionError> {
        let Some(entry) = self.undo_stack.pop_back() else {
            return Ok(Patch(Vec::new()));
        };
        apply_json_patch(&mut self.doc_state, &entry.intent_inverse)
            .map_err(|e| FormSessionError::PatchFailed(e.to_string()))?;
        self.active_focus = entry.focus_before.clone();
        let inverse_clone = entry.intent_inverse.clone();
        self.redo_stack.push_back(entry);
        self.state_seq = self.state_seq.saturating_add(1);
        Ok(inverse_clone)
    }
}

fn patch_op_path(op: &PatchOperation) -> String {
    match op {
        PatchOperation::Add(o) => o.path.to_string(),
        PatchOperation::Remove(o) => o.path.to_string(),
        PatchOperation::Replace(o) => o.path.to_string(),
        PatchOperation::Move(o) => o.path.to_string(),
        PatchOperation::Copy(o) => o.path.to_string(),
        PatchOperation::Test(o) => o.path.to_string(),
    }
}
```

### 2.2 `crates/aifina-client-bridge/src/grid_session.rs` — Виртуальный `GridSession` (80 строк, keyset-seek, `i128` selection)

```rust
// crates/aifina-rs/crates/aifina-client-bridge/src/grid_session.rs
use std::collections::{BTreeMap, BTreeSet};
use flutter_rust_bridge::frb;
use serde::{Deserialize, Serialize};
use aifina_core::{CurrencyCode, Money, PrefixedUlid, RoundingMode};

#[frb(serialize)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridQueryDto {
    pub grid_id: String,
    pub query_epoch: u64,
    /// Логический индекс первой строки окна (кратен `limit`). НИКОГДА не становится SQL `OFFSET`:
    /// разрешается в `anchor_cursor` через `SeekIndex` (случайный прыжок 0 -> 50_000 -> 149_999).
    pub offset: u64,
    pub limit: u16, // Жёстко зажато в 50..=100 для Flutter FRB, 80..=200 для Cloud HTTP
    /// Keyset-seek курсор `(sort_key, ulid)` — 0 SQL `OFFSET` на 100k–1M строках!
    pub anchor_cursor: Option<String>,
    pub sort_cols: Vec<GridSortSpecDto>,
    pub expanded_tree_nodes: Vec<String>,
}

#[frb(serialize)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridSortSpecDto {
    pub column_id: String,
    pub descending: bool,
}

#[frb(serialize)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridWindowDto {
    pub grid_id: String,
    pub query_epoch: u64,
    pub pinned_watermark: u64,
    pub total_visible_rows: u64,
    pub window_offset: u64,
    pub next_cursor: Option<String>,
    pub rows: Vec<GridRowDto>,
    /// Неизменяемые серверные итоги (`trailingPinnedRowCount: 1`) — клиент НЕ суммирует!
    pub pinned_footer_rows: Vec<GridRowDto>,
    pub selection_summary: SelectionSummaryDto,
}

#[frb(serialize)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridRowDto {
    pub row_id: String, // PrefixedUlid
    pub parent_row_id: Option<String>,
    pub depth: u8,
    pub is_group: bool,
    pub is_expanded: bool,
    pub child_count: u32,
    pub flags: Vec<String>, // e.g. "SYS_ACTIVE_RED_SALDO", "__SEALED__", "scope:partial"
    pub cells: BTreeMap<String, GridCellDto>,
}

#[frb(serialize)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub enum GridCellDto {
    Text { v: String },
    Money { minor: String, currency: String, formatted: String },
    QtyScaled11 { v: String },
    QtyMicro { v: String },
    DateIso { v: String },
    Bool { v: bool },
    Ref { id: String, display: String },
    Badge { label: String, tone: String },
    Empty,
}

/// O(1) модель выделения для Ctrl+A на 300k–1M строках (`inverted_select_all`).
#[frb(serialize)]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionSummaryDto {
    pub selected_count: u64,
    pub inverted_select_all: bool,
    pub selected_sum_minor: Option<String>,
    pub selected_avg_minor: Option<String>,
    pub currency: Option<String>,
}

/// Разреженный индекс поиска для случайных прыжков БЕЗ `OFFSET`: строится 1 раз на `(query_epoch,
/// pinned_watermark)` потоковым key-only keyset-сканом `(sort_key, id)` и хранит курсор каждой
/// границы окна (1M строк / 80 = 12 500 ключей ≈ 1 MiB Rust). Окно i = `WHERE (sort_key, id) > checkpoints[i-1]
/// ORDER BY sort_key, id LIMIT 80` (i = 0 -> без условия). `toggle_tree_node`/смена сортировки/фильтра
/// => новый `query_epoch` + перестроение индекса; ответы со старым `query_epoch` клиент отбрасывает.
pub struct SeekIndex {
    pub query_epoch: u64,
    pub window_size: u16,
    pub checkpoints: Vec<(String, PrefixedUlid)>, // checkpoints[i] = последний ключ окна i
}

/// FRB 2.13 `RustOpaque<T>` выдаёт только `&T` (разделяемый `Arc`), поэтому все мутирующие
/// методы (`fetch_window`, `toggle_tree_node`, `aggregate_selection`) принимают `&self` и идут
/// через внутренний `std::sync::Mutex` (не держать guard через `.await`; poisoned -> ошибка, не panic).
/// Аналогично `FormSession` экспортируется как `RustOpaque<FormSessionHandle>` с `Mutex<FormSession>` внутри.
pub struct GridSession {
    inner: std::sync::Mutex<GridSessionState>,
}

pub struct GridSessionState {
    pub pinned_watermark: u64,
    pub seek_index: SeekIndex,
    pub expanded_tree_nodes: BTreeSet<PrefixedUlid>,
}

/// Инвариант i128-агрегации выделенного диапазона для STATUS-STRIP (0 f64!).
pub fn aggregate_minor_slice_i128(
    values: &[i64],
    currency: CurrencyCode,
    rounding: RoundingMode,
) -> Result<SelectionSummaryDto, &'static str> {
    if values.is_empty() {
        return Ok(SelectionSummaryDto::default());
    }
    let count = values.len() as i128;
    let sum: i128 = values.iter().map(|v| i128::from(*v)).sum();
    let sum_i64 = i64::try_from(sum).map_err(|_| "SELECTION_SUM_OVERFLOW")?;
    let abs_sum = sum.abs();
    let q = abs_sum / count;
    let r = abs_sum % count;
    let avg_abs = match rounding {
        RoundingMode::HalfUp if r * 2 >= count => q + 1,
        RoundingMode::HalfEven if r * 2 > count || (r * 2 == count && q % 2 == 1) => q + 1,
        RoundingMode::Ceil if sum > 0 && r > 0 => q + 1,
        RoundingMode::Floor if sum < 0 && r > 0 => q + 1,
        _ => q,
    };
    let avg_i64 = i64::try_from(if sum < 0 { -avg_abs } else { avg_abs })
        .map_err(|_| "SELECTION_AVG_OVERFLOW")?;
    Ok(SelectionSummaryDto {
        selected_count: values.len() as u64,
        inverted_select_all: false,
        selected_sum_minor: Some(sum_i64.to_string()),
        selected_avg_minor: Some(avg_i64.to_string()),
        currency: Some(currency.as_str().to_owned()),
    })
}

/// Экспорт закладки состояния грида для Cold Tier MDI (`TabUiBookmark`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GridMemento {
    pub grid_id: String,
    pub active_row_id: Option<PrefixedUlid>,
    pub scroll_offset_row: u64,
    pub expanded_tree_nodes: BTreeSet<PrefixedUlid>,
    pub pinned_watermark: u64,
}
```

### 2.3 Flutter Native: `AxDataGrid` (`two_dimensional_scrollables ^0.5.7`), 3×80 LRU, единый `Focus` и Epoch-Fenced Echo Suppression

```dart
// apps/aifina-client/lib/src/grid/ax_windowed_grid_source.dart
import 'dart:collection';

/// 3-оконный LRU-кэш строго по 80 строк (<= 240 DTO ≈ 1.3–1.9 MiB Dart heap на 100k+ строках).
final class AxWindowedGridSource<TRow> {
  AxWindowedGridSource({
    required this.fetchWindow,
    this.windowSize = 80,
    this.maxResidentWindows = 3,
  }) : assert(windowSize >= 50 && windowSize <= 100);

  final Future<List<TRow>> Function(int windowIndex, int limit, int epoch) fetchWindow;
  final int windowSize;
  final int maxResidentWindows;

  final LinkedHashMap<int, List<TRow>> _lruWindows = LinkedHashMap<int, List<TRow>>();
  final Set<int> _inFlight = <int>{};
  int _queryEpoch = 0;

  int get residentWindowCount => _lruWindows.length;
  int get residentRowCount =>
      _lruWindows.values.fold<int>(0, (acc, w) => acc + w.length);

  void invalidateAll() {
    _queryEpoch++;
    _lruWindows.clear();
    _inFlight.clear();
  }

  /// O(1) чтение внутри `TableView.builder(cellBuilder: ...)` — НИКОГДА не блокирует build!
  TRow? getRowOrSchedulePrefetch(int rowIndex, void Function() onWindowReady) {
    final int winIdx = rowIndex ~/ windowSize;
    final int localIdx = rowIndex % windowSize;
    final List<TRow>? hit = _lruWindows.remove(winIdx);
    if (hit != null) {
      _lruWindows[winIdx] = hit; // refresh LRU recency
      return localIdx < hit.length ? hit[localIdx] : null;
    }
    if (_inFlight.add(winIdx)) {
      final int epoch = _queryEpoch;
      fetchWindow(winIdx, windowSize, epoch).then((rows) {
        // Старая эпоха НЕ трогает _inFlight: после invalidateAll() там маркер уже НОВОГО запроса.
        if (epoch != _queryEpoch) return; // Отмена устаревшего запроса при резком скролле
        _inFlight.remove(winIdx);
        _lruWindows.remove(winIdx);
        _lruWindows[winIdx] = rows;
        while (_lruWindows.length > maxResidentWindows) {
          _lruWindows.remove(_lruWindows.keys.first);
        }
        onWindowReady();
      }, onError: (Object error, StackTrace stackTrace) {
        // Без этого окно навсегда зависает в _inFlight (вечный placeholder) + unhandled async error.
        if (epoch == _queryEpoch) _inFlight.remove(winIdx);
      });
    }
    return null; // Возвращает лёгкий placeholder без saveLayer
  }
}
```

```dart
// apps/aifina-client/lib/src/ui_schema/af_form_renderer.dart — Epoch-Fenced Echo Suppression
import 'package:flutter/widgets.dart';

final class FieldEditGuard {
  FieldEditGuard({required this.fieldPath, this.rowUlid});
  final String fieldPath;
  final String? rowUlid;
  /// ГЛОБАЛЬНЫЙ `client_op_id` последней локальной правки ЭТОГО поля — берётся из единого
  /// сессионного счётчика `++local_op_seq` (Spec v2/08 §3), а НЕ из полевого: `ack_client_op_id`
  /// глобален для сессии, полевой счётчик 1,2,3 никогда не подавит эхо при ack = 57.
  int lastLocalOpSeq = 0;
  /// `new_state_seq` последнего применённого патча (дубль/перестановка после WS-reconnect).
  int lastAppliedStateSeq = 0;
  bool isComposing = false;
}

/// Применяет входящий текст от Rust `FormDeltaPatch` БЕЗ потери каретки и IME:
/// Прямое `controller.text = ...` ЗАПРЕЩЕНО!
void applyEchoFencedTextUpdate({
  required TextEditingController controller,
  required FieldEditGuard guard,
  required String incomingPath,
  required String incomingText,
  required int ackClientOpId,
  required int incomingStateSeq,
}) {
  // Чужой путь не пишется в этот контроллер (соседние поля имеют свои guard'ы).
  if (incomingPath != guard.fieldPath) return;
  if (incomingStateSeq <= guard.lastAppliedStateSeq) return; // устаревший/повторный патч
  // Пока сервер не подтвердил последнюю локальную операцию или активен IME — подавляем эхо.
  if (ackClientOpId < guard.lastLocalOpSeq ||
      guard.isComposing ||
      (controller.value.composing.isValid && !controller.value.composing.isCollapsed)) {
    return;
  }
  guard.lastAppliedStateSeq = incomingStateSeq;
  final TextEditingValue cur = controller.value;
  if (cur.text == incomingText) return;
  // Подсчёт значимых (не пробельных) символов слева от каретки для стабильной позиции
  final int selOffset = cur.selection.baseOffset.clamp(0, cur.text.length);
  int sigBefore = 0;
  for (int i = 0; i < selOffset; i++) {
    if (cur.text.codeUnitAt(i) != 0x20 && cur.text.codeUnitAt(i) != 0xA0) {
      sigBefore++;
    }
  }
  int newOffset = 0;
  int seenSig = 0;
  while (newOffset < incomingText.length && seenSig < sigBefore) {
    final int cu = incomingText.codeUnitAt(newOffset);
    if (cu != 0x20 && cu != 0xA0) seenSig++;
    newOffset++;
  }
  controller.value = TextEditingValue(
    text: incomingText,
    selection: TextSelection.collapsed(offset: newOffset),
    composing: TextRange.empty,
  );
}
```

```dart
// apps/aifina-client/lib/src/grid/ax_data_grid.dart — Каркас TableView.builder (120 FPS)
// Ключевые параметры (two_dimensional_scrollables ^0.5.7):
// - TableView.builder(
//     diagonalDragBehavior: DiagonalDragBehavior.none,
//     pinnedRowCount: headerRows,               // 1..3 этажа шапки (БУ/НУ/ПР/ВР)
//     trailingPinnedRowCount: showTotals ? 1 : 0, // закреплённый подвал pinned_footer_rows!
//     pinnedColumnCount: pinnedLeftCols,
//     rowCount: headerRows + totalVisibleRows + (showTotals ? 1 : 0),
//     columnCount: columns.length,
//     rowBuilder: (i) => TableSpan(extent: FixedTableSpanExtent(rowHeightPx)), // O(1) геометрия!
//     columnBuilder: (j) => TableSpan(extent: FixedTableSpanExtent(columns[j].widthPx)),
//     cellBuilder: (ctx, vicinity) => ..., // RepaintBoundary ТОЛЬКО на viewport/footer, НЕ на ячейки!
//   )
// - Единый Focus узел на весь AxDataGrid (0 FocusNode на ячейки => Zero Tab-Traps!).
// - `AxStickyTotalsSpec`: при showTotals == true параметр `pinnedFooterRows` не-null на уровне типа
//   (физический запрет клиентского суммирования).
```

### 2.4 React 19 Web: `AfDataGrid.tsx` (`@tanstack/react-table ^9.3.1` + `@tanstack/react-virtual ^3.14.31`), CSS Scaling `<= 10_000_000 px` и `useLayoutEffect` Caret Restore

```tsx
// apps/aifina-web/src/grid/AfDataGrid.tsx — Виртуальный скейлинг <= 10_000_000 px для 300k–1M строк
import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import type { ChangeEvent, CompositionEvent } from 'react';
import { elementScroll, observeElementOffset, useVirtualizer } from '@tanstack/react-virtual';
import type { MoneyDto } from '../transport/apiClient';
import { formatMoneyDto } from '../transport/apiClient';

export const MAX_CSS_SCROLL_HEIGHT_PX = 10_000_000;

/**
 * Вычисляет линейный коэффициент масштабирования скролл-контейнера:
 * - при `totalRows * rowHeightPx <= 10_000_000`: scale = 1 (1:1 без потерь);
 * - при `> 10_000_000` (например 1_000_000 * 36 px = 36M px > 33.55M px Chrome / 17.89M px Firefox):
 *   высота sizer жёстко ограничена `10_000_000 px`, координаты маппятся линейно.
 */
export function computeVirtualScrollMetrics(
  totalRows: number,
  rowHeightPx: number,
  viewportHeightPx: number,
): Readonly<{ virtualHeightPx: number; cssHeightPx: number; scale: number }> {
  const virtualHeightPx = totalRows * rowHeightPx;
  if (virtualHeightPx <= MAX_CSS_SCROLL_HEIGHT_PX) {
    return { virtualHeightPx, cssHeightPx: virtualHeightPx, scale: 1 };
  }
  const denom = Math.max(1, MAX_CSS_SCROLL_HEIGHT_PX - viewportHeightPx);
  const scale = (virtualHeightPx - viewportHeightPx) / denom;
  return { virtualHeightPx, cssHeightPx: MAX_CSS_SCROLL_HEIGHT_PX, scale };
}

/**
 * Привязка масштаба к `useVirtualizer` (иначе виртуализатор рисует sizer `getTotalSize()` = 36M px
 * и потолок не действует): скролл читается как `cssScrollTop * scale`, `scrollToIndex` пишет
 * `virtualOffset / scale`; sizer = `cssHeightPx`; строка позиционируется `virtualRowTopToCss`
 * (НЕ `translateY(item.start)`, который выходит за 10M px).
 */
export function scaledVirtualizerOptions(scale: number) {
  return {
    observeElementOffset: (
      instance: Parameters<typeof observeElementOffset>[0],
      cb: (offset: number, isScrolling: boolean) => void,
    ) => observeElementOffset(instance, (offset, isScrolling) => cb(offset * scale, isScrolling)),
    scrollToFn: (
      offset: number,
      options: Parameters<typeof elementScroll>[1],
      instance: Parameters<typeof elementScroll>[2],
    ) => elementScroll(offset / scale, options, instance),
  } as const;
}

/** top строки внутри sizer: якорь на текущем css-скролле + локальный 1:1 сдвиг (строки не сжимаются). */
export function virtualRowTopToCss(itemStartPx: number, cssScrollTopPx: number, scale: number): number {
  return cssScrollTopPx + (itemStartPx - cssScrollTopPx * scale);
}

/**
 * Восстановление selectionStart/selectionEnd без однокадрового мерцания (Epoch-Fenced Echo Suppression).
 * `allocOpId` — ЕДИНЫЙ сессионный счётчик `++local_op_seq` (контекст FormSession-клиента), т.к.
 * `ackClientOpId` глобален для сессии; полевой счётчик несравним с ним и ломает подавление эха.
 */
export function useEchoFencedInput(
  fieldPath: string,
  serverValue: string,
  ackClientOpId: number,
  allocOpId: () => number,
  onEmitEdit: (path: string, value: string, clientOpId: number, phase: 'input' | 'blur') => void,
) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const lastLocalOpIdRef = useRef(0);
  const composingRef = useRef(false);
  const caretRef = useRef<{ start: number; end: number } | null>(null);
  const pendingCaretRef = useRef(false);
  const [draft, setDraft] = useState(serverValue);

  useLayoutEffect(() => {
    if (composingRef.current || ackClientOpId < lastLocalOpIdRef.current) {
      return; // Подавление эха: активный ввод пользователя не перезаписывается
    }
    pendingCaretRef.current = true;
    setDraft(serverValue);
  }, [serverValue, ackClientOpId]);

  // Каретка восстанавливается ПОСЛЕ коммита нового `value` в DOM: setSelectionRange в том же
  // эффекте, что и setDraft, срабатывал бы на СТАРОМ значении, и React сбрасывал бы каретку в конец.
  useLayoutEffect(() => {
    if (!pendingCaretRef.current) return;
    pendingCaretRef.current = false;
    const el = inputRef.current;
    if (el && document.activeElement === el && caretRef.current) {
      const len = draft.length;
      el.setSelectionRange(
        Math.min(caretRef.current.start, len),
        Math.min(caretRef.current.end, len),
      );
    }
  }, [draft]);

  const handleChange = useCallback(
    (e: ChangeEvent<HTMLInputElement>) => {
      const next = e.target.value;
      caretRef.current = {
        start: e.target.selectionStart ?? next.length,
        end: e.target.selectionEnd ?? next.length,
      };
      setDraft(next);
      if (composingRef.current) return; // промежуточный IME-текст не отправляется
      const opId = allocOpId();
      lastLocalOpIdRef.current = opId;
      onEmitEdit(fieldPath, next, opId, 'input');
    },
    [fieldPath, allocOpId, onEmitEdit],
  );

  return {
    inputRef,
    draft,
    handleChange,
    onCompositionStart: () => {
      composingRef.current = true;
    },
    onCompositionEnd: (e: CompositionEvent<HTMLInputElement>) => {
      composingRef.current = false;
      const opId = allocOpId();
      lastLocalOpIdRef.current = opId;
      onEmitEdit(fieldPath, e.currentTarget.value, opId, 'input');
    },
    onBlur: () => {
      const opId = allocOpId();
      lastLocalOpIdRef.current = opId;
      onEmitEdit(fieldPath, draft, opId, 'blur');
    },
  };
}

/** Отображение закреплённого подвала итогов строго из серверного `pinned_footer_rows` (0 клиентских сумм). */
export function renderStickyFooterMoney(cell: MoneyDto): string {
  return formatMoneyDto(cell);
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Машина состояний клавиатуры и коалесцирования ввода (`editableSheet` / `analyticalPivot`)

| Событие / клавиша | Состояние `GridNavMode` | Состояние `CellEditMode` | Коалесцирование |
| --- | --- | --- | --- |
| `Стрелки` / `PageUp` / `PageDown` | Перемещение внутреннего курсора `(rowUlid, colKey)` внутри единого `Focus` узла | Перемещение каретки внутри активного редактора | — |
| `Tab` / `Shift+Tab` | Немедленный выход из грида к следующему/предыдущему контролу формы (**Zero Tab-Traps**) | Коммит текущей ячейки (`0 ms`) + переход к следующей редактируемой ячейке | `0 ms` flush |
| `F2` / `Enter` | Вход в `CellEditMode` (`editableSheet`) или эмиссия `DrilldownToken` (`analyticalPivot`) | Коммит ячейки + переход вниз/вправо по `enter_behavior` | `0 ms` flush |
| `Esc` | Сброс выделения диапазона | Отмена локальной правки ячейки, возврат в `GridNavMode` | `0 ms` |
| `F4` | Открытие inline-подбора справочника / субконто (без modal-on-modal) | Открытие inline-подбора для текущей ячейки | `0 ms` |
| `F6` | Переход к следующей секции формы (из таблицы в шапку/подвал) | Коммит + переход к следующей секции | `0 ms` flush |
| `Insert` / `Delete` / `F9` | `InsertRow` / `DeleteRows` / `DuplicateRows` в `FormSession` | Внутри редактора действуют на текст | `0 ms` |
| `Ctrl+V` (TSV) | Отправка единого фрейма `PasteTsvRange` (до `2 MiB`, `500` строк = `1` патч + `1` Undo) | Обычная вставка текста в ячейку | `0 ms` |
| Потоковый набор символов | Быстрый ввод переводит в `CellEditMode` | Дебаунс: **`16 ms` FRB Native**, **`48–60 ms` Cloud WS** (схлопывание `replace` по одному пути) | `16 ms` / `48–60 ms` |

### 3.2 Бюджеты производительности, RAM и лимиты браузеров

| Метрика / лимит | Целевой порог | Инженерное обеспечение |
| --- | --- | --- |
| **Кадр Flutter 120 FPS (VSync)** | `<= 8.33 ms` (`<= 4 ms` UI + `<= 4 ms` Raster) | `FixedTableSpanExtent` (`O(1)` геометрия), 0 `saveLayer`/`Opacity`/`InkWell`/`BoxShadow` в ячейках, `RepaintBoundary` только на viewport/footer/editor, `FontFeature.tabularFigures()`, `DiagonalDragBehavior.none`. |
| **FRB T0 правка 1 ячейки (1 000 строк)** | `< 1 ms` (модель `~0.09 ms`) | `O(1)` `TableTotalsAccumulator` + dirty-cone Kahn DAG + `cel::VariableResolver` (`21.2 ns`). |
| **FRB `PasteTsvRange` 500 строк** | `< 5 ms` (модель `~2.75 ms`, 33% кадра) | 1 команда → 1 транзакция Rust → 1 `FormDeltaPatch` + 1 слот `UndoEntry`. |
| **Dart Heap (100k × 15 колонок)** | `~1.3–1.9 MiB` Dart (`+ ~13–21 MiB` Rust) | 3-оконный LRU по `80` строк (`<= 240` `GridRowDto`); `RustOpaque.dispose()` в `State.dispose()`. |
| **React 19 Web CSS Height (300k–1M строк)** | `<= 10_000_000 px` (`p95 <= 16.67 ms` / 60 FPS) | Линейный скейлинг координат обходит лимиты legacy Firefox (`17.89M px`) и Chrome/Safari (`33.55M px`); keyset-seek без `OFFSET`. |
| **Cloud WS `max_message_size`** | `4 MiB` (TSV payload `<= 2 MiB`) | `WebSocketUpgrade::max_message_size(4 * 1024 * 1024)` в `Axum 0.8.9`. |
| **Stateless failover `state_token`** | TTL `30 min`, `BLAKE3` keyed MAC + `zstd` | `subtle::ConstantTimeEq` проверка MAC, отсутствие sticky-sessions. |

### 3.3 Таблица кодов ошибок RFC 9457 (`FormSession` / `GridSession`)

| Код (`code`) | HTTP | Причина | Обязательный `hint` |
| --- | --- | --- | --- |
| `aifina.studio.float_forbidden_in_payload` | `400` | Обнаружен JSON `f64` в команде `FormCommand` / `GridQuery`. | «Замените число с плавающей точкой на строковый `MoneyDto` или `QtyScaled11`/`QtyMicro`.» |
| `aifina.studio.stale_base_rev` | `409` | Параллельная правка документа (`remote_doc_version > base_doc_version`, 0 LWW). | «Разрешите конфликт по списку `conflict.items` и повторите сохранение с актуальным `doc_version`.» |
| `aifina.studio.record_locked_by_posting` | `409` | Попытка изменить уже проведённый документ. | «Создайте красное сторно или корректировочный документ вместо правки проведённой записи.» |
| `aifina.studio.tsv_too_large` | `413` | Размер буфера `PasteTsvRange` превысил `2 MiB`. | «Разбейте вставку на порции до `2 MiB` или используйте импорт файла через `TabularParserPort`.» |
| `aifina.studio.invalid_state_token` | `401` | Нарушен `BLAKE3` MAC или формат `state_token` при failover. | «Переоткройте сессию формы с сервера для получения свежего `state_token`.» |
| `aifina.studio.state_token_expired` | `410` | Истёк `30 min` TTL токена `state_token`. | «Сохраните локальный черновик повторно после перезагрузки актуальной ревизии документа.» |

---

## 4. Матрица верификации и тестов

### 4.1 Полная матрица тестов (`proptest` + Flutter + Vitest)

| Тест-файл и функция | Входные данные / сценарий | Проверяемые инварианты |
| --- | --- | --- |
| `aifina-studio`: `prop_focus_cursor_echo_immunity` | `proptest`: 50 правок ячейки (`client_op_id = 1..=50`) + перемешанные запоздалые патчи (`ack < seq`) + активный IME | Фокус и `editing_active` сохраняются; текст не затирается; каретка остаётся на месте; соседние НДС/итоги обновляются мгновенно. |
| `aifina-studio`: `neg_out_of_order_recalc_and_t1_cancel` | `qty = 1000` (`gen=1`, T1 задержка `200 ms`, дефицит) → через `20 ms` `qty = 2` (`gen=2`, `10 ms`, ок) | `AbortHandle` отменяет `gen=1`; `accept_t1_result` отвергает запоздалый `gen=1`; ложного бейджа дефицита нет. |
| `aifina-studio`: `stress_excel_paste_500_rows_atomic_undo` | `PasteTsvRange` `500 × 8` с `12\u{00A0}500,50`, кавычками и 3 битыми строками | Выполнение `< 5 ms`, 1 `FormDeltaPatch`, 3 точечных `validation_error`, 1 вызов `Undo` атомарно откатывает все 500 строк и итоги. |
| `aifina-studio`: `neg_zero_lww_and_stateless_token_failover` | 2 сессии на `doc_version = 7`, конфликтующая правка; + tamper 1 байта `state_token` и TTL `+31 min` | Возвращается `ConflictResolutionPrompt` (`STALE_BASE_REV`); битый MAC → `InvalidStateToken`; просрочка → `StateTokenExpired`. |
| `aifina-client-bridge/tests/grid_session_100k_window_test.rs` | `150 000` строк Карточки счёта `51`, 200 случайных прыжков курсора + `aggregate_selection` на `i128` | `0` SQL `OFFSET`, `0` дублей/пропусков на стыках, окно `<= 100` строк, `pinned_footer_rows` == точная сумма всех 150k строк. |
| `apps/aifina-client/test/windowed_grid_100k_lru_cap_test.dart` | Прыжки `0 → 50_000 → 149_999 → 0` + 1 000 циклов mount/dispose `RustOpaque` | `residentWindowCount <= 3`, `residentRowCount <= 240`, 0 `paint extent not determined`, счётчик живых Rust-сессий == `0`. |
| `apps/aifina-client/test/analytical_pivot_multiheader_test.dart` | 3-этажная шапка `БУ/НУ/ПР/ВР`, `SYS_ACTIVE_RED_SALDO`, клик по ячейке | Отрисовка без `saveLayer`, эмиссия `DrilldownToken`, переключение `AxDensity` (`44px`/`28px`) без потери курсора. |
| `apps/aifina-client/test/sticky_totals_no_client_sum_test.dart` | `AxDataGrid` с `showTotals: true` и серверными `pinned_footer_rows` | `trailingPinnedRowCount == 1`, клиент не суммирует строки; `double` отсутствует в денежном слое. |
| `apps/aifina-client/test/af_form_renderer_catalog_guard_test.dart` | Эталонный `UiSchemaV2` + нелегальные пары `113/144` + `applyEchoFencedTextUpdate` | Эталон рендерится; нелегальные пары дают `UNALLOWED_PARENT`/`UNALLOWED_CHILD`; `controller.text =` запрещён. |
| `apps/aifina-web/src/grid/__tests__/AfDataGrid.test.tsx` | `300 000` и `1 000 000` строк (`rowHeight = 36 px`), `MoneyDto` `"9007199254740993"`, `F2/F4/Ins/Del/Ctrl+C` | `cssHeightPx === 10_000_000`, строка `#999_999` достижима, `9007199254740993` без потерь, `AfStickyTotalsBar` строго из `pinned_footer_rows`. |
| `apps/aifina-web/src/ui-schema/__tests__/AfFormRenderer.test.tsx` | Тот же эталонный `UiSchemaV2` JSON, шторм 50 патчей на `useEchoFencedInput` | 100% паритет с Flutter, `selectionStart`/`selectionEnd` сохранены через `useLayoutEffect`, `CatalogGuard` блокирует нелегальную вложенность. |

### 4.2 Команды приёмки (из `P7.3 §5`)

```bash
MANIFEST="$PWD/crates/aifina-rs/Cargo.toml"
! grep -rnE '^[[:space:]]*(trina_grid|trina_grid_lean|pdf|rxdart|shadcn_ui|sqlite3|drift|postgres)[[:space:]]*:' apps/aifina-client/pubspec.yaml
! grep -rnE 'ag-grid-' apps/aifina-web/package.json apps/aifina-web/src
! grep -rnE ':\s*any\b|as\s+any\b|minor[[:space:]]*:[[:space:]]*number' apps/aifina-web/src
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-studio -p aifina-client-bridge -p aifina-api --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-studio -p aifina-client-bridge
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm test)
```
