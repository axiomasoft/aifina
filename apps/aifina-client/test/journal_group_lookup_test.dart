import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/workbench/detail_split_doc_workbench.dart';
import 'package:aifina_client/src/workbench/queue_helpers.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _docId = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V80A';
const _cmdId = 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8AA';
const _receiptId = 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8AR';
const _foreignReceiptId = 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8FF';
const _groupId = 'grp_01J9Z8K4M2N6P8Q0R2S4T6V8GR';
const _entryRsbu = 'jrn_01J9Z8K4M2N6P8Q0R2S4T6V8R1';
const _entryMgmt = 'jrn_01J9Z8K4M2N6P8Q0R2S4T6V8M1';
const _entryForeign = 'jrn_01J9Z8K4M2N6P8Q0R2S4T6V8XX';
const _secretLeak = 'СЕКРЕТ_КЛИЕНТА_ИНН_7707083893';

PersonaJson _chiefScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
}

PersonaJson _receipt34050({String orgId = _orgA, String id = _docId}) => {
  'id': id,
  'orgId': orgId,
  'revision': 1,
  'docKind': 'УПД',
  'number': 'ПСТ-340',
  'date': '2026-12-20',
  'cmdId': _cmdId,
  'idempotencyKey': 'post-$_cmdId',
  'resources': {
    'line_1': {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_1', 'itemVariantId': 'sku_1'},
    'line_2': {'scopeKind': 'STOCK_SKU', 'warehouseId': 'whs_1', 'itemVariantId': 'sku_2'},
  },
  'ocrBoxes': <Object?>[],
  'lines': [
    {'id': 'line_1', 'lineNo': 1, 'amount': {'minor': '10000', 'currency': 'RUB'}},
    {'id': 'line_2', 'lineNo': 2, 'amount': {'minor': '24050', 'currency': 'RUB'}},
  ],
};

class _FakeJournalTransport implements PersonaTransport {
  _FakeJournalTransport({
    this.onLoad,
    this.onPost,
  });

  final Future<PersonaJson> Function(String screen, String term)? onLoad;
  final Future<PersonaJson> Function(PersonaJson draft)? onPost;
  int postCalls = 0;
  int journalReads = 0;

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.journal') journalReads++;
    if (onLoad != null) return onLoad!(screen, term);
    return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    postCalls++;
    if (onPost != null) return onPost!(draft);
    return {'aggregateId': draft['id'], 'cmdReceiptId': _receiptId, 'orgId': draft['orgId']};
  }
}

Future<void> _pump(
  WidgetTester t, {
  required PersonaJson page,
  required PersonaTransport api,
  required ValueChanged<String> bookmark,
  String orgId = _orgA,
  Size size = const Size(1366, 768),
  double textScale = 1.0,
}) async {
  await t.binding.setSurfaceSize(size);
  await t.pumpWidget(
    MediaQuery(
      data: MediaQueryData(size: size, textScaler: TextScaler.linear(textScale)),
      child: AfAppRoot(
        home: AfPage(
          body: SingleChildScrollView(
            child: DetailSplitDocWorkbench(
              page: page,
              api: api,
              orgId: orgId,
              orgTitle: 'ООО «Альфа»',
              period: '2026-12',
              active: true,
              bookmark: bookmark,
            ),
          ),
        ),
      ),
    ),
  );
  await t.pumpAndSettle();
}

