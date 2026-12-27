import 'dart:async';
import 'dart:convert';

import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:ulid/ulid.dart';

import 'ax_windowed_grid_source.dart';

final _ids = UlidFactory(monotonic: true);
String operationId() => 'cmd_${_ids.next().toString().toUpperCase()}';
String formatMoneyMinor(String minor, String currency) =>
    MoneyDto.fromJson({'minor': minor, 'currency': currency}).formatDisplay();

const int _maxPasteRows = 80;
const int _maxPasteColumns = 128;
const int _maxPasteBytes = 1048576;
final _spaceSeparators = RegExp(r'[ \u00A0\u2009\u202F]');
final _digitsOnly = RegExp(r'^[0-9]+$');
final _iso4217 = RegExp(r'^[A-Z]{3}$');

enum GridConflictChoice { pending, keepEntered, acceptCurrent }

enum GridPasteOutcomeStatus {
  applied,
  validationRejected,
  revisionConflict,
  forbidden,
  unavailable,
  unknownOutcome,
  failed,
}

final class GridPasteCellError {
  const GridPasteCellError({
    required this.rowIndex,
    required this.colIndex,
    required this.rowId,
    required this.column,
    required this.rawValue,
    required this.reason,
  });

  final int rowIndex;
  final int colIndex;
  final String rowId;
  final String column;
  final String rawValue;
  final String reason;

  String get path => '/rows/$rowId/$column';
}

final class GridPasteValidation {
  const GridPasteValidation._({
    required this.ok,
    required this.rawTsv,
    required this.normalizedTsv,
    required this.rows,
    required this.columns,
    required this.currency,
    required this.normalizedCells,
    required this.errors,
    required this.summary,
  });

  final bool ok;
  final String rawTsv;
  final String normalizedTsv;
  final List<String> rows;
  final List<String> columns;
  final String currency;
  final Map<String, String> normalizedCells;
  final List<GridPasteCellError> errors;
  final String summary;

  String? get firstErrorPath => errors.isEmpty ? null : errors.first.path;
}

final class GridRevisionConflict {
  const GridRevisionConflict({
    required this.path,
    required this.rowId,
    required this.field,
    required this.enteredValue,
    required this.currentValue,
    required this.expectedRevision,
    required this.currentRevision,
    required this.reason,
    this.choice = GridConflictChoice.pending,
  });

  final String path;
  final String rowId;
  final String field;
  final String enteredValue;
  final String currentValue;
  final String expectedRevision;
  final String currentRevision;
  final String reason;
  final GridConflictChoice choice;

  GridRevisionConflict copyWith({
    GridConflictChoice? choice,
    String? currentValue,
    String? currentRevision,
  }) => GridRevisionConflict(
    path: path,
    rowId: rowId,
    field: field,
    enteredValue: enteredValue,
    currentValue: currentValue ?? this.currentValue,
    expectedRevision: expectedRevision,
    currentRevision: currentRevision ?? this.currentRevision,
    reason: reason,
    choice: choice ?? this.choice,
  );
}

final class GridPendingPaste {
  const GridPendingPaste({
    required this.clientOpId,
    required this.rawTsv,
    required this.rows,
    required this.columns,
    required this.currency,
    required this.expectedRevisions,
    required this.enteredCells,
    required this.status,
    required this.errorSummary,
    this.errors = const [],
    this.conflicts = const [],
    this.focusPath,
    this.serverRevision,
    this.startRow = 0,
    this.startCol = 0,
    this.maxPasteRows = _maxPasteRows,
    this.appliedCount = 0,
    this.pinnedWatermark,
  });

  final String clientOpId;
  final String rawTsv;
  final List<String> rows;
  final List<String> columns;
  final String currency;
  final Map<String, String> expectedRevisions;
  final Map<String, String> enteredCells;
  final GridPasteOutcomeStatus status;
  final String errorSummary;
  final List<GridPasteCellError> errors;
  final List<GridRevisionConflict> conflicts;
  final String? focusPath;
  final String? serverRevision;
  final int startRow;
  final int startCol;
  final int maxPasteRows;
  final int appliedCount;
  final String? pinnedWatermark;

  bool get allConflictsResolved =>
      conflicts.isEmpty ||
      conflicts.every((c) => c.choice != GridConflictChoice.pending);

  GridPendingPaste copyWith({
    String? clientOpId,
    String? rawTsv,
    Map<String, String>? expectedRevisions,
    Map<String, String>? enteredCells,
    GridPasteOutcomeStatus? status,
    String? errorSummary,
    List<GridPasteCellError>? errors,
    List<GridRevisionConflict>? conflicts,
    String? focusPath,
    String? serverRevision,
    int? maxPasteRows,
    int? appliedCount,
    String? pinnedWatermark,
  }) => GridPendingPaste(
    clientOpId: clientOpId ?? this.clientOpId,
    rawTsv: rawTsv ?? this.rawTsv,
    rows: rows,
    columns: columns,
    currency: currency,
    expectedRevisions: expectedRevisions ?? this.expectedRevisions,
    enteredCells: enteredCells ?? this.enteredCells,
    status: status ?? this.status,
    errorSummary: errorSummary ?? this.errorSummary,
    errors: errors ?? this.errors,
    conflicts: conflicts ?? this.conflicts,
    focusPath: focusPath ?? this.focusPath,
    serverRevision: serverRevision ?? this.serverRevision,
    startRow: startRow,
    startCol: startCol,
    maxPasteRows: maxPasteRows ?? this.maxPasteRows,
    appliedCount: appliedCount ?? this.appliedCount,
    pinnedWatermark: pinnedWatermark ?? this.pinnedWatermark,
  );

