# P7.3 · Материал #29 — `RustOpaque<GridSession>`, `StreamSink<IntentEvent>` и бюджет нулевых джанков 120 FPS (`8.33 ms`) для `AxDataGrid`

> **Карточка задачи:** [`P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md`](../../P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md)
> **Нормативные спеки (АБСОЛЮТНЫЙ ПРИОРИТЕТ):** [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/07`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`v2/08`](../../../../specs/v2/08-managed-forms-protocol-and-axdatagrid.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Статус:** Самодостаточный механический чертёж для исполнителя `P7.3` (100% спецификация 120 FPS рендеринга, явного `RustOpaque`, коалесцирования `StreamSink`/ввода и 3-оконного LRU-кэша в `apps/aifina-client`).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Точное соответствие `P7.3 §2 Locked Write Set`

| Слой | Файлы в `§2 Locked Write Set` | Зона ответственности |
|---|---|---|
| **Rust Core — Studio** | `crates/aifina-rs/crates/aifina-studio/src/form_session.rs` | `FormSession`: T0 Sync dirty-cone Kahn DAG (`< 1 ms`), `DomainCalculator` SPI с `O(1)` аккумуляторами, T1 Async `AbortHandle` + `cascade_gen`, RFC 6902 (`json-patch = "5.0.0"`), `ack_client_op_id`, `PasteTsvRange`, `state_token` (`zstd` + `BLAKE3`, TTL `30 min`) |
| **Rust Bridge (FRB v2.13)** | `crates/aifina-rs/crates/aifina-client-bridge/src/grid_session.rs`, `src/api.rs`, `src/lib.rs`, `tests/grid_session_100k_window_test.rs` | Явный `crate::frb_generated::RustOpaque<GridSession>` (`T: Send + Sync`, `#[frb(serialize)]`), keyset-seek `(sort_key, ulid)` по `80` строк (`0 OFFSET`), `pinned_footer_rows`, `toggle_tree_node`, `grid_export_memento_json`, `aggregate_selection` на `i128` + `RoundingMode::HalfUp`, `StreamSink<IntentEvent>` |
| **Rust API (Cloud/Web)** | `crates/aifina-rs/crates/aifina-api/src/routes/analytics.rs` | Паритетный `POST /api/v1/analytics/grid-window` (окно `80–200` строк по `(sort_key, ulid)`, серверные `pinned_footer_rows`) |
| **Thin Flutter Native UI** | `apps/aifina-client/pubspec.yaml`, `lib/src/grid/{ax_data_grid.dart,editable_sheet_controller.dart,skd_table_view_engine.dart,ax_windowed_grid_source.dart,sticky_totals_and_selection_bar.dart}`, `lib/src/ui_schema/{af_form_renderer.dart,af_money_input.dart}`, `test/{windowed_grid_100k_lru_cap_test.dart,analytical_pivot_multiheader_test.dart,sticky_totals_no_client_sum_test.dart,af_form_renderer_catalog_guard_test.dart}` | `two_dimensional_scrollables: ^0.5.7` (`TableView.builder`, `FixedTableSpanExtent`, `trailingPinnedRowCount: 1`), 3-оконный LRU-кэш (`<= 240` строк ≈ `1.3–1.9 MiB` Dart heap), единый `Focus` узел (Zero Tab-Traps), Epoch-Fenced Echo Suppression (`controller.value = TextEditingValue(...)`), бюджет `<= 8.33 ms/frame` |

### 1.2. Зафиксированные пины и жёсткие запреты

| Технология / Паттерн | Нормативное решение | Жёстко запрещено |
|---|---|---|
| **Flutter 2D-грид** | **`two_dimensional_scrollables: ^0.5.7`** (`TableView.builder`) | `trina_grid`, `trina_grid_lean` (~177–273 MiB RAM, мутация состояния в Dart), `DataTable` внутри `SingleChildScrollView` (10–11 FPS на 1k строк) |
| **FRB Opaque Handle** | Явный **`crate::frb_generated::RustOpaque<GridSession>`** / **`RustOpaque<FormSession>`** | **`#[frb(opaque)]` / `RustAutoOpaque`** (скрытый внешний `RwLock` вызывает lock contention при скролле 100k-таблицы) |
| **Кодек окон грида** | **`#[frb(serialize)]` (SSE)** на `grid_fetch_window` / `form_apply_field_edit` | CST+DCO на плотных массивах сотен мелких `GridCellDto` (избыточные Dart heap-аллокации) |
| **Деньги в ячейках и итогах** | `MoneyDto { minor: String, currency: String }` (Rust `i64` / агрегатор `i128` + `RoundingMode::HalfUp`) | `double`, `num`, `f32`/`f64`, клиентское суммирование `pinned_footer_rows` |
| **Отрисовка 120 FPS** | Плоская `TableSpanDecoration`, `.withValues(alpha: ...)`, `FontFeature.tabularFigures()`, `RepaintBoundary` **per pane** | `saveLayer()`, `BackdropFilter`, `ShaderMask`, виджет `Opacity`, `ColorFiltered`, `Clip.antiAliasWithSaveLayer`, `InkWell`, `Material`, `BoxShadow`, `RepaintBoundary` на каждую строку/ячейку, `withOpacity()` |
| **Курсор ввода в форме** | `controller.value = TextEditingValue(text: ..., selection: ...)` + `FocusAnchor` по row `PrefixedUlid` | `controller.text = ...` (сбрасывает курсор в конец), привязка фокуса к числовому индексу строки |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Бюджет кадра 120 FPS (`8.33 ms`) и холодного старта (`< 400 ms`)

> **Синтез профилирования Impeller 2026 (`image1.png` — Neon §3):**
>
> | Метрика производительности | Целевой бюджет | Декомпозиция / примечание |
> |---|---:|---|
> | **Бюджет кадра 120 Гц (UI + Raster)** | **`<= 8.33 ms`** | `p99 FrameTiming.totalSpan < 8.33 ms` на 120 Гц; `missed_frame_rasterizer_budget_count < 1%` |
> | **Бюджет кадра 60 Гц (UI + Raster)** | **`<= 16.67 ms`** | `average_frame_rasterizer_time_millis < 12.0 ms`, `p99 < 16.0 ms` |
> | **Выигрыш отклика касания iOS (Flutter 3.50)** | **`~8.0 ms` (120 Гц) / `~16.0 ms` (60 Гц)** | Встроен в Flutter 3.50; не расходуется на `saveLayer` |
> | **Холодный старт (`Time-To-First-Frame`)** | **`< 400 ms`** | Базовый старт Impeller (2026 оценка): `~250 ms` (`62.5%`) + `AifinaRustLib.init() + SQLite WAL + 1-й экран`: **`<= 150 ms`** (`37.5%`); на Windows — Skia opt-out `134–351 ms` |
> | **Синхронный пересчёт ячейки (`T0 Sync`)** | **`< 1.0 ms`** | Dirty-cone Kahn DAG + `O(1)` аккумуляторы итогов в Rust |
> | **Сквозной `F5` click-to-grid paint** | **`p95 <= 300 ms`** | `<= 150 ms` Rust `SemanticQuery` + `<= 150 ms` клиентская отрисовка |

---

### 2.2. Явный `RustOpaque<GridSession>` с keyset-seek, `i128` агрегатором и `StreamSink<IntentEvent>` с коалесцированием `16 ms`

```rust
// crates/aifina-rs/crates/aifina-client-bridge/src/grid_session.rs
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use aifina_core::money::{CurrencyCode, Money, RoundingMode};
use flutter_rust_bridge::frb;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::api::{IntentEvent, MoneyDto, ProblemDetails};
use crate::frb_generated::{RustOpaque, StreamSink};

pub const DEFAULT_GRID_WINDOW_LIMIT: u32 = 80;
pub const MAX_GRID_WINDOW_LIMIT: u32 = 200;
pub const STREAM_COALESCE_WINDOW_MS: u64 = 16; // 1 тик 60 Гц / 2 тика 120 Гц, 0 backpressure штормов

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct KeysetCursorDto {
    pub sort_key: String, // Лексикографически сравнимый ключ сортировки (UTF-8 / zero-padded)
    pub row_ulid: String, // PrefixedUlid: "jrn_01J..." / "doc_01J..." (строгий tie-breaker, 0 OFFSET!)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct GridCellDto {
    pub col_key: String,
    pub formatted_text: String,       // Отформатировано в Rust (UI не форматирует суммы и даты!)
    pub money: Option<MoneyDto>,
    pub align: u8,                    // 0=left, 1=right (числа/деньги), 2=center
    pub semantic_tone: u8,            // 0=neutral, 1=debit, 2=credit, 3=danger_red_saldo, 4=sealed
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct GridRowDto {
    pub row_ulid: String,             // Иммутабельный PrefixedUlid (ключ FocusAnchor!)
    pub logical_index: u32,
    pub depth: u8,
    pub is_group_header: bool,
    pub is_expanded: bool,
    pub drilldown_token: Option<String>,
    pub cells: Vec<GridCellDto>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct StickyTotalsDto {
    pub columns: BTreeMap<String, MoneyDto>, // Вычислено строго в Rust по всей выборке (0 клиентского суммирования)
    pub sealed_columns: Vec<String>,         // "__SEALED__" при SCP (k < 3 или доля лидера > 50%)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct GridWindowDto {
    pub watermark_seq: u64,
    pub total_rows: u32,
    pub window_start_index: u32,
    pub next_cursor: Option<KeysetCursorDto>,
    pub prev_cursor: Option<KeysetCursorDto>,
    pub rows: Vec<GridRowDto>,
    pub pinned_footer_rows: Vec<StickyTotalsDto>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct GridSelectionRange {
    pub row_ulids: Vec<String>,
    pub col_key: String,
    pub currency: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct SelectionSummaryDto {
    pub count: u32,
    pub non_empty_count: u32,
    pub sum: MoneyDto,
    pub avg: MoneyDto, // Рассчитан в i128 с явным RoundingMode::HalfUp
    pub min: Option<MoneyDto>,
    pub max: Option<MoneyDto>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GridMemento {
    pub view_key: String,
    pub filter_json: Option<String>,
    pub sort_col: Option<String>,
    pub descending: bool,
    pub expanded_nodes: BTreeSet<String>,
    pub anchor_cursor: Option<KeysetCursorDto>,
    pub pinned_watermark: u64,
}

/// Внутреннее состояние сессии грида (Send + Sync; мелкогранулярный RwLock внутри,
/// 0 внешнего RwLock от RustAutoOpaque).
pub struct GridSession {
    pub(crate) session_id: String,
    pub(crate) state: RwLock<GridMemento>,
    pub(crate) source: Arc<dyn GridDataProvider + Send + Sync>,
}

pub trait GridDataProvider: Send + Sync {
    fn fetch_keyset_window(
        &self,
        memento: &GridMemento,
        after: Option<&KeysetCursorDto>,
        approx_index: u32,
        limit: u32,
    ) -> Result<GridWindowDto, ProblemDetails>;

    fn fetch_column_values_minor(
        &self,
        memento: &GridMemento,
        range: &GridSelectionRange,
    ) -> Result<Vec<i64>, ProblemDetails>;
}

impl GridSession {
    /// Точная агрегация выделенного диапазона в `i128` с явным `RoundingMode::HalfUp` (0 float).
    pub fn aggregate_selection_i128(
        &self,
        range: &GridSelectionRange,
    ) -> Result<SelectionSummaryDto, ProblemDetails> {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        let values = self.source.fetch_column_values_minor(&guard, range)?;
        let count = range.row_ulids.len() as u32;
        let non_empty_count = values.len() as u32;

        let mut sum: i128 = 0;
        let mut min_v: Option<i64> = None;
        let mut max_v: Option<i64> = None;
        for &v in &values {
            sum += i128::from(v);
            min_v = Some(min_v.map_or(v, |m| m.min(v)));
            max_v = Some(max_v.map_or(v, |m| m.max(v)));
        }

        let avg_minor: i128 = if non_empty_count == 0 {
            0
        } else {
            div_round_i128(sum, i128::from(non_empty_count), RoundingMode::HalfUp)
        };

        // Проверка диапазона ISO 4217 i64
        let sum_i64 = i64::try_from(sum).map_err(|_| overflow_problem("sum"))?;
        let avg_i64 = i64::try_from(avg_minor).map_err(|_| overflow_problem("avg"))?;

        Ok(SelectionSummaryDto {
            count,
            non_empty_count,
            sum: MoneyDto { minor: sum_i64.to_string(), currency: range.currency.clone() },
            avg: MoneyDto { minor: avg_i64.to_string(), currency: range.currency.clone() },
            min: min_v.map(|v| MoneyDto { minor: v.to_string(), currency: range.currency.clone() }),
            max: max_v.map(|v| MoneyDto { minor: v.to_string(), currency: range.currency.clone() }),
        })
    }
}

/// Явное целочисленное деление `i128` с явным `RoundingMode` (0 float).
fn div_round_i128(num: i128, den: i128, mode: RoundingMode) -> i128 {
    let q = num / den;
    let r = num % den;
    if r == 0 {
        return q;
    }
    let abs_r2 = r.abs().saturating_mul(2);
    match mode {
        RoundingMode::HalfUp => {
            if abs_r2 >= den {
                if num >= 0 { q + 1 } else { q - 1 }
            } else {
                q
            }
        }
        RoundingMode::HalfEven => {
            if abs_r2 > den || (abs_r2 == den && q % 2 != 0) {
                if num >= 0 { q + 1 } else { q - 1 }
            } else {
                q
            }
        }
        RoundingMode::Floor => if num < 0 { q - 1 } else { q },
        RoundingMode::Ceil => if num > 0 { q + 1 } else { q },
        RoundingMode::WholeUnitHalfUp => q,
    }
}

fn overflow_problem(metric: &str) -> ProblemDetails {
    ProblemDetails {
        r#type: "urn:aifina:problem:grid:selection_overflow".into(),
        code: "aifina.grid.selection_overflow".into(),
        status: 422,
        title: "Selection Aggregate Overflow".into(),
        detail: format!("Переполнение i64 при агрегации метрики {metric}."),
        hint: Some("Сузьте выделенный диапазон строк или используйте итоговый отчёт СКД 2.0.".into()),
        instance: "grid_selection".into(),
        trace_id: "local".into(),
        field_errors: vec![],
    }
}

// --- Экспортируемые функции FRB (строго #[frb(serialize)] + явный RustOpaque) ---

#[frb(serialize)]
pub async fn grid_fetch_window(
    session: &RustOpaque<GridSession>,
    cursor: Option<KeysetCursorDto>,
    approx_index: u32,
    limit: u32,
) -> Result<GridWindowDto, ProblemDetails> {
    let clamped = limit.clamp(1, MAX_GRID_WINDOW_LIMIT);
    let memento = session.state.read().unwrap_or_else(|e| e.into_inner()).clone();
    let source = Arc::clone(&session.source);
    // Выполняем чтение SQLite на blocking pool, не занимая Tokio worker
    tokio::task::spawn_blocking(move || {
        source.fetch_keyset_window(&memento, cursor.as_ref(), approx_index, clamped)
    })
    .await
    .map_err(|e| ProblemDetails {
        r#type: "urn:aifina:problem:grid:join_error".into(),
        code: "aifina.grid.join_error".into(),
        status: 500,
        title: "Grid Worker Interrupted".into(),
        detail: e.to_string(),
        hint: Some("Повторите запрос окна таблицы.".into()),
        instance: session.session_id.clone(),
        trace_id: "local".into(),
        field_errors: vec![],
    })?
}

#[frb(serialize)]
pub async fn grid_toggle_tree_node(
    session: &RustOpaque<GridSession>,
    node_id: String,
    approx_index: u32,
) -> Result<GridWindowDto, ProblemDetails> {
    {
        let mut guard = session.state.write().unwrap_or_else(|e| e.into_inner());
        if !guard.expanded_nodes.remove(&node_id) {
            guard.expanded_nodes.insert(node_id);
        }
    }
    grid_fetch_window(session, None, approx_index, DEFAULT_GRID_WINDOW_LIMIT).await
}

/// Синхронный экспорт снимка перед LRU-вытеснением вкладки (< 0.1 ms, без Tokio hop).
#[frb(sync)]
pub fn grid_export_memento_json(session: &RustOpaque<GridSession>) -> String {
    let guard = session.state.read().unwrap_or_else(|e| e.into_inner());
    serde_json::to_string(&*guard).unwrap_or_else(|_| "{}".into())
}

#[frb(serialize)]
pub async fn grid_aggregate_selection(
    session: &RustOpaque<GridSession>,
    range: GridSelectionRange,
) -> Result<SelectionSummaryDto, ProblemDetails> {
    session.aggregate_selection_i128(&range)
}

/// Backpressure + 16 ms коалесцирование для `StreamSink<IntentEvent>`:
/// предотвращает перегрузку Dart UI Isolate при массовом импорте/проведении (200+ событий/с).
pub fn spawn_coalesced_intent_forwarder(
    mut rx: mpsc::Receiver<IntentEvent>,
    sink: StreamSink<IntentEvent>,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let mut pending_ledger: Option<(String, BTreeSet<String>, u64)> = None;
        let mut pending_sync: Option<IntentEvent> = None;
        let mut flush_interval = tokio::time::interval(Duration::from_millis(STREAM_COALESCE_WINDOW_MS));
        flush_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                maybe_ev = rx.recv() => {
                    let Some(ev) = maybe_ev else { break; };
                    match ev {
                        IntentEvent::LedgerInvalidated { org_id, affected_accounts, watermark_seq } => {
                            let entry = pending_ledger.get_or_insert_with(|| (org_id.clone(), BTreeSet::new(), watermark_seq));
                            entry.0 = org_id;
                            entry.1.extend(affected_accounts);
                            entry.2 = entry.2.max(watermark_seq);
                        }
                        ev @ IntentEvent::SyncStateChanged { .. } => {
                            // Последнее состояние вытесняет устаревшее в окне 16 ms
                            pending_sync = Some(ev);
                        }
                        urgent => {
                            // SecurityVaultLocked / HardwareTokenStatus / WalHealthAlert доставляются немедленно
                            if sink.add(urgent).is_err() {
                                break;
                            }
                        }
                    }
                }
                _ = flush_interval.tick() => {
                    if let Some((org_id, accounts, watermark_seq)) = pending_ledger.take() {
                        let merged = IntentEvent::LedgerInvalidated {
                            org_id,
                            affected_accounts: accounts.into_iter().collect(),
                            watermark_seq,
                        };
                        if sink.add(merged).is_err() {
                            break;
                        }
                    }
                    if let Some(sync_ev) = pending_sync.take() {
                        if sink.add(sync_ev).is_err() {
                            break;
                        }
                    }
                }
            }
        }
        // StreamSink закрывается автоматически при Drop (в FRB v2 нет метода close())
    });
}
```

---

### 2.3. 3-оконный LRU-кэш (`<= 240` строк ≈ `1.3–1.9 MiB`) и `AxDataGrid` на `two_dimensional_scrollables ^0.5.7`

```dart
// apps/aifina-client/lib/src/grid/ax_windowed_grid_source.dart
import 'dart:collection';
import 'package:flutter/foundation.dart';
import '../transport/aifina_transport.dart';

/// 3-оконный LRU-кэш по 80 строк (residentRowCount <= 240, ~1.3..1.9 MiB Dart heap).
/// Нулевое клиентское суммирование: pinnedFooterRows всегда берутся строго из Rust.
final class AxWindowedGridSource extends ChangeNotifier {
  static const int kWindowSize = 80;
  static const int kMaxResidentWindows = 3; // <= 240 строк в памяти одновременно

  final GridHandle _handle;
  final LinkedHashMap<int, GridWindowDto> _lruWindows = LinkedHashMap<int, GridWindowDto>();
  final Set<int> _inFlightBuckets = <int>{};

  int _totalRows = 0;
  List<StickyTotalsDto> _pinnedFooterRows = const <StickyTotalsDto>[];
  int _watermarkSeq = 0;

  AxWindowedGridSource(this._handle);

  int get totalRows => _totalRows;
  int get watermarkSeq => _watermarkSeq;
  List<StickyTotalsDto> get pinnedFooterRows => _pinnedFooterRows;
  int get residentWindowCount => _lruWindows.length;
  int get residentRowCount =>
      _lruWindows.values.fold<int>(0, (acc, w) => acc + w.rows.length);

  GridRowDto? rowAt(int logicalIndex) {
    final bucket = logicalIndex ~/ kWindowSize;
    final cached = _lruWindows.remove(bucket);
    if (cached != null) {
      // Перемещаем в хвост LRU как наиболее свежий
      _lruWindows[bucket] = cached;
      final localIdx = logicalIndex - cached.windowStartIndex;
      if (localIdx >= 0 && localIdx < cached.rows.length) {
        return cached.rows[localIdx];
      }
    }
    _schedulePrefetch(bucket);
    return null;
  }

  Future<void> loadInitial() async => _fetchBucket(0, cursor: null);

  void _schedulePrefetch(int bucket) {
    if (!_inFlightBuckets.contains(bucket)) {
      _fetchBucket(bucket, cursor: _resolveCursorForBucket(bucket));
    }
    // Предвыборка соседнего окна вперёд, если не превышен лимит in-flight
    final nextBucket = bucket + 1;
    if (nextBucket * kWindowSize < _totalRows &&
        !_lruWindows.containsKey(nextBucket) &&
        !_inFlightBuckets.contains(nextBucket)) {
      _fetchBucket(nextBucket, cursor: _resolveCursorForBucket(nextBucket));
    }
  }

  KeysetCursorDto? _resolveCursorForBucket(int bucket) {
    if (bucket > 0) {
      final prev = _lruWindows[bucket - 1];
      if (prev != null && prev.nextCursor != null) {
        return prev.nextCursor;
      }
    }
    return null;
  }

  Future<void> _fetchBucket(int bucket, {required KeysetCursorDto? cursor}) async {
    if (_handle.isDisposed) return;
    _inFlightBuckets.add(bucket);
    try {
      final window = await _handle.fetchWindow(
        cursorKey: cursor?.encode(),
        limit: kWindowSize,
      );
      if (_handle.isDisposed) return;

      _totalRows = window.totalRows;
      _watermarkSeq = window.watermarkSeq;
      _pinnedFooterRows = window.pinnedFooterRows;

      _lruWindows.remove(bucket);
      _lruWindows[bucket] = window;
      while (_lruWindows.length > kMaxResidentWindows) {
        _lruWindows.remove(_lruWindows.keys.first);
      }
      notifyListeners();
    } finally {
      _inFlightBuckets.remove(bucket);
    }
  }

  @override
  void dispose() {
    _lruWindows.clear();
    if (!_handle.isDisposed) {
      _handle.dispose(); // Детерминированный drop RustOpaque<GridSession>
    }
    super.dispose();
  }
}
```

```dart
// apps/aifina-client/lib/src/grid/ax_data_grid.dart
import 'dart:ui' show FontFeature;
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:two_dimensional_scrollables/two_dimensional_scrollables.dart';
import 'ax_windowed_grid_source.dart';

/// Плотность таблицы: Compact (Главбух, 28 px) vs Comfortable (Владелец, 44 px).
enum AxDensity {
  compact(28.0),
  comfortable(44.0);

  final double rowHeight;
  const AxDensity(this.rowHeight);
}

/// 120 FPS виртуализированный 2D-грид (0 saveLayer, 0 InkWell/BoxShadow в ячейках,
/// 0 FocusNode на ячейки -> единый Focus-узел, 1 RepaintBoundary на весь viewport).
final class AxDataGrid extends StatefulWidget {
  final AxWindowedGridSource source;
  final List<AxColumnSpec> columns;
  final AxDensity density;
  final int pinnedColumnCount;
  final bool showTotals;
  final void Function(String drilldownToken)? onDrilldown;
  final void Function(String rowUlid, String colKey)? onBeginEdit;

  const AxDataGrid({
    super.key,
    required this.source,
    required this.columns,
    this.density = AxDensity.compact,
    this.pinnedColumnCount = 1,
    this.showTotals = true,
    this.onDrilldown,
    this.onBeginEdit,
  });

  @override
  State<AxDataGrid> createState() => _AxDataGridState();
}

final class _AxDataGridState extends State<AxDataGrid> {
  // ЕДИНЫЙ FocusNode на весь 100k-грид — Zero Tab-Traps!
  late final FocusNode _gridFocusNode;
  late final ScrollController _verticalController;
  late final ScrollController _horizontalController;

  int _activeRow = 0;
  int _activeCol = 0;

  @override
  void initState() {
    super.initState();
    _gridFocusNode = FocusNode(debugLabel: 'AxDataGrid');
    _verticalController = ScrollController();
    _horizontalController = ScrollController();
    widget.source.addListener(_onSourceUpdated);
  }

  @override
  void dispose() {
    widget.source.removeListener(_onSourceUpdated);
    _gridFocusNode.dispose();
    _verticalController.dispose();
    _horizontalController.dispose();
    super.dispose();
  }

  void _onSourceUpdated() {
    if (mounted) setState(() {});
  }

  KeyEventResult _handleGridKeyEvent(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent && event is! KeyRepeatEvent) {
      return KeyEventResult.ignored;
    }
    final key = event.logicalKey;
    final maxRow = (widget.source.totalRows - 1).clamp(0, 1 << 30);
    final maxCol = (widget.columns.length - 1).clamp(0, 1024);

    // Tab / Shift+Tab / F6 мгновенно выводят фокус наружу к следующей секции формы
    if (key == LogicalKeyboardKey.tab || key == LogicalKeyboardKey.f6) {
      return KeyEventResult.ignored;
    }
    if (key == LogicalKeyboardKey.arrowDown) {
      setState(() => _activeRow = (_activeRow + 1).clamp(0, maxRow));
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowUp) {
      setState(() => _activeRow = (_activeRow - 1).clamp(0, maxRow));
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowRight) {
      setState(() => _activeCol = (_activeCol + 1).clamp(0, maxCol));
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowLeft) {
      setState(() => _activeCol = (_activeCol - 1).clamp(0, maxCol));
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.f2 || key == LogicalKeyboardKey.enter) {
      final row = widget.source.rowAt(_activeRow);
      if (row != null) {
        if (row.drilldownToken != null && key == LogicalKeyboardKey.enter) {
          widget.onDrilldown?.call(row.drilldownToken!);
        } else {
          widget.onBeginEdit?.call(row.rowUlid, widget.columns[_activeCol].key);
        }
      }
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final hasFooter = widget.showTotals && widget.source.pinnedFooterRows.isNotEmpty;
    final totalTableRows = 1 + widget.source.totalRows + (hasFooter ? 1 : 0);

    // Строго ОДИН RepaintBoundary на весь viewport таблицы (запрещено вешать на строки/ячейки!)
    return RepaintBoundary(
      child: Focus(
        focusNode: _gridFocusNode,
        onKeyEvent: _handleGridKeyEvent,
        child: TableView.builder(
          verticalDetails: ScrollableDetails.vertical(controller: _verticalController),
          horizontalDetails: ScrollableDetails.horizontal(controller: _horizontalController),
          pinnedRowCount: 1,
          trailingPinnedRowCount: hasFooter ? 1 : 0,
          pinnedColumnCount: widget.pinnedColumnCount,
          rowCount: totalTableRows,
          columnCount: widget.columns.length,
          columnBuilder: (int col) => TableSpan(
            extent: FixedTableSpanExtent(widget.columns[col].widthPx),
          ),
          rowBuilder: (int row) {
            final isHeader = row == 0;
            final isFooter = hasFooter && row == totalTableRows - 1;
            final isSelected = !isHeader && !isFooter && (row - 1) == _activeRow;
            return TableSpan(
              extent: FixedTableSpanExtent(isHeader ? 32.0 : widget.density.rowHeight),
              // Плоская заливка TableSpanDecoration через .withValues(alpha:) — 0 saveLayer / InkWell / BoxShadow!
              backgroundDecoration: TableSpanDecoration(
                color: isHeader
                    ? const Color(0xFFF3F4F6)
                    : isFooter
                        ? const Color(0xFFEFF6FF)
                        : isSelected
                            ? const Color(0xFF265ADF).withValues(alpha: 0.12)
                            : null,
              ),
            );
          },
          cellBuilder: (BuildContext ctx, TableVicinity vicinity) {
            if (vicinity.row == 0) {
              return TableViewCell(child: _buildHeaderCell(widget.columns[vicinity.column]));
            }
            if (hasFooter && vicinity.row == totalTableRows - 1) {
              final footer = widget.source.pinnedFooterRows.first;
              final colKey = widget.columns[vicinity.column].key;
              final money = footer.columns[colKey];
              return TableViewCell(
                child: _buildFlatTextCell(
                  money?.formatDisplay() ?? (footer.sealedColumns.contains(colKey) ? '__SEALED__' : ''),
                  isMoney: money != null,
                  bold: true,
                ),
              );
            }
            final dataRow = widget.source.rowAt(vicinity.row - 1);
            if (dataRow == null) {
              return const TableViewCell(child: SizedBox.shrink());
            }
            final cell = dataRow.cells[vicinity.column];
            return TableViewCell(
              child: _buildFlatTextCell(
                cell.formattedText,
                isMoney: cell.money != null,
                bold: dataRow.isGroupHeader,
              ),
            );
          },
        ),
      ),
    );
  }

  Widget _buildHeaderCell(AxColumnSpec col) => Align(
        alignment: col.isNumeric ? Alignment.centerRight : Alignment.centerLeft,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: Text(col.title, maxLines: 1, overflow: TextOverflow.ellipsis),
        ),
      );

  Widget _buildFlatTextCell(String text, {required bool isMoney, required bool bold}) => Align(
        alignment: isMoney ? Alignment.centerRight : Alignment.centerLeft,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: Text(
            text,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            // Обязательные моноширинные цифры для всех денежных колонок (0 прыжков разрядов при скролле)
            style: TextStyle(
              fontWeight: bold ? FontWeight.w600 : FontWeight.w400,
              fontFeatures: isMoney ? const <FontFeature>[FontFeature.tabularFigures()] : null,
            ),
          ),
        ),
      );
}
```

---

### 2.4. Коалесцирование ввода (`16 ms` FRB / `48–60 ms` WS / `0 ms` Commit) и Epoch-Fenced Echo Suppression (`af_form_renderer.dart`)

```dart
// apps/aifina-client/lib/src/ui_schema/af_form_renderer.dart (ключевой контроллер фокуса и эха)
import 'dart:async';
import 'package:flutter/widgets.dart';

final class FocusAnchor {
  final String rowUlid;      // Строго иммутабельный PrefixedUlid (НИКОГДА индекс строки!)
  final String fieldPointer; // RFC 6901: "/lines/doc_01J.../amount"
  const FocusAnchor({required this.rowUlid, required this.fieldPointer});
}

final class FormEditCoalescer {
  final Duration debounceDuration; // 16 ms для FrbNativeTransport, 50 ms для HttpWsTransport
  int _localOpSeq = 0;
  Timer? _timer;
  FocusAnchor? _activeAnchor;

  FormEditCoalescer({required bool isLocalFrb})
      : debounceDuration = Duration(milliseconds: isLocalFrb ? 16 : 50);

  int get localOpSeq => _localOpSeq;
  FocusAnchor? get activeAnchor => _activeAnchor;

  void setFocusAnchor(FocusAnchor? anchor) => _activeAnchor = anchor;

  /// Планирует отправку правки (0 ms немедленно на Enter/Tab/Blur/Ctrl+Enter/Paste).
  void enqueueEdit({
    required bool immediate,
    required Future<void> Function(int clientOpId) send,
  }) {
    final opId = ++_localOpSeq;
    _timer?.cancel();
    if (immediate) {
      unawaited(send(opId));
    } else {
      _timer = Timer(debounceDuration, () => unawaited(send(opId)));
    }
  }

  /// Epoch-Fenced Echo Suppression:
  /// Пока ackClientOpId < localOpSeq — НЕ перезаписываем текст поля в фокусе,
  /// но немедленно применяем пересчитанные соседние ячейки (НДС, итог) и подвал!
  void applyPatchToController({
    required TextEditingController controller,
    required String fieldPointer,
    required String serverText,
    required int ackClientOpId,
  }) {
    final isFocusedField = _activeAnchor?.fieldPointer == fieldPointer;
    if (isFocusedField && ackClientOpId < _localOpSeq) {
      return; // Подавление устаревшего эха
    }
    if (controller.value.text == serverText) return;

    final prevSelection = controller.selection;
    final clampedBase = prevSelection.baseOffset.clamp(0, serverText.length);
    final clampedExtent = prevSelection.extentOffset.clamp(0, serverText.length);
    // СТРОГО атомарный controller.value = TextEditingValue(...) — прямой сеттер .text ЗАПРЕЩЁН!
    controller.value = TextEditingValue(
      text: serverText,
      selection: TextSelection(baseOffset: clampedBase, extentOffset: clampedExtent),
    );
  }

  void dispose() => _timer?.cancel();
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Бюджеты памяти, рендеринга и предпрогрева

| Параметр / Ограничение | Жёсткий порог | Механизм контроля |
|---|---|---|
| **Dart Heap грида (`AxWindowedGridSource`)** | **`<= 240` строк (`3 × 80`) ≈ `1.3–1.9 MiB`** | `LinkedHashMap` LRU-кэш с `kMaxResidentWindows = 3`; при прокрутке 150k строк лишние окна вытесняются |
| **Запрет `OFFSET` в SQL / API** | **`0` запросов с `OFFSET`** | Композитный курсор `KeysetCursorDto(sort_key, row_ulid)` + `pinned_watermark` |
| **Внеэкранные `saveLayer` проходы** | **`0` вызовов `saveLayer()` над гридом** | Запрет `BackdropFilter`, `ShaderMask`, `Opacity`, `ColorFiltered`, `Clip.antiAliasWithSaveLayer`, сложных градиентов (5 offscreen passes в RenderDoc Impeller) и `BoxShadow`/`InkWell` в ячейках |
| **Гранулярность `RepaintBoundary`** | **Строго 1 на независимую область** | Разрешено: viewport `AxDataGrid`, закреплённый подвал итогов, график кокпита, `CommandPalette`, активный редактор с мигающим курсором. **Запрещено:** per-row / per-cell |
| **Предпрогрев шрифтов и шейдеров** | **Вшитые кириллические шрифты + ленивый старт** | В `main()` до `runApp()` только `WidgetsFlutterBinding` + минимальный shell; Impeller прекомпилирует шейдеры при сборке + SDF-рендеринг шрифтов; `TextStyle` кэшируются в `AifinaTokens`; `pdfrx`/PKCS#11/сканер — lazy on-demand |
| **Коалесцирование `FormEditCoalescer` и `StreamSink`** | **`16 ms` FRB / `48–60 ms` WS / `0 ms` commit** | `StreamSink` сливает `LedgerInvalidated` и вытесняет `SyncStateChanged` в окне `16 ms`; `PasteTsvRange` (напр. `200 × 6` из Excel) уходит одной атомарной командой |
| **Каскад T1 Async (`FormSession`)** | **Отмена по `AbortHandle` + `cascade_gen`** | Новая правка отменяет старый `AbortHandle`; патч с `cascade_gen < current_gen` отбрасывается |

### 3.2. Таблица кодов ошибок RFC 9457 (`urn:aifina:problem:*` + `hint`)

| HTTP | `type` | `code` | Причина и `hint` |
|---:|---|---|---|
| `422` | `urn:aifina:problem:studio:unallowed_parent` | `aifina.studio.unallowed_parent` | Нарушена 31-рёберная матрица `CatalogGuard` (`UiSchemaV2`) |
| `422` | `urn:aifina:problem:studio:unallowed_child` | `aifina.studio.unallowed_child` | Запрещённый дочерний компонент в листе (`AfField`/`AfDataGrid`/и т.д.) |
| `422` | `urn:aifina:problem:studio:cyclic_formula_dep` | `aifina.studio.cyclic_formula_dep` | Обнаружен цикл в Kahn DAG формул `FormSession` |
| `422` | `urn:aifina:problem:grid:selection_overflow` | `aifina.grid.selection_overflow` | Переполнение `i64` при агрегации диапазона; сузьте выделение |
| `410` | `urn:aifina:problem:grid:session_disposed` | `aifina.grid.session_disposed` | Обращение к вытесненному/закрытому `RustOpaque<GridSession>`; переоткройте по `memento_json` |
| `409` | `urn:aifina:problem:form:stale_cascade_gen` | `aifina.form.stale_cascade_gen` | Устаревший T1 Async патч отброшен; клиент остаётся на `current_gen` |

---

## 4. Матрица верификации и тестов

### 4.1. Обязательные тесты (`P7.3 §4` + профилирование 120 FPS)

| Файл теста | Тест-функция / сценарий | Входные данные и проверяемые инварианты |
|---|---|---|
| `crates/aifina-client-bridge/tests/grid_session_100k_window_test.rs` | `proptest_150k_account51_keyset_windows_and_i128_selection` | `150 000` строк Карточки счёта `51`, `200` случайных прыжков вверх/вниз/в начало/конец: `0` запросов с `OFFSET`, `0` дублей/пропусков на стыках, `rows.len() <= 80`, `MoneyDto` без `f64`, `pinned_footer_rows` == эталон по всем `150k` строкам, `aggregate_selection` на `i128` + `RoundingMode::HalfUp` |
| `apps/aifina-client/test/windowed_grid_100k_lru_cap_test.dart` | `lru_caps_at_3_windows_240_rows_on_150k_scroll` | Прокрутка `150 000` строк: `source.residentWindowCount <= 3`, `source.residentRowCount <= 240`, смена `AxDensity.compact (28px) <-> comfortable (44px)` без потери активной ячейки; отсутствие `trina_grid`/`pdf`/`rxdart`/`shadcn_ui`/`sqlite3`/`drift`/`postgres` |
| `apps/aifina-client/test/analytical_pivot_multiheader_test.dart` | `multiheader_bu_nu_pr_vr_red_saldo_and_drilldown` | 3-этажная шапка `БУ/НУ/ПР/ВР`, `SYS_ACTIVE_RED_SALDO`, `toggleTreeNode` в Rust, эмиссия `DrilldownToken` по `Enter` |
| `apps/aifina-client/test/sticky_totals_no_client_sum_test.dart` | `totals_strictly_from_server_and_sealed_scp` | `pinnedFooterRows` строго из `GridWindowDto`, отображение `__SEALED__`, запрет `null` итогов при `showTotals: true`, `0` клиентской арифметики |
| `apps/aifina-client/test/af_form_renderer_catalog_guard_test.dart` | `catalog_guard_and_epoch_fenced_echo_suppression` | Рендер `UiSchemaV2`, отказ `UNALLOWED_PARENT`/`UNALLOWED_CHILD`, быстрый ввод 5 символов до прихода `ack_client_op_id` → курсор не прыгает, соседний НДС пересчитан, `PasteTsvRange` `200×6` одной командой |
| Integration `T05` (`--profile`) | `scroll_100k_x_40_cols_120fps_zero_savelayer` | `IntegrationTestWidgetsFlutterBinding.watchPerformance` + `SchedulerBinding.instance.addTimingsCallback`, флинг `20 000 px`: `p99 totalSpan <= 8.33 ms` (120 Гц) / `< 16.0 ms` (60 Гц), `missed_frame_rasterizer_budget_count < 1%`, `0` вызовов `saveLayer` |

### 4.2. Исполняемые команды проверки (`P7.3 §5`)

```bash
#!/usr/bin/env bash
set -euo pipefail
cd "${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$PWD/crates/aifina-rs/Cargo.toml"

# 1. Запрет trina_grid, ag-grid, double в денежных виджетах, controller.text =, #[frb(opaque)], saveLayer/Opacity в гриде
! grep -rnE '(trina_grid|trina_grid_lean|package:sqlite3|package:drift|package:postgres|dart:js\b|dart:html\b|skwasm)' apps/aifina-client/pubspec.yaml apps/aifina-client/lib
! grep -rnE 'controller\.text[[:space:]]*=[^=]' apps/aifina-client/lib/src/ui_schema/
! grep -rnE '(BackdropFilter|ShaderMask|saveLayer|withOpacity\()' apps/aifina-client/lib/src/grid/
! grep -rnE '#\[frb\(opaque\)\]' crates/aifina-rs/crates/aifina-client-bridge/src/

# 2. Rust форматирование, clippy и тесты
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-studio -p aifina-client-bridge -p aifina-api --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-studio -p aifina-client-bridge

# 3. Thin Flutter Native + Thin React 19 Web
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm test)
```
