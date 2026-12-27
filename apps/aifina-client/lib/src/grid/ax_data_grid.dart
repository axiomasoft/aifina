import 'dart:async';

import 'package:flutter/services.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:two_dimensional_scrollables/two_dimensional_scrollables.dart';
import 'package:aifina_contracts/aifina_contracts.dart';

import 'grid_conflict_panel.dart';
import 'grid_edit_session.dart';
import 'ax_windowed_grid_source.dart';

typedef PasteRowKeysResolver = Future<List<String>> Function(
  String? startRowId,
  int rowCount,
  String? pinnedWatermark,
);

class AxDataGrid extends StatefulWidget {
  const AxDataGrid({
    super.key,
    required this.fetch,
    required this.columns,
    this.initialFilters,
    this.edit,
    this.compact = false,
    this.session,
    this.maxPasteRows = 80,
    this.resolvePasteRowKeys,
  });
  final GridCall fetch;
  final GridCall? edit;
  final bool compact;
  final List<Json> columns;
  final Json? initialFilters;
  /// Optional external session so pending pastes, conflicts, and `unknown_outcome`
  /// survive widget teardown, resize, or navigation.
  final GridEditSession? session;
  /// Maximum atomic paste rows supported by the attached backend (`80` matches legacy `spreadsheet.rs`).
  final int maxPasteRows;
  /// Optional core resolver returning ordered row keys for pastes extending past the visible window.
  final PasteRowKeysResolver? resolvePasteRowKeys;
  @override
  State<AxDataGrid> createState() => _GridState();
}

typedef _Heading = ({String label, int depth});

class _GridState extends State<AxDataGrid> {
  late final source = AxWindowedGridSource(widget.fetch);
  static const _filterFieldKeys = <String>[
    'accountId',
    'bookCode',
    'currency',
    'start',
    'end',
  ];
  late final Map<String, TextEditingController> _filterControllers = {
    for (final k in _filterFieldKeys)
      k: TextEditingController(text: initial(k) ?? ''),
  };
  final filters = <String, String>{};
  final focus = FocusNode(debugLabel: "Grid");
  final vertical = ScrollController();
  final horizontal = ScrollController();
  final collapsed = <String>{};
  Future<Json?>? page;
  int index = 0;
  int row = 0;
  int col = 0;
  late bool compact = widget.compact;
  late GridEditSession edits = widget.session ?? GridEditSession();
  final FocusNode correctionFocus = FocusNode(debugLabel: 'GridCorrection');
  final FocusNode retryFocus = FocusNode(debugLabel: 'GridRetry');
  final FocusNode _editorFocus = FocusNode(debugLabel: 'GridCellEditor');
  final FocusNode _filterBarFocus = FocusNode(
    debugLabel: 'GridFilterBar',
    canRequestFocus: false,
    skipTraversal: true,
  );
  final FocusNode _pickerCloseFocus = FocusNode(debugLabel: 'GridPickerClose');
  final FocusNode _pickerFirstOptionFocus = FocusNode(debugLabel: 'GridPickerOption0');
  final Map<String, FocusNode> _conflictFocusNodes = {};
  String? editor;
  String? _editorRowId;
  String? _editorColKey;
  Object? _editorBaseValue;
  String? _editorBaseRevision;
  bool _editorDirty = false;
  bool _isResetting = false;
  int _editorToken = 0;
  int _editorCommittedToken = -1;
  int _savedEditorGen = 0;
  int _recalcSeq = 0;
  bool _recalcInFlight = false;
  String? _recalcClientOpId;
  String? _scopeOrgId;
  String? _selectedRowId;
  String? _selectedColKey;
  Json? _baselineFilters;
  bool _filterActive = false;
  int? _locateNextWindow;
  String? _pickerPath;
  String? _pickerRowId;
  String? _pickerColKey;
  int _pickerRow = 0;
  int _pickerCol = 0;
  List<Object> _latestRows = const <Object>[];
  String? _latestWatermark;
  int? _serverMaxPasteRows;
  String draft = '', warning = '';
  bool _forbidden = false;
  final directives = UiDirectiveRegistry();

  int get _effectiveMaxPasteRows =>
      (_serverMaxPasteRows != null && _serverMaxPasteRows! > 0)
          ? _serverMaxPasteRows!
          : widget.maxPasteRows;

  FocusNode _choiceFocus(String path) => _conflictFocusNodes.putIfAbsent(
    path,
    () => FocusNode(debugLabel: 'GridConflict($path)'),
  );

