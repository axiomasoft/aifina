import 'dart:async';

import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:aifina_client/src/grid/ax_data_grid.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _rowA1 = 'row_01J00000000000000000000011';
const _rowA2 = 'row_01J00000000000000000000012';
const _docA = 'doc_01J00000000000000000000101';
const _docB = 'doc_01J00000000000000000000102';

Json _money(String minor, [String currency = 'RUB']) => {
  'minor': minor,
  'currency': currency,
};

Json _gridWindow({
  required int epoch,
  required List<Json> rows,
  List<Json>? footer,
}) => {
  'queryEpoch': epoch,
  'pinnedWatermark': '10',
  'cursor': null,
  'pinnedFooterRows': footer ?? <Json>[],
  'rows': rows,
};

UiSchemaV2 _moneyFormSchema({
  required String revisionId,
  String? currency,
  String? rowId,
  bool requiredField = false,
}) => UiSchemaV2.fromValidatedJson({
  'schemaVersion': 'aifina.ui/v2',
  'schemaId': 'ledger.manual_memo',
  'revisionId': revisionId,
  'title': 'Direct entry',
  'root': {
    'id': 'root',
    'component': 'AfPage',
    'children': [
      {
        'id': 'form',
        'component': 'AfForm',
        'children': [
          {
            'id': 'amount',
            'component': 'AfField',
            'bind': '/amount',
            'fieldKind': 'money',
            'label': 'Сумма (копейки)',
            if (currency != null) 'currency': currency,
            if (rowId != null) 'rowId': rowId,
            if (requiredField) 'required': true,
          },
        ],
      },
    ],
  },
});

