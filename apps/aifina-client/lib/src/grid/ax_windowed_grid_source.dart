import 'dart:collection';
import 'dart:convert';

import 'package:aifina_contracts/aifina_contracts.dart' show ProblemDetails;

typedef Json = Map<String, Object?>;
typedef GridCall = Future<Json> Function(Json request);

const String _sortKeyV1Null = 'v1:n';
const String _sortKeyV1PresentPrefix = 'v1:p:';

/// Explicit ordering rule for a grid snapshot matching `axioma-studio`'s `GridSortSpec`.
final class GridSortSpec {
  const GridSortSpec({
    this.field,
    this.descending = false,
    this.nullsFirst = false,
  });

  final String? field;
  final bool descending;
  final bool nullsFirst;

  Json toJson() => {
    if (field != null) 'field': field,
    'direction': descending ? 'desc' : 'asc',
    'nulls': nullsFirst ? 'first' : 'last',
  };

  @override
  bool operator ==(Object other) =>
      other is GridSortSpec &&
      other.field == field &&
      other.descending == descending &&
      other.nullsFirst == nullsFirst;

  @override
  int get hashCode => Object.hash(field, descending, nullsFirst);
}

int _compareSortKeys(Json left, Json right, GridSortSpec? sort) {
  final lKey = left['sortKey'] as String?;
  final rKey = right['sortKey'] as String?;
  final lUlid = left['ulid'] as String?;
  final rUlid = right['ulid'] as String?;
  if (lKey == null || rKey == null || lUlid == null || rUlid == null) {
    throw const FormatException('Invalid grid cursor key');
  }
  int valueOrder;
  if (sort == null) {
    valueOrder = lKey.compareTo(rKey);
  } else {
    final lNull = lKey == _sortKeyV1Null;
    final rNull = rKey == _sortKeyV1Null;
    if (lNull && rNull) {
      valueOrder = 0;
    } else if (lNull) {
      valueOrder = sort.nullsFirst ? -1 : 1;
    } else if (rNull) {
      valueOrder = sort.nullsFirst ? 1 : -1;
    } else {
      final lVal = lKey.startsWith(_sortKeyV1PresentPrefix)
          ? lKey.substring(_sortKeyV1PresentPrefix.length)
          : lKey;
      final rVal = rKey.startsWith(_sortKeyV1PresentPrefix)
          ? rKey.substring(_sortKeyV1PresentPrefix.length)
          : rKey;
      valueOrder = sort.descending ? rVal.compareTo(lVal) : lVal.compareTo(rVal);
    }
  }
  return valueOrder != 0 ? valueOrder : lUlid.compareTo(rUlid);
}

bool _sameCursor(Object? a, Object? b) {
  if (a is! Json || b is! Json) return false;
  return a['sortKey'] == b['sortKey'] && a['ulid'] == b['ulid'];
}

/// Reason why a tracked or edited row is absent from the current window.
enum GridRowAbsenceReason {
  none,
  hiddenByFilter,
  deleted,
  snapshotExpired,
  searchIncomplete,
  unauthorized,
}

const Set<String> _wireGridFilterKeys = <String>{
  'bookCode',
  'currency',
  'period',
  'accountId',
};

/// Build a wire-safe `GridFilters` object matching Rust `axioma-studio`'s `deny_unknown_fields` contract.
Json wireGridFilters(Json raw) {
  final out = <String, Object?>{};
  for (final key in _wireGridFilterKeys) {
    if (!raw.containsKey(key)) continue;
    final value = raw[key];
    if (key == 'period' && value is Map) {
      out[key] = <String, Object?>{
        if (value.containsKey('start')) 'start': value['start'],
        if (value.containsKey('end')) 'end': value['end'],
      };
    } else {
      out[key] = value;
    }
  }
  return out;
}

