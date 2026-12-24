import 'dart:collection';

typedef Json = Map<String, Object?>;
typedef GridCall = Future<Json> Function(Json request);

/// Reason why a tracked or edited row is absent from the current window.
enum GridRowAbsenceReason {
  none,
  hiddenByFilter,
  deleted,
  snapshotExpired,
  unauthorized,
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
  String? _pin;
  String? _previousPin;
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

  void reset(Json value, {bool preserveEditor = false}) {
    epoch++;
    _cancelGen++;
    _previousPin = _pin;
    _pin = null;
    filters = Map<String, Object?>.of(value);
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
      final window = await Future<Json>.sync(
        () => fetch({
          'cursor': _anchors[index],
          'filters': filters,
          'pinnedWatermark': _pin,
          'limit': 80,
          'queryEpoch': revision,
        }),
      );
      if (_isStale(revision, gen)) return null;
      if (window['queryEpoch'] != revision || (_pin != null && window['pinnedWatermark'] != _pin)) {
        throw const FormatException('Window snapshot changed');
      }
      if ((window['rows'] as List<Object?>).length > 80) throw const FormatException('Oversized window');
      // A late seek must not evict the displayed window from the LRU.
      if (_requested != index) return window;
      _pin = window['pinnedWatermark'] as String?;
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
      final window = await Future<Json>.sync(
        () => fetch({
          'cursor': _anchors[index],
          'filters': filters,
          'pinnedWatermark': pinSnapshot,
          'limit': 80,
          'queryEpoch': revision,
        }),
      );
      if (_isStale(revision, gen)) return null;
      if (window['queryEpoch'] != revision) return null;
      final nextPin = window['pinnedWatermark'] as String?;
      if (pinSnapshot != null && nextPin != pinSnapshot) return null;
      if (_pin != null && nextPin != _pin) return null;
      if ((window['rows'] as List<Object?>).length > 80) return null;
      // Do not pin the epoch or advance anchors from a speculative prefetch if no active page exists yet.
      if (_pin == null) return null;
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
  /// Checks cached windows first, then walks reachable cursors up to [maxWindows].
  Future<GridLocateResult> locateRowByKey(
    String targetRowId, {
    String? column,
    int maxWindows = 16,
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

    GridLocateResult foundIn(int winIdx, Json window, int rowIdx, Json row) {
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
        return foundIn(winIdx, window, rowIdx, row);
      }
    }

    // 2. Walk reachable cursor windows up to maxWindows.
    var walked = 0;
    for (var winIdx = 0; walked < maxWindows; winIdx++) {
      if (_isStale(startEpoch, startGen)) {
        return const GridLocateResult(
          found: false,
          reason: GridRowAbsenceReason.snapshotExpired,
          snapshotChanged: true,
          message: 'Поиск отменён: активная выборка обновилась.',
        );
      }
      if (winIdx != 0 && !_anchors.containsKey(winIdx)) break;
      if (scanned.contains(winIdx)) continue;
      walked++;
      final Json? window;
      try {
        window = await page(winIdx);
      } on FormatException catch (e) {
        if (e.message.contains('snapshot changed')) {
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
            message: msg,
          );
        }
        rethrow;
      }
      if (window == null || _isStale(startEpoch, startGen)) {
        return const GridLocateResult(
          found: false,
          reason: GridRowAbsenceReason.snapshotExpired,
          snapshotChanged: true,
          message: 'Поиск отменён: активная выборка обновилась.',
        );
      }
      scanned.add(winIdx);
      final rowIdx = searchRows(window);
      if (rowIdx != null) {
        final row = (window['rows'] as List<Object?>)[rowIdx] as Json;
        return foundIn(winIdx, window, rowIdx, row);
      }
      if (window['cursor'] == null) break;
    }

    // 3. Not found: explain absence without binding to any neighbor row.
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
      message: msg,
    );
  }
}
