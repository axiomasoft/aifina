import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/workbench/detail_split_doc_workbench.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _docId = 'doc_01J00000000000000000000340';
const _line1 = 'lin_01J00000000000000000000001';
const _line2 = 'lin_01J00000000000000000000002';
const _cmdId = 'cmd_01J00000000000000000000099';

PersonaJson _chiefScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
}

PersonaJson _twoLineDraft({
  String orgId = _orgA,
  Map<String, Object?>? resources,
  bool includeOcrLineIds = true,
}) => {
  'id': _docId,
  'orgId': orgId,
  'revision': 1,
  'docKind': 'Поступление',
  'number': 'УПД-340',
  'date': '2026-12-24',
  'cmdId': _cmdId,
  'idempotencyKey': 'post-$_cmdId',
  'resources': resources,
  'ocrBoxes': includeOcrLineIds
      ? [
          {'field': 'doc_number', 'label': 'Номер'},
          {'lineId': _line2, 'label': 'Скан строки 2'},
          {'lineId': _line1, 'label': 'Скан строки 1'},
        ]
      : [
          {'field': 'doc_number', 'label': 'Номер'},
        ],
  'lines': [
    {'id': _line1, 'lineNo': 1, 'amount': {'minor': '10000', 'currency': 'RUB'}},
    {'id': _line2, 'lineNo': 2, 'amount': {'minor': '24050', 'currency': 'RUB'}},
  ],
};

PersonaJson _page({
  String orgId = _orgA,
  PersonaJson? draft,
}) => {
  'orgId': orgId,
  'screen': _chiefScreen(),
  'drafts': [draft ?? _twoLineDraft(orgId: orgId)],
  'dimensions': [
    {'warehouse': 'whs_main', 'variant': 'sku_one'},
    {'warehouse': 'whs_second', 'variant': 'sku_two'},
  ],
  'queueCount': 1,
  'queueComplete': true,
};

class _FakeTransport implements PersonaTransport {
  _FakeTransport({this.onLoad, this.onPost});

  final Future<PersonaJson> Function(String screen, String term)? onLoad;
  final Future<PersonaJson> Function(PersonaJson draft)? onPost;
  final postedPayloads = <PersonaJson>[];

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (onLoad != null) return onLoad!(screen, term);
    if (screen == 'studio.journal') {
      return {'journalEntryId': 'jrn_01J00000000000000000000001'};
    }
    return _page();
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    postedPayloads.add(jsonDecode(jsonEncode(draft)) as PersonaJson);
    if (onPost != null) return onPost!(draft);
    return {'aggregateId': draft['id'], 'cmdReceiptId': _cmdId};
  }
}

Future<void> _pumpWorkbench(
  WidgetTester t, {
  required PersonaJson page,
  required PersonaTransport api,
  String orgId = _orgA,
  Key? key,
}) async {
  await t.binding.setSurfaceSize(const Size(1366, 768));
  addTearDown(() => t.binding.setSurfaceSize(null));
  await t.pumpWidget(
    AfAppRoot(
      home: AfPage(
        body: DetailSplitDocWorkbench(
          key: key,
          page: page,
          api: api,
          orgId: orgId,
          active: true,
          bookmark: (_) {},
        ),
      ),
    ),
  );
  await t.pumpAndSettle();
}