/// Detect server snapshot-expiry / mismatch errors across both live HTTP 422 ProblemDetails
/// (`aifina.studio.invalid_session`, `axioma.analytics.invalid_grid_window`) and local FormatException.
bool isGridSnapshotExpiredError(Object error) {
  if (error is FormatException) {
    final msg = error.message.toLowerCase();
    return msg.contains('snapshot changed') ||
        msg.contains('snapshot mismatch') ||
        msg.contains('watermark mismatch') ||
        msg.contains('stale epoch') ||
        msg.contains('superseded grid read');
  }
  final text = error.toString().toLowerCase();
  if (text.contains('snapshot changed') ||
      text.contains('snapshot mismatch') ||
      text.contains('footer watermark mismatch') ||
      text.contains('superseded grid read')) {
    return true;
  }
  if (error is ProblemDetails) {
    final code = error.code.toLowerCase();
    final detail = error.detail.toLowerCase();
    return error.status == 422 &&
        (code == 'aifina.studio.invalid_session' ||
            code == 'axioma.analytics.invalid_grid_window') &&
        (detail.contains('snapshot changed') ||
            detail.contains('snapshot mismatch') ||
            detail.contains('watermark mismatch') ||
            detail.contains('stale epoch') ||
            detail.contains('superseded grid read') ||
            detail.contains('changed filters'));
  }
  if (error is Json) {
    final nested = error['problem'] is Json ? error['problem']! as Json : error;
    final status = error['status'] is int
        ? error['status']! as int
        : nested['status'] is int
        ? nested['status']! as int
        : 0;
    final code = ((error['code'] ?? nested['code']) as String? ?? '')
        .toLowerCase();
    final detail =
        ((nested['detail'] ?? error['detail'] ?? error['message']) as String? ??
                '')
            .toLowerCase();
    return status == 422 &&
        (code == 'aifina.studio.invalid_session' ||
            code == 'axioma.analytics.invalid_grid_window') &&
        (detail.contains('snapshot changed') ||
            detail.contains('snapshot mismatch') ||
            detail.contains('watermark mismatch') ||
            detail.contains('stale epoch') ||
            detail.contains('superseded grid read') ||
            detail.contains('changed filters'));
  }
  return false;
}

/// Editor draft anchored to a stable row identifier and base version rather than a table index.
final class GridSavedEditor {
  const GridSavedEditor({
    required this.rowId,
    required this.column,
    required this.draft,
    this.baseRevision,
    this.baseValue,
    this.dirty = false,
    this.reason = GridRowAbsenceReason.none,
    this.serverRevision,
    this.serverValue,
    this.needsRecalculation = false,
    this.message = '',
  });

  final String rowId;
  final String column;
  final String? baseRevision;
  final Object? baseValue;
  final String draft;
  final bool dirty;
  final GridRowAbsenceReason reason;
  final String? serverRevision;
  final Object? serverValue;
  final bool needsRecalculation;
  final String message;

  bool get hasVersionConflict =>
      serverRevision != null &&
      baseRevision != null &&
      serverRevision != baseRevision;

  bool get isDeleted => reason == GridRowAbsenceReason.deleted;
  bool get isHidden => reason == GridRowAbsenceReason.hiddenByFilter;
  bool get isSnapshotExpired => reason == GridRowAbsenceReason.snapshotExpired;
  bool get isSearchIncomplete => reason == GridRowAbsenceReason.searchIncomplete;

  GridSavedEditor copyWith({
    String? baseRevision,
    Object? baseValue,
    bool clearBaseValue = false,
    String? draft,
    bool? dirty,
    GridRowAbsenceReason? reason,
    String? serverRevision,
    bool clearServerRevision = false,
    Object? serverValue,
    bool clearServerValue = false,
    bool? needsRecalculation,
    String? message,
  }) => GridSavedEditor(
    rowId: rowId,
    column: column,
    baseRevision: baseRevision ?? this.baseRevision,
    baseValue: clearBaseValue ? null : (baseValue ?? this.baseValue),
    draft: draft ?? this.draft,
    dirty: dirty ?? this.dirty,
    reason: reason ?? this.reason,
    serverRevision: clearServerRevision
        ? null
        : (serverRevision ?? this.serverRevision),
    serverValue: clearServerValue ? null : (serverValue ?? this.serverValue),
    needsRecalculation: needsRecalculation ?? this.needsRecalculation,
    message: message ?? this.message,
  );
}

/// Outcome of locating a row by its stable identifier across the active snapshot.
final class GridLocateResult {
  const GridLocateResult({
    required this.found,
    this.windowIndex,
    this.rowIndex,
    this.row,
    this.rowRevision,
    this.reason = GridRowAbsenceReason.none,
    this.snapshotChanged = false,
    this.versionChanged = false,
    this.exhausted = true,
    this.nextWindowIndex,
    this.windowsScanned = 0,
    this.message = '',
  });

