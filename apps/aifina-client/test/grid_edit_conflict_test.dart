import 'dart:async';

import 'package:aifina_client/src/grid/ax_data_grid.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _row1 = 'row_01J00000000000000000000001';
const _row2 = 'row_01J00000000000000000000002';
const _row3 = 'row_01J00000000000000000000003';
const _filters = <String, Object?>{
  'orgId': 'org_01J00000000000000000000001',
  'accountId': 'acc_01J00000000000000000000051',
  'bookCode': 'MGMT',
  'currency': 'RUB',
  'period': {'start': '2026-03-01', 'end': '2026-03-31'},
};
const _columns = <Json>[
  {'key': 'price', 'title': 'Цена', 'editable': true},
  {'key': 'note', 'title': 'Пояснение', 'editable': false},
];

Json _money(String minor, [String currency = 'RUB']) => {
  'minor': minor,
  'currency': currency,
};

Json _window({
  required int epoch,
  required bool secondWindow,
  String? revision = 'rev-1',
  String? watermark = '1',
}) => {
  'queryEpoch': epoch,
  if (watermark != null) 'pinnedWatermark': watermark,
  'pinnedFooterRows': <Json>[],
  'cursor': secondWindow
      ? null
      : {'sortKey': '1/00000001', 'ulid': _row2},
  'rows': secondWindow
      ? [
          {
            'key': {'sortKey': '1/00000002', 'ulid': _row3},
            if (revision != null) 'revision': revision,
            'cells': {
              'price': _money('50000'),
              'note': {'text': 'Дальняя строка'},
            },
          },
        ]
      : [
          {
            'key': {'sortKey': '1/00000000', 'ulid': _row1},
            if (revision != null) 'revision': revision,
            'cells': {
              'price': _money('1000'),
              'note': {'text': 'Строка 1'},
            },
          },
          {
            'key': {'sortKey': '1/00000001', 'ulid': _row2},
            if (revision != null) 'revision': revision,
            'cells': {
              'price': _money('2000'),
              'note': {'text': 'Строка 2'},
            },
          },
        ],
};

Widget _mountGrid({
  required GridCall fetch,
  required GridCall edit,
  GridEditSession? session,
  Json filters = _filters,
  bool compact = false,
}) => AfAppRoot(
  home: AfPage(
    body: SingleChildScrollView(
      child: AxDataGrid(
        fetch: fetch,
        edit: edit,
        columns: _columns,
        initialFilters: filters,
        compact: compact,
        session: session,
      ),
    ),
  ),
);