  /// Build the reconciled TSV using user-selected conflict resolutions without `double`.
  String buildReconciledTsv() {
    if (conflicts.isEmpty) return rawTsv;
    final byPath = {for (final c in conflicts) c.path: c};
    final outRows = <String>[];
    for (final rowId in rows) {
      final outCols = <String>[];
      for (final col in columns) {
        final path = '/rows/$rowId/$col';
        final conflict = byPath[path];
        if (conflict != null &&
            conflict.choice == GridConflictChoice.acceptCurrent) {
          outCols.add(conflict.currentValue);
        } else {
          outCols.add(enteredCells[path] ?? '');
        }
      }
      outRows.add(outCols.join('\t'));
    }
    return outRows.join('\n');
  }

  /// Target row revisions to send on retry: agreed server revisions when resolving conflicts.
  Map<String, String> agreedRevisions(Map<String, String> knownRevisions) {
    final result = <String, String>{...expectedRevisions};
    for (final rowId in rows) {
      final known = knownRevisions[rowId];
      if (known != null && known.isNotEmpty) result[rowId] = known;
    }
    for (final c in conflicts) {
      if (c.currentRevision.isNotEmpty) result[c.rowId] = c.currentRevision;
    }
    if (serverRevision != null && serverRevision!.isNotEmpty) {
      for (final rowId in rows) {
        if (!result.containsKey(rowId)) result[rowId] = serverRevision!;
      }
    }
    return result;
  }
}

final class GridEditException implements Exception {
  const GridEditException(
    this.message, {
    this.status = 0,
    this.code = '',
    this.currentRevision,
    this.currentValues,
    this.errors = const [],
    this.appliedCount,
  });

  final int status;
  final String code;
  final String message;
  final String? currentRevision;
  final Map<String, Object?>? currentValues;
  final List<GridPasteCellError> errors;
  final int? appliedCount;

  static GridEditException fromObject(Object error) {
    if (error is GridEditException) return error;
    if (error is TimeoutException) {
      return const GridEditException(
        'Ответ не получен. Проверяем результат без повторной записи.',
        code: 'aifina.studio.unknown_outcome',
      );
    }
    if (error is ProblemDetails) {
      final raw = error.rawBody;
      final parsedErrors = _parsePasteErrors(
        raw,
        fallbackDetail: error.detail,
      );
      final currentRevision = _stringOrNull(
        raw['currentRevision'] ?? raw['revision'],
      );
      final rawValues = raw['currentValues'];
      final currentValues = rawValues is Json ? rawValues : null;
      final applied = _intOrNull(raw['appliedRows'] ?? raw['applied']);
      return GridEditException(
        error.detail.isNotEmpty
            ? error.detail
            : _defaultMessageForStatus(error.status),
        status: error.status,
        code: error.code,
        currentRevision: currentRevision,
        currentValues: currentValues,
        errors: parsedErrors,
        appliedCount: applied,
      );
    }
    if (error is Json) {
      final nested = error['problem'] is Json ? error['problem'] as Json : error;
      final status = error['status'] is int
          ? error['status'] as int
          : nested['status'] is int
          ? nested['status'] as int
          : 0;
      final code = error['code'] is String
          ? error['code'] as String
          : nested['code'] is String
          ? nested['code'] as String
          : '';
      final detail = nested['detail'] is String
          ? nested['detail'] as String
          : error['detail'] is String
          ? error['detail'] as String
          : error['message'] is String
          ? error['message'] as String
          : '';
      final currentRevision = _stringOrNull(
        error['currentRevision'] ?? error['revision'],
      );
      final rawValues = error['currentValues'];
      final currentValues = rawValues is Json ? rawValues : null;
      final applied = _intOrNull(error['appliedRows'] ?? error['applied']);
      final parsedErrors = _parsePasteErrors(
        error,
        fallbackDetail: detail,
      );
      return GridEditException(
        detail.isNotEmpty ? detail : _defaultMessageForStatus(status),
        status: status,
        code: code,
        currentRevision: currentRevision,
        currentValues: currentValues,
        errors: parsedErrors,
        appliedCount: applied,
      );
    }
    final text = error.toString();
    final lower = text.toLowerCase();
    if (lower.contains('unknown_outcome') || lower.contains('timeout')) {
      return const GridEditException(
        'Ответ не получен. Проверяем результат без повторной записи.',
        code: 'aifina.studio.unknown_outcome',
      );
    }
    return GridEditException(text);
  }

  static List<GridPasteCellError> _parsePasteErrors(
    Json raw, {
    required String fallbackDetail,
  }) {
    final parsedErrors = <GridPasteCellError>[];
    final rawErrors = raw['errors'];
    if (rawErrors is List<Object?>) {
      for (final entry in rawErrors) {
        if (entry is Json) {
          final rowIndex = entry['rowIndex'] is int ? entry['rowIndex'] as int : 0;
          final colIndex = entry['colIndex'] is int ? entry['colIndex'] as int : 0;
          final rowId = entry['rowId'] is String ? entry['rowId'] as String : '';
          final column = entry['column'] is String ? entry['column'] as String : '';
          final rawValue =
              entry['rawValue'] is String ? entry['rawValue'] as String : '';
          final reason = entry['reason'] is String
              ? entry['reason'] as String
              : fallbackDetail;
          parsedErrors.add(
            GridPasteCellError(
              rowIndex: rowIndex,
              colIndex: colIndex,
              rowId: rowId,
              column: column,
              rawValue: rawValue,
              reason: reason,
            ),
          );
        }
      }
      return parsedErrors;
    }
    // Live T07 `PasteRejection` reports 1-based rowIndex/columnIndex and rawCell.
    final oneBasedRow = _intOrNull(raw['rowIndex']);
    final column = raw['column'] is String ? raw['column'] as String : '';
    if (oneBasedRow != null && oneBasedRow >= 1 && column.isNotEmpty) {
      final oneBasedCol = _intOrNull(raw['columnIndex']) ?? 1;
      final rowId = raw['rowId'] is String ? raw['rowId'] as String : '';
      final rawCell = raw['rawCell'] is String ? raw['rawCell'] as String : '';
      parsedErrors.add(
        GridPasteCellError(
          rowIndex: oneBasedRow - 1,
          colIndex: oneBasedCol >= 1 ? oneBasedCol - 1 : 0,
          rowId: rowId,
          column: column,
          rawValue: rawCell,
          reason: fallbackDetail,
        ),
      );
    }
    return parsedErrors;
  }