  final bool found;
  final int? windowIndex;
  final int? rowIndex;
  final Json? row;
  final String? rowRevision;
  final GridRowAbsenceReason reason;
  final bool snapshotChanged;
  final bool versionChanged;
  final bool exhausted;
  final int? nextWindowIndex;
  final int windowsScanned;
  final String message;
}

/// Cursor history contains keys only. At most three decoded windows stay resident.
/// Editor drafts, selection identity, and absence reasons live independently of the LRU cache.
class AxWindowedGridSource {
  AxWindowedGridSource(this.fetch);
  final GridCall fetch;
  final _pages = LinkedHashMap<int, Json>();
  final _anchors = <int, Object?>{};
  final _pending = <int, Future<Json?>>{};
  final _pendingPrefetch = <int, Future<Json?>>{};
  Json filters = {};
  GridSortSpec? sortSpec;
  String? _pin;
  String? _previousPin;
  String? _footerJson;
  int epoch = 0;
  int _cancelGen = 0;
  int _requested = 0;
  String? selectedRowId;
  String? selectedColKey;
  GridSavedEditor? savedEditor;

  int get residentWindows => _pages.length;

  int get residentRows => _pages.values.fold<int>(
    0,
    (count, page) => count + (page['rows'] as List<Object?>).length,
  );

  int get lastWindow => _anchors.length;
  String? get pinnedWatermark => _pin;
  String? get previousWatermark => _previousPin;

  static String? rowIdOf(Object? entry) =>
      entry is Json ? ((entry['key'] as Json?)?['ulid'] ?? entry['rowId']) as String? : null;

  static String? rowRevisionOf(Object? entry, String? windowWatermark) {
    if (entry is Json) {
      final raw = entry['revision'] ?? entry['rowVersion'];
      if (raw is String && raw.isNotEmpty) return raw;
      if (raw is int) return raw.toString();
    }
    return (windowWatermark != null && windowWatermark.isNotEmpty)
        ? windowWatermark
        : null;
  }

  void saveEditor(GridSavedEditor editor) {
    savedEditor = editor;
    selectedRowId = editor.rowId;
    selectedColKey = editor.column;
  }

  void clearEditor() {
    savedEditor = null;
  }

  /// Clear context-scoped editor and selection state on org/account/currency switch.
  void clearContext() {
    cancelPending();
    savedEditor = null;
    selectedRowId = null;
    selectedColKey = null;
    _previousPin = null;
  }

  /// Cancel all in-flight page and prefetch requests without altering the active window.
  void cancelPending() {
    _cancelGen++;
    _pending.clear();
    _pendingPrefetch.clear();
  }

  void reset(Json value, {bool preserveEditor = false, GridSortSpec? sort}) {
    epoch++;
    _cancelGen++;
    _previousPin = _pin;
    _pin = null;
    _footerJson = null;
    filters = Map<String, Object?>.of(value);
    sortSpec = sort;
    _pages.clear();
    _pending.clear();
    _pendingPrefetch.clear();
    _anchors.clear();
    _requested = 0;
    if (!preserveEditor) {
      savedEditor = null;
      selectedRowId = null;
      selectedColKey = null;
    }
  }

  String? _validateWindowConsistency(
    Json window, {
    required int revision,
    required Json? requestCursor,
    required String? expectedPin,
    required GridSortSpec? sort,
  }) {
    if (window['queryEpoch'] != revision) return 'Window snapshot changed';
    final nextPin = window['pinnedWatermark'] as String?;
    if (expectedPin != null && nextPin != expectedPin) {
      return 'Window snapshot changed';
    }
    final footerEpoch = window['footerEpoch'] ?? window['summaryEpoch'];
    if (footerEpoch != null && footerEpoch != revision) {
      return 'Window totals version mismatch';
    }
    final footerPin = window['footerWatermark'] ?? window['summaryWatermark'];
    if (footerPin != null && nextPin != null && footerPin.toString() != nextPin) {
      return 'Window totals version mismatch';
    }
    final rows = window['rows'] as List<Object?>;
    if (rows.length > 80) return 'Oversized window';
    Json? prevKey;
    for (final entry in rows) {
      if (entry is! Json) return 'Invalid grid row key';
      final hasKey = entry.containsKey('key');
      if (!hasKey && sort == null) continue;
      if (entry['key'] is! Json) return 'Invalid grid row key';
      final currentKey = entry['key'] as Json;
      try {
        if (prevKey == null &&
            requestCursor != null &&
            (sort != null || requestCursor.containsKey('ulid')) &&
            _compareSortKeys(requestCursor, currentKey, sort) >= 0) {
          return 'Window overlaps continuation cursor';
        }
        if (prevKey != null && _compareSortKeys(prevKey, currentKey, sort) >= 0) {
          return 'Invalid keyset order';
        }
      } on FormatException {
        return 'Invalid grid cursor key';
      }
      prevKey = currentKey;
    }
    final cursor = window['cursor'];
    if (cursor != null &&
        (sort != null || (prevKey != null && cursor is Json && cursor.containsKey('ulid'))) &&
        (prevKey == null || !_sameCursor(cursor, prevKey))) {
      return 'Cursor does not match last row';
    }
    if (window.containsKey('pinnedFooterRows') && window['pinnedFooterRows'] != null) {
      final encoded = jsonEncode(window['pinnedFooterRows']);
      if (_footerJson != null && encoded != _footerJson) {
        return 'Window totals changed within pinned snapshot';
      }
    }
    return null;
  }

