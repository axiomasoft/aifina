import 'dart:async';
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
const _cmdId2 = 'cmd_01J00000000000000000000100';
const _docId2 = 'doc_01J00000000000000000000341';
const _doc2Line1 = 'lin_01J00000000000000000000011';
const _doc2Line2 = 'lin_01J00000000000000000000012';
const _doc2CmdId = 'cmd_01J00000000000000000000101';

PersonaJson _chiefScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
}

PersonaJson _twoLineDraft({
  String docId = _docId,
  String line1 = _line1,
  String line2 = _line2,
  String cmdId = _cmdId,
  String orgId = _orgA,
  int revision = 1,
  String number = 'УПД-340',
  Map<String, Object?>? resources,
  bool includeOcrLineIds = true,
}) => {
  'id': docId,
  'orgId': orgId,
  'revision': revision,
  'docKind': 'Поступление',
  'number': number,
  'date': '2026-12-24',
  'cmdId': cmdId,
  'idempotencyKey': 'post-$cmdId',
  'resources': resources,
  'ocrBoxes': includeOcrLineIds
      ? [
          {'field': 'doc_number', 'label': 'Номер'},
          {'lineId': line2, 'label': 'Скан строки 2'},
          {'lineId': line1, 'label': 'Скан строки 1'},
        ]
      : [
          {'field': 'doc_number', 'label': 'Номер'},
        ],
  'lines': [
    {'id': line1, 'lineNo': 1, 'amount': {'minor': '10000', 'currency': 'RUB'}},
    {'id': line2, 'lineNo': 2, 'amount': {'minor': '24050', 'currency': 'RUB'}},
  ],
};