void main() {
  testWidgets('K4: OCR key match, missing second warehouse error, F4 fix, TSV fix, and 340,50 total with unsaved status', (t) async {
    final api = _FakeTransport();
    final draft = _twoLineDraft(
      resources: {
        _line1: {
          'scopeKind': 'STOCK_SKU',
          'warehouseId': 'whs_main',
          'itemVariantId': 'sku_one',
        },
      },
    );
    await _pumpWorkbench(t, page: _page(draft: draft), api: api);

    // Unsaved draft badge and exact minor-unit total 100,00 + 240,50 = 340,50 RUB.
    expect(find.byKey(const ValueKey('chief_detail_draft_status')), findsOneWidget);
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_total'))).data, 'Итого: 340,50 RUB');

    // Line 2 shows missing warehouse error; line 1 stays clean with its warehouse.
    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line1')), findsNothing);
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line1'))).data,
      'Selected whs_main / sku_one',
    );
    expect(api.postedPayloads, isEmpty);

    // OCR scan box matches line 2 by lineId key even though listed before line 1.
    await t.tap(find.byKey(const ValueKey('chief_ocr_line_$_line2')));
    await t.pumpAndSettle();
    expect(
      t.widget<Focus>(find.byKey(const ValueKey('chief_line_${_docId}_2'))).focusNode!.hasFocus,
      isTrue,
    );

    // Fix line 2 via F4 without altering line 1.
    await t.sendKeyDownEvent(LogicalKeyboardKey.f4);
    await t.sendKeyUpEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    expect(find.text('Line dimensions'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_dim_pick_${_line1}_whs_main_sku_one')), findsNothing);
    await t.tap(find.byKey(const ValueKey('chief_dim_pick_${_line2}_whs_second_sku_two')));
    await t.pumpAndSettle();

    // Error cleared, both warehouses & both amounts & 340,50 total intact, still unsaved.
    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsNothing);
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line1'))).data,
      'Selected whs_main / sku_one',
    );
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line2'))).data,
      'Selected whs_second / sku_two',
    );
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_total'))).data, 'Итого: 340,50 RUB');
    expect(find.byKey(const ValueKey('chief_detail_draft_status')), findsOneWidget);

    // Repeat via TSV: first with empty warehouse on line 2 (must error & keep line 1 intact).
    await t.tap(find.byKey(const ValueKey('chief_tsv_toggle_btn')));
    await t.pumpAndSettle();
    final tsvField = find.descendant(
      of: find.byKey(const ValueKey('chief_tsv_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(tsvField, '$_line1\twhs_main\tsku_one\n$_line2\t\tsku_two');
    await t.tap(find.byKey(const ValueKey('chief_tsv_apply_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsOneWidget);
    expect(
      t.widget<Focus>(find.byKey(const ValueKey('chief_line_${_docId}_2'))).focusNode!.hasFocus,
      isTrue,
    );
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line1'))).data,
      'Selected whs_main / sku_one',
    );
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_total'))).data, 'Итого: 340,50 RUB');

    // Valid TSV clears line 2 error and keeps both warehouses and 340,50 total.
    await t.enterText(tsvField, '$_line1\twhs_main\tsku_one\n$_line2\twhs_second\tsku_two');
    await t.tap(find.byKey(const ValueKey('chief_tsv_apply_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsNothing);
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line2'))).data,
      'Selected whs_second / sku_two',
    );
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_total'))).data, 'Итого: 340,50 RUB');
    expect(api.postedPayloads, isEmpty);
    expect(t.takeException(), isNull);
  });

  testWidgets('Server 422 on line 2 restores focus by lineId, preserves line 1, and retry posts cleanly', (t) async {
    var calls = 0;
    final api = _FakeTransport(
      onPost: (draft) async {
        calls++;
        if (calls == 1) {
          throw const ProblemDetails(
            type: 'urn:axioma:problem:validation:invalid-payload',
            status: 422,
            code: 'aifina.validation.invalid_payload',
            title: 'Invalid dimension',
            detail: 'resource required for second line',
            traceId: 'trace-422',
            fieldErrors: [
              FieldViolationDto(
                fieldPointer: '/resources/$_line2',
                code: 'invalid_dimension',
                message: 'Склад второй строки не найден',
              ),
            ],
          );
        }
        return {'aggregateId': draft['id'], 'cmdReceiptId': _cmdId};
      },
    );
    final draft = _twoLineDraft(
      resources: {
        _line1: {
          'scopeKind': 'STOCK_SKU',
          'warehouseId': 'whs_main',
          'itemVariantId': 'sku_one',
        },
        _line2: {
          'scopeKind': 'STOCK_SKU',
          'warehouseId': 'whs_bad',
          'itemVariantId': 'sku_two',
        },
      },
    );
    await _pumpWorkbench(t, page: _page(draft: draft), api: api);

    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();

    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2'))).data,
      'Склад второй строки не найден',
    );
    expect(
      t.widget<Focus>(find.byKey(const ValueKey('chief_line_${_docId}_2'))).focusNode!.hasFocus,
      isTrue,
    );
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line1'))).data,
      'Selected whs_main / sku_one',
    );
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_total'))).data, 'Итого: 340,50 RUB');

    // Fix line 2 via F4 and retry post.
    await t.sendKeyDownEvent(LogicalKeyboardKey.f4);
    await t.sendKeyUpEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_dim_pick_${_line2}_whs_second_sku_two')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsNothing);

    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(calls, 2);
    final secondPayload = api.postedPayloads[1]['resources'] as PersonaJson;
    expect((secondPayload[_line1] as PersonaJson)['warehouseId'], 'whs_main');
    expect((secondPayload[_line2] as PersonaJson)['warehouseId'], 'whs_second');
    expect(find.textContaining('$_docId POSTED'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Legacy draft without resources map persists F4 selection and 403/org switch clears state', (t) async {
    final api = _FakeTransport(
      onLoad: (screen, term) async => throw const ProblemDetails(
        type: 'urn:axioma:problem:auth:forbidden',
        status: 403,
        code: 'aifina.auth.forbidden',
        title: 'Forbidden',
        detail: 'no read access',
        traceId: 'trace-403',
      ),
    );
    // resources is null and ocrBoxes has no lineId (legacy server shape).
    final legacyDraft = _twoLineDraft(resources: null, includeOcrLineIds: false);
    await _pumpWorkbench(t, page: _page(draft: legacyDraft), api: api);

    await t.sendKeyDownEvent(LogicalKeyboardKey.f4);
    await t.sendKeyUpEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_dim_pick_${_line1}_whs_main_sku_one')));
    await t.pumpAndSettle();

    // Must persist even though original draft had resources == null.
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line1'))).data,
      'Selected whs_main / sku_one',
    );
    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsOneWidget);

    // 403 hides document detail and prevents leak.
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);

    // Switching org clears stale error/state and loads scoped org cleanly.
    await _pumpWorkbench(
      t,
      page: _page(orgId: _orgB, draft: _twoLineDraft(orgId: _orgB)),
      api: api,
      orgId: _orgB,
    );
    expect(find.byKey(const ValueKey('chief_error_banner')), findsNothing);
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsNothing);
    expect(t.takeException(), isNull);
  });
}