  bool _isStale(int revision, int gen) => revision != epoch || gen != _cancelGen;

  void _evictOverflow() {
    while (_pages.length > 3) {
      final victim = _pages.keys.firstWhere(
        (k) => k != _requested,
        orElse: () => _pages.keys.first,
      );
      _pages.remove(victim);
    }
  }

  Future<Json?> page(int index) {
    _requested = index;
    final hit = _pages.remove(index);
    if (hit != null) {
      _pages[index] = hit;
      return Future.value(hit);
    }
    if (index != 0 && !_anchors.containsKey(index)) throw StateError('Unknown cursor');
    final revision = epoch;
    final gen = _cancelGen;
    return _pending.putIfAbsent(index, () => _load(index, revision, gen));
  }

  /// Speculatively load an adjacent window without moving the active position.
  /// Stale, mismatched, oversized, or failing prefetches are discarded silently.
  Future<Json?> prefetch(int index) {
    if (index != 0 && !_anchors.containsKey(index)) return Future.value(null);
    if (_pages.containsKey(index)) return Future.value(_pages[index]);
    if (_pending.containsKey(index)) return Future.value(null);
    final revision = epoch;
    final gen = _cancelGen;
    return _pendingPrefetch.putIfAbsent(
      index,
      () => _loadPrefetch(index, revision, gen),
    );
  }

  Future<Json?> _load(int index, int revision, int gen) async {
    try {
      final requestCursor = _anchors[index] as Json?;
      final sort = sortSpec;
      final window = await Future<Json>.sync(
        () => fetch({
          'cursor': requestCursor,
          'filters': wireGridFilters(filters),
          'pinnedWatermark': _pin,
          'limit': 80,
          'queryEpoch': revision,
          if (sort != null) 'sort': sort.toJson(),
        }),
      );
      if (_isStale(revision, gen)) return null;
      final error = _validateWindowConsistency(
        window,
        revision: revision,
        requestCursor: requestCursor,
        expectedPin: _pin,
        sort: sort,
      );
      if (error != null) throw FormatException(error);
      // A late seek must not evict the displayed window from the LRU.
      if (_requested != index) return window;
      _pin = window['pinnedWatermark'] as String?;
      if (window.containsKey('pinnedFooterRows') && window['pinnedFooterRows'] != null) {
        _footerJson ??= jsonEncode(window['pinnedFooterRows']);
      }
      _pages[index] = window;
      _evictOverflow();
      if (window['cursor'] != null) _anchors[index + 1] = window['cursor'];
      return window;
    } catch (_) {
      if (_isStale(revision, gen)) return null;
      rethrow;
    } finally {
      if (!_isStale(revision, gen)) _pending.removeWhere((key, _) => key == index);
    }
  }

