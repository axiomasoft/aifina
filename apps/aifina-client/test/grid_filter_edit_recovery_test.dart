import 'dart:async';

import 'package:aifina_client/src/grid/ax_data_grid.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:aifina_contracts/aifina_contracts.dart' show ProblemDetails;
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _docARow1 = 'jln_01J00000000000000000000A01';
const _docARow2 = 'jln_01J00000000000000000000A02';
const _docBRow1 = 'jln_01J00000000000000000000B01';
const _docBRow2 = 'jln_01J00000000000000000000B02';

// Strict Rust `GridFilters` shape (bookCode, currency, period, accountId — NO orgId on wire).
const _docAFilters = <String, Object?>{
  'accountId': 'acc_01J00000000000000000000051',
  'bookCode': 'MGMT',
  'currency': 'RUB',
  'period': {'start': '2026-03-01', 'end': '2026-03-31'},
};

const _docBFilters = <String, Object?>{
  'accountId': 'acc_01J00000000000000000000052',
  'bookCode': 'MGMT',
  'currency': 'RUB',
  'period': {'start': '2026-03-01', 'end': '2026-03-31'},
};

const _columns = <Json>[
  {'key': 'amount', 'title': 'Сумма', 'editable': true},
  {'key': 'note', 'title': 'Пояснение', 'editable': false},
];

Json _money(String minor, [String currency = 'RUB']) => {
  'minor': minor,
  'currency': currency,
};

// Matches live Rust `GridRow` ({ key: { sortKey, ulid }, cells }) — no synthetic `revision` field.
Json _wireRow(String id, String sortKey, String minor, String note) => {
  'key': {'sortKey': sortKey, 'ulid': id},
  'cells': {
    'amount': _money(minor),
    'note': {'text': note},
  },
};

// New-protocol row that also includes an explicit row revision.
Json _versionedRow(String id, String sortKey, String minor, String note, String revision) => {
  'key': {'sortKey': sortKey, 'ulid': id},
  'revision': revision,
  'cells': {
    'amount': _money(minor),
    'note': {'text': note},
  },
};

Json _win(
  int epoch,
  List<Json> rows, {
  String watermark = '7',
  Json? cursor,
}) => {
  'queryEpoch': epoch,
  'pinnedWatermark': watermark,
  'pinnedFooterRows': <Json>[],
  'cursor': cursor,
  'rows': rows,
};

ProblemDetails _problem(int status, String code, String detail) => ProblemDetails(
  type: 'urn:aifina:problem:$code',
  code: code,
  status: status,
  title: code,
  detail: detail,
);

void _assertStrictRustWindowRequest(Json q) {
  expect(
    q.keys.toSet(),
    equals({'cursor', 'filters', 'pinnedWatermark', 'limit', 'queryEpoch'}),
  );
  final f = q['filters'] as Json;
  expect(
    f.keys.toSet(),
    equals({'bookCode', 'currency', 'period', 'accountId'}),
    reason: 'Rust GridFilters has deny_unknown_fields and forbids orgId',
  );
  final period = f['period'] as Json;
  expect(period.keys.toSet(), equals({'start', 'end'}));
}

Widget _mountGrid({
  Key? key,
  required GridCall fetch,
  required GridCall edit,
  Json? filters,
  GridEditSession? session,
}) => AfAppRoot(
  home: AfPage(
    body: SingleChildScrollView(
      child: AxDataGrid(
        key: key,
        fetch: fetch,
        edit: edit,
        columns: _columns,
        initialFilters: filters,
        session: session,
      ),
    ),
  ),
);

Future<void> _startEditingCell(WidgetTester t, String cellText, String draft) async {
  await t.tap(find.text(cellText));
  await t.pump(const Duration(milliseconds: 400));
  await t.pumpAndSettle();
  await t.sendKeyEvent(LogicalKeyboardKey.f2);
  await t.pumpAndSettle();
  await t.enterText(find.byType(EditableText).last, draft);
  await t.pump();
}

String _filterText(WidgetTester t, String key) {
  final field = find.descendant(
    of: find.byKey(ValueKey('grid-filter-$key')),
    matching: find.byType(EditableText),
  );
  return t.widget<EditableText>(field).controller.text;
}