void main() {
  test('validatePasteRange matches Rust decimal rules without doubles', () {
    final valid = validatePasteRange(
      '1\u00A0250,50\n-300.25',
      [_row1, _row2],
      ['price'],
      'RUB',
    );
    expect(valid.ok, isTrue);
    expect(valid.normalizedTsv, '1250.50\n-300.25');

    final badFractionSpace = validatePasteRange(
      '100, 50',
      [_row1],
      ['price'],
      'RUB',
    );
    expect(badFractionSpace.ok, isFalse);
    expect(badFractionSpace.errors.single.rowIndex, 0);

    final badRow2 = validatePasteRange(
      '100,00\nbad!',
      [_row1, _row2],
      ['price'],
      'RUB',
    );
    expect(badRow2.ok, isFalse);
    expect(badRow2.normalizedCells, isEmpty);
    expect(badRow2.errors.single.rowIndex, 1);
    expect(badRow2.errors.single.rowId, _row2);
    expect(badRow2.rawTsv, '100,00\nbad!');

    final jpyScale = validatePasteRange('123.4', [_row1], ['price'], 'JPY');
    expect(jpyScale.ok, isFalse);
  });

  test('GridEditSession preserves unknown_outcome, 503 idempotency, and clears server values on 403', () async {
    final session = GridEditSession();
    session.recordRows([
      {'rowId': _row1, 'revision': 'rev-1', 'cells': {'price': _money('1000')}},
    ]);
    session.values['/rows/$_row1/price'] = _money('1000');

    final sent = <Json>[];
    final s503 = await session.paste(
      (q) async {
        sent.add(q);
        throw const GridEditException('unavailable', status: 503);
      },
      [_row1],
      ['price'],
      'RUB',
      '150,00',
      validate: true,
    );
    expect(s503, GridPasteOutcomeStatus.unavailable);
    final opAfter503 = session.pendingPaste!.clientOpId;
    expect(sent.single['expectedRevisions'], {_row1: 'rev-1'});

    final sOk = await session.retryPendingPaste((q) async {
      sent.add(q);
      return {
        'ackClientOpId': q['clientOpId'],
        'revision': 'rev-2',
        'patch': [
          {'path': '/rows/$_row1/price', 'value': _money('15000')},
        ],
      };
    });
    expect(sOk, GridPasteOutcomeStatus.applied);
    expect(sent.last['clientOpId'], opAfter503);
    expect(session.rowRevisions[_row1], 'rev-2');
    expect(session.pendingPaste, isNull);

    final sUnknown = await session.paste(
      (q) async {
        sent.add(q);
        throw TimeoutException('lost reply');
      },
      [_row1],
      ['price'],
      'RUB',
      '175,00',
      validate: true,
    );
    expect(sUnknown, GridPasteOutcomeStatus.unknownOutcome);
    final unknownOpId = session.pendingPaste!.clientOpId;
    final recovered = await session.retryPendingPaste((q) async {
      sent.add(q);
      return {
        'ackClientOpId': q['clientOpId'],
        'revision': 'rev-3',
        'patch': [
          {'path': '/rows/$_row1/price', 'value': _money('17500')},
        ],
      };
    });
    expect(recovered, GridPasteOutcomeStatus.applied);
    expect(sent.last['clientOpId'], unknownOpId);

    final s403 = await session.paste(
      (_) async => throw const GridEditException('forbidden', status: 403),
      [_row1],
      ['price'],
      'RUB',
      '200,00',
      validate: true,
    );
    expect(s403, GridPasteOutcomeStatus.forbidden);
    expect(session.values, isEmpty);
    expect(session.rowRevisions, isEmpty);
    expect(session.pendingPaste?.rawTsv, '200,00');
  });

  test('formatGridServerValue formats exact decimals without literal regex placeholders', () {
    expect(formatGridServerValue('150.00', 'RUB'), '150,00 RUB');
    expect(formatGridServerValue('00025.5', 'RUB'), '25,50 RUB');
    expect(formatGridServerValue('-0.05', 'RUB'), '−0,05 RUB');
  });

  test('double retry guard prevents duplicate submission while in flight', () async {
    final session = GridEditSession();
    final completer = Completer<Json>();
    var calls = 0;

    final first = await session.paste(
      (_) async => throw const GridEditException('unavailable', status: 503),
      [_row1],
      ['price'],
      'RUB',
      '42,00',
      validate: true,
    );
    expect(first, GridPasteOutcomeStatus.unavailable);

    final f1 = session.retryPendingPaste((q) {
      calls++;
      return completer.future;
    });
    final f2 = session.retryPendingPaste((q) {
      calls++;
      return completer.future;
    });
    completer.complete({
      'ackClientOpId': session.pendingPaste!.clientOpId,
      'patch': [
        {'path': '/rows/$_row1/price', 'value': _money('4200')},
      ],
    });
    final results = await Future.wait([f1, f2]);
    expect(calls, 1);
    expect(results.first, GridPasteOutcomeStatus.applied);
  });

  testWidgets('Z15: reject bad paste atomically, preserve conflict choice across scroll/resize, apply agreed version once', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final sent = <Json>[];
    var replyStep = 0;
    await t.pumpWidget(
      _mountGrid(
        fetch: (q) async => _window(
          epoch: q['queryEpoch'] as int,
          secondWindow: q['cursor'] != null,
        ),
        edit: (q) async {
          sent.add(q);
          replyStep++;
          if (replyStep == 1) {
            throw GridEditException(
              'Версия строки изменилась.',
              status: 409,
              code: 'aifina.studio.stale_edit',
              currentRevision: 'rev-2',
              currentValues: {
                '/rows/$_row1/price': _money('15000'),
                '/rows/$_row2/price': _money('77700'),
              },
            );
          }
          return {
            'ackClientOpId': q['clientOpId'],
            'revision': 'rev-3',
            'patch': [
              {'path': '/rows/$_row1/price', 'value': _money('10000')},
              {'path': '/rows/$_row2/price', 'value': _money('77700')},
            ],
          };
        },
      ),
    );
    await t.pumpAndSettle();

    // Focus row 1 price cell (wait past DoubleTapGestureRecognizer arena) and paste a 2-row range with invalid row 2.
    await t.tap(find.text('10,00 RUB'));
    await t.pump(const Duration(milliseconds: 400));
    await t.pumpAndSettle();
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform, (call) async {
          if (call.method == 'Clipboard.getData') {
            return <String, Object?>{'text': '100,00\nbad!'};
          }
          return null;
        });
    addTearDown(
      () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform, null),
    );
    await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await t.sendKeyEvent(LogicalKeyboardKey.keyV);
    await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await t.pumpAndSettle();

    // Zero backend calls and zero partial writes on validation failure.
    expect(sent, isEmpty);
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);
    expect(find.textContaining('строке 2'), findsOneWidget);
    expect(find.text('10,00 RUB'), findsOneWidget);
    expect(find.text('20,00 RUB'), findsOneWidget);

    // Focus moved to the targeted error cell editor while full raw TSV is preserved.
    final cellFixFinder = find.descendant(
      of: find.byKey(const ValueKey('grid-cell-fix-/rows/$_row2/price')),
      matching: find.byType(EditableText),
    );
    final cellFixEditor = t.widget<EditableText>(cellFixFinder);
    expect(cellFixEditor.controller.text, 'bad!');
    expect(cellFixEditor.focusNode.hasFocus, isTrue);
    final fullTsvFinder = find.descendant(
      of: find.byWidgetPredicate(
        (w) =>
            w.key is ValueKey<String> &&
            (w.key! as ValueKey<String>).value.startsWith('grid-correction-'),
      ),
      matching: find.byType(EditableText),
    );
    expect(t.widget<EditableText>(fullTsvFinder).controller.text, '100,00\nbad!');

    // Fix ONLY row 2 cell and submit -> server responds 409 Conflict (rev-1 -> rev-2).
    await t.enterText(cellFixFinder, '250,50');
    await t.pumpAndSettle();
    expect(t.widget<EditableText>(fullTsvFinder).controller.text, '100,00\n250,50');
    await t.tap(find.byKey(const ValueKey('grid-retry-paste')));
    await t.pumpAndSettle();

    expect(sent.length, 1);
    expect(sent.single['expectedRevisions'], {_row1: 'rev-1', _row2: 'rev-1'});
    expect(find.byKey(const ValueKey('grid-conflict-/rows/$_row1/price')), findsOneWidget);
    expect(find.byKey(const ValueKey('grid-conflict-/rows/$_row2/price')), findsOneWidget);
    expect(find.textContaining('Введено: 100,00 RUB'), findsOneWidget);
    expect(find.textContaining('Текущее: 150,00 RUB'), findsOneWidget);
    expect(find.textContaining('Введено: 250,50 RUB'), findsOneWidget);
    expect(find.textContaining('Текущее: 777,00 RUB'), findsOneWidget);

    // Retry button is disabled until both conflicts have an explicit user choice.
    final disabledRetry = t.widget<AfButton>(find.byKey(const ValueKey('grid-retry-paste')));
    expect(disabledRetry.onPressed, isNull);

    // Focus landed on the first conflict choice button.
    final row1KeepButton = t.widget<AfButton>(
      find.byKey(const ValueKey('grid-keep-/rows/$_row1/price')),
    );
    expect(row1KeepButton.focusNode?.hasFocus, isTrue);

    // Pick keepEntered for row 1, then navigate far away, toggle density, resize, and return.
    await t.tap(find.byKey(const ValueKey('grid-keep-/rows/$_row1/price')));
    await t.pumpAndSettle();
    await t.tap(find.text('Next'));
    await t.pumpAndSettle();
    expect(find.text('500,00 RUB'), findsOneWidget);
    await t.tap(find.text('Compact'));
    await t.pumpAndSettle();
    await t.binding.setSurfaceSize(const Size(1024, 600));
    await t.pumpAndSettle();
    await t.ensureVisible(find.text('Previous'));
    await t.pumpAndSettle();
    await t.tap(find.text('Previous'));
    await t.pumpAndSettle();

    // User choice on row 1 and conflict panel survived scroll + density toggle + resize!
    final keptAfterScroll = t.widget<AfButton>(
      find.byKey(const ValueKey('grid-keep-/rows/$_row1/price')),
    );
    expect(keptAfterScroll.selected, isTrue);
    expect(find.byKey(const ValueKey('grid-retry-paste')), findsOneWidget);
    expect(
      t.widget<AfButton>(find.byKey(const ValueKey('grid-retry-paste'))).onPressed,
      isNull,
    );

    // Accept server value for row 2 and apply reconciled packet once against rev-2.
    await t.tap(find.byKey(const ValueKey('grid-accept-/rows/$_row2/price')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('grid-retry-paste')));
    await t.pumpAndSettle();

    expect(sent.length, 2);
    expect(sent.last['tsv'], '100.00\n777.00');
    expect(sent.last['expectedRevisions'], {_row1: 'rev-2', _row2: 'rev-2'});
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsNothing);
    expect(find.text('100,00 RUB'), findsOneWidget);
    expect(find.text('777,00 RUB'), findsOneWidget);
  });

  testWidgets('External GridEditSession survives widget recreation with unknown_outcome', (t) async {
    final external = GridEditSession();
    final sent = <Json>[];
    var failFirst = true;

    Widget buildWidget() => _mountGrid(
      session: external,
      fetch: (q) async => _window(
        epoch: q['queryEpoch'] as int,
        secondWindow: q['cursor'] != null,
      ),
      edit: (q) async {
        sent.add(q);
        if (failFirst) {
          failFirst = false;
          throw TimeoutException('connection lost');
        }
        return {
          'ackClientOpId': q['clientOpId'],
          'revision': 'rev-2',
          'patch': [
            {'path': '/rows/$_row1/price', 'value': _money('33300')},
          ],
        };
      },
    );

    await t.pumpWidget(buildWidget());
    await t.pumpAndSettle();
    await external.paste(
      (q) async {
        sent.add(q);
        failFirst = false;
        throw TimeoutException('connection lost');
      },
      [_row1],
      ['price'],
      'RUB',
      '333,00',
      validate: true,
    );
    final originalOpId = external.pendingPaste!.clientOpId;

    // Tear down and rebuild only the grid subtree with the same external session.
    await t.pumpWidget(
      const AfAppRoot(
        home: AfPage(body: SizedBox.shrink()),
      ),
    );
    await t.pump(const Duration(milliseconds: 400));
    await t.pumpAndSettle();
    await t.pumpWidget(buildWidget());
    await t.pumpAndSettle();

    expect(find.text('Проверить результат'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('grid-retry-paste')));
    await t.pumpAndSettle();

    expect(sent.last['clientOpId'], originalOpId);
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsNothing);
    expect(find.text('333,00 RUB'), findsOneWidget);
  });

  testWidgets('403 on fetch clears server rows and legacy response without revision still pastes', (t) async {
    var deny = false;
    final sent = <Json>[];
    await t.pumpWidget(
      _mountGrid(
        compact: true,
        fetch: (q) async {
          if (deny) throw const GridEditException('Доступ запрещён', status: 403);
          return _window(
            epoch: q['queryEpoch'] as int,
            secondWindow: true,
            revision: null,
            watermark: null,
          );
        },
        edit: (q) async {
          sent.add(q);
          return {
            'ackClientOpId': q['clientOpId'],
            'patch': [
              {'path': '/rows/$_row3/price', 'value': _money('99900')},
            ],
          };
        },
      ),
    );
    await t.pumpAndSettle();
    expect(find.text('500,00 RUB'), findsOneWidget);

    await t.tap(find.text('500,00 RUB'));
    await t.pump(const Duration(milliseconds: 400));
    await t.pumpAndSettle();
    await t.sendKeyEvent(LogicalKeyboardKey.f2);
    await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText), '999,00');
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();

    // Legacy response omits revision -> expectedRevisions is omitted cleanly.
    expect(sent.single.containsKey('expectedRevisions'), isFalse);
    expect(find.text('999,00 RUB'), findsOneWidget);

    deny = true;
    await t.tap(find.text('Фильтры'));
    await t.pumpAndSettle();
    await t.ensureVisible(find.text('Apply filters'));
    await t.pumpAndSettle();
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    expect(find.text('999,00 RUB'), findsNothing);
    expect(find.text('500,00 RUB'), findsNothing);
    expect(find.textContaining('Доступ запрещён'), findsOneWidget);
  });
}
