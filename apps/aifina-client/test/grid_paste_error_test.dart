import 'dart:async';

import 'package:aifina_client/src/grid/ax_data_grid.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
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
    final cellFixKey = ValueKey('grid-cell-fix-/rows/${_all200Rows[146]}/quantity');
    expect(find.byKey(cellFixKey), findsOneWidget);
    final cellFixEditor = t.widget<EditableText>(
      find.descendant(
        of: find.byKey(cellFixKey),
        matching: find.byType(EditableText),
      ),
    );
    expect(cellFixEditor.focusNode.hasFocus, isTrue);
    expect(cellFixEditor.controller.text, '12,x');

    // Resize must preserve pending 200-row buffer and error details.
    await t.binding.setSurfaceSize(const Size(1024, 600));
    await t.pumpAndSettle();
    expect(session.pendingPaste!.rawTsv.split('\n').length, 200);
    expect(find.textContaining('строке 147'), findsOneWidget);

    // Fix ONLY row 147 quantity cell (12,x -> 1); all other 399 cell values stay untouched.
    await t.enterText(
      find.descendant(
        of: find.byKey(cellFixKey),
        matching: find.byType(EditableText),
      ),
      '1',
    );
    await t.pumpAndSettle();
    final updatedLines = session.pendingPaste!.rawTsv.split('\n');
    expect(updatedLines.length, 200);
    expect(updatedLines[146], '1\t100,00');
    final origLines = tsvBad.split('\n');
    for (var i = 0; i < 200; i++) {
      if (i != 146) expect(updatedLines[i], origLines[i]);
    }
    await t.tap(find.byKey(const ValueKey('grid-retry-paste')));
    await t.pumpAndSettle();

    expect(sent.length, 1);
    expect(sent.single['clientOpId'], isNot(rejectedOpId));
    expect((sent.single['rows'] as List<Object?>).length, 200);
    expect(sent.single['pinnedWatermark'], '81');
    expect((sent.single['tsv'] as String), tsvFixed);
    expect(session.pendingPaste, isNull);
    expect(session.rowRevisions[_all200Rows.first], 'rev-8');
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsNothing);
    expect(find.text('100,00 RUB'), findsOneWidget);
  });

  test('B02/B03: HttpWsTransport preserves T07 PasteRejection 422, 403 clears values, and 503/409/unknown keep 200-row cap & watermark', () async {
    final tsvBad = _build200RowTsv(row147Qty: '12,x');
    final tsvValid = _build200RowTsv(row147Qty: '1');
    final calls = <Json>[];
    var nextStatus = 422;
    var nextBody = <String, Object?>{
      'problem': {
        'type': 'urn:aifina:problem:studio:invalid_cell',
        'code': 'aifina.studio.invalid_cell',
        'status': 422,
        'title': 'Invalid cell',
        'detail': 'Неверная дробная часть в строке 147',
      },
      'rowIndex': 147,
      'rowId': _all200Rows[146],
      'columnIndex': 1,
      'column': 'quantity',
      'rawCell': '12,x',
      'rawTsv': tsvBad,
      'appliedRows': 0,
      'revision': 7,
      'clientOpId': 'cmd_01J00000000000000000000147',
    };
    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://example.test'),
      httpExecutor: ({
        required method,
        required uri,
        required headers,
        bodyJson,
      }) async =>
          (statusCode: nextStatus, body: nextBody),
    );
    addTearDown(transport.dispose);

    final session = GridEditSession()
      ..values['/rows/${_all200Rows.first}/price'] = _money('10000')
      ..rowRevisions[_all200Rows.first] = 'rev-7';

    // 1. Live T07 PasteRejection HTTP 422 via HttpWsTransport.
    final rej = await session.paste(
      (q) {
        calls.add(q);
        return transport.formRequest(true, q);
      },
      _all200Rows,
      ['quantity', 'price'],
      'RUB',
      tsvValid,
      validate: true,
      maxPasteRows: 200,
      pinnedWatermark: '81',
    );
    expect(rej, GridPasteOutcomeStatus.validationRejected);
    expect(session.pendingPaste!.appliedCount, 0);
    expect(session.pendingPaste!.maxPasteRows, 200);
    expect(session.pendingPaste!.pinnedWatermark, '81');
    expect(session.pendingPaste!.errors.single.rowIndex, 146);
    expect(session.pendingPaste!.errors.single.colIndex, 0);
    expect(session.pendingPaste!.errors.single.column, 'quantity');
    expect(session.pendingPaste!.errors.single.rawValue, '12,x');

    // 2. HTTP 503 preserves maxPasteRows=200 & pinnedWatermark='81' and retries with same clientOpId.
    nextStatus = 503;
    nextBody = {
      'type': 'urn:aifina:problem:studio:grid_busy',
      'code': 'aifina.studio.grid_busy',
      'status': 503,
      'title': 'Busy',
      'detail': 'Сервис временно недоступен',
      'retryable': true,
    };
    final s503 = await session.retryPendingPaste((q) {
      calls.add(q);
      return transport.formRequest(true, q);
    });
    expect(s503, GridPasteOutcomeStatus.unavailable);
    final op503 = session.pendingPaste!.clientOpId;
    expect(session.pendingPaste!.maxPasteRows, 200);
    expect(session.pendingPaste!.pinnedWatermark, '81');

    // 3. Timeout/unknown_outcome preserves clientOpId, maxPasteRows=200, pinnedWatermark='81'.
    final sUnknown = await session.retryPendingPaste((q) async {
      calls.add(q);
      throw TimeoutException('lost ack');
    });
    expect(sUnknown, GridPasteOutcomeStatus.unknownOutcome);
    expect(session.pendingPaste!.clientOpId, op503);
    expect(session.pendingPaste!.maxPasteRows, 200);
    expect(session.pendingPaste!.pinnedWatermark, '81');

    // 4. HTTP 409 preserves maxPasteRows=200 & pinnedWatermark='81'.
    nextStatus = 409;
    nextBody = {
      'type': 'urn:aifina:problem:studio:conflict',
      'code': 'aifina.studio.revision_conflict',
      'status': 409,
      'title': 'Conflict',
      'detail': 'Ревизия изменилась',
      'currentRevision': 'rev-9',
    };
    final s409 = await session.retryPendingPaste((q) {
      calls.add(q);
      return transport.formRequest(true, q);
    });
    expect(s409, GridPasteOutcomeStatus.revisionConflict);
    expect(session.pendingPaste!.maxPasteRows, 200);
    expect(session.pendingPaste!.pinnedWatermark, '81');

    // 5. HTTP 403 via HttpWsTransport clears cached server values while preserving pending paste.
    session.values['/rows/${_all200Rows.first}/price'] = _money('10000');
    nextStatus = 403;
    nextBody = {
      'type': 'urn:aifina:problem:auth:denied',
      'code': 'aifina.auth.permission_denied',
      'status': 403,
      'title': 'Forbidden',
      'detail': 'Нет доступа',
    };
    final s403 = await session.paste(
      (q) {
        calls.add(q);
        return transport.formRequest(true, q);
      },
      _all200Rows,
      ['quantity', 'price'],
      'RUB',
      tsvValid,
      validate: true,
      maxPasteRows: 200,
      pinnedWatermark: '81',
    );
    expect(s403, GridPasteOutcomeStatus.forbidden);
    expect(session.values, isEmpty);
    expect(session.rowRevisions, isEmpty);
    expect(session.pendingPaste!.maxPasteRows, 200);
    expect(session.pendingPaste!.pinnedWatermark, '81');
  });

  testWidgets('B04: buffer survives resolver exception & missing currency, and stale maxPasteRows resets when window omits it', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final tsv200 = _build200RowTsv(row147Qty: '1');
    _mockClipboard(tsv200);
    final sent = <Json>[];
    final sessionThrow = GridEditSession();

    // Resolver throws -> full 200-row buffer still preserved, 0 writes.
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: SingleChildScrollView(
            child: AxDataGrid(
              session: sessionThrow,
              compact: true,
              initialFilters: const {'currency': 'RUB'},
              columns: const [
                {'key': 'quantity', 'title': 'Количество', 'editable': true},
                {'key': 'price', 'title': 'Цена', 'editable': true},
              ],
              resolvePasteRowKeys: (_, _, _) async =>
                  throw StateError('resolver offline'),
              fetch: (q) async => _window80(
                epoch: q['queryEpoch'] as int,
                maxPasteRows: 200,
              ),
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
    expect(sessionThrow.pendingPaste, isNotNull);
    expect(sessionThrow.pendingPaste!.rawTsv.split('\n').length, 200);
    expect(sessionThrow.pendingPaste!.appliedCount, 0);
    expect(find.textContaining('resolver offline'), findsOneWidget);

    // Missing currency -> buffer still preserved, 0 writes.
    final sessionNoCur = GridEditSession();
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: SingleChildScrollView(
            child: AxDataGrid(
              key: const ValueKey('no-cur-paste'),
              session: sessionNoCur,
              compact: true,
              initialFilters: const {'accountId': 'acc_1'},
              columns: const [
                {'key': 'quantity', 'title': 'Количество', 'editable': true},
                {'key': 'price', 'title': 'Цена', 'editable': true},
              ],
              fetch: (q) async => _window80(
                epoch: q['queryEpoch'] as int,
                maxPasteRows: 200,
              ),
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
    expect(sessionNoCur.pendingPaste, isNotNull);
    expect(sessionNoCur.pendingPaste!.rawTsv.split('\n').length, 200);

    // Window switches from maxPasteRows: 200 -> omitted -> resets back to 80 and blocks 200 rows.
    var advertise200 = true;
    final sessionDowngrade = GridEditSession();
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: SingleChildScrollView(
            child: AxDataGrid(
              key: const ValueKey('cap-downgrade'),
              session: sessionDowngrade,
              compact: true,
              initialFilters: const {'currency': 'RUB'},
              columns: const [
                {'key': 'quantity', 'title': 'Количество', 'editable': true},
                {'key': 'price', 'title': 'Цена', 'editable': true},
              ],
              resolvePasteRowKeys: (_, _, _) async => _all200Rows,
              fetch: (q) async => _window80(
                epoch: q['queryEpoch'] as int,
                maxPasteRows: advertise200 ? 200 : null,
              ),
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
    advertise200 = false;
    await t.tap(find.text('Фильтры'));
    await t.pumpAndSettle();
    await t.tap(find.text('Apply filters'));
    await t.pumpAndSettle();
    await _focusFirstCellAndPaste(t);
    expect(sent, isEmpty);
    expect(sessionDowngrade.pendingPaste!.maxPasteRows, 80);
    expect(find.textContaining('80 строк'), findsOneWidget);
  });

  testWidgets('B05: O11 through standard AfFormRenderer applies 200 rows to 20000,00 RUB and re-reads doc A & doc B independently', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final tsvBad = _build200RowTsv(row147Qty: '12,x');
    _mockClipboard(tsvBad);
    final docStore = <String, ({int rows, String totalMinor, String rev})>{
      'doc_a': (rows: 200, totalMinor: '0', rev: 'rev-7'),
      'doc_b': (rows: 200, totalMinor: '50000', rev: 'rev-3'),
    };
    final sentA = <Json>[];
    final sessionA = GridEditSession();
    final sessionB = GridEditSession();

    final schema = UiSchemaV2.fromValidatedJson({
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': 'docs.goods_receipt',
      'revisionId': 'cst_01J00000000000000000000099',
      'title': 'Goods receipt',
      'root': {
        'id': 'root',
        'component': 'AfPage',
        'children': [
          {
            'id': 'grid',
            'component': 'AfDataGrid',
            'compact': true,
            'columns': [
              {'key': 'quantity', 'title': 'Количество', 'editable': true},
              {'key': 'price', 'title': 'Цена', 'editable': true},
            ],
          },
        ],
      },
    });

    Future<Json> fetchDoc(String docId, Json q) async {
      final d = docStore[docId]!;
      return _window80(
        epoch: q['queryEpoch'] as int,
        maxPasteRows: 200,
        revision: d.rev,
        totalMinor: d.totalMinor,
      );
    }

    await t.pumpWidget(
      AfFormRenderer(
        key: const ValueKey('form-doc-a'),
        schema: schema,
        gridSession: sessionA,
        initialFilters: const {'currency': 'RUB'},
        resolvePasteRowKeys: (startRowId, rowCount, watermark) async =>
            _all200Rows,
        window: (q) => fetchDoc('doc_a', q),
        edit: (q) async {
          sentA.add(q);
          final lines = (q['tsv'] as String).split('\n');
          expect(lines.length, 200);
          var sum = BigInt.zero;
          final patch = <Json>[];
          final rows = (q['rows'] as List<Object?>).cast<String>();
          for (var i = 0; i < 200; i++) {
            final parts = lines[i].split('\t');
            final qty = BigInt.parse(parts[0]);
            final minor = BigInt.parse(parts[1].replaceAll(',', ''));
            sum += qty * minor;
            patch.add({'path': '/rows/${rows[i]}/quantity', 'value': {'text': parts[0]}});
            patch.add({'path': '/rows/${rows[i]}/price', 'value': _money(minor.toString())});
          }
          docStore['doc_a'] = (
            rows: 200,
            totalMinor: sum.toString(),
            rev: 'rev-8',
          );
          patch.add({'path': '/totals/price', 'value': _money(sum.toString())});
          return {
            'ackClientOpId': q['clientOpId'],
            'revision': 'rev-8',
            'patch': patch,
          };
        },
      ),
    );
    await t.pumpAndSettle();

    await _focusFirstCellAndPaste(t);
    expect(sentA, isEmpty);
    expect(docStore['doc_a']!.totalMinor, '0');
    expect(docStore['doc_a']!.rev, 'rev-7');
    expect(docStore['doc_b']!.totalMinor, '50000');

    // Targeted single-cell edit via AfFormRenderer -> GridConflictPanel.
    final cellFixKey = ValueKey('grid-cell-fix-/rows/${_all200Rows[146]}/quantity');
    await t.enterText(
      find.descendant(
        of: find.byKey(cellFixKey),
        matching: find.byType(EditableText),
      ),
      '1',
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('grid-retry-paste')));
    await t.pumpAndSettle();

    expect(sentA.length, 1);
    expect((sentA.single['rows'] as List<Object?>).length, 200);
    expect(docStore['doc_a']!.totalMinor, '2000000');
    expect(docStore['doc_a']!.rev, 'rev-8');
    expect(sessionA.values['/totals/price']?['minor'], '2000000');
    expect(docStore['doc_b']!.totalMinor, '50000');
    expect(docStore['doc_b']!.rev, 'rev-3');

    // Re-read both doc A and doc B independently through AfFormRenderer.
    final rereadA = await fetchDoc('doc_a', {'queryEpoch': 2});
    final rereadB = await fetchDoc('doc_b', {'queryEpoch': 1});
    expect(
      ((rereadA['pinnedFooterRows'] as List<Object?>).first as Json)['price'],
      _money('2000000'),
    );
    expect(
      ((rereadB['pinnedFooterRows'] as List<Object?>).first as Json)['price'],
      _money('50000'),
    );
    expect(rereadA['pinnedWatermark'], '81');
    expect(sessionB.pendingPaste, isNull);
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