void main() {
  test('T13A-02: wire request strips orgId and uses strict Rust WindowRequest + GridFilters schema', () async {
    final seenRequests = <Json>[];
    final stalePrefetch = Completer<Json>();
    final stalePage = Completer<Json>();

    final source = AxWindowedGridSource((q) {
      _assertStrictRustWindowRequest(q);
      seenRequests.add(q);
      final cursor = q['cursor'] as Json?;
      if (q['queryEpoch'] == 1 && cursor == null) {
        return Future.value(
          _win(
            1,
            [_wireRow(_docARow1, '7/00000001', '10000', 'A1')],
            cursor: {'sortKey': '7/00000001', 'ulid': _docARow1},
          ),
        );
      }
      if (q['queryEpoch'] == 1 && cursor != null) return stalePrefetch.future;
      if (q['queryEpoch'] == 2) return stalePage.future;
      return Future.value(_win(q['queryEpoch'] as int, [_wireRow(_docARow1, '7/00000001', '10000', 'A1')]));
    })..reset({..._docAFilters, 'orgId': _orgA, 'search': 'local-only'});

    final active = await source.page(0);
    expect(active, isNotNull);
    expect(seenRequests.length, 1);

    // Cancel stale prefetch without affecting active window or pinned watermark.
    final pf = source.prefetch(1);
    source.cancelPending();
    stalePrefetch.complete(
      _win(1, [_wireRow(_docARow2, '8/00000002', '24000', 'A2')], watermark: '8'),
    );
    expect(await pf, isNull);
    expect(source.residentWindows, 1);
    expect(source.pinnedWatermark, '7');

    // Reset with preserved editor draft; late epoch-2 failure is dropped silently.
    source.saveEditor(
      const GridSavedEditor(
        rowId: _docARow2,
        column: 'amount',
        draft: '240,50',
        baseRevision: '7',
        dirty: true,
      ),
    );
    source.reset({..._docAFilters, 'orgId': _orgA}, preserveEditor: true);
    final oldPage = source.page(0);
    source.cancelPending();
    stalePage.completeError(StateError('obsolete epoch failure'));
    expect(await oldPage, isNull);
    expect(source.savedEditor?.rowId, _docARow2);
    expect(source.savedEditor?.draft, '240,50');
  });

  test('T13A-04: locateRowByKey distinguishes searchIncomplete (>16 windows) from deletion and resumes by cursor', () async {
    const targetWindow = 18;
    final targetId = 'jln_01J0000000000000000000T18';
    var deleted = false;
    var reordered = false;

    final source = AxWindowedGridSource((q) async {
      final epoch = q['queryEpoch'] as int;
      final cursor = q['cursor'] as Json?;
      final winIdx = cursor == null
          ? 0
          : int.parse((cursor['sortKey'] as String).split('/').last) + 1;
      final rows = <Json>[];
      final keyNum = winIdx.toString().padLeft(8, '0');
      if (!deleted && winIdx == targetWindow && !reordered) {
        rows.add(_wireRow(targetId, '7/$keyNum', '24000', 'Target'));
      } else if (!deleted && winIdx == 1 && reordered) {
        rows.add(_wireRow('jln_01J0000000000000000000N01', '7/00000001', '500', 'Neighbor'));
        rows.add(_wireRow(targetId, '7/00000002', '24000', 'TargetMoved'));
      } else {
        rows.add(_wireRow('jln_01J0000000000000000000W${winIdx.toString().padLeft(2, '0')}', '7/$keyNum', '100', 'Filler'));
      }
      final nextCursor = winIdx < 20
          ? rows.last['key'] as Json
          : null;
      return _win(epoch, rows, watermark: '7', cursor: nextCursor);
    })..reset(_docAFilters);

    source.saveEditor(
      GridSavedEditor(
        rowId: targetId,
        column: 'amount',
        draft: '240,50',
        baseRevision: '7',
        dirty: true,
      ),
    );

    // 1. Default 16-window budget stops cleanly with searchIncomplete (NOT deleted).
    final first = await source.locateRowByKey(targetId);
    expect(first.found, isFalse);
    expect(first.exhausted, isFalse);
    expect(first.reason, GridRowAbsenceReason.searchIncomplete);
    expect(first.nextWindowIndex, 16);
    expect(source.savedEditor?.isSearchIncomplete, isTrue);
    expect(source.savedEditor?.isDeleted, isFalse);
    expect(source.savedEditor?.draft, '240,50');

    // 2. Resume from nextWindowIndex finds the row at window 18.
    final resumed = await source.locateRowByKey(
      targetId,
      startWindowIndex: first.nextWindowIndex!,
    );
    expect(resumed.found, isTrue);
    expect(resumed.windowIndex, targetWindow);
    expect(resumed.exhausted, isTrue);
    expect(source.savedEditor?.reason, GridRowAbsenceReason.none);
    expect(source.savedEditor?.draft, '240,50');

    // 3. After sort reorder, row is found at its new position (index 1 on window 1).
    reordered = true;
    source.reset(_docAFilters, preserveEditor: true);
    final moved = await source.locateRowByKey(targetId);
    expect(moved.found, isTrue);
    expect(moved.windowIndex, 1);
    expect(moved.rowIndex, 1);

    // 4. After true deletion (cursor reaches null), exhaustion reports deleted.
    reordered = false;
    deleted = true;
    source.reset(_docAFilters, preserveEditor: true);
    final missing = await source.locateRowByKey(targetId, maxWindows: 32);
    expect(missing.found, isFalse);
    expect(missing.exhausted, isTrue);
    expect(missing.reason, GridRowAbsenceReason.deleted);
    expect(source.savedEditor?.isDeleted, isTrue);
  });

  test('T13A-03: real ProblemDetails 422 snapshot mismatch/changed triggers snapshotExpired', () async {
    final source = AxWindowedGridSource((q) async {
      final cursor = q['cursor'] as Json?;
      if (cursor == null) {
        return _win(
          1,
          [_wireRow(_docARow1, '7/00000001', '10000', 'A1')],
          cursor: {'sortKey': '7/00000001', 'ulid': _docARow1},
        );
      }
      throw _problem(422, 'aifina.studio.invalid_session', 'snapshot mismatch');
    })..reset(_docAFilters);

    source.saveEditor(
      const GridSavedEditor(
        rowId: _docARow2,
        column: 'amount',
        draft: '240,50',
        baseRevision: '7',
        dirty: true,
      ),
    );
    final res = await source.locateRowByKey(_docARow2);
    expect(res.found, isFalse);
    expect(res.reason, GridRowAbsenceReason.snapshotExpired);
    expect(res.snapshotChanged, isTrue);
    expect(source.savedEditor?.isSnapshotExpired, isTrue);
    expect(source.savedEditor?.draft, '240,50');
  });

  testWidgets('T13A-01 & T13A-03 & O18: default entry (initialFilters: null), filter restore, stale reply, real 422 expiry, and explicit recalc', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final editCalls = <Json>[];
    var step = 'initial';
    Completer<Json>? staleGroupReply;

    await t.pumpWidget(
      _mountGrid(
        filters: null, // Default production entry (lib/main.dart) has NO initialFilters.
        fetch: (q) {
          _assertStrictRustWindowRequest(q);
          final epoch = q['queryEpoch'] as int;
          if (step == 'initial') {
            return Future.value(
              _win(epoch, [
                _wireRow(_docARow1, '7/00000001', '10000', 'A1'),
                _wireRow(_docARow2, '7/00000002', '24000', 'A2'),
              ]),
            );
          }
          if (step == 'filtered_out') {
            return Future.value(
              _win(epoch, [_wireRow(_docARow1, '7/00000001', '10000', 'A1')]),
            );
          }
          if (step == 'stale_pending') {
            staleGroupReply = Completer<Json>();
            return staleGroupReply!.future;
          }
          if (step == 'expired_422') {
            throw _problem(422, 'aifina.studio.invalid_session', 'snapshot changed');
          }
          return Future.value(
            _win(
              epoch,
              [
                _wireRow(_docARow1, '8/00000001', '10000', 'A1'),
                _wireRow(_docARow2, '8/00000002', '26000', 'A2'),
              ],
              watermark: '8',
            ),
          );
        },
        edit: (q) async {
          editCalls.add(q);
          return {
            'ackClientOpId': q['clientOpId'],
            'revision': '9',
            'patch': [
              {'path': '/rows/$_docARow2/amount', 'value': _money('24050')},
            ],
          };
        },
      ),
    );
    await t.pumpAndSettle();

    // First filter application establishes the baseline (no initialFilters passed).
    await t.enterText(find.byKey(const ValueKey('grid-filter-accountId')), _docAFilters['accountId'] as String);
    await t.enterText(find.byKey(const ValueKey('grid-filter-bookCode')), 'MGMT');
    await t.enterText(find.byKey(const ValueKey('grid-filter-currency')), 'RUB');
    await t.enterText(find.byKey(const ValueKey('grid-filter-start')), '2026-03-01');
    await t.enterText(find.byKey(const ValueKey('grid-filter-end')), '2026-03-31');
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();

    // Begin editing row A2 without committing.
    await _startEditingCell(t, '240,00 RUB', '240,50');
    expect(editCalls, isEmpty);

    // Change period start to hide A2 under active filter.
    step = 'filtered_out';
    await t.enterText(find.byKey(const ValueKey('grid-filter-start')), '2026-03-10');
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsOneWidget);
    expect(find.textContaining('скрыта фильтром'), findsOneWidget);
    expect(find.textContaining('240,50'), findsOneWidget);
    expect(find.byKey(const ValueKey('grid-clear-filter')), findsOneWidget);

    // Fire a stale old-group fetch, then clear filter.
    step = 'stale_pending';
    await t.tap(find.text('Apply filters'));
    await t.pump();
    final oldReply = staleGroupReply!;

    // Next fetch returns a real HTTP 422 ProblemDetails snapshot changed error!
    step = 'expired_422';
    await t.tap(find.byKey(const ValueKey('grid-clear-filter')));
    await t.pumpAndSettle();

    // Visible filter text field MUST be restored to baseline period start!
    expect(_filterText(t, 'start'), '2026-03-01');
    expect(_filterText(t, 'end'), '2026-03-31');

    // Deliver stale old-group response after clear: must NOT appear.
    oldReply.complete(_win(2, [_wireRow(_docARow1, '7/00000001', '999999', 'STALE')]));
    await t.pumpAndSettle();
    expect(find.text('STALE'), findsNothing);

    // Real 422 ProblemDetails put the draft into snapshotExpired without dropping input.
    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('grid-row-status-panel')),
        matching: find.textContaining('Снимок устарел'),
      ),
      findsOneWidget,
    );
    expect(find.byKey(const ValueKey('grid-locate-row')), findsOneWidget);
    expect(editCalls, isEmpty);

    // Refresh snapshot on a new epoch (watermark 7 -> 8) and locate A2 by key.
    step = 'new_snapshot_8';
    await t.tap(find.byKey(const ValueKey('grid-locate-row')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsOneWidget);
    expect(find.textContaining('7 → 8'), findsOneWidget);
    expect(find.textContaining('Введено: 240,50'), findsOneWidget);
    expect(find.textContaining('260,00 RUB'), findsWidgets);
    expect(editCalls, isEmpty);

    // Explicit recalculation updates A2 and leaves neighbor A1 untouched.
    await t.tap(find.byKey(const ValueKey('grid-keep-draft-recalc')));
    await t.pumpAndSettle();
    expect(editCalls.length, 1);
    expect(editCalls.single['rows'], [_docARow2]);
    expect(editCalls.single['expectedRevisions'], {_docARow2: '8'});
    expect(editCalls.single['pinnedWatermark'], '8');
    expect(find.text('240,50 RUB'), findsOneWidget);
    expect(find.text('100,00 RUB'), findsOneWidget);
  });

  testWidgets('T13A-06 & O14: two documents, far window walk, sort reorder, version conflict, deletion, and independent re-read', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var docAWatermark = '7';
    var docARemoteAmount = '24000';
    var docAReordered = false;
    var docADeleted = false;
    final docBAmount = '800';
    final editCalls = <Json>[];

    final docAStore = <String, String>{_docARow1: '10000', _docARow2: '24000'};
    final docBStore = <String, String>{_docBRow1: '700', _docBRow2: docBAmount};

    await t.pumpWidget(
      _mountGrid(
        filters: _docAFilters,
        fetch: (q) async {
          _assertStrictRustWindowRequest(q);
          final epoch = q['queryEpoch'] as int;
          final f = q['filters'] as Json;
          final cursor = q['cursor'] as Json?;
          if (f['accountId'] == _docBFilters['accountId']) {
            return _win(epoch, [
              _wireRow(_docBRow1, '1/00000001', docBStore[_docBRow1]!, 'B1'),
              _wireRow(_docBRow2, '1/00000002', docBStore[_docBRow2]!, 'B2'),
            ], watermark: '1');
          }
          // Window 0 has A1 (and A2 unless pushed to window 1 / deleted).
          if (cursor == null) {
            if (docADeleted) {
              return _win(epoch, [
                _wireRow(_docARow1, '$docAWatermark/00000001', docAStore[_docARow1]!, 'Neighbor'),
              ], watermark: docAWatermark);
            }
            if (docAReordered) {
              return _win(
                epoch,
                [_wireRow(_docARow1, '$docAWatermark/00000001', docAStore[_docARow1]!, 'Neighbor')],
                watermark: docAWatermark,
                cursor: {'sortKey': '$docAWatermark/00000001', 'ulid': _docARow1},
              );
            }
            return _win(
              epoch,
              [
                _wireRow(_docARow1, '$docAWatermark/00000001', docAStore[_docARow1]!, 'Neighbor'),
                _wireRow(_docARow2, '$docAWatermark/00000002', docARemoteAmount, 'Target'),
              ],
              watermark: docAWatermark,
              cursor: {'sortKey': '$docAWatermark/00000002', 'ulid': _docARow2},
            );
          }
          // Window 1 (far page after sort reorder holds A2).
          return _win(
            epoch,
            [
              if (!docADeleted)
                _wireRow(_docARow2, '$docAWatermark/00000099', docARemoteAmount, 'TargetMoved'),
              _wireRow('jln_01J0000000000000000000A99', '$docAWatermark/00000100', '500', 'FarRow'),
            ],
            watermark: docAWatermark,
          );
        },
        edit: (q) async {
          editCalls.add(q);
          final rowIds = (q['rows'] as List<Object?>).cast<String>();
          if (rowIds.single == _docBRow2) {
            docBStore[_docBRow2] = '900';
            return {
              'ackClientOpId': q['clientOpId'],
              'revision': '2',
              'patch': [
                {'path': '/rows/$_docBRow2/amount', 'value': _money('900')},
              ],
            };
          }
          return {'ackClientOpId': q['clientOpId'], 'patch': const <Json>[]};
        },
      ),
    );
    await t.pumpAndSettle();

    // 1. Begin editing A2 locally (240,00 -> 240,50).
    await _startEditingCell(t, '240,00 RUB', '240,50');

    // 2. Walk to far window and return while remote changes A2 (240 -> 255, watermark 7 -> 8) & reorders.
    docAWatermark = '8';
    docARemoteAmount = '25500';
    docAReordered = true;
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();

    // Row A2 is not in window 0 after reorder -> searchIncomplete (NOT deleted!).
    expect(find.byKey(const ValueKey('grid-continue-locate')), findsOneWidget);
    expect(find.textContaining('удалена'), findsNothing);

    // Continue search finds A2 on window 1 and shows both versions (7 -> 8, 240,50 vs 255,00 RUB).
    await t.tap(find.byKey(const ValueKey('grid-continue-locate')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsOneWidget);
    expect(find.textContaining('7 → 8'), findsOneWidget);
    expect(find.textContaining('Введено: 240,50'), findsOneWidget);
    expect(find.textContaining('255,00 RUB'), findsWidgets);
    expect(editCalls, isEmpty);

    // 3. Remote device deletes A2 on watermark 9 -> comparison shown, NO write button, neighbor A1 untouched.
    docAWatermark = '9';
    docADeleted = true;
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.textContaining('Введено: 240,50 · Текущее: удалена'), findsOneWidget);
    expect(find.byKey(const ValueKey('grid-keep-draft-recalc')), findsNothing);
    expect(find.text('100,00 RUB'), findsOneWidget);
    expect(editCalls, isEmpty);

    // 4. Switch to document B, modify b2 (8 -> 9), then switch back and re-read both docs by IDs.
    await t.enterText(find.byKey(const ValueKey('grid-filter-accountId')), _docBFilters['accountId'] as String);
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.text('7,00 RUB'), findsOneWidget);
    expect(find.text('8,00 RUB'), findsOneWidget);

    await _startEditingCell(t, '8,00 RUB', '9,00');
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();
    expect(find.text('9,00 RUB'), findsOneWidget);
    expect(editCalls.length, 1);
    expect(editCalls.single['rows'], [_docBRow2]);

    // Re-read docA independently: A1 stays 100,00 RUB, B values never leak into A.
    await t.enterText(find.byKey(const ValueKey('grid-filter-accountId')), _docAFilters['accountId'] as String);
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.text('100,00 RUB'), findsOneWidget);
    expect(find.text('9,00 RUB'), findsNothing);
    expect(find.text('240,50'), findsNothing);

    // Re-read docB independently: B2 remains 9,00 RUB, B1 remains 7,00 RUB.
    await t.enterText(find.byKey(const ValueKey('grid-filter-accountId')), _docBFilters['accountId'] as String);
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.text('7,00 RUB'), findsOneWidget);
    expect(find.text('9,00 RUB'), findsOneWidget);
  });

  testWidgets('T13A-05: double-tap sends single recalc; delayed reply for A never clears newer edit B or switched doc', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final session = GridEditSession();
    final editCalls = <Json>[];
    final firstRecalc = Completer<Json>();
    var watermark = '7';
    var amountA2 = '24000';

    await t.pumpWidget(
      _mountGrid(
        session: session,
        filters: _docAFilters,
        fetch: (q) async {
          final epoch = q['queryEpoch'] as int;
          final f = q['filters'] as Json;
          if (f['accountId'] == _docBFilters['accountId']) {
            return _win(epoch, [_wireRow(_docBRow1, '1/00000001', '700', 'B1')], watermark: '1');
          }
          return _win(epoch, [
            _wireRow(_docARow1, '$watermark/00000001', '10000', 'A1'),
            _wireRow(_docARow2, '$watermark/00000002', amountA2, 'A2'),
          ], watermark: watermark);
        },
        edit: (q) {
          editCalls.add(q);
          return firstRecalc.future;
        },
      ),
    );
    await t.pumpAndSettle();

    // Create a version conflict on A2 (7 -> 8).
    await _startEditingCell(t, '240,00 RUB', '240,50');
    watermark = '8';
    amountA2 = '25000';
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();

    // Double-tap "Пересчитать с вводом" before the first reply completes -> strictly 1 command!
    await t.tap(find.byKey(const ValueKey('grid-keep-draft-recalc')));
    await t.pump();
    await t.tap(find.byKey(const ValueKey('grid-keep-draft-recalc')));
    await t.pump();
    expect(editCalls.length, 1);

    // While A2 recalc is still in flight, user switches to docB and begins editing B1!
    await t.enterText(find.byKey(const ValueKey('grid-filter-accountId')), _docBFilters['accountId'] as String);
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    await _startEditingCell(t, '7,00 RUB', '15,00');

    // Now delayed reply for A2 arrives!
    firstRecalc.complete({
      'ackClientOpId': editCalls.single['clientOpId'],
      'revision': '9',
      'patch': [
        {'path': '/rows/$_docARow2/amount', 'value': _money('24050')},
      ],
    });
    await t.pumpAndSettle();

    // B1's draft and savedEditor MUST remain intact, and A2's value MUST NOT leak into docB!
    expect(session.savedEditor?.rowId, _docBRow1);
    expect(session.savedEditor?.draft, '15,00');
    expect(find.text('240,50 RUB'), findsNothing);
    expect(session.values.containsKey('/rows/$_docARow2/amount'), isFalse);
  });

  testWidgets('T13A-03: real ProblemDetails 401/403 clear server values and hide Retry', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var mode = 'ok';
    final session = GridEditSession();

    await t.pumpWidget(
      _mountGrid(
        session: session,
        filters: _docAFilters,
        fetch: (q) async {
          if (mode == '403') {
            throw _problem(403, 'aifina.authz.forbidden', 'Доступ запрещён');
          }
          if (mode == '401') {
            throw _problem(401, 'aifina.authz.unauthorized', 'Требуется вход');
          }
          return _win(q['queryEpoch'] as int, [
            _wireRow(_docARow1, '7/00000001', '10000', 'A1'),
            _wireRow(_docARow2, '7/00000002', '24000', 'A2'),
          ]);
        },
        edit: (q) async => throw _problem(403, 'aifina.authz.forbidden', 'Доступ запрещён'),
      ),
    );
    await t.pumpAndSettle();
    expect(find.text('240,00 RUB'), findsOneWidget);

    mode = '403';
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.text('240,00 RUB'), findsNothing);
    expect(find.text('100,00 RUB'), findsNothing);
    expect(find.textContaining('Доступ запрещён'), findsOneWidget);
    expect(find.textContaining('Retry'), findsNothing);

    mode = '401';
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.textContaining('Требуется вход'), findsOneWidget);
    expect(find.textContaining('Retry'), findsNothing);
  });

  testWidgets('T13A-07: rollback/return preserves unfinished draft and unknown_outcome opId across widget teardown (legacy & new responses)', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final session = GridEditSession();
    final editCalls = <Json>[];
    var useLegacyResponse = true;
    var loseReplyOnce = true;

    Widget buildScreen() => _mountGrid(
      key: UniqueKey(),
      session: session,
      filters: _docAFilters,
      fetch: (q) async => _win(
        q['queryEpoch'] as int,
        [
          if (useLegacyResponse)
            _wireRow(_docARow1, '7/00000001', '10000', 'A1')
          else
            _versionedRow(_docARow1, '7/00000001', '10000', 'A1', '7'),
          if (useLegacyResponse)
            _wireRow(_docARow2, '7/00000002', '24000', 'A2')
          else
            _versionedRow(_docARow2, '7/00000002', '24000', 'A2', '7'),
        ],
        watermark: '7',
      ),
      edit: (q) async {
        editCalls.add(q);
        if (loseReplyOnce) {
          loseReplyOnce = false;
          throw TimeoutException('reply lost after commit');
        }
        return {
          'ackClientOpId': q['clientOpId'],
          if (!useLegacyResponse) 'revision': '8',
          'patch': [
            {'path': '/rows/$_docARow2/amount', 'value': _money('24050')},
          ],
        };
      },
    );

    // 1. Legacy response (no row revision): unfinished draft survives widget teardown & remount.
    await t.pumpWidget(buildScreen());
    await t.pumpAndSettle();
    await _startEditingCell(t, '240,00 RUB', '240,50');
    expect(session.savedEditor?.rowId, _docARow2);
    expect(session.savedEditor?.draft, '240,50');

    // Simulate leaving the screen / losing availability (full widget dispose).
    await t.pumpWidget(const AfAppRoot(home: AfPage(body: Text('Fallback screen'))));
    await t.pumpAndSettle();

    // Return to previous screen on legacy response: draft is restored!
    await t.pumpWidget(buildScreen());
    await t.pumpAndSettle();
    expect(find.byType(EditableText).last, findsOneWidget);
    final restoredField = t.widget<EditableText>(find.byType(EditableText).last);
    expect(restoredField.controller.text, '240,50');

    // 2. New response shape: commit triggers TimeoutException (unknown_outcome), survives teardown, replays SAME clientOpId!
    useLegacyResponse = false;
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();
    expect(editCalls.length, 1);
    final sentOpId = editCalls.single['clientOpId'] as String;
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);

    // Teardown and remount on new response shape.
    await t.pumpWidget(const AfAppRoot(home: AfPage(body: Text('Fallback screen'))));
    await t.pumpAndSettle();
    await t.pumpWidget(buildScreen());
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('grid-retry-paste')));
    await t.pumpAndSettle();

    expect(editCalls.length, 2);
    expect(editCalls.last['clientOpId'], sentOpId);
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsNothing);
    expect(find.text('240,50 RUB'), findsOneWidget);
  });
}