  static int? _intOrNull(Object? value) => switch (value) {
    int i => i,
    num n when n == n.toInt() => n.toInt(),
    _ => null,
  };

  static String _defaultMessageForStatus(int status) => switch (status) {
    409 => 'Версия строки изменилась. Выберите значение.',
    403 || 401 => 'Недостаточно прав для операции.',
    503 => 'Сервис временно недоступен. Правка сохранена — повторите попытку.',
    422 => 'Проверьте диапазон и числа.',
    _ => status > 0 ? 'Ошибка запроса (HTTP $status).' : 'Не удалось выполнить правку.',
  };

  @override
  String toString() => message;
}

String? _stringOrNull(Object? value) => switch (value) {
  String s when s.isNotEmpty => s,
  int i => i.toString(),
  _ => null,
};

String _plainDecimalFromJson(Object? value) {
  if (value == null) return '';
  if (value is String) return value;
  if (value is Json) {
    if (value['text'] case final String text) return text;
    try {
      final money = MoneyDto.fromJson(value);
      final scale = iso4217MinorDigits(money.currency);
      final negative = money.minorString.startsWith('-');
      final digits = negative ? money.minorString.substring(1) : money.minorString;
      if (scale == 0) return negative ? '-$digits' : digits;
      final padded = digits.padLeft(scale + 1, '0');
      final whole = padded.substring(0, padded.length - scale);
      final frac = padded.substring(padded.length - scale);
      return '${negative ? '-' : ''}$whole.$frac';
    } catch (_) {
      return '';
    }
  }
  return '';
}

String _displayValueFromJson(Object? value) {
  if (value == null) return '';
  if (value is String) return value;
  if (value is Json) {
    if (value['text'] case final String text) return text;
    try {
      return MoneyDto.fromJson(value).formatDisplay();
    } catch (_) {
      return value.toString();
    }
  }
  return value.toString();
}

/// Format a server value for display next to entered input without throwing on untyped fields.
String formatGridServerValue(String value, String currency) {
  if (value.isEmpty) return '—';
  final normalized = value.replaceAll(_spaceSeparators, '').replaceAll(',', '.');
  try {
    final scale = iso4217MinorDigits(currency);
    final negative = normalized.startsWith('-');
    final unsigned = negative || normalized.startsWith('+')
        ? normalized.substring(1)
        : normalized;
    final parts = unsigned.split('.');
    if (parts.length <= 2 &&
        _digitsOnly.hasMatch(parts[0]) &&
        (parts.length == 1 || _digitsOnly.hasMatch(parts[1])) &&
        (parts.length == 1 || parts[1].length <= scale)) {
      final frac = (parts.length == 2 ? parts[1] : '').padRight(scale, '0');
      final raw = '${negative ? '-' : ''}${parts[0]}$frac'.replaceFirstMapped(
        RegExp(r'^(-?)0+(\d)'),
        (m) => '${m.group(1)}${m.group(2)}',
      );
      return formatMoneyMinor(raw == '-0' ? '0' : raw, currency);
    }
  } catch (_) {
    // Keep raw text when not a strict decimal.
  }
  return value;
}

/// Returns exact UTF-16 `[start, end)` offsets for cell `(rowIndex, colIndex)` in a raw TSV string.
({int start, int end})? locatePasteCellSpan(
  String rawTsv,
  int rowIndex,
  int colIndex,
) {
  if (rowIndex < 0 || colIndex < 0) return null;
  var rowStart = 0;
  var curRow = 0;
  final len = rawTsv.length;
  while (curRow < rowIndex) {
    final nl = rawTsv.indexOf('\n', rowStart);
    if (nl < 0) return null;
    rowStart = nl + 1;
    curRow++;
  }
  var rowEnd = rawTsv.indexOf('\n', rowStart);
  if (rowEnd < 0) rowEnd = len;
  final contentEnd =
      (rowEnd > rowStart && rawTsv.codeUnitAt(rowEnd - 1) == 0x0D)
          ? rowEnd - 1
          : rowEnd;
  var cellStart = rowStart;
  var curCol = 0;
  while (curCol < colIndex) {
    final tab = rawTsv.indexOf('\t', cellStart);
    if (tab < 0 || tab >= contentEnd) return null;
    cellStart = tab + 1;
    curCol++;
  }
  var cellEnd = rawTsv.indexOf('\t', cellStart);
  if (cellEnd < 0 || cellEnd > contentEnd) cellEnd = contentEnd;
  return (start: cellStart, end: cellEnd);
}

/// Replaces exactly one TSV cell while leaving every other cell and line ending untouched.
String replacePasteCell(
  String rawTsv,
  int rowIndex,
  int colIndex,
  String newValue,
) {
  final span = locatePasteCellSpan(rawTsv, rowIndex, colIndex);
  if (span == null) return rawTsv;
  return rawTsv.replaceRange(span.start, span.end, newValue);
}