PersonaJson _page({
  String orgId = _orgA,
  PersonaJson? draft,
  List<PersonaJson>? drafts,
}) => {
  'orgId': orgId,
  'screen': _chiefScreen(),
  'drafts': drafts ?? [draft ?? _twoLineDraft(orgId: orgId)],
  'dimensions': [
    {'warehouse': 'whs_main', 'variant': 'sku_one'},
    {'warehouse': 'whs_second', 'variant': 'sku_two'},
  ],
  'queueCount': (drafts ?? [draft ?? _twoLineDraft(orgId: orgId)]).length,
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

    // F03a-01: TSV with a DIFFERENT valid warehouse on line 1 and empty warehouse on line 2
    // must fail atomically: BOTH original line resources remain untouched and focus goes to line 2.
    await t.tap(find.byKey(const ValueKey('chief_tsv_toggle_btn')));
    await t.pumpAndSettle();
    final tsvField = find.descendant(
      of: find.byKey(const ValueKey('chief_tsv_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(tsvField, '$_line1\twhs_other\tsku_other\n$_line2\t\tsku_two');
    await t.tap(find.byKey(const ValueKey('chief_tsv_apply_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsOneWidget);
    expect(
      t.widget<Focus>(find.byKey(const ValueKey('chief_line_${_docId}_2'))).focusNode!.hasFocus,
      isTrue,
    );
    // Line 1 must NOT have been replaced by whs_other / sku_other.
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line1'))).data,
      'Selected whs_main / sku_one',
    );
    // Line 2 remains at its previous value (whs_second / sku_two) after atomic TSV rejection.
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line2'))).data,
      'Selected whs_second / sku_two',
    );
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_total'))).data, 'Итого: 340,50 RUB');

    // Valid TSV clears line 2 error and applies both lines atomically.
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

  testWidgets('F03a-02: definitive 422 rotates supplier attempt identity, blocks stale key, and keeps original on 409', (t) async {
    var calls = 0;
    var supplierIssuedFreshKey = false;
    final api = _FakeTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.chief_workbench' && term == '=$_docId') {
          return _page(
            draft: _twoLineDraft(
              cmdId: supplierIssuedFreshKey ? _cmdId2 : _cmdId,
            ),
          );
        }
        if (screen == 'studio.journal') {
          return {'journalEntryId': 'jrn_01J00000000000000000000001'};
        }
        return _page();
      },
      onPost: (draft) async {
        calls++;
        if (calls == 1) {
          throw ProblemDetails(
            type: 'urn:axioma:problem:validation:invalid-payload',
            status: 422,
            code: 'aifina.validation.invalid_payload',
            title: 'Invalid dimension',
            detail: 'resource required for second line',
            instance: postAttemptRequestInstance(
              orgId: draft['orgId'] as String,
              idempotencyKey: draft['idempotencyKey'] as String,
              docId: draft['id'] as String,
              expectedDraftRevision: draft['revision'],
              resources: draft['resources'],
            ),
            traceId: 'trace-422',
            fieldErrors: const [
              FieldViolationDto(
                fieldPointer: '/resources/$_line2',
                code: 'invalid_dimension',
                message: 'Склад второй строки не найден',
              ),
            ],
          );
        }
        return {'aggregateId': draft['id'], 'cmdReceiptId': _cmdId2};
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

    // Fix line 2 via F4.
    await t.sendKeyDownEvent(LogicalKeyboardKey.f4);
    await t.sendKeyUpEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_dim_pick_${_line2}_whs_second_sku_two')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsNothing);

    // While supplier still returns the RETIRED key, repost MUST be blocked!
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(calls, 1);
    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);

    // Once supplier issues a fresh key (_cmdId2), repost succeeds with BOTH new key and fixed body.
    supplierIssuedFreshKey = true;
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(calls, 2);
    expect(api.postedPayloads[0]['cmdId'], _cmdId);
    expect(api.postedPayloads[0]['idempotencyKey'], 'post-$_cmdId');
    expect(api.postedPayloads[1]['cmdId'], _cmdId2);
    expect(api.postedPayloads[1]['idempotencyKey'], 'post-$_cmdId2');
    expect(api.postedPayloads[1]['idempotencyKey'], isNot(api.postedPayloads[0]['idempotencyKey']));
    final firstRes = api.postedPayloads[0]['resources'] as PersonaJson;
    final secondRes = api.postedPayloads[1]['resources'] as PersonaJson;
    expect((firstRes[_line2] as PersonaJson)['warehouseId'], 'whs_bad');
    expect((secondRes[_line1] as PersonaJson)['warehouseId'], 'whs_main');
    expect((secondRes[_line2] as PersonaJson)['warehouseId'], 'whs_second');
    expect(find.textContaining('$_docId POSTED'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('F03a-02b: 409 idempotency conflict retains original attempt key and blocks retry', (t) async {
    var calls = 0;
    final api = _FakeTransport(
      onPost: (draft) async {
        calls++;
        throw const ProblemDetails(
          type: 'urn:axioma:problem:idempotency:payload-mismatch',
          status: 409,
          code: 'aifina.idempotency.payload_mismatch',
          title: 'Conflict',
          detail: 'Key bound to another payload',
          traceId: 'trace-409',
        );
      },
    );
    await _pumpWorkbench(t, page: _page(draft: _twoLineDraft()), api: api);
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();

    expect(calls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsOneWidget);
    expect(find.textContaining('post-$_cmdId'), findsOneWidget);
    expect(find.text('Post document'), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('F03a-03: focus, TSV state, and F4 filter are isolated per document and cleared on 403', (t) async {
    var forbid = false;
    final doc1 = _twoLineDraft(
      docId: _docId,
      line1: _line1,
      line2: _line2,
      cmdId: _cmdId,
      number: 'УПД-340',
      resources: {
        _line1: {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_main', 'itemVariantId': 'sku_one'},
      },
    );
    final doc2 = _twoLineDraft(
      docId: _docId2,
      line1: _doc2Line1,
      line2: _doc2Line2,
      cmdId: _doc2CmdId,
      number: 'УПД-341',
      resources: {},
    );
    final api = _FakeTransport(
      onLoad: (screen, term) async {
        if (forbid) {
          throw const ProblemDetails(
            type: 'urn:axioma:problem:auth:forbidden',
            status: 403,
            code: 'aifina.auth.forbidden',
            title: 'Forbidden',
            detail: 'access revoked',
            traceId: 'trace-403-same-org',
          );
        }
        if (screen == 'studio.chief_workbench' && term == '=$_docId2') {
          return _page(drafts: [doc2]);
        }
        if (screen == 'studio.chief_workbench' && term == '=$_docId') {
          return _page(drafts: [doc1]);
        }
        return _page(drafts: [doc1, doc2]);
      },
    );
    await _pumpWorkbench(t, page: _page(drafts: [doc1, doc2]), api: api);

    // Focus line 2 in doc1 and open TSV with doc1 text.
    await t.tap(find.byKey(const ValueKey('chief_ocr_line_$_line2')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_tsv_toggle_btn')));
    await t.pumpAndSettle();
    final tsvField = find.descendant(
      of: find.byKey(const ValueKey('chief_tsv_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(tsvField, '$_line2\twhs_second\tsku_two');
    await t.pumpAndSettle();

    // Navigate back to queue and open doc2: TSV panel must be CLOSED, text cleared, and F4 shows doc2's lines!
    await t.tap(find.byKey(const ValueKey('chief_back_to_queue_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_queue_row_$_docId2')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_tsv_panel')), findsNothing);
    await t.sendKeyDownEvent(LogicalKeyboardKey.f4);
    await t.sendKeyUpEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_dim_pick_${_doc2Line1}_whs_main_sku_one')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_dim_pick_${_doc2Line2}_whs_second_sku_two')), findsOneWidget);

    // Trigger 403 inside the same org, then re-open doc1 after access returns: no leaked TSV/focus.
    forbid = true;
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.byKey(const ValueKey('chief_tsv_panel')), findsNothing);

    forbid = false;
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_queue_row_$_docId')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_tsv_panel')), findsNothing);
    await t.sendKeyDownEvent(LogicalKeyboardKey.f4);
    await t.sendKeyUpEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_dim_pick_${_line1}_whs_main_sku_one')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_dim_pick_${_line2}_whs_second_sku_two')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('F03a-02c: unconfirmed 422 without fieldErrors preserves original attempt and does not refresh key', (t) async {
    var postCalls = 0;
    var keyRefreshCalls = 0;
    final api = _FakeTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.chief_workbench' && term == '=$_docId') {
          keyRefreshCalls++;
        }
        return _page();
      },
      onPost: (draft) async {
        postCalls++;
        throw const ProblemDetails(
          type: 'urn:axioma:problem:validation:invalid-payload',
          status: 422,
          code: 'aifina.validation.invalid_payload',
          title: 'Unconfirmed validation error',
          detail: 'ambiguous rejection without field pointers',
          traceId: 'trace-422-unconfirmed',
        );
      },
    );
    await _pumpWorkbench(t, page: _page(draft: _twoLineDraft()), api: api);
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();

    expect(postCalls, 1);
    expect(keyRefreshCalls, 0);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsOneWidget);
    expect(find.textContaining('post-$_cmdId'), findsOneWidget);
    expect(find.text('Post document'), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('F03a-02d: late key refresh response does not overwrite replaced revision', (t) async {
    final staleRefresh = Completer<PersonaJson>();
    var postCalls = 0;
    var rev2Loaded = false;
    const rev2Cmd = 'cmd_01J00000000000000000000202';
    final rev1Draft = _twoLineDraft(
      revision: 1,
      cmdId: _cmdId,
      resources: {
        _line1: {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_main', 'itemVariantId': 'sku_one'},
        _line2: {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_bad', 'itemVariantId': 'sku_two'},
      },
    );
    final rev2Draft = _twoLineDraft(
      revision: 2,
      cmdId: rev2Cmd,
      resources: {
        _line1: {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_main', 'itemVariantId': 'sku_one'},
        _line2: {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_second', 'itemVariantId': 'sku_two'},
      },
    );
    final api = _FakeTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.chief_workbench' && term == '=$_docId' && !rev2Loaded) {
          return staleRefresh.future;
        }
        if (screen == 'studio.journal') {
          return {'journalEntryId': 'jrn_01J00000000000000000000002'};
        }
        return _page(drafts: [rev2Draft]);
      },
      onPost: (draft) async {
        postCalls++;
        if (postCalls == 1) {
          throw ProblemDetails(
            type: 'urn:axioma:problem:validation:invalid-payload',
            status: 422,
            code: 'aifina.validation.invalid_payload',
            title: 'Invalid dimension',
            detail: 'bad warehouse on rev 1',
            instance: postAttemptRequestInstance(
              orgId: draft['orgId'] as String,
              idempotencyKey: draft['idempotencyKey'] as String,
              docId: draft['id'] as String,
              expectedDraftRevision: draft['revision'],
              resources: draft['resources'],
            ),
            traceId: 'trace-422-rev1',
            fieldErrors: const [
              FieldViolationDto(
                fieldPointer: '/resources/$_line2',
                code: 'invalid_dimension',
                message: 'Склад не найден',
              ),
            ],
          );
        }
        return {'aggregateId': draft['id'], 'cmdReceiptId': rev2Cmd};
      },
    );
    await _pumpWorkbench(t, page: _page(drafts: [rev1Draft]), api: api);
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();

    // Refresh queue to revision 2 while the rev 1 key refresh is still in flight.
    rev2Loaded = true;
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();

    // Complete the late rev 1 response carrying _cmdId2; it must NOT touch rev 2!
    staleRefresh.complete(_page(drafts: [_twoLineDraft(revision: 1, cmdId: _cmdId2)]));
    await t.pumpAndSettle();

    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(postCalls, 2);
    expect(api.postedPayloads[1]['revision'], 2);
    expect(api.postedPayloads[1]['cmdId'], rev2Cmd);
    expect(api.postedPayloads[1]['idempotencyKey'], 'post-$rev2Cmd');
    expect(t.takeException(), isNull);
  });

  testWidgets('F03a-03b: 403 during post-422 key refresh closes scope and clears editor state until re-admitted', (t) async {
    var forbid = true;
    final draft = _twoLineDraft(
      resources: {
        _line1: {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_main', 'itemVariantId': 'sku_one'},
        _line2: {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_bad', 'itemVariantId': 'sku_two'},
      },
    );
    final api = _FakeTransport(
      onLoad: (screen, term) async {
        if (forbid) {
          throw const ProblemDetails(
            type: 'urn:axioma:problem:auth:forbidden',
            status: 403,
            code: 'aifina.auth.forbidden',
            title: 'Forbidden',
            detail: 'revoked during key refresh',
            traceId: 'trace-403-refresh-key',
          );
        }
        return _page(drafts: [draft]);
      },
      onPost: (d) async {
        throw ProblemDetails(
          type: 'urn:axioma:problem:validation:invalid-payload',
          status: 422,
          code: 'aifina.validation.invalid_payload',
          title: 'Invalid dimension',
          detail: 'bad warehouse',
          instance: postAttemptRequestInstance(
            orgId: d['orgId'] as String,
            idempotencyKey: d['idempotencyKey'] as String,
            docId: d['id'] as String,
            expectedDraftRevision: d['revision'],
            resources: d['resources'],
          ),
          traceId: 'trace-422-to-403',
          fieldErrors: const [
            FieldViolationDto(
              fieldPointer: '/resources/$_line2',
              code: 'invalid_dimension',
              message: 'Склад второй строки не найден',
            ),
          ],
        );
      },
    );
    await _pumpWorkbench(t, page: _page(drafts: [draft]), api: api);

    // Open TSV editor before sending.
    await t.tap(find.byKey(const ValueKey('chief_tsv_toggle_btn')));
    await t.pumpAndSettle();
    final tsvField = find.descendant(
      of: find.byKey(const ValueKey('chief_tsv_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(tsvField, '$_line2\twhs_second\tsku_two');
    await t.pumpAndSettle();

    // Send -> targeted 422 -> automatic key refresh -> 403 must wipe draft, TSV, and detail view!
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.byKey(const ValueKey('chief_tsv_panel')), findsNothing);
    expect(find.textContaining('340,50'), findsNothing);

    // After re-admission, clean read restores queue; opening doc shows closed/empty TSV panel.
    forbid = false;
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_error_banner')), findsNothing);
    await t.tap(find.byKey(const ValueKey('chief_queue_row_$_docId')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_tsv_panel')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('F03a-04: close before bound 422 restores edited line 2 from session with old key blocked', (t) async {
    var postCalls = 0;
    var allowFreshKey = false;
    final rejectGate = Completer<void>();
    PersonaJson supplierDraft() => _twoLineDraft(
      cmdId: allowFreshKey ? _cmdId2 : _cmdId,
      resources: {
        _line1: {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_main', 'itemVariantId': 'sku_one'},
      },
    );
    final api = _FakeTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.journal') {
          return {'journalEntryId': 'jrn_01J00000000000000000000077'};
        }
        return _page(drafts: [supplierDraft()]);
      },
      onPost: (draft) async {
        postCalls++;
        if (postCalls == 1) {
          await rejectGate.future;
          throw ProblemDetails(
            type: 'urn:axioma:problem:validation:invalid-payload',
            status: 422,
            code: 'aifina.validation.invalid_payload',
            title: 'Invalid dimension',
            detail: 'second warehouse rejected',
            instance: postAttemptRequestInstance(
              orgId: draft['orgId'] as String,
              idempotencyKey: draft['idempotencyKey'] as String,
              docId: draft['id'] as String,
              expectedDraftRevision: draft['revision'],
              resources: draft['resources'],
            ),
            traceId: 'trace-422-recovery',
            fieldErrors: const [
              FieldViolationDto(
                fieldPointer: '/resources/$_line2',
                code: 'invalid_dimension',
                message: 'Склад второй строки не принят',
              ),
            ],
          );
        }
        return {'aggregateId': draft['id'], 'cmdReceiptId': _cmdId2};
      },
    );

    // Session 1: edit line 2 via F4, send, CLOSE widget BEFORE bound 422 arrives.
    final sentIds = <String>{};
    final session = ChiefWorkbenchSessionState();
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            key: const ValueKey('wb_session_1'),
            page: _page(drafts: [supplierDraft()]),
            api: api,
            orgId: _orgA,
            active: true,
            knownSentIds: sentIds,
            sessionState: session,
            onSentIdAdded: sentIds.add,
            onSentIdRemoved: sentIds.remove,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.sendKeyDownEvent(LogicalKeyboardKey.f4);
    await t.sendKeyUpEvent(LogicalKeyboardKey.f4);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_dim_pick_${_line2}_whs_second_sku_two')));
    await t.pumpAndSettle();
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_total'))).data, 'Итого: 340,50 RUB');

    await t.tap(find.text('Post document'));
    await t.pump();
    expect(postCalls, 1);
    expect(session.sentIds, contains(_docId));

    // Close/dispose the screen BEFORE the 422 response returns.
    await t.pumpWidget(const AfAppRoot(home: AfPage(body: SizedBox.shrink())));
    await t.pump();

    // Now the bound definitive 422 arrives for the closed screen.
    rejectGate.complete();
    await t.pumpAndSettle();
    expect(session.sentIds, isNot(contains(_docId)));
    expect(sentIds, isNot(contains(_docId)));
    expect(session.retiredKeysByDoc[_docId], contains('post-$_cmdId'));

    // Session 2: recreate with a SEPARATE unmodified supplier draft still carrying the OLD key.
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            key: const ValueKey('wb_session_2'),
            page: _page(drafts: [supplierDraft()]),
            api: api,
            orgId: _orgA,
            active: true,
            knownSentIds: sentIds,
            sessionState: session,
            onSentIdAdded: sentIds.add,
            onSentIdRemoved: sentIds.remove,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line1'))).data, 'Selected whs_main / sku_one');
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_line_selected_$_line2'))).data, 'Selected whs_second / sku_two');

    // Attempt to send while supplier still returns the RETIRED key -> MUST be blocked.
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(postCalls, 1);

    // Once supplier issues a fresh key (still with unmodified supplier draft!), repost sends BOTH warehouses once.
    allowFreshKey = true;
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(postCalls, 2);
    expect(api.postedPayloads[0]['idempotencyKey'], 'post-$_cmdId');
    expect(api.postedPayloads[1]['idempotencyKey'], 'post-$_cmdId2');
    final sentRes = api.postedPayloads[1]['resources'] as PersonaJson;
    expect((sentRes[_line1] as PersonaJson)['warehouseId'], 'whs_main');
    expect((sentRes[_line2] as PersonaJson)['warehouseId'], 'whs_second');
    expect(session.postedIds, contains(_docId));

    // Session 3 (recreate after POSTED): must NOT show as writable or re-post.
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            key: const ValueKey('wb_session_3'),
            page: _page(drafts: [supplierDraft()]),
            api: api,
            orgId: _orgA,
            active: true,
            knownSentIds: sentIds,
            sessionState: session,
            onSentIdAdded: sentIds.add,
            onSentIdRemoved: sentIds.remove,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.text('Post document'), findsNothing);
    expect(postCalls, 2);
    expect(t.takeException(), isNull);
  });

  test('F03a-02 vector: postAttemptRequestInstance matches Rust workbench_recovery FIRST digest', () {
    final instance = postAttemptRequestInstance(
      orgId: 'org_00000000000000000000000001',
      idempotencyKey: 'post-cmd_00000000000000000000000001',
      docId: 'doc_00000000000000000000000001',
      expectedDraftRevision: 1,
      resources: const <String, Object?>{},
    );
    expect(instance, 'urn:sha256:f95b64aab6f92d378411e5c309b5ddf9c073be459bd251860e4c619481abe374');
  });

  testWidgets('F03a-02e/f/g: 422 with missing instance, foreign instance, or foreign line keeps attempt uncertain', (t) async {
    for (final mode in ['missing-instance', 'foreign-instance', 'foreign-line']) {
      var postCalls = 0;
      var keyRefreshCalls = 0;
      final session = ChiefWorkbenchSessionState();
      final api = _FakeTransport(
        onLoad: (screen, term) async {
          if (screen == 'studio.chief_workbench' && term == '=$_docId') {
            keyRefreshCalls++;
          }
          return _page();
        },
        onPost: (draft) async {
          postCalls++;
          final validInstance = postAttemptRequestInstance(
            orgId: draft['orgId'] as String,
            idempotencyKey: draft['idempotencyKey'] as String,
            docId: draft['id'] as String,
            expectedDraftRevision: draft['revision'],
            resources: draft['resources'],
          );
          throw ProblemDetails(
            type: 'urn:axioma:problem:validation:invalid-payload',
            status: 422,
            code: 'aifina.validation.invalid_payload',
            title: 'Invalid dimension',
            detail: 'mode=$mode',
            instance: switch (mode) {
              'missing-instance' => '',
              'foreign-instance' => 'urn:sha256:${'0' * 64}',
              _ => validInstance,
            },
            traceId: 'trace-422-$mode',
            fieldErrors: [
              FieldViolationDto(
                fieldPointer: mode == 'foreign-line'
                    ? '/resources/lin_99999999999999999999999999'
                    : '/resources/$_line2',
                code: 'invalid_dimension',
                message: 'Ошибка',
              ),
            ],
          );
        },
      );
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));
      await t.pumpWidget(
        AfAppRoot(
          home: AfPage(
            body: DetailSplitDocWorkbench(
              key: ValueKey('wb_bind_$mode'),
              page: _page(draft: _twoLineDraft()),
              api: api,
              orgId: _orgA,
              active: true,
              sessionState: session,
              bookmark: (_) {},
            ),
          ),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.text('Post document'));
      await t.pumpAndSettle();
      expect(postCalls, 1, reason: mode);
      expect(keyRefreshCalls, 0, reason: mode);
      expect(session.sentIds, contains(_docId), reason: mode);
      expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsOneWidget, reason: mode);
      expect(find.textContaining('post-$_cmdId'), findsOneWidget, reason: mode);
      expect(find.text('Post document'), findsNothing, reason: mode);
      expect(t.takeException(), isNull, reason: mode);
    }
  });

  testWidgets('F03a-03c: late 403 from key refresh is not ignored after queueEpoch advances with 503', (t) async {
    final refreshKey403 = Completer<PersonaJson>();
    var firstKeyRefresh = true;
    final api = _FakeTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.chief_workbench' && term == '=$_docId' && firstKeyRefresh) {
          firstKeyRefresh = false;
          return refreshKey403.future;
        }
        throw const ProblemDetails(
          type: 'urn:axioma:problem:infra:unavailable',
          status: 503,
          code: 'aifina.infra.unavailable',
          title: 'Unavailable',
          detail: 'queue temporarily unavailable',
          retryable: true,
          traceId: 'trace-503-interleave',
        );
      },
      onPost: (draft) async {
        throw ProblemDetails(
          type: 'urn:axioma:problem:validation:invalid-payload',
          status: 422,
          code: 'aifina.validation.invalid_payload',
          title: 'Invalid dimension',
          detail: 'bad warehouse',
          instance: postAttemptRequestInstance(
            orgId: draft['orgId'] as String,
            idempotencyKey: draft['idempotencyKey'] as String,
            docId: draft['id'] as String,
            expectedDraftRevision: draft['revision'],
            resources: draft['resources'],
          ),
          traceId: 'trace-422-order-a',
          fieldErrors: const [
            FieldViolationDto(
              fieldPointer: '/resources/$_line2',
              code: 'invalid_dimension',
              message: 'Склад второй строки не найден',
            ),
          ],
        );
      },
    );
    await _pumpWorkbench(t, page: _page(draft: _twoLineDraft()), api: api);
    await t.tap(find.text('Post document'));
    await t.pump();

    // Another queue read advances queueEpoch and fails with 503.
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();

    // Late 403 from the earlier key refresh MUST still revoke admission and wipe data.
    refreshKey403.completeError(
      const ProblemDetails(
        type: 'urn:axioma:problem:auth:forbidden',
        status: 403,
        code: 'aifina.auth.forbidden',
        title: 'Forbidden',
        detail: 'late revocation',
        traceId: 'trace-403-late',
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
    expect(find.textContaining('403'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.textContaining('340,50'), findsNothing);
    expect(find.text('Post document'), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('F03a-03d: late bound 422 on doc1 cannot restore draft after 403 clears scope', (t) async {
    final doc1Post = Completer<void>();
    final doc1 = _twoLineDraft(docId: _docId, line1: _line1, line2: _line2, cmdId: _cmdId);
    final doc2 = _twoLineDraft(docId: _docId2, line1: _doc2Line1, line2: _doc2Line2, cmdId: _doc2CmdId);
    final api = _FakeTransport(
      onLoad: (screen, term) async => throw const ProblemDetails(
        type: 'urn:axioma:problem:auth:forbidden',
        status: 403,
        code: 'aifina.auth.forbidden',
        title: 'Forbidden',
        detail: 'revoked during doc1 post',
        traceId: 'trace-403-order-b',
      ),
      onPost: (draft) async {
        await doc1Post.future;
        throw ProblemDetails(
          type: 'urn:axioma:problem:validation:invalid-payload',
          status: 422,
          code: 'aifina.validation.invalid_payload',
          title: 'Invalid dimension',
          detail: 'late doc1 rejection',
          instance: postAttemptRequestInstance(
            orgId: draft['orgId'] as String,
            idempotencyKey: draft['idempotencyKey'] as String,
            docId: draft['id'] as String,
            expectedDraftRevision: draft['revision'],
            resources: draft['resources'],
          ),
          traceId: 'trace-422-late-doc1',
          fieldErrors: const [
            FieldViolationDto(
              fieldPointer: '/resources/$_line2',
              code: 'invalid_dimension',
              message: 'Склад второй строки не найден',
            ),
          ],
        );
      },
    );
    await _pumpWorkbench(t, page: _page(drafts: [doc1, doc2]), api: api);
    await t.tap(find.text('Post document'));
    await t.pump();

    // Refresh on doc2 hits 403 and clears scoped data.
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.text('Post document'), findsNothing);

    // Late bound 422 on doc1 arrives: must NOT re-insert doc1 or enable posting.
    doc1Post.complete();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.textContaining('340,50'), findsNothing);
    expect(find.text('Post document'), findsNothing);
    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('F03a-05: studio.journal 422 after confirmed receipt preserves POSTED and retries read only', (t) async {
    var postCalls = 0;
    var journalCalls = 0;
    const entryId = 'jrn_01J00000000000000000000088';
    final api = _FakeTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.journal') {
          journalCalls++;
          if (journalCalls == 1) {
            throw const ProblemDetails(
              type: 'urn:axioma:problem:validation:invalid-payload',
              status: 422,
              code: 'aifina.validation.invalid_payload',
              title: 'Journal read rejected',
              detail: 'read error without field errors',
              traceId: 'trace-journal-422',
            );
          }
          return {'journalEntryId': entryId};
        }
        return _page();
      },
      onPost: (draft) async {
        postCalls++;
        return {'aggregateId': draft['id'], 'cmdReceiptId': _cmdId};
      },
    );
    await _pumpWorkbench(t, page: _page(draft: _twoLineDraft()), api: api);
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();

    expect(postCalls, 1);
    expect(journalCalls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_posted_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsNothing);
    expect(find.byKey(const ValueKey('chief_journal_error_$_docId')), findsOneWidget);
    expect(
      t.widget<Text>(find.byKey(const ValueKey('chief_attempt_receipt_$_docId'))).data,
      'Квитанция · $_cmdId',
    );

    // Retry ONLY the journal read; postCalls MUST remain 1.
    await t.tap(find.byKey(const ValueKey('chief_journal_retry_btn_$_docId')));
    await t.pumpAndSettle();
    expect(postCalls, 1);
    expect(journalCalls, 2);
    expect(find.textContaining(entryId), findsOneWidget);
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
