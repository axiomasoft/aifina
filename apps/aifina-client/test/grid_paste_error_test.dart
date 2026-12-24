import 'package:aifina_client/src/grid/ax_data_grid.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

String _rowId(int index) =>
    'row_01J0000000000000000${index.toString().padLeft(7, '0')}';

final List<String> _all200Rows = List<String>.generate(
  200,
  (i) => _rowId(i + 1),
  growable: false,
);

String _build200RowTsv({String row147Qty = '12,x'}) => [
  for (var i = 0; i < 200; i++)
    '${i == 146 ? row147Qty : '1'}\t100,00',
].join('\n');

Json _money(String minor, [String currency = 'RUB']) => {
  'minor': minor,
  'currency': currency,
};

Json _window80({
  required int epoch,
  int? maxPasteRows,
  String revision = 'rev-7',
  String watermark = '81',
  String totalMinor = '0',
}) => {
  'queryEpoch': epoch,
  'pinnedWatermark': watermark,
  if (maxPasteRows != null) 'maxPasteRows': maxPasteRows,
  'cursor': {'sortKey': '1/00000079', 'ulid': _all200Rows[79]},
  'pinnedFooterRows': [
    {'quantity': {'text': '0'}, 'price': _money(totalMinor)},
  ],
  'rows': [
    for (var i = 0; i < 80; i++)
      {
        'key': {'sortKey': '1/${i.toString().padLeft(8, '0')}', 'ulid': _all200Rows[i]},
        'revision': revision,
        'cells': {
          'quantity': {'text': '0'},
          'price': _money('0'),
        },
      },
  ],
};

void _mockClipboard(String text) {
  TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
      .setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.getData') {
          return <String, Object?>{'text': text};
        }
        return null;
      });
}

Future<void> _focusFirstCellAndPaste(WidgetTester t) async {
  await t.tap(find.text('0').first);
  await t.pump(const Duration(milliseconds: 400));
  await t.pumpAndSettle();
  await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await t.sendKeyEvent(LogicalKeyboardKey.keyV);
  await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await t.pumpAndSettle();
}