/// Validates every cell in a pasted TSV rectangle using Rust `paste_spreadsheet` rules (0 `double`).
GridPasteValidation validatePasteRange(
  String raw,
  List<String> rows,
  List<String> columns,
  String currency, {
  int maxRows = _maxPasteRows,
}) {
  GridPasteValidation fail(
    String summary, [
    List<GridPasteCellError> errors = const [],
  ]) => GridPasteValidation._(
    ok: false,
    rawTsv: raw,
    normalizedTsv: '',
    rows: rows,
    columns: columns,
    currency: currency,
    normalizedCells: const {},
    errors: errors,
    summary: summary,
  );

  if (utf8.encode(raw).length > _maxPasteBytes) {
    return fail('Слишком большой диапазон (превышен лимит 1 МБ). Применено 0, вставка не применена.');
  }
  if (!_iso4217.hasMatch(currency)) {
    return fail('Некорректный код валюты «$currency». Применено 0, вставка не применена.');
  }
  final normalizedRaw = raw.replaceFirst('\uFEFF', '').replaceAll('\r\n', '\n').replaceAll('\r', '\n').replaceFirst(RegExp(r'\n$'), '');
  final lines = normalizedRaw.split('\n');
  final matrix = lines.map((line) => line.split('\t')).toList(growable: false);
  final width = matrix.isEmpty ? 0 : matrix.first.length;
  if (lines.isEmpty ||
      normalizedRaw.isEmpty ||
      width == 0 ||
      width > _maxPasteColumns ||
      matrix.any((r) => r.length != width)) {
    return fail('Ожидается прямоугольник до $maxRows × $_maxPasteColumns. Применено 0, вставка не применена.');
  }
  if (lines.length > maxRows) {
    return fail(
      'Вставка остановлена: размер диапазона ${lines.length} строк превышает лимит текущей версии ($maxRows строк). Применено 0, буфер сохранён для правки.',
    );
  }
  if (lines.length > rows.length || width > columns.length) {
    return fail('Диапазон выходит за редактируемую область. Применено 0, буфер сохранён.');
  }

  final scale = iso4217MinorDigits(currency);
  final targetRows = rows.sublist(0, lines.length);
  final targetCols = columns.sublist(0, width);
  final errors = <GridPasteCellError>[];
  final normalizedCells = <String, String>{};
  final normalizedLines = <String>[];

  for (var r = 0; r < matrix.length; r++) {
    final normRow = <String>[];
    for (var c = 0; c < matrix[r].length; c++) {
      final rawCell = matrix[r][c];
      final cleaned = rawCell
          .trim()
          .replaceFirstMapped(
            RegExp(r'^"([^"]*)"$'),
            (m) => m.group(1)!,
          )
          .replaceAll('\u2212', '-');
      final reason = _validateDecimalCell(cleaned, scale);
      if (reason != null) {
        errors.add(
          GridPasteCellError(
            rowIndex: r,
            colIndex: c,
            rowId: targetRows[r],
            column: targetCols[c],
            rawValue: rawCell,
            reason: reason,
          ),
        );
        normRow.add(rawCell);
      } else {
        final norm = cleaned.replaceAll(_spaceSeparators, '').replaceAll(',', '.');
        normRow.add(norm);
        normalizedCells['/rows/${targetRows[r]}/${targetCols[c]}'] = norm;
      }
    }
    normalizedLines.add(normRow.join('\t'));
  }

  if (errors.isNotEmpty) {
    final first = errors.first;
    return fail(
      'Вставка отменена целиком: ошибка в строке ${first.rowIndex + 1}, колонка ${first.column} («${first.rawValue}»). Применено 0, частичные изменения не применены.',
      errors,
    );
  }

  return GridPasteValidation._(
    ok: true,
    rawTsv: raw,
    normalizedTsv: normalizedLines.join('\n'),
    rows: targetRows,
    columns: targetCols,
    currency: currency,
    normalizedCells: normalizedCells,
    errors: const [],
    summary: '',
  );
}

String? _validateDecimalCell(String value, int scale) {
  if (value.isEmpty) return 'Пустое значение';
  final unsigned = (value.startsWith('+') || value.startsWith('-'))
      ? value.substring(1)
      : value;
  if (unsigned.isEmpty) return 'Отсутствуют цифры';
  final sepMatch = RegExp(r'[.,]').allMatches(unsigned).toList(growable: false);
  if (sepMatch.length > 1) return 'Несколько разделителей дробной части';
  final whole = sepMatch.isEmpty
      ? unsigned
      : unsigned.substring(0, sepMatch.first.start);
  final fraction = sepMatch.isEmpty
      ? ''
      : unsigned.substring(sepMatch.first.end);
  if (_spaceSeparators.hasMatch(fraction)) {
    return 'Пробелы в дробной части недопустимы';
  }
  if (_spaceSeparators.hasMatch(whole)) {
    final groups = whole.split(_spaceSeparators);
    for (var i = 0; i < groups.length; i++) {
      final g = groups[i];
      final validLen = i == 0 ? (g.isNotEmpty && g.length <= 3) : g.length == 3;
      if (!validLen || !_digitsOnly.hasMatch(g)) {
        return 'Неверная группировка разрядов';
      }
    }
  } else if (!_digitsOnly.hasMatch(whole)) {
    return 'Ожидается десятичное число';
  }
  if (fraction.isNotEmpty && !_digitsOnly.hasMatch(fraction)) {
    return 'Неверная дробная часть';
  }
  if (sepMatch.isNotEmpty && fraction.isEmpty) {
    return 'Отсутствуют цифры после разделителя';
  }
  if (fraction.length > scale) {
    return 'Слишком много знаков после запятой (макс. $scale)';
  }
  return null;
}