  void _focusPendingRecovery(
    List<Object>? visibleRows, {
    GridPasteCellError? targetError,
  }) {
    final batch = edits.pendingPaste;
    if (batch == null) {
      focus.requestFocus();
      return;
    }
    final activeError = targetError ??
        (batch.errors.isNotEmpty ? batch.errors.first : null);
    final targetPath = activeError?.path ?? batch.focusPath;
    var foundVisible = false;
    if (visibleRows != null && targetPath != null) {
      for (final (r, entry) in visibleRows.indexed) {
        for (var c = 0; c < widget.columns.length; c++) {
          if (path(entry, c) == targetPath) {
            row = r;
            col = c;
            foundVisible = true;
            reveal();
            break;
          }
        }
        if (foundVisible) break;
      }
    }
    if (!foundVisible && activeError != null) {
      setState(() {
        warning = 'Ошибка вне видимого окна: строка ${activeError.rowIndex + 1}, колонка ${activeError.column} («${activeError.rawValue}»). Буфер сохранён для исправления.';
      });
    }
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final current = edits.pendingPaste;
      if (current == null) {
        focus.requestFocus();
        return;
      }
      if (current.status == GridPasteOutcomeStatus.revisionConflict &&
          current.focusPath != null) {
        if (current.allConflictsResolved) {
          retryFocus.requestFocus();
        } else {
          _choiceFocus(current.focusPath!).requestFocus();
        }
      } else if (current.status == GridPasteOutcomeStatus.unknownOutcome) {
        retryFocus.requestFocus();
      } else {
        correctionFocus.requestFocus();
      }
    });
  }

  void density(bool next){
    final anchor=vertical.hasClients?vertical.offset/height:0;
    setState(()=>compact=next);
    WidgetsBinding.instance.addPostFrameCallback((_){
      if(mounted&&vertical.hasClients)vertical.jumpTo((anchor*height).clamp(0,vertical.position.maxScrollExtent));
    });
  }

  String? rowId(Object entry) => entry is Json ? ((entry['key'] as Json?)?['ulid'] ?? entry['rowId']) as String? : null;
  String? path(Object entry,int c)=>rowId(entry)==null?null:'/rows/${rowId(entry)}/${widget.columns[c]["key"]}';
  bool writable(int c)=>widget.edit!=null&&widget.columns[c]['editable']==true;
  String _columnLabel(int c) => (widget.columns[c]['title'] as String?) ?? (widget.columns[c]['key'] as String);
  bool _columnRequired(int c) => widget.columns[c]['required'] == true;
  bool _columnIsLookupOrText(int c) =>
      widget.columns[c]['kind'] == 'text' || widget.columns[c]['options'] is List;

  List<({String label, String value})> _columnOptions(int c) {
    final raw = widget.columns[c]['options'];
    if (raw is! List<Object?>) return const [];
    final out = <({String label, String value})>[];
    for (final item in raw) {
      if (item is String && item.isNotEmpty) {
        out.add((label: item, value: item));
      } else if (item is Json) {
        final value = (item['value'] ?? item['id'] ?? item['label']) as String?;
        final label = (item['label'] ?? item['title'] ?? value) as String?;
        if (value != null && label != null) {
          out.add((label: label, value: value));
        }
      }
    }
    return out;
  }

  ({int row, int col})? _findCellByKey(List<Object> rows, String? targetRowId, String? targetColKey) {
    if (targetRowId == null || targetColKey == null) return null;
    final colIdx = widget.columns.indexWhere((c) => c['key'] == targetColKey);
    if (colIdx < 0) return null;
    for (final (r, entry) in rows.indexed) {
      if (rowId(entry) == targetRowId) return (row: r, col: colIdx);
    }
    return null;
  }

  void _openPicker(List<Object> rows, int r, int c) {
    final entry = rows[r];
    final target = path(entry, c);
    final id = rowId(entry);
    final colKey = widget.columns[c]['key'] as String?;
    if (target == null || id == null || colKey == null) return;
    final hasOptions = _columnOptions(c).isNotEmpty;
    setState(() {
      row = r;
      col = c;
      _pickerPath = target;
      _pickerRowId = id;
      _pickerColKey = colKey;
      _pickerRow = r;
      _pickerCol = c;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || _pickerPath != target) return;
      if (hasOptions) {
        _pickerFirstOptionFocus.requestFocus();
      } else {
        _pickerCloseFocus.requestFocus();
      }
    });
  }

  void _closePicker({bool restoreEditor = true}) {
    final returnToEditor = restoreEditor && editor != null;
    setState(() {
      _pickerPath = null;
      _pickerRowId = null;
      _pickerColKey = null;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (returnToEditor && _editorFocus.canRequestFocus) {
        _editorFocus.requestFocus();
      } else {
        focus.requestFocus();
      }
    });
  }

  Future<void> _submitRefChoice(
    List<Object> rows,
    int targetRow,
    int targetCol,
    String targetRowId,
    String refId,
    String refLabel, {
    bool closeEditorOnSuccess = false,
  }) async {
    final ack = widget.edit;
    final colKey = widget.columns[targetCol]['key'] as String?;
    final entry = rows[targetRow];
    if (ack == null || colKey == null) return;
    final session = edits;
    final expectedRev = AxWindowedGridSource.rowRevisionOf(entry, _latestWatermark);
    final savedAnchor = session.focusAnchor;
    if (savedAnchor == '/rows/$targetRowId/$colKey') {
      session.focusAnchor = null;
    }
    final res = await session.commitRefSelection(
      ack,
      rowId: targetRowId,
      field: colKey,
      refId: refId,
      refLabel: refLabel,
      expectedRevision: expectedRev,
    );
    if (!mounted || session != edits) return;
    if (res.status == GridPasteOutcomeStatus.applied) {
      _clearEditorState();
      setState(() {
        if (closeEditorOnSuccess) {
          editor = null;
          _editorRowId = null;
          _editorColKey = null;
          _editorBaseValue = null;
          _editorBaseRevision = null;
          _editorDirty = false;
          draft = '';
        }
        warning = '';
        _forbidden = false;
      });
      focus.requestFocus();
    } else {
      final label = _columnLabel(targetCol);
      setState(() {
        _forbidden = res.status == GridPasteOutcomeStatus.forbidden;
        warning =
            'Строка ${targetRow + 1} ($targetRowId), поле «$label»: ${res.message}';
      });
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        if (editor != null && _editorFocus.canRequestFocus) {
          _editorFocus.requestFocus();
        } else {
          focus.requestFocus();
        }
      });
    }
  }

  void _selectPickerOption(List<Object> rows, String optionValue) {
    final located = _findCellByKey(rows, _pickerRowId, _pickerColKey);
    final targetCol = located?.col ?? _pickerCol;
    final targetRow = located?.row ?? _pickerRow;
    final targetRowId = _pickerRowId;
    setState(() {
      _pickerPath = null;
      _pickerRowId = null;
      _pickerColKey = null;
    });
    if (located == null || targetRowId == null) {
      setState(() => warning = 'Строка ${targetRowId ?? '—'} не найдена. Перечитайте таблицу.');
      focus.requestFocus();
      return;
    }
    if (!writable(targetCol)) {
      focus.requestFocus();
      return;
    }
    final opt = _columnOptions(targetCol).where((o) => o.value == optionValue).firstOrNull;
    final refId = opt?.value ?? optionValue;
    final refLabel = opt?.label ?? optionValue;
    row = targetRow;
    col = targetCol;
    _syncSelection(rows);
    if (editor != null) {
      draft = refLabel;
      _editorDirty = true;
      _snapshotActiveEditor();
    }
    unawaited(
      _submitRefChoice(
        rows,
        targetRow,
        targetCol,
        targetRowId,
        refId,
        refLabel,
        closeEditorOnSuccess: editor != null,
      ),
    );
  }

  String _scopeKey(String? orgId, Json f) => [
    orgId ?? '',
    f['accountId'] ?? '',
    f['bookCode'] ?? '',
    f['currency'] ?? '',
  ].join('|');

  Json _cloneFilters(Json raw) {
    final wire = wireGridFilters(raw);
    if (wire['period'] is Map) {
      wire['period'] = Map<String, Object?>.of(
        (wire['period'] as Map).cast<String, Object?>(),
      );
    }
    return wire;
  }

  void _syncFilterControllers(Json sourceFilters) {
    final period = sourceFilters['period'] as Map?;
    for (final k in _filterFieldKeys) {
      final Object? raw =
          (k == 'start' || k == 'end') ? (period?[k]) : sourceFilters[k];
      final text = raw is String ? raw : '';
      filters[k] = text;
      final ctrl = _filterControllers[k];
      if (ctrl != null && ctrl.text != text) {
        ctrl.value = TextEditingValue(
          text: text,
          selection: TextSelection.collapsed(offset: text.length),
        );
      }
    }
  }

  void _saveEditorState(GridSavedEditor next) {
    _savedEditorGen++;
    source.saveEditor(next);
    edits.savedEditor = next;
    edits.selectedRowId = next.rowId;
    edits.selectedColKey = next.column;
    edits.savedEditorScope = _scopeKey(_scopeOrgId, source.filters);
    edits.locateNextWindow = _locateNextWindow;
  }

  void _clearEditorState() {
    _savedEditorGen++;
    _locateNextWindow = null;
    source.clearEditor();
    edits.savedEditor = null;
    edits.locateNextWindow = null;
  }

  void _clearContextState() {
    _savedEditorGen++;
    _locateNextWindow = null;
    source.clearContext();
    edits.savedEditor = null;
    edits.selectedRowId = null;
    edits.selectedColKey = null;
    edits.savedEditorScope = null;
    edits.locateNextWindow = null;
  }

  void _syncSelection(List<Object> rows) {
    if (row >= 0 && row < rows.length) {
      final id = rowId(rows[row]);
      if (id != null) {
        _selectedRowId = id;
        source.selectedRowId = id;
        edits.selectedRowId = id;
      }
    }
    if (col >= 0 && col < widget.columns.length) {
      final colKey = widget.columns[col]['key'] as String?;
      if (colKey != null) {
        _selectedColKey = colKey;
        source.selectedColKey = colKey;
        edits.selectedColKey = colKey;
      }
    }
  }

  void _snapshotActiveEditor() {
    final id = _editorRowId;
    final colKey = _editorColKey;
    if (editor == null || id == null || colKey == null) return;
    _saveEditorState(
      GridSavedEditor(
        rowId: id,
        column: colKey,
        draft: draft,
        baseRevision: _editorBaseRevision,
        baseValue: _editorBaseValue,
        dirty: _editorDirty,
      ),
    );
  }

  bool _filtersDiffer(Json current, Json? baseline) {
    if (baseline == null) return false;
    final allKeys = <String>{...current.keys, ...baseline.keys};
    for (final k in allKeys) {
      final a = current[k];
      final b = baseline[k];
      if (a is Map || b is Map) {
        final am = a is Map ? a : const <Object?, Object?>{};
        final bm = b is Map ? b : const <Object?, Object?>{};
        final subKeys = <Object?>{...am.keys, ...bm.keys};
        for (final sk in subKeys) {
          if ((am[sk] ?? '') != (bm[sk] ?? '')) return true;
        }
      } else if ((a ?? '') != (b ?? '')) {
        return true;
      }
    }
    return false;
  }

  void _cancelActiveEditor({bool moveFocus = true}) {
    if (editor == null) return;
    _editorCommittedToken = _editorToken;
    _clearEditorState();
    setState(() {
      editor = null;
      _editorRowId = null;
      _editorColKey = null;
      _editorBaseValue = null;
      _editorBaseRevision = null;
      _editorDirty = false;
      draft = '';
      edits.focusAnchor = null;
    });
    if (moveFocus) focus.requestFocus();
  }

  bool _commitActiveEditor(
    List<Object> rows, {
    bool advanceCol = false,
    bool shift = false,
    bool fromBlur = false,
  }) {
    if (editor == null || _editorCommittedToken == _editorToken) return true;
    final targetRowId = _editorRowId;
    final targetColKey = _editorColKey;
    final wasDirty = _editorDirty;
    final rawDraft = draft.replaceAll('\u2212', '-');
    final located = _findCellByKey(rows, targetRowId, targetColKey);
    if (located != null &&
        _columnRequired(located.col) &&
        rawDraft.trim().isEmpty &&
        (wasDirty || !fromBlur)) {
      // Keep the active editor open, focused, and anchored when required input is empty.
      setState(() {
        warning =
            'Строка ${located.row + 1} (${targetRowId ?? '—'}), поле «${_columnLabel(located.col)}»: обязательное значение';
      });
      _snapshotActiveEditor();
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || editor == null || _pickerPath != null) return;
        if (_filterBarFocus.hasFocus ||
            (FocusManager.instance.primaryFocus?.ancestors
                    .contains(_filterBarFocus) ??
                false)) {
          return;
        }
        if (_editorFocus.canRequestFocus && !_editorFocus.hasFocus) {
          _editorFocus.requestFocus();
        }
      });
      return false;
    }
    _editorCommittedToken = _editorToken;
    if (located == null && targetRowId != null && targetColKey != null && wasDirty) {
      // Keep the draft anchored to its row id & version instead of dropping it or binding to a neighbor.
      _snapshotActiveEditor();
      editor = null;
      _editorRowId = null;
      _editorColKey = null;
      _editorDirty = false;
      edits.focusAnchor = null;
      warning = 'Строка $targetRowId отсутствует в текущем окне. Ввод сохранён.';
      focus.requestFocus();
      setState(() {});
      return true;
    }
    if (located != null && wasDirty && _columnIsLookupOrText(located.col)) {
      final trimmed = rawDraft.trim();
      final matched = _columnOptions(located.col)
          .where((o) => o.value == trimmed || o.label == trimmed)
          .firstOrNull;
      if (matched != null && targetRowId != null) {
        _clearEditorState();
        editor = null;
        _editorRowId = null;
        _editorColKey = null;
        _editorBaseValue = null;
        _editorBaseRevision = null;
        _editorDirty = false;
        edits.focusAnchor = null;
        unawaited(
          _submitRefChoice(
            rows,
            located.row,
            located.col,
            targetRowId,
            matched.value,
            matched.label,
          ),
        );
        setState(() {});
        return true;
      }
      if (trimmed.isNotEmpty) {
        // Free-form text cannot be sent as numeric PasteTsvRange against the live backend.
        _editorCommittedToken = -1;
        setState(() {
          warning =
              'Строка ${located.row + 1} (${targetRowId ?? '—'}), поле «${_columnLabel(located.col)}»: выберите значение через F4 — текстовая вставка не поддерживается.';
        });
        _snapshotActiveEditor();
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted && editor != null && _editorFocus.canRequestFocus) {
            _editorFocus.requestFocus();
          }
        });
        return false;
      }
    }
    editor = null;
    _editorRowId = null;
    _editorColKey = null;
    _editorBaseValue = null;
    _editorBaseRevision = null;
    _editorDirty = false;
    edits.focusAnchor = null;
    if (wasDirty) _clearEditorState();
    focus.requestFocus();
    if (located == null) {
      warning = 'Строка ${targetRowId ?? '—'} не найдена. Перечитайте ячейку по ключу.';
      setState(() {});
      return true;
    }
    final tr = located.row;
    final tc = located.col;
    if (wasDirty && rawDraft.trim().isNotEmpty) {
      unawaited(paste(rows, tr, tc, rawDraft));
    }
    if (advanceCol) {
      final last = widget.columns.length - 1;
      var nr = tr;
      var nc = tc;
      if (shift && nc == 0) {
        if (nr > 0) {
          nr--;
          nc = last;
        }
      } else if (!shift && nc == last) {
        if (nr < rows.length - 1) {
          nr++;
          nc = 0;
        }
      } else {
        nc += shift ? -1 : 1;
      }
      row = nr.clamp(0, rows.length - 1);
      col = nc.clamp(0, last);
      _syncSelection(rows);
      reveal();
    }
    setState(() {});
    return true;
  }

  void _onEditorFocusChange() {
    if (_editorFocus.hasFocus || !mounted || _isResetting) return;
    if (editor == null || _pickerPath != null) return;
    if (_editorCommittedToken == _editorToken) return;
    // Moving focus into the filter bar must preserve the draft instead of committing it early.
    if (_filterBarFocus.hasFocus ||
        (FocusManager.instance.primaryFocus?.ancestors.contains(_filterBarFocus) ??
            false)) {
      if (_editorDirty) _snapshotActiveEditor();
      return;
    }
    final located = _findCellByKey(_latestRows, _editorRowId, _editorColKey);
    if (located == null) {
      if (_editorDirty) {
        _snapshotActiveEditor();
      }
      return;
    }
    if (_editorDirty) {
      _commitActiveEditor(_latestRows, fromBlur: true);
    } else {
      _cancelActiveEditor(moveFocus: false);
    }
  }

  Future<void> paste(List<Object> rows, int r, int c, [String? input]) async {
    final session = edits;
    final activeRowId = (r >= 0 && r < rows.length) ? rowId(rows[r]) : null;
    final colName = (c >= 0 && c < widget.columns.length) ? _columnLabel(c) : '';
    final contextLabel = 'Строка ${r + 1}${activeRowId != null ? ' ($activeRowId)' : ''}, поле «$colName»';
    try {
      final raw = input ?? (await Clipboard.getData(Clipboard.kTextPlain))?.text;
      if (raw == null || !mounted || session != edits) return;
      final text = raw
          .replaceAll('\r\n', '\n')
          .replaceAll('\u2212', '-')
          .replaceFirst(RegExp(r'\n$'), '');
      final lines = text.split('\n'), width = lines.first.split('\t').length;
      final rawCurrency = source.filters['currency'];
      final currencyStr = rawCurrency is String ? rawCurrency : '';
      final maxRows = _effectiveMaxPasteRows;
      final availableCols = [
        for (var i = c; i < c + width && i < widget.columns.length; i++)
          if (writable(i)) widget.columns[i]['key'] as String,
      ];
      final initialRowIds = [
        for (final entry in rows.sublist(r))
          if (rowId(entry) != null) rowId(entry)!,
      ];
      if (!RegExp(r'^[A-Z]{3}$').hasMatch(currencyStr)) {
        session.captureLocalPasteRejection(
          rawTsv: text,
          rows: initialRowIds,
          columns: availableCols,
          currency: currencyStr,
          summary:
              '$contextLabel: не указана корректная валюта документа. Выберите валюту. Применено 0, буфер сохранён.',
          startRow: r,
          startCol: c,
          maxPasteRows: maxRows,
          pinnedWatermark: _latestWatermark,
        );
        if (mounted && edits == session) {
          setState(() => warning = session.pendingPaste?.errorSummary ?? '');
          _focusPendingRecovery(rows);
        }
        return;
      }
      if (c + width > widget.columns.length || availableCols.length != width) {
        session.captureLocalPasteRejection(
          rawTsv: text,
          rows: [if (activeRowId != null) activeRowId],
          columns: availableCols,
          currency: currencyStr,
          summary: '$contextLabel: диапазон выходит за редактируемые колонки. Применено 0, буфер сохранён.',
          startRow: r,
          startCol: c,
          maxPasteRows: maxRows,
          pinnedWatermark: _latestWatermark,
        );
        if (mounted && edits == session) {
          setState(() => warning = session.pendingPaste?.errorSummary ?? '');
          _focusPendingRecovery(rows);
        }
        return;
      }
      if (lines.length > maxRows) {
        session.captureLocalPasteRejection(
          rawTsv: text,
          rows: initialRowIds,
          columns: availableCols,
          currency: currencyStr,
          summary:
              'Вставка остановлена: размер диапазона ${lines.length} строк превышает лимит текущей версии ($maxRows строк). Применено 0, буфер сохранён для правки.',
          startRow: r,
          startCol: c,
          maxPasteRows: maxRows,
          pinnedWatermark: _latestWatermark,
        );
        if (mounted && edits == session) {
          setState(() => warning = session.pendingPaste?.errorSummary ?? '');
          _focusPendingRecovery(rows);
        }
        return;
      }
      // Preserve the raw clipboard buffer BEFORE awaiting any external row-key resolver.
      session.captureLocalPasteRejection(
        rawTsv: text,
        rows: initialRowIds,
        columns: availableCols,
        currency: currencyStr,
        summary: 'Подготовка диапазона вставки. Применено 0, буфер сохранён.',
        startRow: r,
        startCol: c,
        maxPasteRows: maxRows,
        pinnedWatermark: _latestWatermark,
      );
      List<String> ids;
      if (r + lines.length <= rows.length) {
        ids = [
          for (final entry in rows.sublist(r, r + lines.length)) rowId(entry)!,
        ];
      } else if (widget.resolvePasteRowKeys != null) {
        final rangeEpoch = source.epoch;
        final rangeWatermark = _latestWatermark;
        final List<String> resolved;
        try {
          resolved = await widget.resolvePasteRowKeys!(
            activeRowId,
            lines.length,
            rangeWatermark,
          );
        } catch (resolverError) {
          final ex = GridEditException.fromObject(resolverError);
          if (session == edits) {
            session.captureLocalPasteRejection(
              rawTsv: text,
              rows: initialRowIds,
              columns: availableCols,
              currency: currencyStr,
              summary:
                  'Не удалось получить ключи диапазона: ${ex.message}. Применено 0, буфер сохранён.',
              startRow: r,
              startCol: c,
              maxPasteRows: maxRows,
              pinnedWatermark: rangeWatermark,
            );
            if (mounted) {
              setState(() => warning = session.pendingPaste?.errorSummary ?? '');
              _focusPendingRecovery(rows);
            }
          }
          return;
        }
        if (!mounted || session != edits) return;
        if (source.epoch != rangeEpoch || _latestWatermark != rangeWatermark) {
          session.captureLocalPasteRejection(
            rawTsv: text,
            rows: resolved,
            columns: availableCols,
            currency: currencyStr,
            summary:
                'Контекст или снимок таблицы изменился при запросе ключей диапазона. Применено 0, буфер сохранён.',
            startRow: r,
            startCol: c,
            maxPasteRows: _effectiveMaxPasteRows,
            pinnedWatermark: _latestWatermark,
          );
          setState(() => warning = session.pendingPaste?.errorSummary ?? '');
          _focusPendingRecovery(rows);
          return;
        }
        if (resolved.length < lines.length) {
          session.captureLocalPasteRejection(
            rawTsv: text,
            rows: resolved,
            columns: availableCols,
            currency: currencyStr,
            summary:
                'Диапазон выходит за пределы таблицы (${lines.length} строк, доступно ${resolved.length}). Применено 0, буфер сохранён.',
            startRow: r,
            startCol: c,
            maxPasteRows: maxRows,
            pinnedWatermark: rangeWatermark,
          );
          setState(() => warning = session.pendingPaste?.errorSummary ?? '');
          _focusPendingRecovery(rows);
          return;
        }
        ids = resolved.sublist(0, lines.length);
      } else {
        session.captureLocalPasteRejection(
          rawTsv: text,
          rows: initialRowIds,
          columns: availableCols,
          currency: currencyStr,
          summary:
              'Диапазон (${lines.length} строк) выходит за видимое окно без списка ключей диапазона. Применено 0, буфер сохранён.',
          startRow: r,
          startCol: c,
          maxPasteRows: maxRows,
          pinnedWatermark: _latestWatermark,
        );
        if (mounted && edits == session) {
          setState(() => warning = session.pendingPaste?.errorSummary ?? '');
          _focusPendingRecovery(rows);
        }
        return;
      }
      final validateNumeric = !(width == 1 && lines.length == 1 && _columnIsLookupOrText(c));
      final outcome = await session.paste(
        widget.edit!,
        ids,
        availableCols,
        currencyStr,
        text,
        validate: validateNumeric,
        startRow: r,
        startCol: c,
        maxPasteRows: maxRows,
        pinnedWatermark: _latestWatermark,
      );
      if (!mounted || edits != session) return;
      if (outcome == GridPasteOutcomeStatus.applied) {
        setState(() {
          warning = '';
          _forbidden = false;
        });
        if (editor == null && _pickerPath == null) {
          focus.requestFocus();
        }
      } else {
        setState(() {
          _forbidden = outcome == GridPasteOutcomeStatus.forbidden;
          warning = session.pendingPaste?.errorSummary ?? '';
        });
        _focusPendingRecovery(rows);
      }
    } catch (error) {
      if (mounted && edits == session) {
        final detail = error is FormatException ? error.message : 'Проверьте диапазон и числа';
        setState(() => warning = '$contextLabel: $detail');
        if (edits.pendingPaste != null) {
          correctionFocus.requestFocus();
        } else {
          focus.requestFocus();
        }
      }
    }
  }

  Future<void> _retryPending(List<Object> rows) async {
    final ack = widget.edit;
    final session = edits;
    if (ack == null || session.isSubmitting) return;
    setState(() {});
    final outcome = await session.retryPendingPaste(ack);
    if (!mounted || edits != session) return;
    if (outcome == GridPasteOutcomeStatus.applied) {
      setState(() {
        warning = '';
        _forbidden = false;
      });
      focus.requestFocus();
    } else {
      setState(() {
        _forbidden = outcome == GridPasteOutcomeStatus.forbidden;
        warning = session.pendingPaste?.errorSummary ?? '';
      });
      _focusPendingRecovery(rows);
    }
  }

  void begin(List<Object> rows,int r,int c,[String seed='']){
    final entry = rows[r];
    final target=path(entry,c);
    final id = rowId(entry);
    final colKey = widget.columns[c]['key'] as String?;
    if(!writable(c)||target==null||id==null||colKey==null)return;
    _editorToken++;
    _editorCommittedToken = -1;
    _selectedRowId = id;
    _selectedColKey = colKey;
    source.selectedRowId = id;
    source.selectedColKey = colKey;
    _editorBaseRevision = AxWindowedGridSource.rowRevisionOf(entry, _latestWatermark);
    _editorBaseValue = entry is Json
        ? (edits.values[target] ?? (entry['cells'] as Json?)?[colKey])
        : null;
    setState(() {
      row=r;col=c;editor=target;
      _editorRowId = id;
      _editorColKey = colKey;
      _editorDirty = seed.isNotEmpty;
      _pickerPath = null;
      edits.focusAnchor=target;
      draft=seed.replaceAll('\u2212', '-');
      if(seed.isNotEmpty){
        edits.typing(target);
        _snapshotActiveEditor();
      }
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || editor != target) return;
      if (_editorFocus.canRequestFocus) _editorFocus.requestFocus();
    });
  }
  bool pivot = false,showFilters=false;
  double get height => compact ? 28 : 44;

  @override
  void initState() {
    super.initState();
    _editorFocus.addListener(_onEditorFocusChange);
    final initial = widget.initialFilters;
    _scopeOrgId = initial?['orgId'] as String?;
    final restored = edits.savedEditor;
    final initialMatchesScope = initial == null ||
        edits.savedEditorScope == null ||
        edits.savedEditorScope == _scopeKey(_scopeOrgId, initial);
    if (restored != null && initialMatchesScope) {
      source.saveEditor(restored);
      _selectedRowId = edits.selectedRowId ?? restored.rowId;
      _selectedColKey = edits.selectedColKey ?? restored.column;
      _locateNextWindow = edits.locateNextWindow;
    } else if (edits.selectedRowId != null && initialMatchesScope) {
      _selectedRowId = edits.selectedRowId;
      _selectedColKey = edits.selectedColKey;
      source.selectedRowId = _selectedRowId;
      source.selectedColKey = _selectedColKey;
    }
    if (initial != null) {
      reset(initial, preserveEditor: restored != null && initialMatchesScope);
    }
  }

  @override
  void dispose() {
    _editorFocus.removeListener(_onEditorFocusChange);
    _editorFocus.dispose();
    _filterBarFocus.dispose();
    _pickerCloseFocus.dispose();
    _pickerFirstOptionFocus.dispose();
    for (final ctrl in _filterControllers.values) {
      ctrl.dispose();
    }
    _filterControllers.clear();
    focus.dispose();
    correctionFocus.dispose();
    retryFocus.dispose();
    for (final node in _conflictFocusNodes.values) {
      node.dispose();
    }
    _conflictFocusNodes.clear();
    vertical.dispose();
    horizontal.dispose();
    super.dispose();
  }

  void _reconcileSavedEditor(int windowIndex, List<Json> rawRows, String? watermark, Object? nextCursor) {
    final saved = source.savedEditor;
    if (saved == null) {
      if (_selectedRowId != null && _selectedColKey != null) {
        final located = _findCellByKey(rawRows, _selectedRowId, _selectedColKey);
        if (located != null) {
          row = located.row;
          col = located.col;
        }
      }
      return;
    }
    final located = _findCellByKey(rawRows, saved.rowId, saved.column);
    if (located != null) {
      final entry = rawRows[located.row];
      final actualRev = AxWindowedGridSource.rowRevisionOf(entry, watermark);
      final serverCell = (entry['cells'] as Json?)?[saved.column];
      row = located.row;
      col = located.col;
      _selectedRowId = saved.rowId;
      _selectedColKey = saved.column;
      final versionChanged =
          saved.baseRevision != null &&
          actualRev != null &&
          actualRev != saved.baseRevision;
      final snapshotAdvanced =
          source.previousWatermark != null &&
          watermark != null &&
          source.previousWatermark != watermark;
      if (versionChanged || snapshotAdvanced) {
        _locateNextWindow = null;
        _saveEditorState(
          saved.copyWith(
            reason: GridRowAbsenceReason.none,
            serverRevision: actualRev,
            serverValue: serverCell,
            clearServerValue: serverCell == null,
            needsRecalculation: true,
            message: versionChanged
                ? 'Версия строки ${saved.rowId} изменилась (${saved.baseRevision} → $actualRev). Сравните значения и выберите действие.'
                : 'Строка ${saved.rowId} найдена на новом снимке ($watermark). Подтвердите расчёт перед сохранением.',
          ),
        );
      } else {
        final target = path(entry, located.col);
        _locateNextWindow = null;
        _saveEditorState(
          saved.copyWith(
            reason: GridRowAbsenceReason.none,
            serverRevision: actualRev,
            serverValue: serverCell,
            clearServerValue: serverCell == null,
            needsRecalculation: false,
            message: '',
          ),
        );
        if (saved.dirty && target != null && editor == null && writable(located.col)) {
          _editorToken++;
          _editorCommittedToken = -1;
          editor = target;
          _editorRowId = saved.rowId;
          _editorColKey = saved.column;
          _editorBaseRevision = saved.baseRevision ?? actualRev;
          _editorBaseValue = saved.baseValue ?? serverCell;
          _editorDirty = saved.dirty;
          draft = saved.draft;
          edits.focusAnchor = target;
        }
      }
      return;
    }
    if (nextCursor == null && windowIndex == 0) {
      _locateNextWindow = null;
      if (_filterActive) {
        _saveEditorState(
          saved.copyWith(
            reason: GridRowAbsenceReason.hiddenByFilter,
            clearServerValue: true,
            clearServerRevision: true,
            needsRecalculation: false,
            message: 'Строка ${saved.rowId} скрыта фильтром. Ввод «${saved.draft}» сохранён.',
          ),
        );
      } else {
        _saveEditorState(
          saved.copyWith(
            reason: GridRowAbsenceReason.deleted,
            clearServerValue: true,
            clearServerRevision: true,
            needsRecalculation: true,
            message: 'Строка ${saved.rowId} отсутствует в выборке (возможно, удалена). Ввод сохранён; запись в соседнюю строку запрещена.',
          ),
        );
      }
    } else if (nextCursor != null && windowIndex == 0 && !saved.isSearchIncomplete) {
      _locateNextWindow = windowIndex + 1;
      _saveEditorState(
        saved.copyWith(
          reason: GridRowAbsenceReason.searchIncomplete,
          clearServerValue: true,
          clearServerRevision: true,
          needsRecalculation: true,
          message: _filterActive
              ? 'Строка ${saved.rowId} не найдена в первом окне. Ввод «${saved.draft}» сохранён — продолжите поиск или снимите фильтр.'
              : 'Строка ${saved.rowId} не найдена в первом окне. Ввод «${saved.draft}» сохранён — продолжите поиск по курсору.',
        ),
      );
    }
  }

  Future<void> _clearFilterAndRestore() async {
    final base = _baselineFilters ?? widget.initialFilters;
    if (base == null) return;
    final cleanBase = _cloneFilters(base);
    final savedId = source.savedEditor?.rowId ?? edits.savedEditor?.rowId ?? _selectedRowId;
    setState(() {
      _syncFilterControllers(cleanBase);
      reset(cleanBase, preserveEditor: true, clearFilterFlag: true);
    });
    if (savedId != null) {
      await _locateSavedRow(refreshSnapshot: false, targetId: savedId);
    }
  }

  Future<void> _locateSavedRow({
    bool refreshSnapshot = false,
    String? targetId,
    int startWindowIndex = 0,
  }) async {
    final saved = source.savedEditor;
    final rowKey = targetId ?? saved?.rowId ?? _selectedRowId;
    if (rowKey == null || _forbidden) return;
    final session = edits;
    if (refreshSnapshot) {
      setState(() {
        reset(source.filters, preserveEditor: true);
      });
    }
    final requestEpoch = source.epoch;
    try {
      final result = await source.locateRowByKey(
        rowKey,
        column: saved?.column ?? _selectedColKey,
        startWindowIndex: refreshSnapshot ? 0 : startWindowIndex,
        expectedRevision: saved?.baseRevision,
        filtered: _filterActive,
        snapshotChanged: refreshSnapshot,
      );
      if (!mounted || !identical(edits, session) || source.epoch != requestEpoch) {
        return;
      }
      _locateNextWindow = result.exhausted ? null : result.nextWindowIndex;
      if (source.savedEditor != null) {
        edits.savedEditor = source.savedEditor;
        edits.locateNextWindow = _locateNextWindow;
      }
      if (result.found && result.windowIndex != null) {
        final winIdx = result.windowIndex!;
        setState(() {
          index = winIdx;
          if (result.rowIndex != null) row = result.rowIndex!;
          page = load(winIdx)..ignore();
        });
      } else {
        setState(() {
          warning = result.message;
        });
      }
    } catch (error) {
      if (!mounted || !identical(edits, session) || source.epoch != requestEpoch) {
        return;
      }
      final ex = GridEditException.fromObject(error);
      if (ex.status == 403 || ex.status == 401) {
        edits.clearServerValuesForForbidden();
        _clearContextState();
        setState(() {
          _forbidden = true;
          warning = ex.message;
        });
      } else {
        setState(() => warning = ex.message);
      }
    }
  }

  Future<void> _applySavedDraftOnNewVersion() async {
    final saved = source.savedEditor;
    final ack = widget.edit;
    if (saved == null ||
        ack == null ||
        _forbidden ||
        _recalcInFlight ||
        edits.isSubmitting ||
        saved.isDeleted ||
        saved.isHidden ||
        saved.isSnapshotExpired ||
        saved.isSearchIncomplete) {
      return;
    }
    final colIdx = widget.columns.indexWhere((c) => c['key'] == saved.column);
    if (colIdx < 0 || !writable(colIdx)) return;
    final rawCurrency = source.filters['currency'];
    if (rawCurrency is! String || !RegExp(r'^[A-Z]{3}$').hasMatch(rawCurrency)) {
      setState(() => warning = 'Не указана корректная валюта документа.');
      return;
    }
    final targetRev = saved.serverRevision ?? saved.baseRevision;
    final session = edits;
    final startEpoch = source.epoch;
    final startToken = _editorToken;
    final startSavedGen = _savedEditorGen;
    final startSaved = saved;
    final opSeq = ++_recalcSeq;
    final opId = operationId();
    _recalcInFlight = true;
    _recalcClientOpId = opId;
    setState(() {});
    // Clear the ephemeral editor focus fence so the authoritative recalculated patch updates the cell.
    if (session.focusAnchor == '/rows/${saved.rowId}/${saved.column}') {
      session.focusAnchor = null;
    }
    try {
      final outcome = await session.paste(
        ack,
        [saved.rowId],
        [saved.column],
        rawCurrency,
        saved.draft.replaceAll('\u2212', '-'),
        clientOpId: opId,
        validate: !_columnIsLookupOrText(colIdx),
        expectedRevisions: targetRev != null ? {saved.rowId: targetRev} : null,
        maxPasteRows: _effectiveMaxPasteRows,
        pinnedWatermark: _latestWatermark,
      );
      final sameContext = mounted &&
          identical(edits, session) &&
          source.epoch == startEpoch;
      final sameEditor = sameContext &&
          _editorToken == startToken &&
          _savedEditorGen == startSavedGen &&
          identical(source.savedEditor, startSaved);
      if (!sameContext) return;
      if (outcome == GridPasteOutcomeStatus.applied) {
        if (sameEditor) {
          _clearEditorState();
          setState(() {
            editor = null;
            _editorRowId = null;
            _editorColKey = null;
            _editorDirty = false;
            draft = '';
            warning = '';
          });
          focus.requestFocus();
        }
      } else {
        setState(() {
          _forbidden = outcome == GridPasteOutcomeStatus.forbidden;
          warning = session.pendingPaste?.errorSummary ?? '';
        });
      }
    } finally {
      if (_recalcSeq == opSeq && _recalcClientOpId == opId) {
        _recalcInFlight = false;
        _recalcClientOpId = null;
        if (mounted) setState(() {});
      }
    }
  }

  Future<Json?> load(int i) async {
    final requestEpoch = source.epoch;
    try {
      final result = await source.page(i);
      if (!mounted ||
          result == null ||
          source.epoch != requestEpoch ||
          result['queryEpoch'] != source.epoch) {
        return null;
      }
      final rawRows = (result['rows'] as List<Object?>? ?? const []).cast<Json>();
      final watermark = result['pinnedWatermark'] as String?;
      final cap = result['maxPasteRows'] ??
          (result['capabilities'] as Json?)?['maxPasteRows'];
      _latestWatermark = watermark;
      // Always reset server capability when a window response omits `maxPasteRows`.
      _serverMaxPasteRows = (cap is int && cap > 0) ? cap : null;
      edits.recordRows(
        rawRows,
        windowRevision: watermark,
      );
      _reconcileSavedEditor(i, rawRows, watermark, result['cursor']);
      final ack = widget.edit;
      if (mounted && i == index && ack != null) {
        _forbidden = false;
        for (final d in (result['directives'] as List<Object?>? ?? []).cast<Json>()) {
          if (!mounted || i != index || result['queryEpoch'] != source.epoch) break;
          await directives.deliver(d, (target) {
            final rows = outline(rawRows);
            for (final (r, entry) in rows.indexed) {
              for (var c = 0; c < widget.columns.length; c++) {
                if (path(entry, c) == target) {
                  row = r;
                  col = c;
                  _syncSelection(rows);
                  focus.requestFocus();
                  reveal();
                  return;
                }
              }
            }
            throw const FormatException('Unknown cell');
          }, ack);
        }
      }
      return result;
    } catch (error) {
      if (source.epoch != requestEpoch) return null;
      if (isGridSnapshotExpiredError(error)) {
        final saved = source.savedEditor;
        if (saved != null) {
          _locateNextWindow = null;
          _saveEditorState(
            saved.copyWith(
              reason: GridRowAbsenceReason.snapshotExpired,
              needsRecalculation: true,
              message:
                  'Снимок устарел. Ввод «${saved.draft}» для строки ${saved.rowId} сохранён — обновите снимок для поиска по ключу.',
            ),
          );
        }
      }
      final ex = GridEditException.fromObject(error);
      if (ex.status == 403 || ex.status == 401) {
        edits.clearServerValuesForForbidden();
        _clearContextState();
        if (mounted) {
          _forbidden = true;
          warning = ex.message;
        }
      }
      rethrow;
    }
  }

  void reset(
    Json filter, {
    bool preserveEditor = false,
    bool clearFilterFlag = false,
    String? orgId,
  }) {
    final prev = source.filters;
    final nextOrgId = orgId ??
        (filter.containsKey('orgId') ? filter['orgId'] as String? : _scopeOrgId);
    final wireFilter = _cloneFilters(filter);
    final scopeChanged = prev.isNotEmpty &&
        ((_scopeOrgId ?? '') != (nextOrgId ?? '') ||
            (prev['accountId'] ?? '') != (wireFilter['accountId'] ?? '') ||
            (prev['bookCode'] ?? '') != (wireFilter['bookCode'] ?? '') ||
            (prev['currency'] ?? '') != (wireFilter['currency'] ?? ''));
    final keepDraft =
        !scopeChanged &&
        (preserveEditor ||
            (editor != null && _editorDirty) ||
            source.savedEditor != null);
    _isResetting = true;
    try {
      _scopeOrgId = nextOrgId;
      if (scopeChanged) {
        if (widget.session == null) {
          edits = GridEditSession();
        } else {
          edits.clearForContextChange();
        }
        _clearContextState();
        _baselineFilters = _cloneFilters(wireFilter);
        _filterActive = false;
        _selectedRowId = null;
        _selectedColKey = null;
        _serverMaxPasteRows = null;
        _latestWatermark = null;
      } else if (keepDraft) {
        if (editor != null) _snapshotActiveEditor();
        _baselineFilters ??= _cloneFilters(wireFilter);
        _filterActive =
            !clearFilterFlag && _filtersDiffer(wireFilter, _baselineFilters);
      } else {
        if (widget.session == null) edits = GridEditSession();
        _baselineFilters ??= _cloneFilters(wireFilter);
        _filterActive =
            !clearFilterFlag && _filtersDiffer(wireFilter, _baselineFilters);
      }
      editor = null;
      _editorRowId = null;
      _editorColKey = null;
      _editorBaseValue = null;
      _editorBaseRevision = null;
      _editorDirty = false;
      edits.focusAnchor = null;
      _pickerPath = null;
      _pickerRowId = null;
      _pickerColKey = null;
      _locateNextWindow = null;
      edits.locateNextWindow = null;
      warning = '';
      _forbidden = false;
      source.reset(wireFilter, preserveEditor: keepDraft);
      if (keepDraft && source.savedEditor != null) {
        edits.savedEditor = source.savedEditor;
        edits.savedEditorScope = _scopeKey(_scopeOrgId, wireFilter);
      }
      collapsed.clear();
      index = row = col = 0;
      page = load(index)..ignore();
    } finally {
      _isResetting = false;
    }
  }

  void move(int i) {
    if (i < 0 || i > source.lastWindow) return;
    setState(() {
      index = i;
      row = 0;
      page = load(i)..ignore();
    });
  }

  String? initial(String k) {
    if (k == 'start' || k == 'end') {
      final period = widget.initialFilters?['period'] as Json?;
      return period?[k] as String?;
    }
    return widget.initialFilters?[k] as String?;
  }

  String cell(Object? value) {
    if (value is! Json) return '';
    if (value['text'] case final String text) return text;
    if (value['label'] case final String label) return label;
    final money = MoneyDto.fromJson(value);
    return formatMoneyMinor(money.minorString,money.currency);
  }

  // Group only the visible ISO labels. The server owns every value and footer.
  List<Object> outline(List<Json> rows) {
    if (!pivot) return rows;
    final entries = <Object>[];
    var previous = '';
    for (final entry in rows) {
      final date = cell((entry['cells'] as Json)['date']);
      var hidden = false;
      if (RegExp(r'^\d{4}-\d{2}-\d{2}$').hasMatch(date)) {
        for (final (depth, length) in const [4, 7, 10].indexed) {
          final label = date.substring(0, length);
          if (!previous.startsWith(label)) entries.add((label: label, depth: depth));
          if (collapsed.contains(label)) {
            hidden = true;
            break;
          }
        }
      }
      if (!hidden) entries.add(entry);
      previous = date;
    }
    return entries;
  }

  void toggle(_Heading heading) {
    if (!collapsed.remove(heading.label)) collapsed.add(heading.label);
  }

  void reveal() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      void scroll(ScrollController controller, double start, double end) {
        if (!controller.hasClients) return;
        final position = controller.position;
        final offset = position.pixels;
        final target = start < offset ? start : end - position.viewportDimension;
        if (start < offset || target > offset) {
          controller.jumpTo(target.clamp(0, position.maxScrollExtent));
        }
      }

      scroll(vertical, row * height, (row + 1 + footerCount + 1) * height);
      scroll(horizontal, col * 180, (col + 1) * 180);
    });
  }

  int footerCount = 0;

  String value(Object entry, int column) => entry is _Heading
      ? (column == 0 ? entry.label : '')
      : cell(edits.values[path(entry,column)]??((entry as Json)['cells'] as Json)[widget.columns[column]['key']]);

  KeyEventResult navigate(KeyEvent event, List<Object> rows) {
    if (event is KeyUpEvent || rows.isEmpty || widget.columns.isEmpty) return KeyEventResult.ignored;
    final keys = HardwareKeyboard.instance;
    final shift = keys.isShiftPressed;
    final command = keys.isControlPressed || keys.isMetaPressed;
    final last = widget.columns.length - 1;
    var r = row;
    var c = col;
    final entry = rows[row];
    if (_pickerPath != null) {
      if (event.physicalKey == PhysicalKeyboardKey.escape) {
        _closePicker();
        return KeyEventResult.handled;
      }
      return KeyEventResult.ignored;
    }
    if (editor != null) {
      switch (event.physicalKey) {
        case PhysicalKeyboardKey.f4:
          _openPicker(rows, r, c);
          return KeyEventResult.handled;
        case PhysicalKeyboardKey.escape:
          _cancelActiveEditor();
          return KeyEventResult.handled;
        case PhysicalKeyboardKey.enter:
          _commitActiveEditor(rows);
          return KeyEventResult.handled;
        case PhysicalKeyboardKey.tab:
          if (shift && c == 0 && r == 0) {
            return _commitActiveEditor(rows)
                ? KeyEventResult.ignored
                : KeyEventResult.handled;
          }
          if (!shift && c == last && r == rows.length - 1) {
            return _commitActiveEditor(rows)
                ? KeyEventResult.ignored
                : KeyEventResult.handled;
          }
          _commitActiveEditor(rows, advanceCol: true, shift: shift);
          return KeyEventResult.handled;
        default:
          return KeyEventResult.ignored;
      }
    }
    switch (event.physicalKey) {
      case PhysicalKeyboardKey.keyD when keys.isAltPressed:
        density(!compact);return KeyEventResult.handled;
      case PhysicalKeyboardKey.keyV when command && writable(c):
        unawaited(paste(rows,r,c));return KeyEventResult.handled;
      case PhysicalKeyboardKey.f2:
        begin(rows,r,c);return KeyEventResult.handled;
      case PhysicalKeyboardKey.f4:
        _openPicker(rows,r,c);return KeyEventResult.handled;
      case PhysicalKeyboardKey.pageUp:
        if (index > 0) move(index - 1);
      case PhysicalKeyboardKey.pageDown:
        move(index + 1);
      case PhysicalKeyboardKey.arrowDown:
        r++;
      case PhysicalKeyboardKey.arrowUp:
        r--;
      case PhysicalKeyboardKey.arrowLeft:
        c--;
      case PhysicalKeyboardKey.arrowRight:
        c++;
      case PhysicalKeyboardKey.home:
        c = 0;
        if (command) r = 0;
      case PhysicalKeyboardKey.end:
        c = last;
        if (command) r = rows.length - 1;
      case PhysicalKeyboardKey.tab:
        if (shift && c == 0) {
          if (r == 0) return KeyEventResult.ignored;
          r--;
          c = last;
        } else if (!shift && c == last) {
          if (r == rows.length - 1) return KeyEventResult.ignored;
          r++;
          c = 0;
        } else {
          c += shift ? -1 : 1;
        }
      case PhysicalKeyboardKey.enter:
        if (entry is _Heading) {
          toggle(entry);
        } else {
          r += shift ? -1 : 1;
        }
      case PhysicalKeyboardKey.escape:
        r = c = 0;
      case PhysicalKeyboardKey.keyC when command:
        unawaited(Clipboard.setData(ClipboardData(text: value(entry, col))));
      default:
        final typed=event.character;
        if(!command&&!keys.isAltPressed&&typed!=null&&RegExp(r'^[0-9-\u2212]$').hasMatch(typed)&&writable(c)&&entry is Json){
          begin(rows,r,c,typed);
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
    }
    if (event.physicalKey != PhysicalKeyboardKey.pageUp && event.physicalKey != PhysicalKeyboardKey.pageDown) {
      setState(() {
        row = r.clamp(0, rows.length - 1);
        col = c.clamp(0, last);
        _syncSelection(rows);
      });
      reveal();
    }
    return KeyEventResult.handled;
  }

  Widget label(String text) =>
      FittedBox(fit: BoxFit.scaleDown, alignment: Alignment.centerLeft, child: AfIdentifier(text));

  TableViewCell bodyCell(List<Object> rows, int r, int c) {
    final entry = rows[r];
    final selected = row == r && col == c;
    final heading = entry is _Heading && c == 0 ? entry : null;
    return TableViewCell(
      child: Semantics(
        selected: selected,
        expanded: heading == null ? null : !collapsed.contains(heading.label),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onDoubleTap:writable(c)?()=>begin(rows,r,c):null,
          onTap: () {
            focus.requestFocus();
            setState(() {
              row = r;
              col = c;
              _syncSelection(rows);
              if (heading != null) toggle(heading);
            });
          },
          child: Container(
            alignment: Alignment.centerLeft,
            color: selected ? afColor(context, 'focus').withValues(alpha: .18) : null,
            padding: EdgeInsets.only(left: (heading?.depth ?? 0) * 14),
            child: editor!=null&&editor==path(entry,c)?FittedBox(child:SizedBox(width:280,child:AfTextField(
              key:ValueKey('$editor#$_editorToken'),initialValue:draft,focusNode:_editorFocus,autofocus:true,label:'',onChanged:(v){draft=v;_editorDirty=true;edits.typing(path(entry,c)!);_snapshotActiveEditor();}))):heading == null
                ? label(value(entry, c))
                : Row(
                    children: [
                      Text(collapsed.contains(heading.label) ? '▸' : '▾'),
                      Flexible(child: label(heading.label)),
                    ],
                  ),
          ),
        ),
      ),
    );
  }

  Widget table(Json window, List<Object> rows) {
    final footer = (window['pinnedFooterRows'] as List<Object?>).cast<Json>();
    footerCount = footer.length;
    return SizedBox(
      height: compact && MediaQuery.sizeOf(context).height>=768 ? (21+footer.length)*height : 240,
      child: TableView.builder(
        verticalDetails: ScrollableDetails.vertical(controller: vertical),
        horizontalDetails: ScrollableDetails.horizontal(controller: horizontal),
        columnCount: widget.columns.length,
        rowCount: rows.length + footer.length + 1,
        pinnedRowCount: 1,
        trailingPinnedRowCount: footer.length,
        columnBuilder: (_) => const TableSpan(extent: FixedTableSpanExtent(180)),
        rowBuilder: (_) => TableSpan(extent: FixedTableSpanExtent(height)),
        cellBuilder: (_, pos) {
          final column = widget.columns[pos.column];
          if (pos.row == 0) return TableViewCell(child: Text(column['title'] as String));
          if (pos.row <= rows.length) return bodyCell(rows, pos.row - 1, pos.column);
          return TableViewCell(child: label(cell(footer[pos.row - 1 - rows.length][column['key']])));
        },
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      children: [
        if(!compact||widget.initialFilters==null||showFilters)Focus(
          focusNode: _filterBarFocus,
          canRequestFocus: false,
          skipTraversal: true,
          child: Wrap(
          children: [
            for (final k in _filterFieldKeys)
              SizedBox(
                width: 145,
                child: AfTextField(
                  key: ValueKey('grid-filter-$k'),
                  label: k,
                  controller: _filterControllers[k],
                  onChanged: (v) => filters[k] = v,
                ),
              ),
            AfButton(
              onPressed: () {
                final initial = widget.initialFilters;
                final next = <String, Object?>{
                  for (final k in ['accountId', 'bookCode', 'currency'])
                    k: filters[k] ?? initial?[k] ?? '',
                  'period': {
                    for (final k in ['start', 'end'])
                      k: filters[k] ?? (initial?['period'] as Json?)?[k] ?? '',
                  },
                };
                setState(
                  () => reset(
                    next,
                    preserveEditor: true,
                    orgId: _scopeOrgId ?? (initial?['orgId'] as String?),
                  ),
                );
              },
              child: const Text('Apply filters'),
            ),
          ],
        ),
        ),
        Wrap(
          children: [
            if(compact&&widget.initialFilters!=null)AfButton(onPressed:()=>setState(()=>showFilters=!showFilters),child:const Text('Фильтры')),
            AfFilterChip(
              label: const Text('Compact'),
              selected: compact,
              onSelected: (v) {
                density(v);
              },
            ),
            AfFilterChip(
              label: const Text('Date pivot'),
              selected: pivot,
              onSelected: (v) {
                setState(() {
                  pivot = v;
                  row = col = 0;
                });
                reveal();
              },
            ),
          ],
        ),
        FutureBuilder<Json?>(
          future: page,
          builder: (context, snapshot) {
            final window = snapshot.data;
            final ready =
                !_forbidden &&
                snapshot.connectionState == ConnectionState.done &&
                window != null &&
                window['queryEpoch'] == source.epoch;
            final rows = ready ? outline((window['rows'] as List<Object?>).cast<Json>()) : const <Object>[];
            _latestRows = rows;
            final pending = edits.pendingPaste;
            final pickerOptions = _pickerPath != null && _pickerCol < widget.columns.length
                ? _columnOptions(_pickerCol)
                : const <({String label, String value})>[];
            return Column(
              children: [
                if (_pickerPath != null)
                  Focus(
                    onKeyEvent: (_, event) {
                      if (event is KeyDownEvent && event.physicalKey == PhysicalKeyboardKey.escape) {
                        _closePicker();
                        return KeyEventResult.handled;
                      }
                      return KeyEventResult.ignored;
                    },
                    child: Semantics(
                      liveRegion: true,
                      container: true,
                      label: 'Подбор значения для поля ${_pickerCol < widget.columns.length ? _columnLabel(_pickerCol) : ''}',
                      child: Container(
                        key: const ValueKey('grid-picker-panel'),
                        width: double.infinity,
                        padding: const EdgeInsets.all(8),
                        decoration: BoxDecoration(
                          border: Border.all(color: afColor(context, 'focus')),
                        ),
                        child: Wrap(
                          spacing: 8,
                          runSpacing: 4,
                          crossAxisAlignment: WrapCrossAlignment.center,
                          children: [
                            Text(
                              'Подбор: ${_pickerCol < widget.columns.length ? _columnLabel(_pickerCol) : ''}',
                            ),
                            if (pickerOptions.isEmpty)
                              const Text('Подбор значений для этого поля не настроен'),
                            for (final (i, opt) in pickerOptions.indexed)
                              AfButton(
                                key: ValueKey('grid-picker-option-${opt.value}'),
                                focusNode: i == 0 ? _pickerFirstOptionFocus : null,
                                onPressed: () => _selectPickerOption(rows, opt.value),
                                child: Text(opt.label),
                              ),
                            AfButton(
                              key: const ValueKey('grid-picker-close'),
                              focusNode: _pickerCloseFocus,
                              onPressed: () => _closePicker(),
                              child: const Text('Вернуться к ячейке'),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
                if (source.savedEditor case final GridSavedEditor saved when pending == null &&
                    (saved.isHidden ||
                        saved.isDeleted ||
                        saved.isSnapshotExpired ||
                        saved.isSearchIncomplete ||
                        saved.needsRecalculation))
                  Semantics(
                    liveRegion: true,
                    container: true,
                    label: 'Состояние сохранённой правки строки',
                    child: Container(
                      key: const ValueKey('grid-row-status-panel'),
                      width: double.infinity,
                      padding: const EdgeInsets.all(8),
                      decoration: BoxDecoration(
                        border: Border.all(
                          color: afColor(
                            context,
                            saved.isDeleted ? 'status.danger' : 'focus',
                          ),
                        ),
                      ),
                      child: Wrap(
                        spacing: 8,
                        runSpacing: 4,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: [
                          Text(
                            saved.message.isNotEmpty
                                ? saved.message
                                : 'Ввод «${saved.draft}» для строки ${saved.rowId} сохранён.',
                            key: const ValueKey('grid-row-status-message'),
                          ),
                          if (saved.needsRecalculation &&
                              !saved.isHidden &&
                              !saved.isSearchIncomplete)
                            Text(
                              'Введено: ${saved.draft} · Текущее: ${saved.isDeleted ? 'удалена' : cell(saved.serverValue)}',
                              key: const ValueKey('grid-row-compare'),
                            ),
                          if (saved.isHidden || (saved.isSearchIncomplete && _filterActive))
                            AfButton(
                              key: const ValueKey('grid-clear-filter'),
                              onPressed: _forbidden
                                  ? null
                                  : () => unawaited(_clearFilterAndRestore()),
                              child: const Text('Снять фильтр'),
                            ),
                          if (saved.isSearchIncomplete)
                            AfButton(
                              key: const ValueKey('grid-continue-locate'),
                              onPressed: _forbidden
                                  ? null
                                  : () => unawaited(
                                        _locateSavedRow(
                                          startWindowIndex:
                                              _locateNextWindow ?? 0,
                                        ),
                                      ),
                              child: const Text('Продолжить поиск'),
                            ),
                          if (saved.isSnapshotExpired)
                            AfButton(
                              key: const ValueKey('grid-locate-row'),
                              onPressed: _forbidden
                                  ? null
                                  : () => unawaited(
                                        _locateSavedRow(refreshSnapshot: true),
                                      ),
                              child: const Text('Обновить снимок'),
                            )
                          else if (saved.isDeleted)
                            AfButton(
                              key: const ValueKey('grid-locate-row'),
                              onPressed: _forbidden
                                  ? null
                                  : () => unawaited(_locateSavedRow()),
                              child: const Text('Найти строку'),
                            ),
                          if (saved.needsRecalculation &&
                              !saved.isDeleted &&
                              !saved.isHidden &&
                              !saved.isSnapshotExpired &&
                              !saved.isSearchIncomplete &&
                              widget.edit != null) ...[
                            AfButton(
                              key: const ValueKey('grid-keep-draft-recalc'),
                              primary: !_forbidden && !_recalcInFlight,
                              busy: _recalcInFlight,
                              onPressed: _forbidden ||
                                      _recalcInFlight ||
                                      edits.isSubmitting
                                  ? null
                                  : () => unawaited(
                                        _applySavedDraftOnNewVersion(),
                                      ),
                              child: const Text('Пересчитать с вводом'),
                            ),
                            AfButton(
                              key: const ValueKey('grid-accept-server-row'),
                              onPressed: _recalcInFlight
                                  ? null
                                  : () {
                                      _clearEditorState();
                                      setState(() {
                                        warning = '';
                                      });
                                      focus.requestFocus();
                                    },
                              child: const Text('Принять текущее'),
                            ),
                          ],
                          AfButton(
                            key: const ValueKey('grid-discard-draft'),
                            onPressed: _recalcInFlight
                                ? null
                                : () {
                                    _clearEditorState();
                                    setState(() {
                                      editor = null;
                                      _editorRowId = null;
                                      _editorColKey = null;
                                      _editorDirty = false;
                                      draft = '';
                                      warning = '';
                                    });
                                    focus.requestFocus();
                                  },
                            child: const Text('Отменить правку'),
                          ),
                        ],
                      ),
                    ),
                  ),
                if (pending != null)
                  GridConflictPanel(
                    batch: pending,
                    busy: edits.isSubmitting,
                    correctionFocus: correctionFocus,
                    retryFocus: retryFocus,
                    choiceFocusNode: _choiceFocus,
                    onTsvChanged: (v) => edits.updatePendingTsv(v),
                    onChoice: (path, choice) {
                      setState(() {
                        edits.recordConflictChoice(path, choice);
                        warning = edits.pendingPaste?.errorSummary ?? '';
                      });
                      _focusPendingRecovery(rows);
                    },
                    onRetry: () => unawaited(_retryPending(rows)),
                    onDiscard: () {
                      setState(() {
                        edits.discardPendingPaste();
                        warning = '';
                      });
                      focus.requestFocus();
                    },
                    onFocusError: (err) =>
                        _focusPendingRecovery(rows, targetError: err),
                  )
                else if (warning.isNotEmpty)
                  Semantics(
                    liveRegion: true,
                    container: true,
                    child: Text(warning, key: const ValueKey('grid-warning')),
                  ),
                SelectionContainer.disabled(child:Focus(
                  focusNode: focus,
                  onKeyEvent: (_, event) => ready ? navigate(event, rows) : KeyEventResult.ignored,
                  child: ready ? table(window, rows) : const SizedBox.shrink(),
                )),
                if (snapshot.hasError && !_forbidden)
                  AfButton(onPressed: () => move(index), child: Text('Retry: ${snapshot.error}')),
                Row(
                  children: [
                    AfButton(
                      onPressed: index > 0 ? () => move(index - 1) : null,
                      child: const Text('Previous'),
                    ),
                    Expanded(
                      child: AfSlider(
                        label: 'Window ${index + 1}',
                        max: source.lastWindow.toDouble(),
                        value: index.toDouble(),
                        onChanged: source.lastWindow == 0 ? null : (v) => move(v.round()),
                      ),
                    ),
                    AfButton(
                      onPressed: ready && window['cursor'] != null ? () => move(index + 1) : null,
                      child: const Text('Next'),
                    ),
                  ],
                ),
              ],
            );
          },
        ),
      ],
    );
  }
}