void main() {
  test('parseJournalLookupResponse distinguishes legacy, multi-book, missing, forbidden, foreign, and orgMismatch', () {
    // Legacy live backend response (`{"journalEntryId": "..."}`).
    final legacy = parseJournalLookupResponse(
      {'journalEntryId': _entryRsbu},
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
      expectedCmdReceiptId: _receiptId,
    );
    expect(legacy.outcome, JournalLookupOutcome.found);
    expect(legacy.entries.single.entryId, _entryRsbu);

    // Live backend null response (`{"journalEntryId": null}`).
    final missing = parseJournalLookupResponse(
      {'journalEntryId': null},
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
    );
    expect(missing.outcome, JournalLookupOutcome.missing);

    // Explicit forbidden response distinct from missing.
    final forbidden = parseJournalLookupResponse(
      {'forbidden': true, 'errorCode': 'aifina.auth.permission_denied', 'supportRef': 'trace-f'},
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
    );
    expect(forbidden.outcome, JournalLookupOutcome.forbidden);
    expect(forbidden.errorCode, 'aifina.auth.permission_denied');
    expect(forbidden.supportRef, 'trace-f');

    // Interrupted POST reconcile: matching idempotencyKey validates distinct cmdReceiptId.
    final reconciledAfterDrop = parseJournalLookupResponse(
      {
        'orgId': _orgA,
        'idempotencyKey': 'post-$_cmdId',
        'cmdReceiptId': _receiptId,
        'postingGroupId': _groupId,
        'entries': [
          {'entryId': _entryRsbu, 'bookCode': 'RSBU', 'postingGroupId': _groupId},
          {'entryId': _entryMgmt, 'bookCode': 'MGMT', 'postingGroupId': _groupId},
        ],
      },
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
    );
    expect(reconciledAfterDrop.outcome, JournalLookupOutcome.found);
    expect(reconciledAfterDrop.cmdReceiptId, _receiptId);
    expect(reconciledAfterDrop.postingGroupId, _groupId);
    expect(reconciledAfterDrop.books, ['RSBU', 'MGMT']);

    // Foreign idempotencyKey with valid cmdReceiptId is still rejected.
    final foreignIdemp = parseJournalLookupResponse(
      {
        'orgId': _orgA,
        'idempotencyKey': 'post-cmd_01J9Z8K4M2N6P8Q0R2S4T6V8ZZ',
        'cmdReceiptId': _receiptId,
        'postingGroupId': _groupId,
        'entries': [
          {'entryId': _entryForeign, 'bookCode': 'RSBU', 'postingGroupId': _groupId},
        ],
      },
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
    );
    expect(foreignIdemp.outcome, JournalLookupOutcome.foreignReceipt);

    // Matching idempotencyKey with malformed cmdReceiptId is rejected.
    final badReceiptWithIdemp = parseJournalLookupResponse(
      {
        'orgId': _orgA,
        'idempotencyKey': 'post-$_cmdId',
        'cmdReceiptId': 'not-a-receipt',
        'entries': [
          {'entryId': _entryForeign, 'bookCode': 'RSBU'},
        ],
      },
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
    );
    expect(badReceiptWithIdemp.outcome, JournalLookupOutcome.foreignReceipt);

    // Known expectedCmdReceiptId still rejects a different cmdReceiptId even if idempotencyKey matches.
    final mismatchedKnownReceipt = parseJournalLookupResponse(
      {
        'orgId': _orgA,
        'idempotencyKey': 'post-$_cmdId',
        'cmdReceiptId': _foreignReceiptId,
        'entries': [
          {'entryId': _entryForeign, 'bookCode': 'RSBU'},
        ],
      },
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
      expectedCmdReceiptId: _receiptId,
    );
    expect(mismatchedKnownReceipt.outcome, JournalLookupOutcome.foreignReceipt);

    // Foreign receipt rejected even when journalEntryId is present.
    final foreign = parseJournalLookupResponse(
      {'journalEntryId': _entryForeign, 'cmdReceiptId': _foreignReceiptId},
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
      expectedCmdReceiptId: _receiptId,
    );
    expect(foreign.outcome, JournalLookupOutcome.foreignReceipt);

    // Foreign org on entry rejected.
    final crossOrg = parseJournalLookupResponse(
      {
        'orgId': _orgA,
        'cmdReceiptId': _receiptId,
        'entries': [
          {'entryId': _entryRsbu, 'bookCode': 'RSBU', 'orgId': _orgB},
        ],
      },
      expectedOrgId: _orgA,
      attemptKey: 'post-$_cmdId',
      expectedCmdReceiptId: _receiptId,
    );
    expect(crossOrg.outcome, JournalLookupOutcome.orgMismatch);

    // 403 and 404 exceptions map distinctly.
    final err403 = classifyJournalReadError(
      const ProblemDetails(
        type: 'urn:aifina:problem:forbidden',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: _secretLeak,
        detail: _secretLeak,
        traceId: 'req-jrn-403',
      ),
    );
    final err404 = classifyJournalReadError(
      const ProblemDetails(
        type: 'urn:aifina:problem:not-found',
        code: 'aifina.resource.not_found',
        status: 404,
        title: 'Not found',
        detail: 'absent',
        traceId: 'req-jrn-404',
      ),
    );
    expect(err403.outcome, JournalLookupOutcome.forbidden);
    expect(err404.outcome, JournalLookupOutcome.missing);
    expect(err403.message, isNot(contains(_secretLeak)));
  });

  testWidgets('340,50 receipt: journal 503, 403, 404/null keep POSTED receipt and retry read-only; then multi-book group opens and survives resize', (t) async {
    addTearDown(() => t.binding.setSurfaceSize(null));
    final bookmarks = <String>[];
    var journalStep = 0;

    final api = _FakeJournalTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.journal' && term == _docId) {
          journalStep++;
          if (journalStep == 1) {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:unavailable',
              code: 'aifina.transport.unavailable',
              status: 503,
              title: _secretLeak,
              detail: _secretLeak,
              traceId: 'req-jrn-503',
              retryable: true,
            );
          }
          if (journalStep == 2) {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:forbidden',
              code: 'aifina.auth.permission_denied',
              status: 403,
              title: _secretLeak,
              detail: _secretLeak,
              traceId: 'req-jrn-403',
              retryable: false,
            );
          }
          if (journalStep == 3) {
            return {'journalEntryId': null};
          }
          return {
            'orgId': _orgA,
            'cmdReceiptId': _receiptId,
            'postingGroupId': _groupId,
            'journalEntryId': _entryRsbu,
            'entries': [
              {
                'entryId': _entryRsbu,
                'bookCode': 'RSBU',
                'postingGroupId': _groupId,
                'label': '340,50 RUB',
              },
              {
                'entryId': _entryMgmt,
                'bookCode': 'MGMT',
                'postingGroupId': _groupId,
                'label': '340,50 RUB',
              },
            ],
          };
        }
        return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
      },
    );

    final page = <String, Object?>{
      'orgId': _orgA,
      'screen': _chiefScreen(),
      'drafts': [_receipt34050()],
      'queueCount': 1,
    };

    await _pump(t, page: page, api: api, bookmark: bookmarks.add);
    expect(find.text('Итого: 340,50 RUB'), findsOneWidget);

    // 1. Post succeeds, journal fails with 503 -> command stays POSTED, receipt kept, no secret leak.
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(api.journalReads, 1);
    expect(find.byKey(const ValueKey('chief_attempt_posted_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsNothing);
    expect(find.text('Квитанция · $_receiptId'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_journal_error_$_docId')), findsOneWidget);
    expect(find.textContaining('req-jrn-503'), findsOneWidget);
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);

    // 2. Retry read-only hits 403 -> distinct forbidden badge + request access, command STILL POSTED.
    await t.tap(find.byKey(const ValueKey('chief_journal_retry_btn_$_docId')));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(api.journalReads, 2);
    expect(find.byKey(const ValueKey('chief_attempt_posted_$_docId')), findsOneWidget);
    expect(find.text('Квитанция · $_receiptId'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_journal_forbidden_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_journal_missing_$_docId')), findsNothing);
    expect(find.textContaining('req-jrn-403'), findsOneWidget);
    expect(find.textContaining(_secretLeak), findsNothing);

    await t.tap(find.byKey(const ValueKey('chief_journal_request_access_$_docId')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_access_request_notice')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('chief_access_request_notice')),
        matching: find.textContaining('ledger.entry.read'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('chief_access_request_notice')),
        matching: find.textContaining('req-jrn-403'),
      ),
      findsOneWidget,
    );

    // 3. Retry read-only returns null -> distinct missing badge, NOT forbidden.
    await t.tap(find.byKey(const ValueKey('chief_journal_retry_btn_$_docId')));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(api.journalReads, 3);
    expect(find.byKey(const ValueKey('chief_journal_missing_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_journal_forbidden_$_docId')), findsNothing);

    // 4. Retry read-only resolves both RSBU and MGMT books in the same group.
    await t.tap(find.byKey(const ValueKey('chief_journal_retry_btn_$_docId')));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(api.journalReads, 4);
    expect(find.byKey(const ValueKey('chief_attempt_group_$_docId')), findsOneWidget);
    expect(find.text('Группа проводок · $_groupId'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_book_select_${_docId}_RSBU')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_book_select_${_docId}_MGMT')), findsOneWidget);
    expect(find.text('$_docId POSTED $_entryRsbu'), findsOneWidget);
    expect(find.text('Книга · RSBU'), findsOneWidget);

    // Switch book to MGMT and open full group view.
    await t.tap(find.byKey(const ValueKey('chief_book_select_${_docId}_MGMT')));
    await t.pumpAndSettle();
    expect(find.text('$_docId POSTED $_entryMgmt'), findsOneWidget);
    expect(find.text('Книга · MGMT'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('chief_open_group_btn_$_docId')));
    await t.pumpAndSettle();
    expect(bookmarks.last, _groupId);
    expect(find.byKey(const ValueKey('chief_group_view_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_group_entry_${_docId}_$_entryRsbu')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_group_entry_${_docId}_$_entryMgmt')), findsOneWidget);

    // Resize to narrow 320x568 @ 200%: receipt, selected book MGMT, and open group persist.
    await _pump(t, page: page, api: api, bookmark: bookmarks.add, size: const Size(320, 568), textScale: 2.0);
    expect(find.text('Квитанция · $_receiptId'), findsOneWidget);
    expect(find.text('$_docId POSTED $_entryMgmt'), findsOneWidget);
    expect(find.text('Книга · MGMT'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_group_view_$_docId')), findsOneWidget);

    // Close group view restores focus to the opener button.
    final closeGroupBtn = find.byKey(const ValueKey('chief_group_close_btn_$_docId'));
    await t.ensureVisible(closeGroupBtn);
    await t.pumpAndSettle();
    await t.tap(closeGroupBtn);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_group_view_$_docId')), findsNothing);
    final openerFocus = t.widget<Focus>(
      find.ancestor(
        of: find.byKey(const ValueKey('chief_open_group_btn_$_docId')),
        matching: find.byType(Focus),
      ).first,
    );
    expect(openerFocus.focusNode?.hasFocus, isTrue);
    expect(t.takeException(), isNull);
  });

  testWidgets('Foreign post receipt and foreign/cross-org journal replies are rejected without duplicate POST or leak', (t) async {
    addTearDown(() => t.binding.setSurfaceSize(null));
    var journalMode = 'foreign';
    final apiForeignAck = _FakeJournalTransport(
      onPost: (_) async => {
        'aggregateId': 'doc_other',
        'cmdReceiptId': _foreignReceiptId,
        'orgId': _orgA,
      },
    );

    final page = <String, Object?>{
      'orgId': _orgA,
      'screen': _chiefScreen(),
      'drafts': [_receipt34050()],
      'queueCount': 1,
    };

    await _pump(t, page: page, api: apiForeignAck, bookmark: (_) {});
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(apiForeignAck.postCalls, 1);
    expect(apiForeignAck.journalReads, 0);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_journal_foreign_$_docId')), findsOneWidget);

    // Interrupted POST -> reconcile gets foreign receipt, then foreign org, then legacy response.
    final apiReconcile = _FakeJournalTransport(
      onPost: (_) async => throw const ProblemDetails(
        type: 'urn:aifina:problem:network:timeout',
        code: 'aifina.network.timeout',
        status: 504,
        title: 'Timeout',
        detail: 'lost after commit',
        traceId: 'req-lost',
        retryable: true,
      ),
      onLoad: (screen, term) async {
        if (screen == 'studio.journal' && term == _docId) {
          if (journalMode == 'foreign') {
            return {
              'orgId': _orgA,
              'journalEntryId': _entryForeign,
              'cmdReceiptId': _foreignReceiptId,
            };
          }
          if (journalMode == 'orgB') {
            return {
              'orgId': _orgB,
              'journalEntryId': _entryForeign,
              'cmdReceiptId': 'post-$_cmdId',
            };
          }
          return {'journalEntryId': _entryRsbu};
        }
        return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
      },
    );

    await t.pumpWidget(const SizedBox());
    await _pump(t, page: page, api: apiReconcile, bookmark: (_) {});
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(apiReconcile.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_$_docId')));
    await t.pumpAndSettle();
    expect(apiReconcile.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_journal_foreign_$_docId')), findsOneWidget);
    expect(find.textContaining(_entryForeign), findsNothing);

    journalMode = 'orgB';
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_$_docId')));
    await t.pumpAndSettle();
    expect(apiReconcile.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_journal_org_mismatch_$_docId')), findsOneWidget);
    expect(find.textContaining(_entryForeign), findsNothing);

    // Compatible legacy live response (`{"journalEntryId": ...}`) recovers cleanly.
    journalMode = 'legacy';
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_$_docId')));
    await t.pumpAndSettle();
    expect(apiReconcile.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_posted_$_docId')), findsOneWidget);
    expect(find.text('$_docId POSTED $_entryRsbu'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Late orgA journal response after switching to orgB is discarded', (t) async {
    addTearDown(() => t.binding.setSurfaceSize(null));
    final delayedJournal = Completer<PersonaJson>();
    final api = _FakeJournalTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.journal' && term == _docId) {
          return delayedJournal.future;
        }
        return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
      },
    );

    final orgAPage = <String, Object?>{
      'orgId': _orgA,
      'screen': _chiefScreen(),
      'drafts': [_receipt34050(orgId: _orgA)],
      'queueCount': 1,
    };
    final orgBPage = <String, Object?>{
      'orgId': _orgB,
      'screen': _chiefScreen(),
      'drafts': <PersonaJson>[],
      'queueCount': 0,
      'queueEmptyConfirmed': true,
    };

    await _pump(t, page: orgAPage, api: api, bookmark: (_) {}, orgId: _orgA);
    await t.tap(find.text('Post document'));
    await t.pump();
    await t.pump();

    // Switch org to orgB while orgA's journal read is still in flight.
    await _pump(t, page: orgBPage, api: api, bookmark: (_) {}, orgId: _orgB);
    delayedJournal.complete({
      'orgId': _orgA,
      'cmdReceiptId': _receiptId,
      'postingGroupId': _groupId,
      'journalEntryId': _entryRsbu,
    });
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('chief_attempt_posted_$_docId')), findsNothing);
    expect(find.textContaining(_entryRsbu), findsNothing);
    expect(find.textContaining(_groupId), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('K9 reconcile after commit drop accepts matching idempotencyKey with distinct cmdReceiptId and opens multi-book group', (t) async {
    addTearDown(() => t.binding.setSurfaceSize(null));
    var journalStep = 0;
    final api = _FakeJournalTransport(
      onPost: (_) async => throw const ProblemDetails(
        type: 'urn:aifina:problem:network:timeout',
        code: 'aifina.network.timeout',
        status: 504,
        title: 'Timeout',
        detail: 'dropped after commit',
        traceId: 'req-drop-commit',
        retryable: true,
      ),
      onLoad: (screen, term) async {
        if (screen == 'studio.journal' && term == _docId) {
          journalStep++;
          if (journalStep == 1) {
            return {
              'orgId': _orgA,
              'idempotencyKey': 'post-cmd_01J9Z8K4M2N6P8Q0R2S4T6V8ZZ',
              'cmdReceiptId': _receiptId,
              'postingGroupId': _groupId,
              'entries': [
                {'entryId': _entryForeign, 'bookCode': 'RSBU', 'postingGroupId': _groupId},
              ],
            };
          }
          return {
            'orgId': _orgA,
            'idempotencyKey': 'post-$_cmdId',
            'cmdReceiptId': _receiptId,
            'postingGroupId': _groupId,
            'entries': [
              {'entryId': _entryRsbu, 'bookCode': 'RSBU', 'postingGroupId': _groupId},
              {'entryId': _entryMgmt, 'bookCode': 'MGMT', 'postingGroupId': _groupId},
            ],
          };
        }
        return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
      },
    );

    final page = <String, Object?>{
      'orgId': _orgA,
      'screen': _chiefScreen(),
      'drafts': [_receipt34050()],
      'queueCount': 1,
    };

    await _pump(t, page: page, api: api, bookmark: (_) {});
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')), findsNothing);

    // Foreign idempotencyKey is rejected and never exposes retry-same-key.
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_$_docId')));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_journal_foreign_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')), findsNothing);
    expect(find.textContaining(_entryForeign), findsNothing);

    // Matching idempotencyKey + distinct cmdReceiptId recovers POSTED and group without re-POST.
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_$_docId')));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_posted_$_docId')), findsOneWidget);
    expect(find.text('Квитанция · $_receiptId'), findsOneWidget);
    expect(find.text('Группа проводок · $_groupId'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_book_select_${_docId}_RSBU')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_book_select_${_docId}_MGMT')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('K9 drop before accept allows retry with same attemptKey only after verified missing; blocked on 403 and 409', (t) async {
    addTearDown(() => t.binding.setSurfaceSize(null));
    final sentDrafts = <PersonaJson>[];
    var journalStep = 0;

    final api = _FakeJournalTransport(
      onPost: (draft) async {
        sentDrafts.add(Map<String, Object?>.from(draft));
        if (sentDrafts.length == 1) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:network:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Timeout',
            detail: 'dropped before accept',
            traceId: 'req-drop-before',
            retryable: true,
          );
        }
        return {'aggregateId': draft['id'], 'cmdReceiptId': _receiptId, 'orgId': draft['orgId']};
      },
      onLoad: (screen, term) async {
        if (screen == 'studio.journal' && term == _docId) {
          journalStep++;
          if (journalStep == 1) {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:forbidden',
              code: 'aifina.auth.permission_denied',
              status: 403,
              title: 'Forbidden',
              detail: 'denied',
              traceId: 'req-k9-403',
              retryable: false,
            );
          }
          if (journalStep == 2) {
            return {'journalEntryId': null};
          }
          return {'journalEntryId': _entryRsbu};
        }
        return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
      },
    );

    final page = <String, Object?>{
      'orgId': _orgA,
      'screen': _chiefScreen(),
      'drafts': [_receipt34050()],
      'queueCount': 1,
    };

    await _pump(t, page: page, api: api, bookmark: (_) {});
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')), findsNothing);

    // 403 on reconcile does NOT enable same-key retry.
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_$_docId')));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_journal_forbidden_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')), findsNothing);

    // Verified missing (`{"journalEntryId": null}`) unlocks retry with the exact same attemptKey.
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_$_docId')));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_journal_missing_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')));
    await t.pumpAndSettle();
    expect(api.postCalls, 2);
    expect(sentDrafts[1]['id'], sentDrafts[0]['id']);
    expect(sentDrafts[1]['revision'], sentDrafts[0]['revision']);
    expect(sentDrafts[1]['cmdId'], sentDrafts[0]['cmdId']);
    expect(sentDrafts[1]['idempotencyKey'], sentDrafts[0]['idempotencyKey']);
    expect(find.byKey(const ValueKey('chief_attempt_posted_$_docId')), findsOneWidget);
    expect(find.text('Квитанция · $_receiptId'), findsOneWidget);
    expect(find.text('$_docId POSTED $_entryRsbu'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')), findsNothing);

    // Negative check: 409 idempotency conflict never unlocks same-key retry even after missing.
    final apiConflict = _FakeJournalTransport(
      onPost: (_) async => throw const ProblemDetails(
        type: 'urn:aifina:problem:conflict',
        code: 'aifina.idempotency.payload_mismatch',
        status: 409,
        title: 'Conflict',
        detail: 'key reused',
        traceId: 'req-k9-409',
        retryable: false,
      ),
      onLoad: (screen, term) async {
        if (screen == 'studio.journal' && term == _docId) {
          return {'journalEntryId': null};
        }
        return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
      },
    );
    await t.pumpWidget(const SizedBox());
    await _pump(t, page: page, api: apiConflict, bookmark: (_) {});
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_$_docId')));
    await t.pumpAndSettle();
    expect(apiConflict.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_journal_missing_$_docId')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_same_key_btn_$_docId')), findsNothing);
    expect(t.takeException(), isNull);
  });
}