/// Track each cell independently of the editor that currently owns focus.
/// Holds row revisions, failed/conflicted paste batches, and `unknown_outcome`
/// outside any ephemeral cell widget so scroll, eviction, and resize never drop drafts.
class GridEditSession {
  final pendingFieldSeq = <String, int>{}, applied = <String, int>{};
  final values = <String, Json>{};
  final rowRevisions = <String, String>{};
  final pendingDrafts = <String, String>{};
  final _appliedOps = <String>{};
  String? focusAnchor;
  String? lastErrorFocusPath;
  GridPendingPaste? pendingPaste;
  GridSavedEditor? savedEditor;
  String? selectedRowId;
  String? selectedColKey;
  String? savedEditorScope;
  int? locateNextWindow;
  bool isSubmitting = false;
  int _seq = 0;
  int _contextGen = 0;

  bool get hasPendingWork =>
      pendingPaste != null || pendingDrafts.isNotEmpty || savedEditor != null;

  void typing(String path) {
    focusAnchor = path;
    pendingFieldSeq[path] = ++_seq;
  }

  /// Record server row revisions observed from a window fetch without wiping drafts.
  void recordRows(List<Json> rows, {String? windowRevision}) {
    for (final entry in rows) {
      final rowId =
          ((entry['key'] as Json?)?['ulid'] ?? entry['rowId']) as String?;
      if (rowId == null || rowId.isEmpty) continue;
      final rev = _stringOrNull(
        entry['revision'] ?? entry['rowVersion'] ?? windowRevision,
      );
      if (rev != null) rowRevisions[rowId] = rev;
    }
  }

  void recordConflictChoice(String path, GridConflictChoice choice) {
    final batch = pendingPaste;
    if (batch == null) return;
    final updated = [
      for (final c in batch.conflicts)
        c.path == path ? c.copyWith(choice: choice) : c,
    ];
    final pendingPaths = updated
        .where((c) => c.choice == GridConflictChoice.pending)
        .map((c) => c.path);
    final nextPending = pendingPaths.isEmpty ? null : pendingPaths.first;
    pendingPaste = batch.copyWith(
      conflicts: updated,
      focusPath: nextPending ?? path,
    );
    lastErrorFocusPath = pendingPaste?.focusPath;
  }

  void updatePendingTsv(String rawTsv) {
    final batch = pendingPaste;
    if (batch == null) return;
    pendingPaste = batch.copyWith(rawTsv: rawTsv);
  }

  void discardPendingPaste() {
    pendingPaste = null;
    lastErrorFocusPath = null;
  }

  /// Preserve a rejected paste buffer before any backend call (e.g. legacy 80-row limit or range error).
  void captureLocalPasteRejection({
    required String rawTsv,
    required List<String> rows,
    required List<String> columns,
    required String currency,
    required String summary,
    List<GridPasteCellError> errors = const [],
    int startRow = 0,
    int startCol = 0,
    int maxPasteRows = _maxPasteRows,
    String? pinnedWatermark,
  }) {
    final boundRevisions = <String, String>{
      for (final r in rows)
        if (rowRevisions.containsKey(r)) r: rowRevisions[r]!,
    };
    final focusPath = errors.isEmpty ? null : errors.first.path;
    pendingPaste = GridPendingPaste(
      clientOpId: operationId(),
      rawTsv: rawTsv,
      rows: List<String>.of(rows),
      columns: List<String>.of(columns),
      currency: currency,
      expectedRevisions: boundRevisions,
      enteredCells: const {},
      status: GridPasteOutcomeStatus.validationRejected,
      errorSummary: summary,
      errors: errors,
      focusPath: focusPath,
      startRow: startRow,
      startCol: startCol,
      maxPasteRows: maxPasteRows,
      appliedCount: 0,
      pinnedWatermark: pinnedWatermark,
    );
    lastErrorFocusPath = focusPath;
  }

  /// Dispatch a typed reference selection (`{ rowId, field, value: { ref, label } }`)
  /// matching the live backend contract (`analytics.rs` `field_kind == "ref"`).
  Future<({GridPasteOutcomeStatus status, String message})> commitRefSelection(
    GridCall send, {
    required String rowId,
    required String field,
    required String refId,
    required String refLabel,
    String? expectedRevision,
  }) async {
    final id = operationId();
    final targetPath = '/rows/$rowId/$field';
    final issued = ++_seq;
    final startContextGen = _contextGen;
    pendingFieldSeq[targetPath] = issued;
    isSubmitting = true;
    try {
      final rev = expectedRevision ?? rowRevisions[rowId];
      final request = <String, Object?>{
        'clientOpId': id,
        'rowId': rowId,
        'field': field,
        'value': <String, Object?>{'ref': refId, 'label': refLabel},
        if (rev != null && rev.isNotEmpty) 'expectedRevision': rev,
      };
      final reply = await send(request);
      if (_contextGen != startContextGen) {
        return (status: GridPasteOutcomeStatus.failed, message: 'Контекст изменился');
      }
      final replyStatus = reply['status'] is int ? reply['status'] as int : 0;
      if (replyStatus >= 400 && reply['ackClientOpId'] == null) {
        throw GridEditException.fromObject(reply);
      }
      if (reply['ackClientOpId'] != id) {
        throw const FormatException('Unexpected acknowledgement');
      }
      final patches =
          (reply['patch'] as List<Object?>? ?? const []).cast<Json>();
      for (final patch in patches) {
        final patchPath = patch['path'] as String?;
        final patchVal = patch['value'];
        if (patchPath == null || patchVal is! Json) continue;
        if ((pendingFieldSeq[patchPath] ?? 0) > issued ||
            (applied[patchPath] ?? 0) > issued) {
          continue;
        }
        if (pendingFieldSeq[patchPath] == issued) {
          pendingFieldSeq.remove(patchPath);
        }
        if (focusAnchor != patchPath) {
          values[patchPath] = patchVal;
          applied[patchPath] = issued;
          pendingDrafts.remove(patchPath);
        }
      }
      _recordReplyRevisions([rowId], reply);
      _rememberAppliedOp(id);
      return (status: GridPasteOutcomeStatus.applied, message: '');
    } on FormatException catch (e) {
      if (pendingFieldSeq[targetPath] == issued) {
        pendingFieldSeq.remove(targetPath);
      }
      return (status: GridPasteOutcomeStatus.failed, message: e.message);
    } catch (error) {
      if (pendingFieldSeq[targetPath] == issued) {
        pendingFieldSeq.remove(targetPath);
      }
      if (_contextGen != startContextGen) {
        return (status: GridPasteOutcomeStatus.failed, message: 'Контекст изменился');
      }
      final ex = GridEditException.fromObject(error);
      if (ex.status == 403 || ex.status == 401) {
        clearServerValuesForForbidden();
        return (status: GridPasteOutcomeStatus.forbidden, message: ex.message);
      }
      if (ex.status == 409) {
        return (
          status: GridPasteOutcomeStatus.revisionConflict,
          message: ex.message,
        );
      }
      if (ex.status == 503) {
        return (
          status: GridPasteOutcomeStatus.unavailable,
          message: ex.message,
        );
      }
      if (ex.code == 'aifina.studio.unknown_outcome') {
        return (
          status: GridPasteOutcomeStatus.unknownOutcome,
          message: ex.message,
        );
      }
      return (
        status: ex.status == 422
            ? GridPasteOutcomeStatus.validationRejected
            : GridPasteOutcomeStatus.failed,
        message: ex.message,
      );
    } finally {
      if (_contextGen == startContextGen) isSubmitting = false;
    }
  }