  Future<Json?> _loadPrefetch(int index, int revision, int gen) async {
    try {
      final pinSnapshot = _pin;
      final requestCursor = _anchors[index] as Json?;
      final sort = sortSpec;
      final window = await Future<Json>.sync(
        () => fetch({
          'cursor': requestCursor,
          'filters': wireGridFilters(filters),
          'pinnedWatermark': pinSnapshot,
          'limit': 80,
          'queryEpoch': revision,
          if (sort != null) 'sort': sort.toJson(),
        }),
      );
      if (_isStale(revision, gen)) return null;
      // Do not pin the epoch or advance anchors from a speculative prefetch if no active page exists yet.
      if (_pin == null) return null;
      final error = _validateWindowConsistency(
        window,
        revision: revision,
        requestCursor: requestCursor,
        expectedPin: pinSnapshot ?? _pin,
        sort: sort,
      );
      if (error != null) return null;
      if (window.containsKey('pinnedFooterRows') && window['pinnedFooterRows'] != null) {
        final encoded = jsonEncode(window['pinnedFooterRows']);
        if (_footerJson != null && encoded != _footerJson) return null;
      }
      _pages[index] = window;
      _evictOverflow();
      if (window['cursor'] != null) _anchors[index + 1] = window['cursor'];
      return window;
    } catch (_) {
      return null;
    } finally {
      if (!_isStale(revision, gen)) _pendingPrefetch.removeWhere((key, _) => key == index);
    }
  }