void main() {
  tearDown(
    () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform, null),
  );

  testWidgets('O11 (legacy 80-row limit): stops 200-row paste with 0 requests, never chunks 80+80+40, preserves full buffer', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final sent = <Json>[];
    final session = GridEditSession();
    final tsv200 = _build200RowTsv(row147Qty: '12,x');
    _mockClipboard(tsv200);

    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: SingleChildScrollView(
            child: AxDataGrid(
              session: session,
              compact: true,
              initialFilters: const {'currency': 'RUB'},
              columns: const [
                {'key': 'quantity', 'title': 'Количество', 'editable': true},
                {'key': 'price', 'title': 'Цена', 'editable': true},
              ],
              fetch: (q) async => _window80(epoch: q['queryEpoch'] as int),
              edit: (q) async {
                sent.add(q);
                return {'ackClientOpId': q['clientOpId'], 'patch': []};
              },
            ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await _focusFirstCellAndPaste(t);

    expect(sent, isEmpty);
    expect(session.pendingPaste, isNotNull);
    expect(session.pendingPaste!.rawTsv.split('\n').length, 200);
    expect(session.pendingPaste!.appliedCount, 0);
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);
    expect(find.textContaining('200 строк'), findsOneWidget);
    expect(find.textContaining('80 строк'), findsOneWidget);
    expect(find.textContaining('Применено 0'), findsOneWidget);
  });

  testWidgets('O11 (new 200-row capability): pinpoints off-window row 147 quantity 12,x, keeps full buffer, retries atomically with new key', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final sent = <Json>[];
    final session = GridEditSession();
    final tsvBad = _build200RowTsv(row147Qty: '12,x');
    final tsvFixed = _build200RowTsv(row147Qty: '1');
    _mockClipboard(tsvBad);

    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: SingleChildScrollView(
            child: AxDataGrid(
              session: session,
              compact: true,
              initialFilters: const {'currency': 'RUB'},
              columns: const [
                {'key': 'quantity', 'title': 'Количество', 'editable': true},
                {'key': 'price', 'title': 'Цена', 'editable': true},
              ],
              resolvePasteRowKeys: (startRowId, rowCount, watermark) async {
                expect(startRowId, _all200Rows.first);
                expect(rowCount, 200);
                expect(watermark, '81');
                return _all200Rows;
              },
              fetch: (q) async => _window80(
                epoch: q['queryEpoch'] as int,
                maxPasteRows: 200,
              ),
              edit: (q) async {
                sent.add(q);
                return {
                  'ackClientOpId': q['clientOpId'],
                  'revision': 'rev-8',
                  'patch': [
                    {'path': '/rows/${_all200Rows.first}/quantity', 'value': {'text': '1'}},
                    {'path': '/rows/${_all200Rows.first}/price', 'value': _money('10000')},
                  ],
                };
              },
            ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await _focusFirstCellAndPaste(t);

    // Zero backend requests, revision untouched, full 200-row buffer preserved.
    expect(sent, isEmpty);
    expect(session.rowRevisions[_all200Rows.first], 'rev-7');
    final rejectedBatch = session.pendingPaste!;
    final rejectedOpId = rejectedBatch.clientOpId;
    expect(rejectedBatch.appliedCount, 0);
    expect(rejectedBatch.rawTsv.split('\n').length, 200);
    expect(rejectedBatch.errors.single.rowIndex, 146);
    expect(rejectedBatch.errors.single.column, 'quantity');
    expect(rejectedBatch.errors.single.rawValue, '12,x');

    // UI shows row 147, column quantity, value «12,x», and focuses correction field.
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);
    expect(find.textContaining('строке 147'), findsOneWidget);
    expect(find.textContaining('quantity'), findsWidgets);
    expect(find.textContaining('12,x'), findsWidgets);
    final correction = t.widget<EditableText>(
      find.descendant(
        of: find.byKey(const ValueKey('grid-recovery-panel')),
        matching: find.byType(EditableText),
      ),
    );
    expect(correction.focusNode.hasFocus, isTrue);

    // Resize must preserve pending 200-row buffer and error details.
    await t.binding.setSurfaceSize(const Size(1024, 600));
    await t.pumpAndSettle();
    expect(session.pendingPaste!.rawTsv.split('\n').length, 200);
    expect(find.textContaining('строке 147'), findsOneWidget);

    // Fix row 147 (12,x -> 1) and retry atomically in ONE request with a NEW clientOpId.
    await t.enterText(
      find.descendant(
        of: find.byKey(const ValueKey('grid-recovery-panel')),
        matching: find.byType(EditableText),
      ),
      tsvFixed,
    );
    await t.tap(find.byKey(const ValueKey('grid-retry-paste')));
    await t.pumpAndSettle();

    expect(sent.length, 1);
    expect(sent.single['clientOpId'], isNot(rejectedOpId));
    expect((sent.single['rows'] as List<Object?>).length, 200);
    expect(sent.single['pinnedWatermark'], '81');
    expect((sent.single['tsv'] as String).split('\n').length, 200);
    expect((sent.single['tsv'] as String).split('\n')[146], '1\t100,00');
    expect(session.pendingPaste, isNull);
    expect(session.rowRevisions[_all200Rows.first], 'rev-8');
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsNothing);
    expect(find.text('100,00 RUB'), findsOneWidget);
  });

  test('Structured 422 off-window error from backend keeps full 200-row buffer and retries with new clientOpId', () async {
    final session = GridEditSession();
    final sent = <Json>[];
    final tsvValid = _build200RowTsv(row147Qty: '1');

    final firstStatus = await session.paste(
      (q) async {
        sent.add(q);
        return {
          'status': 422,
          'code': 'aifina.studio.invalid_range',
          'detail': 'Ошибка в строке 147, колонка quantity («12,x»). Применено 0.',
          'applied': 0,
          'errors': [
            {
              'rowIndex': 146,
              'colIndex': 0,
              'rowId': _all200Rows[146],
              'column': 'quantity',
              'rawValue': '12,x',
              'reason': 'Неверная дробная часть',
            },
          ],
        };
      },
      _all200Rows,
      ['quantity', 'price'],
      'RUB',
      tsvValid,
      validate: true,
      maxPasteRows: 200,
      pinnedWatermark: '81',
    );
    expect(firstStatus, GridPasteOutcomeStatus.validationRejected);
    final firstOpId = session.pendingPaste!.clientOpId;
    expect(session.pendingPaste!.appliedCount, 0);
    expect(session.pendingPaste!.maxPasteRows, 200);
    expect(session.pendingPaste!.errors.single.rowIndex, 146);
    expect(session.pendingPaste!.errors.single.column, 'quantity');
    expect(session.pendingPaste!.focusPath, '/rows/${_all200Rows[146]}/quantity');

    final retryStatus = await session.retryPendingPaste((q) async {
      sent.add(q);
      return {
        'ackClientOpId': q['clientOpId'],
        'revision': 'rev-8',
        'patch': [
          {'path': '/rows/${_all200Rows.first}/price', 'value': _money('10000')},
          {'path': '/totals/price', 'value': _money('2000000')},
        ],
      };
    });
    expect(retryStatus, GridPasteOutcomeStatus.applied);
    expect(sent.length, 2);
    expect(sent.last['clientOpId'], isNot(firstOpId));
    expect((sent.last['rows'] as List<Object?>).length, 200);
    expect(session.pendingPaste, isNull);
    expect(session.values['/totals/price']?['minor'], '2000000');
  });

  testWidgets('Paste over read-only column preserves buffer and applies 0 rows', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final sent = <Json>[];
    final session = GridEditSession();
    _mockClipboard('1\t100,00');

    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: SingleChildScrollView(
            child: AxDataGrid(
              session: session,
              compact: true,
              initialFilters: const {'currency': 'RUB'},
              columns: const [
                {'key': 'quantity', 'title': 'Количество', 'editable': true},
                {'key': 'price', 'title': 'Цена', 'editable': false},
              ],
              fetch: (q) async => _window80(epoch: q['queryEpoch'] as int),
              edit: (q) async {
                sent.add(q);
                return {'ackClientOpId': q['clientOpId'], 'patch': []};
              },
            ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await _focusFirstCellAndPaste(t);

    expect(sent, isEmpty);
    expect(session.pendingPaste?.rawTsv, '1\t100,00');
    expect(session.pendingPaste?.appliedCount, 0);
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);
  });
}