  /// Clear server snapshots and draft scope on role/org/filter change.
  void clearForContextChange() {
    _contextGen++;
    pendingFieldSeq.clear();
    applied.clear();
    values.clear();
    rowRevisions.clear();
    pendingDrafts.clear();
    pendingPaste = null;
    savedEditor = null;
    selectedRowId = null;
    selectedColKey = null;
    savedEditorScope = null;
    locateNextWindow = null;
    focusAnchor = null;
    lastErrorFocusPath = null;
    isSubmitting = false;
  }

  /// Clear only cached server values on 403/401 while keeping isolated user draft text.
  void clearServerValuesForForbidden() {
    values.clear();
    rowRevisions.clear();
    applied.clear();
  }

  Future<GridPasteOutcomeStatus> paste(
    GridCall send,
    List<String> rows,
    List<String> fields,
    String currency,
    String text, {
    bool validate = false,
    Map<String, String>? expectedRevisions,
    String? clientOpId,
    int startRow = 0,
    int startCol = 0,
    List<GridRevisionConflict>? preserveConflicts,
    int maxPasteRows = _maxPasteRows,
    String? pinnedWatermark,
  }) async {
    final id = clientOpId ?? operationId();
    if (_appliedOps.contains(id)) return GridPasteOutcomeStatus.applied;
    final boundRevisions = <String, String>{
      for (final r in rows)
        if (expectedRevisions != null && expectedRevisions.containsKey(r))
          r: expectedRevisions[r]!
        else if (rowRevisions.containsKey(r))
          r: rowRevisions[r]!,
    };

    var tsvToSend = text;
    var enteredCells = <String, String>{};
    if (validate) {
      final check = validatePasteRange(
        text,
        rows,
        fields,
        currency,
        maxRows: maxPasteRows,
      );
      if (!check.ok) {
        pendingPaste = GridPendingPaste(
          clientOpId: id,
          rawTsv: text,
          rows: List<String>.of(rows),
          columns: List<String>.of(fields),
          currency: currency,
          expectedRevisions: boundRevisions,
          enteredCells: const {},
          status: GridPasteOutcomeStatus.validationRejected,
          errorSummary: check.summary,
          errors: check.errors,
          conflicts: preserveConflicts ?? const [],
          focusPath: check.firstErrorPath,
          startRow: startRow,
          startCol: startCol,
          maxPasteRows: maxPasteRows,
          appliedCount: 0,
          pinnedWatermark: pinnedWatermark,
        );
        lastErrorFocusPath = check.firstErrorPath;
        return GridPasteOutcomeStatus.validationRejected;
      }
      // Keep valid comma/dot formatting compatible with Rust `paste_spreadsheet`.
      tsvToSend = text;
      enteredCells = check.normalizedCells;
    } else {
      enteredCells = _rawMatrixCells(rows, fields, text);
    }

    final issued = ++_seq;
    final startContextGen = _contextGen;
    for (final r in rows) {
      for (final f in fields) {
        pendingFieldSeq['/rows/$r/$f'] = issued;
      }
    }
    isSubmitting = true;
    try {
      final request = <String, Object?>{
        'clientOpId': id,
        'kind': 'PasteTsvRange',
        'rows': rows,
        'columns': fields,
        'currency': currency,
        'tsv': tsvToSend,
        if (boundRevisions.isNotEmpty) 'expectedRevisions': boundRevisions,
        if (pinnedWatermark != null && pinnedWatermark.isNotEmpty)
          'pinnedWatermark': pinnedWatermark,
      };
      final reply = await send(request);
      if (_contextGen != startContextGen) return GridPasteOutcomeStatus.failed;
      // Treat structured HTTP error payloads returned without throwing as failures.
      final replyStatus = reply['status'] is int ? reply['status'] as int : 0;
      if (replyStatus >= 400 && reply['ackClientOpId'] == null) {
        throw GridEditException.fromObject(reply);
      }
      if (reply['ackClientOpId'] != id) {
        throw const FormatException('Unexpected acknowledgement');
      }
      final patches = (reply['patch'] as List<Object?>? ?? const []).cast<Json>();
      for (final patch in patches) {
        final path = patch['path'] as String;
        if ((pendingFieldSeq[path] ?? 0) > issued ||
            (applied[path] ?? 0) > issued) {
          continue;
        }
        if (pendingFieldSeq[path] == issued) pendingFieldSeq.remove(path);
        if (focusAnchor != path) {
          values[path] = patch['value'] as Json;
          applied[path] = issued;
          pendingDrafts.remove(path);
        }
      }
      _recordReplyRevisions(rows, reply);
      _rememberAppliedOp(id);
      pendingPaste = null;
      lastErrorFocusPath = null;
      return GridPasteOutcomeStatus.applied;
    } on FormatException {
      rethrow;
    } catch (error) {
      if (_contextGen != startContextGen) return GridPasteOutcomeStatus.failed;
      // Clear only fences created by this failed attempt so old/new edits are not masked.
      for (final r in rows) {
        for (final f in fields) {
          final path = '/rows/$r/$f';
          if (pendingFieldSeq[path] == issued) pendingFieldSeq.remove(path);
        }
      }
      final ex = GridEditException.fromObject(error);
      return _captureFailure(
        ex: ex,
        id: id,
        rawTsv: text,
        rows: rows,
        fields: fields,
        currency: currency,
        boundRevisions: boundRevisions,
        enteredCells: enteredCells,
        startRow: startRow,
        startCol: startCol,
        existingConflicts: preserveConflicts,
        maxPasteRows: maxPasteRows,
        pinnedWatermark: pinnedWatermark,
      );
    } finally {
      if (_contextGen == startContextGen) isSubmitting = false;
    }
  }