  /// Find a row by its stable identifier without ever falling back to a neighbor index.
  /// Checks cached windows first, then walks reachable cursors up to [maxWindows]
  /// starting at [startWindowIndex]. Distinguishes completed traversal (`exhausted: true`)
  /// from budget exhaustion (`GridRowAbsenceReason.searchIncomplete`).
  Future<GridLocateResult> locateRowByKey(
    String targetRowId, {
    String? column,
    int maxWindows = 16,
    int startWindowIndex = 0,
    String? expectedRevision,
    bool filtered = false,
    bool snapshotChanged = false,
  }) async {
    final startEpoch = epoch;
    final startGen = _cancelGen;
    final scanned = <int>{};
    final activeEditor = savedEditor?.rowId == targetRowId ? savedEditor : null;
    final baseRev = expectedRevision ?? activeEditor?.baseRevision;
    final colKey = column ?? activeEditor?.column;

    GridLocateResult foundIn(int winIdx, Json window, int rowIdx, Json row, int walked) {
      final watermark = window['pinnedWatermark'] as String?;
      final actualRev = rowRevisionOf(row, watermark);
      final versionChanged =
          baseRev != null && actualRev != null && actualRev != baseRev;
      final serverCell = colKey == null
          ? null
          : (row['cells'] as Json?)?[colKey];
      final didSnapshotChange =
          snapshotChanged ||
          (_previousPin != null && watermark != null && _previousPin != watermark);
      final msg = versionChanged
          ? 'Версия строки $targetRowId изменилась ($baseRev → $actualRev). Проверьте сравнение и выберите значение.'
          : didSnapshotChange
          ? 'Строка $targetRowId найдена на новом снимке ($watermark). Требуется проверка перед сохранением.'
          : '';
      if (activeEditor != null) {
        saveEditor(
          activeEditor.copyWith(
            reason: GridRowAbsenceReason.none,
            serverRevision: actualRev,
            serverValue: serverCell,
            clearServerValue: serverCell == null,
            needsRecalculation: versionChanged || didSnapshotChange,
            message: msg,
          ),
        );
      } else {
        selectedRowId = targetRowId;
        if (colKey != null) selectedColKey = colKey;
      }
      return GridLocateResult(
        found: true,
        windowIndex: winIdx,
        rowIndex: rowIdx,
        row: row,
        rowRevision: actualRev,
        reason: GridRowAbsenceReason.none,
        snapshotChanged: didSnapshotChange,
        versionChanged: versionChanged,
        exhausted: true,
        windowsScanned: walked,
        message: msg,
      );
    }

    int? searchRows(Json window) {
      final rows = (window['rows'] as List<Object?>? ?? const []);
      for (final (idx, item) in rows.indexed) {
        if (rowIdOf(item) == targetRowId) return idx;
      }
      return null;
    }

    // 1. Check the active cached window first, then the remaining resident windows.
    final cachedOrder = <int>[
      if (_pages.containsKey(_requested)) _requested,
      for (final k in _pages.keys)
        if (k != _requested) k,
    ];
    for (final winIdx in cachedOrder) {
      scanned.add(winIdx);
      final window = _pages[winIdx]!;
      final rowIdx = searchRows(window);
      if (rowIdx != null) {
        final row = (window['rows'] as List<Object?>)[rowIdx] as Json;
        return foundIn(winIdx, window, rowIdx, row, 0);
      }
    }

    // 2. Walk reachable cursor windows up to maxWindows from startWindowIndex.
    var walked = 0;
    var reachedEnd = false;
    int? lastCursorWindow;
    var winIdx = startWindowIndex < 0 ? 0 : startWindowIndex;
    for (; walked < maxWindows; winIdx++) {
      if (_isStale(startEpoch, startGen)) {
        return GridLocateResult(
          found: false,
          reason: GridRowAbsenceReason.snapshotExpired,
          snapshotChanged: true,
          exhausted: false,
          windowsScanned: walked,
          message: 'Поиск отменён: активная выборка обновилась.',
        );
      }
      if (winIdx != 0 && !_anchors.containsKey(winIdx)) {
        if (lastCursorWindow == null && startWindowIndex == 0) {
          reachedEnd = true;
        }
        break;
      }
      if (scanned.contains(winIdx)) {
        final cached = _pages[winIdx];
        if (cached != null) {
          if (cached['cursor'] == null) {
            reachedEnd = true;
            lastCursorWindow = null;
            break;
          } else {
            lastCursorWindow = winIdx + 1;
          }
        }
        continue;
      }
      walked++;
      final Json? window;
      try {
        window = await page(winIdx);
      } catch (error) {
        if (isGridSnapshotExpiredError(error)) {
          final msg =
              'Снимок устарел во время поиска строки $targetRowId. Обновите снимок и повторите поиск.';
          if (activeEditor != null) {
            saveEditor(
              activeEditor.copyWith(
                reason: GridRowAbsenceReason.snapshotExpired,
                needsRecalculation: true,
                message: msg,
              ),
            );
          }
          return GridLocateResult(
            found: false,
            reason: GridRowAbsenceReason.snapshotExpired,
            snapshotChanged: true,
            exhausted: false,
            windowsScanned: walked,
            message: msg,
          );
        }
        rethrow;
      }
      if (window == null || _isStale(startEpoch, startGen)) {
        return GridLocateResult(
          found: false,
          reason: GridRowAbsenceReason.snapshotExpired,
          snapshotChanged: true,
          exhausted: false,
          windowsScanned: walked,
          message: 'Поиск отменён: активная выборка обновилась.',
        );
      }
      scanned.add(winIdx);
      final rowIdx = searchRows(window);
      if (rowIdx != null) {
        final row = (window['rows'] as List<Object?>)[rowIdx] as Json;
        return foundIn(winIdx, window, rowIdx, row, walked);
      }
      if (window['cursor'] == null) {
        reachedEnd = true;
        lastCursorWindow = null;
        break;
      }
      lastCursorWindow = winIdx + 1;
    }

    // 3. Budget exhausted while more cursor windows remain: NEVER report deleted/hidden prematurely.
    if (!reachedEnd && lastCursorWindow != null && _anchors.containsKey(lastCursorWindow)) {
      final msg =
          'Строка $targetRowId не найдена среди первых $walked окон. Есть продолжение — нажмите «Продолжить поиск» (запись в соседнюю строку запрещена).';
      if (activeEditor != null) {
        saveEditor(
          activeEditor.copyWith(
            reason: GridRowAbsenceReason.searchIncomplete,
            clearServerValue: true,
            clearServerRevision: true,
            needsRecalculation: true,
            message: msg,
          ),
        );
      }
      return GridLocateResult(
        found: false,
        reason: GridRowAbsenceReason.searchIncomplete,
        snapshotChanged: snapshotChanged,
        exhausted: false,
        nextWindowIndex: lastCursorWindow,
        windowsScanned: walked,
        message: msg,
      );
    }

    // 4. Exhausted traversal: explain absence without binding to any neighbor row.
    final reason = filtered
        ? GridRowAbsenceReason.hiddenByFilter
        : GridRowAbsenceReason.deleted;
    final msg = filtered
        ? 'Строка $targetRowId скрыта активным фильтром. Ввод сохранён — снимите фильтр для возврата.'
        : 'Строка $targetRowId не найдена (возможно, удалена на другом устройстве). Ввод сохранён для сравнения; запись в соседнюю строку запрещена.';
    if (activeEditor != null) {
      saveEditor(
        activeEditor.copyWith(
          reason: reason,
          clearServerValue: true,
          clearServerRevision: true,
          needsRecalculation: true,
          message: msg,
        ),
      );
    }
    return GridLocateResult(
      found: false,
      reason: reason,
      snapshotChanged: snapshotChanged,
      exhausted: true,
      windowsScanned: walked,
      message: msg,
    );
  }
}