void main() {
  testWidgets('O2: AxDataGrid handles RUB decimals, Unicode minus, zero, rejects 1,005 and missing currency', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final sent = <Json>[];
    var currentMinor = '10000';
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AxDataGrid(
            initialFilters: const {'currency': 'RUB'},
            compact: true,
            columns: const [
              {'key': 'amount', 'title': 'Сумма', 'editable': true, 'required': true},
            ],
            fetch: (q) async => _gridWindow(
              epoch: q['queryEpoch'] as int,
              rows: [
                {
                  'rowId': _rowA1,
                  'revision': 'rev-1',
                  'cells': {'amount': _money(currentMinor)},
                },
              ],
            ),
            edit: (q) async {
              sent.add(q);
              final tsv = q['tsv'] as String;
              currentMinor = switch (tsv) {
                '100' || '100,00' => '10000',
                '-1,25' => '-125',
                '0' => '0',
                _ => throw FormatException('Unexpected tsv: $tsv'),
              };
              return {
                'ackClientOpId': q['clientOpId'],
                'revision': 'rev-2',
                'patch': [
                  {'path': '/rows/$_rowA1/amount', 'value': _money(currentMinor)},
                ],
              };
            },
          ),
        ),
      ),
    );
    await t.pumpAndSettle();

    Future<void> editCell(String value) async {
      await t.tap(find.textContaining('RUB').first);
      await t.pump(const Duration(milliseconds: 400));
      await t.pumpAndSettle();
      await t.sendKeyEvent(LogicalKeyboardKey.f2);
      await t.pumpAndSettle();
      await t.enterText(find.byType(EditableText), value);
      await t.sendKeyEvent(LogicalKeyboardKey.enter);
      await t.pumpAndSettle();
    }

    await editCell('100');
    expect(sent.last['tsv'], '100');
    expect(find.text('100,00 RUB'), findsOneWidget);

    await editCell('100,00');
    expect(sent.last['tsv'], '100,00');
    expect(find.text('100,00 RUB'), findsOneWidget);

    await editCell('\u22121,25');
    expect(sent.last['tsv'], '-1,25');
    expect(find.text('\u22121,25 RUB'), findsOneWidget);

    await editCell('0');
    expect(sent.last['tsv'], '0');
    expect(find.text('0,00 RUB'), findsOneWidget);

    final countBeforeBad = sent.length;
    await editCell('1,005');
    expect(sent.length, countBeforeBad);
    expect(find.byKey(const ValueKey('grid-recovery-panel')), findsOneWidget);
    expect(find.byKey(const ValueKey('grid-recovery-summary')), findsOneWidget);
    expect(find.textContaining('1,005'), findsWidgets);

    await t.tap(find.byKey(const ValueKey('grid-discard-paste')));
    await t.pumpAndSettle();

    // Required empty cell rejected with row/field message and liveRegion.
    await t.tap(find.text('0,00 RUB'));
    await t.pump(const Duration(milliseconds: 400));
    await t.pumpAndSettle();
    await t.sendKeyEvent(LogicalKeyboardKey.f2);
    await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText), '5');
    await t.enterText(find.byType(EditableText), '');
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();
    expect(sent.length, countBeforeBad);
    expect(find.byKey(const ValueKey('grid-warning')), findsOneWidget);
    expect(find.textContaining('обязательное значение'), findsOneWidget);
    expect(find.textContaining('Сумма'), findsWidgets);

    // Missing currency fails closed instead of silently defaulting to EUR.
    final noCurrencySent = <Json>[];
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AxDataGrid(
            key: const ValueKey('no-currency-grid'),
            initialFilters: const {'accountId': 'acc_1'},
            compact: true,
            columns: const [
              {'key': 'amount', 'title': 'Сумма', 'editable': true},
            ],
            fetch: (q) async => _gridWindow(
              epoch: q['queryEpoch'] as int,
              rows: [
                {
                  'rowId': _rowA1,
                  'cells': {'amount': {'text': '—'}},
                },
              ],
            ),
            edit: (q) async {
              noCurrencySent.add(q);
              return {'ackClientOpId': q['clientOpId'], 'patch': []};
            },
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('—'));
    await t.pump(const Duration(milliseconds: 400));
    await t.pumpAndSettle();
    await t.sendKeyEvent(LogicalKeyboardKey.f2);
    await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText), '50');
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();
    expect(noCurrencySent, isEmpty);
    expect(find.byKey(const ValueKey('grid-warning')), findsOneWidget);
    expect(find.textContaining('валюта'), findsOneWidget);
  });

  testWidgets('O2/O8: AfFormRenderer rejects missing currency, isolates two docs, deduplicates Enter+blur, reads exact patch path', (t) async {
    final sentA = <Json>[];
    final sentB = <Json>[];
    final delayed = Completer<Json>();

    // Missing currency never falls back to EUR.
    await t.pumpWidget(
      AfFormRenderer(
        schema: _moneyFormSchema(revisionId: 'cst_01J00000000000000000000001'),
        edit: (q) async {
          sentA.add(q);
          return {'ackClientOpId': q['clientOpId'], 'patch': []};
        },
      ),
    );
    await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText), '100');
    await t.testTextInput.receiveAction(TextInputAction.done);
    await t.pumpAndSettle();
    expect(sentA, isEmpty);
    expect(find.textContaining('Не задана валюта поля'), findsOneWidget);

    // Two docs with the same schemaId and distinct rowIds; total patch arrives FIRST.
    await t.pumpWidget(
      Column(
        children: [
          Expanded(
            child: AfFormRenderer(
              schema: _moneyFormSchema(
                revisionId: 'cst_01J00000000000000000000011',
                currency: 'RUB',
                rowId: _docA,
              ),
              edit: (q) {
                sentA.add(q);
                return delayed.future;
              },
            ),
          ),
          Expanded(
            child: AfFormRenderer(
              schema: _moneyFormSchema(
                revisionId: 'cst_01J00000000000000000000012',
                currency: 'RUB',
                rowId: _docB,
              ),
              edit: (q) async {
                sentB.add(q);
                return {
                  'ackClientOpId': q['clientOpId'],
                  'patch': [
                    {'path': '/totals/amount', 'value': _money('1600')},
                    {'path': '/rows/$_docB/amount', 'value': _money('900')},
                  ],
                };
              },
            ),
          ),
        ],
      ),
    );
    await t.pumpAndSettle();

    final fields = find.byType(EditableText);
    await t.enterText(fields.at(0), '24050');
    await t.testTextInput.receiveAction(TextInputAction.done);
    // Simultaneous blur while first request is still in flight must NOT submit twice.
    t.widget<EditableText>(fields.at(0)).focusNode.unfocus();
    await t.pump();
    expect(sentA.length, 1);
    expect(sentA.single['rowId'], _docA);
    expect((sentA.single['value'] as Json)['currency'], 'RUB');

    delayed.complete({
      'ackClientOpId': sentA.single['clientOpId'],
      'patch': [
        {'path': '/totals/amount', 'value': _money('34050')},
        {'path': '/rows/$_docA/amount', 'value': _money('24050')},
      ],
    });
    await t.pumpAndSettle();
    expect(t.widget<EditableText>(fields.at(0)).controller.text, '24050');

    await t.enterText(fields.at(1), '900');
    await t.testTextInput.receiveAction(TextInputAction.done);
    await t.pumpAndSettle();
    expect(sentB.length, 1);
    expect(sentB.single['rowId'], _docB);
    expect(t.widget<EditableText>(fields.at(1)).controller.text, '900');

    // Patch with paths that omits target path fails closed instead of showing total.
    await t.pumpWidget(
      AfFormRenderer(
        schema: _moneyFormSchema(
          revisionId: 'cst_01J00000000000000000000013',
          currency: 'RUB',
          rowId: _docA,
        ),
        edit: (q) async => {
          'ackClientOpId': q['clientOpId'],
          'patch': [
            {'path': '/totals/amount', 'value': _money('99999')},
          ],
        },
      ),
    );
    await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText), '500');
    await t.testTextInput.receiveAction(TextInputAction.done);
    await t.pumpAndSettle();
    expect(find.textContaining('Ответ не содержит поле /rows/$_docA/amount'), findsOneWidget);
  });

  testWidgets('O8: AxDataGrid deduplicates Enter+blur, reads a2.amount when total comes first, and keeps cursor on a2', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final sent = <Json>[];
    final delayed = Completer<Json>();
    const totalMinor = '34000';
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AxDataGrid(
            initialFilters: const {'currency': 'RUB'},
            compact: true,
            columns: const [
              {'key': 'amount', 'title': 'Сумма', 'editable': true},
            ],
            fetch: (q) async => _gridWindow(
              epoch: q['queryEpoch'] as int,
              rows: [
                {
                  'rowId': _rowA1,
                  'revision': 'rev-1',
                  'cells': {'amount': _money('10000')},
                },
                {
                  'rowId': _rowA2,
                  'revision': 'rev-1',
                  'cells': {'amount': _money('24000')},
                },
              ],
              footer: [
                {'amount': _money(totalMinor)},
              ],
            ),
            edit: (q) {
              sent.add(q);
              return delayed.future;
            },
          ),
        ),
      ),
    );
    await t.pumpAndSettle();

    await t.tap(find.text('240,00 RUB'));
    await t.pump(const Duration(milliseconds: 400));
    await t.pumpAndSettle();
    await t.sendKeyEvent(LogicalKeyboardKey.f2);
    await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText), '240,50');
    final editorFocus = t.widget<EditableText>(find.byType(EditableText)).focusNode;
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    editorFocus.unfocus();
    await t.pump();

    expect(sent.length, 1);
    expect(sent.single['rows'], [_rowA2]);
    expect(sent.single['tsv'], '240,50');

    delayed.complete({
      'ackClientOpId': sent.single['clientOpId'],
      'revision': 'rev-2',
      'patch': [
        {'path': '/totals/amount', 'value': _money('34050')},
        {'path': '/rows/$_rowA2/amount', 'value': _money('24050')},
        {'path': '/rows/$_rowA1/amount', 'value': _money('10000')},
      ],
    });
    await t.pumpAndSettle();
    expect(find.text('240,50 RUB'), findsOneWidget);
    expect(find.text('100,00 RUB'), findsOneWidget);
    // Selection Semantics remains on row a2 (second row, containing 240,50 RUB), never jumped to a1.
    final selectedA2 = find.ancestor(
      of: find.text('240,50 RUB'),
      matching: find.byWidgetPredicate((w) => w is Semantics && w.properties.selected == true),
    );
    expect(selectedA2, findsOneWidget);
    final selectedA1 = find.ancestor(
      of: find.text('100,00 RUB'),
      matching: find.byWidgetPredicate((w) => w is Semantics && w.properties.selected == true),
    );
    expect(selectedA1, findsNothing);
  });

  testWidgets('O13: F2 -> К -> F4 -> Esc -> button select keeps editor, blocks shell hotkey, and returns focus on narrow screen', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final shellCommands = <String>[];
    final sent = <Json>[];
    var warehouse = 'Склад №1';
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: Focus(
            onKeyEvent: (_, event) {
              final ctx = FocusManager.instance.primaryFocus?.context;
              final inTextInput = ctx != null &&
                  (ctx.widget is EditableText ||
                      ctx.findAncestorWidgetOfExactType<EditableText>() != null);
              if (!inTextInput &&
                  event is KeyDownEvent &&
                  (event.character == 'К' || event.character == 'к')) {
                shellCommands.add('triggered');
                return KeyEventResult.handled;
              }
              return KeyEventResult.ignored;
            },
            child: AxDataGrid(
              initialFilters: const {'currency': 'RUB'},
              compact: true,
              columns: const [
                {
                  'key': 'warehouse',
                  'title': 'Склад',
                  'kind': 'text',
                  'editable': true,
                  'options': [
                    {'label': 'Склад Центральный', 'value': 'Склад Центральный'},
                    {'label': 'Склад Северный', 'value': 'Склад Северный'},
                  ],
                },
                {'key': 'amount', 'title': 'Сумма', 'editable': true},
              ],
              fetch: (q) async => _gridWindow(
                epoch: q['queryEpoch'] as int,
                rows: [
                  {
                    'rowId': _rowA1,
                    'cells': {
                      'warehouse': {'text': 'Склад А'},
                      'amount': _money('10000'),
                    },
                  },
                  {
                    'rowId': _rowA2,
                    'cells': {
                      'warehouse': {'text': warehouse},
                      'amount': _money('20000'),
                    },
                  },
                ],
              ),
              edit: (q) async {
                sent.add(q);
                warehouse = q['tsv'] as String;
                return {
                  'ackClientOpId': q['clientOpId'],
                  'patch': [
                    {'path': '/rows/$_rowA2/warehouse', 'value': {'text': warehouse}},
                  ],
                };
              },
            ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Select row 2 warehouse cell.
    await t.tap(find.text('Склад №1'));
    await t.pump(const Duration(milliseconds: 400));
    await t.pumpAndSettle();

    // F2 -> type 'К' (must focus real EditableText and NOT trigger shell command!).
    await t.sendKeyEvent(LogicalKeyboardKey.f2);
    await t.pumpAndSettle();
    final primaryCtx = FocusManager.instance.primaryFocus?.context;
    expect(
      primaryCtx != null &&
          (primaryCtx.widget is EditableText ||
              primaryCtx.findAncestorWidgetOfExactType<EditableText>() != null),
      isTrue,
    );
    await t.sendKeyEvent(LogicalKeyboardKey.keyR, character: 'К');
    await t.enterText(find.byType(EditableText), 'К');
    await t.pumpAndSettle();
    expect(shellCommands, isEmpty);
    expect(t.widget<EditableText>(find.byType(EditableText)).controller.text, 'К');

    // F4 opens picker while keeping editor draft intact.
    await t.sendKeyEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('grid-picker-panel')), findsOneWidget);
    expect(find.text('Склад Центральный'), findsOneWidget);

    // Esc closes ONLY the picker and restores focus to the active editor with 'К'.
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('grid-picker-panel')), findsNothing);
    final editorAfterEsc = t.widget<EditableText>(find.byType(EditableText));
    expect(editorAfterEsc.controller.text, 'К');
    expect(editorAfterEsc.focusNode.hasFocus, isTrue);

    // Reopen picker with F4 and choose warehouse by button.
    await t.sendKeyEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('grid-picker-option-Склад Центральный')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('grid-picker-panel')), findsNothing);
    expect(sent.single['rows'], [_rowA2]);
    expect(sent.single['tsv'], 'Склад Центральный');
    expect(find.text('Склад Центральный'), findsOneWidget);

    // Narrow screen: open picker on F4 and return via explicit back button.
    await t.binding.setSurfaceSize(const Size(390, 844));
    await t.pumpAndSettle();
    await t.sendKeyEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('grid-picker-panel')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('grid-picker-close')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('grid-picker-panel')), findsNothing);

    // Esc while editing (without picker) cancels active edit without jumping to (0,0).
    await t.sendKeyEvent(LogicalKeyboardKey.f2);
    await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText), '999');
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byType(EditableText), findsNothing);
    expect(sent.length, 1);
    expect(
      find.ancestor(
        of: find.text('Склад Центральный'),
        matching: find.byWidgetPredicate((w) => w is Semantics && w.properties.selected == true),
      ),
      findsOneWidget,
    );
  });

  testWidgets('Row disappearing before commit refuses to write to neighboring row', (t) async {
    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final sent = <Json>[];
    final key = GlobalKey();
    var dropFirstRow = false;
    await t.pumpWidget(
      StatefulBuilder(
        builder: (context, setState) => AfAppRoot(
          home: AfPage(
            body: Column(
              children: [
                AfButton(
                  key: const ValueKey('reload-drop'),
                  onPressed: () {
                    dropFirstRow = true;
                    setState(() {});
                  },
                  child: const Text('Reload'),
                ),
                AxDataGrid(
                  key: key,
                  initialFilters: dropFirstRow
                      ? const {'currency': 'RUB', 'accountId': 'acc_reload'}
                      : const {'currency': 'RUB'},
                  compact: true,
                  columns: const [
                    {'key': 'amount', 'title': 'Сумма', 'editable': true},
                  ],
                  fetch: (q) async => _gridWindow(
                    epoch: q['queryEpoch'] as int,
                    rows: [
                      if (!dropFirstRow)
                        {
                          'rowId': _rowA1,
                          'cells': {'amount': _money('10000')},
                        },
                      {
                        'rowId': _rowA2,
                        'cells': {'amount': _money('20000')},
                      },
                    ],
                  ),
                  edit: (q) async {
                    sent.add(q);
                    return {'ackClientOpId': q['clientOpId'], 'patch': []};
                  },
                ),
              ],
            ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('100,00 RUB'));
    await t.pump(const Duration(milliseconds: 400));
    await t.pumpAndSettle();
    await t.sendKeyEvent(LogicalKeyboardKey.f2);
    await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText), '150,00');
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();

    // Reload drops row A1; subsequent state must show only row A2 with zero writes to A2.
    await t.tap(find.byKey(const ValueKey('reload-drop')));
    await t.pumpAndSettle();
    expect(sent, isEmpty);
    expect(find.text('200,00 RUB'), findsOneWidget);
  });
}