  Future<GridPasteOutcomeStatus> retryPendingPaste(GridCall send) async {
    final batch = pendingPaste;
    if (batch == null || isSubmitting) {
      return batch?.status ?? GridPasteOutcomeStatus.applied;
    }
    if (batch.status == GridPasteOutcomeStatus.revisionConflict &&
        !batch.allConflictsResolved) {
      return GridPasteOutcomeStatus.revisionConflict;
    }
    final isUnknownOutcome =
        batch.status == GridPasteOutcomeStatus.unknownOutcome;
    final isSameTransient =
        batch.status == GridPasteOutcomeStatus.unavailable;
    final tsv = batch.status == GridPasteOutcomeStatus.revisionConflict
        ? batch.buildReconciledTsv()
        : batch.rawTsv;
    final nextRevisions = batch.agreedRevisions(rowRevisions);
    final nextOpId = (isUnknownOutcome || isSameTransient)
        ? batch.clientOpId
        : operationId();
    final preserve = batch.status == GridPasteOutcomeStatus.validationRejected
        ? batch.conflicts
        : null;
    return paste(
      send,
      batch.rows,
      batch.columns,
      batch.currency,
      tsv,
      validate: true,
      expectedRevisions: nextRevisions,
      clientOpId: nextOpId,
      startRow: batch.startRow,
      startCol: batch.startCol,
      preserveConflicts: preserve,
      maxPasteRows: batch.maxPasteRows,
      pinnedWatermark: batch.pinnedWatermark,
    );
  }

