import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/grid/ax_data_grid.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:aifina_contracts/aifina_contracts.dart' show UiSchemaV2;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:two_dimensional_scrollables/two_dimensional_scrollables.dart';

const filters = <String, Object?>{
  'accountId': 'acc_01J00000000000000000000051',
  'currency': 'EUR',
  'bookCode': 'MGMT',
  'period': {'start': '2026-03-01', 'end': '2026-03-31'},
};
const total = '9007199254740993';
Json money(String minor) => {'currency': 'EUR', 'minor': minor};
Json key(int n) => {
  'sortKey': '7/${n.toString().padLeft(8, '0')}',
  'ulid': 'jln_${n.toString().padLeft(26, '0')}',
};
Json page(int epoch, {int start = 0, int count = 80, int size = 160}) => {
  'queryEpoch': epoch,
  'pinnedWatermark': '7',
  'pinnedFooterRows': [
    {'debit': money(total)},
  ],
  'cursor': start + count < size ? key(start + count - 1) : null,
  'rows': List<Json>.generate(
    count,
    (i) => <String, Object?>{
      'key': key(start + i),
      'cells': {
        'date': {'text': i < 2 ? '2026-03-01' : '2026-03-02'},
        'debit': money(i < 2 ? '17' : '25'),
      },
    },
  ),
};

Widget grid(GridCall fetch) => AfAppRoot(
  home: AfPage(
    body: AxDataGrid(
      initialFilters: filters,
      fetch: fetch,
      columns: const [
        {'key': 'date', 'title': 'Date'},
        {'key': 'debit', 'title': 'Debit'},
      ],
    ),
  ),
);

Future<void> tap(WidgetTester t, String label) async {
  final cell = find.descendant(of: find.byType(TableView), matching: find.text(label));
  await t.tap((cell.evaluate().isEmpty ? find.text(label) : cell).first);
  await t.pumpAndSettle();
}

