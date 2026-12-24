import 'dart:async';

import 'package:aifina_client/src/grid/ax_data_grid.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _docARow1 = 'jln_01J00000000000000000000A01';
const _docARow2 = 'jln_01J00000000000000000000A02';
const _docBRow1 = 'jln_01J00000000000000000000B01';

const _docAFilters = <String, Object?>{
  'orgId': 'org_01J00000000000000000000001',
  'accountId': 'acc_01J00000000000000000000051',
  'bookCode': 'MGMT',
  'currency': 'RUB',
  'period': {'start': '2026-03-01', 'end': '2026-03-31'},
};

const _docBFilters = <String, Object?>{
  'orgId': 'org_01J00000000000000000000001',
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

Json _row(String id, int sortNum, String minor, String note, {String? revision}) => {
  'key': {'sortKey': '7/${sortNum.toString().padLeft(8, '0')}', 'ulid': id},
  if (revision != null) 'revision': revision,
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

Widget _mountGrid({
  Key? key,
  required GridCall fetch,
  required GridCall edit,
  Json filters = _docAFilters,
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

void main() {
  test('Wire request uses only backend WindowRequest fields; prefetch and cancel drop stale replies', () async {
    final seenRequestKeys = <Set<String>>[];
    final stalePrefetch = Completer<Json>();
    final stalePage = Completer<Json>();

    final source = AxWindowedGridSource((q) {
      seenRequestKeys.add(q.keys.toSet());
      final cursor = q['cursor'] as Json?;
      if (q['queryEpoch'] == 1 && cursor == null) {
        return Future.value(
          _win(
            1,
            [_row(_docARow1, 1, '10000', 'A1', revision: '7')],
            cursor: {'sortKey': '7/00000001', 'ulid': _docARow1},
          ),
        );
      }
      if (q['queryEpoch'] == 1 && cursor != null) {
        return stalePrefetch.future;
      }
      if (q['queryEpoch'] == 2) {
        return stalePage.future;
      }
      return Future.value(_win(q['queryEpoch'] as int, [_row(_docARow1, 1, '10000', 'A1')]));
    })..reset(_docAFilters);

    final active = await source.page(0);
    expect(active, isNotNull);
    expect(
      seenRequestKeys.single,
      equals({'cursor', 'filters', 'pinnedWatermark', 'limit', 'queryEpoch'}),
    );

    // Start background prefetch for window 1, then change snapshot/cancel.
    final pf = source.prefetch(1);
    source.cancelPending();
    stalePrefetch.complete(
      _win(1, [_row(_docARow2, 2, '24000', 'A2')], watermark: '8'),
    );
    expect(await pf, isNull);
    expect(source.residentWindows, 1);
    expect(source.pinnedWatermark, '7');

    // Reset with preserved editor draft; late epoch-2 reply must be discarded cleanly.
    source.saveEditor(
      const GridSavedEditor(
        rowId: _docARow2,
        column: 'amount',
        draft: '240,50',
        baseRevision: '7',
        dirty: true,
      ),
    );
    source.reset(_docAFilters, preserveEditor: true);
    final oldPage = source.page(0);
    source.cancelPending();
    stalePage.completeError(StateError('obsolete epoch failure'));
    expect(await oldPage, isNull);
    expect(source.savedEditor?.rowId, _docARow2);
    expect(source.savedEditor?.draft, '240,50');
  });

  test('Prefetch rejects oversized window, pin drift, and errors without evicting active page', () async {
    var mode = 'oversized';
    final source = AxWindowedGridSource((q) async {
      if (q['cursor'] == null) {
        return _win(
          1,
          [_row(_docARow1, 1, '10000', 'A1')],
          cursor: {'sortKey': '7/00000001', 'ulid': _docARow1},
        );
      }
      if (mode == 'oversized') {
        return _win(
          1,
          List.generate(81, (i) => _row('jln_${i.toString().padLeft(26, '0')}', i, '100', 'x')),
        );
      }
      if (mode == 'drift') {
        return _win(1, [_row(_docARow2, 2, '200', 'x')], watermark: '8');
      }
      throw StateError('transient prefetch error');
    })..reset(_docAFilters);

    await source.page(0);
    for (final nextMode in ['oversized', 'drift', 'error']) {
      mode = nextMode;
      expect(await source.prefetch(1), isNull);
    }
    expect(source.residentWindows, 1);
    expect(source.pinnedWatermark, '7');
  });

  test('locateRowByKey handles cross-window lookup, version conflict, deletion, and snapshot expiry', () async {
    var scenario = 'multi';
    final source = AxWindowedGridSource((q) async {
      final cursor = q['cursor'] as Json?;
      if (scenario == 'multi') {
        if (cursor == null) {
          return _win(
            1,
            [_row(_docARow1, 1, '10000', 'A1', revision: '7')],
            cursor: {'sortKey': '7/00000001', 'ulid': _docARow1},
          );
        }
        return _win(1, [_row(_docARow2, 2, '24000', 'A2', revision: '8')]);
      }
      if (scenario == 'expired') {
        if (cursor == null) {
          return _win(
            2,
            [_row(_docARow1, 1, '10000', 'A1', revision: '7')],
            cursor: {'sortKey': '7/00000001', 'ulid': _docARow1},
          );
        }
        return _win(2, [_row(_docARow2, 2, '24000', 'A2')], watermark: '9');
      }
      return _win(3, [_row(_docARow1, 1, '10000', 'A1', revision: '9')]);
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
    final found = await source.locateRowByKey(_docARow2);
    expect(found.found, isTrue);
    expect(found.windowIndex, 1);
    expect(found.versionChanged, isTrue);
    expect(source.savedEditor?.draft, '240,50');
    expect(source.savedEditor?.serverRevision, '8');

    scenario = 'expired';
    source.reset(_docAFilters, preserveEditor: true);
    final expired = await source.locateRowByKey(_docARow2);
    expect(expired.found, isFalse);
    expect(expired.reason, GridRowAbsenceReason.snapshotExpired);
    expect(expired.snapshotChanged, isTrue);
    expect(source.savedEditor?.draft, '240,50');

    scenario = 'deleted';
    source.reset(_docAFilters, preserveEditor: true);
    final deleted = await source.locateRowByKey(_docARow2);
    expect(deleted.found, isFalse);
    expect(deleted.reason, GridRowAbsenceReason.deleted);
    expect(source.savedEditor?.draft, '240,50');
    expect(source.savedEditor?.serverValue, isNull);
  });

  testWidgets('O18: filter hides edited row, ignores old group response, restores draft, then compares after snapshot expiry', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final editCalls = <Json>[];
    var step = 'initial';
    Completer<Json>? staleGroupReply;

    await t.pumpWidget(
      _mountGrid(
        fetch: (q) {
          final epoch = q['queryEpoch'] as int;
          if (step == 'initial') {
            return Future.value(
              _win(epoch, [
                _row(_docARow1, 1, '10000', 'A1', revision: '7'),
                _row(_docARow2, 2, '24000', 'A2', revision: '7'),
              ]),
            );
          }
          if (step == 'filtered_out') {
            return Future.value(
              _win(epoch, [_row(_docARow1, 1, '10000', 'A1', revision: '7')]),
            );
          }
          if (step == 'stale_pending') {
            staleGroupReply = Completer<Json>();
            return staleGroupReply!.future;
          }
          // After snapshot expiry: version advanced 7 -> 8 and server value changed to 260,00.
          return Future.value(
            _win(
              epoch,
              [
                _row(_docARow1, 1, '10000', 'A1', revision: '8'),
                _row(_docARow2, 2, '26000', 'A2', revision: '8'),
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

    // Begin editing row A2 (without committing yet).
    await _startEditingCell(t, '240,00 RUB', '240,50');
    expect(editCalls, isEmpty);

    // Filter hides A2 (change period start so scope remains docA).
    step = 'filtered_out';
    await t.enterText(find.widgetWithText(AfTextField, 'start'), '2026-03-10');
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsOneWidget);
    expect(find.textContaining('скрыта фильтром'), findsOneWidget);
    expect(find.textContaining('240,50'), findsOneWidget);
    expect(find.byKey(const ValueKey('grid-clear-filter')), findsOneWidget);
    expect(editCalls, isEmpty);

    // Trigger an old group fetch that completes late after clearing filter.
    step = 'stale_pending';
    await t.tap(find.text('Apply filters'));
    await t.pump();
    final oldReply = staleGroupReply!;

    // Remove filter on the new snapshot version (7 -> 8).
    step = 'expired_new_version';
    await t.tap(find.byKey(const ValueKey('grid-clear-filter')));
    await t.pumpAndSettle();

    // Deliver stale old-group response after recovery: must NOT overwrite draft or row A2.
    oldReply.complete(
      _win(2, [_row(_docARow1, 1, '999999', 'STALE', revision: '7')]),
    );
    await t.pumpAndSettle();
    expect(find.text('STALE'), findsNothing);

    // Both versions are visible and draft is preserved; zero automatic writes occurred.
    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsOneWidget);
    expect(find.textContaining('7 → 8'), findsOneWidget);
    expect(find.textContaining('Введено: 240,50'), findsOneWidget);
    expect(find.textContaining('260,00 RUB'), findsWidgets);
    expect(editCalls, isEmpty);

    // User explicitly triggers recalculation against server revision 8.
    await t.tap(find.byKey(const ValueKey('grid-keep-draft-recalc')));
    await t.pumpAndSettle();
    expect(editCalls.length, 1);
    expect(editCalls.single['rows'], [_docARow2]);
    expect(editCalls.single['expectedRevisions'], {_docARow2: '8'});
    expect(editCalls.single['pinnedWatermark'], '8');
    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsNothing);
    expect(find.text('240,50 RUB'), findsOneWidget);
  });

  testWidgets('O14: deleted row after remote change offers comparison and never writes to neighbor row', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var remoteDeleted = false;
    final editCalls = <Json>[];

    await t.pumpWidget(
      _mountGrid(
        fetch: (q) async {
          final epoch = q['queryEpoch'] as int;
          if (!remoteDeleted) {
            return _win(epoch, [
              _row(_docARow1, 1, '10000', 'Neighbor', revision: '7'),
              _row(_docARow2, 2, '24000', 'Target', revision: '7'),
            ]);
          }
          // Row A2 was deleted on another device; only neighbor A1 remains.
          return _win(
            epoch,
            [_row(_docARow1, 1, '10000', 'Neighbor', revision: '8')],
            watermark: '8',
          );
        },
        edit: (q) async {
          editCalls.add(q);
          return {
            'ackClientOpId': q['clientOpId'],
            'patch': const <Json>[],
          };
        },
      ),
    );
    await t.pumpAndSettle();

    await _startEditingCell(t, '240,00 RUB', '240,50');
    remoteDeleted = true;
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();

    // Comparison panel clearly shows deleted row vs entered value, with NO write button.
    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsOneWidget);
    expect(find.textContaining('удалена'), findsWidgets);
    expect(find.textContaining('Введено: 240,50 · Текущее: удалена'), findsOneWidget);
    expect(find.byKey(const ValueKey('grid-keep-draft-recalc')), findsNothing);
    expect(editCalls, isEmpty);
    // Neighbor row A1 value remained untouched.
    expect(find.text('100,00 RUB'), findsOneWidget);
  });

  testWidgets('Negative transitions: 403 clears data & blocks recovery, 503 preserves draft, doc switch isolates', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var fetchMode = 'ok';
    var editMode = '503';
    final session = GridEditSession();
    final editCalls = <Json>[];

    Widget build(Json filters) => _mountGrid(
      session: session,
      filters: filters,
      fetch: (q) async {
        final epoch = q['queryEpoch'] as int;
        if (fetchMode == '403') {
          throw const GridEditException('Доступ запрещён', status: 403);
        }
        if (fetchMode == 'docB') {
          return _win(epoch, [_row(_docBRow1, 1, '700', 'DocB', revision: '1')]);
        }
        if (fetchMode == 'filtered_out') {
          return _win(epoch, [_row(_docARow1, 1, '10000', 'A1', revision: '7')]);
        }
        return _win(epoch, [
          _row(_docARow1, 1, '10000', 'A1', revision: '7'),
          _row(_docARow2, 2, '24000', 'A2', revision: '7'),
        ]);
      },
      edit: (q) async {
        editCalls.add(q);
        if (editMode == '503') {
          throw const GridEditException('Сервис недоступен', status: 503);
        }
        return {
          'ackClientOpId': q['clientOpId'],
          'revision': '8',
          'patch': [
            {'path': '/rows/$_docARow2/amount', 'value': _money('24050')},
          ],
        };
      },
    );

    await t.pumpWidget(build(_docAFilters));
    await t.pumpAndSettle();

    // 1. 503 on edit preserves draft for idempotent retry.
    await _startEditingCell(t, '240,00 RUB', '240,50');
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();
    expect(editCalls.length, 1);
    final firstOp = editCalls.single['clientOpId'];
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);
    // Toggle layout density while pending 503 recovery stays preserved.
    await t.tap(find.text('Compact'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);
    editMode = 'ok';
    await t.tap(find.byKey(const ValueKey('grid-retry-paste')));
    await t.pumpAndSettle();
    expect(editCalls.length, 2);
    expect(editCalls.last['clientOpId'], firstOp);
    expect(find.text('240,50 RUB'), findsOneWidget);

    // 2. 403 after filter clears server rows and hides recovery data.
    await _startEditingCell(t, '240,50 RUB', '299,00');
    fetchMode = '403';
    await t.tap(find.text('Фильтры'));
    await t.pumpAndSettle();
    await t.ensureVisible(find.text('Apply filters'));
    await t.pumpAndSettle();
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.text('240,50 RUB'), findsNothing);
    expect(find.text('100,00 RUB'), findsNothing);
    expect(find.textContaining('Доступ запрещён'), findsOneWidget);

    // 3. Switching to docB (different accountId) isolates state — no docA draft or row leaks.
    fetchMode = 'docB';
    await t.enterText(find.widgetWithText(AfTextField, 'accountId'), _docBFilters['accountId'] as String);
    await t.ensureVisible(find.text('Apply filters'));
    await t.pumpAndSettle();
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.text('7,00 RUB'), findsOneWidget);
    expect(find.text('299,00'), findsNothing);
    expect(find.byKey(const ValueKey('grid-row-status-panel')), findsNothing);
  });
}