  GridPasteOutcomeStatus _captureFailure({
    required GridEditException ex,
    required String id,
    required String rawTsv,
    required List<String> rows,
    required List<String> fields,
    required String currency,
    required Map<String, String> boundRevisions,
    required Map<String, String> enteredCells,
    required int startRow,
    required int startCol,
    List<GridRevisionConflict>? existingConflicts,
    int maxPasteRows = _maxPasteRows,
    String? pinnedWatermark,
  }) {
    if (ex.status == 409) {
      final prevByPath = {
        for (final c in existingConflicts ?? const <GridRevisionConflict>[])
          c.path: c,
      };
      final currentRev = ex.currentRevision ?? '';
      if (currentRev.isNotEmpty) {
        for (final rowId in rows) {
          rowRevisions[rowId] = currentRev;
        }
      }
      final conflicts = <GridRevisionConflict>[];
      for (final entry in enteredCells.entries) {
        final path = entry.key;
        final parts = path.split('/');
        final rowId = parts.length >= 3 ? parts[2] : '';
        final field = parts.length >= 4 ? parts[3] : '';
        final serverRaw = ex.currentValues?[path] ??
            ex.currentValues?['$rowId:$field'] ??
            values[path];
        final currentPlain = _plainDecimalFromJson(serverRaw);
        final currentDisp = _displayValueFromJson(serverRaw);
        final expectedRev = boundRevisions[rowId] ?? rowRevisions[rowId] ?? '—';
        final serverRev = currentRev.isNotEmpty
            ? currentRev
            : (rowRevisions[rowId] ?? 'новая');
        final prevChoice = prevByPath[path]?.choice ?? GridConflictChoice.pending;
        conflicts.add(
          GridRevisionConflict(
            path: path,
            rowId: rowId,
            field: field,
            enteredValue: entry.value,
            currentValue: currentPlain.isNotEmpty ? currentPlain : currentDisp,
            expectedRevision: expectedRev,
            currentRevision: serverRev,
            choice: prevChoice,
            reason:
                'Ревизия изменилась ($expectedRev → $serverRev). Выберите версию значения.',
          ),
        );
      }
      final pendingPaths = conflicts
          .where((c) => c.choice == GridConflictChoice.pending)
          .map((c) => c.path);
      final firstFocus = pendingPaths.isNotEmpty
          ? pendingPaths.first
          : (conflicts.isEmpty ? null : conflicts.first.path);
      pendingPaste = GridPendingPaste(
        clientOpId: id,
        rawTsv: rawTsv,
        rows: List<String>.of(rows),
        columns: List<String>.of(fields),
        currency: currency,
        expectedRevisions: boundRevisions,
        enteredCells: enteredCells,
        status: GridPasteOutcomeStatus.revisionConflict,
        errorSummary: ex.message,
        conflicts: conflicts,
        focusPath: firstFocus,
        serverRevision: currentRev.isEmpty ? null : currentRev,
        startRow: startRow,
        startCol: startCol,
        maxPasteRows: maxPasteRows,
        appliedCount: ex.appliedCount ?? 0,
        pinnedWatermark: pinnedWatermark,
      );
      lastErrorFocusPath = firstFocus;
      return GridPasteOutcomeStatus.revisionConflict;
    }

    if (ex.status == 403 || ex.status == 401) {
      clearServerValuesForForbidden();
      pendingPaste = GridPendingPaste(
        clientOpId: id,
        rawTsv: rawTsv,
        rows: List<String>.of(rows),
        columns: List<String>.of(fields),
        currency: currency,
        expectedRevisions: boundRevisions,
        enteredCells: enteredCells,
        status: GridPasteOutcomeStatus.forbidden,
        errorSummary: ex.message,
        focusPath: enteredCells.isEmpty ? null : enteredCells.keys.first,
        startRow: startRow,
        startCol: startCol,
        maxPasteRows: maxPasteRows,
        appliedCount: ex.appliedCount ?? 0,
        pinnedWatermark: pinnedWatermark,
      );
      lastErrorFocusPath = pendingPaste?.focusPath;
      return GridPasteOutcomeStatus.forbidden;
    }

    if (ex.status == 503) {
      pendingPaste = GridPendingPaste(
        clientOpId: id,
        rawTsv: rawTsv,
        rows: List<String>.of(rows),
        columns: List<String>.of(fields),
        currency: currency,
        expectedRevisions: boundRevisions,
        enteredCells: enteredCells,
        status: GridPasteOutcomeStatus.unavailable,
        errorSummary: ex.message,
        focusPath: enteredCells.isEmpty ? null : enteredCells.keys.first,
        startRow: startRow,
        startCol: startCol,
        maxPasteRows: maxPasteRows,
        appliedCount: ex.appliedCount ?? 0,
        pinnedWatermark: pinnedWatermark,
      );
      lastErrorFocusPath = pendingPaste?.focusPath;
      return GridPasteOutcomeStatus.unavailable;
    }

    if (ex.code == 'aifina.studio.unknown_outcome') {
      pendingPaste = GridPendingPaste(
        clientOpId: id,
        rawTsv: rawTsv,
        rows: List<String>.of(rows),
        columns: List<String>.of(fields),
        currency: currency,
        expectedRevisions: boundRevisions,
        enteredCells: enteredCells,
        status: GridPasteOutcomeStatus.unknownOutcome,
        errorSummary: ex.message,
        focusPath: enteredCells.isEmpty ? null : enteredCells.keys.first,
        startRow: startRow,
        startCol: startCol,
        maxPasteRows: maxPasteRows,
        appliedCount: ex.appliedCount ?? 0,
        pinnedWatermark: pinnedWatermark,
      );
      lastErrorFocusPath = pendingPaste?.focusPath;
      return GridPasteOutcomeStatus.unknownOutcome;
    }

    final status = ex.status == 422
        ? GridPasteOutcomeStatus.validationRejected
        : GridPasteOutcomeStatus.failed;
    final errorFocus = ex.errors.isNotEmpty
        ? ex.errors.first.path
        : enteredCells.keys.firstOrNull;
    pendingPaste = GridPendingPaste(
      clientOpId: id,
      rawTsv: rawTsv,
      rows: List<String>.of(rows),
      columns: List<String>.of(fields),
      currency: currency,
      expectedRevisions: boundRevisions,
      enteredCells: enteredCells,
      status: status,
      errorSummary: ex.message,
      errors: ex.errors,
      focusPath: errorFocus,
      startRow: startRow,
      startCol: startCol,
      maxPasteRows: maxPasteRows,
      appliedCount: ex.appliedCount ?? 0,
      pinnedWatermark: pinnedWatermark,
    );
    lastErrorFocusPath = pendingPaste?.focusPath;
    return status;
  }

  void _recordReplyRevisions(List<String> rows, Json reply) {
    final byRow = reply['rowRevisions'];
    if (byRow is Json) {
      for (final entry in byRow.entries) {
        final rev = _stringOrNull(entry.value);
        if (rev != null) rowRevisions[entry.key] = rev;
      }
      return;
    }
    final rev = _stringOrNull(reply['revision'] ?? reply['currentRevision']);
    if (rev != null) {
      for (final rowId in rows) {
        rowRevisions[rowId] = rev;
      }
    }
  }

  void _rememberAppliedOp(String id) {
    _appliedOps.add(id);
    if (_appliedOps.length > 256) _appliedOps.remove(_appliedOps.first);
  }

  Map<String, String> _rawMatrixCells(
    List<String> rows,
    List<String> fields,
    String text,
  ) {
    final out = <String, String>{};
    final lines = text.replaceAll('\r\n', '\n').split('\n');
    for (var r = 0; r < lines.length && r < rows.length; r++) {
      final cells = lines[r].split('\t');
      for (var c = 0; c < cells.length && c < fields.length; c++) {
        out['/rows/${rows[r]}/${fields[c]}'] = cells[c];
      }
    }
    return out;
  }
}

class UiDirectiveRegistry {
  final _seen = <String>{};
  Future<void> deliver(
    Json directive,
    void Function(String) focus,
    GridCall ack,
  ) async {
    final id = directive['id'] as String;
    if (directive['kind'] != 'focus') {
      throw const FormatException('Unsupported directive');
    }
    if (!_seen.contains(id)) {
      focus(directive['target'] as String);
      _seen.add(id);
      if (_seen.length > 256) _seen.remove(_seen.first);
    }
    final op = operationId();
    final receipt = await ack({
      'clientOpId': op,
      'kind': 'AckDirective',
      'directiveId': id,
    });
    if (receipt['ackClientOpId'] != op) {
      throw const FormatException('Unexpected directive acknowledgement');
    }
  }
}