void main() {
  for (final size in [100000, 150000, 1000000]) {
    test('Walk $size rows and replay 200 seeded seeks via exclusive cursors', () async {
      var first = true;
      final source = AxWindowedGridSource((q) async {
        final cursor = q['cursor'] as Json?;
        final start = cursor == null ? 0 : int.parse((cursor['sortKey'] as String).substring(2)) + 1;
        if (q['limit'] != 80 || q['pinnedWatermark'] != (first ? null : '7') || q.containsKey('offset')) {
          throw StateError('Unexpected window request');
        }
        first = false;
        return page(q['queryEpoch'] as int, start: start, size: size);
      })..reset(filters);
      var windows = 0, rows = 0;
      Future<Object?> seek(int target) async {
        final result = (await source.page(target ~/ 80))!;
        if (source.residentWindows > windows) windows = source.residentWindows;
        if (source.residentRows > rows) rows = source.residentRows;
        final row = (result['rows'] as List<Json>)[target % 80];
        return (row['key'] as Json)['ulid'];
      }

      for (var i = 0; i < size; i += 80) {
        if (await seek(i) != key(i)['ulid']) throw StateError('Missing boundary at $i');
      }
      expect(source.lastWindow, size ~/ 80 - 1);
      var seed = 0x519b;
      for (var i = 0; i < 200; i++) {
        seed = (seed * 1664525 + 1013904223) & 0xffffffff;
        final target = i < 5 ? [0, 50000, size - 1, 79, 80][i] : seed % size;
        expect(await seek(target), key(target)['ulid']);
      }
      expect([windows, rows], [3, 240]);
    });
  }

  test('Oversized windows and pin drift are rejected before caching', () async {
    final source = AxWindowedGridSource(
      (q) async => q['cursor'] == null ? page(1) : {...page(1, start: 80), 'pinnedWatermark': '8'},
    )..reset(filters);
    await source.page(0);
    await expectLater(source.page(1), throwsFormatException);
    expect(source.residentRows, 80);
    final large = AxWindowedGridSource((_) async => page(1, count: 81))..reset(filters);
    await expectLater(large.page(0), throwsFormatException);
    expect(large.residentWindows, 0);
  });

  testWidgets('Density, keyboard, three pivot levels and pinned totals', (t) async {
    final calls = <Object?>[];
    await t.pumpWidget(
      grid((q) async {
        calls.add(q['cursor']);
        return page(1, start: q['cursor'] == null ? 0 : 80);
      }),
    );
    await t.pumpAndSettle();
    final selected = find.descendant(
      of: find.byType(TableView),
      matching: find.byWidgetPredicate((w) => w is Semantics && w.properties.selected == true),
    );
    Finder active(String label) => find.descendant(of: selected, matching: find.text(label));
    Future<void> press(LogicalKeyboardKey key) async {
      await t.sendKeyEvent(key);
      await t.pumpAndSettle();
    }

    expect(find.text('90\u00a0071\u00a0992\u00a0547\u00a0409,93 EUR'), findsOneWidget);
    expect(find.text('0,25 EUR').evaluate().length, lessThan(40));
    await tap(t, '2026-03-01');
    expect(t.getSize(selected).height, 44);
    await press(LogicalKeyboardKey.arrowRight);
    expect(active('0,17 EUR'), findsOneWidget);
    await tap(t, 'Compact');
    expect(t.getSize(selected).height, 28);
    expect(active('0,17 EUR'), findsOneWidget);
    await tap(t, '0,17 EUR');
    await press(LogicalKeyboardKey.tab);
    expect(active('2026-03-01'), findsOneWidget);
    await press(LogicalKeyboardKey.enter);
    expect(active('2026-03-02'), findsOneWidget);
    await press(LogicalKeyboardKey.end);
    expect(active('0,25 EUR'), findsOneWidget);
    await press(LogicalKeyboardKey.pageDown);
    await press(LogicalKeyboardKey.pageUp);
    expect(calls, [null, key(79)]);
    await tap(t, 'Date pivot');
    for (final label in ['2026-03-01', '2026-03', '2026']) {
      await tap(t, label);
      expect(find.text('0,17 EUR'), findsNothing);
      expect(find.text('90\u00a0071\u00a0992\u00a0547\u00a0409,93 EUR'), findsOneWidget);
    }
    for (final label in ['2026', '2026-03', '2026-03-01']) {
      await tap(t, label);
    }
    expect(find.text('0,17 EUR'), findsNWidgets(2));
    expect(calls, [null, key(79)]);
  });

  testWidgets('Reversed failures keep the latest retry usable', (t) async {
    final old = Completer<Json>(), latest = Completer<Json>();
    final calls = <Object?>[];
    await t.pumpWidget(
      grid((q) {
        calls.add(q['queryEpoch']);
        return switch (calls.length) {
          1 => old.future,
          2 => latest.future,
          _ => Future.value(page(2)),
        };
      }),
    );
    await tap(t, 'Apply filters');
    latest.completeError(StateError('current failure'));
    await t.pump();
    old.completeError(StateError('obsolete failure'));
    await t.pump();
    expect(find.textContaining('obsolete failure'), findsNothing);
    await t.tap(find.textContaining('current failure'));
    await t.pumpAndSettle();
    expect(find.textContaining('Retry'), findsNothing);
    expect(find.text('90\u00a0071\u00a0992\u00a0547\u00a0409,93 EUR'), findsOneWidget);
    expect(calls, [1, 2, 2]);
  });

  testWidgets('Composition, caret, reversed acknowledgements and late failure', (t) async {
    final schema = jsonDecode(
      File('../../crates/aifina-studio/src/adapters/account_card.json').readAsStringSync(),
    ) as Json;
    final edits = <Json>[];
    final replies = List.generate(3, (_) => Completer<Json>());
    await t.pumpWidget(
      AfFormRenderer(
        schema: UiSchemaV2.fromValidatedJson(schema),
        initialFilters: filters,
        window: (_) async => page(1),
        edit: (q) {
          edits.add(q);
          return replies[edits.length - 1].future;
        },
      ),
    );
    await t.pumpAndSettle();
    final field = find.byType(EditableText).first;
    await t.showKeyboard(field);
    t.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: '1',
        selection: TextSelection.collapsed(offset: 1),
        composing: TextRange(start: 0, end: 1),
      ),
    );
    await t.testTextInput.receiveAction(TextInputAction.done);
    expect(edits, isEmpty);
    for (final text in ['17', '91', '1234']) {
      await t.enterText(field, text);
      await t.testTextInput.receiveAction(TextInputAction.done);
    }
    final editor = t.widget<EditableText>(field);
    const selection = TextSelection(baseOffset: 1, extentOffset: 3);
    editor.controller.selection = selection;
    void reply(int i, String minor) => replies[i].complete({
      'ackClientOpId': edits[i]['clientOpId'],
      'patch': [
        {'value': money(minor)},
      ],
    });
    reply(2, '12345');
    await t.pump();
    reply(1, '91');
    replies.first.completeError(StateError('obsolete'));
    await t.pump();
    expect(edits.map((e) => (e['value'] as Json)['minor']), ['17', '91', '1234']);
    expect(editor.focusNode.hasFocus, isTrue);
    expect(editor.controller.text, '12345');
    expect(editor.controller.selection, selection);
    expect(find.textContaining('obsolete'), findsNothing);
  });
}
